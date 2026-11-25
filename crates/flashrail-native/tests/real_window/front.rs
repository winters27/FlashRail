//! The foreground, taken by a case and handed on by name to the process it starts.
//!
//! Windows lets only the process that holds the foreground hand the right to take it on
//! (`AllowSetForegroundWindow`), and a test runner started from a background shell never holds
//! it: its grant fails with error 5. So the case first puts a window of its own in front, with
//! the same thread-input attach the launcher's summon uses, checks that it is in front, and only
//! then grants the right to the one process it names. Either step refused fails the case.
//!
//! Another program on the desktop can take the foreground in the middle of a case (a
//! notification, an installer, a window the person opens). [`bring`] tells that apart from
//! Windows refusing: it names whoever holds the foreground, waits until the session is quiet
//! (no input, and the foreground left where it is), takes it back, and fails naming that window
//! only when it keeps the foreground for the whole bound.

use std::time::{Duration, Instant};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, GetLastError, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GetClassNameW, GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId, PeekMessageW,
    RegisterClassW, ShowWindow, TranslateMessage, MSG, PM_REMOVE, SW_SHOW, WINDOW_EX_STYLE,
    WNDCLASSW, WS_OVERLAPPEDWINDOW,
};

/// How long a case waits for its own window to be in front, quiet waits included.
pub const BOUND: Duration = Duration::from_secs(30);

/// How long a window stays in front before it counts as there: a program that takes the
/// foreground back at once has not let it go.
const HELD: Duration = Duration::from_millis(200);

/// A window of this process in front, for as long as it lives.
pub struct Front {
    hwnd: HWND,
}

impl Front {
    /// Puts a window of this process in front, and fails when Windows keeps it behind.
    pub fn take() -> Front {
        let front = Front {
            hwnd: plain_window(
                w!("FlashrailRealWindowFront"),
                w!("Flashrail real-window: the case's own window"),
                60,
            ),
        };
        front.retake(BOUND).unwrap_or_else(|why| panic!("{why}"));
        front
    }

    /// Puts this window in front again, as [`bring`] does, and readies the grant.
    pub fn retake(&self, bound: Duration) -> Result<Vec<Holder>, String> {
        let waited = bring(self.hwnd.0 as isize, bound, &mut pump)?;
        // In front is not enough to grant: Windows lets the process that had the last input do
        // that (this machine's foreground lock never times out). F24, which no keyboard has and
        // nothing binds, pressed into this window and handled. Measured: left out, the grant is
        // refused with error 5, unless the person happens to be typing into this window.
        press_f24();
        pump();
        Ok(waited)
    }

    /// This window's handle.
    pub fn hwnd(&self) -> isize {
        self.hwnd.0 as isize
    }

    /// Lets process `pid`, and no other, take the foreground; fails when Windows refuses.
    ///
    /// A process Windows has not yet set up for windows is answered "the parameter is
    /// incorrect" (error 87), measured on a child granted straight after its start; that one
    /// answer is waited out, for at most 5 s. Any other refusal fails at once.
    pub fn grant(&self, pid: u32) {
        let started = Instant::now();
        loop {
            // SAFETY: names a process and grants it a right.
            let Err(e) = (unsafe { AllowSetForegroundWindow(pid) }) else {
                return;
            };
            // SAFETY: reads this thread's last error.
            let code = unsafe { GetLastError() }.0;
            if code != 87 || started.elapsed() > Duration::from_secs(5) {
                panic!(
                    "Windows refused to let process {pid} take the foreground: {e} (error {code})"
                );
            }
            pump();
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for Front {
    fn drop(&mut self) {
        // SAFETY: destroys the window this value made, on its own thread.
        let _ = unsafe { DestroyWindow(self.hwnd) };
    }
}

/// The window in front and who it belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Holder {
    pub hwnd: isize,
    pub pid: u32,
    pub title: String,
    pub class: String,
    pub exe: String,
}

impl std::fmt::Display for Holder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{:?} (class {}, {} pid {}, window {:#x})",
            self.title, self.class, self.exe, self.pid, self.hwnd
        )
    }
}

impl Holder {
    /// Whether a case may take the keyboard back from this holder before a toggle (CB2B m3):
    /// only a window of another program, never this process's own (a fold, a dialog, the case's
    /// `other` window), whose holding the keyboard is a regression to fail on, and never no
    /// window at all.
    pub fn forgivable(&self, me: u32, other: isize) -> bool {
        self.pid != 0 && self.pid != me && self.hwnd != other
    }
}

/// The holder's rule, checked at the start of every run so a change to it cannot pass silently.
pub fn forgiveness_holds() {
    let holder = |hwnd: isize, pid: u32| Holder {
        hwnd,
        pid,
        title: String::new(),
        class: String::new(),
        exe: String::new(),
    };
    let me = std::process::id();
    assert!(
        holder(0x10, me.wrapping_add(1)).forgivable(me, 0x20),
        "another program's window"
    );
    assert!(
        !holder(0x10, me).forgivable(me, 0x20),
        "this process's own window was forgiven"
    );
    assert!(
        !holder(0x20, me.wrapping_add(1)).forgivable(me, 0x20),
        "the case's other window"
    );
    assert!(!holder(0, 0).forgivable(me, 0x20), "no window in front");
}

/// Whoever holds the foreground now. No window in front reads as handle 0 and pid 0.
pub fn holder() -> Holder {
    // SAFETY: a read of the foreground window.
    window_of(unsafe { GetForegroundWindow() })
}

/// `hwnd` and who it belongs to, as [`holder`] says the window in front.
pub fn window_of(hwnd: windows::Win32::Foundation::HWND) -> Holder {
    // SAFETY: reads of a window's owner, text and class into buffers this frame owns, and of a
    // process's image name through a handle closed before returning.
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let mut text = [0u16; 256];
        let n = GetWindowTextW(hwnd, &mut text).max(0) as usize;
        let title = String::from_utf16_lossy(&text[..n]);
        let n = GetClassNameW(hwnd, &mut text).max(0) as usize;
        let class = String::from_utf16_lossy(&text[..n]);
        let mut exe = String::from("an unreadable program");
        if let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            let mut path = [0u16; 1024];
            let mut len = path.len() as u32;
            if QueryFullProcessImageNameW(
                process,
                PROCESS_NAME_WIN32,
                windows::core::PWSTR(path.as_mut_ptr()),
                &mut len,
            )
            .is_ok()
            {
                let full = String::from_utf16_lossy(&path[..len as usize]);
                exe = full.rsplit('\\').next().unwrap_or(&full).to_string();
            }
            let _ = CloseHandle(process);
        }
        Holder {
            hwnd: hwnd.0 as isize,
            pid,
            title,
            class,
            exe,
        }
    }
}

/// Puts `window`, one of this process's, in front and keeps it there for [`HELD`], waiting
/// with `wait` between checks (a pump for a thread whose windows must answer).
///
/// The steps are [`Bringing`]'s. A thread whose windows are GPUI's drives it with GPUI's own
/// timers instead (the real-window child), because a thread that sleeps here for more than
/// 5 s stops answering its windows, Windows puts a "not responding" ghost in place of the
/// case's window, and the foreground cannot come back to it.
pub fn bring(
    window: isize,
    bound: Duration,
    wait: &mut dyn FnMut(),
) -> Result<Vec<Holder>, String> {
    let mut bringing = Bringing::new(window, bound);
    loop {
        match bringing.step() {
            Step::Done(done) => return done,
            Step::Wait(pause) => {
                wait();
                std::thread::sleep(pause);
            }
        }
    }
}

/// What [`Bringing::step`] asks of its driver: wait this long and step again, or stop.
pub enum Step {
    Wait(Duration),
    Done(Result<Vec<Holder>, String>),
}

/// Putting one window in front, one check at a time.
///
/// It forces the foreground to the window and counts it there once it has held it for
/// [`HELD`]. When another process holds the foreground instead, it is named, the session is
/// waited out until quiet (no keyboard or mouse input for 1.5 s, and the foreground unchanged
/// for 1 s), and the foreground is taken again. Done with the other programs' windows that
/// were waited out, in the order they took it, or with the window in front named once `bound`
/// passes without the window holding the foreground.
pub struct Bringing {
    window: isize,
    bound: Duration,
    /// How long the window stays in front before it counts as there.
    hold: Duration,
    started: Instant,
    waited: Vec<Holder>,
    phase: Phase,
}

enum Phase {
    Force,
    /// Forced at `forced`; in front since `held`.
    Holding {
        forced: Instant,
        held: Option<Instant>,
    },
    /// Another process in front: `front` has been there since `since`.
    Quiet {
        front: isize,
        since: Instant,
    },
}

impl Bringing {
    /// Counts the window there once it has held the foreground for [`HELD`].
    pub fn new(window: isize, bound: Duration) -> Bringing {
        Bringing::holding(window, bound, HELD)
    }

    /// Counts the window there once it has held the foreground for `hold`: a case that checks
    /// the foreground again itself, and brings its window in front a thousand times, holds 0.
    pub fn holding(window: isize, bound: Duration, hold: Duration) -> Bringing {
        Bringing {
            window,
            bound,
            hold,
            started: Instant::now(),
            waited: Vec::new(),
            phase: Phase::Force,
        }
    }

    pub fn step(&mut self) -> Step {
        // SAFETY: a read of the foreground window.
        let front = unsafe { GetForegroundWindow() }.0 as isize;
        let now = Instant::now();
        match &mut self.phase {
            Phase::Force => {
                flashrail_core::summon::force_foreground(HWND(self.window as *mut core::ffi::c_void));
                // SAFETY: a read of the foreground window.
                let now_front = unsafe { GetForegroundWindow() }.0 as isize;
                if self.hold.is_zero() && now_front == self.window {
                    return Step::Done(Ok(std::mem::take(&mut self.waited)));
                }
                self.phase = Phase::Holding {
                    forced: now,
                    held: None,
                };
                Step::Wait(Duration::from_millis(10))
            }
            Phase::Holding { forced, held } => {
                if front == self.window {
                    if now - *held.get_or_insert(now) >= self.hold {
                        return Step::Done(Ok(std::mem::take(&mut self.waited)));
                    }
                    return Step::Wait(Duration::from_millis(10));
                }
                if held.is_none() && now - *forced < Duration::from_secs(1) + self.hold {
                    return Step::Wait(Duration::from_millis(10));
                }
                // It never came, or it came and was taken away.
                let other = holder();
                let ours = other.pid == std::process::id();
                if !ours && !self.waited.iter().any(|seen| seen.hwnd == other.hwnd) {
                    println!("real_window: {other} took the foreground; waiting until it is quiet");
                    self.waited.push(other.clone());
                }
                if self.started.elapsed() > self.bound {
                    return Step::Done(Err(format!(
                        "Windows kept the case's own window behind for {} s: {other} is in front{}",
                        self.bound.as_secs(),
                        if ours {
                            " (a window of this process)"
                        } else {
                            ", and kept the foreground through every quiet wait"
                        }
                    )));
                }
                self.phase = if ours {
                    Phase::Force
                } else {
                    Phase::Quiet {
                        front: other.hwnd,
                        since: now,
                    }
                };
                Step::Wait(Duration::from_millis(10))
            }
            Phase::Quiet { front: was, since } => {
                if front != *was {
                    (*was, *since) = (front, now);
                }
                let quiet = now - *since >= Duration::from_secs(1) && idle_ms() >= 1_500;
                if quiet || self.started.elapsed() > self.bound {
                    self.phase = Phase::Force;
                }
                Step::Wait(Duration::from_millis(20))
            }
        }
    }
}

/// Milliseconds since the session's last keyboard or mouse input.
pub fn idle_ms() -> u32 {
    // SAFETY: takes nothing and returns the milliseconds since the system started.
    let now = unsafe { windows::Win32::System::SystemInformation::GetTickCount() };
    now.wrapping_sub(last_input())
}

/// When the session last had input from a keyboard or mouse, in Windows' ticks.
pub fn last_input() -> u32 {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    let mut info = LASTINPUTINFO {
        cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // SAFETY: a read into a local sized as the call requires.
    let _ = unsafe { GetLastInputInfo(&mut info) };
    info.dwTime
}

/// A plain top-level window of this process, shown, `offset` pixels from the screen's corner.
pub fn plain_window(class: PCWSTR, title: PCWSTR, offset: i32) -> HWND {
    unsafe extern "system" fn procedure(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        // SAFETY: the arguments Windows handed in, unchanged.
        unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
    }
    // SAFETY: plain Win32 calls with values owned by this frame.
    unsafe {
        let instance = GetModuleHandleW(None).expect("the module");
        // A second registration in one process fails; the class is already there.
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(procedure),
            hInstance: instance.into(),
            lpszClassName: class,
            ..Default::default()
        });
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            title,
            WS_OVERLAPPEDWINDOW,
            offset,
            offset,
            320,
            200,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .expect("a window of the case's own");
        let _ = ShowWindow(hwnd, SW_SHOW);
        hwnd
    }
}

/// The title a planted thief's window carries.
pub const THIEF_TITLE: &str = "Flashrail real-window: a planted foreground thief";

/// Runs as a planted thief (`--thief a-while` or `--thief relentless`): a window of its own put
/// in front with the grant its parent gave and taken back every 30 ms, for 2.5 s and then left
/// alone, or for as long as it lives. Ends after 60 s if nobody ends it first.
pub fn thief(mode: &str) {
    let busy = match mode {
        "a-while" => Duration::from_millis(2_500),
        "relentless" => Duration::from_secs(60),
        other => panic!("no thief mode {other}"),
    };
    let title = windows::core::HSTRING::from(THIEF_TITLE);
    let window = plain_window(w!("FlashrailRealWindowThief"), PCWSTR(title.as_ptr()), 140);
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(60) {
        if started.elapsed() < busy {
            flashrail_core::summon::force_foreground(window);
        }
        pump();
        std::thread::sleep(Duration::from_millis(30));
    }
}

/// One press and release of F24, through the input queue.
fn press_f24() {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VK_F24,
    };
    let key = |up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VK_F24,
                dwFlags: if up {
                    KEYEVENTF_KEYUP
                } else {
                    Default::default()
                },
                ..Default::default()
            },
        },
    };
    let inputs = [key(false), key(true)];
    // SAFETY: two keyboard inputs this frame owns.
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    assert_eq!(sent, 2, "F24 could not be pressed into the case's window");
}

/// Dispatches every message waiting for this thread, so its window answers while a case waits.
pub fn pump() {
    // SAFETY: the standard loop over this thread's own queue.
    unsafe {
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// A planted thief's process, ended and waited for when it goes, a failed case's included: a
/// relentless one left running takes the person's foreground every 30 ms for a minute.
struct Thief(std::process::Child);

impl Thief {
    fn id(&self) -> u32 {
        self.0.id()
    }
}

impl Drop for Thief {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A planted thief: another process keeps taking the foreground from the case's window for a
/// while and then leaves it, and the case takes it back once it is quiet, naming the thief; a
/// thief that never stops fails the bound with the thief's window named.
pub fn another_process_taking_the_foreground_is_waited_out_or_named() {
    let front = Front::take();
    let exe = std::env::current_exe().expect("the test's own path");
    let start = |mode: &str| {
        let mut spec = flashrail_core::helper::Spec::person(exe.as_os_str());
        spec.arg("--thief").arg(mode);
        let child = Thief(flashrail_core::helper::spawn_person(&spec).expect("the thief starts"));
        front.grant(child.id());
        child
    };
    let until_taken = |pid: u32| {
        let started = Instant::now();
        while holder().pid != pid {
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "the planted thief never took the foreground: {} is in front",
                holder()
            );
            pump();
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    let busy = start("a-while");
    until_taken(busy.id());
    let waited = front.retake(BOUND);
    let busy_pid = busy.id();
    drop(busy);
    let waited = waited.unwrap_or_else(|why| panic!("a thief that stopped won: {why}"));
    assert!(
        waited
            .iter()
            .any(|h| h.pid == busy_pid && h.title == THIEF_TITLE),
        "the thief was not named as waited out: {waited:?}"
    );
    // SAFETY: a read of the foreground window.
    assert_eq!(
        unsafe { GetForegroundWindow() }.0 as isize,
        front.hwnd(),
        "the case's window is not back in front"
    );

    let relentless = start("relentless");
    until_taken(relentless.id());
    let lost = front.retake(Duration::from_secs(4));
    let relentless_pid = relentless.id();
    drop(relentless);
    let why = lost.expect_err("a thief that keeps taking the foreground was beaten");
    assert!(
        why.contains(THIEF_TITLE) && why.contains(&relentless_pid.to_string()),
        "the failure does not name the thief's window and process: {why}"
    );
    front
        .retake(BOUND)
        .unwrap_or_else(|why| panic!("the foreground did not come back after the thief: {why}"));
}
