//! Windows volume derivation, identity, membership probes, root handles, drain/reopen, and
//! FAT-family time bias (design revision 6 3.7, revision 7.1 § 8, platform M10, m2, m3, m4, m6,
//! m9).
//!
//! Key guarantees:
//! - [`WinVolumes::derive`] NEVER blocks on a bus/extents or network presence probe: it returns
//!   the last known membership and presence immediately, spawning at most one abandonable probe
//!   thread per GUID under a 2 s deadline (`CancelIoEx` releases its counted handle at timeout).
//! - `%SystemRoot%` and `%USERPROFILE%` volumes are always members from the first derivation,
//!   regardless of bus or probe state.
//! - Bus allowlist admits SATA, NVMe, SAS, SCSI, ATA, RAID, SCM, `BusTypeFileBackedVirtual` (15)
//!   when `DRIVE_FIXED` (VHDX Dev Drives), SD/MMC (12/13) when `RemovableMedia == false` (internal
//!   eMMC), and Spaces (16) only when every pool disk's bus is admitted.
//! - Every volume present at start is treated as an arrival and probed once off-thread (m2); a
//!   cached SATA disk re-arriving on USB loses membership at arrival.
//! - Each NTFS unit keeps two counted root handles (synchronous + overlapped); `root_alive`
//!   verifies the kept root handle.
//! - FAT12/FAT16/FAT32 store local time with `time_bias`; exFAT and NTFS stay UTC (`time_bias=0`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use flashrail_match::scope::{folded, NOISE};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    GetLastError, ERROR_INSUFFICIENT_BUFFER, ERROR_IO_PENDING, ERROR_MORE_DATA, HANDLE,
    INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FindFirstVolumeW, FindNextVolumeW, FindVolumeClose, GetDriveTypeW,
    GetFileAttributesW, GetFileInformationByHandle, GetFileInformationByHandleEx,
    GetVolumeInformationW, GetVolumeNameForVolumeMountPointW, GetVolumePathNameW,
    GetVolumePathNamesForVolumeNameW, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_HIDDEN,
    FILE_FLAGS_AND_ATTRIBUTES, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OVERLAPPED, FILE_ID_INFO,
    FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    INVALID_FILE_ATTRIBUTES, OPEN_EXISTING,
};
use windows::Win32::System::Ioctl::{
    IOCTL_STORAGE_QUERY_PROPERTY, STORAGE_DEVICE_DESCRIPTOR, STORAGE_PROPERTY_QUERY,
    VOLUME_DISK_EXTENTS,
};

const IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS: u32 = 0x0056_0000;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
use windows::Win32::System::IO::{CancelIoEx, DeviceIoControl, GetOverlappedResult, OVERLAPPED};

use super::handles::{CountedHandle, DrainOutcome, VolumeHandles};
use super::port::CompletionPort;
use crate::platform::{Addressing, FolderKey, SourceKind, UnitId, UnitInfo, Volumes};

/// IOCP completion key posted by [`VolumeWatcher`] on `DBT_DEVICEARRIVAL` /
/// `DBT_DEVICEREMOVECOMPLETE` so `flashrail-index` re-derives volumes immediately (F1.6 M1).
pub const WAKE_VOLUME_EVENT: usize = 0x564F_4C45;

/// Windows drive type constants (`GetDriveTypeW`).
pub const DRIVE_UNKNOWN: u32 = 0;
pub const DRIVE_NO_ROOT_DIR: u32 = 1;
pub const DRIVE_REMOVABLE: u32 = 2;
pub const DRIVE_FIXED: u32 = 3;
pub const DRIVE_REMOTE: u32 = 4;
pub const DRIVE_CDROM: u32 = 5;
pub const DRIVE_RAMDISK: u32 = 6;

/// Windows `STORAGE_BUS_TYPE` numeric values used for membership decisions.
pub const BUS_SCSI: u32 = 1;
pub const BUS_ATAPI: u32 = 2;
pub const BUS_ATA: u32 = 3;
pub const BUS_USB: u32 = 7;
pub const BUS_RAID: u32 = 8;
pub const BUS_SAS: u32 = 10;
pub const BUS_SATA: u32 = 11;
pub const BUS_SD: u32 = 12;
pub const BUS_MMC: u32 = 13;
pub const BUS_VIRTUAL: u32 = 14;
pub const BUS_FILE_BACKED_VIRTUAL: u32 = 15;
pub const BUS_SPACES: u32 = 16;
pub const BUS_NVME: u32 = 17;
pub const BUS_SCM: u32 = 19;

/// Deadline for a single volume membership or network presence probe (design 3.7, platform m3).
pub const PROBE_DEADLINE: Duration = Duration::from_secs(2);
/// Maximum time a drain waits for counted handles to close (design 3.7).
pub const DRAIN_TIMEOUT: Duration = Duration::from_secs(1);
/// Time after which `derive()` attempts to reopen a `Closing` volume (design 3.7).
pub const REOPEN_AFTER: Duration = Duration::from_secs(5);
/// Completion-port wake key posted when an async probe completes.
pub const WAKE_PROBE_DONE: usize = 0x5052_4F42;

/// Stable volume identity: GUID + volume serial + filesystem name (design 3.7).
/// A change in serial or filesystem on the same GUID is a brand-new volume (new `UnitId`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct VolumeIdentity {
    pub guid: String,
    pub serial: u32,
    pub fs: String,
}

/// Bus and removable-media properties of one physical disk extent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiskExtentBus {
    pub disk_number: u32,
    pub bus_type: u32,
    pub removable_media: bool,
    /// For `BUS_SPACES` (16), the underlying pool disks' properties (platform m9).
    pub pool_disks: Vec<(u32, bool)>,
}

/// Result of one off-thread membership probe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProbeAnswer {
    /// Extents and every extent disk's bus were read cleanly.
    Extents(Vec<DiskExtentBus>),
    /// Extents or bus query failed (e.g. CBFS returns 1, or disk refused).
    Refused(u32),
    /// Probe exceeded `PROBE_DEADLINE` and was cancelled/abandoned.
    TimedOut,
}

/// Snapshot of one OS volume as enumerated by `VolumeOs::enumerate`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OsVolume {
    pub guid: String,
    pub mounts: Vec<String>,
    pub serial: u32,
    pub fs: String,
    pub drive_type: u32,
}

/// Device/PnP volume lifecycle events delivered by Windows notifications (design 3.7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VolumeEvent {
    QueryRemove,
    RemovePending,
    RemoveComplete,
    Lock,
    Dismount,
    RemoveFailed,
    LockFailed,
    Unlock,
    DismountFailed,
    Mount,
    Arrival,
}

/// Root handles kept per present volume.
pub struct KeptRoots {
    pub sync_root: CountedHandle,
    /// Second counted root handle for NTFS volumes (opened `FILE_FLAG_OVERLAPPED` for journal arms).
    pub overlapped_root: Option<CountedHandle>,
    pub root_key: FolderKey,
}

/// Abstraction over Win32 volume calls so [`WinVolumes`] works identically on real Windows and in
/// deterministic `T-volumes` / `T-remove` tests (including hanging probes, bus 15, Spaces, USB).
pub trait VolumeOs: Send + Sync + 'static {
    fn enumerate(&self) -> Vec<OsVolume>;
    fn system_volume_guid(&self) -> Option<String>;
    fn home_volume_guid(&self) -> Option<String>;
    fn local_time_bias_secs(&self) -> i32;
    fn is_mount_hidden(&self, mount: &str) -> bool;
    /// Probes extents and bus types for `guid` using handles counted in `pool`.
    fn probe_volume(
        &self,
        guid: &str,
        pool: &Arc<VolumeHandles>,
        deadline: Duration,
    ) -> ProbeAnswer;
    /// Opens the kept root handle(s) for `guid` counted in `pool`.
    fn open_roots(
        &self,
        guid: &str,
        is_ntfs: bool,
        pool: &Arc<VolumeHandles>,
    ) -> Result<KeptRoots, u32>;
    /// Checks whether the kept synchronous root handle still refers to a live volume with `serial`.
    fn check_root_alive(&self, handle: &CountedHandle, expected_serial: u32) -> bool;
    /// Probes whether a UNC share root is reachable.
    fn probe_network_root(&self, unc: &str) -> bool;
}

/// Whether one disk extent's bus is admitted as fixed internal storage (design 3.7, M10, m9).
pub fn extent_bus_admitted(drive_type: u32, bus: &DiskExtentBus) -> bool {
    match bus.bus_type {
        BUS_SCSI | BUS_ATA | BUS_RAID | BUS_SAS | BUS_SATA | BUS_NVME | BUS_SCM => true,
        // Platform M10: admit bus 15 (VHDX Dev Drive) when the volume is DRIVE_FIXED.
        BUS_FILE_BACKED_VIRTUAL => drive_type == DRIVE_FIXED,
        // Platform m9: admit internal eMMC/SD only when RemovableMedia is false.
        BUS_SD | BUS_MMC => !bus.removable_media,
        // Platform m9: admit Storage Spaces only when every pool disk's bus is admitted.
        BUS_SPACES => {
            !bus.pool_disks.is_empty()
                && bus.pool_disks.iter().all(|&(b, rem)| {
                    b != BUS_SPACES
                        && extent_bus_admitted(
                            drive_type,
                            &DiskExtentBus {
                                disk_number: 0,
                                bus_type: b,
                                removable_media: rem,
                                pool_disks: Vec::new(),
                            },
                        )
                })
        }
        _ => false,
    }
}

/// Whether a filesystem name is eligible for automatic fixed-volume membership (design 3.7).
pub fn fixed_fs_eligible(fs: &str) -> bool {
    let up = fs.to_ascii_uppercase();
    matches!(up.as_str(), "NTFS" | "REFS" | "EXFAT" | "FAT32")
}

/// Whether a filesystem uses on-disk local time (FAT12/FAT16/FAT32) rather than UTC (NTFS, exFAT,
/// ReFS). Platform m6: exFAT keeps reported UTC; FAT12/FAT16/FAT32 keep local time.
pub fn is_fat_local_time_fs(fs: &str) -> bool {
    let up = fs.to_ascii_uppercase();
    matches!(up.as_str(), "FAT" | "FAT12" | "FAT16" | "FAT32")
}

/// Compares a stored FAT-family timestamp against a newly listed one across a time-zone bias
/// change (platform m6).
///
/// On FAT12/FAT16/FAT32, if Windows reports UTC computed with the bias in force at the read, a
/// daylight-saving or time-zone change shifts every reported time by `old_bias - new_bias` seconds.
/// Comparing equal when `listed == stored` OR `(listed - stored) == (old_bias - new_bias)` ensures
/// a DST/TZ shift writes zero `REPL` records. On exFAT and NTFS (`!is_fat_local_time_fs`), times
/// are true UTC and must match strictly.
pub fn fat_times_equal(fs: &str, stored: u32, listed: u32, old_bias: i32, new_bias: i32) -> bool {
    if listed == stored {
        return true;
    }
    if !is_fat_local_time_fs(fs) {
        return false;
    }
    let delta = i64::from(listed) - i64::from(stored);
    let bias_shift = i64::from(old_bias) - i64::from(new_bias);
    delta == bias_shift || delta == -bias_shift
}

/// Converts a Windows local-time `bias` (minutes added to local time to get UTC, from
/// `TIME_ZONE_INFORMATION`) into seconds.
pub fn bias_secs_for_fs(fs: &str, local_bias_secs: i32) -> i32 {
    if is_fat_local_time_fs(fs) {
        local_bias_secs
    } else {
        0
    }
}

/// Selects the display mount path of a unit (design 3.7): lowest drive letter (`C:\` < `D:\`),
/// else shortest folder mount path in byte length, breaking ties in byte order.
pub fn display_mount(mounts: &[String]) -> Option<String> {
    if mounts.is_empty() {
        return None;
    }
    let is_drive_letter = |m: &str| -> Option<u8> {
        let bytes = m.as_bytes();
        if (bytes.len() == 2 || (bytes.len() == 3 && (bytes[2] == b'\\' || bytes[2] == b'/')))
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
        {
            Some(bytes[0].to_ascii_uppercase())
        } else {
            None
        }
    };
    let mut best_drive: Option<(u8, &String)> = None;
    for m in mounts {
        if let Some(letter) = is_drive_letter(m) {
            if best_drive.is_none_or(|(b, _)| letter < b) {
                best_drive = Some((letter, m));
            }
        }
    }
    if let Some((_, m)) = best_drive {
        return Some(normalize_mount_display(m));
    }
    mounts
        .iter()
        .min_by(|a, b| {
            a.len()
                .cmp(&b.len())
                .then_with(|| a.as_bytes().cmp(b.as_bytes()))
        })
        .map(|m| normalize_mount_display(m))
}

fn normalize_mount_display(m: &str) -> String {
    let s = m.replace('/', "\\");
    let bytes = s.as_bytes();
    // Drive root like `C:\` -> `C:` (matching `scope.rs` / `search` mount format, or trimmed
    // trailing slash for folder mounts like `C:\mnt\vol`).
    if bytes.len() == 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\' {
        return s[..2].to_string();
    }
    s.trim_end_matches('\\').to_string()
}

/// Checks whether a mount path lies inside a `NOISE`, dot-named, excluded, or hidden folder.
fn mount_inside_skipped<O: VolumeOs>(os: &O, mount: &str, excluded_folded: &[String]) -> bool {
    let norm = folded(mount);
    for ex in excluded_folded {
        if flashrail_match::scope::within(&norm, ex) {
            return true;
        }
    }
    let trimmed = mount.trim_end_matches(['\\', '/']);
    let mut parts = trimmed.split(['\\', '/']).filter(|p| !p.is_empty());
    // Skip drive letter component (`C:`).
    let _drive = parts.next();
    for comp in parts {
        if comp.starts_with('.') {
            return true;
        }
        if NOISE.iter().any(|&n| n.eq_ignore_ascii_case(comp)) {
            return true;
        }
    }
    // Check hidden attribute only for folder mounts (not bare drive roots `C:\`).
    let is_folder_mount = trimmed.len() > 2 && trimmed.contains('\\');
    if is_folder_mount && os.is_mount_hidden(trimmed) {
        return true;
    }
    false
}

/// Normalizes a UNC root (`\\server\share\...` -> `\\server\share`).
pub fn normalize_unc_root(path: &str) -> Option<String> {
    let s = path.trim().replace('/', "\\");
    let rest = s
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| s.strip_prefix(r"\\"))?;
    let mut parts = rest.split('\\').filter(|p| !p.is_empty());
    let server = parts.next()?;
    let share = parts.next()?;
    Some(format!(r"\\{server}\{share}"))
}

#[derive(Clone, Debug)]
enum ProbeState {
    Idle,
    Running {
        started: Instant,
    },
    Done {
        identity: VolumeIdentity,
        answer: ProbeAnswer,
    },
}

struct SharedProbeSlot {
    state: ProbeState,
    abandoned_threads: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lifecycle {
    Open,
    Closing { drained_at: Instant },
}

struct VolumeSlot {
    id: UnitId,
    identity: VolumeIdentity,
    mounts: Vec<String>,
    display: String,
    drive_type: u32,
    handles: Arc<VolumeHandles>,
    roots: Option<KeptRoots>,
    probe: Arc<Mutex<SharedProbeSlot>>,
    lifecycle: Lifecycle,
    /// Whether this volume was present at the previous `derive()` call (platform m2: arrival test).
    was_present: bool,
    /// Whether this volume is currently seen in OS enumeration.
    os_present: bool,
}

struct NetworkSlot {
    id: UnitId,
    unc_root: String,
    handles: Arc<VolumeHandles>,
    present: Arc<Mutex<NetworkProbeState>>,
}

struct NetworkProbeState {
    last_known: bool,
    probed: bool,
    in_flight: bool,
    started: Option<Instant>,
}

/// Windows `Volumes` implementation (design 3.7, § 8).
pub struct WinVolumes<O: VolumeOs = RealVolumeOs> {
    os: Arc<O>,
    port: Option<CompletionPort>,
    next_id: UnitId,
    /// Current active slot per volume GUID.
    by_guid: BTreeMap<String, VolumeSlot>,
    /// Index from `UnitId` to GUID for local volumes.
    id_to_guid: HashMap<UnitId, String>,
    /// Network UNC roots (opt-in via `files.roots`).
    network: BTreeMap<String, NetworkSlot>,
    /// Explicit opt-in root paths (folded) so removable/virtual/network volumes opted into
    /// `files.roots` are surfaced as present units.
    opt_in_roots: Vec<String>,
    /// Folded exclusion paths checked against fixed-volume mount paths.
    excluded_folded: Vec<String>,
    /// Optional clock override for deterministic `Closing` -> 5 s reopen tests.
    reopen_after: Duration,
    /// Probe deadline (defaults to `PROBE_DEADLINE` = 2 s).
    probe_deadline: Duration,
    /// When true (sabotage only!), `derive()` waits synchronously for pending probes.
    #[cfg(any(test, feature = "fake"))]
    pub sabotage_wait_on_probe: bool,
}

impl WinVolumes<RealVolumeOs> {
    pub fn new(port: Option<CompletionPort>) -> Self {
        Self::with_os(Arc::new(RealVolumeOs), port)
    }
}

impl<O: VolumeOs> WinVolumes<O> {
    pub fn with_os(os: Arc<O>, port: Option<CompletionPort>) -> Self {
        Self {
            os,
            port,
            next_id: 1,
            by_guid: BTreeMap::new(),
            id_to_guid: HashMap::new(),
            network: BTreeMap::new(),
            opt_in_roots: Vec::new(),
            excluded_folded: Vec::new(),
            reopen_after: REOPEN_AFTER,
            probe_deadline: PROBE_DEADLINE,
            #[cfg(any(test, feature = "fake"))]
            sabotage_wait_on_probe: false,
        }
    }

    /// Configures the probe deadline (primarily for fast unit tests).
    pub fn set_probe_deadline(&mut self, deadline: Duration) {
        self.probe_deadline = deadline;
    }

    /// Configures the `Closing` reopen delay (defaults to 5 s).
    pub fn set_reopen_after(&mut self, after: Duration) {
        self.reopen_after = after;
    }

    /// Sets explicit opt-in roots (`files.roots`) and excluded folders (folded) so derivation
    /// knows which removable/virtual/network roots were opted in and which folder mounts are
    /// inside exclusions.
    pub fn set_scope_hints(&mut self, opt_in_roots: &[String], excluded: &[String]) {
        self.opt_in_roots = opt_in_roots.iter().map(|r| folded(r)).collect();
        self.excluded_folded = excluded.iter().map(|e| folded(e)).collect();

        // Register/prune network UNC roots from `opt_in_roots`.
        let mut wanted_unc = HashSet::new();
        for raw in opt_in_roots {
            if let Some(unc) = normalize_unc_root(raw) {
                let key = unc.to_ascii_lowercase();
                wanted_unc.insert(key.clone());
                if !self.network.contains_key(&key) {
                    let id = self.alloc_id();
                    self.network.insert(
                        key,
                        NetworkSlot {
                            id,
                            unc_root: unc,
                            handles: Arc::new(VolumeHandles::new()),
                            present: Arc::new(Mutex::new(NetworkProbeState {
                                last_known: false,
                                probed: false,
                                in_flight: false,
                                started: None,
                            })),
                        },
                    );
                }
            }
        }
        self.network.retain(|k, _| wanted_unc.contains(k));
    }

    /// Marks every registered network share for one fresh reachability probe on the next
    /// [`Volumes::derive`] call (invoked on explicit OS device/volume events, never on
    /// `WAKE_PROBE_DONE`, so steady-state probing never spins; F1.6 Round 2 C1).
    pub fn mark_network_reprobe(&mut self) {
        for net in self.network.values() {
            let mut st = net.present.lock().unwrap_or_else(|e| e.into_inner());
            if !st.in_flight {
                st.probed = false;
            }
        }
    }

    fn alloc_id(&mut self) -> UnitId {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        id
    }

    /// Returns the `VolumeHandles` pool for a local or network unit (used by `WinLister` and F1.5 sources).
    pub fn handles_of(&self, unit: UnitId) -> Option<Arc<VolumeHandles>> {
        if let Some(guid) = self.id_to_guid.get(&unit) {
            let slot = self.by_guid.get(guid)?;
            return Some(Arc::clone(&slot.handles));
        }
        self.network
            .values()
            .find(|slot| slot.id == unit)
            .map(|slot| Arc::clone(&slot.handles))
    }

    /// Returns the synchronous root handle raw value for an NTFS unit (for `OpenFileById` hint),
    /// alongside an `OpGuard` that keeps the handle count held while the caller uses it.
    pub fn with_sync_root<R>(
        &self,
        unit: UnitId,
        f: impl FnOnce(HANDLE, &VolumeIdentity, &str) -> R,
    ) -> Option<R> {
        let guid = self.id_to_guid.get(&unit)?;
        let slot = self.by_guid.get(guid)?;
        if slot.lifecycle != Lifecycle::Open {
            return None;
        }
        let roots = slot.roots.as_ref()?;
        let _guard = slot.handles.acquire_op().ok()?;
        Some(f(roots.sync_root.raw(), &slot.identity, &slot.display))
    }

    /// Returns the display mount path and filesystem name for a local or network unit.
    pub fn unit_meta(&self, unit: UnitId) -> Option<(String, String, Addressing)> {
        if let Some(guid) = self.id_to_guid.get(&unit) {
            let slot = self.by_guid.get(guid)?;
            let addr = if slot.identity.fs.eq_ignore_ascii_case("NTFS") {
                Addressing::Key
            } else {
                Addressing::Path
            };
            return Some((slot.display.clone(), slot.identity.fs.clone(), addr));
        }
        for net in self.network.values() {
            if net.id == unit {
                return Some((net.unc_root.clone(), "SMB".to_string(), Addressing::Path));
            }
        }
        None
    }

    /// Delivers a PnP/volume lifecycle event (`QueryRemove`, `Lock`, `Dismount`, `Arrival`, etc.).
    pub fn on_event(&mut self, guid: &str, event: VolumeEvent) -> Option<DrainOutcome> {
        let key = normalize_guid(guid);
        match event {
            VolumeEvent::QueryRemove
            | VolumeEvent::RemovePending
            | VolumeEvent::RemoveComplete
            | VolumeEvent::Lock
            | VolumeEvent::Dismount => {
                let slot = self.by_guid.get_mut(&key)?;
                // Drop kept root handles first so `drain` releases them cleanly without waiting
                // on ourselves.
                slot.roots = None;
                slot.lifecycle = Lifecycle::Closing {
                    drained_at: Instant::now(),
                };
                let outcome = slot.handles.drain(DRAIN_TIMEOUT);
                Some(outcome)
            }
            VolumeEvent::RemoveFailed
            | VolumeEvent::LockFailed
            | VolumeEvent::Unlock
            | VolumeEvent::DismountFailed
            | VolumeEvent::Mount => {
                let slot = self.by_guid.get_mut(&key)?;
                slot.handles.reopen();
                slot.lifecycle = Lifecycle::Open;
                // Re-verify identity and re-open root handles on the next `derive()`.
                slot.roots = None;
                None
            }
            VolumeEvent::Arrival => {
                if let Some(slot) = self.by_guid.get_mut(&key) {
                    slot.handles.reopen();
                    slot.lifecycle = Lifecycle::Open;
                    slot.roots = None;
                    // Force a fresh membership probe on arrival (design 3.7, m2).
                    let mut p = slot.probe.lock().unwrap_or_else(|e| e.into_inner());
                    p.state = ProbeState::Idle;
                }
                None
            }
        }
    }

    /// Spawns an abandonable off-thread membership probe for `guid` (at most 1 abandoned thread
    /// per GUID, 2 s deadline, counted handle cancelled on timeout).
    fn start_probe(
        os: &Arc<O>,
        port: &Option<CompletionPort>,
        guid: &str,
        identity: &VolumeIdentity,
        handles: &Arc<VolumeHandles>,
        probe_slot: &Arc<Mutex<SharedProbeSlot>>,
        deadline: Duration,
    ) {
        {
            let mut g = probe_slot.lock().unwrap_or_else(|e| e.into_inner());
            if g.abandoned_threads >= 1 {
                return;
            }
            match &g.state {
                ProbeState::Running { started, .. } if started.elapsed() < deadline => return,
                ProbeState::Running { .. } => {
                    // Previous probe passed its deadline: mark abandoned and do not spawn another
                    // thread while one abandoned thread is still stuck (at most 1 per GUID).
                    g.abandoned_threads += 1;
                    g.state = ProbeState::Done {
                        identity: identity.clone(),
                        answer: ProbeAnswer::TimedOut,
                    };
                    return;
                }
                ProbeState::Done {
                    identity: cached, ..
                } if cached == identity => return,
                _ => {}
            }
            g.state = ProbeState::Running {
                started: Instant::now(),
            };
        }

        let os = Arc::clone(os);
        let port = port.clone();
        let guid = guid.to_string();
        let identity = identity.clone();
        let handles = Arc::clone(handles);
        let probe_slot = Arc::clone(probe_slot);

        let _ = std::thread::Builder::new()
            .name(format!("flashrail-vol-probe"))
            .spawn(move || {
                let answer = os.probe_volume(&guid, &handles, deadline);
                let mut g = probe_slot.lock().unwrap_or_else(|e| e.into_inner());
                let was_abandoned = matches!(
                    &g.state,
                    ProbeState::Done {
                        answer: ProbeAnswer::TimedOut,
                        ..
                    }
                );
                if was_abandoned {
                    g.abandoned_threads = g.abandoned_threads.saturating_sub(1);
                }
                g.state = ProbeState::Done { identity, answer };
                drop(g);
                if let Some(p) = port {
                    let _ = p.post(WAKE_PROBE_DONE, 0, 0);
                }
            });
    }

    /// Evaluates whether `slot` is an automatic fixed-volume member based on its current cached
    /// probe answer (never waiting).
    fn is_fixed_member(
        &self,
        slot: &VolumeSlot,
        sys_guid: Option<&str>,
        home_guid: Option<&str>,
    ) -> bool {
        // System and home volumes are ALWAYS members regardless of bus or probe (design 3.7).
        if sys_guid.is_some_and(|g| g.eq_ignore_ascii_case(&slot.identity.guid))
            || home_guid.is_some_and(|g| g.eq_ignore_ascii_case(&slot.identity.guid))
        {
            return true;
        }
        if slot.drive_type != DRIVE_FIXED || !fixed_fs_eligible(&slot.identity.fs) {
            return false;
        }
        // Must have at least one mount path not inside an excluded, hidden, or NOISE folder.
        let has_clean_mount = slot
            .mounts
            .iter()
            .any(|m| !mount_inside_skipped(self.os.as_ref(), m, &self.excluded_folded));
        if !has_clean_mount {
            return false;
        }
        let p = slot.probe.lock().unwrap_or_else(|e| e.into_inner());
        match &p.state {
            ProbeState::Done {
                identity,
                answer: ProbeAnswer::Extents(extents),
            } if identity == &slot.identity && !extents.is_empty() => extents
                .iter()
                .all(|e| extent_bus_admitted(slot.drive_type, e)),
            _ => false,
        }
    }

    fn is_opted_in(&self, mounts: &[String]) -> bool {
        if self.opt_in_roots.is_empty() {
            return false;
        }
        mounts.iter().any(|m| {
            let fm = folded(m);
            self.opt_in_roots
                .iter()
                .any(|root| flashrail_match::scope::within(root, &fm))
        })
    }

    fn derive_network_units(&mut self, out: &mut Vec<UnitInfo>) {
        let deadline = self.probe_deadline;
        for net in self.network.values() {
            let present;
            let should_spawn;
            {
                let mut st = net.present.lock().unwrap_or_else(|e| e.into_inner());
                if st.in_flight {
                    if st.started.is_some_and(|s| s.elapsed() >= deadline) {
                        // Past 2 s deadline -> absent while probe hangs (design 3.7); clear
                        // `last_known` so an eventual `ok = true` sees `changed == true` and
                        // posts `WAKE_PROBE_DONE` (F1.6 Round 3 m1).
                        st.last_known = false;
                        present = false;
                    } else {
                        present = st.last_known;
                    }
                    should_spawn = false;
                } else if st.probed {
                    // Already probed at steady state: return cached presence without spawning a
                    // new probe thread (prevents infinite WAKE_PROBE_DONE spin loop, F1.6 C1).
                    present = st.last_known;
                    should_spawn = false;
                } else {
                    present = st.last_known;
                    st.in_flight = true;
                    st.started = Some(Instant::now());
                    should_spawn = true;
                }
            }
            if should_spawn {
                let os = Arc::clone(&self.os);
                let port = self.port.clone();
                let unc = net.unc_root.clone();
                let st = Arc::clone(&net.present);
                let _ = std::thread::Builder::new()
                    .name("flashrail-net-probe".to_string())
                    .spawn(move || {
                        let ok = os.probe_network_root(&unc);
                        let mut g = st.lock().unwrap_or_else(|e| e.into_inner());
                        let changed = g.last_known != ok;
                        g.last_known = ok;
                        g.probed = true;
                        g.in_flight = false;
                        g.started = None;
                        drop(g);
                        if changed {
                            if let Some(p) = port {
                                let _ = p.post(WAKE_PROBE_DONE, 0, 0);
                            }
                        }
                    });
            }
            out.push(UnitInfo {
                id: net.id,
                mounts: if present {
                    vec![net.unc_root.clone()]
                } else {
                    Vec::new()
                },
                display: if present {
                    net.unc_root.clone()
                } else {
                    String::new()
                },
                fs: "SMB".to_string(),
                fixed: false,
                addressing: Addressing::Path,
                source: SourceKind::Watch,
                present,
                root: 1,
                time_bias: 0,
            });
        }
    }
}

impl<O: VolumeOs> Volumes for WinVolumes<O> {
    fn derive(&mut self) -> Vec<UnitInfo> {
        let os_vols = self.os.enumerate();
        let sys_guid = self.os.system_volume_guid().map(|g| normalize_guid(&g));
        let home_guid = self.os.home_volume_guid().map(|g| normalize_guid(&g));
        let local_bias = self.os.local_time_bias_secs();

        let mut seen_guids = HashSet::new();
        for vol in os_vols {
            let guid = normalize_guid(&vol.guid);
            seen_guids.insert(guid.clone());
            let identity = VolumeIdentity {
                guid: guid.clone(),
                serial: vol.serial,
                fs: vol.fs.clone(),
            };
            let mounts = vol.mounts;
            let display = display_mount(&mounts).unwrap_or_default();

            let needs_new_slot = match self.by_guid.get(&guid) {
                None => true,
                Some(existing) => existing.identity != identity,
            };

            if needs_new_slot {
                if let Some(old) = self.by_guid.remove(&guid) {
                    self.id_to_guid.remove(&old.id);
                    drop(old.roots);
                    let _ = old.handles.drain(DRAIN_TIMEOUT);
                }
                let id = self.alloc_id();
                self.id_to_guid.insert(id, guid.clone());
                self.by_guid.insert(
                    guid.clone(),
                    VolumeSlot {
                        id,
                        identity,
                        mounts,
                        display,
                        drive_type: vol.drive_type,
                        handles: Arc::new(VolumeHandles::new()),
                        roots: None,
                        probe: Arc::new(Mutex::new(SharedProbeSlot {
                            state: ProbeState::Idle,
                            abandoned_threads: 0,
                        })),
                        lifecycle: Lifecycle::Open,
                        was_present: false,
                        os_present: true,
                    },
                );
            } else if let Some(slot) = self.by_guid.get_mut(&guid) {
                slot.mounts = mounts;
                slot.display = display;
                slot.drive_type = vol.drive_type;
                slot.os_present = true;

                // Platform m2: a volume returning after being absent is an arrival -> re-probe.
                if !slot.was_present {
                    let mut p = slot.probe.lock().unwrap_or_else(|e| e.into_inner());
                    p.state = ProbeState::Idle;
                }

                // Design 3.7: a `Closing` volume whose drain is older than 5 s and whose root
                // opens by GUID is reopened by derivation (identity already matched above).
                if let Lifecycle::Closing { drained_at } = slot.lifecycle {
                    if drained_at.elapsed() >= self.reopen_after {
                        slot.handles.reopen();
                        let is_ntfs = slot.identity.fs.eq_ignore_ascii_case("NTFS");
                        if let Ok(roots) = self.os.open_roots(&guid, is_ntfs, &slot.handles) {
                            slot.roots = Some(roots);
                            slot.lifecycle = Lifecycle::Open;
                        } else {
                            let _ = slot.handles.drain(Duration::from_millis(50));
                        }
                    }
                }
            }
        }

        // Mark volumes that disappeared from OS enumeration as absent.
        for (guid, slot) in &mut self.by_guid {
            if !seen_guids.contains(guid) {
                slot.os_present = false;
                slot.was_present = false;
                slot.roots = None;
            }
        }

        // Start off-thread membership probes for arrivals (never waited for!).
        let guids: Vec<String> = self.by_guid.keys().cloned().collect();
        for guid in &guids {
            let slot = self.by_guid.get_mut(guid).expect("guid exists");
            if !slot.os_present {
                continue;
            }
            let is_sys_or_home = sys_guid
                .as_deref()
                .is_some_and(|g| g.eq_ignore_ascii_case(guid))
                || home_guid
                    .as_deref()
                    .is_some_and(|g| g.eq_ignore_ascii_case(guid));
            let should_probe = !is_sys_or_home
                && slot.drive_type == DRIVE_FIXED
                && fixed_fs_eligible(&slot.identity.fs)
                && !slot.mounts.is_empty();
            if should_probe {
                Self::start_probe(
                    &self.os,
                    &self.port,
                    guid,
                    &slot.identity,
                    &slot.handles,
                    &slot.probe,
                    self.probe_deadline,
                );
                #[cfg(any(test, feature = "fake"))]
                if self.sabotage_wait_on_probe {
                    loop {
                        let done = {
                            let g = slot.probe.lock().unwrap_or_else(|e| e.into_inner());
                            matches!(g.state, ProbeState::Done { .. })
                        };
                        if done {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
            }
            slot.was_present = true;
        }

        // Open kept root handles for Open + present member/opted-in units and build `UnitInfo`.
        let mut out = Vec::new();
        for guid in guids {
            let fixed = {
                let slot = self.by_guid.get(&guid).expect("guid exists");
                self.is_fixed_member(slot, sys_guid.as_deref(), home_guid.as_deref())
            };
            let opted_in = {
                let slot = self.by_guid.get(&guid).expect("guid exists");
                self.is_opted_in(&slot.mounts)
            };
            let slot = self.by_guid.get_mut(&guid).expect("guid exists");
            if !fixed && !opted_in {
                continue;
            }
            let has_mount = !slot.display.is_empty();
            let is_ntfs = slot.identity.fs.eq_ignore_ascii_case("NTFS");
            let mut present = slot.os_present && has_mount && slot.lifecycle == Lifecycle::Open;
            if present && slot.roots.is_none() {
                match self.os.open_roots(&guid, is_ntfs, &slot.handles) {
                    Ok(roots) => slot.roots = Some(roots),
                    Err(_) => present = false,
                }
            }
            let root_key = slot.roots.as_ref().map_or(1, |r| r.root_key);
            let (addressing, source) = if is_ntfs {
                (Addressing::Key, SourceKind::Journal)
            } else {
                (Addressing::Path, SourceKind::Watch)
            };
            out.push(UnitInfo {
                id: slot.id,
                mounts: if present {
                    slot.mounts
                        .iter()
                        .map(|m| normalize_mount_display(m))
                        .collect()
                } else {
                    Vec::new()
                },
                display: if present {
                    slot.display.clone()
                } else {
                    String::new()
                },
                fs: slot.identity.fs.clone(),
                fixed,
                addressing,
                source,
                present,
                root: root_key,
                time_bias: bias_secs_for_fs(&slot.identity.fs, local_bias),
            });
        }

        self.derive_network_units(&mut out);
        out
    }

    fn root_alive(&mut self, unit: UnitId) -> bool {
        if let Some(guid) = self.id_to_guid.get(&unit) {
            let Some(slot) = self.by_guid.get(guid) else {
                return false;
            };
            if !slot.os_present || slot.lifecycle != Lifecycle::Open || slot.handles.is_draining() {
                return false;
            }
            let Some(roots) = slot.roots.as_ref() else {
                return false;
            };
            let Ok(_guard) = slot.handles.acquire_op() else {
                return false;
            };
            return self
                .os
                .check_root_alive(&roots.sync_root, slot.identity.serial);
        }
        for net in self.network.values() {
            if net.id == unit {
                let g = net.present.lock().unwrap_or_else(|e| e.into_inner());
                return g.last_known
                    && !(g.in_flight
                        && g.started
                            .is_some_and(|s| s.elapsed() >= self.probe_deadline));
            }
        }
        false
    }
}

fn normalize_guid(guid: &str) -> String {
    let mut s = guid.trim().to_ascii_lowercase();
    if !s.ends_with('\\') {
        s.push('\\');
    }
    s
}

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn from_wide_nul(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// Hidden top-level Win32 message window listening for `WM_DEVICECHANGE` volume arrival/removal
/// (`GUID_DEVINTERFACE_VOLUME` via `RegisterDeviceNotificationW` + broadcast `WM_DEVICECHANGE`)
/// and posting [`WAKE_VOLUME_EVENT`] to the index IOCP port (F1.6 M1).
///
/// Uses a hidden top-level window (NOT `HWND_MESSAGE`, which never receives broadcast
/// `WM_DEVICECHANGE`). `Drop` posts `WM_CLOSE` to the watcher HWND so the watcher thread runs
/// `UnregisterDeviceNotification`, `DestroyWindow`, and `PostQuitMessage(0)` and joins cleanly
/// inside `SHUTDOWN_BOUND`.
pub struct VolumeWatcher {
    hwnd: isize,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl VolumeWatcher {
    pub fn start(port: CompletionPort) -> Option<Self> {
        use std::sync::mpsc;
        let (tx, rx) = mpsc::channel::<isize>();
        let thread = std::thread::Builder::new()
            .name("flashrail-volume-watch".to_string())
            .spawn(move || volume_watch_loop(port, tx))
            .ok()?;
        let hwnd = rx.recv().unwrap_or(0);
        if hwnd == 0 {
            let _ = thread.join();
            return None;
        }
        Some(Self {
            hwnd,
            thread: Some(thread),
        })
    }
}

impl Drop for VolumeWatcher {
    fn drop(&mut self) {
        use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};
        if self.hwnd != 0 {
            let hwnd = HWND(self.hwnd as *mut std::ffi::c_void);
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

struct WatcherCtx {
    port: CompletionPort,
    dev_notify: windows::Win32::UI::WindowsAndMessaging::HDEVNOTIFY,
}

fn volume_watch_loop(port: CompletionPort, ready: std::sync::mpsc::Sender<isize>) {
    use std::ffi::c_void;
    use windows::core::GUID;
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
        GetWindowLongPtrW, PostQuitMessage, RegisterClassW, RegisterDeviceNotificationW,
        SetWindowLongPtrW, TranslateMessage, UnregisterDeviceNotification,
        DEVICE_NOTIFY_WINDOW_HANDLE, GWLP_USERDATA, HDEVNOTIFY, MSG, WINDOW_EX_STYLE, WM_CLOSE,
        WM_DESTROY, WM_DEVICECHANGE, WNDCLASSW, WS_OVERLAPPED,
    };

    const DBT_DEVICEARRIVAL: usize = 0x8000;
    const DBT_DEVICEREMOVECOMPLETE: usize = 0x8004;
    const DBT_DEVTYP_DEVICEINTERFACE: u32 = 5;
    const GUID_DEVINTERFACE_VOLUME: GUID =
        GUID::from_u128(0x53f5_630d_b6bf_11d0_94f2_00a0_c91e_fb8b);

    #[repr(C)]
    struct DevBroadcastDeviceInterfaceW {
        size: u32,
        devicetype: u32,
        reserved: u32,
        classguid: GUID,
        name: [u16; 1],
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_DEVICECHANGE => {
                if wparam.0 == DBT_DEVICEARRIVAL || wparam.0 == DBT_DEVICEREMOVECOMPLETE {
                    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const WatcherCtx;
                    if !ptr.is_null() {
                        let ctx = &*ptr;
                        let _ = ctx.port.post(WAKE_VOLUME_EVENT, wparam.0 as u32, 0);
                    }
                }
                LRESULT(1)
            }
            WM_CLOSE => {
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WatcherCtx;
                if !ptr.is_null() {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    let ctx = Box::from_raw(ptr);
                    if !ctx.dev_notify.is_invalid() {
                        let _ = UnregisterDeviceNotification(ctx.dev_notify);
                    }
                }
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    let hmodule = match unsafe { GetModuleHandleW(None) } {
        Ok(m) => m,
        Err(_) => {
            let _ = ready.send(0);
            return;
        }
    };
    let hinstance = HINSTANCE(hmodule.0);
    let class_name: Vec<u16> = "FlashRailVolumeWatch\0".encode_utf16().collect();
    let wc = WNDCLASSW {
        lpfnWndProc: Some(wnd_proc),
        hInstance: hinstance,
        lpszClassName: PCWSTR(class_name.as_ptr()),
        ..Default::default()
    };
    unsafe {
        let _ = RegisterClassW(&wc);
    }
    let hwnd = match unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(class_name.as_ptr()),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinstance),
            None,
        )
    } {
        Ok(h) if !h.0.is_null() => h,
        _ => {
            let _ = ready.send(0);
            return;
        }
    };

    let filter = DevBroadcastDeviceInterfaceW {
        size: std::mem::size_of::<DevBroadcastDeviceInterfaceW>() as u32,
        devicetype: DBT_DEVTYP_DEVICEINTERFACE,
        reserved: 0,
        classguid: GUID_DEVINTERFACE_VOLUME,
        name: [0],
    };
    let dev_notify = unsafe {
        RegisterDeviceNotificationW(
            HANDLE(hwnd.0),
            (&filter as *const DevBroadcastDeviceInterfaceW) as *const c_void,
            DEVICE_NOTIFY_WINDOW_HANDLE,
        )
        .unwrap_or(HDEVNOTIFY(std::ptr::null_mut()))
    };
    let ctx = Box::new(WatcherCtx { port, dev_notify });
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(ctx) as isize);
    }
    let _ = ready.send(hwnd.0 as isize);

    let mut msg = MSG::default();
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// Real Win32 implementation of [`VolumeOs`].
#[derive(Clone, Copy, Debug, Default)]
pub struct RealVolumeOs;

impl RealVolumeOs {
    fn volume_guid_for_path(path: &str) -> Option<String> {
        let wide = to_wide_null(path);
        let mut mount_buf = vec![0u16; 1024];
        // SAFETY: valid input/output UTF-16 buffers.
        let ok = unsafe { GetVolumePathNameW(PCWSTR(wide.as_ptr()), &mut mount_buf) }.is_ok();
        if !ok {
            return None;
        }
        let mut guid_buf = vec![0u16; 128];
        // SAFETY: `mount_buf` is NUL-terminated from `GetVolumePathNameW`.
        let ok2 =
            unsafe { GetVolumeNameForVolumeMountPointW(PCWSTR(mount_buf.as_ptr()), &mut guid_buf) }
                .is_ok();
        if !ok2 {
            return None;
        }
        Some(from_wide_nul(&guid_buf))
    }

    /// Runs an overlapped `DeviceIoControl` with `deadline`, cancelling via `CancelIoEx` on
    /// timeout so the counted handle can close cleanly (platform m3).
    fn ioctl_overlapped(
        handle: &CountedHandle,
        code: u32,
        input: Option<&[u8]>,
        output: &mut [u8],
        deadline: Duration,
    ) -> Result<usize, u32> {
        let event = unsafe { CreateEventW(None, true, false, None) }
            .map_err(|_| unsafe { GetLastError().0 })?;
        let mut ov = Box::new(OVERLAPPED {
            hEvent: event,
            ..Default::default()
        });
        let in_buf = input.map(|s| s.to_vec());
        let mut out_buf = vec![0u8; output.len()];
        let mut returned = 0u32;
        let in_ptr = in_buf.as_ref().map(|s| s.as_ptr() as *const core::ffi::c_void);
        let in_len = in_buf.as_ref().map_or(0, |s| s.len() as u32);
        let res = unsafe {
            DeviceIoControl(
                handle.raw(),
                code,
                in_ptr,
                in_len,
                Some(out_buf.as_mut_ptr() as *mut core::ffi::c_void),
                out_buf.len() as u32,
                Some(&mut returned),
                Some(&mut *ov),
            )
        };
        let mut kernel_still_owns = false;
        let outcome = match res {
            Ok(()) => {
                let n = (returned as usize).min(output.len());
                output[..n].copy_from_slice(&out_buf[..n]);
                Ok(n)
            }
            Err(_) => {
                let err = unsafe { GetLastError().0 };
                if err == ERROR_IO_PENDING.0 {
                    let wait_ms = u32::try_from(deadline.as_millis()).unwrap_or(u32::MAX - 1);
                    let waited = unsafe { WaitForSingleObject(event, wait_ms) };
                    if waited == WAIT_OBJECT_0 {
                        let mut transferred = 0u32;
                        let got = unsafe {
                            GetOverlappedResult(handle.raw(), &*ov, &mut transferred, false)
                        };
                        match got {
                            Ok(()) => {
                                let n = (transferred as usize).min(output.len());
                                output[..n].copy_from_slice(&out_buf[..n]);
                                Ok(n)
                            }
                            Err(_) => {
                                let code = unsafe { GetLastError().0 };
                                if code == ERROR_MORE_DATA.0 {
                                    output.copy_from_slice(&out_buf);
                                }
                                Err(code)
                            }
                        }
                    } else {
                        unsafe {
                            let _ = CancelIoEx(handle.raw(), Some(&*ov));
                        }
                        let waited2 = unsafe { WaitForSingleObject(event, 500) };
                        if waited2 != WAIT_OBJECT_0 {
                            kernel_still_owns = true;
                        }
                        Err(windows::Win32::Foundation::WAIT_TIMEOUT.0)
                    }
                } else {
                    if err == ERROR_MORE_DATA.0 {
                        output.copy_from_slice(&out_buf);
                    }
                    Err(err)
                }
            }
        };
        if kernel_still_owns {
            std::mem::forget((ov, in_buf, out_buf));
        } else {
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(event);
            }
        }
        outcome
    }

    fn query_disk_bus(
        disk_number: u32,
        pool: &Arc<VolumeHandles>,
        deadline: Duration,
    ) -> Result<DiskExtentBus, u32> {
        let path = format!(r"\\.\PhysicalDrive{disk_number}");
        let wide = to_wide_null(&path);
        // SAFETY: access 0 + share all + overlapped, unelevated.
        let raw = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                None,
            )
        }
        .map_err(|_| unsafe { GetLastError().0 })?;
        let handle = pool.register(raw)?;

        let query = STORAGE_PROPERTY_QUERY {
            PropertyId: windows::Win32::System::Ioctl::StorageDeviceProperty,
            QueryType: windows::Win32::System::Ioctl::PropertyStandardQuery,
            AdditionalParameters: [0],
        };
        // SAFETY: `STORAGE_PROPERTY_QUERY` is POD.
        let query_bytes = unsafe {
            std::slice::from_raw_parts(
                (&query as *const STORAGE_PROPERTY_QUERY) as *const u8,
                std::mem::size_of::<STORAGE_PROPERTY_QUERY>(),
            )
        };
        let mut buf = vec![0u8; 1024];
        let got = Self::ioctl_overlapped(
            &handle,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some(query_bytes),
            &mut buf,
            deadline,
        )?;
        if got < std::mem::size_of::<STORAGE_DEVICE_DESCRIPTOR>() {
            return Err(ERROR_INSUFFICIENT_BUFFER.0);
        }
        // SAFETY: `buf` is at least `size_of::<STORAGE_DEVICE_DESCRIPTOR>()`; read unaligned.
        let desc =
            unsafe { std::ptr::read_unaligned(buf.as_ptr() as *const STORAGE_DEVICE_DESCRIPTOR) };
        let bus_i32 = desc.BusType.0;
        Ok(DiskExtentBus {
            disk_number,
            bus_type: bus_i32.max(0) as u32,
            removable_media: desc.RemovableMedia,
            pool_disks: Vec::new(),
        })
    }
}

impl VolumeOs for RealVolumeOs {
    fn enumerate(&self) -> Vec<OsVolume> {
        let mut out = Vec::new();
        let mut name_buf = vec![0u16; 1024];
        // SAFETY: valid writable UTF-16 buffer.
        let find = match unsafe { FindFirstVolumeW(&mut name_buf) } {
            Ok(h) if h != INVALID_HANDLE_VALUE => h,
            _ => return out,
        };
        loop {
            let guid = from_wide_nul(&name_buf);
            let guid_wide = to_wide_null(&guid);
            // Drive type
            let drive_type = unsafe { GetDriveTypeW(PCWSTR(guid_wide.as_ptr())) };

            // Mount paths (growth loop on ERROR_MORE_DATA)
            let mut pbuf = vec![0u16; 512];
            let mut mounts = Vec::new();
            loop {
                let mut ret_len = 0u32;
                let ok = unsafe {
                    GetVolumePathNamesForVolumeNameW(
                        PCWSTR(guid_wide.as_ptr()),
                        Some(&mut pbuf),
                        &mut ret_len,
                    )
                };
                match ok {
                    Ok(()) => {
                        let used = (ret_len as usize).min(pbuf.len());
                        let mut start = 0;
                        while start < used {
                            let Some(rel_end) = pbuf[start..used].iter().position(|&c| c == 0)
                            else {
                                break;
                            };
                            if rel_end == 0 {
                                break;
                            }
                            mounts.push(String::from_utf16_lossy(&pbuf[start..start + rel_end]));
                            start += rel_end + 1;
                        }
                        break;
                    }
                    Err(_) => {
                        let err = unsafe { GetLastError().0 };
                        if err == ERROR_MORE_DATA.0 && (ret_len as usize) > pbuf.len() {
                            pbuf.resize(ret_len as usize + 16, 0);
                            continue;
                        }
                        break;
                    }
                }
            }

            // Volume serial and filesystem name
            let mut fs_buf = vec![0u16; 64];
            let mut serial = 0u32;
            let vi_ok = unsafe {
                GetVolumeInformationW(
                    PCWSTR(guid_wide.as_ptr()),
                    None,
                    Some(&mut serial),
                    None,
                    None,
                    Some(&mut fs_buf),
                )
            }
            .is_ok();
            let fs = if vi_ok {
                from_wide_nul(&fs_buf)
            } else {
                String::new()
            };

            out.push(OsVolume {
                guid,
                mounts,
                serial,
                fs,
                drive_type,
            });

            name_buf.fill(0);
            if unsafe { FindNextVolumeW(find, &mut name_buf) }.is_err() {
                break;
            }
        }
        unsafe {
            let _ = FindVolumeClose(find);
        }
        out
    }

    fn system_volume_guid(&self) -> Option<String> {
        let root = std::env::var("SystemRoot").ok()?;
        Self::volume_guid_for_path(&root)
    }

    fn home_volume_guid(&self) -> Option<String> {
        let home = std::env::var("USERPROFILE").ok()?;
        Self::volume_guid_for_path(&home)
    }

    fn local_time_bias_secs(&self) -> i32 {
        let mut tzi = TIME_ZONE_INFORMATION::default();
        // SAFETY: valid writable `TIME_ZONE_INFORMATION`.
        let id = unsafe { GetTimeZoneInformation(&mut tzi) };
        let extra = match id {
            1 => tzi.StandardBias,
            2 => tzi.DaylightBias,
            _ => 0,
        };
        (tzi.Bias + extra) * 60
    }

    fn is_mount_hidden(&self, mount: &str) -> bool {
        let wide = to_wide_null(mount);
        let attrs = unsafe { GetFileAttributesW(PCWSTR(wide.as_ptr())) };
        attrs != INVALID_FILE_ATTRIBUTES && (attrs & FILE_ATTRIBUTE_HIDDEN.0) != 0
    }

    fn probe_volume(
        &self,
        guid: &str,
        pool: &Arc<VolumeHandles>,
        deadline: Duration,
    ) -> ProbeAnswer {
        let started = Instant::now();
        let no_slash = guid.trim_end_matches('\\');
        let wide = to_wide_null(no_slash);
        // SAFETY: access 0 + overlapped volume handle, counted in `pool` so drain cancels it.
        let raw = match unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                None,
            )
        } {
            Ok(h) => h,
            Err(_) => return ProbeAnswer::Refused(unsafe { GetLastError().0 }),
        };
        let handle = match pool.register(raw) {
            Ok(h) => h,
            Err(code) => return ProbeAnswer::Refused(code),
        };

        // Growth loop on `ERROR_MORE_DATA` (234) for multi-extent dynamic volumes (design 3.7).
        let mut buf = vec![0u8; std::mem::size_of::<VOLUME_DISK_EXTENTS>() + 8 * 24];
        let ext_len = loop {
            let rem = deadline.saturating_sub(started.elapsed());
            if rem.is_zero() {
                return ProbeAnswer::TimedOut;
            }
            match Self::ioctl_overlapped(
                &handle,
                IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
                None,
                &mut buf,
                rem,
            ) {
                Ok(n) => break n,
                Err(code) if code == ERROR_MORE_DATA.0 => {
                    if buf.len() >= 4 {
                        let count =
                            u32::from_le_bytes(buf[0..4].try_into().unwrap_or([0; 4])) as usize;
                        let needed = 8 + count.saturating_mul(24) + 32;
                        if needed > buf.len() && needed <= 1024 * 1024 {
                            buf.resize(needed, 0);
                            continue;
                        }
                    }
                    return ProbeAnswer::Refused(code);
                }
                Err(code) if code == windows::Win32::Foundation::WAIT_TIMEOUT.0 => {
                    return ProbeAnswer::TimedOut;
                }
                Err(code) => return ProbeAnswer::Refused(code),
            }
        };
        // Release volume handle before opening physical disk handles.
        handle.close();

        if ext_len < 4 {
            return ProbeAnswer::Refused(ERROR_INSUFFICIENT_BUFFER.0);
        }
        let count = u32::from_le_bytes(buf[0..4].try_into().unwrap_or([0; 4])) as usize;
        let mut disk_nums = Vec::with_capacity(count);
        for i in 0..count {
            let off = 8 + i * 24;
            if off + 4 > ext_len {
                break;
            }
            disk_nums.push(u32::from_le_bytes(
                buf[off..off + 4].try_into().unwrap_or([0; 4]),
            ));
        }
        if disk_nums.is_empty() {
            return ProbeAnswer::Refused(1);
        }
        let mut extents = Vec::with_capacity(disk_nums.len());
        for disk in disk_nums {
            let rem = deadline.saturating_sub(started.elapsed());
            if rem.is_zero() {
                return ProbeAnswer::TimedOut;
            }
            match Self::query_disk_bus(disk, pool, rem) {
                Ok(info) => extents.push(info),
                Err(code) if code == windows::Win32::Foundation::WAIT_TIMEOUT.0 => {
                    return ProbeAnswer::TimedOut;
                }
                Err(code) => return ProbeAnswer::Refused(code),
            }
        }
        ProbeAnswer::Extents(extents)
    }

    fn open_roots(
        &self,
        guid: &str,
        is_ntfs: bool,
        pool: &Arc<VolumeHandles>,
    ) -> Result<KeptRoots, u32> {
        let with_slash = if guid.ends_with('\\') {
            guid.to_string()
        } else {
            format!(r"{guid}\")
        };
        let wide = to_wide_null(&with_slash);
        let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
        let sync_raw = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                FILE_READ_ATTRIBUTES.0,
                share,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                None,
            )
        }
        .map_err(|_| unsafe { GetLastError().0 })?;
        let sync_root = pool.register(sync_raw)?;

        let root_key = if is_ntfs {
            read_file_id_128(sync_root.raw()).unwrap_or(5)
        } else {
            1
        };

        let overlapped_root = if is_ntfs {
            let ov_raw = unsafe {
                CreateFileW(
                    PCWSTR(wide.as_ptr()),
                    FILE_READ_ATTRIBUTES.0,
                    share,
                    None,
                    OPEN_EXISTING,
                    FILE_FLAGS_AND_ATTRIBUTES(
                        FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OVERLAPPED.0,
                    ),
                    None,
                )
            }
            .map_err(|_| unsafe { GetLastError().0 })?;
            Some(pool.register(ov_raw)?)
        } else {
            None
        };

        Ok(KeptRoots {
            sync_root,
            overlapped_root,
            root_key,
        })
    }

    fn check_root_alive(&self, handle: &CountedHandle, expected_serial: u32) -> bool {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: `handle` is held alive by the caller's `OpGuard`.
        let ok = unsafe { GetFileInformationByHandle(handle.raw(), &mut info) }.is_ok();
        ok && (expected_serial == 0 || info.dwVolumeSerialNumber == expected_serial)
    }

    fn probe_network_root(&self, unc: &str) -> bool {
        let wide = to_wide_null(unc);
        let attrs = unsafe { GetFileAttributesW(PCWSTR(wide.as_ptr())) };
        attrs != INVALID_FILE_ATTRIBUTES
    }
}

/// Reads a handle's 128-bit `FILE_ID_INFO` file identifier as a `u128` (`FolderKey`).
pub(crate) fn read_file_id_128(handle: HANDLE) -> Option<FolderKey> {
    let mut id_info = FILE_ID_INFO::default();
    // SAFETY: `id_info` is valid writable memory of exact size `size_of::<FILE_ID_INFO>()`.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            handle,
            windows::Win32::Storage::FileSystem::FileIdInfo,
            (&mut id_info as *mut FILE_ID_INFO) as *mut core::ffi::c_void,
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        )
    }
    .is_ok();
    if !ok {
        return None;
    }
    Some(u128::from_le_bytes(id_info.FileId.Identifier))
}
