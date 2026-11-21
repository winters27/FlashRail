//! The two pipes to each app and their threads.
//!
//! Two anonymous pipes from `CreatePipe`, 4 KiB each, one per direction. Each handle is used by one
//! thread only, so synchronous I/O is safe: `relay` owns the forward pipe's write end, `acks` the
//! acknowledgement pipe's read end. Both are started per app and end with it; at rest each is
//! blocked (relay in its wait, acks in `ReadFile`). Each body runs inside `catch_unwind`; a caught
//! panic logs and restarts the loop, and the third in 10 s in one thread asks for the stop
//! path.

use std::fs::File;
use std::io::Write;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::thread::JoinHandle;

use flashrail_supervisor::decide::Mark;
use flashrail_supervisor::frames::{read_frame, Frame, ReadError};
use flashrail_supervisor::PIPE_BUFFER;
use windows::Win32::Foundation::{
    SetHandleInformation, HANDLE, HANDLE_FLAGS, HANDLE_FLAG_INHERIT, HWND, LPARAM, WAIT_OBJECT_0,
    WPARAM,
};
use windows::Win32::Security::SECURITY_ATTRIBUTES;
use windows::Win32::System::Pipes::CreatePipe;
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForMultipleObjects, INFINITE};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, PostThreadMessageW};

use crate::log;
use crate::state::{lock, maybe_panic, sup, third_panic_in_ten_seconds};
use crate::sys::{wait_pumping, Wake, H};
use crate::window::WM_APP_STOP;

/// One app's pipe ends. `app_in` and `app_out` are inheritable and go to the app through the
/// handle list; the supervisor's two ends are not inheritable.
pub struct Pair {
    pub app_in: H,
    pub app_out: H,
    pub forward_write: H,
    pub ack_read: H,
}

pub fn create() -> windows::core::Result<Pair> {
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: std::ptr::null_mut(),
        bInheritHandle: true.into(),
    };
    let (mut in_r, mut in_w, mut out_r, mut out_w) = (
        HANDLE::default(),
        HANDLE::default(),
        HANDLE::default(),
        HANDLE::default(),
    );
    unsafe {
        CreatePipe(&mut in_r, &mut in_w, Some(&sa), PIPE_BUFFER)?;
        if let Err(e) = CreatePipe(&mut out_r, &mut out_w, Some(&sa), PIPE_BUFFER) {
            H::of(in_r).close();
            H::of(in_w).close();
            return Err(e);
        }
        let private = SetHandleInformation(in_w, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0))
            .and_then(|_| SetHandleInformation(out_r, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0)));
        if let Err(e) = private {
            for h in [in_r, in_w, out_r, out_w] {
                H::of(h).close();
            }
            return Err(e);
        }
    }
    Ok(Pair {
        app_in: H::of(in_r),
        app_out: H::of(out_w),
        forward_write: H::of(in_w),
        ack_read: H::of(out_r),
    })
}

/// One app's two threads. `stop` makes `relay` close its own write end, so the app sees its pipe
/// break; the events are closed only once both threads are gone, so no handle value is
/// used after it is closed.
pub struct Threads {
    pub stop: H,
    pub ended: H,
    relay: JoinHandle<()>,
    acks: JoinHandle<()>,
}

impl Threads {
    /// Asks `relay` to close its end. The stop path calls it while the app still runs.
    pub fn stop_relay(&self) {
        unsafe {
            let _ = SetEvent(self.stop.get());
        }
    }

    /// After the app's job is empty: stops `relay`, waits for both threads (bounded 2 s, pumping),
    /// then closes the events. A thread still running then is logged and its events are left open.
    pub fn finish(self, gen: u32) {
        self.stop_relay();
        let handles = [
            HANDLE(self.relay.as_raw_handle()),
            HANDLE(self.acks.as_raw_handle()),
        ];
        close_after(gen, &handles, self.stop, self.ended);
    }
}

/// Waits for `threads` (bounded 2 s, pumping), then closes the events; a thread still running is
/// logged and its events are left open, so no handle value is used after it is closed.
fn close_after(gen: u32, threads: &[HANDLE], stop: H, ended: H) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    let mut left: Vec<HANDLE> = threads.to_vec();
    while !left.is_empty() {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        match wait_pumping(&left, Some(remaining), false) {
            Wake::Handle(i) => {
                left.remove(i);
            }
            _ => break,
        }
    }
    if left.is_empty() {
        stop.close();
        ended.close();
    } else {
        log::line(&format!("gen={gen}: a pipe thread had not ended 2 s after the job emptied; its events stay open"));
    }
}

/// What `start` leaves when it fails with `relay` already running: `relay` owns the forward pipe's
/// write end and waits on `stop`. `finish` it once the app's job is ended, as `Threads` are.
pub struct Partial {
    stop: H,
    ended: H,
    relay: JoinHandle<()>,
}

impl Partial {
    pub fn finish(self, gen: u32) {
        unsafe {
            let _ = SetEvent(self.stop.get());
        }
        close_after(
            gen,
            &[HANDLE(self.relay.as_raw_handle())],
            self.stop,
            self.ended,
        );
    }
}

/// Runs `body` until it returns, restarting it after each caught panic.
fn guarded(name: &'static str, mut body: impl FnMut()) {
    loop {
        match catch_unwind(AssertUnwindSafe(&mut body)) {
            Ok(()) => return,
            Err(_) => {
                log::line(&format!("a panic in {name} was caught: its loop restarts"));
                if third_panic_in_ten_seconds(name) {
                    log::line(&format!(
                        "three panics in {name} within 10 s: the stop path"
                    ));
                    // The flag first: a message posted to the main thread with no window is
                    // dispatched to nothing, so only the flag tells its wait why it woke.
                    sup()
                        .stop_requested
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                    let hwnd = sup().hwnd.load(std::sync::atomic::Ordering::SeqCst);
                    let main = sup().main_thread;
                    unsafe {
                        if hwnd == 0 {
                            let _ = PostThreadMessageW(main, WM_APP_STOP, WPARAM(0), LPARAM(0));
                        } else {
                            let _ = PostMessageW(
                                Some(HWND(hwnd as *mut _)),
                                WM_APP_STOP,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                    }
                    return;
                }
            }
        }
    }
}

/// Starts one app's `relay` and `acks`. `relay` writes `Hello` first, then every queued forward
/// not yet written to this app, then each new one as the window queues it. `acks` reads `Ack` and
/// `Quitting` until the pipe ends, then sets `ended`, this generation's own "pipe ended"
/// event.
///
/// On a failure it owns what it was handed: every handle is closed, except that a `relay` already
/// running keeps the forward pipe's write end until it is stopped, which the returned `Partial`
/// does after the caller ends the app's job (a write to a live app could still block it).
pub fn start(
    gen: u32,
    forward_write: H,
    ack_read: H,
    hello: Frame,
) -> Result<Threads, (std::io::Error, Option<Partial>)> {
    let os = |e: windows::core::Error| std::io::Error::from_raw_os_error(e.code().0 & 0xFFFF);
    let event = || unsafe { CreateEventW(None, true, false, None) }.map(H::of);
    let stop = match event() {
        Ok(h) => h,
        Err(e) => {
            forward_write.close();
            ack_read.close();
            return Err((os(e), None));
        }
    };
    let ended = match event() {
        Ok(h) => h,
        Err(e) => {
            for h in [stop, forward_write, ack_read] {
                h.close();
            }
            return Err((os(e), None));
        }
    };
    let relay = std::thread::Builder::new()
        .name("relay".into())
        .spawn(move || {
            let mut file = Some(unsafe { File::from_raw_handle(forward_write.get().0) });
            let mut hello = Some(hello.encode());
            guarded("relay", || relay_body(gen, &mut file, &mut hello, stop));
        });
    let relay = match relay {
        Ok(j) => j,
        Err(e) => {
            for h in [stop, ended, forward_write, ack_read] {
                h.close();
            }
            return Err((e, None));
        }
    };
    let acks = if crate::state::injected("acks-spawn") {
        Err(std::io::Error::other(
            "an injected test failure at acks-spawn",
        ))
    } else {
        std::thread::Builder::new()
            .name("acks".into())
            .spawn(move || {
                let mut file = unsafe { File::from_raw_handle(ack_read.get().0) };
                let mut done = false;
                guarded("acks", || acks_body(gen, &mut file, &mut done));
                drop(file);
                {
                    let mut st = lock();
                    if st.gen.number == gen {
                        st.gen.pipe_ended = true;
                    }
                }
                log::line(&format!("gen={gen}: the acknowledgement pipe ended"));
                unsafe {
                    let _ = SetEvent(ended.get());
                }
            })
    };
    let acks = match acks {
        Ok(j) => j,
        Err(e) => {
            ack_read.close();
            return Err((e, Some(Partial { stop, ended, relay })));
        }
    };
    Ok(Threads {
        stop,
        ended,
        relay,
        acks,
    })
}

fn relay_body(gen: u32, file: &mut Option<File>, hello: &mut Option<Vec<u8>>, stop: H) {
    if let Some(bytes) = hello.take() {
        if let Some(f) = file.as_mut() {
            if let Err(e) = f.write_all(&bytes) {
                log::line(&format!("gen={gen}: Hello could not be written: {e}"));
                // Dropping the file closes the pipe, which is this thread's end of it either way.
                *file = None;
                log::line(&format!("gen={gen}: relay closed the forward pipe"));
            }
        }
    }
    loop {
        loop {
            maybe_panic("relay");
            let Some(f) = file.as_mut() else { break };
            let Some(e) = lock().queue.take_unwritten(gen) else {
                break;
            };
            let frame = Frame::Forward {
                id: e.id,
                origin: e.origin,
                payload: e.payload,
            };
            match f.write_all(&frame.encode()) {
                Ok(()) => log::line(&format!("gen={gen}: forward written id={}", e.id)),
                Err(err) => {
                    lock().queue.unwrite(e.id);
                    log::line(&format!(
                        "gen={gen}: forward id={} not written ({err}): it stays for the next app",
                        e.id
                    ));
                    *file = None;
                }
            }
        }
        let handles = [stop.get(), sup().queue_event.get()];
        let r = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
        // Anything but the queue event (the stop event, or a failed wait) ends this relay.
        if r.0 != WAIT_OBJECT_0.0 + 1 {
            if file.take().is_some() {
                log::line(&format!("gen={gen}: relay closed the forward pipe"));
            }
            return;
        }
    }
}

fn acks_body(gen: u32, file: &mut File, done: &mut bool) {
    while !*done {
        match read_frame(file) {
            Ok(Frame::Ack { id }) => {
                maybe_panic("acks");
                let known = lock().queue.ack(id);
                log::line(&format!(
                    "gen={gen}: ack id={id}{}",
                    if known { "" } else { " (not waiting)" }
                ));
            }
            Ok(Frame::Quitting {
                restart,
                session_ending,
            }) => {
                let mut st = lock();
                if st.gen.number == gen {
                    st.gen.mark = Some(Mark {
                        restart,
                        session_ending,
                    });
                }
                drop(st);
                log::line(&format!(
                    "gen={gen}: Quitting restart={restart} session_ending={session_ending}"
                ));
            }
            Ok(other) => log::line(&format!(
                "gen={gen}: an unexpected frame from the app was ignored: {other:?}"
            )),
            Err(ReadError::End) => *done = true,
            Err(e) => {
                log::line(&format!(
                    "gen={gen}: the acknowledgement pipe broke its framing ({e:?}): reading stops"
                ));
                *done = true;
            }
        }
    }
}
