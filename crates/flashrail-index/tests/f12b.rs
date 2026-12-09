//! Card F1.2b's tests. The formats (K14): the list's `SCOPE` and its stamps, the base's header,
//! `CURRENT`, and what a decoder refuses. Then the build in steps, the pending set and the retry
//! ladder. Then the crawl.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use flashrail_index::engine::base;
use flashrail_index::engine::build::{self, BuildJob, FolderContent, Live, Plan, Progress};
use flashrail_index::engine::crawl::{
    global_rules, step_chunk, ChunkOutcome, CrawlState, Filters, OnDisk, RuleCache, Site,
};
use flashrail_index::engine::follow::{Engine, Inputs, Woke};
use flashrail_index::engine::index::{self, Bounds, Index, Listed, Scope, UnitBatch, UnitMeta};
use flashrail_index::engine::memory::State;
use flashrail_index::engine::pending::{PendingSet, BACKOFF_MS};
use flashrail_index::engine::records::{
    self, Commit, Entry, Header, Kind, ListHeader, Outcome, Record, Repl, HEADER,
};
use flashrail_index::engine::retry::{
    End, Notice, RetryState, PRECHECK_HEADROOM, REBUILD_BACKOFF_MS, REBUILD_BYTES_PER_ENTRY,
};
use flashrail_index::engine::scan::{self, Changed, Scan, Source as ScanSource};
use flashrail_index::engine::scope::{
    dates_after, in_force, resolve, start, step, Context, Dated, Dates, Purge, Role, RootPath,
    StoredScope, Trie, UnitScope,
};
use flashrail_index::engine::storage::{self, Current};
use flashrail_index::engine::tables::Tables;
use flashrail_index::engine::tree::{current_tree, Debt, Work};
use flashrail_index::platform::fake::lister::Called;
use flashrail_index::platform::fake::store::{FakeStore, StopKind};
use flashrail_index::platform::fake::volume::{FakeNode, FsOp};
use flashrail_index::platform::fake::Fake;
use flashrail_index::platform::{SourceKind, Storage, StoreError, Target, Volumes};
use flashrail_match::reference::generator::{world as seeds_world, world_for, Feedback, Generator};
use flashrail_match::reference::model::{
    Action, Ident, Kind as ModelKind, Model, Node, Rel, Scope as ModelScope, Source, SystemRule,
    Unit,
};
use flashrail_match::reference::names::Name;
use flashrail_match::rules::Env;
use flashrail_match::scope::{Skips, NOISE, SYSTEM};
use ignore::gitignore::Gitignore;

// ------------------------------------------------------------------ a small index

fn scope() -> Scope {
    Scope {
        roots: vec!["C:\\".into()],
        implicit: Vec::new(),
        excluded: Vec::new(),
        drop_system: false,
        noise_version: 1,
        defaults_version: 1,
    }
}

fn excluding(excluded: &[&str]) -> Scope {
    Scope {
        excluded: excluded.iter().map(|one| one.to_string()).collect(),
        ..scope()
    }
}

fn open_under(fake: &mut Fake, scope: Scope) -> Index {
    let bounds = Bounds {
        growth: 4096,
        ..Bounds::FULL
    };
    let meta = UnitMeta {
        id: 0,
        mount: "C:".into(),
        root: 1,
        present: true,
        time_bias: 0,
    };
    Index::open(fake, 1, scope, bounds, vec![meta]).expect("open")
}

fn open(fake: &mut Fake) -> Index {
    open_under(fake, scope())
}

fn file(name: &str, time: u32) -> Entry {
    Entry {
        name: name.as_bytes().to_vec(),
        kind: Kind::File,
        hidden: false,
        kib: 1,
        time,
        key: 0,
    }
}

fn folder(name: &str, key: u64) -> Entry {
    Entry {
        kind: Kind::Folder,
        key,
        ..file(name, 1)
    }
}

/// `C:\D`, key 2, with these files.
fn d(files: &[&str]) -> Listed {
    Listed {
        header: index::header(2, 1, b"D", &[b"D".to_vec()], Outcome::Listed, false),
        entries: files.iter().map(|name| file(name, 1)).collect(),
    }
}

fn root() -> Listed {
    Listed {
        header: index::header(1, 0, b"", &[], Outcome::Listed, false),
        entries: vec![folder("D", 2), file("top.txt", 1)],
    }
}

fn batch(index: &mut Index, fake: &mut Fake, listings: Vec<Listed>) -> bool {
    let unit = UnitBatch {
        unit: 0,
        listings,
        cursor: None,
    };
    index.batch(fake, vec![unit]).expect("a batch")
}

/// An index of `C:\top.txt` and `C:\D\a.txt`, in its first list.
fn first(fake: &mut Fake, scope: Scope) -> Index {
    let mut index = open_under(fake, scope);
    assert!(batch(&mut index, fake, vec![root(), d(&["a.txt"])]));
    index
}

/// Steps a rebuild until its next step is `at`.
fn step_to(index: &mut Index, fake: &mut Fake, at: u32) {
    for _ in 0..64 {
        match index.job() {
            Some(index::Job::Rebuild { step, .. }) if *step < at => {}
            _ => break,
        }
        index.step(fake).expect("a step");
    }
    assert!(
        matches!(index.job(), Some(index::Job::Rebuild { step, .. }) if *step == at),
        "{:?}",
        index.job()
    );
}

fn settle(index: &mut Index, fake: &mut Fake) {
    for _ in 0..64 {
        if !index.wants_a_step() {
            break;
        }
        index.step(fake).expect("a step");
    }
    assert!(index.settled(), "a job did not end: {:?}", index.job());
}

/// The files that answer, sorted.
fn paths(index: &Index, fake: &Fake) -> Vec<String> {
    let rows = index.search().rows(&fake.store);
    let mut out: Vec<String> = rows
        .iter()
        .flat_map(|rows| rows.iter())
        .filter(|row| !row.is_dir)
        .map(|row| row.path.clone())
        .collect();
    out.sort();
    out
}

fn list_of(index: &Index, fake: &Fake) -> Vec<u8> {
    let (n, k, _) = index.pair(0).expect("a pair");
    fake.store
        .read(&storage::list_name(0, n, k))
        .expect("the list")
}

/// Each frame of a list: where it starts, its length and its kind.
fn frames(list: &[u8]) -> Vec<(usize, usize, u8)> {
    let mut out = Vec::new();
    let mut at = HEADER;
    while at + 9 <= list.len() {
        let len = u32::from_le_bytes(list[at..at + 4].try_into().expect("four")) as usize;
        if len == 0 {
            break;
        }
        out.push((at, 8 + len, list[at + 8]));
        at += 8 + len;
    }
    out
}

fn kinds(list: &[u8]) -> Vec<u8> {
    frames(list).into_iter().map(|(_, _, kind)| kind).collect()
}

/// The process ends; its store, as the next one opens it.
fn ended(index: Index, fake: &mut Fake) -> FakeStore {
    drop(index);
    fake.store.stop(StopKind::Kill);
    fake.store.reopen();
    fake.store.clone()
}

/// An index opened on `store` with its first list replaced by `list`.
fn opened_on(store: &FakeStore, list: &[u8]) -> (Fake, Index) {
    let name = storage::list_name(0, 0, 0);
    let mut fake = Fake::new(2);
    fake.store = store.clone();
    fake.store.create(&name, false).expect("the list");
    fake.store.write(&name, 0, list).expect("its bytes");
    fake.store.flush(&name).expect("a flush");
    let index = open(&mut fake);
    (fake, index)
}

const REPL: u8 = records::KIND_REPL;
const COMMIT: u8 = records::KIND_COMMIT;
const SCOPE: u8 = records::KIND_SCOPE;

// ------------------------------------------------------------------ K14

/// A list with no valid `SCOPE` followed by a valid `COMMIT`, or of another version, is withdrawn:
/// its pair is deleted and its unit answers nothing.
#[test]
fn a_list_without_its_scope_is_withdrawn() {
    let mut fake = Fake::new(1);
    let index = first(&mut fake, scope());
    let list = list_of(&index, &fake);
    assert_eq!(kinds(&list), [SCOPE, COMMIT, REPL, REPL, COMMIT]);
    let store = ended(index, &mut fake);
    let all = frames(&list);
    let (at, len, _) = all[0];
    let last = all.last().expect("a frame");
    let padded = |mut bytes: Vec<u8>| {
        bytes.resize(list.len(), 0);
        bytes
    };

    let (kept, index) = opened_on(&store, &list);
    assert_eq!(paths(&index, &kept), ["C:\\D\\a.txt", "C:\\top.txt"]);

    let mut without = list[..at].to_vec();
    without.extend(&list[at + len..last.0 + last.1]);
    let alone = list[..at + len].to_vec();
    let mut damaged = list.clone();
    damaged[at + len - 1] ^= 0x55;
    let mut older = list.clone();
    older[4..8].copy_from_slice(&1u32.to_le_bytes());
    let crc = records::crc32(&older[..HEADER - 4]);
    older[HEADER - 4..HEADER].copy_from_slice(&crc.to_le_bytes());
    for (what, bytes) in [
        ("no SCOPE", padded(without)),
        ("a SCOPE and no COMMIT", padded(alone)),
        ("a damaged SCOPE", damaged),
        ("version 1", older),
    ] {
        let (fake, index) = opened_on(&store, &bytes);
        assert!(paths(&index, &fake).is_empty(), "{what}: the list answers");
        assert!(
            !fake.store.exists(&storage::current_name(0)),
            "{what}: the pair is still named"
        );
        assert_eq!(
            fake.store.maps_held(),
            0,
            "{what}: the base is still mapped"
        );
        assert!(
            fake.faults.ranges.is_empty(),
            "{what}: its ranges are still there"
        );
    }
}

/// A `SCOPE` damaged in mid-list ends the replay there, which leaves the whole state before it.
#[test]
fn a_scope_damaged_in_mid_list_leaves_the_state_before_it() {
    let mut fake = Fake::new(1);
    let mut index = first(&mut fake, scope());
    index
        .set_scope(&mut fake, excluding(&["C:\\Gone"]))
        .expect("the exclusion");
    assert!(batch(&mut index, &mut fake, vec![d(&["a.txt", "b.txt"])]));
    let list = list_of(&index, &fake);
    assert_eq!(
        kinds(&list),
        [SCOPE, COMMIT, REPL, REPL, COMMIT, SCOPE, COMMIT, REPL, COMMIT]
    );
    let store = ended(index, &mut fake);
    let (whole, index) = opened_on(&store, &list);
    assert_eq!(
        paths(&index, &whole),
        ["C:\\D\\a.txt", "C:\\D\\b.txt", "C:\\top.txt"]
    );
    let (at, len, _) = frames(&list)[5];
    let mut damaged = list;
    damaged[at + len - 1] ^= 0x55;
    let (fake, index) = opened_on(&store, &damaged);
    assert_eq!(paths(&index, &fake), ["C:\\D\\a.txt", "C:\\top.txt"]);
}

/// A scope change appends its `SCOPE` at once, and the records after it carry none; a batch that
/// appends nothing writes none. A switch's and a rewrite's list starts with the one in force.
#[test]
fn a_scope_goes_before_the_records_made_under_it() {
    let mut fake = Fake::new(1);
    let mut index = first(&mut fake, scope());
    index
        .set_scope(&mut fake, excluding(&["C:\\Gone"]))
        .expect("the exclusion");
    let end = index.pair(0).expect("a pair").2;
    assert!(!batch(&mut index, &mut fake, vec![d(&["a.txt"])]));
    assert_eq!(
        index.pair(0).expect("a pair").2,
        end,
        "an equal listing wrote"
    );
    let before = kinds(&list_of(&index, &fake)).len();
    assert!(batch(&mut index, &mut fake, vec![d(&["a.txt", "b.txt"])]));
    assert!(batch(&mut index, &mut fake, vec![d(&["a.txt"])]));
    assert_eq!(
        kinds(&list_of(&index, &fake))[before..],
        [REPL, COMMIT, REPL, COMMIT]
    );
    // The switch, with a change of the scope owed.
    index
        .set_scope(&mut fake, excluding(&["C:\\Other"]))
        .expect("another");
    settle(&mut index, &mut fake);
    assert_eq!(
        index.pair(0).expect("a pair").0,
        1,
        "the rebuild did not install"
    );
    assert_eq!(kinds(&list_of(&index, &fake)), [SCOPE, COMMIT]);
    assert!(batch(&mut index, &mut fake, vec![d(&["a.txt", "c.txt"])]));
    assert_eq!(
        kinds(&list_of(&index, &fake)),
        [SCOPE, COMMIT, REPL, COMMIT]
    );
    // The rewrite, with another owed.
    index.set_scope(&mut fake, scope()).expect("none");
    index.start(false);
    settle(&mut index, &mut fake);
    assert_eq!(
        index.pair(0).expect("a pair").1,
        1,
        "the rewrite did not install"
    );
    assert_eq!(kinds(&list_of(&index, &fake)), [SCOPE, REPL, COMMIT]);
    let shown = paths(&index, &fake);
    ended(index, &mut fake);
    let mut index = open(&mut fake);
    assert_eq!(paths(&index, &fake), shown);
    assert!(batch(&mut index, &mut fake, vec![d(&["a.txt"])]));
    assert_eq!(
        kinds(&list_of(&index, &fake)),
        [SCOPE, REPL, COMMIT, REPL, COMMIT],
        "an unchanged scope was written again"
    );
}

/// One set of exclusions in two orders and spellings is one scope: no `SCOPE` is owed for it.
#[test]
fn exclusions_in_two_orders_are_equal_and_append_nothing() {
    let mut fake = Fake::new(1);
    let mut index = first(&mut fake, excluding(&["C:\\B\\X", "C:\\A", "C:\\B"]));
    let before = kinds(&list_of(&index, &fake)).len();
    index
        .set_scope(
            &mut fake,
            excluding(&["C:\\a", "c:/b", "C:\\A", "C:\\B\\x\\"]),
        )
        .expect("the same set");
    assert!(batch(&mut index, &mut fake, vec![d(&["a.txt", "b.txt"])]));
    assert_eq!(kinds(&list_of(&index, &fake))[before..], [REPL, COMMIT]);
    let one = Trie::of(vec![vec!["B".into()], vec!["A".into(), "X".into()]]);
    let two = Trie::of(vec![
        vec!["A".into(), "X".into()],
        vec!["B".into()],
        vec!["B".into()],
    ]);
    assert_eq!(one, two);
    assert_eq!(
        one.paths(),
        [vec!["A".to_string(), "X".into()], vec!["B".into()]]
    );
    // Which of the settings' roots a root is, is not part of it.
    let root = RootPath {
        names: vec![b"A".to_vec()],
        clears: true,
        written: 1,
    };
    assert_eq!(
        root,
        RootPath {
            written: 2,
            ..root.clone()
        }
    );
    assert_ne!(
        root,
        RootPath {
            clears: false,
            ..root.clone()
        }
    );
}

fn full_scope() -> StoredScope {
    StoredScope {
        scope: UnitScope {
            roots: vec![
                RootPath {
                    names: Vec::new(),
                    clears: true,
                    written: 0,
                },
                RootPath {
                    // An unpaired surrogate: a root's names are WTF-8 as written.
                    names: vec![b"Docs".to_vec(), vec![0xED, 0xA0, 0x80]],
                    clears: false,
                    written: 0,
                },
            ],
            excluded: Trie::of(vec![Vec::new(), vec!["A".into(), "BAD".into()]]),
            drop_system: true,
        },
        dates: Dates {
            entries: vec![Dated {
                path: vec!["DOCS".into()],
                written: None,
                since: 900,
                marked: 950,
            }],
        },
        purge: vec![Purge {
            path: vec!["A".into()],
            stamp: 940,
            time: 77,
        }],
        noise_version: 3,
        defaults_version: 4,
        skips: Skips {
            rules: false,
            junk: true,
            hidden: false,
        },
        digest_time: 5,
        global: 0x0BAD_F00D,
        repos: std::collections::BTreeMap::from([(7, 0x1234_5678)]),
    }
}

/// A `SCOPE` comes back as it was written, and an open's stamps start above every stamp in it.
#[test]
fn a_scope_comes_back_whole_and_the_counter_passes_its_stamps() {
    let stored = full_scope();
    let mut bytes = vec![0u8; HEADER];
    bytes.extend(stored.encode());
    bytes.extend(Commit::default().encode());
    let (read, _) = records::replay(&bytes);
    assert_eq!(read[0].1, Record::Scope(stored.clone()));
    assert_eq!(stored.newest_stamp(), 950);

    // A `SCOPE` carrying a `written: Some(...)` override round-trips too (DATED_WRITTEN flag).
    let mut with_written = stored.clone();
    with_written.dates.entries.push(Dated {
        path: vec!["APP".into(), ".GIT".into()],
        written: Some(vec![b"APP".to_vec(), b".git".to_vec()]),
        since: 120,
        marked: 950,
    });
    let mut bytes_w = vec![0u8; HEADER];
    bytes_w.extend(with_written.encode());
    bytes_w.extend(Commit::default().encode());
    let (read_w, _) = records::replay(&bytes_w);
    assert_eq!(read_w[0].1, Record::Scope(with_written));

    let mut fake = Fake::new(1);
    let index = first(&mut fake, scope());
    let list = list_of(&index, &fake);
    let store = ended(index, &mut fake);
    let (at, len, _) = frames(&list)[0];
    let mut dated = list[..at].to_vec();
    dated.extend(stored.encode());
    dated.extend(&list[at + len..]);
    let (fake, mut index) = opened_on(&store, &dated);
    assert_eq!(paths(&index, &fake), ["C:\\D\\a.txt", "C:\\top.txt"]);
    let stamp = index.take_stamp(0);
    assert!(stamp > 950, "the first stamp after the open is {stamp}");
}

fn a_repl() -> Repl {
    Repl {
        header: Header {
            key: 2,
            parent: 1,
            name: Vec::new(),
            path: Vec::new(),
            time: 9,
            hidden: false,
            outcome: Outcome::Listed,
            case_sensitive: true,
            stamp: 41,
        },
        whole: false,
        changed: vec![
            file("f", 1),
            folder("g", 9),
            folder("h", 10),
            folder("i", 11),
        ],
        removed: vec![b"old".to_vec()],
        total: 7,
        dates: vec![(1, 5, 6), (2, 0, 8)],
    }
}

/// A record with stamps comes back as it was written, is as long as it says, and reads in place
/// as it decodes.
#[test]
fn a_record_s_stamps_come_back_and_read_in_place() {
    let repl = a_repl();
    let framed = repl.encode();
    assert_eq!(framed.len(), repl.encoded_len());
    let mut list = vec![0u8; HEADER];
    list.extend(&framed);
    list.extend(Commit::default().encode());
    let at = HEADER as u64;
    let (read, _) = records::replay(&list);
    assert_eq!(read[0], (at, Record::Repl(repl.clone())));

    let (header, whole, total) = records::repl_header_at(&list, at).expect("a header");
    assert_eq!((header, whole, total), (repl.header.clone(), false, 7));
    let (entries, names, len) = records::repl_item_offsets(&list, at).expect("its items");
    assert_eq!(len as usize, framed.len());
    let stamps = [(0, 0), (5, 6), (0, 8), (0, 0)];
    assert_eq!(entries.len(), 4);
    for (index, entry) in entries.iter().enumerate() {
        let want = &repl.changed[index];
        let (placed, entered) = stamps[index];
        assert_eq!(
            records::repl_entry_at(&list, at, *entry),
            Some((want.clone(), placed, entered))
        );
        assert_eq!(
            records::repl_entry_name_at(&list, at, *entry),
            Some(want.name.as_slice())
        );
    }
    assert_eq!(names.len(), 1);
    assert_eq!(
        records::repl_removed_name_at(&list, at, names[0]),
        Some(&b"old"[..])
    );
    assert_eq!(records::repl_header_at(&list, at + u64::from(len)), None);
}

/// A `COMMIT` carries its pending set, every bit of a key and the deep flag; a list header, one
/// sector whatever is pending, does not.
#[test]
fn a_commit_carries_its_pending_set() {
    let commit = Commit {
        stamps: 12,
        flags: records::COMMIT_CRAWL,
        since: 34,
        pending: vec![(7, true), (u64::MAX, false), (1 << 63, true)],
        ..Commit::default()
    };
    let mut list = vec![0u8; HEADER];
    list.extend(commit.encode());
    let (read, end) = records::replay(&list);
    assert_eq!(read[0].1, Record::Commit(commit.clone()));
    assert_eq!(end as usize, list.len());
    let header = ListHeader {
        unit: 3,
        base: 4,
        list: 5,
        floor: 6,
        last: Commit {
            pending: (0..1_000).map(|key| (key, false)).collect(),
            ..commit.clone()
        },
    };
    let bytes = header.encode();
    assert_eq!(bytes.len(), HEADER);
    assert!(
        ListHeader::decode(&bytes).is_some(),
        "the pending set ran past the header's sector"
    );
    let read = ListHeader::decode(&bytes).expect("a header");
    assert_eq!((read.unit, read.base, read.list, read.floor), (3, 4, 5, 6));
    assert!(read.last.pending.is_empty());
    assert_eq!((read.last.stamps, read.last.since), (12, 34));
}

/// Every thing this version does not write makes its record invalid, and the replay ends there.
#[test]
fn the_decoder_refuses() {
    let body = |framed: Vec<u8>| framed[8..].to_vec();
    let kept = |one: &[u8]| {
        let mut list = vec![0u8; HEADER];
        list.extend(records::frame(one));
        list.extend(Commit::default().encode());
        records::replay(&list).0.len()
    };
    // The kind byte of the first entry, a file, and of the second, a folder with both stamps.
    let (one, two) = (48, 60);
    let repl = body(a_repl().encode());
    assert_eq!(repl[one], Kind::File as u8);
    assert_eq!(repl[two], Kind::Folder as u8 | 0x30);
    assert_eq!(kept(&repl), 2, "a good REPL");
    let mut refused: Vec<(String, Vec<u8>)> = Vec::new();
    for kind in [Kind::File, Kind::Rule, Kind::Probe] {
        // The kind alone is good; with a stamp's bit and a stamp it is not.
        let mut bytes = repl.clone();
        bytes[one] = kind as u8;
        assert_eq!(kept(&bytes), 2, "a good {kind:?}");
        for bit in [0x10, 0x20] {
            let mut bytes = bytes.clone();
            bytes[one] |= bit;
            bytes.splice(one + 9..one + 9, 1u64.to_le_bytes());
            refused.push((format!("a stamp {bit:#x} on {kind:?}"), bytes));
        }
    }
    let mut edit = |what: &str, from: &[u8], change: &dyn Fn(&mut Vec<u8>)| {
        let mut bytes = from.to_vec();
        change(&mut bytes);
        refused.push((what.to_string(), bytes));
    };
    edit("0x40", &repl, &|bytes| bytes[one] |= 0x40);
    edit("kind 7", &repl, &|bytes| bytes[one] = 7);
    edit("a placed of 0", &repl, &|bytes| {
        bytes[two + 17..two + 25].fill(0)
    });
    edit("an entered of 0", &repl, &|bytes| {
        bytes[two + 25..two + 33].fill(0)
    });
    edit("a byte after a REPL", &repl, &|bytes| bytes.push(0));

    let commit = body(
        Commit {
            pending: vec![(7, true)],
            ..Commit::default()
        }
        .encode(),
    );
    assert_eq!(kept(&commit), 2, "a good COMMIT");
    let last = commit.len() - 1;
    edit("a pending flag", &commit, &|bytes| bytes[last] = 2);
    edit("a byte after a COMMIT", &commit, &|bytes| bytes.push(0));

    let scope = body(full_scope().encode());
    assert_eq!(kept(&scope), 2, "a good SCOPE");
    let bad = scope
        .windows(3)
        .position(|bytes| bytes == b"BAD")
        .expect("the excluded name");
    edit("a SCOPE's minor", &scope, &|bytes| bytes[1] = 1);
    edit("a SCOPE's flag", &scope, &|bytes| bytes[2] |= 128);
    edit("a fingerprint of 0", &scope, &|bytes| bytes[19..23].fill(0));
    edit("a REPOS count of 0", &scope, &|bytes| {
        let len = bytes.len();
        bytes.truncate(len - 16);
        bytes.extend(0u32.to_le_bytes());
    });
    edit("a root's flag", &scope, &|bytes| bytes[25] |= 2);
    edit("a folded name", &scope, &|bytes| bytes[bad] = 0xFF);
    edit("a byte after a SCOPE", &scope, &|bytes| bytes.push(0));
    for (what, bytes) in refused {
        // The COMMIT after it does not count: it follows nothing that does.
        assert_eq!(kept(&bytes), 0, "{what} was read");
    }
}

/// A root or an exclusion falls in the deepest mount that starts it; an exclusion at or above a
/// mount excludes the unit's root; an implicit root clears nothing.
#[test]
fn resolve_gives_each_path_to_its_deepest_mount() {
    let mounts = [(0, "C:"), (1, "C:\\Mnt"), (2, "D:"), (3, "")];
    let settings = Scope {
        roots: vec!["C:\\".into(), "c:/mnt/Foo".into(), "D:\\x\\Y".into()],
        implicit: vec!["D:\\".into()],
        excluded: vec![
            "C:\\mnt\\Deep\\In".into(),
            "C:\\Users\\Foo\\".into(),
            "D:\\".into(),
            "\\".into(),
        ],
        drop_system: true,
        ..scope()
    };
    let name = |text: &str| text.as_bytes().to_vec();
    let folded = |names: &[&str]| names.iter().map(|one| one.to_string()).collect::<Vec<_>>();
    let c = resolve(&settings, &mounts, 0).expect("C:");
    assert_eq!(c.roots.len(), 1);
    assert_eq!((c.roots[0].names.len(), c.roots[0].clears), (0, true));
    assert_eq!(c.excluded.paths(), [folded(&["USERS", "FOO"])]);
    assert!(c.drop_system && !c.excluded.root());
    let mnt = resolve(&settings, &mounts, 1).expect("the folder mount");
    assert_eq!(mnt.roots.len(), 1);
    assert_eq!(mnt.roots[0].names, [name("Foo")]);
    assert_eq!(mnt.roots[0].written, 1);
    assert_eq!(mnt.excluded.paths(), [folded(&["DEEP", "IN"])]);
    let data = resolve(&settings, &mounts, 2).expect("D:");
    assert_eq!(data.roots[0].names, [name("x"), name("Y")]);
    assert_eq!(
        (data.roots[1].names.len(), data.roots[1].clears),
        (0, false)
    );
    assert_eq!(data.roots[1].written, 3);
    assert!(data.excluded.root());
    assert_eq!(resolve(&settings, &mounts, 3), None, "a unit with no mount");
    // Above a folder mount: the mount's root is excluded too.
    let above = resolve(&excluding(&["C:\\"]), &mounts, 1).expect("the folder mount");
    assert!(above.excluded.root());
    // A unit with no mount keeps the scope it has, and every unit its versions.
    let kept = in_force(&settings, &mounts, 3, Some(&full_scope()));
    assert_eq!(kept, full_scope());
    let moved = in_force(&settings, &mounts, 0, Some(&full_scope()));
    assert_eq!(moved.scope, c);
    assert_eq!((moved.noise_version, moved.digest_time), (3, 5));
    assert_eq!(in_force(&settings, &mounts, 0, None).noise_version, 1);
}

/// A rebuild's base holds the digest of the scope at its snapshot: the roots and the system bit,
/// never an exclusion. Another version of the header is not read.
#[test]
fn a_base_holds_its_scope_s_digest() {
    let mounts = [(0, "C:")];
    let digest = |scope: &Scope| resolve(scope, &mounts, 0).expect("C:").digest();
    let named = Scope {
        roots: vec!["C:\\".into(), "C:\\D".into()],
        ..scope()
    };
    let implicit = Scope {
        implicit: vec!["C:\\D".into()],
        ..scope()
    };
    let system = Scope {
        drop_system: true,
        ..scope()
    };
    let all = [
        digest(&scope()),
        digest(&named),
        digest(&implicit),
        digest(&system),
    ];
    for (at, one) in all.iter().enumerate() {
        assert!(!all[..at].contains(one), "digest {at} is another's");
    }
    assert_eq!(digest(&excluding(&["C:\\A"])), digest(&scope()));
    let folded = Scope {
        roots: vec!["c:/".into(), "C:\\d".into()],
        ..scope()
    };
    assert_eq!(digest(&folded), digest(&named));

    let mut fake = Fake::new(1);
    let mut index = first(&mut fake, named.clone());
    let made = build::read(&fake.store, 0, 0, true).expect("the first base");
    assert_eq!(made.header.digest, digest(&named));
    index
        .set_scope(&mut fake, implicit.clone())
        .expect("a new scope");
    settle(&mut index, &mut fake);
    let built = build::read(&fake.store, 0, 1, true).expect("the new base");
    assert_eq!(built.header.digest, digest(&implicit));

    let mut bytes = built.header.encode();
    assert_eq!(base::Header::decode(&bytes), Some(built.header.clone()));
    let end = bytes.len() - 4;
    bytes[4..8].copy_from_slice(&1u32.to_le_bytes());
    let crc = records::crc32(&bytes[..end]);
    bytes[end..].copy_from_slice(&crc.to_le_bytes());
    assert_eq!(base::Header::decode(&bytes), None, "version 1 was read");
}

/// `CURRENT` carries when its unit was first seen absent; one without it is not read.
#[test]
fn current_carries_when_its_unit_went() {
    let current = Current {
        unit: 1,
        base: 2,
        list: 3,
        absent_since: 1_700_000_000_000,
    };
    let bytes = current.encode();
    assert_eq!(Current::decode(&bytes), Some(current));
    let short = records::frame(&bytes[8..28]);
    assert_eq!(Current::decode(&short), None);
}

// ------------------------------------------------------------------ the build in steps

/// 12 folders of 40 files each (or as many as asked), every third inside the one before it.
struct Kids(Vec<Vec<Entry>>);

impl Kids {
    fn new() -> Self {
        Kids::of(40)
    }

    fn of(files: u32) -> Self {
        let mut kids: Vec<Vec<Entry>> = vec![Vec::new(); 13];
        for at in 1..=12usize {
            let above = if at % 3 == 0 { at - 1 } else { 0 };
            kids[above].push(folder(&format!("D{at:02}"), at as u64 + 1));
            for one in 0..files {
                let name = format!("a name long enough {one:03} in {at}.txt");
                kids[at].push(file(&name, 1 + (one * 7) % 31));
            }
        }
        for one in &mut kids {
            one.sort_by(|a, b| a.name.cmp(&b.name));
        }
        Kids(kids)
    }
}

impl Live for Kids {
    fn content(
        &mut self,
        _io: &dyn Storage,
        key: u64,
    ) -> Result<Option<FolderContent>, StoreError> {
        Ok(Some(FolderContent {
            outcome: Outcome::Listed,
            case_sensitive: false,
            entries: self.0[key as usize - 1].clone(),
        }))
    }
}

/// A plan whose sorts spill at `run_bytes`.
fn plan(run_bytes: usize) -> Plan {
    Plan {
        unit: 0,
        n: 1,
        root: 1,
        roots: vec![1],
        demote_system: true,
        system_hash: base::system_hash(),
        noise_version: 1,
        defaults_version: 1,
        digest: 77,
        run_bytes,
        attempt: 0,
        mem_check_bytes: 4096,
    }
}

fn base_files(store: &FakeStore) -> Vec<(String, Vec<u8>)> {
    build::files_of(0, 1)
        .into_iter()
        .map(|name| {
            let bytes = store.read(&name).expect("a base file");
            (name, bytes)
        })
        .collect()
}

/// Nothing of the build is left: no scratch file and no mapping.
fn holds_nothing(store: &FakeStore) -> bool {
    store.maps_held() == 0 && !store.files().iter().any(|file| file.contains("\\build-"))
}

/// A base built one folder a step equals one built at once, byte for byte, spilling or not; a
/// step closes at most its folders, and a job that ended takes no step.
#[test]
fn a_build_in_steps_equals_one_at_once() {
    for run_bytes in [4096, 8 << 20] {
        let mut whole = FakeStore::new(1);
        let (header, built) =
            build::build(&mut whole, &plan(run_bytes), &mut Kids::new()).expect("a build");
        assert_eq!(
            (header.folders, header.entries, header.digest),
            (13, 492, 77)
        );
        assert_eq!(built.runs > 0, run_bytes == 4096, "{} runs", built.runs);
        assert!(holds_nothing(&whole));
        for folders in [1, 5] {
            let mut store = FakeStore::new(1);
            let mut job = BuildJob::new(plan(run_bytes));
            let mut live = Kids::new();
            let mut steps = 0;
            let (stepped, _) = loop {
                steps += 1;
                match job
                    .step(&mut store, &mut live, &mut || State::Calm, folders)
                    .expect("a step")
                {
                    Progress::Working => {}
                    Progress::Done(header, built) => break (header, built),
                    Progress::Abandoned => panic!("abandoned in Calm"),
                }
            };
            assert_eq!(stepped, header);
            assert_eq!(
                base_files(&store),
                base_files(&whole),
                "{folders} folders a step"
            );
            assert!(holds_nothing(&store));
            // The start, the walk of 13 folders (its last step sees it is done), and seven more
            // (ranks, times, sizes, joins, keys, terms, header).
            let walk = 13usize.div_ceil(folders) + usize::from(13 % folders == 0);
            assert_eq!(steps, 1 + walk + 7, "{folders} folders a step");
            assert_eq!(
                job.step(&mut store, &mut live, &mut || State::Calm, 1)
                    .map(|_| ()),
                Err(StoreError::Missing)
            );
        }
    }
}

/// Memory Critical at any reading, between two steps or inside one, abandons the build, which
/// holds nothing then.
#[test]
fn a_build_abandons_at_critical_and_holds_nothing() {
    let mut abandoned = 0;
    let mut inside = 0;
    let mut ranks_inside = 0;
    for at in 0u32.. {
        let mut store = FakeStore::new(1);
        let mut job = BuildJob::new(plan(4096));
        let mut live = Kids::new();
        let mut asked = 0;
        let ended = loop {
            let mut in_step = 0;
            let mut memory = || {
                asked += 1;
                in_step += 1;
                if asked > at {
                    State::Critical
                } else {
                    State::Calm
                }
            };
            match job
                .step(&mut store, &mut live, &mut memory, 5)
                .expect("a step")
            {
                Progress::Working => {}
                Progress::Abandoned => {
                    inside += u32::from(in_step > 1);
                    // The rank pass has begun: its first file is there.
                    let ranks = store.exists(&build::files_of(0, 1)[0]);
                    ranks_inside += u32::from(in_step > 1 && ranks);
                    break true;
                }
                Progress::Done(..) => break false,
            }
        };
        assert!(holds_nothing(&store), "reading {at}: it holds something");
        if !ended {
            break;
        }
        abandoned += 1;
        assert_eq!(
            job.step(&mut store, &mut live, &mut || State::Calm, 5)
                .map(|_| ()),
            Err(StoreError::Missing)
        );
    }
    assert!(abandoned >= 12, "only {abandoned} readings");
    assert!(inside >= 3, "only {inside} of them inside a step");
    assert!(
        ranks_inside >= 3,
        "only {ranks_inside} of them inside the rank pass"
    );
}

/// Under Pressure the sorts a build has not begun take runs of 1 MB, and its base is the same.
#[test]
fn a_build_under_pressure_takes_smaller_runs() {
    let mut calm = FakeStore::new(1);
    let (_, whole) =
        build::build(&mut calm, &plan(8 << 20), &mut Kids::of(1_700)).expect("a build");
    let mut store = FakeStore::new(1);
    let mut job = BuildJob::new(plan(8 << 20));
    let mut live = Kids::of(1_700);
    assert_eq!(job.run_bytes(), 8 << 20);
    let pressed = loop {
        match job
            .step(&mut store, &mut live, &mut || State::Pressure, 100)
            .expect("a step")
        {
            Progress::Working => assert_eq!(job.run_bytes(), build::PRESSURE_RUN),
            Progress::Done(_, built) => break built,
            Progress::Abandoned => panic!("abandoned in Pressure"),
        }
    };
    assert!(
        pressed.runs > whole.runs,
        "{} runs under Pressure, {} in Calm",
        pressed.runs,
        whole.runs
    );
    assert_eq!(base_files(&store), base_files(&calm));
}

// ------------------------------------------------------------------ the tail of a rebuild

/// A listing that came during a rebuild is laid over the base the rebuild made: the name it took
/// away, which only the new base holds, answers no more.
#[test]
fn a_tail_is_laid_over_the_new_base() {
    let mut fake = Fake::new(1);
    let mut index = first(&mut fake, scope());
    index.step(&mut fake).expect("the merge");
    assert!(batch(&mut index, &mut fake, vec![d(&["b.txt"])]));
    settle(&mut index, &mut fake);
    assert_eq!(
        index.pair(0).expect("a pair").0,
        1,
        "the rebuild did not install"
    );
    assert_eq!(paths(&index, &fake), ["C:\\D\\b.txt", "C:\\top.txt"]);
}

// ------------------------------------------------------------------ the base mapped

/// Every reader of a base answers from its mapped files what it answers from their bytes.
#[test]
fn a_mapped_base_reads_as_its_files() {
    let mut store = FakeStore::new(1);
    build::build(&mut store, &plan(8 << 20), &mut Kids::new()).expect("a build");
    let held = build::read(&store, 0, 1, true).expect("the base reads");
    let mapped = base::Base::open_mapped(&mut store, None, 0, 1, true)
        .expect("the store reads")
        .expect("the base reads");
    assert_eq!((mapped.checked, held.checked), (held.bytes(), held.bytes()));
    let files = base_files(&store)
        .iter()
        .filter(|(name, bytes)| !name.ends_with("header.bin") && !bytes.is_empty())
        .count();
    assert_eq!((mapped.maps().len(), store.maps_held()), (files, files));
    assert!(held.maps().is_empty());
    let (one, two) = (
        mapped.view(&store).expect("a view"),
        held.view(&store).expect("a view"),
    );
    assert_eq!((one.entries(), one.folders()), (492, 13));
    for rank in 0..492 {
        let (a, b) = (one.entry(rank), two.entry(rank));
        assert_eq!(
            (a.folder, a.name, a.kind, a.flags, a.time, a.kib),
            (b.folder, b.name, b.kind, b.flags, b.time, b.kib)
        );
        assert_eq!(one.sig(rank), two.sig(rank));
        assert_eq!(
            (one.xh(rank), one.prank(rank)),
            (two.xh(rank), two.prank(rank))
        );
        assert_eq!(
            (one.time_rank(rank), one.tpos(rank)),
            (two.time_rank(rank), two.tpos(rank))
        );
    }
    for ordinal in 0..13 {
        let key = one.folder_key(ordinal);
        assert_eq!(key, two.folder_key(ordinal));
        assert_eq!(
            (one.ordinal(key), two.ordinal(key)),
            (Some(ordinal), Some(ordinal))
        );
        assert_eq!(one.sub(ordinal), two.sub(ordinal));
        assert_eq!(one.folder_parent(ordinal), two.folder_parent(ordinal));
        assert_eq!(one.folder_facts(ordinal), two.folder_facts(ordinal));
        assert_eq!(one.items(ordinal), two.items(ordinal));
        assert_eq!(one.base_children(ordinal), two.base_children(ordinal));
        for (rank, entry) in one.base_children(ordinal) {
            assert_eq!(one.child(ordinal, &entry.name), Some(rank));
        }
    }
}

/// Every mapping the index should hold between jobs: what its publish names, and its tables'.
fn maps(index: &Index) -> usize {
    let shared = index.shared();
    let shared = shared.read().unwrap_or_else(|e| e.into_inner());
    let units = &shared.mapped.as_ref().expect("a publish").units;
    let held = |unit: u32| index.tables(unit).expect("tables").maps_held();
    let pairs: usize = units
        .iter()
        .map(|view| view.maps.len() + held(view.unit))
        .sum();
    pairs + shared.scan.maps_held()
}

/// The scan array's files the store names.
fn scan_files(fake: &Fake) -> usize {
    let files = fake.store.files();
    files
        .iter()
        .filter(|file| file.starts_with("scan-"))
        .count()
}

/// The units of the first two whose dates table holds a child: each has a `t-dates` file, the
/// others none.
fn dated_units(index: &Index) -> usize {
    (0..2)
        .filter(|unit| index.tables(*unit).is_some_and(|tables| tables.dated() > 0))
        .count()
}

/// The tables' files the store names.
fn table_files(fake: &Fake) -> usize {
    let files = fake.store.files();
    files.iter().filter(|file| file.contains("\\t-")).count()
}

/// Where each mapped file of the published pair is, and each fault range, both sorted.
fn places(index: &Index, fake: &Fake) -> (Vec<(usize, usize)>, Vec<(usize, usize)>) {
    let shared = index.shared();
    let shared = shared.read().unwrap_or_else(|e| e.into_inner());
    let maps = &shared.mapped.as_ref().expect("a publish").units[0].maps;
    let mut files: Vec<(usize, usize)> = maps
        .iter()
        .map(|map| {
            let file = fake.store.mapped(*map).expect("a mapping");
            (file.as_ptr() as usize, file.len())
        })
        .collect();
    files.sort_unstable();
    let mut ranges: Vec<(usize, usize)> = fake
        .faults
        .ranges
        .iter()
        .map(|(_, start, len)| (*start, *len))
        .collect();
    ranges.sort_unstable();
    (files, ranges)
}

/// After any number of rebuilds and rewrites the index maps its installed base's files and its
/// list, each with its range, its tables, and nothing else. A process's end leaves no range.
#[test]
fn a_base_s_mappings_and_ranges_are_its_own() {
    let mut fake = Fake::new(1);
    let mut index = first(&mut fake, scope());
    assert_eq!(fake.faults.ranges.len(), 1, "a base in memory has a range");
    let check = |index: &mut Index, fake: &mut Fake, rebuild: bool, round: usize| {
        index.start(rebuild);
        settle(index, fake);
        let (files, ranges) = places(index, fake);
        assert!(files.len() > 1, "round {round}: no base is mapped");
        assert_eq!(
            files, ranges,
            "round {round}: the ranges are not the files'"
        );
        assert_eq!(fake.store.maps_held(), maps(index), "round {round}");
        let name = format!("n{round:02}.txt");
        assert!(batch(index, fake, vec![d(&["a.txt", &name])]));
        assert_eq!(paths(index, fake).len(), 3, "round {round}");
    };
    for round in 0..20 {
        check(&mut index, &mut fake, true, round);
    }
    assert_eq!(
        index.pair(0).expect("a pair").0,
        20,
        "a rebuild did not install"
    );
    for round in 20..40 {
        check(&mut index, &mut fake, false, round);
    }
    let (n, k, _) = index.pair(0).expect("a pair");
    assert_eq!((n, k), (20, 20), "a rewrite did not install");
    fake.process_ended();
    assert!(
        fake.faults.ranges.is_empty(),
        "a range outlived its process"
    );
}

/// A new base that does not read back is withdrawn with nothing of it left mapped or registered,
/// and the next rebuild writes it again.
#[test]
fn a_base_that_does_not_read_back_is_let_go() {
    let mut fake = Fake::new(1);
    let mut index = first(&mut fake, scope());
    let shown = paths(&index, &fake);
    step_to(&mut index, &mut fake, 3);
    let nodes = base::file_name(0, 1, "nodes.bin");
    fake.store
        .write(&nodes, 0, &[0xEE])
        .expect("the corruption");
    let held = (fake.store.maps_held(), fake.faults.ranges.len());
    index.step(&mut fake).expect("the read-back");
    assert!(
        index.job().is_none(),
        "a corrupt base is kept: {:?}",
        index.job()
    );
    let now = (fake.store.maps_held(), fake.faults.ranges.len());
    assert_eq!(
        now, held,
        "its files are still mapped, or its ranges still there"
    );
    assert_eq!(paths(&index, &fake), shown);
    index.start(true);
    settle(&mut index, &mut fake);
    assert_eq!(
        index.pair(0).expect("a pair").0,
        1,
        "the next rebuild did not install"
    );
    assert_eq!(paths(&index, &fake), shown);
}

/// Once its store stopped, nothing the index reads panics: every reader answers the stop, and the
/// search side answers nothing.
#[test]
fn a_stop_ends_every_read() {
    let mut fake = Fake::new(1);
    let mut index = first(&mut fake, scope());
    settle(&mut index, &mut fake);
    index
        .set_scope(&mut fake, excluding(&["C:\\D"]))
        .expect("an exclusion");
    fake.store.stop(StopKind::Kill);
    let tables = index.tables(0).expect("tables");
    assert_eq!(
        tables.read(&fake.store).map(|_| ()),
        Err(StoreError::Stopped)
    );
    assert_eq!(
        tables.base.view(&fake.store).map(|_| ()),
        Err(StoreError::Stopped)
    );
    assert_eq!(index.parts(&fake).map(|_| ()), Err(StoreError::Stopped));
    assert!(index.describe(&fake.store, 0, &[]).contains("Stopped"));
    let search = index.search();
    assert!(search.rows(&fake.store).is_none());
    assert!(search
        .query(&fake.store, "top", &[], 10, 0, 0, true)
        .is_empty());
    assert!(search.liveness(&fake.store).is_err());
    let unit = UnitBatch {
        unit: 0,
        listings: vec![d(&["b.txt"])],
        cursor: None,
    };
    assert_eq!(index.batch(&mut fake, vec![unit]), Err(StoreError::Stopped));
    assert_eq!(
        index.set_scope(&mut fake, scope()),
        Err(StoreError::Stopped)
    );
    index.start(true);
    assert_eq!(index.step(&mut fake), Err(StoreError::Stopped));
}

// ------------------------------------------------------------------ the tables mapped

/// Random listings, whole ones among them, over a base: the tables' files answer each folder's
/// content, stamp and children as the listings said, and tables replayed from the list answer
/// the same.
#[test]
fn the_tables_hold_what_their_records_say() {
    let mut store = FakeStore::new(3);
    build::build(&mut store, &plan(8 << 20), &mut Kids::of(6)).expect("a build");
    let base = Arc::new(build::read(&store, 0, 1, false).expect("the base reads"));
    let list = storage::list_name(0, 1, 0);
    store.create(&list, false).expect("a list");
    store.set_len(&list, 4 << 20).expect("its length");
    let map = store.map(&list, true).expect("its mapping");
    let mut tables = Tables::new(0, base.clone(), 1);
    tables.list = Some((map, None));
    let mut said: BTreeMap<u64, Vec<Entry>> = BTreeMap::new();
    for key in 1..=13u64 {
        let content = tables.read(&store).expect("a read").content(key);
        said.insert(key, content.expect("a base folder"));
    }
    let mut rng = Rng::new(7);
    let mut written: Vec<(u64, Repl)> = Vec::new();
    let mut at = HEADER as u64;
    for step in 0..2_000u64 {
        let key = if rng.one_in(4) {
            100 + rng.below(70) as u64
        } else {
            1 + rng.below(13) as u64
        };
        let mut now = said.get(&key).cloned().unwrap_or_default();
        now.retain(|_| !rng.one_in(6));
        for entry in &mut now {
            if rng.one_in(5) {
                entry.time += 1;
            }
        }
        for _ in 0..rng.below(4) {
            let name = format!("n{:02}", rng.below(60));
            if !now.iter().any(|entry| entry.name == name.as_bytes()) {
                now.push(file(&name, 5));
            }
        }
        now.sort_by(|a, b| a.name.cmp(&b.name));
        let stamp = step + 2;
        let prepared = {
            let read = tables.read(&store).expect("a read");
            let name = format!("N{key}").into_bytes();
            let header = read.header(key).unwrap_or_else(|| {
                index::header(key, 1, &name, &[name.clone()], Outcome::Listed, false)
            });
            let header = Header { stamp, ..header };
            read.prepare(&header, &now, &|_| false, &mut 0)
        };
        match prepared {
            Some(mut repl) => {
                if rng.one_in(10) {
                    repl.whole = true;
                    repl.changed = now.clone();
                    repl.removed.clear();
                }
                tables
                    .reserve_for(&mut store, std::slice::from_ref(&repl))
                    .expect("room");
                store.write(&list, at, &repl.encode()).expect("a record");
                tables.apply(&mut store, &[(at, &repl)]).expect("applied");
                let len = repl.encoded_len() as u64;
                written.push((at, repl));
                at += len;
            }
            None => tables.stamp(&mut store, &[(key, stamp)]).expect("a stamp"),
        }
        said.insert(key, now);
        let read = tables.read(&store).expect("a read");
        assert_eq!(
            read.content(key).as_ref(),
            said.get(&key),
            "step {step}: folder {key}"
        );
        assert_eq!(read.content_stamp(key), stamp, "step {step}: folder {key}");
        assert!(read.known(key));
    }
    assert_eq!(tables.maps_held(), 3, "the tables are not in their files");
    assert!(tables.records() > 64, "no table grew: {}", tables.records());
    let bytes = store.read(&list).expect("the list");
    let mut held = Tables::new(0, base.clone(), 1);
    {
        let view = base.view(&store).expect("a view");
        for (at, repl) in &written {
            assert!(held.replay(&view, &bytes, repl, *at), "a record at {at}");
        }
        let held = held.over(view, &bytes).expect("in memory");
        let read = tables.read(&store).expect("a read");
        assert_eq!(read.folders.keys().count(), tables.records());
        for (key, content) in &said {
            assert_eq!(read.content(*key).as_ref(), Some(content), "folder {key}");
            assert_eq!(read.overlay(*key), held.overlay(*key), "folder {key}");
            let differs = read.differs(*key);
            assert_eq!(differs.len(), read.overlay(*key).len(), "folder {key}");
            for (one, (name, change)) in differs.iter().zip(read.overlay(*key)) {
                assert_eq!((one.name, one.at), (name, change.at), "folder {key}");
                let entry = one.entry.map(|entry| Entry {
                    name: entry.name.to_vec(),
                    kind: entry.kind,
                    hidden: entry.hidden,
                    kib: entry.kib,
                    time: entry.time,
                    key: entry.key,
                });
                assert_eq!(entry, change.entry, "folder {key}");
            }
            for entry in content {
                assert_eq!(read.child(*key, &entry.name).as_ref(), Some(entry));
            }
            assert_eq!(read.child(*key, b"no such name"), None);
        }
    }
    tables.close(&mut store).expect("the end");
    store.unmap(map);
    assert!(holds_nothing(&store));
    assert!(
        !store.files().iter().any(|file| file.contains("\\t-")),
        "a table's file is left"
    );
}

/// A table whose file cannot be made stays in memory and answers the same; with room it moves
/// to its file. Equal stamps grow their table alone.
#[test]
fn a_table_without_its_file_answers_from_memory() {
    let mut store = FakeStore::new(4);
    build::build(&mut store, &plan(8 << 20), &mut Kids::of(6)).expect("a build");
    let base = Arc::new(build::read(&store, 0, 1, false).expect("the base reads"));
    let mut tables = Tables::new(0, base, 1);
    store.full = true;
    let stamps: Vec<(u64, u64)> = (1..=200).map(|key| (key, key + 7)).collect();
    tables.stamp(&mut store, &stamps).expect("the stamps");
    assert_eq!(
        (tables.maps_held(), tables.stamped(), tables.written()),
        (0, 200, 0)
    );
    let read = tables.read(&store).expect("a read");
    assert!(stamps
        .iter()
        .all(|(key, stamp)| read.content_stamp(*key) == *stamp));
    store.full = false;
    tables.settle(&mut store).expect("a file");
    assert_eq!((tables.maps_held(), tables.records()), (1, 0));
    assert_eq!(
        tables.bytes(&store),
        512 * 16,
        "not 200 stamps at three quarters of their slots"
    );
    let read = tables.read(&store).expect("a read");
    assert!(stamps
        .iter()
        .all(|(key, stamp)| read.content_stamp(*key) == *stamp));
    assert_eq!(read.stamps.iter().count(), 200);
    // A growth that does not fit takes the table to memory: an equal listing is never refused.
    store.full = true;
    let more: Vec<(u64, u64)> = (201..=500).map(|key| (key, 9)).collect();
    tables.stamp(&mut store, &more).expect("the stamps");
    assert_eq!((tables.maps_held(), tables.stamped()), (0, 500));
    store.full = false;
    tables.stamp(&mut store, &more[..1]).expect("a stamp");
    assert_eq!((tables.maps_held(), tables.stamped()), (1, 500));
    let read = tables.read(&store).expect("a read");
    assert!(stamps
        .iter()
        .all(|(key, stamp)| read.content_stamp(*key) == *stamp));
    tables.close(&mut store).expect("the end");
    assert!(holds_nothing(&store));
    assert!(
        !store.files().iter().any(|file| file.contains("\\t-")),
        "a table's file is left"
    );
}

/// A table's write that fails past the `COMMIT`, whichever it is: the batch stands, the tables
/// are built again from the list, nothing is leaked, and a reopen answers the same.
#[test]
fn a_table_write_failing_after_the_commit_keeps_the_index_whole() {
    let mut failed = 0;
    for nth in 0..16 {
        let mut fake = Fake::new(1);
        let mut index = first(&mut fake, scope());
        settle(&mut index, &mut fake);
        assert!(batch(&mut index, &mut fake, vec![d(&["a.txt", "b.txt"])]));
        // An equal listing: its stamp is in no list.
        assert!(!batch(&mut index, &mut fake, vec![root()]));
        let end = index.pair(0).expect("a pair").2;
        let stamped = index.tables(0).expect("tables").stamped();
        fake.store.fail_table_write = Some(nth);
        assert!(batch(&mut index, &mut fake, vec![d(&["b.txt", "c.txt"])]));
        let made = fake.store.fail_table_write.take().is_none();
        if !made || index.counts.reloads == 0 {
            // Past the tables' writes: the scan's, which reload nothing.
            assert_eq!(index.counts.reloads, 0);
            break;
        }
        failed += 1;
        assert_eq!(
            index.counts.reloads, 1,
            "write {nth}: the tables were not built again"
        );
        assert!(
            index.pair(0).expect("a pair").2 > end,
            "write {nth}: the batch is gone"
        );
        assert_eq!(
            index.tables(0).expect("tables").stamped(),
            stamped,
            "write {nth}"
        );
        let shown = ["C:\\D\\b.txt", "C:\\D\\c.txt", "C:\\top.txt"];
        assert_eq!(paths(&index, &fake), shown, "write {nth}");
        assert_eq!(
            (fake.store.maps_held(), table_files(&fake)),
            (maps(&index), 3)
        );
        assert!(batch(&mut index, &mut fake, vec![d(&["c.txt", "e.txt"])]));
        let shown = ["C:\\D\\c.txt", "C:\\D\\e.txt", "C:\\top.txt"];
        assert_eq!(paths(&index, &fake), shown, "write {nth}: the next batch");
        fake.store = ended(index, &mut fake);
        fake.process_ended();
        let index = open(&mut fake);
        assert_eq!(paths(&index, &fake), shown, "write {nth}: a reopen");
    }
    assert!(
        failed >= 3,
        "only {failed} table writes followed the COMMIT"
    );
}

/// A full disk opens an index, its tables in memory; they move to their files once there is room.
#[test]
fn the_tables_stay_in_memory_on_a_full_disk() {
    let mut fake = Fake::new(1);
    let mut index = first(&mut fake, scope());
    settle(&mut index, &mut fake);
    assert!(batch(&mut index, &mut fake, vec![d(&["b.txt"])]));
    fake.store = ended(index, &mut fake);
    fake.process_ended();
    fake.store.full = true;
    let mut index = open(&mut fake);
    assert_eq!(paths(&index, &fake), ["C:\\D\\b.txt", "C:\\top.txt"]);
    assert_eq!(index.tables(0).expect("tables").maps_held(), 0);
    assert_eq!(table_files(&fake), 0);
    fake.store.full = false;
    assert!(batch(&mut index, &mut fake, vec![d(&["c.txt"])]));
    assert_eq!(paths(&index, &fake), ["C:\\D\\c.txt", "C:\\top.txt"]);
    assert_eq!(
        (
            index.tables(0).expect("tables").maps_held(),
            table_files(&fake)
        ),
        (3, 3)
    );
    assert_eq!(index.counts.reloads, 0);
}

/// What a batch writes to the tables follows the names that changed, not the folder's width or
/// what the tables hold: a slot, a stamp and three nodes at most here, and 16 bytes for a listing
/// that changes nothing. No batch builds them again.
#[test]
fn table_writes_follow_the_changed_names() {
    let mut fake = Fake::new(1);
    let mut index = first(&mut fake, scope());
    let names: Vec<String> = (0..2_000).map(|at| format!("f{at:05}.txt")).collect();
    let with = |last: &str| {
        let mut all: Vec<&str> = names.iter().map(String::as_str).collect();
        all.push(last);
        d(&all)
    };
    assert!(batch(&mut index, &mut fake, vec![with("z.txt")]));
    settle(&mut index, &mut fake);
    index.start(true);
    settle(&mut index, &mut fake);
    assert!(batch(&mut index, &mut fake, vec![with("z.one")]));
    for round in 0..300 {
        let was = index.tables(0).expect("tables").written();
        let name = format!("z{round:04}.txt");
        assert!(batch(&mut index, &mut fake, vec![with(&name)]));
        let after = index.tables(0).expect("tables").written();
        assert!(
            after - was <= 24 + 16 + 4 * 40,
            "round {round}: {} bytes",
            after - was
        );
        assert!(!batch(&mut index, &mut fake, vec![with(&name)]));
        let equal = index.tables(0).expect("tables").written() - after;
        assert_eq!(equal, 16, "round {round}: an equal listing");
    }
    assert_eq!(index.counts.reloads, 0, "a batch had no room");
}

/// A table is scratch of its process: over two units, after each of 20 rebuilds and 20 rewrites
/// three files a unit are there, and after each of 20 opens that follow a stop, with no mapping or range over.
#[test]
fn no_table_file_mapping_or_range_is_left_over() {
    let mut fake = Fake::new(1);
    let open = |fake: &mut Fake| {
        let scope = Scope {
            roots: vec!["C:\\".into(), "D:\\".into()],
            ..scope()
        };
        let bounds = Bounds {
            growth: 4096,
            ..Bounds::FULL
        };
        let meta = |id: u32, mount: &str| UnitMeta {
            id,
            mount: mount.into(),
            root: 1,
            present: true,
            time_bias: 0,
        };
        Index::open(fake, 1, scope, bounds, vec![meta(0, "C:"), meta(1, "D:")]).expect("open")
    };
    let both = |listings: Vec<Listed>| -> Vec<UnitBatch> {
        let of = |unit: u32| UnitBatch {
            unit,
            listings: listings.clone(),
            cursor: None,
        };
        vec![of(0), of(1)]
    };
    let mut index = open(&mut fake);
    index
        .batch(&mut fake, both(vec![root(), d(&["a.txt"])]))
        .expect("the first batch");
    for round in 0..40 {
        index.start(round < 20);
        settle(&mut index, &mut fake);
        let name = format!("n{round:02}.txt");
        let listings = both(vec![d(&["a.txt", &name])]);
        assert_eq!(index.batch(&mut fake, listings), Ok(true));
        assert_eq!(table_files(&fake), 6 + dated_units(&index), "round {round}");
        assert_eq!(fake.store.maps_held(), maps(&index), "round {round}");
    }
    let shown = paths(&index, &fake);
    let ranges = fake.faults.ranges.len();
    for round in 0..20 {
        drop(index);
        let how = if round % 2 == 0 {
            StopKind::Kill
        } else {
            StopKind::PowerLoss
        };
        fake.store.stop(how);
        fake.store.reopen();
        fake.process_ended();
        index = open(&mut fake);
        assert_eq!(paths(&index, &fake), shown, "open {round}");
        assert_eq!(table_files(&fake), 6 + dated_units(&index), "open {round}");
        assert_eq!(fake.store.maps_held(), maps(&index), "open {round}");
        assert_eq!(fake.faults.ranges.len(), ranges, "open {round}");
        assert!(fake.store.scratch_left().is_empty(), "open {round}");
    }
}

/// An append that grew its list and failed keeps the mapping the search side still names, and
/// lets it go once the next publish names the new one.
#[test]
fn a_failed_append_past_a_growth_leaks_no_mapping() {
    let mut fake = Fake::new(1);
    let mut index = first(&mut fake, scope());
    settle(&mut index, &mut fake);
    assert!(batch(&mut index, &mut fake, vec![d(&["b.txt"])]));
    let long: Vec<String> = (0..300)
        .map(|at| format!("a name long enough {at:03}.txt"))
        .collect();
    let long: Vec<&str> = long.iter().map(String::as_str).collect();
    let unit = || UnitBatch {
        unit: 0,
        listings: vec![d(&long)],
        cursor: None,
    };
    fake.store.fail_flush = true;
    assert_eq!(index.batch(&mut fake, vec![unit()]), Err(StoreError::Full));
    assert_eq!(paths(&index, &fake), ["C:\\D\\b.txt", "C:\\top.txt"]);
    assert_eq!(index.batch(&mut fake, vec![unit()]), Ok(true));
    assert_eq!(paths(&index, &fake).len(), 301);
    assert_eq!(
        fake.store.maps_held(),
        maps(&index),
        "the list's old mapping is held"
    );
    assert!(batch(&mut index, &mut fake, vec![d(&["b.txt"])]));
    assert_eq!(fake.store.maps_held(), maps(&index));
}

// ------------------------------------------------------------------ C4b: the rule's cases

/// A tree the X cases hand listings of by hand (SECTION-SCOPE 9): each folder's parent, name and
/// entries by name; key 1 is the unit's root.
#[derive(Clone, Debug)]
struct Disk {
    folders: BTreeMap<u64, (u64, String, BTreeMap<String, Entry>)>,
}

impl Disk {
    fn new() -> Self {
        let mut folders = BTreeMap::new();
        folders.insert(1, (0, String::new(), BTreeMap::new()));
        Disk { folders }
    }

    /// A new folder `name` with key `key` in `parent`.
    fn mkdir(&mut self, parent: u64, name: &str, key: u64) {
        self.folders
            .insert(key, (parent, name.to_string(), BTreeMap::new()));
        self.put(parent, folder(name, key));
    }

    fn put(&mut self, at: u64, entry: Entry) {
        let name = String::from_utf8(entry.name.clone()).expect("a name");
        self.folders
            .get_mut(&at)
            .expect("a folder")
            .2
            .insert(name, entry);
    }

    fn remove(&mut self, at: u64, name: &str) -> Entry {
        self.folders
            .get_mut(&at)
            .expect("a folder")
            .2
            .remove(name)
            .expect("an entry")
    }

    /// Renames folder `key` in its parent.
    fn rename(&mut self, key: u64, name: &str) {
        let (parent, old) = {
            let (parent, old, _) = &self.folders[&key];
            (*parent, old.clone())
        };
        let mut entry = self.remove(parent, &old);
        entry.name = name.as_bytes().to_vec();
        self.put(parent, entry);
        self.folders.get_mut(&key).expect("a folder").1 = name.to_string();
    }

    /// Moves folder `key` into `to`, its name kept.
    fn mv(&mut self, key: u64, to: u64) {
        let (parent, name) = {
            let (parent, name, _) = &self.folders[&key];
            (*parent, name.clone())
        };
        let entry = self.remove(parent, &name);
        self.put(to, entry);
        self.folders.get_mut(&key).expect("a folder").0 = to;
    }

    fn names(&self, key: u64) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        let mut at = key;
        while at != 1 {
            let (parent, name, _) = &self.folders[&at];
            out.push(name.as_bytes().to_vec());
            at = *parent;
        }
        out.reverse();
        out
    }

    fn listing(&self, key: u64) -> Listed {
        let (parent, name, entries) = &self.folders[&key];
        Listed {
            header: index::header(
                key,
                *parent,
                name.as_bytes(),
                &self.names(key),
                Outcome::Listed,
                false,
            ),
            entries: entries.values().cloned().collect(),
        }
    }

    fn all(&self) -> Vec<Listed> {
        self.folders.keys().map(|key| self.listing(*key)).collect()
    }
}

/// An index under `scope` over `disk`: every folder listed, and its first base installed.
fn based_on(fake: &mut Fake, scope: Scope, disk: &Disk) -> Index {
    let mut index = open_under(fake, scope);
    assert!(batch(&mut index, fake, disk.all()));
    settle(&mut index, fake);
    assert_eq!(
        index.pair(0).expect("a pair").0,
        1,
        "the first base did not install"
    );
    index
}

/// A folder swapped with one at an excluded name and swapped back answers nothing it held from
/// before its return until it lists, nor does anything below it; moved out to an excluded name
/// and back unchanged, its equal listing is written and its rows stay through a stop
/// (SECTION-SCOPE 2.1, 5.1; F, seeds 1079 and 1147).
#[test]
fn a_folder_moved_back_answers_nothing_stale() {
    let mut fake = Fake::new(1);
    let mut disk = Disk::new();
    disk.put(1, file("top.txt", 1));
    disk.mkdir(1, "E", 2);
    disk.mkdir(2, "D", 3);
    disk.put(3, file("d.txt", 1));
    disk.mkdir(2, "K", 4);
    disk.put(4, file("k.txt", 1));
    disk.mkdir(3, "R", 5);
    disk.put(5, file("r.txt", 1));
    let shut = excluding(&["C:\\E\\K", "C:\\E\\X"]);
    let mut index = based_on(&mut fake, shut.clone(), &disk);
    assert_eq!(
        paths(&index, &fake),
        ["C:\\E\\D\\R\\r.txt", "C:\\E\\D\\d.txt", "C:\\top.txt"]
    );
    // D and K swap names while E alone lists; what D holds changes while it is excluded.
    disk.rename(3, "T");
    disk.rename(4, "D");
    disk.rename(3, "K");
    assert!(batch(&mut index, &mut fake, vec![disk.listing(2)]));
    disk.remove(3, "d.txt");
    disk.put(3, file("d2.txt", 2));
    disk.remove(5, "r.txt");
    disk.put(5, file("r2.txt", 2));
    // They swap back; E lists, D and R do not yet.
    disk.rename(3, "T");
    disk.rename(4, "K");
    disk.rename(3, "D");
    assert!(batch(&mut index, &mut fake, vec![disk.listing(2)]));
    assert_eq!(
        paths(&index, &fake),
        ["C:\\top.txt"],
        "D answers what it held before its return"
    );
    assert!(batch(&mut index, &mut fake, vec![disk.listing(3)]));
    assert_eq!(
        paths(&index, &fake),
        ["C:\\E\\D\\d2.txt", "C:\\top.txt"],
        "R answers what it held before D's return"
    );
    assert!(batch(&mut index, &mut fake, vec![disk.listing(5)]));
    let shown = ["C:\\E\\D\\R\\r2.txt", "C:\\E\\D\\d2.txt", "C:\\top.txt"];
    assert_eq!(paths(&index, &fake), shown);
    // D moves out to the excluded X and back with nothing changed: its equal listing and R's are
    // written, and the rows stay through a stop.
    disk.rename(3, "X");
    assert!(batch(&mut index, &mut fake, vec![disk.listing(2)]));
    disk.rename(3, "D");
    assert!(batch(&mut index, &mut fake, vec![disk.listing(2)]));
    assert_eq!(paths(&index, &fake), ["C:\\top.txt"]);
    let end = index.pair(0).expect("a pair").2;
    assert!(
        batch(
            &mut index,
            &mut fake,
            vec![disk.listing(3), disk.listing(5)]
        ),
        "the equal listings were not written"
    );
    assert!(index.pair(0).expect("a pair").2 > end);
    assert_eq!(paths(&index, &fake), shown, "after D and R listed equal");
    fake.store = ended(index, &mut fake);
    fake.process_ended();
    let index = open_under(&mut fake, shut);
    assert_eq!(paths(&index, &fake), shown, "after a stop");
}

/// A folder renamed by case alone while it is busy keeps its rows under the new spelling: its
/// parent's listing places it by a name compared as the parent compares names, and a path held
/// in the old case is its place's (SECTION-SCOPE 5.2, 5.3; I, seeds 1693 and 1968).
#[test]
fn a_case_rename_keeps_a_busy_folder_s_rows() {
    let mut fake = Fake::new(1);
    let mut disk = Disk::new();
    disk.mkdir(1, "D", 2);
    disk.put(2, file("d.txt", 1));
    let mut index = based_on(&mut fake, scope(), &disk);
    // A base folder with no record: the root lists `d`, D does not list.
    disk.rename(2, "d");
    assert!(batch(&mut index, &mut fake, vec![disk.listing(1)]));
    assert_eq!(
        paths(&index, &fake),
        ["C:\\d\\d.txt"],
        "a case rename lost a base folder's rows"
    );
    // A folder with a record of its own under the old spelling.
    disk.mkdir(1, "F", 3);
    disk.put(3, file("f.txt", 1));
    assert!(batch(
        &mut index,
        &mut fake,
        vec![disk.listing(1), disk.listing(3)]
    ));
    disk.rename(3, "f");
    assert!(batch(&mut index, &mut fake, vec![disk.listing(1)]));
    assert_eq!(
        paths(&index, &fake),
        ["C:\\d\\d.txt", "C:\\f\\f.txt"],
        "a case rename lost a folder's rows"
    );
}

/// The fold carries every debt (SECTION-SCOPE 2.5): A, the switch's tail keeps a date the base
/// cannot hold; B, an unreached folder's marker keeps its own word; C, a rewrite with a debt left
/// keeps every date (D11); D, a listing from before the snapshot of a blind folder comes through
/// the switch `Unlisted` (D12); E, a parent is stamped before its child in one batch (2.4).
#[test]
fn a_fold_carries_every_debt() {
    // A.
    let mut fake = Fake::new(1);
    let mut disk = Disk::new();
    disk.mkdir(1, "P", 2);
    disk.put(2, file("p.txt", 1));
    let mut index = based_on(&mut fake, scope(), &disk);
    index.start(true);
    index.step(&mut fake).expect("the rebuild's first step");
    disk.rename(2, "P2");
    assert!(batch(&mut index, &mut fake, vec![disk.listing(1)]));
    disk.remove(2, "p.txt");
    disk.put(2, file("p2.txt", 2));
    disk.rename(2, "P");
    assert!(batch(&mut index, &mut fake, vec![disk.listing(1)]));
    settle(&mut index, &mut fake);
    assert_eq!(
        index.pair(0).expect("a pair").0,
        2,
        "A: the rebuild did not install"
    );
    assert!(
        paths(&index, &fake).is_empty(),
        "A: P answers what it held before it went"
    );
    assert!(batch(&mut index, &mut fake, vec![disk.listing(2)]));
    assert_eq!(
        paths(&index, &fake),
        ["C:\\P\\p2.txt"],
        "A: P's own listing"
    );

    // B.
    let mut fake = Fake::new(2);
    let mut disk = Disk::new();
    disk.mkdir(1, "A", 2);
    disk.mkdir(2, "d", 3);
    disk.put(3, file("d.txt", 1));
    let mut index = based_on(&mut fake, scope(), &disk);
    // d moves into a new folder Q, which does not list.
    disk.mkdir(1, "Q", 4);
    disk.mv(3, 4);
    let listings = vec![disk.listing(1), disk.listing(2), disk.listing(3)];
    assert!(batch(&mut index, &mut fake, listings));
    index.start(false);
    settle(&mut index, &mut fake);
    let tables = index.tables(0).expect("tables");
    let header = tables
        .read(&fake.store)
        .expect("a read")
        .header(3)
        .expect("d's header");
    assert_eq!(
        (header.parent, header.outcome),
        (4, Outcome::Unlisted),
        "B: the marker was not d's own word"
    );

    // B2. The same move after a rebuild's snapshot: the switch's tail keeps d's own word too.
    let mut fake = Fake::new(6);
    let mut disk = Disk::new();
    disk.mkdir(1, "A", 2);
    disk.mkdir(2, "d", 3);
    disk.put(3, file("d.txt", 1));
    let mut index = based_on(&mut fake, scope(), &disk);
    index.start(true);
    index.step(&mut fake).expect("the rebuild's first step");
    disk.mkdir(1, "Q", 4);
    disk.mv(3, 4);
    let listings = vec![disk.listing(1), disk.listing(2), disk.listing(3)];
    assert!(batch(&mut index, &mut fake, listings));
    settle(&mut index, &mut fake);
    assert_eq!(
        index.pair(0).expect("a pair").0,
        2,
        "B2: the rebuild did not install"
    );
    let tables = index.tables(0).expect("tables");
    let header = tables
        .read(&fake.store)
        .expect("a read")
        .header(3)
        .expect("d's header");
    assert_eq!(
        (header.parent, header.outcome),
        (4, Outcome::Unlisted),
        "B2: the switch's marker was not d's own word"
    );

    // C.
    let mut fake = Fake::new(3);
    let mut disk = Disk::new();
    disk.mkdir(1, "O", 2);
    disk.mkdir(2, "p", 4);
    disk.mkdir(4, "d", 5);
    disk.put(5, file("d.txt", 1));
    let mut index = based_on(&mut fake, scope(), &disk);
    // O becomes Oold, a new O comes, and p moves into it; p and d are busy.
    disk.rename(2, "Oold");
    disk.mkdir(1, "O", 3);
    disk.mv(4, 3);
    disk.remove(5, "d.txt");
    disk.put(5, file("d2.txt", 2));
    let listings = vec![disk.listing(1), disk.listing(2), disk.listing(3)];
    assert!(batch(&mut index, &mut fake, listings));
    index.start(false);
    settle(&mut index, &mut fake);
    assert!(batch(&mut index, &mut fake, vec![disk.listing(4)]));
    assert!(
        paths(&index, &fake).is_empty(),
        "C: what was below p answers stale"
    );
    assert!(batch(&mut index, &mut fake, vec![disk.listing(5)]));
    assert_eq!(
        paths(&index, &fake),
        ["C:\\O\\p\\d\\d2.txt"],
        "C: d's own listing"
    );

    // D.
    let mut fake = Fake::new(4);
    let mut disk = Disk::new();
    disk.mkdir(1, "F", 2);
    disk.put(2, file("f.txt", 1));
    let mut index = based_on(&mut fake, scope(), &disk);
    let early = index.take_stamp(0);
    disk.rename(2, "G");
    assert!(batch(&mut index, &mut fake, vec![disk.listing(1)]));
    index.start(true);
    index.step(&mut fake).expect("the rebuild's first step");
    disk.put(2, file("g.txt", 2));
    let mut late = disk.listing(2);
    late.header.stamp = early;
    assert!(batch(&mut index, &mut fake, vec![late]));
    settle(&mut index, &mut fake);
    assert_eq!(
        index.pair(0).expect("a pair").0,
        2,
        "D: the rebuild did not install"
    );
    assert!(
        index.tree(0).expect("a tree").owes(2),
        "D: a listing from before the snapshot made F current"
    );

    // E.
    let mut fake = Fake::new(5);
    let mut disk = Disk::new();
    disk.mkdir(1, "N", 2);
    disk.put(2, file("n.txt", 1));
    let mut index = open(&mut fake);
    assert!(batch(
        &mut index,
        &mut fake,
        vec![disk.listing(2), disk.listing(1)]
    ));
    assert_eq!(
        paths(&index, &fake),
        ["C:\\N\\n.txt"],
        "E: a child listed with its parent is blind"
    );
}

/// A folder on a root's way that the follower's filters kept as a chain becomes a folder: it is
/// entered, so what it holds is blind until it lists, and the named root below it keeps its rows,
/// since `entered` is not `placed` (SECTION-SCOPE 2.1, 2.7).
#[test]
fn a_filter_taken_off_a_way_keeps_the_root() {
    let mut fake = Fake::new(1);
    let mut disk = Disk::new();
    disk.mkdir(1, "W", 2);
    disk.put(2, file("w.txt", 1));
    disk.mkdir(2, "R", 3);
    disk.put(3, file("r.txt", 1));
    let kind_of_w = |disk: &mut Disk, kind: Kind| {
        disk.folders
            .get_mut(&1)
            .expect("the root")
            .2
            .get_mut("W")
            .expect("W")
            .kind = kind;
    };
    kind_of_w(&mut disk, Kind::Chain);
    let named = Scope {
        roots: vec!["C:\\".into(), "C:\\W\\R".into()],
        ..scope()
    };
    let mut index = based_on(&mut fake, named, &disk);
    assert_eq!(paths(&index, &fake), ["C:\\W\\R\\r.txt"]);
    kind_of_w(&mut disk, Kind::Folder);
    assert!(batch(&mut index, &mut fake, vec![disk.listing(1)]));
    assert_eq!(
        paths(&index, &fake),
        ["C:\\W\\R\\r.txt"],
        "the root below the way blinked"
    );
    assert!(batch(&mut index, &mut fake, vec![disk.listing(2)]));
    assert_eq!(paths(&index, &fake), ["C:\\W\\R\\r.txt", "C:\\W\\w.txt"]);
}

/// A Way folder's listing is cut to its passing children, probes and rule files: a file written
/// in an excluded folder on a root's way writes nothing (SECTION-SCOPE 4, D10, S15).
#[test]
fn a_way_folder_s_listing_is_cut() {
    let mut fake = Fake::new(1);
    let mut disk = Disk::new();
    disk.mkdir(1, "Downloads", 2);
    disk.put(2, file("a.zip", 1));
    disk.mkdir(2, "Keep", 3);
    disk.put(3, file("k.txt", 1));
    let way = Scope {
        roots: vec!["C:\\".into(), "C:\\Downloads\\Keep".into()],
        excluded: vec!["C:\\Downloads".into()],
        ..scope()
    };
    let mut index = based_on(&mut fake, way, &disk);
    assert_eq!(paths(&index, &fake), ["C:\\Downloads\\Keep\\k.txt"]);
    let end = index.pair(0).expect("a pair").2;
    disk.put(2, file("b.zip", 2));
    assert!(
        !batch(&mut index, &mut fake, vec![disk.listing(2)]),
        "a file in a Way folder was written"
    );
    assert_eq!(index.pair(0).expect("a pair").2, end);
}

/// A folder renamed into an excluded place while its parent is busy lists by its own word: the
/// path walks to Shut, and it is written `Unlisted` with that word, so it leaves its old place at
/// once and what it held answers nothing; it is owed (SECTION-SCOPE 3.2, D21).
#[test]
fn a_listing_that_walks_to_shut_is_written_unlisted() {
    let mut fake = Fake::new(1);
    let mut disk = Disk::new();
    disk.mkdir(1, "E", 2);
    disk.mkdir(2, "D", 3);
    disk.put(3, file("d.txt", 1));
    let mut index = based_on(&mut fake, excluding(&["C:\\E\\K"]), &disk);
    assert_eq!(paths(&index, &fake), ["C:\\E\\D\\d.txt"]);
    disk.rename(3, "K");
    assert!(
        batch(&mut index, &mut fake, vec![disk.listing(3)]),
        "the listing that walks to Shut was dropped"
    );
    let tables = index.tables(0).expect("tables");
    let header = tables
        .read(&fake.store)
        .expect("a read")
        .header(3)
        .expect("D's header");
    assert_eq!(
        (header.outcome, header.parent, header.name.as_slice()),
        (Outcome::Unlisted, 2, &b"K"[..])
    );
    assert!(
        paths(&index, &fake).is_empty(),
        "D answers at its old place"
    );
    assert!(index.tree(0).expect("a tree").owes(3), "D is not owed");
}

/// A current folder where a root's walk stops, older than the root's mark, is asked alone until
/// it lists (D1); so is a current folder whose child's newer record says it is elsewhere
/// (SECTION-SCOPE 3.1's two causes of `look`).
#[test]
fn a_root_s_way_and_a_newer_word_below_are_asked_alone() {
    let mut fake = Fake::new(1);
    let mut disk = Disk::new();
    disk.mkdir(1, "A", 2);
    disk.put(2, file("a.txt", 1));
    let mut index = based_on(&mut fake, scope(), &disk);
    let rooted = Scope {
        roots: vec!["C:\\".into(), "C:\\A\\Z".into()],
        ..scope()
    };
    index.set_scope(&mut fake, rooted).expect("a root added");
    {
        let tree = index.tree(0).expect("a tree");
        let tables = index.tables(0).expect("tables");
        let read = tables.read(&fake.store).expect("a read");
        assert_eq!(
            tree.debt(&read.base, 2),
            Some(Debt::Look),
            "the way's folder is not asked alone"
        );
        assert_eq!(tree.ways, [1]);
    }
    assert!(
        batch(&mut index, &mut fake, vec![disk.listing(2)]),
        "its equal listing was not written"
    );
    assert!(
        !index.tree(0).expect("a tree").owes(2),
        "the way's folder is owed after it listed"
    );

    // C moves from P to Q and lists itself; P and Q do not list.
    let mut fake = Fake::new(2);
    let mut disk = Disk::new();
    disk.mkdir(1, "P", 2);
    disk.mkdir(2, "C", 3);
    disk.mkdir(1, "Q", 4);
    let mut index = based_on(&mut fake, scope(), &disk);
    disk.mv(3, 4);
    assert!(batch(&mut index, &mut fake, vec![disk.listing(3)]));
    let tree = index.tree(0).expect("a tree");
    assert!(
        tree.owes(2),
        "the folder whose listing is stale is not asked"
    );
    let tables = index.tables(0).expect("tables");
    let read = tables.read(&fake.store).expect("a read");
    assert_eq!(tree.debt(&read.base, 2), Some(Debt::Look));
}

/// A folder has one parent: one that two current folders list, the tree placing it in one, owes
/// a listing of each, since one of the two is stale (D339; seed 211: `Taxes` moved from
/// `Documents` into `MobileSync` while busy, its move's records lost in a journal gap). The tree
/// meets the second holder after the place (the pointer names the old parent) or before it (the
/// pointer names the new one); both owe.
#[test]
fn a_folder_two_current_folders_list_owes_each_a_listing() {
    let mut fake = Fake::new(1);
    let mut disk = Disk::new();
    disk.mkdir(1, "P", 2);
    disk.mkdir(2, "C", 3);
    disk.put(3, file("c.txt", 1));
    disk.mkdir(1, "Q", 4);
    let mut index = based_on(&mut fake, scope(), &disk);
    // C moves from P into Q. Q alone lists: C's pointer still names P, which still lists it.
    disk.mv(3, 4);
    assert!(batch(&mut index, &mut fake, vec![disk.listing(4)]));
    {
        let tree = index.tree(0).expect("a tree");
        let tables = index.tables(0).expect("tables");
        let read = tables.read(&fake.store).expect("a read");
        assert_eq!(
            (tree.debt(&read.base, 2), tree.debt(&read.base, 4)),
            (Some(Debt::Look), Some(Debt::Look)),
            "P and Q, which both list C placed in P, are not each asked alone"
        );
    }
    // P lists without C, and C lists itself: C is held once, in Q, and nothing is owed.
    assert!(batch(
        &mut index,
        &mut fake,
        vec![disk.listing(2), disk.listing(3)]
    ));
    let tree = index.tree(0).expect("a tree");
    assert!(
        !tree.owes(2) && !tree.owes(4),
        "a folder is still asked once C is held once"
    );
    assert_eq!(paths(&index, &fake), ["C:\\Q\\C\\c.txt"]);

    // The other order: C lists itself and Q lists, so C's pointer names Q, while P keeps its
    // base listing of C.
    let mut fake = Fake::new(2);
    let mut disk = Disk::new();
    disk.mkdir(1, "P", 2);
    disk.mkdir(2, "C", 3);
    disk.put(3, file("c.txt", 1));
    disk.mkdir(1, "Q", 4);
    let mut index = based_on(&mut fake, scope(), &disk);
    disk.mv(3, 4);
    assert!(batch(
        &mut index,
        &mut fake,
        vec![disk.listing(4), disk.listing(3)]
    ));
    let tree = index.tree(0).expect("a tree");
    let tables = index.tables(0).expect("tables");
    let read = tables.read(&fake.store).expect("a read");
    assert_eq!(
        (tree.debt(&read.base, 2), tree.debt(&read.base, 4)),
        (Some(Debt::Look), Some(Debt::Look)),
        "P and Q, which both list C placed in Q, are not each asked alone"
    );
}

/// A folder placed nowhere whose own listing names a current parent that does not list it, and
/// is newer than that parent's listing, owes the parent a listing: the parent's is the stale one
/// (seed 211: a rebuild kept `Taxes` in the folder its pointer named and dropped it from the
/// newer listing that held it, and `Taxes`'s own listing then named the folder that had dropped
/// it).
#[test]
fn a_folder_s_own_word_asks_the_parent_that_does_not_list_it() {
    let mut fake = Fake::new(1);
    let mut disk = Disk::new();
    disk.mkdir(1, "P", 2);
    disk.mkdir(2, "C", 3);
    disk.put(3, file("c.txt", 1));
    disk.mkdir(1, "Q", 4);
    let mut index = based_on(&mut fake, scope(), &disk);
    // C moves from P into Q. P lists and C lists itself; Q does not, so nothing lists C.
    disk.mv(3, 4);
    assert!(batch(
        &mut index,
        &mut fake,
        vec![disk.listing(2), disk.listing(3)]
    ));
    {
        let tree = index.tree(0).expect("a tree");
        let tables = index.tables(0).expect("tables");
        let read = tables.read(&fake.store).expect("a read");
        assert!(!tree.owes(2), "P is asked though it listed after C left it");
        assert_eq!(
            tree.debt(&read.base, 4),
            Some(Debt::Look),
            "Q, which C's own newer listing names, is not asked alone"
        );
    }
    // Q lists, placing C anew, and C lists again under it.
    assert!(batch(
        &mut index,
        &mut fake,
        vec![disk.listing(4), disk.listing(3)]
    ));
    assert!(
        !index.tree(0).expect("a tree").owes(4),
        "Q is still asked after it listed"
    );
    assert_eq!(paths(&index, &fake), ["C:\\Q\\C\\c.txt"]);
}

/// The same when the moved folder is a `Partial` placeholder whose own listing writes
/// `Outcome::Unlisted` under its new parent (D342, seed 670).
#[test]
fn a_placeholder_s_own_unlisted_word_asks_the_parent_that_does_not_list_it() {
    let mut fake = Fake::new(1);
    let mut disk = Disk::new();
    disk.mkdir(1, "P", 2);
    disk.mkdir(2, "C", 3);
    disk.mkdir(1, "Q", 4);
    let mut index = based_on(&mut fake, scope(), &disk);
    // C becomes a Partial placeholder and moves from P into Q; P lists (dropping C) and C lists
    // itself (written `Unlisted` under Q by `shut_listing`) while Q does not yet list C.
    disk.mv(3, 4);
    let mut c_in_q = disk.listing(3);
    c_in_q.header.outcome = Outcome::Unlisted;
    c_in_q.entries.clear();
    let mut q_entry = disk.listing(4);
    for entry in &mut q_entry.entries {
        if entry.key == 3 {
            entry.kind = Kind::Partial;
        }
    }
    assert!(batch(&mut index, &mut fake, vec![disk.listing(2), c_in_q]));
    {
        let tree = index.tree(0).expect("a tree");
        let tables = index.tables(0).expect("tables");
        let read = tables.read(&fake.store).expect("a read");
        assert_eq!(
            read.header(3).expect("C header").outcome,
            Outcome::Unlisted,
            "C's header was not stored Unlisted"
        );
        assert!(!tree.owes(2), "P is asked though it listed after C left it");
        assert_eq!(
            tree.debt(&read.base, 4),
            Some(Debt::Look),
            "Q, which C's own newer Unlisted header names, is not asked alone"
        );
    }
    assert!(batch(&mut index, &mut fake, vec![q_entry]));
    assert!(
        !index.tree(0).expect("a tree").owes(4),
        "Q is still asked after it listed"
    );
    assert!(
        answered(&index, &fake)
            .iter()
            .any(|(unit, path, is_dir, ..)| *unit == 0 && path == "C:\\Q\\C" && *is_dir),
        "C does not answer under Q after Q listed"
    );
}

/// A folder placed nowhere that two current folders list answers once, in the newer listing,
/// and a rebuild writes it there alone: a folder has one parent, and a base that held it twice
/// answered it at two paths (seed 56: `Octo` moved from `Documents` into `MobileSync`, and a
/// rebuild began before `Documents` listed again).
#[test]
fn a_rebuild_writes_a_folder_two_folders_list_in_the_newer_alone() {
    let mut fake = Fake::new(1);
    let mut disk = Disk::new();
    disk.mkdir(1, "P", 2);
    disk.mkdir(2, "C", 3);
    disk.mkdir(1, "Q", 4);
    disk.mkdir(1, "R", 5);
    let mut index = based_on(&mut fake, scope(), &disk);
    // C moves into R and lists itself there, so its pointer names R, which does not list it;
    // then it moves into Q, which lists. P keeps its base listing of C: C is placed nowhere.
    disk.mv(3, 5);
    assert!(batch(&mut index, &mut fake, vec![disk.listing(3)]));
    disk.mv(3, 4);
    assert!(batch(&mut index, &mut fake, vec![disk.listing(4)]));
    let at = |index: &Index, fake: &Fake| -> Vec<String> {
        let rows = index.search().rows(&fake.store);
        let mut out: Vec<String> = rows
            .iter()
            .flat_map(|rows| rows.iter())
            .filter(|row| row.is_dir && row.path.ends_with("\\C"))
            .map(|row| row.path.clone())
            .collect();
        out.sort();
        out
    };
    assert_eq!(
        at(&index, &fake),
        ["C:\\Q\\C"],
        "C does not answer once, in Q, before the rebuild, so the case shows nothing"
    );
    index.start(true);
    settle(&mut index, &mut fake);
    assert_eq!(
        index.pair(0).expect("a pair").0,
        2,
        "the rebuild did not install"
    );
    assert_eq!(
        at(&index, &fake),
        ["C:\\Q\\C"],
        "C answers at two paths after the rebuild"
    );
}

/// The rows named `C` that answer, sorted: a folder's, or a link's, which is no folder row.
fn folders_c(index: &Index, fake: &Fake) -> Vec<String> {
    let rows = index.search().rows(&fake.store);
    let mut out: Vec<String> = rows
        .iter()
        .flat_map(|rows| rows.iter())
        .filter(|row| row.path.ends_with("\\C"))
        .map(|row| row.path.clone())
        .collect();
    out.sort();
    out
}

/// Lists each folder the tree owes, as the follower asks it, but those named in `busy`.
fn pay_debts(index: &mut Index, fake: &mut Fake, disk: &Disk, busy: &[u64]) {
    let owed = index.tree(0).expect("a tree").owed.clone();
    for key in owed {
        if disk.folders.contains_key(&key) && !busy.contains(&key) {
            batch(index, fake, vec![disk.listing(key)]);
        }
    }
}

/// A folder placed nowhere that two current folders list answers in the newer listing alone, and
/// the older holder owes a listing: once the newer holder drops the folder, the older one's
/// stale listing would answer it again (D340; seed 56: `Octo`, never entered, moved from
/// `Documents` into `MobileSync` while `Documents` kept listing it). Here the folder is a link,
/// never entered, and the stale holder is its base parent.
#[test]
fn a_stale_holder_of_a_folder_never_entered_is_asked() {
    let mut fake = Fake::new(1);
    let mut disk = Disk::new();
    disk.mkdir(1, "P", 2);
    disk.mkdir(2, "C", 3);
    disk.put(
        2,
        Entry {
            kind: Kind::Link,
            ..folder("C", 3)
        },
    );
    disk.mkdir(1, "Q", 4);
    let mut index = based_on(&mut fake, scope(), &disk);
    // C moves from P into Q, and Q alone lists: P's base listing still holds it.
    disk.mv(3, 4);
    assert!(batch(&mut index, &mut fake, vec![disk.listing(4)]));
    assert_eq!(
        folders_c(&index, &fake),
        ["C:\\Q\\C"],
        "C does not answer once, in Q, so the case shows nothing"
    );
    pay_debts(&mut index, &mut fake, &disk, &[]);
    assert!(
        !index.tree(0).expect("a tree").owes(2),
        "P is still asked after it listed"
    );
    // C is deleted, and Q lists without it.
    disk.remove(4, "C");
    assert!(batch(&mut index, &mut fake, vec![disk.listing(4)]));
    assert_eq!(
        folders_c(&index, &fake),
        Vec::<String>::new(),
        "a folder its newer holder dropped answers again in the stale one"
    );
}

/// The same for a folder that is entered and owed (its own listing names another place) whose
/// listing does not land: its holders' debt does not wait for it (D340).
#[test]
fn a_stale_holder_of_a_folder_owed_elsewhere_is_asked() {
    let mut fake = Fake::new(1);
    let mut disk = Disk::new();
    disk.mkdir(1, "P", 2);
    disk.mkdir(2, "C", 3);
    disk.mkdir(1, "Q", 4);
    disk.mkdir(1, "R", 5);
    let mut index = based_on(&mut fake, scope(), &disk);
    // C moves into R and lists itself there, then into Q, which lists: P's base listing still
    // holds it, and its pointer names R.
    disk.mv(3, 5);
    assert!(batch(&mut index, &mut fake, vec![disk.listing(3)]));
    disk.mv(3, 4);
    assert!(batch(&mut index, &mut fake, vec![disk.listing(4)]));
    assert_eq!(
        folders_c(&index, &fake),
        ["C:\\Q\\C"],
        "C does not answer once, in Q, so the case shows nothing"
    );
    // C's own listing answers busy.
    pay_debts(&mut index, &mut fake, &disk, &[3]);
    disk.remove(4, "C");
    assert!(batch(&mut index, &mut fake, vec![disk.listing(4)]));
    assert_eq!(
        folders_c(&index, &fake),
        Vec::<String>::new(),
        "a folder owed elsewhere that its newer holder dropped answers again in the stale one"
    );
}

/// A folder listed twice in one batch is what its newer listing says: each listing is prepared
/// against the content before the batch, so a change the older one made outlived a newer one
/// that undoes it (seed 153: `D:\~7AkbB162.txt\B1dR184.log` listed under the rules its parent's
/// cache held from before an `.ignore` was written there, then again under the new rules, in one
/// batch, and a file the new rules hide kept answering).
#[test]
fn a_folder_listed_twice_in_a_batch_is_its_newer_listing() {
    let mut fake = Fake::new(1);
    let mut disk = Disk::new();
    disk.mkdir(1, "P", 2);
    disk.put(2, file("a.txt", 1));
    let mut index = based_on(&mut fake, scope(), &disk);
    // The older listing holds a file the newer one does not.
    disk.put(2, file("b~c.txt", 1));
    let older = disk.listing(2);
    disk.remove(2, "b~c.txt");
    let newer = disk.listing(2);
    // The newer listing is the content the index holds, so the batch may change nothing.
    batch(&mut index, &mut fake, vec![older, newer]);
    assert_eq!(
        paths(&index, &fake),
        ["C:\\P\\a.txt"],
        "a file the older listing of a batch added outlived the newer listing"
    );
    // The older listing lacks a file the newer one holds.
    disk.remove(2, "a.txt");
    let older = disk.listing(2);
    disk.put(2, file("a.txt", 1));
    let newer = disk.listing(2);
    batch(&mut index, &mut fake, vec![older, newer]);
    assert_eq!(
        paths(&index, &fake),
        ["C:\\P\\a.txt"],
        "a file the older listing of a batch removed stayed gone after the newer listing"
    );
}

// ------------------------------------------------------------------ C4b: marks

/// An index of unit 0 under `scope` and `bounds`.
fn marking(fake: &mut Fake, scope: Scope, bounds: Bounds) -> Index {
    let meta = UnitMeta {
        id: 0,
        mount: "C:".into(),
        root: 1,
        present: true,
        time_bias: 0,
    };
    Index::open(fake, 1, scope, bounds, vec![meta]).expect("open")
}

/// A purge mark starts its rebuild at the first wake after the 60 s quiet with nothing full
/// screen, the person at the keyboard; an exclusion over nothing indexed sets none; an undo takes
/// it away; the rebuild clears it (SECTION-SCOPE 6.1, 6.2, D325).
#[test]
fn a_scope_change_s_marks_start_at_the_quiet() {
    let mut fake = Fake::new(1);
    let mut disk = Disk::new();
    disk.mkdir(1, "X", 2);
    disk.put(2, file("x.txt", 1));
    let bounds = Bounds {
        growth: 4096,
        ..Bounds::FULL
    };
    let mut index = marking(&mut fake, scope(), bounds);
    assert!(batch(&mut index, &mut fake, disk.all()));
    settle(&mut index, &mut fake);
    let built = index.pair(0).expect("a pair").0;
    let purge = |index: &Index| index.unit_scope(0).expect("a scope").purge.len();
    index
        .set_scope(&mut fake, excluding(&["C:\\Nothing"]))
        .expect("an exclusion");
    assert_eq!(purge(&index), 0, "an exclusion over nothing was marked");
    index
        .set_scope(&mut fake, excluding(&["C:\\X"]))
        .expect("an exclusion");
    assert_eq!(purge(&index), 1, "an exclusion over X was not marked");
    index.set_scope(&mut fake, scope()).expect("undone");
    assert_eq!(purge(&index), 0, "an undone exclusion kept its mark");
    index
        .set_scope(&mut fake, excluding(&["C:\\X"]))
        .expect("an exclusion");
    fake.clock.advance(30_000);
    fake.person.last_input_ms = fake.clock.millis;
    index.retry(&mut fake).expect("a wake");
    assert!(index.job().is_none(), "a purge started inside the quiet");
    fake.clock.advance(31_000);
    fake.person.last_input_ms = fake.clock.millis;
    fake.person.full_screen = true;
    index.retry(&mut fake).expect("a wake");
    assert!(
        index.job().is_none(),
        "a purge started under a full-screen app"
    );
    fake.person.full_screen = false;
    index.show();
    index.retry(&mut fake).expect("a wake");
    assert!(
        index.job().is_none(),
        "a purge started while the launcher showed"
    );
    index.hide();
    let asked = fake.person.idle_asked;
    index.retry(&mut fake).expect("a wake");
    assert!(
        matches!(index.job(), Some(index::Job::Rebuild { .. })),
        "a purge did not start at the quiet with the person at the keyboard"
    );
    assert_eq!(fake.person.idle_asked, asked, "a purge asked the idle time");
    settle(&mut index, &mut fake);
    assert_eq!(index.pair(0).expect("a pair").0, built + 1);
    assert_eq!(purge(&index), 0, "the rebuild kept the purge");
}

/// Dead and hidden entries at their bound mark a rebuild (K22), which waits for 5 minutes of no
/// input, not for the quiet alone; an unmarked index asks nothing of the person
/// (SECTION-SCOPE 4.1, 6.2, D325).
#[test]
fn hidden_entries_mark_a_rebuild() {
    let mut fake = Fake::new(1);
    let mut disk = Disk::new();
    disk.mkdir(1, "X", 2);
    for at in 0..100 {
        disk.put(2, file(&format!("x{at:03}.txt"), 1));
    }
    let bounds = Bounds {
        growth: 4096,
        marked: 64,
        ..Bounds::FULL
    };
    let mut index = marking(&mut fake, scope(), bounds);
    assert!(batch(&mut index, &mut fake, disk.all()));
    settle(&mut index, &mut fake);
    let built = index.pair(0).expect("a pair").0;
    fake.clock.advance(120_000);
    index.retry(&mut fake).expect("a wake");
    assert_eq!(
        (fake.person.idle_asked, fake.person.full_screen_asked),
        (0, 0),
        "an unmarked index asked of the person"
    );
    disk.remove(1, "X");
    assert!(batch(&mut index, &mut fake, vec![disk.listing(1)]));
    assert!(
        index.tree(0).expect("a tree").hidden >= 100,
        "X's entries are not hidden"
    );
    fake.person.last_input_ms = fake.clock.millis;
    index.retry(&mut fake).expect("a wake");
    assert!(
        index.job().is_none(),
        "a hidden mark started with the person at the keyboard"
    );
    fake.clock.advance(5 * 60 * 1_000);
    index.retry(&mut fake).expect("a wake");
    assert!(
        matches!(index.job(), Some(index::Job::Rebuild { .. })),
        "a hidden mark did not start after 5 minutes idle"
    );
    settle(&mut index, &mut fake);
    assert_eq!(index.pair(0).expect("a pair").0, built + 1);
    assert_eq!(
        index.tree(0).expect("a tree").hidden,
        0,
        "the rebuild left X's entries hidden"
    );
}

/// A root added moves the scope's digest: its mark starts at the quiet with the person at the
/// keyboard, as a purge does, and its rebuild ends it (SECTION-SCOPE 6.1, D325).
#[test]
fn a_digest_mark_starts_at_the_quiet() {
    let mut fake = Fake::new(1);
    let mut disk = Disk::new();
    disk.mkdir(1, "X", 2);
    disk.put(2, file("x.txt", 1));
    let bounds = Bounds {
        growth: 4096,
        ..Bounds::FULL
    };
    let mut index = marking(&mut fake, scope(), bounds);
    assert!(batch(&mut index, &mut fake, disk.all()));
    settle(&mut index, &mut fake);
    let built = index.pair(0).expect("a pair").0;
    let rooted = Scope {
        roots: vec!["C:\\".into(), "C:\\X".into()],
        ..scope()
    };
    index.set_scope(&mut fake, rooted).expect("a root");
    assert_eq!(
        index.unit_scope(0).expect("a scope").purge.len(),
        0,
        "a root added was marked as a purge"
    );
    fake.clock.advance(61_000);
    fake.person.last_input_ms = fake.clock.millis;
    index.retry(&mut fake).expect("a wake");
    assert!(
        matches!(index.job(), Some(index::Job::Rebuild { .. })),
        "a digest mark did not start at the quiet"
    );
    settle(&mut index, &mut fake);
    assert_eq!(index.pair(0).expect("a pair").0, built + 1);
    fake.clock.advance(61_000);
    index.retry(&mut fake).expect("a wake");
    assert!(
        index.job().is_none(),
        "the digest mark outlived its rebuild"
    );
}

/// A rebuild a mark started that memory abandons arms no timer: the mark starts it again at a
/// wake that happens anyway (SECTION-SCOPE 6.2).
#[test]
fn a_marked_rebuild_abandoned_for_memory_arms_no_timer() {
    use flashrail_index::platform::fake::memory::{windows_reading, FakeProbe};
    let mut fake = Fake::new(1);
    let mut index = slow(&mut fake, 64);
    assert!(batch(
        &mut index,
        &mut fake,
        vec![root(), d(&["a.txt", "b.txt"])]
    ));
    settle(&mut index, &mut fake);
    index
        .set_scope(&mut fake, excluding(&["C:\\D"]))
        .expect("an exclusion");
    fake.clock.advance(61_000);
    fake.person.last_input_ms = fake.clock.millis;
    index.retry(&mut fake).expect("a wake");
    assert!(
        matches!(index.job(), Some(index::Job::Rebuild { step: 0, .. })),
        "the purge did not start"
    );
    step_to(&mut index, &mut fake, 1);
    let nodes = base::file_name(0, 2, "nodes.bin");
    for _ in 0..64 {
        if fake.store.exists(&nodes) {
            break;
        }
        index.step(&mut fake).expect("a step");
    }
    assert!(fake.store.exists(&nodes), "no base file was begun");
    fake.probe = FakeProbe::new(vec![windows_reading(99, 4)]);
    index.step(&mut fake).expect("a step");
    assert!(index.job().is_none(), "not abandoned");
    assert_eq!(index.retry_state(0).abandons, 1);
    assert_eq!(
        fake.clock.timer, None,
        "a marked rebuild abandoned for memory armed the timer"
    );
}

/// While a deep listing pays, a rebuild falls due at the paid bound with no quiet and no idle,
/// and no rewrite is asked meanwhile (D323).
#[test]
fn a_paid_region_folds_while_it_pays() {
    let mut fake = Fake::new(1);
    let mut disk = Disk::new();
    disk.mkdir(1, "E", 2);
    for at in 0..12u64 {
        disk.mkdir(2, &format!("F{at:02}"), 10 + at);
    }
    let bounds = Bounds {
        growth: 4096,
        rewrite_floor: 1,
        paid: 8,
        ..Bounds::FULL
    };
    let mut index = marking(&mut fake, scope(), bounds);
    assert!(batch(&mut index, &mut fake, disk.all()));
    settle(&mut index, &mut fake);
    let built = index.pair(0).expect("a pair").0;
    index.set_deep(0, true);
    index
        .set_scope(&mut fake, excluding(&["C:\\E"]))
        .expect("an exclusion");
    index.set_scope(&mut fake, scope()).expect("undone");
    assert!(
        batch(&mut index, &mut fake, vec![disk.listing(2)]),
        "E's equal listing was not written"
    );
    assert!(
        index.job().is_none(),
        "a rewrite was asked while a deep listing paid"
    );
    let below: Vec<Listed> = (0..12u64).map(|at| disk.listing(10 + at)).collect();
    assert!(
        batch(&mut index, &mut fake, below),
        "the paid listings were not written"
    );
    assert!(
        matches!(index.job(), Some(index::Job::Rebuild { .. })),
        "a paid region did not fold at its bound"
    );
    settle(&mut index, &mut fake);
    assert_eq!(index.pair(0).expect("a pair").0, built + 1);
}

/// Header-only records kept while a debt will not pay, its deep listing idle, mark a rebuild,
/// which waits for the idle as a hidden mark does (SECTION-SCOPE 2.5, 6.1).
#[test]
fn kept_records_mark_a_rebuild_in_the_index() {
    let mut fake = Fake::new(1);
    let mut disk = Disk::new();
    disk.mkdir(1, "E", 2);
    for at in 0..12u64 {
        disk.mkdir(2, &format!("F{at:02}"), 10 + at);
    }
    let bounds = Bounds {
        growth: 4096,
        kept: 4,
        ..Bounds::FULL
    };
    let mut index = marking(&mut fake, scope(), bounds);
    assert!(batch(&mut index, &mut fake, disk.all()));
    settle(&mut index, &mut fake);
    let built = index.pair(0).expect("a pair").0;
    // N never lists: a debt that will not pay.
    disk.mkdir(1, "N", 99);
    assert!(batch(&mut index, &mut fake, vec![disk.listing(1)]));
    index
        .set_scope(&mut fake, excluding(&["C:\\E"]))
        .expect("an exclusion");
    index.set_scope(&mut fake, scope()).expect("undone");
    assert!(batch(&mut index, &mut fake, vec![disk.listing(2)]));
    let below: Vec<Listed> = (0..12u64).map(|at| disk.listing(10 + at)).collect();
    assert!(batch(&mut index, &mut fake, below));
    assert!(index.tree(0).expect("a tree").owes(99), "N is not owed");
    fake.clock.advance(61_000);
    fake.person.last_input_ms = fake.clock.millis;
    index.retry(&mut fake).expect("a wake");
    assert!(
        index.job().is_none(),
        "a kept mark started with the person at the keyboard"
    );
    fake.clock.advance(5 * 60 * 1_000);
    index.retry(&mut fake).expect("a wake");
    assert!(
        matches!(index.job(), Some(index::Job::Rebuild { .. })),
        "kept records did not mark a rebuild"
    );
    settle(&mut index, &mut fake);
    assert_eq!(index.pair(0).expect("a pair").0, built + 1);
}

// ------------------------------------------------------------------ C4b: dates

/// The dates the tables hold for a keyed child: (`placed`, `entered`), 0 for none.
fn dates_of(index: &Index, fake: &Fake, key: u64) -> (u64, u64) {
    let tables = index.tables(0).expect("tables");
    let read = tables.read(&fake.store).expect("a read");
    read.dates.get(key).unwrap_or((0, 0))
}

/// The root's listing at a stamp of its own, `D` (key 2) in it as `kind` under `name`, the
/// root's names compared exactly when `case`.
fn root_with(index: &mut Index, name: &str, kind: Kind, case: bool) -> (Listed, u64) {
    let stamp = index.take_stamp(0);
    let mut listed = root();
    listed.header.stamp = stamp;
    listed.header.case_sensitive = case;
    listed.entries = vec![
        Entry {
            kind,
            ..folder(name, 2)
        },
        file("top.txt", 1),
    ];
    listed.entries.sort_by(|a, b| a.name.cmp(&b.name));
    (listed, stamp)
}

/// A listing dates each keyed child it places (a key not listed under that name before, names
/// compared as the folder compares them) or enters (a link or a placeholder become a folder or a
/// chain, a chain become a folder that is no named root), keeps the dates it does not set, and an
/// equal listing dates nothing; an open reads them back from the list (SECTION-SCOPE 2.1).
#[test]
fn a_listing_dates_what_it_places_and_enters() {
    let mut fake = Fake::new(1);
    let mut index = first(&mut fake, scope());
    let placed = dates_of(&index, &fake, 2).0;
    assert!(placed > 0, "the first listing did not place D");
    assert_eq!(
        dates_of(&index, &fake, 2).1,
        0,
        "the first listing entered D"
    );
    let (listed, _) = root_with(&mut index, "d", Kind::Folder, false);
    assert!(batch(&mut index, &mut fake, vec![listed]));
    assert_eq!(
        dates_of(&index, &fake, 2),
        (placed, 0),
        "a rename by case alone placed it"
    );
    let (listed, renamed) = root_with(&mut index, "E", Kind::Folder, false);
    assert!(batch(&mut index, &mut fake, vec![listed]));
    assert_eq!(
        dates_of(&index, &fake, 2),
        (renamed, 0),
        "a rename did not place it"
    );
    let (listed, exact) = root_with(&mut index, "e", Kind::Folder, true);
    assert!(batch(&mut index, &mut fake, vec![listed]));
    assert_eq!(
        dates_of(&index, &fake, 2),
        (exact, 0),
        "a case rename where names compare exactly did not place it"
    );
    let (listed, _) = root_with(&mut index, "e", Kind::Link, true);
    assert!(batch(&mut index, &mut fake, vec![listed]));
    assert_eq!(
        dates_of(&index, &fake, 2),
        (exact, 0),
        "a folder become a link was dated"
    );
    let (listed, back) = root_with(&mut index, "e", Kind::Folder, true);
    assert!(batch(&mut index, &mut fake, vec![listed]));
    assert_eq!(
        dates_of(&index, &fake, 2),
        (exact, back),
        "a link become a folder was not entered"
    );
    let (listed, _) = root_with(&mut index, "e", Kind::Chain, true);
    assert!(batch(&mut index, &mut fake, vec![listed]));
    let (listed, again) = root_with(&mut index, "e", Kind::Folder, true);
    assert!(batch(&mut index, &mut fake, vec![listed]));
    assert_eq!(
        dates_of(&index, &fake, 2),
        (exact, again),
        "a chain become a folder was not entered"
    );
    let (listed, _) = root_with(&mut index, "e", Kind::Folder, true);
    assert!(
        !batch(&mut index, &mut fake, vec![listed]),
        "an equal listing wrote"
    );
    assert_eq!(
        dates_of(&index, &fake, 2),
        (exact, again),
        "an equal listing dated"
    );
    fake.store = ended(index, &mut fake);
    fake.process_ended();
    let index = open(&mut fake);
    assert_eq!(
        dates_of(&index, &fake, 2),
        (exact, again),
        "the open lost the dates"
    );

    // A chain become a folder that is a named root is not entered.
    let mut fake = Fake::new(2);
    let named = Scope {
        roots: vec!["C:\\".into(), "C:\\E".into()],
        ..scope()
    };
    let mut index = first(&mut fake, named);
    let (listed, chained) = root_with(&mut index, "E", Kind::Chain, false);
    assert!(batch(&mut index, &mut fake, vec![listed]));
    assert_eq!(dates_of(&index, &fake, 2), (chained, 0));
    let (listed, _) = root_with(&mut index, "E", Kind::Folder, false);
    assert!(batch(&mut index, &mut fake, vec![listed]));
    assert_eq!(
        dates_of(&index, &fake, 2),
        (chained, 0),
        "a named root's chain become a folder was entered"
    );
}

/// A rebuild's switch keeps no date at or below its floor, and the tail keeps a date above it
/// through the switch and an open, a child's whose facts equal the new base's too.
#[test]
fn a_switch_carries_the_dates_above_its_floor() {
    let mut fake = Fake::new(1);
    let mut index = first(&mut fake, scope());
    settle(&mut index, &mut fake);
    assert_eq!(
        index.pair(0).expect("a pair").0,
        1,
        "the first base did not install"
    );
    assert_eq!(
        dates_of(&index, &fake, 2),
        (0, 0),
        "a date at or below the floor was carried"
    );
    assert_eq!(index.tables(0).expect("tables").dated(), 0);
    index.start(true);
    index.step(&mut fake).expect("the rebuild's first step");
    let stamp = index.take_stamp(0);
    let mut listed = root();
    listed.header.stamp = stamp;
    listed.entries.push(folder("E", 3));
    listed.entries.sort_by(|a, b| a.name.cmp(&b.name));
    assert!(batch(&mut index, &mut fake, vec![listed]));
    settle(&mut index, &mut fake);
    assert_eq!(
        index.pair(0).expect("a pair").0,
        2,
        "the rebuild did not install"
    );
    assert_eq!(
        dates_of(&index, &fake, 3),
        (stamp, 0),
        "the switch lost a date above its floor"
    );
    fake.store = ended(index, &mut fake);
    fake.process_ended();
    let index = open(&mut fake);
    assert_eq!(dates_of(&index, &fake, 3), (stamp, 0), "the open lost it");

    // F placed before the snapshot, D renamed away and back after it: the root's tail record
    // equals the new base, and keeps D's date above the floor alone.
    let mut fake = Fake::new(1);
    let mut index = first(&mut fake, scope());
    settle(&mut index, &mut fake);
    let early = index.take_stamp(0);
    let mut listed = root();
    listed.header.stamp = early;
    listed.entries.push(folder("F", 4));
    listed.entries.sort_by(|a, b| a.name.cmp(&b.name));
    assert!(batch(&mut index, &mut fake, vec![listed.clone()]));
    index.start(true);
    index.step(&mut fake).expect("the rebuild's first step");
    let away_at = index.take_stamp(0);
    let mut away = listed.clone();
    away.header.stamp = away_at;
    for entry in away.entries.iter_mut() {
        if entry.name == b"D" {
            entry.name = b"Dx".to_vec();
        }
    }
    away.entries.sort_by(|a, b| a.name.cmp(&b.name));
    assert!(batch(&mut index, &mut fake, vec![away]));
    let back = index.take_stamp(0);
    let mut home = listed.clone();
    home.header.stamp = back;
    assert!(batch(&mut index, &mut fake, vec![home]));
    settle(&mut index, &mut fake);
    assert_eq!(
        index.pair(0).expect("a pair").0,
        2,
        "the rebuild did not install"
    );
    assert_eq!(
        dates_of(&index, &fake, 4),
        (0, 0),
        "F's date at or below the floor was carried through the tail"
    );
    assert_eq!(
        dates_of(&index, &fake, 2),
        (back, 0),
        "the switch lost a date of a child equal to its base"
    );
}

/// A first crawl's content stamps and dates end with its switch (S9): after 300 folders listed
/// whole and their rebuild in one process, the tables hold no stamp, no date and no file. The
/// batch had room for its dates.
#[test]
fn a_crawl_s_stamps_end_with_its_switch() {
    let mut fake = Fake::new(1);
    let mut index = open(&mut fake);
    let mut entries = vec![file("top.txt", 1)];
    let mut listings = Vec::new();
    for at in 0..300u64 {
        let name = format!("F{at:03}");
        entries.push(folder(&name, 10 + at));
        let bytes = name.into_bytes();
        listings.push(Listed {
            header: index::header(10 + at, 1, &bytes, &[bytes.clone()], Outcome::Listed, false),
            entries: vec![file("in.txt", 1)],
        });
    }
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    listings.insert(0, Listed { entries, ..root() });
    assert!(batch(&mut index, &mut fake, listings));
    assert_eq!(
        index.counts.reloads, 0,
        "the batch had no room for its dates"
    );
    let tables = index.tables(0).expect("tables");
    assert_eq!(
        (tables.stamped(), tables.dated()),
        (301, 300),
        "the crawl's stamps and dates"
    );
    settle(&mut index, &mut fake);
    assert_eq!(
        index.pair(0).expect("a pair").0,
        1,
        "the rebuild did not install"
    );
    let tables = index.tables(0).expect("tables");
    assert_eq!(
        (tables.stamped(), tables.dated()),
        (0, 0),
        "the switch kept the crawl's stamps"
    );
    assert_eq!(table_files(&fake), 0, "a table's file outlived the switch");
}

// ------------------------------------------------------------------ the tree

/// Every place reads by its key what its walk gives, in the order of the keys, in 24 bytes and
/// its name; a folder not placed has none.
#[test]
fn a_place_is_24_bytes_and_its_name() {
    let mut fake = Fake::new(1);
    let mut index = first(&mut fake, scope());
    settle(&mut index, &mut fake);
    // Keys in no order, some of them nested.
    let keys: Vec<u64> = (0..40).map(|at| 100 + (at * 17) % 40).collect();
    let mut entries: Vec<Entry> = vec![folder("D", 2), file("top.txt", 1)];
    entries.extend(keys.iter().map(|key| folder(&format!("F{key}"), *key)));
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    let root = Listed { entries, ..root() };
    let mut listings = vec![root];
    for key in &keys {
        let name = format!("F{key}").into_bytes();
        listings.push(Listed {
            header: index::header(*key, 1, &name, &[name.clone()], Outcome::Listed, false),
            entries: vec![file("in.txt", 1)],
        });
    }
    assert!(batch(&mut index, &mut fake, listings));
    let tree = index.tree(0).expect("a tree");
    let places: Vec<(u64, Vec<u8>)> = tree
        .placed
        .iter()
        .map(|(key, place)| (key, place.name.to_vec()))
        .collect();
    assert!(
        places.windows(2).all(|two| two[0].0 < two[1].0),
        "{places:?}"
    );
    assert!(places.len() >= 41, "{places:?}");
    for (key, place) in tree.placed.iter() {
        assert_eq!(tree.placed.get(key), Some(place));
    }
    for key in &keys {
        let place = tree.placed.get(*key).expect("a place");
        assert_eq!((place.parent, place.kind), (1, Kind::Folder));
        assert_eq!(place.name, format!("F{key}").as_bytes());
        assert!(place.current && !place.at_base);
    }
    assert_eq!(tree.placed.get(99), None);
    let names: usize = places.iter().map(|(_, name)| name.len()).sum();
    assert_eq!(tree.placed.bytes(), (24 * places.len() + names) as u64);
}

// ------------------------------------------------------------------ the scan array

/// 400 publishes of entries that come and go, some with a write of theirs failing: the scan array
/// holds what each was given, its columns right, and writes what came and what left alone; its
/// files are two, and gone with the entries. Another pair takes none of its slots.
#[test]
fn a_scan_holds_what_it_was_given() {
    let mut store = FakeStore::new(5);
    build::build(&mut store, &plan(8 << 20), &mut Kids::new()).expect("a build");
    let base = Arc::new(build::read(&store, 0, 1, false).expect("the base reads"));
    let tables = Tables::new(0, base.clone(), 1);
    let mut scan = Scan::default();
    let mut rng = Rng::new(11);
    let mut given: Vec<u32> = Vec::new();
    let mut most = 0;
    let mut checked_rounds = 0u32;
    let check_orders = |scan: &Scan, store: &FakeStore, label: &str| {
        let slots = scan.view(store).expect("slots");
        let rank_bytes = scan.rank_order(store).expect("rank_order");
        let time_bytes = scan.time_order(store).expect("time_order");
        let got_rank: Vec<u32> = rank_bytes
            .chunks_exact(4)
            .map(|c| u32::from_le_bytes(c.try_into().expect("four")))
            .collect();
        let got_time: Vec<u32> = time_bytes
            .chunks_exact(4)
            .map(|c| u32::from_le_bytes(c.try_into().expect("four")))
            .collect();
        let mut want_rank: Vec<(u32, u32, u32)> = Vec::new();
        let mut want_time: Vec<(u32, u32, u32)> = Vec::new();
        for (at, sl) in slots.chunks_exact(68).enumerate() {
            let Some(u) = scan::slot_unit(sl) else {
                continue;
            };
            let (rw, tw) = scan::slot_words(sl);
            want_rank.push((u, scan::sort_word(rw), at as u32));
            want_time.push((u, scan::sort_word(tw), at as u32));
        }
        want_rank.sort_unstable();
        want_time.sort_unstable();
        let want_rank: Vec<u32> = want_rank.into_iter().map(|(_, _, s)| s).collect();
        let want_time: Vec<u32> = want_time.into_iter().map(|(_, _, s)| s).collect();
        assert_eq!(got_rank, want_rank, "{label}: rank_order mismatch");
        assert_eq!(got_time, want_time, "{label}: time_order mismatch");
    };
    for round in 0..400u64 {
        // Never more than the base holds; whole at times, none at times.
        let was = given.clone();
        let density = if round % 40 == 20 { 1 } else { 12 };
        given.retain(|_| !rng.one_in(9) && round % 100 != 99);
        given.extend((0..492).filter(|_| rng.one_in(density)));
        given.sort_unstable();
        given.dedup();
        let came = given.iter().filter(|rank| !was.contains(rank)).count();
        let left = was.iter().filter(|rank| !given.contains(rank)).count();
        let pair = (1, round / 150);
        let next = {
            let read = tables.read(&store).expect("a read");
            let scope = UnitScope::whole();
            let dates = Dates::default();
            let (tree, _) = current_tree(&read, 1, &scope, &dates, &mut Work::default());
            let changes: Vec<Changed> = given
                .iter()
                .map(|rank| Changed {
                    folder: read.base.folder_key(read.base.entry(*rank).folder),
                    source: ScanSource::Base(*rank),
                })
                .collect();
            let mut next = scan.begin();
            scan.unit(
                &store, &mut next, 0, pair, &read, &tree, &scope, &dates, false, None, &changes,
            )
            .expect("worked out");
            next
        };
        let failing = rng.one_in(4);
        store.fail_table_write = failing.then(|| rng.below(5) as u32);
        let wrote = scan.written();
        let order_wrote = scan.order_written();
        let maps = scan.maps_held();
        let gone = scan.take(&mut store, next).expect("taken");
        let failed = failing && store.fail_table_write.take().is_none();
        let new_pair = round > 0 && round % 150 == 0;
        if !new_pair {
            assert_eq!(gone, left, "round {round}");
            let grew = came > left;
            if !failed && maps == 4 && scan.maps_held() == 4 && !grew {
                checked_rounds += 1;
                // The index built again at most.
                let most = 68 * came.max(left) + 4 * (came + left) + 4 * 2_048;
                let wrote = scan.written() - wrote;
                assert!(wrote <= most as u64, "round {round}: {wrote} bytes");
                let ow = scan.order_written() - order_wrote;
                assert!(
                    ow <= 8 * given.len() as u64,
                    "round {round}: order_written {ow} > 8 * {}",
                    given.len()
                );
            }
        }
        check_orders(&scan, &store, &format!("round {round} after take"));
        let view = base.view(&store).expect("a view");
        let slots = scan.view(&store).expect("the slots");
        let mut held: Vec<(u64, Vec<u8>)> = scan::entries(slots, 0, &[], view)
            .map(|(folder, entry)| (folder, entry.name.to_vec()))
            .collect();
        held.sort();
        let mut want: Vec<(u64, Vec<u8>)> = given
            .iter()
            .map(|rank| {
                let entry = view.entry(*rank);
                (view.folder_key(entry.folder), entry.name.to_vec())
            })
            .collect();
        want.sort();
        assert_eq!(held, want, "round {round}");
        assert_eq!(scan::stale(slots, 0, &[], view), 0, "round {round}");
        for slot in slots
            .chunks_exact(68)
            .filter(|slot| slot[36..44] != [0u8; 8])
        {
            let rank = u32::from_le_bytes(slot[44..48].try_into().expect("four"));
            let entry = view.entry(rank);
            assert_eq!(slot[48..52], entry.kib.to_le_bytes(), "round {round}");
            assert_eq!(slot[52..56], entry.time.to_le_bytes(), "round {round}");
        }
        assert_eq!(scan::entries(slots, 1, &[], view).count(), 0);
        let files = store
            .files()
            .iter()
            .filter(|file| file.starts_with("scan-"))
            .count();
        assert_eq!(files, scan.maps_held(), "round {round}");
        most = most.max(given.len());
        if round % 37 == 36 {
            scan.shrink(&mut store).expect("shrunk");
            let slots = scan.view(&store).expect("the slots");
            assert_eq!(
                scan::entries(slots, 0, &[], view_of(&base, &store)).count(),
                given.len()
            );
            check_orders(&scan, &store, &format!("round {round} after shrink"));
        }
    }
    assert!(checked_rounds >= 1, "maps == 4 bound never ran");
    assert!(most > 480, "the scan held {most} at most");
    let next = scan.begin();
    scan.take(&mut store, next).expect("none");
    scan.shrink(&mut store).expect("shrunk");
    assert_eq!((scan.maps_held(), scan.bytes(&store)), (0, 0));
    assert!(!store.files().iter().any(|file| file.starts_with("scan-")));
}

fn view_of<'a>(base: &'a base::Base, store: &'a FakeStore) -> base::BaseView<'a> {
    base.view(store).expect("a view")
}

/// 40 names that come and go, every one a change: what the scan array writes follows them, a
/// publish that changes nothing writes nothing, and its files are two, gone with the entries.
#[test]
fn the_scan_array_writes_what_came_and_what_left() {
    let mut fake = Fake::new(1);
    let mut index = first(&mut fake, scope());
    settle(&mut index, &mut fake);
    let mut rng = Rng::new(3);
    let mut names: Vec<String> = Vec::new();
    let mut most = 0;
    let mut checked_rounds = 0u32;
    for round in 0..400 {
        let mut now: Vec<String> = names.iter().filter(|_| !rng.one_in(5)).cloned().collect();
        for _ in 0..rng.below(6) {
            let name = format!("n{:03}.txt", rng.below(40));
            if !now.contains(&name) {
                now.push(name);
            }
        }
        now.sort();
        let came = now.iter().filter(|name| !names.contains(name)).count();
        let left = names.iter().filter(|name| !now.contains(name)).count();
        let shown: Vec<&str> = now.iter().map(String::as_str).collect();
        let was = index.shared().read().unwrap().scan.written();
        let order_was = index.shared().read().unwrap().scan.order_written();
        let maps_were = index.shared().read().unwrap().scan.maps_held();
        let appended = batch(&mut index, &mut fake, vec![d(&shown)]);
        assert_eq!(appended, came + left > 0 || round == 0, "round {round}");
        let wrote = index.shared().read().unwrap().scan.written() - was;
        let order_wrote = index.shared().read().unwrap().scan.order_written() - order_was;
        // A slot and at most two places of the index each, and the index built again; the files'
        // making aside.
        if maps_were == 4 {
            checked_rounds += 1;
            let most_now = 68 * came.max(left) + 4 * (came + left) + 4 * 64;
            assert!(
                wrote <= most_now as u64,
                "round {round}: {wrote} bytes for {came} and {left}"
            );
            assert!(
                order_wrote <= 8 * now.len() as u64,
                "round {round}: order_written {order_wrote} > 8 * {}",
                now.len()
            );
        }
        let want: Vec<String> = now.iter().map(|name| format!("C:\\D\\{name}")).collect();
        let mut got = paths(&index, &fake);
        got.retain(|path| path.starts_with("C:\\D\\"));
        assert_eq!(got, want, "round {round}");
        assert_eq!(
            index.shared().read().unwrap().changed_in(&fake.store, 0, 2),
            now.len()
        );
        assert_eq!(fake.store.maps_held(), maps(&index), "round {round}");
        assert!(scan_files(&fake) <= 4, "round {round}");
        assert!(
            index.search().liveness(&fake.store).is_ok(),
            "round {round}"
        );
        most = most.max(now.len());
        names = now;
    }
    assert!(checked_rounds >= 1, "maps_were == 4 bound never ran");
    assert!(most > 10, "the entries were at most {most}");
    let was = index.shared().read().unwrap().scan.written();
    let shown: Vec<&str> = names.iter().map(String::as_str).collect();
    assert!(!batch(&mut index, &mut fake, vec![d(&shown)]));
    assert_eq!(
        index.shared().read().unwrap().scan.written(),
        was,
        "an equal listing wrote"
    );
    index.start(true);
    settle(&mut index, &mut fake);
    assert_eq!(
        (
            scan_files(&fake),
            index.shared().read().unwrap().scan.maps_held()
        ),
        (0, 0)
    );
    assert_eq!(fake.store.maps_held(), maps(&index));
}

/// A scan array past its first sizes, rewritten and reopened, answers each entry once; an entry
/// of the base whose folder moved is read there.
#[test]
fn a_scan_array_grows_shrinks_and_reads_the_base() {
    let mut fake = Fake::new(1);
    let mut index = first(&mut fake, scope());
    settle(&mut index, &mut fake);
    let names: Vec<String> = (0..1_500).map(|at| format!("n{at:05}.txt")).collect();
    let shown: Vec<&str> = names.iter().map(String::as_str).collect();
    // A rewrite's one record lies where the last one's did, and its names where others were.
    for now in [&["b1.txt", "c1.txt"][..], &["a0.txt", "b1.txt", "c1.txt"]] {
        assert!(batch(&mut index, &mut fake, vec![d(now)]));
        index.start(false);
        settle(&mut index, &mut fake);
    }
    assert_eq!(index.search().liveness(&fake.store), Ok(()));
    assert_eq!(paths(&index, &fake).len(), 4);
    for end in [100, 700, 1_500] {
        assert!(batch(&mut index, &mut fake, vec![d(&shown[..end])]));
        assert_eq!(paths(&index, &fake).len(), end + 1);
    }
    let grown = index.parts(&fake).expect("the parts").scan;
    assert!(grown >= 1_500 * 72, "{grown}");
    index.start(false);
    settle(&mut index, &mut fake);
    let shrunk = index.parts(&fake).expect("the parts").scan;
    assert!(
        shrunk <= 1_500 * 76 + 4_096 + 6 * 4_096,
        "{shrunk} after a rewrite, {grown} before"
    );
    assert_eq!(paths(&index, &fake).len(), 1_501);
    assert_eq!(
        index.shared().read().unwrap().changed_in(&fake.store, 0, 2),
        1_500
    );
    // Into the base, then D moves to E: its files answer from the base's bytes.
    index.start(true);
    settle(&mut index, &mut fake);
    let moved = Listed {
        header: index::header(2, 1, b"E", &[b"E".to_vec()], Outcome::Listed, false),
        ..d(&shown)
    };
    let root = Listed {
        entries: vec![folder("E", 2), file("top.txt", 1)],
        ..root()
    };
    assert!(batch(&mut index, &mut fake, vec![root, moved]));
    let got = paths(&index, &fake);
    assert_eq!((got.len(), got[0].as_str()), (1_501, "C:\\E\\n00000.txt"));
    assert_eq!(
        index.shared().read().unwrap().changed_in(&fake.store, 0, 2),
        1_500
    );
    fake.store = ended(index, &mut fake);
    fake.process_ended();
    let index = open(&mut fake);
    assert_eq!(paths(&index, &fake), got);
    assert_eq!(
        (scan_files(&fake), fake.store.maps_held()),
        (4, maps(&index))
    );
}

/// A scan write that fails, whichever it is, fails no publish: the entries answer from memory,
/// and from their files again at the next.
#[test]
fn a_scan_write_that_fails_fails_no_publish() {
    let mut failed = 0;
    for nth in 0..24 {
        let mut fake = Fake::new(1);
        let mut index = first(&mut fake, scope());
        settle(&mut index, &mut fake);
        assert!(batch(&mut index, &mut fake, vec![d(&["a.txt", "b.txt"])]));
        fake.store.fail_table_write = Some(nth);
        assert!(batch(
            &mut index,
            &mut fake,
            vec![d(&["a.txt", "b.txt", "c.txt"])]
        ));
        if fake.store.fail_table_write.take().is_some() {
            break;
        }
        let shown = [
            "C:\\D\\a.txt",
            "C:\\D\\b.txt",
            "C:\\D\\c.txt",
            "C:\\top.txt",
        ];
        assert_eq!(paths(&index, &fake), shown, "write {nth}");
        assert_eq!(index.search().liveness(&fake.store), Ok(()), "write {nth}");
        if index.counts.reloads == 0 {
            // Past the tables' own: any of the scan's four puts (slots, index, rank, time).
            failed += 1;
            assert_eq!(
                index.shared().read().unwrap().scan.maps_held(),
                3,
                "write {nth}"
            );
        }
        assert!(batch(&mut index, &mut fake, vec![d(&["a.txt", "b.txt"])]));
        assert_eq!(
            index.shared().read().unwrap().scan.maps_held(),
            4,
            "write {nth}"
        );
        assert_eq!(fake.store.maps_held(), maps(&index), "write {nth}");
        assert_eq!(
            paths(&index, &fake),
            ["C:\\D\\a.txt", "C:\\D\\b.txt", "C:\\top.txt"]
        );
    }
    assert!(failed >= 4, "only {failed} writes were the scan's");
}

// ------------------------------------------------------------------ the guards

/// Two units of the same two files, both settled in a base of their own, then changed.
fn two_units(fake: &mut Fake) -> Index {
    let meta = |id: u32, mount: &str| UnitMeta {
        id,
        mount: mount.into(),
        root: 1,
        present: true,
        time_bias: 0,
    };
    let scope = Scope {
        roots: vec!["C:\\".into(), "D:\\".into()],
        ..scope()
    };
    let bounds = Bounds {
        growth: 4096,
        ..Bounds::FULL
    };
    let metas = vec![meta(0, "C:"), meta(1, "D:")];
    let mut index = Index::open(fake, 1, scope, bounds, metas).expect("open");
    for listings in [vec![root(), d(&["a.txt"])], vec![d(&["a.txt", "b.txt"])]] {
        let of = |unit: u32| UnitBatch {
            unit,
            listings: listings.clone(),
            cursor: None,
        };
        index.batch(fake, vec![of(0), of(1)]).expect("a batch");
        for _ in 0..2 {
            settle(&mut index, fake);
            index.retry(fake).expect("a wake");
        }
    }
    // Each unit in a base of its own, whichever fell due first.
    let nudge = |unit: u32, name: &str| UnitBatch {
        unit,
        listings: vec![d(&["a.txt", "b.txt", name])],
        cursor: None,
    };
    for name in ["c.txt", "d.txt"] {
        index
            .batch(fake, vec![nudge(0, name), nudge(1, name)])
            .expect("a batch");
        settle(&mut index, fake);
    }
    assert!(index.pair(0).expect("a pair").0 > 0 && index.pair(1).expect("a pair").0 > 0);
    assert_eq!(paths(&index, fake).len(), 8, "{:?}", paths(&index, fake));
    index
}

fn changed_batch(unit: u32) -> Vec<UnitBatch> {
    vec![UnitBatch {
        unit,
        listings: vec![d(&["b.txt", "e.txt"])],
        cursor: None,
    }]
}

/// What reads a unit: each of these is asked after its bytes went bad.
#[derive(Clone, Copy, Debug)]
enum Reads {
    Publish,
    Query,
    Liveness,
    Batch,
    Rewrite,
    Scope,
}

/// After unit 0's bytes went bad, what `reads` asks withdraws it: the other unit answers on, what
/// it held is let go, the unit is named to be listed again, and comes back.
fn withdrawn(fake: &mut Fake, mut index: Index, reads: Reads, what: &str) {
    let other: Vec<String> = paths_of(&index, fake, "D:\\");
    match reads {
        Reads::Publish => {
            let away = UnitMeta {
                id: 1,
                mount: "D:".into(),
                root: 1,
                present: false,
                time_bias: 0,
            };
            let back = UnitMeta {
                present: true,
                ..away.clone()
            };
            index.set_units(fake, vec![away]).expect("a publish");
            index.set_units(fake, vec![back]).expect("a publish");
        }
        Reads::Query => {
            // SECTION-F13B 6.9: a decode panic marks unit 0 sick and retries the query without it
            // so the healthy drive (unit 1) still answers.
            let found = index
                .search()
                .query(&fake.store, "txt", &[], 50, 0, 0, false);
            assert!(
                !found.is_empty() && found.iter().all(|row| row.unit == 1),
                "{what}: {found:?}"
            );
            index.retry(fake).expect("a wake");
        }
        Reads::Liveness => {
            assert!(index.search().liveness(&fake.store).is_err(), "{what}");
            index.retry(fake).expect("a wake");
        }
        Reads::Batch => {
            let answer = index.batch(fake, changed_batch(0));
            assert_eq!(answer, Err(StoreError::Missing), "{what}");
        }
        Reads::Rewrite => {
            index.start(false);
            let answer = index.step(fake);
            assert_eq!(answer, Err(StoreError::Missing), "{what}");
        }
        Reads::Scope => {
            let opened = Scope {
                excluded: Vec::new(),
                ..index.scope().clone()
            };
            index.set_scope(fake, opened).expect("a scope");
        }
    }
    index.retry(fake).expect("a wake");
    assert_eq!(index.counts.quarantined, 1, "{what}");
    assert_eq!(index.take_withdrawn(), [0], "{what}");
    assert!(index.take_withdrawn().is_empty(), "{what}");
    assert_eq!(paths(&index, fake), other, "{what}: the other unit");
    assert!(index.job().is_none() && index.settled(), "{what}");
    assert_eq!(fake.store.maps_held(), maps(&index), "{what}: its mappings");
    let again = |listings: Vec<Listed>| {
        vec![UnitBatch {
            unit: 0,
            listings,
            cursor: None,
        }]
    };
    let listings = again(vec![root(), d(&["a.txt", "b.txt"])]);
    assert_eq!(index.batch(fake, listings), Ok(true), "{what}");
    let mut whole = vec!["C:\\D\\a.txt", "C:\\D\\b.txt", "C:\\top.txt"];
    assert_eq!(
        paths_of(&index, fake, "C:\\"),
        whole,
        "{what}: it came back"
    );
    settle(&mut index, fake);
    assert_eq!(
        paths_of(&index, fake, "C:\\"),
        whole,
        "{what}: after its rebuild"
    );
    assert_eq!(fake.store.maps_held(), maps(&index), "{what}");
    fake.store = ended(index, fake);
    fake.process_ended();
    let index = open(fake);
    whole.sort_unstable();
    assert_eq!(
        paths_of(&index, fake, "C:\\"),
        whole,
        "{what}: after a reopen"
    );
}

fn paths_of(index: &Index, fake: &Fake, root: &str) -> Vec<String> {
    let mut all = paths(index, fake);
    all.retain(|path| path.starts_with(root));
    all
}

/// A base whose files went bad while it was mapped: whatever reads it, its unit is withdrawn.
#[test]
fn a_corrupt_base_is_withdrawn_wherever_it_is_read() {
    for reads in [Reads::Publish, Reads::Query, Reads::Liveness, Reads::Batch] {
        let mut fake = Fake::new(1);
        let index = two_units(&mut fake);
        let n = index.pair(0).expect("a pair").0;
        for name in ["nodes.bin", "fents.bin", "kidx.bin", "kids.bin"] {
            let file = base::file_name(0, n, name);
            let len = fake.store.bytes(&file).expect("a file").len();
            fake.store
                .write(&file, 0, &vec![0xEE; len])
                .expect("the damage");
        }
        withdrawn(&mut fake, index, reads, &format!("{reads:?}"));
    }
}

/// A record of the list that went bad after it was applied: the same.
#[test]
fn a_corrupt_record_is_withdrawn_wherever_it_is_read() {
    for reads in [
        Reads::Publish,
        Reads::Query,
        Reads::Liveness,
        Reads::Batch,
        Reads::Rewrite,
        Reads::Scope,
    ] {
        let mut fake = Fake::new(1);
        let mut index = two_units(&mut fake);
        if matches!(reads, Reads::Scope) {
            let closed = Scope {
                excluded: vec!["C:\\D\\x".into()],
                ..index.scope().clone()
            };
            index.set_scope(&mut fake, closed).expect("an exclusion");
        }
        // More records than the other unit's, so the job asked for is this one's.
        index.batch(&mut fake, changed_batch(0)).expect("a batch");
        let mut extra = changed_batch(0);
        extra[0].listings = vec![Listed {
            entries: vec![folder("D", 2), file("top.txt", 1), file("top2.txt", 1)],
            ..root()
        }];
        index.batch(&mut fake, extra).expect("a batch");
        // Kept for this generation: `withdrawn` reads them after the damage.
        assert_eq!(paths(&index, &fake).len(), 8, "{reads:?}");
        let (n, k, _) = index.pair(0).expect("a pair");
        let list = storage::list_name(0, n, k);
        let bytes = fake.store.read(&list).expect("the list");
        for (at, len, kind) in frames(&bytes) {
            if kind == REPL {
                fake.store
                    .write(&list, at as u64, &vec![0xFF; len])
                    .expect("the damage");
            }
        }
        withdrawn(&mut fake, index, reads, &format!("{reads:?}"));
    }
}

/// A reload whose list does not replay to its end withdraws its unit: nothing reads the
/// half-applied tables.
#[test]
fn a_reload_that_does_not_replay_withdraws_the_unit() {
    let mut fake = Fake::new(1);
    let mut index = two_units(&mut fake);
    let (n, k, _) = index.pair(0).expect("a pair");
    let list = storage::list_name(0, n, k);
    let bytes = fake.store.read(&list).expect("the list");
    let (at, _, _) = frames(&bytes)
        .into_iter()
        .find(|(_, _, kind)| *kind == COMMIT)
        .expect("a COMMIT");
    // A `COMMIT` is read by a replay alone.
    fake.store
        .write(&list, at as u64 + 4, &[0xEE; 4])
        .expect("the damage");
    let other = paths_of(&index, &fake, "D:\\");
    fake.store.fail_table_write = Some(0);
    let answer = index.batch(&mut fake, changed_batch(0));
    assert_eq!(answer, Err(StoreError::Missing));
    assert_eq!((index.counts.quarantined, index.counts.reloads), (1, 0));
    assert_eq!(index.take_withdrawn(), [0]);
    assert_eq!(paths(&index, &fake), other);
    assert_eq!(fake.store.maps_held(), maps(&index));
}

/// An open whose store refuses it past its bases leaves no mapping, no range and no file, and the
/// next open is whole.
#[test]
fn an_open_that_fails_leaves_nothing() {
    let mut fake = Fake::new(1);
    let mut index = first(&mut fake, scope());
    settle(&mut index, &mut fake);
    assert!(batch(&mut index, &mut fake, vec![d(&["b.txt"])]));
    let shown = paths(&index, &fake);
    let (n, k, end) = index.pair(0).expect("a pair");
    fake.store = ended(index, &mut fake);
    fake.process_ended();
    // What a torn append leaves: an open zeroes it, and this one cannot.
    let list = storage::list_name(0, n, k);
    fake.store.write(&list, end + 9, &[7; 3]).expect("the tail");
    fake.store.fail_write = Some(0);
    let meta = UnitMeta {
        id: 0,
        mount: "C:".into(),
        root: 1,
        present: true,
        time_bias: 0,
    };
    let bounds = Bounds {
        growth: 4096,
        ..Bounds::FULL
    };
    let opened = Index::open(&mut fake, 1, scope(), bounds, vec![meta]);
    assert_eq!(opened.map(|_| ()).err(), Some(StoreError::Full));
    assert_eq!(
        (
            fake.store.maps_held(),
            table_files(&fake),
            scan_files(&fake)
        ),
        (0, 0, 0)
    );
    assert!(fake.faults.ranges.is_empty());
    let index = open(&mut fake);
    assert_eq!(paths(&index, &fake), shown);
    assert_eq!(fake.store.maps_held(), maps(&index));
}

// ------------------------------------------------------------------ the rebuild in steps

/// An index whose builds take one folder a step.
fn slow(fake: &mut Fake, mem_check_bytes: u64) -> Index {
    let bounds = Bounds {
        growth: 4096,
        build_folders: 1,
        mem_check_bytes,
        ..Bounds::FULL
    };
    let meta = UnitMeta {
        id: 0,
        mount: "C:".into(),
        root: 1,
        present: true,
        time_bias: 0,
    };
    Index::open(fake, 1, scope(), bounds, vec![meta]).expect("open")
}

/// `C:\F<at>`, key 100 and `at`, with these files.
fn f(at: u64, files: &[String]) -> Listed {
    let name = format!("F{at:02}").into_bytes();
    Listed {
        header: index::header(100 + at, 1, &name, &[name.clone()], Outcome::Listed, false),
        entries: files.iter().map(|one| file(one, 1)).collect(),
    }
}

/// The root's listing over these folders, by number.
fn over(folders: &BTreeMap<u64, Vec<String>>) -> Listed {
    Listed {
        entries: folders
            .keys()
            .map(|at| folder(&format!("F{at:02}"), 100 + at))
            .collect(),
        ..root()
    }
}

fn want(folders: &BTreeMap<u64, Vec<String>>) -> Vec<String> {
    let mut out: Vec<String> = folders
        .iter()
        .flat_map(|(at, files)| files.iter().map(move |one| format!("C:\\F{at:02}\\{one}")))
        .collect();
    out.sort();
    out
}

/// Batches of every kind between the steps of six rebuilds: files changed, folders made and gone,
/// and the folder a step just built. Each answers at once and after the switch, and a reopen
/// answers the same.
#[test]
fn batches_between_the_steps_of_a_rebuild_survive_it() {
    let mut fake = Fake::new(1);
    let mut index = slow(&mut fake, 64 << 20);
    let mut folders: BTreeMap<u64, Vec<String>> = BTreeMap::new();
    for at in 0..20 {
        folders.insert(at, (0..5).map(|one| format!("o{one}.txt")).collect());
    }
    let mut first = vec![over(&folders)];
    first.extend(folders.iter().map(|(at, files)| f(*at, files)));
    assert!(batch(&mut index, &mut fake, first));
    settle_all(&mut index, &mut fake);
    let mut rng = Rng::new(21);
    let (mut between, mut made) = (0, 0);
    for round in 0..6u64 {
        index.start(true);
        while index.wants_a_step() {
            index.step(&mut fake).expect("a step");
            if index.job().is_none() {
                break;
            }
            let at = rng.below(26) as u64;
            let listings = if rng.one_in(6) && folders.len() > 8 {
                folders.remove(&at);
                vec![over(&folders)]
            } else {
                let new = !folders.contains_key(&at);
                made += usize::from(new);
                let files = folders.entry(at).or_default();
                files.retain(|_| !rng.one_in(3));
                let name = format!("n{round}{:03}.txt", rng.below(1_000));
                if !files.contains(&name) {
                    files.push(name);
                }
                files.sort();
                let mut listings = vec![f(at, files)];
                if new {
                    listings.insert(0, over(&folders));
                }
                listings
            };
            batch(&mut index, &mut fake, listings);
            between += 1;
            assert_eq!(paths(&index, &fake), want(&folders), "round {round}");
        }
        settle_all(&mut index, &mut fake);
        assert_eq!(
            paths(&index, &fake),
            want(&folders),
            "round {round}: after the switch"
        );
        assert_eq!(fake.store.maps_held(), maps(&index), "round {round}");
        assert!(
            table_files(&fake) <= 4,
            "round {round}: {}",
            table_files(&fake)
        );
    }
    assert!(
        between >= 100 && made >= 5,
        "{between} batches between steps, {made} new folders"
    );
    assert_eq!(index.counts.reloads, 0);
    fake.store = ended(index, &mut fake);
    fake.process_ended();
    let index = open(&mut fake);
    assert_eq!(paths(&index, &fake), want(&folders));
}

fn settle_all(index: &mut Index, fake: &mut Fake) {
    for _ in 0..400 {
        if !index.wants_a_step() {
            break;
        }
        index.step(fake).expect("a step");
    }
    assert!(index.settled(), "a job did not end: {:?}", index.job());
}

/// Critical read while a build writes: it ends there with nothing left, waits 15, 30, 60 and 60
/// minutes after each in a row with one timer set, and no wake before begins another; the next
/// runs at Pressure sizes, and an install ends it all.
#[test]
fn a_critical_reading_mid_build_abandons_it_and_waits() {
    use flashrail_index::platform::fake::memory::{windows_reading, FakeProbe};
    let calm = windows_reading(50, 50);
    let critical = windows_reading(99, 4);
    let mut fake = Fake::new(1);
    let mut index = slow(&mut fake, 64);
    assert!(batch(&mut index, &mut fake, vec![root(), d(&["a.txt"])]));
    let shown = paths(&index, &fake);
    let held = fake.store.maps_held();
    for (at, delay) in [0usize, 1, 2, 2].into_iter().enumerate() {
        assert!(
            matches!(index.job(), Some(index::Job::Rebuild { step: 0, .. })),
            "attempt {at}"
        );
        // Critical once its first files are there.
        step_to(&mut index, &mut fake, 1);
        let nodes = base::file_name(0, 1, "nodes.bin");
        for _ in 0..64 {
            if fake.store.exists(&nodes) {
                break;
            }
            index.step(&mut fake).expect("a step");
        }
        assert!(
            fake.store.exists(&nodes),
            "attempt {at}: no base file was begun"
        );
        fake.probe = FakeProbe::new(vec![critical]);
        index.step(&mut fake).expect("a step");
        assert!(index.job().is_none(), "attempt {at}: not abandoned");
        let state = index.retry_state(0);
        assert_eq!(
            (state.abandons, state.failures),
            (at as u32 + 1, 0),
            "attempt {at}"
        );
        let until = fake.clock.millis + REBUILD_BACKOFF_MS[delay];
        assert_eq!(
            (state.next_rebuild_ms, fake.clock.timer),
            (Some(until), Some(until))
        );
        let left = fake.store.files();
        let of_it = |file: &&String| file.contains("base-1\\") || file.contains("\\build-");
        assert_eq!(
            left.iter().filter(of_it).count(),
            0,
            "attempt {at}: {left:?}"
        );
        assert_eq!(
            (fake.store.maps_held(), table_files(&fake)),
            (held, 4),
            "attempt {at}"
        );
        assert_eq!(paths(&index, &fake), shown);
        fake.probe = FakeProbe::new(vec![calm]);
        // Wakes before it: none begins one, whatever the reading.
        for _ in 0..50 {
            index.retry(&mut fake).expect("a wake");
            assert!(index.job().is_none(), "attempt {at}: began before its wait");
        }
        fake.clock.advance_to(until);
        // Critical still: the timer, doubling, and nothing begins.
        fake.probe = FakeProbe::new(vec![critical]);
        for wait in [5_000, 10_000, 20_000] {
            index.retry(&mut fake).expect("a wake");
            assert!(index.job().is_none());
            assert_eq!(fake.clock.timer, Some(fake.clock.millis + wait));
        }
        fake.probe = FakeProbe::new(vec![windows_reading(50, 50); 3]);
        while index.job().is_none() {
            index.retry(&mut fake).expect("a wake");
        }
    }
    step_to(&mut index, &mut fake, 1);
    assert_eq!((index.run_bytes(), fake.clock.timer), (Some(1 << 20), None));
    settle_all(&mut index, &mut fake);
    assert_eq!(index.pair(0).expect("a pair").0, 1);
    assert_eq!(index.retry_state(0), RetryState::default());
    assert_eq!(paths(&index, &fake), shown);
    // Calm at every step's start and Critical at its next reading: only one inside a step ends it.
    let mut other = Fake::new(1);
    let bounds = Bounds {
        growth: 4096,
        run_bytes: 4096,
        mem_check_bytes: 64,
        ..Bounds::FULL
    };
    let meta = UnitMeta {
        id: 0,
        mount: "C:".into(),
        root: 1,
        present: true,
        time_bias: 0,
    };
    let mut small = Index::open(&mut other, 1, scope(), bounds, vec![meta]).expect("open");
    let names: Vec<String> = (0..400)
        .map(|at| format!("a name long enough {at:03}.txt"))
        .collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    assert!(batch(&mut small, &mut other, vec![root(), d(&names)]));
    for _ in 0..64 {
        if !small.wants_a_step() {
            break;
        }
        other.probe = FakeProbe::new(vec![calm, critical]);
        small.step(&mut other).expect("a step");
    }
    assert_eq!(
        (
            small.retry_state(0).abandons,
            small.pair(0).expect("a pair").0
        ),
        (1, 0)
    );
}

/// A panic while a build reads: the build ends as a failure with nothing of it left, and the unit
/// whose bytes caused it is withdrawn at the next publish.
#[test]
fn a_panic_in_a_build_ends_it() {
    // In the replay of the list up to `L`, and in the build past it.
    for replayed in [false, true] {
        let mut fake = Fake::new(1);
        let mut index = two_units(&mut fake);
        let mut extra = changed_batch(0);
        extra[0].listings = vec![Listed {
            entries: vec![folder("D", 2), file("top.txt", 1), file("top2.txt", 1)],
            ..root()
        }];
        index.batch(&mut fake, extra).expect("a batch");
        let held = (fake.store.maps_held(), table_files(&fake));
        index.start(true);
        assert_eq!(index.job_unit(), Some(0));
        step_to(&mut index, &mut fake, 1);
        if replayed {
            index.step(&mut fake).expect("the replay");
        }
        let n = index.pair(0).expect("a pair").0;
        let file = base::file_name(0, n, "kidx.bin");
        let len = fake.store.bytes(&file).expect("a file").len();
        fake.store
            .write(&file, 0, &vec![0xEE; len])
            .expect("the damage");
        for _ in 0..8 {
            if index.job().is_some() {
                index.step(&mut fake).expect("a step");
            }
        }
        assert!(
            index.job().is_none() && index.run_bytes().is_none(),
            "{:?}",
            index.job()
        );
        let state = index.retry_state(0);
        assert_eq!(
            (state.failures, state.abandons, state.ended),
            (1, 0, 1),
            "{replayed}"
        );
        let left = fake.store.files();
        let next = format!("base-{}\\", n + 1);
        let of_it = |file: &&String| file.contains(&next) || file.contains("\\build-");
        assert_eq!(left.iter().filter(of_it).count(), 0, "{replayed}: {left:?}");
        assert_eq!(
            (fake.store.maps_held(), table_files(&fake)),
            held,
            "{replayed}"
        );
        assert_eq!(fake.clock.timer, None, "a failure set a timer");
        let answer = index.batch(&mut fake, changed_batch(0));
        assert_eq!(answer, Err(StoreError::Missing), "{replayed}");
        assert_eq!(index.take_withdrawn(), [0], "{replayed}");
        assert_eq!(paths_of(&index, &fake, "D:\\").len(), 4, "{replayed}");
    }
}

/// Asked at every step of a rebuild, its switch among them, and at every step of a rewrite, a
/// query answers the same.
#[test]
fn a_query_at_every_step_answers_the_same() {
    let mut fake = Fake::new(1);
    let mut index = slow(&mut fake, 64 << 20);
    assert!(batch(
        &mut index,
        &mut fake,
        vec![root(), d(&["a.txt", "b.txt"])]
    ));
    let search = index.search();
    let ask = |fake: &Fake| search.query(&fake.store, "txt", &[], 50, 0, 0, false).len();
    let (mut asked, mut installed) = (0, 0);
    for rebuild in [true, true, false] {
        index.start(rebuild);
        while index.wants_a_step() {
            let n = index.pair(0).expect("a pair");
            index.step(&mut fake).expect("a step");
            // Not from the answers it kept.
            index.hide();
            assert_eq!(ask(&fake), 3, "{:?}", index.job());
            asked += 1;
            installed += usize::from(index.pair(0).expect("a pair") != n);
        }
        assert!(index.settled());
    }
    assert_eq!(installed, 3);
    assert!(asked >= 20, "asked at {asked} steps");
}

/// A job a refused write blocked runs again after a batch that succeeds, and not before (m5).
#[test]
fn a_blocked_job_runs_after_a_later_batch() {
    let mut fake = Fake::new(1);
    let mut index = first(&mut fake, scope());
    settle(&mut index, &mut fake);
    assert!(batch(&mut index, &mut fake, vec![d(&["b.txt"])]));
    index.start(false);
    fake.store.fail_write = Some(0);
    assert_eq!(index.step(&mut fake), Err(StoreError::Full));
    assert!(!index.wants_a_step() && !index.settled());
    assert_eq!(index.blocked(), Some(StoreError::Full));
    assert!(batch(&mut index, &mut fake, vec![d(&["c.txt"])]));
    assert!(index.wants_a_step(), "{:?}", index.blocked());
    settle(&mut index, &mut fake);
    assert_eq!(paths(&index, &fake), ["C:\\D\\c.txt", "C:\\top.txt"]);
    assert_eq!(index.counts.rewrites, 1);
}

/// A due rebuild waits for its unit to be here, for battery saver to end below the priority point,
/// and for free space, with a notice at the third refusal; none of it sets a timer or is a failure.
#[test]
fn a_due_rebuild_waits_for_power_space_and_its_unit() {
    let mut fake = Fake::new(1);
    fake.power.set(true);
    let mut index = first(&mut fake, scope());
    assert!(index.job().is_none(), "begun on battery saver");
    fake.power.set(false);
    let away = UnitMeta {
        id: 0,
        mount: "C:".into(),
        root: 1,
        present: false,
        time_bias: 0,
    };
    let here = UnitMeta {
        present: true,
        ..away.clone()
    };
    index.set_units(&mut fake, vec![away]).expect("gone");
    index.retry(&mut fake).expect("a wake");
    assert!(index.job().is_none(), "begun with its unit away");
    index.set_units(&mut fake, vec![here]).expect("back");
    fake.store.free_bytes = Some(PRECHECK_HEADROOM);
    for refusal in 1..=3u32 {
        fake.clock.advance(2 * REBUILD_BACKOFF_MS[2]);
        index.retry(&mut fake).expect("a wake");
        index.step(&mut fake).expect("a step");
        assert!(index.job().is_none());
        let state = index.retry_state(0);
        assert_eq!((state.consecutive_refusals, state.ended), (refusal, 0));
        assert_eq!(state.notice, (refusal == 3).then_some(Notice::DiskLow));
    }
    assert_eq!((fake.clock.timer, index.counts.rebuilds), (None, 0));
    fake.store.free_bytes = None;
    fake.clock.advance(2 * REBUILD_BACKOFF_MS[2]);
    index.retry(&mut fake).expect("a wake");
    settle(&mut index, &mut fake);
    assert_eq!(index.pair(0).expect("a pair").0, 1);
    assert_eq!(index.retry_state(0), RetryState::default());
}

// ------------------------------------------------------------------ the pending set, retries

/// A pending folder is due 1, 4 and 16 s after its failures, then at a summon; a record on it
/// starts again; its subtree's debt stays until it resolves; a `COMMIT` keeps both.
#[test]
fn a_pending_folder_waits_longer_and_keeps_its_debt() {
    let mut set = PendingSet::new(8);
    let mut now = 10_000;
    for delay in BACKOFF_MS {
        set.mark_busy(5, false, now);
        assert_eq!(set.next_ms(), Some(now + delay));
        assert!(set.due(now + delay - 1).is_empty());
        now += delay;
        assert_eq!(set.due(now), [(5, false)]);
    }
    set.mark_busy(5, true, now);
    assert_eq!(set.next_ms(), None, "a fourth try on its own");
    assert!(set.has_deep());
    set.summoned(now);
    assert_eq!(set.due(now), [(5, true)]);
    set.mark_busy(5, false, now);
    assert_eq!(set.next_ms(), None, "a summon is one try");
    assert_eq!(
        set.get(5).expect("pending").deep,
        true,
        "the debt was dropped"
    );
    set.changed(5, false, now);
    assert_eq!(set.due(now), [(5, true)]);
    set.mark_busy(5, false, now);
    assert_eq!(
        set.next_ms(),
        Some(now + BACKOFF_MS[0]),
        "a record starts again"
    );

    set.mark_busy(u64::MAX, false, now);
    assert_eq!(set.encode_keys(), [(5, true), (u64::MAX, false)]);
    let mut again = PendingSet::new(8);
    again.restore_keys(&set.encode_keys(), now);
    assert_eq!(again.due(now), [(5, true), (u64::MAX, false)]);
    assert!(!again.dirty(), "what a COMMIT holds is no change");

    set.committed();
    set.mark_busy(5, false, now);
    assert!(
        !set.dirty(),
        "a later try is no change of what a COMMIT keeps"
    );
    set.mark_refused(5);
    assert!(set.dirty() && set.get(5).is_none());
    assert_eq!(set.refused(), [5]);
    set.resolve(5);
    assert!(set.refused().is_empty());
    set.prune(|key| key != u64::MAX);
    assert!(set.is_empty());
}

/// More than its limit overflows, told once until the set is empty again.
#[test]
fn a_pending_set_overflows_once() {
    let mut set = PendingSet::new(8);
    for key in 0..8 {
        assert!(!set.mark_busy(key, false, 0), "{key}: at its limit");
    }
    assert!(set.mark_busy(8, false, 0), "past its limit");
    assert!(!set.mark_busy(9, false, 0), "told twice");
    assert_eq!(set.len(), 10);
    set.resolve(9);
    set.resolve(8);
    assert!(!set.mark_busy(8, false, 0), "told again before it emptied");
    set.prune(|_| false);
    for key in 0..8 {
        assert!(!set.mark_busy(key, false, 0));
    }
    assert!(set.mark_busy(8, false, 0), "never told again");
}

/// A rebuild needs its entries' bytes and the headroom; refusals and failures wait 15, 30 and 60
/// minutes, the third refusal is worth a notice, and an install forgets it all.
#[test]
fn a_rebuild_waits_longer_after_each_failure() {
    assert_eq!(PRECHECK_HEADROOM, 256 * 1_048_576, "R7 6.1's headroom");
    let need = 1_000 * REBUILD_BYTES_PER_ENTRY + PRECHECK_HEADROOM;
    let mut retry = RetryState::default();
    assert!(retry.may_rebuild(0));
    assert!(retry.precheck(1_000, need, 0));
    for (at, delay) in [0, 1, 2, 2].into_iter().enumerate() {
        assert!(!retry.precheck(1_000, need - 1, 50));
        let until = 50 + REBUILD_BACKOFF_MS[delay];
        assert_eq!(retry.next_rebuild_ms, Some(until));
        assert!(!retry.may_rebuild(until - 1) && retry.may_rebuild(until));
        assert_eq!(
            retry.notice,
            (at >= 2).then_some(Notice::DiskLow),
            "refusal {at}"
        );
    }
    assert!(retry.precheck(1_000, need, 0));
    assert_eq!((retry.notice, retry.consecutive_refusals), (None, 0));
    for delay in [0, 1, 2, 2] {
        retry.ended(End::Store, 70);
        assert_eq!(retry.next_rebuild_ms, Some(70 + REBUILD_BACKOFF_MS[delay]));
    }
    // What ended them: a store error alone counts for nothing more, an abandon makes the next one
    // small, and two failures, whatever came between, make it a crawl.
    assert_eq!(
        (retry.run_bytes(8 << 20), retry.wants_crawl()),
        (8 << 20, false)
    );
    retry.ended(End::Memory, 70);
    assert_eq!(
        (retry.run_bytes(8 << 20), retry.wants_crawl()),
        (1 << 20, false)
    );
    for (why, crawl) in [
        (End::Failed, false),
        (End::Memory, false),
        (End::Failed, true),
    ] {
        retry.ended(why, 70);
        assert_eq!(retry.wants_crawl(), crawl, "{why:?}");
    }
    assert_eq!((retry.ended, retry.failures, retry.abandons), (8, 2, 2));
    retry.installed();
    assert_eq!(retry, RetryState::default());
    assert!(
        !RetryState::default().precheck(u64::MAX, u64::MAX - 1, 0),
        "an overflow"
    );
}

// ------------------------------------------------------------------ the one rule

/// A path's names, `\` between them, none for the empty path.
fn parts(path: &str) -> Vec<&str> {
    path.split('\\').filter(|part| !part.is_empty()).collect()
}

fn upper(path: &str) -> Vec<String> {
    parts(path)
        .into_iter()
        .map(|part| part.to_uppercase())
        .collect()
}

/// A unit's scope: its typed roots, its implicit ones, its exclusions, all from its root.
fn unit_scope(
    typed: &[&str],
    implicit: &[&str],
    excluded: &[&str],
    drop_system: bool,
) -> UnitScope {
    let root = |path: &&str, clears: bool| RootPath {
        names: parts(path)
            .into_iter()
            .map(|part| part.as_bytes().to_vec())
            .collect(),
        clears,
        written: 0,
    };
    UnitScope {
        roots: typed
            .iter()
            .map(|path| root(path, true))
            .chain(implicit.iter().map(|path| root(path, false)))
            .collect(),
        excluded: Trie::of(excluded.iter().map(|path| upper(path)).collect()),
        drop_system,
    }
}

/// The context of `path`, every step of it a plain folder.
fn at(scope: &UnitScope, dates: &Dates, path: &str) -> Context {
    let mut context = start(scope, dates);
    for part in parts(path) {
        context = step(scope, dates, &context, false, part.as_bytes(), Kind::Folder).context;
    }
    context
}

/// A seeded xorshift.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }

    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }
}

/// Names that fold alike, a noise name, a dot name, system names in two cases, and an unpaired
/// surrogate.
fn pool() -> Vec<Name> {
    let mut out: Vec<Name> = [
        "a", "A", "b", "Foo", "foo", "Windows", "windows", "x.txt", ".hid", "target", "Users", "k",
        "\u{212A}",
    ]
    .into_iter()
    .map(Name::new)
    .collect();
    out.push(Name::from_units(vec![0xD800]));
    out
}

fn a_tree(rng: &mut Rng, pool: &[Name], depth: u32, name: Name, next: &mut u64) -> Node {
    *next += 1;
    let mut node = Node::folder(name, *next, 1);
    if depth > 0 {
        node.hidden = rng.one_in(6);
        node.reparse = rng.one_in(8);
        node.recall = rng.one_in(10);
        node.refused = rng.one_in(12);
    }
    node.case_sensitive = rng.one_in(4);
    for _ in 0..rng.below(5) {
        let name = pool[rng.below(pool.len())].clone();
        if node.child(&name).is_some() {
            continue;
        }
        let child = if depth < 4 && rng.below(3) > 0 {
            a_tree(rng, pool, depth + 1, name, next)
        } else {
            let mut file = Node::file(name, 1, 1);
            file.hidden = rng.one_in(6);
            file
        };
        node.push_child(child);
    }
    node
}

/// Every folder a path can name, as its names.
fn folders_of(node: &Node, rel: &mut Rel, out: &mut Vec<Rel>) {
    for child in &node.children {
        if child.kind == ModelKind::Folder && child.name.to_str().is_some() {
            rel.push(child.name.clone());
            out.push(rel.clone());
            folders_of(child, rel, out);
            rel.pop();
        }
    }
}

/// A random folder's path as somebody might type it.
fn a_path(rng: &mut Rng, folders: &[Rel]) -> String {
    let names: Vec<String> = folders[rng.below(folders.len())]
        .iter()
        .map(|name| name.lossy())
        .collect();
    let path = format!("C:\\{}", names.join("\\"));
    match rng.below(4) {
        0 => path.to_uppercase(),
        1 => path.to_lowercase(),
        _ => path,
    }
}

/// The rows of a walk by [`step`] over what a store would hold of the tree: the children the
/// filters keep, the dropped ones a named root is at or below as `Chain`, and below a folder that
/// lists nothing the next names alone.
struct Walked<'a> {
    scope: &'a UnitScope,
    dates: Dates,
    /// Every folder on a named root's path, and whether a root lies below it.
    ways: std::collections::BTreeMap<Rel, bool>,
    rows: std::collections::BTreeSet<Ident>,
    entered: u32,
}

impl Walked<'_> {
    fn kind_of(&self, parent: &Node, child: &Node, rel: &Rel) -> Option<Kind> {
        let lists = !(parent.reparse || parent.recall || parent.refused);
        let folder = child.kind == ModelKind::Folder;
        let way = if folder { self.ways.get(rel) } else { None };
        if !lists {
            return way.map(|_| Kind::Chain);
        }
        let name = child.name.lossy();
        let filtered = child.hidden || name.starts_with('.') || NOISE.contains(&name.as_str());
        match (filtered, folder) {
            (false, false) => Some(Kind::File),
            (false, true) if child.reparse => Some(Kind::Link),
            (false, true) if child.recall => Some(Kind::Partial),
            (false, true) => Some(Kind::Folder),
            (true, _) => way
                .filter(|leads| **leads || !(child.reparse || child.recall))
                .map(|_| Kind::Chain),
        }
    }

    fn below(&mut self, folder: &Node, rel: &mut Rel, context: &Context) {
        let full = context.role == Role::Full;
        self.entered += u32::from(!full);
        for child in &folder.children {
            rel.push(child.name.clone());
            if let Some(kind) = self.kind_of(folder, child, rel) {
                let judged = step(
                    self.scope,
                    &self.dates,
                    context,
                    folder.case_sensitive,
                    &child.name.wtf8(),
                    kind,
                );
                let is_folder = child.kind == ModelKind::Folder;
                if full && judged.shows {
                    self.rows.insert(if is_folder {
                        (child.key, Vec::new())
                    } else {
                        (folder.key, child.name.units().to_vec())
                    });
                }
                let enters = if full {
                    judged.context.role != Role::Shut
                } else {
                    judged.passes
                };
                if enters && is_folder {
                    self.below(child, rel, &judged.context);
                }
            }
            rel.pop();
        }
    }
}

/// A walk by `step` from `start` shows exactly the entries the model's own walk admits, over
/// random trees (hidden, linked, placeholder, refused and case-sensitive folders, names that fold
/// alike, a name that is not Unicode), roots anywhere in them, exclusions above, at and below
/// roots, and system folders dropped or not.
#[test]
fn step_equals_the_model_s_walk() {
    let pool = pool();
    let (mut entered, mut rows, mut nested) = (0, 0, 0);
    for seed in 1..=2_000u64 {
        let mut rng = Rng::new(seed);
        let root = a_tree(&mut rng, &pool, 0, Name::new(""), &mut 0);
        let mut folders = Vec::new();
        folders_of(&root, &mut Vec::new(), &mut folders);
        let mut roots = Vec::new();
        if rng.below(4) > 0 {
            roots.push("C:\\".to_string());
        }
        let mut excluded = Vec::new();
        for _ in 0..rng.below(4) {
            if !folders.is_empty() {
                roots.push(a_path(&mut rng, &folders));
            }
        }
        for _ in 0..rng.below(4) {
            if !folders.is_empty() {
                excluded.push(a_path(&mut rng, &folders));
            }
        }
        if rng.one_in(10) {
            excluded.push("C:\\".to_string());
        }
        let drop_system = rng.one_in(2);
        let settings = Scope {
            roots: roots.clone(),
            excluded: excluded.clone(),
            drop_system,
            ..scope()
        };
        let mut model_scope = ModelScope::today(
            roots.clone(),
            excluded.clone(),
            Env::default(),
            std::path::PathBuf::from("C:\\"),
        );
        if !drop_system {
            model_scope.system = SystemRule::Demote;
        }
        let unit = Unit {
            id: 0,
            mount: "C:".into(),
            source: Source::Journal,
            present: true,
            time_bias: 0,
            root,
        };
        let model = Model::new(vec![unit], model_scope);
        let want: std::collections::BTreeSet<Ident> = model
            .entries_keyed()
            .into_iter()
            .map(|(_, ident)| ident)
            .collect();

        let mut ways = std::collections::BTreeMap::new();
        for path in &roots {
            let Some((_, rel)) = model.locate(std::path::Path::new(path)) else {
                continue;
            };
            nested += u32::from(!rel.is_empty());
            for len in 1..=rel.len() {
                *ways.entry(rel[..len].to_vec()).or_insert(false) |= len < rel.len();
            }
        }
        let resolved = resolve(&settings, &[(0, "C:")], 0).expect("C:");
        let mut walked = Walked {
            scope: &resolved,
            dates: Dates::default(),
            ways,
            rows: Default::default(),
            entered: 0,
        };
        let context = start(&resolved, &walked.dates);
        if context.role != Role::Shut {
            walked.below(&model.units[0].root, &mut Vec::new(), &context);
        }
        assert_eq!(
            walked.rows, want,
            "seed {seed}: roots {roots:?}, excluded {excluded:?}, system dropped {drop_system}"
        );
        entered += walked.entered;
        rows += want.len();
    }
    println!("STEP rows {rows}, ways entered {entered}, roots below the unit's {nested}");
    assert!(entered >= 300, "only {entered} ways were entered");
    assert!(rows >= 2_000, "only {rows} rows");
    assert!(nested >= 300, "only {nested} nested roots");

    // Named: a folder whose name is not Unicode shows nothing and leads nowhere, and `Foo` beside
    // `foo` is the one the root names.
    let dates = Dates::default();
    let plain = unit_scope(&[""], &[], &[], false);
    let top = start(&plain, &dates);
    let odd = step(
        &plain,
        &dates,
        &top,
        false,
        &[0xED, 0xA0, 0x80],
        Kind::Folder,
    );
    assert!(!odd.shows && odd.context.role == Role::Shut);
    let foo = unit_scope(&["Foo"], &[], &[], false);
    let top = start(&foo, &dates);
    let role = |case: bool, name: &str| {
        step(&foo, &dates, &top, case, name.as_bytes(), Kind::Folder)
            .context
            .role
    };
    assert_eq!(
        (role(true, "Foo"), role(true, "foo")),
        (Role::Full, Role::Shut)
    );
    assert_eq!(
        (role(false, "Foo"), role(false, "foo")),
        (Role::Full, Role::Full)
    );
    // The exclusion of `foo` is folded, and so is the root that clears it: both answer, and only
    // `Foo` is the root.
    let cleared = unit_scope(&["", "Foo"], &[], &["foo"], false);
    let top = start(&cleared, &dates);
    for (name, root) in [("Foo", true), ("foo", false)] {
        let judged = step(&cleared, &dates, &top, true, name.as_bytes(), Kind::Folder);
        assert_eq!(
            (judged.context.role, judged.shows),
            (Role::Full, true),
            "{name}"
        );
        assert_eq!(!judged.named.is_empty(), root, "{name}");
    }
}

/// A unit's root is Full by a typed root whatever excludes it, by an implicit one when nothing
/// does, a way when every root is below it, and Shut when there is none.
#[test]
fn a_unit_starts_by_its_roots() {
    let dates = Dates::default();
    let begins = |typed: &[&str], implicit: &[&str], excluded: &[&str]| {
        let scope = unit_scope(typed, implicit, excluded, false);
        let context = start(&scope, &dates);
        (context.role, context.top)
    };
    assert_eq!(begins(&[""], &[], &[]), (Role::Full, true));
    assert_eq!(begins(&[""], &[], &[""]), (Role::Full, true));
    assert_eq!(begins(&[], &[""], &[]), (Role::Full, true));
    assert_eq!(begins(&[], &[""], &[""]), (Role::Shut, false));
    assert_eq!(begins(&["A"], &[""], &[""]), (Role::Way, false));
    assert_eq!(begins(&["A\\B"], &[], &[]), (Role::Way, false));
    assert_eq!(begins(&[], &[], &["A"]), (Role::Shut, false));
    // An excluded unit's root that is a way enters its root and nothing beside it.
    let scope = unit_scope(&["A\\B"], &[], &[""], false);
    assert_eq!(at(&scope, &dates, "A").role, Role::Way);
    assert_eq!(at(&scope, &dates, "A\\B").role, Role::Full);
    assert!(at(&scope, &dates, "A\\B").top);
    assert_eq!(at(&scope, &dates, "A\\C").role, Role::Shut);
}

/// A system folder is dropped where a root's own walk begins and nowhere else: in the unit's root,
/// in a root nothing else's walk enters, and not in a root inside another's walk. By its exact
/// name, files too.
#[test]
fn a_system_folder_is_dropped_by_the_rule() {
    // The index (K17 whole): the unit root's system folder leaves while they are dropped and a
    // nested root's stays; turned on again after a change inside, nothing it held answers.
    let mut fake = Fake::new(1);
    let mut disk = Disk::new();
    disk.mkdir(1, "Windows", 2);
    disk.put(2, file("w.txt", 1));
    disk.mkdir(1, "D", 3);
    disk.mkdir(3, "Windows", 4);
    disk.put(4, file("x.txt", 1));
    let keeping = Scope {
        roots: vec!["C:\\".into(), "C:\\D".into()],
        ..scope()
    };
    let mut index = based_on(&mut fake, keeping.clone(), &disk);
    assert_eq!(
        paths(&index, &fake),
        ["C:\\D\\Windows\\x.txt", "C:\\Windows\\w.txt"]
    );
    let dropping = Scope {
        drop_system: true,
        ..keeping.clone()
    };
    index.set_scope(&mut fake, dropping).expect("dropped");
    assert_eq!(
        paths(&index, &fake),
        ["C:\\D\\Windows\\x.txt"],
        "the unit root's system folder answers, or a nested root's does not"
    );
    disk.remove(2, "w.txt");
    disk.put(2, file("w2.txt", 2));
    index.set_scope(&mut fake, keeping).expect("kept");
    assert_eq!(
        paths(&index, &fake),
        ["C:\\D\\Windows\\x.txt"],
        "a dropped folder answers what it held when dropped"
    );
    assert!(batch(&mut index, &mut fake, vec![disk.listing(2)]));
    assert_eq!(
        paths(&index, &fake),
        ["C:\\D\\Windows\\x.txt", "C:\\Windows\\w2.txt"]
    );

    // `step` alone.
    let dates = Dates::default();
    let judge = |scope: &UnitScope, above: &str, name: &str, kind: Kind| {
        let context = at(scope, &dates, above);
        let judged = step(scope, &dates, &context, false, name.as_bytes(), kind);
        (judged.shows, judged.context.role)
    };
    let on = unit_scope(&["", "D"], &[], &[], true);
    assert_eq!(judge(&on, "", "Windows", Kind::Folder), (false, Role::Shut));
    assert_eq!(judge(&on, "", "Recovery", Kind::File), (false, Role::Shut));
    assert_eq!(judge(&on, "", "windows", Kind::Folder), (true, Role::Full));
    assert_eq!(judge(&on, "D", "Windows", Kind::Folder), (true, Role::Full));
    let shut = unit_scope(&["", "D"], &[], &["D"], true);
    // A typed root at the exclusion clears it, so the outer walk enters D still.
    assert_eq!(
        judge(&shut, "D", "Windows", Kind::Folder),
        (true, Role::Full)
    );
    let shut = unit_scope(&["", "E\\D"], &[], &["E"], true);
    assert_eq!(
        judge(&shut, "E\\D", "Windows", Kind::Folder),
        (false, Role::Shut)
    );
    assert_eq!(
        judge(&shut, "E\\D", "Users", Kind::Folder),
        (true, Role::Full)
    );
    // A system folder that is a root itself answers inside, and its own row stays dropped.
    let named = unit_scope(&["", "Windows"], &[], &[], true);
    assert_eq!(
        judge(&named, "", "Windows", Kind::Folder),
        (false, Role::Full)
    );
    assert!(at(&named, &dates, "Windows").top);
    let off = unit_scope(&["", "D"], &[], &[], false);
    assert_eq!(judge(&off, "", "Windows", Kind::Folder), (true, Role::Full));
}

/// An implicit root opens its folder and clears no exclusion: not one above it at the unit's
/// root, and not one at its own path.
#[test]
fn an_implicit_root_clears_no_exclusion() {
    let dates = Dates::default();
    let role = |typed: &[&str], implicit: &[&str], excluded: &[&str], path: &str| {
        at(&unit_scope(typed, implicit, excluded, false), &dates, path).role
    };
    assert_eq!(role(&[], &[""], &["A"], "A"), Role::Shut);
    assert_eq!(role(&[""], &[], &["A"], "A"), Role::Shut);
    assert_eq!(role(&[], &["A"], &[], "A"), Role::Full);
    assert_eq!(role(&[], &["A"], &["A"], "A"), Role::Shut);
    assert_eq!(role(&["A"], &[], &["A"], "A"), Role::Full);
    assert_eq!(role(&["A"], &["A"], &["A"], "A"), Role::Full);
    assert_eq!(role(&[], &[""], &[""], "A"), Role::Shut);
}

/// An exclusion inside a folder mount holds for that mount's unit, from its root down.
#[test]
fn an_exclusion_inside_a_folder_mount_holds() {
    let dates = Dates::default();
    let mounts = [(0, "C:"), (1, "C:\\Mnt\\Data")];
    let settings = Scope {
        excluded: vec!["C:\\Mnt\\Data\\Deep\\In".into()],
        roots: vec!["C:\\".into(), "c:\\mnt\\data".into()],
        ..scope()
    };
    let mounted = resolve(&settings, &mounts, 1).expect("the folder mount");
    assert_eq!(start(&mounted, &dates).role, Role::Full);
    assert_eq!(at(&mounted, &dates, "Deep").role, Role::Full);
    assert_eq!(at(&mounted, &dates, "Deep\\In").role, Role::Shut);
    let c = resolve(&settings, &mounts, 0).expect("C:");
    assert_eq!(at(&c, &dates, "Deep\\In").role, Role::Full);
    let above = Scope {
        excluded: vec!["C:\\Mnt".into()],
        roots: vec!["C:\\".into()],
        implicit: vec!["C:\\Mnt\\Data".into()],
        ..scope()
    };
    let mounted = resolve(&above, &mounts, 1).expect("the folder mount");
    assert_eq!(start(&mounted, &dates).role, Role::Shut);
}

/// A path that was a root until a scope change is entered from any placed folder above it, until
/// a change it was not followed through; a root now is not carried.
#[test]
fn a_carried_path_is_entered_from_any_placed_parent() {
    let dated = |path: &str, since: u64, marked: u64| Dates {
        entries: vec![Dated {
            path: upper(path),
            written: None,
            since,
            marked,
        }],
    };
    let scope = unit_scope(&[""], &[], &[], false);
    let passes = |dates: &Dates, above: &str, name: &str| {
        let context = at(&scope, dates, above);
        step(
            &scope,
            dates,
            &context,
            false,
            name.as_bytes(),
            Kind::Folder,
        )
        .passes
    };
    let carried = dated("E\\D\\R", 5, 9);
    assert!(passes(&carried, "", "E"));
    assert!(passes(&carried, "E", "d"));
    assert!(passes(&carried, "E\\D", "R"));
    assert!(!passes(&carried, "E\\D\\R", "S"), "below the carried path");
    assert!(!passes(&carried, "E", "K"), "beside its way");
    assert!(
        !passes(&dated("E\\D\\R", 9, 9), "", "E"),
        "not followed until the change"
    );
    assert!(!passes(&dated("", 5, 9), "", "E"), "the unit's root");
    let root = unit_scope(&["E\\D\\R"], &[], &[], false);
    assert!(
        start(&root, &carried) == start(&root, &Dates::default()),
        "a root now"
    );
}

/// What each kind of scope change dates, over `C:\E\D\R`: the paths it touches, each with its own
/// date where its folder was followed as what it is now, and the change's stamp where not.
#[test]
fn a_scope_change_dates_what_it_touches() {
    type Placed<'a> = &'a [(&'a str, Role, u64)];
    let change = |old: &UnitScope, new: &UnitScope, dates: &Dates, tree: Placed, stamp: u64| {
        let placed = |path: &[String]| {
            tree.iter()
                .find(|(at, _, _)| upper(at) == path)
                .map(|(_, role, since)| (*role, *since))
        };
        dates_after(old, new, dates, &placed, stamp)
    };
    let table = |entries: &[(&str, u64, u64)]| Dates {
        entries: entries
            .iter()
            .map(|(path, since, marked)| Dated {
                path: upper(path),
                written: None,
                since: *since,
                marked: *marked,
            })
            .collect(),
    };
    let none = Dates::default();
    let plain = unit_scope(&[""], &[], &[], false);
    let x1 = unit_scope(&[""], &[], &["E"], false);
    let x1r1 = unit_scope(&["", "E\\D\\R"], &[], &["E"], false);
    let r1 = unit_scope(&["", "E\\D\\R"], &[], &[], false);
    let all_full = [
        ("", Role::Full, 0),
        ("E", Role::Full, 0),
        ("E\\D", Role::Full, 0),
        ("E\\D\\R", Role::Full, 0),
    ];

    // Nothing changed: nothing is dated, and what was stays.
    let held = table(&[("E", 3, 4)]);
    assert_eq!(change(&plain, &plain, &held, &all_full, 10), held);
    // x1 on: E has no use, so no date.
    assert_eq!(change(&plain, &x1, &held, &all_full, 10), none);
    // x1 off: E was not followed. The tree places it Shut, which is not placed.
    let shut = [("", Role::Full, 0)];
    let opened = change(&x1, &plain, &none, &shut, 10);
    assert_eq!(opened, table(&[("E", 10, 10)]));
    // r1 on below x1: the way was shut until now, filtered or not; the unit's root keeps its date.
    let nested = change(&x1, &x1r1, &none, &shut, 10);
    assert_eq!(
        nested,
        table(&[
            ("", 0, 10),
            ("E", 10, 10),
            ("E\\D", 10, 10),
            ("E\\D\\R", 10, 10),
        ])
    );
    // x1 off with r1 on: E and D were a way and are Full now, R was followed, the root untouched.
    let way = [
        ("", Role::Full, 0),
        ("E", Role::Way, 10),
        ("E\\D", Role::Way, 10),
        ("E\\D\\R", Role::Full, 10),
    ];
    let wide = change(&x1r1, &r1, &nested, &way, 20);
    assert_eq!(
        wide,
        table(&[
            ("", 0, 10),
            ("E", 20, 20),
            ("E\\D", 20, 20),
            ("E\\D\\R", 10, 20),
        ])
    );
    // r1 off: the un-named root is carried (its date older than its mark), and so is its way.
    let full = [
        ("", Role::Full, 0),
        ("E", Role::Full, 20),
        ("E\\D", Role::Full, 20),
        ("E\\D\\R", Role::Full, 20),
    ];
    let carried = change(&r1, &plain, &wide, &full, 30);
    assert_eq!(
        carried,
        table(&[
            ("", 0, 30),
            ("E", 20, 30),
            ("E\\D", 20, 30),
            ("E\\D\\R", 20, 30),
        ])
    );
    // The same from a scope that has no table yet: the root it had is dated, and its way.
    assert_eq!(
        change(&r1, &plain, &none, &all_full, 30),
        table(&[
            ("", 0, 30),
            ("E", 0, 30),
            ("E\\D", 0, 30),
            ("E\\D\\R", 0, 30),
        ])
    );
    // r1 and x1 together: R is shut, and every date below the exclusion goes.
    assert_eq!(change(&r1, &x1, &wide, &full, 30), table(&[("", 0, 30)]));
    // A way that stays a way keeps its date when another root is named below it.
    let r2 = unit_scope(&["", "E\\D\\R", "E\\D\\S"], &[], &["E"], false);
    let more = change(&x1r1, &r2, &nested, &way, 40);
    assert_eq!(
        more,
        table(&[
            ("", 0, 40),
            ("E", 10, 40),
            ("E\\D", 10, 40),
            ("E\\D\\R", 10, 10),
            ("E\\D\\S", 40, 40),
        ])
    );
    // A path the tree does not place keeps the date it has while nothing touches it.
    let other = unit_scope(&[""], &[], &["F"], false);
    assert_eq!(change(&plain, &other, &opened, &shut, 50), opened);
    // A root that begins to clear opens what an exclusion at its path shut.
    let soft = unit_scope(&[], &["", "E"], &["E"], false);
    let hard = unit_scope(&["E"], &[""], &["E"], false);
    assert_eq!(
        change(&soft, &hard, &none, &shut, 60),
        table(&[("E", 60, 60)])
    );
    // System folders no longer dropped: each system child of the root is dated, whatever the tree
    // says of it, and nothing else is.
    let dropping = unit_scope(&[""], &[], &[], true);
    let undropped = change(&dropping, &plain, &none, &shut, 70);
    assert_eq!(undropped.entries.len(), SYSTEM.len());
    assert!(undropped.entries.contains(&Dated {
        path: vec!["WINDOWS".into()],
        written: None,
        since: 70,
        marked: 70,
    }));
    // Nor is one that answered before: it was followed, and is dropped now.
    let dropped = change(&plain, &dropping, &none, &[("WINDOWS", Role::Full, 5)], 80);
    assert_eq!(dropped.entries.len(), SYSTEM.len());
    assert!(dropped.entries.iter().all(|dated| dated.marked == 80));
    // A root whose outer root goes begins a walk of its own: its system children are touched.
    let outer = unit_scope(&["", "D"], &[], &[], true);
    let inner = unit_scope(&["D"], &[], &[], true);
    let alone = change(&outer, &inner, &none, &[("D\\Windows", Role::Full, 5)], 90);
    assert!(alone.entries.contains(&Dated {
        path: upper("D\\Windows"),
        written: None,
        since: 5,
        marked: 90,
    }));
}

// ------------------------------------------------------------------ C5a: the crawl

/// A path's names below a unit's root.
fn names_of(path: &str) -> Vec<Vec<u16>> {
    path.split('\\')
        .filter(|name| !name.is_empty())
        .map(|name| name.encode_utf16().collect())
        .collect()
}

/// Unit 0 at `C:`, its root key 1, under `bounds`.
fn c_site(mounts: &[(u32, String)], bounds: Bounds) -> Site<'_> {
    Site {
        unit: 0,
        root: 1,
        mount: "C:",
        mounts,
        bounds,
    }
}

/// A row as the crawl's cases compare it: unit, path, folder or not, size and time.
type Answer = (u32, String, bool, u32, u32);

/// What answers. The demotion of the system folders is the scope's, not the crawl's, and is left
/// out.
fn answered(index: &Index, fake: &Fake) -> BTreeSet<Answer> {
    index
        .search()
        .rows(&fake.store)
        .iter()
        .flat_map(|rows| rows.iter())
        .map(|row| (row.unit, row.path.clone(), row.is_dir, row.kib, row.time))
        .collect()
}

/// Crawls a unit whole: a compare crawl from its root, each chunk one batch, its jobs settled.
fn crawl_whole(
    fake: &mut Fake,
    index: &mut Index,
    site: &Site<'_>,
    cache: &mut RuleCache,
    filters: &Filters,
) {
    let mut crawl = CrawlState::default();
    crawl.start_compare(site.root);
    for _ in 0..1_000 {
        if crawl.is_idle() {
            break;
        }
        let mut out =
            step_chunk(fake, index, site, &mut crawl, cache, filters, Vec::new()).expect("a chunk");
        assert!(
            out.busy.is_empty() && out.gone.is_empty(),
            "a quiet disk answered busy or gone"
        );
        let batch = UnitBatch {
            unit: site.unit,
            listings: std::mem::take(&mut out.listings),
            cursor: None,
        };
        index.batch(fake, vec![batch]).expect("a batch");
        crawl.apply(&out);
        settle(index, fake);
    }
    assert!(crawl.is_idle(), "a crawl did not end");
}

/// A model's world on the fake, and an index of it opened under the model's scope, chunks of 16
/// folders, the model's noise as the crawl's.
struct Crawled {
    model: Model,
    fake: Fake,
    index: Index,
    global: Gitignore,
    mounts: Vec<(u32, String)>,
    bounds: Bounds,
    filters: Filters,
}

impl Crawled {
    /// The seeds' world as every seed starts it (`generator::world`).
    fn open() -> Self {
        Crawled::of(seeds_world(None))
    }

    /// `model`'s world, each unit present or away as the model holds it.
    fn of(model: Model) -> Self {
        let mut fake = Fake::new(1);
        common::world::fake_of(&model, &mut fake.disk);
        for unit in &model.units {
            fake.disk.unit_mut(unit.id).expect("a unit").present = unit.present;
        }
        let infos = fake.derive();
        let mounts: Vec<(u32, String)> = infos
            .iter()
            .map(|info| (info.id, info.display.clone()))
            .collect();
        let metas = infos
            .iter()
            .map(|info| UnitMeta {
                id: info.id,
                mount: info.display.clone(),
                root: info.root as u64,
                present: info.present,
                time_bias: info.time_bias,
            })
            .collect();
        let scope = Scope {
            roots: model.scope.roots.clone(),
            implicit: Vec::new(),
            excluded: model.scope.excluded.clone(),
            drop_system: model.scope.system == SystemRule::Drop,
            noise_version: model.scope.noise_version,
            defaults_version: model.scope.defaults_version,
        };
        let bounds = Bounds {
            growth: 4096,
            chunk_folders: 16,
            ..Bounds::FULL
        };
        let index = Index::open(&mut fake, 1, scope, bounds, metas).expect("open");
        let global = {
            let reader = OnDisk::new(&mut fake, &mounts);
            global_rules(&model.scope.env, &model.scope.cwd, &reader)
        };
        let filters = Filters {
            noise: model.scope.noise.clone(),
            skips: model.scope.skips,
        };
        Crawled {
            model,
            fake,
            index,
            global,
            mounts,
            bounds,
            filters,
        }
    }

    /// Crawls every present unit whole, each with a rule cache of its own.
    fn crawl_all(&mut self) {
        for (unit, mount) in self.mounts.clone() {
            let root = match self.fake.disk.unit(unit) {
                Some(found) if found.present => found.root.key as u64,
                _ => continue,
            };
            let site = Site {
                unit,
                root,
                mount: mount.as_str(),
                mounts: &self.mounts,
                bounds: self.bounds,
            };
            let mut cache = RuleCache::new(self.global.clone());
            crawl_whole(
                &mut self.fake,
                &mut self.index,
                &site,
                &mut cache,
                &self.filters,
            );
        }
    }

    /// A rule cache that knows nothing yet.
    fn cache(&self) -> RuleCache {
        RuleCache::new(self.global.clone())
    }

    /// One chunk of unit 0: `wake`, then `crawl`'s queues.
    fn try_chunk(
        &mut self,
        crawl: &mut CrawlState,
        cache: &mut RuleCache,
        wake: Vec<(Target, bool)>,
    ) -> Result<ChunkOutcome, StoreError> {
        let site = Site {
            unit: 0,
            root: self.fake.disk.unit(0).expect("a unit").root.key as u64,
            mount: "C:",
            mounts: &self.mounts,
            bounds: self.bounds,
        };
        step_chunk(
            &mut self.fake,
            &mut self.index,
            &site,
            crawl,
            cache,
            &self.filters,
            wake,
        )
    }

    fn chunk(
        &mut self,
        crawl: &mut CrawlState,
        cache: &mut RuleCache,
        wake: Vec<(Target, bool)>,
    ) -> ChunkOutcome {
        self.try_chunk(crawl, cache, wake).expect("a chunk")
    }

    /// The key of the folder at `path` in unit 0.
    fn key(&self, path: &str) -> u64 {
        self.fake
            .disk
            .node(0, &names_of(path))
            .expect("a folder")
            .key as u64
    }

    /// The rows the model admits that do not answer, and those that answer that it does not.
    fn differences(&self) -> (Vec<Answer>, Vec<Answer>) {
        let ours = answered(&self.index, &self.fake);
        let theirs: BTreeSet<Answer> = self
            .model
            .entries()
            .into_iter()
            .map(|row| (row.unit, row.path, row.is_dir, row.kib, row.time))
            .collect();
        let missing = theirs.difference(&ours).cloned().collect();
        let extra = ours.difference(&theirs).cloned().collect();
        (missing, extra)
    }
}

/// A crawl of every unit of the seeds' world, in chunks of 16 folders, answers what the model
/// admits: the rule files of the folders above each entry (`.gitignore`, `.ignore`, a repository's
/// and a worktree's exclude, the global excludes), the hidden and dot names, `NOISE`, and a named
/// root inside a noise folder, reached by a chain. It lists each folder once, never an excluded
/// one or one the filters drop (SECTION-SCOPE 3.2, 4.2).
#[test]
fn a_crawl_admits_what_the_model_admits() {
    let mut world = Crawled::open();
    world.fake.calls = Some(Vec::new());
    world.crawl_all();
    let (missing, extra) = world.differences();
    assert!(
        missing.is_empty() && extra.is_empty(),
        "the crawl admitted other rows than the model: missing {missing:?}, extra {extra:?}"
    );
    let mut lists: BTreeMap<u128, usize> = BTreeMap::new();
    for call in world.fake.calls.as_ref().expect("the calls") {
        if let Called::List { key: Some(key), .. } = call {
            *lists.entry(*key).or_default() += 1;
        }
    }
    assert!(
        lists.values().all(|count| *count == 1),
        "a folder was listed twice: {lists:?}"
    );
    let excluded = u128::from(world.key("Users\\me\\Apple\\MobileSync"));
    assert!(
        !lists.contains_key(&excluded),
        "an excluded folder was listed"
    );
    let noise = u128::from(world.key("Users\\me\\node_modules"));
    assert!(
        !lists.contains_key(&noise),
        "a folder the filters drop was listed"
    );
}

/// A crawl of the seeds' world after 30 steps of each of 60 seeds' changes answers what the model
/// admits: the rule shapes the start lacks, `.gitignore` only inside a repository, a repository's
/// bound at its nearest `.git` or `.jj`, the nearest rules first (C5a.8 P1).
#[test]
fn a_crawl_admits_what_the_model_admits_after_the_seeds_change_it() {
    for seed in 0..60 {
        let mut generator = Generator::new(seed);
        let mut model = world_for(&generator);
        for _ in 0..30 {
            let step = generator.step(&model, &Feedback::default());
            for op in &step.ops {
                for action in &op.actions {
                    let _ = model.apply(action, step.now);
                }
            }
        }
        let mut world = Crawled::of(model);
        world.crawl_all();
        let (missing, extra) = world.differences();
        assert!(
            missing.is_empty() && extra.is_empty(),
            "seed {seed}: the crawl admitted other rows than the model: missing {missing:?}, extra {extra:?}"
        );
    }
}

/// A folder listed deep by a rule cache that knows nothing reads the rule files of every folder
/// above it: the repository's exclude in the folder above keeps `secret.key` out (SECTION-SCOPE
/// 3.2). Settled, the cache keeps the one folder that holds rule files, and no matcher.
#[test]
fn a_crawl_reads_the_rules_above_a_folder_it_lists_cold() {
    let mut world = Crawled::open();
    world.crawl_all();
    let src = world.key("Users\\me\\Projects\\app\\src");
    let mut crawl = CrawlState::default();
    crawl.push_deep(src);
    let mut cache = world.cache();
    let out = world.chunk(&mut crawl, &mut cache, Vec::new());
    let names: Vec<String> = out
        .listings
        .iter()
        .filter(|listed| listed.header.key == src)
        .flat_map(|listed| listed.entries.iter())
        .map(|entry| String::from_utf8_lossy(&entry.name).into_owned())
        .collect();
    assert_eq!(
        names,
        ["lib.rs", "main.rs"],
        "a cold crawl lost the rules above it"
    );
    cache.settle();
    assert_eq!(
        (cache.held(), cache.built()),
        (1, 0),
        "a settled rule cache kept matchers, or folders that hold no rule file"
    );
}

/// A store that does not read inside a chunk: its error comes back, and what the chunk took goes
/// back first in its queue, in order (STORAGE-M3).
#[test]
fn an_error_inside_a_chunk_puts_back_what_it_took() {
    let mut world = Crawled::open();
    world.crawl_all();
    let keys = [
        world.key("Users\\me\\Projects\\app\\src"),
        world.key("Users\\me\\Projects\\app"),
        world.key("Users\\me\\Documents"),
    ];
    let mut crawl = CrawlState::default();
    for key in keys {
        crawl.push_deep(key);
    }
    let mut cache = world.cache();
    world.fake.store.stopped = true;
    let failed = world.try_chunk(&mut crawl, &mut cache, Vec::new());
    world.fake.store.stopped = false;
    assert!(
        failed.is_err(),
        "a chunk over a store that does not read answered"
    );
    let order: Vec<u64> = crawl.deep.keys().collect();
    assert_eq!(
        order, keys,
        "an error inside a chunk lost or reordered what it took"
    );
}

/// A record's listing of a folder whose `.gitignore` changed lists the folder deep: `out`, no
/// longer ignored, is listed in the same chunk. Unchanged, the folder is listed alone (R7 5.3).
#[test]
fn a_changed_rule_file_lists_its_folder_deep() {
    let mut world = Crawled::open();
    world.crawl_all();
    let app = world.key("Users\\me\\Projects\\app");
    let out_folder = world.key("Users\\me\\Projects\\app\\out");
    let wake = || vec![(Target::Key(u128::from(app)), false)];
    let mut crawl = CrawlState::default();
    let mut cache = world.cache();
    let same = world.chunk(&mut crawl, &mut cache, wake());
    assert_eq!(
        same.listings.len(),
        1,
        "an unchanged folder was listed deep"
    );
    let content = FsOp::Content {
        unit: 0,
        path: names_of("Users\\me\\Projects\\app\\.gitignore"),
        content: b"*.tmp\n".to_vec(),
    };
    assert!(world.fake.disk.apply(&content, 1_800_000_000));
    let mut cache = world.cache();
    let moved = world.chunk(&mut crawl, &mut cache, wake());
    assert!(
        moved
            .listings
            .iter()
            .any(|listed| listed.header.key == out_folder),
        "a changed rule file did not list its folder deep"
    );
}

/// `C:\.ignore` (`!.gitignore`), `C:\A\.gitignore` (`*.tmp`) and `C:\A\B\x.txt`: keys 1, 2 and 3.
fn admitted_rule_file() -> Fake {
    let file = |name: &str, content: &str| {
        let mut node = FakeNode::new(name.encode_utf16().collect(), false, 0);
        node.kib = 1;
        node.content = content.as_bytes().to_vec();
        node
    };
    let mut fake = Fake::new(1);
    let mut root = FakeNode::new(Vec::new(), true, 1);
    let mut a = FakeNode::new("A".encode_utf16().collect(), true, 2);
    let mut b = FakeNode::new("B".encode_utf16().collect(), true, 3);
    b.children.push(file("x.txt", ""));
    a.children.push(file(".gitignore", "*.tmp\n"));
    a.children.push(b);
    root.children.push(file(".ignore", "!.gitignore\n"));
    root.children.push(a);
    fake.disk.add_unit(0, "C:", SourceKind::Journal, root);
    fake
}

/// A rule file a rule admits, in a Way folder, is kept through the batch's cut and the rebuild, so
/// a record's listing of the folder finds its rule files as the index holds them and lists it
/// alone; the file does not answer (SECTION-SCOPE 4, C5a.9 finding 6).
#[test]
fn a_way_folder_keeps_a_rule_file_a_rule_admits() {
    let mut fake = admitted_rule_file();
    let below = Scope {
        roots: vec!["C:\\A\\B".into()],
        ..scope()
    };
    let mut index = open_under(&mut fake, below);
    let mounts = vec![(0, "C:".to_string())];
    let site = c_site(&mounts, Bounds::FULL);
    let filters = Filters::default();
    let mut cache = RuleCache::new(Gitignore::empty());
    crawl_whole(&mut fake, &mut index, &site, &mut cache, &filters);
    for round in 0..2 {
        let mut crawl = CrawlState::default();
        let wake = vec![(Target::Key(2), false)];
        let mut out = step_chunk(
            &mut fake, &mut index, &site, &mut crawl, &mut cache, &filters, wake,
        )
        .expect("a chunk");
        assert_eq!(
            out.listings.len(),
            1,
            "round {round}: a record's listing of a Way folder holding an admitted rule file was listed deep"
        );
        let batch = UnitBatch {
            unit: 0,
            listings: std::mem::take(&mut out.listings),
            cursor: None,
        };
        index.batch(&mut fake, vec![batch]).expect("a batch");
        crawl.apply(&out);
        settle(&mut index, &mut fake);
    }
    let shown = paths(&index, &fake);
    assert!(
        shown.contains(&"C:\\A\\B\\x.txt".to_string()),
        "the root's file did not answer"
    );
    assert!(
        !shown.iter().any(|path| path.ends_with(".gitignore")),
        "a Way folder's rule file answered"
    );
}

/// `C:\R\W\x.txt` and `C:\R\W\Y`, R refused: keys 1, 2, 3 and 4.
fn refused_way() -> Fake {
    let mut fake = Fake::new(1);
    let mut root = FakeNode::new(Vec::new(), true, 1);
    let mut r = FakeNode::new("R".encode_utf16().collect(), true, 2);
    r.refused = true;
    let mut w = FakeNode::new("W".encode_utf16().collect(), true, 3);
    let mut x = FakeNode::new("x.txt".encode_utf16().collect(), false, 0);
    x.kib = 1;
    w.children.push(x);
    w.children
        .push(FakeNode::new("Y".encode_utf16().collect(), true, 4));
    r.children.push(w);
    root.children.push(r);
    fake.disk.add_unit(0, "C:", SourceKind::Journal, root);
    fake
}

/// What one chunk that lists R (key 2) alone, shallow, with a rule cache that knows nothing, hands
/// of it.
fn entries_of_r(fake: &mut Fake, index: &mut Index) -> Vec<Entry> {
    let mounts = vec![(0, "C:".to_string())];
    let mut cache = RuleCache::new(Gitignore::empty());
    let mut crawl = CrawlState::default();
    let wake = vec![(Target::Key(2), false)];
    let site = c_site(&mounts, Bounds::FULL);
    let out = step_chunk(
        fake,
        index,
        &site,
        &mut crawl,
        &mut cache,
        &Filters::default(),
        wake,
    )
    .expect("a chunk");
    out.listings
        .into_iter()
        .find(|listed| listed.header.key == 2)
        .expect("R's listing")
        .entries
}

/// A named root below a refused folder is reached by a probe: opened, a chain, and the root
/// answers; two roots through one next name ask it once a listing. Busy, the entry it had, else a
/// `Probe`; opened at another place, nothing (SECTION-SCOPE 3.2).
#[test]
fn a_folder_on_a_way_that_lists_nothing_probes_its_next_name() {
    let way = Scope {
        roots: vec!["C:\\".into(), "C:\\R\\W".into(), "C:\\R\\W\\Y".into()],
        ..scope()
    };
    let w = names_of("R\\W");
    let chain = Entry {
        name: b"W".to_vec(),
        kind: Kind::Chain,
        hidden: false,
        kib: 0,
        time: 0,
        key: 3,
    };
    let probe = |kib: u32| Entry {
        kind: Kind::Probe,
        kib,
        key: 0,
        ..chain.clone()
    };
    let mut fake = refused_way();
    let mut index = open_under(&mut fake, way);
    fake.disk.hold_busy(0, &w, 1_000, false).expect("held");
    assert_eq!(
        entries_of_r(&mut fake, &mut index),
        [probe(0)],
        "a busy probe kept no Probe"
    );
    fake.disk.step = 1_000;
    fake.calls = Some(Vec::new());
    let mounts = vec![(0, "C:".to_string())];
    let mut cache = RuleCache::new(Gitignore::empty());
    let site = c_site(&mounts, Bounds::FULL);
    crawl_whole(
        &mut fake,
        &mut index,
        &site,
        &mut cache,
        &Filters::default(),
    );
    assert!(
        paths(&index, &fake).contains(&"C:\\R\\W\\x.txt".to_string()),
        "the root below a refused folder answered nothing"
    );
    let held = index
        .tables(0)
        .expect("tables")
        .read(&fake.store)
        .expect("a read")
        .content(2)
        .expect("R's content");
    assert_eq!(
        held,
        [chain.clone()],
        "a refused folder on a way did not keep its next name as a chain"
    );
    let opened = fake
        .calls
        .as_ref()
        .expect("the calls")
        .iter()
        .filter(|call| matches!(call, Called::Probe { name, .. } if *name == w[1]))
        .count();
    assert_eq!(opened, 1, "the next name was opened more than once");
    fake.disk.hold_busy(0, &w, 2_000, false).expect("held");
    assert_eq!(
        entries_of_r(&mut fake, &mut index),
        [chain.clone()],
        "a busy probe dropped the entry it had"
    );
    fake.disk.step = 2_000;
    fake.elsewhere.insert((0, 3), names_of("Q\\W"));
    assert!(
        entries_of_r(&mut fake, &mut index).is_empty(),
        "a probe that reported another place was kept"
    );
}

/// `C:\U\M\P\T\t.txt`, U a placeholder and M refused: keys 1 to 5.
fn behind_a_refusal() -> Fake {
    let units = |text: &str| -> Vec<u16> { text.encode_utf16().collect() };
    let mut fake = Fake::new(1);
    let mut root = FakeNode::new(Vec::new(), true, 1);
    let mut u = FakeNode::new(units("U"), true, 2);
    u.recall = true;
    let mut m = FakeNode::new(units("M"), true, 3);
    m.refused = true;
    let mut p = FakeNode::new(units("P"), true, 4);
    let mut t = FakeNode::new(units("T"), true, 5);
    let mut file = FakeNode::new(units("t.txt"), false, 0);
    file.kib = 1;
    t.children.push(file);
    p.children.push(t);
    m.children.push(p);
    u.children.push(m);
    root.children.push(u);
    fake.disk.add_unit(0, "C:", SourceKind::Journal, root);
    fake
}

/// A named root below a placeholder and then a folder whose listing is refused is reached probe by
/// probe: a refused listing does not refuse an open by path below it, as on Windows, where
/// traverse checking is bypassed for every user by default (seed 132's shape, CHECK-DELTA-C5A M2).
#[test]
fn a_root_below_a_placeholder_and_a_refused_folder_answers() {
    let below = Scope {
        roots: vec!["C:\\".into(), "C:\\U\\M\\P\\T".into()],
        ..scope()
    };
    let mut fake = behind_a_refusal();
    let mut index = open_under(&mut fake, below);
    let mounts = vec![(0, "C:".to_string())];
    let site = c_site(&mounts, Bounds::FULL);
    let mut cache = RuleCache::new(Gitignore::empty());
    crawl_whole(
        &mut fake,
        &mut index,
        &site,
        &mut cache,
        &Filters::default(),
    );
    assert_eq!(
        paths(&index, &fake),
        ["C:\\U\\M\\P\\T\\t.txt"],
        "the root below a placeholder and a refused folder answered nothing"
    );
}

/// `C:\F00` to `C:\F39`, empty: keys 10 to 49.
fn forty() -> Fake {
    let mut fake = Fake::new(1);
    let mut root = FakeNode::new(Vec::new(), true, 1);
    for at in 0..40u128 {
        let name = format!("F{at:02}").encode_utf16().collect();
        root.children.push(FakeNode::new(name, true, 10 + at));
    }
    fake.disk.add_unit(0, "C:", SourceKind::Journal, root);
    fake
}

/// The deep queue holds a folder once, in order. A chunk ends at its folders or its time, never
/// inside a wake's own listings; one rolled back puts back what it took in order; busy and gone
/// are told. A compare crawl replaces the deep queue, and its end is told (SECTION-SCOPE 3.2).
#[test]
fn a_chunk_ends_at_its_bounds_and_puts_back_what_it_took() {
    let mut fake = forty();
    let mut index = open(&mut fake);
    let mounts = vec![(0, "C:".to_string())];
    let mut cache = RuleCache::new(Gitignore::empty());
    let filters = Filters::default();
    let mut chunk = |fake: &mut Fake,
                     index: &mut Index,
                     crawl: &mut CrawlState,
                     bounds: Bounds,
                     wake: Vec<(Target, bool)>| {
        let site = c_site(&mounts, bounds);
        step_chunk(fake, index, &site, crawl, &mut cache, &filters, wake).expect("a chunk")
    };
    let keys: Vec<u64> = (10..50).collect();
    let mut crawl = CrawlState::default();
    for key in &keys {
        crawl.push_deep(*key);
    }
    crawl.push_deep(keys[0]);
    assert_eq!(crawl.deep.len(), 40, "a folder was queued twice");
    let sixteen = Bounds {
        chunk_folders: 16,
        ..Bounds::FULL
    };
    let out = chunk(&mut fake, &mut index, &mut crawl, sixteen, Vec::new());
    assert_eq!(out.listings.len(), 16, "a chunk listed past its folders");
    crawl.rollback(&out);
    let order: Vec<u64> = crawl.deep.keys().collect();
    assert_eq!(
        order, keys,
        "a rolled-back chunk lost or reordered what it took"
    );
    let at_once = Bounds {
        chunk_ms: 0,
        ..Bounds::FULL
    };
    let out = chunk(&mut fake, &mut index, &mut crawl, at_once, Vec::new());
    assert_eq!(out.listings.len(), 1, "a chunk ran past its time");
    crawl.apply(&out);
    assert_eq!(crawl.deep.len(), 39);
    let one = Bounds {
        chunk_folders: 1,
        chunk_ms: 0,
        ..Bounds::FULL
    };
    let wake = keys[..3]
        .iter()
        .map(|key| (Target::Key(u128::from(*key)), false))
        .collect();
    let out = chunk(&mut fake, &mut index, &mut crawl, one, wake);
    assert_eq!(
        (out.listings.len(), crawl.deep.len()),
        (3, 39),
        "a wake's listings were cut"
    );
    fake.disk
        .hold_busy(0, &names_of("F03"), 10, false)
        .expect("held");
    let gone = Target::Path(names_of("Nowhere"));
    let wake = vec![(Target::Key(13), true), (gone.clone(), false)];
    let out = chunk(&mut fake, &mut index, &mut crawl, one, wake);
    assert_eq!(
        (out.busy, out.gone, out.any_failed),
        (vec![(13, true)], vec![gone], true),
        "a busy or gone folder was not told"
    );
    crawl.start_compare(1);
    assert!(
        !crawl.deep_running() && crawl.comparing(),
        "a whole-unit crawl left the deep queue"
    );
    let mut ended = false;
    for _ in 0..100 {
        if crawl.is_idle() {
            break;
        }
        let mut out = chunk(&mut fake, &mut index, &mut crawl, sixteen, Vec::new());
        let batch = UnitBatch {
            unit: 0,
            listings: std::mem::take(&mut out.listings),
            cursor: None,
        };
        index.batch(&mut fake, vec![batch]).expect("a batch");
        ended |= crawl.apply(&out);
        settle(&mut index, &mut fake);
    }
    assert!(
        ended && !crawl.comparing(),
        "the compare crawl's end was not told"
    );
}

// ------------------------------------------------------------------ C5b1: the follower

fn utf16(name: &str) -> Vec<u16> {
    name.encode_utf16().collect()
}

/// A folder of the fake disk and what it holds.
fn dir(name: &str, key: u128, children: Vec<FakeNode>) -> FakeNode {
    let mut node = FakeNode::new(utf16(name), true, key);
    node.children = children;
    node
}

/// A file of 1 KiB.
fn leaf(name: &str) -> FakeNode {
    let mut node = FakeNode::new(utf16(name), false, 0);
    node.kib = 1;
    node
}

/// `\A\a.txt`, `\B\b.txt` and `\E\D\d.txt`: keys 1 (the root), 2 (A), 3 (B), 4 (E) and 5 (D).
fn small_tree() -> FakeNode {
    dir(
        "",
        1,
        vec![
            dir("A", 2, vec![leaf("a.txt")]),
            dir("B", 3, vec![leaf("b.txt")]),
            dir("E", 4, vec![dir("D", 5, vec![leaf("d.txt")])]),
        ],
    )
}

/// `small_tree` as unit 0 at `C:`, followed by `source`.
fn small(source: SourceKind) -> Fake {
    let mut fake = Fake::new(1);
    fake.disk.add_unit(0, "C:", source, small_tree());
    fake
}

/// An engine over `fake`'s units under `scope`, chunks of `chunk` folders, the list growing in
/// 4 KB steps.
fn engine_on(fake: &mut Fake, scope: Scope, chunk: u32) -> Engine {
    let bounds = Bounds {
        growth: 4096,
        chunk_folders: chunk,
        ..Bounds::FULL
    };
    Engine::open(fake, 1, scope, Inputs::default(), bounds).expect("open")
}

/// Wakes until a wake does nothing; `false` when 64 wakes did not get there or the store stopped.
fn rested(engine: &mut Engine, fake: &mut Fake) -> bool {
    for _ in 0..64 {
        match engine.wake(fake) {
            Woke::Idle => return true,
            Woke::Worked => {}
            Woke::Died => return false,
        }
    }
    false
}

/// The folders listed by key since the log began, in order.
fn listed(fake: &Fake) -> Vec<u128> {
    fake.calls
        .as_ref()
        .expect("the calls")
        .iter()
        .filter_map(|call| match call {
            Called::List {
                target: Target::Key(key),
                ..
            } => Some(*key),
            _ => None,
        })
        .collect()
}

/// The folders listed by path since the log began, in order.
fn listed_paths(fake: &Fake) -> Vec<Vec<Vec<u16>>> {
    fake.calls
        .as_ref()
        .expect("the calls")
        .iter()
        .filter_map(|call| match call {
            Called::List {
                target: Target::Path(path),
                ..
            } => Some(path.clone()),
            _ => None,
        })
        .collect()
}

/// Makes the entry `path` of unit 0 at `at`.
fn made(fake: &mut Fake, path: &str, folder: bool, at: u32) {
    let mut parent = names_of(path);
    let name = parent.pop().expect("a name");
    let op = FsOp::Create {
        unit: 0,
        parent,
        name,
        folder,
        kib: 1,
        hidden: false,
        content: Vec::new(),
    };
    assert!(fake.disk.apply(&op, at), "{path} was not made");
}

/// A record is judged before anything is opened (SECTION-SCOPE 3.4): a file written below an
/// excluded folder opens nothing; a folder made in a current one lists that folder alone and the
/// new folder deep, in the wake that reads the record, and the new folder's file answers.
#[test]
fn a_record_is_listed_only_where_its_return_is_not_dated() {
    let mut fake = small(SourceKind::Journal);
    let mut engine = engine_on(&mut fake, scope(), 16);
    assert!(
        rested(&mut engine, &mut fake),
        "the first crawl did not settle"
    );
    engine
        .apply_scope(&mut fake, excluding(&["C:\\E"]), Filters::default())
        .expect("a scope");
    assert!(
        rested(&mut engine, &mut fake),
        "a scope change did not settle"
    );
    fake.calls = Some(Vec::new());
    let write = FsOp::Write {
        unit: 0,
        path: names_of("E\\D\\d.txt"),
        kib: 2,
    };
    assert!(fake.disk.apply(&write, 10));
    assert!(
        rested(&mut engine, &mut fake),
        "a dropped record did not settle"
    );
    assert!(
        listed(&fake).is_empty(),
        "a record below an excluded folder was listed: {:?}",
        listed(&fake)
    );
    made(&mut fake, "A\\N", true, 11);
    made(&mut fake, "A\\N\\n.txt", false, 12);
    assert_eq!(engine.wake(&mut fake), Woke::Worked);
    let n = fake.disk.node(0, &names_of("A\\N")).expect("N").key;
    assert_eq!(
        listed(&fake),
        [2, n],
        "a new folder was not listed deep with its record's folder"
    );
    assert!(
        rested(&mut engine, &mut fake),
        "the new folder did not settle"
    );
    assert!(
        paths(&engine.index, &fake).contains(&"C:\\A\\N\\n.txt".to_string()),
        "the new folder's file did not answer"
    );
}

/// A watch record is judged by its path (SECTION-SCOPE 3.6): one below an excluded folder opens
/// nothing; a folder made in a current one lists that folder by its path and the new folder deep,
/// and a record inside the new folder, which no content holds yet, is dropped.
#[test]
fn a_watch_record_is_walked_by_its_path() {
    let mut fake = small(SourceKind::Watch);
    let mut engine = engine_on(&mut fake, scope(), 16);
    assert!(
        rested(&mut engine, &mut fake),
        "the first crawl did not settle"
    );
    engine
        .apply_scope(&mut fake, excluding(&["C:\\E"]), Filters::default())
        .expect("a scope");
    assert!(
        rested(&mut engine, &mut fake),
        "a scope change did not settle"
    );
    fake.calls = Some(Vec::new());
    let write = FsOp::Write {
        unit: 0,
        path: names_of("E\\D\\d.txt"),
        kib: 2,
    };
    assert!(fake.disk.apply(&write, 10));
    assert!(
        rested(&mut engine, &mut fake),
        "a dropped record did not settle"
    );
    assert!(
        listed(&fake).is_empty() && listed_paths(&fake).is_empty(),
        "a watch record below an excluded folder was listed"
    );
    made(&mut fake, "A\\N", true, 11);
    made(&mut fake, "A\\N\\n.txt", false, 12);
    assert_eq!(engine.wake(&mut fake), Woke::Worked);
    assert_eq!(
        listed_paths(&fake),
        [names_of("A"), names_of("A\\N")],
        "a watch record's folder and its new folder were not each listed by path once"
    );
    assert!(
        rested(&mut engine, &mut fake),
        "the new folder did not settle"
    );
    assert!(
        paths(&engine.index, &fake).contains(&"C:\\A\\N\\n.txt".to_string()),
        "the new folder's file did not answer"
    );
}

/// A record whose folder answers busy leaves that folder in the pending set, which the `COMMIT`
/// that carries the cursor past the record keeps; after a stop the set comes back, and the folder
/// is listed once it frees (SECTION-SCOPE 3.3, R7 5.1).
#[test]
fn a_busy_folder_s_record_survives_a_stop_in_the_pending_set() {
    let mut fake = small(SourceKind::Journal);
    let mut engine = engine_on(&mut fake, scope(), 16);
    assert!(
        rested(&mut engine, &mut fake),
        "the first crawl did not settle"
    );
    made(&mut fake, "A\\new.txt", false, 10);
    fake.disk
        .hold_busy(0, &names_of("A"), 1_000, false)
        .expect("held");
    assert!(rested(&mut engine, &mut fake), "a busy folder did not rest");
    assert_eq!(
        engine.index.kept(0).expect("a unit").pending,
        [(2, false)],
        "a busy folder's key was not kept by its COMMIT"
    );
    let next = fake.disk.unit(0).expect("a unit").journal.next;
    assert_eq!(
        engine.index.cursor(0).map(|cursor| cursor.usn),
        Some(next),
        "the cursor did not move past the busy folder's record"
    );
    drop(engine);
    fake.store.stop(StopKind::Kill);
    fake.store.reopen();
    fake.process_ended();
    fake.disk.step = 1_000;
    let mut engine = engine_on(&mut fake, scope(), 16);
    assert!(
        rested(&mut engine, &mut fake),
        "the reopened engine did not settle"
    );
    assert!(
        paths(&engine.index, &fake).contains(&"C:\\A\\new.txt".to_string()),
        "the record of a busy folder was lost across a stop"
    );
    assert!(
        engine.index.kept(0).expect("a unit").pending.is_empty(),
        "a folder that listed stayed in the pending set"
    );
}

/// Makes `name` and two folders in it, each a record of its own, from `at`.
fn made_deep(fake: &mut Fake, name: &str, at: u32) {
    made(fake, name, true, at);
    made(fake, &format!("{name}\\S1"), true, at + 1);
    made(fake, &format!("{name}\\S2"), true, at + 2);
}

/// The index is told that a unit's deep listing runs while its deep queue holds a folder, and
/// that it ended when the queue empties, when a compare crawl replaces it, and when the unit goes
/// (SECTION-SCOPE 2.5, D323). Chunks of one folder keep the queue across wakes.
#[test]
fn the_index_is_told_each_end_of_a_deep_listing() {
    let mut fake = small(SourceKind::Journal);
    let mut engine = engine_on(&mut fake, scope(), 1);
    assert!(
        rested(&mut engine, &mut fake),
        "the first crawl did not settle"
    );
    made_deep(&mut fake, "A\\N", 10);
    assert_eq!(engine.wake(&mut fake), Woke::Worked);
    assert!(
        engine.index.deep_running(0),
        "a deep listing that runs was not told"
    );
    assert!(rested(&mut engine, &mut fake), "a deep listing did not end");
    assert!(
        !engine.index.deep_running(0),
        "a deep listing that ended was still told"
    );
    made_deep(&mut fake, "B\\M", 20);
    assert_eq!(engine.wake(&mut fake), Woke::Worked);
    assert!(
        engine.index.deep_running(0),
        "a second deep listing was not told"
    );
    fake.disk.unit_mut(0).expect("a unit").journal.recreate();
    assert_eq!(engine.wake(&mut fake), Woke::Worked);
    assert!(
        !engine.index.deep_running(0) && engine.crawl(0).expect("a unit").comparing(),
        "a compare crawl left the deep listing told"
    );
    assert!(
        rested(&mut engine, &mut fake),
        "a compare crawl did not end"
    );
    made_deep(&mut fake, "A\\K", 30);
    assert_eq!(engine.wake(&mut fake), Woke::Worked);
    assert!(
        engine.index.deep_running(0),
        "a third deep listing was not told"
    );
    assert!(fake.disk.apply(&FsOp::Present { unit: 0, on: false }, 40));
    engine.volumes_changed(&mut fake).expect("the units");
    assert!(
        !engine.index.deep_running(0),
        "a unit gone was still told its deep listing runs"
    );
}

/// Two units, `C:` and `D:` (away), `C:`'s first base refused by the free space: its rebuild is
/// held until the backoff's end, which the answer names. Then the free space is back, a minute
/// has passed, and `D:` is back.
fn held_world() -> (Fake, Engine, Option<u64>) {
    let mut fake = small(SourceKind::Journal);
    fake.disk
        .add_unit(1, "D:", SourceKind::Journal, small_tree());
    assert!(fake.disk.apply(&FsOp::Present { unit: 1, on: false }, 1));
    fake.store.free_bytes = Some(1);
    let two = Scope {
        roots: vec!["C:\\".into(), "D:\\".into()],
        ..scope()
    };
    let mut engine = engine_on(&mut fake, two, 16);
    assert!(
        rested(&mut engine, &mut fake),
        "a refused rebuild did not rest"
    );
    let held = engine.index.retry_state(0).next_rebuild_ms;
    assert!(held.is_some(), "the free space refused no rebuild");
    assert_eq!(
        fake.clock.timer, held,
        "a held rebuild that does not wait armed no timer"
    );
    fake.store.free_bytes = None;
    fake.clock.advance(60_000);
    assert!(fake.disk.apply(&FsOp::Present { unit: 1, on: true }, 2));
    engine.volumes_changed(&mut fake).expect("the units");
    (fake, engine, held)
}

/// The core's word that memory went Critical abandons `D:`'s rebuild under way, whose end asks
/// for a wake after its own backoff; step 8 keeps `C:`'s earlier one (C4A4 b6, CHECK-DELTA-C5B
/// B4).
#[test]
fn an_abandon_keeps_another_unit_s_earlier_timer() {
    let (mut fake, mut engine, held) = held_world();
    for _ in 0..64 {
        let building = matches!(
            engine.index.job(),
            Some(index::Job::Rebuild { unit: 1, step, .. }) if (1..4).contains(step)
        );
        if building {
            break;
        }
        assert_ne!(engine.wake(&mut fake), Woke::Died, "the store stopped");
    }
    assert!(
        matches!(
            engine.index.job(),
            Some(index::Job::Rebuild { unit: 1, .. })
        ),
        "the other unit's rebuild did not begin"
    );
    engine.abandon(&mut fake).expect("an abandon");
    assert!(
        engine.index.job().is_none(),
        "the rebuild was not abandoned"
    );
    assert_eq!(
        fake.clock.timer, held,
        "an abandon left another unit's earlier wait with no timer"
    );
}

/// One timer serves every unit (C4A4 b6, SECTION-SCOPE 6.2): a first base the free space refused
/// arms it for the backoff's end; another unit's rebuild, begun and installed meanwhile, leaves it
/// armed there; once the held rebuild installs, nothing is armed at rest.
#[test]
fn one_timer_serves_every_unit() {
    let (mut fake, mut engine, held) = held_world();
    assert!(
        rested(&mut engine, &mut fake),
        "the other unit's rebuild did not rest"
    );
    assert!(
        engine.index.pair(1).is_some_and(|(n, _, _)| n > 0),
        "the other unit's first base was not built"
    );
    assert_eq!(
        fake.clock.timer, held,
        "another unit's rebuild left the held one with no timer"
    );
    fake.clock.advance_to(held.expect("a time"));
    assert!(
        rested(&mut engine, &mut fake),
        "the held rebuild did not rest"
    );
    assert!(
        engine.index.pair(0).is_some_and(|(n, _, _)| n > 0),
        "the held unit's first base was not built"
    );
    assert_eq!(fake.clock.timer, None, "a timer was left armed at rest");
}

/// A folder an opened exclusion leaves blind is asked once in its stretch of being owed: busy, it
/// waits in the pending set and is not queued again at each wake; freed and retried, it lists and
/// its file answers (SECTION-SCOPE 3.2, D25, D318).
#[test]
fn an_owed_folder_is_asked_once_a_stretch() {
    let mut fake = small(SourceKind::Journal);
    let mut engine = engine_on(&mut fake, excluding(&["C:\\E"]), 16);
    assert!(
        rested(&mut engine, &mut fake),
        "the first crawl did not settle"
    );
    fake.disk
        .hold_busy(0, &names_of("E"), 1_000, false)
        .expect("held");
    fake.calls = Some(Vec::new());
    engine
        .apply_scope(&mut fake, scope(), Filters::default())
        .expect("a scope");
    assert!(
        rested(&mut engine, &mut fake),
        "an owed folder kept the follower awake"
    );
    assert_eq!(
        listed(&fake),
        [4],
        "an owed folder was not asked once in its stretch"
    );
    fake.disk.step = 1_000;
    engine.summon(&mut fake).expect("a summon");
    assert_eq!(
        fake.clock.timer,
        Some(fake.clock.millis),
        "a summon asked no wake for the pending folders"
    );
    assert!(
        rested(&mut engine, &mut fake),
        "a retried folder did not settle"
    );
    assert!(
        paths(&engine.index, &fake).contains(&"C:\\E\\D\\d.txt".to_string()),
        "a folder back from an exclusion did not answer once it listed"
    );
}

// ------------------------------------------------------------------ C5b2: the inputs no listing sees

/// Wakes until a wake does nothing; `false` when `wakes` wakes did not get there or the store
/// stopped.
fn rested_in(engine: &mut Engine, fake: &mut Fake, wakes: u32) -> bool {
    for _ in 0..wakes {
        match engine.wake(fake) {
            Woke::Idle => return true,
            Woke::Worked => {}
            Woke::Died => return false,
        }
    }
    false
}

/// The seeds' world (`generator::world`) on the fake and an engine over it, crawled until it
/// rests.
fn world_engine(chunk: u32) -> (Fake, Engine) {
    let model = seeds_world(None);
    let mut fake = Fake::new(1);
    common::world::fake_of(&model, &mut fake.disk);
    let mut engine = world_open(&mut fake, chunk);
    assert!(
        rested_in(&mut engine, &mut fake, 512),
        "the seeds' world did not settle"
    );
    (fake, engine)
}

/// An engine over `fake` under the seeds' world's scope, with its rule inputs (its noise, `env`
/// and `cwd`), chunks of `chunk` folders.
fn world_open(fake: &mut Fake, chunk: u32) -> Engine {
    let model = seeds_world(None);
    let scope = Scope {
        roots: model.scope.roots.clone(),
        implicit: Vec::new(),
        excluded: model.scope.excluded.clone(),
        drop_system: model.scope.system == SystemRule::Drop,
        noise_version: model.scope.noise_version,
        defaults_version: model.scope.defaults_version,
    };
    let inputs = Inputs {
        filters: Filters {
            noise: model.scope.noise.clone(),
            skips: model.scope.skips,
        },
        env: model.scope.env.clone(),
        cwd: model.scope.cwd.clone(),
    };
    let bounds = Bounds {
        growth: 4096,
        chunk_folders: chunk,
        ..Bounds::FULL
    };
    Engine::open(fake, 1, scope, inputs, bounds).expect("open")
}

/// A repository's exclude lies where no listing enters (`.git\info`), and a worktree reads it
/// through its git folder's `commondir`: a record there reads it again, and only an exclude that
/// reads otherwise lists the repository and the worktree deep, each kept in the `COMMIT` while
/// its listing runs (D329). An exclude made where no folder was learned is read at the
/// repository's next listing, which lists it deep (C5a.9 finding 2, R7 5.3). Chunks of one folder
/// cut the deep listing over wakes.
#[test]
fn a_repository_s_exclude_changed_outside_any_listing_is_read_again() {
    let (mut fake, mut engine) = world_engine(1);
    let app = fake
        .disk
        .node(0, &names_of("Users\\me\\Projects\\app"))
        .expect("app")
        .key as u64;
    let secret = "C:\\Users\\me\\Projects\\app\\src\\secret.key".to_string();
    let worktree = "C:\\Users\\me\\Projects\\app-wt\\secret.txt".to_string();
    assert!(
        !paths(&engine.index, &fake).contains(&secret),
        "the exclude did not hold at the start"
    );
    let exclude = names_of("Users\\me\\Projects\\app\\.git\\info\\exclude");
    fake.calls = Some(Vec::new());
    let touch = FsOp::Touch {
        unit: 0,
        path: exclude.clone(),
    };
    assert!(fake.disk.apply(&touch, 1_800_000_000));
    let calm = rested_in(&mut engine, &mut fake, 64);
    assert!(
        calm && listed(&fake).is_empty(),
        "an exclude that reads the same listed its repository: {:?}",
        listed(&fake)
    );
    let emptied = FsOp::Content {
        unit: 0,
        path: exclude,
        content: Vec::new(),
    };
    assert!(fake.disk.apply(&emptied, 1_800_000_001));
    assert_eq!(engine.wake(&mut fake), Woke::Worked);
    assert!(
        engine
            .index
            .kept(0)
            .expect("a unit")
            .pending
            .contains(&(app, true)),
        "a repository's deep listing was not kept in its COMMIT"
    );
    assert!(
        rested_in(&mut engine, &mut fake, 256),
        "an emptied exclude did not rest"
    );
    let rows = paths(&engine.index, &fake);
    assert!(
        rows.contains(&secret) && rows.contains(&worktree),
        "a repository's exclude changed outside any listing was not read again"
    );
    // `info` goes, then comes back holding the exclude: no folder learned holds it now.
    let info = names_of("Users\\me\\Projects\\app\\.git\\info");
    let gone = FsOp::Delete {
        unit: 0,
        path: info.clone(),
    };
    assert!(fake.disk.apply(&gone, 1_800_000_002));
    assert!(
        rested_in(&mut engine, &mut fake, 256),
        "a deleted info folder did not rest"
    );
    made(
        &mut fake,
        "Users\\me\\Projects\\app\\.git\\info",
        true,
        1_800_000_003,
    );
    let again = FsOp::Create {
        unit: 0,
        parent: info,
        name: utf16("exclude"),
        folder: false,
        kib: 1,
        hidden: false,
        content: b"secret*\n".to_vec(),
    };
    assert!(fake.disk.apply(&again, 1_800_000_004));
    let readme = FsOp::Touch {
        unit: 0,
        path: names_of("Users\\me\\Projects\\app\\README.md"),
    };
    assert!(fake.disk.apply(&readme, 1_800_000_005));
    assert!(
        rested_in(&mut engine, &mut fake, 256),
        "the repository's listing did not rest"
    );
    assert!(
        !paths(&engine.index, &fake).contains(&secret),
        "an exclude read at its repository's listing did not list it deep"
    );
}

/// The global inputs lie where no listing enters (`.gitconfig` is a dot name, the excludes file
/// is below `.config`): a record in their folder reads them again. Read the same, the record's
/// own folder is listed and nothing else; read otherwise, the global is built again and every
/// unit is crawled whole with it, so `build.log`, which the global excludes kept out of the
/// worktree, answers (C5a.9 findings 2 and 3, R7 5.3).
#[test]
fn a_global_excludes_change_crawls_each_unit() {
    let (mut fake, mut engine) = world_engine(16);
    let log = "C:\\Users\\me\\Projects\\app-wt\\build.log".to_string();
    assert!(
        !paths(&engine.index, &fake).contains(&log),
        "the global excludes did not hold at the start"
    );
    let home = fake.disk.node(0, &names_of("Users\\me")).expect("home").key;
    fake.calls = Some(Vec::new());
    let touch = FsOp::Touch {
        unit: 0,
        path: names_of("Users\\me\\.gitconfig"),
    };
    assert!(fake.disk.apply(&touch, 1_800_000_000));
    let calm = rested_in(&mut engine, &mut fake, 64);
    assert!(
        calm && listed(&fake) == [home],
        "a global input that reads the same crawled a unit: {:?}",
        listed(&fake)
    );
    let emptied = FsOp::Content {
        unit: 0,
        path: names_of("Users\\me\\.config\\git\\ignore"),
        content: Vec::new(),
    };
    assert!(fake.disk.apply(&emptied, 1_800_000_001));
    assert!(
        rested_in(&mut engine, &mut fake, 256),
        "an emptied global excludes file did not rest"
    );
    assert!(
        paths(&engine.index, &fake).contains(&log),
        "a global excludes change did not reach a unit's crawl"
    );
    for unit in 0..3 {
        let root = fake.disk.unit(unit).expect("a unit").root.key;
        assert!(
            listed(&fake).contains(&root),
            "unit {unit} was not crawled whole"
        );
    }
}

/// V5 seed 26 regression (a): when `~/.config/git` does not exist at open, fallback ancestor
/// watches advance across `mkdir .config` and `mkdir .config\git` (even while `read` stays
/// empty) so creating `~/.config/git/ignore` afterwards is heard and hides matching files.
#[test]
fn a_global_excludes_folder_created_after_open_is_followed() {
    let model = seeds_world(None);
    let mut fake = Fake::new(261);
    common::world::fake_of(&model, &mut fake.disk);
    assert!(fake.disk.apply(
        &FsOp::Delete {
            unit: 0,
            path: names_of("Users\\me\\.config"),
        },
        1_799_000_000,
    ));
    assert!(fake.disk.apply(
        &FsOp::Delete {
            unit: 0,
            path: names_of("Users\\me\\.gitconfig"),
        },
        1_799_000_001,
    ));
    let mut engine = world_open(&mut fake, 16);
    assert!(
        rested_in(&mut engine, &mut fake, 512),
        "initial crawl did not settle"
    );
    let log = "C:\\Users\\me\\Projects\\app-wt\\build.log".to_string();
    assert!(
        paths(&engine.index, &fake).contains(&log),
        "build.log must answer when no global excludes exist at open"
    );

    // Step 1: create `.config` alone and settle (`read == self.global_read`, watch advances).
    made(&mut fake, "Users\\me\\.config", true, 1_800_000_001);
    assert!(
        rested_in(&mut engine, &mut fake, 256),
        "mkdir .config did not settle"
    );
    // Step 2: create `.config\git` alone and settle (watch advances to `.config\git`).
    made(&mut fake, "Users\\me\\.config\\git", true, 1_800_000_002);
    assert!(
        rested_in(&mut engine, &mut fake, 256),
        "mkdir .config\\git did not settle"
    );
    // Step 3: create `.config\git\ignore` hiding `*.log`.
    assert!(fake.disk.apply(
        &FsOp::Create {
            unit: 0,
            parent: names_of("Users\\me\\.config\\git"),
            name: utf16("ignore"),
            folder: false,
            kib: 1,
            hidden: false,
            content: b"*.log\n".to_vec(),
        },
        1_800_000_003,
    ));
    assert!(
        rested_in(&mut engine, &mut fake, 512),
        "create global ignore did not settle"
    );
    assert!(
        !paths(&engine.index, &fake).contains(&log),
        "global excludes created after open must hide build.log"
    );
}

/// V5 seed 26 regression (b): when `C:\Users` is case-sensitive and `me` was renamed to `ME`,
/// every global input probes `Found::Gone` at open; clearing `CaseSensitive` on `C:\Users` must
/// fire the fallback ancestor watch and re-learn `.config\git` so a subsequent `ignore` create
/// is heard immediately.
#[test]
fn a_global_excludes_folder_recovered_by_case_flag_clear_is_followed() {
    let model = seeds_world(None);
    let mut fake = Fake::new(262);
    common::world::fake_of(&model, &mut fake.disk);
    assert!(fake.disk.apply(
        &FsOp::Delete {
            unit: 0,
            path: names_of("Users\\me\\.config\\git\\ignore"),
        },
        1_799_000_000,
    ));
    assert!(fake.disk.apply(
        &FsOp::Delete {
            unit: 0,
            path: names_of("Users\\me\\.gitconfig"),
        },
        1_799_000_001,
    ));
    assert!(fake.disk.apply(
        &FsOp::CaseSensitive {
            unit: 0,
            path: names_of("Users"),
            on: true,
        },
        1_799_000_002,
    ));
    assert!(fake.disk.apply(
        &FsOp::Rename {
            unit: 0,
            from: names_of("Users\\me"),
            parent: names_of("Users"),
            name: utf16("ME"),
        },
        1_799_000_003,
    ));
    let mut engine = world_open(&mut fake, 16);
    assert!(
        rested_in(&mut engine, &mut fake, 512),
        "initial crawl did not settle"
    );
    let log = "C:\\Users\\ME\\Projects\\app-wt\\build.log".to_string();
    assert!(
        paths(&engine.index, &fake).contains(&log),
        "build.log must answer while home is unreachable under case-sensitive Users"
    );

    // Clear CaseSensitive on `Users` BEFORE `ignore` is created -> `read` is still None,
    // yet `reglobal` must advance watches down to `Users\ME\.config\git`.
    assert!(fake.disk.apply(
        &FsOp::CaseSensitive {
            unit: 0,
            path: names_of("Users"),
            on: false,
        },
        1_800_000_001,
    ));
    assert!(
        rested_in(&mut engine, &mut fake, 256),
        "CaseFlagClear did not settle"
    );

    assert!(fake.disk.apply(
        &FsOp::Create {
            unit: 0,
            parent: names_of("Users\\ME\\.config\\git"),
            name: utf16("ignore"),
            folder: false,
            kib: 1,
            hidden: false,
            content: b"*.log\n".to_vec(),
        },
        1_800_000_002,
    ));
    assert!(
        rested_in(&mut engine, &mut fake, 512),
        "create ignore after CaseFlagClear did not settle"
    );
    assert!(
        !paths(&engine.index, &fake).contains(&log),
        "global excludes created after CaseFlagClear must hide build.log"
    );
}

/// A global excludes change read from unit 0 (`C:`) must run `reglobal` BEFORE any other unit
/// (such as returning unit 1 `D:`) lists folders in the same wake, so unit 1 never flushes a
/// listing filtered by stale `self.global` that drops a live file across a crash-reopen
/// (V5 seed 868).
#[test]
fn a_global_excludes_change_applies_before_another_unit_lists() {
    let model = seeds_world(None);
    let mut fake = Fake::new(868);
    common::world::fake_of(&model, &mut fake.disk);
    assert!(fake.disk.apply(
        &FsOp::Create {
            unit: 1,
            parent: Vec::new(),
            name: utf16("keep.tmp"),
            folder: false,
            kib: 1,
            hidden: false,
            content: Vec::new(),
        },
        1_799_000_000,
    ));
    let mut engine = world_open(&mut fake, 16);
    assert!(
        rested_in(&mut engine, &mut fake, 512),
        "initial crawl did not settle"
    );
    let keep = "D:\\keep.tmp".to_string();
    assert!(
        paths(&engine.index, &fake).contains(&keep),
        "precondition: D:\\keep.tmp must answer initially"
    );

    // Take D: away, then enable `*.tmp` in C:'s global excludes while D: is absent.
    assert!(fake
        .disk
        .apply(&FsOp::Present { unit: 1, on: false }, 1_800_000_000));
    engine
        .volumes_changed(&mut fake)
        .expect("volumes_changed gone");
    assert!(fake.disk.apply(
        &FsOp::Content {
            unit: 0,
            path: names_of("Users\\me\\.config\\git\\ignore"),
            content: b"*.tmp\n".to_vec(),
        },
        1_800_000_001,
    ));
    assert!(
        rested_in(&mut engine, &mut fake, 512),
        "settle with *.tmp active while D: absent"
    );

    // Bring D: back AND remove `*.tmp` from C:'s global excludes before the very next wake.
    assert!(fake
        .disk
        .apply(&FsOp::Present { unit: 1, on: true }, 1_800_000_002));
    engine
        .volumes_changed(&mut fake)
        .expect("volumes_changed arrive");
    assert!(fake.disk.apply(
        &FsOp::Content {
            unit: 0,
            path: names_of("Users\\me\\.config\\git\\ignore"),
            content: b"!keep.log\n".to_vec(),
        },
        1_800_000_003,
    ));

    // One wake must refresh `self.global` before listing D:\, so D:\keep.tmp stays answering
    // both immediately and across an immediate Kill + reopen!
    engine.wake(&mut fake);
    assert!(
        paths(&engine.index, &fake).contains(&keep),
        "D:\\keep.tmp was dropped by stale global excludes in the same wake"
    );
    drop(engine);
    fake.store.stop(StopKind::Kill);
    fake.store.reopen();
    fake.process_ended();
    let reopened = world_open(&mut fake, 16);
    assert!(
        paths(&reopened.index, &fake).contains(&keep),
        "D:\\keep.tmp vanished on first publish after Kill + reopen"
    );
}

/// A `watched` strict ancestor (`own_only: true`, e.g. `C:\Users`) whose `case_sensitive` flag
/// flips when listed (e.g. `CasePair`: `CaseSensitive { on: true }` + child creates naming `Users`
/// only as `parent`, V5 seed 145) must trigger `reglobal` so global excludes that no longer
/// resolve through `C:\Users\me` stop hiding files.
#[test]
fn a_watched_ancestor_flipping_case_sensitive_rereads_global_excludes() {
    let model = seeds_world(None);
    let mut fake = Fake::new(145);
    common::world::fake_of(&model, &mut fake.disk);
    // Rename `Users\me` -> `Users\ME` while `Users` is case-insensitive, and make global ignore
    // hide `*.log`.
    assert!(fake.disk.apply(
        &FsOp::Rename {
            unit: 0,
            from: names_of("Users\\me"),
            parent: names_of("Users"),
            name: utf16("ME"),
        },
        1_799_000_000,
    ));
    assert!(fake.disk.apply(
        &FsOp::Content {
            unit: 0,
            path: names_of("Users\\ME\\.config\\git\\ignore"),
            content: b"*.log\n".to_vec(),
        },
        1_799_000_001,
    ));
    let mut engine = world_open(&mut fake, 16);
    assert!(
        rested_in(&mut engine, &mut fake, 512),
        "initial crawl did not settle"
    );
    let log = "C:\\Users\\ME\\Projects\\app-wt\\build.log".to_string();
    assert!(
        !paths(&engine.index, &fake).contains(&log),
        "precondition: build.log must be hidden by global ignore while Users is case-insensitive"
    );
    // Apply `CasePair` on `C:\Users`: flips `case_sensitive = true` (0 USN records) + creates
    // `Pair` and `pair` inside `Users` (USN records name `Users` only as `parent`).
    assert!(fake.disk.apply(
        &FsOp::CaseSensitive {
            unit: 0,
            path: names_of("Users"),
            on: true,
        },
        1_800_000_000,
    ));
    for name in ["Pair", "pair"] {
        assert!(fake.disk.apply(
            &FsOp::Create {
                unit: 0,
                parent: names_of("Users"),
                name: utf16(name),
                folder: false,
                kib: 1,
                hidden: false,
                content: Vec::new(),
            },
            1_800_000_000,
        ));
    }
    assert!(
        rested_in(&mut engine, &mut fake, 512),
        "CasePair on watched ancestor Users did not settle"
    );
    assert!(
        paths(&engine.index, &fake).contains(&log),
        "build.log stayed hidden after Users became case-sensitive and disconnected C:\\Users\\me\\.config\\git\\ignore"
    );
}

/// An unlisted `watched` strict ancestor (`own_only: true`, e.g. dot-folders `C:\Users\me\.config`
/// or `app\.git`) is never listed by `asks`, so a `CasePair` flipping its `case_sensitive` flag
/// while only naming it as `record.parent` must still re-read global and repository excludes
/// (V5 seed 684).
#[test]
fn an_unlisted_watched_ancestor_flipping_case_sensitive_rereads_excludes() {
    let model = seeds_world(None);
    let mut fake = Fake::new(684);
    common::world::fake_of(&model, &mut fake.disk);
    // 1. Rename `.config\git` -> `.config\GIT` and `.git\info` -> `.git\INFO` while both
    // dot-folder ancestors are case-insensitive, and make each ignore a file.
    assert!(fake.disk.apply(
        &FsOp::Rename {
            unit: 0,
            from: names_of("Users\\me\\.config\\git"),
            parent: names_of("Users\\me\\.config"),
            name: utf16("GIT"),
        },
        1_799_000_000,
    ));
    assert!(fake.disk.apply(
        &FsOp::Content {
            unit: 0,
            path: names_of("Users\\me\\.config\\GIT\\ignore"),
            content: b"*.log\n".to_vec(),
        },
        1_799_000_001,
    ));
    assert!(fake.disk.apply(
        &FsOp::Rename {
            unit: 0,
            from: names_of("Users\\me\\Projects\\app\\.git\\info"),
            parent: names_of("Users\\me\\Projects\\app\\.git"),
            name: utf16("INFO"),
        },
        1_799_000_002,
    ));
    let mut engine = world_open(&mut fake, 16);
    assert!(
        rested_in(&mut engine, &mut fake, 512),
        "initial crawl did not settle"
    );
    let log = "C:\\Users\\me\\Projects\\app-wt\\build.log".to_string();
    let secret = "C:\\Users\\me\\Projects\\app\\src\\secret.key".to_string();
    assert!(
        !paths(&engine.index, &fake).contains(&log),
        "precondition: build.log must be hidden by .config\\GIT\\ignore"
    );
    assert!(
        !paths(&engine.index, &fake).contains(&secret),
        "precondition: secret.key must be hidden by .git\\INFO\\exclude"
    );
    // 2. Apply `CasePair` on unplaced `C:\Users\me\.config`: disconnects `.config\GIT\ignore`.
    assert!(fake.disk.apply(
        &FsOp::CaseSensitive {
            unit: 0,
            path: names_of("Users\\me\\.config"),
            on: true,
        },
        1_800_000_000,
    ));
    for name in ["Pair", "pair"] {
        assert!(fake.disk.apply(
            &FsOp::Create {
                unit: 0,
                parent: names_of("Users\\me\\.config"),
                name: utf16(name),
                folder: false,
                kib: 1,
                hidden: false,
                content: Vec::new(),
            },
            1_800_000_000,
        ));
    }
    assert!(
        rested_in(&mut engine, &mut fake, 512),
        "CasePair on unlisted .config did not settle"
    );
    assert!(
        paths(&engine.index, &fake).contains(&log),
        "build.log stayed hidden after unlisted .config became case-sensitive"
    );
    // 3. Apply `CasePair` on unplaced `C:\Users\me\Projects\app\.git`: disconnects `.git\INFO\exclude`.
    assert!(fake.disk.apply(
        &FsOp::CaseSensitive {
            unit: 0,
            path: names_of("Users\\me\\Projects\\app\\.git"),
            on: true,
        },
        1_800_000_001,
    ));
    for name in ["Pair", "pair"] {
        assert!(fake.disk.apply(
            &FsOp::Create {
                unit: 0,
                parent: names_of("Users\\me\\Projects\\app\\.git"),
                name: utf16(name),
                folder: false,
                kib: 1,
                hidden: false,
                content: Vec::new(),
            },
            1_800_000_001,
        ));
    }
    assert!(
        rested_in(&mut engine, &mut fake, 512),
        "CasePair on unlisted .git did not settle"
    );
    assert!(
        paths(&engine.index, &fake).contains(&secret),
        "secret.key stayed hidden after unlisted .git became case-sensitive"
    );
}

/// Stops the process under `engine` and opens another over the same store, chunks of `chunk`.
fn reopened(fake: &mut Fake, engine: Engine, chunk: u32) -> Engine {
    drop(engine);
    fake.store.stop(StopKind::Kill);
    fake.store.reopen();
    fake.process_ended();
    engine_on(fake, scope(), chunk)
}

/// A refused folder is asked once at each open and rests (SECTION-SCOPE 3.2, R7 5.1, K21): one
/// the base says is refused and one whose newest record says so, each listed once by the next
/// open; one freed while nothing ran answers at the open after.
#[test]
fn a_refused_folder_is_asked_once_an_open() {
    let mut fake = small(SourceKind::Journal);
    let refuse = |path: &str, on: bool, record: bool| FsOp::Refused {
        unit: 0,
        path: names_of(path),
        on,
        record,
    };
    assert!(fake.disk.apply(&refuse("A", true, false), 1));
    let mut engine = engine_on(&mut fake, scope(), 16);
    assert!(
        rested(&mut engine, &mut fake),
        "the first crawl did not settle"
    );
    assert!(fake.disk.apply(&refuse("B", true, true), 2));
    assert!(
        rested(&mut engine, &mut fake),
        "a refused folder's record did not settle"
    );
    {
        let read = engine
            .index
            .tables(0)
            .expect("tables")
            .read(&fake.store)
            .expect("a read");
        let in_base = read.base.ordinal(2).is_some() && read.folders.get(&2).is_none();
        let in_records = read
            .folders
            .get(&3)
            .is_some_and(|folder| folder.header.outcome == Outcome::Refused);
        assert!(
            in_base && in_records,
            "A was not refused in the base alone, or B not in a record"
        );
    }
    fake.calls = Some(Vec::new());
    let mut engine = reopened(&mut fake, engine, 16);
    assert!(
        rested(&mut engine, &mut fake),
        "a refused folder kept the follower awake"
    );
    let mut asked = listed(&fake);
    asked.sort_unstable();
    assert_eq!(asked, [2, 3], "a refused folder was not asked once at open");
    assert!(fake.disk.apply(&refuse("A", false, false), 3));
    let mut engine = reopened(&mut fake, engine, 16);
    assert!(
        rested(&mut engine, &mut fake),
        "a freed folder did not settle"
    );
    assert!(
        paths(&engine.index, &fake).contains(&"C:\\A\\a.txt".to_string()),
        "a refused folder freed while nothing ran did not answer at the next open"
    );
}

/// A non-refused `case_sensitive` folder whose flag clears without emitting a journal record
/// (`CaseFlagClear`, V5 seed 194) is asked at the next open so case-folded named roots below it
/// answer, and is not asked again once its stored flag is false.
#[test]
fn a_case_sensitive_folder_cleared_without_a_record_is_asked_at_open() {
    let mut fake = small(SourceKind::Journal);
    made(&mut fake, "A\\sub", true, 1);
    made(&mut fake, "A\\sub\\hello.txt", false, 1);
    let set_case = |on: bool| FsOp::CaseSensitive {
        unit: 0,
        path: names_of("A"),
        on,
    };
    assert!(fake.disk.apply(&set_case(true), 1));
    let mut sc = scope();
    sc.excluded.push("C:\\A".into());
    sc.roots.push("C:\\A\\SUB".into());
    let mut engine = engine_on(&mut fake, sc.clone(), 16);
    assert!(
        rested(&mut engine, &mut fake),
        "the first crawl did not settle"
    );
    assert!(
        !paths(&engine.index, &fake).contains(&"C:\\A\\SUB\\hello.txt".to_string()),
        "precondition: C:\\A\\SUB\\hello.txt must not answer while A is case-sensitive"
    );
    // Clear `case_sensitive` on `A` without emitting any journal record.
    assert!(fake.disk.apply(&set_case(false), 2));
    fake.calls = Some(Vec::new());
    drop(engine);
    fake.store.stop(StopKind::Kill);
    fake.store.reopen();
    fake.process_ended();
    let mut engine = engine_on(&mut fake, sc.clone(), 16);
    assert!(
        rested(&mut engine, &mut fake),
        "reopen after recordless CaseFlagClear did not settle"
    );
    assert!(
        listed(&fake).contains(&2),
        "case_sensitive folder A was not asked at open: {:?}",
        listed(&fake)
    );
    let answered = paths(&engine.index, &fake);
    assert!(
        answered.contains(&"C:\\A\\SUB\\hello.txt".to_string()),
        "named root C:\\A\\SUB did not answer after recordless CaseFlagClear and reopen: {answered:?}"
    );
    // A second reopen must not ask `A` again now that its stored flag is false.
    fake.calls = Some(Vec::new());
    drop(engine);
    fake.store.stop(StopKind::Kill);
    fake.store.reopen();
    fake.process_ended();
    let mut engine = engine_on(&mut fake, sc, 16);
    assert!(
        rested(&mut engine, &mut fake),
        "second reopen did not settle"
    );
    assert!(
        !listed(&fake).contains(&2),
        "A should not be asked at open once case_sensitive is false: {:?}",
        listed(&fake)
    );
}

/// Adding a second written root spelling with the same case-folded path under a `case_sensitive`
/// folder (V5 seed 202) must mark the path touched in `dates_after` so the `Way` ancestor re-lists
/// and the newly matched case-variant subtree answers.
#[test]
fn a_case_variant_root_under_a_case_sensitive_folder_answers() {
    let mut fake = small(SourceKind::Journal);
    made(&mut fake, "A\\ME", true, 1);
    made(&mut fake, "A\\ME\\Apple", true, 1);
    made(&mut fake, "A\\ME\\Apple\\keep.txt", false, 1);
    made(&mut fake, "A\\ME\\work", true, 1);
    made(&mut fake, "A\\ME\\work\\pair.txt", false, 1);
    for folder in ["A", "A\\ME"] {
        assert!(fake.disk.apply(
            &FsOp::CaseSensitive {
                unit: 0,
                path: names_of(folder),
                on: true,
            },
            1,
        ));
    }
    let mut sc = scope();
    sc.excluded.push("C:\\A".into());
    // `C:\A\ME\Apple` keeps `A` and `ME` placed as `Role::Way`; `C:\A\me\WORK` has the same
    // folded path as `C:\A\ME\work` but does not match under `case_sensitive` `A` / `ME`.
    sc.roots.push("C:\\A\\ME\\Apple".into());
    sc.roots.push("C:\\A\\me\\WORK".into());
    let mut engine = engine_on(&mut fake, sc.clone(), 16);
    assert!(
        rested(&mut engine, &mut fake),
        "initial crawl did not settle"
    );
    assert!(
        !paths(&engine.index, &fake).contains(&"C:\\A\\ME\\work\\pair.txt".to_string()),
        "precondition: C:\\A\\ME\\work\\pair.txt must not answer before matching-case root is added"
    );
    // Add the exact-case root spelling sharing the same folded path as `C:\A\me\WORK`.
    sc.roots.push("C:\\A\\ME\\work".into());
    engine
        .apply_scope(&mut fake, sc, Inputs::default().filters)
        .expect("apply_scope");
    assert!(
        rested(&mut engine, &mut fake),
        "scope change adding case-variant root did not settle"
    );
    let answered = paths(&engine.index, &fake);
    assert!(
        answered.contains(&"C:\\A\\ME\\work\\pair.txt".to_string()),
        "matching-case root C:\\A\\ME\\work did not answer after settings_changed: {answered:?}"
    );
}

/// Adding a case-variant child root (`C:\wIDE\.GIT`) under a case-insensitive parent when
/// `C:\Wide` already existed must keep `C:\wIDE` current (not `Blind`) immediately after
/// `apply_scope`, so its already-published files stay answering across a crash-reopen before any
/// re-listing runs (V5 seed 25).
#[test]
fn a_case_variant_subroot_on_a_case_insensitive_folder_keeps_it_current() {
    let mut fake = small(SourceKind::Journal);
    made(&mut fake, "wIDE", true, 1);
    made(&mut fake, "wIDE\\keep.txt", false, 1);
    let wide_key = fake
        .disk
        .node(0, &names_of("wIDE"))
        .expect("wIDE on disk")
        .key as u64;
    let mut sc = scope();
    sc.roots.push("C:\\Wide".into());
    let mut engine = engine_on(&mut fake, sc.clone(), 16);
    assert!(
        rested(&mut engine, &mut fake),
        "initial crawl did not settle"
    );
    assert!(
        paths(&engine.index, &fake).contains(&"C:\\Wide\\keep.txt".to_string())
            || paths(&engine.index, &fake).contains(&"C:\\wIDE\\keep.txt".to_string()),
        "precondition: wIDE\\keep.txt must answer before subroot addition"
    );
    sc.roots.push("C:\\wIDE\\.GIT".into());
    engine
        .apply_scope(&mut fake, sc, Inputs::default().filters)
        .expect("apply_scope");
    // Immediately after `apply_scope` (before any wake/re-list), `wIDE` must remain current!
    let tree = engine.index.tree(0).expect("tree");
    let read = engine
        .index
        .tables(0)
        .expect("tables")
        .read(&fake.store)
        .expect("read");
    assert!(
        tree.is_current(&read.base, wide_key),
        "C:\\wIDE turned Blind after adding case-variant subroot C:\\wIDE\\.GIT on case-insensitive C:\\"
    );
    let answered = paths(&engine.index, &fake);
    assert!(
        answered
            .iter()
            .any(|p| p.eq_ignore_ascii_case("C:\\wIDE\\keep.txt")),
        "C:\\wIDE\\keep.txt vanished immediately after apply_scope: {answered:?}"
    );
}

/// Adding a case-variant root (`C:\A\WORK\sub`) under a `case_sensitive` folder (`C:\A`) while its
/// placed sibling (`C:\A\work`) is already `Full` and current must NOT blind `work`: `work` keeps
/// answering immediately after `apply_scope` (before any wake/re-list) AND even if `WORK` already
/// exists as a sibling that sorts ahead of `work` in ASCII (V5 seed 727).
#[test]
fn a_case_variant_root_does_not_blind_its_case_sensitive_sibling() {
    let mut fake = small(SourceKind::Journal);
    assert!(fake.disk.apply(
        &FsOp::CaseSensitive {
            unit: 0,
            path: names_of("A"),
            on: true,
        },
        1,
    ));
    made(&mut fake, "A\\work", true, 1);
    made(&mut fake, "A\\work\\keep.txt", false, 1);
    let work_key = fake
        .disk
        .node(0, &names_of("A\\work"))
        .expect("work on disk")
        .key as u64;
    let mut sc = scope();
    let mut engine = engine_on(&mut fake, sc.clone(), 16);
    assert!(
        rested(&mut engine, &mut fake),
        "initial crawl did not settle"
    );
    assert!(
        paths(&engine.index, &fake).contains(&"C:\\A\\work\\keep.txt".to_string()),
        "precondition: C:\\A\\work\\keep.txt must answer before scope change"
    );

    // 1. Add unplaced uppercase root `C:\A\WORK\sub` while `work` is already Full & current.
    sc.roots.push("C:\\A\\WORK\\sub".into());
    engine
        .apply_scope(&mut fake, sc.clone(), Inputs::default().filters)
        .expect("apply_scope");
    {
        let tree = engine.index.tree(0).expect("tree");
        let read = engine
            .index
            .tables(0)
            .expect("tables")
            .read(&fake.store)
            .expect("read");
        assert!(
            tree.is_current(&read.base, work_key),
            "C:\\A\\work turned Blind after adding unplaced case-variant root C:\\A\\WORK\\sub"
        );
    }
    let answered = paths(&engine.index, &fake);
    assert!(
        answered.contains(&"C:\\A\\work\\keep.txt".to_string()),
        "C:\\A\\work\\keep.txt vanished immediately after adding C:\\A\\WORK\\sub: {answered:?}"
    );

    // 2. Also create uppercase `WORK` (which sorts before `work` in ASCII), settle, then add
    //    `C:\A\WORK` directly; `work` must still stay current.
    assert!(rested(&mut engine, &mut fake), "settle after WORK\\sub");
    made(&mut fake, "A\\WORK", true, 2);
    made(&mut fake, "A\\WORK\\upper.txt", false, 2);
    assert!(rested(&mut engine, &mut fake), "settle after creating WORK");
    sc.roots.push("C:\\A\\WORK".into());
    engine
        .apply_scope(&mut fake, sc, Inputs::default().filters)
        .expect("apply_scope 2");
    {
        let tree = engine.index.tree(0).expect("tree");
        let read = engine
            .index
            .tables(0)
            .expect("tables")
            .read(&fake.store)
            .expect("read");
        assert!(
            tree.is_current(&read.base, work_key),
            "C:\\A\\work turned Blind after adding C:\\A\\WORK root"
        );
    }
    let answered = paths(&engine.index, &fake);
    assert!(
        answered.contains(&"C:\\A\\work\\keep.txt".to_string()),
        "C:\\A\\work\\keep.txt vanished after adding C:\\A\\WORK root: {answered:?}"
    );
}

/// Baking a `current == true` folder into `new_base` during a rebuild switch raises its effective
/// `durable(folder)` to `floor`. `switch_dates` must preserve and bump any unpaid `ways` debt
/// (V5 seed 422, e.g. a `Refused` folder with a new sub-root below it) and any unpaid dated
/// `Partial`/`Link` `Shut` debt (sibling at `tree.rs:1448`) above `floor` so the folder stays
/// owed after the switch and answers at quiet rest.
#[test]
fn a_switch_preserves_unpaid_way_and_dated_shut_debts_past_floor() {
    // Part 1 (Seed 422): `Refused` folder `C:\R` (current == true) owes a way for `C:\R\sub\leaf`.
    {
        let mut fake = small(SourceKind::Journal);
        made(&mut fake, "R", true, 1);
        made(&mut fake, "R\\sub", true, 1);
        made(&mut fake, "R\\sub\\leaf", true, 1);
        made(&mut fake, "R\\sub\\leaf\\keep.txt", false, 1);
        assert!(fake.disk.apply(
            &FsOp::Refused {
                unit: 0,
                path: names_of("R"),
                on: true,
                record: false,
            },
            2,
        ));
        let r_key = fake.disk.node(0, &names_of("R")).expect("R on disk").key as u64;
        let mut sc = scope();
        let mut engine = engine_on(&mut fake, sc.clone(), 16);
        assert!(
            rested(&mut engine, &mut fake),
            "initial crawl did not settle"
        );
        // Add a named root below refused `C:\R`, making `C:\R` owed via `tree.ways`.
        sc.roots.push("C:\\R\\sub\\leaf".into());
        engine
            .apply_scope(&mut fake, sc, Inputs::default().filters)
            .expect("apply_scope");
        assert!(
            engine.index.tree(0).expect("tree").owes(r_key)
                && !engine.index.tree(0).expect("tree").ways.is_empty(),
            "precondition: C:\\R must be owed via tree.ways before rebuild"
        );
        // Run rebuild + switch directly without waking the follower (so `C:\R` stays un-relisted
        // while `floor` rises above the scope-change stamp).
        engine.index.start(true);
        while engine.index.wants_a_step() {
            engine.index.step(&mut fake).expect("rebuild step");
        }
        let tree_after = engine.index.tree(0).expect("tree after switch");
        assert!(
            tree_after.owes(r_key) && !tree_after.ways.is_empty(),
            "switch erased unpaid way debt on C:\\R (ways={:?}, owed={:?})",
            tree_after.ways,
            tree_after.owed
        );
        // Once `C:\R` is readable again and the follower settles, `keep.txt` must answer.
        assert!(fake.disk.apply(
            &FsOp::Refused {
                unit: 0,
                path: names_of("R"),
                on: false,
                record: false,
            },
            3,
        ));
        assert!(rested(&mut engine, &mut fake), "settle after switch");
        assert!(
            paths(&engine.index, &fake).contains(&"C:\\R\\sub\\leaf\\keep.txt".to_string()),
            "C:\\R\\sub\\leaf\\keep.txt did not answer after switch: {:?}",
            paths(&engine.index, &fake)
        );
    }

    // Part 2 (Sibling at tree.rs:1448): `Full` folder `C:\A` (current == true) holds a `Kind::Link`
    // child `C:\A\lnk` whose exclusion is removed right before a rebuild switch.
    {
        let mut fake = small(SourceKind::Journal);
        made(&mut fake, "A\\lnk", true, 1);
        assert!(fake.disk.apply(
            &FsOp::Reparse {
                unit: 0,
                path: names_of("A\\lnk"),
                on: true,
            },
            2,
        ));
        let a_key = fake.disk.node(0, &names_of("A")).expect("A on disk").key as u64;
        let mut sc = scope();
        sc.excluded.push("C:\\A\\lnk".into());
        let mut engine = engine_on(&mut fake, sc.clone(), 16);
        assert!(
            rested(&mut engine, &mut fake),
            "initial crawl did not settle"
        );
        // Remove the exclusion on `C:\A\lnk`: `C:\A` stays `current == true` and becomes owed via
        // the dated `Kind::Link` loop (`shut_dates`).
        sc.excluded.clear();
        engine
            .apply_scope(&mut fake, sc, Inputs::default().filters)
            .expect("apply_scope unexclude");
        assert!(
            engine.index.tree(0).expect("tree").owes(a_key)
                && !engine.index.tree(0).expect("tree").shut_dates.is_empty(),
            "precondition: C:\\A must be owed via shut_dates before rebuild"
        );
        engine.index.start(true);
        while engine.index.wants_a_step() {
            engine.index.step(&mut fake).expect("rebuild step");
        }
        let tree_after = engine.index.tree(0).expect("tree after switch");
        assert!(
            tree_after.owes(a_key) && !tree_after.shut_dates.is_empty(),
            "switch erased unpaid dated Partial/Link debt on C:\\A (shut_dates={:?}, owed={:?})",
            tree_after.shut_dates,
            tree_after.owed
        );
    }
}

/// A scope change (`apply_scope`) must clear non-`Nowhere` `follow.asked` marks so a folder that
/// still holds a stale `Debt::Look` from an earlier in-flight listing or pending retry is
/// immediately re-asked by `sync_owed` for the new scope change's debt (V5 seed 422).
#[test]
fn a_scope_change_reasks_a_folder_with_a_stale_look_debt() {
    let mut fake = small(SourceKind::Journal);
    made(&mut fake, "R", true, 1);
    made(&mut fake, "R\\sub1", true, 1);
    made(&mut fake, "R\\sub1\\keep1.txt", false, 1);
    made(&mut fake, "R\\sub2", true, 1);
    made(&mut fake, "R\\sub2\\keep2.txt", false, 1);
    let mut sc = Scope {
        roots: vec!["C:\\A".into()],
        ..scope()
    };
    let mut engine = engine_on(&mut fake, sc.clone(), 16);
    assert!(
        rested(&mut engine, &mut fake),
        "initial crawl did not settle"
    );

    // Hold `C:\R` busy while adding root `C:\R\sub1`: `C:\R` is placed via `C:\` (`Way`) and its
    // `Debt::Look` listing hits `Busy`, leaving `follow.asked[R] = Debt::Look` with `owed` empty
    // while `R` waits on its pending retry timer.
    assert!(
        fake.disk
            .hold_busy(0, &names_of("R"), u64::MAX, false)
            .is_some(),
        "hold C:\\R busy"
    );
    sc.roots.push("C:\\R\\sub1".into());
    engine
        .apply_scope(&mut fake, sc.clone(), Inputs::default().filters)
        .expect("apply_scope sub1");
    for _ in 0..8 {
        if engine.wake(&mut fake) == Woke::Idle {
            break;
        }
    }
    // Release `C:\R` without advancing the retry clock, then add a second root `C:\R\sub2`.
    // `apply_scope` must clear the stale `Debt::Look` so `sync_owed` immediately re-asks `C:\R`.
    fake.disk.unit_mut(0).unwrap().busy.clear();
    sc.roots.push("C:\\R\\sub2".into());
    engine
        .apply_scope(&mut fake, sc, Inputs::default().filters)
        .expect("apply_scope sub2");
    let mut ran = false;
    for _ in 0..32 {
        match engine.wake(&mut fake) {
            Woke::Worked => ran = true,
            Woke::Idle => break,
            Woke::Died => panic!("engine died"),
        }
    }
    assert!(ran, "apply_scope did not immediately re-ask C:\\R");
    let answered = paths(&engine.index, &fake);
    assert!(
        answered.contains(&"C:\\R\\sub2\\keep2.txt".to_string()),
        "C:\\R\\sub2\\keep2.txt did not answer without waiting for retry timer: {answered:?}"
    );
}

/// When a `Kind::Partial` placeholder `P` on the way to a named root `R` has its `.ignore`
/// changed while `DiskFull` rejects the batch, `Engine::undo` must roll back `follow.cache` AND
/// preserve promoted `deep_roots` so the retried wake after `DiskFull` clears still descends deep
/// into `R` and reveals newly unignored files (V5 seed 1026).
#[test]
fn a_placeholder_ignore_change_under_disk_full_still_relists_deep() {
    let mut fake = small(SourceKind::Journal);
    made(&mut fake, "P", true, 1);
    assert!(fake.disk.apply(
        &FsOp::Create {
            unit: 0,
            parent: names_of("P"),
            name: utf16(".ignore"),
            folder: false,
            kib: 1,
            hidden: false,
            content: b"Octo*\n".to_vec(),
        },
        1,
    ));
    made(&mut fake, "P\\R", true, 1);
    made(&mut fake, "P\\R\\Octo.txt", false, 1);
    made(&mut fake, "P\\R\\keep.txt", false, 1);
    assert!(fake.disk.apply(
        &FsOp::Recall {
            unit: 0,
            path: names_of("P"),
            on: true,
        },
        1,
    ));
    let mut sc = scope();
    sc.roots.push("C:\\P\\R".into());
    let mut engine = engine_on(&mut fake, sc, 16);
    assert!(
        rested(&mut engine, &mut fake),
        "initial crawl did not settle"
    );
    assert!(
        paths(&engine.index, &fake).contains(&"C:\\P\\R\\keep.txt".to_string()),
        "precondition: C:\\P\\R\\keep.txt must answer"
    );
    assert!(
        !paths(&engine.index, &fake).contains(&"C:\\P\\R\\Octo.txt".to_string()),
        "precondition: C:\\P\\R\\Octo.txt must be hidden by P\\.ignore"
    );

    // Clear `P\.ignore` while `DiskFull` rejects the batch so `Engine::undo` runs.
    fake.store.full = true;
    assert!(fake.disk.apply(
        &FsOp::Content {
            unit: 0,
            path: names_of("P\\.ignore"),
            content: Vec::new(),
        },
        2,
    ));
    assert_ne!(engine.wake(&mut fake), Woke::Died);

    // Clear `DiskFull` and let the engine settle: `P` must re-list deep into `P\R` so `Octo.txt`
    // answers at quiet rest!
    fake.store.full = false;
    assert!(
        rested(&mut engine, &mut fake),
        "retry after DiskFull did not settle"
    );
    let answered = paths(&engine.index, &fake);
    assert!(
        answered.contains(&"C:\\P\\R\\Octo.txt".to_string()),
        "C:\\P\\R\\Octo.txt missing after DiskFull undo of placeholder .ignore change: {answered:?}"
    );
}

/// When a placed folder (`C:\Users\me`) flips `case_sensitive` from `true` to `false`, a child
/// `Way` folder (`aPPdATA`) whose stored listing previously had `cut()` strip out a case-folded
/// named root (`AppData\Octox`) must be re-crawled deep (both in-session AND across an immediate
/// `PowerLoss` right after `Users\me`'s `COMMIT`) so `Octox` answers at quiet rest (V5 seed 754).
#[test]
fn a_case_sensitive_flip_recrawls_its_subtree_across_power_loss() {
    for crash_after_commit in [false, true] {
        let mut fake = small(SourceKind::Journal);
        made(&mut fake, "Users", true, 1);
        made(&mut fake, "Users\\me", true, 1);
        made(&mut fake, "Users\\me\\aPPdATA", true, 1);
        made(&mut fake, "Users\\me\\aPPdATA\\Local", true, 1);
        made(&mut fake, "Users\\me\\aPPdATA\\Local\\keep.txt", false, 1);
        made(&mut fake, "Users\\me\\aPPdATA\\Octox", true, 1);
        made(&mut fake, "Users\\me\\aPPdATA\\Octox\\hit.bak", false, 1);
        assert!(fake.disk.apply(
            &FsOp::CaseSensitive {
                unit: 0,
                path: names_of("Users\\me"),
                on: true,
            },
            1,
        ));
        let sc = Scope {
            roots: vec![
                "C:\\Users\\me\\aPPdATA\\Local".into(),
                "C:\\Users\\me\\AppData\\Octox".into(),
            ],
            ..scope()
        };
        let mut engine = engine_on(&mut fake, sc.clone(), 16);
        assert!(
            rested(&mut engine, &mut fake),
            "initial crawl did not settle"
        );
        assert!(
            paths(&engine.index, &fake)
                .iter()
                .any(|p| p.eq_ignore_ascii_case("C:\\Users\\me\\aPPdATA\\Local\\keep.txt")),
            "precondition: Local\\keep.txt must answer"
        );
        assert!(
            !paths(&engine.index, &fake)
                .iter()
                .any(|p| p.eq_ignore_ascii_case("C:\\Users\\me\\aPPdATA\\Octox\\hit.bak")),
            "precondition: Octox\\hit.bak must not answer while Users\\me is case_sensitive"
        );

        // Flip `Users\me` to `case_sensitive = false` + touch a child in `Users\me` so `Users\me`
        // is listed in this wake (seeing `case_sensitive: true -> false`).
        assert!(fake.disk.apply(
            &FsOp::CaseSensitive {
                unit: 0,
                path: names_of("Users\\me"),
                on: false,
            },
            2,
        ));
        made(&mut fake, "Users\\me\\poke.txt", false, 2);

        // First wake lists `Users\me`, commits the flip + durable `COMMIT.pending` deep key!
        engine.wake(&mut fake);

        if crash_after_commit {
            drop(engine);
            fake.store.stop(StopKind::PowerLoss);
            fake.store.reopen();
            fake.process_ended();
            engine = engine_on(&mut fake, sc, 16);
        }
        assert!(
            rested(&mut engine, &mut fake),
            "recrawl after case_sensitive flip did not settle (crash={crash_after_commit})"
        );
        let answered = paths(&engine.index, &fake);
        assert!(
            answered
                .iter()
                .any(|p| p.eq_ignore_ascii_case("C:\\Users\\me\\AppData\\Octox\\hit.bak")),
            "Octox\\hit.bak missing after Users\\me flipped case_sensitive (crash={crash_after_commit}): {answered:?}"
        );
    }
}

/// D330's parent-time update must check `Tree::matches_child_path` (`case_of` at each placed
/// ancestor): a non-case ancestor rename (`old -> new`) OR a case-only rename under a
/// `case_sensitive` ancestor (`old -> OLD`) skips D330 so post-rename mtime is never hybridized
/// onto the parent's pre-rename placed path (V5 seed 1100).
#[test]
fn a_d330_parent_time_update_skips_when_an_ancestor_was_renamed() {
    for (new_name, case_sensitive) in [("new", false), ("OLD", true)] {
        let mut fake = small(SourceKind::Journal);
        made(&mut fake, "docs", true, 10);
        if case_sensitive {
            assert!(fake.disk.apply(
                &FsOp::CaseSensitive {
                    unit: 0,
                    path: names_of("docs"),
                    on: true,
                },
                10,
            ));
        }
        made(&mut fake, "docs\\old", true, 10);
        made(&mut fake, "docs\\old\\child", true, 10);
        made(&mut fake, "docs\\old\\child\\a.txt", false, 10);
        let mut engine = engine_on(&mut fake, scope(), 16);
        assert!(
            rested(&mut engine, &mut fake),
            "initial crawl did not settle"
        );
        let rows_before = engine.search().rows(&fake.store).expect("rows");
        let child_before = rows_before
            .iter()
            .find(|r| r.path == "C:\\docs\\old\\child")
            .expect("precondition: C:\\docs\\old\\child answers");
        assert_eq!(child_before.time, 10);

        // Hold `docs` and `docs\old` busy, rename `docs\old` -> `docs\{new_name}`, and mutate
        // inside `child` so `child` gets mtime 200 and is listed while `docs\old` stays
        // `current == true` at its old placed path (`!in_batch`), directly hitting D330.
        assert!(
            fake.disk
                .hold_busy(0, &names_of("docs"), u64::MAX, false)
                .is_some(),
            "hold docs busy"
        );
        assert!(
            fake.disk
                .hold_busy(0, &names_of("docs\\old"), u64::MAX, false)
                .is_some(),
            "hold docs\\old busy"
        );
        assert!(fake.disk.apply(
            &FsOp::Rename {
                unit: 0,
                from: names_of("docs\\old"),
                parent: names_of("docs"),
                name: utf16(new_name),
            },
            100,
        ));
        assert!(fake.disk.apply(
            &FsOp::Create {
                unit: 0,
                parent: names_of(&format!("docs\\{new_name}\\child")),
                name: utf16("b.txt"),
                folder: false,
                kib: 1,
                hidden: false,
                content: Vec::new(),
            },
            200,
        ));

        for _ in 0..8 {
            if engine.wake(&mut fake) == Woke::Idle {
                break;
            }
        }
        // `C:\docs\old\child` must NOT have been hybridized with post-rename mtime 200!
        let rows = engine.search().rows(&fake.store).expect("rows after wake");
        let stale = rows.iter().find(|r| r.path == "C:\\docs\\old\\child");
        assert!(
            stale.is_none_or(|r| r.time == 10),
            "D330 hybridized old path C:\\docs\\old\\child with post-rename mtime (rename={new_name}, cs={case_sensitive}): {stale:?}"
        );

        // Once `docs` frees, settling must answer `C:\docs\{new_name}\child` at mtime 200.
        fake.disk.unit_mut(0).unwrap().busy.clear();
        fake.clock.advance(60_000);
        assert!(rested(&mut engine, &mut fake), "settle after freeing docs");
        let rows_after = engine
            .search()
            .rows(&fake.store)
            .expect("rows after settle");
        let after = rows_after
            .iter()
            .find(|r| r.path == format!("C:\\docs\\{new_name}\\child"))
            .expect("renamed child answers after docs frees");
        assert_eq!(after.time, 200);
    }
}

/// Across a case-only rename (`docs\old -> docs\OLD`) under a case-insensitive `Busy` ancestor
/// (`docs`), `Tree::matches_child_path` agrees with § 5.3 currency (`same_name(false, ...)`), so
/// D330 MUST update `child`'s mtime in `docs\old` so `C:\docs\OLD\child` is not left stale after
/// `docs` un-busies (V5 seed 58).
#[test]
fn a_d330_parent_time_update_runs_across_case_insensitive_ancestor_case_rename() {
    let mut fake = small(SourceKind::Journal);
    made(&mut fake, "docs", true, 10);
    made(&mut fake, "docs\\old", true, 10);
    made(&mut fake, "docs\\old\\child", true, 10);
    made(&mut fake, "docs\\old\\child\\a.txt", false, 10);
    let mut engine = engine_on(&mut fake, scope(), 16);
    assert!(
        rested(&mut engine, &mut fake),
        "initial crawl did not settle"
    );

    // Hold ONLY `docs` (`case_sensitive = false`) busy; leave `docs\old` readable.
    assert!(
        fake.disk
            .hold_busy(0, &names_of("docs"), u64::MAX, false)
            .is_some(),
        "hold docs busy"
    );
    assert!(fake.disk.apply(
        &FsOp::Rename {
            unit: 0,
            from: names_of("docs\\old"),
            parent: names_of("docs"),
            name: utf16("OLD"),
        },
        100,
    ));
    for _ in 0..8 {
        if engine.wake(&mut fake) == Woke::Idle {
            break;
        }
    }
    // Now mutate inside `docs\OLD\child` (bumping `child` to mtime 200 without re-listing `OLD`):
    // D330 must run even though `docs` still spells `old` while `header.path` spells `OLD`.
    assert!(fake.disk.apply(
        &FsOp::Create {
            unit: 0,
            parent: names_of("docs\\OLD\\child"),
            name: utf16("b.txt"),
            folder: false,
            kib: 1,
            hidden: false,
            content: Vec::new(),
        },
        200,
    ));
    for _ in 0..8 {
        if engine.wake(&mut fake) == Woke::Idle {
            break;
        }
    }
    // Un-busy `docs` and settle: `C:\docs\OLD\child` must answer with mtime 200!
    fake.disk.unit_mut(0).unwrap().busy.clear();
    fake.clock.advance(60_000);
    assert!(
        rested(&mut engine, &mut fake),
        "settle after un-busying docs"
    );
    let rows = engine
        .search()
        .rows(&fake.store)
        .expect("rows after settle");
    let child = rows
        .iter()
        .find(|r| r.path == "C:\\docs\\OLD\\child")
        .expect("C:\\docs\\OLD\\child answers after settle");
    assert_eq!(
        child.time, 200,
        "C:\\docs\\OLD\\child stuck at stale mtime after case-insensitive ancestor case-rename"
    );
}

/// Two folders that swapped parent/child roles (forming a 2-cycle `a <-> b` in `tables.pointer`)
/// before both are deleted must not livelock `Engine::parents_of` on `Gone -> parent -> Gone`
/// (V5 seed 1257).
#[test]
fn a_deleted_pointer_cycle_does_not_livelock_parents_of() {
    let mut fake = small(SourceKind::Journal);
    made(&mut fake, "box", true, 10);
    made(&mut fake, "p1", true, 10);
    made(&mut fake, "p1\\p2", true, 10);
    made(&mut fake, "p1\\p2\\leaf.txt", false, 10);
    let mut engine = engine_on(&mut fake, scope(), 16);
    assert!(
        rested(&mut engine, &mut fake),
        "initial crawl did not settle"
    );

    // Hold `p1\p2` busy, move `p2` into `box\p2`, then move `p1` inside `box\p2\p1` and wake so
    // `p1` is listed with `pointer(p1) = p2` while `p2` (busy) still holds `pointer(p2) = p1`.
    assert!(
        fake.disk
            .hold_busy(0, &names_of("p1\\p2"), u64::MAX, false)
            .is_some(),
        "hold p1\\p2 busy"
    );
    assert!(fake.disk.apply(
        &FsOp::Rename {
            unit: 0,
            from: names_of("p1\\p2"),
            parent: names_of("box"),
            name: utf16("p2"),
        },
        20,
    ));
    assert!(fake.disk.apply(
        &FsOp::Rename {
            unit: 0,
            from: names_of("p1"),
            parent: names_of("box\\p2"),
            name: utf16("p1"),
        },
        21,
    ));
    for _ in 0..8 {
        if engine.wake(&mut fake) == Woke::Idle {
            break;
        }
    }

    // Delete `box` (removing both `p2` and `p1`) and un-busy `p2`; waking must settle instead of
    // bouncing `p1 <-> p2` forever in `parents_of`.
    fake.disk.unit_mut(0).unwrap().busy.clear();
    assert!(fake.disk.apply(
        &FsOp::Delete {
            unit: 0,
            path: names_of("box"),
        },
        30,
    ));
    fake.clock.advance(60_000);
    assert!(
        rested_in(&mut engine, &mut fake, 64),
        "engine livelocked on deleted pointer cycle p1 <-> p2"
    );
    let answered = paths(&engine.index, &fake);
    assert!(
        !answered
            .iter()
            .any(|p| p.starts_with("C:\\box") || p.starts_with("C:\\p1")),
        "deleted cycle folders still answering: {answered:?}"
    );
}

/// When a folder moves out of a `Busy` parent (`downloads`) into a named root (`excl\sub`) and
/// is listed there (`stamp > downloads.stamp`), removing that named root makes the moved folder
/// unplaced (`tree.place_of == None`). Neither Step 4 (base entry after rebuild) nor Step 5
/// (record/overlay entry) may resurrect the stale `C:\downloads\moved` entry (V5 seed 2015).
#[test]
fn a_moved_folder_made_unplaced_does_not_resurrect_at_its_old_parent() {
    let has_row = |engine: &Engine, fake: &Fake, want: &str| {
        engine
            .search()
            .rows(&fake.store)
            .expect("rows")
            .iter()
            .any(|row| row.path == want)
    };
    for with_rebuild in [false, true] {
        let mut fake = small(SourceKind::Journal);
        made(&mut fake, "downloads", true, 10);
        made(&mut fake, "downloads\\moved", true, 10);
        made(&mut fake, "downloads\\moved\\a.txt", false, 10);
        made(&mut fake, "excl", true, 10);
        made(&mut fake, "excl\\sub", true, 10);
        let mut sc = Scope {
            roots: vec!["C:\\".into(), "C:\\excl\\sub".into()],
            excluded: vec!["C:\\excl".into()],
            ..scope()
        };
        let mut engine = engine_on(&mut fake, sc.clone(), 16);
        assert!(
            rested(&mut engine, &mut fake),
            "initial crawl did not settle"
        );
        if with_rebuild {
            engine.index.start(true);
            assert!(rested(&mut engine, &mut fake), "rebuild did not settle");
        }
        assert!(
            has_row(&engine, &fake, "C:\\downloads\\moved"),
            "precondition: C:\\downloads\\moved answers (rebuild={with_rebuild})"
        );

        // Hold `downloads` busy, move `downloads\moved` into `excl\sub\moved`, and wake so
        // `moved` is listed at its new parent (`stamp > downloads.stamp`) and disappears from
        // `downloads`.
        assert!(
            fake.disk
                .hold_busy(0, &names_of("downloads"), u64::MAX, false)
                .is_some(),
            "hold downloads busy"
        );
        assert!(fake.disk.apply(
            &FsOp::Rename {
                unit: 0,
                from: names_of("downloads\\moved"),
                parent: names_of("excl\\sub"),
                name: utf16("moved"),
            },
            20,
        ));
        for _ in 0..8 {
            if engine.wake(&mut fake) == Woke::Idle {
                break;
            }
        }
        assert!(
            !has_row(&engine, &fake, "C:\\downloads\\moved"),
            "precondition: C:\\downloads\\moved must be gone once placed under excl\\sub"
        );

        // Remove named root `C:\excl\sub` (making `moved` unplaced) and reopen while `downloads`
        // is still busy: `C:\downloads\moved` must NOT resurrect!
        sc.roots.retain(|r| r != "C:\\excl\\sub");
        engine
            .apply_scope(&mut fake, sc.clone(), Inputs::default().filters)
            .expect("apply_scope remove root");
        assert!(
            !has_row(&engine, &fake, "C:\\downloads\\moved"),
            "C:\\downloads\\moved resurrected after RootRemove (rebuild={with_rebuild})"
        );
        drop(engine);
        fake.store.stop(StopKind::PowerLoss);
        fake.store.reopen();
        fake.process_ended();
        let reopened = engine_on(&mut fake, sc, 16);
        assert!(
            !has_row(&reopened, &fake, "C:\\downloads\\moved"),
            "C:\\downloads\\moved resurrected on reopen (rebuild={with_rebuild})"
        );
    }
}

/// Moving a listed folder out of a `Busy` parent into an excluded (`Shut`) folder writes a
/// header-only `Outcome::Unlisted` record carrying the folder's new `(parent, name)` and newer
/// `stamp`. Neither Step 4 (base entry) nor Step 5 (overlay entry) may ignore that
/// `Outcome::Unlisted` header and resurrect the stale old-parent entry (V5 seed 158).
#[test]
fn a_moved_folder_relisted_unlisted_does_not_resurrect_at_its_old_parent() {
    let has_row = |engine: &Engine, fake: &Fake, want: &str| {
        engine
            .search()
            .rows(&fake.store)
            .expect("rows")
            .iter()
            .any(|row| row.path == want)
    };
    for with_rebuild in [false, true] {
        let mut fake = small(SourceKind::Journal);
        made(&mut fake, "downloads", true, 10);
        made(&mut fake, "downloads\\moved", true, 10);
        made(&mut fake, "downloads\\moved\\a.txt", false, 10);
        made(&mut fake, "excl", true, 10);
        let sc = Scope {
            roots: vec!["C:\\".into()],
            excluded: vec!["C:\\excl".into()],
            ..scope()
        };
        let mut engine = engine_on(&mut fake, sc.clone(), 16);
        assert!(
            rested(&mut engine, &mut fake),
            "initial crawl did not settle"
        );
        if with_rebuild {
            engine.index.start(true);
            assert!(rested(&mut engine, &mut fake), "rebuild did not settle");
        }
        assert!(
            has_row(&engine, &fake, "C:\\downloads\\moved"),
            "precondition: C:\\downloads\\moved answers (rebuild={with_rebuild})"
        );

        // Hold `downloads` busy and move `downloads\moved` into excluded `excl\moved`. Waking
        // lists `moved` at `excl\moved`, which walks to `Shut` and records a header-only
        // `Outcome::Unlisted` listing with `parent = excl` and `stamp > downloads.stamp`.
        assert!(
            fake.disk
                .hold_busy(0, &names_of("downloads"), u64::MAX, false)
                .is_some(),
            "hold downloads busy"
        );
        assert!(fake.disk.apply(
            &FsOp::Rename {
                unit: 0,
                from: names_of("downloads\\moved"),
                parent: names_of("excl"),
                name: utf16("moved"),
            },
            20,
        ));
        // Touch a child inside `moved` so `Look::asks` asks `moved` directly (its USN record's
        // `parent` is `moved`, which is still placed under `Busy` `downloads`). Listing `moved`
        // finds it at `excl\moved` (`Shut`) and writes a header-only `Outcome::Unlisted` record.
        assert!(fake.disk.apply(
            &FsOp::Touch {
                unit: 0,
                path: names_of("excl\\moved\\a.txt"),
            },
            21,
        ));
        for _ in 0..8 {
            if engine.wake(&mut fake) == Woke::Idle {
                break;
            }
        }
        assert!(
            !has_row(&engine, &fake, "C:\\downloads\\moved"),
            "C:\\downloads\\moved must stay suppressed after Outcome::Unlisted (rebuild={with_rebuild})"
        );

        drop(engine);
        fake.store.stop(StopKind::Kill);
        fake.store.reopen();
        fake.process_ended();
        let reopened = engine_on(&mut fake, sc, 16);
        assert!(
            !has_row(&reopened, &fake, "C:\\downloads\\moved"),
            "C:\\downloads\\moved resurrected on Kill reopen after Outcome::Unlisted (rebuild={with_rebuild})"
        );
    }
}

/// Moving a base-baked `Kind::Partial` placeholder folder out, listing it at its temporary parent
/// (`stamp > floor`), moving it back into its base parent and settling, then running a list
/// rewrite and reopening after `Kill` must not let the unplaced `Unlisted` marker's stamp stay
/// above `floor` and suppress the returned base entry (V5 seed 940).
#[test]
fn a_rewrite_and_reopen_keep_a_returned_placeholder_entry() {
    let has_row = |engine: &Engine, fake: &Fake, want: &str| {
        engine
            .search()
            .rows(&fake.store)
            .expect("rows")
            .iter()
            .any(|row| row.path == want)
    };
    let mut fake = small(SourceKind::Journal);
    made(&mut fake, "parent", true, 10);
    made(&mut fake, "parent\\p", true, 10);
    made(&mut fake, "other", true, 10);
    assert!(fake.disk.apply(
        &FsOp::Recall {
            unit: 0,
            path: names_of("parent\\p"),
            on: true,
        },
        10,
    ));
    let sc = scope();
    let mut engine = engine_on(&mut fake, sc.clone(), 16);
    assert!(
        rested(&mut engine, &mut fake),
        "initial crawl did not settle"
    );
    engine.index.start(true);
    assert!(rested(&mut engine, &mut fake), "rebuild did not settle");
    assert!(
        has_row(&engine, &fake, "C:\\parent\\p"),
        "precondition: C:\\parent\\p must answer after rebuild"
    );

    // Move `p` to `other\p`, hydrate so it gets listed there (`stamp > floor`), dehydrate it back
    // to `Partial`, then move it back to `parent\p` and settle so `parent` equals its base again.
    assert!(fake.disk.apply(
        &FsOp::Rename {
            unit: 0,
            from: names_of("parent\\p"),
            parent: names_of("other"),
            name: utf16("p"),
        },
        20,
    ));
    assert!(fake.disk.apply(
        &FsOp::Recall {
            unit: 0,
            path: names_of("other\\p"),
            on: false,
        },
        21,
    ));
    assert!(
        rested(&mut engine, &mut fake),
        "move to other did not settle"
    );
    assert!(fake.disk.apply(
        &FsOp::Recall {
            unit: 0,
            path: names_of("other\\p"),
            on: true,
        },
        22,
    ));
    assert!(fake.disk.apply(
        &FsOp::Rename {
            unit: 0,
            from: names_of("other\\p"),
            parent: names_of("parent"),
            name: utf16("p"),
        },
        23,
    ));
    assert!(
        rested(&mut engine, &mut fake),
        "return to parent did not settle"
    );
    assert!(
        has_row(&engine, &fake, "C:\\parent\\p"),
        "precondition: C:\\parent\\p must answer after return"
    );

    // Rewrite compacts base-equal `parent` down to `floor`; `Kill` wipes non-durable `t-stamps`.
    engine.index.start(false);
    assert!(rested(&mut engine, &mut fake), "rewrite did not settle");
    drop(engine);
    fake.store.stop(StopKind::Kill);
    fake.store.reopen();
    fake.process_ended();
    let reopened = engine_on(&mut fake, sc, 16);
    assert!(
        has_row(&reopened, &fake, "C:\\parent\\p"),
        "C:\\parent\\p was suppressed after rewrite + Kill reopen"
    );
}

/// When a placed `Kind::Link` folder moves from a stale (`Busy`) base holder `src` into a current
/// folder `dst`, a rebuild strips `lnk` out of `dst` in `new_base` because `tree.place_of` still
/// points at `src`. `Index::switch` must carry `dst`'s stripped `lnk` entry in the tail so that
/// once `src` un-busies and drops `lnk`, `C:\dst\lnk` still answers at rest and after reopen
/// (V5 seed 2334).
#[test]
fn a_rebuild_keeps_a_placed_child_stripped_from_a_newer_holder() {
    let has_row = |engine: &Engine, fake: &Fake, want: &str| {
        engine
            .search()
            .rows(&fake.store)
            .expect("rows")
            .iter()
            .any(|row| row.path == want)
    };
    let mut fake = small(SourceKind::Journal);
    made(&mut fake, "src", true, 10);
    made(&mut fake, "src\\lnk", true, 10);
    made(&mut fake, "dst", true, 10);
    assert!(fake.disk.apply(
        &FsOp::Reparse {
            unit: 0,
            path: names_of("src\\lnk"),
            on: true,
        },
        10,
    ));
    let mut sc = scope();
    sc.roots.push("C:\\src\\lnk".into());
    let mut engine = engine_on(&mut fake, sc.clone(), 16);
    assert!(
        rested(&mut engine, &mut fake),
        "initial crawl did not settle"
    );
    engine.index.start(true);
    assert!(
        rested(&mut engine, &mut fake),
        "initial rebuild did not settle"
    );
    assert!(
        has_row(&engine, &fake, "C:\\src\\lnk"),
        "precondition: C:\\src\\lnk must answer after initial rebuild"
    );

    // Hold `src` busy, move `src\lnk` into `dst\lnk`, and wake so `dst` lists `lnk` while `src`
    // remains stale and `base` still places `lnk` under `src`.
    assert!(
        fake.disk
            .hold_busy(0, &names_of("src"), u64::MAX, false)
            .is_some(),
        "hold src busy"
    );
    assert!(fake.disk.apply(
        &FsOp::Rename {
            unit: 0,
            from: names_of("src\\lnk"),
            parent: names_of("dst"),
            name: utf16("lnk"),
        },
        20,
    ));
    assert!(rested(&mut engine, &mut fake), "dst listing did not settle");

    // Run a full rebuild + switch while `src` is still busy: `LiveTree::live` strips `lnk` out of
    // `dst` in `new_base`, and `Index::switch` must preserve `lnk` in `dst`'s tail.
    engine.index.start(true);
    assert!(
        rested_in(&mut engine, &mut fake, 128),
        "rebuild while src busy did not settle"
    );
    assert!(
        engine.index.job().is_none(),
        "rebuild did not complete its switch"
    );

    // Un-busy `src`, nudge it so it re-lists and drops `lnk`, and settle: `C:\dst\lnk` must answer
    // at quiet rest and survive a `Kill` reopen.
    fake.disk.unit_mut(0).expect("unit 0").busy.clear();
    made(&mut fake, "src\\poke.txt", false, 30);
    assert!(rested(&mut engine, &mut fake), "un-busy src did not settle");
    assert!(
        has_row(&engine, &fake, "C:\\dst\\lnk"),
        "C:\\dst\\lnk was lost after rebuild + src relist"
    );
    drop(engine);
    fake.store.stop(StopKind::Kill);
    fake.store.reopen();
    fake.process_ended();
    let reopened = engine_on(&mut fake, sc, 16);
    assert!(
        has_row(&reopened, &fake, "C:\\dst\\lnk"),
        "C:\\dst\\lnk was lost on Kill reopen"
    );
}

/// Writing through a hard link inside a newly added named root whose folder was previously
/// excluded and never listed (`pointer(sub) == None`) before the index crawls the new root's
/// way must still ask `io.links` so the other hard-linked name updates its size (V5 seed 2709).
#[test]
fn a_write_through_a_newly_rooted_unknown_folder_updates_its_hard_link() {
    let kib_of = |engine: &Engine, fake: &Fake, want: &str| {
        engine
            .search()
            .rows(&fake.store)
            .expect("rows")
            .iter()
            .find(|row| row.path == want)
            .map(|row| row.kib)
    };
    let mut fake = small(SourceKind::Journal);
    made(&mut fake, "excl", true, 10);
    made(&mut fake, "excl\\sub", true, 10);
    assert!(fake.disk.apply(
        &FsOp::Create {
            unit: 0,
            parent: Vec::new(),
            name: utf16("b.txt"),
            folder: false,
            kib: 10,
            hidden: false,
            content: Vec::new(),
        },
        10,
    ));
    assert!(fake.disk.apply(
        &FsOp::Link {
            unit: 0,
            from: names_of("b.txt"),
            parent: names_of("excl\\sub"),
            name: utf16("a.txt"),
        },
        10,
    ));
    let mut sc = Scope {
        roots: vec!["C:\\".into()],
        excluded: vec!["C:\\excl".into()],
        ..scope()
    };
    let mut engine = engine_on(&mut fake, sc.clone(), 16);
    assert!(
        rested(&mut engine, &mut fake),
        "initial crawl did not settle"
    );
    assert_eq!(
        kib_of(&engine, &fake, "C:\\b.txt"),
        Some(10),
        "precondition: C:\\b.txt starts at kib=10"
    );

    // Admit `C:\excl\sub` as a named root (creating a way debt on `C:\excl`), and BEFORE waking
    // the index to crawl `excl`, write `kib = 99` through `C:\excl\sub\a.txt`.
    sc.roots.push("C:\\excl\\sub".into());
    engine
        .apply_scope(&mut fake, sc, Inputs::default().filters)
        .expect("apply_scope add root");
    assert!(fake.disk.apply(
        &FsOp::Write {
            unit: 0,
            path: names_of("excl\\sub\\a.txt"),
            kib: 99,
        },
        20,
    ));
    assert!(
        rested(&mut engine, &mut fake),
        "wake after write did not settle"
    );
    assert_eq!(
        kib_of(&engine, &fake, "C:\\b.txt"),
        Some(99),
        "C:\\b.txt stayed stale after writing through newly rooted unknown folder"
    );
}

/// On a `SourceKind::Watch` unit, when a `Modified` record arrives naming a child by its 8.3
/// short alias while its parent is `Busy`, `crawl::chunk` must defer both parent and alias child
/// to `busy_paths` instead of calling `io.list` on the unexpanded alias and discarding it as
/// `Gone` (V5 seed 2824).
#[test]
fn an_83_alias_watch_record_defers_when_its_parent_is_busy() {
    let mut fake = small(SourceKind::Watch);
    made(&mut fake, "parent", true, 10);
    made(&mut fake, "parent\\_.AO~879.bak", true, 10);
    made(&mut fake, "parent\\_.AO~879.bak\\child.txt", false, 10);
    assert!(fake.disk.apply(
        &FsOp::Refused {
            unit: 0,
            path: names_of("parent\\_.AO~879.bak"),
            on: true,
            record: false,
        },
        10,
    ));
    let mut engine = engine_on(&mut fake, scope(), 16);
    assert!(
        rested(&mut engine, &mut fake),
        "initial crawl did not settle"
    );
    assert!(
        !paths(&engine.index, &fake).contains(&"C:\\parent\\_.AO~879.bak\\child.txt".to_string()),
        "precondition: child.txt must be hidden while _.AO~879.bak is Refused"
    );

    let alias = fake
        .disk
        .node(0, &names_of("parent\\_.AO~879.bak"))
        .expect("target folder")
        .short
        .clone()
        .expect("8.3 short alias for _.AO~879.bak");
    assert!(
        alias.contains(&u16::from(b'~')),
        "expected an 8.3 alias containing ~"
    );

    // Hold `parent` busy, clear `Refused` on `_.AO~879.bak`, and emit a Watch `Modified` record
    // naming the 8.3 alias. The wake while `parent` is busy must defer instead of dropping `Gone`.
    assert!(
        fake.disk
            .hold_busy(0, &names_of("parent"), u64::MAX, false)
            .is_some(),
        "hold parent busy"
    );
    assert!(fake.disk.apply(
        &FsOp::Refused {
            unit: 0,
            path: names_of("parent\\_.AO~879.bak"),
            on: false,
            record: false,
        },
        20,
    ));
    let mut alias_path = names_of("parent");
    alias_path.push(alias);
    fake.disk.unit_mut(0).expect("unit 0").watch.push(
        alias_path,
        flashrail_index::platform::fake::watch::WatchAction::Modified,
        true,
    );
    assert_eq!(engine.wake(&mut fake), Woke::Worked);

    // Un-busy `parent` and settle: the deferred alias expands and `child.txt` answers.
    fake.disk.unit_mut(0).expect("unit 0").busy.clear();
    assert!(
        rested(&mut engine, &mut fake),
        "un-busy wake did not settle"
    );
    assert!(
        paths(&engine.index, &fake).contains(&"C:\\parent\\_.AO~879.bak\\child.txt".to_string()),
        "C:\\parent\\_.AO~879.bak\\child.txt was lost after busy parent deferred 8.3 alias"
    );
}

/// Under a `case_sensitive = true` parent on a `SourceKind::Watch` unit, when sibling `SUB`
/// returns `Busy` while sibling `sub` returns `Gone`, a real child name `sub\b~child` containing
/// `~` must not fold-match `SUB` and push the `Gone` spelling `sub` into `out.busy_paths`, which
/// would livelock `Engine::wake` (V5 seed 14).
#[test]
fn a_gone_case_sensitive_sibling_with_a_tilde_child_does_not_livelock_busy_paths() {
    let mut fake = small(SourceKind::Watch);
    made(&mut fake, "dir", true, 10);
    assert!(fake.disk.apply(
        &FsOp::CaseSensitive {
            unit: 0,
            path: names_of("dir"),
            on: true,
        },
        10,
    ));
    made(&mut fake, "dir\\sub", true, 10);
    made(&mut fake, "dir\\sub\\b~child", true, 10);
    made(&mut fake, "dir\\sub\\b~child\\x.txt", false, 10);
    made(&mut fake, "dir\\SUB", true, 10);
    made(&mut fake, "dir\\SUB\\keep.txt", false, 10);
    let mut engine = engine_on(&mut fake, scope(), 16);
    assert!(
        rested(&mut engine, &mut fake),
        "initial crawl did not settle"
    );
    let got = paths(&engine.index, &fake);
    assert!(got.contains(&"C:\\dir\\sub\\b~child\\x.txt".to_string()));
    assert!(got.contains(&"C:\\dir\\SUB\\keep.txt".to_string()));

    // Hold `dir\SUB` busy, delete `dir\sub\b~child\x.txt`, `dir\sub\b~child`, and `dir\sub`,
    // and emit Watch records touching `dir\SUB`, `dir\sub`, and `dir\sub\b~child`.
    assert!(
        fake.disk
            .hold_busy(0, &names_of("dir\\SUB"), u64::MAX, false)
            .is_some(),
        "hold dir\\SUB busy"
    );
    for gone in ["dir\\sub\\b~child\\x.txt", "dir\\sub\\b~child", "dir\\sub"] {
        assert!(fake.disk.apply(
            &FsOp::Delete {
                unit: 0,
                path: names_of(gone),
            },
            20,
        ));
    }
    let watch = &mut fake.disk.unit_mut(0).expect("unit 0").watch;
    watch.push(
        names_of("dir\\SUB\\keep.txt"),
        flashrail_index::platform::fake::watch::WatchAction::Modified,
        false,
    );
    watch.push(
        names_of("dir\\sub"),
        flashrail_index::platform::fake::watch::WatchAction::Modified,
        true,
    );
    watch.push(
        names_of("dir\\sub\\b~child"),
        flashrail_index::platform::fake::watch::WatchAction::Modified,
        true,
    );

    // Must settle cleanly while `dir\SUB` is still busy (no livelock on `dir\sub`).
    assert!(
        rested_in(&mut engine, &mut fake, 64),
        "livelocked in busy_paths while dir\\SUB was busy"
    );

    // Once `dir\SUB` un-busies, quiet rest matches disk.
    fake.disk.unit_mut(0).expect("unit 0").busy.clear();
    assert!(
        rested(&mut engine, &mut fake),
        "un-busy wake did not settle"
    );
    let got = paths(&engine.index, &fake);
    assert!(
        got.contains(&"C:\\dir\\SUB\\keep.txt".to_string()),
        "C:\\dir\\SUB\\keep.txt must still answer"
    );
    assert!(
        !got.contains(&"C:\\dir\\sub\\b~child\\x.txt".to_string()),
        "deleted C:\\dir\\sub\\b~child\\x.txt must not answer"
    );
}

/// When an unplaced folder's own strictly newer listing disproves its stale `(parent, old_name)`
/// entry while `parent` is `Busy`, a full rebuild + `switch` must also drop `old_name` from
/// `new_base` instead of baking it in and resurrecting it after a `PowerLoss` reopen (V5 seed
/// 4525).
#[test]
fn a_rebuild_drops_an_unplaced_entry_disproven_by_its_newer_listing() {
    let has_row = |engine: &Engine, fake: &Fake, want: &str| {
        engine
            .search()
            .rows(&fake.store)
            .expect("rows")
            .iter()
            .any(|row| row.path == want)
    };
    let mut fake = small(SourceKind::Journal);
    made(&mut fake, "parent", true, 10);
    made(&mut fake, "parent\\old_name", true, 10);
    made(&mut fake, "parent\\old_name\\a.txt", false, 10);
    made(&mut fake, "excl", true, 10);
    let sc = Scope {
        roots: vec!["C:\\".into()],
        excluded: vec!["C:\\excl".into()],
        ..scope()
    };
    let mut engine = engine_on(&mut fake, sc.clone(), 16);
    assert!(
        rested(&mut engine, &mut fake),
        "initial crawl did not settle"
    );
    assert!(
        has_row(&engine, &fake, "C:\\parent\\old_name"),
        "precondition: C:\\parent\\old_name must answer"
    );

    // Hold `parent` busy, move `old_name` into excluded `excl\new_name`, and touch its child so
    // `old_name` is listed at `excl\new_name` (`Shut` -> `Outcome::Unlisted` with newer stamp),
    // making it unplaced and disproven at `parent\old_name`.
    assert!(
        fake.disk
            .hold_busy(0, &names_of("parent"), u64::MAX, false)
            .is_some(),
        "hold parent busy"
    );
    assert!(fake.disk.apply(
        &FsOp::Rename {
            unit: 0,
            from: names_of("parent\\old_name"),
            parent: names_of("excl"),
            name: utf16("new_name"),
        },
        20,
    ));
    assert!(fake.disk.apply(
        &FsOp::Touch {
            unit: 0,
            path: names_of("excl\\new_name\\a.txt"),
        },
        21,
    ));
    assert!(
        rested_in(&mut engine, &mut fake, 64),
        "wake after move did not settle"
    );
    assert!(
        !has_row(&engine, &fake, "C:\\parent\\old_name"),
        "precondition: C:\\parent\\old_name must be suppressed before rebuild"
    );

    // Run a full rebuild + switch while `parent` is still busy: `LiveTree::live` must NOT bake
    // the disproven `old_name` entry into `new_base`.
    engine.index.start(true);
    assert!(
        rested_in(&mut engine, &mut fake, 128),
        "rebuild while parent busy did not settle"
    );
    assert!(
        engine.index.job().is_none(),
        "rebuild did not complete its switch"
    );
    assert!(
        !has_row(&engine, &fake, "C:\\parent\\old_name"),
        "C:\\parent\\old_name resurrected right after rebuild switch"
    );

    drop(engine);
    fake.store.stop(StopKind::PowerLoss);
    fake.store.reopen();
    fake.process_ended();
    let reopened = engine_on(&mut fake, sc, 16);
    assert!(
        !has_row(&reopened, &fake, "C:\\parent\\old_name"),
        "C:\\parent\\old_name resurrected on PowerLoss reopen after rebuild"
    );
}

/// Writing through a hard link inside a folder that previously lived under a current parent,
/// moved into an excluded folder (leaving a stale disproven pre-move pointer), and is now being
/// rediscovered as excludes relax must still ask `io.links` so the other hard-linked name updates
/// its `kib` and `time` at quiet rest (V5 seed 5974).
#[test]
fn a_write_through_a_moved_unplaced_folder_updates_its_hard_link() {
    let row_of = |engine: &Engine, fake: &Fake, want: &str| {
        engine
            .search()
            .rows(&fake.store)
            .expect("rows")
            .iter()
            .find(|row| row.path == want)
            .map(|row| (row.kib, row.time))
    };
    let mut fake = small(SourceKind::Journal);
    made(&mut fake, "Users", true, 10);
    made(&mut fake, "Users\\me", true, 10);
    made(&mut fake, "Users\\me\\Private", true, 10);
    made(&mut fake, "Users\\me\\Hidden", true, 10);
    assert!(fake.disk.apply(
        &FsOp::Create {
            unit: 0,
            parent: Vec::new(),
            name: utf16("draft.md"),
            folder: false,
            kib: 4749,
            hidden: false,
            content: Vec::new(),
        },
        10,
    ));
    assert!(fake.disk.apply(
        &FsOp::Link {
            unit: 0,
            from: names_of("draft.md"),
            parent: names_of("Users\\me\\Private"),
            name: utf16("afk-2.bak"),
        },
        10,
    ));
    let mut sc = Scope {
        roots: vec!["C:\\".into()],
        excluded: vec!["C:\\Users\\me\\Hidden".into()],
        ..scope()
    };
    let mut engine = engine_on(&mut fake, sc.clone(), 16);
    assert!(
        rested(&mut engine, &mut fake),
        "initial crawl did not settle"
    );
    assert_eq!(
        row_of(&engine, &fake, "C:\\draft.md"),
        Some((4749, 10)),
        "precondition: C:\\draft.md starts at kib=4749, time=10"
    );

    // Move `Private` into excluded `Hidden\Private` and settle so `Users\me` re-lists without
    // `Private`, leaving `Private` unplaced with a stale disproven pointer to `Users\me`.
    assert!(fake.disk.apply(
        &FsOp::Rename {
            unit: 0,
            from: names_of("Users\\me\\Private"),
            parent: names_of("Users\\me\\Hidden"),
            name: utf16("Private"),
        },
        20,
    ));
    assert!(
        rested(&mut engine, &mut fake),
        "move into excluded Hidden did not settle"
    );

    // Relax excludes on `Hidden` and, before waking, write `kib = 1456` at `time = 30` through
    // `Users\me\Hidden\Private\afk-2.bak`.
    sc.excluded.clear();
    engine
        .apply_scope(&mut fake, sc, Inputs::default().filters)
        .expect("apply_scope relax");
    assert!(fake.disk.apply(
        &FsOp::Write {
            unit: 0,
            path: names_of("Users\\me\\Hidden\\Private\\afk-2.bak"),
            kib: 1456,
        },
        30,
    ));
    assert!(
        rested(&mut engine, &mut fake),
        "wake after relax and write did not settle"
    );
    assert_eq!(
        row_of(&engine, &fake, "C:\\draft.md"),
        Some((1456, 30)),
        "C:\\draft.md stayed stale after writing through moved unplaced folder"
    );
}

/// When a `Partial` parent folder flips `case_sensitive: true -> false` in an earlier listing of
/// the same chunk, a Wake-queued `Link` child (`carried = None`) calling `Index::way_of` must see
/// that parent's updated `case_sensitive` flag via `&out.listings` so it probes its named-root
/// child instead of committing `entries = []` as `Role::Way, current: true` (V5 seed 7513).
#[test]
fn a_way_probe_in_the_same_chunk_sees_its_parent_s_updated_case_flag() {
    let mut fake = small(SourceKind::Journal);
    made(&mut fake, "Parent", true, 10);
    made(&mut fake, "Parent\\Sub", true, 10);
    made(&mut fake, "Parent\\Sub\\Root", true, 10);
    made(&mut fake, "Parent\\Sub\\Root\\file.txt", false, 10);
    assert!(fake.disk.apply(
        &FsOp::CaseSensitive {
            unit: 0,
            path: names_of("Parent"),
            on: true,
        },
        10,
    ));
    assert!(fake.disk.apply(
        &FsOp::Recall {
            unit: 0,
            path: names_of("Parent"),
            on: true,
        },
        10,
    ));
    assert!(fake.disk.apply(
        &FsOp::Reparse {
            unit: 0,
            path: names_of("Parent\\Sub"),
            on: true,
        },
        10,
    ));
    let sc = Scope {
        roots: vec!["C:\\".into(), "C:\\Parent\\Sub\\Root".into()],
        excluded: vec!["C:\\Parent".into()],
        ..scope()
    };
    let mut engine = engine_on(&mut fake, sc, 16);
    assert!(
        rested(&mut engine, &mut fake),
        "initial crawl did not settle"
    );
    assert!(
        paths(&engine.index, &fake)
            .iter()
            .any(|p| p.eq_ignore_ascii_case("C:\\Parent\\Sub\\Root\\file.txt")),
        "precondition: C:\\Parent\\Sub\\Root\\file.txt must answer"
    );

    // Flip `Parent`'s `case_sensitive` flag to `false` and case-rename `Sub -> sub` in one burst
    // so both `Parent` (`Partial`, lists empty -> `carried = None` for `sub`) and `sub` (`Link`)
    // list in the same chunk.
    assert!(fake.disk.apply(
        &FsOp::CaseSensitive {
            unit: 0,
            path: names_of("Parent"),
            on: false,
        },
        20,
    ));
    assert!(fake.disk.apply(
        &FsOp::Rename {
            unit: 0,
            from: names_of("Parent\\Sub"),
            parent: names_of("Parent"),
            name: utf16("sub"),
        },
        21,
    ));
    assert!(
        rested(&mut engine, &mut fake),
        "wake after case flag flip and case rename did not settle"
    );
    assert!(
        paths(&engine.index, &fake)
            .iter()
            .any(|p| p.eq_ignore_ascii_case("C:\\Parent\\Sub\\Root\\file.txt")),
        "C:\\Parent\\Sub\\Root\\file.txt was lost because way_of ignored out.listings"
    );
}

/// `\G\.ignore` (`*.tmp`) and `\G\H\I\a.tmp`: keys 1 (the root), 2 (G), 3 (H) and 4 (I).
fn ignored_tree() -> Fake {
    let mut ignore = leaf(".ignore");
    ignore.content = b"*.tmp\n".to_vec();
    let tree = dir(
        "",
        1,
        vec![dir(
            "G",
            2,
            vec![ignore, dir("H", 3, vec![dir("I", 4, vec![leaf("a.tmp")])])],
        )],
    );
    let mut fake = Fake::new(1);
    fake.disk.add_unit(0, "C:", SourceKind::Journal, tree);
    fake
}

/// A rule file changed lists its folder deep (C5a's P14), and that deep listing survives a stop:
/// the folder stays a pending deep key in each `COMMIT` until the unit's deep queue empties, is
/// listed deep again at the next open, and is kept there until its subtree is listed (D329 item
/// 3). Chunks of one folder cut the listing short.
#[test]
fn a_rule_change_s_deep_listing_survives_a_stop() {
    let mut fake = ignored_tree();
    let mut engine = engine_on(&mut fake, scope(), 1);
    assert!(
        rested(&mut engine, &mut fake),
        "the first crawl did not settle"
    );
    let file = "C:\\G\\H\\I\\a.tmp".to_string();
    assert!(
        !paths(&engine.index, &fake).contains(&file),
        "the ignore did not hold at the start"
    );
    let emptied = FsOp::Content {
        unit: 0,
        path: names_of("G\\.ignore"),
        content: Vec::new(),
    };
    assert!(fake.disk.apply(&emptied, 10));
    assert_eq!(engine.wake(&mut fake), Woke::Worked);
    assert_eq!(
        engine.index.kept(0).expect("a unit").pending,
        [(2, true)],
        "a rule change's deep listing was not kept in its COMMIT"
    );
    let mut engine = reopened(&mut fake, engine, 1);
    assert_eq!(engine.wake(&mut fake), Woke::Worked);
    assert_eq!(
        engine.index.kept(0).expect("a unit").pending,
        [(2, true)],
        "a deep listing resumed at open was not kept until it ended"
    );
    assert!(
        rested(&mut engine, &mut fake),
        "the resumed deep listing did not settle"
    );
    assert!(
        paths(&engine.index, &fake).contains(&file),
        "a rule change's deep listing did not survive a stop"
    );
    assert!(
        engine.index.kept(0).expect("a unit").pending.is_empty(),
        "a finished deep listing stayed in the COMMIT"
    );
}

/// A `pending` `deep = true` retry freed after a `Compare` crawl (e.g. a busy folder during a
/// `Skip { Hidden }` flip) must keep its root key durable in `COMMIT.pending` across a
/// `PowerLoss` between Chunk 1 and Chunk 2 so children left in `crawl.deep` are not permanently
/// dropped after reopen (V5 seed 204).
#[test]
fn a_busy_deep_retry_survives_a_power_loss_mid_chunk() {
    let mut fake = small(SourceKind::Journal);
    made(&mut fake, "A\\sub", true, 1);
    made(&mut fake, "A\\sub\\.gitignore", false, 1);
    let a_key = fake.disk.node(0, &names_of("A")).expect("A on disk").key;
    let hidden_off = Inputs {
        filters: Filters {
            skips: Skips {
                hidden: false,
                ..Skips::default()
            },
            ..Filters::default()
        },
        ..Inputs::default()
    };
    let bounds = Bounds {
        growth: 4096,
        chunk_folders: 1,
        ..Bounds::FULL
    };
    let mut engine = Engine::open(&mut fake, 1, scope(), hidden_off, bounds).expect("open");
    assert!(
        rested(&mut engine, &mut fake),
        "initial crawl did not settle"
    );
    let dot = "C:\\A\\sub\\.gitignore".to_string();
    assert!(
        paths(&engine.index, &fake).contains(&dot),
        "precondition: .gitignore must answer while skips.hidden is false"
    );
    // Hold `C:\A` busy while `Skip { Hidden: true }` runs `Compare` so `A` lands in `pending`
    // (`deep = true`) and `Compare` finishes under `skips.hidden = true`.
    assert!(
        fake.disk
            .hold_busy(0, &names_of("A"), u64::MAX, false)
            .is_some(),
        "C:\\A was not held busy"
    );
    engine
        .apply_scope(&mut fake, scope(), Inputs::default().filters)
        .expect("apply_scope");
    assert!(
        rested(&mut engine, &mut fake),
        "compare with busy A did not settle"
    );
    assert_eq!(
        engine.index.kept(0).expect("kept").pending,
        [(a_key as u64, true)],
        "busy A should be durable as pending deep = true"
    );
    // Reopen while A is still busy, then trigger a wake on B so `deep_owed` clears while A stays
    // in `pending` (matching Seed 204 step 103).
    drop(engine);
    fake.store.stop(StopKind::Kill);
    fake.store.reopen();
    fake.process_ended();
    let mut engine =
        Engine::open(&mut fake, 1, scope(), Inputs::default(), bounds).expect("reopen while busy");
    made(&mut fake, "B\\tick.txt", false, 2);
    assert!(
        rested(&mut engine, &mut fake),
        "tick while A busy did not settle"
    );

    // Free `C:\A` and advance clock past backoff so the next wake retries `A` (`deep = true`).
    // With `chunk_folders = 1`, Chunk 1 lists `A` alone and leaves `A\sub` in `crawl.deep`.
    fake.disk.unit_mut(0).expect("unit 0").busy.clear();
    fake.clock.millis += 600_000;
    assert_eq!(engine.wake(&mut fake), Woke::Worked);
    assert_eq!(
        engine.index.kept(0).expect("kept after chunk 1").pending,
        [(a_key as u64, true)],
        "A must remain durable in COMMIT.pending while A\\sub is still queued in crawl.deep"
    );

    // PowerLoss right after Chunk 1, before Chunk 2 lists `A\sub`.
    drop(engine);
    fake.store.stop(StopKind::PowerLoss);
    fake.store.reopen();
    fake.process_ended();
    let mut engine = Engine::open(&mut fake, 1, scope(), Inputs::default(), bounds)
        .expect("reopen after power loss");
    assert!(
        rested(&mut engine, &mut fake),
        "reopen after mid-chunk power loss did not settle"
    );
    assert!(
        !paths(&engine.index, &fake).contains(&dot),
        "C:\\A\\sub\\.gitignore survived a mid-chunk PowerLoss because deep retry was not durable"
    );
    assert!(
        engine
            .index
            .kept(0)
            .expect("kept at rest")
            .pending
            .is_empty(),
        "COMMIT.pending must clear once deep retry finishes"
    );
}

/// The repositories the index holds are followed from a start (D330): after a stop, an open with
/// a cursor lists nothing, and an exclude emptied then is read again from its record. A
/// repository whose re-read finds no `.git` is let go (its own folder held busy, so no listing of
/// it reads that first), and so is each repository of a unit that goes (CHECK-DELTA-C5B C1, C3).
#[test]
fn a_repository_the_index_holds_is_followed_from_a_start() {
    let (mut fake, engine) = world_engine(16);
    assert_eq!(
        engine.repositories(),
        2,
        "the crawl did not follow app and app-wt"
    );
    drop(engine);
    fake.store.stop(StopKind::Kill);
    fake.store.reopen();
    fake.process_ended();
    let mut engine = world_open(&mut fake, 16);
    assert_eq!(
        engine.repositories(),
        2,
        "a start did not follow the repositories the index holds"
    );
    let emptied = FsOp::Content {
        unit: 0,
        path: names_of("Users\\me\\Projects\\app\\.git\\info\\exclude"),
        content: Vec::new(),
    };
    assert!(fake.disk.apply(&emptied, 1_800_000_000));
    assert!(
        rested_in(&mut engine, &mut fake, 256),
        "an emptied exclude did not rest"
    );
    assert!(
        paths(&engine.index, &fake)
            .contains(&"C:\\Users\\me\\Projects\\app\\src\\secret.key".to_string()),
        "an exclude emptied after a start was not read again"
    );
    fake.disk
        .hold_busy(0, &names_of("Users\\me\\Projects\\app"), 1_000, false)
        .expect("held");
    let gone = FsOp::Delete {
        unit: 0,
        path: names_of("Users\\me\\Projects\\app\\.git"),
    };
    assert!(fake.disk.apply(&gone, 1_800_000_001));
    assert!(
        rested_in(&mut engine, &mut fake, 256),
        "a deleted .git did not rest"
    );
    assert_eq!(
        engine.repositories(),
        1,
        "a repository with no .git was still followed"
    );
    assert!(fake
        .disk
        .apply(&FsOp::Present { unit: 0, on: false }, 1_800_000_002));
    engine.volumes_changed(&mut fake).expect("the units");
    assert_eq!(
        engine.repositories(),
        0,
        "a unit gone left its repositories followed"
    );
}

/// A `Link` (reparse) repository sitting on a named root's way stores no `.git` child entry (only
/// a `Kind::Chain` entry for the named root), reading `.git/info/exclude` via `rules_read`. On
/// reopen, `repositories_of` must still re-seed it so both online and offline edits to
/// `.git/info/exclude` stay followed (V5 seed 682).
#[test]
fn a_link_way_repository_is_followed_after_reopen() {
    let mut model = seeds_world(None);
    let mut fake = Fake::new(682);
    common::world::fake_of(&model, &mut fake.disk);
    // Add `app\Sub\sample.log`, make `app` a reparse point (`Kind::Link`), and add `app\Sub` as a
    // named root so `app` sits on `Sub`'s way and stores only `("Sub", Kind::Chain)`.
    assert!(fake.disk.apply(
        &FsOp::Create {
            unit: 0,
            parent: names_of("Users\\me\\Projects\\app"),
            name: utf16("Sub"),
            folder: true,
            kib: 0,
            hidden: false,
            content: Vec::new(),
        },
        1_799_000_000,
    ));
    assert!(fake.disk.apply(
        &FsOp::Create {
            unit: 0,
            parent: names_of("Users\\me\\Projects\\app\\Sub"),
            name: utf16("sample.txt"),
            folder: false,
            kib: 1,
            hidden: false,
            content: Vec::new(),
        },
        1_799_000_001,
    ));
    assert!(fake.disk.apply(
        &FsOp::Create {
            unit: 0,
            parent: names_of("Users\\me\\Projects\\app\\Sub"),
            name: utf16("offline.dat"),
            folder: false,
            kib: 1,
            hidden: false,
            content: Vec::new(),
        },
        1_799_000_002,
    ));
    assert!(fake.disk.apply(
        &FsOp::Reparse {
            unit: 0,
            path: names_of("Users\\me\\Projects\\app"),
            on: true,
        },
        1_799_000_003,
    ));
    model
        .scope
        .roots
        .push("C:\\Users\\me\\Projects\\app\\Sub".into());
    let mut engine = open_as_model(&mut fake, &model, 16);
    assert!(
        rested_in(&mut engine, &mut fake, 512),
        "initial crawl with Link way repo did not settle"
    );
    let sample = "C:\\Users\\me\\Projects\\app\\Sub\\sample.txt".to_string();
    let offline = "C:\\Users\\me\\Projects\\app\\Sub\\offline.dat".to_string();
    assert!(
        paths(&engine.index, &fake).contains(&sample),
        "precondition: sample.txt must answer before exclude change"
    );
    assert!(
        paths(&engine.index, &fake).contains(&offline),
        "precondition: offline.dat must answer before offline exclude change"
    );
    // 1. Offline edit to `app\.git\info\exclude` while closed, then reopen.
    drop(engine);
    fake.store.stop(StopKind::Kill);
    fake.store.reopen();
    fake.process_ended();
    assert!(fake.disk.apply(
        &FsOp::Content {
            unit: 0,
            path: names_of("Users\\me\\Projects\\app\\.git\\info\\exclude"),
            content: b"*.dat\n".to_vec(),
        },
        1_800_000_000,
    ));
    let mut engine = open_as_model(&mut fake, &model, 16);
    assert!(
        rested_in(&mut engine, &mut fake, 512),
        "reopen after offline exclude edit did not settle"
    );
    assert!(
        !paths(&engine.index, &fake).contains(&offline),
        "offline edit to Link way repo's .git/info/exclude was missed on reopen"
    );
    assert!(
        paths(&engine.index, &fake).contains(&sample),
        "sample.txt should still answer before online exclude edit"
    );
    // 2. Online edit to `app\.git\info\exclude` AFTER reopen (verifies watches were re-seeded!).
    assert!(fake.disk.apply(
        &FsOp::Content {
            unit: 0,
            path: names_of("Users\\me\\Projects\\app\\.git\\info\\exclude"),
            content: b"*.dat\n*.txt\n".to_vec(),
        },
        1_800_000_001,
    ));
    assert!(
        rested_in(&mut engine, &mut fake, 512),
        "online exclude edit after reopen did not settle"
    );
    assert!(
        !paths(&engine.index, &fake).contains(&sample),
        "online edit to Link way repo's .git/info/exclude after reopen was missed"
    );
}

/// A repository whose `.git` is renamed away (Explorer's delete moves it to the Recycle Bin) is let
/// go when a listing of its own folder reads its rule files with no `.git`, though no record lands
/// in a folder its exclude is read through (D331 item 4, CHECK-DELTA-C5-FOLD m1). The worktree's
/// `.git` file is renamed, so nothing but that listing can tell.
#[test]
fn a_repository_whose_git_is_renamed_away_is_let_go() {
    let (mut fake, mut engine) = world_engine(16);
    assert_eq!(
        engine.repositories(),
        2,
        "the crawl did not follow app and app-wt"
    );
    let renamed = FsOp::Rename {
        unit: 0,
        from: names_of("Users\\me\\Projects\\app-wt\\.git"),
        parent: names_of("Users\\me\\Projects\\app-wt"),
        name: utf16(".git-old"),
    };
    assert!(fake.disk.apply(&renamed, 1_800_000_000));
    assert!(
        rested_in(&mut engine, &mut fake, 256),
        "a renamed .git did not rest"
    );
    assert_eq!(
        engine.repositories(),
        1,
        "a repository whose own listing found no .git was still followed"
    );
}

/// A folder between `.git` and a folder an exclude is read through, moved away, is heard by its
/// own record (CHECK-DELTA-C5-3 m1, seed 195's shape): `app\.git\worktrees` moved to the Recycle
/// Bin names only `worktrees` in `app\.git` and in `$Recycle.Bin`, neither watched, and the
/// worktree, whose `commondir` went with it, reads no exclude now, so its `secret.txt` answers.
#[test]
fn a_worktree_s_exclude_is_read_again_when_a_folder_above_it_moves() {
    let (mut fake, mut engine) = world_engine(16);
    let secret = "C:\\Users\\me\\Projects\\app-wt\\secret.txt".to_string();
    assert!(
        !paths(&engine.index, &fake).contains(&secret),
        "the worktree's exclude did not hold at the start"
    );
    let moved = FsOp::Rename {
        unit: 0,
        from: names_of("Users\\me\\Projects\\app\\.git\\worktrees"),
        parent: names_of("$Recycle.Bin"),
        name: utf16("worktrees"),
    };
    assert!(fake.disk.apply(&moved, 1_800_000_000));
    assert!(
        rested_in(&mut engine, &mut fake, 256),
        "a moved worktrees folder did not rest"
    );
    assert!(
        paths(&engine.index, &fake).contains(&secret),
        "a worktree whose git folder moved away kept its old exclude"
    );
}

/// The time of the row at `path`, a folder's or a file's, when one answers.
fn row_time(engine: &Engine, fake: &Fake, path: &str) -> Option<u32> {
    let rows = engine.index.search().rows(&fake.store);
    rows.iter()
        .flat_map(|rows| rows.iter())
        .find(|row| row.path == path)
        .map(|row| row.time)
}

/// A folder's own time comes with its listing (D330): a file made in `A` lists `A` alone, and
/// `A`'s row in its parent takes `A`'s new time, the parent not listed for it.
#[test]
fn a_folder_s_row_takes_its_own_time_from_its_listing() {
    let mut fake = small(SourceKind::Journal);
    let mut engine = engine_on(&mut fake, scope(), 16);
    assert!(
        rested(&mut engine, &mut fake),
        "the first crawl did not settle"
    );
    assert_eq!(
        row_time(&engine, &fake, "C:\\A"),
        Some(0),
        "the folder's row was not there"
    );
    fake.calls = Some(Vec::new());
    made(&mut fake, "A\\new.txt", false, 50);
    assert!(rested(&mut engine, &mut fake), "a record did not settle");
    assert_eq!(
        listed(&fake),
        [2],
        "the parent was listed for its folder's time"
    );
    assert_eq!(
        row_time(&engine, &fake, "C:\\A"),
        Some(50),
        "a folder's row kept its old time after a file was made in it"
    );
}

/// A placeholder whose child changed is listed alone (one open, no enumeration, no recall), and
/// its own time moves its row (D331 item 1, D330).
#[test]
fn a_placeholder_s_row_takes_its_own_time() {
    let mut fake = small(SourceKind::Journal);
    let mut engine = engine_on(&mut fake, scope(), 16);
    assert!(
        rested(&mut engine, &mut fake),
        "the first crawl did not settle"
    );
    let recall = FsOp::Recall {
        unit: 0,
        path: names_of("A"),
        on: true,
    };
    assert!(fake.disk.apply(&recall, 20));
    assert!(rested(&mut engine, &mut fake), "a recall did not settle");
    fake.calls = Some(Vec::new());
    made(&mut fake, "A\\new.txt", false, 60);
    assert!(
        rested(&mut engine, &mut fake),
        "a record in a placeholder did not settle"
    );
    assert_eq!(
        listed(&fake),
        [2],
        "a placeholder whose child changed was not listed alone"
    );
    assert_eq!(
        row_time(&engine, &fake, "C:\\A"),
        Some(60),
        "a placeholder's row kept its old time after a file was made in it"
    );
}

/// On a watch unit too: a record whose folder is a placeholder is listed alone by its path, and
/// the placeholder's own time moves its row (D331 item 1, CHECK-DELTA-C5-3 M1).
#[test]
fn a_watch_placeholder_s_row_takes_its_own_time() {
    let mut fake = small(SourceKind::Watch);
    let mut engine = engine_on(&mut fake, scope(), 16);
    assert!(
        rested(&mut engine, &mut fake),
        "the first crawl did not settle"
    );
    let recall = FsOp::Recall {
        unit: 0,
        path: names_of("A"),
        on: true,
    };
    assert!(fake.disk.apply(&recall, 20));
    assert!(rested(&mut engine, &mut fake), "a recall did not settle");
    fake.calls = Some(Vec::new());
    made(&mut fake, "A\\new.txt", false, 60);
    assert!(
        rested(&mut engine, &mut fake),
        "a record in a placeholder did not settle"
    );
    assert_eq!(
        listed_paths(&fake),
        [names_of("A")],
        "a placeholder whose child changed was not listed alone by its path"
    );
    assert_eq!(
        row_time(&engine, &fake, "C:\\A"),
        Some(60),
        "a watch placeholder's row kept its old time after a file was made in it"
    );
}

/// A `Partial` placeholder folder that the index has never listed as an ordinary folder
/// (`pointer(key) == None`) still updates its own time when a child changes inside it before any
/// rebuild runs (V5 seed 59).
#[test]
fn an_unpointed_placeholder_s_row_takes_its_own_time() {
    let mut fake = small(SourceKind::Journal);
    let mut engine = engine_on(&mut fake, scope(), 16);
    assert!(
        rested(&mut engine, &mut fake),
        "the first crawl did not settle"
    );
    // Create `C:\Cloud`, add a child, dehydrate `Cloud`, and truncate the journal so the gap
    // compare crawl meets `Cloud` as `Kind::Partial` and never lists `Cloud` itself.
    made(&mut fake, "Cloud", true, 20);
    made(&mut fake, "Cloud\\child.txt", false, 20);
    let recall = FsOp::Recall {
        unit: 0,
        path: names_of("Cloud"),
        on: true,
    };
    assert!(fake.disk.apply(&recall, 20));
    let cloud_key = fake
        .disk
        .node(0, &names_of("Cloud"))
        .expect("Cloud on disk")
        .key;
    if let Some(unit) = fake.disk.unit_mut(0) {
        unit.journal.truncate();
    }
    assert!(
        rested(&mut engine, &mut fake),
        "the gap crawl did not settle"
    );
    assert_eq!(
        row_time(&engine, &fake, "C:\\Cloud"),
        Some(20),
        "Cloud should answer as a placeholder at time 20"
    );
    // Confirm `Cloud` has no pointer of its own before the child move.
    let has_pointer = engine
        .index
        .tables(0)
        .expect("tables")
        .read(&fake.store)
        .expect("read")
        .pointer(cloud_key as u64)
        .is_some();
    assert!(!has_pointer, "precondition: Cloud must have no pointer yet");

    // Move `child.txt` out of `Cloud`, bumping `Cloud`'s mtime to 60 and emitting RENAME_OLD on
    // `Cloud`'s key.
    fake.calls = Some(Vec::new());
    let mv = FsOp::Rename {
        unit: 0,
        from: names_of("Cloud\\child.txt"),
        parent: names_of("A"),
        name: names_of("moved.txt").pop().unwrap(),
    };
    assert!(fake.disk.apply(&mv, 60));
    assert!(
        rested(&mut engine, &mut fake),
        "a move out of an unpointed placeholder did not settle"
    );
    assert!(
        listed(&fake).contains(&cloud_key),
        "an unpointed placeholder whose child moved was not listed alone: {:?}",
        listed(&fake)
    );
    assert_eq!(
        row_time(&engine, &fake, "C:\\Cloud"),
        Some(60),
        "an unpointed placeholder's row kept its stale time after a child moved out"
    );
}

/// The seeds' world (`generator::world`), its model, its fake and an engine of it at rest, chunks
/// of 16 folders.
fn seeds_engine() -> (Model, Fake, Engine) {
    let model = seeds_world(None);
    let mut fake = Fake::new(1);
    common::world::fake_of(&model, &mut fake.disk);
    for unit in &model.units {
        fake.disk.unit_mut(unit.id).expect("a unit").present = unit.present;
    }
    let scope = Scope {
        roots: model.scope.roots.clone(),
        implicit: Vec::new(),
        excluded: model.scope.excluded.clone(),
        drop_system: model.scope.system == SystemRule::Drop,
        noise_version: model.scope.noise_version,
        defaults_version: model.scope.defaults_version,
    };
    let inputs = Inputs {
        filters: Filters {
            noise: model.scope.noise.clone(),
            skips: model.scope.skips,
        },
        env: model.scope.env.clone(),
        cwd: model.scope.cwd.clone(),
    };
    let bounds = Bounds {
        growth: 4096,
        chunk_folders: 16,
        ..Bounds::FULL
    };
    let mut engine = Engine::open(&mut fake, 1, scope, inputs, bounds).expect("open");
    assert!(
        rested(&mut engine, &mut fake),
        "the first crawl did not settle"
    );
    (model, fake, engine)
}

/// Applies `action` to the model and to its fake.
fn both(model: &mut Model, fake: &mut Fake, action: &Action, at: u32) {
    assert!(model.apply(action, at).is_ok(), "the model refused it");
    let op = common::world::fs_op(action, false).expect("a disk change");
    assert!(fake.disk.apply(&op, at), "the fake refused it");
}

/// A write through a link changes its target, not the link (D331 item 2): the model and the
/// fake keep the link's own time, and the link's row answers the model's.
#[test]
fn a_link_s_row_keeps_its_time_after_a_write_through_it() {
    let (mut model, mut fake, mut engine) = seeds_engine();
    let src: Rel = ["Users", "me", "Projects", "app", "src"]
        .iter()
        .map(|name| Name::new(name))
        .collect();
    let reparse = Action::Reparse {
        unit: 0,
        path: src.clone(),
        on: true,
    };
    both(&mut model, &mut fake, &reparse, 1_900_000_000);
    assert!(rested(&mut engine, &mut fake), "a reparse did not settle");
    let before = model.node(0, &src).expect("src").time;
    let made_through = Action::Create {
        unit: 0,
        parent: src.clone(),
        name: Name::new("new.txt"),
        kind: ModelKind::File,
        kib: 1,
        hidden: false,
        content: Vec::new(),
    };
    both(&mut model, &mut fake, &made_through, 1_900_000_100);
    assert!(
        rested(&mut engine, &mut fake),
        "a write through a link did not settle"
    );
    assert_eq!(
        model.node(0, &src).expect("src").time,
        before,
        "the model moved a link's own time for a write through it"
    );
    let path = names_of("Users\\me\\Projects\\app\\src");
    assert_eq!(
        fake.disk.node(0, &path).expect("src").time,
        before,
        "the fake moved a link's own time for a write through it"
    );
    let shown = "C:\\Users\\me\\Projects\\app\\src";
    let theirs = model
        .entries()
        .into_iter()
        .find(|row| row.path == shown)
        .map(|row| row.time);
    assert!(theirs.is_some(), "the model shows no row of the link");
    assert_eq!(
        row_time(&engine, &fake, shown),
        theirs,
        "a link's row differs from the model's"
    );
}

/// `C:\P\.gitignore` (`Taxes`, read only inside a repository), `C:\P\Inner`, `C:\Q\Taxes\t.txt`:
/// keys 1 (the root), 10 (P), 11 (Inner), 12 (Q), 13 (Taxes).
fn repository_to_be() -> Fake {
    let mut ignore = leaf(".gitignore");
    ignore.content = b"Taxes\n".to_vec();
    let tree = dir(
        "",
        1,
        vec![
            dir("P", 10, vec![ignore, dir("Inner", 11, Vec::new())]),
            dir("Q", 12, vec![dir("Taxes", 13, vec![leaf("t.txt")])]),
        ],
    );
    let mut fake = Fake::new(1);
    fake.disk.add_unit(0, "C:", SourceKind::Journal, tree);
    fake
}

/// A wake lists its own targets parents first (D331 item 3, seed 4's shape): `Taxes` moved below
/// `P` and `P\.git` made in one wake, `P` is listed before `Inner`, so `Inner`'s listing reads `P`'s
/// rules as a repository's and the moved folder's row, which they hide, does not answer.
#[test]
fn a_folder_moved_below_a_new_repository_is_judged_by_its_rules() {
    let mut fake = repository_to_be();
    let mut engine = engine_on(&mut fake, scope(), 1);
    assert!(
        rested(&mut engine, &mut fake),
        "the first crawl did not settle"
    );
    assert!(
        row_time(&engine, &fake, "C:\\Q\\Taxes\\t.txt").is_some(),
        "the folder to be moved did not answer"
    );
    let moved = FsOp::Rename {
        unit: 0,
        from: names_of("Q\\Taxes"),
        parent: names_of("P\\Inner"),
        name: utf16("Taxes"),
    };
    assert!(fake.disk.apply(&moved, 20));
    made(&mut fake, "P\\.git", true, 21);
    assert_eq!(engine.wake(&mut fake), Woke::Worked);
    let hidden = |engine: &Engine, fake: &Fake| {
        row_time(engine, fake, "C:\\P\\Inner\\Taxes").is_none()
            && row_time(engine, fake, "C:\\P\\Inner\\Taxes\\t.txt").is_none()
    };
    assert!(
        hidden(&engine, &fake),
        "a folder moved below a new repository answered a row its rules hide"
    );
    assert!(
        rested(&mut engine, &mut fake),
        "the new repository did not settle"
    );
    assert!(
        hidden(&engine, &fake),
        "at rest, a folder moved below a new repository answered a row its rules hide"
    );
}

/// `E` owed after its exclusion is taken off (D318), and asked; the wake has not listed it.
fn an_asked_debt() -> (Fake, Engine) {
    let mut fake = small(SourceKind::Journal);
    let mut engine = engine_on(&mut fake, scope(), 16);
    assert!(
        rested(&mut engine, &mut fake),
        "the first crawl did not settle"
    );
    engine
        .apply_scope(&mut fake, excluding(&["C:\\E"]), Filters::default())
        .expect("a scope");
    assert!(
        rested(&mut engine, &mut fake),
        "an exclusion did not settle"
    );
    engine
        .apply_scope(&mut fake, scope(), Filters::default())
        .expect("a scope");
    assert!(
        engine.index.tree(0).expect("a tree").owes(4),
        "a folder back from an exclusion was not owed"
    );
    (fake, engine)
}

/// A debt asked and renamed in its own wake is paid by that wake (D331 item 3, seed 223's shape):
/// its parent is listed first, so the folder's listing is newer than the place its parent gives
/// it.
#[test]
fn a_debt_renamed_in_its_own_wake_is_paid() {
    let (mut fake, mut engine) = an_asked_debt();
    made(&mut fake, "E\\new.txt", false, 30);
    let renamed = FsOp::Rename {
        unit: 0,
        from: names_of("E"),
        parent: Vec::new(),
        name: utf16("E2"),
    };
    assert!(fake.disk.apply(&renamed, 31));
    assert_eq!(engine.wake(&mut fake), Woke::Worked);
    assert!(
        !engine.index.tree(0).expect("a tree").owes(4),
        "a debt renamed in its own wake was paid before its parent placed it"
    );
    assert!(
        rested(&mut engine, &mut fake),
        "a renamed debt did not settle"
    );
    assert!(
        paths(&engine.index, &fake).contains(&"C:\\E2\\new.txt".to_string()),
        "a renamed debt's file did not answer"
    );
}

/// A debt moved below a folder no deeper than it, in its own wake, is listed before its new parent
/// places it: it leaves the asked set, is asked again and paid (D331 item 3's second guard).
#[test]
fn a_debt_moved_below_a_sibling_is_asked_again() {
    let (mut fake, mut engine) = an_asked_debt();
    made(&mut fake, "E\\new.txt", false, 30);
    let moved = FsOp::Rename {
        unit: 0,
        from: names_of("E"),
        parent: names_of("A"),
        name: utf16("E2"),
    };
    assert!(fake.disk.apply(&moved, 31));
    assert!(
        rested(&mut engine, &mut fake),
        "a moved debt did not settle"
    );
    assert!(
        !engine.index.tree(0).expect("a tree").owes(4),
        "a debt listed before its new parent stayed owed"
    );
    assert!(
        paths(&engine.index, &fake).contains(&"C:\\A\\E2\\new.txt".to_string()),
        "a moved debt's file did not answer"
    );
}

/// A debt renamed in a busy folder is listed in one chunk and placed by its parent's listing in a
/// later one, once the parent frees: owed all along (the parent's old listing holds its old
/// name), it leaves the asked set then, is asked again and paid (seed 44: `$R13Taxe` renamed
/// `~d20.md` in `$Recycle.Bin` while that folder was busy).
#[test]
fn a_debt_placed_by_a_later_chunk_is_asked_again() {
    let mut fake = small(SourceKind::Journal);
    let mut engine = engine_on(&mut fake, scope(), 16);
    assert!(
        rested(&mut engine, &mut fake),
        "the first crawl did not settle"
    );
    engine
        .apply_scope(&mut fake, excluding(&["C:\\E\\D"]), Filters::default())
        .expect("a scope");
    assert!(
        rested(&mut engine, &mut fake),
        "an exclusion did not settle"
    );
    engine
        .apply_scope(&mut fake, scope(), Filters::default())
        .expect("a scope");
    assert!(
        engine.index.tree(0).expect("a tree").owes(5),
        "a folder back from an exclusion was not owed"
    );
    made(&mut fake, "E\\D\\new.txt", false, 30);
    fake.disk
        .hold_busy(0, &names_of("E"), 1_000, false)
        .expect("held");
    let renamed = FsOp::Rename {
        unit: 0,
        from: names_of("E\\D"),
        parent: names_of("E"),
        name: utf16("D2"),
    };
    assert!(fake.disk.apply(&renamed, 31));
    assert!(
        rested(&mut engine, &mut fake),
        "a debt renamed in a busy folder did not settle"
    );
    fake.disk.step = 1_000;
    engine.summon(&mut fake).expect("a summon");
    assert!(
        rested(&mut engine, &mut fake),
        "a freed folder did not settle"
    );
    assert!(
        !engine.index.tree(0).expect("a tree").owes(5),
        "a debt its freed parent placed anew stayed owed"
    );
    assert!(
        paths(&engine.index, &fake).contains(&"C:\\E\\D2\\new.txt".to_string()),
        "a debt placed by a later chunk did not answer"
    );
}

/// A unit at rest keeps its rule cache's entries, those of folders that hold no rule file too:
/// the same record three times, its folder's listing reads no rule file by name in the second
/// and third rounds (CHECK-DELTA-C5B B2).
#[test]
fn a_record_s_listing_reads_no_rule_file_again() {
    let (_, mut fake, mut engine) = seeds_engine();
    let main = names_of("Users\\me\\Projects\\app\\src\\main.rs");
    for round in 0..3u32 {
        fake.calls = Some(Vec::new());
        let write = FsOp::Write {
            unit: 0,
            path: main.clone(),
            kib: 10 + round,
        };
        assert!(fake.disk.apply(&write, 100 + round));
        assert!(
            rested(&mut engine, &mut fake),
            "round {round}: a record did not settle"
        );
        let read = fake
            .calls
            .as_ref()
            .expect("the calls")
            .iter()
            .filter(|call| matches!(call, Called::Read { .. } | Called::Probe { .. }))
            .count();
        assert!(
            round == 0 || read == 0,
            "round {round}: a record's listing read {read} rule files by name again"
        );
    }
}

/// A folder a record made that the follower's filters drop is not listed, nor anything below it:
/// `A\node_modules\pkg\index.js` and `A\.git\objects` made in one wake list `A` alone (finding 8;
/// the drop is the filters' own, so with them off, D332, they list as any other folder).
#[test]
fn a_folder_the_filters_drop_is_not_crawled() {
    let mut fake = small(SourceKind::Journal);
    let mut engine = engine_on(&mut fake, scope(), 16);
    assert!(
        rested(&mut engine, &mut fake),
        "the first crawl did not settle"
    );
    fake.calls = Some(Vec::new());
    made(&mut fake, "A\\node_modules", true, 20);
    made(&mut fake, "A\\node_modules\\pkg", true, 21);
    made(&mut fake, "A\\node_modules\\pkg\\index.js", false, 22);
    made(&mut fake, "A\\.git", true, 23);
    made(&mut fake, "A\\.git\\objects", true, 24);
    assert!(
        rested(&mut engine, &mut fake),
        "the made folders did not settle"
    );
    assert_eq!(
        listed(&fake),
        [2],
        "a folder the filters drop was listed below its parent"
    );
}

// ------------------------------------------------------------------ C5b3: the switches

/// The scope `model` holds, as the index takes it.
fn scope_of_model(model: &Model) -> Scope {
    Scope {
        roots: model.scope.roots.clone(),
        implicit: Vec::new(),
        excluded: model.scope.excluded.clone(),
        drop_system: model.scope.system == SystemRule::Drop,
        noise_version: model.scope.noise_version,
        defaults_version: model.scope.defaults_version,
    }
}

/// The noise names and switches `model` holds, as the follower filters by them.
fn filters_of_model(model: &Model) -> Filters {
    Filters {
        noise: model.scope.noise.clone(),
        skips: model.scope.skips,
    }
}

/// An engine over `fake` under `model`'s scope, noise names, switches and rule inputs, chunks of
/// `chunk` folders, not woken yet.
fn open_as_model(fake: &mut Fake, model: &Model, chunk: u32) -> Engine {
    let inputs = Inputs {
        filters: filters_of_model(model),
        env: model.scope.env.clone(),
        cwd: model.scope.cwd.clone(),
    };
    let bounds = Bounds {
        growth: 4096,
        chunk_folders: chunk,
        ..Bounds::FULL
    };
    Engine::open(fake, 1, scope_of_model(model), inputs, bounds).expect("open")
}

/// Stops the process under `engine` and opens another over the same store under `model`, chunks
/// of 16 folders, not woken yet.
fn reopened_as_model(fake: &mut Fake, engine: Engine, model: &Model) -> Engine {
    drop(engine);
    fake.store.stop(StopKind::Kill);
    fake.store.reopen();
    fake.process_ended();
    open_as_model(fake, model, 16)
}

/// The seeds' world with its switches at `skips` (D332): its model, its fake with the lister's
/// calls logged from before the open, and an engine of it at rest, chunks of 16 folders.
fn switched_world(skips: Skips) -> (Model, Fake, Engine) {
    let mut model = seeds_world(None);
    model.scope.skips = skips;
    let mut fake = Fake::new(1);
    common::world::fake_of(&model, &mut fake.disk);
    fake.calls = Some(Vec::new());
    let mut engine = open_as_model(&mut fake, &model, 16);
    assert!(
        rested_in(&mut engine, &mut fake, 512),
        "the seeds' world did not settle under {skips:?}"
    );
    (model, fake, engine)
}

/// The rows the model admits that do not answer, and those that answer that it does not.
fn unlike_model(engine: &Engine, fake: &Fake, model: &Model) -> (Vec<Answer>, Vec<Answer>) {
    let ours = answered(&engine.index, fake);
    let theirs: BTreeSet<Answer> = model
        .entries()
        .into_iter()
        .map(|row| (row.unit, row.path, row.is_dir, row.kib, row.time))
        .collect();
    let missing = theirs.difference(&ours).cloned().collect();
    let extra = ours.difference(&theirs).cloned().collect();
    (missing, extra)
}

/// The files read by name since the log began.
fn reads(fake: &Fake) -> usize {
    fake.calls
        .as_ref()
        .expect("the calls")
        .iter()
        .filter(|call| matches!(call, Called::Read { .. }))
        .count()
}

/// Each switch off alone, and the row that tells it: a file a repository's exclude names, a file
/// in a noise folder, a file in a hidden folder.
fn each_switch_off() -> [(&'static str, Skips, &'static str); 3] {
    let on = Skips::default();
    [
        (
            "the rules",
            Skips { rules: false, ..on },
            "C:\\Users\\me\\Projects\\app\\src\\secret.key",
        ),
        (
            "junk",
            Skips { junk: false, ..on },
            "C:\\Users\\me\\node_modules\\left-pad.js",
        ),
        (
            "hidden",
            Skips {
                hidden: false,
                ..on
            },
            "C:\\Users\\me\\Private\\diary.txt",
        ),
    ]
}

/// Each switch off from the open answers what the model answers under it, and a row the switch
/// on keeps out (D332): the rules off a file a repository's exclude names, junk off a file in
/// `node_modules`, hidden off a file in a hidden folder; every switch off at once all three.
/// `.git` follows the hidden switch alone: the rules off leave it hidden, hidden off alone shows
/// what is in it. With the rules off neither the open nor the first crawl reads a rule file.
#[test]
fn each_switch_off_answers_what_the_model_answers() {
    let git = "C:\\Users\\me\\Projects\\app\\.git\\HEAD";
    let on: Vec<String> = seeds_world(None)
        .entries()
        .into_iter()
        .map(|row| row.path)
        .collect();
    let mut runs: Vec<(&str, Skips, Vec<&str>)> = each_switch_off()
        .into_iter()
        .map(|(what, skips, telling)| (what, skips, vec![telling]))
        .collect();
    let every = Skips {
        rules: false,
        junk: false,
        hidden: false,
    };
    let tellings = each_switch_off().map(|(_, _, telling)| telling).to_vec();
    runs.push(("every switch", every, tellings));
    for (what, skips, telling) in runs {
        let (model, fake, engine) = switched_world(skips);
        let rows = paths(&engine.index, &fake);
        if !skips.rules && skips.hidden {
            assert!(
                !rows.iter().any(|row| row == git),
                "{what} off: .git content answered while hidden is on"
            );
        }
        let (missing, extra) = unlike_model(&engine, &fake, &model);
        assert!(
            missing.is_empty() && extra.is_empty(),
            "{what} off: other rows than the model: missing {missing:?}, extra {extra:?}"
        );
        for path in telling {
            assert!(
                rows.iter().any(|row| row == path) && !on.iter().any(|row| row == path),
                "{what} off did not answer {path}, which the switch on keeps out"
            );
        }
        if !skips.hidden && skips.rules && skips.junk {
            assert!(
                rows.iter().any(|row| row == git) && !on.iter().any(|row| row == git),
                "{what} off did not answer .git content"
            );
        }
        if !skips.rules {
            assert_eq!(
                reads(&fake),
                0,
                "{what} off: the open or the first crawl read a rule file"
            );
        }
    }
}

/// A flip of the rules off (D332) lets go of every repository at once, and from then nothing
/// reads a rule file: not the flip (the global inputs), not the compare crawl it starts, not a
/// record's listing, whose folders above it the new rule cache does not hold. A rule file's change
/// then lists its folder alone.
#[test]
fn the_rules_off_read_no_rule_file() {
    let (mut model, mut fake, mut engine) = switched_world(Skips::default());
    assert!(
        reads(&fake) > 0 && engine.repositories() > 0,
        "the rules on read no rule file or followed no repository"
    );
    model.scope.skips.rules = false;
    fake.calls = Some(Vec::new());
    engine
        .apply_scope(&mut fake, scope_of_model(&model), filters_of_model(&model))
        .expect("a flip");
    assert_eq!(
        engine.repositories(),
        0,
        "a flip of the rules off left a repository followed"
    );
    let write = FsOp::Write {
        unit: 0,
        path: names_of("Users\\me\\Projects\\app\\src\\main.rs"),
        kib: 5,
    };
    assert!(fake.disk.apply(&write, 1_800_000_000));
    assert!(
        rested_in(&mut engine, &mut fake, 512),
        "a flip of the rules off did not settle"
    );
    assert_eq!(reads(&fake), 0, "a rule file was read with the rules off");
    assert!(
        paths(&engine.index, &fake)
            .contains(&"C:\\Users\\me\\Projects\\app\\src\\secret.key".to_string()),
        "the rules off kept out what a repository's exclude names"
    );
    let app = fake
        .disk
        .node(0, &names_of("Users\\me\\Projects\\app"))
        .expect("app")
        .key;
    fake.calls = Some(Vec::new());
    let ignore = FsOp::Write {
        unit: 0,
        path: names_of("Users\\me\\Projects\\app\\.gitignore"),
        kib: 7,
    };
    assert!(fake.disk.apply(&ignore, 1_800_000_001));
    assert!(
        rested_in(&mut engine, &mut fake, 64),
        "a rule file's change did not settle"
    );
    assert_eq!(
        listed(&fake),
        [app],
        "a rule file's change listed its folder deep with the rules off"
    );
}

/// A flip a stop cut short is crawled at the next open (D332): the store holds nothing of the
/// flip, and each unit's `SCOPE` still holds the switches it was last crawled whole under. Once
/// that crawl ends the `SCOPE` holds the new ones, and the open after it crawls nothing, follows
/// no repository and reads no rule file with the rules off. Turned on again, the rules read the
/// global excludes and keep out what they and a repository's exclude name.
#[test]
fn a_flip_cut_short_by_a_stop_crawls_at_the_next_open() {
    let secret = "C:\\Users\\me\\Projects\\app\\src\\secret.key".to_string();
    let log = "C:\\Users\\me\\Projects\\app-wt\\build.log".to_string();
    let (mut model, mut fake, mut engine) = switched_world(Skips::default());
    model.scope.skips.rules = false;
    engine
        .apply_scope(&mut fake, scope_of_model(&model), filters_of_model(&model))
        .expect("a flip");
    let mut engine = reopened_as_model(&mut fake, engine, &model);
    // The watch unit (E:) is listed whole at every start anyway.
    for unit in 0..2 {
        assert!(
            engine.crawl(unit).is_some_and(CrawlState::comparing),
            "unit {unit}: a flip a stop cut short was not crawled whole at the next open"
        );
    }
    assert!(
        rested_in(&mut engine, &mut fake, 512),
        "the crawl at the open did not settle"
    );
    assert!(
        paths(&engine.index, &fake).contains(&secret),
        "a flip a stop cut short did not reach the rows"
    );
    for unit in 0..3 {
        assert_eq!(
            engine.index.unit_scope(unit).expect("a unit").skips,
            model.scope.skips,
            "unit {unit}: the crawl at the open did not keep the switches in its SCOPE"
        );
    }
    fake.calls = Some(Vec::new());
    let mut engine = reopened_as_model(&mut fake, engine, &model);
    for unit in 0..2 {
        assert!(
            engine.crawl(unit).is_some_and(CrawlState::is_idle),
            "unit {unit}: an open after the flip's crawl crawled again"
        );
    }
    assert_eq!(
        engine.repositories(),
        0,
        "a start followed a repository with the rules off"
    );
    assert_eq!(
        reads(&fake),
        0,
        "a start read a rule file with the rules off"
    );
    model.scope.skips.rules = true;
    engine
        .apply_scope(&mut fake, scope_of_model(&model), filters_of_model(&model))
        .expect("a flip back");
    assert!(
        rested_in(&mut engine, &mut fake, 512),
        "a flip back did not settle"
    );
    let rows = paths(&engine.index, &fake);
    assert!(
        !rows.contains(&secret) && !rows.contains(&log),
        "the rules on again did not keep out what an exclude and the global excludes name"
    );
    assert!(
        engine.repositories() > 0,
        "the rules on again followed no repository"
    );
}

/// A flip of each switch while the follower runs crawls every present unit whole (D332): the rows
/// are then the model's under it and not those with it on, each unit's `SCOPE` keeps the
/// switches once its crawl ends, and the flip back answers as before.
#[test]
fn each_flip_crawls_every_unit_whole() {
    let (mut model, mut fake, mut engine) = switched_world(Skips::default());
    let on = answered(&engine.index, &fake);
    for (what, off, _) in each_switch_off() {
        model.scope.skips = off;
        engine
            .apply_scope(&mut fake, scope_of_model(&model), filters_of_model(&model))
            .expect("a flip");
        for unit in 0..3 {
            assert!(
                engine.crawl(unit).is_some_and(CrawlState::comparing),
                "{what}: unit {unit} was not crawled whole at a flip"
            );
        }
        assert!(
            rested_in(&mut engine, &mut fake, 512),
            "{what}: a flip did not settle"
        );
        let (missing, extra) = unlike_model(&engine, &fake, &model);
        assert!(
            missing.is_empty() && extra.is_empty(),
            "{what} off by a flip: other rows than the model: missing {missing:?}, extra {extra:?}"
        );
        assert_ne!(
            answered(&engine.index, &fake),
            on,
            "{what} off by a flip answered as with it on"
        );
        for unit in 0..3 {
            assert_eq!(
                engine.index.unit_scope(unit).expect("a unit").skips,
                off,
                "{what}: unit {unit}'s crawl whole did not keep the switches in its SCOPE"
            );
        }
        model.scope.skips = Skips::default();
        engine
            .apply_scope(&mut fake, scope_of_model(&model), filters_of_model(&model))
            .expect("a flip back");
        assert!(
            rested_in(&mut engine, &mut fake, 512),
            "{what}: a flip back did not settle"
        );
        assert_eq!(
            answered(&engine.index, &fake),
            on,
            "{what}: a flip back did not answer as before"
        );
    }
}

/// The compare crawl a version bump starts is kept across a stop once it ends, though it changed
/// no row (CHECK-DELTA-C5-3 C1): its last batch is appended with the `SCOPE` that holds the new
/// versions, and the next open reads them from that `SCOPE` and crawls nothing. `D:` lists whole
/// in one chunk, so no `COMMIT` of its crawl differs from the one before it.
#[test]
fn a_version_bump_s_crawl_is_kept_across_a_stop() {
    let (mut model, mut fake, mut engine) = switched_world(Skips::default());
    model.scope.noise_version += 1;
    model.scope.defaults_version += 1;
    engine
        .apply_scope(&mut fake, scope_of_model(&model), filters_of_model(&model))
        .expect("a bump");
    for unit in 0..3 {
        assert!(
            engine.crawl(unit).is_some_and(CrawlState::comparing),
            "unit {unit}: a version bump did not crawl it whole"
        );
    }
    assert!(
        rested_in(&mut engine, &mut fake, 512),
        "a version bump's crawl did not settle"
    );
    let engine = reopened_as_model(&mut fake, engine, &model);
    // The watch unit (E:) is listed whole at every start anyway.
    for unit in 0..2 {
        assert!(
            engine.crawl(unit).is_some_and(CrawlState::is_idle),
            "unit {unit}: an open after a version bump's crawl crawled again"
        );
    }
}

/// A compare crawl whose ending batch fails (disk full) must not mark the unit crawled under the
/// new switches: a scope-only append before a stop would otherwise flush those switches with no
/// crawl flag, and the next open would leave older filtered entries in place (D342, seed 459).
#[test]
fn a_failed_crawl_end_does_not_mark_the_unit_crawled() {
    let mut model = seeds_world(None);
    let mut fake = Fake::new(1);
    common::world::fake_of(&model, &mut fake.disk);
    // One chunk covers every folder on every unit so one wake reaches `ends == true` on unit 0
    // (which hits `fail_flush` inside `append`) and unit 1 (which `batch_kept` never reaches).
    let mut engine = open_as_model(&mut fake, &model, 256);
    assert!(
        rested_in(&mut engine, &mut fake, 512),
        "the seeds' world did not settle"
    );
    model.scope.skips.hidden = false;
    engine
        .apply_scope(&mut fake, scope_of_model(&model), filters_of_model(&model))
        .expect("hidden off");
    for unit in 0..2 {
        assert!(
            engine.crawl(unit).is_some_and(CrawlState::comparing),
            "unit {unit} did not start a compare crawl"
        );
    }
    let before = [engine.index.pair(0), engine.index.pair(1)];
    fake.store.fail_flush = true;
    // One wake runs unit 0 and unit 1's compare crawls to their end (`ends == true`), then fails
    // on unit 0's flush (stopping before unit 1). Neither unit may move its crawled switches.
    let _ = engine.wake(&mut fake);
    for unit in 0..2 {
        assert_eq!(
            engine.index.pair(unit),
            before[unit as usize],
            "unit {unit} committed despite the refused flush"
        );
        assert!(
            engine.index.unit_scope(unit).expect("unit").skips.hidden,
            "a refused batch moved unit {unit}'s crawled switches in memory"
        );
    }
    // Scope changes append each unit's `SCOPE` before a stop without running the crawl.
    model.scope.excluded.push("C:\\NotThere".into());
    model.scope.excluded.push("D:\\NotThere".into());
    engine
        .apply_scope(&mut fake, scope_of_model(&model), filters_of_model(&model))
        .expect("unrelated exclusions");
    let mut engine = reopened_as_model(&mut fake, engine, &model);
    for unit in 0..2 {
        assert!(
            engine.crawl(unit).is_some_and(CrawlState::comparing),
            "unit {unit} did not re-crawl after a stop following a refused crawl end"
        );
    }
    assert!(
        rested_in(&mut engine, &mut fake, 512),
        "reopened engine did not settle"
    );
    let (missing, extra) = unlike_model(&engine, &fake, &model);
    assert!(
        missing.is_empty() && extra.is_empty(),
        "rows differ after reopen: missing {missing:?}, extra {extra:?}"
    );
}

/// Under partial `DiskFull` across two units where unit 0's `COMMIT`-only append fits in its
/// existing file capacity while unit 1 hits `StoreError::Full`, `Engine::wake_inner` must land
/// unit 0's `follow.pending` instead of undoing all units; otherwise a subsequent depart/arrive
/// wipes unit 0's `owed` and overwrites its durable `COMMIT.pending` with `[]`, permanently
/// losing updates inside the busy folder (V5 seed 217).
#[test]
fn a_partial_multi_unit_batch_lands_the_committed_unit_under_disk_full() {
    let model = seeds_world(None);
    let mut fake = Fake::new(217);
    common::world::fake_of(&model, &mut fake.disk);
    let mut engine = open_as_model(&mut fake, &model, 64);
    assert!(
        rested_in(&mut engine, &mut fake, 512),
        "initial multi-unit crawl did not settle"
    );
    // Unit 0 (`C:`) has `Users\me\Documents\report final.docx`; make `Documents` busy and edit
    // `report final.docx` so unit 0 wants a tiny `COMMIT`-only forced append recording
    // `pending = [(Documents, false)]` (fits within existing `unit.len` without growing).
    let docs = names_of("Users\\me\\Documents");
    let docs_key = fake.disk.node(0, &docs).expect("Documents on C:").key as u64;
    assert!(
        fake.disk.hold_busy(0, &docs, u64::MAX, false).is_some(),
        "Documents was not held busy"
    );
    assert!(fake.disk.apply(
        &FsOp::Write {
            unit: 0,
            path: names_of("Users\\me\\Documents\\report final.docx"),
            kib: 777,
        },
        1_800_000_001,
    ));
    // On unit 1 (`D:`), create a large burst of new files so unit 1's `REPL` append must grow
    // past its existing file capacity and hit `StoreError::Full`.
    for i in 0..120 {
        assert!(fake.disk.apply(
            &FsOp::Create {
                unit: 1,
                parent: Vec::new(),
                name: utf16(&format!("pad-long-filename-to-force-growth-{i:04}.txt")),
                folder: false,
                kib: 1,
                hidden: false,
                content: Vec::new(),
            },
            1_800_000_002,
        ));
    }
    let before_cursor_0 = engine.index.cursor(0);
    let before_cursor_1 = engine.index.cursor(1);
    // Flip `full = true` so unit 0's tiny `COMMIT` commits while unit 1's large `REPL` fails with
    // `StoreError::Full`.
    fake.store.full = true;
    let _ = engine.wake(&mut fake);
    assert_ne!(
        engine.index.cursor(0),
        before_cursor_0,
        "precondition: unit 0's COMMIT-only batch should fit and commit under DiskFull"
    );
    assert_eq!(
        engine.index.cursor(1),
        before_cursor_1,
        "precondition: unit 1's growing REPL batch should fail under DiskFull"
    );
    let kept_0 = engine.index.kept(0).expect("kept 0");
    assert!(
        kept_0.pending.iter().any(|(k, _)| *k == docs_key),
        "unit 0 committed cursor without Documents in kept.pending: {:?}",
        kept_0.pending
    );
    assert!(
        engine.pending(0).is_some_and(|p| p.get(docs_key).is_some()),
        "unit 0 committed Documents to disk but undo dropped it from in-memory follow.pending"
    );
    // Depart and re-arrive unit 0 (clearing `follow.owed`, keeping `follow.pending`), free
    // `Documents` and `full`, and verify `report final.docx` updates to `kib = 777`.
    assert!(fake
        .disk
        .apply(&FsOp::Present { unit: 0, on: false }, 1_800_000_003));
    engine.volumes_changed(&mut fake).expect("depart unit 0");
    assert!(fake
        .disk
        .apply(&FsOp::Present { unit: 0, on: true }, 1_800_000_004));
    engine.volumes_changed(&mut fake).expect("arrive unit 0");
    fake.disk.unit_mut(0).expect("unit 0").busy.clear();
    fake.store.full = false;
    fake.clock.millis += 600_000;
    engine.summon(&mut fake).expect("summon");
    assert!(
        rested_in(&mut engine, &mut fake, 512),
        "re-arrival after partial DiskFull did not settle"
    );
    let rows = engine.index.search().rows(&fake.store).expect("rows");
    let report = rows
        .iter()
        .find(|row| row.path == "C:\\Users\\me\\Documents\\report final.docx")
        .expect("report final.docx answers");
    assert_eq!(
        report.kib, 777,
        "report final.docx stayed stale because partial DiskFull undid unit 0's committed pending set"
    );
}

/// A folder listed deep from a wake record earlier in a chunk must be listed again when an
/// ancestor's rule file changes later in the same chunk (D342, seed 464).
#[test]
fn a_child_listed_earlier_in_a_chunk_relists_when_an_ancestor_changes_rules() {
    let mut model = seeds_world(None);
    let mut fake = Fake::new(1);
    common::world::fake_of(&model, &mut fake.disk);
    let mut engine = open_as_model(&mut fake, &model, 256);
    assert!(
        rested_in(&mut engine, &mut fake, 512),
        "the seeds' world did not settle"
    );
    let keep = FsOp::Create {
        unit: 0,
        parent: names_of("Users\\me\\Projects\\app\\src"),
        name: utf16("keep.keep"),
        folder: false,
        kib: 1,
        hidden: false,
        content: Vec::new(),
    };
    assert!(fake.disk.apply(&keep, 1_800_000_000));
    assert!(
        rested_in(&mut engine, &mut fake, 64),
        "keep.keep did not settle"
    );
    let keep_path = "C:\\Users\\me\\Projects\\app\\src\\keep.keep".to_string();
    assert!(
        paths(&engine.index, &fake).contains(&keep_path),
        "keep.keep did not answer before the ancestor rule"
    );
    // Start a compare crawl on unit 0, write an ancestor `.ignore` without a wake record so
    // `Compare` discovers it, and emit a wake rule change on `src` so `Wake` lists `src` deep
    // earlier in the exact same chunk under the stale cached rules.
    model.scope.skips.hidden = false;
    engine
        .apply_scope(&mut fake, scope_of_model(&model), filters_of_model(&model))
        .expect("start compare");
    let ancestor = FsOp::Create {
        unit: 0,
        parent: names_of("Users\\me"),
        name: utf16(".ignore"),
        folder: false,
        kib: 1,
        hidden: false,
        content: b"*.keep\n".to_vec(),
    };
    assert!(fake.disk.apply(&ancestor, 1_800_000_001));
    fake.disk.unit_mut(0).expect("unit 0").journal.roll_back(1);
    let child_rule = FsOp::Create {
        unit: 0,
        parent: names_of("Users\\me\\Projects\\app\\src"),
        name: utf16(".ignore"),
        folder: false,
        kib: 1,
        hidden: false,
        content: b"unrelated\n".to_vec(),
    };
    assert!(fake.disk.apply(&child_rule, 1_800_000_002));
    assert!(
        rested_in(&mut engine, &mut fake, 64),
        "chunk with wake child and compare ancestor did not rest"
    );
    assert!(
        !paths(&engine.index, &fake).contains(&keep_path),
        "keep.keep stayed indexed after its ancestor's .ignore changed later in the same chunk"
    );
}

/// An unlearned rule-input folder (`app\.git\info` busy at reopen) that disappears before
/// `relearn` probes it again must re-read its repository's exclude and re-list it deep, and a
/// summon with unlearned folders must arm the retry timer so `relearn` runs (D342, seed 631).
#[test]
fn an_unlearned_rule_folder_found_gone_rereads_its_repository() {
    let model = seeds_world(None);
    let mut fake = Fake::new(1);
    common::world::fake_of(&model, &mut fake.disk);
    let mut engine = open_as_model(&mut fake, &model, 16);
    assert!(
        rested_in(&mut engine, &mut fake, 512),
        "the seeds' world did not settle"
    );
    let main_path = "C:\\Users\\me\\Projects\\app\\src\\main.rs".to_string();
    assert!(
        paths(&engine.index, &fake).contains(&main_path),
        "main.rs did not answer at the start"
    );
    let exclude = names_of("Users\\me\\Projects\\app\\.git\\info\\exclude");
    assert!(fake.disk.apply(
        &FsOp::Content {
            unit: 0,
            path: exclude,
            content: b"secret*\nmain.rs\n".to_vec(),
        },
        1_800_000_000,
    ));
    assert!(
        rested_in(&mut engine, &mut fake, 256),
        "the exclude edit did not settle"
    );
    assert!(
        !paths(&engine.index, &fake).contains(&main_path),
        "main.rs still answered after being added to exclude"
    );
    // Reopen while `app\.git\info` is busy so its watch goes into `unlearned`.
    let info = names_of("Users\\me\\Projects\\app\\.git\\info");
    assert!(
        fake.disk.hold_busy(0, &info, u64::MAX, false).is_some(),
        "app\\.git\\info was not held busy"
    );
    let mut engine = reopened_as_model(&mut fake, engine, &model);
    assert!(
        rested_in(&mut engine, &mut fake, 256),
        "reopen with busy info did not settle"
    );
    // While `app\.git\info` is unlearned, a summon must arm the retry timer.
    fake.clock.timer = None;
    engine.summon(&mut fake).expect("summon while unlearned");
    assert!(
        fake.clock.timer.is_some(),
        "summon did not arm the retry timer while unlearned rule folders waited"
    );
    // Delete `app\.git\info` (no watch hears `.git`'s child delete because `.git` is own-only),
    // clear busy, and run a wake so `relearn` finds `info` gone and re-reads `app`'s exclude.
    assert!(fake.disk.apply(
        &FsOp::Delete {
            unit: 0,
            path: info,
        },
        1_800_000_001,
    ));
    fake.disk.unit_mut(0).expect("unit 0").busy.clear();
    assert!(
        rested_in(&mut engine, &mut fake, 256),
        "relearn after delete did not settle"
    );
    assert!(
        paths(&engine.index, &fake).contains(&main_path),
        "main.rs stayed hidden after relearn found app\\.git\\info gone"
    );
}

/// A watch record naming a child by its 8.3 alias under a placeholder on a named root's way
/// cannot expand from the placeholder's empty listing, so the placeholder's probed named-root
/// children must be listed directly (D342, seed 788).
#[test]
fn an_83_alias_watch_record_under_a_placeholder_lists_its_probed_named_root() {
    let mut model = seeds_world(None);
    model.scope.roots.push("E:\\Stick\\Long Folder Name".into());
    let mut fake = Fake::new(1);
    common::world::fake_of(&model, &mut fake.disk);
    let mut engine = open_as_model(&mut fake, &model, 16);
    assert!(
        rested_in(&mut engine, &mut fake, 512),
        "the seeds' world did not settle"
    );
    let file_path = "E:\\Stick\\Long Folder Name\\a b c.txt".to_string();
    assert!(
        paths(&engine.index, &fake).contains(&file_path),
        "a b c.txt did not answer at the start"
    );
    assert!(fake.disk.apply(
        &FsOp::Recall {
            unit: 2,
            path: names_of("Stick"),
            on: true,
        },
        1_800_000_000,
    ));
    assert!(
        rested_in(&mut engine, &mut fake, 256),
        "placeholder recall did not settle"
    );
    assert!(
        paths(&engine.index, &fake).contains(&file_path),
        "a b c.txt stopped answering under the placeholder named root"
    );
    let folder = names_of("Stick\\Long Folder Name");
    let alias = fake
        .disk
        .node(2, &folder)
        .and_then(|node| node.short.clone())
        .expect("Long Folder Name has an 8.3 alias");
    assert!(fake.disk.apply(
        &FsOp::Refused {
            unit: 2,
            path: folder,
            on: true,
            record: false,
        },
        1_800_000_001,
    ));
    fake.disk.unit_mut(2).expect("E:").watch.push(
        vec![utf16("Stick"), alias],
        flashrail_index::platform::fake::watch::WatchAction::Modified,
        true,
    );
    assert!(
        rested_in(&mut engine, &mut fake, 256),
        "alias watch record under placeholder did not settle"
    );
    assert!(
        !paths(&engine.index, &fake).contains(&file_path),
        "a b c.txt kept answering after its named root became refused under an 8.3 alias record"
    );
}

/// A placeholder (or link) whose exclusion is removed is never entered by `current_tree`, so its
/// open parent must owe a listing alone to pick up changes (time, kind, deletion) whose records
/// were dropped while it was excluded, without recalling or touching the placeholder (D342,
/// seed 990).
#[test]
fn a_placeholder_back_from_an_exclusion_updates_its_time_from_its_parent() {
    let mut model = seeds_world(None);
    let mut fake = Fake::new(1);
    common::world::fake_of(&model, &mut fake.disk);
    let mut engine = open_as_model(&mut fake, &model, 16);
    assert!(
        rested_in(&mut engine, &mut fake, 512),
        "the seeds' world did not settle"
    );
    let cloud = names_of("Cloud");
    assert!(fake.disk.apply(
        &FsOp::Create {
            unit: 1,
            parent: Vec::new(),
            name: utf16("Cloud"),
            folder: true,
            kib: 0,
            hidden: false,
            content: Vec::new(),
        },
        1_800_000_000,
    ));
    assert!(fake.disk.apply(
        &FsOp::Recall {
            unit: 1,
            path: cloud.clone(),
            on: true,
        },
        1_800_000_001,
    ));
    assert!(fake.disk.apply(
        &FsOp::Refused {
            unit: 1,
            path: cloud.clone(),
            on: true,
            record: true,
        },
        1_800_000_002,
    ));
    assert!(
        rested_in(&mut engine, &mut fake, 256),
        "placeholder + refused setup did not settle"
    );
    let time_of_cloud = |engine: &Engine, fake: &Fake| {
        answered(&engine.index, fake)
            .into_iter()
            .find(|(unit, path, ..)| *unit == 1 && path == "D:\\Cloud")
            .map(|(_, _, _, _, time)| time)
    };
    let before = time_of_cloud(&engine, &fake).expect("D:\\Cloud answers before exclusion");
    // Exclude D:\Cloud, create a file inside it (moving its disk time while its record is dropped),
    // then remove the exclusion.
    model.scope.excluded.push("D:\\Cloud".into());
    engine
        .apply_scope(&mut fake, scope_of_model(&model), filters_of_model(&model))
        .expect("exclude Cloud");
    assert!(
        rested_in(&mut engine, &mut fake, 64),
        "exclusion did not settle"
    );
    assert!(
        time_of_cloud(&engine, &fake).is_none(),
        "D:\\Cloud still answered while excluded"
    );
    let new_time = 1_800_000_999u32;
    assert!(fake.disk.apply(
        &FsOp::Create {
            unit: 1,
            parent: cloud,
            name: utf16("inside.txt"),
            folder: false,
            kib: 1,
            hidden: false,
            content: Vec::new(),
        },
        new_time,
    ));
    assert!(
        rested_in(&mut engine, &mut fake, 64),
        "create inside excluded placeholder did not settle"
    );
    model.scope.excluded.pop();
    engine
        .apply_scope(&mut fake, scope_of_model(&model), filters_of_model(&model))
        .expect("un-exclude Cloud");
    assert!(
        rested_in(&mut engine, &mut fake, 256),
        "un-excluded placeholder did not settle"
    );
    let after = time_of_cloud(&engine, &fake).expect("D:\\Cloud answers after un-exclusion");
    assert_ne!(before, new_time);
    assert_eq!(
        after, new_time,
        "D:\\Cloud kept its stale pre-exclusion time {after} instead of {new_time}"
    );
}

/// A shallow wake listing a folder whose pending entry owes a deep walk (from an earlier busy
/// probe during a compare crawl) must not wipe `deep = true` or downgrade the pending entry to
/// shallow (D342, seed 749).
#[test]
fn a_shallow_wake_does_not_clear_a_deep_pending_entry() {
    let mut model = seeds_world(None);
    model.scope.roots.push("E:\\Stick\\Long Folder Name".into());
    let mut fake = Fake::new(1);
    common::world::fake_of(&model, &mut fake.disk);
    let mut engine = open_as_model(&mut fake, &model, 16);
    assert!(
        rested_in(&mut engine, &mut fake, 512),
        "the seeds' world did not settle"
    );
    assert!(fake.disk.apply(
        &FsOp::Recall {
            unit: 2,
            path: names_of("Stick"),
            on: true,
        },
        1_800_000_000,
    ));
    assert!(
        rested_in(&mut engine, &mut fake, 256),
        "placeholder recall did not settle"
    );
    // Hold `E:\Stick\Long Folder Name` busy, then trigger a compare crawl on E: so `E:\Stick`'s
    // probe returns Busy and puts `E:\Stick` in `pending` with `deep = true`.
    let named = names_of("Stick\\Long Folder Name");
    assert!(
        fake.disk.hold_busy(2, &named, u64::MAX, false).is_some(),
        "Long Folder Name was not held busy"
    );
    model.scope.skips.hidden = false;
    engine
        .apply_scope(&mut fake, scope_of_model(&model), filters_of_model(&model))
        .expect("start compare");
    assert!(
        rested_in(&mut engine, &mut fake, 256),
        "compare crawl with busy probe did not settle"
    );
    // Add a file inside `Long Folder Name` (its watch event is not delivered directly because
    // we clear the watch queue after creating it, modeling a WatchOverflow / dropped event),
    // then push a shallow Modified event on `E:\Stick` while `Long Folder Name` is still busy.
    assert!(fake.disk.apply(
        &FsOp::Create {
            unit: 2,
            parent: named,
            name: utf16("added.txt"),
            folder: false,
            kib: 1,
            hidden: false,
            content: Vec::new(),
        },
        1_800_000_001,
    ));
    fake.disk.unit_mut(2).expect("E:").watch.records.clear();
    fake.disk.unit_mut(2).expect("E:").watch.push(
        names_of("Stick"),
        flashrail_index::platform::fake::watch::WatchAction::Modified,
        true,
    );
    assert!(
        rested_in(&mut engine, &mut fake, 64),
        "shallow wake on Stick while probe busy did not settle"
    );
    // Free `Long Folder Name`, summon so `E:\Stick`'s pending retry runs, and verify it walks
    // deep into `Long Folder Name` and indexes `added.txt`.
    fake.disk.unit_mut(2).expect("E:").busy.clear();
    engine.summon(&mut fake).expect("summon");
    assert!(
        rested_in(&mut engine, &mut fake, 256),
        "retry after busy cleared did not settle"
    );
    let added = "E:\\Stick\\Long Folder Name\\added.txt".to_string();
    assert!(
        paths(&engine.index, &fake).contains(&added),
        "added.txt stayed missing after a shallow wake downgraded Stick's deep pending entry"
    );
}

// ------------------------------------------------------------------ C5d: E-cases (K21, K23-K26)

/// K21: a busy probe keeps a `Probe(kib=0)` debt through a rewrite, a rebuild, and a reopen; a
/// probe reporting another place is gone and rests; a refused probe writes `Probe(kib=1)`, leaves
/// no debt, rests, and is asked once at each open (SECTION-SCOPE 3.2, D329 item 1).
#[test]
fn a_probe_that_was_busy_is_asked_again() {
    let busy_root = Scope {
        roots: vec!["C:\\".into(), "C:\\Hold\\Target".into()],
        ..scope()
    };
    let mut fake = Fake::new(1);
    let mut hold = dir("Hold", 2, vec![dir("Target", 3, vec![leaf("found.txt")])]);
    hold.recall = true;
    fake.disk.add_unit(
        0,
        "C:",
        SourceKind::Journal,
        dir("", 1, vec![hold, dir("Other", 4, vec![])]),
    );
    let target = names_of("Hold\\Target");
    assert!(
        fake.disk.hold_busy(0, &target, u64::MAX, false).is_some(),
        "Target was not held busy"
    );
    let mut engine = engine_on(&mut fake, busy_root.clone(), 16);
    assert!(rested_in(&mut engine, &mut fake, 128), "open did not rest");
    assert!(
        engine.index.tree(0).expect("tree").owes(2),
        "Hold did not owe a busy Probe debt"
    );
    // Survives a rewrite, a rebuild, and a reopen while Target stays busy.
    engine.index.start(false);
    assert!(
        rested_in(&mut engine, &mut fake, 128),
        "rewrite did not rest"
    );
    assert!(
        engine.index.tree(0).expect("tree").owes(2),
        "busy Probe debt lost across rewrite"
    );
    engine.index.start(true);
    assert!(
        rested_in(&mut engine, &mut fake, 128),
        "rebuild did not rest"
    );
    assert!(
        engine.index.tree(0).expect("tree").owes(2),
        "busy Probe debt lost across rebuild"
    );
    drop(engine);
    fake.store.stop(StopKind::Kill);
    fake.store.reopen();
    fake.process_ended();
    let mut engine = engine_on(&mut fake, busy_root.clone(), 16);
    assert!(
        rested_in(&mut engine, &mut fake, 128),
        "reopen did not rest"
    );
    assert!(
        engine.index.tree(0).expect("tree").owes(2),
        "busy Probe debt lost across reopen"
    );
    // Free Target -> probe succeeds and found.txt answers.
    fake.disk.unit_mut(0).expect("C:").busy.clear();
    engine.summon(&mut fake).expect("summon");
    assert!(rested_in(&mut engine, &mut fake, 128), "free did not rest");
    assert!(
        !engine.index.tree(0).expect("tree").owes(2),
        "Hold still owed after Target opened"
    );
    assert!(
        paths(&engine.index, &fake).contains(&"C:\\Hold\\Target\\found.txt".to_string()),
        "Target's file did not answer after busy probe freed"
    );

    // Form 2: a probe reporting another place is treated as gone and rests with no debt.
    let mut fake = Fake::new(2);
    let mut hold = dir("Hold", 2, vec![dir("Target", 3, vec![leaf("found.txt")])]);
    hold.recall = true;
    fake.disk
        .add_unit(0, "C:", SourceKind::Journal, dir("", 1, vec![hold]));
    fake.elsewhere.insert((0, 3), names_of("Elsewhere\\Target"));
    let mut engine = engine_on(&mut fake, busy_root.clone(), 16);
    assert!(
        rested_in(&mut engine, &mut fake, 128),
        "elsewhere did not rest"
    );
    assert!(
        !engine.index.tree(0).expect("tree").owes(2),
        "a probe opened elsewhere left a debt"
    );
    assert!(
        !paths(&engine.index, &fake).contains(&"C:\\Hold\\Target\\found.txt".to_string()),
        "a probe opened elsewhere answered"
    );

    // Form 3: a refused probe writes Probe(kib=1), leaves NO debt, rests, and is asked once per open.
    let mut fake = Fake::new(3);
    let mut hold = dir("Hold", 2, vec![dir("Target", 3, vec![leaf("secret.txt")])]);
    hold.recall = true;
    fake.disk
        .add_unit(0, "C:", SourceKind::Journal, dir("", 1, vec![hold]));
    fake.probe_refused.insert((0, 3));
    let mut engine = engine_on(&mut fake, busy_root.clone(), 16);
    assert!(
        rested_in(&mut engine, &mut fake, 128),
        "refused probe did not rest"
    );
    let hold_content = engine
        .index
        .tables(0)
        .expect("tables")
        .read(&fake.store)
        .expect("a read")
        .content(2)
        .expect("Hold's content");
    assert!(
        hold_content
            .iter()
            .any(|entry| entry.kind == Kind::Probe && entry.kib == 1),
        "refused probe did not write Probe(kib=1): {hold_content:?}"
    );
    let tree = engine.index.tree(0).expect("tree");
    assert!(
        !tree.owes(2) && tree.ways.is_empty(),
        "a refused Probe left a debt: owed={:?} ways={:?}",
        tree.owed,
        tree.ways
    );
    // Unrefuse without a record: wakes do not re-probe Hold while open, but reopen asks Hold once.
    fake.probe_refused.remove(&(0, 3));
    engine.summon(&mut fake).expect("summon");
    assert!(
        rested_in(&mut engine, &mut fake, 32),
        "resting refused probe woke"
    );
    assert!(
        !paths(&engine.index, &fake).contains(&"C:\\Hold\\Target\\secret.txt".to_string()),
        "refused probe polled before reopen"
    );
    drop(engine);
    fake.store.stop(StopKind::Kill);
    fake.store.reopen();
    fake.process_ended();
    let mut engine = engine_on(&mut fake, busy_root, 16);
    assert!(
        rested_in(&mut engine, &mut fake, 128),
        "reopen after unrefuse did not rest"
    );
    assert!(
        paths(&engine.index, &fake).contains(&"C:\\Hold\\Target\\secret.txt".to_string()),
        "reopen did not ask Hold for its refused Probe"
    );
}

/// K23: header-only records kept while a busy folder keeps a debt alive mark a rebuild through the
/// real follower once `Bounds.kept` is reached (SECTION-SCOPE 2.5, 6.1).
#[test]
fn kept_records_mark_a_rebuild() {
    let mut fake = Fake::new(1);
    let mut sub = Vec::new();
    for at in 0..10u128 {
        sub.push(dir(&format!("F{at:02}"), 10 + at, vec![leaf("a.txt")]));
    }
    fake.disk.add_unit(
        0,
        "C:",
        SourceKind::Journal,
        dir(
            "",
            1,
            vec![dir("E", 2, sub), dir("Stuck", 99, vec![leaf("b.txt")])],
        ),
    );
    let bounds = Bounds {
        growth: 4096,
        kept: 4,
        chunk_folders: 16,
        ..Bounds::FULL
    };
    let mut engine = Engine::open(&mut fake, 1, scope(), Inputs::default(), bounds).expect("open");
    assert!(
        rested_in(&mut engine, &mut fake, 128),
        "initial crawl did not rest"
    );
    // Build a base first so `built` advances on the marked rebuild.
    engine.index.start(true);
    assert!(
        rested_in(&mut engine, &mut fake, 128),
        "initial rebuild did not rest"
    );
    let built = engine.index.pair(0).expect("pair").0;
    // Hold Stuck busy, touch it so it becomes owed and cannot pay while E is excluded & un-excluded.
    assert!(
        fake.disk
            .hold_busy(0, &names_of("Stuck"), u64::MAX, false)
            .is_some(),
        "Stuck held busy"
    );
    engine
        .apply_scope(
            &mut fake,
            excluding(&["C:\\Stuck", "C:\\E"]),
            Filters::default(),
        )
        .expect("exclude");
    engine
        .apply_scope(&mut fake, scope(), Filters::default())
        .expect("un-exclude");
    assert!(
        rested_in(&mut engine, &mut fake, 256),
        "re-list did not rest"
    );
    assert!(
        engine.index.tree(0).expect("tree").owes(99),
        "Stuck is not owed"
    );
    // Past quiet (60 s) + 5 min idle: a wake starts the kept-marked rebuild.
    fake.clock.advance(6 * 60 * 1_000);
    fake.person.last_input_ms = 0;
    assert_ne!(engine.wake(&mut fake), Woke::Died);
    assert!(
        matches!(engine.index.job(), Some(index::Job::Rebuild { .. })),
        "kept records through Engine did not start a marked rebuild"
    );
    assert!(
        rested_in(&mut engine, &mut fake, 256),
        "marked rebuild did not finish"
    );
    assert_eq!(
        engine.index.pair(0).expect("pair").0,
        built + 1,
        "kept-marked rebuild did not switch to a new base"
    );
}

/// K24: marked rebuilds start once under every gate: idle 4 vs 5 min, full screen (even past 24 h),
/// 24 h anchored to the first mark despite an edit at 20 h, 60 s quiet, undo, battery saver,
/// memory pressure, disk full (precheck refusal arms no timer), launcher shown, a wake of another
/// unit starts it, and an unmarked index makes zero `idle_for`/`full_screen` calls
/// (SECTION-SCOPE 6.1, 6.2, D325).
#[test]
fn marks_start_once() {
    use flashrail_index::platform::fake::memory::{windows_reading, FakeProbe};
    let mut fake = Fake::new(1);
    let mut files = Vec::new();
    for at in 0..80 {
        files.push(leaf(&format!("f{at:03}.txt")));
    }
    fake.disk.add_unit(
        0,
        "C:",
        SourceKind::Journal,
        dir(
            "",
            1,
            vec![dir("Big", 2, files), dir("Keep", 3, vec![leaf("k.txt")])],
        ),
    );
    fake.disk.add_unit(
        1,
        "D:",
        SourceKind::Journal,
        dir("", 10, vec![leaf("d.txt")]),
    );
    let bounds = Bounds {
        growth: 4096,
        marked: 64,
        chunk_folders: 64,
        ..Bounds::FULL
    };
    let mut engine = Engine::open(
        &mut fake,
        1,
        Scope {
            roots: vec!["C:\\".into(), "D:\\".into()],
            ..scope()
        },
        Inputs::default(),
        bounds,
    )
    .expect("open");
    assert!(rested_in(&mut engine, &mut fake, 128), "open did not rest");
    // Unmarked index: wakes make 0 `idle_for` and 0 `full_screen` calls.
    fake.person.idle_asked = 0;
    fake.person.full_screen_asked = 0;
    fake.clock.advance(10 * 60 * 1_000);
    let _ = engine.wake(&mut fake);
    assert_eq!(fake.person.idle_asked, 0, "unmarked index called idle_for");
    assert_eq!(
        fake.person.full_screen_asked, 0,
        "unmarked index called full_screen"
    );

    // Build a base so Big's 80 entries live in base (hiding them marks `hidden >= 64` without
    // setting `purge` when Big is simply deleted/hidden, or wait: use exclusion for hidden mark
    // by deleting 70 files in Big so dead_count >= 64 with no purge!).
    engine.index.start(true);
    assert!(
        rested_in(&mut engine, &mut fake, 128),
        "base build did not rest"
    );
    // Keep the person active at the keyboard while deleting so the hidden mark does not start
    // during `rested_in`.
    fake.person.last_input_ms = fake.clock.millis;
    for at in 0..70 {
        assert!(fake.disk.apply(
            &FsOp::Delete {
                unit: 0,
                path: names_of(&format!("Big\\f{at:03}.txt")),
            },
            1_800_000_000 + at,
        ));
    }
    assert!(
        rested_in(&mut engine, &mut fake, 128),
        "deletes did not rest"
    );
    assert!(
        engine.index.tree(0).expect("tree").dead_count >= 70,
        "deletes did not leave at least 70 dead entries marked"
    );
    let built = engine.index.pair(0).expect("pair").0;
    // Mark first seen now (`hidden_since` anchored here).
    fake.person.last_input_ms = fake.clock.millis;
    // 1. Inside 60 s quiet after a scope change: blocked.
    engine
        .apply_scope(
            &mut fake,
            Scope {
                roots: vec!["C:\\".into(), "D:\\".into()],
                excluded: vec!["C:\\NoSuch".into()],
                ..scope()
            },
            Filters::default(),
        )
        .expect("scope touch");
    fake.clock.advance(30_000);
    fake.person.last_input_ms = fake.clock.millis;
    let _ = engine.wake(&mut fake);
    assert!(engine.index.job().is_none(), "started inside 60 s quiet");

    // 2. Past quiet, idle 4 minutes (< 5 min): does NOT start.
    fake.clock.advance(60_000);
    fake.person.last_input_ms = fake.clock.millis;
    fake.clock.advance(4 * 60 * 1_000);
    let _ = engine.wake(&mut fake);
    assert!(engine.index.job().is_none(), "started at 4 min idle");

    // 3. Past 20 h with a fresh non-idle edit every 20 h: at 20 h active, still waits; at 24 h
    // from the FIRST mark (4 h later), full_screen STILL blocks it!
    fake.clock.advance(20 * 3_600 * 1_000);
    fake.person.last_input_ms = fake.clock.millis;
    assert!(fake.disk.apply(
        &FsOp::Touch {
            unit: 0,
            path: names_of("Keep\\k.txt"),
        },
        1_800_001_000,
    ));
    assert!(
        rested_in(&mut engine, &mut fake, 64),
        "20h touch did not rest"
    );
    assert!(engine.index.job().is_none(), "started at 20 h while active");

    fake.clock.advance(5 * 3_600 * 1_000); // now > 24 h since first mark
    fake.person.last_input_ms = fake.clock.millis; // still active!
                                                   // Full screen blocks even past 24 h.
    fake.person.full_screen = true;
    let _ = engine.wake(&mut fake);
    assert!(
        engine.index.job().is_none(),
        "started under full screen past 24 h"
    );
    fake.person.full_screen = false;
    // Battery saver blocks.
    fake.power.set(true);
    let _ = engine.wake(&mut fake);
    assert!(engine.index.job().is_none(), "started under battery saver");
    fake.power.set(false);
    // Shown blocks.
    engine.summon(&mut fake).expect("summon");
    let _ = engine.wake(&mut fake);
    assert!(engine.index.job().is_none(), "started while shown");
    engine.hide(&mut fake);
    // Memory Pressure blocks, then 3 calm readings return hysteresis to Calm while low disk space
    // holds precheck refusal (which records a failure and arms NO timer).
    fake.probe = FakeProbe::new(vec![windows_reading(95, 4)]);
    let _ = engine.wake(&mut fake);
    assert!(
        engine.index.job().is_none(),
        "started under memory pressure"
    );
    fake.store.free_bytes = Some(1);
    fake.probe = FakeProbe::new(vec![windows_reading(20, 64)]);
    fake.clock.timer = None;
    for _ in 0..4 {
        let _ = engine.wake(&mut fake);
    }
    assert!(
        engine.index.job().is_none(),
        "started past precheck refusal"
    );
    assert!(
        engine.index.retry_state(0).consecutive_refusals >= 1,
        "precheck refusal was not reached"
    );
    assert!(
        fake.clock.timer.is_none(),
        "precheck refusal armed a retry timer: {:?}",
        fake.clock.timer
    );
    fake.store.free_bytes = None;
    // Past the precheck failure backoff, still active at the keyboard.
    fake.clock.advance(2 * 60 * 60 * 1_000);
    fake.person.last_input_ms = fake.clock.millis;

    // 4. A wake triggered by an edit on unit 1 (D:) starts unit 0's marked rebuild (still active,
    // past 24 h from the first mark despite the edit at 20 h!).
    assert!(fake.disk.apply(
        &FsOp::Touch {
            unit: 1,
            path: names_of("d.txt"),
        },
        1_800_002_000,
    ));
    let _ = engine.wake(&mut fake);
    assert!(
        matches!(
            engine.index.job(),
            Some(index::Job::Rebuild { unit: 0, .. })
        ),
        "wake of another unit past 24 h (with 20 h edit) did not start unit 0's marked rebuild"
    );
    assert!(
        rested_in(&mut engine, &mut fake, 256),
        "marked rebuild did not finish"
    );
    assert_eq!(engine.index.pair(0).expect("pair").0, built + 1);

    // 5. Undo cancels a purge mark, and idle 5 min starts a fresh hidden mark.
    engine
        .apply_scope(
            &mut fake,
            Scope {
                roots: vec!["C:\\".into(), "D:\\".into()],
                excluded: vec!["C:\\Keep".into()],
                ..scope()
            },
            Filters::default(),
        )
        .expect("exclude Keep");
    assert_eq!(engine.index.unit_scope(0).expect("scope").purge.len(), 1);
    engine
        .apply_scope(
            &mut fake,
            Scope {
                roots: vec!["C:\\".into(), "D:\\".into()],
                ..scope()
            },
            Filters::default(),
        )
        .expect("undo Keep exclusion");
    assert_eq!(
        engine.index.unit_scope(0).expect("scope").purge.len(),
        0,
        "undoing an exclusion did not clear its purge mark"
    );
}

/// K25: a way folder below an excluded ancestor keeps only the chain to its named root and
/// admitted rule files, writing none of its sibling files through the real follower (S15).
#[test]
fn a_way_folder_s_files_write_nothing() {
    let mut fake = Fake::new(1);
    fake.disk.add_unit(
        0,
        "C:",
        SourceKind::Journal,
        dir(
            "",
            1,
            vec![dir(
                "AppData",
                2,
                vec![
                    leaf("sibling.txt"),
                    dir(
                        "Roaming",
                        3,
                        vec![
                            leaf("noise.dat"),
                            dir("User", 4, vec![leaf("settings.json")]),
                        ],
                    ),
                ],
            )],
        ),
    );
    let s = Scope {
        roots: vec!["C:\\".into(), "C:\\AppData\\Roaming\\User".into()],
        excluded: vec!["C:\\AppData".into()],
        ..scope()
    };
    let mut engine = engine_on(&mut fake, s, 16);
    assert!(
        rested_in(&mut engine, &mut fake, 128),
        "way crawl did not rest"
    );
    assert_eq!(
        paths(&engine.index, &fake),
        ["C:\\AppData\\Roaming\\User\\settings.json"]
    );
    let tables = engine.index.tables(0).expect("tables");
    let read = tables.read(&fake.store).expect("read");
    for key in [2u64, 3u64] {
        let kept: Vec<String> = read
            .content(key)
            .expect("way folder content")
            .into_iter()
            .map(|e| String::from_utf8_lossy(&e.name).into_owned())
            .collect();
        assert!(
            !kept.iter().any(|n| n == "sibling.txt" || n == "noise.dat"),
            "way folder {key} stored sibling files: {kept:?}"
        );
    }
}

/// K26: adding an exclusion stops its rows on `apply_scope`'s own publish with zero lister calls
/// (SECTION-SCOPE 3.1, 4).
#[test]
fn an_added_exclusion_stops_its_rows_with_no_listing() {
    let mut fake = small(SourceKind::Journal);
    let mut engine = engine_on(&mut fake, scope(), 16);
    assert!(rested_in(&mut engine, &mut fake, 128), "open did not rest");
    assert!(
        paths(&engine.index, &fake).contains(&"C:\\A\\a.txt".to_string()),
        "C:\\A\\a.txt did not answer before exclusion"
    );
    fake.calls = Some(Vec::new());
    engine
        .apply_scope(&mut fake, excluding(&["C:\\A"]), Filters::default())
        .expect("exclude A");
    assert!(
        !paths(&engine.index, &fake).contains(&"C:\\A\\a.txt".to_string()),
        "C:\\A\\a.txt still answered immediately after apply_scope"
    );
    assert!(
        rested_in(&mut engine, &mut fake, 32),
        "exclusion did not rest"
    );
    assert!(
        listed(&fake).is_empty(),
        "adding an exclusion listed folders: {:?}",
        listed(&fake)
    );
}

// ------------------------------------------------------------------ C5d2: E-cases (K1, K2, K9, K10 hide-unhide, K11, E36)

fn w(name: &str) -> Vec<u16> {
    name.encode_utf16().collect()
}

/// K1: a nested root stays answering through every scope change (Way, ordinary, link, placeholder,
/// refused between), and across a rewrite, a rebuild, and a reopen (SECTION-SCOPE 9, 10).
#[test]
fn a_nested_root_stays_through_every_scope_change() {
    let mut fake = Fake::new(1);
    let mut lnk = dir("Lnk", 20, vec![dir("R3", 21, vec![leaf("r3.txt")])]);
    lnk.reparse = true;
    let mut hold = dir("Hold", 30, vec![dir("R4", 31, vec![leaf("r4.txt")])]);
    hold.recall = true;
    let mut deny = dir("Deny", 40, vec![dir("R5", 41, vec![leaf("r5.txt")])]);
    deny.refused = true;
    fake.disk.add_unit(
        0,
        "C:",
        SourceKind::Journal,
        dir(
            "",
            1,
            vec![
                dir(
                    "Excl",
                    2,
                    vec![
                        leaf("excl.txt"),
                        dir(
                            "Way",
                            3,
                            vec![leaf("way.txt"), dir("R1", 4, vec![leaf("r1.txt")])],
                        ),
                    ],
                ),
                dir(
                    "Top",
                    10,
                    vec![
                        leaf("top.txt"),
                        dir(
                            "Mid",
                            11,
                            vec![leaf("mid.txt"), dir("R2", 12, vec![leaf("r2.txt")])],
                        ),
                    ],
                ),
                lnk,
                hold,
                deny,
                dir("Other", 50, vec![leaf("other.txt")]),
            ],
        ),
    );
    let base_scope = Scope {
        roots: vec![
            "C:\\".into(),
            "C:\\Excl\\Way\\R1".into(),
            "C:\\Top\\Mid\\R2".into(),
            "C:\\Lnk\\R3".into(),
            "C:\\Hold\\R4".into(),
            "C:\\Deny\\R5".into(),
        ],
        excluded: vec!["C:\\Excl".into()],
        ..scope()
    };
    let expected_roots = [
        "C:\\Excl\\Way\\R1\\r1.txt",
        "C:\\Top\\Mid\\R2\\r2.txt",
        "C:\\Lnk\\R3\\r3.txt",
        "C:\\Hold\\R4\\r4.txt",
        "C:\\Deny\\R5\\r5.txt",
    ];
    let check_roots = |index: &Index, fake: &Fake, phase: &str| {
        let got = paths(index, fake);
        for want in expected_roots {
            assert!(
                got.iter().any(|p| p == want),
                "{phase}: nested root row {want} missing from {got:?}"
            );
        }
        assert!(
            !got.iter()
                .any(|p| p == "C:\\Excl\\excl.txt" || p == "C:\\Excl\\Way\\way.txt"),
            "{phase}: excluded sibling leaked into {got:?}"
        );
    };

    let mut engine = engine_on(&mut fake, base_scope.clone(), 16);
    assert!(rested_in(&mut engine, &mut fake, 128), "open did not rest");
    check_roots(&engine.index, &fake, "initial");

    // Scope change 1: add and remove an unrelated exclusion.
    let mut with_other = base_scope.clone();
    with_other.excluded.push("C:\\Other".into());
    engine
        .apply_scope(&mut fake, with_other, Filters::default())
        .expect("exclude Other");
    check_roots(&engine.index, &fake, "exclude Other");
    assert!(rested_in(&mut engine, &mut fake, 64), "exclude Other rest");
    engine
        .apply_scope(&mut fake, base_scope.clone(), Filters::default())
        .expect("unexclude Other");
    check_roots(&engine.index, &fake, "unexclude Other");
    assert!(
        rested_in(&mut engine, &mut fake, 64),
        "unexclude Other rest"
    );

    // Scope change 2 (the ordinary form): exclude Top, then unexclude Top while Top stays busy
    // (blind) so Mid must pass as an ordinary folder leading to named root R2.
    let mut excl_top = base_scope.clone();
    excl_top.excluded.push("C:\\Top".into());
    engine
        .apply_scope(&mut fake, excl_top, Filters::default())
        .expect("exclude Top");
    check_roots(&engine.index, &fake, "exclude Top");
    assert!(rested_in(&mut engine, &mut fake, 64), "exclude Top rest");
    assert!(
        fake.disk
            .hold_busy(0, &names_of("Top"), u64::MAX, false)
            .is_some(),
        "Top was not held busy"
    );
    engine
        .apply_scope(&mut fake, base_scope.clone(), Filters::default())
        .expect("unexclude Top while busy");
    check_roots(&engine.index, &fake, "unexclude Top while Top blind");
    assert!(rested_in(&mut engine, &mut fake, 64), "unexclude Top rest");
    check_roots(&engine.index, &fake, "settled with Top blind");

    // Rewrite, rebuild, and reopen while Top stays busy and blind.
    engine.index.start(false);
    assert!(
        rested_in(&mut engine, &mut fake, 128),
        "rewrite did not rest"
    );
    check_roots(&engine.index, &fake, "after rewrite");
    engine.index.start(true);
    assert!(
        rested_in(&mut engine, &mut fake, 128),
        "rebuild did not rest"
    );
    check_roots(&engine.index, &fake, "after rebuild");

    drop(engine);
    fake.store.stop(StopKind::Kill);
    fake.store.reopen();
    fake.process_ended();
    let mut engine = engine_on(&mut fake, base_scope, 16);
    check_roots(&engine.index, &fake, "reopen first publish");
    assert!(
        rested_in(&mut engine, &mut fake, 128),
        "reopen did not rest"
    );
    check_roots(&engine.index, &fake, "reopen settled");

    // Free Top -> ordinary rows under Top and Mid answer again too.
    fake.disk.unit_mut(0).expect("C:").busy.clear();
    engine.summon(&mut fake).expect("summon");
    assert!(
        rested_in(&mut engine, &mut fake, 128),
        "free Top did not rest"
    );
    check_roots(&engine.index, &fake, "after Top freed");
    let got = paths(&engine.index, &fake);
    assert!(
        got.iter().any(|p| p == "C:\\Top\\top.txt")
            && got.iter().any(|p| p == "C:\\Top\\Mid\\mid.txt"),
        "ordinary rows below Top did not return after Top freed: {got:?}"
    );
}

/// K2: a scope change across two units survives a kill or power loss at every write, survives disk
/// full, applies to an absent unit, and under D342 keeps a flushed exclusion across a stop so an
/// undo around a stop re-lists edits made while stopped (SECTION-SCOPE 1.4, D342).
#[test]
fn a_scope_change_survives_a_stop_at_every_write() {
    let make_two_units = || {
        let mut fake = Fake::new(1);
        fake.disk.add_unit(
            0,
            "C:",
            SourceKind::Journal,
            dir(
                "",
                1,
                vec![dir("E", 2, vec![leaf("c.txt")]), leaf("c_top.txt")],
            ),
        );
        fake.disk.add_unit(
            1,
            "D:",
            SourceKind::Journal,
            dir(
                "",
                1,
                vec![dir("E", 2, vec![leaf("d.txt")]), leaf("d_top.txt")],
            ),
        );
        let open_scope = Scope {
            roots: vec!["C:\\".into(), "D:\\".into()],
            ..scope()
        };
        let mut engine = engine_on(&mut fake, open_scope.clone(), 16);
        assert!(
            rested_in(&mut engine, &mut fake, 128),
            "initial two-unit crawl"
        );
        drop(engine);
        fake.store.stop(StopKind::Kill);
        fake.store.reopen();
        fake.process_ended();
        (fake, open_scope)
    };

    let (base_fake, open_scope) = make_two_units();
    let excl_scope = Scope {
        roots: vec!["C:\\".into(), "D:\\".into()],
        excluded: vec!["C:\\E".into(), "D:\\E".into()],
        ..scope()
    };

    // Stop (Kill and PowerLoss) at every Write and Flush of applying the two-unit exclusion.
    use flashrail_index::platform::fake::store::WriteKind;
    for stop_kind in [StopKind::Kill, StopKind::PowerLoss] {
        for write_kind in [WriteKind::Write, WriteKind::Flush] {
            let mut reached = 0u32;
            for at in 0..32u32 {
                let mut fake = Fake::new(1);
                fake.disk = base_fake.disk.clone();
                fake.store = base_fake.store.clone();
                let mut engine = engine_on(&mut fake, open_scope.clone(), 16);
                assert!(rested_in(&mut engine, &mut fake, 64), "reopen baseline");
                fake.store.stop_at = Some((write_kind, at, stop_kind));
                let _ = engine.apply_scope(&mut fake, excl_scope.clone(), Filters::default());
                let stopped = fake.store.stopped;
                drop(engine);
                if !stopped {
                    break;
                }
                reached += 1;
                fake.store.reopen();
                fake.process_ended();
                let mut engine = engine_on(&mut fake, excl_scope.clone(), 16);
                let first = paths(&engine.index, &fake);
                assert!(
                    !first
                        .iter()
                        .any(|p| p == "C:\\E\\c.txt" || p == "D:\\E\\d.txt"),
                    "{stop_kind:?}/{write_kind:?}@{at}: excluded row answered on reopen: {first:?}"
                );
                assert!(rested_in(&mut engine, &mut fake, 128), "reopen rest");
                assert_eq!(
                    paths(&engine.index, &fake),
                    ["C:\\c_top.txt", "D:\\d_top.txt"],
                    "{stop_kind:?}/{write_kind:?}@{at}: wrong settled rows"
                );
            }
            assert!(
                reached > 0,
                "{stop_kind:?}/{write_kind:?}: stop_at never fired during apply_scope"
            );
        }
    }

    // Disk full throughout (growth 1 so every append must grow and fails with Full): old scope
    // stands durable, nothing judged by the new scope.
    {
        let mut fake = Fake::new(2);
        fake.disk.add_unit(
            0,
            "C:",
            SourceKind::Journal,
            dir(
                "",
                1,
                vec![dir("E", 2, vec![leaf("c.txt")]), leaf("c_top.txt")],
            ),
        );
        fake.disk.add_unit(
            1,
            "D:",
            SourceKind::Journal,
            dir(
                "",
                1,
                vec![dir("E", 2, vec![leaf("d.txt")]), leaf("d_top.txt")],
            ),
        );
        let bounds = Bounds {
            growth: 1,
            chunk_folders: 16,
            ..Bounds::FULL
        };
        let mut engine = Engine::open(&mut fake, 1, open_scope.clone(), Inputs::default(), bounds)
            .expect("open");
        assert!(rested_in(&mut engine, &mut fake, 128), "full baseline");
        fake.store.full = true;
        let _ = engine.apply_scope(&mut fake, excl_scope.clone(), Filters::default());
        drop(engine);
        fake.store.full = false;
        fake.store.stop(StopKind::Kill);
        fake.store.reopen();
        fake.process_ended();
        let engine = engine_on(&mut fake, open_scope.clone(), 16);
        let got = paths(&engine.index, &fake);
        assert!(
            got.iter().any(|p| p == "C:\\E\\c.txt") && got.iter().any(|p| p == "D:\\E\\d.txt"),
            "disk-full scope change damaged durable old scope: {got:?}"
        );
    }

    // Absent unit: exclusion applied while D: is absent still holds when D: returns after a stop.
    {
        let mut fake = Fake::new(3);
        fake.disk = base_fake.disk.clone();
        fake.store = base_fake.store.clone();
        let mut engine = engine_on(&mut fake, open_scope.clone(), 16);
        assert!(rested_in(&mut engine, &mut fake, 64), "absent baseline");
        assert!(fake
            .disk
            .apply(&FsOp::Present { unit: 1, on: false }, 1_800_000_000));
        engine.volumes_changed(&mut fake).expect("D: absent");
        engine
            .apply_scope(&mut fake, excl_scope.clone(), Filters::default())
            .expect("exclude while D: absent");
        assert!(rested_in(&mut engine, &mut fake, 64), "exclude absent rest");
        drop(engine);
        fake.store.stop(StopKind::Kill);
        fake.store.reopen();
        fake.process_ended();
        assert!(fake
            .disk
            .apply(&FsOp::Present { unit: 1, on: true }, 1_800_000_010));
        let engine = engine_on(&mut fake, excl_scope.clone(), 16);
        assert!(
            !paths(&engine.index, &fake)
                .iter()
                .any(|p| p == "D:\\E\\d.txt"),
            "D:\\E\\d.txt leaked on return after exclusion while absent"
        );
    }

    // D342: exclusion added and flushed, stopped, edited while stopped, and undone before reopen.
    // While C:\E is busy on reopen, stale c.txt must not answer; once freed, c2.txt answers.
    {
        let mut fake = Fake::new(4);
        fake.disk = base_fake.disk.clone();
        fake.store = base_fake.store.clone();
        let mut engine = engine_on(&mut fake, open_scope.clone(), 16);
        assert!(rested_in(&mut engine, &mut fake, 64), "d342 baseline");
        engine
            .apply_scope(&mut fake, excl_scope, Filters::default())
            .expect("flush exclusion");
        drop(engine);
        fake.store.stop(StopKind::Kill);
        fake.store.reopen();
        fake.process_ended();
        assert!(fake.disk.apply(
            &FsOp::Delete {
                unit: 0,
                path: names_of("E\\c.txt"),
            },
            1_800_000_020,
        ));
        assert!(fake.disk.apply(
            &FsOp::Create {
                unit: 0,
                parent: names_of("E"),
                name: w("c2.txt"),
                folder: false,
                kib: 1,
                hidden: false,
                content: Vec::new(),
            },
            1_800_000_021,
        ));
        assert!(
            fake.disk
                .hold_busy(0, &names_of("E"), u64::MAX, false)
                .is_some(),
            "E held busy"
        );
        let mut engine = engine_on(&mut fake, open_scope, 16);
        assert!(
            !paths(&engine.index, &fake)
                .iter()
                .any(|p| p == "C:\\E\\c.txt"),
            "D342: stale pre-exclusion c.txt answered after undo across a stop"
        );
        fake.disk.unit_mut(0).expect("C:").busy.clear();
        engine.summon(&mut fake).expect("summon");
        assert!(rested_in(&mut engine, &mut fake, 128), "d342 free rest");
        let got = paths(&engine.index, &fake);
        assert!(
            got.iter().any(|p| p == "C:\\E\\c2.txt") && !got.iter().any(|p| p == "C:\\E\\c.txt"),
            "D342: c2.txt did not replace c.txt after undo across a stop: {got:?}"
        );
    }
}

/// K9: every kind of debt is paid once per stretch: equal listings, a missing root, a busy parent,
/// a 3-level deep pass listing each folder once, a way key below a busy blind folder, and a key
/// skipped while its unit was absent being asked after (SECTION-SCOPE 3.2, 9).
#[test]
fn a_debt_is_paid_once() {
    // 1. Equal listing + 3-level deep pass: each folder of L1 -> L2 -> L3 is listed once.
    {
        let mut fake = Fake::new(1);
        fake.disk.add_unit(
            0,
            "C:",
            SourceKind::Journal,
            dir(
                "",
                1,
                vec![dir(
                    "L1",
                    2,
                    vec![dir("L2", 3, vec![dir("L3", 4, vec![leaf("leaf.txt")])])],
                )],
            ),
        );
        let mut engine = engine_on(&mut fake, scope(), 16);
        assert!(rested_in(&mut engine, &mut fake, 128), "initial rest");
        engine
            .apply_scope(&mut fake, excluding(&["C:\\L1"]), Filters::default())
            .expect("exclude L1");
        assert!(rested_in(&mut engine, &mut fake, 64), "exclude rest");
        fake.calls = Some(Vec::new());
        engine
            .apply_scope(&mut fake, scope(), Filters::default())
            .expect("unexclude L1");
        assert!(rested_in(&mut engine, &mut fake, 128), "unexclude rest");
        let calls = listed(&fake);
        for key in [2u128, 3, 4] {
            let count = calls.iter().filter(|&&k| k == key).count();
            assert_eq!(
                count, 1,
                "3-level deep pass listed folder {key} {count} times instead of once: {calls:?}"
            );
        }
        // Another wake lists nothing more.
        fake.calls = Some(Vec::new());
        assert!(rested_in(&mut engine, &mut fake, 16), "extra wake");
        assert!(
            listed(&fake).is_empty(),
            "equal-listing debt re-queued on next wake: {:?}",
            listed(&fake)
        );
    }

    // 2. Missing root settles and does not spin.
    {
        let mut fake = small(SourceKind::Journal);
        let missing = Scope {
            roots: vec!["C:\\".into(), "C:\\DoesNotExist\\Deep".into()],
            ..scope()
        };
        let mut engine = engine_on(&mut fake, missing, 16);
        assert!(
            rested_in(&mut engine, &mut fake, 128),
            "missing root did not rest"
        );
        fake.calls = Some(Vec::new());
        assert!(rested_in(&mut engine, &mut fake, 16), "missing root woke");
        assert!(
            listed(&fake).is_empty(),
            "missing root kept listing: {:?}",
            listed(&fake)
        );
    }

    // 3. Busy parent: an unlisted child whose parent stays busy settles in at most 2 listings.
    {
        let mut fake = Fake::new(3);
        fake.disk.add_unit(
            0,
            "C:",
            SourceKind::Journal,
            dir(
                "",
                1,
                vec![dir("Busy", 2, vec![dir("Child", 3, vec![leaf("c.txt")])])],
            ),
        );
        let mut engine = engine_on(&mut fake, scope(), 16);
        assert!(rested_in(&mut engine, &mut fake, 128), "busy baseline");
        assert!(
            fake.disk
                .hold_busy(0, &names_of("Busy"), u64::MAX, false)
                .is_some(),
            "Busy held"
        );
        fake.calls = Some(Vec::new());
        assert!(fake.disk.apply(
            &FsOp::Rename {
                unit: 0,
                from: names_of("Busy\\Child"),
                parent: names_of("Busy"),
                name: w("Child2"),
            },
            1_800_000_000,
        ));
        assert!(
            rested_in(&mut engine, &mut fake, 128),
            "unlisted child under busy parent did not settle"
        );
        let child_lists = listed(&fake).into_iter().filter(|&k| k == 3).count();
        assert!(
            child_lists <= 2,
            "Child listed {child_lists} times while Busy stayed busy"
        );
    }

    // 4. Way key below a busy blind folder is still asked and paid while its parent stays busy.
    {
        let mut fake = Fake::new(4);
        fake.disk.add_unit(
            0,
            "C:",
            SourceKind::Journal,
            dir(
                "",
                1,
                vec![dir("E", 2, vec![dir("R", 3, vec![leaf("r.txt")])])],
            ),
        );
        let s = Scope {
            roots: vec!["C:\\".into(), "C:\\E\\R".into()],
            excluded: vec!["C:\\E".into()],
            ..scope()
        };
        let mut engine = engine_on(&mut fake, s, 16);
        assert!(rested_in(&mut engine, &mut fake, 128), "way baseline");
        assert!(
            fake.disk
                .hold_busy(0, &names_of("E"), u64::MAX, false)
                .is_some(),
            "E held busy"
        );
        // Remove exclusion on E (E becomes blind & queued busy) AND modify R: R is on a way below E
        // and must still be asked even though E is queued above it.
        assert!(fake.disk.apply(
            &FsOp::Create {
                unit: 0,
                parent: names_of("E\\R"),
                name: w("r2.txt"),
                folder: false,
                kib: 1,
                hidden: false,
                content: Vec::new(),
            },
            1_800_000_010,
        ));
        engine
            .apply_scope(
                &mut fake,
                Scope {
                    roots: vec!["C:\\".into(), "C:\\E\\R".into()],
                    ..scope()
                },
                Filters::default(),
            )
            .expect("unexclude E");
        assert!(
            rested_in(&mut engine, &mut fake, 128),
            "way below busy E rest"
        );
        assert!(
            paths(&engine.index, &fake)
                .iter()
                .any(|p| p == "C:\\E\\R\\r2.txt"),
            "way key R below busy blind E was not asked: {:?}",
            paths(&engine.index, &fake)
        );
    }

    // 5. Class B's guard: a key skipped because its unit was absent is not marked asked, so it is
    // asked as soon as the unit returns.
    {
        let mut fake = Fake::new(5);
        fake.disk.add_unit(
            0,
            "C:",
            SourceKind::Journal,
            dir("", 1, vec![leaf("c.txt")]),
        );
        fake.disk.add_unit(
            1,
            "D:",
            SourceKind::Journal,
            dir("", 1, vec![dir("Sub", 2, vec![leaf("x.txt")])]),
        );
        let both = Scope {
            roots: vec!["C:\\".into(), "D:\\".into()],
            ..scope()
        };
        let excl_d = Scope {
            roots: vec!["C:\\".into(), "D:\\".into()],
            excluded: vec!["D:\\Sub".into()],
            ..scope()
        };
        let mut engine = engine_on(&mut fake, both.clone(), 16);
        assert!(rested_in(&mut engine, &mut fake, 128), "class B baseline");
        engine
            .apply_scope(&mut fake, excl_d, Filters::default())
            .expect("exclude D:\\Sub");
        assert!(
            rested_in(&mut engine, &mut fake, 64),
            "exclude D:\\Sub rest"
        );
        // Unit 1 goes absent, then D:\Sub is unexcluded while absent -> debt skipped, not asked.
        assert!(fake
            .disk
            .apply(&FsOp::Present { unit: 1, on: false }, 1_800_000_000));
        engine.volumes_changed(&mut fake).expect("D: absent");
        engine
            .apply_scope(&mut fake, both, Filters::default())
            .expect("unexclude D:\\Sub while absent");
        assert!(
            rested_in(&mut engine, &mut fake, 32),
            "unexclude while absent rest"
        );
        // Unit 1 returns -> D:\Sub must now be asked and x.txt must answer.
        assert!(fake
            .disk
            .apply(&FsOp::Present { unit: 1, on: true }, 1_800_000_010));
        engine.volumes_changed(&mut fake).expect("D: back");
        assert!(rested_in(&mut engine, &mut fake, 128), "D: return rest");
        assert!(
            paths(&engine.index, &fake)
                .iter()
                .any(|p| p == "D:\\Sub\\x.txt"),
            "key skipped while D: was absent was marked asked and never listed on return: {:?}",
            paths(&engine.index, &fake)
        );
    }
}

/// K10's last form: hide a folder, edit inside it, unhide while a subfolder is busy, install a
/// rewrite before the deep relist finishes, suffer power loss, reopen and verify the subfolder's
/// debt survived and its edit answers (SECTION-SCOPE 9, 10.1).
#[test]
fn unhide_rewrite_crash_before_deep_relist() {
    let mut fake = Fake::new(1);
    fake.disk.add_unit(
        0,
        "C:",
        SourceKind::Journal,
        dir(
            "",
            1,
            vec![dir("H", 2, vec![dir("Sub", 3, vec![leaf("x.txt")])])],
        ),
    );
    let mut engine = engine_on(&mut fake, scope(), 16);
    assert!(rested_in(&mut engine, &mut fake, 128), "initial rest");
    engine.index.start(true);
    assert!(rested_in(&mut engine, &mut fake, 128), "base build rest");
    assert_eq!(paths(&engine.index, &fake), ["C:\\H\\Sub\\x.txt"]);

    // Hide H -> H and Sub drop out.
    assert!(fake.disk.apply(
        &FsOp::Hidden {
            unit: 0,
            path: names_of("H"),
            on: true,
        },
        1_800_000_000,
    ));
    assert!(rested_in(&mut engine, &mut fake, 128), "hide rest");
    assert!(
        paths(&engine.index, &fake).is_empty(),
        "hidden subtree still answered"
    );

    // Edit inside Sub while H is hidden, hold Sub busy, and unhide H.
    assert!(fake.disk.apply(
        &FsOp::Delete {
            unit: 0,
            path: names_of("H\\Sub\\x.txt"),
        },
        1_800_000_010,
    ));
    assert!(fake.disk.apply(
        &FsOp::Create {
            unit: 0,
            parent: names_of("H\\Sub"),
            name: w("y.txt"),
            folder: false,
            kib: 1,
            hidden: false,
            content: Vec::new(),
        },
        1_800_000_011,
    ));
    assert!(
        fake.disk
            .hold_busy(0, &names_of("H\\Sub"), u64::MAX, false)
            .is_some(),
        "Sub held busy"
    );
    assert!(fake.disk.apply(
        &FsOp::Hidden {
            unit: 0,
            path: names_of("H"),
            on: false,
        },
        1_800_000_012,
    ));
    assert!(
        rested_in(&mut engine, &mut fake, 128),
        "unhide while Sub busy rest"
    );
    assert!(
        !paths(&engine.index, &fake)
            .iter()
            .any(|p| p == "C:\\H\\Sub\\x.txt"),
        "stale x.txt answered before Sub relisted"
    );
    assert!(
        engine.index.tree(0).expect("tree").owes(3),
        "Sub was not owed after H unhid"
    );

    // Rewrite before Sub relists, then power loss.
    engine.index.start(false);
    assert!(rested_in(&mut engine, &mut fake, 128), "rewrite rest");
    drop(engine);
    fake.store.stop(StopKind::PowerLoss);
    fake.store.reopen();
    fake.process_ended();

    // Reopen: Sub must still be owed (no stale x.txt), and freeing Sub must answer y.txt.
    let mut engine = engine_on(&mut fake, scope(), 16);
    assert!(
        !paths(&engine.index, &fake)
            .iter()
            .any(|p| p == "C:\\H\\Sub\\x.txt"),
        "stale x.txt answered after rewrite + power loss"
    );
    assert!(
        engine.index.tree(0).expect("tree").owes(3),
        "Sub's debt was lost across rewrite + power loss"
    );
    fake.disk.unit_mut(0).expect("C:").busy.clear();
    engine.summon(&mut fake).expect("summon");
    assert!(rested_in(&mut engine, &mut fake, 128), "free Sub rest");
    assert_eq!(
        paths(&engine.index, &fake),
        ["C:\\H\\Sub\\y.txt"],
        "y.txt missing after unhide -> rewrite -> power loss -> free"
    );
}

/// K11: an added root is found by its debts alone across noise, link, refused, a stale renamed way
/// (D9), and a non-existent root (one listing, two opens) (SECTION-SCOPE 9, D9).
#[test]
fn an_added_root_is_found_by_its_debts_alone() {
    // 1. Noise, link, and refused prefixes.
    {
        let mut fake = Fake::new(1);
        let mut lnk = dir("Lnk", 20, vec![dir("Keep", 21, vec![leaf("b.txt")])]);
        lnk.reparse = true;
        let mut deny = dir("Deny", 30, vec![dir("Keep", 31, vec![leaf("c.txt")])]);
        deny.refused = true;
        fake.disk.add_unit(
            0,
            "C:",
            SourceKind::Journal,
            dir(
                "",
                1,
                vec![
                    dir(
                        "AppData",
                        10,
                        vec![leaf("noise.txt"), dir("Keep", 11, vec![leaf("a.txt")])],
                    ),
                    lnk,
                    deny,
                ],
            ),
        );
        let filters = Filters {
            noise: vec!["AppData".into()],
            skips: Skips::default(),
        };
        let inputs = Inputs {
            filters: filters.clone(),
            ..Inputs::default()
        };
        let bounds = Bounds {
            growth: 4096,
            chunk_folders: 16,
            ..Bounds::FULL
        };
        let mut engine = Engine::open(&mut fake, 1, scope(), inputs, bounds).expect("open");
        assert!(rested_in(&mut engine, &mut fake, 128), "initial rest");
        let before = paths(&engine.index, &fake);
        assert!(
            !before.iter().any(|p| p.ends_with(".txt")),
            "filtered/link/refused files answered before adding roots: {before:?}"
        );
        let added = Scope {
            roots: vec![
                "C:\\".into(),
                "C:\\AppData\\Keep".into(),
                "C:\\Lnk\\Keep".into(),
                "C:\\Deny\\Keep".into(),
            ],
            ..scope()
        };
        engine
            .apply_scope(&mut fake, added, filters)
            .expect("add roots");
        assert!(rested_in(&mut engine, &mut fake, 128), "added roots rest");
        let got = paths(&engine.index, &fake);
        let files: Vec<&String> = got.iter().filter(|p| p.ends_with(".txt")).collect();
        assert_eq!(
            files,
            [
                "C:\\AppData\\Keep\\a.txt",
                "C:\\Deny\\Keep\\c.txt",
                "C:\\Lnk\\Keep\\b.txt",
            ],
            "added roots under noise/link/refused did not answer cleanly: {got:?}"
        );
    }

    // 2. D9: stale renamed way while E is excluded and initially busy.
    {
        let mut fake = Fake::new(2);
        fake.disk.add_unit(
            0,
            "C:",
            SourceKind::Journal,
            dir(
                "",
                1,
                vec![dir(
                    "E",
                    2,
                    vec![dir("D", 3, vec![dir("R", 4, vec![leaf("old.txt")])])],
                )],
            ),
        );
        let mut engine = engine_on(&mut fake, scope(), 16);
        assert!(rested_in(&mut engine, &mut fake, 128), "D9 initial");
        engine.index.start(true);
        assert!(rested_in(&mut engine, &mut fake, 128), "D9 base");
        engine
            .apply_scope(&mut fake, excluding(&["C:\\E"]), Filters::default())
            .expect("exclude E");
        assert!(rested_in(&mut engine, &mut fake, 64), "D9 exclude E");

        // Rename D -> D2 and create a fresh D\R\new.txt while E is excluded.
        assert!(fake.disk.apply(
            &FsOp::Rename {
                unit: 0,
                from: names_of("E\\D"),
                parent: names_of("E"),
                name: w("D2"),
            },
            1_800_000_000,
        ));
        assert!(fake.disk.apply(
            &FsOp::Create {
                unit: 0,
                parent: names_of("E"),
                name: w("D"),
                folder: true,
                kib: 0,
                hidden: false,
                content: Vec::new(),
            },
            1_800_000_001,
        ));
        assert!(fake.disk.apply(
            &FsOp::Create {
                unit: 0,
                parent: names_of("E\\D"),
                name: w("R"),
                folder: true,
                kib: 0,
                hidden: false,
                content: Vec::new(),
            },
            1_800_000_002,
        ));
        assert!(fake.disk.apply(
            &FsOp::Create {
                unit: 0,
                parent: names_of("E\\D\\R"),
                name: w("new.txt"),
                folder: false,
                kib: 1,
                hidden: false,
                content: Vec::new(),
            },
            1_800_000_003,
        ));

        // Hold E busy, add root C:\E\D\R: old R (now at E\D2\R) must NEVER answer.
        assert!(
            fake.disk
                .hold_busy(0, &names_of("E"), u64::MAX, false)
                .is_some(),
            "E held busy"
        );
        let with_root = Scope {
            roots: vec!["C:\\".into(), "C:\\E\\D\\R".into()],
            excluded: vec!["C:\\E".into()],
            ..scope()
        };
        engine
            .apply_scope(&mut fake, with_root, Filters::default())
            .expect("add D9 root");
        assert!(rested_in(&mut engine, &mut fake, 128), "D9 busy rest");
        assert!(
            !paths(&engine.index, &fake)
                .iter()
                .any(|p| p.contains("old.txt")),
            "D9: stale old.txt answered from renamed way: {:?}",
            paths(&engine.index, &fake)
        );

        // Free E -> new D\R\new.txt answers, old.txt stays absent.
        fake.disk.unit_mut(0).expect("C:").busy.clear();
        engine.summon(&mut fake).expect("summon");
        assert!(rested_in(&mut engine, &mut fake, 128), "D9 free rest");
        assert_eq!(
            paths(&engine.index, &fake),
            ["C:\\E\\D\\R\\new.txt"],
            "D9: new root did not answer after E freed"
        );
    }

    // 3. A root that does not exist: at most one listing of C:\ when added, zero on a second open.
    {
        let mut fake = small(SourceKind::Journal);
        let mut engine = engine_on(&mut fake, scope(), 16);
        assert!(
            rested_in(&mut engine, &mut fake, 128),
            "nonexistent baseline"
        );
        let ghost = Scope {
            roots: vec!["C:\\".into(), "C:\\NoSuch\\Root".into()],
            ..scope()
        };
        fake.calls = Some(Vec::new());
        engine
            .apply_scope(&mut fake, ghost.clone(), Filters::default())
            .expect("add nonexistent root");
        assert!(rested_in(&mut engine, &mut fake, 128), "nonexistent rest");
        let lists = listed(&fake);
        assert!(
            lists.len() <= 1,
            "nonexistent root caused more than one listing: {lists:?}"
        );
        drop(engine);
        fake.store.stop(StopKind::Kill);
        fake.store.reopen();
        fake.process_ended();
        fake.calls = Some(Vec::new());
        let mut engine = engine_on(&mut fake, ghost, 16);
        assert!(rested_in(&mut engine, &mut fake, 64), "second open rest");
        assert!(
            listed(&fake).is_empty(),
            "nonexistent root listed again on second open: {:?}",
            listed(&fake)
        );
    }
}

/// E36: an unhidden folder lists each folder of its subtree at most once by key, and a move back
/// out of a hidden folder likewise lists each folder at most once and drops stale rows
/// (SECTION-SCOPE 10.1).
#[test]
fn unhidden_folder_is_listed() {
    let mut fake = Fake::new(1);
    let mut vault = dir("Vault", 10, vec![]);
    vault.hidden = true;
    fake.disk.add_unit(
        0,
        "C:",
        SourceKind::Journal,
        dir(
            "",
            1,
            vec![
                dir(
                    "H",
                    2,
                    vec![dir("Mid", 3, vec![dir("Deep", 4, vec![leaf("a.txt")])])],
                ),
                vault,
            ],
        ),
    );
    let mut engine = engine_on(&mut fake, scope(), 16);
    assert!(rested_in(&mut engine, &mut fake, 128), "initial rest");
    assert_eq!(paths(&engine.index, &fake), ["C:\\H\\Mid\\Deep\\a.txt"]);

    // Hide H, then unhide H: each folder in H's subtree is listed once by key.
    assert!(fake.disk.apply(
        &FsOp::Hidden {
            unit: 0,
            path: names_of("H"),
            on: true,
        },
        1_800_000_000,
    ));
    assert!(rested_in(&mut engine, &mut fake, 128), "hide rest");
    assert!(paths(&engine.index, &fake).is_empty());

    fake.calls = Some(Vec::new());
    assert!(fake.disk.apply(
        &FsOp::Hidden {
            unit: 0,
            path: names_of("H"),
            on: false,
        },
        1_800_000_010,
    ));
    assert!(rested_in(&mut engine, &mut fake, 128), "unhide rest");
    assert_eq!(paths(&engine.index, &fake), ["C:\\H\\Mid\\Deep\\a.txt"]);
    let calls = listed(&fake);
    for key in [2u128, 3, 4] {
        let count = calls.iter().filter(|&&k| k == key).count();
        assert_eq!(
            count, 1,
            "unhide listed folder {key} {count} times instead of once: {calls:?}"
        );
    }

    // Move-back form: move H into hidden Vault, edit Deep, move H back to C:\H.
    assert!(fake.disk.apply(
        &FsOp::Rename {
            unit: 0,
            from: names_of("H"),
            parent: names_of("Vault"),
            name: w("H"),
        },
        1_800_000_020,
    ));
    assert!(
        rested_in(&mut engine, &mut fake, 128),
        "move into Vault rest"
    );
    assert!(paths(&engine.index, &fake).is_empty());
    assert!(fake.disk.apply(
        &FsOp::Delete {
            unit: 0,
            path: names_of("Vault\\H\\Mid\\Deep\\a.txt"),
        },
        1_800_000_021,
    ));
    assert!(fake.disk.apply(
        &FsOp::Create {
            unit: 0,
            parent: names_of("Vault\\H\\Mid\\Deep"),
            name: w("b.txt"),
            folder: false,
            kib: 1,
            hidden: false,
            content: Vec::new(),
        },
        1_800_000_022,
    ));
    fake.calls = Some(Vec::new());
    assert!(fake.disk.apply(
        &FsOp::Rename {
            unit: 0,
            from: names_of("Vault\\H"),
            parent: vec![],
            name: w("H"),
        },
        1_800_000_023,
    ));
    assert!(rested_in(&mut engine, &mut fake, 128), "move back rest");
    assert_eq!(paths(&engine.index, &fake), ["C:\\H\\Mid\\Deep\\b.txt"]);
    let calls = listed(&fake);
    for key in [2u128, 3, 4] {
        let count = calls.iter().filter(|&&k| k == key).count();
        assert!(
            count <= 1,
            "move-back listed folder {key} {count} times (> 1): {calls:?}"
        );
    }
}

/// E36: a folder coming back from an exclusion answers nothing stale with the real follower while
/// its subfolder stays busy, and answers the new content once freed (SECTION-SCOPE 10.1, D318).
#[test]
fn a_folder_back_from_an_exclusion_answers_nothing_stale_with_the_real_follower() {
    let mut fake = Fake::new(1);
    fake.disk.add_unit(
        0,
        "C:",
        SourceKind::Journal,
        dir(
            "",
            1,
            vec![dir("E", 2, vec![dir("Sub", 3, vec![leaf("old.txt")])])],
        ),
    );
    let mut engine = engine_on(&mut fake, scope(), 16);
    assert!(rested_in(&mut engine, &mut fake, 128), "initial rest");
    engine.index.start(true);
    assert!(rested_in(&mut engine, &mut fake, 128), "base rest");
    assert_eq!(paths(&engine.index, &fake), ["C:\\E\\Sub\\old.txt"]);

    engine
        .apply_scope(&mut fake, excluding(&["C:\\E"]), Filters::default())
        .expect("exclude E");
    assert!(rested_in(&mut engine, &mut fake, 64), "exclude rest");
    assert!(paths(&engine.index, &fake).is_empty());

    assert!(fake.disk.apply(
        &FsOp::Delete {
            unit: 0,
            path: names_of("E\\Sub\\old.txt"),
        },
        1_800_000_000,
    ));
    assert!(fake.disk.apply(
        &FsOp::Create {
            unit: 0,
            parent: names_of("E\\Sub"),
            name: w("new.txt"),
            folder: false,
            kib: 1,
            hidden: false,
            content: Vec::new(),
        },
        1_800_000_001,
    ));
    assert!(
        fake.disk
            .hold_busy(0, &names_of("E\\Sub"), u64::MAX, false)
            .is_some(),
        "Sub held busy"
    );

    engine
        .apply_scope(&mut fake, scope(), Filters::default())
        .expect("unexclude E");
    assert!(
        rested_in(&mut engine, &mut fake, 128),
        "unexclude while Sub busy"
    );
    assert!(
        !paths(&engine.index, &fake)
            .iter()
            .any(|p| p == "C:\\E\\Sub\\old.txt"),
        "stale old.txt answered while Sub stayed busy: {:?}",
        paths(&engine.index, &fake)
    );

    fake.disk.unit_mut(0).expect("C:").busy.clear();
    engine.summon(&mut fake).expect("summon");
    assert!(rested_in(&mut engine, &mut fake, 128), "free Sub rest");
    assert_eq!(
        paths(&engine.index, &fake),
        ["C:\\E\\Sub\\new.txt"],
        "new.txt did not answer after Sub freed"
    );
}

// ------------------------------------------------------------------ C5d3: E-cases (K12, K20)

/// K12: a record is dropped only where its return is dated: 10,000 records below an excluded
/// folder with a sibling file in its parent cause 0 lister calls below; renaming in place to an
/// excluded name causes 0 calls below after; moving into a filtered folder causes 0 opens of it;
/// a change below a blind folder is kept; a pointer cycle terminates; and D21's placed folder
/// moved into an excluded place below a held parent leaves at once and keeps edits below it
/// dated across a stop on return (SECTION-SCOPE 3.4, 9, D16, D17, D21).
#[test]
fn a_record_is_dropped_only_where_its_return_is_dated() {
    // 1. D17: 10,000 records below an excluded folder the store holds, each batch paired with a
    // sibling file in its parent -> 0 calls below E.
    {
        let mut fake = Fake::new(1);
        fake.disk.add_unit(
            0,
            "C:",
            SourceKind::Journal,
            dir(
                "",
                1,
                vec![dir(
                    "Me",
                    2,
                    vec![
                        leaf("keep.txt"),
                        dir("E", 3, vec![dir("Sub", 4, vec![leaf("x.txt")])]),
                    ],
                )],
            ),
        );
        let mut engine = engine_on(&mut fake, scope(), 16);
        assert!(rested_in(&mut engine, &mut fake, 128), "D17 initial");
        engine
            .apply_scope(&mut fake, excluding(&["C:\\Me\\E"]), Filters::default())
            .expect("exclude Me\\E");
        assert!(rested_in(&mut engine, &mut fake, 64), "D17 exclude");

        fake.calls = Some(Vec::new());
        let mut t = 1_800_000_000u32;
        for _batch in 0..10 {
            assert!(fake.disk.apply(
                &FsOp::Touch {
                    unit: 0,
                    path: names_of("Me\\keep.txt"),
                },
                t,
            ));
            t += 1;
            for _ in 0..1_000 {
                assert!(fake.disk.apply(
                    &FsOp::Touch {
                        unit: 0,
                        path: names_of("Me\\E\\Sub\\x.txt"),
                    },
                    t,
                ));
                t += 1;
            }
            assert!(rested_in(&mut engine, &mut fake, 64), "D17 batch rest");
        }
        let calls = listed(&fake);
        assert!(
            !calls.iter().any(|&k| k == 3 || k == 4),
            "D17: excluded subtree listed during 10,000 records with sibling in parent: {calls:?}"
        );
    }

    // 2. Rename in place to an excluded name -> 0 calls below it after.
    {
        let mut fake = Fake::new(2);
        fake.disk.add_unit(
            0,
            "C:",
            SourceKind::Journal,
            dir(
                "",
                1,
                vec![dir(
                    "Me",
                    2,
                    vec![dir("Open", 3, vec![dir("Sub", 4, vec![leaf("a.txt")])])],
                )],
            ),
        );
        let mut engine = engine_on(&mut fake, excluding(&["C:\\Me\\Excl"]), 16);
        assert!(
            rested_in(&mut engine, &mut fake, 128),
            "rename-in-place initial"
        );
        assert_eq!(paths(&engine.index, &fake), ["C:\\Me\\Open\\Sub\\a.txt"]);
        assert!(fake.disk.apply(
            &FsOp::Rename {
                unit: 0,
                from: names_of("Me\\Open"),
                parent: names_of("Me"),
                name: w("Excl"),
            },
            1_800_000_000,
        ));
        assert!(
            rested_in(&mut engine, &mut fake, 128),
            "rename to Excl rest"
        );
        assert!(paths(&engine.index, &fake).is_empty());
        fake.calls = Some(Vec::new());
        for i in 0..5u32 {
            assert!(fake.disk.apply(
                &FsOp::Touch {
                    unit: 0,
                    path: names_of("Me\\Excl\\Sub\\a.txt"),
                },
                1_800_000_010 + i,
            ));
        }
        assert!(
            rested_in(&mut engine, &mut fake, 64),
            "post-rename touch rest"
        );
        let calls = listed(&fake);
        assert!(
            !calls.iter().any(|&k| k == 3 || k == 4),
            "folder renamed to excluded name was listed afterwards: {calls:?}"
        );
    }

    // 3. D16: move into a filtered (hidden, never-listed) folder -> 0 opens of it.
    {
        let mut fake = Fake::new(3);
        let mut recycle = dir("Recycle", 10, vec![dir("S", 11, vec![])]);
        recycle.hidden = true;
        fake.disk.add_unit(
            0,
            "C:",
            SourceKind::Journal,
            dir(
                "",
                1,
                vec![
                    dir("Docs", 2, vec![dir("F", 3, vec![leaf("secret.txt")])]),
                    recycle,
                ],
            ),
        );
        let mut engine = engine_on(&mut fake, scope(), 16);
        assert!(rested_in(&mut engine, &mut fake, 128), "D16 initial");
        assert_eq!(paths(&engine.index, &fake), ["C:\\Docs\\F\\secret.txt"]);
        fake.calls = Some(Vec::new());
        assert!(fake.disk.apply(
            &FsOp::Rename {
                unit: 0,
                from: names_of("Docs\\F"),
                parent: names_of("Recycle\\S"),
                name: w("F"),
            },
            1_800_000_000,
        ));
        assert!(rested_in(&mut engine, &mut fake, 128), "D16 move rest");
        assert!(paths(&engine.index, &fake).is_empty());
        assert!(fake.disk.apply(
            &FsOp::Touch {
                unit: 0,
                path: names_of("Recycle\\S\\F\\secret.txt"),
            },
            1_800_000_010,
        ));
        assert!(rested_in(&mut engine, &mut fake, 64), "D16 touch rest");
        let calls = listed(&fake);
        assert!(
            !calls.iter().any(|&k| k == 3 || k == 10 || k == 11),
            "D16: folder moved into filtered Recycle was listed: {calls:?}"
        );
    }

    // 4. Change below a blind folder is kept (row 4).
    {
        let mut fake = Fake::new(4);
        fake.disk.add_unit(
            0,
            "C:",
            SourceKind::Journal,
            dir(
                "",
                1,
                vec![dir("E", 2, vec![dir("Sub", 3, vec![leaf("a.txt")])])],
            ),
        );
        let mut engine = engine_on(&mut fake, scope(), 16);
        assert!(rested_in(&mut engine, &mut fake, 128), "blind initial");
        engine
            .apply_scope(&mut fake, excluding(&["C:\\E"]), Filters::default())
            .expect("exclude E");
        assert!(rested_in(&mut engine, &mut fake, 64), "blind exclude");
        assert!(
            fake.disk
                .hold_busy(0, &names_of("E"), u64::MAX, false)
                .is_some(),
            "E held"
        );
        engine
            .apply_scope(&mut fake, scope(), Filters::default())
            .expect("unexclude E");
        assert!(rested_in(&mut engine, &mut fake, 64), "blind unexclude");
        // Now E is blind and busy; edit Sub.
        assert!(fake.disk.apply(
            &FsOp::Delete {
                unit: 0,
                path: names_of("E\\Sub\\a.txt"),
            },
            1_800_000_000,
        ));
        assert!(fake.disk.apply(
            &FsOp::Create {
                unit: 0,
                parent: names_of("E\\Sub"),
                name: w("b.txt"),
                folder: false,
                kib: 1,
                hidden: false,
                content: Vec::new(),
            },
            1_800_000_001,
        ));
        assert!(
            rested_in(&mut engine, &mut fake, 128),
            "edit below blind rest"
        );
        fake.disk.unit_mut(0).expect("C:").busy.clear();
        engine.summon(&mut fake).expect("summon");
        assert!(rested_in(&mut engine, &mut fake, 128), "free blind E rest");
        assert_eq!(
            paths(&engine.index, &fake),
            ["C:\\E\\Sub\\b.txt"],
            "change below blind E was dropped"
        );
    }

    // 5. Pointer cycle ends cleanly: A -> B -> A formed while B stays busy.
    {
        let mut fake = Fake::new(5);
        fake.disk.add_unit(
            0,
            "C:",
            SourceKind::Journal,
            dir(
                "",
                1,
                vec![dir("A", 2, vec![dir("B", 3, vec![leaf("x.txt")])])],
            ),
        );
        let mut engine = engine_on(&mut fake, scope(), 16);
        assert!(rested_in(&mut engine, &mut fake, 128), "cycle initial");
        assert!(
            fake.disk
                .hold_busy(0, &names_of("A\\B"), u64::MAX, false)
                .is_some(),
            "B held"
        );
        assert!(fake.disk.apply(
            &FsOp::Rename {
                unit: 0,
                from: names_of("A\\B"),
                parent: vec![],
                name: w("B"),
            },
            1_800_000_000,
        ));
        assert!(fake.disk.apply(
            &FsOp::Rename {
                unit: 0,
                from: names_of("A"),
                parent: names_of("B"),
                name: w("A"),
            },
            1_800_000_001,
        ));
        assert!(rested_in(&mut engine, &mut fake, 128), "cycle swap rest");
        // Now A's stored pointer is B, while B's stale pointer is still A -> touch below A.
        assert!(fake.disk.apply(
            &FsOp::Create {
                unit: 0,
                parent: names_of("B\\A"),
                name: w("in_cycle.txt"),
                folder: false,
                kib: 1,
                hidden: false,
                content: Vec::new(),
            },
            1_800_000_002,
        ));
        assert!(
            rested_in(&mut engine, &mut fake, 128),
            "cycle record did not end"
        );
        fake.disk.unit_mut(0).expect("C:").busy.clear();
        engine.summon(&mut fake).expect("summon");
        assert!(rested_in(&mut engine, &mut fake, 128), "cycle free rest");
        assert_eq!(
            paths(&engine.index, &fake),
            ["C:\\B\\A\\in_cycle.txt", "C:\\B\\x.txt"],
            "pointer cycle lost rows after B freed"
        );
    }

    // 6. D21: placed folder D moved into excluded E\K below held parent E leaves at once; edit
    // below D in M while excluded is written header-only Unlisted, so on return with M held and
    // a stop between D's durable listing and M's, stale m.txt must NOT answer.
    {
        let mut fake = Fake::new(6);
        fake.disk.add_unit(
            0,
            "C:",
            SourceKind::Journal,
            dir(
                "",
                1,
                vec![dir(
                    "E",
                    2,
                    vec![dir("D", 3, vec![dir("M", 4, vec![leaf("m.txt")])])],
                )],
            ),
        );
        let s = excluding(&["C:\\E\\K"]);
        let mut engine = engine_on(&mut fake, s.clone(), 16);
        assert!(rested_in(&mut engine, &mut fake, 128), "D21 initial");
        assert_eq!(paths(&engine.index, &fake), ["C:\\E\\D\\M\\m.txt"]);

        assert!(
            fake.disk
                .hold_busy(0, &names_of("E"), u64::MAX, false)
                .is_some(),
            "E held"
        );
        assert!(fake.disk.apply(
            &FsOp::Rename {
                unit: 0,
                from: names_of("E\\D"),
                parent: names_of("E"),
                name: w("K"),
            },
            1_800_000_000,
        ));
        assert!(
            rested_in(&mut engine, &mut fake, 128),
            "D21 rename to K rest"
        );
        assert!(
            paths(&engine.index, &fake).is_empty(),
            "D21: placed folder moved to excluded E\\K did not leave at once: {:?}",
            paths(&engine.index, &fake)
        );

        // Edit M while D is at excluded E\K (nowhere) and E stays busy.
        assert!(fake.disk.apply(
            &FsOp::Delete {
                unit: 0,
                path: names_of("E\\K\\M\\m.txt"),
            },
            1_800_000_010,
        ));
        assert!(fake.disk.apply(
            &FsOp::Create {
                unit: 0,
                parent: names_of("E\\K\\M"),
                name: w("m2.txt"),
                folder: false,
                kib: 1,
                hidden: false,
                content: Vec::new(),
            },
            1_800_000_011,
        ));
        assert!(
            rested_in(&mut engine, &mut fake, 128),
            "D21 edit M while excluded rest"
        );

        // Hold M busy, rename E\K back to E\D -> D lists durable, M stays busy.
        assert!(
            fake.disk
                .hold_busy(0, &names_of("E\\K\\M"), u64::MAX, false)
                .is_some(),
            "M held"
        );
        assert!(fake.disk.apply(
            &FsOp::Rename {
                unit: 0,
                from: names_of("E\\K"),
                parent: names_of("E"),
                name: w("D"),
            },
            1_800_000_020,
        ));
        assert!(
            rested_in(&mut engine, &mut fake, 128),
            "D21 return with M held rest"
        );

        // Stop and reopen with M still held: M must be blind (not current with stale m.txt).
        drop(engine);
        fake.store.stop(StopKind::Kill);
        fake.store.reopen();
        fake.process_ended();
        let mut engine = engine_on(&mut fake, s, 16);
        assert!(
            !paths(&engine.index, &fake)
                .iter()
                .any(|p| p == "C:\\E\\D\\M\\m.txt"),
            "D21: stale m.txt answered across stop after return from excluded E\\K: {:?}",
            paths(&engine.index, &fake)
        );

        // Free M and E -> m2.txt answers and m.txt does not.
        fake.disk.unit_mut(0).expect("C:").busy.clear();
        engine.summon(&mut fake).expect("summon");
        assert!(rested_in(&mut engine, &mut fake, 128), "D21 free rest");
        assert_eq!(
            paths(&engine.index, &fake),
            ["C:\\E\\D\\M\\m2.txt"],
            "D21: m2.txt did not answer after M freed"
        );
    }
}

/// K20: a root removed below a blind folder keeps its rows across a rewrite, across a rebuild and
/// switch (D14), across an edit in the window, and across a stop at every write (SECTION-SCOPE 9,
/// D-b, D14).
#[test]
fn a_root_removed_below_a_blind_folder_keeps_its_rows() {
    use flashrail_index::platform::fake::store::WriteKind;

    let setup_blind_e = || {
        let mut fake = Fake::new(1);
        fake.disk.add_unit(
            0,
            "C:",
            SourceKind::Journal,
            dir(
                "",
                1,
                vec![dir("E", 2, vec![dir("R", 3, vec![leaf("r.txt")])])],
            ),
        );
        let excl_with_root = Scope {
            roots: vec!["C:\\".into(), "C:\\E\\R".into()],
            excluded: vec!["C:\\E".into()],
            ..scope()
        };
        let open_with_root = Scope {
            roots: vec!["C:\\".into(), "C:\\E\\R".into()],
            ..scope()
        };
        let mut engine = engine_on(&mut fake, excl_with_root, 16);
        assert!(rested_in(&mut engine, &mut fake, 128), "K20 initial");
        engine.index.start(true);
        assert!(rested_in(&mut engine, &mut fake, 128), "K20 base");
        assert_eq!(paths(&engine.index, &fake), ["C:\\E\\R\\r.txt"]);

        // Hold E busy and remove the exclusion on E: E is now blind and busy, R stays answering.
        assert!(
            fake.disk
                .hold_busy(0, &names_of("E"), u64::MAX, false)
                .is_some(),
            "E held"
        );
        engine
            .apply_scope(&mut fake, open_with_root.clone(), Filters::default())
            .expect("unexclude E while busy");
        assert!(rested_in(&mut engine, &mut fake, 64), "K20 unexclude rest");
        assert_eq!(paths(&engine.index, &fake), ["C:\\E\\R\\r.txt"]);
        (fake, engine, open_with_root)
    };

    // 1. Main D-b + D14 flow: remove root C:\E\R while E is blind -> rows stay immediately,
    // across a rewrite, across a rebuild + switch, and across an edit in R while E stays blind.
    {
        let (mut fake, mut engine, _open_with_root) = setup_blind_e();
        engine
            .apply_scope(&mut fake, scope(), Filters::default())
            .expect("remove root C:\\E\\R");
        assert_eq!(
            paths(&engine.index, &fake),
            ["C:\\E\\R\\r.txt"],
            "D-b: R's rows disappeared immediately when root removed below blind E"
        );
        assert!(rested_in(&mut engine, &mut fake, 64), "D-b rest");
        assert_eq!(paths(&engine.index, &fake), ["C:\\E\\R\\r.txt"]);

        // Rewrite between.
        engine.index.start(false);
        assert!(rested_in(&mut engine, &mut fake, 128), "D-b rewrite rest");
        assert_eq!(
            paths(&engine.index, &fake),
            ["C:\\E\\R\\r.txt"],
            "D-b: R's rows lost across rewrite while E stayed blind"
        );

        // Rebuild, then switch (D14).
        let before_gen = engine.index.pair(0).expect("pair").0;
        engine.index.start(true);
        assert!(rested_in(&mut engine, &mut fake, 128), "D14 rebuild rest");
        assert!(
            engine.index.pair(0).expect("pair").0 > before_gen,
            "D14: rebuild did not switch to a new base"
        );
        assert_eq!(
            paths(&engine.index, &fake),
            ["C:\\E\\R\\r.txt"],
            "D14: R's carried entry was dropped at the switch while E stayed blind"
        );

        // Edit in the window while E stays blind -> R is placed and keeps the edit.
        assert!(fake.disk.apply(
            &FsOp::Create {
                unit: 0,
                parent: names_of("E\\R"),
                name: w("r2.txt"),
                folder: false,
                kib: 1,
                hidden: false,
                content: Vec::new(),
            },
            1_800_000_000,
        ));
        assert!(
            rested_in(&mut engine, &mut fake, 128),
            "D-b edit in window rest"
        );
        assert_eq!(
            paths(&engine.index, &fake),
            ["C:\\E\\R\\r.txt", "C:\\E\\R\\r2.txt"],
            "D-b: edit in R while E stayed blind did not answer"
        );

        // Free E -> everything stays fresh.
        fake.disk.unit_mut(0).expect("C:").busy.clear();
        engine.summon(&mut fake).expect("summon");
        assert!(rested_in(&mut engine, &mut fake, 128), "D-b free E rest");
        assert_eq!(
            paths(&engine.index, &fake),
            ["C:\\E\\R\\r.txt", "C:\\E\\R\\r2.txt"]
        );
    }

    // 2. Stop (Kill and PowerLoss) at every Write and Flush of removing root C:\E\R.
    {
        let (mut base_fake, base_engine, open_with_root) = setup_blind_e();
        drop(base_engine);
        base_fake.store.stop(StopKind::Kill);
        base_fake.store.reopen();
        base_fake.process_ended();
        for stop_kind in [StopKind::Kill, StopKind::PowerLoss] {
            for write_kind in [WriteKind::Write, WriteKind::Flush] {
                let mut reached = 0u32;
                for at in 0..16u32 {
                    let mut fake = Fake::new(2);
                    fake.disk = base_fake.disk.clone();
                    fake.store = base_fake.store.clone();
                    let mut engine = engine_on(&mut fake, open_with_root.clone(), 16);
                    assert!(rested_in(&mut engine, &mut fake, 64), "K20 stop baseline");
                    fake.store.stop_at = Some((write_kind, at, stop_kind));
                    let _ = engine.apply_scope(&mut fake, scope(), Filters::default());
                    let stopped = fake.store.stopped;
                    drop(engine);
                    if !stopped {
                        break;
                    }
                    reached += 1;
                    fake.store.reopen();
                    fake.process_ended();
                    let mut engine = engine_on(&mut fake, scope(), 16);
                    assert_eq!(
                        paths(&engine.index, &fake),
                        ["C:\\E\\R\\r.txt"],
                        "K20 {stop_kind:?}/{write_kind:?}@{at}: R's rows lost on reopen"
                    );
                    assert!(rested_in(&mut engine, &mut fake, 64), "K20 reopen rest");
                    assert_eq!(
                        paths(&engine.index, &fake),
                        ["C:\\E\\R\\r.txt"],
                        "K20 {stop_kind:?}/{write_kind:?}@{at}: R's rows lost after rest"
                    );
                }
                assert!(
                    reached > 0,
                    "K20 {stop_kind:?}/{write_kind:?}: stop_at never fired"
                );
            }
        }
    }
}

// ------------------------------------------------------------------ C6: digests, absent sweep, C4A4 b3/a3/b8

/// D329 item 2: a repository's `.git\info\exclude` changed while closed with no change-source
/// record re-lists only that repository at open (not sibling folders); an unchanged repository
/// costs zero listings at open.
#[test]
fn a_repository_exclude_changed_while_closed_relists_only_that_repository() {
    let mut fake = Fake::new(1);
    let mut exclude = leaf("exclude");
    exclude.content = b"*.secret\n".to_vec();
    fake.disk.add_unit(
        0,
        "C:",
        SourceKind::Journal,
        dir(
            "",
            1,
            vec![
                dir(
                    "Repo",
                    2,
                    vec![
                        dir(".git", 3, vec![dir("info", 4, vec![exclude])]),
                        leaf("keep.rs"),
                        leaf("hidden.secret"),
                    ],
                ),
                dir("Other", 5, vec![leaf("sibling.txt")]),
            ],
        ),
    );
    let mut engine = engine_on(&mut fake, scope(), 16);
    assert!(rested_in(&mut engine, &mut fake, 128), "initial rest");
    assert_eq!(
        paths(&engine.index, &fake),
        ["C:\\Other\\sibling.txt", "C:\\Repo\\keep.rs"],
        "hidden.secret was not ignored initially"
    );
    let stored_repos = &engine.index.unit_scope(0).expect("scope").repos;
    assert!(
        stored_repos.contains_key(&2),
        "repository digest was not persisted in SCOPE: {stored_repos:?}"
    );

    // Reopen with nothing changed -> zero listings on Repo or Other.
    drop(engine);
    fake.store.stop(StopKind::Kill);
    fake.store.reopen();
    fake.process_ended();
    fake.calls = Some(Vec::new());
    let mut engine = engine_on(&mut fake, scope(), 16);
    assert!(rested_in(&mut engine, &mut fake, 64), "unchanged reopen");
    assert!(
        listed(&fake).is_empty(),
        "unchanged repository listed on reopen: {:?}",
        listed(&fake)
    );

    // Close and edit .git\info\exclude directly on disk (no journal record), then reopen:
    // only Repo (2) is re-listed via its durable digest mismatch, NOT Other (5).
    drop(engine);
    fake.store.stop(StopKind::Kill);
    fake.store.reopen();
    fake.process_ended();
    let repo_node = fake
        .disk
        .unit_mut(0)
        .expect("C:")
        .root
        .children
        .iter_mut()
        .find(|n| n.key == 2)
        .expect("Repo");
    let git_node = repo_node
        .children
        .iter_mut()
        .find(|n| n.key == 3)
        .expect(".git");
    let info_node = git_node
        .children
        .iter_mut()
        .find(|n| n.key == 4)
        .expect("info");
    info_node.children[0].content = b"*.other\n".to_vec();
    fake.calls = Some(Vec::new());
    let mut engine = engine_on(&mut fake, scope(), 16);
    assert!(rested_in(&mut engine, &mut fake, 128), "changed reopen");
    assert_eq!(
        paths(&engine.index, &fake),
        [
            "C:\\Other\\sibling.txt",
            "C:\\Repo\\hidden.secret",
            "C:\\Repo\\keep.rs",
        ],
        "hidden.secret stayed missing after offline exclude change"
    );
    let calls = listed(&fake);
    assert!(calls.contains(&2), "Repo was not re-listed: {calls:?}");
    assert!(
        !calls.contains(&5),
        "unrelated sibling folder Other was listed: {calls:?}"
    );
}

/// C6 (P23): `Current.absent_since` records when a unit went absent, clears when it returns within
/// 30 days, and sweeps the unit's stored files at open once absent for 30 days.
#[test]
fn an_absent_unit_keeps_its_time_and_is_swept_after_thirty_days() {
    use flashrail_index::engine::index::ABSENT_SWEEP_MS;

    let mut fake = Fake::new(1);
    fake.clock.millis = 1_700_000_000_000;
    fake.disk.add_unit(
        0,
        "C:",
        SourceKind::Journal,
        dir("", 1, vec![leaf("c.txt")]),
    );
    fake.disk.add_unit(
        1,
        "D:",
        SourceKind::Journal,
        dir("", 1, vec![leaf("d.txt")]),
    );
    let both = Scope {
        roots: vec!["C:\\".into(), "D:\\".into()],
        ..scope()
    };
    let mut engine = engine_on(&mut fake, both.clone(), 16);
    assert!(
        rested_in(&mut engine, &mut fake, 128),
        "initial two-unit rest"
    );
    assert_eq!(
        storage::read_current(&fake.store, 1)
            .expect("D: CURRENT")
            .absent_since,
        0
    );

    // D: goes absent -> absent_since recorded in CURRENT.
    fake.clock.millis += 10_000;
    let went_at = fake.clock.millis;
    assert!(fake
        .disk
        .apply(&FsOp::Present { unit: 1, on: false }, 1_800_000_000));
    engine.volumes_changed(&mut fake).expect("D: absent");
    assert_eq!(
        storage::read_current(&fake.store, 1)
            .expect("D: CURRENT")
            .absent_since,
        went_at,
        "absent_since was not persisted when D: went absent"
    );

    // Reopen 29 days later with D: still absent -> NOT swept, absent_since preserved.
    drop(engine);
    fake.store.stop(StopKind::Kill);
    fake.store.reopen();
    fake.process_ended();
    fake.clock.millis = went_at + ABSENT_SWEEP_MS - 1_000;
    let mut engine = engine_on(&mut fake, both.clone(), 16);
    assert!(
        storage::read_current(&fake.store, 1).is_some(),
        "D: was swept before 30 days"
    );
    assert_eq!(
        storage::read_current(&fake.store, 1)
            .expect("D: CURRENT")
            .absent_since,
        went_at
    );

    // D: returns before 30 days -> absent_since clears back to 0 and d.txt answers.
    assert!(fake
        .disk
        .apply(&FsOp::Present { unit: 1, on: true }, 1_800_000_010));
    engine.volumes_changed(&mut fake).expect("D: back");
    assert_eq!(
        storage::read_current(&fake.store, 1)
            .expect("D: CURRENT")
            .absent_since,
        0,
        "absent_since did not clear when D: returned"
    );
    assert!(
        paths(&engine.index, &fake).contains(&"D:\\d.txt".to_string()),
        "D:\\d.txt did not answer after returning before 30 days"
    );

    // D: goes absent again, then 30 days pass -> swept whole at open (CURRENT and files gone).
    fake.clock.millis += 5_000;
    let second_went = fake.clock.millis;
    assert!(fake
        .disk
        .apply(&FsOp::Present { unit: 1, on: false }, 1_800_000_020));
    engine.volumes_changed(&mut fake).expect("D: absent again");
    drop(engine);
    fake.store.stop(StopKind::Kill);
    fake.store.reopen();
    fake.process_ended();
    fake.clock.millis = second_went + ABSENT_SWEEP_MS;
    let engine = engine_on(&mut fake, both, 16);
    assert!(
        storage::read_current(&fake.store, 1).is_none(),
        "D: CURRENT was not swept after 30 days absent"
    );
    assert!(
        !fake
            .store
            .files()
            .iter()
            .any(|file| storage::unit_of(file) == Some(1)),
        "D: files remained after 30-day sweep: {:?}",
        fake.store.files()
    );
    assert_eq!(paths(&engine.index, &fake), ["C:\\c.txt"]);
}

/// C4A4 b3: a flush that fails at a rebuild's step 2 (e.g. a base file removed externally) ends
/// the rebuild with `End::Store`, frees the job slot, and lets a later rebuild succeed.
#[test]
fn a_rebuild_whose_step_two_flush_fails_frees_the_job_slot() {
    let mut fake = Fake::new(1);
    let mut index = first(&mut fake, scope());
    settle(&mut index, &mut fake);
    let base_gen = index.pair(0).expect("pair").0;
    // Start a rebuild and step until step 2 (flush).
    index.start(true);
    step_to(&mut index, &mut fake, 2);
    // Remove one of the newly built base files so `build::flush` returns `StoreError::Missing`.
    let built_n = base_gen + 1;
    fake.store
        .delete(&base::file_name(0, built_n, "header.bin"))
        .expect("remove new base header");
    let err = index.step(&mut fake).expect_err("step 2 flush should fail");
    assert_eq!(err, StoreError::Missing);
    assert!(
        index.job().is_none(),
        "step 2 flush failure left the rebuild holding the job slot: {:?}",
        index.job()
    );
    // A subsequent rebuild can now start and install cleanly.
    index.start(true);
    settle(&mut index, &mut fake);
    assert!(
        index.pair(0).expect("pair").0 > base_gen,
        "a later rebuild could not install after step 2 failure"
    );
}

/// C4A4 a3: base bytes that go bad between `append`'s `prepare` and `apply` are caught by
/// `guarded` (triggering reload/withdraw) instead of panicking.
#[test]
fn a_faulting_apply_in_append_withdraws_instead_of_panicking() {
    use flashrail_index::platform::{EngineIo, MappingFaults, MemoryProbe, Point, Points, Reading};
    use std::time::Duration;

    struct CorruptOnCommit<'a> {
        inner: &'a mut Fake,
        base_n: u64,
        fired: bool,
    }

    impl Points for CorruptOnCommit<'_> {
        fn reach(&mut self, point: Point) {
            self.inner.reach(point);
            if point == Point::BeforeCommit && !self.fired {
                self.fired = true;
                for name in ["nodes.bin", "fents.bin", "kidx.bin", "kids.bin"] {
                    let file = base::file_name(0, self.base_n, name);
                    if let Some(len) = self.inner.store.bytes(&file).map(|b| b.len()) {
                        let _ = self.inner.store.write(&file, 0, &vec![0xEE; len]);
                    }
                }
            }
        }
        fn begin_batch(&mut self) {
            self.inner.begin_batch();
        }
    }

    impl EngineIo for CorruptOnCommit<'_> {
        fn storage(&mut self) -> &mut dyn Storage {
            self.inner.storage()
        }
        fn stored(&self) -> &dyn Storage {
            self.inner.stored()
        }
        fn storage_and_faults(&mut self) -> (&mut dyn Storage, Option<&mut dyn MappingFaults>) {
            self.inner.storage_and_faults()
        }
        fn storage_and_memory(&mut self) -> (&mut dyn Storage, &dyn MemoryProbe) {
            self.inner.storage_and_memory()
        }
        fn clock_now_ms(&self) -> u64 {
            self.inner.clock_now_ms()
        }
        fn set_retry_timer(&mut self, at_ms: Option<u64>) {
            self.inner.set_retry_timer(at_ms);
        }
        fn memory_reading(&self) -> Reading {
            self.inner.memory_reading()
        }
        fn power_saver(&self) -> bool {
            self.inner.power_saver()
        }
        fn idle_for(&mut self) -> Duration {
            self.inner.idle_for()
        }
        fn full_screen(&mut self) -> bool {
            self.inner.full_screen()
        }
    }

    let mut fake = Fake::new(1);
    let mut index = two_units(&mut fake);
    let base_n = index.pair(0).expect("pair").0;
    let other = paths_of(&index, &fake, "D:\\");
    let mut wrapper = CorruptOnCommit {
        inner: &mut fake,
        base_n,
        fired: false,
    };
    // Must NOT panic; guarded `apply` catches the fault and withdraws unit 0 cleanly.
    let res = index.batch(&mut wrapper, changed_batch(0));
    assert!(wrapper.fired, "Point::BeforeCommit never fired");
    assert_eq!(res, Err(StoreError::Missing));
    assert_eq!(index.counts.quarantined, 1);
    assert_eq!(index.take_withdrawn(), [0]);
    assert_eq!(paths(&index, &fake), other);
}

/// C4A4 b8: a bound-due rebuild that is held (e.g. battery saver) skips `live_bytes` in `due()`
/// instead of paying it on every batch and summon.
#[test]
fn a_held_due_rebuild_skips_live_bytes() {
    let mut fake = Fake::new(1);
    let bounds = Bounds {
        cap: 2,
        growth: 4096,
        ..Bounds::FULL
    };
    let meta = UnitMeta {
        id: 0,
        mount: "C:".into(),
        root: 1,
        present: true,
        time_bias: 0,
    };
    let mut index = Index::open(&mut fake, 1, scope(), bounds, vec![meta]).expect("open");
    assert!(batch(
        &mut index,
        &mut fake,
        vec![root(), d(&["a.txt", "b.txt"])]
    ));
    settle(&mut index, &mut fake);
    // Hold rebuilds with battery saver while pushing changed entries over `Bounds.cap` (2).
    fake.power.set(true);
    assert!(batch(
        &mut index,
        &mut fake,
        vec![d(&["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"])]
    ));
    assert!(
        index.job().is_none(),
        "held rebuild should not have started"
    );
    let before = index.counts.live_checks;
    for _ in 0..5 {
        index.retry(&mut fake).expect("retry");
    }
    assert_eq!(
        index.counts.live_checks, before,
        "held bound-due rebuild paid live_bytes on retry"
    );
    assert!(batch(
        &mut index,
        &mut fake,
        vec![d(&["a.txt", "b.txt", "c.txt", "d.txt", "e.txt", "f.txt"])]
    ));
    assert_eq!(
        index.counts.live_checks, before,
        "held bound-due rebuild paid live_bytes on batch"
    );
}

// ------------------------------------------------------------------ C7: K13 (every_short_scope_history_equals_the_model & scope_histories_long)

mod k13 {
    use super::*;
    use flashrail_index::platform::fake::store::{FakeStore, StopKind, WriteKind};
    use flashrail_index::platform::fake::volume::{Disk as FakeDisk, FakeNode, FsOp};
    use std::cell::RefCell;
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    pub const X1: u8 = 1;
    pub const X2: u8 = 2;
    pub const R1: u8 = 4;
    pub const R2: u8 = 8;

    /// One child recorded by a parent folder at the last rest where the parent was free and
    /// admitted (SECTION-SCOPE 9.1).
    #[derive(Clone, Debug)]
    struct RecChild {
        name: String,
        folder: bool,
        link: bool,
        hidden: bool,
        kib: u32,
        key: Option<u128>,
    }

    #[derive(Clone, Debug)]
    struct RecFolder {
        children: Vec<RecChild>,
        /// Parent folder key stored in this folder's own header (0 for unit root).
        parent: u128,
        /// Folded path where this folder was last recorded.
        path: Vec<String>,
        /// Whether this folder stayed admitted (Full) at `path` at every rest and durable scope
        /// transition since it was recorded.
        unbroken: bool,
        /// Whether this folder was recorded while Way (only way children stored, not ordinary
        /// files).
        way_only: bool,
        /// Whether this folder was recorded as a link (probed children are `Chain`, not ordinary).
        is_link: bool,
    }

    #[derive(Clone, Debug)]
    struct K13World {
        marks: u8,
        /// Marks last flushed to disk per unit (or globally when no full-disk scope is owed).
        durable_marks: u8,
        /// Snapshot of `rec` as of `durable_marks` (for a full-disk scope change undone by a stop
        /// before any flush, SECTION-SCOPE 1.4).
        durable_rec: BTreeMap<(u32, u128), RecFolder>,
        /// Tracked folder state by `(unit, key)`.
        rec: BTreeMap<(u32, u128), RecFolder>,
        /// Folded paths (unit, path) that were named roots or carried paths at the last rest and
        /// stayed admitted (for entering below a held broken ancestor, D-b / SECTION-SCOPE 9.1).
        carried: BTreeSet<(u32, Vec<String>)>,
        /// Folders held busy by `(unit, key)`.
        held: BTreeSet<(u32, u128)>,
        /// Monotonic fake filesystem timestamp.
        fs_time: u32,
        /// Monotonic file size counter so every edit changes `kib`.
        next_kib: u32,
        /// Toggle states for reversible structural ops.
        e_renamed: bool,
        d_lower: bool,
        dk_swapped: bool,
        r_moved_out: bool,
        d_link: bool,
        d_hidden: bool,
        unit1_away: bool,
        /// Folders whose content is currently stored in their unit's base file.
        in_base: BTreeSet<(u32, u128)>,
        /// Folders reached by the last settled composed walk.
        last_reached: BTreeSet<(u32, u128)>,
        /// The marks unit 1 last resolved with a known mount (when `unit1_away`, `hides_absent`
        /// keeps unit 1's scope frozen until `volumes_changed` brings its mount back).
        unit1_seen_marks: u8,
    }

    #[derive(Clone)]
    struct StartSnap {
        disk: FakeDisk,
        store: FakeStore,
        clock_ms: u64,
        world: K13World,
    }

    pub fn scope_of(marks: u8) -> Scope {
        let mut roots = vec!["C:\\".into(), "D:\\".into()];
        if marks & R1 != 0 {
            roots.push("C:\\E\\D\\R".into());
        }
        if marks & R2 != 0 {
            roots.push("C:\\E\\D\\R\\S".into());
        }
        let mut excluded = Vec::new();
        if marks & X1 != 0 {
            excluded.push("C:\\E".into());
            excluded.push("D:\\E".into());
        }
        if marks & X2 != 0 {
            excluded.push("C:\\E\\K".into());
        }
        Scope {
            roots,
            excluded,
            ..scope()
        }
    }

    fn k13_bounds() -> Bounds {
        Bounds {
            growth: 1,
            chunk_folders: 16,
            ..Bounds::FULL
        }
    }

    fn open_k13(fake: &mut Fake, marks: u8) -> Engine {
        Engine::open(fake, 1, scope_of(marks), Inputs::default(), k13_bounds()).expect("open k13")
    }

    fn rest_k13(engine: &mut Engine, fake: &mut Fake, ctx: &str) -> Result<(), String> {
        fake.clock.millis += 60_000;
        let _ = engine.summon(fake);
        if rested_in(engine, fake, 256) {
            return Ok(());
        }
        Err(format!(
            "{ctx}: never came to rest (job={:?}, owed0={:?}, owed1={:?}, news0={}, news1={}, busy0={:?}, busy1={:?})",
            engine.index.job(),
            engine.index.tree(0).map(|t| t.owed.clone()),
            engine.index.tree(1).map(|t| t.owed.clone()),
            fake.has_news(0),
            fake.has_news(1),
            fake.disk.unit(0).map(|u| u.busy.clone()),
            fake.disk.unit(1).map(|u| u.busy.clone()),
        ))
    }

    fn fold(s: &str) -> String {
        s.to_ascii_uppercase()
    }

    fn u16_to_str(units: &[u16]) -> String {
        String::from_utf16_lossy(units)
    }

    fn find_path_by_key(disk: &FakeDisk, unit: u32, key: u128) -> Option<Vec<Vec<u16>>> {
        fn visit(node: &FakeNode, key: u128, path: &mut Vec<Vec<u16>>) -> Option<Vec<Vec<u16>>> {
            if node.folder && node.key == key {
                return Some(path.clone());
            }
            for child in &node.children {
                if child.folder {
                    path.push(child.name.clone());
                    if let Some(found) = visit(child, key, path) {
                        return Some(found);
                    }
                    path.pop();
                }
            }
            None
        }
        let u = disk.unit(unit)?;
        visit(&u.root, key, &mut Vec::new())
    }

    fn find_parent_and_name_by_key(
        disk: &FakeDisk,
        unit: u32,
        key: u128,
    ) -> Option<(u128, String)> {
        fn visit(node: &FakeNode, key: u128) -> Option<(u128, String)> {
            for child in &node.children {
                if child.folder {
                    if child.key == key {
                        return Some((node.key, fold(&u16_to_str(&child.name))));
                    }
                    if let Some(found) = visit(child, key) {
                        return Some(found);
                    }
                }
            }
            None
        }
        let u = disk.unit(unit)?;
        visit(&u.root, key)
    }

    fn is_excluded(unit: u32, path: &[String], marks: u8) -> bool {
        if marks & X1 != 0 && path == ["E"] {
            return true;
        }
        if unit == 0 && marks & X2 != 0 && path == ["E", "K"] {
            return true;
        }
        false
    }

    fn named_roots(unit: u32, marks: u8) -> Vec<Vec<String>> {
        let mut out = Vec::new();
        if unit == 0 {
            if marks & R1 != 0 {
                out.push(vec!["E".into(), "D".into(), "R".into()]);
            }
            if marks & R2 != 0 {
                out.push(vec!["E".into(), "D".into(), "R".into(), "S".into()]);
            }
        }
        out
    }

    fn is_named_root(unit: u32, path: &[String], marks: u8) -> bool {
        named_roots(unit, marks)
            .iter()
            .any(|r| r.as_slice() == path)
    }

    fn leads_to_named(unit: u32, path: &[String], marks: u8) -> bool {
        named_roots(unit, marks)
            .iter()
            .any(|r| r.len() > path.len() && r[..path.len()] == *path)
    }

    fn leads_to_carried(
        unit: u32,
        path: &[String],
        carried: &BTreeSet<(u32, Vec<String>)>,
    ) -> bool {
        carried
            .iter()
            .any(|(u, p)| *u == unit && p.len() > path.len() && p[..path.len()] == *path)
    }

    fn disk_children(node: &FakeNode) -> Vec<RecChild> {
        node.children
            .iter()
            .map(|c| RecChild {
                name: u16_to_str(&c.name),
                folder: c.folder,
                link: c.reparse,
                hidden: c.hidden,
                kib: c.kib,
                key: c.folder.then_some(c.key),
            })
            .collect()
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum WalkRole {
        Full,
        Way,
    }

    /// Walks the pure disk model (no holds) to determine each folder's live role and folded path,
    /// including absent units so going absent without a scope change does not falsely break
    /// recorded folders when the unit returns held.
    fn live_roles(disk: &FakeDisk, marks: u8) -> BTreeMap<(u32, u128), (Vec<String>, WalkRole)> {
        let mut out = BTreeMap::new();
        for u in &disk.units {
            fn visit(
                unit: u32,
                node: &FakeNode,
                path: &mut Vec<String>,
                role: WalkRole,
                marks: u8,
                out: &mut BTreeMap<(u32, u128), (Vec<String>, WalkRole)>,
            ) {
                out.insert((unit, node.key), (path.clone(), role));
                if node.reparse {
                    // Links can still lead to named roots below via probe (Chain).
                    for child in &node.children {
                        if !child.folder {
                            continue;
                        }
                        path.push(fold(&u16_to_str(&child.name)));
                        if is_named_root(unit, path, marks) {
                            visit(unit, child, path, WalkRole::Full, marks, out);
                        } else if leads_to_named(unit, path, marks) {
                            visit(unit, child, path, WalkRole::Way, marks, out);
                        }
                        path.pop();
                    }
                    return;
                }
                for child in &node.children {
                    if !child.folder {
                        continue;
                    }
                    path.push(fold(&u16_to_str(&child.name)));
                    let excl = is_excluded(unit, path, marks);
                    let named = is_named_root(unit, path, marks);
                    let leads = leads_to_named(unit, path, marks);
                    let ordinary =
                        role == WalkRole::Full && !excl && !child.hidden && !child.reparse;
                    let next_role = if ordinary || (named && !child.reparse) {
                        Some(WalkRole::Full)
                    } else if leads {
                        Some(WalkRole::Way)
                    } else {
                        None
                    };
                    if let Some(nr) = next_role {
                        visit(unit, child, path, nr, marks, out);
                    }
                    path.pop();
                }
            }
            visit(
                u.id,
                &u.root,
                &mut Vec::new(),
                WalkRole::Full,
                marks,
                &mut out,
            );
        }
        out
    }

    impl K13World {
        fn new() -> Self {
            Self {
                marks: 0,
                durable_marks: 0,
                durable_rec: BTreeMap::new(),
                rec: BTreeMap::new(),
                carried: BTreeSet::new(),
                held: BTreeSet::new(),
                fs_time: 1_800_000_000,
                next_kib: 10,
                e_renamed: false,
                d_lower: false,
                dk_swapped: false,
                r_moved_out: false,
                d_link: false,
                d_hidden: false,
                unit1_away: false,
                in_base: BTreeSet::new(),
                last_reached: BTreeSet::new(),
                unit1_seen_marks: 0,
            }
        }

        fn bump_time(&mut self) -> u32 {
            self.fs_time += 1;
            self.fs_time
        }

        fn edit_in(&mut self, disk: &mut FakeDisk, unit: u32, folder_key: u128) {
            let Some(mut path) = find_path_by_key(disk, unit, folder_key) else {
                return;
            };
            let file_name = disk.node(unit, &path).and_then(|n| {
                n.children
                    .iter()
                    .find(|c| !c.folder)
                    .map(|c| c.name.clone())
            });
            if let Some(name) = file_name {
                path.push(name);
                self.next_kib += 1;
                let kib = self.next_kib;
                let t = self.bump_time();
                let _ = disk.apply(&FsOp::Write { unit, path, kib }, t);
            }
        }

        fn edit_all_files(&mut self, disk: &mut FakeDisk) {
            let mut targets = Vec::new();
            for u in &disk.units {
                fn collect(
                    unit: u32,
                    node: &FakeNode,
                    path: &mut Vec<Vec<u16>>,
                    out: &mut Vec<(u32, Vec<Vec<u16>>)>,
                ) {
                    for c in &node.children {
                        path.push(c.name.clone());
                        if c.folder {
                            collect(unit, c, path, out);
                        } else {
                            out.push((unit, path.clone()));
                        }
                        path.pop();
                    }
                }
                collect(u.id, &u.root, &mut Vec::new(), &mut targets);
            }
            for (unit, path) in targets {
                self.next_kib += 1;
                let kib = self.next_kib;
                let t = self.bump_time();
                let _ = disk.apply(&FsOp::Write { unit, path, kib }, t);
            }
        }

        /// Saves current `rec` snapshot as durable once `marks` is flushed on disk.
        fn mark_durable(&mut self) {
            self.durable_marks = self.marks;
            self.durable_rec = self.rec.clone();
        }

        /// Restores `rec` to the last durable snapshot before a stop when an unflushed
        /// full-disk scope change never reached disk (SECTION-SCOPE 1.4).
        fn restore_unflushed_before_reopen(&mut self, disk: &FakeDisk, new_marks: u8) {
            if self.durable_marks != self.marks {
                self.rec = self.durable_rec.clone();
                let dm = self.durable_marks;
                self.note_scope_transition(disk, dm, new_marks);
            }
        }
        /// Applies an intermediate durable scope transition for units whose mount is currently
        /// known (unit 0 always; unit 1 only when present, since `hides_absent` defers unit 1's
        /// compare until its mount returns in `set_units`).
        fn note_scope_transition(&mut self, disk: &FakeDisk, old_marks: u8, new_marks: u8) {
            let old_roles = live_roles(disk, old_marks);
            let new_roles = live_roles(disk, new_marks);
            let unit1_present = !self.unit1_away;
            if unit1_present {
                self.unit1_seen_marks = new_marks;
            }
            for (&(u, k), rec) in &mut self.rec {
                if u == 1 && !unit1_present {
                    continue;
                }
                if !rec.unbroken {
                    continue;
                }
                let still_full = new_roles
                    .get(&(u, k))
                    .is_some_and(|(p, r)| *r == WalkRole::Full && *p == rec.path);
                let still_way = rec.way_only
                    && new_roles
                        .get(&(u, k))
                        .is_some_and(|(p, r)| *r == WalkRole::Way && *p == rec.path);
                if !still_full && !still_way {
                    rec.unbroken = false;
                }
            }
            // Update carried paths: a path that was named (or carried) and Full under old_marks,
            // and is no longer named under new_marks but still Full (e.g. D-b: exclusion removed
            // while E held, then root removed).
            let mut next_carried = BTreeSet::new();
            for (u, path) in &self.carried {
                if new_roles
                    .values()
                    .any(|(p, r)| *r == WalkRole::Full && p == path)
                    && !is_named_root(*u, path, new_marks)
                {
                    next_carried.insert((*u, path.clone()));
                }
            }
            for u in [0u32, 1u32] {
                for r in named_roots(u, old_marks) {
                    if !is_named_root(u, &r, new_marks)
                        && old_roles
                            .values()
                            .any(|(p, role)| *role == WalkRole::Full && p == &r)
                        && new_roles
                            .values()
                            .any(|(p, role)| *role == WalkRole::Full && p == &r)
                    {
                        next_carried.insert((u, r));
                    }
                }
            }
            self.carried = next_carried;
        }

        /// Reflects a completed rebuild of `unit`: unreached folders are purged from the base and
        /// list, reached folders enter the new base, and blind reached folders keep only their
        /// passing children (`LiveTree::live`, SECTION-SCOPE 2.5 / 6.1).
        fn on_rebuild(&mut self, unit: u32) {
            let reached = &self.last_reached;
            self.rec
                .retain(|&(u, k), _| u != unit || reached.contains(&(u, k)));
            self.in_base
                .retain(|&(u, k)| u != unit || reached.contains(&(u, k)));
            for &(u, k) in reached {
                if u != unit {
                    continue;
                }
                self.in_base.insert((u, k));
                if let Some(rf) = self.rec.get_mut(&(u, k)) {
                    if !rf.unbroken {
                        let base_path = rf.path.clone();
                        let marks = self.marks;
                        let carried = &self.carried;
                        rf.children.retain(|c| {
                            if !c.folder {
                                return false;
                            }
                            let mut cp = base_path.clone();
                            cp.push(fold(&c.name));
                            is_named_root(u, &cp, marks)
                                || leads_to_named(u, &cp, marks)
                                || carried.contains(&(u, cp.clone()))
                                || leads_to_carried(u, &cp, carried)
                        });
                    }
                }
            }
        }

        /// Reflects a completed rewrite of `unit`: unreached folders that exist only in records
        /// (not in `in_base`) are dropped from the rewritten list (`step_rewrite`).
        fn on_rewrite(&mut self, unit: u32) {
            let reached = &self.last_reached;
            let in_base = &self.in_base;
            self.rec.retain(|&(u, k), _| {
                u != unit || reached.contains(&(u, k)) || in_base.contains(&(u, k))
            });
        }

        /// Computes the expected file rows `(path, kib)` at rest using SECTION-SCOPE 9.1's
        /// composed-content walk, updates `rec` for every free admitted folder reached by the
        /// composed walk, and returns `(expected_files, saw_stored_differing_from_disk)`.
        fn settle_and_expect(&mut self, disk: &FakeDisk) -> (Vec<(String, u32)>, bool) {
            // Collect free folders' current disk children map so held parents can check
            // `moved_to_free` ("placed here or nowhere", SECTION-SCOPE 9.1).
            let mut free_places: BTreeMap<(u32, u128), (u128, String)> = BTreeMap::new();
            let mut present_units: BTreeSet<u32> = BTreeSet::new();
            for u in &disk.units {
                if !u.present {
                    continue;
                }
                present_units.insert(u.id);
                fn collect_free(
                    unit: u32,
                    node: &FakeNode,
                    held: &BTreeSet<(u32, u128)>,
                    free_places: &mut BTreeMap<(u32, u128), (u128, String)>,
                ) {
                    if !held.contains(&(unit, node.key)) && !node.reparse {
                        for c in &node.children {
                            if c.folder {
                                free_places
                                    .insert((unit, c.key), (node.key, fold(&u16_to_str(&c.name))));
                            }
                        }
                    }
                    for c in &node.children {
                        if c.folder {
                            collect_free(unit, c, held, free_places);
                        }
                    }
                }
                collect_free(u.id, &u.root, &self.held, &mut free_places);
            }

            // Now run the composed-content walk (SECTION-SCOPE 9.1), recording every folder
            // reached and updating `rec` for free reached folders.
            let mut files: Vec<(String, u32)> = Vec::new();
            let mut saw_diff = false;
            let mut reached: BTreeMap<(u32, u128), (Vec<String>, WalkRole)> = BTreeMap::new();
            let mut fresh_free: Vec<((u32, u128), RecFolder)> = Vec::new();
            for u in &disk.units {
                if !u.present {
                    continue;
                }
                let mount = u.mount.as_str();
                #[allow(clippy::too_many_arguments)]
                fn walk(
                    disk: &FakeDisk,
                    unit: u32,
                    mount: &str,
                    parent_key: u128,
                    key: u128,
                    prefixes: &[(Vec<String>, bool)],
                    folded_path: &mut Vec<String>,
                    role: WalkRole,
                    marks: u8,
                    held: &BTreeSet<(u32, u128)>,
                    rec: &BTreeMap<(u32, u128), RecFolder>,
                    carried: &BTreeSet<(u32, Vec<String>)>,
                    free_places: &BTreeMap<(u32, u128), (u128, String)>,
                    reached: &mut BTreeMap<(u32, u128), (Vec<String>, WalkRole)>,
                    fresh_free: &mut Vec<((u32, u128), RecFolder)>,
                    files: &mut Vec<(String, u32)>,
                    saw_diff: &mut bool,
                ) {
                    let is_held = held.contains(&(unit, key));
                    let live_node =
                        find_path_by_key(disk, unit, key).and_then(|p| disk.node(unit, &p));

                    // Determine children source (free -> disk; held unbroken -> recorded;
                    // held broken -> recorded passing children only for named/carried ways).
                    let is_link = if !is_held {
                        live_node.is_some_and(|n| n.reparse)
                    } else {
                        rec.get(&(unit, key)).is_some_and(|rf| rf.is_link)
                    };
                    let effective_role = if is_link { WalkRole::Way } else { role };
                    reached.insert((unit, key), (folded_path.clone(), effective_role));
                    let (children, answers_files, from_held) = if !is_held {
                        let Some(node) = live_node else { return };
                        let kids = disk_children(node);
                        if node.reparse {
                            let probed_kids: Vec<RecChild> = kids
                                .iter()
                                .filter(|c| {
                                    if !c.folder {
                                        return false;
                                    }
                                    let mut cp = folded_path.clone();
                                    cp.push(fold(&c.name));
                                    is_named_root(unit, &cp, marks)
                                        || leads_to_named(unit, &cp, marks)
                                })
                                .cloned()
                                .collect();
                            fresh_free.push((
                                (unit, key),
                                RecFolder {
                                    children: probed_kids,
                                    parent: parent_key,
                                    path: folded_path.clone(),
                                    unbroken: true,
                                    way_only: true,
                                    is_link: true,
                                },
                            ));
                            (kids, false, false)
                        } else {
                            // The follower only stores non-hidden children, plus hidden folders
                            // that are or lead to a named root under the scope in force at this
                            // listing (as `Chain`).
                            let stored_kids: Vec<RecChild> = kids
                                .iter()
                                .filter(|c| {
                                    if !c.hidden {
                                        return true;
                                    }
                                    if !c.folder {
                                        return false;
                                    }
                                    let mut cp = folded_path.clone();
                                    cp.push(fold(&c.name));
                                    is_named_root(unit, &cp, marks)
                                        || leads_to_named(unit, &cp, marks)
                                })
                                .cloned()
                                .collect();
                            fresh_free.push((
                                (unit, key),
                                RecFolder {
                                    children: stored_kids,
                                    parent: parent_key,
                                    path: folded_path.clone(),
                                    unbroken: true,
                                    way_only: role == WalkRole::Way,
                                    is_link: false,
                                },
                            ));
                            (kids, role == WalkRole::Full, false)
                        }
                    } else if let Some(rf) = rec.get(&(unit, key)) {
                        if let Some(node) = live_node {
                            let live_kids = disk_children(node);
                            if live_kids.len() != rf.children.len()
                                || live_kids.iter().zip(&rf.children).any(|(a, b)| {
                                    a.name != b.name
                                        || a.kib != b.kib
                                        || a.hidden != b.hidden
                                        || a.link != b.link
                                })
                            {
                                *saw_diff = true;
                            }
                        }
                        if rf.unbroken && !rf.way_only && rf.path == *folded_path {
                            (rf.children.clone(), role == WalkRole::Full, true)
                        } else {
                            // Held and broken (or Way): gives no files; below it only named
                            // roots and carried paths enter (SECTION-SCOPE 9.1).
                            (rf.children.clone(), false, true)
                        }
                    } else {
                        return;
                    };

                    for child in children {
                        let cf = fold(&child.name);
                        folded_path.push(cf.clone());

                        if !child.folder {
                            if answers_files && !child.hidden {
                                for (p, _) in prefixes {
                                    let mut full_parts = p.clone();
                                    full_parts.push(child.name.clone());
                                    let full = format!("{mount}\\{}", full_parts.join("\\"));
                                    files.push((full, child.kib));
                                }
                            }
                        } else {
                            let ck = child.key.expect("folder key");
                            // If parent is held, a child's own entry is dropped if a free folder
                            // lists it elsewhere (`placed here or nowhere`, SECTION-SCOPE 9.1).
                            let moved_to_free = from_held
                                && free_places
                                    .get(&(unit, ck))
                                    .is_some_and(|(p, n)| *p != key || *n != cf);
                            // `pointed(ck)` (tree.rs:988): `ck`'s own stored `(parent, name)`
                            // agrees with `(key, cf)` iff:
                            // - `ck` is held -> its header's `(parent, name)` equals `(key, cf)`
                            //   (even if an ancestor was renamed so `rf.path != folded_path`,
                            //   in which case `ck` is placed as blind);
                            // - `ck` is free -> its live disk `(parent, name)` equals `(key, cf)`
                            //   (always true when parent is also free).
                            let pointed = if held.contains(&(unit, ck)) {
                                rec.get(&(unit, ck)).is_some_and(|rf| {
                                    rf.parent == key
                                        && rf.path.last().map(String::as_str) == Some(cf.as_str())
                                })
                            } else if from_held {
                                find_parent_and_name_by_key(disk, unit, ck)
                                    .is_some_and(|(p, n)| p == key && n == cf)
                            } else {
                                true
                            };

                            let excl = is_excluded(unit, folded_path, marks);
                            let named = is_named_root(unit, folded_path, marks);
                            let leads = leads_to_named(unit, folded_path, marks);
                            // A link probes named roots alone, never carried paths.
                            let is_carried = !is_link
                                && !child.link
                                && carried.contains(&(unit, folded_path.clone()));
                            let leads_c = !is_link
                                && !child.link
                                && leads_to_carried(unit, folded_path, carried);

                            let ordinary = !is_link
                                && role == WalkRole::Full
                                && !excl
                                && !child.hidden
                                && !child.link;

                            let next_role = if ordinary || (named && !child.link) {
                                Some(WalkRole::Full)
                            } else if leads {
                                Some(WalkRole::Way)
                            } else {
                                None
                            };
                            let passes =
                                next_role.is_some() && (named || leads || is_carried || leads_c);

                            let can_enter = !moved_to_free && (answers_files || passes) && pointed;
                            if can_enter {
                                if let Some(nr) = next_role {
                                    let mut child_prefixes: Vec<(Vec<String>, bool)> = Vec::new();
                                    if ordinary || is_carried {
                                        for (p, sb) in prefixes {
                                            let saw_blind = *sb || !answers_files;
                                            // Mirror Seed 82 (`publish.rs:278-293`): an outer root
                                            // that crossed a blind parent never shadows an active
                                            // named root.
                                            if named && !child.link && saw_blind {
                                                continue;
                                            }
                                            let mut np = p.clone();
                                            np.push(child.name.clone());
                                            child_prefixes.push((np, saw_blind));
                                        }
                                    }
                                    if named && !child.link {
                                        // A named root spells rows under its own typed path
                                        // (e.g. `C:\E\D\R` even when disk has `d`).
                                        let typed: Vec<String> = folded_path.clone();
                                        if !child_prefixes.iter().any(|(p, _)| *p == typed) {
                                            child_prefixes.push((typed, false));
                                        }
                                    }
                                    if nr == WalkRole::Way && child_prefixes.is_empty() {
                                        // Keep display path for carried descendants if parent was
                                        // broken/Way.
                                        for (p, sb) in prefixes {
                                            let mut np = p.clone();
                                            np.push(child.name.clone());
                                            child_prefixes.push((np, *sb || !answers_files));
                                        }
                                    }
                                    walk(
                                        disk,
                                        unit,
                                        mount,
                                        key,
                                        ck,
                                        &child_prefixes,
                                        folded_path,
                                        nr,
                                        marks,
                                        held,
                                        rec,
                                        carried,
                                        free_places,
                                        reached,
                                        fresh_free,
                                        files,
                                        saw_diff,
                                    );
                                }
                            }
                        }

                        folded_path.pop();
                    }
                }
                walk(
                    disk,
                    u.id,
                    mount,
                    0,
                    1,
                    &[(Vec::new(), false)],
                    &mut Vec::new(),
                    WalkRole::Full,
                    self.marks,
                    &self.held,
                    &self.rec,
                    &self.carried,
                    &free_places,
                    &mut reached,
                    &mut fresh_free,
                    &mut files,
                    &mut saw_diff,
                );
            }
            let fresh_keys: BTreeSet<(u32, u128)> = fresh_free.iter().map(|(k, _)| *k).collect();
            for (k, rf) in fresh_free {
                self.rec.insert(k, rf);
            }
            // A free folder not reached by the walk (e.g. `listed_nowhere` under a held parent)
            // still updates its stored pointer when a rename/move occurs under a placed parent
            // (`Look::keeps` keeps the record and lists the free child at its new disk path).
            for (&(u, k), rf) in &mut self.rec {
                if !present_units.contains(&u)
                    || self.held.contains(&(u, k))
                    || fresh_keys.contains(&(u, k))
                {
                    continue;
                }
                if let Some((live_parent, _)) = find_parent_and_name_by_key(disk, u, k) {
                    if reached.contains_key(&(u, live_parent)) {
                        if let Some(raw_p) = find_path_by_key(disk, u, k) {
                            let folded_p: Vec<String> =
                                raw_p.iter().map(|s| fold(&u16_to_str(s))).collect();
                            if rf.parent != live_parent || rf.path != folded_p {
                                rf.parent = live_parent;
                                rf.path = folded_p;
                                rf.unbroken = false;
                            }
                        }
                    }
                }
            }
            self.last_reached = reached.keys().copied().collect();
            // Any folder on a present unit not reached at its recorded path and role is now broken.
            for (&(u, k), rf) in &mut self.rec {
                if !present_units.contains(&u) || !rf.unbroken {
                    continue;
                }
                let ok = reached.get(&(u, k)).is_some_and(|(p, r)| {
                    *p == rf.path
                        && ((*r == WalkRole::Full && !rf.way_only)
                            || (*r == WalkRole::Way && rf.way_only))
                });
                if !ok {
                    rf.unbroken = false;
                }
            }
            // Any carried path whose ancestors are all currently free and unbroken no longer
            // needs carrying (every ancestor has listed it ordinarily).
            self.carried.retain(|(u, path)| {
                let mut prefix = Vec::new();
                for seg in &path[..path.len().saturating_sub(1)] {
                    prefix.push(seg.clone());
                    let broken_or_held = self.rec.iter().any(|(&(ru, rk), rf)| {
                        ru == *u
                            && rf.path == prefix
                            && (self.held.contains(&(ru, rk)) || !rf.unbroken)
                    });
                    if broken_or_held {
                        return true;
                    }
                }
                false
            });
            files.sort();
            files.dedup();
            (files, saw_diff)
        }
    }

    fn file_rows(index: &Index, fake: &Fake) -> Vec<(String, u32)> {
        let rows = index.search().rows(&fake.store);
        let mut out: Vec<(String, u32)> = rows
            .iter()
            .flat_map(|r| r.iter())
            .filter(|r| !r.is_dir && r.path.ends_with(".txt"))
            .map(|r| (r.path.clone(), r.kib))
            .collect();
        out.sort();
        out
    }

    fn build_starts() -> Vec<StartSnap> {
        let mut starts = Vec::with_capacity(32);
        for idx in 0..32u8 {
            let with_base = (idx & 16) != 0;
            let marks = idx & 15;
            let mut fake = Fake::new(1);
            fake.clock.millis = 1_700_000_000_000;
            fake.disk.add_unit(
                0,
                "C:",
                SourceKind::Journal,
                dir(
                    "",
                    1,
                    vec![
                        leaf("top.txt"),
                        dir(
                            "E",
                            2,
                            vec![
                                leaf("e.txt"),
                                dir(
                                    "D",
                                    3,
                                    vec![
                                        leaf("d.txt"),
                                        dir(
                                            "R",
                                            4,
                                            vec![leaf("r.txt"), dir("S", 5, vec![leaf("s.txt")])],
                                        ),
                                    ],
                                ),
                                dir("K", 6, vec![leaf("k.txt")]),
                            ],
                        ),
                    ],
                ),
            );
            fake.disk.add_unit(
                1,
                "D:",
                SourceKind::Journal,
                dir("", 1, vec![dir("E", 2, vec![leaf("f.txt")])]),
            );
            let mut world = K13World::new();
            let mut engine = open_k13(&mut fake, 0);
            rest_k13(&mut engine, &mut fake, "start init").expect("start init");
            let _ = world.settle_and_expect(&fake.disk);
            // Initial crawl automatically builds the first base for both units (`bound_due`).
            world.on_rebuild(0);
            world.on_rebuild(1);
            world.mark_durable();
            if marks != 0 {
                world.note_scope_transition(&fake.disk, 0, marks);
                world.marks = marks;
                engine
                    .apply_scope(&mut fake, scope_of(marks), Filters::default())
                    .expect("start marks");
                rest_k13(&mut engine, &mut fake, "start marks").expect("start marks");
                let _ = world.settle_and_expect(&fake.disk);
                world.mark_durable();
            }
            if with_base {
                let r0 = engine.index.tables(0).map_or(0, |t| t.records());
                let r1 = engine.index.tables(1).map_or(0, |t| t.records());
                let target = if r0 >= r1 { 0 } else { 1 };
                let installs_before = engine.index.counts.installs;
                engine.index.start(true);
                rest_k13(&mut engine, &mut fake, "start base").expect("start base");
                if engine.index.counts.installs > installs_before {
                    world.on_rebuild(target);
                }
                let _ = world.settle_and_expect(&fake.disk);
                world.mark_durable();
            }
            drop(engine);
            fake.store.stop(StopKind::Kill);
            fake.store.reopen();
            fake.process_ended();
            starts.push(StartSnap {
                disk: fake.disk,
                store: fake.store,
                clock_ms: fake.clock.millis,
                world,
            });
        }
        starts
    }

    thread_local! {
        static STARTS: RefCell<Option<Vec<StartSnap>>> = const { RefCell::new(None) };
    }

    fn snap_of(start_idx: usize) -> StartSnap {
        STARTS.with(|cell| {
            let mut slot = cell.borrow_mut();
            let list = slot.get_or_insert_with(build_starts);
            list[start_idx].clone()
        })
    }

    fn sync_busy(disk: &mut FakeDisk, held: &BTreeSet<(u32, u128)>) {
        for u in &mut disk.units {
            u.busy.clear();
            for &(hu, hk) in held {
                if hu == u.id {
                    u.busy.push((hk, u64::MAX, false));
                }
            }
        }
    }

    fn reopen_k13(
        engine: &mut Option<Engine>,
        fake: &mut Fake,
        marks: u8,
        stop_kind: StopKind,
        already_stopped: bool,
    ) {
        engine.take();
        fake.store.stop_at = None;
        if !already_stopped {
            fake.store.stop(stop_kind);
        }
        fake.store.reopen();
        fake.process_ended();
        *engine = Some(open_k13(fake, marks));
    }

    fn apply_op(
        engine: &mut Option<Engine>,
        fake: &mut Fake,
        world: &mut K13World,
        op: u8,
    ) -> (bool, Option<(u32, bool)>) {
        let mut reopened = false;
        let mut job: Option<(u32, bool)> = None;
        let eng = engine.as_mut().expect("engine open");
        match op {
            0..=3 => {
                let bit = 1u8 << op;
                let old = world.marks;
                world.marks ^= bit;
                world.note_scope_transition(&fake.disk, old, world.marks);
                eng.apply_scope(fake, scope_of(world.marks), Filters::default())
                    .expect("toggle mark");
                world.mark_durable();
            }
            4 => {
                let old = world.marks;
                world.marks ^= X1;
                world.note_scope_transition(&fake.disk, old, world.marks);
                fake.store.full = true;
                let _ = eng.apply_scope(fake, scope_of(world.marks), Filters::default());
                fake.store.full = false;
                // Note: `durable_marks` stays `old` until a subsequent append/rewrite/rebuild
                // flushes the owed SCOPE.
            }
            5 => {
                let target = world.marks ^ X1;
                world.restore_unflushed_before_reopen(&fake.disk, target);
                let old = world.marks;
                world.marks = target;
                if world.durable_marks == old {
                    world.note_scope_transition(&fake.disk, old, world.marks);
                }
                fake.store.stop_at = Some((WriteKind::Write, 0, StopKind::Kill));
                let _ = eng.apply_scope(fake, scope_of(world.marks), Filters::default());
                let stopped = fake.store.stopped;
                reopen_k13(engine, fake, world.marks, StopKind::Kill, stopped);
                world.mark_durable();
                reopened = true;
            }
            6 => {
                // Flush #1 Kill happens after unit 0's flush and after unit 1's writes have
                // reached the OS cache, so the new SCOPE (with its dates from `old -> target`)
                // survives the kill on both units.
                let old = world.marks;
                world.marks ^= X1;
                world.note_scope_transition(&fake.disk, old, world.marks);
                fake.store.stop_at = Some((WriteKind::Flush, 1, StopKind::Kill));
                let _ = eng.apply_scope(fake, scope_of(world.marks), Filters::default());
                let stopped = fake.store.stopped;
                reopen_k13(engine, fake, world.marks, StopKind::Kill, stopped);
                world.mark_durable();
                reopened = true;
            }
            7 => {
                let target = world.marks ^ X1;
                let old = world.marks;
                world.marks = target;
                world.note_scope_transition(&fake.disk, old, world.marks);
                let _ = eng.apply_scope(fake, scope_of(world.marks), Filters::default());
                reopen_k13(engine, fake, world.marks, StopKind::Kill, false);
                world.mark_durable();
                reopened = true;
            }
            8 => {
                let target = world.marks ^ X1;
                world.restore_unflushed_before_reopen(&fake.disk, target);
                let old = world.marks;
                world.marks = target;
                if world.durable_marks == old {
                    world.note_scope_transition(&fake.disk, old, world.marks);
                }
                fake.store.stop_at = Some((WriteKind::Flush, 0, StopKind::PowerLoss));
                let _ = eng.apply_scope(fake, scope_of(world.marks), Filters::default());
                let stopped = fake.store.stopped;
                reopen_k13(engine, fake, world.marks, StopKind::PowerLoss, stopped);
                world.mark_durable();
                reopened = true;
            }
            9 => {
                let target = world.marks ^ X1;
                world.restore_unflushed_before_reopen(&fake.disk, target);
                let old = world.marks;
                world.marks = target;
                if world.durable_marks == old {
                    world.note_scope_transition(&fake.disk, old, world.marks);
                }
                reopen_k13(engine, fake, world.marks, StopKind::Kill, false);
                world.mark_durable();
                reopened = true;
            }
            10 => {
                // Toggle x1, flush SCOPE with no other append, stop, toggle x1 back, reopen.
                // Under D342, the flushed intermediate SCOPE stands across the stop.
                let orig = world.marks;
                let mid = orig ^ X1;
                eng.apply_scope(fake, scope_of(mid), Filters::default())
                    .expect("flush mid scope");
                world.note_scope_transition(&fake.disk, orig, mid);
                world.note_scope_transition(&fake.disk, mid, orig);
                reopen_k13(engine, fake, orig, StopKind::Kill, false);
                world.mark_durable();
                reopened = true;
            }
            11 => {
                world.edit_all_files(&mut fake.disk);
            }
            12 => {
                world.edit_in(&mut fake.disk, 0, 2);
                if let Some(from) = find_path_by_key(&fake.disk, 0, 2) {
                    let target = if world.e_renamed { "E" } else { "E2" };
                    let t = world.bump_time();
                    if fake.disk.apply(
                        &FsOp::Rename {
                            unit: 0,
                            from,
                            parent: vec![],
                            name: w(target),
                        },
                        t,
                    ) {
                        world.e_renamed = !world.e_renamed;
                    }
                }
            }
            13 => {
                world.edit_in(&mut fake.disk, 0, 3);
                if let Some(from) = find_path_by_key(&fake.disk, 0, 3) {
                    let parent = from[..from.len().saturating_sub(1)].to_vec();
                    let cur = u16_to_str(from.last().expect("D name"));
                    let next = if world.d_lower {
                        cur.to_ascii_uppercase()
                    } else {
                        cur.to_ascii_lowercase()
                    };
                    let t = world.bump_time();
                    if fake.disk.apply(
                        &FsOp::Rename {
                            unit: 0,
                            from,
                            parent,
                            name: w(&next),
                        },
                        t,
                    ) {
                        world.d_lower = !world.d_lower;
                    }
                }
            }
            14 => {
                world.edit_in(&mut fake.disk, 0, 3);
                world.edit_in(&mut fake.disk, 0, 6);
                if let (Some(dp), Some(kp)) = (
                    find_path_by_key(&fake.disk, 0, 3),
                    find_path_by_key(&fake.disk, 0, 6),
                ) {
                    if dp.len() >= 2 && kp.len() >= 2 && dp[..dp.len() - 1] == kp[..kp.len() - 1] {
                        let parent = dp[..dp.len() - 1].to_vec();
                        let d_name = dp.last().unwrap().clone();
                        let k_name = kp.last().unwrap().clone();
                        let mut tmp_path = parent.clone();
                        tmp_path.push(w("SwapTmp"));
                        let t1 = world.bump_time();
                        let _ = fake.disk.apply(
                            &FsOp::Rename {
                                unit: 0,
                                from: dp,
                                parent: parent.clone(),
                                name: w("SwapTmp"),
                            },
                            t1,
                        );
                        let t2 = world.bump_time();
                        let _ = fake.disk.apply(
                            &FsOp::Rename {
                                unit: 0,
                                from: kp,
                                parent: parent.clone(),
                                name: d_name,
                            },
                            t2,
                        );
                        let t3 = world.bump_time();
                        let _ = fake.disk.apply(
                            &FsOp::Rename {
                                unit: 0,
                                from: tmp_path,
                                parent,
                                name: k_name,
                            },
                            t3,
                        );
                        world.dk_swapped = !world.dk_swapped;
                    }
                }
            }
            15 => {
                world.edit_in(&mut fake.disk, 0, 4);
                if let Some(rp) = find_path_by_key(&fake.disk, 0, 4) {
                    let target_parent = if world.r_moved_out {
                        find_path_by_key(&fake.disk, 0, 3).unwrap_or_default()
                    } else {
                        vec![]
                    };
                    let t = world.bump_time();
                    if fake.disk.apply(
                        &FsOp::Rename {
                            unit: 0,
                            from: rp,
                            parent: target_parent,
                            name: w("R"),
                        },
                        t,
                    ) {
                        world.r_moved_out = !world.r_moved_out;
                    }
                }
            }
            16 => {
                world.edit_in(&mut fake.disk, 0, 3);
                if let Some(dp) = find_path_by_key(&fake.disk, 0, 3) {
                    let on = !world.d_link;
                    let t = world.bump_time();
                    if fake.disk.apply(
                        &FsOp::Reparse {
                            unit: 0,
                            path: dp,
                            on,
                        },
                        t,
                    ) {
                        world.d_link = on;
                    }
                }
            }
            17 => {
                world.edit_in(&mut fake.disk, 0, 3);
                if let Some(dp) = find_path_by_key(&fake.disk, 0, 3) {
                    let on = !world.d_hidden;
                    let t = world.bump_time();
                    if fake.disk.apply(
                        &FsOp::Hidden {
                            unit: 0,
                            path: dp,
                            on,
                        },
                        t,
                    ) {
                        world.d_hidden = on;
                    }
                }
            }
            18 => {
                if world.held.contains(&(0, 2)) {
                    world.held.remove(&(0, 2));
                    world.held.remove(&(1, 2));
                } else {
                    world.held.insert((0, 2));
                    world.held.insert((1, 2));
                }
                sync_busy(&mut fake.disk, &world.held);
            }
            19 => {
                if !world.held.remove(&(0, 3)) {
                    world.held.insert((0, 3));
                }
                sync_busy(&mut fake.disk, &world.held);
            }
            20 => {
                if !world.held.remove(&(0, 4)) {
                    world.held.insert((0, 4));
                }
                sync_busy(&mut fake.disk, &world.held);
            }
            21 => {
                let r0 = eng.index.tables(0).map_or(0, |t| t.records());
                let r1 = eng.index.tables(1).map_or(0, |t| t.records());
                let target = if r0 >= r1 { 0 } else { 1 };
                eng.index.start(true);
                job = Some((target, true));
            }
            22 => {
                let r0 = eng.index.tables(0).map_or(0, |t| t.records());
                let r1 = eng.index.tables(1).map_or(0, |t| t.records());
                let target = if r0 >= r1 { 0 } else { 1 };
                eng.index.start(false);
                job = Some((target, false));
            }
            23 => {
                let target = world.marks;
                world.restore_unflushed_before_reopen(&fake.disk, target);
                reopen_k13(engine, fake, world.marks, StopKind::Kill, false);
                world.mark_durable();
                reopened = true;
            }
            24 => {
                let away = !world.unit1_away;
                fake.disk.hides_absent = true;
                let t = world.bump_time();
                let _ = fake.disk.apply(&FsOp::Present { unit: 1, on: !away }, t);
                if !away {
                    // Coming back with D:\E held (SECTION-SCOPE 9.1).
                    world.held.insert((1, 2));
                    sync_busy(&mut fake.disk, &world.held);
                }
                world.unit1_away = away;
                if !away {
                    // Unit 1's mount is known again: compare against `unit1_seen_marks`.
                    let old_u1 = world.unit1_seen_marks;
                    let new_u1 = world.marks;
                    world.unit1_seen_marks = new_u1;
                    if (old_u1 & X1) != (new_u1 & X1) {
                        if let Some(rf) = world.rec.get_mut(&(1, 2)) {
                            rf.unbroken = false;
                        }
                    }
                }
                eng.volumes_changed(fake).expect("volumes_changed");
            }
            _ => unreachable!("invalid op {op}"),
        }
        (reopened, job)
    }

    /// Runs one history `(start_idx, ops)` and checks the model + store invariants at every step.
    /// Returns whether any step saw a held folder whose stored and disk contents differed.
    pub fn run_history(start_idx: usize, ops: &[u8]) -> Result<bool, String> {
        let snap = snap_of(start_idx);
        let mut fake = Fake::new(1);
        fake.disk = snap.disk;
        fake.store = snap.store;
        fake.clock.millis = snap.clock_ms;
        let mut world = snap.world;
        let mut engine = Some(open_k13(&mut fake, world.marks));
        rest_k13(
            engine.as_mut().unwrap(),
            &mut fake,
            &format!("start={start_idx} init"),
        )?;
        let mut saw_diff = false;

        for (step_idx, &op) in ops.iter().enumerate() {
            let (reopened, job) = apply_op(&mut engine, &mut fake, &mut world, op);
            let eng = engine.as_mut().unwrap();

            // C2 at reopen: no row on the first publish may come from an excluded path that
            // has no named root clearing it.
            if reopened {
                let first = file_rows(&eng.index, &fake);
                if eng.index.counts.quarantined != 0 {
                    return Err(format!(
                        "start={start_idx} ops={ops:?} step={step_idx} op={op}: quarantined on reopen"
                    ));
                }
                for (path, _) in &first {
                    let upper = path.to_ascii_uppercase();
                    if world.marks & X1 != 0
                        && (upper.starts_with("C:\\E\\") || upper.starts_with("D:\\E\\"))
                    {
                        let under_r1 = world.marks & R1 != 0 && upper.starts_with("C:\\E\\D\\R\\");
                        let under_r2 =
                            world.marks & R2 != 0 && upper.starts_with("C:\\E\\D\\R\\S\\");
                        if !under_r1 && !under_r2 {
                            return Err(format!(
                                "start={start_idx} ops={ops:?} step={step_idx} op={op}: C2 excluded row leaked on reopen: {path}"
                            ));
                        }
                    }
                    if world.marks & X2 != 0 && upper.starts_with("C:\\E\\K\\") {
                        return Err(format!(
                            "start={start_idx} ops={ops:?} step={step_idx} op={op}: C2 X2 excluded row leaked on reopen: {path}"
                        ));
                    }
                }
            }

            let flushes_before = eng.index.counts.flushes;
            let installs_before = eng.index.counts.installs;
            rest_k13(
                eng,
                &mut fake,
                &format!("start={start_idx} ops={ops:?} step={step_idx} op={op}"),
            )?;
            if eng.index.counts.quarantined != 0 {
                return Err(format!(
                    "start={start_idx} ops={ops:?} step={step_idx} op={op}: unit quarantined"
                ));
            }
            if eng.index.counts.installs > installs_before {
                if let Some((unit, is_rebuild)) = job {
                    if is_rebuild {
                        world.on_rebuild(unit);
                    } else {
                        world.on_rewrite(unit);
                    }
                }
            }
            let (expected, diff) = world.settle_and_expect(&fake.disk);
            if eng.index.counts.flushes > flushes_before
                || eng.index.counts.installs > installs_before
            {
                world.mark_durable();
            }
            saw_diff |= diff;
            let got = file_rows(&eng.index, &fake);
            if got != expected {
                let u0 = eng.index.tables(0).map(|t| (t.records(), t.base.entries()));
                let u1 = eng.index.tables(1).map(|t| (t.records(), t.base.entries()));
                let c2 = eng
                    .index
                    .tables(0)
                    .and_then(|t| t.read(&fake.store).ok())
                    .and_then(|r| r.content(2))
                    .map(|v| v.len());
                return Err(format!(
                    "start={start_idx} ops={ops:?} step={step_idx} op={op}: got={got:?} expected={expected:?} (u0={u0:?} u1={u1:?} c2={c2:?} rewrites={} rebuilds={} installs={})",
                    eng.index.counts.rewrites, eng.index.counts.rebuilds, eng.index.counts.installs
                ));
            }
        }
        Ok(saw_diff)
    }

    pub fn run_all_short() {
        let mut saw_diff = false;
        // All 800 1-step histories across all 32 starts.
        for start in 0..32 {
            for op in 0..25u8 {
                let d = run_history(start, &[op]).unwrap_or_else(|e| panic!("K13 1-step: {e}"));
                saw_diff |= d;
            }
        }
        // All 1,250 2-step histories from two protected starts: {x1} with base (17) and {x2} with base (18).
        for start in [16 + X1 as usize, 16 + X2 as usize] {
            for op1 in 0..25u8 {
                for op2 in 0..25u8 {
                    let d = run_history(start, &[op1, op2])
                        .unwrap_or_else(|e| panic!("K13 2-step: {e}"));
                    saw_diff |= d;
                }
            }
        }
        // Named 3-step sabotage witnesses from SECTION-SCOPE 9.1 (1016, 1079, 1147, D-b).
        let witnesses: &[(usize, &[u8])] = &[
            (X1 as usize, &[24, 9, 24]), // 1016: unit 1 away, toggle x1 while stopped, unit 1 back (held)
            (16 + X2 as usize, &[14, 19, 14]), // 1079: {x2} base: swap, hold D, swap
            (16 + X2 as usize, &[14, 20, 14]), // 1147: {x2} base: swap, hold R, swap
            (16 + (X1 | R1) as usize, &[18, 0, 2]), // D-b: hold E, unexclude x1, remove r1
            (16 + (X1 | R1) as usize, &[20, 0]), // hold R, toggle x1
            (16 + (X1 | R1) as usize, &[18, 0]), // hold E, toggle x1
            (X2 as usize, &[18, 14]),    // {x2}: hold E, swap
            (X2 as usize, &[10, 11, 23]), // {x2}: toggle+undo x1 across stop, edit all, reopen
            (X1 as usize, &[14, 2, 0]), // {x1}: swap D/K while excluded, add R1 (Way cuts K), remove X1
            ((X1 | R2) as usize, &[20, 2, 3]), // {x1, r2}: hold R, add R1, remove R2 (carried S below blind root R1)
            (4, &[19, 10, 13]), // V6 witness: outer root crossing blind parent never shadows active named root (Seed 82)
        ];
        for &(start, ops) in witnesses {
            let d = run_history(start, ops).unwrap_or_else(|e| panic!("K13 witness: {e}"));
            saw_diff |= d;
        }
        assert!(
            saw_diff,
            "K13 guard failed: no history had a folder whose stored and disk contents differed"
        );
    }

    pub fn run_all_long() {
        let began = std::time::Instant::now();
        let next_pair = AtomicUsize::new(0);
        let saw_diff = AtomicBool::new(false);
        let failed: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
        let threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .min(16);
        std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| loop {
                    if failed.lock().unwrap().is_some() {
                        return;
                    }
                    let pair = next_pair.fetch_add(1, Ordering::Relaxed);
                    if pair >= 32 * 25 {
                        return;
                    }
                    let start = pair / 25;
                    let op1 = (pair % 25) as u8;
                    for op2 in 0..25u8 {
                        for op3 in 0..25u8 {
                            if failed.lock().unwrap().is_some() {
                                return;
                            }
                            match run_history(start, &[op1, op2, op3]) {
                                Ok(d) => {
                                    if d {
                                        saw_diff.store(true, Ordering::Relaxed);
                                    }
                                }
                                Err(err) => {
                                    let mut slot = failed.lock().unwrap();
                                    if slot.is_none() {
                                        *slot = Some(err);
                                    }
                                    return;
                                }
                            }
                        }
                    }
                });
            }
        });
        if let Some(err) = failed.into_inner().unwrap() {
            panic!("K13 long failed: {err}");
        }
        assert!(
            saw_diff.load(Ordering::Relaxed),
            "K13 long guard failed: no history had stored != disk"
        );
        eprintln!(
            "K13 scope_histories_long: 500,000 histories across {threads} threads in {:.1} s",
            began.elapsed().as_secs_f64()
        );
    }
}

/// K13 (debug/V1): all 800 one-step scope histories across 32 starts, 1,250 two-step histories from
/// `{x1}` and `{x2}` with a base, and the named 3-step sabotage witnesses (SECTION-SCOPE 9.1).
#[test]
fn every_short_scope_history_equals_the_model() {
    k13::run_all_short();
}

/// K13 (release gate V6): all 500,000 three-step scope histories across all 32 starts and 25
/// operations (SECTION-SCOPE 9.1, 10.3).
#[test]
#[ignore = "release, gate V6, through build-slot"]
fn scope_histories_long() {
    k13::run_all_long();
}

/// F1.6 M6: `flush_for_quit` commits a clean moved cursor and abandons an in-flight rewrite,
/// while refusing to advance the durable cursor of a unit with owed listings still pending so
/// a reopen replays and indexes every owed change cleanly.
#[test]
fn flush_for_quit_respects_owed_and_abandons_rewrite() {
    let mut fake = small(SourceKind::Journal);
    let mut engine = engine_on(&mut fake, excluding(&["C:\\E"]), 1);
    assert!(
        rested(&mut engine, &mut fake),
        "initial crawl did not settle"
    );
    let settled_cursor = engine.index.cursor(0);

    // Part 1: an excluded write advances `follow.read` without adding owed work; start an
    // in-flight rewrite job (`start(false)` -> `Job::Rewrite`), step it once, and verify
    // `flush_for_quit` commits the moved cursor and abandons the rewrite cleanly.
    let write_excluded = FsOp::Write {
        unit: 0,
        path: names_of("E\\D\\d.txt"),
        kib: 2,
    };
    assert!(fake.disk.apply(&write_excluded, 10));
    assert!(
        matches!(engine.wake(&mut fake), Woke::Worked | Woke::Idle),
        "wake after excluded write"
    );
    engine.index.start(false);
    let _ = engine.index.step(&mut fake);
    assert!(
        matches!(
            engine.index.job(),
            Some(flashrail_index::engine::index::Job::Rewrite { .. })
        ),
        "expected an active Job::Rewrite before flush_for_quit, got {:?}",
        engine.index.job()
    );

    engine.flush_for_quit(&mut fake);
    assert!(
        engine.index.job().is_none(),
        "flush_for_quit must abandon any in-flight rebuild/rewrite"
    );
    let cursor_after_clean_flush = engine.index.cursor(0);
    assert_ne!(
        cursor_after_clean_flush, settled_cursor,
        "flush_for_quit must commit a clean unit's moved cursor"
    );

    // Part 2: create a state where `follow.read != engine.index.cursor(0)` AND `follow.owed`
    // is the SOLE guard blocking `flush_for_quit` (`follow.crawl.is_idle() == true`):
    // advance `follow.read` past `cursor(0)` via an excluded write + wake, then add a new named
    // root `C:\A\NewRoot` below already-listed `C:\A` (which queues `Debt::Look` -> `Ask::Alone`
    // directly into `follow.owed` while `crawl.is_idle()` stays `true`). `flush_for_quit` MUST
    // NOT advance `cursor(0)`, and reopening must recover every file cleanly.
    let write_excluded_2 = FsOp::Write {
        unit: 0,
        path: names_of("E\\D\\d.txt"),
        kib: 3,
    };
    assert!(fake.disk.apply(&write_excluded_2, 15));
    assert!(
        matches!(engine.wake(&mut fake), Woke::Worked | Woke::Idle),
        "wake after second excluded write"
    );
    made(&mut fake, "A\\q_mid.txt", false, 20);
    let mut scope_with_look = excluding(&["C:\\E"]);
    scope_with_look.roots.push("C:\\A\\NewRoot".into());
    engine
        .apply_scope(&mut fake, scope_with_look, Filters::default())
        .expect("add named root C:\\A\\NewRoot to queue Debt::Look in follow.owed");
    assert!(
        engine.crawl(0).expect("unit 0").is_idle(),
        "crawl must be idle so only follow.owed blocks flush_for_quit"
    );
    assert!(
        !engine.settled(),
        "follow.owed must be non-empty before flush_for_quit"
    );
    let cursor_before_owed_flush = engine.index.cursor(0);
    assert_eq!(
        cursor_before_owed_flush, cursor_after_clean_flush,
        "durable cursor should still sit behind the second excluded write's follow.read"
    );
    engine.flush_for_quit(&mut fake);
    assert_eq!(
        engine.index.cursor(0),
        cursor_before_owed_flush,
        "flush_for_quit must NOT advance durable cursor while owed work remains"
    );
    drop(engine);
    fake.store.stop(StopKind::Kill);
    fake.store.reopen();
    fake.process_ended();

    // Reopen on the same store and verify both the un-excluded subtree and mid-crawl file recover.
    let mut reopened = engine_on(&mut fake, scope(), 16);
    assert!(rested(&mut reopened, &mut fake), "reopen did not settle");
    let hits: Vec<String> = reopened
        .search()
        .query(
            flashrail_index::platform::EngineIo::storage(&mut fake),
            "q_mid",
            &[],
            16,
            0,
            0,
            false,
        )
        .into_iter()
        .map(|row| row.path)
        .collect();
    assert!(
        hits.iter().any(|p| p.ends_with("q_mid.txt")),
        "expected q_mid.txt to be recovered after flush_for_quit + reopen, got {hits:?}"
    );
    let d_hits: Vec<String> = reopened
        .search()
        .query(
            flashrail_index::platform::EngineIo::storage(&mut fake),
            "d.txt",
            &[],
            16,
            0,
            0,
            false,
        )
        .into_iter()
        .map(|row| row.path)
        .collect();
    assert!(
        d_hits.iter().any(|p| p.ends_with("d.txt")),
        "expected E\\D\\d.txt to be recovered after flush_for_quit + reopen, got {d_hits:?}"
    );
}
