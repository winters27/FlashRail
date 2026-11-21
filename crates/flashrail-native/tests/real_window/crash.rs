//! What a case's child leaves when it panics: a backtrace and a minidump of itself.
//!
//! A panic inside GPUI's loop cannot unwind out of the window procedure, so the child aborts
//! with 0xc0000409 (a fail-fast stop) right after the panic hook runs, and nothing after it does.
//! So the child's own panic hook, run before that abort, prints the panic's backtrace, writes it
//! beside a minidump of the process (`MiniDumpWriteDump`, with thread information and the memory
//! the stacks point at) in `target/tmp/native-real/dumps/<case>-<pid>.dmp` and `.txt`. Nothing
//! here depends on a setting of the machine's: no registry key, no error reporting.
//!
//! A child whose case panics on purpose (the panic cases that end with 76) writes no dump.

use std::io::Write;
use std::os::windows::io::AsRawHandle;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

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

/// The dump the child `pid` running `case` left, and its backtrace.
pub fn left_by(case: &str, pid: u32) -> (PathBuf, PathBuf) {
    let base = dumps_folder().join(format!("{case}-{pid}"));
    (base.with_extension("dmp"), base.with_extension("txt"))
}

/// Set once the first panic is written: the abort that follows a panic in a function that
/// cannot unwind runs the hook a second time.
static WRITTEN: AtomicBool = AtomicBool::new(false);

/// Installs the child's hook for `case`, after the one there.
pub fn install(case: &str) {
    let case = case.to_string();
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        previous(info);
        if WRITTEN.swap(true, Ordering::SeqCst) {
            return;
        }
        let trace = std::backtrace::Backtrace::force_capture();
        eprintln!("child {case}: the panic's backtrace:\n{trace}");
        // SAFETY: a plain read of this process's id.
        let pid = unsafe { GetCurrentProcessId() };
        let (dump, text) = left_by(&case, pid);
        let _ = std::fs::create_dir_all(dumps_folder());
        if let Ok(mut file) = std::fs::File::create(&text) {
            let _ = writeln!(file, "{info}\n\n{trace}");
        }
        match write_dump(&dump) {
            Ok(()) => eprintln!("child {case}: a dump is in {}", dump.display()),
            Err(why) => eprintln!("child {case}: no dump was written: {why}"),
        }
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
    let (dump, text) = left_by(CHILD, pid);
    let size = std::fs::metadata(&dump).map(|m| m.len()).unwrap_or(0);
    let trace = std::fs::read_to_string(&text).unwrap_or_default();
    let _ = std::fs::remove_file(&dump);
    let _ = std::fs::remove_file(&text);
    let _ = std::fs::remove_dir(dumps_folder());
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
