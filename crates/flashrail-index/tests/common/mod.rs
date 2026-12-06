//! What the test binaries of this crate share. Each binary uses the part it needs.
#![allow(dead_code)]

pub mod world;

use flashrail_index::engine::publish::{settled, Row};
use flashrail_match::filters::operators_zoned;
use flashrail_match::matcher::{
    ext_word_preferred, key as bucket_key, matches_file, path_tail, word_starts, MatchClass,
};

/// Test oracle over `Search::rows()` (moved out of `publish.rs` in F1.3b H4, SECTION-F13B 6.6).
#[allow(clippy::too_many_arguments)]
pub fn answer(
    rows: &[Row],
    query: &str,
    limit: usize,
    only_in: &[String],
    now: u32,
    offset_secs: i32,
    bucket: bool,
) -> Vec<Row> {
    let (asked, filters) = operators_zoned(query, now, offset_secs);
    let query = asked.trim();
    let filtering = !filters.asked_for_nothing();
    if query.is_empty() && !filtering {
        return Vec::new();
    }
    if limit == 0 {
        return Vec::new();
    }
    let inside: Vec<String> = only_in
        .iter()
        .map(|folder| folder.trim())
        .filter(|folder| !folder.is_empty())
        .map(|folder| {
            let mut s = settled(folder);
            s.push('\\');
            s
        })
        .collect();
    let words: Vec<&str> = query.split_whitespace().collect();
    let single_word = words.len() == 1;
    let letter = if single_word {
        bucket_key(words[0])
    } else {
        None
    };
    let multi_letters: Vec<char> = if words.len() >= 2 && bucket {
        let keys: Vec<char> = words.iter().filter_map(|w| bucket_key(w)).collect();
        if keys.len() == words.len() {
            keys
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };
    let mut scored: Vec<((Option<MatchClass>, bool, bool, usize), &Row)> = Vec::new();
    for row in rows {
        let name = row.name();
        if bucket {
            if let Some(letter) = letter {
                if !word_starts(name).contains(&letter) {
                    continue;
                }
            } else if !multi_letters.is_empty() {
                let starts = word_starts(name);
                if !multi_letters.iter().any(|l| starts.contains(l)) {
                    continue;
                }
            }
        }
        let settled_path = if filtering || !inside.is_empty() {
            Some(settled(&row.path))
        } else {
            None
        };
        if filtering
            && !filters.allows_file(
                row.is_dir,
                row.kib,
                row.time,
                name,
                settled_path.as_deref().expect("settled above"),
            )
        {
            continue;
        }
        if !inside.is_empty() {
            let path = settled_path.as_deref().expect("settled above");
            if !inside.iter().any(|folder| path.starts_with(folder.as_str())) {
                continue;
            }
        }
        let length = name.chars().count();
        if words.is_empty() {
            let rank = if filters.sorts_newest_first() {
                (u32::MAX - row.time) as usize
            } else {
                length
            };
            scored.push(((None, row.demoted, false, rank), row));
            continue;
        }
        let tail = if single_word {
            Vec::new()
        } else {
            path_tail(&row.path)
        };
        if let Some(class) = matches_file(query, name, &tail) {
            let ext_miss = !ext_word_preferred(class, row.is_dir, name, &words);
            scored.push(((Some(class), row.demoted, ext_miss, length), row));
        }
    }
    let order = |a: &((Option<MatchClass>, bool, bool, usize), &Row),
                 b: &((Option<MatchClass>, bool, bool, usize), &Row)| {
        a.0.cmp(&b.0).then_with(|| a.1.path.cmp(&b.1.path))
    };
    if scored.len() > limit {
        scored.select_nth_unstable_by(limit - 1, order);
        scored.truncate(limit);
    }
    scored.sort_by(order);
    scored.into_iter().map(|(_, row)| row.clone()).collect()
}
