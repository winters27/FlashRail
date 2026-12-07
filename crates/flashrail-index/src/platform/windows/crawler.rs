//! Multi-threaded Windows crawler (design revision 6 3.8, revision 7.1 § 5.3, § 8, § 9, platform
//! m10, storage M11):
//!
//! - Uses up to 8 worker threads at background priority (`THREAD_MODE_BACKGROUND_BEGIN`) in
//!   `MemoryState::Calm` without battery saver, and steps down to 2 worker threads under
//!   `MemoryState::Pressure`, `Critical`, or battery saver (platform m10, R7 § 5.3).
//! - **Home first** (design 3.8, D196): when a home path lies inside the unit, crawls the root
//!   chain to home and the home subtree FIRST, invoking a callback (`on_home_ready`) before
//!   continuing the rest of the volume, so home answers before the full base installs.
//! - **Past busy folders** (storage M11): a folder returning `Outcome::Busy` or `Outcome::Failed`
//!   is recorded in the crawl result (`busy_targets`) and skipped without blocking installation of
//!   the rest of the crawl (`crawl_installs_past_a_busy_folder`).
//! - **Resumable**: can stop cleanly at any checkpoint (e.g. `stop` flag) and return its remaining
//!   queue so a paused crawl resumes without redoing already-listed folders.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use flashrail_match::scope::folded;
use windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN, THREAD_MODE_BACKGROUND_END,
};

use super::lister::WinLister;
use crate::engine::memory::State as MemState;
use crate::platform::{Addressing, ChildKind, FolderKey, Listing, Outcome, Target, UnitId};

/// Maximum worker threads in Calm AC mode (design 3.8, § 9).
pub const CALM_THREADS: usize = 8;
/// Worker threads under Pressure, Critical, or battery saver (platform m10, § 5.3).
pub const REDUCED_THREADS: usize = 2;

/// Selects the crawl thread count for the current memory state and battery-saver flag.
pub fn thread_count(memory: MemState, battery_saver: bool) -> usize {
    if battery_saver || memory != MemState::Calm {
        REDUCED_THREADS
    } else {
        CALM_THREADS
    }
}

/// One crawl phase's output.
#[derive(Debug, Default)]
pub struct CrawlOutput {
    /// Every folder listing collected (including `Refused`, `Partial`, `Busy`, `Failed`).
    pub listings: Vec<Listing>,
    /// Targets that answered `Outcome::Busy` or `Outcome::Failed(_)` so the caller can retry them
    /// later without blocking base installation (storage M11).
    pub busy_targets: Vec<Target>,
    /// Unlisted folders remaining when cancelled/paused before completion (for resume).
    pub remaining: Vec<Target>,
    /// Number of worker threads used.
    pub threads_used: usize,
}

/// Optional sabotage flag for testing `crawl_installs_past_a_busy_folder`: when true, the crawler
/// blocks forever on a busy folder instead of skipping past it.
#[derive(Clone)]
pub struct CrawlOptions {
    pub unit: UnitId,
    pub addressing: Addressing,
    pub root: Target,
    /// Optional unit-relative home path components (folded or exact) to crawl first before the
    /// rest of the volume (design 3.8 "Home first").
    pub home_path: Option<Vec<String>>,
    /// Number of worker threads (computed via [`thread_count`]).
    pub threads: usize,
    /// Optional cooperative stop signal (for pause/resume or quit).
    pub stop: Option<Arc<AtomicBool>>,
    /// Optional filter predicate `(unit_relative_parent_path, child_name) -> bool` returning true
    /// if a child folder should be descended into. Defaults to descending all `ChildKind::Folder`.
    pub descend: Option<Arc<dyn Fn(&[Vec<u16>], &[u16]) -> bool + Send + Sync>>,
}

impl CrawlOptions {
    pub fn new(unit: UnitId, addressing: Addressing, root: Target) -> Self {
        Self {
            unit,
            addressing,
            root,
            home_path: None,
            threads: CALM_THREADS,
            stop: None,
            descend: None,
        }
    }
}

/// Runs a multi-threaded crawl over `lister` for `options`.
///
/// If `options.home_path` is set, crawls the chain from `options.root` to `home_path` and the
/// entire home subtree FIRST, calls `on_home_ready(&home_output)` as soon as home is complete, and
/// then crawls every remaining sibling subtree of the volume!
pub fn crawl_unit<F>(
    lister: &Arc<WinLister>,
    options: &CrawlOptions,
    on_home_ready: F,
) -> CrawlOutput
where
    F: FnOnce(&CrawlOutput),
{
    let workers = options.threads.clamp(1, CALM_THREADS);
    let stop = options
        .stop
        .clone()
        .unwrap_or_else(|| Arc::new(AtomicBool::new(false)));

    let Some(home_parts) = options.home_path.as_ref().filter(|p| !p.is_empty()) else {
        let mut out = run_pool(
            lister,
            options.unit,
            options.addressing,
            vec![options.root.clone()],
            workers,
            &stop,
            options.descend.as_ref(),
        );
        out.threads_used = workers;
        return out;
    };

    // Phase 1 (Home first): walk the chain from root -> home_parts, deferring non-chain siblings
    // to `deferred_rest`, then crawl the home subtree with the worker pool.
    let mut home_out = CrawlOutput {
        threads_used: workers,
        ..CrawlOutput::default()
    };
    let mut deferred_rest: Vec<Target> = Vec::new();
    let mut current_target = Some(options.root.clone());

    for (depth, want_comp) in home_parts.iter().enumerate() {
        if stop.load(Ordering::Acquire) {
            if let Some(t) = current_target.take() {
                home_out.remaining.push(t);
            }
            home_out.remaining.extend(deferred_rest);
            return home_out;
        }
        let Some(target) = current_target.take() else {
            break;
        };
        let listing = lister.list_shared(options.unit, &target);
        match listing.outcome {
            Outcome::Busy | Outcome::Failed(_) => {
                home_out.busy_targets.push(target);
                home_out.listings.push(listing);
                break;
            }
            Outcome::Listed => {
                let want_folded = folded(want_comp);
                let mut next_target = None;
                for child in &listing.children {
                    if child.kind != ChildKind::Folder {
                        continue;
                    }
                    let child_name = String::from_utf16_lossy(&child.name);
                    let child_target = child_target_of(options.addressing, &listing.path, child);
                    if folded(&child_name) == want_folded && next_target.is_none() {
                        next_target = child_target;
                    } else if let Some(ct) = child_target {
                        let allow = options
                            .descend
                            .as_ref()
                            .is_none_or(|f| f(&listing.path, &child.name));
                        if allow {
                            deferred_rest.push(ct);
                        }
                    }
                }
                home_out.listings.push(listing);
                current_target = next_target;
                let _ = depth;
            }
            _ => {
                home_out.listings.push(listing);
                break;
            }
        }
    }

    // Crawl the home subtree itself.
    if let Some(home_target) = current_target {
        let sub = run_pool(
            lister,
            options.unit,
            options.addressing,
            vec![home_target],
            workers,
            &stop,
            options.descend.as_ref(),
        );
        home_out.listings.extend(sub.listings);
        home_out.busy_targets.extend(sub.busy_targets);
        home_out.remaining.extend(sub.remaining);
    }

    // Deliver home results immediately BEFORE crawling the rest of the volume!
    on_home_ready(&home_out);

    if stop.load(Ordering::Acquire) || deferred_rest.is_empty() {
        home_out.remaining.extend(deferred_rest);
        return home_out;
    }

    // Phase 2: crawl the rest of the volume.
    let rest = run_pool(
        lister,
        options.unit,
        options.addressing,
        deferred_rest,
        workers,
        &stop,
        options.descend.as_ref(),
    );
    home_out.listings.extend(rest.listings);
    home_out.busy_targets.extend(rest.busy_targets);
    home_out.remaining.extend(rest.remaining);
    home_out
}

fn child_target_of(
    addressing: Addressing,
    parent_path: &[Vec<u16>],
    child: &crate::platform::Child,
) -> Option<Target> {
    match addressing {
        Addressing::Key => child.key.map(Target::Key),
        Addressing::Path => {
            let mut p = parent_path.to_vec();
            p.push(child.name.clone());
            Some(Target::Path(p))
        }
    }
}

struct QueueState {
    queue: VecDeque<Target>,
    in_flight: usize,
    done: bool,
}

fn run_pool(
    lister: &Arc<WinLister>,
    unit: UnitId,
    addressing: Addressing,
    seeds: Vec<Target>,
    workers: usize,
    stop: &Arc<AtomicBool>,
    descend: Option<&Arc<dyn Fn(&[Vec<u16>], &[u16]) -> bool + Send + Sync>>,
) -> CrawlOutput {
    if seeds.is_empty() {
        return CrawlOutput {
            threads_used: workers,
            ..CrawlOutput::default()
        };
    }

    let state = Arc::new((
        Mutex::new(QueueState {
            queue: seeds.into(),
            in_flight: 0,
            done: false,
        }),
        Condvar::new(),
    ));
    let out = Arc::new(Mutex::new(CrawlOutput {
        threads_used: workers,
        ..CrawlOutput::default()
    }));
    let spawned = Arc::new(AtomicUsize::new(0));

    std::thread::scope(|scope| {
        for idx in 0..workers {
            let lister = Arc::clone(lister);
            let state = Arc::clone(&state);
            let out = Arc::clone(&out);
            let stop = Arc::clone(stop);
            let descend = descend.cloned();
            let spawned = Arc::clone(&spawned);

            let _ = std::thread::Builder::new()
                .name(format!("flashrail-crawl-{idx}"))
                .spawn_scoped(scope, move || {
                    spawned.fetch_add(1, Ordering::Relaxed);
                    // Background thread I/O & CPU priority (design 3.8).
                    let bg = unsafe {
                        SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN).is_ok()
                    };

                    loop {
                        let target = {
                            let (lock, cv) = &*state;
                            let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
                            loop {
                                if stop.load(Ordering::Acquire) {
                                    g.done = true;
                                    cv.notify_all();
                                    break None;
                                }
                                if let Some(t) = g.queue.pop_front() {
                                    g.in_flight += 1;
                                    break Some(t);
                                }
                                if g.in_flight == 0 {
                                    g.done = true;
                                    cv.notify_all();
                                    break None;
                                }
                                if g.done {
                                    break None;
                                }
                                g = cv.wait(g).unwrap_or_else(|e| e.into_inner());
                            }
                        };

                        let Some(target) = target else {
                            break;
                        };

                        let listing = lister.list_shared(unit, &target);
                        let mut next_children = Vec::new();
                        let is_busy = matches!(listing.outcome, Outcome::Busy | Outcome::Failed(_));

                        if listing.outcome == Outcome::Listed && !stop.load(Ordering::Acquire) {
                            for child in &listing.children {
                                if child.kind != ChildKind::Folder {
                                    continue;
                                }
                                if descend
                                    .as_ref()
                                    .is_some_and(|f| !f(&listing.path, &child.name))
                                {
                                    continue;
                                }
                                if let Some(ct) = child_target_of(addressing, &listing.path, child)
                                {
                                    next_children.push(ct);
                                }
                            }
                        }

                        {
                            let mut o = out.lock().unwrap_or_else(|e| e.into_inner());
                            if is_busy {
                                o.busy_targets.push(target);
                            }
                            o.listings.push(listing);
                        }

                        {
                            let (lock, cv) = &*state;
                            let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
                            g.in_flight = g.in_flight.saturating_sub(1);
                            for ct in next_children {
                                g.queue.push_back(ct);
                            }
                            if g.queue.is_empty() && g.in_flight == 0 {
                                g.done = true;
                            }
                            cv.notify_all();
                        }
                    }

                    if bg {
                        unsafe {
                            let _ = SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_END);
                        }
                    }
                });
        }
    });

    let remaining: Vec<Target> = {
        let (lock, _) = &*state;
        let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
        g.queue.drain(..).collect()
    };
    let mut final_out = Arc::try_unwrap(out)
        .map(|m| m.into_inner().unwrap_or_else(|e| e.into_inner()))
        .unwrap_or_default();
    final_out.remaining = remaining;
    final_out.threads_used = spawned.load(Ordering::Relaxed);
    final_out
}

/// Resumes an interrupted crawl from its saved `remaining` targets.
pub fn resume_crawl(
    lister: &Arc<WinLister>,
    options: &CrawlOptions,
    remaining: Vec<Target>,
) -> CrawlOutput {
    let workers = options.threads.clamp(1, CALM_THREADS);
    let stop = options
        .stop
        .clone()
        .unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
    run_pool(
        lister,
        options.unit,
        options.addressing,
        remaining,
        workers,
        &stop,
        options.descend.as_ref(),
    )
}

/// Convenience helper: extracts all folder keys seen in `listings`.
pub fn listed_keys(listings: &[Listing]) -> Vec<FolderKey> {
    listings.iter().filter_map(|l| l.key).collect()
}
