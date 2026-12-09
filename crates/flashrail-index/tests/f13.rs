//! Card F1.3b tests (SECTION-F13B.md section 10).

mod common;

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
            assert_eq!(
                cur2.advance_to(&post_bytes, mid).expect("advance_to"),
                Some(mid)
            );
            assert_eq!(
                cur2.advance_to(&post_bytes, u32::MAX)
                    .expect("advance past end"),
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
        assert_eq!(
            visited as usize,
            expected_terms.len(),
            "prefix {pfx:?} count"
        );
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
    assert!(
        leftovers.is_empty(),
        "leftover scratch files: {leftovers:?}"
    );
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
            runs.push(&mut store, b"xtxt", giant_id)
                .expect("push giant");
            oracle.entry(b"xtxt".to_vec()).or_default().insert(giant_id);

            if step % 10 == 0 {
                let bucket = next_u32() % 64;
                let term = format!("srun{bucket:02}");
                let id = next_u32() % 500_000;
                runs.push(&mut store, term.as_bytes(), id)
                    .expect("push term");
                oracle.entry(term.into_bytes()).or_default().insert(id);
                // Intentional duplicate across adjacent pushes and across runs.
                if step % 50 == 0 {
                    runs.push(&mut store, b"s\0", id).expect("push marker");
                    oracle.entry(b"s\0".to_vec()).or_default().insert(id);
                    runs.push(&mut store, b"fdir", id % 200)
                        .expect("push folder");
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
        assert!(
            built.runs >= 10,
            "expected many spilled runs, got {}",
            built.runs
        );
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
        let err = runs
            .finish(&mut store, "terms.fst", "post.bin")
            .unwrap_err();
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
    assert_eq!(
        Dict::open(&fst_bytes, 24).err(),
        Some(TermsError::TooManyTerms)
    );
    assert_eq!(
        Dict::open(&fst_bytes, 0).err(),
        Some(TermsError::TooManyTerms)
    );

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
    assert_eq!(
        yielded, 5,
        "walk must stop as soon as term 6 exceeds max_terms=5"
    );

    // 3. Corrupt FST and corrupt/truncated post.bin return clean decode errors.
    assert_eq!(Dict::open(&[], 10).err(), Some(TermsError::CorruptFst));
    assert_eq!(
        Dict::open(b"not an fst", 10).err(),
        Some(TermsError::CorruptFst)
    );
    assert_eq!(
        Cursor::open(&post_bytes, post_bytes.len() as u64 + 10).err(),
        Some(TermsError::CorruptPost)
    );
    let mut trunc = Cursor::open(&[5u8, 1u8], 0).expect("header ok");
    assert_eq!(trunc.try_next(&[5u8, 1u8]).expect("first"), Some(1));
    assert_eq!(
        trunc.try_next(&[5u8, 1u8]).err(),
        Some(TermsError::CorruptPost)
    );
}

// ------------------------------------------------------------------ B1 tests

mod b1 {
    use std::collections::{BTreeMap, HashMap};

    use flashrail_index::engine::base::{self, Base, MAX_STORED_SETS, STORED_SET_CAP};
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
            Ok(self
                .folders
                .get(&key)
                .map(|(outcome, entries)| FolderContent {
                    outcome: *outcome,
                    case_sensitive: false,
                    entries: entries.clone(),
                }))
        }
    }

    pub(super) fn file(name: &str, kib: u32, time: u32) -> Entry {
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

    fn unit_strict(index: &Index, unit_id: u32) -> bool {
        let shared = index.shared();
        let shared = shared.read().unwrap_or_else(|e| e.into_inner());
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
        assert!(
            a_entry.set_idx.is_some(),
            "prefix 'a' must have a stored set"
        );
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
        d_cur
            .collect_into(view.post_bytes(), &mut d_tpos)
            .expect("d collect");
        let expected_d: Vec<u32> = (0..view.entries())
            .filter(|&tpos| {
                let r = view.time_rank(tpos);
                matches!(view.entry(r).kind, Kind::Folder | Kind::Partial)
            })
            .collect();
        assert_eq!(
            d_tpos, expected_d,
            "d postings must be all Folder|Partial in time order"
        );

        let lnk_off = dict.get(b"xlnk").expect("xlnk term present for Link");
        let mut lnk_cur = Cursor::open(view.post_bytes(), lnk_off).expect("xlnk cur");
        let mut lnk_tpos = Vec::new();
        lnk_cur
            .collect_into(view.post_bytes(), &mut lnk_tpos)
            .expect("xlnk collect");
        assert_eq!(lnk_tpos.len(), 1);
        assert_eq!(
            view.entry(view.time_rank(lnk_tpos[0])).name,
            b"shortcut.lnk"
        );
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
        assert_eq!(
            dem2["app.exe"], false,
            "inner root takes over for its children"
        );
        assert_eq!(
            dem2["Windows"], true,
            "Windows directly under inner root is demoted"
        );
        assert_eq!(
            dem2["inner.txt"], true,
            "inside inner root's Windows is demoted"
        );
        let rows2 = index2
            .search()
            .query(&fake2.store, "app.exe", &[], 20, 1_800_000_000, 0, true);
        assert_eq!(rows2.len(), 1);
        assert!(!rows2[0].demoted);
        let rows2_win =
            index2
                .search()
                .query(&fake2.store, "inner.txt", &[], 20, 1_800_000_000, 0, true);
        assert_eq!(rows2_win.len(), 1);
        assert!(rows2_win[0].demoted);

        // Case 3: first root `C:\Program Files\Steam` is Refused at L -> absent from `Plan.roots`;
        // once it unlocks and answers, `roots_hash` differs -> loose until rebuilt, then strict.
        let (mut index3, mut fake3) =
            build_scenario(vec!["C:\\Program Files\\Steam".into(), "C:\\".into()], true);
        assert!(
            unit_strict(&index3, 0),
            "locked at L, base matches answering roots [C:\\]"
        );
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
        fake.store
            .create(&hdr_path, false)
            .expect("create v2 header");
        fake.store
            .write(&hdr_path, 0, &v2)
            .expect("write v2 header");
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
        assert!(
            base::Header::decode(&v2).is_none(),
            "v2 header must not decode"
        );
        let mut index = Index::open(&mut fake, 1, scope, Bounds::FULL, vec![meta]).expect("open");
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
                        listed(
                            10,
                            1,
                            &["Work"],
                            Outcome::Listed,
                            vec![file("a.txt", 1, 200)],
                        ),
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
                        listed(
                            20,
                            1,
                            &["Work"],
                            Outcome::Listed,
                            vec![file("b.txt", 1, 300)],
                        ),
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
        stored_scope.scope = index
            .tables(0)
            .expect("t")
            .base
            .header
            .digest
            .eq(&old_digest)
            .then(|| {
                let shared = index.shared();
                let shared = shared.read().unwrap_or_else(|e| e.into_inner());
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
        fake2
            .store
            .write(&list_path, off, &scope_bytes)
            .expect("scope");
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
        index2
            .retry(&mut fake2)
            .expect("wake starts system_hash rebuild");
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
                match job
                    .step(&mut store, &mut live, &mut memory, 100)
                    .expect("step")
                {
                    Progress::Working => {}
                    Progress::Abandoned => break true,
                    Progress::Done(..) => break false,
                }
            };
            assert!(
                holds_nothing(&store),
                "critical at {at} leaked scratch or map"
            );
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
            assert!(
                holds_nothing(&store),
                "full at write {nth} leaked scratch or map"
            );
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
        assert!(
            hit_terms_full,
            "never triggered StoreError::Full during Phase::Terms"
        );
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
                self.reads
                    .borrow_mut()
                    .push(format!("view_at:{map}:{off}:{len}"));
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

    pub(super) fn file(name: &str, kib: u32, time: u32) -> Entry {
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
        let shared = shared.read().unwrap_or_else(|e| e.into_inner());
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
            live_map.insert(3, vec![dir("Steam", 4), file("pf.dll", 10, 400)]);
            live_map.insert(
                4,
                vec![file("steam.exe", 20, 600), file("README.md", 1, 300)],
            );
            live_map.insert(
                5,
                vec![file("notepad.exe", 5, 700), file("README.md", 1, 300)],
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
                    || (at_governing_root
                        && flashrail_match::scope::SYSTEM.contains(&name.as_str()));
                let d_bit = if demoted { 1u32 << 31 } else { 0 };
                let path = if prefix.is_empty() {
                    name.as_bytes().to_vec()
                } else {
                    format!("{prefix}\\{name}").into_bytes()
                };
                let my_rk = (demoted, order::chars(name.as_bytes()), path.clone());
                let my_tk = (demoted, Reverse(time), path);
                let want_rank =
                    d_bit | base_rank_keys.iter().filter(|k| **k < my_rk).count() as u32;
                let want_time =
                    d_bit | base_time_keys.iter().filter(|k| **k < my_tk).count() as u32;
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
                        listed(
                            2,
                            1,
                            &["A"],
                            Outcome::Listed,
                            vec![file("base.txt", 1, 100)],
                        ),
                        listed(
                            3,
                            1,
                            &["Mid"],
                            Outcome::Listed,
                            vec![file("mid.txt", 1, 200)],
                        ),
                        listed(
                            4,
                            1,
                            &["Windows"],
                            Outcome::Listed,
                            vec![file("win.exe", 1, 300)],
                        ),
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
                            vec![
                                file("base.txt", 1, 100),
                                file("c1.txt", 1, 250),
                                file("c2.txt", 1, 260),
                            ],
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
        let was_written = index.shared().read().unwrap().scan.written();
        let was_order = index.shared().read().unwrap().scan.order_written();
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
                            vec![
                                file("base.txt", 1, 100),
                                file("c1.txt", 1, 250),
                                file("c2.txt", 1, 260),
                            ],
                        ),
                    ],
                    cursor: None,
                }],
            )
            .expect("rename A->Z");
        verify_all_slot_anchors(&index, &fake, "after rename A->Z");
        assert!(
            index.shared().read().unwrap().scan.written() > was_written,
            "rename must write updated anchors"
        );
        assert!(
            index.shared().read().unwrap().scan.order_written() >= was_order,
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
                            vec![
                                file("base.txt", 1, 100),
                                file("c1.txt", 1, 250),
                                file("c2.txt", 1, 260),
                            ],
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
        let was_written = index.shared().read().unwrap().scan.written();
        let was_maps = index.shared().read().unwrap().scan.maps_held();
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
            let delta = index.shared().read().unwrap().scan.written() - was_written;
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
        let mut index = Index::open(&mut fake, 1, scope, Bounds::FULL, vec![meta]).expect("open");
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
        index
            .shared()
            .write()
            .unwrap()
            .sick
            .insert((0, old_n, old_k));
        index.retry(&mut fake).expect("heal ignores stale pair");
        assert_eq!(
            index.counts.quarantined, 0,
            "stale (unit, old_n, old_k) must not withdraw newer pair"
        );
        assert_eq!(index.pair(0).map(|(n, k, _)| (n, k)), Some((cur_n, cur_k)));

        // Report the current `(0, cur_n, cur_k)` pair: MUST withdraw unit 0!
        index
            .shared()
            .write()
            .unwrap()
            .sick
            .insert((0, cur_n, cur_k));
        index.retry(&mut fake).expect("heal withdraws current pair");
        assert_eq!(index.counts.quarantined, 1);
        assert_eq!(index.take_withdrawn(), vec![0]);
    }
}

// =========================================================================
// H1 tests (SECTION-F13B 1, 2.3, 3.4, 6.1, 6.2, 6.6, 6.7, 6.8, 6.9, 7, 10)
// =========================================================================
mod h1 {
    use flashrail_index::engine::base;
    use flashrail_index::engine::index::{
        Bounds, ForceRoute, Index, Listed, Scope, SearchBounds, UnitBatch, UnitMeta,
    };
    use flashrail_index::engine::publish::Row;
    use flashrail_index::engine::records::{Entry, Header as RecHeader, Kind, Outcome};
    use flashrail_index::engine::search::Stopped;
    use flashrail_index::platform::fake::Fake;
    use flashrail_index::platform::Storage;

    pub(super) fn file(name: &str, kib: u32, time: u32) -> Entry {
        Entry {
            name: name.as_bytes().to_vec(),
            kind: Kind::File,
            hidden: false,
            kib,
            time,
            key: 0,
        }
    }

    pub(super) fn dir(name: &str, key: u64, time: u32) -> Entry {
        Entry {
            name: name.as_bytes().to_vec(),
            kind: Kind::Folder,
            hidden: false,
            kib: 0,
            time,
            key,
        }
    }

    fn partial_dir(name: &str, key: u64, time: u32) -> Entry {
        Entry {
            name: name.as_bytes().to_vec(),
            kind: Kind::Partial,
            hidden: false,
            kib: 0,
            time,
            key,
        }
    }

    pub(super) fn listed(
        key: u64,
        parent: u64,
        name: &str,
        path: &str,
        mut entries: Vec<Entry>,
    ) -> Listed {
        entries.sort_by(|a, b| a.name.cmp(&b.name));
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

    fn run_all_steps(index: &mut Index, fake: &mut Fake) {
        let mut guard = 0;
        while !index.settled() {
            assert!(guard < 400, "job did not settle");
            index.step(fake).expect("step");
            guard += 1;
        }
    }

    pub(super) fn rebuild_all(index: &mut Index, fake: &mut Fake) {
        let count = index.units().len();
        for _ in 0..count {
            index.start(true);
            run_all_steps(index, fake);
        }
    }

    /// Oracle: `publish::answer` over `index.search().rows()` (matches `model::answers` exactly).
    pub(super) fn oracle(
        index: &Index,
        fake: &Fake,
        query: &str,
        limit: usize,
        only_in: &[String],
        now: u32,
        offset_secs: i32,
        bucket: bool,
    ) -> Vec<Row> {
        let rows = index.search().rows(&fake.store).expect("rows");
        crate::common::answer(&rows, query, limit, only_in, now, offset_secs, bucket)
    }

    fn assert_strict(index: &Index, unit: u32) {
        let mapped = index
            .shared()
            .read()
            .unwrap()
            .mapped
            .clone()
            .expect("mapped");
        let uv = mapped.units.iter().find(|u| u.unit == unit).expect("unit");
        assert!(uv.strict, "unit {unit} expected strict");
    }

    fn simple_scope(roots: &[&str]) -> Scope {
        Scope {
            roots: roots.iter().map(|s| (*s).to_string()).collect(),
            implicit: vec![],
            excluded: vec![],
            drop_system: false,
            noise_version: 1,
            defaults_version: 1,
        }
    }

    fn meta(id: u32, mount: &str, root: u64, time_bias: i32) -> UnitMeta {
        UnitMeta {
            id,
            mount: mount.into(),
            root,
            present: true,
            time_bias,
        }
    }

    /// M6 one word: a dense letter stops once top-k is filled with `TitleWord` entries whose
    /// extension preference is closed (`ext_open == false`), and stays open while `ext_open == true`.
    #[test]
    fn a_dense_letter_stops() {
        let mut fake = Fake::new(101);
        let bounds = Bounds {
            search: SearchBounds {
                dense: 20,
                seed_cap: 16,
                ..SearchBounds::FULL
            },
            ..Bounds::FULL
        };
        let mut index = Index::open(
            &mut fake,
            1,
            simple_scope(&["C:\\"]),
            bounds,
            vec![meta(0, "C:", 1, 0)],
        )
        .expect("open");

        let mut entries = Vec::new();
        // 30 short `e` names (lengths 3..5) and 200 longer `e` names (lengths 10..20)
        for i in 0..30u32 {
            entries.push(file(&format!("e{i:02}"), 1, 100 + i));
        }
        for i in 0..200u32 {
            entries.push(file(&format!("extra_long_entry_{i:03}.dat"), 1, 200 + i));
        }
        // 25 `.e` files (longer than 10 chars) so `ext_open` is true (> seed_cap 16) for `e`!
        for i in 0..25u32 {
            entries.push(file(&format!("z_long_ext_file_{i:02}.e"), 1, 300 + i));
        }
        // Also 250 `a` names with NO `.a` files so `ext_open` is false for `a`!
        for i in 0..30u32 {
            entries.push(file(&format!("a{i:02}"), 1, 400 + i));
        }
        for i in 0..220u32 {
            entries.push(file(&format!("alpha_long_entry_{i:03}.dat"), 1, 500 + i));
        }

        index
            .batch(
                &mut fake,
                vec![UnitBatch {
                    unit: 0,
                    listings: vec![listed(1, 0, "", "", entries)],
                    cursor: None,
                }],
            )
            .expect("batch");
        rebuild_all(&mut index, &mut fake);
        assert_strict(&index, 0);

        // `a`: dense (> 20), `ext_open == false` -> pass stops right after the 30 short `aXX` entries!
        let (got_a, work_a) = index
            .search()
            .query_work(&fake.store, "a", &[], 20, 1000, 0, false);
        let want_a = oracle(&index, &fake, "a", 20, &[], 1000, 0, false);
        assert_eq!(got_a, want_a, "dense letter `a` must match oracle");
        assert!(
            work_a.pass_entries < 100,
            "dense letter `a` with ext_open=false must stop early, read {}",
            work_a.pass_entries
        );

        // `e`: dense (> 20), `ext_open == true` (> 16 `.e` files) -> pass MUST reach the longer `.e` files!
        let (got_e, _) = index
            .search()
            .query_work(&fake.store, "e", &[], 20, 1000, 0, false);
        let want_e = oracle(&index, &fake, "e", 20, &[], 1000, 0, false);
        assert_eq!(
            got_e, want_e,
            "dense letter `e` with ext_open=true must find `.e` files"
        );
        assert!(
            got_e.iter().all(|r| r.name().ends_with(".e")),
            "all 20 top results for `e` must be preferred `.e` files"
        );
    }

    /// Five files of an extension at limit 20 come first via seeds, and with 20 files the pass
    /// stops at bucket 0 without scanning the base.
    #[test]
    fn seeds_then_stop() {
        let mut fake = Fake::new(102);
        let bounds = Bounds {
            search: SearchBounds {
                dense: 15,
                seed_cap: 50,
                ..SearchBounds::FULL
            },
            ..Bounds::FULL
        };
        let mut index = Index::open(
            &mut fake,
            1,
            simple_scope(&["C:\\"]),
            bounds,
            vec![meta(0, "C:", 1, 0)],
        )
        .expect("open");

        let mut entries = Vec::new();
        for i in 0..20u32 {
            entries.push(file(
                &format!("very_long_report_name_{i:02}.rs"),
                1,
                100 + i,
            ));
        }
        for i in 0..150u32 {
            entries.push(file(&format!("rs_{i:03}.txt"), 1, 200 + i));
        }
        index
            .batch(
                &mut fake,
                vec![UnitBatch {
                    unit: 0,
                    listings: vec![listed(1, 0, "", "", entries)],
                    cursor: None,
                }],
            )
            .expect("batch");
        rebuild_all(&mut index, &mut fake);
        assert_strict(&index, 0);

        let (got, work) = index
            .search()
            .query_work(&fake.store, "rs", &[], 20, 1000, 0, false);
        let want = oracle(&index, &fake, "rs", 20, &[], 1000, 0, false);
        assert_eq!(got, want);
        assert_eq!(work.seeds, 20, "must read all 20 `.rs` extension seeds");
        assert_eq!(
            work.pass_entries, 0,
            "once 20 extension seeds fill top-20, the pass must stop immediately (0 pass entries)"
        );
    }

    /// `x` in time order, `kind:` of 20 lists (`kind:image`), `kind:folder` with a placeholder (`Partial`).
    #[test]
    fn type_only_is_newest_first() {
        let mut fake = Fake::new(103);
        let mut index = Index::open(
            &mut fake,
            1,
            simple_scope(&["C:\\"]),
            Bounds::FULL,
            vec![meta(0, "C:", 1, 0)],
        )
        .expect("open");

        let mut entries = vec![
            dir("RealDir", 2, 500),
            partial_dir("CloudDir", 3, 900),
            file("pic1.png", 10, 300),
            file("pic2.jpg", 10, 800),
            file("pic3.webp", 10, 600),
            file("pic4.gif", 10, 700),
            file("doc.txt", 10, 999),
        ];
        for i in 0..40u32 {
            entries.push(file(&format!("old_{i:02}.png"), 1, 10 + i));
        }
        index
            .batch(
                &mut fake,
                vec![UnitBatch {
                    unit: 0,
                    listings: vec![
                        listed(1, 0, "", "", entries),
                        listed(2, 1, "RealDir", "RealDir", vec![file("in.svg", 5, 850)]),
                    ],
                    cursor: None,
                }],
            )
            .expect("batch");
        rebuild_all(&mut index, &mut fake);
        assert_strict(&index, 0);

        for (q, lim) in [
            ("kind:image", 5),
            ("kind:image", 20),
            ("ext:png", 5),
            ("kind:folder", 10),
        ] {
            let (got, work) = index
                .search()
                .query_work(&fake.store, q, &[], lim, 2000, 0, false);
            let want = oracle(&index, &fake, q, lim, &[], 2000, 0, false);
            assert_eq!(got, want, "query {q:?} limit {lim}");
            if q == "kind:folder" {
                assert!(
                    got.iter().any(|r| r.name() == "CloudDir" && r.is_dir),
                    "kind:folder must include Partial placeholder folder from `d` list"
                );
            }
            if q == "ext:png" && lim == 5 {
                assert!(
                    work.side_read <= 10,
                    "ext:png limit 5 must stop in time order, read {}",
                    work.side_read
                );
            }
        }
    }

    /// `dm:`, ISO at an offset, a FAT `time_bias`, and `date:2026-08-22`.
    #[test]
    fn dates_by_hand() {
        // 2026-08-22 00:00:00 UTC = 1787356800 (check: 2026-08-22 in days since 1970-01-01 = 20687; 20687*86400 = 1787356800? Let's verify via `operators_zoned`!)
        let (_, f_utc) =
            flashrail_match::filters::operators_zoned("date:2026-08-22", 1_790_000_000, 0);
        let win_utc = f_utc.modified().expect("date window");
        let mid_utc = win_utc.low + 3600; // 01:00 UTC on 2026-08-22
        let late_utc = win_utc.high - 1800; // 23:30 UTC on 2026-08-22

        // FAT volume with time_bias = +14400 (+4h: raw_time + 14400 = utc_time).
        let bias: i32 = 14_400;
        let mut fake = Fake::new(104);
        let mut index = Index::open(
            &mut fake,
            1,
            simple_scope(&["C:\\", "D:\\"]),
            Bounds::FULL,
            vec![meta(0, "C:", 1, 0), meta(1, "D:", 1, bias)],
        )
        .expect("open");

        index
            .batch(
                &mut fake,
                vec![
                    UnitBatch {
                        unit: 0,
                        listings: vec![listed(
                            1,
                            0,
                            "",
                            "",
                            vec![
                                file("ntfs_in.txt", 1, mid_utc),
                                file("ntfs_late.txt", 1, late_utc),
                                file("ntfs_out.txt", 1, win_utc.low - 100),
                            ],
                        )],
                        cursor: None,
                    },
                    UnitBatch {
                        unit: 1,
                        listings: vec![listed(
                            1,
                            0,
                            "",
                            "",
                            vec![
                                // raw = mid_utc - bias -> UTC = mid_utc (inside 2026-08-22!)
                                file(
                                    "fat_in.txt",
                                    1,
                                    (i64::from(mid_utc) - i64::from(bias)) as u32,
                                ),
                                // raw = mid_utc -> UTC = mid_utc + 4h (still inside 2026-08-22 UTC,
                                // but shifts when offset_secs != 0)
                                file("fat_shifted.txt", 1, mid_utc),
                                // raw = win_utc.high -> UTC = win_utc.high + 4h (OUTSIDE 2026-08-22 UTC!)
                                file("fat_out.txt", 1, win_utc.high),
                            ],
                        )],
                        cursor: None,
                    },
                ],
            )
            .expect("batch");
        rebuild_all(&mut index, &mut fake);
        assert_strict(&index, 0);
        assert_strict(&index, 1);

        // UTC offset 0 and UTC-5 (-18000) and rolling `dm:today`.
        for (q, off) in [
            ("date:2026-08-22", 0),
            ("date:2026-08-22", -18_000),
            ("dm:2026-08-22", 7_200),
            ("dm:today", 0),
        ] {
            let got = index
                .search()
                .query_work(&fake.store, q, &[], 50, late_utc + 100, off, false)
                .0;
            let want = oracle(&index, &fake, q, 50, &[], late_utc + 100, off, false);
            assert_eq!(got, want, "dates_by_hand failed for {q:?} offset {off}");
        }
        // Specifically confirm `fat_in.txt` IS in `date:2026-08-22` (UTC) and `fat_out.txt` is NOT.
        let got = index
            .search()
            .query_work(
                &fake.store,
                "date:2026-08-22",
                &[],
                50,
                late_utc + 100,
                0,
                false,
            )
            .0;
        assert!(got.iter().any(|r| r.name() == "fat_in.txt"));
        assert!(!got.iter().any(|r| r.name() == "fat_out.txt"));
    }

    /// A side larger than `side_cap` (16,384 in full bounds, tested with 500 entries and
    /// `side_cap: 50` AND with ForceRoute::Routes) streams cleanly with no cap drop.
    #[test]
    fn side_streams_any_size() {
        let mut fake = Fake::new(105);
        let bounds = Bounds {
            search: SearchBounds {
                side_cap: 50,
                ..SearchBounds::FULL
            },
            ..Bounds::FULL
        };
        let mut index = Index::open(
            &mut fake,
            1,
            simple_scope(&["C:\\"]),
            bounds,
            vec![meta(0, "C:", 1, 0)],
        )
        .expect("open");

        let entries: Vec<Entry> = (0..300u32)
            .map(|i| file(&format!("item_{i:03}.log"), 50 + (i % 10), 10_000 + i))
            .collect();
        index
            .batch(
                &mut fake,
                vec![UnitBatch {
                    unit: 0,
                    listings: vec![listed(1, 0, "", "", entries)],
                    cursor: None,
                }],
            )
            .expect("batch");
        rebuild_all(&mut index, &mut fake);
        assert_strict(&index, 0);

        for q in ["ext:log", "size:>10kb", "dm:2026-01-01..2027-01-01"] {
            let got = index
                .search()
                .query_work(&fake.store, q, &[], 200, 20_000, 0, false)
                .0;
            let want = oracle(&index, &fake, q, 200, &[], 20_000, 0, false);
            assert_eq!(got, want, "side_streams_any_size failed for {q:?}");
        }
    }

    /// One-word query with a large side (> `side_cap`) triggers M11 budget (`side * budget`) and
    /// falls back to the side without exceeding 3.4's `9 * side`.
    #[test]
    fn large_side_budget() {
        let mut fake = Fake::new(106);
        let bounds = Bounds {
            search: SearchBounds {
                side_cap: 15,
                dense: 20,
                budget: 2,
                ..SearchBounds::FULL
            },
            ..Bounds::FULL
        };
        let mut index = Index::open(
            &mut fake,
            1,
            simple_scope(&["C:\\"]),
            bounds,
            vec![meta(0, "C:", 1, 0)],
        )
        .expect("open");

        let mut entries = Vec::new();
        // 20 large `.log` files (> side_cap 15) containing `alpha` at the end.
        for i in 0..20u32 {
            entries.push(file(&format!("zzzz_alpha_{i:02}.log"), 200, 500 + i));
        }
        // 400 short `.txt` files matching `alpha` that would blow past `side * budget = 40` in pass!
        for i in 0..400u32 {
            entries.push(file(&format!("a{i:03}.txt"), 1, 100 + i));
        }
        index
            .batch(
                &mut fake,
                vec![UnitBatch {
                    unit: 0,
                    listings: vec![listed(1, 0, "", "", entries)],
                    cursor: None,
                }],
            )
            .expect("batch");
        rebuild_all(&mut index, &mut fake);
        assert_strict(&index, 0);

        let (got, work) =
            index
                .search()
                .query_work(&fake.store, "a ext:log", &[], 20, 1000, 0, false);
        let want = oracle(&index, &fake, "a ext:log", 20, &[], 1000, 0, false);
        assert_eq!(got, want);
        assert!(
            work.side_read > 0,
            "M11 budget must have tripped and fallen back to streaming the side"
        );
        assert!(
            work.pass_entries <= 40,
            "M11 budget (side 20 * budget 2 = 40) must cap pass_entries, got {}",
            work.pass_entries
        );
    }

    /// `files.onlyIn`: case pair (`Docs` and `docs`), moved folder (no stale base interval!),
    /// and a root's spelling.
    #[test]
    fn only_in_by_hand() {
        let mut fake = Fake::new(107);
        let mut index = Index::open(
            &mut fake,
            1,
            simple_scope(&["C:\\"]),
            Bounds::FULL,
            vec![meta(0, "C:", 1, 0)],
        )
        .expect("open");

        index
            .batch(
                &mut fake,
                vec![UnitBatch {
                    unit: 0,
                    listings: vec![
                        Listed {
                            header: RecHeader {
                                key: 1,
                                parent: 0,
                                name: vec![],
                                path: vec![],
                                time: 100,
                                hidden: false,
                                outcome: Outcome::Listed,
                                case_sensitive: true,
                                stamp: 0,
                            },
                            entries: vec![
                                dir("Docs", 2, 100),
                                dir("MoveMe", 4, 100),
                                dir("Other", 5, 100),
                                dir("docs", 3, 100),
                            ],
                        },
                        listed(2, 1, "Docs", "Docs", vec![file("upper.txt", 1, 100)]),
                        listed(3, 1, "docs", "docs", vec![file("lower.txt", 1, 100)]),
                        listed(4, 1, "MoveMe", "MoveMe", vec![file("stale.txt", 1, 100)]),
                        listed(5, 1, "Other", "Other", vec![file("else.txt", 1, 100)]),
                    ],
                    cursor: None,
                }],
            )
            .expect("batch 1");
        rebuild_all(&mut index, &mut fake);
        assert_strict(&index, 0);

        // Move `MoveMe` (key 4) into `Other` (key 5) without rebuilding: its old base interval
        // `C:\MoveMe` MUST NOT answer anymore!
        index
            .batch(
                &mut fake,
                vec![UnitBatch {
                    unit: 0,
                    listings: vec![
                        Listed {
                            header: RecHeader {
                                key: 1,
                                parent: 0,
                                name: vec![],
                                path: vec![],
                                time: 200,
                                hidden: false,
                                outcome: Outcome::Listed,
                                case_sensitive: true,
                                stamp: 0,
                            },
                            entries: vec![
                                dir("Docs", 2, 100),
                                dir("Other", 5, 200),
                                dir("docs", 3, 100),
                            ],
                        },
                        listed(
                            5,
                            1,
                            "Other",
                            "Other",
                            vec![dir("MoveMe", 4, 200), file("else.txt", 1, 100)],
                        ),
                        listed(
                            4,
                            5,
                            "MoveMe",
                            "Other\\MoveMe",
                            vec![file("stale.txt", 1, 100)],
                        ),
                    ],
                    cursor: None,
                }],
            )
            .expect("batch 2");

        // Case pair: `C:\DOCS` matches BOTH `C:\Docs\upper.txt` and `C:\docs\lower.txt`!
        let only_docs = vec!["C:\\DOCS".to_string()];
        let got_docs = index
            .search()
            .query_work(&fake.store, "ext:txt", &only_docs, 20, 1000, 0, false)
            .0;
        let want_docs = oracle(&index, &fake, "ext:txt", 20, &only_docs, 1000, 0, false);
        assert_eq!(got_docs, want_docs);
        assert_eq!(got_docs.len(), 2, "case pair must match both Docs and docs");

        // Moved folder old path `C:\MoveMe`: must return EMPTY!
        let only_old = vec!["C:\\MoveMe".to_string()];
        let got_old = index
            .search()
            .query_work(&fake.store, "ext:txt", &only_old, 20, 1000, 0, false)
            .0;
        let want_old = oracle(&index, &fake, "ext:txt", 20, &only_old, 1000, 0, false);
        assert_eq!(got_old, want_old);
        assert!(
            got_old.is_empty(),
            "moved folder old path must not keep base interval"
        );

        // Moved folder new path `C:\Other\MoveMe`: finds `stale.txt` via change list!
        let only_new = vec!["C:\\Other\\MoveMe".to_string()];
        let got_new = index
            .search()
            .query_work(&fake.store, "stale", &only_new, 20, 1000, 0, false)
            .0;
        let want_new = oracle(&index, &fake, "stale", 20, &only_new, 1000, 0, false);
        assert_eq!(got_new, want_new);
        assert_eq!(got_new.len(), 1);
    }

    /// A M2: 17 not demoted, 3 demoted, a 4th demoted, 50 older not demoted; `ext:log` at 20
    /// stops in the change list and matches the model exactly.
    #[test]
    fn a_no_name_query_stops_in_the_list() {
        let mut fake = Fake::new(108);
        let mut index = Index::open(
            &mut fake,
            1,
            simple_scope(&["C:\\"]),
            Bounds::FULL,
            vec![meta(0, "C:", 1, 0)],
        )
        .expect("open");

        // Build a base with 100 `.log` files spanning times 100..200 so anchors separate every time.
        let mut base_entries = vec![dir("Windows", 2, 100), dir("Work", 3, 100)];
        for i in 0..100u32 {
            base_entries.push(file(&format!("b_{i:03}.log"), 1, 100 + i));
        }
        index
            .batch(
                &mut fake,
                vec![UnitBatch {
                    unit: 0,
                    listings: vec![
                        listed(1, 0, "", "", base_entries),
                        listed(2, 1, "Windows", "Windows", vec![]),
                        listed(3, 1, "Work", "Work", vec![]),
                    ],
                    cursor: None,
                }],
            )
            .expect("base batch");
        rebuild_all(&mut index, &mut fake);
        assert_strict(&index, 0);

        // Add change entries: 17 very new not-demoted (times 500..517), 50 older not-demoted
        // interleaved with the base (times 100..150, giving distinct anchor words 50..100),
        // and 4 demoted in Windows (times 600..604).
        let mut work_files = Vec::new();
        for i in 0..17u32 {
            work_files.push(file(&format!("new_{i:02}.log"), 1, 500 + i));
        }
        for i in 0..50u32 {
            work_files.push(file(&format!("old_{i:02}.log"), 1, 100 + i));
        }
        let win_files: Vec<Entry> = (0..4u32)
            .map(|i| file(&format!("sys_{i:02}.log"), 1, 600 + i))
            .collect();
        index
            .batch(
                &mut fake,
                vec![UnitBatch {
                    unit: 0,
                    listings: vec![
                        listed(3, 1, "Work", "Work", work_files),
                        listed(2, 1, "Windows", "Windows", win_files),
                    ],
                    cursor: None,
                }],
            )
            .expect("change batch");

        let (got, work) =
            index
                .search()
                .query_work(&fake.store, "ext:log", &[], 20, 1000, 0, false);
        let want = oracle(&index, &fake, "ext:log", 20, &[], 1000, 0, false);
        assert_eq!(got, want, "a_no_name_query_stops_in_the_list mismatch");
        // All 17 new + 3 base logs (times 199, 198, 197) fill top-20 -> none of the 4 demoted
        // logs nor the 50 old logs should win; wait: `scan_changes` runs BEFORE base!
        // With 17 new + 50 old (times 59..10) + 4 demoted: after 20 non-demoted change entries
        // (17 new + 3 oldest-of-50? No, time order has 17 new, then 50 old sorted descending,
        // so at entry 20+1 it stops before reading the rest of the 50 old and 4 demoted!).
        assert!(
            work.change_read < 71,
            "change list must stop early once top-20 is filled, read {}/71",
            work.change_read
        );
    }

    /// R M1: `D:` with a base of 50 and 20 older logs, `C:` with a large base and newer changed
    /// logs at words 100 up, `ext:log` at 20; then `C:` loose; then exact equality across both.
    #[test]
    fn the_list_stops_by_key_across_units() {
        let mut fake = Fake::new(109);
        let mut index = Index::open(
            &mut fake,
            1,
            simple_scope(&["D:\\", "C:\\"]),
            Bounds::FULL,
            vec![meta(0, "D:", 1, 0), meta(1, "C:", 1, 0)],
        )
        .expect("open");

        let d_base: Vec<Entry> = (0..50u32)
            .map(|i| {
                if i < 20 {
                    file(&format!("d_{i:02}.log"), 1, 100 + i)
                } else {
                    file(&format!("d_{i:02}.txt"), 1, 100 + i)
                }
            })
            .collect();
        // C: has 150 very new `.txt` files (times 1000..1150) so C:'s changed logs at times
        // 500..520 get time anchor word >= 150!
        let mut c_base: Vec<Entry> = (0..150u32)
            .map(|i| file(&format!("c_{i:03}.txt"), 1, 1000 + i))
            .collect();
        c_base.push(dir("Logs", 2, 100));

        index
            .batch(
                &mut fake,
                vec![
                    UnitBatch {
                        unit: 0,
                        listings: vec![listed(1, 0, "", "", d_base)],
                        cursor: None,
                    },
                    UnitBatch {
                        unit: 1,
                        listings: vec![
                            listed(1, 0, "", "", c_base),
                            listed(2, 1, "Logs", "Logs", vec![]),
                        ],
                        cursor: None,
                    },
                ],
            )
            .expect("base batch");
        rebuild_all(&mut index, &mut fake);
        assert_strict(&index, 0);
        assert_strict(&index, 1);

        // Add 25 changed logs on C: at times 500..525 (newer than D:'s 100..119, anchor word 150!).
        let c_logs: Vec<Entry> = (0..25u32)
            .map(|i| file(&format!("new_c_{i:02}.log"), 1, 500 + i))
            .collect();
        index
            .batch(
                &mut fake,
                vec![UnitBatch {
                    unit: 1,
                    listings: vec![listed(2, 1, "Logs", "Logs", c_logs)],
                    cursor: None,
                }],
            )
            .expect("change batch");

        let got = index
            .search()
            .query_work(&fake.store, "ext:log", &[], 20, 2000, 0, false)
            .0;
        let want = oracle(&index, &fake, "ext:log", 20, &[], 2000, 0, false);
        assert_eq!(got, want, "strict D: + strict C: must match model");
        assert!(
            got.iter().all(|r| r.unit == 1),
            "C:'s newer logs at word 150 must beat D:'s older logs at word < 50"
        );

        // Make C: loose by changing root spelling (`c:\` lowercase vs mount `C:`).
        let mut loose_scope = index.scope().clone();
        loose_scope.roots = vec!["D:\\".into(), "c:\\".into()];
        index.set_scope(&mut fake, loose_scope).expect("set_scope");
        let got_loose = index
            .search()
            .query_work(&fake.store, "ext:log", &[], 20, 2000, 0, false)
            .0;
        let want_loose = oracle(&index, &fake, "ext:log", 20, &[], 2000, 0, false);
        assert_eq!(
            got_loose, want_loose,
            "strict D: + loose C: must match model"
        );
    }

    /// A M1: `C:\zz` (new folder not in base) with 20 `README.md` beside 20 in `C:\aa`, limits 1 & 20.
    #[test]
    fn a_new_folder_orders_by_its_path() {
        let mut fake = Fake::new(110);
        let mut index = Index::open(
            &mut fake,
            1,
            simple_scope(&["C:\\"]),
            Bounds::FULL,
            vec![meta(0, "C:", 1, 0)],
        )
        .expect("open");

        let mut root_entries = Vec::new();
        let mut listings = Vec::new();
        for i in 0..20u32 {
            let k = 10 + u64::from(i);
            let nm = format!("aa_{i:02}");
            root_entries.push(dir(&nm, k, 100));
            listings.push(listed(k, 1, &nm, &nm, vec![file("README.md", 1, 100)]));
        }
        listings.insert(0, listed(1, 0, "", "", root_entries.clone()));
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
        rebuild_all(&mut index, &mut fake);
        assert_strict(&index, 0);

        // Add new folder `C:\zz` with 20 subdirs each holding `README.md` (all change entries!).
        root_entries.push(dir("zz", 100, 200));
        let mut zz_entries = Vec::new();
        let mut change_listings = vec![listed(1, 0, "", "", root_entries)];
        for i in 0..20u32 {
            let k = 200 + u64::from(i);
            let nm = format!("sub_{i:02}");
            zz_entries.push(dir(&nm, k, 200));
            change_listings.push(listed(
                k,
                100,
                &nm,
                &format!("zz\\{nm}"),
                vec![file("README.md", 1, 200)],
            ));
        }
        change_listings.push(listed(100, 1, "zz", "zz", zz_entries));
        index
            .batch(
                &mut fake,
                vec![UnitBatch {
                    unit: 0,
                    listings: change_listings,
                    cursor: None,
                }],
            )
            .expect("change batch");

        for lim in [1usize, 20] {
            let got = index
                .search()
                .query_work(&fake.store, "README.md", &[], lim, 1000, 0, false)
                .0;
            let want = oracle(&index, &fake, "README.md", lim, &[], 1000, 0, false);
            assert_eq!(
                got, want,
                "new folder `zz` must sort after `aa_*` at limit {lim}"
            );
            assert!(
                got.iter().all(|r| r.path.starts_with("C:\\aa_")),
                "none of `zz` should beat `aa_*` at limit {lim}"
            );
        }
    }

    /// A strict unit beside a walked/loose one, path ties between units, a folder mount, and a
    /// FAT unit with non-zero `time_bias`.
    #[test]
    fn two_volumes_tie_by_path() {
        let mut fake = Fake::new(111);
        let mut index = Index::open(
            &mut fake,
            1,
            // Unit 0 strict (`C:`), Unit 1 folder mount (`C:\Sub`, strict), Unit 2 loose (`e:\`
            // lowercase spelling vs mount `E:`, plus FAT bias +3600).
            simple_scope(&["C:\\", "C:\\Sub", "e:\\"]),
            Bounds::FULL,
            vec![
                meta(0, "C:", 1, 0),
                meta(1, "C:\\Sub", 1, 0),
                meta(2, "E:", 1, 3600),
            ],
        )
        .expect("open");

        index
            .batch(
                &mut fake,
                vec![
                    UnitBatch {
                        unit: 0,
                        listings: vec![listed(
                            1,
                            0,
                            "",
                            "",
                            vec![file("same.txt", 1, 5000), file("tie.md", 1, 5000)],
                        )],
                        cursor: None,
                    },
                    UnitBatch {
                        unit: 1,
                        listings: vec![listed(
                            1,
                            0,
                            "",
                            "",
                            vec![file("same.txt", 1, 5000), file("tie.md", 1, 5000)],
                        )],
                        cursor: None,
                    },
                    UnitBatch {
                        unit: 2,
                        listings: vec![listed(
                            1,
                            0,
                            "",
                            "",
                            vec![
                                // raw = 1400 + bias 3600 = 5000 UTC (exact time tie!)
                                file("same.txt", 1, 1400),
                                file("tie.md", 1, 1400),
                            ],
                        )],
                        cursor: None,
                    },
                ],
            )
            .expect("batch");
        rebuild_all(&mut index, &mut fake);
        assert_strict(&index, 0);
        assert_strict(&index, 1);
        let mapped = index
            .shared()
            .read()
            .unwrap()
            .mapped
            .clone()
            .expect("mapped");
        assert!(
            !mapped
                .units
                .iter()
                .find(|u| u.unit == 2)
                .expect("u2")
                .strict,
            "unit 2 with lowercase spelling must be loose/walked"
        );

        for (q, lim) in [("same", 1), ("same", 3), ("ext:txt", 2), ("ext:md", 3)] {
            let got = index
                .search()
                .query_work(&fake.store, q, &[], lim, 10_000, 0, false)
                .0;
            let want = oracle(&index, &fake, q, lim, &[], 10_000, 0, false);
            assert_eq!(
                got, want,
                "two_volumes_tie_by_path failed for {q:?} lim {lim}"
            );
        }
    }

    /// Section 6.9: a panic inside the judge clears `under`, blames NO unit, leaves `sick` empty,
    /// and returns empty.
    #[test]
    fn a_panic_in_the_judge_names_no_unit() {
        let mut fake = Fake::new(112);
        let mut index = Index::open(
            &mut fake,
            1,
            simple_scope(&["C:\\"]),
            Bounds::FULL,
            vec![meta(0, "C:", 1, 0)],
        )
        .expect("open");
        index
            .batch(
                &mut fake,
                vec![UnitBatch {
                    unit: 0,
                    listings: vec![listed(1, 0, "", "", vec![file("boom.txt", 1, 100)])],
                    cursor: None,
                }],
            )
            .expect("batch");
        rebuild_all(&mut index, &mut fake);
        assert_strict(&index, 0);

        let rows = index.search().query_with_judge(
            &fake.store,
            "boom",
            &[],
            10,
            1000,
            0,
            false,
            |_w, _name| panic!("simulated judge panic"),
        );
        assert!(rows.is_empty(), "judge panic must return empty rows");
        assert!(
            index.shared().read().unwrap().sick.is_empty(),
            "judge panic must name NO unit in shared.sick"
        );
        index.retry(&mut fake).expect("retry");
        assert_eq!(
            index.counts.quarantined, 0,
            "judge panic must quarantine 0 units"
        );
    }

    /// Section 6.9: a damaged byte in `terms.fst`, `post.bin`, or `pfx.bin` on unit 0 marks ONLY
    /// unit 0 sick, retries so unit 1 answers immediately, and withdraws unit 0 alone on `retry`.
    #[test]
    fn a_bad_term_file_withdraws_its_unit_alone() {
        for bad_file in ["terms.fst", "post.bin", "pfx.bin"] {
            let mut fake = Fake::new(113);
            let mut index = Index::open(
                &mut fake,
                1,
                simple_scope(&["C:\\", "D:\\"]),
                Bounds::FULL,
                vec![meta(0, "C:", 1, 0), meta(1, "D:", 1, 0)],
            )
            .expect("open");
            index
                .batch(
                    &mut fake,
                    vec![
                        UnitBatch {
                            unit: 0,
                            listings: vec![listed(
                                1,
                                0,
                                "",
                                "",
                                vec![file("alpha.txt", 1, 100), file("beta.txt", 1, 200)],
                            )],
                            cursor: None,
                        },
                        UnitBatch {
                            unit: 1,
                            listings: vec![listed(
                                1,
                                0,
                                "",
                                "",
                                vec![file("alpha.txt", 1, 100), file("gamma.txt", 1, 200)],
                            )],
                            cursor: None,
                        },
                    ],
                )
                .expect("batch");
            rebuild_all(&mut index, &mut fake);
            let (n0, _, _) = index.pair(0).expect("pair 0");

            // Corrupt unit 0's `bad_file` in place inside the fake store!
            let path = base::file_name(0, n0, bad_file);
            let len = fake.store.read(&path).expect("read").len();
            let junk = vec![0xFFu8; len.max(16)];
            fake.store.write(&path, 0, &junk).expect("corrupt");

            // Query: for `pfx.bin`, a 1-letter query `a` reads `pfx.bin`; for `terms.fst` and
            // `post.bin`, `alpha` reads both!
            let q = if bad_file == "pfx.bin" { "a" } else { "alpha" };
            let got = index
                .search()
                .query(&fake.store, q, &[], 20, 1000, 0, false);
            assert!(
                !got.is_empty() && got.iter().all(|r| r.unit == 1),
                "{bad_file}: unit 1 must still answer while unit 0 is corrupt: {got:?}"
            );
            index.retry(&mut fake).expect("heal");
            assert_eq!(
                index.counts.quarantined, 1,
                "{bad_file}: only unit 0 withdrawn"
            );
            assert_eq!(index.take_withdrawn(), vec![0], "{bad_file}: withdrawn=[0]");
        }
    }

    /// Section 6.7: a stopped query returns `Err(Stopped)` and caches nothing; the next query
    /// returns the exact full answer.
    #[test]
    fn a_stopped_query_keeps_nothing() {
        let mut fake = Fake::new(114);
        let bounds = Bounds {
            search: SearchBounds {
                every: 1,
                ..SearchBounds::FULL
            },
            ..Bounds::FULL
        };
        let mut index = Index::open(
            &mut fake,
            1,
            simple_scope(&["C:\\"]),
            bounds,
            vec![meta(0, "C:", 1, 0)],
        )
        .expect("open");
        let entries: Vec<Entry> = (0..50u32)
            .map(|i| file(&format!("doc_{i:02}.txt"), 1, 100 + i))
            .collect();
        index
            .batch(
                &mut fake,
                vec![UnitBatch {
                    unit: 0,
                    listings: vec![listed(1, 0, "", "", entries)],
                    cursor: None,
                }],
            )
            .expect("batch");
        rebuild_all(&mut index, &mut fake);

        // Stop on the 1st, 2nd, 5th check across one-word and operator queries.
        for q in ["doc", "ext:txt", "size:>0kb"] {
            for stop_at in [0u32, 1, 5] {
                let mut calls = 0u32;
                let res = index.search().query_with_stop(
                    &fake.store,
                    q,
                    &[],
                    20,
                    1000,
                    0,
                    false,
                    &mut || {
                        let stop = calls >= stop_at;
                        calls += 1;
                        stop
                    },
                );
                assert_eq!(
                    res,
                    Err(Stopped),
                    "{q:?} stop_at={stop_at} must return Stopped"
                );
            }
            // Next unstopped query must NOT return an empty cached result!
            let got = index
                .search()
                .query(&fake.store, q, &[], 20, 1000, 0, false);
            let want = oracle(&index, &fake, q, 20, &[], 1000, 0, false);
            assert_eq!(
                got, want,
                "next answer after stop must equal model for {q:?}"
            );
            assert_eq!(got.len(), 20);
        }
    }

    /// Section 6.7: the answer cache stores at the asked limit; a narrower ask reuses it, a wider
    /// ask re-queries.
    #[test]
    fn a_wider_ask_asks_again() {
        let mut fake = Fake::new(115);
        let mut index = Index::open(
            &mut fake,
            1,
            simple_scope(&["C:\\"]),
            Bounds::FULL,
            vec![meta(0, "C:", 1, 0)],
        )
        .expect("open");
        let entries: Vec<Entry> = (0..30u32)
            .map(|i| file(&format!("note_{i:02}.md"), 1, 100 + i))
            .collect();
        index
            .batch(
                &mut fake,
                vec![UnitBatch {
                    unit: 0,
                    listings: vec![listed(1, 0, "", "", entries)],
                    cursor: None,
                }],
            )
            .expect("batch");
        rebuild_all(&mut index, &mut fake);

        let r5 = index
            .search()
            .query(&fake.store, "note", &[], 5, 1000, 0, false);
        assert_eq!(r5.len(), 5);
        let r3 = index
            .search()
            .query(&fake.store, "note", &[], 3, 1000, 0, false);
        assert_eq!(r3, r5[..3]);
        // Wider ask at 20 MUST re-query and return 20 rows, NOT the cached 5!
        let r20 = index
            .search()
            .query(&fake.store, "note", &[], 20, 1000, 0, false);
        let want20 = oracle(&index, &fake, "note", 20, &[], 1000, 0, false);
        assert_eq!(r20, want20);
        assert_eq!(r20.len(), 20);
    }

    /// Section 3.4: 8-entry world (5 named `re...`, query `re` reads `5 + 5 = 10`) and 50-entry
    /// world (20 `.txt` files, query `txt`) both satisfy 3.4's exact `Work` read bound.
    #[test]
    fn no_query_reads_more() {
        // 8-entry world: 5 named `re...` + 3 others.
        let mut fake = Fake::new(116);
        let mut index = Index::open(
            &mut fake,
            1,
            simple_scope(&["C:\\"]),
            Bounds::FULL,
            vec![meta(0, "C:", 1, 0)],
        )
        .expect("open");
        let entries8 = vec![
            file("re_a", 1, 10),
            file("re_b", 1, 20),
            file("re_c", 1, 30),
            file("re_d", 1, 40),
            file("re_f", 1, 50),
            file("xx1", 1, 60),
            file("xx2", 1, 70),
            file("xx3", 1, 80),
        ];
        index
            .batch(
                &mut fake,
                vec![UnitBatch {
                    unit: 0,
                    listings: vec![listed(1, 0, "", "", entries8)],
                    cursor: None,
                }],
            )
            .expect("batch 8");
        rebuild_all(&mut index, &mut fake);
        let (got8, work8) = index
            .search()
            .query_work(&fake.store, "re", &[], 20, 1000, 0, false);
        assert_eq!(got8.len(), 5);
        assert!(
            work8.base_read <= 10,
            "8-entry world `re` must read <= 10 (5 s + 5 p), read {}",
            work8.base_read
        );

        // 50-entry world: 20 `.txt` files + 30 others.
        let mut fake2 = Fake::new(117);
        let mut index2 = Index::open(
            &mut fake2,
            1,
            simple_scope(&["C:\\"]),
            Bounds::FULL,
            vec![meta(0, "C:", 1, 0)],
        )
        .expect("open");
        let mut entries50 = Vec::new();
        for i in 0..20u32 {
            entries50.push(file(&format!("doc_{i:02}.txt"), 1, 10 + i));
        }
        for i in 0..30u32 {
            entries50.push(file(&format!("other_{i:02}.bin"), 1, 100 + i));
        }
        index2
            .batch(
                &mut fake2,
                vec![UnitBatch {
                    unit: 0,
                    listings: vec![listed(1, 0, "", "", entries50)],
                    cursor: None,
                }],
            )
            .expect("batch 50");
        rebuild_all(&mut index2, &mut fake2);
        let (got50, work50) =
            index2
                .search()
                .query_work(&fake2.store, "txt", &[], 20, 1000, 0, false);
        let want50 = oracle(&index2, &fake2, "txt", 20, &[], 1000, 0, false);
        assert_eq!(got50, want50);
        assert_eq!(work50.seeds, 20);
        // Also ensure ForceRoute::Pass and ForceRoute::Routes produce exact same rows.
        for force in [ForceRoute::Pass, ForceRoute::Routes] {
            index2.shared().write().unwrap().search_bounds.force = force;
            let got_f = index2
                .search()
                .query_work(&fake2.store, "txt", &[], 20, 1000, 0, false)
                .0;
            assert_eq!(got_f, want50, "force={force:?}");
        }
    }
}

// =========================================================================
// H2 tests: several words (SECTION-F13B 2.1, 2.2, 2.3, 3.4, 6.1, 10)
// =========================================================================
mod h2 {
    use flashrail_index::engine::index::{
        Bounds, ForceRoute, Index, Listed, Scope, SearchBounds, UnitBatch, UnitMeta,
    };
    use flashrail_index::engine::publish::Row;
    use flashrail_index::engine::records::{Entry, Header as RecHeader, Kind, Outcome};
    use flashrail_index::engine::search::several::spread_folder_bits;
    use flashrail_index::platform::fake::Fake;
    use flashrail_match::matcher::path_tail;

    pub(super) fn file(name: &str, kib: u32, time: u32) -> Entry {
        Entry {
            name: name.as_bytes().to_vec(),
            kind: Kind::File,
            hidden: false,
            kib,
            time,
            key: 0,
        }
    }

    pub(super) fn dir(name: &str, key: u64, time: u32) -> Entry {
        Entry {
            name: name.as_bytes().to_vec(),
            kind: Kind::Folder,
            hidden: false,
            kib: 0,
            time,
            key,
        }
    }

    pub(super) fn listed(
        key: u64,
        parent: u64,
        name: &str,
        path: &str,
        mut entries: Vec<Entry>,
    ) -> Listed {
        entries.sort_by(|a, b| a.name.cmp(&b.name));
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

    pub(super) fn rebuild_all(index: &mut Index, fake: &mut Fake) {
        for _ in 0..index.units().len() {
            index.start(true);
            let mut guard = 0;
            while !index.settled() {
                assert!(guard < 400);
                index.step(fake).expect("step");
                guard += 1;
            }
        }
    }

    pub(super) fn oracle(
        index: &Index,
        fake: &Fake,
        query: &str,
        limit: usize,
        only_in: &[String],
        now: u32,
        bucket: bool,
    ) -> Vec<Row> {
        let rows = index.search().rows(&fake.store).expect("rows");
        crate::common::answer(&rows, query, limit, only_in, now, 0, bucket)
    }

    /// SECTION-F13B 10: two classes, a tail in a root's own path (folder mount), a drive mount,
    /// a word twice (`0 0`), odd whitespace, `rock n roll`, `foo bar` on `bar\'foo`, nine words
    /// (> 8 bit sets), capped word (`folder_terms: 2`), and joining-mark words (`a .` on `a\-`
    /// and `-\a`).
    #[test]
    fn several_words_by_hand() {
        let mut fake = Fake::new(201);
        let scope = Scope {
            roots: vec!["C:\\".into(), "D:\\RootWork\\ProjLeaf".into()],
            implicit: vec![],
            excluded: vec![],
            drop_system: false,
            noise_version: 1,
            defaults_version: 1,
        };
        let mut index = Index::open(
            &mut fake,
            1,
            scope,
            Bounds::FULL,
            vec![
                UnitMeta {
                    id: 0,
                    mount: "C:".into(),
                    root: 1,
                    present: true,
                    time_bias: 0,
                },
                UnitMeta {
                    id: 1,
                    mount: "D:\\RootWork\\ProjLeaf".into(),
                    root: 1,
                    present: true,
                    time_bias: 0,
                },
            ],
        )
        .expect("open");

        index
            .batch(
                &mut fake,
                vec![
                    UnitBatch {
                        unit: 0,
                        listings: vec![
                            listed(
                                1,
                                0,
                                "",
                                "",
                                vec![
                                    dir("bar", 2, 100),
                                    dir("a", 3, 100),
                                    dir("-", 4, 100),
                                    dir("alpha", 5, 100),
                                    dir("k1", 10, 100),
                                    dir("k2", 11, 100),
                                    dir("k3", 12, 100),
                                    dir("k4", 13, 100),
                                    dir("k5", 14, 100),
                                    dir("k6", 15, 100),
                                    dir("k7", 16, 100),
                                    dir("k8", 17, 100),
                                    dir("k9", 18, 100),
                                    file("Rock 'n' Roll", 1, 100),
                                    file("0", 1, 100),
                                    file("0 0", 1, 100),
                                    file("alpha_beta_gamma.rs", 1, 100),
                                    file("ab_cd.txt", 1, 100),
                                ],
                            ),
                            listed(2, 1, "bar", "bar", vec![file("'foo", 1, 100)]),
                            listed(3, 1, "a", "a", vec![file("-", 1, 100)]),
                            listed(4, 1, "-", "-", vec![file("a", 1, 100)]),
                            listed(
                                5,
                                1,
                                "alpha",
                                "alpha",
                                vec![
                                    file("beta_item.txt", 1, 100),
                                    file("b_i_x.txt", 1, 100),
                                    file("bxxxe.txt", 1, 100),
                                ],
                            ),
                            listed(
                                10,
                                1,
                                "k1",
                                "k1",
                                vec![file("k2_k3_k4_k5_k6_k7_k8_k9.txt", 1, 100)],
                            ),
                            listed(11, 1, "k2", "k2", vec![file("x.txt", 1, 100)]),
                            listed(12, 1, "k3", "k3", vec![file("x.txt", 1, 100)]),
                            listed(13, 1, "k4", "k4", vec![file("x.txt", 1, 100)]),
                            listed(14, 1, "k5", "k5", vec![file("x.txt", 1, 100)]),
                            listed(15, 1, "k6", "k6", vec![file("x.txt", 1, 100)]),
                            listed(16, 1, "k7", "k7", vec![file("x.txt", 1, 100)]),
                            listed(17, 1, "k8", "k8", vec![file("x.txt", 1, 100)]),
                            listed(18, 1, "k9", "k9", vec![file("x.txt", 1, 100)]),
                        ],
                        cursor: None,
                    },
                    UnitBatch {
                        unit: 1,
                        listings: vec![
                            listed(
                                1,
                                0,
                                "",
                                "",
                                vec![dir("child", 2, 100), file("direct.rs", 1, 100)],
                            ),
                            listed(2, 1, "child", "child", vec![file("nested.rs", 1, 100)]),
                        ],
                        cursor: None,
                    },
                ],
            )
            .expect("batch");
        rebuild_all(&mut index, &mut fake);

        let queries = [
            "alpha beta",
            "alpha bi",
            "alpha be",
            "rootwork direct",
            "projleaf direct",
            "projleaf nested",
            "rootwork nested",
            "0 0",
            "  alpha   beta  ",
            "rock n roll",
            "foo bar",
            "a .",
            "k x",
            "k1 k2 k3 k4 k5 k6 k7 k8 k9",
        ];

        for mode in [
            SearchBounds::FULL,
            SearchBounds {
                force: ForceRoute::Routes,
                ..SearchBounds::FULL
            },
            SearchBounds {
                force: ForceRoute::Pass,
                ..SearchBounds::FULL
            },
            // Cap 2: forces capped words (`folder_terms: 2`, `bit_sets: 2`) -> capped words must
            // stay in `open_mask` (NEVER treated as clear and NEVER driving!).
            SearchBounds {
                folder_terms: 2,
                bit_sets: 2,
                route_share: 2,
                ..SearchBounds::FULL
            },
        ] {
            index.shared().write().unwrap().search_bounds = mode;
            for q in queries {
                for bucket in [false, true] {
                    let got = index
                        .search()
                        .query_work(&fake.store, q, &[], 50, 1000, 0, bucket)
                        .0;
                    let want = oracle(&index, &fake, q, 50, &[], 1000, bucket);
                    assert_eq!(got, want, "mode={mode:?} q={q:?} bucket={bucket}");
                }
            }
        }

        // Verify hand expectations explicitly!
        index.shared().write().unwrap().search_bounds = SearchBounds::FULL;
        let rock = index
            .search()
            .query_work(&fake.store, "rock n roll", &[], 20, 1000, 0, false)
            .0;
        assert_eq!(
            rock.iter().map(|r| r.name()).collect::<Vec<_>>(),
            vec!["Rock 'n' Roll"]
        );

        let foobar = index
            .search()
            .query_work(&fake.store, "foo bar", &[], 20, 1000, 0, false)
            .0;
        assert_eq!(
            foobar.iter().map(|r| r.path.as_str()).collect::<Vec<_>>(),
            vec!["C:\\bar\\'foo"]
        );

        let marks = index
            .search()
            .query_work(&fake.store, "a .", &[], 20, 1000, 0, false)
            .0;
        assert_eq!(
            marks.len(),
            2,
            "`a .` must find both `C:\\a\\-` and `C:\\-\\a`"
        );

        let root_direct = index
            .search()
            .query_work(&fake.store, "rootwork direct", &[], 20, 1000, 0, false)
            .0;
        assert_eq!(
            root_direct.len(),
            1,
            "2nd-to-last mount component matches direct child"
        );

        let proj_nested = index
            .search()
            .query_work(&fake.store, "projleaf nested", &[], 20, 1000, 0, false)
            .0;
        assert_eq!(
            proj_nested.len(),
            1,
            "last mount component spreads to child folder"
        );

        let root_nested = index
            .search()
            .query_work(&fake.store, "rootwork nested", &[], 20, 1000, 0, false)
            .0;
        assert!(
            root_nested.is_empty(),
            "2nd-to-last mount component does NOT reach grandchild"
        );

        let nine = index
            .search()
            .query_work(
                &fake.store,
                "k1 k2 k3 k4 k5 k6 k7 k8 k9",
                &[],
                20,
                1000,
                0,
                false,
            )
            .0;
        assert_eq!(
            nine.len(),
            1,
            "nine-word query past 8 bit sets must still find match"
        );
    }

    /// SECTION-F13B 10: `spread_folder_bits` reaches exactly 2 levels (own folder + direct child
    /// folder) and NEVER cascades to grandchild folders, verified against `path_tail`.
    #[test]
    fn tail_bits_reach_two_levels() {
        let mut fake = Fake::new(202);
        let scope = Scope {
            roots: vec!["C:\\".into()],
            implicit: vec![],
            excluded: vec![],
            drop_system: false,
            noise_version: 1,
            defaults_version: 1,
        };
        let mut index = Index::open(
            &mut fake,
            1,
            scope,
            Bounds::FULL,
            vec![UnitMeta {
                id: 0,
                mount: "C:".into(),
                root: 1,
                present: true,
                time_bias: 0,
            }],
        )
        .expect("open");

        // Chain: C:\target -> child -> grand -> great (depths 1, 2, 3, 4).
        index
            .batch(
                &mut fake,
                vec![UnitBatch {
                    unit: 0,
                    listings: vec![
                        listed(1, 0, "", "", vec![dir("target", 2, 100)]),
                        listed(
                            2,
                            1,
                            "target",
                            "target",
                            vec![dir("child", 3, 100), file("f1.txt", 1, 100)],
                        ),
                        listed(
                            3,
                            2,
                            "child",
                            "target\\child",
                            vec![dir("grand", 4, 100), file("f2.txt", 1, 100)],
                        ),
                        listed(
                            4,
                            3,
                            "grand",
                            "target\\child\\grand",
                            vec![dir("great", 5, 100), file("f3.txt", 1, 100)],
                        ),
                        listed(
                            5,
                            4,
                            "great",
                            "target\\child\\grand\\great",
                            vec![file("f4.txt", 1, 100)],
                        ),
                    ],
                    cursor: None,
                }],
            )
            .expect("batch");
        rebuild_all(&mut index, &mut fake);

        let mapped = index
            .shared()
            .read()
            .unwrap()
            .mapped
            .clone()
            .expect("mapped");
        let base = mapped.units[0].base.view(&fake.store).expect("view");
        let target_ord = base.ordinal(2).expect("target");
        let mut bits = vec![0u64; (base.folders() as usize).div_ceil(64).max(1)];
        bits[(target_ord as usize) >> 6] |= 1u64 << (target_ord & 63);
        spread_folder_bits(&base, &mut bits);

        for (key, sample_path) in [
            (2u64, "C:\\target\\f1.txt"),
            (3, "C:\\target\\child\\f2.txt"),
            (4, "C:\\target\\child\\grand\\f3.txt"),
            (5, "C:\\target\\child\\grand\\great\\f4.txt"),
        ] {
            let ord = base.ordinal(key).expect("ord");
            let got_bit = (bits[(ord as usize) >> 6] >> (ord & 63)) & 1 != 0;
            let want_bit = path_tail(sample_path).contains(&"target");
            assert_eq!(
                got_bit, want_bit,
                "folder key {key} ({sample_path}): bit={got_bit} vs path_tail={want_bit}"
            );
        }
    }

    /// SECTION-F13B 10: M6 for several dense words (`0 r`): pass stops early when `ext_open` is
    /// false and stays open to find preferred extensions when `ext_open` is true.
    #[test]
    fn several_dense_words_stop() {
        let mut fake = Fake::new(203);
        let bounds = Bounds {
            search: SearchBounds {
                dense: 20,
                seed_cap: 15,
                route_share: 8,
                ..SearchBounds::FULL
            },
            ..Bounds::FULL
        };
        let scope = Scope {
            roots: vec!["C:\\".into()],
            implicit: vec![],
            excluded: vec![],
            drop_system: false,
            noise_version: 1,
            defaults_version: 1,
        };
        let mut index = Index::open(
            &mut fake,
            1,
            scope,
            bounds,
            vec![UnitMeta {
                id: 0,
                mount: "C:".into(),
                root: 1,
                present: true,
                time_bias: 0,
            }],
        )
        .expect("open");

        let mut entries = Vec::new();
        for i in 0..30u32 {
            entries.push(file(&format!("0_r{i:02}"), 1, 100 + i));
        }
        for i in 0..300u32 {
            entries.push(file(&format!("0_report_long_{i:03}.dat"), 1, 200 + i));
        }
        // Also 25 `.q` files (> seed_cap 15) so `0 q` has `ext_open == true`!
        for i in 0..30u32 {
            entries.push(file(&format!("0_q{i:02}"), 1, 300 + i));
        }
        for i in 0..25u32 {
            entries.push(file(&format!("0_very_long_preferred_{i:02}.q"), 1, 400 + i));
        }
        index
            .batch(
                &mut fake,
                vec![UnitBatch {
                    unit: 0,
                    listings: vec![listed(1, 0, "", "", entries)],
                    cursor: None,
                }],
            )
            .expect("batch");
        rebuild_all(&mut index, &mut fake);

        // `0 r`: `ext_open == false` -> pass stops early after finding 20 short `0_rXX`!
        let (got_r, work_r) =
            index
                .search()
                .query_work(&fake.store, "0 r", &[], 20, 1000, 0, false);
        let want_r = oracle(&index, &fake, "0 r", 20, &[], 1000, false);
        assert_eq!(got_r, want_r);
        assert!(
            work_r.pass_entries < 120,
            "`0 r` with ext_open=false must stop early in pass, read {}",
            work_r.pass_entries
        );

        // `0 q`: `ext_open == true` (> 15 `.q` files) -> pass MUST reach the longer `.q` files!
        let (got_q, _) = index
            .search()
            .query_work(&fake.store, "0 q", &[], 20, 1000, 0, false);
        let want_q = oracle(&index, &fake, "0 q", 20, &[], 1000, false);
        assert_eq!(got_q, want_q);
        assert!(
            got_q.iter().all(|r| r.name().ends_with(".q")),
            "`0 q` with ext_open=true must prefer `.q` files"
        );
    }
}

/// H3 (`path:` alone, `path:` + operator, two `path:`, `word path:x`, lazy marks).
mod h3 {
    use super::h2::{dir, file, listed, oracle, rebuild_all};
    use flashrail_index::engine::index::{
        Bounds, ForceRoute, Index, Scope, SearchBounds, UnitBatch, UnitMeta,
    };
    use flashrail_index::platform::fake::Fake;

    /// SECTION-F13B 10: `path:` by hand covering separator/none, root path, multi-component mount,
    /// non-ASCII, two `path:` fragments, overflow past `bit_sets`, `path:` + `.ext`/`kind:`/`dm:`/
    /// `size:`/`only_in`, `word path:x` with two siblings under a marked grandparent, multi-word +
    /// `path:`, and change-list entries in slot order.
    #[test]
    fn path_by_hand() {
        let mut fake = Fake::new(301);
        let scope = Scope {
            roots: vec!["C:\\".into(), "D:\\Work\\Proj".into()],
            implicit: vec![],
            excluded: vec![],
            drop_system: false,
            noise_version: 1,
            defaults_version: 1,
        };
        let mut index = Index::open(
            &mut fake,
            1,
            scope,
            Bounds::FULL,
            vec![
                UnitMeta {
                    id: 0,
                    mount: "C:".into(),
                    root: 1,
                    present: true,
                    time_bias: 0,
                },
                UnitMeta {
                    id: 1,
                    mount: "D:\\Work\\Proj".into(),
                    root: 1,
                    present: true,
                    time_bias: 0,
                },
            ],
        )
        .expect("open");

        index
            .batch(
                &mut fake,
                vec![
                    UnitBatch {
                        unit: 0,
                        listings: vec![
                            listed(
                                1,
                                0,
                                "",
                                "",
                                vec![
                                    dir("docs", 2, 100),
                                    dir("mark", 3, 100),
                                    dir("Café", 4, 100),
                                    dir("Straße", 5, 100),
                                    dir("a1", 6, 100),
                                    file("root_docs_note.txt", 10, 500),
                                    file("top.png", 500, 900),
                                ],
                            ),
                            listed(
                                2,
                                1,
                                "docs",
                                "docs",
                                vec![
                                    dir("sub", 20, 100),
                                    file("guide.md", 2, 800),
                                    file("photo.jpg", 2048, 200),
                                ],
                            ),
                            listed(
                                20,
                                2,
                                "sub",
                                "docs\\sub",
                                vec![file("alpha.rs", 8, 950), file("beta.txt", 4, 960)],
                            ),
                            listed(3, 1, "mark", "mark", vec![dir("grandchild", 30, 100)]),
                            listed(
                                30,
                                3,
                                "grandchild",
                                "mark\\grandchild",
                                vec![
                                    file("sib_one_target.rs", 5, 700),
                                    file("sib_two_target.rs", 6, 710),
                                ],
                            ),
                            listed(4, 1, "Café", "Café", vec![file("menu.txt", 1, 600)]),
                            listed(5, 1, "Straße", "Straße", vec![file("karte.pdf", 3, 610)]),
                            listed(6, 1, "a1", "a1", vec![dir("b2", 60, 100)]),
                            listed(60, 6, "b2", "a1\\b2", vec![dir("c3", 61, 100)]),
                            listed(61, 60, "c3", "a1\\b2\\c3", vec![file("d4_e5.txt", 1, 620)]),
                        ],
                        cursor: None,
                    },
                    UnitBatch {
                        unit: 1,
                        listings: vec![
                            listed(
                                1,
                                0,
                                "",
                                "",
                                vec![dir("src", 2, 100), file("proj_readme.md", 2, 920)],
                            ),
                            listed(2, 1, "src", "src", vec![file("lib.rs", 12, 980)]),
                        ],
                        cursor: None,
                    },
                ],
            )
            .expect("base batch");
        rebuild_all(&mut index, &mut fake);

        // Add live change-list entries across both units (in slot order) to test base + list merge.
        index
            .batch(
                &mut fake,
                vec![
                    UnitBatch {
                        unit: 0,
                        listings: vec![listed(
                            20,
                            2,
                            "sub",
                            "docs\\sub",
                            vec![
                                file("alpha.rs", 8, 950),
                                file("beta.txt", 4, 960),
                                file("gamma_new.jpg", 3000, 990),
                            ],
                        )],
                        cursor: None,
                    },
                    UnitBatch {
                        unit: 1,
                        listings: vec![listed(
                            2,
                            1,
                            "src",
                            "src",
                            vec![file("lib.rs", 12, 980), file("main_new.rs", 20, 995)],
                        )],
                        cursor: None,
                    },
                ],
            )
            .expect("change batch");

        let only_docs = vec!["C:\\docs".to_string()];
        let cases: &[(&str, &[String])] = &[
            // No separator & with separator (including root, mount, trailing `\`, leading `\`).
            ("path:docs", &[]),
            ("path:docs\\", &[]),
            ("path:docs\\sub", &[]),
            ("path:\\sub", &[]),
            ("path:c:", &[]),
            ("path:c:\\", &[]),
            ("path:work", &[]),
            ("path:work\\proj", &[]),
            ("path:work\\proj\\src", &[]),
            ("path:proj\\src\\main", &[]),
            ("path:nonexistent_xyz", &[]),
            // Non-ASCII fragments.
            ("path:café", &[]),
            ("path:straße", &[]),
            ("path:café\\menu", &[]),
            // Two `path:` fragments and overflow (5 fragments > bit_sets=2).
            ("path:docs path:sub", &[]),
            ("path:docs\\sub path:alpha", &[]),
            ("path:a1 path:b2 path:c3 path:d4 path:e5", &[]),
            ("path:a1\\b2 path:b2\\c3 path:c3\\d4", &[]),
            // `path:` + operators (`.ext`, `kind:`, `dm:`, `size:`, `only_in`).
            ("path:docs .rs", &[]),
            ("path:docs kind:image", &[]),
            ("path:docs kind:folder", &[]),
            ("path:docs dm:1h", &[]),
            ("path:docs size:>1mb", &[]),
            ("path:sub", &only_docs),
            ("path:sub .jpg", &only_docs),
            // `word path:x`: two siblings under a marked grandparent, plus multi-word + `path:`.
            ("target path:mark", &[]),
            ("sib target path:mark", &[]),
            ("sib target path:mark\\grandchild", &[]),
            ("d4 path:a1 path:b2 path:c3 path:e5", &[]),
            ("lib path:work\\proj", &[]),
        ];

        for mode in [
            SearchBounds::FULL,
            SearchBounds {
                force: ForceRoute::Routes,
                ..SearchBounds::FULL
            },
            SearchBounds {
                force: ForceRoute::Pass,
                ..SearchBounds::FULL
            },
            SearchBounds {
                bit_sets: 2,
                route_share: 2,
                ..SearchBounds::FULL
            },
        ] {
            index.shared().write().unwrap().search_bounds = mode;
            for &(q, oi) in cases {
                for bucket in [false, true] {
                    let got = index
                        .search()
                        .query_work(&fake.store, q, oi, 50, 1000, 0, bucket)
                        .0;
                    let want = oracle(&index, &fake, q, 50, oi, 1000, bucket);
                    assert_eq!(got, want, "mode={mode:?} q={q:?} oi={oi:?} bucket={bucket}");
                }
            }
        }

        // Verify key hand results explicitly.
        index.shared().write().unwrap().search_bounds = SearchBounds::FULL;
        let docs_slash = index
            .search()
            .query_work(&fake.store, "path:docs\\", &[], 50, 1000, 0, false)
            .0;
        assert!(
            docs_slash.iter().all(|r| r.path != "C:\\docs"),
            "`path:docs\\` must not match C:\\docs itself"
        );
        assert!(
            docs_slash
                .iter()
                .any(|r| r.path == "C:\\docs\\sub\\gamma_new.jpg"),
            "`path:docs\\` must include change-list entry in C:\\docs\\sub"
        );
        let sibs = index
            .search()
            .query_work(&fake.store, "target path:mark", &[], 50, 1000, 0, false)
            .0;
        assert_eq!(
            sibs.iter().map(|r| r.name()).collect::<Vec<_>>(),
            vec!["sib_one_target.rs", "sib_two_target.rs"],
            "two siblings under a marked grandparent must both answer"
        );
    }

    /// SECTION-F13B 3.3 & 10: `LazyPathPred` climbs lazily for sparse `word path:x` (< 25% of
    /// folders visited) and switches to the sequential pass once known folders pass 25% (never
    /// visiting any folder more than once).
    #[test]
    fn path_lazy_marks_switch_at_quarter() {
        let mut fake = Fake::new(302);
        let scope = Scope {
            roots: vec!["C:\\".into()],
            implicit: vec![],
            excluded: vec![],
            drop_system: false,
            noise_version: 1,
            defaults_version: 1,
        };
        let mut index = Index::open(
            &mut fake,
            1,
            scope,
            Bounds::FULL,
            vec![UnitMeta {
                id: 0,
                mount: "C:".into(),
                root: 1,
                present: true,
                time_bias: 0,
            }],
        )
        .expect("open");

        let mut root_kids = Vec::new();
        let mut listings = Vec::new();
        for d in 0..40u32 {
            let key = 10 + u64::from(d);
            let dname = if d % 2 == 0 {
                format!("even_{d:02}")
            } else {
                format!("odd_{d:02}")
            };
            root_kids.push(dir(&dname, key, 100));
            let mut files = vec![file(&format!("common_item_{d:02}.txt"), 1, 200)];
            if d == 4 {
                files.push(file("rareneedle.txt", 1, 300));
            }
            listings.push(listed(key, 1, &dname, &dname, files));
        }
        listings.insert(0, listed(1, 0, "", "", root_kids));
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
        rebuild_all(&mut index, &mut fake);

        // Sparse `word path:x`: hits 1 folder out of 41 -> lazy climb visits only 2 folders!
        let (got_sparse, work_sparse) =
            index
                .search()
                .query_work(&fake.store, "rareneedle path:even", &[], 20, 1000, 0, false);
        assert_eq!(got_sparse.len(), 1);
        assert!(
            work_sparse.folders <= 4,
            "sparse `word path:x` should climb lazily (<= 4 folders), visited {}",
            work_sparse.folders
        );

        // Broad `word path:x`: hits all 40 folders (> 25% of 41) -> switches to pass, visiting
        // each folder at most once (<= 41).
        let (got_broad, work_broad) =
            index
                .search()
                .query_work(&fake.store, "common path:even", &[], 50, 1000, 0, false);
        let want_broad = oracle(&index, &fake, "common path:even", 50, &[], 1000, false);
        assert_eq!(got_broad, want_broad);
        assert_eq!(got_broad.len(), 20);
        assert_eq!(
            work_broad.folders, 41,
            "broad `word path:x` must finish the remaining folders once past 25% (exact 41 visits)"
        );
    }
}

/// H4 (loose order: `loose.rs`, retiring walk as a route, SECTION-F13B 6.6 & 10).
mod h4 {
    use super::h2::{dir, file, listed, oracle, rebuild_all};
    use flashrail_index::engine::index::{
        Bounds, ForceRoute, Index, Scope, SearchBounds, UnitBatch, UnitMeta,
    };
    use flashrail_index::platform::fake::Fake;

    /// SECTION-F13B 10: loose order with two roots in two cases (one entry -> two rows), two roots
    /// with one spelling (one row), a root inside `Program Files` (base `demoted = true` becomes
    /// `demoted = false`), `drop_system` flipped, and a first root that stops answering.
    #[test]
    fn loose_order_equals_the_model() {
        let mut fake = Fake::new(401);
        let initial_scope = Scope {
            roots: vec!["C:\\".into()],
            implicit: vec![],
            excluded: vec![],
            drop_system: false,
            noise_version: 1,
            defaults_version: 1,
        };
        let mut index = Index::open(
            &mut fake,
            1,
            initial_scope,
            Bounds::FULL,
            vec![UnitMeta {
                id: 0,
                mount: "C:".into(),
                root: 1,
                present: true,
                time_bias: 0,
            }],
        )
        .expect("open");

        index
            .batch(
                &mut fake,
                vec![UnitBatch {
                    unit: 0,
                    listings: vec![
                        listed(
                            1,
                            0,
                            "",
                            "",
                            vec![
                                dir("Docs", 2, 100),
                                dir("Program Files", 3, 100),
                                file("root_file.txt", 4, 500),
                            ],
                        ),
                        listed(
                            2,
                            1,
                            "Docs",
                            "Docs",
                            vec![file("guide.md", 2, 800), file("alpha_report.txt", 12, 850)],
                        ),
                        listed(
                            3,
                            1,
                            "Program Files",
                            "Program Files",
                            vec![dir("App", 30, 100)],
                        ),
                        listed(
                            30,
                            3,
                            "App",
                            "Program Files\\App",
                            vec![file("a.exe", 50, 900), file("launcher.rs", 8, 950)],
                        ),
                    ],
                    cursor: None,
                }],
            )
            .expect("base batch");
        rebuild_all(&mut index, &mut fake);

        // Add a change entry in `Program Files\App` so base + change list both exercise loose order.
        index
            .batch(
                &mut fake,
                vec![UnitBatch {
                    unit: 0,
                    listings: vec![listed(
                        30,
                        3,
                        "App",
                        "Program Files\\App",
                        vec![
                            file("a.exe", 50, 900),
                            file("launcher.rs", 8, 950),
                            file("new_tool.txt", 6, 990),
                        ],
                    )],
                    cursor: None,
                }],
            )
            .expect("change batch");

        let only_app = vec!["c:\\program files\\app".to_string()];
        let queries: &[(&str, &[String])] = &[
            ("a", &[]),
            ("guide", &[]),
            ("launcher", &[]),
            ("docs guide", &[]),
            ("app launcher", &[]),
            (".txt", &[]),
            (".rs", &[]),
            ("kind:document", &[]),
            ("dm:1h", &[]),
            ("size:>10kb", &[]),
            ("path:docs", &[]),
            ("path:program files\\app", &[]),
            ("path:app .rs", &[]),
            ("path:program path:app", &[]),
            ("launcher path:app", &[]),
            ("a", &only_app),
            ("ext:txt", &only_app),
        ];

        // Case 1: Two roots in two cases (`C:\Docs` and `c:\docs`) + root inside `Program Files`
        // (without rebuilding base -> unit is LOOSE!).
        index
            .set_scope(
                &mut fake,
                Scope {
                    roots: vec![
                        "C:\\Docs".into(),
                        "c:\\docs".into(),
                        "C:\\Program Files\\App".into(),
                    ],
                    implicit: vec![],
                    excluded: vec![],
                    drop_system: false,
                    noise_version: 1,
                    defaults_version: 1,
                },
            )
            .expect("set_scope 1");
        assert!(
            !index
                .shared()
                .read()
                .unwrap()
                .mapped
                .as_ref()
                .expect("m")
                .units[0]
                .strict,
            "unit must be loose after scope change without rebuild"
        );

        // Verify two spellings produce two rows for `guide.md`, and `a.exe` under root
        // `C:\Program Files\App` is now NOT demoted despite base `demoted = true`!
        let two_spell = index
            .search()
            .query_work(&fake.store, "guide", &[], 20, 1000, 0, false)
            .0;
        assert_eq!(
            two_spell
                .iter()
                .map(|r| r.path.as_str())
                .collect::<Vec<_>>(),
            vec!["C:\\Docs\\guide.md", "c:\\docs\\guide.md"],
            "two roots in two cases must yield two rows"
        );
        let app_rows = index
            .search()
            .query_work(&fake.store, "a.exe", &[], 20, 1000, 0, false)
            .0;
        assert_eq!(app_rows.len(), 1);
        assert!(
            !app_rows[0].demoted,
            "a root inside Program Files must un-demote base-demoted entries"
        );

        for mode in [
            SearchBounds::FULL,
            SearchBounds {
                force: ForceRoute::Routes,
                ..SearchBounds::FULL
            },
            SearchBounds {
                force: ForceRoute::Pass,
                ..SearchBounds::FULL
            },
            SearchBounds {
                bit_sets: 2,
                route_share: 2,
                ..SearchBounds::FULL
            },
        ] {
            index.shared().write().unwrap().search_bounds = mode;
            for &(q, oi) in queries {
                for bucket in [false, true] {
                    for limit in [1usize, 3, 20] {
                        let got = index
                            .search()
                            .query_work(&fake.store, q, oi, limit, 1000, 0, bucket)
                            .0;
                        let want = oracle(&index, &fake, q, limit, oi, 1000, bucket);
                        assert_eq!(
                            got, want,
                            "case1 mode={mode:?} q={q:?} oi={oi:?} bucket={bucket} limit={limit}"
                        );
                    }
                }
            }
        }

        // Case 2: Two roots with ONE spelling (`C:\` and `C:\Docs`) + `drop_system = true` flipped!
        index
            .set_scope(
                &mut fake,
                Scope {
                    roots: vec![
                        "C:\\".into(),
                        "C:\\Docs".into(),
                        "C:\\Program Files\\App".into(),
                    ],
                    implicit: vec![],
                    excluded: vec![],
                    drop_system: true,
                    noise_version: 1,
                    defaults_version: 1,
                },
            )
            .expect("set_scope 2");
        index.shared().write().unwrap().search_bounds = SearchBounds::FULL;
        let one_spell = index
            .search()
            .query_work(&fake.store, "guide", &[], 20, 1000, 0, false)
            .0;
        assert_eq!(
            one_spell
                .iter()
                .map(|r| r.path.as_str())
                .collect::<Vec<_>>(),
            vec!["C:\\Docs\\guide.md"],
            "two roots with the same spelling must deduplicate to one row"
        );
        for &(q, oi) in queries {
            let got = index
                .search()
                .query_work(&fake.store, q, oi, 20, 1000, 0, false)
                .0;
            let want = oracle(&index, &fake, q, 20, oi, 1000, false);
            assert_eq!(got, want, "case2 q={q:?} oi={oi:?}");
        }

        // Case 3: First root (`C:\`) stops answering (excluded / replaced by `C:\NoSuchRoot`),
        // second root (`C:\Program Files\App`) answers!
        index
            .set_scope(
                &mut fake,
                Scope {
                    roots: vec!["C:\\NoSuchRoot".into(), "C:\\Program Files\\App".into()],
                    implicit: vec![],
                    excluded: vec![],
                    drop_system: false,
                    noise_version: 1,
                    defaults_version: 1,
                },
            )
            .expect("set_scope 3");
        for &(q, oi) in queries {
            let got = index
                .search()
                .query_work(&fake.store, q, oi, 20, 1000, 0, false)
                .0;
            let want = oracle(&index, &fake, q, 20, oi, 1000, false);
            assert_eq!(got, want, "case3 q={q:?} oi={oi:?}");
        }
    }

    /// Seed 54 regression: a depth-1 `SYSTEM` folder (`$Recycle.Bin`) built as `Kind::Chain`
    /// (not entered at build time) must still mark its non-root base descendants `F_DEMOTED = 1`,
    /// so when it later becomes `Kind::Folder` without changing `roots_hash` or `scope.digest`,
    /// strict search serves those base descendants with `demoted: true`.
    #[test]
    fn chain_system_folder_keeps_demotion_when_reopened() {
        let mut fake = Fake::new(154);
        let mut index = Index::open(
            &mut fake,
            1,
            Scope {
                // `Ghost` keeps `$Recycle.Bin` (`Kind::Chain`) and `R184` alive as a `Way` at
                // build time while `roots_hash` holds only `C:\` (exact Seed 54 shape).
                roots: vec!["C:\\".into(), "C:\\$Recycle.Bin\\R184\\Ghost".into()],
                implicit: vec![],
                excluded: vec![],
                drop_system: false,
                noise_version: 1,
                defaults_version: 1,
            },
            Bounds::FULL,
            vec![UnitMeta {
                id: 0,
                mount: "C:".into(),
                root: 1,
                present: true,
                time_bias: 0,
            }],
        )
        .expect("open");

        let mut chain_bin = dir("$Recycle.Bin", 2, 100);
        chain_bin.kind = flashrail_index::engine::records::Kind::Chain;
        index
            .batch(
                &mut fake,
                vec![UnitBatch {
                    unit: 0,
                    listings: vec![
                        listed(1, 0, "", "", vec![chain_bin, file("top.txt", 1, 100)]),
                        listed(
                            2,
                            1,
                            "$Recycle.Bin",
                            "$Recycle.Bin",
                            vec![dir("R184", 3, 100)],
                        ),
                        listed(
                            3,
                            2,
                            "R184",
                            "$Recycle.Bin\\R184",
                            vec![file("item.txt", 1, 100)],
                        ),
                    ],
                    cursor: None,
                }],
            )
            .expect("base batch");
        rebuild_all(&mut index, &mut fake);

        // Now `$Recycle.Bin` becomes `Kind::Folder` in folder 1, then `$Recycle.Bin` is re-listed
        // in the next batch with `R184` unchanged (no rebuild; `R184` and `item.txt` stay base
        // entries and `unit.strict` remains true).
        index
            .batch(
                &mut fake,
                vec![UnitBatch {
                    unit: 0,
                    listings: vec![listed(
                        1,
                        0,
                        "",
                        "",
                        vec![dir("$Recycle.Bin", 2, 200), file("top.txt", 1, 100)],
                    )],
                    cursor: None,
                }],
            )
            .expect("reopen bin in root");
        index
            .batch(
                &mut fake,
                vec![UnitBatch {
                    unit: 0,
                    listings: vec![
                        listed(
                            2,
                            1,
                            "$Recycle.Bin",
                            "$Recycle.Bin",
                            vec![dir("R184", 3, 100)],
                        ),
                        listed(
                            3,
                            2,
                            "R184",
                            "$Recycle.Bin\\R184",
                            vec![file("item.txt", 1, 100)],
                        ),
                    ],
                    cursor: None,
                }],
            )
            .expect("relist bin and R184");
        assert!(
            index
                .shared()
                .read()
                .unwrap()
                .mapped
                .as_ref()
                .expect("m")
                .units[0]
                .strict,
            "unit must remain strict when only `$Recycle.Bin`'s kind changes in the list"
        );
        for q in ["R184", "item", "R184 item", "path:recycle"] {
            let got = index
                .search()
                .query_work(&fake.store, q, &[], 20, 1000, 0, false)
                .0;
            let want = oracle(&index, &fake, q, 20, &[], 1000, false);
            assert_eq!(got, want, "Seed 54 strict mismatch for {q:?}");
            assert!(
                !got.is_empty() && got.iter().all(|r| r.demoted),
                "Seed 54: every `$Recycle.Bin` descendant must be demoted for {q:?}: {got:?}"
            );
        }
    }

    /// Seed 63 regression: folder names ending in whitespace (`"SpaceDir "`) must NOT have their
    /// trailing space stripped by `settled()` before checking `only_in` or `path:` across strict
    /// base, strict change list, and loose order.
    #[test]
    fn trailing_space_folder_not_trimmed_by_only_in_or_path() {
        let mut fake = Fake::new(163);
        let mut index = Index::open(
            &mut fake,
            1,
            Scope {
                roots: vec!["C:\\".into()],
                implicit: vec![],
                excluded: vec![],
                drop_system: false,
                noise_version: 1,
                defaults_version: 1,
            },
            Bounds::FULL,
            vec![UnitMeta {
                id: 0,
                mount: "C:".into(),
                root: 1,
                present: true,
                time_bias: 0,
            }],
        )
        .expect("open");
        index
            .batch(
                &mut fake,
                vec![UnitBatch {
                    unit: 0,
                    listings: vec![
                        listed(1, 0, "", "", vec![dir("SpaceDir ", 2, 100)]),
                        listed(
                            2,
                            1,
                            "SpaceDir ",
                            "SpaceDir ",
                            vec![file("base_selvin.txt", 1, 100)],
                        ),
                    ],
                    cursor: None,
                }],
            )
            .expect("base batch");
        rebuild_all(&mut index, &mut fake);
        index
            .batch(
                &mut fake,
                vec![UnitBatch {
                    unit: 0,
                    listings: vec![listed(
                        2,
                        1,
                        "SpaceDir ",
                        "SpaceDir ",
                        vec![
                            file("base_selvin.txt", 1, 100),
                            file("change_selvin.txt", 1, 200),
                        ],
                    )],
                    cursor: None,
                }],
            )
            .expect("change batch");

        let only_trimmed = vec!["C:\\SpaceDir ".to_string()];
        let check_all = |index: &Index, fake: &Fake, tag: &str| {
            for &(q, oi) in &[
                ("selvin", only_trimmed.as_slice()),
                ("selvin txt", only_trimmed.as_slice()),
                ("path:spacedir", only_trimmed.as_slice()),
                ("ext:txt", only_trimmed.as_slice()),
                ("selvin path:spacedir\\", &[][..]),
                ("path:spacedir\\", &[][..]),
            ] {
                let got = index
                    .search()
                    .query_work(&fake.store, q, oi, 20, 1000, 0, false)
                    .0;
                let want = oracle(index, fake, q, 20, oi, 1000, false);
                assert_eq!(got, want, "Seed 63 ({tag}) mismatch for q={q:?} oi={oi:?}");
                assert!(
                    got.is_empty(),
                    "Seed 63 ({tag}): trailing-space folder must not match {q:?} oi={oi:?}: {got:?}"
                );
            }
        };
        check_all(&index, &fake, "strict");

        let mut loose_scope = index.scope().clone();
        loose_scope.roots = vec!["c:\\".into()];
        index.set_scope(&mut fake, loose_scope).expect("set_scope");
        assert!(
            !index
                .shared()
                .read()
                .unwrap()
                .mapped
                .as_ref()
                .expect("m")
                .units[0]
                .strict
        );
        check_all(&index, &fake, "loose");
    }

    /// Seed 82 regression: an outer root (`C:\`) walking through a blind/non-current parent
    /// (`$Recycle.Bin`, stale base `Kind::Folder` after exclusion removal) must not claim an
    /// active current named root (`C:\$Recycle.Bin\.git`) as ordinary with `demoted: true`.
    #[test]
    fn blind_parent_does_not_hijack_current_named_root() {
        let mut fake = Fake::new(182);
        let mut index = Index::open(
            &mut fake,
            1,
            Scope {
                roots: vec!["C:\\".into()],
                implicit: vec![],
                excluded: vec![],
                drop_system: false,
                noise_version: 1,
                defaults_version: 1,
            },
            Bounds::FULL,
            vec![UnitMeta {
                id: 0,
                mount: "C:".into(),
                root: 1,
                present: true,
                time_bias: 0,
            }],
        )
        .expect("open");
        index
            .batch(
                &mut fake,
                vec![UnitBatch {
                    unit: 0,
                    listings: vec![
                        listed(1, 0, "", "", vec![dir("$Recycle.Bin", 2, 100)]),
                        listed(
                            2,
                            1,
                            "$Recycle.Bin",
                            "$Recycle.Bin",
                            vec![dir(".git", 3, 100)],
                        ),
                        listed(
                            3,
                            2,
                            ".git",
                            "$Recycle.Bin\\.git",
                            vec![file("kept.txt", 1, 100)],
                        ),
                    ],
                    cursor: None,
                }],
            )
            .expect("base batch");
        rebuild_all(&mut index, &mut fake);

        // Exclude `$Recycle.Bin`, then add nested named root `C:\$Recycle.Bin\.git` and list `.git`
        // so `.git` is current (ahead of its `dates_after` `since`).
        let mut s1 = index.scope().clone();
        s1.excluded = vec!["C:\\$Recycle.Bin".into()];
        index.set_scope(&mut fake, s1).expect("exclude bin");
        let mut s2 = index.scope().clone();
        s2.roots = vec!["C:\\".into(), "C:\\$Recycle.Bin\\.git".into()];
        index.set_scope(&mut fake, s2).expect("add .git root");
        index
            .batch(
                &mut fake,
                vec![UnitBatch {
                    unit: 0,
                    listings: vec![listed(
                        3,
                        2,
                        ".git",
                        "$Recycle.Bin\\.git",
                        vec![file("kept.txt", 1, 200)],
                    )],
                    cursor: None,
                }],
            )
            .expect("list .git under named root");

        // Remove `$Recycle.Bin` exclusion without re-listing `$Recycle.Bin`: `dates_after` makes
        // `$Recycle.Bin` blind (`!is_current`), while `.git` stays current!
        let mut s3 = index.scope().clone();
        s3.excluded.clear();
        index.set_scope(&mut fake, s3).expect("unexclude bin");

        let mapped = index
            .shared()
            .read()
            .unwrap()
            .mapped
            .clone()
            .expect("mapped");
        let u0 = &mapped.units[0];
        let bv = u0.base.view(&fake.store).expect("view");
        assert!(
            !u0.tree.is_current(&bv, 2),
            "$Recycle.Bin must be blind after exclusion removal without re-list"
        );
        assert!(
            u0.tree.is_current(&bv, 3),
            ".git named root must stay current"
        );

        let rows = index.search().rows(&fake.store).expect("rows");
        let kept_row = rows
            .iter()
            .find(|r| r.path == "C:\\$Recycle.Bin\\.git\\kept.txt")
            .expect("kept.txt must answer under named root .git");
        assert!(
            !kept_row.demoted,
            "blind `$Recycle.Bin` must not let `C:\\` hijack named root `.git` as demoted: {kept_row:?}"
        );
        let got = index
            .search()
            .query_work(&fake.store, "kept", &[], 20, 1000, 0, false)
            .0;
        let want = oracle(&index, &fake, "kept", 20, &[], 1000, false);
        assert_eq!(got, want, "Seed 82 search must match publish::rows");
        assert!(!got[0].demoted);
    }
}
