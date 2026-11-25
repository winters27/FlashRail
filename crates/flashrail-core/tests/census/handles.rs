//! The kernel handles and threads a process holds, by type and by where each thread began: the
//! census both cycle gates judge by (`tests/memory.rs` here, and the real-window suite's
//! `handles.rs`, which includes this file by `#[path]`).
//!
//! The process's handles are listed from the system's handle table
//! (`NtQuerySystemInformation`, `SystemExtendedHandleInformation`), never by asking every value
//! whether it is one: with kernel handle tracing on, a probe of a value that is no handle is a
//! fatal error. The type comes from `NtQueryObject`, which answers it from the handle table
//! without touching the object, so it never waits on a pipe or a driver.
//!
//! **A thread handle is Flashrail's when its thread began in the executable's own image** (every
//! thread Rust's standard library or a runtime in the executable starts begins there, named or
//! not); one that began elsewhere (Windows' thread pool in `ntdll`, the GPU driver, `combase`,
//! `crypt32`) is the OS's, on clocks of its own. Each such thread is named by the module and
//! offset it began at, so the gates can say which thread came or went and what it was.

#![allow(dead_code)]

use std::collections::BTreeMap;

use windows::Win32::Foundation::{CloseHandle, HANDLE, HMODULE};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, GetThreadDescription, OpenThread, THREAD_QUERY_INFORMATION,
    THREAD_QUERY_LIMITED_INFORMATION,
};

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQueryObject(
        handle: HANDLE,
        class: u32,
        info: *mut core::ffi::c_void,
        length: u32,
        returned: *mut u32,
    ) -> i32;
    fn NtQuerySystemInformation(
        class: u32,
        info: *mut core::ffi::c_void,
        length: u32,
        returned: *mut u32,
    ) -> i32;
    fn NtQueryInformationThread(
        thread: HANDLE,
        class: u32,
        info: *mut core::ffi::c_void,
        length: u32,
        returned: *mut u32,
    ) -> i32;
}

/// `OBJECT_INFORMATION_CLASS`'s type entry.
const TYPE: u32 = 2;
/// `SYSTEM_INFORMATION_CLASS`: every handle in the system, and every process with its threads.
const EXTENDED_HANDLES: u32 = 64;
const PROCESSES: u32 = 5;
/// `THREADINFOCLASS`'s Win32 start address.
const START_ADDRESS: u32 = 9;
const LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;

/// What `NtQuerySystemInformation` answers `class` with, in a buffer grown until it fits.
pub fn system_information(class: u32) -> Vec<u64> {
    let mut buffer = vec![0u64; 1 << 17];
    loop {
        let mut returned = 0u32;
        // SAFETY: a buffer of the length given.
        let status = unsafe {
            NtQuerySystemInformation(
                class,
                buffer.as_mut_ptr().cast(),
                (buffer.len() * 8) as u32,
                &mut returned,
            )
        };
        if status == LENGTH_MISMATCH {
            buffer = vec![0u64; buffer.len().max(returned as usize / 8 + 1) * 2];
            continue;
        }
        assert!(
            status >= 0,
            "NtQuerySystemInformation({class}) failed: {status:#x}"
        );
        return buffer;
    }
}

/// This process's handle values, each with the system's index of its object type.
pub fn own_handles() -> Vec<(HANDLE, u16)> {
    // SYSTEM_HANDLE_INFORMATION_EX: a count, a reserved word, then entries of
    // { Object, UniqueProcessId, HandleValue, GrantedAccess u32, CreatorBackTraceIndex u16,
    //   ObjectTypeIndex u16, HandleAttributes u32, Reserved u32 }, 40 bytes each on x64.
    let buffer = system_information(EXTENDED_HANDLES);
    let count = buffer[0] as usize;
    // SAFETY: a process id, no handle.
    let ours = unsafe { GetCurrentProcessId() } as u64;
    (0..count)
        .map(|n| 2 + n * 5)
        .filter(|&at| buffer[at + 1] == ours)
        .map(|at| {
            (
                HANDLE(buffer[at + 2] as *mut core::ffi::c_void),
                ((buffer[at + 3] >> 48) & 0xFFFF) as u16,
            )
        })
        .collect()
}

/// The type names by the system's index, learned from the handles queried before tracing began.
pub static TYPE_NAMES: std::sync::Mutex<BTreeMap<u16, String>> =
    std::sync::Mutex::new(BTreeMap::new());
/// Whether kernel handle tracing is on: no handle is queried then, since a handle another
/// thread closes between the listing and the query would be a fatal invalid handle.
pub static TRACING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The name of the type the system numbers `index`, as learned before tracing.
pub fn type_named(index: u16) -> String {
    TYPE_NAMES
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&index)
        .cloned()
        .unwrap_or_else(|| format!("type {index}"))
}

/// The type of `handle`, as `NtQueryObject` names it.
fn type_of(handle: HANDLE) -> Option<String> {
    #[repr(C)]
    struct UnicodeString {
        length: u16,
        maximum: u16,
        buffer: *const u16,
    }
    let mut buffer = vec![0u64; 512];
    let mut returned = 0u32;
    // SAFETY: a buffer of the length given, and a handle of this process.
    let status = unsafe {
        NtQueryObject(
            handle,
            TYPE,
            buffer.as_mut_ptr().cast(),
            (buffer.len() * 8) as u32,
            &mut returned,
        )
    };
    if status < 0 {
        return None;
    }
    // SAFETY: the buffer is 8-aligned and NtQueryObject wrote a UNICODE_STRING at its head,
    // whose characters lie inside the same buffer.
    unsafe {
        let name = &*(buffer.as_ptr() as *const UnicodeString);
        if name.buffer.is_null() {
            return None;
        }
        Some(String::from_utf16_lossy(std::slice::from_raw_parts(
            name.buffer,
            usize::from(name.length) / 2,
        )))
    }
}

/// This executable's image: where it begins and how long it is, from its own PE header.
pub fn own_image() -> (usize, usize) {
    // SAFETY: the module's own headers, mapped for as long as the process runs.
    unsafe {
        let base = windows::Win32::System::LibraryLoader::GetModuleHandleW(None)
            .expect("this executable")
            .0 as usize;
        let nt = base + (*((base + 0x3C) as *const u32)) as usize;
        // The optional header follows the 4-byte signature and the 20-byte file header;
        // SizeOfImage is 56 bytes into it.
        let size = *((nt + 4 + 20 + 56) as *const u32) as usize;
        (base, size)
    }
}

/// Where a thread began: its Win32 start address, or `None` when the handle will not say.
pub fn start_of(thread: HANDLE) -> Option<usize> {
    let mut address = 0usize;
    let mut returned = 0u32;
    // SAFETY: a pointer-sized buffer for a pointer-sized answer, of a thread handle.
    let status = unsafe {
        NtQueryInformationThread(
            thread,
            START_ADDRESS,
            (&raw mut address).cast(),
            std::mem::size_of::<usize>() as u32,
            &mut returned,
        )
    };
    (status >= 0 && address != 0).then_some(address)
}

/// Whether `address` lies in Flashrail's own image.
pub fn is_own(address: usize, (base, size): (usize, usize)) -> bool {
    (base..base + size).contains(&address)
}

/// The module `address` lies in and its offset there, as `ntdll.dll+0x2c1e0`: where a thread
/// began, said the same way in every run of one build of Windows, so two threads that began at
/// the same place (two workers of one thread pool) carry the same name.
pub fn place_of(address: usize) -> String {
    use windows::Win32::System::LibraryLoader::{
        GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
        GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    };
    let mut module = HMODULE::default();
    // SAFETY: asks which loaded module holds an address; no reference is taken.
    let found = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            windows::core::PCWSTR(address as *const u16),
            &mut module,
        )
    };
    if found.is_err() || module.is_invalid() {
        return format!("{address:#x}, in no module");
    }
    let mut name = [0u16; 260];
    // SAFETY: a buffer of its own length, for a module just found.
    let length = unsafe { GetModuleFileNameW(Some(module), &mut name) } as usize;
    let path = String::from_utf16_lossy(&name[..length.min(name.len())]);
    let file = path.rsplit(['\\', '/']).next().unwrap_or(&path).to_string();
    format!("{file}+{:#x}", address - module.0 as usize)
}

/// The type a thread handle is counted under: `Thread` for one whose thread began in
/// Flashrail's own image, [`OUTSIDE`] and where it began for the OS's and the driver's
/// ([`outside_at`]), `Thread, start unknown` for one that will not say (counted).
fn thread_kind(handle: HANDLE, image: (usize, usize)) -> String {
    match start_of(handle) {
        Some(address) if is_own(address, image) => "Thread".to_string(),
        Some(address) => outside_at(&place_of(address)),
        None => "Thread, start unknown".to_string(),
    }
}

/// The kind of thread handle whose thread began outside Flashrail's image: each such handle is
/// counted under this and the place its thread began ([`outside_at`]).
pub const OUTSIDE: &str = "Thread, began outside Flashrail";

/// The type the handles of threads begun at `place` are counted under.
pub fn outside_at(place: &str) -> String {
    format!("{OUTSIDE}, at {place}")
}

/// How many handles of threads begun outside Flashrail's image `counts` holds, wherever they
/// began.
pub fn outside_total(counts: &BTreeMap<String, usize>) -> usize {
    counts
        .iter()
        .filter(|(kind, _)| kind.starts_with(OUTSIDE))
        .map(|(_, count)| count)
        .sum()
}

/// Where the Windows thread pool's worker threads begin in this process: the place a callback
/// submitted to the process's default pool finds its own thread began at, asked once. Every
/// worker of every pool in the process begins there, whichever component made the pool, so a
/// thread or a handle counted at this place is the pool's, on this build of Windows and any
/// other (no offset is written down).
pub fn pool_worker_place() -> String {
    static PLACE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    PLACE
        .get_or_init(|| {
            use std::sync::atomic::{AtomicU32, Ordering};
            use windows::Win32::System::Threading::{
                GetCurrentThreadId, TrySubmitThreadpoolCallback, PTP_CALLBACK_INSTANCE,
            };
            static RAN_ON: AtomicU32 = AtomicU32::new(0);
            static ASKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            // The worker stays in the callback until its start has been asked, so it cannot
            // have ended by then.
            unsafe extern "system" fn note(_: PTP_CALLBACK_INSTANCE, _: *mut core::ffi::c_void) {
                // SAFETY: takes nothing.
                RAN_ON.store(unsafe { GetCurrentThreadId() }, Ordering::SeqCst);
                while !ASKED.load(Ordering::SeqCst) {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
            }
            // SAFETY: a callback of this file with no context, on the default pool.
            unsafe { TrySubmitThreadpoolCallback(Some(note), None, None) }
                .expect("a callback on the thread pool");
            let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
            while RAN_ON.load(Ordering::SeqCst) == 0 {
                assert!(
                    std::time::Instant::now() < until,
                    "the thread pool ran no callback in 20 s"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            let tid = RAN_ON.load(Ordering::SeqCst);
            // SAFETY: opened, asked and closed here.
            let opened = unsafe { OpenThread(THREAD_QUERY_INFORMATION, false, tid) };
            let start = opened.as_ref().ok().and_then(|thread| start_of(*thread));
            ASKED.store(true, Ordering::SeqCst);
            if let Ok(thread) = opened {
                // SAFETY: the handle opened above.
                let _ = unsafe { CloseHandle(thread) };
            }
            place_of(start.expect("the pool's worker says where it began"))
        })
        .clone()
}

/// How many handles of each type this process holds now, threads by where they began. With
/// tracing on, types come from the system's index alone and threads are not told apart (`Thread,
/// not told apart`): a reading of a tracing run is for attribution, not for the gate.
pub fn by_type() -> BTreeMap<String, usize> {
    let image = own_image();
    let tracing = TRACING.load(std::sync::atomic::Ordering::SeqCst);
    let mut counts = BTreeMap::new();
    for (handle, index) in own_handles() {
        let kind = if tracing {
            match type_named(index) {
                thread if thread == "Thread" => "Thread, not told apart".to_string(),
                other => other,
            }
        } else {
            let Some(kind) = type_of(handle) else {
                continue;
            };
            // Learned once: a name written again would free the first and keep the second, so
            // a census taken as a gate's own after one that was not moves the live bytes by it.
            TYPE_NAMES
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .entry(index)
                .or_insert_with(|| kind.clone());
            if kind == "Thread" {
                thread_kind(handle, image)
            } else {
                kind
            }
        };
        *counts.entry(kind).or_insert(0) += 1;
    }
    counts
}

/// The name a thread gives itself, or an empty string.
fn description(thread: HANDLE) -> String {
    // SAFETY: a thread handle; the description is freed with LocalFree.
    unsafe {
        GetThreadDescription(thread)
            .map(|name| {
                let text = name.to_string().unwrap_or_default();
                let _ = windows::Win32::Foundation::LocalFree(Some(
                    windows::Win32::Foundation::HLOCAL(name.0.cast()),
                ));
                text
            })
            .unwrap_or_default()
    }
}

/// One thread of this process, read from the system's process list.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Thread {
    pub tid: u32,
    /// The name it gives itself, or an empty string.
    pub name: String,
    /// Where it began: `None` when the thread could not be opened or would not say.
    pub start: Option<usize>,
    /// Whether it began in Flashrail's own image.
    pub own: bool,
    /// Whether it is a GUI thread: it has called into `user32`, and Windows keeps an input queue
    /// for it, a USER object of the process's.
    pub gui: bool,
}

impl Thread {
    /// `name (Flashrail's)` for one of Flashrail's, `name (outside, ntdll.dll+0x..)` for another's,
    /// with `, a GUI thread` before the bracket's end for one of another's that is; an unnamed
    /// one by its id: how a reading lists it.
    pub fn said(&self) -> String {
        let name = if self.name.is_empty() {
            format!("{}, unnamed", self.tid)
        } else {
            self.name.clone()
        };
        let gui = if self.gui { ", a GUI thread" } else { "" };
        match (self.own, self.start) {
            (true, _) => format!("{name} (Flashrail's)"),
            (false, Some(start)) => format!("{name} (outside, {}{gui})", place_of(start)),
            (false, None) => format!("{name} (outside, start unknown{gui})"),
        }
    }
}

/// Whether the thread `tid` is a GUI thread: `GetGUIThreadInfo` answers only for a thread
/// Windows keeps an input queue for.
fn is_gui(tid: u32) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetGUIThreadInfo, GUITHREADINFO};
    let mut info = GUITHREADINFO {
        cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: an owned, sized out-parameter.
    unsafe { GetGUIThreadInfo(tid, &mut info) }.is_ok()
}

/// Every thread of this process, by id, read from the system's process list.
pub fn listed() -> Vec<Thread> {
    let buffer = system_information(PROCESSES);
    let bytes: &[u8] =
        // SAFETY: the same buffer, read as bytes within its length.
        unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast(), buffer.len() * 8) };
    let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().expect("4"));
    let long = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().expect("8"));
    // SAFETY: a process id, no handle.
    let ours = unsafe { GetCurrentProcessId() } as u64;
    let image = own_image();
    let mut at = 0usize;
    loop {
        // SYSTEM_PROCESS_INFORMATION on x64: NextEntryOffset @0, NumberOfThreads @4,
        // UniqueProcessId @0x50; its threads (SYSTEM_THREAD_INFORMATION, 0x50 bytes each,
        // ClientId.UniqueThread @48) follow it at 0x100.
        if long(at + 0x50) == ours {
            let count = word(at + 4) as usize;
            let mut found = Vec::new();
            for n in 0..count {
                let tid = long(at + 0x100 + n * 0x50 + 48) as u32;
                // SAFETY: opened, asked and closed here.
                // The start address needs full query access; the name, limited.
                let access = THREAD_QUERY_INFORMATION | THREAD_QUERY_LIMITED_INFORMATION;
                let Ok(thread) = (unsafe { OpenThread(access, false, tid) }) else {
                    found.push(Thread {
                        tid,
                        name: "?".to_string(),
                        start: None,
                        own: false,
                        gui: is_gui(tid),
                    });
                    continue;
                };
                let start = start_of(thread);
                found.push(Thread {
                    tid,
                    name: description(thread),
                    start,
                    own: start.is_some_and(|address| is_own(address, image)),
                    gui: is_gui(tid),
                });
                // SAFETY: the handle opened above.
                let _ = unsafe { CloseHandle(thread) };
            }
            found.sort();
            return found;
        }
        let next = word(at) as usize;
        if next == 0 {
            return Vec::new();
        }
        at += next;
    }
}

/// Every thread of this process: its id, its name (or none), and whether it began in Flashrail's
/// own image.
pub fn threads() -> Vec<(u32, String, bool)> {
    listed()
        .into_iter()
        .map(|thread| (thread.tid, thread.name, thread.own))
        .collect()
}
