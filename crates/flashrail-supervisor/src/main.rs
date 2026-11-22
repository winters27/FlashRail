//! `flashrail.exe`, the supervisor: Flashrail's one program to the outside. It owns single
//! instance and recovery and starts `flashrail-app.exe` inside a session job.
//! Three threads at rest, each blocked: main (the window and the wait), `relay` and `acks`.

#![windows_subsystem = "windows"]

mod foreground;
mod log;
mod mcp;
mod orphan;
mod peer;
mod pipes;
mod spawn;
mod state;
mod stop;
mod sys;
mod window;

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Mutex;
use std::time::Instant;

use flashrail_supervisor::decide::{after_quit, decide, AfterQuit, AppExit, Guard, Outcome};
use flashrail_supervisor::frames::Origin;
use flashrail_supervisor::{claim, flags, identity, Thresholds, PIPE_END_BOUND, SHUTDOWN_LEVEL};
use windows::Win32::System::Threading::{
    GetExitCodeProcess, GetProcessShutdownParameters, SetProcessShutdownParameters,
};

use crate::spawn::{Kind, Running};
use crate::state::{lock, sup};
use crate::sys::{wait_pumping, Wake};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    // Step 0: nothing else has run.
    if args.get(1).map(String::as_str) == Some(flags::MCP) {
        mcp::run(&args[2..]);
    }
    // Step 1.
    let ident = identity();
    if let Err(why) = flashrail_supervisor::retired_variables(ident.install, &|k| {
        std::env::var(k).ok()
    }) {
        eprintln!("flashrail: {why}");
        flashrail_supervisor::self_exit(flashrail_supervisor::code::REFUSED)
    }
    let th = Thresholds::resolve(ident.install, &|k| std::env::var(k).ok());
    match flags::before_the_claim(&args) {
        Some(flags::QUIT) => peer::quit(&ident, &th, &args),
        Some(flags::MEMORY) => peer::memory(&ident, &args),
        _ => {}
    }
    // Step 2: told about end-session before the app, then the claim.
    unsafe {
        let _ = SetProcessShutdownParameters(SHUTDOWN_LEVEL, 0);
    }
    let mutex = peer::claim(&ident, &th, &args);
    state::init(ident, th, mutex);
    let r = catch_unwind(AssertUnwindSafe(|| supervise(&args)));
    let reason = match r {
        Ok(never) => match never {},
        Err(_) => "a panic in the supervisor's main thread",
    };
    // `main`'s guard takes the stop path with the app that runs, if any.
    let running = current().take();
    stop::stop(reason, running, None)
}

enum Never {}

/// The app that runs now, so the stop path after a main-thread panic still finds it.
static CURRENT: Mutex<Option<Running>> = Mutex::new(None);

fn current() -> std::sync::MutexGuard<'static, Option<Running>> {
    CURRENT.lock().unwrap_or_else(|p| p.into_inner())
}

fn supervise(args: &[String]) -> Never {
    let s = sup();
    // Step 3.
    log::open(s.ident.log_path());
    peer::rotate(&s.ident);
    log::line(&format!(
        "supervisor starts: build={} install={:?} id={}",
        flashrail_supervisor::BUILD,
        s.ident.install,
        s.ident.id
    ));
    log::line(&s.th.line());
    let (mut level, mut flags_out) = (0u32, 0u32);
    unsafe {
        let _ = GetProcessShutdownParameters(&mut level, &mut flags_out);
    }
    log::line(&format!("shutdown level={level:#x}"));
    let mut previous_exit = std::fs::read_to_string(s.ident.last_exit_path())
        .ok()
        .map(|t| t.trim().to_string());
    let _ = std::fs::remove_file(s.ident.last_exit_path());
    let forwards_enabled = window::create().is_some();
    if !forwards_enabled {
        log::line("the forward window could not be created: running without forwards");
    }
    let cwd = std::env::current_dir()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let first = claim::payload(&cwd, args);
    let first = String::from_utf8_lossy(&first[..first.len() - 1]).into_owned();
    if let flashrail_supervisor::queue::Push::Queued(id) = lock().queue.push(Origin::Start, first) {
        log::line(&format!(
            "the first launch is forward id={id}, origin Start"
        ));
    }
    state::maybe_panic("main");
    // Step 4.
    if let Err(reason) = orphan::check() {
        stop::stop(&reason, None, None);
    }
    // Steps 5 and 6.
    let mut guard = Guard::new(s.th.gate, s.th.min_uptime, s.th.window);
    let mut kind = Kind::Plain;
    let mut gen = 0u32;
    loop {
        // `ending` can be set while the window pumps (the orphan wait, the pipe wait, the job wait),
        // after the decision to spawn was made: every spawn reads it again.
        if lock().ending {
            end("the session is ending: nothing is started");
        }
        gen += 1;
        let run = match spawn::spawn_app(gen, kind, forwards_enabled, previous_exit.take()) {
            Ok(run) => run,
            Err(e) => {
                log::line(&format!("gen={gen}: {e}"));
                let exit = AppExit {
                    code: u32::MAX,
                    uptime: std::time::Duration::ZERO,
                    spawn_error: Some(e),
                };
                let ending = lock().ending;
                match decide(&exit, None, ending, &guard, Instant::now()) {
                    Outcome::End(r) => end(&r),
                    Outcome::Stop(r) => stop::stop(&r, None, None),
                    other => stop::stop(
                        &format!("unexpected outcome after a failed spawn: {other:?}"),
                        None,
                        None,
                    ),
                }
            }
        };
        let (process, ended, started) = (run.process, run.threads.ended, run.started);
        *current() = Some(run);
        if wait_pumping(&[process.get()], None, true) == Wake::Stop {
            let running = current().take();
            stop::stop(
                "three panics in one supervisor thread within 10 s",
                running,
                None,
            );
        }
        let mut code = 0u32;
        unsafe {
            let _ = GetExitCodeProcess(process.get(), &mut code);
        }
        let uptime = started.elapsed();
        log::line(&format!(
            "gen={gen}: app exited code={code:#x} uptime_ms={}",
            uptime.as_millis()
        ));
        // A mark or acknowledgement written just before the exit counts.
        if wait_pumping(&[ended.get()], Some(PIPE_END_BOUND), false) != Wake::Handle(0) {
            log::line(&format!(
                "gen={gen}: the acknowledgement pipe had not ended {} ms after the exit",
                PIPE_END_BOUND.as_millis()
            ));
        }
        let (mark, ending) = {
            let st = lock();
            (st.gen.mark, st.ending)
        };
        let exit = AppExit {
            code,
            uptime,
            spawn_error: None,
        };
        let outcome = decide(&exit, mark, ending, &guard, Instant::now());
        log::line(&format!("gen={gen}: decide code={code:#x} uptime_ms={} mark={mark:?} ending={ending}: {outcome:?}", uptime.as_millis()));
        // The window keeps pumping while the job empties.
        if !s.th.pause_job_wait.is_zero() {
            let _ = wait_pumping(&[], Some(s.th.pause_job_wait), false);
        }
        if let Some(run) = current().take() {
            finish(run);
        }
        match outcome {
            Outcome::Respawn(_) => {
                replay();
                guard.record_respawn(Instant::now(), uptime);
                kind = Kind::Restarted;
            }
            Outcome::Relaunch(_) => {
                replay();
                guard.record_relaunch(Instant::now());
                kind = Kind::AfterCrash;
                previous_exit = Some(format!("code={code:#x}; uptime_ms={}", uptime.as_millis()));
            }
            Outcome::Quit(r) => {
                // The second read, under the queue lock. A forward the quitting app was given
                // reaches one more app at most, as on a respawn: one whose handling quits the app
                // would otherwise start a fresh app for ever.
                let mut st = lock();
                let dropped = st.queue.prepare_replay();
                let next = after_quit(st.queue.len());
                if next == AfterQuit::Exit {
                    st.gen.closed = true;
                }
                drop(st);
                log_dropped(dropped);
                match next {
                    AfterQuit::FreshApp => {
                        log::line(&format!(
                            "gen={gen}: {r}; unacknowledged forwards start a fresh app, uncounted"
                        ));
                        kind = Kind::Plain;
                    }
                    AfterQuit::Exit => stop::exit_clean(&r),
                }
            }
            Outcome::End(r) => end(&r),
            Outcome::Stop(r) => stop::stop(&r, None, Some((code, uptime))),
        }
    }
}

/// The job ended and emptied, then the pipe threads finished.
fn finish(run: Running) {
    spawn::end_job(run.job, run.gen, run.pid);
    run.process.close();
    run.threads.finish(run.gen);
}

/// Before a respawn or relaunch: what was replayed once already is dropped and logged.
fn replay() {
    let dropped = lock().queue.prepare_replay();
    log_dropped(dropped);
}

fn log_dropped(dropped: Vec<flashrail_supervisor::queue::Entry>) {
    for e in dropped {
        log::line(&format!(
            "forward id={} dropped: it was already replayed once",
            e.id
        ));
    }
}

/// `End`: every unacknowledged forward dropped and logged, closed, exit 0.
fn end(reason: &str) -> ! {
    let dropped = {
        let mut st = lock();
        st.gen.closed = true;
        st.queue.drain_all()
    };
    for e in dropped {
        log::line(&format!("forward id={} dropped: {reason}", e.id));
    }
    stop::exit_clean(reason)
}
