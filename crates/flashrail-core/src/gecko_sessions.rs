//! The tabs a Gecko browser keeps in its session file, for their addresses.
//!
//! UI Automation gives every tab's title and lets a tab be brought forward, but not its address:
//! Zen in its default layout exposes no address field at all, and Firefox's shows only the tab
//! in front (L1TABS M10). Every Gecko browser (Firefox, Zen, Floorp, LibreWolf, Waterfox and
//! any other) writes every regular window's tabs, each with the page it shows, to
//! `sessionstore-backups\recovery.jsonlz4` in its profile while it runs (at most every 15 s,
//! `browser.sessionstore.interval`). **Private windows are never written there**, so an address
//! read from it is one the browser keeps on disk anyway.
//!
//! **Found by layout, not by name**: a profile is a folder a `profiles.ini` lists, in a folder
//! directly in the roaming application data folder or one level below it ([`profiles_on_disk`]).
//! Chromium browsers keep their open tabs in `Sessions\Session_*`, but hold that file with no
//! sharing while they run (measured 2026-11-22 on a scratch Edge: twenty opens with full
//! sharing over 10 s and a copy all refused), so a Chromium window keeps its address field.
//!
//! The file is read, never written, and only while a Gecko window is being read for its tabs.
//! It is streamed: the LZ4 block is decoded through a 64 KB window into the JSON reader, which
//! keeps of each tab only its title, its id and the address of the page it shows, so what is
//! held is about the size of the answer, not of the file (one here is 10.7 MB).
//!
//! A tab whose UI Automation id is a saved tab's id (Zen's sync id) takes that tab's address
//! when the title agrees too (a tab not loaded yet is called by its address). The rest are
//! matched by title: the window to the saved window holding more than half of its titles, only
//! when no other saved window holds as many, then each tab to the first saved tab of that
//! window with its title not taken already, in order. A tab with no match (a page changed since
//! the last save, a private window's tab) gets no address.

use std::collections::HashMap;
use std::io::{BufRead, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

/// Where a profile keeps its running session, below the profile's own folder.
pub const RECOVERY: &str = r"sessionstore-backups\recovery.jsonlz4";

/// Larger than this is not a session file: what the header claims is not trusted further.
const MOST: u64 = 1 << 30;

/// One saved tab: what it is called, the address of the page it shows, and the id the browser
/// keeps it by (Zen's `zenSyncId`), when it has one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedTab {
    pub title: String,
    pub address: String,
    pub id: Option<String>,
}

/// The regular windows a session file holds, each its tabs in order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Saved {
    pub windows: Vec<Vec<SavedTab>>,
}

/// The session file of `profile` (a profile's own folder), read; `None` when there is none or
/// it is not one.
pub fn read(profile: &Path) -> Option<Saved> {
    read_file(&session_file(profile)?.0)
}

/// A `mozLz40` stream, read.
pub fn parse(input: impl BufRead) -> Option<Saved> {
    let decoded = MozLz4::new(input).ok()?;
    let file: File =
        serde_json::from_reader(std::io::BufReader::with_capacity(64 * 1024, decoded)).ok()?;
    Some(Saved {
        windows: file
            .windows
            .into_iter()
            .map(|window| window.tabs.0)
            .collect(),
    })
}

/// One window's tabs with the addresses its session file gave them.
#[derive(Debug)]
pub struct Addressed {
    pub tabs: Vec<crate::uia::Tab>,
    /// The tabs the file did not answer that keep their address field's address (the tab in
    /// front, its page opened since the browser last saved): each is shown only once the
    /// browser's history vouches for it ([`crate::uia::vouched`]).
    pub to_vouch: Vec<usize>,
}

/// The addresses of `tabs` (one window's, as UI Automation read them, in order) from the saved
/// windows of `saved`: `Ok` with each matched tab given its saved tab's address, the tab in
/// front that the file does not answer keeping its address field's for the history to vouch
/// for (L1PASSB M10: the session file is written at most every 15 s, and the newest tab is the
/// one most looked for), and every other tab none; or `Err` with `tabs` as they came when no
/// tab of the window is in any session file (a browser with none, a private window), for the
/// address field to answer instead.
pub fn addressed(
    mut tabs: Vec<crate::uia::Tab>,
    saved: &[Arc<Saved>],
) -> Result<Addressed, Vec<crate::uia::Tab>> {
    let mut found: Vec<Option<String>> = vec![None; tabs.len()];
    let mut any = false;

    // By id first: one id names one tab in every window.
    for (tab, found) in tabs.iter().zip(found.iter_mut()) {
        if tab.id.is_empty() {
            continue;
        }
        let saved_tab = saved
            .iter()
            .flat_map(|one| one.windows.iter().flatten())
            .find(|saved| saved.id.as_deref() == Some(tab.id.as_str()));
        if let Some(saved_tab) = saved_tab.filter(|saved| agrees(&tab.title, saved)) {
            any = true;
            *found = Some(saved_tab.address.clone());
        }
    }

    // The rest by title, within the one saved window that holds most of them.
    let titles: Vec<&str> = tabs.iter().map(|tab| tab.title.as_str()).collect();
    if let Some(window) = matched(&titles, saved) {
        any = true;
        let mut taken = vec![false; window.len()];
        for (tab, found) in tabs.iter().zip(found.iter_mut()) {
            if found.is_some() {
                continue;
            }
            let hit = window
                .iter()
                .enumerate()
                .find(|(at, saved)| !taken[*at] && saved.title == tab.title);
            if let Some((at, saved)) = hit {
                taken[at] = true;
                *found = Some(saved.address.clone());
            }
        }
    }

    if !any {
        return Err(tabs);
    }
    let mut to_vouch = Vec::new();
    for (at, (tab, found)) in tabs.iter_mut().zip(found).enumerate() {
        match found {
            Some(address) => tab.address = Some(address).filter(|address| shown(address)),
            // The field's address, which only the tab in front carries.
            None if tab.active && tab.address.is_some() => to_vouch.push(at),
            None => tab.address = None,
        }
    }
    Ok(Addressed { tabs, to_vouch })
}

/// Whether a tab UI Automation calls `title` still shows the page saved for it: the saved title,
/// or, for a tab not loaded yet (which the strip calls by its address), a tail of its address.
fn agrees(title: &str, saved: &SavedTab) -> bool {
    title == saved.title || (title.len() >= 8 && saved.address.ends_with(title))
}

/// The saved window holding more than half of `titles`, counting each saved title once, when
/// no other holds as many.
fn matched<'a>(titles: &[&str], saved: &'a [Arc<Saved>]) -> Option<&'a [SavedTab]> {
    if titles.is_empty() {
        return None;
    }
    let mut best: Option<(usize, &'a [SavedTab])> = None;
    let mut tied = false;
    for window in saved.iter().flat_map(|one| one.windows.iter()) {
        let held = shared(titles, window);
        match best {
            Some((most, _)) if held < most => {}
            Some((most, _)) if held == most => tied = true,
            _ => {
                best = Some((held, window));
                tied = false;
            }
        }
    }
    let (held, window) = best?;
    (!tied && held * 2 > titles.len()).then_some(window)
}

/// How many of `titles` a saved window holds, each saved tab counted once.
fn shared(titles: &[&str], window: &[SavedTab]) -> usize {
    let mut left: HashMap<&str, usize> = HashMap::new();
    for tab in window {
        *left.entry(tab.title.as_str()).or_default() += 1;
    }
    titles
        .iter()
        .filter(|title| match left.get_mut(**title) {
            Some(count) if *count > 0 => {
                *count -= 1;
                true
            }
            _ => false,
        })
        .count()
}

/// Whether an address is one a tab's row shows: a page on the web or on disk, as a browser's
/// history holds them. The browser's own pages (`about:`, `moz-extension:`), `data:` and
/// `blob:` addresses are not.
fn shown(address: &str) -> bool {
    ["https://", "http://", "file://", "ftp://"]
        .iter()
        .any(|scheme| {
            address.len() > scheme.len() && address[..scheme.len()].eq_ignore_ascii_case(scheme)
        })
}

/// Where a profile keeps the session before the one being written: Firefox moves
/// [`RECOVERY`] here before it renames the new one in, so for a moment this is the only one.
pub const RECOVERY_BACKUP: &str = r"sessionstore-backups\recovery.baklz4";

/// The session file a profile's tabs are read from, with its length and write time:
/// [`RECOVERY`], or [`RECOVERY_BACKUP`] in the moment the browser is replacing it; `None` when
/// it has neither.
pub fn session_file(profile: &Path) -> Option<(PathBuf, Stamp)> {
    [RECOVERY, RECOVERY_BACKUP].iter().find_map(|name| {
        let file = profile.join(name);
        let meta = std::fs::metadata(&file)
            .ok()
            .filter(|meta| meta.is_file())?;
        let stamp = (meta.len(), meta.modified().ok());
        Some((file, stamp))
    })
}

/// A session file's length and write time when it was read.
pub type Stamp = (u64, Option<SystemTime>);

/// Whether one of `browsers` (the processes of the Gecko windows being read) is running on
/// `profile`: one of them has its `parent.lock` open.
///
/// Gecko opens `parent.lock` with no sharing for as long as it runs, creating it afresh
/// (`CREATE_ALWAYS`) at its start, and never deletes it: it keeps its write time to notice a
/// crash at start (`nsProfileLock.cpp`). Asked without opening the file for its data: the file is
/// opened for its attributes only, which takes no part in sharing, so a browser starting at that
/// moment still gets its lock, and Windows is asked which processes have the file open
/// (`FileProcessIdsUsingFileInformation`). Opening it with no sharing to see whether that is
/// refused would refuse the browser instead, were it starting then.
///
/// **Windows lists every process with a handle open, attribute-only handles too** once any other
/// handle is open (CB1 M5, measured): this process's own while two of these questions overlap,
/// and any other's that looks at the file (a second Flashrail, Explorer, a scanner). So only the
/// windows' own processes count, and never this one. Where the file system does not answer
/// (CB1 m3), the profile counts only when its `parent.lock` was written as one of those
/// processes started ([`STARTED_BEFORE`] before it to [`STARTED_AFTER`] after it): the lock is
/// then that window's own browser's, whatever the age of its session file (CB1B m1: Gecko saves
/// its session only after a change, an idle one once an hour, and a browser closed a moment ago
/// leaves its lock and a fresh session file behind).
pub fn running(profile: &Path, browsers: &[u32]) -> bool {
    let clocks = ShareClocks::default();
    let unstopped = crate::threads::Stop::default();
    running_with(profile, browsers, &mut Skews::new(&clocks, &unstopped))
}

/// What each share's server said of its clock in one read, so a server is asked once a read
/// however many profiles live on it (CB2B m5): its lead over this PC in ms, or `None` when it
/// did not say within [`SKEW_WAIT`]; asked through `clocks`, the wait ending at `stop`.
struct Skews<'a> {
    said: std::collections::HashMap<String, Option<i64>>,
    clocks: &'a ShareClocks,
    stop: &'a crate::threads::Stop,
}

/// How long a share's server is waited for to say its time of day, on a thread of its own:
/// past it the skew is unknown, and a lock read by its write time alone counts as not running.
const SKEW_WAIT: std::time::Duration = std::time::Duration::from_millis(500);

impl<'a> Skews<'a> {
    fn new(clocks: &'a ShareClocks, stop: &'a crate::threads::Stop) -> Self {
        Self {
            said: std::collections::HashMap::new(),
            clocks,
            stop,
        }
    }

    /// How far the clock of the volume `path` is on runs ahead of this PC's: 0 for a local
    /// volume, a share's server asked once ([`ShareClocks::ahead`]); `None` when it did not say.
    fn of(&mut self, path: &Path) -> Option<i64> {
        let Some(server) = share_server(path) else {
            return Some(0);
        };
        let (clocks, stop) = (self.clocks, self.stop);
        *self
            .said
            .entry(server)
            .or_insert_with_key(|server| clocks.ahead(server, SKEW_WAIT, stop))
    }
}

/// Each share server's clock as its server last said it, kept by the tab reads for as long as
/// they live (CB3 m1): **one call in flight a server**, which every read joins, its answer used
/// for the rest of the summon ([`ShareClocks::forget`] at its end keeps a call still in flight).
/// A server that answers SMB but not the server service's RPC holds that one thread for the
/// RPC's own timeout, however many summons ask meanwhile; nothing can wake the RPC itself.
pub struct ShareClocks {
    servers: std::sync::Mutex<std::collections::HashMap<String, Arc<Asked>>>,
    /// What asks a server: [`server_ahead_ms`], or a case's stand-in.
    ask: Arc<dyn Fn(&str) -> Option<i64> + Send + Sync>,
}

impl Default for ShareClocks {
    fn default() -> Self {
        Self::asking_with(Arc::new(server_ahead_ms))
    }
}

/// One server's call: its answer once it came.
#[derive(Default)]
struct Asked {
    answer: std::sync::Mutex<Option<Option<i64>>>,
    came: std::sync::Condvar,
}

impl ShareClocks {
    /// Servers asked with `ask`, for a case that stands in for one.
    pub fn asking_with(ask: Arc<dyn Fn(&str) -> Option<i64> + Send + Sync>) -> Self {
        Self {
            servers: std::sync::Mutex::default(),
            ask,
        }
    }

    /// How far `server`'s clock runs ahead of this PC's ([`server_ahead_ms`]): its answer this
    /// summon, or the call in flight joined, or one begun on a thread of its own, waited for at
    /// most `wait` and no longer once `stop` is raised; `None` past those.
    pub fn ahead(
        &self,
        server: &str,
        wait: std::time::Duration,
        stop: &crate::threads::Stop,
    ) -> Option<i64> {
        let (asked, begin) = {
            let mut servers = self.servers.lock().unwrap_or_else(|p| p.into_inner());
            match servers.get(server) {
                Some(asked) => (Arc::clone(asked), false),
                None => {
                    let asked = Arc::new(Asked::default());
                    servers.insert(server.to_string(), Arc::clone(&asked));
                    (asked, true)
                }
            }
        };
        if begin {
            let (into, name, ask) = (
                Arc::clone(&asked),
                server.to_string(),
                Arc::clone(&self.ask),
            );
            let begun = crate::threads::abandonable(stop, "flashrail-share-clock", move || {
                let said = ask(&name);
                *into.answer.lock().unwrap_or_else(|p| p.into_inner()) = Some(said);
                into.came.notify_all();
            });
            if begun.is_err() {
                self.servers
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .remove(server);
                return None;
            }
        }
        let until = std::time::Instant::now() + wait;
        let mut answer = asked.answer.lock().unwrap_or_else(|p| p.into_inner());
        loop {
            if let Some(said) = *answer {
                return said;
            }
            let left = until.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() || stop.requested() {
                return None;
            }
            // A stop is checked at least every 20 ms.
            answer = asked
                .came
                .wait_timeout(answer, left.min(std::time::Duration::from_millis(20)))
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
    }

    /// The summon ended: every answer is forgotten, a call still in flight kept for the next
    /// summon's reads to join.
    pub fn forget(&self) {
        self.servers
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|_, asked| {
                asked
                    .answer
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .is_none()
            });
    }

    /// How many servers are held, answered or in flight, for a case.
    #[cfg(test)]
    fn held(&self) -> usize {
        self.servers.lock().unwrap_or_else(|p| p.into_inner()).len()
    }
}

/// [`running`], each share's clock read through `skews`.
fn running_with(profile: &Path, browsers: &[u32], skews: &mut Skews) -> bool {
    let lock = holders(profile);
    // The lock's write time is the volume's clock, the processes' start this PC's: on a share,
    // the server's clock is read and the write time taken back to this PC's (CB2 m8). A server
    // that does not say leaves the write time unread, so the lock counts only when Windows says
    // a window's process holds it.
    let written = (lock == Lock::Unanswered)
        .then(|| {
            let written = std::fs::metadata(profile.join("parent.lock"))
                .and_then(|meta| meta.modified())
                .ok()?;
            Some(on_this_clock(written, skews.of(profile)?))
        })
        .flatten();
    decided(browsers, lock, written, &process_started)
}

/// `time`, read off a volume whose clock runs `ahead_ms` ahead of this PC's (behind: negative),
/// as this PC's clock has it.
fn on_this_clock(time: SystemTime, ahead_ms: i64) -> SystemTime {
    let by = std::time::Duration::from_millis(ahead_ms.unsigned_abs());
    if ahead_ms >= 0 {
        time.checked_sub(by).unwrap_or(time)
    } else {
        time.checked_add(by).unwrap_or(time)
    }
}

/// The server of a share `path` is on: `\\server\share\...`, `\\?\UNC\server\share\...`, or a
/// drive letter Windows maps to a share; `None` for a local volume.
fn share_server(path: &Path) -> Option<String> {
    let text = path.to_string_lossy();
    let unc = text
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| {
            text.strip_prefix(r"\\")
                .filter(|rest| !rest.starts_with(r"?\"))
        })
        .map(str::to_string)
        .or_else(|| mapped_share(&text))?;
    let server = unc.trim_start_matches('\\').split('\\').next()?;
    (!server.is_empty()).then(|| server.to_string())
}

/// The share a mapped drive letter at the start of `path` stands for, without its leading `\\`.
#[cfg(windows)]
fn mapped_share(path: &str) -> Option<String> {
    #[link(name = "mpr")]
    unsafe extern "system" {
        fn WNetGetConnectionW(local: *const u16, remote: *mut u16, length: *mut u32) -> u32;
    }
    let drive = path.get(..2).filter(|drive| drive.ends_with(':'))?;
    let local: Vec<u16> = drive.encode_utf16().chain([0]).collect();
    let mut remote = vec![0u16; 1024];
    let mut length = remote.len() as u32;
    // SAFETY: `local` is a terminated string, `remote` a buffer of `length` units.
    let answered = unsafe { WNetGetConnectionW(local.as_ptr(), remote.as_mut_ptr(), &mut length) };
    if answered != 0 {
        return None;
    }
    let end = remote
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(remote.len());
    let name = String::from_utf16_lossy(&remote[..end]);
    name.strip_prefix(r"\\").map(str::to_string)
}

#[cfg(not(windows))]
fn mapped_share(_path: &str) -> Option<String> {
    None
}

/// How far `server`'s clock runs ahead of this PC's, in ms: its time of day as the server says it
/// (`NetRemoteTOD`), less this PC's; `None` for a server that does not say.
#[cfg(windows)]
fn server_ahead_ms(server: &str) -> Option<i64> {
    #[repr(C)]
    struct TimeOfDay {
        elapsed: u32,
        msecs: u32,
        hours: u32,
        mins: u32,
        secs: u32,
        hunds: u32,
        timezone: i32,
        tinterval: u32,
        day: u32,
        month: u32,
        year: u32,
        weekday: u32,
    }
    #[link(name = "netapi32")]
    unsafe extern "system" {
        fn NetRemoteTOD(server: *const u16, buffer: *mut *mut u8) -> u32;
        fn NetApiBufferFree(buffer: *mut core::ffi::c_void) -> u32;
    }
    let name: Vec<u16> = format!(r"\\{server}").encode_utf16().chain([0]).collect();
    let mut buffer: *mut u8 = std::ptr::null_mut();
    // SAFETY: `name` is a terminated string; the buffer the call allocates is read once and
    // freed with the call's own free on the way out.
    unsafe {
        let asked = NetRemoteTOD(name.as_ptr(), &mut buffer);
        if asked != 0 || buffer.is_null() {
            return None;
        }
        let told = &*(buffer as *const TimeOfDay);
        let theirs = i64::from(told.elapsed) * 1000 + i64::from(told.hunds) * 10;
        let _ = NetApiBufferFree(buffer.cast());
        let ours = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .ok()?
            .as_millis() as i64;
        Some(theirs - ours)
    }
}

#[cfg(not(windows))]
fn server_ahead_ms(_server: &str) -> Option<i64> {
    None
}

/// What Windows says of a profile's `parent.lock`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Lock {
    /// There is none.
    Absent,
    /// The file system would not say who has it open.
    Unanswered,
    /// The processes that have it open, this one's handles included.
    Held(Vec<u32>),
}

/// How long before a browser's process started its `parent.lock` may have been written and still
/// be its own: the two clocks' rounding.
const STARTED_BEFORE: std::time::Duration = std::time::Duration::from_secs(1);

/// How long after a browser's process started it writes its `parent.lock` at the most: a slow
/// start on a busy machine.
const STARTED_AFTER: std::time::Duration = std::time::Duration::from_secs(60);

/// [`running`], from what Windows said of the lock, when the lock was last written
/// (`lock_written`), and when each process started (`started`).
fn decided(
    browsers: &[u32],
    lock: Lock,
    lock_written: Option<SystemTime>,
    started: &dyn Fn(u32) -> Option<SystemTime>,
) -> bool {
    match lock {
        Lock::Absent => false,
        Lock::Held(ids) => {
            let own = std::process::id();
            ids.iter().any(|id| *id != own && browsers.contains(id))
        }
        Lock::Unanswered => lock_written.is_some_and(|written| {
            browsers.iter().any(|id| {
                started(*id).is_some_and(|start| {
                    written + STARTED_BEFORE >= start && written <= start + STARTED_AFTER
                })
            })
        }),
    }
}

/// When process `id` started; `None` when it cannot be asked.
#[cfg(windows)]
fn process_started(id: u32) -> Option<SystemTime> {
    use windows::Win32::Foundation::{CloseHandle, FILETIME};
    use windows::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    // SAFETY: the handle comes from the call and is closed on every way out; the times are
    // owned and as large as the call writes.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, id).ok()?;
        let (mut created, mut exited, mut kernel, mut user) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        let asked = GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user);
        let _ = CloseHandle(process);
        asked.ok()?;
        let ticks = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
        // 100 ns ticks since 1601.
        let since_1970 = ticks.checked_sub(116_444_736_000_000_000)?;
        Some(SystemTime::UNIX_EPOCH + std::time::Duration::from_nanos(since_1970 * 100))
    }
}

#[cfg(not(windows))]
fn process_started(_id: u32) -> Option<SystemTime> {
    None
}

/// Who has `profile`'s `parent.lock` open.
#[cfg(windows)]
fn holders(profile: &Path) -> Lock {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;

    #[repr(C)]
    struct IoStatus {
        status: isize,
        information: usize,
    }

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtQueryInformationFile(
            file: *mut core::ffi::c_void,
            status: *mut IoStatus,
            info: *mut core::ffi::c_void,
            length: u32,
            class: u32,
        ) -> i32;
    }
    const FILE_READ_ATTRIBUTES: u32 = 0x80;
    const FILE_SHARE_ALL: u32 = 0x7;
    const FILE_PROCESS_IDS_USING_FILE_INFORMATION: u32 = 47;

    let Ok(lock) = std::fs::File::options()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_ALL)
        .open(profile.join("parent.lock"))
    else {
        return Lock::Absent;
    };
    // A count, then the process ids; room for 64, more than ever hold one profile's lock.
    let mut ids = [0usize; 65];
    let mut status = IoStatus {
        status: 0,
        information: 0,
    };
    // SAFETY: the handle is live for the call, and the buffer and the status block are owned
    // and as large as said.
    let failed = unsafe {
        NtQueryInformationFile(
            lock.as_raw_handle(),
            &mut status,
            ids.as_mut_ptr().cast(),
            std::mem::size_of_val(&ids) as u32,
            FILE_PROCESS_IDS_USING_FILE_INFORMATION,
        )
    } < 0;
    if failed {
        return Lock::Unanswered;
    }
    let count = (ids[0] & 0xffff_ffff).min(64);
    Lock::Held(ids[1..=count].iter().map(|id| *id as u32).collect())
}

/// Elsewhere a lock is a file, and who holds it is not asked.
#[cfg(not(windows))]
fn holders(profile: &Path) -> Lock {
    if profile.join("parent.lock").exists() || profile.join(".parentlock").exists() {
        Lock::Unanswered
    } else {
        Lock::Absent
    }
}

/// The session files of a browser's profiles, each read once until it changes: by its folder,
/// the file read, its length and write time, and what it held. Let go with
/// [`Sessions::forget`] when a summon ends, so nothing is held at rest.
///
/// **No lock is held across a read** (L1PASSB M1): `forget` runs on the summon's way in and
/// out, on the interface thread, and a session file is megabytes to parse, or a read of a
/// share. What is held is looked up under the map's lock, the file read and parsed with none,
/// and put in only when no `forget` came in between (a generation counter); a read in flight
/// when `forget` came keeps its answer to itself. Two windows of one browser read together
/// still share one read: each profile has a gate of its own that a second reader waits at,
/// which `forget` never takes.
#[derive(Default)]
pub struct Sessions {
    held: Mutex<Kept>,
    gates: Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>,
}

#[derive(Default)]
struct Kept {
    generation: u64,
    files: HashMap<PathBuf, (PathBuf, Stamp, Arc<Saved>)>,
}

impl Sessions {
    /// What the session files of `profiles` (profile folders) hold now, each read again only
    /// when it changed since it was last read.
    pub fn of(&self, profiles: &[PathBuf]) -> Vec<Arc<Saved>> {
        self.of_with(profiles, &read_file, &session_file)
    }

    /// [`Sessions::of`], each file's read given up (that file answering nothing) within one read
    /// of 64 KB once `allows` says no: a tab read's deadline ([`crate::uia::Deadline`]).
    pub fn of_until(&self, profiles: &[PathBuf], allows: &dyn Fn() -> bool) -> Vec<Arc<Saved>> {
        let reader = |file: &Path| -> Option<Saved> {
            let file = std::fs::File::open(file).ok()?;
            parse(std::io::BufReader::with_capacity(
                64 * 1024,
                While {
                    inner: file,
                    allows,
                },
            ))
        };
        self.of_with(profiles, &reader, &session_file)
    }

    /// [`Sessions::of`], reading each file with `reader` and finding it with `found`.
    pub fn of_with(
        &self,
        profiles: &[PathBuf],
        reader: &dyn Fn(&Path) -> Option<Saved>,
        found: &dyn Fn(&Path) -> Option<(PathBuf, Stamp)>,
    ) -> Vec<Arc<Saved>> {
        let mut out = Vec::new();
        for profile in profiles {
            let gate = Arc::clone(
                self.gates
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .entry(profile.clone())
                    .or_default(),
            );
            let _reading = gate.lock().unwrap_or_else(|p| p.into_inner());
            let Some((file, stamp)) = found(profile) else {
                self.kept().files.remove(profile);
                continue;
            };
            let generation = {
                let kept = self.kept();
                match kept.files.get(profile) {
                    Some((was, then, saved)) if *was == file && *then == stamp => {
                        out.push(Arc::clone(saved));
                        continue;
                    }
                    _ => kept.generation,
                }
            };
            let read = reader(&file).map(Arc::new);
            let mut kept = self.kept();
            if kept.generation != generation {
                // A forget came during the read: it answers this read only.
                if let Some(saved) = read {
                    out.push(saved);
                }
                continue;
            }
            match read {
                Some(saved) => {
                    kept.files
                        .insert(profile.clone(), (file, stamp, Arc::clone(&saved)));
                    out.push(saved);
                }
                None => {
                    kept.files.remove(profile);
                }
            }
        }
        out
    }

    fn kept(&self) -> std::sync::MutexGuard<'_, Kept> {
        self.held.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Everything read is let go, without waiting for a read in flight.
    pub fn forget(&self) {
        let mut kept = self.kept();
        kept.generation += 1;
        kept.files = HashMap::new();
        drop(kept);
        *self.gates.lock().unwrap_or_else(|p| p.into_inner()) = HashMap::new();
    }

    /// How many session files are held.
    pub fn held(&self) -> usize {
        self.kept().files.len()
    }
}

/// A reader that refuses to read once `allows` says no.
struct While<'a, R> {
    inner: R,
    allows: &'a dyn Fn() -> bool,
}

impl<R: Read> Read for While<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if !(self.allows)() {
            return Err(std::io::Error::other("the read was given up"));
        }
        self.inner.read(buf)
    }
}

/// The session file at `file`, read.
fn read_file(file: &Path) -> Option<Saved> {
    let file = std::fs::File::open(file).ok()?;
    parse(std::io::BufReader::with_capacity(64 * 1024, file))
}

/// Every Gecko profile folder on this machine that one of `browsers` (the processes of the
/// Gecko windows being read) is running on ([`running`]), found by layout: each folder a
/// `profiles.ini` lists, for a `profiles.ini` in a folder directly in the roaming application
/// data folder (`zen`, `librewolf`) or one level below it (`Mozilla\Firefox`, `Floorp\Floorp`),
/// whatever the browser is called. A profile a crash or a power loss left keeps its last
/// session file, whose windows could match a live browser's: it is not read. A share's clock is
/// asked through `clocks`, its wait ending at `stop` (CB3 m1).
pub fn profiles_on_disk(
    browsers: &[u32],
    clocks: &ShareClocks,
    stop: &crate::threads::Stop,
) -> Vec<PathBuf> {
    let mut skews = Skews::new(clocks, stop);
    std::env::var_os("APPDATA")
        .map(|roaming| profiles_below(Path::new(&roaming)))
        .unwrap_or_default()
        .into_iter()
        .filter(|profile| running_with(profile, browsers, &mut skews))
        .collect()
}

/// [`profiles_on_disk`] below `roaming`.
pub fn profiles_below(roaming: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let folders = |path: &Path| -> Vec<PathBuf> {
        std::fs::read_dir(path)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .map(|entry| entry.path())
            .collect()
    };
    for first in folders(roaming) {
        for base in std::iter::once(first.clone()).chain(folders(&first)) {
            let Ok(ini) = std::fs::read_to_string(base.join("profiles.ini")) else {
                continue;
            };
            out.extend(listed(&base, &ini));
        }
    }
    out
}

/// The profile folders a `profiles.ini` in `base` lists: each `[Profile..]` section's `Path`,
/// below `base` when `IsRelative=1`.
fn listed(base: &Path, ini: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut section = String::new();
    let (mut path, mut relative) = (None::<String>, true);
    let mut close = |section: &str, path: &mut Option<String>, relative: bool| {
        if section.starts_with("Profile") {
            if let Some(path) = path.take() {
                let path = path.replace('/', "\\");
                out.push(if relative {
                    base.join(path)
                } else {
                    PathBuf::from(path)
                });
            }
        }
        *path = None;
    };
    for line in ini.lines().map(str::trim) {
        if let Some(name) = line
            .strip_prefix('[')
            .and_then(|line| line.strip_suffix(']'))
        {
            close(&section, &mut path, relative);
            section = name.to_string();
            relative = true;
        } else if let Some(value) = line.strip_prefix("Path=") {
            path = Some(value.to_string());
        } else if let Some(value) = line.strip_prefix("IsRelative=") {
            relative = value.trim() != "0";
        }
    }
    close(&section, &mut path, relative);
    out
}

// ------------------------------------------------------------------ the file

#[derive(serde::Deserialize)]
struct File {
    #[serde(default)]
    windows: Vec<Window>,
}

#[derive(serde::Deserialize)]
struct Window {
    #[serde(default)]
    tabs: Tabs,
}

/// A window's tabs, each kept as the page it shows as it is read: a tab's back and forward
/// pages are held only until the tab's own object ends.
#[derive(Default)]
struct Tabs(Vec<SavedTab>);

impl<'de> serde::Deserialize<'de> for Tabs {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Each;
        impl<'de> serde::de::Visitor<'de> for Each {
            type Value = Tabs;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a list of tabs")
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Tabs, A::Error> {
                let mut tabs = Vec::new();
                while let Some(tab) = seq.next_element::<Tab>()? {
                    if let Some(shown) = tab.shown() {
                        tabs.push(shown);
                    }
                }
                Ok(Tabs(tabs))
            }
        }
        deserializer.deserialize_seq(Each)
    }
}

#[derive(serde::Deserialize)]
struct Tab {
    #[serde(default)]
    entries: Vec<Entry>,
    /// Which of `entries` is shown, counting from one.
    #[serde(default)]
    index: Option<usize>,
    /// Zen's own id for the tab, which its tab element carries as its UI Automation id.
    #[serde(default, rename = "zenSyncId")]
    sync_id: Option<String>,
}

#[derive(serde::Deserialize)]
struct Entry {
    #[serde(default)]
    url: String,
    #[serde(default)]
    title: Option<String>,
}

impl Tab {
    /// The page the tab shows: the entry its index names, or its last; a page with no title
    /// is called by its address, as the tab strip calls it.
    fn shown(self) -> Option<SavedTab> {
        let at = self
            .index
            .and_then(|index| index.checked_sub(1))
            .filter(|at| *at < self.entries.len())
            .unwrap_or(self.entries.len().checked_sub(1)?);
        let entry = self.entries.into_iter().nth(at)?;
        let title = entry
            .title
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| entry.url.clone());
        Some(SavedTab {
            title,
            address: entry.url,
            id: self.sync_id.filter(|id| !id.is_empty()),
        })
    }
}

// ------------------------------------------------------------- mozLz4 stream

/// How far back an LZ4 match may reach, and so how much decoded text is kept.
const WINDOW: usize = 64 * 1024;

/// The most produced in one step, so a long run of literals or a long match never holds more.
const STEP: usize = 32 * 1024;

/// A `mozLz40` file decoded as it is read: the 8-byte magic, the decoded length, then one LZ4
/// block. Holds the last [`WINDOW`] bytes decoded and at most a [`STEP`] beyond them.
pub struct MozLz4<R> {
    input: R,
    /// Decoded bytes: the window behind `at`, and what is not handed out yet.
    out: Vec<u8>,
    at: usize,
    /// Bytes still to be decoded.
    left: u64,
    state: State,
}

enum State {
    Token,
    Literals { left: usize, nibble: u8 },
    Match { offset: usize, left: usize },
    Done,
}

impl<R: BufRead> MozLz4<R> {
    /// The stream after its header, or an error when it is not a `mozLz40` file.
    pub fn new(mut input: R) -> std::io::Result<Self> {
        let mut header = [0u8; 12];
        input.read_exact(&mut header)?;
        if &header[..8] != b"mozLz40\0" {
            return Err(bad("not a mozLz40 file"));
        }
        let left = u64::from(u32::from_le_bytes([
            header[8], header[9], header[10], header[11],
        ]));
        if left > MOST {
            return Err(bad("a session file larger than any"));
        }
        Ok(Self {
            input,
            out: Vec::with_capacity(2 * WINDOW + STEP),
            at: 0,
            left,
            state: if left == 0 { State::Done } else { State::Token },
        })
    }

    fn byte(&mut self) -> std::io::Result<u8> {
        let mut one = [0u8; 1];
        self.input.read_exact(&mut one)?;
        Ok(one[0])
    }

    /// A length's extra bytes: each 255 says another follows.
    fn length(&mut self) -> std::io::Result<usize> {
        let mut total = 0usize;
        loop {
            let more = self.byte()?;
            total = total
                .checked_add(usize::from(more))
                .ok_or_else(|| bad("a length past any file"))?;
            if more != 255 {
                return Ok(total);
            }
        }
    }

    fn produced(&mut self, count: usize) -> std::io::Result<()> {
        self.left = self
            .left
            .checked_sub(count as u64)
            .ok_or_else(|| bad("more than the header said"))?;
        Ok(())
    }

    /// Decodes one step: a token, up to a [`STEP`] of literals, or up to a [`STEP`] of a match.
    fn step(&mut self) -> std::io::Result<()> {
        match self.state {
            State::Done => {}
            State::Token => {
                let token = self.byte()?;
                let mut left = usize::from(token >> 4);
                if left == 15 {
                    left += self.length()?;
                }
                self.state = State::Literals {
                    left,
                    nibble: token & 15,
                };
            }
            State::Literals { left, nibble } if left > 0 => {
                let count = left.min(STEP);
                let start = self.out.len();
                self.out.resize(start + count, 0);
                self.input.read_exact(&mut self.out[start..])?;
                self.produced(count)?;
                self.state = State::Literals {
                    left: left - count,
                    nibble,
                };
            }
            State::Literals { nibble, .. } => {
                // The block's last sequence is literals alone: it ends where the length does.
                if self.left == 0 {
                    self.state = State::Done;
                    return Ok(());
                }
                let offset = usize::from(u16::from_le_bytes([self.byte()?, self.byte()?]));
                if offset == 0 || offset > self.out.len() {
                    return Err(bad("a match before the start"));
                }
                let mut left = usize::from(nibble);
                if left == 15 {
                    left += self.length()?;
                }
                self.state = State::Match {
                    offset,
                    left: left + 4,
                };
            }
            State::Match { offset, left } => {
                let count = left.min(STEP);
                self.produced(count)?;
                // Byte by byte: a match may overlap what it is making (an offset of 1 repeats
                // one byte).
                for _ in 0..count {
                    let byte = self.out[self.out.len() - offset];
                    self.out.push(byte);
                }
                self.state = if left == count {
                    State::Token
                } else {
                    State::Match {
                        offset,
                        left: left - count,
                    }
                };
            }
        }
        Ok(())
    }
}

impl<R: BufRead> Read for MozLz4<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        while self.at == self.out.len() {
            if matches!(self.state, State::Done) {
                return Ok(0);
            }
            // What is handed out and further back than any match reaches is let go.
            if self.out.len() > 2 * WINDOW {
                let cut = self.out.len() - WINDOW;
                self.out.drain(..cut);
                self.at -= cut;
            }
            self.step()?;
        }
        let count = buf.len().min(self.out.len() - self.at);
        buf[..count].copy_from_slice(&self.out[self.at..self.at + count]);
        self.at += count;
        Ok(count)
    }
}

fn bad(what: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, what.to_string())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A test-only LZ4 block compressor: greedy, with a table of four-byte sequences, enough
    /// to make literal runs, short and long matches and overlapping ones.
    pub(crate) fn compressed(data: &[u8]) -> Vec<u8> {
        let mut out = b"mozLz40\0".to_vec();
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        let mut table: HashMap<[u8; 4], usize> = HashMap::new();
        let (mut at, mut anchor) = (0usize, 0usize);
        let length = |out: &mut Vec<u8>, mut rest: usize| {
            while rest >= 255 {
                out.push(255);
                rest -= 255;
            }
            out.push(rest as u8);
        };
        // The last five bytes are always literals, as LZ4 requires.
        while at + 12 <= data.len() {
            let key = [data[at], data[at + 1], data[at + 2], data[at + 3]];
            let candidate = table.insert(key, at);
            match candidate.filter(|from| at - from <= 65_535) {
                Some(from) => {
                    let mut len = 4;
                    while at + len < data.len() - 5 && data[from + len] == data[at + len] {
                        len += 1;
                    }
                    let literals = at - anchor;
                    let token = ((literals.min(15) as u8) << 4) | ((len - 4).min(15) as u8);
                    out.push(token);
                    if literals >= 15 {
                        length(&mut out, literals - 15);
                    }
                    out.extend_from_slice(&data[anchor..at]);
                    out.extend_from_slice(&((at - from) as u16).to_le_bytes());
                    if len - 4 >= 15 {
                        length(&mut out, len - 4 - 15);
                    }
                    at += len;
                    anchor = at;
                }
                None => at += 1,
            }
        }
        let literals = data.len() - anchor;
        out.push((literals.min(15) as u8) << 4);
        if literals >= 15 {
            length(&mut out, literals - 15);
        }
        out.extend_from_slice(&data[anchor..]);
        out
    }

    fn decoded(file: &[u8]) -> std::io::Result<Vec<u8>> {
        let mut out = Vec::new();
        MozLz4::new(std::io::BufReader::new(file))?.read_to_end(&mut out)?;
        Ok(out)
    }

    /// What goes in comes out: text with long repeats (matches far apart and longer than a
    /// step), a run of one byte (a match overlapping itself), and 300 KB of noise (literals
    /// longer than a step), across more than the window.
    #[test]
    fn a_stream_decodes_to_what_was_compressed() {
        let mut data = Vec::new();
        for n in 0..4000 {
            data.extend_from_slice(
                format!("{{\"url\":\"https://example.org/page/{n}\"}},").as_bytes(),
            );
        }
        data.extend(std::iter::repeat_n(b'a', 100_000));
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        for _ in 0..300_000 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            data.push(seed as u8);
        }
        data.extend_from_slice(&data[..70_000].to_vec());
        let file = compressed(&data);
        assert!(file.len() < data.len(), "the compressor made no matches");
        assert_eq!(decoded(&file).expect("decoded"), data);
    }

    /// A file that is not `mozLz40`, one cut short, and one whose match reaches before its
    /// start are refused, not decoded into nonsense.
    #[test]
    fn a_broken_stream_is_refused() {
        assert!(decoded(b"plain text, not a session file").is_err());
        let good = compressed(&b"hello hello hello hello hello hello".repeat(40));
        assert!(
            decoded(&good[..good.len() - 7]).is_err(),
            "a cut file decoded"
        );
        let mut early = b"mozLz40\0".to_vec();
        early.extend_from_slice(&40u32.to_le_bytes());
        early.extend_from_slice(&[0x10, b'x', 9, 0]);
        assert!(decoded(&early).is_err(), "a match before the start decoded");
    }

    fn session(windows: &str) -> Vec<u8> {
        compressed(
            format!(
                r#"{{"version":["sessionrestore",1],"windows":[{windows}],"_closedWindows":[]}}"#
            )
            .as_bytes(),
        )
    }

    /// Each tab is the page its index names (not its last page when it went back), a page
    /// with no title is called by its address, and everything else a tab holds is passed over:
    /// a large picture, forms, closed tabs.
    #[test]
    fn a_session_file_gives_each_tab_the_page_it_shows() {
        let picture = "A".repeat(200_000);
        let file = session(&format!(
            r#"{{"tabs":[
                {{"entries":[{{"url":"https://a.example/1","title":"One"}},{{"url":"https://a.example/2","title":"Two"}}],"index":1,"image":"data:image/png;base64,{picture}","zenSyncId":"17-a"}},
                {{"entries":[{{"url":"https://b.example/","title":""}}],"index":1,"formdata":{{"x":1}}}},
                {{"entries":[],"index":1}}
             ],"_closedTabs":[{{"state":{{"entries":[{{"url":"https://closed.example/"}}]}}}}],"selected":1}},
             {{"tabs":[{{"entries":[{{"url":"about:newtab","title":"New Tab"}}]}}]}}"#
        ));
        let saved = parse(std::io::BufReader::new(&file[..])).expect("a session");
        assert_eq!(
            saved.windows,
            vec![
                vec![
                    SavedTab {
                        title: "One".into(),
                        address: "https://a.example/1".into(),
                        id: Some("17-a".into())
                    },
                    SavedTab {
                        title: "https://b.example/".into(),
                        address: "https://b.example/".into(),
                        id: None
                    },
                ],
                vec![SavedTab {
                    title: "New Tab".into(),
                    address: "about:newtab".into(),
                    id: None
                }],
            ]
        );
    }

    fn tab(title: &str, index: usize) -> crate::uia::Tab {
        crate::uia::Tab {
            browser: "Zen".into(),
            program: None,
            window: 7,
            index,
            title: title.into(),
            active: index == 0,
            address: Some("left from the strip".into()),
            id: String::new(),
            key: String::new(),
        }
    }

    fn saved(windows: &[&[(&str, &str)]]) -> Arc<Saved> {
        Arc::new(Saved {
            windows: windows
                .iter()
                .map(|tabs| {
                    tabs.iter()
                        .map(|(title, address)| SavedTab {
                            title: (*title).into(),
                            address: (*address).into(),
                            id: None,
                        })
                        .collect()
                })
                .collect(),
        })
    }

    fn addresses(tabs: &[crate::uia::Tab]) -> Vec<Option<&str>> {
        tabs.iter().map(|tab| tab.address.as_deref()).collect()
    }

    /// A window takes the saved window holding most of its titles; two tabs with one title
    /// take that title's saved tabs in order; a browser page's address is not shown; a tab
    /// changed since the save gets none.
    #[test]
    fn a_window_takes_the_addresses_of_the_saved_window_holding_its_tabs() {
        let file = saved(&[
            &[
                ("Mail", "https://mail.example/"),
                ("News", "https://news.example/"),
            ],
            &[
                ("Docs", "https://docs.example/"),
                ("Same", "https://same.example/1"),
                ("Same", "https://same.example/2"),
                ("Settings", "about:preferences"),
            ],
        ]);
        let tabs = addressed(
            vec![
                tab("Docs", 0),
                tab("Same", 1),
                tab("Same", 2),
                tab("Settings", 3),
                tab("Changed", 4),
            ],
            &[Arc::clone(&file)],
        )
        .expect("the window matched");
        assert_eq!(
            addresses(&tabs.tabs),
            [
                Some("https://docs.example/"),
                Some("https://same.example/1"),
                Some("https://same.example/2"),
                None,
                None
            ]
        );
        assert!(
            tabs.to_vouch.is_empty(),
            "a tab the file answered is vouched for again"
        );

        // The tab in front opened since the last save: it keeps the field's address, to be
        // vouched for; a tab behind it that the file does not answer has none.
        let mut front = tab("Opened since", 0);
        front.address = Some("https://field.example/".into());
        let tabs = addressed(
            vec![
                front,
                tab("Docs", 1),
                tab("Same", 2),
                tab("Same", 3),
                tab("Gone since", 4),
            ],
            &[file],
        )
        .expect("the window matched");
        assert_eq!(
            addresses(&tabs.tabs),
            [
                Some("https://field.example/"),
                Some("https://docs.example/"),
                Some("https://same.example/1"),
                Some("https://same.example/2"),
                None
            ]
        );
        assert_eq!(tabs.to_vouch, [0]);
    }

    /// A tab whose id is a saved tab's id takes its address wherever that tab is saved, when its
    /// title is the saved one or a tail of its address (a tab not loaded yet); an id whose title
    /// moved on (the page changed since the save) takes nothing by id.
    #[test]
    fn a_tab_is_found_by_its_id_when_its_title_agrees() {
        let file = Arc::new(Saved {
            windows: vec![vec![
                SavedTab {
                    title: "Loaded".into(),
                    address: "https://loaded.example/".into(),
                    id: Some("1-a".into()),
                },
                SavedTab {
                    title: "Never loaded".into(),
                    address: "file:///C:/pages/beta.html".into(),
                    id: Some("1-b".into()),
                },
                SavedTab {
                    title: "Old page".into(),
                    address: "https://old.example/".into(),
                    id: Some("1-c".into()),
                },
            ]],
        });
        let mut tabs = vec![
            tab("Loaded", 0),
            tab("/C:/pages/beta.html", 1),
            tab("New page", 2),
        ];
        for (tab, id) in tabs.iter_mut().zip(["1-a", "1-b", "1-c"]) {
            tab.id = id.into();
        }
        let tabs = addressed(tabs, &[file]).expect("found by id").tabs;
        assert_eq!(
            addresses(&tabs),
            [
                Some("https://loaded.example/"),
                Some("file:///C:/pages/beta.html"),
                None
            ]
        );
    }

    /// No address where the match is unsure: a window whose titles the saved windows hold half
    /// of or fewer (a private window sharing one title with a saved one), and a window two saved
    /// windows hold equally, are left as they came, for the address field.
    #[test]
    fn an_unsure_match_leaves_the_window_to_its_address_field() {
        let file = saved(&[
            &[
                ("Mail", "https://mail.example/"),
                ("News", "https://news.example/"),
            ],
            &[
                ("Mail", "https://mail.example/2"),
                ("Shop", "https://shop.example/"),
            ],
        ]);
        let private = addressed(
            vec![tab("Mail", 0), tab("Private thing", 1)],
            &[Arc::clone(&file)],
        )
        .expect_err("a private window matched");
        assert_eq!(addresses(&private), [Some("left from the strip"); 2]);
        assert!(
            addressed(vec![tab("Mail", 0)], &[Arc::clone(&file)]).is_err(),
            "a tie matched"
        );
        assert!(
            addressed(vec![tab("Mail", 0)], &[]).is_err(),
            "no session file matched"
        );
        let sure = addressed(vec![tab("Mail", 0), tab("Shop", 1)], &[file]).expect("sure");
        assert_eq!(
            sure.tabs[0].address.as_deref(),
            Some("https://mail.example/2")
        );
    }

    /// A `profiles.ini` names its profiles by a path below it or a whole path, in any folder
    /// directly in the roaming folder or one below it, whatever the browser is called.
    #[test]
    fn profiles_are_found_by_their_profiles_ini() {
        let roaming = tempfile::tempdir().expect("a folder");
        let one = roaming.path().join("SomeBrowser");
        let two = roaming.path().join(r"Vendor\Other Browser");
        std::fs::create_dir_all(&one).expect("a browser folder");
        std::fs::create_dir_all(&two).expect("a browser folder");
        std::fs::create_dir_all(roaming.path().join("Unrelated")).expect("a folder");
        std::fs::write(
            one.join("profiles.ini"),
            "[General]\nStartWithLastProfile=1\n\n[Profile0]\nName=default\nIsRelative=1\nPath=Profiles/abc.default\n\n[Install4F96D1932A9F858E]\nDefault=Profiles/abc.default\n",
        )
        .expect("profiles.ini");
        std::fs::write(
            two.join("profiles.ini"),
            "[Profile1]\r\nIsRelative=0\r\nPath=D:\\Profiles\\work\r\n",
        )
        .expect("profiles.ini");
        let mut found = profiles_below(roaming.path());
        found.sort();
        assert_eq!(
            found,
            [
                one.join(r"Profiles\abc.default"),
                PathBuf::from(r"D:\Profiles\work")
            ]
        );
    }

    /// The session files are read once until they change, and let go on forget.
    #[test]
    fn a_session_file_is_read_again_only_when_it_changes() {
        let dir = tempfile::tempdir().expect("a folder");
        let profile = dir.path().join("profile");
        std::fs::create_dir_all(profile.join("sessionstore-backups")).expect("a profile");
        let write = |title: &str| {
            std::fs::write(
                profile.join(RECOVERY),
                session(&format!(r#"{{"tabs":[{{"entries":[{{"url":"https://x.example/","title":"{title}"}}],"index":1}}]}}"#)),
            )
            .expect("a session file");
        };
        write("First");
        let sessions = Sessions::default();
        let first = sessions.of(std::slice::from_ref(&profile));
        let again = sessions.of(std::slice::from_ref(&profile));
        assert!(
            Arc::ptr_eq(&first[0], &again[0]),
            "an unchanged file was read again"
        );
        write("Second, longer");
        let changed = sessions.of(std::slice::from_ref(&profile));
        assert_eq!(changed[0].windows[0][0].title, "Second, longer");
        assert_eq!(sessions.held(), 1);
        sessions.forget();
        assert_eq!(sessions.held(), 0);
    }

    /// **`forget` never waits on a read** (L1PASSB M1): with a read of a session file held
    /// part way (a reader stand-in that blocks, as a large file or a share does), `forget`
    /// returns at once, and what that read finds is not kept past it.
    #[test]
    fn forget_never_waits_for_a_read_in_flight() {
        let dir = tempfile::tempdir().expect("a folder");
        let profile = dir.path().join("profile");
        std::fs::create_dir_all(profile.join("sessionstore-backups")).expect("a profile");
        std::fs::write(
            profile.join(RECOVERY),
            session(
                r#"{"tabs":[{"entries":[{"url":"https://x.example/","title":"X"}],"index":1}]}"#,
            ),
        )
        .expect("a session file");
        let sessions = Arc::new(Sessions::default());
        let (began, reading) = std::sync::mpsc::channel::<()>();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let released = Mutex::new(released);
        let reader = move |file: &Path| {
            let _ = began.send(());
            let _ = released
                .lock()
                .expect("the gate")
                .recv_timeout(std::time::Duration::from_secs(30));
            read_file(file)
        };
        let (asking, one) = (Arc::clone(&sessions), profile.clone());
        let read = std::thread::spawn(move || {
            asking
                .of_with(std::slice::from_ref(&one), &reader, &session_file)
                .len()
        });
        reading
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the read began");
        let at = std::time::Instant::now();
        sessions.forget();
        let took = at.elapsed();
        assert!(
            took < std::time::Duration::from_millis(10),
            "forget waited {took:?} for a read in flight"
        );
        release.send(()).expect("the read let go");
        assert_eq!(
            read.join().expect("the read"),
            1,
            "the read in flight lost its answer"
        );
        assert_eq!(
            sessions.held(),
            0,
            "a read begun before forget was kept past it"
        );
    }

    /// **A tab read's deadline stops the parse** (L1FIX7 M11): a read that its deadline no
    /// longer allows reads none of the file, so a large file or a share cannot hold a late
    /// answer past its bound; one it allows reads the file.
    #[test]
    fn a_session_files_read_stops_when_its_deadline_does() {
        let dir = tempfile::tempdir().expect("a folder");
        let profile = dir.path().join("profile");
        std::fs::create_dir_all(profile.join("sessionstore-backups")).expect("a profile");
        std::fs::write(
            profile.join(RECOVERY),
            session(
                r#"{"tabs":[{"entries":[{"url":"https://x.example/","title":"X"}],"index":1}]}"#,
            ),
        )
        .expect("a session file");
        let profiles = std::slice::from_ref(&profile);
        assert!(
            Sessions::default().of_until(profiles, &|| false).is_empty(),
            "a read past its deadline parsed the file"
        );
        assert_eq!(Sessions::default().of_until(profiles, &|| true).len(), 1);
    }

    /// **A read stops at the read where its deadline ends** (CB1 m2), not only before it
    /// starts: over a session file larger than one 64 KB read, a deadline that ends after the
    /// first read gives nothing, and the reader under it is read once.
    #[test]
    fn a_session_files_read_stops_when_its_deadline_ends_during_it() {
        let dir = tempfile::tempdir().expect("a folder");
        let profile = dir.path().join("profile");
        std::fs::create_dir_all(profile.join("sessionstore-backups")).expect("a profile");
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let noise: String = (0..300_000)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                char::from(
                    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
                        [(seed % 64) as usize],
                )
            })
            .collect();
        let file = session(&format!(
            r#"{{"tabs":[{{"entries":[{{"url":"https://x.example/","title":"{noise}"}}],"index":1}}]}}"#
        ));
        assert!(
            file.len() > 3 * 64 * 1024,
            "the file is {} bytes",
            file.len()
        );
        std::fs::write(profile.join(RECOVERY), &file).expect("a session file");
        let profiles = std::slice::from_ref(&profile);
        let first_only = || {
            let asked = std::cell::Cell::new(0);
            move || asked.replace(asked.get() + 1) == 0
        };
        assert!(
            Sessions::default()
                .of_until(profiles, &first_only())
                .is_empty(),
            "a read whose deadline ended during it parsed the whole file"
        );
        assert_eq!(
            Sessions::default().of_until(profiles, &|| true).len(),
            1,
            "the file cannot be read at all"
        );

        /// A reader that counts its reads.
        struct Counted<'a>(&'a [u8], &'a std::cell::Cell<usize>);
        impl Read for Counted<'_> {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                self.1.set(self.1.get() + 1);
                self.0.read(buf)
            }
        }
        let reads = std::cell::Cell::new(0);
        let allows = first_only();
        let parsed = parse(std::io::BufReader::with_capacity(
            64 * 1024,
            While {
                inner: Counted(&file, &reads),
                allows: &allows,
            },
        ));
        assert!(parsed.is_none());
        assert!(
            reads.get() <= 2,
            "the reader was read {} times",
            reads.get()
        );
    }

    /// **The backup is read while the session file is replaced** (L1PASSB m6): Gecko moves
    /// `recovery.jsonlz4` to `recovery.baklz4` before it renames the new one in, and a read in
    /// that moment takes the backup; once the new file is there, it is read.
    #[test]
    fn the_backup_is_read_while_the_session_file_is_replaced() {
        let dir = tempfile::tempdir().expect("a folder");
        let profile = dir.path().join("profile");
        std::fs::create_dir_all(profile.join("sessionstore-backups")).expect("a profile");
        let one = |title: &str| {
            session(&format!(
                r#"{{"tabs":[{{"entries":[{{"url":"https://x.example/","title":"{title}"}}],"index":1}}]}}"#
            ))
        };
        std::fs::write(profile.join(RECOVERY_BACKUP), one("Before")).expect("the backup");
        let sessions = Sessions::default();
        let saved = sessions.of(std::slice::from_ref(&profile));
        assert_eq!(saved.len(), 1, "the backup was not read");
        assert_eq!(saved[0].windows[0][0].title, "Before");
        std::fs::write(profile.join(RECOVERY), one("Now")).expect("the new file");
        let saved = sessions.of(std::slice::from_ref(&profile));
        assert_eq!(
            saved[0].windows[0][0].title, "Now",
            "the backup was read over the file"
        );
    }

    /// **A profile is read only while a browser holds its lock** (L1PASSB m6): no
    /// `parent.lock`, or one nobody holds (a power loss left it), is a profile not running;
    /// one the process of a window being read holds with no sharing, as Gecko does, is
    /// running, and asking does not stop that process opening it again. Held by a process that
    /// is not the windows' (CB1 M5), it is not running.
    #[test]
    #[cfg(windows)]
    fn a_profile_is_running_only_while_another_process_holds_its_lock() {
        let dir = tempfile::tempdir().expect("a folder");
        let profile = dir.path().join("profile");
        std::fs::create_dir_all(&profile).expect("a profile");
        let own = std::process::id();
        assert!(!running(&profile, &[own]), "a profile with no lock runs");
        let lock = profile.join("parent.lock");
        std::fs::write(&lock, b"").expect("a lock left behind");
        assert!(!running(&profile, &[own]), "a lock nobody holds runs");
        let script = format!(
            "$f = [IO.File]::Open('{}', 'OpenOrCreate', 'ReadWrite', 'None'); 'held'; Start-Sleep 60",
            lock.display()
        );
        let mut spec = crate::helper::Spec::new("powershell.exe");
        spec.args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .stdout(crate::helper::Io::Piped)
            .creation_flags(crate::helper::CREATE_NO_WINDOW);
        let mut holder = crate::helper::spawn_helper(None, None, &spec).expect("a holder");
        let browser = [holder.id()];
        let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !running(&profile, &browser) {
            assert!(
                std::time::Instant::now() < until,
                "the holder never held the lock"
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        // Asked again and again, the holder's own lock is never refused by the asking.
        for _ in 0..20 {
            assert!(running(&profile, &browser));
        }
        assert!(
            !running(&profile, &[own, holder.id() + 4]),
            "a lock held by a process that is not the windows' runs"
        );
        holder.kill().expect("the holder ended");
        let _ = holder.wait();
        assert!(!running(&profile, &browser), "a lock let go still runs");
    }

    /// **This process's own handles never make a profile run** (CB1 M5): Windows lists the
    /// asking process too once it has a second handle to the file open (two of these questions
    /// overlapping), so a lock nobody else holds, asked while this process holds another
    /// attribute-only handle to it, is not running, whatever processes are asked about.
    #[test]
    #[cfg(windows)]
    fn a_lock_only_this_process_has_open_is_not_running() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().expect("a folder");
        let profile = dir.path().join("profile");
        std::fs::create_dir_all(&profile).expect("a profile");
        std::fs::write(profile.join("parent.lock"), b"").expect("a lock left behind");
        let _second = std::fs::File::options()
            .access_mode(0x80)
            .share_mode(0x7)
            .open(profile.join("parent.lock"))
            .expect("a second attribute-only handle");
        let own = std::process::id();
        assert_eq!(
            holders(&profile),
            Lock::Held(vec![own]),
            "Windows did not list this process's own handles"
        );
        assert!(
            !running(&profile, &[own]),
            "this process's own handles made a profile run"
        );
    }

    /// **A lock on a share is read by this PC's clock** (CB2 m8): a `parent.lock` written as the
    /// browser started, by a server whose clock runs 90 s ahead, counts once taken back by the
    /// server's own time of day; a share's server is found from its path; a local volume and this
    /// PC's own server are on this PC's clock.
    #[test]
    fn a_lock_on_a_share_is_read_by_this_pcs_clock() {
        use std::time::Duration;
        let start = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let started = |id: u32| (id == 7).then_some(start);
        // Written as the browser started, by a server whose clock runs 90 s ahead.
        let written = start + Duration::from_secs(90);
        assert!(
            !decided(&[7], Lock::Unanswered, Some(written), &started),
            "the stand-in does not show the skew"
        );
        assert!(
            decided(
                &[7],
                Lock::Unanswered,
                Some(on_this_clock(written, 90_000)),
                &started
            ),
            "a lock on a server 90 s ahead was not taken back to this PC's clock"
        );
        assert_eq!(on_this_clock(start, -5_000), start + Duration::from_secs(5));
        assert_eq!(
            share_server(Path::new(r"\\nas\home\zen")).as_deref(),
            Some("nas")
        );
        assert_eq!(
            share_server(Path::new(r"\\?\UNC\nas\home\zen")).as_deref(),
            Some("nas")
        );
        assert_eq!(share_server(Path::new(r"\\?\C:\Users\zen")), None);
        assert_eq!(share_server(Path::new(r"C:\Users\zen")), None);
        let (clocks, unstopped) = (ShareClocks::default(), crate::threads::Stop::default());
        assert_eq!(
            Skews::new(&clocks, &unstopped).of(Path::new(r"C:\Users\zen")),
            Some(0)
        );
        // A real server's clock, read the way a share's is: this PC's own, within a few seconds.
        #[cfg(windows)]
        if let Some(ahead) = server_ahead_ms("localhost") {
            assert!(
                ahead.abs() < 5_000,
                "this PC's own server is {ahead} ms ahead of it"
            );
        }
    }

    /// **A share's clock is asked once a read, and never for longer than its wait** (CB2B m5):
    /// two profiles on one server ask it once; a server that does not answer within the wait
    /// gives an unknown skew, past the wait by no more than a moment; and an unknown skew leaves
    /// a lock read by its write time alone not running.
    #[test]
    fn a_shares_clock_is_asked_once_a_read_within_its_wait() {
        use std::time::Duration;
        let clocks = ShareClocks::default();
        let unstopped = crate::threads::Stop::default();
        let mut skews = Skews::new(&clocks, &unstopped);
        skews.said.insert("nas".to_string(), Some(90_000));
        assert_eq!(skews.of(Path::new(r"\\nas\home\zen")), Some(90_000));
        assert_eq!(
            skews.of(Path::new(r"\\nas\home\other")),
            Some(90_000),
            "the server was asked again in one read"
        );
        // A name no server answers to: asked once, given up at the wait.
        let began = std::time::Instant::now();
        let unknown = clocks.ahead(
            "flashrail-no-such-server.invalid",
            Duration::from_millis(300),
            &unstopped,
        );
        assert!(
            began.elapsed() < Duration::from_millis(1_500),
            "the clock's ask held the read for {:?}",
            began.elapsed()
        );
        assert_eq!(unknown, None);
        let start = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let started = |id: u32| (id == 7).then_some(start);
        assert!(!decided(&[7], Lock::Unanswered, None, &started));
    }

    /// **A share's server is asked one call at a time across reads and summons** (CB3 m1): two
    /// reads at once of a server slow to answer start one call, each giving up at its wait; a
    /// summon ending while it is in flight keeps it, so the next summon's read joins it and has
    /// its answer; an answer is forgotten when the summon ends, and asked again after; and a read
    /// waiting on a server stops as soon as Flashrail is quitting.
    #[test]
    fn a_shares_clock_is_one_call_however_many_reads_ask() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::{Duration, Instant};
        let calls = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&calls);
        let clocks = Arc::new(ShareClocks::asking_with(Arc::new(move |_: &str| {
            counted.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(600));
            Some(90_000)
        })));
        let unstopped = crate::threads::Stop::default();
        let reads: Vec<_> = (0..2)
            .map(|_| {
                let (clocks, stop) = (Arc::clone(&clocks), unstopped.clone());
                std::thread::spawn(move || clocks.ahead("nas", Duration::from_millis(100), &stop))
            })
            .collect();
        for read in reads {
            assert_eq!(
                read.join().expect("a read"),
                None,
                "a read outwaited its wait"
            );
        }
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "two reads started two calls"
        );
        clocks.forget();
        assert_eq!(
            clocks.held(),
            1,
            "a summon's end dropped the call in flight"
        );
        assert_eq!(
            clocks.ahead("nas", Duration::from_secs(5), &unstopped),
            Some(90_000),
            "the next summon did not join the call in flight"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            clocks.ahead("nas", Duration::from_secs(5), &unstopped),
            Some(90_000)
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "asked again within a summon"
        );
        clocks.forget();
        assert_eq!(clocks.held(), 0, "an answer outlived its summon");
        let threads = crate::threads::Threads::new().expect("the threads");
        let quitting = threads.quitting();
        let raiser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            threads.stop_all(Instant::now() + Duration::from_secs(2));
        });
        let began = Instant::now();
        assert_eq!(clocks.ahead("nas", Duration::from_secs(5), &quitting), None);
        assert!(
            began.elapsed() < Duration::from_millis(400),
            "a quit waited {:?} on a share's clock",
            began.elapsed()
        );
        raiser.join().expect("raised");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    /// **Where Windows cannot say who holds a lock** (CB1 m3, CB1B m1), a profile counts as
    /// running only when its `parent.lock` was written as a read window's own process started:
    /// from a second before it to a minute after, whatever the session file's age; not a lock
    /// left by a browser started earlier or later, nor with no window read, nor with no lock.
    #[test]
    fn a_lock_nobody_can_ask_about_runs_only_when_written_as_its_window_started() {
        use std::time::Duration;
        let start = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let started = |id: u32| (id == 7).then_some(start);
        let at = |offset: i64| {
            if offset >= 0 {
                Some(start + Duration::from_millis(offset as u64))
            } else {
                Some(start - Duration::from_millis(offset.unsigned_abs()))
            }
        };
        for (offset, runs) in [
            (-1_500, false),
            (-900, true),
            (0, true),
            (59_000, true),
            (61_000, false),
            (3_600_000, false),
        ] {
            assert_eq!(
                decided(&[7], Lock::Unanswered, at(offset), &started),
                runs,
                "a lock written {offset} ms from the window's process start"
            );
        }
        assert!(
            !decided(&[8], Lock::Unanswered, at(0), &started),
            "another process's start was taken"
        );
        assert!(
            !decided(&[], Lock::Unanswered, at(0), &started),
            "a profile runs with no Gecko window read"
        );
        assert!(!decided(&[7], Lock::Unanswered, None, &started));
        assert!(!decided(&[7], Lock::Absent, at(0), &started));
    }

    /// The start of a process is read from Windows: this one's is before now and after the
    /// day began, and a process that does not exist has none.
    #[test]
    #[cfg(windows)]
    fn a_process_start_is_read_from_windows() {
        let own = process_started(std::process::id()).expect("this process's start");
        let now = SystemTime::now();
        assert!(own <= now && now.duration_since(own).expect("before now").as_secs() < 86_400);
        assert_eq!(process_started(0xFFFF_FFF0), None);
    }

    /// What reading a large session file costs: 1,000 tabs, each with 20 pages of history and
    /// a 24 KB picture, about the size of the largest one here. Ignored: it is a measurement.
    ///
    /// ```text
    /// cargo test --lib gecko_sessions::tests::what_a_large_session_costs -- --ignored --nocapture
    /// ```
    #[test]
    #[ignore]
    fn what_a_large_session_costs() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut noise = |count: usize| -> String {
            (0..count)
                .map(|_| {
                    seed ^= seed << 13;
                    seed ^= seed >> 7;
                    seed ^= seed << 17;
                    char::from(
                        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
                            [(seed % 64) as usize],
                    )
                })
                .collect()
        };
        let mut tabs = Vec::new();
        for tab in 0..1000 {
            let entries: Vec<String> = (0..20)
                .map(|page| {
                    format!(
                        r#"{{"url":"https://site{}.example/{}/{}","title":"Page {page} of tab {tab}","cacheKey":0,"ID":{page},"docshellUUID":"{{{}}}","triggeringPrincipal_base64":"{}","hasUserInteraction":true}}"#,
                        tab % 97,
                        noise(40),
                        page,
                        noise(36),
                        noise(120)
                    )
                })
                .collect();
            tabs.push(format!(
                r#"{{"entries":[{}],"lastAccessed":1,"hidden":false,"attributes":{{}},"index":20,"image":"data:image/png;base64,{}"}}"#,
                entries.join(","),
                noise(24_000)
            ));
        }
        let json = format!(r#"{{"windows":[{{"tabs":[{}]}}]}}"#, tabs.join(","));
        let file = compressed(json.as_bytes());
        let at = std::time::Instant::now();
        let saved = parse(std::io::BufReader::new(&file[..])).expect("a session");
        let took = at.elapsed();
        println!(
            "{} tabs, {:.1} MB of JSON in a {:.1} MB file, read in {took:?} ({:.0} MB/s of JSON)",
            saved.windows[0].len(),
            json.len() as f64 / 1e6,
            file.len() as f64 / 1e6,
            json.len() as f64 / 1e6 / took.as_secs_f64()
        );
    }
}
