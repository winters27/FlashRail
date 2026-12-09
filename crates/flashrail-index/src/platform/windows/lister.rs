//! Windows directory lister, rule-file reader, folder probe, and hard-link parent resolver
//! (design revision 6 3.7, 3.8, revision 7.1 § 8, platform M11, m6, m8).
//!
//! - **NTFS key-addressed units (`Addressing::Key`)**: opens folders by 128-bit file ID via
//!   `OpenFileById`, enumerates children with `GetFileInformationByHandleEx(FileIdExtdDirectoryInfo)`
//!   in 64 KB buffers, reads `FileBasicInfo`, `FileAttributeTagInfo`, `FileCaseSensitiveInformation`
//!   (via `NtQueryInformationFile`), and `GetFinalPathNameByHandleW` for canonical unit-relative
//!   paths. Hard links are queried via `NtQueryInformationFile(FileHardLinkInformation)` growing up
//!   to 1 MB.
//! - **Path-addressed units (`Addressing::Path`: FAT, exFAT, ReFS until F1.5b, network UNC)**:
//!   lists via `FindFirstFileExW` (`FindExInfoStandard` + `FIND_FIRST_EX_LARGE_FETCH`, falling back
//!   when 87/50 is returned), captures 8.3 short aliases, assigns deterministic counter keys per
//!   `(unit, folded_path, creation_time)`, and converts FAT12/FAT16/FAT32 timestamps to local time
//!   using `time_bias` while leaving exFAT UTC untouched (platform m6).
//! - **Network units**: every synchronous call (`list`, `read`, `probe`) runs on that unit's own
//!   abandonable worker thread under a 2 s deadline so a dead share never stalls `flashrail-index`
//!   or the local crawl threads (platform M11).
//! - **Reparse & recall**: name surrogate directories (`IsReparseTagNameSurrogate`) are
//!   `ChildKind::Link` (never entered); recall-on-open / recall-on-data-access / ProjFS directories
//!   are `ChildKind::Partial` and return `Outcome::Partial` without enumerating.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex, RwLock};
use std::time::Duration;

use flashrail_match::scope::folded;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ACCESS_DENIED, ERROR_CANT_ACCESS_FILE,
    ERROR_DEV_NOT_EXIST, ERROR_FILE_NOT_FOUND, ERROR_INVALID_PARAMETER, ERROR_NOT_READY,
    ERROR_NOT_SUPPORTED, ERROR_NO_MORE_FILES, ERROR_PATH_NOT_FOUND, ERROR_SHARING_VIOLATION,
    HANDLE, INVALID_HANDLE_VALUE, NTSTATUS,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FileAttributeTagInfo, FileBasicInfo, FileIdExtdDirectoryInfo, FindClose,
    FindExInfoStandard, FindExSearchNameMatch, FindFirstFileExW, FindNextFileW,
    GetFileAttributesW, GetFileInformationByHandleEx, GetFinalPathNameByHandleW, OpenFileById,
    ReadFile, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_ATTRIBUTE_TAG_INFO, FILE_BASIC_INFO, FILE_FLAGS_AND_ATTRIBUTES,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_128, FILE_ID_DESCRIPTOR,
    FILE_ID_DESCRIPTOR_0, FILE_ID_EXTD_DIR_INFO, FILE_LIST_DIRECTORY, FILE_NAME_NORMALIZED,
    FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FIND_FIRST_EX_FLAGS, FIND_FIRST_EX_LARGE_FETCH, GETFINALPATHNAMEBYHANDLE_FLAGS,
    INVALID_FILE_ATTRIBUTES, OPEN_EXISTING, VOLUME_NAME_DOS, WIN32_FIND_DATAW,
};
use windows::Win32::System::IO::IO_STATUS_BLOCK;
use windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN, THREAD_MODE_BACKGROUND_END,
};

use super::handles::{CountedHandle, VolumeHandles};
use super::volumes::{is_fat_local_time_fs, read_file_id_128, PROBE_DEADLINE};
use crate::platform::{
    Addressing, Child, ChildKind, FolderKey, Lister, Listing, Outcome, Probed, Target, UnitId,
};

/// 64 KB directory enumeration buffer (design 3.8).
const DIR_BUF_BYTES: usize = 64 * 1024;
/// Maximum hard-link query buffer (design 3.9: grows up to 1 MB).
const MAX_LINKS_BYTES: usize = 1024 * 1024;
/// Maximum rule file read size (4 MB).
const MAX_RULE_BYTES: usize = 4 * 1024 * 1024;
/// 100-ns ticks between 1601-01-01 (Windows FILETIME epoch) and 1970-01-01 (Unix epoch).
const WINDOWS_TO_UNIX_100NS: i64 = 116_444_736_000_000_000;

/// Win32 file attributes for cloud/on-demand placeholders.
pub const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x0004_0000;
pub const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
/// ProjFS reparse point tags (design 3.8: treated as `Partial` so listing never triggers callbacks).
pub const IO_REPARSE_TAG_PROJFS: u32 = 0x9000_001C;
pub const IO_REPARSE_TAG_PROJFS_TOMBSTONE: u32 = 0xA000_0022;
/// `IsReparseTagNameSurrogate(tag)` bit (junctions, symlinks, mount points).
pub const REPARSE_TAG_NAME_SURROGATE_BIT: u32 = 0x2000_0000;
/// `ERROR_DELETE_PENDING` (303) = stale/deleted file ID.
const ERROR_DELETE_PENDING: u32 = 303;

/// `FileCaseSensitiveInformation` (71) and `FileHardLinkInformation` (46) for `NtQueryInformationFile`.
const FILE_INFORMATION_CLASS_HARD_LINK: u32 = 46;
const FILE_INFORMATION_CLASS_CASE_SENSITIVE: u32 = 71;
const FILE_CS_FLAG_CASE_SENSITIVE_DIR: u32 = 0x0000_0001;
const STATUS_BUFFER_OVERFLOW: i32 = 0x8000_0005u32 as i32;
const STATUS_BUFFER_TOO_SMALL: i32 = 0xC000_0023u32 as i32;

#[link(name = "ntdll")]
extern "system" {
    fn NtQueryInformationFile(
        file_handle: HANDLE,
        io_status_block: *mut IO_STATUS_BLOCK,
        file_information: *mut c_void,
        length: u32,
        file_information_class: u32,
    ) -> NTSTATUS;
}

/// Converts Windows `FILETIME` (100-ns since 1601) to Unix seconds, optionally applying FAT
/// local-time bias (`time_bias` seconds: `local = utc - time_bias` when `is_fat_local_time_fs`).
pub fn filetime_to_unix_secs(ft: i64, fs: &str, time_bias: i32) -> u32 {
    if ft <= WINDOWS_TO_UNIX_100NS {
        return 0;
    }
    let utc = (ft - WINDOWS_TO_UNIX_100NS) / 10_000_000;
    let adjusted = if is_fat_local_time_fs(fs) {
        utc.saturating_sub(i64::from(time_bias))
    } else {
        utc
    };
    adjusted.clamp(0, i64::from(u32::MAX)) as u32
}

/// Converts a file size in bytes into kibibytes rounded up (`0` for directories and empty files).
pub fn bytes_to_kib(is_dir: bool, bytes: u64) -> u32 {
    if is_dir {
        0
    } else {
        u32::try_from(bytes.div_ceil(1024)).unwrap_or(u32::MAX)
    }
}

/// Classifies an entry's [`ChildKind`] from its Win32 attributes and reparse tag.
pub fn classify_child(attrs: u32, reparse_tag: u32) -> ChildKind {
    if (attrs & FILE_ATTRIBUTE_DIRECTORY.0) == 0 {
        return ChildKind::File;
    }
    let is_reparse = (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0;
    if is_reparse && (reparse_tag & REPARSE_TAG_NAME_SURROGATE_BIT) != 0 {
        return ChildKind::Link;
    }
    let is_recall = (attrs & (FILE_ATTRIBUTE_RECALL_ON_OPEN | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)) != 0;
    let is_projfs = is_reparse
        && (reparse_tag == IO_REPARSE_TAG_PROJFS || reparse_tag == IO_REPARSE_TAG_PROJFS_TOMBSTONE);
    if is_recall || is_projfs {
        return ChildKind::Partial;
    }
    ChildKind::Folder
}

/// Maps a Win32 error code from opening/listing a folder into the engine's [`Outcome`].
pub fn win32_to_outcome(code: u32) -> Outcome {
    if code == ERROR_ACCESS_DENIED.0 || code == ERROR_CANT_ACCESS_FILE.0 {
        Outcome::Refused
    } else if code == ERROR_SHARING_VIOLATION.0 {
        Outcome::Busy
    } else if code == ERROR_FILE_NOT_FOUND.0
        || code == ERROR_PATH_NOT_FOUND.0
        || code == ERROR_INVALID_PARAMETER.0
        || code == ERROR_DELETE_PENDING
        || code == ERROR_NOT_READY.0
        || code == ERROR_DEV_NOT_EXIST.0
    {
        Outcome::Gone(code)
    } else {
        Outcome::Failed(code)
    }
}

/// Maps a Win32 error code from probing a child folder into [`Probed`].
pub fn win32_to_probed(code: u32) -> Probed {
    if code == ERROR_ACCESS_DENIED.0 || code == ERROR_CANT_ACCESS_FILE.0 {
        Probed::Refused
    } else if code == ERROR_SHARING_VIOLATION.0 {
        Probed::Busy
    } else if code == ERROR_FILE_NOT_FOUND.0
        || code == ERROR_PATH_NOT_FOUND.0
        || code == ERROR_INVALID_PARAMETER.0
        || code == ERROR_DELETE_PENDING
        || code == ERROR_NOT_READY.0
        || code == ERROR_DEV_NOT_EXIST.0
    {
        Probed::Gone(code)
    } else {
        Probed::Failed(code)
    }
}

/// Configuration for one registered unit in [`WinLister`].
pub struct WinUnit {
    pub id: UnitId,
    /// Root path in plain DOS or UNC form (e.g. `C:\`, `C:\mnt\vol`, `\\server\share`, or a
    /// scratch test directory `C:\Users\...\scratch\root`).
    pub root_path: String,
    /// Normalized canonical prefix of `root_path` (for stripping `GetFinalPathNameByHandleW`).
    pub canonical_root: Vec<u16>,
    pub fs: String,
    pub addressing: Addressing,
    pub time_bias: i32,
    pub is_network: bool,
    pub handles: Arc<VolumeHandles>,
    /// Kept synchronous root handle for `OpenFileById` on NTFS key-addressed units.
    pub root_handle: Option<Arc<CountedHandle>>,
    pub root_key: FolderKey,
}

impl WinUnit {
    /// Registers a real local NTFS or path-addressed directory root (for full volumes or
    /// scratch-rooted tests). Opens its own counted synchronous root handle when `addressing ==
    /// Addressing::Key`.
    pub fn open_local(
        id: UnitId,
        root_path: &Path,
        fs: &str,
        addressing: Addressing,
        time_bias: i32,
        handles: Arc<VolumeHandles>,
    ) -> Result<Self, u32> {
        let root_str = root_path.to_string_lossy().into_owned();
        let verbatim = to_verbatim_wide(&root_str, &[]);
        let raw = unsafe {
            CreateFileW(
                PCWSTR(verbatim.as_ptr()),
                FILE_READ_ATTRIBUTES.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                None,
            )
        }
        .map_err(|_| unsafe { GetLastError().0 })?;
        let counted = Arc::new(handles.register(raw)?);
        let root_key = if addressing == Addressing::Key {
            read_file_id_128(counted.raw()).unwrap_or(1)
        } else {
            1
        };
        let canonical_root = final_path_wide(counted.raw()).unwrap_or_else(|| {
            let w: Vec<u16> = root_str
                .trim_end_matches(['\\', '/'])
                .encode_utf16()
                .collect();
            w
        });
        let is_network = root_str.starts_with(r"\\") && !root_str.starts_with(r"\\?\");
        Ok(Self {
            id,
            root_path: root_str,
            canonical_root,
            fs: fs.to_string(),
            addressing,
            time_bias,
            is_network,
            handles,
            root_handle: Some(counted),
            root_key,
        })
    }
}

/// Deterministic counter-key assignment for path-addressed units (`Addressing::Path`, design 3.7,
/// pick 2): maps `(folded_path, creation_time)` to stable non-zero `FolderKey`s and remembers the
/// reverse mapping `(key -> path)` so `Target::Key` works on path-addressed units too.
#[derive(Default)]
struct PathKeyTable {
    next: u128,
    by_path: HashMap<(Vec<String>, i64), FolderKey>,
    by_key: HashMap<FolderKey, Vec<Vec<u16>>>,
}

impl PathKeyTable {
    fn new(root_key: FolderKey) -> Self {
        let mut t = Self {
            next: root_key.max(1) + 1,
            by_path: HashMap::new(),
            by_key: HashMap::new(),
        };
        t.by_key.insert(root_key, Vec::new());
        t
    }

    fn key_for(&mut self, path: &[Vec<u16>], creation_time: i64) -> FolderKey {
        if path.is_empty() {
            return 1;
        }
        let folded_path: Vec<String> = path
            .iter()
            .map(|c| folded(&String::from_utf16_lossy(c)))
            .collect();
        if let Some(&k) = self.by_path.get(&(folded_path.clone(), creation_time)) {
            self.by_key.insert(k, path.to_vec());
            return k;
        }
        let k = self.next;
        self.next += 1;
        self.by_path.insert((folded_path, creation_time), k);
        self.by_key.insert(k, path.to_vec());
        k
    }

    fn latest_key_of(&self, path: &[Vec<u16>]) -> Option<FolderKey> {
        if path.is_empty() {
            return Some(1);
        }
        let folded_path: Vec<String> = path
            .iter()
            .map(|c| folded(&String::from_utf16_lossy(c)))
            .collect();
        self.by_path
            .iter()
            .find(|((p, _), _)| *p == folded_path)
            .map(|(_, &k)| k)
    }

    fn path_of(&self, key: FolderKey) -> Option<Vec<Vec<u16>>> {
        self.by_key.get(&key).cloned()
    }
}

/// Windows [`Lister`] supporting NTFS key-addressed units, FAT/exFAT/ReFS path-addressed units,
/// and abandonable-thread network units.
pub struct WinLister {
    units: Mutex<HashMap<UnitId, Arc<WinUnit>>>,
    path_keys: Mutex<HashMap<UnitId, Arc<Mutex<PathKeyTable>>>>,
    network_deadline: Duration,
}

impl Default for WinLister {
    fn default() -> Self {
        Self::new()
    }
}

impl WinLister {
    pub fn new() -> Self {
        Self {
            units: Mutex::new(HashMap::new()),
            path_keys: Mutex::new(HashMap::new()),
            network_deadline: PROBE_DEADLINE,
        }
    }

    pub fn set_network_deadline(&mut self, deadline: Duration) {
        self.network_deadline = deadline;
    }

    /// Registers or replaces a unit in the lister.
    pub fn register(&self, unit: WinUnit) {
        let id = unit.id;
        let root_key = unit.root_key;
        self.units
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, Arc::new(unit));
        self.path_keys
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(id)
            .or_insert_with(|| Arc::new(Mutex::new(PathKeyTable::new(root_key))));
    }

    /// Removes a unit from the lister (drops its kept root handle reference).
    pub fn unregister(&self, id: UnitId) {
        self.units
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
    }

    /// Updates a unit's FAT `time_bias` (e.g. after a time-zone / DST change).
    pub fn set_time_bias(&self, id: UnitId, bias: i32) {
        let mut units = self.units.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(old) = units.get(&id) {
            let updated = WinUnit {
                id: old.id,
                root_path: old.root_path.clone(),
                canonical_root: old.canonical_root.clone(),
                fs: old.fs.clone(),
                addressing: old.addressing,
                time_bias: bias,
                is_network: old.is_network,
                handles: Arc::clone(&old.handles),
                root_handle: old.root_handle.clone(),
                root_key: old.root_key,
            };
            units.insert(id, Arc::new(updated));
        }
    }

    fn unit_and_keys(&self, id: UnitId) -> Option<(Arc<WinUnit>, Arc<Mutex<PathKeyTable>>)> {
        let u = self
            .units
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&id)
            .cloned()?;
        let k = self
            .path_keys
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&id)
            .cloned()?;
        Some((u, k))
    }

    /// Lists a folder concurrently from any worker thread (`&self` requires no `&mut`).
    pub fn list_shared(&self, unit: UnitId, target: &Target) -> Listing {
        let Some((u, keys)) = self.unit_and_keys(unit) else {
            return gone_listing(ERROR_NOT_READY.0);
        };
        if u.is_network {
            let target = target.clone();
            let deadline = self.network_deadline;
            return run_abandonable(
                deadline,
                move || list_unit(&u, &keys, &target),
                || gone_listing(windows::Win32::Foundation::WAIT_TIMEOUT.0),
            );
        }
        list_unit(&u, &keys, target)
    }

    /// Lists a batch of folders in parallel across up to `workers` background-priority threads
    /// (design 3.8), preserving exact input order and sharing a per-batch parent-key cache plus
    /// per-worker 64 KB enumeration buffers (F1.7 S6b).
    pub fn list_batch_shared(
        &self,
        unit: UnitId,
        targets: &[Target],
        workers: usize,
    ) -> Vec<Listing> {
        if targets.len() <= 1 || workers <= 1 {
            return targets.iter().map(|t| self.list_shared(unit, t)).collect();
        }
        let Some((u, keys)) = self.unit_and_keys(unit) else {
            return vec![gone_listing(ERROR_NOT_READY.0); targets.len()];
        };
        if u.is_network {
            return targets.iter().map(|t| self.list_shared(unit, t)).collect();
        }
        let n = targets.len();
        let worker_count = workers.clamp(1, super::crawler::CALM_THREADS).min(n);
        let next = AtomicUsize::new(0);
        let parent_cache: RwLock<HashMap<Vec<Vec<u16>>, FolderKey>> = RwLock::new(HashMap::new());
        let slots: Vec<Mutex<Option<Listing>>> = (0..n).map(|_| Mutex::new(None)).collect();

        std::thread::scope(|scope| {
            for _ in 0..worker_count {
                scope.spawn(|| {
                    let bg = unsafe {
                        SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN).is_ok()
                    };
                    let mut dir_buf = vec![0u8; DIR_BUF_BYTES];
                    loop {
                        let idx = next.fetch_add(1, Ordering::Relaxed);
                        if idx >= n {
                            break;
                        }
                        let listing = list_unit_cached(
                            &u,
                            &keys,
                            &targets[idx],
                            Some(&parent_cache),
                            &mut dir_buf,
                        );
                        *slots[idx].lock().unwrap_or_else(|e| e.into_inner()) = Some(listing);
                    }
                    if bg {
                        let _ = unsafe {
                            SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_END)
                        };
                    }
                });
            }
        });

        slots
            .into_iter()
            .map(|slot| {
                slot.into_inner()
                    .unwrap_or_else(|e| e.into_inner())
                    .unwrap_or_else(|| gone_listing(ERROR_NOT_READY.0))
            })
            .collect()
    }

    /// Reads a rule file concurrently from any worker thread.
    pub fn read_shared(&self, unit: UnitId, folder: &Target, name: &[u16]) -> Option<Vec<u8>> {
        let (u, keys) = self.unit_and_keys(unit)?;
        if u.is_network {
            let folder = folder.clone();
            let name = name.to_vec();
            let deadline = self.network_deadline;
            return run_abandonable(deadline, move || read_unit(&u, &keys, &folder, &name), || None);
        }
        read_unit(&u, &keys, folder, name)
    }

    /// Probes a child folder concurrently from any worker thread.
    pub fn probe_shared(&self, unit: UnitId, folder: &Target, name: &[u16]) -> Probed {
        let Some((u, keys)) = self.unit_and_keys(unit) else {
            return Probed::Gone(ERROR_NOT_READY.0);
        };
        if u.is_network {
            let folder = folder.clone();
            let name = name.to_vec();
            let deadline = self.network_deadline;
            return run_abandonable(
                deadline,
                move || probe_unit(&u, &keys, &folder, &name),
                || Probed::Failed(windows::Win32::Foundation::WAIT_TIMEOUT.0),
            );
        }
        probe_unit(&u, &keys, folder, name)
    }

    /// Queries parent folder keys for all hard links of `file` on an NTFS unit.
    pub fn links_shared(&self, unit: UnitId, file: u128) -> Vec<FolderKey> {
        let Some((u, _)) = self.unit_and_keys(unit) else {
            return Vec::new();
        };
        if u.addressing != Addressing::Key {
            return Vec::new();
        }
        links_unit(&u, file)
    }
}

impl Lister for WinLister {
    fn list(&mut self, unit: UnitId, target: &Target) -> Listing {
        self.list_shared(unit, target)
    }

    fn read(&mut self, unit: UnitId, folder: &Target, name: &[u16]) -> Option<Vec<u8>> {
        self.read_shared(unit, folder, name)
    }

    fn links(&mut self, unit: UnitId, file: u128) -> Vec<FolderKey> {
        self.links_shared(unit, file)
    }

    fn probe(&mut self, unit: UnitId, folder: &Target, name: &[u16]) -> Probed {
        self.probe_shared(unit, folder, name)
    }
}

/// Runs a blocking network operation on a dedicated abandonable thread bounded by `deadline`
/// (platform M11).
fn run_abandonable<T: Send + 'static>(
    deadline: Duration,
    work: impl FnOnce() -> T + Send + 'static,
    on_timeout: impl FnOnce() -> T,
) -> T {
    let (tx, rx) = mpsc::channel();
    let _ = std::thread::Builder::new()
        .name("flashrail-net-io".to_string())
        .spawn(move || {
            let _ = tx.send(work());
        });
    rx.recv_timeout(deadline).unwrap_or_else(|_| on_timeout())
}

fn gone_listing(code: u32) -> Listing {
    Listing {
        key: None,
        path: Vec::new(),
        parent: None,
        outcome: win32_to_outcome(code),
        case_sensitive: false,
        children: Vec::new(),
        time: 0,
        kind: None,
        hidden: false,
    }
}

type ParentKeyCache = RwLock<HashMap<Vec<Vec<u16>>, FolderKey>>;

fn list_unit(u: &WinUnit, keys: &Arc<Mutex<PathKeyTable>>, target: &Target) -> Listing {
    let mut dir_buf = vec![0u8; DIR_BUF_BYTES];
    list_unit_cached(u, keys, target, None, &mut dir_buf)
}

fn list_unit_cached(
    u: &WinUnit,
    keys: &Arc<Mutex<PathKeyTable>>,
    target: &Target,
    parent_cache: Option<&ParentKeyCache>,
    dir_buf: &mut [u8],
) -> Listing {
    if u.handles.is_draining() {
        return gone_listing(ERROR_NOT_READY.0);
    }
    match u.addressing {
        Addressing::Key => list_ntfs_key(u, target, parent_cache, dir_buf),
        Addressing::Path => list_by_path(u, keys, target),
    }
}

fn list_ntfs_key(
    u: &WinUnit,
    target: &Target,
    parent_cache: Option<&ParentKeyCache>,
    buf: &mut [u8],
) -> Listing {
    let handle = match open_folder_handle(u, target, FILE_LIST_DIRECTORY.0 | FILE_READ_ATTRIBUTES.0) {
        Ok(h) => h,
        Err(code) => {
            // If listing permission is refused (5 / 1920), try reading attributes alone so we
            // still return the folder's key, path, parent, time, kind, and hidden bit alongside
            // `Outcome::Refused` (matching `fake/lister.rs`).
            if code == ERROR_ACCESS_DENIED.0 || code == ERROR_CANT_ACCESS_FILE.0 {
                if let Ok(attr_h) = open_folder_handle(u, target, FILE_READ_ATTRIBUTES.0) {
                    return metadata_only_listing(u, &attr_h, Outcome::Refused, parent_cache);
                }
            }
            return gone_listing(code);
        }
    };

    let Some(meta) = read_folder_meta(u, handle.raw(), parent_cache) else {
        return gone_listing(unsafe { GetLastError().0 });
    };

    // Design 3.8: check recall/ProjFS/name-surrogate BEFORE enumerating children!
    match meta.kind {
        ChildKind::Partial => {
            return Listing {
                key: Some(meta.key),
                path: meta.path,
                parent: meta.parent,
                outcome: Outcome::Partial,
                case_sensitive: meta.case_sensitive,
                children: Vec::new(),
                time: meta.time,
                kind: Some(ChildKind::Partial),
                hidden: meta.hidden,
            };
        }
        ChildKind::Link => {
            return Listing {
                key: Some(meta.key),
                path: meta.path,
                parent: meta.parent,
                outcome: Outcome::Listed,
                case_sensitive: meta.case_sensitive,
                children: Vec::new(),
                time: meta.time,
                kind: Some(ChildKind::Link),
                hidden: meta.hidden,
            };
        }
        ChildKind::File => {
            return gone_listing(ERROR_PATH_NOT_FOUND.0);
        }
        ChildKind::Folder => {}
    }

    // Enumerate children with `FileIdExtdDirectoryInfo` in 64 KB chunks (design 3.8).
    let mut children = Vec::new();
    loop {
        // SAFETY: `buf` is valid writable memory of `DIR_BUF_BYTES` bytes.
        let res = unsafe {
            GetFileInformationByHandleEx(
                handle.raw(),
                FileIdExtdDirectoryInfo,
                buf.as_mut_ptr() as *mut c_void,
                buf.len() as u32,
            )
        };
        if res.is_err() {
            let code = unsafe { GetLastError().0 };
            if code == ERROR_NO_MORE_FILES.0 {
                break;
            }
            return Listing {
                key: Some(meta.key),
                path: meta.path,
                parent: meta.parent,
                outcome: win32_to_outcome(code),
                case_sensitive: meta.case_sensitive,
                children: Vec::new(),
                time: meta.time,
                kind: Some(meta.kind),
                hidden: meta.hidden,
            };
        }

        let mut offset = 0usize;
        let header_min = std::mem::offset_of!(FILE_ID_EXTD_DIR_INFO, FileName);
        loop {
            if offset + header_min > buf.len() {
                break;
            }
            // SAFETY: `offset + header_min <= buf.len()`; unaligned read for safety.
            let info = unsafe {
                std::ptr::read_unaligned(buf.as_ptr().add(offset) as *const FILE_ID_EXTD_DIR_INFO)
            };
            let name_bytes = info.FileNameLength as usize;
            let name_start = offset + header_min;
            let name_end = name_start.saturating_add(name_bytes).min(buf.len());
            let name_units = (name_end - name_start) / 2;
            let mut name = Vec::with_capacity(name_units);
            for i in 0..name_units {
                let b0 = buf[name_start + i * 2];
                let b1 = buf[name_start + i * 2 + 1];
                name.push(u16::from_le_bytes([b0, b1]));
            }

            if !is_dot_or_dotdot(&name) {
                let attrs = info.FileAttributes;
                let kind = classify_child(attrs, info.ReparsePointTag);
                let is_dir = (attrs & FILE_ATTRIBUTE_DIRECTORY.0) != 0;
                let size = info.EndOfFile.max(0) as u64;
                let key = is_dir.then(|| u128::from_le_bytes(info.FileId.Identifier));
                children.push(Child {
                    name,
                    short: None,
                    kind,
                    kib: bytes_to_kib(is_dir, size),
                    time: filetime_to_unix_secs(info.LastWriteTime, &u.fs, u.time_bias),
                    hidden: (attrs & FILE_ATTRIBUTE_HIDDEN.0) != 0,
                    key,
                });
            }

            if info.NextEntryOffset == 0 {
                break;
            }
            offset = offset.saturating_add(info.NextEntryOffset as usize);
        }
    }

    // Close folder handle before returning (platform m8: never hold folder handles longer than
    // enumeration itself).
    handle.close();

    Listing {
        key: Some(meta.key),
        path: meta.path,
        parent: meta.parent,
        outcome: Outcome::Listed,
        case_sensitive: meta.case_sensitive,
        children,
        time: meta.time,
        kind: Some(meta.kind),
        hidden: meta.hidden,
    }
}

fn list_by_path(u: &WinUnit, keys: &Arc<Mutex<PathKeyTable>>, target: &Target) -> Listing {
    let rel_path: Vec<Vec<u16>> = match target {
        Target::Path(p) => p.clone(),
        Target::Key(k) => {
            if *k == u.root_key {
                Vec::new()
            } else {
                let Some(p) = keys.lock().unwrap_or_else(|e| e.into_inner()).path_of(*k) else {
                    return gone_listing(ERROR_PATH_NOT_FOUND.0);
                };
                p
            }
        }
    };

    // Inspect folder's own attributes first (design 3.8: never enumerate a recall placeholder or
    // name surrogate link).
    let dir_wide = to_verbatim_wide(&u.root_path, &rel_path);
    let attrs = unsafe { GetFileAttributesW(PCWSTR(dir_wide.as_ptr())) };
    if attrs == INVALID_FILE_ATTRIBUTES {
        return gone_listing(unsafe { GetLastError().0 });
    }
    if (attrs & FILE_ATTRIBUTE_DIRECTORY.0) == 0 {
        return gone_listing(ERROR_PATH_NOT_FOUND.0);
    }

    // Open attributes handle briefly to get exact creation time, last-write time, and reparse tag.
    let (creation_time, last_write, reparse_tag, case_sensitive) =
        match open_path_handle(u, &rel_path, FILE_READ_ATTRIBUTES.0) {
            Ok(h) => {
                let basic = read_basic_info(h.raw());
                let tag = if (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0 {
                    read_reparse_tag(h.raw()).unwrap_or(0)
                } else {
                    0
                };
                let cs = read_case_sensitive(h.raw());
                h.close();
                (
                    basic.as_ref().map_or(0, |b| b.CreationTime),
                    basic.as_ref().map_or(0, |b| b.LastWriteTime),
                    tag,
                    cs,
                )
            }
            Err(code) => return gone_listing(code),
        };

    let own_key = keys
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .key_for(&rel_path, creation_time);
    let parent = rel_path.split_last().map(|(own_name, above)| {
        let pkey = if above.is_empty() {
            u.root_key
        } else {
            let mut tbl = keys.lock().unwrap_or_else(|e| e.into_inner());
            tbl.latest_key_of(above).unwrap_or_else(|| tbl.key_for(above, 0))
        };
        (pkey, own_name.clone())
    });

    let own_kind = classify_child(attrs, reparse_tag);
    let own_time = filetime_to_unix_secs(last_write, &u.fs, u.time_bias);
    let own_hidden = (attrs & FILE_ATTRIBUTE_HIDDEN.0) != 0;

    if own_kind == ChildKind::Partial {
        return Listing {
            key: Some(own_key),
            path: rel_path,
            parent,
            outcome: Outcome::Partial,
            case_sensitive,
            children: Vec::new(),
            time: own_time,
            kind: Some(ChildKind::Partial),
            hidden: own_hidden,
        };
    }
    if own_kind == ChildKind::Link {
        return Listing {
            key: Some(own_key),
            path: rel_path,
            parent,
            outcome: Outcome::Listed,
            case_sensitive,
            children: Vec::new(),
            time: own_time,
            kind: Some(ChildKind::Link),
            hidden: own_hidden,
        };
    }

    // Build `\\?\...\*` search pattern for `FindFirstFileExW`.
    let mut pattern = dir_wide;
    // Strip trailing NUL.
    if pattern.last() == Some(&0) {
        pattern.pop();
    }
    if pattern.last() != Some(&(b'\\' as u16)) {
        pattern.push(b'\\' as u16);
    }
    pattern.push(b'*' as u16);
    pattern.push(0);

    let mut data = WIN32_FIND_DATAW::default();
    let mut find = unsafe {
        FindFirstFileExW(
            PCWSTR(pattern.as_ptr()),
            FindExInfoStandard,
            (&mut data as *mut WIN32_FIND_DATAW) as *mut c_void,
            FindExSearchNameMatch,
            None,
            FIND_FIRST_EX_LARGE_FETCH,
        )
    };
    if find.is_err() {
        let code = unsafe { GetLastError().0 };
        // Design 3.7: fallback without LARGE_FETCH when 87 or 50 is refused.
        if code == ERROR_INVALID_PARAMETER.0 || code == ERROR_NOT_SUPPORTED.0 {
            find = unsafe {
                FindFirstFileExW(
                    PCWSTR(pattern.as_ptr()),
                    FindExInfoStandard,
                    (&mut data as *mut WIN32_FIND_DATAW) as *mut c_void,
                    FindExSearchNameMatch,
                    None,
                    FIND_FIRST_EX_FLAGS(0),
                )
            };
        }
    }
    let find_handle = match find {
        Ok(h) if h != INVALID_HANDLE_VALUE => h,
        _ => {
            let code = unsafe { GetLastError().0 };
            if code == ERROR_FILE_NOT_FOUND.0 || code == ERROR_NO_MORE_FILES.0 {
                return Listing {
                    key: Some(own_key),
                    path: rel_path,
                    parent,
                    outcome: Outcome::Listed,
                    case_sensitive,
                    children: Vec::new(),
                    time: own_time,
                    kind: Some(own_kind),
                    hidden: own_hidden,
                };
            }
            return Listing {
                key: Some(own_key),
                path: rel_path,
                parent,
                outcome: win32_to_outcome(code),
                case_sensitive,
                children: Vec::new(),
                time: own_time,
                kind: Some(own_kind),
                hidden: own_hidden,
            };
        }
    };

    let mut children = Vec::new();
    loop {
        let name = wide_cstr(&data.cFileName);
        if !is_dot_or_dotdot(&name) {
            let cattrs = data.dwFileAttributes;
            let reparse_tag = if (cattrs & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0 {
                data.dwReserved0
            } else {
                0
            };
            let kind = classify_child(cattrs, reparse_tag);
            let is_dir = (cattrs & FILE_ATTRIBUTE_DIRECTORY.0) != 0;
            let size = ((data.nFileSizeHigh as u64) << 32) | (data.nFileSizeLow as u64);
            let write_ft = ((data.ftLastWriteTime.dwHighDateTime as i64) << 32)
                | (data.ftLastWriteTime.dwLowDateTime as i64);
            let create_ft = ((data.ftCreationTime.dwHighDateTime as i64) << 32)
                | (data.ftCreationTime.dwLowDateTime as i64);
            let short_raw = wide_cstr(&data.cAlternateFileName);
            let short = if short_raw.is_empty() {
                None
            } else {
                Some(short_raw)
            };
            let key = if is_dir {
                let mut child_path = rel_path.clone();
                child_path.push(name.clone());
                Some(
                    keys.lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .key_for(&child_path, create_ft),
                )
            } else {
                None
            };
            children.push(Child {
                name,
                short,
                kind,
                kib: bytes_to_kib(is_dir, size),
                time: filetime_to_unix_secs(write_ft, &u.fs, u.time_bias),
                hidden: (cattrs & FILE_ATTRIBUTE_HIDDEN.0) != 0,
                key,
            });
        }

        if unsafe { FindNextFileW(find_handle, &mut data) }.is_err() {
            break;
        }
    }
    unsafe {
        let _ = FindClose(find_handle);
    }

    Listing {
        key: Some(own_key),
        path: rel_path,
        parent,
        outcome: Outcome::Listed,
        case_sensitive,
        children,
        time: own_time,
        kind: Some(own_kind),
        hidden: own_hidden,
    }
}

fn read_unit(
    u: &WinUnit,
    keys: &Arc<Mutex<PathKeyTable>>,
    folder: &Target,
    name: &[u16],
) -> Option<Vec<u8>> {
    if u.handles.is_draining() {
        return None;
    }
    let mut rel = resolve_target_rel_path(u, keys, folder)?;
    rel.push(name.to_vec());
    let wide = to_verbatim_wide(&u.root_path, &rel);
    // Check attributes BEFORE opening data so a recall placeholder is never hydrated.
    let attrs = unsafe { GetFileAttributesW(PCWSTR(wide.as_ptr())) };
    if attrs == INVALID_FILE_ATTRIBUTES
        || (attrs & FILE_ATTRIBUTE_DIRECTORY.0) != 0
        || (attrs & (FILE_ATTRIBUTE_RECALL_ON_OPEN | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)) != 0
    {
        return None;
    }
    let raw = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            FILE_READ_DATA.0 | FILE_READ_ATTRIBUTES.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
    }
    .ok()?;
    let handle = u.handles.register(raw).ok()?;
    let mut out = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let mut read = 0u32;
        let ok = unsafe { ReadFile(handle.raw(), Some(&mut chunk), Some(&mut read), None) }.is_ok();
        if !ok || read == 0 {
            break;
        }
        let take = (read as usize).min(MAX_RULE_BYTES.saturating_sub(out.len()));
        out.extend_from_slice(&chunk[..take]);
        if out.len() >= MAX_RULE_BYTES {
            break;
        }
    }
    handle.close();
    Some(out)
}

fn probe_unit(
    u: &WinUnit,
    keys: &Arc<Mutex<PathKeyTable>>,
    folder: &Target,
    name: &[u16],
) -> Probed {
    if u.handles.is_draining() {
        return Probed::Gone(ERROR_NOT_READY.0);
    }
    let Some(mut rel) = resolve_target_rel_path(u, keys, folder) else {
        return Probed::Gone(ERROR_PATH_NOT_FOUND.0);
    };
    rel.push(name.to_vec());
    let handle = match open_path_handle(u, &rel, FILE_READ_ATTRIBUTES.0) {
        Ok(h) => h,
        Err(code) => return win32_to_probed(code),
    };
    let Some(basic) = read_basic_info(handle.raw()) else {
        let code = unsafe { GetLastError().0 };
        handle.close();
        return win32_to_probed(code);
    };
    if (basic.FileAttributes & FILE_ATTRIBUTE_DIRECTORY.0) == 0 {
        handle.close();
        return Probed::Gone(ERROR_FILE_NOT_FOUND.0);
    }
    let canonical = final_path_wide(handle.raw())
        .and_then(|full| strip_root_prefix(&u.canonical_root, &full))
        .unwrap_or_else(|| rel.clone());
    let key = if u.addressing == Addressing::Key {
        read_file_id_128(handle.raw()).unwrap_or(0)
    } else {
        keys.lock()
            .unwrap_or_else(|e| e.into_inner())
            .key_for(&canonical, basic.CreationTime)
    };
    handle.close();
    Probed::Opened {
        key,
        path: canonical,
    }
}

fn links_unit(u: &WinUnit, file: u128) -> Vec<FolderKey> {
    if u.handles.is_draining() {
        return Vec::new();
    }
    let Ok(handle) = open_by_id(u, file, FILE_READ_ATTRIBUTES.0) else {
        return Vec::new();
    };
    let mut cap = 4096usize;
    let mut buf = vec![0u8; cap];
    let mut iosb = IO_STATUS_BLOCK::default();
    let ok = loop {
        let status = unsafe {
            NtQueryInformationFile(
                handle.raw(),
                &mut iosb,
                buf.as_mut_ptr() as *mut c_void,
                buf.len() as u32,
                FILE_INFORMATION_CLASS_HARD_LINK,
            )
        };
        if status.0 >= 0 {
            break true;
        }
        if status.0 == STATUS_BUFFER_OVERFLOW || status.0 == STATUS_BUFFER_TOO_SMALL {
            let needed = if buf.len() >= 4 {
                u32::from_le_bytes(buf[0..4].try_into().unwrap_or([0; 4])) as usize
            } else {
                0
            };
            let next_cap = (needed.max(cap * 2)).min(MAX_LINKS_BYTES);
            if next_cap <= cap {
                break false;
            }
            cap = next_cap;
            buf.resize(cap, 0);
            continue;
        }
        break false;
    };
    handle.close();
    if !ok || buf.len() < 12 {
        return Vec::new();
    }

    // `FILE_LINKS_INFORMATION`:
    //   0..4: BytesNeeded (u32)
    //   4..8: EntriesReturned (u32)
    //   8.. : FILE_LINK_ENTRY_INFORMATION[]:
    //           0..4: NextEntryOffset (u32)
    //           4..8: padding (Wait: on 64-bit Windows, ParentFileId is i64 aligned at +8!)
    //           8..16: ParentFileId (i64)
    //           16..20: FileNameLength (u32)
    //           20.. : FileName ([u16])
    let entries_returned = u32::from_le_bytes(buf[4..8].try_into().unwrap_or([0; 4])) as usize;
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut off = 8usize;
    for _ in 0..entries_returned {
        if off + 16 > buf.len() {
            break;
        }
        let next_off = u32::from_le_bytes(buf[off..off + 4].try_into().unwrap_or([0; 4])) as usize;
        let parent_id = i64::from_le_bytes(buf[off + 8..off + 16].try_into().unwrap_or([0; 8])) as u64;
        let key = u128::from(parent_id);
        if key != 0 && seen.insert(key) {
            out.push(key);
        }
        if next_off == 0 {
            break;
        }
        off = off.saturating_add(next_off);
    }
    out
}

struct FolderMeta {
    key: FolderKey,
    path: Vec<Vec<u16>>,
    parent: Option<(FolderKey, Vec<u16>)>,
    case_sensitive: bool,
    time: u32,
    kind: ChildKind,
    hidden: bool,
}

fn metadata_only_listing(
    u: &WinUnit,
    handle: &CountedHandle,
    outcome: Outcome,
    parent_cache: Option<&ParentKeyCache>,
) -> Listing {
    let Some(meta) = read_folder_meta(u, handle.raw(), parent_cache) else {
        return Listing {
            key: None,
            path: Vec::new(),
            parent: None,
            outcome,
            case_sensitive: false,
            children: Vec::new(),
            time: 0,
            kind: None,
            hidden: false,
        };
    };
    Listing {
        key: Some(meta.key),
        path: meta.path,
        parent: meta.parent,
        outcome,
        case_sensitive: meta.case_sensitive,
        children: Vec::new(),
        time: meta.time,
        kind: Some(meta.kind),
        hidden: meta.hidden,
    }
}

fn read_folder_meta(
    u: &WinUnit,
    handle: HANDLE,
    parent_cache: Option<&ParentKeyCache>,
) -> Option<FolderMeta> {
    let basic = read_basic_info(handle)?;
    let key = read_file_id_128(handle)?;
    let attrs = basic.FileAttributes;
    let reparse_tag = if (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0 {
        read_reparse_tag(handle).unwrap_or(0)
    } else {
        0
    };
    let kind = classify_child(attrs, reparse_tag);
    let case_sensitive = read_case_sensitive(handle);
    let time = filetime_to_unix_secs(basic.LastWriteTime, &u.fs, u.time_bias);
    let hidden = (attrs & FILE_ATTRIBUTE_HIDDEN.0) != 0;

    let path = final_path_wide(handle)
        .and_then(|full| strip_root_prefix(&u.canonical_root, &full))
        .unwrap_or_default();

    if let Some(cache) = parent_cache {
        if !path.is_empty() {
            cache
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .insert(path.clone(), key);
        }
    }

    let parent = if let Some((own_name, above)) = path.split_last() {
        let parent_key = if above.is_empty() {
            u.root_key
        } else if let Some(cached) = parent_cache.and_then(|c| {
            c.read()
                .unwrap_or_else(|e| e.into_inner())
                .get(above)
                .copied()
        }) {
            cached
        } else {
            let resolved = open_path_handle(u, above, FILE_READ_ATTRIBUTES.0)
                .ok()
                .and_then(|ph| {
                    let pk = read_file_id_128(ph.raw());
                    ph.close();
                    pk
                });
            if let (Some(cache), Some(pk)) = (parent_cache, resolved) {
                cache
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(above.to_vec(), pk);
            }
            resolved.unwrap_or(u.root_key)
        };
        Some((parent_key, own_name.clone()))
    } else {
        None
    };

    Some(FolderMeta {
        key,
        path,
        parent,
        case_sensitive,
        time,
        kind,
        hidden,
    })
}

fn open_folder_handle(u: &WinUnit, target: &Target, access: u32) -> Result<CountedHandle, u32> {
    match target {
        Target::Key(key) => open_by_id(u, *key, access),
        Target::Path(rel) => open_path_handle(u, rel, access),
    }
}

fn open_by_id(u: &WinUnit, key: u128, access: u32) -> Result<CountedHandle, u32> {
    let Some(root_h) = u.root_handle.as_ref() else {
        return Err(ERROR_NOT_READY.0);
    };
    let _op = u.handles.acquire_op()?;
    let desc = FILE_ID_DESCRIPTOR {
        dwSize: std::mem::size_of::<FILE_ID_DESCRIPTOR>() as u32,
        Type: windows::Win32::Storage::FileSystem::ExtendedFileIdType,
        Anonymous: FILE_ID_DESCRIPTOR_0 {
            ExtendedFileId: FILE_ID_128 {
                Identifier: key.to_le_bytes(),
            },
        },
    };
    let raw = unsafe {
        OpenFileById(
            root_h.raw(),
            &desc,
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            FILE_FLAGS_AND_ATTRIBUTES(
                FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0,
            ),
        )
    }
    .map_err(|_| unsafe { GetLastError().0 })?;
    u.handles.register(raw)
}

fn open_path_handle(u: &WinUnit, rel: &[Vec<u16>], access: u32) -> Result<CountedHandle, u32> {
    let wide = to_verbatim_wide(&u.root_path, rel);
    let raw = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(
                FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0,
            ),
            None,
        )
    }
    .map_err(|_| unsafe { GetLastError().0 })?;
    u.handles.register(raw)
}

fn resolve_target_rel_path(
    u: &WinUnit,
    keys: &Arc<Mutex<PathKeyTable>>,
    target: &Target,
) -> Option<Vec<Vec<u16>>> {
    match target {
        Target::Path(rel) => Some(rel.clone()),
        Target::Key(key) => {
            if *key == u.root_key {
                return Some(Vec::new());
            }
            if u.addressing == Addressing::Path {
                return keys.lock().unwrap_or_else(|e| e.into_inner()).path_of(*key);
            }
            let h = open_by_id(u, *key, FILE_READ_ATTRIBUTES.0).ok()?;
            let rel = final_path_wide(h.raw())
                .and_then(|full| strip_root_prefix(&u.canonical_root, &full));
            h.close();
            rel
        }
    }
}

fn read_basic_info(handle: HANDLE) -> Option<FILE_BASIC_INFO> {
    let mut info = FILE_BASIC_INFO::default();
    let ok = unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileBasicInfo,
            (&mut info as *mut FILE_BASIC_INFO) as *mut c_void,
            std::mem::size_of::<FILE_BASIC_INFO>() as u32,
        )
    }
    .is_ok();
    ok.then_some(info)
}

fn read_reparse_tag(handle: HANDLE) -> Option<u32> {
    let mut info = FILE_ATTRIBUTE_TAG_INFO::default();
    let ok = unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileAttributeTagInfo,
            (&mut info as *mut FILE_ATTRIBUTE_TAG_INFO) as *mut c_void,
            std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
        )
    }
    .is_ok();
    ok.then_some(info.ReparseTag)
}

fn read_case_sensitive(handle: HANDLE) -> bool {
    let mut flags: u32 = 0;
    let mut iosb = IO_STATUS_BLOCK::default();
    let status = unsafe {
        NtQueryInformationFile(
            handle,
            &mut iosb,
            (&mut flags as *mut u32) as *mut c_void,
            std::mem::size_of::<u32>() as u32,
            FILE_INFORMATION_CLASS_CASE_SENSITIVE,
        )
    };
    status.0 >= 0 && (flags & FILE_CS_FLAG_CASE_SENSITIVE_DIR) != 0
}

/// Reads `GetFinalPathNameByHandleW` stripped of `\\?\` (or `\\?\UNC\` -> `\\`), preserving exact
/// UTF-16 code units (including unpaired surrogates).
pub(crate) fn final_path_wide(handle: HANDLE) -> Option<Vec<u16>> {
    let mut buf = vec![0u16; 512];
    let flags = GETFINALPATHNAMEBYHANDLE_FLAGS(FILE_NAME_NORMALIZED.0 | VOLUME_NAME_DOS.0);
    loop {
        let len = unsafe { GetFinalPathNameByHandleW(handle, &mut buf, flags) } as usize;
        if len == 0 {
            return None;
        }
        if len < buf.len() {
            buf.truncate(len);
            break;
        }
        buf.resize(len + 16, 0);
    }
    // Strip `\\?\UNC\` -> `\\`, or `\\?\` -> ``.
    let unc_prefix: [u16; 8] = [
        b'\\' as u16,
        b'\\' as u16,
        b'?' as u16,
        b'\\' as u16,
        b'U' as u16,
        b'N' as u16,
        b'C' as u16,
        b'\\' as u16,
    ];
    let verb_prefix: [u16; 4] = [b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16];
    let mut out = if buf.starts_with(&unc_prefix) {
        let mut v = vec![b'\\' as u16, b'\\' as u16];
        v.extend_from_slice(&buf[8..]);
        v
    } else if buf.starts_with(&verb_prefix) {
        buf[4..].to_vec()
    } else {
        buf
    };
    while out.len() > 2 && out.last() == Some(&(b'\\' as u16)) {
        out.pop();
    }
    // `C:\` -> `C:` for uniform prefix stripping.
    if out.len() == 3 && out[1] == b':' as u16 && out[2] == b'\\' as u16 {
        out.pop();
    }
    Some(out)
}

/// Strips `root_prefix` (case-insensitively on ASCII / NTFS upcase) from `full`, splitting the
/// remainder on `\` into unit-relative UTF-16 path components.
fn strip_root_prefix(root_prefix: &[u16], full: &[u16]) -> Option<Vec<Vec<u16>>> {
    if full.len() < root_prefix.len() {
        return None;
    }
    let matches = root_prefix
        .iter()
        .zip(full.iter())
        .all(|(&a, &b)| flashrail_match::scope::upcase(a) == flashrail_match::scope::upcase(b));
    if !matches {
        return None;
    }
    let rest = &full[root_prefix.len()..];
    if rest.is_empty() {
        return Some(Vec::new());
    }
    if rest[0] != b'\\' as u16 {
        return None;
    }
    let mut parts = Vec::new();
    for seg in rest[1..].split(|&c| c == b'\\' as u16) {
        if !seg.is_empty() {
            parts.push(seg.to_vec());
        }
    }
    Some(parts)
}

/// Builds a NUL-terminated verbatim UTF-16 path (`\\?\...` or `\\?\UNC\...`) from a root string
/// and unit-relative UTF-16 components.
pub(crate) fn to_verbatim_wide(root: &str, rel: &[Vec<u16>]) -> Vec<u16> {
    let mut out: Vec<u16> = Vec::new();
    let trimmed = root.trim_end_matches(['\\', '/']);
    if let Some(rest) = trimmed.strip_prefix(r"\\?\") {
        out.extend(r"\\?\".encode_utf16());
        out.extend(rest.replace('/', "\\").encode_utf16());
    } else if let Some(rest) = trimmed.strip_prefix(r"\\") {
        out.extend(r"\\?\UNC\".encode_utf16());
        out.extend(rest.replace('/', "\\").encode_utf16());
    } else {
        out.extend(r"\\?\".encode_utf16());
        out.extend(trimmed.replace('/', "\\").encode_utf16());
    }
    if rel.is_empty() {
        // Drive roots (`\\?\C:`) require a trailing backslash to open the root directory.
        if out.last() == Some(&(b':' as u16)) {
            out.push(b'\\' as u16);
        }
    } else {
        for comp in rel {
            if out.last() != Some(&(b'\\' as u16)) {
                out.push(b'\\' as u16);
            }
            out.extend_from_slice(comp);
        }
    }
    out.push(0);
    out
}

fn wide_cstr(buf: &[u16]) -> Vec<u16> {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    buf[..end].to_vec()
}

fn is_dot_or_dotdot(name: &[u16]) -> bool {
    (name.len() == 1 && name[0] == b'.' as u16)
        || (name.len() == 2 && name[0] == b'.' as u16 && name[1] == b'.' as u16)
}

/// Helper to close a raw handle (used by callers outside `VolumeHandles`).
#[allow(dead_code)]
pub(crate) fn close_raw(handle: HANDLE) {
    if !handle.is_invalid() && !handle.0.is_null() {
        unsafe {
            let _ = CloseHandle(handle);
        }
    }
}
