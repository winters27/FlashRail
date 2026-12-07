//! The reference harness (design section 11, cards F1.1, F1.1b and F1.1c) and the toy index
//! that proves it.
//!
//! A step is a burst of 1 to 64 operations with reused names, some applied at named points
//! inside the index's follower step, its crawl, its rebuild, its switch or its rewrite, with
//! crashes at every write point, as a kill or a power loss. Every 10 steps at most, and in the
//! step after a crash or a change source's loss, a step is quiet (D227): every timed state ends
//! and nothing else happens.
//!
//! - **At a quiet rest** the index equals the model exactly: rows as sorted lists, duplicates
//!   failing, and every one of the 40 queries at limits 1, 20, 30 and 200. An index that has a
//!   job mid-way, a switch waiting or a commit owed once nothing is left to wake it fails.
//! - **Between quiet rests**, at every publish, every query placed at a point and every other
//!   rest: no row twice, no row the model never had since the last quiet rest, no row below a
//!   path excluded or refused all that time, and no folder at two paths unless the fake held it
//!   busy since the last rest.
//! - **After a stop** the first publish (made at the open, before any crawl) keeps every row
//!   the last publish before it showed, and brings back none a publish since the last rest had
//!   removed.
//!
//! The harness wakes an index only for an event a real machine would deliver: records waiting
//! in a change source, its deadline, a start, a summon, a settings, volume or power change, an
//! operation that landed inside its last wake, or a wake that worked and may have more. The
//! store decides whether it died, never the index.
//!
//! The harness drives an index only through [`IndexUnderTest`]. The toy index here implements
//! it: it re-crawls the fake platform at every batch that found work and answers from that
//! crawl through the model's own functions, so it is correct by construction, and what it
//! proves is the harness. Each `Flaw` breaks one rule, and the tests below hold that the
//! harness turns each one red through the check meant to catch it. Card F1.2 plugs the real
//! index into the same trait.

mod common;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

use common::world::{fake_of, fs_op, names, KeyMap};
use flashrail_index::engine::crawl::Filters;
use flashrail_index::engine::follow::{Engine, Inputs, Woke as EngineWoke};
use flashrail_index::engine::index::{
    Bounds as EngineBounds, ForceRoute, Scope as EngineScope, SearchBounds,
};
use flashrail_index::engine::publish::{Row as EngineRow, Search as EngineSearch};
use flashrail_index::engine::storage;
use flashrail_index::platform::fake::faults::FakeFaults;
use flashrail_index::platform::fake::lister::Called;
use flashrail_index::platform::fake::points::Point as FakePoint;
use flashrail_index::platform::fake::store::{FakeStore, StopHook, StopKind, WriteKind as StoreKind};
use flashrail_index::platform::fake::volume::{Disk, FakeNode, FsOp};
use flashrail_index::platform::fake::Fake;
use flashrail_index::platform::{
    Arm, Change, ChangeSource, ChildKind, Cursor, Fingerprint, FolderKey, Lister, Outcome,
    Points as _, PowerSource, Probed, SourceKind, Storage, StoreError, Target, UnitId, Volumes,
};
use flashrail_match::reference::generator::{
    world_for, Bounds, Feedback, Generator, Held, Op, OpKind, Platform, Point, Stop, WriteKind,
    QUIET_EVERY, WIDE_CLASS,
};
use flashrail_match::reference::history::{History, Reach};
use flashrail_match::reference::model::{
    self, Action, Ident, Kind, Model, ModelReader, Node, Rel, Row, Scope, Source, Unit,
};
use flashrail_match::reference::names::{lowercase_same, same_name, Name};
use flashrail_match::reference::queries::{file_queries, Query};
use flashrail_match::reference::windows::{Event, Window, Windows};
use flashrail_match::rules;
use flashrail_match::scope::{folded, within};

// ------------------------------------------------------------------ where the time goes

thread_local! {
    /// Seconds spent in: observe, in-step checks, rest checks, wakes, the generator, applying;
    /// then the rest check's entries and queries, and a wake's rule reads with its tree, its
    /// entries and its crawl.
    static TIMES: RefCell<[f64; 16]> = const { RefCell::new([0.0; 16]) };
}

/// Adds the time until it drops to one of `TIMES`.
struct Timer(usize, Instant);

impl Timer {
    fn new(at: usize) -> Self {
        Self(at, Instant::now())
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        let took = self.1.elapsed().as_secs_f64();
        TIMES.with(|times| times.borrow_mut()[self.0] += took);
    }
}

// ------------------------------------------------------------------ the index under test

/// Why a wake ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Woke {
    /// Nothing to do: the index rests until a record, a summon or its deadline.
    Idle,
    /// It did work, and may have more.
    Worked,
    /// The store stopped under it.
    Died,
}

/// A step-wise job: a rebuild (and its switch) or a list rewrite.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Job {
    Rebuild(u32),
    Rewrite(u32),
}

/// How many steps each job has, for the generator's job points.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct JobSteps {
    rebuild: u32,
    switch: u32,
    rewrite: u32,
}

/// What an index's search side answers, usable while a wake is in progress, as the real
/// index's search thread is. It reads the store it maps, as the search thread reads its
/// mappings (card F1.1b's code check, M8).
trait Search {
    /// Every row of the state it last mapped, or `None` before its first publish.
    fn rows(&self, store: &dyn Storage) -> Option<Vec<Row>>;
    /// What a query answers now, best first, at most `limit`, with `now` as the clock.
    fn query(
        &self,
        store: &dyn Storage,
        text: &str,
        only_in: &[String],
        limit: usize,
        now: u32,
    ) -> Vec<Row>;
    /// Same as [`Self::query`], bypassing any answer cache (SECTION-F13B 6.8).
    fn query_uncached(
        &self,
        store: &dyn Storage,
        text: &str,
        only_in: &[String],
        limit: usize,
        now: u32,
    ) -> Vec<Row> {
        self.query(store, text, only_in, limit, now)
    }
}

/// Everything the harness asks of an index. The toy implements it now; the real index from
/// card F1.2 on.
trait IndexUnderTest: Sized {
    /// What a variant of the index is made with (the toy's flaw).
    type Config: Clone;
    /// Whether its seeds draw the person's switches (D332, `Generator.skips`).
    const SWITCHES: bool = false;

    /// Opens the index on the fake's store as process `owner`, with the settings the core holds
    /// (changed in place by the harness, read by the index when it wakes) and the seed's bounds
    /// (design 11.4: tiny on half the seeds; card F1.1b's code check, M7).
    fn open(
        fake: &mut Fake,
        owner: u32,
        settings: Rc<RefCell<Scope>>,
        bounds: Bounds,
        config: &Self::Config,
    ) -> Result<Self, StoreError>;
    /// One wake: a hidden arm's, a timer's, or the catch-up of a summon. The harness wakes the
    /// index only for an event a real machine would deliver (card F1.1c, C1): records waiting in
    /// a change source, its deadline, a summon, a start, an operation that landed inside the
    /// last wake, a wake that worked and may have more, or one of the calls below.
    fn wake(&mut self, fake: &mut Fake) -> Woke;
    /// The launcher is shown: a retry rides this, and the next wake catches up.
    fn summon(&mut self, fake: &mut Fake);
    fn hide(&mut self, fake: &mut Fake);
    /// The core changed the settings (the shared scope already holds them).
    fn settings_changed(&mut self, fake: &mut Fake);
    /// A unit arrived or went: the device event a volume's change delivers.
    fn volumes_changed(&mut self, fake: &mut Fake);
    /// The power source or the battery saver changed.
    fn power_changed(&mut self, fake: &mut Fake);
    /// The search side, answering from what was published.
    fn search(&self) -> Rc<dyn Search>;
    /// A rebuild or a list rewrite starts and runs a step at each wake.
    fn start(&mut self, job: Job);
    /// Memory went Critical: a rebuild in progress is abandoned.
    fn abandon(&mut self, fake: &mut Fake);
    /// The file holding a role, for a scanner to hold.
    fn file(&self, role: Held) -> Option<String>;
    /// When the index next wants to wake, by the fake clock.
    fn next_deadline(&self, fake: &Fake) -> Option<u64> {
        fake.clock.timer
    }
    /// The steps of each job.
    fn job_steps(&self) -> JobSteps;

    /// Whether no job is mid-way, no switch waits and no commit is owed (D227's quiet). At a
    /// quiet rest an index that is not settled once nothing is left to wake it fails: it waits
    /// on nothing (card F1.1c, C1).
    fn settled(&self) -> bool;
    /// Whether every answer is the model's own function over its rows (the toy alone): only
    /// then may a rest whose rows equal the model's ask fewer than all 40 queries.
    fn answers_through_the_model(&self) -> bool {
        false
    }
    /// What the index knows of a row's place, for a failure's report.
    fn explain(&self, _store: &dyn Storage, _row: &Row) -> String {
        String::new()
    }
    /// At a quiet rest: whether the index's store holds an entry the design's liveness would
    /// answer that its walk hides, or the other way round. Only an index with a store says.
    fn store_check(&self, _store: &dyn Storage) -> Result<(), String> {
        Ok(())
    }
    /// Whether the index holds a pointer, its own word on where a folder is, for the folder of
    /// fake key `key`: the placeholder allowance takes only a placeholder it holds none for
    /// (D331). An index that does not say holds one for every folder, and is allowed nothing.
    fn points_to(&self, _store: &dyn Storage, _unit: UnitId, _key: u128) -> bool {
        true
    }
    /// The unit's durable (committed) journal cursor, used by `Fake::roll_back_journal` so a
    /// rollback never erases records not yet committed on disk (V5 seed 798).
    fn durable_cursor(&self, _unit: UnitId) -> Option<Cursor> {
        None
    }
}

/// An index that claims nothing about how it answers: every rest asks it every query.
struct Opaque<I>(I);

impl<I: IndexUnderTest> IndexUnderTest for Opaque<I> {
    type Config = I::Config;
    const SWITCHES: bool = I::SWITCHES;

    fn open(
        fake: &mut Fake,
        owner: u32,
        settings: Rc<RefCell<Scope>>,
        bounds: Bounds,
        config: &Self::Config,
    ) -> Result<Self, StoreError> {
        I::open(fake, owner, settings, bounds, config).map(Opaque)
    }
    fn wake(&mut self, fake: &mut Fake) -> Woke {
        self.0.wake(fake)
    }
    fn summon(&mut self, fake: &mut Fake) {
        self.0.summon(fake)
    }
    fn hide(&mut self, fake: &mut Fake) {
        self.0.hide(fake)
    }
    fn settings_changed(&mut self, fake: &mut Fake) {
        self.0.settings_changed(fake)
    }
    fn volumes_changed(&mut self, fake: &mut Fake) {
        self.0.volumes_changed(fake)
    }
    fn power_changed(&mut self, fake: &mut Fake) {
        self.0.power_changed(fake)
    }
    fn search(&self) -> Rc<dyn Search> {
        self.0.search()
    }
    fn start(&mut self, job: Job) {
        self.0.start(job)
    }
    fn abandon(&mut self, fake: &mut Fake) {
        self.0.abandon(fake)
    }
    fn file(&self, role: Held) -> Option<String> {
        self.0.file(role)
    }
    fn next_deadline(&self, fake: &Fake) -> Option<u64> {
        self.0.next_deadline(fake)
    }
    fn job_steps(&self) -> JobSteps {
        self.0.job_steps()
    }
    fn settled(&self) -> bool {
        self.0.settled()
    }
    fn explain(&self, store: &dyn Storage, row: &Row) -> String {
        self.0.explain(store, row)
    }
    fn store_check(&self, store: &dyn Storage) -> Result<(), String> {
        self.0.store_check(store)
    }
    fn durable_cursor(&self, unit: UnitId) -> Option<Cursor> {
        self.0.durable_cursor(unit)
    }
}

// ------------------------------------------------------------------ the model into the fake

fn fake_point(point: Point) -> FakePoint {
    match point {
        Point::AfterRecordRead(k) => FakePoint::AfterRecordRead(k),
        Point::InsideListing { listing, entry } => FakePoint::InsideListing { listing, entry },
        Point::CrawlListingThenAppend => FakePoint::CrawlListingThenAppend,
        Point::ListThenArm => FakePoint::ListThenArm,
        Point::BeforeCommit => FakePoint::BeforeCommit,
        Point::InsideRebuild(k) => FakePoint::InsideRebuild(k),
        Point::InsideSwitch(k) => FakePoint::InsideSwitch(k),
        Point::InsideRewrite(k) => FakePoint::InsideRewrite(k),
        Point::PublishThenMap => FakePoint::PublishThenMap,
    }
}

fn store_kind(kind: WriteKind) -> StoreKind {
    match kind {
        WriteKind::Write => StoreKind::Write,
        WriteKind::Flush => StoreKind::Flush,
        WriteKind::Rename => StoreKind::Rename,
        WriteKind::Delete => StoreKind::Delete,
        WriteKind::Lock => StoreKind::Lock,
    }
}

fn stop_kind(stop: Stop) -> StopKind {
    match stop {
        Stop::Kill => StopKind::Kill,
        Stop::PowerLoss => StopKind::PowerLoss,
    }
}

/// Whether the model's tree and the fake's are the same disk; a wide folder's children are
/// matched by name through a map.
fn same_tree(model: &Node, fake: &FakeNode) -> bool {
    let own = model.name.units() == fake.name.as_slice()
        && (model.kind == Kind::Folder) == fake.folder
        && model.kib == fake.kib
        && model.time == fake.time
        && model.hidden == fake.hidden
        && model.recall == fake.recall
        && model.reparse == fake.reparse
        && model.refused == fake.refused
        && model.case_sensitive == fake.case_sensitive
        && model.content == fake.content
        && model.children.len() == fake.children.len();
    if !own {
        return false;
    }
    if model.children.len() > 32 {
        let by_name: HashMap<&[u16], &FakeNode> = fake
            .children
            .iter()
            .map(|child| (child.name.as_slice(), child))
            .collect();
        return model.children.iter().all(|child| {
            by_name
                .get(child.name.units())
                .is_some_and(|other| same_tree(child, other))
        });
    }
    model.children.iter().all(|child| {
        fake.children
            .iter()
            .find(|other| other.name == child.name.units())
            .is_some_and(|other| same_tree(child, other))
    })
}

// ------------------------------------------------------------------ where an action reaches

/// The written path of `rel` in `unit`.
fn path_text(model: &Model, unit: UnitId, rel: &[Name]) -> Option<String> {
    model.path_of(unit, rel)
}

fn parent_of(rel: &[Name]) -> Rel {
    rel.split_last()
        .map(|(_, above)| above.to_vec())
        .unwrap_or_default()
}

/// The unit a written path is in, by its mount.
fn unit_of_path(model: &Model, text: &str) -> Option<UnitId> {
    let path = folded(text);
    model
        .units
        .iter()
        .filter(|unit| within(&path, &folded(&unit.mount)))
        .max_by_key(|unit| unit.mount.len())
        .map(|unit| unit.id)
}

/// Every folder that is a repository root to the walk (it holds `.git` or `.jj`), as written.
fn repositories(model: &Model) -> Vec<(UnitId, String)> {
    fn visit(
        model: &Model,
        unit: UnitId,
        node: &Node,
        rel: &mut Rel,
        out: &mut Vec<(UnitId, String)>,
    ) {
        let marked = [".git", ".jj"]
            .iter()
            .any(|mark| node.child(&Name::new(mark)).is_some());
        if marked {
            if let Some(path) = model.path_of(unit, rel) {
                out.push((unit, path));
            }
        }
        for child in &node.children {
            if child.kind == Kind::Folder {
                rel.push(child.name.clone());
                visit(model, unit, child, rel, out);
                rel.pop();
            }
        }
    }
    let mut out = Vec::new();
    for unit in &model.units {
        visit(model, unit.id, &unit.root, &mut Vec::new(), &mut out);
    }
    out
}

/// The entries an action changes, by their paths before or after it.
fn action_paths(action: &Action) -> Vec<(UnitId, Rel)> {
    match action {
        Action::Create {
            unit, parent, name, ..
        }
        | Action::Link {
            unit, parent, name, ..
        } => vec![(*unit, [parent.as_slice(), &[name.clone()]].concat())],
        Action::Rename {
            unit,
            from,
            parent,
            name,
        } => vec![
            (*unit, from.clone()),
            (*unit, [parent.as_slice(), &[name.clone()]].concat()),
        ],
        Action::Write { unit, path, .. }
        | Action::Touch { unit, path }
        | Action::Content { unit, path, .. }
        | Action::Delete { unit, path }
        | Action::Hidden { unit, path, .. }
        | Action::Recall { unit, path, .. }
        | Action::Reparse { unit, path, .. }
        | Action::Refused { unit, path, .. }
        | Action::CaseSensitive { unit, path, .. } => vec![(*unit, path.clone())],
        _ => Vec::new(),
    }
}

/// A chain names a worktree's common folder through `commondir`, which is relative (`..\..`):
/// resolved before comparing.
fn resolved(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split(['\\', '/']) {
        match part {
            "" | "." => {}
            ".." => {
                if parts.len() > 1 {
                    parts.pop();
                }
            }
            _ => parts.push(part),
        }
    }
    parts.join("\\")
}

/// What the rules read as the model stands, folded: each repository root, the exclude chain
/// read through it (its `.git` included), and the git configs with the global excludes file
/// they name. Worked out once for an operation, and again only after an action that can change
/// it ([`RuleInputs::moved_by`]), so an operation of 65,536 actions walks the tree twice, not
/// twice an action.
struct RuleInputs {
    /// Each root: its unit, its path, and its chain.
    roots: Vec<(UnitId, String, Vec<String>)>,
    globals: Vec<String>,
}

impl RuleInputs {
    fn of(model: &Model) -> Self {
        let reader = ModelReader { model };
        let fold = |inputs: Vec<PathBuf>| -> Vec<String> {
            inputs
                .iter()
                .map(|input| folded(&resolved(&input.to_string_lossy())))
                .collect()
        };
        let roots = repositories(model)
            .into_iter()
            .map(|(unit, root)| {
                let mut chain = rules::exclude_chain(std::path::Path::new(&root), &reader);
                chain.push(PathBuf::from(format!("{root}\\.git")));
                (unit, folded(&root), fold(chain))
            })
            .collect();
        let mut globals = model.scope.env.configs();
        globals.extend(rules::global(&model.scope.env, &reader).excludes);
        Self {
            roots,
            globals: fold(globals),
        }
    }

    /// Whether an action that touched `paths` (folded, before and after it applied) can have
    /// changed what the rules read: it is not a plain change of entries (a scope change, a unit
    /// coming or going, a case flag, which decides how `.git` is found), or a path it touched
    /// has a rule file's name in it, or holds a repository root or a file the rules read.
    fn moved_by(&self, action: &Action, paths: &[(UnitId, String)]) -> bool {
        let plain = matches!(
            action,
            Action::Create { .. }
                | Action::Link { .. }
                | Action::Write { .. }
                | Action::Touch { .. }
                | Action::Content { .. }
                | Action::Rename { .. }
                | Action::Delete { .. }
                | Action::Hidden { .. }
                | Action::Recall { .. }
                | Action::Reparse { .. }
                | Action::Refused { .. }
        );
        if !plain {
            return true;
        }
        let ruled = action_paths(action).iter().any(|(_, rel)| {
            rel.iter().any(|name| {
                let text = name.lossy().to_ascii_lowercase();
                RULE_FILES.contains(&text.as_str()) || text == ".jj"
            })
        });
        ruled
            || paths.iter().any(|(_, path)| {
                self.roots.iter().any(|(_, root, chain)| {
                    within(root, path) || chain.iter().any(|input| within(input, path))
                }) || self.globals.iter().any(|input| within(input, path))
            })
    }
}

/// The paths (folded) an action changes, as the model stands.
fn touched_paths(action: &Action, model: &Model) -> Vec<(UnitId, String)> {
    action_paths(action)
        .into_iter()
        .filter_map(|(unit, rel)| path_text(model, unit, &rel).map(|path| (unit, folded(&path))))
        .collect()
}

/// Where an action reaches through the rules, as the model stands (called before and after it
/// applies, with what the rules read then and the paths it touched then): a `.gitignore` or
/// `.ignore` in F reaches below F; `.git` or `.jj` appearing, changing or vanishing in F reaches
/// below F; anything a repository's exclude is read through (its `.git`, its `commondir`, its
/// `info\exclude`) reaches below that repository; a git config or the global excludes file
/// reaches below every repository root.
fn rule_reach(
    action: &Action,
    model: &Model,
    touched: &[(UnitId, String)],
    inputs: &RuleInputs,
) -> Vec<Reach> {
    let mut out = Vec::new();
    if touched.is_empty() {
        return out;
    }
    for (unit, rel) in action_paths(action) {
        if let Some((last, above)) = rel.split_last() {
            let text = last.lossy().to_ascii_lowercase();
            if matches!(text.as_str(), ".gitignore" | ".ignore" | ".git" | ".jj") {
                if let Some(folder) = path_text(model, unit, above) {
                    out.push(Reach::Below(unit, folded(&folder)));
                }
            }
        }
    }
    let reaches = |inputs: &[String]| {
        inputs
            .iter()
            .any(|input| touched.iter().any(|(_, path)| within(input, path)))
    };
    for (unit, root, chain) in &inputs.roots {
        if reaches(chain) {
            out.push(Reach::Below(*unit, root.clone()));
        }
    }
    if reaches(&inputs.globals) {
        for (unit, root, _) in &inputs.roots {
            out.push(Reach::Below(*unit, root.clone()));
        }
    }
    out
}

/// Where an action reaches, as the model states it before it applies (card F1.1b, M4): an
/// entry and its subtree, the exact row of a folder whose time moves, every name of a file
/// written through a link; the unit for a unit going; a root or an exclusion's subtree;
/// everything only for the noise list and the default exclusions.
fn plain_reach(action: &Action, model: &Model) -> Vec<Reach> {
    let below = |unit: UnitId, rel: &[Name]| -> Vec<Reach> {
        path_text(model, unit, rel)
            .map(|path| vec![Reach::Below(unit, folded(&path))])
            .unwrap_or_default()
    };
    let exact = |unit: UnitId, rel: &[Name]| -> Vec<Reach> {
        path_text(model, unit, rel)
            .map(|path| vec![Reach::Exact(unit, folded(&path))])
            .unwrap_or_default()
    };
    let scoped = |text: &str| -> Vec<Reach> {
        unit_of_path(model, text)
            .map(|unit| vec![Reach::Below(unit, folded(text))])
            .unwrap_or_default()
    };
    match action {
        Action::Create {
            unit, parent, name, ..
        }
        | Action::Link {
            unit, parent, name, ..
        } => {
            let mut out = exact(*unit, parent);
            out.extend(below(*unit, &[parent.as_slice(), &[name.clone()]].concat()));
            out
        }
        Action::Write { unit, path, .. } => {
            let mut out = below(*unit, path);
            let link = model.node(*unit, path).map_or(0, |node| node.link);
            if link != 0 {
                fn every(node: &Node, link: u64, rel: &mut Rel, out: &mut Vec<Rel>) {
                    for child in &node.children {
                        rel.push(child.name.clone());
                        if child.link == link {
                            out.push(rel.clone());
                        }
                        every(child, link, rel, out);
                        rel.pop();
                    }
                }
                let mut linked = Vec::new();
                if let Some(held) = model.unit(*unit) {
                    every(&held.root, link, &mut Vec::new(), &mut linked);
                }
                for rel in linked {
                    out.extend(exact(*unit, &rel));
                }
            }
            out
        }
        Action::Touch { unit, path } | Action::Content { unit, path, .. } => below(*unit, path),
        Action::Rename {
            unit,
            from,
            parent,
            name,
        } => {
            let mut out = exact(*unit, &parent_of(from));
            out.extend(exact(*unit, parent));
            out.extend(below(*unit, from));
            out.extend(below(*unit, &[parent.as_slice(), &[name.clone()]].concat()));
            out
        }
        Action::Delete { unit, path } => {
            let mut out = exact(*unit, &parent_of(path));
            out.extend(below(*unit, path));
            out
        }
        Action::Hidden { unit, path, .. }
        | Action::Recall { unit, path, .. }
        | Action::Reparse { unit, path, .. }
        | Action::Refused { unit, path, .. }
        | Action::CaseSensitive { unit, path, .. } => below(*unit, path),
        Action::Present { unit, .. } => below(*unit, &[]),
        Action::AddRoot(root) | Action::RemoveRoot(root) => scoped(root),
        Action::AddExclusion(folder) | Action::RemoveExclusion(folder) => scoped(folder),
        Action::AddNoise(_)
        | Action::RemoveNoise(_)
        | Action::DefaultsBump
        | Action::Skip { .. } => vec![Reach::All],
    }
}

// ------------------------------------------------------------------ applying an operation

/// One operation applied to the model and the fake, and the window events it leaves: the same
/// function for the harness's run and for the replay with no index (`windows_come_from_the_model`).
struct Applied {
    events: Vec<Event>,
    /// How many of its actions applied, on both sides.
    count: usize,
    /// Whether every action applied, on both sides.
    whole: bool,
    disagreed: Option<String>,
    /// Whether an action that applied changed the settings, or a unit's presence: the events
    /// the index is told of (card F1.1c, C1).
    settings: bool,
    volumes: bool,
}

fn apply_op(model: &mut Model, disk: &mut Disk, keys: &mut KeyMap, op: &Op, at: u32) -> Applied {
    let record = op
        .platform
        .iter()
        .any(|platform| matches!(platform, Platform::SecurityRecord { .. }));
    let mut out = Applied {
        events: Vec::new(),
        count: 0,
        whole: true,
        disagreed: None,
        settings: false,
        volumes: false,
    };
    let mut inputs = RuleInputs::of(model);
    for action in &op.actions {
        let before = touched_paths(action, model);
        let mut reach = plain_reach(action, model);
        reach.extend(rule_reach(action, model, &before, &inputs));
        let moved_from = match action {
            Action::Rename { unit, from, .. }
                if model
                    .node(*unit, from)
                    .is_some_and(|node| node.kind == Kind::Folder) =>
            {
                // Spelled even through a name today cannot spell, so a window follows a
                // folder out of such a name and back.
                model.spelled_path(*unit, from)
            }
            _ => None,
        };
        let model_ok = model.apply(action, at).is_ok();
        // The scope's own changes are the index's settings, not the disk's.
        let fake_ok = match fs_op(action, record) {
            Some(change) => disk.apply(&change, at),
            None => model_ok,
        };
        let after = if model_ok {
            touched_paths(action, model)
        } else {
            Vec::new()
        };
        if model_ok && (inputs.moved_by(action, &before) || inputs.moved_by(action, &after)) {
            inputs = RuleInputs::of(model);
        }
        if model_ok != fake_ok {
            out.disagreed = Some(format!(
                "the model and the fake disagree on {action:?}: model {model_ok}, fake {fake_ok}"
            ));
            out.whole = false;
            continue;
        }
        if !model_ok {
            out.whole = false;
            continue;
        }
        out.count += 1;
        match action {
            Action::Present { .. } => out.volumes = true,
            Action::AddRoot(_)
            | Action::RemoveRoot(_)
            | Action::AddExclusion(_)
            | Action::RemoveExclusion(_)
            | Action::AddNoise(_)
            | Action::RemoveNoise(_)
            | Action::DefaultsBump
            | Action::Skip { .. } => out.settings = true,
            _ => {}
        }
        reach.extend(rule_reach(action, model, &after, &inputs));
        if let Action::Create {
            unit,
            parent,
            name,
            kind: Kind::Folder,
            ..
        } = action
        {
            let rel: Rel = [parent.as_slice(), &[name.clone()]].concat();
            if let (Some(made), Some(there)) =
                (model.node(*unit, &rel), disk.node(*unit, &names(&rel)))
            {
                keys.pair(*unit, made.key, there.key);
            }
        }
        if let Action::Present { unit, on: false } = action {
            for platform in &op.platform {
                if let Platform::GoneUntil { unit: gone, until } = platform {
                    if gone == unit {
                        out.events.push(Event::Gone {
                            unit: *unit,
                            until: *until,
                        });
                    }
                }
            }
        }
        if let (
            Some(from),
            Action::Rename {
                unit, parent, name, ..
            },
        ) = (moved_from, action)
        {
            let to_rel: Rel = parent.iter().cloned().chain([name.clone()]).collect();
            if let Some(to) = model.spelled_path(*unit, &to_rel) {
                out.events.push(Event::Moved {
                    unit: *unit,
                    from,
                    to,
                });
            }
        }
        let regained = match action {
            Action::Refused {
                unit,
                path,
                on: false,
            } => (!record).then_some((*unit, path)),
            // NTFS `CaseFlagClear` emits zero journal records (`volume.rs`), so like a recordless
            // `Refused { on: false }` a case-folded path below `path` is regained at the next
            // open (V5 seed 194).
            Action::CaseSensitive {
                unit,
                path,
                on: false,
            } => Some((*unit, path)),
            _ => None,
        };
        if let Some((unit, path)) = regained {
            if let Some(folder) = model.spelled_path(unit, path) {
                out.events.push(Event::Regained { unit, folder });
            }
        }
        reach.sort();
        reach.dedup();
        for one in reach {
            out.events.push(Event::Touched(one));
        }
    }
    out
}

/// The busy hold an operation asks for, as the fake took it: the window's event, or nothing
/// when no folder was at the path (card F1.1b, M6).
fn hold(model: &Model, disk: &mut Disk, platform: &Platform) -> Option<Event> {
    let Platform::Busy {
        unit,
        path,
        until,
        failing,
    } = platform
    else {
        return None;
    };
    let key = disk.hold_busy(*unit, &names(path), *until, *failing)?;
    let folder = model.spelled_path(*unit, path)?;
    Some(Event::Busy {
        unit: *unit,
        key,
        folder,
        until: *until,
    })
}

/// Raises the in-page errors an operation carries inside the ranges the index registered for
/// its mapped views (design 9); one counts as applied only when a range held it.
fn raise_faults(op: &Op, faults: &mut FakeFaults, world: &mut World) {
    for platform in &op.platform {
        if let Platform::InPageError { status, pick } = platform {
            if faults.fault_in_a_range(*pick, *status) {
                *world.stats.applied.entry(op.kind).or_default() += 1;
            }
        }
    }
}

// ------------------------------------------------------------------ the world

/// A path nothing answers below (D227): its unit, the path, and how it matches a row.
type Closed = (UnitId, String, Shut);

/// How a closed path matches a row (card F1.1c, m3, m10).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shut {
    /// A refused folder below a case-sensitive folder: rows strictly below it, as written.
    RefusedAsWritten,
    /// A refused folder anywhere else: rows strictly below it, folded.
    Refused,
    /// An excluded path: a folder at it and every row below it, folded; a file at the path
    /// itself answers.
    Excluded,
}

/// Every version of every entry since the last quiet rest (D227), admitted or not, as links:
/// which folder was in which folder under which name, and which facts each entry had. A row is
/// one the model had when its path is a chain of such links from its unit's root (each link
/// from any version) and its entry had its facts at some version: so an index that places a
/// folder by a stale listing of its parent shows a row the model had, and one that makes up a
/// path or facts does not.
///
/// The folders above a row are matched folded, since a row below a named root writes the root as
/// the scope does. The row's own name is matched as written, and its `demoted` bit as the walk
/// from some root since the last quiet rest would set it at the row's path, so a row in a stale
/// case or with the wrong bit is not one the model had (card F1.1c, m3).
#[derive(Clone, Debug, Default)]
struct Versions {
    /// (unit, parent folder key, folded name) to the folder keys that had that place.
    links: HashMap<(UnitId, u64, String), HashSet<u64>>,
    /// The same, by the name as written.
    named: HashMap<(UnitId, u64, String), HashSet<u64>>,
    /// (unit, folder key, folder or not as a row shows it, time).
    folders: HashSet<(UnitId, u64, bool, u32)>,
    /// (unit, parent folder key, name as written, folder or not, KiB, time) of entries that are
    /// not folders.
    files: HashSet<(UnitId, u64, String, bool, u32, u32)>,
    /// Every named root since the last quiet rest, for the `demoted` bit.
    roots: Demotions,
    /// Every time each folder had in the run, kept across quiet rests (D318's stored time).
    ever: HashMap<(UnitId, u64), HashSet<u32>>,
}

/// Where the walk from each named root would set `demoted` (a system folder's name right
/// below the root, and everything under it): each root folded, with how many names it has.
/// The bit belongs to the place, not to the entry's facts: a folder's stale listing placed at
/// a new path shows its old facts with the new place's bit.
#[derive(Clone, Debug, Default)]
struct Demotions(Vec<(String, usize)>);

impl Demotions {
    /// Takes in the scope's roots now.
    fn add(&mut self, scope: &Scope) {
        for root in &scope.roots {
            let root = folded(root);
            if !self.0.iter().any(|(had, _)| *had == root) {
                let names = root.split('\\').count();
                self.0.push((root, names));
            }
        }
    }

    /// The `demoted` bits a row at `written` (`at` folded) may carry: one for each root above
    /// it, `false` when none is.
    fn bits(&self, written: &str, at: &str) -> Vec<bool> {
        let mut out = Vec::new();
        for (root, names) in &self.0 {
            if at != root && within(at, root) {
                let first = written.split('\\').nth(*names).unwrap_or("");
                let bit = flashrail_match::scope::SYSTEM.contains(&first);
                if !out.contains(&bit) {
                    out.push(bit);
                }
            }
        }
        if out.is_empty() {
            out.push(false);
        }
        out
    }
}

impl Versions {
    /// Starts again at a quiet rest, but for the units away then: those answer what their store
    /// held when they come back, so they keep every version since the quiet rest they were
    /// last present at.
    fn restart(&mut self, away: &HashSet<UnitId>) {
        self.links.retain(|(unit, _, _), _| away.contains(unit));
        self.named.retain(|(unit, _, _), _| away.contains(unit));
        self.folders.retain(|(unit, ..)| away.contains(unit));
        self.files.retain(|(unit, ..)| away.contains(unit));
        // A unit away keeps the roots of its versions too.
        if away.is_empty() {
            self.roots = Demotions::default();
        }
    }

    /// Takes the entries below `node` (the folder with `path`, as written) that `covers`
    /// admits, and walks into each folder `opens` admits.
    fn take(
        &mut self,
        node: &Node,
        unit: UnitId,
        path: &str,
        opens: &dyn Fn(UnitId, &str) -> bool,
        covers: &dyn Fn(UnitId, &str) -> bool,
    ) {
        for child in &node.children {
            let Some(name) = child.name.to_str() else {
                continue;
            };
            let here = format!("{path}\\{name}");
            let at = folded(&here);
            if covers(unit, &at) {
                if child.kind == Kind::Folder {
                    self.links
                        .entry((unit, node.key, folded(&name)))
                        .or_default()
                        .insert(child.key);
                    self.named
                        .entry((unit, node.key, name.to_string()))
                        .or_default()
                        .insert(child.key);
                    self.folders
                        .insert((unit, child.key, child.walked_as_folder(), child.time));
                    self.ever
                        .entry((unit, child.key))
                        .or_default()
                        .insert(child.time);
                } else {
                    let kib = if child.reparse { 0 } else { child.kib };
                    self.files.insert((
                        unit,
                        node.key,
                        name.to_string(),
                        child.walked_as_folder(),
                        kib,
                        child.time,
                    ));
                }
            }
            if child.kind == Kind::Folder && opens(unit, &at) {
                self.take(child, unit, &here, opens, covers);
            }
        }
    }

    /// The folder keys a row's parent may be (its path through the links, each from any
    /// version), and the row's own name as written; `None` when no chain of links reaches it.
    fn parents<'a>(&self, model: &Model, row: &'a Row) -> Option<(HashSet<u64>, &'a str)> {
        let unit = model.unit(row.unit)?;
        let mount = folded(&unit.mount);
        let path = folded(&row.path);
        let rest = path
            .strip_prefix(mount.as_str())
            .and_then(|rest| rest.strip_prefix('\\'))?;
        let parts: Vec<&str> = rest.split('\\').collect();
        let (_, above) = parts.split_last()?;
        let (_, last) = row.path.rsplit_once('\\')?;
        let mut at: HashSet<u64> = HashSet::from([unit.root.key]);
        for part in above {
            let mut next = HashSet::new();
            for key in &at {
                if let Some(children) = self.links.get(&(row.unit, *key, part.to_string())) {
                    next.extend(children.iter().copied());
                }
            }
            if next.is_empty() {
                return None;
            }
            at = next;
        }
        Some((at, last))
    }

    /// The folder keys that had a folder row's place, under its name as written.
    fn keys_at(&self, model: &Model, row: &Row) -> HashSet<u64> {
        let Some((parents, last)) = self.parents(model, row) else {
            return HashSet::new();
        };
        parents
            .iter()
            .filter_map(|parent| self.named.get(&(row.unit, *parent, last.to_string())))
            .flatten()
            .copied()
            .collect()
    }

    /// The one folder a folder row's path names through the links, when it names one only.
    fn key_of(&self, model: &Model, row: &Row) -> Option<u64> {
        let keys = self.keys_at(model, row);
        (keys.len() == 1).then(|| *keys.iter().next().expect("one"))
    }

    /// Whether `row` is a folder's own row at a time its folder had at any version of the run, at
    /// a place it had since the last quiet rest, with the place's `demoted` bit.
    fn had_earlier(&self, model: &Model, row: &Row) -> bool {
        row.is_dir
            && row.kib == 0
            && self
                .roots
                .bits(&row.path, &folded(&row.path))
                .contains(&row.demoted)
            && self.keys_at(model, row).iter().any(|key| {
                self.ever
                    .get(&(row.unit, *key))
                    .is_some_and(|times| times.contains(&row.time))
            })
    }

    /// Whether the model had `row` at some version, as [`Versions`] says.
    fn had(&self, model: &Model, row: &Row) -> bool {
        let Some((parents, last)) = self.parents(model, row) else {
            return false;
        };
        if !self
            .roots
            .bits(&row.path, &folded(&row.path))
            .contains(&row.demoted)
        {
            return false;
        }
        parents.iter().any(|parent| {
            self.files.contains(&(
                row.unit,
                *parent,
                last.to_string(),
                row.is_dir,
                row.kib,
                row.time,
            ))
        }) || (row.kib == 0
            && self.keys_at(model, row).iter().any(|child| {
                self.folders
                    .contains(&(row.unit, *child, row.is_dir, row.time))
            }))
    }
}

/// What a run measured, beside its verdict.
#[derive(Debug, Default, Clone)]
struct Stats {
    rests: u64,
    /// Rests at which the world was quiet and the index had to equal the model (D227).
    quiet: u64,
    queries: u64,
    drawn: u64,
    steps: u64,
    /// Operations applied whole, on both sides, by kind.
    applied: BTreeMap<OpKind, u32>,
    /// Steps that ended with an NTFS-distinct, Rust-lowercase-equal name pair in one folder.
    pairs: u64,
    /// The most busy windows open at once.
    most_busy: usize,
    /// The operation that took longest to apply to the model and the fake and take into the
    /// versions: its seconds, its kind and its number of actions.
    slowest: (f64, Option<OpKind>, usize),
    /// The last quiet step, and the most steps from one quiet step to the next (D227: 10).
    last_quiet: u64,
    widest_quiet_gap: u64,
    /// Rows a quiet rest took by the link allowance (SECTION-SCOPE 3.6, `link_stale`).
    links: u64,
    /// Rows a quiet rest took by the placeholder allowance (D331, `placeholder_stale`).
    placeholders: u64,
    /// Allowed rows and paths a quiet rest kept for a unit away at it (D335, `kept_while_away`).
    away: u64,
    /// Rows the first publish after a stop lacked below a root removed with a skip switch
    /// turned off since the last publish (D318, `unread_after_rescope`).
    rescoped: u64,
    /// Rows the first publish after a stop showed again within a path the scope hid since the
    /// last rest (`hidden_by_scope`).
    unhidden: u64,
}

/// The events waiting to be told to the index.
#[derive(Clone, Copy, Debug, Default)]
struct Notify {
    settings: bool,
    volumes: bool,
    power: bool,
}

/// The model, what it held since the last rest, the windows' events, and what the checks found.
struct World {
    model: Model,
    history: History,
    events: Vec<Event>,
    windows: Windows,
    keys: KeyMap,
    /// Every version of every entry since the last quiet rest, admitted or not (D227): a row
    /// answered between quiet rests must be one of these.
    since_quiet: Versions,
    /// The paths excluded or refused at every version since the last quiet rest (folded): no
    /// row answers from below them.
    closed: Vec<Closed>,
    /// The excluded paths (folded) at the last quiet rest and every one added since: each such
    /// folder's own row may show the time its parent's last listing read until it lists (D318).
    shut_since: HashSet<(UnitId, String)>,
    /// The first failure, with what led to it.
    failure: Option<String>,
    /// The step's operations, for a failure's report.
    log: Vec<String>,
    /// The steps before, each with its operations.
    history_log: Vec<(u64, Vec<String>)>,
    /// Changes applied so far.
    applied: u64,
    step: u64,
    /// The order the step's operations applied in: their index, and whether during the burst.
    order: Vec<(u64, usize, bool)>,
    /// Whether the step's burst is being applied (else the index is running to rest).
    in_burst: bool,
    /// The last publish before a stop, until the first publish after it is checked.
    reopen_before: Option<Vec<Row>>,
    /// What the search side showed when the store last stopped, read by the store's stop hook
    /// while its mappings still read (card F1.1b's code check, M8).
    stopped_rows: Option<Vec<Row>>,
    /// The seed's bounds, which every open hands the index (card F1.1b's code check, M7).
    bounds: Bounds,
    /// Every row any publish showed since the last rest, the rest's own answer included: a row
    /// the last publish before a stop no longer showed had its removal published (card F1.1c,
    /// C2).
    shown_since_rest: HashSet<Row>,
    /// Rows that a publish (or the rest snapshot) showed while not currently admitted in
    /// `history.presence` (for example, kept under D335 while their unit was away at `rest_at`,
    /// or transiently shown while excluded before a later re-admission). Cleared whenever
    /// `history.rest_at(..., true)` restarts `presence`, so `check_reopen` never mistakes a
    /// subsequent first admission (`presence.single() && presence.present`) for continuous
    /// admission since `before` (V5 seed 414).
    shown_while_unadmitted: HashSet<Row>,
    /// The roots removed since the last publish the harness saw, by unit and folded path, and
    /// whether a skip switch turned off since then (`unread_after_rescope`).
    roots_left: Vec<(UnitId, String)>,
    skips_off: bool,
    /// The exclusions added and the roots removed since the last rest, by unit and folded path:
    /// the last publish before a stop may have hidden a row within one by scope alone
    /// (`hidden_by_scope`).
    hidden_since_rest: Vec<(UnitId, String)>,
    /// Physical arrivals (`Create`, `Rename`, `Link`) since the last rest, by unit and folded
    /// destination path -> `history.version + 1` (strictly after any prior `last_out`), so
    /// `check_reopen` allows a file or folder physically moved back on disk under a crawl-filtered
    /// ancestor that masks it from `model.entries_keyed()` (V5 seed 325).
    returned_at: HashMap<(UnitId, String), u64>,
    /// Named roots added since the last rest whose exact written spelling was not in `old.roots`,
    /// paired with `history.version + 1`, so `check_reopen` allows an already-stored entry
    /// projected under a newly added named root's written case spelling (V5 seed 1981).
    roots_added: Vec<(UnitId, String, u64)>,
    /// Prior scopes not yet delivered to the index before a stop: if a wake runs against the
    /// updated disk under one of these scopes before `settings_changed`, it may lawfully drop a
    /// row that the new scope admits (V5 seed 6289).
    prior_scopes: Vec<Scope>,
    /// Events the index is told of before its next wake, each a call of its own: the settings
    /// changed, a unit came or went, the power changed (card F1.1c, C1).
    notify: Notify,
    /// A wake a harness call owes the index (an open, a summon), named for a failure's report.
    owed: Option<&'static str>,
    /// The folders the fake held busy or failing at some point since the last rest, by fake key,
    /// with the step each hold ends at (card F1.1c, M11).
    held: HashMap<(UnitId, u128), u64>,
    /// The row an in-step failure named, for the index to explain.
    failed_row: Option<Row>,
    /// The windows at each step's rest, for `windows_come_from_the_model`.
    rest_windows: Vec<(u64, Vec<Window>)>,
    /// The index's search side now, for queries at points.
    search: Rc<RefCell<Option<Rc<dyn Search>>>>,
    /// The model's scope, shared with the index as its settings.
    scope_now: Rc<RefCell<Scope>>,
    /// Picks queries at points.
    rng: flashrail_match::reference::generator::Rng,
    stats: Stats,
    /// The wakes begun so far.
    wakes: u64,
    /// Each folder's last listing, by unit and fake key: the wake it was drained after.
    listed: HashMap<(UnitId, u128), u64>,
    /// Each write to a linked file: its unit, its link group, the path written through
    /// (folded), the wake it landed in or after (`linked_write`), and whether the model admitted
    /// that path when the write landed (`admits_path`).
    linked_writes: Vec<(UnitId, u64, String, u64, bool)>,
    /// The index rows the last quiet rest took by the link allowance: they stand between quiet
    /// rests until their folder lists.
    link_rows: HashSet<Row>,
    /// The wake each folder last had an action at or in it, by unit and model key
    /// (`folders_moved`).
    folder_moves: HashMap<(UnitId, u64), u64>,
    /// The folders with an action at or in them since the last wake ended, by unit and model key.
    moved_now: Vec<(UnitId, u64)>,
    /// Each folder the index held no pointer for at the start or the end of a wake, from its last
    /// action to the end of the first wake that began after it: that action's wake, as
    /// `folder_moves` holds it.
    unpointed: HashMap<(UnitId, u64), u64>,
    /// The index rows the last quiet rest took by the placeholder allowance.
    placeholder_rows: HashSet<Row>,
}

impl World {
    fn event(&mut self, event: Event) {
        if let Event::Touched(reach) = &event {
            self.history.changed([reach.clone()]);
        }
        self.windows.see(&event);
        self.events.push(event);
        self.stats.most_busy = self.stats.most_busy.max(self.windows.busy().len());
    }

    fn observe(&mut self) {
        let _timer = Timer::new(0);
        // The versions since the last quiet rest are taken as each operation applies.
        self.history.observe(&self.model);
    }

    /// Takes every entry now, admitted or not, with the facts a row of it would show, into the
    /// versions since the last quiet rest.
    fn take_entries(&mut self) {
        self.take_entries_in(&[Reach::All]);
    }

    /// Takes the entries `reaches` covers, as [`World::take_entries`] does.
    fn take_entries_in(&mut self, reaches: &[Reach]) {
        // The paths the reaches name, and every folder on the way to one, in sets: an entry is
        // tested by its own path and the folders above it, never against every reach, so an
        // operation of 65,536 actions on one folder stays linear.
        let all = reaches.contains(&Reach::All);
        let mut below: HashSet<(UnitId, &str)> = HashSet::new();
        let mut exact: HashSet<(UnitId, &str)> = HashSet::new();
        let mut toward: HashSet<(UnitId, &str)> = HashSet::new();
        for reach in reaches {
            let (unit, path, set) = match reach {
                Reach::All => continue,
                Reach::Below(unit, path) => (*unit, path.as_str(), &mut below),
                Reach::Exact(unit, path) => (*unit, path.as_str(), &mut exact),
            };
            set.insert((unit, path));
            toward.insert((unit, path));
            for (at, _) in path.match_indices('\\') {
                toward.insert((unit, &path[..at]));
            }
        }
        // Whether `path` or a folder above it is in `set`, as `within` matches.
        let at_or_above = |set: &HashSet<(UnitId, &str)>, unit: UnitId, path: &str| {
            set.contains(&(unit, path))
                || path
                    .match_indices('\\')
                    .any(|(at, _)| set.contains(&(unit, &path[..at])))
        };
        // Whether the folder at `path` (folded) holds anything a reach covers, or lies below one.
        let opens = |unit: UnitId, path: &str| {
            all || toward.contains(&(unit, path))
                || at_or_above(&below, unit, path)
                || at_or_above(&exact, unit, path)
        };
        // Whether the entry at `path` (folded) is one a reach covers.
        let covers = |unit: UnitId, path: &str| {
            all || exact.contains(&(unit, path)) || at_or_above(&below, unit, path)
        };
        let units: Vec<(UnitId, &Node, &str)> = self
            .model
            .units
            .iter()
            .filter(|unit| opens(unit.id, &folded(&unit.mount)))
            .map(|unit| (unit.id, &unit.root, unit.mount.as_str()))
            .collect();
        let mut versions = std::mem::take(&mut self.since_quiet);
        versions.roots.add(&self.model.scope);
        for (unit, root, mount) in units {
            versions.take(root, unit, mount, &opens, &covers);
        }
        self.since_quiet = versions;
    }

    /// The paths closed now, below each of which nothing answers: each excluded path (the
    /// exclusion leaves out a folder there and all below it; an entry that is not a folder
    /// answers at the path itself), and each refused folder.
    fn closed_now(&self) -> Vec<Closed> {
        // `sensitive`: whether a folder from the unit's root down to `node` compares names
        // exactly, so a name below it may differ from a sibling's only in case.
        fn visit(node: &Node, unit: UnitId, path: &str, sensitive: bool, out: &mut Vec<Closed>) {
            let sensitive = sensitive || node.case_sensitive;
            for child in &node.children {
                if child.kind != Kind::Folder {
                    continue;
                }
                let Some(name) = child.name.to_str() else {
                    continue;
                };
                let here = format!("{path}\\{name}");
                if child.refused {
                    // As written below a case-sensitive folder, which can hold a sibling that
                    // differs only in case and is not refused; folded anywhere else.
                    out.push(if sensitive {
                        (unit, here.clone(), Shut::RefusedAsWritten)
                    } else {
                        (unit, folded(&here), Shut::Refused)
                    });
                }
                visit(child, unit, &here, sensitive, out);
            }
        }
        let mut out = Vec::new();
        for excluded in &self.model.scope.excluded {
            if let Some(unit) = unit_of_path(&self.model, excluded) {
                // An exclusion matches its path in any case (the scope's own rule).
                out.push((
                    unit,
                    folded(excluded.trim_end_matches('\\')),
                    Shut::Excluded,
                ));
            }
        }
        for unit in &self.model.units {
            visit(&unit.root, unit.id, &unit.mount, false, &mut out);
        }
        // A named root at or below a closed path is walked by its own path: what is below the
        // path may answer then.
        let roots: Vec<String> = self
            .model
            .scope
            .roots
            .iter()
            .map(|root| folded(root.trim_end_matches('\\')))
            .collect();
        out.retain(|(_, closed, _)| {
            let closed = folded(closed);
            !roots.iter().any(|root| within(root, &closed))
        });
        out
    }

    /// The excluded paths now, each with its unit, folded.
    fn excluded_now(&self) -> HashSet<(UnitId, String)> {
        self.model
            .scope
            .excluded
            .iter()
            .filter_map(|path| {
                let unit = unit_of_path(&self.model, path)?;
                Some((unit, folded(path.trim_end_matches('\\'))))
            })
            .collect()
    }

    /// The units away now.
    fn away_now(&self) -> HashSet<UnitId> {
        self.model
            .units
            .iter()
            .filter(|unit| !unit.present)
            .map(|unit| unit.id)
            .collect()
    }

    /// Keeps only the paths closed at every version since the last quiet rest.
    fn narrow_closed(&mut self) {
        let now = self.closed_now();
        self.closed.retain(|closed| now.contains(closed));
    }

    /// Whether `row` lies below a path closed at every version since the last quiet rest.
    fn in_closed(&self, row: &Row) -> bool {
        let path = folded(&row.path);
        self.closed.iter().any(|(unit, closed, shut)| {
            *unit == row.unit
                && match shut {
                    Shut::RefusedAsWritten => row
                        .path
                        .strip_prefix(closed.as_str())
                        .is_some_and(|rest| rest.starts_with('\\')),
                    Shut::Refused => path != *closed && within(&path, closed),
                    // The excluded folder itself is left out too; a file at its path answers
                    // (card F1.1c, m10).
                    Shut::Excluded => within(&path, closed) && (path != *closed || row.is_dir),
                }
        })
    }

    fn fail(&mut self, what: String) {
        if self.failure.is_none() {
            let earlier: Vec<String> = self
                .history_log
                .iter()
                .rev()
                .take(6)
                .rev()
                .map(|(step, ops)| format!("step {step}:\n{}", ops.join("\n")))
                .collect();
            self.failure = Some(format!(
                "step {}: {what}\nthe step's operations:\n{}\nthe steps before:\n{}",
                self.step,
                self.log.join("\n"),
                earlier.join("\n")
            ));
        }
    }

    /// Notes, before the settings the index reads move to the model's scope, the roots this
    /// change removed and whether it relaxed any filter (`unread_after_rescope`).
    fn note_rescope(&mut self) {
        let old = self.scope_now.borrow().clone();
        let new = &self.model.scope;
        if old != *new && !self.prior_scopes.contains(&old) {
            self.prior_scopes.push(old.clone());
        }
        for root in &old.roots {
            if new.roots.iter().any(|kept| folded(kept) == folded(root)) {
                continue;
            }
            if let Some(unit) = unit_of_path(&self.model, root) {
                self.roots_left.push((unit, folded(root)));
                self.hidden_since_rest
                    .push((unit, folded(root.trim_end_matches('\\'))));
            }
        }
        for root in &new.roots {
            if old.roots.iter().any(|was| was == root) {
                continue;
            }
            if let Some(unit) = unit_of_path(&self.model, root) {
                self.roots_added.push((
                    unit,
                    root.trim_end_matches('\\').to_string(),
                    self.history.version + 1,
                ));
            }
        }
        for path in &new.excluded {
            if old.excluded.iter().any(|was| folded(was) == folded(path)) {
                continue;
            }
            if let Some(unit) = unit_of_path(&self.model, path) {
                self.hidden_since_rest
                    .push((unit, folded(path.trim_end_matches('\\'))));
            }
        }
        let (was, now) = (old.skips, new.skips);
        let skip_off =
            (was.rules && !now.rules) || (was.junk && !now.junk) || (was.hidden && !now.hidden);
        let noise_relaxed = old.defaults_version != new.defaults_version
            || old
                .noise
                .iter()
                .any(|item| !new.noise.iter().any(|kept| folded(kept) == folded(item)));
        let exclusion_removed = old
            .excluded
            .iter()
            .any(|path| !new.excluded.iter().any(|kept| folded(kept) == folded(path)));
        if skip_off || noise_relaxed || exclusion_removed {
            self.skips_off = true;
        }
    }

    /// Applies one operation's changes to the model and the fake: the same verdict from both.
    fn apply(&mut self, index: usize, op: &Op, disk: &mut Disk, at: u32) {
        self.order.push((self.step, index, self.in_burst));
        let began = Instant::now();
        for action in &op.actions {
            if let Some((unit, link, path)) = linked_write(&self.model, action) {
                let then = admits_path(&self.model, unit, &path);
                self.linked_writes.push((unit, link, path, self.wakes, then));
            }
            for folder in folders_moved(&self.model, action) {
                self.folder_moves.insert(folder, self.wakes);
                self.moved_now.push(folder);
            }
        }
        let applied = apply_op(&mut self.model, disk, &mut self.keys, op, at);
        if let Some(disagreed) = applied.disagreed {
            self.fail(disagreed);
        }
        self.applied += applied.count as u64;
        if applied.whole && !op.actions.is_empty() {
            *self.stats.applied.entry(op.kind).or_default() += 1;
        }
        self.notify.settings |= applied.settings;
        self.notify.volumes |= applied.volumes;
        if applied.count > 0 {
            let tick = self.history.version + 1;
            for action in &op.actions {
                let dest = match action {
                    Action::Create {
                        unit, parent, name, ..
                    }
                    | Action::Rename {
                        unit, parent, name, ..
                    }
                    | Action::Link {
                        unit, parent, name, ..
                    } => Some((*unit, parent, name)),
                    _ => None,
                };
                if let Some((unit, parent, name)) = dest {
                    if let Some(u) = self.model.unit(unit) {
                        let mut full = u.mount.clone();
                        for part in parent {
                            full.push('\\');
                            full.push_str(&part.lossy());
                        }
                        full.push('\\');
                        full.push_str(&name.lossy());
                        let entry = self.returned_at.entry((unit, folded(&full))).or_default();
                        *entry = (*entry).max(tick);
                    }
                }
            }
        }
        if relaxes_filter(op) {
            self.skips_off = true;
        }
        if op.actions.iter().any(|action| {
            matches!(
                action,
                Action::AddRoot(_)
                    | Action::RemoveRoot(_)
                    | Action::AddExclusion(_)
                    | Action::RemoveExclusion(_)
                    | Action::AddNoise(_)
                    | Action::RemoveNoise(_)
                    | Action::DefaultsBump
                    | Action::Skip { .. }
            )
        }) {
            self.note_rescope();
            *self.scope_now.borrow_mut() = self.model.scope.clone();
            let added = self.excluded_now();
            self.shut_since.extend(added);
        }
        let reaches: Vec<Reach> = applied
            .events
            .iter()
            .filter_map(|event| match event {
                Event::Touched(reach) => Some(reach.clone()),
                _ => None,
            })
            .collect();
        for event in applied.events {
            self.event(event);
        }
        // Every version counts, whether or not a read follows it: the entries the operation
        // reached are taken now.
        if !op.actions.is_empty() {
            self.take_entries_in(&reaches);
            self.narrow_closed();
        }
        let took = began.elapsed().as_secs_f64();
        if took > self.stats.slowest.0 {
            self.stats.slowest = (took, Some(op.kind), op.actions.len());
        }
    }

    /// What the model and its record say about a row, for a failure's report.
    fn why(&self, row: &Row) -> String {
        let same_path: Vec<Row> = self
            .model
            .entries()
            .into_iter()
            .filter(|other| other.unit == row.unit && folded(&other.path) == folded(&row.path))
            .collect();
        format!(
            "the model's rules along the path {:?}\n  the model at that path now {same_path:?}\n  scope roots {:?} excluded {:?}\n  closed since the last quiet rest {} {:?} (closed now {:?}); the windows on record: busy over it {:?}, absent {}, disk full {}; touched {}; presence {:?}",
            rules_along(&self.model, row),
            self.model.scope.roots,
            self.model.scope.excluded,
            self.in_closed(row),
            self.closed
                .iter()
                .filter(|(unit, closed, _)| {
                    *unit == row.unit && within(&folded(&row.path), &folded(closed))
                })
                .collect::<Vec<_>>(),
            self.closed_now()
                .into_iter()
                .filter(|(unit, closed, _)| {
                    *unit == row.unit && within(&folded(&row.path), &folded(closed))
                })
                .collect::<Vec<_>>(),
            self.windows
                .busy_over_any(row)
                .map(|(held, depth, _)| (held.folder.clone(), depth))
                .collect::<Vec<_>>(),
            self.windows.absent(row.unit),
            self.windows.full(),
            self.history.touched(row),
            self.history.presence.get(row)
        )
    }

    /// The checks between quiet rests (D227): no row answers twice; every row is a version of
    /// an entry the model had since the last quiet rest; none lies below a path excluded or
    /// refused all that time.
    fn check_rows(&mut self, rows: &[Row], what: &str) -> bool {
        let mut sorted: Vec<&Row> = rows.iter().collect();
        sorted.sort();
        if let Some(pair) = sorted.windows(2).find(|pair| pair[0] == pair[1]) {
            let row = pair[0].clone();
            self.failed_row.get_or_insert_with(|| row.clone());
            self.fail(format!("{what}: a row answers twice: {row:?}"));
            return false;
        }
        for row in rows {
            if !self.since_quiet.had(&self.model, row)
                && !shows_its_stored_time(&self.shut_since, &self.since_quiet, &self.model, row)
                && !self.link_rows.contains(row)
                && !self.placeholder_rows.contains(row)
            {
                let why = self.why(row);
                self.failed_row.get_or_insert_with(|| row.clone());
                self.fail(format!(
                    "{what}: a row the model never had since the last quiet rest answers: {row:?}\n  {why}"
                ));
                return false;
            }
            if self.in_closed(row) {
                let why = self.why(row);
                self.failed_row.get_or_insert_with(|| row.clone());
                self.fail(format!(
                    "{what}: a row below a path excluded or refused since the last quiet rest answers: {row:?}\n  {why}"
                ));
                return false;
            }
        }
        // A folder answers at one place in one answer, unless the fake held it busy or failing
        // since the last rest, so no listing of its own said where it is (card F1.1c, M11). The
        // folder is the one key its path names through the versions' links. Places are
        // compared folded: the model itself answers a folder below two named roots spelled in
        // different cases at both spellings.
        let mut placed: HashMap<(UnitId, u64), &Row> = HashMap::new();
        for row in rows.iter().filter(|row| row.is_dir) {
            let Some(key) = self.since_quiet.key_of(&self.model, row) else {
                continue;
            };
            match placed.get(&(row.unit, key)) {
                Some(other) if folded(&other.path) != folded(&row.path) => {
                    let held = self
                        .keys
                        .fake
                        .get(&(row.unit, key))
                        .is_some_and(|fake| self.held.contains_key(&(row.unit, *fake)));
                    if !held {
                        let (other, row) = ((*other).clone(), row.clone());
                        self.failed_row.get_or_insert_with(|| row.clone());
                        self.fail(format!(
                            "{what}: a folder answers at two paths though the fake held it busy at no point since the last rest: {other:?} and {row:?}"
                        ));
                        return false;
                    }
                }
                Some(_) => {}
                None => {
                    placed.insert((row.unit, key), row);
                }
            }
        }
        true
    }

    /// Rows a publish showed: kept until the next rest for the crash check (card F1.1c, C2).
    fn shown(&mut self, rows: &[Row]) {
        for row in rows {
            if !self
                .history
                .presence
                .get(row)
                .is_some_and(|presence| presence.present)
            {
                self.shown_while_unadmitted.insert(row.clone());
            }
        }
        self.shown_since_rest.extend(rows.iter().cloned());
        self.roots_left.clear();
        self.skips_off = false;
        if !self.notify.settings {
            self.prior_scopes.clear();
        }
    }

    /// An in-step check of what the index answers now.
    fn check_in_step(&mut self, rows: &[Row], what: &str) {
        let _timer = Timer::new(1);
        self.observe();
        for row in rows {
            if !self
                .history
                .presence
                .get(row)
                .is_some_and(|presence| presence.present)
            {
                self.shown_while_unadmitted.insert(row.clone());
            }
        }
        self.check_rows(rows, what);
    }

    /// A query placed at a point, through the search side.
    fn check_query_at_point(&mut self, search: &dyn Search, store: &dyn Storage, now: u32) {
        let text = match self.rng.pick(&self.history.rest) {
            Some(row) => row.name().chars().take(2).collect::<String>(),
            None => "e".to_string(),
        };
        let got = search.query(store, &text, &[], 20, now);
        let what = format!("the query {text:?} at a point");
        if got.len() > 20 {
            self.fail(format!("{what}: {} rows at limit 20", got.len()));
            return;
        }
        self.check_rows(&got, &what);
    }

    /// The first publish after a stop (cards F1.1b and F1.1c, C2): the checks between quiet
    /// rests, and the last publish before the stop kept. A publish runs ahead of no flushed `COMMIT`, so what
    /// the index had published is durable: a row that published and has been admitted without a
    /// gap since it was first admitted still answers; a row a publish since the last rest showed
    /// and the last publish no longer did, and that has left the model once and not come back,
    /// does not come back; and a row gone since before a sibling it published was admitted does
    /// not either.
    fn check_reopen(&mut self, before: &[Row], after: &[Row]) {
        self.check_in_step(after, "the first publish after a stop");
        if self.failure.is_some() {
            return;
        }
        let after_set: HashSet<&Row> = after.iter().collect();
        let before_set: HashSet<&Row> = before.iter().collect();
        for row in before {
            if after_set.contains(row) {
                continue;
            }
            if self
                .history
                .presence
                .get(row)
                .is_some_and(|presence| presence.single() && presence.present)
            {
                // A row previously published while unadmitted since `presence` restarted (e.g.
                // kept while its unit was away under D335) was NOT continuously admitted since
                // `before`, so a fresh listing may legally drop it before a later re-admission
                // lands (V5 seed 414).
                if self.shown_while_unadmitted.contains(row) {
                    continue;
                }
                // A row the scope moved under since that publish is read again first (D318).
                if unread_after_rescope(&self.roots_left, self.skips_off, row) {
                    self.stats.rescoped += 1;
                    continue;
                }
                // A wake running under an undelivered prior scope against the updated disk may
                // lawfully drop a row that the new scope admits before a stop (V5 seed 6289).
                if dropped_under_prior_scope(&self.prior_scopes, &self.model, row) {
                    self.stats.rescoped += 1;
                    continue;
                }
                self.failed_row.get_or_insert_with(|| row.clone());
                self.fail(format!(
                    "the first publish after a stop lost a row the index had published, admitted without a gap since: {row:?}"
                ));
                return;
            }
        }
        // The newest admission of a row the last publish showed, per folder.
        let mut newest: HashMap<(UnitId, String), u64> = HashMap::new();
        for row in before {
            if self.shown_while_unadmitted.contains(row) {
                continue;
            }
            if let Some(presence) = self
                .history
                .presence
                .get(row)
                .filter(|presence| presence.single())
            {
                let parent = folded(row.path.rsplit_once('\\').map_or("", |(above, _)| above));
                let at = newest.entry((row.unit, parent)).or_default();
                *at = (*at).max(presence.first_in);
            }
        }
        let before_folded: HashSet<(UnitId, String, bool, u32, u32)> = before
            .iter()
            .map(|r| (r.unit, folded(&r.path), r.is_dir, r.kib, r.time))
            .collect();
        for row in after {
            if before_set.contains(row) {
                continue;
            }
            let Some(presence) = self.history.presence.get(row) else {
                continue;
            };
            let Some(left) = presence
                .last_out
                .filter(|_| presence.single() && !presence.present)
            else {
                continue;
            };
            // A row hidden by scope alone (this rest's `hidden_since_rest`, or a D318 folder own
            // row kept in `shut_since` across a non-quiet rest) still has its entry stored until
            // re-listed, so reopening before that listing may legally show it even when siblings
            // in the same folder changed (V5 seed 105). The next quiet rest still holds it exact.
            if hidden_by_scope(&self.hidden_since_rest, row)
                || shows_its_stored_time(&self.shut_since, &self.since_quiet, &self.model, row)
                || physically_returned_after(&self.returned_at, &self.model, row, left)
                || reprojected_by_added_root(&self.roots_added, &before_folded, row, left)
            {
                self.stats.unhidden += 1;
                continue;
            }
            // A publish showed it, and the last one no longer did: its removal was published,
            // so it was durable.
            if self.shown_since_rest.contains(row) {
                self.failed_row.get_or_insert_with(|| row.clone());
                self.fail(format!(
                    "the first publish after a stop shows a row the last publish had removed: {row:?}"
                ));
                return;
            }
            let parent = folded(row.path.rsplit_once('\\').map_or("", |(above, _)| above));
            if newest
                .get(&(row.unit, parent))
                .is_some_and(|first_in| *first_in > left)
            {
                self.fail(format!(
                    "the first publish after a stop shows a row removed before a sibling the last publish showed was created: {row:?}"
                ));
                return;
            }
        }
    }

    /// The rest check. At a quiet rest (D227) the index equals the model exactly: its rows, as
    /// sorted lists with duplicates failing, and every query at every limit. At any other rest
    /// only the checks between quiet rests hold, on its rows and on every answer.
    fn check_at_rest<I: IndexUnderTest>(
        &mut self,
        index: &I,
        store: &FakeStore,
        rng: &mut flashrail_match::reference::generator::Rng,
        now: u32,
        quiet: bool,
    ) -> Vec<(Row, Ident)> {
        let _timer = Timer::new(2);
        let keyed = {
            let _timer = Timer::new(5);
            self.model.entries_keyed()
        };
        self.stats.rests += 1;
        if quiet {
            self.stats.quiet += 1;
            // Every delete-on-close file a power loss left was swept by the open after it
            // (design 6.3; card F1.1b's code check, M10).
            let left = store.scratch_left();
            if !left.is_empty() {
                self.fail(format!(
                    "at a quiet rest, delete-on-close files made before the last stop are still there: {left:?}"
                ));
                return keyed;
            }
            // The store holds nothing the design's liveness would answer that the walk hides.
            if let Err(problem) = index.store_check(store) {
                self.fail(format!("at a quiet rest, the store and the walk differ: {problem}"));
                return keyed;
            }
        }
        let search = index.search();
        let rows = search.rows(store);
        // What the index shows at the rest is the first publish of the next step's record.
        self.shown_since_rest = rows.iter().flatten().cloned().collect();
        self.hidden_since_rest.clear();
        self.returned_at.clear();
        self.roots_added.clear();
        let mut model_rows: Vec<Row> = keyed.iter().map(|(row, _)| row.clone()).collect();
        model_rows.sort();
        if let Some(mut rows) = rows.clone() {
            rows.sort();
            if quiet {
                if let Some(pair) = rows.windows(2).find(|pair| pair[0] == pair[1]) {
                    self.fail(format!(
                        "at a quiet rest, a row answers twice: {:?}",
                        pair[0]
                    ));
                    return keyed;
                }
                // The link allowance (SECTION-SCOPE 3.6): a row whose file was written through a
                // name nothing admits keeps its old size and time until its folder lists. The
                // model's row is replaced by the index's for the comparison and the queries.
                let mut allowed = link_stale(
                    &self.model,
                    &self.keys,
                    &self.listed,
                    &self.linked_writes,
                    &rows,
                    &model_rows,
                );
                self.stats.links += allowed.len() as u64;
                // A unit away now keeps the rows the rests before allowed it (D335).
                let away = self.away_now();
                let kept = kept_while_away(&self.link_rows, &away, |row| row.unit);
                self.stats.away += kept.len() as u64;
                self.link_rows = allowed.iter().map(|(_, row)| row.clone()).chain(kept).collect();
                // The placeholder allowance (D331): a placeholder the index holds no pointer for
                // keeps its row's time until its parent's next listing.
                let points = |unit: UnitId, key: u128| index.points_to(store, unit, key);
                let placeholders = placeholder_stale(
                    &self.model,
                    &self.keys,
                    (&self.listed, &self.folder_moves, &self.unpointed),
                    &points,
                    &rows,
                    &model_rows,
                );
                self.stats.placeholders += placeholders.len() as u64;
                let kept = kept_while_away(&self.placeholder_rows, &away, |row| row.unit);
                self.stats.away += kept.len() as u64;
                self.placeholder_rows = placeholders
                    .iter()
                    .map(|(_, row)| row.clone())
                    .chain(kept)
                    .collect();
                allowed.extend(placeholders);
                if !allowed.is_empty() {
                    for (wanted, row) in allowed {
                        if let Some(at) = model_rows.iter().position(|one| *one == wanted) {
                            model_rows[at] = row;
                        }
                    }
                    model_rows.sort();
                }
                if rows != model_rows {
                    let model_set: HashSet<&Row> = model_rows.iter().collect();
                    let index_set: HashSet<&Row> = rows.iter().collect();
                    if let Some(row) = rows.iter().find(|row| !model_set.contains(row)) {
                        self.fail(format!(
                            "at a quiet rest, a row answers that the model does not admit: {row:?}\n  {}\n  the index: {}",
                            self.why(row),
                            index.explain(store, row)
                        ));
                    } else if let Some(row) = model_rows.iter().find(|row| !index_set.contains(row))
                    {
                        self.fail(format!(
                            "at a quiet rest, a row the model admits is missing: {row:?}\n  {}\n  the index: {}",
                            self.why(row),
                            index.explain(store, row)
                        ));
                    }
                    return keyed;
                }
            } else if !self.check_rows(&rows, "at rest") {
                if let Some(row) = self.failed_row.take() {
                    let explained = index.explain(store, &row);
                    if let Some(failure) = self.failure.as_mut() {
                        failure.push_str(&format!("\n  the index: {explained}"));
                    }
                }
                return keyed;
            }
        } else if quiet {
            self.fail("at a quiet rest, the index has published nothing".into());
            return keyed;
        }
        let touched: Vec<Row> = model_rows
            .iter()
            .filter(|row| self.history.touched(row))
            .cloned()
            .collect();
        let moved = touched
            .iter()
            .find(|row| row.is_dir)
            .map(|row| row.path.clone());
        let bucket = self.model.scope.bucket;
        let _queries_timer = Timer::new(6);
        let prepared = model::Prepared::new(model_rows.clone());
        let asked = file_queries(rng, &model_rows, &touched, moved.as_deref(), now);
        self.stats.drawn += asked.len() as u64;
        // Every query at a quiet rest; elsewhere an index whose answers are the model's own
        // function over its rows, checked above, needs few.
        let asked: Vec<Query> = if !quiet && index.answers_through_the_model() && rows.is_some() {
            asked.into_iter().take(4).collect()
        } else {
            asked
        };
        self.stats.queries += asked.len() as u64;
        for query in asked {
            // Everything the model answers, past any limit, once a query: the order is total,
            // so each limit's answer is a prefix of it.
            let everything = model::answer_prepared(
                &prepared,
                &query.text,
                usize::MAX,
                &query.only_in,
                now,
                0,
                bucket,
            );
            // SECTION-F13B 6.8: ask uncached at exact limits 1, 3, 20 and 200 at quiet rests of
            // every fourth step (and 200 first then 1, 20, 30 cached on other rests).
            let schedule: &[(usize, bool)] = if quiet && self.step % 4 == 0 {
                &[(1, true), (3, true), (20, true), (200, true)]
            } else {
                &[(200, false), (1, false), (20, false), (30, false)]
            };
            for &(limit, uncached) in schedule {
                let got = if uncached {
                    search.query_uncached(store, &query.text, &query.only_in, limit, now)
                } else {
                    search.query(store, &query.text, &query.only_in, limit, now)
                };
                if got.len() > limit {
                    self.fail(format!(
                        "at rest, {query:?} at limit {limit} answers {} rows",
                        got.len()
                    ));
                    return keyed;
                }
                if !quiet {
                    if !self.check_rows(&got, &format!("at rest, {query:?} at limit {limit}")) {
                        return keyed;
                    }
                    continue;
                }
                let wanted: Vec<Row> = everything.iter().take(limit).cloned().collect();
                if got != wanted {
                    let missing: Vec<&Row> =
                        wanted.iter().filter(|row| !got.contains(row)).collect();
                    let extra: Vec<&Row> = got.iter().filter(|row| !wanted.contains(row)).collect();
                    self.fail(format!(
                        "at a quiet rest, {query:?} at limit {limit} answers {} rows where the model answers {}\n  missing {missing:?}\n  extra {extra:?}",
                        got.len(),
                        wanted.len()
                    ));
                    return keyed;
                }
            }
        }
        keyed
    }

    /// The rest is done: the history and the presence start again from the model's rows now,
    /// and at a quiet rest the versions and closed paths the checks between quiet rests read.
    fn rested(&mut self, keyed: Vec<(Row, Ident)>, quiet: bool, full: bool) {
        self.stats.steps += 1;
        if has_name_pair(&self.model) {
            self.stats.pairs += 1;
        }
        // Presence restarts where the index can equal the model: at every quiet rest, and at
        // another rest only while the disk is not full, since a full disk can hold its publish
        // at an older commit.
        let restart = quiet || !full;
        let model = self.model.clone();
        self.history.rest_at(&model, keyed, restart);
        if restart {
            self.shown_while_unadmitted.clear();
        }
        for row in &self.shown_since_rest {
            if !self
                .history
                .presence
                .get(row)
                .is_some_and(|presence| presence.present)
            {
                self.shown_while_unadmitted.insert(row.clone());
            }
        }
        // A hold the fake still has is held since this rest too.
        let step = self.step;
        self.held.retain(|_, until| *until > step && !quiet);
        if quiet {
            self.prior_scopes.clear();
            self.stats.widest_quiet_gap = self
                .stats
                .widest_quiet_gap
                .max(step - self.stats.last_quiet);
            self.stats.last_quiet = step;
            let away = self.away_now();
            self.since_quiet.restart(&away);
            let kept = kept_while_away(&self.shut_since, &away, |(unit, _)| *unit);
            self.stats.away += kept.len() as u64;
            self.shut_since = self.excluded_now();
            self.shut_since.extend(kept);
            // A unit away answers its store's rows when it comes back: nothing of it is closed.
            self.closed = self.closed_now();
            self.closed.retain(|(unit, _, _)| !away.contains(unit));
        } else {
            self.narrow_closed();
        }
        self.take_entries();
        if quiet {
            self.seed_quiet_rows();
        }
    }

    /// A link-stale or placeholder row admitted at a quiet rest carries its stored facts under
    /// its parent/folder key too, so an ancestor rename or move before the next quiet rest
    /// reprojects it through `Versions` instead of failing a static path check (V5 seed 4565).
    fn seed_quiet_rows(&mut self) {
        for row in &self.link_rows {
            if let Some((parents, last)) = self.since_quiet.parents(&self.model, row) {
                for parent in parents {
                    self.since_quiet.files.insert((
                        row.unit,
                        parent,
                        last.to_string(),
                        row.is_dir,
                        row.kib,
                        row.time,
                    ));
                }
            }
        }
        for row in &self.placeholder_rows {
            if row.kib == 0 {
                for key in self.since_quiet.keys_at(&self.model, row) {
                    self.since_quiet
                        .folders
                        .insert((row.unit, key, row.is_dir, row.time));
                }
            }
        }
    }
}

/// Whether `row` is the own row of a folder an exclusion covered at the last quiet rest or since
/// (`shut_since`), at a time that folder had at an earlier version of the run: the time its
/// parent's last listing read, which D318 shows until the folder lists. Between quiet rests
/// only; a quiet rest holds it to the model exactly (D330).
fn shows_its_stored_time(
    shut_since: &HashSet<(UnitId, String)>,
    versions: &Versions,
    model: &Model,
    row: &Row,
) -> bool {
    shut_since.contains(&(row.unit, folded(&row.path))) && versions.had_earlier(model, row)
}

/// What a quiet rest keeps of an allowance the rests before it took, for the units away at it
/// (D335). A unit away answers what its store held when it comes back, so its rows keep each
/// allowance from the last quiet rest at which it was present until the next one, which holds
/// them to the model exactly: a wrong row that outlives the return crawl is red there.
fn kept_while_away<T: Clone>(
    before: &HashSet<T>,
    away: &HashSet<UnitId>,
    unit: impl Fn(&T) -> UnitId,
) -> Vec<T> {
    before
        .iter()
        .filter(|one| away.contains(&unit(one)))
        .cloned()
        .collect()
}

/// Whether `op` can relax a filter, rule file, exclusion, attribute, or case flag that may have
/// caused a parent folder to store a formerly named root as `Kind::Chain` (D318, V5 seed 824).
fn relaxes_filter(op: &Op) -> bool {
    matches!(
        op.kind,
        OpKind::GlobalExcludesChange
            | OpKind::GitconfigChange
            | OpKind::IgnoreWrite
            | OpKind::IgnoreRemove
            | OpKind::InfoExcludeChange
            | OpKind::GitVanish
            | OpKind::Unhide
            | OpKind::Hydrate
            | OpKind::ReparseRemove
            | OpKind::CasePair
            | OpKind::CaseFlagClear
    ) || op.actions.iter().any(|action| {
        matches!(
            action,
            Action::Hidden { on: false, .. }
                | Action::Recall { on: false, .. }
                | Action::Reparse { on: false, .. }
                | Action::CaseSensitive { .. }
                | Action::Delete { .. }
                | Action::Rename { .. }
        )
    })
}

/// Whether the first publish after a stop may lack a row the last publish showed because the
/// scope moved under it since (D318 by analogy): a root above the row was removed and a filter
/// (skip switch, gitignore/global excludes, noise/exclusion, or attribute/reparse/case flag)
/// relaxed, so the model admits the row now through a folder the index last listed under the
/// stricter filter as a `Chain` entry. Such a folder shows nothing below it until it is read
/// again, as a removed exclusion shows nothing until it is read; the next quiet rest holds the
/// row exactly, so a loss that outlives the read is red there.
fn unread_after_rescope(roots_left: &[(UnitId, String)], skips_off: bool, row: &Row) -> bool {
    skips_off
        && roots_left
            .iter()
            .any(|(unit, root)| *unit == row.unit && within(&folded(&row.path), root))
}

/// Whether a row the first publish after a stop shows, which a publish since the last rest
/// showed and the last publish before the stop did not, lies within a path the scope hid since
/// that rest: an exclusion added or a root removed (seeds 7 and 136). That publish may have
/// hidden the row by scope alone, its entry still stored; once the scope at the open admits the
/// path again the stored entry shows, until the index reads the change that removed it. Its
/// removal was never published as one. The next quiet rest holds the row exactly, so a row that
/// outlives that read is red there.
fn hidden_by_scope(hidden: &[(UnitId, String)], row: &Row) -> bool {
    hidden
        .iter()
        .any(|(unit, path)| *unit == row.unit && within(&folded(&row.path), path))
}

/// Whether `model` currently holds a physical node at `row.path` on `row.unit` with the exact
/// `is_dir`, `kib`, and bias-adjusted `time` of `row` (even if a crawl-filtered ancestor currently
/// hides it from `model.entries_keyed()`).
fn physically_matches_model(model: &Model, row: &Row) -> bool {
    let Some((unit, rel)) = model.locate(std::path::Path::new(&row.path)) else {
        return false;
    };
    if unit != row.unit {
        return false;
    }
    let Some(node) = model.node(unit, &rel) else {
        return false;
    };
    let is_dir = node.kind == Kind::Folder && !node.reparse;
    let kib = if node.kind == Kind::File && !node.reparse {
        node.kib
    } else {
        0
    };
    let time_bias = model.unit(unit).map_or(0, |u| u.time_bias);
    let time = (i64::from(node.time) + i64::from(time_bias))
        .clamp(0, i64::from(u32::MAX)) as u32;
    is_dir == row.is_dir && kib == row.kib && time == row.time
}

/// Whether `row` (or an ancestor folder of `row`) physically arrived on disk (`Create`, `Rename`,
/// `Link`) after `left` AND still matches the physical node in `model` now (V5 seed 325).
fn physically_returned_after(
    returned_at: &HashMap<(UnitId, String), u64>,
    model: &Model,
    row: &Row,
    left: u64,
) -> bool {
    let target = folded(&row.path);
    let arrived = returned_at
        .iter()
        .any(|((unit, path), tick)| *unit == row.unit && *tick > left && within(&target, path));
    arrived && physically_matches_model(model, row)
}

/// Whether a row admitted under the model's current scope would be dropped under one of the
/// undelivered prior scopes (`prior_scopes`), explaining why a wake running before
/// `settings_changed` could lawfully drop it before a stop (V5 seed 6289).
fn dropped_under_prior_scope(prior_scopes: &[Scope], model: &Model, row: &Row) -> bool {
    if prior_scopes.is_empty() {
        return false;
    }
    let units = BTreeSet::from([row.unit]);
    for old in prior_scopes {
        let mut copy = model.clone();
        copy.scope = old.clone();
        if !copy
            .entries_keyed_of(&units)
            .iter()
            .any(|(admitted, _)| admitted == row)
        {
            return true;
        }
    }
    false
}

/// Whether `row` in `after \ before` is merely an already-stored entry from `before` re-projected
/// under a newly added named root's written case spelling after `left` (V5 seed 1981).
fn reprojected_by_added_root(
    roots_added: &[(UnitId, String, u64)],
    before_folded: &HashSet<(UnitId, String, bool, u32, u32)>,
    row: &Row,
    left: u64,
) -> bool {
    let under_added = roots_added.iter().any(|(unit, root, added_at)| {
        *unit == row.unit
            && *added_at > left
            && (row.path == *root
                || (row.path.starts_with(root.as_str())
                    && row.path.as_bytes().get(root.len()) == Some(&b'\\')))
    });
    under_added
        && before_folded.contains(&(row.unit, folded(&row.path), row.is_dir, row.kib, row.time))
}

/// A write to a linked file, before the model takes it (the link allowance, SECTION-SCOPE 3.6):
/// its unit, its link group and the path it was written through, spelled and folded: a name with
/// an unpaired surrogate, which the model never admits, is spelled too (`Model::spelled_path`).
/// `None` for any other action.
fn linked_write(model: &Model, action: &Action) -> Option<(UnitId, u64, String)> {
    let Action::Write { unit, path, .. } = action else {
        return None;
    };
    let node = model.node(*unit, path)?;
    if node.kind != Kind::File || node.link == 0 {
        return None;
    }
    Some((*unit, node.link, folded(&model.spelled_path(*unit, path)?)))
}

/// Whether the model admits a row at `path` (folded) on `unit` now: read at a linked write, which
/// is rare, so a walk of the unit is cheap enough.
fn admits_path(model: &Model, unit: UnitId, path: &str) -> bool {
    model
        .entries_of(&BTreeSet::from([unit]))
        .iter()
        .any(|row| folded(&row.path) == path)
}

/// Takes the fake's calls since the last time: always drains them so aborted calls never leak into
/// a later wake, and when `committed` is true notes each folder a listing read whole as listed at
/// `wake`, by unit and fake key (V5 seed 20: a wake that died or failed to commit must not advance
/// `listed` for `link_stale` / `placeholder_stale`).
fn note_listings(
    calls: &mut Option<Vec<Called>>,
    wake: u64,
    committed: bool,
    listed: &mut HashMap<(UnitId, u128), u64>,
) {
    let taken = calls.as_mut().map(std::mem::take).unwrap_or_default();
    if !committed {
        return;
    }
    for call in taken {
        if let Called::List {
            unit,
            key: Some(key),
            outcome: Outcome::Listed,
            ..
        } = call
        {
            listed.insert((unit, key), wake);
        }
    }
}

/// The folders whose own time an action may move, before the model takes it, by unit and model
/// key: each folder that holds a path the action names, and the path itself when a folder.
fn folders_moved(model: &Model, action: &Action) -> Vec<(UnitId, u64)> {
    let mut out = Vec::new();
    for (unit, rel) in action_paths(action) {
        let above = &rel[..rel.len().saturating_sub(1)];
        for at in [above, rel.as_slice()] {
            let folder = model.node(unit, at).filter(|node| node.kind == Kind::Folder);
            if let Some(node) = folder {
                out.push((unit, node.key));
            }
        }
    }
    out
}

/// The placeholder allowance (D331's addition): a placeholder the index holds no pointer for
/// (never listed as a folder, or forgotten by a rebuild, which keeps only placed folders) is no
/// folder a record in it can climb to, so its row keeps the time its parent's last listing read
/// until that parent lists again. Each pair of a model row and the index row at its path that
/// differs from it only by time, whose folder the model holds as a placeholder, the index holds
/// no pointer for (by fake key) now (`points`) or held none for at the start or the end of a wake
/// from its last action to the end of the first wake that began after it (a later rebuild gives
/// one back, seed 202; a listing in the wake that read the action's records gives one, seed 24),
/// and whose parent has not listed in a later wake than that action (`seen`: each folder's last
/// listing by fake key, each folder's last action by model key, and each folder found with no
/// pointer after its last action, by model key). Named by path and class, never a seed.
fn placeholder_stale(
    model: &Model,
    keys: &KeyMap,
    seen: (
        &HashMap<(UnitId, u128), u64>,
        &HashMap<(UnitId, u64), u64>,
        &HashMap<(UnitId, u64), u64>,
    ),
    points: &dyn Fn(UnitId, u128) -> bool,
    rows: &[Row],
    model_rows: &[Row],
) -> Vec<(Row, Row)> {
    let (listed, moves, unpointed) = seen;
    let index_set: HashSet<&Row> = rows.iter().collect();
    let model_set: HashSet<&Row> = model_rows.iter().collect();
    let unmatched: HashMap<(UnitId, &str), &Row> = model_rows
        .iter()
        .filter(|row| row.is_dir && !index_set.contains(row))
        .map(|row| ((row.unit, row.path.as_str()), row))
        .collect();
    let mut out = Vec::new();
    for row in rows.iter().filter(|row| row.is_dir && !model_set.contains(row)) {
        let Some(wanted) = unmatched.get(&(row.unit, row.path.as_str())) else {
            continue;
        };
        if wanted.demoted != row.demoted || wanted.kib != row.kib {
            continue;
        }
        let Some((unit, rel)) = model.locate(std::path::Path::new(&row.path)) else {
            continue;
        };
        let (Some(node), Some((_, above))) = (model.node(unit, &rel), rel.split_last()) else {
            continue;
        };
        if !node.recall {
            continue;
        }
        let Some(own) = keys.fake.get(&(unit, node.key)) else {
            continue;
        };
        let Some(moved) = moves.get(&(unit, node.key)) else {
            continue;
        };
        if points(unit, *own) && unpointed.get(&(unit, node.key)) != Some(moved) {
            continue;
        }
        let parent = model
            .node(unit, above)
            .and_then(|folder| keys.fake.get(&(unit, folder.key)))
            .and_then(|key| listed.get(&(unit, *key)));
        if parent.is_none_or(|last| last <= moved) {
            out.push(((*wanted).clone(), row.clone()));
        }
    }
    out
}

/// The link allowance (SECTION-SCOPE 3.6): a file written through a name in a folder nothing
/// admits has its record dropped and no other name's folder asked, so another name's row keeps
/// its old size and time until its folder lists. Each pair of a model row and the index row at
/// its path that differs from it only by size and time, whose file a write reached through a
/// name the model did not admit when the write landed, or does not admit now (`writes`: unit,
/// link group, path folded, wake, admitted then), at or after the wake its folder last listed in
/// (`listed`, by fake key). The index judges a record by what it keeps when it reads it, so a
/// name below a refused folder when written has its record dropped even if a root added after
/// lets it in (seed 230). Named by path and class, never a seed.
fn link_stale(
    model: &Model,
    keys: &KeyMap,
    listed: &HashMap<(UnitId, u128), u64>,
    writes: &[(UnitId, u64, String, u64, bool)],
    rows: &[Row],
    model_rows: &[Row],
) -> Vec<(Row, Row)> {
    if writes.is_empty() {
        return Vec::new();
    }
    let index_set: HashSet<&Row> = rows.iter().collect();
    let model_set: HashSet<&Row> = model_rows.iter().collect();
    let admitted: HashSet<(UnitId, String)> = model_rows
        .iter()
        .map(|row| (row.unit, folded(&row.path)))
        .collect();
    let unmatched: HashMap<(UnitId, &str), &Row> = model_rows
        .iter()
        .filter(|row| !row.is_dir && !index_set.contains(row))
        .map(|row| ((row.unit, row.path.as_str()), row))
        .collect();
    let mut out = Vec::new();
    for row in rows.iter().filter(|row| !row.is_dir && !model_set.contains(row)) {
        let Some(wanted) = unmatched.get(&(row.unit, row.path.as_str())) else {
            continue;
        };
        if wanted.demoted != row.demoted {
            continue;
        }
        let Some((unit, rel)) = model.locate(std::path::Path::new(&row.path)) else {
            continue;
        };
        let Some(node) = model.node(unit, &rel) else {
            continue;
        };
        if node.link == 0 {
            continue;
        }
        let Some((_, above)) = rel.split_last() else {
            continue;
        };
        let last = model
            .node(unit, above)
            .and_then(|folder| keys.fake.get(&(unit, folder.key)))
            .and_then(|key| listed.get(&(unit, *key)))
            .copied();
        let stale = writes.iter().any(|(at, link, written, wake, then)| {
            *at == unit
                && *link == node.link
                && (!*then || !admitted.contains(&(unit, written.clone())))
                && last.is_none_or(|last| last <= *wake)
        });
        if stale {
            out.push(((*wanted).clone(), row.clone()));
        }
    }
    out
}

/// The rule entries (`.git`, `.jj`, `.gitignore`, `.ignore`) in each folder above a row, in a
/// tree, for a failure's report.
fn rules_along(model: &Model, row: &Row) -> Vec<String> {
    let mut out = Vec::new();
    let Some(unit) = model.unit(row.unit) else {
        return out;
    };
    let mut at = &unit.root;
    let mut path = unit.mount.clone();
    let parts: Vec<&str> = row.path.split('\\').skip(1).collect();
    for part in &parts[..parts.len().saturating_sub(1)] {
        let Some(index) = at.child(&Name::new(part)) else {
            out.push(format!("{path}\\{part}: not in the tree"));
            break;
        };
        at = &at.children[index];
        path = format!("{path}\\{part}");
        let rules: Vec<String> = at
            .children
            .iter()
            .filter(|child| {
                matches!(
                    child.name.lossy().to_ascii_lowercase().as_str(),
                    ".git" | ".jj" | ".gitignore" | ".ignore"
                )
            })
            .map(|child| {
                format!(
                    "{} {:?} {:?}",
                    child.name.lossy(),
                    child.kind,
                    String::from_utf8_lossy(&child.content)
                )
            })
            .collect();
        if !rules.is_empty() {
            out.push(format!("{path}: {rules:?}"));
        }
    }
    out
}

/// Whether a folder of the model holds two names NTFS keeps apart that Rust's lowercase merges.
fn has_name_pair(model: &Model) -> bool {
    fn visit(node: &Node) -> bool {
        if node.children.len() > 1 && node.children.len() <= 256 {
            for (at, one) in node.children.iter().enumerate() {
                let Some(a) = one.name.to_str() else {
                    continue;
                };
                for two in &node.children[at + 1..] {
                    if let Some(b) = two.name.to_str() {
                        if lowercase_same(&a, &b) && !same_name(&one.name, &two.name) {
                            return true;
                        }
                    }
                }
            }
        }
        node.children.iter().any(visit)
    }
    model.units.iter().any(|unit| visit(&unit.root))
}

// ------------------------------------------------------------------ the toy index

/// What the toy's search side answers from: the rows of the pair it mapped.
#[derive(Default)]
struct Answering {
    rows: Vec<Row>,
    published: bool,
}

/// The toy's search side.
struct ToySearch {
    answering: Rc<RefCell<Answering>>,
    settings: Rc<RefCell<Scope>>,
    prepared: RefCell<Option<model::Prepared>>,
    cache: RefCell<HashMap<(String, Vec<String>, u32), Vec<Row>>>,
}

impl Search for ToySearch {
    /// The toy keeps what it published in memory: it maps nothing.
    fn rows(&self, _store: &dyn Storage) -> Option<Vec<Row>> {
        let answering = self.answering.borrow();
        answering.published.then(|| answering.rows.clone())
    }

    fn query(
        &self,
        _store: &dyn Storage,
        text: &str,
        only_in: &[String],
        limit: usize,
        now: u32,
    ) -> Vec<Row> {
        let key = (text.to_string(), only_in.to_vec(), now);
        let mut cache = self.cache.borrow_mut();
        let answering = self.answering.borrow();
        let mut prepared = self.prepared.borrow_mut();
        if prepared
            .as_ref()
            .is_none_or(|ready| ready.rows != answering.rows)
        {
            *prepared = Some(model::Prepared::new(answering.rows.clone()));
            cache.clear();
        }
        let bucket = self.settings.borrow().bucket;
        let all = cache.entry(key).or_insert_with(|| {
            model::answer_prepared(
                prepared.as_ref().expect("ready"),
                text,
                200,
                only_in,
                now,
                0,
                bucket,
            )
        });
        all.iter().take(limit).cloned().collect()
    }
}

/// One rule the toy breaks, or none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Flaw {
    None,
    /// Answers from the previous batch's crawl.
    PreviousStep,
    /// Never lists a folder again once it was busy: a stale row past its window's end.
    KeepsStale,
    /// Drops one row, untouched or not, from every publish.
    DropsUntouched,
    /// Answers one row with facts it never had.
    WrongFacts,
    /// Keeps an absent unit's rows.
    AnswersAbsent,
    /// Lists before reading a batch's records.
    ListsBeforeRecords,
    /// Lists a watch root before arming it.
    ListsBeforeArm,
    /// Appends a crawl listing after a newer re-list.
    NoStamp,
    /// Places a folder under every listing that names it, whatever its own listing says of
    /// where it is: a folder that moved out of a busy folder answers under both parents until
    /// the busy folder lists again.
    MovedUnderBoth,
    /// Keeps the old facts of a file below a busy folder beside the new ones (the dead bit
    /// ignored), from then on.
    DeadBitBelowBusy,
    /// Publishes a batch before its commit is written and flushed.
    PublishBeforeFlush,
    /// Publishes a batch's removals before its commit is written and flushed.
    DeleteBeforeFlush,
    /// Runs its jobs a step at a wake but asks for no wake to run them: it waits on nothing.
    JobWithoutDeadline,
    /// Resumes at a journal's end after a gap, listing nothing again.
    IgnoresJournalGap,
    /// Not a flaw: retries a busy folder and a refused commit only at a summon, the design's own
    /// route (5.1), so the harness must summon wherever a hold ends or space returns.
    RetriesOnSummon,
    /// Takes a stopped store for a passing error and says its wake found nothing to do.
    GoesOnAfterStop,
    /// Publishes nothing at its open: its first publish comes at the end of its first wake,
    /// after the catch-up.
    OpensSilent,
    /// Opens from its base alone, every commit appended since the last rebuild lost.
    StartsFromBase,
    /// Answers one row with the wrong `demoted` bit.
    WrongDemoted,
    /// Answers each excluded folder's own row.
    AnswersExcludedFolder,
    /// Keeps the delete-on-close scratch files a power loss left: its open sweeps nothing but
    /// the files `CURRENT` names a successor of.
    NoSweepAfterPowerLoss,
}

/// The last content of one listed folder.
#[derive(Clone, Debug)]
struct Known {
    children: Vec<flashrail_index::platform::Child>,
    refused: bool,
    case_sensitive: bool,
    rules: BTreeMap<Vec<u16>, Vec<u8>>,
    stamp: u64,
    /// A placeholder: never listed.
    partial: bool,
    /// Where the folder itself said it is: its parent's key and its name (design 4.2).
    parent: Option<(FolderKey, Vec<u16>)>,
    /// While the folder will not list: the children it answered when it stopped. The design
    /// stores what its filters and scope admitted at the last listing (5.1); the toy keeps every
    /// entry and judges at its walk, so without this a rule input that went away would admit
    /// an entry no listing ever stored.
    answered: Option<Vec<Vec<u16>>>,
    /// Where no listing says what is inside (refused, a placeholder, empty, busy): the
    /// repository folders (`.git`, `.jj`) found by listing them by path, as a named root below
    /// a refused folder is reached.
    marks: Vec<(Vec<u16>, FolderKey)>,
}

/// The names whose bytes the rules read.
const RULE_FILES: &[&str] = &[
    ".gitignore",
    ".ignore",
    ".git",
    "exclude",
    "commondir",
    ".gitconfig",
    "ignore",
    "config",
    "global-excludes",
];

struct Toy {
    flaw: Flaw,
    scope: Scope,
    present: BTreeMap<UnitId, bool>,
    roots: BTreeMap<UnitId, FolderKey>,
    mounts: BTreeMap<UnitId, (String, SourceKind)>,
    cursors: BTreeMap<UnitId, Cursor>,
    committed_cursors: BTreeMap<UnitId, Cursor>,
    armed: BTreeSet<UnitId>,
    known: HashMap<(UnitId, FolderKey), Known>,
    stamp: u64,
    stale: BTreeSet<(UnitId, FolderKey)>,
    never_again: BTreeSet<(UnitId, FolderKey)>,
    /// The base and list the commit point names.
    base: u64,
    list: u64,
    list_len: u64,
    /// The rows of the last flushed commit, and its listings, pending set and stamp.
    durable: Vec<Row>,
    durable_kept: Kept,
    /// The rebuild's snapshot of the listings, beside its rows.
    snapshot_kept: Kept,
    /// Opened since the last wake: the first wake lists every unit again (a start re-lists
    /// every refused folder, design 5.1), each folder that will not list keeping the content
    /// the commit held.
    fresh: bool,
    rows: Vec<Row>,
    previous: Vec<Row>,
    uncommitted: bool,
    answering: Rc<RefCell<Answering>>,
    search: Rc<ToySearch>,
    job: Option<Job>,
    /// The rebuild's snapshot L, and the switch waiting for a refused replace.
    snapshot: Vec<Row>,
    switch_waiting: bool,
    deletes: Vec<String>,
    /// The crawl's held listing: its unit, folder, listing and stamp.
    held: Option<(UnitId, FolderKey, Known)>,
    crawl_at: usize,
    /// Folders the compare crawl a journal gap made due still has to list, by unit.
    compare_left: BTreeMap<UnitId, usize>,
    /// The scope changed since the last wake.
    rescope: bool,
    /// What the settings change since the last crawl asks to list again: every unit (a scope
    /// version change), or the units of removed exclusions and added roots.
    recrawl_all: bool,
    recrawl: BTreeSet<UnitId>,
    /// Each named root below a unit's root: its unit, its exact path and the key of every
    /// folder on the way.
    grafts: Vec<(UnitId, Vec<Vec<u16>>, Vec<FolderKey>)>,
    /// The last publishes, for a failure's report.
    published_log: Vec<String>,
    /// The last tree the toy derived rows from, and those rows.
    last_tree: Option<(Model, Vec<Row>)>,
    /// The settings as the core holds them now.
    settings: Rc<RefCell<Scope>>,
    /// Rule files read by path where no listing holds them: unit, names, bytes.
    overlay: Vec<(UnitId, Vec<Vec<u16>>, Vec<u8>)>,
    /// Where the last tree placed each folder it filled, as written.
    placed: RefCell<HashMap<(UnitId, FolderKey), String>>,
    /// The flaw `DeadBitBelowBusy`: old facts kept beside the new ones.
    dead: Vec<Row>,
    /// The settings and the units changed since the last wake: it reads them again.
    settings_owed: bool,
    volumes_owed: bool,
    /// A summon since the last retry (`RetriesOnSummon`).
    summoned: bool,
    /// The job's last step was refused (a full disk, a scanner's hold): retried at each wake
    /// that happens anyway, with no deadline of its own.
    job_blocked: bool,
    /// The battery saver, as the last power event (or the open) said.
    saver: bool,
    /// The seed's bounds: a list rewrite falls due past `rewrite_floor` bytes (design 4.1).
    bounds: Bounds,
    /// Whether this process made its listing scratch.
    scratch_made: bool,
}

/// The toy's listing scratch, delete-on-close for the length of a crawl and named by the
/// process (the stops before it), so one a power loss left is never the next process's own:
/// the next open's sweep is the only thing that removes it (design 6.3).
fn toy_scratch(store: &FakeStore) -> String {
    format!("scratch-{}.tmp", store.stops_seen)
}

fn list_name(base: u64, list: u64) -> String {
    format!("changes-{base}-{list}.log")
}

fn base_name(base: u64) -> String {
    format!("base-{base}")
}

fn checksum(bytes: &[u8]) -> u64 {
    let mut hash = 0xCBF2_9CE4_8422_2325u64;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01B3);
    }
    hash
}

/// One framed record: length, checksum, bytes.
fn frame(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() + 12);
    out.extend((bytes.len() as u32).to_le_bytes());
    out.extend(checksum(bytes).to_le_bytes());
    out.extend(bytes);
    out
}

/// The toy's rule reader: kinds from what its listings hold, and a file no listing holds read by
/// path through the lister, as the OS opens a file whatever its folder lists.
struct ToyReader<'a> {
    tree: &'a Model,
    fake: RefCell<&'a mut Fake>,
    /// The files read by path that the tree does not hold.
    read: RefCell<Vec<(UnitId, Vec<Vec<u16>>, Vec<u8>)>>,
}

impl ToyReader<'_> {
    /// The unit and the names inside it of a path, `.` and `..` resolved.
    fn split(&self, path: &std::path::Path) -> Option<(UnitId, Vec<String>)> {
        let text = path.to_str()?.replace('/', "\\");
        let parts: Vec<&str> = text.split('\\').filter(|part| !part.is_empty()).collect();
        let unit = self
            .tree
            .units
            .iter()
            .filter(|unit| {
                let mount: Vec<&str> = unit
                    .mount
                    .split('\\')
                    .filter(|part| !part.is_empty())
                    .collect();
                mount.len() <= parts.len()
                    && mount
                        .iter()
                        .zip(&parts)
                        .all(|(one, two)| folded(one) == folded(two))
            })
            .max_by_key(|unit| unit.mount.len())?;
        let skip = unit
            .mount
            .split('\\')
            .filter(|part| !part.is_empty())
            .count();
        let mut names: Vec<String> = Vec::new();
        for part in &parts[skip..] {
            match *part {
                "." => {}
                ".." => {
                    names.pop()?;
                }
                name => names.push(name.to_string()),
            }
        }
        Some((unit.id, names))
    }

    fn in_tree(&self, unit: UnitId, names: &[String]) -> Option<&Node> {
        let mut at = &self.tree.unit(unit)?.root;
        for name in names {
            let index = at.child(&Name::new(name))?;
            at = &at.children[index];
        }
        Some(at)
    }

    fn by_path(&self, unit: UnitId, names: &[String]) -> Option<Vec<u8>> {
        let (name, folder) = names.split_last()?;
        let folder: Vec<Vec<u16>> = folder
            .iter()
            .map(|part| part.encode_utf16().collect())
            .collect();
        let name: Vec<u16> = name.encode_utf16().collect();
        Lister::read(
            &mut **self.fake.borrow_mut(),
            unit,
            &Target::Path(folder),
            &name,
        )
    }
}

impl rules::Reader for ToyReader<'_> {
    fn kind(&self, path: &std::path::Path) -> Option<rules::Kind> {
        let (unit, names) = self.split(path)?;
        if let Some(node) = self.in_tree(unit, &names) {
            return Some(if node.kind == Kind::Folder {
                rules::Kind::Folder
            } else {
                rules::Kind::File
            });
        }
        self.by_path(unit, &names).map(|_| rules::Kind::File)
    }

    fn read(&self, path: &std::path::Path) -> Option<Vec<u8>> {
        let (unit, names) = self.split(path)?;
        if let Some(node) = self.in_tree(unit, &names) {
            return (node.kind == Kind::File).then(|| node.content.clone());
        }
        let bytes = self.by_path(unit, &names)?;
        let units: Vec<Vec<u16>> = names
            .iter()
            .map(|part| part.encode_utf16().collect())
            .collect();
        self.read.borrow_mut().push((unit, units, bytes.clone()));
        Some(bytes)
    }
}

/// Puts a file read by path into a tree: hidden, and in hidden folders where the tree has none,
/// so it is read and never answered.
fn place_overlay(root: &mut Node, names: &[Vec<u16>], bytes: &[u8]) {
    let Some((name, folders)) = names.split_last() else {
        return;
    };
    let mut at = root;
    for folder in folders {
        let index = match at.child(&Name::from_units(folder.clone())) {
            Some(index) => index,
            None => {
                let mut made = Node::folder(Name::from_units(folder.clone()), 0, 0);
                made.hidden = true;
                at.children.push(made);
                at.children.len() - 1
            }
        };
        at = &mut at.children[index];
    }
    if at.child(&Name::from_units(name.clone())).is_none() {
        let mut node = Node::file(Name::from_units(name.clone()), 1, 0);
        node.content = bytes.to_vec();
        node.hidden = true;
        at.children.push(node);
    }
}

/// The last whole record of a file of framed records, and where the whole ones end.
fn last_record(bytes: &[u8]) -> (Option<Vec<u8>>, u64) {
    let mut at = 0usize;
    let mut last = None;
    while at + 12 <= bytes.len() {
        let len = u32::from_le_bytes(bytes[at..at + 4].try_into().expect("four")) as usize;
        let sum = u64::from_le_bytes(bytes[at + 4..at + 12].try_into().expect("eight"));
        if len == 0
            || at + 12 + len > bytes.len()
            || checksum(&bytes[at + 12..at + 12 + len]) != sum
        {
            break;
        }
        last = Some(bytes[at + 12..at + 12 + len].to_vec());
        at += 12 + len;
    }
    (last, at as u64)
}

/// UTF-16 units as hex, four digits each, so a name holds no tab or line end.
fn hex_units(units: &[u16]) -> String {
    units.iter().map(|unit| format!("{unit:04x}")).collect()
}

fn units_hex(text: &str) -> Vec<u16> {
    (0..text.len() / 4)
        .filter_map(|at| u16::from_str_radix(&text[at * 4..at * 4 + 4], 16).ok())
        .collect()
}

fn hex_bytes(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn bytes_hex(text: &str) -> Vec<u8> {
    (0..text.len() / 2)
        .filter_map(|at| u8::from_str_radix(&text[at * 2..at * 2 + 2], 16).ok())
        .collect()
}

/// What a commit holds beside the rows and cursors, as the design's `COMMIT` and list do: every
/// folder's last listing (so a folder that will not list keeps its content across a restart),
/// the pending set (the folders busy or failing), and the stamp counter.
#[derive(Clone, Debug, Default)]
struct Kept {
    known: HashMap<(UnitId, FolderKey), Known>,
    stale: BTreeSet<(UnitId, FolderKey)>,
    stamp: u64,
}

fn encode_kept(kept: &Kept) -> String {
    let mut text = format!("S\t{}\n", kept.stamp);
    let mut folders: Vec<&(UnitId, FolderKey)> = kept.known.keys().collect();
    folders.sort();
    for folder in folders {
        let known = &kept.known[folder];
        let (parent, parent_name) = match &known.parent {
            Some((parent, name)) => (parent.to_string(), hex_units(name)),
            None => ("-".into(), "-".into()),
        };
        text.push_str(&format!(
            "K\t{}\t{}\t{}\t{}\t{}\t{}\t{parent}\t{parent_name}\t{}\n",
            folder.0,
            folder.1,
            known.refused as u8,
            known.partial as u8,
            known.case_sensitive as u8,
            known.stamp,
            kept.stale.contains(folder) as u8
        ));
        for child in &known.children {
            let kind = match child.kind {
                ChildKind::File => 'F',
                ChildKind::Folder => 'D',
                ChildKind::Link => 'L',
                ChildKind::Partial => 'P',
            };
            text.push_str(&format!(
                "k\t{}\t{}\t{kind}\t{}\t{}\t{}\t{}\n",
                hex_units(&child.name),
                child.short.as_deref().map_or("-".into(), hex_units),
                child.kib,
                child.time,
                child.hidden as u8,
                child.key.map_or("-".into(), |key| key.to_string())
            ));
        }
        for (name, bytes) in &known.rules {
            text.push_str(&format!("r\t{}\t{}\n", hex_units(name), hex_bytes(bytes)));
        }
        for (mark, at) in &known.marks {
            text.push_str(&format!("m\t{}\t{at}\n", hex_units(mark)));
        }
        if let Some(answered) = &known.answered {
            text.push_str("A\n");
            for name in answered {
                text.push_str(&format!("a\t{}\n", hex_units(name)));
            }
        }
    }
    text
}

fn decode_kept(text: &str) -> Kept {
    let mut kept = Kept::default();
    let mut at: Option<(UnitId, FolderKey)> = None;
    for line in text.lines() {
        let parts: Vec<&str> = line.split('\t').collect();
        match parts.first() {
            Some(&"S") if parts.len() == 2 => kept.stamp = parts[1].parse().unwrap_or(0),
            Some(&"K") if parts.len() == 10 => {
                let folder = (parts[1].parse().unwrap_or(0), parts[2].parse().unwrap_or(0));
                let parent =
                    (parts[7] != "-").then(|| (parts[7].parse().unwrap_or(0), units_hex(parts[8])));
                kept.known.insert(
                    folder,
                    Known {
                        children: Vec::new(),
                        refused: parts[3] == "1",
                        partial: parts[4] == "1",
                        case_sensitive: parts[5] == "1",
                        rules: BTreeMap::new(),
                        stamp: parts[6].parse().unwrap_or(0),
                        parent,
                        answered: None,
                        marks: Vec::new(),
                    },
                );
                if parts[9] == "1" {
                    kept.stale.insert(folder);
                }
                at = Some(folder);
            }
            Some(&"k") if parts.len() == 8 => {
                let Some(known) = at.and_then(|folder| kept.known.get_mut(&folder)) else {
                    continue;
                };
                known.children.push(flashrail_index::platform::Child {
                    name: units_hex(parts[1]),
                    short: (parts[2] != "-").then(|| units_hex(parts[2])),
                    kind: match parts[3] {
                        "D" => ChildKind::Folder,
                        "L" => ChildKind::Link,
                        "P" => ChildKind::Partial,
                        _ => ChildKind::File,
                    },
                    kib: parts[4].parse().unwrap_or(0),
                    time: parts[5].parse().unwrap_or(0),
                    hidden: parts[6] == "1",
                    key: (parts[7] != "-").then(|| parts[7].parse().unwrap_or(0)),
                });
            }
            Some(&"r") if parts.len() == 3 => {
                if let Some(known) = at.and_then(|folder| kept.known.get_mut(&folder)) {
                    known.rules.insert(units_hex(parts[1]), bytes_hex(parts[2]));
                }
            }
            Some(&"m") if parts.len() == 3 => {
                if let Some(known) = at.and_then(|folder| kept.known.get_mut(&folder)) {
                    known
                        .marks
                        .push((units_hex(parts[1]), parts[2].parse().unwrap_or(0)));
                }
            }
            Some(&"A") if parts.len() == 1 => {
                if let Some(known) = at.and_then(|folder| kept.known.get_mut(&folder)) {
                    known.answered = Some(Vec::new());
                }
            }
            Some(&"a") if parts.len() == 2 => {
                if let Some(answered) = at
                    .and_then(|folder| kept.known.get_mut(&folder))
                    .and_then(|known| known.answered.as_mut())
                {
                    answered.push(units_hex(parts[1]));
                }
            }
            _ => {}
        }
    }
    kept
}

fn encode(rows: &[Row], cursors: &BTreeMap<UnitId, Cursor>, kept: &Kept) -> Vec<u8> {
    let mut text = encode_kept(kept);
    for (unit, cursor) in cursors {
        let fingerprint = match cursor.fingerprint {
            Some(seen) => format!(
                "{},{},{},{}",
                seen.usn, seen.file_ref, seen.reason, seen.time
            ),
            None => "-".into(),
        };
        text.push_str(&format!(
            "C\t{unit}\t{}\t{}\t{fingerprint}\n",
            cursor.journal, cursor.usn
        ));
    }
    for row in rows {
        text.push_str(&format!(
            "R\t{}\t{}\t{}\t{}\t{}\t{}\n",
            row.unit, row.is_dir as u8, row.kib, row.time, row.demoted as u8, row.path
        ));
    }
    text.into_bytes()
}

fn decode(bytes: &[u8]) -> (Vec<Row>, BTreeMap<UnitId, Cursor>, Kept) {
    let text = String::from_utf8_lossy(bytes);
    let kept = decode_kept(&text);
    let mut rows = Vec::new();
    let mut cursors = BTreeMap::new();
    for line in text.lines() {
        let parts: Vec<&str> = line.splitn(7, '\t').collect();
        match parts.first() {
            Some(&"C") if parts.len() >= 5 => {
                let numbers: Vec<u128> = parts[4]
                    .split(',')
                    .filter_map(|part| part.parse().ok())
                    .collect();
                let fingerprint = (numbers.len() == 4).then(|| Fingerprint {
                    usn: numbers[0] as u64,
                    file_ref: numbers[1],
                    reason: numbers[2] as u32,
                    time: numbers[3] as u32,
                });
                cursors.insert(
                    parts[1].parse().unwrap_or(0),
                    Cursor {
                        journal: parts[2].parse().unwrap_or(0),
                        usn: parts[3].parse().unwrap_or(0),
                        fingerprint,
                    },
                );
            }
            Some(&"R") if parts.len() == 7 => rows.push(Row {
                unit: parts[1].parse().unwrap_or(0),
                is_dir: parts[2] == "1",
                kib: parts[3].parse().unwrap_or(0),
                time: parts[4].parse().unwrap_or(0),
                demoted: parts[5] == "1",
                path: parts[6].to_string(),
            }),
            _ => {}
        }
    }
    (rows, cursors, kept)
}

impl IndexUnderTest for Toy {
    type Config = Flaw;

    fn open(
        fake: &mut Fake,
        owner: u32,
        settings: Rc<RefCell<Scope>>,
        bounds: Bounds,
        flaw: &Flaw,
    ) -> Result<Self, StoreError> {
        Toy::open(fake, owner, *flaw, settings, bounds)
    }

    fn wake(&mut self, fake: &mut Fake) -> Woke {
        let woke = match self.wake_inner(fake) {
            Woke::Died if self.flaw == Flaw::GoesOnAfterStop => Woke::Idle,
            woke => woke,
        };
        self.published_log.push(format!(
            "woke {woke:?}: uncommitted {} stale {} job {:?} known {} present {:?} switch waiting {} deletes {:?} full {} held {:?}",
            self.uncommitted,
            self.stale.len(),
            self.job,
            self.known.len(),
            self.present,
            self.switch_waiting,
            self.deletes,
            fake.store.full,
            fake.store.holders
        ));
        if self.published_log.len() > 40 {
            self.published_log.remove(0);
        }
        woke
    }

    /// The toy's retries ride every wake, so a summon asks nothing more of it, but for
    /// `RetriesOnSummon`, whose retries ride summons alone.
    fn summon(&mut self, _fake: &mut Fake) {
        self.summoned = true;
    }

    fn hide(&mut self, _fake: &mut Fake) {}

    fn settings_changed(&mut self, _fake: &mut Fake) {
        self.settings_owed = true;
    }

    fn volumes_changed(&mut self, _fake: &mut Fake) {
        self.volumes_owed = true;
    }

    /// The battery saver is read here and at an open, never polled.
    fn power_changed(&mut self, fake: &mut Fake) {
        self.saver = fake.power.saver();
    }

    fn search(&self) -> Rc<dyn Search> {
        self.search.clone()
    }

    fn start(&mut self, job: Job) {
        if self.job.is_none() {
            self.job = Some(job);
        }
    }

    fn abandon(&mut self, fake: &mut Fake) {
        if matches!(self.job, Some(Job::Rebuild(_))) && !self.switch_waiting {
            self.deletes.push(base_name(self.base + 1));
            self.deletes.push(list_name(self.base + 1, 0));
            self.job = None;
            self.retry_deletes(fake);
        }
    }

    fn file(&self, role: Held) -> Option<String> {
        Some(match role {
            Held::Current => "CURRENT".to_string(),
            Held::List => list_name(self.base, self.list),
            Held::OldBase => base_name(self.base),
        })
    }

    fn durable_cursor(&self, unit: UnitId) -> Option<Cursor> {
        self.committed_cursors.get(&unit).copied()
    }

    /// A job that can take its next step asks for a wake now; nothing else of the toy has a
    /// timer (design 5.1: no retry timer exists). A job step the store refused, a switch that
    /// waits for a scanner, and a rebuild under the battery saver wait for a wake that happens
    /// anyway.
    fn next_deadline(&self, fake: &Fake) -> Option<u64> {
        let paused = matches!(self.job, Some(Job::Rebuild(_))) && self.saver;
        (self.job.is_some()
            && !self.switch_waiting
            && !self.job_blocked
            && !paused
            && self.flaw != Flaw::JobWithoutDeadline)
            .then_some(fake.clock.millis)
    }

    fn job_steps(&self) -> JobSteps {
        JobSteps {
            rebuild: 3,
            switch: 3,
            rewrite: 3,
        }
    }

    fn answers_through_the_model(&self) -> bool {
        true
    }

    fn settled(&self) -> bool {
        self.job.is_none() && !self.switch_waiting && !self.uncommitted
    }

    fn explain(&self, _store: &dyn Storage, row: &Row) -> String {
        let folder = row
            .path
            .rsplit_once(['\\', '/'])
            .map(|(dir, _)| std::path::PathBuf::from(dir))
            .unwrap_or_default();
        let tree = self.tree();
        let along = tree
            .locate(&folder)
            .map(|(unit, rel)| {
                self.describe(
                    unit,
                    &rel.iter().map(|name| name.lossy()).collect::<Vec<_>>(),
                )
            })
            .unwrap_or_default();
        let at = |rows: &[Row]| -> Vec<Row> {
            rows.iter()
                .filter(|other| folded(&other.path) == folded(&row.path))
                .cloned()
                .collect()
        };
        format!(
            "its listings along the path {along:#?}\n  its rules along the path {:?}\n  at that path: its rows {:?}, its durable rows {:?}, its search side {:?}\n  stale {:?} uncommitted {} present {:?} base {} list {} job {:?}\n  its last publishes {:?}",
            rules_along(&tree, row),
            at(&self.rows),
            at(&self.durable),
            at(&self.answering.borrow().rows),
            self.stale,
            self.uncommitted,
            self.present,
            self.base,
            self.list,
            self.job,
            self.published_log
        )
    }
}

impl Toy {
    /// Opens the index on the fake's store: the lock, the commit point, the last whole record,
    /// every file the commit point does not name deleted, then the first publish.
    fn open(
        fake: &mut Fake,
        owner: u32,
        flaw: Flaw,
        settings: Rc<RefCell<Scope>>,
        bounds: Bounds,
    ) -> Result<Self, StoreError> {
        fake.store.site = "open: lock";
        fake.store.lock(owner)?;
        let mut toy = Self::blank(fake, flaw, settings, bounds);
        toy.read_durable(fake, flaw)?;
        Ok(toy)
    }

    fn blank(fake: &mut Fake, flaw: Flaw, settings: Rc<RefCell<Scope>>, bounds: Bounds) -> Self {
        let answering = Rc::new(RefCell::new(Answering::default()));
        let search = Rc::new(ToySearch {
            answering: answering.clone(),
            settings: settings.clone(),
            prepared: RefCell::new(None),
            cache: RefCell::new(HashMap::new()),
        });
        let scope = settings.borrow().clone();
        Self {
            flaw,
            scope,
            present: BTreeMap::new(),
            roots: BTreeMap::new(),
            mounts: BTreeMap::new(),
            cursors: BTreeMap::new(),
            committed_cursors: BTreeMap::new(),
            armed: BTreeSet::new(),
            known: HashMap::new(),
            stamp: 0,
            stale: BTreeSet::new(),
            never_again: BTreeSet::new(),
            base: 0,
            list: 0,
            list_len: 0,
            durable: Vec::new(),
            durable_kept: Kept::default(),
            snapshot_kept: Kept::default(),
            fresh: true,
            rows: Vec::new(),
            previous: Vec::new(),
            uncommitted: false,
            answering,
            search,
            job: None,
            snapshot: Vec::new(),
            switch_waiting: false,
            deletes: Vec::new(),
            held: None,
            crawl_at: 0,
            compare_left: BTreeMap::new(),
            rescope: false,
            recrawl_all: false,
            recrawl: BTreeSet::new(),
            grafts: Vec::new(),
            published_log: Vec::new(),
            last_tree: None,
            settings,
            overlay: Vec::new(),
            placed: RefCell::new(HashMap::new()),
            dead: Vec::new(),
            settings_owed: false,
            volumes_owed: false,
            summoned: false,
            job_blocked: false,
            saver: fake.power.saver(),
            bounds,
            scratch_made: false,
        }
    }

    /// The toy's own durable state: its commit point, its last whole record, every file the
    /// commit point does not name deleted, then the first publish.
    fn read_durable(&mut self, fake: &mut Fake, flaw: Flaw) -> Result<(), StoreError> {
        let toy = self;
        if let Ok(current) = fake.store.read("CURRENT") {
            let (record, _) = last_record(&current);
            if let Some(record) = record {
                let text = String::from_utf8_lossy(&record).to_string();
                let mut parts = text.split_whitespace();
                toy.base = parts.next().and_then(|part| part.parse().ok()).unwrap_or(0);
                toy.list = parts.next().and_then(|part| part.parse().ok()).unwrap_or(0);
            }
        }
        let base = fake
            .store
            .read(&base_name(toy.base))
            .ok()
            .and_then(|bytes| last_record(&bytes).0);
        let list = fake.store.read(&list_name(toy.base, toy.list)).ok();
        let (record, whole) = match &list {
            Some(_) if flaw == Flaw::StartsFromBase => (None, 0),
            Some(bytes) => last_record(bytes),
            None => (None, 0),
        };
        toy.list_len = whole;
        if let Some(bytes) = record.or(base) {
            let (rows, cursors, kept) = decode(&bytes);
            toy.durable = rows.clone();
            toy.rows = rows;
            toy.cursors = cursors.clone();
            toy.committed_cursors = cursors;
            toy.known = kept.known.clone();
            toy.stale = kept.stale.clone();
            // The stamp counter restarts above the last durable commit's (design 4.1).
            toy.stamp = kept.stamp + 1;
            toy.durable_kept = kept;
        }
        // Everything the commit point does not name goes.
        let named = [
            "LOCK".to_string(),
            "CURRENT".to_string(),
            base_name(toy.base),
            list_name(toy.base, toy.list),
        ];
        for file in fake.store.files() {
            if flaw == Flaw::NoSweepAfterPowerLoss && file.starts_with("scratch-") {
                continue;
            }
            if !named.contains(&file) {
                toy.deletes.push(file);
            }
        }
        toy.retry_deletes(fake);
        // A delete is a write point: a stop there ends this open.
        if fake.store.stopped {
            return Err(StoreError::Stopped);
        }
        // The listing scratch, delete-on-close and held for the process's life: a kill closes
        // it, a power loss leaves it for the next open's sweep (design 6.3). It is the open's
        // first write, so a seed that stops at an open's first write stops here.
        let scratch = toy_scratch(&fake.store);
        fake.store.site = "open: scratch";
        match fake.store.create(&scratch, true) {
            Ok(()) => toy.scratch_made = true,
            Err(StoreError::Stopped) => return Err(StoreError::Stopped),
            Err(_) => {}
        }
        if list.is_none() {
            // A first open: an empty list, named by the commit point.
            fake.store.site = "open: first list";
            fake.store.create(&list_name(0, 0), false)?;
            fake.store.flush(&list_name(0, 0))?;
            toy.write_current(fake, 0, 0)?;
        }
        // Resume the cursors before the crawl, so the crawl sees what the records after describe.
        for unit in fake.derive() {
            toy.present.insert(unit.id, unit.present);
            fake.resume(unit.id, toy.cursors.get(&unit.id).copied());
        }
        if flaw != Flaw::OpensSilent {
            let durable = toy.durable.clone();
            toy.publish(fake, durable, "open");
        }
        Ok(())
    }

    fn write_current(&mut self, fake: &mut Fake, base: u64, list: u64) -> Result<(), StoreError> {
        fake.store.site = "switch: CURRENT.tmp";
        fake.store.create("CURRENT.tmp", false)?;
        fake.store.write(
            "CURRENT.tmp",
            0,
            &frame(format!("{base} {list}").as_bytes()),
        )?;
        fake.store.flush("CURRENT.tmp")?;
        fake.store.site = "switch: replace CURRENT";
        fake.store.replace("CURRENT.tmp", "CURRENT")?;
        fake.store.site = "switch: flush CURRENT";
        fake.store.flush("CURRENT")?;
        Ok(())
    }

    fn retry_deletes(&mut self, fake: &mut Fake) {
        let mut kept = Vec::new();
        for file in std::mem::take(&mut self.deletes) {
            fake.store.site = "delete an unnamed file";
            match fake.store.delete(&file) {
                Ok(()) | Err(StoreError::Missing) => {}
                Err(_) => kept.push(file),
            }
        }
        self.deletes = kept;
    }

    /// Publishes rows: the search side maps the pair they came from, then answers from them.
    fn publish(&mut self, fake: &mut Fake, mut rows: Vec<Row>, why: &str) {
        match self.flaw {
            Flaw::PreviousStep => rows = std::mem::replace(&mut self.previous, rows),
            Flaw::WrongFacts => {
                if let Some(row) = rows.iter_mut().find(|row| !row.is_dir) {
                    row.kib += 7;
                }
            }
            Flaw::DropsUntouched => {
                if rows.len() > 3 {
                    let at = rows.len() / 2;
                    rows.remove(at);
                }
            }
            Flaw::WrongDemoted => {
                if let Some(row) = rows.iter_mut().find(|row| !row.demoted) {
                    row.demoted = true;
                }
            }
            Flaw::AnswersExcludedFolder => {
                if let Some((tree, _)) = &self.last_tree {
                    for excluded in &self.scope.excluded {
                        let Some((unit, rel)) = tree.locate(std::path::Path::new(excluded)) else {
                            continue;
                        };
                        let (Some(node), Some(path)) =
                            (tree.node(unit, &rel), tree.path_of(unit, &rel))
                        else {
                            continue;
                        };
                        let row = Row {
                            unit,
                            path,
                            is_dir: node.walked_as_folder(),
                            kib: 0,
                            time: node.time,
                            demoted: false,
                        };
                        if node.kind == Kind::Folder && !rows.contains(&row) {
                            rows.push(row);
                        }
                    }
                }
            }
            _ => {}
        }
        // A unit derivation takes absent leaves the search set at once, whatever the list
        // holds (design 8): membership is not a list write.
        if self.flaw != Flaw::AnswersAbsent {
            rows.retain(|row| self.present.get(&row.unit) != Some(&false));
        }
        self.published_log.push(format!(
            "published {} rows ({why}), uncommitted {}, job {:?}",
            rows.len(),
            self.uncommitted,
            self.job
        ));
        if self.published_log.len() > 40 {
            self.published_log.remove(0);
        }
        fake.reach(FakePoint::PublishThenMap);
        let mut answering = self.answering.borrow_mut();
        answering.rows = rows;
        answering.published = true;
    }

    /// Everything this toy knows, as a tree the model's own functions read.
    fn tree(&self) -> Model {
        self.placed.borrow_mut().clear();
        let mut units = Vec::new();
        for (unit, root) in &self.roots {
            let (mount, source) = self
                .mounts
                .get(unit)
                .cloned()
                .unwrap_or_else(|| (String::new(), SourceKind::Journal));
            let present = self.present.get(unit).copied().unwrap_or(false)
                || self.flaw == Flaw::AnswersAbsent;
            let mut node = Node::folder(Name::new(""), *root as u64, 0);
            self.fill(*unit, *root, &mut node, &mut Vec::new(), &mount);
            // Named roots the tree from the unit's root does not reach (below a refused
            // folder): placed by the path their own listings gave.
            for (graft_unit, path, keys) in &self.grafts {
                if graft_unit != unit {
                    continue;
                }
                let mut at = &mut node;
                for (depth, name) in path.iter().enumerate() {
                    let index = match at.exact(&Name::from_units(name.clone())) {
                        Some(index) => index,
                        None => {
                            // No listing of the parent names it (refused, or never listed while
                            // busy), so the toy has no facts for its row: kept out of the walk
                            // from above as hidden, walked only as the named root's path.
                            let mut made =
                                Node::folder(Name::from_units(name.clone()), keys[depth] as u64, 0);
                            made.hidden = true;
                            // Its own listing gives what is below it, with their facts, so the
                            // next name along the path is found there, as is anything a named
                            // root above walks.
                            let written: String = path[..=depth]
                                .iter()
                                .map(|name| format!("\\{}", String::from_utf16_lossy(name)))
                                .collect();
                            self.fill(
                                *unit,
                                keys[depth],
                                &mut made,
                                &mut keys[..depth].to_vec(),
                                &format!("{mount}{written}"),
                            );
                            at.children.push(made);
                            at.children.len() - 1
                        }
                    };
                    at = &mut at.children[index];
                }
            }
            for (overlay_unit, names, bytes) in &self.overlay {
                if overlay_unit == unit {
                    place_overlay(&mut node, names, bytes);
                }
            }
            units.push(Unit {
                id: *unit,
                mount,
                source: if source == SourceKind::Journal {
                    Source::Journal
                } else {
                    Source::Watch
                },
                present,
                time_bias: 0,
                root: node,
            });
        }
        Model::new(units, self.scope.clone())
    }

    /// Fills a folder from its listing, and each folder below from its own; `above` holds the
    /// folders it is inside, `path` where it is placed, as written.
    fn fill(
        &self,
        unit: UnitId,
        key: FolderKey,
        into: &mut Node,
        above: &mut Vec<FolderKey>,
        path: &str,
    ) {
        let Some(known) = self.known.get(&(unit, key)) else {
            return;
        };
        self.placed
            .borrow_mut()
            .insert((unit, key), path.to_string());
        into.refused = known.refused;
        into.recall |= known.partial;
        into.case_sensitive = known.case_sensitive;
        // Repository folders found by path where no listing names them: read, never answered
        // from here (a named root through one walks its own listing).
        let marks = |into: &mut Node, above: &mut Vec<FolderKey>| {
            for (mark, at) in &known.marks {
                if known.children.iter().any(|child| child.name == *mark)
                    || *at == key
                    || above.contains(at)
                {
                    continue;
                }
                let mut node = Node::folder(Name::from_units(mark.clone()), *at as u64, 0);
                node.hidden = true;
                above.push(key);
                let below = format!("{path}\\{}", String::from_utf16_lossy(mark));
                self.fill(unit, *at, &mut node, above, &below);
                above.pop();
                into.children.push(node);
            }
        };
        if known.refused {
            // Never entered, but its rule files govern a named root below it.
            for (name, bytes) in &known.rules {
                let mut node = Node::file(Name::from_units(name.clone()), 1, 0);
                node.content = bytes.clone();
                into.children.push(node);
            }
            marks(into, above);
            return;
        }
        let stale = self.stale.contains(&(unit, key));
        for child in &known.children {
            // A folder that will not list had its repository folders looked for by path just
            // now: one its last listing named and that is gone no longer makes a repository.
            if stale
                && child.kind != ChildKind::File
                && [".git", ".jj"]
                    .iter()
                    .any(|mark| mark.eq_ignore_ascii_case(&String::from_utf16_lossy(&child.name)))
                && !known.marks.iter().any(|(mark, _)| *mark == child.name)
            {
                continue;
            }
            let name = Name::from_units(child.name.clone());
            // A folder carries the fake's key, so the model's identities name the real folder.
            let mut node = match child.kind {
                ChildKind::File => Node::file(name, child.kib, child.time),
                _ => Node::folder(name, child.key.unwrap_or(0) as u64, child.time),
            };
            node.hidden = child.hidden;
            node.reparse = child.kind == ChildKind::Link;
            node.recall = child.kind == ChildKind::Partial;
            if let Some(bytes) = known.rules.get(&child.name) {
                node.content = bytes.clone();
            }
            if matches!(
                child.kind,
                ChildKind::Folder | ChildKind::Partial | ChildKind::Link
            ) {
                if let Some(child_key) = child.key {
                    // A folder is placed where its own newest listing says it is, confirmed by
                    // this listing (design 4.2): a stale parent's listing places nothing that
                    // moved away. A folder whose own listing is stale (busy or failing) has no
                    // newer word on where it is, so the listing that names it places it.
                    let placed = self.flaw == Flaw::MovedUnderBoth
                        || self.stale.contains(&(unit, child_key))
                        || self.known.get(&(unit, child_key)).is_none_or(|own| {
                            own.parent
                                .as_ref()
                                .is_none_or(|(parent, name)| *parent == key && *name == child.name)
                        });
                    // Two stale listings can each name the other's folder as a child: a folder
                    // is never placed inside itself.
                    if !placed || child_key == key || above.contains(&child_key) {
                        continue;
                    }
                    // Its content is usable only where it was listed (design 4.2): a folder
                    // that will not list and has moved since is placed with no content until it
                    // lists again.
                    let usable = !self.stale.contains(&(unit, child_key))
                        || self.known.get(&(unit, child_key)).is_none_or(|own| {
                            own.parent
                                .as_ref()
                                .is_none_or(|(parent, name)| *parent == key && *name == child.name)
                        });
                    if usable {
                        above.push(key);
                        let below = format!("{path}\\{}", String::from_utf16_lossy(&child.name));
                        self.fill(unit, child_key, &mut node, above, &below);
                        above.pop();
                    }
                }
            }
            into.children.push(node);
        }
        // Rule files read by name in a folder that would not list: read, never answered (the
        // toy has no facts for them), so kept out of the walk as hidden.
        for (name, bytes) in &known.rules {
            if !known.children.iter().any(|child| child.name == *name) {
                let mut node = Node::file(Name::from_units(name.clone()), 1, 0);
                node.content = bytes.clone();
                node.hidden = true;
                into.children.push(node);
            }
        }
        marks(into, above);
    }

    /// The written path of a known folder, found from its unit's root through the listings.
    fn path_of_known(&self, unit: UnitId, key: FolderKey) -> Option<String> {
        let (mount, _) = self.mounts.get(&unit)?;
        let root = *self.roots.get(&unit)?;
        let mut queue = vec![(root, mount.clone())];
        let mut seen = BTreeSet::new();
        while let Some((at, path)) = queue.pop() {
            if at == key {
                return Some(path);
            }
            if !seen.insert(at) {
                continue;
            }
            if let Some(known) = self.known.get(&(unit, at)) {
                for child in &known.children {
                    if let Some(child_key) = child.key {
                        queue.push((
                            child_key,
                            format!("{path}\\{}", String::from_utf16_lossy(&child.name)),
                        ));
                    }
                }
            }
        }
        None
    }

    /// Reads by path the rule files a walk reads by path (a repository's exclude chain and the
    /// global configs, design 3.2), keeping those no listing holds: below a refused folder, a
    /// placeholder, a link, or a folder busy since before it was ever listed.
    /// Answers the tree with what it read placed in it.
    fn read_rules_by_path(&mut self, fake: &mut Fake) -> Model {
        self.overlay.clear();
        let mut base = self.tree();
        let mut repositories: Vec<PathBuf> = Vec::new();
        // `.git` or `.jj` in any case, compared unit by unit.
        fn marks_a_repository(name: &Name) -> bool {
            let lower: Vec<u16> = name
                .units()
                .iter()
                .map(|&unit| {
                    if (0x41..=0x5A).contains(&unit) {
                        unit + 0x20
                    } else {
                        unit
                    }
                })
                .collect();
            lower == ".git".encode_utf16().collect::<Vec<u16>>()
                || lower == ".jj".encode_utf16().collect::<Vec<u16>>()
        }
        fn visit(node: &Node, path: &mut String, out: &mut Vec<PathBuf>) {
            if node
                .children
                .iter()
                .any(|child| marks_a_repository(&child.name))
            {
                out.push(PathBuf::from(format!("{path}\\")));
            }
            for child in &node.children {
                if child.kind != Kind::Folder {
                    continue;
                }
                if let Some(name) = child.name.to_str() {
                    let was = path.len();
                    path.push('\\');
                    path.push_str(&name);
                    visit(child, path, out);
                    path.truncate(was);
                }
            }
        }
        for unit in &base.units {
            if unit.present {
                visit(&unit.root, &mut unit.mount.clone(), &mut repositories);
            }
        }
        let reader = ToyReader {
            tree: &base,
            fake: RefCell::new(fake),
            read: RefCell::new(Vec::new()),
        };
        for repository in &repositories {
            for path in rules::exclude_chain(repository, &reader) {
                let _ = rules::Reader::read(&reader, &path);
            }
        }
        // `global` reads the configs; the excludes file it names is read here.
        if let Some(excludes) = rules::global(&self.scope.env, &reader).excludes {
            let _ = rules::Reader::read(&reader, &excludes);
        }
        self.overlay = reader.read.into_inner();
        for unit in &mut base.units {
            for (overlay_unit, names, bytes) in &self.overlay {
                if *overlay_unit == unit.id {
                    place_overlay(&mut unit.root, names, bytes);
                }
            }
        }
        base
    }

    /// Debugging: the toy's listings along a path, from the unit's root.
    fn describe(&self, unit: UnitId, names: &[String]) -> Vec<String> {
        let mut out = Vec::new();
        let Some(mut key) = self.roots.get(&unit).copied() else {
            return vec![format!("no root for unit {unit}")];
        };
        for name in std::iter::once(&String::new()).chain(names) {
            if !name.is_empty() {
                let Some(next) = self.known.get(&(unit, key)).and_then(|known| {
                    known
                        .children
                        .iter()
                        .find(|child| {
                            String::from_utf16_lossy(&child.name).eq_ignore_ascii_case(name)
                        })
                        .map(|child| (child.key, child.kind))
                }) else {
                    out.push(format!("{name}: not a child"));
                    return out;
                };
                match next {
                    (Some(child), _) => key = child,
                    (None, kind) => {
                        out.push(format!("{name}: {kind:?} with no key"));
                        return out;
                    }
                }
            }
            out.push(match self.known.get(&(unit, key)) {
                Some(known) => format!(
                    "{name} key {key}: stale {} refused {} partial {} parent {:?} children {:?}",
                    self.stale.contains(&(unit, key)),
                    known.refused,
                    known.partial,
                    known
                        .parent
                        .as_ref()
                        .map(|(parent, name)| (*parent, String::from_utf16_lossy(name))),
                    known
                        .children
                        .iter()
                        .map(|child| format!(
                            "{} {:?}{} {} KiB at {}",
                            String::from_utf16_lossy(&child.name),
                            child.kind,
                            if child.hidden { " hidden" } else { "" },
                            child.kib,
                            child.time
                        ))
                        .collect::<Vec<_>>()
                ),
                None => format!(
                    "{name} key {key}: never listed, stale {}",
                    self.stale.contains(&(unit, key))
                ),
            });
        }
        out
    }

    fn next_stamp(&mut self) -> u64 {
        self.stamp += 1;
        self.stamp
    }

    /// Lists one folder into what the toy knows, keeping the last content of a folder that is
    /// busy, failing or gone; `false` when the listing failed.
    /// The repository folders inside the folder at `path`, each found by listing it by path.
    fn marks_by_path(
        fake: &mut Fake,
        unit: UnitId,
        path: &[Vec<u16>],
    ) -> Vec<(Vec<u16>, FolderKey)> {
        let mut out = Vec::new();
        for mark in [".git", ".jj"] {
            let name: Vec<u16> = mark.encode_utf16().collect();
            let mut at = path.to_vec();
            at.push(name);
            let listing = fake.list(unit, &Target::Path(at));
            if matches!(listing.outcome, Outcome::Gone(_)) {
                continue;
            }
            if let (Some(key), Some(found)) = (listing.key, listing.path.last()) {
                out.push((found.clone(), key));
            }
        }
        out
    }

    fn list_one(
        &mut self,
        fake: &mut Fake,
        unit: UnitId,
        key: FolderKey,
    ) -> (bool, Vec<FolderKey>) {
        self.list_target(fake, unit, Target::Key(key), key).1
    }

    /// Lists a folder named by a target, recording it under `key`, or under the key the
    /// listing reports when `key` is 0; the listing's path and key come back as well.
    fn list_target(
        &mut self,
        fake: &mut Fake,
        unit: UnitId,
        target: Target,
        key: FolderKey,
    ) -> (
        Option<(Vec<Vec<u16>>, FolderKey, Outcome)>,
        (bool, Vec<FolderKey>),
    ) {
        if key != 0 && self.flaw == Flaw::KeepsStale && self.never_again.contains(&(unit, key)) {
            let kept = self
                .known
                .get(&(unit, key))
                .map(|known| child_folders(&known.children))
                .unwrap_or_default();
            return (None, (true, kept));
        }
        let stamp = self.next_stamp();
        let listing = fake.list(unit, &target);
        let key = if key != 0 {
            key
        } else {
            listing.key.unwrap_or(0)
        };
        let reached = (key != 0).then(|| (listing.path.clone(), key, listing.outcome));
        (reached, self.record(fake, unit, key, listing, stamp))
    }

    fn record(
        &mut self,
        fake: &mut Fake,
        unit: UnitId,
        key: FolderKey,
        listing: flashrail_index::platform::Listing,
        stamp: u64,
    ) -> (bool, Vec<FolderKey>) {
        if key == 0 {
            return (false, Vec::new());
        }
        match listing.outcome {
            Outcome::Listed | Outcome::Refused | Outcome::Partial => {
                let mut rules = BTreeMap::new();
                for child in &listing.children {
                    let name = String::from_utf16_lossy(&child.name);
                    if child.kind == ChildKind::File
                        && RULE_FILES
                            .iter()
                            .any(|rule| rule.eq_ignore_ascii_case(&name))
                    {
                        if let Some(bytes) = fake.read(unit, &Target::Key(key), &child.name) {
                            rules.insert(child.name.clone(), bytes);
                        }
                    }
                }
                // An empty listing is read by name as well: a link lists empty here.
                if matches!(listing.outcome, Outcome::Refused | Outcome::Partial)
                    || listing.children.is_empty()
                {
                    // A folder whose listing is refused, or a placeholder never listed, still
                    // has rule files a walk reads by name: those below it, a repository's
                    // `info\exclude`, the global excludes file.
                    for name in RULE_FILES {
                        let units: Vec<u16> = name.encode_utf16().collect();
                        if let Some(bytes) = fake.read(unit, &Target::Key(key), &units) {
                            rules.insert(units, bytes);
                        }
                    }
                }
                let marks = if matches!(listing.outcome, Outcome::Refused | Outcome::Partial)
                    || listing.children.is_empty()
                {
                    Self::marks_by_path(fake, unit, &listing.path)
                } else {
                    Vec::new()
                };
                let children = listing.children;
                let folders = child_folders(&children);
                self.known.insert(
                    (unit, key),
                    Known {
                        // No listing order is trusted (design 3.2): kept sorted by exact name.
                        children: sorted_children(children),
                        refused: listing.outcome == Outcome::Refused,
                        partial: listing.outcome == Outcome::Partial,
                        case_sensitive: listing.case_sensitive,
                        rules,
                        stamp,
                        parent: listing.parent,
                        answered: None,
                        marks,
                    },
                );
                self.stale.remove(&(unit, key));
                (true, folders)
            }
            Outcome::Busy | Outcome::Failed(_) => {
                self.stale.insert((unit, key));
                if self.flaw == Flaw::KeepsStale {
                    self.never_again.insert((unit, key));
                }
                // A folder that will not list still has rule files read by name: the content
                // stays the last listing's, the rules are read now.
                let mut rules = BTreeMap::new();
                for name in RULE_FILES {
                    let units: Vec<u16> = name.encode_utf16().collect();
                    if let Some(bytes) = fake.read(unit, &Target::Key(key), &units) {
                        rules.insert(units, bytes);
                    }
                }
                let marks = Self::marks_by_path(fake, unit, &listing.path);
                match self.known.get_mut(&(unit, key)) {
                    Some(known) => {
                        known.marks = marks;
                        // A rule file gone is gone; one the last listing named under another
                        // spelling keeps it.
                        let same = |one: &[u16], two: &[u16]| {
                            String::from_utf16_lossy(one)
                                .eq_ignore_ascii_case(&String::from_utf16_lossy(two))
                        };
                        known
                            .rules
                            .retain(|had, _| rules.keys().any(|name| same(had, name)));
                        for (name, bytes) in rules {
                            let spelled = known
                                .rules
                                .keys()
                                .find(|had| {
                                    String::from_utf16_lossy(had)
                                        .eq_ignore_ascii_case(&String::from_utf16_lossy(&name))
                                })
                                .cloned()
                                .unwrap_or(name);
                            known.rules.insert(spelled, bytes);
                        }
                    }
                    None if !rules.is_empty() || !marks.is_empty() => {
                        self.known.insert(
                            (unit, key),
                            Known {
                                children: Vec::new(),
                                refused: false,
                                partial: false,
                                case_sensitive: listing.case_sensitive,
                                rules,
                                // Older than any listing.
                                stamp: 0,
                                parent: listing.parent,
                                answered: None,
                                marks,
                            },
                        );
                    }
                    None => {}
                }
                let kept = self
                    .known
                    .get(&(unit, key))
                    .map(|known| child_folders(&known.children))
                    .unwrap_or_default();
                (true, kept)
            }
            Outcome::Gone(_) => {
                let kept = self
                    .known
                    .get(&(unit, key))
                    .map(|known| child_folders(&known.children))
                    .unwrap_or_default();
                (false, kept)
            }
        }
    }

    /// Lists every folder of each present unit in `which` from its root, with a listing scratch
    /// file open while it does.
    fn crawl(&mut self, fake: &mut Fake, which: &BTreeSet<UnitId>) {
        // A process that could not make its listing scratch at its open (a full disk) makes it
        // at a crawl.
        if !self.scratch_made {
            let scratch = toy_scratch(&fake.store);
            fake.store.site = "open: scratch";
            self.scratch_made = fake.store.create(&scratch, true).is_ok();
        }
        self.crawl_inner(fake, which);
    }

    fn crawl_inner(&mut self, fake: &mut Fake, which: &BTreeSet<UnitId>) {
        self.grafts.retain(|(unit, _, _)| !which.contains(unit));
        let units: Vec<UnitId> = self
            .roots
            .keys()
            .copied()
            .filter(|unit| which.contains(unit))
            .collect();
        for unit in units {
            if !self.present.get(&unit).copied().unwrap_or(false) {
                continue;
            }
            let root = self.roots[&unit];
            let mut queue = vec![root];
            let mut failed = false;
            let mut seen = BTreeSet::new();
            // The folders listed by path on the way to a named root.
            let mut on_the_way = BTreeSet::new();
            while let Some(key) = queue.pop() {
                if !seen.insert(key) {
                    continue;
                }
                let (ok, folders) = self.list_one(fake, unit, key);
                failed |= !ok;
                queue.extend(folders);
            }
            // Each named root inside this unit is listed by its path as well, folder by
            // folder, so one below a folder whose listing is refused is still walked.
            let mount: Vec<String> = self
                .mounts
                .get(&unit)
                .map(|(mount, _)| {
                    mount
                        .split(['\\', '/'])
                        .filter(|part| !part.is_empty())
                        .map(folded)
                        .collect()
                })
                .unwrap_or_default();
            for named in self.scope.roots.clone() {
                let parts: Vec<&str> = named
                    .split(['\\', '/'])
                    .filter(|part| !part.is_empty())
                    .collect();
                if parts.len() <= mount.len()
                    || parts
                        .iter()
                        .zip(&mount)
                        .any(|(one, two)| folded(one) != *two)
                {
                    continue;
                }
                let names: Vec<Vec<u16>> = parts[mount.len()..]
                    .iter()
                    .map(|part| part.encode_utf16().collect())
                    .collect();
                let mut keys = Vec::new();
                let mut exact = Vec::new();
                for depth in 1..=names.len() {
                    let (reached, (ok, _)) =
                        self.list_target(fake, unit, Target::Path(names[..depth].to_vec()), 0);
                    failed |= !ok;
                    let Some((path, key, _)) = reached else {
                        break;
                    };
                    // Each depth's own name, as its own listing spells it, beside its key: a
                    // folder moved while the walk read it reports a path of another length.
                    let Some(own) = path.last().cloned() else {
                        break;
                    };
                    exact.push(own);
                    keys.push(key);
                    on_the_way.insert(key);
                }
                if keys.len() == names.len() && exact.len() == keys.len() {
                    let leaf = *keys.last().expect("not empty");
                    let mut queue = vec![leaf];
                    while let Some(key) = queue.pop() {
                        if !seen.insert(key) {
                            continue;
                        }
                        let (ok, folders) = self.list_one(fake, unit, key);
                        failed |= !ok;
                        queue.extend(folders);
                    }
                    self.grafts.push((unit, exact, keys));
                }
            }
            // A batch with a failed listing checks the unit's root first (design 5.1).
            if failed && !fake.root_alive(unit) {
                self.present.insert(unit, false);
            } else {
                // What the crawl no longer reaches (moved below a link, a placeholder or a
                // refused folder, or deleted) leaves what the toy knows: a folder that comes
                // back is listed again, never answered from a listing of another time.
                let kept = |key: &FolderKey| seen.contains(key) || on_the_way.contains(key);
                self.known
                    .retain(|(held, key), _| *held != unit || kept(key));
                self.stale.retain(|(held, key)| *held != unit || kept(key));
            }
            if self
                .mounts
                .get(&unit)
                .is_some_and(|(_, source)| *source == SourceKind::Watch)
            {
                if self.flaw == Flaw::ListsBeforeArm && !self.armed.contains(&unit) {
                    fake.reach(FakePoint::ListThenArm);
                    fake.arm(unit, Arm::Hidden);
                    self.armed.insert(unit);
                } else {
                    fake.reach(FakePoint::ListThenArm);
                }
            }
        }
    }

    fn wake_inner(&mut self, fake: &mut Fake) -> Woke {
        if fake.store.stopped {
            return Woke::Died;
        }
        // New settings, when the core said so: what answers is derived again in this wake.
        if std::mem::take(&mut self.settings_owed) {
            let settings = self.settings.borrow().clone();
            if settings != self.scope {
                self.note_rescope(&settings);
                self.scope = settings;
                self.rescope = true;
            }
        }
        fake.begin_batch();
        let mut work = false;
        let mut found_records = false;
        // The units this wake lists again: those whose records (or arrival) said so. A unit
        // with no records is not listed, so a record lost is a change the toy never sees.
        let mut dirty: BTreeSet<UnitId> = BTreeSet::new();
        // Derivation, at a start and when a device event said so: units arriving, going, or
        // with a new root handle.
        let derived = if std::mem::take(&mut self.volumes_owed) || self.fresh {
            fake.derive()
        } else {
            Vec::new()
        };
        for unit in derived {
            let was = self.present.insert(unit.id, unit.present);
            if was != Some(unit.present) {
                work = true;
                found_records = true;
                dirty.insert(unit.id);
            }
            if self.roots.insert(unit.id, unit.root) != Some(unit.root) {
                work = true;
                found_records = true;
                dirty.insert(unit.id);
            }
            self.mounts
                .insert(unit.id, (unit.display.clone(), unit.source));
            if !unit.present {
                self.armed.remove(&unit.id);
            }
        }
        if found_records && self.answering.borrow().published {
            // A unit gone or back changes the search set now, committed or not.
            let rows = if self.uncommitted {
                self.durable.clone()
            } else {
                self.rows.clone()
            };
            self.publish(fake, rows, "units");
        }
        // The compare crawl a journal gap makes due (design 5.3; never on a timer): one folder of
        // the unit a wake until each was listed once, listed now and appended after the batch.
        let folders: Vec<(UnitId, FolderKey)> = {
            let mut all: Vec<(UnitId, FolderKey)> = self
                .known
                .keys()
                .copied()
                .filter(|(unit, _)| self.compare_left.get(unit).is_some_and(|left| *left > 0))
                .collect();
            all.sort();
            all
        };
        if !folders.is_empty() {
            let (unit, key) = folders[self.crawl_at % folders.len()];
            self.crawl_at += 1;
            if let Some(left) = self.compare_left.get_mut(&unit) {
                *left -= 1;
            }
            if self.present.get(&unit).copied().unwrap_or(false) {
                let stamp = self.next_stamp();
                let listing = fake.list(unit, &Target::Key(key));
                if listing.outcome == Outcome::Listed {
                    let mut rules = self
                        .known
                        .get(&(unit, key))
                        .map(|known| known.rules.clone())
                        .unwrap_or_default();
                    // An empty listing (a link lists empty) reads its rule files by name and
                    // finds its repository folders by path, as `record` does.
                    let marks = if listing.children.is_empty() {
                        for name in RULE_FILES {
                            let units: Vec<u16> = name.encode_utf16().collect();
                            if let Some(bytes) = fake.read(unit, &Target::Key(key), &units) {
                                rules.insert(units, bytes);
                            }
                        }
                        Self::marks_by_path(fake, unit, &listing.path)
                    } else {
                        Vec::new()
                    };
                    self.held = Some((
                        unit,
                        key,
                        Known {
                            children: sorted_children(listing.children),
                            refused: false,
                            partial: false,
                            case_sensitive: listing.case_sensitive,
                            rules,
                            stamp,
                            parent: listing.parent,
                            // A listing: what it admits is set at the walk that follows.
                            answered: None,
                            marks,
                        },
                    ));
                }
            }
            fake.reach(FakePoint::CrawlListingThenAppend);
        }
        let units: Vec<UnitId> = self
            .present
            .iter()
            .filter(|(_, present)| **present)
            .map(|(unit, _)| *unit)
            .collect();
        if std::mem::take(&mut self.fresh) {
            work = true;
            found_records = true;
            dirty.extend(units.iter().copied());
        }
        // Retries ride the wake: a busy folder freed, a commit the disk refused; for
        // `RetriesOnSummon`, only a wake after a summon.
        let may_retry = self.flaw != Flaw::RetriesOnSummon || std::mem::take(&mut self.summoned);
        let retrying =
            (may_retry && (!self.stale.is_empty() || self.uncommitted)) || self.known.is_empty();
        // The toy lists a retried folder's unit whole.
        let retry_units: Vec<UnitId> = if may_retry {
            self.stale.iter().map(|(unit, _)| *unit).collect()
        } else {
            Vec::new()
        };
        if self.flaw == Flaw::ListsBeforeRecords {
            self.crawl(fake, &units.iter().copied().collect());
        }
        // Records first, then listings.
        for unit in units.iter().copied() {
            let watch = self
                .mounts
                .get(&unit)
                .is_some_and(|(_, source)| *source == SourceKind::Watch);
            if watch && !self.armed.contains(&unit) && self.flaw != Flaw::ListsBeforeArm {
                fake.arm(unit, Arm::Hidden);
                self.armed.insert(unit);
                work = true;
                found_records = true;
                dirty.insert(unit);
            }
            if watch && !self.armed.contains(&unit) {
                work = true;
                found_records = true;
                dirty.insert(unit);
                continue;
            }
            loop {
                match fake.step(unit, 1) {
                    Change::Records { .. } => {
                        work = true;
                        found_records = true;
                        dirty.insert(unit);
                    }
                    Change::Caught(cursor) => {
                        if !watch {
                            self.cursors.insert(unit, cursor);
                        }
                        break;
                    }
                    Change::Gap(_) if self.flaw == Flaw::IgnoresJournalGap && !watch => {
                        fake.resume(unit, None);
                        break;
                    }
                    Change::Gap(_) => {
                        work = true;
                        found_records = true;
                        dirty.insert(unit);
                        // A journal gap makes a compare crawl of the unit due; a watch's overflow
                        // is answered by listing the unit, which the crawl below does at once.
                        if !watch {
                            let folders = self.known.keys().filter(|(at, _)| *at == unit).count();
                            self.compare_left.insert(unit, folders);
                        }
                        if watch {
                            self.armed.remove(&unit);
                        } else {
                            fake.resume(unit, None);
                        }
                        break;
                    }
                    Change::Unavailable(_) => {
                        break;
                    }
                }
            }
            if watch && !self.armed.contains(&unit) && self.flaw != Flaw::ListsBeforeArm {
                fake.arm(unit, Arm::Hidden);
                self.armed.insert(unit);
            }
        }
        if retrying {
            work = true;
        }
        dirty.extend(retry_units);
        if self.known.is_empty() {
            dirty.extend(units.iter().copied());
        }
        if std::mem::take(&mut self.rescope) {
            work = true;
            found_records = true;
            // A scope version change compare-crawls every root; a removed exclusion or an added
            // root, the unit it lies in (design 5.3).
            if std::mem::take(&mut self.recrawl_all) {
                dirty.extend(units.iter().copied());
            }
            dirty.extend(std::mem::take(&mut self.recrawl));
        }
        if work && self.flaw != Flaw::ListsBeforeRecords && !dirty.is_empty() {
            let _timer = Timer::new(10);
            self.crawl(fake, &dirty);
        }
        // The crawl's held listing, appended only when newer than the folder's content.
        if let Some((unit, key, listing)) = self.held.take() {
            let newer = self
                .known
                .get(&(unit, key))
                .is_none_or(|known| listing.stamp > known.stamp);
            if newer || self.flaw == Flaw::NoStamp {
                let differs = self.known.get(&(unit, key)).is_none_or(|known| {
                    known.children != listing.children
                        || known.case_sensitive != listing.case_sensitive
                });
                // A child that is now a link or a placeholder is never entered: what the toy
                // listed inside it is no folder's content any more (as the crawl's listing of it
                // would find).
                let closed: Vec<(FolderKey, bool)> = listing
                    .children
                    .iter()
                    .filter(|child| matches!(child.kind, ChildKind::Link | ChildKind::Partial))
                    .filter_map(|child| child.key.map(|at| (at, child.kind == ChildKind::Partial)))
                    .collect();
                self.known.insert((unit, key), listing);
                for (child, partial) in closed {
                    if child == key {
                        continue;
                    }
                    // Its rule files and repository folders are still read by path, as a
                    // listing of it would (an empty listing reads them by name): opening a
                    // path follows a link, and the walk from a named root below reads them.
                    let mut rules = BTreeMap::new();
                    for name in RULE_FILES {
                        let units: Vec<u16> = name.encode_utf16().collect();
                        if let Some(bytes) = fake.read(unit, &Target::Key(child), &units) {
                            rules.insert(units, bytes);
                        }
                    }
                    let marks = fake
                        .path_of_key(unit, child)
                        .map(|path| Self::marks_by_path(fake, unit, &path))
                        .unwrap_or_default();
                    if let Some(known) = self.known.get_mut(&(unit, child)) {
                        known.children.clear();
                        known.partial = partial;
                        known.answered = None;
                        known.rules = rules;
                        known.marks = marks;
                    }
                }
                if differs {
                    work = true;
                    found_records = true;
                }
            }
        }
        if fake.store.stopped {
            return Woke::Died;
        }
        // A settings change made inside this wake is told before the next one, which derives
        // and crawls under it: the toy never reads the settings unasked.
        let mut changed = false;
        let mut refused = false;
        if work {
            let tree = {
                let _timer = Timer::new(7);
                self.read_rules_by_path(fake)
            };
            let mut rows = match &self.last_tree {
                Some((was, rows)) if *was == tree => rows.clone(),
                _ => {
                    let _timer = Timer::new(9);
                    let rows = tree.entries();
                    self.last_tree = Some((tree, rows.clone()));
                    rows
                }
            };
            self.answer_as_listed(&mut rows);
            self.note_answered(&rows);
            if self.flaw == Flaw::DeadBitBelowBusy {
                self.keep_dead_below_stale(&mut rows);
            }
            // An equal batch writes nothing; the cursors it moved are committed with the next.
            if rows != self.rows || self.uncommitted {
                if self.flaw == Flaw::PublishBeforeFlush {
                    self.publish(fake, rows.clone(), "ahead of its commit");
                }
                if self.flaw == Flaw::DeleteBeforeFlush {
                    // Only the removals, so nothing the commit adds is lost: what a stop
                    // before the flush leaves is a resurrection alone.
                    let kept: HashSet<&Row> = rows.iter().collect();
                    let early: Vec<Row> = self
                        .rows
                        .iter()
                        .filter(|row| kept.contains(row))
                        .cloned()
                        .collect();
                    if early.len() < self.rows.len() {
                        self.publish(fake, early, "its removals ahead of its commit");
                    }
                }
                if self.commit(fake, &rows).is_err() {
                    if fake.store.stopped {
                        return Woke::Died;
                    }
                    // The append failed: the publish and the cursors stay at the last commit,
                    // and the batch is done again at a wake that happens anyway.
                    self.uncommitted = true;
                    refused = true;
                    for (unit, cursor) in &self.committed_cursors {
                        fake.resume(*unit, Some(*cursor));
                    }
                    self.cursors = self.committed_cursors.clone();
                } else {
                    self.uncommitted = false;
                    self.rows = rows.clone();
                    self.publish(fake, rows, "commit");
                    changed = true;
                }
            }
        }
        // `OpensSilent`'s first publish, after its catch-up.
        if !self.answering.borrow().published {
            let rows = self.rows.clone();
            self.publish(fake, rows, "late");
        }
        // A unit the crawl found gone leaves the search set now, whatever the commit did.
        let gone_rows = self
            .answering
            .borrow()
            .rows
            .iter()
            .any(|row| self.present.get(&row.unit) == Some(&false));
        if gone_rows && self.flaw != Flaw::AnswersAbsent {
            let rows = self.answering.borrow().rows.clone();
            self.publish(fake, rows, "a unit gone");
        }
        if fake.store.stopped {
            return Woke::Died;
        }
        self.retry_deletes(fake);
        // A step the store refused waits for a wake that happens anyway.
        self.job_blocked = self.step_job(fake).is_err();
        if fake.store.stopped {
            return Woke::Died;
        }
        if changed || (!refused && found_records) {
            // Records read and nothing changed: the next wake finds none.
            Woke::Worked
        } else {
            Woke::Idle
        }
    }

    /// A folder that will not list answers what its last listing admitted (design 5.1): of its
    /// own children only those it answered then, with nothing below one it did not. The walk
    /// keeps every child, so rules and repositories read as before.
    fn answer_as_listed(&self, rows: &mut Vec<Row>) {
        let placed = self.placed.borrow();
        let mut gone: HashSet<(UnitId, String)> = HashSet::new();
        for (folder, path) in placed.iter() {
            if !self.stale.contains(folder) {
                continue;
            }
            let Some(answered) = self
                .known
                .get(folder)
                .and_then(|known| known.answered.as_ref())
            else {
                continue;
            };
            let answered: HashSet<String> = answered
                .iter()
                .map(|name| format!("{path}\\{}", String::from_utf16_lossy(name)))
                .collect();
            for row in rows.iter() {
                if row.unit == folder.0
                    && row
                        .path
                        .rsplit_once('\\')
                        .is_some_and(|(above, _)| above == path)
                    && !answered.contains(&row.path)
                {
                    gone.insert((row.unit, row.path.clone()));
                }
            }
        }
        if gone.is_empty() {
            return;
        }
        // A row goes with the first of its path's prefixes that went, unless a named root lies
        // between: what is below a named root is reached by that root's own walk, whatever a
        // folder above it lists.
        let roots: HashSet<String> = self.scope.roots.iter().map(|root| folded(root)).collect();
        rows.retain(|row| {
            let mut at = row.path.as_str();
            loop {
                if gone.contains(&(row.unit, at.to_string())) {
                    return false;
                }
                match at.rsplit_once('\\') {
                    Some((above, _)) => at = above,
                    None => return true,
                }
                if roots.contains(&folded(at)) {
                    return true;
                }
            }
        });
    }

    /// Notes what a change of the settings from the toy's to `new` asks to list again.
    fn note_rescope(&mut self, new: &Scope) {
        let old = &self.scope;
        let version = old.noise != new.noise
            || old.noise_version != new.noise_version
            || old.defaults_version != new.defaults_version
            || old.system != new.system
            || old.env != new.env
            || old.cwd != new.cwd
            || old.bucket != new.bucket;
        if version {
            self.recrawl_all = true;
            return;
        }
        let opened = old
            .excluded
            .iter()
            .filter(|path| !new.excluded.contains(path))
            .chain(new.roots.iter().filter(|root| !old.roots.contains(root)));
        for path in opened {
            let path = folded(path);
            let unit = self
                .mounts
                .iter()
                .filter(|(_, (mount, _))| within(&path, &folded(mount)))
                .max_by_key(|(_, (mount, _))| mount.len())
                .map(|(unit, _)| *unit);
            match unit {
                Some(unit) => {
                    self.recrawl.insert(unit);
                }
                None => self.recrawl_all = true,
            }
        }
    }

    /// Records, for every folder that listed and was placed in the last tree, the children its
    /// walk admitted in `rows`: what the folder answers if it stops listing (design 5.1). A unit
    /// not present answers nothing, so its folders keep what they had.
    fn note_answered(&mut self, rows: &[Row]) {
        let placed = self.placed.borrow().clone();
        // A row's path writes each name as the model does, so a child is matched by the path
        // its row would have.
        let answered: HashSet<(UnitId, &str)> = rows
            .iter()
            .map(|row| (row.unit, row.path.as_str()))
            .collect();
        for ((unit, key), path) in placed {
            if self.present.get(&unit) != Some(&true) {
                continue;
            }
            let stale = self.stale.contains(&(unit, key));
            if let Some(known) = self.known.get_mut(&(unit, key)) {
                if !stale || known.answered.is_none() {
                    known.answered = Some(
                        known
                            .children
                            .iter()
                            .filter(|child| {
                                let written =
                                    format!("{path}\\{}", String::from_utf16_lossy(&child.name));
                                answered.contains(&(unit, written.as_str()))
                            })
                            .map(|child| child.name.clone())
                            .collect(),
                    );
                }
            }
        }
    }

    /// The flaw `DeadBitBelowBusy`: a file's old facts kept beside its new ones when it lies
    /// two or more folders below a folder whose listing is stale, and kept from then on.
    fn keep_dead_below_stale(&mut self, rows: &mut Vec<Row>) {
        self.find_dead_below_stale(rows);
        for dead in &self.dead {
            if !rows.contains(dead) {
                rows.push(dead.clone());
            }
        }
        rows.sort();
    }

    fn find_dead_below_stale(&mut self, rows: &[Row]) {
        let stale: Vec<(UnitId, String)> = self
            .stale
            .iter()
            .filter_map(|(unit, key)| {
                self.path_of_known(*unit, *key)
                    .map(|path| (*unit, folded(&path)))
            })
            .collect();
        if stale.is_empty() {
            return;
        }
        let now: HashMap<(UnitId, String), &Row> = rows
            .iter()
            .map(|row| ((row.unit, row.path.clone()), row))
            .collect();
        let mut kept = Vec::new();
        for old in &self.rows {
            if old.is_dir {
                continue;
            }
            let path = folded(&old.path);
            let deep = stale.iter().any(|(unit, folder)| {
                *unit == old.unit
                    && within(&path, folder)
                    && path[folder.len()..].matches('\\').count() >= 2
            });
            if deep
                && now
                    .get(&(old.unit, old.path.clone()))
                    .is_some_and(|new| *new != old)
            {
                kept.push(old.clone());
            }
        }
        for dead in kept {
            if !self.dead.contains(&dead) {
                self.dead.push(dead);
            }
        }
    }

    /// Appends one record of the batch in sectors and flushes it; the publish follows only a
    /// flushed commit.
    fn commit(&mut self, fake: &mut Fake, rows: &[Row]) -> Result<(), StoreError> {
        let kept = Kept {
            known: self.known.clone(),
            stale: self.stale.clone(),
            stamp: self.stamp,
        };
        let record = frame(&encode(rows, &self.cursors, &kept));
        let list = list_name(self.base, self.list);
        fake.reach(FakePoint::BeforeCommit);
        fake.store.site = "commit: append";
        if !fake.store.exists(&list) {
            fake.store.create(&list, false)?;
        }
        // One write a sector, as a large append reaches the disk: a stop can land at any one.
        for (at, chunk) in record.chunks(512).enumerate() {
            fake.store
                .write(&list, self.list_len + (at * 512) as u64, chunk)?;
        }
        fake.store.site = "commit: flush";
        fake.store.flush(&list)?;
        self.list_len += record.len() as u64;
        self.durable = rows.to_vec();
        self.durable_kept = kept;
        self.committed_cursors = self.cursors.clone();
        // The toy rewrites past 64 KB whatever the seed's bounds (its flaws' paths were fixed
        // with it); the real index's rewrites fall due at the seed's own floor.
        let _ = self.bounds;
        if self.list_len > 64 * 1024 && self.job.is_none() {
            self.job = Some(Job::Rewrite(0));
        }
        Ok(())
    }

    /// One step of the rebuild or the rewrite: no step changes an answer.
    fn step_job(&mut self, fake: &mut Fake) -> Result<(), StoreError> {
        let Some(job) = self.job else {
            return Ok(());
        };
        if self.saver && matches!(job, Job::Rebuild(_)) {
            return Ok(());
        }
        match job {
            Job::Rebuild(0) => {
                self.snapshot = self.durable.clone();
                self.snapshot_kept = self.durable_kept.clone();
                fake.reach(FakePoint::InsideRebuild(0));
                self.job = Some(Job::Rebuild(1));
            }
            Job::Rebuild(1) => {
                let base = base_name(self.base + 1);
                fake.store.site = "rebuild: write base";
                fake.store.create(&base, false)?;
                fake.store.write(
                    &base,
                    0,
                    &frame(&encode(
                        &self.snapshot,
                        &self.committed_cursors,
                        &self.snapshot_kept,
                    )),
                )?;
                fake.reach(FakePoint::InsideRebuild(1));
                self.job = Some(Job::Rebuild(2));
            }
            Job::Rebuild(2) => {
                fake.store.site = "rebuild: flush base";
                fake.store.flush(&base_name(self.base + 1))?;
                fake.reach(FakePoint::InsideRebuild(2));
                self.job = Some(Job::Rebuild(3));
            }
            Job::Rebuild(_) => {
                // The switch: the tail rebased, then the commit point, then the publish.
                let list = list_name(self.base + 1, 0);
                let record = frame(&encode(
                    &self.durable,
                    &self.committed_cursors,
                    &self.durable_kept,
                ));
                fake.store.site = "switch: write the tail";
                fake.store.create(&list, false)?;
                fake.store.write(&list, 0, &record)?;
                fake.store.flush(&list)?;
                fake.reach(FakePoint::InsideSwitch(0));
                match self.write_current(fake, self.base + 1, 0) {
                    Ok(()) => {}
                    Err(StoreError::Sharing) => {
                        // A holder without delete sharing: keep the new pair, retry next wake.
                        self.switch_waiting = true;
                        return Ok(());
                    }
                    Err(error) => return Err(error),
                }
                fake.reach(FakePoint::InsideSwitch(1));
                self.deletes.push(base_name(self.base));
                self.deletes.push(list_name(self.base, self.list));
                self.base += 1;
                self.list = 0;
                self.list_len = record.len() as u64;
                self.switch_waiting = false;
                self.job = None;
                self.publish(fake, self.durable.clone(), "switch");
                fake.reach(FakePoint::InsideSwitch(2));
                self.retry_deletes(fake);
            }
            Job::Rewrite(step) => {
                let list = list_name(self.base, self.list + 1);
                let record = frame(&encode(
                    &self.durable,
                    &self.committed_cursors,
                    &self.durable_kept,
                ));
                if step == 0 {
                    fake.store.site = "rewrite: write";
                    fake.store.create(&list, false)?;
                    fake.store.write(&list, 0, &record)?;
                    fake.reach(FakePoint::InsideRewrite(0));
                    self.job = Some(Job::Rewrite(1));
                } else {
                    fake.store.site = "rewrite: flush";
                    // The commit may have appended since step 0: write the current state again.
                    fake.store.write(&list, 0, &record)?;
                    fake.store.flush(&list)?;
                    fake.reach(FakePoint::InsideRewrite(1));
                    // A refusal (a holder without delete sharing) keeps the step, retried at the
                    // next wake.
                    self.write_current(fake, self.base, self.list + 1)?;
                    fake.reach(FakePoint::InsideRewrite(2));
                    self.deletes.push(list_name(self.base, self.list));
                    self.list += 1;
                    self.list_len = record.len() as u64;
                    self.job = None;
                    self.publish(fake, self.durable.clone(), "rewrite");
                    self.retry_deletes(fake);
                }
            }
        }
        Ok(())
    }
}

// ------------------------------------------------------------------ the real index (card F1.2)

/// The engine's index under the harness, with its follower (`follow::Engine`): it reads the
/// change sources, lists, judges, appends, publishes, rebuilds, switches and rewrites, and the
/// harness reaches it only through the calls the core makes.
struct Real {
    engine: Engine,
    /// The core's settings.
    settings: Rc<RefCell<Scope>>,
    search: Rc<RealSearch>,
    /// Each unit's mount as derivation last named it, for a failure's report.
    mounts: BTreeMap<UnitId, String>,
    /// Whether a drawn job was started since the last wake (`start`): the engine starts its own
    /// inside a wake, whose end arms the timer for its first step.
    started: bool,
}

/// Each unit's display mount, as derivation names it now.
fn mounts_now(fake: &mut Fake) -> BTreeMap<UnitId, String> {
    fake.derive()
        .into_iter()
        .map(|unit| (unit.id, unit.display))
        .collect()
}

/// The real index's search side, answering in the model's row type.
struct RealSearch {
    inner: EngineSearch,
    settings: Rc<RefCell<Scope>>,
}

fn row_of(row: &EngineRow) -> Row {
    Row {
        unit: row.unit,
        path: row.path.clone(),
        is_dir: row.is_dir,
        kib: row.kib,
        time: row.time,
        demoted: row.demoted,
    }
}

impl Search for RealSearch {
    fn rows(&self, store: &dyn Storage) -> Option<Vec<Row>> {
        self.inner
            .rows(store)
            .map(|rows| rows.iter().map(row_of).collect())
    }

    fn query(
        &self,
        store: &dyn Storage,
        text: &str,
        only_in: &[String],
        limit: usize,
        now: u32,
    ) -> Vec<Row> {
        let bucket = self.settings.borrow().bucket;
        self.inner
            .query(store, text, only_in, limit, now, 0, bucket)
            .iter()
            .map(row_of)
            .collect()
    }

    fn query_uncached(
        &self,
        store: &dyn Storage,
        text: &str,
        only_in: &[String],
        limit: usize,
        now: u32,
    ) -> Vec<Row> {
        let bucket = self.settings.borrow().bucket;
        self.inner
            .query_work(store, text, only_in, limit, now, 0, bucket)
            .0
            .iter()
            .map(row_of)
            .collect()
    }
}

fn engine_scope(scope: &Scope) -> EngineScope {
    EngineScope {
        roots: scope.roots.clone(),
        implicit: Vec::new(),
        excluded: scope.excluded.clone(),
        drop_system: scope.system == model::SystemRule::Drop,
        noise_version: scope.noise_version,
        defaults_version: scope.defaults_version,
    }
}

/// The noise names and switches the core hands the follower beside the scope.
fn engine_filters(scope: &Scope) -> Filters {
    Filters {
        noise: scope.noise.clone(),
        skips: scope.skips,
    }
}

thread_local! {
    /// Per-seed search bounds drawn for SECTION-F13B 6.8.
    static SEED_SEARCH_BOUNDS: std::cell::Cell<SearchBounds> =
        const { std::cell::Cell::new(SearchBounds::FULL) };
}

fn search_bounds_for_seed(seed: u64) -> SearchBounds {
    match seed % 4 {
        0 => SearchBounds::FULL,
        1 => SearchBounds {
            force: ForceRoute::Routes,
            ..SearchBounds::FULL
        },
        2 => SearchBounds {
            force: ForceRoute::Pass,
            ..SearchBounds::FULL
        },
        _ => {
            let cap = 2 + ((seed / 4) % 7) as u32;
            SearchBounds {
                route_share: 2,
                side_cap: cap,
                seed_cap: cap,
                folder_check: cap,
                folder_terms: cap,
                dense: cap,
                cursors: cap,
                bit_sets: cap,
                gather_share: 2,
                budget: cap,
                every: cap,
                force: ForceRoute::None,
            }
        }
    }
}

/// The harness's bounds as the engine takes them, the list growing in 4 KB steps so the fake
/// store's files stay small (the design's 1 MB is the full bounds' own).
fn engine_bounds(bounds: Bounds) -> EngineBounds {
    EngineBounds {
        cap: u64::from(bounds.cap),
        dead: u64::from(bounds.dead),
        priority: u64::from(bounds.priority),
        rewrite_floor: u64::from(bounds.rewrite_floor),
        growth: 4096,
        run_bytes: 8 << 20,
        mem_check_bytes: 64 << 20,
        build_folders: 64,
        pending: bounds.pending as usize,
        chunk_folders: bounds.chunk,
        chunk_ms: 1_000,
        marked: 65_536,
        kept: 4_096,
        paid: 32_768,
        search: SEED_SEARCH_BOUNDS.with(std::cell::Cell::get),
    }
}

impl IndexUnderTest for Real {
    type Config = ();
    const SWITCHES: bool = true;

    fn open(
        fake: &mut Fake,
        owner: u32,
        settings: Rc<RefCell<Scope>>,
        bounds: Bounds,
        _config: &(),
    ) -> Result<Self, StoreError> {
        // The settings are read before the open, whose publish reaches a point where the harness
        // may change them.
        let (scope, inputs) = {
            let settings = settings.borrow();
            let inputs = Inputs {
                filters: engine_filters(&settings),
                env: settings.env.clone(),
                cwd: settings.cwd.clone(),
            };
            (engine_scope(&settings), inputs)
        };
        let engine = Engine::open(fake, owner, scope, inputs, engine_bounds(bounds))?;
        let search = Rc::new(RealSearch {
            inner: engine.search(),
            settings: settings.clone(),
        });
        Ok(Real {
            engine,
            settings,
            search,
            mounts: mounts_now(fake),
            started: false,
        })
    }

    fn wake(&mut self, fake: &mut Fake) -> Woke {
        self.started = false;
        match self.engine.wake(fake) {
            EngineWoke::Idle => Woke::Idle,
            EngineWoke::Worked => Woke::Worked,
            EngineWoke::Died => Woke::Died,
        }
    }

    fn summon(&mut self, fake: &mut Fake) {
        let _ = self.engine.summon(fake);
    }

    fn hide(&mut self, fake: &mut Fake) {
        self.engine.hide(fake);
    }

    fn settings_changed(&mut self, fake: &mut Fake) {
        let (scope, filters) = {
            let settings = self.settings.borrow();
            (engine_scope(&settings), engine_filters(&settings))
        };
        let _ = self.engine.apply_scope(fake, scope, filters);
    }

    fn volumes_changed(&mut self, fake: &mut Fake) {
        let _ = self.engine.volumes_changed(fake);
        self.mounts = mounts_now(fake);
    }

    fn power_changed(&mut self, fake: &mut Fake) {
        let _ = self.engine.power_changed(fake);
    }

    fn search(&self) -> Rc<dyn Search> {
        self.search.clone()
    }

    fn start(&mut self, job: Job) {
        self.engine.index.start(matches!(job, Job::Rebuild(_)));
        self.started = true;
    }

    /// The engine's timer, and now while a job drawn since the last wake can take its first
    /// step: the timer the end of the wake that started it would have armed (`next_wake`).
    fn next_deadline(&self, fake: &Fake) -> Option<u64> {
        let first = self.started && self.engine.index.wants_a_step();
        first.then_some(fake.clock.millis).into_iter().chain(fake.clock.timer).min()
    }

    fn abandon(&mut self, fake: &mut Fake) {
        let _ = self.engine.abandon(fake);
    }

    fn file(&self, role: Held) -> Option<String> {
        // The files of the unit a job runs, or would run, on.
        let unit = self.engine.index.job_unit()?;
        let (n, k, _) = self.engine.index.pair(unit)?;
        Some(match role {
            Held::Current => storage::current_name(unit),
            Held::List => storage::list_name(unit, n, k),
            Held::OldBase => flashrail_index::engine::base::file_name(unit, n, "nodes.bin"),
        })
    }

    fn job_steps(&self) -> JobSteps {
        JobSteps {
            rebuild: 5,
            switch: 3,
            rewrite: 3,
        }
    }

    fn settled(&self) -> bool {
        self.engine.settled()
    }

    fn durable_cursor(&self, unit: UnitId) -> Option<Cursor> {
        self.engine.index.cursor(unit)
    }

    fn store_check(&self, store: &dyn Storage) -> Result<(), String> {
        // Nothing here damages a byte: a unit withdrawn is the engine's own panic.
        let index = &self.engine.index;
        if index.counts.quarantined > 0 {
            return Err("a unit was withdrawn with nothing damaged".into());
        }
        let failed = |unit: &u32| index.retry_state(*unit).failures > 0;
        if index.units().iter().any(failed) {
            return Err("a build failed with nothing damaged".into());
        }
        index.search().liveness(store)
    }

    fn points_to(&self, store: &dyn Storage, unit: UnitId, key: u128) -> bool {
        let Some(tables) = self.engine.index.tables(unit) else {
            return false;
        };
        // A store that does not read says nothing: no allowance.
        match tables.read(store) {
            Ok(read) => read.pointer(key as u64).is_some(),
            Err(_) => true,
        }
    }

    fn explain(&self, store: &dyn Storage, row: &Row) -> String {
        let index = &self.engine.index;
        let mount = self.mounts.get(&row.unit).cloned().unwrap_or_default();
        let names: Vec<Vec<u8>> = row
            .path
            .strip_prefix(&mount)
            .unwrap_or(&row.path)
            .split('\\')
            .filter(|part| !part.is_empty())
            .map(|part| part.as_bytes().to_vec())
            .collect();
        let mut follow = String::new();
        for unit in index.units() {
            let crawl = format!("{:?}", self.engine.crawl(unit));
            let crawl: String = crawl.chars().take(700).collect();
            follow.push_str(&format!(
                "\n    unit {unit}: pending {:?}; crawl {crawl}",
                self.engine.pending(unit).map(|pending| pending.len())
            ));
        }
        format!(
            "the real index: job {:?} waiting {} blocked {:?} settled {}; along the path {}{follow}",
            index.job(),
            index.waiting(),
            index.blocked(),
            self.engine.settled(),
            index.describe(store, row.unit, &names),
        )
    }
}

fn sorted_children(
    mut children: Vec<flashrail_index::platform::Child>,
) -> Vec<flashrail_index::platform::Child> {
    children.sort_by(|a, b| a.name.cmp(&b.name));
    children
}

fn child_folders(children: &[flashrail_index::platform::Child]) -> Vec<FolderKey> {
    children
        .iter()
        // A placeholder or a link is "listed" too: the listing answers at once with no
        // children, and the rule files inside are read by name (opening a file follows a link).
        .filter(|child| {
            matches!(
                child.kind,
                ChildKind::Folder | ChildKind::Partial | ChildKind::Link
            )
        })
        .filter_map(|child| child.key)
        .collect()
}

// ------------------------------------------------------------------ one seed

/// How a run is made: the index's variant and the fake's flags.
#[derive(Clone)]
struct Config<C> {
    index: C,
    /// Point kinds the fake applies at once instead of waiting for.
    ignoring: Vec<FakePoint>,
    holds_busy: bool,
    stops: bool,
    fills: bool,
    /// A kind of write never stopped at.
    skips: Option<StoreKind>,
    /// Crash points noted, never obeyed.
    survey: bool,
    /// The wide seed class's folder size.
    wide: Option<u32>,
    /// When false, journals keep every record and no journal gap is applied.
    gaps: bool,
    /// F1.1b's harness, for the flaw that proves it healed what C1 found: every rest wakes the
    /// index once whatever happened, and a quiet rest wakes it up to 31 times more until it
    /// settles.
    wake_always: bool,
}

impl<C> Config<C> {
    fn of(index: C) -> Self {
        Self {
            index,
            ignoring: Vec::new(),
            holds_busy: true,
            stops: true,
            fills: true,
            skips: None,
            survey: false,
            wide: None,
            gaps: true,
            wake_always: false,
        }
    }
}

/// What one seed's run did.
#[derive(Debug, Default)]
struct Run {
    failure: Option<String>,
    /// How long the seed took.
    secs: f64,
    crashes: Vec<&'static str>,
    sites: BTreeSet<&'static str>,
    /// The windows at each step's rest.
    rest_windows: Vec<(u64, Vec<Window>)>,
    /// Every regained window opened, by step.
    regained: Vec<(u64, Event)>,
    /// The order each step's operations applied in.
    order: Vec<(u64, usize, bool)>,
    /// What each step's ordinals were drawn against.
    feedback: Vec<Feedback>,
    wakes: u64,
    stats: Stats,
    /// Operations each kind of point applied when the index reached it, and drained at rest.
    points: BTreeMap<FakePoint, u32>,
    points_exact: BTreeMap<FakePoint, u32>,
    drained: u32,
    /// In a survey: each would-be stop's ordinal in its wake, and that wake's writes.
    survey: Vec<(usize, usize)>,
    /// Whether the index answers through the model, so its rests may ask fewer queries.
    through: bool,
    /// How many ranges the index registered for its mapped views: none, and no in-page error
    /// can land.
    registered: u32,
    /// The lists and bases jobs made in steps that drew no job, and of them the rewrites' lists.
    rewrites: usize,
    bound_rewrites: usize,
    /// Whether its generator drew the person's switches.
    switches: bool,
}

/// The lists and bases jobs made in a stretch of the store's log, by their names: a rewrite's
/// list `changes-<n>-<k>` with `k` past 0, a rebuild's `base-<n>` past the first.
fn jobs_made(
    log: &[flashrail_index::platform::fake::store::Logged],
    seen: &mut BTreeSet<String>,
) -> (usize, usize) {
    let mut rewrites: BTreeSet<&str> = BTreeSet::new();
    let mut rebuilds: BTreeSet<&str> = BTreeSet::new();
    for logged in log {
        let file = logged.file.as_str();
        if !seen.insert(file.to_string()) {
            continue;
        }
        let name = file.rsplit('\\').next().unwrap_or(file);
        if name.starts_with("changes-")
            && name
                .trim_end_matches(".log")
                .rsplit('-')
                .next()
                .is_some_and(|k| k != "0")
        {
            rewrites.insert(file);
        }
        // Each unit's first base comes from its first listings on every seed.
        if name == "header.bin" && !file.contains("base-0\\") && !file.contains("base-1\\") {
            rebuilds.insert(file);
        }
    }
    (rewrites.len(), rebuilds.len())
}

/// The rest of the run after a stop: the index opened again through every stop the store is
/// set to make on the way.
fn open_index<I: IndexUnderTest>(
    fake: &mut Fake,
    world: &Rc<RefCell<World>>,
    out: &mut Run,
    config: &I::Config,
) -> Result<I, String> {
    for _ in 0..16 {
        fake.store.reopen();
        fake.process_ended();
        world.borrow_mut().event(Event::Start);
        let settings = world.borrow().scope_now.clone();
        let bounds = world.borrow().bounds;
        match I::open(fake, 1, settings, bounds, config) {
            Ok(index) => {
                // An open publishes its durable state before any crawl, so a crash check
                // compares what was durable, never what a catch-up healed (card F1.1c, M3).
                if index.search().rows(&fake.store).is_none() {
                    return Err("the index opened without publishing its durable state".into());
                }
                *world.borrow().search.borrow_mut() = Some(index.search());
                // A start runs its first crawl.
                world.borrow_mut().owed = Some("a start");
                return Ok(index);
            }
            Err(StoreError::Stopped) => {
                out.crashes
                    .push(fake.store.log.last().map_or("", |logged| logged.site));
            }
            Err(error) => return Err(format!("the index did not open: {error:?}")),
        }
    }
    Err("the index never opened".into())
}

/// Opens the index again after a stop, and holds its first publish to the last one before.
fn reopen<I: IndexUnderTest>(
    index: &mut I,
    fake: &mut Fake,
    world: &Rc<RefCell<World>>,
    out: &mut Run,
    config: &I::Config,
) -> Result<(), String> {
    out.crashes
        .push(fake.store.log.last().map_or("", |logged| logged.site));
    // What the index showed when it stopped: its last publish, read by the store's stop hook
    // while the mappings still read (card F1.1b's code check, M8).
    let before = world.borrow_mut().stopped_rows.take().unwrap_or_default();
    world.borrow_mut().reopen_before = Some(before);
    *index = open_index(fake, world, out, config)?;
    first_publish(index, fake, world);
    Ok(())
}

/// After a call that hands the index the fake: a store that stopped is the index's death,
/// whatever the index says of it (card F1.1c, M5), so it is opened again and its first publish
/// checked.
fn after_call<I: IndexUnderTest>(
    index: &mut I,
    fake: &mut Fake,
    world: &Rc<RefCell<World>>,
    out: &mut Run,
    config: &I::Config,
) -> Result<(), String> {
    if fake.store.stopped {
        reopen(index, fake, world, out, config)
    } else {
        Ok(())
    }
}

/// Checks the first publish after a stop against the last one before it.
fn first_publish<I: IndexUnderTest>(index: &I, fake: &Fake, world: &Rc<RefCell<World>>) {
    let Some(rows) = index.search().rows(&fake.store) else {
        return;
    };
    let Some(before) = world.borrow_mut().reopen_before.take() else {
        return;
    };
    world.borrow_mut().check_reopen(&before, &rows);
    world.borrow_mut().shown(&rows);
    let mut w = world.borrow_mut();
    if let (Some(row), Some(failure)) = (w.failed_row.take(), w.failure.as_mut()) {
        failure.push_str(&format!("\n  the index: {}", index.explain(&fake.store, &row)));
    }
    drop(w);
    if let Some(failure) = world.borrow_mut().failure.as_mut() {
        let tail: Vec<String> = fake
            .store
            .log
            .iter()
            .rev()
            .take(24)
            .rev()
            .map(|logged| format!("{logged:?}"))
            .collect();
        failure.push_str(&format!(
            "\nthe store's last writes ({:?}):\n  {}",
            fake.store.last_stop,
            tail.join("\n  ")
        ));
    }
}

/// Why the index is woken now, if a real machine would wake it at all (card F1.1c, C1): an
/// event it is told of first (each call followed by the death check), a wake a harness call
/// owes it (a start, a summon), a last wake that worked or had an operation land inside it,
/// records waiting in a change source, or its deadline within `horizon`.
fn wake_reason<I: IndexUnderTest>(
    index: &mut I,
    fake: &mut Fake,
    world: &Rc<RefCell<World>>,
    out: &mut Run,
    config: &I::Config,
    again: bool,
    horizon: u64,
) -> Result<Option<&'static str>, String> {
    let notify = std::mem::take(&mut world.borrow_mut().notify);
    let mut reason = None;
    if notify.settings {
        index.settings_changed(fake);
        after_call(index, fake, world, out, config)?;
        reason = Some("the settings changed");
    }
    if notify.volumes {
        index.volumes_changed(fake);
        after_call(index, fake, world, out, config)?;
        reason = reason.or(Some("a unit came or went"));
    }
    if notify.power {
        index.power_changed(fake);
        after_call(index, fake, world, out, config)?;
        reason = reason.or(Some("the power changed"));
    }
    let owed = world.borrow_mut().owed.take();
    reason = reason.or(owed);
    if again {
        reason = reason.or(Some("the last wake worked or had an operation land in it"));
    }
    if reason.is_none() && fake.disk.units.iter().any(|unit| fake.has_news(unit.id)) {
        reason = Some("records wait");
    }
    if reason.is_none() {
        if let Some(at) = index.next_deadline(fake).filter(|at| *at <= horizon) {
            fake.clock.advance_to(at);
            reason = Some("its deadline");
        }
    }
    Ok(reason)
}

/// Runs the index to rest: wakes it while a real machine would (card F1.1c, C1), and then
/// applies the operations whose point never came, which wake it again by their own records; a
/// stop opens it again, and every publish is checked. Its deadlines are followed while due
/// before the next step could begin, and at a quiet step however far off, so that it settles.
fn rest<I: IndexUnderTest>(
    index: &mut I,
    fake: &mut Fake,
    world: &Rc<RefCell<World>>,
    out: &mut Run,
    config: &Config<I::Config>,
    feedback: &mut Feedback,
    quiet: bool,
) -> Option<String> {
    let horizon = if quiet {
        u64::MAX
    } else {
        fake.clock.millis + 59_000
    };
    world.borrow_mut().in_burst = false;
    let mut wakes = 0;
    // F1.1b's harness woke the index once at every rest whatever happened.
    let mut again = config.wake_always;
    loop {
        if world.borrow().failure.is_some() {
            return None;
        }
        let reason = match wake_reason(index, fake, world, out, &config.index, again, horizon) {
            Ok(reason) => reason,
            Err(failure) => return Some(failure),
        };
        if reason.is_none() {
            if fake.points.waiting() > 0 {
                for pending in fake.points.drain() {
                    pending(&mut fake.disk, &mut fake.faults, &fake.store);
                }
                again = false;
                continue;
            }
            return None;
        }
        wakes += 1;
        out.wakes += 1;
        if wakes > 400 {
            let news: Vec<UnitId> = fake
                .disk
                .units
                .iter()
                .map(|unit| unit.id)
                .filter(|unit| fake.has_news(*unit))
                .collect();
            return Some(format!(
                "the index never came to rest: woken last because {} (records wait in units {news:?}, its deadline {:?})",
                reason.unwrap_or(""),
                index.next_deadline(fake)
            ));
        }
        let applied_before = world.borrow().applied;
        let writes_before = fake.store.log.len();
        {
            // The placeholder allowance's pointer as the wake that reads an action's records
            // finds it: an action between wakes is read by the next one (`placeholder_stale`).
            let mut w = world.borrow_mut();
            for folder in w.moved_now.clone() {
                let (Some(&moved), Some(&own)) = (w.folder_moves.get(&folder), w.keys.fake.get(&folder))
                else {
                    continue;
                };
                if !index.points_to(&fake.store, folder.0, own) {
                    w.unpointed.insert(folder, moved);
                }
            }
        }
        world.borrow_mut().wakes += 1;
        let woke = {
            let _timer = Timer::new(3);
            index.wake(fake)
        };
        {
            let mut w = world.borrow_mut();
            let wake = w.wakes;
            let committed = woke == Woke::Worked && !fake.store.stopped && !fake.store.full;
            note_listings(&mut fake.calls, wake, committed, &mut w.listed);
            // The placeholder allowance's pointer, as the wake that read an action's records
            // left it: a later rebuild may give the index one again (`placeholder_stale`).
            for folder in std::mem::take(&mut w.moved_now) {
                let (Some(&moved), Some(&own)) = (w.folder_moves.get(&folder), w.keys.fake.get(&folder))
                else {
                    continue;
                };
                if !index.points_to(&fake.store, folder.0, own) {
                    w.unpointed.insert(folder, moved);
                }
            }
        }
        feedback.listings = feedback.listings.max(fake.listings);
        feedback.records = feedback.records.max(fake.records);
        if config.survey {
            let writes = fake.store.log.len() - writes_before;
            for at in std::mem::take(&mut fake.store.would_stop) {
                if at >= writes_before {
                    out.survey.push((at - writes_before, writes));
                }
            }
        }
        // A check at a point inside the wake failed: the index says what it knows of the row.
        if world.borrow().failure.is_some() {
            let mut w = world.borrow_mut();
            if let (Some(row), Some(failure)) = (w.failed_row.take(), w.failure.as_mut()) {
                failure.push_str(&format!("\n  the index: {}", index.explain(&fake.store, &row)));
            }
            return None;
        }
        // The store says whether the index died, never the index (card F1.1c, M5).
        match (woke, fake.store.stopped) {
            (Woke::Died, true) => {
                if let Err(failure) = reopen(index, fake, world, out, &config.index) {
                    return Some(failure);
                }
                again = false;
                continue;
            }
            (Woke::Died, false) => {
                return Some("the index reported its store stopped while the store runs".into())
            }
            (_, true) => {
                return Some(format!(
                    "the index went on after its store stopped: its wake ended {woke:?}"
                ))
            }
            _ => {}
        }
        // An operation that landed inside this wake (at a point of its job) wakes the index
        // again, as its records would.
        again = woke == Woke::Worked || world.borrow().applied != applied_before;
        if woke == Woke::Worked {
            if let Some(rows) = index.search().rows(&fake.store) {
                let mut w = world.borrow_mut();
                w.check_in_step(&rows, "a publish");
                w.shown(&rows);
            }
            let mut w = world.borrow_mut();
            if let (Some(row), Some(failure)) = (w.failed_row.take(), w.failure.as_mut()) {
                failure.push_str(&format!("\n  the index: {}", index.explain(&fake.store, &row)));
            }
        }
    }
}

/// A quiet rest lets the index settle (D227): once nothing is left to wake it, an index with a
/// job mid-way, a switch waiting or a commit owed waits on nothing, which is the failure (card
/// F1.1c, C1). F1.1b's harness instead woke it up to 31 times more.
fn settle<I: IndexUnderTest>(
    index: &mut I,
    fake: &mut Fake,
    world: &Rc<RefCell<World>>,
    out: &mut Run,
    config: &Config<I::Config>,
    feedback: &mut Feedback,
) -> Option<String> {
    let mut left = if config.wake_always { 31 } else { 0 };
    // A check that failed inside the rest stands: an index stopped there has not settled, and
    // saying so would hide what failed.
    if world.borrow().failure.is_some() {
        return None;
    }
    while !index.settled() {
        if left == 0 {
            let row = Row {
                unit: 0,
                path: String::new(),
                is_dir: false,
                kib: 0,
                time: 0,
                demoted: false,
            };
            return Some(format!(
                "at a quiet rest, the index waits on nothing while a job or a commit is owed\n  the index: {}\n  the store: full {} holders {:?} stopped {}",
                index.explain(&fake.store, &row),
                fake.store.full,
                fake.store.holders,
                fake.store.stopped
            ));
        }
        left -= 1;
        if let Some(failure) = rest(index, fake, world, out, config, feedback, true) {
            return Some(failure);
        }
        if world.borrow().failure.is_some() {
            return None;
        }
    }
    None
}

/// The seed's generator: the wide class's when `wide` names a folder size, and drawing the
/// person's switches (D332) for an index whose runs draw them.
fn generator_of<I: IndexUnderTest>(seed: u64, wide: Option<u32>) -> Generator {
    let mut generator = match wide {
        Some(entries) => Generator::wide_class(seed, entries),
        None => Generator::new(seed),
    };
    generator.skips = I::SWITCHES;
    generator
}

/// Runs one seed for `steps` steps.
fn run<I: IndexUnderTest>(seed: u64, steps: u64, config: &Config<I::Config>) -> Run {
    SEED_SEARCH_BOUNDS.with(|cell| cell.set(search_bounds_for_seed(seed)));
    let mut generator = generator_of::<I>(seed, config.wide);
    let trace: Option<Vec<String>> = std::env::var("FLASHRAIL_TRACE")
        .ok()
        .map(|text| text.split('|').map(str::to_string).collect());
    let model = world_for(&generator);
    let mut fake = Fake::new(seed);
    let keys = fake_of(&model, &mut fake.disk);
    // Each folder's listings, for the link allowance (SECTION-SCOPE 3.6): drained after each
    // wake by `note_listings`.
    fake.calls = Some(Vec::new());
    fake.points.ignoring = config.ignoring.clone();
    fake.disk.holds_busy = config.holds_busy;
    fake.store.stops = config.stops;
    fake.store.fills = config.fills;
    fake.store.skips = config.skips;
    fake.store.survey = config.survey;
    for fake_unit in &mut fake.disk.units {
        fake_unit.journal.drops = config.gaps;
    }
    fake.clock.millis = u64::from(generator.now()) * 1000;
    let scope_now = Rc::new(RefCell::new(model.scope.clone()));
    let world = Rc::new(RefCell::new(World {
        scope_now,
        history: History::at_rest(&model),
        model,
        events: Vec::new(),
        windows: Windows::default(),
        keys,
        since_quiet: Versions::default(),
        closed: Vec::new(),
        shut_since: HashSet::new(),
        failure: None,
        log: Vec::new(),
        history_log: Vec::new(),
        applied: 0,
        step: 0,
        order: Vec::new(),
        in_burst: false,
        reopen_before: None,
        stopped_rows: None,
        bounds: generator.bounds,
        shown_since_rest: HashSet::new(),
        shown_while_unadmitted: HashSet::new(),
        roots_left: Vec::new(),
        skips_off: false,
        hidden_since_rest: Vec::new(),
        returned_at: HashMap::new(),
        roots_added: Vec::new(),
        prior_scopes: Vec::new(),
        notify: Notify::default(),
        owed: None,
        held: HashMap::new(),
        failed_row: None,
        rest_windows: Vec::new(),
        search: Rc::new(RefCell::new(None)),
        rng: flashrail_match::reference::generator::Rng::new(seed ^ 0x5A5A),
        stats: Stats::default(),
        wakes: 0,
        listed: HashMap::new(),
        linked_writes: Vec::new(),
        link_rows: HashSet::new(),
        folder_moves: HashMap::new(),
        moved_now: Vec::new(),
        unpointed: HashMap::new(),
        placeholder_rows: HashSet::new(),
    }));
    {
        // The world starts quiet.
        let mut w = world.borrow_mut();
        w.take_entries();
        w.closed = w.closed_now();
        w.shut_since = w.excluded_now();
    }
    {
        let world = world.clone();
        fake.observer = Some(Box::new(move |_| world.borrow_mut().observe()));
    }
    {
        // A stop reads what the search side shows first, while its mappings still read (card
        // F1.1b's code check, M8).
        let world = world.clone();
        let hook: Rc<RefCell<dyn FnMut(&FakeStore)>> =
            Rc::new(RefCell::new(move |store: &FakeStore| {
                let search = world.borrow().search.borrow().clone();
                let rows = search.and_then(|search| search.rows(store));
                world.borrow_mut().stopped_rows = Some(rows.unwrap_or_default());
            }));
        fake.store.before_stop = StopHook(Some(hook));
    }
    let mut out = Run {
        switches: generator.skips,
        ..Run::default()
    };
    // Some seeds stop at the very first open's writes, so they are crash points too.
    if seed % 3 == 1 {
        let kinds = [
            StoreKind::Lock,
            StoreKind::Write,
            StoreKind::Flush,
            StoreKind::Rename,
        ];
        let how = if seed % 2 == 0 {
            StopKind::Kill
        } else {
            StopKind::PowerLoss
        };
        fake.store.stop_at = Some((kinds[(seed / 3 % 4) as usize], 0, how));
    }
    let mut index: I = match open_index(&mut fake, &world, &mut out, &config.index) {
        Ok(index) => index,
        Err(failure) => {
            out.failure = Some(format!("seed {seed}: {failure}"));
            return out;
        }
    };
    out.through = index.answers_through_the_model();
    let mut rng = flashrail_match::reference::generator::Rng::new(seed ^ 0xA5A5);
    // Timed platform states: (step they end at, what ends).
    let mut ends: Vec<(u64, Platform)> = Vec::new();
    let mut restart_next = false;
    let mut job_files: BTreeSet<String> = BTreeSet::new();
    let mut feedback = Feedback::default();
    let first = rest(
        &mut index,
        &mut fake,
        &world,
        &mut out,
        config,
        &mut feedback,
        true,
    )
    .or_else(|| {
        settle(
            &mut index,
            &mut fake,
            &world,
            &mut out,
            config,
            &mut feedback,
        )
    });
    if let Some(failure) = first {
        out.failure = Some(format!("seed {seed}: {failure}"));
        return out;
    }
    {
        let now = fake.clock.seconds();
        let mut w = world.borrow_mut();
        w.event(Event::Rest);
        let keyed = w.check_at_rest(&index, &fake.store, &mut rng, now, true);
        w.rested(keyed, true, fake.store.full);
    }
    for _ in 0..steps {
        if world.borrow().failure.is_some() {
            break;
        }
        // What the last rest did, for this step's ordinals.
        let steps_of = index.job_steps();
        feedback.rebuild_steps = steps_of.rebuild;
        feedback.switch_steps = steps_of.switch;
        feedback.rewrite_steps = steps_of.rewrite;
        feedback.widest = fake.widest;
        out.feedback.push(feedback);
        let step = {
            let _timer = Timer::new(4);
            generator.step(&world.borrow().model, &feedback)
        };
        fake.disk.step = step.number;
        fake.clock.advance_to(u64::from(step.now) * 1000);
        let crashes_before = out.crashes.len();
        let lost_before = fake.lost();
        {
            let mut w = world.borrow_mut();
            let done = std::mem::take(&mut w.log);
            let number = w.step;
            w.history_log.push((number, done));
            w.step = step.number;
            w.log = step
                .ops
                .iter()
                .map(|op| {
                    format!(
                        "{:?} {:?} at {:?} {:?}",
                        op.kind, op.actions, op.point, op.platform
                    )
                })
                .collect();
            // A discovery pass's trace (`discovery_real`): each operation naming a traced part.
            if let Some(traced) = &trace {
                for line in w.log.iter().filter(|line| traced.iter().any(|part| line.contains(part))) {
                    println!("TRACE seed {seed} step {} quiet {}: {line}", step.number, step.quiet);
                }
            }
            w.event(Event::Step(step.number));
            if step.quiet {
                w.event(Event::QuietStep);
            }
            w.in_burst = true;
        }
        // A busy folder frees at this step: at its own end, or at a quiet step, which ends every
        // hold. The index is summoned at this step's rest, the wake that happens anyway a
        // retry rides (card F1.1c, M4).
        let mut summon = fake.disk.units.iter().any(|fake_unit| {
            fake_unit.busy.iter().any(|(_, until, _)| {
                if step.quiet {
                    *until >= step.number
                } else {
                    *until == step.number
                }
            })
        });
        // What ends this step: at a quiet step, everything (one brought early by a crash
        // included), the fake's busy holds and a crash point not yet reached with it.
        if step.quiet {
            for fake_unit in &mut fake.disk.units {
                fake_unit.busy.clear();
            }
            fake.store.stop_at = None;
        }
        let mut kept = Vec::new();
        for (until, platform) in ends.drain(..) {
            if until > step.number && !step.quiet {
                kept.push((until, platform));
                continue;
            }
            match platform {
                // Space returns, or a scanner lets go: the summon this step brings retries.
                Platform::DiskFull { .. } => {
                    fake.store.full = false;
                    summon = true;
                }
                Platform::Hold { .. } => {
                    fake.store.release();
                    summon = true;
                }
                Platform::Memory { .. } => {
                    fake.probe
                        .set(flashrail_index::platform::fake::memory::windows_reading(
                            50, 50,
                        ))
                }
                _ => {}
            }
        }
        ends = kept;
        if restart_next {
            // The next start, which ends a regained window: a kill, so its first publish is
            // held to the last one before it as any stop's is (card F1.1c, M2).
            restart_next = false;
            drop(index);
            fake.store.stop(StopKind::Kill);
            let before = world.borrow_mut().stopped_rows.take().unwrap_or_default();
            world.borrow_mut().reopen_before = Some(before);
            index = match open_index(&mut fake, &world, &mut out, &config.index) {
                Ok(index) => index,
                Err(failure) => {
                    world.borrow_mut().fail(failure);
                    break;
                }
            };
            first_publish(&index, &fake, &world);
        }
        for (at, op) in step.ops.iter().enumerate() {
            let mut held = 0;
            let mut asked = 0;
            for platform in &op.platform {
                match platform {
                    Platform::Busy { .. } => {
                        asked += 1;
                        let event = hold(&world.borrow().model, &mut fake.disk, platform);
                        if let Some(event) = event {
                            held += 1;
                            let mut w = world.borrow_mut();
                            if let Event::Busy {
                                unit, key, until, ..
                            } = &event
                            {
                                let was = w.held.entry((*unit, *key)).or_default();
                                *was = (*was).max(*until);
                            }
                            w.event(event);
                        }
                    }
                    // The window opens when the unit goes, which is when the action applies; with
                    // no action the unit is away already (declared gone at a quiet step), and
                    // only the window's end moves.
                    Platform::GoneUntil { unit, until } => {
                        if op.actions.is_empty() {
                            world.borrow_mut().event(Event::Gone {
                                unit: *unit,
                                until: *until,
                            });
                        }
                    }
                    Platform::JournalGap { .. } if !config.gaps => {}
                    Platform::JournalGap { unit, roll_back } => match roll_back {
                        Some(records) => fake.roll_back_journal(
                            *unit,
                            *records as usize,
                            index.durable_cursor(*unit),
                        ),
                        None => {
                            if let Some(fake_unit) = fake.disk.unit_mut(*unit) {
                                fake_unit.journal.truncate();
                            }
                        }
                    },
                    Platform::WatchOverflow { unit } => {
                        if let Some(fake_unit) = fake.disk.unit_mut(*unit) {
                            fake_unit.watch.overflow();
                        }
                    }
                    Platform::Memory { critical, until } => {
                        fake.probe
                            .set(flashrail_index::platform::fake::memory::windows_reading(
                                if *critical { 99 } else { 92 },
                                50,
                            ));
                        if *critical {
                            index.abandon(&mut fake);
                            // Its deletes are write points: a stop there is a death like any.
                            if let Err(failure) =
                                after_call(&mut index, &mut fake, &world, &mut out, &config.index)
                            {
                                world.borrow_mut().fail(failure);
                                break;
                            }
                        }
                        ends.push((*until, platform.clone()));
                    }
                    Platform::DiskFull { until } => {
                        fake.store.full = true;
                        world.borrow_mut().event(Event::Full { until: *until });
                        ends.push((*until, platform.clone()));
                    }
                    Platform::Hold {
                        file,
                        until,
                        delete_sharing,
                    } => {
                        if let Some(name) = index.file(*file) {
                            fake.store.hold(&name, *delete_sharing);
                        }
                        ends.push((*until, platform.clone()));
                    }
                    Platform::BatterySaver { on } => {
                        fake.power.set(*on);
                        world.borrow_mut().notify.power = true;
                    }
                    Platform::SecondProcess => {
                        let before = fake.store.log.len();
                        let settings = world.borrow().scope_now.clone();
                        let bounds = world.borrow().bounds;
                        let second = I::open(&mut fake, 2, settings, bounds, &config.index);
                        if !matches!(second, Err(StoreError::Locked))
                            || fake.store.log.len() != before
                        {
                            world.borrow_mut().fail(
                                "a second process opened the data folder past its lock".into(),
                            );
                        }
                    }
                    Platform::Rebuild => index.start(Job::Rebuild(0)),
                    Platform::Rewrite => index.start(Job::Rewrite(0)),
                    Platform::Crash { kind, nth, stop } => {
                        fake.store.stop_at = Some((store_kind(*kind), *nth, stop_kind(*stop)))
                    }
                    // Raised where the operation lands, below.
                    Platform::InPageError { .. } | Platform::SecurityRecord { .. } => {}
                }
            }
            // A platform state alone applies when its operation does; a busy hold only when the
            // fake held a folder; an in-page error only when a range held it.
            let faults = op
                .platform
                .iter()
                .any(|platform| matches!(platform, Platform::InPageError { .. }));
            if op.actions.is_empty()
                && !op.platform.is_empty()
                && !faults
                && (asked == 0 || held > 0)
            {
                *world.borrow_mut().stats.applied.entry(op.kind).or_default() += 1;
            }
            match op.point {
                None => {
                    world.borrow_mut().apply(at, op, &mut fake.disk, step.now);
                    raise_faults(op, &mut fake.faults, &mut world.borrow_mut());
                }
                Some(point) => {
                    let pending_world = world.clone();
                    let pending_op = op.clone();
                    let now = step.now;
                    let pending: flashrail_index::platform::fake::points::Pending =
                        Box::new(move |disk: &mut Disk, faults: &mut FakeFaults, store: &FakeStore| {
                            // A query at the point: what the index answers now is checked
                            // first, through its search side, reading its mappings.
                            let search = pending_world.borrow().search.borrow().clone();
                            if let Some(search) = search {
                                let rows = search.rows(store);
                                let mut w = pending_world.borrow_mut();
                                if let Some(rows) = rows {
                                    w.check_in_step(&rows, "a query at a point");
                                } else {
                                    w.observe();
                                }
                                w.check_query_at_point(&*search, store, now);
                            }
                            let mut w = pending_world.borrow_mut();
                            w.apply(at, &pending_op, disk, now);
                            raise_faults(&pending_op, faults, &mut w);
                        });
                    if let Some(now_pending) = fake.points.push(fake_point(point), pending) {
                        now_pending(&mut fake.disk, &mut fake.faults, &fake.store);
                    }
                }
            }
            let recordless_refused = op
                .actions
                .iter()
                .any(|action| matches!(action, Action::Refused { on: false, .. }))
                && !op
                    .platform
                    .iter()
                    .any(|platform| matches!(platform, Platform::SecurityRecord { .. }));
            let recordless_case_clear = op
                .actions
                .iter()
                .any(|action| matches!(action, Action::CaseSensitive { on: false, .. }));
            if recordless_refused || recordless_case_clear {
                restart_next = true;
            }
        }
        if world.borrow().failure.is_some() {
            break;
        }
        // The index is summoned at the rest where a busy folder frees, space returns or a
        // scanner lets go: the wake that happens anyway a retry rides.
        if summon {
            index.summon(&mut fake);
            world.borrow_mut().owed = Some("a summon");
            if let Err(failure) = after_call(&mut index, &mut fake, &world, &mut out, &config.index)
            {
                world.borrow_mut().fail(failure);
                break;
            }
        }
        let before = fake.store.log.len();
        fake.widest = 0;
        feedback = Feedback {
            writes: [0; 5],
            listings: 0,
            records: 0,
            ..feedback
        };
        let failure = rest(
            &mut index,
            &mut fake,
            &world,
            &mut out,
            config,
            &mut feedback,
            step.quiet,
        )
        .or_else(|| {
            step.quiet
                .then(|| {
                    settle(
                        &mut index,
                        &mut fake,
                        &world,
                        &mut out,
                        config,
                        &mut feedback,
                    )
                })
                .flatten()
        });
        if let Some(failure) = failure {
            world.borrow_mut().fail(failure);
            break;
        }
        if world.borrow().failure.is_some() {
            break;
        }
        feedback.crashed = out.crashes.len() > crashes_before;
        feedback.lost = fake.lost() > lost_before;
        if summon {
            index.hide(&mut fake);
            if let Err(failure) = after_call(&mut index, &mut fake, &world, &mut out, &config.index)
            {
                world.borrow_mut().fail(failure);
                break;
            }
        }
        // Jobs the index started on its own: the lists and bases it made in a step that drew no
        // rebuild or rewrite, by their names in the store's log (card F1.1b's code check, M7).
        let asked = step.ops.iter().any(|op| {
            op.platform
                .iter()
                .any(|platform| matches!(platform, Platform::Rebuild | Platform::Rewrite))
        });
        // A job's files written again (a refused switch or rewrite retried) are its own first
        // step's: only names new to the run count.
        let (rewrites, rebuilds) =
            jobs_made(&fake.store.log[before.min(fake.store.log.len())..], &mut job_files);
        if !asked {
            out.rewrites += rewrites + rebuilds;
            out.bound_rewrites += rewrites;
        }
        for logged in &fake.store.log[before.min(fake.store.log.len())..] {
            // A table's file is no stop point once made: it goes with the process.
            if logged.file.contains("\\t-") || logged.file.starts_with("scan-") {
                continue;
            }
            let at = match logged.kind {
                StoreKind::Write => 0,
                StoreKind::Flush => 1,
                StoreKind::Rename => 2,
                StoreKind::Delete => 3,
                StoreKind::Lock => 4,
            };
            feedback.writes[at] += 1;
        }
        // The disk the model holds is the fake's.
        let differs = world
            .borrow()
            .model
            .units
            .iter()
            .find(|unit| {
                fake.disk
                    .unit(unit.id)
                    .is_none_or(|fake_unit| !same_tree(&unit.root, &fake_unit.root))
            })
            .map(|unit| unit.id);
        if let Some(unit) = differs {
            world
                .borrow_mut()
                .fail(format!("the model's unit {unit} and the fake's differ"));
        }
        if world.borrow().failure.is_some() {
            break;
        }
        let now = fake.clock.seconds();
        let mut w = world.borrow_mut();
        w.event(Event::Rest);
        let open = w.windows.open();
        w.rest_windows.push((step.number, open));
        let keyed = w.check_at_rest(&index, &fake.store, &mut rng, now, step.quiet);
        w.rested(keyed, step.quiet, fake.store.full);
    }
    let mut w = world.borrow_mut();
    out.failure = w
        .failure
        .take()
        .map(|failure| format!("seed {seed}: {failure}"));
    out.rest_windows = std::mem::take(&mut w.rest_windows);
    let mut step = 0;
    for event in &w.events {
        match event {
            Event::Step(number) => step = *number,
            Event::Regained { .. } => out.regained.push((step, event.clone())),
            _ => {}
        }
    }
    out.order = std::mem::take(&mut w.order);
    out.stats = w.stats.clone();
    for logged in &fake.store.log {
        out.sites.insert(logged.site);
    }
    out.points = fake.points.applied.clone();
    out.points_exact = fake.points.applied_exact.clone();
    out.drained = fake.points.drained;
    out.registered = fake.faults.registered();
    out
}

// ------------------------------------------------------------------ the windows, with no index

/// The windows at each step's rest, rebuilt from the generator, the model and the fake disk
/// alone, the operations applied in the order the run applied them, with no index at all.
fn windows_without_an_index(seed: u64, ran: &Run) -> (Vec<(u64, Vec<Window>)>, Vec<(u64, Event)>) {
    let mut generator = Generator::new(seed);
    generator.skips = ran.switches;
    let mut model = world_for(&generator);
    let mut disk = Disk::new(seed);
    let mut keys = fake_of(&model, &mut disk);
    let mut windows = Windows::default();
    let mut out = Vec::new();
    let mut regained = Vec::new();
    for feedback in ran.feedback.iter().take(ran.rest_windows.len()) {
        let step = generator.step(&model, feedback);
        disk.step = step.number;
        windows.see(&Event::Step(step.number));
        if step.quiet {
            windows.see(&Event::QuietStep);
            for unit in &mut disk.units {
                unit.busy.clear();
            }
        }
        let order: Vec<(usize, bool)> = ran
            .order
            .iter()
            .filter(|(number, _, _)| *number == step.number)
            .map(|(_, at, during)| (*at, *during))
            .collect();
        let see = |events: Vec<Event>, windows: &mut Windows, regained: &mut Vec<(u64, Event)>| {
            for event in events {
                if matches!(event, Event::Regained { .. }) {
                    regained.push((step.number, event.clone()));
                }
                windows.see(&event);
            }
        };
        for (at, op) in step.ops.iter().enumerate() {
            for platform in &op.platform {
                match platform {
                    Platform::Busy { .. } => {
                        if let Some(event) = hold(&model, &mut disk, platform) {
                            windows.see(&event);
                        }
                    }
                    Platform::DiskFull { until } => windows.see(&Event::Full { until: *until }),
                    Platform::GoneUntil { unit, until } if op.actions.is_empty() => {
                        windows.see(&Event::Gone {
                            unit: *unit,
                            until: *until,
                        })
                    }
                    _ => {}
                }
            }
            if order.contains(&(at, true)) {
                let applied = apply_op(&mut model, &mut disk, &mut keys, op, step.now);
                see(applied.events, &mut windows, &mut regained);
            }
        }
        for (at, during) in &order {
            if !during {
                let applied = apply_op(&mut model, &mut disk, &mut keys, &step.ops[*at], step.now);
                see(applied.events, &mut windows, &mut regained);
            }
        }
        windows.see(&Event::Rest);
        out.push((step.number, windows.open()));
    }
    (out, regained)
}

// ------------------------------------------------------------------ the tests

/// Held while seeds run: each test's seeds have every core to themselves, so no test's runs
/// wait on another's.
static MACHINE: std::sync::Mutex<()> = std::sync::Mutex::new(());

thread_local! {
    /// The most processor time any one of the last `seeds_holding_the_machine`'s threads
    /// spent, in seconds.
    static BUSIEST: std::cell::Cell<f64> = const { std::cell::Cell::new(0.0) };
}

/// How long the calling thread has been on a processor, in seconds, within a clock tick
/// (15.6 ms) of the truth. Without Windows' thread times, the clock.
#[cfg(windows)]
fn thread_seconds() -> f64 {
    #[repr(C)]
    #[derive(Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentThread() -> isize;
        fn GetThreadTimes(
            thread: isize,
            created: *mut FileTime,
            exited: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
    }
    let (mut created, mut exited, mut kernel, mut user) = (
        FileTime::default(),
        FileTime::default(),
        FileTime::default(),
        FileTime::default(),
    );
    // SAFETY: the calling thread's pseudo-handle and four out-parameters.
    let read = unsafe {
        GetThreadTimes(
            GetCurrentThread(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    };
    assert_ne!(read, 0, "this thread's times");
    let ticks = |at: FileTime| (u64::from(at.high) << 32 | u64::from(at.low)) as f64;
    // In 100 ns units.
    (ticks(kernel) + ticks(user)) / 1e7
}

#[cfg(not(windows))]
fn thread_seconds() -> f64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}

fn every_seed<I: IndexUnderTest>(seeds: u64, steps: u64, config: &Config<I::Config>) -> Vec<Run>
where
    I::Config: Sync,
{
    let _machine = MACHINE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    seeds_holding_the_machine::<I>(seeds, steps, config)
}

/// Every seed below `seeds`, run on as many threads as the machine has, each seed's run whole
/// on one thread (the harness's state is per seed); in seed order, with the time each part
/// took summed into this thread's `TIMES`.
fn seeds_holding_the_machine<I: IndexUnderTest>(
    seeds: u64,
    steps: u64,
    config: &Config<I::Config>,
) -> Vec<Run>
where
    I::Config: Sync,
{
    seeds_from::<I>(0..seeds, steps, config)
}

/// Every seed of `range`, as `seeds_holding_the_machine` runs them; a range of even length
/// starting at an even seed keeps its even seeds first.
fn seeds_from<I: IndexUnderTest>(
    range: std::ops::Range<u64>,
    steps: u64,
    config: &Config<I::Config>,
) -> Vec<Run>
where
    I::Config: Sync,
{
    let first = range.start;
    let seeds = range.end.saturating_sub(range.start);
    let threads = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .min(seeds as usize)
        .max(1);
    let next = std::sync::atomic::AtomicU64::new(0);
    let done: Vec<(Vec<(u64, Run, [f64; 16])>, f64)> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let on_processor = thread_seconds();
                    let mut out = Vec::new();
                    loop {
                        let at = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if at >= seeds {
                            break;
                        }
                        // The even seeds, whose wide folder is the larger, go first, so the
                        // slowest runs are not the last to start.
                        let evens = seeds.div_ceil(2);
                        let seed = first
                            + if at < evens {
                                at * 2
                            } else {
                                (at - evens) * 2 + 1
                            };
                        TIMES.with(|times| *times.borrow_mut() = [0.0; 16]);
                        let began = Instant::now();
                        let mut ran = run::<I>(seed, steps, config);
                        ran.secs = began.elapsed().as_secs_f64();
                        let times = TIMES.with(|times| *times.borrow());
                        out.push((seed, ran, times));
                    }
                    (out, thread_seconds() - on_processor)
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|worker| worker.join().expect("a seed's thread"))
            .collect()
    });
    BUSIEST.with(|busiest| {
        busiest.set(done.iter().map(|(_, spent)| *spent).fold(0.0, f64::max));
    });
    let mut all: Vec<(u64, Run, [f64; 16])> = done.into_iter().flat_map(|(out, _)| out).collect();
    all.sort_by_key(|(seed, _, _)| *seed);
    TIMES.with(|times| {
        let mut times = times.borrow_mut();
        for (_, _, spent) in &all {
            for (at, one) in spent.iter().enumerate() {
                times[at] += one;
            }
        }
    });
    all.into_iter().map(|(_, run, _)| run).collect()
}

/// The first failing seed of `seeds`, with its failure.
fn red_within(seeds: u64, steps: u64, config: &Config<Flaw>) -> Option<(u64, String)> {
    let red = every_seed::<Toy>(seeds, steps, config)
        .into_iter()
        .enumerate()
        .find_map(|(seed, run)| run.failure.map(|failure| (seed as u64, failure)));
    // The first line of the first failure, for the record.
    let first = red
        .as_ref()
        .map(|(_, failure)| failure.lines().next().unwrap_or("").to_string());
    println!("RED {:?} within {seeds} seeds: {first:?}", config.index);
    red
}

/// Every point kind but `kept`.
fn all_points_but(kept: Option<FakePoint>) -> Vec<FakePoint> {
    FakePoint::KINDS
        .iter()
        .copied()
        .filter(|kind| kept.is_none_or(|kept| !kind.same_kind(kept)))
        .collect()
}

/// The toy against the model: green on 100 seeds of 200 steps, and the index announced every
/// kind of point at least 100 times. The time is a bench line, never an assert (card F1.1b,
/// M18): an outside load raises it, and the asserts are on counts only.
#[test]
fn index_equals_model() {
    equals_model::<Toy>(0..100, 200, &Config::of(Flaw::None), "index_equals_model");
}

/// The seeds the real index's long runs take: `FLASHRAIL_SEEDS` as `from..to`, else the
/// default.
fn seed_range(default: std::ops::Range<u64>) -> std::ops::Range<u64> {
    std::env::var("FLASHRAIL_SEEDS")
        .ok()
        .and_then(|text| {
            let (from, to) = text.split_once("..")?;
            Some(from.trim().parse().ok()?..to.trim().parse().ok()?)
        })
        .unwrap_or(default)
}

/// Card F1.2's real index on its follower (S8): 0 differences at every quiet rest, 0 breaches
/// between them, on 100 seeds of 200 steps, the person's switches drawn.
#[test]
fn index_equals_model_real() {
    let steps = std::env::var("FLASHRAIL_STEPS")
        .ok()
        .and_then(|text| text.parse().ok())
        .unwrap_or(200);
    equals_model::<Real>(
        seed_range(0..100),
        steps,
        &Config::of(()),
        "index_equals_model_real",
    );
}

/// The same on 10,000 seeds of 1,000 steps in release (design 11.4), in parts of
/// `FLASHRAIL_SEEDS` so each fits a build slot.
#[test]
#[ignore = "release, through build-slot, FLASHRAIL_SEEDS=from..to"]
fn index_equals_model_real_long() {
    let seeds = seed_range(0..10_000);
    equals_model::<Real>(seeds, 1_000, &Config::of(()), "index_equals_model_real_long");
}

/// A discovery pass (Plan_Traps: never one seed at a time): every seed of `FLASHRAIL_SEEDS` on the
/// real index, `FLASHRAIL_STEPS` steps (200 by default), each red's first line printed and, with
/// `FLASHRAIL_REDS` naming a folder, written whole to `seed-<n>.txt` there; it never fails on a
/// red. With `FLASHRAIL_TRACE` set, `run` prints each operation whose text holds one of its
/// `|`-separated parts.
#[test]
#[ignore = "a discovery pass: release, through build-slot, FLASHRAIL_SEEDS=from..to"]
fn discovery_real() {
    let steps = std::env::var("FLASHRAIL_STEPS")
        .ok()
        .and_then(|text| text.parse().ok())
        .unwrap_or(200);
    let seeds = seed_range(0..100);
    let folder = std::env::var("FLASHRAIL_REDS").ok();
    let began = Instant::now();
    let runs = {
        let _machine = MACHINE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        seeds_from::<Real>(seeds.clone(), steps, &Config::of(()))
    };
    let mut red = 0;
    for (at, run) in runs.iter().enumerate() {
        let Some(failure) = &run.failure else {
            continue;
        };
        red += 1;
        let seed = seeds.start + at as u64;
        if let Some(folder) = &folder {
            let written = std::fs::create_dir_all(folder)
                .and_then(|()| std::fs::write(format!("{folder}/seed-{seed}.txt"), failure));
            assert!(written.is_ok(), "the red of seed {seed} was not written: {written:?}");
        }
        println!("RED {seed}: {}", failure.lines().next().unwrap_or(""));
    }
    let busiest = BUSIEST.with(std::cell::Cell::get);
    let generator = TIMES.with(|times| times.borrow()[4]);
    println!(
        "DISCOVERY seeds {seeds:?} steps {steps}: {red} red; wall {:.1} s, busiest thread {busiest:.1} s, generator {generator:.1} s",
        began.elapsed().as_secs_f64()
    );
}

/// A folder that left the tree, changed there and came back to its old place while busy
/// answers none of the content it had before it left: a name with an unpaired surrogate is no
/// name the follower keeps, and the folder's own listing, once it frees, places it by its word
/// on where it is (seed 302 of `index_equals_model_real_long`, step 93).
#[test]
fn a_busy_folder_back_in_its_old_place_answers_no_old_content() {
    let generator = Generator::new(0);
    let model = world_for(&generator);
    let mut fake = Fake::new(0);
    fake_of(&model, &mut fake.disk);
    let now = generator.now();
    fake.clock.millis = u64::from(now) * 1000;
    let settings = Rc::new(RefCell::new(model.scope.clone()));
    let mut index = Real::open(&mut fake, 1, settings, Bounds::FULL, &()).expect("opens");
    let rest = |index: &mut Real, fake: &mut Fake| {
        for _ in 0..100 {
            let woke = index.wake(fake);
            let news = fake.disk.units.iter().any(|unit| fake.has_news(unit.id));
            if woke != Woke::Worked && !news {
                return;
            }
        }
        panic!("the index never came to rest");
    };
    let units = |text: &str| -> Vec<u16> { text.encode_utf16().collect() };
    let old = |index: &Real, fake: &Fake| -> Vec<Row> {
        index
            .search()
            .rows(&fake.store)
            .expect("published")
            .into_iter()
            .filter(|row| row.path.starts_with("D:\\Data\\") && row.kib == 64)
            .collect()
    };
    rest(&mut index, &mut fake);
    assert!(
        !old(&index, &fake).is_empty(),
        "D:\\Data\\records.csv does not answer at the start"
    );
    // Out of the tree: a name with an unpaired surrogate has no row and is never walked.
    let away: Vec<u16> = units("Data").into_iter().chain([0xD800]).collect();
    fake.disk.apply(
        &FsOp::Rename {
            unit: 1,
            from: vec![units("Data")],
            parent: Vec::new(),
            name: away.clone(),
        },
        now + 10,
    );
    rest(&mut index, &mut fake);
    fake.disk.apply(
        &FsOp::Write {
            unit: 1,
            path: vec![away.clone(), units("records.csv")],
            kib: 99,
        },
        now + 20,
    );
    rest(&mut index, &mut fake);
    // Back where it was, and busy before any listing of it.
    fake.disk.apply(
        &FsOp::Rename {
            unit: 1,
            from: vec![away],
            parent: Vec::new(),
            name: units("Data"),
        },
        now + 30,
    );
    assert!(
        fake.disk
            .hold_busy(1, &[units("Data")], u64::MAX, false)
            .is_some(),
        "D:\\Data is not held busy"
    );
    rest(&mut index, &mut fake);
    let answered = old(&index, &fake);
    assert!(
        answered.is_empty(),
        "the folder answers content from before it left the tree: {answered:?}"
    );
}

/// A folder the index holds unlisted is deep re-listed even when nothing on disk changed and the
/// follower listed it already, as a follower re-lists every unlisted folder (design 4.2, D25;
/// seeds 205 and 382 of V5). Here an exclusion only the index knew of comes and goes, so
/// its markers leave `D:\Data\Old` unlisted with no record or crawl to list it again.
#[test]
fn an_unlisted_folder_the_index_knows_is_listed_again() {
    let generator = Generator::new(0);
    let model = world_for(&generator);
    let mut fake = Fake::new(0);
    fake_of(&model, &mut fake.disk);
    let now = generator.now();
    fake.clock.millis = u64::from(now) * 1000;
    let settings = Rc::new(RefCell::new(model.scope.clone()));
    let mut index = Real::open(&mut fake, 1, settings, Bounds::FULL, &()).expect("opens");
    let rest = |index: &mut Real, fake: &mut Fake| {
        for _ in 0..100 {
            let woke = index.wake(fake);
            let news = fake.disk.units.iter().any(|unit| fake.has_news(unit.id));
            if woke != Woke::Worked && !news {
                return;
            }
        }
        panic!("the index never came to rest");
    };
    let below = |index: &Real, fake: &Fake| -> Vec<Row> {
        index
            .search()
            .rows(&fake.store)
            .expect("published")
            .into_iter()
            .filter(|row| row.path.starts_with("D:\\Data\\Old\\"))
            .collect()
    };
    rest(&mut index, &mut fake);
    let before = below(&index, &fake);
    assert!(!before.is_empty(), "nothing answers below D:\\Data\\Old at the start");
    let filters = engine_filters(&index.settings.borrow());
    let mut excluded = engine_scope(&index.settings.borrow());
    excluded.excluded.push("D:\\Data\\Old".to_string());
    index
        .engine
        .apply_scope(&mut fake, excluded, filters.clone())
        .expect("the exclusion is set");
    rest(&mut index, &mut fake);
    let scope = engine_scope(&index.settings.borrow());
    index
        .engine
        .apply_scope(&mut fake, scope, filters)
        .expect("the exclusion is removed");
    rest(&mut index, &mut fake);
    let unlisted = index.engine.index.tree(1).expect("unit 1").owed.clone();
    assert_eq!(
        below(&index, &fake),
        before,
        "D:\\Data\\Old is not listed again (unlisted: {unlisted:?})"
    );
}

/// A named root's walk whose folder reports a path of another length than the walk (one moved
/// while the walk read it) takes it as gone, with no panic and no row below it: the probe of a
/// named root below a refused folder reports one name for two (V5 part 2's panic at
/// `names[depth]`, the follower stub's graft; on the engine, the probe's own place check).
#[test]
fn a_graft_with_fewer_names_than_keys_hands_its_folder_without_a_panic() {
    let generator = Generator::new(0);
    let model = world_for(&generator);
    let mut fake = Fake::new(0);
    fake_of(&model, &mut fake.disk);
    let now = generator.now();
    fake.clock.millis = u64::from(now) * 1000;
    let mut scope = model.scope.clone();
    scope.roots.push("D:\\Data\\Old".to_string());
    let settings = Rc::new(RefCell::new(scope));
    let mut index = Real::open(&mut fake, 1, settings, Bounds::FULL, &()).expect("opens");
    let rest = |index: &mut Real, fake: &mut Fake, after: &str| {
        for _ in 0..400 {
            let woke = index.wake(fake);
            let news = fake.disk.units.iter().any(|unit| fake.has_news(unit.id));
            if woke != Woke::Worked && !news {
                return;
            }
        }
        panic!("the index never came to rest after {after}");
    };
    let units = |text: &str| -> Vec<u16> { text.encode_utf16().collect() };
    rest(&mut index, &mut fake, "the open");
    let old = fake
        .disk
        .node(1, &[units("Data"), units("Old")])
        .map(|node| node.key)
        .expect("D:\\Data\\Old");
    // D:\Data refuses its listing, so the named root below it is reached by a probe of its
    // name, and that probe reports one name where the walk asked for two.
    fake.elsewhere.insert((1, old), vec![units("Old")]);
    fake.calls = Some(Vec::new());
    fake.disk.apply(
        &FsOp::Refused {
            unit: 1,
            path: vec![units("Data")],
            on: true,
            record: true,
        },
        now + 10,
    );
    rest(&mut index, &mut fake, "the refusal");
    let probed = fake.calls.as_ref().expect("the calls").iter().any(|call| {
        matches!(call, Called::Probe { name, answer: Probed::Opened { .. }, .. } if *name == units("Old"))
    });
    assert!(probed, "the walk to D:\\Data\\Old did not probe it below its refused parent");
    let below: Vec<Row> = index
        .search()
        .rows(&fake.store)
        .expect("published")
        .into_iter()
        .filter(|row| row.path.starts_with("D:\\Data\\Old\\"))
        .collect();
    assert!(
        below.is_empty(),
        "a probe that reported another place answered the root below it: {below:?}"
    );
}

/// A named root below a refused folder whose probe answers busy is held as the way it was, with
/// no row: the folder lists nothing, so nothing below it answers, as when the probe opens it
/// (C5c7.9 finding 5, seed 10: `C:\Users\me\AppData\Local` failing below the refused `AppData`
/// answered the row its parent's last listing stored).
#[test]
fn a_busy_root_below_a_refused_folder_answers_no_row() {
    let generator = Generator::new(0);
    let model = world_for(&generator);
    let mut fake = Fake::new(0);
    fake_of(&model, &mut fake.disk);
    let now = generator.now();
    fake.clock.millis = u64::from(now) * 1000;
    let mut scope = model.scope.clone();
    scope.roots.push("D:\\Data\\Old".to_string());
    let settings = Rc::new(RefCell::new(scope));
    let mut index = Real::open(&mut fake, 1, settings, Bounds::FULL, &()).expect("opens");
    let rest = |index: &mut Real, fake: &mut Fake, after: &str| {
        for _ in 0..400 {
            let woke = index.wake(fake);
            let news = fake.disk.units.iter().any(|unit| fake.has_news(unit.id));
            if woke != Woke::Worked && !news {
                return;
            }
        }
        panic!("the index never came to rest after {after}");
    };
    let units = |text: &str| -> Vec<u16> { text.encode_utf16().collect() };
    let answers = |index: &Real, fake: &Fake| {
        index
            .search()
            .rows(&fake.store)
            .expect("published")
            .iter()
            .any(|row| row.path == "D:\\Data\\Old")
    };
    rest(&mut index, &mut fake, "the open");
    assert!(
        answers(&index, &fake),
        "D:\\Data\\Old does not answer before the refusal, so the case shows nothing"
    );
    let old = vec![units("Data"), units("Old")];
    assert!(
        fake.disk.hold_busy(1, &old, u64::MAX, true).is_some(),
        "D:\\Data\\Old is not held failing"
    );
    fake.disk.apply(
        &FsOp::Refused {
            unit: 1,
            path: vec![units("Data")],
            on: true,
            record: true,
        },
        now + 10,
    );
    rest(&mut index, &mut fake, "the refusal");
    assert!(
        !answers(&index, &fake),
        "D:\\Data\\Old answers its stored row below its refused parent"
    );
}

/// A named root below a refused folder whose probe answered busy is walked once it frees: the
/// busy name's key is not known, so its parent stays pending, as a busy listing does (C5c7.9
/// finding 5, seed 12: `C:\Users\me\Projects\app` was held busy when it was named a root below
/// the link `Projects`, was never probed again, and its rows stayed missing).
#[test]
fn a_root_whose_probe_answered_busy_is_walked_once_it_frees() {
    let generator = Generator::new(0);
    let model = world_for(&generator);
    let mut fake = Fake::new(0);
    fake_of(&model, &mut fake.disk);
    let now = generator.now();
    fake.clock.millis = u64::from(now) * 1000;
    let units = |text: &str| -> Vec<u16> { text.encode_utf16().collect() };
    let old = vec![units("Data"), units("Old")];
    fake.disk.apply(
        &FsOp::Create {
            unit: 1,
            parent: old.clone(),
            name: units("a.txt"),
            folder: false,
            kib: 1,
            hidden: false,
            content: Vec::new(),
        },
        now,
    );
    fake.disk.apply(
        &FsOp::Refused {
            unit: 1,
            path: vec![units("Data")],
            on: true,
            record: false,
        },
        now,
    );
    assert!(
        fake.disk.hold_busy(1, &old, u64::MAX, false).is_some(),
        "D:\\Data\\Old is not held busy"
    );
    let mut scope = model.scope.clone();
    scope.roots.push("D:\\Data\\Old".to_string());
    let settings = Rc::new(RefCell::new(scope));
    let mut index = Real::open(&mut fake, 1, settings, Bounds::FULL, &()).expect("opens");
    let rest = |index: &mut Real, fake: &mut Fake, after: &str| {
        for _ in 0..400 {
            let woke = index.wake(fake);
            let news = fake.disk.units.iter().any(|unit| fake.has_news(unit.id));
            if woke != Woke::Worked && !news {
                return;
            }
        }
        panic!("the index never came to rest after {after}");
    };
    let answers = |index: &Real, fake: &Fake| {
        index
            .search()
            .rows(&fake.store)
            .expect("published")
            .iter()
            .any(|row| row.path == "D:\\Data\\Old\\a.txt")
    };
    rest(&mut index, &mut fake, "the open");
    assert!(
        !answers(&index, &fake),
        "D:\\Data\\Old\\a.txt answers while its root is busy, so the case shows nothing"
    );
    if let Some(unit) = fake.disk.unit_mut(1) {
        unit.busy.clear();
    }
    index.summon(&mut fake);
    rest(&mut index, &mut fake, "the root freed");
    assert!(
        answers(&index, &fake),
        "D:\\Data\\Old\\a.txt is missing after its root freed"
    );
}

/// A gone folder that a listing's busy probe hands back, as the entry its folder held under that
/// name, is asked once a stretch, not at every wake: that listing names nothing new, and its
/// folder is listed again once the name frees (seed 157: `E:\1tsx356.rs` refused,
/// `~BbA~O.Q323.LOG` below it deleted, made again and held failing; the old folder, owed because
/// its own word named another name, answered gone at each wake, its refused parent's listing
/// handed its key back, and the index never rested).
#[test]
fn a_gone_folder_a_refused_folder_s_busy_probe_hands_back_is_asked_once_a_stretch() {
    assert!(
        rests_with_a_gone_folder_handed_back(false),
        "the index never came to rest while a refused folder's busy probe handed back a gone folder"
    );
}

/// The same below a link, which lists nothing either and probes the way to a named root below it.
#[test]
fn a_gone_folder_a_link_s_busy_probe_hands_back_is_asked_once_a_stretch() {
    assert!(
        rests_with_a_gone_folder_handed_back(true),
        "the index never came to rest while a link's busy probe handed back a gone folder"
    );
}

/// A folder the tree owes a listing of alone while the pending set holds it waits for the
/// pending set's retry: a listing before then reads the same busy name (seed 675: the refused
/// `D:\LONG348...`'s probe of `r1377.bak` answered busy and handed back the key its content
/// held there, a folder since moved to `D:\`; each holder's listing owed the other one, at every
/// wake, and the index never rested).
#[test]
fn a_folder_owed_while_pending_waits_for_its_retry() {
    let generator = Generator::new(0);
    let model = world_for(&generator);
    let mut fake = Fake::new(0);
    fake_of(&model, &mut fake.disk);
    let now = generator.now();
    fake.clock.millis = u64::from(now) * 1000;
    let mut scope = model.scope.clone();
    scope.roots.push("D:\\Data\\Old".to_string());
    let settings = Rc::new(RefCell::new(scope));
    let mut index = Real::open(&mut fake, 1, settings, Bounds::FULL, &()).expect("opens");
    let rests = |index: &mut Real, fake: &mut Fake| {
        (0..400).any(|_| {
            let woke = index.wake(fake);
            let news = fake.disk.units.iter().any(|unit| fake.has_news(unit.id));
            woke != Woke::Worked && !news
        })
    };
    let units = |text: &str| -> Vec<u16> { text.encode_utf16().collect() };
    let data = vec![units("Data")];
    let old = vec![units("Data"), units("Old")];
    assert!(rests(&mut index, &mut fake), "the index never came to rest after the open");
    // Between two wakes: Data refused, Old made a placeholder and moved to D:\ as Moved, and a new
    // Old made in Data and held busy. Data's probe of Old answers busy and hands back the moved
    // folder's key, which D:\'s listing holds as the placeholder D:\Moved: a folder the walk
    // does not enter, listed by two folders, each owed while the other's listing is the newer.
    fake.disk.apply(
        &FsOp::Refused {
            unit: 1,
            path: data.clone(),
            on: true,
            record: true,
        },
        now + 10,
    );
    fake.disk.apply(
        &FsOp::Recall {
            unit: 1,
            path: old.clone(),
            on: true,
        },
        now + 10,
    );
    fake.disk.apply(
        &FsOp::Rename {
            unit: 1,
            from: old.clone(),
            parent: Vec::new(),
            name: units("Moved"),
        },
        now + 10,
    );
    fake.disk.apply(
        &FsOp::Create {
            unit: 1,
            parent: data,
            name: units("Old"),
            folder: true,
            kib: 0,
            hidden: false,
            content: Vec::new(),
        },
        now + 10,
    );
    assert!(
        fake.disk.hold_busy(1, &old, u64::MAX, false).is_some(),
        "D:\\Data\\Old is not held busy"
    );
    assert!(
        rests(&mut index, &mut fake),
        "the index never came to rest while a busy probe's holder and a moved folder's new parent owed each other"
    );
}

/// A rule file written in a placeholder on a named root's way hides what it names below the
/// root: the placeholder's listing alone reads its rule files by name, and a change there lists
/// it deep, as a folder's listing whose rule-named children changed does (C5c21.9 finding 1).
#[test]
fn a_rule_file_written_in_a_placeholder_reaches_a_root_below_it() {
    assert!(
        !answers_after_a_placeholder_rule_file(None),
        "a file a placeholder's new rule file hides answers below a root under it"
    );
}

/// The same for a rule file the placeholder held already, whose content changes.
#[test]
fn a_rule_file_changed_in_a_placeholder_reaches_a_root_below_it() {
    assert!(
        !answers_after_a_placeholder_rule_file(Some(b"*.nothing\n")),
        "a file a placeholder's changed rule file hides answers below a root under it"
    );
}

/// `D:\Data\Old` named a root below the placeholder `D:\Data`, `D:\Data\Old\b~c.txt` in it, and
/// `D:\Data\.ignore` holding `before` if given; after a rest, the `.ignore` written to hold
/// `*~*`. Whether `b~c.txt` answers at the next rest.
fn answers_after_a_placeholder_rule_file(before: Option<&[u8]>) -> bool {
    let generator = Generator::new(0);
    let model = world_for(&generator);
    let mut fake = Fake::new(0);
    fake_of(&model, &mut fake.disk);
    let now = generator.now();
    fake.clock.millis = u64::from(now) * 1000;
    let units = |text: &str| -> Vec<u16> { text.encode_utf16().collect() };
    let data = vec![units("Data")];
    let old = vec![units("Data"), units("Old")];
    fake.disk.apply(
        &FsOp::Create {
            unit: 1,
            parent: old.clone(),
            name: units("b~c.txt"),
            folder: false,
            kib: 1,
            hidden: false,
            content: Vec::new(),
        },
        now,
    );
    if let Some(content) = before {
        fake.disk.apply(
            &FsOp::Create {
                unit: 1,
                parent: data.clone(),
                name: units(".ignore"),
                folder: false,
                kib: 1,
                hidden: false,
                content: content.to_vec(),
            },
            now,
        );
    }
    fake.disk.apply(
        &FsOp::Recall {
            unit: 1,
            path: data.clone(),
            on: true,
        },
        now,
    );
    let mut scope = model.scope.clone();
    scope.roots.push("D:\\Data\\Old".to_string());
    let settings = Rc::new(RefCell::new(scope));
    let mut index = Real::open(&mut fake, 1, settings, Bounds::FULL, &()).expect("opens");
    let rests = |index: &mut Real, fake: &mut Fake| {
        (0..400).any(|_| {
            let woke = index.wake(fake);
            let news = fake.disk.units.iter().any(|unit| fake.has_news(unit.id));
            woke != Woke::Worked && !news
        })
    };
    let answers = |index: &Real, fake: &Fake| {
        index
            .search()
            .rows(&fake.store)
            .expect("published")
            .iter()
            .any(|row| row.path == "D:\\Data\\Old\\b~c.txt")
    };
    assert!(rests(&mut index, &mut fake), "the index never came to rest after the open");
    assert!(
        answers(&index, &fake),
        "D:\\Data\\Old\\b~c.txt does not answer before the rule file, so the case shows nothing"
    );
    let write = match before {
        Some(_) => FsOp::Content {
            unit: 1,
            path: [data, vec![units(".ignore")]].concat(),
            content: b"*~*\n".to_vec(),
        },
        None => FsOp::Create {
            unit: 1,
            parent: data,
            name: units(".ignore"),
            folder: false,
            kib: 1,
            hidden: false,
            content: b"*~*\n".to_vec(),
        },
    };
    fake.disk.apply(&write, now + 10);
    assert!(rests(&mut index, &mut fake), "the index never came to rest after the rule file");
    answers(&index, &fake)
}

/// A job drawn between wakes asks for a wake for its first step, as the end of the wake in which
/// the engine starts its own arms the timer (seeds 916 and 919 of the wider pass: a rewrite and
/// a rebuild drawn in a step whose records woke nothing, then a quiet rest with the job owed).
#[test]
fn a_drawn_job_asks_for_a_wake() {
    let generator = Generator::new(0);
    let model = world_for(&generator);
    let mut fake = Fake::new(0);
    fake_of(&model, &mut fake.disk);
    fake.clock.millis = u64::from(generator.now()) * 1000;
    let settings = Rc::new(RefCell::new(model.scope.clone()));
    let mut index = Real::open(&mut fake, 1, settings, Bounds::FULL, &()).expect("opens");
    let rests = (0..400).any(|_| {
        let woke = index.wake(&mut fake);
        let news = fake.disk.units.iter().any(|unit| fake.has_news(unit.id));
        woke != Woke::Worked && !news
    });
    assert!(rests, "the index never came to rest after the open");
    assert_eq!(
        index.next_deadline(&fake),
        None,
        "the index asks for a wake at rest, so the case shows nothing"
    );
    index.start(Job::Rewrite(0));
    assert_eq!(
        index.next_deadline(&fake),
        Some(fake.clock.millis),
        "a drawn rewrite asks for no wake for its first step"
    );
}

/// `D:\Data\Old` named a root; Old renamed and renamed back while busy, so its own word names
/// another name; then, between two wakes, `Data` refused or made a link, `Old` deleted and made
/// again, the new folder failing. Whether the index then rests within 400 wakes.
fn rests_with_a_gone_folder_handed_back(link: bool) -> bool {
    let generator = Generator::new(0);
    let model = world_for(&generator);
    let mut fake = Fake::new(0);
    fake_of(&model, &mut fake.disk);
    let now = generator.now();
    fake.clock.millis = u64::from(now) * 1000;
    let mut scope = model.scope.clone();
    scope.roots.push("D:\\Data\\Old".to_string());
    let settings = Rc::new(RefCell::new(scope));
    let mut index = Real::open(&mut fake, 1, settings, Bounds::FULL, &()).expect("opens");
    // Whether the index rests within 400 wakes.
    let rests = |index: &mut Real, fake: &mut Fake| {
        (0..400).any(|_| {
            let woke = index.wake(fake);
            let news = fake.disk.units.iter().any(|unit| fake.has_news(unit.id));
            woke != Woke::Worked && !news
        })
    };
    let units = |text: &str| -> Vec<u16> { text.encode_utf16().collect() };
    let data = vec![units("Data")];
    let old = vec![units("Data"), units("Old")];
    assert!(rests(&mut index, &mut fake), "the index never came to rest after the open");
    // Old renamed Y, then back to Old while busy: Data's listing holds it as Old, and its own
    // word, from its last listing, still names Y.
    let y = vec![units("Data"), units("Y")];
    fake.disk.apply(
        &FsOp::Rename {
            unit: 1,
            from: old.clone(),
            parent: data.clone(),
            name: units("Y"),
        },
        now + 10,
    );
    assert!(rests(&mut index, &mut fake), "the index never came to rest after the rename");
    assert!(
        fake.disk.hold_busy(1, &y, u64::MAX, false).is_some(),
        "D:\\Data\\Y is not held busy"
    );
    fake.disk.apply(
        &FsOp::Rename {
            unit: 1,
            from: y,
            parent: data.clone(),
            name: units("Old"),
        },
        now + 15,
    );
    assert!(rests(&mut index, &mut fake), "the index never came to rest after the rename back");
    if let Some(unit) = fake.disk.unit_mut(1) {
        unit.busy.clear();
    }
    // Between two wakes: Data refused or made a link, Old deleted and made again, the new folder
    // failing. Data lists nothing, its probe of the name answers failing and hands back the old
    // folder's key, which the tree owes (its own word names Y) and which answers gone.
    let lists_nothing = if link {
        FsOp::Reparse {
            unit: 1,
            path: data.clone(),
            on: true,
        }
    } else {
        FsOp::Refused {
            unit: 1,
            path: data.clone(),
            on: true,
            record: true,
        }
    };
    fake.disk.apply(&lists_nothing, now + 20);
    fake.disk.apply(
        &FsOp::Delete {
            unit: 1,
            path: old.clone(),
        },
        now + 20,
    );
    fake.disk.apply(
        &FsOp::Create {
            unit: 1,
            parent: data,
            name: units("Old"),
            folder: true,
            kib: 0,
            hidden: false,
            content: Vec::new(),
        },
        now + 20,
    );
    assert!(
        fake.disk.hold_busy(1, &old, u64::MAX, true).is_some(),
        "D:\\Data\\Old is not held failing"
    );
    rests(&mut index, &mut fake)
}

/// A volume restored under the same journal id, as many records written as were rolled back,
/// then a truncation, all between two reads: the follower takes it as a gap and crawls the unit,
/// so a folder renamed in between answers at its new name only (design 5.1; V5 seeds 88 and
/// 480).
#[test]
fn a_roll_back_and_a_truncation_between_reads_are_crawled() {
    let generator = Generator::new(0);
    let model = world_for(&generator);
    let mut fake = Fake::new(0);
    fake_of(&model, &mut fake.disk);
    let now = generator.now();
    fake.clock.millis = u64::from(now) * 1000;
    let settings = Rc::new(RefCell::new(model.scope.clone()));
    let mut index = Real::open(&mut fake, 1, settings, Bounds::FULL, &()).expect("opens");
    let rest = |index: &mut Real, fake: &mut Fake, after: &str| {
        for _ in 0..400 {
            let woke = index.wake(fake);
            let news = fake.disk.units.iter().any(|unit| fake.has_news(unit.id));
            if woke != Woke::Worked && !news {
                return;
            }
        }
        panic!("the index never came to rest after {after}");
    };
    let units = |text: &str| -> Vec<u16> { text.encode_utf16().collect() };
    rest(&mut index, &mut fake, "the open");
    let rename = |fake: &mut Fake, from: &str, to: &str| {
        fake.disk.apply(
            &FsOp::Rename {
                unit: 1,
                from: vec![units(from)],
                parent: Vec::new(),
                name: units(to),
            },
            now + 10,
        );
    };
    // Four records the follower reads, so there is something to roll back.
    rename(&mut fake, "Data", "DataA");
    rename(&mut fake, "DataA", "Data");
    rest(&mut index, &mut fake, "the first renames");
    // Two folder renames write two records each: the roll back frees exactly their USNs, and the
    // truncation then leaves the follower's cursor at the first record kept.
    let caught = fake.disk.unit(1).map(|unit| unit.journal.next).expect("unit 1");
    if let Some(unit) = fake.disk.unit_mut(1) {
        unit.journal.roll_back(4);
    }
    rename(&mut fake, "Data", "Data2");
    rename(&mut fake, "Data2", "Data3");
    if let Some(unit) = fake.disk.unit_mut(1) {
        unit.journal.truncate();
        assert_eq!(
            (unit.journal.first, unit.journal.next),
            (caught, caught),
            "the renames did not refill exactly the USNs the roll back freed"
        );
    }
    rest(&mut index, &mut fake, "the renames");
    let paths: Vec<String> = index
        .search()
        .rows(&fake.store)
        .expect("published")
        .into_iter()
        .map(|row| row.path)
        .collect();
    let old: Vec<&String> = paths.iter().filter(|path| path.starts_with("D:\\Data\\")).collect();
    assert!(old.is_empty(), "the old name still answers: {old:?}");
    assert!(
        paths.iter().any(|path| path.starts_with("D:\\Data3\\")),
        "the new name does not answer"
    );
}

/// A folder the scope excludes is in no content of the index's tree, so a rewrite leaves its
/// records out and the index no longer knows it. A follower never lists an excluded folder, nor
/// one placed nowhere that no content lists (design 4.2, 5.1), so the follower never lists it, a
/// wide excluded folder is not appended at every wake and left out at every rewrite, and the
/// index comes to rest (seed 0 of `index_equals_model_real`, step 56).
#[test]
fn an_excluded_folder_the_index_forgot_is_not_listed_again() {
    let generator = Generator::new(0);
    let model = world_for(&generator);
    let mut fake = Fake::new(0);
    fake_of(&model, &mut fake.disk);
    let now = generator.now();
    fake.clock.millis = u64::from(now) * 1000;
    let settings = Rc::new(RefCell::new(model.scope.clone()));
    let mut index =
        Real::open(&mut fake, 1, settings.clone(), Bounds::TINY, &()).expect("opens");
    let rest = |index: &mut Real, fake: &mut Fake, after: &str| {
        for _ in 0..400 {
            let woke = index.wake(fake);
            let news = fake.disk.units.iter().any(|unit| fake.has_news(unit.id));
            if woke != Woke::Worked && !news {
                return;
            }
        }
        panic!("the index never came to rest after {after}");
    };
    let units = |text: &str| -> Vec<u16> { text.encode_utf16().collect() };
    rest(&mut index, &mut fake, "the open");
    settings.borrow_mut().excluded.push("D:\\Wide".to_string());
    index.settings_changed(&mut fake);
    rest(&mut index, &mut fake, "the exclusion");
    fake.calls = Some(Vec::new());
    // Made inside the exclusion, its listing past the rewrite floor (4 KB).
    fake.disk.apply(
        &FsOp::Create {
            unit: 1,
            parent: Vec::new(),
            name: units("Wide"),
            folder: true,
            kib: 0,
            hidden: false,
            content: Vec::new(),
        },
        now + 10,
    );
    for at in 0..512 {
        fake.disk.apply(
            &FsOp::Create {
                unit: 1,
                parent: vec![units("Wide")],
                name: units(&format!("w{at:06}.dat")),
                folder: false,
                kib: 1,
                hidden: false,
                content: Vec::new(),
            },
            now + 10,
        );
    }
    rest(&mut index, &mut fake, "the excluded folder was made");
    let wide = fake
        .disk
        .node(1, &[units("Wide")])
        .map(|node| node.key)
        .expect("D:\\Wide was made");
    // A record in a folder the index never placed lists it once to learn where it is (3.4's
    // row 5); that listing places it below the exclusion, and no record there lists it again.
    let wide_listings = listed_keys(&fake).iter().filter(|key| **key == wide).count();
    assert!(
        wide_listings <= 1,
        "the follower listed the excluded folder D:\\Wide {wide_listings} times"
    );
    let inside: Vec<Row> = index
        .search()
        .rows(&fake.store)
        .expect("published")
        .into_iter()
        .filter(|row| row.path.starts_with("D:\\Wide"))
        .collect();
    assert!(inside.is_empty(), "the excluded folder answers: {inside:?}");
}

/// A folder that will not list is retried by itself at the wakes that happen anyway, as a
/// follower retries it: once it lists, its own listing and what lies below it, nothing else. A
/// whole unit listed again at every retry hands every folder at a new stamp, and a listing the
/// index leaves out each time is appended at every wake (seeds 2 and 16 of
/// `index_equals_model_real`).
#[test]
fn a_failing_folder_s_retry_lists_that_folder_alone() {
    let generator = Generator::new(0);
    let model = world_for(&generator);
    let mut fake = Fake::new(0);
    fake_of(&model, &mut fake.disk);
    let now = generator.now();
    fake.clock.millis = u64::from(now) * 1000;
    let settings = Rc::new(RefCell::new(model.scope.clone()));
    let mut index = Real::open(&mut fake, 1, settings, Bounds::FULL, &()).expect("opens");
    let rest = |index: &mut Real, fake: &mut Fake, after: &str| {
        for _ in 0..400 {
            let woke = index.wake(fake);
            let news = fake.disk.units.iter().any(|unit| fake.has_news(unit.id));
            if woke != Woke::Worked && !news {
                return;
            }
        }
        panic!("the index never came to rest after {after}");
    };
    let units = |text: &str| -> Vec<u16> { text.encode_utf16().collect() };
    rest(&mut index, &mut fake, "the open");
    let until = fake.disk.step + 1;
    let data = fake
        .disk
        .hold_busy(1, &[units("Data")], until, true)
        .expect("D:\\Data is not held failing");
    fake.disk.apply(
        &FsOp::Write {
            unit: 1,
            path: vec![units("Data"), units("records.csv")],
            kib: 77,
        },
        now + 10,
    );
    rest(&mut index, &mut fake, "the write");
    assert!(
        index
            .engine
            .pending(1)
            .is_some_and(|pending| pending.get(data as u64).is_some()),
        "D:\\Data did not fail to list"
    );
    // Freed: the summon's wake retries it, and lists what lies below it, nothing else.
    fake.calls = Some(Vec::new());
    fake.disk.step = until;
    index.summon(&mut fake);
    rest(&mut index, &mut fake, "the retry");
    let listed = listed_keys(&fake);
    assert!(
        listed.contains(&data),
        "the retry did not list D:\\Data: {listed:?}"
    );
    let elsewhere: Vec<Vec<Vec<u16>>> = listed
        .iter()
        .filter_map(|key| fake.path_of_key(1, *key))
        .filter(|path| path.first() != Some(&units("Data")))
        .collect();
    assert!(
        elsewhere.is_empty(),
        "the retry that listed D:\\Data listed folders outside it: {elsewhere:?}"
    );
}

/// A name with an unpaired surrogate is no name the follower keeps, as neither the model's walk
/// nor the publish's walk spells one: a folder so named, a file inside it and a file so named
/// beside it leave nothing in the store that the design's liveness answers and the walk hides
/// (C5c1's discovery pass, 55 of 100 seeds).
#[test]
fn a_name_no_walk_spells_is_not_stored() {
    let generator = Generator::new(0);
    let model = world_for(&generator);
    let mut fake = Fake::new(0);
    fake_of(&model, &mut fake.disk);
    let now = generator.now();
    fake.clock.millis = u64::from(now) * 1000;
    let settings = Rc::new(RefCell::new(model.scope.clone()));
    let mut index = Real::open(&mut fake, 1, settings, Bounds::FULL, &()).expect("opens");
    let rest = |index: &mut Real, fake: &mut Fake, after: &str| {
        for _ in 0..400 {
            let woke = index.wake(fake);
            let news = fake.disk.units.iter().any(|unit| fake.has_news(unit.id));
            if woke != Woke::Worked && !news {
                return;
            }
        }
        panic!("the index never came to rest after {after}");
    };
    let units = |text: &str| -> Vec<u16> { text.encode_utf16().collect() };
    rest(&mut index, &mut fake, "the open");
    let odd: Vec<u16> = units("ha").into_iter().chain([0xD922]).chain(units("lf")).collect();
    let made = [
        (Vec::new(), odd.clone(), true),
        (vec![odd.clone()], units("inside.txt"), false),
        (Vec::new(), [odd.clone(), units(".txt")].concat(), false),
    ];
    for (parent, name, folder) in made {
        fake.disk.apply(
            &FsOp::Create {
                unit: 1,
                parent: [vec![units("Data")], parent].concat(),
                name,
                folder,
                kib: if folder { 0 } else { 1 },
                hidden: false,
                content: Vec::new(),
            },
            now + 10,
        );
    }
    rest(&mut index, &mut fake, "the made names");
    assert_eq!(
        index.store_check(&fake.store),
        Ok(()),
        "a name no walk spells was stored"
    );
}

/// The real index's seeds draw the person's switches (D332) and the toy's do not: the toy keeps
/// its own nodes out of the model's walk only by hiding them (C5b3.9 finding 3). The wrappers
/// draw as the index they wrap.
#[test]
fn only_the_real_index_s_seeds_draw_the_switches() {
    for wide in [None, Some(512)] {
        assert!(
            generator_of::<Real>(0, wide).skips && generator_of::<Bounded<Real>>(0, wide).skips,
            "the real index's seeds do not draw the switches"
        );
        assert!(
            !generator_of::<Toy>(0, wide).skips && !generator_of::<Opaque<Toy>>(0, wide).skips,
            "the toy's seeds draw the switches"
        );
    }
}

/// D318 between quiet rests: the own row of a folder an exclusion covered may show the time its
/// parent's last listing read, an earlier version of that folder, until it lists; a folder no
/// exclusion covered may not, nor may a time the folder never had (C5c1.9 class C, seed 21:
/// `MobileSync` answered at its first time the moment its exclusion went).
#[test]
fn an_exclusion_s_own_row_may_show_its_stored_time() {
    let generator = Generator::new(0);
    let mut model = world_for(&generator);
    let mut versions = Versions::default();
    let take = |versions: &mut Versions, model: &Model| {
        for unit in &model.units {
            versions.take(&unit.root, unit.id, &unit.mount, &|_, _| true, &|_, _| true);
        }
    };
    take(&mut versions, &model);
    let sync = "C:\\Users\\me\\Apple\\MobileSync";
    let (unit, path) = model
        .locate(std::path::Path::new(sync))
        .expect("the excluded folder");
    let old = model.node(unit, &path).expect("MobileSync").time;
    let made = Action::Create {
        unit,
        parent: path.clone(),
        name: Name::new("made.txt"),
        kind: Kind::File,
        kib: 1,
        hidden: false,
        content: Vec::new(),
    };
    model.apply(&made, old + 100).expect("a file made in it");
    take(&mut versions, &model);
    let stored = Row {
        unit,
        path: sync.to_string(),
        is_dir: true,
        kib: 0,
        time: old,
        demoted: false,
    };
    let shut: HashSet<(UnitId, String)> = HashSet::from([(unit, folded(sync))]);
    assert!(
        shows_its_stored_time(&shut, &versions, &model, &stored),
        "an exclusion's own row at its stored time did not pass"
    );
    assert!(
        !shows_its_stored_time(&HashSet::new(), &versions, &model, &stored),
        "a folder no exclusion covered passed at an old time"
    );
    let never = Row {
        time: old - 1,
        ..stored
    };
    assert!(
        !shows_its_stored_time(&shut, &versions, &model, &never),
        "a time the folder never had passed"
    );
}

/// A gap loses what a unit's journal recorded, and a record in a folder a global input lies in
/// may be among it: the follower reads the global inputs again at a gap (C5c2.9 class D, seed 0:
/// `.gitconfig` named an excludes file not yet made, the journal was cut, the file was made, and
/// `app\README.md` still answered at the quiet rest).
#[test]
fn a_gap_reads_the_global_inputs_again() {
    let generator = Generator::new(0);
    let model = world_for(&generator);
    let mut fake = Fake::new(0);
    fake_of(&model, &mut fake.disk);
    let now = generator.now();
    fake.clock.millis = u64::from(now) * 1000;
    let settings = Rc::new(RefCell::new(model.scope.clone()));
    let mut index = Real::open(&mut fake, 1, settings, Bounds::FULL, &()).expect("opens");
    let rest = |index: &mut Real, fake: &mut Fake, after: &str| {
        for _ in 0..400 {
            let woke = index.wake(fake);
            let news = fake.disk.units.iter().any(|unit| fake.has_news(unit.id));
            if woke != Woke::Worked && !news {
                return;
            }
        }
        panic!("the index never came to rest after {after}");
    };
    let units = |text: &str| -> Vec<u16> { text.encode_utf16().collect() };
    let answers = |index: &Real, fake: &Fake| {
        index
            .search()
            .rows(&fake.store)
            .expect("published")
            .iter()
            .any(|row| row.path == "C:\\Users\\me\\Projects\\app\\README.md")
    };
    rest(&mut index, &mut fake, "the open");
    assert!(answers(&index, &fake), "README.md did not answer at the start");
    fake.disk.apply(
        &FsOp::Content {
            unit: 0,
            path: vec![units("Users"), units("me"), units(".gitconfig")],
            content: b"[core]\n\texcludesFile = ~/Documents/global-excludes\n".to_vec(),
        },
        now + 10,
    );
    rest(&mut index, &mut fake, "the config named a missing excludes file");
    assert!(
        answers(&index, &fake),
        "README.md left while the excludes file was missing"
    );
    if let Some(unit) = fake.disk.unit_mut(0) {
        unit.journal.truncate();
    }
    fake.disk.apply(
        &FsOp::Create {
            unit: 0,
            parent: vec![units("Users"), units("me"), units("Documents")],
            name: units("global-excludes"),
            folder: false,
            kib: 1,
            hidden: false,
            content: b"*.md\n".to_vec(),
        },
        now + 20,
    );
    rest(&mut index, &mut fake, "the excludes file made past a gap");
    assert!(
        !answers(&index, &fake),
        "README.md answers though the global excludes made past a gap hide it"
    );
}

/// A repository the follower reads at a start (D330) may have had its exclude changed before the
/// stop, the change's record not yet read: its first record lists it deep whatever its exclude
/// reads (C5c2.9 class D, seed 3: `info\exclude` rewritten, the process killed, and
/// `app\src\secret.key` never answered again).
#[test]
fn a_repository_read_at_a_start_lists_deep_at_its_first_record() {
    let generator = Generator::new(0);
    let model = world_for(&generator);
    let mut fake = Fake::new(0);
    fake_of(&model, &mut fake.disk);
    let now = generator.now();
    fake.clock.millis = u64::from(now) * 1000;
    let settings = Rc::new(RefCell::new(model.scope.clone()));
    let mut index = Real::open(&mut fake, 1, settings.clone(), Bounds::FULL, &()).expect("opens");
    let rest = |index: &mut Real, fake: &mut Fake, after: &str| {
        for _ in 0..400 {
            let woke = index.wake(fake);
            let news = fake.disk.units.iter().any(|unit| fake.has_news(unit.id));
            if woke != Woke::Worked && !news {
                return;
            }
        }
        panic!("the index never came to rest after {after}");
    };
    let units = |text: &str| -> Vec<u16> { text.encode_utf16().collect() };
    let answers = |index: &Real, fake: &Fake| {
        index
            .search()
            .rows(&fake.store)
            .expect("published")
            .iter()
            .any(|row| row.path == "C:\\Users\\me\\Projects\\app\\src\\secret.key")
    };
    rest(&mut index, &mut fake, "the open");
    assert!(
        !answers(&index, &fake),
        "secret.key answered though the repository's exclude hides it"
    );
    fake.disk.apply(
        &FsOp::Content {
            unit: 0,
            path: vec![
                units("Users"),
                units("me"),
                units("Projects"),
                units("app"),
                units(".git"),
                units("info"),
                units("exclude"),
            ],
            content: b"*.tmp\n".to_vec(),
        },
        now + 10,
    );
    // Killed before any wake read the change's record.
    drop(index);
    fake.store.stop(StopKind::Kill);
    fake.store.reopen();
    fake.process_ended();
    let mut index = Real::open(&mut fake, 1, settings, Bounds::FULL, &()).expect("opens again");
    rest(&mut index, &mut fake, "the start after the stop");
    assert!(
        answers(&index, &fake),
        "secret.key stays hidden though the exclude changed before the stop"
    );
}

/// The repository-follow cases' run: opens on `settings`, rests, stops and opens again, then
/// writes `app`'s exclude through `git` (its `.git` as spelled on disk) and rests. Answers
/// whether `app\src\secret.key`, hidden by the world's exclude, answered at the first rest and
/// at the last.
fn exclude_changed_after_a_start(fake: &mut Fake, settings: Scope, now: u32, git: &str) -> (bool, bool) {
    let settings = Rc::new(RefCell::new(settings));
    let rest = |index: &mut Real, fake: &mut Fake, after: &str| {
        for _ in 0..400 {
            let woke = index.wake(fake);
            let news = fake.disk.units.iter().any(|unit| fake.has_news(unit.id));
            if woke != Woke::Worked && !news {
                return;
            }
        }
        panic!("the index never came to rest after {after}");
    };
    let answers = |index: &Real, fake: &Fake| {
        index
            .search()
            .rows(&fake.store)
            .expect("published")
            .iter()
            .any(|row| row.path == "C:\\Users\\me\\Projects\\app\\src\\secret.key")
    };
    let mut index = Real::open(fake, 1, settings.clone(), Bounds::FULL, &()).expect("opens");
    rest(&mut index, fake, "the open");
    let first = answers(&index, fake);
    drop(index);
    fake.store.stop(StopKind::Kill);
    fake.store.reopen();
    fake.process_ended();
    let mut index = Real::open(fake, 1, settings, Bounds::FULL, &()).expect("opens again");
    rest(&mut index, fake, "the start after the stop");
    let path: Vec<Vec<u16>> = ["Users", "me", "Projects", "app", git, "info", "exclude"]
        .iter()
        .map(|name| name.encode_utf16().collect())
        .collect();
    fake.disk.apply(
        &FsOp::Content {
            unit: 0,
            path,
            content: b"*.tmp\n".to_vec(),
        },
        now + 10,
    );
    rest(&mut index, fake, "the exclude changed after the start");
    (first, answers(&index, fake))
}

/// A repository whose `.git` the filters drop, kept as a `Chain` for a named root below it, is
/// one the index holds: a start follows its exclude like any other's (D330, D338; seed 89:
/// `app\.git` kept for a root below it with hidden entries skipped, a stop, then `app`'s exclude
/// changed and never heard).
#[test]
fn a_repository_kept_as_a_chain_is_followed_from_a_start() {
    let generator = Generator::new(0);
    let model = world_for(&generator);
    let mut fake = Fake::new(0);
    fake_of(&model, &mut fake.disk);
    let now = generator.now();
    fake.clock.millis = u64::from(now) * 1000;
    let mut scope = model.scope.clone();
    scope.skips.hidden = true;
    scope
        .roots
        .push("C:\\Users\\me\\Projects\\app\\.git\\worktrees\\wt".to_string());
    let (first, last) = exclude_changed_after_a_start(&mut fake, scope, now, ".git");
    assert!(
        !first,
        "secret.key answered though the repository's exclude hides it"
    );
    assert!(
        last,
        "secret.key stays hidden though app's exclude changed after the start, its .git a Chain"
    );
}

/// A repository whose `.git` is spelled in another case, in a folder that compares names
/// folded, is one the index holds (seed 39: `app\.GIT`, its exclude changed around a stop).
#[test]
fn a_repository_spelled_in_another_case_is_followed_from_a_start() {
    let generator = Generator::new(0);
    let model = world_for(&generator);
    let mut fake = Fake::new(0);
    fake_of(&model, &mut fake.disk);
    let now = generator.now();
    fake.clock.millis = u64::from(now) * 1000;
    let app: Vec<Vec<u16>> = ["Users", "me", "Projects", "app"]
        .iter()
        .map(|name| name.encode_utf16().collect())
        .collect();
    let mut from = app.clone();
    from.push(".git".encode_utf16().collect());
    fake.disk.apply(
        &FsOp::Rename {
            unit: 0,
            from,
            parent: app,
            name: ".GIT".encode_utf16().collect(),
        },
        now,
    );
    let (first, last) = exclude_changed_after_a_start(&mut fake, model.scope.clone(), now, ".GIT");
    assert!(
        !first,
        "secret.key answered though the repository's exclude hides it"
    );
    assert!(
        last,
        "secret.key stays hidden though app's exclude changed after the start, its .git spelled .GIT"
    );
}

/// Global inputs changed before a stop whose record no batch acted on: the open reads them as
/// they are now, and each unit's `SCOPE` keeps the global excludes' fingerprint it was crawled
/// whole under, so the unit is crawled whole (D334; C5c3.9 class D, seeds 55 and 79).
#[test]
fn global_inputs_changed_before_a_stop_crawl_at_the_start() {
    let generator = Generator::new(0);
    let model = world_for(&generator);
    let mut fake = Fake::new(0);
    fake_of(&model, &mut fake.disk);
    let now = generator.now();
    fake.clock.millis = u64::from(now) * 1000;
    let settings = Rc::new(RefCell::new(model.scope.clone()));
    let mut index = Real::open(&mut fake, 1, settings.clone(), Bounds::FULL, &()).expect("opens");
    let rest = |index: &mut Real, fake: &mut Fake, after: &str| {
        for _ in 0..400 {
            let woke = index.wake(fake);
            let news = fake.disk.units.iter().any(|unit| fake.has_news(unit.id));
            if woke != Woke::Worked && !news {
                return;
            }
        }
        panic!("the index never came to rest after {after}");
    };
    let units = |text: &str| -> Vec<u16> { text.encode_utf16().collect() };
    let answers = |index: &Real, fake: &Fake| {
        index
            .search()
            .rows(&fake.store)
            .expect("published")
            .iter()
            .any(|row| row.path == "C:\\Users\\me\\Projects\\app\\README.md")
    };
    rest(&mut index, &mut fake, "the open");
    assert!(answers(&index, &fake), "README.md did not answer at the start");
    fake.disk.apply(
        &FsOp::Content {
            unit: 0,
            path: vec![
                units("Users"),
                units("me"),
                units(".config"),
                units("git"),
                units("ignore"),
            ],
            content: b"*.log\n*.md\n".to_vec(),
        },
        now + 10,
    );
    // Killed before any wake read the change's record.
    drop(index);
    fake.store.stop(StopKind::Kill);
    fake.store.reopen();
    fake.process_ended();
    let mut index = Real::open(&mut fake, 1, settings, Bounds::FULL, &()).expect("opens again");
    rest(&mut index, &mut fake, "the start after the stop");
    assert!(
        !answers(&index, &fake),
        "README.md answers though the global excludes changed before the stop hide it"
    );
}

/// A global input's change is read before the wake's batch is built, so the batch that carries
/// the cursor past its record keeps the crawl flag the change starts (D334).
#[test]
fn the_batch_past_a_global_input_s_record_keeps_the_crawl_flag() {
    let generator = Generator::new(0);
    let model = world_for(&generator);
    let mut fake = Fake::new(0);
    fake_of(&model, &mut fake.disk);
    let now = generator.now();
    fake.clock.millis = u64::from(now) * 1000;
    let settings = Rc::new(RefCell::new(model.scope.clone()));
    // Small chunk bound so the compare crawl started by `reglobal` in Phase 2 of `wake_inner`
    // spans more than one chunk and keeps `COMMIT_CRAWL` on disk across the first wake's `COMMIT`
    // (D334, V5 seed 868).
    let bounds = Bounds {
        chunk: 2,
        ..Bounds::FULL
    };
    let mut index = Real::open(&mut fake, 1, settings, bounds, &()).expect("opens");
    for _ in 0..400 {
        let woke = index.wake(&mut fake);
        let news = fake.disk.units.iter().any(|unit| fake.has_news(unit.id));
        if woke != Woke::Worked && !news {
            break;
        }
    }
    let crawling = |index: &Real| {
        index
            .engine
            .index
            .kept(0)
            .is_some_and(|kept| kept.flags & flashrail_index::engine::records::COMMIT_CRAWL != 0)
    };
    assert!(!crawling(&index), "C: is still crawled at the start's rest");
    let units = |text: &str| -> Vec<u16> { text.encode_utf16().collect() };
    fake.disk.apply(
        &FsOp::Content {
            unit: 0,
            path: vec![
                units("Users"),
                units("me"),
                units(".config"),
                units("git"),
                units("ignore"),
            ],
            content: b"*.log\n*.md\n".to_vec(),
        },
        now + 10,
    );
    // The one wake that reads the change's record.
    index.wake(&mut fake);
    assert!(
        crawling(&index),
        "the COMMIT past the global excludes' record keeps no crawl flag"
    );
}

/// A probe that answers busy keeps the folder a rule input lies in as it was learned: its later
/// edits are still heard (D334; C5c3.9 class D, seed 52: `app\.git\info` held busy when the
/// repository was read again, and `app`'s exclude stopped being followed).
#[test]
fn a_busy_probe_keeps_a_learned_watch() {
    let generator = Generator::new(0);
    let model = world_for(&generator);
    let mut fake = Fake::new(0);
    fake_of(&model, &mut fake.disk);
    let now = generator.now();
    fake.clock.millis = u64::from(now) * 1000;
    let settings = Rc::new(RefCell::new(model.scope.clone()));
    let mut index = Real::open(&mut fake, 1, settings, Bounds::FULL, &()).expect("opens");
    let rest = |index: &mut Real, fake: &mut Fake, after: &str| {
        for _ in 0..400 {
            let woke = index.wake(fake);
            let news = fake.disk.units.iter().any(|unit| fake.has_news(unit.id));
            if woke != Woke::Worked && !news {
                return;
            }
        }
        panic!("the index never came to rest after {after}");
    };
    let units = |text: &str| -> Vec<u16> { text.encode_utf16().collect() };
    let info = vec![
        units("Users"),
        units("me"),
        units("Projects"),
        units("app"),
        units(".git"),
        units("info"),
    ];
    let exclude = [info.clone(), vec![units("exclude")]].concat();
    let answers = |index: &Real, fake: &Fake| {
        index
            .search()
            .rows(&fake.store)
            .expect("published")
            .iter()
            .any(|row| row.path == "C:\\Users\\me\\Projects\\app\\src\\main.rs")
    };
    rest(&mut index, &mut fake, "the open");
    assert!(answers(&index, &fake), "main.rs did not answer at the start");
    assert!(
        fake.disk.hold_busy(0, &info, u64::MAX, false).is_some(),
        "app\\.git\\info is not held busy"
    );
    fake.disk.apply(
        &FsOp::Content {
            unit: 0,
            path: exclude.clone(),
            content: b"secret*\n*.bak\n".to_vec(),
        },
        now + 10,
    );
    rest(&mut index, &mut fake, "the exclude edited while its folder is busy");
    if let Some(unit) = fake.disk.unit_mut(0) {
        unit.busy.clear();
    }
    fake.disk.apply(
        &FsOp::Content {
            unit: 0,
            path: exclude,
            content: b"secret*\nmain.rs\n".to_vec(),
        },
        now + 20,
    );
    rest(&mut index, &mut fake, "the exclude edited again");
    assert!(
        !answers(&index, &fake),
        "main.rs answers though the exclude edited after a busy probe hides it"
    );
}

/// A folder a rule input lies in whose probe answered busy with nothing learned before is
/// probed again at each wake that happens anyway, and followed once it opens (D334; C5c3.9
/// class D, seed 96: `app\.git\info` busy at a start's read of the repository).
#[test]
fn a_watch_never_learned_is_probed_again() {
    let generator = Generator::new(0);
    let model = world_for(&generator);
    let mut fake = Fake::new(0);
    fake_of(&model, &mut fake.disk);
    let now = generator.now();
    fake.clock.millis = u64::from(now) * 1000;
    let settings = Rc::new(RefCell::new(model.scope.clone()));
    let mut index = Real::open(&mut fake, 1, settings.clone(), Bounds::FULL, &()).expect("opens");
    let rest = |index: &mut Real, fake: &mut Fake, after: &str| {
        for _ in 0..400 {
            let woke = index.wake(fake);
            let news = fake.disk.units.iter().any(|unit| fake.has_news(unit.id));
            if woke != Woke::Worked && !news {
                return;
            }
        }
        panic!("the index never came to rest after {after}");
    };
    let units = |text: &str| -> Vec<u16> { text.encode_utf16().collect() };
    let info = vec![
        units("Users"),
        units("me"),
        units("Projects"),
        units("app"),
        units(".git"),
        units("info"),
    ];
    let answers = |index: &Real, fake: &Fake| {
        index
            .search()
            .rows(&fake.store)
            .expect("published")
            .iter()
            .any(|row| row.path == "C:\\Users\\me\\Projects\\app\\src\\main.rs")
    };
    rest(&mut index, &mut fake, "the open");
    assert!(answers(&index, &fake), "main.rs did not answer at the start");
    drop(index);
    fake.store.stop(StopKind::Kill);
    fake.store.reopen();
    fake.process_ended();
    assert!(
        fake.disk.hold_busy(0, &info, u64::MAX, false).is_some(),
        "app\\.git\\info is not held busy"
    );
    let mut index = Real::open(&mut fake, 1, settings, Bounds::FULL, &()).expect("opens again");
    rest(&mut index, &mut fake, "the start with the folder busy");
    // Edited while no watch hears it.
    fake.disk.apply(
        &FsOp::Content {
            unit: 0,
            path: [info, vec![units("exclude")]].concat(),
            content: b"secret*\nmain.rs\n".to_vec(),
        },
        now + 20,
    );
    rest(&mut index, &mut fake, "the exclude edited while its folder is busy");
    if let Some(unit) = fake.disk.unit_mut(0) {
        unit.busy.clear();
    }
    // The wake that happens anyway (a summon) once the folder frees.
    index.summon(&mut fake);
    rest(&mut index, &mut fake, "the summon");
    assert!(
        !answers(&index, &fake),
        "main.rs answers though the exclude edited while its folder was busy hides it"
    );
}

/// A watch record of a folder's own change that names the folder by its 8.3 alias lists the
/// folder itself: its parent's listing does not show a refusal (seed 280: `E:\Rs-.d OA24`
/// refused, its record named `RS-~1.DOA`, and its files kept answering).
#[test]
fn a_watch_record_by_an_alias_lists_the_folder_itself() {
    let generator = Generator::new(0);
    let model = world_for(&generator);
    let mut fake = Fake::new(0);
    fake_of(&model, &mut fake.disk);
    let now = generator.now();
    fake.clock.millis = u64::from(now) * 1000;
    let settings = Rc::new(RefCell::new(model.scope.clone()));
    let mut index = Real::open(&mut fake, 1, settings, Bounds::FULL, &()).expect("opens");
    let rest = |index: &mut Real, fake: &mut Fake, after: &str| {
        for _ in 0..400 {
            let woke = index.wake(fake);
            let news = fake.disk.units.iter().any(|unit| fake.has_news(unit.id));
            if woke != Woke::Worked && !news {
                return;
            }
        }
        panic!("the index never came to rest after {after}");
    };
    let units = |text: &str| -> Vec<u16> { text.encode_utf16().collect() };
    let folder = vec![units("Stick"), units("Long Folder Name")];
    let answers = |index: &Real, fake: &Fake| {
        index
            .search()
            .rows(&fake.store)
            .expect("published")
            .iter()
            .any(|row| row.path == "E:\\Stick\\Long Folder Name\\a b c.txt")
    };
    rest(&mut index, &mut fake, "the open");
    assert!(answers(&index, &fake), "a b c.txt did not answer at the start");
    let alias = fake
        .disk
        .node(2, &folder)
        .and_then(|node| node.short.clone())
        .expect("Long Folder Name has an alias");
    // The refusal, and the watch's record of it by the alias alone.
    fake.disk.apply(
        &FsOp::Refused {
            unit: 2,
            path: folder.clone(),
            on: true,
            record: false,
        },
        now + 10,
    );
    let by_alias = vec![units("Stick"), alias];
    fake.disk.unit_mut(2).expect("E:").watch.push(
        by_alias,
        flashrail_index::platform::fake::watch::WatchAction::Modified,
        true,
    );
    rest(&mut index, &mut fake, "the refusal");
    assert!(
        !answers(&index, &fake),
        "a file of a folder refused answers after a watch record named it by its alias"
    );
}

/// A write below a folder that the same records turn from a link into a folder asks the folders
/// of the file's other names: the content that judged the write's record still held the link
/// (seed 27's class, its records read in one batch).
#[test]
fn a_write_below_a_link_the_same_records_undo_reaches_the_other_names() {
    let generator = Generator::new(0);
    let model = world_for(&generator);
    let mut fake = Fake::new(0);
    fake_of(&model, &mut fake.disk);
    let now = generator.now();
    fake.clock.millis = u64::from(now) * 1000;
    let settings = Rc::new(RefCell::new(model.scope.clone()));
    let mut index = Real::open(&mut fake, 1, settings, Bounds::FULL, &()).expect("opens");
    let rest = |index: &mut Real, fake: &mut Fake, after: &str| {
        for _ in 0..400 {
            let woke = index.wake(fake);
            let news = fake.disk.units.iter().any(|unit| fake.has_news(unit.id));
            if woke != Woke::Worked && !news {
                return;
            }
        }
        panic!("the index never came to rest after {after}");
    };
    let units = |text: &str| -> Vec<u16> { text.encode_utf16().collect() };
    let old = vec![units("Data"), units("Old")];
    let sub = [old.clone(), vec![units("Sub")]].concat();
    let kib_of = |index: &Real, fake: &Fake, path: &str| {
        index
            .search()
            .rows(&fake.store)
            .expect("published")
            .iter()
            .find(|row| row.path == path)
            .map(|row| row.kib)
    };
    rest(&mut index, &mut fake, "the open");
    // `a.txt` in `Old`, with a second name in `Media`; `b.txt` in `Old\Sub`, with a second name
    // in `Other`, so that no one listing reaches both.
    for (parent, name) in [(old.clone(), "Sub"), (Vec::new(), "Other")] {
        fake.disk.apply(
            &FsOp::Create {
                unit: 1,
                parent,
                name: units(name),
                folder: true,
                kib: 0,
                hidden: false,
                content: Vec::new(),
            },
            now + 10,
        );
    }
    fake.disk.apply(
        &FsOp::Create {
            unit: 1,
            parent: sub.clone(),
            name: units("b.txt"),
            folder: false,
            kib: 2,
            hidden: false,
            content: Vec::new(),
        },
        now + 10,
    );
    for (from, name, to) in [(&old, "a", "Media"), (&sub, "b", "Other")] {
        fake.disk.apply(
            &FsOp::Link {
                unit: 1,
                from: [from.clone(), vec![units(&format!("{name}.txt"))]].concat(),
                parent: vec![units(to)],
                name: units(&format!("{name}-link.txt")),
            },
            now + 10,
        );
    }
    rest(&mut index, &mut fake, "the second names");
    fake.disk.apply(
        &FsOp::Reparse {
            unit: 1,
            path: old.clone(),
            on: true,
        },
        now + 15,
    );
    rest(&mut index, &mut fake, "the reparse point");
    assert_eq!(
        (
            kib_of(&index, &fake, "D:\\Media\\a-link.txt"),
            kib_of(&index, &fake, "D:\\Other\\b-link.txt")
        ),
        (Some(1), Some(2)),
        "the second names do not answer as written"
    );
    // One batch of records: the reparse point removed, then a write through each name below it.
    fake.disk.apply(
        &FsOp::Reparse {
            unit: 1,
            path: old.clone(),
            on: false,
        },
        now + 20,
    );
    let written = [
        ([old, vec![units("a.txt")]].concat(), 77),
        ([sub, vec![units("b.txt")]].concat(), 88),
    ];
    for (path, kib) in written {
        fake.disk.apply(&FsOp::Write { unit: 1, path, kib }, now + 20);
    }
    rest(&mut index, &mut fake, "the writes");
    assert_eq!(
        kib_of(&index, &fake, "D:\\Media\\a-link.txt"),
        Some(77),
        "a file's other name keeps its old size after a write in a link the same records undid"
    );
    assert_eq!(
        kib_of(&index, &fake, "D:\\Other\\b-link.txt"),
        Some(88),
        "a file's other name keeps its old size after a write below a link the same records undid"
    );
}

/// A write below a folder held as a link, whose holder waits for the listing an earlier record
/// asked, asks the folders of the file's other names: that listing judges the link again (seed
/// 27: `D:\Octo_175\k0K177.rs` lost its reparse point, `Octo_175` waited for its listing, and the
/// record of a write to `acS310.log` in it came alone).
#[test]
fn a_write_below_a_link_undone_while_its_holder_waits_reaches_the_other_names() {
    let generator = Generator::new(0);
    let model = world_for(&generator);
    let mut fake = Fake::new(0);
    fake_of(&model, &mut fake.disk);
    let now = generator.now();
    fake.clock.millis = u64::from(now) * 1000;
    let settings = Rc::new(RefCell::new(model.scope.clone()));
    let mut index = Real::open(&mut fake, 1, settings, Bounds::FULL, &()).expect("opens");
    let rest = |index: &mut Real, fake: &mut Fake, after: &str| {
        for _ in 0..400 {
            let woke = index.wake(fake);
            let news = fake.disk.units.iter().any(|unit| fake.has_news(unit.id));
            if woke != Woke::Worked && !news {
                return;
            }
        }
        panic!("the index never came to rest after {after}");
    };
    let units = |text: &str| -> Vec<u16> { text.encode_utf16().collect() };
    let data = vec![units("Data")];
    let old = vec![units("Data"), units("Old")];
    let kib = |index: &Real, fake: &Fake| {
        index
            .search()
            .rows(&fake.store)
            .expect("published")
            .iter()
            .find(|row| row.path == "D:\\Media\\a-link.txt")
            .map(|row| row.kib)
    };
    rest(&mut index, &mut fake, "the open");
    fake.disk.apply(
        &FsOp::Link {
            unit: 1,
            from: [old.clone(), vec![units("a.txt")]].concat(),
            parent: vec![units("Media")],
            name: units("a-link.txt"),
        },
        now + 10,
    );
    fake.disk.apply(
        &FsOp::Reparse {
            unit: 1,
            path: old.clone(),
            on: true,
        },
        now + 15,
    );
    rest(&mut index, &mut fake, "the reparse point");
    assert_eq!(kib(&index, &fake), Some(1), "the second name does not answer as written");
    // The reparse point removed while `Data` answers busy: its listing waits.
    assert!(
        fake.disk.hold_busy(1, &data, u64::MAX, false).is_some(),
        "D:\\Data is not held busy"
    );
    fake.disk.apply(
        &FsOp::Reparse {
            unit: 1,
            path: old.clone(),
            on: false,
        },
        now + 20,
    );
    rest(&mut index, &mut fake, "the reparse point removed");
    fake.disk.apply(
        &FsOp::Write {
            unit: 1,
            path: [old, vec![units("a.txt")]].concat(),
            kib: 77,
        },
        now + 25,
    );
    rest(&mut index, &mut fake, "the write");
    if let Some(unit) = fake.disk.unit_mut(1) {
        unit.busy.clear();
    }
    index.summon(&mut fake);
    rest(&mut index, &mut fake, "D:\\Data freed");
    assert_eq!(
        kib(&index, &fake),
        Some(77),
        "a file's other name keeps its old size after a write below a link its waiting holder undid"
    );
}

/// A file written through a name in a folder nothing admits keeps its old size and time under
/// its other names until their folder lists (SECTION-SCOPE 3.6): the link allowance takes such a
/// row, and no longer once its folder has listed (C5c3.9 finding 2, seed 103: a hard link of a
/// file in the excluded `Apple\MobileSync`).
#[test]
fn the_link_allowance_takes_a_write_through_a_dropped_name_until_its_folder_lists() {
    fn rest(
        index: &mut Real,
        fake: &mut Fake,
        wakes: &mut u64,
        listed: &mut HashMap<(UnitId, u128), u64>,
        after: &str,
    ) {
        for _ in 0..400 {
            *wakes += 1;
            let woke = index.wake(fake);
            let committed = woke == Woke::Worked && !fake.store.stopped && !fake.store.full;
            note_listings(&mut fake.calls, *wakes, committed, listed);
            let news = fake.disk.units.iter().any(|unit| fake.has_news(unit.id));
            if woke != Woke::Worked && !news {
                return;
            }
        }
        panic!("the index never came to rest after {after}");
    }
    let generator = Generator::new(0);
    let mut model = world_for(&generator);
    let mut fake = Fake::new(0);
    let keys = fake_of(&model, &mut fake.disk);
    fake.calls = Some(Vec::new());
    let now = generator.now();
    fake.clock.millis = u64::from(now) * 1000;
    let settings = Rc::new(RefCell::new(model.scope.clone()));
    let mut index = Real::open(&mut fake, 1, settings, Bounds::FULL, &()).expect("opens");
    let mut wakes = 0;
    let mut listed: HashMap<(UnitId, u128), u64> = HashMap::new();
    rest(&mut index, &mut fake, &mut wakes, &mut listed, "the open");
    let path = |names: &[&str]| -> Rel { names.iter().map(|name| Name::new(name)).collect() };
    let act = |model: &mut Model, fake: &mut Fake, action: &Action, at: u32| {
        model.apply(action, at).expect("the model takes it");
        fake.disk
            .apply(&fs_op(action, false).expect("a change to the disk"), at);
    };
    // A second name for `Documents\report final.docx` in the excluded `Apple\MobileSync`.
    let link = Action::Link {
        unit: 0,
        from: path(&["Users", "me", "Documents", "report final.docx"]),
        parent: path(&["Users", "me", "Apple", "MobileSync"]),
        name: Name::new("r.docx"),
    };
    act(&mut model, &mut fake, &link, now + 10);
    rest(&mut index, &mut fake, &mut wakes, &mut listed, "the link");
    let write = Action::Write {
        unit: 0,
        path: path(&["Users", "me", "Apple", "MobileSync", "r.docx"]),
        kib: 99,
    };
    let (unit, group, written) = linked_write(&model, &write).expect("a write to a linked file");
    let writes = vec![(unit, group, written, wakes, false)];
    act(&mut model, &mut fake, &write, now + 20);
    rest(&mut index, &mut fake, &mut wakes, &mut listed, "the write");
    let sorted = |mut rows: Vec<Row>| {
        rows.sort();
        rows
    };
    let rows = sorted(index.search().rows(&fake.store).expect("published"));
    let model_rows = sorted(model.entries());
    let report = "C:\\Users\\me\\Documents\\report final.docx";
    let stale = rows
        .iter()
        .find(|row| row.path == report)
        .expect("report final.docx answers")
        .clone();
    assert_eq!(
        stale.kib, 40,
        "report final.docx was not left at its old size, so the case shows nothing"
    );
    let allowed = link_stale(&model, &keys, &listed, &writes, &rows, &model_rows);
    assert!(
        allowed.len() == 1 && allowed[0].1 == stale && allowed[0].0.kib == 99,
        "the allowance does not take the row written through a dropped name: {allowed:?}"
    );
    // The same write through a name the model admits asks its links: nothing is allowed.
    let (unit, group, _, wake, _) = writes[0].clone();
    let through = vec![(unit, group, folded(report), wake, true)];
    assert!(
        link_stale(&model, &keys, &listed, &through, &rows, &model_rows).is_empty(),
        "the allowance takes a write through a name the model admits"
    );
    // The same name not admitted when the write landed had its record dropped then, though the
    // model admits it now (seed 230: a name below a refused folder, let in by a root added after
    // the write): the allowance takes the row.
    let dropped = vec![(unit, group, folded(report), wake, false)];
    assert!(
        !link_stale(&model, &keys, &listed, &dropped, &rows, &model_rows).is_empty(),
        "the allowance does not take a write through a name the model did not admit then"
    );
    // `Documents` lists for a file made there.
    let made = Action::Create {
        unit: 0,
        parent: path(&["Users", "me", "Documents"]),
        name: Name::new("new.txt"),
        kind: Kind::File,
        kib: 1,
        hidden: false,
        content: Vec::new(),
    };
    act(&mut model, &mut fake, &made, now + 30);
    rest(&mut index, &mut fake, &mut wakes, &mut listed, "the file made beside it");
    let fresh = index
        .search()
        .rows(&fake.store)
        .expect("published")
        .into_iter()
        .any(|row| row.path == report && row.kib == 99);
    assert!(fresh, "report final.docx keeps its old size after its folder listed");
    let allowed = link_stale(&model, &keys, &listed, &writes, &rows, &model_rows);
    assert!(
        allowed.is_empty(),
        "the allowance stands after the row's folder listed: {allowed:?}"
    );
}

/// A folder listed during a wake that fails to commit (`Woke::Died` / `DiskFull`) must not advance
/// `listed` in the harness, and its aborted calls must still be drained so they do not leak into a
/// subsequent wake (V5 seed 20).
#[test]
fn uncommitted_wake_listings_do_not_clear_the_link_allowance() {
    fn rest(
        index: &mut Real,
        fake: &mut Fake,
        wakes: &mut u64,
        listed: &mut HashMap<(UnitId, u128), u64>,
        after: &str,
    ) {
        for _ in 0..400 {
            *wakes += 1;
            let woke = index.wake(fake);
            let committed = woke == Woke::Worked && !fake.store.stopped && !fake.store.full;
            note_listings(&mut fake.calls, *wakes, committed, listed);
            let news = fake.disk.units.iter().any(|unit| fake.has_news(unit.id));
            if woke != Woke::Worked && !news {
                return;
            }
        }
        panic!("the index never came to rest after {after}");
    }
    let generator = Generator::new(0);
    let mut model = world_for(&generator);
    let mut fake = Fake::new(0);
    let keys = fake_of(&model, &mut fake.disk);
    fake.calls = Some(Vec::new());
    let now = generator.now();
    fake.clock.millis = u64::from(now) * 1000;
    let settings = Rc::new(RefCell::new(model.scope.clone()));
    let mut index = Real::open(&mut fake, 1, settings, Bounds::FULL, &()).expect("opens");
    let mut wakes = 0;
    let mut listed: HashMap<(UnitId, u128), u64> = HashMap::new();
    rest(&mut index, &mut fake, &mut wakes, &mut listed, "the open");
    let path = |names: &[&str]| -> Rel { names.iter().map(|name| Name::new(name)).collect() };
    let act = |model: &mut Model, fake: &mut Fake, action: &Action, at: u32| {
        model.apply(action, at).expect("the model takes it");
        fake.disk
            .apply(&fs_op(action, false).expect("a change to the disk"), at);
    };
    let link = Action::Link {
        unit: 0,
        from: path(&["Users", "me", "Documents", "report final.docx"]),
        parent: path(&["Users", "me", "Apple", "MobileSync"]),
        name: Name::new("r.docx"),
    };
    act(&mut model, &mut fake, &link, now + 10);
    rest(&mut index, &mut fake, &mut wakes, &mut listed, "the link");
    let write = Action::Write {
        unit: 0,
        path: path(&["Users", "me", "Apple", "MobileSync", "r.docx"]),
        kib: 99,
    };
    let (unit, group, written) = linked_write(&model, &write).expect("a write to a linked file");
    let writes = vec![(unit, group, written, wakes, false)];
    act(&mut model, &mut fake, &write, now + 20);
    rest(&mut index, &mut fake, &mut wakes, &mut listed, "the write");
    let docs_model = model
        .node(0, &path(&["Users", "me", "Documents"]))
        .expect("Documents in model")
        .key;
    let docs_key = *keys.fake.get(&(0, docs_model)).expect("Documents fake key");
    let before = listed.get(&(0, docs_key)).copied();
    // Simulate a listing of `Documents` during a wake that hits `DiskFull` / dies before commit:
    // the call is drained so it cannot leak, yet `listed` does not advance past `writes[0].3`.
    fake.calls.as_mut().expect("calls").push(Called::List {
        unit: 0,
        target: Target::Key(docs_key),
        key: Some(docs_key),
        outcome: Outcome::Listed,
    });
    wakes += 1;
    note_listings(&mut fake.calls, wakes, false, &mut listed);
    assert!(
        fake.calls.as_ref().expect("calls").is_empty(),
        "aborted wake calls were not drained"
    );
    assert_eq!(
        listed.get(&(0, docs_key)).copied(),
        before,
        "uncommitted wake advanced `listed` for Documents"
    );
    let sorted = |mut rows: Vec<Row>| {
        rows.sort();
        rows
    };
    let rows = sorted(index.search().rows(&fake.store).expect("published"));
    let model_rows = sorted(model.entries());
    let allowed = link_stale(&model, &keys, &listed, &writes, &rows, &model_rows);
    assert_eq!(
        allowed.len(),
        1,
        "uncommitted listing wrongly cleared the link allowance: {allowed:?}"
    );
}

/// A placeholder the index holds no pointer for is no folder a record in it can climb to: its
/// row keeps the time its parent's last listing read until that parent lists again (D331's
/// addition). The placeholder allowance takes such a row, not one the index holds a pointer
/// for, and not once the parent has listed since (C5c5.9 class G, seed 29: `D:\Wide`, which
/// the index held no header of, a folder made in it).
#[test]
fn the_placeholder_allowance_takes_a_placeholder_with_no_pointer_until_its_parent_lists() {
    fn rest(
        index: &mut Real,
        fake: &mut Fake,
        wakes: &mut u64,
        listed: &mut HashMap<(UnitId, u128), u64>,
        after: &str,
    ) {
        for _ in 0..400 {
            *wakes += 1;
            let woke = index.wake(fake);
            let committed = woke == Woke::Worked && !fake.store.stopped && !fake.store.full;
            note_listings(&mut fake.calls, *wakes, committed, listed);
            let news = fake.disk.units.iter().any(|unit| fake.has_news(unit.id));
            if woke != Woke::Worked && !news {
                return;
            }
        }
        panic!("the index never came to rest after {after}");
    }
    let generator = Generator::new(0);
    let mut model = world_for(&generator);
    let mut fake = Fake::new(0);
    let mut keys = fake_of(&model, &mut fake.disk);
    fake.calls = Some(Vec::new());
    let now = generator.now();
    fake.clock.millis = u64::from(now) * 1000;
    let settings = Rc::new(RefCell::new(model.scope.clone()));
    let mut index = Real::open(&mut fake, 1, settings, Bounds::FULL, &()).expect("opens");
    let mut wakes = 0;
    let mut listed: HashMap<(UnitId, u128), u64> = HashMap::new();
    let mut moves: HashMap<(UnitId, u64), u64> = HashMap::new();
    rest(&mut index, &mut fake, &mut wakes, &mut listed, "the open");
    let path = |names: &[&str]| -> Rel { names.iter().map(|name| Name::new(name)).collect() };
    let act = |model: &mut Model, fake: &mut Fake, action: &Action, at: u32, wake: u64| {
        let moved = folders_moved(model, action);
        model.apply(action, at).expect("the model takes it");
        fake.disk
            .apply(&fs_op(action, false).expect("a change to the disk"), at);
        moved.into_iter().map(move |folder| (folder, wake))
    };
    // `D:\Cloud`, made a placeholder before any record of it is read, and its records lost: the
    // compare crawl the gap starts meets it as a placeholder and never lists it.
    let cloud = Action::Create {
        unit: 1,
        parent: Vec::new(),
        name: Name::new("Cloud"),
        kind: Kind::Folder,
        kib: 0,
        hidden: false,
        content: Vec::new(),
    };
    moves.extend(act(&mut model, &mut fake, &cloud, now + 10, wakes));
    let dehydrate = Action::Recall {
        unit: 1,
        path: path(&["Cloud"]),
        on: true,
    };
    moves.extend(act(&mut model, &mut fake, &dehydrate, now + 10, wakes));
    let model_key = model.node(1, &path(&["Cloud"])).expect("Cloud in the model").key;
    let units = |text: &str| -> Vec<u16> { text.encode_utf16().collect() };
    let fake_key = fake.disk.node(1, &[units("Cloud")]).expect("Cloud on the disk").key;
    keys.pair(1, model_key, fake_key);
    if let Some(unit) = fake.disk.unit_mut(1) {
        unit.journal.truncate();
    }
    rest(&mut index, &mut fake, &mut wakes, &mut listed, "the gap");
    let inside = Action::Create {
        unit: 1,
        parent: path(&["Cloud"]),
        name: Name::new("a.txt"),
        kind: Kind::File,
        kib: 1,
        hidden: false,
        content: Vec::new(),
    };
    moves.extend(act(&mut model, &mut fake, &inside, now + 20, wakes));
    rest(&mut index, &mut fake, &mut wakes, &mut listed, "the file made inside it");
    let sorted = |mut rows: Vec<Row>| {
        rows.sort();
        rows
    };
    let rows = sorted(index.search().rows(&fake.store).expect("published"));
    let model_rows = sorted(model.entries());
    let cloud_row = rows
        .iter()
        .find(|row| row.path == "D:\\Cloud")
        .expect("D:\\Cloud answers")
        .clone();
    // V5 seed 59 (`Tree::partials`): the engine now tracks showing `Partial` placeholders without
    // requiring a prior pointer, so `D:\Cloud` updates to `now + 20` immediately.
    assert_eq!(
        cloud_row.time,
        now + 20,
        "D:\\Cloud kept a stale time despite Tree::partials tracking"
    );
    // Still unit-test `placeholder_stale` on a hypothetical stale row (`now + 10`) with no
    // pointer, with a pointer, with `unpointed`, and after its parent lists.
    let stale = Row {
        time: now + 10,
        ..cloud_row
    };
    let stale_rows: Vec<Row> = rows
        .iter()
        .map(|row| {
            if row.path == "D:\\Cloud" {
                stale.clone()
            } else {
                row.clone()
            }
        })
        .collect();
    let no_pointer = |_: UnitId, _: u128| false;
    let mut unpointed: HashMap<(UnitId, u64), u64> = HashMap::new();
    let seen = (&listed, &moves, &unpointed);
    let allowed = placeholder_stale(&model, &keys, seen, &no_pointer, &stale_rows, &model_rows);
    assert!(
        allowed.len() == 1 && allowed[0].1 == stale && allowed[0].0.time == now + 20,
        "the allowance does not take the placeholder the index holds no pointer for: {allowed:?}"
    );
    // One the index holds a pointer for is listed alone by its records (D331 item 1): nothing is
    // allowed.
    let held = |_: UnitId, _: u128| true;
    assert!(
        placeholder_stale(&model, &keys, seen, &held, &stale_rows, &model_rows).is_empty(),
        "the allowance takes a placeholder the index holds a pointer for"
    );
    // One the index held no pointer for after the action in it, and holds one for now (a rebuild
    // gave it back, seed 202), is taken: its record found nothing to climb to.
    unpointed.insert((1, model_key), moves[&(1, model_key)]);
    let seen = (&listed, &moves, &unpointed);
    let allowed = placeholder_stale(&model, &keys, seen, &held, &stale_rows, &model_rows);
    assert!(
        allowed.len() == 1 && allowed[0].1 == stale,
        "the allowance does not take a placeholder the index held no pointer for after its last action: {allowed:?}"
    );
    unpointed.clear();
    // `D:\` lists for a file made there.
    let beside = Action::Create {
        unit: 1,
        parent: Vec::new(),
        name: Name::new("b.txt"),
        kind: Kind::File,
        kib: 1,
        hidden: false,
        content: Vec::new(),
    };
    moves.extend(act(&mut model, &mut fake, &beside, now + 30, wakes));
    rest(&mut index, &mut fake, &mut wakes, &mut listed, "the file made beside it");
    let fresh = index
        .search()
        .rows(&fake.store)
        .expect("published")
        .into_iter()
        .any(|row| row.path == "D:\\Cloud" && row.time == now + 20);
    assert!(fresh, "D:\\Cloud keeps its old time after its parent listed");
    let seen = (&listed, &moves, &unpointed);
    let allowed = placeholder_stale(&model, &keys, seen, &no_pointer, &stale_rows, &model_rows);
    assert!(
        allowed.is_empty(),
        "the allowance stands after the placeholder's parent listed: {allowed:?}"
    );
}

/// A placeholder whose child changed is listed alone (D331 item 1); one that answers busy stays
/// pending, though its row is Shut to the walk, and lists once it frees, so its row's time
/// moves (C5c6.9 class G, seeds 0 and 105: `MobileSync` and `D:\Wide` held busy, then forgotten
/// by the pending set).
#[test]
fn a_busy_placeholder_is_listed_once_it_frees() {
    let generator = Generator::new(0);
    let model = world_for(&generator);
    let mut fake = Fake::new(0);
    fake_of(&model, &mut fake.disk);
    let now = generator.now();
    fake.clock.millis = u64::from(now) * 1000;
    let settings = Rc::new(RefCell::new(model.scope.clone()));
    let mut index = Real::open(&mut fake, 1, settings, Bounds::FULL, &()).expect("opens");
    let rest = |index: &mut Real, fake: &mut Fake, after: &str| {
        for _ in 0..400 {
            let woke = index.wake(fake);
            let news = fake.disk.units.iter().any(|unit| fake.has_news(unit.id));
            if woke != Woke::Worked && !news {
                return;
            }
        }
        panic!("the index never came to rest after {after}");
    };
    let units = |text: &str| -> Vec<u16> { text.encode_utf16().collect() };
    let time = |index: &Real, fake: &Fake| {
        index
            .search()
            .rows(&fake.store)
            .expect("published")
            .iter()
            .find(|row| row.path == "D:\\Data")
            .map(|row| row.time)
    };
    rest(&mut index, &mut fake, "the open");
    let data = vec![units("Data")];
    fake.disk.apply(
        &FsOp::Recall {
            unit: 1,
            path: data.clone(),
            on: true,
        },
        now + 10,
    );
    rest(&mut index, &mut fake, "D:\\Data made a placeholder");
    assert!(
        fake.disk.hold_busy(1, &data, u64::MAX, false).is_some(),
        "D:\\Data is not held busy"
    );
    fake.disk.apply(
        &FsOp::Create {
            unit: 1,
            parent: data.clone(),
            name: units("new.txt"),
            folder: false,
            kib: 1,
            hidden: false,
            content: Vec::new(),
        },
        now + 20,
    );
    rest(&mut index, &mut fake, "a file made in the busy placeholder");
    assert_ne!(
        time(&index, &fake),
        Some(now + 20),
        "D:\\Data moved while busy, so the case shows nothing"
    );
    if let Some(unit) = fake.disk.unit_mut(1) {
        unit.busy.clear();
    }
    index.summon(&mut fake);
    rest(&mut index, &mut fake, "the placeholder freed");
    assert_eq!(
        time(&index, &fake),
        Some(now + 20),
        "D:\\Data keeps its old time after it freed"
    );
}

/// A folder the tree owes, whose current parent lists it where its own pointer does not say,
/// stays pending when its listing answers busy, though its pointer's place is Shut, and lists
/// once it frees (C5c6.9 class E, seed 46: `E:\Long Folder Name` moved up out of the
/// placeholder `E:\Stick`, held busy and listed by key, then forgotten by the pending set).
#[test]
fn a_busy_folder_the_tree_owes_is_listed_once_it_frees() {
    let generator = Generator::new(0);
    let model = world_for(&generator);
    let mut fake = Fake::new(0);
    fake_of(&model, &mut fake.disk);
    let now = generator.now();
    fake.clock.millis = u64::from(now) * 1000;
    let settings = Rc::new(RefCell::new(model.scope.clone()));
    let mut index = Real::open(&mut fake, 1, settings, Bounds::FULL, &()).expect("opens");
    let rest = |index: &mut Real, fake: &mut Fake, after: &str| {
        for _ in 0..400 {
            let woke = index.wake(fake);
            let news = fake.disk.units.iter().any(|unit| fake.has_news(unit.id));
            if woke != Woke::Worked && !news {
                return;
            }
        }
        panic!("the index never came to rest after {after}");
    };
    let units = |text: &str| -> Vec<u16> { text.encode_utf16().collect() };
    let answers = |index: &Real, fake: &Fake| {
        index
            .search()
            .rows(&fake.store)
            .expect("published")
            .iter()
            .any(|row| row.path == "D:\\Old\\a.txt")
    };
    rest(&mut index, &mut fake, "the open");
    let data = vec![units("Data")];
    let moved = vec![units("Old")];
    fake.disk.apply(
        &FsOp::Recall {
            unit: 1,
            path: data.clone(),
            on: true,
        },
        now + 10,
    );
    fake.disk.apply(
        &FsOp::Rename {
            unit: 1,
            from: [data, moved.clone()].concat(),
            parent: Vec::new(),
            name: units("Old"),
        },
        now + 10,
    );
    assert!(
        fake.disk.hold_busy(1, &moved, u64::MAX, false).is_some(),
        "D:\\Old is not held busy"
    );
    rest(&mut index, &mut fake, "the folder moved out of the placeholder");
    assert!(
        !answers(&index, &fake),
        "a.txt answers while its folder is busy, so the case shows nothing"
    );
    if let Some(unit) = fake.disk.unit_mut(1) {
        unit.busy.clear();
    }
    index.summon(&mut fake);
    rest(&mut index, &mut fake, "the folder freed");
    assert!(
        answers(&index, &fake),
        "D:\\Old\\a.txt is missing after its folder freed"
    );
}

/// A placeholder moved into another folder keeps its pointer at the parent it left; the new
/// parent's listing shows its row, so it is owed a listing of itself alone, which gives its
/// pointer the new place, and a record in it then moves its row's time (C5c7.9 finding 2, seed
/// 156: `D:\~.1bfSBmk37.pdf\SSOO46` kept the time it had when it moved).
#[test]
fn a_placeholder_moved_elsewhere_is_listed_alone() {
    let generator = Generator::new(0);
    let model = world_for(&generator);
    let mut fake = Fake::new(0);
    fake_of(&model, &mut fake.disk);
    let now = generator.now();
    fake.clock.millis = u64::from(now) * 1000;
    let settings = Rc::new(RefCell::new(model.scope.clone()));
    let mut index = Real::open(&mut fake, 1, settings, Bounds::FULL, &()).expect("opens");
    let rest = |index: &mut Real, fake: &mut Fake, after: &str| {
        for _ in 0..400 {
            let woke = index.wake(fake);
            let news = fake.disk.units.iter().any(|unit| fake.has_news(unit.id));
            if woke != Woke::Worked && !news {
                return;
            }
        }
        panic!("the index never came to rest after {after}");
    };
    let units = |text: &str| -> Vec<u16> { text.encode_utf16().collect() };
    let time = |index: &Real, fake: &Fake| {
        index
            .search()
            .rows(&fake.store)
            .expect("published")
            .iter()
            .find(|row| row.path == "D:\\Box\\Data")
            .map(|row| row.time)
    };
    rest(&mut index, &mut fake, "the open");
    let data = vec![units("Data")];
    fake.disk.apply(
        &FsOp::Create {
            unit: 1,
            parent: Vec::new(),
            name: units("Box"),
            folder: true,
            kib: 0,
            hidden: false,
            content: Vec::new(),
        },
        now + 10,
    );
    fake.disk.apply(
        &FsOp::Recall {
            unit: 1,
            path: data.clone(),
            on: true,
        },
        now + 10,
    );
    rest(&mut index, &mut fake, "D:\\Data made a placeholder");
    fake.disk.apply(
        &FsOp::Rename {
            unit: 1,
            from: data,
            parent: vec![units("Box")],
            name: units("Data"),
        },
        now + 20,
    );
    // The move's records are lost, so only the crawl that follows sees `D:\Box` list it: the
    // move's own record would ask the folder by its key.
    if let Some(unit) = fake.disk.unit_mut(1) {
        unit.journal.recreate();
    }
    rest(&mut index, &mut fake, "the placeholder moved into D:\\Box");
    assert!(
        time(&index, &fake).is_some_and(|time| time != now + 30),
        "D:\\Box\\Data does not answer before the file is made, so the case shows nothing"
    );
    fake.disk.apply(
        &FsOp::Create {
            unit: 1,
            parent: vec![units("Box"), units("Data")],
            name: units("new.txt"),
            folder: false,
            kib: 1,
            hidden: false,
            content: Vec::new(),
        },
        now + 30,
    );
    rest(&mut index, &mut fake, "a file made in the moved placeholder");
    assert_eq!(
        time(&index, &fake),
        Some(now + 30),
        "D:\\Box\\Data keeps the time it had when it moved"
    );
}

/// A quiet rest keeps an allowance the rests before it took only for the units away at it
/// (D335): a unit present there is held to the model exactly, so a wrong row that outlives its
/// return crawl is red at the first quiet rest after it (seeds 101 and 225: `D:` and `E:` away
/// at the last quiet rest, then a stored row read on their return).
#[test]
fn a_quiet_rest_keeps_allowances_only_for_units_away() {
    let row = |unit: UnitId, path: &str| Row {
        unit,
        path: path.to_string(),
        is_dir: true,
        kib: 0,
        time: 1,
        demoted: false,
    };
    let before: HashSet<Row> = [row(1, "D:\\Data"), row(2, "E:\\Stick")].into_iter().collect();
    let away: HashSet<UnitId> = [2].into_iter().collect();
    assert_eq!(
        kept_while_away(&before, &away, |row| row.unit),
        vec![row(2, "E:\\Stick")],
        "a quiet rest keeps another unit's rows than the one away at it"
    );
    assert!(
        kept_while_away(&before, &HashSet::new(), |row| row.unit).is_empty(),
        "a quiet rest at which every unit is present keeps an allowance"
    );
}

/// A folder's own listing moves the time of its entry in its parent (D330), and only the time:
/// one whose kind changed while its parent was busy hands no time, so its row stays the version
/// its parent's entry holds until the parent lists, never one version's kind with another's
/// time (C5c10.9 finding 2, seed 129: `C:\Users\me\Projects`, a link on a root's way that
/// became a placeholder while `me` was busy, answered as a link with its new time).
#[test]
fn a_folder_whose_kind_changed_under_a_busy_parent_shows_one_version() {
    let generator = Generator::new(0);
    let model = world_for(&generator);
    let mut fake = Fake::new(0);
    fake_of(&model, &mut fake.disk);
    let now = generator.now();
    fake.clock.millis = u64::from(now) * 1000;
    let units = |text: &str| -> Vec<u16> { text.encode_utf16().collect() };
    let boxed = vec![units("Box")];
    let inner = vec![units("Box"), units("In")];
    for (parent, name) in [(Vec::new(), "Box"), (boxed.clone(), "In"), (inner.clone(), "Sub")] {
        fake.disk.apply(
            &FsOp::Create {
                unit: 1,
                parent,
                name: units(name),
                folder: true,
                kib: 0,
                hidden: false,
                content: Vec::new(),
            },
            now,
        );
    }
    // A named root below the link puts it on a root's way, where a record in it is kept.
    let mut scope = model.scope.clone();
    scope.roots.push("D:\\Box\\In\\Sub".to_string());
    let settings = Rc::new(RefCell::new(scope));
    let mut index = Real::open(&mut fake, 1, settings, Bounds::FULL, &()).expect("opens");
    let rest = |index: &mut Real, fake: &mut Fake, after: &str| {
        for _ in 0..400 {
            let woke = index.wake(fake);
            let news = fake.disk.units.iter().any(|unit| fake.has_news(unit.id));
            if woke != Woke::Worked && !news {
                return;
            }
        }
        panic!("the index never came to rest after {after}");
    };
    let row = |index: &Real, fake: &Fake| {
        index
            .search()
            .rows(&fake.store)
            .expect("published")
            .iter()
            .find(|row| row.path == "D:\\Box\\In")
            .map(|row| (row.is_dir, row.time))
    };
    rest(&mut index, &mut fake, "the open");
    for op in [
        FsOp::Recall {
            unit: 1,
            path: inner.clone(),
            on: true,
        },
        FsOp::Reparse {
            unit: 1,
            path: inner.clone(),
            on: true,
        },
    ] {
        fake.disk.apply(&op, now + 10);
    }
    rest(&mut index, &mut fake, "D:\\Box\\In made a link");
    assert_eq!(
        row(&index, &fake),
        Some((false, now)),
        "D:\\Box\\In is not a link before its parent is held, so the case shows nothing"
    );
    assert!(
        fake.disk.hold_busy(1, &boxed, u64::MAX, false).is_some(),
        "D:\\Box is not held busy"
    );
    fake.disk.apply(
        &FsOp::Reparse {
            unit: 1,
            path: inner.clone(),
            on: false,
        },
        now + 20,
    );
    fake.disk.apply(
        &FsOp::Create {
            unit: 1,
            parent: inner,
            name: units("new.txt"),
            folder: false,
            kib: 1,
            hidden: false,
            content: Vec::new(),
        },
        now + 20,
    );
    rest(&mut index, &mut fake, "the link made a placeholder under its busy parent");
    let held = row(&index, &fake);
    assert!(
        held == Some((false, now)) || held == Some((true, now + 20)),
        "D:\\Box\\In mixes one version's kind with another's time: {held:?}"
    );
    if let Some(unit) = fake.disk.unit_mut(1) {
        unit.busy.clear();
    }
    index.summon(&mut fake);
    rest(&mut index, &mut fake, "the parent freed");
    assert_eq!(
        row(&index, &fake),
        Some((true, now + 20)),
        "D:\\Box\\In is not the placeholder it became once its parent freed"
    );
}

/// A folder made hidden while its parent was busy hands no time either: the hidden bit is its
/// entry's like its kind, so a newer time on the entry that still shows would be a row of no
/// version; once the parent lists, the folder leaves (D332's "Skip hidden files and folders").
#[test]
fn a_folder_hidden_under_a_busy_parent_shows_one_version() {
    let generator = Generator::new(0);
    let model = world_for(&generator);
    let mut fake = Fake::new(0);
    fake_of(&model, &mut fake.disk);
    let now = generator.now();
    fake.clock.millis = u64::from(now) * 1000;
    let mut scope = model.scope.clone();
    scope.skips.hidden = true;
    let settings = Rc::new(RefCell::new(scope));
    let mut index = Real::open(&mut fake, 1, settings, Bounds::FULL, &()).expect("opens");
    let rest = |index: &mut Real, fake: &mut Fake, after: &str| {
        for _ in 0..400 {
            let woke = index.wake(fake);
            let news = fake.disk.units.iter().any(|unit| fake.has_news(unit.id));
            if woke != Woke::Worked && !news {
                return;
            }
        }
        panic!("the index never came to rest after {after}");
    };
    let units = |text: &str| -> Vec<u16> { text.encode_utf16().collect() };
    let row = |index: &Real, fake: &Fake| {
        index
            .search()
            .rows(&fake.store)
            .expect("published")
            .iter()
            .find(|row| row.path == "D:\\Box\\In")
            .map(|row| (row.is_dir, row.time))
    };
    rest(&mut index, &mut fake, "the open");
    let boxed = vec![units("Box")];
    let inner = vec![units("Box"), units("In")];
    for (parent, name) in [(Vec::new(), "Box"), (boxed.clone(), "In")] {
        fake.disk.apply(
            &FsOp::Create {
                unit: 1,
                parent,
                name: units(name),
                folder: true,
                kib: 0,
                hidden: false,
                content: Vec::new(),
            },
            now + 10,
        );
    }
    rest(&mut index, &mut fake, "D:\\Box\\In made");
    assert_eq!(
        row(&index, &fake),
        Some((true, now + 10)),
        "D:\\Box\\In does not answer before its parent is held, so the case shows nothing"
    );
    assert!(
        fake.disk.hold_busy(1, &boxed, u64::MAX, false).is_some(),
        "D:\\Box is not held busy"
    );
    fake.disk.apply(
        &FsOp::Hidden {
            unit: 1,
            path: inner.clone(),
            on: true,
        },
        now + 20,
    );
    fake.disk.apply(
        &FsOp::Create {
            unit: 1,
            parent: inner,
            name: units("new.txt"),
            folder: false,
            kib: 1,
            hidden: false,
            content: Vec::new(),
        },
        now + 20,
    );
    rest(&mut index, &mut fake, "the folder made hidden under its busy parent");
    let held = row(&index, &fake);
    assert!(
        held.is_none() || held == Some((true, now + 10)),
        "D:\\Box\\In shows its new time though it is hidden: {held:?}"
    );
    if let Some(unit) = fake.disk.unit_mut(1) {
        unit.busy.clear();
    }
    index.summon(&mut fake);
    rest(&mut index, &mut fake, "the parent freed");
    assert_eq!(
        row(&index, &fake),
        None,
        "D:\\Box\\In still answers once its parent freed, though it is hidden"
    );
}

/// The first publish after a stop may lack a row below a root removed since the last publish
/// only when a skip switch turned off too (seeds 16, 72 and 166: `AppData` and `target`, junk
/// names the index last listed as `Chain` entries, admit their content once the junk switch is
/// off and the root above goes, and show it once they are read again).
#[test]
fn a_first_publish_reads_again_only_below_a_root_left_with_a_switch_off() {
    let row = Row {
        unit: 0,
        path: "C:\\Users\\me\\AppData\\Local\\work\\draft.md".to_string(),
        is_dir: false,
        kib: 2,
        time: 1,
        demoted: false,
    };
    let left = vec![(0, folded("C:\\Users\\me\\AppData\\Local\\work"))];
    assert!(
        unread_after_rescope(&left, true, &row),
        "a row below a root left with a switch turned off is held to the last publish"
    );
    assert!(
        !unread_after_rescope(&left, false, &row),
        "a row below a root left with every switch as it was is let go"
    );
    let other = vec![(0, folded("C:\\Users\\me\\Documents"))];
    assert!(
        !unread_after_rescope(&other, true, &row),
        "a row below no root left is let go"
    );
}

/// Filter-relaxing ops beyond the three skip switches (such as `GlobalExcludesChange`,
/// `IgnoreRemove`, `Unhide`, `ReparseRemove`) also mark a removed named root's `Chain` parent
/// for D318 re-read across a stop, while ordinary file writes do not (V5 seed 824).
#[test]
fn a_filter_relaxation_op_marks_rescope_for_d318_chain_reread() {
    let op_of = |kind: OpKind| Op {
        kind,
        actions: Vec::new(),
        platform: Vec::new(),
        point: None,
        classes: Vec::new(),
        reused: false,
    };
    assert!(relaxes_filter(&op_of(OpKind::GlobalExcludesChange)));
    assert!(relaxes_filter(&op_of(OpKind::IgnoreRemove)));
    assert!(relaxes_filter(&op_of(OpKind::GitVanish)));
    assert!(relaxes_filter(&op_of(OpKind::Unhide)));
    assert!(!relaxes_filter(&op_of(OpKind::EditInPlace)));
    assert!(!relaxes_filter(&op_of(OpKind::TouchTime)));
}

/// The first publish after a stop may show a row the last publish lacked only within a path the
/// scope hid since the last rest (seed 7: `D:\Octo-263` excluded, moved away and let in again
/// around a stop; its stored entry shows until the move is read).
#[test]
fn a_first_publish_shows_a_hidden_row_again_only_within_a_path_the_scope_hid() {
    let row = Row {
        unit: 1,
        path: "D:\\Octo-263".to_string(),
        is_dir: true,
        kib: 0,
        time: 1,
        demoted: false,
    };
    let hid = vec![(1, folded("D:\\Octo-263"))];
    assert!(
        hidden_by_scope(&hid, &row),
        "the hidden folder's own row is let go"
    );
    let below = Row {
        path: "D:\\Octo-263\\notes.md".to_string(),
        is_dir: false,
        ..row.clone()
    };
    assert!(
        hidden_by_scope(&hid, &below),
        "a row below the hidden folder is let go"
    );
    let other_unit = vec![(0, folded("D:\\Octo-263"))];
    assert!(
        !hidden_by_scope(&other_unit, &row),
        "a path hidden on another unit is held"
    );
    let sibling = vec![(1, folded("D:\\Octo"))];
    assert!(
        !hidden_by_scope(&sibling, &row),
        "a path whose name only begins the row's is held"
    );
}

/// D318 keeps an excluded folder's own entry stored until re-listed. When a sibling in the same
/// parent updates across a non-quiet rest (clearing `hidden_since_rest` while `shut_since` keeps
/// the folder) and `RootAdd` + crash-reopen reveals the stored entry at its earlier time,
/// `check_reopen` must allow it without tripping the sibling `newest > left` check (V5 seed 105),
/// while still rejecting a genuinely deleted row.
#[test]
fn check_reopen_allows_d318_stored_folder_time_across_a_non_quiet_rest() {
    let generator = Generator::new(0);
    let model = world_for(&generator);
    let mut fake = Fake::new(0);
    let keys = fake_of(&model, &mut fake.disk);
    let now = generator.now();
    let scope_now = Rc::new(RefCell::new(model.scope.clone()));
    let mut w = World {
        scope_now,
        history: History::at_rest(&model),
        model,
        events: Vec::new(),
        windows: Windows::default(),
        keys,
        since_quiet: Versions::default(),
        closed: Vec::new(),
        shut_since: HashSet::new(),
        failure: None,
        log: Vec::new(),
        history_log: Vec::new(),
        applied: 0,
        step: 1,
        order: Vec::new(),
        in_burst: false,
        reopen_before: None,
        stopped_rows: None,
        bounds: generator.bounds,
        shown_since_rest: HashSet::new(),
        shown_while_unadmitted: HashSet::new(),
        roots_left: Vec::new(),
        skips_off: false,
        hidden_since_rest: Vec::new(),
        returned_at: HashMap::new(),
        roots_added: Vec::new(),
        prior_scopes: Vec::new(),
        notify: Notify::default(),
        owed: None,
        held: HashMap::new(),
        failed_row: None,
        rest_windows: Vec::new(),
        search: Rc::new(RefCell::new(None)),
        rng: flashrail_match::reference::generator::Rng::new(1),
        stats: Stats::default(),
        wakes: 0,
        listed: HashMap::new(),
        linked_writes: Vec::new(),
        link_rows: HashSet::new(),
        folder_moves: HashMap::new(),
        moved_now: Vec::new(),
        unpointed: HashMap::new(),
        placeholder_rows: HashSet::new(),
    };
    let path = |names: &[&str]| -> Rel { names.iter().map(|name| Name::new(name)).collect() };
    let apply_one = |w: &mut World, action: Action, at: u32| {
        w.model.apply(&action, at).expect("model accepts action");
        w.history.changed([Reach::All]);
        w.history.observe(&w.model);
        w.take_entries();
    };
    // Create `D:\CR` (quiet start already recorded after create).
    apply_one(
        &mut w,
        Action::Create {
            unit: 1,
            parent: Vec::new(),
            name: Name::new("CR"),
            kind: Kind::Folder,
            kib: 0,
            hidden: false,
            content: Vec::new(),
        },
        now + 10,
    );
    w.since_quiet = Versions::default();
    w.take_entries();
    w.shut_since = w.excluded_now();
    let old_cr = w
        .model
        .entries()
        .into_iter()
        .find(|row| row.path == "D:\\CR")
        .expect("D:\\CR answers at old time");
    // Step 1: exclude `D:\CR`, and mutate inside it so its true time advances while hidden.
    apply_one(&mut w, Action::AddExclusion("D:\\CR".into()), now + 20);
    w.shut_since.insert((1, folded("D:\\CR")));
    apply_one(
        &mut w,
        Action::Create {
            unit: 1,
            parent: path(&["CR"]),
            name: Name::new("in.txt"),
            kind: Kind::File,
            kib: 1,
            hidden: false,
            content: Vec::new(),
        },
        now + 30,
    );
    // Step 2: create a sibling in `D:\` (bumping `newest[(1, "d:")] > old_cr.last_out`), then a
    // non-quiet rest clears `hidden_since_rest` while `shut_since` keeps `D:\CR`.
    apply_one(
        &mut w,
        Action::Create {
            unit: 1,
            parent: Vec::new(),
            name: Name::new("sib.txt"),
            kind: Kind::File,
            kib: 1,
            hidden: false,
            content: Vec::new(),
        },
        now + 40,
    );
    let before = w.model.entries();
    w.hidden_since_rest.clear();
    // Step 3: `RootAdd("D:\CR")` unhides `D:\CR` at its newer time; crash-reopen serves `old_cr`.
    apply_one(&mut w, Action::AddRoot("D:\\CR".into()), now + 50);
    let mut after = before.clone();
    after.push(old_cr.clone());
    w.check_reopen(&before, &after);
    assert!(
        w.failure.is_none(),
        "check_reopen rejected legal D318 stored folder row: {:?}",
        w.failure
    );
    assert_eq!(w.stats.unhidden, 1, "unhidden stat should count the D318 row");

    // Contrast: a genuinely deleted sibling resurrected before a newer sibling must still fail.
    apply_one(
        &mut w,
        Action::Create {
            unit: 1,
            parent: Vec::new(),
            name: Name::new("gone.txt"),
            kind: Kind::File,
            kib: 1,
            hidden: false,
            content: Vec::new(),
        },
        now + 60,
    );
    let gone = w
        .model
        .entries()
        .into_iter()
        .find(|row| row.path == "D:\\gone.txt")
        .expect("D:\\gone.txt");
    apply_one(
        &mut w,
        Action::Delete {
            unit: 1,
            path: path(&["gone.txt"]),
        },
        now + 70,
    );
    apply_one(
        &mut w,
        Action::Create {
            unit: 1,
            parent: Vec::new(),
            name: Name::new("newer.txt"),
            kind: Kind::File,
            kib: 1,
            hidden: false,
            content: Vec::new(),
        },
        now + 80,
    );
    let before2 = w.model.entries();
    let mut after2 = before2.clone();
    after2.push(gone);
    w.check_reopen(&before2, &after2);
    assert!(
        w.failure.is_some(),
        "check_reopen failed to reject a genuinely deleted row resurrected before a newer sibling"
    );
}

/// When a file is moved away, its parent becomes crawl-filtered (`SkipFlip(Hidden: true)`), and
/// the file is physically renamed back into that hidden folder before a stop, `check_reopen` must
/// allow reopening with that file once `returned_at > left` and the physical model node matches,
/// while still rejecting an illegal rollback of a self-hidden file (V5 seed 325).
#[test]
fn check_reopen_allows_file_physically_returned_under_hidden_ancestor() {
    let generator = Generator::new(325);
    let model = world_for(&generator);
    let path = |names: &[&str]| -> Rel { names.iter().map(|name| Name::new(name)).collect() };
    let mut fake = Fake::new(325);
    let keys = fake_of(&model, &mut fake.disk);
    let scope_now = Rc::new(RefCell::new(model.scope.clone()));
    let mut w = World {
        scope_now,
        history: History::at_rest(&model),
        model,
        events: Vec::new(),
        windows: Windows::default(),
        keys,
        since_quiet: Versions::default(),
        closed: Vec::new(),
        shut_since: HashSet::new(),
        failure: None,
        log: Vec::new(),
        history_log: Vec::new(),
        applied: 0,
        step: 1,
        order: Vec::new(),
        in_burst: false,
        reopen_before: None,
        stopped_rows: None,
        bounds: generator.bounds,
        shown_since_rest: HashSet::new(),
        shown_while_unadmitted: HashSet::new(),
        roots_left: Vec::new(),
        skips_off: false,
        hidden_since_rest: Vec::new(),
        returned_at: HashMap::new(),
        roots_added: Vec::new(),
        prior_scopes: Vec::new(),
        notify: Notify::default(),
        owed: None,
        held: HashMap::new(),
        failed_row: None,
        rest_windows: Vec::new(),
        search: Rc::new(RefCell::new(None)),
        rng: flashrail_match::reference::generator::Rng::new(325),
        stats: Stats::default(),
        wakes: 0,
        listed: HashMap::new(),
        linked_writes: Vec::new(),
        link_rows: HashSet::new(),
        folder_moves: HashMap::new(),
        moved_now: Vec::new(),
        unpointed: HashMap::new(),
        placeholder_rows: HashSet::new(),
    };
    let mut disk = fake.disk;
    let now = 1_800_000_000u32;
    let mut apply_one = |w: &mut World, kind: OpKind, action: Action, at: u32| {
        let op = Op {
            kind,
            actions: vec![action],
            platform: Vec::new(),
            point: None,
            classes: Vec::new(),
            reused: false,
        };
        w.apply(0, &op, &mut disk, at);
        w.history.changed([Reach::All]);
        w.history.observe(&w.model);
    };
    // Start with `skips.hidden = false` and a hidden folder `D:\H` holding `secret.txt`.
    apply_one(
        &mut w,
        OpKind::SkipFlip,
        Action::Skip {
            which: flashrail_match::reference::model::Skip::Hidden,
            on: false,
        },
        now,
    );
    apply_one(
        &mut w,
        OpKind::CreateFolder,
        Action::Create {
            unit: 1,
            parent: Vec::new(),
            name: Name::new("H"),
            kind: Kind::Folder,
            kib: 0,
            hidden: true,
            content: Vec::new(),
        },
        now + 1,
    );
    apply_one(
        &mut w,
        OpKind::CreateFile,
        Action::Create {
            unit: 1,
            parent: path(&["H"]),
            name: Name::new("secret.txt"),
            kind: Kind::File,
            kib: 2,
            hidden: false,
            content: Vec::new(),
        },
        now + 2,
    );
    let secret = w
        .model
        .entries()
        .into_iter()
        .find(|row| row.path == "D:\\H\\secret.txt")
        .expect("D:\\H\\secret.txt admitted with skips.hidden=false");
    w.shown_since_rest.insert(secret.clone());

    // Move `secret.txt` out to `D:\secret.txt`, then flip `skips.hidden = true` (masking `D:\H`),
    // then physically rename `secret.txt` BACK into `D:\H\secret.txt`.
    apply_one(
        &mut w,
        OpKind::MoveFile,
        Action::Rename {
            unit: 1,
            from: path(&["H", "secret.txt"]),
            parent: Vec::new(),
            name: Name::new("secret.txt"),
        },
        now + 10,
    );
    apply_one(
        &mut w,
        OpKind::SkipFlip,
        Action::Skip {
            which: flashrail_match::reference::model::Skip::Hidden,
            on: true,
        },
        now + 20,
    );
    let before = w.model.entries();
    apply_one(
        &mut w,
        OpKind::MoveFile,
        Action::Rename {
            unit: 1,
            from: path(&["secret.txt"]),
            parent: path(&["H"]),
            name: Name::new("secret.txt"),
        },
        now + 30,
    );
    let mut after = before.clone();
    after.push(secret);
    w.check_reopen(&before, &after);
    assert!(
        w.failure.is_none(),
        "check_reopen rejected file physically returned under hidden ancestor: {:?}",
        w.failure
    );

    // Contrast: a self-hidden file (no physical arrival after `left`) rolled back across a stop
    // must still fail `check_reopen`.
    apply_one(
        &mut w,
        OpKind::CreateFile,
        Action::Create {
            unit: 1,
            parent: Vec::new(),
            name: Name::new("cloak.txt"),
            kind: Kind::File,
            kib: 1,
            hidden: false,
            content: Vec::new(),
        },
        now + 40,
    );
    let cloak = w
        .model
        .entries()
        .into_iter()
        .find(|row| row.path == "D:\\cloak.txt")
        .expect("D:\\cloak.txt");
    w.shown_since_rest.insert(cloak.clone());
    apply_one(
        &mut w,
        OpKind::Hide,
        Action::Hidden {
            unit: 1,
            path: path(&["cloak.txt"]),
            on: true,
        },
        now + 50,
    );
    let before2 = w.model.entries();
    let mut after2 = before2.clone();
    after2.push(cloak);
    w.check_reopen(&before2, &after2);
    assert!(
        w.failure.is_some(),
        "check_reopen failed to reject rolled-back self-hidden file"
    );
}

/// A row kept in `before` while unadmitted (for example, kept under D335 while its unit was away
/// at `rest_at`) and then freshly admitted right before a stop has `presence.single() &&
/// presence.present == true` even though it was NOT continuously admitted since `before`.
/// `check_reopen` must allow `after` to omit it, while still rejecting the loss of a genuinely
/// continuously admitted row (V5 seed 414).
#[test]
fn check_reopen_allows_row_shown_while_unadmitted_before_re_admission() {
    let generator = Generator::new(414);
    let model = world_for(&generator);
    let path = |names: &[&str]| -> Rel { names.iter().map(|name| Name::new(name)).collect() };
    let mut fake = Fake::new(414);
    let keys = fake_of(&model, &mut fake.disk);
    let scope_now = Rc::new(RefCell::new(model.scope.clone()));
    let mut w = World {
        scope_now,
        history: History::at_rest(&model),
        model,
        events: Vec::new(),
        windows: Windows::default(),
        keys,
        since_quiet: Versions::default(),
        closed: Vec::new(),
        shut_since: HashSet::new(),
        failure: None,
        log: Vec::new(),
        history_log: Vec::new(),
        applied: 0,
        step: 1,
        order: Vec::new(),
        in_burst: false,
        reopen_before: None,
        stopped_rows: None,
        bounds: generator.bounds,
        shown_since_rest: HashSet::new(),
        shown_while_unadmitted: HashSet::new(),
        roots_left: Vec::new(),
        skips_off: false,
        hidden_since_rest: Vec::new(),
        returned_at: HashMap::new(),
        roots_added: Vec::new(),
        prior_scopes: Vec::new(),
        notify: Notify::default(),
        owed: None,
        held: HashMap::new(),
        failed_row: None,
        rest_windows: Vec::new(),
        search: Rc::new(RefCell::new(None)),
        rng: flashrail_match::reference::generator::Rng::new(414),
        stats: Stats::default(),
        wakes: 0,
        listed: HashMap::new(),
        linked_writes: Vec::new(),
        link_rows: HashSet::new(),
        folder_moves: HashMap::new(),
        moved_now: Vec::new(),
        unpointed: HashMap::new(),
        placeholder_rows: HashSet::new(),
    };
    let mut disk = fake.disk;
    let now = 1_800_000_000u32;
    let mut apply_one = |w: &mut World, kind: OpKind, action: Action, at: u32| {
        let op = Op {
            kind,
            actions: vec![action],
            platform: Vec::new(),
            point: None,
            classes: Vec::new(),
            reused: false,
        };
        w.apply(0, &op, &mut disk, at);
        w.history.changed([Reach::All]);
        w.history.observe(&w.model);
    };
    apply_one(
        &mut w,
        OpKind::CreateFile,
        Action::Create {
            unit: 1,
            parent: Vec::new(),
            name: Name::new("sbfa.txt"),
            kind: Kind::File,
            kib: 1,
            hidden: false,
            content: Vec::new(),
        },
        now,
    );
    let sbfa = w
        .model
        .entries()
        .into_iter()
        .find(|row| row.path == "D:\\sbfa.txt")
        .expect("D:\\sbfa.txt");
    // Unit 1 goes away, then rest restarts `presence` (omitting `sbfa`) while index still keeps
    // `sbfa` in `shown_since_rest` (D335).
    apply_one(
        &mut w,
        OpKind::VolumeGone,
        Action::Present {
            unit: 1,
            on: false,
        },
        now + 10,
    );
    let mut before = w.model.entries();
    before.push(sbfa.clone());
    w.shown_since_rest = before.iter().cloned().collect();
    let keyed = w.model.entries_keyed();
    w.rested(keyed, false, false);
    assert!(
        w.shown_while_unadmitted.contains(&sbfa),
        "rested must record rows shown while unadmitted after presence restarts"
    );

    // Unit 1 returns -> `sbfa` enters `presence` for the first time (`entries == 1, present == true`).
    // A reopen `after` that drops `sbfa` (from an earlier listing under a transient exclude) is legal.
    apply_one(
        &mut w,
        OpKind::VolumeGone,
        Action::Present { unit: 1, on: true },
        now + 20,
    );
    let after: Vec<Row> = before
        .iter()
        .filter(|row| *row != &sbfa)
        .cloned()
        .collect();
    w.check_reopen(&before, &after);
    assert!(
        w.failure.is_none(),
        "check_reopen rejected row shown while unadmitted before re-admission: {:?}",
        w.failure
    );

    // Contrast: a continuously admitted file (`steady.txt`, never shown while unadmitted) lost on
    // reopen must still fail `check_reopen` (preserving `Flaw::PublishBeforeFlush`).
    apply_one(
        &mut w,
        OpKind::CreateFile,
        Action::Create {
            unit: 1,
            parent: Vec::new(),
            name: Name::new("steady.txt"),
            kind: Kind::File,
            kib: 1,
            hidden: false,
            content: Vec::new(),
        },
        now + 30,
    );
    let steady = w
        .model
        .entries()
        .into_iter()
        .find(|row| row.path == "D:\\steady.txt")
        .expect("D:\\steady.txt");
    let before2 = w.model.entries();
    w.shown(&before2);
    let after2: Vec<Row> = before2
        .iter()
        .filter(|row| *row != &steady)
        .cloned()
        .collect();
    w.check_reopen(&before2, &after2);
    assert!(
        w.failure.is_some(),
        "check_reopen failed to reject loss of a continuously admitted row"
    );
    let _ = path;
}

/// Adding a named root with an older case spelling right before a stop lets reopen project an
/// already-stored entry from `before` under BOTH its current case spelling and the added root's
/// written spelling. `check_reopen` must allow that re-projection when `roots_added` recorded the
/// root after `left` AND `before` held the same entry case-folded, while still rejecting when
/// `before` lacked the entry or when no root was added (V5 seed 1981).
#[test]
fn check_reopen_allows_row_reprojected_by_added_named_root() {
    let generator = Generator::new(1981);
    let model = world_for(&generator);
    let path = |names: &[&str]| -> Rel { names.iter().map(|name| Name::new(name)).collect() };
    let mut fake = Fake::new(1981);
    let keys = fake_of(&model, &mut fake.disk);
    let scope_now = Rc::new(RefCell::new(model.scope.clone()));
    let mut w = World {
        scope_now,
        history: History::at_rest(&model),
        model,
        events: Vec::new(),
        windows: Windows::default(),
        keys,
        since_quiet: Versions::default(),
        closed: Vec::new(),
        shut_since: HashSet::new(),
        failure: None,
        log: Vec::new(),
        history_log: Vec::new(),
        applied: 0,
        step: 1,
        order: Vec::new(),
        in_burst: false,
        reopen_before: None,
        stopped_rows: None,
        bounds: generator.bounds,
        shown_since_rest: HashSet::new(),
        shown_while_unadmitted: HashSet::new(),
        roots_left: Vec::new(),
        skips_off: false,
        hidden_since_rest: Vec::new(),
        returned_at: HashMap::new(),
        roots_added: Vec::new(),
        prior_scopes: Vec::new(),
        notify: Notify::default(),
        owed: None,
        held: HashMap::new(),
        failed_row: None,
        rest_windows: Vec::new(),
        search: Rc::new(RefCell::new(None)),
        rng: flashrail_match::reference::generator::Rng::new(1981),
        stats: Stats::default(),
        wakes: 0,
        listed: HashMap::new(),
        linked_writes: Vec::new(),
        link_rows: HashSet::new(),
        folder_moves: HashMap::new(),
        moved_now: Vec::new(),
        unpointed: HashMap::new(),
        placeholder_rows: HashSet::new(),
    };
    let mut disk = fake.disk;
    w.take_entries();
    let now = 1_800_000_000u32;
    let mut apply_one = |w: &mut World, kind: OpKind, action: Action, at: u32| {
        let op = Op {
            kind,
            actions: vec![action],
            platform: Vec::new(),
            point: None,
            classes: Vec::new(),
            reused: false,
        };
        w.apply(0, &op, &mut disk, at);
        w.history.changed([Reach::All]);
        w.history.observe(&w.model);
    };
    apply_one(
        &mut w,
        OpKind::CreateFolder,
        Action::Create {
            unit: 1,
            parent: Vec::new(),
            name: Name::new("Box"),
            kind: Kind::Folder,
            kib: 0,
            hidden: false,
            content: Vec::new(),
        },
        now,
    );
    apply_one(
        &mut w,
        OpKind::CreateFile,
        Action::Create {
            unit: 1,
            parent: path(&["Box"]),
            name: Name::new("item.dat"),
            kind: Kind::File,
            kib: 7,
            hidden: false,
            content: Vec::new(),
        },
        now + 1,
    );
    let old_row = w
        .model
        .entries()
        .into_iter()
        .find(|row| row.path == "D:\\Box\\item.dat")
        .expect("D:\\Box\\item.dat");
    w.shown_since_rest.insert(old_row.clone());

    // Case-rename `D:\Box` -> `D:\bOX` so `old_row` leaves `presence` (`last_out = Some(left)`).
    apply_one(
        &mut w,
        OpKind::CaseRenameFolder,
        Action::Rename {
            unit: 1,
            from: path(&["Box"]),
            parent: Vec::new(),
            name: Name::new("bOX"),
        },
        now + 10,
    );
    let before = w.model.entries();
    assert!(
        before
            .iter()
            .any(|r| r.path == "D:\\bOX\\item.dat" && r.time == old_row.time),
        "precondition: before has case-variant row"
    );

    // 1. Without `AddRoot`, resurrecting `old_row` must FAIL `check_reopen`.
    let mut after = before.clone();
    after.push(old_row.clone());
    w.check_reopen(&before, &after);
    assert!(
        w.failure.is_some(),
        "check_reopen failed to reject old-case row without an added named root"
    );
    w.failure = None;

    // 2. Bump `item.dat`'s time on disk first (so `AddRoot("D:\\Box")` does not re-admit
    //    `old_row` at its old time in `presence`), then `AddRoot("D:\\Box")`: re-projecting
    //    `old_row` while `before` holds `D:\bOX\item.dat` must PASS `check_reopen`.
    apply_one(
        &mut w,
        OpKind::TouchTime,
        Action::Touch {
            unit: 1,
            path: path(&["bOX", "item.dat"]),
        },
        now + 20,
    );
    apply_one(
        &mut w,
        OpKind::RootAdd,
        Action::AddRoot("D:\\Box".into()),
        now + 30,
    );
    w.check_reopen(&before, &after);
    assert!(
        w.failure.is_none(),
        "check_reopen rejected row legally re-projected by added named root: {:?}",
        w.failure
    );

    // 3. If `before` did NOT hold the case-variant row (`D:\bOX\item.dat`), must still FAIL.
    let before_without: Vec<Row> = before
        .iter()
        .filter(|r| !r.path.eq_ignore_ascii_case("D:\\Box\\item.dat"))
        .cloned()
        .collect();
    let mut after_without = before_without.clone();
    after_without.push(old_row);
    w.check_reopen(&before_without, &after_without);
    assert!(
        w.failure.is_some(),
        "check_reopen allowed re-projected row even though before lacked the case-variant entry"
    );
}

/// A link-stale or placeholder row admitted at a quiet rest must remain accepted by `check_rows`
/// after an ancestor case-rename reprojects its path through `Versions`, while wrong leaf case,
/// wrong `kib`, or wrong `demoted` bit are still rejected (V5 seed 4565).
#[test]
fn versions_allows_link_and_placeholder_rows_across_ancestor_case_rename() {
    let generator = Generator::new(4565);
    let model = world_for(&generator);
    let path = |names: &[&str]| -> Rel { names.iter().map(|name| Name::new(name)).collect() };
    let mut fake = Fake::new(4565);
    let keys = fake_of(&model, &mut fake.disk);
    let scope_now = Rc::new(RefCell::new(model.scope.clone()));
    let mut w = World {
        scope_now,
        history: History::at_rest(&model),
        model,
        events: Vec::new(),
        windows: Windows::default(),
        keys,
        since_quiet: Versions::default(),
        closed: Vec::new(),
        shut_since: HashSet::new(),
        failure: None,
        log: Vec::new(),
        history_log: Vec::new(),
        applied: 0,
        step: 1,
        order: Vec::new(),
        in_burst: false,
        reopen_before: None,
        stopped_rows: None,
        bounds: generator.bounds,
        shown_since_rest: HashSet::new(),
        shown_while_unadmitted: HashSet::new(),
        roots_left: Vec::new(),
        skips_off: false,
        hidden_since_rest: Vec::new(),
        returned_at: HashMap::new(),
        roots_added: Vec::new(),
        prior_scopes: Vec::new(),
        notify: Notify::default(),
        owed: None,
        held: HashMap::new(),
        failed_row: None,
        rest_windows: Vec::new(),
        search: Rc::new(RefCell::new(None)),
        rng: flashrail_match::reference::generator::Rng::new(4565),
        stats: Stats::default(),
        wakes: 0,
        listed: HashMap::new(),
        linked_writes: Vec::new(),
        link_rows: HashSet::new(),
        folder_moves: HashMap::new(),
        moved_now: Vec::new(),
        unpointed: HashMap::new(),
        placeholder_rows: HashSet::new(),
    };
    let mut disk = fake.disk;
    w.take_entries();
    let now = 1_800_000_000u32;
    let mut apply_one = |w: &mut World, kind: OpKind, action: Action, at: u32| {
        let op = Op {
            kind,
            actions: vec![action],
            platform: Vec::new(),
            point: None,
            classes: Vec::new(),
            reused: false,
        };
        w.apply(0, &op, &mut disk, at);
        w.history.changed([Reach::All]);
        w.history.observe(&w.model);
    };
    apply_one(
        &mut w,
        OpKind::CreateFolder,
        Action::Create {
            unit: 1,
            parent: Vec::new(),
            name: Name::new("Box"),
            kind: Kind::Folder,
            kib: 0,
            hidden: false,
            content: Vec::new(),
        },
        now,
    );
    apply_one(
        &mut w,
        OpKind::CreateFile,
        Action::Create {
            unit: 1,
            parent: path(&["Box"]),
            name: Name::new("item.dat"),
            kind: Kind::File,
            kib: 22,
            hidden: false,
            content: Vec::new(),
        },
        now + 1,
    );
    apply_one(
        &mut w,
        OpKind::CreateFolder,
        Action::Create {
            unit: 1,
            parent: path(&["Box"]),
            name: Name::new("Cloud"),
            kind: Kind::Folder,
            kib: 0,
            hidden: false,
            content: Vec::new(),
        },
        now + 2,
    );
    let stale_file = w
        .model
        .entries()
        .into_iter()
        .find(|row| row.path == "D:\\Box\\item.dat")
        .expect("D:\\Box\\item.dat");
    let stale_placeholder = w
        .model
        .entries()
        .into_iter()
        .find(|row| row.path == "D:\\Box\\Cloud")
        .expect("D:\\Box\\Cloud");

    // Advance model facts past the stale link/placeholder rows before the quiet rest resets
    // `since_quiet`, so `since_quiet` only holds the newer facts until `seed_quiet_rows` runs.
    apply_one(
        &mut w,
        OpKind::EditInPlace,
        Action::Write {
            unit: 1,
            path: path(&["Box", "item.dat"]),
            kib: 2283,
        },
        now + 10,
    );
    apply_one(
        &mut w,
        OpKind::TouchTime,
        Action::Touch {
            unit: 1,
            path: path(&["Box", "Cloud"]),
        },
        now + 11,
    );
    w.link_rows.insert(stale_file.clone());
    w.placeholder_rows.insert(stale_placeholder.clone());
    w.since_quiet.restart(&HashSet::new());
    w.take_entries();
    w.seed_quiet_rows();

    // Case-rename `D:\Box` -> `D:\bOX` after the quiet rest.
    apply_one(
        &mut w,
        OpKind::CaseRenameFolder,
        Action::Rename {
            unit: 1,
            from: path(&["Box"]),
            parent: Vec::new(),
            name: Name::new("bOX"),
        },
        now + 20,
    );

    // 1. Reprojected stale file & placeholder rows under `D:\bOX` must PASS `check_rows`.
    let reprojected_file = Row {
        path: "D:\\bOX\\item.dat".into(),
        ..stale_file.clone()
    };
    let reprojected_placeholder = Row {
        path: "D:\\bOX\\Cloud".into(),
        ..stale_placeholder.clone()
    };
    assert!(
        w.check_rows(
            &[reprojected_file.clone(), reprojected_placeholder],
            "reprojected link and placeholder rows"
        ),
        "check_rows rejected reprojected link/placeholder rows: {:?}",
        w.failure
    );

    // 2. Wrong leaf case must still FAIL `check_rows`.
    let wrong_leaf = Row {
        path: "D:\\bOX\\ITEM.DAT".into(),
        ..reprojected_file.clone()
    };
    assert!(
        !w.check_rows(&[wrong_leaf], "wrong leaf case"),
        "check_rows accepted wrong leaf case"
    );
    w.failure = None;

    // 3. Wrong `kib` must still FAIL `check_rows`.
    let wrong_kib = Row {
        kib: 999,
        ..reprojected_file.clone()
    };
    assert!(
        !w.check_rows(&[wrong_kib], "wrong kib"),
        "check_rows accepted wrong kib"
    );
    w.failure = None;

    // 4. Wrong `demoted` bit must still FAIL `check_rows`.
    let wrong_demoted = Row {
        demoted: !reprojected_file.demoted,
        ..reprojected_file
    };
    assert!(
        !w.check_rows(&[wrong_demoted], "wrong demoted"),
        "check_rows accepted wrong demoted bit"
    );
}

/// When `SkipFlip(Hidden, on: false)` and `Hide(MobileSync, on: true)` land before
/// `settings_changed` is delivered, a wake running under the prior scope (`skips.hidden = true`)
/// may lawfully drop `MobileSync` before a stop. `check_reopen` must accept `after` missing the
/// hidden row under the undelivered prior scope while still rejecting `after` missing an unhidden
/// sibling row, and once `settings_changed` clears `prior_scopes` it must reject dropping the
/// hidden row too (V5 seed 6289).
#[test]
fn check_reopen_allows_row_dropped_under_undelivered_prior_scope() {
    let generator = Generator::new(6289);
    let mut model = world_for(&generator);
    model.scope.skips.hidden = true;
    let path = |names: &[&str]| -> Rel { names.iter().map(|name| Name::new(name)).collect() };
    let mut fake = Fake::new(6289);
    let keys = fake_of(&model, &mut fake.disk);
    let scope_now = Rc::new(RefCell::new(model.scope.clone()));
    let mut w = World {
        scope_now,
        history: History::at_rest(&model),
        model,
        events: Vec::new(),
        windows: Windows::default(),
        keys,
        since_quiet: Versions::default(),
        closed: Vec::new(),
        shut_since: HashSet::new(),
        failure: None,
        log: Vec::new(),
        history_log: Vec::new(),
        applied: 0,
        step: 1,
        order: Vec::new(),
        in_burst: false,
        reopen_before: None,
        stopped_rows: None,
        bounds: generator.bounds,
        shown_since_rest: HashSet::new(),
        shown_while_unadmitted: HashSet::new(),
        roots_left: Vec::new(),
        skips_off: false,
        hidden_since_rest: Vec::new(),
        returned_at: HashMap::new(),
        roots_added: Vec::new(),
        prior_scopes: Vec::new(),
        notify: Notify::default(),
        owed: None,
        held: HashMap::new(),
        failed_row: None,
        rest_windows: Vec::new(),
        search: Rc::new(RefCell::new(None)),
        rng: flashrail_match::reference::generator::Rng::new(6289),
        stats: Stats::default(),
        wakes: 0,
        listed: HashMap::new(),
        linked_writes: Vec::new(),
        link_rows: HashSet::new(),
        folder_moves: HashMap::new(),
        moved_now: Vec::new(),
        unpointed: HashMap::new(),
        placeholder_rows: HashSet::new(),
    };
    let mut disk = fake.disk;
    w.take_entries();
    let now = 1_800_000_000u32;
    let mut apply_one = |w: &mut World, kind: OpKind, action: Action, at: u32| {
        let op = Op {
            kind,
            actions: vec![action],
            platform: Vec::new(),
            point: None,
            classes: Vec::new(),
            reused: false,
        };
        w.apply(0, &op, &mut disk, at);
        w.history.changed([Reach::All]);
        w.history.observe(&w.model);
    };
    apply_one(
        &mut w,
        OpKind::CreateFolder,
        Action::Create {
            unit: 1,
            parent: Vec::new(),
            name: Name::new("Box"),
            kind: Kind::Folder,
            kib: 0,
            hidden: false,
            content: Vec::new(),
        },
        now,
    );
    apply_one(
        &mut w,
        OpKind::CreateFolder,
        Action::Create {
            unit: 1,
            parent: path(&["Box"]),
            name: Name::new("MobileSync"),
            kind: Kind::Folder,
            kib: 0,
            hidden: false,
            content: Vec::new(),
        },
        now + 1,
    );
    apply_one(
        &mut w,
        OpKind::CreateFile,
        Action::Create {
            unit: 1,
            parent: path(&["Box"]),
            name: Name::new("keep.dat"),
            kind: Kind::File,
            kib: 7,
            hidden: false,
            content: Vec::new(),
        },
        now + 2,
    );
    let before = w.model.entries();
    assert!(
        before.iter().any(|r| r.path == "D:\\Box\\MobileSync"),
        "precondition: before has D:\\Box\\MobileSync"
    );
    assert!(
        before.iter().any(|r| r.path == "D:\\Box\\keep.dat"),
        "precondition: before has D:\\Box\\keep.dat"
    );

    // Flip `skips.hidden` OFF (sets `notify.settings = true`, records prior scope with
    // `skips.hidden = true`) and hide `MobileSync` in the same burst before `settings_changed`.
    apply_one(
        &mut w,
        OpKind::SkipFlip,
        Action::Skip {
            which: model::Skip::Hidden,
            on: false,
        },
        now + 10,
    );
    apply_one(
        &mut w,
        OpKind::Hide,
        Action::Hidden {
            unit: 1,
            path: path(&["Box", "MobileSync"]),
            on: true,
        },
        now + 11,
    );
    assert!(w.notify.settings, "precondition: settings not yet delivered");
    // A publish while `notify.settings` is still pending must keep `prior_scopes`.
    w.shown(&before);
    assert!(
        !w.prior_scopes.is_empty(),
        "shown cleared prior_scopes while notify.settings was still pending"
    );

    // 1. Dropping hidden `MobileSync` under the undelivered prior scope must PASS `check_reopen`.
    let after_missing_hidden: Vec<Row> = before
        .iter()
        .filter(|r| r.path != "D:\\Box\\MobileSync")
        .cloned()
        .collect();
    w.check_reopen(&before, &after_missing_hidden);
    assert!(
        w.failure.is_none(),
        "check_reopen rejected hidden row dropped under undelivered prior scope: {:?}",
        w.failure
    );

    // 2. Dropping unhidden sibling `keep.dat` must still FAIL `check_reopen`.
    let after_missing_unhidden: Vec<Row> = before
        .iter()
        .filter(|r| r.path != "D:\\Box\\keep.dat")
        .cloned()
        .collect();
    w.check_reopen(&before, &after_missing_unhidden);
    assert!(
        w.failure.is_some(),
        "check_reopen failed to reject missing unhidden sibling row"
    );
    w.failure = None;

    // 3. Once `settings_changed` has been delivered (`notify.settings = false`) and a publish
    //    succeeds (`shown`), `prior_scopes` clears and dropping `MobileSync` must FAIL.
    w.notify.settings = false;
    w.shown(&before);
    w.check_reopen(&before, &after_missing_hidden);
    assert!(
        w.failure.is_some(),
        "check_reopen allowed dropping hidden row after prior_scopes cleared"
    );
}

/// A write through a link name today's walk cannot spell (an unpaired surrogate, as the
/// generator's `ha\u{d8xx}lf` names) is noted as a linked write through a name the model does not
/// admit (seeds 11, 42, 97, 147, 206, 223, 249 and 272).
#[test]
fn a_write_through_a_link_name_with_an_unpaired_surrogate_is_noted() {
    let generator = Generator::new(0);
    let mut model = world_for(&generator);
    let path = |names: &[&str]| -> Rel { names.iter().map(|name| Name::new(name)).collect() };
    let mut odd: Vec<u16> = "ha".encode_utf16().collect();
    odd.push(0xD940);
    odd.extend("lf".encode_utf16());
    let link = Action::Link {
        unit: 0,
        from: path(&["Users", "me", "Documents", "report final.docx"]),
        parent: path(&["Users", "me", "Documents"]),
        name: Name::from_units(odd.clone()),
    };
    model.apply(&link, 1).expect("the model takes it");
    let mut through = path(&["Users", "me", "Documents"]);
    through.push(Name::from_units(odd));
    let write = Action::Write {
        unit: 0,
        path: through,
        kib: 7,
    };
    let noted = linked_write(&model, &write);
    assert!(
        noted
            .as_ref()
            .is_some_and(|(_, _, written)| !admits_path(&model, 0, written)),
        "a write through a link name with an unpaired surrogate is not noted as one through a name the model does not admit: {noted:?}"
    );
}

/// The keys of the folders listed since the fake's log began, in order.
fn listed_keys(fake: &Fake) -> Vec<FolderKey> {
    fake.calls
        .as_ref()
        .expect("the calls")
        .iter()
        .filter_map(|call| match call {
            Called::List { key, .. } => *key,
            _ => None,
        })
        .collect()
}

/// The wide seed class (D223 (b)) against the real index: folders of 65,536, 131,072 and 71,172
/// entries from the start, edited, on the same three seeds.
#[test]
#[ignore = "the wide seed class: release, through build-slot"]
fn index_equals_model_real_wide() {
    let _machine = MACHINE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    for entries in WIDE_CLASS {
        for seed in 0..3 {
            let began = Instant::now();
            let mut config = Config::of(());
            config.wide = Some(entries);
            let ran = run::<Real>(seed, 8, &config);
            if let Some(failure) = ran.failure {
                panic!("{entries} entries: {failure}");
            }
            println!(
                "BENCH index_equals_model_real_wide entries={entries} seed={seed} steps=8 wall {:.2} s",
                began.elapsed().as_secs_f64()
            );
        }
    }
}

/// The runs of `seeds` against the model, each held to every count the harness keeps.
fn equals_model<I: IndexUnderTest>(
    seeds: std::ops::Range<u64>,
    steps: u64,
    config: &Config<I::Config>,
    name: &str,
) where
    I::Config: Sync,
{
    let machine = MACHINE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let began = Instant::now();
    let runs = seeds_from::<I>(seeds.clone(), steps, config);
    let took = began.elapsed().as_secs_f64();
    drop(machine);
    let count = seeds.end - seeds.start;
    let mut wakes = 0;
    let mut crashes = 0;
    let mut stats = Stats::default();
    let mut points: BTreeMap<FakePoint, u32> = BTreeMap::new();
    let mut drained = 0;
    for run in &runs {
        if let Some(failure) = &run.failure {
            let times = TIMES.with(|times| *times.borrow());
            panic!(
                "{failure}\nafter {took:.1} s: observe, in-step, rest, wakes, generator {times:?}"
            );
        }
        wakes += run.wakes;
        crashes += run.crashes.len();
        stats.rests += run.stats.rests;
        stats.quiet += run.stats.quiet;
        stats.queries += run.stats.queries;
        stats.drawn += run.stats.drawn;
        stats.steps += run.stats.steps;
        stats.pairs += run.stats.pairs;
        stats.links += run.stats.links;
        stats.placeholders += run.stats.placeholders;
        stats.away += run.stats.away;
        stats.rescoped += run.stats.rescoped;
        stats.unhidden += run.stats.unhidden;
        stats.most_busy = stats.most_busy.max(run.stats.most_busy);
        for (kind, count) in &run.stats.applied {
            *stats.applied.entry(*kind).or_default() += count;
        }
        for (kind, count) in &run.points {
            *points.entry(*kind).or_default() += count;
        }
        drained += run.drained;
        // Only the toy answers through the model; any other index is asked every drawn query.
        if !run.through {
            assert_eq!(
                run.stats.queries, run.stats.drawn,
                "a rest asked fewer queries than it drew"
            );
            assert!(
                run.stats.drawn >= 40 * run.stats.rests,
                "a rest drew fewer than 40 queries"
            );
        }
        // A quiet step at most 10 steps after the last (D227), the first rest included.
        assert!(
            run.stats.widest_quiet_gap <= QUIET_EVERY,
            "{} steps between two quiet steps",
            run.stats.widest_quiet_gap
        );
    }
    let times = TIMES.with(|times| *times.borrow());
    println!(
        "INDEX_EQUALS_MODEL {name} seeds={count} steps={steps} wakes={wakes} crashes={crashes} rests={} queries={} (observe {:.1}, in-step checks {:.1}, rest checks {:.1}, wakes {:.1} including observe, generator {:.1})",
        stats.rests, stats.queries, times[0], times[1], times[2], times[3], times[4]
    );
    println!(
        "INDEX_EQUALS_MODEL quiet rests {} of {}; steps ending with a name pair {}; most folders busy at once {}; rows the link allowance took {}; rows the placeholder allowance took {}; allowances kept for units away {}; rows a first publish read again after a scope change {}; rows a first publish showed again within a path the scope hid {}",
        stats.quiet,
        stats.steps,
        stats.pairs,
        stats.most_busy,
        stats.links,
        stats.placeholders,
        stats.away,
        stats.rescoped,
        stats.unhidden
    );
    println!(
        "INDEX_EQUALS_MODEL operations applied whole by kind {:?}",
        stats.applied
    );
    println!(
        "INDEX_EQUALS_MODEL points the index reached by kind {points:?}; drained at rest {drained}"
    );
    // The seed's bounds reach the index (card F1.1b's code check, M7): the jobs a real index's
    // tiny seeds start on their own (by the names in the store's log, never the index's word)
    // far outnumber the full seeds', whose bounds a harness world never reaches.
    if runs.iter().any(|run| !run.through) && count >= 20 {
        let (mut tiny, mut full) = (0, 0);
        for (at, run) in runs.iter().enumerate() {
            if (seeds.start + at as u64) % 2 == 0 {
                tiny += run.rewrites;
            } else {
                full += run.rewrites;
            }
        }
        let rewrites = |even: bool| -> usize {
            runs.iter()
                .enumerate()
                .filter(|(at, _)| ((seeds.start + *at as u64) % 2 == 0) == even)
                .map(|(_, run)| run.bound_rewrites)
                .sum()
        };
        println!(
            "INDEX_EQUALS_MODEL jobs made: tiny seeds {tiny}, full seeds {full}; rewrites alone: tiny {}, full {}",
            rewrites(true),
            rewrites(false)
        );
        // Measured 2.5 times over 20 seeds; a job asked for whose first write a full disk or a
        // scanner put off to a later step counts on both sides.
        assert!(
            tiny * 5 > full * 8,
            "the tiny seeds made {tiny} jobs against the full seeds' {full}: the bounds did not reach the index"
        );
    }
    let busiest = BUSIEST.with(std::cell::Cell::get);
    // D228 (a): 60 s of the busiest thread in either profile.
    let budget = 60.0;
    println!(
        "BENCH {name} wall {took:.2} s, busiest thread {busiest:.2} s on a processor, budget {budget} s: {}",
        if busiest <= budget { "ok" } else { "FAIL" }
    );
    let short: Vec<String> = FakePoint::KINDS
        .iter()
        .filter(|kind| points.get(kind).copied().unwrap_or(0) < 100)
        .map(|kind| format!("{kind:?} {}", points.get(kind).copied().unwrap_or(0)))
        .collect();
    assert!(
        short.is_empty(),
        "point kinds the index reached fewer than 100 times in 100 seeds: {short:?}"
    );
    // Every kind of operation applied whole at least 100 times, by the harness's own count
    // (card F1.1c, m9). An in-page error needs a range the index registered for a mapped view,
    // and the toy maps nothing, so it is held to this only for an index that registered one.
    let mapped = runs.iter().any(|run| run.registered > 0);
    // A switch flips only in a run whose generator draws the switches (D332, `Generator.skips`,
    // the real index's runs); one that does is held to it as to any other kind.
    let switched = stats.applied.contains_key(&OpKind::SkipFlip);
    let few: Vec<String> = OpKind::ALL
        .iter()
        .filter(|kind| mapped || **kind != OpKind::InPageError)
        .filter(|kind| switched || **kind != OpKind::SkipFlip)
        .filter(|kind| stats.applied.get(kind).copied().unwrap_or(0) < 100)
        .map(|kind| format!("{kind:?} {}", stats.applied.get(kind).copied().unwrap_or(0)))
        .collect();
    assert!(
        few.is_empty(),
        "operation kinds applied whole fewer than 100 times in 100 seeds: {few:?}"
    );
}

/// An index that does not answer through the model is asked every drawn query at every rest.
#[test]
fn a_real_index_is_asked_every_query() {
    let runs = every_seed::<Opaque<Toy>>(3, 40, &Config::of(Flaw::None));
    for run in runs {
        if let Some(failure) = run.failure {
            panic!("{failure}");
        }
        assert!(run.stats.rests > 1);
        assert_eq!(run.stats.queries, run.stats.drawn);
        assert!(run.stats.drawn >= 40 * run.stats.rests);
    }
}

/// Asserts that `config`'s toy is red within `seeds` seeds through `check`: the first line of
/// its failure names the check it is meant to reach, so a flaw that another route catches
/// first cannot stand in for it (card F1.1c, M11).
fn red_through(seeds: u64, config: &Config<Flaw>, check: &str) {
    let Some((seed, failure)) = red_within(seeds, 200, config) else {
        panic!("{:?} passed {seeds} seeds", config.index);
    };
    let first = failure.lines().next().unwrap_or("");
    assert!(
        first.contains(check),
        "{:?} went red at seed {seed} through a check other than {check:?}: {first}",
        config.index
    );
}

/// Asserts that `config`'s toy is green over 20 seeds.
fn green_over_20(config: &Config<Flaw>, why: &str) {
    let green = red_within(20, 200, config);
    assert!(
        green.is_none(),
        "{:?} is red {why}: {:?}",
        config.index,
        green.map(|(_, failure)| failure)
    );
}

/// The toy answering from the previous batch's crawl is red within 5 seeds; each toy that
/// breaks one window rule is red within 20, each through the check it is meant to reach.
#[test]
fn harness_catches_each_window_breach() {
    red_through(5, &Config::of(Flaw::PreviousStep), "at a quiet rest");
    for (flaw, check) in [
        (Flaw::KeepsStale, "at a quiet rest"),
        (Flaw::DropsUntouched, "at a quiet rest"),
        (
            Flaw::WrongFacts,
            "a row the model never had since the last quiet rest",
        ),
        (Flaw::AnswersAbsent, "at a quiet rest"),
    ] {
        red_through(20, &Config::of(flaw), check);
    }
}

/// Each toy flaw for the rules cards F1.1b and F1.1c added is red within 20 seeds through the
/// check it is meant to reach, and green over the same seeds with the fake behaviour or the
/// harness rule that reaches it turned off: a moved folder under both parents and the dead bit
/// ignored below a busy folder (reached only through busy folders); a publish, or its removals,
/// ahead of its flush (only through stops and a full disk); a job that waits on nothing (only
/// through waking the index when nothing happened, as F1.1b's harness did); a journal gap
/// ignored (only through gaps); and a wake that goes on after its store stopped (only through
/// stops).
#[test]
fn harness_catches_each_new_rule() {
    let off = |flaw: Flaw| {
        let mut config = Config::of(flaw);
        match flaw {
            Flaw::PublishBeforeFlush | Flaw::DeleteBeforeFlush => {
                config.stops = false;
                config.fills = false;
            }
            Flaw::GoesOnAfterStop | Flaw::NoSweepAfterPowerLoss => config.stops = false,
            Flaw::JobWithoutDeadline => config.wake_always = true,
            Flaw::IgnoresJournalGap => config.gaps = false,
            _ => config.holds_busy = false,
        }
        config
    };
    for (flaw, check) in [
        (Flaw::MovedUnderBoth, "a folder answers at two paths"),
        (Flaw::DeadBitBelowBusy, "at a quiet rest"),
        (
            Flaw::PublishBeforeFlush,
            "the first publish after a stop lost a row",
        ),
        (
            Flaw::DeleteBeforeFlush,
            "the first publish after a stop shows a row the last publish had removed",
        ),
        (Flaw::JobWithoutDeadline, "the index waits on nothing"),
        (Flaw::IgnoresJournalGap, "at a quiet rest"),
        (
            Flaw::GoesOnAfterStop,
            "the index went on after its store stopped",
        ),
        (
            Flaw::NoSweepAfterPowerLoss,
            "at a quiet rest, delete-on-close files made before the last stop are still there",
        ),
    ] {
        red_through(20, &Config::of(flaw), check);
        green_over_20(&off(flaw), "with what reaches it turned off");
    }
}

thread_local! {
    /// The bounds each open of a `Bounded` index was handed, in order.
    static OPENED_WITH: RefCell<Vec<Bounds>> = const { RefCell::new(Vec::new()) };
}

/// An index that notes the bounds its every open is handed.
struct Bounded<I>(I);

impl<I: IndexUnderTest> IndexUnderTest for Bounded<I> {
    type Config = I::Config;
    const SWITCHES: bool = I::SWITCHES;

    fn open(
        fake: &mut Fake,
        owner: u32,
        settings: Rc<RefCell<Scope>>,
        bounds: Bounds,
        config: &Self::Config,
    ) -> Result<Self, StoreError> {
        OPENED_WITH.with(|opened| opened.borrow_mut().push(bounds));
        I::open(fake, owner, settings, bounds, config).map(Bounded)
    }
    fn wake(&mut self, fake: &mut Fake) -> Woke {
        self.0.wake(fake)
    }
    fn summon(&mut self, fake: &mut Fake) {
        self.0.summon(fake)
    }
    fn hide(&mut self, fake: &mut Fake) {
        self.0.hide(fake)
    }
    fn settings_changed(&mut self, fake: &mut Fake) {
        self.0.settings_changed(fake)
    }
    fn volumes_changed(&mut self, fake: &mut Fake) {
        self.0.volumes_changed(fake)
    }
    fn power_changed(&mut self, fake: &mut Fake) {
        self.0.power_changed(fake)
    }
    fn search(&self) -> Rc<dyn Search> {
        self.0.search()
    }
    fn start(&mut self, job: Job) {
        self.0.start(job)
    }
    fn abandon(&mut self, fake: &mut Fake) {
        self.0.abandon(fake)
    }
    fn file(&self, role: Held) -> Option<String> {
        self.0.file(role)
    }
    fn next_deadline(&self, fake: &Fake) -> Option<u64> {
        self.0.next_deadline(fake)
    }
    fn job_steps(&self) -> JobSteps {
        self.0.job_steps()
    }
    fn settled(&self) -> bool {
        self.0.settled()
    }
    fn answers_through_the_model(&self) -> bool {
        self.0.answers_through_the_model()
    }
    fn explain(&self, store: &dyn Storage, row: &Row) -> String {
        self.0.explain(store, row)
    }
    fn store_check(&self, store: &dyn Storage) -> Result<(), String> {
        self.0.store_check(store)
    }
    fn durable_cursor(&self, unit: UnitId) -> Option<Cursor> {
        self.0.durable_cursor(unit)
    }
}

/// Every open of a seed hands the index that seed's bounds, tiny on the even seeds and full on
/// the odd (design 11.4; card F1.1b's code check, M7), crash reopens and second processes
/// included. That the real index's tiny seeds reach their bounds is held by
/// `index_equals_model_real`'s counts from the store's log.
#[test]
fn bounds_reach_the_index() {
    for seed in 0..6u64 {
        OPENED_WITH.with(|opened| opened.borrow_mut().clear());
        let ran = run::<Bounded<Toy>>(seed, 40, &Config::of(Flaw::None));
        if let Some(failure) = ran.failure {
            panic!("{failure}");
        }
        let want = Generator::new(seed).bounds;
        let opened = OPENED_WITH.with(|opened| opened.borrow().clone());
        assert!(!opened.is_empty(), "seed {seed}: never opened");
        assert!(
            opened.iter().all(|bounds| *bounds == want),
            "seed {seed}: opened with {opened:?}, its bounds are {want:?}"
        );
    }
}

/// Each toy flaw that only a rule card F1.1c tightened can catch is red within 20 seeds
/// through that rule: an open that publishes nothing (M3), a start that loses commits, seen
/// with stops and a full disk off so that only the restart after access regained reaches it
/// (M2), a wrong `demoted` bit (m3), an excluded folder's own row (m10). Every run opens, and
/// demotion and exclusions cannot be turned off, so none has a green run; the record holds the
/// sabotage of each rule instead.
#[test]
fn harness_catches_each_tightened_rule() {
    let mut restarts_only = Config::of(Flaw::StartsFromBase);
    restarts_only.stops = false;
    restarts_only.fills = false;
    for (config, check) in [
        (
            Config::of(Flaw::OpensSilent),
            "the index opened without publishing its durable state",
        ),
        // Since roots are added anywhere, a row the base held and a commit removed can come back
        // in the first publish before one it lost is found: either is that publish's check.
        (restarts_only, "the first publish after a stop"),
        (
            Config::of(Flaw::WrongDemoted),
            "a row the model never had since the last quiet rest",
        ),
        (
            Config::of(Flaw::AnswersExcludedFolder),
            "a row below a path excluded or refused since the last quiet rest",
        ),
    ] {
        red_through(20, &config, check);
    }
}

/// A toy whose retries ride only summons, as the design allows, is green over 100 seeds: the
/// harness summons at every rest where a hold ends, space returns or a scanner lets go, a quiet
/// step's included (card F1.1c, M4).
#[test]
fn retries_ride_only_summons() {
    let runs = every_seed::<Toy>(100, 200, &Config::of(Flaw::RetriesOnSummon));
    for run in runs {
        if let Some(failure) = run.failure {
            panic!("{failure}");
        }
    }
}

/// Each toy that gets an order wrong is red within 20 seeds through its point alone (every
/// other kind applied at once), and green over the same seeds with every point applied at once:
/// so its point is what reaches it.
#[test]
fn in_step_points_reach_the_index() {
    for (flaw, point) in [
        (Flaw::ListsBeforeRecords, FakePoint::AfterRecordRead(0)),
        (Flaw::ListsBeforeArm, FakePoint::ListThenArm),
        (Flaw::NoStamp, FakePoint::CrawlListingThenAppend),
    ] {
        let mut alone = Config::of(flaw);
        alone.ignoring = all_points_but(Some(point));
        red_through(20, &alone, "at a quiet rest");
        // `NoStamp` reddens with every point applied at once too (seed 19 step 7): the toy lists
        // a folder more than once a wake, and its compare crawl's held listing copies the
        // folder's rules from before the wake, which `NoStamp` appends however old (measured
        // over this case's runs: 15,789 held listings older than a later one of the same folder
        // in the same wake, 219 of them differing, 204 in their rule files alone). Its point is
        // shown to reach it, not to be all that does; the green leg stays dropped (D334).
        if flaw == Flaw::NoStamp {
            continue;
        }
        let mut none = Config::of(flaw);
        none.ignoring = all_points_but(None);
        green_over_20(&none, "with every point applied at once");
    }
}

/// Where the crash points of a set of runs reached: every write site of the toy was stopped at
/// in a real crash; in the survey, the first, a middle and the last write of a wake with at
/// least 32 writes were each drawn; every step of each job had an operation land on it.
fn crash_coverage(crashed: &[Run], surveyed: &[Run]) -> Result<(), String> {
    let mut sites = BTreeSet::new();
    let mut stopped = BTreeSet::new();
    for run in crashed {
        if let Some(failure) = &run.failure {
            return Err(failure.clone());
        }
        sites.extend(run.sites.iter().copied());
        stopped.extend(run.crashes.iter().copied());
    }
    let never: Vec<&&str> = sites
        .iter()
        .filter(|site| !stopped.contains(*site))
        .collect();
    if !never.is_empty() {
        return Err(format!(
            "write sites never a crash point: {never:?} (crashed at {stopped:?})"
        ));
    }
    if sites.len() < 10 {
        return Err(format!("only {} write sites: {sites:?}", sites.len()));
    }
    let (mut first, mut middle, mut last) = (0, 0, 0);
    let mut jobs: BTreeMap<FakePoint, u32> = BTreeMap::new();
    for run in surveyed {
        for &(at, writes) in &run.survey {
            if writes < 32 {
                continue;
            }
            first += u32::from(at == 0);
            middle += u32::from(writes / 3 <= at && at < 2 * writes / 3);
            last += u32::from(at + 1 == writes);
        }
        for (point, count) in &run.points_exact {
            *jobs.entry(*point).or_default() += count;
        }
    }
    println!("CRASH_POINTS ordinals in wakes of 32 writes or more: first {first}, middle {middle}, last {last}");
    if first == 0 || middle == 0 || last == 0 {
        return Err(format!(
            "crash ordinals missed a part of the long wakes: first {first}, middle {middle}, last {last}"
        ));
    }
    let mut missed = Vec::new();
    for (kind, steps) in [
        (FakePoint::InsideRebuild as fn(u32) -> FakePoint, 3),
        (FakePoint::InsideSwitch, 3),
        (FakePoint::InsideRewrite, 3),
    ] {
        for step in 0..steps {
            if jobs.get(&kind(step)).copied().unwrap_or(0) == 0 {
                missed.push(kind(step));
            }
        }
    }
    println!("CRASH_POINTS job steps reached {jobs:?}");
    if !missed.is_empty() {
        return Err(format!("job steps no operation landed on: {missed:?}"));
    }
    Ok(())
}

fn surveyed(skips: Option<StoreKind>) -> (Vec<Run>, Vec<Run>) {
    let mut crashing = Config::of(Flaw::None);
    crashing.skips = skips;
    let crashed = every_seed::<Toy>(100, 200, &crashing);
    let mut survey = Config::of(Flaw::None);
    survey.survey = true;
    let surveyed = every_seed::<Toy>(50, 200, &survey);
    (crashed, surveyed)
}

/// Every write, flush, rename and delete site of the toy is a crash point at least once in 100
/// seeds (a quiet step every 10 leaves fewer jobs than 50 seeds once had); the crash ordinals
/// reach the first, the middle and the last write of long wakes, and
/// every step of each job (card F1.1b, M7).
#[test]
fn crash_points_reach_every_write() {
    let (crashed, survey) = surveyed(None);
    crash_coverage(&crashed, &survey).unwrap();
}

/// Renames never a crash point: the coverage check goes red.
#[test]
fn sabotage_crashes_skip_renames() {
    let (crashed, survey) = surveyed(Some(StoreKind::Rename));
    assert!(
        crash_coverage(&crashed, &survey).is_err(),
        "renames never a crash point left the coverage check green"
    );
}

/// The windows at every step's rest, rebuilt from the generator, the model and the fake disk
/// with no index at all, equal the harness's; the regained windows a start ends are compared by
/// what opened them.
#[test]
fn windows_come_from_the_model() {
    let mut checks = 0;
    let runs = every_seed::<Toy>(10, 200, &Config::of(Flaw::None));
    for (seed, run) in runs.iter().enumerate() {
        if let Some(failure) = &run.failure {
            panic!("{failure}");
        }
        let (rebuilt, regained) = windows_without_an_index(seed as u64, run);
        let without_regained = |windows: &[Window]| -> Vec<Window> {
            windows
                .iter()
                .filter(|window| !matches!(window, Window::Regained { .. }))
                .cloned()
                .collect()
        };
        assert_eq!(rebuilt.len(), run.rest_windows.len(), "seed {seed}: steps");
        for ((step, want), (_, got)) in run.rest_windows.iter().zip(&rebuilt) {
            assert_eq!(
                without_regained(want),
                without_regained(got),
                "seed {seed}: the windows at step {step}'s rest differ"
            );
            checks += 1;
        }
        assert_eq!(
            run.regained, regained,
            "seed {seed}: the regained windows opened differ"
        );
        assert!(
            run.rest_windows.iter().any(|(_, windows)| windows
                .iter()
                .any(|window| matches!(window, Window::Busy { .. }))),
            "seed {seed}: no busy window"
        );
    }
    assert!(checks >= 2_000, "only {checks} rests compared");
}

/// The wide seed class (D223 (b)): folders of 65,536, 131,072 and 71,172 entries, edited, every
/// width on the same three seeds, so a width's time differs from another's by the width alone
/// and never by a seed's path (D228 (b)). Each run prints its slowest operation. The times are
/// bench lines, never asserts.
#[test]
#[ignore = "the wide seed class: release, through build-slot"]
fn index_equals_model_wide() {
    // The machine to itself, as every other test's seeds have it, so no width's time carries
    // another test's load.
    let _machine = MACHINE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut by_width = Vec::new();
    for entries in WIDE_CLASS {
        let mut total = 0.0;
        for seed in 0..3 {
            let began = Instant::now();
            let mut config = Config::of(Flaw::None);
            config.wide = Some(entries);
            let ran = run::<Toy>(seed, 8, &config);
            if let Some(failure) = ran.failure {
                panic!("{entries} entries: {failure}");
            }
            let took = began.elapsed().as_secs_f64();
            total += took;
            let (secs, kind, actions) = ran.stats.slowest;
            println!(
                "BENCH index_equals_model_wide entries={entries} seed={seed} steps=8 wall {took:.2} s, slowest operation {kind:?} of {actions} actions {secs:.2} s"
            );
        }
        by_width.push((entries, total));
    }
    let of = |width: u32| {
        by_width
            .iter()
            .find(|(entries, _)| *entries == width)
            .map_or(0.0, |(_, total)| *total)
    };
    println!(
        "BENCH index_equals_model_wide on the same seeds: 65536 entries {:.2} s, 131072 entries {:.2} s, 71172 entries {:.2} s: {}",
        of(65_536),
        of(131_072),
        of(71_172),
        if of(65_536) <= of(131_072) { "ok" } else { "FAIL" }
    );
}
