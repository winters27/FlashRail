//! What the settings step of an index build costs on this PC (SECTION-CS2 9, steps B4 and B5):
//! the list, this PC's checks and the records, with a live read of Windows' files (a run's first
//! build, or one after Windows rewrote them) and with stamps that did not move; and the process's
//! private bytes before the step, after it with the records held, and after they are dropped.
//!
//!     cargo test --release --test probes probe_settings_cost -- --ignored --nocapture

#![cfg(windows)]

use std::time::Instant;

fn private_bytes() -> i64 {
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
    use windows::Win32::System::Threading::GetCurrentProcess;
    let mut counters = PROCESS_MEMORY_COUNTERS_EX::default();
    // SAFETY: the current process's pseudo handle and a local of the size passed.
    let _ = unsafe {
        GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut counters as *mut _ as *mut _,
            std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        )
    };
    counters.PrivateUsage as i64
}

/// The settings step as the scan runs it, for a person with no state on any row.
fn step(live: &flashrail_core::settings_catalog::live::Live) -> usize {
    let list = flashrail_core::settings_catalog::settings_list(live);
    flashrail_core::settings_rows::records(list, &Default::default()).len()
}

#[test]
#[ignore = "times this PC's settings list"]
fn time_the_settings_step() {
    use flashrail_core::settings_catalog::live::Live;
    let mut read = Vec::new();
    let mut kept = Vec::new();
    let mut rows = 0;
    for _ in 0..5 {
        let live = Live::default();
        let before = private_bytes();
        let started = Instant::now();
        let list = flashrail_core::settings_catalog::settings_list(&live);
        let records = flashrail_core::settings_rows::records(list, &Default::default());
        read.push(started.elapsed().as_secs_f64() * 1000.0);
        let held = private_bytes();
        rows = records.len();
        drop(records);
        let dropped = private_bytes();
        let started = Instant::now();
        let again = step(&live);
        kept.push(started.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(again, rows, "the second build has other rows");
        println!(
            "private bytes: records held {:+}, dropped {:+}",
            held - before,
            dropped - before
        );
    }
    let worst = |all: &[f64]| all.iter().cloned().fold(0.0, f64::max);
    println!(
        "{rows} rows; with a live read: {read:.1?} ms, worst {:.1} ms",
        worst(&read)
    );
    println!(
        "stamps unchanged: {kept:.1?} ms, worst {:.1} ms",
        worst(&kept)
    );
}
