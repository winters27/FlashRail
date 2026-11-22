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
    if series.iter().any(|bytes| *bytes > first.bytes) {
        failed.push(format!("live bytes grew: {series:?}"));
    }
    if (last.gdi, last.user) != (first.gdi, first.user) {
        failed.push(format!(
            "GDI and USER handles after summon {} ({}, {}) and after summon {} ({}, {})",
            first.round, first.gdi, first.user, last.round, last.gdi, last.user
        ));
    }
    let grew: Vec<String> = last
        .by_type
        .iter()
        .filter(|(kind, _)| kind.as_str() != outside)
        .filter(|(kind, held)| **held > first.by_type.get(*kind).copied().unwrap_or(0))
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
}
