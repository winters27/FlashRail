//! A file query parsed once, and the class `match_file` gives a name, without its per-name work.
//!
//! [`crate::matcher::match_file`] splits and lowercases the query again for every name it judges,
//! and [`crate::matcher::match_name`] collects each name into two vectors of characters. The file
//! index judges many names a query, so its words are parsed here once, and an ASCII word on an
//! ASCII name of at most [`BYTES`] bytes follows `match_name`'s steps over bytes on the stack.
//! Every other pair goes to `match_name` itself. `tests/prepared.rs` holds every answer here equal
//! to `match_name`'s and `matches_file`'s.

use crate::derive::WordSig;
use crate::matcher::{join_words, match_name, MatchClass, MAX_GAP};

/// The longest name, in bytes, the byte path takes; a longer one goes to `match_name`.
pub const BYTES: usize = 256;

/// One typed word, lowercased as `match_file` lowercases it.
pub struct Word {
    /// Its characters.
    pub lower: Vec<char>,
    /// The same without the marks that join one word (`-`, `.`, `'`, `’`).
    pub joined: Vec<char>,
    ascii: bool,
    bytes: Vec<u8>,
    jbytes: Vec<u8>,
    /// Its test on a name's signature columns ([`crate::derive::signature`]).
    pub sig: WordSig,
}

/// A mark `join_words` drops, in an ASCII name.
#[inline]
fn mark(byte: u8) -> bool {
    matches!(byte, b'-' | b'.' | b'\'')
}

/// Whether `at` begins a word of the ASCII name `h`, as `begins_a_word` asks it.
#[inline]
fn begins(h: &[u8], at: usize) -> bool {
    at == 0
        || matches!(h[at - 1], b' ' | b'-' | b'_' | b'.' | b'/' | b':')
        || (h[at].is_ascii_uppercase() && h[at - 1].is_ascii_lowercase())
}

impl Word {
    /// A word from its lowercase characters.
    pub fn new(lower: Vec<char>) -> Self {
        let joined = join_words(&lower).0;
        let ascii = lower.iter().all(char::is_ascii);
        let to_bytes = |chars: &[char]| -> Vec<u8> {
            if ascii {
                chars.iter().map(|&c| c as u8).collect()
            } else {
                Vec::new()
            }
        };
        Word {
            ascii,
            bytes: to_bytes(&lower),
            jbytes: to_bytes(&joined),
            sig: WordSig::new(&lower),
            lower,
            joined,
        }
    }

    /// Whether the byte path answers for this name.
    #[inline]
    fn by_bytes(&self, name: &str) -> bool {
        self.ascii && !self.bytes.is_empty() && name.len() <= BYTES && name.is_ascii()
    }

    /// The name's bytes, the same lowercased, and its count of joining marks, handed to `then`.
    #[inline]
    fn lowered<R>(&self, name: &str, then: impl FnOnce(&[u8], &[u8], usize) -> R) -> R {
        let h = name.as_bytes();
        let mut l = [0u8; BYTES];
        let mut marks = 0;
        for (low, &byte) in l.iter_mut().zip(h) {
            *low = byte.to_ascii_lowercase();
            marks += usize::from(mark(byte));
        }
        then(h, &l[..h.len()], marks)
    }

    /// `match_name`'s exact and word classes, by bytes: the name whole, a run that begins a word,
    /// then the same with the joining marks taken out of both.
    #[inline]
    fn word_part(&self, h: &[u8], l: &[u8], marks: usize) -> Option<MatchClass> {
        let n = &self.bytes[..];
        if l == n {
            return Some(MatchClass::ExactTitle);
        }
        if n.len() <= l.len() {
            for at in 0..=l.len() - n.len() {
                if l[at] == n[0] && l[at..at + n.len()] == *n && begins(h, at) {
                    return Some(MatchClass::TitleWord);
                }
            }
        }
        if marks > 0 || self.jbytes.len() != n.len() {
            let (mut joined, mut from, mut len) = ([0u8; BYTES], [0u8; BYTES], 0usize);
            for (at, &byte) in l.iter().enumerate() {
                if !mark(byte) {
                    joined[len] = byte;
                    from[len] = at as u8;
                    len += 1;
                }
            }
            let (joined, jn) = (&joined[..len], &self.jbytes[..]);
            if joined == jn {
                return Some(MatchClass::ExactTitle);
            }
            if !jn.is_empty() && jn.len() <= len {
                // The first occurrence alone is asked, as `find_run` answers it.
                let first = (0..=len - jn.len())
                    .find(|&at| joined[at] == jn[0] && joined[at..at + jn.len()] == *jn);
                if first.is_some_and(|at| begins(h, usize::from(from[at]))) {
                    return Some(MatchClass::TitleWord);
                }
            }
        }
        None
    }

    /// `match_name`'s lower classes, by bytes: initials, then the scattered match by each
    /// character's first occurrence, which is no match where a run lies in the middle of a word.
    #[inline]
    fn rest(&self, h: &[u8], l: &[u8]) -> Option<MatchClass> {
        let n = &self.bytes[..];
        let mut placed = 0;
        for at in 0..h.len() {
            if l[at] == n[placed] && begins(h, at) {
                placed += 1;
                if placed == n.len() {
                    return Some(MatchClass::TitleWordStarts);
                }
            }
        }
        let (mut from, mut previous) = (0usize, 0usize);
        let (mut all_begin, mut first_begins, mut widest) = (true, false, 0usize);
        for (k, &want) in n.iter().enumerate() {
            let found = from + l[from..].iter().position(|&byte| byte == want)?;
            let here = begins(h, found);
            if k == 0 {
                first_begins = here;
            } else {
                widest = widest.max(found - previous - 1);
            }
            all_begin &= here;
            previous = found;
            from = found + 1;
        }
        if all_begin {
            return Some(MatchClass::TitleWordStarts);
        }
        if !first_begins || widest > MAX_GAP {
            return None;
        }
        // A run in the middle of a word is `TitleSubstring`, which is no match, and never a
        // scattered one.
        let run = n.len() <= l.len()
            && (0..=l.len() - n.len()).any(|at| l[at] == n[0] && l[at..at + n.len()] == *n);
        (!run).then_some(MatchClass::TitleSubsequence)
    }

    /// The word's class in one name, `TitleSubstring` left out: `match_name`'s, filtered as
    /// `match_file` filters it.
    pub fn class(&self, name: &str) -> Option<MatchClass> {
        if self.by_bytes(name) {
            return self.lowered(name, |h, l, marks| {
                self.word_part(h, l, marks).or_else(|| self.rest(h, l))
            });
        }
        let (class, _) = match_name(&self.lower, name)?;
        (class != MatchClass::TitleSubstring).then_some(class)
    }

    /// Whether the word begins a word of a tail component: `ExactTitle` or `TitleWord` there, as
    /// `match_file` asks of each of the two folders above a name.
    pub fn begins_in(&self, component: &str) -> bool {
        if self.by_bytes(component) {
            return self
                .lowered(component, |h, l, marks| self.word_part(h, l, marks))
                .is_some();
        }
        match_name(&self.lower, component).is_some_and(|(class, _)| class <= MatchClass::TitleWord)
    }

    /// Whether the name is the word exactly, `match_name`'s `ExactTitle`: the same text, or the
    /// same once the joining marks are out and no run begins a word first.
    pub fn is_exact(&self, name: &str) -> bool {
        if !self.by_bytes(name) {
            return matches!(match_name(&self.lower, name), Some((MatchClass::ExactTitle, _)));
        }
        let (h, n) = (name.as_bytes(), &self.bytes[..]);
        if h.len() == n.len() && h.eq_ignore_ascii_case(n) {
            return true;
        }
        if h.len() < self.jbytes.len() {
            return false;
        }
        let mut marks = 0;
        let mut want = self.jbytes.iter();
        for &byte in h {
            if mark(byte) {
                marks += 1;
            } else if want.next() != Some(&byte.to_ascii_lowercase()) {
                return false;
            }
        }
        // A run at a word start is asked before the joined forms: `foo` on `foo-` is a word.
        want.next().is_none()
            && (marks > 0 || self.jbytes.len() != n.len())
            && self.class(name) == Some(MatchClass::ExactTitle)
    }
}

/// A typed query, parsed once for every name it is asked of.
pub struct FileQuery {
    /// The text, trimmed.
    pub text: String,
    /// Its words, split at whitespace, each lowercased.
    pub words: Vec<Word>,
    /// The whole text lowercased at once, as `match_file`'s whole-text test reads it.
    pub whole: Word,
    /// Every word is one word once its joining marks are out (`0 0`, `wi-fi wifi`): the one-word
    /// name is then an exact match too.
    pub repeat: bool,
}

impl FileQuery {
    pub fn new(text: &str) -> Self {
        let text = text.trim().to_string();
        let words: Vec<Word> = text
            .split_whitespace()
            .map(|word| Word::new(word.to_lowercase().chars().collect()))
            .collect();
        let repeat =
            words.len() > 1 && words.windows(2).all(|pair| pair[0].joined == pair[1].joined);
        FileQuery {
            whole: Word::new(text.to_lowercase().chars().collect()),
            words,
            text,
            repeat,
        }
    }

    /// `match_file`'s class of a name. `tail` says whether a word begins a word of one of the two
    /// folders above it ([`Word::begins_in`] on each), and is asked only of a word the name does
    /// not hold at `TitleWord` or better.
    pub fn class(&self, name: &str, mut tail: impl FnMut(&Word) -> bool) -> Option<MatchClass> {
        match self.words.len() {
            0 => return None,
            1 => return self.words[0].class(name),
            _ => {}
        }
        if self.whole.is_exact(name) {
            return Some(MatchClass::ExactTitle);
        }
        let (mut in_name, mut worst) = (false, MatchClass::ExactTitle);
        for word in &self.words {
            let class = match word.class(name) {
                Some(class) if class <= MatchClass::TitleWord => {
                    in_name = true;
                    class
                }
                other => {
                    in_name |= other.is_some();
                    if tail(word) {
                        MatchClass::TitleWord
                    } else {
                        other?
                    }
                }
            };
            worst = worst.max(class);
        }
        in_name.then_some(worst)
    }
}
