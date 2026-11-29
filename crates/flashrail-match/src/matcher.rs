//! How a query matches a name: the classes every row ranks by, and the file index's own rule
//! on top of them.
//!
//! Moved without change from `flashrail-core`'s `registry.rs` (`match_name`, `MatchClass` and
//! the helpers they call) and `catalog.rs` (`matches`, `key`, `word_starts`), so the catalog,
//! the launcher's rows, the file index and its reference model all judge with one copy. Only
//! the visibility of the helpers the registry also calls changed.

// ---------------------------------------------------------------- matching

/// Subsequence match with positional scoring, in the spirit of fzf.
///
/// Returns the score and the matched indices, or `None` if the query is not a
/// subsequence of the haystack at all.
///
/// The weighting is what makes a launcher feel like it reads your mind:
/// consecutive characters and word starts are worth far more than scattered
/// hits, so "vh" finds "View History" ahead of anything that merely contains a
/// v and an h.
/// The same, against a needle prepared once for the whole search.
///
/// Preparing it per candidate is what this exists to avoid. Lowercasing the
/// query and collecting it into a vector is three allocations, and the old
/// shape paid them **four times for every entry in the index**: once for the
/// title, once for the extension name, once per keyword, and once more in the
/// classifier. Across sixteen hundred entries that is thousands of
/// allocations for a single keystroke.
pub fn fuzzy_with(needle: &[char], haystack: &str) -> Option<(i64, Vec<usize>)> {
    if needle.is_empty() {
        return Some((0, Vec::new()));
    }

    let hay: Vec<char> = haystack.chars().collect();
    let hay_lower: Vec<char> = haystack.to_lowercase().chars().collect();

    // Guard: lowercasing can change length for some scripts, and the indices
    // below are handed to the UI to slice the original string.
    if hay_lower.len() != hay.len() {
        return simple_subsequence(needle, &hay);
    }

    let mut score = 0i64;
    let mut matched = Vec::with_capacity(needle.len());
    let mut hay_i = 0usize;
    let mut previous_match: Option<usize> = None;

    for &want in needle {
        let found = (hay_i..hay_lower.len()).find(|&i| hay_lower[i] == want)?;

        let mut points = 1i64;

        // Start of the string, or of a word.
        let boundary = found == 0
            || matches!(hay[found - 1], ' ' | '-' | '_' | '.' | '/' | ':')
            || (hay[found].is_uppercase() && hay[found - 1].is_lowercase());
        if boundary {
            points += 8;
        }

        // Directly after the previous match.
        if previous_match == Some(found.saturating_sub(1)) && found > 0 {
            points += 6;
        }

        // Earlier is better, mildly.
        points += ((32 - found.min(32)) / 8) as i64;

        score += points;
        matched.push(found);
        previous_match = Some(found);
        hay_i = found + 1;
    }

    // A query covering most of the target beats one that covers a little.
    let coverage = (needle.len() * 10 / hay.len().max(1)) as i64;
    score += coverage;

    Some((score, matched))
}

/// Fallback for strings whose length changes when lowercased.
fn simple_subsequence(needle: &[char], hay: &[char]) -> Option<(i64, Vec<usize>)> {
    let mut matched = Vec::new();
    let mut hay_i = 0;

    for &want in needle {
        let found = (hay_i..hay.len()).find(|&i| hay[i].to_lowercase().next() == Some(want))?;
        matched.push(found);
        hay_i = found + 1;
    }

    Some((matched.len() as i64, matched))
}

// ------------------------------------------------------- match classes

/// How well a query matched, as a handful of discrete kinds.
///
/// This is what makes the list stable to type into. A fuzzy score changes by
/// a point or two on every keystroke, so ordering by it lets results trade
/// places constantly, and the position a person is reaching for moves out
/// from under them. Ordering by class means a result only moves when the
/// **kind** of match changes, which is a thing that happens rarely and for a
/// reason the user can feel.
///
/// Declaration order is preference order, best first: `Ord` is derived and
/// the sort relies on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MatchClass {
    /// The user said this is what those letters mean.
    ///
    /// Above everything, and it has to be: an alias is the one piece of
    /// ranking information that is not a guess. Somebody typed it in and said
    /// "when I type this, I mean that". A model that can overrule it has
    /// turned an instruction into a suggestion.
    Alias,
    /// This query has reached this command before, more than once.
    ///
    /// Below an alias, which was stated outright, and above everything the
    /// ranker infers from text. It is still evidence rather than instruction,
    /// but it is evidence about **this query** specifically, which no amount
    /// of reading the title can supply: nothing about "Obsidian" suggests
    /// somebody types "notes" to reach it.
    Learned,
    /// The title is exactly what was typed.
    ExactTitle,
    /// What was typed is a word of the title, or the start of one.
    ///
    /// **Where that word sits does not matter**, and that is the whole point
    /// of the class. "heart" in "heart suit" and "heart" in "red heart" are
    /// the same act: somebody typed a word this thing is called. Ranking the
    /// first above the second because it happens to come first in the string
    /// put ♥️ above ❤️, moon cake above the full moon, and a handbag above a
    /// raised hand. Ordering these by **title length** instead puts the plain
    /// thing first and the specific variants after it, which is what people
    /// mean.
    ///
    /// Contrast the substring below: "art" inside "heart" is a coincidence of
    /// spelling, not a name, and it stays down there.
    TitleWord,
    /// Every character landed on the start of a word: `vh` in View History.
    TitleWordStarts,
    /// The title contains what was typed, unbroken and mid-word.
    TitleSubstring,
    /// A keyword is exactly what was typed.
    ///
    /// Above a scattered subsequence, and that ordering was decided by a
    /// measurement rather than a preference. Searching emoji for `tada`
    /// returned the trade mark sign: `t`, `a`, `d`, `a` really are in "trade
    /// mark" in that order, so it matched as a subsequence, while the party
    /// popper only matched on its shortcode. A whole word somebody declared as
    /// another name for this thing is better evidence than four letters found
    /// scattered through a longer one.
    KeywordExact,
    /// The characters are all there in order, scattered.
    TitleSubsequence,
    /// Nothing in the title. Matched the extension's name or a keyword.
    Elsewhere,
    /// Nothing matched, but a word of the title is a near-miss for what was
    /// typed. Last on purpose: a guess, offered only when nothing else fits.
    TitleTypo,
}

/// Whether a character begins a word, by the same rule [`fuzzy`] scores.
/// Reads a query as the initials of the words in a name.
///
/// Only the positions where a word begins are considered, in order, so `vsc`
/// on "Visual Studio Code" matches V, S and C and never the s inside "Visual".
/// Returns nothing when the query cannot be read that way at all.
pub fn initials(needle: &[char], hay: &[char]) -> Option<Vec<usize>> {
    if needle.is_empty() {
        return None;
    }

    let mut matched = Vec::with_capacity(needle.len());
    let mut want = needle.iter().copied();
    let mut next = want.next()?;

    for at in 0..hay.len() {
        if !begins_a_word(hay, at) {
            continue;
        }

        if lower_one(hay[at]) == next {
            matched.push(at);
            match want.next() {
                Some(after) => next = after,
                // Every character placed, each at the start of a word.
                None => return Some(matched),
            }
        }
    }

    None
}

/// How many characters a scattered match may skip in one jump.
///
/// Skipping a letter is a near miss worth offering: `steam` reaches
/// StreamNook over a gap of one, and `disc` reaches Disk Cleanup over two.
/// Skipping fifty is not a match at all, it is a coincidence of a long name
/// containing common letters.
///
/// Three, measured. On real data the matches worth keeping had widest gaps of
/// 1, 2 and 2; the ones worth dropping had 7, 11 and 51. There is a wide empty
/// band between those, and this sits in it on the conservative side.
///
/// This is fzf's affine gap penalty as a limit rather than as a cost. A cost
/// would only reorder this class, and this class is already last.
pub const MAX_GAP: usize = 3;

/// The largest jump between two consecutive matched characters.
///
/// Not the span from first to last, which was tried and does not separate
/// anything: a short query over a short name and a long query over a long one
/// can span the same distance while being nothing alike. What tells them apart
/// is whether any single jump is implausible.
pub fn widest_gap(matched: &[usize]) -> usize {
    matched
        .windows(2)
        .map(|pair| pair[1].saturating_sub(pair[0]).saturating_sub(1))
        .max()
        .unwrap_or(0)
}

pub fn begins_a_word(hay: &[char], at: usize) -> bool {
    at == 0
        || matches!(hay[at - 1], ' ' | '-' | '_' | '.' | '/' | ':')
        || (hay[at].is_uppercase() && hay[at - 1].is_lowercase())
}

/// Where `needle` appears unbroken in `hay`, in character positions.
/// The same characters with the marks that join one word taken out.
///
/// "Wi-Fi", "Node.js" and "don't" are each one word to the person typing them,
/// and the mark in the middle is the only reason a plain comparison fails.
/// Every kept character remembers where it came from, so a run found in the
/// joined form can still be highlighted in the text it was found in.
///
/// Spaces are **not** in this set. Removing them would make every pair of
/// words in a title one word, which is a much larger change to what counts as
/// a name and not one this is trying to make.
pub fn join_words(text: &[char]) -> (Vec<char>, Vec<usize>) {
    let mut kept = Vec::with_capacity(text.len());
    let mut from = Vec::with_capacity(text.len());

    for (at, c) in text.iter().enumerate() {
        if matches!(c, '-' | '.' | '\'' | '\u{2019}') {
            continue;
        }

        kept.push(*c);
        from.push(at);
    }

    (kept, from)
}

/// The first place a run of these letters begins a word.
///
/// Separate from [`find_run`], which answers with the first occurrence
/// wherever it is. A name can hold the letters twice, once in the middle of a
/// word and once at the start of another, and only the second is evidence
/// that this is what the thing is called.
fn run_beginning_a_word(hay: &[char], lower: &[char], needle: &[char]) -> Option<usize> {
    if needle.is_empty() || needle.len() > lower.len() {
        return None;
    }

    (0..=lower.len() - needle.len())
        .find(|&at| lower[at..at + needle.len()] == *needle && begins_a_word(hay, at))
}

pub fn find_run(hay: &[char], needle: &[char]) -> Option<usize> {
    if needle.is_empty() || needle.len() > hay.len() {
        return None;
    }
    (0..=hay.len() - needle.len()).find(|&at| hay[at..at + needle.len()] == *needle)
}

/// One character, lowercased, for comparing against an already-lowered needle.
///
/// Keywords are written by hand in the index and by extension manifests, so
/// they are not reliably lowercase even though almost all of them are.
pub fn lower_one(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// How this command matched on its own text, with nothing learned or stated.
/// How a query matches one piece of text.
///
/// Split out of [`classify_text`] because the file index ranks bare names: a
/// file has a name and nothing else, no keywords and no extension it belongs
/// to. Two implementations of "does this text match" would have drifted the
/// first time either one learned something, and the point of a file behaving
/// like every other row is that the same code decides.
pub fn match_name(needle: &[char], text: &str) -> Option<(MatchClass, Vec<usize>)> {
    let hay: Vec<char> = text.chars().collect();
    let hay_lower: Vec<char> = text.to_lowercase().chars().collect();

    // Lowercasing can change length in some scripts, and these indices are
    // handed to the window to slice the *original* title.
    let aligned = hay_lower.len() == hay.len();

    if aligned {
        if hay_lower == needle {
            return Some((MatchClass::ExactTitle, (0..needle.len()).collect()));
        }
        /*
         * Whether the run starts the title is not asked. Only whether it
         * starts a *word*, which is what makes it a name rather than an
         * accident of spelling. Position zero always begins a word, so this
         * answers both cases at once.
         *
         * Every occurrence, not just the first. `find_run` answers with the
         * first, and a name can contain the letters twice: `CoreRenderer.cs`
         * has `re` at index two, in the middle of "Core", and again at index
         * four where "Renderer" begins. Asking only about the first said this
         * was a mid-word substring, which is the weakest evidence the ranker
         * has, when the same name plainly starts a word with it.
         */
        if let Some(at) = run_beginning_a_word(&hay, &hay_lower, needle) {
            return Some((MatchClass::TitleWord, (at..at + needle.len()).collect()));
        }

        /*
         * The same again, with the marks that split one word taken out.
         *
         * "Wi-Fi" is the word people type as "wifi" and the hyphen is the only
         * thing between them, so `Turn Wi-Fi Off` matched only as a scattered
         * subsequence and lost to every settings page with the word in it.
         * Both sides are joined, so it works in either direction: typing
         * "e-mail" finds "Email" too.
         *
         * Second rather than first, so a title that matches outright is never
         * beaten by one that needed the marks removed.
         */
        let (joined_hay, from) = join_words(&hay_lower);
        let (joined_needle, _) = join_words(needle);

        if joined_hay.len() != hay_lower.len() || joined_needle.len() != needle.len() {
            if joined_hay == joined_needle {
                return Some((MatchClass::ExactTitle, from));
            }

            if let Some(at) = find_run(&joined_hay, &joined_needle) {
                // Asked of the original, because that is where the words are.
                if begins_a_word(&hay, from[at]) {
                    // The indices the run covers in the title it was found in,
                    // which skip the mark rather than running through it.
                    return Some((
                        MatchClass::TitleWord,
                        from[at..at + joined_needle.len()].to_vec(),
                    ));
                }
            }
        }
    }

    // Asked directly rather than hoped for. `fuzzy_with` takes the first
    // occurrence of each character, so on "Visual Studio Code" it matches the
    // s inside "Visual" and then has to reach eleven characters for the c.
    // That reads as a scattered near miss when it is really an acronym, and
    // the gap limit below then throws it away.
    //
    // fzf avoids this with a dynamic program that finds the best alignment
    // rather than the first one. The whole of the difference here is whether
    // initials are read as initials, so this asks that one question instead.
    if let Some(matched) = initials(needle, &hay) {
        return Some((MatchClass::TitleWordStarts, matched));
    }

    let scattered = fuzzy_with(needle, &text);

    // Checked before the substring case on purpose. Typing initials is a
    // deliberate act and `sc` should find Screen Capture ahead of Discord,
    // which merely contains those two letters in a row.
    if let Some((_, matched)) = &scattered {
        if !matched.is_empty() && matched.iter().all(|&at| begins_a_word(&hay, at)) {
            return Some((MatchClass::TitleWordStarts, matched.clone()));
        }
    }

    if aligned {
        if let Some(at) = find_run(&hay_lower, needle) {
            return Some((
                MatchClass::TitleSubstring,
                (at..at + needle.len()).collect(),
            ));
        }
    }

    // The first typed character has to land where a word begins.
    //
    // fzf doubles the bonus on the first character for exactly this reason:
    // "the first character in the typed pattern usually has more significance
    // than the rest, so it's important that it appears at special positions
    // where bonus points are given". Here it is a requirement rather than a
    // bonus, because this class is already last and a bonus inside it would
    // only reorder noise.
    //
    // What it costs and what it buys, measured against a real index of 1,444
    // entries: `tada` drops from fifty-seven results to a handful, `term`
    // stops offering Character Map, and `steam` still finds StreamNook, which
    // is the one scattered match on that machine anybody would have wanted.
    if let Some((_, matched)) = scattered {
        if matched.first().is_some_and(|&at| begins_a_word(&hay, at))
            && widest_gap(&matched) <= MAX_GAP
        {
            return Some((MatchClass::TitleSubsequence, matched));
        }
    }

    None
}

// ------------------------------------------------------------ the file index's rule

/// Whether a file name matches, by the rules this index can actually deliver.
///
/// `match_name` and nothing more, except that a **mid-word substring is not a
/// match here**, and that exception is the whole reason this function exists
/// rather than the call being inline.
///
/// # Why the substring tier is dropped
///
/// The bucket index groups entries by the letters that begin a word in their
/// name, because the ranker requires a match to begin where a word begins. A
/// substring match does not, so an entry that would match that way is usually
/// not in the bucket the query looks in: typing `ignore` cannot find
/// `.gitignore`, because that name has one word and it starts with `g`.
///
/// It is *sometimes* in the bucket, when the query's first letter happens to
/// begin some unrelated word in the same name. `tore` finds
/// `stores-restore.txt` because `restore` starts with `t`... no: because
/// `txt` does. That is behaviour nobody can predict from the outside, and
/// "works when another part of the name happens to start with the same
/// letter" is worse than not working.
///
/// # Why not fix the bucket instead
///
/// Measured on the real index on this machine, 49,413 entries. Keyed by word
/// starts, a query looks at **9.2% of the corpus on average and 25.6% at
/// worst**, in 0.6 MB. Keyed by every letter a name contains, so that a
/// substring match could be delivered, it is **34.6% on average and 69.1% at
/// worst**, in 2.2 MB. Ranking the whole corpus is 61 to 92 ms, so that is a
/// keystroke going from about seven milliseconds to about twenty-five, and
/// nearly four times the memory, to add a tier that is already the weakest
/// evidence the ranker has.
pub fn matches(needle: &[char], name: &str) -> Option<MatchClass> {
    let (class, _) = match_name(needle, name)?;

    (class != MatchClass::TitleSubstring).then_some(class)
}

/// The letter a query will be looked up by.
///
/// The first letter or digit, rather than the first character. Somebody
/// searching for `.rs` means files whose name has a word starting with `r`,
/// and looking that up under `.` would find only the dotfiles.
pub fn key(query: &str) -> Option<char> {
    query
        .chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_lowercase().next().unwrap_or(c))
}

/// Every letter that begins a word in a name.
///
/// Deliberately includes the letter after a dot, so `registry.rs` is found
/// under `r` twice over and under nothing else. Yields each letter once.
pub fn word_starts(name: &str) -> Vec<char> {
    let chars: Vec<char> = name.chars().collect();
    let mut found: Vec<char> = Vec::new();

    for (at, &ch) in chars.iter().enumerate() {
        if !ch.is_alphanumeric() {
            continue;
        }

        let starts = at == 0
            || !chars[at - 1].is_alphanumeric()
            || (ch.is_uppercase() && chars[at - 1].is_lowercase());

        if starts {
            let lower = ch.to_lowercase().next().unwrap_or(ch);
            if !found.contains(&lower) {
                found.push(lower);
            }
        }
    }

    found
}

// ------------------------------------------------------------ multi-word & path-tail file match

/// How a file query matched an entry's name and path tail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileMatch {
    pub class: MatchClass,
    /// Character indices matched in the entry's own name (sorted, deduplicated).
    pub matched: Vec<usize>,
    /// Character indices matched in `tail.join("\\")` (sorted, deduplicated).
    pub path_matched: Vec<usize>,
}

/// The last two parent folder components of `path`, excluding the entry's own name and any
/// leading Windows drive prefix (`C:`).
pub fn path_tail(path: &str) -> Vec<&str> {
    let mut parts: Vec<&str> = path
        .split(['\\', '/'])
        .filter(|part| !part.is_empty())
        .collect();
    if parts.pop().is_none() {
        return Vec::new();
    }
    if parts
        .first()
        .is_some_and(|first| first.len() == 2 && first.as_bytes()[1] == b':')
    {
        parts.remove(0);
    }
    let start = parts.len().saturating_sub(2);
    parts[start..].to_vec()
}

/// Whether `name` is a real file whose extension equals a query word under a `TitleWord` match
/// (applies at any word length, including one- and two-letter words like `o`, `h`, `py`).
pub fn ext_word_preferred(class: MatchClass, is_dir: bool, name: &str, words: &[&str]) -> bool {
    class == MatchClass::TitleWord
        && !is_dir
        && words
            .iter()
            .any(|word| crate::filters::has_extension(name, word))
}

/// Matches a file query (one or more words) against `name` and its parent `tail` components.
///
/// - Single-word queries behave identically to [`match_name`] minus `TitleSubstring`.
/// - Multi-word queries:
///   - A whole-text `ExactTitle` match on `name` (trimmed text as typed) wins as `ExactTitle`.
///   - Otherwise every word must match `name` (any class except `TitleSubstring`) or a `tail`
///     component at a word start (`ExactTitle` or `TitleWord` only, recorded as `TitleWord`),
///     with at least one word matching `name`. The class is the worst word's class, and every
///     matched word is highlighted.
pub fn match_file(query: &str, name: &str, tail: &[&str]) -> Option<FileMatch> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return None;
    }
    let words: Vec<&str> = trimmed.split_whitespace().collect();
    if words.len() == 1 {
        let needle: Vec<char> = words[0].to_lowercase().chars().collect();
        let (class, matched) = match_name(&needle, name)?;
        if class == MatchClass::TitleSubstring {
            return None;
        }
        return Some(FileMatch {
            class,
            matched,
            path_matched: Vec::new(),
        });
    }

    let whole_needle: Vec<char> = trimmed.to_lowercase().chars().collect();
    if let Some((MatchClass::ExactTitle, matched)) = match_name(&whole_needle, name) {
        return Some(FileMatch {
            class: MatchClass::ExactTitle,
            matched,
            path_matched: Vec::new(),
        });
    }

    let mut tail_offsets = Vec::with_capacity(tail.len());
    let mut off = 0usize;
    for (idx, part) in tail.iter().enumerate() {
        if idx > 0 {
            off += 1;
        }
        tail_offsets.push(off);
        off += part.chars().count();
    }

    let mut worst_class: Option<MatchClass> = None;
    let mut any_in_name = false;
    let mut name_hits: Vec<usize> = Vec::new();
    let mut path_hits: Vec<usize> = Vec::new();

    for word in &words {
        let needle: Vec<char> = word.to_lowercase().chars().collect();
        let in_name = match_name(&needle, name).filter(|(c, _)| *c != MatchClass::TitleSubstring);
        let mut best_tail: Option<(usize, Vec<usize>)> = None;
        for (idx, part) in tail.iter().enumerate() {
            if let Some((class, indices)) = match_name(&needle, part) {
                if matches!(class, MatchClass::ExactTitle | MatchClass::TitleWord) {
                    best_tail = Some((tail_offsets[idx], indices));
                    break;
                }
            }
        }
        match (in_name, best_tail) {
            (Some((nc, nidx)), Some(_)) if nc <= MatchClass::TitleWord => {
                any_in_name = true;
                name_hits.extend(nidx);
                worst_class = Some(worst_class.map_or(nc, |w| w.max(nc)));
            }
            (Some((nc, nidx)), None) => {
                any_in_name = true;
                name_hits.extend(nidx);
                worst_class = Some(worst_class.map_or(nc, |w| w.max(nc)));
            }
            (Some(_), Some((base_off, tidx))) => {
                any_in_name = true;
                path_hits.extend(tidx.into_iter().map(|i| base_off + i));
                worst_class = Some(worst_class.map_or(MatchClass::TitleWord, |w| {
                    w.max(MatchClass::TitleWord)
                }));
            }
            (None, Some((base_off, tidx))) => {
                path_hits.extend(tidx.into_iter().map(|i| base_off + i));
                worst_class = Some(worst_class.map_or(MatchClass::TitleWord, |w| {
                    w.max(MatchClass::TitleWord)
                }));
            }
            (None, None) => return None,
        }
    }

    if !any_in_name {
        return None;
    }

    name_hits.sort_unstable();
    name_hits.dedup();
    path_hits.sort_unstable();
    path_hits.dedup();

    worst_class.map(|class| FileMatch {
        class,
        matched: name_hits,
        path_matched: path_hits,
    })
}

/// Class-only form of [`match_file`].
pub fn matches_file(query: &str, name: &str, tail: &[&str]) -> Option<MatchClass> {
    match_file(query, name, tail).map(|found| found.class)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_query_is_looked_up_by_its_first_letter() {
        assert_eq!(key("registry"), Some('r'));
        assert_eq!(key("Registry"), Some('r'));
        assert_eq!(key("  reg"), Some('r'));
    }

    #[test]
    fn an_extension_is_looked_up_by_the_extension_not_the_dot() {
        // Somebody typing ".rs" means files whose name has a word starting
        // with r. Looking that up under "." would find only the dotfiles,
        // which is the opposite of what was asked.
        assert_eq!(key(".rs"), Some('r'));
        assert_eq!(key("*.json"), Some('j'));
    }

    #[test]
    fn a_query_with_no_letters_has_no_bucket() {
        // Rare, and the caller falls back to looking at everything rather
        // than to finding nothing.
        assert_eq!(key("___"), None);
        assert_eq!(key(""), None);
    }

    #[test]
    fn a_name_is_filed_under_every_word_it_starts() {
        let mut found = word_starts("registry.rs");
        found.sort_unstable();
        assert_eq!(found, vec!['r']);

        let mut found = word_starts("my-file_name.txt");
        found.sort_unstable();
        assert_eq!(found, vec!['f', 'm', 'n', 't']);
    }

    #[test]
    fn a_camel_case_hump_starts_a_word() {
        // `ByteCodeGenerator` has no separators in it, and somebody looking
        // for it may well type "code".
        let mut found = word_starts("ByteCodeGenerator");
        found.sort_unstable();
        assert_eq!(found, vec!['b', 'c', 'g']);
    }

    #[test]
    fn a_letter_is_filed_once_however_often_it_repeats() {
        // The bucket is a list of entries, not of occurrences, and filing an
        // entry twice would rank it twice.
        assert_eq!(word_starts("test-tool.tar"), vec!['t']);
    }

    #[test]
    fn multi_word_combines_name_and_path_tail_with_highlights() {
        // 1. M5: whole-needle subsequence without per-word match is rejected.
        assert_eq!(match_file("ab cd", "ab xcd", &[]), None);

        // 2. M5: tail scattered subsequence is rejected (tail requires word-start run).
        let dl_tail = path_tail(r"C:\Users\B\Downloads\report.pdf");
        assert_eq!(dl_tail, vec!["B", "Downloads"]);
        assert_eq!(match_file("dwn report", "report.pdf", &dl_tail), None);

        // 3. M5: joined word-start run in tail matches ("wifi" matches "Wi-Fi").
        let wifi_tail = path_tail(r"C:\Users\B\Wi-Fi\notes.txt");
        let wifi = match_file("wifi notes", "notes.txt", &wifi_tail).expect("wifi tail match");
        assert_eq!(wifi.class, MatchClass::TitleWord);
        assert_eq!(wifi.matched, vec![0, 1, 2, 3, 4]);
        // `tail.join("\\")` is "B\\Wi-Fi", so "Wi-Fi" starts at index 2 (indices 2, 3, 5, 6).
        assert_eq!(wifi.path_matched, vec![2, 3, 5, 6]);

        // 4. M5: exact multi-word name gives ExactTitle.
        let exact = match_file("report final", "report final", &[]).expect("exact multi-word");
        assert_eq!(exact.class, MatchClass::ExactTitle);
        assert_eq!(exact.matched, (0..12).collect::<Vec<_>>());

        // 5. M5: two words of different classes take the worse class and highlight both.
        let mixed = match_file("report fnl", "report_final.txt", &[]).expect("mixed classes");
        assert_eq!(mixed.class, MatchClass::TitleSubsequence);
        assert_eq!(mixed.matched, vec![0, 1, 2, 3, 4, 5, 7, 9, 11]);

        // Name + tail combination highlights both, and requires at least one word in the name.
        let memes_tail = path_tail(r"C:\Users\B\Pictures\memes\cat.gif");
        assert_eq!(memes_tail, vec!["Pictures", "memes"]);
        let hit = match_file("memes gif", "cat.gif", &memes_tail).expect("memes gif");
        assert_eq!(hit.class, MatchClass::TitleWord);
        assert_eq!(hit.matched, vec![4, 5, 6]);
        assert_eq!(hit.path_matched, vec![9, 10, 11, 12, 13]);

        // Folder `Pictures\memes` matches `pictures memes`, but unrelated child `notes.txt` does not.
        let pic_tail = path_tail(r"C:\Users\B\Pictures\memes");
        assert!(match_file("pictures memes", "memes", &pic_tail).is_some());
        assert_eq!(match_file("pictures memes", "notes.txt", &memes_tail), None);
    }
}
