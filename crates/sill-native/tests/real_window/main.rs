//! The real-window suite: cases that need a desktop session, a real GPUI window and real input.
//!
//! `cargo test` builds this target and runs it with no arguments, where it prints a skip line and
//! passes, so a type error here still turns `npm run verify` red without a window ever
//! opening on a build agent. `npm run verify:native-real` runs it with `SILL_REAL_WINDOW=1`.
//! `--list` and `--list --ignored` answer in libtest's format, which `scripts/test-names.mjs`
//! reads. It holds no cases yet.
//!
//! A positional argument filters the cases as libtest's does (a name containing it, or equal to it
//! with `--exact`; `--skip` leaves names containing its value out), so a filtered `cargo test`
//! run, such as command-bodies' `-- calls::`, never opens a window for a case it did not name.

/// Every case: its name as `--list` prints it, and its body, which panics to fail.
const CASES: &[(&str, fn())] = &[];

/// libtest options that take a value, so the value is not read as a filter.
const VALUED: &[&str] = &[
    "--test-threads",
    "--format",
    "--color",
    "--logfile",
    "--skip",
    "-Z",
];

/// The cases a run takes, in order.
fn selected<'a>(cases: &'a [(&'a str, fn())], args: &[String]) -> Vec<&'a (&'a str, fn())> {
    let exact = args.iter().any(|a| a == "--exact");
    let (mut filters, mut skips) = (Vec::new(), Vec::new());
    let mut rest = args.iter();
    while let Some(a) = rest.next() {
        if a == "--skip" {
            skips.extend(rest.next().map(String::as_str));
        } else if VALUED.contains(&a.as_str()) {
            rest.next();
        } else if !a.starts_with('-') {
            filters.push(a.as_str());
        }
    }
    let hit = |name: &str, f: &str| if exact { name == f } else { name.contains(f) };
    cases
        .iter()
        .filter(|(name, _)| filters.is_empty() || filters.iter().any(|f| hit(name, f)))
        .filter(|(name, _)| !skips.iter().any(|s| hit(name, s)))
        .collect()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    selection_holds();
    let cases = selected(CASES, &args);
    if args.iter().any(|a| a == "--list") {
        let ignored = args.iter().any(|a| a == "--ignored");
        let listed: &[&(&str, fn())] = if ignored { &[] } else { &cases };
        for (name, _) in listed {
            println!("{name}: test");
        }
        println!("{} tests, 0 benchmarks", listed.len());
        return;
    }
    if std::env::var("SILL_REAL_WINDOW").as_deref() != Ok("1") {
        println!(
            "real_window: skipped, set SILL_REAL_WINDOW=1 (npm run verify:native-real) to run it"
        );
        return;
    }
    for (name, case) in &cases {
        println!("real_window: {name} ...");
        case();
        println!("real_window: {name} ok");
    }
    println!("real_window: {} cases passed", cases.len());
}

/// The filter, checked on every run before any case: a filtered run that took every case would
/// open real windows for cases nobody asked for.
fn selection_holds() {
    fn nothing() {}
    let probe: &[(&str, fn())] = &[("calls::a", nothing), ("window::opens", nothing)];
    let count = |args: &[&str]| {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        selected(probe, &args).len()
    };
    assert_eq!(count(&[]), 2, "no filter takes every case");
    assert_eq!(count(&["calls::"]), 1, "a positional filter is honoured");
    assert_eq!(
        count(&["window", "--exact"]),
        0,
        "--exact takes whole names"
    );
    assert_eq!(
        count(&["--test-threads", "1"]),
        2,
        "an option's value is not a filter"
    );
    assert_eq!(count(&["--skip", "calls::"]), 1, "--skip leaves names out");
}
