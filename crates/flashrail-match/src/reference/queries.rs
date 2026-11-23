//! The rest check's queries (design 11.4): 40 drawn from the current names and the step's
//! touched entries. Each is judged once at limit 200; limits 1, 20 and 30 are its prefixes,
//! since the order is total.

use super::generator::Rng;
use super::model::{settled, Row};

/// One query: the typed text and the `files.onlyIn` folders.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Query {
    pub text: String,
    pub only_in: Vec<String>,
}

impl Query {
    fn typed(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            only_in: Vec::new(),
        }
    }
}

pub const LIMITS: [usize; 4] = [1, 20, 30, 200];

/// The query set of one rest: `rows` the admitted entries now, `touched` the rows the step's
/// operations reached (their names drawn first), `moved` a folder an operation moved, `now`
/// the fake clock.
pub fn queries(
    rng: &mut Rng,
    rows: &[Row],
    touched: &[Row],
    moved: Option<&str>,
    now: u32,
) -> Vec<Query> {
    let mut out: Vec<Query> = Vec::new();
    let pick_name = |rng: &mut Rng| -> Option<String> {
        let from = if !touched.is_empty() && rng.chance(70) {
            touched
        } else {
            rows
        };
        rng.pick(from).map(|row| row.name().to_string())
    };
    let pick_row = |rng: &mut Rng| -> Option<Row> {
        let from = if !touched.is_empty() && rng.chance(70) {
            touched
        } else {
            rows
        };
        rng.pick(from).cloned()
    };
    // Each touched name exactly, a prefix, a typo, a word.
    for _ in 0..6 {
        if let Some(name) = pick_name(rng) {
            out.push(Query::typed(name));
        }
    }
    for _ in 0..5 {
        if let Some(name) = pick_name(rng) {
            let chars: Vec<char> = name.chars().collect();
            let take = 1 + rng.below(chars.len().clamp(1, 6));
            out.push(Query::typed(
                chars[..take.min(chars.len())].iter().collect::<String>(),
            ));
        }
    }
    for _ in 0..4 {
        if let Some(name) = pick_name(rng) {
            let chars: Vec<char> = name.chars().collect();
            if chars.len() >= 5 {
                let mid = chars.len() / 2;
                out.push(Query::typed(
                    chars[..mid]
                        .iter()
                        .chain(&chars[mid + 1..])
                        .collect::<String>(),
                ));
            }
        }
    }
    for _ in 0..4 {
        if let Some(name) = pick_name(rng) {
            if let Some(word) = name
                .split([' ', '-', '_', '.'])
                .find(|word| !word.is_empty())
            {
                out.push(Query::typed(word.to_string()));
            }
        }
    }
    // Operators.
    for ext in ["txt", "rs", "md", "log", "pdf", "tmp"] {
        if rng.chance(50) {
            out.push(Query::typed(format!("ext:{ext}")));
        }
    }
    if let Some(row) = pick_row(rng) {
        // A window that holds the touched time and one that just misses it.
        let ago = now.saturating_sub(row.time) / 3_600;
        out.push(Query::typed(format!("date:{}h", ago + 1)));
        if ago > 0 {
            out.push(Query::typed(format!("date:{ago}h")));
        }
        if let Some(word) = row.name().split([' ', '.']).find(|word| !word.is_empty()) {
            out.push(Query::typed(format!("{word} date:{}h", ago + 1)));
        }
    }
    for size in [
        "size:>1mb",
        "size:<10kb",
        "size:>=4kb",
        "size:<=1mb",
        "size:>100mb",
    ] {
        if rng.chance(40) {
            out.push(Query::typed(size));
        }
    }
    out.push(Query::typed("content:x"));
    out.push(Query::typed("content:x ext:txt"));
    if let Some(name) = pick_name(rng) {
        out.push(Query::typed(format!(
            "{} content:x",
            name.chars().take(2).collect::<String>()
        )));
    }
    // `files.onlyIn` on a random folder and on a moved one.
    let folders: Vec<&Row> = rows.iter().filter(|row| row.is_dir).collect();
    for _ in 0..2 {
        if let Some(folder) = rng.pick(&folders) {
            let letter = rows
                .get(rng.below(rows.len().max(1)))
                .and_then(|row| row.name().chars().find(|c| c.is_alphanumeric()))
                .unwrap_or('e');
            out.push(Query {
                text: letter.to_string(),
                only_in: vec![folder.path.clone()],
            });
        }
    }
    if let Some(moved) = moved {
        out.push(Query {
            text: "e".into(),
            only_in: vec![moved.to_string()],
        });
        out.push(Query {
            text: "ext:txt".into(),
            only_in: vec![settled(moved).to_uppercase()],
        });
    }
    while out.len() < 40 {
        match pick_name(rng) {
            Some(name) => out.push(Query::typed(
                name.chars().take(1 + rng.below(3)).collect::<String>(),
            )),
            None => out.push(Query::typed("a")),
        }
    }
    out.truncate(40);
    out
}
