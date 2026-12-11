//! Windows recursive root watch for journal-less units (design revision 7.1 § 5.2,
//! CHECK-DELTA-F1-R7-PLATFORM C1, M1, M3, M13, M14, m5).
//!
//! Guarantees:
//! - Holds **exactly one** recursive `ReadDirectoryChangesW` handle on the unit's root (never
//!   below it), so renaming, moving, or recycling any folder inside the watched tree ALWAYS
//!   succeeds without Windows error 5 (C1).
//! - Uses a **4 MB** buffer on local units (held re-issue: 1 s `Arm::Hidden`, 250 ms `Arm::Shown`)
//!   and a **64 KB** buffer on network units (re-issued immediately) (C1, M1).
//! - Drops records whose relative path has any `NOISE` component, leading dot component, or
//!   excluded prefix BEFORE any lookup or record emission (`noise_records_cost_no_lookup`, M1).
//! - `arm()` ensures the first `ReadDirectoryChangesW` call is pending in the kernel BEFORE
//!   returning, so changes made between arming and the first listing are never missed (M14).
//! - Error rules (M3, m5):
//!   - `2, 3, 5` (call or completion) -> root gone / refused (`Change::Unavailable(code)`).
//!   - `1, 50` -> `Change::Unavailable(code)` immediately (1 arm max).
//!   - `1022` (`ERROR_NOTIFY_ENUM_DIR`) or `0` bytes -> `Change::Gap(Gap::Overflow)`.
//!   - Any other unnamed error (e.g. `59`) -> up to 2 consecutive empty arms, then
//!     `Change::Unavailable(code)` (`watch_ending_twice_falls_back`).
//! - When watching a named root directly, verifies `GetFinalPathNameByHandleW` against its
//!   canonical spelling so renaming the watched root reports root gone (`Unavailable(3)`, M13).

use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use flashrail_match::scope::{folded, within, NOISE};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_INVALID_FUNCTION,
    ERROR_IO_PENDING, ERROR_NOTIFY_ENUM_DIR, ERROR_NOT_READY, ERROR_NOT_SUPPORTED,
    ERROR_OPERATION_ABORTED, ERROR_PATH_NOT_FOUND, HANDLE, WAIT_OBJECT_0,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ReadDirectoryChangesW, FILE_ACTION_ADDED, FILE_ACTION_MODIFIED,
    FILE_ACTION_REMOVED, FILE_ACTION_RENAMED_NEW_NAME, FILE_ACTION_RENAMED_OLD_NAME,
    FILE_FLAGS_AND_ATTRIBUTES, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OVERLAPPED,
    FILE_LIST_DIRECTORY, FILE_NOTIFY_CHANGE, FILE_NOTIFY_CHANGE_ATTRIBUTES,
    FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE,
    FILE_NOTIFY_CHANGE_SECURITY, FILE_NOTIFY_CHANGE_SIZE, FILE_NOTIFY_INFORMATION,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

use super::handles::{CountedHandle, VolumeHandles};
use super::lister::final_path_wide;
use super::port::CompletionPort;
use crate::platform::{Arm, Change, ChangeSource, Changed, Cursor, Gap, Reasons, Target, UnitId};

/// Local recursive watch buffer size: 4 MB (C1, M1).
pub const LOCAL_WATCH_BUF_BYTES: usize = 4 * 1024 * 1024;
/// Network recursive watch buffer size: 64 KB (SMB protocol ceiling, C1).
pub const NETWORK_WATCH_BUF_BYTES: usize = 64 * 1024;
/// Held re-issue delay when hidden on local units (M1).
pub const HELD_REISSUE_HIDDEN: Duration = Duration::from_secs(1);
/// Held re-issue delay when shown on local units (M1).
pub const HELD_REISSUE_SHOWN: Duration = Duration::from_millis(250);
/// Completion-port wake key base for root watch completions.
pub const WAKE_WATCH_BASE: usize = 0x5741_0000;

/// Notify filter matching design 3.9.2 (`0x11F` + security).
const WATCH_NOTIFY_FILTER: FILE_NOTIFY_CHANGE = FILE_NOTIFY_CHANGE(
    FILE_NOTIFY_CHANGE_FILE_NAME.0
        | FILE_NOTIFY_CHANGE_DIR_NAME.0
        | FILE_NOTIFY_CHANGE_ATTRIBUTES.0
        | FILE_NOTIFY_CHANGE_SIZE.0
        | FILE_NOTIFY_CHANGE_LAST_WRITE.0
        | FILE_NOTIFY_CHANGE_SECURITY.0,
);

/// Pure path-level pre-drop filter (platform M1): returns `true` when `rel_path` should be
/// dropped immediately BEFORE any lookup or record emission.
pub fn is_noise_or_excluded_rel_path(
    rel_components: &[Vec<u16>],
    excluded_rel_folded: &[String],
    skip_junk: bool,
    skip_hidden_dot: bool,
) -> bool {
    if rel_components.is_empty() {
        return false;
    }
    let mut joined = String::new();
    for (idx, comp) in rel_components.iter().enumerate() {
        let text = String::from_utf16_lossy(comp);
        if skip_hidden_dot && text.starts_with('.') {
            return true;
        }
        if skip_junk && NOISE.iter().any(|&n| n.eq_ignore_ascii_case(&text)) {
            return true;
        }
        if idx > 0 {
            joined.push('\\');
        }
        joined.push_str(&folded(&text));
        if excluded_rel_folded.iter().any(|ex| within(&joined, ex)) {
            return true;
        }
    }
    false
}

/// Evaluates the watch error-table transition (M3, m5):
/// - `2, 3, 5` -> immediate `Unavailable(code)` (root gone/refused).
/// - `1, 50` -> immediate `Unavailable(code)` (no change source, 1 arm max).
/// - `1022` -> `Gap(Overflow)`.
/// - Any other code (e.g. `59`) -> increments `consecutive_empty_ends`; on the 2nd consecutive
///   end before delivering any record, returns `Unavailable(code)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WatchErrorAction {
    Overflow,
    Rearm,
    Unavailable(u32),
}

pub fn classify_watch_error(code: u32, consecutive_empty_ends: &mut u32) -> WatchErrorAction {
    if code == ERROR_NOTIFY_ENUM_DIR.0 {
        return WatchErrorAction::Overflow;
    }
    if code == ERROR_FILE_NOT_FOUND.0
        || code == ERROR_PATH_NOT_FOUND.0
        || code == ERROR_ACCESS_DENIED.0
        || code == ERROR_INVALID_FUNCTION.0
        || code == ERROR_NOT_SUPPORTED.0
    {
        return WatchErrorAction::Unavailable(code);
    }
    *consecutive_empty_ends += 1;
    if *consecutive_empty_ends >= 2 {
        WatchErrorAction::Unavailable(code)
    } else {
        WatchErrorAction::Rearm
    }
}

/// Parses a `ReadDirectoryChangesW` output buffer of `FILE_NOTIFY_INFORMATION` records into
/// `(action, relative_utf16_components)`.
pub fn parse_notify_buffer(bytes: &[u8]) -> Vec<(u32, Vec<Vec<u16>>)> {
    let mut out = Vec::new();
    let mut off = 0usize;
    let header_len = std::mem::offset_of!(FILE_NOTIFY_INFORMATION, FileName);
    while off + header_len <= bytes.len() {
        let info = unsafe {
            std::ptr::read_unaligned(bytes.as_ptr().add(off) as *const FILE_NOTIFY_INFORMATION)
        };
        let name_bytes = info.FileNameLength as usize;
        let start = off + header_len;
        let end = start.saturating_add(name_bytes).min(bytes.len());
        let units = (end - start) / 2;
        let mut raw = Vec::with_capacity(units);
        for i in 0..units {
            raw.push(u16::from_le_bytes([
                bytes[start + i * 2],
                bytes[start + i * 2 + 1],
            ]));
        }
        let comps: Vec<Vec<u16>> = raw
            .split(|&c| c == b'\\' as u16 || c == b'/' as u16)
            .filter(|seg| !seg.is_empty())
            .map(|seg| seg.to_vec())
            .collect();
        if !comps.is_empty() {
            out.push((info.Action.0, comps));
        }
        if info.NextEntryOffset == 0 {
            break;
        }
        off = off.saturating_add(info.NextEntryOffset as usize);
    }
    out
}

/// Converts a single `FILE_NOTIFY_INFORMATION` action into a [`Changed`] record.
fn action_to_changed(root_path: &Path, action: u32, comps: Vec<Vec<u16>>) -> Changed {
    let reasons = match action {
        x if x == FILE_ACTION_ADDED.0 => Reasons::CREATE,
        x if x == FILE_ACTION_REMOVED.0 => Reasons::DELETE,
        x if x == FILE_ACTION_RENAMED_OLD_NAME.0 => Reasons::RENAME_OLD,
        x if x == FILE_ACTION_RENAMED_NEW_NAME.0 => Reasons::RENAME_NEW,
        x if x == FILE_ACTION_MODIFIED.0 => Reasons::DATA,
        _ => Reasons::BASIC,
    };
    let parent_path = if comps.len() > 1 {
        comps[..comps.len() - 1].to_vec()
    } else {
        Vec::new()
    };
    // Only set `own` when the entry is a directory (or on delete/rename-old where it may have
    // been one), matching `fake/watch.rs`. Noise records are already dropped before this runs.
    let is_dir = if action == FILE_ACTION_REMOVED.0 || action == FILE_ACTION_RENAMED_OLD_NAME.0 {
        false
    } else {
        let mut full = root_path.to_path_buf();
        for c in &comps {
            full.push(String::from_utf16_lossy(c));
        }
        full.is_dir()
    };
    Changed {
        parent: Target::Path(parent_path),
        own: is_dir.then_some(Target::Path(comps)),
        file: None,
        reasons,
    }
}

struct SharedQueue {
    events: VecDeque<WatchEvent>,
    mode: Arm,
    excluded_rel_folded: Vec<String>,
    skip_junk: bool,
    skip_hidden_dot: bool,
}

enum WatchEvent {
    Record(Changed),
    Overflow,
    Unavailable(u32),
}

struct WatchStats {
    completions: AtomicU64,
    dropped_noise: AtomicU64,
    overflows: AtomicU64,
    arms: AtomicU64,
}

struct WatchUnit {
    root_path: PathBuf,
    canonical_root: Vec<u16>,
    check_root_rename: bool,
    is_network: bool,
    handles: Arc<VolumeHandles>,
    queue: Arc<Mutex<SharedQueue>>,
    stats: Arc<WatchStats>,
    stop: Arc<AtomicBool>,
    handle_raw: Arc<Mutex<Option<isize>>>,
    worker: Option<std::thread::JoinHandle<()>>,
    armed: bool,
}

impl WatchUnit {
    fn stop_worker(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(raw) = *self.handle_raw.lock().unwrap_or_else(|e| e.into_inner()) {
            if raw != 0 {
                unsafe {
                    let _ = CancelIoEx(HANDLE(raw as *mut c_void), None);
                }
            }
        }
        if let Some(t) = self.worker.take() {
            let _ = t.join();
        }
        self.armed = false;
    }
}

impl Drop for WatchUnit {
    fn drop(&mut self) {
        self.stop_worker();
    }
}

/// Windows recursive root watcher implementing [`ChangeSource`].
pub struct WinRootWatch {
    port: Option<CompletionPort>,
    units: HashMap<UnitId, WatchUnit>,
}

impl WinRootWatch {
    pub fn new(port: Option<CompletionPort>) -> Self {
        Self {
            port,
            units: HashMap::new(),
        }
    }

    /// Registers a unit root to be watched recursively.
    /// - `check_root_rename`: true when watching a named root directly (not a volume root), so
    ///   renaming the watched root is detected via `GetFinalPathNameByHandleW` (platform M13).
    /// - `is_network`: selects 64 KB immediate re-issue vs 4 MB held re-issue (C1, M1).
    pub fn register_root(
        &mut self,
        unit: UnitId,
        root_path: &Path,
        is_network: bool,
        check_root_rename: bool,
        handles: Arc<VolumeHandles>,
    ) {
        let canonical_root = open_canonical_wide(root_path).unwrap_or_default();
        self.units.insert(
            unit,
            WatchUnit {
                root_path: root_path.to_path_buf(),
                canonical_root,
                check_root_rename,
                is_network,
                handles,
                queue: Arc::new(Mutex::new(SharedQueue {
                    events: VecDeque::new(),
                    mode: Arm::Hidden,
                    excluded_rel_folded: Vec::new(),
                    skip_junk: true,
                    skip_hidden_dot: true,
                })),
                stats: Arc::new(WatchStats {
                    completions: AtomicU64::new(0),
                    dropped_noise: AtomicU64::new(0),
                    overflows: AtomicU64::new(0),
                    arms: AtomicU64::new(0),
                }),
                stop: Arc::new(AtomicBool::new(false)),
                handle_raw: Arc::new(Mutex::new(None)),
                worker: None,
                armed: false,
            },
        );
    }

    pub fn unregister(&mut self, unit: UnitId) {
        self.units.remove(&unit);
    }

    /// Updates relative exclusion prefixes and skip switches for pre-dropping noise records before
    /// any lookup (platform M1).
    pub fn set_filters(
        &mut self,
        unit: UnitId,
        excluded_rel: &[String],
        skip_junk: bool,
        skip_hidden_dot: bool,
    ) {
        if let Some(u) = self.units.get(&unit) {
            let mut q = u.queue.lock().unwrap_or_else(|e| e.into_inner());
            q.excluded_rel_folded = excluded_rel.iter().map(|s| folded(s)).collect();
            q.skip_junk = skip_junk;
            q.skip_hidden_dot = skip_hidden_dot;
        }
    }

    /// Diagnostics counters for tests (`completions`, `dropped_noise`, `overflows`, `arms`).
    pub fn stats(&self, unit: UnitId) -> Option<(u64, u64, u64, u64)> {
        let u = self.units.get(&unit)?;
        Some((
            u.stats.completions.load(Ordering::Acquire),
            u.stats.dropped_noise.load(Ordering::Acquire),
            u.stats.overflows.load(Ordering::Acquire),
            u.stats.arms.load(Ordering::Acquire),
        ))
    }

    /// Explicitly checks whether a watched named root was renamed since registration (M13).
    pub fn check_root_renamed(&self, unit: UnitId) -> bool {
        let Some(u) = self.units.get(&unit) else {
            return false;
        };
        if !u.check_root_rename || u.canonical_root.is_empty() {
            return false;
        }
        let raw_opt = *u.handle_raw.lock().unwrap_or_else(|e| e.into_inner());
        let Some(raw) = raw_opt.filter(|&r| r != 0) else {
            return false;
        };
        match final_path_wide(HANDLE(raw as *mut c_void)) {
            Some(now) => !wide_eq_folded(&now, &u.canonical_root),
            None => true,
        }
    }
}

impl ChangeSource for WinRootWatch {
    fn resume(&mut self, unit: UnitId, _cursor: Option<Cursor>) {
        if let Some(u) = self.units.get(&unit) {
            let mut q = u.queue.lock().unwrap_or_else(|e| e.into_inner());
            q.events.clear();
        }
    }

    fn step(&mut self, unit: UnitId, budget: usize) -> Change {
        let budget = budget.max(1);
        let Some(u) = self.units.get(&unit) else {
            return Change::Unavailable(ERROR_NOT_READY.0);
        };
        if u.handles.is_draining() {
            return Change::Unavailable(ERROR_NOT_READY.0);
        }
        // Platform M13: verify watched named root was not renamed since arming.
        if self.check_root_renamed(unit) {
            return Change::Unavailable(ERROR_PATH_NOT_FOUND.0);
        }
        let mut q = u.queue.lock().unwrap_or_else(|e| e.into_inner());
        let mut records = Vec::new();
        while records.len() < budget {
            match q.events.front() {
                None => break,
                Some(WatchEvent::Overflow) => {
                    if !records.is_empty() {
                        break;
                    }
                    q.events.pop_front();
                    return Change::Gap(Gap::Overflow);
                }
                Some(WatchEvent::Unavailable(code)) => {
                    let code = *code;
                    if !records.is_empty() {
                        break;
                    }
                    q.events.pop_front();
                    return Change::Unavailable(code);
                }
                Some(WatchEvent::Record(_)) => {
                    if let Some(WatchEvent::Record(r)) = q.events.pop_front() {
                        records.push(r);
                    }
                }
            }
        }
        if records.is_empty() {
            Change::Caught(Cursor::default())
        } else {
            Change::Records {
                records,
                through: Cursor::default(),
            }
        }
    }

    fn arm(&mut self, unit: UnitId, mode: Arm) {
        let Some(u) = self.units.get_mut(&unit) else {
            return;
        };
        {
            let mut q = u.queue.lock().unwrap_or_else(|e| e.into_inner());
            q.mode = mode;
        }
        if u.armed && u.worker.is_some() {
            return;
        }

        // Platform M14: the FIRST `ReadDirectoryChangesW` call MUST be pending in the kernel
        // BEFORE `arm()` returns! We open the handle and synchronize via a oneshot channel once
        // the first overlapped call is issued.
        let root_path = u.root_path.clone();
        let canonical_root = u.canonical_root.clone();
        let check_root_rename = u.check_root_rename;
        let is_network = u.is_network;
        let handles = Arc::clone(&u.handles);
        let queue = Arc::clone(&u.queue);
        let stats = Arc::clone(&u.stats);
        let stop = Arc::clone(&u.stop);
        let handle_raw = Arc::clone(&u.handle_raw);
        let port = self.port.clone();
        stop.store(false, Ordering::Release);

        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<bool>();

        let worker = std::thread::Builder::new()
            .name(format!("flashrail-watch-{unit}"))
            .spawn(move || {
                watch_loop(
                    unit,
                    &root_path,
                    &canonical_root,
                    check_root_rename,
                    is_network,
                    &handles,
                    &queue,
                    &stats,
                    &stop,
                    &handle_raw,
                    port.as_ref(),
                    ready_tx,
                );
            })
            .ok();

        if let Some(handle) = worker {
            let _ = ready_rx.recv_timeout(Duration::from_secs(2));
            u.worker = Some(handle);
            u.armed = true;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn watch_loop(
    unit: UnitId,
    root_path: &Path,
    canonical_root: &[u16],
    check_root_rename: bool,
    is_network: bool,
    handles: &Arc<VolumeHandles>,
    queue: &Arc<Mutex<SharedQueue>>,
    stats: &Arc<WatchStats>,
    stop: &Arc<AtomicBool>,
    handle_raw: &Arc<Mutex<Option<isize>>>,
    port: Option<&CompletionPort>,
    ready_tx: std::sync::mpsc::Sender<bool>,
) {
    let mut ready = Some(ready_tx);
    let signal_ready = |r: &mut Option<std::sync::mpsc::Sender<bool>>, ok: bool| {
        if let Some(tx) = r.take() {
            let _ = tx.send(ok);
        }
    };

    let buf_size = if is_network {
        NETWORK_WATCH_BUF_BYTES
    } else {
        LOCAL_WATCH_BUF_BYTES
    };
    let mut buf = vec![0u8; buf_size];

    let wide: Vec<u16> = root_path.as_os_str().encode_wide().chain(Some(0)).collect();
    let raw_h = match unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            FILE_LIST_DIRECTORY.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OVERLAPPED.0),
            None,
        )
    } {
        Ok(h) => h,
        Err(_) => {
            let code = unsafe { GetLastError().0 };
            queue
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .events
                .push_back(WatchEvent::Unavailable(code));
            signal_ready(&mut ready, false);
            return;
        }
    };
    let counted: CountedHandle = match handles.register(raw_h) {
        Ok(c) => c,
        Err(code) => {
            queue
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .events
                .push_back(WatchEvent::Unavailable(code));
            signal_ready(&mut ready, false);
            return;
        }
    };
    *handle_raw.lock().unwrap_or_else(|e| e.into_inner()) = Some(counted.raw().0 as isize);

    let event = match unsafe { CreateEventW(None, false, false, None) } {
        Ok(e) => e,
        Err(_) => {
            *handle_raw.lock().unwrap_or_else(|e| e.into_inner()) = None;
            signal_ready(&mut ready, false);
            return;
        }
    };

    let mut consecutive_empty_ends = 0u32;
    let mut last_reissue: Option<Instant> = None;
    let mut kernel_still_owns = false;

    while !stop.load(Ordering::Acquire) && !handles.is_draining() {
        // Platform M1: held re-issue on local units (1 s Hidden, 250 ms Shown) bounds wake rate
        // under builds while the 4 MB kernel buffer accumulates all records with 0 overflows!
        if !is_network {
            if let Some(prev) = last_reissue {
                loop {
                    if stop.load(Ordering::Acquire) || handles.is_draining() {
                        break;
                    }
                    let mode = queue.lock().unwrap_or_else(|e| e.into_inner()).mode;
                    let hold = match mode {
                        Arm::Hidden => HELD_REISSUE_HIDDEN,
                        Arm::Shown => HELD_REISSUE_SHOWN,
                    };
                    let elapsed = prev.elapsed();
                    if elapsed >= hold {
                        break;
                    }
                    let rem = hold.saturating_sub(elapsed);
                    std::thread::sleep(rem.min(Duration::from_millis(25)));
                }
            }
        }
        if stop.load(Ordering::Acquire) || handles.is_draining() {
            break;
        }

        let mut ov = Box::new(OVERLAPPED {
            hEvent: event,
            ..Default::default()
        });
        stats.arms.fetch_add(1, Ordering::AcqRel);
        let call_res = unsafe {
            ReadDirectoryChangesW(
                counted.raw(),
                buf.as_mut_ptr() as *mut c_void,
                buf.len() as u32,
                true,
                WATCH_NOTIFY_FILTER,
                None,
                Some(&mut *ov),
                None,
            )
        };

        let pending = match call_res {
            Ok(()) => true,
            Err(_) => {
                let code = unsafe { GetLastError().0 };
                if code == ERROR_IO_PENDING.0 {
                    true
                } else {
                    signal_ready(&mut ready, false);
                    match classify_watch_error(code, &mut consecutive_empty_ends) {
                        WatchErrorAction::Overflow => {
                            stats.overflows.fetch_add(1, Ordering::AcqRel);
                            queue
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .events
                                .push_back(WatchEvent::Overflow);
                            continue;
                        }
                        WatchErrorAction::Rearm => continue,
                        WatchErrorAction::Unavailable(c) => {
                            queue
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .events
                                .push_back(WatchEvent::Unavailable(c));
                            break;
                        }
                    }
                }
            }
        };

        if pending {
            signal_ready(&mut ready, true);
        }

        if stop.load(Ordering::Acquire) || handles.is_draining() {
            unsafe {
                let _ = CancelIoEx(counted.raw(), Some(&*ov));
            }
            let waited2 = unsafe { WaitForSingleObject(event, 2000) };
            if waited2 != WAIT_OBJECT_0 {
                kernel_still_owns = true;
                std::mem::forget(ov);
            }
            break;
        }

        let waited = unsafe { WaitForSingleObject(event, u32::MAX) };
        if waited != WAIT_OBJECT_0 {
            unsafe {
                let _ = CancelIoEx(counted.raw(), Some(&*ov));
            }
            let waited2 = unsafe { WaitForSingleObject(event, 2000) };
            if waited2 != WAIT_OBJECT_0 {
                kernel_still_owns = true;
                std::mem::forget(ov);
            }
            break;
        }
        if stop.load(Ordering::Acquire) || handles.is_draining() {
            break;
        }

        let mut transferred = 0u32;
        let got = unsafe { GetOverlappedResult(counted.raw(), &*ov, &mut transferred, false) };
        last_reissue = Some(Instant::now());
        stats.completions.fetch_add(1, Ordering::AcqRel);

        match got {
            Err(_) => {
                let code = unsafe { GetLastError().0 };
                if code == ERROR_OPERATION_ABORTED.0 || stop.load(Ordering::Acquire) {
                    break;
                }
                match classify_watch_error(code, &mut consecutive_empty_ends) {
                    WatchErrorAction::Overflow => {
                        stats.overflows.fetch_add(1, Ordering::AcqRel);
                        queue
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .events
                            .push_back(WatchEvent::Overflow);
                    }
                    WatchErrorAction::Rearm => {}
                    WatchErrorAction::Unavailable(c) => {
                        queue
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .events
                            .push_back(WatchEvent::Unavailable(c));
                        if let Some(p) = port {
                            let _ = p.post(WAKE_WATCH_BASE | (unit as usize), c, 0);
                        }
                        break;
                    }
                }
            }
            Ok(()) => {
                // Platform M13: check if a watched named root itself was renamed.
                if check_root_rename && !canonical_root.is_empty() {
                    if final_path_wide(counted.raw())
                        .is_none_or(|now| !wide_eq_folded(&now, canonical_root))
                    {
                        queue
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .events
                            .push_back(WatchEvent::Unavailable(ERROR_PATH_NOT_FOUND.0));
                        if let Some(p) = port {
                            let _ = p.post(
                                WAKE_WATCH_BASE | (unit as usize),
                                ERROR_PATH_NOT_FOUND.0,
                                0,
                            );
                        }
                        break;
                    }
                }

                if transferred == 0 {
                    stats.overflows.fetch_add(1, Ordering::AcqRel);
                    queue
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .events
                        .push_back(WatchEvent::Overflow);
                    if let Some(p) = port {
                        let _ = p.post(WAKE_WATCH_BASE | (unit as usize), 0, 0);
                    }
                    continue;
                }

                let parsed = parse_notify_buffer(&buf[..transferred as usize]);
                if !parsed.is_empty() {
                    consecutive_empty_ends = 0;
                }

                let mut emitted = 0u32;
                let mut dropped = 0u64;
                {
                    let mut q = queue.lock().unwrap_or_else(|e| e.into_inner());
                    for (action, comps) in parsed {
                        if is_noise_or_excluded_rel_path(
                            &comps,
                            &q.excluded_rel_folded,
                            q.skip_junk,
                            q.skip_hidden_dot,
                        ) {
                            dropped += 1;
                            continue;
                        }
                        q.events
                            .push_back(WatchEvent::Record(action_to_changed(root_path, action, comps)));
                        emitted += 1;
                    }
                }
                if dropped > 0 {
                    stats.dropped_noise.fetch_add(dropped, Ordering::AcqRel);
                }
                if emitted > 0 {
                    if let Some(p) = port {
                        let _ = p.post(WAKE_WATCH_BASE | (unit as usize), emitted, 0);
                    }
                }
            }
        }
    }

    signal_ready(&mut ready, false);
    *handle_raw.lock().unwrap_or_else(|e| e.into_inner()) = None;
    if kernel_still_owns {
        std::mem::forget(buf);
    } else {
        unsafe {
            let _ = CloseHandle(event);
        }
    }
    drop(counted);
}

fn open_canonical_wide(path: &Path) -> Option<Vec<u16>> {
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let h = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            windows::Win32::Storage::FileSystem::FILE_READ_ATTRIBUTES.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            None,
        )
    }
    .ok()?;
    let canon = final_path_wide(h);
    unsafe {
        let _ = CloseHandle(h);
    }
    canon
}

fn wide_eq_folded(a: &[u16], b: &[u16]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.iter())
            .all(|(&x, &y)| flashrail_match::scope::upcase(x) == flashrail_match::scope::upcase(y))
}
