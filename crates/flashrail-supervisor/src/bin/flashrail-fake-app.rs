//! A stand-in for `flashrail-app.exe`, for `tests/lifecycle.rs` only. It speaks the frames as the
//! real app is to and, on command, ends in every way the supervisor must survive. Tests copy it
//! into a per-case folder as `flashrail-app.exe` and steer it with `FLASHRAIL_FAKE_*` variables, which
//! pass through the supervisor because a spawned app inherits its environment.
//!
//! | Variable | Meaning |
//! | --- | --- |
//! | `FLASHRAIL_FAKE_ACTION` | at `FLASHRAIL_FAKE_ACTION_AFTER_MS` (300): `quit`, `quit-session-ending`, `restart`, `exit:<n>`, `panic-main`, `av`, `so`, `oom`, `quit-crash`, `restart-crash`, `panic76`, `hang` |
//! | `FLASHRAIL_FAKE_UPTO_GEN` | the action, the helpers, `HOLD`, `STALL` and the reader and writer panics apply to apps 1 to this (1) |
//! | `FLASHRAIL_FAKE_HOLD_FORWARDS=1` | receive forwards and log them, never handle or acknowledge them |
//! | `FLASHRAIL_FAKE_STALL=1` | read `Hello`, then never read the forward pipe again |
//! | `FLASHRAIL_FAKE_HANDLE_MS` | sleep this long in each forward before acknowledging it |
//! | `FLASHRAIL_FAKE_PANIC=reader` or `writer` | the reader panics on its first `Forward`, the writer on its first `Ack` |
//! | `FLASHRAIL_FAKE_HELPERS` | comma list of `tree`, `session`, `writer`, `person`, and `brief:<n>` (n helpers in the session job, each exiting at once, one after another) |
//! | `FLASHRAIL_FAKE_QUIT_BODY_MS` | the quit body writes `quit-body.log` every 10 ms for this long |
//! | `FLASHRAIL_FAKE_IGNORE_PIPE=1` | a broken forward pipe is logged and ignored |
//! | `FLASHRAIL_FAKE_LEAK_PIPE=1` | the acknowledgement pipe's write end stays inheritable and a helper inside the job holds it |
//! | `FLASHRAIL_FAKE_HANG_AT_EXIT=1` | a TLS callback blocks at `DLL_PROCESS_DETACH`, which only an exit that notifies DLLs runs; `self_exit` does not |
//! | `FLASHRAIL_FAKE_MCP_CODE` | `--mcp` echoes stdin to stdout byte for byte and exits with this (0) |
//! | `FLASHRAIL_FAKE_DEAF=1` | `WM_ENDSESSION` is logged and ignored, so a Restart Manager close must end the process by force |
//!
//! Payload commands, the forward's last argument: `exit0` and `--quit` (acknowledge, then quit),
//! `restart` (acknowledge, then `Quitting { restart }` and 75), `crash-on-handle` (an access
//! violation before the acknowledgement), `crash-after-ack`, `quit-before-ack` (`Quitting` and 0
//! with no acknowledgement, as a forward whose handling quits Flashrail).

#![windows_subsystem = "windows"]

use std::ffi::c_void;
use std::fs::File;
use std::io::{Read, Write};
use std::os::windows::io::FromRawHandle;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use flashrail_supervisor::frames::{read_frame, Frame, ReadError};
use flashrail_supervisor::{code, identity, log_line, self_exit, AppPid, Identity, BUILD, HELLO_BOUND};
use windows::core::{HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    SetHandleInformation, FILETIME, HANDLE, HANDLE_FLAGS, HANDLE_FLAG_INHERIT, HWND, LPARAM,
    LRESULT, WAIT_ABANDONED, WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::System::JobObjects::{
    CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    CreateMutexW, CreateProcessW, DeleteProcThreadAttributeList, GetCurrentProcess,
    GetProcessTimes, InitializeProcThreadAttributeList, UpdateProcThreadAttribute,
    WaitForSingleObject, EXTENDED_STARTUPINFO_PRESENT, LPPROC_THREAD_ATTRIBUTE_LIST,
    PROCESS_CREATION_FLAGS, PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_JOB_LIST, STARTUPINFOEXW,
    STARTUPINFOW,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, PostMessageW, RegisterClassW,
    SetTimer, TranslateMessage, MSG, SW_HIDE, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_ENDSESSION,
    WM_QUERYENDSESSION, WM_TIMER, WNDCLASSW,
};

const WM_APP_FRAME: u32 = WM_APP + 1;

static IDENT: OnceLock<Identity> = OnceLock::new();
static GEN: AtomicIsize = AtomicIsize::new(0);
static HWND_MAIN: AtomicIsize = AtomicIsize::new(0);
static QUITTING: AtomicBool = AtomicBool::new(false);
static HANG_AT_EXIT: AtomicBool = AtomicBool::new(false);
static TO_WRITER: Mutex<Option<Sender<Out>>> = Mutex::new(None);
static FROM_READER: Mutex<Option<Receiver<In>>> = Mutex::new(None);
static TO_MAIN: Mutex<Option<Sender<In>>> = Mutex::new(None);

enum In {
    Frame(Frame),
    PipeEnded,
    Panicked(&'static str),
}

enum Out {
    Frame(Frame),
    Flush(Sender<()>),
}

fn ident() -> &'static Identity {
    IDENT.get_or_init(identity)
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

fn env_ms(name: &str, default: u64) -> Duration {
    Duration::from_millis(env(name).and_then(|v| v.parse().ok()).unwrap_or(default))
}

fn gen() -> u32 {
    GEN.load(Ordering::SeqCst) as u32
}

/// The knobs apply to apps 1 to `FLASHRAIL_FAKE_UPTO_GEN`.
fn early() -> bool {
    gen()
        <= env("FLASHRAIL_FAKE_UPTO_GEN")
            .and_then(|v| v.parse().ok())
            .unwrap_or(1)
}

fn append(file: &str, tag: &str, message: &str) {
    let dir = &ident().data_dir;
    let _ = std::fs::create_dir_all(dir);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(file))
    {
        let _ = f.write_all(log_line(tag, message).as_bytes());
    }
}

fn log(message: &str) {
    append("fake-app.log", &format!("app{}", gen()), message);
}

/// Every exit of the fake app. The hang-at-exit case's sabotage swaps `self_exit` for the Win32
/// exit that notifies DLLs.
fn exit(code: u32) -> ! {
    log(&format!("exit {code}"));
    self_exit(code)
}

// The `--hang-at-exit` mode: the loader runs an image's TLS callbacks with DLL_PROCESS_DETACH during
// an exit that notifies DLLs and never during TerminateProcess (FOLD-8-PICKS).
#[used]
#[link_section = ".CRT$XLY"]
static TLS_CALLBACK: unsafe extern "system" fn(*mut c_void, u32, *mut c_void) = tls_callback;

unsafe extern "system" fn tls_callback(_: *mut c_void, reason: u32, _: *mut c_void) {
    const DLL_PROCESS_DETACH: u32 = 0;
    if reason == DLL_PROCESS_DETACH && HANG_AT_EXIT.load(Ordering::SeqCst) {
        loop {
            std::thread::sleep(Duration::from_secs(1));
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("--mcp") => mcp_echo(),
        Some("--helper") => helper(args.get(2).map(String::as_str).unwrap_or("sleep")),
        Some("--hold-mutex") => hold_mutex(args.get(2).cloned().unwrap_or_default()),
        Some("--app") => app(&args),
        _ => self_exit(code::REFUSED),
    }
}

fn mcp_echo() -> ! {
    append("mcp.log", "mcp", "started");
    let mut stdin = std::io::stdin().lock();
    let mut stdout = std::io::stdout().lock();
    let mut buf = [0u8; 4096];
    loop {
        match stdin.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if stdout
                    .write_all(&buf[..n])
                    .and_then(|_| stdout.flush())
                    .is_err()
                {
                    break;
                }
            }
        }
    }
    let code = env("FLASHRAIL_FAKE_MCP_CODE")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    append("mcp.log", "mcp", &format!("stdin ended, exit {code}"));
    self_exit(code)
}

fn hold_mutex(name: String) -> ! {
    let _m = unsafe { CreateMutexW(None, true, &HSTRING::from(name.as_str())) };
    append("helpers.log", "holder", &format!("holding {name}"));
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

/// Helper processes. Each logs its mode and pid; `tree-child` and `session-child` start a
/// grandchild with a plain `CreateProcessW` and log its pid; `writer` writes a line every 10 ms.
fn helper(mode: &str) -> ! {
    append(
        "helpers.log",
        "helper",
        &format!(
            "mode={mode} FLASHRAIL_TEST_INSTANCE={}",
            std::env::var("FLASHRAIL_TEST_INSTANCE").unwrap_or_default()
        ),
    );
    match mode {
        "tree-child" | "session-child" => match unsafe {
            create(
                &exe(),
                &["--helper".into(), "grandchild".into()],
                &[],
                false,
            )
        } {
            Ok(pi) => append(
                "helpers.log",
                "helper",
                &format!("mode={mode} grandchild pid={}", pi.dwProcessId),
            ),
            Err(e) => append(
                "helpers.log",
                "helper",
                &format!("mode={mode} grandchild failed: {e}"),
            ),
        },
        "writer" => loop {
            append("writer.log", "writer", "write");
            std::thread::sleep(Duration::from_millis(10));
        },
        "brief" => self_exit(0),
        _ => {}
    }
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

fn exe() -> PathBuf {
    // The app beside the supervisor is this exe: a helper is another copy of it.
    flashrail_supervisor::app_program()
}

/// `CreateProcessW` with an optional job list; `inherit_all` passes every inheritable handle (the
/// leak helper only).
unsafe fn create(
    program: &std::path::Path,
    args: &[String],
    jobs: &[HANDLE],
    inherit_all: bool,
) -> windows::core::Result<PROCESS_INFORMATION> {
    let line = flashrail_supervisor::command_line(program, args);
    let mut wide: Vec<u16> = line.encode_utf16().chain(std::iter::once(0)).collect();
    let mut pi = PROCESS_INFORMATION::default();
    let mut si = STARTUPINFOEXW::default();
    let mut buf = Vec::new();
    let mut flags = PROCESS_CREATION_FLAGS(0);
    if !jobs.is_empty() {
        let mut size = 0usize;
        let _ = InitializeProcThreadAttributeList(None, 1, None, &mut size);
        buf = vec![0u8; size];
        let list = LPPROC_THREAD_ATTRIBUTE_LIST(buf.as_mut_ptr().cast());
        InitializeProcThreadAttributeList(Some(list), 1, None, &mut size)?;
        UpdateProcThreadAttribute(
            list,
            0,
            PROC_THREAD_ATTRIBUTE_JOB_LIST as usize,
            Some(jobs.as_ptr().cast()),
            std::mem::size_of_val(jobs),
            None,
            None,
        )?;
        si.lpAttributeList = list;
        flags = EXTENDED_STARTUPINFO_PRESENT;
    }
    si.StartupInfo.cb = if jobs.is_empty() {
        std::mem::size_of::<STARTUPINFOW>() as u32
    } else {
        std::mem::size_of::<STARTUPINFOEXW>() as u32
    };
    let r = CreateProcessW(
        &HSTRING::from(program.as_os_str()),
        Some(PWSTR(wide.as_mut_ptr())),
        None,
        None,
        inherit_all,
        flags,
        None,
        PCWSTR::null(),
        &si as *const STARTUPINFOEXW as *const STARTUPINFOW,
        &mut pi,
    );
    if !jobs.is_empty() {
        DeleteProcThreadAttributeList(si.lpAttributeList);
    }
    drop(buf);
    r.map(|_| pi)
}

fn handle_arg(args: &[String], i: usize) -> Option<HANDLE> {
    args.get(i)?
        .parse::<usize>()
        .ok()
        .map(|v| HANDLE(v as *mut c_void))
}

fn app(args: &[String]) -> ! {
    let ident = ident();
    let (Some(fwd), Some(ack), Some(job)) = (
        handle_arg(args, 2),
        handle_arg(args, 3),
        handle_arg(args, 4),
    ) else {
        eprintln!("flashrail-fake-app: --app needs three handles");
        self_exit(code::REFUSED)
    };
    let starts = ident.data_dir.join("fake-starts");
    let _ = std::fs::create_dir_all(&ident.data_dir);
    let n = std::fs::read_to_string(&starts)
        .map(|t| t.lines().count())
        .unwrap_or(0)
        + 1;
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&starts)
        .and_then(|mut f| writeln!(f, "{}", std::process::id()));
    GEN.store(n as isize, Ordering::SeqCst);
    HANG_AT_EXIT.store(env("FLASHRAIL_FAKE_HANG_AT_EXIT").is_some(), Ordering::SeqCst);
    log(&format!(
        "started args={:?} identity id={}",
        &args[1..],
        ident.id
    ));

    // Step 1: the inherited handles made non-inheritable, unless the leak mode keeps the
    // acknowledgement pipe's write end inheritable.
    let leak = env("FLASHRAIL_FAKE_LEAK_PIPE").is_some();
    unsafe {
        let _ = SetHandleInformation(fwd, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0));
        let _ = SetHandleInformation(job, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0));
        if !leak {
            let _ = SetHandleInformation(ack, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0));
        }
    }
    // The app mutex: owned on WAIT_OBJECT_0 or WAIT_ABANDONED, held otherwise.
    let m = unsafe { CreateMutexW(None, false, &HSTRING::from(ident.app_mutex_name())) };
    let owned = m.as_ref().is_ok_and(|m| {
        let w = unsafe { WaitForSingleObject(*m, 0) };
        w == WAIT_OBJECT_0 || w == WAIT_ABANDONED
    });
    if !owned {
        log("the app mutex is held: exit 1");
        exit(code::REFUSED);
    }

    let hwnd = make_window();
    HWND_MAIN.store(hwnd.0 as isize, Ordering::SeqCst);
    let (in_tx, in_rx) = channel::<In>();
    *FROM_READER.lock().unwrap() = Some(in_rx);
    *TO_MAIN.lock().unwrap() = Some(in_tx.clone());
    let (hello_tx, hello_rx) = channel::<Frame>();
    let fwd_file = unsafe { File::from_raw_handle(fwd.0) };
    std::thread::Builder::new()
        .name("flashrail-link-in".into())
        .spawn(move || reader(fwd_file, hello_tx, in_tx))
        .unwrap();
    let hello = match hello_rx.recv_timeout(HELLO_BOUND) {
        Ok(h) => h,
        Err(_) => {
            log("no Hello within 2 s: exit 1");
            exit(code::REFUSED)
        }
    };
    let Frame::Hello {
        build,
        identity: id,
        previous_exit,
        session_job,
        forwards_enabled,
    } = hello
    else {
        log("the first frame was not Hello: exit 1");
        exit(code::REFUSED)
    };
    if build != BUILD || id != ident.id {
        log(&format!(
            "Hello from another build or identity ({build}, {id}): exit 1"
        ));
        exit(code::REFUSED);
    }
    log(&format!("hello forwards_enabled={forwards_enabled} previous_exit={previous_exit:?} job={session_job}"));
    let created = unsafe {
        let (mut c, mut e, mut k, mut u) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        let _ = GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u);
        ((c.dwHighDateTime as u64) << 32) | c.dwLowDateTime as u64
    };
    let record = AppPid {
        pid: std::process::id(),
        created,
        job: session_job,
    };
    let pid_path = ident.app_pid_path();
    let tmp = pid_path.with_extension("tmp");
    if std::fs::write(&tmp, record.to_line())
        .and_then(|_| std::fs::rename(&tmp, &pid_path))
        .is_err()
    {
        log("app.pid could not be written: exit 1");
        exit(code::REFUSED);
    }

    let (out_tx, out_rx) = channel::<Out>();
    *TO_WRITER.lock().unwrap() = Some(out_tx);
    let ack_file = unsafe { File::from_raw_handle(ack.0) };
    std::thread::Builder::new()
        .name("flashrail-link-out".into())
        .spawn(move || writer(ack_file, out_rx))
        .unwrap();

    report_old_helpers();
    if early() {
        start_helpers(job, leak);
    }
    if early() && env("FLASHRAIL_FAKE_ACTION").is_some() {
        unsafe {
            SetTimer(
                Some(hwnd),
                1,
                env_ms("FLASHRAIL_FAKE_ACTION_AFTER_MS", 300).as_millis() as u32,
                None,
            );
        }
    }
    log("ready");
    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.message == WM_TIMER && msg.wParam.0 == 1 {
                // In main, not in a window procedure: a panic here unwinds out of `main` (101).
                let _ = windows::Win32::UI::WindowsAndMessaging::KillTimer(Some(hwnd), 1);
                action(&env("FLASHRAIL_FAKE_ACTION").unwrap_or_default());
                continue;
            }
            if msg.message == WM_APP_FRAME {
                drain();
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    exit(0)
}

fn make_window() -> HWND {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap();
        let class = HSTRING::from("flashrail-fake-app");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(class.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let title = HSTRING::from(format!("flashrail-fake-app {}", std::process::id()));
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(class.as_ptr()),
            PCWSTR(title.as_ptr()),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .unwrap();
        let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(hwnd, SW_HIDE);
        hwnd
    }
}

/// The end-session window: hidden and top-level, like GPUI's platform window.
unsafe extern "system" fn wndproc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_QUERYENDSESSION => {
            log(&format!("WM_QUERYENDSESSION lParam={:#x}", lp.0));
            LRESULT(1)
        }
        WM_ENDSESSION if wp.0 != 0 && env("FLASHRAIL_FAKE_DEAF").is_some() => {
            log("WM_ENDSESSION: ignored (deaf)");
            LRESULT(0)
        }
        WM_ENDSESSION if wp.0 != 0 => {
            log("WM_ENDSESSION: the quit body runs");
            quit(false, true)
        }
        WM_ENDSESSION => {
            log("WM_ENDSESSION wParam=0: cancelled");
            LRESULT(0)
        }
        _ => DefWindowProcW(h, m, wp, lp),
    }
}

/// `flashrail-link-in`: `Hello` to its own channel, then every frame to the main thread.
fn reader(mut file: File, hello: Sender<Frame>, to_main: Sender<In>) {
    let post = || unsafe {
        let _ = PostMessageW(
            Some(HWND(HWND_MAIN.load(Ordering::SeqCst) as *mut c_void)),
            WM_APP_FRAME,
            WPARAM(0),
            LPARAM(0),
        );
    };
    match read_frame(&mut file) {
        Ok(f) => {
            let _ = hello.send(f);
        }
        Err(e) => {
            log(&format!("reading Hello failed: {e:?}"));
            let _ = to_main.send(In::PipeEnded);
            post();
            return;
        }
    }
    if early() && env("FLASHRAIL_FAKE_STALL").is_some() {
        log("stalled: the forward pipe is not read again");
        loop {
            std::thread::sleep(Duration::from_secs(3600));
        }
    }
    let panic_on_forward = early() && env("FLASHRAIL_FAKE_PANIC").as_deref() == Some("reader");
    let r = catch_unwind(AssertUnwindSafe(|| loop {
        match read_frame(&mut file) {
            Ok(f) => {
                if panic_on_forward && matches!(f, Frame::Forward { .. }) {
                    panic!("injected panic in flashrail-link-in");
                }
                let _ = to_main.send(In::Frame(f));
                post();
            }
            Err(ReadError::End) => return,
            Err(e) => {
                log(&format!("the forward pipe broke its framing: {e:?}"));
                return;
            }
        }
    }));
    let _ = to_main.send(if r.is_ok() {
        In::PipeEnded
    } else {
        In::Panicked("flashrail-link-in")
    });
    post();
}

/// `flashrail-link-out`: writes each frame whole; answers a flush once everything before it is written.
fn writer(mut file: File, rx: Receiver<Out>) {
    let panic_on_ack = early() && env("FLASHRAIL_FAKE_PANIC").as_deref() == Some("writer");
    let r = catch_unwind(AssertUnwindSafe(|| {
        for out in rx.iter() {
            match out {
                Out::Frame(f) => {
                    if panic_on_ack && matches!(f, Frame::Ack { .. }) {
                        panic!("injected panic in flashrail-link-out");
                    }
                    if let Err(e) = file.write_all(&f.encode()) {
                        log(&format!("a write to the supervisor failed: {e}"));
                    }
                }
                Out::Flush(done) => {
                    let _ = done.send(());
                }
            }
        }
    }));
    if r.is_err() {
        // The same path as a caught UI panic, taken on the main thread.
        if let Some(tx) = TO_MAIN.lock().unwrap().as_ref() {
            let _ = tx.send(In::Panicked("flashrail-link-out"));
        }
        unsafe {
            let _ = PostMessageW(
                Some(HWND(HWND_MAIN.load(Ordering::SeqCst) as *mut c_void)),
                WM_APP_FRAME,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

fn send(f: Frame) {
    if let Some(tx) = TO_WRITER.lock().unwrap().as_ref() {
        let _ = tx.send(Out::Frame(f));
    }
}

/// Waits until `flashrail-link-out` wrote everything sent before (bounded 1 s).
fn flush() {
    let (tx, rx) = channel();
    if let Some(w) = TO_WRITER.lock().unwrap().as_ref() {
        let _ = w.send(Out::Flush(tx));
    }
    let _ = rx.recv_timeout(Duration::from_secs(1));
}

fn drain() {
    loop {
        let next = FROM_READER
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|rx| rx.try_recv().ok());
        let Some(item) = next else { return };
        match item {
            In::Frame(Frame::Forward {
                id,
                origin,
                payload,
            }) => forward(id, origin, payload),
            In::Frame(other) => log(&format!("an unexpected frame was ignored: {other:?}")),
            In::PipeEnded => {
                if env("FLASHRAIL_FAKE_IGNORE_PIPE").is_some() {
                    log("the forward pipe broke: ignored");
                    continue;
                }
                log("the forward pipe broke: quit");
                quit_body();
                exit(0);
            }
            In::Panicked(place) => {
                log(&format!(
                    "a panic in {place} was caught: the shutdown runs, then exit 76"
                ));
                flush();
                exit(code::RESTART_AFTER_PANIC);
            }
        }
    }
}

fn forward(id: u64, origin: flashrail_supervisor::frames::Origin, payload: String) {
    if QUITTING.load(Ordering::SeqCst) {
        log(&format!(
            "forward id={id} arrived while quitting: not handled"
        ));
        return;
    }
    if early() && env("FLASHRAIL_FAKE_HOLD_FORWARDS").is_some() {
        log(&format!("held id={id} origin={origin:?} payload={payload}"));
        return;
    }
    let last = payload.rsplit('|').next().unwrap_or("").to_string();
    if last == "crash-on-handle" {
        log(&format!("forward id={id} crashes on handling"));
        av();
    }
    if last == "quit-before-ack" {
        log(&format!("forward id={id} quits before its acknowledgement"));
        quit(false, false);
    }
    std::thread::sleep(env_ms("FLASHRAIL_FAKE_HANDLE_MS", 0));
    log(&format!(
        "handled id={id} origin={origin:?} payload={payload}"
    ));
    send(Frame::Ack { id });
    match last.as_str() {
        "exit0" | "--quit" => {
            quit(false, false);
        }
        "restart" => {
            quit(true, false);
        }
        "crash-after-ack" => {
            flush();
            av();
        }
        _ => {}
    }
}

fn quit_body() {
    let ms = env_ms("FLASHRAIL_FAKE_QUIT_BODY_MS", 0);
    let until = Instant::now() + ms;
    while Instant::now() < until {
        append("quit-body.log", "body", "write");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The quit: one `Quitting`, the body, the writer emptied, then 0 or 75, the app's shutdown order.
fn quit(restart: bool, session_ending: bool) -> LRESULT {
    QUITTING.store(true, Ordering::SeqCst);
    send(Frame::Quitting {
        restart,
        session_ending,
    });
    quit_body();
    log(&format!(
        "quit body ran restart={restart} session_ending={session_ending}"
    ));
    flush();
    exit(if restart { code::RESTART } else { code::QUIT })
}

fn av() -> ! {
    unsafe { std::ptr::write_volatile(std::ptr::null_mut::<u32>(), 1) };
    exit(1)
}

#[inline(never)]
#[allow(unconditional_recursion)]
fn overflow(n: u64) -> u64 {
    let a = [n as u8; 4096];
    std::hint::black_box(&a);
    overflow(n + 1) + a[3] as u64
}

fn action(what: &str) {
    log(&format!("action {what}"));
    match what {
        "quit" => {
            quit(false, false);
        }
        "quit-session-ending" => {
            quit(false, true);
        }
        "restart" => {
            quit(true, false);
        }
        "panic-main" => panic!("injected panic in the fake app's main"),
        "av" => av(),
        "so" => {
            std::hint::black_box(overflow(1));
        }
        "oom" => std::alloc::handle_alloc_error(
            std::alloc::Layout::from_size_align(1usize << 46, 8).unwrap(),
        ),
        "quit-crash" => {
            QUITTING.store(true, Ordering::SeqCst);
            send(Frame::Quitting {
                restart: false,
                session_ending: false,
            });
            flush();
            av();
        }
        "restart-crash" => {
            QUITTING.store(true, Ordering::SeqCst);
            send(Frame::Quitting {
                restart: true,
                session_ending: false,
            });
            flush();
            av();
        }
        "panic76" => {
            log("a caught UI panic: the shutdown runs, then exit 76");
            flush();
            exit(code::RESTART_AFTER_PANIC);
        }
        "hang" => loop {
            std::thread::sleep(Duration::from_secs(3600));
        },
        other => {
            if let Some(n) = other.strip_prefix("exit:").and_then(|n| n.parse().ok()) {
                exit(n);
            }
        }
    }
}

fn report_old_helpers() {
    let path = ident().data_dir.join("fake-helpers");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return;
    };
    for line in text.lines() {
        let Ok(pid) = line.trim().parse::<u32>() else {
            continue;
        };
        log(&format!("old helper pid={pid} alive={}", alive(pid)));
    }
}

fn alive(pid: u32) -> bool {
    use windows::Win32::Foundation::WAIT_TIMEOUT;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE};
    unsafe {
        match OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            Ok(h) => {
                let r = WaitForSingleObject(h, 0);
                let _ = windows::Win32::Foundation::CloseHandle(h);
                r == WAIT_TIMEOUT
            }
            Err(_) => false,
        }
    }
}

/// `n` helpers in the session job, one after another, each exiting at once: the job's process
/// count goes up and down `n` times while the app lives.
fn brief_helpers(me: &std::path::Path, session: HANDLE, n: u32) {
    let mut ended = 0;
    for _ in 0..n {
        if let Ok(pi) =
            unsafe { create(me, &["--helper".into(), "brief".into()], &[session], false) }
        {
            unsafe {
                let _ = WaitForSingleObject(pi.hProcess, 10_000);
                let _ = windows::Win32::Foundation::CloseHandle(pi.hThread);
                let _ = windows::Win32::Foundation::CloseHandle(pi.hProcess);
            }
            ended += 1;
        }
    }
    log(&format!("brief helpers ended={ended}"));
}

fn tree_job() -> Option<HANDLE> {
    unsafe {
        let j = CreateJobObjectW(None, PCWSTR::null()).ok()?;
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(
            j,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
        .ok()?;
        Some(j)
    }
}

/// The helpers the release-order and helper-job cases need, started inside their jobs the way
/// `spawn_helper` will: the session job first, then the tree job (the other order fails with error 5).
fn start_helpers(session: HANDLE, leak: bool) {
    let mut started = Vec::new();
    let me = exe();
    let list = env("FLASHRAIL_FAKE_HELPERS").unwrap_or_default();
    for kind in list.split(',').filter(|k| !k.is_empty()) {
        if let Some(n) = kind
            .strip_prefix("brief:")
            .and_then(|n| n.parse::<u32>().ok())
        {
            brief_helpers(&me, session, n);
            continue;
        }
        let result = unsafe {
            match kind {
                "tree" => tree_job()
                    .ok_or_else(windows::core::Error::from_thread)
                    .and_then(|t| {
                        create(
                            &me,
                            &["--helper".into(), "tree-child".into()],
                            &[session, t],
                            false,
                        )
                    }),
                "session" => create(
                    &me,
                    &["--helper".into(), "session-child".into()],
                    &[session],
                    false,
                ),
                "writer" => tree_job()
                    .ok_or_else(windows::core::Error::from_thread)
                    .and_then(|t| {
                        create(
                            &me,
                            &["--helper".into(), "writer".into()],
                            &[session, t],
                            false,
                        )
                    }),
                "person" => {
                    let r = ShellExecuteW(
                        None,
                        &HSTRING::from("open"),
                        &HSTRING::from(me.as_os_str()),
                        &HSTRING::from("--helper person"),
                        PCWSTR::null(),
                        SW_HIDE,
                    );
                    log(&format!(
                        "helper kind=person ShellExecuteW={}",
                        r.0 as isize
                    ));
                    continue;
                }
                other => {
                    log(&format!("unknown helper kind {other}"));
                    continue;
                }
            }
        };
        match result {
            Ok(pi) => {
                log(&format!("helper kind={kind} pid={}", pi.dwProcessId));
                started.push(pi.dwProcessId);
            }
            Err(e) => log(&format!(
                "helper kind={kind} spawn failed: {:#x}",
                e.code().0
            )),
        }
    }
    if leak {
        match unsafe { create(&me, &["--helper".into(), "leak".into()], &[session], true) } {
            Ok(pi) => {
                log(&format!(
                    "helper kind=leak pid={} holds the acknowledgement pipe",
                    pi.dwProcessId
                ));
                started.push(pi.dwProcessId);
            }
            Err(e) => log(&format!("helper kind=leak spawn failed: {e}")),
        }
    }
    if !started.is_empty() {
        let path = ident().data_dir.join("fake-helpers");
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            for pid in started {
                let _ = writeln!(f, "{pid}");
            }
        }
    }
}
