//! `Core::build` builds, starts nothing, sets nothing process-wide; start and shutdown run once.

use flashrail_core::core::SHUTDOWN_BOUND;
use flashrail_core::main_thread::{NotMainThread, OnMain};
use flashrail_core::threads::Writes;

use crate::support::{children, core_in, SPAWNING};

/// A core built in private mode refuses the microphone before anything has
/// started, and one with dictation history off keeps no transcript: both
/// halves are set from the preferences file at build.
#[test]
fn build_applies_private_mode_to_dictation() {
    let temp = crate::support::data_dir();
    std::fs::write(
        temp.path().join("preferences.json"),
        r#"{ "privacy": { "paused": true }, "dictation": { "keepHistory": false, "retainDays": 3 } }"#,
    )
    .expect("the preferences are written");
    let built = core_in(temp.path());
    let dictation = &built.core.dictation;

    assert!(
        matches!(
            dictation.may_listen(),
            Err(flashrail_core::dictation::error::DictationError::Validation(said))
                if said == flashrail_core::privacy::REFUSED_LISTENING
        ),
        "private mode let the microphone open"
    );
    assert!(dictation.start(built.core).is_err(), "a dictation started in private mode");
    assert_eq!(built.platform.recording(), 0, "the microphone was opened");
    assert!(
        !built
            .platform
            .calls()
            .iter()
            .any(|call| matches!(call, flashrail_core::platform::PlatformCall::RecordMicrophone(_))),
        "a recording was asked for"
    );
    assert!(!dictation.is_listening());
    let settings = dictation.settings();
    assert!(!settings.keep_history, "a transcript would be kept with history off");
    assert_eq!(settings.retain_days, 3);
}

/// A brain future driven through the core runs on the core's runtime, whatever
/// thread asked; one waited for on the UI thread is refused unstarted; after
/// the shutdown, nothing runs.
#[test]
fn run_drives_brain_work_on_the_runtime() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;

    // Timers are the runtime's own: awaited anywhere else, this panics.
    let on = core.wait(async {
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        std::thread::current().name().map(str::to_string)
    });
    assert_eq!(on, Some(Some(flashrail_core::threads::WORKER_NAME.to_string())));

    let ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let marked = ran.clone();
    let on_ui = std::thread::spawn(move || {
        flashrail_core::main_thread::mark();
        core.wait(async move { marked.store(true, std::sync::atomic::Ordering::SeqCst) })
    })
    .join()
    .expect("the UI thread's wait returned");
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert_eq!(on_ui, None);
    assert!(!ran.load(std::sync::atomic::Ordering::SeqCst), "work waited on from the UI thread ran");

    core.shutdown();
    let late = ran.clone();
    assert_eq!(
        core.wait(async move { late.store(true, std::sync::atomic::Ordering::SeqCst) }),
        None
    );
    assert!(!ran.load(std::sync::atomic::Ordering::SeqCst), "work ran after the shutdown");
}

/// After the shutdown nothing starts: no helper process, and no call outside the register.
#[test]
fn nothing_starts_after_shutdown() {
    let _alone = SPAWNING.lock().unwrap_or_else(|p| p.into_inner());
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    core.shutdown();
    let before = children();

    let mut spec = flashrail_core::helper::Spec::new("cmd.exe");
    spec.arg("/c").arg("exit 0");
    let refused = core.spawn_helper(&spec, None);
    assert!(
        refused.as_ref().is_err_and(|err| !err.jobs),
        "a helper started after the shutdown"
    );
    assert!(core.spawn_helper_async(&spec, None).is_err(), "an async helper started after the shutdown");

    let ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let marked = ran.clone();
    let call = flashrail_core::threads::abandonable(&core.threads.quitting(), "flashrail-test-late-call", move || {
        marked.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    assert!(call.is_err(), "a call outside the register started after the shutdown");
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(!ran.load(std::sync::atomic::Ordering::SeqCst), "the late call ran");

    let started: Vec<u32> = children().into_iter().filter(|pid| !before.contains(pid)).collect();
    assert!(started.is_empty(), "a process started after the shutdown: {started:?}");
}

#[test]
fn build_starts_nothing() {
    let _alone = SPAWNING.lock().unwrap_or_else(|p| p.into_inner());
    let temp = crate::support::data_dir();
    let before = children();

    let built = core_in(temp.path());

    assert!(!built.core.started(), "build must not start the core");
    assert!(
        built.core.threads.live().is_empty(),
        "build started threads: {:?}",
        built.core.threads.live()
    );
    // Only a new child counts: one an earlier case ended may still be
    // leaving the process table while this case runs.
    let started: Vec<u32> = children().into_iter().filter(|pid| !before.contains(pid)).collect();
    assert!(started.is_empty(), "build started a process: {started:?}");
    assert!(built.shell.calls().is_empty(), "build asked the presenter for something");
    assert!(built.platform.calls().is_empty(), "build asked the platform for something");
}

/// A thread that never initialised COM reads as not initialised, or, once
/// another thread of the process has joined the multithreaded apartment and
/// stayed in it (the virtual-desktop reading does, for good), as an implicit
/// member of that apartment. Either says this thread initialised nothing.
#[test]
fn build_leaves_the_calling_thread_without_com() {
    use windows::Win32::System::Com::{
        CoGetApartmentType, APTTYPE, APTTYPEQUALIFIER, APTTYPEQUALIFIER_IMPLICIT_MTA, APTTYPE_MTA,
    };

    let apartment = std::thread::spawn(|| {
        let temp = crate::support::data_dir();
        let _built = core_in(temp.path());
        let mut kind = APTTYPE::default();
        let mut qualifier = APTTYPEQUALIFIER::default();
        // SAFETY: two out-parameters.
        match unsafe { CoGetApartmentType(&mut kind, &mut qualifier) } {
            Err(err) => Err(err.code()),
            Ok(()) => Ok((kind, qualifier)),
        }
    })
    .join()
    .expect("the build thread");

    assert!(
        apartment == Err(windows::Win32::Foundation::CO_E_NOTINITIALIZED)
            || apartment == Ok((APTTYPE_MTA, APTTYPEQUALIFIER_IMPLICIT_MTA)),
        "Core::build initialised COM on the thread that called it: {apartment:?}"
    );
}

#[test]
fn two_cores_keep_to_their_own_folders() {
    let a = crate::support::data_dir();
    let b = crate::support::data_dir();

    let first = core_in(a.path());
    let second = core_in(b.path());

    assert_eq!(first.core.paths.data_dir(), a.path());
    assert_eq!(second.core.paths.data_dir(), b.path());
    assert!(
        flashrail_core::log::path().is_none(),
        "Core::build opened the log, a process-wide file every later core would write into"
    );
}

#[test]
fn a_start_racing_the_shutdown_starts_nothing() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    // A thread that does not watch its stop and ends only when this case lets it go (or this
    // case ends, dropping `release`): the shutdown waits on it, up to its own bound, instead
    // of on an 800 ms sleep this case had to outrun.
    let (release, let_go) = std::sync::mpsc::channel::<()>();
    built
        .core
        .threads
        .spawn("flashrail-test-slow-to-stop", Writes::No, move |_| {
            let _ = let_go.recv();
        })
        .expect("a thread starts before the stop");

    let core = built.core;
    let stopper = std::thread::spawn(move || {
        core.shutdown();
    });
    // The shutdown begins on its own thread, which a loaded machine may not have run yet. The
    // bound only turns a core that never says so into a failure rather than a hang.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !core.stopping() {
        assert!(
            std::time::Instant::now() < deadline,
            "the shutdown had begun and the core did not say so"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(!core.start(), "a start during the shutdown started");
    drop(release);
    stopper.join().expect("the shutdown thread");
}

#[test]
fn start_runs_once() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());

    assert!(built.core.start(), "the first start starts");
    assert!(!built.core.start(), "a second start does nothing");
    assert!(built.core.started());
}

#[test]
fn shutdown_runs_once_and_refuses_new_threads() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());

    built
        .core
        .threads
        .spawn("flashrail-test-cooperative", Writes::Yes, |stop| {
            stop.wait_until(std::time::Instant::now() + std::time::Duration::from_secs(30));
        })
        .expect("a thread starts before the stop");

    let started = std::time::Instant::now();
    let first = built.core.shutdown().clone();
    assert!(
        started.elapsed() < SHUTDOWN_BOUND,
        "a thread that watches its stop must not make the shutdown wait out its bound"
    );
    assert!(first.not_stopped.is_empty(), "{first:?}");
    assert_eq!(built.core.shutdown(), &first, "a second shutdown is the first one's report");
    assert!(built.core.stopping());
    assert!(
        built
            .core
            .threads
            .spawn("flashrail-test-late", Writes::No, |_| {})
            .is_err(),
        "a thread started during shutdown was allowed"
    );
    assert!(!built.core.start(), "a core that was shut down starts nothing");
}

#[test]
fn the_session_job_is_set_once() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());

    let first_name = crate::support::unique("first");
    let first = flashrail_core::job::SessionJob::create(&first_name).expect("a job");
    let second = flashrail_core::job::SessionJob::create(&crate::support::unique("second")).expect("a job");
    assert!(built.core.set_session_job(first).is_ok());
    assert!(built.core.set_session_job(second).is_err());
    assert_eq!(built.core.session_job().map(|j| j.name()), Some(first_name.as_str()));
}

#[test]
fn on_main_refuses_another_thread() {
    let value = std::sync::Arc::new(OnMain::new(String::from("tray")));
    assert_eq!(value.get().map(String::as_str), Ok("tray"));

    let elsewhere = value.clone();
    let answer = std::thread::spawn(move || elsewhere.get().map(|s| s.len()))
        .join()
        .expect("the other thread");
    assert_eq!(answer, Err(NotMainThread));
}

#[test]
fn on_main_dropped_on_another_thread_leaks_without_running_its_drop() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    struct Noisy(Arc<AtomicBool>);
    impl Drop for Noisy {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    let dropped = Arc::new(AtomicBool::new(false));
    let value = OnMain::new(Noisy(dropped.clone()));
    std::thread::spawn(move || drop(value))
        .join()
        .expect("dropping on another thread does not panic");
    assert!(
        !dropped.load(Ordering::SeqCst),
        "the value's own drop ran on a thread that does not own it"
    );

    let here = Arc::new(AtomicBool::new(false));
    drop(OnMain::new(Noisy(here.clone())));
    assert!(here.load(Ordering::SeqCst), "dropped on its own thread, the value is dropped");
}
