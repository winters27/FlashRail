//! Card F1.2's tests (design 12.1): the storage and what answers, on the fake platform, each
//! against its gate. The sabotage of each is a temporary edit of the engine, run once and
//! restored by copy (PROOF `## F1.2` names each and what it turned red).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use flashrail_index::engine::build;
use flashrail_index::engine::index::{Bounds, Index, Job, Listed, Scope, UnitBatch, UnitMeta};
use flashrail_index::engine::publish::Row;
use flashrail_index::engine::records::{
    self, Commit, Entry, Header, Kind, Outcome, Repl, REPL_FIXED,
};
use flashrail_index::engine::storage;
use flashrail_index::engine::tree::{ANSWERS, CURRENT, HERE};
use flashrail_index::platform::fake::store::{StopKind, WriteKind};
use flashrail_index::platform::fake::Fake;
use flashrail_index::platform::{Storage, StoreError};

pub const ROOT: u64 = 1;

/// A plain tree the tests list from: each folder's parent, name and children.
#[derive(Clone, Debug, Default)]
pub struct World {
    pub folders: BTreeMap<u64, Folder>,
    pub next: u64,
}

#[derive(Clone, Debug)]
pub struct Folder {
    pub parent: u64,
    pub name: String,
    pub children: BTreeMap<String, Entry>,
}

pub fn file(name: &str, kib: u32, time: u32) -> Entry {
    Entry {
        name: name.as_bytes().to_vec(),
        kind: Kind::File,
        hidden: false,
        kib,
        time,
        key: 0,
    }
}

impl World {
    pub fn new() -> Self {
        let mut world = World {
            folders: BTreeMap::new(),
            next: 100,
        };
        world.folders.insert(
            ROOT,
            Folder {
                parent: 0,
                name: String::new(),
                children: BTreeMap::new(),
            },
        );
        world
    }

    /// A new folder `name` in `parent`, with a key never used before.
    pub fn mkdir(&mut self, parent: u64, name: &str) -> u64 {
        self.next += 1;
        let key = self.next;
        self.folders.insert(
            key,
            Folder {
                parent,
                name: name.into(),
                children: BTreeMap::new(),
            },
        );
        self.folders
            .get_mut(&parent)
            .expect("a parent")
            .children
            .insert(
                name.into(),
                Entry {
                    name: name.as_bytes().to_vec(),
                    kind: Kind::Folder,
                    hidden: false,
                    kib: 0,
                    time: 1,
                    key,
                },
            );
        key
    }

    pub fn put(&mut self, folder: u64, entry: Entry) {
        let name = String::from_utf8(entry.name.clone()).expect("a name");
        self.folders
            .get_mut(&folder)
            .expect("a folder")
            .children
            .insert(name, entry);
    }

    pub fn remove(&mut self, folder: u64, name: &str) -> Option<Entry> {
        self.folders.get_mut(&folder)?.children.remove(name)
    }

    /// Removes a folder and everything below it.
    pub fn rmdir(&mut self, key: u64) {
        let Some(folder) = self.folders.remove(&key) else {
            return;
        };
        if let Some(parent) = self.folders.get_mut(&folder.parent) {
            parent.children.remove(&folder.name);
        }
        let below: Vec<u64> = folder
            .children
            .values()
            .filter(|entry| entry.kind == Kind::Folder)
            .map(|entry| entry.key)
            .collect();
        for child in below {
            self.rmdir(child);
        }
    }

    /// Moves a folder under `to` as `name`.
    pub fn mv(&mut self, key: u64, to: u64, name: &str) {
        let (from, old) = {
            let folder = &self.folders[&key];
            (folder.parent, folder.name.clone())
        };
        let mut entry = self
            .folders
            .get_mut(&from)
            .expect("a parent")
            .children
            .remove(&old)
            .expect("its entry");
        entry.name = name.as_bytes().to_vec();
        self.folders
            .get_mut(&to)
            .expect("a parent")
            .children
            .insert(name.into(), entry);
        let folder = self.folders.get_mut(&key).expect("a folder");
        folder.parent = to;
        folder.name = name.into();
    }

    pub fn path(&self, key: u64) -> Vec<Vec<u8>> {
        let mut names = Vec::new();
        let mut at = key;
        while at != ROOT {
            let folder = &self.folders[&at];
            names.push(folder.name.as_bytes().to_vec());
            at = folder.parent;
        }
        names.reverse();
        names
    }

    /// A folder's listing, as a follower hands it.
    pub fn listing(&self, key: u64) -> Listed {
        let folder = &self.folders[&key];
        let mut entries: Vec<Entry> = folder.children.values().cloned().collect();
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Listed {
            header: Header {
                key,
                parent: folder.parent,
                name: folder.name.as_bytes().to_vec(),
                path: records::join_path(&self.path(key)),
                time: 0,
                hidden: false,
                outcome: Outcome::Listed,
                case_sensitive: false,
                stamp: 0,
            },
            entries,
        }
    }

    /// Every folder's listing.
    pub fn all(&self) -> Vec<Listed> {
        self.folders.keys().map(|key| self.listing(*key)).collect()
    }

    /// Every row the tree answers below `C:\`.
    pub fn rows(&self) -> Vec<Row> {
        let mut out = Vec::new();
        let mut stack = vec![(ROOT, "C:".to_string())];
        while let Some((key, path)) = stack.pop() {
            for entry in self.folders[&key].children.values() {
                let name = String::from_utf8(entry.name.clone()).expect("a name");
                let at = format!("{path}\\{name}");
                out.push(Row {
                    unit: 0,
                    path: at.clone(),
                    is_dir: entry.kind == Kind::Folder,
                    kib: entry.kib,
                    time: entry.time,
                    demoted: false,
                });
                if entry.kind == Kind::Folder {
                    stack.push((entry.key, at));
                }
            }
        }
        out.sort();
        out
    }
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
        root: ROOT,
        present: true,
        time_bias: 0,
    }
}

pub fn small_bounds() -> Bounds {
    Bounds {
        growth: 4096,
        ..Bounds::FULL
    }
}

pub fn open(fake: &mut Fake, owner: u32) -> Result<Index, StoreError> {
    Index::open(fake, owner, scope(), small_bounds(), vec![meta()])
}

/// An index whose list is grown by exactly what it holds, so a full disk refuses its next append:
/// a full disk refuses only what grows a file.
pub fn open_tight(fake: &mut Fake, owner: u32) -> Result<Index, StoreError> {
    let bounds = Bounds {
        growth: 1,
        ..small_bounds()
    };
    Index::open(fake, owner, scope(), bounds, vec![meta()])
}

pub fn batch(
    index: &mut Index,
    fake: &mut Fake,
    listings: Vec<Listed>,
) -> Result<bool, StoreError> {
    index.batch(
        fake,
        vec![UnitBatch {
            unit: 0,
            listings,
            cursor: None,
        }],
    )
}

pub fn rows(index: &Index, fake: &Fake) -> Vec<Row> {
    index
        .search()
        .rows(&fake.store)
        .map(|rows| rows.to_vec())
        .unwrap_or_default()
}

/// Runs the index's job to its end, a step at a time.
pub fn finish_job(index: &mut Index, fake: &mut Fake) {
    for _ in 0..64 {
        if !index.wants_a_step() {
            break;
        }
        index.step(fake).expect("a job step");
    }
}

/// A rebuild run to its install: everything in the list folds into a new base.
pub fn rebuild(index: &mut Index, fake: &mut Fake) {
    index.start(true);
    finish_job(index, fake);
    assert!(
        index.settled(),
        "the rebuild did not install: {:?}",
        index.job()
    );
}

/// A world of `folders` folders of `files` files each under the root, listed and rebuilt into a
/// base.
pub fn based(fake: &mut Fake, folders: u32, files: u32) -> (Index, World) {
    let mut world = World::new();
    for at in 0..folders {
        let key = world.mkdir(ROOT, &format!("D{at:03}"));
        for one in 0..files {
            world.put(
                key,
                file(&format!("f{one:05}.txt"), 1 + one % 7, 1000 + one),
            );
        }
    }
    let mut index = open(fake, 1).expect("open");
    batch(&mut index, fake, world.all()).expect("the first batch");
    rebuild(&mut index, fake);
    (index, world)
}

/// The list's writes and flushes (S15, S20): a table's file is scratch.
fn writes_since(fake: &Fake, from: usize) -> (usize, usize) {
    let count = |kind: WriteKind| {
        fake.store.log[from..]
            .iter()
            .filter(|logged| logged.kind == kind && logged.file.contains("\\changes-"))
            .count()
    };
    (count(WriteKind::Write), count(WriteKind::Flush))
}

/// The writer's tables' mappings, and the scan array's.
fn table_maps(index: &Index) -> usize {
    let scan = index.shared().read().unwrap().scan.maps_held();
    index.tables(0).map_or(0, |tables| tables.maps_held()) + scan
}

// ------------------------------------------------------------------ the tests

/// A folder no listing of its own has placed yet, held both by an old listing of one parent (that
/// parent busy, its listing not redone) and by a newer listing of another, answers once, in the
/// newer one (seed 194 of `index_equals_model_real_long`).
#[test]
fn a_folder_placed_nowhere_answers_once() {
    let mut fake = Fake::new(13);
    let mut world = World::new();
    let a = world.mkdir(ROOT, "A");
    let b = world.mkdir(ROOT, "B");
    let x = world.mkdir(a, "X");
    let mut index = open(&mut fake, 1).expect("open");
    let listings = vec![world.listing(ROOT), world.listing(a), world.listing(b)];
    batch(&mut index, &mut fake, listings).expect("a batch");
    world.mv(x, b, "X");
    batch(&mut index, &mut fake, vec![world.listing(b)]).expect("a batch");
    let found: Vec<String> = rows(&index, &fake)
        .into_iter()
        .filter(|row| row.name() == "X")
        .map(|row| row.path)
        .collect();
    assert_eq!(
        found,
        vec!["C:\\B\\X".to_string()],
        "the folder answers at {found:?}"
    );
}

/// The publish's list mapping shows the list its pair names up to the last `COMMIT`, and no
/// mapping the publish no longer names is held.
fn assert_the_list_is_mapped(index: &Index, fake: &Fake, what: &str) {
    let (n, k, end) = index.pair(0).expect("a pair");
    let end = end as usize;
    let shared = index.shared();
    let shared = shared.read().unwrap();
    let maps = &shared.mapped.as_ref().expect("a publish").units[0].maps;
    let mapped = *maps.last().expect("the list's mapping");
    let shown = fake.store.view(mapped).expect("the list's mapping reads");
    let list = fake
        .store
        .bytes(&storage::list_name(0, n, k))
        .expect("the list");
    assert!(
        shown.len() >= end,
        "{what}: the list's mapping shows {} bytes, its last COMMIT ends at {end}",
        shown.len()
    );
    assert!(
        shown[..end] == list[..end],
        "{what}: the publish names another list's mapping"
    );
    assert_eq!(
        fake.store.maps_held(),
        maps.len() + table_maps(index),
        "{what}: a mapping the publish no longer names is held"
    );
}

/// The list grows in steps while the search side maps it, and a mapping covers only the length
/// it was made at: after every batch, after the switch to a new pair and after a rewrite, the
/// publish names a mapping of the list its pair names that reaches the last `COMMIT`, and no
/// mapping the publish no longer names is held.
#[test]
fn the_list_is_mapped_again_past_each_growth() {
    let mut fake = Fake::new(15);
    let mut world = World::new();
    let folder = world.mkdir(ROOT, "D");
    let mut index = open(&mut fake, 1).expect("open");
    let list = storage::list_name(0, 0, 0);
    let mut grown = 0u32;
    let mut length = 0usize;
    for at in 0..300u32 {
        let name = format!("a file with a name of some length {at:05}.txt");
        world.put(folder, file(&name, 1, at));
        let listings = vec![world.listing(ROOT), world.listing(folder)];
        batch(&mut index, &mut fake, listings).expect("a batch");
        assert_the_list_is_mapped(&index, &fake, &format!("batch {at}"));
        let now = fake.store.bytes(&list).map_or(0, <[u8]>::len);
        if now > length {
            grown += 1;
            length = now;
        }
    }
    assert!(grown >= 3, "the list grew {grown} times");
    // The first base, due since the first batch: a switch to a new pair, with a shorter list.
    finish_job(&mut index, &mut fake);
    assert!(
        index.settled(),
        "the rebuild did not install: {:?}",
        index.job()
    );
    assert_the_list_is_mapped(&index, &fake, "after the switch");
    for at in 300..310u32 {
        world.put(
            folder,
            file(&format!("after the switch {at:05}.txt"), 1, at),
        );
        batch(&mut index, &mut fake, vec![world.listing(folder)]).expect("a batch");
        assert_the_list_is_mapped(&index, &fake, &format!("batch {at} after the switch"));
    }
    index.start(false);
    finish_job(&mut index, &mut fake);
    assert!(
        index.settled(),
        "the rewrite did not install: {:?}",
        index.job()
    );
    assert_the_list_is_mapped(&index, &fake, "after the rewrite");
}

/// A unit whose files were all deleted rebuilds into a base of its root alone: its key scratch
/// is empty and is never mapped, as Windows maps no file of length 0.
#[test]
fn a_rebuild_of_an_emptied_unit_installs() {
    let mut fake = Fake::new(27);
    let (mut index, mut world) = based(&mut fake, 1, 2);
    let folder = *world.folders.keys().nth(1).expect("a folder");
    world.rmdir(folder);
    batch(&mut index, &mut fake, vec![world.listing(ROOT)]).expect("a batch");
    index.start(true);
    for _ in 0..16 {
        if index.settled() {
            break;
        }
        assert_eq!(
            index.step(&mut fake),
            Ok(()),
            "the rebuild of an emptied unit failed"
        );
    }
    assert!(
        index.settled(),
        "the rebuild did not install: {:?}",
        index.job()
    );
    assert_eq!(
        index.pair(0).expect("a pair").0,
        2,
        "the new base is not installed"
    );
    assert!(
        rows(&index, &fake).is_empty(),
        "rows answer from an emptied unit"
    );
}

/// A folder listed before a rebuild's snapshot that the tree does not place at the snapshot (its
/// parent's listing left it out for a while) is in neither the new base nor the tail, and it
/// leaves the known set with them, so a follower lists it again when a parent's listing places it
/// and its files answer (seed 188 of `index_equals_model_real_long`). Kept known with its content
/// gone, nothing would list it again.
#[test]
fn unplaced_folder_leaves_the_known_set_at_a_rebuild() {
    let mut fake = Fake::new(12);
    let mut world = World::new();
    let wide = world.mkdir(ROOT, "Wide");
    world.put(wide, file("w0.dat", 1, 5));
    world.put(wide, file("w1.dat", 2, 5));
    let mut index = open(&mut fake, 1).expect("open");
    batch(&mut index, &mut fake, world.all()).expect("a batch");
    let entry = world.remove(ROOT, "Wide").expect("its entry");
    batch(&mut index, &mut fake, vec![world.listing(ROOT)]).expect("a batch");
    rebuild(&mut index, &mut fake);
    assert!(
        !index
            .tables(0)
            .expect("tables")
            .read(&fake.store)
            .expect("a read")
            .known(wide),
        "the rebuild dropped the folder's content and kept it known"
    );
    world.put(ROOT, entry);
    // As a follower does: the parent's listing, and each folder in it the index does not know.
    let mut listings = vec![world.listing(ROOT)];
    if !index
        .tables(0)
        .expect("tables")
        .read(&fake.store)
        .expect("a read")
        .known(wide)
    {
        listings.push(world.listing(wide));
    }
    batch(&mut index, &mut fake, listings).expect("a batch");
    assert_eq!(
        rows(&index, &fake),
        world.rows(),
        "the folder's files are lost"
    );
}

/// The build's scratch files still named in the store.
fn scratch_of(fake: &Fake) -> Vec<String> {
    fake.store
        .files()
        .into_iter()
        .filter(|file| file.contains("\\build-"))
        .collect()
}

/// The mappings the last publish names: every mapping the index holds between jobs.
fn published_maps(index: &Index) -> usize {
    index
        .shared()
        .read()
        .unwrap()
        .mapped
        .as_ref()
        .map_or(0, |value| {
            value.units.iter().map(|unit| unit.maps.len()).sum()
        })
}

/// A rebuild whose k-th write fails, for every k (runs of 4,096 bytes, so its sorts spill to
/// scratch): the failed step leaves no scratch file of the build and holds none of its
/// mappings, and the retry at a wake that happens anyway installs the base.
#[test]
fn a_failed_build_leaves_no_scratch_and_a_retry_installs() {
    let mut world = World::new();
    for at in 0..8u32 {
        let key = world.mkdir(ROOT, &format!("D{at:03}"));
        for one in 0..40u32 {
            let name = format!("a name long enough {one:05}.txt");
            world.put(key, file(&name, 1 + one % 7, 1000 + one));
        }
    }
    let bounds = Bounds {
        growth: 4096,
        run_bytes: 4096,
        ..Bounds::FULL
    };
    let mut with_mapped_runs = 0u32;
    for k in 0u32.. {
        let mut fake = Fake::new(14);
        let mut index = Index::open(&mut fake, 1, scope(), bounds, vec![meta()]).expect("open");
        batch(&mut index, &mut fake, world.all()).expect("the first batch");
        index.start(true);
        let from = fake.store.log.len();
        fake.store.fail_write = Some(k);
        for _ in 0..64 {
            if !index.wants_a_step() {
                break;
            }
            let Err(error) = index.step(&mut fake) else {
                continue;
            };
            assert_eq!(
                error,
                StoreError::Full,
                "write {k}: the step failed with {error:?}"
            );
            // A rank run was made and the rank merge had begun writing `nodes.bin`: the
            // failure came while runs were mapped.
            let log = &fake.store.log[from..];
            let ran = log
                .iter()
                .any(|logged| logged.file.contains("-rank-") && logged.file.ends_with(".tmp"));
            let merging = log
                .iter()
                .any(|logged| logged.file.ends_with("\\nodes.bin"));
            if ran && merging {
                with_mapped_runs += 1;
            }
            let left = scratch_of(&fake);
            assert!(left.is_empty(), "write {k}: the failed build left {left:?}");
            // Past its read-back the new base is mapped for its switch: its files but the empty.
            let switching = matches!(
                index.job(),
                Some(flashrail_index::engine::index::Job::Rebuild { step: 4, .. })
            );
            let new = build::files_of(0, 1)
                .into_iter()
                .filter(|name| switching && !name.ends_with("header.bin"))
                .filter(|name| {
                    fake.store
                        .bytes(name)
                        .is_some_and(|bytes| !bytes.is_empty())
                })
                .count();
            assert_eq!(
                fake.store.maps_held(),
                published_maps(&index) + table_maps(&index) + new,
                "write {k}: the failed build holds its mappings"
            );
            // A build the store refused waits; a later step is tried at the next wake.
            fake.clock.advance(60 * 60 * 1_000);
            index.retry(&mut fake).expect("a retry");
        }
        if fake.store.fail_write.is_some() {
            // The job made fewer than k + 1 writes: every one of them has failed once.
            break;
        }
        assert!(
            index.settled(),
            "write {k}: the rebuild did not install: {:?}",
            index.job()
        );
        assert_eq!(
            index.pair(0).expect("a pair").0,
            1,
            "write {k}: base 1 is not installed"
        );
        assert!(
            scratch_of(&fake).is_empty(),
            "write {k}: scratch left after the install"
        );
        assert_eq!(rows(&index, &fake), world.rows(), "write {k}");
    }
    assert!(
        with_mapped_runs >= 10,
        "only {with_mapped_runs} failures came while the build's runs were mapped"
    );
}

/// An equal re-list appends nothing (S15, S20): 0 bytes, 0 writes, 0 flushes, with the list
/// empty and with records in it.
#[test]
fn equal_relist_appends_nothing() {
    let mut fake = Fake::new(1);
    let (mut index, mut world) = based(&mut fake, 3, 5);
    for round in 0..2 {
        let before = fake.store.log.len();
        let end = index.pair(0).expect("a pair").2;
        assert!(!batch(&mut index, &mut fake, world.all()).expect("a batch"));
        assert_eq!(
            writes_since(&fake, before),
            (0, 0),
            "round {round}: an equal re-list wrote"
        );
        assert_eq!(
            index.pair(0).expect("a pair").2,
            end,
            "round {round}: bytes appended"
        );
        assert_eq!(rows(&index, &fake), world.rows());
        // Records in the list: an equal re-list over them is equal too.
        let folder = *world.folders.keys().nth(1).expect("a folder");
        world.put(folder, file("new.txt", 3, 77));
        batch(&mut index, &mut fake, world.all()).expect("a batch");
    }
}

/// An installed base opens on its lengths and its header's CRC alone: its files' CRCs were
/// checked once, when its rebuild read it back, and no open checks them again (design 3.3).
#[test]
fn an_installed_base_opens_without_a_crc_pass() {
    let mut fake = Fake::new(16);
    let (index, world) = based(&mut fake, 3, 4);
    assert!(index.counts.crc_bytes > 0, "the rebuild checked nothing");
    drop(index);
    fake.store.stop(StopKind::Kill);
    fake.store.reopen();
    let index = open(&mut fake, 1).expect("open");
    assert_eq!(
        index.counts.crc_bytes, 0,
        "the open checked the base's CRCs"
    );
    assert_eq!(rows(&index, &fake), world.rows());
}

/// A base `CURRENT` names whose decode panics at open (every folder's own entry points past the
/// entries) is withdrawn as a corrupt one is: the open answers, the pair is deleted, and the
/// unit starts again empty.
#[test]
fn a_corrupt_installed_base_is_withdrawn_at_open() {
    let mut fake = Fake::new(17);
    let (index, _) = based(&mut fake, 3, 4);
    let n = index.pair(0).expect("a pair").0;
    drop(index);
    fake.store.stop(StopKind::Kill);
    fake.store.reopen();
    let fents = flashrail_index::engine::base::file_name(0, n, "fents.bin");
    let length = fake.store.bytes(&fents).map_or(0, <[u8]>::len);
    fake.store
        .write(&fents, 0, &vec![0xEEu8; length])
        .expect("the corruption");
    let opened = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| open(&mut fake, 1)));
    assert!(opened.is_ok(), "the open panicked on a corrupt base");
    let index = opened.expect("no panic").expect("open");
    assert!(
        !fake.store.exists(&storage::current_name(0)),
        "the corrupt pair is still named"
    );
    assert!(rows(&index, &fake).is_empty(), "a corrupt base answers");
}

/// One changed file in a base folder appends one `REPL` of exactly 56 bytes plus the folder's
/// name, its path and the changed child's entry, one `COMMIT` and one flush (S20, round 7
/// design m10).
#[test]
fn one_change_one_repl() {
    let mut fake = Fake::new(2);
    let (mut index, mut world) = based(&mut fake, 3, 5);
    let folder = *world.folders.keys().nth(2).expect("a folder");
    let changed = file("f00003.txt", 9, 4242);
    world.put(folder, changed.clone());
    let before = fake.store.log.len();
    let end = index.pair(0).expect("a pair").2;
    assert!(batch(&mut index, &mut fake, world.all()).expect("a batch"));
    let (writes, flushes) = writes_since(&fake, before);
    let appended = index.pair(0).expect("a pair").2 - end;
    let commit = Commit::default().encode().len() as u64;
    let header = world.listing(folder).header;
    let want = REPL_FIXED + header.name.len() + header.path.len() + changed.encoded_len();
    println!(
        "ONE_CHANGE appended {appended} bytes: a REPL of {} and a COMMIT of {commit}; {writes} writes, {flushes} flush",
        appended - commit
    );
    assert_eq!(
        appended - commit,
        want as u64,
        "the REPL is not 56 bytes plus its parts"
    );
    assert_eq!((writes, flushes), (2, 1), "one REPL, one COMMIT, one flush");
    assert_eq!(rows(&index, &fake), world.rows());
}

/// A folder placed with no usable content at a rebuild's snapshot (its record was listed at the
/// path it had before its parent was renamed) is written by the merge as `unlisted`, and after
/// the switch the tree still says it is unlisted, so its deep re-list goes on; that re-list makes
/// its files answer at its new path (design 6.1).
#[test]
fn a_folder_the_merge_wrote_unlisted_stays_unlisted_after_the_switch() {
    let mut fake = Fake::new(18);
    let mut world = World::new();
    let d = world.mkdir(ROOT, "D");
    let f = world.mkdir(d, "F");
    world.put(f, file("f1", 1, 1));
    let mut index = open(&mut fake, 1).expect("open");
    batch(&mut index, &mut fake, world.all()).expect("a batch");
    rebuild(&mut index, &mut fake);
    world.put(f, file("f2", 1, 2));
    batch(&mut index, &mut fake, vec![world.listing(f)]).expect("a batch");
    world.mv(d, ROOT, "E");
    batch(
        &mut index,
        &mut fake,
        vec![world.listing(ROOT), world.listing(d)],
    )
    .expect("a batch");
    let tree = index.tree(0).expect("a tree");
    assert!(
        tree.owed.contains(&f),
        "the folder is not unlisted before the switch"
    );
    rebuild(&mut index, &mut fake);
    let tree = index.tree(0).expect("a tree");
    assert!(
        tree.owed.contains(&f),
        "the folder the merge wrote unlisted is not unlisted after the switch"
    );
    batch(&mut index, &mut fake, vec![world.listing(f)]).expect("its deep re-list");
    assert_eq!(rows(&index, &fake), world.rows());
}

/// One file into a 71,172-entry folder (P0's widest; round 7 design M10): the record's body is
/// under 1 KB and holds 1 changed entry, the publish anchors 1 entry, and the merge of the
/// listing with the content takes at most 71,173 steps.
#[test]
fn wide_folder_edit_appends_the_change() {
    let mut fake = Fake::new(3);
    let (mut index, mut world) = based(&mut fake, 1, 71_172);
    let wide = *world.folders.keys().nth(1).expect("the wide folder");
    world.put(wide, file("new one.txt", 5, 99));
    let end = index.pair(0).expect("a pair").2;
    let steps = index.counts.merge_steps;
    let anchored = index.shared().read().unwrap().anchoring.anchored;
    let listing = world.listing(wide);
    assert!(batch(&mut index, &mut fake, vec![listing]).expect("a batch"));
    let appended = index.pair(0).expect("a pair").2 - end;
    let body = appended - Commit::default().encode().len() as u64;
    let merged = index.counts.merge_steps - steps;
    let anchors = index.shared().read().unwrap().anchoring.anchored - anchored;
    let changed = index
        .shared()
        .read()
        .unwrap()
        .changed_in(&fake.store, 0, wide);
    println!(
        "WIDE_FOLDER record {body} bytes, changed entries {changed}, anchored {anchors}, merge steps {merged}"
    );
    assert!(body < 1024, "the record is {body} bytes");
    assert_eq!(changed, 1);
    assert_eq!(anchors, 1);
    assert!(merged <= 71_173, "the merge took {merged} steps");
}

/// Makes and removes `count` folders with a file each inside `folder`, a batch for each, and
/// answers their keys.
fn churn(
    index: &mut Index,
    fake: &mut Fake,
    world: &mut World,
    folder: u64,
    count: u32,
    from: u32,
) -> Vec<u64> {
    let mut keys = Vec::new();
    for at in from..from + count {
        let made = world.mkdir(folder, &format!("T{at:04}"));
        world.put(made, file("x.dat", 1, 1));
        let listings = vec![world.listing(folder), world.listing(made)];
        batch(index, fake, listings).expect("a batch");
        world.rmdir(made);
        batch(index, fake, vec![world.listing(folder)]).expect("a batch");
        keys.push(made);
    }
    keys
}

/// The tally the app reads at every wake, taken from memory alone, gives the entries and private
/// bytes the full readout of the parts does, before a change tail, along one, and after the
/// rewrite that folds it.
#[test]
fn the_tally_equals_the_parts_it_stands_for() {
    let mut fake = Fake::new(23);
    let (mut index, mut world) = based(&mut fake, 3, 4);
    let folder = *world.folders.keys().nth(1).expect("a folder");
    let same = |index: &Index, fake: &Fake, when: &str| {
        let parts = index.parts(fake).expect("the parts");
        let tally = index.tally();
        assert_eq!(
            (tally.entries, tally.private),
            (parts.base_entries + parts.changed, parts.private),
            "{when}"
        );
        assert!(tally.entries > 0, "{when}: no entries counted");
    };
    same(&index, &fake, "the base alone");
    churn(&mut index, &mut fake, &mut world, folder, 40, 0);
    let made = world.mkdir(folder, "kept");
    world.put(made, file("y.dat", 1, 1));
    batch(
        &mut index,
        &mut fake,
        vec![world.listing(folder), world.listing(made)],
    )
    .expect("a batch");
    assert!(
        index.parts(&fake).expect("the parts").changed > 0,
        "nothing changed"
    );
    same(&index, &fake, "along a change tail");
    index.start(false);
    finish_job(&mut index, &mut fake);
    same(&index, &fake, "after the rewrite");
}

/// While the launcher shows, the churn that makes a rewrite due asks none, so no wake walks every
/// folder with records for its live bytes; the first wake after the hide asks it.
#[test]
fn a_rewrite_is_asked_once_the_launcher_hides() {
    let mut fake = Fake::new(29);
    let mut world = World::new();
    let folder = world.mkdir(ROOT, "D000");
    for one in 0..4 {
        world.put(folder, file(&format!("f{one:05}.txt"), 1, 1000 + one));
    }
    let bounds = Bounds {
        rewrite_floor: 1,
        ..small_bounds()
    };
    let mut index = Index::open(&mut fake, 1, scope(), bounds, vec![meta()]).expect("open");
    batch(&mut index, &mut fake, world.all()).expect("the first batch");
    rebuild(&mut index, &mut fake);
    index.show();
    churn(&mut index, &mut fake, &mut world, folder, 40, 0);
    index.retry(&mut fake).expect("a wake");
    assert!(
        !matches!(index.job(), Some(Job::Rewrite { .. })),
        "a rewrite was asked while the launcher showed"
    );
    index.hide();
    index.retry(&mut fake).expect("a wake");
    assert!(
        matches!(index.job(), Some(Job::Rewrite { .. })),
        "the hide's first wake asked no rewrite: {:?}",
        index.job()
    );
}

/// Folders made and removed inside an indexed folder (an archive extracted and deleted) never
/// count in the list's live bytes, leave the writer's tables at the next rewrite, and those made
/// and removed while a rebuild runs leave at its switch: the live bytes, the folders with
/// records and the content stamps come back to their figures before, and none of the removed
/// folders is known (design 4.1, D219 (c)).
#[test]
fn created_and_removed_folders_leave_with_the_next_rewrite() {
    let mut fake = Fake::new(19);
    let (mut index, mut world) = based(&mut fake, 3, 4);
    let folder = *world.folders.keys().nth(1).expect("a folder");
    let before = index.parts(&fake).expect("the parts");
    let stamps = index.tables(0).expect("tables").stamped();
    let gone = churn(&mut index, &mut fake, &mut world, folder, 1_000, 0);
    assert!(
        index.tables(0).expect("tables").records() >= 1_000,
        "the churn left no records to drop"
    );
    assert_eq!(
        index.parts(&fake).expect("the parts").live,
        before.live,
        "the live bytes count folders the tree no longer reaches"
    );
    index.start(false);
    finish_job(&mut index, &mut fake);
    assert!(
        index.settled(),
        "the rewrite did not install: {:?}",
        index.job()
    );
    let after = index.parts(&fake).expect("the parts");
    assert_eq!(
        (after.live, after.folders_with_records),
        (before.live, before.folders_with_records),
        "the rewrite kept folders the tree no longer reaches"
    );
    let tables = index.tables(0).expect("tables");
    // The base's switch kept none of the crawl's stamps; the churned folder keeps its newest
    // listing's, newer than the floor, so an older listing of it is still refused.
    assert_eq!(stamps, 0, "the base's switch kept the crawl's stamps");
    assert_eq!(tables.stamped(), 1, "the rewrite kept their stamps");
    assert!(
        gone.iter()
            .all(|key| !tables.read(&fake.store).expect("a read").known(*key)),
        "a removed folder is still known"
    );
    assert_eq!(rows(&index, &fake), world.rows());
    // The same while a rebuild runs: made and removed after its snapshot.
    index.start(true);
    index.step(&mut fake).expect("the merge");
    let gone = churn(&mut index, &mut fake, &mut world, folder, 100, 1_000);
    finish_job(&mut index, &mut fake);
    assert!(
        index.settled(),
        "the rebuild did not install: {:?}",
        index.job()
    );
    let tables = index.tables(0).expect("tables");
    assert!(
        gone.iter()
            .all(|key| !tables.read(&fake.store).expect("a read").known(*key)),
        "the switch carried a removed folder"
    );
    let kept: Vec<u64> = tables
        .read(&fake.store)
        .expect("a read")
        .folders
        .keys()
        .collect();
    assert!(
        kept.iter().all(|key| *key == folder),
        "the switch carried records of {kept:?}"
    );
    assert_eq!(rows(&index, &fake), world.rows());
}

/// A rewrite writes each folder's newest record again with that record's start stamp; the
/// folder's content stamp stays the newer one an equal listing after it set, so a listing that
/// started between the two is still dropped after the rewrite (design 4.1).
#[test]
fn a_rewrite_keeps_the_newest_content_stamp() {
    let mut fake = Fake::new(20);
    let (mut index, mut world) = based(&mut fake, 2, 3);
    let folder = *world.folders.keys().nth(1).expect("a folder");
    let first = index.take_stamp(0);
    let between = index.take_stamp(0);
    let newest = index.take_stamp(0);
    world.put(folder, file("new.txt", 2, 20));
    let mut listed = world.listing(folder);
    listed.header.stamp = first;
    assert!(batch(&mut index, &mut fake, vec![listed.clone()]).expect("a batch"));
    listed.header.stamp = newest;
    assert!(!batch(&mut index, &mut fake, vec![listed.clone()]).expect("an equal listing"));
    index.start(false);
    finish_job(&mut index, &mut fake);
    assert!(
        index.settled(),
        "the rewrite did not install: {:?}",
        index.job()
    );
    let mut stale = listed;
    stale.header.stamp = between;
    stale.entries.retain(|entry| entry.name != b"new.txt");
    assert!(
        !batch(&mut index, &mut fake, vec![stale]).expect("a stale listing"),
        "a listing older than the folder's content was appended after the rewrite"
    );
    assert_eq!(rows(&index, &fake), world.rows());
}

/// A folder placed nowhere held by two listings answers once, in the newer, also after a rewrite
/// writes the two holders again in key order with the older holder last.
#[test]
fn a_folder_placed_nowhere_answers_once_after_a_rewrite() {
    let mut fake = Fake::new(21);
    let mut world = World::new();
    let b = world.mkdir(ROOT, "B");
    let a = world.mkdir(ROOT, "A");
    let mut index = open(&mut fake, 1).expect("open");
    batch(&mut index, &mut fake, world.all()).expect("a batch");
    rebuild(&mut index, &mut fake);
    let x = world.mkdir(a, "X");
    batch(&mut index, &mut fake, vec![world.listing(a)]).expect("a batch");
    world.mv(x, b, "X");
    batch(&mut index, &mut fake, vec![world.listing(b)]).expect("a batch");
    index.start(false);
    finish_job(&mut index, &mut fake);
    assert!(
        index.settled(),
        "the rewrite did not install: {:?}",
        index.job()
    );
    let found: Vec<String> = rows(&index, &fake)
        .into_iter()
        .filter(|row| row.name() == "X")
        .map(|row| row.path)
        .collect();
    assert_eq!(
        found,
        vec!["C:\\B\\X".to_string()],
        "after the rewrite the folder answers at {found:?}"
    );
}

/// A folder moved while its old and its new parent are both busy says where it is now, and its
/// old parent, with no record, still lists it: it is unlisted, so a rewrite keeps its record and
/// its old files never answer at its old place.
#[test]
fn a_moved_folder_its_old_parent_lists_keeps_its_record_at_a_rewrite() {
    let mut fake = Fake::new(22);
    let mut world = World::new();
    let p = world.mkdir(ROOT, "P");
    let q = world.mkdir(ROOT, "Q");
    let f = world.mkdir(p, "F");
    world.put(f, file("f1", 1, 1));
    let mut index = open(&mut fake, 1).expect("open");
    batch(&mut index, &mut fake, world.all()).expect("a batch");
    rebuild(&mut index, &mut fake);
    world.put(f, file("f2", 1, 2));
    batch(&mut index, &mut fake, vec![world.listing(f)]).expect("a batch");
    // P and Q are busy: only F lists, and says it is in Q now.
    world.mv(f, q, "F");
    batch(&mut index, &mut fake, vec![world.listing(f)]).expect("a batch");
    let tree = index.tree(0).expect("a tree");
    assert!(tree.owed.contains(&f), "the moved folder is not unlisted");
    index.start(false);
    finish_job(&mut index, &mut fake);
    assert!(
        index.settled(),
        "the rewrite did not install: {:?}",
        index.job()
    );
    assert!(
        index
            .tables(0)
            .expect("tables")
            .read(&fake.store)
            .expect("a read")
            .folders
            .contains_key(&f),
        "the rewrite dropped the moved folder's record"
    );
    let under: Vec<Row> = rows(&index, &fake)
        .into_iter()
        .filter(|row| row.path.starts_with("C:\\P\\F\\"))
        .collect();
    assert!(
        under.is_empty(),
        "the moved folder's old files answer at its old place: {under:?}"
    );
}

/// A base folder that left the tree (moved into a busy folder, its old parent listed without
/// it) keeps an `unlisted` marker at a rewrite: when it comes back to its base place, none of
/// its base copy answers (`b`, deleted since the base), it is unlisted, and its next listing
/// makes it answer as the disk holds it (design 4.2, 6.1).
#[test]
fn a_base_folder_that_left_the_tree_answers_none_of_its_base_copy_when_it_comes_back() {
    let mut fake = Fake::new(26);
    let mut world = World::new();
    let p = world.mkdir(ROOT, "P");
    let q = world.mkdir(ROOT, "Q");
    let x = world.mkdir(p, "X");
    world.put(x, file("a", 1, 1));
    world.put(x, file("b", 1, 1));
    let mut index = open(&mut fake, 1).expect("open");
    batch(&mut index, &mut fake, world.all()).expect("a batch");
    rebuild(&mut index, &mut fake);
    world.remove(x, "b");
    batch(&mut index, &mut fake, vec![world.listing(x)]).expect("a batch");
    // Q is busy: X says it is in Q now, and P lists without it.
    world.mv(x, q, "X");
    batch(
        &mut index,
        &mut fake,
        vec![world.listing(x), world.listing(p)],
    )
    .expect("a batch");
    index.start(false);
    finish_job(&mut index, &mut fake);
    assert!(
        index.settled(),
        "the rewrite did not install: {:?}",
        index.job()
    );
    // X is busy: it is back in P, and only P lists.
    world.mv(x, p, "X");
    batch(&mut index, &mut fake, vec![world.listing(p)]).expect("a batch");
    let back: Vec<Row> = rows(&index, &fake)
        .into_iter()
        .filter(|row| row.path.starts_with("C:\\P\\X\\b"))
        .collect();
    assert!(
        back.is_empty(),
        "the base copy answers at C:\\P\\X\\b: {back:?}"
    );
    let tree = index.tree(0).expect("a tree");
    assert!(
        tree.owed.contains(&x),
        "the folder that came back is not unlisted"
    );
    batch(&mut index, &mut fake, vec![world.listing(x)]).expect("its deep re-list");
    assert_eq!(rows(&index, &fake), world.rows());
}

/// A folder deleted and made again under the same name is a new folder, and so is a swap of
/// two names (round 7 design M1): none of the old files answers.
#[test]
fn recreated_folder_is_new() {
    let mut fake = Fake::new(4);
    let mut world = World::new();
    let a = world.mkdir(ROOT, "A");
    world.put(a, file("a1", 1, 1));
    world.put(a, file("a2", 1, 1));
    let c = world.mkdir(ROOT, "C");
    world.put(c, file("c1", 1, 1));
    let mut index = open(&mut fake, 1).expect("open");
    batch(&mut index, &mut fake, world.all()).expect("a batch");
    rebuild(&mut index, &mut fake);
    assert_eq!(rows(&index, &fake), world.rows());
    // rmdir A; mkdir A.
    world.rmdir(a);
    let again = world.mkdir(ROOT, "A");
    world.put(again, file("n1", 1, 2));
    batch(
        &mut index,
        &mut fake,
        vec![world.listing(ROOT), world.listing(again)],
    )
    .expect("a batch");
    let now = rows(&index, &fake);
    assert!(
        !now.iter()
            .any(|row| row.path.ends_with("a1") || row.path.ends_with("a2")),
        "an old file answers in the recreated folder: {now:?}"
    );
    assert_eq!(now, world.rows());
    // A swap of A and C through a temporary.
    rebuild(&mut index, &mut fake);
    world.mv(again, ROOT, "T");
    world.mv(c, ROOT, "A");
    world.mv(again, ROOT, "C");
    batch(
        &mut index,
        &mut fake,
        vec![world.listing(ROOT), world.listing(again), world.listing(c)],
    )
    .expect("a batch");
    assert_eq!(rows(&index, &fake), world.rows(), "after the swap");
}

/// A named root below an excluded folder (`C:\AppData\Roaming\Code\User` below `C:\AppData`):
/// the excluded folders on the way keep only the chains to it and their rule files, so nothing
/// of theirs is stored to answer, and the design's liveness and the walk agree (design 3.8, 7).
#[test]
fn an_excluded_folder_keeps_only_its_way_to_a_named_root() {
    let mut fake = Fake::new(23);
    let mut world = World::new();
    world.put(ROOT, file("top.txt", 1, 1));
    let appdata = world.mkdir(ROOT, "AppData");
    world.put(appdata, file("a.txt", 1, 1));
    world.put(
        appdata,
        Entry {
            kind: Kind::Rule,
            ..file(".gitignore", 1, 1)
        },
    );
    let roaming = world.mkdir(appdata, "Roaming");
    world.put(roaming, file("r.txt", 1, 1));
    let code = world.mkdir(roaming, "Code");
    world.put(code, file("c.txt", 1, 1));
    let user = world.mkdir(code, "User");
    world.put(user, file("u.txt", 1, 1));
    let scope = Scope {
        roots: vec!["C:\\".into(), "C:\\AppData\\Roaming\\Code\\User".into()],
        excluded: vec!["C:\\AppData".into()],
        ..scope()
    };
    let mut index = Index::open(&mut fake, 1, scope, small_bounds(), vec![meta()]).expect("open");
    batch(&mut index, &mut fake, world.all()).expect("a batch");
    for folder in [appdata, roaming, code] {
        let kept = index
            .tables(0)
            .expect("tables")
            .read(&fake.store)
            .expect("a read")
            .content(folder)
            .unwrap_or_default();
        assert!(
            kept.iter()
                .all(|entry| matches!(entry.kind, Kind::Folder | Kind::Rule))
                && kept
                    .iter()
                    .filter(|entry| entry.kind == Kind::Folder)
                    .count()
                    == 1,
            "an excluded folder keeps {kept:?}"
        );
    }
    if let Err(problem) = index.search().liveness(&fake.store) {
        panic!("the store holds what the walk hides: {problem}");
    }
    let paths: Vec<String> = rows(&index, &fake)
        .into_iter()
        .map(|row| row.path)
        .collect();
    assert_eq!(
        paths,
        vec![
            "C:\\AppData\\Roaming\\Code\\User\\u.txt".to_string(),
            "C:\\top.txt".to_string()
        ]
    );
}

/// The store check sees an entry the design's liveness answers and the walk hides: `Windows` at a
/// unit's root, its file in the base, is Shut once the scope drops system folders, so the walk
/// never enters it; with its state byte set to answer, its file answers by liveness alone, and
/// the check names it (E78).
#[test]
fn the_store_check_names_an_entry_the_walk_hides() {
    let mut fake = Fake::new(24);
    let mut world = World::new();
    let system = world.mkdir(ROOT, "Windows");
    world.put(system, file("hidden.txt", 1, 1));
    let mut index = open(&mut fake, 1).expect("open");
    batch(&mut index, &mut fake, world.all()).expect("a batch");
    rebuild(&mut index, &mut fake);
    let dropping = Scope {
        drop_system: true,
        ..scope()
    };
    index
        .set_scope(&mut fake, dropping)
        .expect("the system folders dropped");
    if let Err(problem) = index.search().liveness(&fake.store) {
        panic!("before the change the store answers what the walk hides: {problem}");
    }
    let shared = index.shared();
    let mapped = shared.read().unwrap().mapped.clone().expect("a publish");
    let mut value = (*mapped).clone();
    let unit = &mut value.units[0];
    let mut tree = (*unit.tree).clone();
    let ordinal = unit
        .base
        .view(&fake.store)
        .expect("a view")
        .ordinal(system)
        .expect("Windows is in the base");
    assert_eq!(
        tree.state_of(ordinal) & HERE,
        0,
        "the dropped folder is placed"
    );
    tree.state[ordinal as usize] = HERE | CURRENT | ANSWERS;
    unit.tree = Arc::new(tree);
    shared.write().unwrap().mapped = Some(Arc::new(value));
    let answer = index.search().liveness(&fake.store);
    assert!(
        answer.is_err(),
        "the check missed a stored entry the walk hides"
    );
    let problem = answer.unwrap_err();
    assert!(
        problem.contains("hidden.txt"),
        "the check does not name it: {problem}"
    );
}

/// A folder on a chain holds only its chains unless it is a named root (design 3.8, "reachable,
/// never answering"). `C:\P\X` is a named root below the excluded `C:\P`, so its files answer.
/// Once the root is removed, the chain to it stays in the store, but X's files answer neither by
/// the walk nor by liveness, and a rewrite does not bring them back (V5 seed 4, step 691).
#[test]
fn a_removed_named_root_s_files_answer_nothing_from_its_chain() {
    let mut fake = Fake::new(29);
    let mut world = World::new();
    world.put(ROOT, file("top.txt", 1, 1));
    let p = world.mkdir(ROOT, "P");
    world.put(p, file("p.txt", 1, 1));
    let x = world.mkdir(p, "X");
    world.put(x, file("x.txt", 1, 1));
    let named = Scope {
        roots: vec!["C:\\".into(), "C:\\P\\X".into()],
        excluded: vec!["C:\\P".into()],
        ..scope()
    };
    let mut index =
        Index::open(&mut fake, 1, named.clone(), small_bounds(), vec![meta()]).expect("open");
    batch(&mut index, &mut fake, world.all()).expect("a batch");
    let paths = |index: &Index, fake: &Fake| -> Vec<String> {
        rows(index, fake).into_iter().map(|row| row.path).collect()
    };
    assert_eq!(
        paths(&index, &fake),
        vec!["C:\\P\\X\\x.txt".to_string(), "C:\\top.txt".to_string()],
        "with C:\\P\\X a named root"
    );
    if let Err(problem) = index.search().liveness(&fake.store) {
        panic!("with the named root the store answers what the walk hides: {problem}");
    }
    // The root removed: nothing lists P or X again, so the chain stays in the store.
    index
        .set_scope(
            &mut fake,
            Scope {
                roots: vec!["C:\\".into()],
                ..named
            },
        )
        .expect("the new scope");
    assert_eq!(
        paths(&index, &fake),
        vec!["C:\\top.txt".to_string()],
        "after the root went"
    );
    if let Err(problem) = index.search().liveness(&fake.store) {
        panic!("after the root went the store answers what the walk hides: {problem}");
    }
    index.start(false);
    finish_job(&mut index, &mut fake);
    assert!(
        index.settled(),
        "the rewrite did not install: {:?}",
        index.job()
    );
    assert_eq!(
        paths(&index, &fake),
        vec!["C:\\top.txt".to_string()],
        "after the rewrite"
    );
    if let Err(problem) = index.search().liveness(&fake.store) {
        panic!("after the rewrite the store answers what the walk hides: {problem}");
    }
}

/// A link on a named root's path inside an excluded folder is a chain to the root, as a folder
/// there is: `C:\P` is excluded, `C:\P\L` is a reparse point, and `C:\P\L\R` is a named root
/// reached through it by its path, so `R`'s files answer (design 3.8; V5 seed 39, step 448). A
/// link is an entry, not a folder, so an exclusion of its own path (`C:\K`) leaves its row.
#[test]
fn a_named_root_below_a_link_in_an_excluded_folder_answers() {
    let mut fake = Fake::new(30);
    let mut world = World::new();
    world.put(ROOT, file("top.txt", 1, 1));
    world.mkdir(ROOT, "K");
    world
        .folders
        .get_mut(&ROOT)
        .expect("the root")
        .children
        .get_mut("K")
        .expect("K")
        .kind = Kind::Link;
    let p = world.mkdir(ROOT, "P");
    world.put(p, file("p.txt", 1, 1));
    let l = world.mkdir(p, "L");
    let r = world.mkdir(l, "R");
    world.put(r, file("r.txt", 1, 1));
    // L is a link; its listing by path names only the chain to the root below it.
    world
        .folders
        .get_mut(&p)
        .expect("P")
        .children
        .get_mut("L")
        .expect("L")
        .kind = Kind::Link;
    world
        .folders
        .get_mut(&l)
        .expect("L")
        .children
        .get_mut("R")
        .expect("R")
        .kind = Kind::Chain;
    let scope = Scope {
        roots: vec!["C:\\".into(), "C:\\P\\L\\R".into()],
        excluded: vec!["C:\\P".into(), "C:\\K".into()],
        ..scope()
    };
    let mut index = Index::open(&mut fake, 1, scope, small_bounds(), vec![meta()]).expect("open");
    batch(&mut index, &mut fake, world.all()).expect("a batch");
    let paths: Vec<String> = rows(&index, &fake)
        .into_iter()
        .map(|row| row.path)
        .collect();
    assert_eq!(
        paths,
        vec![
            "C:\\K".to_string(),
            "C:\\P\\L\\R\\r.txt".to_string(),
            "C:\\top.txt".to_string()
        ],
        "the named root below the link, or the excluded link's own row, does not answer"
    );
    if let Err(problem) = index.search().liveness(&fake.store) {
        panic!("the store answers what the walk hides: {problem}");
    }
}

/// A removed exclusion marks the folders below it owed (revision 6 3.8). `C:\X` is excluded
/// while it changes, so no listing of it comes; once the exclusion is removed, its parent names
/// it again while it is busy. It is unlisted, none of what it held before the exclusion answers,
/// and its own listing makes it answer as the disk holds it (V5 seed 84, step 685).
#[test]
fn a_folder_back_from_an_exclusion_answers_nothing_stale() {
    back_from_an_exclusion(false);
}

/// The same with the disk full when the exclusion goes: the markers stay owed and go first in
/// the unit's next append, with the parent's listing that names the folder again.
#[test]
fn a_folder_back_from_an_exclusion_answers_nothing_stale_after_a_full_disk() {
    back_from_an_exclusion(true);
}

/// The markers a removed exclusion owes wait on a full disk, and the folder is renamed out of it
/// before they land: it is still owed, by its key, so its listing under the new name is written
/// whole after its marker, and none of the content it kept is lost (V5 seeds 175, 229, 299 and
/// 323).
#[test]
fn a_folder_renamed_out_of_an_exclusion_keeps_its_content_when_markers_wait() {
    let mut fake = Fake::new(32);
    let mut world = World::new();
    let x = world.mkdir(ROOT, "X");
    world.put(x, file("a.txt", 1, 1));
    world.put(x, file("b.txt", 1, 1));
    let mut index = open_tight(&mut fake, 1).expect("open");
    batch(&mut index, &mut fake, world.all()).expect("a batch");
    let excluding = Scope {
        excluded: vec!["C:\\X".into()],
        ..scope()
    };
    index
        .set_scope(&mut fake, excluding)
        .expect("the exclusion");
    batch(&mut index, &mut fake, vec![world.listing(ROOT)]).expect("the root's listing");
    let end = index.pair(0).expect("a pair").2;
    fake.store.full = true;
    index
        .set_scope(&mut fake, scope())
        .expect("the exclusion removed");
    fake.store.full = false;
    assert_eq!(
        index.pair(0).expect("a pair").2,
        end,
        "the full disk took the markers"
    );
    // Renamed out of the removed exclusion, one file changed.
    world.mv(x, ROOT, "Y");
    world.put(x, file("b.txt", 1, 5));
    batch(
        &mut index,
        &mut fake,
        vec![world.listing(ROOT), world.listing(x)],
    )
    .expect("a batch");
    assert_eq!(
        rows(&index, &fake),
        world.rows(),
        "after the rename out of the exclusion"
    );

    // X in a base, then excluded, a record made under the exclusion; the disk full until a stop:
    // the SCOPE that opens X never lands, and the next open compares the settings with the list's
    // effective one and dates X (K4, reopened).
    let mut fake = Fake::new(34);
    let mut world = World::new();
    let x = world.mkdir(ROOT, "X");
    world.put(x, file("a.txt", 1, 1));
    let mut index = open_tight(&mut fake, 1).expect("open");
    batch(&mut index, &mut fake, world.all()).expect("a batch");
    rebuild(&mut index, &mut fake);
    let excluding = Scope {
        excluded: vec!["C:\\X".into()],
        ..scope()
    };
    index
        .set_scope(&mut fake, excluding)
        .expect("the exclusion");
    // A record under the exclusion makes its SCOPE the list's effective one (1.4).
    world.put(ROOT, file("top.txt", 1, 1));
    batch(&mut index, &mut fake, vec![world.listing(ROOT)]).expect("a record under the exclusion");
    world.put(x, file("b.txt", 1, 2));
    let end = index.pair(0).expect("a pair").2;
    fake.store.full = true;
    index
        .set_scope(&mut fake, scope())
        .expect("the exclusion removed");
    assert_eq!(
        index.pair(0).expect("a pair").2,
        end,
        "the full disk took the SCOPE"
    );
    drop(index);
    fake.store.stop(StopKind::Kill);
    fake.store.reopen();
    fake.store.full = false;
    let mut index = open_tight(&mut fake, 1).expect("the open");
    let inside: Vec<Row> = rows(&index, &fake)
        .into_iter()
        .filter(|row| row.path.starts_with("C:\\X\\"))
        .collect();
    assert!(
        inside.is_empty(),
        "what X held before the exclusion answers after the open: {inside:?}"
    );
    batch(&mut index, &mut fake, vec![world.listing(x)]).expect("its own listing");
    assert_eq!(
        rows(&index, &fake),
        world.rows(),
        "X's own listing after the open"
    );
}

/// A flushed exclusion and its removal stand across a stop even when no `REPL` or moved `COMMIT`
/// landed while the exclusion was in force: the reopened index keeps the folder hidden under
/// D318 until it lists again (D342, seeds 576 and 639).
#[test]
fn a_flushed_exclusion_and_its_removal_hold_across_a_stop_without_a_record() {
    // Seed 639 shape: excluded, modified while excluded (no record written), un-excluded and
    // flushed, then stopped before X lists again.
    let mut fake = Fake::new(35);
    let mut world = World::new();
    let x = world.mkdir(ROOT, "X");
    world.put(x, file("stale.txt", 1, 1));
    let mut index = open_tight(&mut fake, 1).expect("open");
    batch(&mut index, &mut fake, world.all()).expect("initial batch");
    rebuild(&mut index, &mut fake);
    let excluding = Scope {
        excluded: vec!["C:\\X".into()],
        ..scope()
    };
    index
        .set_scope(&mut fake, excluding.clone())
        .expect("exclude X");
    world.remove(x, "stale.txt");
    world.put(x, file("fresh.txt", 1, 2));
    index.set_scope(&mut fake, scope()).expect("un-exclude X");
    drop(index);
    fake.store.stop(StopKind::Kill);
    fake.store.reopen();
    let mut index = open_tight(&mut fake, 1).expect("reopen after remove");
    let stale: Vec<Row> = rows(&index, &fake)
        .into_iter()
        .filter(|row| row.path.starts_with("C:\\X\\"))
        .collect();
    assert!(
        stale.is_empty(),
        "seed 639 shape: stale rows answered after a stop following a flushed un-exclusion: {stale:?}"
    );
    batch(&mut index, &mut fake, vec![world.listing(x)]).expect("X lists");
    assert_eq!(
        rows(&index, &fake),
        world.rows(),
        "after X lists (seed 639 shape)"
    );

    // Seed 576 shape: excluded and flushed with no record written, stopped while excluded, and
    // reopened under the non-excluding scope so rescope must see the exclusion and date X.
    let mut fake = Fake::new(36);
    let mut world = World::new();
    let x = world.mkdir(ROOT, "X");
    world.put(x, file("stale.txt", 1, 1));
    let mut index = open_tight(&mut fake, 1).expect("open");
    batch(&mut index, &mut fake, world.all()).expect("initial batch");
    rebuild(&mut index, &mut fake);
    index.set_scope(&mut fake, excluding).expect("exclude X");
    world.remove(x, "stale.txt");
    world.put(x, file("fresh.txt", 1, 2));
    drop(index);
    fake.store.stop(StopKind::Kill);
    fake.store.reopen();
    let mut index = open_tight(&mut fake, 1).expect("reopen without exclusion");
    let stale: Vec<Row> = rows(&index, &fake)
        .into_iter()
        .filter(|row| row.path.starts_with("C:\\X\\"))
        .collect();
    assert!(
        stale.is_empty(),
        "seed 576 shape: stale rows answered after a stop across a flushed exclusion: {stale:?}"
    );
    batch(&mut index, &mut fake, vec![world.listing(x)]).expect("X lists");
    assert_eq!(
        rows(&index, &fake),
        world.rows(),
        "after X lists (seed 576 shape)"
    );
}

fn back_from_an_exclusion(full: bool) {
    let mut fake = Fake::new(31);
    let mut world = World::new();
    world.put(ROOT, file("top.txt", 1, 1));
    let x = world.mkdir(ROOT, "X");
    world.put(x, file("a.txt", 1, 1));
    let mut index = open_tight(&mut fake, 1).expect("open");
    batch(&mut index, &mut fake, world.all()).expect("a batch");
    rebuild(&mut index, &mut fake);
    let excluding = Scope {
        excluded: vec!["C:\\X".into()],
        ..scope()
    };
    index
        .set_scope(&mut fake, excluding)
        .expect("the exclusion");
    batch(&mut index, &mut fake, vec![world.listing(ROOT)]).expect("the root's listing");
    // It changes while excluded: no listing of it comes.
    world.remove(x, "a.txt");
    world.put(x, file("b.txt", 1, 2));
    let end = index.pair(0).expect("a pair").2;
    fake.store.full = full;
    index
        .set_scope(&mut fake, scope())
        .expect("the exclusion removed");
    fake.store.full = false;
    let after = index.pair(0).expect("a pair").2;
    if full {
        assert_eq!(after, end, "the full disk took the SCOPE");
    } else {
        assert!(after > end, "no SCOPE was written");
    }
    // Its parent names it again; it is busy, so its own listing waits.
    batch(&mut index, &mut fake, vec![world.listing(ROOT)]).expect("the root's listing");
    let inside: Vec<Row> = rows(&index, &fake)
        .into_iter()
        .filter(|row| row.path.starts_with("C:\\X\\"))
        .collect();
    assert!(
        inside.is_empty(),
        "what X held before the exclusion answers: {inside:?}"
    );
    let tree = index.tree(0).expect("a tree");
    assert!(
        tree.owed.contains(&x),
        "X is not unlisted once the exclusion went"
    );
    if let Err(problem) = index.search().liveness(&fake.store) {
        panic!("the store answers what the walk hides: {problem}");
    }
    batch(&mut index, &mut fake, vec![world.listing(x)]).expect("its own listing");
    assert_eq!(rows(&index, &fake), world.rows(), "after its own listing");
}

/// An append whose flush failed leaves its records and its `COMMIT` past the list's end. The next
/// append ends exactly where one of those records starts, and an open reads none of them: what
/// follows the new `COMMIT` is a length of 0.
#[test]
fn a_refused_append_s_bytes_are_never_replayed() {
    let mut fake = Fake::new(33);
    let mut world = World::new();
    let p = world.mkdir(ROOT, "P");
    let q = world.mkdir(ROOT, "Q");
    let mut index = open(&mut fake, 1).expect("open");
    batch(&mut index, &mut fake, world.all()).expect("a batch");
    // P's record is longer than its next one by exactly a COMMIT.
    let commit = Commit::default().encode().len();
    let long = format!("{}p.txt", "x".repeat(commit));
    world.put(p, file(&long, 1, 1));
    world.put(q, file("q.txt", 1, 1));
    let end = index.pair(0).expect("a pair").2;
    let listings = vec![world.listing(p), world.listing(q)];
    fake.store.fail_flush = true;
    assert_eq!(
        batch(&mut index, &mut fake, listings),
        Err(StoreError::Full)
    );
    assert_eq!(
        index.pair(0).expect("a pair").2,
        end,
        "a refused append moved the end"
    );
    world.remove(p, &long).expect("P's file");
    world.remove(q, "q.txt").expect("Q's file");
    world.put(p, file("p.txt", 1, 1));
    let listings = vec![world.listing(p), world.listing(q)];
    assert!(batch(&mut index, &mut fake, listings).expect("the batch again"));
    assert_eq!(rows(&index, &fake), world.rows());
    drop(index);
    fake.store.stop(StopKind::Kill);
    fake.store.reopen();
    let index = open(&mut fake, 1).expect("open");
    assert_eq!(
        rows(&index, &fake),
        world.rows(),
        "what the refused append left was replayed"
    );
}

/// A rebuild's floor is a stamp of its own. After an open forgets the content stamps, a rebuild
/// installs with no listing between its snapshot and its switch; the next listing of a folder is
/// still newer than the new base, so it is appended (design 4.1; seed 2 of the long run, step
/// 661).
#[test]
fn a_listing_after_a_quiet_rebuild_is_newer_than_its_base() {
    let mut fake = Fake::new(28);
    let (index, mut world) = based(&mut fake, 2, 3);
    drop(index);
    fake.store.stop(StopKind::Kill);
    fake.store.reopen();
    let mut index = open(&mut fake, 1).expect("open");
    rebuild(&mut index, &mut fake);
    let folder = *world.folders.keys().nth(1).expect("a folder");
    world.put(folder, file("new.txt", 1, 9));
    assert!(
        batch(&mut index, &mut fake, vec![world.listing(folder)]).expect("a batch"),
        "the listing after the rebuild was taken as no newer than its base"
    );
    assert_eq!(rows(&index, &fake), world.rows());
}

/// A folder that becomes a reparse point is an entry, never entered (design 3.8, 4.2): placed
/// only for its chains, so its stored files answer neither by the walk nor by liveness, and a
/// rewrite does not bring them back. Once the reparse point is removed and the folder lists
/// again, it answers the files it holds now.
#[test]
fn a_folder_that_becomes_a_link_answers_none_of_its_files() {
    let mut fake = Fake::new(27);
    let mut world = World::new();
    let p = world.mkdir(ROOT, "P");
    let x = world.mkdir(p, "X");
    world.put(x, file("a.txt", 1, 1));
    let mut index = open(&mut fake, 1).expect("open");
    batch(&mut index, &mut fake, world.all()).expect("a batch");
    rebuild(&mut index, &mut fake);
    world.put(x, file("b.txt", 1, 2));
    batch(&mut index, &mut fake, vec![world.listing(x)]).expect("a batch");
    let kind_of_x = |world: &mut World, kind: Kind| {
        world
            .folders
            .get_mut(&p)
            .expect("P")
            .children
            .get_mut("X")
            .expect("its entry")
            .kind = kind;
    };
    let inside = |index: &Index, fake: &Fake| -> Vec<Row> {
        rows(index, fake)
            .into_iter()
            .filter(|row| row.path.starts_with("C:\\P\\X\\"))
            .collect()
    };
    // A reparse point now: P lists X as a link, which is never listed.
    kind_of_x(&mut world, Kind::Link);
    batch(&mut index, &mut fake, vec![world.listing(p)]).expect("a batch");
    let answered = inside(&index, &fake);
    assert!(
        answered.is_empty(),
        "the link's stored files answer: {answered:?}"
    );
    if let Err(problem) = index.search().liveness(&fake.store) {
        panic!("the store answers what the walk hides below the link: {problem}");
    }
    assert_eq!(rows(&index, &fake), world.rows(), "with X a link");
    index.start(false);
    finish_job(&mut index, &mut fake);
    assert!(
        index.settled(),
        "the rewrite did not install: {:?}",
        index.job()
    );
    let answered = inside(&index, &fake);
    assert!(
        answered.is_empty(),
        "after the rewrite the link's files answer: {answered:?}"
    );
    if let Err(problem) = index.search().liveness(&fake.store) {
        panic!("after the rewrite the store answers what the walk hides: {problem}");
    }
    assert_eq!(
        rows(&index, &fake),
        world.rows(),
        "with X a link, after the rewrite"
    );
    // A folder again, holding c.txt alone. Between P's listing and X's own, X's old content is
    // usable again: making X unlisted there is card F1.2b's stamp-based unlisted rule ("one
    // whose reparse point was removed", design 4.2), so only X's own listing is asserted here.
    world.remove(x, "a.txt");
    world.remove(x, "b.txt");
    world.put(x, file("c.txt", 1, 3));
    kind_of_x(&mut world, Kind::Folder);
    batch(
        &mut index,
        &mut fake,
        vec![world.listing(p), world.listing(x)],
    )
    .expect("a batch");
    assert_eq!(rows(&index, &fake), world.rows(), "after X lists again");
    if let Err(problem) = index.search().liveness(&fake.store) {
        panic!("after X lists again the store answers what the walk hides: {problem}");
    }
}

/// F moved out of a busy folder P, its deep re-list stopped after every one of its listings:
/// nothing answers under `P\F` at any of them, and at rest the rows are the tree's (round 7
/// design M5).
#[test]
fn move_out_of_a_busy_folder() {
    let mut fake = Fake::new(5);
    let mut world = World::new();
    let p = world.mkdir(ROOT, "P");
    let q = world.mkdir(ROOT, "Q");
    let f = world.mkdir(p, "F");
    world.put(f, file("f1", 1, 1));
    let g = world.mkdir(f, "G");
    world.put(g, file("g1", 1, 1));
    let h = world.mkdir(g, "H");
    world.put(h, file("h1", 1, 1));
    let mut index = open(&mut fake, 1).expect("open");
    batch(&mut index, &mut fake, world.all()).expect("a batch");
    rebuild(&mut index, &mut fake);
    world.mv(f, q, "F");
    // P is busy: no listing of it. The move's records re-list Q and F, which says itself where
    // it is now; then F's deep re-list goes on one folder at a time.
    let deep = [
        vec![world.listing(q), world.listing(f)],
        vec![world.listing(g)],
        vec![world.listing(h)],
    ];
    for (at, listings) in deep.iter().enumerate() {
        batch(&mut index, &mut fake, listings.clone()).expect("a batch");
        let now = rows(&index, &fake);
        let under = now
            .iter()
            .filter(|row| row.path.starts_with("C:\\P\\F"))
            .collect::<Vec<_>>();
        assert!(
            under.is_empty(),
            "after listing {at} of the deep re-list, rows answer under P\\F: {under:?}"
        );
    }
    // P frees and lists again: at rest the rows are the tree's.
    batch(&mut index, &mut fake, vec![world.listing(p)]).expect("a batch");
    assert_eq!(rows(&index, &fake), world.rows());
}

/// 10,000 in-place edits of one folder's files: each answers once, with its new facts.
#[test]
fn in_place_edit_answers_once() {
    let mut fake = Fake::new(6);
    let (mut index, mut world) = based(&mut fake, 2, 100);
    let folder = *world.folders.keys().nth(1).expect("a folder");
    let mut rng = 0x2545_F491_4F6C_DD1Du64;
    for edit in 0..10_000u32 {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        let name = format!("f{:05}.txt", rng % 100);
        let facts = file(&name, 1 + (rng >> 20) as u32 % 50, 2000 + edit);
        world.put(folder, facts.clone());
        batch(&mut index, &mut fake, vec![world.listing(folder)]).expect("a batch");
        let path = format!("C:\\{}\\{name}", world.folders[&folder].name);
        let now = rows(&index, &fake);
        let answering: Vec<&Row> = now.iter().filter(|row| row.path == path).collect();
        assert_eq!(
            answering.len(),
            1,
            "edit {edit}: {path} answers {} times: {answering:?}",
            answering.len()
        );
        assert_eq!(
            (answering[0].kib, answering[0].time),
            (facts.kib, facts.time)
        );
    }
    assert_eq!(rows(&index, &fake), world.rows());
}

/// A second instance on the same store opens nothing and says the index is busy; the first goes
/// on unaffected over 1,000 steps (round 7 design M7).
#[test]
fn second_writer_waits() {
    let mut fake = Fake::new(7);
    let (mut index, mut world) = based(&mut fake, 3, 4);
    let folder = *world.folders.keys().nth(1).expect("a folder");
    for step in 0..1_000u32 {
        let before = fake.store.log.len();
        match open(&mut fake, 2) {
            Err(StoreError::Locked) => {}
            Ok(_) => panic!("step {step}: a second process opened the data folder"),
            Err(error) => panic!("step {step}: the second open failed with {error:?}"),
        }
        assert_eq!(
            fake.store.log.len(),
            before,
            "step {step}: the second process wrote"
        );
        world.put(folder, file(&format!("s{}", step % 13), 1, step));
        batch(&mut index, &mut fake, vec![world.listing(folder)]).expect("a batch");
    }
    assert_eq!(rows(&index, &fake), world.rows());
}

/// The unit a job runs on, whose files a scanner in the harness holds: the running job's unit,
/// else the unit a job asked for now would take, the one with the most folders with records.
#[test]
fn the_job_unit_is_the_job_s_or_the_busiest() {
    let mut fake = Fake::new(25);
    let other = UnitMeta {
        id: 1,
        mount: "D:".into(),
        root: ROOT,
        present: true,
        time_bias: 0,
    };
    let mut index =
        Index::open(&mut fake, 1, scope(), small_bounds(), vec![meta(), other]).expect("open");
    let mut small = World::new();
    small.mkdir(ROOT, "one");
    let mut wide = World::new();
    for at in 0..3 {
        wide.mkdir(ROOT, &format!("w{at}"));
    }
    let batches = vec![
        UnitBatch {
            unit: 0,
            listings: small.all(),
            cursor: None,
        },
        UnitBatch {
            unit: 1,
            listings: wide.all(),
            cursor: None,
        },
    ];
    index.batch(&mut fake, batches).expect("a batch");
    // Both units' first bases fall due; the job takes unit 0, though unit 1 has more records.
    assert!(index.job().is_some(), "no first base fell due");
    assert_eq!(index.job_unit(), Some(0), "not the running job's unit");
    finish_job(&mut index, &mut fake);
    assert!(
        index.settled(),
        "the rebuild did not install: {:?}",
        index.job()
    );
    assert_eq!(
        index.job_unit(),
        Some(1),
        "not the unit with the most folders with records"
    );
}

/// A scanner holds `CURRENT` without delete sharing for 50 batches: the new pair is kept, the
/// switch's two steps are retried at each batch, it installs when the scanner lets go, and no
/// rebuild is redone (round 7 design M8).
#[test]
fn commit_replace_retries() {
    let mut fake = Fake::new(8);
    let (mut index, mut world) = based(&mut fake, 3, 4);
    let base = index.pair(0).expect("a pair").0;
    let folder = *world.folders.keys().nth(1).expect("a folder");
    world.put(folder, file("before.txt", 1, 1));
    batch(&mut index, &mut fake, world.all()).expect("a batch");
    let rebuilds = index.counts.rebuilds;
    let tries = index.counts.switch_tries;
    let checked = index.counts.crc_bytes;
    fake.store.hold(&storage::current_name(0), false);
    index.start(true);
    finish_job(&mut index, &mut fake);
    assert!(index.waiting(), "the switch did not wait for the scanner");
    for at in 0..50u32 {
        world.put(folder, file(&format!("held{at}.txt"), 1, at));
        batch(&mut index, &mut fake, vec![world.listing(folder)]).expect("a batch");
        assert!(index.waiting(), "batch {at}: the switch stopped waiting");
        assert_eq!(rows(&index, &fake), world.rows(), "batch {at}");
    }
    fake.store.release();
    batch(&mut index, &mut fake, world.all()).expect("a batch");
    let installed = index.pair(0).expect("a pair").0;
    println!(
        "COMMIT_RETRIES rebuilds {} switch tries {} installed base {installed} (was {base})",
        index.counts.rebuilds - rebuilds,
        index.counts.switch_tries - tries
    );
    assert_eq!(installed, base + 1, "the new pair never installed");
    assert_eq!(index.counts.rebuilds - rebuilds, 1, "a rebuild was redone");
    assert_eq!(
        index.counts.switch_tries - tries,
        52,
        "the switch was not retried each batch"
    );
    let base = build::read(&fake.store, 0, installed, false).expect("the new base reads");
    let checked = index.counts.crc_bytes - checked;
    assert_eq!(
        checked,
        base.bytes(),
        "the new base's CRCs were checked {:.1} times over its 52 switch tries",
        checked as f64 / base.bytes() as f64
    );
    assert_eq!(rows(&index, &fake), world.rows());
}

/// A scanner holding `CURRENT` with delete sharing: the handle rename passes it at the first try.
#[test]
fn handle_rename_passes_a_sharing_holder() {
    let mut fake = Fake::new(9);
    let (mut index, mut world) = based(&mut fake, 3, 4);
    let folder = *world.folders.keys().nth(1).expect("a folder");
    world.put(folder, file("x.txt", 1, 1));
    batch(&mut index, &mut fake, world.all()).expect("a batch");
    let tries = index.counts.switch_tries;
    let base = index.pair(0).expect("a pair").0;
    fake.store.hold(&storage::current_name(0), true);
    index.start(true);
    finish_job(&mut index, &mut fake);
    assert!(
        !index.waiting(),
        "the switch waits for a holder that shares delete"
    );
    assert_eq!(index.counts.switch_tries - tries, 1);
    assert_eq!(index.pair(0).expect("a pair").0, base + 1);
    assert_eq!(rows(&index, &fake), world.rows());
}

/// A query right after publishing one change in the 71,172-entry folder (round 7 design m5):
/// the publish anchors 1 entry, and the query's time is printed against S7's at-the-cap row
/// (single word, at most 50 ms; a bench line).
#[test]
fn publish_after_the_widest_folder() {
    let mut fake = Fake::new(10);
    let (mut index, mut world) = based(&mut fake, 1, 71_172);
    let wide = *world.folders.keys().nth(1).expect("the wide folder");
    // Every row mapped once, as the search side holds it between publishes.
    rows(&index, &fake);
    let anchored = index.shared().read().unwrap().anchoring.anchored;
    world.put(wide, file("report 2026.pdf", 40, 99));
    assert!(batch(&mut index, &mut fake, vec![world.listing(wide)]).expect("a batch"));
    let anchors = index.shared().read().unwrap().anchoring.anchored - anchored;
    let began = Instant::now();
    let found = index
        .search()
        .query(&fake.store, "report", &[], 20, 1_800_000_000, 0, true);
    let took = began.elapsed().as_secs_f64() * 1000.0;
    println!(
        "BENCH publish_after_the_widest_folder anchored {anchors}, the query {took:.1} ms (S7 at the cap: 50 ms max): {}",
        if took <= 50.0 { "ok" } else { "FAIL" }
    );
    assert_eq!(anchors, 1, "the publish anchored {anchors} entries");
    assert_eq!(found.len(), 1);
}

/// A record's bytes as the list holds them, for a reading.
#[allow(dead_code)]
fn repl_len(repl: &Repl) -> usize {
    repl.encoded_len()
}

/// The time an operation took, in seconds.
#[allow(dead_code)]
fn secs(began: Instant) -> f64 {
    began.elapsed().as_secs_f64()
}
