//! The two ways the supervisor ends: a clean exit after a quit or an end, and the stop
//! path with its notice. Both release the mutex before the window is destroyed, so a
//! peer that was answered 2 becomes the next supervisor, and both end by `self_exit` after the log
//! closes.

use std::time::Duration;

use flashrail_supervisor::self_exit;
use windows::core::HSTRING;
use windows::Win32::Foundation::GetLastError;
use windows::Win32::System::Threading::ReleaseMutex;
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, MB_ICONWARNING, MB_OK, MB_SETFOREGROUND, MB_TOPMOST,
};

use crate::log;
use crate::spawn::{self, Running};
use crate::state::{lock, sup};
use crate::sys::{utc_now, wait_pumping, write_replacing};
use crate::window;

fn release_and_destroy() {
    let s = sup();
    let pause = s.th.pause_at_exit;
    if !pause.is_zero() {
        let _ = wait_pumping(&[], Some(pause), false);
    }
    unsafe {
        let _ = ReleaseMutex(s.mutex.get());
    }
    s.mutex.close();
    log::line("released the mutex");
    window::destroy();
}

/// After `Quit` with nothing pending, or `End`: the window was marked closed under the queue lock by
/// the caller. Exit 0.
pub fn exit_clean(reason: &str) -> ! {
    log::line(&format!("exit: {reason}"));
    release_and_destroy();
    log::line("supervisor exits 0");
    log::close();
    self_exit(0)
}

/// The stop path, shared by a guard stop, a spawn failure, an orphan holder that does not match, and
/// a supervisor panic: closed; a running app left to quit on its broken pipe for the quit
/// bound, then its job ended and emptied; `last-exit`; release; destroy; the notice, unless the
/// session is ending; exit 1.
pub fn stop(reason: &str, running: Option<Running>, last_exit: Option<(u32, Duration)>) -> ! {
    let ending = {
        let mut st = lock();
        st.gen.closed = true;
        let dropped = st.queue.drain_all();
        let ending = st.ending;
        drop(st);
        for e in dropped {
            log::line(&format!("stop: forward id={} dropped", e.id));
        }
        ending
    };
    log::line(&format!("stop: {reason}"));
    let mut last = last_exit;
    if let Some(run) = running {
        run.threads.stop_relay();
        let quit = wait_pumping(&[run.process.get()], Some(sup().th.quit_bound), false);
        log::line(&format!(
            "stop: the running app pid={} {}",
            run.pid,
            match quit {
                crate::sys::Wake::Handle(_) => "quit on its broken pipe",
                _ => "did not quit within the bound: its job ends it",
            }
        ));
        spawn::end_job(run.job, run.gen, run.pid);
        let mut code = 0u32;
        unsafe {
            let _ =
                windows::Win32::System::Threading::GetExitCodeProcess(run.process.get(), &mut code);
        }
        last = last.or(Some((code, run.started.elapsed())));
        run.process.close();
        run.threads.finish(run.gen);
    }
    let record = match last {
        Some((code, up)) => format!(
            "code={code:#x}; uptime_ms={}; reason={reason}; at={}\n",
            up.as_millis(),
            utc_now()
        ),
        None => format!(
            "code=none; uptime_ms=0; reason={reason}; at={}\n",
            utc_now()
        ),
    };
    let _ = write_replacing(&sup().ident.last_exit_path(), &record);
    release_and_destroy();
    if !ending {
        notice();
    }
    log::line("supervisor exits 1");
    log::close();
    self_exit(1)
}

/// One message box naming the log, after the release so a new launch works while it shows. On
/// top of every window, and up until it is dismissed, under a test instance too; the log says
/// when it was shown and when it was dismissed, so a case finds it and closes it.
fn notice() {
    let s = sup();
    let path = s.ident.log_path();
    let text = format!(
        "Flashrail stopped and will not start again by itself. The log is at {}.",
        path.display()
    );
    log::line(&format!("stop-notice: shown: {text}"));
    let answer = unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(text),
            &HSTRING::from("Flashrail"),
            MB_OK | MB_ICONWARNING | MB_SETFOREGROUND | MB_TOPMOST,
        )
    };
    if answer.0 == 0 {
        let error = unsafe { GetLastError() }.0;
        log::line(&format!("stop-notice: could not be shown: error {error}"));
    } else {
        log::line("stop-notice: dismissed");
    }
}
