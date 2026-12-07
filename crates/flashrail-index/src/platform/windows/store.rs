//! Windows data-folder storage (design 6.1, 6.3, 12.2, F1-D67, M7, M8, M15, m3).
//!
//! Implements [`Storage`] directly over Win32 file handles and memory mappings:
//! - `create(file, delete_on_close)`: closes any open write handle we already hold on `file`
//!   before `CREATE_ALWAYS` (CHECK-DELTA-F12FIX-BUILD m3), creates intermediate directories, and
//!   sets `FILE_FLAG_DELETE_ON_CLOSE` for temporary scratch so a process kill removes it.
//! - `map(file, delete_sharing)`: returns `Err(StoreError::Empty)` on 0-length files (Windows
//!   `CreateFileMappingW` returns `ERROR_FILE_INVALID`), maps read-only with `MapViewOfFile`, and
//!   exposes zero-copy `&[u8]` slices via `mapped(id)`.
//! - `replace(from, to)`: handle rename via `SetFileInformationByHandle(FileRenameInfoEx)` with
//!   `REPLACE_IF_EXISTS | POSIX_SEMANTICS`, passing a holder of `to` that shares delete and
//!   returning `StoreError::Sharing` (32) when a holder does not share delete (M8).
//! - `delete(file)`: POSIX unlink via `FileDispositionInfoEx(DELETE | POSIX_SEMANTICS)` so
//!   mapped or delete-sharing held files lose their directory name immediately (M15), falling back
//!   to `DeleteFileW` / `RemoveDirectoryW`.
//! - `lock(owner)`: exclusive non-blocking `LockFileEx` on byte 0 of `LOCK` (`StoreError::Locked`
//!   on `ERROR_LOCK_VIOLATION` = 33, M7).

use std::collections::HashMap;
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ACCESS_DENIED, ERROR_DISK_FULL, ERROR_FILE_INVALID,
    ERROR_FILE_NOT_FOUND, ERROR_INVALID_PARAMETER, ERROR_LOCK_VIOLATION, ERROR_PATH_NOT_FOUND,
    ERROR_SHARING_VIOLATION, ERROR_USER_MAPPED_FILE, GENERIC_READ, GENERIC_WRITE, HANDLE,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, DeleteFileW, FileDispositionInfoEx, FileRenameInfo, FileRenameInfoEx,
    FileStandardInfo, FlushFileBuffers, GetDiskFreeSpaceExW, GetFileInformationByHandleEx,
    GetFileSizeEx, LockFileEx, MoveFileExW, ReadFile, RemoveDirectoryW, SetEndOfFile,
    SetFileInformationByHandle, SetFilePointerEx, WriteFile, CREATE_ALWAYS, DELETE,
    FILE_ATTRIBUTE_NORMAL, FILE_BEGIN, FILE_FLAGS_AND_ATTRIBUTES, FILE_FLAG_DELETE_ON_CLOSE,
    FILE_SHARE_DELETE, FILE_SHARE_MODE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_STANDARD_INFO,
    LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, MOVEFILE_REPLACE_EXISTING,
    MOVEFILE_WRITE_THROUGH, OPEN_ALWAYS, OPEN_EXISTING,
};
use windows::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS,
    PAGE_READONLY,
};
use windows::Win32::System::IO::OVERLAPPED;

use crate::platform::{MapId, Storage, StoreError};

const FILE_RENAME_FLAG_REPLACE_IF_EXISTS: u32 = 0x0000_0001;
const FILE_RENAME_FLAG_POSIX_SEMANTICS: u32 = 0x0000_0002;
const FILE_DISPOSITION_FLAG_DELETE: u32 = 0x0000_0001;
const FILE_DISPOSITION_FLAG_POSIX_SEMANTICS: u32 = 0x0000_0002;

struct OwnedHandle(HANDLE);

// SAFETY: kernel file handle owned exclusively by `WinStorage`.
unsafe impl Send for OwnedHandle {}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0 .0.is_null() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

struct MappedFile {
    /// Kept open while mapped so `delete_sharing == false` holds the file against deletes/renames.
    _file: OwnedHandle,
    _mapping: OwnedHandle,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    len: usize,
}

// SAFETY: read-only memory-mapped view whose backing mapping & handle live for the struct's life.
unsafe impl Send for MappedFile {}

impl Drop for MappedFile {
    fn drop(&mut self) {
        if !self.view.Value.is_null() {
            unsafe {
                let _ = UnmapViewOfFile(self.view);
            }
        }
    }
}

/// Real Windows [`Storage`] rooted at a data folder.
pub struct WinStorage {
    root: PathBuf,
    open: HashMap<String, OwnedHandle>,
    maps: HashMap<MapId, MappedFile>,
    next_map: MapId,
    lock_handle: Option<OwnedHandle>,
}

impl WinStorage {
    /// Opens or creates the data folder `root`.
    pub fn open(root: impl Into<PathBuf>) -> Result<Self, StoreError> {
        let root = root.into();
        std::fs::create_dir_all(&root).map_err(|_| StoreError::Refused)?;
        Ok(Self {
            root,
            open: HashMap::new(),
            maps: HashMap::new(),
            next_map: 1,
            lock_handle: None,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Number of currently open mapped views.
    pub fn maps_held(&self) -> usize {
        self.maps.len()
    }

    /// Returns the raw address and byte length of an open mapping (for registering with
    /// `WinMappingFaults`).
    pub fn mapping_range(&self, map: MapId) -> Option<(usize, usize)> {
        let m = self.maps.get(&map)?;
        Some((m.view.Value as usize, m.len))
    }

    fn key(file: &str) -> String {
        file.replace('\\', "/").trim_start_matches('/').to_string()
    }

    fn full_path(&self, file: &str) -> PathBuf {
        let mut p = self.root.clone();
        for seg in file.split(['/', '\\']).filter(|s| !s.is_empty()) {
            p.push(seg);
        }
        p
    }

    fn map_err(code: u32) -> StoreError {
        if code == ERROR_ACCESS_DENIED.0 {
            StoreError::Refused
        } else if code == ERROR_SHARING_VIOLATION.0 {
            StoreError::Sharing
        } else if code == ERROR_LOCK_VIOLATION.0 {
            StoreError::Locked
        } else if code == ERROR_DISK_FULL.0 {
            StoreError::Full
        } else if code == ERROR_FILE_NOT_FOUND.0 || code == ERROR_PATH_NOT_FOUND.0 {
            StoreError::Missing
        } else if code == ERROR_USER_MAPPED_FILE.0 {
            StoreError::Mapped
        } else if code == ERROR_FILE_INVALID.0 {
            StoreError::Empty
        } else {
            StoreError::Refused
        }
    }

    fn ensure_write_handle(&mut self, file: &str) -> Result<HANDLE, StoreError> {
        let k = Self::key(file);
        if let Some(h) = self.open.get(&k) {
            return Ok(h.0);
        }
        let path = self.full_path(file);
        let wide = to_wide_null(&path);
        let raw = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        }
        .map_err(|_| Self::map_err(unsafe { GetLastError().0 }))?;
        let owned = OwnedHandle(raw);
        let h = owned.0;
        self.open.insert(k, owned);
        Ok(h)
    }

    fn remove_empty_parents(&self, path: &Path) {
        let mut cur = path.parent();
        while let Some(dir) = cur {
            if dir == self.root || !dir.starts_with(&self.root) {
                break;
            }
            let wide = to_wide_null(dir);
            if unsafe { RemoveDirectoryW(PCWSTR(wide.as_ptr())) }.is_err() {
                break;
            }
            cur = dir.parent();
        }
    }
}

impl Storage for WinStorage {
    fn create(&mut self, file: &str, delete_on_close: bool) -> Result<(), StoreError> {
        let k = Self::key(file);
        // CHECK-DELTA-F12FIX-BUILD m3: close any handle we still hold on `file` before
        // `CREATE_ALWAYS` so a retry never meets its own open handle.
        self.open.remove(&k);

        let path = self.full_path(file);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let wide = to_wide_null(&path);
        let flags = if delete_on_close {
            FILE_FLAGS_AND_ATTRIBUTES(FILE_ATTRIBUTE_NORMAL.0 | FILE_FLAG_DELETE_ON_CLOSE.0)
        } else {
            FILE_ATTRIBUTE_NORMAL
        };
        let raw = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                CREATE_ALWAYS,
                flags,
                None,
            )
        }
        .map_err(|_| Self::map_err(unsafe { GetLastError().0 }))?;
        self.open.insert(k, OwnedHandle(raw));
        Ok(())
    }

    fn write(&mut self, file: &str, offset: u64, bytes: &[u8]) -> Result<(), StoreError> {
        let h = self.ensure_write_handle(file)?;
        let pos = i64::try_from(offset).map_err(|_| StoreError::Full)?;
        unsafe { SetFilePointerEx(h, pos, None, FILE_BEGIN) }
            .map_err(|_| Self::map_err(unsafe { GetLastError().0 }))?;
        let mut written_total = 0usize;
        while written_total < bytes.len() {
            let mut wrote = 0u32;
            let chunk = &bytes[written_total..];
            unsafe { WriteFile(h, Some(chunk), Some(&mut wrote), None) }
                .map_err(|_| Self::map_err(unsafe { GetLastError().0 }))?;
            if wrote == 0 {
                return Err(StoreError::Full);
            }
            written_total += wrote as usize;
        }
        Ok(())
    }

    fn set_len(&mut self, file: &str, len: u64) -> Result<(), StoreError> {
        let h = self.ensure_write_handle(file)?;
        let pos = i64::try_from(len).map_err(|_| StoreError::Full)?;
        unsafe { SetFilePointerEx(h, pos, None, FILE_BEGIN) }
            .map_err(|_| Self::map_err(unsafe { GetLastError().0 }))?;
        unsafe { SetEndOfFile(h) }.map_err(|_| Self::map_err(unsafe { GetLastError().0 }))?;
        Ok(())
    }

    fn flush(&mut self, file: &str) -> Result<(), StoreError> {
        let h = self.ensure_write_handle(file)?;
        unsafe { FlushFileBuffers(h) }.map_err(|_| Self::map_err(unsafe { GetLastError().0 }))
    }

    fn close(&mut self, file: &str) -> Result<(), StoreError> {
        let k = Self::key(file);
        self.open.remove(&k);
        Ok(())
    }

    fn map(&mut self, file: &str, delete_sharing: bool) -> Result<MapId, StoreError> {
        let path = self.full_path(file);
        let wide = to_wide_null(&path);
        let share = if delete_sharing {
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE
        } else {
            FILE_SHARE_MODE(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
        };
        let raw_file = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                GENERIC_READ.0,
                share,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        }
        .map_err(|_| Self::map_err(unsafe { GetLastError().0 }))?;
        let file_owned = OwnedHandle(raw_file);

        let mut size_i64 = 0i64;
        unsafe { GetFileSizeEx(file_owned.0, &mut size_i64) }
            .map_err(|_| Self::map_err(unsafe { GetLastError().0 }))?;
        if size_i64 <= 0 {
            return Err(StoreError::Empty);
        }
        let len = usize::try_from(size_i64).map_err(|_| StoreError::Full)?;

        let raw_map = unsafe { CreateFileMappingW(file_owned.0, None, PAGE_READONLY, 0, 0, None) }
            .map_err(|_| Self::map_err(unsafe { GetLastError().0 }))?;
        let map_owned = OwnedHandle(raw_map);

        let view = unsafe { MapViewOfFile(map_owned.0, FILE_MAP_READ, 0, 0, 0) };
        if view.Value.is_null() {
            return Err(Self::map_err(unsafe { GetLastError().0 }));
        }

        let id = self.next_map;
        self.next_map = self.next_map.wrapping_add(1).max(1);
        self.maps.insert(
            id,
            MappedFile {
                _file: file_owned,
                _mapping: map_owned,
                view,
                len,
            },
        );
        Ok(id)
    }

    fn view(&self, map: MapId) -> Result<Vec<u8>, StoreError> {
        Ok(self.mapped(map)?.to_vec())
    }

    fn mapped(&self, map: MapId) -> Result<&[u8], StoreError> {
        let m = self.maps.get(&map).ok_or(StoreError::Missing)?;
        // SAFETY: `m.view.Value` is a valid read-only mapped view of `m.len` bytes alive for
        // `&self`.
        Ok(unsafe { std::slice::from_raw_parts(m.view.Value as *const u8, m.len) })
    }

    fn view_at(&self, map: MapId, offset: u64, len: usize) -> Result<Vec<u8>, StoreError> {
        let slice = self.mapped(map)?;
        let from = usize::try_from(offset).unwrap_or(slice.len()).min(slice.len());
        let to = from.saturating_add(len).min(slice.len());
        Ok(slice[from..to].to_vec())
    }

    fn unmap(&mut self, map: MapId) {
        self.maps.remove(&map);
    }

    fn allocated(&self, file: &str) -> Result<u64, StoreError> {
        let path = self.full_path(file);
        let wide = to_wide_null(&path);
        let raw = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                windows::Win32::Storage::FileSystem::FILE_READ_ATTRIBUTES.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        }
        .map_err(|_| Self::map_err(unsafe { GetLastError().0 }))?;
        let owned = OwnedHandle(raw);
        let mut info = FILE_STANDARD_INFO::default();
        unsafe {
            GetFileInformationByHandleEx(
                owned.0,
                FileStandardInfo,
                (&mut info as *mut FILE_STANDARD_INFO) as *mut c_void,
                std::mem::size_of::<FILE_STANDARD_INFO>() as u32,
            )
        }
        .map_err(|_| Self::map_err(unsafe { GetLastError().0 }))?;
        Ok(info.AllocationSize.max(0) as u64)
    }

    fn replace(&mut self, from: &str, to: &str) -> Result<(), StoreError> {
        // Close our own write handles on `from` and `to` so we never block ourselves.
        let k_from = Self::key(from);
        let k_to = Self::key(to);
        self.open.remove(&k_from);
        self.open.remove(&k_to);

        let from_path = self.full_path(from);
        let to_path = self.full_path(to);
        if let Some(parent) = to_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }

        let from_wide = to_wide_null(&from_path);
        let raw = unsafe {
            CreateFileW(
                PCWSTR(from_wide.as_ptr()),
                DELETE.0 | GENERIC_READ.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        }
        .map_err(|_| Self::map_err(unsafe { GetLastError().0 }))?;
        let owned = OwnedHandle(raw);

        // `FILE_RENAME_INFO` (64-bit layout):
        //   0..4: Flags / ReplaceIfExists (u32)
        //   4..8: padding
        //   8..16: RootDirectory (HANDLE = 0)
        //   16..20: FileNameLength (u32, bytes without NUL)
        //   20..: FileName ([u16], NUL-terminated)
        let to_units: Vec<u16> = to_path.as_os_str().encode_wide().collect();
        let name_bytes = to_units.len() * 2;
        let mut buf = vec![0u8; 20 + name_bytes + 2];
        buf[0..4].copy_from_slice(
            &(FILE_RENAME_FLAG_REPLACE_IF_EXISTS | FILE_RENAME_FLAG_POSIX_SEMANTICS).to_le_bytes(),
        );
        buf[16..20].copy_from_slice(&(name_bytes as u32).to_le_bytes());
        for (i, &u) in to_units.iter().enumerate() {
            buf[20 + i * 2..22 + i * 2].copy_from_slice(&u.to_le_bytes());
        }

        let res = unsafe {
            SetFileInformationByHandle(
                owned.0,
                FileRenameInfoEx,
                buf.as_ptr() as *const c_void,
                buf.len() as u32,
            )
        };
        match res {
            Ok(()) => Ok(()),
            Err(_) => {
                let code = unsafe { GetLastError().0 };
                // Fallback to `FileRenameInfo` only if `FileRenameInfoEx` itself is unsupported.
                if code == ERROR_INVALID_PARAMETER.0 {
                    buf[0..4].copy_from_slice(&1u32.to_le_bytes());
                    unsafe {
                        SetFileInformationByHandle(
                            owned.0,
                            FileRenameInfo,
                            buf.as_ptr() as *const c_void,
                            buf.len() as u32,
                        )
                    }
                    .map_err(|_| Self::map_err(unsafe { GetLastError().0 }))
                } else {
                    Err(Self::map_err(code))
                }
            }
        }
    }

    fn replace_by_move(&mut self, from: &str, to: &str) -> Result<(), StoreError> {
        let k_from = Self::key(from);
        let k_to = Self::key(to);
        self.open.remove(&k_from);
        self.open.remove(&k_to);

        let from_w = to_wide_null(&self.full_path(from));
        let to_w = to_wide_null(&self.full_path(to));
        unsafe {
            MoveFileExW(
                PCWSTR(from_w.as_ptr()),
                PCWSTR(to_w.as_ptr()),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        }
        .map_err(|_| Self::map_err(unsafe { GetLastError().0 }))
    }

    fn delete(&mut self, file: &str) -> Result<(), StoreError> {
        let k = Self::key(file);
        self.open.remove(&k);

        let path = self.full_path(file);
        let wide = to_wide_null(&path);

        // Try POSIX unlink via `FileDispositionInfoEx` first so files mapped by our own process or
        // held by a delete-sharing scanner lose their name immediately (design 12.2, M15).
        let open_del = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                DELETE.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        };
        let result = match open_del {
            Ok(raw) => {
                let owned = OwnedHandle(raw);
                let flags: u32 = FILE_DISPOSITION_FLAG_DELETE | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS;
                let ok = unsafe {
                    SetFileInformationByHandle(
                        owned.0,
                        FileDispositionInfoEx,
                        (&flags as *const u32) as *const c_void,
                        std::mem::size_of::<u32>() as u32,
                    )
                };
                drop(owned);
                match ok {
                    Ok(()) => Ok(()),
                    Err(_) => {
                        let code = unsafe { GetLastError().0 };
                        if code == ERROR_INVALID_PARAMETER.0 {
                            unsafe { DeleteFileW(PCWSTR(wide.as_ptr())) }
                                .map_err(|_| Self::map_err(unsafe { GetLastError().0 }))
                        } else {
                            Err(Self::map_err(code))
                        }
                    }
                }
            }
            Err(_) => {
                let code = unsafe { GetLastError().0 };
                if code == ERROR_FILE_NOT_FOUND.0 || code == ERROR_PATH_NOT_FOUND.0 {
                    Err(StoreError::Missing)
                } else {
                    Err(Self::map_err(code))
                }
            }
        };
        if result.is_ok() {
            self.remove_empty_parents(&path);
        }
        result
    }

    fn read(&self, file: &str) -> Result<Vec<u8>, StoreError> {
        let path = self.full_path(file);
        let wide = to_wide_null(&path);
        let raw = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                GENERIC_READ.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        }
        .map_err(|_| Self::map_err(unsafe { GetLastError().0 }))?;
        let owned = OwnedHandle(raw);
        let mut out = Vec::new();
        let mut buf = [0u8; 64 * 1024];
        loop {
            let mut n = 0u32;
            unsafe { ReadFile(owned.0, Some(&mut buf), Some(&mut n), None) }
                .map_err(|_| Self::map_err(unsafe { GetLastError().0 }))?;
            if n == 0 {
                break;
            }
            out.extend_from_slice(&buf[..n as usize]);
        }
        Ok(out)
    }

    fn exists(&self, file: &str) -> bool {
        self.full_path(file).is_file()
    }

    fn files(&self) -> Vec<String> {
        fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
            let Ok(rd) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in rd.flatten() {
                let p = entry.path();
                if p.is_dir() {
                    walk(root, &p, out);
                } else if p.is_file() {
                    if let Ok(rel) = p.strip_prefix(root) {
                        out.push(rel.to_string_lossy().replace('/', "\\"));
                    }
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.root, &self.root, &mut out);
        out.sort();
        out
    }

    fn lock(&mut self, _owner: u32) -> Result<(), StoreError> {
        if self.lock_handle.is_some() {
            return Ok(());
        }
        let path = self.full_path("LOCK");
        let wide = to_wide_null(&path);
        let raw = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_ALWAYS,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        }
        .map_err(|_| Self::map_err(unsafe { GetLastError().0 }))?;
        let owned = OwnedHandle(raw);
        let mut ov = OVERLAPPED::default();
        unsafe {
            LockFileEx(
                owned.0,
                LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
                Some(0),
                1,
                0,
                &mut ov,
            )
        }
        .map_err(|_| Self::map_err(unsafe { GetLastError().0 }))?;
        self.lock_handle = Some(owned);
        Ok(())
    }

    fn free_space(&self) -> u64 {
        let wide = to_wide_null(&self.root);
        let mut avail = 0u64;
        let ok = unsafe {
            GetDiskFreeSpaceExW(PCWSTR(wide.as_ptr()), Some(&mut avail), None, None)
        }
        .is_ok();
        if ok {
            avail
        } else {
            0
        }
    }
}

fn to_wide_null(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}
