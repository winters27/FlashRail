//! Windows NTFS change-journal source (design revision 6 3.9, revision 7.1 § 5.1, platform M8,
//! m1).
//!
//! Reads the NTFS USN journal unelevated through a volume's root directory handle (`C:\`,
//! `FILE_FLAG_BACKUP_SEMANTICS`) using `FSCTL_QUERY_USN_JOURNAL` and
//! `FSCTL_READ_UNPRIVILEGED_USN_JOURNAL` (`READ_USN_JOURNAL_DATA_V1`, major versions 2..=2,
//! `ReturnOnlyOnClose = 0`, 64 KB buffer).
//!
//! Key guarantees:
//! - Before every read, validates `journal_id`, `FirstUsn` (including cursor 0), `NextUsn`, and
//!   covered `Fingerprint` mismatch -> `Change::Gap(Lost | Recreated | Reused)`.
//! - Truncation of an old fingerprint during a retained read while `cursor.usn` is still covered
//!   is NOT treated as a gap (platform m1).
//! - Excess records past `budget` are buffered so `Change::Records { records, through }` ALWAYS
//!   carries the exact cursor of the last returned record, never ahead of it (platform M8).
//! - `arm(unit, Arm::Hidden)` arms an overlapped read waiting for 8 MB of journal growth;
//!   `arm(unit, Arm::Shown)` waits for 1 byte; both post completions to the [`CompletionPort`].

use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::Arc;

use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    GetLastError, ERROR_ACCESS_DENIED, ERROR_HANDLE_EOF, ERROR_INVALID_FUNCTION, ERROR_IO_PENDING,
    ERROR_JOURNAL_DELETE_IN_PROGRESS, ERROR_JOURNAL_ENTRY_DELETED, ERROR_JOURNAL_NOT_ACTIVE,
    ERROR_NOT_READY, ERROR_NOT_SUPPORTED,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_DIRECTORY, FILE_FLAGS_AND_ATTRIBUTES, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OVERLAPPED, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Ioctl::{
    FSCTL_QUERY_USN_JOURNAL, FSCTL_READ_UNPRIVILEGED_USN_JOURNAL, READ_USN_JOURNAL_DATA_V1,
    USN_JOURNAL_DATA_V1, USN_RECORD_V2,
};
use windows::Win32::System::IO::{CancelIoEx, DeviceIoControl, OVERLAPPED};

use super::handles::{CountedHandle, VolumeHandles};
use super::lister::filetime_to_unix_secs;
use super::port::CompletionPort;
use crate::platform::{
    Arm, Change, ChangeSource, Changed, Cursor, Fingerprint, Gap, Reasons, Target, UnitId,
};

/// 64 KB journal read buffer (design 3.9).
const JOURNAL_BUF_BYTES: usize = 64 * 1024;
/// Hidden arm waits for 8 MB of journal growth before waking the port (design 3.9, § 10).
pub const HIDDEN_WAIT_BYTES: u64 = 8 * 1024 * 1024;
/// Completion-port wake key base for journal arms (`WAKE_JOURNAL_BASE | unit_id`).
pub const WAKE_JOURNAL_BASE: usize = 0x4A52_0000;

/// Windows USN reason bits (from `winioctl.h`).
const USN_REASON_DATA_OVERWRITE: u32 = 0x0000_0001;
const USN_REASON_DATA_EXTEND: u32 = 0x0000_0002;
const USN_REASON_DATA_TRUNCATION: u32 = 0x0000_0004;
const USN_REASON_FILE_CREATE: u32 = 0x0000_0100;
const USN_REASON_FILE_DELETE: u32 = 0x0000_0200;
const USN_REASON_SECURITY_CHANGE: u32 = 0x0000_0800;
const USN_REASON_RENAME_OLD_NAME: u32 = 0x0000_1000;
const USN_REASON_RENAME_NEW_NAME: u32 = 0x0000_2000;
const USN_REASON_BASIC_INFO_CHANGE: u32 = 0x0000_8000;
const USN_REASON_HARD_LINK_CHANGE: u32 = 0x0001_0000;
const USN_REASON_REPARSE_POINT_CHANGE: u32 = 0x0010_0000;
const USN_REASON_CLOSE: u32 = 0x8000_0000;

/// Combined reason mask requested from `FSCTL_READ_UNPRIVILEGED_USN_JOURNAL` (design 3.9).
pub const JOURNAL_REASON_MASK: u32 = USN_REASON_DATA_OVERWRITE
    | USN_REASON_DATA_EXTEND
    | USN_REASON_DATA_TRUNCATION
    | USN_REASON_FILE_CREATE
    | USN_REASON_FILE_DELETE
    | USN_REASON_SECURITY_CHANGE
    | USN_REASON_RENAME_OLD_NAME
    | USN_REASON_RENAME_NEW_NAME
    | USN_REASON_BASIC_INFO_CHANGE
    | USN_REASON_HARD_LINK_CHANGE
    | USN_REASON_REPARSE_POINT_CHANGE
    | USN_REASON_CLOSE;

/// Maps Windows `USN_REASON_*` flags into the engine's [`Reasons`] bitset (design 13.3).
/// `USN_REASON_CLOSE` alone produces an empty `Reasons` (skipped while advancing cursor).
pub fn map_usn_reasons(mask: u32) -> Reasons {
    let mut r = Reasons::default();
    if mask & (USN_REASON_FILE_CREATE | USN_REASON_HARD_LINK_CHANGE) != 0 {
        r = r.with(Reasons::CREATE);
    }
    if mask & USN_REASON_FILE_DELETE != 0 {
        r = r.with(Reasons::DELETE);
    }
    if mask & USN_REASON_RENAME_OLD_NAME != 0 {
        r = r.with(Reasons::RENAME_OLD);
    }
    if mask & USN_REASON_RENAME_NEW_NAME != 0 {
        r = r.with(Reasons::RENAME_NEW);
    }
    if mask & (USN_REASON_DATA_OVERWRITE | USN_REASON_DATA_EXTEND | USN_REASON_DATA_TRUNCATION) != 0
    {
        r = r.with(Reasons::DATA);
    }
    if mask & (USN_REASON_BASIC_INFO_CHANGE | USN_REASON_REPARSE_POINT_CHANGE) != 0 {
        r = r.with(Reasons::BASIC);
    }
    if mask & USN_REASON_SECURITY_CHANGE != 0 {
        r = r.with(Reasons::SECURITY);
    }
    r
}

/// Snapshot of a queried USN journal (`FSCTL_QUERY_USN_JOURNAL`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JournalQuery {
    pub journal_id: u64,
    pub first_usn: u64,
    pub next_usn: u64,
}

/// One parsed USN V2 record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RawUsnRecord {
    pub usn: u64,
    pub file_ref: u128,
    pub parent_ref: u128,
    pub reason: u32,
    pub time: u32,
    pub is_dir: bool,
}

impl RawUsnRecord {
    pub fn fingerprint(&self) -> Fingerprint {
        Fingerprint {
            usn: self.usn,
            file_ref: self.file_ref,
            reason: self.reason,
            time: self.time,
        }
    }

    pub fn to_changed(&self) -> Option<Changed> {
        let reasons = map_usn_reasons(self.reason);
        if reasons == Reasons::default() {
            return None;
        }
        Some(Changed {
            parent: Target::Key(self.parent_ref),
            own: self.is_dir.then_some(Target::Key(self.file_ref)),
            file: (!self.is_dir).then_some(self.file_ref),
            reasons,
        })
    }
}

/// Pinned overlapped arm state (lives on heap so its address stays stable across `WinJournalSource`
/// moves while the kernel holds `&mut OVERLAPPED`).
struct PendingArm {
    mode: Arm,
    _input: Box<READ_USN_JOURNAL_DATA_V1>,
    _buf: Box<[u8; 4096]>,
    _ov: Box<OVERLAPPED>,
}

struct JournalUnit {
    handles: Arc<VolumeHandles>,
    sync_root: CountedHandle,
    overlapped_root: Option<CountedHandle>,
    skip_iocp_on_success: bool,
    cursor: Option<Cursor>,
    needs_verify: bool,
    buffered: VecDeque<(Changed, Cursor)>,
    pending_arm: Option<PendingArm>,
    retiring_arms: Vec<PendingArm>,
    reads: u64,
}

pub struct WinJournalSource {
    port: Option<CompletionPort>,
    units: HashMap<UnitId, JournalUnit>,
    orphaned_arms: Vec<PendingArm>,
}

impl Drop for WinJournalSource {
    fn drop(&mut self) {
        let mut live = Vec::new();
        live.extend(self.orphaned_arms.drain(..));
        for (_, mut u) in self.units.drain() {
            if let Some(ref ov_h) = u.overlapped_root {
                ov_h.cancel_io();
            }
            if let Some(arm) = u.pending_arm.take() {
                live.push(arm);
            }
            live.extend(u.retiring_arms.drain(..));
        }
        if live.is_empty() {
            return;
        }
        if let Some(ref port) = self.port {
            let mut repost = Vec::new();
            let deadline = Instant::now() + Duration::from_millis(500);
            while !live.is_empty() && Instant::now() < deadline {
                match port.wait(10, 64, false) {
                    super::port::WaitResult::Packets(pkts) => {
                        for pkt in pkts {
                            if pkt.overlapped != 0 {
                                if let Some(pos) = live.iter().position(|arm| {
                                    (&*arm._ov as *const OVERLAPPED) as usize == pkt.overlapped
                                }) {
                                    live.swap_remove(pos);
                                }
                            } else {
                                repost.push(pkt);
                            }
                        }
                    }
                    super::port::WaitResult::Timeout | super::port::WaitResult::Apc => {}
                    super::port::WaitResult::Error(_) => break,
                }
            }
            for pkt in repost {
                let _ = port.post(pkt.key, pkt.bytes, 0);
            }
        }
        for stuck in live {
            std::mem::forget(stuck);
        }
    }
}

impl WinJournalSource {
    pub fn new(port: Option<CompletionPort>) -> Self {
        Self {
            port,
            units: HashMap::new(),
            orphaned_arms: Vec::new(),
        }
    }

    /// Registers an NTFS volume root path (e.g. `C:\` or `\\?\Volume{...}\`) with its counted
    /// handle pool. Opens both a synchronous root handle (for queries & reads) and an overlapped
    /// root handle (associated with `self.port` for journal arms).
    pub fn register_volume(
        &mut self,
        unit: UnitId,
        volume_root: &Path,
        handles: Arc<VolumeHandles>,
    ) -> Result<(), u32> {
        let mut root_str = volume_root.to_string_lossy().replace('/', "\\");
        if !root_str.ends_with('\\') {
            root_str.push('\\');
        }
        let wide: Vec<u16> = std::ffi::OsStr::new(&root_str)
            .encode_wide()
            .chain(Some(0))
            .collect();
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
        let sync_root = handles.register(sync_raw)?;

        let (overlapped_root, skip_iocp_on_success) = if let Some(ref port) = self.port {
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
            let ov_h = handles.register(ov_raw)?;
            if port
                .associate(ov_h.raw(), WAKE_JOURNAL_BASE | (unit as usize))
                .is_ok()
            {
                const FILE_SKIP_COMPLETION_PORT_ON_SUCCESS: u8 = 0x1;
                let skip_on_success = unsafe {
                    windows::Win32::Storage::FileSystem::SetFileCompletionNotificationModes(
                        ov_h.raw(),
                        FILE_SKIP_COMPLETION_PORT_ON_SUCCESS,
                    )
                }
                .is_ok();
                (Some(ov_h), skip_on_success)
            } else {
                drop(ov_h);
                (None, false)
            }
        } else {
            (None, false)
        };

        self.retire_unit(unit);
        self.units.insert(
            unit,
            JournalUnit {
                handles,
                sync_root,
                overlapped_root,
                skip_iocp_on_success,
                cursor: None,
                needs_verify: false,
                buffered: VecDeque::new(),
                pending_arm: None,
                retiring_arms: Vec::new(),
                reads: 0,
            },
        );
        Ok(())
    }

    fn retire_unit(&mut self, unit: UnitId) {
        if let Some(mut old) = self.units.remove(&unit) {
            if let Some(ref ov_h) = old.overlapped_root {
                ov_h.cancel_io();
            }
            if let Some(arm) = old.pending_arm.take() {
                self.orphaned_arms.push(arm);
            }
            self.orphaned_arms.extend(old.retiring_arms.drain(..));
        }
    }

    pub fn unregister(&mut self, unit: UnitId) {
        self.retire_unit(unit);
    }

    pub fn on_completion(&mut self, unit: UnitId, overlapped: usize) {
        if overlapped == 0 {
            return;
        }
        if let Some(pos) = self
            .orphaned_arms
            .iter()
            .position(|arm| (&*arm._ov as *const OVERLAPPED) as usize == overlapped)
        {
            self.orphaned_arms.swap_remove(pos);
            return;
        }
        let Some(u) = self.units.get_mut(&unit) else {
            return;
        };
        if let Some(ref arm) = u.pending_arm {
            let ptr = (&*arm._ov as *const OVERLAPPED) as usize;
            if ptr == overlapped {
                u.pending_arm = None;
                return;
            }
        }
        if let Some(pos) = u
            .retiring_arms
            .iter()
            .position(|arm| (&*arm._ov as *const OVERLAPPED) as usize == overlapped)
        {
            u.retiring_arms.swap_remove(pos);
        }
    }

    pub fn retiring_arm_count(&self, unit: UnitId) -> usize {
        self.units
            .get(&unit)
            .map_or(0, |u| u.retiring_arms.len())
            + self.orphaned_arms.len()
    }

    /// Queries the current journal metadata (`FSCTL_QUERY_USN_JOURNAL`) for `unit`.
    pub fn query(&self, unit: UnitId) -> Result<JournalQuery, u32> {
        let u = self.units.get(&unit).ok_or(ERROR_NOT_READY.0)?;
        query_journal_handle(u)
    }

    /// Returns the unit's current cursor (for diagnostics/tests).
    pub fn cursor(&self, unit: UnitId) -> Option<Cursor> {
        self.units.get(&unit).and_then(|u| u.cursor)
    }

    /// Returns the number of journal reads issued for `unit`.
    pub fn read_count(&self, unit: UnitId) -> u64 {
        self.units.get(&unit).map_or(0, |u| u.reads)
    }

    /// Reads one raw 64 KB chunk starting at `start_usn` (exposed for tests and verification).
    pub fn read_chunk(
        &self,
        unit: UnitId,
        journal_id: u64,
        start_usn: u64,
    ) -> Result<(u64, Vec<RawUsnRecord>), u32> {
        let u = self.units.get(&unit).ok_or(ERROR_NOT_READY.0)?;
        read_usn_chunk(u, journal_id, start_usn)
    }
}

fn is_unavailable_code(code: u32) -> bool {
    code == ERROR_JOURNAL_DELETE_IN_PROGRESS.0
        || code == ERROR_JOURNAL_NOT_ACTIVE.0
        || code == ERROR_INVALID_FUNCTION.0
        || code == ERROR_ACCESS_DENIED.0
        || code == ERROR_NOT_SUPPORTED.0
        || code == ERROR_NOT_READY.0
}

fn query_journal_handle(u: &JournalUnit) -> Result<JournalQuery, u32> {
    let _op = u.handles.acquire_op()?;
    let mut data = USN_JOURNAL_DATA_V1::default();
    let mut returned = 0u32;
    unsafe {
        DeviceIoControl(
            u.sync_root.raw(),
            FSCTL_QUERY_USN_JOURNAL,
            None,
            0,
            Some((&mut data as *mut USN_JOURNAL_DATA_V1) as *mut c_void),
            std::mem::size_of::<USN_JOURNAL_DATA_V1>() as u32,
            Some(&mut returned),
            None,
        )
    }
    .map_err(|_| unsafe { GetLastError().0 })?;
    Ok(JournalQuery {
        journal_id: data.UsnJournalID,
        first_usn: data.FirstUsn.max(0) as u64,
        next_usn: data.NextUsn.max(0) as u64,
    })
}

fn read_usn_chunk(
    u: &JournalUnit,
    journal_id: u64,
    start_usn: u64,
) -> Result<(u64, Vec<RawUsnRecord>), u32> {
    let _op = u.handles.acquire_op()?;
    let input = READ_USN_JOURNAL_DATA_V1 {
        StartUsn: start_usn as i64,
        ReasonMask: JOURNAL_REASON_MASK,
        ReturnOnlyOnClose: 0,
        Timeout: 0,
        BytesToWaitFor: 0,
        UsnJournalID: journal_id,
        MinMajorVersion: 2,
        MaxMajorVersion: 2,
    };
    let mut buf = vec![0u8; JOURNAL_BUF_BYTES];
    let mut returned = 0u32;
    let res = unsafe {
        DeviceIoControl(
            u.sync_root.raw(),
            FSCTL_READ_UNPRIVILEGED_USN_JOURNAL,
            Some((&input as *const READ_USN_JOURNAL_DATA_V1) as *const c_void),
            std::mem::size_of::<READ_USN_JOURNAL_DATA_V1>() as u32,
            Some(buf.as_mut_ptr() as *mut c_void),
            buf.len() as u32,
            Some(&mut returned),
            None,
        )
    };
    if res.is_err() {
        let code = unsafe { GetLastError().0 };
        if code == ERROR_HANDLE_EOF.0 {
            return Ok((start_usn, Vec::new()));
        }
        return Err(code);
    }
    let total = returned as usize;
    if total < 8 {
        return Ok((start_usn, Vec::new()));
    }
    let next_usn = i64::from_le_bytes(buf[0..8].try_into().unwrap_or([0; 8])).max(0) as u64;
    let records = parse_usn_v2_buffer(&buf[8..total]);
    Ok((next_usn, records))
}

/// Parses a slice of packed `USN_RECORD_V2` entries from an `FSCTL_READ_UNPRIVILEGED_USN_JOURNAL`
/// output buffer (after the leading 8-byte `NextUsn`).
pub fn parse_usn_v2_buffer(bytes: &[u8]) -> Vec<RawUsnRecord> {
    let mut out = Vec::new();
    let mut off = 0usize;
    let min_v2 = std::mem::size_of::<USN_RECORD_V2>();
    while off + 8 <= bytes.len() {
        let rec_len = u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap_or([0; 4])) as usize;
        if rec_len < 8 || off + rec_len > bytes.len() {
            break;
        }
        let major = u16::from_le_bytes(bytes[off + 4..off + 6].try_into().unwrap_or([0; 2]));
        if major == 2 && rec_len >= min_v2 {
            // SAFETY: `off + min_v2 <= bytes.len()`, unaligned read.
            let rec = unsafe {
                std::ptr::read_unaligned(bytes.as_ptr().add(off) as *const USN_RECORD_V2)
            };
            let usn = rec.Usn.max(0) as u64;
            let file_ref = u128::from(rec.FileReferenceNumber);
            let parent_ref = u128::from(rec.ParentFileReferenceNumber);
            let time = filetime_to_unix_secs(rec.TimeStamp, "NTFS", 0);
            let is_dir = (rec.FileAttributes & FILE_ATTRIBUTE_DIRECTORY.0) != 0;
            out.push(RawUsnRecord {
                usn,
                file_ref,
                parent_ref,
                reason: rec.Reason,
                time,
                is_dir,
            });
        }
        off += rec_len;
    }
    out
}

impl ChangeSource for WinJournalSource {
    fn resume(&mut self, unit: UnitId, cursor: Option<Cursor>) {
        let Some(u) = self.units.get_mut(&unit) else {
            return;
        };
        u.buffered.clear();
        match cursor {
            Some(c) => {
                u.cursor = Some(c);
                u.needs_verify = true;
            }
            None => {
                // Start cursor before a fresh crawl: record journal's `NextUsn` (design 3.8).
                if let Ok(q) = query_journal_handle(u) {
                    u.cursor = Some(Cursor {
                        journal: q.journal_id,
                        usn: q.next_usn,
                        fingerprint: None,
                    });
                } else {
                    u.cursor = None;
                }
                u.needs_verify = false;
            }
        }
    }

    fn step(&mut self, unit: UnitId, budget: usize) -> Change {
        let budget = budget.max(1);
        let Some(u) = self.units.get_mut(&unit) else {
            return Change::Unavailable(ERROR_NOT_READY.0);
        };
        if u.handles.is_draining() {
            return Change::Unavailable(ERROR_NOT_READY.0);
        }

        // 1. Drain any records already buffered from a previous 64 KB chunk before reading more.
        if !u.buffered.is_empty() {
            let mut records = Vec::with_capacity(budget.min(u.buffered.len()));
            let mut through = u.cursor.unwrap_or_default();
            while records.len() < budget {
                let Some((rec, cur)) = u.buffered.pop_front() else {
                    break;
                };
                records.push(rec);
                through = cur;
            }
            u.cursor = Some(through);
            return Change::Records { records, through };
        }

        // 2. Query current journal window (`FSCTL_QUERY_USN_JOURNAL`).
        let q = match query_journal_handle(u) {
            Ok(q) => q,
            Err(code) => {
                if is_unavailable_code(code) {
                    return Change::Unavailable(code);
                }
                return Change::Unavailable(code);
            }
        };

        let cur = match u.cursor {
            Some(c) => c,
            None => {
                let fresh = Cursor {
                    journal: q.journal_id,
                    usn: q.next_usn,
                    fingerprint: None,
                };
                u.cursor = Some(fresh);
                return Change::Caught(fresh);
            }
        };

        // 3. Validate journal ID, FirstUsn (including cursor 0), NextUsn, and covered fingerprint.
        if cur.journal != 0 && cur.journal != q.journal_id {
            return Change::Gap(Gap::Recreated);
        }
        if cur.usn < q.first_usn {
            return Change::Gap(Gap::Lost);
        }
        if cur.usn > q.next_usn {
            return Change::Gap(Gap::Reused);
        }

        if u.needs_verify {
            u.needs_verify = false;
            if let Some(fp) = cur.fingerprint {
                if fp.usn >= q.first_usn {
                    match read_usn_chunk(u, q.journal_id, fp.usn) {
                        Ok((_, recs)) => {
                            if let Some(first) = recs.first() {
                                if first.fingerprint() != fp {
                                    return Change::Gap(Gap::Reused);
                                }
                            }
                        }
                        Err(code) if code == ERROR_JOURNAL_ENTRY_DELETED.0 => {
                            // Platform m1: if truncation moved `FirstUsn` past `fp.usn` during
                            // the retained read, re-check whether `cur.usn` is still covered!
                            if let Ok(q2) = query_journal_handle(u) {
                                if cur.usn < q2.first_usn {
                                    return Change::Gap(Gap::Lost);
                                }
                            }
                        }
                        Err(code) if is_unavailable_code(code) => {
                            return Change::Unavailable(code);
                        }
                        Err(_) => {}
                    }
                }
            }
        }

        if cur.usn >= q.next_usn {
            let caught = Cursor {
                journal: q.journal_id,
                usn: cur.usn,
                fingerprint: cur.fingerprint,
            };
            u.cursor = Some(caught);
            return Change::Caught(caught);
        }

        // 4. Read one 64 KB chunk starting at `cur.usn`.
        u.reads += 1;
        let (next_usn, raw_records) = match read_usn_chunk(u, q.journal_id, cur.usn) {
            Ok(pair) => pair,
            Err(code) if code == ERROR_JOURNAL_ENTRY_DELETED.0 => {
                return Change::Gap(Gap::Lost);
            }
            Err(code) => return Change::Unavailable(code),
        };

        if raw_records.is_empty() {
            let advanced = Cursor {
                journal: q.journal_id,
                usn: next_usn.max(cur.usn),
                fingerprint: cur.fingerprint,
            };
            u.cursor = Some(advanced);
            return Change::Caught(advanced);
        }

        // 5. Convert records, attaching the exact next-USN cursor to each emitted record so
        //    cutting at `budget` NEVER reports a cursor ahead of the returned records (M8).
        let mut records = Vec::with_capacity(budget.min(raw_records.len()));
        let mut last_cursor = cur;
        let total = raw_records.len();
        for (idx, raw) in raw_records.into_iter().enumerate() {
            let fp = raw.fingerprint();
            // Advance cursor to just past this record (for the last record in the chunk, use the
            // kernel's exact `next_usn`; for interior records, `raw.usn + 1` or next record's usn
            // is safe because `FSCTL_READ_UNPRIVILEGED_USN_JOURNAL` advances to the next record at
            // or after `StartUsn`).
            let rec_cursor = Cursor {
                journal: q.journal_id,
                usn: if idx + 1 == total {
                    next_usn.max(raw.usn.saturating_add(1))
                } else {
                    raw.usn.saturating_add(1)
                },
                fingerprint: Some(fp),
            };
            if let Some(changed) = raw.to_changed() {
                if records.len() < budget {
                    records.push(changed);
                    last_cursor = rec_cursor;
                } else {
                    u.buffered.push_back((changed, rec_cursor));
                }
            } else if records.len() < budget && u.buffered.is_empty() {
                // Dropped close-only record still advances the cursor cleanly.
                last_cursor = rec_cursor;
            }
        }

        u.cursor = Some(last_cursor);
        if records.is_empty() {
            Change::Caught(last_cursor)
        } else {
            Change::Records {
                records,
                through: last_cursor,
            }
        }
    }

    fn arm(&mut self, unit: UnitId, mode: Arm) {
        let Some(u) = self.units.get_mut(&unit) else {
            return;
        };
        if u.handles.is_draining() {
            return;
        }
        let Some(ref ov_h) = u.overlapped_root else {
            return;
        };
        if u.pending_arm.as_ref().is_some_and(|a| a.mode == mode) {
            return;
        }
        if let Some(old) = u.pending_arm.take() {
            unsafe {
                let _ = CancelIoEx(ov_h.raw(), Some(&*old._ov));
            }
            u.retiring_arms.push(old);
        }
        let Ok(q) = query_journal_handle(u) else {
            return;
        };
        let start_usn = u.cursor.map_or(q.next_usn, |c| c.usn);
        let bytes_to_wait = match mode {
            Arm::Hidden => HIDDEN_WAIT_BYTES,
            Arm::Shown => 1,
        };
        let mut input = Box::new(READ_USN_JOURNAL_DATA_V1 {
            StartUsn: start_usn as i64,
            ReasonMask: JOURNAL_REASON_MASK,
            ReturnOnlyOnClose: 0,
            Timeout: 0,
            BytesToWaitFor: bytes_to_wait,
            UsnJournalID: q.journal_id,
            MinMajorVersion: 2,
            MaxMajorVersion: 2,
        });
        let mut buf = Box::new([0u8; 4096]);
        let mut ov = Box::new(OVERLAPPED::default());

        let res = unsafe {
            DeviceIoControl(
                ov_h.raw(),
                FSCTL_READ_UNPRIVILEGED_USN_JOURNAL,
                Some((&mut *input as *mut READ_USN_JOURNAL_DATA_V1) as *const c_void),
                std::mem::size_of::<READ_USN_JOURNAL_DATA_V1>() as u32,
                Some(buf.as_mut_ptr() as *mut c_void),
                buf.len() as u32,
                None,
                Some(&mut *ov),
            )
        };
        match res {
            Ok(()) => {
                if u.skip_iocp_on_success {
                    if let Some(ref port) = self.port {
                        let _ = port.post(WAKE_JOURNAL_BASE | (unit as usize), 0, 0);
                    }
                } else {
                    u.retiring_arms.push(PendingArm {
                        mode,
                        _input: input,
                        _buf: buf,
                        _ov: ov,
                    });
                }
            }
            Err(_) => {
                let code = unsafe { GetLastError().0 };
                if code == ERROR_IO_PENDING.0 {
                    u.pending_arm = Some(PendingArm {
                        mode,
                        _input: input,
                        _buf: buf,
                        _ov: ov,
                    });
                }
            }
        }
    }
}
