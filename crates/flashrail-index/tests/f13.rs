//! Card F1.3b tests (SECTION-F13B.md section 10).

use std::collections::{BTreeMap, BTreeSet};

use flashrail_index::engine::terms::{Cursor, Dict, TermRuns, TermsError};
use flashrail_index::platform::fake::store::FakeStore;
use flashrail_index::platform::{Storage, StoreError};

fn check_against_oracle(
    store: &FakeStore,
    fst_file: &str,
    post_file: &str,
    oracle: &BTreeMap<Vec<u8>, BTreeSet<u32>>,
    seen_cb: &[(Vec<u8>, u32, u64)],
) {
    let fst_bytes = store.read(fst_file).expect("read terms.fst");
    let post_bytes = store.read(post_file).expect("read post.bin");
    let dict = Dict::open(&fst_bytes, oracle.len() as u64).expect("open dict");
    assert_eq!(dict.len(), oracle.len() as u64, "term count");
    assert_eq!(seen_cb.len(), oracle.len(), "on_term callback count");

    // Verify sorted callback matches exact oracle & dictionary offsets.
    for ((term, expected_ids), (cb_term, cb_count, cb_off)) in oracle.iter().zip(seen_cb.iter()) {
        assert_eq!(term, cb_term, "callback term order");
        assert_eq!(*cb_count as usize, expected_ids.len(), "callback count");
        let off = dict.get(term).expect("term present in dict");
        assert_eq!(off, *cb_off, "callback offset");
        assert_eq!(
            Cursor::count(&post_bytes, off).expect("cursor count"),
            expected_ids.len() as u32
        );
        let mut cur = Cursor::open(&post_bytes, off).expect("cursor open");
        let mut got = Vec::new();
        cur.collect_into(&post_bytes, &mut got).expect("collect");
        let expected: Vec<u32> = expected_ids.iter().copied().collect();
        assert_eq!(got, expected, "postings mismatch for {:?}", term);

        // Also test `advance_to` on midpoint & past-end.
        if let Some(&mid) = expected.get(expected.len() / 2) {
            let mut cur2 = Cursor::open(&post_bytes, off).expect("cursor open");
            assert_eq!(cur2.advance_to(&post_bytes, mid).expect("advance_to"), Some(mid));
            assert_eq!(
                cur2.advance_to(&post_bytes, u32::MAX).expect("advance past end"),
                None
            );
        }
    }

    // Verify prefix walks (including NUL marker and 0xFF boundary).
    let prefixes: &[&[u8]] = &[b"", b"s", b"s\0", b"f", b"x", b"w", b"\xFF"];
    for &pfx in prefixes {
        let mut got_terms = Vec::new();
        let visited = dict
            .for_each_prefix(pfx, |k, v| {
                got_terms.push((k.to_vec(), v));
                Ok(true)
            })
            .expect("prefix walk");
        let expected_terms: Vec<Vec<u8>> = oracle
            .keys()
            .filter(|k| k.starts_with(pfx))
            .cloned()
            .collect();
        assert_eq!(visited as usize, expected_terms.len(), "prefix {pfx:?} count");
        let got_keys: Vec<Vec<u8>> = got_terms.iter().map(|(k, _)| k.clone()).collect();
        assert_eq!(got_keys, expected_terms, "prefix {pfx:?} keys");
    }

    // Early stop on prefix walk.
    if oracle.len() >= 3 {
        let mut count = 0usize;
        let visited = dict
            .for_each_prefix(b"", |_, _| {
                count += 1;
                Ok(count < 2)
            })
            .expect("early stop");
        assert_eq!(visited, 2);
    }

    // No temporary `.tmp` scratch files left behind.
    let leftovers: Vec<String> = store
        .files()
        .into_iter()
        .filter(|f| f.ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "leftover scratch files: {leftovers:?}");
}

/// F1.3b T1 (SECTION-F13B 10): postings written by `TermRuns` (in-memory single run, multi-run
/// k-way merge with interleaved & duplicate IDs across run edges, and giant-term streaming past
/// 16,384 postings) match a `BTreeMap` oracle byte-for-byte.
#[test]
fn post_bin_holds_the_terms() {
    // 1. In-memory single run (never spills to disk), including NUL marker, UTF-8, and 0xFF edge.
    {
        let mut store = FakeStore::new(1);
        let mut runs = TermRuns::new(1 << 20, "mem".into());
        let mut oracle: BTreeMap<Vec<u8>, BTreeSet<u32>> = BTreeMap::new();
        let pairs: &[(&[u8], u32)] = &[
            (b"s\0", 0),
            (b"s\0", 42),
            (b"s\0", 42),
            (b"salpha", 10),
            (b"salpha", 3),
            (b"salpha", 100_000),
            (b"fbeta", 7),
            (b"xrs", 1),
            (b"xrs", 2),
            ("w\u{03c3}\u{00df}".as_bytes(), 99),
            (b"\xFF\xFF", 5),
            (b"\xFF\xFE", 4),
        ];
        for &(term, id) in pairs {
            runs.push(&mut store, term, id).expect("push");
            oracle.entry(term.to_vec()).or_default().insert(id);
        }
        let mut seen = Vec::new();
        let built = runs
            .finish_with(&mut store, "terms.fst", "post.bin", |t, c, o| {
                seen.push((t.to_vec(), c, o));
                Ok(())
            })
            .expect("finish memory");
        assert_eq!(built.runs, 0, "small input stays in memory");
        check_against_oracle(&store, "terms.fst", "post.bin", &oracle, &seen);
    }

    // 2. Multi-run k-way merge with tiny 4 KB runs so the same terms span many run edges with
    //    interleaved, unsorted, and duplicate IDs, PLUS a giant term (> 16,384 postings).
    {
        let mut store = FakeStore::new(1);
        let mut runs = TermRuns::new(4096, "disk".into());
        let mut oracle: BTreeMap<Vec<u8>, BTreeSet<u32>> = BTreeMap::new();

        // Interleave 20,000 postings for a giant term across many runs, alongside smaller terms.
        let mut rng = 0x9E37_79B9_7F4A_7C15u64;
        let mut next_u32 = || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            (rng >> 32) as u32
        };

        for step in 0u32..20_000 {
            let giant_id = (step.wrapping_mul(7919)) % 25_000;
            runs.push(&mut store, b"xtxt", giant_id).expect("push giant");
            oracle.entry(b"xtxt".to_vec()).or_default().insert(giant_id);

            if step % 10 == 0 {
                let bucket = next_u32() % 64;
                let term = format!("srun{bucket:02}");
                let id = next_u32() % 500_000;
                runs.push(&mut store, term.as_bytes(), id).expect("push term");
                oracle.entry(term.into_bytes()).or_default().insert(id);
                // Intentional duplicate across adjacent pushes and across runs.
                if step % 50 == 0 {
                    runs.push(&mut store, b"s\0", id).expect("push marker");
                    oracle.entry(b"s\0".to_vec()).or_default().insert(id);
                    runs.push(&mut store, b"fdir", id % 200).expect("push folder");
                    oracle.entry(b"fdir".to_vec()).or_default().insert(id % 200);
                }
            }
        }
        // Push explicit edge values (0 and large u32) at the very end so they land in a later run.
        for &(term, id) in &[
            (b"srun00".as_slice(), 0u32),
            (b"srun00".as_slice(), 999_999u32),
            (b"xtxt".as_slice(), 0u32),
            (b"xtxt".as_slice(), 1_000_000u32),
        ] {
            runs.push(&mut store, term, id).expect("push edge");
            oracle.entry(term.to_vec()).or_default().insert(id);
        }

        let mut seen = Vec::new();
        let built = runs
            .finish_with(&mut store, "terms.fst", "post.bin", |t, c, o| {
                seen.push((t.to_vec(), c, o));
                Ok(())
            })
            .expect("finish disk");
        assert!(built.runs >= 10, "expected many spilled runs, got {}", built.runs);
        assert!(
            oracle[b"xtxt".as_slice()].len() > 16_384,
            "giant term must exercise giant-term streaming path"
        );
        check_against_oracle(&store, "terms.fst", "post.bin", &oracle, &seen);
    }

    // 3. Abort cleans up all spilled scratch runs.
    {
        let mut store = FakeStore::new(1);
        let mut runs = TermRuns::new(4096, "abort".into());
        for i in 0u32..1_000 {
            runs.push(&mut store, format!("s{i:04}").as_bytes(), i)
                .expect("push");
        }
        runs.abort(&mut store).expect("abort");
        assert!(
            store.files().iter().all(|f| !f.ends_with(".tmp")),
            "abort left scratch files: {:?}",
            store.files()
        );
    }

    // 4. Full-disk error during finish cleans up all spilled scratch runs.
    {
        let mut store = FakeStore::new(1);
        let mut runs = TermRuns::new(4096, "full".into());
        for i in 0u32..1_000 {
            runs.push(&mut store, format!("s{i:04}").as_bytes(), i)
                .expect("push");
        }
        store.full = true;
        let err = runs.finish(&mut store, "terms.fst", "post.bin").unwrap_err();
        assert_eq!(err, StoreError::Full);
        assert!(
            store.files().iter().all(|f| !f.ends_with(".tmp")),
            "failed finish left scratch files: {:?}",
            store.files()
        );
    }
}

/// F1.3b T1 (SECTION-F13B 6.9, 10): a dictionary with more terms than the header counts is
/// refused both at open (footer count > max_terms) and during a walk (crafted FST whose footer
/// lies about `len` while the automaton yields > max_terms).
#[test]
fn a_dictionary_of_too_many_terms_is_refused() {
    let mut store = FakeStore::new(1);
    let mut runs = TermRuns::new(1 << 20, "bound".into());
    for i in 0u32..25 {
        runs.push(&mut store, format!("skey{i:03}").as_bytes(), i)
            .expect("push");
    }
    let built = runs
        .finish(&mut store, "terms.fst", "post.bin")
        .expect("finish");
    assert_eq!(built.term_count, 25);

    let fst_bytes = store.read("terms.fst").expect("read fst");
    let post_bytes = store.read("post.bin").expect("read post");

    // 1. Open refused when declared count exceeds `max_terms`.
    assert!(Dict::open(&fst_bytes, 25).is_ok());
    assert_eq!(Dict::open(&fst_bytes, 24).err(), Some(TermsError::TooManyTerms));
    assert_eq!(Dict::open(&fst_bytes, 0).err(), Some(TermsError::TooManyTerms));

    // 2. Crafted FST whose footer lies (`len` patched down to 1 while automaton yields 25 terms):
    //    `Dict::open(..., 5)` accepts the lied-about footer, and `for_each_prefix` refuses at
    //    term 6 with `TermsError::TooManyTerms`.
    //    In `fst` v3 format, the final 20 bytes are: [len: u64 LE][root_addr: u64 LE][crc32: u32 LE].
    //    Verify exact footer layout by checking `len == 25` at `len - 20..len - 12`, patching to 1,
    //    and recomputing the FST's masked CRC32C? Wait: `fst::Map::new` does NOT validate the
    //    trailing checksum on `new` (only `verify` does), so patching `len` directly opens cleanly.
    let n = fst_bytes.len();
    assert!(n >= 24, "fst bytes unexpectedly short");
    let footer_len = u64::from_le_bytes(fst_bytes[n - 20..n - 12].try_into().unwrap());
    assert_eq!(footer_len, 25, "expected fst v3 footer len at n-20..n-12");

    let mut lied = fst_bytes.clone();
    lied[n - 20..n - 12].copy_from_slice(&1u64.to_le_bytes());
    let dict = Dict::open(&lied, 5).expect("open lied-about footer with max_terms=5");
    assert_eq!(dict.len(), 1);
    let mut yielded = 0usize;
    let err = dict
        .for_each_prefix(b"s", |_, _| {
            yielded += 1;
            Ok(true)
        })
        .unwrap_err();
    assert_eq!(err, TermsError::TooManyTerms);
    assert_eq!(yielded, 5, "walk must stop as soon as term 6 exceeds max_terms=5");

    // 3. Corrupt FST and corrupt/truncated post.bin return clean decode errors.
    assert_eq!(Dict::open(&[], 10).err(), Some(TermsError::CorruptFst));
    assert_eq!(Dict::open(b"not an fst", 10).err(), Some(TermsError::CorruptFst));
    assert_eq!(
        Cursor::open(&post_bytes, post_bytes.len() as u64 + 10).err(),
        Some(TermsError::CorruptPost)
    );
    let mut trunc = Cursor::open(&[5u8, 1u8], 0).expect("header ok");
    assert_eq!(trunc.try_next(&[5u8, 1u8]).expect("first"), Some(1));
    assert_eq!(trunc.try_next(&[5u8, 1u8]).err(), Some(TermsError::CorruptPost));
}

// ------------------------------------------------------------------ B1 tests

mod b1 {
    use std::collections::{BTreeMap, HashMap};

    use flashrail_index::engine::base::{
        self, Base, MAX_STORED_SETS, STORED_SET_CAP,
    };
    use flashrail_index::engine::build::{self, BuildJob, FolderContent, Live, Plan, Progress};
    use flashrail_index::engine::index::{Bounds, Index, Listed, Scope, UnitBatch, UnitMeta};
    use flashrail_index::engine::memory::State;
    use flashrail_index::engine::records::{
        self, crc32, Commit, Entry, Header as RecHeader, Kind, ListHeader, Outcome,
    };
    use flashrail_index::engine::storage::{self, Current, Replace};
    use flashrail_index::engine::terms::{Cursor, Dict};
    use flashrail_index::platform::fake::store::FakeStore;
    use flashrail_index::platform::fake::Fake;
    use flashrail_index::platform::{MapId, Storage, StoreError};

    struct MapLive {
        folders: HashMap<u64, (Outcome, Vec<Entry>)>,
    }

    impl MapLive {
        fn new() -> Self {
            MapLive {
                folders: HashMap::new(),
            }
        }
        fn put(&mut self, key: u64, outcome: Outcome, mut entries: Vec<Entry>) {
            entries.sort_by(|a, b| a.name.cmp(&b.name));
            self.folders.insert(key, (outcome, entries));
        }
    }

    impl Live for MapLive {
        fn content(
            &mut self,
            _io: &dyn Storage,
            key: u64,
        ) -> Result<Option<FolderContent>, StoreError> {
            Ok(self.folders.get(&key).map(|(outcome, entries)| FolderContent {
                outcome: *outcome,
                case_sensitive: false,
                entries: entries.clone(),
            }))
        }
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

    fn dir(name: &str, key: u64) -> Entry {
        Entry {
            name: name.as_bytes().to_vec(),
            kind: Kind::Folder,
            hidden: false,
            kib: 0,
            time: 100,
            key,
        }
    }

    fn listed(key: u64, parent: u64, path_parts: &[&str], outcome: Outcome, mut entries: Vec<Entry>) -> Listed {
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        let names: Vec<Vec<u8>> = path_parts.iter().map(|s| s.as_bytes().to_vec()).collect();
        Listed {
            header: RecHeader {
                key,
                parent,
                name: names.last().cloned().unwrap_or_default(),
                path: records::join_path(&names),
                time: 100,
                hidden: false,
                outcome,
                case_sensitive: false,
                stamp: 0,
            },
            entries,
        }
    }

    fn run_all_steps(index: &mut Index, fake: &mut Fake) {
        for _ in 0..512 {
            if !index.wants_a_step() {
                break;
            }
            index.step(fake).expect("step");
        }
    }

    fn unit_strict(index: &Index, unit_id: u32) -> bool {
        let shared = index.shared();
        let shared = shared.borrow();
        let mapped = shared.mapped.as_ref().expect("mapped publish");
        mapped
            .units
            .iter()
            .find(|u| u.unit == unit_id)
            .expect("unit in publish")
            .strict
    }

    fn base_plan(roots: Vec<u64>, run_bytes: usize) -> Plan {
        Plan {
            unit: 0,
            n: 1,
            root: 1,
            roots,
            demote_system: true,
            system_hash: base::system_hash(),
            noise_version: 1,
            defaults_version: 1,
            digest: 42,
            run_bytes,
            attempt: 0,
            mem_check_bytes: 4096,
        }
    }

    /// Stored post-spread folder bit sets in `pfx.bin` equal a direct walk of `terms.fst` +
    /// reverse-ordinal spread, reaching two levels (own folder + child folder) and never three.
    /// Also checks `pfx.bin` `s_postings` / `f_terms`, `size.bin`, `maxmarks`, and `x`/`d`
    /// time-order postings.
    #[test]
    fn stored_sets_equal_the_walk() {
        let mut live = MapLive::new();
        let mut root_kids = Vec::new();
        let mut next_key = 2u64;

        // 4,150 folders under prefix `a` (`a0000`..`a4149`), passing `STORED_SET_CAP` (4,096)
        // for 1-byte prefix `a`. The first 20 also have a child folder (`child_k`) and a
        // grandchild folder (`grand_k`) so we verify two-level spread and no three-level cascade.
        let mut special_child_keys = Vec::new();
        let mut special_grand_keys = Vec::new();
        for i in 0u32..4_150 {
            let k = next_key;
            next_key += 1;
            let name = format!("a{i:04}");
            root_kids.push(dir(&name, k));
            if i < 20 {
                let ck = next_key;
                next_key += 1;
                let gk = next_key;
                next_key += 1;
                special_child_keys.push((k, ck));
                special_grand_keys.push(gk);
                live.put(
                    k,
                    Outcome::Listed,
                    vec![
                        file(&format!("f-{i}.txt"), 10 + i, 1000 + i),
                        dir(&format!("sub{i}"), ck),
                    ],
                );
                live.put(
                    ck,
                    Outcome::Listed,
                    vec![
                        file(&format!("mid.{i}.log"), 5 + i, 2000 + i),
                        dir(&format!("deep{i}"), gk),
                    ],
                );
                live.put(
                    gk,
                    Outcome::Listed,
                    vec![file(&format!("leaf'{i}.rs"), 1 + i, 3000 + i)],
                );
            } else {
                live.put(k, Outcome::Listed, vec![file("x.bin", i % 50, 500 + i)]);
            }
        }
        // Add a folder whose name joins to nothing (`---`) and a link with an extension.
        let dash_key = next_key;
        root_kids.push(dir("---", dash_key));
        live.put(
            dash_key,
            Outcome::Listed,
            vec![
                Entry {
                    name: b"shortcut.lnk".to_vec(),
                    kind: Kind::Link,
                    hidden: false,
                    kib: 99,
                    time: 9_999,
                    key: next_key + 1,
                },
                Entry {
                    name: b"cloud-dir".to_vec(),
                    kind: Kind::Partial,
                    hidden: false,
                    kib: 0,
                    time: 8_888,
                    key: next_key + 2,
                },
            ],
        );
        live.put(1, Outcome::Listed, root_kids);

        let mut store = FakeStore::new(7);
        let (header, _) = build::build(&mut store, &base_plan(vec![1], 64 * 1024), &mut live)
            .expect("build base v3");
        let base = build::read(&store, 0, 1, true).expect("read base v3");
        assert_eq!(base.header, header);
        let view = base.view(&store).expect("view");
        let pfx = view.pfx().expect("valid pfx.bin");

        // Prefix `a` has > 4,096 `f` terms so it MUST have a stored set.
        let a_entry = pfx.get(b"a").expect("prefix 'a' in pfx.bin");
        assert!(
            a_entry.f_terms > STORED_SET_CAP,
            "expected > {STORED_SET_CAP} f terms for 'a', got {}",
            a_entry.f_terms
        );
        assert!(a_entry.set_idx.is_some(), "prefix 'a' must have a stored set");
        assert!(pfx.set_count() >= 1 && pfx.set_count() <= MAX_STORED_SETS);

        // Independently walk `terms.fst` for every stored set and compare byte-for-byte.
        let dict = Dict::open(view.terms_bytes(), view.header.terms).expect("open dict");
        let folders = view.folders() as usize;
        let bit_bytes = folders.div_ceil(64).max(1) * 8;
        for idx in 0..pfx.set_count() {
            let (prefix, stored_bits) = pfx.stored_set(idx).expect("stored set");
            let mut walked = vec![0u8; bit_bytes];
            let mut query = vec![b'f'];
            query.extend_from_slice(prefix);
            dict.for_each_prefix(&query, |_, off| {
                let mut cur = Cursor::open(view.post_bytes(), off)?;
                while let Some(ord) = cur.try_next(view.post_bytes())? {
                    let o = ord as usize;
                    walked[o / 8] |= 1 << (o % 8);
                }
                Ok(true)
            })
            .expect("walk f prefix");
            // Reverse-ordinal spread (one level: own -> child, never grandchild).
            for ord in (1..folders).rev() {
                if let Some((par, _)) = view.folder_parent(ord as u32) {
                    let p = par as usize;
                    if (walked[p / 8] >> (p % 8)) & 1 != 0 {
                        walked[ord / 8] |= 1 << (ord % 8);
                    }
                }
            }
            assert_eq!(
                stored_bits,
                walked.as_slice(),
                "stored set #{idx} for prefix {prefix:?} differs from walked+spread set"
            );
        }

        // Verify spread semantics explicitly on `a`: own folder set, child set, grandchild clear!
        let a_bits = pfx.stored_set_for(b"a").expect("stored set for 'a'");
        let bit_is_set = |ord: u32| (a_bits[ord as usize / 8] >> (ord as usize % 8)) & 1 != 0;
        for &(own_key, child_key) in &special_child_keys {
            let own_ord = view.ordinal(own_key).expect("own ord");
            let child_ord = view.ordinal(child_key).expect("child ord");
            assert!(bit_is_set(own_ord), "own folder must be set");
            assert!(
                bit_is_set(child_ord),
                "child folder must be set by reverse spread (fails if spread is dropped)"
            );
        }
        for &grand_key in &special_grand_keys {
            let grand_ord = view.ordinal(grand_key).expect("grand ord");
            assert!(
                !bit_is_set(grand_ord),
                "grandchild folder must NOT be set (spread reaches 2 levels, not 3)"
            );
        }

        // Verify `pfx.bin` `s_postings` and `f_terms` match a full walk of `terms.fst`.
        let mut expected_s: BTreeMap<Vec<u8>, u64> = BTreeMap::new();
        let mut expected_f: BTreeMap<Vec<u8>, u32> = BTreeMap::new();
        dict.for_each_prefix(b"s", |term, off| {
            let count = Cursor::count(view.post_bytes(), off)? as u64;
            if term.len() >= 2 {
                *expected_s.entry(term[1..2].to_vec()).or_default() += count;
            }
            if term.len() >= 3 {
                *expected_s.entry(term[1..3].to_vec()).or_default() += count;
            }
            Ok(true)
        })
        .expect("walk s");
        dict.for_each_prefix(b"f", |term, _| {
            if term.len() >= 2 {
                *expected_f.entry(term[1..2].to_vec()).or_default() += 1;
            }
            if term.len() >= 3 {
                *expected_f.entry(term[1..3].to_vec()).or_default() += 1;
            }
            Ok(true)
        })
        .expect("walk f");
        for (p, s_cnt) in &expected_s {
            let e = pfx.get(p).expect("s prefix in pfx.bin");
            assert_eq!(e.s_postings, *s_cnt, "s_postings mismatch for {p:?}");
        }
        for (p, f_cnt) in &expected_f {
            let e = pfx.get(p).expect("f prefix in pfx.bin");
            assert_eq!(e.f_terms, *f_cnt, "f_terms mismatch for {p:?}");
        }

        // Verify `size.bin` equals all non-folder answering entries sorted by `(kib, rank)`.
        let mut expected_sizes: Vec<(u32, u32)> = (0..view.entries())
            .filter_map(|rank| {
                let e = view.entry(rank);
                if e.kind.answers() && !matches!(e.kind, Kind::Folder | Kind::Partial) {
                    let kib = if e.kind == Kind::File { e.kib } else { 0 };
                    Some((kib, rank))
                } else {
                    None
                }
            })
            .collect();
        expected_sizes.sort_unstable();
        assert_eq!(view.size_count() as usize, expected_sizes.len());
        for (i, &(_, rank)) in expected_sizes.iter().enumerate() {
            assert_eq!(view.size_rank(i as u32), rank, "size.bin rank at {i}");
        }

        // Verify `header.maxmarks` per bucket.
        let mut expected_marks = vec![0u32; 512];
        for b in 0..512usize {
            let (from, to) = (view.bucket_start(b), view.bucket_start(b + 1));
            for rank in from..to {
                let name = String::from_utf8_lossy(view.entry(rank).name);
                expected_marks[b] = expected_marks[b].max(base::joining_marks(&name));
            }
            assert_eq!(view.maxmarks(b), expected_marks[b], "maxmarks bucket {b}");
        }

        // Verify `d` postings include `Partial` and `x` postings include `Link` in time order.
        let d_off = dict.get(b"d").expect("d term present");
        let mut d_cur = Cursor::open(view.post_bytes(), d_off).expect("d cur");
        let mut d_tpos = Vec::new();
        d_cur.collect_into(view.post_bytes(), &mut d_tpos).expect("d collect");
        let expected_d: Vec<u32> = (0..view.entries())
            .filter(|&tpos| {
                let r = view.time_rank(tpos);
                matches!(view.entry(r).kind, Kind::Folder | Kind::Partial)
            })
            .collect();
        assert_eq!(d_tpos, expected_d, "d postings must be all Folder|Partial in time order");

        let lnk_off = dict.get(b"xlnk").expect("xlnk term present for Link");
        let mut lnk_cur = Cursor::open(view.post_bytes(), lnk_off).expect("xlnk cur");
        let mut lnk_tpos = Vec::new();
        lnk_cur
            .collect_into(view.post_bytes(), &mut lnk_tpos)
            .expect("xlnk collect");
        assert_eq!(lnk_tpos.len(), 1);
        assert_eq!(view.entry(view.time_rank(lnk_tpos[0])).name, b"shortcut.lnk");
    }

    /// 6.4 nested-root demotion: outer before inner keeps everything demoted; inner before outer
    /// undemotes the inner subtree while demoting `Windows` directly below it; when the first root
    /// is locked (Refused) at L it is absent from `Plan.roots`, and once unlocked the unit is
    /// loose until rebuilt, then strict.
    #[test]
    fn nested_roots_demote_by_the_first() {
        let meta = || UnitMeta {
            id: 0,
            mount: "C:".into(),
            root: 1,
            present: true,
            time_bias: 0,
        };
        let build_scenario = |roots: Vec<String>, steam_refused: bool| {
            let mut fake = Fake::new(21);
            let scope = Scope {
                roots,
                implicit: Vec::new(),
                excluded: Vec::new(),
                drop_system: false,
                noise_version: 1,
                defaults_version: 1,
            };
            let mut index =
                Index::open(&mut fake, 1, scope, Bounds::FULL, vec![meta()]).expect("open");
            let mut listings = vec![
                listed(1, 0, &[], Outcome::Listed, vec![dir("Program Files", 2)]),
                listed(
                    2,
                    1,
                    &["Program Files"],
                    Outcome::Listed,
                    vec![dir("Steam", 3)],
                ),
            ];
            if steam_refused {
                listings.push(listed(
                    3,
                    2,
                    &["Program Files", "Steam"],
                    Outcome::Refused,
                    vec![],
                ));
            } else {
                listings.push(listed(
                    3,
                    2,
                    &["Program Files", "Steam"],
                    Outcome::Listed,
                    vec![file("app.exe", 4, 500), dir("Windows", 4)],
                ));
                listings.push(listed(
                    4,
                    3,
                    &["Program Files", "Steam", "Windows"],
                    Outcome::Listed,
                    vec![file("inner.txt", 1, 600)],
                ));
            }
            index
                .batch(
                    &mut fake,
                    vec![UnitBatch {
                        unit: 0,
                        listings,
                        cursor: None,
                    }],
                )
                .expect("batch");
            index.start(true);
            run_all_steps(&mut index, &mut fake);
            assert!(index.settled(), "rebuild did not settle");
            (index, fake)
        };

        let base_demoted = |index: &Index, fake: &Fake| -> HashMap<String, bool> {
            let base = index.tables(0).expect("tables").base.clone();
            let view = base.view(&fake.store).expect("view");
            let mut out = HashMap::new();
            for rank in 0..view.entries() {
                let e = view.entry(rank);
                out.insert(String::from_utf8_lossy(e.name).into_owned(), e.demoted());
            }
            out
        };

        // Case 1: outer `C:\` before inner `C:\Program Files\Steam` -> Steam is demoted throughout.
        let (index1, fake1) = build_scenario(
            vec!["C:\\".into(), "C:\\Program Files\\Steam".into()],
            false,
        );
        assert!(unit_strict(&index1, 0), "outer-first base should be strict");
        let dem1 = base_demoted(&index1, &fake1);
        assert_eq!(dem1["Program Files"], true);
        assert_eq!(dem1["Steam"], true);
        assert_eq!(dem1["app.exe"], true, "outer root governs Steam");
        assert_eq!(dem1["Windows"], true);
        assert_eq!(dem1["inner.txt"], true);
        // Matches search walk rows (same demotion as model).
        let rows1 = index1
            .search()
            .query(&fake1.store, "app.exe", &[], 20, 1_800_000_000, 0, true);
        assert_eq!(rows1.len(), 1);
        assert!(rows1[0].demoted);

        // Case 2: inner `C:\Program Files\Steam` before outer `C:\` -> Steam takes over!
        let (index2, fake2) = build_scenario(
            vec!["C:\\Program Files\\Steam".into(), "C:\\".into()],
            false,
        );
        assert!(unit_strict(&index2, 0), "inner-first base should be strict");
        let dem2 = base_demoted(&index2, &fake2);
        assert_eq!(dem2["Program Files"], true);
        assert_eq!(dem2["Steam"], true, "Steam's own row is yielded by C:\\");
        assert_eq!(dem2["app.exe"], false, "inner root takes over for its children");
        assert_eq!(dem2["Windows"], true, "Windows directly under inner root is demoted");
        assert_eq!(dem2["inner.txt"], true, "inside inner root's Windows is demoted");
        let rows2 = index2
            .search()
            .query(&fake2.store, "app.exe", &[], 20, 1_800_000_000, 0, true);
        assert_eq!(rows2.len(), 1);
        assert!(!rows2[0].demoted);
        let rows2_win = index2
            .search()
            .query(&fake2.store, "inner.txt", &[], 20, 1_800_000_000, 0, true);
        assert_eq!(rows2_win.len(), 1);
        assert!(rows2_win[0].demoted);

        // Case 3: first root `C:\Program Files\Steam` is Refused at L -> absent from `Plan.roots`;
        // once it unlocks and answers, `roots_hash` differs -> loose until rebuilt, then strict.
        let (mut index3, mut fake3) = build_scenario(
            vec!["C:\\Program Files\\Steam".into(), "C:\\".into()],
            true,
        );
        assert!(unit_strict(&index3, 0), "locked at L, base matches answering roots [C:\\]");
        let unlocked = vec![
            listed(
                3,
                2,
                &["Program Files", "Steam"],
                Outcome::Listed,
                vec![file("app.exe", 4, 500), dir("Windows", 4)],
            ),
            listed(
                4,
                3,
                &["Program Files", "Steam", "Windows"],
                Outcome::Listed,
                vec![file("inner.txt", 1, 600)],
            ),
        ];
        index3
            .batch(
                &mut fake3,
                vec![UnitBatch {
                    unit: 0,
                    listings: unlocked,
                    cursor: None,
                }],
            )
            .expect("unlock batch");
        assert!(
            !unit_strict(&index3, 0),
            "unlocked first root changes answering roots_hash -> must be loose"
        );
        index3.start(true);
        run_all_steps(&mut index3, &mut fake3);
        assert!(index3.settled());
        assert!(
            unit_strict(&index3, 0),
            "after rebuild with unlocked root, unit must be strict again"
        );
        let dem3 = base_demoted(&index3, &fake3);
        assert_eq!(dem3["app.exe"], false);
        assert_eq!(dem3["inner.txt"], true);
    }

    /// A version 2 base header does not decode at open: the unit is withdrawn and can be crawled
    /// fresh into a version 3 base.
    #[test]
    fn a_version_2_base_is_withdrawn() {
        let mut fake = Fake::new(31);
        // Build a synthetic v2 header with valid CRC32 (magic "FRBS", version 2, v2 layout).
        let mut v2 = Vec::new();
        v2.extend(b"FRBS");
        v2.extend(2u32.to_le_bytes());
        v2.extend(0u32.to_le_bytes()); // unit
        v2.extend(0u32.to_le_bytes()); // entries
        v2.extend(1u32.to_le_bytes()); // folders
        v2.extend(1u64.to_le_bytes()); // root
        v2.extend(1u32.to_le_bytes()); // noise_version
        v2.extend(1u32.to_le_bytes()); // defaults_version
        v2.extend(0u64.to_le_bytes()); // digest
        v2.extend(0u32.to_le_bytes()); // tdemoted
        for _ in 0..513 {
            v2.extend(0u32.to_le_bytes());
        }
        for _ in 0..13 {
            v2.extend(0u64.to_le_bytes());
        }
        for _ in 0..13 {
            v2.extend(0u32.to_le_bytes());
        }
        let crc = crc32(&v2);
        v2.extend(crc.to_le_bytes());

        // Write v2 header, empty list, and CURRENT pointing to (base 1, list 0).
        let hdr_path = base::file_name(0, 1, "header.bin");
        fake.store.create(&hdr_path, false).expect("create v2 header");
        fake.store.write(&hdr_path, 0, &v2).expect("write v2 header");
        fake.store.flush(&hdr_path).expect("flush v2 header");

        let list_path = storage::list_name(0, 1, 0);
        let list_hdr = ListHeader {
            unit: 0,
            base: 1,
            list: 0,
            floor: 1,
            last: Commit::default(),
        };
        fake.store.create(&list_path, false).expect("create list");
        fake.store
            .write(&list_path, 0, &list_hdr.encode())
            .expect("write list header");
        fake.store.flush(&list_path).expect("flush list");

        storage::install(
            &mut fake.store,
            Current {
                unit: 0,
                base: 1,
                list: 0,
                absent_since: 0,
            },
            Replace::Handle,
        )
        .expect("install CURRENT");

        let scope = Scope {
            roots: vec!["C:\\".into()],
            implicit: Vec::new(),
            excluded: Vec::new(),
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
        assert!(base::Header::decode(&v2).is_none(), "v2 header must not decode");
        let mut index =
            Index::open(&mut fake, 1, scope, Bounds::FULL, vec![meta]).expect("open");
        assert_eq!(
            index.pair(0).map(|p| p.0),
            Some(0),
            "v2 base 1 must be withdrawn at open so the unit starts at empty base 0 and crawls"
        );
        assert_eq!(index.tables(0).expect("t").base.entries(), 0);

        // Crawling fresh and rebuilding installs a working v3 base.
        index
            .batch(
                &mut fake,
                vec![UnitBatch {
                    unit: 0,
                    listings: vec![listed(
                        1,
                        0,
                        &[],
                        Outcome::Listed,
                        vec![file("hello.txt", 2, 100)],
                    )],
                    cursor: None,
                }],
            )
            .expect("fresh batch");
        index.start(true);
        run_all_steps(&mut index, &mut fake);
        assert!(index.settled());
        assert!(unit_strict(&index, 0));
    }

    /// A root deleted and recreated with a new key, or a base built with a different `SYSTEM`
    /// hash, moves a header hash while the scope digest is unchanged: the unit becomes loose,
    /// gets marked for a rebuild, and is strict again after the rebuild.
    #[test]
    fn a_moved_roots_hash_marks_a_rebuild() {
        let meta = || UnitMeta {
            id: 0,
            mount: "C:".into(),
            root: 1,
            present: true,
            time_bias: 0,
        };
        let scope = || Scope {
            roots: vec!["C:\\Work".into()],
            implicit: Vec::new(),
            excluded: Vec::new(),
            drop_system: false,
            noise_version: 1,
            defaults_version: 1,
        };

        // Subcase A: `C:\Work` deleted and recreated with a new folder key (10 -> 20).
        let mut fake = Fake::new(41);
        fake.clock.advance(10_000);
        let mut index =
            Index::open(&mut fake, 1, scope(), Bounds::FULL, vec![meta()]).expect("open");
        index
            .batch(
                &mut fake,
                vec![UnitBatch {
                    unit: 0,
                    listings: vec![
                        listed(1, 0, &[], Outcome::Listed, vec![dir("Work", 10)]),
                        listed(10, 1, &["Work"], Outcome::Listed, vec![file("a.txt", 1, 200)]),
                    ],
                    cursor: None,
                }],
            )
            .expect("initial batch");
        index.start(true);
        run_all_steps(&mut index, &mut fake);
        assert!(index.settled());
        assert!(unit_strict(&index, 0), "base matches key 10");
        let old_digest = index.tables(0).expect("t").base.header.digest;
        let old_roots_hash = index.tables(0).expect("t").base.header.roots_hash;

        // Replace `C:\Work` with key 20 (same settings -> digest unchanged, roots_hash moved!).
        index
            .batch(
                &mut fake,
                vec![UnitBatch {
                    unit: 0,
                    listings: vec![
                        listed(1, 0, &[], Outcome::Listed, vec![dir("Work", 20)]),
                        listed(20, 1, &["Work"], Outcome::Listed, vec![file("b.txt", 1, 300)]),
                    ],
                    cursor: None,
                }],
            )
            .expect("recreate Work with key 20");
        assert!(
            !unit_strict(&index, 0),
            "recreated root key moved roots_hash -> must be loose"
        );
        assert_eq!(
            index.tables(0).expect("t").base.header.digest,
            old_digest,
            "scope digest did not change"
        );
        // Advance past 60 s quiet window and 5 min idle so the derived hash mark starts a rebuild.
        fake.clock.advance(6 * 60 * 1_000);
        fake.person.last_input_ms = 0;
        index.retry(&mut fake).expect("wake starts marked rebuild");
        assert!(
            index.wants_a_step(),
            "moved roots_hash alone must mark and start a rebuild"
        );
        run_all_steps(&mut index, &mut fake);
        assert!(index.settled());
        assert!(unit_strict(&index, 0), "strict again after rebuild");
        assert_ne!(
            index.tables(0).expect("t").base.header.roots_hash,
            old_roots_hash
        );

        // Subcase B: `SYSTEM` hash changed (simulated by building a base with a different
        // `system_hash`, matching an app update that edited `SYSTEM`).
        let mut fake2 = Fake::new(42);
        let mut live = MapLive::new();
        live.put(1, Outcome::Listed, vec![dir("Work", 10)]);
        live.put(10, Outcome::Listed, vec![file("a.txt", 1, 200)]);
        // Compute the unit's exact scope digest by opening a scratch index once, or build directly
        // with `old_digest` (identical scope!).
        let mut p = base_plan(vec![10], 64 * 1024);
        p.digest = old_digest;
        p.system_hash = base::system_hash() ^ 0x55AA;
        build::build(&mut fake2.store, &p, &mut live).expect("build base with old system_hash");
        build::flush(&mut fake2.store, 0, 1).expect("flush");
        let list_path = storage::list_name(0, 1, 0);
        let list_hdr = ListHeader {
            unit: 0,
            base: 1,
            list: 0,
            floor: 1,
            last: Commit::default(),
        };
        fake2.store.create(&list_path, false).expect("list");
        fake2
            .store
            .write(&list_path, 0, &list_hdr.encode())
            .expect("list hdr");
        // Append matching SCOPE + COMMIT so `open` accepts the list without rescope digest move.
        let mut stored_scope = flashrail_index::engine::scope::StoredScope::default();
        stored_scope.noise_version = 1;
        stored_scope.defaults_version = 1;
        stored_scope.scope = index.tables(0).expect("t").base.header.digest
            .eq(&old_digest)
            .then(|| {
                let shared = index.shared();
                let shared = shared.borrow();
                shared.mapped.as_ref().unwrap().units[0].scope.clone()
            })
            .unwrap();
        let scope_bytes = stored_scope.encode();
        let commit_bytes = Commit {
            cursor: None,
            stamps: 1,
            flags: 0,
            since: 0,
            pending: Vec::new(),
        }
        .encode();
        let off = list_hdr.encode().len() as u64;
        fake2.store.write(&list_path, off, &scope_bytes).expect("scope");
        fake2
            .store
            .write(&list_path, off + scope_bytes.len() as u64, &commit_bytes)
            .expect("commit");
        fake2.store.flush(&list_path).expect("flush list");
        storage::install(
            &mut fake2.store,
            Current {
                unit: 0,
                base: 1,
                list: 0,
                absent_since: 0,
            },
            Replace::Handle,
        )
        .expect("install");

        fake2.clock.advance(6 * 60 * 1_000);
        fake2.person.last_input_ms = 0;
        let mut index2 =
            Index::open(&mut fake2, 1, scope(), Bounds::FULL, vec![meta()]).expect("open 2");
        assert_eq!(index2.pair(0).map(|p| p.0), Some(1), "v3 base opens");
        assert!(
            !unit_strict(&index2, 0),
            "different system_hash -> must be loose even with matching digest and roots_hash"
        );
        index2.retry(&mut fake2).expect("wake starts system_hash rebuild");
        assert!(
            index2.wants_a_step(),
            "different system_hash alone must mark and start a rebuild"
        );
        run_all_steps(&mut index2, &mut fake2);
        assert!(index2.settled());
        assert!(unit_strict(&index2, 0), "strict after system_hash rebuild");
        assert_eq!(
            index2.tables(0).expect("t").base.header.system_hash,
            base::system_hash()
        );
    }

    /// Interrupting a build inside the term phase (both by `State::Critical` and by `StoreError::Full`)
    /// leaves no open mappings and no scratch files behind.
    #[test]
    fn an_interrupted_term_phase_leaves_nothing() {
        let mut live = MapLive::new();
        let mut root_kids = Vec::new();
        for i in 0u32..300 {
            root_kids.push(file(&format!("alpha-beta-{i:04}.txt"), 10 + i, 1000 + i));
        }
        live.put(1, Outcome::Listed, root_kids);

        let holds_nothing = |store: &FakeStore| {
            store.maps_held() == 0 && !store.files().iter().any(|f| f.contains("\\build-"))
        };

        // 1. Abandon via `State::Critical` inside `Phase::Terms` (after `kidx.bin` exists, before
        //    `header.bin`).
        let mut hit_terms_critical = false;
        for at in 0u32..200 {
            let mut store = FakeStore::new(51);
            let mut job = BuildJob::new(base_plan(vec![1], 4096));
            let mut asked = 0u32;
            let ended = loop {
                let mut memory = || {
                    asked += 1;
                    if asked > at {
                        State::Critical
                    } else {
                        State::Calm
                    }
                };
                match job.step(&mut store, &mut live, &mut memory, 100).expect("step") {
                    Progress::Working => {}
                    Progress::Abandoned => break true,
                    Progress::Done(..) => break false,
                }
            };
            assert!(holds_nothing(&store), "critical at {at} leaked scratch or map");
            if ended
                && store.exists(&base::file_name(0, 1, "kidx.bin"))
                && !store.exists(&base::file_name(0, 1, "header.bin"))
            {
                hit_terms_critical = true;
            }
            if !ended {
                break;
            }
        }
        assert!(hit_terms_critical, "never interrupted inside Phase::Terms");

        // 2. Fail via `StoreError::Full` during `Phase::Terms` (write failure during term runs /
        //    terms.fst / post.bin / pfx.bin).
        let mut hit_terms_full = false;
        for nth in 1u32..400 {
            let mut store = FakeStore::new(52);
            store.fail_write = Some(nth);
            let res = build::build(&mut store, &base_plan(vec![1], 4096), &mut live);
            assert!(holds_nothing(&store), "full at write {nth} leaked scratch or map");
            match res {
                Ok(_) => break,
                Err(_) => {
                    if store.exists(&base::file_name(0, 1, "kidx.bin"))
                        && !store.exists(&base::file_name(0, 1, "header.bin"))
                    {
                        hit_terms_full = true;
                    }
                }
            }
        }
        assert!(hit_terms_full, "never triggered StoreError::Full during Phase::Terms");
    }

    /// Opening an installed base (`crcs = false`) maps its files and reads zero bytes from
    /// `terms.fst`, `post.bin`, `size.bin` or `pfx.bin` (SECTION-F13B 10).
    #[test]
    fn an_open_reads_no_term() {
        struct WatchStore {
            inner: FakeStore,
            reads: std::cell::RefCell<Vec<String>>,
        }
        impl Storage for WatchStore {
            fn create(&mut self, file: &str, d: bool) -> Result<(), StoreError> {
                self.inner.create(file, d)
            }
            fn write(&mut self, file: &str, off: u64, bytes: &[u8]) -> Result<(), StoreError> {
                self.inner.write(file, off, bytes)
            }
            fn set_len(&mut self, file: &str, len: u64) -> Result<(), StoreError> {
                self.inner.set_len(file, len)
            }
            fn flush(&mut self, file: &str) -> Result<(), StoreError> {
                self.inner.flush(file)
            }
            fn close(&mut self, file: &str) -> Result<(), StoreError> {
                self.inner.close(file)
            }
            fn map(&mut self, file: &str, d: bool) -> Result<MapId, StoreError> {
                self.inner.map(file, d)
            }
            fn view(&self, map: MapId) -> Result<Vec<u8>, StoreError> {
                self.reads.borrow_mut().push(format!("view:{map}"));
                self.inner.view(map)
            }
            fn mapped(&self, map: MapId) -> Result<&[u8], StoreError> {
                self.inner.mapped(map)
            }
            fn view_at(&self, map: MapId, off: u64, len: usize) -> Result<Vec<u8>, StoreError> {
                self.reads.borrow_mut().push(format!("view_at:{map}:{off}:{len}"));
                self.inner.view_at(map, off, len)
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
                self.inner.delete(file)
            }
            fn read(&self, file: &str) -> Result<Vec<u8>, StoreError> {
                self.reads.borrow_mut().push(file.to_string());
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

        let mut live = MapLive::new();
        live.put(
            1,
            Outcome::Listed,
            vec![file("alpha.rs", 5, 100), file("beta.txt", 9, 200)],
        );
        let mut store = WatchStore {
            inner: FakeStore::new(61),
            reads: std::cell::RefCell::new(Vec::new()),
        };
        build::build(&mut store, &base_plan(vec![1], 64 * 1024), &mut live).expect("build");
        store.reads.borrow_mut().clear();

        let opened = Base::open_mapped(&mut store, None, 0, 1, false)
            .expect("open")
            .expect("base valid");
        assert_eq!(opened.checked, 0, "installed base open must not check CRCs");
        let reads = store.reads.borrow().clone();
        assert_eq!(
            reads,
            vec![base::file_name(0, 1, "header.bin")],
            "open_mapped(crcs=false) must only read header.bin, never terms.fst/post.bin/size.bin/pfx.bin"
        );
        base::unmap(&opened.maps(), &mut store, None);
    }
}

// ------------------------------------------------------------------ N1 tests

mod n1 {
    use std::cmp::Reverse;
    use std::collections::HashMap;
    use std::sync::Arc;

    use flashrail_index::engine::base;
    use flashrail_index::engine::build::{self, FolderContent, Live, Plan};
    use flashrail_index::engine::index::{Bounds, Index, Listed, Scope, UnitBatch, UnitMeta};
    use flashrail_index::engine::order;
    use flashrail_index::engine::publish::{self, Anchoring};
    use flashrail_index::engine::records::{
        self, Entry, EntryIn, Header as RecHeader, Kind, Outcome,
    };
    use flashrail_index::engine::scan::{self, Scan};
    use flashrail_index::engine::scope::{Dates, RootPath, Trie, UnitScope};
    use flashrail_index::engine::tables::Tables;
    use flashrail_index::engine::tree::{current_tree, Work};
    use flashrail_index::platform::fake::Fake;
    use flashrail_index::platform::{Storage, StoreError};

    struct MapLive(HashMap<u64, Vec<Entry>>);

    impl Live for MapLive {
        fn content(
            &mut self,
            _io: &dyn Storage,
            key: u64,
        ) -> Result<Option<FolderContent>, StoreError> {
            Ok(self.0.get(&key).map(|entries| {
                let mut e = entries.clone();
                e.sort_by(|a, b| a.name.cmp(&b.name));
                FolderContent {
                    outcome: Outcome::Listed,
                    case_sensitive: false,
                    entries: e,
                }
            }))
        }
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

    fn dir(name: &str, key: u64) -> Entry {
        Entry {
            name: name.as_bytes().to_vec(),
            kind: Kind::Folder,
            hidden: false,
            kib: 0,
            time: 100,
            key,
        }
    }

    fn listed(
        key: u64,
        parent: u64,
        path_parts: &[&str],
        outcome: Outcome,
        mut entries: Vec<Entry>,
    ) -> Listed {
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        let names: Vec<Vec<u8>> = path_parts.iter().map(|s| s.as_bytes().to_vec()).collect();
        Listed {
            header: RecHeader {
                key,
                parent,
                name: names.last().cloned().unwrap_or_default(),
                path: records::join_path(&names),
                time: 100,
                hidden: false,
                outcome,
                case_sensitive: false,
                stamp: 0,
            },
            entries,
        }
    }

    fn run_all_steps(index: &mut Index, fake: &mut Fake) {
        for _ in 0..512 {
            if !index.wants_a_step() {
                break;
            }
            index.step(fake).expect("step");
        }
    }

    fn verify_scan_orders(scan: &Scan, store: &dyn Storage, label: &str) {
        let slots = scan.view(store).expect("slots");
        let got_rank: Vec<u32> = scan
            .rank_order(store)
            .expect("rank_order")
            .chunks_exact(4)
            .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
            .collect();
        let got_time: Vec<u32> = scan
            .time_order(store)
            .expect("time_order")
            .chunks_exact(4)
            .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
            .collect();
        let mut want_rank = Vec::new();
        let mut want_time = Vec::new();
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
        assert_eq!(got_rank, want_rank, "{label}: rank_order != sorted slots");
        assert_eq!(got_time, want_time, "{label}: time_order != sorted slots");
    }

    fn verify_all_slot_anchors(index: &Index, fake: &Fake, label: &str) {
        let shared = index.shared();
        let shared = shared.borrow();
        let mapped = shared.mapped.as_ref().expect("mapped");
        let slots = shared.scan.view(&fake.store).expect("slots");
        for unit in &mapped.units {
            let base = unit.base.view(&fake.store).expect("base");
            let list = match unit.list {
                Some(m) => fake.store.mapped(m).expect("list"),
                None => &[],
            };
            let mut descended = HashMap::new();
            let mut work = Anchoring::default();
            for sl in slots.chunks_exact(68) {
                let Some(u) = scan::slot_unit(sl) else {
                    continue;
                };
                if u != unit.unit {
                    continue;
                }
                let folder = u64::from_le_bytes(sl[28..36].try_into().unwrap());
                let record = u64::from_le_bytes(sl[36..44].try_into().unwrap());
                let item = u32::from_le_bytes(sl[44..48].try_into().unwrap());
                let entry = scan::entry_at(list, &base, record, item).expect("slot entry");
                let expected = publish::anchor(
                    &base,
                    &unit.tree,
                    &unit.scope,
                    &unit.dates,
                    mapped.drop_system,
                    folder,
                    &entry,
                    &mut descended,
                    &mut work,
                );
                let got = scan::slot_words(sl);
                assert_eq!(
                    got,
                    expected,
                    "{label}: slot anchor mismatch for {} in folder {folder}",
                    String::from_utf8_lossy(entry.name)
                );
            }
        }
        verify_scan_orders(&shared.scan, &fake.store, label);
    }

    /// 6.2 lower-bound property across 10,000+ entries over random trees and bases with new
    /// folders, renamed folders, demoted `Windows`/`Program Files`, nested roots (both orders),
    /// and the `foo` / `foo!` / `foo\...` byte-order edge (`'!' < '\\'`).
    #[test]
    fn an_anchor_is_a_lower_bound() {
        let mut rng = 0x1234_5678_9ABC_DEF0u64;
        let mut next_u32 = || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng as u32
        };

        let mut total_checked = 0usize;
        // 4 scenarios:
        // 0: single root C:\ with Windows, Program Files, foo + foo! + missing folders
        // 1: nested outer before inner: [C:\, C:\Program Files\Steam]
        // 2: nested inner before outer: [C:\Program Files\Steam, C:\]
        // 3: random multi-level folders + new & renamed folders
        for scenario in 0..4usize {
            let mut live_map: HashMap<u64, Vec<Entry>> = HashMap::new();
            // Base folders:
            // 1 = root, 2 = Alpha, 3 = Program Files, 4 = Steam, 5 = Windows, 6 = Mid
            live_map.insert(
                1,
                vec![
                    dir("Alpha", 2),
                    dir("Mid", 6),
                    dir("Program Files", 3),
                    dir("Windows", 5),
                    file("a.txt", 1, 100),
                    // Specifically tests `'!' (33) < '\\' (92)` for missing folder `foo\`!
                    file("foo", 1, 500),
                    file("foo!", 1, 500),
                    file("foo_after", 1, 500),
                    file("zzz.dat", 2, 900),
                ],
            );
            live_map.insert(
                2,
                (0..30u32)
                    .map(|i| file(&format!("f{i:02}.txt"), i, 200 + i * 17))
                    .collect(),
            );
            live_map.insert(
                3,
                vec![dir("Steam", 4), file("pf.dll", 10, 400)],
            );
            live_map.insert(
                4,
                vec![
                    file("steam.exe", 20, 600),
                    file("README.md", 1, 300),
                ],
            );
            live_map.insert(
                5,
                vec![
                    file("notepad.exe", 5, 700),
                    file("README.md", 1, 300),
                ],
            );
            live_map.insert(
                6,
                (0..40u32)
                    .map(|i| file(&format!("m{i:02}.log"), i, 100 + (i * 37) % 1000))
                    .collect(),
            );

            let (plan_roots, unit_scope) = match scenario {
                1 => (
                    vec![1, 4],
                    UnitScope {
                        roots: vec![
                            RootPath {
                                names: vec![],
                                clears: true,
                                written: 0,
                            },
                            RootPath {
                                names: vec![b"Program Files".to_vec(), b"Steam".to_vec()],
                                clears: true,
                                written: 1,
                            },
                        ],
                        excluded: Trie::default(),
                        drop_system: false,
                    },
                ),
                2 => (
                    vec![4, 1],
                    UnitScope {
                        roots: vec![
                            RootPath {
                                names: vec![b"Program Files".to_vec(), b"Steam".to_vec()],
                                clears: true,
                                written: 0,
                            },
                            RootPath {
                                names: vec![],
                                clears: true,
                                written: 1,
                            },
                        ],
                        excluded: Trie::default(),
                        drop_system: false,
                    },
                ),
                _ => (vec![1], UnitScope::whole()),
            };

            let mut fake = Fake::new(70 + scenario as u64);
            let plan = Plan {
                unit: 0,
                n: 1,
                root: 1,
                roots: plan_roots,
                demote_system: true,
                system_hash: base::system_hash(),
                noise_version: 1,
                defaults_version: 1,
                digest: unit_scope.digest(),
                run_bytes: 64 * 1024,
                attempt: 0,
                mem_check_bytes: 64 * 1024,
            };
            build::build(&mut fake.store, &plan, &mut MapLive(live_map)).expect("build");
            let base_arc = Arc::new(build::read(&fake.store, 0, 1, true).expect("read base"));
            let mut tables = Tables::new(0, base_arc.clone(), 1);
            let mut list_buf = vec![0u8; records::HEADER];

            // Add new folders `foo` (key 100, sits right past `foo!`!), `zz` (key 101, past end),
            // `00` (key 102, before start), `Windows\NewSub` (key 103, demoted),
            // `Program Files\Steam\Sub` (key 104, nested root demotion), and rename `Mid` (key 6)
            // -> `MidRenamed`!
            let repls = vec![
                records::Repl {
                    header: RecHeader {
                        key: 1,
                        parent: 0,
                        name: vec![],
                        path: vec![],
                        time: 200,
                        hidden: false,
                        outcome: Outcome::Listed,
                        case_sensitive: false,
                        stamp: 2,
                    },
                    whole: true,
                    changed: {
                        let mut v = vec![
                            dir("00", 102),
                            dir("Alpha", 2),
                            dir("MidRenamed", 6),
                            dir("Program Files", 3),
                            dir("Windows", 5),
                            dir("foo", 100),
                            dir("zz", 101),
                            file("a.txt", 1, 100),
                            file("foo!", 1, 500),
                            file("foo_after", 1, 500),
                            file("zzz.dat", 2, 900),
                        ];
                        v.sort_by(|a, b| a.name.cmp(&b.name));
                        v
                    },
                    removed: vec![],
                    total: 11,
                    dates: vec![],
                },
                records::Repl {
                    header: RecHeader {
                        key: 100,
                        parent: 1,
                        name: b"foo".to_vec(),
                        path: b"foo".to_vec(),
                        time: 200,
                        hidden: false,
                        outcome: Outcome::Listed,
                        case_sensitive: false,
                        stamp: 2,
                    },
                    whole: true,
                    changed: vec![file("a.txt", 1, 500)],
                    removed: vec![],
                    total: 1,
                    dates: vec![],
                },
                records::Repl {
                    header: RecHeader {
                        key: 101,
                        parent: 1,
                        name: b"zz".to_vec(),
                        path: b"zz".to_vec(),
                        time: 200,
                        hidden: false,
                        outcome: Outcome::Listed,
                        case_sensitive: false,
                        stamp: 2,
                    },
                    whole: true,
                    changed: vec![file("README.md", 1, 300)],
                    removed: vec![],
                    total: 1,
                    dates: vec![],
                },
                records::Repl {
                    header: RecHeader {
                        key: 102,
                        parent: 1,
                        name: b"00".to_vec(),
                        path: b"00".to_vec(),
                        time: 200,
                        hidden: false,
                        outcome: Outcome::Listed,
                        case_sensitive: false,
                        stamp: 2,
                    },
                    whole: true,
                    changed: vec![file("early.txt", 1, 100)],
                    removed: vec![],
                    total: 1,
                    dates: vec![],
                },
                records::Repl {
                    header: RecHeader {
                        key: 5,
                        parent: 1,
                        name: b"Windows".to_vec(),
                        path: b"Windows".to_vec(),
                        time: 200,
                        hidden: false,
                        outcome: Outcome::Listed,
                        case_sensitive: false,
                        stamp: 2,
                    },
                    whole: false,
                    changed: vec![dir("NewSub", 103)],
                    removed: vec![],
                    total: 3,
                    dates: vec![],
                },
                records::Repl {
                    header: RecHeader {
                        key: 103,
                        parent: 5,
                        name: b"NewSub".to_vec(),
                        path: b"Windows\\NewSub".to_vec(),
                        time: 200,
                        hidden: false,
                        outcome: Outcome::Listed,
                        case_sensitive: false,
                        stamp: 2,
                    },
                    whole: true,
                    changed: vec![file("sys.dll", 3, 700)],
                    removed: vec![],
                    total: 1,
                    dates: vec![],
                },
                records::Repl {
                    header: RecHeader {
                        key: 4,
                        parent: 3,
                        name: b"Steam".to_vec(),
                        path: b"Program Files\\Steam".to_vec(),
                        time: 200,
                        hidden: false,
                        outcome: Outcome::Listed,
                        case_sensitive: false,
                        stamp: 2,
                    },
                    whole: false,
                    changed: vec![dir("Sub", 104)],
                    removed: vec![],
                    total: 3,
                    dates: vec![],
                },
                records::Repl {
                    header: RecHeader {
                        key: 104,
                        parent: 4,
                        name: b"Sub".to_vec(),
                        path: b"Program Files\\Steam\\Sub".to_vec(),
                        time: 200,
                        hidden: false,
                        outcome: Outcome::Listed,
                        case_sensitive: false,
                        stamp: 2,
                    },
                    whole: true,
                    changed: vec![file("game.exe", 5, 600)],
                    removed: vec![],
                    total: 1,
                    dates: vec![],
                },
                records::Repl {
                    header: RecHeader {
                        key: 6,
                        parent: 1,
                        name: b"MidRenamed".to_vec(),
                        path: b"MidRenamed".to_vec(),
                        time: 200,
                        hidden: false,
                        outcome: Outcome::Listed,
                        case_sensitive: false,
                        stamp: 2,
                    },
                    whole: true,
                    changed: vec![file("m00.log", 1, 100)],
                    removed: vec![],
                    total: 1,
                    dates: vec![],
                },
            ];
            let view = base_arc.view(&fake.store).expect("view");
            let mut offsets = Vec::new();
            for r in &repls {
                offsets.push(list_buf.len() as u64);
                list_buf.extend(r.encode());
            }
            for (at, r) in offsets.iter().zip(&repls) {
                assert!(tables.replay(&view, &list_buf, r, *at));
            }
            let read = tables.over(view, &list_buf).expect("read");
            let dates = Dates::default();
            let (tree, _) = current_tree(&read, 1, &unit_scope, &dates, &mut Work::default());

            // Precompute every base entry's exact displayed path bytes, rank key and time key.
            let mut base_rank_keys: Vec<(bool, usize, Vec<u8>)> = Vec::new();
            let mut base_time_keys: Vec<(bool, Reverse<u32>, Vec<u8>)> = Vec::new();
            for r in 0..view.entries() {
                let e = view.entry(r);
                let mut comps: Vec<&[u8]> = vec![e.name];
                let mut ord = e.folder;
                while ord != 0 {
                    let (par, nm) = view.folder_parent(ord).expect("par");
                    comps.push(nm);
                    ord = par;
                }
                comps.reverse();
                let path = comps.join(&b'\\');
                base_rank_keys.push((e.demoted(), order::chars(e.name), path.clone()));
                base_time_keys.push((e.demoted(), Reverse(e.time), path));
            }

            let test_folders: &[(u64, &str, bool)] = &[
                (1, "", false),
                (2, "Alpha", false),
                (3, "Program Files", true),
                (4, "Program Files\\Steam", scenario != 2),
                (5, "Windows", true),
                (6, "MidRenamed", false),
                (100, "foo", false),
                (101, "zz", false),
                (102, "00", false),
                (103, "Windows\\NewSub", true),
                (104, "Program Files\\Steam\\Sub", scenario != 2),
            ];

            let mut descended = HashMap::new();
            let mut work = Anchoring::default();
            for _ in 0..2_600 {
                let (folder, prefix, folder_demoted) =
                    test_folders[(next_u32() as usize) % test_folders.len()];
                let name = match next_u32() % 12 {
                    0 => "README.md".to_string(),
                    1 => "Windows".to_string(),
                    2 => "Program Files".to_string(),
                    3 => "a.txt".to_string(),
                    4 => "foo".to_string(),
                    5 => "foo!".to_string(),
                    6 => "foo_after".to_string(),
                    7 => "zzz.dat".to_string(),
                    _ => format!("x{:04}.dat", next_u32() % 2000),
                };
                let time = next_u32() % 1200;
                let entry = EntryIn {
                    name: name.as_bytes(),
                    kind: Kind::File,
                    hidden: false,
                    kib: 1,
                    time,
                    key: 0,
                };
                let (got_rank, got_time) = publish::anchor(
                    &view,
                    &tree,
                    &unit_scope,
                    &dates,
                    false,
                    folder,
                    &entry,
                    &mut descended,
                    &mut work,
                );
                // Ground-truth demotion: at root (or Steam when scenario == 2), entry's own name
                // tests SYSTEM; otherwise inherits `folder_demoted`.
                let at_governing_root = folder == 1 || (scenario == 2 && folder == 4);
                let demoted = folder_demoted
                    || (at_governing_root && flashrail_match::scope::SYSTEM.contains(&name.as_str()));
                let d_bit = if demoted { 1u32 << 31 } else { 0 };
                let path = if prefix.is_empty() {
                    name.as_bytes().to_vec()
                } else {
                    format!("{prefix}\\{name}").into_bytes()
                };
                let my_rk = (demoted, order::chars(name.as_bytes()), path.clone());
                let my_tk = (demoted, Reverse(time), path);
                let want_rank = d_bit
                    | base_rank_keys.iter().filter(|k| **k < my_rk).count() as u32;
                let want_time = d_bit
                    | base_time_keys.iter().filter(|k| **k < my_tk).count() as u32;
                assert_eq!(
                    got_rank, want_rank,
                    "scenario {scenario} folder {folder} ({prefix}) name {name}: rank word mismatch"
                );
                assert_eq!(
                    got_time, want_time,
                    "scenario {scenario} folder {folder} ({prefix}) name {name}: time word mismatch"
                );
                total_checked += 1;
            }
        }
        assert!(total_checked >= 10_000);
    }

    /// 6.3 re-anchoring and 6.5 order tables: a kept slot through a rename, a move, a move under
    /// `Windows`, a scope edit, and a kind change in one batch each gets exact fresh anchor words,
    /// writes only 8 bytes per re-anchored slot to `slots` (0 to `index`), and keeps both order
    /// tables equal to sorted slots (including when a slot leaves and is reused in one batch).
    #[test]
    fn a_renamed_folder_re_anchors() {
        let meta = || UnitMeta {
            id: 0,
            mount: "C:".into(),
            root: 1,
            present: true,
            time_bias: 0,
        };
        let scope_of = |roots: Vec<String>, excluded: Vec<String>, drop_system: bool| Scope {
            roots,
            implicit: Vec::new(),
            excluded,
            drop_system,
            noise_version: 1,
            defaults_version: 1,
        };

        let mut fake = Fake::new(81);
        let mut index = Index::open(
            &mut fake,
            1,
            scope_of(vec!["C:\\".into()], vec![], false),
            Bounds::FULL,
            vec![meta()],
        )
        .expect("open");

        // Build base with folders A (2), Mid (3), Windows (4), Program Files (5) -> Steam (6).
        index
            .batch(
                &mut fake,
                vec![UnitBatch {
                    unit: 0,
                    listings: vec![
                        listed(
                            1,
                            0,
                            &[],
                            Outcome::Listed,
                            vec![
                                dir("A", 2),
                                dir("Mid", 3),
                                dir("Program Files", 5),
                                dir("Windows", 4),
                            ],
                        ),
                        listed(2, 1, &["A"], Outcome::Listed, vec![file("base.txt", 1, 100)]),
                        listed(3, 1, &["Mid"], Outcome::Listed, vec![file("mid.txt", 1, 200)]),
                        listed(4, 1, &["Windows"], Outcome::Listed, vec![file("win.exe", 1, 300)]),
                        listed(
                            5,
                            1,
                            &["Program Files"],
                            Outcome::Listed,
                            vec![dir("Steam", 6)],
                        ),
                        listed(
                            6,
                            5,
                            &["Program Files", "Steam"],
                            Outcome::Listed,
                            vec![file("steam.exe", 2, 400)],
                        ),
                    ],
                    cursor: None,
                }],
            )
            .expect("initial");
        index.start(true);
        run_all_steps(&mut index, &mut fake);
        assert!(index.settled());

        // Create change entries in A (key 2) and Steam (key 6).
        index
            .batch(
                &mut fake,
                vec![UnitBatch {
                    unit: 0,
                    listings: vec![
                        listed(
                            2,
                            1,
                            &["A"],
                            Outcome::Listed,
                            vec![file("base.txt", 1, 100), file("c1.txt", 1, 250), file("c2.txt", 1, 260)],
                        ),
                        listed(
                            6,
                            5,
                            &["Program Files", "Steam"],
                            Outcome::Listed,
                            vec![file("steam.exe", 2, 400), file("mod.dll", 1, 250)],
                        ),
                    ],
                    cursor: None,
                }],
            )
            .expect("changes");
        verify_all_slot_anchors(&index, &fake, "initial changes");

        // 1. Rename A -> Z in one batch (A's own listing has no changed children, so c1.txt &
        //    c2.txt keep their exact `(unit, folder=2, record, item)` slot IDs and MUST re-anchor!).
        let was_written = index.shared().borrow().scan.written();
        let was_order = index.shared().borrow().scan.order_written();
        index
            .batch(
                &mut fake,
                vec![UnitBatch {
                    unit: 0,
                    listings: vec![
                        listed(
                            1,
                            0,
                            &[],
                            Outcome::Listed,
                            vec![
                                dir("Mid", 3),
                                dir("Program Files", 5),
                                dir("Windows", 4),
                                dir("Z", 2),
                            ],
                        ),
                        listed(
                            2,
                            1,
                            &["Z"],
                            Outcome::Listed,
                            vec![file("base.txt", 1, 100), file("c1.txt", 1, 250), file("c2.txt", 1, 260)],
                        ),
                    ],
                    cursor: None,
                }],
            )
            .expect("rename A->Z");
        verify_all_slot_anchors(&index, &fake, "after rename A->Z");
        assert!(
            index.shared().borrow().scan.written() > was_written,
            "rename must write updated anchors"
        );
        assert!(
            index.shared().borrow().scan.order_written() >= was_order,
            "order tables updated"
        );

        // 2. Move Z (key 2) under Windows (`C:\Windows\Z`) in one batch -> demoted flips 0 -> 1!
        index
            .batch(
                &mut fake,
                vec![UnitBatch {
                    unit: 0,
                    listings: vec![
                        listed(
                            1,
                            0,
                            &[],
                            Outcome::Listed,
                            vec![dir("Mid", 3), dir("Program Files", 5), dir("Windows", 4)],
                        ),
                        listed(
                            4,
                            1,
                            &["Windows"],
                            Outcome::Listed,
                            vec![dir("Z", 2), file("win.exe", 1, 300)],
                        ),
                        listed(
                            2,
                            4,
                            &["Windows", "Z"],
                            Outcome::Listed,
                            vec![file("base.txt", 1, 100), file("c1.txt", 1, 250), file("c2.txt", 1, 260)],
                        ),
                    ],
                    cursor: None,
                }],
            )
            .expect("move Z under Windows");
        verify_all_slot_anchors(&index, &fake, "after move under Windows");

        // 3. Scope edit (re-anchor ONLY, zero came and zero left!): promote
        //    `C:\Program Files\Steam` ahead of `C:\` -> `mod.dll` flips from demoted (1) to
        //    undemoted (0) while keeping its exact slot, writing ONLY 8 bytes to `slots` and 0 to
        //    `index`!
        let was_written = index.shared().borrow().scan.written();
        let was_maps = index.shared().borrow().scan.maps_held();
        index
            .set_scope(
                &mut fake,
                scope_of(
                    vec!["C:\\Program Files\\Steam".into(), "C:\\".into()],
                    vec![],
                    false,
                ),
            )
            .expect("scope edit");
        verify_all_slot_anchors(&index, &fake, "after scope root reorder");
        if was_maps == 4 {
            let delta = index.shared().borrow().scan.written() - was_written;
            assert_eq!(
                delta, 8,
                "re-anchoring 1 kept slot (mod.dll) must write exactly 8 bytes to slots and 0 to index, wrote {delta}"
            );
        }

        // 4. Kind change via exclusion: exclude `C:\Program Files` while keeping
        //    `C:\Program Files\Steam` as a root -> `Program Files` turns from `Folder` to `Chain`
        //    and back!
        index
            .set_scope(
                &mut fake,
                scope_of(
                    vec!["C:\\".into(), "C:\\Program Files\\Steam".into()],
                    vec!["C:\\Program Files".into()],
                    false,
                ),
            )
            .expect("exclude Program Files (Chain)");
        verify_all_slot_anchors(&index, &fake, "after Program Files became Chain");

        // 5. Slot leaves and is reused in one batch with a different anchor word.
        index
            .batch(
                &mut fake,
                vec![UnitBatch {
                    unit: 0,
                    listings: vec![listed(
                        6,
                        5,
                        &["Program Files", "Steam"],
                        Outcome::Listed,
                        vec![file("steam.exe", 2, 400), file("aaa.txt", 1, 900)],
                    )],
                    cursor: None,
                }],
            )
            .expect("reuse slot in one batch");
        verify_all_slot_anchors(&index, &fake, "after slot left and reused in one batch");
    }

    /// 6.9: a stale `(unit, old_n, old_k)` decode panic in `Shared::sick` withdraws nothing once
    /// the unit moved to a newer `(n, k)`; a report for the current `(unit, n, k)` withdraws it.
    #[test]
    fn an_old_answer_withdraws_no_new_pair() {
        let meta = UnitMeta {
            id: 0,
            mount: "C:".into(),
            root: 1,
            present: true,
            time_bias: 0,
        };
        let scope = Scope {
            roots: vec!["C:\\".into()],
            implicit: Vec::new(),
            excluded: Vec::new(),
            drop_system: false,
            noise_version: 1,
            defaults_version: 1,
        };
        let mut fake = Fake::new(91);
        let mut index =
            Index::open(&mut fake, 1, scope, Bounds::FULL, vec![meta]).expect("open");
        index
            .batch(
                &mut fake,
                vec![UnitBatch {
                    unit: 0,
                    listings: vec![listed(
                        1,
                        0,
                        &[],
                        Outcome::Listed,
                        vec![file("hello.txt", 1, 100)],
                    )],
                    cursor: None,
                }],
            )
            .expect("batch 1");
        index.start(true);
        run_all_steps(&mut index, &mut fake);
        assert!(index.settled());
        let (old_n, old_k, _) = index.pair(0).expect("pair 1");

        // Advance to a newer pair via rewrite (`k` increments!).
        index
            .batch(
                &mut fake,
                vec![UnitBatch {
                    unit: 0,
                    listings: vec![listed(
                        1,
                        0,
                        &[],
                        Outcome::Listed,
                        vec![file("hello.txt", 1, 100), file("world.txt", 2, 200)],
                    )],
                    cursor: None,
                }],
            )
            .expect("batch 2");
        index.start(false);
        run_all_steps(&mut index, &mut fake);
        assert!(index.settled());
        let (cur_n, cur_k, _) = index.pair(0).expect("pair 2");
        assert_ne!((old_n, old_k), (cur_n, cur_k));

        // Report the stale `(0, old_n, old_k)` pair: MUST NOT withdraw the new pair!
        index.shared().borrow_mut().sick.insert((0, old_n, old_k));
        index.retry(&mut fake).expect("heal ignores stale pair");
        assert_eq!(
            index.counts.quarantined, 0,
            "stale (unit, old_n, old_k) must not withdraw newer pair"
        );
        assert_eq!(index.pair(0).map(|(n, k, _)| (n, k)), Some((cur_n, cur_k)));

        // Report the current `(0, cur_n, cur_k)` pair: MUST withdraw unit 0!
        index.shared().borrow_mut().sick.insert((0, cur_n, cur_k));
        index.retry(&mut fake).expect("heal withdraws current pair");
        assert_eq!(index.counts.quarantined, 1);
        assert_eq!(index.take_withdrawn(), vec![0]);
    }
}
