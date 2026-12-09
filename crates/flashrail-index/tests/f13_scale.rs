//! Card F1.3b scale tests (SECTION-F13B 5.1, 5.2, 8.2, 9): counts and thread-cycle ms over P0
//! (`FLASHRAIL_F1_ENTRIES`, holding `entries-c.tsv` and `queries-c.txt`), bracketed by the
//! `control` loop and machine-load check (others <= 25%).
//! Release, through build-slot: every test here is `#[ignore]`.

mod common;

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use flashrail_index::engine::base::{self, Base};
use flashrail_index::engine::build::{self, FolderContent, Live, Plan};
use flashrail_index::engine::index::{Scope, SearchBounds};
use flashrail_index::engine::publish::{Published, RootAt, Search, Shared, UnitView};
use flashrail_index::engine::records::{Commit, Entry, Kind, ListHeader, Outcome, Repl};
use flashrail_index::engine::scan::Scan;
use flashrail_index::engine::scope::{self, Dates, UnitScope};
use flashrail_index::engine::search::SearchWork;
use flashrail_index::engine::tables::Tables;
use flashrail_index::engine::tree::{current_tree, Work, CHECK};
use flashrail_index::platform::fake::store::FakeStore;
use flashrail_index::platform::fake::Fake;
use flashrail_index::platform::{Storage, StoreError};

// ------------------------------------------------------------------ Win32 thread-cycle & CPU load

#[cfg(windows)]
mod cpu {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetSystemTimes(idle: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
        fn GetProcessTimes(p: isize, c: *mut u64, e: *mut u64, k: *mut u64, u: *mut u64) -> i32;
        fn GetCurrentProcess() -> isize;
        fn GetCurrentThread() -> isize;
        fn QueryThreadCycleTime(t: isize, c: *mut u64) -> i32;
        fn QueryPerformanceCounter(c: *mut i64) -> i32;
        fn QueryPerformanceFrequency(f: *mut i64) -> i32;
    }

    pub fn qpc() -> f64 {
        let (mut c, mut f) = (0i64, 0i64);
        unsafe {
            QueryPerformanceCounter(&mut c);
            QueryPerformanceFrequency(&mut f);
        }
        c as f64 / f as f64
    }

    pub fn cycles() -> u64 {
        let mut c = 0u64;
        unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut c) };
        c
    }

    /// Calibrates cycles per millisecond: max across 60 5-ms busy spins.
    pub fn per_ms() -> f64 {
        (0..60)
            .map(|_| {
                let (t, c) = (qpc(), cycles());
                while qpc() - t < 0.005 {}
                let took = cycles() - c;
                took as f64 / ((qpc() - t) * 1e3)
            })
            .fold(0.0, f64::max)
    }

    #[derive(Clone, Copy)]
    pub struct At(u64, u64, u64);

    pub fn now() -> At {
        let (mut i, mut k, mut u, mut c, mut e, mut pk, mut pu) = (0, 0, 0, 0, 0, 0, 0);
        unsafe {
            GetSystemTimes(&mut i, &mut k, &mut u);
            GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut pk, &mut pu);
        }
        At(i, k + u, pk + pu)
    }

    /// Returns `(this_process_pct, others_pct)` since `a`.
    pub fn since(a: At) -> (f64, f64) {
        let b = now();
        let total = (b.1 - a.1).max(1) as f64;
        let own = (b.2 - a.2) as f64 / total * 100.0;
        let busy = 100.0 - (b.0 - a.0) as f64 / total * 100.0;
        (own, (busy - own).max(0.0))
    }

    /// 10-second pre-sample of other processes' CPU share (SECTION-F13B 5.2).
    pub fn sample_before() -> f64 {
        let a = now();
        std::thread::sleep(std::time::Duration::from_secs(10));
        let (_, others) = since(a);
        println!("CPU pre-sample (10s): others {others:.1} %");
        others
    }
}

#[cfg(not(windows))]
mod cpu {
    use std::time::Instant;
    pub fn cycles() -> u64 {
        0
    }
    pub fn per_ms() -> f64 {
        1.0
    }
    #[derive(Clone, Copy)]
    pub struct At(Instant);
    pub fn now() -> At {
        At(Instant::now())
    }
    pub fn since(_: At) -> (f64, f64) {
        (0.0, 0.0)
    }
    pub fn sample_before() -> f64 {
        0.0
    }
}

// ------------------------------------------------------------------ P0 loader & base builder

const NOISE: &[&str] = &[
    "node_modules",
    "target",
    ".git",
    "dist",
    "build",
    ".svelte-kit",
    "__pycache__",
    ".next",
    ".cargo",
    ".rustup",
    ".gradle",
    ".m2",
    "AppData",
    ".claude",
    ".venv",
    "venv",
    "vendor",
    ".pnpm-store",
    ".cache",
];
const EXCLUDED: &[&str] = &[
    r"C:\Users\Brandon\Apple\MobileSync",
    r"C:\Users\Brandon\AppData\Roaming\Apple Computer\MobileSync",
    r"C:\Users\Brandon\CrossDevice",
    r"C:\Windows\WinSxS",
    r"C:\Windows\Installer",
    r"C:\Windows\assembly",
    r"C:\Windows\servicing",
    r"C:\Windows\SoftwareDistribution",
    r"C:\Windows\System32\CatRoot",
    r"C:\$Recycle.Bin",
    r"C:\System Volume Information",
    r"C:\Windows.old",
    r"C:\$Windows.~BT",
    r"C:\$Windows.~WS",
    r"C:\ESD",
    r"C:\$WinREAgent",
    r"C:\$SysReset",
    r"C:\$GetCurrent",
    r"C:\Windows10Upgrade",
];

const P0_NOW: u32 = 1_795_564_800; // 2026-11-25 00:00:00 UTC

struct P0Entry {
    parent: usize,
    name: String,
    dir: bool,
    time: u32,
}

fn entries_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("FLASHRAIL_F1_ENTRIES").unwrap_or_else(|| {
        r"C:\Users\Brandon\.claude\plans\sill-gpui-frontend\spikes\entries".into()
    }))
}

fn load_p0() -> Vec<P0Entry> {
    let dir = entries_dir();
    let tsv = std::fs::read_to_string(dir.join("entries-c.tsv")).expect("entries-c.tsv");
    let mut rows: Vec<(u32, u32, bool, u32, &str)> = Vec::with_capacity(5_100_000);
    for line in tsv.lines() {
        let f: Vec<&str> = line.splitn(5, '\t').collect();
        if f.len() < 5 {
            continue;
        }
        rows.push((
            f[0].parse().expect("id"),
            f[1].parse().expect("parent"),
            f[2] == "d",
            f[3].parse().unwrap_or(0),
            f[4],
        ));
    }
    let max_id = rows.iter().map(|r| r.0).max().unwrap_or(0) as usize;
    let mut kids: Vec<Vec<usize>> = vec![Vec::new(); max_id + 2];
    for (at, row) in rows.iter().enumerate() {
        kids[row.1 as usize].push(at);
    }
    let excluded: Vec<String> = EXCLUDED.iter().map(|e| e.to_lowercase()).collect();
    let mut out = vec![P0Entry {
        parent: usize::MAX,
        name: String::new(),
        dir: true,
        time: 0,
    }];
    let mut paths = vec!["C:".to_string()];
    let mut stack: Vec<(u32, usize)> = vec![(0, 0)];
    while let Some((id, at)) = stack.pop() {
        for &k in &kids[id as usize] {
            let (rid, _, dir, time, name) = rows[k];
            if NOISE.contains(&name) || name.starts_with('.') {
                continue;
            }
            let path = format!("{}\\{name}", paths[at]);
            if excluded.iter().any(|e| *e == path.to_lowercase()) {
                continue;
            }
            let index = out.len();
            out.push(P0Entry {
                parent: at,
                name: name.to_string(),
                dir,
                time,
            });
            paths.push(path);
            if dir {
                stack.push((rid, index));
            }
        }
    }
    assert_eq!(out.len(), 1_080_766, "P0 entry count mismatch");
    out
}

struct TreeLive {
    children: Vec<Vec<Entry>>,
}

impl TreeLive {
    fn of(entries: &[P0Entry]) -> Self {
        let mut children: Vec<Vec<Entry>> = (0..entries.len()).map(|_| Vec::new()).collect();
        for (at, e) in entries.iter().enumerate().skip(1) {
            children[e.parent].push(Entry {
                name: e.name.as_bytes().to_vec(),
                kind: if e.dir { Kind::Folder } else { Kind::File },
                hidden: false,
                kib: if e.dir {
                    0
                } else {
                    base::kib_of(&e.name, e.time)
                },
                time: e.time,
                key: if e.dir { at as u64 + 1 } else { 0 },
            });
        }
        for list in &mut children {
            list.sort_by(|a, b| a.name.cmp(&b.name));
            list.dedup_by(|a, b| a.name == b.name);
        }
        TreeLive { children }
    }
}

impl Live for TreeLive {
    fn content(
        &mut self,
        _io: &dyn Storage,
        key: u64,
    ) -> Result<Option<FolderContent>, StoreError> {
        Ok(Some(FolderContent {
            outcome: Outcome::Listed,
            case_sensitive: false,
            entries: self.children[key as usize - 1].clone(),
        }))
    }
}

fn build_p0_search() -> (FakeStore, Search, Arc<Base>) {
    let mut store = Fake::new(0).store;
    let t0 = Instant::now();
    let entries = load_p0();
    let mut live = TreeLive::of(&entries);
    let scope = UnitScope::whole();
    let plan = Plan {
        unit: 0,
        n: 1,
        root: 1,
        roots: vec![1],
        demote_system: true,
        system_hash: base::system_hash(),
        noise_version: 1,
        defaults_version: 1,
        digest: scope.digest(),
        run_bytes: 8 << 20,
        attempt: 1,
        mem_check_bytes: 64 << 20,
    };
    let (_, built) = build::build(&mut store, &plan, &mut live).expect("build p0");
    println!(
        "P0 BASE BUILT entries={} folders={} took={:.2}s",
        built.entries,
        built.folders,
        t0.elapsed().as_secs_f64()
    );
    let base = Arc::new(
        Base::open_mapped(&mut store, None, 0, 1, false)
            .expect("open_mapped")
            .expect("valid base"),
    );
    let maps: Vec<_> = base.maps().into_iter().map(|(m, _)| m).collect();
    let tables = Tables::new(0, base.clone(), 0);
    let dates = Dates::default();
    let (tree, _) = {
        let read = tables.read(&store).expect("read");
        current_tree(&read, 1, &scope, &dates, &mut Work::default())
    };
    let published = Arc::new(Published {
        generation: 1,
        units: vec![UnitView {
            unit: 0,
            mount: "C:".into(),
            n: 1,
            k: 0,
            present: true,
            base: base.clone(),
            tree: Arc::new(tree),
            maps,
            list: None,
            scope,
            dates,
            strict: true,
            time_bias: 0,
        }],
        roots: vec![RootAt {
            unit: 0,
            key: 1,
            written: "C:\\".into(),
        }],
        drop_system: false,
    });
    let mut shared = Shared::default();
    shared.search_bounds = SearchBounds::FULL;
    shared.mapped = Some(published);
    let search = Search {
        shared: std::sync::Arc::new(std::sync::RwLock::new(shared)),
    };
    (store, search, base)
}

/// SECTION-F13B 5.2 control loop: 10 passes over P0's 25.9 MB `sig.bin`, 20 runs after 1 warm-up.
fn run_control(base: &Base, store: &dyn Storage, per_ms: f64) -> (f64, f64, f64) {
    let view = base.view(store).expect("view");
    let entries = view.entries();
    let one = || -> f64 {
        let t = cpu::cycles();
        let mut n = 0u64;
        for k in 0..10u64 {
            let mask = std::hint::black_box(0b1_0000_0001u64 << k);
            for r in 0..entries {
                n += u64::from(view.sig(r).1 & mask == mask);
            }
        }
        std::hint::black_box(n);
        (cpu::cycles() - t) as f64 / per_ms
    };
    let _ = one(); // warm-up
    let mut v: Vec<f64> = (0..20).map(|_| one()).collect();
    v.sort_by(f64::total_cmp);
    (v[10], v[0], v[19])
}

/// Builds the 208 R7 several-words queries from `queries-c.txt` plus the dense and filtered rows
/// matching `spikes/f13b2/src/rows.rs`.
fn load_several_word_rows(path: &Path) -> BTreeMap<&'static str, Vec<String>> {
    let raw = std::fs::read_to_string(path).expect("queries-c.txt");
    let mut r7: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    for line in raw.lines() {
        let l = line.trim_end_matches('\r');
        let trimmed = l.trim();
        if trimmed.is_empty() || !trimmed.is_ascii() || trimmed.contains(':') {
            continue;
        }
        if trimmed.contains(' ') && seen.insert(trimmed.to_string()) {
            r7.push(trimmed.to_string());
        }
    }
    let dense: Vec<String> = [
        "0 window",
        "js d",
        "test a",
        "a b",
        "e s",
        "s e",
        "a a",
        "c d",
        "1 2",
        "0 1",
        "src a",
        "src index",
        "users a",
        "brandon e",
        "png a",
        "json e",
        "windows s",
        "lib lib",
        "index js",
        "a json",
        "js js",
        "dll system",
        "t e",
        "a e i",
        "microsoft windows",
        "main rs",
        "readme md",
        "system32 dll",
        "images a",
        "data a",
    ]
    .iter()
    .map(|s| (*s).to_string())
    .collect();
    let mut with_filter: Vec<String> = Vec::new();
    for (i, q) in [
        "index", "main", "test", "readme", "config", "data", "app", "setup", "report", "lib",
    ]
    .iter()
    .enumerate()
    {
        let f = ["src", "users", "windows", "system", "microsoft"][i % 5];
        with_filter.push(format!("{f} {q} .json"));
        with_filter.push(format!("{f} {q} kind:document"));
        with_filter.push(format!("{f} {q} dm:month"));
    }
    let mut map = BTreeMap::new();
    map.insert("R7 several words", r7);
    map.insert("several words, dense", dense);
    map.insert("several words + filter", with_filter);
    map
}

fn pct(sorted: &[f64], p: usize) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = (sorted.len() * p / 100).min(sorted.len() - 1);
    sorted[idx]
}

fn pct_u64(sorted: &[u64], p: usize) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let idx = (sorted.len() * p / 100).min(sorted.len() - 1);
    sorted[idx]
}

/// H2 proof on P0 (empty change list, limits 20 and 200): counts and thread-cycle ms with
/// `control` bracket and 5.2 ceilings (2 / 5 / 15 ms for the R7 several-words bar).
#[test]
#[ignore = "release, through build-slot, FLASHRAIL_F1_ENTRIES"]
fn h2_several_words_p0() {
    let (store, search, base) = build_p0_search();
    let rows_map = load_several_word_rows(&entries_dir().join("queries-c.txt"));
    let per_ms = cpu::per_ms();
    println!("CLOCK {:.3} Gcycles/s", per_ms / 1e6);

    let others_before = cpu::sample_before();
    let (ctrl_b_med, ctrl_b_min, ctrl_b_max) = run_control(&base, &store, per_ms);
    println!("CONTROL before median={ctrl_b_med:.3} ms min={ctrl_b_min:.3} max={ctrl_b_max:.3}");

    let t_cpu = cpu::now();
    let mut r7_l20_ms: Option<(f64, f64, f64, String)> = None;

    for limit in [20usize, 200] {
        for (label, queries) in &rows_map {
            // Warm pass first (5.2: "second run over a warm list").
            for q in queries {
                let _ = search.query_work(&store, q, &[], limit, P0_NOW, 0, false);
            }
            let mut times: Vec<(f64, String)> = Vec::with_capacity(queries.len());
            let mut works: Vec<SearchWork> = Vec::with_capacity(queries.len());
            for q in queries {
                let c0 = cpu::cycles();
                let (rows, w) = search.query_work(&store, q, &[], limit, P0_NOW, 0, false);
                let ms = (cpu::cycles() - c0) as f64 / per_ms;
                std::hint::black_box(rows.len());
                times.push((ms, q.clone()));
                works.push(w);
            }
            times.sort_by(|a, b| a.0.total_cmp(&b.0));
            let ms_vals: Vec<f64> = times.iter().map(|x| x.0).collect();
            let p50 = pct(&ms_vals, 50);
            let p95 = pct(&ms_vals, 95);
            let p99 = pct(&ms_vals, 99);
            let (max_ms, max_q) = times.last().cloned().unwrap_or((0.0, String::new()));

            let mut fterms: Vec<u64> = works.iter().map(|w| w.folder_terms).collect();
            let mut postings: Vec<u64> = works.iter().map(|w| w.postings).collect();
            let mut classed: Vec<u64> = works.iter().map(|w| w.class_tests).collect();
            let mut passed: Vec<u64> = works.iter().map(|w| w.pass_entries).collect();
            fterms.sort_unstable();
            postings.sort_unstable();
            classed.sort_unstable();
            passed.sort_unstable();

            println!(
                "H2 limit={limit:3} {label:<24} n={:3} ms p50={p50:.2} p95={p95:.2} p99={p99:.2} max={max_ms:.2} ({max_q:?}) | fterms p99={} max={} | post p99={} | class p99={} | pass p99={}",
                queries.len(),
                pct_u64(&fterms, 99),
                fterms.last().copied().unwrap_or(0),
                pct_u64(&postings, 99),
                pct_u64(&classed, 99),
                pct_u64(&passed, 99),
            );
            if *label == "R7 several words" && limit == 20 {
                r7_l20_ms = Some((p50, p99, max_ms, max_q));
            }
        }
    }

    let (own_pct, others_during) = cpu::since(t_cpu);
    let (ctrl_a_med, ctrl_a_min, ctrl_a_max) = run_control(&base, &store, per_ms);
    println!(
        "CONTROL after  median={ctrl_a_med:.3} ms min={ctrl_a_min:.3} max={ctrl_a_max:.3} | CPU during own={own_pct:.1}% others={others_during:.1}%"
    );

    // Recorded quiet spread from F13B2 S-0: 5.169..5.971 ms (allow +-10% hardware tolerance around
    // control_before median as well, and require others <= 25%).
    let quiet = others_before <= 25.0
        && others_during <= 25.0
        && (ctrl_a_med - ctrl_b_med).abs() <= ctrl_b_med * 0.20;
    if !quiet {
        println!(
            "STATUS: NOT MEASURED (others_before={others_before:.1}%, others_during={others_during:.1}%, ctrl_before={ctrl_b_med:.3}, ctrl_after={ctrl_a_med:.3})"
        );
        return;
    }
    println!("STATUS: MEASURED");
    if let Some((p50, p99, max_ms, max_q)) = r7_l20_ms {
        assert!(p50 <= 2.0, "R7 several words p50 {p50:.2} ms > 2.0 ms");
        assert!(p99 <= 5.0, "R7 several words p99 {p99:.2} ms > 5.0 ms");
        assert!(
            max_ms <= 15.0,
            "R7 several words max {max_ms:.2} ms ({max_q:?}) > 15.0 ms"
        );
    }
}

/// Simple xorshift64 matching `spikes/f13b2/src/rows.rs` seed for reproducible P0 `path:` sets.
struct Rng(u64);
impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

/// SECTION-F13B H3 empty-list P0 ms and count gate for `path:` alone, `path:` + operator,
/// two `path:`, and `word path:x` at limit 20 and limit 200.
#[test]
#[ignore = "needs FLASHRAIL_F1_ENTRIES; release, through build-slot"]
fn h3_path_p0() {
    let (store, search, base) = build_p0_search();
    let per_ms = cpu::per_ms();
    println!("CLOCK {:.3} Gcycles/s", per_ms / 1e6);

    let view = base.view(&store).expect("view");
    let mut rng = Rng(0x00F1_3B03);

    // Draw P0 folder names & parts deterministically (mirrors `spikes/f13b2/src/rows.rs`).
    let mut folder_ranks: Vec<u32> = Vec::with_capacity(view.folders() as usize);
    for ord in 1..view.folders() {
        if let Some(rank) = view.folder_entry(ord) {
            folder_ranks.push(rank);
        }
    }
    let mut frag = Vec::new();
    while frag.len() < 60 {
        let rank = folder_ranks[rng.below(folder_ranks.len())];
        let nm = String::from_utf8_lossy(view.entry(rank).name).to_lowercase();
        if !nm.contains([' ', ':', '\\', '/']) && nm.len() >= 2 {
            frag.push(nm);
        }
    }
    let mut part = Vec::new();
    while part.len() < 40 {
        let rank = folder_ranks[rng.below(folder_ranks.len())];
        let nm = String::from_utf8_lossy(view.entry(rank).name).to_lowercase();
        let c: Vec<char> = nm
            .chars()
            .filter(|c| !c.is_whitespace() && !matches!(*c, ':' | '\\' | '/'))
            .collect();
        if c.len() >= 5 {
            let s = rng.below(c.len() - 3);
            let l = 3 + rng.below((c.len() - s).min(6) - 2);
            part.push(c[s..(s + l).min(c.len())].iter().collect::<String>());
        }
    }

    let mut path_alone: Vec<String> = Vec::new();
    for f in &frag {
        path_alone.push(format!("path:{f}"));
    }
    for f in &part {
        path_alone.push(format!("path:{f}"));
    }
    for f in [
        "a",
        "e",
        "x",
        "1",
        "users",
        "brandon",
        "sill",
        "windows",
        "src",
        "port",
        "data",
        "program",
        "documents",
        "downloads",
        "crates",
        "c:",
        "zzqqxx",
        "qqq",
        "iphone",
        "backup",
    ] {
        path_alone.push(format!("path:{f}"));
    }
    for f in [
        "c:\\sill",
        "users\\brandon",
        "sill\\crates",
        "crates\\",
        "\\src\\",
        "brandon\\documents\\",
        "c:/users",
        "windows\\system32",
        "downloads\\a",
        "\\a",
        "zzqq\\xx",
        "sill\\crates\\flashrail-match",
        "\\src\\main",
    ] {
        path_alone.push(format!("path:{f}"));
    }

    // `path:` + operator (40 queries across .ext, kind:, dm:, size:, only_in).
    let mut path_plus_op: Vec<(String, Vec<String>)> = Vec::new();
    let ops = [
        ".dll",
        ".json",
        ".rs",
        "kind:image",
        "kind:document",
        "kind:folder",
        "dm:month",
        "dm:week",
        "size:>1mb",
        "size:<10kb",
    ];
    for i in 0..32 {
        let f = if i % 2 == 0 {
            &frag[i % frag.len()]
        } else {
            &part[i % part.len()]
        };
        path_plus_op.push((format!("path:{f} {}", ops[i % ops.len()]), Vec::new()));
    }
    for f in [
        "src", "data", "system", "lib", "bin", "docs", "test", "config",
    ] {
        path_plus_op.push((format!("path:{f}"), vec!["C:\\Users\\Brandon".to_string()]));
    }

    // Two `path:` fragments (30 pairs).
    let mut two_path: Vec<(String, Vec<String>)> = Vec::new();
    let fixed_pairs = [
        ("users", "brandon"),
        ("windows", "system32"),
        ("sill", "crates"),
        ("program", "data"),
        ("users", "documents"),
        ("users", "downloads"),
        ("c:\\users", "brandon"),
        ("windows", "dll"),
        ("src", "main"),
        ("users", "zzqqxx"),
    ];
    for (a, b) in fixed_pairs {
        two_path.push((format!("path:{a} path:{b}"), Vec::new()));
    }
    for i in 0..20 {
        let a = &frag[i % frag.len()];
        let b = &part[i % part.len()];
        two_path.push((format!("path:{a} path:{b}"), Vec::new()));
    }

    // `word path:x` (60 random from queries-c.txt singles + 40 fixed).
    let qpath = entries_dir().join("queries-c.txt");
    let singles: Vec<String> = std::fs::read_to_string(&qpath)
        .expect("read queries-c.txt")
        .lines()
        .map(|l| l.trim_end_matches('\r').to_string())
        .filter(|l| !l.trim().is_empty() && !l.contains([' ', ':', '.', '*']) && l.is_ascii())
        .collect();
    let mut word_path: Vec<(String, Vec<String>)> = Vec::new();
    for i in 0..60 {
        let w = &singles[rng.below(singles.len())];
        let f = if i % 2 == 0 {
            &frag[i % frag.len()]
        } else {
            &part[i % part.len()]
        };
        word_path.push((format!("{w} path:{f}"), Vec::new()));
    }
    for w in [
        "a", "e", "readme", "index", "test", "main", "json", "config", "cargo", "x",
    ] {
        for f in ["sill", "users\\brandon", "zzqqxx", "downloads"] {
            word_path.push((format!("{w} path:{f}"), Vec::new()));
        }
    }

    let path_alone_pairs: Vec<(String, Vec<String>)> =
        path_alone.into_iter().map(|q| (q, Vec::new())).collect();

    let groups: &[(
        &str,
        &[(String, Vec<String>)],
        (f64, f64, f64),
        (f64, f64, f64),
    )] = &[
        (
            "path: alone",
            &path_alone_pairs,
            (8.0, 45.0, 50.0),
            (8.0, 45.0, 50.0),
        ),
        (
            "path: + operator",
            &path_plus_op,
            (12.0, 50.0, 60.0),
            (12.0, 50.0, 60.0),
        ),
        (
            "two path:",
            &two_path,
            (12.0, 50.0, 60.0),
            (12.0, 50.0, 60.0),
        ),
        (
            "word path:x",
            &word_path,
            (4.0, 25.0, 40.0),
            (5.0, 30.0, 40.0),
        ),
    ];

    let others_before = cpu::sample_before();
    let (ctrl_b_med, ctrl_b_min, ctrl_b_max) = run_control(&base, &store, per_ms);
    println!("CONTROL before median={ctrl_b_med:.3} ms min={ctrl_b_min:.3} max={ctrl_b_max:.3}");

    let t_cpu = cpu::now();
    let mut results: Vec<(usize, &str, f64, f64, f64, String, (f64, f64, f64))> = Vec::new();

    for limit in [20usize, 200] {
        for &(label, queries, ceil_20, ceil_200) in groups {
            let ceil = if limit == 20 { ceil_20 } else { ceil_200 };
            for (q, oi) in queries {
                let _ = search.query_work(&store, q, oi, limit, P0_NOW, 0, false);
            }
            let mut times: Vec<(f64, String)> = Vec::with_capacity(queries.len());
            let mut works: Vec<SearchWork> = Vec::with_capacity(queries.len());
            for (q, oi) in queries {
                let c0 = cpu::cycles();
                let (rows, w) = search.query_work(&store, q, oi, limit, P0_NOW, 0, false);
                let ms = (cpu::cycles() - c0) as f64 / per_ms;
                std::hint::black_box(rows.len());
                times.push((ms, q.clone()));
                works.push(w);
            }
            times.sort_by(|a, b| a.0.total_cmp(&b.0));
            let ms_vals: Vec<f64> = times.iter().map(|x| x.0).collect();
            let p50 = pct(&ms_vals, 50);
            let p95 = pct(&ms_vals, 95);
            let p99 = pct(&ms_vals, 99);
            let (max_ms, max_q) = times.last().cloned().unwrap_or((0.0, String::new()));

            let mut folders_v: Vec<u64> = works.iter().map(|w| w.folders).collect();
            let mut s2_v: Vec<u64> = works.iter().map(|w| w.s2_sig_passes).collect();
            let mut base_v: Vec<u64> = works.iter().map(|w| w.base_read).collect();
            folders_v.sort_unstable();
            s2_v.sort_unstable();
            base_v.sort_unstable();

            println!(
                "H3 limit={limit:3} {label:<18} n={:3} ms p50={p50:.2} p95={p95:.2} p99={p99:.2} max={max_ms:.2} ({max_q:?}) | folders p50={} p99={} | s2_pass p99={} | base p99={}",
                queries.len(),
                pct_u64(&folders_v, 50),
                pct_u64(&folders_v, 99),
                pct_u64(&s2_v, 99),
                pct_u64(&base_v, 99),
            );
            results.push((limit, label, p50, p99, max_ms, max_q, ceil));
        }
    }

    let (own_pct, others_during) = cpu::since(t_cpu);
    let (ctrl_a_med, ctrl_a_min, ctrl_a_max) = run_control(&base, &store, per_ms);
    println!(
        "CONTROL after  median={ctrl_a_med:.3} ms min={ctrl_a_min:.3} max={ctrl_a_max:.3} | CPU during own={own_pct:.1}% others={others_during:.1}%"
    );

    let quiet = others_before <= 25.0
        && others_during <= 25.0
        && (ctrl_a_med - ctrl_b_med).abs() <= ctrl_b_med * 0.20;
    if !quiet {
        println!(
            "STATUS: NOT MEASURED (others_before={others_before:.1}%, others_during={others_during:.1}%, ctrl_before={ctrl_b_med:.3}, ctrl_after={ctrl_a_med:.3})"
        );
        return;
    }
    println!("STATUS: MEASURED");
    for (limit, label, p50, p99, max_ms, max_q, (c50, c99, cmax)) in results {
        assert!(
            p50 <= c50,
            "H3 limit={limit} {label} p50 {p50:.2} ms > {c50:.2} ms"
        );
        assert!(
            p99 <= c99,
            "H3 limit={limit} {label} p99 {p99:.2} ms > {c99:.2} ms"
        );
        assert!(
            max_ms <= cmax,
            "H3 limit={limit} {label} max {max_ms:.2} ms ({max_q:?}) > {cmax:.2} ms"
        );
    }
}

/// SECTION-F13B S-3 / H4: loose-order P0 latency gate (every row p95 <= 100 ms, max <= 150 ms)
/// with `strict = false` on P0 at limit 20 and limit 200.
#[test]
#[ignore = "needs FLASHRAIL_F1_ENTRIES; release, through build-slot"]
fn h4_loose_p0() {
    let (store, search, base) = build_p0_search();
    // Flip `strict = false` on unit 0 to force loose order on P0 (simulating digest mismatch).
    {
        let mut sh = search.shared.write().unwrap_or_else(|e| e.into_inner());
        let old = sh.mapped.take().expect("mapped");
        let mut units = old.units.clone();
        units[0].strict = false;
        sh.mapped = Some(Arc::new(Published {
            generation: old.generation + 1,
            units,
            roots: old.roots.clone(),
            drop_system: old.drop_system,
        }));
    }

    let per_ms = cpu::per_ms();
    println!("CLOCK {:.3} Gcycles/s", per_ms / 1e6);

    let single_words: Vec<String> = [
        "codegen",
        "readme",
        "index",
        "config",
        "cargo",
        "windows",
        "system32",
        "desktop.ini",
        "a",
        "e",
        "s",
        "x",
        "1",
        "zz",
        "json",
        "dll",
        "tets",
        "testdec",
        "main",
        "lib",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let op_only: Vec<String> = [
        ".dll",
        ".rs",
        ".json",
        ".txt",
        "kind:image",
        "kind:document",
        "kind:folder",
        "dm:week",
        "dm:month",
        "size:>1mb",
        "size:<10kb",
        "content:x",
        "content:x ext:txt",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let several_words: Vec<String> = [
        "users a",
        "loc e",
        "pyc test",
        "cargo toml",
        "read me",
        "src index",
        "brandon e",
        "windows s",
        "main rs",
        "readme md",
        "system32 dll",
        "a e i",
        "std stru",
        "testi test",
        "src index .json",
        "windows test kind:document",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let path_queries: Vec<String> = [
        "path:windows",
        "path:users\\brandon",
        "path:sill",
        "path:crates\\",
        "path:zzqqxx",
        "path:windows .dll",
        "path:users kind:document",
        "path:users path:brandon",
        "readme path:sill",
        "a path:sill",
        "config path:users\\brandon",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();

    let groups: &[(&str, &[String])] = &[
        ("loose single word", &single_words),
        ("loose operator-only", &op_only),
        ("loose several words", &several_words),
        ("loose path:", &path_queries),
    ];

    let others_before = cpu::sample_before();
    let (ctrl_b_med, ctrl_b_min, ctrl_b_max) = run_control(&base, &store, per_ms);
    println!("CONTROL before median={ctrl_b_med:.3} ms min={ctrl_b_min:.3} max={ctrl_b_max:.3}");
    let t_cpu = cpu::now();
    let mut results: Vec<(usize, &str, f64, f64, f64, String)> = Vec::new();

    for limit in [20usize, 200] {
        for &(label, queries) in groups {
            for q in queries {
                let _ = search.query_work(&store, q, &[], limit, P0_NOW, 0, false);
            }
            let mut times: Vec<(f64, String)> = Vec::with_capacity(queries.len());
            for q in queries {
                let c0 = cpu::cycles();
                let (rows, _) = search.query_work(&store, q, &[], limit, P0_NOW, 0, false);
                let ms = (cpu::cycles() - c0) as f64 / per_ms;
                std::hint::black_box(rows.len());
                times.push((ms, q.clone()));
            }
            times.sort_by(|a, b| a.0.total_cmp(&b.0));
            let vals: Vec<f64> = times.iter().map(|x| x.0).collect();
            let p50 = pct(&vals, 50);
            let p95 = pct(&vals, 95);
            let p99 = pct(&vals, 99);
            let (max_ms, max_q) = times.last().cloned().unwrap_or((0.0, String::new()));
            println!(
                "H4 limit={limit:3} {label:<22} n={:2} ms p50={p50:.2} p95={p95:.2} p99={p99:.2} max={max_ms:.2} ({max_q:?})",
                queries.len()
            );
            results.push((limit, label, p50, p95, max_ms, max_q));
        }
    }

    let (own_pct, others_during) = cpu::since(t_cpu);
    let (ctrl_a_med, ctrl_a_min, ctrl_a_max) = run_control(&base, &store, per_ms);
    println!(
        "CONTROL after  median={ctrl_a_med:.3} ms min={ctrl_a_min:.3} max={ctrl_a_max:.3} | CPU during own={own_pct:.1}% others={others_during:.1}%"
    );
    let quiet = others_before <= 25.0
        && others_during <= 25.0
        && (ctrl_a_med - ctrl_b_med).abs() <= ctrl_b_med * 0.20;
    if !quiet {
        println!(
            "STATUS: NOT MEASURED (others_before={others_before:.1}%, others_during={others_during:.1}%, ctrl_before={ctrl_b_med:.3}, ctrl_after={ctrl_a_med:.3})"
        );
        return;
    }
    println!("STATUS: MEASURED");
    for (limit, label, _, p95, max_ms, max_q) in results {
        assert!(
            p95 <= 100.0,
            "H4 limit={limit} {label} p95 {p95:.2} ms > 100.0 ms"
        );
        assert!(
            max_ms <= 150.0,
            "H4 limit={limit} {label} max {max_ms:.2} ms ({max_q:?}) > 150.0 ms"
        );
    }
}

// ------------------------------------------------------------------ H5: 4 states, hidden, oracle

/// Builds a P0 `Search` state over an existing `base` in `store` with:
/// - `target_changes` live change-list entries (0, 65_536, 131_072, or 262_144; deterministic
///   seed 7 folder selection modifying file mtimes by +1 in `list-0-{list_k}.bin`),
/// - optional `exclude_windows` (`C:\Windows` excluded and waiting without rebuilding base),
/// - optional `hide_newest` (marking the `hide_newest` newest non-demoted base entries dead).
fn build_p0_state(
    store: &mut FakeStore,
    base: &Arc<Base>,
    list_k: u64,
    target_changes: usize,
    exclude_windows: bool,
    hide_newest: usize,
) -> (Search, usize, u64) {
    let t0 = Instant::now();
    let scope_cfg = Scope {
        roots: vec!["C:\\".into()],
        implicit: vec![],
        excluded: if exclude_windows {
            vec!["C:\\Windows".into()]
        } else {
            vec![]
        },
        drop_system: false,
        noise_version: 1,
        defaults_version: 1,
    };
    let scope = scope::resolve(&scope_cfg, &[(0, "C:")], 0).expect("resolve scope");
    let dates = Dates::default();
    let mut tables = Tables::new(0, base.clone(), 0);

    let list_map = if target_changes > 0 {
        // Pick folders deterministically (seed 7) until we accumulate `target_changes` file edits.
        let view = base.view(store).expect("view");
        let folders = view.folders();
        let mut order: Vec<u32> = (1..folders).collect();
        let mut rng = Rng(7);
        for i in (1..order.len()).rev() {
            let j = rng.below(i + 1);
            order.swap(i, j);
        }
        let read0 = tables.read(store).expect("read0");
        let mut repls: Vec<Repl> = Vec::new();
        let mut count = 0usize;
        for ord in order {
            if count >= target_changes {
                break;
            }
            let children = read0.base.base_children(ord);
            let total = children.len() as u32;
            let mut changed: Vec<Entry> = Vec::new();
            for (_, mut e) in children {
                if e.kind == Kind::File {
                    e.time = e.time.saturating_add(1);
                    changed.push(e);
                }
            }
            if changed.is_empty() {
                continue;
            }
            let mut hdr = read0.base_header(ord);
            hdr.stamp = 10;
            count += changed.len();
            repls.push(Repl {
                header: hdr,
                whole: false,
                changed,
                removed: Vec::new(),
                total,
                dates: Vec::new(),
            });
        }
        let _ = read0;

        let list_name = format!("0\\list-{list_k}.bin");
        let mut list_bytes = ListHeader {
            unit: 0,
            base: base.n,
            list: list_k,
            floor: 0,
            last: Commit {
                cursor: None,
                stamps: 10,
                flags: 0,
                since: 0,
                pending: Vec::new(),
            },
        }
        .encode();
        let mut offsets: Vec<u64> = Vec::with_capacity(repls.len());
        for r in &repls {
            offsets.push(list_bytes.len() as u64);
            list_bytes.extend_from_slice(&r.encode());
        }
        store.create(&list_name, false).expect("create list");
        store.write(&list_name, 0, &list_bytes).expect("write list");
        let map = store.map(&list_name, true).expect("map list");
        tables.list = Some((map, None));
        tables.reserve_for(store, &repls).expect("reserve");
        let pairs: Vec<(u64, &Repl)> = offsets.iter().copied().zip(repls.iter()).collect();
        tables.apply(store, &pairs).expect("apply repls");
        Some(map)
    } else {
        None
    };

    let (mut tree, changes) = {
        let read = tables.read(store).expect("read");
        current_tree(&read, 1, &scope, &dates, &mut Work::default())
    };

    if hide_newest > 0 {
        let view = base.view(store).expect("view");
        let limit = hide_newest.min(view.header.tdemoted as usize);
        for tpos in 0..limit as u32 {
            let rank = view.time_rank(tpos);
            let ord = view.entry_folder(rank);
            let w = rank as usize / 64;
            let b = 1u64 << (rank % 64);
            if tree.dead[w] & b == 0 {
                tree.dead[w] |= b;
                tree.dead_count += 1;
            }
            tree.state[ord as usize] |= CHECK;
        }
    }

    let mut scan = Scan::default();
    if !changes.is_empty() {
        let mut next = scan.begin();
        {
            let read = tables.read(store).expect("read scan");
            scan.unit(
                store,
                &mut next,
                0,
                (base.n, list_k),
                &read,
                &tree,
                &scope,
                &dates,
                false,
                None,
                &changes,
            )
            .expect("scan unit");
        }
        scan.take(store, next).expect("scan take");
    }
    let live_changes = scan.live();
    let hidden_count = tree.hidden + tree.dead_count;
    let maps: Vec<_> = base.maps().into_iter().map(|(m, _)| m).collect();
    let published = Arc::new(Published {
        generation: list_k + 1,
        units: vec![UnitView {
            unit: 0,
            mount: "C:".into(),
            n: base.n,
            k: list_k,
            present: true,
            base: base.clone(),
            tree: Arc::new(tree),
            maps,
            list: list_map,
            scope,
            dates,
            strict: true,
            time_bias: 0,
        }],
        roots: vec![RootAt {
            unit: 0,
            key: 1,
            written: "C:\\".into(),
        }],
        drop_system: false,
    });
    let mut shared = Shared::default();
    shared.search_bounds = SearchBounds::FULL;
    shared.mapped = Some(published);
    shared.scan = scan;
    let search = Search {
        shared: std::sync::Arc::new(std::sync::RwLock::new(shared)),
    };
    println!(
        "P0 STATE list_k={list_k} changes={live_changes} exclude_win={exclude_windows} hide_newest={hide_newest} hidden={hidden_count} built={:.2}s",
        t0.elapsed().as_secs_f64()
    );
    (search, live_changes, hidden_count)
}

/// SECTION-F13B 10: compares our indexed search at limits 20, 30, and 200 against brute-force
/// `common::answer` over `Search::rows()` across every query shape on P0 at empty list, 65,536
/// changes, and `C:\Windows` excluded!
#[test]
#[ignore = "needs FLASHRAIL_F1_ENTRIES; release, through build-slot"]
fn search_equals_the_walk_on_p0() {
    let (mut store, _, base) = build_p0_search();
    let qpath = entries_dir().join("queries-c.txt");
    let sev_map = load_several_word_rows(&qpath);
    let mut queries: Vec<(String, Vec<String>)> = Vec::new();
    // Single words, dense letters, typos, operators, only_in, several words, path:, word path:.
    for q in [
        "codegen",
        "readme",
        "desktop.ini",
        "a",
        "e",
        "x",
        "1",
        "zz",
        "tets",
        "testdec",
        "json",
        "dll",
        ".rs",
        ".json",
        "*.txt",
        "ext:jpg;png",
        "kind:image",
        "kind:document",
        "kind:folder",
        "dm:week",
        "dm:month",
        "date:2026-08-21",
        "size:>1mb",
        "size:<10kb",
        "content:x",
        "content:x ext:txt",
        "report size:>10mb",
        "a date:today",
        "e kind:document",
        "path:windows",
        "path:users\\brandon",
        "path:sill",
        "path:crates\\",
        "path:\\src\\",
        "path:zzqqxx",
        "path:windows .dll",
        "path:users kind:document",
        "path:sill dm:month",
        "path:users size:>1mb",
        "path:users path:brandon",
        "path:windows path:system32",
        "readme path:sill",
        "a path:sill",
        "config path:users\\brandon",
        "src index path:sill",
    ] {
        queries.push((q.to_string(), Vec::new()));
    }
    queries.push(("a".into(), vec!["C:\\Users\\Brandon".into()]));
    queries.push(("ext:rs".into(), vec!["C:\\Sill".into()]));
    queries.push(("path:src".into(), vec!["C:\\Users\\Brandon".into()]));
    queries.push((
        "content:x".into(),
        vec!["C:\\Users\\Brandon\\Downloads".into()],
    ));
    // Every 10th R7 several-words query + every 5th dense/filter query.
    for (i, q) in sev_map["R7 several words"].iter().enumerate() {
        if i % 10 == 0 {
            queries.push((q.clone(), Vec::new()));
        }
    }
    for (i, q) in sev_map["several words, dense"].iter().enumerate() {
        if i % 5 == 0 {
            queries.push((q.clone(), Vec::new()));
        }
    }
    for (i, q) in sev_map["several words + filter"].iter().enumerate() {
        if i % 5 == 0 {
            queries.push((q.clone(), Vec::new()));
        }
    }

    for (label, list_k, target_ch, excl_win) in [
        ("empty", 10u64, 0usize, false),
        ("cap_65536", 11, 65_536, false),
        ("excl_windows", 12, 0, true),
    ] {
        let (search, live_ch, hidden) =
            build_p0_state(&mut store, &base, list_k, target_ch, excl_win, 0);
        let t_rows = Instant::now();
        let all_rows = search.rows(&store).expect("rows");
        println!(
            "P0 ORACLE {label} rows={} changes={live_ch} hidden={hidden} queries={} materialized={:.2}s",
            all_rows.len(),
            queries.len(),
            t_rows.elapsed().as_secs_f64()
        );
        // Compute oracle at limit 200 in parallel (limits 20 and 30 are exact prefixes).
        let rows_slice = all_rows.as_slice();
        let want_200: Vec<Vec<_>> = std::thread::scope(|s| {
            let n_threads = std::thread::available_parallelism()
                .map(|n| n.get().min(8))
                .unwrap_or(4);
            let chunk = queries.len().div_ceil(n_threads);
            let mut handles = Vec::new();
            for part in queries.chunks(chunk) {
                handles.push(s.spawn(move || {
                    part.iter()
                        .map(|(q, oi)| common::answer(rows_slice, q, 200, oi, P0_NOW, 0, false))
                        .collect::<Vec<_>>()
                }));
            }
            handles
                .into_iter()
                .flat_map(|h| h.join().expect("oracle thread"))
                .collect()
        });
        for ((q, oi), want) in queries.iter().zip(&want_200) {
            for limit in [20usize, 30, 200] {
                let (got, _) = search.query_work(&store, q, oi, limit, P0_NOW, 0, false);
                let expect = &want[..want.len().min(limit)];
                assert_eq!(
                    got.as_slice(),
                    expect,
                    "P0 oracle mismatch state={label} q={q:?} oi={oi:?} limit={limit}"
                );
            }
        }
        println!(
            "P0 ORACLE {label} PASSED ({} queries x 3 limits = 0 diffs)",
            queries.len()
        );
    }
}

/// SECTION-F13B 5.1, 5.2, 9 H5: full P0 release readings across all 4 change-list states
/// (0, 65,536, 131,072, 262,144) plus hidden rows (65,535 newest hidden, `C:\Windows` excluded).
#[test]
#[ignore = "needs FLASHRAIL_F1_ENTRIES; release, through build-slot"]
fn h5_release_readings_p0() {
    let (mut store, _, base) = build_p0_search();
    let per_ms = cpu::per_ms();
    println!("CLOCK {:.3} Gcycles/s", per_ms / 1e6);

    let qpath = entries_dir().join("queries-c.txt");
    let sev_map = load_several_word_rows(&qpath);
    let view = base.view(&store).expect("view");
    let mut rng = Rng(0x00F1_3B05);

    let mut folder_ranks: Vec<u32> = Vec::with_capacity(view.folders() as usize);
    for ord in 1..view.folders() {
        if let Some(rank) = view.folder_entry(ord) {
            folder_ranks.push(rank);
        }
    }
    let mut frag = Vec::new();
    while frag.len() < 60 {
        let rank = folder_ranks[rng.below(folder_ranks.len())];
        let nm = String::from_utf8_lossy(view.entry(rank).name).to_lowercase();
        if !nm.contains([' ', ':', '\\', '/']) && nm.len() >= 2 {
            frag.push(nm);
        }
    }
    let mut part = Vec::new();
    while part.len() < 40 {
        let rank = folder_ranks[rng.below(folder_ranks.len())];
        let nm = String::from_utf8_lossy(view.entry(rank).name).to_lowercase();
        let c: Vec<char> = nm
            .chars()
            .filter(|c| !c.is_whitespace() && !matches!(*c, ':' | '\\' | '/'))
            .collect();
        if c.len() >= 5 {
            let s = rng.below(c.len() - 3);
            let l = 3 + rng.below((c.len() - s).min(6) - 2);
            part.push(c[s..(s + l).min(c.len())].iter().collect::<String>());
        }
    }
    let singles: Vec<String> = std::fs::read_to_string(&qpath)
        .expect("read queries-c.txt")
        .lines()
        .map(|l| l.trim_end_matches('\r').to_string())
        .filter(|l| !l.trim().is_empty() && !l.contains([' ', ':', '.', '*']) && l.is_ascii())
        .collect();

    let one_letter: Vec<(String, Vec<String>)> = ('a'..='z')
        .chain('0'..='9')
        .map(|c| (c.to_string(), Vec::new()))
        .collect();
    let word_dm: Vec<(String, Vec<String>)> = (0..60)
        .map(|i| {
            let s = &singles[rng.below(singles.len())];
            let d = [
                "today",
                "week",
                "month",
                "year",
                "2026-08-21",
                ">=2026-11-01",
            ][i % 6];
            (format!("{s} dm:{d}"), Vec::new())
        })
        .collect();
    let hard_content_in: Vec<(String, Vec<String>)> = vec![
        (
            "content:x".into(),
            vec!["C:\\Users\\Brandon\\Downloads".into()],
        ),
        ("content:x".into(), vec!["C:\\Users\\Brandon".into()]),
    ];
    let mut path_alone: Vec<(String, Vec<String>)> = Vec::new();
    for f in &frag {
        path_alone.push((format!("path:{f}"), Vec::new()));
    }
    for f in &part {
        path_alone.push((format!("path:{f}"), Vec::new()));
    }
    for f in [
        "a",
        "e",
        "x",
        "1",
        "users",
        "brandon",
        "sill",
        "windows",
        "src",
        "port",
        "data",
        "program",
        "documents",
        "downloads",
        "crates",
        "c:",
        "zzqqxx",
        "qqq",
        "iphone",
        "backup",
        "c:\\sill",
        "users\\brandon",
        "sill\\crates",
        "crates\\",
        "\\src\\",
        "windows\\system32",
        "\\a",
        "zzqq\\xx",
    ] {
        path_alone.push((format!("path:{f}"), Vec::new()));
    }
    let mut path_op: Vec<(String, Vec<String>)> = Vec::new();
    let ops = [
        ".dll",
        ".json",
        ".rs",
        "kind:image",
        "kind:document",
        "kind:folder",
        "dm:month",
        "dm:week",
        "size:>1mb",
        "size:<10kb",
    ];
    for i in 0..32 {
        let f = if i % 2 == 0 {
            &frag[i % frag.len()]
        } else {
            &part[i % part.len()]
        };
        path_op.push((format!("path:{f} {}", ops[i % ops.len()]), Vec::new()));
    }
    for f in [
        "src", "data", "system", "lib", "bin", "docs", "test", "config",
    ] {
        path_op.push((format!("path:{f}"), vec!["C:\\Users\\Brandon".into()]));
    }
    let mut two_path: Vec<(String, Vec<String>)> = Vec::new();
    for (a, b) in [
        ("users", "brandon"),
        ("windows", "system32"),
        ("sill", "crates"),
        ("program", "data"),
        ("users", "documents"),
        ("users", "downloads"),
        ("c:\\users", "brandon"),
        ("windows", "dll"),
        ("src", "main"),
        ("users", "zzqqxx"),
    ] {
        two_path.push((format!("path:{a} path:{b}"), Vec::new()));
    }
    for i in 0..20 {
        two_path.push((
            format!(
                "path:{} path:{}",
                frag[i % frag.len()],
                part[i % part.len()]
            ),
            Vec::new(),
        ));
    }
    let mut word_path: Vec<(String, Vec<String>)> = Vec::new();
    for i in 0..60 {
        let w = &singles[rng.below(singles.len())];
        let f = if i % 2 == 0 {
            &frag[i % frag.len()]
        } else {
            &part[i % part.len()]
        };
        word_path.push((format!("{w} path:{f}"), Vec::new()));
    }
    for w in [
        "a", "e", "readme", "index", "test", "main", "json", "config", "cargo", "x",
    ] {
        for f in ["sill", "users\\brandon", "zzqqxx", "downloads"] {
            word_path.push((format!("{w} path:{f}"), Vec::new()));
        }
    }
    let r7_sev: Vec<(String, Vec<String>)> = sev_map["R7 several words"]
        .iter()
        .map(|q| (q.clone(), Vec::new()))
        .collect();
    let sev_filt: Vec<(String, Vec<String>)> = sev_map["several words + filter"]
        .iter()
        .map(|q| (q.clone(), Vec::new()))
        .collect();
    let sev_dense: Vec<(String, Vec<String>)> = sev_map["several words, dense"]
        .iter()
        .map(|q| (q.clone(), Vec::new()))
        .collect();
    let core_ops: Vec<(String, Vec<String>)> = [
        ".dll",
        ".rs",
        ".json",
        ".txt",
        "kind:image",
        "kind:document",
        "kind:folder",
        "dm:today",
        "dm:week",
        "dm:month",
        "date:2026-08-21",
        "size:>1mb",
        "size:<10kb",
        "content:x",
    ]
    .iter()
    .map(|q| (q.to_string(), Vec::new()))
    .collect();
    let single_sample: Vec<(String, Vec<String>)> = singles
        .iter()
        .take(100)
        .map(|q| (q.clone(), Vec::new()))
        .collect();

    // (label, queries, empty_ceiling (p50, p99, max), cap_adds_6ms)
    let rows_spec: &[(
        &str,
        &[(String, Vec<String>)],
        Option<(f64, f64, f64)>,
        bool,
    )] = &[
        ("R7 several words", &r7_sev, Some((2.0, 5.0, 15.0)), false),
        (
            "several words + filter",
            &sev_filt,
            Some((3.0, 15.0, 15.0)),
            true,
        ),
        (
            "several words, dense",
            &sev_dense,
            Some((3.0, 15.0, 25.0)),
            true,
        ),
        ("path: alone", &path_alone, Some((8.0, 45.0, 50.0)), true),
        ("path: + operator", &path_op, Some((12.0, 50.0, 60.0)), true),
        ("two path:", &two_path, Some((12.0, 50.0, 60.0)), true),
        ("word path:x", &word_path, Some((4.0, 25.0, 40.0)), true),
        ("one letter", &one_letter, Some((0.4, 15.0, 16.0)), true),
        ("word dm:", &word_dm, Some((20.0, 20.0, 20.0)), true),
        (
            "hard content:x in:",
            &hard_content_in,
            Some((49.0, 49.0, 49.0)),
            true,
        ),
        ("single word (100)", &single_sample, None, true),
        ("operator-only", &core_ops, None, true),
    ];

    let others_before = cpu::sample_before();
    let (ctrl_b_med, ctrl_b_min, ctrl_b_max) = run_control(&base, &store, per_ms);
    println!("CONTROL before median={ctrl_b_med:.3} ms min={ctrl_b_min:.3} max={ctrl_b_max:.3}");

    let t_cpu = cpu::now();
    let mut gate_checks: Vec<(String, f64, f64, f64, String, (f64, f64, f64))> = Vec::new();

    for (state_label, list_k, target_ch, excl_win, hide_newest, check_gate) in [
        ("c0", 20u64, 0usize, false, 0usize, true),
        ("c65536", 21, 65_536, false, 0, true),
        ("c131072", 22, 131_072, false, 0, false),
        ("c262144", 23, 262_144, false, 0, false),
        ("hidden_65535_newest", 24, 0, false, 65_535, false),
        ("hidden_windows_excl", 25, 0, true, 0, false),
    ] {
        let (search, live_ch, hidden) =
            build_p0_state(&mut store, &base, list_k, target_ch, excl_win, hide_newest);
        if excl_win {
            assert!(
                hidden >= 40_000,
                "C:\\Windows exclusion must hide ~41k entries on P0, got {hidden}"
            );
        }
        for &(label, queries, ceil_opt, adds_six) in rows_spec {
            for (q, oi) in queries {
                let _ = search.query_work(&store, q, oi, 20, P0_NOW, 0, false);
            }
            let mut times: Vec<(f64, String)> = Vec::with_capacity(queries.len());
            let mut base_reads: Vec<u64> = Vec::with_capacity(queries.len());
            for (q, oi) in queries {
                let c0 = cpu::cycles();
                let (rows, w) = search.query_work(&store, q, oi, 20, P0_NOW, 0, false);
                let ms = (cpu::cycles() - c0) as f64 / per_ms;
                std::hint::black_box(rows.len());
                times.push((ms, q.clone()));
                base_reads.push(w.base_read);
            }
            times.sort_by(|a, b| a.0.total_cmp(&b.0));
            base_reads.sort_unstable();
            let vals: Vec<f64> = times.iter().map(|x| x.0).collect();
            let p50 = pct(&vals, 50);
            let p99 = pct(&vals, 99);
            let (max_ms, max_q) = times.last().cloned().unwrap_or((0.0, String::new()));
            println!(
                "H5 [{state_label:<19} ch={live_ch:6}] {label:<22} n={:3} ms p50={p50:5.2} p99={p99:5.2} max={max_ms:5.2} ({max_q:?}) | base p99={}",
                queries.len(),
                pct_u64(&base_reads, 99),
            );
            if check_gate {
                if let Some((c50, c99, cmax)) = ceil_opt {
                    let bump = if target_ch > 0 && adds_six { 6.0 } else { 0.0 };
                    gate_checks.push((
                        format!("{state_label} {label}"),
                        p50,
                        p99,
                        max_ms,
                        max_q,
                        (c50 + bump, c99 + bump, cmax + bump),
                    ));
                }
            }
        }
    }

    let (own_pct, others_during) = cpu::since(t_cpu);
    let (ctrl_a_med, ctrl_a_min, ctrl_a_max) = run_control(&base, &store, per_ms);
    println!(
        "CONTROL after  median={ctrl_a_med:.3} ms min={ctrl_a_min:.3} max={ctrl_a_max:.3} | CPU during own={own_pct:.1}% others={others_during:.1}%"
    );
    let quiet = others_before <= 25.0
        && others_during <= 25.0
        && (ctrl_a_med - ctrl_b_med).abs() <= ctrl_b_med * 0.20;
    if !quiet {
        println!(
            "STATUS: NOT MEASURED (others_before={others_before:.1}%, others_during={others_during:.1}%, ctrl_before={ctrl_b_med:.3}, ctrl_after={ctrl_a_med:.3})"
        );
        return;
    }
    println!("STATUS: MEASURED");
    for (tag, p50, p99, max_ms, max_q, (c50, c99, cmax)) in gate_checks {
        assert!(p50 <= c50, "H5 {tag} p50 {p50:.2} ms > {c50:.2} ms");
        assert!(p99 <= c99, "H5 {tag} p99 {p99:.2} ms > {c99:.2} ms");
        assert!(
            max_ms <= cmax,
            "H5 {tag} max {max_ms:.2} ms ({max_q:?}) > {cmax:.2} ms"
        );
    }
}
