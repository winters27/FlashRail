//! What the file index derives from a name to find it again, and a word's test on that.
//!
//! - [`signature`]: three 64-bit columns of a name: its characters anywhere, the characters that
//!   begin its words (and its joined form's first), and its pairs of characters at most
//!   [`PAIR_REACH`] apart, in each lowercase form and the joined one.
//! - [`WordSig`]: a word's test on those columns. A word `match_name` accepts in a name, in any
//!   class `match_file` keeps, passes it, so a name that fails is never judged.
//! - [`terms`]: the dictionary terms a name is filed under: `s` its word-start segments (a
//!   folder's are its `f` terms), `w` its joined whole, `i` and `p` the pairs the initials and the
//!   scattered match begin with, `n` a name whose two lowercase forms differ.
//!
//! Each follows a step of `match_name`. `tests/derive.rs` holds them to it on every short name of
//! a small alphabet, by hand, on random names and (ignored, release) on the frozen entries.

use crate::matcher::{begins_a_word, join_words, lower_one, MAX_GAP};
use crate::prepared::BYTES;

/// How far apart two characters of a name may be for their pair: a run needs 1, a scattered
/// match's step at most `MAX_GAP` + 1.
pub const PAIR_REACH: usize = MAX_GAP + 1;

/// The `s` and `f` term of a name that joins to nothing (`-`, `...`, `'`).
pub const MARKER: &str = "\0";

/// The marks `join_words` drops.
const MARKS: [char; 4] = ['-', '.', '\'', '\u{2019}'];

/// A character's bit: one each for `a` to `z` and `0` to `9`, one for a space, and 27 that every
/// other character shares by a hash.
pub fn sig_bit(c: char) -> u64 {
    match c {
        'a'..='z' => 1 << (c as u32 - 'a' as u32),
        '0'..='9' => 1 << (26 + (c as u32 - '0' as u32)),
        ' ' => 1 << 36,
        _ => 1 << (37 + (c as u32).wrapping_mul(0x9E37_79B1) % 27),
    }
}

/// An ordered pair's bit.
pub fn pair_bit(a: char, b: char) -> u64 {
    let h = (a as u32).wrapping_mul(0x9E37_79B1) ^ (b as u32).wrapping_mul(0x85EB_CA77);
    1u64 << (h.wrapping_mul(0xC2B2_AE3D) >> 26)
}

fn near_pairs(s: &[char], into: &mut u64) {
    for i in 0..s.len() {
        for j in i + 1..(i + 1 + PAIR_REACH).min(s.len()) {
            *into |= pair_bit(s[i], s[j]);
        }
    }
}

/// [`signature`] for any name, over characters.
pub fn signature_general(name: &str) -> (u64, u64, u64) {
    let hay: Vec<char> = name.chars().collect();
    let lower: Vec<char> = name.to_lowercase().chars().collect();
    let ones: Vec<char> = hay.iter().map(|&c| lower_one(c)).collect();
    let aligned = lower.len() == hay.len();
    let (mut all, mut starts, mut near) = (0u64, 0u64, 0u64);
    for &c in lower.iter().chain(ones.iter()) {
        all |= sig_bit(c);
    }
    for (at, &one) in ones.iter().enumerate() {
        if begins_a_word(&hay, at) {
            starts |= sig_bit(one);
            if aligned {
                starts |= sig_bit(lower[at]);
            }
        }
    }
    let joined = join_words(&lower).0;
    if let Some(&first) = joined.first() {
        starts |= sig_bit(first);
    }
    near_pairs(&lower, &mut near);
    near_pairs(&ones, &mut near);
    near_pairs(&joined, &mut near);
    (all, starts, near)
}

const fn ascii_bits() -> [u64; 128] {
    let mut bits = [0u64; 128];
    let mut c = 0u32;
    while c < 128 {
        bits[c as usize] = match c as u8 {
            b'a'..=b'z' => 1 << (c - b'a' as u32),
            b'0'..=b'9' => 1 << (26 + (c - b'0' as u32)),
            b' ' => 1 << 36,
            _ => 1 << (37 + c.wrapping_mul(0x9E37_79B1) % 27),
        };
        c += 1;
    }
    bits
}

/// [`sig_bit`] of every ASCII character.
static BITS: [u64; 128] = ascii_bits();

#[inline]
fn mark(byte: u8) -> bool {
    matches!(byte, b'-' | b'.' | b'\'')
}

#[inline]
fn pairs_of(s: &[u8], near: &mut u64) {
    for i in 0..s.len() {
        for &b in &s[i + 1..(i + 1 + PAIR_REACH).min(s.len())] {
            *near |= pair_bit(char::from(s[i]), char::from(b));
        }
    }
}

/// A name's columns: (characters anywhere, characters that begin a word, pairs at most
/// [`PAIR_REACH`] apart). An ASCII name of at most [`BYTES`] bytes takes a path over bytes on the
/// stack, equal to [`signature_general`].
pub fn signature(name: &str) -> (u64, u64, u64) {
    let h = name.as_bytes();
    if h.len() > BYTES || !name.is_ascii() {
        return signature_general(name);
    }
    let mut low = [0u8; BYTES];
    let (mut all, mut starts, mut near) = (0u64, 0u64, 0u64);
    let mut marks = 0usize;
    let mut previous = b' ';
    for (at, &byte) in h.iter().enumerate() {
        let l = byte.to_ascii_lowercase();
        low[at] = l;
        let bit = BITS[usize::from(l)];
        all |= bit;
        if matches!(previous, b' ' | b'-' | b'_' | b'.' | b'/' | b':')
            || (byte.is_ascii_uppercase() && previous.is_ascii_lowercase())
        {
            starts |= bit;
        }
        marks += usize::from(mark(byte));
        previous = byte;
    }
    let low = &low[..h.len()];
    pairs_of(low, &mut near);
    if marks > 0 {
        let mut joined = [0u8; BYTES];
        let mut len = 0;
        for &byte in low {
            if !mark(byte) {
                joined[len] = byte;
                len += 1;
            }
        }
        if len > 0 {
            starts |= BITS[usize::from(joined[0])];
        }
        pairs_of(&joined[..len], &mut near);
    }
    (all, starts, near)
}

/// A word's test on a name's columns.
#[derive(Clone, Debug)]
pub struct WordSig {
    chars: u64,
    first: u64,
    pairs: u64,
    jfirst: u64,
    jall: u64,
    jpairs: u64,
    /// For a word that joins to nothing, the joining marks' bits; else 0.
    marks: u64,
}

impl WordSig {
    pub fn new(lower: &[char]) -> Self {
        let (joined, _) = join_words(lower);
        let or = |s: &[char]| s.iter().fold(0u64, |bits, &c| bits | sig_bit(c));
        let pairs = |s: &[char]| s.windows(2).fold(0u64, |bits, w| bits | pair_bit(w[0], w[1]));
        WordSig {
            chars: or(lower),
            first: lower.first().map_or(0, |&c| sig_bit(c)),
            pairs: pairs(lower),
            jfirst: joined.first().map_or(0, |&c| sig_bit(c)),
            jall: or(&joined),
            jpairs: pairs(&joined),
            marks: if joined.is_empty() { or(&MARKS) } else { 0 },
        }
    }

    /// Whether a name with these columns can hold the word: its characters all begin words; or
    /// its first does and its characters and pairs are there; or the same of its joined form; or
    /// it joins to nothing and the name is joining marks alone. Every branch needs the joined
    /// form's characters somewhere, so that test goes first.
    #[inline]
    pub fn passes(&self, (all, starts, near): (u64, u64, u64)) -> bool {
        all & self.jall == self.jall
            && (starts & self.chars == self.chars
                || (starts & self.first != 0
                    && all & self.chars == self.chars
                    && near & self.pairs == self.pairs)
                || (starts & self.jfirst != 0 && near & self.jpairs == self.jpairs)
                || (self.marks != 0 && all & !self.marks == 0))
    }
}

/// A name's terms, each handed to `emit` with its tag: `i` and `p` pairs, `n`, then (for a name
/// whose lowercase keeps its length) `s` segments and `w`. A caller keeps a folder's `s` terms as
/// its `f` terms.
pub fn terms(name: &str, mut emit: impl FnMut(u8, &str)) {
    let hay: Vec<char> = name.chars().collect();
    let lower: Vec<char> = name.to_lowercase().chars().collect();
    let ones: Vec<char> = hay.iter().map(|&c| lower_one(c)).collect();
    let aligned = lower.len() == hay.len();
    // `i`: two characters at word starts, in order (initials). `p`: a character whose first
    // occurrence begins a word, and one at most `MAX_GAP` + 1 after it (a scattered match's
    // first step).
    let mut pairs: Vec<(char, char)> = Vec::new();
    let mut start_pairs: Vec<(char, char)> = Vec::new();
    let starts: Vec<usize> = (0..hay.len()).filter(|&at| begins_a_word(&hay, at)).collect();
    let forms: Vec<&Vec<char>> = if aligned { vec![&lower, &ones] } else { vec![&ones] };
    for form in &forms {
        for (i, &a) in starts.iter().enumerate() {
            for &b in &starts[i + 1..] {
                start_pairs.push((form[a], form[b]));
            }
        }
        let mut firsts: Vec<char> = Vec::new();
        for (at, &c) in form.iter().enumerate() {
            if firsts.contains(&c) {
                continue;
            }
            firsts.push(c);
            if begins_a_word(&hay, at) {
                for step in 1..=MAX_GAP + 1 {
                    if at + step < form.len() {
                        pairs.push((c, form[at + step]));
                    }
                }
            }
        }
    }
    let mut two = String::new();
    for (tag, list) in [(b'i', &mut start_pairs), (b'p', &mut pairs)] {
        list.sort_unstable();
        list.dedup();
        for &(a, b) in list.iter() {
            two.clear();
            two.push(a);
            two.push(b);
            emit(tag, &two);
        }
    }
    // The whole string's lowercase and each character's own differ somewhere (a final sigma,
    // a length change): a one-letter word reads these names whole.
    if !aligned || lower.iter().zip(ones.iter()).any(|(a, b)| a != b) {
        emit(b'n', "");
    }
    if !aligned {
        return;
    }
    let mut segment = String::new();
    for (i, &from) in starts.iter().enumerate() {
        let to = starts.get(i + 1).copied().unwrap_or(hay.len());
        segment.clear();
        segment.extend(&lower[from..to]);
        emit(b's', &segment);
    }
    let (joined, from) = join_words(&lower);
    let whole: String = joined.iter().collect();
    emit(b'w', &whole);
    if joined.len() != lower.len() {
        let joined_starts: Vec<usize> = (0..joined.len())
            .filter(|&at| begins_a_word(&hay, from[at]))
            .collect();
        for (i, &start) in joined_starts.iter().enumerate() {
            let end = joined_starts.get(i + 1).copied().unwrap_or(joined.len());
            segment.clear();
            segment.extend(&joined[start..end]);
            emit(b's', &segment);
        }
        // Where the joined form's first character begins no word (`'app'`), its first segment,
        // for a joined exact match.
        if !joined.is_empty() && joined_starts.first() != Some(&0) {
            segment.clear();
            segment.extend(&joined[..joined_starts.first().copied().unwrap_or(joined.len())]);
            emit(b's', &segment);
        }
        if joined.is_empty() {
            emit(b's', MARKER);
        }
    }
}
