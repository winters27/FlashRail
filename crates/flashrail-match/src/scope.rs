//! What the file sources cover: the noise names, the system folders, the person's switches over
//! what is skipped (`Skips`), today's exclusion rule (`Folded`) and the scope predicate the file
//! index reads it by.
//!
//! [`NOISE`], [`SYSTEM`], [`folded`] and [`Folded`] are moved without change from
//! `flashrail-core`'s `catalog.rs`. [`Predicate`] is the same rule read root-down one path
//! component at a time (revision 6 3.8): a trie of folded components where an exclusion node
//! sets "excluded" and a named root node clears it, so the index can judge an entry from its
//! folder chain without building the path. `scope_predicate_matches_folded` holds the two equal.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Directories that are noise on every machine.
///
/// `.gitignore` covers a project's own build output, and most of what is left
/// is caches belonging to tools rather than to the person using them. Nobody
/// searching for a file means the copy inside a package cache.
///
/// `AppData` is here because it is the largest single source of churn in a
/// Windows home folder and none of it is authored by hand. Anything genuinely
/// wanted from it can be added as a root of its own.
///
/// `.claude` is the same shape as `AppData` but lives one level up, so it was
/// missed. A coding assistant appends to its transcript every few seconds, and
/// each append looked like a file worth re-indexing: measured on this machine,
/// the whole 49,402-entry walk was running every 45 seconds while the launcher
/// sat hidden, against every 30 to 80 minutes with the assistant closed. None
/// of it is a file anybody searches for by name.
///
/// Folders a person might search but usually does not, such as a phone's backups, are not
/// here: they are the editable defaults of the file preferences' excluded folders (`Scope`).
pub const NOISE: &[&str] = &[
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

/// What the file sources skip besides the scope's exclusions, each kind a person's switch, every
/// one on by default (D332): "Follow .gitignore and .ignore rules", "Skip common junk folders"
/// and "Skip hidden files and folders". A kind switched off is walked as any other entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Skips {
    /// What the rule files ignore is skipped. Off, no rule file filters anything, and `.git` and
    /// `.jj` mark no repository.
    pub rules: bool,
    /// The junk names ([`junk_names`]) are skipped.
    pub junk: bool,
    /// Entries with the hidden attribute, and names that start with a dot, are skipped unless a
    /// rule admits them. `.git` is one of them, and this switch alone decides it.
    pub hidden: bool,
}

impl Default for Skips {
    fn default() -> Self {
        Skips {
            rules: true,
            junk: true,
            hidden: true,
        }
    }
}

/// The file index's junk names, what "Skip common junk folders" skips: [`NOISE`] but `.git`, a
/// dot folder the hidden switch alone decides (D332). Today's catalog keeps `NOISE` whole: its
/// watcher (`worth_indexing`) drops the writes inside `.git` by that list alone.
pub fn junk_names() -> Vec<String> {
    NOISE
        .iter()
        .filter(|name| **name != ".git")
        .map(|name| name.to_string())
        .collect()
}

/// A scope's roots and excluded folders folded for comparison, as Windows compares names:
/// without regard to case, `/` read as `\`, no trailing separator, and only at a whole name
/// (`C:\Foo` does not leave out `C:\Foobar`).
#[derive(Debug, Clone, Default)]
pub struct Folded {
    roots: Vec<String>,
    excluded: Vec<String>,
}

impl Folded {
    pub fn new(roots: &[PathBuf], excluded: &[PathBuf]) -> Self {
        let fold = |paths: &[PathBuf]| -> Vec<String> {
            paths
                .iter()
                .filter_map(|path| path.to_str())
                .map(folded)
                .filter(|path| !path.is_empty())
                .collect()
        };
        Self {
            roots: fold(roots),
            excluded: fold(excluded),
        }
    }

    /// See `Scope::excludes`.
    pub fn excludes(&self, path: &Path) -> bool {
        if self.excluded.is_empty() {
            return false;
        }
        let Some(path) = path.to_str() else {
            return false;
        };
        let path = folded(path);
        self.excluded.iter().any(|folder| {
            within(&path, folder)
                && !self
                    .roots
                    .iter()
                    .any(|root| within(&path, root) && within(root, folder))
        })
    }
}

/// `path` folded as NTFS compares names: each UTF-16 unit through the system's upcase table
/// (`RtlUpcaseUnicodeChar`), not Unicode's case rules, which would fold the Kelvin sign into a
/// `k` and so leave out a folder NTFS holds as a different name; `/` read as `\`, no trailing
/// separator. The one name comparison every rule of what is left out uses.
pub fn folded(path: &str) -> String {
    // Most paths are ASCII: one allocation, folded in place, as fast as the walk needs it
    // (this runs for every folder a walk meets).
    if path.is_ascii() {
        let mut text = path.replace('/', "\\");
        text.make_ascii_uppercase();
        let kept = text.trim_end_matches('\\').len();
        text.truncate(kept);
        return text;
    }
    let units: Vec<u16> = path
        .encode_utf16()
        .map(|unit| match unit {
            0x2F => 0x5C,
            0x61..=0x7A => unit - 0x20,
            0..=0x7F => unit,
            _ => upcase(unit),
        })
        .collect();
    let text = String::from_utf16_lossy(&units);
    text.trim_end_matches('\\').to_string()
}

#[cfg(windows)]
pub fn upcase(unit: u16) -> u16 {
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn RtlUpcaseUnicodeChar(unit: u16) -> u16;
    }
    // SAFETY: a pure function of one value.
    unsafe { RtlUpcaseUnicodeChar(unit) }
}

#[cfg(not(windows))]
pub fn upcase(unit: u16) -> u16 {
    // NTFS `$UpCase` / `RtlUpcaseUnicodeChar` leaves these BMP units unchanged where Unicode's
    // general `to_uppercase()` maps them (matches `reference::names::NTFS_PAIRS`).
    if matches!(unit, 0x0131 | 0x017F | 0x01C5 | 0x03C2 | 0x10D0 | 0xA7B5) {
        return unit;
    }
    char::from_u32(u32::from(unit))
        .and_then(|one| {
            let mut upper = one.to_uppercase();
            match (upper.next(), upper.next()) {
                (Some(only), None) if (only as u32) <= 0xFFFF => Some(only as u16),
                _ => None,
            }
        })
        .unwrap_or(unit)
}

/// Whether the folded `path` is the folded `folder` or lies below it.
pub fn within(path: &str, folder: &str) -> bool {
    path.strip_prefix(folder)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('\\'))
}

/// Directories skipped only where a drive begins.
///
/// Separate from [`NOISE`], which is skipped wherever it appears. These are
/// Windows itself and the machinery around it: nobody searching for a file
/// means the one inside `Program Files`, and indexing them turns a drive from
/// a hundred thousand files into a million.
///
/// Only at depth one, so somebody who deliberately adds `C:\Windows` as a root
/// still gets it. Skipping a name everywhere would make that impossible to ask
/// for.
///
/// `Documents and Settings` is here because it is a junction that points back
/// into `Users`, and walking it indexes a home folder twice under two names.
pub const SYSTEM: &[&str] = &[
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

// ------------------------------------------------------------ the predicate, root-down

/// One path component folded as [`folded`] folds a whole path: each UTF-16 unit through the
/// upcase table. Folding a path one component at a time and joining by `\` is the whole
/// path's [`folded`], because the fold maps each unit alone and `\` to itself.
pub fn folded_component(component: &str) -> String {
    folded(component)
}

/// Today's exclusion rule as a trie of folded path components, read from the root down: a
/// node that is an excluded folder sets "excluded", a node that is a named root clears it,
/// in that order at the same node, so a named root that is an excluded folder (or lies
/// inside one) is walked in full and only the exclusions below it apply.
#[derive(Debug, Clone, Default)]
pub struct Predicate {
    nodes: Vec<Node>,
    any_excluded: bool,
}

#[derive(Debug, Clone, Default)]
struct Node {
    children: HashMap<String, usize>,
    excluded: bool,
    root: bool,
}

impl Predicate {
    /// The predicate over named roots and excluded folders written as paths (`/` or `\`, any
    /// case, trailing separators or not). A path that folds to nothing is no folder.
    pub fn new<R: AsRef<str>, E: AsRef<str>>(roots: &[R], excluded: &[E]) -> Self {
        let mut this = Self {
            nodes: vec![Node::default()],
            any_excluded: false,
        };
        for folder in excluded {
            if let Some(at) = this.insert(folder.as_ref()) {
                this.nodes[at].excluded = true;
                this.any_excluded = true;
            }
        }
        for root in roots {
            if let Some(at) = this.insert(root.as_ref()) {
                this.nodes[at].root = true;
            }
        }
        this
    }

    fn insert(&mut self, path: &str) -> Option<usize> {
        let whole = folded(path);
        if whole.is_empty() {
            return None;
        }
        let mut at = 0;
        for part in whole.split('\\') {
            at = match self.nodes[at].children.get(part) {
                Some(&next) => next,
                None => {
                    let next = self.nodes.len();
                    self.nodes.push(Node::default());
                    self.nodes[at].children.insert(part.to_string(), next);
                    next
                }
            };
        }
        Some(at)
    }

    /// Whether the path given by its components, outermost first, each as written, is left
    /// out.
    pub fn excludes_components<'a>(&self, components: impl IntoIterator<Item = &'a str>) -> bool {
        if !self.any_excluded {
            return false;
        }
        let mut excluded = false;
        let mut at = 0;
        for part in components {
            let Some(&next) = self.nodes[at].children.get(&folded_component(part)) else {
                break;
            };
            at = next;
            if self.nodes[at].excluded {
                excluded = true;
            }
            if self.nodes[at].root {
                excluded = false;
            }
        }
        excluded
    }

    /// Whether `path` is left out, judged one component at a time.
    pub fn excludes(&self, path: &str) -> bool {
        let whole = path.replace('/', "\\");
        let whole = whole.trim_end_matches('\\');
        self.excludes_components(whole.split('\\'))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A seeded xorshift, so a failing case names its seed.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }

        fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
            from[self.below(from.len())]
        }
    }

    /// The parts a random path is made of: the Kelvin sign beside `k` and `K`, an Angstrom
    /// sign beside `å`, a sigma in each form, a name with a space, names that are prefixes of
    /// each other, and a drive in two cases.
    const PARTS: &[&str] = &[
        "a",
        "A",
        "b",
        "a b",
        "ab",
        "k",
        "K",
        "\u{212A}",
        "\u{00E5}",
        "\u{212B}",
        "\u{03A3}a",
        "\u{03C3}a",
        "\u{03C2}",
        "Users",
        "users",
        "x.y",
        "x",
    ];

    fn random_path(rng: &mut Rng, drive: &str) -> String {
        let mut path = drive.to_string();
        for _ in 0..1 + rng.below(4) {
            path.push(if rng.below(5) == 0 { '/' } else { '\\' });
            path.push_str(rng.pick(PARTS));
        }
        if rng.below(6) == 0 {
            path.push('\\');
        }
        path
    }

    /// The trie read root-down against today's whole-path `Folded` rule, each fed the
    /// strings it meets, on random scopes and random paths. Revision 5.1's spike found 0
    /// mismatches of the same rule over 2,000,000 judgements; this runs 20,000 scopes of 100
    /// paths and counts the cases where a named root won, so a run that never reached that
    /// branch cannot pass.
    #[test]
    fn scope_predicate_matches_folded() {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        let (mut judged, mut excluded, mut root_won) = (0u64, 0u64, 0u64);
        for scope in 0..20_000 {
            let drive = if rng.below(2) == 0 { "C:" } else { "c:" };
            let exclusions: Vec<String> = (0..1 + rng.below(3))
                .map(|_| random_path(&mut rng, drive))
                .collect();
            let roots: Vec<String> = (0..rng.below(3))
                .map(|_| random_path(&mut rng, drive))
                .collect();
            let today = Folded::new(
                &roots.iter().map(PathBuf::from).collect::<Vec<_>>(),
                &exclusions.iter().map(PathBuf::from).collect::<Vec<_>>(),
            );
            let rootless = Folded::new(
                &[],
                &exclusions.iter().map(PathBuf::from).collect::<Vec<_>>(),
            );
            let trie = Predicate::new(&roots, &exclusions);
            for _ in 0..100 {
                let path = random_path(&mut rng, drive);
                let want = today.excludes(Path::new(&path));
                let got = trie.excludes(&path);
                assert_eq!(
                    got, want,
                    "scope {scope}: roots {roots:?}, excluded {exclusions:?}, path {path:?}"
                );
                judged += 1;
                if want {
                    excluded += 1;
                } else if rootless.excludes(Path::new(&path)) {
                    root_won += 1;
                }
            }
        }
        assert_eq!(judged, 2_000_000);
        assert!(excluded > 10_000, "only {excluded} paths were excluded");
        assert!(root_won > 1_000, "a named root won only {root_won} times");
    }
}
