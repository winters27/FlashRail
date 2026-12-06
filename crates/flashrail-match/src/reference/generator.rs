//! The generator (design 11.3): seeded xorshift, a step is a burst of 1 to 64 operations
//! drawn with locality (half of each burst in one folder's subtree, names reused within the
//! burst), some applied at named points inside the index's own steps.
//!
//! Every operation is written as model [`Action`]s plus what it asks of the fake platform
//! ([`Platform`]), so the harness applies the same change to the model and to the fake. Each
//! operation of a burst is built against the model as the burst's earlier operations (those
//! applied between steps) leave it, so it is refused only where a point moved its application.
//!
//! Ordinals are drawn against what the index did at its last rest ([`Feedback`], card F1.1b
//! M7): a crash at the nth coming write of a kind, log-uniform over the last rest's writes of
//! that kind plus 64, and a listing, record or job point over the last rest's listings, records
//! and the job's own steps, so they reach the middle and the end of a real index's batches.

use std::collections::BTreeMap;
use std::path::PathBuf;

use super::model::{Action, Kind, Model, Node, Rel, Scope, Skip, Source, SystemRule, Unit, UnitId};
use super::names::{Name, NameClass, PLAIN, UPCASE_PAIRS};
use crate::rules::Env;
use crate::scope::junk_names;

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

    /// A number in `0..=max`, log-uniform: each power-of-two bucket (`0`, `1..=2`, `3..=6`, and
    /// so on) as likely as any other, uniform within it, so the first few and the last few of a
    /// long run are drawn as often as its middle.
    pub fn log_uniform(&mut self, max: u32) -> u32 {
        let buckets = 32 - (max + 1).leading_zeros();
        let bucket = self.below(buckets as usize) as u32;
        let low = (1u32 << bucket) - 1;
        let high = ((1u64 << (bucket + 1)) - 2).min(u64::from(max)) as u32;
        low + self.below((high - low + 1) as usize) as u32
    }
}

/// What the index did at its last rest, as the harness counted it from the fake: the scale the
/// generator draws crash and point ordinals against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Feedback {
    /// Writes of each kind in the last rest, in [`WriteKind::ALL`]'s order.
    pub writes: [u32; 5],
    /// The most listings and record reads one batch of the last rest made.
    pub listings: u32,
    pub records: u32,
    /// The most entries one listing of the last rest returned.
    pub widest: u32,
    /// How many steps a rebuild, its switch and a list rewrite have.
    pub rebuild_steps: u32,
    pub switch_steps: u32,
    pub rewrite_steps: u32,
    /// Whether the index stopped (a crash point) in the last step: the next step is quiet.
    pub crashed: bool,
    /// Whether a change source lost records in the last step (a journal past its capacity, a
    /// watch's buffer overflowed): the next step is quiet, so the loss is checked before later
    /// changes list again what it missed (card F1.1c, M13).
    pub lost: bool,
}

impl Default for Feedback {
    /// What a first rest is drawn against, before the index has done anything.
    fn default() -> Self {
        Self {
            writes: [16, 4, 1, 1, 1],
            listings: 32,
            records: 16,
            widest: 64,
            rebuild_steps: 3,
            switch_steps: 3,
            rewrite_steps: 3,
            crashed: false,
            lost: false,
        }
    }
}

/// The most steps between two quiet steps (D227).
pub const QUIET_EVERY: u64 = 10;

/// How the process stops at a crash point.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Stop {
    /// The process is killed: everything it wrote reached the OS.
    Kill,
    /// The machine loses power: what was not flushed may be lost or torn.
    PowerLoss,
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
    /// Nine to sixteen folders busy or failing at once, past the tiny pending bound (8).
    ManyBusy,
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
    /// An in-page error inside a range the index registered for a mapped view (design 9).
    InPageError,
    /// A switch over what is skipped set the other way (D332): drawn only by a generator whose
    /// `skips` is set, and counted by `the_generator_draws_each_switch`.
    SkipFlip,
}

impl OpKind {
    pub const ALL: [OpKind; 65] = [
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
        OpKind::ManyBusy,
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
        OpKind::InPageError,
        OpKind::SkipFlip,
    ];

    /// How often it is drawn, out of the sum.
    fn weight(self) -> u32 {
        match self {
            OpKind::CreateFile | OpKind::EditInPlace => 8,
            OpKind::CreateFolder | OpKind::TouchTime | OpKind::DeleteFile => 5,
            OpKind::SaveByRename | OpKind::MoveFile | OpKind::RenameFolder => 4,
            OpKind::VolumeGone | OpKind::SecondProcess | OpKind::Crash | OpKind::DiskFull => 1,
            OpKind::ManyBusy => 1,
            // Each reaches every row: drawn often enough to occur, rarely enough to keep most
            // steps' reach narrow.
            OpKind::NoiseBump | OpKind::DefaultsBump | OpKind::SkipFlip => 1,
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
    /// The journal loses its history: truncated (the cursor falls below its first record), or
    /// rolled back by `roll_back` records under the same id (the volume restored), so the next
    /// records take USNs a cursor has already passed.
    JournalGap {
        unit: UnitId,
        roll_back: Option<u32>,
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
    /// The process stops at the `nth` coming write of `kind`, as `stop`.
    Crash {
        kind: WriteKind,
        nth: u32,
        stop: Stop,
    },
    /// An in-page error with `status` inside a range the index registered, which `pick`
    /// chooses, raised where the operation lands (at its point, or between steps).
    InPageError {
        status: u32,
        pick: u32,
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
    /// A quiet step (D227): every timed state ends at its start, every unit away comes back or
    /// is declared gone, the battery saver goes off, and nothing else happens; at its rest the
    /// index must equal the model exactly.
    pub quiet: bool,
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
    /// Whether the wide folder is in the world from the start (the wide seed class, D223 (b)),
    /// rather than made by its own operation.
    pub wide_seeded: bool,
    /// Whether it draws `OpKind::SkipFlip` (D332). Off, it draws from the same kinds and total as
    /// before the switches, so a seed's operations are what they were.
    pub skips: bool,
    now: u32,
    step: u64,
    made: u64,
    /// The names of this burst, reused.
    pool: Vec<Name>,
    /// Steps at which a scheduled operation comes back (a unit returning).
    returns: BTreeMap<u64, Vec<Op>>,
    /// Units past `GROWTH` entries this step.
    full: Vec<UnitId>,
    /// The next quiet step: no timed state outlasts it.
    quiet_at: u64,
    /// Whether the last battery saver operation turned it on.
    saver: bool,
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

/// The wide seed class's folder sizes (D223 (b)): past the design's wide bounds, and P0's widest.
pub const WIDE_CLASS: [u32; 3] = [65_536, 131_072, 71_172];

/// The name of the wide folder's `at`th entry.
pub fn wide_name(at: u32) -> Name {
    Name::new(&format!("w{at:06}.dat"))
}

/// The world a generator's seed starts from.
pub fn world_for(generator: &Generator) -> Model {
    world(generator.wide_seeded.then_some(generator.wide))
}

/// The disk every seed starts from: a home with repositories, a worktree, a `.jj`
/// repository, noise, a hidden folder, a default exclusion and a sub-root inside a noise
/// folder; `Octo` and `Octo-wt` folders beside a file `Octo x`; the system folders, admitted and
/// ranked after everything else (design 3.3, 7); a second journal volume, holding a wide folder
/// of `wide` entries from the start when given; a journal-less stick.
pub fn world(wide: Option<u32>) -> Model {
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
                    // The prank order's siblings: `Octo`, `Octo x`, `Octo-wt\docs`, `Octo\docs`.
                    with(
                        folder("Octo"),
                        vec![with(folder("docs"), vec![file("guide.md", 2)])],
                    ),
                    with(
                        folder("Octo-wt"),
                        vec![with(folder("docs"), vec![file("notes.md", 2)])],
                    ),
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
    let mut d = with(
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
    if let Some(entries) = wide {
        let mut wide = folder("Wide");
        wide.children = (0..entries)
            .map(|at| Node::file(wide_name(at), 1 + at % 97, t))
            .collect();
        d.children.push(wide);
    }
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
            time_bias: 0,
            root: c,
        },
        Unit {
            id: 1,
            mount: "D:".into(),
            source: Source::Journal,
            present: true,
            time_bias: 0,
            root: d,
        },
        Unit {
            id: 2,
            mount: "E:".into(),
            source: Source::Watch,
            present: true,
            time_bias: 0,
            root: e,
        },
    ];
    let env = Env {
        home: Some(PathBuf::from(HOME)),
        xdg_config_home: None,
        git_config_global: None,
        git_config_system: None,
    };
    let mut scope = Scope::today(
        vec!["C:\\".into(), "D:\\".into(), "E:\\".into(), SUB_ROOT.into()],
        vec![EXCLUDED.into()],
        env,
        PathBuf::from(HOME),
    );
    // The file index admits the system folders and ranks them last; only today's catalog
    // (`model_equals_today`) drops them.
    scope.system = SystemRule::Demote;
    // The file index's junk names: `NOISE` but `.git`, which the hidden switch alone decides
    // (D332). Today's catalog, which `model_equals_today` holds `Scope::today` to, keeps `NOISE`.
    scope.noise = junk_names();
    Model::new(units, scope)
}

/// A path's written form for scope lists.
fn written(model: &Model, unit: UnitId, path: &[Name]) -> Option<String> {
    model.path_of(unit, path)
}

/// What the scope's own operations are written against: home and the folders above it, its
/// Documents, the excluded folder, the sub-root, the recycle bin, the repository whose exclude
/// changes, the git configs. Never moved, renamed or deleted, so those operations stay
/// buildable through a whole run (card F1.1b, M9); everything else about them may change.
pub const ANCHORS: &[&str] = &[
    "C:\\Users",
    HOME,
    "C:\\Users\\me\\Documents",
    "C:\\Users\\me\\AppData",
    "C:\\Users\\me\\AppData\\Local",
    SUB_ROOT,
    "C:\\Users\\me\\Apple",
    EXCLUDED,
    "C:\\$Recycle.Bin",
    "C:\\Users\\me\\Projects",
    "C:\\Users\\me\\Projects\\app",
    "C:\\Users\\me\\Projects\\app\\.git",
    "C:\\Users\\me\\Projects\\app\\.git\\info",
    "C:\\Users\\me\\Projects\\app\\.git\\info\\exclude",
    "C:\\Users\\me\\.gitconfig",
    "C:\\Users\\me\\.config",
    "C:\\Users\\me\\.config\\git",
];

/// Whether `path` in `unit` is one of the [`ANCHORS`].
fn anchored(model: &Model, unit: UnitId, path: &[Name]) -> bool {
    unit == 0
        && model.path_of(unit, path).is_some_and(|text| {
            let text = crate::scope::folded(&text);
            ANCHORS
                .iter()
                .any(|anchor| crate::scope::folded(anchor) == text)
        })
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
            wide_seeded: false,
            skips: false,
            now: START,
            step: 0,
            made: 0,
            pool: Vec::new(),
            returns: BTreeMap::new(),
            full: Vec::new(),
            quiet_at: QUIET_EVERY,
            saver: false,
        }
    }

    /// A seed of the wide class (D223 (b)): its world holds a wide folder of `entries` from the
    /// start, which its operations edit, with the full bounds.
    pub fn wide_class(seed: u64, entries: u32) -> Self {
        let mut generator = Self::new(seed);
        generator.bounds = Bounds::FULL;
        generator.wide = entries;
        generator.wide_seeded = true;
        generator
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

    /// The next step, its ordinals drawn against what the index did at its last rest.
    pub fn step(&mut self, model: &Model, feedback: &Feedback) -> Step {
        self.step += 1;
        self.now += 60 + self.rng.below(3_600) as u32;
        self.pool.clear();
        // After a crash or a change source's loss, the next step is quiet (D227).
        if feedback.crashed || feedback.lost {
            self.quiet_at = self.quiet_at.min(self.step);
        }
        if self.step >= self.quiet_at {
            // Every timed state ends at this step's start (none was drawn past it), and each unit
            // away comes back between steps or is declared gone, staying away past this rest;
            // nothing else happens.
            let mut ops: Vec<Op> = Vec::new();
            let quiet_next = self.step + QUIET_EVERY;
            for mut op in std::mem::take(&mut self.returns).into_values().flatten() {
                op.point = None;
                let unit = op.actions.iter().find_map(|action| match action {
                    Action::Present { unit, on: true } => Some(*unit),
                    _ => None,
                });
                match unit {
                    Some(unit) if self.rng.chance(50) => {
                        let until = (self.step + 1 + self.rng.below(3) as u64).min(quiet_next);
                        self.returns.entry(until).or_default().push(op);
                        // Still away: only its window's end moves.
                        let mut gone = Self::plain(OpKind::VolumeGone, Vec::new());
                        gone.platform.push(Platform::GoneUntil { unit, until });
                        ops.push(gone);
                    }
                    _ => ops.push(op),
                }
            }
            if std::mem::take(&mut self.saver) {
                let mut op = Self::plain(OpKind::BatterySaver, Vec::new());
                op.platform.push(Platform::BatterySaver { on: false });
                ops.push(op);
            }
            self.quiet_at = quiet_next;
            return Step {
                number: self.step,
                ops,
                now: self.now,
                quiet: true,
            };
        }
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
        // A unit's return lands at an in-step point as often as any operation (card F1.1b, m9).
        for op in &mut ops {
            if self.rng.chance(30) {
                op.point = Some(self.point(feedback));
            }
        }
        let count = 1 + self.rng.below(64);
        // The model as the burst's operations applied between steps leave it: each operation
        // is built against what the ones before it did. Those at a point apply later, during
        // the rest, so they are not applied here.
        let mut working = model.clone();
        for op in &ops {
            if op.point.is_none() {
                for action in &op.actions {
                    let _ = working.apply(action, self.now);
                }
            }
        }
        // The burst's focus: a folder whose subtree half the burst works in.
        let focus = self
            .random_entry(&working, true, None)
            .map(|(unit, path, _)| (unit, path));
        for at in 0..count {
            let local = if at % 2 == 0 { focus.clone() } else { None };
            let point = self.rng.chance(30).then(|| self.point(feedback));
            if let Some(mut op) = self.op(&working, local, feedback) {
                // Between listing a watched unit and arming its watch is a race for a change in
                // that unit only: an operation elsewhere lands at the publish instead.
                let point = match point {
                    Some(Point::ListThenArm) if !Self::touches_a_watch(&working, &op) => {
                        Some(Point::PublishThenMap)
                    }
                    other => other,
                };
                op.point = point;
                if point.is_none() {
                    for action in &op.actions {
                        let _ = working.apply(action, self.now);
                    }
                }
                ops.push(op);
            }
        }
        Step {
            number: self.step,
            ops,
            now: self.now,
            quiet: false,
        }
    }

    /// Whether an action of `op` changes a unit that tells the index through a watch.
    fn touches_a_watch(model: &Model, op: &Op) -> bool {
        op.actions.iter().any(|action| {
            let unit = match action {
                Action::Create { unit, .. }
                | Action::Link { unit, .. }
                | Action::Write { unit, .. }
                | Action::Touch { unit, .. }
                | Action::Content { unit, .. }
                | Action::Rename { unit, .. }
                | Action::Delete { unit, .. }
                | Action::Hidden { unit, .. }
                | Action::Recall { unit, .. }
                | Action::Reparse { unit, .. }
                | Action::Refused { unit, .. }
                | Action::CaseSensitive { unit, .. }
                | Action::Present { unit, .. } => *unit,
                _ => return false,
            };
            model
                .unit(unit)
                .is_some_and(|unit| unit.source == Source::Watch)
        })
    }

    fn point(&mut self, feedback: &Feedback) -> Point {
        match self.rng.below(9) {
            0 => Point::AfterRecordRead(self.rng.log_uniform(feedback.records + 16)),
            1 => Point::InsideListing {
                listing: self.rng.log_uniform(feedback.listings + 16),
                entry: self.rng.log_uniform(feedback.widest + 8),
            },
            2 => Point::CrawlListingThenAppend,
            3 => Point::ListThenArm,
            4 => Point::BeforeCommit,
            // Every step of a job, and one past its last (never reached: drained at rest).
            5 => Point::InsideRebuild(self.rng.below(feedback.rebuild_steps as usize + 1) as u32),
            6 => Point::InsideSwitch(self.rng.below(feedback.switch_steps as usize + 1) as u32),
            7 => Point::InsideRewrite(self.rng.below(feedback.rewrite_steps as usize + 1) as u32),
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
            names: Default::default(),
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

    /// A folder directly below one of the scope's exclusions, at random.
    fn below_an_exclusion(&mut self, model: &Model) -> Option<(UnitId, Rel)> {
        let excluded = self.rng.pick(&model.scope.excluded)?.clone();
        let (unit, mut path) = model.locate(std::path::Path::new(&excluded))?;
        let folders: Vec<Name> = model
            .node(unit, &path)?
            .children
            .iter()
            .filter(|child| child.kind == Kind::Folder)
            .map(|child| child.name.clone())
            .collect();
        path.push(self.rng.pick(&folders)?.clone());
        Some((unit, path))
    }

    fn draw_kind(&mut self) -> OpKind {
        // A switch flips only for a generator that draws the switches (D332); one that does not
        // draws from the kinds and total it drew from before them.
        let skips = self.skips;
        let drawn = move |kind: &OpKind| skips || *kind != OpKind::SkipFlip;
        let total: u32 = OpKind::ALL
            .iter()
            .filter(|kind| drawn(*kind))
            .map(|kind| kind.weight())
            .sum();
        let mut at = self.rng.below(total as usize) as u32;
        for kind in OpKind::ALL.into_iter().filter(drawn) {
            if at < kind.weight() {
                return kind;
            }
            at -= kind.weight();
        }
        OpKind::CreateFile
    }

    fn op(
        &mut self,
        model: &Model,
        local: Option<(UnitId, Rel)>,
        feedback: &Feedback,
    ) -> Option<Op> {
        for _ in 0..8 {
            let kind = self.draw_kind();
            if let Some(op) = self.build(model, kind, &local, feedback) {
                return Some(op);
            }
        }
        None
    }

    /// The other spelling of a name of a pairing class, when its folder can hold both: an
    /// upcase pair (two names to NTFS in any folder), a case pair (two names only in a
    /// case-sensitive folder) (card F1.1b, M10).
    fn partner(made: &Name, class: Option<NameClass>, folder: Option<&Node>) -> Option<Name> {
        let text = made.to_str()?;
        match class? {
            NameClass::UpcasePair => UPCASE_PAIRS.iter().find_map(|(one, two)| {
                text.strip_prefix(one)
                    .map(|rest| format!("{two}{rest}"))
                    .or_else(|| text.strip_prefix(two).map(|rest| format!("{one}{rest}")))
                    .map(|other| Name::new(&other))
            }),
            NameClass::CasePair if folder.is_some_and(|folder| folder.case_sensitive) => {
                let flipped = if text == text.to_uppercase() {
                    text.to_lowercase()
                } else {
                    text.to_uppercase()
                };
                (flipped != text).then(|| Name::new(&flipped))
            }
            _ => None,
        }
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

    /// When a timed state ends: within three steps, and never past the next quiet step.
    fn until(&mut self) -> u64 {
        (self.step + 1 + self.rng.below(3) as u64).min(self.quiet_at)
    }

    fn build(
        &mut self,
        model: &Model,
        kind: OpKind,
        local: &Option<(UnitId, Rel)>,
        feedback: &Feedback,
    ) -> Option<Op> {
        let now = self.now;
        let mut classes = Vec::new();
        let mut reused = false;
        let mut last_class = None;
        let mut new_name = |this: &mut Self| {
            let (made, class, again) = this.burst_name();
            classes.extend(class);
            last_class = class;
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
                let kind = if kind == OpKind::CreateFile {
                    Kind::File
                } else {
                    Kind::Folder
                };
                let create = |name: Name| Action::Create {
                    unit,
                    parent: parent.clone(),
                    name,
                    kind,
                    kib: if kind == Kind::File { kib } else { 0 },
                    hidden: false,
                    content: Vec::new(),
                };
                let mut actions = vec![create(made.clone())];
                // A name of a pairing class comes with its partner in the same folder, so the
                // pair the class exists for is formed.
                if let Some(partner) = Self::partner(&made, last_class, model.node(unit, &parent)) {
                    actions.push(create(partner));
                }
                actions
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
                if anchored(model, unit, &path) {
                    return None;
                }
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
                let c_path: Rel = [above, &[c.name.clone()]].concat();
                if anchored(model, unit, &a) || anchored(model, unit, &c_path) {
                    return None;
                }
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
                if anchored(model, unit, &a) || anchored(model, unit, &c_path) {
                    return None;
                }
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
                // A file comes back with its bytes; a folder would come back empty.
                if !file && anchored(model, unit, &path) {
                    return None;
                }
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
                if to_unit != unit || anchored(model, unit, &path) {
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
                if anchored(model, unit, &path) {
                    return None;
                }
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
                if path.starts_with(&to_root)
                    || to_root.starts_with(&path)
                    || anchored(model, 0, &path)
                {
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
                // A file, or a small subtree copied entry by entry, then the source deleted.
                let subtree = self.rng.chance(40);
                let (unit, path, _) = if subtree {
                    self.random_folder(model, local)?
                } else {
                    self.random_file(model, local)?
                };
                if path.is_empty() || anchored(model, unit, &path) {
                    return None;
                }
                let node = model.node(unit, &path)?;
                if node.count() > 40 {
                    return None;
                }
                let others: Vec<UnitId> = model
                    .units
                    .iter()
                    .filter(|other| other.present && other.id != unit)
                    .map(|other| other.id)
                    .collect();
                let to_unit = *self.rng.pick(&others)?;
                let (_, to, _) = self.random_folder(model, &Some((to_unit, Vec::new())))?;
                fn copy(node: &Node, unit: UnitId, parent: Rel, out: &mut Vec<Action>) {
                    out.push(Action::Create {
                        unit,
                        parent: parent.clone(),
                        name: node.name.clone(),
                        kind: node.kind,
                        kib: node.kib,
                        hidden: node.hidden,
                        content: node.content.clone(),
                    });
                    let here: Rel = parent.into_iter().chain([node.name.clone()]).collect();
                    for child in &node.children {
                        copy(child, unit, here.clone(), out);
                    }
                }
                let mut actions = Vec::new();
                copy(node, to_unit, to, &mut actions);
                actions.push(Action::Delete { unit, path });
                actions
            }
            OpKind::MoveToRecycleBin => {
                let folders = self.rng.chance(40);
                let (_, path, node) = self.random_entry(model, folders, Some(&(0, Vec::new())))?;
                if path
                    .first()
                    .is_some_and(|first| first.lossy() == "$Recycle.Bin")
                    || anchored(model, 0, &path)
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
                if anchored(model, unit, &path) {
                    return None;
                }
                vec![Action::Delete { unit, path }]
            }
            OpKind::DeleteSubtree => {
                let (unit, path, _) = self.random_folder(model, local)?;
                if path.is_empty()
                    || anchored(model, unit, &path)
                    || model.node(unit, &path)?.count() > 200
                {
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
                                name: wide_name(at),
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
                    if anchored(model, unit, &path) {
                        return None;
                    }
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
                // Any folder (SECTION-SCOPE 9): inside admitted content, below a noise or dot
                // name, or, a third of the time, one directly below an exclusion.
                let near = self.rng.below(3) == 0;
                let picked = if near {
                    self.below_an_exclusion(model)
                } else {
                    None
                };
                let (unit, path) = match picked {
                    Some(found) => found,
                    None => {
                        let (unit, path, _) = self.random_folder(model, local)?;
                        (unit, path)
                    }
                };
                if path.is_empty() {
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
            OpKind::SkipFlip => {
                let which = Skip::ALL[self.rng.below(Skip::ALL.len())];
                vec![Action::Skip {
                    which,
                    on: !which.on(model.scope.skips),
                }]
            }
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
            OpKind::ManyBusy => {
                let until = self.until();
                let mut op = Self::plain(kind, Vec::new());
                for _ in 0..9 + self.rng.below(8) {
                    if let Some((unit, path, _)) = self.random_entry(model, true, None) {
                        let failing = self.rng.chance(20);
                        op.platform.push(Platform::Busy {
                            unit,
                            path,
                            until,
                            failing,
                        });
                    }
                }
                return (!op.platform.is_empty()).then_some(op);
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
                    let roll_back = self.rng.chance(50).then(|| 1 + self.rng.below(8) as u32);
                    Platform::JournalGap { unit, roll_back }
                } else {
                    Platform::WatchOverflow { unit }
                });
                // The next step is quiet: the compare crawl a gap makes due, and the re-list and
                // re-arm an overflow asks for, are checked at once, before later changes list
                // again what the loss may have hidden.
                self.quiet_at = self.quiet_at.min(self.step + 1);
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
                let on = self.rng.chance(50);
                self.saver = on;
                op.platform.push(Platform::BatterySaver { on });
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
                let which = self.rng.below(WriteKind::ALL.len());
                // Log-uniform over the last rest's writes of the kind and 64 more, so the first,
                // the middle and the last write of a long batch are all crash points.
                let nth = self.rng.log_uniform(feedback.writes[which] + 64);
                let stop = if self.rng.chance(50) {
                    Stop::Kill
                } else {
                    Stop::PowerLoss
                };
                op.platform.push(Platform::Crash {
                    kind: WriteKind::ALL[which],
                    nth,
                    stop,
                });
                return Some(op);
            }
            OpKind::InPageError => {
                let mut op = Self::plain(kind, Vec::new());
                // STATUS_IN_PAGE_ERROR, STATUS_DEVICE_DATA_ERROR, STATUS_IO_DEVICE_ERROR.
                let status = [0xC000_0006, 0xC000_009C, 0xC000_0185][self.rng.below(3)];
                op.platform.push(Platform::InPageError {
                    status,
                    pick: self.rng.next() as u32,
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
