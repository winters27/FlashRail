//! S19 query memory gate (`t_alloc`): peak live heap allocation during a limit-200 query must stay
//! at or below 256 KB (SECTION-F13B 6.1, 10).

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use flashrail_index::engine::index::{Bounds, Index, Scope, UnitBatch, UnitMeta, Listed};
use flashrail_index::engine::records::{Entry, Header as RecHeader, Kind, Outcome};
use flashrail_index::platform::fake::Fake;

struct CountingAlloc;

static TRACKING: AtomicBool = AtomicBool::new(false);
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() && TRACKING.load(Ordering::Relaxed) {
            let now = LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            PEAK.fetch_max(now, Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if TRACKING.load(Ordering::Relaxed) {
            let prev = LIVE.load(Ordering::Relaxed);
            LIVE.store(prev.saturating_sub(layout.size()), Ordering::Relaxed);
        }
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let out = unsafe { System.realloc(ptr, layout, new_size) };
        if !out.is_null() && TRACKING.load(Ordering::Relaxed) {
            let old = layout.size();
            if new_size >= old {
                let now = LIVE.fetch_add(new_size - old, Ordering::Relaxed) + (new_size - old);
                PEAK.fetch_max(now, Ordering::Relaxed);
            } else {
                let prev = LIVE.load(Ordering::Relaxed);
                LIVE.store(prev.saturating_sub(old - new_size), Ordering::Relaxed);
            }
        }
        out
    }
}

#[global_allocator]
static ALLOC: CountingAlloc = CountingAlloc;

const LIMIT_BYTES: usize = 256 * 1024;

fn measure_peak<R>(f: impl FnOnce() -> R) -> (R, usize) {
    LIVE.store(0, Ordering::SeqCst);
    PEAK.store(0, Ordering::SeqCst);
    TRACKING.store(true, Ordering::SeqCst);
    let out = f();
    TRACKING.store(false, Ordering::SeqCst);
    let peak = PEAK.load(Ordering::SeqCst);
    (out, peak)
}

fn file(name: &str, kib: u32, time: u32) -> Entry {
    Entry {
        name: name.as_bytes().to_vec(),
        kind: Kind::File,
        hidden: false,
        kib,
        time,
        key: 0,
    }
}

fn dir(name: &str, key: u64, time: u32) -> Entry {
    Entry {
        name: name.as_bytes().to_vec(),
        kind: Kind::Folder,
        hidden: false,
        kib: 0,
        time,
        key,
    }
}

fn listed(key: u64, parent: u64, name: &str, path: &str, entries: Vec<Entry>) -> Listed {
    Listed {
        header: RecHeader {
            key,
            parent,
            name: name.as_bytes().to_vec(),
            path: path.as_bytes().to_vec(),
            time: 100,
            hidden: false,
            outcome: Outcome::Listed,
            case_sensitive: false,
            stamp: 0,
        },
        entries,
    }
}

/// S19 gate for H1 query shapes at limit 200 on a 20,000-entry base with change entries.
#[test]
fn t_alloc() {
    let mut fake = Fake::new(190);
    let scope = Scope {
        roots: vec!["C:\\".into()],
        implicit: vec![],
        excluded: vec![],
        drop_system: false,
        noise_version: 1,
        defaults_version: 1,
    };
    let meta = UnitMeta {
        id: 0,
        mount: "C:".into(),
        root: 1,
        present: true,
        time_bias: 0,
    };
    let mut index = Index::open(&mut fake, 1, scope, Bounds::FULL, vec![meta]).expect("open");

    let mut root_entries = Vec::new();
    let mut listings = Vec::new();
    let exts = ["rs", "txt", "png", "log", "md", "json", "toml", "jpg"];
    // 200 folders x 100 files = 20,000 base entries.
    for d in 0..200u32 {
        let key = 10 + u64::from(d);
        let dname = format!("folder_{d:03}");
        root_entries.push(dir(&dname, key, 100 + d));
        let mut files = Vec::with_capacity(100);
        for f in 0..100u32 {
            let ext = exts[(d as usize + f as usize) % exts.len()];
            let name = format!("report_{d:03}_{f:02}_entry.{ext}");
            files.push(file(&name, (d * 3 + f) % 500 + 1, 10_000 + d * 100 + f));
        }
        listings.push(listed(key, 1, &dname, &dname, files));
    }
    listings.insert(0, listed(1, 0, "", "", root_entries));
    index
        .batch(
            &mut fake,
            vec![UnitBatch {
                unit: 0,
                listings,
                cursor: None,
            }],
        )
        .expect("base batch");
    index.start(true);
    while !index.settled() {
        index.step(&mut fake).expect("step");
    }

    // Add 300 change entries across 3 folders to exercise the 64-folder cache too.
    let mut ch = Vec::new();
    for d in 0..3u32 {
        let key = 10 + u64::from(d);
        let dname = format!("folder_{d:03}");
        let mut files = Vec::with_capacity(200);
        for f in 0..200u32 {
            let ext = exts[(d as usize + f as usize) % exts.len()];
            let name = format!("report_{d:03}_{f:03}_changed.{ext}");
            files.push(file(&name, (f % 50) + 1, 40_000 + f));
        }
        ch.push(listed(key, 1, &dname, &dname, files));
    }
    index
        .batch(
            &mut fake,
            vec![UnitBatch {
                unit: 0,
                listings: ch,
                cursor: None,
            }],
        )
        .expect("change batch");

    let search = index.search();
    let only = vec!["C:\\folder_001".to_string()];
    let cases: &[(&str, &[String])] = &[
        ("report", &[]),
        ("r", &[]),
        ("rs", &[]),
        ("ext:png", &[]),
        ("kind:image", &[]),
        ("size:>100kb", &[]),
        ("dm:today", &[]),
        ("report", &only),
        ("ext:txt", &only),
        // H2 several-words shapes at limit 200:
        ("folder report", &[]),
        ("folder entry rs", &[]),
        ("r e", &[]),
        ("report entry", &only),
        ("folder report entry rs txt png log md json", &[]),
        // H3 `path:` shapes at limit 200:
        ("path:folder_001", &[]),
        ("path:folder_001\\report", &[]),
        ("path:folder .rs", &[]),
        ("path:folder path:001", &[]),
        ("path:folder_001", &only),
        ("report path:folder_001", &[]),
        ("folder report path:001", &[]),
    ];

    for &(q, oi) in cases {
        let ((rows, _), peak) = measure_peak(|| {
            search.query_work(&fake.store, q, oi, 200, 45_000, 0, false)
        });
        println!("T_ALLOC {q:?} only_in={} rows={} peak={} bytes", oi.len(), rows.len(), peak);
        assert!(
            peak <= LIMIT_BYTES,
            "S19 violated for {q:?} (only_in={oi:?}): peak {peak} bytes > {LIMIT_BYTES} bytes"
        );
    }
}
