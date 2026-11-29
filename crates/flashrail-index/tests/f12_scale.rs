//! Card F1.2's tests at scale (design 12.1): P0's frozen entries (`FLASHRAIL_F1_ENTRIES`, the
//! folder holding `entries-c.tsv`) and synthetic bases of hundreds of thousands of entries.
//! Release, through build-slot: each is `#[ignore]`.

use std::collections::{BTreeMap, HashMap};
use std::time::Instant;

use flashrail_index::engine::build::{self, FolderContent, Live, Plan};
use flashrail_index::engine::index::{Bounds, Index, Listed, Scope, UnitBatch, UnitMeta};
use flashrail_index::engine::order;
use flashrail_index::engine::publish::SCAN_ENTRY;
use flashrail_index::engine::records::{self, Entry, Header, Kind, Outcome};
use flashrail_index::platform::fake::Fake;
use flashrail_index::platform::{MapId, Storage, StoreError};

// ------------------------------------------------------------------ P0

const NOISE: &[&str] = &[
    "node_modules", "target", ".git", "dist", "build", ".svelte-kit", "__pycache__", ".next",
    ".cargo", ".rustup", ".gradle", ".m2", "AppData", ".claude", ".venv", "venv", "vendor",
    ".pnpm-store", ".cache",
];
const SYSTEM: &[&str] = &[
    "Windows", "Program Files", "Program Files (x86)", "ProgramData", "$Recycle.Bin",
    "System Volume Information", "Recovery", "PerfLogs", "Config.Msi", "Documents and Settings",
    "inetpub", "MSOCache", "$WinREAgent", "OneDriveTemp",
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
    assert_eq!(out.len(), 1_080_766, "P0 is not the frozen entries' 1,080,766");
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
                kib: 0,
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
    fn content(&mut self, key: u64) -> Option<FolderContent> {
        Some(FolderContent {
            outcome: Outcome::Listed,
            case_sensitive: false,
            entries: self.children[key as usize - 1].clone(),
        })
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
        roots: [root].into_iter().collect(),
        demote_system: true,
        noise_version: 1,
        defaults_version: 1,
        run_bytes: 8 << 20,
        attempt: 0,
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
    let base = build::read(&fake.store, 0, 1, true).expect("the base reads");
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
    fake.store.write(&list, 0, &header.encode()).expect("its header");
    fake.store.flush(&list).expect("a flush");
    flashrail_index::engine::storage::install(
        &mut fake.store,
        flashrail_index::engine::storage::Current {
            unit: 0,
            base: 1,
            list: 0,
        },
        flashrail_index::engine::storage::Replace::Handle,
    )
    .expect("CURRENT");
}

pub fn scope() -> Scope {
    Scope {
        roots: vec!["C:\\".into()],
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
        let mut index = Index::open(&mut fake, 1, scope(), Bounds::FULL, vec![meta()]).expect("open");
        change(&mut index, &mut fake, folders, files, per);
        drop(index);
        fake.store.stop(flashrail_index::platform::fake::store::StopKind::Kill);
        fake.store.reopen();
        let began = Instant::now();
        let index = Index::open(&mut fake, 1, scope(), Bounds::FULL, vec![meta()]).expect("open");
        let took = began.elapsed().as_secs_f64();
        let shared = index.shared();
        let work = shared.borrow().anchoring;
        let with_records = index.tables(0).expect("tables").folders.len() as u64;
        let listed = index.tree(0).expect("a tree").changes.len() as u64;
        println!(
            "BENCH open_and_publish_at_the_cap changed={changed} open {took:.3} s (gate {limit} s): {}; descents {} folders with records {with_records}; order searches {} for {listed} changed entries; key searches {}",
            if took <= limit { "ok" } else { "FAIL" },
            work.descents,
            work.order_searches,
            work.key_searches
        );
        assert_eq!(listed, u64::from(changed));
        assert_eq!(index.counts.crc_bytes, 0, "the open checked the base's CRCs");
        assert_eq!(work.descents, with_records, "not one descent a folder with records");
        assert_eq!(work.order_searches, 2 * listed, "not two searches a changed entry");
    }
}

/// Private bytes hidden (S1, S2): at most 0.4 MB plus 2 a base folder, 0.25 a base entry, and 48
/// and the path a folder with records, and nothing more from 0 to 262,144 changed entries.
#[test]
#[ignore = "release, through build-slot"]
fn private_by_rate() {
    let folders = 1_024u32;
    let files = 256u32;
    let mut readings = Vec::new();
    for changed in [0u32, 65_536, 131_072, 262_144] {
        let mut fake = Fake::new(12);
        synthetic(&mut fake, folders, files);
        let mut index = Index::open(&mut fake, 1, scope(), Bounds::FULL, vec![meta()]).expect("open");
        if changed > 0 {
            change(&mut index, &mut fake, folders, files, changed / folders);
        }
        let parts = index.parts(&fake);
        let paths: u64 = index
            .tables(0)
            .expect("tables")
            .folders
            .values()
            .map(|folder| folder.header.path.len() as u64)
            .sum();
        let allowed = 400_000.0
            + 2.0 * parts.base_folders as f64
            + 0.25 * parts.base_entries as f64
            + (48 * parts.folders_with_records + paths) as f64;
        println!(
            "PRIVATE changed={changed} private {} bytes, allowed {allowed:.0} (base folders {}, base entries {}, folders with records {}); the scan array {} bytes and the tables {} bytes mapped",
            parts.private, parts.base_folders, parts.base_entries, parts.folders_with_records, parts.scan, parts.tables
        );
        assert!(
            parts.private as f64 <= allowed,
            "private {} over {allowed:.0} at {changed} changed entries",
            parts.private
        );
        readings.push(parts.private);
    }
    let grew = readings[3].saturating_sub(readings[1]);
    assert!(
        grew <= 48 * u64::from(folders),
        "private bytes grew {grew} from 65,536 to 262,144 changed entries"
    );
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
    // The terms H routes on (card F1.3) at their reference reading (f1r6 build, revision 6
    // 3.3): 42.6 bytes an entry.
    let terms = 42.6;
    let b = base_bytes as f64 / n as f64 + terms;
    let t = (scratch_peak + base_bytes) as f64 / n as f64 + terms;
    println!(
        "DISK base {base_bytes} bytes for {n} entries: {:.1} bytes an entry built, B {b:.1} with the terms; build {build_secs:.1} s, {} runs of {} bytes; scratch peak {scratch_peak} bytes, T {t:.1}; files {by_file:?}",
        base_bytes as f64 / n as f64,
        built.runs,
        built.run_bytes
    );
    assert!(b <= 168.0, "B is {b:.1} bytes an entry");
    assert!(t <= 320.0, "T is {t:.1} bytes an entry");
    let built_b = base_bytes as f64 / n as f64;
    let built_t = (scratch_peak + base_bytes) as f64 / n as f64;
    assert!(
        built_b <= B_FIXED,
        "the base takes {built_b:.1} bytes an entry, over the {B_FIXED} fixed"
    );
    assert!(
        built_t <= T_FIXED,
        "a build takes {built_t:.1} bytes an entry, over the {T_FIXED} fixed"
    );

    // S9 at the list empty, at the cap, at the priority point, and empty again after a rebuild.
    install_list(&mut fake);
    let mut index = Index::open(&mut fake, 1, scope(), Bounds::FULL, vec![meta()]).expect("open");
    let folders: Vec<usize> = (0..entries.len())
        .filter(|at| entries[*at].dir && *at > 0)
        .take(512)
        .collect();
    let s9 = |index: &Index, fake: &Fake, label: &str| {
        let parts = index.parts(fake);
        let held = parts.base + parts.list + parts.tables + parts.scan;
        let allowed = B_FIXED * parts.base_entries as f64
            + 2.0 * parts.live as f64
            + 100.0 * parts.changed as f64
            + 8.0 * 1048576.0;
        println!(
            "S9 {label}: base {} list {} (live {}) tables {} scan {} = {held} bytes, allowed {allowed:.0}, changed {}",
            parts.base, parts.list, parts.live, parts.tables, parts.scan, parts.changed
        );
        assert!(held as f64 <= allowed, "S9 {label}: {held} over {allowed:.0}");
    };
    s9(&index, &fake, "the list empty");
    let mut added = 0u32;
    for (label, target) in [("at the cap", 65_536u32), ("at the priority point", 131_072)] {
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
    for _ in 0..16 {
        if !index.wants_a_step() {
            break;
        }
        index.step(&mut fake).expect("a step");
    }
    assert!(index.settled(), "the rebuild did not install");
    s9(&index, &fake, "the list empty after the rebuild");
    let scan = index.parts(&fake).scan;
    assert!(
        scan <= SCAN_ENTRY * 1024,
        "the scan array kept {scan} bytes past the switch"
    );
}

/// B and T as F1.2's measurement fixed them (design S9, S10), on P0's frozen entries: the base's
/// files take 97.8 bytes an entry, and a build's scratch peak with the new base 201.4 (sorters
/// park their partial runs at their phase's end, which keeps the build's private peak inside
/// S5a). The terms of card F1.3 come on top at their reference reading (42.6), 140.4 and 244.0
/// against the design's 168 and 320.
const B_FIXED: f64 = 100.0;
const T_FIXED: f64 = 205.0;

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
    fake.store.write(&list, 0, &header.encode()).expect("its header");
    fake.store.flush(&list).expect("a flush");
    flashrail_index::engine::storage::install(
        &mut fake.store,
        flashrail_index::engine::storage::Current {
            unit: 0,
            base: 1,
            list: 0,
        },
        flashrail_index::engine::storage::Replace::Handle,
    )
    .expect("CURRENT");
}
