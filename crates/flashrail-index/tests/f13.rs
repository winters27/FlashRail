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
