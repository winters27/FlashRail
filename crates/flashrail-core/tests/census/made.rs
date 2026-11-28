//! Who made each kernel handle this process holds, caught as it is made, and the cycle gates'
//! judgement of them: the real-window suite's (`tests/real_window/gate.rs`) and the core's
//! (`tests/memory.rs`) both include this file by `#[path]`, so the two gates judge kernel handles
//! by one rule (D245, D246).
//!
//! **How.** Every `ntdll` export that gives this process a new handle ([`specs`]: `NtCreateEvent`,
//! `NtOpenKey`, `NtDuplicateObject`, ...) and `NtClose` are hooked inline, in the test
//! executable's process only and only while a case asks for it ([`install`], [`remove`]). The
//! first 16 bytes of each syscall stub (`mov r10, rcx; mov eax, n; test byte [7FFE0308], 1`)
//! become a jump to a hook taking the same arguments, which calls a copy of those 16 bytes ending
//! in a jump back to the stub's own `jne` and `syscall`: the kernel sees the call that was made,
//! and its status is returned unchanged. A handle the call gave is noted with the stack that
//! asked for it (`RtlCaptureStackBackTrace` from the hook itself, its own frame skipped, up to
//! [`DEPTH`] frames) in a table of this file's static memory, and a close forgets it. A hook
//! allocates nothing, opens no handle and takes no lock but its table's SRW lock, held for a copy.
//!
//! **Whose.** Flashrail's code is this executable's image and every module loaded from outside
//! `%SystemRoot%` (a DLL Flashrail ships, such as DirectML, whisper or ggml, and any DLL another
//! program injects), kept as ranges that the loader's notifications keep current ([`OURS`]).
//! The maker is the first frame outside Windows' handle layer (`ntdll`, `kernelbase`,
//! `kernel32`): the code that called `CreateEventW`, `RegOpenKeyExW` or the `Nt` call itself, by
//! module and offset. In Flashrail's code it is Flashrail's ([`Maker::Flashrail`]); in a module of
//! Windows' with Flashrail's code further down the stack it was made on Flashrail's call, and is
//! Flashrail's too ([`Maker::ForFlashrail`]): a COM object, a socket or a shell interface
//! Flashrail keeps keeps these. With none of Flashrail's code on the stack it is Windows' own
//! ([`Maker::Windows`]), made by a thread of Windows' on a clock of its own. A handle the gate's
//! own reading makes on its thread is the gate's ([`Maker::Gate`], [`reading`]). A handle open now
//! that no hook saw made is [`Maker::Unseen`]: one made before the hooks went in, by a path that
//! gives a handle without one of these calls returning it (the kernel's, see [`UNHOOKED`]), or one
//! whose stack could not be read.
//!
//! **The judgement** ([`judged`]), at every reading against the first: notes that lost track
//! fail; Flashrail's handles (both makers) by who made them, so one going cannot pay for another
//! coming; Windows' by the thread that made each: a thread begun after the first reading takes
//! its own with it while it lives, and the rest are held level by type and caller place; the
//! handles no hook saw made, by type, less what the kernel puts in for each GUI thread
//! ([`EACH_GUI_THREAD`]); and what `user32` makes for a thread turning GUI ([`GUI_THREAD_MAKES`])
//! goes with that thread.

#![allow(dead_code)]

use std::cell::UnsafeCell;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Diagnostics::Debug::{CONTEXT, CONTEXT_CONTROL_AMD64};

type Raw = *mut core::ffi::c_void;

#[link(name = "ntdll")]
unsafe extern "system" {
    fn RtlCaptureStackBackTrace(skip: u32, count: u32, frames: *mut Raw, hash: *mut u32) -> u16;
    fn RtlAcquireSRWLockExclusive(lock: *mut Raw);
    fn RtlReleaseSRWLockExclusive(lock: *mut Raw);
    fn NtQuerySystemInformation(
        class: u32,
        info: *mut core::ffi::c_void,
        length: u32,
        returned: *mut u32,
    ) -> i32;
    fn NtQueryInformationProcess(
        process: HANDLE,
        class: u32,
        info: *mut core::ffi::c_void,
        length: u32,
        returned: *mut u32,
    ) -> i32;
}

/// `LdrRegisterDllNotification`, which ntdll exports but its import library does not name.
type RegisterLoads = unsafe extern "system" fn(
    u32,
    unsafe extern "system" fn(u32, *const Loaded, Raw),
    Raw,
    *mut Raw,
) -> i32;

// Called bare, not through the `windows` crate's wrappers: a failed call there builds an error
// that may load a module, which must never happen while other threads are stopped ([`stopped`]).
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentThreadId() -> u32;
    fn GetCurrentProcessId() -> u32;
    fn GetProcessId(process: HANDLE) -> u32;
    fn GetLastError() -> u32;
    fn SetLastError(error: u32);
    fn OpenThread(access: u32, inherit: i32, tid: u32) -> HANDLE;
    fn SuspendThread(thread: HANDLE) -> u32;
    fn ResumeThread(thread: HANDLE) -> u32;
    fn GetThreadContext(thread: HANDLE, context: *mut CONTEXT) -> i32;
    fn SetThreadContext(thread: HANDLE, context: *const CONTEXT) -> i32;
    fn CloseHandle(handle: HANDLE) -> i32;
    fn VirtualAlloc(at: *const core::ffi::c_void, size: usize, kind: u32, protect: u32) -> Raw;
    fn VirtualProtect(
        at: *const core::ffi::c_void,
        size: usize,
        protect: u32,
        old: *mut u32,
    ) -> i32;
    fn FlushInstructionCache(process: HANDLE, at: *const core::ffi::c_void, size: usize) -> i32;
    fn Sleep(ms: u32);
    fn K32EnumProcessModules(
        process: HANDLE,
        modules: *mut Raw,
        size: u32,
        needed: *mut u32,
    ) -> i32;
    fn GetModuleFileNameW(module: Raw, name: *mut u16, size: u32) -> u32;
    fn GetSystemWindowsDirectoryW(buffer: *mut u16, size: u32) -> u32;
}

/// The paths that give this process a handle with no call these hooks cover returning it, each
/// with why it is not hooked: what a handle counted [`Maker::Unseen`] that moved came by.
pub const UNHOOKED: &[(&str, &str)] = &[
    (
        "win32k (win32u.dll's NtUser*, NtGdi*, NtDComposition*: Desktop, WindowStation, Dxgk* objects)",
        "another module's stubs, and their handle outputs are undocumented",
    ),
    (
        "ETW registration (NtTraceControl)",
        "the handle is written inside an output buffer whose layout depends on the function code",
    ),
    (
        "a handle carried in an ALPC message's handle attribute (NtAlpcSendWaitReceivePort)",
        "the kernel puts it in the table as the message is received, inside the attributes buffer",
    ),
    (
        "another process's DuplicateHandle into this one, and the kernel's own insertions",
        "no call of this process makes them",
    ),
];

/// What the kernel puts in the handle table for each GUI thread, with no call returning it (so no
/// hook sees it made) and takes out when the thread ends: measured by [`self_check`].
pub const EACH_GUI_THREAD: &[&str] = &["Event", "IoCompletion"];

/// What a hooked call makes, on a thread's own stack, the first time that thread calls into
/// `user32` and turns GUI, and closes when the thread ends: measured by [`self_check`] (a thread of
/// Flashrail's turning GUI). It goes with that thread coming or going, in [`judged`].
pub const GUI_THREAD_MAKES: &[&str] = &[];

/// How many frames a hook captures: enough that a Flashrail frame under a deep driver or shell
/// stack is found (2 KB of the calling thread's stack), and how many a note keeps.
pub const DEPTH: usize = 256;
const KEPT: usize = 16;
/// How many frames of a handle's stack, from its call site on, tell it from another's.
const IDENTITY: usize = 4;
/// Handle values are multiples of four from four up; the table holds the first 65,536.
const SLOTS: usize = 1 << 16;

const DUPLICATE_CLOSE_SOURCE: usize = 1;
/// `PROCESS_QUERY_LIMITED_INFORMATION`.
const QUERY_LIMITED: usize = 0x1000;

/// Who asked for a handle.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Maker {
    /// No hook saw it made, or the stack that made it could not be read.
    Unseen = 0,
    /// Flashrail's code asked for it.
    Flashrail,
    /// A module of Windows' asked for it, with Flashrail's code further down the stack.
    ForFlashrail,
    /// A module of Windows' asked for it, with none of Flashrail's code on the stack: a thread of
    /// Windows' own, or Windows' handle layer itself.
    Windows,
    /// The gate's own reading asked for it, on the thread reading ([`reading`]).
    Gate,
}

/// What a hooked call gives.
#[derive(Clone, Copy, Debug)]
enum Made {
    /// A handle at the argument of this index, of the type named when the call fixes one.
    Out(usize, Option<&'static str>),
    /// Two handles of two types (`NtCreateUserProcess`: the process and its first thread).
    Two(usize, usize),
    /// `NtDuplicateObject`: a handle in the target process, and the source closed when asked.
    Duplicate,
    /// `NtClose`.
    Close,
}

struct Spec {
    index: usize,
    name: &'static str,
    made: Made,
    hook: usize,
}

/// One note: which handle, when (`seq`, 0 for an empty slot), on which thread and where that
/// thread began, by which hook, who made it, the maker's frame, and the frames kept: from the
/// maker on, or for [`Maker::ForFlashrail`] from the first frame of Flashrail's on.
#[derive(Clone, Copy)]
struct Slot {
    seq: u64,
    handle: usize,
    tid: u32,
    hook: u16,
    maker: Maker,
    start: usize,
    caller: usize,
    frames: [usize; KEPT],
}

const EMPTY: Slot = Slot {
    seq: 0,
    handle: 0,
    tid: 0,
    hook: 0,
    maker: Maker::Unseen,
    start: 0,
    caller: 0,
    frames: [0; KEPT],
};

/// A note written over, for the report: the hook, maker, maker's frame and thread of the note
/// whose close no hook saw, and the hook whose handle took its value.
#[derive(Clone, Copy)]
struct Lost {
    hook: u16,
    maker: Maker,
    caller: usize,
    tid: u32,
    by: u16,
}

const LOST: usize = 16;

struct Inner {
    slots: [Slot; SLOTS],
    /// The last notes written over.
    lost: [Lost; LOST],
    /// Moves with every note, every forgetting and every close: a census read across a change
    /// is read again.
    generation: u64,
    next: u64,
    occupied: usize,
    /// Notes written over a note whose handle no hook saw closed.
    overwritten: usize,
    /// Handles past the table, never noted.
    overflow: usize,
}

struct Table {
    lock: UnsafeCell<Raw>,
    inner: UnsafeCell<Inner>,
}

// SAFETY: `inner` is only reached with `lock` held ([`locked`]).
unsafe impl Sync for Table {}

static TABLE: Table = Table {
    lock: UnsafeCell::new(std::ptr::null_mut()),
    inner: UnsafeCell::new(Inner {
        slots: [EMPTY; SLOTS],
        lost: [Lost {
            hook: 0,
            maker: Maker::Unseen,
            caller: 0,
            tid: 0,
            by: 0,
        }; LOST],
        generation: 0,
        next: 0,
        occupied: 0,
        overwritten: 0,
        overflow: 0,
    }),
};

fn locked<T>(work: impl FnOnce(&mut Inner) -> T) -> T {
    // SAFETY: an SRW lock in static memory, released below; nothing inside the work panics or
    // calls out.
    unsafe { RtlAcquireSRWLockExclusive(TABLE.lock.get()) };
    // SAFETY: the lock is held.
    let out = work(unsafe { &mut *TABLE.inner.get() });
    // SAFETY: acquired above.
    unsafe { RtlReleaseSRWLockExclusive(TABLE.lock.get()) };
    out
}

/// The hooks' specs, set once by the first [`install`].
static SPECS: OnceLock<Vec<Spec>> = OnceLock::new();
/// Each hook's trampoline: the stub's first 16 bytes and a jump back into it.
static TRAMPOLINES: [AtomicUsize; 128] = [const { AtomicUsize::new(0) }; 128];
/// Windows' handle layer, as (start, end).
static LAYER: [AtomicUsize; 6] = [const { AtomicUsize::new(0) }; 6];
/// How many ranges [`OURS`] can hold.
const RANGES: usize = 64;
/// Flashrail's code, as (start, end): this executable's image first, then every module loaded
/// from outside `%SystemRoot%`. A range of a module unloaded is (0, 0).
static OURS: [AtomicUsize; 2 * RANGES] = [const { AtomicUsize::new(0) }; 2 * RANGES];
/// `%SystemRoot%`, in capitals, with its trailing backslash.
static SYSTEM_ROOT: OnceLock<Vec<u16>> = OnceLock::new();
static PROCESS: AtomicU32 = AtomicU32::new(0);
/// The thread putting the hooks in or taking them out, whose own calls meanwhile pass unnoted:
/// it must never wait on a lock a stopped thread holds.
static PATCHER: AtomicU32 = AtomicU32::new(0);
/// The thread a gate's reading runs on while it reads ([`reading`]): what it makes meanwhile is
/// the gate's.
static READER: AtomicU32 = AtomicU32::new(0);
static ON: AtomicBool = AtomicBool::new(false);
/// Whether the loader's notifications keep [`OURS`] current.
static WATCHING_LOADS: AtomicBool = AtomicBool::new(false);

/// Each stub hooked: where, its own 16 bytes, the 16 that jump to the hook, its trampoline and its
/// hook.
struct Placed {
    stub: usize,
    original: [u8; 16],
    patch: [u8; 16],
    trampoline: usize,
    hook: usize,
}

static PLACED: Mutex<Vec<Placed>> = Mutex::new(Vec::new());
/// The exports not hooked, each with why: not in this build's `ntdll`, or not a plain stub.
static LEFT: Mutex<Vec<(&'static str, String)>> = Mutex::new(Vec::new());

fn in_range(address: usize, range: &[AtomicUsize]) -> bool {
    range.chunks(2).any(|pair| {
        let (start, end) = (
            pair[0].load(Ordering::Relaxed),
            pair[1].load(Ordering::Relaxed),
        );
        start <= address && address < end
    })
}

/// Whether `address` is in Flashrail's code: this executable or a module from outside
/// `%SystemRoot%`.
fn in_ours(address: usize) -> bool {
    in_range(address, &OURS)
}

fn in_layer(address: usize) -> bool {
    in_range(address, &LAYER)
}

/// Adds a module's range to Flashrail's code, once.
fn add_ours(start: usize, end: usize) {
    for pair in OURS.chunks(2) {
        if pair[0].load(Ordering::SeqCst) == start {
            pair[1].store(end, Ordering::SeqCst);
            return;
        }
    }
    for pair in OURS.chunks(2) {
        if pair[0]
            .compare_exchange(0, start, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            pair[1].store(end, Ordering::SeqCst);
            return;
        }
    }
}

fn remove_ours(start: usize) {
    for pair in OURS.chunks(2) {
        if pair[0].load(Ordering::SeqCst) == start {
            pair[1].store(0, Ordering::SeqCst);
            pair[0].store(0, Ordering::SeqCst);
        }
    }
}

/// Whether a module's path lies under `%SystemRoot%`, compared without case (the path's
/// letters folded to capitals as ASCII, which every path under it is).
fn under_system_root(path: &[u16]) -> bool {
    let Some(root) = SYSTEM_ROOT.get() else {
        return false;
    };
    path.len() > root.len()
        && path
            .iter()
            .zip(root)
            .all(|(unit, want)| fold(*unit) == *want)
}

fn fold(unit: u16) -> u16 {
    if (u16::from(b'a')..=u16::from(b'z')).contains(&unit) {
        unit - 32
    } else {
        unit
    }
}

/// `LDR_DLL_NOTIFICATION_DATA`, the same for a load and an unload.
#[repr(C)]
struct Loaded {
    flags: u32,
    full: *const UnicodeString,
    base_name: *const UnicodeString,
    base: Raw,
    size: u32,
}

#[repr(C)]
struct UnicodeString {
    length: u16,
    maximum: u16,
    buffer: *const u16,
}

/// The loader's word of a module loaded (1) or unloaded (2): a module from outside
/// `%SystemRoot%` joins or leaves Flashrail's code. Runs under the loader's lock, so it allocates
/// nothing and calls nothing.
unsafe extern "system" fn loads(reason: u32, data: *const Loaded, _: Raw) {
    // SAFETY: the loader's own data for this notification, valid during it.
    let Some(data) = (unsafe { data.as_ref() }) else {
        return;
    };
    let base = data.base as usize;
    match reason {
        1 => {
            // SAFETY: the loader's own name of the module, valid during the notification.
            let path = unsafe {
                data.full
                    .as_ref()
                    .filter(|name| !name.buffer.is_null())
                    .map(|name| {
                        std::slice::from_raw_parts(name.buffer, usize::from(name.length) / 2)
                    })
            };
            if path.is_some_and(|path| !under_system_root(path)) {
                add_ours(base, base + data.size as usize);
            }
        }
        2 => remove_ours(base),
        _ => {}
    }
}

/// Fills [`OURS`]: this executable, then every module loaded now from outside `%SystemRoot%`, and
/// from here on every one the loader loads or unloads.
fn learn_ours() -> Result<(), String> {
    let mut root = [0u16; 260];
    // SAFETY: a buffer of its own length.
    let length = unsafe { GetSystemWindowsDirectoryW(root.as_mut_ptr(), root.len() as u32) };
    if length == 0 || length as usize >= root.len() {
        return Err("%SystemRoot% could not be read".to_string());
    }
    let mut folded: Vec<u16> = root[..length as usize].iter().map(|u| fold(*u)).collect();
    if folded.last() != Some(&u16::from(b'\\')) {
        folded.push(u16::from(b'\\'));
    }
    let _ = SYSTEM_ROOT.set(folded);
    let exe = image(module(windows::core::PCWSTR::null()).ok_or("this executable")?);
    add_ours(exe.0, exe.1);
    if !WATCHING_LOADS.swap(true, Ordering::SeqCst) {
        let ntdll = module(windows::core::w!("ntdll.dll")).ok_or("ntdll")?;
        // SAFETY: an export of a loaded module, by name, of the type it has.
        let register: RegisterLoads = unsafe {
            std::mem::transmute(
                windows::Win32::System::LibraryLoader::GetProcAddress(
                    windows::Win32::Foundation::HMODULE(ntdll as Raw),
                    windows::core::s!("LdrRegisterDllNotification"),
                )
                .ok_or("ntdll has no LdrRegisterDllNotification")?,
            )
        };
        let mut cookie: Raw = std::ptr::null_mut();
        // SAFETY: a callback of this file that lives as long as the process; never unregistered.
        let status = unsafe { register(0, loads, std::ptr::null_mut(), &mut cookie) };
        if status < 0 {
            return Err(format!(
                "the loader's notifications could not be had: {status:#x}"
            ));
        }
    }
    let mut modules = vec![std::ptr::null_mut::<core::ffi::c_void>(); 1024];
    let mut needed = 0u32;
    // SAFETY: a buffer of the size given, for this process.
    let listed = unsafe {
        K32EnumProcessModules(
            HANDLE(-1isize as Raw),
            modules.as_mut_ptr(),
            (modules.len() * std::mem::size_of::<Raw>()) as u32,
            &mut needed,
        )
    };
    if listed == 0 {
        return Err("this process's modules could not be listed".to_string());
    }
    let count = (needed as usize / std::mem::size_of::<Raw>()).min(modules.len());
    for one in &modules[..count] {
        let mut name = [0u16; 1024];
        // SAFETY: a buffer of its own length, for a module just listed.
        let length = unsafe { GetModuleFileNameW(*one, name.as_mut_ptr(), name.len() as u32) };
        if length == 0 {
            continue;
        }
        if !under_system_root(&name[..length as usize]) {
            let (start, end) = image(*one as usize);
            add_ours(start, end);
        }
    }
    Ok(())
}

/// The modules counted as Flashrail's code now, by file name: for a report.
pub fn ours() -> Vec<String> {
    OURS.chunks(2)
        .filter(|pair| pair[0].load(Ordering::SeqCst) != 0)
        .map(|pair| crate::handles::place_of(pair[0].load(Ordering::SeqCst)))
        .map(|place| {
            place
                .split_once('+')
                .map_or(place.clone(), |(file, _)| file.to_string())
        })
        .collect()
}

fn made_of(index: usize) -> Option<Made> {
    SPECS
        .get()
        .and_then(|specs| specs.get(index))
        .map(|spec| spec.made)
}

/// Whether this thread is the one patching, whose calls pass unnoted.
fn passing() -> bool {
    let patcher = PATCHER.load(Ordering::SeqCst);
    // SAFETY: takes nothing.
    patcher != 0 && patcher == unsafe { GetCurrentThreadId() }
}

/// The handle a value names, when it can name one of this process's: not null, not a
/// pseudo-handle, its two tag bits (which the kernel ignores) cleared.
fn value(handle: usize) -> Option<usize> {
    let handle = handle & !3;
    (handle != 0 && handle < (1 << 32)).then_some(handle)
}

/// The process id a process handle names, read through a duplicate with query access when the
/// handle itself lacks it (made and closed through the trampolines, so no hook notes either).
/// 0 when neither answers.
fn process_id(process: usize) -> u32 {
    // SAFETY: a handle the call was given, asked for its process id only.
    let id = unsafe { GetProcessId(HANDLE(process as Raw)) };
    if id != 0 {
        return id;
    }
    let (duplicate, close) = (
        TRAMPOLINES[1].load(Ordering::Acquire),
        TRAMPOLINES[0].load(Ordering::Acquire),
    );
    if duplicate == 0 || close == 0 {
        return 0;
    }
    // SAFETY: NtDuplicateObject's and NtClose's trampolines, which take these arguments.
    let (duplicate, close): (
        unsafe extern "system" fn(usize, usize, usize, usize, usize, usize, usize) -> i32,
        unsafe extern "system" fn(usize) -> i32,
    ) = unsafe { (std::mem::transmute(duplicate), std::mem::transmute(close)) };
    let mut copy = 0usize;
    // SAFETY: a duplicate of the handle into this process with query access, closed below.
    let status = unsafe {
        duplicate(
            usize::MAX,
            process,
            usize::MAX,
            (&raw mut copy) as usize,
            QUERY_LIMITED,
            0,
            0,
        )
    };
    if status < 0 || copy == 0 {
        return 0;
    }
    // PROCESS_BASIC_INFORMATION: the process id is its fifth word.
    let mut basic = [0usize; 6];
    // SAFETY: a buffer of the class's size, for the duplicate made above.
    let asked = unsafe {
        NtQueryInformationProcess(
            HANDLE(copy as Raw),
            0,
            basic.as_mut_ptr().cast(),
            std::mem::size_of_val(&basic) as u32,
            std::ptr::null_mut(),
        )
    };
    // SAFETY: the duplicate made above.
    unsafe { close(copy) };
    if asked < 0 {
        0
    } else {
        basic[4] as u32
    }
}

fn is_self(process: usize) -> bool {
    if process == usize::MAX {
        return true;
    }
    // A failed read sets the thread's last error, which the caller of the hooked call must not
    // see.
    // SAFETY: takes nothing.
    let error = unsafe { GetLastError() };
    let id = process_id(process);
    // SAFETY: puts back what was read.
    unsafe { SetLastError(error) };
    id == PROCESS.load(Ordering::Relaxed)
}

/// The note of `handle` now, by its `seq`, or 0.
fn token(handle: usize) -> u64 {
    let Some(handle) = value(handle).filter(|handle| handle >> 2 < SLOTS) else {
        return 0;
    };
    locked(|table| {
        let slot = &table.slots[handle >> 2];
        if slot.seq != 0 && slot.handle == handle {
            slot.seq
        } else {
            0
        }
    })
}

/// A close went through: the table changed, and the note `token` named, if it is still that
/// one, goes. A note made since for a handle given the same value is another `seq` and stays.
fn forget(handle: usize, token: u64) {
    locked(|table| {
        table.generation += 1;
        if token != 0 {
            let slot = &mut table.slots[(handle & !3) >> 2];
            if slot.seq == token {
                *slot = EMPTY;
                table.occupied -= 1;
            }
        }
    });
}

/// Who made a handle whose stack is `frames`, given which frames are Windows' handle layer and
/// which Flashrail's: the maker, the maker's frame, and where the kept frames begin. An empty
/// stack is [`Maker::Unseen`], judged with the handles no hook saw made: only a stack read whole
/// inside Windows' code is Windows'.
fn classify(
    frames: &[usize],
    in_layer: impl Fn(usize) -> bool,
    in_ours: impl Fn(usize) -> bool,
) -> (Maker, usize, usize) {
    if frames.is_empty() {
        return (Maker::Unseen, 0, 0);
    }
    let at = frames.iter().position(|frame| !in_layer(*frame));
    let caller = at.map_or(0, |at| frames[at]);
    if caller != 0 && in_ours(caller) {
        return (Maker::Flashrail, caller, at.unwrap_or(0));
    }
    match frames.iter().position(|frame| in_ours(*frame)) {
        Some(ours) => (Maker::ForFlashrail, caller, ours),
        None => (Maker::Windows, caller, at.unwrap_or(0)),
    }
}

fn note(index: usize, handle: usize, frames: &[Raw]) {
    let Some(handle) = value(handle) else {
        return;
    };
    let mut all = [0usize; DEPTH];
    for (into, frame) in all.iter_mut().zip(frames) {
        *into = *frame as usize;
    }
    let all = &all[..frames.len()];
    let (mut maker, caller, from) = classify(all, in_layer, in_ours);
    // SAFETY: takes nothing.
    let tid = unsafe { GetCurrentThreadId() };
    if READER.load(Ordering::SeqCst) == tid {
        maker = Maker::Gate;
    }
    let mut kept = [0usize; KEPT];
    for (into, frame) in kept.iter_mut().zip(&all[from.min(all.len())..]) {
        *into = *frame;
    }
    let start = crate::handles::start_of(HANDLE(-2isize as Raw)).unwrap_or(0);
    locked(|table| {
        table.generation += 1;
        let at = handle >> 2;
        if at >= SLOTS {
            table.overflow += 1;
            return;
        }
        table.next += 1;
        let slot = &mut table.slots[at];
        if slot.seq != 0 {
            let lost = table.overwritten % LOST;
            table.lost[lost] = Lost {
                hook: slot.hook,
                maker: slot.maker,
                caller: slot.caller,
                tid: slot.tid,
                by: index as u16,
            };
            table.overwritten += 1;
        } else {
            table.occupied += 1;
        }
        *slot = Slot {
            seq: table.next,
            handle,
            tid,
            hook: index as u16,
            maker,
            start,
            caller,
            frames: kept,
        };
    });
}

/// The handle a call wrote at `out`.
fn written(out: usize) -> usize {
    // SAFETY: an output the call was given and has just written, as the call's contract says.
    unsafe { (out as *const usize).read_unaligned() }
}

fn before(index: usize, args: &[usize]) -> u64 {
    if passing() {
        return 0;
    }
    match made_of(index) {
        Some(Made::Close) => token(args[0]),
        Some(Made::Duplicate) if args[6] & DUPLICATE_CLOSE_SOURCE != 0 && is_self(args[0]) => {
            token(args[1])
        }
        _ => 0,
    }
}

fn wants_frames(index: usize, status: i32) -> bool {
    status >= 0 && !passing() && !matches!(made_of(index), Some(Made::Close) | None)
}

fn after(index: usize, args: &[usize], status: i32, token: u64, frames: &[Raw]) {
    if passing() {
        return;
    }
    match made_of(index) {
        Some(Made::Close) => {
            if status >= 0 {
                forget(args[0], token);
            }
        }
        Some(Made::Duplicate) => {
            // The source goes whatever the status, as `DuplicateHandle` documents.
            if args[6] & DUPLICATE_CLOSE_SOURCE != 0 && is_self(args[0]) {
                forget(args[1], token);
            }
            if status >= 0 && args[3] != 0 && is_self(args[2]) {
                note(index, written(args[3]), frames);
            }
        }
        Some(Made::Out(at, _)) => {
            if status >= 0 && args[at] != 0 {
                note(index, written(args[at]), frames);
            }
        }
        Some(Made::Two(first, second)) => {
            if status >= 0 {
                for at in [first, second] {
                    if args[at] != 0 {
                        note(index, written(args[at]), frames);
                    }
                }
            }
        }
        None => {}
    }
}

/// One hook per arity, monomorphised per hooked export (`I`, its index in [`specs`]). The stack
/// is captured here, in the hook itself, so the one frame skipped is the hook's and the first
/// kept is the code that called the stub. `system-unwind`: a call that raises (an invalid handle
/// closed under strict handle checks or a debugger) unwinds through the hook to the caller's own
/// handler, as it would through the stub.
macro_rules! arity {
    ($($hook:ident($($arg:ident),+);)*) => {$(
        unsafe extern "system-unwind" fn $hook<const I: usize>($($arg: usize),+) -> i32 {
            // SAFETY: the trampoline of hook I, written by `install` before any stub jumps here,
            // which takes exactly these arguments.
            let original: unsafe extern "system-unwind" fn($($arg: usize),+) -> i32 =
                unsafe { std::mem::transmute(TRAMPOLINES[I].load(Ordering::Acquire)) };
            let args = [$($arg),+];
            let token = before(I, &args);
            // SAFETY: the call as it was made.
            let status = unsafe { original($($arg),+) };
            if wants_frames(I, status) {
                let mut frames = [std::ptr::null_mut(); DEPTH];
                // SAFETY: a buffer of DEPTH frames.
                let got = unsafe {
                    RtlCaptureStackBackTrace(1, DEPTH as u32, frames.as_mut_ptr(), std::ptr::null_mut())
                };
                after(I, &args, status, token, &frames[..usize::from(got).min(DEPTH)]);
            } else {
                after(I, &args, status, token, &[]);
            }
            status
        }
    )*};
}

arity! {
    a1(p0);
    a3(p0, p1, p2);
    a4(p0, p1, p2, p3);
    a5(p0, p1, p2, p3, p4);
    a6(p0, p1, p2, p3, p4, p5);
    a7(p0, p1, p2, p3, p4, p5, p6);
    a8(p0, p1, p2, p3, p4, p5, p6, p7);
    a9(p0, p1, p2, p3, p4, p5, p6, p7, p8);
    a10(p0, p1, p2, p3, p4, p5, p6, p7, p8, p9);
    a11(p0, p1, p2, p3, p4, p5, p6, p7, p8, p9, p10);
    a14(p0, p1, p2, p3, p4, p5, p6, p7, p8, p9, p10, p11, p12, p13);
}

/// Every export hooked, with its arguments as `phnt` declares them for x64 and what it gives.
/// `NtClose` and `NtDuplicateObject` are first: [`process_id`] calls their trampolines.
fn specs() -> Vec<Spec> {
    use Made::{Close, Duplicate, Out, Two};
    macro_rules! spec {
        ($($index:literal $name:literal $arity:ident $made:expr;)*) => {
            vec![$(Spec {
                index: $index,
                name: $name,
                made: $made,
                hook: $arity::<$index> as *const () as usize,
            }),*]
        };
    }
    let ev = Some("Event");
    let file = Some("File");
    let key = Some("Key");
    let port = Some("ALPC Port");
    let token = Some("Token");
    spec! {
        0 "NtClose" a1 Close;
        1 "NtDuplicateObject" a7 Duplicate;
        2 "NtCreateEvent" a5 Out(0, ev);
        3 "NtOpenEvent" a3 Out(0, ev);
        4 "NtCreateEventPair" a3 Out(0, Some("EventPair"));
        5 "NtOpenEventPair" a3 Out(0, Some("EventPair"));
        6 "NtCreateMutant" a4 Out(0, Some("Mutant"));
        7 "NtOpenMutant" a3 Out(0, Some("Mutant"));
        8 "NtCreateSemaphore" a5 Out(0, Some("Semaphore"));
        9 "NtOpenSemaphore" a3 Out(0, Some("Semaphore"));
        10 "NtCreateTimer" a4 Out(0, Some("Timer"));
        11 "NtOpenTimer" a3 Out(0, Some("Timer"));
        12 "NtCreateTimer2" a5 Out(0, None);
        13 "NtCreateIRTimer" a3 Out(0, Some("IRTimer"));
        14 "NtCreateIoCompletion" a4 Out(0, Some("IoCompletion"));
        15 "NtOpenIoCompletion" a3 Out(0, Some("IoCompletion"));
        16 "NtCreateKeyedEvent" a4 Out(0, Some("KeyedEvent"));
        17 "NtOpenKeyedEvent" a3 Out(0, Some("KeyedEvent"));
        18 "NtCreateWaitCompletionPacket" a3 Out(0, Some("WaitCompletionPacket"));
        19 "NtCreateWorkerFactory" a10 Out(0, Some("TpWorkerFactory"));
        20 "NtCreateFile" a11 Out(0, file);
        21 "NtOpenFile" a6 Out(0, file);
        22 "NtCreateNamedPipeFile" a14 Out(0, file);
        23 "NtCreateMailslotFile" a8 Out(0, file);
        24 "NtCreateKey" a7 Out(0, key);
        25 "NtCreateKeyTransacted" a8 Out(0, key);
        26 "NtOpenKey" a3 Out(0, key);
        27 "NtOpenKeyEx" a4 Out(0, key);
        28 "NtOpenKeyTransacted" a4 Out(0, key);
        29 "NtOpenKeyTransactedEx" a5 Out(0, key);
        30 "NtCreateSection" a7 Out(0, Some("Section"));
        31 "NtCreateSectionEx" a9 Out(0, Some("Section"));
        32 "NtOpenSection" a3 Out(0, Some("Section"));
        33 "NtCreateThread" a8 Out(0, Some("Thread"));
        34 "NtCreateThreadEx" a11 Out(0, Some("Thread"));
        35 "NtOpenThread" a4 Out(0, Some("Thread"));
        36 "NtGetNextThread" a6 Out(5, Some("Thread"));
        37 "NtOpenProcess" a4 Out(0, Some("Process"));
        38 "NtGetNextProcess" a5 Out(4, Some("Process"));
        39 "NtCreateProcess" a8 Out(0, Some("Process"));
        40 "NtCreateProcessEx" a9 Out(0, Some("Process"));
        41 "NtCreateUserProcess" a11 Two(0, 1);
        42 "NtOpenProcessToken" a3 Out(2, token);
        43 "NtOpenProcessTokenEx" a4 Out(3, token);
        44 "NtOpenThreadToken" a4 Out(3, token);
        45 "NtOpenThreadTokenEx" a5 Out(4, token);
        46 "NtDuplicateToken" a6 Out(5, token);
        47 "NtFilterToken" a6 Out(5, token);
        48 "NtCreateLowBoxToken" a9 Out(0, token);
        49 "NtCreateDirectoryObject" a3 Out(0, Some("Directory"));
        50 "NtCreateDirectoryObjectEx" a5 Out(0, Some("Directory"));
        51 "NtOpenDirectoryObject" a3 Out(0, Some("Directory"));
        52 "NtCreateSymbolicLinkObject" a4 Out(0, Some("SymbolicLink"));
        53 "NtOpenSymbolicLinkObject" a3 Out(0, Some("SymbolicLink"));
        54 "NtCreateJobObject" a3 Out(0, Some("Job"));
        55 "NtOpenJobObject" a3 Out(0, Some("Job"));
        56 "NtCreateDebugObject" a4 Out(0, Some("DebugObject"));
        57 "NtAlpcCreatePort" a3 Out(0, port);
        58 "NtAlpcConnectPort" a11 Out(0, port);
        59 "NtAlpcConnectPortEx" a11 Out(0, port);
        60 "NtAlpcAcceptConnectPort" a9 Out(0, port);
        61 "NtAlpcOpenSenderProcess" a6 Out(0, Some("Process"));
        62 "NtAlpcOpenSenderThread" a6 Out(0, Some("Thread"));
        63 "NtConnectPort" a8 Out(0, None);
        64 "NtSecureConnectPort" a9 Out(0, None);
        65 "NtCreatePort" a5 Out(0, None);
        66 "NtCreateWaitablePort" a5 Out(0, None);
        67 "NtAcceptConnectPort" a6 Out(0, None);
        68 "NtCreateTransaction" a10 Out(0, None);
        69 "NtOpenTransaction" a5 Out(0, None);
        70 "NtCreateTransactionManager" a6 Out(0, None);
        71 "NtOpenTransactionManager" a6 Out(0, None);
        72 "NtCreateResourceManager" a7 Out(0, None);
        73 "NtOpenResourceManager" a5 Out(0, None);
        74 "NtCreateEnlistment" a8 Out(0, None);
        75 "NtOpenEnlistment" a5 Out(0, None);
        76 "NtCreateRegistryTransaction" a4 Out(0, None);
        77 "NtOpenRegistryTransaction" a3 Out(0, None);
        78 "NtCreatePrivateNamespace" a4 Out(0, None);
        79 "NtOpenPrivateNamespace" a4 Out(0, None);
        80 "NtOpenSession" a3 Out(0, None);
        81 "NtCreateProfile" a9 Out(0, None);
        82 "NtCreateProfileEx" a10 Out(0, None);
    }
}

/// Where a module begins and ends, from its own PE header.
fn image(base: usize) -> (usize, usize) {
    // SAFETY: a loaded module's own headers, mapped while it is loaded.
    unsafe {
        let nt = base + (*((base + 0x3C) as *const u32)) as usize;
        let size = *((nt + 4 + 20 + 56) as *const u32) as usize;
        (base, base + size)
    }
}

fn module(name: windows::core::PCWSTR) -> Option<usize> {
    // SAFETY: asks for a module already loaded; no reference is taken.
    unsafe { windows::Win32::System::LibraryLoader::GetModuleHandleW(name) }
        .ok()
        .map(|module| module.0 as usize)
}

/// Whether the 24 bytes at `stub` are the plain x64 syscall stub.
fn plain(stub: &[u8; 24]) -> bool {
    stub[0..4] == [0x4C, 0x8B, 0xD1, 0xB8]
        && stub[8..16] == [0xF6, 0x04, 0x25, 0x08, 0x03, 0xFE, 0x7F, 0x01]
        && stub[16..18] == [0x75, 0x03]
        && stub[18..21] == [0x0F, 0x05, 0xC3]
}

/// Writes `new` over the 16 bytes at `at` in one locked compare-and-swap, if they are `old`.
///
/// # Safety
/// `at` is 16-byte aligned and writable.
unsafe fn swap16(at: usize, old: [u8; 16], new: [u8; 16]) -> bool {
    let half = |bytes: &[u8]| u64::from_le_bytes(bytes.try_into().expect("8 bytes"));
    let (old_low, old_high) = (half(&old[..8]), half(&old[8..]));
    let (new_low, new_high) = (half(&new[..8]), half(&new[8..]));
    let (mut low, mut high) = (old_low, old_high);
    // SAFETY: the caller's; rbx is LLVM's, so it is swapped in and given back around the
    // instruction.
    unsafe {
        core::arch::asm!(
            "xchg {keep}, rbx",
            "lock cmpxchg16b xmmword ptr [{at}]",
            "mov rbx, {keep}",
            at = in(reg) at,
            keep = inout(reg) new_low => _,
            inout("rax") low,
            inout("rdx") high,
            in("rcx") new_high,
            options(nostack),
        );
    }
    low == old_low && high == old_high
}

/// The ids of this process's threads, read into `into` from `buffer` without allocating, or
/// `None` when the buffer is too small or this process is not listed.
fn threads_into(buffer: &mut [u64], into: &mut [u32]) -> Option<usize> {
    let mut returned = 0u32;
    // SAFETY: a buffer of the length given.
    let status = unsafe {
        NtQuerySystemInformation(
            5,
            buffer.as_mut_ptr().cast(),
            (buffer.len() * 8).min(u32::MAX as usize) as u32,
            &mut returned,
        )
    };
    if status < 0 {
        return None;
    }
    // SAFETY: the same buffer, read as bytes within its length.
    let bytes: &[u8] =
        unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast(), buffer.len() * 8) };
    let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().expect("4"));
    let long = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().expect("8"));
    let ours = u64::from(PROCESS.load(Ordering::Relaxed));
    let mut at = 0usize;
    loop {
        // SYSTEM_PROCESS_INFORMATION on x64, as `crate::handles::listed` reads it.
        if long(at + 0x50) == ours {
            let count = word(at + 4) as usize;
            if count > into.len() {
                return None;
            }
            for n in 0..count {
                into[n] = long(at + 0x100 + n * 0x50 + 48) as u32;
            }
            return Some(count);
        }
        let next = word(at) as usize;
        if next == 0 {
            return None;
        }
        at += next;
    }
}

/// `GetThreadContext` needs its CONTEXT 16-byte aligned, which the binding's type alone is not.
#[repr(C, align(16))]
struct Aligned(CONTEXT);

/// Where a thread stopped at `rip` goes on once the 16 bytes at `stub` were rewritten: going in
/// (`forward`), from inside the stub's own first 16 bytes to the same offset in its trampoline,
/// which holds them; coming out, from between the patch's two instructions (its `mov rax, hook`
/// done) on to the hook its `jmp rax` was taking. `None` where the thread stays.
fn moved_rip(
    rip: usize,
    stub: usize,
    trampoline: usize,
    hook: usize,
    forward: bool,
) -> Option<usize> {
    if rip <= stub || rip >= stub + 16 {
        return None;
    }
    if forward {
        Some(trampoline + (rip - stub))
    } else {
        (rip == stub + 10).then_some(hook)
    }
}

/// What a rewrite may ask while every other thread is stopped: which threads began since they
/// were stopped.
struct Alone<'a> {
    buffer: &'a mut [u64],
    ids: &'a mut [u32],
    stopped: &'a [u32],
    me: u32,
}

impl Alone<'_> {
    /// The threads of this process begun since the others were stopped, written into `into`
    /// (as many as fit), and how many there are; `None` when the list could not be read.
    fn begun(&mut self, into: &mut [u32]) -> Option<usize> {
        let listed = threads_into(self.buffer, self.ids)?;
        let mut count = 0usize;
        for &tid in &self.ids[..listed] {
            if tid == self.me || self.stopped.contains(&tid) {
                continue;
            }
            if count < into.len() {
                into[count] = tid;
            }
            count += 1;
        }
        Some(count)
    }
}

/// Runs `work` with every other thread of this process stopped where none is inside the first 16
/// bytes of a stub in `stubs`, so no thread runs a stub half old and half new; `work` answers
/// false to have the threads let go and the whole tried again (a thread began meanwhile). Between
/// the first stop and the last resume nothing allocates, loads a module or waits on a lock another
/// thread may hold; this thread's own calls into the hooks pass unnoted meanwhile.
fn stopped(stubs: &[usize], work: &mut dyn FnMut(&mut Alone) -> bool) -> Result<(), String> {
    const MOST: usize = 2048;
    // Suspend and resume, get and set context, query.
    const ACCESS: u32 = 0x0002 | 0x0008 | 0x0010 | 0x0040;
    // SAFETY: takes nothing.
    let me = unsafe { GetCurrentThreadId() };
    PATCHER.store(me, Ordering::SeqCst);
    #[derive(Clone, Copy)]
    enum Why {
        List,
        Context(u32),
        Inside(u32, usize),
        Begun,
    }
    let mut buffer = vec![0u64; 1 << 17];
    let mut spare = vec![0u64; 1 << 18];
    let mut grow = true;
    let mut why = Why::List;
    let mut result = Err(String::new());
    for _ in 0..2_000 {
        let mut ids = [0u32; MOST];
        while threads_into(&mut buffer, &mut ids).is_none() {
            buffer = vec![0u64; buffer.len() * 2];
        }
        if grow {
            // Room for what the system starts while this thread stops the rest.
            buffer = vec![0u64; buffer.len() * 2];
            spare = vec![0u64; buffer.len() * 2];
        }
        let mut held = [HANDLE::default(); MOST];
        let mut tids = [0u32; MOST];
        let mut count = 0usize;
        let mut full = false;
        loop {
            let Some(listed) = threads_into(&mut buffer, &mut ids) else {
                full = true;
                break;
            };
            let mut more = false;
            for &tid in &ids[..listed] {
                if tid == me || tids[..count].contains(&tid) {
                    continue;
                }
                if count == MOST {
                    full = true;
                    break;
                }
                // SAFETY: a thread of this process, closed after it is resumed.
                let thread = unsafe { OpenThread(ACCESS, 0, tid) };
                if thread.is_invalid() {
                    continue;
                }
                // SAFETY: the handle just opened.
                if unsafe { SuspendThread(thread) } == u32::MAX {
                    // SAFETY: the same.
                    unsafe { CloseHandle(thread) };
                    continue;
                }
                held[count] = thread;
                tids[count] = tid;
                count += 1;
                more = true;
            }
            if !more || full {
                break;
            }
        }
        grow = full;
        let mut busy = full;
        if full {
            why = Why::List;
        }
        for (thread, tid) in held[..count].iter().zip(tids) {
            if busy {
                break;
            }
            // SAFETY: an aligned CONTEXT, its flags set, for a stopped thread (the call waits
            // until it is stopped).
            let mut context: Aligned = unsafe { std::mem::zeroed() };
            context.0.ContextFlags = CONTEXT_CONTROL_AMD64;
            if unsafe { GetThreadContext(*thread, &mut context.0) } == 0 {
                why = Why::Context(tid);
                busy = true;
                break;
            }
            let rip = context.0.Rip as usize;
            busy = stubs.iter().any(|stub| rip > *stub && rip < stub + 16);
            if busy {
                why = Why::Inside(tid, rip);
            }
        }
        if !busy {
            let mut alone = Alone {
                buffer: &mut spare,
                ids: &mut ids,
                stopped: &tids[..count],
                me,
            };
            if !work(&mut alone) {
                why = Why::Begun;
                busy = true;
            }
        }
        for thread in &held[..count] {
            // SAFETY: the threads stopped above, each resumed once and closed.
            unsafe {
                ResumeThread(*thread);
                CloseHandle(*thread);
            }
        }
        if !busy {
            result = Ok(());
            break;
        }
        // SAFETY: takes nothing.
        unsafe { Sleep(1) };
    }
    PATCHER.store(0, Ordering::SeqCst);
    result.map_err(|_| {
        let last = match why {
            Why::List => "this process's threads did not fit the list".to_string(),
            Why::Context(tid) => format!("thread {tid}'s context could not be read"),
            Why::Inside(tid, rip) => format!("thread {tid} was inside a stub, at {rip:#x}"),
            Why::Begun => "a thread began while the others were stopped".to_string(),
        };
        format!("the other threads could not be stopped clear of the stubs in 2,000 tries; the last time {last}")
    })
}

/// A thread begun during the last rewrite, stopped, and moved on as [`moved_rip`] says when it
/// stopped inside a rewritten stub. Answers whether it had to be moved.
fn settle(tid: u32, placed: &[Placed], forward: bool) -> bool {
    // Suspend and resume, get and set context.
    const ACCESS: u32 = 0x0002 | 0x0008 | 0x0010;
    // SAFETY: a thread of this process, resumed and closed below.
    let thread = unsafe { OpenThread(ACCESS, 0, tid) };
    if thread.is_invalid() {
        return false;
    }
    let mut moved = false;
    // SAFETY: the handle just opened; the thread stopped is resumed once.
    unsafe {
        if SuspendThread(thread) != u32::MAX {
            let mut context: Aligned = std::mem::zeroed();
            context.0.ContextFlags = CONTEXT_CONTROL_AMD64;
            if GetThreadContext(thread, &mut context.0) != 0 {
                let rip = context.0.Rip as usize;
                if let Some(to) = placed
                    .iter()
                    .find_map(|one| moved_rip(rip, one.stub, one.trampoline, one.hook, forward))
                {
                    context.0.Rip = to as u64;
                    moved = SetThreadContext(thread, &context.0) != 0;
                }
            }
            ResumeThread(thread);
        }
        CloseHandle(thread);
    }
    moved
}

/// Threads [`settle`] moved, for the self-check's report.
static SETTLED: AtomicUsize = AtomicUsize::new(0);

/// Writes `to` over each placed stub's 16 bytes where they are `from`, with every other thread
/// stopped, and says which stubs did not take it. Before each stub, the threads are listed again,
/// and a thread begun since they were stopped has the try given up and made again; after the
/// last, a thread begun during it is stopped and moved on clear of the stubs.
fn rewrite(placed: &[Placed], forward: bool) -> Result<(), String> {
    let stubs: Vec<usize> = placed.iter().map(|one| one.stub).collect();
    let mut failed = vec![0usize; placed.len()];
    let mut failures = 0usize;
    let mut done = vec![false; placed.len()];
    stopped(&stubs, &mut |alone| {
        failures = 0;
        let mut begun = [0u32; 64];
        for (n, one) in placed.iter().enumerate() {
            if done[n] {
                continue;
            }
            if alone.begun(&mut begun) != Some(0) {
                return false;
            }
            let (from, to) = if forward {
                (one.original, one.patch)
            } else {
                (one.patch, one.original)
            };
            let mut old = 0u32;
            let at = one.stub as *const core::ffi::c_void;
            // SAFETY: ntdll's own code page, made writable for the 16 bytes and put back; the
            // stub is 16-byte aligned (checked when placed).
            let ok = unsafe {
                VirtualProtect(at, 16, 0x40, &mut old) != 0 && {
                    let swapped = swap16(one.stub, from, to);
                    let mut was = 0u32;
                    VirtualProtect(at, 16, old, &mut was);
                    FlushInstructionCache(HANDLE(-1isize as Raw), at, 16);
                    swapped
                }
            };
            if ok {
                done[n] = true;
            } else {
                failed[failures] = one.stub;
                failures += 1;
            }
        }
        if let Some(count) = alone.begun(&mut begun) {
            for tid in &begun[..count.min(begun.len())] {
                if settle(*tid, placed, forward) {
                    SETTLED.fetch_add(1, Ordering::SeqCst);
                }
            }
        }
        true
    })?;
    if failures > 0 {
        return Err(format!(
            "{failures} stubs did not take the rewrite, at {:x?}",
            &failed[..failures]
        ));
    }
    Ok(())
}

/// Puts the hooks in: from here on every handle this process is given through a hooked call is
/// noted with its maker. Fails, with nothing hooked, when an export this build's `ntdll` has
/// could not be hooked (not the plain stub, or not aligned: another hook was there first), and
/// lists the exports this build lacks ([`left_out`]). Panics when the hooks are in already.
pub fn install() -> Result<(), String> {
    assert!(!ON.load(Ordering::SeqCst), "the hooks are in already");
    use windows::core::w;
    // SAFETY: takes nothing.
    PROCESS.store(unsafe { GetCurrentProcessId() }, Ordering::SeqCst);
    let ntdll = module(w!("ntdll.dll")).ok_or("ntdll")?;
    for (n, name) in [w!("ntdll.dll"), w!("kernelbase.dll"), w!("kernel32.dll")]
        .into_iter()
        .enumerate()
    {
        let (start, end) = image(module(name).ok_or("a module of Windows' handle layer")?);
        LAYER[2 * n].store(start, Ordering::SeqCst);
        LAYER[2 * n + 1].store(end, Ordering::SeqCst);
    }
    learn_ours()?;
    let specs = SPECS.get_or_init(specs);
    for (at, spec) in specs.iter().enumerate() {
        assert_eq!(at, spec.index, "{} is listed at {at}", spec.name);
    }
    assert!(
        specs.len() <= TRAMPOLINES.len(),
        "more hooks than trampolines"
    );
    let mut placed = Vec::new();
    let mut left = Vec::new();
    let mut refused = Vec::new();
    // One page of trampolines, 32 bytes each.
    // SAFETY: a fresh read-write page of this process.
    let page = unsafe { VirtualAlloc(std::ptr::null(), 4096, 0x3000, 0x04) } as usize;
    if page == 0 {
        return Err("no page for the trampolines".to_string());
    }
    for spec in specs {
        let name = std::ffi::CString::new(spec.name).expect("a name");
        // SAFETY: an export of a loaded module, by name.
        let found = unsafe {
            windows::Win32::System::LibraryLoader::GetProcAddress(
                windows::Win32::Foundation::HMODULE(ntdll as Raw),
                windows::core::PCSTR(name.as_ptr().cast()),
            )
        };
        let Some(found) = found else {
            if matches!(spec.made, Made::Close | Made::Duplicate) {
                refused.push(format!("{} is not in this build's ntdll", spec.name));
            }
            left.push((spec.name, "not in this build's ntdll".to_string()));
            continue;
        };
        let stub = found as usize;
        let mut bytes = [0u8; 24];
        // SAFETY: 24 bytes of ntdll's code from an export's address.
        unsafe { std::ptr::copy_nonoverlapping(stub as *const u8, bytes.as_mut_ptr(), 24) };
        if !plain(&bytes) {
            refused.push(format!(
                "{} is not the plain syscall stub: {bytes:02x?}",
                spec.name
            ));
            continue;
        }
        if stub % 16 != 0 {
            refused.push(format!(
                "{}'s stub at {stub:#x} is not 16-byte aligned",
                spec.name
            ));
            continue;
        }
        let mut original = [0u8; 16];
        original.copy_from_slice(&bytes[..16]);
        // The trampoline: the stub's own 16 bytes, then `jmp [rip+0]` to the stub's `jne` at 16.
        let trampoline = page + 32 * spec.index;
        let mut code = [0xCCu8; 32];
        code[..16].copy_from_slice(&original);
        code[16..22].copy_from_slice(&[0xFF, 0x25, 0, 0, 0, 0]);
        code[22..30].copy_from_slice(&((stub + 16) as u64).to_le_bytes());
        // SAFETY: inside the page allocated above.
        unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), trampoline as *mut u8, 32) };
        TRAMPOLINES[spec.index].store(trampoline, Ordering::SeqCst);
        // The stub's first 16 bytes: `mov rax, hook; jmp rax`, then int 3 where the `test` was.
        let mut patch = [0xCCu8; 16];
        patch[..2].copy_from_slice(&[0x48, 0xB8]);
        patch[2..10].copy_from_slice(&(spec.hook as u64).to_le_bytes());
        patch[10..12].copy_from_slice(&[0xFF, 0xE0]);
        placed.push(Placed {
            stub,
            original,
            patch,
            trampoline,
            hook: spec.hook,
        });
    }
    if !refused.is_empty() {
        // A table that misses a create or a close of one call misnames every handle after it.
        return Err(format!(
            "these exports could not be hooked, so the notes would lose track: {}",
            refused.join("; ")
        ));
    }
    let mut old = 0u32;
    // SAFETY: the page written above, made executable and never written again; it is never
    // freed, since a thread may still be inside a trampoline after the hooks are out.
    unsafe {
        if VirtualProtect(page as *const _, 4096, 0x20, &mut old) == 0 {
            return Err("the trampolines could not be made executable".to_string());
        }
        FlushInstructionCache(HANDLE(-1isize as Raw), page as *const _, 4096);
    }
    rewrite(&placed, true)?;
    ON.store(true, Ordering::SeqCst);
    *PLACED.lock().unwrap_or_else(|p| p.into_inner()) = placed;
    *LEFT.lock().unwrap_or_else(|p| p.into_inner()) = left;
    Ok(())
}

/// Takes the hooks out: every stub gets its own 16 bytes back. The notes stay as they were.
pub fn remove() -> Result<(), String> {
    let placed = std::mem::take(&mut *PLACED.lock().unwrap_or_else(|p| p.into_inner()));
    rewrite(&placed, false)?;
    ON.store(false, Ordering::SeqCst);
    Ok(())
}

/// The exports left out, each with why: those this build's `ntdll` lacks.
pub fn left_out() -> Vec<(&'static str, String)> {
    LEFT.lock().unwrap_or_else(|p| p.into_inner()).clone()
}

/// Runs `work` as a gate's own reading: every handle this thread is given meanwhile is the gate's
/// ([`Maker::Gate`]), not judged, so the census's thread handles and dbghelp's files are never
/// counted as Flashrail's.
pub fn reading<T>(work: impl FnOnce() -> T) -> T {
    // SAFETY: takes nothing.
    let me = unsafe { GetCurrentThreadId() };
    let was = READER.swap(me, Ordering::SeqCst);
    let out = work();
    READER.store(was, Ordering::SeqCst);
    out
}

/// One handle open now, with who made it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Held {
    /// Its type, as the system's handle table names it.
    pub kind: String,
    pub maker: Maker,
    /// The maker's frame (0 for one made inside Windows' handle layer, or unseen).
    pub caller: usize,
    /// The frames kept: from the maker's on, or for [`Maker::ForFlashrail`] from the first of
    /// Flashrail's on.
    pub frames: Vec<usize>,
    pub handle: usize,
    /// The note's own number: a handle given the same value again is another note.
    pub seq: u64,
    /// The thread that made it, and where that thread began.
    pub tid: u32,
    pub start: usize,
    /// The hooked call that gave it.
    pub hook: &'static str,
}

/// The handles this process holds now, each with who made it.
#[derive(Clone, Debug, Default)]
pub struct Census {
    pub held: Vec<Held>,
    /// Notes of handles no longer open that no hook saw closed.
    pub stale: usize,
    /// Notes written over by a handle given the same value, whose close no hook saw, and the
    /// last few of them said.
    pub overwritten: usize,
    pub written_over: Vec<String>,
    pub overflow: usize,
    /// Handles whose note says another type than the table: notes that lost track.
    pub mismatched: Vec<String>,
}

impl Census {
    /// How many handles of each type `maker` made.
    pub fn tally(&self, maker: Maker) -> BTreeMap<String, usize> {
        let mut counts = BTreeMap::new();
        for one in self.held.iter().filter(|one| one.maker == maker) {
            *counts.entry(one.kind.clone()).or_insert(0) += 1;
        }
        counts
    }
}

/// The handles this process holds now, each with who made it: the system's handle table joined
/// with the notes, read again until no note changed while the table was read. Type names are the
/// census's ([`crate::handles::type_named`]), so a reading takes [`crate::handles::by_type`]
/// first.
pub fn census() -> Census {
    let names = SPECS.get();
    for _ in 0..1_000 {
        let seen = locked(|table| table.generation);
        let live = crate::handles::own_handles();
        let mut notes: Vec<Option<Slot>> = Vec::with_capacity(live.len());
        let counts = locked(|table| {
            if table.generation != seen {
                return None;
            }
            for (handle, _) in &live {
                let handle = handle.0 as usize;
                let at = handle >> 2;
                let slot = (at < SLOTS).then(|| table.slots[at]);
                notes.push(slot.filter(|slot| slot.seq != 0 && slot.handle == handle));
            }
            Some((
                table.occupied,
                table.overwritten,
                table.overflow,
                table.lost,
            ))
        });
        let Some((occupied, overwritten, overflow, lost)) = counts else {
            std::thread::sleep(std::time::Duration::from_millis(1));
            continue;
        };
        let hook_name = |index: u16| {
            names
                .and_then(|specs| specs.get(usize::from(index)))
                .map_or("?", |spec| spec.name)
        };
        let written_over = lost[..overwritten.min(LOST)]
            .iter()
            .map(|one| {
                format!(
                    "{} of {:?} at {} on thread {}, its value given again by {}",
                    hook_name(one.hook),
                    one.maker,
                    if one.caller == 0 {
                        "Windows' handle layer".to_string()
                    } else {
                        crate::handles::place_of(one.caller)
                    },
                    one.tid,
                    hook_name(one.by)
                )
            })
            .collect();
        // A type no census has met yet is learned now, from the handles of it still open.
        let known = |index: &u16| {
            crate::handles::TYPE_NAMES
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .contains_key(index)
        };
        if !live.iter().all(|(_, index)| known(index)) {
            let _ = crate::handles::by_type();
        }
        let mut census = Census {
            overwritten,
            written_over,
            overflow,
            ..Census::default()
        };
        let mut matched = 0usize;
        for ((handle, index), note) in live.iter().zip(notes) {
            let kind = crate::handles::type_named(*index);
            let hook =
                note.and_then(|note| names.and_then(|specs| specs.get(usize::from(note.hook))));
            let expected = hook.and_then(|spec| match spec.made {
                Made::Out(_, kind) => kind,
                Made::Two(..) | Made::Duplicate | Made::Close => None,
            });
            match note {
                Some(note) if expected.is_none_or(|expected| expected == kind) => {
                    matched += 1;
                    census.held.push(Held {
                        kind,
                        maker: note.maker,
                        caller: note.caller,
                        frames: note.frames.iter().copied().filter(|f| *f != 0).collect(),
                        handle: handle.0 as usize,
                        seq: note.seq,
                        tid: note.tid,
                        start: note.start,
                        hook: hook.map_or("?", |spec| spec.name),
                    });
                }
                Some(note) => {
                    matched += 1;
                    census.mismatched.push(format!(
                        "{:#x}: a {kind} noted as made by {} ({:?})",
                        handle.0 as usize,
                        hook.map_or("?", |spec| spec.name),
                        expected
                    ));
                    census.held.push(Held {
                        kind,
                        maker: Maker::Unseen,
                        caller: 0,
                        frames: Vec::new(),
                        handle: handle.0 as usize,
                        seq: 0,
                        tid: note.tid,
                        start: note.start,
                        hook: "?",
                    });
                }
                None => census.held.push(Held {
                    kind,
                    maker: Maker::Unseen,
                    caller: 0,
                    frames: Vec::new(),
                    handle: handle.0 as usize,
                    seq: 0,
                    tid: 0,
                    start: 0,
                    hook: "",
                }),
            }
        }
        census.stale = occupied.saturating_sub(matched);
        census.held.sort();
        return census;
    }
    panic!("the handle notes changed through 1,000 readings of the handle table");
}

/// Where a handle's maker is, said for a report: Flashrail's frames named; the module and offset
/// of a Windows module that made it on Flashrail's call, and Flashrail's frames under it; the
/// module and offset of one of Windows' own; or Windows' handle layer.
pub fn said(one: &Held) -> String {
    let named = || {
        crate::symbols::named(&one.frames)
            .into_iter()
            .take(6)
            .collect::<Vec<_>>()
            .join(" < ")
    };
    match one.maker {
        Maker::Flashrail => named(),
        Maker::ForFlashrail => format!(
            "{} for {}",
            if one.caller == 0 {
                "Windows' handle layer".to_string()
            } else {
                crate::handles::place_of(one.caller)
            },
            named()
        ),
        Maker::Windows if one.caller != 0 => crate::handles::place_of(one.caller),
        Maker::Windows => "Windows' handle layer".to_string(),
        Maker::Gate => "the gate's own reading".to_string(),
        Maker::Unseen => "no hook saw it made".to_string(),
    }
}

/// The frames that tell a handle of Flashrail's from another's: from its call site on, past the
/// `windows` crate's and the standard library's wrappers (which every call site shares), at most
/// [`IDENTITY`] of them. Every frame kept when all are wrappers.
fn call_site(frames: &[usize]) -> Vec<usize> {
    const WRAPPERS: &[&str] = &[
        "windows",
        "windows_core",
        "windows_result",
        "windows_strings",
        "std",
        "core",
        "alloc",
    ];
    let from = frames
        .iter()
        .position(|frame| {
            let name = crate::symbols::name_of(*frame);
            !crate_of(&name).is_some_and(|krate| WRAPPERS.contains(&krate))
        })
        .unwrap_or(0);
    frames[from..].iter().copied().take(IDENTITY).collect()
}

/// The crate a symbol's name begins in: the first segment of a demangled path
/// (`windows::Win32::...`, `<std::fs::File as ...>`), or, for a name dbghelp could not demangle
/// (Rust's v0 mangling, `_R...`, which it gives for a generic instantiated in another crate), the
/// first crate root the mangled path names (`C<disambiguator>_<length><name>`).
fn crate_of(name: &str) -> Option<&str> {
    let mangled = name.strip_prefix("_R").or_else(|| name.strip_prefix('R'));
    let Some(mangled) = mangled.filter(|rest| rest.contains('C')) else {
        let path = name.trim_start_matches('<');
        return path.split_once("::").map(|(first, _)| first);
    };
    let bytes = mangled.as_bytes();
    let mut at = 0;
    while let Some(found) = mangled[at..].find('C') {
        let mut pos = at + found + 1;
        // An optional disambiguator: `s`, base-62 digits, `_`.
        if bytes.get(pos) == Some(&b's') {
            pos += 1;
            while bytes.get(pos).is_some_and(u8::is_ascii_alphanumeric) {
                pos += 1;
            }
            if bytes.get(pos) != Some(&b'_') {
                at += found + 1;
                continue;
            }
            pos += 1;
        }
        let digits = mangled[pos..]
            .bytes()
            .take_while(u8::is_ascii_digit)
            .count();
        if let Ok(length) = mangled[pos..pos + digits].parse::<usize>() {
            let start = pos + digits;
            if let Some(ident) = mangled.get(start..start + length) {
                if !ident.is_empty()
                    && ident
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_')
                {
                    return Some(ident);
                }
            }
        }
        at += found + 1;
    }
    None
}

/// What two readings compare Flashrail's handles by: the type, the maker, and the call site.
fn identity(one: &Held) -> (String, Maker, Vec<usize>) {
    (one.kind.clone(), one.maker, call_site(&one.frames))
}

/// What two readings compare Windows' handles by: the type and the caller's place.
fn place(one: &Held) -> (String, String) {
    (
        one.kind.clone(),
        if one.caller == 0 {
            "Windows' handle layer".to_string()
        } else {
            crate::handles::place_of(one.caller)
        },
    )
}

/// One reading's kernel handles as [`judged`] reads them: the census, and the process's threads
/// at the reading (by id), with those of them that are GUI threads.
pub struct Kernel<'a> {
    pub round: u32,
    pub census: &'a Census,
    pub tids: &'a [u32],
    pub gui: &'a [u32],
}

/// What is in `after` and not in `before`, and the reverse, counted as multisets.
fn moved<T: Ord + Clone>(before: &[T], after: &[T]) -> (Vec<T>, Vec<T>) {
    let mut left: BTreeMap<T, isize> = BTreeMap::new();
    for one in before {
        *left.entry(one.clone()).or_default() -= 1;
    }
    for one in after {
        *left.entry(one.clone()).or_default() += 1;
    }
    let mut came = Vec::new();
    let mut went = Vec::new();
    for (key, change) in left {
        for _ in 0..change.max(0) {
            came.push(key.clone());
        }
        for _ in 0..(-change).max(0) {
            went.push(key.clone());
        }
    }
    (came, went)
}

/// Takes out of `list` one handle of each kind in [`GUI_THREAD_MAKES`] for each thread of
/// `threads`, made on that thread: what a thread turning GUI makes, which goes with it. Says what
/// it took.
fn with_gui_threads<'a>(list: &mut Vec<&'a Held>, threads: &[u32]) -> Vec<&'a Held> {
    let mut taken = Vec::new();
    for tid in threads {
        for kind in GUI_THREAD_MAKES {
            if let Some(at) = list
                .iter()
                .position(|one| one.tid == *tid && one.kind == *kind)
            {
                taken.push(list.remove(at));
            }
        }
    }
    taken
}

/// The handles no hook saw made, by type, less what [`EACH_GUI_THREAD`] says `gui` GUI threads
/// hold.
fn unseen_less_gui(census: &Census, gui: usize) -> BTreeMap<String, i64> {
    let mut counts: BTreeMap<String, i64> = census
        .tally(Maker::Unseen)
        .into_iter()
        .map(|(kind, count)| (kind, count as i64))
        .collect();
    for kind in EACH_GUI_THREAD {
        *counts.entry(kind.to_string()).or_insert(0) -= gui as i64;
    }
    counts
}

/// `was -> now` for each type whose count differs.
fn kinds_moved(was: &BTreeMap<String, i64>, now: &BTreeMap<String, i64>) -> Vec<String> {
    was.keys()
        .chain(now.keys())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .filter_map(|kind| {
            let (a, b) = (
                was.get(kind).copied().unwrap_or_default(),
                now.get(kind).copied().unwrap_or_default(),
            );
            (a != b).then(|| format!("{kind} {a} -> {b}"))
        })
        .collect()
}

/// The kernel handles of `readings` judged, every reading against the first: the report (what
/// moved and was attributed), and every check that failed.
///
/// - **Notes that lost track** fail: a note naming another type than the table, a handle past the
///   table, and notes outliving their handle (stale, or written over) differing from the first
///   reading's.
/// - **Flashrail's own code's** by type and call site: any that came or went fails, after what
///   `user32` makes for a thread turning GUI goes with that thread ([`GUI_THREAD_MAKES`]).
/// - **No hook saw made** by type, less [`EACH_GUI_THREAD`] for each GUI thread.
/// - **Made by Windows' modules on Flashrail's call, and by Windows' own threads**, are compared
///   (the first by call site; the second by the thread that made each, one made by a thread
///   begun after the first reading and alive going with it, the rest by type and caller place)
///   and said, not judged: in the real cycles both move on Windows' own clocks with nothing kept,
///   so exact judgement of them is stopped by D246 (e)'s two strikes (PROOF, L1 slice C-d3).
/// - **The gate's own** are said, not judged.
///
/// The two maker classes this rule only says are counted, with every other handle, in the
/// totals the long run judges (`long.rs`, D249 b): no handle is left out of both.
pub fn judged(readings: &[Kernel]) -> (String, Vec<String>) {
    judged_allowing(readings, &[])
}

/// [`judged`], letting the handles no hook saw made of each type `allowed` names rise by at most
/// its count (a span's named moves, such as the summon cycle's warm-up).
pub fn judged_allowing(readings: &[Kernel], allowed: &[(&str, i64)]) -> (String, Vec<String>) {
    let mut report = String::new();
    let mut failed = Vec::new();
    let Some(first) = readings.first() else {
        return (String::new(), vec!["no readings".to_string()]);
    };
    for one in readings {
        if !one.census.mismatched.is_empty() || one.census.overflow != 0 {
            failed.push(format!(
                "the handle notes lost track after summon {}: {} past their table, notes naming another type {:?}",
                one.round, one.census.overflow, one.census.mismatched
            ));
        }
        if (one.census.stale, one.census.overwritten)
            != (first.census.stale, first.census.overwritten)
        {
            failed.push(format!(
                "the handle notes lost track between summon {} and summon {}: notes of handles closed where no hook saw {} then {}, notes written over {} then {} (the last: {:?})",
                first.round,
                one.round,
                first.census.stale,
                one.census.stale,
                first.census.overwritten,
                one.census.overwritten,
                one.census.written_over
            ));
        }
    }
    let key = |one: &Held| (one.handle, one.seq);
    for now in &readings[1..] {
        let was: std::collections::BTreeSet<(usize, u64)> =
            first.census.held.iter().map(key).collect();
        let is: std::collections::BTreeSet<(usize, u64)> =
            now.census.held.iter().map(key).collect();
        let hooked = |one: &&Held| {
            matches!(
                one.maker,
                Maker::Flashrail | Maker::ForFlashrail | Maker::Windows
            )
        };
        let mut came: Vec<&Held> = now
            .census
            .held
            .iter()
            .filter(hooked)
            .filter(|one| !was.contains(&key(one)))
            .collect();
        let mut went: Vec<&Held> = first
            .census
            .held
            .iter()
            .filter(hooked)
            .filter(|one| !is.contains(&key(one)))
            .collect();
        // What user32 makes for a thread turning GUI, with that thread.
        let turned: Vec<u32> = now
            .gui
            .iter()
            .copied()
            .filter(|tid| !first.gui.contains(tid))
            .collect();
        let ended: Vec<u32> = first
            .gui
            .iter()
            .copied()
            .filter(|tid| !now.gui.contains(tid))
            .collect();
        for (taken, how) in [
            (
                with_gui_threads(&mut came, &turned),
                "came with a thread turning GUI",
            ),
            (
                with_gui_threads(&mut went, &ended),
                "went with a GUI thread ending",
            ),
        ] {
            if !taken.is_empty() {
                report.push_str(&format!(
                    "between summon {} and summon {}, {how}: {:?}\n",
                    first.round,
                    now.round,
                    taken
                        .iter()
                        .map(|one| format!("{} on thread {} by {}", one.kind, one.tid, said(one)))
                        .collect::<Vec<_>>()
                ));
            }
        }
        // Windows' own, made by a thread begun since the first reading and alive: with it.
        let later = |tid: u32| now.tids.contains(&tid) && !first.tids.contains(&tid);
        let (with_thread, came): (Vec<&Held>, Vec<&Held>) = came
            .into_iter()
            .partition(|one| one.maker == Maker::Windows && later(one.tid));
        if !with_thread.is_empty() {
            let mut by_thread: BTreeMap<u32, Vec<String>> = BTreeMap::new();
            for one in &with_thread {
                by_thread.entry(one.tid).or_default().push(format!(
                    "{} by {}",
                    one.kind,
                    said(one)
                ));
            }
            report.push_str(&format!(
                "between summon {} and summon {}, made by threads of Windows' begun since and still running: {by_thread:?}\n",
                first.round, now.round
            ));
        }
        let say = |list: &[&Held]| -> Vec<String> {
            list.iter()
                .map(|one| format!("{} {:?} by {}", one.kind, one.maker, said(one)))
                .collect()
        };
        // By type, maker and call site: what came and went of one maker.
        let by_identity = |maker: Maker| -> Option<(Vec<String>, Vec<String>)> {
            let of = |list: &[&Held]| -> Vec<(String, Maker, Vec<usize>)> {
                list.iter()
                    .filter(|one| one.maker == maker)
                    .map(|one| identity(one))
                    .collect()
            };
            let (ids_came, ids_went) = moved(&of(&went), &of(&came));
            if ids_came.is_empty() && ids_went.is_empty() {
                return None;
            }
            let named = |wanted: &[(String, Maker, Vec<usize>)], list: &[&Held]| {
                let mut wanted = wanted.to_vec();
                let mut out = Vec::new();
                for one in list {
                    if let Some(at) = wanted.iter().position(|id| *id == identity(one)) {
                        wanted.remove(at);
                        out.push(*one);
                    }
                }
                say(&out)
            };
            Some((named(&ids_came, &came), named(&ids_went, &went)))
        };
        // Flashrail's own code's, by type and call site: none comes or goes.
        if let Some((ours_came, ours_went)) = by_identity(Maker::Flashrail) {
            failed.push(format!(
                "kernel handles made by Flashrail after summon {} and summon {}: came: {ours_came:?}; went: {ours_went:?}",
                first.round, now.round,
            ));
        }
        // Made by a module of Windows' on Flashrail's call, compared the same way and said, not
        // judged: the modules Flashrail calls (Direct3D's device, RPC and COM, crypt32) make
        // them on its stack and their own workers close them on clocks of their own, so they
        // move between readings with nothing kept (CHECK-DELTA-DIFF-CD C1, stopped by D246 e's
        // two strikes: PROOF, L1 slice C-d3).
        if let Some((for_came, for_went)) = by_identity(Maker::ForFlashrail) {
            report.push_str(&format!(
                "kernel handles made by Windows for Flashrail after summon {} and summon {} (judged over the long run): came: {for_came:?}; went: {for_went:?}\n",
                first.round, now.round,
            ));
        }
        // Windows' own, the rest, by type and caller place: compared level and said, not judged
        // (M1, stopped by D246 e's two strikes with C1: RPC's workers start workers from a
        // thread of the first reading, a driver's thread ends with its own, COM's timer is made
        // again from another place).
        let theirs = |list: &[&Held]| -> Vec<(String, String)> {
            list.iter()
                .filter(|one| one.maker == Maker::Windows)
                .map(|one| place(one))
                .collect()
        };
        let (theirs_came, theirs_went) = moved(&theirs(&went), &theirs(&came));
        if !theirs_came.is_empty() || !theirs_went.is_empty() {
            let threads = |wanted: &[(String, String)], list: &[&Held]| -> Vec<String> {
                let mut wanted = wanted.to_vec();
                let mut out = Vec::new();
                for one in list.iter().filter(|one| one.maker == Maker::Windows) {
                    if let Some(at) = wanted.iter().position(|id| *id == place(one)) {
                        wanted.remove(at);
                        out.push(format!(
                            "{} by {} on thread {} ({})",
                            one.kind,
                            said(one),
                            one.tid,
                            if now.tids.contains(&one.tid) {
                                "running"
                            } else {
                                "ended"
                            }
                        ));
                    }
                }
                out
            };
            report.push_str(&format!(
                "kernel handles made by Windows' own threads after summon {} and summon {}, other than those of a thread begun since and still running (judged over the long run): came: {:?}; went: {:?}\n",
                first.round,
                now.round,
                threads(&theirs_came, &came),
                threads(&theirs_went, &went)
            ));
        }
        // No hook saw them made: by type, less what each GUI thread holds.
        let (was, is) = (
            unseen_less_gui(first.census, first.gui.len()),
            unseen_less_gui(now.census, now.gui.len()),
        );
        let within = was.keys().chain(is.keys()).all(|kind| {
            let rise = is.get(kind).copied().unwrap_or(0) - was.get(kind).copied().unwrap_or(0);
            let most = allowed
                .iter()
                .find(|(named, _)| named == kind)
                .map_or(0, |(_, most)| *most);
            (0..=most).contains(&rise)
        });
        if !within {
            let paths: Vec<&str> = UNHOOKED.iter().map(|(path, _)| *path).collect();
            failed.push(format!(
                "kernel handles no hook saw made after summon {} and summon {}, less an {} for each GUI thread ({} then {}): {} (the paths no hook covers: {})",
                first.round,
                now.round,
                EACH_GUI_THREAD.join(" and an "),
                first.gui.len(),
                now.gui.len(),
                kinds_moved(&was, &is).join(", "),
                paths.join("; ")
            ));
        }
    }
    if let Some(last) = readings.last() {
        for (maker, who) in [
            (Maker::Flashrail, "Flashrail"),
            (Maker::ForFlashrail, "Windows for Flashrail"),
            (Maker::Windows, "Windows"),
            (Maker::Gate, "the gate's reading"),
            (Maker::Unseen, "no hook seen"),
        ] {
            report.push_str(&format!(
                "kernel handles made by {who} after summon {}: {:?}\nafter summon {}: {:?}\n",
                first.round,
                first.census.tally(maker),
                last.round,
                last.census.tally(maker)
            ));
        }
        report.push_str(&format!(
            "notes of handles closed where no hook saw: {} then {}; notes written over: {} then {} (the last: {:?})\n",
            first.census.stale,
            last.census.stale,
            first.census.overwritten,
            last.census.overwritten,
            last.census.written_over
        ));
    }
    (report, failed)
}

/// The judgement, on censuses made up for it: each rule passes what it attributes and names
/// what it does not. Run by both gates' self-checks.
pub fn judged_check() {
    let held = |kind: &str, maker: Maker, at: usize, handle: usize, tid: u32| Held {
        kind: kind.to_string(),
        maker,
        caller: at,
        frames: if at == 0 {
            Vec::new()
        } else {
            vec![at, at + 0x40]
        },
        handle,
        seq: handle as u64,
        tid,
        start: 0,
        hook: "",
    };
    let census = |held: Vec<Held>| Census {
        held,
        ..Census::default()
    };
    let base = || {
        vec![
            held("Event", Maker::Flashrail, 0x1000, 4, 1),
            held("File", Maker::Flashrail, 0x1100, 8, 1),
            held("Key", Maker::ForFlashrail, 0x7ff0_0000, 12, 1),
            held("ALPC Port", Maker::Windows, 0x7ffb_0000, 16, 2),
            held("Timer", Maker::Windows, 0x7ffc_0000, 20, 3),
            held("Directory", Maker::Unseen, 0, 24, 0),
        ]
    };
    let first = census(base());
    let tids = [1u32, 2, 3];
    let judge = |now: &Census, now_tids: &[u32], gui: &[u32]| {
        judged(&[
            Kernel {
                round: 18,
                census: &first,
                tids: &tids,
                gui: &[1],
            },
            Kernel {
                round: 36,
                census: now,
                tids: now_tids,
                gui,
            },
        ])
        .1
    };
    assert_eq!(
        judge(&census(base()), &tids, &[1]),
        Vec::<String>::new(),
        "the same handles were judged moved"
    );
    let with = |extra: Vec<Held>| {
        let mut all = base();
        all.extend(extra);
        census(all)
    };
    let without = |handle: usize| {
        let mut all = base();
        all.retain(|one| one.handle != handle);
        census(all)
    };
    let one = |failed: Vec<String>, needle: &str| {
        assert!(
            failed.len() == 1 && failed[0].contains(needle),
            "the judgement wanted one failure naming {needle:?}: {failed:?}"
        );
    };
    let report = |now: &Census, now_tids: &[u32]| {
        judged(&[
            Kernel {
                round: 18,
                census: &first,
                tids: &tids,
                gui: &[1],
            },
            Kernel {
                round: 36,
                census: now,
                tids: now_tids,
                gui: &[1],
            },
        ])
        .0
    };
    // Windows' own, made by a thread begun since and still running: with it.
    let later = with(vec![held("Semaphore", Maker::Windows, 0x7ffd_0000, 28, 9)]);
    assert_eq!(
        judge(&later, &[1, 2, 3, 9], &[1]),
        Vec::<String>::new(),
        "a later thread's own was judged a leak"
    );
    assert!(
        report(&later, &[1, 2, 3, 9]).contains("begun since and still running"),
        "a later thread's own was not said"
    );
    // The same handle, its thread ended, or made by a thread of the first reading: compared
    // level and said, not judged (D246 e).
    for tid in [9, 2] {
        let kept = with(vec![held(
            "Semaphore",
            Maker::Windows,
            0x7ffd_0000,
            28,
            tid,
        )]);
        assert_eq!(judge(&kept, &tids, &[1]), Vec::<String>::new());
        assert!(
            report(&kept, &tids).contains("made by Windows' own threads after summon 18 and summon 36, other than those of a thread begun since and still running (judged over the long run): came: [\"Semaphore"),
            "a handle of Windows' own that came was not said"
        );
    }
    // A Windows handle closed and another made at the same place: level, and not said.
    let mut swapped = without(16);
    swapped
        .held
        .push(held("ALPC Port", Maker::Windows, 0x7ffb_0000, 40, 2));
    assert_eq!(judge(&swapped, &tids, &[1]), Vec::<String>::new());
    assert!(!report(&swapped, &tids).contains("(judged over the long run)"));
    // A handle Flashrail's own code made, kept or let go: named.
    one(
        judge(
            &with(vec![held("Event", Maker::Flashrail, 0x1200, 28, 1)]),
            &tids,
            &[1],
        ),
        "made by Flashrail",
    );
    // One a module of Windows' made on Flashrail's call: said, not judged (D246 e).
    let for_us = with(vec![held("Key", Maker::ForFlashrail, 0x7ff0_0100, 28, 1)]);
    assert_eq!(judge(&for_us, &tids, &[1]), Vec::<String>::new());
    assert!(
        report(&for_us, &tids).contains("made by Windows for Flashrail after summon 18 and summon 36 (judged over the long run): came: [\"Key"),
        "a handle made on Flashrail's call that came was not said"
    );
    one(judge(&without(8), &tids, &[1]), "went: [\"File");
    // One closed while one made elsewhere was kept (the count is level): both named.
    let mut traded = without(4);
    traded
        .held
        .push(held("Event", Maker::Flashrail, 0x1200, 28, 1));
    let failed = judge(&traded, &tids, &[1]);
    one(failed.clone(), "made by Flashrail");
    assert!(
        failed[0].matches("Event").count() == 2,
        "a trade within a type did not name both: {failed:?}"
    );
    // A cache that closed one and opened one at the same call site: level.
    let mut again = without(4);
    again
        .held
        .push(held("Event", Maker::Flashrail, 0x1000, 28, 1));
    assert_eq!(judge(&again, &tids, &[1]), Vec::<String>::new());
    // A handle of Flashrail's own made on a later thread: still Flashrail's.
    one(
        judge(
            &with(vec![held("Event", Maker::Flashrail, 0x1400, 28, 9)]),
            &[1, 2, 3, 9],
            &[1],
        ),
        "made by Flashrail",
    );
    // No hook saw it made: by type, less each GUI thread's.
    one(
        judge(
            &with(vec![held("Event", Maker::Unseen, 0, 28, 0)]),
            &tids,
            &[1],
        ),
        "no hook saw made",
    );
    assert_eq!(
        judge(
            &with(
                EACH_GUI_THREAD
                    .iter()
                    .enumerate()
                    .map(|(n, kind)| held(kind, Maker::Unseen, 0, 100 + 4 * n, 0))
                    .collect()
            ),
            &[1, 2, 3, 9],
            &[1, 9]
        ),
        Vec::<String>::new(),
        "a GUI thread's own were judged a leak"
    );
    // The gate's own: not judged.
    assert_eq!(
        judge(
            &with(vec![held("File", Maker::Gate, 0x1300, 28, 1)]),
            &tids,
            &[1]
        ),
        Vec::<String>::new()
    );
    // Notes that lost track.
    let mut stale = census(base());
    stale.stale = 1;
    one(judge(&stale, &tids, &[1]), "lost track");
    let mut over = census(base());
    over.overwritten = 1;
    one(judge(&over, &tids, &[1]), "lost track");
}

// The self-check, in a process of its own: the hooks change this process's ntdll.

#[inline(never)]
fn makes_an_event() -> HANDLE {
    // SAFETY: an unnamed event, closed by the caller.
    unsafe { windows::Win32::System::Threading::CreateEventW(None, true, false, None) }
        .expect("an event")
}

#[inline(never)]
fn makes_a_timer() -> HANDLE {
    // SAFETY: an unnamed timer, closed by the caller.
    unsafe { windows::Win32::System::Threading::CreateWaitableTimerW(None, true, None) }
        .expect("a timer")
}

#[inline(never)]
fn makes_one_with_the_nt_call() -> HANDLE {
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtCreateEvent(
            handle: *mut HANDLE,
            access: u32,
            attributes: *const core::ffi::c_void,
            kind: u32,
            initial: u8,
        ) -> i32;
    }
    let mut event = HANDLE::default();
    // SAFETY: an unnamed notification event, closed by the caller.
    let status = unsafe { NtCreateEvent(&mut event, 0x1F_0003, std::ptr::null(), 0, 0) };
    assert!(status >= 0, "NtCreateEvent: {status:#x}");
    event
}

/// A key opened through `shlwapi`, which opens it itself: made by a module of Windows' on
/// Flashrail's call.
#[inline(never)]
fn opens_a_key_through_shlwapi() -> usize {
    #[link(name = "shlwapi")]
    unsafe extern "system" {
        fn SHRegOpenUSKeyW(
            path: *const u16,
            access: u32,
            relative: usize,
            key: *mut usize,
            ignore_hkcu: i32,
        ) -> i32;
    }
    let path: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion"
        .encode_utf16()
        .chain([0])
        .collect();
    let mut key = 0usize;
    // KEY_READ.
    // SAFETY: a NUL-terminated path and an owned out-parameter; closed by the caller.
    let status = unsafe { SHRegOpenUSKeyW(path.as_ptr(), 0x2_0019, 0, &mut key, 0) };
    assert_eq!(status, 0, "SHRegOpenUSKeyW: {status}");
    key
}

#[link(name = "shlwapi")]
unsafe extern "system" {
    fn SHRegCloseUSKey(key: usize) -> i32;
}

#[link(name = "ws2_32")]
unsafe extern "system" {
    fn WSAStartup(version: u16, data: *mut u8) -> i32;
    fn WSASocketW(
        family: i32,
        kind: i32,
        protocol: i32,
        info: usize,
        group: u32,
        flags: u32,
    ) -> usize;
    fn closesocket(socket: usize) -> i32;
}

/// A socket made through Winsock, which opens `\Device\Afd` itself: made by a module of
/// Windows' on Flashrail's call.
#[inline(never)]
fn opens_a_socket() -> usize {
    let mut data = [0u8; 512];
    // SAFETY: a buffer larger than WSADATA, for version 2.2.
    assert_eq!(
        unsafe { WSAStartup(0x0202, data.as_mut_ptr()) },
        0,
        "WSAStartup"
    );
    // AF_INET, SOCK_STREAM, IPPROTO_TCP, overlapped.
    // SAFETY: no protocol info; the socket is closed by the caller.
    let socket = unsafe { WSASocketW(2, 1, 6, 0, 0, 1) };
    assert!(socket != usize::MAX, "WSASocketW failed");
    socket
}

/// The census, read as a gate's reading reads it.
fn read() -> Census {
    reading(census)
}

/// The hooks, checked in a process of their own (`--made-check`): an Event and a Timer
/// Flashrail's code makes, and one it makes with the `Nt` call itself, are Flashrail's and named
/// by the function that made them; a key `shlwapi` opens on Flashrail's call is Flashrail's (its
/// `SHReg*` calls are kernelbase's on this build), and a socket Winsock makes on it is made for
/// Flashrail by a module of Windows', named by both; the handles
/// a thread that runs no Flashrail code makes (a thread pool Windows makes for itself) are
/// Windows'; the thread pool's workers starting leave Flashrail's handles as they were; a thread
/// turning GUI is listed as one while it runs, brings what the gate attributes to it and takes
/// it when it ends; a handle a gate's reading makes is the gate's; a close forgets, a duplicate is
/// noted, a duplicate that closes its source forgets the source, through a process handle with no
/// query access too; and taking the hooks out gives every stub its own bytes back and notes
/// nothing more. Prints what it read.
pub fn self_check() {
    use windows::Win32::Foundation::{
        DuplicateHandle, DUPLICATE_CLOSE_SOURCE as CLOSE, DUPLICATE_SAME_ACCESS,
    };
    use windows::Win32::System::Threading::{
        CreateThread, GetCurrentProcess, OpenProcess, TrySubmitThreadpoolCallback,
        WaitForSingleObject, INFINITE, PROCESS_DUP_HANDLE, PTP_CALLBACK_INSTANCE,
        THREAD_CREATION_FLAGS,
    };
    // The census's type names, learned before anything is judged.
    let _ = crate::handles::by_type();
    install().expect("the hooks go in");
    let left = left_out();
    println!(
        "made self-check: left out {left:?}; Flashrail's code: {:?}",
        ours()
    );
    assert!(
        left.iter()
            .all(|(_, why)| why.starts_with("not in this build")),
        "a stub of this build could not be hooked: {left:?}"
    );
    let placed: Vec<(usize, [u8; 16], [u8; 16])> = PLACED
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .iter()
        .map(|one| (one.stub, one.original, one.patch))
        .collect();
    for (stub, _, patch) in &placed {
        // SAFETY: 16 bytes of ntdll's code.
        let now = unsafe { std::slice::from_raw_parts(*stub as *const u8, 16) };
        assert_eq!(now, patch, "a stub at {stub:#x} does not jump to its hook");
    }
    let find = |census: &Census, handle: usize| {
        census.held.iter().find(|one| one.handle == handle).cloned()
    };
    let (event, timer, direct) = (
        makes_an_event(),
        makes_a_timer(),
        makes_one_with_the_nt_call(),
    );
    let census = read();
    // The maker of the first two is the `windows` crate's wrapper, a frame of this executable;
    // the function that called it is next. The third calls the stub itself.
    for (handle, kind, by, at) in [
        (event, "Event", "makes_an_event", 1),
        (timer, "Timer", "makes_a_timer", 1),
        (direct, "Event", "makes_one_with_the_nt_call", 0),
    ] {
        let one = find(&census, handle.0 as usize)
            .unwrap_or_else(|| panic!("no {kind} {handle:?} is held"));
        let named = crate::symbols::named(&one.frames);
        println!("made self-check: {kind} made by {named:?}");
        assert_eq!(
            (one.kind.as_str(), one.maker),
            (kind, Maker::Flashrail),
            "a {kind} {by} made: {one:?}"
        );
        assert!(
            named.get(at).is_some_and(|frame| frame.contains(by)),
            "a {kind} {by} made is named by {named:?}"
        );
        assert!(
            call_site(&one.frames)
                .first()
                .is_some_and(|frame| crate::symbols::name_of(*frame).contains(by)),
            "a {kind} {by} made is not told apart by its call site: {:?}",
            call_site(&one.frames)
                .iter()
                .map(|frame| crate::symbols::name_of(*frame))
                .collect::<Vec<_>>()
        );
    }
    // A key `shlwapi`'s call opens is made in Windows' handle layer itself (on this build its
    // `SHReg*` calls are kernelbase's), so Flashrail's frame is its maker: Flashrail's either way.
    // A socket is made by Winsock's own modules on Flashrail's call: its `\Device\Afd` handle.
    let before: std::collections::BTreeSet<(usize, u64)> = read()
        .held
        .iter()
        .map(|one| (one.handle, one.seq))
        .collect();
    let (key, socket) = (opens_a_key_through_shlwapi(), opens_a_socket());
    let census = read();
    let key_came = census
        .held
        .iter()
        .find(|one| one.kind == "Key" && !before.contains(&(one.handle, one.seq)))
        .cloned();
    assert!(
        key_came.as_ref().is_some_and(|one| matches!(
            one.maker,
            Maker::Flashrail | Maker::ForFlashrail
        ) && said(one).contains("opens_a_key_through_shlwapi")),
        "the key shlwapi opened on Flashrail's call is not Flashrail's: {key_came:?}"
    );
    for (handle, by) in [(socket, "opens_a_socket")] {
        let one = find(&census, handle).unwrap_or_else(|| {
            panic!(
                "{by}'s handle is not held: what came is {:?}",
                census
                    .held
                    .iter()
                    .filter(|one| !before.contains(&(one.handle, one.seq)))
                    .map(|one| format!("{} {:?} by {}", one.kind, one.maker, said(one)))
                    .collect::<Vec<_>>()
            )
        });
        let says = said(&one);
        println!(
            "made self-check: a {} {by} asked for, made by {says}",
            one.kind
        );
        assert_eq!(
            one.maker,
            Maker::ForFlashrail,
            "a handle a module of Windows' made on Flashrail's call ({by}): {one:?}, {says}"
        );
        assert!(
            says.contains(by) && !says.starts_with("Windows' handle layer"),
            "a handle made for {by} is not named by the module that made it and by {by}: {says}"
        );
    }
    // SAFETY: the key and the socket opened above.
    unsafe {
        SHRegCloseUSKey(key);
        closesocket(socket);
    }
    // A handle a gate's reading makes is the gate's.
    let gates = reading(makes_an_event);
    let census = read();
    assert_eq!(
        find(&census, gates.0 as usize).map(|one| one.maker),
        Some(Maker::Gate),
        "a handle made by a gate's reading is not the gate's"
    );
    // SAFETY: the event made above.
    let _ = unsafe { windows::Win32::Foundation::CloseHandle(gates) };
    // A thread that runs Windows' code alone: it begins at kernel32's CreateThreadpool, which
    // makes a pool (a worker factory and its completion port) with no frame of Flashrail's.
    let before: std::collections::BTreeSet<usize> =
        census.held.iter().map(|one| one.handle).collect();
    let mut windows_thread = 0u32;
    // SAFETY: an export of a loaded module, by name, called as a thread's start with one
    // argument, which CreateThreadpool takes (reserved, null).
    let thread = unsafe {
        let pool = windows::Win32::System::LibraryLoader::GetProcAddress(
            windows::Win32::System::LibraryLoader::GetModuleHandleW(windows::core::w!(
                "kernel32.dll"
            ))
            .expect("kernel32"),
            windows::core::s!("CreateThreadpool"),
        )
        .expect("CreateThreadpool");
        let start: unsafe extern "system" fn(*mut core::ffi::c_void) -> u32 =
            std::mem::transmute(pool);
        CreateThread(
            None,
            0,
            Some(start),
            None,
            THREAD_CREATION_FLAGS(0),
            Some(&raw mut windows_thread),
        )
    }
    .expect("a thread");
    // SAFETY: the thread made above, waited for and closed.
    unsafe {
        WaitForSingleObject(thread, INFINITE);
        let _ = windows::Win32::Foundation::CloseHandle(thread);
    }
    let census = read();
    // What that thread made (this one's own printing above loads dbghelp's files meanwhile).
    let came: Vec<Held> = census
        .held
        .iter()
        .filter(|one| !before.contains(&one.handle) && one.tid == windows_thread)
        .cloned()
        .collect();
    println!(
        "made self-check: Windows' own thread made {:?}",
        came.iter()
            .map(|one| format!("{} {:?} by {}", one.kind, one.maker, said(one)))
            .collect::<Vec<_>>()
    );
    assert!(
        came.iter().any(|one| one.kind == "TpWorkerFactory"),
        "the thread made no worker factory: {came:?}"
    );
    assert!(
        came.iter().all(|one| one.maker == Maker::Windows),
        "a handle a thread of Windows' code alone made is not Windows': {came:?}"
    );
    // The default pool's workers starting: eight callbacks held together, so the pool starts
    // workers for them, then let go.
    static HELD: AtomicUsize = AtomicUsize::new(0);
    static GO: AtomicBool = AtomicBool::new(false);
    unsafe extern "system" fn hold(_: PTP_CALLBACK_INSTANCE, _: *mut core::ffi::c_void) {
        HELD.fetch_add(1, Ordering::SeqCst);
        while !GO.load(Ordering::SeqCst) {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        HELD.fetch_sub(1, Ordering::SeqCst);
    }
    let pool = crate::handles::pool_worker_place();
    let workers = || {
        crate::handles::listed()
            .iter()
            .filter(|one| {
                one.start
                    .is_some_and(|at| crate::handles::place_of(at) == pool)
            })
            .count()
    };
    let ours_of = |census: &Census| {
        let mut all = census.tally(Maker::Flashrail);
        for (kind, count) in census.tally(Maker::ForFlashrail) {
            *all.entry(format!("{kind} (for)")).or_insert(0) += count;
        }
        all
    };
    let mine_before = ours_of(&read());
    let workers_before = workers();
    for _ in 0..8 {
        // SAFETY: a callback of this file with no context, on the default pool.
        unsafe { TrySubmitThreadpoolCallback(Some(hold), None, None) }.expect("a callback");
    }
    let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while HELD.load(Ordering::SeqCst) < 8 {
        assert!(
            std::time::Instant::now() < until,
            "the pool never ran eight callbacks at once"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let workers_during = workers();
    GO.store(true, Ordering::SeqCst);
    while HELD.load(Ordering::SeqCst) > 0 {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let census = read();
    println!(
        "made self-check: the pool's workers went {workers_before} -> {workers_during}; Flashrail's handles {mine_before:?} -> {:?}",
        ours_of(&census)
    );
    assert!(
        workers_during > workers_before,
        "the pool started no worker"
    );
    assert_eq!(
        ours_of(&census),
        mine_before,
        "the pool's workers starting moved Flashrail's handles"
    );
    // A thread becoming a GUI thread: what the kernel puts in the table for it (no call
    // returns it, so no hook sees it) and what a hooked call makes on it, each taken out when
    // the thread ends; and the thread listed as a GUI thread while it runs.
    let before = read();
    let unseen_before = before.tally(Maker::Unseen);
    let stale_before = (before.stale, before.overwritten);
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let (turned, has_turned) = std::sync::mpsc::channel::<u32>();
    let thread = std::thread::spawn(move || {
        // SAFETY: takes nothing; makes this thread a GUI thread.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::IsGUIThread(true) };
        // SAFETY: takes nothing.
        let _ = turned.send(unsafe { GetCurrentThreadId() });
        let _ = wait.recv();
    });
    let gui_tid = has_turned.recv().expect("the thread turned GUI");
    let during = read();
    let unseen_during = during.tally(Maker::Unseen);
    let made_on_it: Vec<String> = during
        .held
        .iter()
        .filter(|one| one.tid == gui_tid)
        .map(|one| format!("{} {:?} by {}", one.kind, one.maker, said(one)))
        .collect();
    let listed = crate::handles::listed();
    let as_listed = listed.iter().find(|one| one.tid == gui_tid).cloned();
    let _ = go.send(());
    thread.join().expect("the GUI thread ends");
    let after = read();
    let unseen_after = after.tally(Maker::Unseen);
    let listed_after = crate::handles::listed();
    println!(
        "made self-check: a thread turning GUI: unseen {unseen_before:?}\n  while it runs {unseen_during:?}, made on it {made_on_it:?}, listed as {as_listed:?}\n  after it ends {unseen_after:?}"
    );
    assert!(
        as_listed.as_ref().is_some_and(|one| one.gui),
        "a thread turned GUI is not listed as a GUI thread: {as_listed:?}"
    );
    assert!(
        !listed_after.iter().any(|one| one.tid == gui_tid),
        "a GUI thread that ended is still listed"
    );
    let mut expected = unseen_before.clone();
    for kind in EACH_GUI_THREAD {
        *expected.entry(kind.to_string()).or_insert(0) += 1;
    }
    assert_eq!(
        unseen_during, expected,
        "a thread turning GUI did not bring exactly what the gate attributes to it"
    );
    let mut makes: Vec<&str> = during
        .held
        .iter()
        .filter(|one| one.tid == gui_tid && one.maker != Maker::Gate)
        .map(|one| one.kind.as_str())
        .collect();
    makes.sort();
    let mut wanted = GUI_THREAD_MAKES.to_vec();
    wanted.sort();
    assert_eq!(
        makes, wanted,
        "a thread turning GUI made other handles than the gate attributes to it: {made_on_it:?}"
    );
    assert_eq!(
        unseen_after, unseen_before,
        "a GUI thread's ending did not take what it brought"
    );
    assert!(
        !after
            .held
            .iter()
            .any(|one| one.tid == gui_tid && one.maker != Maker::Unseen),
        "what a GUI thread made outlived it"
    );
    assert_eq!(
        (after.stale, after.overwritten),
        stale_before,
        "a GUI thread's ending left notes of handles no hook saw closed"
    );
    // A close forgets; a duplicate is noted; one that closes its source forgets the source.
    // SAFETY: the handles made above, each closed once; duplicates within this process.
    unsafe {
        let _ = windows::Win32::Foundation::CloseHandle(direct);
        let mut copy = HANDLE::default();
        DuplicateHandle(
            GetCurrentProcess(),
            event,
            GetCurrentProcess(),
            &mut copy,
            0,
            false,
            DUPLICATE_SAME_ACCESS,
        )
        .expect("a duplicate");
        let mut moved = HANDLE::default();
        DuplicateHandle(
            GetCurrentProcess(),
            timer,
            GetCurrentProcess(),
            &mut moved,
            0,
            false,
            DUPLICATE_SAME_ACCESS | CLOSE,
        )
        .expect("a duplicate that closes its source");
        let census = read();
        let copied = find(&census, copy.0 as usize).expect("the duplicate is held");
        assert_eq!(
            (copied.kind.as_str(), copied.maker),
            ("Event", Maker::Flashrail)
        );
        let timer_now = find(&census, moved.0 as usize).expect("the moved timer is held");
        assert_eq!(
            (timer_now.kind.as_str(), timer_now.maker),
            ("Timer", Maker::Flashrail)
        );
        assert_eq!(
            census.stale, 0,
            "a closed handle is still noted: {census:?}"
        );
        assert!(census.mismatched.is_empty(), "{:?}", census.mismatched);
        // Through a handle to this process that may duplicate but not be asked its id: the
        // source's close is still seen as this process's.
        let process = OpenProcess(PROCESS_DUP_HANDLE, false, GetCurrentProcessId())
            .expect("this process, to duplicate from");
        assert_eq!(
            GetProcessId(process),
            0,
            "a handle without query access was asked its id"
        );
        let mut again = HANDLE::default();
        DuplicateHandle(
            process,
            moved,
            GetCurrentProcess(),
            &mut again,
            0,
            false,
            DUPLICATE_SAME_ACCESS | CLOSE,
        )
        .expect("a duplicate through a handle without query access");
        let _ = windows::Win32::Foundation::CloseHandle(process);
        let census = read();
        assert_eq!(
            (census.stale, census.overwritten),
            (0, 0),
            "a source closed through a handle without query access is still noted"
        );
        assert!(
            find(&census, again.0 as usize).is_some_and(|one| one.maker == Maker::Flashrail),
            "the duplicate made through it is not noted"
        );
        // A close of the value with its tag bits set, which the kernel ignores, forgets it too.
        windows::Win32::Foundation::CloseHandle(HANDLE((copy.0 as usize | 3) as Raw))
            .expect("a close of a tagged value");
        for handle in [event, again] {
            let _ = windows::Win32::Foundation::CloseHandle(handle);
        }
        let census = read();
        assert_eq!(
            (census.stale, census.overwritten),
            (0, 0),
            "a closed handle is still noted: {:?}",
            census.written_over
        );
    }
    remove().expect("the hooks come out");
    for (stub, original, _) in &placed {
        // SAFETY: 16 bytes of ntdll's code.
        let now = unsafe { std::slice::from_raw_parts(*stub as *const u8, 16) };
        assert_eq!(
            now, original,
            "a stub at {stub:#x} did not get its own bytes back"
        );
    }
    let after = makes_an_event();
    let census = self::census();
    assert_eq!(
        find(&census, after.0 as usize).map(|one| one.maker),
        Some(Maker::Unseen),
        "a handle made with the hooks out was noted"
    );
    // SAFETY: the event made above.
    let _ = unsafe { windows::Win32::Foundation::CloseHandle(after) };
    println!(
        "made self-check: {} stubs hooked and given back; {} threads begun during a rewrite moved clear of a stub",
        placed.len(),
        SETTLED.load(Ordering::SeqCst)
    );
}

/// The rules with no hooks in, run where the self-check is: who made a handle, by its stack
/// (an empty stack is unseen, only a stack read whole inside Windows' is Windows'), and where a
/// thread stopped inside a rewritten stub goes on.
pub fn rules_check() {
    for (name, krate) in [
        ("windows::Win32::System::Threading::CreateEventW<...>", Some("windows")),
        ("<std::fs::File as std::io::Read>::read", Some("std")),
        ("flashrail_core::icons::Icons::save", Some("flashrail_core")),
        (
            "RINvNtNtNtCs7sS1vOZsZL1_7windows5Win326System9Threading12CreateEventWINtNtCs7uUmbfRqPp3_4core6option6OptionRNtNtCsf44rQ8i8Gxy_15windows_strings6pcwstr6PCWSTREECs3GvpdS8hGA7_4cpal",
            Some("windows"),
        ),
        (
            "RNvMs5_NtCsg1aDjJ6Ud3l_5alloc7raw_vecNtB5_11RawVecInner15try_allocate_inCs2oElr9KR9_6moxcms",
            Some("alloc"),
        ),
        ("0x7ff812340000", None),
    ] {
        assert_eq!(crate_of(name), krate, "the crate of {name}");
    }
    let layer = |frame: usize| (0x100..0x200).contains(&frame);
    let ours = |frame: usize| (0x1000..0x2000).contains(&frame);
    assert_eq!(
        classify(&[], layer, ours).0,
        Maker::Unseen,
        "an empty stack"
    );
    assert_eq!(
        classify(&[0x110, 0x1010, 0x1020], layer, ours),
        (Maker::Flashrail, 0x1010, 1),
        "Flashrail's code called the layer"
    );
    assert_eq!(
        classify(&[0x110, 0x9000, 0x9100, 0x1020], layer, ours),
        (Maker::ForFlashrail, 0x9000, 3),
        "a module of Windows' on Flashrail's call"
    );
    assert_eq!(
        classify(&[0x110, 0x9000, 0x9100], layer, ours),
        (Maker::Windows, 0x9000, 1),
        "Windows' own"
    );
    assert_eq!(
        classify(&[0x110, 0x120], layer, ours).0,
        Maker::Windows,
        "a stack inside the layer alone"
    );
    let (stub, trampoline, hook) = (0x7000usize, 0x5000usize, 0x3000usize);
    assert_eq!(
        moved_rip(stub, stub, trampoline, hook, true),
        None,
        "at the start"
    );
    assert_eq!(
        moved_rip(stub + 3, stub, trampoline, hook, true),
        Some(trampoline + 3),
        "inside the stub going in"
    );
    assert_eq!(moved_rip(stub + 16, stub, trampoline, hook, true), None);
    assert_eq!(
        moved_rip(stub + 10, stub, trampoline, hook, false),
        Some(hook),
        "between the patch's two instructions coming out"
    );
    assert_eq!(moved_rip(stub + 5, stub, trampoline, hook, false), None);
}
