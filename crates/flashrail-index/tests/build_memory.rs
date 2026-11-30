//! Card F1.2's `build_memory` (S5a): a base built from 250,000, 4 M and 20 M synthetic entries
//! stays at a private peak of 64 MB Calm (8 MB runs) and 24 MB under Pressure (1 MB runs) above
//! where it began. The store is files on disk in the lane's scratch folder, so what the build
//! writes is not private memory; this binary counts every heap byte the process holds.

use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use flashrail_index::engine::build::{self, FolderContent, Live, Plan};
use flashrail_index::engine::records::{Entry, Kind, Outcome};
use flashrail_index::platform::{MapId, Storage, StoreError};

struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the system allocator's own contract, passed through.
        let at = unsafe { System.alloc(layout) };
        if !at.is_null() {
            let now = LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            PEAK.fetch_max(now, Ordering::Relaxed);
        }
        at
    }
    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        // SAFETY: as above.
        unsafe { System.dealloc(at, layout) };
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

/// Storage over real files in one folder: what the build writes leaves the heap.
struct DiskStore {
    root: PathBuf,
    open: HashMap<String, File>,
    maps: HashMap<MapId, String>,
    next: MapId,
    scratch: Vec<String>,
    mapped_calls: AtomicUsize,
}

impl DiskStore {
    fn new(root: PathBuf) -> Self {
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("the scratch folder");
        DiskStore {
            root,
            open: HashMap::new(),
            maps: HashMap::new(),
            next: 0,
            scratch: Vec::new(),
            mapped_calls: AtomicUsize::new(0),
        }
    }

    fn path(&self, file: &str) -> PathBuf {
        self.root.join(file.replace('\\', "/"))
    }

    fn handle(&mut self, file: &str) -> Result<&mut File, StoreError> {
        if !self.open.contains_key(file) {
            let handle = OpenOptions::new()
                .read(true)
                .write(true)
                .open(self.path(file))
                .map_err(|_| StoreError::Missing)?;
            self.open.insert(file.to_string(), handle);
        }
        Ok(self.open.get_mut(file).expect("opened"))
    }
}

impl Drop for DiskStore {
    fn drop(&mut self) {
        self.open.clear();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Storage for DiskStore {
    fn create(&mut self, file: &str, delete_on_close: bool) -> Result<(), StoreError> {
        let path = self.path(file);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|_| StoreError::Missing)?;
        }
        let handle = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)
            .map_err(|_| StoreError::Full)?;
        self.open.insert(file.to_string(), handle);
        if delete_on_close {
            self.scratch.push(file.to_string());
        }
        Ok(())
    }
    fn write(&mut self, file: &str, offset: u64, bytes: &[u8]) -> Result<(), StoreError> {
        let handle = self.handle(file)?;
        handle.seek(SeekFrom::Start(offset)).map_err(|_| StoreError::Full)?;
        handle.write_all(bytes).map_err(|_| StoreError::Full)
    }
    fn set_len(&mut self, file: &str, len: u64) -> Result<(), StoreError> {
        self.handle(file)?.set_len(len).map_err(|_| StoreError::Full)
    }
    fn flush(&mut self, _file: &str) -> Result<(), StoreError> {
        Ok(())
    }
    fn close(&mut self, file: &str) -> Result<(), StoreError> {
        self.open.remove(file);
        if let Some(at) = self.scratch.iter().position(|one| one == file) {
            self.scratch.remove(at);
            let _ = std::fs::remove_file(self.path(file));
        }
        Ok(())
    }
    fn map(&mut self, file: &str, _delete_sharing: bool) -> Result<MapId, StoreError> {
        self.next += 1;
        self.maps.insert(self.next, file.to_string());
        Ok(self.next)
    }
    fn view(&self, map: MapId) -> Result<Vec<u8>, StoreError> {
        let file = self.maps.get(&map).ok_or(StoreError::Missing)?;
        std::fs::read(self.path(file)).map_err(|_| StoreError::Missing)
    }
    fn mapped(&self, _map: MapId) -> Result<&[u8], StoreError> {
        self.mapped_calls.fetch_add(1, Ordering::Relaxed);
        Err(StoreError::Missing)
    }
    fn view_at(&self, map: MapId, offset: u64, len: usize) -> Result<Vec<u8>, StoreError> {
        let file = self.maps.get(&map).ok_or(StoreError::Missing)?;
        let mut handle = File::open(self.path(file)).map_err(|_| StoreError::Missing)?;
        handle.seek(SeekFrom::Start(offset)).map_err(|_| StoreError::Missing)?;
        let mut out = Vec::with_capacity(len);
        handle
            .take(len as u64)
            .read_to_end(&mut out)
            .map_err(|_| StoreError::Missing)?;
        Ok(out)
    }
    fn unmap(&mut self, map: MapId) {
        self.maps.remove(&map);
    }
    fn allocated(&self, file: &str) -> Result<u64, StoreError> {
        std::fs::metadata(self.path(file))
            .map(|meta| meta.len().div_ceil(4096) * 4096)
            .map_err(|_| StoreError::Missing)
    }
    fn replace(&mut self, _from: &str, _to: &str) -> Result<(), StoreError> {
        Err(StoreError::Refused)
    }
    fn replace_by_move(&mut self, _from: &str, _to: &str) -> Result<(), StoreError> {
        Err(StoreError::Refused)
    }
    fn delete(&mut self, file: &str) -> Result<(), StoreError> {
        self.open.remove(file);
        std::fs::remove_file(self.path(file)).map_err(|_| StoreError::Missing)
    }
    fn read(&self, file: &str) -> Result<Vec<u8>, StoreError> {
        std::fs::read(self.path(file)).map_err(|_| StoreError::Missing)
    }
    fn exists(&self, file: &str) -> bool {
        self.path(file).exists()
    }
    fn files(&self) -> Vec<String> {
        Vec::new()
    }
    fn lock(&mut self, _owner: u32) -> Result<(), StoreError> {
        Ok(())
    }
    fn free_space(&self) -> u64 {
        1 << 40
    }
}

/// A synthetic tree of `entries` entries made on demand, so its source holds nothing: folder
/// `f` holds `FILES` files and, while there are folders left to make, `FOLDERS` folders.
struct Synthetic {
    entries: u64,
    folders: u64,
}

const FILES: u64 = 24;
const FOLDERS: u64 = 4;

impl Synthetic {
    fn new(entries: u64) -> Self {
        Synthetic {
            entries,
            folders: entries / (FILES + 1) + 1,
        }
    }
}

impl Live for Synthetic {
    fn content(
        &mut self,
        _io: &dyn Storage,
        key: u64,
    ) -> Result<Option<FolderContent>, StoreError> {
        let folder = key - 1;
        let mut entries = Vec::with_capacity((FILES + FOLDERS) as usize);
        for one in 0..FILES {
            let at = folder * FILES + one;
            if at + folder >= self.entries {
                break;
            }
            entries.push(Entry {
                name: format!("file {one:02} of {folder}.dat").into_bytes(),
                kind: Kind::File,
                hidden: false,
                kib: (at % 977) as u32,
                time: 1_700_000_000 + (at.wrapping_mul(2_654_435_761) % 86_400_000) as u32,
                key: 0,
            });
        }
        for one in 0..FOLDERS {
            let child = folder * FOLDERS + one + 1;
            if child >= self.folders {
                break;
            }
            entries.push(Entry {
                name: format!("folder {child}").into_bytes(),
                kind: Kind::Folder,
                hidden: false,
                kib: 0,
                time: 1_700_000_000,
                key: child + 1,
            });
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(Some(FolderContent {
            outcome: Outcome::Listed,
            case_sensitive: false,
            entries,
        }))
    }
}

fn scratch_root() -> PathBuf {
    std::env::var_os("FLASHRAIL_F12_SCRATCH")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("flashrail-f12-build"))
}

/// The private peak of building `entries` entries with sorts of `run_bytes`.
fn peak_of(entries: u64, run_bytes: usize) -> (f64, u32, f64) {
    let mut store = DiskStore::new(scratch_root().join(format!("{entries}-{run_bytes}")));
    let mut live = Synthetic::new(entries);
    let plan = Plan {
        unit: 0,
        n: 1,
        root: 1,
        roots: [1].into_iter().collect(),
        demote_system: true,
        noise_version: 1,
        defaults_version: 1,
        digest: 0,
        run_bytes,
        attempt: 0,
        mem_check_bytes: 64 << 20,
    };
    let before = LIVE.load(Ordering::Relaxed);
    PEAK.store(before, Ordering::Relaxed);
    let began = Instant::now();
    let (header, built) = build::build(&mut store, &plan, &mut live).expect("a build");
    let took = began.elapsed().as_secs_f64();
    let peak = PEAK.load(Ordering::Relaxed) - before;
    assert_eq!(
        store.mapped_calls.load(Ordering::Relaxed),
        0,
        "build must read sort runs through bounded view_at, never Storage::mapped"
    );
    drop(store);
    println!(
        "BUILD_MEMORY entries={} folders={} runs={} run_bytes={run_bytes} private peak {:.1} MB in {took:.1} s",
        header.entries,
        header.folders,
        built.runs,
        peak as f64 / 1048576.0
    );
    (peak as f64 / 1048576.0, built.runs, took)
}

/// A build's private peak is its runs', never its entries': at most 64 MB Calm and 24 MB under
/// Pressure, for 250,000, 4 M and 20 M entries.
#[test]
#[ignore = "release, through build-slot; writes GBs of scratch"]
fn build_memory() {
    for entries in [250_000u64, 4_000_000, 20_000_000] {
        let (calm, _, _) = peak_of(entries, 8 << 20);
        assert!(calm <= 64.0, "{entries} entries Calm: {calm:.1} MB");
        let (pressure, _, _) = peak_of(entries, 1 << 20);
        assert!(pressure <= 24.0, "{entries} entries Pressure: {pressure:.1} MB");
    }
}
