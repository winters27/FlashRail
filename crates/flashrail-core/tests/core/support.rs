//! A core built on the fakes, in a folder of its own.

use std::path::Path;
use std::sync::Arc;

use flashrail_core::core::{Config, Core};
use flashrail_core::paths::{Install, Paths};
use flashrail_core::platform::FakePlatform;
use flashrail_core::presenter::FakeShell;
use flashrail_core::startup::FakeStartup;

/// What a case gets: the core and the fakes it was built on.
pub struct Built {
    pub core: &'static Core,
    pub shell: Arc<FakeShell>,
    pub platform: Arc<FakePlatform>,
    pub startup: Arc<FakeStartup>,
    /// What sets a display's mode: a recording stand-in on a 2560 x 1440 at 144 Hz display, so
    /// no case changes this machine's screen (m7).
    pub displays: Arc<flashrail_core::displays::Recording>,
}

/// A development core whose data folder is `data`, reading resources from the repository.
pub fn core_in(data: &Path) -> Built {
    core_with(data, Install::Development, FakeStartup::new())
}

/// A core of the install kind `install` whose data folder is `data`, started through `startup`.
pub fn core_with(data: &Path, install: Install, startup: FakeStartup) -> Built {
    let shell = Arc::new(FakeShell::new());
    let platform = Arc::new(FakePlatform::new());
    let startup = Arc::new(startup);
    let paths = Paths::new(
        data.to_path_buf(),
        install,
        data,
        &flashrail_core::paths::workspace_root(),
    );
    let core = Core::build(
        Config {
            paths,
            startup: startup.clone(),
        },
        shell.clone(),
        platform.clone(),
    )
    .expect("a core builds on the fakes");
    // No path this core takes puts the real keyboard hook on the machine (W1b m1); the hook's
    // own cases clear it on their core.
    core.expander.forbid_real_hook(true);
    let displays = Arc::new(flashrail_core::displays::Recording::new(2560, 1440, 144));
    core.displays.replace(displays.clone());
    BUILT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((data.to_path_buf(), core));
    Built {
        core,
        shell,
        platform,
        startup,
        displays,
    }
}

/// The core's preferences with everything the keyboard hook serves switched off (M5): no open
/// binding (so no Windows-key tap and no summon chord), no other global key, no binding, no
/// snippet expansion, no double tap, no hyper key. A save of these takes the hook out, so a case
/// never puts a hook on this machine that masks the person's Windows key or takes a chord.
///
/// Every case that saves preferences starts from these (`verify-source` holds every test that
/// calls `set_preferences` to name this).
pub fn quiet_prefs(core: &'static Core) -> flashrail_core::preferences::Preferences {
    let mut prefs = core
        .threads
        .handle()
        .block_on(async { core.prefs.inner.lock().await.clone() });
    prefs.hotkey.open.clear();
    prefs.hotkey.switcher.clear();
    prefs.hotkey.capture.clear();
    prefs.hotkey.capture_screen.clear();
    prefs.bindings.clear();
    prefs.snippets.expand_keywords = false;
    prefs.taps.modifier = None;
    prefs.hyper.key = None;
    prefs
}

/// A preferences file with everything the keyboard hook serves switched off, as
/// [`quiet_prefs`] holds them, for a case that writes the file before its core is built.
pub const QUIET_PREFS_JSON: &str = r#"{
    "hotkey": { "open": [], "switcher": "", "capture": "", "captureScreen": "" },
    "snippets": { "expandKeywords": false },
    "taps": { "modifier": null },
    "hyper": { "key": null }
}"#;

/// The fake shell's UI-thread jobs and dismissals carried out on a thread of
/// their own while this is held, as a presenter's drain would; for a case
/// whose brain call waits for the launcher to be put away.
pub struct Presenting {
    stop: Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

pub fn presenting(shell: &Arc<FakeShell>) -> Presenting {
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (until, shell) = (stop.clone(), shell.clone());
    let thread = std::thread::spawn(move || {
        while !until.load(std::sync::atomic::Ordering::SeqCst) {
            shell.run_pending();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    });
    Presenting {
        stop,
        thread: Some(thread),
    }
}

impl Drop for Presenting {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// A case's data folder: when the case ends, every core built in it is shut down, which lets
/// go of the databases it holds open, and the folder is removed. A folder that cannot be
/// removed fails the case that made it, naming what is left in it.
pub struct DataDir(Option<tempfile::TempDir>);

impl DataDir {
    pub fn path(&self) -> &Path {
        self.0
            .as_ref()
            .expect("the folder until the case ends")
            .path()
    }
}

impl Drop for DataDir {
    fn drop(&mut self) {
        let Some(dir) = self.0.take() else {
            return;
        };
        let path = dir.path().to_path_buf();
        for core in built_in(&path) {
            core.shutdown();
        }
        if let Err(why) = dir.close() {
            let left: Vec<String> = walkdir(&path)
                .into_iter()
                .map(|file| file.display().to_string())
                .collect();
            if !std::thread::panicking() {
                panic!(
                    "the case left its data folder {}: {why}; in it: {left:?}",
                    path.display()
                );
            }
        }
    }
}

/// Every file under `path`.
fn walkdir(path: &Path) -> Vec<std::path::PathBuf> {
    let mut files = Vec::new();
    let mut folders = vec![path.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                folders.push(entry.path());
            } else {
                files.push(entry.path());
            }
        }
    }
    files
}

/// The cores built so far whose data folder is not yet removed, with their folders.
static BUILT: std::sync::Mutex<Vec<(std::path::PathBuf, &'static Core)>> =
    std::sync::Mutex::new(Vec::new());

/// Takes out the cores built in `folder` or under it.
fn built_in(folder: &Path) -> Vec<&'static Core> {
    let mut built = BUILT.lock().unwrap_or_else(|e| e.into_inner());
    let (inside, others): (Vec<_>, Vec<_>) = built
        .drain(..)
        .partition(|(data, _)| data.starts_with(folder));
    *built = others;
    inside.into_iter().map(|(_, core)| core).collect()
}

/// A data folder of its own for one case, under the target folder.
///
/// Under `target` so a run that is killed leaves its folders with the build
/// output; each run first removes the folders earlier runs left, passing over
/// any touched in the last ten minutes, which another run may still have open.
pub fn data_dir() -> DataDir {
    static SWEPT: std::sync::Once = std::sync::Once::new();
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("core-data");
    SWEPT.call_once(|| {
        let Ok(entries) = std::fs::read_dir(&root) else {
            return;
        };
        for entry in entries.flatten() {
            let old = entry
                .metadata()
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|at| at.elapsed().ok())
                .is_some_and(|age| age > std::time::Duration::from_secs(600));
            if old {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    });
    std::fs::create_dir_all(&root).expect("the data folders' parent");
    DataDir(Some(
        tempfile::Builder::new()
            .prefix("core-")
            .tempdir_in(&root)
            .expect("a data folder"),
    ))
}

/// A name no other case or run uses, for a named kernel object.
pub fn unique(tag: &str) -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(0);
    format!(
        "flashrail-test-{}-{}-{tag}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

/// Held by every case that starts a process, and by the case that counts them.
pub static SPAWNING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// How long a case waits for the real extension host to answer.
pub const HOST_WAIT: std::time::Duration = std::time::Duration::from_secs(20);

/// A launcher row for one of the extension host's test fixtures, run as a view.
///
/// Needs the host built (`npm --prefix host run build`) and Node fetched.
pub fn fixture_command(file: &str, extension: &str) -> flashrail_core::registry::CommandRecord {
    let entrypoint = flashrail_core::paths::workspace_root()
        .join("host")
        .join("test")
        .join("fixture")
        .join(file);
    serde_json::from_value(serde_json::json!({
        "id": format!("{extension}:run"),
        "extension": extension,
        "extensionTitle": extension,
        "command": "run",
        "title": extension,
        "mode": "view",
        "entrypoint": entrypoint.to_string_lossy(),
    }))
    .expect("a command record")
}

/// Everything extensions ask the window for, published on the core's bus from now on.
pub fn extension_ui(
    core: &'static Core,
) -> (
    flashrail_core::bus::Subscription,
    std::sync::mpsc::Receiver<flashrail_core::exthost::UiEvent>,
) {
    let (tx, rx) = std::sync::mpsc::channel();
    let tx = std::sync::Mutex::new(tx);
    let subscription = core
        .bus
        .subscribe::<flashrail_core::host::ExtensionUi>(move |event| {
            let _ = tx.lock().unwrap().send(event.clone());
        });
    (subscription, rx)
}

/// The first event `pick` accepts, within [`HOST_WAIT`].
pub fn next_ui<T>(
    events: &std::sync::mpsc::Receiver<flashrail_core::exthost::UiEvent>,
    label: &str,
    mut pick: impl FnMut(&flashrail_core::exthost::UiEvent) -> Option<T>,
) -> T {
    let deadline = std::time::Instant::now() + HOST_WAIT;
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        match events.recv_timeout(left) {
            Ok(event) => {
                if let Some(found) = pick(&event) {
                    return found;
                }
            }
            Err(_) => panic!("timed out waiting for {label}"),
        }
    }
}

/// Runs `work` on the core's runtime, failing the case named `label` if it takes longer than [`HOST_WAIT`].
pub fn within<T>(core: &'static Core, label: &str, work: impl std::future::Future<Output = T>) -> T {
    core.threads
        .handle()
        .block_on(async { tokio::time::timeout(HOST_WAIT, work).await })
        .unwrap_or_else(|_| panic!("timed out waiting for {label}"))
}

/// A release of the extension views armed to come when the sender is sent to, or dropped, and
/// not after a time: a case that arms one and then makes a call that must disarm it is not racing
/// a timer to that call.
pub fn release_when_told(
    core: &'static Core,
) -> (tokio::sync::oneshot::Sender<()>, tokio::task::JoinHandle<bool>) {
    let (go, gate) = tokio::sync::oneshot::channel::<()>();
    let release = flashrail_core::sleep::release_when(core, async move {
        let _ = gate.await;
    });
    (go, release)
}

/// Ends the core's extension host when dropped, so no Node process outlives the case.
pub struct EndsHost(pub &'static Core);

impl Drop for EndsHost {
    fn drop(&mut self) {
        let core = self.0;
        drop(core.threads.handle().block_on(core.host.take_running()));
    }
}

/// The question in front once one is, within [`HOST_WAIT`].
pub fn front(core: &'static Core) -> flashrail_core::questions::FrontQuestion {
    let deadline = std::time::Instant::now() + HOST_WAIT;
    loop {
        if let Some(front) = core.questions.front() {
            return front;
        }
        assert!(std::time::Instant::now() < deadline, "no question was asked");
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

/// A JSON answer with a 200, closing the connection after it.
pub fn json_ok(body: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

/// Answers one request on 127.0.0.1 with each of `answers` in turn, handing back each request line.
///
/// Gives up on a request that has not come within [`HOST_WAIT`], so a case
/// that asks fewer times than it was served for fails on what it saw rather
/// than hanging.
pub fn serving(answers: Vec<String>) -> (u16, std::thread::JoinHandle<Vec<String>>) {
    use std::io::{Read, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    listener.set_nonblocking(true).expect("a listener that can give up");
    let port = listener.local_addr().expect("its port").port();
    let serving = std::thread::spawn(move || {
        let mut asked = Vec::new();
        for answer in answers {
            let deadline = std::time::Instant::now() + HOST_WAIT;
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(_) if std::time::Instant::now() < deadline => {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                    Err(_) => return asked,
                }
            };
            stream.set_nonblocking(false).expect("a blocking stream");
            let mut seen = Vec::new();
            let mut buffer = [0u8; 8192];
            while !String::from_utf8_lossy(&seen).contains("\r\n\r\n") {
                let read = stream.read(&mut buffer).expect("the request reads");
                if read == 0 {
                    break;
                }
                seen.extend_from_slice(&buffer[..read]);
            }
            stream.write_all(answer.as_bytes()).expect("the answer is written");
            let text = String::from_utf8_lossy(&seen).into_owned();
            asked.push(text.lines().next().unwrap_or_default().to_string());
        }
        asked
    });
    (port, serving)
}

/// Answers `times` requests on 127.0.0.1 with `answer`, reading each request's body, and hands
/// back each request whole.
pub fn answering(times: usize, answer: String) -> (u16, std::thread::JoinHandle<Vec<String>>) {
    answering_each(vec![answer; times])
}

/// Answers one request on 127.0.0.1 with each of `answers` in turn, reading each request's body
/// (an unread body can reset the connection on Windows), and hands back each request whole.
///
/// Gives up on a request that has not come within [`HOST_WAIT`], as [`serving`] does.
pub fn answering_each(answers: Vec<String>) -> (u16, std::thread::JoinHandle<Vec<String>>) {
    serve_each(answers, None)
}

/// Answers as [`answering_each`] does, except request `hold_at` (counted from 0): `arrived` hears
/// when it has come, and it is answered only once `release` is sent on or dropped.
pub fn answering_held(
    answers: Vec<String>,
    hold_at: usize,
) -> (
    u16,
    std::thread::JoinHandle<Vec<String>>,
    std::sync::mpsc::Receiver<()>,
    std::sync::mpsc::Sender<()>,
) {
    let (arrived_tx, arrived) = std::sync::mpsc::channel();
    let (release, release_rx) = std::sync::mpsc::channel();
    let (port, serving) = serve_each(answers, Some((hold_at, arrived_tx, release_rx)));
    (port, serving, arrived, release)
}

type Hold = (usize, std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>);

fn serve_each(answers: Vec<String>, hold: Option<Hold>) -> (u16, std::thread::JoinHandle<Vec<String>>) {
    use std::io::{Read, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    listener.set_nonblocking(true).expect("a listener that can give up");
    let port = listener.local_addr().expect("its port").port();
    let serving = std::thread::spawn(move || {
        let mut asked = Vec::new();
        for (at, answer) in answers.into_iter().enumerate() {
            let deadline = std::time::Instant::now() + HOST_WAIT;
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(_) if std::time::Instant::now() < deadline => {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    Err(_) => return asked,
                }
            };
            stream.set_nonblocking(false).expect("a blocking stream");
            let mut seen = Vec::new();
            let mut buffer = [0u8; 8192];
            loop {
                let read = stream.read(&mut buffer).expect("the request reads");
                seen.extend_from_slice(&buffer[..read]);
                let text = String::from_utf8_lossy(&seen);
                if let Some(end) = text.find("\r\n\r\n") {
                    let length = text[..end]
                        .to_ascii_lowercase()
                        .lines()
                        .find_map(|line| {
                            line.strip_prefix("content-length:")
                                .and_then(|value| value.trim().parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                    if seen.len() >= end + 4 + length {
                        break;
                    }
                }
                if read == 0 {
                    break;
                }
            }
            if let Some((hold_at, arrived, release)) = &hold {
                if *hold_at == at {
                    let _ = arrived.send(());
                    let _ = release.recv();
                }
            }
            stream.write_all(answer.as_bytes()).expect("the answer is written");
            asked.push(String::from_utf8_lossy(&seen).into_owned());
        }
        asked
    });
    (port, serving)
}

/// Answers up to `times` requests on 127.0.0.1, each with what `answer` makes of its index and its
/// body, written `delay` after the request has been read, and hands back each request's body (R-B7).
///
/// Gives up on a request that has not come within [`HOST_WAIT`], as [`serving`] does.
pub fn recorded(
    times: usize,
    delay: std::time::Duration,
    answer: impl Fn(usize, &str) -> String + Send + 'static,
) -> (u16, std::thread::JoinHandle<Vec<String>>) {
    recorded_in_pieces(times, move |index, body| vec![(delay, answer(index, body))])
}

/// As [`recorded`], each answer written as pieces, each after its own wait: a stand-in that pauses
/// part way through a stream or a refusal. A piece the client no longer reads is dropped quietly.
pub fn recorded_in_pieces(
    times: usize,
    answer: impl Fn(usize, &str) -> Vec<(std::time::Duration, String)> + Send + 'static,
) -> (u16, std::thread::JoinHandle<Vec<String>>) {
    use std::io::{Read, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    listener.set_nonblocking(true).expect("a listener that can give up");
    let port = listener.local_addr().expect("its port").port();
    let serving = std::thread::spawn(move || {
        let mut bodies = Vec::new();
        for index in 0..times {
            let deadline = std::time::Instant::now() + HOST_WAIT;
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(_) if std::time::Instant::now() < deadline => {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    Err(_) => return bodies,
                }
            };
            stream.set_nonblocking(false).expect("a blocking stream");
            let mut seen = Vec::new();
            let mut buffer = [0u8; 8192];
            let body = loop {
                let read = stream.read(&mut buffer).expect("the request reads");
                seen.extend_from_slice(&buffer[..read]);
                let text = String::from_utf8_lossy(&seen).into_owned();
                if let Some(end) = text.find("\r\n\r\n") {
                    let length = text[..end]
                        .to_ascii_lowercase()
                        .lines()
                        .find_map(|line| {
                            line.strip_prefix("content-length:")
                                .and_then(|value| value.trim().parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                    if seen.len() >= end + 4 + length || read == 0 {
                        break text[end + 4..].to_string();
                    }
                } else if read == 0 {
                    break String::new();
                }
            };
            let pieces = answer(index, &body);
            bodies.push(body);
            for (wait, piece) in pieces {
                std::thread::sleep(wait);
                if stream.write_all(piece.as_bytes()).and_then(|()| stream.flush()).is_err() {
                    break;
                }
            }
        }
        bodies
    });
    (port, serving)
}

/// The open conversation's id, which a follow-up names.
pub fn open_chat(core: &'static Core) -> String {
    flashrail_core::commands::ai::ai_opened(core).0.expect("an open conversation")
}

/// A streamed answer of `words`, ending the stream.
pub fn streamed(words: &str) -> String {
    let piece = serde_json::json!({ "choices": [{ "delta": { "content": words } }] });
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {piece}\n\ndata: [DONE]\n\n"
    )
}

/// A refusal of `status` carrying `body`.
pub fn refused(status: u16, body: &str) -> String {
    format!(
        "HTTP/1.1 {status} Refused\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

/// Points `service`'s key checks at a server on 127.0.0.1 that answers each request, listing or
/// chat turn, with the next of `replies`, and hands back each request whole (R22).
pub fn stand_in(
    core: &'static Core,
    service: flashrail_core::ai::catalog::Service,
    replies: Vec<String>,
) -> (u16, std::thread::JoinHandle<Vec<String>>) {
    let (port, served) = answering_each(replies);
    core.catalogs.set_base_url(service, &format!("http://127.0.0.1:{port}/v1"));
    (port, served)
}

/// The processes whose parent is this one.
pub fn children() -> Vec<u32> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    let me = std::process::id();
    let mut out = Vec::new();
    // SAFETY: a snapshot handle closed below, and an entry sized as Windows asks.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).expect("a process snapshot");
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more {
            if entry.th32ParentProcessID == me {
                out.push(entry.th32ProcessID);
            }
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
    }
    out.sort_unstable();
    out
}

std::thread_local! {
    /// What reached the procedure of this thread's windows of their own.
    static REACHED: std::cell::RefCell<Vec<(u32, usize, isize)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// A hidden, borderless window of the case's own, on the case's thread, destroyed
/// when dropped. Its procedure records every `WM_SYSCOMMAND` and `WM_POWERBROADCAST`
/// that reaches it and acts on none, so a case sees what a subclass in front of it
/// let through, and nothing it sends opens a menu or moves a window it did not make.
pub struct OwnWindow {
    pub hwnd: isize,
}

impl OwnWindow {
    pub fn open(width: i32, height: i32) -> Self {
        use windows::core::w;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, RegisterClassW, WINDOW_EX_STYLE, WNDCLASSW, WS_POPUP,
        };

        REACHED.with(|reached| reached.borrow_mut().clear());
        // SAFETY: the class is registered before it is used (a second
        // registration fails harmlessly and the first stands), and its
        // procedure hands everything it does not record to the default one.
        unsafe {
            let class = w!("FlashrailCoreCaseWindow");
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(recording),
                lpszClassName: class,
                ..Default::default()
            });
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                w!("Flashrail case window"),
                WS_POPUP,
                0,
                0,
                width,
                height,
                None,
                None,
                None,
                None,
            )
            .expect("a window of the case's own");
            Self { hwnd: hwnd.0 as isize }
        }
    }

    /// Sends the window a message, answered on this thread before this returns.
    pub fn send(&self, message: u32, wparam: usize, lparam: isize) {
        use windows::Win32::Foundation::{LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::SendMessageW;
        // SAFETY: the window is this thread's own and alive until drop.
        unsafe {
            SendMessageW(self.handle(), message, Some(WPARAM(wparam)), Some(LPARAM(lparam)));
        }
    }

    /// The messages that reached the window's own procedure, in order.
    pub fn reached(&self) -> Vec<(u32, usize, isize)> {
        REACHED.with(|reached| reached.borrow().clone())
    }

    /// The window's outer rectangle: left, top, right, bottom.
    pub fn rect(&self) -> (i32, i32, i32, i32) {
        use windows::Win32::Foundation::RECT;
        use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;
        let mut rect = RECT::default();
        // SAFETY: `rect` is a local the call only writes into.
        unsafe { GetWindowRect(self.handle(), &mut rect) }.expect("the window's rectangle");
        (rect.left, rect.top, rect.right, rect.bottom)
    }

    fn handle(&self) -> windows::Win32::Foundation::HWND {
        windows::Win32::Foundation::HWND(self.hwnd as *mut core::ffi::c_void)
    }
}

impl Drop for OwnWindow {
    fn drop(&mut self) {
        // SAFETY: the window is this thread's own.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(self.handle()) };
    }
}

unsafe extern "system" fn recording(
    hwnd: windows::Win32::Foundation::HWND,
    message: u32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::UI::WindowsAndMessaging::{DefWindowProcW, WM_POWERBROADCAST, WM_SYSCOMMAND};
    if message == WM_SYSCOMMAND || message == WM_POWERBROADCAST {
        REACHED.with(|reached| reached.borrow_mut().push((message, wparam.0, lparam.0)));
        return windows::Win32::Foundation::LRESULT(0);
    }
    // SAFETY: the arguments are the ones Windows handed in, unchanged.
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}
