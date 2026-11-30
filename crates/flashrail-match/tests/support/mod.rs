//! What the prepared and derived cases share: a tally of differences asserted once, the short
//! names and words of a small alphabet, the queries and tails made of them, the rows by hand, a
//! parallel loop, a fixed random source and the frozen entries.

#![allow(dead_code)]

use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use flashrail_match::matcher::MatchClass;
use flashrail_match::prepared::{FileQuery, Word};

/// The characters every short name is made of: two letters, a capital that begins a word inside
/// one, a separator that joins, a mark that joins without beginning a word, and a space.
pub const NAME: [char; 6] = ['a', 'b', 'B', '-', '\'', ' '];

/// The characters every short word is made of.
pub const WORD: [char; 5] = ['a', 'b', 'B', '-', '\''];

/// A query, a name, its tail and the class `matches_file` gives them: the edges the spikes found.
pub type Row = (&'static str, &'static str, &'static [&'static str], Option<MatchClass>);

pub const ROWS: &[Row] = &[
    // `MAX_GAP`: `_` begins a word, so `a____b` holds initials; four letters between is no match.
    ("ab", "a____b", &[], Some(MatchClass::TitleWordStarts)),
    ("ab", "axxxxb", &[], None),
    ("ab", "axxxb", &[], Some(MatchClass::TitleSubsequence)),
    ("rprt", "report", &[], Some(MatchClass::TitleSubsequence)),
    ("(draft)", "(draft) x", &[], Some(MatchClass::TitleWord)),
    // Apostrophes are dropped by the joined form and begin no word.
    (
        "app error in download script",
        "'app' error in download script",
        &["x"],
        Some(MatchClass::ExactTitle),
    ),
    ("rock n roll", "Rock 'n' Roll", &[], Some(MatchClass::ExactTitle)),
    ("foo", "'foo", &[], Some(MatchClass::ExactTitle)),
    ("foo bar", "'foo", &["bar"], Some(MatchClass::TitleWord)),
    ("foo bar", "bar", &["'foo"], Some(MatchClass::TitleWord)),
    ("foo bar", "\u{2019}foo", &["bar"], Some(MatchClass::TitleWord)),
    // A word typed twice, joined forms, two spaces.
    ("0 0", "0", &[], Some(MatchClass::ExactTitle)),
    ("wi-fi wifi", "WiFi", &[], Some(MatchClass::ExactTitle)),
    ("report  final", "report final", &[], Some(MatchClass::TitleWord)),
    ("report  final", "report  final", &[], Some(MatchClass::ExactTitle)),
    // Words of joining marks alone, on names of other marks.
    ("queen - bohemian", "-", &["queen", "bohemian"], Some(MatchClass::TitleWord)),
    ("a .", "-", &["a"], Some(MatchClass::TitleWord)),
    ("a .", "a", &["-"], Some(MatchClass::TitleWord)),
];

/// Differences by kind, the first eight of each kept, asserted once at the end, so one run says
/// how far a hole goes.
#[derive(Default)]
pub struct Bad(Mutex<BTreeMap<&'static str, (u64, Vec<String>)>>);

impl Bad {
    pub fn add(&self, kind: &'static str, what: impl FnOnce() -> String) {
        let mut kinds = self.0.lock().expect("no case panics while it holds the tally");
        let held = kinds.entry(kind).or_default();
        held.0 += 1;
        if held.1.len() < 8 {
            held.1.push(what());
        }
    }

    pub fn none(self, part: &str) {
        let kinds = self.0.into_inner().expect("no case panics while it holds the tally");
        assert!(kinds.is_empty(), "{part}: differences by kind {kinds:#?}");
    }
}

/// A word from its text, lowercased as `match_file` lowercases one.
pub fn word(text: &str) -> Word {
    Word::new(text.to_lowercase().chars().collect())
}

/// A word's characters as text.
pub fn typed(word: &Word) -> String {
    word.lower.iter().collect()
}

/// Every string of one to `most` of `letters`, shortest first.
pub fn strings(letters: &[char], most: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut last = vec![String::new()];
    for _ in 0..most {
        last = last
            .iter()
            .flat_map(|text| letters.iter().map(move |c| format!("{text}{c}")))
            .collect();
        out.extend(last.iter().cloned());
    }
    out
}

/// Two words of one or two of `a b - '`, with one space between and with two, and two odd
/// spacings: 802 texts.
pub fn spaced_pairs() -> Vec<String> {
    let pieces = strings(&['a', 'b', '-', '\''], 2);
    let mut out = Vec::new();
    for x in &pieces {
        for y in &pieces {
            out.push(format!("{x} {y}"));
            out.push(format!("{x}  {y}"));
        }
    }
    out.push(" a b ".to_string());
    out.push("a\tb".to_string());
    out
}

/// Two words of one or two of `a b - '`: 400 texts.
pub fn pairs() -> Vec<String> {
    let pieces = strings(&['a', 'b', '-', '\''], 2);
    pieces
        .iter()
        .flat_map(|x| pieces.iter().map(move |y| format!("{x} {y}")))
        .collect()
}

/// Three words of one or two of `a - '`: 1,728 texts.
pub fn triples() -> Vec<String> {
    let pieces = strings(&['a', '-', '\''], 2);
    let mut out = Vec::new();
    for x in &pieces {
        for y in &pieces {
            for z in &pieces {
                out.push(format!("{x} {y} {z}"));
            }
        }
    }
    out
}

/// Tails over the 42 names of one or two of `NAME`, as indexes: each name alone, each pair of
/// one-letter names, and none: 79.
pub fn tails() -> Vec<Vec<usize>> {
    let mut out: Vec<Vec<usize>> = (0..42).map(|at| vec![at]).collect();
    for x in 0..6 {
        for y in 0..6 {
            out.push(vec![x, y]);
        }
    }
    out.push(Vec::new());
    out
}

/// Ten of them, for three words: each one-letter name, none, and three pairs.
pub fn few_tails() -> Vec<Vec<usize>> {
    let mut out: Vec<Vec<usize>> = (0..6).map(|at| vec![at]).collect();
    out.extend([Vec::new(), vec![0, 1], vec![4, 3], vec![24, 0]]);
    out
}

/// Runs `work` once for every index below `count`, on every core.
pub fn each(count: usize, work: impl Fn(usize) + Sync) {
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..threads.min(count.max(1)) {
            scope.spawn(|| loop {
                let at = next.fetch_add(1, Ordering::Relaxed);
                if at >= count {
                    break;
                }
                work(at);
            });
        }
    });
}

/// xorshift.
pub struct Rng(pub u64);

impl Rng {
    /// The source of the `seed`th part of a random case.
    pub fn seeded(seed: usize) -> Self {
        Rng(0x517C_C1B7_2722_0A95 ^ (seed as u64 + 1).wrapping_mul(0x9E37_79B1_7F4A_7C15))
    }

    pub fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

/// What random names are made of: ASCII letters and digits, the separators and joining marks,
/// and characters whose lowercase changes their length or meets ASCII (the Kelvin sign, a dotted
/// capital I, a dotless i, a capital sigma and both small ones, a sharp s and its capital, the fi
/// ligature, accented e, n with an apostrophe, j with a caron, a combining dot, an emoji, a CJK
/// character, a soft hyphen).
pub const POOL: &str = "aabbccKkSsEe019 -.'_/:()\u{2019}\u{212A}\u{130}\u{131}\u{3A3}\u{3C3}\u{3C2}\u{DF}\u{1E9E}\u{FB01}\u{C9}\u{E9}\u{149}\u{1F0}\u{307}\u{1F600}\u{65E5}\u{AD}";

/// One random case: a name of up to 14 characters, a tail of up to two folders of up to 8, and a
/// query of one to three words cut from them, with case changed, marks dropped and characters
/// skipped, sometimes two spaces apart.
pub fn random_case(rng: &mut Rng) -> (String, Vec<String>, String) {
    let pool: Vec<char> = POOL.chars().collect();
    let name = |rng: &mut Rng, most: usize| -> String {
        (0..1 + rng.below(most))
            .map(|_| pool[rng.below(pool.len())])
            .collect()
    };
    let named = name(rng, 14);
    let tail: Vec<String> = (0..rng.below(3)).map(|_| name(rng, 8)).collect();
    let mut words = Vec::new();
    for _ in 0..1 + rng.below(3) {
        let from: &str = if !tail.is_empty() && rng.below(3) == 0 {
            &tail[rng.below(tail.len())]
        } else {
            &named
        };
        let chars: Vec<char> = from.chars().collect();
        let start = rng.below(chars.len());
        let len = 1 + rng.below((chars.len() - start).min(6));
        let mut piece = String::new();
        for &c in &chars[start..start + len] {
            match rng.below(8) {
                0 => piece.extend(c.to_uppercase()),
                1 => piece.extend(c.to_lowercase()),
                2 if matches!(c, '-' | '.' | '\'' | '\u{2019}') => {}
                3 if rng.below(3) == 0 => {}
                _ => piece.push(c),
            }
        }
        words.push(piece);
    }
    let text = words.join(if rng.below(8) == 0 { "  " } else { " " });
    (named, tail, text)
}

/// Every name of the frozen entries (`entries-c.tsv`'s fifth column, P0's and every other), each
/// once, and the frozen queries' texts with their operators taken out, each once.
pub fn frozen() -> (Vec<String>, Vec<String>) {
    let folder = std::env::var_os("FLASHRAIL_F1_ENTRIES")
        .expect("FLASHRAIL_F1_ENTRIES names the folder holding entries-c.tsv and queries-c.txt");
    let folder = std::path::PathBuf::from(folder);
    let tsv = std::fs::read_to_string(folder.join("entries-c.tsv")).expect("entries-c.tsv");
    let mut names: Vec<String> = tsv
        .lines()
        .filter_map(|line| line.splitn(5, '\t').nth(4))
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect();
    drop(tsv);
    names.sort_unstable();
    names.dedup();
    let queries = std::fs::read_to_string(folder.join("queries-c.txt")).expect("queries-c.txt");
    let mut texts: Vec<String> = queries
        .lines()
        .map(|line| {
            flashrail_match::filters::operators_at(line, 1_795_300_000)
                .0
                .trim()
                .to_string()
        })
        .filter(|text| !text.is_empty())
        .collect();
    texts.sort_unstable();
    texts.dedup();
    (names, texts)
}

/// The words of the texts, and each text of several words whole, each once.
pub fn frozen_words(texts: &[String]) -> Vec<Word> {
    let mut seen: HashSet<Vec<char>> = HashSet::new();
    let mut out = Vec::new();
    for text in texts {
        let query = FileQuery::new(text);
        let several = query.words.len() > 1;
        let mut all = query.words;
        if several {
            all.push(query.whole);
        }
        for word in all {
            if seen.insert(word.lower.clone()) {
                out.push(word);
            }
        }
    }
    out
}
