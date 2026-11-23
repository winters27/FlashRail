//! The thread register: named threads, a stop each watches, one shared deadline, and the runtime's count.

use std::time::{Duration, Instant};

use flashrail_core::threads::{abandonable, Threads, Writes, WORKER_NAME};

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
    // How long either thread below holds on without its stop: a stop that waited for one ends
    // no sooner, on any machine.
    const HOLDS: Duration = Duration::from_secs(30);

    // One that watches its stop ends at the raise and is not reported. It would otherwise hold
    // past the deadline, so only a thread that did not hear the stop can reach it.
    let threads = Threads::new().expect("a runtime");
    threads
        .spawn("flashrail-test-polite", Writes::Yes, |stop| {
            stop.wait_until(Instant::now() + HOLDS * 2);
        })
        .expect("the thread starts");
    let deadline = Instant::now() + HOLDS;
    let report = threads.stop_all(deadline);
    assert!(Instant::now() < deadline, "the polite thread held the stop to its deadline");
    assert!(report.not_stopped.is_empty(), "{report:?}");

    // One that ignores its stop is reported once the deadline passes, and the stop does not
    // wait for it: it holds until this case lets it go after the stop, or for HOLDS.
    let threads = Threads::new().expect("a runtime");
    let (release, let_go) = std::sync::mpsc::channel::<()>();
    threads
        .spawn("flashrail-test-stubborn", Writes::Yes, move |_| {
            let _ = let_go.recv_timeout(HOLDS);
        })
        .expect("the thread starts");
    let started = Instant::now();
    let report = threads.stop_all(Instant::now() + Duration::from_millis(300));
    let took = started.elapsed();
    drop(release);

    assert!(took < HOLDS, "the deadline was not kept: the stop waited {took:?}");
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

    // A stop that waited for its deadline ends at it, never before, on any machine.
    let deadline = Instant::now() + Duration::from_secs(2);
    let report = threads.stop_all(deadline);

    assert!(report.not_stopped.is_empty(), "{report:?}");
    assert!(Instant::now() < deadline, "the stop waited for its deadline");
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
    let deadline = started + Duration::from_secs(2);
    let report = threads.stop_all(deadline);
    let took = started.elapsed();

    // A waiter that never looked at its stop would hold the quit to its deadline, and be
    // reported there, on any machine; one that looks (every `ABANDONED_POLL`) ends before it.
    // How soon before is the machine's, not a claim: 0.7 s under two loads.
    assert!(report.not_stopped.is_empty(), "{report:?}");
    assert!(
        Instant::now() < deadline,
        "the quit took {took:?} with a call stuck, to its deadline"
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

/// Blocking jobs held at a gate, counted as they enter and leave.
#[derive(Default)]
struct Gate {
    open: std::sync::Mutex<bool>,
    opened: std::sync::Condvar,
    inside: std::sync::atomic::AtomicUsize,
    most: std::sync::atomic::AtomicUsize,
}

impl Gate {
    fn hold(&self) {
        use std::sync::atomic::Ordering::SeqCst;
        let now = self.inside.fetch_add(1, SeqCst) + 1;
        self.most.fetch_max(now, SeqCst);
        let mut open = self.open.lock().unwrap();
        while !*open {
            let (still, timed) = self
                .opened
                .wait_timeout(open, Duration::from_secs(20))
                .unwrap();
            open = still;
            if timed.timed_out() {
                break;
            }
        }
        drop(open);
        self.inside.fetch_sub(1, SeqCst);
    }

    fn release(&self) {
        *self.open.lock().unwrap() = true;
        self.opened.notify_all();
    }

    /// Waits until `n` are inside and stay so a moment, and gives how many came in at most.
    fn settled_at(&self, n: usize) -> usize {
        use std::sync::atomic::Ordering::SeqCst;
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.inside.load(SeqCst) < n && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(300));
        self.most.load(SeqCst)
    }
}

/// The blocking pool runs at most `BLOCKING_THREADS` jobs at once: 80 asked, 64 run.
#[test]
fn the_blocking_pool_holds_at_most_its_cap() {
    let threads = Threads::new().expect("a runtime");
    let gate = std::sync::Arc::new(Gate::default());
    let jobs: Vec<_> = (0..80)
        .map(|_| {
            let gate = gate.clone();
            threads.handle().spawn_blocking(move || gate.hold())
        })
        .collect();
    let most = gate.settled_at(flashrail_core::threads::BLOCKING_THREADS);
    gate.release();
    threads.handle().block_on(async {
        for job in jobs {
            job.await.expect("a job");
        }
    });
    assert_eq!(most, flashrail_core::threads::BLOCKING_THREADS, "blocking jobs at once");
}

/// A lane runs at most its width at once, and a job whose answer is no longer wanted by the time
/// its turn comes does not run.
#[test]
fn a_lane_runs_its_width_and_skips_what_is_not_wanted() {
    use flashrail_core::threads::Lane;
    let threads = Threads::new().expect("a runtime");
    let lane = Lane::new("a test", 2);
    let gate = std::sync::Arc::new(Gate::default());
    let jobs: Vec<_> = (0..6)
        .map(|_| {
            let (lane, gate) = (lane.clone(), gate.clone());
            threads
                .handle()
                .spawn(async move { lane.run(move || gate.hold()).await })
        })
        .collect();
    let most = gate.settled_at(2);
    let ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let unwanted = {
        let (lane, ran) = (lane.clone(), ran.clone());
        threads.handle().spawn(async move {
            lane.run_if(
                || false,
                move || ran.store(true, std::sync::atomic::Ordering::SeqCst),
            )
            .await
        })
    };
    gate.release();
    let skipped = threads.handle().block_on(async {
        for job in jobs {
            job.await.expect("a job").expect("it ran");
        }
        unwanted.await.expect("the unwanted job")
    });
    assert_eq!(most, 2, "jobs of a lane of two at once");
    assert!(skipped.is_none() && !ran.load(std::sync::atomic::Ordering::SeqCst));
}
