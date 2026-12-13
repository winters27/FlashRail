//! Flashrail started the ways a person starts it, with the real supervisor and the real app copied
//! into a folder of their own under the target folder, each run under its own test instance.
//!
//! A terminal starts it from pwsh with `&` under a pseudoconsole. The copy's folder holds a
//! `DirectML.dll` that is a link to a file that does not exist, which is what a development build's
//! folder looks like to a process that cannot see the download cache the build linked it to (ort's
//! `copy-dylibs` links its DirectML into the build's folder, and a build started inside a packaged
//! app's view of `%LOCALAPPDATA%` puts that cache where no other process can see it).

use std::ffi::c_void;
use std::io::Read;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Console::{ClosePseudoConsole, CreatePseudoConsole, COORD, HPCON};
use windows::Win32::System::Threading::{
    CreateProcessW, DeleteProcThreadAttributeList, GetExitCodeProcess,
    InitializeProcThreadAttributeList, TerminateProcess, UpdateProcThreadAttribute,
    WaitForSingleObject, CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT,
    LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
    STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW,
};

/// Generous, as the lifecycle cases' caps are: a fresh copy of a 100 MB program is scanned
/// before it first runs.
const CAP: Duration = Duration::from_secs(90);

/// `& flashrail.exe` from pwsh in a pseudoconsole: the supervisor starts, the app it starts
/// acknowledges the first launch, and `--quit` ends both with 0.
pub fn from_pwsh_in_a_pseudoconsole_the_app_starts() {
    let copy = Copy::new("pty");
    copy.link_to_nothing("DirectML.dll");
    let line = format!(
        "pwsh -NoProfile -NonInteractive -Command \"& '{}'\"",
        copy.supervisor().display()
    );
    let pty = Pty::start(&line, &copy.env());
    let pwsh = pty.wait(CAP);
    assert_eq!(
        pwsh,
        Some(0),
        "pwsh did not return 0 from `&` (a GUI program is not waited for): {}",
        pty.text()
    );
    let line = copy.wait_log(&["gen=1: ack id=1", "app exited"], CAP);
    assert!(
        line.contains("ack id=1"),
        "the app did not acknowledge the first launch: {line}\n{}",
        copy.log()
    );
    copy.quit();
    pty.close();
}

/// The real pair's start, in the app's log: the launcher is ready before the brain starts, the
/// start's reads end after it, and the first launch, which the supervisor writes as soon as the
/// app says hello, reaches the brain only once its start duties have run.
pub fn the_first_launch_reaches_the_brain_after_its_start() {
    let copy = Copy::new("start");
    let front = crate::front::Front::take();
    let mut spec = flashrail_core::helper::Spec::person(copy.supervisor().as_os_str());
    spec.env("FLASHRAIL_TEST_INSTANCE", copy.instance());
    let supervisor = flashrail_core::helper::spawn_person(&spec).expect("the supervisor starts");
    front.grant(supervisor.id());
    let line = copy.wait_log(&["gen=1: ack id=1", "app exited"], CAP);
    assert!(
        line.contains("ack id=1"),
        "the app did not acknowledge the first launch: {line}\n{}",
        copy.log()
    );
    let app_log =
        || std::fs::read_to_string(copy.dir.join("data").join("flashrail.log")).unwrap_or_default();
    let at = |needle: &str| {
        let started = Instant::now();
        loop {
            let text = app_log();
            if let Some(at) = text.lines().position(|line| line.contains(needle)) {
                return at;
            }
            assert!(
                started.elapsed() < CAP,
                "no line in flashrail.log holds {needle:?}:\n{text}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let ready = at("ready in ");
    let duties = at("the start duties ran");
    let launch = at("launch 1 reaches the brain");
    let reads = at("the start's reads are done");
    assert!(
        ready < duties && duties < launch,
        "ready at line {ready}, the start duties at {duties}, the first launch at {launch}:\n{}",
        app_log()
    );
    assert!(
        ready < reads,
        "the start's reads ended at line {reads}, before the launcher was ready at {ready}"
    );
    copy.quit();
    drop(front);
}

/// A supervisor whose app cannot start takes its stop path: its notice is on the screen, on top
/// of every window and naming the log, it stays there with the supervisor waiting on it, and the
/// supervisor ends with 1 once it is dismissed.
pub fn the_stop_notice_stays_until_it_is_dismissed() {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongW, PostMessageW, GWL_EXSTYLE, IDCANCEL, WM_COMMAND, WS_EX_TOPMOST,
    };
    let copy = Copy::new("note");
    std::fs::remove_file(copy.dir.join("flashrail-app.exe")).expect("the app is taken away");
    // The person who starts Flashrail is in front; so is this case, and it hands that on to the
    // supervisor alone.
    let front = crate::front::Front::take();
    let mut spec = flashrail_core::helper::Spec::person(copy.supervisor().as_os_str());
    spec.env("FLASHRAIL_TEST_INSTANCE", copy.instance());
    let mut supervisor = flashrail_core::helper::spawn_person(&spec).expect("the supervisor starts");
    front.grant(supervisor.id());
    copy.wait_log(&["stop-notice: shown:"], CAP);
    let started = Instant::now();
    loop {
        if notice_of(supervisor.id()).is_some() {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the stop notice is not on the screen:\n{}",
            copy.log()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    // Read once the box has stood a while: the box is visible before it has finished setting up.
    std::thread::sleep(Duration::from_secs(2));
    let notice = notice_of(supervisor.id()).expect("the notice went away by itself");
    // SAFETY: a read of a window's style.
    let style = unsafe { GetWindowLongW(notice.0, GWL_EXSTYLE) } as u32;
    assert!(
        style & WS_EX_TOPMOST.0 != 0,
        "the notice is not above other windows (extended style {style:#x})"
    );
    assert!(
        notice.1.contains("supervisor.log"),
        "the notice does not name the log: {:?}",
        notice.1
    );
    assert!(
        supervisor.try_wait().expect("waitable").is_none(),
        "the supervisor ended with its notice up"
    );
    // A one-button message box gives its OK button IDCANCEL's id.
    // SAFETY: posts to a window of the supervisor this case started.
    unsafe {
        PostMessageW(
            Some(notice.0),
            WM_COMMAND,
            WPARAM(IDCANCEL.0 as usize),
            LPARAM(0),
        )
    }
    .expect("OK is pressed");
    copy.wait_log(&["stop-notice: dismissed"], CAP);
    let status = supervisor.wait().expect("the supervisor ends");
    assert_eq!(status.code(), Some(1), "the stop ended with {status}");
}

/// A second and a third `flashrail.exe` while the pair runs at rest (no window of the app shown),
/// each as a launch from the Start menu makes it: the second brings the launcher up in front of the window that held the keyboard, and
/// the third, with the launcher in front, puts it away, as the summon key does.
pub fn a_second_launch_brings_the_launcher_up_in_front_and_a_third_puts_it_away() {
    let copy = Copy::new("again");
    let front = crate::front::Front::take();
    let _supervisor = copy.start(&front);
    copy.wait_log(&["gen=1: ack id=1"], CAP);
    let (app, _) = copy.app(1);
    to_rest(&copy, &front, app);
    copy.launch_again();
    copy.wait_log(&["gen=1: ack id=2"], CAP);
    copy.wait_app_log("launch 2 reaches the brain");
    assert!(
        within(CAP, || in_front_of(app)),
        "the second launch did not bring the launcher up in front of the case's window; in front: {:?}\n{}\n--- peer.log\n{}",
        crate::front::holder(),
        copy.log(),
        copy.peer_log()
    );
    copy.launch_again();
    copy.wait_log(&["gen=1: ack id=3"], CAP);
    assert!(
        within(CAP, || visible_windows_of(app).is_empty()),
        "the third launch left the launcher up: {} visible windows of the app",
        visible_windows_of(app).len()
    );
    copy.quit();
    drop(front);
}

/// The supervisor ended alone, as Task Manager's End task on `flashrail.exe` does: the app hears
/// its pipe end and quits by its own quit, with 0 within 30 s, and nothing of the session job it
/// ran in outlives it. The time from the end to the app's exit is printed.
pub fn ending_the_supervisor_alone_ends_the_app_and_its_job() {
    use windows::core::HSTRING;
    use windows::Win32::System::JobObjects::OpenJobObjectW;
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    };
    let copy = Copy::new("alone");
    let front = crate::front::Front::take();
    let mut supervisor = copy.start(&front);
    copy.wait_log(&["gen=1: ack id=1"], CAP);
    let (app, job) = copy.app(1);
    // SAFETY: a handle to the app this case started, closed below.
    let process = unsafe {
        OpenProcess(
            PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
            false,
            app,
        )
    }
    .expect("the app can be waited on");
    // The job is there by its name while the app runs, so its absence below means it is gone.
    let name = HSTRING::from(job.as_str());
    // SAFETY: a handle opened only to see the job is there, closed at once so it holds nothing.
    match unsafe { OpenJobObjectW(0x0004, false, &name) } {
        Ok(handle) => {
            // SAFETY: the handle just opened.
            let _ = unsafe { CloseHandle(handle) };
        }
        Err(e) => panic!("the session job {job} cannot be opened by its name while the app runs: {e}"),
    }
    let killed = Instant::now();
    supervisor.kill().expect("the supervisor is ended");
    let _ = supervisor.wait();
    let bound = flashrail_supervisor::QUIT_BOUND + Duration::from_secs(25);
    // SAFETY: `process` is open until it is closed here.
    let (ended, code) = unsafe {
        let ended = WaitForSingleObject(process, bound.as_millis() as u32) == WAIT_OBJECT_0;
        let mut code = 0u32;
        let _ = GetExitCodeProcess(process, &mut code);
        let _ = CloseHandle(process);
        (ended, code)
    };
    let took = killed.elapsed();
    assert!(
        ended,
        "the app still ran {} s after its supervisor was ended:\n{}",
        bound.as_secs(),
        copy.app_log()
    );
    println!(
        "launch: the app ended {} ms after its supervisor was ended",
        took.as_millis()
    );
    assert_eq!(
        code,
        0,
        "the app ended with {code:#x}, not its quit's 0:\n{}",
        copy.app_log()
    );
    assert!(
        copy.app_log()
            .contains("the supervisor's pipe ended, so Flashrail quits"),
        "the app did not say why it quit:\n{}",
        copy.app_log()
    );
    // A job object lasts while a handle to it is open or a process runs in it.
    let gone = within(CAP, || {
        // SAFETY: a handle opened only to see whether the job is there, closed at once.
        match unsafe { OpenJobObjectW(0x0004, false, &name) } {
            Ok(handle) => {
                // SAFETY: the handle just opened.
                let _ = unsafe { CloseHandle(handle) };
                false
            }
            Err(_) => true,
        }
    });
    assert!(
        gone,
        "the session job {job} outlived the app: a process still runs in it"
    );
    drop(front);
}

/// The Restart Manager closing the pair unforced while it is at rest (no window of the app shown),
/// as Windows Update and an installer do: the app
/// says its quit is the session's end before it ends with 0, nothing is started again, and the
/// supervisor, which asked Windows to be told before its app (0x290) and waits for it, ends with 0.
pub fn a_restart_manager_shutdown_ends_the_pair_and_starts_nothing() {
    use windows::Win32::System::RestartManager::{
        RmEndSession, RmRegisterResources, RmShutdown, RmStartSession, CCH_RM_SESSION_KEY,
        RM_UNIQUE_PROCESS,
    };
    let copy = Copy::new("rm");
    let front = crate::front::Front::take();
    let mut supervisor = copy.start(&front);
    copy.wait_log(&["gen=1: ack id=1"], CAP);
    copy.wait_log(&["shutdown level=0x290"], CAP);
    let (app, _) = copy.app(1);
    to_rest(&copy, &front, app);
    // Held until the Restart Manager has answered, so the app's id cannot pass to another program
    // between its check here and the shutdown.
    let app_process = opened_from(app, &copy.dir);
    let pair = [
        RM_UNIQUE_PROCESS {
            dwProcessId: supervisor.id(),
            ProcessStartTime: started_at(HANDLE(supervisor.as_raw_handle())),
        },
        RM_UNIQUE_PROCESS {
            dwProcessId: app,
            ProcessStartTime: started_at(app_process),
        },
    ];
    // On a thread of its own: a Restart Manager waiting on a window that never answers would
    // otherwise hold the case past every cap.
    let (answer, answered) = mpsc::channel();
    std::thread::spawn(move || {
        // SAFETY: the session handle and its key outlive every call on them; both processes are
        // this case's own.
        let result = unsafe {
            let mut session = 0u32;
            let mut key = vec![0u16; CCH_RM_SESSION_KEY as usize + 1];
            let started = RmStartSession(&mut session, Some(0), PWSTR(key.as_mut_ptr())).0;
            if started != 0 {
                (started, u32::MAX, u32::MAX)
            } else {
                let registered = RmRegisterResources(session, None, Some(&pair), None).0;
                let shut = if registered == 0 {
                    RmShutdown(session, 0, None).0
                } else {
                    u32::MAX
                };
                let _ = RmEndSession(session);
                (started, registered, shut)
            }
        };
        let _ = answer.send(result);
    });
    let (started, registered, shut) = answered
        .recv_timeout(Duration::from_secs(60))
        .unwrap_or_else(|_| {
            panic!(
                "the Restart Manager had not answered after 60 s:\n{}",
                copy.log()
            )
        });
    // SAFETY: the handle `opened_from` returned, closed once.
    let _ = unsafe { CloseHandle(app_process) };
    assert_eq!(started, 0, "no Restart Manager session (error {started})");
    assert_eq!(
        registered, 0,
        "the pair could not be registered (error {registered})"
    );
    assert_eq!(
        shut,
        0,
        "the Restart Manager could not close the pair unforced (error {shut}):\n{}",
        copy.log()
    );
    let status = ended_within(&mut supervisor, CAP)
        .unwrap_or_else(|| panic!("the supervisor still ran:\n{}", copy.log()));
    assert_eq!(
        status.code(),
        Some(0),
        "the supervisor ended with {status}:\n{}",
        copy.log()
    );
    let log = copy.log();
    let at = |needle: &str| log.lines().position(|line| line.contains(needle));
    let quitting = at("gen=1: Quitting restart=false session_ending=true");
    let exited = at("gen=1: app exited code=0x0");
    assert!(
        matches!((quitting, exited), (Some(q), Some(e)) if q < e),
        "the app did not say the session is ending before it ended with 0:\n{log}"
    );
    assert!(
        at("the session is ending").is_some(),
        "the supervisor did not end for the session:\n{log}"
    );
    assert!(
        at("gen=2: spawned").is_none(),
        "an app was started again:\n{log}"
    );
    drop(front);
}

/// Puts a fresh pair at rest: a fresh test instance's first start welcomes in a window of its own
/// in front, the start's reads end on another thread in either order with it, and the case's
/// window then takes the keyboard back and the welcome is closed, until no window of the app
/// shows.
fn to_rest(copy: &Copy, front: &crate::front::Front, app: u32) {
    assert!(
        within(CAP, || in_front_of(app)),
        "the first run did not welcome"
    );
    copy.wait_app_log("the start's reads are done");
    if let Err(why) = front.retake(crate::front::BOUND) {
        panic!("the case's window did not come back in front: {why}");
    }
    for shown in visible_windows_of(app) {
        close(shown);
    }
    assert!(
        within(CAP, || visible_windows_of(app).is_empty()),
        "the app still shows a window, so it is not at rest"
    );
}

/// Whether `ready` holds within `cap`, asked every 50 ms with this thread's windows answered.
fn within(cap: Duration, mut ready: impl FnMut() -> bool) -> bool {
    let started = Instant::now();
    loop {
        if ready() {
            return true;
        }
        if started.elapsed() >= cap {
            return false;
        }
        crate::front::pump();
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// `child`'s exit within `cap`, this thread's windows answered meanwhile.
fn ended_within(
    child: &mut std::process::Child,
    cap: Duration,
) -> Option<std::process::ExitStatus> {
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait().expect("the process can be waited on") {
            return Some(status);
        }
        if started.elapsed() >= cap {
            return None;
        }
        crate::front::pump();
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Whether the window in front is a visible one of process `pid`.
fn in_front_of(pid: u32) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowThreadProcessId, IsWindowVisible,
    };
    // SAFETY: reads of the window in front.
    unsafe {
        let front = GetForegroundWindow();
        if front.is_invalid() {
            return false;
        }
        let mut owner = 0u32;
        GetWindowThreadProcessId(front, Some(&mut owner));
        owner == pid && IsWindowVisible(front).as_bool()
    }
}

/// Asks the window to close, as its own close button does.
fn close(window: isize) {
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};
    // SAFETY: posts a message to a top-level window; one already gone is refused.
    let _ = unsafe {
        PostMessageW(
            Some(HWND(window as *mut c_void)),
            WM_CLOSE,
            WPARAM(0),
            LPARAM(0),
        )
    };
}

/// The top-level windows of process `pid` that are visible and that Windows draws (not cloaked).
fn visible_windows_of(pid: u32) -> Vec<isize> {
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowThreadProcessId, IsWindowVisible,
    };
    struct Find {
        pid: u32,
        found: Vec<isize>,
    }
    unsafe extern "system" fn each(h: HWND, lp: LPARAM) -> windows::core::BOOL {
        // SAFETY: `lp` is the `Find` the caller handed in; the reads are of a live window.
        unsafe {
            let f = &mut *(lp.0 as *mut Find);
            let mut owner = 0u32;
            GetWindowThreadProcessId(h, Some(&mut owner));
            let mut cloaked = 0u32;
            let _ = DwmGetWindowAttribute(
                h,
                DWMWA_CLOAKED,
                &mut cloaked as *mut u32 as *mut c_void,
                std::mem::size_of::<u32>() as u32,
            );
            if owner == f.pid && IsWindowVisible(h).as_bool() && cloaked == 0 {
                f.found.push(h.0 as isize);
            }
        }
        true.into()
    }
    let mut f = Find {
        pid,
        found: Vec::new(),
    };
    // SAFETY: `f` outlives the enumeration.
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut f as *mut Find as isize));
    }
    f.found
}

/// When the process behind `h` was created, which the Restart Manager names a process by.
fn started_at(h: HANDLE) -> windows::Win32::Foundation::FILETIME {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::GetProcessTimes;
    let (mut created, mut exited, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    // SAFETY: `h` is a process handle the caller holds open; the times are written into locals.
    unsafe { GetProcessTimes(h, &mut created, &mut exited, &mut kernel, &mut user) }
        .expect("the process's times");
    created
}

/// A handle to process `pid`, once its program is seen to be inside `dir`, as `end_if_from`
/// checks before it ends one. While the handle is open the id cannot pass to another program; the
/// caller closes it.
fn opened_from(pid: u32, dir: &Path) -> HANDLE {
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    // SAFETY: the buffer outlives the call; the handle is closed here on a mismatch and is
    // otherwise the caller's to close.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)
            .unwrap_or_else(|e| panic!("process {pid} cannot be opened: {e}"));
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let named =
            QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
        let image = PathBuf::from(String::from_utf16_lossy(&buf[..len as usize]));
        if named.is_err() || !image.starts_with(dir) {
            let _ = CloseHandle(h);
            panic!(
                "pid {pid} is not the test app: its program is {} ({named:?}), not in {}",
                image.display(),
                dir.display()
            );
        }
        h
    }
}

/// The visible message box (class `#32770`) titled "Flashrail" of process `pid`, and every text in it.
fn notice_of(pid: u32) -> Option<(windows::Win32::Foundation::HWND, String)> {
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumChildWindows, EnumWindows, GetClassNameW, GetWindowTextW, GetWindowThreadProcessId,
        IsWindowVisible,
    };
    struct Find {
        pid: u32,
        found: Option<HWND>,
        text: String,
    }
    fn text_of(h: HWND) -> String {
        let mut buf = [0u16; 512];
        // SAFETY: a read into a buffer this frame owns.
        let n = unsafe { GetWindowTextW(h, &mut buf) } as usize;
        String::from_utf16_lossy(&buf[..n])
    }
    unsafe extern "system" fn child(h: HWND, lp: LPARAM) -> windows::core::BOOL {
        // SAFETY: `lp` is the `Find` the caller handed in.
        let f = unsafe { &mut *(lp.0 as *mut Find) };
        f.text.push_str(&text_of(h));
        f.text.push('\n');
        true.into()
    }
    unsafe extern "system" fn each(h: HWND, lp: LPARAM) -> windows::core::BOOL {
        // SAFETY: `lp` is the `Find` the caller handed in; the reads are of a live window.
        unsafe {
            let f = &mut *(lp.0 as *mut Find);
            let mut p = 0u32;
            GetWindowThreadProcessId(h, Some(&mut p));
            let mut class = [0u16; 64];
            let n = GetClassNameW(h, &mut class) as usize;
            if p == f.pid
                && String::from_utf16_lossy(&class[..n]) == "#32770"
                && text_of(h) == "Flashrail"
                && IsWindowVisible(h).as_bool()
            {
                f.found = Some(h);
                let _ = EnumChildWindows(Some(h), Some(child), lp);
                return false.into();
            }
            true.into()
        }
    }
    let mut f = Find {
        pid,
        found: None,
        text: String::new(),
    };
    // SAFETY: `f` outlives the enumeration.
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut f as *mut Find as isize));
    }
    f.found.map(|h| (h, f.text))
}

/// A folder under the target folder holding `flashrail.exe` and `flashrail-app.exe`, with the
/// test instance's data inside it. Dropping it ends whatever still runs from it and deletes it.
pub struct Copy {
    dir: PathBuf,
    name: String,
}

impl Copy {
    pub fn new(tag: &str) -> Copy {
        let name = format!("rw{tag}{}", std::process::id());
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("real-window-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("data")).expect("the copy's folder can be made");
        let app = PathBuf::from(env!("CARGO_BIN_EXE_flashrail-app"));
        let supervisor = app.with_file_name("flashrail.exe");
        assert!(
            supervisor.is_file(),
            "{} is missing: build the supervisor first (npm run verify:native-real does)",
            supervisor.display()
        );
        std::fs::copy(&supervisor, dir.join("flashrail.exe")).expect("the supervisor is copied");
        std::fs::copy(&app, dir.join("flashrail-app.exe")).expect("the app is copied");
        Copy { dir, name }
    }

    pub fn supervisor(&self) -> PathBuf {
        self.dir.join("flashrail.exe")
    }

    /// `name` in the copy's folder, a link to a file that does not exist. Making a link needs
    /// Windows' developer mode, which a build with ort's links already had.
    pub fn link_to_nothing(&self, name: &str) {
        let target = self.dir.join("not-here").join(name);
        std::os::windows::fs::symlink_file(&target, self.dir.join(name))
            .expect("a file link can be made (developer mode, as ort's own links need)");
        assert!(
            std::fs::File::open(self.dir.join(name)).is_err(),
            "the link leads nowhere"
        );
    }

    /// The test instance, `name;folder`, so its data stays inside the copy.
    pub fn instance(&self) -> String {
        format!("{};{}", self.name, self.dir.join("data").display())
    }

    pub fn env(&self) -> Vec<(String, String)> {
        vec![("FLASHRAIL_TEST_INSTANCE".to_string(), self.instance())]
    }

    pub fn log(&self) -> String {
        std::fs::read_to_string(self.dir.join("data").join("supervisor.log")).unwrap_or_default()
    }

    /// The first supervisor log line holding any of `needles`, waited for up to `cap`.
    pub fn wait_log(&self, needles: &[&str], cap: Duration) -> String {
        let started = Instant::now();
        loop {
            if let Some(line) = self
                .log()
                .lines()
                .find(|l| needles.iter().any(|n| l.contains(n)))
            {
                return line.to_string();
            }
            assert!(
                started.elapsed() < cap,
                "no supervisor line with {needles:?} after {} s:\n{}",
                cap.as_secs(),
                self.log()
            );
            crate::front::pump();
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// `flashrail.exe --quit`, then the supervisor's own last line.
    pub fn quit(&self) {
        let mut spec = flashrail_core::helper::Spec::person(self.supervisor().as_os_str());
        spec.arg("--quit")
            .env("FLASHRAIL_TEST_INSTANCE", self.instance());
        let status = flashrail_core::helper::spawn_person(&spec)
            .expect("--quit starts")
            .wait()
            .expect("--quit runs");
        assert!(status.success(), "--quit exited with {status}");
        let line = self.wait_log(&["supervisor exits"], CAP);
        assert!(
            line.contains("supervisor exits 0"),
            "the quit ended with {line}"
        );
    }

    /// The supervisor started as a person starts it, under this copy's test instance, with the
    /// right to take the foreground handed on by the case that holds it.
    pub fn start(&self, front: &crate::front::Front) -> std::process::Child {
        let mut spec = flashrail_core::helper::Spec::person(self.supervisor().as_os_str());
        spec.env("FLASHRAIL_TEST_INSTANCE", self.instance());
        let child = flashrail_core::helper::spawn_person(&spec).expect("the supervisor starts");
        front.grant(child.id());
        child
    }

    /// `flashrail.exe` again with no arguments while the pair runs, as a second launch from the
    /// Start menu makes it: it forwards its launch to the running supervisor and ends with 0.
    pub fn launch_again(&self) {
        let mut spec = flashrail_core::helper::Spec::person(self.supervisor().as_os_str());
        spec.env("FLASHRAIL_TEST_INSTANCE", self.instance());
        let mut launch = flashrail_core::helper::spawn_person(&spec).expect("the launch starts");
        let Some(status) = ended_within(&mut launch, CAP) else {
            // Ended here, so a hung launch does not outlive the case.
            let _ = launch.kill();
            let _ = launch.wait();
            panic!(
                "the launch did not end within {} s:\n{}",
                CAP.as_secs(),
                self.log()
            )
        };
        assert!(
            status.success(),
            "the launch ended with {status}:\n{}",
            self.log()
        );
    }

    /// The app the supervisor spawned as generation `gen`: its pid and its session job's name.
    pub fn app(&self, gen: u32) -> (u32, String) {
        let needle = format!("gen={gen}: spawned app pid=");
        let line = self.wait_log(&[needle.as_str()], CAP);
        let pid = line
            .split("app pid=")
            .nth(1)
            .and_then(|rest| rest.split(' ').next())
            .and_then(|digits| digits.parse().ok())
            .unwrap_or_else(|| panic!("no pid in {line:?}"));
        let job = line
            .split(" job=")
            .nth(1)
            .map(|name| name.trim().to_string())
            .unwrap_or_else(|| panic!("no job in {line:?}"));
        (pid, job)
    }

    /// The app's own log, in the copy's data folder.
    pub fn app_log(&self) -> String {
        std::fs::read_to_string(self.dir.join("data").join("flashrail.log")).unwrap_or_default()
    }

    /// What the copy's launches wrote as peers.
    pub fn peer_log(&self) -> String {
        std::fs::read_to_string(self.dir.join("data").join("peer.log")).unwrap_or_default()
    }

    /// Waits up to [`CAP`] for a line of the app's log holding `needle`.
    pub fn wait_app_log(&self, needle: &str) {
        let started = Instant::now();
        while !self.app_log().lines().any(|line| line.contains(needle)) {
            assert!(
                started.elapsed() < CAP,
                "no line in flashrail.log holds {needle:?}:\n{}",
                self.app_log()
            );
            crate::front::pump();
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Every process id the supervisor log names: its own and each app it spawned.
    fn pids(&self) -> Vec<u32> {
        let mut found = Vec::new();
        for line in self.log().lines() {
            for key in ["pid=", "app pid="] {
                if let Some(at) = line.find(key) {
                    let digits: String = line[at + key.len()..]
                        .chars()
                        .take_while(char::is_ascii_digit)
                        .collect();
                    if let Ok(pid) = digits.parse() {
                        found.push(pid);
                    }
                }
            }
        }
        found.sort_unstable();
        found.dedup();
        found
    }
}

impl Drop for Copy {
    fn drop(&mut self) {
        for pid in self.pids() {
            end_if_from(pid, &self.dir);
        }
        for _ in 0..50 {
            if std::fs::remove_dir_all(&self.dir).is_ok() || !self.dir.exists() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// Ends process `pid` when its program is inside `dir`, so a reused id is never touched.
fn end_if_from(pid: u32, dir: &Path) {
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
    };
    // SAFETY: the handle is closed here; the buffer outlives the call.
    unsafe {
        let Ok(h) = OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE,
            false,
            pid,
        ) else {
            return;
        };
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let named =
            QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
        if named.is_ok() {
            let image = PathBuf::from(String::from_utf16_lossy(&buf[..len as usize]));
            if image.starts_with(dir) {
                let _ = TerminateProcess(h, 1);
            }
        }
        let _ = CloseHandle(h);
    }
}

/// A process started under a pseudoconsole of its own, its output read until the console closes.
pub struct Pty {
    hpc: HPCON,
    process: HANDLE,
    input: Option<std::io::PipeWriter>,
    output: mpsc::Receiver<Vec<u8>>,
    text: std::sync::Mutex<String>,
}

impl Pty {
    /// Starts command line `line` with this process's environment plus `extra`.
    pub fn start(line: &str, extra: &[(String, String)]) -> Pty {
        let (in_read, in_write) = std::io::pipe().expect("a pipe for the console's input");
        let (mut out_read, out_write) = std::io::pipe().expect("a pipe for the console's output");
        // SAFETY: both handles are open pipe ends; the console duplicates them.
        let hpc = unsafe {
            CreatePseudoConsole(
                COORD { X: 120, Y: 30 },
                HANDLE(in_read.as_raw_handle()),
                HANDLE(out_write.as_raw_handle()),
                0,
            )
        }
        .expect("a pseudoconsole");
        drop(in_read);
        drop(out_write);
        let (tx, output) = mpsc::channel();
        std::thread::spawn(move || {
            let mut all = Vec::new();
            let _ = out_read.read_to_end(&mut all);
            let _ = tx.send(all);
        });

        let mut env: Vec<(String, String)> = std::env::vars()
            .filter(|(k, _)| !extra.iter().any(|(e, _)| e.eq_ignore_ascii_case(k)))
            .collect();
        env.extend(extra.iter().cloned());
        let mut block: Vec<u16> = Vec::new();
        for (k, v) in &env {
            block.extend(format!("{k}={v}").encode_utf16());
            block.push(0);
        }
        block.push(0);

        // SAFETY: the attribute list lives in `buf` until it is deleted below; `hpc` outlives
        // the call; `wide` and `block` outlive `CreateProcessW`.
        let process = unsafe {
            let mut size = 0usize;
            let _ = InitializeProcThreadAttributeList(None, 1, None, &mut size);
            let mut buf = vec![0u8; size];
            let list = LPPROC_THREAD_ATTRIBUTE_LIST(buf.as_mut_ptr().cast());
            InitializeProcThreadAttributeList(Some(list), 1, None, &mut size)
                .expect("an attribute list");
            UpdateProcThreadAttribute(
                list,
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                Some(hpc.0 as *const c_void),
                std::mem::size_of::<HPCON>(),
                None,
                None,
            )
            .expect("the pseudoconsole attribute");
            let mut si = STARTUPINFOEXW::default();
            si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
            // As a terminal does: no standard handle of this process reaches the child, whose
            // console is the pseudoconsole.
            si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            si.lpAttributeList = list;
            let mut wide: Vec<u16> = line.encode_utf16().chain(std::iter::once(0)).collect();
            let mut pi = PROCESS_INFORMATION::default();
            let made = CreateProcessW(
                PCWSTR::null(),
                Some(PWSTR(wide.as_mut_ptr())),
                None,
                None,
                false,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                Some(block.as_ptr() as *const c_void),
                PCWSTR::null(),
                &si as *const STARTUPINFOEXW as *const STARTUPINFOW,
                &mut pi,
            );
            DeleteProcThreadAttributeList(list);
            made.unwrap_or_else(|e| panic!("`{line}` could not start: {e}"));
            let _ = CloseHandle(pi.hThread);
            pi.hProcess
        };
        Pty {
            hpc,
            process,
            input: Some(in_write),
            output,
            text: std::sync::Mutex::new(String::new()),
        }
    }

    /// The process's exit code once it ends within `cap`.
    pub fn wait(&self, cap: Duration) -> Option<u32> {
        // SAFETY: `process` is open until `close`.
        unsafe {
            if WaitForSingleObject(self.process, cap.as_millis() as u32) != WAIT_OBJECT_0 {
                return None;
            }
            let mut code = 0u32;
            GetExitCodeProcess(self.process, &mut code).ok()?;
            Some(code)
        }
    }

    /// What the console printed so far, once it is closed; empty before.
    pub fn text(&self) -> String {
        self.text.lock().map(|t| t.clone()).unwrap_or_default()
    }

    /// Closes the console and reads what it printed.
    pub fn close(mut self) -> String {
        self.shut();
        self.text()
    }

    fn shut(&mut self) {
        if self.input.is_none() {
            return;
        }
        // SAFETY: each handle is closed once; `input` marks it done.
        unsafe {
            let _ = TerminateProcess(self.process, 1);
            ClosePseudoConsole(self.hpc);
            let _ = CloseHandle(self.process);
        }
        self.input = None;
        if let Ok(bytes) = self.output.recv_timeout(Duration::from_secs(10)) {
            if let Ok(mut t) = self.text.lock() {
                *t = String::from_utf8_lossy(&bytes).into_owned();
            }
        }
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        self.shut();
    }
}
