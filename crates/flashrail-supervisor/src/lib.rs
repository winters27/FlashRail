//! The contract the supervisor (`flashrail.exe`) and the app (`flashrail-app.exe`) share: who this Flashrail
//! is, the names single instance uses, the lifecycle flags, the exit codes, the pipe frames, the
//! forward queue and the supervisor's decision after each app exit.
//!
//! This crate depends on `windows` only, so the supervisor stays small: verify reads its import
//! table against an allow-list. Nothing here may use `shell32`, `ole32`, `ws2_32` or `bcrypt`.

pub mod claim;
pub mod decide;
pub mod frames;
pub mod queue;

use std::path::{Path, PathBuf};
use std::time::Duration;

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Storage::FileSystem::{
    CreateFileW, GetFinalPathNameByHandleW, FILE_FLAG_BACKUP_SEMANTICS, FILE_NAME_NORMALIZED,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Environment::ExpandEnvironmentStringsW;
use windows::Win32::System::Performance::QueryPerformanceCounter;
use windows::Win32::System::Registry::{
    RegGetValueW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_NOEXPAND, RRF_RT_REG_EXPAND_SZ,
    RRF_RT_REG_SZ,
};
use windows::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};

/// Flashrail's identifier: its data folders and its single-instance names are built from it. It
/// shares nothing with v0.4.8's `app.winters.sill`, so the two never find each other.
pub const IDENTIFIER: &str = "app.winters.flashrail";
/// The supervisor's file name: the one program Flashrail is to the outside.
pub const PROGRAM_FILE: &str = "flashrail.exe";
/// The app's file name. Named only inside this crate and in `crates/flashrail-native/Cargo.toml`.
pub const APP_PROGRAM_FILE: &str = "flashrail-app.exe";
/// The dictation worker's file name: local ONNX transcription runs in this child process.
pub const DICTATION_PROGRAM_FILE: &str = "flashrail-dictation.exe";
/// Both exes carry this; the app refuses a `Hello` that carries another one.
pub const BUILD: &str = env!("FLASHRAIL_BUILD_ID");
/// How long a quit may take: the orphan wait, the stop path's wait and the app's
/// watchdog. The larger of twice the slowest quit measured on the release pair (825 ms of 20
/// `--quit`s, 811 ms of 20 ends after the supervisor went, `scripts/measure-native.ps1`) and the
/// quit body's own deadlines (the brain's shutdown bound, 2 s, and the link's, 1 s) plus 2 s.
/// flashrail-native checks it against those deadlines.
pub const QUIT_BOUND: Duration = Duration::from_secs(5);
/// How long a peer waits while the mutex is held and no window answers, counted only between its
/// sends. An answer of 2 (the supervisor is closing) starts it again from zero.
pub const PEER_BUDGET: Duration = Duration::from_secs(2);
/// How long after `quit_bound` a supervisor that is answering 2 may take to release the mutex: the
/// app's quit bound, then the pipe end, the job's emptying and the pipe threads, about 8.5 s more.
/// A peer that is still answered 2, or still finds the mutex held, past the quit bound plus this
/// gives up.
pub const CLOSING_GRACE: Duration = Duration::from_secs(10);
/// After an app exit, how long the supervisor waits for the acknowledgement pipe to end.
pub const PIPE_END_BOUND: Duration = Duration::from_secs(1);
/// How long the supervisor waits for a job's active count to reach 0.
pub const JOB_ZERO_BOUND: Duration = Duration::from_secs(5);
/// How long the app waits for `Hello`.
pub const HELLO_BOUND: Duration = Duration::from_secs(2);
/// Each pipe's buffer, both ways.
pub const PIPE_BUFFER: u32 = 4096;
/// Forwards the supervisor holds at most; the newest is dropped and logged past it.
pub const QUEUE_CAP: usize = 64;
/// The largest forward the window accepts, terminator included.
pub const MAX_PAYLOAD: usize = 256 * 1024;
/// `COPYDATASTRUCT::dwData` of a forward, as v0.4.8's single-instance plugin sends it.
pub const COPYDATA_ID: usize = 1542;
/// The shutdown level the supervisor asks for: above the app's default 0x280, so Windows tells the
/// supervisor first.
pub const SHUTDOWN_LEVEL: u32 = 0x290;

/// The lifecycle flags, in one list both exes and the forward filter read.
pub mod flags {
    pub const APP: &str = "--app";
    pub const RESTARTED: &str = "--restarted";
    pub const RESTARTED_AFTER_CRASH: &str = "--restarted-after-crash";
    /// The flags a forward is dropped for when they are all it carries.
    pub const LIFECYCLE: [&str; 3] = [APP, RESTARTED, RESTARTED_AFTER_CRASH];
    /// Not a lifecycle flag: the supervisor's step 0, and the app's MCP bridge.
    pub const MCP: &str = "--mcp";
    /// Not a lifecycle flag: quit a running Flashrail and wait for it to go.
    pub const QUIT: &str = "--quit";
    /// Not a lifecycle flag: a running Flashrail writes its memory readout to its log.
    pub const MEMORY: &str = "--memory";

    /// The flag a command line is answered for before the claim, so it never starts a
    /// Flashrail: `--quit` first, then `--memory`.
    pub fn before_the_claim(args: &[String]) -> Option<&'static str> {
        [QUIT, MEMORY]
            .into_iter()
            .find(|flag| args.iter().skip(1).any(|a| a == flag))
    }
}

/// The app's exit codes. Every code but `QUIT` and `RESTART` is abnormal.
pub mod code {
    pub const QUIT: u32 = 0;
    /// A refused start: a bad handle, another build, a held app mutex.
    pub const REFUSED: u32 = 1;
    pub const RESTART: u32 = 75;
    /// A caught UI panic: the app ran its shutdown and wants a fresh process.
    pub const RESTART_AFTER_PANIC: u32 = 76;
    /// The panic hook and `main`'s guard.
    pub const PANIC: u32 = 101;
    pub fn is_abnormal(code: u32) -> bool {
        code != QUIT && code != RESTART
    }
}

/// Where this exe lives decides what it may do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Install {
    /// The installer's folder, `%LOCALAPPDATA%\Programs\FlashRail`, or `%ProgramFiles%\Flashrail`.
    /// Never `%LOCALAPPDATA%\FlashRail`: the recorder keeps unfinished recordings there.
    Shipped,
    /// `%LOCALAPPDATA%\FlashrailNative`, where `npm run native:dev-install` copies both exes.
    DevInstall,
    /// Anywhere else: a build in `target`, a test's copy.
    Development,
}

impl Install {
    /// Shipped and the dev install count as installed for relaunch and the threshold variables
    /// alike; test variables are honoured only in `Development`.
    pub fn installed(self) -> bool {
        !matches!(self, Install::Development)
    }
}

/// Who this Flashrail is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub install: Install,
    /// `app.winters.flashrail`, or `app.winters.flashrail.test-<name>` under `FLASHRAIL_TEST_INSTANCE`.
    pub id: String,
    pub data_dir: PathBuf,
    pub test_instance: bool,
}

impl Identity {
    pub fn mutex_name(&self) -> String {
        format!("{}-sim", self.id)
    }
    pub fn class_name(&self) -> String {
        format!("{}-sic", self.id)
    }
    pub fn window_title(&self) -> String {
        format!("{}-siw", self.id)
    }
    pub fn app_mutex_name(&self) -> String {
        format!("{}-app", self.id)
    }
    pub fn session_job_prefix(&self) -> String {
        format!("{}-sij-", self.id)
    }
    pub fn log_path(&self) -> PathBuf {
        self.data_dir.join("supervisor.log")
    }
    pub fn peer_log_path(&self) -> PathBuf {
        self.data_dir.join("peer.log")
    }
    pub fn last_exit_path(&self) -> PathBuf {
        self.data_dir.join("last-exit")
    }
    pub fn app_pid_path(&self) -> PathBuf {
        self.data_dir.join("app.pid")
    }
}

/// The folders `identity` compares with, read from the registry so nothing loads `shell32` or
/// `ole32`.
#[derive(Clone, Debug, Default)]
pub struct Folders {
    /// `AppData` of `HKCU\...\Explorer\User Shell Folders`, expanded.
    pub roaming: Option<PathBuf>,
    /// `Local AppData` of the same key, expanded.
    pub local: Option<PathBuf>,
    /// `ProgramFilesDir` of `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion`.
    pub program_files: Option<PathBuf>,
    /// The system temp folder, for a test instance with no data folder named.
    pub temp: PathBuf,
}

/// Who the running exe is. Reads the registry and the exe's final path; no COM, no log, no window.
pub fn identity() -> Identity {
    let folders = Folders {
        roaming: shell_folder("AppData"),
        local: shell_folder("Local AppData"),
        program_files: reg_string(
            HKEY_LOCAL_MACHINE,
            "SOFTWARE\\Microsoft\\Windows\\CurrentVersion",
            "ProgramFilesDir",
        )
        .map(PathBuf::from),
        temp: std::env::temp_dir(),
    };
    let exe_dir = final_path(&running_exe()).and_then(|p| p.parent().map(Path::to_path_buf));
    let candidates = Candidates::from_folders(&folders);
    identity_from(exe_dir.as_deref(), &candidates, &folders, &|k| {
        std::env::var(k).ok()
    })
}

/// Why a development copy must not start: the variable the app was named by before it was
/// renamed is set and its replacement is not, so a scripted run would go on to use the person's
/// own data folder and not its test instance, with nothing to say so. An installed copy never
/// read it, so it is not asked.
pub fn retired_variables(
    install: Install,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<(), String> {
    if install.installed() {
        return Ok(());
    }
    if env("SILL_TEST_INSTANCE").is_some() && env("FLASHRAIL_TEST_INSTANCE").is_none() {
        return Err(
            "SILL_TEST_INSTANCE is no longer read: set FLASHRAIL_TEST_INSTANCE (a name, or \
             name;folder) to start a test instance"
                .to_string(),
        );
    }
    Ok(())
}

/// The install folders, each normalised through its final path when it exists.
#[derive(Clone, Debug, Default)]
pub struct Candidates {
    pub shipped: Vec<String>,
    pub dev_install: Vec<String>,
}

impl Candidates {
    pub fn from_folders(f: &Folders) -> Candidates {
        let norm = |p: PathBuf| normalise(&final_path(&p).unwrap_or(p));
        let mut shipped = Vec::new();
        let mut dev_install = Vec::new();
        if let Some(local) = &f.local {
            shipped.push(norm(local.join("Programs").join("FlashRail")));
            dev_install.push(norm(local.join("FlashrailNative")));
        }
        if let Some(pf) = &f.program_files {
            shipped.push(norm(pf.join("Flashrail")));
        }
        Candidates {
            shipped,
            dev_install,
        }
    }
}

/// The pure half of `identity`, so the install kind and the test instance are unit-tested.
pub fn identity_from(
    exe_dir: Option<&Path>,
    candidates: &Candidates,
    folders: &Folders,
    env: &dyn Fn(&str) -> Option<String>,
) -> Identity {
    let here = exe_dir.map(normalise);
    let install = match &here {
        Some(h) if candidates.shipped.iter().any(|c| c == h) => Install::Shipped,
        Some(h) if candidates.dev_install.iter().any(|c| c == h) => Install::DevInstall,
        _ => Install::Development,
    };
    let roaming = folders
        .roaming
        .clone()
        .unwrap_or_else(|| folders.temp.clone());
    let real = Identity {
        install,
        id: IDENTIFIER.to_string(),
        data_dir: roaming.join(IDENTIFIER),
        test_instance: false,
    };
    if install.installed() {
        return real;
    }
    let Some(value) = env("FLASHRAIL_TEST_INSTANCE") else {
        return real;
    };
    let (name, folder) = match value.split_once(';') {
        Some((n, f)) => (n.to_string(), Some(PathBuf::from(f))),
        None => (value.clone(), None),
    };
    let valid = !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.' || c == '_');
    if !valid {
        return real;
    }
    let data_dir = match folder {
        Some(f) if f.is_absolute() => f,
        _ => folders.temp.join(format!("flashrail-test-{name}")),
    };
    Identity {
        install,
        id: format!("{IDENTIFIER}.test-{name}"),
        data_dir,
        test_instance: true,
    }
}

/// The supervisor beside the running exe: what autostart, shortcuts, MCP configs and automation
/// tasks name.
pub fn program() -> PathBuf {
    program_beside(&running_exe())
}

/// The app beside the running exe. Used only inside this crate's supervisor.
pub fn app_program() -> PathBuf {
    app_program_beside(&running_exe())
}

/// The dictation worker beside the running exe.
pub fn dictation_program() -> PathBuf {
    dictation_program_beside(&running_exe())
}

/// `program()` for a given exe path, so a test needs no real exe.
pub fn program_beside(exe: &Path) -> PathBuf {
    exe.with_file_name(PROGRAM_FILE)
}

/// `app_program()` for a given exe path, so a test needs no real exe.
pub fn app_program_beside(exe: &Path) -> PathBuf {
    exe.with_file_name(APP_PROGRAM_FILE)
}

/// `dictation_program()` for a given exe path, so a test needs no real exe.
pub fn dictation_program_beside(exe: &Path) -> PathBuf {
    exe.with_file_name(DICTATION_PROGRAM_FILE)
}

/// The running exe. The only `current_exe(` outside test code.
fn running_exe() -> PathBuf {
    std::env::current_exe().unwrap_or_default()
}

/// Ends this process with `code` and runs no DLL detach. Callers close their log first.
pub fn self_exit(code: u32) -> ! {
    unsafe {
        let _ = TerminateProcess(GetCurrentProcess(), code);
    }
    loop {
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// A Win32 failure as text, by its code only. Never format a `windows::core::Error` with `{}` or
/// `{:?}` in this crate: its message reads the thread's error object as a `BSTR`, which imports
/// `oleaut32` into the supervisor, off its import allow-list (measured with `dumpbin /imports`).
pub fn hresult(e: &windows::core::Error) -> String {
    format!("HRESULT {:#010x}", e.code().0 as u32)
}

/// The performance counter, comparable across processes on one machine: every log line of both
/// exes and the tests' helpers carries it, so tests assert order from the lines.
pub fn qpc() -> i64 {
    let mut v = 0i64;
    unsafe {
        let _ = QueryPerformanceCounter(&mut v);
    }
    v
}

/// One log line: `qpc=<ticks> pid=<pid> <tag>: <message>` and a newline.
pub fn log_line(tag: &str, message: &str) -> String {
    format!(
        "qpc={} pid={} {}: {}\n",
        qpc(),
        std::process::id(),
        tag,
        message.replace('\n', " ")
    )
}

/// `path`'s final form for comparison: `\\?\` dropped, no trailing separator, lower case.
pub fn normalise(path: &Path) -> String {
    let s = path.to_string_lossy();
    let s = if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        s.to_string()
    };
    s.trim_end_matches('\\').to_lowercase()
}

/// The final path of an existing file or folder (junctions and short names resolved).
pub fn final_path(path: &Path) -> Option<PathBuf> {
    unsafe {
        let h = CreateFileW(
            &HSTRING::from(path.as_os_str()),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            None,
        )
        .ok()?;
        let mut buf = vec![0u16; 1024];
        let mut n = GetFinalPathNameByHandleW(h, &mut buf, FILE_NAME_NORMALIZED) as usize;
        if n > buf.len() {
            buf = vec![0u16; n + 1];
            n = GetFinalPathNameByHandleW(h, &mut buf, FILE_NAME_NORMALIZED) as usize;
        }
        let _ = CloseHandle(h);
        if n == 0 || n > buf.len() {
            return None;
        }
        Some(PathBuf::from(String::from_utf16_lossy(&buf[..n])))
    }
}

fn shell_folder(value: &str) -> Option<PathBuf> {
    reg_string(
        HKEY_CURRENT_USER,
        "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\User Shell Folders",
        value,
    )
    .map(|raw| PathBuf::from(expand(&raw)))
}

fn reg_string(root: HKEY, key: &str, value: &str) -> Option<String> {
    let key = HSTRING::from(key);
    let value = HSTRING::from(value);
    let (key, value) = (PCWSTR(key.as_ptr()), PCWSTR(value.as_ptr()));
    unsafe {
        let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND;
        let mut size = 0u32;
        if RegGetValueW(root, key, value, flags, None, None, Some(&mut size)).is_err() || size < 2 {
            return None;
        }
        let mut buf = vec![0u16; size as usize / 2 + 1];
        let mut size = (buf.len() * 2) as u32;
        if RegGetValueW(
            root,
            key,
            value,
            flags,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut size),
        )
        .is_err()
        {
            return None;
        }
        let n = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..n]))
    }
}

fn expand(raw: &str) -> String {
    unsafe {
        let src = HSTRING::from(raw);
        let need = ExpandEnvironmentStringsW(&src, None) as usize;
        if need == 0 {
            return raw.to_string();
        }
        let mut buf = vec![0u16; need];
        let n = ExpandEnvironmentStringsW(&src, Some(&mut buf)) as usize;
        if n == 0 || n > buf.len() {
            return raw.to_string();
        }
        String::from_utf16_lossy(&buf[..n.saturating_sub(1)])
    }
}

/// `app.pid`: the app's pid, its creation time and its session job's name, one line, written by the
/// app through a temporary file and a rename, deleted by the supervisor once that app's job is
/// empty.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppPid {
    pub pid: u32,
    /// The creation time as a FILETIME value (100 ns ticks since 1601).
    pub created: u64,
    pub job: String,
}

impl AppPid {
    pub fn to_line(&self) -> String {
        format!(
            "pid={}; created={}; job={}\n",
            self.pid, self.created, self.job
        )
    }
    pub fn parse(text: &str) -> Option<AppPid> {
        let mut pid = None;
        let mut created = None;
        let mut job = None;
        for part in text.trim().split("; ") {
            match part.split_once('=') {
                Some(("pid", v)) => pid = v.parse().ok(),
                Some(("created", v)) => created = v.parse().ok(),
                Some(("job", v)) if !v.is_empty() => job = Some(v.to_string()),
                _ => return None,
            }
        }
        Some(AppPid {
            pid: pid?,
            created: created?,
            job: job?,
        })
    }
}

/// The supervisor's thresholds and test-only knobs, resolved once and logged in one line when it
/// starts. Every override is honoured only in `Development`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thresholds {
    /// Relaunch at all: installed, or `FLASHRAIL_RESTART_ON_CRASH=1` in a development copy.
    pub gate: bool,
    /// An abnormal exit sooner than this after the spawn stops instead (60 s).
    pub min_uptime: Duration,
    /// Two counted relaunches inside this window stop the third (10 minutes).
    pub window: Duration,
    pub quit_bound: Duration,
    /// `FLASHRAIL_TEST_PAUSE_BEFORE_SEND_MS`: a peer's pause between finding the window and sending.
    pub pause_before_send: Duration,
    /// `FLASHRAIL_TEST_PAUSE_IN_COPYDATA_MS`: the window procedure's pause before it answers.
    pub pause_in_copydata: Duration,
    /// `FLASHRAIL_TEST_PAUSE_JOB_WAIT_MS`: a pause before an exited app's job is ended.
    pub pause_job_wait: Duration,
    /// `FLASHRAIL_TEST_PAUSE_AT_EXIT_MS`: a pause between closing the window and the release.
    pub pause_at_exit: Duration,
    /// `FLASHRAIL_TEST_PANIC`: `site:count` pairs, sites `wndproc`, `relay`, `acks`, `main`, and
    /// `acks-spawn`, a failure rather than a panic: the acks thread is taken as not created.
    pub panics: String,
    /// `FLASHRAIL_TEST_NO_FORWARD_WINDOW=1`: the forward window is not created, as if that failed.
    pub no_forward_window: bool,
}

impl Thresholds {
    pub fn resolve(install: Install, env: &dyn Fn(&str) -> Option<String>) -> Thresholds {
        let dev = !install.installed();
        let ms = |name: &str, default: u64| -> Duration {
            let v = if dev {
                env(name).and_then(|v| v.trim().parse::<u64>().ok())
            } else {
                None
            };
            Duration::from_millis(v.unwrap_or(default))
        };
        Thresholds {
            gate: install.installed() || env("FLASHRAIL_RESTART_ON_CRASH").as_deref() == Some("1"),
            min_uptime: ms("FLASHRAIL_CRASH_MIN_UPTIME_MS", 60_000),
            window: ms("FLASHRAIL_RELAUNCH_WINDOW_MS", 600_000),
            quit_bound: ms("FLASHRAIL_QUIT_BOUND_MS", QUIT_BOUND.as_millis() as u64),
            pause_before_send: ms("FLASHRAIL_TEST_PAUSE_BEFORE_SEND_MS", 0),
            pause_in_copydata: ms("FLASHRAIL_TEST_PAUSE_IN_COPYDATA_MS", 0),
            pause_job_wait: ms("FLASHRAIL_TEST_PAUSE_JOB_WAIT_MS", 0),
            pause_at_exit: ms("FLASHRAIL_TEST_PAUSE_AT_EXIT_MS", 0),
            panics: if dev {
                env("FLASHRAIL_TEST_PANIC").unwrap_or_default()
            } else {
                String::new()
            },
            no_forward_window: dev && env("FLASHRAIL_TEST_NO_FORWARD_WINDOW").as_deref() == Some("1"),
        }
    }

    /// The line the supervisor logs at start.
    pub fn line(&self) -> String {
        format!(
            "thresholds gate={} min_uptime_ms={} window_ms={} quit_bound_ms={} pause_before_send_ms={} pause_in_copydata_ms={} pause_job_wait_ms={} pause_at_exit_ms={} no_forward_window={} panics={:?}",
            self.gate,
            self.min_uptime.as_millis(),
            self.window.as_millis(),
            self.quit_bound.as_millis(),
            self.pause_before_send.as_millis(),
            self.pause_in_copydata.as_millis(),
            self.pause_job_wait.as_millis(),
            self.pause_at_exit.as_millis(),
            self.no_forward_window,
            self.panics
        )
    }
}

/// One argument quoted for a command line by the rules `CommandLineToArgvW` and the CRT parse with,
/// so a spawned exe's `std::env::args` gives back exactly `arg`.
pub fn quote_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '\n', '\u{b}', '"']) {
        return arg.to_string();
    }
    let mut out = String::from('"');
    let mut backslashes = 0usize;
    for c in arg.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                out.extend(std::iter::repeat('\\').take(backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.extend(std::iter::repeat('\\').take(backslashes));
                out.push(c);
                backslashes = 0;
            }
        }
    }
    out.extend(std::iter::repeat('\\').take(backslashes * 2));
    out.push('"');
    out
}

/// A whole command line: the program quoted, then each argument.
pub fn command_line(program: &Path, args: &[String]) -> String {
    let mut line = quote_arg(&program.to_string_lossy());
    for a in args {
        line.push(' ');
        line.push_str(&quote_arg(a));
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folders() -> Folders {
        Folders {
            roaming: Some(PathBuf::from(r"C:\Users\x\AppData\Roaming")),
            local: Some(PathBuf::from(r"C:\Users\x\AppData\Local")),
            program_files: Some(PathBuf::from(r"C:\Program Files")),
            temp: PathBuf::from(r"C:\Temp"),
        }
    }
    fn candidates() -> Candidates {
        Candidates {
            shipped: vec![
                r"c:\users\x\appdata\local\programs\flashrail".into(),
                r"c:\program files\flashrail".into(),
            ],
            dev_install: vec![r"c:\users\x\appdata\local\flashrailnative".into()],
        }
    }
    fn env_of(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |k| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| v.to_string())
        }
    }

    #[test]
    fn program_names_the_supervisor_beside_the_app() {
        let exe = Path::new(r"C:\Program Files\Flashrail\flashrail-app.exe");
        assert_eq!(
            program_beside(exe),
            Path::new(r"C:\Program Files\Flashrail\flashrail.exe")
        );
        assert_eq!(
            app_program_beside(exe),
            Path::new(r"C:\Program Files\Flashrail\flashrail-app.exe")
        );
        assert_eq!(
            dictation_program_beside(exe),
            Path::new(r"C:\Program Files\Flashrail\flashrail-dictation.exe")
        );
        let sup = Path::new(r"D:\x\flashrail.exe");
        assert_eq!(program_beside(sup), sup);
        assert_eq!(app_program_beside(sup), Path::new(r"D:\x\flashrail-app.exe"));
        assert_eq!(
            dictation_program_beside(sup),
            Path::new(r"D:\x\flashrail-dictation.exe")
        );
    }

    #[test]
    fn install_kind_comes_from_the_folder_case_insensitively() {
        let f = folders();
        let c = candidates();
        let none = |_: &str| None;
        let id = |p: &str| identity_from(Some(Path::new(p)), &c, &f, &none).install;
        assert_eq!(
            id(r"\\?\C:\Users\X\AppData\Local\Programs\FlashRail"),
            Install::Shipped
        );
        assert_eq!(
            id(r"C:\Users\x\AppData\Local\FlashRail"),
            Install::Development
        );
        assert_eq!(id(r"C:\PROGRAM FILES\Flashrail\"), Install::Shipped);
        assert_eq!(
            id(r"C:\Users\x\AppData\Local\FlashrailNative"),
            Install::DevInstall
        );
        assert_eq!(id(r"C:\Sill\target\debug"), Install::Development);
        assert_eq!(
            identity_from(None, &c, &f, &none).install,
            Install::Development
        );
    }

    #[test]
    fn the_shipped_folders_are_the_ones_the_installer_writes() {
        let nowhere = Folders {
            local: Some(PathBuf::from(r"Q:\x\Local")),
            program_files: Some(PathBuf::from(r"Q:\Programs")),
            ..folders()
        };
        assert_eq!(
            Candidates::from_folders(&nowhere).shipped,
            [r"q:\x\local\programs\flashrail", r"q:\programs\flashrail"]
        );
    }

    #[test]
    fn the_real_identity_uses_v048s_names_and_roaming_folder() {
        let id = identity_from(
            Some(Path::new(r"C:\Sill\target\debug")),
            &candidates(),
            &folders(),
            &|_| None,
        );
        assert_eq!(id.id, "app.winters.flashrail");
        assert_eq!(id.mutex_name(), "app.winters.flashrail-sim");
        assert_eq!(id.class_name(), "app.winters.flashrail-sic");
        assert_eq!(id.window_title(), "app.winters.flashrail-siw");
        assert_eq!(id.app_mutex_name(), "app.winters.flashrail-app");
        assert_eq!(
            id.data_dir,
            Path::new(r"C:\Users\x\AppData\Roaming\app.winters.flashrail")
        );
        assert!(!id.test_instance);
    }

    #[test]
    fn a_test_instance_is_honoured_only_in_a_development_copy() {
        let env = env_of(&[("FLASHRAIL_TEST_INSTANCE", r"case-1;D:\t\data")]);
        let dev = identity_from(Some(Path::new(r"C:\t")), &candidates(), &folders(), &env);
        assert_eq!(dev.id, "app.winters.flashrail.test-case-1");
        assert_eq!(dev.data_dir, Path::new(r"D:\t\data"));
        assert!(dev.test_instance);
        let shipped = identity_from(
            Some(Path::new(r"C:\Program Files\Flashrail")),
            &candidates(),
            &folders(),
            &env,
        );
        assert_eq!(shipped.id, "app.winters.flashrail");
        let dev_install = identity_from(
            Some(Path::new(r"C:\Users\x\AppData\Local\FlashrailNative")),
            &candidates(),
            &folders(),
            &env,
        );
        assert_eq!(dev_install.id, "app.winters.flashrail");
        let bad = env_of(&[("FLASHRAIL_TEST_INSTANCE", "no spaces allowed")]);
        assert_eq!(
            identity_from(None, &candidates(), &folders(), &bad).id,
            "app.winters.flashrail"
        );
        let bare = env_of(&[("FLASHRAIL_TEST_INSTANCE", "x")]);
        assert_eq!(
            identity_from(None, &candidates(), &folders(), &bare).data_dir,
            Path::new(r"C:\Temp\flashrail-test-x")
        );
    }

    /// The test instance's old name set alone is refused in a development copy, naming the new
    /// one, and silently honoured nowhere: with the new name set too, or in an installed copy,
    /// nothing is said.
    #[test]
    fn the_old_test_instance_variable_alone_refuses_a_development_start() {
        let old = env_of(&[("SILL_TEST_INSTANCE", "case-1")]);
        let both = env_of(&[
            ("SILL_TEST_INSTANCE", "case-1"),
            ("FLASHRAIL_TEST_INSTANCE", "case-1"),
        ]);
        let new = env_of(&[("FLASHRAIL_TEST_INSTANCE", "case-1")]);
        let why = retired_variables(Install::Development, &old).expect_err("refused");
        assert!(why.contains("FLASHRAIL_TEST_INSTANCE"), "{why}");
        assert!(why.contains("SILL_TEST_INSTANCE"), "{why}");
        assert_eq!(retired_variables(Install::DevInstall, &old), Ok(()));
        assert_eq!(retired_variables(Install::Shipped, &old), Ok(()));
        assert_eq!(retired_variables(Install::Development, &both), Ok(()));
        assert_eq!(retired_variables(Install::Development, &new), Ok(()));
        assert_eq!(retired_variables(Install::Development, &env_of(&[])), Ok(()));
    }

    #[test]
    fn thresholds_take_overrides_only_in_development() {
        let env = env_of(&[
            ("FLASHRAIL_CRASH_MIN_UPTIME_MS", "20"),
            ("FLASHRAIL_RELAUNCH_WINDOW_MS", "30"),
            ("FLASHRAIL_RESTART_ON_CRASH", "1"),
            ("FLASHRAIL_TEST_PANIC", "relay:1"),
            ("FLASHRAIL_TEST_NO_FORWARD_WINDOW", "1"),
        ]);
        let dev = Thresholds::resolve(Install::Development, &env);
        assert!(dev.gate);
        assert_eq!(dev.min_uptime, Duration::from_millis(20));
        assert_eq!(dev.window, Duration::from_millis(30));
        assert_eq!(dev.panics, "relay:1");
        assert!(dev.no_forward_window);
        let shipped = Thresholds::resolve(Install::Shipped, &env);
        assert!(shipped.gate);
        assert_eq!(shipped.min_uptime, Duration::from_secs(60));
        assert_eq!(shipped.window, Duration::from_secs(600));
        assert_eq!(shipped.quit_bound, QUIT_BOUND);
        assert_eq!(shipped.panics, "");
        assert!(!shipped.no_forward_window);
        let dev_install = Thresholds::resolve(Install::DevInstall, &env);
        assert!(dev_install.gate);
        assert_eq!(dev_install.min_uptime, Duration::from_secs(60));
        assert_eq!(dev_install.window, Duration::from_secs(600));
        assert_eq!(dev_install.panics, "");
        assert!(!dev_install.no_forward_window);
        let plain = Thresholds::resolve(Install::Development, &|_| None);
        assert!(!plain.gate);
        assert_eq!(plain.min_uptime, Duration::from_secs(60));
        assert!(plain.line().starts_with(
            "thresholds gate=false min_uptime_ms=60000 window_ms=600000 quit_bound_ms=5000"
        ));
    }

    #[test]
    fn app_pid_round_trips_and_refuses_junk() {
        let p = AppPid {
            pid: 42,
            created: 133_000_000_000_000_000,
            job: "app.winters.flashrail-sij-1-ab".into(),
        };
        assert_eq!(AppPid::parse(&p.to_line()), Some(p));
        assert_eq!(AppPid::parse("pid=1; created=2"), None);
        assert_eq!(AppPid::parse("pid=x; created=2; job=j"), None);
        assert_eq!(AppPid::parse(""), None);
    }

    #[test]
    fn quoting_survives_the_crt_parse() {
        assert_eq!(quote_arg("plain"), "plain");
        assert_eq!(quote_arg(""), "\"\"");
        assert_eq!(quote_arg("a b"), "\"a b\"");
        assert_eq!(quote_arg(r#"say "hi""#), r#""say \"hi\"""#);
        assert_eq!(quote_arg(r"C:\dir with space\"), r#""C:\dir with space\\""#);
        assert_eq!(quote_arg(r"a\\b"), r"a\\b");
        assert_eq!(
            command_line(Path::new(r"C:\a b\x.exe"), &["--app".into(), "1".into()]),
            r#""C:\a b\x.exe" --app 1"#
        );
    }

    #[test]
    fn only_quit_and_restart_are_normal() {
        assert!(!code::is_abnormal(0));
        assert!(!code::is_abnormal(75));
        for c in [1, 76, 101, 0xC000_0005, 0xC000_0409, 0xC000_00FD] {
            assert!(code::is_abnormal(c));
        }
    }
}
