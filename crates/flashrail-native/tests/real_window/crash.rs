//! What a case's child leaves when it panics: a backtrace and a minidump of itself.
//!
//! A panic inside GPUI's loop cannot unwind out of the window procedure, so the child aborts
//! with 0xc0000409 (a fail-fast stop) right after the panic hook runs, and nothing after it does.
//! So the child's own panic hook, run before that abort, prints the panic's backtrace, writes it
//! beside a minidump of the process (`MiniDumpWriteDump`, with thread information and the memory
//! the stacks point at) in `target/tmp/native-real/dumps/<case>-<pid>-<n>.dmp` and `.txt`, `n`
//! counting the panics the process has had from 0: a panic that was caught leaves its own files,
//! so the abort after it leaves the next ones rather than finding the first taken. A panic on
//! another thread while one is being written waits for it, up to 2 s. Nothing here depends on a
//! setting of the machine's: no registry key, no error reporting.
//!
//! A child whose case panics on purpose (the panic cases that end with 76) writes no dump.

use std::io::Write;
use std::os::windows::io::AsRawHandle;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Diagnostics::Debug::{
    MiniDumpWithIndirectlyReferencedMemory, MiniDumpWithThreadInfo, MiniDumpWriteDump,
    MINIDUMP_TYPE,
};
use windows::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId};

/// The child case that panics on purpose to show what a panic leaves.
pub const CHILD: &str = "a_panic_in_a_case_leaves_a_backtrace_and_a_dump";

/// Where the dumps go.
pub fn dumps_folder() -> PathBuf {
    PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("native-real")
        .join("dumps")
}

/// The dump the `n`th panic of the child `pid` running `case` left, and its backtrace.
pub fn left_by(case: &str, pid: u32, n: u32) -> (PathBuf, PathBuf) {
    let base = dumps_folder().join(format!("{case}-{pid}-{n}"));
    (base.with_extension("dmp"), base.with_extension("txt"))
}

/// Every dump the child `pid` running `case` left, in the order of its panics.
pub fn dumps_left_by(case: &str, pid: u32) -> Vec<PathBuf> {
    let prefix = format!("{case}-{pid}-");
    let mut found: Vec<(u32, PathBuf)> = std::fs::read_dir(dumps_folder())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let name = path.file_name()?.to_str()?;
            let n = name.strip_prefix(&prefix)?.strip_suffix(".dmp")?;
            Some((n.parse().ok()?, path))
        })
        .collect();
    found.sort();
    found.into_iter().map(|(_, path)| path).collect()
}

/// How many panics this process has written files for, which numbers the next.
static WRITTEN: AtomicU32 = AtomicU32::new(0);

/// Set while a panic's files are being written, which another thread's panic waits out.
static WRITING: AtomicBool = AtomicBool::new(false);

/// How long a panic waits for the one being written before it gives up its own files.
const WAIT: Duration = Duration::from_secs(2);

/// Installs the child's hook for `case`, after the one there.
pub fn install(case: &str) {
    let case = case.to_string();
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        previous(info);
        let waiting = Instant::now();
        while WRITING.swap(true, Ordering::SeqCst) {
            if waiting.elapsed() > WAIT {
                eprintln!("child {case}: a panic was still being written after 2 s, so this one leaves no dump");
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let trace = std::backtrace::Backtrace::force_capture();
        eprintln!("child {case}: the panic's backtrace:\n{trace}");
        // SAFETY: a plain read of this process's id.
        let pid = unsafe { GetCurrentProcessId() };
        let (dump, text) = left_by(&case, pid, WRITTEN.fetch_add(1, Ordering::SeqCst));
        let _ = std::fs::create_dir_all(dumps_folder());
        if let Ok(mut file) = std::fs::File::create(&text) {
            let _ = writeln!(file, "{info}\n\n{trace}");
        }
        match write_dump(&dump) {
            Ok(()) => eprintln!("child {case}: a dump is in {}", dump.display()),
            Err(why) => eprintln!("child {case}: no dump was written: {why}"),
        }
        WRITING.store(false, Ordering::SeqCst);
    }));
}

/// A minidump of this process in `path`.
fn write_dump(path: &std::path::Path) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|why| format!("{}: {why}", path.display()))?;
    let kind = MINIDUMP_TYPE(MiniDumpWithThreadInfo.0 | MiniDumpWithIndirectlyReferencedMemory.0);
    // SAFETY: this process's own handle and id, and a file handle alive for the call.
    unsafe {
        MiniDumpWriteDump(
            GetCurrentProcess(),
            GetCurrentProcessId(),
            HANDLE(file.as_raw_handle()),
            kind,
            None,
            None,
            None,
        )
    }
    .map_err(|why| why.to_string())
}

/// The frame the case's panic names, kept out of line so the backtrace shows it.
#[inline(never)]
pub fn a_frame_that_panics_on_purpose() {
    panic!("on purpose: a case that fails, to show what it leaves");
}

/// The suite's case: the child panics, aborts with 0xc0000409, and leaves its dump and a
/// backtrace naming the panicking frame.
pub fn a_panic_in_a_case_leaves_a_backtrace_and_a_dump() {
    let pid = crate::launcher::run_child_for_pid(CHILD);
    let (dump, text) = left_by(CHILD, pid, 0);
    let size = std::fs::metadata(&dump).map(|m| m.len()).unwrap_or(0);
    let trace = std::fs::read_to_string(&text).unwrap_or_default();
    remove_left_by(CHILD, pid);
    assert!(
        size > 4096,
        "the child left no dump in {} ({size} bytes)",
        dump.display()
    );
    assert!(
        trace.contains("a_frame_that_panics_on_purpose"),
        "the backtrace does not name the frame that panicked:\n{trace}"
    );
    println!("crash: the child left a {size}-byte dump and a backtrace naming its frame");
}

/// The child case whose panic is caught, and whose next one aborts it.
pub const CHILD_AFTER_CAUGHT: &str = "a_panic_after_a_caught_one_leaves_a_dump_of_its_own";

/// The child's body: a panic caught, then the panic that ends it.
pub fn a_caught_panic_then_an_abort() {
    let _ = std::panic::catch_unwind(a_frame_that_panics_on_purpose);
    a_frame_that_panics_on_purpose();
}

/// Removes every file the child `pid` running `case` left.
fn remove_left_by(case: &str, pid: u32) {
    for dump in dumps_left_by(case, pid) {
        let _ = std::fs::remove_file(&dump);
        let _ = std::fs::remove_file(dump.with_extension("txt"));
    }
    let _ = std::fs::remove_dir(dumps_folder());
}

/// The suite's case: a panic the child caught leaves the first dump, and the panic that aborts
/// it leaves the second, in a file of its own rather than finding the name taken.
pub fn a_panic_after_a_caught_one_leaves_a_dump_of_its_own() {
    let pid = crate::launcher::run_child_for_pid(CHILD_AFTER_CAUGHT);
    let sizes: Vec<u64> = (0..2)
        .map(|n| {
            let (dump, _) = left_by(CHILD_AFTER_CAUGHT, pid, n);
            std::fs::metadata(&dump).map(|m| m.len()).unwrap_or(0)
        })
        .collect();
    let (_, second) = left_by(CHILD_AFTER_CAUGHT, pid, 1);
    let trace = std::fs::read_to_string(&second).unwrap_or_default();
    let listed = dumps_left_by(CHILD_AFTER_CAUGHT, pid).len();
    remove_left_by(CHILD_AFTER_CAUGHT, pid);
    assert!(
        sizes.iter().all(|size| *size > 4096),
        "the caught panic and the abort after it should leave a dump each: {sizes:?} bytes"
    );
    assert!(
        trace.contains("a_frame_that_panics_on_purpose"),
        "the second panic's backtrace does not name its frame:\n{trace}"
    );
    println!("crash: the child left {listed} dumps, the second {} bytes", sizes[1]);
}
