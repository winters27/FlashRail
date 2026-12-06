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
    let mut out = drawn(rng, rows, touched, moved, now);
    fill_to_40(rng, rows, touched, &mut out);
    out.truncate(40);
    out
}

fn drawn(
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
    out
}

fn fill_to_40(rng: &mut Rng, rows: &[Row], touched: &[Row], out: &mut Vec<Query>) {
    let pick_name = |rng: &mut Rng| -> Option<String> {
        let from = if !touched.is_empty() && rng.chance(70) {
            touched
        } else {
            rows
        };
        rng.pick(from).map(|row| row.name().to_string())
    };
    while out.len() < 40 {
        match pick_name(rng) {
            Some(name) => out.push(Query::typed(
                name.chars().take(1 + rng.below(3)).collect::<String>(),
            )),
            None => out.push(Query::typed("a")),
        }
    }
}

/// The rest check's queries for the D309 (b) file matcher (40 to 51 queries): keeps every query
/// `drawn` produces (including `files.onlyIn` and both moved-folder queries), appends multi-word,
/// `.ext`, `*.ext`, `kind:`, `path:`, `dm:` and ISO calendar `date:YYYY-MM-DD`, and fills only
/// while under 40, with no truncation.
pub fn file_queries(
    rng: &mut Rng,
    rows: &[Row],
    touched: &[Row],
    moved: Option<&str>,
    now: u32,
) -> Vec<Query> {
    let mut out = drawn(rng, rows, touched, moved, now);
    let pick_row = |rng: &mut Rng| -> Option<Row> {
        let from = if !touched.is_empty() && rng.chance(70) {
            touched
        } else {
            rows
        };
        rng.pick(from).cloned()
    };

    // Multi-word queries: two words from a name, and a parent folder word plus a filename word.
    for _ in 0..2 {
        if let Some(row) = pick_row(rng) {
            let words: Vec<&str> = row
                .name()
                .split([' ', '-', '_', '.'])
                .filter(|w| !w.is_empty())
                .collect();
            if words.len() >= 2 {
                out.push(Query::typed(format!("{} {}", words[0], words[1])));
            }
            let tail = crate::matcher::path_tail(&row.path);
            if let (Some(folder), Some(word)) = (tail.last(), words.first()) {
                if let Some(fword) = folder
                    .split([' ', '-', '_', '.'])
                    .find(|w| !w.is_empty())
                {
                    out.push(Query::typed(format!("{fword} {word}")));
                }
            }
        }
    }

    // `.ext` and `*.ext` shorthand, `kind:`, `path:`, `dm:` and ISO calendar `date:`.
    out.push(Query::typed(".txt"));
    out.push(Query::typed("*.rs"));
    out.push(Query::typed("kind:document"));
    out.push(Query::typed("kind:folder"));
    if let Some(row) = pick_row(rng) {
        let tail = crate::matcher::path_tail(&row.path);
        let ago = now.saturating_sub(row.time) / 3_600;
        if let Some(folder) = tail.last() {
            if !folder.contains(char::is_whitespace) {
                out.push(Query::typed(format!("path:{folder}")));
                // H3 (§ 3.2): `path:` + operator, two `path:`, separator `path:`, and `word path:`.
                let op = match rng.below(4) {
                    0 => ".txt".to_string(),
                    1 => "kind:document".to_string(),
                    2 => format!("dm:{}h", ago + 1),
                    _ => "size:<=1mb".to_string(),
                };
                out.push(Query::typed(format!("path:{folder} {op}")));
                if let Some(prev) = (tail.len() >= 2).then(|| tail[tail.len() - 2]) {
                    if !prev.contains(char::is_whitespace) {
                        out.push(Query::typed(format!("path:{prev} path:{folder}")));
                        out.push(Query::typed(format!("path:{prev}\\{folder}")));
                    }
                }
                if let Some(word) = row
                    .name()
                    .split([' ', '-', '_', '.'])
                    .find(|w| !w.is_empty())
                {
                    out.push(Query::typed(format!("{word} path:{folder}")));
                }
            }
        }
        out.push(Query::typed(format!("date:{}", iso_day(row.time))));
        out.push(Query::typed(format!("dm:{}h", ago + 1)));
    }

    fill_to_40(rng, rows, touched, &mut out);
    out
}

fn iso_day(secs: u32) -> String {
    let z = i64::from(secs / 86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = y + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_queries_keeps_both_moved_folder_queries() {
        let now = 1_787_500_000u32;
        let moved = r"C:\Work\Moved";
        let rows = vec![
            Row {
                unit: 0,
                path: r"C:\Work".into(),
                is_dir: true,
                kib: 0,
                time: now - 10_000,
                demoted: false,
            },
            Row {
                unit: 0,
                path: moved.into(),
                is_dir: true,
                kib: 0,
                time: now - 5_000,
                demoted: false,
            },
            Row {
                unit: 0,
                path: r"C:\Work\Moved\quarterly_report.txt".into(),
                is_dir: false,
                kib: 12,
                time: now - 3_600,
                demoted: false,
            },
            Row {
                unit: 0,
                path: r"C:\Work\Moved\build_notes.md".into(),
                is_dir: false,
                kib: 4,
                time: now - 7_200,
                demoted: false,
            },
            Row {
                unit: 0,
                path: r"C:\Work\engine_search.rs".into(),
                is_dir: false,
                kib: 20,
                time: now - 1_200,
                demoted: false,
            },
        ];
        let want_e = Query {
            text: "e".into(),
            only_in: vec![moved.to_string()],
        };
        let want_ext = Query {
            text: "ext:txt".into(),
            only_in: vec![settled(moved).to_uppercase()],
        };
        for seed in 0..50u64 {
            let mut rng_q = Rng::new(seed);
            let mut rng_f = Rng::new(seed);
            let base = queries(&mut rng_q, &rows, &rows[1..3], Some(moved), now);
            let extended = file_queries(&mut rng_f, &rows, &rows[1..3], Some(moved), now);
            assert_eq!(base.len(), 40, "seed {seed}");
            assert!(extended.len() >= 40, "seed {seed}");
            assert!(
                base.contains(&want_e) && base.contains(&want_ext),
                "seed {seed}: base queries missed a moved-folder query"
            );
            assert!(
                extended.contains(&want_e) && extended.contains(&want_ext),
                "seed {seed}: file_queries dropped a moved-folder query"
            );
        }
    }
}
