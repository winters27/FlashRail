//! The real-window suite: cases that need a desktop session, a real GPUI window and real input.
//!
//! `cargo test` builds this target and runs it with no arguments, where it prints a skip line and
//! passes, so a type error here still turns `npm run verify` red without a window ever
//! opening on a build agent. `npm run verify:native-real` runs it with `SILL_REAL_WINDOW=1`.
//! `--list` and `--list --ignored` answer in libtest's format, which `scripts/test-names.mjs`
//! reads. The cases arrive from L1.1.

/// Every case: its name as `--list` prints it, and its body, which panics to fail.
const CASES: &[(&str, fn())] = &[];

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--list") {
        let ignored = args.iter().any(|a| a == "--ignored");
        let listed: &[(&str, fn())] = if ignored { &[] } else { CASES };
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
    for (name, case) in CASES {
        println!("real_window: {name} ...");
        case();
        println!("real_window: {name} ok");
    }
    println!("real_window: {} cases passed", CASES.len());
}
