//! The generator (design 11.3): seeded xorshift, a step is a burst of 1 to 64 operations
//! drawn with locality (half of each burst in one folder's subtree, names reused within the
//! burst), some applied at named points inside the index's own steps.
//!
//! Every operation is written as model [`Action`]s plus what it asks of the fake platform
//! ([`Platform`]), so the harness applies the same change to the model and to the fake.

use std::collections::BTreeMap;
use std::path::PathBuf;

use super::model::{Action, Kind, Model, Node, Rel, Scope, Source, Unit, UnitId};
use super::names::{Name, NameClass, PLAIN, UPCASE_PAIRS};
use crate::rules::Env;

/// A seeded xorshift; no crate.
#[derive(Clone, Debug)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    pub fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next() % n as u64) as usize
        }
    }

    pub fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }

    pub fn pick<'a, T>(&mut self, from: &'a [T]) -> Option<&'a T> {
        (!from.is_empty()).then(|| &from[self.below(from.len())])
    }
}

/// Every kind of operation (design 11.3), counted by `generator_covers_every_op`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum OpKind {
    CreateFile,
    CreateFolder,
    EditInPlace,
    TouchTime,
    SaveByRename,
    CaseRenameFile,
    CaseRenameFolder,
    RenameFolder,
    RenameChain,
    Swap,
    DeleteRecreateFile,
    DeleteRecreateFolder,
    CreateThenDelete,
    MoveThenRenameDestination,
    MoveFile,
    MoveSubtree,
    MoveIntoExcluded,
    MoveOutOfExcluded,
    MoveBetweenRoots,
    MoveAcrossUnits,
    MoveToRecycleBin,
    DeleteFile,
    DeleteSubtree,
    HardLink,
    WriteThroughLink,
    WideFolderEdit,
    Hide,
    Unhide,
    Hydrate,
    Dehydrate,
    ReparseAdd,
    ReparseRemove,
    CasePair,
    CaseFlagClear,
    IgnoreWrite,
    IgnoreRemove,
    GitAppear,
    GitVanish,
    InfoExcludeChange,
    GitconfigChange,
    GlobalExcludesChange,
    ExclusionAdd,
    ExclusionRemove,
    RootAdd,
    RootRemove,
    NoiseBump,
    DefaultsBump,
    VolumeGone,
    Busy,
    Failing,
    RefusedReadable,
    JournalGap,
    WatchOverflow,
    MemoryPressure,
    MemoryCritical,
    DiskFull,
    ScannerHold,
    BatterySaver,
    SecondProcess,
    Rebuild,
    Rewrite,
    Crash,
}

impl OpKind {
    pub const ALL: [OpKind; 62] = [
        OpKind::CreateFile,
        OpKind::CreateFolder,
        OpKind::EditInPlace,
        OpKind::TouchTime,
        OpKind::SaveByRename,
        OpKind::CaseRenameFile,
        OpKind::CaseRenameFolder,
        OpKind::RenameFolder,
        OpKind::RenameChain,
        OpKind::Swap,
        OpKind::DeleteRecreateFile,
        OpKind::DeleteRecreateFolder,
        OpKind::CreateThenDelete,
        OpKind::MoveThenRenameDestination,
        OpKind::MoveFile,
        OpKind::MoveSubtree,
        OpKind::MoveIntoExcluded,
        OpKind::MoveOutOfExcluded,
        OpKind::MoveBetweenRoots,
        OpKind::MoveAcrossUnits,
        OpKind::MoveToRecycleBin,
        OpKind::DeleteFile,
        OpKind::DeleteSubtree,
        OpKind::HardLink,
        OpKind::WriteThroughLink,
        OpKind::WideFolderEdit,
        OpKind::Hide,
        OpKind::Unhide,
        OpKind::Hydrate,
        OpKind::Dehydrate,
        OpKind::ReparseAdd,
        OpKind::ReparseRemove,
        OpKind::CasePair,
        OpKind::CaseFlagClear,
        OpKind::IgnoreWrite,
        OpKind::IgnoreRemove,
        OpKind::GitAppear,
        OpKind::GitVanish,
        OpKind::InfoExcludeChange,
        OpKind::GitconfigChange,
        OpKind::GlobalExcludesChange,
        OpKind::ExclusionAdd,
        OpKind::ExclusionRemove,
        OpKind::RootAdd,
        OpKind::RootRemove,
        OpKind::NoiseBump,
        OpKind::DefaultsBump,
        OpKind::VolumeGone,
        OpKind::Busy,
        OpKind::Failing,
        OpKind::RefusedReadable,
        OpKind::JournalGap,
        OpKind::WatchOverflow,
        OpKind::MemoryPressure,
        OpKind::MemoryCritical,
        OpKind::DiskFull,
        OpKind::ScannerHold,
        OpKind::BatterySaver,
        OpKind::SecondProcess,
        OpKind::Rebuild,
        OpKind::Rewrite,
        OpKind::Crash,
    ];

    /// How often it is drawn, out of the sum.
    fn weight(self) -> u32 {
        match self {
            OpKind::CreateFile | OpKind::EditInPlace => 8,
            OpKind::CreateFolder | OpKind::TouchTime | OpKind::DeleteFile => 5,
            OpKind::SaveByRename | OpKind::MoveFile | OpKind::RenameFolder => 4,
            OpKind::VolumeGone | OpKind::SecondProcess | OpKind::Crash | OpKind::DiskFull => 1,
            // Each needs its source and destination folders still in place, which the other
            // operations often move away.
            OpKind::MoveIntoExcluded => 12,
            OpKind::MoveOutOfExcluded | OpKind::MoveBetweenRoots => 14,
            _ => 2,
        }
    }
}

/// Where inside the index's own steps an operation lands (design 11.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Point {
    /// After the k-th record read of a batch.
    AfterRecordRead(u32),
    /// Inside the k-th listing of a batch, between entry j and j + 1.
    InsideListing { listing: u32, entry: u32 },
    /// Between a compare crawl's listing and its append.
    CrawlListingThenAppend,
    /// Between a journal-less unit's listing and its arm.
    ListThenArm,
    /// Between a batch's last listing and its commit.
    BeforeCommit,
    /// Between two steps of a rebuild.
    InsideRebuild(u32),
    /// Between two steps of a switch.
    InsideSwitch(u32),
    /// Between two steps of a list rewrite.
    InsideRewrite(u32),
    /// Between a publish and the search thread's mapping of what it names.
    PublishThenMap,
}

/// A point's kind, for coverage.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PointKind {
    AfterRecordRead,
    InsideListing,
    CrawlListingThenAppend,
    ListThenArm,
    BeforeCommit,
    InsideRebuild,
    InsideSwitch,
    InsideRewrite,
    PublishThenMap,
}

impl PointKind {
    pub const ALL: [PointKind; 9] = [
        PointKind::AfterRecordRead,
        PointKind::InsideListing,
        PointKind::CrawlListingThenAppend,
        PointKind::ListThenArm,
        PointKind::BeforeCommit,
        PointKind::InsideRebuild,
        PointKind::InsideSwitch,
        PointKind::InsideRewrite,
        PointKind::PublishThenMap,
    ];
}

impl Point {
    pub fn kind(self) -> PointKind {
        match self {
            Point::AfterRecordRead(_) => PointKind::AfterRecordRead,
            Point::InsideListing { .. } => PointKind::InsideListing,
            Point::CrawlListingThenAppend => PointKind::CrawlListingThenAppend,
            Point::ListThenArm => PointKind::ListThenArm,
            Point::BeforeCommit => PointKind::BeforeCommit,
            Point::InsideRebuild(_) => PointKind::InsideRebuild,
            Point::InsideSwitch(_) => PointKind::InsideSwitch,
            Point::InsideRewrite(_) => PointKind::InsideRewrite,
            Point::PublishThenMap => PointKind::PublishThenMap,
        }
    }
}

/// The kinds of write a crash can stop at (the fake store's log).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum WriteKind {
    Write,
    Flush,
    Rename,
    Delete,
    Lock,
}

impl WriteKind {
    pub const ALL: [WriteKind; 5] = [
        WriteKind::Write,
        WriteKind::Flush,
        WriteKind::Rename,
        WriteKind::Delete,
        WriteKind::Lock,
    ];
}

/// Which file a scanner holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Held {
    Current,
    List,
    OldBase,
}

/// What an operation asks of the platform beside the disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Platform {
    /// A folder answers 32 (busy) or another code (failing) until step `until`.
    Busy {
        unit: UnitId,
        path: Rel,
        until: u64,
        failing: bool,
    },
    /// The unit's change source records a security change for a folder made readable.
    SecurityRecord {
        unit: UnitId,
        path: Rel,
    },
    /// The journal loses its history (the cursor falls below its first record).
    JournalGap {
        unit: UnitId,
    },
    /// The watch overflows.
    WatchOverflow {
        unit: UnitId,
    },
    /// The unit returns at step `until`.
    GoneUntil {
        unit: UnitId,
        until: u64,
    },
    /// Memory reads Pressure (or Critical) until step `until`.
    Memory {
        critical: bool,
        until: u64,
    },
    /// Every write and growth fails until step `until`.
    DiskFull {
        until: u64,
    },
    /// A scanner holds a file of the index until step `until`, sharing delete or not.
    Hold {
        file: Held,
        until: u64,
        delete_sharing: bool,
    },
    BatterySaver {
        on: bool,
    },
    /// A second process opens the same data folder.
    SecondProcess,
    /// A rebuild or a list rewrite starts and runs while operations continue.
    Rebuild,
    Rewrite,
    /// The process stops at the `nth` coming write of `kind`.
    Crash {
        kind: WriteKind,
        nth: u32,
    },
}

/// One operation of a burst.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Op {
    pub kind: OpKind,
    pub actions: Vec<Action>,
    pub platform: Vec<Platform>,
    /// Where it lands; `None` between steps.
    pub point: Option<Point>,
    /// The name classes its new names came from.
    pub classes: Vec<NameClass>,
    /// Whether it reused a name drawn earlier in its burst.
    pub reused: bool,
}

/// One step: a burst, then the index runs to rest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub number: u64,
    pub ops: Vec<Op>,
    /// The fake clock at the step's start, in seconds.
    pub now: u32,
}

/// The tiny bounds half the seeds run with (design 11.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bounds {
    pub cap: u32,
    pub dead: u32,
    pub priority: u32,
    pub rewrite_floor: u32,
    pub pending: u32,
    pub chunk: u32,
    pub wide: u32,
}

impl Bounds {
    pub const TINY: Bounds = Bounds {
        cap: 64,
        dead: 64,
        priority: 128,
        rewrite_floor: 4 * 1024,
        pending: 8,
        chunk: 16,
        wide: 512,
    };
    pub const FULL: Bounds = Bounds {
        cap: 65_536,
        dead: 65_536,
        priority: 131_072,
        rewrite_floor: 4 * 1024 * 1024,
        pending: 1_024,
        chunk: 4_096,
        wide: 70_000,
    };
}

/// The generator of one seed.
pub struct Generator {
    rng: Rng,
    pub seed: u64,
    pub bounds: Bounds,
    /// Entries of the wide folder: `bounds.wide` unless a run asks for fewer.
    pub wide: u32,
    now: u32,
    step: u64,
    made: u64,
    /// The names of this burst, reused.
    pool: Vec<Name>,
    /// Steps at which a scheduled operation comes back (a unit returning).
    returns: BTreeMap<u64, Vec<Op>>,
    /// Units past `GROWTH` entries this step.
    full: Vec<UnitId>,
}

/// The most entries a unit grows to before creates pause, the wide folder aside.
pub const GROWTH: usize = 150;

pub const HOME: &str = "C:\\Users\\me";
pub const EXCLUDED: &str = "C:\\Users\\me\\Apple\\MobileSync";
pub const SUB_ROOT: &str = "C:\\Users\\me\\AppData\\Local\\work";
pub const START: u32 = 1_790_000_000;

fn name(text: &str) -> Name {
    Name::new(text)
}

fn rel(parts: &[&str]) -> Rel {
    parts.iter().map(|part| name(part)).collect()
}

/// The disk every seed starts from: a home with repositories, a worktree, a `.jj`
/// repository, noise, a hidden folder, a default exclusion and a sub-root inside a noise
/// folder; the system folders; a second journal volume; a journal-less stick.
pub fn world(wide: u32) -> Model {
    let _ = wide;
    let t = START - 86_400 * 30;
    let mut key = 1u64;
    let mut folder = |text: &str| {
        key += 1;
        Node::folder(name(text), key, t)
    };
    let file = |text: &str, kib: u32| Node::file(name(text), kib, t);
    let rule = |text: &str, content: &str| {
        let mut node = Node::file(name(text), 1, t);
        node.content = content.as_bytes().to_vec();
        node
    };
    let with = |mut node: Node, children: Vec<Node>| {
        node.children = children;
        node
    };

    let app_git = with(
        folder(".git"),
        vec![
            with(folder("info"), vec![rule("exclude", "secret*\n")]),
            with(
                folder("worktrees"),
                vec![with(folder("wt"), vec![rule("commondir", "../..\n")])],
            ),
            file("HEAD", 1),
        ],
    );
    let app = with(
        folder("app"),
        vec![
            app_git,
            rule(".gitignore", "*.tmp\nout/\n"),
            with(
                folder("src"),
                vec![file("main.rs", 4), file("lib.rs", 2), file("secret.key", 1)],
            ),
            with(folder("out"), vec![file("app.exe", 900)]),
            with(folder("target"), vec![file("debug.bin", 100)]),
            file("notes.tmp", 1),
            file("README.md", 3),
        ],
    );
    let worktree = with(
        folder("app-wt"),
        vec![
            rule(
                ".git",
                "gitdir: C:\\Users\\me\\Projects\\app\\.git\\worktrees\\wt\n",
            ),
            file("main.rs", 4),
            file("secret.txt", 1),
            file("build.log", 2),
        ],
    );
    let lib = with(
        folder("lib"),
        vec![
            with(folder(".jj"), vec![file("repo", 1)]),
            rule(".gitignore", "gen/\n"),
            rule(".ignore", "*.bak\n"),
            with(folder("gen"), vec![file("made.rs", 1)]),
            file("lib.rs", 2),
            file("old.bak", 1),
        ],
    );
    let mut hidden = folder("Private");
    hidden.hidden = true;
    hidden.children = vec![file("diary.txt", 2)];
    let mut sensitive = folder("Case");
    sensitive.case_sensitive = true;
    sensitive.children = vec![file("Makefile", 1), file("makefile", 1)];
    let home = with(
        folder("me"),
        vec![
            rule(
                ".gitconfig",
                "[core]\n\texcludesFile = ~/.config/git/ignore\n",
            ),
            with(
                folder(".config"),
                vec![with(folder("git"), vec![rule("ignore", "*.log\n")])],
            ),
            with(
                folder("Documents"),
                vec![
                    file("report final.docx", 40),
                    file("salesreportfinal.xlsx", 80),
                    file("Octo", 1),
                    file("Octo-wt", 1),
                    file("Octo x", 1),
                    with(
                        folder("Taxes"),
                        vec![file("2025.pdf", 300), file("receipt.jpg", 120)],
                    ),
                ],
            ),
            with(folder("Projects"), vec![app, worktree, lib]),
            with(
                folder("AppData"),
                vec![with(
                    folder("Local"),
                    vec![
                        with(
                            folder("work"),
                            vec![
                                file("draft.md", 2),
                                with(folder("node_modules"), vec![file("x.js", 1)]),
                            ],
                        ),
                        file("cache.db", 500),
                    ],
                )],
            ),
            with(
                folder("Apple"),
                vec![with(folder("MobileSync"), vec![file("backup.plist", 9)])],
            ),
            with(folder("node_modules"), vec![file("left-pad.js", 1)]),
            with(folder(".vscode"), vec![file("settings.json", 1)]),
            hidden,
            sensitive,
            with(
                folder("Downloads"),
                vec![file("setup.exe", 2_000), file("photo.png", 700)],
            ),
        ],
    );
    let c = with(
        Node::folder(Name::new(""), 1, t),
        vec![
            with(
                folder("Users"),
                vec![home, with(folder("Public"), vec![file("desktop.ini", 1)])],
            ),
            with(folder("Windows"), vec![file("explorer.exe", 4_000)]),
            with(
                folder("Program Files"),
                vec![with(folder("App"), vec![file("app.dll", 300)])],
            ),
            with(folder("$Recycle.Bin"), vec![]),
            file("pagefile.sys", 9_000_000),
        ],
    );
    let d = with(
        Node::folder(Name::new(""), 1, t),
        vec![
            with(
                folder("Data"),
                vec![
                    file("records.csv", 64),
                    with(folder("Old"), vec![file("a.txt", 1)]),
                ],
            ),
            with(
                folder("Media"),
                vec![file("song.mp3", 4_000), file("Song.MP3.bak", 4_000)],
            ),
        ],
    );
    let e = with(
        Node::folder(Name::new(""), 1, t),
        vec![with(
            folder("Stick"),
            vec![
                file("notes.txt", 1),
                with(folder("Long Folder Name"), vec![file("a b c.txt", 1)]),
            ],
        )],
    );
    let units = vec![
        Unit {
            id: 0,
            mount: "C:".into(),
            source: Source::Journal,
            present: true,
            root: c,
        },
        Unit {
            id: 1,
            mount: "D:".into(),
            source: Source::Journal,
            present: true,
            root: d,
        },
        Unit {
            id: 2,
            mount: "E:".into(),
            source: Source::Watch,
            present: true,
            root: e,
        },
    ];
    let env = Env {
        home: Some(PathBuf::from(HOME)),
        xdg_config_home: None,
        git_config_global: None,
        git_config_system: None,
    };
    let scope = Scope::today(
        vec!["C:\\".into(), "D:\\".into(), "E:\\".into(), SUB_ROOT.into()],
        vec![EXCLUDED.into()],
        env,
        PathBuf::from(HOME),
    );
    Model::new(units, scope)
}

/// A path's written form for scope lists.
fn written(model: &Model, unit: UnitId, path: &[Name]) -> Option<String> {
    model.path_of(unit, path)
}

/// Every entry of a unit with its path, depth first.
fn walk<'a>(node: &'a Node, path: &mut Rel, out: &mut Vec<(Rel, &'a Node)>) {
    for child in &node.children {
        path.push(child.name.clone());
        out.push((path.clone(), child));
        walk(child, path, out);
        path.pop();
    }
}

impl Generator {
    pub fn new(seed: u64) -> Self {
        let bounds = if seed % 2 == 0 {
            Bounds::TINY
        } else {
            Bounds::FULL
        };
        Self {
            rng: Rng::new(seed),
            seed,
            bounds,
            // The tiny seeds' wide folder is 512 entries, as 11.4 says. The full seeds' 70,000
            // is for the engine's release runs from F1.2 on; a toy that re-crawls everything
            // at every batch takes it at 64.
            wide: if seed % 2 == 0 { bounds.wide } else { 64 },
            now: START,
            step: 0,
            made: 0,
            pool: Vec::new(),
            returns: BTreeMap::new(),
            full: Vec::new(),
        }
    }

    pub fn now(&self) -> u32 {
        self.now
    }

    /// A new name of a random class.
    fn fresh(&mut self) -> (Name, NameClass) {
        self.made += 1;
        let class = match self.rng.below(100) {
            0..=59 => NameClass::Plain,
            60..=69 => NameClass::AroundBackslash,
            70..=77 => NameClass::CasePair,
            78..=85 => NameClass::UpcasePair,
            86..=89 => NameClass::Surrogate,
            90..=93 => NameClass::Long,
            _ => NameClass::ShortAlias,
        };
        let serial = self.made;
        let plain = |rng: &mut Rng| -> String {
            let len = 2 + rng.below(8);
            let mut text: String = (0..len).map(|_| PLAIN[rng.below(PLAIN.len())]).collect();
            text = text.trim().to_string();
            if text.is_empty() || text.ends_with('.') {
                text.push('q');
            }
            text
        };
        let made = match class {
            NameClass::Plain => {
                let stem = plain(&mut self.rng);
                let ext =
                    ["", ".txt", ".rs", ".md", ".log", ".tmp", ".pdf", ".bak"][self.rng.below(8)];
                Name::new(&format!("{stem}{serial}{ext}"))
            }
            NameClass::AroundBackslash => {
                let tail = [" ", "-", "\\x", "_", "."][self.rng.below(5)].replace('\\', "");
                Name::new(&format!("Octo{tail}{serial}"))
            }
            NameClass::CasePair => {
                let stem = plain(&mut self.rng);
                let text = format!("{stem}{serial}");
                if self.rng.chance(50) {
                    Name::new(&text.to_uppercase())
                } else {
                    Name::new(&text.to_lowercase())
                }
            }
            NameClass::UpcasePair => {
                let (one, two) = UPCASE_PAIRS[self.rng.below(UPCASE_PAIRS.len())];
                let pick = if self.rng.chance(50) { one } else { two };
                Name::new(&format!("{pick}elvin{serial}"))
            }
            NameClass::Surrogate => {
                let mut units: Vec<u16> = format!("half{serial}").encode_utf16().collect();
                units.insert(2, 0xD800 + self.rng.below(0x400) as u16);
                Name::from_units(units)
            }
            NameClass::Long => {
                let mut text = format!("long{serial}");
                while text.encode_utf16().count() < 255 {
                    text.push(PLAIN[6 + self.rng.below(12)]);
                }
                Name::new(&text)
            }
            NameClass::ShortAlias => Name::new(&format!("Long Folder Name {serial}.txt")),
        };
        (made, class)
    }

    /// A name for this burst: half the time one drawn earlier in it.
    fn burst_name(&mut self) -> (Name, Option<NameClass>, bool) {
        if !self.pool.is_empty() && self.rng.chance(50) {
            let index = self.rng.below(self.pool.len());
            return (self.pool[index].clone(), None, true);
        }
        let (made, class) = self.fresh();
        self.pool.push(made.clone());
        (made, Some(class), false)
    }

    /// The next step.
    pub fn step(&mut self, model: &Model) -> Step {
        self.step += 1;
        self.now += 60 + self.rng.below(3_600) as u32;
        self.pool.clear();
        // A unit past its size takes no new entries this step, so trees stay the size the
        // harness checks quickly, the wide folder aside.
        self.full = model
            .units
            .iter()
            .filter(|unit| {
                let wide = unit
                    .root
                    .exact(&name("Wide"))
                    .map_or(0, |at| unit.root.children[at].count());
                unit.root.count() - wide > GROWTH
            })
            .map(|unit| unit.id)
            .collect();
        let mut ops: Vec<Op> = self.returns.remove(&self.step).unwrap_or_default();
        let count = 1 + self.rng.below(64);
        // The burst's focus: a folder whose subtree half the burst works in.
        let focus = self
            .random_entry(model, true, None)
            .map(|(unit, path, _)| (unit, path));
        for at in 0..count {
            let local = if at % 2 == 0 { focus.clone() } else { None };
            if let Some(mut op) = self.op(model, local) {
                if self.rng.chance(30) {
                    op.point = Some(self.point());
                }
                ops.push(op);
            }
        }
        Step {
            number: self.step,
            ops,
            now: self.now,
        }
    }

    fn point(&mut self) -> Point {
        match self.rng.below(9) {
            0 => Point::AfterRecordRead(self.rng.below(8) as u32),
            1 => Point::InsideListing {
                listing: self.rng.below(12) as u32,
                entry: self.rng.below(6) as u32,
            },
            2 => Point::CrawlListingThenAppend,
            3 => Point::ListThenArm,
            4 => Point::BeforeCommit,
            5 => Point::InsideRebuild(self.rng.below(4) as u32),
            6 => Point::InsideSwitch(self.rng.below(3) as u32),
            7 => Point::InsideRewrite(self.rng.below(3) as u32),
            _ => Point::PublishThenMap,
        }
    }

    /// A random entry of a present unit, a folder when `folders`, below `inside` when given:
    /// one reservoir pass, cloning only the paths it keeps, never a subtree.
    fn random_entry(
        &mut self,
        model: &Model,
        folders: bool,
        inside: Option<&(UnitId, Rel)>,
    ) -> Option<(UnitId, Rel, Node)> {
        let unit = match inside {
            Some((unit, _)) => model.unit(*unit)?,
            None => {
                let present: Vec<&Unit> = model.units.iter().filter(|unit| unit.present).collect();
                *self.rng.pick(&present)?
            }
        };
        let start = match inside {
            Some((_, path)) => model.node(unit.id, path)?,
            None => &unit.root,
        };
        let base = inside.map(|(_, path)| path.clone()).unwrap_or_default();
        let mut seen = 0usize;
        let mut kept: Option<Rel> = None;
        if folders && inside.is_some() && start.kind == Kind::Folder {
            seen = 1;
            kept = Some(base.clone());
        }
        // The wide folder's own entries are picked only by its own operation.
        fn visit<'a>(
            node: &'a Node,
            folders: bool,
            path: &mut Vec<&'a Name>,
            base: &Rel,
            seen: &mut usize,
            kept: &mut Option<Rel>,
            rng: &mut Rng,
        ) {
            if node.children.len() > 256 {
                return;
            }
            for child in &node.children {
                path.push(&child.name);
                if (child.kind == Kind::Folder) == folders {
                    *seen += 1;
                    if rng.below(*seen) == 0 {
                        *kept = Some(
                            base.iter()
                                .cloned()
                                .chain(path.iter().map(|name| (*name).clone()))
                                .collect(),
                        );
                    }
                }
                if child.kind == Kind::Folder {
                    visit(child, folders, path, base, seen, kept, rng);
                }
                path.pop();
            }
        }
        visit(
            start,
            folders,
            &mut Vec::new(),
            &base,
            &mut seen,
            &mut kept,
            &mut self.rng,
        );
        let path = kept?;
        let node = model.node(unit.id, &path)?;
        // The node without its subtree: callers read its own facts, and its size.
        let alone = Node {
            name: node.name.clone(),
            kind: node.kind,
            kib: node.kib,
            time: node.time,
            hidden: node.hidden,
            recall: node.recall,
            reparse: node.reparse,
            refused: node.refused,
            case_sensitive: node.case_sensitive,
            key: node.key,
            link: node.link,
            content: node.content.clone(),
            children: Vec::new(),
        };
        Some((unit.id, path, alone))
    }

    fn random_file(
        &mut self,
        model: &Model,
        inside: &Option<(UnitId, Rel)>,
    ) -> Option<(UnitId, Rel, Node)> {
        self.random_entry(model, false, inside.as_ref())
            .or_else(|| self.random_entry(model, false, None))
    }

    fn random_folder(
        &mut self,
        model: &Model,
        inside: &Option<(UnitId, Rel)>,
    ) -> Option<(UnitId, Rel, Node)> {
        self.random_entry(model, true, inside.as_ref())
            .or_else(|| self.random_entry(model, true, None))
    }

    fn draw_kind(&mut self) -> OpKind {
        let total: u32 = OpKind::ALL.iter().map(|kind| kind.weight()).sum();
        let mut at = self.rng.below(total as usize) as u32;
        for kind in OpKind::ALL {
            if at < kind.weight() {
                return kind;
            }
            at -= kind.weight();
        }
        OpKind::CreateFile
    }

    fn op(&mut self, model: &Model, local: Option<(UnitId, Rel)>) -> Option<Op> {
        for _ in 0..8 {
            let kind = self.draw_kind();
            if let Some(op) = self.build(model, kind, &local) {
                return Some(op);
            }
        }
        None
    }

    fn plain(kind: OpKind, actions: Vec<Action>) -> Op {
        Op {
            kind,
            actions,
            platform: Vec::new(),
            point: None,
            classes: Vec::new(),
            reused: false,
        }
    }

    fn until(&mut self) -> u64 {
        self.step + 1 + self.rng.below(3) as u64
    }

    fn build(&mut self, model: &Model, kind: OpKind, local: &Option<(UnitId, Rel)>) -> Option<Op> {
        let now = self.now;
        let mut classes = Vec::new();
        let mut reused = false;
        let mut new_name = |this: &mut Self| {
            let (made, class, again) = this.burst_name();
            classes.extend(class);
            reused |= again;
            made
        };
        let kib = 1 + self.rng.below(5_000) as u32;
        let actions: Vec<Action> = match kind {
            OpKind::CreateFile | OpKind::CreateFolder => {
                let (unit, parent, _) = self.random_folder(model, local)?;
                if self.full.contains(&unit) {
                    return None;
                }
                let made = new_name(self);
                vec![Action::Create {
                    unit,
                    parent,
                    name: made,
                    kind: if kind == OpKind::CreateFile {
                        Kind::File
                    } else {
                        Kind::Folder
                    },
                    kib: if kind == OpKind::CreateFile { kib } else { 0 },
                    hidden: false,
                    content: Vec::new(),
                }]
            }
            OpKind::EditInPlace => {
                let (unit, path, _) = self.random_file(model, local)?;
                vec![Action::Write { unit, path, kib }]
            }
            OpKind::TouchTime => {
                let (unit, path, _) = self.random_file(model, local)?;
                vec![Action::Touch { unit, path }]
            }
            OpKind::SaveByRename => {
                let (unit, path, node) = self.random_file(model, local)?;
                let (target, above) = path.split_last()?;
                let temp = Name::new(&format!("{}.~tmp{}", node.name.lossy(), self.made));
                vec![
                    Action::Create {
                        unit,
                        parent: above.to_vec(),
                        name: temp.clone(),
                        kind: Kind::File,
                        kib,
                        hidden: false,
                        content: Vec::new(),
                    },
                    Action::Rename {
                        unit,
                        from: [above, &[temp]].concat(),
                        parent: above.to_vec(),
                        name: target.clone(),
                    },
                ]
            }
            OpKind::CaseRenameFile | OpKind::CaseRenameFolder => {
                let (unit, path, node) = if kind == OpKind::CaseRenameFile {
                    self.random_file(model, local)?
                } else {
                    self.random_folder(model, local)?
                };
                let (_, above) = path.split_last()?;
                let text = node.name.to_str()?;
                let flipped: String = text
                    .chars()
                    .map(|c| {
                        if c.is_lowercase() {
                            c.to_uppercase().next().unwrap_or(c)
                        } else {
                            c.to_lowercase().next().unwrap_or(c)
                        }
                    })
                    .collect();
                if flipped == text {
                    return None;
                }
                vec![Action::Rename {
                    unit,
                    from: path.clone(),
                    parent: above.to_vec(),
                    name: Name::new(&flipped),
                }]
            }
            OpKind::RenameFolder => {
                let (unit, path, _) = self.random_folder(model, local)?;
                let (_, above) = path.split_last()?;
                let made = new_name(self);
                vec![Action::Rename {
                    unit,
                    from: path.clone(),
                    parent: above.to_vec(),
                    name: made,
                }]
            }
            OpKind::RenameChain => {
                // A to B, then C to A, in one burst.
                let (unit, a, _) = self.random_file(model, local)?;
                let (a_name, above) = a.split_last()?;
                let folder = model.node(unit, above)?;
                let c = folder
                    .children
                    .iter()
                    .find(|child| child.name != *a_name && child.kind == Kind::File)?;
                let b = new_name(self);
                vec![
                    Action::Rename {
                        unit,
                        from: a.clone(),
                        parent: above.to_vec(),
                        name: b,
                    },
                    Action::Rename {
                        unit,
                        from: [above, &[c.name.clone()]].concat(),
                        parent: above.to_vec(),
                        name: a_name.clone(),
                    },
                ]
            }
            OpKind::Swap => {
                let folders = self.rng.chance(50);
                let (unit, a, _) = self.random_entry(model, folders, local.as_ref())?;
                let (a_name, above) = a.split_last()?;
                let folder = model.node(unit, above)?;
                let kind_a = model.node(unit, &a)?.kind;
                let c = folder
                    .children
                    .iter()
                    .find(|child| child.name != *a_name && child.kind == kind_a)?;
                let temp = Name::new(&format!("swap~{}", self.made));
                let c_path = [above, &[c.name.clone()]].concat();
                vec![
                    Action::Rename {
                        unit,
                        from: a.clone(),
                        parent: above.to_vec(),
                        name: temp.clone(),
                    },
                    Action::Rename {
                        unit,
                        from: c_path,
                        parent: above.to_vec(),
                        name: a_name.clone(),
                    },
                    Action::Rename {
                        unit,
                        from: [above, &[temp]].concat(),
                        parent: above.to_vec(),
                        name: c.name.clone(),
                    },
                ]
            }
            OpKind::DeleteRecreateFile | OpKind::DeleteRecreateFolder => {
                let file = kind == OpKind::DeleteRecreateFile;
                let (unit, path, node) = if file {
                    self.random_file(model, local)?
                } else {
                    self.random_folder(model, local)?
                };
                let (_, above) = path.split_last()?;
                vec![
                    Action::Delete {
                        unit,
                        path: path.clone(),
                    },
                    Action::Create {
                        unit,
                        parent: above.to_vec(),
                        name: node.name.clone(),
                        kind: node.kind,
                        kib: if file { kib } else { 0 },
                        hidden: false,
                        content: node.content.clone(),
                    },
                ]
            }
            OpKind::CreateThenDelete => {
                let (unit, parent, _) = self.random_folder(model, local)?;
                let temp = new_name(self);
                vec![
                    Action::Create {
                        unit,
                        parent: parent.clone(),
                        name: temp.clone(),
                        kind: Kind::File,
                        kib,
                        hidden: false,
                        content: Vec::new(),
                    },
                    Action::Delete {
                        unit,
                        path: [parent.as_slice(), &[temp]].concat(),
                    },
                ]
            }
            OpKind::MoveThenRenameDestination => {
                let folders = self.rng.chance(50);
                let (unit, path, node) = self.random_entry(model, folders, local.as_ref())?;
                let (to_unit, to, _) = self.random_folder(model, &Some((unit, Vec::new())))?;
                if to_unit != unit {
                    return None;
                }
                let renamed = new_name(self);
                vec![
                    Action::Rename {
                        unit,
                        from: path,
                        parent: to.clone(),
                        name: node.name.clone(),
                    },
                    Action::Rename {
                        unit,
                        from: [to.as_slice(), &[node.name.clone()]].concat(),
                        parent: to,
                        name: renamed,
                    },
                ]
            }
            OpKind::MoveFile | OpKind::MoveSubtree => {
                let file = kind == OpKind::MoveFile;
                let (unit, path, node) = if file {
                    self.random_file(model, local)?
                } else {
                    self.random_folder(model, local)?
                };
                let (_, to, _) = self.random_folder(model, &Some((unit, Vec::new())))?;
                vec![Action::Rename {
                    unit,
                    from: path,
                    parent: to,
                    name: node.name,
                }]
            }
            OpKind::MoveIntoExcluded | OpKind::MoveOutOfExcluded | OpKind::MoveBetweenRoots => {
                let home = model.locate(std::path::Path::new(HOME))?.1;
                let excluded = model.locate(std::path::Path::new(EXCLUDED))?.1;
                let sub = model.locate(std::path::Path::new(SUB_ROOT))?.1;
                // Home's side is its Documents, which holds neither the excluded folder nor
                // the sub-root.
                let documents = model
                    .locate(std::path::Path::new("C:\\Users\\me\\Documents"))?
                    .1;
                let (from_root, to_root) = match kind {
                    OpKind::MoveIntoExcluded => (documents.clone(), excluded),
                    OpKind::MoveOutOfExcluded => (excluded, documents.clone()),
                    _ => {
                        if self.rng.chance(50) {
                            (documents.clone(), sub)
                        } else {
                            (sub, documents.clone())
                        }
                    }
                };
                let _ = home;
                let folders = self.rng.chance(40);
                let (_, path, node) = self.random_entry(model, folders, Some(&(0, from_root)))?;
                if path.starts_with(&to_root) || to_root.starts_with(&path) {
                    return None;
                }
                vec![Action::Rename {
                    unit: 0,
                    from: path,
                    parent: to_root,
                    name: node.name,
                }]
            }
            OpKind::MoveAcrossUnits => {
                let (unit, path, node) = self.random_file(model, local)?;
                let others: Vec<UnitId> = model
                    .units
                    .iter()
                    .filter(|other| other.present && other.id != unit)
                    .map(|other| other.id)
                    .collect();
                let to_unit = *self.rng.pick(&others)?;
                let (_, to, _) = self.random_folder(model, &Some((to_unit, Vec::new())))?;
                vec![
                    Action::Create {
                        unit: to_unit,
                        parent: to,
                        name: node.name.clone(),
                        kind: Kind::File,
                        kib: node.kib,
                        hidden: false,
                        content: node.content.clone(),
                    },
                    Action::Delete { unit, path },
                ]
            }
            OpKind::MoveToRecycleBin => {
                let folders = self.rng.chance(40);
                let (_, path, node) = self.random_entry(model, folders, Some(&(0, Vec::new())))?;
                if path
                    .first()
                    .is_some_and(|first| first.lossy() == "$Recycle.Bin")
                {
                    return None;
                }
                let recycled = Name::new(&format!(
                    "$R{}{}",
                    self.made,
                    node.name.lossy().chars().take(4).collect::<String>()
                ));
                self.made += 1;
                vec![Action::Rename {
                    unit: 0,
                    from: path,
                    parent: rel(&["$Recycle.Bin"]),
                    name: recycled,
                }]
            }
            OpKind::DeleteFile => {
                let (unit, path, _) = self.random_file(model, local)?;
                vec![Action::Delete { unit, path }]
            }
            OpKind::DeleteSubtree => {
                let (unit, path, _) = self.random_folder(model, local)?;
                if path.is_empty() || model.node(unit, &path)?.count() > 200 {
                    return None;
                }
                vec![Action::Delete { unit, path }]
            }
            OpKind::HardLink => {
                let (unit, path, _) = self.random_file(model, local)?;
                if self.full.contains(&unit) {
                    return None;
                }
                let (_, to, _) = self.random_folder(model, &Some((unit, Vec::new())))?;
                let made = new_name(self);
                vec![Action::Link {
                    unit,
                    from: path,
                    parent: to,
                    name: made,
                }]
            }
            OpKind::WriteThroughLink => {
                let unit = &model.units[self.rng.below(model.units.len())];
                let mut all = Vec::new();
                walk(&unit.root, &mut Vec::new(), &mut all);
                let linked: Vec<Rel> = all
                    .into_iter()
                    .filter(|(_, node)| node.link != 0)
                    .map(|(path, _)| path)
                    .collect();
                let path = self.rng.pick(&linked)?.clone();
                vec![Action::Write {
                    unit: unit.id,
                    path,
                    kib,
                }]
            }
            OpKind::WideFolderEdit => {
                let wide = rel(&["Wide"]);
                match model.node(1, &wide) {
                    None => {
                        let mut actions = vec![Action::Create {
                            unit: 1,
                            parent: Vec::new(),
                            name: name("Wide"),
                            kind: Kind::Folder,
                            kib: 0,
                            hidden: false,
                            content: Vec::new(),
                        }];
                        for at in 0..self.wide {
                            actions.push(Action::Create {
                                unit: 1,
                                parent: wide.clone(),
                                name: Name::new(&format!("w{at:05}.dat")),
                                kind: Kind::File,
                                kib: 1 + at % 97,
                                hidden: false,
                                content: Vec::new(),
                            });
                        }
                        actions
                    }
                    Some(folder) if !folder.children.is_empty() => {
                        let child = folder.children[self.rng.below(folder.children.len())]
                            .name
                            .clone();
                        vec![Action::Write {
                            unit: 1,
                            path: [wide.as_slice(), &[child]].concat(),
                            kib,
                        }]
                    }
                    Some(_) => return None,
                }
            }
            OpKind::Hide | OpKind::Unhide => {
                let folders = self.rng.chance(50);
                let (unit, path, _) = self.random_entry(model, folders, local.as_ref())?;
                vec![Action::Hidden {
                    unit,
                    path,
                    on: kind == OpKind::Hide,
                }]
            }
            OpKind::Hydrate | OpKind::Dehydrate => {
                let (unit, path, _) = self.random_folder(model, local)?;
                if path.is_empty() {
                    return None;
                }
                vec![Action::Recall {
                    unit,
                    path,
                    on: kind == OpKind::Dehydrate,
                }]
            }
            OpKind::ReparseAdd | OpKind::ReparseRemove => {
                let (unit, path, _) = self.random_folder(model, local)?;
                if path.is_empty() {
                    return None;
                }
                vec![Action::Reparse {
                    unit,
                    path,
                    on: kind == OpKind::ReparseAdd,
                }]
            }
            OpKind::CasePair => {
                let (unit, path, _) = self.random_folder(model, local)?;
                let stem = format!("Pair{}", self.made);
                self.made += 1;
                vec![
                    Action::CaseSensitive {
                        unit,
                        path: path.clone(),
                        on: true,
                    },
                    Action::Create {
                        unit,
                        parent: path.clone(),
                        name: Name::new(&stem),
                        kind: Kind::File,
                        kib,
                        hidden: false,
                        content: Vec::new(),
                    },
                    Action::Create {
                        unit,
                        parent: path,
                        name: Name::new(&stem.to_lowercase()),
                        kind: Kind::File,
                        kib,
                        hidden: false,
                        content: Vec::new(),
                    },
                ]
            }
            OpKind::CaseFlagClear => {
                let (unit, path, _) = self.random_folder(model, local)?;
                vec![Action::CaseSensitive {
                    unit,
                    path,
                    on: false,
                }]
            }
            OpKind::IgnoreWrite | OpKind::IgnoreRemove => {
                let (unit, folder, _) = self.random_folder(model, local)?;
                let file = if self.rng.chance(60) {
                    ".gitignore"
                } else {
                    ".ignore"
                };
                let path = [folder.as_slice(), &[name(file)]].concat();
                if kind == OpKind::IgnoreRemove {
                    model.node(unit, &path)?;
                    vec![Action::Delete { unit, path }]
                } else {
                    let content = self.patterns();
                    match model.node(unit, &path) {
                        Some(_) => vec![Action::Content {
                            unit,
                            path,
                            content,
                        }],
                        None => vec![Action::Create {
                            unit,
                            parent: folder,
                            name: name(file),
                            kind: Kind::File,
                            kib: 1,
                            hidden: false,
                            content,
                        }],
                    }
                }
            }
            OpKind::GitAppear | OpKind::GitVanish => {
                let (unit, folder, _) = self.random_folder(model, local)?;
                let path = [folder.as_slice(), &[name(".git")]].concat();
                if kind == OpKind::GitVanish {
                    model.node(unit, &path)?;
                    vec![Action::Delete { unit, path }]
                } else if model.node(unit, &path).is_some() {
                    return None;
                } else if self.rng.chance(50) {
                    vec![Action::Create {
                        unit,
                        parent: folder,
                        name: name(".git"),
                        kind: Kind::Folder,
                        kib: 0,
                        hidden: false,
                        content: Vec::new(),
                    }]
                } else {
                    let content =
                        b"gitdir: C:\\Users\\me\\Projects\\app\\.git\\worktrees\\wt\n".to_vec();
                    vec![Action::Create {
                        unit,
                        parent: folder,
                        name: name(".git"),
                        kind: Kind::File,
                        kib: 1,
                        hidden: false,
                        content,
                    }]
                }
            }
            OpKind::InfoExcludeChange => {
                let path = model
                    .locate(std::path::Path::new(
                        "C:\\Users\\me\\Projects\\app\\.git\\info\\exclude",
                    ))?
                    .1;
                let content = self.patterns();
                vec![Action::Content {
                    unit: 0,
                    path,
                    content,
                }]
            }
            OpKind::GitconfigChange => {
                let path = model
                    .locate(std::path::Path::new("C:\\Users\\me\\.gitconfig"))?
                    .1;
                let content: &[u8] = match self.rng.below(3) {
                    0 => b"[core]\n\texcludesFile = ~/.config/git/ignore\n",
                    1 => b"[core]\n\texcludesFile = ~/Documents/global-excludes\n",
                    _ => b"[user]\n\tname = me\n",
                };
                vec![Action::Content {
                    unit: 0,
                    path,
                    content: content.to_vec(),
                }]
            }
            OpKind::GlobalExcludesChange => {
                let content = self.patterns();
                let target = if self.rng.chance(70) {
                    "C:\\Users\\me\\.config\\git\\ignore"
                } else {
                    "C:\\Users\\me\\Documents\\global-excludes"
                };
                match model.locate(std::path::Path::new(target)) {
                    Some((_, path))
                        if model
                            .node(0, &path)
                            .is_some_and(|node| node.kind == Kind::File) =>
                    {
                        vec![Action::Content {
                            unit: 0,
                            path,
                            content,
                        }]
                    }
                    _ => {
                        let parent = model.locate(std::path::Path::new(target).parent()?)?.1;
                        let file = std::path::Path::new(target)
                            .file_name()?
                            .to_str()?
                            .to_string();
                        vec![Action::Create {
                            unit: 0,
                            parent,
                            name: name(&file),
                            kind: Kind::File,
                            kib: 1,
                            hidden: false,
                            content,
                        }]
                    }
                }
            }
            OpKind::ExclusionAdd => {
                let (unit, path, _) = self.random_folder(model, local)?;
                if path.is_empty() {
                    return None;
                }
                vec![Action::AddExclusion(written(model, unit, &path)?)]
            }
            OpKind::ExclusionRemove => {
                let pick = self.rng.pick(&model.scope.excluded)?.clone();
                vec![Action::RemoveExclusion(pick)]
            }
            OpKind::RootAdd => {
                let (unit, path, _) = self.random_folder(model, local)?;
                if path.is_empty() {
                    return None;
                }
                // Only a folder the other roots' walks do not reach: a sub-root.
                let under = path.iter().any(|part| {
                    let text = part.lossy();
                    model.scope.noise.iter().any(|noise| *noise == text) || text.starts_with('.')
                });
                if !under {
                    return None;
                }
                vec![Action::AddRoot(written(model, unit, &path)?)]
            }
            OpKind::RootRemove => {
                let extra: Vec<String> = model
                    .scope
                    .roots
                    .iter()
                    .filter(|root| root.len() > 3)
                    .cloned()
                    .collect();
                let pick = self.rng.pick(&extra)?.clone();
                vec![Action::RemoveRoot(pick)]
            }
            OpKind::NoiseBump => {
                let candidates = ["out", "gen", "Taxes", "Old", ".venv"];
                let pick = candidates[self.rng.below(candidates.len())].to_string();
                if model.scope.noise.contains(&pick) {
                    vec![Action::RemoveNoise(pick)]
                } else {
                    vec![Action::AddNoise(pick)]
                }
            }
            OpKind::DefaultsBump => vec![Action::DefaultsBump],
            OpKind::VolumeGone => {
                // Not a unit already gone or due back: its window ends at its own return.
                let away: Vec<UnitId> = self
                    .returns
                    .values()
                    .flatten()
                    .flat_map(|op| op.actions.iter())
                    .filter_map(|action| match action {
                        Action::Present { unit, .. } => Some(*unit),
                        _ => None,
                    })
                    .collect();
                let present: Vec<UnitId> = model
                    .units
                    .iter()
                    .filter(|unit| unit.present && unit.id != 0 && !away.contains(&unit.id))
                    .map(|unit| unit.id)
                    .collect();
                let unit = *self.rng.pick(&present)?;
                let until = self.until();
                self.returns.entry(until).or_default().push(Self::plain(
                    OpKind::VolumeGone,
                    vec![Action::Present { unit, on: true }],
                ));
                let mut op = Self::plain(kind, vec![Action::Present { unit, on: false }]);
                op.platform.push(Platform::GoneUntil { unit, until });
                return Some(op);
            }
            OpKind::Busy | OpKind::Failing => {
                let (unit, path, _) = self.random_folder(model, local)?;
                let until = self.until();
                let mut op = Self::plain(kind, Vec::new());
                op.platform.push(Platform::Busy {
                    unit,
                    path,
                    until,
                    failing: kind == OpKind::Failing,
                });
                return Some(op);
            }
            OpKind::RefusedReadable => {
                let (unit, path, node) = self.random_folder(model, local)?;
                if path.is_empty() {
                    return None;
                }
                let mut op = Self::plain(
                    kind,
                    vec![Action::Refused {
                        unit,
                        path: path.clone(),
                        on: !node.refused,
                    }],
                );
                if node.refused && self.rng.chance(50) {
                    op.platform.push(Platform::SecurityRecord { unit, path });
                }
                return Some(op);
            }
            OpKind::JournalGap | OpKind::WatchOverflow => {
                let source = if kind == OpKind::JournalGap {
                    Source::Journal
                } else {
                    Source::Watch
                };
                let units: Vec<UnitId> = model
                    .units
                    .iter()
                    .filter(|unit| unit.source == source)
                    .map(|unit| unit.id)
                    .collect();
                let unit = *self.rng.pick(&units)?;
                let mut op = Self::plain(kind, Vec::new());
                op.platform.push(if kind == OpKind::JournalGap {
                    Platform::JournalGap { unit }
                } else {
                    Platform::WatchOverflow { unit }
                });
                return Some(op);
            }
            OpKind::MemoryPressure | OpKind::MemoryCritical => {
                let until = self.until();
                let mut op = Self::plain(kind, Vec::new());
                op.platform.push(Platform::Memory {
                    critical: kind == OpKind::MemoryCritical,
                    until,
                });
                return Some(op);
            }
            OpKind::DiskFull => {
                let until = self.until();
                let mut op = Self::plain(kind, Vec::new());
                op.platform.push(Platform::DiskFull { until });
                return Some(op);
            }
            OpKind::ScannerHold => {
                let until = self.until();
                let file = [Held::Current, Held::List, Held::OldBase][self.rng.below(3)];
                let mut op = Self::plain(kind, Vec::new());
                op.platform.push(Platform::Hold {
                    file,
                    until,
                    delete_sharing: self.rng.chance(50),
                });
                return Some(op);
            }
            OpKind::BatterySaver => {
                let mut op = Self::plain(kind, Vec::new());
                op.platform.push(Platform::BatterySaver {
                    on: self.rng.chance(50),
                });
                return Some(op);
            }
            OpKind::SecondProcess | OpKind::Rebuild | OpKind::Rewrite => {
                let mut op = Self::plain(kind, Vec::new());
                op.platform.push(match kind {
                    OpKind::SecondProcess => Platform::SecondProcess,
                    OpKind::Rebuild => Platform::Rebuild,
                    _ => Platform::Rewrite,
                });
                return Some(op);
            }
            OpKind::Crash => {
                let mut op = Self::plain(kind, Vec::new());
                let kind = WriteKind::ALL[self.rng.below(WriteKind::ALL.len())];
                // Up to the sixth coming write of the kind: a switch's last flush (of `CURRENT`)
                // is the fourth flush of a wake that commits, writes a tail and switches.
                op.platform.push(Platform::Crash {
                    kind,
                    nth: self.rng.below(6) as u32,
                });
                return Some(op);
            }
        };
        let _ = now;
        Some(Op {
            kind,
            actions,
            platform: Vec::new(),
            point: None,
            classes,
            reused,
        })
    }

    /// Rule file lines: patterns that ignore some generated names and whitelist others.
    fn patterns(&mut self) -> Vec<u8> {
        let all = [
            "*.tmp",
            "*.log",
            "out/",
            "gen/",
            "*.bak",
            "Octo*",
            "!keep.log",
            "s*",
            "*.md",
            "Taxes/",
            "docs",
            "!*.rs",
            "x*",
            "*~*",
        ];
        let mut text = String::new();
        for _ in 0..1 + self.rng.below(3) {
            text.push_str(all[self.rng.below(all.len())]);
            text.push('\n');
        }
        text.into_bytes()
    }
}
