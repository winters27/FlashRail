//! The seam between the engine and the operating system (design 13.3): volumes, listings,
//! change sources, memory, power, time, mapping faults and storage. The engine is written over
//! these traits only, so the fake platform in [`fake`] drives the follower, the crawls, the
//! rebuild and the switch, and the Windows cards (F1.4, F1.5) supply only sources and listers.
//! Win32 lives only under `platform/windows/` (`verify-source`).
//!
//! The fakes are built for tests and for builds that ask for the `fake` feature only, so no
//! shipped library carries them.

use std::time::Duration;

#[cfg(any(test, feature = "fake"))]
pub mod fake;

#[cfg(windows)]
pub mod windows;

/// A unit: a volume, or a share or folder root, indexed as one.
pub type UnitId = u32;

/// A folder's identity: an NTFS file reference with its sequence number, ReFS's 128 bits, or a
/// key the index assigned on a path-addressed unit (design 3.2).
pub type FolderKey = u128;

/// How a unit's folders are addressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Addressing {
    /// By key: NTFS, and ReFS after F1.5b.
    Key,
    /// By path: FAT, exFAT, shares.
    Path,
}

/// Where a unit's changes come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SourceKind {
    Journal,
    Watch,
}

/// One unit as derivation found it (`Volumes::derive`), never waiting on a probe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnitInfo {
    pub id: UnitId,
    pub mounts: Vec<String>,
    pub display: String,
    pub fs: String,
    pub fixed: bool,
    pub addressing: Addressing,
    pub source: SourceKind,
    pub present: bool,
    /// The root folder's key.
    pub root: FolderKey,
    /// FAT local-to-UTC bias in seconds (0 for NTFS and exFAT; SECTION-F13B 6.7).
    pub time_bias: i32,
}

pub trait Volumes {
    /// Every unit, present or absent.
    fn derive(&mut self) -> Vec<UnitInfo>;
    /// Whether the unit's root handle, opened at derivation, still names the same root
    /// (design 5.1: checked before a batch with a failed listing appends anything).
    fn root_alive(&mut self, unit: UnitId) -> bool;
}

/// What a listing is asked for.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Target {
    Key(FolderKey),
    /// Unit-relative names, outermost first.
    Path(Vec<Vec<u16>>),
}

/// What a child of a listed folder is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChildKind {
    File,
    Folder,
    /// A name surrogate: never entered.
    Link,
    /// A recall-on-access placeholder: never listed or opened.
    Partial,
}

/// One child as a listing reports it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Child {
    /// The exact name, UTF-16 units (an unpaired surrogate kept).
    pub name: Vec<u16>,
    /// The 8.3 alias NTFS assigned it in this folder, when it has one: what a watch record may
    /// name it by, expanded through this listing (design 5.2).
    pub short: Option<Vec<u16>>,
    pub kind: ChildKind,
    pub kib: u32,
    pub time: u32,
    pub hidden: bool,
    /// A folder's key.
    pub key: Option<FolderKey>,
}

/// How a listing ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Outcome {
    Listed,
    /// 5 or 1920: a row with no children.
    Refused,
    /// A recall-on-access placeholder: never listed, so no children (design 3.2).
    Partial,
    /// 32: keep the last content, retry.
    Busy,
    /// Any other failure: keep the last content, retry.
    Failed(u32),
    /// 2, 3, 87, 303, or a vanishing unit's 21 or 1167: re-list the parent (design 5.1).
    Gone(u32),
}

/// A listing (design 13.3): the folder's current path, its parent and name as the folder
/// itself reports them, how it ended, and its children in any order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listing {
    /// The listed folder's own key, when the listing reached it.
    pub key: Option<FolderKey>,
    pub path: Vec<Vec<u16>>,
    pub parent: Option<(FolderKey, Vec<u16>)>,
    pub outcome: Outcome,
    pub case_sensitive: bool,
    pub children: Vec<Child>,
    /// The folder's own last-write time, read on the handle the listing holds (on Windows one
    /// `FileBasicInfo` call): what its entry in its parent's content shows (D330). 0 when the
    /// listing did not reach the folder.
    pub time: u32,
    /// What the folder is and whether it is hidden, from the attributes the same call reads:
    /// what its entry in its parent's content shows beside the time. `None` and `false` when the
    /// listing did not reach the folder.
    pub kind: Option<ChildKind>,
    pub hidden: bool,
}

pub trait Lister {
    /// Lists a folder. The caller takes its stamp before the call.
    fn list(&mut self, unit: UnitId, target: &Target) -> Listing;
    /// Suggested concurrent worker count for [`Self::list_batch`]. Single-threaded and fake
    /// platforms keep `1`, preserving exact sequential order.
    fn list_workers(&self) -> usize {
        1
    }
    /// Lists a batch of folders, returning one [`Listing`] per target in the exact input order.
    fn list_batch(&mut self, unit: UnitId, targets: &[Target]) -> Vec<Listing> {
        targets
            .iter()
            .map(|target| self.list(unit, target))
            .collect()
    }
    /// The bytes of a rule file (design 3.2) in a listed folder.
    fn read(&mut self, unit: UnitId, folder: &Target, name: &[u16]) -> Option<Vec<u8>>;
    /// The folders that hold a link to this file (one open). Asked only for a kept `DATA` record.
    fn links(&mut self, unit: UnitId, file: u128) -> Vec<FolderKey>;
    /// Opens the folder `name` in a folder by path and reads its key and path alone.
    fn probe(&mut self, unit: UnitId, folder: &Target, name: &[u16]) -> Probed;
}

/// What a probe found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Probed {
    /// The folder's key, and the path it reports for itself.
    Opened {
        key: FolderKey,
        path: Vec<Vec<u16>>,
    },
    /// 2, 3, or a vanishing unit's code; a name that is a file now.
    Gone(u32),
    Refused,
    Busy,
    Failed(u32),
}

/// Why history was lost (design revision 6 3.9.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Gap {
    /// 1181, or the cursor below `FirstUsn`.
    Lost,
    /// The journal id differs from the cursor's.
    Recreated,
    /// The cursor is past `NextUsn`, or a covered fingerprint differs.
    Reused,
    /// A watch overflowed (0 bytes, 1022).
    Overflow,
}

/// The last record a cursor has applied, as a `COMMIT` keeps it (design 4.1): its USN, the
/// entry's file reference, its reason bits and its time. Resuming at a cursor whose record now
/// reads differently is a gap (5.1, "a covered fingerprint mismatch").
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Fingerprint {
    pub usn: u64,
    pub file_ref: u128,
    pub reason: u32,
    pub time: u32,
}

/// A journal position: the journal's id, the USN the index has applied up to (the next to
/// read), and the fingerprint of the record before it. A journal-less source has none worth
/// keeping and answers zeros.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Cursor {
    pub journal: u64,
    pub usn: u64,
    pub fingerprint: Option<Fingerprint>,
}

/// Why a record was written, as a set: Windows' reason mask gathers from a file's open to its
/// close. `REPARSE_POINT_CHANGE` reads as `BASIC`, `HARD_LINK_CHANGE` as `CREATE`, `CLOSE` alone
/// as nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Reasons(u16);

impl Reasons {
    pub const CREATE: Reasons = Reasons(1);
    pub const DELETE: Reasons = Reasons(1 << 1);
    pub const RENAME_OLD: Reasons = Reasons(1 << 2);
    pub const RENAME_NEW: Reasons = Reasons(1 << 3);
    pub const DATA: Reasons = Reasons(1 << 4);
    pub const BASIC: Reasons = Reasons(1 << 5);
    pub const SECURITY: Reasons = Reasons(1 << 6);

    /// The reasons of both sets.
    pub const fn with(self, other: Reasons) -> Reasons {
        Reasons(self.0 | other.0)
    }

    /// Whether the sets share a reason.
    pub const fn any(self, other: Reasons) -> bool {
        self.0 & other.0 != 0
    }

    /// Whether a folder's record asks for a deep re-list of it: made, or renamed in.
    pub const fn deep(self) -> bool {
        self.any(Reasons::CREATE.with(Reasons::RENAME_NEW))
    }
}

/// One record of a change source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Changed {
    /// The folder the record is in: a key on a journal unit, a path on a watch unit.
    pub parent: Target,
    /// The entry's own folder, when it is one.
    pub own: Option<Target>,
    /// A file's own reference (journal units), for its other links. None for a folder.
    pub file: Option<u128>,
    pub reasons: Reasons,
}

/// What a change source answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// Records, oldest first, and the cursor just past the last one: what a `COMMIT` may carry
    /// once the folders they name are all re-listed, so a batch cut by its budget commits the
    /// position its folders cover (design 4.1's cursor rule).
    Records {
        records: Vec<Changed>,
        through: Cursor,
    },
    /// Nothing more: caught up to this cursor.
    Caught(Cursor),
    Gap(Gap),
    /// No change source for now (1178, 1179, 1, 5, 50, or the unit gone).
    Unavailable(u32),
}

/// Whether the launcher is shown, which sets how a source waits (design 5.1, 5.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arm {
    Hidden,
    Shown,
}

pub trait ChangeSource {
    /// Starts reading at a saved cursor, or at the source's end when there is none (before a
    /// crawl, so the crawl sees everything the records after it describe).
    fn resume(&mut self, unit: UnitId, cursor: Option<Cursor>);
    /// Up to `budget` records, or why there are none.
    fn step(&mut self, unit: UnitId, budget: usize) -> Change;
    /// Arms the source: a journal-less root's watch call is pending when this returns.
    fn arm(&mut self, unit: UnitId, mode: Arm);
}

/// An OS memory pressure level, where the OS keeps one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OsLevel {
    /// Linux PSI, `some` and `full` `avg10`.
    Psi { some: f32, full: f32 },
    /// macOS: the dispatch source's level, and `kern.memorystatus_level`.
    Darwin {
        warn: bool,
        critical: bool,
        status: u32,
    },
}

/// The commit limit and what is left of it, where the commit rules apply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Commit {
    pub limit: u64,
    pub available: u64,
}

/// One memory reading (design 13.3): physical memory, the OS's own load figure where it keeps
/// one, the commit headroom or none, an OS level or none.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reading {
    pub total: u64,
    pub available: u64,
    /// Windows' `dwMemoryLoad`, the percent in use as the OS rounds it: the figure today's
    /// `memory_tight` reads, preferred to one worked out from `available` and `total`, which
    /// can read a point lower at the 90 % edge.
    pub load: Option<u32>,
    pub commit: Option<Commit>,
    pub level: Option<OsLevel>,
}

pub trait MemoryProbe {
    fn read(&self) -> Reading;
}

pub trait PowerSource {
    /// Whether battery saver is on.
    fn saver(&self) -> bool;
    /// Whether it changed since the last call (on Windows, a packet on the port).
    fn changed(&mut self) -> bool;
}

/// A named point inside the index's work (design 11.2): where the fake platform applies an
/// operation the generator queued for it, so any operation can land between any two steps of a
/// job. The engine names each point it passes through [`Points::reach`]; on a real platform
/// the call does nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Point {
    AfterRecordRead(u32),
    InsideListing { listing: u32, entry: u32 },
    CrawlListingThenAppend,
    ListThenArm,
    BeforeCommit,
    InsideRebuild(u32),
    InsideSwitch(u32),
    InsideRewrite(u32),
    PublishThenMap,
}

impl Point {
    /// The same point whatever its numbers.
    pub fn same_kind(self, other: Point) -> bool {
        std::mem::discriminant(&self) == std::mem::discriminant(&other)
    }

    /// The point with its numbers set to 0: one key per kind.
    pub fn kind(self) -> Point {
        match self {
            Point::AfterRecordRead(_) => Point::AfterRecordRead(0),
            Point::InsideListing { .. } => Point::InsideListing {
                listing: 0,
                entry: 0,
            },
            Point::InsideRebuild(_) => Point::InsideRebuild(0),
            Point::InsideSwitch(_) => Point::InsideSwitch(0),
            Point::InsideRewrite(_) => Point::InsideRewrite(0),
            other => other,
        }
    }

    /// Every kind, as [`Point::kind`] keys them.
    pub const KINDS: [Point; 9] = [
        Point::AfterRecordRead(0),
        Point::InsideListing {
            listing: 0,
            entry: 0,
        },
        Point::CrawlListingThenAppend,
        Point::ListThenArm,
        Point::BeforeCommit,
        Point::InsideRebuild(0),
        Point::InsideSwitch(0),
        Point::InsideRewrite(0),
        Point::PublishThenMap,
    ];
}

/// The engine's word that it passed a named point, and that a batch began (record reads and
/// listings count from 0 again inside it). A real platform answers neither; the fake applies
/// the operations waiting at the point (card F1.1b's code check, M6).
pub trait Points {
    fn reach(&mut self, point: Point);
    fn begin_batch(&mut self);
}

/// What the engine writes through and names its points to: one platform object holding both,
/// so the follower, the publish and the jobs take one `&mut` where the Windows platform or the
/// fake goes.
pub trait EngineIo: Points {
    fn storage(&mut self) -> &mut dyn Storage;
    fn stored(&self) -> &dyn Storage;
    /// Storage and mapping fault registrar together so every map/unmap registers and clears its
    /// range atomically (design 9).
    fn storage_and_faults(&mut self) -> (&mut dyn Storage, Option<&mut dyn MappingFaults>);
    /// Storage and the memory probe together, so a build reads the state while it writes.
    fn storage_and_memory(&mut self) -> (&mut dyn Storage, &dyn MemoryProbe);
    fn clock_now_ms(&self) -> u64;
    fn set_retry_timer(&mut self, at_ms: Option<u64>);
    fn memory_reading(&self) -> Reading;
    fn power_saver(&self) -> bool;
    /// How long the person has touched nothing. Asked only when a marked rebuild waits for it
    /// alone.
    fn idle_for(&mut self) -> Duration;
    /// Whether a full-screen application or presentation mode is on. Asked as `idle_for` is.
    fn full_screen(&mut self) -> bool;
}

/// The points of a real platform: none.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoPoints;

impl Points for NoPoints {
    fn reach(&mut self, _point: Point) {}
    fn begin_batch(&mut self) {}
}

/// Time as the engine reads it: never the real clock, so the fake platform's moves it.
pub trait Clock {
    /// Milliseconds since the epoch.
    fn now_ms(&self) -> u64;
    /// The index's one timer (design 5.1, 9): a wake asked for at `at_ms`, replacing any earlier
    /// ask; `None` cancels it.
    fn set_timer(&mut self, at_ms: Option<u64>);
}

/// One mapped range registered for in-page errors (design 9).
pub type RangeId = u32;

pub trait MappingFaults {
    fn register(&mut self, start: usize, len: usize) -> Option<RangeId>;
    fn clear(&mut self, range: RangeId);
    /// The range and status of the last fault, from the breadcrumb.
    fn breadcrumb(&self) -> Option<(RangeId, u32)>;
}

/// A storage failure, as the codes the design names (design 6, 12.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoreError {
    /// 5: refused (a `MoveFileExW` replace over a held file).
    Refused,
    /// 32: a holder without delete sharing.
    Sharing,
    /// 33: the lock is held.
    Locked,
    /// 112: the disk is full.
    Full,
    /// 2: no such file.
    Missing,
    /// 1224: the file has a user-mapped section open, so it can be neither truncated nor
    /// created over (`SetEndOfFile`, `CREATE_ALWAYS`).
    Mapped,
    /// The process stopped here (the fake's crash point).
    Stopped,
    /// 1006 (`ERROR_FILE_INVALID`): a file of length 0 cannot be mapped.
    Empty,
}

/// One mapping of a file the index holds open (design 4.1, 6.3).
pub type MapId = u32;

/// Storage of the data folder (design 6.1, 6.3): write, grow and truncate, flush, close,
/// replace by handle, delete, map, lock, allocated size, free space. `fake::store` tears,
/// holds, fills, and stops as a process kill or a power loss.
pub trait Storage {
    /// Creates (or truncates) a file; a delete-on-close file goes when its handle closes or
    /// the process is killed (a power loss leaves it, since nothing closed it).
    fn create(&mut self, file: &str, delete_on_close: bool) -> Result<(), StoreError>;
    fn write(&mut self, file: &str, offset: u64, bytes: &[u8]) -> Result<(), StoreError>;
    /// Sets the file's length: a growth (the list's 1 MB steps) zero-fills and fails on a full
    /// disk; a truncation (a failed append cut back to the last `COMMIT`, design 4.1) drops the
    /// tail.
    fn set_len(&mut self, file: &str, len: u64) -> Result<(), StoreError>;
    fn flush(&mut self, file: &str) -> Result<(), StoreError>;
    /// Closes the index's handle on the file: a delete-on-close file goes now.
    fn close(&mut self, file: &str) -> Result<(), StoreError>;
    /// Maps the file for reading, sharing delete or not: a mapping without delete sharing
    /// refuses a delete of the file and a handle rename over it (32), as a scanner does.
    fn map(&mut self, file: &str, delete_sharing: bool) -> Result<MapId, StoreError>;
    /// What a mapping shows now: the file it was made on, even after a rename replaced the
    /// name it was opened by.
    fn view(&self, map: MapId) -> Result<Vec<u8>, StoreError>;
    /// Borrowed view of a mapped file in place (zero heap copy): used only by the base, the
    /// change list, the writer's tables, and the search scan array (never `build.rs` sort runs).
    fn mapped(&self, map: MapId) -> Result<&[u8], StoreError>;
    /// `len` bytes of a mapping from `offset`, fewer past its end: what a mapped view reads in
    /// place, without the whole file.
    fn view_at(&self, map: MapId, offset: u64, len: usize) -> Result<Vec<u8>, StoreError> {
        let all = self.view(map)?;
        let from = (offset as usize).min(all.len());
        let to = from.saturating_add(len).min(all.len());
        Ok(all[from..to].to_vec())
    }
    fn unmap(&mut self, map: MapId);
    /// The file's `AllocationSize`: its length rounded up to whole clusters.
    fn allocated(&self, file: &str) -> Result<u64, StoreError>;
    /// Replaces `to` with `from` by a handle rename with POSIX semantics: passes a holder of
    /// `to` that shares delete, refused (32) by one that does not.
    fn replace(&mut self, from: &str, to: &str) -> Result<(), StoreError>;
    /// `MoveFileExW(REPLACE_EXISTING)`: refused (5) while anything holds `to`.
    fn replace_by_move(&mut self, from: &str, to: &str) -> Result<(), StoreError>;
    fn delete(&mut self, file: &str) -> Result<(), StoreError>;
    /// The file's bytes as a reader maps them.
    fn read(&self, file: &str) -> Result<Vec<u8>, StoreError>;
    fn exists(&self, file: &str) -> bool;
    /// Every file, sorted.
    fn files(&self) -> Vec<String>;
    /// Takes the data folder's lock for `owner`, a process (design 6.3).
    fn lock(&mut self, owner: u32) -> Result<(), StoreError>;
    fn free_space(&self) -> u64;
}
