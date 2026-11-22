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

/// The session's USER objects by type (window 1, menu 2, icon or cursor 3, hook 5, WinEvent hook
/// 15, timer 16, input context 17, ...), read from `user32`'s shared handle table: the whole
/// session's, not this process's, so only a change at the moment this process's USER count moved
/// says whose it is. For attribution only. `gSharedInfo` is { server info, handle entries, entry
/// size }; the server info's second word is the entry count; each entry is { head, owner, type,
/// flags, uniqueness } (24 bytes).
pub fn user_types() -> BTreeMap<u8, usize> {
    use windows::core::{s, w};
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    let mut counts = BTreeMap::new();
    // SAFETY: reads user32's exported table, which every GUI process has mapped read-only, within
    // the entry count its own header gives.
    unsafe {
        let Ok(user32) = GetModuleHandleW(w!("user32.dll")) else {
            return counts;
        };
        let Some(shared) = GetProcAddress(user32, s!("gSharedInfo")) else {
            return counts;
        };
        let shared = shared as usize as *const usize;
        let server = *shared as *const usize;
        let list = *shared.add(1) as *const u8;
        let size = *(shared.add(2) as *const u32) as usize;
        if server.is_null() || list.is_null() || size < 18 {
            return counts;
        }
        let entries = *server.add(1);
        for n in 0..entries {
            let kind = *list.add(n * size + 16);
            if kind != 0 {
                *counts.entry(kind).or_insert(0) += 1;
            }
        }
    }
    counts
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

    /// One event of the kernel's trace, as it was returned.
    #[derive(Debug, Clone)]
    pub struct Entry {
        pub handle: usize,
        pub thread: u32,
        /// 1 an open, 2 a close, 3 a bad reference.
        pub kind: u32,
        pub stack: Vec<usize>,
    }

    /// The words before the first entry of a `PROCESS_HANDLE_TRACING_QUERY` answer, and the words
    /// of each entry. The query is { Handle (0 for all) @0, TotalTraces u32 @8, padding to 8,
    /// HandleTrace[] @16 }; each `PROCESS_HANDLE_TRACING_ENTRY` is { Handle @0, ClientId
    /// { UniqueProcess @8, UniqueThread @16 }, Type u32 @24, padding to 8, Stacks[16] @32 }, 160
    /// bytes on x64: read on this machine, an answer for one event is 176 bytes (16 + 160).
    const HEADER: usize = 2;
    const WORDS: usize = 20;
    /// `Type`'s values.
    const OPENED: u32 = 1;
    const CLOSED: u32 = 2;

    /// The events of an answer's buffer, in the order it holds them.
    pub fn parse(buffer: &[u64]) -> Vec<Entry> {
        let total = (buffer.get(1).copied().unwrap_or(0) & 0xFFFF_FFFF) as usize;
        (0..total)
            .map(|n| HEADER + n * WORDS)
            .filter(|at| at + WORDS <= buffer.len())
            .map(|at| Entry {
                handle: buffer[at] as usize,
                thread: buffer[at + 2] as u32,
                kind: (buffer[at + 3] & 0xFFFF_FFFF) as u32,
                stack: buffer[at + 4..at + WORDS]
                    .iter()
                    .map(|frame| *frame as usize)
                    .take_while(|frame| *frame != 0)
                    .collect(),
            })
            .collect()
    }

    /// Every event the kernel's trace holds, newest first (as the kernel answers).
    pub fn entries() -> Vec<Entry> {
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
        parse(&buffer)
    }

    /// The handles `events` (newest first) show opened and not closed since, oldest first. A
    /// close ends the latest open of its handle value, since the system gives a value out again.
    pub fn open_in(events: Vec<Entry>) -> Vec<Opened> {
        let mut open: Vec<Opened> = Vec::new();
        for one in events.into_iter().rev() {
            match one.kind {
                OPENED => open.push(Opened {
                    handle: one.handle,
                    thread: one.thread,
                    stack: one.stack,
                }),
                CLOSED => {
                    if let Some(gone) = open.iter().rposition(|old| old.handle == one.handle) {
                        open.remove(gone);
                    }
                }
                _ => {}
            }
        }
        open
    }

    /// Every handle the kernel noted opened (and not closed since) in its trace, oldest first.
    /// The kernel keeps a ring of the last few thousand events.
    pub fn still_open() -> Vec<Opened> {
        open_in(entries())
    }

    /// Opens an event from a function of its own, and says an address inside that function: what
    /// a trace with frames must name, and what the decoder's check names without the kernel.
    #[inline(never)]
    fn the_trace_self_check_opens_this() -> (HANDLE, usize) {
        let mut here = [std::ptr::null_mut::<core::ffi::c_void>(); 1];
        // SAFETY: an unnamed event, closed by the caller; a buffer of one frame.
        let event = unsafe {
            // Skipping the binding's own frame: the one left is inside this function.
            windows::Win32::System::Diagnostics::Debug::RtlCaptureStackBackTrace(1, &mut here, None);
            windows::Win32::System::Threading::CreateEventW(None, true, false, None)
        }
        .expect("an event");
        (event, here[0] as usize)
    }

    /// The decoder, with no kernel: a buffer laid out as `PROCESS_HANDLE_TRACING_QUERY` is
    /// documented (newest event first, as the kernel answers) is read back as the events put
    /// in it, a close ends its handle's open and no other, and the frames of an open that stays
    /// are named by dbghelp as the function that made them.
    pub fn decode_check() {
        let (event, inside) = the_trace_self_check_opens_this();
        // SAFETY: the event made above.
        let _ = unsafe { CloseHandle(event) };
        let mut buffer = vec![0u64; HEADER + 4 * WORDS];
        buffer[1] = 4;
        let mut put = |n: usize, handle: u64, thread: u64, kind: u32, frames: &[usize]| {
            let at = HEADER + n * WORDS;
            buffer[at] = handle;
            buffer[at + 1] = 4242;
            buffer[at + 2] = thread;
            buffer[at + 3] = u64::from(kind);
            for (slot, frame) in frames.iter().enumerate() {
                buffer[at + 4 + slot] = *frame as u64;
            }
        };
        // Newest first: a close of 0x44 that ends the open below it, a close of 0x50 whose open
        // the ring no longer holds, 0x44's open, and an open of 0x40 with frames that stays.
        put(0, 0x44, 7, CLOSED, &[]);
        put(1, 0x50, 8, CLOSED, &[]);
        put(2, 0x44, 7, OPENED, &[inside + 1]);
        put(3, 0x40, 9, OPENED, &[inside, inside + 2, inside + 3]);
        let events = parse(&buffer);
        assert_eq!(events.len(), 4, "the decoder read {events:?}");
        assert_eq!(
            (events[3].handle, events[3].thread, events[3].kind, events[3].stack.clone()),
            (0x40, 9, OPENED, vec![inside, inside + 2, inside + 3]),
            "the decoder misread an event with frames: {events:?}"
        );
        assert_eq!(
            (events[0].handle, events[0].kind),
            (0x44, CLOSED),
            "the decoder misread a close: {events:?}"
        );
        let stays = open_in(events);
        assert_eq!(
            stays.iter().map(|one| (one.handle, one.thread)).collect::<Vec<_>>(),
            vec![(0x40, 9)],
            "only the open that no close ends stays: {stays:?}"
        );
        let named = crate::symbols::named(&stays[0].stack);
        assert!(
            named.iter().any(|frame| frame.contains("the_trace_self_check_opens_this")),
            "the frames of an open were not named by their function: {named:?} ({})",
            crate::symbols::loaded_for(inside)
        );
    }

    /// Run in a process of its own (tracing, once on, makes a bad handle anywhere fatal): the
    /// kernel's trace lists a handle this process opens, by the thread that opened it, newest
    /// event first, and ends it when it is closed; and where the kernel gives frames, they name
    /// the function that opened it. Prints what it read; panics when the trace is misread.
    ///
    /// Windows 11 build 26300 gives none: every one of an event's 16 frames reads zero (checked
    /// with flags 0, 1, 2 and 4, with `PROCESS_HANDLE_TRACING_ENABLE_EX`'s slots, and asking for
    /// one handle alone), while handle, thread and type read right. The check says so rather
    /// than passing as if it had read frames.
    pub fn self_check() {
        start();
        let (event, _) = the_trace_self_check_opens_this();
        // SAFETY: a handle to this process, closed at once.
        let other = unsafe {
            windows::Win32::System::Threading::OpenProcess(
                windows::Win32::System::Threading::PROCESS_QUERY_LIMITED_INFORMATION,
                false,
                GetCurrentProcessId(),
            )
        }
        .expect("this process");
        // SAFETY: the handle made above.
        let _ = unsafe { CloseHandle(other) };
        let events = entries();
        let place = |handle: usize, kind: u32| {
            events
                .iter()
                .position(|one| one.handle == handle && one.kind == kind)
        };
        let opened = place(event.0 as usize, OPENED)
            .unwrap_or_else(|| panic!("the trace lists no open of the event: {events:?}"));
        let closed = place(other.0 as usize, CLOSED)
            .unwrap_or_else(|| panic!("the trace lists no close of the process handle: {events:?}"));
        assert!(
            closed < opened,
            "the trace is not newest first: the process handle closed after the event opened sits at {closed}, the open at {opened}: {events:?}"
        );
        // SAFETY: a thread id, no handle.
        let ours = unsafe { windows::Win32::System::Threading::GetCurrentThreadId() };
        assert_eq!(
            events[opened].thread, ours,
            "the trace names another thread as the event's opener: {:?}",
            events[opened]
        );
        assert!(
            still_open().iter().any(|one| one.handle == event.0 as usize),
            "an open handle is not listed as open"
        );
        let frames = &events[opened].stack;
        if frames.is_empty() {
            println!("trace self-check: this Windows build's trace carries no frames; handle, thread and type read right");
        } else {
            let named = crate::symbols::named(frames);
            println!("trace self-check: opened by {named:?}");
            assert!(
                named.iter().any(|frame| frame.contains("the_trace_self_check_opens_this")),
                "the trace's frames did not name the opening function: {named:?}"
            );
        }
        // SAFETY: the event made above.
        let _ = unsafe { CloseHandle(event) };
        assert!(
            !still_open().iter().any(|one| one.handle == event.0 as usize),
            "a closed handle is still listed as open"
        );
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
        if before
            .iter()
            .any(|old| old.handle == one.handle && old.thread == one.thread && old.stack == one.stack)
        {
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
        // The kernel's frames are empty on some builds, so the thread's own start says whose it
        // is: the function its thread began in.
        let thread = match began_in(one.thread) {
            Some(start) => format!("{thread}, began in {start}"),
            None => thread,
        };
        let entry = groups.entry((kind, thread)).or_insert((0, one.stack.clone()));
        entry.0 += 1;
    }
    groups
        .into_iter()
        .map(|((kind, thread), (count, stack))| {
            let said = if stack.is_empty() {
                "the kernel gave no frames".to_string()
            } else {
                frames(&stack).join(" < ")
            };
            format!("{count} x {kind} opened by {thread}: {said}")
        })
        .collect()
}

/// Where a thread that still runs began, named by dbghelp.
pub fn began_in(tid: u32) -> Option<String> {
    // SAFETY: opened, asked and closed here.
    let thread = unsafe { OpenThread(THREAD_QUERY_INFORMATION, false, tid) }.ok()?;
    let at = start_of(thread);
    // SAFETY: the handle opened above.
    let _ = unsafe { CloseHandle(thread) };
    at.map(|address| crate::symbols::named(&[address]).join(" < "))
}
