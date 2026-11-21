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
