//! Deterministic close, cross-volume staged placement, cache-bypass read-back verification,
//! and held-copy journaling for finished recordings.

pub mod drive;
pub mod finish;
pub mod queue;
pub mod recover;
pub mod shapes;

use std::fs::{File, OpenOptions};
use std::io::{self, Read as _, Seek as _, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use sha2::{Digest as _, Sha256};

use crate::record::contract::{
    AdoptAnswer, DestKind, DestVolume, ExitFlag, FileIdentity, HeldRecord, HeldState, HeldWhy,
    MoveAnswer, Named, NetProtocol, PlaceCap, Placed, RunToken, StagedState, StagedTarget,
    StagedWhy, StateDir, StateSub, VolumeId, WallTime, WorkPlace, PLACE_SUFFIX,
};
use crate::record::journal::{delete_by_checked_id, identity_of_path, rename_no_replace_path};

const READ_CHUNK: usize = 1024 * 1024;
const DURABLE_FS: [&str; 5] = ["NTFS", "ReFS", "FAT", "FAT32", "exFAT"];
const FAT_MAX_FILE: u64 = 4 * 1024 * 1024 * 1024 - 1;

/// Step names matching the deterministic crash-model transitions in [`drive`] & [`shapes`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    CreatePlaceholder,
    DeletePlaceholder,
    ScanParts,
    Remux,
    GifConvert,
    MovePart,
    KeepMove,
    PlaceTarget,
    SetAsideOld,
    CheckTarget,
    RecordRenamed,
    RecordWorkDeleted,
    ClosePiece,
    DeleteChecked,
    RecordPlacing,
    RecordTryAgain,
    HoldWrite,
    SendAnswer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Work,
    Role,
    Place,
    Final,
}

/// Optional observer/fault-injection hook used by `drive` and `shapes`.
pub trait StepObserver {
    fn on_step(&mut self, _step: Step, _role: Option<Role>) {}
}

pub struct NoopObserver;
impl StepObserver for NoopObserver {}

/// What the destination folder supports right now.
pub fn probe_destination(work_dir: &Path, dest_dir: &Path) -> WorkPlace {
    let synced = matches!(
        crate::state_cloud::cloud_of(dest_dir),
        Some(crate::state_cloud::CloudSeen::Synced { .. } | crate::state_cloud::CloudSeen::Unreadable { .. })
    );
    let work_vol = volume_identity_for_path(work_dir);
    let dest_vol = volume_identity_for_path(dest_dir);
    let same_vol = !work_vol.0.is_empty() && work_vol == dest_vol;

    let (kind, durable, max_file) = probe_fs_properties(dest_dir);
    let cap = if durable {
        PlaceCap::Rename
    } else {
        PlaceCap::CreateCopy
    };

    let vol = DestVolume {
        kind,
        volume: dest_vol,
        durable,
        cap,
        max_file,
        synced,
        same_volume_as_work: same_vol,
    };

    let why = if matches!(kind, DestKind::Network { .. }) {
        Some(StagedWhy::Network)
    } else if synced {
        Some(StagedWhy::Cloud)
    } else if matches!(kind, DestKind::Virtual) {
        Some(StagedWhy::Virtual)
    } else if !same_vol {
        Some(StagedWhy::Unlisted)
    } else {
        None
    };

    match why {
        None => WorkPlace::InPlace,
        Some(why) => WorkPlace::Staged {
            dir: dest_dir.to_path_buf(),
            volume: vol,
            why,
        },
    }
}

fn volume_identity_for_path(path: &Path) -> VolumeId {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt as _;
        use windows::core::PCWSTR;
        use windows::Win32::Storage::FileSystem::{
            GetVolumeNameForVolumeMountPointW, GetVolumePathNameW,
        };

        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut root = [0u16; 260];
        if unsafe { GetVolumePathNameW(PCWSTR(wide.as_ptr()), &mut root) }.is_ok() {
            let mut guid = [0u16; 64];
            if unsafe { GetVolumeNameForVolumeMountPointW(PCWSTR(root.as_ptr()), &mut guid) }.is_ok()
            {
                let end = guid.iter().position(|&c| c == 0).unwrap_or(guid.len());
                return VolumeId(String::from_utf16_lossy(&guid[..end]));
            }
            let end = root.iter().position(|&c| c == 0).unwrap_or(root.len());
            return VolumeId(String::from_utf16_lossy(&root[..end]));
        }
    }
    VolumeId(path.to_string_lossy().into_owned())
}

fn probe_fs_properties(path: &Path) -> (DestKind, bool, Option<u64>) {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt as _;
        use windows::core::PCWSTR;
        use windows::Win32::Storage::FileSystem::{
            GetDriveTypeW, GetVolumeInformationW, GetVolumePathNameW,
        };
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut root = [0u16; 260];
        if unsafe { GetVolumePathNameW(PCWSTR(wide.as_ptr()), &mut root) }.is_err() {
            return (DestKind::Virtual, false, None);
        }
        let drive_type = unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) };
        let mut fs_buf = [0u16; 64];
        let ok = unsafe {
            GetVolumeInformationW(
                PCWSTR(root.as_ptr()),
                None,
                None,
                None,
                None,
                Some(&mut fs_buf),
            )
        }
        .is_ok();
        let fs_name = if ok {
            let end = fs_buf.iter().position(|&c| c == 0).unwrap_or(fs_buf.len());
            String::from_utf16_lossy(&fs_buf[..end])
        } else {
            String::new()
        };
        let max_file = if matches!(fs_name.as_str(), "FAT" | "FAT32") {
            Some(FAT_MAX_FILE)
        } else {
            None
        };
        let durable = DURABLE_FS.contains(&fs_name.as_str());
        let kind = match drive_type {
            4 => DestKind::Network {
                protocol: NetProtocol::Smb,
            },
            6 => DestKind::Memory,
            2 | 3 if durable => DestKind::Local,
            _ => DestKind::Virtual,
        };
        (kind, durable, max_file)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        (DestKind::Local, true, None)
    }
}

/// Destination placement log persisted on each entry while copying/renaming/verifying.
pub trait PlaceLog {
    fn staged_state(&self) -> StagedState;
    fn named(&mut self, named: &Named) -> io::Result<()>;
    fn target_id(&mut self, id: FileIdentity) -> io::Result<()>;
    fn renaming(
        &mut self,
        to: &Path,
        cap: PlaceCap,
        aside: Option<FileIdentity>,
        target: Option<FileIdentity>,
    ) -> io::Result<()>;
    fn old_kept(&mut self, old: &Path) -> io::Result<()>;
    fn placed(&mut self, placed: &Placed) -> io::Result<()>;
    fn read_back_failed(&mut self, count: u8) -> io::Result<()>;
    fn holding(&mut self, nonce: u64) -> io::Result<()>;
    fn verified(&mut self) -> io::Result<()>;
}

/// Answer returned after staging placement runs on a local finished file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlaceAnswer {
    Placed {
        placed: Placed,
        held: Option<u64>,
    },
    Taken,
    Busy,
    FolderMissing,
    SourceGone,
    TooLarge,
    NoRoom,
    Parked {
        why: crate::record::journal::Parked,
    },
    Stopped,
    Io {
        why: String,
    },
}

/// Cross-volume placer used by `Close`.
pub trait Placer {
    fn place(&mut self, src: &Path, target: &StagedTarget, log: &mut dyn PlaceLog) -> PlaceAnswer;
    fn list(&mut self, _target: &StagedTarget, _deleted: Vec<(PathBuf, FileIdentity)>) {}
}

pub struct NoPlacer;

impl Placer for NoPlacer {
    fn place(&mut self, _: &Path, _: &StagedTarget, _: &mut dyn PlaceLog) -> PlaceAnswer {
        PlaceAnswer::FolderMissing
    }
}

pub struct StagedPlacer<'a> {
    state: &'a StateDir,
    exit: &'a ExitFlag,
}

impl<'a> StagedPlacer<'a> {
    pub fn new(state: &'a StateDir, exit: &'a ExitFlag) -> Self {
        Self { state, exit }
    }
}

impl Placer for StagedPlacer<'_> {
    fn place(&mut self, src: &Path, target: &StagedTarget, log: &mut dyn PlaceLog) -> PlaceAnswer {
        place_staged_file(self.state, self.exit, src, target, log)
    }
}

pub fn place_staged_file(
    state: &StateDir,
    exit: &ExitFlag,
    src: &Path,
    target: &StagedTarget,
    log: &mut dyn PlaceLog,
) -> PlaceAnswer {
    if exit.is_set() {
        return PlaceAnswer::Stopped;
    }
    let Some(parent) = target.final_path.parent() else {
        return PlaceAnswer::FolderMissing;
    };
    if !parent.is_dir() {
        return PlaceAnswer::FolderMissing;
    }
    let Ok((len, sha256)) = hash_file(src, exit) else {
        return if exit.is_set() {
            PlaceAnswer::Stopped
        } else {
            PlaceAnswer::SourceGone
        };
    };
    if target.volume.max_file.is_some_and(|max| len > max) {
        return PlaceAnswer::TooLarge;
    }

    let mut cur_state = log.staged_state();
    let nonce = cur_state
        .named
        .as_ref()
        .map_or(WallTime::now().as_millis(), |n| n.nonce);
    let named = match cur_state.named.clone() {
        Some(n) if n.len == len && n.sha256 == sha256 => n,
        _ => {
            let name = format!(
                "{}.{}-{}-{nonce}{PLACE_SUFFIX}",
                target
                    .final_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("clip"),
                target.own,
                target.item
            );
            let n = Named {
                target: parent.join(name),
                len,
                sha256,
                nonce,
            };
            if log.named(&n).is_err() {
                return PlaceAnswer::Io {
                    why: String::from("could not log target name"),
                };
            }
            n
        }
    };

    if target.volume.cap == PlaceCap::CreateCopy {
        let dest = next_free_name(&target.final_path);
        if let Err(e) = copy_stream(src, &dest, exit) {
            return if exit.is_set() {
                PlaceAnswer::Stopped
            } else {
                PlaceAnswer::Io {
                    why: e.to_string(),
                }
            };
        }
        let fid = identity_of_path(&dest).ok();
        let placed = Placed {
            path: dest.clone(),
            id: fid,
            verified: false,
        };
        let _ = log.placed(&placed);
        return finish_verification(state, exit, src, target, &placed, len, sha256, log);
    }

    if let Err(e) = copy_stream(src, &named.target, exit) {
        return if exit.is_set() {
            PlaceAnswer::Stopped
        } else {
            PlaceAnswer::Io {
                why: e.to_string(),
            }
        };
    }
    let tid = identity_of_path(&named.target).ok();
    if let Some(id) = tid {
        let _ = log.target_id(id);
    }

    let dest = next_free_name(&target.final_path);
    let _ = log.renaming(&dest, target.volume.cap, None, tid);
    match rename_no_replace_path(&named.target, &dest) {
        MoveAnswer::Moved => {
            let fid = identity_of_path(&dest).ok();
            let placed = Placed {
                path: dest,
                id: fid,
                verified: false,
            };
            let _ = log.placed(&placed);
            cur_state = log.staged_state();
            let _ = &cur_state;
            finish_verification(state, exit, src, target, &placed, len, sha256, log)
        }
        MoveAnswer::Taken => {
            match judge_taken_file(exit, &dest, &named) {
                AdoptAnswer::Same { .. } => {
                    let _ = std::fs::remove_file(&named.target);
                    let placed = Placed {
                        path: dest.clone(),
                        id: identity_of_path(&dest).ok(),
                        verified: true,
                    };
                    let _ = log.placed(&placed);
                    let _ = log.verified();
                    PlaceAnswer::Placed { placed, held: None }
                }
                AdoptAnswer::Different => PlaceAnswer::Taken,
                AdoptAnswer::Busy => PlaceAnswer::Busy,
                AdoptAnswer::Stopped => PlaceAnswer::Stopped,
            }
        }
        MoveAnswer::Busy => PlaceAnswer::Busy,
        MoveAnswer::TargetFolderGone => PlaceAnswer::FolderMissing,
        MoveAnswer::SourceGone => PlaceAnswer::SourceGone,
        MoveAnswer::Stopped => PlaceAnswer::Stopped,
        MoveAnswer::Unsupported | MoveAnswer::Denied { .. } | MoveAnswer::Io { .. } => {
            if let Err(e) = copy_stream(src, &dest, exit) {
                let _ = std::fs::remove_file(&named.target);
                return if exit.is_set() {
                    PlaceAnswer::Stopped
                } else {
                    PlaceAnswer::Io {
                        why: e.to_string(),
                    }
                };
            }
            let _ = std::fs::remove_file(&named.target);
            let placed = Placed {
                path: dest.clone(),
                id: identity_of_path(&dest).ok(),
                verified: false,
            };
            let _ = log.placed(&placed);
            finish_verification(state, exit, src, target, &placed, len, sha256, log)
        }
    }
}

fn finish_verification(
    state: &StateDir,
    exit: &ExitFlag,
    src: &Path,
    target: &StagedTarget,
    placed: &Placed,
    len: u64,
    sha256: [u8; 32],
    log: &mut dyn PlaceLog,
) -> PlaceAnswer {
    if exit.is_set() {
        return PlaceAnswer::Stopped;
    }
    let needs_hold = matches!(
        target.why,
        StagedWhy::Network | StagedWhy::Virtual | StagedWhy::Unlisted
    );
    if !needs_hold {
        let _ = log.verified();
        return PlaceAnswer::Placed {
            placed: Placed {
                verified: true,
                ..placed.clone()
            },
            held: None,
        };
    }

    let (proven, equal) = read_back_verify(&placed.path, len, &sha256, exit);
    if exit.is_set() {
        return PlaceAnswer::Stopped;
    }
    if !equal {
        let fails = log.staged_state().read_back_failed.saturating_add(1);
        let _ = log.read_back_failed(fails);
        return PlaceAnswer::Parked {
            why: crate::record::journal::Parked::NotConfirmed,
        };
    }

    if proven && target.why != StagedWhy::Unlisted {
        let _ = log.verified();
        return PlaceAnswer::Placed {
            placed: Placed {
                verified: true,
                ..placed.clone()
            },
            held: None,
        };
    }

    let hold_nonce = target.item ^ WallTime::now().as_millis();
    if log.holding(hold_nonce).is_err() {
        return PlaceAnswer::Io {
            why: String::from("could not record hold state"),
        };
    }
    let why = if target.why == StagedWhy::Unlisted {
        HeldWhy::UnlistedVolume
    } else {
        HeldWhy::UnprovenReadBack
    };
    if let Err(why_err) = hold_copy(
        state,
        src,
        placed,
        hold_nonce,
        &target.own.to_string(),
        target.own,
        len,
        sha256,
        why,
    ) {
        return PlaceAnswer::Io { why: why_err };
    }
    let _ = log.verified();
    PlaceAnswer::Placed {
        placed: Placed {
            verified: true,
            ..placed.clone()
        },
        held: Some(hold_nonce),
    }
}

fn hold_copy(
    state: &StateDir,
    src: &Path,
    placed: &Placed,
    nonce: u64,
    rec_id: &str,
    run: RunToken,
    len: u64,
    sha256: [u8; 32],
    why: HeldWhy,
) -> Result<(), String> {
    let held_dir = state.path().join(StateSub::Held.folder());
    std::fs::create_dir_all(&held_dir).map_err(|e| e.to_string())?;
    let ext = placed
        .path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("mp4");
    let copy_path = held_dir.join(format!("{run}.{nonce:016x}.{ext}"));
    let rec_path = held_dir.join(format!("{run}.{nonce:016x}.json"));

    let _guard = state.held_lock().hold(|()| {
        if copy_path != src {
            std::fs::copy(src, &copy_path).map_err(|e| format!("hold copy failed: {e}"))?;
        }
        let rec = HeldRecord {
            nonce,
            rec_id: rec_id.to_owned(),
            run,
            placed_path: placed.path.clone(),
            final_id: placed.id,
            len,
            sha256,
            why,
            created: WallTime::now(),
            state: HeldState::Live,
        };
        let json = serde_json::to_vec_pretty(&rec).map_err(|e| e.to_string())?;
        let serial = std::sync::atomic::AtomicU64::new(0);
        crate::atomic_file::write_atomic_with(&serial, &rec_path, &json)
            .map_err(|e| format!("hold record write failed: {e}"))
    });
    _guard
}

pub fn next_free_name(path: &Path) -> PathBuf {
    if !path.exists() {
        return path.to_owned();
    }
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("clip");
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{e}"))
        .unwrap_or_default();
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    for n in 2..=9999u32 {
        let candidate = parent.join(format!("{stem} ({n}){ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    path.to_owned()
}

pub fn hash_file(path: &Path, exit: &ExitFlag) -> io::Result<(u64, [u8; 32])> {
    let mut f = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; READ_CHUNK];
    let mut total = 0u64;
    loop {
        if exit.is_set() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "stopped"));
        }
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    Ok((total, hasher.finalize().into()))
}

fn copy_stream(src: &Path, dest: &Path, exit: &ExitFlag) -> io::Result<()> {
    let mut in_f = File::open(src)?;
    let mut out_f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dest)?;
    let mut buf = vec![0u8; READ_CHUNK];
    loop {
        if exit.is_set() {
            drop(out_f);
            let _ = std::fs::remove_file(dest);
            return Err(io::Error::new(io::ErrorKind::Interrupted, "stopped"));
        }
        let n = in_f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        out_f.write_all(&buf[..n])?;
    }
    out_f.sync_all()
}

pub fn judge_taken_file(exit: &ExitFlag, taken: &Path, named: &Named) -> AdoptAnswer {
    if exit.is_set() {
        return AdoptAnswer::Stopped;
    }
    match hash_file(taken, exit) {
        Ok((len, sha256)) if len == named.len && sha256 == named.sha256 => {
            AdoptAnswer::Same { len, sha256 }
        }
        Ok(_) => AdoptAnswer::Different,
        Err(e) if e.kind() == io::ErrorKind::Interrupted => AdoptAnswer::Stopped,
        Err(_) => AdoptAnswer::Busy,
    }
}

/// Reads back `path` bypassing the OS page cache when supported (`FILE_FLAG_NO_BUFFERING`).
/// Returns `(proven_uncached, hashes_equal)`.
pub fn read_back_verify(path: &Path, len: u64, sha256: &[u8; 32], exit: &ExitFlag) -> (bool, bool) {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        use windows::Win32::Storage::FileSystem::{
            FILE_FLAG_NO_BUFFERING, FILE_FLAG_SEQUENTIAL_SCAN,
        };
        if let Ok(mut f) = OpenOptions::new()
            .read(true)
            .share_mode(7)
            .custom_flags(FILE_FLAG_NO_BUFFERING.0 | FILE_FLAG_SEQUENTIAL_SCAN.0)
            .open(path)
        {
            if let Ok(equal) = hash_uncached_aligned(&mut f, len, sha256, exit) {
                return (true, equal);
            }
        }
    }
    match hash_file(path, exit) {
        Ok((got_len, got_hash)) => (false, got_len == len && &got_hash == sha256),
        Err(_) => (false, false),
    }
}

#[cfg(windows)]
fn hash_uncached_aligned(
    file: &mut File,
    len: u64,
    sha256: &[u8; 32],
    exit: &ExitFlag,
) -> io::Result<bool> {
    let actual_len = file.seek(io::SeekFrom::End(0))?;
    file.seek(io::SeekFrom::Start(0))?;
    if actual_len != len {
        return Ok(false);
    }
    let align = 4096usize;
    let layout = std::alloc::Layout::from_size_align(READ_CHUNK, align)
        .map_err(|_| io::Error::other("bad alignment"))?;
    let ptr = unsafe { std::alloc::alloc(layout) };
    if ptr.is_null() {
        return Err(io::Error::new(io::ErrorKind::OutOfMemory, "oom"));
    }
    struct AlignedDrop(*mut u8, std::alloc::Layout);
    impl Drop for AlignedDrop {
        fn drop(&mut self) {
            unsafe { std::alloc::dealloc(self.0, self.1) };
        }
    }
    let _drop = AlignedDrop(ptr, layout);
    let buf = unsafe { std::slice::from_raw_parts_mut(ptr, READ_CHUNK) };

    let mut hasher = Sha256::new();
    let mut rem = len;
    while rem > 0 {
        if exit.is_set() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "stopped"));
        }
        let n = file.read(buf)?;
        if n == 0 {
            break;
        }
        let take = (n as u64).min(rem) as usize;
        hasher.update(&buf[..take]);
        rem -= take as u64;
    }
    let digest: [u8; 32] = hasher.finalize().into();
    Ok(rem == 0 && &digest == sha256)
}

#[allow(dead_code)]
fn _keep_checked_delete_used(p: &Path, id: &FileIdentity) -> io::Result<bool> {
    delete_by_checked_id(p, id)
}

#[allow(dead_code)]
fn _keep_dur(_: Duration) {}
