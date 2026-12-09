//! Card F1.2's tests at scale (design 12.1): P0's frozen entries (`FLASHRAIL_F1_ENTRIES`, the
//! folder holding `entries-c.tsv`) and synthetic bases of hundreds of thousands of entries.
//! Release, through build-slot: each is `#[ignore]`.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Instant;

use flashrail_index::engine::base;
use flashrail_index::engine::build::{self, FolderContent, Live, Plan};
use flashrail_index::engine::index::{Bounds, Index, Listed, Scope, UnitBatch, UnitMeta};
use flashrail_index::engine::order;
use flashrail_index::engine::publish::SCAN_ENTRY;
use flashrail_index::engine::records::{self, Entry, Header, Kind, Outcome};
use flashrail_index::engine::scope::{Dates, RootPath, Trie, UnitScope};
use flashrail_index::engine::tables::Tables;
use flashrail_index::engine::tree::{current_tree, Work, ANSWERS};
use flashrail_index::platform::fake::Fake;
use flashrail_index::platform::{MapId, Storage, StoreError};

/// Every heap byte each thread holds, counted by the allocator. Each test of this binary runs
/// on a thread of its own, so what one counts is its own.
struct Counting;

thread_local! {
    static HELD: Cell<isize> = const { Cell::new(0) };
}

fn count(bytes: isize) {
    let _ = HELD.try_with(|held| held.set(held.get() + bytes));
}

/// The heap bytes this thread holds now, counted from its start.
fn held() -> isize {
    HELD.with(Cell::get)
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the system allocator's own contract, passed through.
        let at = unsafe { System.alloc(layout) };
        if !at.is_null() {
            count(layout.size() as isize);
        }
        at
    }
    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        // SAFETY: as above.
        unsafe { System.dealloc(at, layout) };
        count(-(layout.size() as isize));
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

// ------------------------------------------------------------------ P0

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
const SYSTEM: &[&str] = &[
    "Windows",
    "Program Files",
    "Program Files (x86)",
    "ProgramData",
    "$Recycle.Bin",
    "System Volume Information",
    "Recovery",
    "PerfLogs",
    "Config.Msi",
    "Documents and Settings",
    "inetpub",
    "MSOCache",
    "$WinREAgent",
    "OneDriveTemp",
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

/// One entry of P0.
pub struct P0Entry {
    pub parent: usize,
    pub name: String,
    pub dir: bool,
    pub time: u32,
    pub demoted: bool,
}

/// P0 from the frozen whole-C: entries, as the spikes kept it (`spikes\f1r71\src\build.rs`,
/// `p0`): `NOISE` names, dot names and the default exclusions left out with all below them.
/// Entry 0 is the volume root. Sizes are not in the frozen list.
pub fn p0() -> Vec<P0Entry> {
    let folder = std::env::var_os("FLASHRAIL_F1_ENTRIES")
        .expect("FLASHRAIL_F1_ENTRIES names the folder of the frozen P0 entries");
    let tsv = std::fs::read_to_string(std::path::Path::new(&folder).join("entries-c.tsv"))
        .expect("entries-c.tsv");
    let mut rows: Vec<(u32, u32, bool, u32, &str)> = Vec::with_capacity(5_100_000);
    for line in tsv.lines() {
        let f: Vec<&str> = line.splitn(5, '\t').collect();
        if f.len() < 5 {
            continue;
        }
        rows.push((
            f[0].parse().expect("an id"),
            f[1].parse().expect("a parent"),
            f[2] == "d",
            f[3].parse().unwrap_or(0),
            f[4],
        ));
    }
    let max_id = rows.iter().map(|row| row.0).max().unwrap_or(0) as usize;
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
        demoted: false,
    }];
    let mut paths = vec!["C:".to_string()];
    let mut stack: Vec<(u32, usize, u32)> = vec![(0, 0, 0)];
    while let Some((id, at, depth)) = stack.pop() {
        for &k in &kids[id as usize] {
            let (rid, _, dir, time, name) = rows[k];
            if NOISE.contains(&name) || name.starts_with('.') {
                continue;
            }
            let path = format!("{}\\{name}", paths[at]);
            if excluded.iter().any(|e| *e == path.to_lowercase()) {
                continue;
            }
            let demoted = out[at].demoted || (depth == 0 && SYSTEM.contains(&name));
            let index = out.len();
            out.push(P0Entry {
                parent: at,
                name: name.to_string(),
                dir,
                time,
                demoted,
            });
            paths.push(path);
            if dir {
                stack.push((rid, index, depth + 1));
            }
        }
    }
    assert_eq!(
        out.len(),
        1_080_766,
        "P0 is not the frozen entries' 1,080,766"
    );
    out
}

/// A tree as the build reads it: each folder's children sorted by name, keyed by index + 1.
pub struct TreeLive {
    pub children: Vec<Vec<Entry>>,
}

impl TreeLive {
    pub fn of(entries: &[P0Entry]) -> Self {
        let mut children: Vec<Vec<Entry>> = (0..entries.len()).map(|_| Vec::new()).collect();
        for (at, entry) in entries.iter().enumerate().skip(1) {
            children[entry.parent].push(Entry {
                name: entry.name.as_bytes().to_vec(),
                kind: if entry.dir { Kind::Folder } else { Kind::File },
                hidden: false,
                kib: if entry.dir {
                    0
                } else {
                    base::kib_of(&entry.name, entry.time)
                },
                time: entry.time,
                key: if entry.dir { at as u64 + 1 } else { 0 },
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

/// Storage that counts the bytes its delete-on-close scratch holds at its peak.
pub struct Peak<'a> {
    pub inner: &'a mut dyn Storage,
    pub scratch: HashMap<String, u64>,
    pub now: u64,
    pub peak: u64,
}

impl Peak<'_> {
    fn grew(&mut self, file: &str) {
        if file.ends_with(".tmp") {
            let size = self.inner.allocated(file).unwrap_or(0);
            let was = self.scratch.insert(file.to_string(), size).unwrap_or(0);
            self.now = self.now + size - was;
            self.peak = self.peak.max(self.now);
        }
    }
    fn gone(&mut self, file: &str) {
        if let Some(size) = self.scratch.remove(file) {
            self.now -= size;
        }
    }
}

impl Storage for Peak<'_> {
    fn create(&mut self, file: &str, delete_on_close: bool) -> Result<(), StoreError> {
        self.inner.create(file, delete_on_close)
    }
    fn write(&mut self, file: &str, offset: u64, bytes: &[u8]) -> Result<(), StoreError> {
        self.inner.write(file, offset, bytes)?;
        self.grew(file);
        Ok(())
    }
    fn set_len(&mut self, file: &str, len: u64) -> Result<(), StoreError> {
        self.inner.set_len(file, len)?;
        self.grew(file);
        Ok(())
    }
    fn flush(&mut self, file: &str) -> Result<(), StoreError> {
        self.inner.flush(file)
    }
    fn close(&mut self, file: &str) -> Result<(), StoreError> {
        self.gone(file);
        self.inner.close(file)
    }
    fn map(&mut self, file: &str, delete_sharing: bool) -> Result<MapId, StoreError> {
        self.inner.map(file, delete_sharing)
    }
    fn view(&self, map: MapId) -> Result<Vec<u8>, StoreError> {
        self.inner.view(map)
    }
    fn mapped(&self, map: MapId) -> Result<&[u8], StoreError> {
        self.inner.mapped(map)
    }
    fn view_at(&self, map: MapId, offset: u64, len: usize) -> Result<Vec<u8>, StoreError> {
        self.inner.view_at(map, offset, len)
    }
    fn unmap(&mut self, map: MapId) {
        self.inner.unmap(map)
    }
    fn allocated(&self, file: &str) -> Result<u64, StoreError> {
        self.inner.allocated(file)
    }
    fn replace(&mut self, from: &str, to: &str) -> Result<(), StoreError> {
        self.inner.replace(from, to)
    }
    fn replace_by_move(&mut self, from: &str, to: &str) -> Result<(), StoreError> {
        self.inner.replace_by_move(from, to)
    }
    fn delete(&mut self, file: &str) -> Result<(), StoreError> {
        self.gone(file);
        self.inner.delete(file)
    }
    fn read(&self, file: &str) -> Result<Vec<u8>, StoreError> {
        self.inner.read(file)
    }
    fn exists(&self, file: &str) -> bool {
        self.inner.exists(file)
    }
    fn files(&self) -> Vec<String> {
        self.inner.files()
    }
    fn lock(&mut self, owner: u32) -> Result<(), StoreError> {
        self.inner.lock(owner)
    }
    fn free_space(&self) -> u64 {
        self.inner.free_space()
    }
}

fn plan(n: u64, root: u64) -> Plan {
    Plan {
        unit: 0,
        n,
        root,
        roots: vec![root],
        demote_system: true,
        system_hash: base::system_hash(),
        noise_version: 1,
        defaults_version: 1,
        digest: 0,
        run_bytes: 8 << 20,
        attempt: 0,
        mem_check_bytes: 64 << 20,
    }
}

/// Every entry's displayed path, from the chain.
fn paths(entries: &[P0Entry]) -> Vec<String> {
    let mut out = vec!["C:".to_string(); entries.len()];
    for at in 1..entries.len() {
        out[at] = format!("{}\\{}", out[entries[at].parent], entries[at].name);
    }
    out
}

/// Both orders of a base built from P0's frozen entries equal the string sort: the rank order
/// is (demoted, length, path bytes) and the time order (demoted, newest, path bytes), 0
/// differences; the walk that numbers every entry in path order takes at most 1 s (design
/// 3.3, F1-D66).
#[test]
#[ignore = "release, FLASHRAIL_F1_ENTRIES, through build-slot"]
fn prank_equals_strings() {
    let entries = p0();
    let mut live = TreeLive::of(&entries);
    // The walk alone: each folder's keys sorted by bytes, depth first.
    let began = Instant::now();
    let mut numbered = 0u64;
    let mut stack: Vec<(usize, Vec<(usize, bool)>, usize)> = Vec::new();
    let root_items = {
        let keyed: Vec<(&[u8], bool)> = live.children[0]
            .iter()
            .map(|entry| (entry.name.as_slice(), entry.kind == Kind::Folder))
            .collect();
        order::items_of(&keyed)
    };
    stack.push((0, root_items, 0));
    while let Some(top) = stack.last_mut() {
        if top.2 >= top.1.len() {
            stack.pop();
            continue;
        }
        let (child, sub) = top.1[top.2];
        top.2 += 1;
        let folder = top.0;
        if sub {
            let key = live.children[folder][child].key as usize - 1;
            let keyed: Vec<(&[u8], bool)> = live.children[key]
                .iter()
                .map(|entry| (entry.name.as_slice(), entry.kind == Kind::Folder))
                .collect();
            let items = order::items_of(&keyed);
            stack.push((key, items, 0));
        } else {
            numbered += 1;
        }
    }
    let walk = began.elapsed().as_secs_f64();
    let mut fake = Fake::new(1);
    let (header, _) = build::build(&mut fake.store, &plan(1, 1), &mut live).expect("a build");
    let read = build::read(&fake.store, 0, 1, true).expect("the base reads");
    let base = read.view(&fake.store).expect("a view");
    let all = paths(&entries);
    let by_name: HashMap<(usize, &str), usize> = entries
        .iter()
        .enumerate()
        .skip(1)
        .map(|(at, entry)| ((entry.parent, entry.name.as_str()), at))
        .collect();
    let _ = by_name;
    // Each rank's displayed path, through the base's own chain.
    let display = |rank: u32| -> String {
        let mut names = Vec::new();
        let entry = base.entry(rank);
        names.push(String::from_utf8_lossy(entry.name).into_owned());
        let mut folder = entry.folder;
        while let Some((parent, name)) = base.folder_parent(folder) {
            names.push(String::from_utf8_lossy(name).into_owned());
            folder = parent;
        }
        names.reverse();
        format!("C:\\{}", names.join("\\"))
    };
    let n = header.entries;
    let mut rank_differences = 0u64;
    let mut previous: Option<(usize, String)> = None;
    for rank in 0..n {
        let entry = base.entry(rank);
        let path = display(rank);
        let bucket = order::bucket(entry.demoted(), order::chars(entry.name));
        if let Some((was_bucket, was)) = &previous {
            if (*was_bucket, was.as_bytes()) >= (bucket, path.as_bytes()) {
                rank_differences += 1;
            }
        }
        previous = Some((bucket, path));
    }
    let mut time_differences = 0u64;
    let mut previous: Option<(bool, u32, String)> = None;
    for at in 0..n {
        let rank = base.time_rank(at);
        let entry = base.entry(rank);
        let path = display(rank);
        let key = (entry.demoted(), u32::MAX - entry.time, path);
        if let Some(was) = &previous {
            if (was.0, was.1, was.2.as_bytes()) >= (key.0, key.1, key.2.as_bytes()) {
                time_differences += 1;
            }
        }
        previous = Some(key);
    }
    println!(
        "PRANK entries={} numbered={numbered} walk {walk:.2} s; rank order differences {rank_differences}, time order differences {time_differences}; strings {}",
        n,
        all.len()
    );
    assert_eq!(u64::from(n), numbered);
    assert_eq!(rank_differences, 0, "the rank order is not the string sort");
    assert_eq!(time_differences, 0, "the time order is not the string sort");
    assert!(walk <= 1.0, "the walk took {walk:.2} s");
}

// ------------------------------------------------------------------ synthetic bases

/// A list of no records as the index writes one: its header, the unit's `SCOPE`, one `COMMIT`.
fn opening(header: &records::ListHeader) -> Vec<u8> {
    let stored = flashrail_index::engine::scope::in_force(&scope(), &[(0, "C:")], 0, None);
    let mut out = header.encode();
    out.extend(stored.encode());
    out.extend(header.last.encode());
    out
}

/// A base of `folders` folders of `files` files under the root of unit 0, built straight into
/// the fake's store as base 1, its pair named by `CURRENT`.
pub fn synthetic(fake: &mut Fake, folders: u32, files: u32) {
    let mut children: Vec<Vec<Entry>> = vec![Vec::new()];
    for at in 0..folders {
        children[0].push(Entry {
            name: format!("D{at:05}").into_bytes(),
            kind: Kind::Folder,
            hidden: false,
            kib: 0,
            time: 7,
            key: u64::from(at) + 2,
        });
        children.push(
            (0..files)
                .map(|one| Entry {
                    name: format!("f{one:06}.dat").into_bytes(),
                    kind: Kind::File,
                    hidden: false,
                    kib: 1 + one % 97,
                    time: 1_000 + one,
                    key: 0,
                })
                .collect(),
        );
    }
    let mut live = TreeLive { children };
    build::build(&mut fake.store, &plan(1, 1), &mut live).expect("a build");
    build::flush(&mut fake.store, 0, 1).expect("a flush");
    let list = flashrail_index::engine::storage::list_name(0, 1, 0);
    let header = records::ListHeader {
        unit: 0,
        base: 1,
        list: 0,
        floor: 1,
        last: records::Commit {
            stamps: 1,
            ..records::Commit::default()
        },
    };
    fake.store.create(&list, false).expect("a list");
    fake.store
        .write(&list, 0, &opening(&header))
        .expect("its opening");
    fake.store.flush(&list).expect("a flush");
    flashrail_index::engine::storage::install(
        &mut fake.store,
        flashrail_index::engine::storage::Current {
            unit: 0,
            base: 1,
            list: 0,
            absent_since: 0,
        },
        flashrail_index::engine::storage::Replace::Handle,
    )
    .expect("CURRENT");
}

pub fn scope() -> Scope {
    Scope {
        roots: vec!["C:\\".into()],
        implicit: Vec::new(),
        excluded: Vec::new(),
        drop_system: false,
        noise_version: 1,
        defaults_version: 1,
    }
}

pub fn meta() -> UnitMeta {
    UnitMeta {
        id: 0,
        mount: "C:".into(),
        root: 1,
        present: true,
        time_bias: 0,
    }
}

/// Changed entries: each of the first folders gets `per` new files, listed whole.
pub fn change(index: &mut Index, fake: &mut Fake, folders: u32, files: u32, per: u32) {
    let mut listings = Vec::new();
    for at in 0..folders {
        let mut entries: Vec<Entry> = (0..files)
            .map(|one| Entry {
                name: format!("f{one:06}.dat").into_bytes(),
                kind: Kind::File,
                hidden: false,
                kib: 1 + one % 97,
                time: 1_000 + one,
                key: 0,
            })
            .collect();
        for one in 0..per {
            entries.push(Entry {
                name: format!("n{one:06}.new").into_bytes(),
                kind: Kind::File,
                hidden: false,
                kib: 3,
                time: 5_000 + one,
                key: 0,
            });
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        let name = format!("D{at:05}").into_bytes();
        listings.push(Listed {
            header: Header {
                key: u64::from(at) + 2,
                parent: 1,
                name: name.clone(),
                path: name,
                time: 7,
                hidden: false,
                outcome: Outcome::Listed,
                case_sensitive: false,
                stamp: 0,
            },
            entries,
        });
    }
    // In batches of 64 folders, as a follower's would come.
    for chunk in listings.chunks(64) {
        index
            .batch(
                fake,
                vec![UnitBatch {
                    unit: 0,
                    listings: chunk.to_vec(),
                    cursor: None,
                }],
            )
            .expect("a batch");
    }
}

/// Opening at the cap (S11) on a base of P0's size (4,096 folders of 264 files, 1,085,440
/// entries): the replay, the publish and the search side's upkeep take one tree descent a folder
/// with records and two binary searches a changed entry, check no base file's CRC, and take at
/// most 0.5 s, 1 s and 2 s at 65,536, 131,072 and 262,144 changed entries (bench lines).
#[test]
#[ignore = "release, through build-slot"]
fn open_and_publish_at_the_cap() {
    for (changed, limit) in [(65_536u32, 0.5f64), (131_072, 1.0), (262_144, 2.0)] {
        let folders = 4_096u32;
        let files = 264u32;
        let per = changed / folders;
        let mut fake = Fake::new(11);
        synthetic(&mut fake, folders, files);
        let mut index =
            Index::open(&mut fake, 1, scope(), Bounds::FULL, vec![meta()]).expect("open");
        assert_eq!(
            index.pair(0).map(|pair| pair.0),
            Some(1),
            "the base was withdrawn"
        );
        change(&mut index, &mut fake, folders, files, per);
        drop(index);
        fake.store
            .stop(flashrail_index::platform::fake::store::StopKind::Kill);
        fake.store.reopen();
        let began = Instant::now();
        let index = Index::open(&mut fake, 1, scope(), Bounds::FULL, vec![meta()]).expect("open");
        let took = began.elapsed().as_secs_f64();
        let shared = index.shared();
        let work = shared.read().unwrap().anchoring;
        let with_records = index.tables(0).expect("tables").records() as u64;
        let listed = index.tree(0).expect("a tree").changed;
        println!(
            "BENCH open_and_publish_at_the_cap changed={changed} open {took:.3} s (gate {limit} s): {}; descents {} folders with records {with_records}; order searches {} for {listed} changed entries; key searches {}",
            if took <= limit { "ok" } else { "FAIL" },
            work.descents,
            work.order_searches,
            work.key_searches
        );
        assert_eq!(listed, u64::from(changed));
        assert_eq!(
            index.counts.crc_bytes, 0,
            "the open checked the base's CRCs"
        );
        assert_eq!(
            work.descents, with_records,
            "not one descent a folder with records"
        );
        assert_eq!(
            work.order_searches,
            2 * listed,
            "not two searches a changed entry"
        );
    }
}

/// A tree of three levels of `wide` folders, each leaf holding one file: its content worked out
/// when asked, its keys in breadth-first order from the root's 1.
struct Deep {
    wide: u64,
}

impl Deep {
    /// The folders above level `level`'s first.
    fn before(&self, level: u32) -> u64 {
        (0..level).map(|one| self.wide.pow(one)).sum()
    }

    /// A folder's level and its place in it.
    fn place(&self, key: u64) -> (u32, u64) {
        let mut level = 0;
        while level < 3 && key > self.before(level + 1) {
            level += 1;
        }
        (level, key - 1 - self.before(level))
    }

    fn folders(&self) -> u64 {
        self.before(4)
    }

    /// A folder's names from the root.
    fn names(&self, key: u64) -> Vec<Vec<u8>> {
        let (level, mut at) = self.place(key);
        let mut names = Vec::new();
        for _ in 0..level {
            names.push(format!("D{:02}", at % self.wide).into_bytes());
            at /= self.wide;
        }
        names.reverse();
        names
    }

    fn parent(&self, key: u64) -> u64 {
        let (level, at) = self.place(key);
        match level {
            0 => 0,
            _ => 1 + self.before(level - 1) + at / self.wide,
        }
    }
}

impl Live for Deep {
    fn content(
        &mut self,
        _io: &dyn Storage,
        key: u64,
    ) -> Result<Option<FolderContent>, StoreError> {
        let (level, at) = self.place(key);
        let entries = if level == 3 {
            vec![Entry {
                name: b"f.dat".to_vec(),
                kind: Kind::File,
                hidden: false,
                kib: 1,
                time: 1_000,
                key: 0,
            }]
        } else {
            (0..self.wide)
                .map(|one| Entry {
                    name: format!("D{one:02}").into_bytes(),
                    kind: Kind::Folder,
                    hidden: false,
                    kib: 0,
                    time: 7,
                    key: 1 + self.before(level + 1) + at * self.wide + one,
                })
                .collect()
        };
        Ok(Some(FolderContent {
            outcome: Outcome::Listed,
            case_sensitive: false,
            entries,
        }))
    }
}

/// The derivation where the unit's root is no root (`files.roots` narrowed below the drive):
/// each child of the root named in its place, against the root named, over one base three levels
/// of 60 deep (219,661 folders). Below a named root the fast path holds as below the unit's root
/// (SECTION-SCOPE 4.2, spike 1). Medians of five derivations a scope are a bench line.
#[test]
#[ignore = "release, through build-slot"]
fn derive_below_named_roots() {
    let mut fake = Fake::new(16);
    let mut deep = Deep { wide: 60 };
    build::build(&mut fake.store, &plan(1, 1), &mut deep).expect("a build");
    build::flush(&mut fake.store, 0, 1).expect("a flush");
    let base = Arc::new(build::read(&fake.store, 0, 1, false).expect("the base reads"));
    let tables = Tables::new(0, base, 1);
    let read = tables.read(&fake.store).expect("a read");
    let below = UnitScope {
        roots: (0..60u16)
            .map(|one| RootPath {
                names: vec![format!("D{one:02}").into_bytes()],
                clears: true,
                written: one,
            })
            .collect(),
        excluded: Trie::default(),
        drop_system: false,
    };
    let median = |scope: &UnitScope| {
        let mut took = Vec::new();
        let mut answering = 0;
        for _ in 0..5 {
            let began = Instant::now();
            let (tree, _) = current_tree(&read, 1, scope, &Dates::default(), &mut Work::default());
            took.push(began.elapsed().as_secs_f64());
            answering = tree
                .state
                .iter()
                .filter(|state| **state & ANSWERS != 0)
                .count();
        }
        took.sort_by(f64::total_cmp);
        (took[2], answering)
    };
    let (rooted, at_root) = median(&UnitScope::whole());
    let (named, below_root) = median(&below);
    assert_eq!(
        below_root + 1,
        at_root,
        "the roots below answer another set of folders"
    );
    println!(
        "BENCH derive_below_named_roots folders={} root named {rooted:.4} s, each child of the root named {named:.4} s ({:.2} times)",
        deep.folders(),
        named / rooted
    );
}

/// A publish of one change over as many base folders as P0 has (679,481), the base three folders
/// deep: each publish reads every base folder's state once. The open, the publishes' median and
/// the base's read-back with its CRCs are bench lines.
#[test]
#[ignore = "release, through build-slot"]
fn publish_at_p0_s_folders() {
    let mut fake = Fake::new(14);
    let mut deep = Deep { wide: 88 };
    assert!(deep.folders() >= 679_481, "{} folders", deep.folders());
    let began = Instant::now();
    build::build(&mut fake.store, &plan(1, 1), &mut deep).expect("a build");
    build::flush(&mut fake.store, 0, 1).expect("a flush");
    let built = began.elapsed().as_secs_f64();
    install_list(&mut fake);
    // A read-back's checks: every file's CRC, over a copy of it.
    let began = Instant::now();
    let copy = build::read(&fake.store, 0, 1, true).expect("the base reads");
    let copied = began.elapsed().as_secs_f64();
    let bytes = copy.bytes();
    drop(copy);
    let began = Instant::now();
    let mapped =
        flashrail_index::engine::base::Base::open_mapped(&mut fake.store, None, 0, 1, true)
            .expect("the store reads")
            .expect("the base reads");
    let in_place = began.elapsed().as_secs_f64();
    assert_eq!(mapped.checked, bytes, "not every file's CRC was checked");
    flashrail_index::engine::base::unmap(&mapped.maps(), &mut fake.store, None);
    println!(
        "BENCH publish_at_p0_s_folders read back by copy {copied:.3} s, in place {in_place:.3} s"
    );
    let began = Instant::now();
    let mut index = Index::open(&mut fake, 1, scope(), Bounds::FULL, vec![meta()]).expect("open");
    let opened = began.elapsed().as_secs_f64();
    assert_eq!(
        index.pair(0).map(|pair| pair.0),
        Some(1),
        "the base was withdrawn"
    );
    let first_leaf = 1 + deep.before(3);
    let mut took = Vec::new();
    for at in 0..24u64 {
        let key = first_leaf + at * 28_000;
        let names = deep.names(key);
        let mut entries = deep
            .content(&fake.store, key)
            .expect("a content")
            .expect("a leaf")
            .entries;
        entries.push(Entry {
            name: b"g.new".to_vec(),
            time: 5_000,
            ..entries[0].clone()
        });
        let listed = Listed {
            header: Header {
                key,
                parent: deep.parent(key),
                name: names.last().expect("a name").clone(),
                path: records::join_path(&names),
                time: 7,
                hidden: false,
                outcome: Outcome::Listed,
                case_sensitive: false,
                stamp: 0,
            },
            entries,
        };
        let folders = index.counts.tree.folders;
        let began = Instant::now();
        let batch = UnitBatch {
            unit: 0,
            listings: vec![listed],
            cursor: None,
        };
        assert!(index.batch(&mut fake, vec![batch]).expect("a batch"));
        took.push(began.elapsed().as_secs_f64());
        assert_eq!(
            index.counts.tree.folders - folders,
            deep.folders(),
            "a publish did not read each base folder once"
        );
    }
    took.sort_by(f64::total_cmp);
    println!(
        "BENCH publish_at_p0_s_folders folders={} bytes={bytes} build {built:.2} s, read back by copy {copied:.3} s, open {opened:.3} s, publish median {:.3} s, worst {:.3} s",
        deep.folders(),
        took[12],
        took[23]
    );
    let listed = index.tree(0).expect("a tree").changed;
    assert_eq!(listed, 24, "the changes do not answer");
}

/// One publish of a moved subtree (spike 4): `C:\M` of 523 folders and 269,358 entries becomes
/// `C:\N`, and its 522 folders are listed at their new place in one batch, so every entry of it
/// answers from the list. The batch, append and publish, is a bench line (S11 at 262,144: 2 s).
#[test]
#[ignore = "release, through build-slot"]
fn publish_of_a_moved_subtree() {
    let entry = |name: String, kind: Kind, key: u64| Entry {
        name: name.into_bytes(),
        kind,
        hidden: false,
        kib: if kind == Kind::File { 2 } else { 0 },
        time: 1_000,
        key,
    };
    let sub = |at: u64| format!("S{at:05}");
    let files =
        |count: u32| (0..count).map(move |one| entry(format!("f{one:06}.dat"), Kind::File, 0));
    let mut children: Vec<Vec<Entry>> = vec![vec![entry("M".into(), Kind::Folder, 2)]];
    let mut inside: Vec<Entry> = (0..522)
        .map(|at| entry(sub(at), Kind::Folder, at + 3))
        .collect();
    inside.extend(files(6));
    children.push(inside.clone());
    let whole: Vec<Entry> = files(515).collect();
    children.extend((0..522).map(|_| whole.clone()));
    let mut fake = Fake::new(15);
    build::build(&mut fake.store, &plan(1, 1), &mut TreeLive { children }).expect("a build");
    build::flush(&mut fake.store, 0, 1).expect("a flush");
    install_list(&mut fake);
    let mut index = Index::open(&mut fake, 1, scope(), Bounds::FULL, vec![meta()]).expect("open");
    assert_eq!(
        index.pair(0).map(|pair| pair.0),
        Some(1),
        "the base was withdrawn"
    );
    let listed = |key: u64, parent: u64, names: &[String], entries: Vec<Entry>| {
        let names: Vec<Vec<u8>> = names.iter().map(|name| name.clone().into_bytes()).collect();
        Listed {
            header: Header {
                key,
                parent,
                name: names.last().cloned().unwrap_or_default(),
                path: records::join_path(&names),
                time: 7,
                hidden: false,
                outcome: Outcome::Listed,
                case_sensitive: false,
                stamp: 0,
            },
            entries,
        }
    };
    let batch = |listings: Vec<Listed>| UnitBatch {
        unit: 0,
        listings,
        cursor: None,
    };
    let moved = vec![
        listed(1, 0, &[], vec![entry("N".into(), Kind::Folder, 2)]),
        listed(2, 1, &["N".into()], inside),
    ];
    assert!(index
        .batch(&mut fake, vec![batch(moved)])
        .expect("the move"));
    assert_eq!(index.tree(0).expect("a tree").owed.len(), 522);
    let below: Vec<Listed> = (0..522)
        .map(|at| listed(at + 3, 2, &["N".into(), sub(at)], whole.clone()))
        .collect();
    let began = Instant::now();
    assert!(index
        .batch(&mut fake, vec![batch(below)])
        .expect("the listings"));
    let took = began.elapsed().as_secs_f64();
    let tree = index.tree(0).expect("a tree");
    let answering = tree.changed;
    assert_eq!(
        answering,
        1 + 522 + 6 + 522 * 515,
        "the subtree does not answer whole"
    );
    assert!(tree.owed.is_empty(), "{} folders are owed", tree.owed.len());
    drop(tree);
    // A publish alone, with nothing new in it.
    let gone = UnitMeta {
        present: false,
        ..meta()
    };
    let began = Instant::now();
    index.set_units(&mut fake, vec![gone]).expect("a publish");
    let again = began.elapsed().as_secs_f64();
    println!(
        "BENCH publish_of_a_moved_subtree entries={answering} batch {took:.3} s (gate 2 s): {}; a publish with nothing new {again:.3} s",
        if took <= 2.0 { "ok" } else { "FAIL" }
    );
}

/// Like [`change`], with folders in place of the new files: each of the first `touched` folders
/// gets `per` new folders, listed whole, which no listing of their own places, so each is
/// unlisted.
pub fn change_folders(index: &mut Index, fake: &mut Fake, touched: u32, files: u32, per: u32) {
    let mut listings = Vec::new();
    for at in 0..touched {
        let mut entries: Vec<Entry> = (0..files)
            .map(|one| Entry {
                name: format!("f{one:06}.dat").into_bytes(),
                kind: Kind::File,
                hidden: false,
                kib: 1 + one % 97,
                time: 1_000 + one,
                key: 0,
            })
            .collect();
        for one in 0..per {
            entries.push(Entry {
                name: format!("n{one:06}.dir").into_bytes(),
                kind: Kind::Folder,
                hidden: false,
                kib: 0,
                time: 5_000 + one,
                key: 1_000_000 + u64::from(at) * u64::from(per) + u64::from(one),
            });
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        let name = format!("D{at:05}").into_bytes();
        listings.push(Listed {
            header: Header {
                key: u64::from(at) + 2,
                parent: 1,
                name: name.clone(),
                path: name,
                time: 7,
                hidden: false,
                outcome: Outcome::Listed,
                case_sensitive: false,
                stamp: 0,
            },
            entries,
        });
    }
    for chunk in listings.chunks(64) {
        index
            .batch(
                fake,
                vec![UnitBatch {
                    unit: 0,
                    listings: chunk.to_vec(),
                    cursor: None,
                }],
            )
            .expect("a batch");
    }
}

/// A count S1's rate is taken over (design S1), one per rate term.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Term {
    BaseEntries,
    BaseFolders,
    Records,
    Changed,
    Unlisted,
}

impl Term {
    const ALL: [Term; 5] = [
        Term::BaseEntries,
        Term::BaseFolders,
        Term::Records,
        Term::Changed,
        Term::Unlisted,
    ];

    fn name(self) -> &'static str {
        match self {
            Term::BaseEntries => "base entries",
            Term::BaseFolders => "base folders",
            Term::Records => "folders with records",
            Term::Changed => "changed entries",
            Term::Unlisted => "unlisted folders",
        }
    }
}

/// One reading of `private_by_rate`: the counts it was built with and what the allocator
/// counted.
struct Reading {
    base_entries: u64,
    base_folders: u64,
    records: u64,
    paths: u64,
    changed: u64,
    unlisted: u64,
    /// The private part of a publish, as one derivation holds it, its change entries out.
    private: isize,
    /// Of it, the places of the folders with records.
    placed: isize,
    /// Of it, the rest: the folder state, the dead bits, the unlisted folders.
    rest: isize,
    /// Everything the index holds, its tables, its list, its base and its scan array mapped.
    whole: isize,
}

impl Reading {
    fn count(&self, term: Term) -> u64 {
        match term {
            Term::BaseEntries => self.base_entries,
            Term::BaseFolders => self.base_folders,
            Term::Records => self.records,
            Term::Changed => self.changed,
            Term::Unlisted => self.unlisted,
        }
    }
}

/// One rate term of S1, measured alone: readings `from` and `to` differ in `term`'s count and in
/// no other, and the part `of` measures grows by at most `rate` bytes a unit of it (and by the
/// paths' bytes, for the folders with records).
fn assert_rate(
    readings: &[Reading],
    (from, to): (usize, usize),
    term: Term,
    rate: f64,
    (part, of): (&str, fn(&Reading) -> isize),
    note: &str,
) {
    let (a, b) = (&readings[from], &readings[to]);
    for other in Term::ALL {
        if other != term {
            assert_eq!(
                a.count(other),
                b.count(other),
                "readings {from} and {to} are no pair for {}: they differ in {} too",
                term.name(),
                other.name()
            );
        }
    }
    let more = b.count(term) - a.count(term);
    let mut allowed = rate * more as f64;
    if term == Term::Records {
        allowed += (b.paths - a.paths) as f64;
    }
    let grew = of(b) - of(a);
    assert!(
        grew as f64 <= allowed,
        "{note}{part} grew {grew} for {more} more {}, allowed {allowed:.0}",
        term.name()
    );
}

/// Private bytes hidden (S1, S2), counted by the allocator on this thread: the part of a publish
/// the design keeps private, as one derivation holds it (the folder state, the dead bits, the
/// places of folders with records, the unlisted folders). Each rate term is measured alone, on a
/// pair of readings that differ only in its count: 0.25 a base entry, 2 a base folder, 48 and
/// the path a folder with records, 0 a changed entry, and 16 an unlisted folder (a term S1 does
/// not name: the code holds 8 bytes each, its vector's growth up to twice that). The fixed 0.4 MB
/// is asserted on the smallest reading only, and the places' rate at every reading too.
/// Every term is asserted on everything the index holds too, counted by what dropping it frees:
/// the base, the list, the writer's tables and the scan array are mapped, so a cost hidden in any
/// of them is seen. S2 is `the_shown_cache_is_bounded_and_goes_at_hide`.
#[test]
#[ignore = "release, through build-slot"]
fn private_by_rate() {
    // (folders, files a folder, folders listed with changes, changes a folder, the changes are
    // new folders). Appended only, so each index keeps its meaning.
    let cases = [
        (1_024u32, 256u32, 0u32, 0u32, false),
        (1_024, 256, 1_024, 64, false),
        (1_024, 256, 1_024, 128, false),
        (1_024, 256, 1_024, 256, false),
        (16_384, 16, 16_384, 4, false),
        (1_024, 1_024, 0, 0, false),
        (1_024, 255, 0, 0, false),
        (16_384, 15, 0, 0, false),
        (1_024, 256, 256, 256, false),
        (1_024, 256, 256, 16, true),
        (1_024, 256, 256, 16, false),
    ];
    let mut readings = Vec::new();
    for (at, (folders, files, touched, per, new_folders)) in cases.into_iter().enumerate() {
        let mut fake = Fake::new(12);
        synthetic(&mut fake, folders, files);
        let mut index =
            Index::open(&mut fake, 1, scope(), Bounds::FULL, vec![meta()]).expect("open");
        assert_eq!(
            index.pair(0).map(|pair| pair.0),
            Some(1),
            "the base was withdrawn"
        );
        if new_folders {
            change_folders(&mut index, &mut fake, touched, files, per);
        } else if per > 0 {
            change(&mut index, &mut fake, touched, files, per);
        }
        let parts = index.parts(&fake).expect("the parts");
        let tables = index.tables(0).expect("tables");
        let paths: u64 = tables
            .read(&fake.store)
            .expect("a read")
            .folders
            .values()
            .map(|folder| folder.header.path.len() as u64)
            .sum();
        let base_bytes = tables.base.bytes();
        // The private part, its change entries taken out; then its places alone.
        let before = held();
        let mut work = Work::default();
        let (mut tree, changes) = {
            let read = tables.read(&fake.store).expect("a read");
            current_tree(&read, 1, &UnitScope::whole(), &Dates::default(), &mut work)
        };
        let unlisted = tree.owed.len() as u64;
        let with_changes = held() - before;
        drop(changes);
        let private = held() - before;
        let placed = std::mem::take(&mut tree.placed);
        let mark = held();
        drop(placed);
        let placed_bytes = mark - held();
        drop(tree);
        // Everything the index holds, by what dropping it frees.
        let with_index = held();
        drop(index);
        let index_heap = with_index - held();
        println!(
            "PRIVATE {at}: folders={folders} files={files} the private part {private} bytes by the allocator, its places {placed_bytes} for {} folders with records, the rest {}; base folders {}, base entries {}, changed entries {}, unlisted folders {unlisted}; the index holds {index_heap} bytes; the base's {base_bytes} bytes, the scan array's {} and the writer's tables' {} are mapped; a derivation's change entries take {} while it runs",
            parts.folders_with_records,
            private - placed_bytes,
            parts.base_folders,
            parts.base_entries,
            parts.changed,
            parts.scan,
            parts.tables,
            with_changes - private
        );
        readings.push(Reading {
            base_entries: parts.base_entries,
            base_folders: parts.base_folders,
            records: parts.folders_with_records,
            paths,
            changed: parts.changed,
            unlisted,
            private,
            placed: placed_bytes,
            rest: private - placed_bytes,
            whole: index_heap,
        });
    }
    // The fixed term, on the smallest reading alone: 0.4 MB with its own counts' rates.
    let small = &readings[6];
    let allowed = 400_000.0
        + 0.25 * small.base_entries as f64
        + 2.0 * small.base_folders as f64
        + (48 * small.records + small.paths) as f64;
    assert!(
        small.private as f64 <= allowed,
        "the fixed term: the private part {} at the smallest reading, allowed {allowed:.0}",
        small.private
    );
    assert!(
        small.whole as f64 <= allowed,
        "the fixed term: the index holds {} at the smallest reading, allowed {allowed:.0}",
        small.whole
    );
    let all: (&str, fn(&Reading) -> isize) = ("the whole index", |reading| reading.whole);
    assert_rate(&readings, (0, 5), Term::BaseEntries, 0.25, all, "");
    assert_rate(&readings, (6, 7), Term::BaseFolders, 2.0, all, "");
    // 0 a changed entry: 196,608 more of them may not cost a kilobyte.
    let grew = readings[3].whole - readings[1].whole;
    assert!(
        grew <= 1_024,
        "the whole index grew {grew} for 196,608 more changed entries"
    );
    assert_rate(&readings, (10, 9), Term::Unlisted, 16.0, all, "");
    assert_rate(&readings, (8, 1), Term::Records, 48.0, all, "");
    let rest: (&str, fn(&Reading) -> isize) = ("the rest", |reading| reading.rest);
    let whole: (&str, fn(&Reading) -> isize) = ("the private part", |reading| reading.private);
    let places: (&str, fn(&Reading) -> isize) = ("the places", |reading| reading.placed);
    assert_rate(&readings, (0, 5), Term::BaseEntries, 0.25, rest, "");
    assert_rate(&readings, (6, 7), Term::BaseFolders, 2.0, rest, "");
    let grew = readings[4].rest - readings[1].rest;
    assert!(
        grew <= 30_720,
        "the rest grew {grew} for 15,360 more base folders, allowed 30,720"
    );
    assert_rate(&readings, (1, 3), Term::Changed, 0.0, whole, "");
    assert_rate(&readings, (10, 9), Term::Unlisted, 16.0, whole, "");
    // S1's per-record rate, at every reading and on its own pair.
    for (at, reading) in readings.iter().enumerate() {
        let ceiling = 48 * reading.records + reading.paths;
        assert!(
            reading.placed <= ceiling as isize,
            "reading {at}: the places cost {} for {} folders with records, S1's rate is {ceiling}",
            reading.placed,
            reading.records
        );
    }
    assert_rate(&readings, (8, 1), Term::Records, 48.0, places, "");
}

/// Shown, the index holds at most 2.0 MB more than hidden (S2): the answers of the last 64
/// queries, however many were asked, and none of it once the launcher hides.
#[test]
#[ignore = "release, through build-slot"]
fn the_shown_cache_is_bounded_and_goes_at_hide() {
    let mut fake = Fake::new(16);
    synthetic(&mut fake, 1_024, 256);
    let mut index = Index::open(&mut fake, 1, scope(), Bounds::FULL, vec![meta()]).expect("open");
    let hidden = held();
    let mut shown = Vec::new();
    for asked in 0..192u32 {
        // Each one fills its 200 rows.
        let query = format!("f{:06}", asked);
        let rows = index
            .search()
            .query(&fake.store, &query, &[], 200, 1_800_000_000, 0, true);
        assert_eq!(rows.len(), 200, "{query}");
        drop(rows);
        if matches!(asked, 63 | 127 | 191) {
            shown.push(held() - hidden);
        }
    }
    println!("SHOWN hidden {hidden} bytes, with 64, 128 and 192 queries asked {shown:?} more, S2 allows 2,000,000");
    assert!(shown.iter().all(|more| *more <= 2_000_000), "S2: {shown:?}");
    assert!(
        shown[0] > 500_000,
        "the cache holds {} bytes: it proves nothing",
        shown[0]
    );
    assert!(
        shown[2] <= shown[0] + shown[0] / 20,
        "the cache grows past 64 queries: {shown:?}"
    );
    index.hide();
    let left = held() - hidden;
    assert!(left <= 1_024, "{left} bytes are left once the launcher hid");
}

/// Disk by rates (S9, S10; round 7 design M15) on P0's frozen entries: each part by its
/// allocated size; B and T fixed from it; S9's and S10's formulas hold with the list empty, at
/// the cap and at the priority point.
#[test]
#[ignore = "release, FLASHRAIL_F1_ENTRIES, through build-slot"]
fn disk_by_rate() {
    let entries = p0();
    let mut live = TreeLive::of(&entries);
    let mut fake = Fake::new(13);
    let began = Instant::now();
    let mut peak = Peak {
        inner: &mut fake.store,
        scratch: HashMap::new(),
        now: 0,
        peak: 0,
    };
    let (header, built) = build::build(&mut peak, &plan(1, 1), &mut live).expect("a build");
    let scratch_peak = peak.peak;
    build::flush(&mut fake.store, 0, 1).expect("a flush");
    let build_secs = began.elapsed().as_secs_f64();
    let n = u64::from(header.entries);
    let mut base_bytes = 0u64;
    let mut by_file = BTreeMap::new();
    for file in build::files_of(0, 1) {
        let size = fake.store.allocated(&file).expect("a base file");
        base_bytes += size;
        by_file.insert(file, size);
    }
    let b = base_bytes as f64 / n as f64;
    let t = (scratch_peak + base_bytes) as f64 / n as f64;
    println!(
        "DISK base {base_bytes} bytes for {n} entries: B {b:.1} bytes an entry (gate 168); build {build_secs:.1} s, {} runs of {} bytes; scratch peak {scratch_peak} bytes, T {t:.1} bytes an entry (gate 320); files {by_file:?}",
        built.runs,
        built.run_bytes
    );
    assert!(b <= 168.0, "B is {b:.1} bytes an entry");
    assert!(t <= 320.0, "T is {t:.1} bytes an entry");
    assert!(
        b <= B_FIXED,
        "the base takes {b:.1} bytes an entry, over the {B_FIXED} fixed"
    );
    assert!(
        t <= T_FIXED,
        "a build takes {t:.1} bytes an entry, over the {T_FIXED} fixed"
    );
    // Verify `kib_of` checksum `b541527989fe52f8` (SECTION-F13B 8.2 / M15, `ex.rs` rank offset +1
    // because `ex.rs` includes the root folder at rank 0).
    let check_base = build::read(&fake.store, 0, 1, true).expect("read base v3");
    let check_view = check_base.view(&fake.store).expect("view base v3");
    let mut kib_sum = 0u64;
    for rank in 0..check_view.entries() {
        let e = check_view.entry(rank);
        if e.kind != Kind::Folder {
            let r = rank + 1;
            kib_sum ^= u64::from(e.kib)
                .wrapping_mul(u64::from(r) + 1)
                .rotate_left(r % 64);
        }
    }
    let pfx = check_view.pfx().expect("valid pfx.bin");
    println!(
        "DISK_V3 terms={} pfx_entries={} stored_sets={} kib_checksum={kib_sum:016x}",
        check_view.header.terms,
        pfx.prefix_count(),
        pfx.set_count(),
    );
    assert_eq!(
        kib_sum, 0xb541_5279_89fe_52f8,
        "P0 kib_of checksum mismatch (expected ex.rs b541527989fe52f8)"
    );
    drop(check_base);

    // S9 at the list empty, at the cap, at the priority point, and empty again after a rebuild.
    install_list(&mut fake);
    let mut index = Index::open(&mut fake, 1, scope(), Bounds::FULL, vec![meta()]).expect("open");
    assert_eq!(
        index.pair(0).map(|pair| pair.0),
        Some(1),
        "the base was withdrawn"
    );
    let folders: Vec<usize> = (0..entries.len())
        .filter(|at| entries[*at].dir && *at > 0)
        .take(512)
        .collect();
    let s9 = |index: &Index, fake: &Fake, label: &str| {
        let parts = index.parts(fake).expect("the parts");
        let held = parts.base + parts.list + parts.tables + parts.scan;
        let allowed = B_FIXED * parts.base_entries as f64
            + 2.0 * parts.live as f64
            + 100.0 * parts.changed as f64
            + 8.0 * 1048576.0;
        println!(
            "S9 {label}: base {} list {} (live {}) tables {} scan {} = {held} bytes, allowed {allowed:.0}, changed {}",
            parts.base, parts.list, parts.live, parts.tables, parts.scan, parts.changed
        );
        assert!(
            held as f64 <= allowed,
            "S9 {label}: {held} over {allowed:.0}"
        );
    };
    s9(&index, &fake, "the list empty");
    let mut added = 0u32;
    for (label, target) in [
        ("at the cap", 65_536u32),
        ("at the priority point", 131_072),
    ] {
        let per = (target - added) / folders.len() as u32;
        let mut listings = Vec::new();
        for &folder in &folders {
            let mut content = live.children[folder].clone();
            for one in 0..added / folders.len() as u32 + per {
                content.push(Entry {
                    name: format!("zz added {one:05}.txt").into_bytes(),
                    kind: Kind::File,
                    hidden: false,
                    kib: 2,
                    time: 1_800_000_000,
                    key: 0,
                });
            }
            content.sort_by(|a, b| a.name.cmp(&b.name));
            content.dedup_by(|a, b| a.name == b.name);
            let mut names = Vec::new();
            let mut at = folder;
            while at != 0 {
                names.push(entries[at].name.as_bytes().to_vec());
                at = entries[at].parent;
            }
            names.reverse();
            listings.push(Listed {
                header: Header {
                    key: folder as u64 + 1,
                    parent: entries[folder].parent as u64 + 1,
                    name: entries[folder].name.as_bytes().to_vec(),
                    path: records::join_path(&names),
                    time: entries[folder].time,
                    hidden: false,
                    outcome: Outcome::Listed,
                    case_sensitive: false,
                    stamp: 0,
                },
                entries: content,
            });
        }
        for chunk in listings.chunks(64) {
            index
                .batch(
                    &mut fake,
                    vec![UnitBatch {
                        unit: 0,
                        listings: chunk.to_vec(),
                        cursor: None,
                    }],
                )
                .expect("a batch");
        }
        added = target;
        s9(&index, &fake, label);
    }
    index.start(true);
    for _ in 0..4_096 {
        if !index.wants_a_step() {
            break;
        }
        index.step(&mut fake).expect("a step");
    }
    assert!(index.settled(), "the rebuild did not install");
    s9(&index, &fake, "the list empty after the rebuild");
    let scan = index.parts(&fake).expect("the parts").scan;
    assert!(
        scan <= SCAN_ENTRY * 1024,
        "the scan array kept {scan} bytes past the switch"
    );
}

/// B and T for base v3 (F1.3b B1, SECTION-F13B 6.1): includes `terms.fst`, `post.bin`, `size.bin`
/// and `pfx.bin` with its stored sets (no `+ terms` stand-in). Measured on P0: B 145.2, T 253.0;
/// fixed to measured + 3 / + 4.
const B_FIXED: f64 = 148.5;
const T_FIXED: f64 = 257.0;

/// An empty list and `CURRENT` naming base 1 and it.
fn install_list(fake: &mut Fake) {
    let list = flashrail_index::engine::storage::list_name(0, 1, 0);
    let header = records::ListHeader {
        unit: 0,
        base: 1,
        list: 0,
        floor: 1,
        last: records::Commit::default(),
    };
    fake.store.create(&list, false).expect("a list");
    fake.store
        .write(&list, 0, &opening(&header))
        .expect("its opening");
    fake.store.flush(&list).expect("a flush");
    flashrail_index::engine::storage::install(
        &mut fake.store,
        flashrail_index::engine::storage::Current {
            unit: 0,
            base: 1,
            list: 0,
            absent_since: 0,
        },
        flashrail_index::engine::storage::Replace::Handle,
    )
    .expect("CURRENT");
}
