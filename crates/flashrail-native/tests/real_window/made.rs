//! Who made each kernel handle this process holds, caught as it is made: the cycle gates judge
//! the handles Flashrail's own code made, exactly, and leave the handles Windows' own workers make
//! and close on clocks of their own (COM's, the TLS stack's, the thread pool's) to Windows (D245).
//!
//! **How.** Every `ntdll` export that gives this process a new handle ([`specs`]: `NtCreateEvent`,
//! `NtOpenKey`, `NtDuplicateObject`, ...) and `NtClose` are hooked inline, in this test
//! executable's process only and only while a case asks for it ([`install`], [`remove`]). The
//! first 16 bytes of each syscall stub (`mov r10, rcx; mov eax, n; test byte [7FFE0308], 1`)
//! become a jump to a hook taking the same arguments, which calls a copy of those 16 bytes ending
//! in a jump back to the stub's own `jne` and `syscall`: the kernel sees the call that was made,
//! and its status is returned unchanged. A handle the call gave is noted with the stack that
//! asked for it (`RtlCaptureStackBackTrace` from the hook itself, its own frame skipped) in a
//! table of this file's static memory, and a close forgets it. A hook allocates nothing, opens no
//! handle and takes no lock but its table's SRW lock, held for a copy.
//!
//! **Whose.** The maker is the first frame outside Windows' handle layer (`ntdll`, `kernelbase`,
//! `kernel32`): the code that called `CreateEventW`, `RegOpenKeyExW` or the `Nt` call itself, by
//! module and offset. In this executable's image (Flashrail, GPUI and every crate under them, all
//! linked into it) it is Flashrail's ([`Maker::Flashrail`]); in another module it is that
//! module's, noted as made for Flashrail when Flashrail's code is further down the stack
//! ([`Maker::ForFlashrail`]) and as Windows' own when it is not ([`Maker::Windows`]). A handle open
//! now that no hook saw made is [`Maker::Unseen`]: one made before the hooks went in, or by a path
//! that gives a handle without one of these calls returning it (the kernel's, see [`UNHOOKED`]).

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
}

// Called bare, not through the `windows` crate's wrappers: a failed call there builds an error
// that may load a module, which must never happen while other threads are stopped ([`stopped`]).
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentThreadId() -> u32;
    fn GetCurrentProcessId() -> u32;
    fn GetProcessId(process: HANDLE) -> u32;
    fn OpenThread(access: u32, inherit: i32, tid: u32) -> HANDLE;
    fn SuspendThread(thread: HANDLE) -> u32;
    fn ResumeThread(thread: HANDLE) -> u32;
    fn GetThreadContext(thread: HANDLE, context: *mut CONTEXT) -> i32;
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

/// How many frames a hook captures, and how many of them a note keeps from the maker on.
const DEPTH: usize = 62;
const KEPT: usize = 12;
/// Handle values are multiples of four from four up; the table holds the first 65,536.
const SLOTS: usize = 1 << 16;

const DUPLICATE_CLOSE_SOURCE: usize = 1;

/// Who asked for a handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Maker {
    /// Code in this executable's image asked for it.
    Flashrail,
    /// Another module asked for it, with Flashrail's code further down the stack.
    ForFlashrail,
    /// Another module asked for it, with none of Flashrail's code on the stack: a thread of
    /// Windows' own, or Windows' handle layer itself.
    Windows,
    /// No hook saw it made.
    Unseen,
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
/// thread began, by which hook, who made it, the maker's frame, and the frames from it on.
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
/// This executable's image and Windows' handle layer, as (start, end).
static EXE: [AtomicUsize; 2] = [const { AtomicUsize::new(0) }; 2];
static LAYER: [AtomicUsize; 6] = [const { AtomicUsize::new(0) }; 6];
static PROCESS: AtomicU32 = AtomicU32::new(0);
/// The thread putting the hooks in or taking them out, whose own calls meanwhile pass unnoted:
/// it must never wait on a lock a stopped thread holds.
static PATCHER: AtomicU32 = AtomicU32::new(0);
static ON: AtomicBool = AtomicBool::new(false);

/// Each stub hooked: where, its own 16 bytes, and the 16 that jump to the hook.
struct Placed {
    stub: usize,
    original: [u8; 16],
    patch: [u8; 16],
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

fn in_exe(address: usize) -> bool {
    in_range(address, &EXE)
}

fn in_layer(address: usize) -> bool {
    in_range(address, &LAYER)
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

fn is_self(process: usize) -> bool {
    // SAFETY: a handle the call was given, asked for its process id only.
    process == usize::MAX
        || unsafe { GetProcessId(HANDLE(process as Raw)) } == PROCESS.load(Ordering::Relaxed)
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

fn note(index: usize, handle: usize, frames: &[Raw]) {
    let Some(handle) = value(handle) else {
        return;
    };
    let mut all = [0usize; DEPTH];
    for (into, frame) in all.iter_mut().zip(frames) {
        *into = *frame as usize;
    }
    let all = &all[..frames.len()];
    let at = all.iter().position(|frame| !in_layer(*frame));
    let caller = at.map_or(0, |at| all[at]);
    let maker = if caller != 0 && in_exe(caller) {
        Maker::Flashrail
    } else if all.iter().any(|frame| in_exe(*frame)) {
        Maker::ForFlashrail
    } else {
        Maker::Windows
    };
    let mut kept = [0usize; KEPT];
    for (into, frame) in kept.iter_mut().zip(&all[at.unwrap_or(0)..]) {
        *into = *frame;
    }
    let start = crate::handles::start_of(HANDLE(-2isize as Raw)).unwrap_or(0);
    // SAFETY: takes nothing.
    let tid = unsafe { GetCurrentThreadId() };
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
/// kept is the code that called the stub.
macro_rules! arity {
    ($($hook:ident($($arg:ident),+);)*) => {$(
        unsafe extern "system" fn $hook<const I: usize>($($arg: usize),+) -> i32 {
            // SAFETY: the trampoline of hook I, written by `install` before any stub jumps here,
            // which takes exactly these arguments.
            let original: unsafe extern "system" fn($($arg: usize),+) -> i32 =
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

/// Runs `work` with every other thread of this process stopped where none is inside the first 16
/// bytes of a stub in `stubs`, so no thread runs a stub half old and half new. Between the
/// first stop and the last resume nothing allocates, loads a module or waits on a lock another
/// thread may hold; this thread's own calls into the hooks pass unnoted meanwhile.
fn stopped(stubs: &[usize], work: &mut dyn FnMut()) -> Result<(), String> {
    const MOST: usize = 2048;
    // Suspend and resume, get context, query.
    const ACCESS: u32 = 0x0002 | 0x0008 | 0x0040;
    // SAFETY: takes nothing.
    let me = unsafe { GetCurrentThreadId() };
    PATCHER.store(me, Ordering::SeqCst);
    #[derive(Clone, Copy)]
    enum Why {
        List,
        Context(u32),
        Inside(u32, usize),
    }
    let mut buffer = vec![0u64; 1 << 17];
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
            // `GetThreadContext` needs its CONTEXT 16-byte aligned, which the binding's type
            // alone is not.
            #[repr(C, align(16))]
            struct Aligned(CONTEXT);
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
            work();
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
        };
        format!("the other threads could not be stopped clear of the stubs in 2,000 tries; the last time {last}")
    })
}

/// Writes `to` over each placed stub's 16 bytes where they are `from`, with every other thread
/// stopped, and says which stubs did not take it.
fn rewrite(placed: &[Placed], forward: bool) -> Result<(), String> {
    let stubs: Vec<usize> = placed.iter().map(|one| one.stub).collect();
    let mut failed = vec![0usize; placed.len()];
    let mut failures = 0usize;
    stopped(&stubs, &mut || {
        for one in placed {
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
            if !ok {
                failed[failures] = one.stub;
                failures += 1;
            }
        }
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
/// noted with its maker. Exports this build's `ntdll` lacks are left out and listed
/// ([`left_out`]); a stub that is not the plain form is left out and listed with why. Panics
/// when the hooks are in already.
pub fn install() -> Result<(), String> {
    assert!(!ON.load(Ordering::SeqCst), "the hooks are in already");
    use windows::core::w;
    // SAFETY: takes nothing.
    PROCESS.store(unsafe { GetCurrentProcessId() }, Ordering::SeqCst);
    let exe = image(module(windows::core::PCWSTR::null()).ok_or("this executable")?);
    EXE[0].store(exe.0, Ordering::SeqCst);
    EXE[1].store(exe.1, Ordering::SeqCst);
    let ntdll = module(w!("ntdll.dll")).ok_or("ntdll")?;
    for (n, name) in [w!("ntdll.dll"), w!("kernelbase.dll"), w!("kernel32.dll")]
        .into_iter()
        .enumerate()
    {
        let (start, end) = image(module(name).ok_or("a module of Windows' handle layer")?);
        LAYER[2 * n].store(start, Ordering::SeqCst);
        LAYER[2 * n + 1].store(end, Ordering::SeqCst);
    }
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
            left.push((spec.name, "not in this build's ntdll".to_string()));
            continue;
        };
        let stub = found as usize;
        let mut bytes = [0u8; 24];
        // SAFETY: 24 bytes of ntdll's code from an export's address.
        unsafe { std::ptr::copy_nonoverlapping(stub as *const u8, bytes.as_mut_ptr(), 24) };
        if !plain(&bytes) {
            left.push((
                spec.name,
                format!("not the plain syscall stub: {bytes:02x?}"),
            ));
            continue;
        }
        if stub % 16 != 0 {
            left.push((
                spec.name,
                format!("its stub at {stub:#x} is not 16-byte aligned"),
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
        });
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

/// The exports left out, each with why.
pub fn left_out() -> Vec<(&'static str, String)> {
    LEFT.lock().unwrap_or_else(|p| p.into_inner()).clone()
}

/// One handle open now, with who made it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Held {
    /// Its type, as the system's handle table names it.
    pub kind: String,
    pub maker: Maker,
    /// The maker's frame (0 for one made inside Windows' handle layer, or unseen).
    pub caller: usize,
    /// The frames from the maker's on.
    pub frames: Vec<usize>,
    pub handle: usize,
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

/// Where a handle's maker is, said for a report: the maker's frames named, or the module and
/// offset of a maker outside this executable, or Windows' handle layer.
pub fn said(one: &Held) -> String {
    match one.maker {
        Maker::Flashrail => crate::symbols::named(&one.frames)
            .into_iter()
            .take(6)
            .collect::<Vec<_>>()
            .join(" < "),
        Maker::ForFlashrail | Maker::Windows if one.caller != 0 => {
            crate::handles::place_of(one.caller)
        }
        Maker::ForFlashrail | Maker::Windows => "Windows' handle layer".to_string(),
        Maker::Unseen => "no hook saw it made".to_string(),
    }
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

/// The hooks, checked in a process of their own (`--made-check`): an Event and a Timer
/// Flashrail's code makes, and one it makes with the `Nt` call itself, are Flashrail's and named
/// by the function that made them; the handles a thread that runs no Flashrail code makes (a
/// thread pool Windows makes for itself) are Windows'; the thread pool's workers starting leave
/// Flashrail's handles as they were; a close forgets, a duplicate is noted and a duplicate that
/// closes its source forgets the source; and taking the hooks out gives every stub its own
/// bytes back and notes nothing more. Prints what it read.
pub fn self_check() {
    use windows::Win32::Foundation::{
        DuplicateHandle, DUPLICATE_CLOSE_SOURCE as CLOSE, DUPLICATE_SAME_ACCESS,
    };
    use windows::Win32::System::Threading::{
        CreateThread, GetCurrentProcess, TrySubmitThreadpoolCallback, WaitForSingleObject,
        INFINITE, PTP_CALLBACK_INSTANCE, THREAD_CREATION_FLAGS,
    };
    // The census's type names, learned before anything is judged.
    let _ = crate::handles::by_type();
    install().expect("the hooks go in");
    let left = left_out();
    println!("made self-check: left out {left:?}");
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
    let find = |census: &Census, handle: HANDLE| {
        census
            .held
            .iter()
            .find(|one| one.handle == handle.0 as usize)
            .cloned()
    };
    let (event, timer, direct) = (
        makes_an_event(),
        makes_a_timer(),
        makes_one_with_the_nt_call(),
    );
    let census = census();
    // The maker of the first two is the `windows` crate's wrapper, a frame of this executable;
    // the function that called it is next. The third calls the stub itself.
    for (handle, kind, by, at) in [
        (event, "Event", "makes_an_event", 1),
        (timer, "Timer", "makes_a_timer", 1),
        (direct, "Event", "makes_one_with_the_nt_call", 0),
    ] {
        let one = find(&census, handle).unwrap_or_else(|| panic!("no {kind} {handle:?} is held"));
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
    }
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
    let census = self::census();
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
    let mine_before = self::census().tally(Maker::Flashrail);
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
    let census = self::census();
    println!(
        "made self-check: the pool's workers went {workers_before} -> {workers_during}; Flashrail's handles {mine_before:?} -> {:?}",
        census.tally(Maker::Flashrail)
    );
    assert!(
        workers_during > workers_before,
        "the pool started no worker"
    );
    assert_eq!(
        census.tally(Maker::Flashrail),
        mine_before,
        "the pool's workers starting moved Flashrail's handles"
    );
    // A thread becoming a GUI thread: what the kernel puts in the table for it (no call
    // returns it, so no hook sees it), and takes out when the thread ends.
    let unseen_before = self::census().tally(Maker::Unseen);
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let (turned, has_turned) = std::sync::mpsc::channel::<()>();
    let thread = std::thread::spawn(move || {
        // SAFETY: takes nothing; makes this thread a GUI thread.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::IsGUIThread(true) };
        let _ = turned.send(());
        let _ = wait.recv();
    });
    has_turned.recv().expect("the thread turned GUI");
    let unseen_during = self::census().tally(Maker::Unseen);
    let _ = go.send(());
    thread.join().expect("the GUI thread ends");
    let unseen_after = self::census().tally(Maker::Unseen);
    println!(
        "made self-check: a thread turning GUI: unseen {unseen_before:?}\n  while it runs {unseen_during:?}\n  after it ends {unseen_after:?}"
    );
    let mut expected = unseen_before.clone();
    for kind in crate::gate::EACH_GUI_THREAD {
        *expected.entry(kind.to_string()).or_insert(0) += 1;
    }
    assert_eq!(
        unseen_during, expected,
        "a thread turning GUI did not bring exactly what the gate attributes to it"
    );
    assert_eq!(
        unseen_after, unseen_before,
        "a GUI thread's ending did not take what it brought"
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
        let census = self::census();
        let copied = find(&census, copy).expect("the duplicate is held");
        assert_eq!(
            (copied.kind.as_str(), copied.maker),
            ("Event", Maker::Flashrail)
        );
        let timer_now = find(&census, moved).expect("the moved timer is held");
        assert_eq!(
            (timer_now.kind.as_str(), timer_now.maker),
            ("Timer", Maker::Flashrail)
        );
        assert_eq!(
            census.stale, 0,
            "a closed handle is still noted: {census:?}"
        );
        assert!(census.mismatched.is_empty(), "{:?}", census.mismatched);
        // A close of the value with its tag bits set, which the kernel ignores, forgets it too.
        windows::Win32::Foundation::CloseHandle(HANDLE((copy.0 as usize | 3) as Raw))
            .expect("a close of a tagged value");
        for handle in [event, moved] {
            let _ = windows::Win32::Foundation::CloseHandle(handle);
        }
        let census = self::census();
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
        find(&census, after).map(|one| one.maker),
        Some(Maker::Unseen),
        "a handle made with the hooks out was noted"
    );
    // SAFETY: the event made above.
    let _ = unsafe { windows::Win32::Foundation::CloseHandle(after) };
    println!(
        "made self-check: {} stubs hooked and given back",
        placed.len()
    );
}
