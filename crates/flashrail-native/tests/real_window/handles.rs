//! The kernel handles and threads this process holds, for a cycle case whose counts moved: the
//! types two readings disagree on, and the threads' names and where each began, say whose the
//! handles are.
//!
//! The census itself (handles by type, threads by where they began) is the core's cycle gate's
//! too, so it is one file, `crates/flashrail-core/tests/census/handles.rs`, included here; what
//! only this suite needs (USER objects by type, kernel handle tracing) is below.

use std::collections::BTreeMap;

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, OpenThread, THREAD_QUERY_INFORMATION,
};

#[path = "../../../flashrail-core/tests/census/handles.rs"]
mod census;
pub use census::*;

#[link(name = "ntdll")]
unsafe extern "system" {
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

/// `PROCESSINFOCLASS`'s handle tracing.
const HANDLE_TRACING: u32 = 32;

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
