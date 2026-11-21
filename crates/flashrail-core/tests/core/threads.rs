//! The thread register: named threads, a stop each watches, one shared deadline, and the runtime's count.

use std::time::{Duration, Instant};

use flashrail_core::threads::{abandonable, Threads, Writes, ABANDONED_POLL, WORKER_NAME};

#[test]
fn a_registered_thread_carries_its_name_and_is_listed_until_it_ends() {
    let threads = Threads::new().expect("a runtime");
    let (tx, rx) = std::sync::mpsc::channel();
    threads
        .spawn("flashrail-test-named", Writes::No, move |stop| {
            let _ = tx.send(std::thread::current().name().map(str::to_string));
            stop.wait_until(Instant::now() + Duration::from_secs(30));
        })
        .expect("the thread starts");

    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)).expect("the thread ran"),
        Some("flashrail-test-named".to_string())
    );
    assert_eq!(threads.live(), vec![("flashrail-test-named".to_string(), Writes::No)]);
    let report = threads.stop_all(Instant::now() + Duration::from_secs(2));
    assert!(report.not_stopped.is_empty(), "{report:?}");
}

#[test]
fn a_writer_that_ignores_its_stop_is_reported_at_the_deadline() {
    let threads = Threads::new().expect("a runtime");
    threads
        .spawn("flashrail-test-stubborn", Writes::Yes, |_| {
            std::thread::sleep(Duration::from_secs(3));
        })
        .expect("the thread starts");
    threads
        .spawn("flashrail-test-polite", Writes::Yes, |stop| {
            stop.wait_until(Instant::now() + Duration::from_secs(30));
        })
        .expect("the thread starts");

    let started = Instant::now();
    let report = threads.stop_all(Instant::now() + Duration::from_millis(300));

    assert!(started.elapsed() < Duration::from_secs(2), "the deadline was not kept");
    assert_eq!(report.not_stopped, vec!["flashrail-test-stubborn".to_string()]);
    assert_eq!(report.writers_not_stopped, vec!["flashrail-test-stubborn".to_string()]);
}

#[test]
fn a_thread_blocked_on_a_channel_is_woken_by_its_stop() {
    let threads = Threads::new().expect("a runtime");
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let (ready, waiting) = std::sync::mpsc::channel();
    threads
        .spawn("flashrail-test-channel", Writes::No, move |stop| {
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

/// A quit during a call nothing can wake returns as soon as the waiter sees its stop.
#[test]
fn a_quit_does_not_wait_for_an_abandoned_call() {
    let threads = Threads::new().expect("a runtime");
    // Stands for a call blocked in the kernel: it ends only when this case lets it.
    let (release, stuck) = std::sync::mpsc::channel::<()>();
    let (entered, blocked) = std::sync::mpsc::channel();
    let call = abandonable(&threads.quitting(), "flashrail-test-stuck-call", move || {
        let _ = entered.send(());
        let _ = stuck.recv();
        true
    })
    .expect("the call starts");
    let (answered, answer) = std::sync::mpsc::channel();
    threads
        .spawn("flashrail-test-stuck-waiter", Writes::Yes, move |stop| {
            let _ = answered.send(call.wait(&stop, None));
        })
        .expect("the waiter starts");
    blocked.recv_timeout(Duration::from_secs(5)).expect("the call is under way");

    let started = Instant::now();
    let report = threads.stop_all(started + Duration::from_secs(2));
    let took = started.elapsed();

    assert!(report.not_stopped.is_empty(), "{report:?}");
    // The waiter looks every ABANDONED_POLL; the rest is the runtime's own stop.
    assert!(
        took < ABANDONED_POLL + Duration::from_millis(480),
        "the quit took {took:?} with a call stuck, where the waiter looks every {ABANDONED_POLL:?}"
    );
    assert_eq!(answer.try_recv(), Ok(None), "the waiter gave up on the answer");
    drop(release);
}

/// An answer that comes in time reaches its waiter; one that does not is given up on.
#[test]
fn an_abandoned_call_answers_its_waiter_in_time_or_not_at_all() {
    let stop = flashrail_core::threads::Stop::default();
    assert_eq!(
        abandonable(&stop, "flashrail-test-quick-call", || 7)
            .expect("the call starts")
            .wait(&stop, Some(Duration::from_secs(5))),
        Some(7)
    );

    let (release, stuck) = std::sync::mpsc::channel::<()>();
    let started = Instant::now();
    let late = abandonable(&stop, "flashrail-test-late-call", move || stuck.recv().is_ok())
        .expect("the call starts")
        .wait(&stop, Some(Duration::from_millis(100)));
    assert_eq!(late, None, "no answer within the wait");
    assert!(started.elapsed() < Duration::from_secs(1), "the wait outlasted its bound");
    drop(release);
}

#[test]
fn a_wake_added_after_the_stop_runs_at_once() {
    let threads = Threads::new().expect("a runtime");
    let (tx, rx) = std::sync::mpsc::channel();
    let held = std::sync::Arc::new(std::sync::Mutex::new(None));
    let into = held.clone();
    threads
        .spawn("flashrail-test-late-wake", Writes::No, move |stop| {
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
        .spawn("flashrail-test-panics", Writes::No, |_| panic!("on purpose"))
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
    assert!(threads.spawn("flashrail-test-late", Writes::No, |_| {}).is_err());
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
    // Sized to the work, never to the machine's core count: every worker is a thread kept for
    // the life of the process. Blocking work keeps no thread past its own pool's idle time.
    let started = Instant::now() + Duration::from_secs(2);
    while threads.workers() < flashrail_core::threads::RUNTIME_WORKERS && Instant::now() < started {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        threads.workers(),
        flashrail_core::threads::RUNTIME_WORKERS,
        "the runtime's workers, on a machine of {:?} cores",
        std::thread::available_parallelism()
    );

    let report = threads.stop_all(Instant::now() + Duration::from_secs(2));
    let deadline = Instant::now() + Duration::from_secs(2);
    while threads.workers() > 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(threads.workers(), 0, "workers left after the stop: {report:?}");
}
