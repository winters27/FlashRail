//! The supervisor's process cases, against `flashrail-fake-app`.
//! No GPUI, so this runs in every `verify:rust`.
//!
//! Each case:
//! - copies `flashrail.exe` and the fake app (as `flashrail-app.exe`) into its own temp folder and runs
//!   the copies, so a crashed case never holds a binary cargo wants to replace;
//! - sets its own `FLASHRAIL_TEST_INSTANCE` on every `Command` it starts, so no case ever finds another
//!   case's names or Brandon's;
//! - asserts order from the QPC stamps every log line carries, and fails on a missing line;
//! - waits with caps of at least five times the expected and never under 5 s;
//! - ends every process whose image is under its folder at teardown, and `finish` fails if one
//!   remains.

use std::ffi::c_void;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use windows::core::{HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, FILETIME, HANDLE, HWND, LPARAM, WAIT_TIMEOUT, WPARAM,
};
use windows::Win32::Security::Authorization::ConvertStringSidToSidW;
use windows::Win32::Security::{
    DuplicateTokenEx, GetLengthSid, SecurityImpersonation, SetTokenInformation,
    TokenIntegrityLevel, TokenPrimary, PSID, SID_AND_ATTRIBUTES, TOKEN_ALL_ACCESS,
    TOKEN_MANDATORY_LABEL,
};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::JobObjects::{IsProcessInJob, OpenJobObjectW};
use windows::Win32::System::RestartManager::{
    RmEndSession, RmForceShutdown, RmRegisterResources, RmShutdown, RmStartSession,
    CCH_RM_SESSION_KEY, RM_UNIQUE_PROCESS,
};
use windows::Win32::System::Threading::{
    CreateProcessAsUserW, GetCurrentProcess, GetProcessTimes, OpenProcess, OpenProcessToken,
    QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject, CREATE_UNICODE_ENVIRONMENT,
    PROCESS_INFORMATION, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, STARTUPINFOW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowW, GetClassNameW, GetWindowTextW, GetWindowThreadProcessId,
    IsWindowVisible, PostMessageW, SendMessageW, IDCANCEL, WM_COMMAND, WM_COPYDATA, WM_ENDSESSION,
    WM_QUERYENDSESSION,
};

/// Every variable a case may set; removed from each `Command` first, so a developer's own
/// environment never changes a case.
const KNOBS: &[&str] = &[
    "FLASHRAIL_TEST_INSTANCE",
    "FLASHRAIL_RESTART_ON_CRASH",
    "FLASHRAIL_CRASH_MIN_UPTIME_MS",
    "FLASHRAIL_RELAUNCH_WINDOW_MS",
    "FLASHRAIL_QUIT_BOUND_MS",
    "FLASHRAIL_TEST_PAUSE_BEFORE_SEND_MS",
    "FLASHRAIL_TEST_PAUSE_IN_COPYDATA_MS",
    "FLASHRAIL_TEST_PAUSE_JOB_WAIT_MS",
    "FLASHRAIL_TEST_PAUSE_AT_EXIT_MS",
    "FLASHRAIL_TEST_PANIC",
    "FLASHRAIL_TEST_NO_FORWARD_WINDOW",
    "FLASHRAIL_FAKE_ACTION",
    "FLASHRAIL_FAKE_ACTION_AFTER_MS",
    "FLASHRAIL_FAKE_UPTO_GEN",
    "FLASHRAIL_FAKE_HOLD_FORWARDS",
    "FLASHRAIL_FAKE_STALL",
    "FLASHRAIL_FAKE_HANDLE_MS",
    "FLASHRAIL_FAKE_PANIC",
    "FLASHRAIL_FAKE_HELPERS",
    "FLASHRAIL_FAKE_QUIT_BODY_MS",
    "FLASHRAIL_FAKE_IGNORE_PIPE",
    "FLASHRAIL_FAKE_LEAK_PIPE",
    "FLASHRAIL_FAKE_HANG_AT_EXIT",
    "FLASHRAIL_FAKE_MCP_CODE",
    "FLASHRAIL_FAKE_DEAF",
];

/// The generous cap for one awaited line or exit.
const CAP: Duration = Duration::from_secs(30);

struct Case {
    dir: PathBuf,
    data: PathBuf,
    instance: String,
    env: Vec<(String, String)>,
    children: Vec<Child>,
}

impl Case {
    /// `tag` is short: the instance name is `<tag>-<pid>`, at most 64 characters.
    fn new(tag: &str) -> Case {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("flashrail-life-{tag}-{}-{nanos:x}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::copy(
            env!("CARGO_BIN_EXE_flashrail"),
            dir.join("flashrail.exe"),
        )
        .unwrap();
        std::fs::copy(
            env!("CARGO_BIN_EXE_flashrail-fake-app"),
            dir.join("flashrail-app.exe"),
        )
        .unwrap();
        let data = dir.join("data");
        let instance = format!("{tag}-{}", std::process::id());
        let env = vec![(
            "FLASHRAIL_TEST_INSTANCE".to_string(),
            format!("{instance};{}", data.display()),
        )];
        Case {
            dir,
            data,
            instance,
            env,
            children: Vec::new(),
        }
    }

    /// Adds a variable to every `Command` this case starts.
    fn with(mut self, k: &str, v: &str) -> Case {
        self.env.push((k.to_string(), v.to_string()));
        self
    }

    /// Relaunch on: the gate open, no floor, a 120 s window ("refused" sits far from its edge).
    fn relaunching(self) -> Case {
        self.with("FLASHRAIL_RESTART_ON_CRASH", "1")
            .with("FLASHRAIL_CRASH_MIN_UPTIME_MS", "0")
            .with("FLASHRAIL_RELAUNCH_WINDOW_MS", "120000")
    }

    fn id(&self) -> String {
        format!("app.winters.flashrail.test-{}", self.instance)
    }

    fn supervisor(&self) -> PathBuf {
        self.dir.join("flashrail.exe")
    }

    fn command(&self, args: &[&str], extra: &[(&str, &str)]) -> Command {
        let mut c = Command::new(self.supervisor());
        for k in KNOBS {
            c.env_remove(k);
        }
        c.args(args).current_dir(&self.dir);
        for (k, v) in &self.env {
            c.env(k, v);
        }
        for (k, v) in extra {
            c.env(k, v);
        }
        c.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        c
    }

    /// Starts a supervisor (or a peer that may become one) and keeps it; returns its index.
    fn start(&mut self, args: &[&str]) -> usize {
        self.start_with(args, &[])
    }

    fn start_with(&mut self, args: &[&str], extra: &[(&str, &str)]) -> usize {
        let child = self.command(args, extra).spawn().unwrap();
        self.children.push(child);
        self.children.len() - 1
    }

    /// Runs a peer to its end; its exit code.
    fn peer(&self, args: &[&str]) -> i32 {
        self.peer_with(args, &[])
    }

    fn peer_with(&self, args: &[&str], extra: &[(&str, &str)]) -> i32 {
        let mut child = self.command(args, extra).spawn().unwrap();
        wait_child(&mut child, CAP).expect("the peer ended within the cap")
    }

    /// The exit code of a kept child, waited for up to `cap`.
    fn exit_of(&mut self, index: usize, cap: Duration) -> Option<i32> {
        wait_child(&mut self.children[index], cap)
    }

    fn read(&self, file: &str) -> String {
        std::fs::read_to_string(self.data.join(file)).unwrap_or_default()
    }

    /// `(qpc, line)` of every line of `file`.
    fn lines(&self, file: &str) -> Vec<(i64, String)> {
        self.read(file)
            .lines()
            .filter_map(|l| {
                let q = l.strip_prefix("qpc=")?.split(' ').next()?.parse().ok()?;
                Some((q, l.to_string()))
            })
            .collect()
    }

    /// The QPC of the first line of `file` containing every needle, waited for up to `cap`.
    fn wait_line(&self, file: &str, needles: &[&str], cap: Duration) -> i64 {
        let until = Instant::now() + cap;
        loop {
            if let Some((q, _)) = self
                .lines(file)
                .into_iter()
                .find(|(_, l)| needles.iter().all(|n| l.contains(n)))
            {
                return q;
            }
            if Instant::now() > until {
                panic!(
                    "no line in {file} containing {needles:?} within {cap:?}\n--- supervisor.log\n{}\n--- fake-app.log\n{}\n--- peer.log\n{}",
                    self.read("supervisor.log"),
                    self.read("fake-app.log"),
                    self.read("peer.log")
                );
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn count(&self, file: &str, needles: &[&str]) -> usize {
        self.lines(file)
            .iter()
            .filter(|(_, l)| needles.iter().all(|n| l.contains(n)))
            .count()
    }

    fn last_qpc(&self, file: &str) -> i64 {
        self.lines(file)
            .last()
            .map(|(q, _)| *q)
            .expect("the file has lines")
    }

    /// The pid of app generation `gen`, from the supervisor's "spawned" line.
    fn app_pid(&self, gen: u32) -> u32 {
        self.wait_line(
            "supervisor.log",
            &[&format!("gen={gen}: spawned app pid=")],
            CAP,
        );
        let line = self
            .lines("supervisor.log")
            .into_iter()
            .find(|(_, l)| l.contains(&format!("gen={gen}: spawned app pid=")))
            .unwrap()
            .1;
        number_after(&line, "spawned app pid=")
    }

    /// The stop notice of the kept supervisor `index`: the log says it is shown, a message box of
    /// that process titled "Flashrail" is on the screen, the supervisor waits on it, and OK closes it.
    fn dismiss_notice(&mut self, index: usize) {
        self.wait_line("supervisor.log", &["stop-notice: shown:"], CAP);
        let pid = self.children[index].id();
        let until = Instant::now() + CAP;
        let found = loop {
            if let Some(found) = notice_window(pid) {
                break found;
            }
            assert!(
                Instant::now() < until,
                "the stop notice is not on the screen:\n{}",
                self.read("supervisor.log")
            );
            std::thread::sleep(Duration::from_millis(20));
        };
        std::thread::sleep(Duration::from_millis(300));
        assert!(
            self.children[index].try_wait().unwrap().is_none(),
            "the supervisor ended while its notice was up"
        );
        // A one-button message box gives its OK button IDCANCEL's id, so Escape closes it too.
        unsafe {
            PostMessageW(
                Some(found),
                WM_COMMAND,
                WPARAM(IDCANCEL.0 as usize),
                LPARAM(0),
            )
        }
        .expect("OK is pressed");
        self.wait_line("supervisor.log", &["stop-notice: dismissed"], CAP);
    }

    /// Every process whose image is under this case's folder.
    fn processes(&self) -> Vec<u32> {
        let root = self.dir.to_string_lossy().to_lowercase();
        snapshot()
            .into_iter()
            .filter(|pid| image(*pid).is_some_and(|i| i.to_lowercase().starts_with(&root)))
            .collect()
    }

    /// Ends every process under the folder, then fails if one remains.
    fn finish(mut self) {
        self.teardown();
        let left = self.processes();
        assert!(
            left.is_empty(),
            "processes still running under the case folder: {left:?}"
        );
    }

    fn teardown(&mut self) {
        for c in &mut self.children {
            let _ = c.kill();
            let _ = c.wait();
        }
        for _ in 0..50 {
            let left = self.processes();
            if left.is_empty() {
                break;
            }
            for pid in left {
                kill(pid);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

impl Drop for Case {
    fn drop(&mut self) {
        self.teardown();
        for _ in 0..20 {
            if std::fs::remove_dir_all(&self.dir).is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

fn wait_child(child: &mut Child, cap: Duration) -> Option<i32> {
    let until = Instant::now() + cap;
    loop {
        if let Some(s) = child.try_wait().unwrap() {
            return Some(s.code().unwrap_or(-1));
        }
        if Instant::now() > until {
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn number_after(line: &str, key: &str) -> u32 {
    let at = line.find(key).unwrap_or_else(|| panic!("{key} in {line}")) + key.len();
    line[at..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse()
        .unwrap()
}

fn snapshot() -> Vec<u32> {
    let mut v = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return v;
        };
        let mut e = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snap, &mut e).is_ok() {
            loop {
                v.push(e.th32ProcessID);
                if Process32NextW(snap, &mut e).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    v
}

fn image(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = vec![0u16; 1024];
        let mut n = buf.len() as u32;
        let r = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut n);
        let _ = CloseHandle(h);
        r.ok()?;
        Some(String::from_utf16_lossy(&buf[..n as usize]))
    }
}

fn alive(pid: u32) -> bool {
    unsafe {
        match OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            Ok(h) => {
                let r = WaitForSingleObject(h, 0);
                let _ = CloseHandle(h);
                r == WAIT_TIMEOUT
            }
            Err(_) => false,
        }
    }
}

fn kill(pid: u32) {
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_TERMINATE, false, pid) {
            let _ = TerminateProcess(h, 1);
            let _ = CloseHandle(h);
        }
    }
}

fn wait_dead(pid: u32, cap: Duration) -> bool {
    let until = Instant::now() + cap;
    while Instant::now() < until {
        if !alive(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

/// Sends a raw `WM_COPYDATA` to the case's window, as a peer would; the answer.
fn send_raw(case: &Case, data_id: usize, bytes: &[u8]) -> isize {
    unsafe {
        let hwnd = FindWindowW(
            &HSTRING::from(format!("{}-sic", case.id())),
            &HSTRING::from(format!("{}-siw", case.id())),
        )
        .expect("the forward window");
        let cds = COPYDATASTRUCT {
            dwData: data_id,
            cbData: bytes.len() as u32,
            lpData: bytes.as_ptr() as *mut c_void,
        };
        SendMessageW(
            hwnd,
            WM_COPYDATA,
            Some(WPARAM(0)),
            Some(LPARAM(&cds as *const _ as isize)),
        )
        .0
    }
}

fn payload(text: &str) -> Vec<u8> {
    let mut b = text.as_bytes().to_vec();
    b.push(0);
    b
}

/// The fake app's hidden top-level window of process `pid`.
fn app_window(pid: u32) -> Option<HWND> {
    struct Find {
        pid: u32,
        found: Option<HWND>,
    }
    unsafe extern "system" fn each(h: HWND, lp: LPARAM) -> windows::core::BOOL {
        let f = &mut *(lp.0 as *mut Find);
        let mut p = 0u32;
        GetWindowThreadProcessId(h, Some(&mut p));
        if p == f.pid {
            f.found = Some(h);
            return false.into();
        }
        true.into()
    }
    let mut f = Find { pid, found: None };
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut f as *mut Find as isize));
    }
    f.found
}

/// A visible message box (class `#32770`) of process `pid` titled "Flashrail".
fn notice_window(pid: u32) -> Option<HWND> {
    struct Find {
        pid: u32,
        found: Option<HWND>,
    }
    unsafe extern "system" fn each(h: HWND, lp: LPARAM) -> windows::core::BOOL {
        let f = &mut *(lp.0 as *mut Find);
        let mut p = 0u32;
        GetWindowThreadProcessId(h, Some(&mut p));
        let mut class = [0u16; 64];
        let n = GetClassNameW(h, &mut class) as usize;
        let class = String::from_utf16_lossy(&class[..n]);
        let mut title = [0u16; 64];
        let n = GetWindowTextW(h, &mut title) as usize;
        let title = String::from_utf16_lossy(&title[..n]);
        if p == f.pid && class == "#32770" && title == "Flashrail" && IsWindowVisible(h).as_bool() {
            f.found = Some(h);
            return false.into();
        }
        true.into()
    }
    let mut f = Find { pid, found: None };
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut f as *mut Find as isize));
    }
    f.found
}

fn creation_time(pid: u32) -> FILETIME {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).unwrap();
        let (mut c, mut e, mut k, mut u) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u).unwrap();
        let _ = CloseHandle(h);
        c
    }
}

// ------------------------------------------------------------------ relaunch and recovery

/// The right to take the foreground goes by name: the peer to the supervisor's pid, the supervisor
/// to its app's, for a launch that shows something and not for a quit or a lifecycle flag. Whether
/// Windows lets this test's processes grant it does not matter here: each line names its receiver.
#[test]
fn a_launch_hands_the_foreground_to_the_app_alone() {
    let mut c = Case::new("c01f");
    let sup = c.start(&[]);
    c.wait_line("supervisor.log", &["gen=1: ack id=1"], CAP);
    let app = c.app_pid(1);
    let supervisor = c.children[sup].id();
    c.wait_line(
        "supervisor.log",
        &["gen=1: the foreground", &format!("app pid={app}")],
        CAP,
    );
    assert_eq!(c.peer(&["second"]), 0);
    c.wait_line("supervisor.log", &["gen=1: ack id=2"], CAP);
    c.wait_line(
        "supervisor.log",
        &["forward id=2: the foreground", &format!("app pid={app}")],
        CAP,
    );
    c.wait_line(
        "peer.log",
        &[
            "the foreground",
            &format!("to the supervisor pid={supervisor}"),
        ],
        CAP,
    );
    assert_eq!(c.peer(&["--restarted"]), 0);
    assert_eq!(c.peer(&["--quit"]), 0);
    assert_eq!(c.exit_of(sup, CAP), Some(0));
    assert_eq!(
        c.count("supervisor.log", &["the foreground"]),
        2,
        "a quit or a lifecycle flag handed the foreground on"
    );
    assert_eq!(
        c.count("peer.log", &["the foreground"]),
        1,
        "a quit or a lifecycle flag handed the foreground on"
    );
    c.finish();
}

#[test]
fn the_first_launch_is_the_start_forward_then_a_peer_lands() {
    let mut c = Case::new("c01");
    let sup = c.start(&["first-arg"]);
    c.wait_line(
        "fake-app.log",
        &["handled id=1 origin=Start", "first-arg"],
        CAP,
    );
    c.wait_line("supervisor.log", &["gen=1: ack id=1"], CAP);
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(c.peer(&["second"]), 0);
    c.wait_line("fake-app.log", &["handled id=2 origin=Peer", "second"], CAP);
    c.wait_line("peer.log", &["forwarded: answer 1"], CAP);
    assert_eq!(c.peer(&["exit0"]), 0);
    assert_eq!(c.exit_of(sup, CAP), Some(0));
    c.finish();
}

#[test]
fn a_forward_during_the_job_wait_lands() {
    let mut c = Case::new("c02").with("FLASHRAIL_TEST_PAUSE_JOB_WAIT_MS", "3000");
    let sup = c.start(&[]);
    c.wait_line("fake-app.log", &["app1: ready"], CAP);
    assert_eq!(c.peer(&["exit0"]), 0);
    c.wait_line("supervisor.log", &["gen=1: decide"], CAP);
    assert_eq!(c.peer(&["late"]), 0);
    c.wait_line("fake-app.log", &["app2: handled", "late"], CAP);
    // The fresh app's window is open to the next launch.
    assert_eq!(c.peer(&["after-fresh"]), 0);
    c.wait_line("fake-app.log", &["app2: handled", "after-fresh"], CAP);
    assert_eq!(c.peer(&["exit0"]), 0);
    assert_eq!(c.exit_of(sup, CAP), Some(0));
    c.finish();
}

#[test]
fn exit_zero_with_an_unacknowledged_forward_starts_a_fresh_app() {
    let mut c = Case::new("c03")
        .with("FLASHRAIL_FAKE_HOLD_FORWARDS", "1")
        .with("FLASHRAIL_FAKE_ACTION", "quit")
        .with("FLASHRAIL_FAKE_ACTION_AFTER_MS", "3000");
    let sup = c.start(&[]);
    c.wait_line("fake-app.log", &["app1: held id=1"], CAP);
    assert_eq!(c.peer(&["held-one"]), 0);
    c.wait_line("fake-app.log", &["app1: held id=2"], CAP);
    c.wait_line(
        "supervisor.log",
        &["unacknowledged forwards start a fresh app"],
        CAP,
    );
    c.wait_line("fake-app.log", &["app2: handled id=2", "held-one"], CAP);
    assert_eq!(c.count("fake-app.log", &["handled id=2"]), 1);
    assert_eq!(c.peer(&["second-peer"]), 0);
    c.wait_line("fake-app.log", &["app2: handled", "second-peer"], CAP);
    assert_eq!(c.peer(&["exit0"]), 0);
    assert_eq!(c.exit_of(sup, CAP), Some(0));
    c.finish();
}

#[test]
fn a_session_ending_quit_with_a_pending_forward_starts_nothing() {
    let mut c = Case::new("c04")
        .with("FLASHRAIL_FAKE_HOLD_FORWARDS", "1")
        .with("FLASHRAIL_FAKE_ACTION", "quit-session-ending")
        .with("FLASHRAIL_FAKE_ACTION_AFTER_MS", "3000");
    let sup = c.start(&[]);
    c.wait_line("fake-app.log", &["app1: ready"], CAP);
    assert_eq!(c.peer(&["pending"]), 0);
    assert_eq!(c.exit_of(sup, CAP), Some(0));
    c.wait_line("supervisor.log", &["the session is ending"], CAP);
    c.wait_line("supervisor.log", &["forward id=2 dropped"], CAP);
    assert_eq!(c.count("supervisor.log", &["gen=2: spawned"]), 0);
    c.finish();
}

#[test]
fn a_session_ending_during_the_job_wait_starts_nothing() {
    let mut c = Case::new("c53")
        .relaunching()
        .with("FLASHRAIL_TEST_PAUSE_JOB_WAIT_MS", "3000")
        .with("FLASHRAIL_FAKE_ACTION", "av");
    let sup = c.start(&[]);
    c.wait_line("supervisor.log", &["gen=1: decide", "Relaunch"], CAP);
    unsafe {
        let window = FindWindowW(
            &HSTRING::from(format!("{}-sic", c.id())),
            &HSTRING::from(format!("{}-siw", c.id())),
        )
        .expect("the forward window");
        SendMessageW(window, WM_QUERYENDSESSION, Some(WPARAM(0)), Some(LPARAM(0)));
    }
    assert_eq!(c.exit_of(sup, CAP), Some(0));
    assert_eq!(c.count("supervisor.log", &["gen=2: spawned"]), 0);
    c.finish();
}

#[test]
fn code_76_relaunches_once_and_replays() {
    let mut c = Case::new("c05")
        .relaunching()
        .with("FLASHRAIL_FAKE_HOLD_FORWARDS", "1")
        .with("FLASHRAIL_FAKE_ACTION", "panic76")
        .with("FLASHRAIL_FAKE_ACTION_AFTER_MS", "1500");
    c.start(&[]);
    c.wait_line("fake-app.log", &["app1: ready"], CAP);
    assert_eq!(c.peer(&["replay-me"]), 0);
    c.wait_line("supervisor.log", &["gen=1: app exited code=0x4c"], CAP);
    c.wait_line(
        "supervisor.log",
        &["gen=2: spawned", "kind=AfterCrash"],
        CAP,
    );
    c.wait_line(
        "fake-app.log",
        &["app2: started", "--restarted-after-crash"],
        CAP,
    );
    c.wait_line(
        "fake-app.log",
        &["app2: hello", "previous_exit=Some(\"code=0x4c"],
        CAP,
    );
    c.wait_line("fake-app.log", &["app2: handled", "replay-me"], CAP);
    assert_eq!(c.count("fake-app.log", &["handled", "replay-me"]), 1);
    c.finish();
}

#[test]
fn a_spawn_failure_stops_with_last_exit_and_the_notice() {
    let mut c = Case::new("c06");
    std::fs::remove_file(c.dir.join("flashrail-app.exe")).unwrap();
    let sup = c.start(&[]);
    c.dismiss_notice(sup);
    assert_eq!(c.exit_of(sup, CAP), Some(1));
    c.wait_line(
        "supervisor.log",
        &["stop: the app could not be started"],
        CAP,
    );
    c.wait_line("supervisor.log", &["stop-notice:"], CAP);
    assert!(
        c.read("last-exit")
            .contains("reason=the app could not be started"),
        "{}",
        c.read("last-exit")
    );
    c.finish();
}

#[test]
fn a_window_procedure_panic_answers_zero_and_the_next_peer_lands() {
    let mut c = Case::new("c07").with("FLASHRAIL_TEST_PANIC", "wndproc:1");
    c.start(&[]);
    c.wait_line("fake-app.log", &["app1: ready"], CAP);
    assert_eq!(c.peer(&["one"]), 1);
    c.wait_line(
        "supervisor.log",
        &["a panic in the window procedure was caught"],
        CAP,
    );
    assert_eq!(c.peer(&["two"]), 0);
    c.wait_line("fake-app.log", &["handled", "two"], CAP);
    c.finish();
}

#[test]
fn a_relay_panic_restarts_its_loop_and_the_next_forward_lands() {
    let mut c = Case::new("c08").with("FLASHRAIL_TEST_PANIC", "relay:1");
    c.start(&[]);
    c.wait_line("supervisor.log", &["a panic in relay was caught"], CAP);
    c.wait_line("fake-app.log", &["handled id=1 origin=Start"], CAP);
    assert_eq!(c.peer(&["next"]), 0);
    c.wait_line("fake-app.log", &["handled", "next"], CAP);
    c.finish();
}

#[test]
fn an_acks_panic_restarts_its_loop_and_the_next_forward_lands() {
    let mut c = Case::new("c09").with("FLASHRAIL_TEST_PANIC", "acks:1");
    c.start(&[]);
    c.wait_line("supervisor.log", &["a panic in acks was caught"], CAP);
    assert_eq!(c.peer(&["next"]), 0);
    c.wait_line("fake-app.log", &["handled id=2", "next"], CAP);
    c.wait_line("supervisor.log", &["gen=1: ack id=2"], CAP);
    c.finish();
}

#[test]
fn three_relay_panics_in_ten_seconds_take_the_stop_path() {
    let mut c = Case::new("c10").with("FLASHRAIL_TEST_PANIC", "relay:3");
    let sup = c.start(&[]);
    c.dismiss_notice(sup);
    assert_eq!(c.exit_of(sup, CAP), Some(1));
    c.wait_line(
        "supervisor.log",
        &["three panics in relay within 10 s"],
        CAP,
    );
    c.wait_line("supervisor.log", &["stop-notice:"], CAP);
    assert!(
        c.read("last-exit").contains("three panics"),
        "{}",
        c.read("last-exit")
    );
    c.finish();
}

#[test]
fn three_relay_panics_with_no_forward_window_take_the_stop_path() {
    let mut c = Case::new("c10b")
        .with("FLASHRAIL_TEST_NO_FORWARD_WINDOW", "1")
        .with("FLASHRAIL_TEST_PANIC", "relay:3");
    let sup = c.start(&[]);
    c.dismiss_notice(sup);
    assert_eq!(c.exit_of(sup, CAP), Some(1));
    c.wait_line(
        "supervisor.log",
        &["the forward window could not be created"],
        CAP,
    );
    c.wait_line(
        "supervisor.log",
        &["three panics in relay within 10 s"],
        CAP,
    );
    c.wait_line("supervisor.log", &["stop-notice:"], CAP);
    assert!(
        c.read("last-exit").contains("three panics"),
        "{}",
        c.read("last-exit")
    );
    c.finish();
}

#[test]
fn a_reader_panic_in_the_app_exits_76() {
    let mut c = Case::new("c11")
        .relaunching()
        .with("FLASHRAIL_FAKE_PANIC", "reader");
    c.start(&[]);
    c.wait_line(
        "fake-app.log",
        &["app1: a panic in flashrail-link-in was caught"],
        CAP,
    );
    c.wait_line("supervisor.log", &["gen=1: app exited code=0x4c"], CAP);
    c.wait_line("fake-app.log", &["app2: handled id=1 origin=Start"], CAP);
    c.finish();
}

#[test]
fn a_writer_panic_in_the_app_exits_76() {
    let mut c = Case::new("c12")
        .relaunching()
        .with("FLASHRAIL_FAKE_PANIC", "writer");
    c.start(&[]);
    c.wait_line(
        "fake-app.log",
        &["app1: a panic in flashrail-link-out was caught"],
        CAP,
    );
    c.wait_line("supervisor.log", &["gen=1: app exited code=0x4c"], CAP);
    c.wait_line(
        "supervisor.log",
        &["gen=2: spawned", "kind=AfterCrash"],
        CAP,
    );
    c.finish();
}

#[test]
fn a_kill_between_receipt_and_acknowledgement_replays_it_once() {
    let mut c = Case::new("c13")
        .relaunching()
        .with("FLASHRAIL_FAKE_HOLD_FORWARDS", "1");
    c.start(&["only-once"]);
    c.wait_line("fake-app.log", &["app1: held id=1"], CAP);
    kill(c.app_pid(1));
    c.wait_line("fake-app.log", &["app2: handled id=1", "only-once"], CAP);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(c.count("fake-app.log", &["handled id=1"]), 1);
    c.finish();
}

#[test]
fn a_forward_that_kills_two_apps_is_dropped() {
    let mut c = Case::new("c14").relaunching();
    c.start(&[]);
    c.wait_line("fake-app.log", &["app1: ready"], CAP);
    assert_eq!(c.peer(&["crash-on-handle"]), 0);
    c.wait_line(
        "supervisor.log",
        &["dropped: it was already replayed once"],
        CAP,
    );
    c.wait_line("fake-app.log", &["app3: ready"], CAP);
    assert_eq!(c.count("fake-app.log", &["crashes on handling"]), 2);
    c.finish();
}

#[test]
fn the_restart_code_respawns_uncounted() {
    let mut c = Case::new("c15").relaunching();
    c.start(&[]);
    c.wait_line("fake-app.log", &["app1: ready"], CAP);
    assert_eq!(c.peer(&["restart"]), 0);
    c.wait_line("supervisor.log", &["gen=2: spawned", "kind=Restarted"], CAP);
    c.wait_line("fake-app.log", &["app2: ready"], CAP);
    assert_eq!(c.peer(&["restart"]), 0);
    c.wait_line("supervisor.log", &["gen=3: spawned", "kind=Restarted"], CAP);
    c.wait_line("fake-app.log", &["app3: ready"], CAP);
    // Two respawns counted would refuse this relaunch.
    assert_eq!(c.peer(&["crash-after-ack"]), 0);
    c.wait_line(
        "supervisor.log",
        &["gen=4: spawned", "kind=AfterCrash"],
        CAP,
    );
    c.wait_line(
        "fake-app.log",
        &["app4: started", "--restarted-after-crash"],
        CAP,
    );
    c.finish();
}

#[test]
fn a_forward_that_quits_the_app_before_its_acknowledgement_reaches_one_fresh_app() {
    let mut c = Case::new("c54");
    let sup = c.start(&[]);
    c.wait_line("fake-app.log", &["app1: handled id=1 origin=Start"], CAP);
    assert_eq!(c.peer(&["quit-before-ack"]), 0);
    assert_eq!(c.exit_of(sup, CAP), Some(0));
    c.wait_line(
        "supervisor.log",
        &["forward id=2 dropped: it was already replayed once"],
        CAP,
    );
    assert_eq!(
        c.count(
            "fake-app.log",
            &["forward id=2 quits before its acknowledgement"]
        ),
        2
    );
    assert_eq!(c.count("supervisor.log", &["gen=3: spawned"]), 0);
    c.finish();
}

#[test]
fn an_app_that_asks_to_restart_at_every_quick_start_stops_at_the_third() {
    let mut c = Case::new("c55")
        .with("FLASHRAIL_FAKE_ACTION", "restart")
        .with("FLASHRAIL_FAKE_ACTION_AFTER_MS", "0")
        .with("FLASHRAIL_FAKE_UPTO_GEN", "99");
    let sup = c.start(&[]);
    c.dismiss_notice(sup);
    assert_eq!(c.exit_of(sup, CAP), Some(1));
    c.wait_line(
        "supervisor.log",
        &["gen=3: decide", "the third restart in a row"],
        CAP,
    );
    c.wait_line("supervisor.log", &["stop-notice:"], CAP);
    assert_eq!(c.count("supervisor.log", &["kind=Restarted"]), 2);
    assert_eq!(c.count("supervisor.log", &["gen=4: spawned"]), 0);
    c.finish();
}

#[test]
fn a_full_peer_log_is_rotated_when_the_supervisor_starts() {
    let mut c = Case::new("c56");
    std::fs::create_dir_all(&c.data).unwrap();
    let full = format!("{}\n", "x".repeat(70 * 1024));
    std::fs::write(c.data.join("peer.log"), &full).unwrap();
    c.start(&[]);
    c.wait_line("fake-app.log", &["app1: ready"], CAP);
    assert_eq!(
        c.read("peer.log.1").len(),
        full.len(),
        "the supervisor rotates a full peer.log at its start"
    );
    assert_eq!(c.peer(&["one"]), 0);
    assert_eq!(c.count("peer.log", &["forwarded: answer 1"]), 1);
    c.finish();
}

#[test]
fn a_peer_log_filled_while_the_supervisor_runs_is_rotated_at_the_next_forward() {
    let mut c = Case::new("c56b");
    let full = format!("{}\n", "x".repeat(70 * 1024));
    c.start(&[]);
    c.wait_line("fake-app.log", &["app1: ready"], CAP);
    std::fs::write(c.data.join("peer.log"), format!("second {full}")).unwrap();
    assert_eq!(c.peer(&["two"]), 0);
    assert!(c.read("peer.log.1").starts_with("second "));
    assert_eq!(c.count("peer.log", &["forwarded: answer 1"]), 1);
    c.finish();
}

#[test]
fn a_pipe_thread_that_cannot_start_stops_the_relay_it_left_running() {
    let mut c = Case::new("c57").with("FLASHRAIL_TEST_PANIC", "acks-spawn:1");
    let sup = c.start(&[]);
    c.dismiss_notice(sup);
    assert_eq!(c.exit_of(sup, CAP), Some(1));
    let closed = c.wait_line(
        "supervisor.log",
        &["gen=1: relay closed the forward pipe"],
        CAP,
    );
    let stop = c.wait_line(
        "supervisor.log",
        &["stop: the app could not be started", "acks-spawn"],
        CAP,
    );
    assert!(closed < stop, "the relay is stopped before the stop path");
    c.finish();
}

#[test]
fn helpers_that_come_and_go_leave_no_packets_on_the_port() {
    let mut c = Case::new("c58").with("FLASHRAIL_FAKE_HELPERS", "brief:50");
    let sup = c.start(&[]);
    c.wait_line("fake-app.log", &["app1: brief helpers ended=50"], CAP);
    assert_eq!(c.peer(&["exit0"]), 0);
    assert_eq!(c.exit_of(sup, CAP), Some(0));
    let line = c
        .lines("supervisor.log")
        .into_iter()
        .find(|(_, l)| l.contains("gen=1: job zero reached=true"))
        .expect("the job emptied")
        .1;
    let packets = number_after(&line, "ms, ");
    // Each process that enters a job tied to the port queues about four packets until they are
    // read: 50 helpers would leave about 200 for the app's whole life.
    assert!(packets <= 4, "{line}");
    c.finish();
}

fn relaunch_after(tag: &str, action: &str, code: &str) {
    let mut c = Case::new(tag)
        .relaunching()
        .with("FLASHRAIL_FAKE_ACTION", action);
    c.start(&[]);
    c.wait_line(
        "supervisor.log",
        &["gen=1: app exited", &format!("code={code}")],
        CAP,
    );
    c.wait_line(
        "supervisor.log",
        &["gen=2: spawned", "kind=AfterCrash"],
        CAP,
    );
    c.wait_line(
        "fake-app.log",
        &["app2: started", "--restarted-after-crash"],
        CAP,
    );
    c.wait_line(
        "fake-app.log",
        &["app2: hello", &format!("previous_exit=Some(\"code={code}")],
        CAP,
    );
    c.wait_line("fake-app.log", &["app2: ready"], CAP);
    assert_eq!(c.count("supervisor.log", &["gen=3: spawned"]), 0);
    c.finish();
}

#[test]
fn a_panic_out_of_main_relaunches_once() {
    relaunch_after("c16", "panic-main", "0x65");
}

#[test]
fn an_access_violation_relaunches_once() {
    relaunch_after("c17", "av", "0xc0000005");
}

#[test]
fn a_stack_overflow_relaunches_once() {
    relaunch_after("c18", "so", "0xc00000fd");
}

#[test]
fn an_allocation_failure_relaunches_once() {
    relaunch_after("c19", "oom", "0xc0000409");
}

#[test]
fn a_crash_under_the_floor_stops() {
    let mut c = Case::new("c20")
        .with("FLASHRAIL_RESTART_ON_CRASH", "1")
        .with("FLASHRAIL_CRASH_MIN_UPTIME_MS", "20000")
        .with("FLASHRAIL_FAKE_ACTION", "av");
    let sup = c.start(&[]);
    c.dismiss_notice(sup);
    assert_eq!(c.exit_of(sup, CAP), Some(1));
    c.wait_line("supervisor.log", &["under 20000 ms: no relaunch"], CAP);
    c.wait_line("supervisor.log", &["stop-notice:"], CAP);
    assert!(
        c.read("last-exit").starts_with("code=0xc0000005;"),
        "{}",
        c.read("last-exit")
    );
    c.finish();
}

#[test]
fn the_third_crash_inside_the_window_is_refused() {
    let mut c = Case::new("c21")
        .relaunching()
        .with("FLASHRAIL_FAKE_ACTION", "av")
        .with("FLASHRAIL_FAKE_UPTO_GEN", "99");
    let sup = c.start(&[]);
    c.dismiss_notice(sup);
    assert_eq!(c.exit_of(sup, Duration::from_secs(60)), Some(1));
    c.wait_line(
        "supervisor.log",
        &["two relaunches inside the window already"],
        CAP,
    );
    assert_eq!(c.count("supervisor.log", &["spawned app pid="]), 3);
    c.finish();
}

#[test]
fn a_quitting_mark_then_a_crash_does_not_relaunch() {
    let mut c = Case::new("c22")
        .relaunching()
        .with("FLASHRAIL_FAKE_ACTION", "quit-crash");
    let sup = c.start(&[]);
    assert_eq!(c.exit_of(sup, CAP), Some(0));
    c.wait_line(
        "supervisor.log",
        &["the app quit, then exit 0xc0000005"],
        CAP,
    );
    assert_eq!(c.count("supervisor.log", &["gen=2: spawned"]), 0);
    c.finish();
}

#[test]
fn a_quitting_mark_then_a_crash_with_a_pending_forward_starts_a_fresh_app() {
    let mut c = Case::new("c23")
        .relaunching()
        .with("FLASHRAIL_FAKE_HOLD_FORWARDS", "1")
        .with("FLASHRAIL_FAKE_ACTION", "quit-crash")
        .with("FLASHRAIL_FAKE_ACTION_AFTER_MS", "3000");
    c.start(&[]);
    c.wait_line("fake-app.log", &["app1: ready"], CAP);
    assert_eq!(c.peer(&["after-the-quit"]), 0);
    c.wait_line("supervisor.log", &["gen=2: spawned", "kind=Plain"], CAP);
    c.wait_line("fake-app.log", &["app2: handled", "after-the-quit"], CAP);
    c.finish();
}

#[test]
fn a_restart_wish_then_a_crash_respawns_once() {
    let mut c = Case::new("c24")
        .relaunching()
        .with("FLASHRAIL_FAKE_ACTION", "restart-crash");
    c.start(&[]);
    c.wait_line(
        "supervisor.log",
        &["a restart was asked for, then exit 0xc0000005"],
        CAP,
    );
    c.wait_line("supervisor.log", &["gen=2: spawned", "kind=Restarted"], CAP);
    c.wait_line("fake-app.log", &["app2: started", "--restarted"], CAP);
    c.wait_line("fake-app.log", &["app2: ready"], CAP);
    assert_eq!(c.count("supervisor.log", &["gen=3: spawned"]), 0);
    c.finish();
}

#[test]
fn a_development_copy_without_the_gate_never_relaunches() {
    let mut c = Case::new("c25").with("FLASHRAIL_FAKE_ACTION", "av");
    let sup = c.start(&[]);
    c.dismiss_notice(sup);
    assert_eq!(c.exit_of(sup, CAP), Some(1));
    c.wait_line("supervisor.log", &["outside the gate: no relaunch"], CAP);
    c.wait_line("supervisor.log", &["thresholds gate=false"], CAP);
    assert_eq!(c.count("supervisor.log", &["gen=2: spawned"]), 0);
    c.finish();
}

/// The thresholds a copy runs with when nothing sets them (D136, D153): its start says them; a
/// crash inside the first minute stops; of three crashes each after the first minute, two relaunch
/// and the third, inside ten minutes, is refused. Load only lengthens an uptime: the supervisor
/// times it from the spawn and the fake app times its crash from its own start. So the 65 s
/// crashes only move away from the 60 s floor, and the third, about 200 s in, stays far inside
/// the ten minutes; the early crash is the one load moves toward its edge, so it sits at 30 s,
/// 30 s short of the floor, and the start's line pins the floor's exact value. About four minutes
/// at the real values, so every `verify` lists it as ignored and `npm run verify:native-long`
/// runs it.
#[test]
#[ignore = "about 4 minutes at the real thresholds: npm run verify:native-long runs it"]
fn at_the_real_thresholds_a_crash_inside_the_minute_stops_and_the_third_after_it_is_refused() {
    // Five times the longest wait expected (a 65 s crash), as every cap here is generous.
    let real = Duration::from_secs(330);
    let line = "thresholds gate=true min_uptime_ms=60000 window_ms=600000 quit_bound_ms=5000";
    let mut c = Case::new("c59")
        .with("FLASHRAIL_RESTART_ON_CRASH", "1")
        .with("FLASHRAIL_FAKE_ACTION", "av")
        .with("FLASHRAIL_FAKE_ACTION_AFTER_MS", "30000");
    let sup = c.start(&[]);
    c.wait_line("supervisor.log", &[line], CAP);
    c.wait_line("supervisor.log", &["under 60000 ms: no relaunch"], real);
    c.dismiss_notice(sup);
    assert_eq!(c.exit_of(sup, CAP), Some(1));
    assert_eq!(c.count("supervisor.log", &["gen=2: spawned"]), 0);
    c.finish();
    let mut c = Case::new("c60")
        .with("FLASHRAIL_RESTART_ON_CRASH", "1")
        .with("FLASHRAIL_FAKE_ACTION", "av")
        .with("FLASHRAIL_FAKE_ACTION_AFTER_MS", "65000")
        .with("FLASHRAIL_FAKE_UPTO_GEN", "99");
    let sup = c.start(&[]);
    c.wait_line("supervisor.log", &[line], CAP);
    c.wait_line("supervisor.log", &["gen=2: spawned", "kind=AfterCrash"], real);
    c.wait_line("supervisor.log", &["gen=3: spawned", "kind=AfterCrash"], real);
    c.wait_line(
        "supervisor.log",
        &["two relaunches inside the window already"],
        real,
    );
    c.dismiss_notice(sup);
    assert_eq!(c.exit_of(sup, CAP), Some(1));
    assert_eq!(c.count("supervisor.log", &["spawned app pid="]), 3);
    c.finish();
}

#[test]
fn a_leaked_pipe_end_does_not_hold_the_decision() {
    let mut c = Case::new("c26")
        .with("FLASHRAIL_FAKE_LEAK_PIPE", "1")
        .with("FLASHRAIL_FAKE_ACTION", "quit");
    let sup = c.start(&[]);
    c.wait_line("fake-app.log", &["helper kind=leak pid="], CAP);
    assert_eq!(c.exit_of(sup, CAP), Some(0));
    c.wait_line(
        "supervisor.log",
        &["the acknowledgement pipe had not ended 1000 ms after the exit"],
        CAP,
    );
    c.finish();
}

#[test]
fn a_stalled_app_does_not_block_peers() {
    let mut c = Case::new("c27").with("FLASHRAIL_FAKE_STALL", "1");
    c.start(&[]);
    c.wait_line("fake-app.log", &["stalled"], CAP);
    let big = "x".repeat(5000);
    assert_eq!(c.peer(&[&big]), 0);
    assert_eq!(c.peer(&[&big]), 0);
    let t = Instant::now();
    assert_eq!(c.peer(&["third"]), 0);
    assert!(
        t.elapsed() < Duration::from_secs(10),
        "the third peer took {:?}",
        t.elapsed()
    );
    c.finish();
}

// ------------------------------------------------------------------ quit paths and exits

#[test]
fn a_supervisor_killed_alone_leaves_no_app_and_no_helper() {
    let mut c = Case::new("c28").with("FLASHRAIL_FAKE_HELPERS", "tree,writer");
    let sup = c.start(&[]);
    c.wait_line("fake-app.log", &["helper kind=writer pid="], CAP);
    let app = c.app_pid(1);
    c.children[sup].kill().unwrap();
    c.wait_line("fake-app.log", &["the forward pipe broke: quit"], CAP);
    assert!(wait_dead(
        app,
        flashrail_supervisor::QUIT_BOUND + Duration::from_secs(5)
    ));
    let until = Instant::now() + CAP;
    while !c.processes().is_empty() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(c.processes().is_empty(), "left: {:?}", c.processes());
    c.finish();
}

#[test]
fn an_app_whose_exit_would_hang_in_a_detach_still_exits() {
    let mut c = Case::new("c29")
        .with("FLASHRAIL_FAKE_HANG_AT_EXIT", "1")
        .with("FLASHRAIL_FAKE_ACTION", "quit");
    let sup = c.start(&[]);
    assert_eq!(c.exit_of(sup, CAP), Some(0));
    c.wait_line("supervisor.log", &["gen=1: app exited code=0x0"], CAP);
    c.finish();
}

// ------------------------------------------------------------------ peers

#[test]
fn a_forward_arrives_byte_for_byte() {
    let mut c = Case::new("c30");
    c.start(&[]);
    c.wait_line("fake-app.log", &["app1: ready"], CAP);
    let args = [
        "a b",
        "\u{fc}n\u{ef} c\u{f8}d\u{e9} \u{6f22}",
        "say \"hi\"",
        r"C:\path with\",
    ];
    assert_eq!(c.peer(&args), 0);
    let tail = format!("|{}", args.join("|"));
    let line = c.wait_line("fake-app.log", &["handled id=2", &tail], CAP);
    let text = c
        .lines("fake-app.log")
        .into_iter()
        .find(|(q, _)| *q == line)
        .unwrap()
        .1;
    let payload = text.split("payload=").nth(1).unwrap();
    assert!(payload.ends_with(&tail), "{payload}");
    let exe = c.supervisor().to_string_lossy().into_owned();
    assert!(payload.contains(&format!("|{exe}|")), "{payload}");
    c.finish();
}

#[test]
fn a_window_gone_between_the_find_and_the_send_lands_through_the_next_turn() {
    let mut c = Case::new("c31")
        .with("FLASHRAIL_FAKE_ACTION", "quit")
        .with("FLASHRAIL_FAKE_ACTION_AFTER_MS", "3000");
    let first = c.start(&[]);
    c.wait_line("fake-app.log", &["app1: ready"], CAP);
    c.start_with(
        &["late-peer"],
        &[("FLASHRAIL_TEST_PAUSE_BEFORE_SEND_MS", "5000")],
    );
    assert_eq!(c.exit_of(first, CAP), Some(0));
    c.wait_line("peer.log", &["this peer becomes the supervisor"], CAP);
    c.wait_line(
        "fake-app.log",
        &["handled id=1 origin=Start", "late-peer"],
        CAP,
    );
    c.finish();
}

#[test]
fn a_closing_supervisor_answers_two_then_the_peer_takes_over() {
    let mut c = Case::new("c32")
        .with("FLASHRAIL_TEST_PAUSE_AT_EXIT_MS", "4000")
        .with("FLASHRAIL_FAKE_ACTION", "quit")
        .with("FLASHRAIL_FAKE_ACTION_AFTER_MS", "500");
    c.start(&[]);
    c.wait_line("supervisor.log", &["exit: the app quit"], CAP);
    c.start(&["taker"]);
    c.wait_line("peer.log", &["Answer(2)"], CAP);
    c.wait_line(
        "peer.log",
        &["the supervisor left (Object0): this peer becomes the supervisor"],
        CAP,
    );
    c.wait_line("fake-app.log", &["handled id=1 origin=Start", "taker"], CAP);
    c.finish();
}

#[test]
fn a_closing_supervisor_that_never_releases_ends_the_peer_after_its_bound() {
    // The peer's quit bound is 1 s, so it gives up 11 s (the bound plus the 10 s closing grace)
    // after its first 2, while the supervisor answers 2 for 20 s. Five times the expected 11 s is
    // longer than `CAP`, so the peer's exit has its own 60 s cap.
    let peer_cap = Duration::from_secs(60);
    let mut c = Case::new("c32b")
        .with("FLASHRAIL_TEST_PAUSE_AT_EXIT_MS", "20000")
        .with("FLASHRAIL_FAKE_ACTION", "quit")
        .with("FLASHRAIL_FAKE_ACTION_AFTER_MS", "500");
    c.start(&[]);
    c.wait_line("supervisor.log", &["exit: the app quit"], CAP);
    let t = Instant::now();
    let peer = c.start_with(&["stuck-taker"], &[("FLASHRAIL_QUIT_BOUND_MS", "1000")]);
    c.wait_line("peer.log", &["Answer(2)"], CAP);
    assert_eq!(c.exit_of(peer, peer_cap), Some(1));
    assert!(t.elapsed() >= Duration::from_secs(11), "{:?}", t.elapsed());
    c.wait_line(
        "peer.log",
        &["a closing supervisor did not release the mutex in time"],
        CAP,
    );
    // One line for the whole wait, not one per turn: about 400 turns here, 800 at the real bound.
    assert_eq!(c.count("peer.log", &["forward not taken (Answer(2))"]), 1);
    assert_eq!(c.count("peer.log", &["no window that answers"]), 0);
    assert_eq!(
        c.count("peer.log", &["this peer becomes the supervisor"]),
        0
    );
    c.finish();
}

#[test]
fn a_slow_window_does_not_spend_the_peer_budget() {
    let mut c = Case::new("c33")
        .with("FLASHRAIL_TEST_PAUSE_AT_EXIT_MS", "4500")
        .with("FLASHRAIL_TEST_PAUSE_IN_COPYDATA_MS", "1500")
        .with("FLASHRAIL_FAKE_ACTION", "quit")
        .with("FLASHRAIL_FAKE_ACTION_AFTER_MS", "500");
    c.start(&[]);
    c.wait_line("supervisor.log", &["exit: the app quit"], CAP);
    c.start(&["slow-taker"]);
    c.wait_line("peer.log", &["this peer becomes the supervisor"], CAP);
    c.wait_line(
        "fake-app.log",
        &["handled id=1 origin=Start", "slow-taker"],
        CAP,
    );
    assert_eq!(c.count("peer.log", &["no window that answers"]), 0);
    c.finish();
}

#[test]
fn a_windowless_holder_makes_the_peer_exit_1_at_two_seconds() {
    let mut c = Case::new("c34");
    let holder = Command::new(c.dir.join("flashrail-app.exe"))
        .args(["--hold-mutex", &format!("{}-sim", c.id())])
        .env("FLASHRAIL_TEST_INSTANCE", &c.env[0].1)
        .spawn()
        .unwrap();
    c.children.push(holder);
    c.wait_line("helpers.log", &["holding"], CAP);
    let t = Instant::now();
    assert_eq!(c.peer(&[]), 1);
    assert!(
        t.elapsed() >= Duration::from_millis(1900),
        "{:?}",
        t.elapsed()
    );
    c.wait_line(
        "peer.log",
        &["a supervisor holds the mutex with no window that answers"],
        CAP,
    );
    c.finish();
}

#[test]
fn bad_payloads_are_refused_and_the_window_lives() {
    let mut c = Case::new("c35");
    c.start(&[]);
    c.wait_line("fake-app.log", &["app1: ready"], CAP);
    let id = flashrail_supervisor::COPYDATA_ID;
    assert_eq!(send_raw(&c, id, b""), 0);
    assert_eq!(send_raw(&c, id, b"C:\\|x.exe"), 0);
    assert_eq!(send_raw(&c, id, b"C:\\|\xff\xfe\0"), 0);
    assert_eq!(send_raw(&c, id, b"no separator\0"), 0);
    assert_eq!(send_raw(&c, 7, &payload("C:\\|x.exe")), 0);
    let mut big = vec![b'a'; flashrail_supervisor::MAX_PAYLOAD];
    big[1] = b'|';
    big.push(0);
    assert_eq!(send_raw(&c, id, &big), 0);
    assert_eq!(c.peer(&["after"]), 0);
    c.wait_line("fake-app.log", &["handled", "after"], CAP);
    assert_eq!(c.count("supervisor.log", &["was refused"]), 6);
    c.finish();
}

#[test]
fn a_low_integrity_peer_is_refused_by_integrity() {
    let mut c = Case::new("c36");
    c.start(&[]);
    c.wait_line("fake-app.log", &["app1: ready"], CAP);
    let code = run_low_integrity(&c, &["low"]);
    assert_eq!(code, 1);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(c.count("fake-app.log", &["handled", "low"]), 0);
    c.finish();
}

/// Starts the case's supervisor copy with a low-integrity token, and waits.
fn run_low_integrity(c: &Case, args: &[&str]) -> i32 {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &mut token).unwrap();
        let mut low = HANDLE::default();
        DuplicateTokenEx(
            token,
            TOKEN_ALL_ACCESS,
            None,
            SecurityImpersonation,
            TokenPrimary,
            &mut low,
        )
        .unwrap();
        let mut sid = PSID::default();
        ConvertStringSidToSidW(&HSTRING::from("S-1-16-4096"), &mut sid).unwrap();
        let label = TOKEN_MANDATORY_LABEL {
            Label: SID_AND_ATTRIBUTES {
                Sid: sid,
                Attributes: 0x20,
            },
        };
        SetTokenInformation(
            low,
            TokenIntegrityLevel,
            &label as *const _ as *const c_void,
            (std::mem::size_of::<TOKEN_MANDATORY_LABEL>() as u32) + GetLengthSid(sid),
        )
        .unwrap();
        let mut block: Vec<u16> = Vec::new();
        for (k, v) in std::env::vars() {
            if KNOBS.contains(&k.as_str()) {
                continue;
            }
            block.extend(format!("{k}={v}").encode_utf16());
            block.push(0);
        }
        for (k, v) in &c.env {
            block.extend(format!("{k}={v}").encode_utf16());
            block.push(0);
        }
        block.push(0);
        let line = flashrail_supervisor::command_line(
            &c.supervisor(),
            &args.iter().map(|a| a.to_string()).collect::<Vec<_>>(),
        );
        let mut wide: Vec<u16> = line.encode_utf16().chain(std::iter::once(0)).collect();
        let si = STARTUPINFOW {
            cb: std::mem::size_of::<STARTUPINFOW>() as u32,
            ..Default::default()
        };
        let mut pi = PROCESS_INFORMATION::default();
        CreateProcessAsUserW(
            Some(low),
            &HSTRING::from(c.supervisor().as_os_str()),
            Some(PWSTR(wide.as_mut_ptr())),
            None,
            None,
            false,
            CREATE_UNICODE_ENVIRONMENT,
            Some(block.as_ptr() as *const c_void),
            &HSTRING::from(c.dir.as_os_str()),
            &si,
            &mut pi,
        )
        .unwrap();
        let _ = WaitForSingleObject(pi.hProcess, CAP.as_millis() as u32);
        let mut code = 0u32;
        let _ = windows::Win32::System::Threading::GetExitCodeProcess(pi.hProcess, &mut code);
        let _ = CloseHandle(pi.hProcess);
        let _ = CloseHandle(pi.hThread);
        let _ = CloseHandle(low);
        let _ = CloseHandle(token);
        code as i32
    }
}

#[test]
fn the_sixty_fifth_forward_is_dropped_while_the_window_answers() {
    let mut c = Case::new("c37").with("FLASHRAIL_FAKE_HOLD_FORWARDS", "1");
    c.start(&[]);
    c.wait_line("fake-app.log", &["app1: held id=1"], CAP);
    for i in 0..70 {
        assert_eq!(
            send_raw(
                &c,
                flashrail_supervisor::COPYDATA_ID,
                &payload(&format!("C:\\|x.exe|n{i}"))
            ),
            1,
            "send {i}"
        );
    }
    assert_eq!(
        c.count(
            "supervisor.log",
            &["the queue is full (64): the newest forward was dropped"]
        ),
        7
    );
    c.finish();
}

#[test]
fn the_test_instance_reaches_the_app_and_its_helpers() {
    let mut c = Case::new("c38").with("FLASHRAIL_FAKE_HELPERS", "tree");
    c.start(&[]);
    c.wait_line(
        "fake-app.log",
        &["app1: started", &format!("identity id={}", c.id())],
        CAP,
    );
    c.wait_line(
        "helpers.log",
        &[
            "mode=tree-child",
            &format!("FLASHRAIL_TEST_INSTANCE={}", c.env[0].1),
        ],
        CAP,
    );
    assert_ne!(c.id(), flashrail_supervisor::IDENTIFIER);
    c.finish();
}

#[test]
fn mcp_beside_a_supervisor_forwards_nothing() {
    let mut c = Case::new("c39");
    c.start(&[]);
    c.wait_line("fake-app.log", &["app1: ready"], CAP);
    assert_eq!(c.peer(&["--mcp"]), 0);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(c.count("supervisor.log", &["forward queued"]), 0);
    c.finish();
}

// ------------------------------------------------------------------ the claim

#[test]
fn an_abandoned_mutex_makes_the_waiting_peer_the_supervisor() {
    let mut c = Case::new("c40");
    let holder = Command::new(c.dir.join("flashrail-app.exe"))
        .args(["--hold-mutex", &format!("{}-sim", c.id())])
        .env("FLASHRAIL_TEST_INSTANCE", &c.env[0].1)
        .spawn()
        .unwrap();
    let holder_pid = holder.id();
    c.children.push(holder);
    c.wait_line("helpers.log", &["holding"], CAP);
    c.start(&["after-abandon"]);
    c.wait_line("peer.log", &["no window answers yet: waiting"], CAP);
    kill(holder_pid);
    c.wait_line(
        "peer.log",
        &["the supervisor left (Abandoned): this peer becomes the supervisor"],
        CAP,
    );
    c.wait_line(
        "fake-app.log",
        &["handled id=1 origin=Start", "after-abandon"],
        CAP,
    );
    c.finish();
}

// ------------------------------------------------------------------ the release order

#[test]
fn nothing_is_written_after_the_release() {
    let mut c = Case::new("c41").with("FLASHRAIL_FAKE_HELPERS", "writer");
    let sup = c.start(&[]);
    c.wait_line("fake-app.log", &["helper kind=writer pid="], CAP);
    c.wait_line("writer.log", &["write"], CAP);
    std::thread::sleep(Duration::from_millis(300));
    kill(c.app_pid(1));
    c.dismiss_notice(sup);
    assert_eq!(c.exit_of(sup, CAP), Some(1));
    let zero = c.wait_line("supervisor.log", &["gen=1: job zero reached=true"], CAP);
    let release = c.wait_line("supervisor.log", &["released the mutex"], CAP);
    let last_write = c.last_qpc("writer.log");
    assert!(
        last_write < release,
        "a write at {last_write} after the release at {release}"
    );
    assert!(
        zero < release,
        "the release at {release} before the job emptied at {zero}"
    );
    c.finish();
}

// ------------------------------------------------------------------ helpers and their jobs

#[test]
fn helpers_in_the_job_die_and_launches_live() {
    let mut c = Case::new("c42")
        .relaunching()
        .with("FLASHRAIL_FAKE_HELPERS", "tree,session,person");
    c.start(&[]);
    let tree_line = c.wait_line("fake-app.log", &["helper kind=tree pid="], CAP);
    let tree = number_after(
        &c.lines("fake-app.log")
            .into_iter()
            .find(|(q, _)| *q == tree_line)
            .unwrap()
            .1,
        "helper kind=tree pid=",
    );
    let session_line = c.wait_line("fake-app.log", &["helper kind=session pid="], CAP);
    let session = number_after(
        &c.lines("fake-app.log")
            .into_iter()
            .find(|(q, _)| *q == session_line)
            .unwrap()
            .1,
        "helper kind=session pid=",
    );
    let tg = c.wait_line("helpers.log", &["mode=tree-child grandchild pid="], CAP);
    let tree_grandchild = number_after(
        &c.lines("helpers.log")
            .into_iter()
            .find(|(q, _)| *q == tg)
            .unwrap()
            .1,
        "grandchild pid=",
    );
    let sg = c.wait_line("helpers.log", &["mode=session-child grandchild pid="], CAP);
    let session_grandchild = number_after(
        &c.lines("helpers.log")
            .into_iter()
            .find(|(q, _)| *q == sg)
            .unwrap()
            .1,
        "grandchild pid=",
    );
    c.wait_line("helpers.log", &["mode=person"], CAP);
    let record = flashrail_supervisor::AppPid::parse(&c.read("app.pid")).expect("app.pid");
    unsafe {
        let job = OpenJobObjectW(0x0004, false, &HSTRING::from(record.job.as_str()))
            .expect("the session job opens by name");
        let in_job = |pid: u32| {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).unwrap();
            let mut r = windows::core::BOOL(0);
            IsProcessInJob(h, Some(job), &mut r).unwrap();
            let _ = CloseHandle(h);
            r.as_bool()
        };
        assert!(
            in_job(tree_grandchild),
            "a tree helper's grandchild is in the session job"
        );
        assert!(
            !in_job(session_grandchild),
            "a session-only helper's grandchild left silently"
        );
        let _ = CloseHandle(job);
    }
    let person = snapshot().into_iter().find(|p| {
        *p != tree
            && *p != session
            && image(*p).is_some_and(|i| {
                i.to_lowercase()
                    .starts_with(&c.dir.to_string_lossy().to_lowercase())
            })
            && *p != c.app_pid(1)
            && *p != tree_grandchild
            && *p != session_grandchild
            && *p != c.children[0].id()
    });
    kill(c.app_pid(1));
    c.wait_line("fake-app.log", &["app2: ready"], CAP);
    c.wait_line(
        "fake-app.log",
        &["app2: old helper", &format!("pid={tree} alive=false")],
        CAP,
    );
    c.wait_line(
        "fake-app.log",
        &["app2: old helper", &format!("pid={session} alive=false")],
        CAP,
    );
    assert!(
        !alive(tree_grandchild),
        "the tree helper's grandchild died with the job"
    );
    assert!(alive(session_grandchild), "the detached grandchild lives");
    let person = person.expect("the person launch is a process under the case folder");
    assert!(alive(person), "the program launched for the person lives");
    c.finish();
}

// ------------------------------------------------------------------ orphans

#[test]
fn a_new_supervisor_waits_for_the_old_apps_quit_body() {
    let mut c = Case::new("c43")
        .with("FLASHRAIL_FAKE_QUIT_BODY_MS", "3000")
        .with("FLASHRAIL_FAKE_HELPERS", "writer");
    let a = c.start(&[]);
    c.wait_line("fake-app.log", &["app1: ready"], CAP);
    c.wait_line("writer.log", &["write"], CAP);
    c.children[a].kill().unwrap();
    c.wait_line("quit-body.log", &["write"], CAP);
    c.start(&[]);
    let started = c.wait_line("fake-app.log", &["app2: started"], CAP);
    c.wait_line("fake-app.log", &["app2: ready"], CAP);
    // The old app finished its body and left by itself: nothing ended it early.
    let old_exit = c.wait_line("fake-app.log", &["app1: exit 0"], CAP);
    assert!(
        old_exit < started,
        "the new app started at {started}, before the old app's own exit at {old_exit}"
    );
    let body = c.last_qpc("quit-body.log");
    let writes = c.last_qpc("writer.log");
    assert!(
        body < started,
        "the new app started at {started}, before the old quit body's last write at {body}"
    );
    assert!(
        writes < started,
        "the old helper wrote at {writes}, after the new app started at {started}"
    );
    c.finish();
}

#[test]
fn an_orphan_that_ignores_its_broken_pipe_is_ended_at_the_bound() {
    let mut c = Case::new("c44")
        .with("FLASHRAIL_FAKE_IGNORE_PIPE", "1")
        .with("FLASHRAIL_QUIT_BOUND_MS", "3000");
    let a = c.start(&[]);
    c.wait_line("fake-app.log", &["app1: ready"], CAP);
    let old = c.app_pid(1);
    c.children[a].kill().unwrap();
    c.wait_line("fake-app.log", &["the forward pipe broke: ignored"], CAP);
    c.start(&[]);
    c.wait_line(
        "supervisor.log",
        &[&format!(
            "the old app pid={old} did not quit within the bound: ending it"
        )],
        CAP,
    );
    c.wait_line("fake-app.log", &["app2: ready"], CAP);
    assert!(!alive(old));
    c.finish();
}

#[test]
fn an_unknown_holder_of_the_app_mutex_stops() {
    let mut c = Case::new("c45").with("FLASHRAIL_QUIT_BOUND_MS", "3000");
    let holder = Command::new(c.dir.join("flashrail-app.exe"))
        .args(["--hold-mutex", &format!("{}-app", c.id())])
        .env("FLASHRAIL_TEST_INSTANCE", &c.env[0].1)
        .spawn()
        .unwrap();
    c.children.push(holder);
    c.wait_line("helpers.log", &["holding"], CAP);
    let sup = c.start(&[]);
    c.dismiss_notice(sup);
    assert_eq!(c.exit_of(sup, CAP), Some(1));
    c.wait_line("supervisor.log", &["is not the app named in app.pid"], CAP);
    c.wait_line("supervisor.log", &["stop-notice:"], CAP);
    assert_eq!(c.count("supervisor.log", &["spawned app pid="]), 0);
    c.finish();
}

// ------------------------------------------------------------------ end-session

fn logoff(supervisor_first: bool, tag: &str) {
    let mut c = Case::new(tag).relaunching();
    let sup = c.start(&[]);
    c.wait_line("fake-app.log", &["app1: ready"], CAP);
    c.wait_line("supervisor.log", &["shutdown level=0x290"], CAP);
    let app = c.app_pid(1);
    let sup_window = unsafe {
        FindWindowW(
            &HSTRING::from(format!("{}-sic", c.id())),
            &HSTRING::from(format!("{}-siw", c.id())),
        )
    }
    .unwrap();
    let app_window = app_window(app).expect("the fake app's hidden top-level window");
    let order = if supervisor_first {
        [sup_window, app_window]
    } else {
        [app_window, sup_window]
    };
    unsafe {
        for w in order {
            SendMessageW(w, WM_QUERYENDSESSION, Some(WPARAM(0)), Some(LPARAM(0)));
        }
        for w in order {
            SendMessageW(w, WM_ENDSESSION, Some(WPARAM(1)), Some(LPARAM(0)));
        }
    }
    c.wait_line(
        "fake-app.log",
        &["quit body ran restart=false session_ending=true"],
        CAP,
    );
    assert_eq!(c.exit_of(sup, CAP), Some(0));
    c.wait_line("supervisor.log", &["the session is ending"], CAP);
    assert_eq!(c.count("supervisor.log", &["gen=2: spawned"]), 0);
    c.finish();
}

#[test]
fn logoff_reaches_both_hidden_windows_supervisor_first() {
    logoff(true, "c46");
}

#[test]
fn logoff_reaches_both_hidden_windows_app_first() {
    logoff(false, "c47");
}

#[test]
fn a_forced_restart_manager_close_starts_nothing() {
    // Deaf: the app ignores WM_ENDSESSION, as an app the Restart Manager cannot reach would, so the
    // forced close ends it by force.
    let mut c = Case::new("c48")
        .relaunching()
        .with("FLASHRAIL_FAKE_HOLD_FORWARDS", "1")
        .with("FLASHRAIL_FAKE_DEAF", "1");
    let sup = c.start(&[]);
    c.wait_line("fake-app.log", &["app1: ready"], CAP);
    assert_eq!(c.peer(&["pending-at-the-kill"]), 0);
    c.wait_line("fake-app.log", &["app1: held id=2"], CAP);
    let app = c.app_pid(1);
    unsafe {
        let mut session = 0u32;
        let mut key = vec![0u16; CCH_RM_SESSION_KEY as usize + 1];
        assert_eq!(
            RmStartSession(&mut session, Some(0), PWSTR(key.as_mut_ptr())).0,
            0
        );
        let procs = [RM_UNIQUE_PROCESS {
            dwProcessId: app,
            ProcessStartTime: creation_time(app),
        }];
        assert_eq!(RmRegisterResources(session, None, Some(&procs), None).0, 0);
        // The deaf app ignores the close; forced, it is ended after about 30 s with exit 0.
        let _ = RmShutdown(session, RmForceShutdown.0 as u32, None);
        let _ = RmEndSession(session);
    }
    assert_eq!(c.exit_of(sup, Duration::from_secs(90)), Some(0));
    c.wait_line("supervisor.log", &["gen=1: app exited code=0x0"], CAP);
    c.wait_line("supervisor.log", &["an external kill"], CAP);
    c.wait_line("supervisor.log", &["forward id=2 dropped"], CAP);
    assert_eq!(c.count("supervisor.log", &["gen=2: spawned"]), 0);
    c.finish();
}

// ------------------------------------------------------------------ the one program

#[test]
fn mcp_through_the_supervisor_echoes_and_returns_the_childs_code() {
    let c = Case::new("c49").with("FLASHRAIL_FAKE_MCP_CODE", "7");
    let mut child = c
        .command(&["--mcp"], &[])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input: Vec<u8> = (0..=255u8).cycle().take(100_000).collect();
    input.extend_from_slice(b"\r\nend\0");
    let mut stdin = child.stdin.take().unwrap();
    let sent = input.clone();
    let writer = std::thread::spawn(move || {
        stdin.write_all(&sent).unwrap();
    });
    let mut out = Vec::new();
    child.stdout.take().unwrap().read_to_end(&mut out).unwrap();
    writer.join().unwrap();
    assert_eq!(wait_child(&mut child, CAP), Some(7));
    assert!(
        out == input,
        "the bridge's output differs from its input ({} bytes against {})",
        out.len(),
        input.len()
    );
    assert!(
        !c.data.join("supervisor.log").exists(),
        "--mcp starts no supervisor"
    );
    let window = unsafe { FindWindowW(&HSTRING::from(format!("{}-sic", c.id())), PCWSTR::null()) };
    assert!(window.is_err(), "--mcp creates no window");
    c.finish();
}

#[test]
fn the_mcp_child_dies_with_the_supervisor() {
    let mut c = Case::new("c50");
    let mut child = c
        .command(&["--mcp"], &[])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let line = c.wait_line("mcp.log", &["mcp: started"], CAP);
    let text = c
        .lines("mcp.log")
        .into_iter()
        .find(|(q, _)| *q == line)
        .unwrap()
        .1;
    let bridge = number_after(&text, "pid=");
    child.kill().unwrap();
    let _ = child.wait();
    assert!(
        wait_dead(bridge, Duration::from_secs(10)),
        "the bridge outlived the supervisor"
    );
    c.children.push(child);
    c.finish();
}

// ------------------------------------------------------------------ --quit

#[test]
fn quit_with_nothing_running_exits_zero_and_starts_nothing() {
    let c = Case::new("c51");
    assert_eq!(c.peer(&["--quit"]), 0);
    assert!(!c.data.join("supervisor.log").exists());
    assert!(c.processes().is_empty());
    c.finish();
}

#[test]
fn quit_forwards_and_waits_for_flashrail_to_go() {
    let mut c = Case::new("c52");
    let sup = c.start(&[]);
    c.wait_line("fake-app.log", &["app1: ready"], CAP);
    assert_eq!(c.peer(&["--quit"]), 0);
    assert_eq!(
        c.exit_of(sup, Duration::from_secs(1)),
        Some(0),
        "Flashrail had gone when --quit returned"
    );
    c.wait_line("fake-app.log", &["handled", "--quit"], CAP);
    c.wait_line(
        "fake-app.log",
        &["quit body ran restart=false session_ending=false"],
        CAP,
    );
    c.finish();
}
