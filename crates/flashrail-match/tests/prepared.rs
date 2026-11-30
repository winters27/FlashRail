//! `flashrail_match::prepared` against the matcher it stands in for: every class a prepared word
//! answers is `match_name`'s with the title substring left out, and every class a prepared query
//! answers is `matches_file`'s; by hand, on every short name of a small alphabet, with tails, on
//! random names with non-ASCII characters, and (ignored, release) on the frozen entries.

mod support;

use flashrail_match::matcher::{match_name, matches_file, MatchClass};
use flashrail_match::prepared::{FileQuery, Word};
use support::{
    each, few_tails, frozen, frozen_words, random_case, spaced_pairs, strings, tails, triples,
    typed, word, Bad, Rng, NAME, ROWS, WORD,
};

/// One word on one name: its class, whether it begins a word there, whether it is exact.
fn one(bad: &Bad, word: &Word, name: &str) {
    let want = match_name(&word.lower, name)
        .map(|(class, _)| class)
        .filter(|class| *class != MatchClass::TitleSubstring);
    let what = || format!("{:?} on {name:?}: match_name {want:?}", typed(word));
    let got = word.class(name);
    if got != want {
        bad.add("Word::class", || format!("{}, class {got:?}", what()));
    }
    if word.begins_in(name) != want.is_some_and(|class| class <= MatchClass::TitleWord) {
        bad.add("Word::begins_in", what);
    }
    if word.is_exact(name) != (want == Some(MatchClass::ExactTitle)) {
        bad.add("Word::is_exact", what);
    }
}

/// A query on one name in one tail: its class against `matches_file`'s.
fn query(bad: &Bad, text: &str, prepared: &FileQuery, name: &str, tail: &[&str]) {
    let want = matches_file(text, name, tail);
    let got = prepared.class(name, |word| tail.iter().any(|component| word.begins_in(component)));
    if got != want {
        bad.add("FileQuery::class", || {
            format!("{text:?} on {name:?} in {tail:?}: {got:?}, matches_file {want:?}")
        });
    }
}

/// The edges the spikes found, each word of each row on its name too.
#[test]
fn a_prepared_query_judges_as_match_file_by_hand() {
    let bad = Bad::default();
    for &(text, name, tail, want) in ROWS {
        assert_eq!(
            matches_file(text, name, tail),
            want,
            "matches_file: {text:?} on {name:?} in {tail:?}"
        );
        let prepared = FileQuery::new(text);
        query(&bad, text, &prepared, name, tail);
        for word in &prepared.words {
            one(&bad, word, name);
        }
    }
    bad.none("by hand");
}

/// Every word of one to three of `WORD` on every name of one to five of `NAME`: 155 words on
/// 9,330 names.
#[test]
fn a_word_judges_as_match_name_on_every_short_name() {
    let bad = Bad::default();
    let names = strings(&NAME, 5);
    let words: Vec<Word> = strings(&WORD, 3).iter().map(|text| word(text)).collect();
    assert_eq!((names.len(), words.len()), (9_330, 155));
    each(names.len(), |at| {
        for word in &words {
            one(&bad, word, &names[at]);
        }
    });
    bad.none("one word");
}

/// Two words, one or two spaces apart, on every name of one to four of `NAME`, with no tail: 802
/// queries on 1,554 names.
#[test]
fn two_words_judge_as_match_file_on_every_short_name() {
    let bad = Bad::default();
    let names = strings(&NAME, 4);
    let texts = spaced_pairs();
    let prepared: Vec<FileQuery> = texts.iter().map(|text| FileQuery::new(text)).collect();
    assert_eq!((names.len(), texts.len()), (1_554, 802));
    each(names.len(), |at| {
        for (text, prepared) in texts.iter().zip(&prepared) {
            query(&bad, text, prepared, &names[at], &[]);
        }
    });
    bad.none("two words");
}

/// Two words on every name of one or two of `NAME` in 79 tails of them (400 queries), and three
/// words in ten tails (1,728 queries).
#[test]
fn words_and_tails_judge_as_match_file() {
    let bad = Bad::default();
    let names = strings(&NAME, 2);
    assert_eq!(names.len(), 42);
    let run = |texts: &[String], tails: &[Vec<usize>]| {
        let tails: Vec<Vec<&str>> = tails
            .iter()
            .map(|tail| tail.iter().map(|&at| names[at].as_str()).collect())
            .collect();
        each(texts.len(), |at| {
            let prepared = FileQuery::new(&texts[at]);
            for name in &names {
                for tail in &tails {
                    query(&bad, &texts[at], &prepared, name, tail);
                }
            }
        });
    };
    let (two, three) = (support::pairs(), triples());
    assert_eq!((two.len(), tails().len(), three.len(), few_tails().len()), (400, 79, 1_728, 10));
    run(&two, &tails());
    run(&three, &few_tails());
    bad.none("words and tails");
}

/// 200,000 random names, tails and queries cut from them.
#[test]
fn prepared_judges_random_names_as_match_file() {
    let bad = Bad::default();
    each(400, |seed| {
        let mut rng = Rng::seeded(seed);
        for _ in 0..500 {
            let (name, tail, text) = random_case(&mut rng);
            let tail: Vec<&str> = tail.iter().map(String::as_str).collect();
            let prepared = FileQuery::new(&text);
            query(&bad, &text, &prepared, &name, &tail);
            for word in &prepared.words {
                one(&bad, word, &name);
            }
        }
    });
    bad.none("random");
}

/// Every name of one to six of `NAME` (55,986) against the 155 words, then every name of the
/// frozen entries against the frozen queries' words and whole texts.
#[test]
#[ignore = "needs FLASHRAIL_F1_ENTRIES, the folder of the frozen entries (entries-c.tsv, queries-c.txt); release, through build-slot"]
fn prepared_judges_p0_as_match_file() {
    let began = std::time::Instant::now();
    let bad = Bad::default();
    let names = strings(&NAME, 6);
    let words: Vec<Word> = strings(&WORD, 3).iter().map(|text| word(text)).collect();
    each(names.len(), |at| {
        for word in &words {
            one(&bad, word, &names[at]);
        }
    });
    let (names, texts) = frozen();
    let words = frozen_words(&texts);
    each(names.len(), |at| {
        for word in &words {
            one(&bad, word, &names[at]);
        }
    });
    println!(
        "PREPARED_P0 names={} words={} secs={:.1}",
        names.len(),
        words.len(),
        began.elapsed().as_secs_f64()
    );
    bad.none("P0");
}
