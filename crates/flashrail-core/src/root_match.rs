//! How the root list matches and scores a typed query (SECTION-CS-SORT, D257 to D267).
//!
//! Used by [`crate::registry::search_root`] alone. Every other caller (the window switcher, app
//! volume, the store, the emoji picker, the AI's tool, the file index) keeps
//! `flashrail_match::matcher`'s rules and its class order.
//!
//! **Points, per typed letter:** 1 where a word begins, 1 more at the text's first character, 1
//! when it directly follows the letter matched before it. **For the whole query:** from
//! [`WHOLE_WORD_FROM`] letters, 2 when the reading begins a word and stays inside the one
//! spelled word it begins (an unbroken run, or letters across a capital's hump: `pers` in
//! "PowerShell"), so a prefix outranks letters scattered over a sentence's words; 2 more when it
//! is one whole word of the text (the first word at any length, a later word from
//! [`WHOLE_WORD_FROM`] letters), and 1 more when that word is the whole text. The text's best
//! reading counts, whichever reading lists the row.
//!
//! **What lists a row by its text:** the typed letters in order, either one unbroken run that
//! begins a word (any length) or sits inside one ([`MID_WORD_FROM`] letters or more), or a first
//! letter where a word begins and every later letter where a word begins or at most `MAX_GAP`
//! characters after the letter before it. A typed space matches any later space, and the letter
//! typed after it must begin a word.
//!
//! The work per candidate is the query's length times the text's, on buffers the search reserves
//! once ([`Scratch`]); nothing is allocated per candidate.

use std::cmp::Ordering;

use flashrail_match::matcher::{lower_one, MAX_GAP};

/// An unbroken run inside a word lists a row from this many typed characters (D261).
pub const MID_WORD_FROM: usize = 2;
/// A keyword that starts with the query lists a row from this many typed characters; below it
/// only a keyword that is the query does.
pub const KEYWORD_FROM: usize = 3;
/// The whole-word bonus at a word after the first counts from this many letters (CS1 C1): an
/// article or a preposition inside a long sentence otherwise outranked an application that
/// starts with the letters.
pub const WHOLE_WORD_FROM: usize = 4;
/// Spaceless queries from this many letters only step into the same or immediately following
/// word (zero skipped words), preventing long sentences like Windows Settings labels from
/// falsely matching unrelated words (e.g. `"hiyori"` matching `"Hide your account profile
/// information"`, or `"youtube"` matching `"The distance your stylus can move between taps..."`).
pub const TIGHT_WORD_JUMPS_FROM: usize = 5;

const WORD_START: i16 = 1;
const FIRST_LETTER: i16 = 1;
const FOLLOWS: i16 = 1;
const IN_ONE_WORD: i16 = 2;
const WHOLE_WORD: i16 = 2;
const WHOLE_TITLE: i16 = 1;
const NONE: i16 = i16::MIN / 2;

/// Marks after which a word begins: `begins_a_word`'s, and the ones tags, triggers and bracketed
/// notes are written with (`#work`, `;sig`, "(Windows 7)").
fn separates(c: char) -> bool {
    matches!(
        c,
        ' ' | '-' | '_' | '.' | '/' | ':' | '#' | ';' | '!' | '@' | '(' | '[' | '"'
    )
}

/// Marks inside one word ("Wi-Fi", "Node.js", "don't"), read a second time without them.
fn joins(c: char) -> bool {
    matches!(c, '-' | '.' | '\'' | '\u{2019}')
}

/// Scripts written without spaces between words: every character begins one.
fn spaceless(c: char) -> bool {
    matches!(c as u32,
        0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0x3040..=0x30FF | 0xAC00..=0xD7AF
        | 0x0E00..=0x0EFF | 0x1780..=0x17FF | 0x1000..=0x109F)
}

/// Whether a word of `text` begins at `at`, as the root list reads words: the first character,
/// one after a separating mark, a capital after a lowercase letter, and every character of a
/// script without spaces.
pub fn begins_a_root_word(text: &[char], at: usize) -> bool {
    at == 0
        || separates(text[at - 1])
        || spaceless(text[at])
        || (text[at].is_uppercase() && text[at - 1].is_lowercase())
}

/// What was typed, folded once for the whole search.
#[derive(Clone, Debug)]
pub struct Needle {
    /// Trimmed, each character lowercased on its own (`İ` is `i`).
    pub chars: Vec<char>,
    /// The same without the joining marks, for the second reading.
    joined: Vec<char>,
    marks: bool,
    letters: usize,
}

impl Needle {
    pub fn new(query: &str) -> Needle {
        let chars: Vec<char> = query.trim().chars().map(lower_one).collect();
        let joined: Vec<char> = chars.iter().copied().filter(|c| !joins(*c)).collect();
        Needle {
            marks: joined.len() != chars.len(),
            letters: chars.iter().filter(|c| **c != ' ').count(),
            chars,
            joined,
        }
    }

    /// How many letters were typed, spaces not counted.
    pub fn letters(&self) -> usize {
        self.letters
    }

    pub fn is_empty(&self) -> bool {
        self.chars.is_empty()
    }
}

/// The buffers one search scores every candidate on, grown to the longest text and reused
/// (CS1 m4).
#[derive(Default)]
pub struct Scratch {
    text: Vec<char>,
    kept: Vec<usize>,
    lower: Vec<char>,
    starts: Vec<bool>,
    words: Vec<usize>,
    spelled: Vec<usize>,
    base: Vec<i16>,
    prev: Vec<i16>,
    cur: Vec<i16>,
    ok_prev: Vec<bool>,
    ok: Vec<bool>,
}

impl Scratch {
    /// `text` read into the buffers, all of it or (`joined`) less its joining marks: each kept
    /// character's place, its lowercase, whether it begins a word and its own points.
    fn read(&mut self, text: &str, joined: bool) {
        self.text.clear();
        self.text.extend(text.chars());
        self.lay_out(joined);
    }

    fn lay_out(&mut self, joined: bool) {
        self.kept.clear();
        if joined {
            self.kept
                .extend((0..self.text.len()).filter(|at| !joins(self.text[*at])));
        } else {
            self.kept.extend(0..self.text.len());
        }
        self.lower.clear();
        self.starts.clear();
        self.words.clear();
        self.spelled.clear();
        self.base.clear();
        let mut word_idx = 0usize;
        let mut spelled_idx = 0usize;
        for j in 0..self.kept.len() {
            let at = self.kept[j];
            self.lower.push(lower_one(self.text[at]));
            // A letter after a removed mark still begins a word, and also follows the one before.
            let after_removed_mark = j > 0
                && at - self.kept[j - 1] > 1
                && self.text[self.kept[j - 1] + 1..at]
                    .iter()
                    .any(|c| separates(*c));
            let start = begins_a_root_word(&self.text, at) || after_removed_mark;
            if start && self.text[at].is_alphanumeric() {
                word_idx += 1;
            }
            let new_spelled_word = j > 0
                && (after_removed_mark
                    || separates(self.text[at - 1])
                    || spaceless(self.text[at])
                    || spaceless(self.text[self.kept[j - 1]]));
            if new_spelled_word {
                spelled_idx += 1;
            }
            self.starts.push(start);
            self.words.push(word_idx);
            self.spelled.push(spelled_idx);
            self.base
                .push(if start { WORD_START } else { 0 } + if j == 0 { FIRST_LETTER } else { 0 });
        }
    }

    /// Whether the run of `needle` at kept place `at` is a whole word that earns the bonus.
    fn whole_word_at(&self, needle: &[char], letters: usize, at: usize) -> bool {
        let last = self.kept[at + needle.len() - 1];
        self.starts[at]
            && self
                .text
                .get(last + 1)
                .is_none_or(|next| !next.is_alphanumeric())
            && (at == 0 || letters >= WHOLE_WORD_FROM)
    }

    /// The points of the laid-out text's best reading of `needle`, when a reading lists it.
    fn points(&mut self, needle: &[char], letters: usize) -> Option<i16> {
        let (n, m) = (needle.len(), self.kept.len());
        if n == 0 || n > m {
            return None;
        }
        for row in [&mut self.prev, &mut self.cur] {
            row.clear();
            row.resize(m, NONE);
        }
        for row in [&mut self.ok_prev, &mut self.ok] {
            row.clear();
            row.resize(m, false);
        }
        let mut best = self.scattered(needle, 0, m);
        if best > NONE && letters >= WHOLE_WORD_FROM && !needle.contains(&' ') {
            let mut lo = 0;
            while lo < m {
                let hi = self.spelled_end(lo);
                let begins_here = (lo..hi).any(|j| self.starts[j] && self.lower[j] == needle[0]);
                if hi - lo >= n && begins_here {
                    let inside = self.scattered(needle, lo, hi);
                    if inside > NONE {
                        best = best.max(inside + IN_ONE_WORD);
                    }
                }
                lo = hi;
            }
        }
        for at in 0..=m - n {
            if self.lower[at..at + n] != *needle || (!self.starts[at] && n < MID_WORD_FROM) {
                continue;
            }
            let mut run: i16 = needle
                .iter()
                .enumerate()
                .filter(|(_, c)| **c != ' ')
                .map(|(d, _)| self.base[at + d])
                .sum::<i16>()
                + (n as i16 - 1) * FOLLOWS;
            if self.starts[at] && letters >= WHOLE_WORD_FROM {
                run += IN_ONE_WORD;
            }
            if self.whole_word_at(needle, letters, at) {
                run += WHOLE_WORD;
                if at == 0 && n == m {
                    run += WHOLE_TITLE;
                }
            }
            best = best.max(run);
        }
        (best > NONE).then_some(best)
    }

    /// Where the spelled word that holds kept place `lo` ends.
    fn spelled_end(&self, lo: usize) -> usize {
        let word = self.spelled[lo];
        (lo..self.kept.len())
            .find(|j| self.spelled[*j] != word)
            .unwrap_or(self.kept.len())
    }

    /// The best sum of a reading of `needle` that lies in kept places `lo..hi`, or `NONE` when
    /// no reading there lists the text.
    fn scattered(&mut self, needle: &[char], lo: usize, hi: usize) -> i16 {
        self.prev[lo..hi].fill(NONE);
        self.ok_prev[lo..hi].fill(false);
        let tight_words = needle.len() >= TIGHT_WORD_JUMPS_FROM && !needle.contains(&' ');
        if tight_words {
            for (i, &want) in needle.iter().enumerate() {
                self.cur[lo..hi].fill(NONE);
                let mut prev_word_best = NONE;
                let mut this_word_best = NONE;
                for j in lo..hi {
                    if i > 0 && j > lo && self.words[j] != self.words[j - 1] {
                        prev_word_best = this_word_best;
                        this_word_best = NONE;
                    }
                    if j >= lo + i && self.lower[j] == want {
                        let own = self.base[j];
                        if i == 0 {
                            if self.starts[j] {
                                self.cur[j] = own;
                            }
                        } else if self.starts[j] {
                            // Word-start jump: only from the same or immediately preceding word
                            // (zero skipped words), with FOLLOWS bonus if directly adjacent.
                            let mut top = prev_word_best.max(this_word_best);
                            if self.prev[j - 1] > NONE && self.prev[j - 1] + FOLLOWS > top {
                                top = self.prev[j - 1] + FOLLOWS;
                            }
                            if top > NONE {
                                self.cur[j] = top + own;
                            }
                        } else {
                            // Mid-word step: stay within MAX_GAP inside the same word (never
                            // cross a word boundary into the middle of another word).
                            let mut top = NONE;
                            for k in j.saturating_sub(1 + MAX_GAP).max(lo)..j {
                                if self.words[k] == self.words[j] && self.prev[k] > NONE {
                                    let cand = self.prev[k] + if k + 1 == j { FOLLOWS } else { 0 };
                                    if cand > top {
                                        top = cand;
                                    }
                                }
                            }
                            if top > NONE {
                                self.cur[j] = top + own;
                            }
                        }
                    }
                    if i > 0 {
                        this_word_best = this_word_best.max(self.prev[j]);
                    }
                }
                std::mem::swap(&mut self.prev, &mut self.cur);
            }
            self.prev[lo..hi].iter().copied().max().unwrap_or(NONE)
        } else {
            for (i, &want) in needle.iter().enumerate() {
                self.cur[lo..hi].fill(NONE);
                self.ok[lo..hi].fill(false);
                let after_space = i > 0 && needle[i - 1] == ' ';
                // The best sum ending two or more places back, and whether any listing reading ends
                // before this place.
                let mut run_max = NONE;
                let mut any_ok = false;
                for j in lo..hi {
                    if j >= lo + 2 && i > 0 && self.prev[j - 2] > run_max {
                        run_max = self.prev[j - 2];
                    }
                    if j >= lo + i && self.lower[j] == want && !(after_space && !self.starts[j]) {
                        let own = if want == ' ' { 0 } else { self.base[j] };
                        if i == 0 {
                            self.cur[j] = own;
                            self.ok[j] = self.starts[j];
                        } else {
                            let mut top = run_max;
                            if self.prev[j - 1] > NONE && self.prev[j - 1] + FOLLOWS > top {
                                top = self.prev[j - 1] + FOLLOWS;
                            }
                            if top > NONE {
                                self.cur[j] = top + own;
                            }
                            self.ok[j] = if self.starts[j] || want == ' ' {
                                any_ok
                            } else {
                                self.ok_prev[j.saturating_sub(1 + MAX_GAP).max(lo)..j]
                                    .iter()
                                    .any(|ok| *ok)
                            };
                        }
                    }
                    if i > 0 {
                        any_ok |= self.ok_prev[j];
                    }
                }
                std::mem::swap(&mut self.prev, &mut self.cur);
                std::mem::swap(&mut self.ok_prev, &mut self.ok);
            }
            if self.ok_prev[lo..hi].iter().any(|ok| *ok) {
                self.prev[lo..hi].iter().copied().max().unwrap_or(NONE)
            } else {
                NONE
            }
        }
    }

    /// D267 a: the best whole-word run of `needle`, scored as though it were the whole text.
    fn as_whole_title(&self, needle: &[char], letters: usize) -> Option<i16> {
        let (n, m) = (needle.len(), self.kept.len());
        if n == 0 || n > m {
            return None;
        }
        (0..=m - n)
            .filter(|at| {
                self.lower[*at..*at + n] == *needle && self.whole_word_at(needle, letters, *at)
            })
            .map(|at| {
                (0..n)
                    .map(|d| if self.starts[at + d] { WORD_START } else { 0 })
                    .sum::<i16>()
                    + FIRST_LETTER
                    + (n as i16 - 1) * FOLLOWS
                    + if letters >= WHOLE_WORD_FROM {
                        IN_ONE_WORD
                    } else {
                        0
                    }
                    + WHOLE_WORD
                    + WHOLE_TITLE
            })
            .max()
    }
}

/// The points of `text`'s best reading of what was typed, when a reading lists it (module doc);
/// `None` when nothing does.
pub fn root_points(needle: &Needle, text: &str, scratch: &mut Scratch) -> Option<i16> {
    let first = *needle.chars.first()?;
    // Most candidates do not hold the first letter at all, and are let go before any work.
    if !needle.marks && !text.chars().any(|c| lower_one(c) == first) {
        return None;
    }
    scratch.read(text, false);
    let mut best = scratch.points(&needle.chars, needle.letters);
    if needle.marks || scratch.text.iter().any(|c| joins(*c)) {
        scratch.lay_out(true);
        if let Some(other) = scratch.points(&needle.joined, needle.letters) {
            best = Some(best.map_or(other, |best| best.max(other)));
        }
    }
    best
}

/// D267 a: the points of `text`'s best reading of the query as one whole word that earns the
/// bonus, scored as though that word were the whole text; `None` when it holds no such word. A
/// switch takes these, so it leads every page that holds its word, one named it included.
pub fn as_whole_title(needle: &Needle, text: &str, scratch: &mut Scratch) -> Option<i16> {
    scratch.read(text, false);
    let mut best = scratch.as_whole_title(&needle.chars, needle.letters);
    if needle.marks || scratch.text.iter().any(|c| joins(*c)) {
        scratch.lay_out(true);
        if let Some(other) = scratch.as_whole_title(&needle.joined, needle.letters) {
            best = Some(best.map_or(other, |best| best.max(other)));
        }
    }
    best
}

/// The points `letters` typed letters earn as the first whole word of a longer title ("code" in
/// "Code Insiders"): the most an application's usage lifts it to (D277).
pub fn first_whole_word(letters: i16) -> i16 {
    let letters = letters.max(1);
    WORD_START
        + FIRST_LETTER
        + (letters - 1) * FOLLOWS
        + if letters >= WHOLE_WORD_FROM as i16 {
            IN_ONE_WORD
        } else {
            0
        }
        + WHOLE_WORD
}

/// The characters of `text` to underline: those of the best-scoring reading that lists it (CS1
/// m1), so the letters marked are the ones the row was scored by. An unbroken run that lists it
/// wins a tie. Both readings of a title with joining marks are asked, the better one kept.
/// Asked for the rows returned only, after the cut, so it may allocate.
pub fn highlight(needle: &Needle, text: &str) -> Vec<usize> {
    let mut scratch = Scratch::default();
    let mut best: Option<(i16, Vec<usize>)> = None;
    for joined in [false, true] {
        let typed = if joined {
            &needle.joined
        } else {
            &needle.chars
        };
        if joined && !needle.marks && !text.chars().any(joins) {
            break;
        }
        scratch.read(text, joined);
        if let Some(found) = reading(&scratch, typed, needle.letters) {
            if best.as_ref().is_none_or(|(points, _)| found.0 > *points) {
                best = Some(found);
            }
        }
    }
    best.map(|(_, places)| places).unwrap_or_default()
}

/// The best-scoring reading of `needle` that lists the laid-out text: its points and the
/// characters it lands on. An unbroken run (with its whole-word bonus) against the best
/// scattered reading, each place keeping the earlier place that gave it its best sum, followed
/// back from the best last place.
fn reading(s: &Scratch, needle: &[char], letters: usize) -> Option<(i16, Vec<usize>)> {
    let (n, m) = (needle.len(), s.kept.len());
    if n == 0 || n > m {
        return None;
    }
    let letters_of = |places: &[usize]| -> Vec<usize> {
        places
            .iter()
            .enumerate()
            .filter(|(i, _)| needle[*i] != ' ')
            .map(|(_, j)| s.kept[*j])
            .collect()
    };
    let own = |i: usize, j: usize| if needle[i] == ' ' { 0 } else { s.base[j] };

    let run = (0..=m - n)
        .filter(|at| s.lower[*at..*at + n] == *needle && (s.starts[*at] || n >= MID_WORD_FROM))
        .map(|at| {
            let mut points: i16 =
                (0..n).map(|d| own(d, at + d)).sum::<i16>() + (n as i16 - 1) * FOLLOWS;
            if s.starts[at] && letters >= WHOLE_WORD_FROM {
                points += IN_ONE_WORD;
            }
            if s.whole_word_at(needle, letters, at) {
                points += WHOLE_WORD;
                if at == 0 && n == m {
                    points += WHOLE_TITLE;
                }
            }
            (points, std::cmp::Reverse(at))
        })
        .max();

    let mut scattered = scattered_reading(s, needle, 0, m);
    if scattered.is_some() && letters >= WHOLE_WORD_FROM && !needle.contains(&' ') {
        let mut lo = 0;
        while lo < m {
            let hi = s.spelled_end(lo);
            if hi - lo >= n {
                if let Some((points, places)) = scattered_reading(s, needle, lo, hi) {
                    let points = points + IN_ONE_WORD;
                    if scattered.as_ref().is_none_or(|(best, _)| points > *best) {
                        scattered = Some((points, places));
                    }
                }
            }
            lo = hi;
        }
    }

    match (run, scattered) {
        (Some((points, std::cmp::Reverse(at))), scattered)
            if scattered.as_ref().is_none_or(|(best, _)| points >= *best) =>
        {
            Some((points, letters_of(&(at..at + n).collect::<Vec<_>>())))
        }
        (_, Some((points, places))) => Some((points, letters_of(&places))),
        _ => None,
    }
}

/// The best-scoring listing reading of `needle` that lies in kept places `lo..hi`: its sum and
/// the kept places it lands on, each place keeping the earlier place that gave it its best sum,
/// followed back from the best last place.
fn scattered_reading(
    s: &Scratch,
    needle: &[char],
    lo: usize,
    hi: usize,
) -> Option<(i16, Vec<usize>)> {
    let (n, m) = (needle.len(), s.kept.len());
    let own = |i: usize, j: usize| if needle[i] == ' ' { 0 } else { s.base[j] };
    // The best sum of a listing reading of the first `i + 1` typed characters ending at each
    // place, and the place before it on that reading.
    let mut sum = vec![vec![NONE; m]; n];
    let mut from = vec![vec![usize::MAX; m]; n];
    for j in lo..hi {
        if s.lower[j] == needle[0] && s.starts[j] {
            sum[0][j] = own(0, j);
        }
    }
    let tight_words = needle.len() >= TIGHT_WORD_JUMPS_FROM && !needle.contains(&' ');
    for i in 1..n {
        for j in (lo + i)..hi {
            if s.lower[j] != needle[i] || (needle[i - 1] == ' ' && !s.starts[j]) {
                continue;
            }
            let first = if s.starts[j] || needle[i] == ' ' {
                lo
            } else {
                j.saturating_sub(1 + MAX_GAP).max(lo)
            };
            for k in first..j {
                if sum[i - 1][k] == NONE {
                    continue;
                }
                if tight_words {
                    if s.starts[j] {
                        if s.words[j] > s.words[k] + 1 {
                            continue;
                        }
                    } else if s.words[k] != s.words[j] {
                        continue;
                    }
                }
                let follows = if k + 1 == j { FOLLOWS } else { 0 };
                let total = sum[i - 1][k] + follows + own(i, j);
                if total > sum[i][j] {
                    sum[i][j] = total;
                    from[i][j] = k;
                }
            }
        }
    }
    let end = (lo..hi)
        .filter(|j| sum[n - 1][*j] > NONE)
        .max_by_key(|j| (sum[n - 1][*j], std::cmp::Reverse(*j)))?;
    let mut places = vec![end];
    for i in (1..n).rev() {
        let before = from[i][*places.last()?];
        places.push(before);
    }
    places.reverse();
    Some((sum[n - 1][end], places))
}

/// Whether `keyword` lists a row: it is the query, or (from [`KEYWORD_FROM`] characters) it
/// starts with it. Compared one character at a time; nothing is built.
/// A tag or a trigger counts from after its mark too: `work` reaches `#work`, `sig` `;sig`.
pub fn keyword_hit(needle: &Needle, keyword: &str) -> bool {
    let unmarked = keyword.trim_start_matches(|c: char| c != ' ' && separates(c));
    starts_keyword(needle, keyword)
        || (unmarked.len() != keyword.len() && starts_keyword(needle, unmarked))
}

fn starts_keyword(needle: &Needle, keyword: &str) -> bool {
    let mut letters = keyword.chars().map(lower_one);
    for typed in &needle.chars {
        if letters.next() != Some(*typed) {
            return false;
        }
    }
    needle.chars.len() >= KEYWORD_FROM || letters.next().is_none()
}

/// Whether the query, from [`KEYWORD_FROM`] characters, is an unbroken run beginning a word of
/// `body`: a snippet's text is prose, so nothing looser counts.
pub fn body_hit(needle: &Needle, body: &str) -> bool {
    if needle.chars.len() < KEYWORD_FROM {
        return false;
    }
    let text: Vec<char> = body.chars().collect();
    let n = needle.chars.len();
    text.len() >= n
        && (0..=text.len() - n).any(|at| {
            begins_a_root_word(&text, at)
                && text[at..at + n]
                    .iter()
                    .zip(&needle.chars)
                    .all(|(c, typed)| lower_one(*c) == *typed)
        })
}

/// The words of `text`, lowercased, split at anything that is not a letter or a digit.
fn words(text: &str) -> impl Iterator<Item = impl Iterator<Item = char> + Clone + '_> + '_ {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(|word| word.chars().map(lower_one))
}

/// A phrase across fields: two words or more, each of [`KEYWORD_FROM`] letters or more, each
/// landing at the start of a word of the title, as a whole word of a keyword, or as a whole word
/// of `area` (a Windows settings page's, which is its subtitle).
pub fn phrase_hit(
    needle: &Needle,
    title: &str,
    keywords: &[String],
    tuning: &str,
    area: Option<&str>,
) -> bool {
    // One word is no phrase: answered before anything is built, since this is asked of every
    // row no title or keyword found (CS1 m4).
    if !needle.chars.contains(&' ') {
        return false;
    }
    let typed: String = needle.chars.iter().collect();
    let asked: Vec<&str> = typed.split_whitespace().collect();
    if asked.len() < 2 || asked.iter().any(|word| word.chars().count() < KEYWORD_FROM) {
        return false;
    }
    let whole_word_of =
        |field: &str, word: &str| words(field).any(|letters| letters.eq(word.chars()));
    asked.iter().all(|word| {
        words(title).any(|mut letters| word.chars().all(|c| letters.next() == Some(c)))
            || keywords.iter().any(|keyword| whole_word_of(keyword, word))
            || tuning
                .split(';')
                .any(|keyword| whole_word_of(keyword, word))
            || area.is_some_and(|area| whole_word_of(area, word))
    })
}

/// A character for A to Z: a Latin letter's accent dropped, then lowercased.
fn fold(c: char) -> char {
    // Most titles are ASCII, and this runs for every character the sort compares.
    if c.is_ascii() {
        return c.to_ascii_lowercase();
    }
    let base = match c as u32 {
        0xC0..=0xC5 => 'A',
        0xC7 => 'C',
        0xC8..=0xCB => 'E',
        0xCC..=0xCF => 'I',
        0xD0 => 'D',
        0xD1 => 'N',
        0xD2..=0xD6 | 0xD8 => 'O',
        0xD9..=0xDC => 'U',
        0xDD => 'Y',
        0xE0..=0xE5 => 'a',
        0xE7 => 'c',
        0xE8..=0xEB => 'e',
        0xEC..=0xEF => 'i',
        0xF0 => 'd',
        0xF1 => 'n',
        0xF2..=0xF6 | 0xF8 => 'o',
        0xF9..=0xFC => 'u',
        0xFD | 0xFF => 'y',
        0x100..=0x105 => 'a',
        0x106..=0x10D => 'c',
        0x10E..=0x111 => 'd',
        0x112..=0x11B => 'e',
        0x11C..=0x123 => 'g',
        0x124..=0x127 => 'h',
        0x128..=0x131 => 'i',
        0x134..=0x135 => 'j',
        0x136..=0x138 => 'k',
        0x139..=0x142 => 'l',
        0x143..=0x14B => 'n',
        0x14C..=0x151 => 'o',
        0x154..=0x159 => 'r',
        0x15A..=0x161 | 0x17F => 's',
        0x162..=0x167 => 't',
        0x168..=0x173 => 'u',
        0x174..=0x175 => 'w',
        0x176..=0x178 => 'y',
        0x179..=0x17E => 'z',
        _ => c,
    };
    lower_one(base)
}

/// Whether `c` is a combining mark, dropped by A to Z (a title written decomposed).
fn combining(c: char) -> bool {
    matches!(c as u32, 0x300..=0x36F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF)
}

/// A to Z as the root list sorts it (SECTION-CS-SORT 2.3 step 7): case and Latin accents
/// folded, combining marks dropped, and a run of digits compared as a number. Compared lazily,
/// character by character; no folded string is built.
pub fn a_to_z(a: &str, b: &str) -> Ordering {
    let mut a = a.chars().filter(|c| !combining(*c)).map(fold).peekable();
    let mut b = b.chars().filter(|c| !combining(*c)).map(fold).peekable();
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let (x, y) = (number(&mut a), number(&mut b));
                let (x, y) = (x.trim_start_matches('0'), y.trim_start_matches('0'));
                let order = x.len().cmp(&y.len()).then_with(|| x.cmp(y));
                if order != Ordering::Equal {
                    return order;
                }
            }
            (Some(x), Some(y)) => {
                if x != y {
                    return x.cmp(&y);
                }
                a.next();
                b.next();
            }
        }
    }
}

/// The run of digits `letters` is at, taken.
fn number(letters: &mut std::iter::Peekable<impl Iterator<Item = char>>) -> String {
    let mut digits = String::new();
    while let Some(digit) = letters.next_if(char::is_ascii_digit) {
        digits.push(digit);
    }
    digits
}

#[cfg(test)]
mod tests {
    use super::*;

    fn points(query: &str, text: &str) -> Option<i16> {
        root_points(&Needle::new(query), text, &mut Scratch::default())
    }

    #[test]
    fn the_sums_by_how_the_query_lands() {
        // Word-start matches of >= 4 letters inside one word earn IN_ONE_WORD (+2), keeping
        // prefixes strictly above scattered sentence matches.
        assert_eq!(points("code", "Code"), Some(10));
        assert_eq!(points("code", "Code Insiders"), Some(9));
        assert_eq!(points("code", "Find Bugs in Code"), Some(8));
        assert_eq!(points("code", "Codec Pack"), Some(7));
        assert_eq!(points("code", "My Codec"), Some(6));
        assert_eq!(points("code", "Barcode Reader"), Some(3));
        assert_eq!(points("ch", "Clipboard History"), Some(3));
        assert_eq!(points("f", "Notepad"), None);
        assert_eq!(points("f", "7-Zip File Manager"), Some(1));
    }

    #[test]
    fn contiguous_prefix_beats_scattered_sentence_on_clip() {
        let clip_settings = points("clip", "Clipboard settings").expect("matches");
        let clear_clip = points("clip", "Clear clipboard data").expect("matches");
        let scattered =
            points("clip", "Change what the lid does when on battery power").expect("matches");
        assert!(
            clip_settings > clear_clip && clear_clip > scattered,
            "expected Clipboard settings ({clip_settings}) > Clear clipboard data ({clear_clip}) > scattered ({scattered})"
        );
    }

    #[test]
    fn letters_across_a_hump_inside_one_word_count_as_a_prefix() {
        assert_eq!(
            points("pers", "PowerShell 7"),
            points("pers", "Personalization")
        );
        assert_eq!(points("pers", "PowerShell 7"), Some(7));
        assert_eq!(points("pers", "Developer PowerShell for VS 2022"), Some(6));
        assert_eq!(
            points("pers", "Power Settings"),
            Some(4),
            "letters spread over two spelled words are not one word"
        );
        assert_eq!(points("pwsh", "PowerShell"), Some(6));
        for (q, title) in [
            ("pers", "PowerShell 7"),
            ("pers", "Developer PowerShell for VS 2022"),
            ("pers", "Power Settings"),
            ("local", "LocalSend"),
            ("pwsh", "PowerShell"),
        ] {
            let needle = Needle::new(q);
            let mut scratch = Scratch::default();
            scratch.read(title, false);
            let fast = scratch.points(&needle.chars, needle.letters);
            let traced = reading(&scratch, &needle.chars, needle.letters).map(|(pts, _)| pts);
            assert_eq!(fast, traced, "points vs reading for {q} on {title}");
        }
    }

    #[test]
    fn the_usage_bound_is_a_typed_first_whole_word() {
        assert_eq!(points("code", "Code Insiders"), Some(first_whole_word(4)));
        assert_eq!(
            points("local", "Local Security Policy"),
            Some(first_whole_word(5))
        );
        assert_eq!(points("abc", "Abc Def"), Some(first_whole_word(3)));
    }

    #[test]
    fn the_best_reading_scores() {
        assert_eq!(
            points("pow", "Run programs made for previous versions of Windows"),
            Some(3)
        );
        assert_eq!(points("pers", "PowerShell 7"), Some(7));
        assert_eq!(
            points("code", "ImageMagick (color depth=q16) (Ubuntu)"),
            Some(4)
        );
    }

    #[test]
    fn a_turkish_capital_i_title_starts_with_i() {
        assert_eq!(points("i", "\u{130}nternet Se\u{e7}enekleri"), Some(2));
    }

    #[test]
    fn letters_far_apart_list_nothing() {
        assert_eq!(points("de", "Disk Cleanup"), None);
        assert_eq!(points("ch", "Center Third"), None);
    }

    #[test]
    fn a_to_z_folds_accents_and_reads_numbers() {
        assert_eq!(
            a_to_z("Move to Desktop 9", "Move to Desktop 10"),
            Ordering::Less
        );
        assert_eq!(a_to_z("\u{c9}diteur", "Zoom"), Ordering::Less);
        assert_eq!(a_to_z("FanControl", "ffmpeg"), Ordering::Less);
        assert_eq!(a_to_z("ffmpeg", "File Explorer"), Ordering::Less);
    }

    #[test]
    fn a_highlight_marks_the_letters_typed() {
        assert_eq!(
            highlight(&Needle::new("wifi"), "Turn Wi-Fi Off"),
            vec![5, 6, 8, 9]
        );
        assert_eq!(highlight(&Needle::new("vh"), "View History"), vec![0, 5]);
        assert_eq!(highlight(&Needle::new("pad"), "Notepad"), vec![4, 5, 6]);
    }

    /// CS1 m1: the letters marked are the reading the row was scored by. "Windows" and
    /// "Firewall" give `wifi` 5 points; "write" and "file" give it 3, and are the last reading.
    #[test]
    fn a_highlight_marks_the_reading_that_scored() {
        let title = "Windows Firewall rules write file";
        assert_eq!(points("wifi", title), Some(5));
        assert_eq!(highlight(&Needle::new("wifi"), title), vec![0, 1, 8, 9]);
    }

    #[test]
    fn long_single_word_queries_reject_scattered_multi_word_sentences() {
        // Long single-word queries must not falsely match unrelated multi-word Windows Settings
        // sentences by skipping intervening words or jumping across a space mid-word.
        assert_eq!(
            points("hiyori", "Hide your account profile information"),
            None
        );
        assert!(highlight(
            &Needle::new("hiyori"),
            "Hide your account profile information"
        )
        .is_empty());
        assert_eq!(
            points(
                "youtube",
                "The distance your stylus can move between taps when you double-tap"
            ),
            None
        );
        assert_eq!(
            points(
                "discord",
                "The distance your finger can move between taps when you double-tap"
            ),
            None
        );
        assert_eq!(points("anime", "Date and Time"), None);

        // Adjacent-word abbreviations, punctuation/connector-separated words (`&`, dashes, parens),
        // and CamelCase still match, and fast DP `points` matches traceback `reading` score-for-score.
        for (q, title) in [
            ("vscode", "Visual Studio Code"),
            ("winver", "Windows Version"),
            ("taskmgr", "Task Manager"),
            ("pwshell", "PowerShell 7"),
            ("ps7x64", "PowerShell 7 (x64)"),
            ("datetime", "Date & time settings"),
            ("netint", "Network & internet"),
            ("btdev", "Bluetooth & devices"),
            ("privsec", "Privacy & security"),
            ("timelang", "Time & language"),
            ("foobar", "Foo (Bar)"),
            ("foobar", "Foo - Bar"),
            ("foobar", "Foo  Bar"),
            ("foobar", "Foo & Bar"),
            ("foo&bar", "Foo & Bar"),
            ("foobar", "Foo \u{2014} Bar"),
            ("paintnet", "Paint.NET"),
            ("paint.net", "Paint.NET"),
        ] {
            let needle = Needle::new(q);
            let mut scratch = Scratch::default();
            let p = root_points(&needle, title, &mut scratch);
            let h = highlight(&needle, title);
            assert!(p.is_some(), "{q} should still match {title}");
            assert_eq!(
                h.len(),
                needle.letters(),
                "{q} highlight should match all letters in {title}"
            );
            scratch.read(title, false);
            let p_raw = scratch.points(&needle.chars, needle.letters);
            let r_raw = reading(&scratch, &needle.chars, needle.letters).map(|(pts, _)| pts);
            assert_eq!(
                p_raw, r_raw,
                "points vs reading mismatch for {q} on {title}"
            );
        }
    }
}
