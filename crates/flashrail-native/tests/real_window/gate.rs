//! The cycle gate's judgement, kept apart from the reading so a case can feed it readings of its
//! own: every reading is printed, every check is made, and only then is one verdict given that
//! names each check that failed. A gate that asserts its cheapest number first throws away the
//! evidence a rare failure needs.

use std::collections::BTreeMap;

/// What one reading at rest holds.
#[derive(Debug, Clone, Default)]
pub struct Reading {
    /// The summon it was read after.
    pub round: u32,
    /// Rust's live bytes.
    pub bytes: usize,
    pub kernel: u32,
    pub gdi: u32,
    pub user: u32,
    /// Kernel handles by type, threads by where they began.
    pub by_type: BTreeMap<String, usize>,
    /// The process's threads, each `name (began in or outside Flashrail)`.
    pub threads: Vec<String>,
    /// The process's windows, each `class (thread)`.
    pub windows: Vec<String>,
    /// The row icons: answered, asking, failed.
    pub icons: (usize, usize, usize),
}

/// What is in `after` and not in `before`, and the reverse, counted as multisets.
fn moved(before: &[String], after: &[String]) -> (Vec<String>, Vec<String>) {
    let count = |list: &[String]| {
        let mut counts: BTreeMap<String, isize> = BTreeMap::new();
        for one in list {
            *counts.entry(one.clone()).or_default() += 1;
        }
        counts
    };
    let (was, now) = (count(before), count(after));
    let mut came = Vec::new();
    let mut went = Vec::new();
    for key in was
        .keys()
        .chain(now.keys())
        .collect::<std::collections::BTreeSet<_>>()
    {
        let change = now.get(key).copied().unwrap_or(0) - was.get(key).copied().unwrap_or(0);
        for _ in 0..change.max(0) {
            came.push(key.clone());
        }
        for _ in 0..(-change).max(0) {
            went.push(key.clone());
        }
    }
    (came, went)
}

/// The gate's report over `readings` (the first is the baseline, after the warm-up) and every
/// check that failed: no reading holds more live bytes than the first (a fall of a few bytes is
/// not a leak, and is reported), GDI and USER handles equal, and no type of kernel handle more
/// than at the baseline, threads that began outside Flashrail left out. `outside` is the type
/// those threads' handles are counted under.
pub fn judged(readings: &[Reading], outside: &str) -> (String, Vec<String>) {
    judged_with(readings, outside, Pool::default())
}

/// What the Windows thread pool brought between the first reading and the last: GPUI runs its
/// background tasks on that pool, and a pool thread that began in between holds its own, for as
/// long as it lives: one USER object (the thread's first call into `user32`, which a task that
/// wakes the UI thread makes), a few kernel handles (an event, a completion port), and the bytes
/// of GPUI's per-thread task timings, a 728-byte thread-local its first task makes. None of it
/// is the launcher's, and none of it is there while no thread began.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Pool {
    /// Threads that began outside Flashrail's image after the first reading and live at the last.
    pub came: usize,
    /// The live bytes noted on the stacks of the thread-local state those threads made.
    pub bytes: usize,
}

impl Pool {
    /// The pool's change between `first` and `last`, with `bytes` of new threads' own state.
    ///
    /// A thread is new when the thread list names one at the last reading that it did not at the
    /// first, or when the kernel holds a handle to one more thread that began outside Flashrail's
    /// image (`outside` is the type those are counted under): a thread can begin and end between
    /// the two moments the readings read the list and the handles, and the handle outlives it.
    /// Neither says less than the other, so the larger is taken: the net of the handle counts
    /// alone reads a new thread beside one that ended as none.
    pub fn between(first: &Reading, last: &Reading, bytes: usize, outside: &str) -> Pool {
        let (came, _) = moved(&first.threads, &last.threads);
        let listed = came.iter().filter(|one| one.ends_with("(outside)")).count();
        let held = |reading: &Reading| reading.by_type.get(outside).copied().unwrap_or(0);
        let came = listed.max(held(last).saturating_sub(held(first)));
        Pool {
            came,
            bytes: if came == 0 { 0 } else { bytes },
        }
    }
}

/// [`judged`] with what the pool's new threads hold left out: the bytes of their own state, one
/// USER object each, and up to two kernel handles of each type each. A reading with no new
/// thread is judged as [`judged`] judges it.
pub fn judged_with(readings: &[Reading], outside: &str, pool: Pool) -> (String, Vec<String>) {
    let mut report = String::new();
    let mut failed = Vec::new();
    let (Some(first), Some(last)) = (readings.first(), readings.last()) else {
        return ("no readings".to_string(), vec!["no readings".to_string()]);
    };
    for one in readings {
        report.push_str(&format!(
            "after summon {}: {} live bytes, kernel {} GDI {} USER {}, icons answered {} asking {} failed {}\n",
            one.round, one.bytes, one.kernel, one.gdi, one.user, one.icons.0, one.icons.1, one.icons.2
        ));
    }
    let series: Vec<usize> = readings.iter().map(|one| one.bytes).collect();
    let mut judged_series = series.clone();
    if let Some(end) = judged_series.last_mut() {
        *end = end.saturating_sub(pool.bytes);
    }
    if judged_series.iter().any(|bytes| *bytes > first.bytes) {
        failed.push(if pool.bytes == 0 {
            format!("live bytes grew: {series:?}")
        } else {
            format!(
                "live bytes grew: {series:?}, with the {} bytes of {} new thread(s)' own state left out of the last",
                pool.bytes, pool.came
            )
        });
    }
    if last.gdi != first.gdi || last.user < first.user || last.user > first.user + pool.came as u32
    {
        failed.push(format!(
            "GDI and USER handles after summon {} ({}, {}) and after summon {} ({}, {}){}",
            first.round,
            first.gdi,
            first.user,
            last.round,
            last.gdi,
            last.user,
            if pool.came == 0 {
                String::new()
            } else {
                format!(", with {} new thread(s) outside Flashrail's image, a USER object each", pool.came)
            }
        ));
    }
    let grew: Vec<String> = last
        .by_type
        .iter()
        .filter(|(kind, _)| kind.as_str() != outside)
        .filter(|(kind, held)| {
            **held > first.by_type.get(*kind).copied().unwrap_or(0) + 2 * pool.came
        })
        .map(|(kind, held)| {
            format!(
                "{kind} {} -> {held}",
                first.by_type.get(kind).copied().unwrap_or(0)
            )
        })
        .collect();
    if !grew.is_empty() {
        failed.push(format!("kernel handles grew by type: {}", grew.join(", ")));
    }
    report.push_str(&format!(
        "kernel handles by type after summon {}: {:?}\nafter summon {}: {:?}\n",
        first.round, first.by_type, last.round, last.by_type
    ));
    let (came, went) = moved(&first.threads, &last.threads);
    report.push_str(&format!("threads came: {came:?}; went: {went:?}\n"));
    let (came, went) = moved(&first.windows, &last.windows);
    report.push_str(&format!("windows came: {came:?}; went: {went:?}\n"));
    (report, failed)
}

/// The judgement handed a bytes step and a USER step names both, and the rest of what it read,
/// and a thread that began outside Flashrail growing is left out while one of Flashrail's is not.
pub fn self_check() {
    const OUTSIDE: &str = "Thread, began outside";
    let reading = |round, bytes, user, threads: usize, outside: usize, windows: &[&str]| Reading {
        round,
        bytes,
        kernel: 600,
        gdi: 40,
        user,
        by_type: BTreeMap::from([
            ("Event".to_string(), 100),
            ("Thread".to_string(), threads),
            (OUTSIDE.to_string(), outside),
        ]),
        threads: vec!["flashrail-ui (in)".to_string()],
        windows: windows.iter().map(|one| one.to_string()).collect(),
        icons: (2, 0, 0),
    };
    let clean = [
        reading(18, 1000, 30, 10, 4, &["GPUI (ui)"]),
        reading(30, 998, 30, 10, 6, &["GPUI (ui)"]),
        reading(36, 1000, 30, 10, 9, &["GPUI (ui)"]),
    ];
    let (_, failed) = judged(&clean, OUTSIDE);
    assert!(
        failed.is_empty(),
        "the gate's self-check failed clean readings: {failed:?}"
    );
    let stepped = [
        reading(18, 1000, 30, 10, 4, &["GPUI (ui)"]),
        reading(30, 1728, 31, 11, 4, &["GPUI (ui)", "MSCTFIME UI (ui)"]),
        reading(36, 1728, 31, 11, 4, &["GPUI (ui)", "MSCTFIME UI (ui)"]),
    ];
    let (report, failed) = judged(&stepped, OUTSIDE);
    assert_eq!(failed.len(), 3, "the gate's self-check: {failed:?}");
    assert!(failed[0].contains("[1000, 1728, 1728]"), "{failed:?}");
    assert!(failed[1].contains("(40, 31)"), "{failed:?}");
    assert!(failed[2].contains("Thread 10 -> 11"), "{failed:?}");
    assert!(
        report.contains("windows came: [\"MSCTFIME UI (ui)\"]"),
        "{report}"
    );
    assert!(
        report.contains("after summon 30: 1728 live bytes"),
        "{report}"
    );
    // A pool thread that began between the readings brings its own: 728 bytes of state, a USER
    // object and an event and a completion port, and they are left out for it and for no other.
    let first = reading(0, 1000, 30, 10, 4, &["GPUI (ui)"]);
    let with_thread = |bytes, user, events| {
        let mut last = reading(100, bytes, user, 10, 4, &["GPUI (ui)"]);
        last.threads.push("77, unnamed (outside)".to_string());
        last.by_type.insert("Event".to_string(), events);
        last.by_type.insert("IoCompletion".to_string(), 3);
        last
    };
    let mut before = first.clone();
    before.by_type.insert("IoCompletion".to_string(), 1);
    let judge = |last: &Reading, with: usize| {
        let pool = Pool::between(&before, last, with, OUTSIDE);
        judged_with(&[before.clone(), last.clone()], OUTSIDE, pool)
    };
    let last = with_thread(1728, 31, 101);
    let (report, failed) = judge(&last, 728);
    assert!(report.contains("threads came: [\"77, unnamed (outside)\"]"), "{report}");
    assert_eq!(failed, Vec::<String>::new(), "a pool thread's own was judged a leak");
    // One byte more than the thread's state, a second USER object, a third event, or a
    // completion port past the two each thread may bring: each is a leak, and is named.
    let (_, failed) = judge(&with_thread(1729, 31, 101), 728);
    assert!(failed.len() == 1 && failed[0].contains("live bytes grew"), "{failed:?}");
    let (_, failed) = judge(&with_thread(1728, 32, 101), 728);
    assert!(failed.len() == 1 && failed[0].contains("(40, 32)"), "{failed:?}");
    let (_, failed) = judge(&with_thread(1728, 31, 103), 728);
    assert!(failed.len() == 1 && failed[0].contains("Event 100 -> 103"), "{failed:?}");
    let mut more = with_thread(1728, 31, 101);
    more.by_type.insert("IoCompletion".to_string(), 4);
    let (_, failed) = judge(&more, 728);
    assert!(failed.len() == 1 && failed[0].contains("IoCompletion 1 -> 4"), "{failed:?}");
    // With no new thread, the same step is the three failures it was; and a USER object that
    // went is not a thread's.
    let mut none = with_thread(1728, 31, 101);
    none.threads.pop();
    let (_, failed) = judge(&none, 728);
    assert_eq!(failed.len(), 3, "{failed:?}");
    let (_, failed) = judge(&with_thread(1000, 29, 100), 0);
    assert!(failed.iter().any(|one| one.contains("(40, 29)")), "{failed:?}");
    // A thread that began and ended between the list and the handles is seen by its handle
    // alone, beside one that ended before the last reading: the net of the lists says none.
    let mut by_handle = with_thread(1728, 31, 101);
    by_handle.threads.pop();
    by_handle.by_type.insert(OUTSIDE.to_string(), 5);
    let (_, failed) = judge(&by_handle, 728);
    assert_eq!(failed, Vec::<String>::new(), "a thread seen by its handle was judged a leak");
}
