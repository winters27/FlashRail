//! Reads of somebody's paths that can wait in the kernel, one in flight per path.
//!
//! A folder or file on a share that does not answer (a mapped drive letter can be one) holds
//! its read for SMB's whole timeout, and nothing can wake it. Such a read runs on a thread a
//! quit does not wait for, and every ask for a path already being read waits on that one read
//! instead of starting another, so asking again and again behind a dead share starts nothing
//! more. Nothing gives up on a read that is slow but alive: its answer is used whenever it
//! comes, as long as somebody is still waiting for it. The wait is a future, not a thread, and
//! it ends with nothing once the quit is raised.
//!
//! The same table holds the reads of a browser window's tabs over UI Automation, keyed by the
//! window (`uia::OpenTabs`): a browser that has stopped answering is the same hazard as a share.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tokio::sync::watch;

use crate::threads::Stop;

/// The read of each path in flight, by the path's key, and the quit every wait ends on.
pub struct Reads<T> {
    open: Arc<Mutex<HashMap<String, watch::Receiver<Option<T>>>>>,
    stop: Stop,
    quit: watch::Receiver<bool>,
}

/// Takes a path's read out of the table as its thread ends, answered, panicked or not.
struct Leave<T> {
    open: Arc<Mutex<HashMap<String, watch::Receiver<Option<T>>>>>,
    key: String,
}

impl<T> Drop for Leave<T> {
    fn drop(&mut self) {
        self.open
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&self.key);
    }
}

impl<T: Clone + Send + Sync + 'static> Reads<T> {
    /// A table whose waits end when `quitting` is raised; reads are refused from then on.
    pub fn new(quitting: Stop) -> Self {
        let (raise, quit) = watch::channel(false);
        // One wake for the table, not one per ask: a stop keeps each wake until the quit.
        quitting.on_raise(move || {
            let _ = raise.send(true);
        });
        Self {
            open: Arc::default(),
            stop: quitting,
            quit,
        }
    }

    /// How many reads are in flight now.
    pub fn in_flight(&self) -> usize {
        self.open.lock().unwrap_or_else(|p| p.into_inner()).len()
    }

    /// Whether a read for `key` is in flight now.
    pub fn is_running(&self, key: &str) -> bool {
        self.open
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .contains_key(key)
    }

    /// What the read in flight for `key` answers, starting none: `None` when none is in flight,
    /// once the quit is raised, or if it panicked.
    pub async fn running(&self, key: &str) -> Option<T> {
        let answer = self
            .open
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(key)
            .cloned()?;
        self.answered(answer).await
    }

    async fn answered(&self, mut answer: watch::Receiver<Option<T>>) -> Option<T> {
        let mut quit = self.quit.clone();
        tokio::select! {
            got = answer.wait_for(Option::is_some) => got.ok().and_then(|found| found.clone()),
            _ = quit.wait_for(|raised| *raised) => None,
        }
    }

    /// What `read` answers for the path `key` names, from the read already in flight for that
    /// key if there is one; `None` once the quit is raised, or if the read panicked.
    ///
    /// `key` is the path as given: two folders can differ only in case (WSL, a case-sensitive
    /// NTFS folder), so two spellings of one folder cost two reads.
    pub async fn of(&self, key: &str, read: impl FnOnce() -> T + Send + 'static) -> Option<T> {
        let answer = {
            let mut open = self.open.lock().unwrap_or_else(|p| p.into_inner());
            match open.get(key) {
                Some(answer) => answer.clone(),
                None => {
                    let (send, answer) = watch::channel(None);
                    let (table, read_of) = (Arc::clone(&self.open), key.to_string());
                    // The table is still locked here, so the read's own leave, which takes
                    // the lock, always comes after its entry is in. The leave is made on the
                    // read's thread: a call refused (the quit is raised) drops this closure
                    // here, with the table locked.
                    crate::threads::abandonable(&self.stop, "flashrail-read", move || {
                        // Bound in this order so a read that panics leaves the table before
                        // its waits hear that nothing is coming.
                        let send = send;
                        let leave = Leave {
                            open: table,
                            key: read_of,
                        };
                        let found = read();
                        let _ = send.send(Some(found));
                        drop(leave);
                    })
                    .ok()?;
                    open.insert(key.to_string(), answer.clone());
                    answer
                }
            }
        };
        self.answered(answer).await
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

    /// Two asks for one path while its read is stuck start one read; the read leaves the table
    /// when it ends, and the next ask starts another.
    #[test]
    fn asks_for_a_path_in_flight_share_its_read() {
        let reads = Arc::new(Reads::<u32>::new(Stop::default()));
        let started = Arc::new(AtomicUsize::new(0));
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let wait = Arc::new(Mutex::new(wait));
        let ask = |reads: &Arc<Reads<u32>>| {
            let (reads, started, wait) =
                (Arc::clone(reads), Arc::clone(&started), Arc::clone(&wait));
            async move {
                reads
                    .of("c:\\stuck", move || {
                        started.fetch_add(1, Ordering::SeqCst);
                        let _ = wait.lock().expect("the gate").recv();
                        7
                    })
                    .await
            }
        };
        let runtime = runtime();
        let one = runtime.spawn(ask(&reads));
        let two = runtime.spawn(ask(&reads));
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(
            started.load(Ordering::SeqCst),
            1,
            "a second ask started a read"
        );
        assert_eq!(reads.in_flight(), 1);
        go.send(()).expect("the read waits");
        assert_eq!(runtime.block_on(one).expect("joined"), Some(7));
        assert_eq!(runtime.block_on(two).expect("joined"), Some(7));
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while reads.in_flight() > 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(reads.in_flight(), 0, "the read stayed in the table");
        go.send(()).expect("the read waits");
        assert_eq!(runtime.block_on(ask(&reads)), Some(7));
        assert_eq!(
            started.load(Ordering::SeqCst),
            2,
            "a read ended was asked again"
        );
    }

    /// An ask given up (the view moved on) leaves its read in flight, and the next ask for the
    /// same path waits on it rather than starting another.
    #[test]
    fn an_ask_given_up_leaves_its_read_to_the_next() {
        let reads = Arc::new(Reads::<u32>::new(Stop::default()));
        let started = Arc::new(AtomicUsize::new(0));
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let wait = Arc::new(Mutex::new(wait));
        let runtime = runtime();
        for _ in 0..3 {
            let (reads, started, wait) =
                (Arc::clone(&reads), Arc::clone(&started), Arc::clone(&wait));
            let asked = runtime.spawn(async move {
                reads
                    .of("c:\\stuck", move || {
                        started.fetch_add(1, Ordering::SeqCst);
                        let _ = wait.lock().expect("the gate").recv();
                        1
                    })
                    .await
            });
            std::thread::sleep(Duration::from_millis(30));
            asked.abort();
        }
        assert_eq!(
            started.load(Ordering::SeqCst),
            1,
            "each return to the path read it again"
        );
        drop(go);
    }

    /// A read that panics answers nothing and leaves the table.
    #[test]
    fn a_read_that_panics_answers_nothing() {
        let reads = Reads::<u32>::new(Stop::default());
        let runtime = runtime();
        assert_eq!(
            runtime.block_on(reads.of("c:\\bad", || panic!("a read went wrong"))),
            None
        );
        assert_eq!(reads.in_flight(), 0);
    }

    /// A raised quit ends every wait at once, and no read starts after it.
    #[test]
    fn the_quit_ends_the_wait_and_refuses_reads() {
        let threads = crate::threads::Threads::new().expect("the threads");
        let reads = Arc::new(Reads::<u32>::new(threads.quitting()));
        let (_keep, wait) = std::sync::mpsc::channel::<()>();
        let runtime = runtime();
        let stuck = {
            let reads = Arc::clone(&reads);
            runtime.spawn(async move {
                reads
                    .of("c:\\stuck", move || wait.recv().map_or(0, |()| 1))
                    .await
            })
        };
        std::thread::sleep(Duration::from_millis(50));
        let raised = std::time::Instant::now();
        threads.stop_all(raised + Duration::from_secs(2));
        assert_eq!(runtime.block_on(stuck).expect("joined"), None);
        assert!(
            raised.elapsed() < Duration::from_secs(1),
            "the wait outlived the quit"
        );
        let ran = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let read = Arc::clone(&ran);
        // Asked on a thread of its own, so a refusal that deadlocks fails here rather than
        // hanging the suite.
        let (answered, answer) = std::sync::mpsc::channel();
        let asking = Arc::clone(&reads);
        std::thread::spawn(move || {
            let got = runtime.block_on(asking.of("c:\\other", move || {
                read.store(true, Ordering::SeqCst);
                1
            }));
            let _ = answered.send(got);
        });
        assert_eq!(
            answer
                .recv_timeout(Duration::from_secs(2))
                .expect("the refused ask did not return: a guard dropped in the caller under the table's lock"),
            None
        );
        assert!(!ran.load(Ordering::SeqCst), "a read started after the quit");
    }
}
