//! `flashrail_match::derive` keeps every match. A word `match_name` accepts in a name (title
//! substring aside) passes the name's columns and is found by its terms; a query `matches_file`
//! accepts passes the file index's filter, is read by its exact step, or is reached by its two
//! stages (SECTION-F13B 2.2, 2.3). By hand, on every short name of a small alphabet, with tails,
//! on random names, and (ignored, release) on the frozen entries.

mod support;

use flashrail_match::derive::{signature, signature_general, terms, MARKER};
use flashrail_match::matcher::{match_name, matches_file, MatchClass};
use flashrail_match::prepared::{FileQuery, Word};
use support::{
    each, few_tails, frozen, frozen_words, random_case, spaced_pairs, strings, tails, triples,
    word, Bad, Rng, NAME, ROWS, WORD,
};

/// What the index derives from one name.
struct Derived {
    sig: (u64, u64, u64),
    s: Vec<String>,
    i: Vec<String>,
    p: Vec<String>,
    n: bool,
    w: Option<String>,
}

fn derived(name: &str) -> Derived {
    let mut d = Derived {
        sig: signature(name),
        s: Vec::new(),
        i: Vec::new(),
        p: Vec::new(),
        n: false,
        w: None,
    };
    terms(name, |tag, term| match tag {
        b's' => d.s.push(term.to_string()),
        b'i' => d.i.push(term.to_string()),
        b'p' => d.p.push(term.to_string()),
        b'n' => d.n = true,
        _ => d.w = Some(term.to_string()),
    });
    d
}

/// The byte path's columns are the general path's.
fn byte_equals_general(bad: &Bad, name: &str, d: &Derived) {
    if signature_general(name) != d.sig {
        bad.add("the byte signature", || format!("{name:?}"));
    }
}

/// A word's lookups: its `s` (or `f`) prefixes, its `i` and `p` pair, its joined form.
struct Look {
    typed: String,
    forms: Vec<String>,
    two: Option<String>,
    joined: String,
}

fn look(word: &Word) -> Look {
    let text = |chars: &[char]| chars.iter().collect::<String>();
    let mut forms = vec![text(&word.lower)];
    if word.joined.len() != word.lower.len() && !word.joined.is_empty() {
        forms.push(text(&word.joined));
    }
    Look {
        typed: text(&word.lower),
        forms,
        two: (word.lower.len() >= 2).then(|| text(&word.lower[..2])),
        joined: text(&word.joined),
    }
}

impl Look {
    /// Its `s` (or `f`) lookups reach the name: a term its form begins, a term that is a proper
    /// prefix of its form, or, for a word that joins to nothing, the marker beside them.
    fn s(&self, d: &Derived) -> bool {
        let marker = self.joined.is_empty() && d.s.iter().any(|term| term == MARKER);
        marker
            || self.forms.iter().any(|form| {
                d.s.iter().any(|term| {
                    term.starts_with(form.as_str())
                        || (term.len() < form.len()
                            && !term.is_empty()
                            && form.starts_with(term.as_str()))
                })
            })
    }

    fn i(&self, d: &Derived) -> bool {
        self.two.as_ref().map_or(d.n, |two| d.i.contains(two))
    }

    fn p(&self, d: &Derived) -> bool {
        self.two.as_ref().is_some_and(|two| d.p.contains(two))
    }
}

/// A query prepared for every name it is asked of, with its words' lookups.
struct Asked {
    text: String,
    prepared: FileQuery,
    looks: Vec<Look>,
    whole: Look,
}

fn asked(text: &str) -> Asked {
    let prepared = FileQuery::new(text);
    Asked {
        text: text.to_string(),
        looks: prepared.words.iter().map(look).collect(),
        whole: look(&prepared.whole),
        prepared,
    }
}

/// One word on one name it matches: its columns, its `w` term when exact, its `s` terms when a
/// word match, and some route of `s`, `i` and `p` with a floor at or above its class.
fn one(bad: &Bad, word: &Word, look: &Look, name: &str, d: &Derived) {
    let Some(want) = match_name(&word.lower, name)
        .map(|(class, _)| class)
        .filter(|class| *class != MatchClass::TitleSubstring)
    else {
        return;
    };
    let what = || format!("{:?} on {name:?}: match_name {want:?}", look.typed);
    if !word.sig.passes(d.sig) {
        bad.add("the word's signature", what);
    }
    if want == MatchClass::ExactTitle && d.w.as_deref() != Some(look.joined.as_str()) {
        bad.add("the w term", what);
    }
    if want <= MatchClass::TitleWord && !look.s(d) {
        bad.add("the s or f terms of a word match", what);
    }
    if !look.s(d) && !look.i(d) && (!look.p(d) || want < MatchClass::TitleSubsequence) {
        bad.add("the s, i and p terms of a lower match", what);
    }
}

/// A query on one name in one tail that `matches_file` accepts: the exact step, the filter, and
/// both stages' reach (`B` is the tail's `f` terms).
fn query(bad: &Bad, asked: &Asked, name: &str, d: &Derived, tail: &[&str], tails: &[&Derived]) {
    let Some(want) = matches_file(&asked.text, name, tail) else {
        return;
    };
    let what = || format!("{:?} on {name:?} in {tail:?}: matches_file {want:?}", asked.text);
    let words = &asked.prepared.words;
    let in_tail: Vec<bool> = asked
        .looks
        .iter()
        .map(|look| tails.iter().any(|t| look.s(t)))
        .collect();
    let in_name: Vec<bool> = words.iter().map(|word| word.sig.passes(d.sig)).collect();
    let whole = asked.prepared.whole.sig.passes(d.sig);
    if want == MatchClass::ExactTitle {
        let exact = d.w.as_deref() == Some(asked.whole.joined.as_str())
            || (asked.prepared.repeat && d.w.as_deref() == Some(asked.looks[0].joined.as_str()));
        if !exact {
            bad.add("the exact step", what);
        }
        if !whole && !in_name.iter().all(|passes| *passes) {
            bad.add("the filter on an exact row", what);
        }
        return;
    }
    let every = (0..words.len()).all(|at| in_name[at] || in_tail[at]);
    if !(whole || (every && in_name.contains(&true))) {
        bad.add("the filter", what);
    }
    for (at, look) in asked.looks.iter().enumerate() {
        let s = look.s(d);
        if want == MatchClass::TitleWord && !(s || in_tail[at]) {
            bad.add("stage 1: a word of a word row in neither s nor B", what);
        }
        if !(s || in_tail[at] || look.i(d)) && (!look.p(d) || want < MatchClass::TitleSubsequence) {
            bad.add("stage 2: a word in none of s, i, p and B, or a floor too low", what);
        }
    }
}

/// The edges the spikes found, each word of each row on its name too; and a word of joining
/// marks alone passes a name of joining marks alone, and not a name of letters.
#[test]
fn what_is_derived_keeps_the_rows_by_hand() {
    let bad = Bad::default();
    for &(text, name, tail, _) in ROWS {
        let asked = asked(text);
        let d = derived(name);
        byte_equals_general(&bad, name, &d);
        let tails: Vec<Derived> = tail.iter().map(|component| derived(component)).collect();
        let tails: Vec<&Derived> = tails.iter().collect();
        query(&bad, &asked, name, &d, tail, &tails);
        for (word, look) in asked.prepared.words.iter().zip(&asked.looks) {
            one(&bad, word, look, name, &d);
        }
    }
    bad.none("by hand");
    assert!(!word(".").sig.passes(signature("queen")), "`.` passes `queen`'s columns");
    assert!(word(".").sig.passes(signature("-")), "`.` fails `-`'s columns");
}

/// Every word of one to three of `WORD` on every name of one to five of `NAME`: 155 words on
/// 9,330 names, each name's two signature paths compared too.
#[test]
fn what_is_derived_keeps_every_one_word_match() {
    let bad = Bad::default();
    let names = strings(&NAME, 5);
    let words: Vec<(Word, Look)> = strings(&WORD, 3)
        .iter()
        .map(|text| {
            let word = word(text);
            let look = look(&word);
            (word, look)
        })
        .collect();
    assert_eq!((names.len(), words.len()), (9_330, 155));
    each(names.len(), |at| {
        let name = &names[at];
        let d = derived(name);
        byte_equals_general(&bad, name, &d);
        for (word, look) in &words {
            one(&bad, word, look, name, &d);
        }
    });
    bad.none("one word");
}

/// Two words, one or two spaces apart, on every name of one to four of `NAME`, with no tail: 802
/// queries on 1,554 names.
#[test]
fn what_is_derived_keeps_every_two_word_match() {
    let bad = Bad::default();
    let names = strings(&NAME, 4);
    let derived: Vec<Derived> = names.iter().map(|name| derived(name)).collect();
    let asked: Vec<Asked> = spaced_pairs().iter().map(|text| asked(text)).collect();
    assert_eq!((names.len(), asked.len()), (1_554, 802));
    each(names.len(), |at| {
        for asked in &asked {
            query(&bad, asked, &names[at], &derived[at], &[], &[]);
        }
    });
    bad.none("two words");
}

/// Two words on every name of one or two of `NAME` in 79 tails of them (400 queries), and three
/// words in ten tails (1,728 queries).
#[test]
fn what_is_derived_keeps_every_match_with_tails() {
    let bad = Bad::default();
    let names = strings(&NAME, 2);
    let derived: Vec<Derived> = names.iter().map(|name| derived(name)).collect();
    let run = |texts: &[String], tails: &[Vec<usize>]| {
        let tails: Vec<(Vec<&str>, Vec<&Derived>)> = tails
            .iter()
            .map(|tail| {
                let names: Vec<&str> = tail.iter().map(|&at| names[at].as_str()).collect();
                let derived: Vec<&Derived> = tail.iter().map(|&at| &derived[at]).collect();
                (names, derived)
            })
            .collect();
        each(texts.len(), |at| {
            let asked = asked(&texts[at]);
            for (name, d) in names.iter().zip(&derived) {
                for (tail, tails) in &tails {
                    query(&bad, &asked, name, d, tail, tails);
                }
            }
        });
    };
    run(&support::pairs(), &tails());
    run(&triples(), &few_tails());
    bad.none("words and tails");
}

/// 200,000 random names, tails and queries cut from them.
#[test]
fn what_is_derived_keeps_random_matches() {
    let bad = Bad::default();
    each(400, |seed| {
        let mut rng = Rng::seeded(seed);
        for _ in 0..500 {
            let (name, tail, text) = random_case(&mut rng);
            let d = derived(&name);
            byte_equals_general(&bad, &name, &d);
            let tail_names: Vec<&str> = tail.iter().map(String::as_str).collect();
            let tail_derived: Vec<Derived> = tail.iter().map(|component| derived(component)).collect();
            let tail_derived: Vec<&Derived> = tail_derived.iter().collect();
            let asked = asked(&text);
            query(&bad, &asked, &name, &d, &tail_names, &tail_derived);
            for (word, look) in asked.prepared.words.iter().zip(&asked.looks) {
                one(&bad, word, look, &name, &d);
            }
        }
    });
    bad.none("random");
}

/// Every name of one to six of `NAME` (55,986) against the 155 words, then every name of the
/// frozen entries against the frozen queries' words and whole texts.
#[test]
#[ignore = "needs FLASHRAIL_F1_ENTRIES, the folder of the frozen entries (entries-c.tsv, queries-c.txt); release, through build-slot"]
fn what_is_derived_keeps_p0_matches() {
    let began = std::time::Instant::now();
    let bad = Bad::default();
    let run = |names: &[String], words: &[Word]| {
        let looks: Vec<Look> = words.iter().map(look).collect();
        each(names.len(), |at| {
            let name = &names[at];
            let d = derived(name);
            byte_equals_general(&bad, name, &d);
            for (word, look) in words.iter().zip(&looks) {
                one(&bad, word, look, name, &d);
            }
        });
    };
    let words: Vec<Word> = strings(&WORD, 3).iter().map(|text| word(text)).collect();
    run(&strings(&NAME, 6), &words);
    let (names, texts) = frozen();
    let words = frozen_words(&texts);
    run(&names, &words);
    println!(
        "DERIVED_P0 names={} words={} secs={:.1}",
        names.len(),
        words.len(),
        began.elapsed().as_secs_f64()
    );
    bad.none("P0");
}
