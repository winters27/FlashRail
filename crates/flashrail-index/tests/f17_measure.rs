//! F1.7 real-PC release measurement harness (`SECTION-F1-R7.md` § 1, § 12.1).
//!
//! Runs unelevated against this machine's real fixed NTFS volumes using a scratch data directory
//! and a scratch probe folder (both deleted on drop), measuring S1, S2, S5a, S5b, S6a, S6b, S7,
//! S7c, S9, S11, S13, S14, S15, S16, S18, S20, and S28 (L1/L3) in release mode.
//!
//! Run on Windows (never in default CI):
//! `f17_measure-*.exe --ignored --nocapture --test-threads=1`

#![cfg(windows)]

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use flashrail_index::engine::crawl::Filters;
use flashrail_index::engine::follow::{Engine, Inputs, Woke};
use flashrail_index::engine::index::Bounds;
use flashrail_index::engine::memory::{MemoryState, Rules};
use flashrail_index::platform::windows::port::WaitResult;
use flashrail_index::platform::windows::runtime::{
    WinPlatform, WAKE_JOURNAL_BASE, WAKE_WATCH_BASE,
};
use flashrail_index::platform::windows::spellings::{default_exclusions_v2, resolve_windows_scope};
use flashrail_match::matcher::MatchClass;
use flashrail_match::rules::Env;
use flashrail_match::scope::junk_names;

#[repr(C)]
#[derive(Default)]
struct ProcessMemoryCountersEx {
    cb: u32,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
    private_usage: usize,
}

#[repr(C)]
#[derive(Default)]
struct IoCounters {
    read_operation_count: u64,
    write_operation_count: u64,
    other_operation_count: u64,
    read_transfer_count: u64,
    write_transfer_count: u64,
    other_transfer_count: u64,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcess() -> isize;
    fn K32GetProcessMemoryInfo(
        process: isize,
        ppsmemcounters: *mut ProcessMemoryCountersEx,
        cb: u32,
    ) -> i32;
    fn GetProcessHandleCount(process: isize, pdw_handle_count: *mut u32) -> i32;
    fn GetProcessIoCounters(process: isize, lp_io_counters: *mut IoCounters) -> i32;
    fn GetCompressedFileSizeW(lp_file_name: *const u16, lp_file_size_high: *mut u32) -> u32;
}

fn mem_counters() -> ProcessMemoryCountersEx {
    let mut c = ProcessMemoryCountersEx {
        cb: std::mem::size_of::<ProcessMemoryCountersEx>() as u32,
        ..Default::default()
    };
    unsafe {
        K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb);
    }
    c
}

fn handle_count() -> u32 {
    let mut n = 0u32;
    unsafe {
        GetProcessHandleCount(GetCurrentProcess(), &mut n);
    }
    n
}

fn io_counters() -> IoCounters {
    let mut c = IoCounters::default();
    unsafe {
        GetProcessIoCounters(GetCurrentProcess(), &mut c);
    }
    c
}

fn allocated_file_size(path: &Path) -> u64 {
    let wide: Vec<u16> = OsStr::new(path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut high = 0u32;
    let low = unsafe { GetCompressedFileSizeW(wide.as_ptr(), &mut high) };
    if low == u32::MAX {
        std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
    } else {
        ((high as u64) << 32) | (low as u64)
    }
}

struct DiskStats {
    files: usize,
    logical: u64,
    allocated: u64,
    names: Vec<String>,
}

fn disk_stats(root: &Path) -> DiskStats {
    let mut out = DiskStats {
        files: 0,
        logical: 0,
        allocated: 0,
        names: Vec::new(),
    };
    fn walk(base: &Path, dir: &Path, out: &mut DiskStats) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() {
                walk(base, &p, out);
            } else {
                out.files += 1;
                out.logical += entry.metadata().map(|m| m.len()).unwrap_or(0);
                out.allocated += allocated_file_size(&p);
                if let Ok(rel) = p.strip_prefix(base) {
                    out.names.push(rel.to_string_lossy().into_owned());
                }
            }
        }
    }
    walk(root, root, &mut out);
    out.names.sort();
    out
}

struct CleanupDir(PathBuf);
impl Drop for CleanupDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn mb(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

fn percentile_ms(samples: &mut [f64], p: f64) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    samples.sort_by(|a, b| a.total_cmp(b));
    let idx = ((samples.len() as f64 - 1.0) * p).round() as usize;
    samples[idx.min(samples.len() - 1)]
}

fn fixed_roots_of(units: &[flashrail_index::platform::UnitInfo]) -> Vec<String> {
    let mut fixed: Vec<String> = units
        .iter()
        .filter(|u| u.present && u.fixed)
        .map(|u| {
            if u.display.len() == 2 && u.display.ends_with(':') {
                format!(r"{}\", u.display)
            } else {
                u.display.clone()
            }
        })
        .collect();
    fixed.sort_by_key(|s| s.to_lowercase());
    fixed.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    fixed
}

fn wake_until_settled(
    engine: &mut Engine,
    plat: &mut WinPlatform,
    max_iters: usize,
    on_step: &mut dyn FnMut(&Engine, &WinPlatform),
) {
    for _ in 0..max_iters {
        let woke = engine.wake(plat);
        on_step(engine, plat);
        if woke == Woke::Died {
            break;
        }
        if woke == Woke::Idle && !engine.index.wants_a_step() && engine.settled() {
            break;
        }
        if woke == Woke::Idle && !engine.index.wants_a_step() {
            // Drain any pending port wake briefly before deciding idle.
            if let WaitResult::Packets(pkts) = plat.port.wait(10, 16, true) {
                for p in pkts {
                    if (p.key & !0xFFFF) == WAKE_JOURNAL_BASE {
                        plat.on_journal_completion((p.key & 0xFFFF) as u32, p.overlapped);
                    }
                }
            } else {
                break;
            }
        }
    }
}

#[test]
#[ignore = "F1.7 real-PC release measurement"]
fn f17_real_pc_benchmarks_vs_everything() {
    let pid = std::process::id();
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let data_dir = CleanupDir(std::env::temp_dir().join(format!("flashrail-f17-store-{pid}-{ts}")));
    std::fs::create_dir_all(&data_dir.0).expect("create scratch data_dir");

    let home = std::env::var("USERPROFILE").expect("USERPROFILE");
    let probe_dir = CleanupDir(PathBuf::from(&home).join(format!("flashrail-f17-probe-{pid}-{ts}")));
    std::fs::create_dir_all(&probe_dir.0).expect("create probe_dir");

    println!("==================================================================");
    println!("  FLASHRAIL F1.7 REAL-PC RELEASE MEASUREMENT (P0 WHOLE-MACHINE)");
    println!("==================================================================");
    println!("data_dir  : {}", data_dir.0.display());
    println!("probe_dir : {}", probe_dir.0.display());

    let baseline_mem = mem_counters();
    let baseline_handles = handle_count();
    println!(
        "baseline  : Private={:.2} MB, WS={:.2} MB, Handles={}",
        mb(baseline_mem.private_usage as u64),
        mb(baseline_mem.working_set_size as u64),
        baseline_handles
    );

    // ------------------------------------------------------------------
    // Phase 1: Cold First Full Base on Real Fixed Volumes (S6a, S6b, S5a, S5b, S9, L3)
    // ------------------------------------------------------------------
    let t_start = Instant::now();
    let mut plat = WinPlatform::open(&data_dir.0).expect("WinPlatform::open");
    let exclusions = default_exclusions_v2();
    plat.set_scope_hints(&[], &exclusions);
    let units = plat.sync_derived_units();
    let fixed = fixed_roots_of(&units);
    println!("fixed vols: {:?} ({} derived units)", fixed, units.len());

    let resolved = resolve_windows_scope(&[], Some(&home), &fixed, &exclusions, false, 1, 2);
    let inputs = Inputs {
        filters: Filters {
            noise: junk_names(),
            skips: Default::default(),
        },
        env: Env::of_process(),
        cwd: PathBuf::from(r"C:\"),
    };
    let memory = Arc::new(MemoryState::new(Rules::Windows));
    plat.set_memory_state(Arc::clone(&memory));

    let mut engine = Engine::open_with_memory(
        &mut plat,
        pid,
        resolved.scope.clone(),
        inputs.clone(),
        Bounds::FULL,
        Arc::clone(&memory),
    )
    .expect("Engine::open_with_memory");

    let mut first_answer_time: Option<Duration> = None;
    let mut first_answer_entries: u64 = 0;
    let mut peak_private: usize = baseline_mem.private_usage;
    let mut peak_ws: usize = baseline_mem.working_set_size;
    let mut base_transitions: Vec<(f64, u64, u64)> = Vec::new();
    let mut last_base_entries: u64 = 0;
    let mut wakes: u64 = 0;
    let mut last_log_secs: u64 = 0;
    let mut last_job_kind: String = String::new();
    let mut peak_wake: (u64, f64) = (0, 0.0);

    wake_until_settled(&mut engine, &mut plat, 200_000, &mut |eng, p| {
        wakes += 1;
        let mc = mem_counters();
        let elapsed_s = t_start.elapsed().as_secs_f64();
        if mc.private_usage > peak_private {
            peak_private = mc.private_usage;
            peak_wake = (wakes, elapsed_s);
        }
        if mc.working_set_size > peak_ws {
            peak_ws = mc.working_set_size;
        }
        let job_kind = format!("{:?}", eng.index.job());
        let should_log = job_kind != last_job_kind || elapsed_s as u64 >= last_log_secs + 10;
        if let Ok(parts) = eng.index.parts(p) {
            let total = parts.base_entries.saturating_add(parts.changed);
            if first_answer_time.is_none() && total > 0 {
                first_answer_time = Some(t_start.elapsed());
                first_answer_entries = total;
            }
            if parts.base_entries != last_base_entries {
                last_base_entries = parts.base_entries;
                base_transitions.push((
                    elapsed_s,
                    parts.base_entries,
                    parts.changed,
                ));
            }
            if should_log {
                last_job_kind = job_kind.clone();
                last_log_secs = elapsed_s as u64;
                println!(
                    "  [trace {:5.1}s] wakes={wakes:<3} base={:<7} changed={:<7} priv={:5.1}MB idx_priv={:4.1}MB ws={:5.1}MB job={job_kind}",
                    elapsed_s,
                    parts.base_entries,
                    parts.changed,
                    mb(mc.private_usage as u64),
                    mb(parts.private),
                    mb(mc.working_set_size as u64),
                );
            }
        }
    });

    let total_install_time = t_start.elapsed();
    let parts_hidden = engine.index.parts(&plat).expect("parts hidden");
    let mem_hidden = mem_counters();
    let disk_steady = disk_stats(&data_dir.0);
    let persistent_alloc: u64 = disk_steady
        .names
        .iter()
        .filter(|n| !n.ends_with(".tmp"))
        .map(|n| allocated_file_size(&data_dir.0.join(n)))
        .sum();
    let tmp_alloc: u64 = disk_steady.allocated.saturating_sub(persistent_alloc);
    let bytes_per_entry = if parts_hidden.base_entries > 0 {
        persistent_alloc as f64 / parts_hidden.base_entries as f64
    } else {
        0.0
    };
    let peak_private_above_baseline = peak_private.saturating_sub(baseline_mem.private_usage);

    println!("\n--- PHASE 1: INITIAL P0 CRAWL & BASE INSTALL ---");
    println!(
        "base installs    : {:?}",
        base_transitions
            .iter()
            .map(|(s, b, c)| format!("{s:.1}s: base={b}, changed={c}"))
            .collect::<Vec<_>>()
    );
    println!(
        "S6a first answer : {:.2} s ({} entries) [gate <= 15.0 s]",
        first_answer_time.unwrap_or_default().as_secs_f64(),
        first_answer_entries
    );
    println!(
        "S6b full install : {:.2} s (base_entries={}, changed={}) [gate <= 90.0 s]",
        total_install_time.as_secs_f64(),
        parts_hidden.base_entries,
        parts_hidden.changed
    );
    println!(
        "S5a build peak   : +{:.2} MB private above baseline (process peak={:.2} MB at wake={} {:.1}s) [gate <= 64.0 MB]",
        mb(peak_private_above_baseline as u64),
        mb(peak_private as u64),
        peak_wake.0,
        peak_wake.1
    );
    println!(
        "S5b WS peak      : {:.2} MB (OS peak WS={:.2} MB) [gate <= 256.0 MB]",
        mb(peak_ws as u64),
        mb(mem_hidden.peak_working_set_size as u64)
    );
    println!(
        "S1  hidden RAM   : index_private={:.2} MB, process_private={:.2} MB, mapped={:.2} MB [gate index <= 3.0 MB]",
        mb(parts_hidden.private),
        mb(mem_hidden.private_usage as u64),
        mb(plat.storage.mapped_bytes())
    );
    println!(
        "S9  steady disk  : persistent={:.2} MB (B={:.1} B/entry [gate <= 168.0]), live_tmp={:.2} MB, total={:.2} MB, files={}",
        mb(persistent_alloc),
        bytes_per_entry,
        mb(tmp_alloc),
        mb(disk_steady.allocated),
        disk_steady.files
    );

    // While open, only `t-*.tmp` and `scan-*.tmp` (delete-on-close mapped tables) may exist as `.tmp`.
    let orphan_scratch: Vec<&String> = disk_steady
        .names
        .iter()
        .filter(|n| {
            n.ends_with(".tmp")
                && !n.contains("t-folders-")
                && !n.contains("t-overlay-")
                && !n.contains("t-stamps-")
                && !n.contains("t-dates-")
                && !n.contains("scan-")
        })
        .collect();
    println!(
        "L3  open files   : {} total files, {} unexpected build/scratch tmp files",
        disk_steady.files,
        orphan_scratch.len()
    );
    assert!(
        orphan_scratch.is_empty(),
        "L3 violation: unexpected build scratch files left behind: {orphan_scratch:?}"
    );

    // ------------------------------------------------------------------
    // Phase 2: Shown RAM (S2) & Hide Release
    // ------------------------------------------------------------------
    engine.summon(&mut plat).expect("summon");
    let search = engine.search();
    let reader = plat.storage.map_reader();
    for q in ["readme", "cargo", "flashrail", "settings", "ext:rs"] {
        let _ =
            search.query_with_snapshot(|| reader.snapshot(), q, &[], 20, 0, 0, false, &mut || false);
    }
    let parts_shown = engine.index.parts(&plat).expect("parts shown");
    let mem_shown = mem_counters();
    println!("\n--- PHASE 2: SHOWN RAM & HIDE ---");
    println!(
        "S2  shown RAM    : index_private={:.2} MB, process_private={:.2} MB [gate index <= 5.0 MB]",
        mb(parts_shown.private),
        mb(mem_shown.private_usage as u64)
    );
    engine.hide(&mut plat);

    // ------------------------------------------------------------------
    // Phase 3: Clean Quit (flush_for_quit) + Cold Reopen to First Answer (S11, S7c)
    // ------------------------------------------------------------------
    let t_quit = Instant::now();
    engine.flush_for_quit(&mut plat);
    let quit_ms = t_quit.elapsed().as_secs_f64() * 1000.0;
    drop(search);
    drop(reader);
    drop(engine);
    drop(plat);

    // L3 closed check: once closed, delete-on-close `.tmp` files must all be gone!
    let closed_disk = disk_stats(&data_dir.0);
    let closed_tmps: Vec<&String> = closed_disk
        .names
        .iter()
        .filter(|n| n.ends_with(".tmp"))
        .collect();
    println!(
        "L3  closed files : {} files, allocated={:.2} MB, remaining .tmp={}",
        closed_disk.files,
        mb(closed_disk.allocated),
        closed_tmps.len()
    );
    assert!(
        closed_tmps.is_empty(),
        "L3 violation: .tmp files survived close: {closed_tmps:?}"
    );

    let t_reopen = Instant::now();
    let mut plat = WinPlatform::open(&data_dir.0).expect("reopen WinPlatform");
    plat.set_memory_state(Arc::clone(&memory));
    plat.set_scope_hints(&[], &exclusions);
    let _ = plat.sync_derived_units();
    let mut engine = Engine::open_with_memory(
        &mut plat,
        pid,
        resolved.scope.clone(),
        inputs,
        Bounds::FULL,
        Arc::clone(&memory),
    )
    .expect("reopen Engine");
    let reopen_open_ms = t_reopen.elapsed().as_secs_f64() * 1000.0;
    let search = engine.search();
    let reader = plat.storage.map_reader();
    let t_first_q = Instant::now();
    let first_hits = search
        .query_with_snapshot(|| reader.snapshot(), "readme", &[], 20, 0, 0, false, &mut || false)
        .unwrap_or_default();
    let first_query_ms = t_first_q.elapsed().as_secs_f64() * 1000.0;
    let open_to_answer_ms = t_reopen.elapsed().as_secs_f64() * 1000.0;

    println!("\n--- PHASE 3: CLEAN QUIT & REOPEN ---");
    println!("quit flush_for_quit : {:.2} ms [gate <= 2000 ms]", quit_ms);
    println!(
        "S11 reopen->answer  : open={:.2} ms, first_query={:.2} ms ({} hits), total={:.2} ms",
        reopen_open_ms,
        first_query_ms,
        first_hits.len(),
        open_to_answer_ms
    );

    // ------------------------------------------------------------------
    // Phase 4: Live Query Latencies Across All Query Shapes (S7)
    // ------------------------------------------------------------------
    engine.summon(&mut plat).expect("summon for queries");
    wake_until_settled(&mut engine, &mut plat, 64, &mut |_, _| {});

    println!("\n--- PHASE 4: REAL C:\\ QUERY LATENCIES (LIMIT 20 & 200) ---");
    let groups: &[(&str, &[&str])] = &[
        (
            "single_word",
            &[
                "readme", "config", "cargo", "flashrail", "settings", "package", "shader",
                "license", "index", "notes",
            ],
        ),
        ("one_letter", &["a", "s", "r", "f", "c"]),
        (
            "several_words",
            &[
                "flashrail core",
                "cargo toml",
                "readme md",
                "windows settings",
                "settings mod",
                "native ui",
            ],
        ),
        ("typo_fuzzy", &["flshrail", "settngs", "documnts", "packge"]),
        (
            "ext_filter",
            &["ext:rs", "ext:md", "ext:png", "ext:toml cargo", "ext:json package"],
        ),
        (
            "path_filter",
            &["path:flashrail", "path:documents", "path:src main", "path:crates index"],
        ),
        (
            "size_and_date",
            &["size:>10mb", "size:>100mb", "dm:today", "dm:week ext:rs"],
        ),
    ];

    for limit in [20usize, 200usize] {
        println!("  [limit = {limit}]");
        for &(group, queries) in groups {
            let mut times_ms = Vec::new();
            let mut total_hits = 0usize;
            for &q in queries {
                // Warm once then measure 5 uncached passes by clearing cache via hide/summon or
                // measuring first cold-cache pass directly!
                for _ in 0..3 {
                    engine.index.clear_search_cache();
                    let t0 = Instant::now();
                    let rows = search
                        .query_with_snapshot(
                            || reader.snapshot(),
                            q,
                            &[],
                            limit,
                            0,
                            0,
                            false,
                            &mut || false,
                        )
                        .unwrap_or_default();
                    times_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
                    total_hits += rows.len();
                }
            }
            let p50 = percentile_ms(&mut times_ms, 0.50);
            let p95 = percentile_ms(&mut times_ms, 0.95);
            let max = percentile_ms(&mut times_ms, 1.00);
            let avg_hits = total_hits as f64 / (queries.len() * 3) as f64;
            println!(
                "    {:<15} p50={:6.2} ms  p95={:6.2} ms  max={:6.2} ms  (avg hits={:.1})",
                group, p50, p95, max, avg_hits
            );
        }
    }

    // Filtered snapshot visitor benchmark (match_path + match_case)
    {
        let t0 = Instant::now();
        let rows = search
            .query_filtered_with_snapshot(
                || reader.snapshot(),
                "Cargo.toml",
                &[],
                20,
                0,
                0,
                false,
                false,
                &mut || false,
                |asked, cand| {
                    cand.name
                        .contains(asked)
                        .then_some((MatchClass::ExactTitle, cand.name.len()))
                },
            )
            .expect("filtered query");
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        println!(
            "  filtered_visitor (match_case 'Cargo.toml'): {:.2} ms ({} hits)",
            ms,
            rows.len()
        );
    }

    // ------------------------------------------------------------------
    // Phase 5: Live NTFS Journal Freshness (S14 Shown, S13 Hidden, S20 Write Cost)
    // ------------------------------------------------------------------
    println!("\n--- PHASE 5: LIVE NTFS JOURNAL FRESHNESS & S20 WRITE COST ---");
    let before_s20_disk = disk_stats(&data_dir.0);
    let shown_file = probe_dir.0.join("needle_shown_f17_unique.txt");
    let t_shown_write = Instant::now();
    std::fs::write(&shown_file, b"f17 live shown needle").expect("write shown needle");

    let mut shown_found_ms = None;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let WaitResult::Packets(pkts) = plat.port.wait(100, 32, true) {
            for p in pkts {
                if (p.key & !0xFFFF) == WAKE_JOURNAL_BASE {
                    plat.on_journal_completion((p.key & 0xFFFF) as u32, p.overlapped);
                } else if (p.key & !0xFFFF) == WAKE_WATCH_BASE {
                    // rootwatch batch
                }
            }
        }
        wake_until_settled(&mut engine, &mut plat, 32, &mut |_, _| {});
        engine.index.clear_search_cache();
        let hits = search
            .query_with_snapshot(
                || reader.snapshot(),
                "needle_shown_f17_unique",
                &[],
                10,
                0,
                0,
                false,
                &mut || false,
            )
            .unwrap_or_default();
        if hits
            .iter()
            .any(|r| r.path.to_ascii_lowercase().ends_with("needle_shown_f17_unique.txt"))
        {
            shown_found_ms = Some(t_shown_write.elapsed().as_secs_f64() * 1000.0);
            break;
        }
    }
    let after_s20_disk = disk_stats(&data_dir.0);
    let s20_logical_delta = after_s20_disk.logical.saturating_sub(before_s20_disk.logical);
    println!(
        "S14 shown live find : {:?} ms [gate <= 1000 ms]",
        shown_found_ms.map(|v| format!("{v:.2}"))
    );
    println!(
        "S20 1-file delta    : logical +{} B, allocated +{} B",
        s20_logical_delta,
        after_s20_disk.allocated.saturating_sub(before_s20_disk.allocated)
    );
    assert!(
        shown_found_ms.is_some_and(|ms| ms <= 1000.0),
        "S14 failed: shown file not found within 1000 ms: {shown_found_ms:?}"
    );

    // Hidden -> summon catch-up (S13)
    engine.hide(&mut plat);
    let hidden_file = probe_dir.0.join("needle_hidden_f17_unique.txt");
    std::fs::write(&hidden_file, b"f17 hidden needle").expect("write hidden needle");
    std::thread::sleep(Duration::from_millis(100));

    let t_catchup = Instant::now();
    engine.summon(&mut plat).expect("summon catch-up");
    wake_until_settled(&mut engine, &mut plat, 64, &mut |_, _| {});
    engine.index.clear_search_cache();
    let hidden_hits = search
        .query_with_snapshot(
            || reader.snapshot(),
            "needle_hidden_f17_unique",
            &[],
            10,
            0,
            0,
            false,
            &mut || false,
        )
        .unwrap_or_default();
    let catchup_ms = t_catchup.elapsed().as_secs_f64() * 1000.0;
    println!(
        "S13 hidden catch-up : {:.2} ms (found={}) [gate <= 100 ms]",
        catchup_ms,
        !hidden_hits.is_empty()
    );
    assert!(
        hidden_hits
            .iter()
            .any(|r| r.path.to_ascii_lowercase().ends_with("needle_hidden_f17_unique.txt")),
        "S13 failed: hidden file not found on first summon catch-up"
    );

    // ------------------------------------------------------------------
    // Phase 6: Rest Wakes & Zero Writes at Rest (S15, S16)
    // ------------------------------------------------------------------
    println!("\n--- PHASE 6: REST WAKES & ZERO WRITES (5 s HIDDEN) ---");
    engine.hide(&mut plat);
    wake_until_settled(&mut engine, &mut plat, 32, &mut |_, _| {});
    let rest_disk_before = disk_stats(&data_dir.0);
    let rest_io_before = io_counters();
    let mut apc_wakes = 0usize;
    let mut packet_wakes = 0usize;
    let rest_end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < rest_end {
        match plat.port.wait(500, 16, true) {
            WaitResult::Apc => apc_wakes += 1,
            WaitResult::Packets(pkts) => {
                packet_wakes += pkts.len();
                for p in pkts {
                    if (p.key & !0xFFFF) == WAKE_JOURNAL_BASE {
                        plat.on_journal_completion((p.key & 0xFFFF) as u32, p.overlapped);
                    }
                }
            }
            WaitResult::Timeout | WaitResult::Error(_) => {}
        }
    }
    let rest_disk_after = disk_stats(&data_dir.0);
    let rest_io_after = io_counters();
    println!(
        "S15/S16 5s hidden   : apc_timer_wakes={} [gate 0], packet_wakes={}, disk_delta={} B, io_write_delta={} B",
        apc_wakes,
        packet_wakes,
        rest_disk_after.logical.saturating_sub(rest_disk_before.logical),
        rest_io_after.write_transfer_count.saturating_sub(rest_io_before.write_transfer_count)
    );
    assert_eq!(apc_wakes, 0, "S16 violation: timer woke while hidden at rest");

    // ------------------------------------------------------------------
    // Phase 7: 20 Summon/Hide Cycles Leak Gate (S18) & 250-file Churn (S28 L1)
    // ------------------------------------------------------------------
    println!("\n--- PHASE 7: 20 SUMMON/HIDE CYCLES (S18) & CHURN (S28 L1) ---");
    // Prime one cycle first so steady-state resources are settled.
    engine.summon(&mut plat).expect("prime summon");
    let _ = search.query_with_snapshot(
        || reader.snapshot(),
        "readme",
        &[],
        20,
        0,
        0,
        false,
        &mut || false,
    );
    engine.hide(&mut plat);

    let s18_handles_before = handle_count();
    let s18_mem_before = mem_counters().private_usage;
    for _ in 0..20 {
        engine.summon(&mut plat).expect("cycle summon");
        for q in ["readme", "cargo", "ext:rs", "path:src", "settings"] {
            let _ = search.query_with_snapshot(
                || reader.snapshot(),
                q,
                &[],
                20,
                0,
                0,
                false,
                &mut || false,
            );
        }
        engine.hide(&mut plat);
    }
    let s18_handles_after = handle_count();
    let s18_mem_after = mem_counters().private_usage;
    let handle_delta = s18_handles_after as i64 - s18_handles_before as i64;
    let mem_delta_kb = (s18_mem_after as i64 - s18_mem_before as i64) as f64 / 1024.0;
    println!(
        "S18 20 cycles       : handles {} -> {} (delta {:+}), private {:.2} -> {:.2} MB (delta {:+.1} KB)",
        s18_handles_before,
        s18_handles_after,
        handle_delta,
        mb(s18_mem_before as u64),
        mb(s18_mem_after as u64),
        mem_delta_kb
    );

    // 250-file churn return-to-baseline
    let churn_dir = probe_dir.0.join("churn_250");
    std::fs::create_dir_all(&churn_dir).expect("churn dir");
    engine.summon(&mut plat).expect("churn summon");
    let l1_handles_before = handle_count();
    for i in 0..250 {
        let _ = std::fs::write(churn_dir.join(format!("churn_{i:03}.txt")), b"payload");
    }
    std::thread::sleep(Duration::from_millis(150));
    if let WaitResult::Packets(pkts) = plat.port.wait(200, 64, true) {
        for p in pkts {
            if (p.key & !0xFFFF) == WAKE_JOURNAL_BASE {
                plat.on_journal_completion((p.key & 0xFFFF) as u32, p.overlapped);
            }
        }
    }
    wake_until_settled(&mut engine, &mut plat, 64, &mut |_, _| {});

    let _ = std::fs::remove_dir_all(&churn_dir);
    std::thread::sleep(Duration::from_millis(150));
    if let WaitResult::Packets(pkts) = plat.port.wait(200, 64, true) {
        for p in pkts {
            if (p.key & !0xFFFF) == WAKE_JOURNAL_BASE {
                plat.on_journal_completion((p.key & 0xFFFF) as u32, p.overlapped);
            }
        }
    }
    wake_until_settled(&mut engine, &mut plat, 64, &mut |_, _| {});
    engine.hide(&mut plat);

    let l1_handles_after = handle_count();
    let final_disk = disk_stats(&data_dir.0);
    println!(
        "S28 L1 250 churn    : handles {} -> {} (delta {:+}), store files={}, allocated={:.2} MB",
        l1_handles_before,
        l1_handles_after,
        l1_handles_after as i64 - l1_handles_before as i64,
        final_disk.files,
        mb(final_disk.allocated)
    );

    engine.flush_for_quit(&mut plat);
    println!("\n==================================================================");
    println!("  F1.7 REAL-PC BENCHMARK COMPLETE");
    println!("==================================================================");
}
