//! Reads of somebody's paths that can wait in the kernel, one in flight per path and at most
//! two per volume.
//!
//! A folder or file on a share that does not answer (a mapped drive letter can be one) holds
//! its read for SMB's whole timeout, and nothing can wake it. Such a read runs on a thread a
//! quit does not wait for, and every ask for a path already being read waits on that one read
//! instead of starting another, so asking again and again behind a dead share starts nothing
//! more. A read starts only when its volume has a place, [`PER_VOLUME`] to a volume, so a dead
//! share costs at most that many threads however many different paths are asked of it; an ask
//! waiting for a place is a future, not a thread. Nothing gives up on a read that is slow but
//! alive: its answer is used whenever it comes, as long as somebody is still waiting for it.
//!
//! Every wait is cancelled by its asker: a dropped ask stops waiting, and a read still queued
//! for a place that nobody waits for any more is never started. The answer is shared, one
//! allocation for every waiter. A quit ends every wait with nothing.
//!
//! The reader belongs to the table, built where the table is, so an entry point that asks the
//! table cannot read inline without going round it.
//!
//! The same table type holds the reads of a browser window's tabs over UI Automation, keyed by
//! the window (`uia::OpenTabs`), where each key is its own failure domain: a browser that has
//! stopped answering is the same hazard as a share.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tokio::sync::{watch, OwnedSemaphorePermit, Semaphore};

use crate::threads::Stop;

/// How many reads of one volume run at once.
pub const PER_VOLUME: usize = 2;

/// What a read answers, shared by everybody waiting for it.
type Shared<T> = Option<Arc<T>>;

/// A read to run, for a table whose reads differ by ask.
pub type Job<T> = Box<dyn FnOnce() -> T + Send>;

/// The volume a path is on: `\\server\share`, or the drive letter, folded for comparison;
/// everything else is one volume of its own.
pub fn volume_of(key: &str) -> String {
    let key = key.trim_start_matches(r"\\?\");
    let lower = key.to_lowercase();
    if let Some(rest) = lower.strip_prefix(r"\\") {
        let mut parts = rest.split(['\\', '/']);
        let server = parts.next().unwrap_or_default();
        let share = parts.next().unwrap_or_default();
        return format!(r"\\{server}\{share}");
    }
    let mut chars = lower.chars();
    match (chars.next(), chars.next()) {
        (Some(letter), Some(':')) if letter.is_ascii_alphabetic() => format!("{letter}:"),
        _ => String::new(),
    }
}

struct Table<T> {
    /// The read of each key in flight or waiting for a place, by the key. A sender, so asking
    /// again is a `subscribe` and the table never counts as somebody waiting.
    open: Mutex<HashMap<String, watch::Sender<Shared<T>>>>,
    /// The places of each volume.
    places: Mutex<HashMap<String, Arc<Semaphore>>>,
}

/// Takes a key's read out of the table before its answer goes, or as its thread unwinds from a
/// panic.
struct Leave<T> {
    table: Arc<Table<T>>,
    key: String,
}

impl<T> Drop for Leave<T> {
    fn drop(&mut self) {
        self.table
            .open
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&self.key);
    }
}

/// The reads in flight, by key, and the quit every wait ends on.
pub struct Reads<A, T> {
    table: Arc<Table<T>>,
    read: Arc<dyn Fn(A) -> T + Send + Sync>,
    /// The failure domain of a key, and how many of its reads run at once; none to start every
    /// read at once.
    domain: Option<(fn(&str) -> String, usize)>,
    stop: Stop,
    quit: watch::Receiver<bool>,
}

impl<A: Send + 'static, T: Send + Sync + 'static> Reads<A, T> {
    /// A table of reads of paths, each by `read`: at most [`PER_VOLUME`] to a volume. Its waits
    /// end when `quitting` is raised, and reads are refused from then on.
    pub fn new(quitting: Stop, read: impl Fn(A) -> T + Send + Sync + 'static) -> Self {
        Self::made(quitting, Arc::new(read), Some((volume_of, PER_VOLUME)))
    }

    fn made(
        quitting: Stop,
        read: Arc<dyn Fn(A) -> T + Send + Sync>,
        domain: Option<(fn(&str) -> String, usize)>,
    ) -> Self {
        let (raise, quit) = watch::channel(false);
        // One wake for the table, not one per ask: a stop keeps each wake until the quit.
        quitting.on_raise(move || {
            let _ = raise.send(true);
        });
        Self {
            table: Arc::new(Table {
                open: Mutex::default(),
                places: Mutex::default(),
            }),
            read,
            domain,
            stop: quitting,
            quit,
        }
    }

    /// How many reads are in flight or waiting for a place now.
    pub fn in_flight(&self) -> usize {
        self.table
            .open
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .len()
    }

    /// Whether a read for `key` is in flight or waiting for a place now.
    pub fn is_running(&self, key: &str) -> bool {
        self.table
            .open
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .contains_key(key)
    }

    /// How many asks are waiting on the read for `key` now.
    pub fn waiting(&self, key: &str) -> usize {
        self.table
            .open
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(key)
            .map_or(0, |read| read.receiver_count())
    }

    /// What the read in flight for `key` answers, starting none: `None` when none is in flight,
    /// once the quit is raised, or if it panicked.
    pub async fn running(&self, key: &str) -> Option<Arc<T>> {
        let answer = self
            .table
            .open
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(key)
            .map(|read| read.subscribe())?;
        self.answered(answer).await
    }

    async fn answered(&self, mut answer: watch::Receiver<Shared<T>>) -> Option<Arc<T>> {
        let mut quit = self.quit.clone();
        tokio::select! {
            got = answer.wait_for(Option::is_some) => got.ok().and_then(|found| found.clone()),
            _ = quit.wait_for(|raised| *raised) => None,
        }
    }

    /// What the table's reader answers for `arg`, the read of the path `key` names, from the read
    /// already in flight for that key if there is one; `None` once the quit is raised, or if the
    /// read panicked.
    ///
    /// `key` is the path as given: two folders can differ only in case (WSL, a case-sensitive
    /// NTFS folder), so two spellings of one folder cost two reads. The wait ends when this
    /// future is dropped.
    pub async fn of(&self, key: &str, arg: A) -> Option<Arc<T>> {
        let answer = {
            let mut open = self.table.open.lock().unwrap_or_else(|p| p.into_inner());
            match open.get(key) {
                Some(read) => read.subscribe(),
                None => {
                    if self.stop.requested() {
                        return None;
                    }
                    let (send, answer) = watch::channel(None);
                    open.insert(key.to_string(), send.clone());
                    // Under the lock, with the ask already counted as a waiter, so the starter
                    // never finds an entry nobody is waiting for before this ask has seen it.
                    tokio::spawn(start(
                        self.table.clone(),
                        self.read.clone(),
                        self.domain.map(|(of, width)| (of(key), width)),
                        self.stop.clone(),
                        self.quit.clone(),
                        key.to_string(),
                        arg,
                        send,
                    ));
                    answer
                }
            }
        };
        self.answered(answer).await
    }
}

impl<T: Send + Sync + 'static> Reads<Job<T>, T> {
    /// A table whose every read is given with its ask, each key its own failure domain: a
    /// window's read is one in flight and nothing more.
    pub fn jobs(quitting: Stop) -> Self {
        Self::made(quitting, Arc::new(|job: Job<T>| job()), None)
    }
}

/// Waits for the place the read of `key` needs, then starts it on a thread a quit does not wait
/// for; or ends, leaving nothing in the table, when nobody waits for it any more.
#[allow(clippy::too_many_arguments)]
async fn start<A: Send + 'static, T: Send + Sync + 'static>(
    table: Arc<Table<T>>,
    read: Arc<dyn Fn(A) -> T + Send + Sync>,
    domain: Option<(String, usize)>,
    stop: Stop,
    mut quit: watch::Receiver<bool>,
    key: String,
    arg: A,
    send: watch::Sender<Shared<T>>,
) {
    let gone = |table: &Table<T>| {
        table
            .open
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&key);
    };
    let place: Option<OwnedSemaphorePermit> = match domain {
        None => None,
        Some((volume, width)) => {
            let places = table
                .places
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .entry(volume)
                .or_insert_with(|| Arc::new(Semaphore::new(width)))
                .clone();
            let acquire = places.acquire_owned();
            tokio::pin!(acquire);
            loop {
                tokio::select! {
                    biased;
                    _ = quit.wait_for(|raised| *raised) => return gone(&table),
                    got = &mut acquire => match got {
                        Ok(place) => break Some(place),
                        Err(_) => return gone(&table),
                    },
                    _ = send.closed() => {
                        // Nobody waits: unless somebody asked since, the read is never started.
                        let open = table.open.lock().unwrap_or_else(|p| p.into_inner());
                        if send.receiver_count() == 0 {
                            drop(open);
                            return gone(&table);
                        }
                    }
                }
            }
        }
    };
    // The table is locked from the last look at who waits until the entry has its thread, so an
    // ask arriving meanwhile either counts as a waiter here or finds the entry gone.
    let open = table.open.lock().unwrap_or_else(|p| p.into_inner());
    if send.receiver_count() == 0 {
        drop(open);
        return gone(&table);
    }
    let reading = Arc::clone(&table);
    let key_read = key.clone();
    // The leave is made on the read's thread: a call refused (the quit is raised) drops this
    // closure here, with the table locked, and must take no lock.
    let started = crate::threads::abandonable(&stop, "flashrail-read", move || {
        // Bound in this order so a read that panics leaves the table before its waits hear
        // that nothing is coming, and gives its place back last.
        let _place = place;
        let send = send;
        let leave = Leave {
            table: reading,
            key: key_read,
        };
        let found = read(arg);
        // Out of the table before the answer goes, as on a panic: a waiter that hears it and
        // asks again at once starts a read of its own. Left until after, that ask could find
        // this read still in the table and be handed the answer it just had (a window read
        // in an earlier summon is read again for the later one this way).
        drop(leave);
        let _ = send.send(Some(Arc::new(found)));
    });
    drop(open);
    if started.is_err() {
        gone(&table);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("a runtime")
    }

    /// A reader that counts its starts and waits for a let-go, then answers `7`.
    struct Gate {
        started: AtomicUsize,
        wait: Mutex<std::sync::mpsc::Receiver<()>>,
    }

    impl Gate {
        fn new() -> (Arc<Gate>, std::sync::mpsc::Sender<()>) {
            let (go, wait) = std::sync::mpsc::channel();
            let gate = Gate {
                started: AtomicUsize::new(0),
                wait: Mutex::new(wait),
            };
            (Arc::new(gate), go)
        }

        fn table(self: &Arc<Self>, quitting: Stop) -> Arc<Reads<String, u32>> {
            let gate = Arc::clone(self);
            Arc::new(Reads::new(quitting, move |_path: String| {
                gate.started.fetch_add(1, Ordering::SeqCst);
                let _ = gate.wait.lock().expect("the gate").recv();
                7
            }))
        }

        fn started(&self) -> usize {
            self.started.load(Ordering::SeqCst)
        }
    }

    fn until(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !done() {
            assert!(std::time::Instant::now() < deadline, "never: {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn ask(
        reads: &Arc<Reads<String, u32>>,
        path: &str,
    ) -> impl std::future::Future<Output = Option<Arc<u32>>> + Send + 'static {
        let (reads, path) = (Arc::clone(reads), path.to_string());
        async move { reads.of(&path, path.clone()).await }
    }

    /// The volume a path is on: a share, a drive letter in either case and either slash, a
    /// verbatim path as the drive it names; anything else is one volume of its own.
    #[test]
    fn a_path_names_the_volume_it_is_on() {
        assert_eq!(volume_of(r"\\NAS\Photos\2026\a.jpg"), r"\\nas\photos");
        assert_eq!(volume_of(r"\\nas\photos"), r"\\nas\photos");
        assert_eq!(volume_of(r"C:\Users\b"), "c:");
        assert_eq!(volume_of("c:/Users/b"), "c:");
        assert_eq!(volume_of(r"\\?\D:\deep\folder"), "d:");
        assert_eq!(volume_of(r"relative\folder"), "");
        assert_eq!(volume_of(""), "");
    }

    /// Two asks for one path while its read is stuck start one read and share one answer; the
    /// read leaves the table when it ends, and the next ask starts another.
    #[test]
    fn asks_for_a_path_in_flight_share_its_read() {
        let (gate, go) = Gate::new();
        let reads = gate.table(Stop::default());
        let runtime = runtime();
        let one = runtime.spawn(ask(&reads, "c:\\stuck"));
        let two = runtime.spawn(ask(&reads, "c:\\stuck"));
        // An ask is counted the moment it is made; its read starts on a thread of its own, after.
        until("both asks wait on a read begun", || {
            reads.waiting("c:\\stuck") == 2 && gate.started() >= 1
        });
        assert_eq!(gate.started(), 1, "a second ask started a read");
        assert_eq!(reads.in_flight(), 1);
        go.send(()).expect("the read waits");
        let (one, two) = (
            runtime.block_on(one).expect("joined").expect("answered"),
            runtime.block_on(two).expect("joined").expect("answered"),
        );
        assert_eq!((*one, *two), (7, 7));
        assert!(Arc::ptr_eq(&one, &two), "the two asks were given two answers");
        until("the read leaves the table", || reads.in_flight() == 0);
        go.send(()).expect("the read waits");
        assert_eq!(runtime.block_on(ask(&reads, "c:\\stuck")).as_deref(), Some(&7));
        assert_eq!(gate.started(), 2, "a read ended was asked again");
    }

    /// One answer with twenty waiters is one allocation: every waiter holds the same one.
    #[test]
    fn twenty_waiters_share_one_answer() {
        let (gate, go) = Gate::new();
        let reads = gate.table(Stop::default());
        let runtime = runtime();
        let waiters: Vec<_> = (0..20)
            .map(|_| runtime.spawn(ask(&reads, "c:\\one")))
            .collect();
        until("all wait", || reads.waiting("c:\\one") == 20);
        go.send(()).expect("the read waits");
        let answers: Vec<_> = waiters
            .into_iter()
            .map(|waiter| runtime.block_on(waiter).expect("joined").expect("answered"))
            .collect();
        assert!(
            answers.iter().all(|answer| Arc::ptr_eq(answer, &answers[0])),
            "a waiter was given its own copy"
        );
        assert_eq!(gate.started(), 1);
    }

    /// Thirty different paths on one volume, every read stuck, start two reads; the rest wait
    /// for a place as futures, and one place freed starts the next.
    #[test]
    fn thirty_stuck_paths_on_one_volume_start_two_reads() {
        let (gate, go) = Gate::new();
        let reads = gate.table(Stop::default());
        let runtime = runtime();
        let asks: Vec<_> = (0..30)
            .map(|n| runtime.spawn(ask(&reads, &format!("\\\\nas\\photos\\{n}.jpg"))))
            .collect();
        until("two reads start", || gate.started() == PER_VOLUME);
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(gate.started(), PER_VOLUME, "more reads of one volume than its places");
        assert_eq!(reads.in_flight(), 30);
        go.send(()).expect("a read waits");
        until("a freed place starts the next read", || gate.started() == PER_VOLUME + 1);
        for _ in 0..40 {
            let _ = go.send(());
        }
        for ask in asks {
            assert_eq!(*runtime.block_on(ask).expect("joined").expect("answered"), 7);
        }
        assert_eq!(gate.started(), 30);
    }

    /// Other volumes are not held by a stuck one.
    #[test]
    fn a_stuck_volume_does_not_hold_another() {
        let (gate, go) = Gate::new();
        let reads = gate.table(Stop::default());
        let runtime = runtime();
        let held: Vec<_> = (0..4)
            .map(|n| runtime.spawn(ask(&reads, &format!("\\\\nas\\photos\\{n}"))))
            .collect();
        until("its two places are taken", || gate.started() == PER_VOLUME);
        let other = runtime.spawn(ask(&reads, "d:\\folder"));
        until("another volume's read starts", || gate.started() == PER_VOLUME + 1);
        for _ in 0..10 {
            let _ = go.send(());
        }
        assert_eq!(*runtime.block_on(other).expect("joined").expect("answered"), 7);
        for ask in held {
            let _ = runtime.block_on(ask);
        }
    }

    /// Twenty asks for one stuck path dropped leave nothing waiting; and asks for paths still
    /// waiting for a place, dropped, are never started, even once the places free.
    #[test]
    fn dropped_asks_leave_no_waiter_and_no_queued_read() {
        let (gate, go) = Gate::new();
        let reads = gate.table(Stop::default());
        let runtime = runtime();
        let stuck: Vec<_> = (0..PER_VOLUME)
            .map(|n| runtime.spawn(ask(&reads, &format!("c:\\stuck{n}"))))
            .collect();
        until("the places are taken", || gate.started() == PER_VOLUME);
        let repeats: Vec<_> = (0..20)
            .map(|_| runtime.spawn(ask(&reads, "c:\\stuck0")))
            .collect();
        let queued: Vec<_> = (0..5)
            .map(|n| runtime.spawn(ask(&reads, &format!("c:\\queued{n}"))))
            .collect();
        until("the queue forms", || reads.in_flight() == PER_VOLUME + 5);
        for ask in repeats.iter().chain(queued.iter()) {
            ask.abort();
        }
        until("no ask waits on the stuck path but its own", || {
            reads.waiting("c:\\stuck0") == 1
        });
        until("a read nobody waits for leaves the queue", || {
            reads.in_flight() == PER_VOLUME
        });
        for _ in 0..20 {
            let _ = go.send(());
        }
        for ask in stuck {
            assert_eq!(*runtime.block_on(ask).expect("joined").expect("answered"), 7);
        }
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(gate.started(), PER_VOLUME, "a dropped ask's read was started");
    }

    /// An ask given up leaves its read to the next ask for the path, which waits on it rather
    /// than starting another.
    #[test]
    fn an_ask_given_up_leaves_its_read_to_the_next() {
        let (gate, go) = Gate::new();
        let reads = gate.table(Stop::default());
        let runtime = runtime();
        for _ in 0..3 {
            let asked = runtime.spawn(ask(&reads, "c:\\stuck"));
            // Begun before the ask goes: a read still waiting to start when its one ask is
            // given up is never started, and that is a different case.
            until("the ask waits on a read begun", || {
                reads.waiting("c:\\stuck") == 1 && gate.started() >= 1
            });
            asked.abort();
            until("the ask is gone", || reads.waiting("c:\\stuck") == 0);
            assert!(
                reads.is_running("c:\\stuck"),
                "the read left the table with its ask"
            );
        }
        assert_eq!(gate.started(), 1, "each return to the path read it again");
        drop(go);
    }

    /// A read is out of the table before its answer is heard: an ask made once the answer is
    /// out starts a read of its own rather than being handed the answer already given.
    #[test]
    fn a_read_leaves_the_table_before_its_answer_is_heard() {
        let (gate, go) = Gate::new();
        let reads = gate.table(Stop::default());
        let runtime = runtime();
        let asked = runtime.spawn(ask(&reads, "c:\\one"));
        until("the read starts", || gate.started() == 1);
        // Held, the read's thread cannot take its entry out, so whatever it does before that
        // shows here. The wait gives a wrong order time to show; the right one never answers
        // while the table is held, however long the wait.
        let open = reads.table.open.lock().expect("the table");
        go.send(()).expect("the read waits");
        std::thread::sleep(Duration::from_millis(200));
        let heard = open
            .get("c:\\one")
            .expect("the read is in the table while it is held")
            .borrow()
            .is_some();
        drop(open);
        assert!(!heard, "the answer was out while its read was still in the table");
        assert_eq!(
            runtime.block_on(asked).expect("joined").as_deref(),
            Some(&7)
        );
        assert_eq!(reads.in_flight(), 0);
    }

    /// A read that panics answers nothing and leaves the table.
    #[test]
    fn a_read_that_panics_answers_nothing() {
        let reads = Reads::<String, u32>::new(Stop::default(), |_| panic!("a read went wrong"));
        let runtime = runtime();
        assert_eq!(runtime.block_on(reads.of("c:\\bad", "c:\\bad".into())), None);
        assert_eq!(reads.in_flight(), 0);
    }

    /// A raised quit ends every wait at once, and no read starts after it.
    #[test]
    fn the_quit_ends_the_wait_and_refuses_reads() {
        let threads = crate::threads::Threads::new().expect("the threads");
        let (gate, _keep) = Gate::new();
        let reads = gate.table(threads.quitting());
        let runtime = runtime();
        let stuck = runtime.spawn(ask(&reads, "c:\\stuck"));
        let queued = runtime.spawn(ask(&reads, "c:\\queued"));
        let also = runtime.spawn(ask(&reads, "c:\\also"));
        until("the read starts", || gate.started() >= 1);
        // A wait that heard nothing until the stop gave up would end at its deadline, never
        // before it, on any machine: the deadline is the bound.
        let stop_by = std::time::Instant::now() + Duration::from_secs(2);
        threads.stop_all(stop_by);
        for waiting in [stuck, queued, also] {
            assert_eq!(runtime.block_on(waiting).expect("joined"), None);
        }
        assert!(
            std::time::Instant::now() < stop_by,
            "the wait outlived the quit, to the stop's deadline"
        );
        let before = gate.started();
        // Asked on a thread of its own, so a refusal that deadlocks fails here rather than
        // hanging the suite.
        let (answered, answer) = std::sync::mpsc::channel();
        let asking = Arc::clone(&reads);
        std::thread::spawn(move || {
            let got = runtime.block_on(asking.of("c:\\other", "c:\\other".into()));
            let _ = answered.send(got);
        });
        assert_eq!(
            answer
                .recv_timeout(Duration::from_secs(2))
                .expect("the refused ask did not return: a guard dropped in the caller under the table's lock"),
            None
        );
        assert_eq!(gate.started(), before, "a read started after the quit");
    }

    /// A table of jobs gives each key its own failure domain: a window's read is not held by
    /// other windows' reads, however many are stuck.
    #[test]
    fn a_table_of_jobs_holds_no_read_for_another_key() {
        let reads = Arc::new(Reads::<Job<u32>, u32>::jobs(Stop::default()));
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let wait = Arc::new(Mutex::new(wait));
        let runtime = runtime();
        let started = Arc::new(AtomicUsize::new(0));
        let stuck: Vec<_> = (0..6)
            .map(|n| {
                let (reads, wait, started) =
                    (Arc::clone(&reads), Arc::clone(&wait), Arc::clone(&started));
                runtime.spawn(async move {
                    reads
                        .of(
                            &n.to_string(),
                            Box::new(move || {
                                started.fetch_add(1, Ordering::SeqCst);
                                let _ = wait.lock().expect("the gate").recv();
                                n
                            }),
                        )
                        .await
                })
            })
            .collect();
        until("every key's read starts", || started.load(Ordering::SeqCst) == 6);
        for _ in 0..6 {
            let _ = go.send(());
        }
        for (n, one) in stuck.into_iter().enumerate() {
            assert_eq!(*runtime.block_on(one).expect("joined").expect("answered"), n as u32);
        }
    }
}
