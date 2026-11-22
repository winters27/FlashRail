//! The kernel handles and threads this process holds, for a cycle case whose counts moved: the
//! types two readings disagree on, and the threads' names and where each began, say whose the
//! handles are.
//!
//! The process's handles are listed from the system's handle table
//! (`NtQuerySystemInformation`, `SystemExtendedHandleInformation`), never by asking every value
//! whether it is one: with kernel handle tracing on ([`tracing`]), a probe of a value that is no
//! handle is a fatal error. The type comes from `NtQueryObject`, which answers it from the
//! handle table without touching the object, so it never waits on a pipe or a driver.
//!
//! **A thread handle is Flashrail's when its thread began in Flashrail's own image** (every
//! thread Rust's standard library or a runtime in this executable starts begins there, named or
//! not); one that began elsewhere (Windows' thread pool in `ntdll`, the GPU driver, `combase`,
//! `crypt32`) is the OS's, on clocks of its own, and is the only kind the gate leaves out.

use std::collections::BTreeMap;

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, GetThreadDescription, OpenThread,
    THREAD_QUERY_INFORMATION, THREAD_QUERY_LIMITED_INFORMATION,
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
    fn NtSetInformationProcess(
        process: HANDLE,
        class: u32,
        info: *const core::ffi::c_void,
        length: u32,
    ) -> i32;
    fn NtQueryInformationProcess(
        process: HANDLE,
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
/// `PROCESSINFOCLASS`'s handle tracing.
const HANDLE_TRACING: u32 = 32;
const LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;

/// What `NtQuerySystemInformation` answers `class` with, in a buffer grown until it fits.
fn system_information(class: u32) -> Vec<u64> {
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
        assert!(status >= 0, "NtQuerySystemInformation({class}) failed: {status:#x}");
        return buffer;
    }
}

/// This process's handle values, each with the system's index of its object type.
fn own_handles() -> Vec<(HANDLE, u16)> {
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
static TYPE_NAMES: std::sync::Mutex<BTreeMap<u16, String>> = std::sync::Mutex::new(BTreeMap::new());
/// Whether kernel handle tracing is on: no handle is queried then, since a handle another
/// thread closes between the listing and the query would be a fatal invalid handle.
static TRACING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The name of the type the system numbers `index`, as learned before tracing.
fn type_named(index: u16) -> String {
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
fn own_image() -> (usize, usize) {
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
fn start_of(thread: HANDLE) -> Option<usize> {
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

/// The type a thread handle is counted under: `Thread` for one whose thread began in
/// Flashrail's own image, `Thread, began outside Flashrail` for the OS's and the driver's (the
/// one kind the gate leaves out), `Thread, start unknown` for one that will not say (counted).
fn thread_kind(handle: HANDLE, image: (usize, usize)) -> String {
    match start_of(handle) {
        Some(address) if is_own(address, image) => "Thread".to_string(),
        Some(_) => OUTSIDE.to_string(),
        None => "Thread, start unknown".to_string(),
    }
}

/// The kind of thread handle the gate leaves out.
pub const OUTSIDE: &str = "Thread, began outside Flashrail";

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
            TYPE_NAMES
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(index, kind.clone());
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

/// Every thread of this process: its id, its name (or none), and whether it began in Flashrail's
/// own image, read from the system's process list.
pub fn threads() -> Vec<(u32, String, bool)> {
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
                let Ok(thread) = (unsafe { OpenThread(access, false, tid) })
                else {
                    found.push((tid, "?".to_string(), false));
                    continue;
                };
                let own = start_of(thread).is_some_and(|address| is_own(address, image));
                found.push((tid, description(thread), own));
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

/// Kernel handle tracing: once on, the kernel notes the stack of every handle this process
/// opens and closes, so the handles opened since a moment and still open can be named by the
/// thread that opened them and where in the code.
pub mod tracing {
    use super::*;

    /// Switches tracing on for this process (it stays on until the process ends), after one
    /// census that learns the type names, since none is queried from then on.
    pub fn start() {
        let _ = by_type();
        TRACING.store(true, std::sync::atomic::Ordering::SeqCst);
        let flags = 0u32;
        // SAFETY: a PROCESS_HANDLE_TRACING_ENABLE of one flags word.
        let status = unsafe {
            NtSetInformationProcess(
                GetCurrentProcess(),
                HANDLE_TRACING,
                (&raw const flags).cast(),
                4,
            )
        };
        assert!(status >= 0, "handle tracing would not start: {status:#x}");
    }

    /// One open the kernel noted: the handle, the opening thread, and the return addresses of
    /// its stack.
    #[derive(Debug, Clone)]
    pub struct Opened {
        pub handle: usize,
        pub thread: u32,
        pub stack: Vec<usize>,
    }

    /// Every handle the kernel noted opened (and not closed since) in its trace, oldest first.
    /// The kernel keeps a ring of the last few thousand events.
    pub fn still_open() -> Vec<Opened> {
        // PROCESS_HANDLE_TRACING_QUERY: Handle (0 for all), TotalTraces u32, then entries of
        // { Handle, ClientId { UniqueProcess, UniqueThread }, Type u32 (1 open, 2 close),
        //   Stacks[16] }, 8 + 16 + 8 + 128 = 160 bytes each on x64.
        let mut buffer = vec![0u64; 1 << 18];
        let mut returned = 0u32;
        // SAFETY: a buffer of the length given; its first word is the handle asked about.
        let status = unsafe {
            NtQueryInformationProcess(
                GetCurrentProcess(),
                HANDLE_TRACING,
                buffer.as_mut_ptr().cast(),
                (buffer.len() * 8) as u32,
                &mut returned,
            )
        };
        if status < 0 {
            return Vec::new();
        }
        let total = (buffer[1] & 0xFFFF_FFFF) as usize;
        let mut open: Vec<Opened> = Vec::new();
        // The trace is newest first; read it oldest first.
        for n in (0..total).rev() {
            let at = 2 + n * 20;
            if at + 20 > buffer.len() {
                continue;
            }
            let handle = buffer[at] as usize;
            let thread = buffer[at + 2] as u32;
            match buffer[at + 3] & 0xFFFF_FFFF {
                1 => open.push(Opened {
                    handle,
                    thread,
                    stack: buffer[at + 4..at + 20]
                        .iter()
                        .map(|frame| *frame as usize)
                        .take_while(|frame| *frame != 0)
                        .collect(),
                }),
                2 => {
                    if let Some(gone) = open.iter().rposition(|one| one.handle == handle) {
                        open.remove(gone);
                    }
                }
                _ => {}
            }
        }
        open
    }
}

/// The handles a `tracing` mark leaves open, grouped by type and by the opening thread's name,
/// each group with its count and its first stack: what a kernel handle count that moved is
/// attributed by.
pub fn opened_since(before: &[tracing::Opened], frames: &dyn Fn(&[usize]) -> Vec<String>) -> Vec<String> {
    let names: BTreeMap<u32, String> = threads()
        .into_iter()
        .map(|(tid, name, _)| (tid, name))
        .collect();
    let mut groups: BTreeMap<(String, String), (usize, Vec<usize>)> = BTreeMap::new();
    let open: BTreeMap<usize, u16> = own_handles()
        .into_iter()
        .map(|(handle, index)| (handle.0 as usize, index))
        .collect();
    for one in tracing::still_open() {
        if before.iter().any(|old| old.handle == one.handle && old.stack == one.stack) {
            continue;
        }
        let kind = open
            .get(&one.handle)
            .map(|index| type_named(*index))
            .unwrap_or_else(|| "closed".to_string());
        let thread = names
            .get(&one.thread)
            .map(|name| if name.is_empty() { format!("{} (unnamed)", one.thread) } else { name.clone() })
            .unwrap_or_else(|| format!("{} (ended)", one.thread));
        let entry = groups.entry((kind, thread)).or_insert((0, one.stack.clone()));
        entry.0 += 1;
    }
    groups
        .into_iter()
        .map(|((kind, thread), (count, stack))| {
            format!("{count} x {kind} opened by {thread}: {}", frames(&stack).join(" < "))
        })
        .collect()
}
