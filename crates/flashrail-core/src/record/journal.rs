//! Persistent crash-safe recording journal and OS file-identity/filesystem abstraction (`CloseFs`).
//!
//! Every transition in [`crate::record::close`] journals first via atomic temp-write + flush +
//! rename so power loss or crash resumes cleanly from durable state on startup. File locks/serials
//! live inside [`JournalFiles`] on `Core::recording` (zero Rule 2 module statics).

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::record::contract::{
    ExitFlag, FileIdentity, FileIdentityCheck, RunToken, StagedState, StagedTarget, WallTime,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum JournalPhase {
    Recording,
    Remuxing,
    Placing,
    Keeping,
    Parked,
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EndKind {
    Finished,
    Gif,
    RawMkv,
    FreeSpace,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedPiece {
    pub path: Option<PathBuf>,
    pub kind: EndKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FinishFormat {
    Mp4,
    Mkv,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GifHand {
    pub fps: u32,
    pub width: u32,
    pub work_dir: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRef {
    pub path: PathBuf,
    pub id: Option<FileIdentity>,
    pub len: u64,
    pub tokened: bool,
}

impl FileRef {
    pub fn tokened(path: PathBuf) -> Self {
        Self {
            path,
            id: None,
            len: 0,
            tokened: true,
        }
    }

    pub fn plain(path: PathBuf) -> Self {
        Self {
            path,
            id: None,
            len: 0,
            tokened: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PieceStem {
    pub piece: usize,
    pub stem: PathBuf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Parked {
    NotConfirmed,
    ChangedBeforeCheck,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum KeepStep {
    Move { from: PathBuf, to: PathBuf },
    Copy { from: PathBuf, to: PathBuf },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Keeping {
    pub steps: Vec<KeepStep>,
    pub next: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Answer {
    Saved {
        pieces: Vec<SavedPiece>,
        left: Vec<PathBuf>,
    },
    TooShort,
    NoFrames,
    Discarded,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EntryPlace {
    InPlace,
    Staged {
        target: Box<StagedTarget>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    pub run: RunToken,
    pub format: FinishFormat,
    pub fps: u32,
    pub go_us: Option<u64>,
    pub kbps: u32,
    pub base: PathBuf,
    pub place: EntryPlace,
    pub phase: JournalPhase,
    pub cur: usize,
    pub pieces: Vec<Vec<FileRef>>,
    pub placeholder: Option<PathBuf>,
    pub part: Option<FileRef>,
    pub roles: Vec<FileRef>,
    pub final_path: Option<PathBuf>,
    pub final_id: Option<FileIdentity>,
    pub piece_stem: Option<PieceStem>,
    pub attempts: u32,
    pub scan: bool,
    pub interrupted: bool,
    pub redo: u32,
    pub gone: u32,
    pub placed: Vec<SavedPiece>,
    pub work_deleted: Vec<PathBuf>,
    pub undeleted: Vec<PathBuf>,
    pub parked: Option<Parked>,
    pub keeping: Option<Keeping>,
    pub staged: Option<StagedState>,
    pub any_video: bool,
    pub left: Vec<PathBuf>,
    pub answer: Option<Answer>,
    pub delivered: bool,
    pub rev: u64,
    pub starts: u32,
    pub gif: Option<GifHand>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalFile {
    pub entries: HashMap<String, Entry>,
}

pub fn with_ext(stem: &Path, dot_ext: &str) -> PathBuf {
    let mut s = stem.as_os_str().to_os_string();
    s.push(dot_ext);
    PathBuf::from(s)
}

pub fn stem_of(base: &Path, piece: usize, total: usize) -> PathBuf {
    if total <= 1 || piece == 0 {
        return base.to_path_buf();
    }
    let name = base
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("recording");
    let suffixed = format!("{name} ({})", piece + 1);
    match base.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir.join(suffixed),
        _ => PathBuf::from(suffixed),
    }
}

pub fn progress(done: usize, total: usize) -> String {
    if total <= 1 {
        String::from("Finishing recording")
    } else {
        format!("Finishing piece {} of {total}", done + 1)
    }
}

pub fn saved_notice(pieces: &[SavedPiece]) -> Option<String> {
    if pieces.len() == 1 && pieces[0].kind == EndKind::FreeSpace {
        let name = pieces[0]
            .path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())?;
        return Some(format!(
            "Kept as MKV, uncut, with lossless sound: {name}"
        ));
    }
    if pieces.len() > 1 {
        if let Some(raw) = pieces.get(1).filter(|p| p.kind == EndKind::RawMkv) {
            if let Some(name) = raw.path.as_ref().and_then(|p| p.file_name()) {
                return Some(format!(
                    "Saved in two pieces; the second was kept as MKV: {}",
                    name.to_string_lossy()
                ));
            }
        }
    }
    None
}

/// Abstract per-journal read/write operations (injectable for crash-model tests).
pub trait EntryLog {
    fn get(&self, id: &str) -> Option<Entry>;
    fn put(&mut self, id: &str, entry: Option<&Entry>) -> io::Result<()>;
    fn ids(&self) -> Vec<String>;
}

/// Persistent collection of journal files across run tokens.
pub trait JournalStore: EntryLog {
    fn flush(&mut self) -> io::Result<()>;
}

/// Per-core atomic file counter and file lock registry (zero Rule 2 module statics).
#[derive(Debug, Default)]
pub struct JournalFiles {
    serial: AtomicU64,
    locks: Mutex<HashMap<PathBuf, ()>>,
}

impl JournalFiles {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn write_atomic(&self, dest: &Path, bytes: &[u8]) -> io::Result<()> {
        crate::atomic_file::write_atomic_with(&self.serial, dest, bytes)
    }

    pub fn note_open(&self, path: &Path) {
        let mut g = self.locks.lock().unwrap_or_else(|p| p.into_inner());
        g.insert(path.to_path_buf(), ());
    }
}

/// Concrete on-disk JSON journal backed by atomic staging + retries.
pub struct RealJournal {
    path: PathBuf,
    serial: AtomicU64,
    data: JournalFile,
}

impl RealJournal {
    pub fn at(path: PathBuf) -> io::Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let data = if path.is_file() {
            let text = std::fs::read_to_string(&path)?;
            if text.trim().is_empty() {
                JournalFile::default()
            } else {
                serde_json::from_str(&text)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?
            }
        } else {
            JournalFile::default()
        };
        Ok(Self {
            path,
            serial: AtomicU64::new(0),
            data,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn save(&self) -> io::Result<()> {
        if self.data.entries.is_empty() {
            match std::fs::remove_file(&self.path) {
                Ok(()) => return Ok(()),
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(e) => return Err(e),
            }
        }
        let bytes = serde_json::to_vec_pretty(&self.data).map_err(io::Error::other)?;
        crate::atomic_file::write_atomic_with(&self.serial, &self.path, &bytes)
    }
}

impl EntryLog for RealJournal {
    fn get(&self, id: &str) -> Option<Entry> {
        self.data.entries.get(id).cloned()
    }

    fn put(&mut self, id: &str, entry: Option<&Entry>) -> io::Result<()> {
        match entry {
            Some(e) => {
                self.data.entries.insert(id.to_owned(), e.clone());
            }
            None => {
                self.data.entries.remove(id);
            }
        }
        self.save()
    }

    fn ids(&self) -> Vec<String> {
        self.data.entries.keys().cloned().collect()
    }
}

impl JournalStore for RealJournal {
    fn flush(&mut self) -> io::Result<()> {
        self.save()
    }
}

pub fn journal_files_in(journal_dir: &Path) -> Vec<(RunToken, PathBuf)> {
    let Ok(read) = std::fs::read_dir(journal_dir) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for item in read.flatten() {
        let p = item.path();
        if p.extension().is_some_and(|e| e == "json") {
            if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                if let Ok(raw) = u64::from_str_radix(stem, 16) {
                    found.push((RunToken::from_raw(raw), p));
                }
            }
        }
    }
    found.sort_by_key(|(tok, _)| tok.raw());
    found
}

/// Abstract OS filesystem boundary used by `close` so recovery & rename logic stay 100% testable.
pub trait CloseFs {
    fn exists(&mut self, path: &Path) -> bool;
    fn len(&mut self, path: &Path) -> io::Result<u64>;
    fn identity(&mut self, path: &Path) -> io::Result<FileIdentity>;
    fn rename_no_replace(&mut self, from: &Path, to: &Path) -> crate::record::contract::MoveAnswer;
    fn delete_checked(&mut self, path: &Path, expected: &FileIdentity) -> io::Result<bool>;
    fn delete_plain(&mut self, path: &Path) -> io::Result<()>;
    fn create_placeholder(&mut self, path: &Path) -> io::Result<()>;
    fn now(&self) -> WallTime;
    fn stop_requested(&self) -> bool;
}

/// Real OS filesystem implementation backed by Win32 file identity and no-replace rename.
pub struct RealFs<'a> {
    exit: &'a ExitFlag,
}

impl<'a> RealFs<'a> {
    pub fn new(exit: &'a ExitFlag) -> Self {
        Self { exit }
    }
}

impl CloseFs for RealFs<'_> {
    fn exists(&mut self, path: &Path) -> bool {
        path.exists()
    }

    fn len(&mut self, path: &Path) -> io::Result<u64> {
        std::fs::metadata(path).map(|m| m.len())
    }

    fn identity(&mut self, path: &Path) -> io::Result<FileIdentity> {
        identity_of_path(path)
    }

    fn rename_no_replace(&mut self, from: &Path, to: &Path) -> crate::record::contract::MoveAnswer {
        if self.exit.is_set() {
            return crate::record::contract::MoveAnswer::Stopped;
        }
        rename_no_replace_path(from, to)
    }

    fn delete_checked(&mut self, path: &Path, expected: &FileIdentity) -> io::Result<bool> {
        delete_by_checked_id(path, expected)
    }

    fn delete_plain(&mut self, path: &Path) -> io::Result<()> {
        match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }

    fn create_placeholder(&mut self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map(drop)
    }

    fn now(&self) -> WallTime {
        WallTime::now()
    }

    fn stop_requested(&self) -> bool {
        self.exit.is_set()
    }
}

/// Reads stable volume serial + 128-bit file ID + size + timestamps via Win32 handle queries.
pub fn identity_of_path(path: &Path) -> io::Result<FileIdentity> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        use windows::Win32::Storage::FileSystem::FILE_READ_ATTRIBUTES;
        let file = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES.0)
            .share_mode(7)
            .open(path)?;
        identity_of_handle(&file)
    }
    #[cfg(not(windows))]
    {
        let meta = std::fs::metadata(path)?;
        Ok(FileIdentity {
            volume_serial: 0,
            file_id: 0,
            len: meta.len(),
            birth_ns: None,
            modified_ns: None,
        })
    }
}

#[cfg(windows)]
pub fn identity_of_handle(file: &File) -> io::Result<FileIdentity> {
    use std::os::windows::io::AsRawHandle as _;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        FileBasicInfo, FileIdInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
        BY_HANDLE_FILE_INFORMATION, FILE_BASIC_INFO, FILE_ID_INFO,
    };

    let h = HANDLE(file.as_raw_handle());
    let mut basic = FILE_BASIC_INFO::default();
    let _ = unsafe {
        GetFileInformationByHandleEx(
            h,
            FileBasicInfo,
            std::ptr::addr_of_mut!(basic).cast(),
            std::mem::size_of::<FILE_BASIC_INFO>() as u32,
        )
    };
    let birth_ns = (basic.CreationTime > 0).then_some((basic.CreationTime as u64) * 100);
    let modified_ns = (basic.LastWriteTime > 0).then_some((basic.LastWriteTime as u64) * 100);

    let mut id_info = FILE_ID_INFO::default();
    if unsafe {
        GetFileInformationByHandleEx(
            h,
            FileIdInfo,
            std::ptr::addr_of_mut!(id_info).cast(),
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        )
    }
    .is_ok()
    {
        let meta = file.metadata()?;
        return Ok(FileIdentity {
            volume_serial: id_info.VolumeSerialNumber,
            file_id: u128::from_le_bytes(id_info.FileId.Identifier),
            len: meta.len(),
            birth_ns,
            modified_ns,
        });
    }

    let mut legacy = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(h, &mut legacy) }.map_err(io::Error::from)?;
    let fid = (u128::from(legacy.nFileIndexHigh) << 32) | u128::from(legacy.nFileIndexLow);
    let len = (u64::from(legacy.nFileSizeHigh) << 32) | u64::from(legacy.nFileSizeLow);
    Ok(FileIdentity {
        volume_serial: u64::from(legacy.dwVolumeSerialNumber),
        file_id: fid,
        len,
        birth_ns,
        modified_ns,
    })
}

/// Deletes `path` only while holding an open handle whose `FileIdentity` matches `expected`.
pub fn delete_by_checked_id(path: &Path, expected: &FileIdentity) -> io::Result<bool> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        use std::os::windows::io::AsRawHandle as _;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::Storage::FileSystem::{
            FileDispositionInfo, SetFileInformationByHandle, DELETE, FILE_DISPOSITION_INFO,
            FILE_READ_ATTRIBUTES,
        };
        let file = match OpenOptions::new()
            .access_mode(DELETE.0 | FILE_READ_ATTRIBUTES.0)
            .share_mode(7)
            .open(path)
        {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(true),
            Err(e) => return Err(e),
        };
        let actual = identity_of_handle(&file)?;
        if !actual.same_file(expected) {
            return Ok(false);
        }
        let info = FILE_DISPOSITION_INFO {
            DeleteFile: true,
        };
        unsafe {
            SetFileInformationByHandle(
                HANDLE(file.as_raw_handle()),
                FileDispositionInfo,
                std::ptr::addr_of!(info).cast(),
                std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        }
        .map_err(io::Error::from)?;
        Ok(true)
    }
    #[cfg(not(windows))]
    {
        let actual = identity_of_path(path)?;
        if !actual.same_file(expected) {
            return Ok(false);
        }
        std::fs::remove_file(path)?;
        Ok(true)
    }
}

/// Renames `from` to `to` without replacing any existing file at `to`.
pub fn rename_no_replace_path(from: &Path, to: &Path) -> crate::record::contract::MoveAnswer {
    use crate::record::contract::{DeniedWhy, MoveAnswer};
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt as _;
        use windows::core::PCWSTR;
        use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_WRITE_THROUGH};
        let from_w: Vec<u16> = from.as_os_str().encode_wide().chain([0]).collect();
        let to_w: Vec<u16> = to.as_os_str().encode_wide().chain([0]).collect();
        match unsafe {
            MoveFileExW(
                PCWSTR(from_w.as_ptr()),
                PCWSTR(to_w.as_ptr()),
                MOVEFILE_WRITE_THROUGH,
            )
        } {
            Ok(()) => MoveAnswer::Moved,
            Err(e) => {
                let code = e.code().0 as u32 & 0xFFFF;
                match code {
                    80 | 183 => MoveAnswer::Taken,
                    32 | 33 => MoveAnswer::Busy,
                    1 | 17 | 50 | 87 => MoveAnswer::Unsupported,
                    5 | 19 => MoveAnswer::Denied {
                        why: DeniedWhy::Folder,
                    },
                    21 | 64 | 1167 => MoveAnswer::TargetFolderGone,
                    2 | 3 => {
                        if !to.parent().is_some_and(Path::exists) {
                            MoveAnswer::TargetFolderGone
                        } else {
                            MoveAnswer::SourceGone
                        }
                    }
                    _ => MoveAnswer::Io { why: e.message() },
                }
            }
        }
    }
    #[cfg(not(windows))]
    {
        if to.exists() {
            return MoveAnswer::Taken;
        }
        match std::fs::rename(from, to) {
            Ok(()) => MoveAnswer::Moved,
            Err(e) => MoveAnswer::Io { why: e.to_string() },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn real_journal_round_trips_and_removes_when_empty() {
        let dir = std::env::temp_dir().join(format!("fr-journal-rt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let jpath = dir.join("00000000000000f1.json");
        let mut j = RealJournal::at(jpath.clone()).unwrap();
        let id = format!("{:032x}", 0x123u128);
        let entry = Entry {
            id: id.clone(),
            run: RunToken::from_raw(0xf1),
            format: FinishFormat::Mp4,
            fps: 60,
            go_us: None,
            kbps: 160,
            base: dir.join("clip"),
            place: crate::record::journal::EntryPlace::InPlace,
            phase: JournalPhase::Remuxing,
            cur: 0,
            pieces: Vec::new(),
            placeholder: None,
            part: None,
            roles: Vec::new(),
            final_path: None,
            final_id: None,
            piece_stem: None,
            attempts: 0,
            scan: false,
            interrupted: false,
            redo: 0,
            gone: 0,
            placed: Vec::new(),
            work_deleted: Vec::new(),
            undeleted: Vec::new(),
            parked: None,
            keeping: None,
            staged: None,
            any_video: false,
            left: Vec::new(),
            answer: None,
            delivered: false,
            rev: 0,
            starts: 0,
            gif: None,
        };
        j.put(&id, Some(&entry)).unwrap();
        assert!(jpath.is_file());
        let reread = RealJournal::at(jpath.clone()).unwrap();
        assert_eq!(reread.get(&id).unwrap().fps, 60);
        j.put(&id, None).unwrap();
        assert!(!jpath.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn checked_delete_refuses_swapped_file_by_identity() {
        let dir = std::env::temp_dir().join(format!("fr-checked-del-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.mkv");
        let b = dir.join("b.mkv");
        std::fs::write(&a, b"alpha").unwrap();
        std::fs::write(&b, b"beta_longer").unwrap();
        let id_a = identity_of_path(&a).unwrap();
        let id_b = identity_of_path(&b).unwrap();
        assert!(!delete_by_checked_id(&b, &id_a).unwrap());
        assert!(b.exists());
        assert!(delete_by_checked_id(&b, &id_b).unwrap());
        assert!(!b.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
