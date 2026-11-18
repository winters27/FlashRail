//! The thread register: named threads, a stop each watches, one shared deadline, and the runtime's count.

use std::time::{Duration, Instant};

use sill_core::threads::{Threads, Writes, WORKER_NAME};

#[test]
fn a_registered_thread_carries_its_name_and_is_listed_until_it_ends() {
    let threads = Threads::new().expect("a runtime");
    let (tx, rx) = std::sync::mpsc::channel();
    threads
        .spawn("sill-test-named", Writes::No, move |stop| {
            let _ = tx.send(std::thread::current().name().map(str::to_string));
            stop.wait_until(Instant::now() + Duration::from_secs(30));
        })
        .expect("the thread starts");

    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)).expect("the thread ran"),
        Some("sill-test-named".to_string())
    );
    assert_eq!(threads.live(), vec![("sill-test-named".to_string(), Writes::No)]);
    let report = threads.stop_all(Instant::now() + Duration::from_secs(2));
    assert!(report.not_stopped.is_empty(), "{report:?}");
}

#[test]
fn a_writer_that_ignores_its_stop_is_reported_at_the_deadline() {
    let threads = Threads::new().expect("a runtime");
    threads
        .spawn("sill-test-stubborn", Writes::Yes, |_| {
            std::thread::sleep(Duration::from_secs(3));
        })
        .expect("the thread starts");
    threads
        .spawn("sill-test-polite", Writes::Yes, |stop| {
            stop.wait_until(Instant::now() + Duration::from_secs(30));
        })
        .expect("the thread starts");

    let started = Instant::now();
    let report = threads.stop_all(Instant::now() + Duration::from_millis(300));

    assert!(started.elapsed() < Duration::from_secs(2), "the deadline was not kept");
    assert_eq!(report.not_stopped, vec!["sill-test-stubborn".to_string()]);
    assert_eq!(report.writers_not_stopped, vec!["sill-test-stubborn".to_string()]);
}

#[test]
fn a_thread_blocked_on_a_channel_is_woken_by_its_stop() {
    let threads = Threads::new().expect("a runtime");
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let (ready, waiting) = std::sync::mpsc::channel();
    threads
        .spawn("sill-test-channel", Writes::No, move |stop| {
            let wake = tx.clone();
            stop.on_raise(move || {
                let _ = wake.send(());
            });
            let _ = ready.send(());
            // Waits on the channel alone, as a watcher's loop does, and never on the flag.
            while rx.recv().is_ok() {
                if stop.requested() {
                    return;
                }
            }
        })
        .expect("the thread starts");
    waiting.recv_timeout(Duration::from_secs(5)).expect("the thread ran");

    let started = Instant::now();
    let report = threads.stop_all(Instant::now() + Duration::from_secs(2));

    assert!(report.not_stopped.is_empty(), "{report:?}");
    assert!(started.elapsed() < Duration::from_secs(1), "the stop waited for its deadline");
}

#[test]
fn a_wake_added_after_the_stop_runs_at_once() {
    let threads = Threads::new().expect("a runtime");
    let (tx, rx) = std::sync::mpsc::channel();
    let held = std::sync::Arc::new(std::sync::Mutex::new(None));
    let into = held.clone();
    threads
        .spawn("sill-test-late-wake", Writes::No, move |stop| {
            *into.lock().unwrap() = Some(stop.clone());
            stop.wait_until(Instant::now() + Duration::from_secs(30));
        })
        .expect("the thread starts");
    let report = threads.stop_all(Instant::now() + Duration::from_secs(2));
    assert!(report.not_stopped.is_empty(), "{report:?}");

    let late = held.lock().unwrap().clone().expect("the thread handed over its stop");
    late.on_raise(move || {
        let _ = tx.send(());
    });
    assert!(rx.try_recv().is_ok(), "a wake added to a raised stop did not run");
}

#[test]
fn a_panicking_thread_ends_alone_and_counts_as_stopped() {
    let threads = Threads::new().expect("a runtime");
    threads
        .spawn("sill-test-panics", Writes::No, |_| panic!("on purpose"))
        .expect("the thread starts");

    let deadline = Instant::now() + Duration::from_secs(5);
    while !threads.live().is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(threads.live().is_empty(), "the panicked thread is still listed");
    assert!(threads.stop_all(Instant::now()).not_stopped.is_empty());
}

#[test]
fn nothing_starts_once_the_stop_began() {
    let threads = Threads::new().expect("a runtime");
    threads.stop_all(Instant::now());
    assert!(threads.spawn("sill-test-late", Writes::No, |_| {}).is_err());
}

#[test]
fn runtime_workers_are_named_counted_and_stopped() {
    let threads = Threads::new().expect("a runtime");
    let name = threads
        .handle()
        .block_on(async {
            tokio::task::spawn(async { std::thread::current().name().map(str::to_string) })
                .await
                .expect("a task")
        });
    assert_eq!(name.as_deref(), Some(WORKER_NAME));
    assert!(threads.workers() > 0, "the runtime's workers were not counted");

    let report = threads.stop_all(Instant::now() + Duration::from_secs(2));
    let deadline = Instant::now() + Duration::from_secs(2);
    while threads.workers() > 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(threads.workers(), 0, "workers left after the stop: {report:?}");
}
