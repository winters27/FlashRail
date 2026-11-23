//! Today's matcher, frozen: `match_name` and the helpers it calls from
//! `crates/flashrail-core/src/registry.rs`, and `matches` from `catalog.rs`, as they stood at
//! `a412d22`, before the move to `flashrail-match`. Only `crate::registry::` paths are dropped,
//! since everything is in this one file. `match_parity` holds the moved copy equal to this one.

#![allow(dead_code)]

fn fuzzy_with(needle: &[char], haystack: &str) -> Option<(i64, Vec<usize>)> {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MatchClass {
    Alias,
    Learned,
    ExactTitle,
    TitleWord,
    TitleWordStarts,
    TitleSubstring,
    KeywordExact,
    TitleSubsequence,
    Elsewhere,
    TitleTypo,
}

fn initials(needle: &[char], hay: &[char]) -> Option<Vec<usize>> {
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

const MAX_GAP: usize = 3;

fn widest_gap(matched: &[usize]) -> usize {
    matched
        .windows(2)
        .map(|pair| pair[1].saturating_sub(pair[0]).saturating_sub(1))
        .max()
        .unwrap_or(0)
}

fn begins_a_word(hay: &[char], at: usize) -> bool {
    at == 0
        || matches!(hay[at - 1], ' ' | '-' | '_' | '.' | '/' | ':')
        || (hay[at].is_uppercase() && hay[at - 1].is_lowercase())
}

fn join_words(text: &[char]) -> (Vec<char>, Vec<usize>) {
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

fn run_beginning_a_word(hay: &[char], lower: &[char], needle: &[char]) -> Option<usize> {
    if needle.is_empty() || needle.len() > lower.len() {
        return None;
    }

    (0..=lower.len() - needle.len())
        .find(|&at| lower[at..at + needle.len()] == *needle && begins_a_word(hay, at))
}

fn find_run(hay: &[char], needle: &[char]) -> Option<usize> {
    if needle.is_empty() || needle.len() > hay.len() {
        return None;
    }
    (0..=hay.len() - needle.len()).find(|&at| hay[at..at + needle.len()] == *needle)
}

fn lower_one(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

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
        if let Some(at) = run_beginning_a_word(&hay, &hay_lower, needle) {
            return Some((MatchClass::TitleWord, (at..at + needle.len()).collect()));
        }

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

    if let Some(matched) = initials(needle, &hay) {
        return Some((MatchClass::TitleWordStarts, matched));
    }

    let scattered = fuzzy_with(needle, &text);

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

    if let Some((_, matched)) = scattered {
        if matched.first().is_some_and(|&at| begins_a_word(&hay, at))
            && widest_gap(&matched) <= MAX_GAP
        {
            return Some((MatchClass::TitleSubsequence, matched));
        }
    }

    None
}

/// `catalog::matches` at `a412d22`.
pub fn matches(needle: &[char], name: &str) -> Option<MatchClass> {
    let (class, _) = match_name(needle, name)?;

    (class != MatchClass::TitleSubstring).then_some(class)
}
