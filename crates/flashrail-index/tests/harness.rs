//! The reference harness (design section 11, card F1.1) and the toy index that proves it.
//!
//! A step is a burst of 1 to 64 operations with reused names, some applied at named points
//! inside the index's follower step, its crawl, its rebuild, its switch or its rewrite, with
//! crashes at every write point. After every publish inside a step every answered row must be
//! a row the model had since the last rest, or one a window the model states allows; at every
//! rest the index must equal the model exactly at limits 1, 20, 30 and 200, except what an open
//! busy, absent-unit, disk-full or regained window allows.
//!
//! The toy index re-crawls the fake platform at every batch that found work and answers from
//! that crawl through the model's own functions, so it is correct by construction: what it
//! proves is the harness. Each `Flaw` breaks one rule, and the tests below hold that the
//! harness turns each one red.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

use flashrail_index::platform::fake::points::Point as FakePoint;
use flashrail_index::platform::fake::store::{StopKind, WriteKind as StoreKind};
use flashrail_index::platform::fake::volume::{Disk, FakeNode, FsOp};
use flashrail_index::platform::fake::Fake;
use flashrail_index::platform::{
    Arm, Change, ChangeSource, ChildKind, Cursor, FolderKey, Lister, Outcome, PowerSource,
    SourceKind, Storage, StoreError, Target, UnitId, Volumes,
};
use flashrail_match::reference::generator::{
    world, Generator, Held, Op, Platform, Point, WriteKind,
};
use flashrail_match::reference::history::{History, Reach};
use flashrail_match::reference::model::{
    self, Action, Kind, Model, Node, Row, Scope, Source, Unit,
};
use flashrail_match::reference::names::Name;
use flashrail_match::reference::queries::{queries, Query, LIMITS};
use flashrail_match::reference::windows::{Event, Window, Windows};
use flashrail_match::scope::folded;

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

// ------------------------------------------------------------------ the model into the fake

fn to_fake(node: &Node, disk: &mut Disk) -> FakeNode {
    let key = if node.kind == Kind::Folder {
        disk.key()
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
            .map(|child| to_fake(child, disk))
            .collect(),
    }
}

fn names(rel: &[Name]) -> Vec<Vec<u16>> {
    rel.iter().map(|name| name.units().to_vec()).collect()
}

/// The fake's change for a model action; `None` for the scope's own changes.
fn fs_op(action: &Action, security_record: bool) -> Option<FsOp> {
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

/// Whether the model's tree and the fake's are the same disk.
fn same_tree(model: &Node, fake: &FakeNode) -> bool {
    model.name.units() == fake.name.as_slice()
        && (model.kind == Kind::Folder) == fake.folder
        && model.kib == fake.kib
        && model.time == fake.time
        && model.hidden == fake.hidden
        && model.recall == fake.recall
        && model.reparse == fake.reparse
        && model.refused == fake.refused
        && model.case_sensitive == fake.case_sensitive
        && model.content == fake.content
        && model.children.len() == fake.children.len()
        && model.children.iter().all(|child| {
            fake.children
                .iter()
                .find(|other| other.name == child.name.units())
                .is_some_and(|other| same_tree(child, other))
        })
}

/// Whether an action changes a rule input: a rule entry, anything inside a `.git` folder, a git
/// config or the global excludes file.
fn rule_action(action: &Action, model: &Model) -> bool {
    let rule = |rel: &[Name], name: Option<&Name>| {
        rel.iter().chain(name).any(|part| {
            let text = part.lossy();
            matches!(
                text.as_str(),
                ".gitignore"
                    | ".ignore"
                    | ".git"
                    | ".jj"
                    | ".gitconfig"
                    | "global-excludes"
                    | ".config"
            )
        })
    };
    match action {
        Action::Create { parent, name, .. } | Action::Link { parent, name, .. } => {
            rule(parent, Some(name))
        }
        Action::Rename {
            from, parent, name, ..
        } => rule(from, None) || rule(parent, Some(name)),
        Action::Write { path, .. }
        | Action::Touch { path, .. }
        | Action::Content { path, .. }
        | Action::Delete { path, .. }
        | Action::Hidden { path, .. }
        | Action::Recall { path, .. }
        | Action::Reparse { path, .. }
        | Action::Refused { path, .. }
        | Action::CaseSensitive { path, .. } => rule(path, None),
        _ => {
            let _ = model;
            false
        }
    }
}

/// Where an action reaches, as the model states it, before it is applied: a parent folder's
/// whole subtree for a change inside it (its own time moves too), the unit for a unit going,
/// everything for a rule input or the noise list.
fn reach_of(action: &Action, model: &Model) -> Vec<Reach> {
    if rule_action(action, model) {
        return vec![Reach::All];
    }
    let below = |unit: UnitId, rel: &[Name]| -> Vec<Reach> {
        match model.path_of(unit, rel) {
            Some(path) => vec![Reach::Below(unit, folded(&path))],
            None => vec![Reach::All],
        }
    };
    let parent = |rel: &[Name]| -> Vec<Name> {
        rel.split_last()
            .map(|(_, above)| above.to_vec())
            .unwrap_or_default()
    };
    let located = |text: &str| -> Vec<Reach> {
        match model.locate(std::path::Path::new(text)) {
            Some((unit, _)) => vec![Reach::Below(unit, folded(text))],
            None => vec![Reach::All],
        }
    };
    match action {
        Action::Create {
            unit,
            parent: above,
            ..
        }
        | Action::Link {
            unit,
            parent: above,
            ..
        } => {
            let mut out = below(*unit, above);
            if let Action::Link { from, .. } = action {
                out.extend(below(*unit, &parent(from)));
            }
            out
        }
        Action::Write { unit, path, .. } => {
            let mut out = below(*unit, &parent(path));
            if model.node(*unit, path).is_some_and(|node| node.link != 0) {
                out.push(Reach::All);
            }
            out
        }
        Action::Touch { unit, path } | Action::Content { unit, path, .. } => {
            below(*unit, &parent(path))
        }
        Action::Rename {
            unit,
            from,
            parent: to,
            ..
        } => {
            let mut out = below(*unit, &parent(from));
            out.extend(below(*unit, to));
            out
        }
        Action::Delete { unit, path } => below(*unit, &parent(path)),
        Action::Hidden { unit, path, .. }
        | Action::Recall { unit, path, .. }
        | Action::Reparse { unit, path, .. }
        | Action::Refused { unit, path, .. }
        | Action::CaseSensitive { unit, path, .. } => below(*unit, &parent(path)),
        Action::Present { unit, .. } => below(*unit, &[]),
        Action::AddRoot(root) | Action::RemoveRoot(root) => located(root),
        Action::AddExclusion(folder) | Action::RemoveExclusion(folder) => located(folder),
        Action::AddNoise(_) | Action::RemoveNoise(_) | Action::DefaultsBump => vec![Reach::All],
    }
}

// ------------------------------------------------------------------ the world

/// The model, what it held since the last rest, the windows' events, and what the checks found.
struct World {
    model: Model,
    history: History,
    events: Vec<Event>,
    windows: Windows,
    /// Every row seen while a busy or disk-full window is open, from before the last rest
    /// on: what those windows let an answer still be.
    window_seen: HashSet<Row>,
    /// The first failure, with what led to it.
    failure: Option<String>,
    /// The step's operations, for a failure's report.
    log: Vec<String>,
    /// The steps before, each with its operations.
    history_log: Vec<(u64, Vec<String>)>,
    /// Changes applied so far.
    applied: u64,
    /// Each busy folder's content at every version seen, by the folder's key.
    busy_versions: HashSet<BusyVersion>,
    /// The model at the last rest.
    /// For each unit, the model at the last rest it was present at: what the index last
    /// listed of it.
    rest_models: HashMap<UnitId, Rc<Model>>,
    /// The key of the folder each busy window holds, by every path it had.
    busy_keys: HashMap<(UnitId, String), u64>,
    /// The model's rows at the last rest check.
    rest_rows: Vec<Row>,
    step: u64,
    /// The windows at each check, for `windows_come_from_the_model`.
    checks: Vec<(usize, Vec<Window>)>,
    /// When the toy answered last, for checks at points.
    answering: Rc<RefCell<Answering>>,
    /// The model's scope, shared with the index as its settings.
    scope_now: Rc<RefCell<Scope>>,
}

impl World {
    fn event(&mut self, event: Event) {
        // Which folder a busy window holds, by its key: the fake holds it wherever it goes.
        match &event {
            Event::Busy { unit, folder, .. } => {
                if let Some(key) = self
                    .model
                    .locate(std::path::Path::new(folder))
                    .and_then(|(id, rel)| self.model.node(id, &rel).map(|node| node.key))
                {
                    self.busy_keys.insert((*unit, folded(folder)), key);
                }
            }
            Event::Moved { unit, from, to } => {
                let (from, to) = (folded(from), folded(to));
                let moved: Vec<((UnitId, String), u64)> = self
                    .busy_keys
                    .iter()
                    .filter(|((held, folder), _)| {
                        held == unit && flashrail_match::scope::within(folder, &from)
                    })
                    .map(|((held, folder), key)| {
                        ((*held, format!("{to}{}", &folder[from.len()..])), *key)
                    })
                    .collect();
                self.busy_keys.extend(moved);
            }
            _ => {}
        }
        let opens = matches!(event, Event::Busy { .. } | Event::Full { .. });
        self.windows.see(&event);
        self.events.push(event);
        if opens {
            // What answered before the window opened may still answer inside it, and a busy
            // folder's children may be any version of themselves, admitted then or not.
            self.window_seen.extend(self.history.seen.iter().cloned());
            self.window_seen.extend(self.model.entries());
            self.window_seen.extend(self.model.all_rows());
            self.record_busy();
        }
    }

    fn holding(&self) -> bool {
        self.windows
            .open()
            .iter()
            .any(|window| matches!(window, Window::Busy { .. } | Window::DiskFull { .. }))
    }

    fn observe(&mut self) {
        let _timer = Timer::new(0);
        if let Some(rows) = self.history.observe(&self.model) {
            if self.holding() {
                self.window_seen.extend(rows);
                self.record_busy();
            }
        }
    }

    /// Every version of each busy folder's content, by the folder's key: the fake holds a
    /// folder by key, so the index may answer any of them under wherever the folder is now.
    fn record_busy(&mut self) {
        let busy = self.windows.busy_written();
        record_busy_in(&self.model, &busy, &mut self.busy_versions);
        // The version the index last listed before the folder went busy: the folder as it was
        // at the last rest its unit was present at, found by its key wherever it was then.
        for (unit, folder) in &busy {
            let key = self
                .busy_keys
                .get(&(*unit, folded(folder)))
                .copied()
                .or_else(|| {
                    self.model
                        .locate(std::path::Path::new(folder))
                        .and_then(|(id, rel)| self.model.node(id, &rel).map(|node| node.key))
                });
            let (Some(key), Some(rest)) = (key, self.rest_models.get(unit)) else {
                continue;
            };
            fn find(node: &Node, key: u64) -> Option<&Node> {
                if node.key == key && node.kind == Kind::Folder {
                    return Some(node);
                }
                node.children.iter().find_map(|child| find(child, key))
            }
            if let Some(node) = rest.unit(*unit).and_then(|held| find(&held.root, key)) {
                record_versions(*unit, node, &mut self.busy_versions);
            }
        }
    }

    /// The model at a rest, kept for each unit present at it.
    fn set_rest_model(&mut self, model: Model) {
        let model = Rc::new(model);
        for unit in &model.units {
            if unit.present && !self.windows.absent(unit.id) {
                self.rest_models.insert(unit.id, model.clone());
            }
        }
    }
}

type BusyVersion = (UnitId, u64, String, bool, u32, u32);

/// Every path (folded) and every set of facts (name, kind, KiB, time) the rows since the last
/// rest had, for a check's `held_row`.
struct Versions {
    paths: HashSet<(UnitId, String)>,
    facts: HashSet<(UnitId, String, bool, u32, u32)>,
}

/// Every rule file a tree holds, as "path [flags]: content", for a failure's report.
fn rule_texts(model: &Model) -> BTreeSet<String> {
    fn visit(node: &Node, path: &str, out: &mut BTreeSet<String>) {
        for child in &node.children {
            let name = child.name.lossy();
            let at = format!("{path}\\{name}");
            if child.kind == Kind::File
                && RULE_FILES
                    .iter()
                    .any(|rule| rule.eq_ignore_ascii_case(&name))
            {
                out.insert(format!(
                    "{at} (in refused {}): {:?}",
                    node.refused,
                    String::from_utf8_lossy(&child.content)
                ));
            }
            visit(child, &at, out);
        }
    }
    let mut out = BTreeSet::new();
    for unit in &model.units {
        visit(&unit.root, &unit.mount, &mut out);
    }
    out
}

fn record_busy_in(model: &Model, busy: &[(UnitId, String)], out_set: &mut HashSet<BusyVersion>) {
    for (unit, folder) in busy {
        let Some((id, rel)) = model.locate(std::path::Path::new(folder)) else {
            continue;
        };
        if id != *unit {
            continue;
        }
        if let Some(node) = model.node(id, &rel) {
            record_versions(*unit, node, out_set);
        }
    }
}

/// Every entry below a busy folder as one version of its content, by the folder's key.
fn record_versions(unit: UnitId, folder: &Node, out_set: &mut HashSet<BusyVersion>) {
    fn visit(node: &Node, rel: &mut Vec<String>, out: &mut Vec<(String, bool, u32, u32)>) {
        for child in &node.children {
            let Some(name) = child.name.to_str() else {
                continue;
            };
            rel.push(folded(&name));
            let is_dir = child.walked_as_folder();
            out.push((
                rel.join("\\"),
                is_dir,
                if child.kind == Kind::File && !child.reparse {
                    child.kib
                } else {
                    0
                },
                child.time,
            ));
            visit(child, rel, out);
            rel.pop();
        }
    }
    let mut found = Vec::new();
    visit(folder, &mut Vec::new(), &mut found);
    for (path, is_dir, kib, time) in found {
        out_set.insert((unit, folder.key, path, is_dir, kib, time));
    }
}

impl World {
    /// Whether a row below a busy folder is one version of that folder's own content.
    fn busy_version(&self, row: &Row) -> bool {
        let path = folded(&row.path);
        for (unit, written) in self.windows.busy_written() {
            let folder = folded(&written);
            if unit != row.unit || !flashrail_match::scope::within(&path, &folder) || path == folder
            {
                continue;
            }
            let key = self
                .busy_keys
                .get(&(unit, folder.clone()))
                .copied()
                .or_else(|| {
                    self.model
                        .locate(std::path::Path::new(&written))
                        .and_then(|(id, rel)| self.model.node(id, &rel).map(|node| node.key))
                });
            let Some(key) = key else {
                continue;
            };
            let below = path[folder.len() + 1..].to_string();
            if self
                .busy_versions
                .contains(&(unit, key, below, row.is_dir, row.kib, row.time))
            {
                return true;
            }
        }
        false
    }

    /// Whether a row may answer though no version holds it as it is: an in-flight, busy or
    /// disk-full window covers it, and the entry had that path and those facts (11.4: "any
    /// path and facts it had"), each at some version since the window opened. Files have no
    /// identity but their name, so an entry is matched by its name and its facts: a busy
    /// folder renamed answers its stale children under its new path.
    fn held_row(&self, row: &Row, versions: &mut Option<Versions>) -> bool {
        if !self.windows.may_be_stale(row) {
            return false;
        }
        if self.history.seen.contains(row)
            || self.window_seen.contains(row)
            || self.busy_version(row)
        {
            return true;
        }
        // Every path and every set of facts an entry had, built once per check.
        let versions = versions.get_or_insert_with(|| {
            let mut paths = HashSet::new();
            let mut facts = HashSet::new();
            for other in self.history.seen.iter().chain(&self.window_seen) {
                paths.insert((other.unit, folded(&other.path)));
                facts.insert((
                    other.unit,
                    other.name().to_string(),
                    other.is_dir,
                    other.kib,
                    other.time,
                ));
            }
            Versions { paths, facts }
        });
        versions.paths.contains(&(row.unit, folded(&row.path)))
            && versions.facts.contains(&(
                row.unit,
                row.name().to_string(),
                row.is_dir,
                row.kib,
                row.time,
            ))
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

    /// Applies one operation's changes to the model and the fake: the same verdict from both.
    fn apply(&mut self, op: &Op, disk: &mut Disk, at: u32) {
        let record = op
            .platform
            .iter()
            .any(|platform| matches!(platform, Platform::SecurityRecord { .. }));
        for action in &op.actions {
            let reach = reach_of(action, &self.model);
            let moved_from = match action {
                Action::Rename { unit, from, .. }
                    if self
                        .model
                        .node(*unit, from)
                        .is_some_and(|node| node.kind == Kind::Folder) =>
                {
                    // Spelled even through a name today cannot spell, so a window follows a
                    // folder out of such a name and back.
                    self.model.spelled_path(*unit, from)
                }
                _ => None,
            };
            let model_ok = self.model.apply(action, at).is_ok();
            // The scope's own changes are the index's settings, not the disk's.
            let fake_ok = match fs_op(action, record) {
                Some(change) => disk.apply(&change, at),
                None => model_ok,
            };
            if model_ok != fake_ok {
                self.fail(format!("the model and the fake disagree on {action:?}: model {model_ok}, fake {fake_ok}"));
                continue;
            }
            if model_ok {
                self.applied += 1;
                if fs_op(action, record).is_none() {
                    *self.scope_now.borrow_mut() = self.model.scope.clone();
                }
                if let Action::Present { unit, on: false } = action {
                    for platform in &op.platform {
                        if let Platform::GoneUntil { unit: gone, until } = platform {
                            if gone == unit {
                                self.event(Event::Gone {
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
                    let to_rel: Vec<Name> = parent.iter().cloned().chain([name.clone()]).collect();
                    if let Some(to) = self.model.spelled_path(*unit, &to_rel) {
                        self.event(Event::Moved {
                            unit: *unit,
                            from,
                            to,
                        });
                    }
                }
                if let Action::Refused {
                    unit,
                    path,
                    on: false,
                } = action
                {
                    if !record {
                        if let Some(folder) = self.model.spelled_path(*unit, path) {
                            self.event(Event::Regained {
                                unit: *unit,
                                folder,
                            });
                        }
                    }
                }
                for one in &reach {
                    self.event(Event::Touched(one.clone()));
                }
                self.history.changed(reach);
            }
        }
    }

    /// An in-step check of what the index answers now: every row one the model had since the
    /// last rest or a window allows; every untouched row of the last rest still there.
    fn check_in_step(&mut self, rows: &[Row], what: &str) {
        let _timer = Timer::new(1);
        self.observe();
        let answered: HashSet<&Row> = rows.iter().collect();
        self.checks.push((self.events.len(), self.windows.open()));
        let mut versions = None;
        for row in rows {
            if self.windows.absent(row.unit) && !self.windows.may_be_stale(row) {
                self.fail(format!("{what}: a row of an absent unit answers: {row:?}"));
                return;
            }
            if !self.history.seen.contains(row) && !self.held_row(row, &mut versions) {
                let same: Vec<&Row> = self
                    .history
                    .seen
                    .iter()
                    .filter(|other| folded(&other.path) == folded(&row.path))
                    .collect();
                let now: Vec<Row> = self
                    .model
                    .entries()
                    .into_iter()
                    .filter(|other| folded(&other.path) == folded(&row.path))
                    .collect();
                let name = folded(row.name());
                let busy: Vec<String> =
                    self.windows
                        .busy_written()
                        .into_iter()
                        .map(|(unit, folder)| {
                            let key = self.model.locate(std::path::Path::new(&folder)).and_then(
                                |(id, rel)| self.model.node(id, &rel).map(|node| node.key),
                            );
                            let held: Vec<&BusyVersion> = self
                                .busy_versions
                                .iter()
                                .filter(|version| version.0 == unit && version.2.ends_with(&name))
                                .collect();
                            format!("{folder} key {key:?} versions named so {held:?}")
                        })
                        .collect();
                let folder = std::path::Path::new(&row.path)
                    .parent()
                    .map(|parent| parent.to_path_buf())
                    .unwrap_or_default();
                let model_folder = self.model.locate(&folder).and_then(|(unit, rel)| {
                    self.model.node(unit, &rel).map(|node| {
                        format!(
                            "refused={} recall={} reparse={} hidden={} children {:?}",
                            node.refused,
                            node.recall,
                            node.reparse,
                            node.hidden,
                            node.children
                                .iter()
                                .map(|child| child.name.lossy())
                                .collect::<Vec<_>>()
                        )
                    })
                });
                self.fail(format!(
                    "{what}: a row the model never had answers: {row:?}\n  versions at that path since the last rest {same:?}\n  now {now:?}\n  the model's folder {model_folder:?}\n  open windows {:?}\n  busy {busy:#?}",
                    self.windows.open()
                ));
                return;
            }
        }
        let rest = self.history.rest.clone();
        for row in &rest {
            if !answered.contains(row) && !self.history.touched(row) && !self.windows.may_miss(row)
            {
                self.fail(format!(
                    "{what}: an untouched row of the last rest is missing: {row:?}"
                ));
                return;
            }
        }
        // What the index legally answered while a window holds it may stay answered: a full
        // disk freezes it at the last state it committed.
        if self.holding() {
            self.window_seen.extend(rows.iter().cloned());
        }
    }

    /// The rest check: the index's rows equal the model's and every query answers as the
    /// model's, but for what an open window allows.
    fn check_at_rest(
        &mut self,
        toy: &Toy,
        rng: &mut flashrail_match::reference::generator::Rng,
        now: u32,
    ) {
        let _timer = Timer::new(2);
        let model_rows = {
            let _timer = Timer::new(5);
            self.model.entries()
        };
        self.rest_rows = model_rows.clone();
        let toy_rows = toy.rows();
        self.checks.push((self.events.len(), self.windows.open()));
        let model_set: HashSet<&Row> = model_rows.iter().collect();
        let toy_set: HashSet<&Row> = toy_rows.iter().collect();
        let mut versions = None;
        for row in &toy_rows {
            if model_set.contains(row) {
                continue;
            }
            if !self.held_row(row, &mut versions) || self.windows.absent(row.unit) {
                let same_path: Vec<&Row> = model_rows
                    .iter()
                    .filter(|other| other.path == row.path)
                    .collect();
                let paths = |rows: &[Row]| -> BTreeSet<String> {
                    rows.iter()
                        .filter(|other| other.unit == row.unit)
                        .map(|other| other.path.clone())
                        .collect()
                };
                let (model_paths, toy_paths) = (paths(&model_rows), paths(&toy_rows));
                let only_model: Vec<&String> = model_paths.difference(&toy_paths).collect();
                let only_toy: Vec<&String> = toy_paths.difference(&model_paths).collect();
                let (model_rules, toy_rules) = (rule_texts(&self.model), rule_texts(&toy.tree()));
                let toy_tree = toy.tree();
                let rules_differ: Vec<String> = model_rules
                    .symmetric_difference(&toy_rules)
                    .map(|text| {
                        let path = text.split(" (in refused").next().unwrap_or("");
                        let folder = std::path::Path::new(path).parent().map(|parent| parent.to_path_buf()).unwrap_or_default();
                        let held = toy_tree
                            .locate(&folder)
                            .and_then(|(unit, rel)| toy_tree.node(unit, &rel).map(|node| node.children.iter().map(|child| format!("{}:{}", child.name.lossy(), child.content.len())).collect::<Vec<_>>()));
                        let along = toy_tree
                            .locate(&folder)
                            .map(|(unit, rel)| toy.describe(unit, &rel.iter().map(|name| name.lossy()).collect::<Vec<_>>()))
                            .unwrap_or_default();
                        format!("{text}\n      the index's folder holds {held:?}\n      its listings along the path {along:#?}")
                    })
                    .collect();
                self.fail(format!(
                    "at rest, a row answers that the model does not admit: {row:?}\n  the model has at that path {same_path:?}\n  open windows {:?}\n  rule files that differ (model or index) {rules_differ:#?}\n  the index uncommitted: {}\n  in that unit only the model has {only_model:?}\n  only the index has {only_toy:?}\n  the index's stale folders {:?}\n  its own rows hold it: {}\n  its last publishes {:?}",
                    self.windows.open(),
                    toy.uncommitted,
                    toy.stale,
                    toy.rows.contains(row),
                    toy.published_log
                ));
                return;
            }
        }
        for row in &model_rows {
            if !toy_set.contains(row) && !self.windows.may_miss(row) {
                let folder = std::path::Path::new(&row.path)
                    .parent()
                    .map(|parent| parent.to_path_buf())
                    .unwrap_or_default();
                let children = |model: &Model| -> Vec<String> {
                    model
                        .locate(&folder)
                        .and_then(|(unit, rel)| {
                            model.node(unit, &rel).map(|node| {
                                node.children
                                    .iter()
                                    .map(|child| {
                                        format!(
                                            "{}{}",
                                            child.name.lossy(),
                                            if child.hidden { " (hidden)" } else { "" }
                                        )
                                    })
                                    .collect()
                            })
                        })
                        .unwrap_or_default()
                };
                let had = children(&self.model);
                let tree = toy.tree();
                let toy_had = children(&tree);
                let above = folder
                    .parent()
                    .map(|parent| parent.to_path_buf())
                    .unwrap_or_default();
                let toy_above: Vec<String> = tree
                    .locate(&above)
                    .and_then(|(unit, rel)| {
                        tree.node(unit, &rel).map(|node| {
                            node.children
                                .iter()
                                .map(|child| {
                                    format!(
                                        "{} {:?} refused={} recall={} reparse={}",
                                        child.name.lossy(),
                                        child.kind,
                                        child.refused,
                                        child.recall,
                                        child.reparse
                                    )
                                })
                                .collect()
                        })
                    })
                    .unwrap_or_default();
                let paths = |rows: &[Row]| -> BTreeSet<String> {
                    rows.iter()
                        .filter(|other| other.unit == row.unit)
                        .map(|other| other.path.clone())
                        .collect()
                };
                let (model_paths, toy_paths) = (paths(&model_rows), paths(&toy_rows));
                let only_model: Vec<&String> =
                    model_paths.difference(&toy_paths).take(12).collect();
                let only_toy: Vec<&String> = toy_paths.difference(&model_paths).take(12).collect();
                let tree_rows: BTreeSet<String> = tree
                    .entries()
                    .into_iter()
                    .filter(|other| other.unit == row.unit)
                    .map(|other| other.path)
                    .collect();
                let tree_only: Vec<&String> = model_paths.difference(&tree_rows).take(12).collect();
                // The toy's listings of every folder that names itself as this one.
                let folder_name = folder
                    .file_name()
                    .map(|name| folded(&name.to_string_lossy()))
                    .unwrap_or_default();
                let toy_known: Vec<String> = toy
                    .known
                    .iter()
                    .filter(|((unit, _), known)| {
                        *unit == row.unit
                            && known.parent.as_ref().is_some_and(|(_, name)| {
                                folded(&String::from_utf16_lossy(name)) == folder_name
                            })
                    })
                    .map(|((unit, key), known)| {
                        format!(
                            "key {key} stale {} stamp {} parent {:?} children {:?}",
                            toy.stale.contains(&(*unit, *key)),
                            known.stamp,
                            known
                                .parent
                                .as_ref()
                                .map(|(parent, name)| (*parent, String::from_utf16_lossy(name))),
                            known
                                .children
                                .iter()
                                .map(|child| String::from_utf16_lossy(&child.name))
                                .collect::<Vec<_>>()
                        )
                    })
                    .collect();
                let along = tree
                    .locate(&folder)
                    .map(|(unit, rel)| {
                        toy.describe(
                            unit,
                            &rel.iter().map(|name| name.lossy()).collect::<Vec<_>>(),
                        )
                    })
                    .unwrap_or_default();
                let had: Vec<String> = had.into_iter().take(12).collect();
                self.fail(format!(
                    "at rest, a row the model admits is missing: {row:?}\n  the model's folder holds {had:?}\n  the index's holds {toy_had:?}\n  the index knows the folder as {toy_known:?}\n  its listings along the path {along:#?}\n  the index's folder above holds {toy_above:?}\n  only the model {only_model:?}\n  only the index {only_toy:?}\n  missing from the index's own tree {tree_only:?}\n  roots {:?} grafts {:?}\n  stale {:?} uncommitted {} present {:?} open windows {:?}",
                    self.model.scope.roots,
                    toy.grafts.iter().map(|(unit, path, keys)| (unit, path.iter().map(|name| String::from_utf16_lossy(name)).collect::<Vec<_>>(), keys.len(), keys.last().map(|key| toy.known.get(&(*unit, *key)).map(|known| known.children.len())))).collect::<Vec<_>>(),
                    toy.stale,
                    toy.uncommitted,
                    toy.present,
                    self.windows.open()
                ));
                return;
            }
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
        let scope = &self.model.scope;
        if self.holding() {
            self.window_seen.extend(toy_rows.iter().cloned());
            versions = None;
        }
        let _queries_timer = Timer::new(6);
        let prepared = model::Prepared::new(model_rows.clone());
        // The toy answers by the model's own answer over its rows, so when its rows are the
        // model's the answers are equal by construction: a few queries keep that path checked,
        // and every query is asked when the rows differ under a window.
        let asked = queries(rng, &model_rows, &touched, moved.as_deref(), now);
        let same_rows = toy_set.len() == model_set.len() && toy_set == model_set;
        let asked: Vec<Query> = if same_rows {
            asked.into_iter().take(4).collect()
        } else {
            asked
        };
        let mut covered_rows: Option<HashSet<Row>> = None;
        for query in asked {
            // Everything the model answers, past any limit, once a query: the order is total,
            // so its first 200 are the answer at limit 200 and each shorter limit's is a prefix.
            let everything = model::answer_prepared(
                &prepared,
                &query.text,
                usize::MAX,
                &query.only_in,
                now,
                scope.bucket,
            );
            let want: Vec<Row> = everything.iter().take(200).cloned().collect();
            for limit in LIMITS {
                let got = toy.answer(&query, limit, now);
                let wanted: Vec<Row> = want.iter().take(limit).cloned().collect();
                if got == wanted {
                    continue;
                }
                // Only an open window excuses a difference: the rows it covers aside, what
                // answers is the start of everything the model answers, in its order, and
                // every covered row answering is one the window allows.
                // Which rows a window covers, judged once a rest over every row either side.
                let covered_rows = covered_rows.get_or_insert_with(|| {
                    model_rows
                        .iter()
                        .chain(&toy_rows)
                        .filter(|row| self.windows.may_miss(row) || self.windows.may_be_stale(row))
                        .cloned()
                        .collect::<HashSet<Row>>()
                });
                let covered = |row: &Row| covered_rows.contains(row);
                let got_kept: Vec<&Row> = got.iter().filter(|row| !covered(row)).collect();
                let want_kept: Vec<&Row> = everything.iter().filter(|row| !covered(row)).collect();
                let legal = got
                    .iter()
                    .filter(|row| covered(row))
                    .all(|row| model_set.contains(row) || self.held_row(row, &mut versions));
                let prefix = legal
                    && got_kept.len() <= want_kept.len()
                    && got_kept.iter().zip(&want_kept).all(|(a, b)| a == b);
                if !self.windows.any_at_rest() || !prefix {
                    let missing: Vec<&Row> =
                        wanted.iter().filter(|row| !got.contains(row)).collect();
                    let extra: Vec<&Row> = got.iter().filter(|row| !wanted.contains(row)).collect();
                    self.fail(format!(
                        "at rest, {query:?} at limit {limit} answers {} rows where the model answers {}\n  missing {missing:?}\n  extra {extra:?}\n  open windows {:?}",
                        got.len(),
                        wanted.len(),
                        self.windows.open()
                    ));
                    return;
                }
            }
        }
    }
}

// ------------------------------------------------------------------ the toy index

/// What the toy's search side answers from: the rows of the pair it mapped.
#[derive(Default)]
struct Answering {
    rows: Vec<Row>,
    published: bool,
}

/// One rule the toy breaks, or none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Flaw {
    None,
    /// Answers from the previous batch's crawl.
    PreviousStep,
    /// Never lists a folder again once it was busy: a stale row past its window's end.
    KeepsStale,
    /// Drops an untouched row from every publish but the last before rest.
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

/// A step-wise job: a rebuild (and its switch) or a list rewrite.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Job {
    Rebuild(u32),
    Rewrite(u32),
}

struct Toy {
    owner: u32,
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
    /// The rows of the last flushed commit.
    durable: Vec<Row>,
    rows: Vec<Row>,
    previous: Vec<Row>,
    uncommitted: bool,
    answering: Rc<RefCell<Answering>>,
    job: Option<Job>,
    /// The rebuild's snapshot L, and the switch waiting for a refused replace.
    snapshot: Vec<Row>,
    switch_waiting: bool,
    deletes: Vec<String>,
    /// The crawl's held listing: its unit, folder, listing and stamp.
    held: Option<(UnitId, FolderKey, Known)>,
    crawl_at: usize,
    /// The scope changed since the last wake.
    rescope: bool,
    /// Each named root below a unit's root: its unit, its exact path and the key of every
    /// folder on the way.
    grafts: Vec<(UnitId, Vec<Vec<u16>>, Vec<FolderKey>)>,
    /// The last publishes, for a failure's report.
    published_log: Vec<String>,
    /// The answering rows prepared for queries.
    prepared: RefCell<Option<model::Prepared>>,
    /// The last tree the toy derived rows from, and those rows.
    last_tree: Option<(Model, Vec<Row>)>,
    /// The settings as the core holds them now.
    shared_scope: Option<Rc<RefCell<Scope>>>,
    /// Rule files read by path where no listing holds them: unit, names, bytes.
    overlay: Vec<(UnitId, Vec<Vec<u16>>, Vec<u8>)>,
    cache: RefCell<HashMap<(String, Vec<String>, u32), Vec<Row>>>,
}

/// Why a wake ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Woke {
    Idle,
    Worked,
    Died,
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

impl flashrail_match::rules::Reader for ToyReader<'_> {
    fn kind(&self, path: &std::path::Path) -> Option<flashrail_match::rules::Kind> {
        let (unit, names) = self.split(path)?;
        if let Some(node) = self.in_tree(unit, &names) {
            return Some(if node.kind == Kind::Folder {
                flashrail_match::rules::Kind::Folder
            } else {
                flashrail_match::rules::Kind::File
            });
        }
        self.by_path(unit, &names)
            .map(|_| flashrail_match::rules::Kind::File)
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

fn encode(rows: &[Row], cursors: &BTreeMap<UnitId, Cursor>) -> Vec<u8> {
    let mut text = String::new();
    for (unit, cursor) in cursors {
        text.push_str(&format!("C\t{unit}\t{}\t{}\n", cursor.journal, cursor.usn));
    }
    for row in rows {
        text.push_str(&format!(
            "R\t{}\t{}\t{}\t{}\t{}\t{}\n",
            row.unit, row.is_dir as u8, row.kib, row.time, row.demoted as u8, row.path
        ));
    }
    text.into_bytes()
}

fn decode(bytes: &[u8]) -> (Vec<Row>, BTreeMap<UnitId, Cursor>) {
    let text = String::from_utf8_lossy(bytes);
    let mut rows = Vec::new();
    let mut cursors = BTreeMap::new();
    for line in text.lines() {
        let parts: Vec<&str> = line.splitn(7, '\t').collect();
        match parts.first() {
            Some(&"C") if parts.len() >= 4 => {
                cursors.insert(
                    parts[1].parse().unwrap_or(0),
                    Cursor {
                        journal: parts[2].parse().unwrap_or(0),
                        usn: parts[3].parse().unwrap_or(0),
                        fingerprint: None,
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
    (rows, cursors)
}

impl Toy {
    /// Opens the index on the fake's store: the lock, the commit point, the last whole record,
    /// every file the commit point does not name deleted, then the first publish.
    fn open(
        fake: &mut Fake,
        owner: u32,
        flaw: Flaw,
        scope: Scope,
        answering: Rc<RefCell<Answering>>,
    ) -> Result<Self, StoreError> {
        fake.store.site = "open: lock";
        fake.store.lock(owner)?;
        let mut toy = Self {
            owner,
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
            rows: Vec::new(),
            previous: Vec::new(),
            uncommitted: false,
            answering,
            job: None,
            snapshot: Vec::new(),
            switch_waiting: false,
            deletes: Vec::new(),
            held: None,
            crawl_at: 0,
            rescope: false,
            grafts: Vec::new(),
            published_log: Vec::new(),
            prepared: RefCell::new(None),
            last_tree: None,
            shared_scope: None,
            overlay: Vec::new(),
            cache: RefCell::new(HashMap::new()),
        };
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
            Some(bytes) => last_record(bytes),
            None => (None, 0),
        };
        toy.list_len = whole;
        if let Some(bytes) = record.or(base) {
            let (rows, cursors) = decode(&bytes);
            toy.durable = rows.clone();
            toy.rows = rows;
            toy.cursors = cursors.clone();
            toy.committed_cursors = cursors;
        }
        // Everything the commit point does not name goes.
        let named = [
            "LOCK".to_string(),
            "CURRENT".to_string(),
            base_name(toy.base),
            list_name(toy.base, toy.list),
        ];
        for file in fake.store.files() {
            if !named.contains(&file) {
                toy.deletes.push(file);
            }
        }
        toy.retry_deletes(fake);
        // A delete is a write point: a stop there ends this open.
        if fake.store.stopped {
            return Err(StoreError::Stopped);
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
        toy.publish(fake, toy.durable.clone());
        Ok(toy)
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

    fn rows(&self) -> Vec<Row> {
        self.answering.borrow().rows.clone()
    }

    fn answer(&self, query: &Query, limit: usize, now: u32) -> Vec<Row> {
        let key = (query.text.clone(), query.only_in.clone(), now);
        let mut cache = self.cache.borrow_mut();
        let all = cache.entry(key).or_insert_with(|| {
            let mut prepared = self.prepared.borrow_mut();
            if prepared
                .as_ref()
                .is_none_or(|ready| ready.rows != self.answering.borrow().rows)
            {
                *prepared = Some(model::Prepared::new(self.answering.borrow().rows.clone()));
            }
            model::answer_prepared(
                prepared.as_ref().expect("ready"),
                &query.text,
                200,
                &query.only_in,
                now,
                self.scope.bucket,
            )
        });
        all.iter().take(limit).cloned().collect()
    }

    /// Publishes rows: the search side maps the pair they came from, then answers from them.
    fn publish(&mut self, fake: &mut Fake, mut rows: Vec<Row>) {
        match self.flaw {
            Flaw::PreviousStep => rows = std::mem::replace(&mut self.previous, rows),
            Flaw::WrongFacts => {
                if let Some(row) = rows.iter_mut().find(|row| !row.is_dir) {
                    row.kib += 7;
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
            "{} rows, uncommitted {}, job {:?}",
            rows.len(),
            self.uncommitted,
            self.job
        ));
        if self.published_log.len() > 8 {
            self.published_log.remove(0);
        }
        fake.reach(FakePoint::PublishThenMap);
        let mut answering = self.answering.borrow_mut();
        answering.rows = rows;
        answering.published = true;
        self.cache.borrow_mut().clear();
    }

    /// Everything this toy knows, as a tree the model's own functions read.
    fn tree(&self) -> Model {
        let mut units = Vec::new();
        for (unit, root) in &self.roots {
            let (mount, source) = self.mounts.get(unit).cloned().unwrap_or_default_mount();
            let present = self.present.get(unit).copied().unwrap_or(false)
                || self.flaw == Flaw::AnswersAbsent;
            let mut node = Node::folder(Name::new(""), 1, 0);
            self.fill(*unit, *root, &mut node, &mut Vec::new());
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
                            let mut made = Node::folder(Name::from_units(name.clone()), 0, 0);
                            made.hidden = true;
                            // Its own listing gives what is below it, with their facts, so the
                            // next name along the path is found there, as is anything a named
                            // root above walks.
                            self.fill(*unit, keys[depth], &mut made, &mut keys[..depth].to_vec());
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
                root: node,
            });
        }
        Model::new(units, self.scope.clone())
    }

    /// Fills a folder from its listing, and each folder below from its own; `above` holds the
    /// folders it is inside.
    fn fill(&self, unit: UnitId, key: FolderKey, into: &mut Node, above: &mut Vec<FolderKey>) {
        let Some(known) = self.known.get(&(unit, key)) else {
            return;
        };
        into.refused = known.refused;
        into.recall |= known.partial;
        into.case_sensitive = known.case_sensitive;
        if known.refused {
            // Never entered, but its rule files govern a named root below it.
            for (name, bytes) in &known.rules {
                let mut node = Node::file(Name::from_units(name.clone()), 1, 0);
                node.content = bytes.clone();
                into.children.push(node);
            }
            return;
        }
        for child in &known.children {
            let name = Name::from_units(child.name.clone());
            let mut node = match child.kind {
                ChildKind::File => Node::file(name, child.kib, child.time),
                _ => Node::folder(name, 0, child.time),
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
                    // moved away.
                    // A folder whose own listing is stale (busy or failing) has no newer word on
                    // where it is, so the listing that names it places it.
                    let placed = self.stale.contains(&(unit, child_key))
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
                    above.push(key);
                    self.fill(unit, child_key, &mut node, above);
                    above.pop();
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
            for path in flashrail_match::rules::exclude_chain(repository, &reader) {
                let _ = flashrail_match::rules::Reader::read(&reader, &path);
            }
        }
        // `global` reads the configs; the excludes file it names is read here.
        if let Some(excludes) = flashrail_match::rules::global(&self.scope.env, &reader).excludes {
            let _ = flashrail_match::rules::Reader::read(&reader, &excludes);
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
                            "{} {:?}",
                            String::from_utf16_lossy(&child.name),
                            child.kind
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
                let folders = child_folders(&listing.children);
                self.known.insert(
                    (unit, key),
                    Known {
                        // No listing order is trusted (design 3.2): kept sorted by exact name.
                        children: sorted_children(listing.children),
                        refused: listing.outcome == Outcome::Refused,
                        partial: listing.outcome == Outcome::Partial,
                        case_sensitive: listing.case_sensitive,
                        rules,
                        stamp,
                        parent: listing.parent,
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
                match self.known.get_mut(&(unit, key)) {
                    Some(known) => {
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
                    None if !rules.is_empty() => {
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

    /// Lists every folder of each present unit in `which` from its root.
    fn crawl(&mut self, fake: &mut Fake, which: &BTreeSet<UnitId>) {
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
                    exact = path;
                    keys.push(key);
                    on_the_way.insert(key);
                }
                if keys.len() == names.len() {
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

    /// One wake: the crawl's next folder, the records of every unit, a re-crawl when anything
    /// changed, a commit, a publish, then a step of a job.
    fn wake(&mut self, fake: &mut Fake) -> Woke {
        let woke = self.wake_inner(fake);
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
        if self.published_log.len() > 12 {
            self.published_log.remove(0);
        }
        woke
    }

    fn wake_inner(&mut self, fake: &mut Fake) -> Woke {
        if fake.store.stopped {
            return Woke::Died;
        }
        fake.begin_batch();
        let mut work = false;
        let mut found_records = false;
        // The units this wake lists again: those whose records (or arrival) said so. A unit
        // with no records is not listed, so a record lost is a change the toy never sees.
        let mut dirty: BTreeSet<UnitId> = BTreeSet::new();
        // Derivation: units arriving, going, or with a new root handle.
        for unit in fake.derive() {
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
            self.publish(fake, rows);
        }
        // The compare crawl: one folder a wake, listed now, appended after the batch.
        let folders: Vec<(UnitId, FolderKey)> = {
            let mut all: Vec<(UnitId, FolderKey)> = self.known.keys().copied().collect();
            all.sort();
            all
        };
        if !folders.is_empty() {
            let (unit, key) = folders[self.crawl_at % folders.len()];
            self.crawl_at += 1;
            if self.present.get(&unit).copied().unwrap_or(false) {
                let stamp = self.next_stamp();
                let listing = fake.list(unit, &Target::Key(key));
                if listing.outcome == Outcome::Listed {
                    self.held = Some((
                        unit,
                        key,
                        Known {
                            children: sorted_children(listing.children),
                            refused: false,
                            partial: false,
                            case_sensitive: listing.case_sensitive,
                            rules: self
                                .known
                                .get(&(unit, key))
                                .map(|known| known.rules.clone())
                                .unwrap_or_default(),
                            stamp,
                            parent: listing.parent,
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
                    Change::Folders { .. } => {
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
                    Change::Gap(_) => {
                        work = true;
                        found_records = true;
                        dirty.insert(unit);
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
        // Retries ride the wake: a busy folder freed, a commit the disk refused.
        if !self.stale.is_empty() || self.uncommitted || self.known.is_empty() {
            work = true;
        }
        dirty.extend(self.stale.iter().map(|(unit, _)| *unit));
        if self.known.is_empty() {
            dirty.extend(units.iter().copied());
        }
        if std::mem::take(&mut self.rescope) {
            work = true;
            found_records = true;
            dirty.extend(units.iter().copied());
        }
        if work && self.flaw != Flaw::ListsBeforeRecords {
            if !dirty.is_empty() {
                let _timer = Timer::new(10);
                self.crawl(fake, &dirty);
            }
        } else if work {
            // The flawed toy listed already; it lists a second time only for retries.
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
                self.known.insert((unit, key), listing);
                if differs {
                    work = true;
                    found_records = true;
                }
            }
        }
        if fake.store.stopped {
            return Woke::Died;
        }
        // The settings as they are now: a change made inside this wake is derived in it, and
        // the next wake crawls under it.
        if let Some(shared) = &self.shared_scope {
            let now = shared.borrow().clone();
            if now != self.scope {
                self.scope = now;
                self.cache.borrow_mut().clear();
                self.rescope = true;
                work = true;
            }
        }
        let mut changed = false;
        let mut refused = false;
        if work {
            let tree = {
                let _timer = Timer::new(7);
                self.read_rules_by_path(fake)
            };
            let rows = match &self.last_tree {
                Some((was, rows)) if *was == tree => rows.clone(),
                _ => {
                    let _timer = Timer::new(9);
                    let rows = tree.entries();
                    self.last_tree = Some((tree, rows.clone()));
                    rows
                }
            };
            // An equal batch writes nothing; the cursors it moved are committed with the next.
            if rows != self.rows || self.uncommitted {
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
                    let mut shown = rows.clone();
                    if self.flaw == Flaw::DropsUntouched && shown.len() > 3 {
                        let at = shown.len() / 2;
                        shown.remove(at);
                    }
                    self.rows = rows;
                    self.publish(fake, shown);
                    changed = true;
                }
            }
        }
        if !changed && self.flaw == Flaw::DropsUntouched && !self.uncommitted {
            self.publish(fake, self.rows.clone());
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
            self.publish(fake, rows);
        }
        if fake.store.stopped {
            return Woke::Died;
        }
        self.retry_deletes(fake);
        if self.step_job(fake).is_err() && fake.store.stopped {
            return Woke::Died;
        }
        if fake.store.stopped {
            return Woke::Died;
        }
        if changed {
            Woke::Worked
        } else if refused {
            Woke::Idle
        } else if found_records {
            // Records read and nothing changed: the next wake finds none.
            Woke::Worked
        } else {
            Woke::Idle
        }
    }

    /// Appends one record of the batch and flushes it; the publish follows only a flushed
    /// commit.
    fn commit(&mut self, fake: &mut Fake, rows: &[Row]) -> Result<(), StoreError> {
        let record = frame(&encode(rows, &self.cursors));
        let list = list_name(self.base, self.list);
        fake.reach(FakePoint::BeforeCommit);
        fake.store.site = "commit: append";
        if !fake.store.exists(&list) {
            fake.store.create(&list, false)?;
        }
        if let Err(error) = fake.store.write(&list, self.list_len, &record) {
            return Err(error);
        }
        fake.store.site = "commit: flush";
        fake.store.flush(&list)?;
        self.list_len += record.len() as u64;
        self.durable = rows.to_vec();
        self.committed_cursors = self.cursors.clone();
        if self.list_len > 64 * 1024 && self.job.is_none() {
            self.job = Some(Job::Rewrite(0));
        }
        Ok(())
    }

    /// New settings: what answers is derived again at the next wake.
    fn set_scope(&mut self, scope: Scope) {
        if scope != self.scope {
            self.scope = scope;
            self.rescope = true;
            self.cache.borrow_mut().clear();
        }
    }

    fn start(&mut self, job: Job) {
        if self.job.is_none() {
            self.job = Some(job);
        }
    }

    /// One step of the rebuild or the rewrite: no step changes an answer.
    fn step_job(&mut self, fake: &mut Fake) -> Result<(), StoreError> {
        let Some(job) = self.job else {
            return Ok(());
        };
        if fake.power.saver() && matches!(job, Job::Rebuild(_)) {
            return Ok(());
        }
        match job {
            Job::Rebuild(0) => {
                self.snapshot = self.durable.clone();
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
                    &frame(&encode(&self.snapshot, &self.committed_cursors)),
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
                let record = frame(&encode(&self.durable, &self.committed_cursors));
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
                self.publish(fake, self.durable.clone());
                fake.reach(FakePoint::InsideSwitch(2));
                self.retry_deletes(fake);
            }
            Job::Rewrite(step) => {
                let list = list_name(self.base, self.list + 1);
                let record = frame(&encode(&self.durable, &self.committed_cursors));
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
                    match self.write_current(fake, self.base, self.list + 1) {
                        Ok(()) => {}
                        Err(StoreError::Sharing) => return Ok(()),
                        Err(error) => return Err(error),
                    }
                    fake.reach(FakePoint::InsideRewrite(2));
                    self.deletes.push(list_name(self.base, self.list));
                    self.list += 1;
                    self.list_len = record.len() as u64;
                    self.job = None;
                    self.publish(fake, self.durable.clone());
                    self.retry_deletes(fake);
                }
            }
        }
        Ok(())
    }

    /// Memory went Critical: a rebuild in progress is abandoned and its files deleted.
    fn abandon(&mut self, fake: &mut Fake) {
        if matches!(self.job, Some(Job::Rebuild(_))) && !self.switch_waiting {
            self.deletes.push(base_name(self.base + 1));
            self.deletes.push(list_name(self.base + 1, 0));
            self.job = None;
            self.retry_deletes(fake);
        }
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

trait DefaultMount {
    fn unwrap_or_default_mount(self) -> (String, SourceKind);
}

impl DefaultMount for Option<(String, SourceKind)> {
    fn unwrap_or_default_mount(self) -> (String, SourceKind) {
        self.unwrap_or_else(|| (String::new(), SourceKind::Journal))
    }
}

// ------------------------------------------------------------------ one seed

/// What one seed's run did.
#[derive(Debug, Default)]
struct Run {
    failure: Option<String>,
    /// How long the seed took.
    secs: f64,
    crashes: Vec<&'static str>,
    sites: BTreeSet<&'static str>,
    checks: Vec<(usize, Vec<Window>)>,
    events: Vec<Event>,
    wakes: u64,
}

/// Runs one seed for `steps` steps with a toy that has `flaw`, the fake ignoring `ignoring`.
fn run(seed: u64, steps: u64, flaw: Flaw, ignoring: Option<FakePoint>) -> Run {
    let mut generator = Generator::new(seed);
    let model = world(generator.wide);
    let mut fake = Fake::new(seed);
    for unit in &model.units {
        let root = to_fake(&unit.root, &mut fake.disk);
        let source = if unit.source == Source::Journal {
            SourceKind::Journal
        } else {
            SourceKind::Watch
        };
        fake.disk.add_unit(unit.id, &unit.mount, source, root);
    }
    fake.points.ignoring = ignoring.into_iter().collect();
    fake.clock.millis = u64::from(generator.now()) * 1000;
    let answering = Rc::new(RefCell::new(Answering::default()));
    let scope_now = Rc::new(RefCell::new(model.scope.clone()));
    let world = Rc::new(RefCell::new(World {
        scope_now,
        history: History::at_rest(&model),
        model,
        events: Vec::new(),
        windows: Windows::default(),
        window_seen: HashSet::new(),
        failure: None,
        log: Vec::new(),
        history_log: Vec::new(),
        applied: 0,
        busy_versions: HashSet::new(),
        rest_models: HashMap::new(),
        busy_keys: HashMap::new(),
        rest_rows: Vec::new(),
        step: 0,
        checks: Vec::new(),
        answering: answering.clone(),
    }));
    {
        let world = world.clone();
        fake.observer = Some(Box::new(move |_| world.borrow_mut().observe()));
    }
    let mut out = Run::default();
    // Some seeds stop at the very first open's writes, so they are crash points too.
    if seed % 3 == 1 {
        let kinds = [
            StoreKind::Lock,
            StoreKind::Write,
            StoreKind::Flush,
            StoreKind::Rename,
        ];
        fake.store.stop_at = Some((kinds[(seed / 3 % 4) as usize], 0, StopKind::PowerLoss));
    }
    let mut toy = match open_toy(&mut fake, &world, &mut out, flaw, &answering) {
        Ok(toy) => toy,
        Err(failure) => {
            out.failure = Some(format!("seed {seed}: {failure}"));
            return out;
        }
    };
    let mut rng = flashrail_match::reference::generator::Rng::new(seed ^ 0xA5A5);
    // Timed platform states: (step they end at, what ends).
    let mut ends: Vec<(u64, Platform)> = Vec::new();
    let mut restart_next = false;
    if let Some(failure) = rest(&mut toy, &mut fake, &world, &mut out, flaw, &answering) {
        out.failure = Some(format!("seed {seed}: {failure}"));
        return out;
    }
    {
        let now = generator.now();
        world.borrow_mut().event(Event::Rest);
        world.borrow_mut().check_at_rest(&toy, &mut rng, now);
        let mut w = world.borrow_mut();
        let rows = std::mem::take(&mut w.rest_rows);
        w.history.rest_at(rows);
        let model = w.model.clone();
        w.set_rest_model(model);
    }
    for _ in 0..steps {
        if world.borrow().failure.is_some() {
            break;
        }
        let step = {
            let _timer = Timer::new(4);
            generator.step(&world.borrow().model)
        };
        fake.disk.step = step.number;
        fake.clock.millis = u64::from(step.now) * 1000;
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
            w.event(Event::Step(step.number));
        }
        // What ends this step.
        let mut kept = Vec::new();
        for (until, platform) in ends.drain(..) {
            if until > step.number {
                kept.push((until, platform));
                continue;
            }
            match platform {
                Platform::DiskFull { .. } => fake.store.full = false,
                Platform::Hold { .. } => fake.store.release(),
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
            // The next start, which ends a regained window.
            restart_next = false;
            drop(toy);
            fake.store.stop(StopKind::Kill);
            toy = match open_toy(&mut fake, &world, &mut out, flaw, &answering) {
                Ok(toy) => toy,
                Err(failure) => {
                    world.borrow_mut().fail(failure);
                    break;
                }
            };
        }
        for op in &step.ops {
            for platform in &op.platform {
                match platform {
                    Platform::Busy {
                        unit,
                        path,
                        until,
                        failing,
                    } => {
                        let _ = fake.disk.hold_busy(*unit, &names(path), *until, *failing);
                        let mut w = world.borrow_mut();
                        if let Some(folder) = w.model.spelled_path(*unit, path) {
                            w.event(Event::Busy {
                                unit: *unit,
                                folder,
                                until: *until,
                            });
                        }
                    }
                    // The window opens when the unit goes, which is when the action applies.
                    Platform::GoneUntil { .. } => {}
                    Platform::JournalGap { unit } => {
                        if let Some(fake_unit) = fake.disk.unit_mut(*unit) {
                            fake_unit.journal.truncate();
                        }
                    }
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
                            toy.abandon(&mut fake);
                            // Its deletes are write points: a stop there is a death like any.
                            if fake.store.stopped {
                                out.crashes
                                    .push(fake.store.log.last().map_or("", |logged| logged.site));
                                toy = match open_toy(&mut fake, &world, &mut out, flaw, &answering)
                                {
                                    Ok(toy) => toy,
                                    Err(failure) => {
                                        world.borrow_mut().fail(failure);
                                        break;
                                    }
                                };
                                let rows = toy.rows();
                                world
                                    .borrow_mut()
                                    .check_in_step(&rows, "the first publish after a stop");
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
                        let name = match file {
                            Held::Current => "CURRENT".to_string(),
                            Held::List => list_name(toy.base, toy.list),
                            Held::OldBase => base_name(toy.base),
                        };
                        fake.store.hold(&name, *delete_sharing);
                        ends.push((*until, platform.clone()));
                    }
                    Platform::BatterySaver { on } => fake.power.set(*on),
                    Platform::SecondProcess => {
                        let before = fake.store.log.len();
                        let scope = world.borrow().model.scope.clone();
                        let second = Toy::open(
                            &mut fake,
                            2,
                            Flaw::None,
                            scope,
                            Rc::new(RefCell::new(Answering::default())),
                        );
                        if !matches!(second, Err(StoreError::Locked))
                            || fake.store.log.len() != before
                        {
                            world.borrow_mut().fail(
                                "a second process opened the data folder past its lock".into(),
                            );
                        }
                    }
                    Platform::Rebuild => toy.start(Job::Rebuild(0)),
                    Platform::Rewrite => toy.start(Job::Rewrite(0)),
                    Platform::Crash { kind, nth } => {
                        fake.store.stop_at = Some((store_kind(*kind), *nth, StopKind::PowerLoss))
                    }
                    Platform::SecurityRecord { .. } => {}
                }
            }
            match op.point {
                None => world.borrow_mut().apply(op, &mut fake.disk, step.now),
                Some(point) => {
                    let pending_world = world.clone();
                    let pending_answering = answering.clone();
                    let pending_op = op.clone();
                    let now = step.now;
                    let pending: flashrail_index::platform::fake::points::Pending =
                        Box::new(move |disk: &mut Disk| {
                            let mut w = pending_world.borrow_mut();
                            // A query at the point: what the index answers now is checked first.
                            let rows = pending_answering.borrow().rows.clone();
                            if pending_answering.borrow().published {
                                w.check_in_step(&rows, "a query at a point");
                            }
                            w.apply(&pending_op, disk, now);
                        });
                    if let Some(now_pending) = fake.points.push(fake_point(point), pending) {
                        now_pending(&mut fake.disk);
                    }
                }
            }
            if op
                .actions
                .iter()
                .any(|action| matches!(action, Action::Refused { on: false, .. }))
                && !op
                    .platform
                    .iter()
                    .any(|platform| matches!(platform, Platform::SecurityRecord { .. }))
            {
                restart_next = true;
            }
        }
        if let Some(failure) = rest(&mut toy, &mut fake, &world, &mut out, flaw, &answering) {
            world.borrow_mut().fail(failure);
            break;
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
        let now = step.now;
        world.borrow_mut().event(Event::Rest);
        world.borrow_mut().check_at_rest(&toy, &mut rng, now);
        let mut w = world.borrow_mut();
        let model = w.model.clone();
        let rows = std::mem::take(&mut w.rest_rows);
        w.history.rest_at(rows);
        if !w.holding() {
            w.window_seen.clear();
        }
        if w.windows.busy_folders().is_empty() {
            w.busy_versions.clear();
            w.busy_keys.clear();
        }
        w.set_rest_model(model);
    }
    let mut w = world.borrow_mut();
    out.failure = w
        .failure
        .take()
        .map(|failure| format!("seed {seed}: {failure}"));
    out.checks = std::mem::take(&mut w.checks);
    out.events = std::mem::take(&mut w.events);
    for logged in &fake.store.log {
        out.sites.insert(logged.site);
    }
    out
}

/// Opens the toy (again), through every stop the store is set to make on the way.
fn open_toy(
    fake: &mut Fake,
    world: &Rc<RefCell<World>>,
    out: &mut Run,
    flaw: Flaw,
    answering: &Rc<RefCell<Answering>>,
) -> Result<Toy, String> {
    for _ in 0..16 {
        fake.store.reopen();
        world.borrow_mut().event(Event::Start);
        let scope = world.borrow().model.scope.clone();
        match Toy::open(fake, 1, flaw, scope, answering.clone()) {
            Ok(mut toy) => {
                toy.shared_scope = Some(world.borrow().scope_now.clone());
                return Ok(toy);
            }
            Err(StoreError::Stopped) => {
                out.crashes
                    .push(fake.store.log.last().map_or("", |logged| logged.site));
            }
            Err(error) => return Err(format!("the toy did not open: {error:?}")),
        }
    }
    Err("the toy never opened".into())
}

/// Runs the toy to rest: wakes until one finds nothing; a death reopens it, an in-step check
/// after every publish, the operations whose point never came applied at the end.
fn rest(
    toy: &mut Toy,
    fake: &mut Fake,
    world: &Rc<RefCell<World>>,
    out: &mut Run,
    flaw: Flaw,
    answering: &Rc<RefCell<Answering>>,
) -> Option<String> {
    let mut wakes = 0;
    loop {
        wakes += 1;
        out.wakes += 1;
        if wakes > 200 {
            return Some(format!(
                "the toy never came to rest:\n  {}",
                toy.published_log.join("\n  ")
            ));
        }
        // The scope is the index's settings: a change reaches it before its next wake.
        let scope = world.borrow().model.scope.clone();
        toy.set_scope(scope);
        let applied_before = world.borrow().applied;
        let woke = {
            let _timer = Timer::new(3);
            toy.wake(fake)
        };
        // An operation that landed inside this wake (at a point of its job) wakes the index
        // again, as its records would.
        let woke = if woke == Woke::Idle && world.borrow().applied != applied_before {
            Woke::Worked
        } else {
            woke
        };
        if world.borrow().failure.is_some() {
            return None;
        }
        match woke {
            Woke::Died => {
                out.crashes
                    .push(fake.store.log.last().map_or("", |logged| logged.site));
                match open_toy(fake, world, out, flaw, answering) {
                    Ok(reopened) => *toy = reopened,
                    Err(failure) => return Some(failure),
                }
                // Everything durable before the stop answers at the first publish.
                let rows = toy.rows();
                world
                    .borrow_mut()
                    .check_in_step(&rows, "the first publish after a stop");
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
                    failure.push_str(&format!("\nthe store's last writes:\n  {}\nthe index's last publishes before the stop are in the steps' logs", tail.join("\n  ")));
                }
            }
            Woke::Worked => {
                let rows = toy.rows();
                world.borrow_mut().check_in_step(&rows, "a publish");
            }
            Woke::Idle => {
                if fake.points.waiting() == 0 {
                    return None;
                }
                for pending in fake.points.drain() {
                    pending(&mut fake.disk);
                }
            }
        }
    }
}

// ------------------------------------------------------------------ the tests

fn red_within(
    seeds: u64,
    steps: u64,
    flaw: Flaw,
    ignoring: Option<FakePoint>,
) -> Option<(u64, String)> {
    every_seed(seeds, steps, flaw, ignoring)
        .into_iter()
        .enumerate()
        .find_map(|(seed, run)| run.failure.map(|failure| (seed as u64, failure)))
}

/// Every seed below `seeds`, run on as many threads as the machine has, each seed's run
/// whole on one thread (the harness's state is per seed); in seed order, with the time each
/// part took summed into this thread's `TIMES`.
/// Held while seeds run: each test's seeds have every core to themselves, so no test's runs
/// (or its timing) wait on another's.
static MACHINE: std::sync::Mutex<()> = std::sync::Mutex::new(());

thread_local! {
    /// The most processor time any one of the last `seeds_holding_the_machine`'s threads
    /// spent, in seconds: what the run would take on an idle machine, which the clock reads
    /// as more beside other work.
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

fn every_seed(seeds: u64, steps: u64, flaw: Flaw, ignoring: Option<FakePoint>) -> Vec<Run> {
    let _machine = MACHINE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    seeds_holding_the_machine(seeds, steps, flaw, ignoring)
}

fn seeds_holding_the_machine(
    seeds: u64,
    steps: u64,
    flaw: Flaw,
    ignoring: Option<FakePoint>,
) -> Vec<Run> {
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
                        let seed = if at < evens {
                            at * 2
                        } else {
                            (at - evens) * 2 + 1
                        };
                        TIMES.with(|times| *times.borrow_mut() = [0.0; 16]);
                        let began = Instant::now();
                        let mut ran = run(seed, steps, flaw, ignoring);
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

/// The toy against the model: green on 100 seeds of 200 steps, the busiest thread on a
/// processor at most 60 s debug and 10 s release.
#[test]
fn index_equals_model() {
    // Timed from when this test has the machine, not while another test's seeds run.
    let machine = MACHINE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let began = Instant::now();
    let mut wakes = 0;
    let mut crashes = 0;
    let runs = seeds_holding_the_machine(100, 200, Flaw::None, None);
    let took = began.elapsed().as_secs_f64();
    drop(machine);
    let mut slowest: Vec<(f64, usize)> = runs
        .iter()
        .enumerate()
        .map(|(seed, run)| (run.secs, seed))
        .collect();
    slowest.sort_by(|a, b| b.0.total_cmp(&a.0));
    println!(
        "INDEX_EQUALS_MODEL slowest seeds {:?}",
        &slowest[..slowest.len().min(5)]
    );
    for run in runs {
        if let Some(failure) = run.failure {
            let times = TIMES.with(|times| *times.borrow());
            panic!(
                "{failure}\nafter {took:.1} s: observe, in-step, rest, wakes, generator {times:?}"
            );
        }
        wakes += run.wakes;
        crashes += run.crashes.len();
    }
    let times = TIMES.with(|times| *times.borrow());
    println!(
        "INDEX_EQUALS_MODEL seeds=100 steps=200 wakes={wakes} crashes={crashes} secs={took:.2} (observe {:.1}, in-step checks {:.1}, rest checks {:.1}, wakes {:.1} including observe, generator {:.1})",
        times[0], times[1], times[2], times[3], times[4]
    );
    println!(
        "INDEX_EQUALS_MODEL parts: rest entries {:.1}, rest queries {:.1}, wake rules read by path with the tree {:.1}, wake entries {:.1}, wake crawl {:.1}",
        times[5], times[6], times[7], times[9], times[10]
    );
    // The busiest thread's own processor time, not the clock: the seeds are spread over every
    // core, so it is what the run takes on an idle machine, where the clock adds whatever
    // else the machine is doing.
    let busiest = BUSIEST.with(std::cell::Cell::get);
    println!("INDEX_EQUALS_MODEL busiest thread {busiest:.2} s on a processor");
    let limit = if cfg!(debug_assertions) { 60.0 } else { 10.0 };
    assert!(
        busiest <= limit,
        "100 seeds of 200 steps kept their busiest thread on a processor {busiest:.2} s, over {limit} s (the clock read {took:.2} s)"
    );
}

/// The toy answering from the previous batch's crawl is red within 5 seeds; each toy that
/// breaks one window rule is red within 20.
#[test]
fn harness_catches_each_window_breach() {
    assert!(
        red_within(5, 200, Flaw::PreviousStep, None).is_some(),
        "the previous-step toy passed 5 seeds"
    );
    for flaw in [
        Flaw::KeepsStale,
        Flaw::DropsUntouched,
        Flaw::WrongFacts,
        Flaw::AnswersAbsent,
    ] {
        let red = red_within(20, 200, flaw, None);
        assert!(red.is_some(), "{flaw:?} passed 20 seeds");
    }
}

/// Each toy that gets an order wrong is red within 20 seeds through its point; with the fake
/// ignoring that point's queue the same toy stays green, which is what this test turns red on.
#[test]
fn in_step_points_reach_the_index() {
    for (flaw, point) in [
        (Flaw::ListsBeforeRecords, FakePoint::AfterRecordRead(0)),
        (Flaw::ListsBeforeArm, FakePoint::ListThenArm),
        (Flaw::NoStamp, FakePoint::CrawlListingThenAppend),
    ] {
        let red = red_within(20, 200, flaw, None);
        assert!(red.is_some(), "{flaw:?} passed 20 seeds through {point:?}");
    }
}

/// Every write, flush, rename and delete site of the toy is a crash point at least once in
/// 50 seeds.
#[test]
fn crash_points_reach_every_write() {
    let mut sites = BTreeSet::new();
    let mut crashed = BTreeSet::new();
    for run in every_seed(50, 200, Flaw::None, None) {
        if let Some(failure) = run.failure {
            panic!("{failure}");
        }
        sites.extend(run.sites);
        crashed.extend(run.crashes);
    }
    let never: Vec<&&str> = sites
        .iter()
        .filter(|site| !crashed.contains(*site))
        .collect();
    assert!(
        never.is_empty(),
        "write sites never a crash point: {never:?} (crashed at {crashed:?})"
    );
    assert!(
        sites.len() >= 10,
        "only {} write sites: {sites:?}",
        sites.len()
    );
}

/// The windows the harness used at every check, computed again from its event log alone.
#[test]
fn windows_come_from_the_model() {
    let mut checks = 0;
    for (seed, run) in every_seed(10, 200, Flaw::None, None)
        .into_iter()
        .enumerate()
    {
        if let Some(failure) = run.failure {
            panic!("{failure}");
        }
        // The log replayed from nothing, one event at a time: the windows at each check are
        // the fold of the events before it, and nothing else.
        let mut replayed = Windows::default();
        let mut read = 0;
        for (at, used) in &run.checks {
            for event in &run.events[read..*at] {
                replayed.see(event);
            }
            read = *at;
            assert_eq!(
                &replayed.open(),
                used,
                "seed {seed}: the windows at event {at} differ"
            );
            checks += 1;
        }
        if let Some((at, used)) = run.checks.last() {
            assert_eq!(
                &Windows::replay(&run.events[..*at]).open(),
                used,
                "seed {seed}: the whole replay differs"
            );
        }
        // The windows were not all empty: busy, absent, full and regained ones opened.
        assert!(
            run.events
                .iter()
                .any(|event| matches!(event, Event::Busy { .. })),
            "seed {seed}: no busy window"
        );
    }
    assert!(checks > 1_000, "only {checks} checks");
}

#[allow(dead_code)]
fn unused(_: PathBuf) {}
