//! Single instance, the Win32 half: the claim, the peer loop, the
//! integrity-refused peer, `--quit`, and `peer.log`.

use std::ffi::c_void;
use std::io::Write;
use std::time::{Duration, Instant};

use std::sync::atomic::{AtomicBool, Ordering};

use flashrail_supervisor::claim::{
    hands_the_foreground, on_create, on_send, on_wait, payload, AfterWait, ClaimStep, Create,
    PeerStep, Sent, Waited,
};
use flashrail_supervisor::{self_exit, Identity, Thresholds, CLOSING_GRACE, COPYDATA_ID, PEER_BUDGET};
use windows::core::HSTRING;
use windows::Win32::Foundation::{
    GetLastError, SetLastError, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, HWND, LPARAM,
    WAIT_ABANDONED, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT, WIN32_ERROR, WPARAM,
};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::Threading::{
    CreateMutexW, OpenMutexW, ReleaseMutex, WaitForSingleObject, SYNCHRONIZATION_ACCESS_RIGHTS,
    SYNCHRONIZATION_SYNCHRONIZE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, FindWindowW, GetWindowThreadProcessId, IsWindow, SendMessageW,
    WM_COPYDATA,
};

use crate::sys::H;

const PEER_LOG_CAP: u64 = 64 * 1024;

/// One line into `peer.log`: append only, written only while under 64 KiB. Peers never rotate it,
/// so no two peers race a rename; the supervisor does, in `rotate`.
pub fn record(ident: &Identity, message: &str) {
    let path = ident.peer_log_path();
    if std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0) >= PEER_LOG_CAP {
        return;
    }
    let _ = std::fs::create_dir_all(&ident.data_dir);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = f.write_all(flashrail_supervisor::log_line("peer", message).as_bytes());
    }
}

/// The supervisor, the one process that owns the folder, moves a full `peer.log` to `peer.log.1`
/// (replacing it) at its start and at each forward it queues, so peers always have room to
/// record. A peer appending at that moment writes to the renamed file and loses nothing: std opens
/// with `FILE_SHARE_DELETE`.
pub fn rotate(ident: &Identity) {
    let path = ident.peer_log_path();
    if std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0) >= PEER_LOG_CAP {
        let _ = std::fs::rename(&path, path.with_extension("log.1"));
    }
}

fn this_payload(args: &[String]) -> Vec<u8> {
    let cwd = std::env::current_dir()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    payload(&cwd, args)
}

fn find(ident: &Identity) -> Option<HWND> {
    unsafe {
        FindWindowW(
            &HSTRING::from(ident.class_name()),
            &HSTRING::from(ident.window_title()),
        )
        .ok()
    }
}

/// Whether this peer said what its grant of the foreground came to; once per peer.
static GRANT_SAID: AtomicBool = AtomicBool::new(false);

/// The person started this launch, so it may bring a window to the front. Handed on to the
/// supervisor that owns `hwnd`, and by it to its app, the launcher comes up in front rather than
/// behind the window the person was in, which would put it straight away again. Only for a launch
/// that shows something, and only to that one process.
fn hand_the_foreground(ident: &Identity, hwnd: HWND, bytes: &[u8]) {
    let text = std::str::from_utf8(bytes.strip_suffix(&[0]).unwrap_or(bytes)).unwrap_or("");
    if !hands_the_foreground(text) {
        return;
    }
    let mut pid = 0u32;
    let granted = unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        AllowSetForegroundWindow(pid)
    };
    if !GRANT_SAID.swap(true, Ordering::SeqCst) {
        match granted {
            Ok(()) => record(
                ident,
                &format!("the foreground handed to the supervisor pid={pid}"),
            ),
            Err(e) => record(
                ident,
                &format!(
                    "the foreground could not be handed to the supervisor pid={pid}: {}",
                    flashrail_supervisor::hresult(&e)
                ),
            ),
        }
    }
}

/// One send, with the last error cleared first so a 0 answer can be read.
fn send(ident: &Identity, hwnd: HWND, bytes: &[u8]) -> Sent {
    let cds = COPYDATASTRUCT {
        dwData: COPYDATA_ID,
        cbData: bytes.len() as u32,
        lpData: bytes.as_ptr() as *mut c_void,
    };
    hand_the_foreground(ident, hwnd, bytes);
    unsafe {
        SetLastError(WIN32_ERROR(0));
        let r = SendMessageW(
            hwnd,
            WM_COPYDATA,
            Some(WPARAM(0)),
            Some(LPARAM(&cds as *const _ as isize)),
        );
        if r.0 != 0 {
            return Sent::Answer(r.0);
        }
        let last_error = GetLastError().0;
        Sent::Zero {
            window_alive: IsWindow(Some(hwnd)).as_bool(),
            last_error,
        }
    }
}

fn waited(r: windows::Win32::Foundation::WAIT_EVENT) -> Waited {
    if r == WAIT_OBJECT_0 {
        Waited::Object0
    } else if r == WAIT_ABANDONED {
        Waited::Abandoned
    } else if r == WAIT_TIMEOUT {
        Waited::Timeout
    } else {
        let _ = WAIT_FAILED;
        Waited::Failed
    }
}

/// Claims `{id}-sim`, returning the owned mutex, or forwards this launch and exits.
pub fn claim(ident: &Identity, th: &Thresholds, args: &[String]) -> H {
    let name = HSTRING::from(ident.mutex_name());
    let created = unsafe { CreateMutexW(None, true, &name) };
    let (create, handle) = match created {
        Ok(h) if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS => (Create::Exists, Some(h)),
        Ok(h) => (Create::Created, Some(h)),
        Err(e) if e.code() == ERROR_ACCESS_DENIED.to_hresult() => (Create::AccessDenied, None),
        Err(e) => (Create::Failed(e.code().0 as u32), None),
    };
    match on_create(create) {
        ClaimStep::Supervisor => H::of(handle.unwrap()),
        ClaimStep::PeerLoop => peer_loop(ident, th, args, H::of(handle.unwrap())),
        ClaimStep::PeerOnce => {
            let bytes = this_payload(args);
            let step = find(ident).map(|hwnd| on_send(send(ident, hwnd, &bytes)));
            match step {
                Some(PeerStep::Done) => self_exit(0),
                other => {
                    record(ident, &format!("the mutex is held at a higher integrity level; the forward gave {other:?}"));
                    self_exit(1)
                }
            }
        }
        ClaimStep::Fail(code) => {
            record(ident, &format!("CreateMutexW failed with {code:#x}"));
            self_exit(1)
        }
    }
}

/// The peer loop. The 2 s budget counts the time the mutex is held and no window answers: only
/// the time between sends, never a `SendMessageW` in flight, and an answer of 2 (the supervisor is
/// closing) sets it back to zero. A closing supervisor is waited for up to the quit bound plus
/// `CLOSING_GRACE` from its first 2. Returns the mutex when this peer becomes the supervisor.
fn peer_loop(ident: &Identity, th: &Thresholds, args: &[String], mutex: H) -> H {
    let bytes = this_payload(args);
    let mut spent = Duration::ZERO;
    let mut mark = Instant::now();
    let mut closing: Option<Instant> = None;
    let mut said_waiting = false;
    // A closing supervisor answers 2 on every turn, about every 30 ms; one line per change keeps
    // the log under its cap, so the line that says how the wait ended is never the one dropped.
    let mut last_turn: Option<Sent> = None;
    loop {
        let found = find(ident);
        if found.is_none() && !said_waiting {
            record(
                ident,
                "the mutex is held and no window answers yet: waiting",
            );
            said_waiting = true;
        }
        if let Some(hwnd) = found {
            if !th.pause_before_send.is_zero() {
                std::thread::sleep(th.pause_before_send);
            }
            spent += mark.elapsed();
            let r = send(ident, hwnd, &bytes);
            mark = Instant::now();
            match on_send(r) {
                PeerStep::Done => {
                    record(ident, "forwarded: answer 1");
                    self_exit(0)
                }
                PeerStep::NextTurn => {
                    if matches!(r, Sent::Answer(_)) {
                        spent = Duration::ZERO;
                        closing.get_or_insert_with(Instant::now);
                    }
                    if last_turn != Some(r) {
                        record(ident, &format!("forward not taken ({r:?}): next turn"));
                        last_turn = Some(r);
                    }
                }
                PeerStep::Fail(why) => {
                    record(ident, &format!("forward failed: {why} ({r:?})"));
                    self_exit(1)
                }
            }
        }
        let w = waited(unsafe { WaitForSingleObject(mutex.get(), 20) });
        match on_wait(w) {
            AfterWait::Supervisor => {
                record(
                    ident,
                    &format!("the supervisor left ({w:?}): this peer becomes the supervisor"),
                );
                return mutex;
            }
            AfterWait::LookAgain => {
                if closing.is_some_and(|t| t.elapsed() >= th.quit_bound + CLOSING_GRACE) {
                    record(
                        ident,
                        "a closing supervisor did not release the mutex in time",
                    );
                    self_exit(1)
                }
                if spent + mark.elapsed() >= PEER_BUDGET {
                    record(
                        ident,
                        "a supervisor holds the mutex with no window that answers",
                    );
                    self_exit(1)
                }
            }
            AfterWait::Fail => {
                record(ident, "waiting on the mutex failed");
                self_exit(1)
            }
        }
    }
}

/// `--memory`: checked before the claim and never claims, so it never starts a Flashrail. No
/// Flashrail: exit 1, saying so in `peer.log`. Otherwise the request is forwarded as a launch
/// is (a closing supervisor or a dead window means next turn) and the peer exits 0 once it is
/// queued; the app writes the readout to its own log. It is never handed the foreground.
pub fn memory(ident: &Identity, args: &[String]) -> ! {
    let access = SYNCHRONIZATION_ACCESS_RIGHTS(SYNCHRONIZATION_SYNCHRONIZE.0);
    let Ok(m) = (unsafe { OpenMutexW(access, false, &HSTRING::from(ident.mutex_name())) }) else {
        record(ident, "--memory: Flashrail is not running");
        self_exit(1)
    };
    let _held = H::of(m);
    let bytes = this_payload(args);
    let started = Instant::now();
    loop {
        if let Some(hwnd) = find(ident) {
            match on_send(send(ident, hwnd, &bytes)) {
                PeerStep::Done => self_exit(0),
                PeerStep::NextTurn => {}
                PeerStep::Fail(why) => {
                    record(ident, &format!("--memory: {why}"));
                    self_exit(1)
                }
            }
        }
        if started.elapsed() >= PEER_BUDGET {
            record(ident, "--memory: no window of Flashrail's answered");
            self_exit(1)
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// `--quit`: checked before the claim and never claims. No Flashrail: exit 0. Otherwise
/// forward the quit (2 or a dead window means next turn), then wait for the mutex to be released
/// for the quit bound plus `CLOSING_GRACE`: exit 0 when it is, 1 when it is not. While it forwards,
/// the 2 s budget counts as the peer loop's does: an answer of 2 sets it back to zero, and a closing
/// supervisor is waited for up to the quit bound plus `CLOSING_GRACE` from its first 2.
pub fn quit(ident: &Identity, th: &Thresholds, args: &[String]) -> ! {
    let access = SYNCHRONIZATION_ACCESS_RIGHTS(SYNCHRONIZATION_SYNCHRONIZE.0 | 0x0001);
    let Ok(m) = (unsafe { OpenMutexW(access, false, &HSTRING::from(ident.mutex_name())) }) else {
        self_exit(0)
    };
    let m = H::of(m);
    let bytes = this_payload(args);
    let mut spent = Duration::ZERO;
    let mut mark = Instant::now();
    let mut closing: Option<Instant> = None;
    loop {
        if let Some(hwnd) = find(ident) {
            spent += mark.elapsed();
            let r = send(ident, hwnd, &bytes);
            mark = Instant::now();
            match on_send(r) {
                PeerStep::Done => break,
                PeerStep::NextTurn => {
                    if matches!(r, Sent::Answer(_)) {
                        spent = Duration::ZERO;
                        closing.get_or_insert_with(Instant::now);
                    }
                }
                PeerStep::Fail(why) => {
                    record(ident, &format!("--quit: {why} ({r:?})"));
                    self_exit(1)
                }
            }
        }
        let w = unsafe { WaitForSingleObject(m.get(), 20) };
        if w == WAIT_OBJECT_0 || w == WAIT_ABANDONED {
            unsafe {
                let _ = ReleaseMutex(m.get());
            }
            self_exit(0)
        }
        if closing.is_some_and(|t| t.elapsed() >= th.quit_bound + CLOSING_GRACE) {
            record(
                ident,
                "--quit: a closing supervisor did not release the mutex in time",
            );
            self_exit(1)
        }
        if spent + mark.elapsed() >= PEER_BUDGET {
            record(
                ident,
                "--quit: a supervisor holds the mutex with no window that answers",
            );
            self_exit(1)
        }
    }
    // The supervisor's own worst quit after the mark: the quit bound for the app, then the pipe
    // end, the job's emptying and the pipe threads, about 8.5 s more; `CLOSING_GRACE` covers it.
    let bound = th.quit_bound + CLOSING_GRACE;
    let w = unsafe { WaitForSingleObject(m.get(), bound.as_millis() as u32) };
    if w == WAIT_OBJECT_0 || w == WAIT_ABANDONED {
        unsafe {
            let _ = ReleaseMutex(m.get());
        }
        record(ident, "--quit: Flashrail quit");
        self_exit(0)
    }
    record(
        ident,
        &format!("--quit: Flashrail did not quit within {} ms", bound.as_millis()),
    );
    self_exit(1)
}
