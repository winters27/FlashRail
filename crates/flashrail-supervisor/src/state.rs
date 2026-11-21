//! The supervisor's shared state: one lock over the current generation, the queue and `ending`,
//! taken through poisoning, because the state is valid between any two of its pushes and pops.

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use flashrail_supervisor::decide::Generation;
use flashrail_supervisor::queue::Queue;
use flashrail_supervisor::{Identity, Thresholds, QUEUE_CAP};
use windows::Win32::System::Threading::{CreateEventW, GetCurrentThreadId};

use crate::sys::H;

pub struct State {
    pub gen: Generation,
    pub queue: Queue,
    /// Set by `WM_QUERYENDSESSION`, cleared by `WM_ENDSESSION` with wParam 0.
    pub ending: bool,
}

pub struct Sup {
    pub ident: Identity,
    pub th: Thresholds,
    pub state: Mutex<State>,
    /// Auto-reset: the window sets it after each push; `relay` waits on it.
    pub queue_event: H,
    /// The owned `{id}-sim`.
    pub mutex: H,
    pub hwnd: AtomicIsize,
    /// The main thread, which runs every `wait_pumping`. A stop asked for while there is no window
    /// is posted to it by this id, since a message to no window lands in the poster's own queue.
    pub main_thread: u32,
    /// A thread asked for the stop path; the main thread's waits return `Wake::Stop`.
    pub stop_requested: AtomicBool,
    panics: Mutex<Vec<(String, AtomicU32)>>,
    /// Caught panics per thread name, for the three-in-10-s rule.
    caught: Mutex<Vec<(String, Instant)>>,
}

static SUP: OnceLock<Sup> = OnceLock::new();

pub fn init(ident: Identity, th: Thresholds, mutex: H) {
    let queue_event = unsafe { CreateEventW(None, false, false, None) }
        .map(H::of)
        .unwrap_or(H(0));
    let panics = th
        .panics
        .split(',')
        .filter_map(|p| p.split_once(':'))
        .filter_map(|(site, n)| {
            n.parse()
                .ok()
                .map(|n| (site.to_string(), AtomicU32::new(n)))
        })
        .collect();
    let _ = SUP.set(Sup {
        ident,
        th,
        state: Mutex::new(State {
            gen: Generation::none(),
            queue: Queue::new(QUEUE_CAP),
            ending: false,
        }),
        queue_event,
        mutex,
        hwnd: AtomicIsize::new(0),
        // `main` calls `init` on the main thread, before any other thread exists.
        main_thread: unsafe { GetCurrentThreadId() },
        stop_requested: AtomicBool::new(false),
        panics: Mutex::new(panics),
        caught: Mutex::new(Vec::new()),
    });
}

pub fn sup() -> &'static Sup {
    SUP.get()
        .expect("the supervisor's state is set before any thread or window exists")
}

pub fn lock() -> MutexGuard<'static, State> {
    sup().state.lock().unwrap_or_else(|p| p.into_inner())
}

/// A test-only injected panic at `site` (`FLASHRAIL_TEST_PANIC`, honoured only in a development copy).
pub fn maybe_panic(site: &str) {
    if injected(site) {
        panic!("injected test panic at {site}");
    }
}

/// A test-only injected failure at `site`, from the same `FLASHRAIL_TEST_PANIC` list: the caller acts
/// as if the call there failed.
pub fn injected(site: &str) -> bool {
    let Some(s) = SUP.get() else { return false };
    let list = s.panics.lock().unwrap_or_else(|p| p.into_inner());
    match list.iter().find(|(name, _)| name == site) {
        Some((_, n)) if n.load(Ordering::SeqCst) > 0 => {
            n.fetch_sub(1, Ordering::SeqCst);
            true
        }
        _ => false,
    }
}

/// Records a caught panic in thread `name`; true when it is the third within 10 s.
pub fn third_panic_in_ten_seconds(name: &str) -> bool {
    let now = Instant::now();
    let mut c = sup().caught.lock().unwrap_or_else(|p| p.into_inner());
    c.retain(|(_, t)| now.duration_since(*t) < Duration::from_secs(10));
    c.push((name.to_string(), now));
    c.iter().filter(|(n, _)| n == name).count() >= 3
}
