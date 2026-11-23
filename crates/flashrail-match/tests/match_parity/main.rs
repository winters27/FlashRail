//! The moved matcher against today's, frozen in `today.rs` at `a412d22`.
//!
//! - `moved_matcher_is_todays_text`: every moved function is today's text, comments and
//!   `pub` aside, so nothing changed in the move.
//! - `match_parity_on_built_in_names`: both matchers give the same class on every pair of a
//!   small set of names chosen for the classes' edges, in every `cargo test`.
//! - `match_parity` (ignored; release, through build-slot): the 967 queries of the F1 spikes
//!   over P0's 1,080,766 names, from the frozen entries named by `FLASHRAIL_F1_ENTRIES`
//!   (the folder holding `entries-c.tsv` and `queries-c.txt`). Gate: 0 differences, at most
//!   20 s.
//!
//! A pair is judged by both only when the name holds every needle character outside the
//! joining marks (`-`, `.`, `'`, `’`) at least as many times as the needle does, counted in
//! the name's lowercase forms, and in the needle's order in one of them: every class of
//! today's `match_name` takes each needle character from its own place in the name, in order
//! (the runs and the scattered match read the lowercase name,
//! the initials read `lower_one` of each character, and only the joined forms drop the marks),
//! so today answers nothing on a pair it skips. `moved_matcher_is_todays_text` is what holds
//! the moved copy to the same on those pairs. Each judged pair compares `match_name`'s whole
//! answer; `matches` is that answer's class with the title substring left out, in both texts.

mod today;

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use flashrail_match::matcher::{self, MatchClass};

/// The class as a number both matchers' enums map to, in declaration order.
fn moved_class(class: MatchClass) -> u8 {
    class as u8
}

fn today_class(class: today::MatchClass) -> u8 {
    class as u8
}

/// The marks the joined forms drop.
fn is_mark(c: char) -> bool {
    matches!(c, '-' | '.' | '\'' | '\u{2019}')
}

/// A name's lowercase characters, as `match_name` can meet them: the lowercase string's and
/// each character's own first lowercase.
struct Lowered {
    ascii: u128,
    /// How many times each ASCII character occurs, the larger of the two lowercase forms.
    counts: [u8; 128],
    other: HashMap<char, u8>,
    /// The two lowercase forms: the string's, and each character's own first lowercase.
    whole: Vec<char>,
    each: Vec<char>,
}

/// Whether `needle` is a subsequence of `name`.
fn in_order(needle: &[char], name: &[char]) -> bool {
    let mut at = name.iter();
    needle.iter().all(|c| at.any(|n| n == c))
}

impl Lowered {
    fn of(name: &str) -> Self {
        let mut ascii = 0u128;
        let mut counts = [0u8; 128];
        let mut other: HashMap<char, u8> = HashMap::new();
        let mut whole = [0u8; 128];
        let mut whole_other: HashMap<char, u8> = HashMap::new();
        for c in name.to_lowercase().chars() {
            if c.is_ascii() {
                whole[c as usize] = whole[c as usize].saturating_add(1);
            } else {
                *whole_other.entry(c).or_default() += 1;
            }
        }
        let mut each = [0u8; 128];
        let mut each_other: HashMap<char, u8> = HashMap::new();
        for c in name.chars() {
            let c = c.to_lowercase().next().unwrap_or(c);
            if c.is_ascii() {
                each[c as usize] = each[c as usize].saturating_add(1);
            } else {
                *each_other.entry(c).or_default() += 1;
            }
        }
        for at in 0..128 {
            counts[at] = whole[at].max(each[at]);
            if counts[at] > 0 {
                ascii |= 1u128 << at;
            }
        }
        for (c, n) in whole_other.into_iter().chain(each_other) {
            let held = other.entry(c).or_default();
            *held = (*held).max(n);
        }
        let whole_form: Vec<char> = name.to_lowercase().chars().collect();
        let each_form: Vec<char> = name
            .chars()
            .map(|c| c.to_lowercase().next().unwrap_or(c))
            .collect();
        Self {
            ascii,
            counts,
            other,
            whole: whole_form,
            each: each_form,
        }
    }
}

struct Needle {
    chars: Vec<char>,
    ascii: u128,
    /// Each ASCII character it holds more than once, with its count.
    repeated: Vec<(usize, u8)>,
    other: Vec<(char, u8)>,
    /// Its characters without the joining marks.
    unmarked: Vec<char>,
}

impl Needle {
    fn of(text: &str) -> Self {
        let chars: Vec<char> = text.to_lowercase().chars().collect();
        let mut ascii = 0u128;
        let mut counts = [0u8; 128];
        let mut other: HashMap<char, u8> = HashMap::new();
        for &c in &chars {
            if is_mark(c) {
                continue;
            }
            if c.is_ascii() {
                ascii |= 1u128 << (c as u32);
                counts[c as usize] = counts[c as usize].saturating_add(1);
            } else {
                *other.entry(c).or_default() += 1;
            }
        }
        let repeated = (0..128)
            .filter(|&at| counts[at] > 1)
            .map(|at| (at, counts[at]))
            .collect();
        let unmarked = chars.iter().copied().filter(|&c| !is_mark(c)).collect();
        Self {
            chars,
            ascii,
            repeated,
            other: other.into_iter().collect(),
            unmarked,
        }
    }

    /// Every class of `match_name` takes each needle character (the joining marks aside) from
    /// its own place in the name, in order, read through one of the two lowercase forms, so a
    /// name with fewer of some character than the needle, or holding them in neither form in
    /// the needle's order, can match nothing.
    fn could_match(&self, name: &Lowered) -> bool {
        self.ascii & !name.ascii == 0
            && self.repeated.iter().all(|&(at, n)| name.counts[at] >= n)
            && self
                .other
                .iter()
                .all(|(c, n)| name.other.get(c).is_some_and(|held| held >= n))
            && (in_order(&self.unmarked, &name.whole) || in_order(&self.unmarked, &name.each))
    }
}

/// Every pair of `needles` and `names` both matchers judge, in parallel, with the count of
/// pairs judged, skipped and matched, and the differences found (at most 20 kept).
fn compare(needles: &[Needle], names: &[String], check_every: u64) -> (u64, u64, u64, Vec<String>) {
    let lowered: Vec<Lowered> = names.iter().map(|name| Lowered::of(name)).collect();
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results: Vec<(u64, u64, u64, Vec<String>)> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let (mut judged, mut skipped, mut matched) = (0u64, 0u64, 0u64);
                    let mut differences = Vec::new();
                    loop {
                        let at = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(needle) = needles.get(at) else {
                            break;
                        };
                        for (name, low) in names.iter().zip(&lowered) {
                            if !needle.could_match(low) {
                                // The skip is held sound: today matches no pair it skips, on
                                // every skipped pair of `check_every` 1, or one in that many.
                                if skipped % check_every == 0 && today::match_name(&needle.chars, name).is_some() && differences.len() < 20 {
                                    let needle: String = needle.chars.iter().collect();
                                    differences.push(format!("{needle:?} on {name:?}: skipped, and today matches it"));
                                }
                                skipped += 1;
                                continue;
                            }
                            judged += 1;
                            // `matches` is `match_name`'s class with the title substring left
                            // out, in both texts (`moved_matcher_is_todays_text`), so equal
                            // `match_name` answers are equal `matches` answers.
                            let full_moved = matcher::match_name(&needle.chars, name)
                                .map(|(class, at)| (moved_class(class), at));
                            let full_was = today::match_name(&needle.chars, name)
                                .map(|(class, at)| (today_class(class), at));
                            if full_moved.is_some() {
                                matched += 1;
                            }
                            if full_moved != full_was && differences.len() < 20 {
                                let needle: String = needle.chars.iter().collect();
                                differences.push(format!(
                                    "{needle:?} on {name:?}: moved {full_moved:?}, today {full_was:?}"
                                ));
                            }
                        }
                    }
                    (judged, skipped, matched, differences)
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|worker| worker.join().expect("a worker"))
            .collect()
    });
    let mut out = (0, 0, 0, Vec::new());
    for (judged, skipped, matched, differences) in results {
        out.0 += judged;
        out.1 += skipped;
        out.2 += matched;
        out.3.extend(differences);
    }
    out
}

// ------------------------------------------------------------ the text of the move

/// Code with comments, `pub ` and runs of white space taken out.
fn normalised(text: &str) -> String {
    let mut out = String::new();
    let bytes = text.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at..].starts_with(b"/*") {
            at += text[at..]
                .find("*/")
                .map_or(bytes.len() - at, |end| end + 2);
            continue;
        }
        if bytes[at..].starts_with(b"//") {
            at += text[at..].find('\n').unwrap_or(bytes.len() - at);
            continue;
        }
        let c = text[at..].chars().next().expect("a character");
        out.push(c);
        at += c.len_utf8();
    }
    out.replace("pub ", "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// The item `fn name` or `enum name` with its body, normalised.
fn item(text: &str, head: &str) -> String {
    let text = normalised(text);
    let start = text
        .find(head)
        .unwrap_or_else(|| panic!("{head} is not in the text"));
    let open = start + text[start..].find('{').expect("a body");
    let mut depth = 0;
    for (at, c) in text[open..].char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return text[start..open + at + 1].to_string();
                }
            }
            _ => {}
        }
    }
    panic!("{head} has no end")
}

#[test]
fn moved_matcher_is_todays_text() {
    let moved = include_str!("../../src/matcher.rs");
    let frozen = include_str!("today.rs");
    for head in [
        "fn fuzzy_with(",
        "fn simple_subsequence(",
        "fn initials(",
        "fn widest_gap(",
        "fn begins_a_word(",
        "fn join_words(",
        "fn run_beginning_a_word(",
        "fn find_run(",
        "fn lower_one(",
        "fn match_name(",
        "fn matches(",
        "enum MatchClass",
    ] {
        let moved_item = item(moved, head);
        let frozen_item = item(frozen, head);
        // Today's `MatchClass` carries doc comments and derives; the variants, in order, are
        // what the sort reads.
        assert_eq!(moved_item, frozen_item, "{head} moved changed");
    }
    assert!(normalised(moved).contains("const MAX_GAP: usize = 3;"));
}

// ------------------------------------------------------------ built-in names

/// Names at the edges of every class: camel humps, the joining marks, a dot at the start, a
/// final sigma, a character that lowercases to two, an uppercase that lowercases differently
/// alone and in a word, digits, spaces, and the Kelvin sign.
const NAMES: &[&str] = &[
    "Visual Studio Code",
    "CoreRenderer.cs",
    ".gitignore",
    "Wi-Fi setup.txt",
    "wifi",
    "Email",
    "e-mail.eml",
    "don't stop.mp3",
    "don\u{2019}t",
    "StreamNook",
    "Disk Cleanup",
    "Screen Capture",
    "Discord",
    "registry.rs",
    "TpcdMetadata",
    "2024-08-28.log",
    "\u{03A3}\u{0391}\u{03A3}.txt",
    "\u{0130}stanbul",
    "\u{212A}elvin",
    "salesreportfinal.xlsx",
    "Sales Report Final.docx",
    "a -bx",
    "a+b",
    "x",
    "README.md",
    "readme",
    "index.js",
    "Cargo.toml",
    "desktop.ini",
    "My_Notes-v2.final.md",
    "STRASSE",
    "stra\u{00DF}e",
    "amd64_microsoft-windows",
    "bytecodegenerator",
    "ByteCodeGenerator",
];

#[test]
fn match_parity_on_built_in_names() {
    let names: Vec<String> = NAMES.iter().map(|name| name.to_string()).collect();
    let mut queries: Vec<String> = Vec::new();
    for name in NAMES {
        let chars: Vec<char> = name.chars().collect();
        for take in 1..=chars.len().min(10) {
            queries.push(chars[..take].iter().collect());
        }
        if chars.len() > 4 {
            queries.push(chars[2..chars.len().min(6)].iter().collect());
            let mid = chars.len() / 2;
            queries.push(chars[..mid].iter().chain(&chars[mid + 1..]).collect());
        }
    }
    queries.extend(
        [
            "vsc", "sc", "wifi", "wi-fi", "e-mail", "dont", "don't", "steam", "disc", "-x", "ab",
        ]
        .map(String::from),
    );
    let needles: Vec<Needle> = queries.iter().map(|query| Needle::of(query)).collect();
    let (judged, _, matched, differences) = compare(&needles, &names, 1);
    assert!(differences.is_empty(), "{differences:#?}");
    assert!(judged > 1_000, "only {judged} pairs judged");
    assert!(matched > 300, "only {matched} pairs matched");
}

// ------------------------------------------------------------ P0

/// The F1 spikes' query list (`spikes\f1r71\src\main.rs`, `queries` and `hard`), rebuilt from
/// `queries-c.txt` with the old extension the spike read from P0 (`OLDEXT ext=jpeg`).
const NAMED: &[&str] = &[
    "codegen",
    "bytecodegen",
    "salesreportfinal",
    "reportfinal",
    "sc",
    "vsc",
    "vscl",
    "chrme",
    "dicl",
    "steam",
    "users a",
    "loc e",
    "pyc test",
    "018 amd6",
    "wi-fi",
    "wifi",
    "readme",
    "read me",
    "index.js",
    "cargo toml",
    "desktop.ini",
    ".rs",
    "a",
    "s",
    "x",
    "1",
    "zz",
    "e-mail",
    "dont",
    "don't",
    "microsoft date:month",
    "report size:>10mb",
    "ext:dll",
    "size:>100mb",
    "amd64 date:week",
    "date:today",
    "visual studio code",
    "mbcgt",
    "a date:today",
    "a date:year",
    "e size:<1kb",
    "e size:>100mb",
    "s ext:dll",
    "s ext:xyz",
    "a ext:txt",
    "ext:xyz",
    "ext:txt",
    "size:<1mb",
    "size:>1gb",
    "date:year",
    "date:week",
    "report date:today",
    "in:C:\\Sill a",
    "in:C:\\Sill index",
    "in:C:\\Sill ext:rs",
    "in:C:\\Users\\Brandon e",
    "in:C:\\Users\\Brandon report",
    "in:C:\\Users\\Brandon\\Documents a",
    "in:C:\\ProgramData a",
    "in:C:\\Windows e",
    "in:C:\\no-such-folder a",
];

fn hard(old_ext: &str) -> Vec<String> {
    let mut v: Vec<String> = [
        "date:2026-08-21",
        "date:2026-08-22",
        "content:x",
        "content:x date:2026-08-21",
        "3f",
        "3f date:2026-08-21",
        "content:x ext:dwg",
        "in:C:\\Users\\Brandon\\iPhone|Backups 3f",
        "in:C:\\Users\\Brandon\\iPhone|Backups a",
        "content:x in:C:\\Users\\Brandon\\iPhone|Backups",
        "in:C:\\Users\\Brandon\\iPhone|Backups date:2026-08-21",
        "in:C:\\Users\\Brandon a",
        "content:x in:C:\\Users\\Brandon\\Downloads",
        "in:C:\\Users\\Brandon\\Downloads e",
        "in:C:\\Users\\Brandon\\Downloads tets",
        "e",
        "tets",
        "ffi",
        "testdec",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    v.push(format!("content:x ext:{old_ext}"));
    v.push(format!("ext:{old_ext}"));
    v.push(old_ext.to_string());
    v
}

fn spike_queries(text: &str, hard: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut singles = Vec::new();
    for line in text.lines() {
        let l = line.trim_end_matches('\r');
        if l.trim().is_empty() {
            continue;
        }
        if !l.contains(' ') && !l.contains(':') && l.chars().count() >= 5 {
            singles.push(l.to_string());
        }
        out.push(l.to_string());
    }
    for s in singles.iter().take(200) {
        let c: Vec<char> = s.chars().collect();
        let mid = c.len() / 2;
        out.push(c[..mid].iter().chain(c[mid + 1..].iter()).collect());
    }
    for s in singles.iter().skip(200).take(50) {
        out.push(format!("{s} ext:txt"));
        out.push(format!("{s} date:week"));
    }
    out.extend(NAMED.iter().map(|s| s.to_string()));
    out.extend(hard.iter().cloned());
    let mut seen = HashSet::new();
    out.retain(|q| seen.insert(q.clone()));
    out
}

/// P0 from the frozen whole-C: entries, as the spikes kept it (`spikes\f1r71\src\build.rs`,
/// `p0`): `NOISE` names, dot names and the default exclusions left out with all below them.
/// Each kept entry's name, and per name whether it is a file under no system folder with its
/// write time, for the old extension.
struct P0 {
    names: Vec<String>,
    by_extension: HashMap<String, Vec<u32>>,
}

const SPIKE_NOISE: &[&str] = &[
    "node_modules",
    "target",
    ".git",
    "dist",
    "build",
    ".svelte-kit",
    "__pycache__",
    ".next",
    ".cargo",
    ".rustup",
    ".gradle",
    ".m2",
    "AppData",
    ".claude",
    ".venv",
    "venv",
    "vendor",
    ".pnpm-store",
    ".cache",
];
const SPIKE_SYSTEM: &[&str] = &[
    "Windows",
    "Program Files",
    "Program Files (x86)",
    "ProgramData",
    "$Recycle.Bin",
    "System Volume Information",
    "Recovery",
    "PerfLogs",
    "Config.Msi",
    "Documents and Settings",
    "inetpub",
    "MSOCache",
    "$WinREAgent",
    "OneDriveTemp",
];
const SPIKE_EXCLUDED: &[&str] = &[
    r"C:\Users\Brandon\Apple\MobileSync",
    r"C:\Users\Brandon\AppData\Roaming\Apple Computer\MobileSync",
    r"C:\Users\Brandon\CrossDevice",
    r"C:\Windows\WinSxS",
    r"C:\Windows\Installer",
    r"C:\Windows\assembly",
    r"C:\Windows\servicing",
    r"C:\Windows\SoftwareDistribution",
    r"C:\Windows\System32\CatRoot",
    r"C:\$Recycle.Bin",
    r"C:\System Volume Information",
    r"C:\Windows.old",
    r"C:\$Windows.~BT",
    r"C:\$Windows.~WS",
    r"C:\ESD",
    r"C:\$WinREAgent",
    r"C:\$SysReset",
    r"C:\$GetCurrent",
    r"C:\Windows10Upgrade",
];

fn p0(tsv: &str) -> P0 {
    struct Row<'a> {
        dir: bool,
        mtime: u32,
        name: &'a str,
    }
    let mut rows: Vec<(u32, u32, Row)> = Vec::with_capacity(5_100_000);
    for line in tsv.lines() {
        let f: Vec<&str> = line.splitn(5, '\t').collect();
        if f.len() < 5 {
            continue;
        }
        rows.push((
            f[0].parse().expect("an id"),
            f[1].parse().expect("a parent"),
            Row {
                dir: f[2] == "d",
                mtime: f[3].parse().unwrap_or(0),
                name: f[4],
            },
        ));
    }
    let max_id = rows.iter().map(|r| r.0).max().unwrap_or(0) as usize;
    let mut kids: Vec<Vec<usize>> = vec![Vec::new(); max_id + 2];
    for (at, row) in rows.iter().enumerate() {
        kids[row.1 as usize].push(at);
    }
    let excluded: Vec<String> = SPIKE_EXCLUDED.iter().map(|e| e.to_lowercase()).collect();
    let mut names = Vec::with_capacity(1_200_000);
    let mut by_extension: HashMap<String, Vec<u32>> = HashMap::new();
    // (row id, its path, depth, demoted)
    let mut stack: Vec<(u32, String, u32, bool)> = vec![(0, "C:".to_string(), 0, false)];
    while let Some((id, path, depth, demoted)) = stack.pop() {
        for &k in &kids[id as usize] {
            let (rid, _, row) = &rows[k];
            if SPIKE_NOISE.contains(&row.name) || row.name.starts_with('.') {
                continue;
            }
            let child = format!("{path}\\{}", row.name);
            if excluded.iter().any(|e| *e == child.to_lowercase()) {
                continue;
            }
            let demoted = demoted || (depth == 0 && SPIKE_SYSTEM.contains(&row.name));
            names.push(row.name.to_string());
            if !demoted && !row.dir {
                if let Some(d) = row.name.rfind('.') {
                    if d != 0 && d + 1 < row.name.len() {
                        by_extension
                            .entry(row.name[d + 1..].to_ascii_lowercase())
                            .or_default()
                            .push(row.mtime);
                    }
                }
            }
            if row.dir {
                stack.push((*rid, child, depth + 1, demoted));
            }
        }
    }
    P0 {
        names,
        by_extension,
    }
}

fn old_extension(by: &HashMap<String, Vec<u32>>) -> String {
    let mut best: Option<(u32, String)> = None;
    for (e, v) in by {
        if v.len() < 8_000 || v.len() > 30_000 {
            continue;
        }
        let mut v = v.clone();
        v.sort_unstable();
        let med = v[v.len() / 2];
        if best.as_ref().is_none_or(|x| med < x.0) {
            best = Some((med, e.clone()));
        }
    }
    best.map_or_else(|| "dll".to_string(), |(_, e)| e)
}

#[test]
#[ignore = "needs FLASHRAIL_F1_ENTRIES, the folder of the frozen P0 entries (entries-c.tsv, queries-c.txt); release, through build-slot"]
fn match_parity() {
    let Some(folder) = std::env::var_os("FLASHRAIL_F1_ENTRIES") else {
        panic!("FLASHRAIL_F1_ENTRIES is not set: it names the folder holding entries-c.tsv and queries-c.txt");
    };
    let folder = std::path::PathBuf::from(folder);
    let began = Instant::now();
    let tsv = std::fs::read_to_string(folder.join("entries-c.tsv")).expect("entries-c.tsv");
    let p0 = p0(&tsv);
    drop(tsv);
    // The spikes' 1,080,766 entries count the volume root, which has no name.
    assert_eq!(
        p0.names.len() + 1,
        1_080_766,
        "P0 is not the frozen entries' 1,080,766"
    );
    let old = old_extension(&p0.by_extension);
    assert_eq!(old, "jpeg", "the old extension is not the spike's");
    let text = std::fs::read_to_string(folder.join("queries-c.txt")).expect("queries-c.txt");
    let queries = spike_queries(&text, &hard(&old));
    assert_eq!(queries.len(), 967, "the query list is not the spikes' 967");
    let mut needles: Vec<String> = queries
        .iter()
        .map(|query| {
            flashrail_match::filters::operators_at(query, 1_795_300_000)
                .0
                .trim()
                .to_string()
        })
        .filter(|needle| !needle.is_empty())
        .collect();
    let asked = needles.len();
    needles.sort();
    needles.dedup();
    let mut names = p0.names;
    names.sort_unstable();
    names.dedup();
    let loaded = began.elapsed();
    let judging = Instant::now();
    let needles: Vec<Needle> = needles.iter().map(|needle| Needle::of(needle)).collect();
    let (judged, skipped, matched, differences) = compare(&needles, &names, 1024);
    let took = judging.elapsed();
    println!(
        "MATCH_PARITY queries=967 with_a_name={asked} distinct_needles={} distinct_names={} pairs_judged={judged} pairs_skipped={skipped} matched={matched} differences={} load_secs={:.2} judge_secs={:.2}",
        needles.len(),
        names.len(),
        differences.len(),
        loaded.as_secs_f64(),
        took.as_secs_f64()
    );
    assert!(differences.is_empty(), "{differences:#?}");
    assert!(
        took.as_secs_f64() <= 20.0,
        "judging took {:.2} s, over the 20 s gate",
        took.as_secs_f64()
    );
}
