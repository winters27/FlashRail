//! Card F1.2b's tests. The formats (K14): the list's `SCOPE` and its stamps, the base's header,
//! `CURRENT`, and what a decoder refuses.

use flashrail_index::engine::base;
use flashrail_index::engine::build;
use flashrail_index::engine::index::{self, Bounds, Index, Listed, Scope, UnitBatch, UnitMeta};
use flashrail_index::engine::records::{
    self, Commit, Entry, Header, Kind, ListHeader, Outcome, Record, Repl, HEADER,
};
use flashrail_index::engine::scope::{
    in_force, resolve, Dated, Dates, Purge, RootPath, StoredScope, Trie, UnitScope,
};
use flashrail_index::engine::storage::{self, Current};
use flashrail_index::platform::fake::store::{FakeStore, StopKind};
use flashrail_index::platform::fake::Fake;
use flashrail_index::platform::Storage;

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

fn settle(index: &mut Index, fake: &mut Fake) {
    for _ in 0..16 {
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
        [SCOPE, COMMIT, REPL, REPL, COMMIT, SCOPE, REPL, COMMIT]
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

/// An owed `SCOPE` goes first in the next append and is written once; a batch that appends
/// nothing writes none. A switch's and a rewrite's list starts with the one in force.
#[test]
fn a_scope_goes_before_the_records_made_under_it() {
    let mut fake = Fake::new(1);
    let mut index = first(&mut fake, scope());
    index
        .set_scope(&mut fake, excluding(&["C:\\Gone"]))
        .expect("the exclusion");
    let end = index.pair(0).expect("a pair").2;
    assert!(!batch(&mut index, &mut fake, vec![d(&["a.txt"])]));
    assert_eq!(index.pair(0).expect("a pair").2, end, "an equal listing wrote");
    let before = kinds(&list_of(&index, &fake)).len();
    assert!(batch(&mut index, &mut fake, vec![d(&["a.txt", "b.txt"])]));
    assert!(batch(&mut index, &mut fake, vec![d(&["a.txt"])]));
    assert_eq!(
        kinds(&list_of(&index, &fake))[before..],
        [SCOPE, REPL, COMMIT, REPL, COMMIT]
    );
    // The switch, with a change of the scope owed.
    index
        .set_scope(&mut fake, excluding(&["C:\\Other"]))
        .expect("another");
    settle(&mut index, &mut fake);
    assert_eq!(index.pair(0).expect("a pair").0, 1, "the rebuild did not install");
    assert_eq!(kinds(&list_of(&index, &fake)), [SCOPE, COMMIT]);
    assert!(batch(&mut index, &mut fake, vec![d(&["a.txt", "c.txt"])]));
    assert_eq!(kinds(&list_of(&index, &fake)), [SCOPE, COMMIT, REPL, COMMIT]);
    // The rewrite, with another owed.
    index.set_scope(&mut fake, scope()).expect("none");
    index.start(false);
    settle(&mut index, &mut fake);
    assert_eq!(index.pair(0).expect("a pair").1, 1, "the rewrite did not install");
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
        .set_scope(&mut fake, excluding(&["C:\\a", "c:/b", "C:\\A", "C:\\B\\x\\"]))
        .expect("the same set");
    assert!(batch(&mut index, &mut fake, vec![d(&["a.txt", "b.txt"])]));
    assert_eq!(kinds(&list_of(&index, &fake))[before..], [REPL, COMMIT]);
    let one = Trie::of(vec![vec!["B".into()], vec!["A".into(), "X".into()]]);
    let two = Trie::of(vec![vec!["A".into(), "X".into()], vec!["B".into()], vec!["B".into()]]);
    assert_eq!(one, two);
    assert_eq!(one.paths(), [vec!["A".to_string(), "X".into()], vec!["B".into()]]);
    // Which of the settings' roots a root is, is not part of it.
    let root = RootPath {
        names: vec![b"A".to_vec()],
        clears: true,
        written: 1,
    };
    assert_eq!(root, RootPath { written: 2, ..root.clone() });
    assert_ne!(root, RootPath { clears: false, ..root.clone() });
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
        digest_time: 5,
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
    assert!(ListHeader::decode(&bytes).is_some(), "the pending set ran past the header's sector");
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
    edit("a placed of 0", &repl, &|bytes| bytes[two + 17..two + 25].fill(0));
    edit("an entered of 0", &repl, &|bytes| bytes[two + 25..two + 33].fill(0));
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
    edit("a SCOPE's flag", &scope, &|bytes| bytes[2] |= 4);
    edit("a root's flag", &scope, &|bytes| bytes[21] |= 2);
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
    assert_eq!((data.roots[1].names.len(), data.roots[1].clears), (0, false));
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
    let digest = |scope: &Scope| {
        resolve(scope, &mounts, 0)
            .expect("C:")
            .digest()
    };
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
    let all = [digest(&scope()), digest(&named), digest(&implicit), digest(&system)];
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
    index.set_scope(&mut fake, implicit.clone()).expect("a new scope");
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
