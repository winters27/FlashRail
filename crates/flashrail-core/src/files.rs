//! File search types, missing-state verdicts, and Recent folder lookups.
//!
//! FlashRail's native file index (`crate::file_index`, powered by `flashrail-index`) answers
//! whole-machine file queries directly without any external indexer (`PLAN.md` D308). This
//! module holds the shared [`FileHit`] row type, the [`Missing`] state shown when the index
//! cannot answer yet, exclusion filtering, and the Windows Recent folder supplement.

use serde::Serialize;

/// A file or folder matched by FlashRail's native index or the Recent folder.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileHit {
    /// Base name, which is what a person recognises.
    pub name: String,
    /// Full path, used to open it and shown as the subtitle.
    pub path: String,
    /// Directories are worth showing differently from documents.
    pub is_dir: bool,
    /// The line inside the file that answered a `content:` search.
    ///
    /// Absent for every other search, which is nearly all of them, and left
    /// out of the payload entirely when it is: this row goes to the window
    /// once per keystroke and a field of nulls is bytes for nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
    /// True when the entry sits under a system folder (`Windows`, `Program Files`, etc.)
    /// without a governing user root (D313): kept searchable, ranked below user files.
    #[serde(skip)]
    pub demoted: bool,
}

/// Why file search cannot answer yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Missing {
    /// FlashRail is still building its initial file index.
    Indexing,
    /// Another FlashRail process holds the file index `LOCK` (design § 6.3).
    Busy,
    /// File indexing is switched off, so FlashRail is not indexing any folders yet.
    Absent,
}

/// What is standing between a typed query and a list of files.
///
/// `None` means file search works (or file search is intentionally disabled).
pub fn missing(enabled: bool, indexed: u64, building: bool, busy: bool) -> Option<Missing> {
    verdict(enabled, indexed, building, busy)
}

fn verdict(enabled: bool, indexed: u64, building: bool, busy: bool) -> Option<Missing> {
    // Switched off is not a problem to report: somebody turned it off.
    if !enabled {
        return None;
    }

    if busy {
        return Some(Missing::Busy);
    }

    if indexed > 0 {
        return None;
    }

    if building {
        return Some(Missing::Indexing);
    }

    Some(Missing::Absent)
}

/// `hits` less those inside a folder `left_out` leaves out ([`crate::catalog::Scope::excludes`]).
pub fn not_left_out(mut hits: Vec<FileHit>, left_out: &crate::catalog::Folded) -> Vec<FileHit> {
    hits.retain(|hit| !left_out.excludes(std::path::Path::new(&hit.path)));
    hits
}

/// Canonicalizes a path string to match `flashrail-index`'s spelling rules (resolving
/// junctions, 8.3 names, and casing on fixed Windows volumes; lexical fallback elsewhere).
pub fn canonical_path(raw: &str) -> String {
    #[cfg(windows)]
    {
        flashrail_index::platform::windows::spellings::canonical_spelling(raw).canonical
    }
    #[cfg(not(windows))]
    {
        raw.to_string()
    }
}

/// Whether `canonical` sits under a depth-1 Windows system folder (`SYSTEM`) with no explicit
/// governing user root inside that folder (D313).
pub fn is_system_demoted(canonical: &str, roots: &[std::path::PathBuf]) -> bool {
    let mut parts = canonical.split(['\\', '/']).filter(|p| !p.is_empty());
    let Some(first) = parts.next() else {
        return false;
    };
    if first.len() != 2 || !first.ends_with(':') {
        return false;
    }
    let Some(depth1) = parts.next() else {
        return false;
    };
    let in_system = flashrail_match::scope::SYSTEM
        .iter()
        .any(|s| s.eq_ignore_ascii_case(depth1));
    if !in_system {
        return false;
    }
    let canon_folded = flashrail_match::scope::folded(canonical);
    let root_governs = roots.iter().any(|r| {
        let rf = flashrail_match::scope::folded(&r.to_string_lossy());
        rf.len() > 3 && flashrail_match::scope::within(&canon_folded, &rf)
    });
    !root_governs
}

// ------------------------------------------------------- what was open lately

/// How long a reading of the Recent folder is good for.
pub const RECENT_FRESH_FOR: std::time::Duration = std::time::Duration::from_secs(5);

/// How many shortcuts are kept.
pub const RECENT_MOST: usize = 300;

/// One shortcut in the Recent folder, before anything has been opened.
#[derive(Debug, Clone)]
pub struct Trace {
    pub name: String,
    pub at: std::path::PathBuf,
}

/// Where Windows keeps a shortcut to everything recently opened.
pub fn recent_folder() -> Option<std::path::PathBuf> {
    let appdata = std::env::var_os("APPDATA")?;
    let folder = std::path::PathBuf::from(appdata).join(r"Microsoft\Windows\Recent");

    folder.is_dir().then_some(folder)
}

/// The shortcuts in one folder, newest first.
pub fn traces(folder: &std::path::Path, most: usize) -> Vec<Trace> {
    let Ok(listing) = std::fs::read_dir(folder) else {
        return Vec::new();
    };

    let mut found: Vec<(std::time::SystemTime, Trace)> = Vec::new();

    for entry in listing.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };

        let Some(stem) = strip_extension(name, "lnk") else {
            continue;
        };

        let when = entry
            .metadata()
            .and_then(|md| md.modified())
            .unwrap_or(std::time::UNIX_EPOCH);

        found.push((
            when,
            Trace {
                name: stem.to_string(),
                at: entry.path(),
            },
        ));
    }

    found.sort_unstable_by(|a, b| b.0.cmp(&a.0));
    found.truncate(most);
    found.into_iter().map(|(_, trace)| trace).collect()
}

/// A file name with one particular extension taken off, when it has it.
fn strip_extension<'a>(name: &'a str, extension: &str) -> Option<&'a str> {
    let dot = name.rfind('.')?;

    (dot != 0 && name[dot + 1..].eq_ignore_ascii_case(extension)).then(|| &name[..dot])
}

/// The recently opened files a query matches.
///
/// Each shortcut target is canonicalized BEFORE `only_in` and `left_out.excludes` checks and
/// BEFORE counting toward `limit` (`recent_filters_before_its_limit`, F1.6 m1). Its `demoted`
/// bit is computed from the canonical spelling against `roots` + `SYSTEM` depth-1 so Recent
/// hits rank on identical terms with `flashrail-index` rows.
pub fn from_recent(
    traces: &[Trace],
    query: &str,
    limit: usize,
    only_in: &[String],
    left_out: &crate::catalog::Folded,
) -> Vec<FileHit> {
    from_recent_with_roots(traces, query, limit, only_in, left_out, &[])
}

/// [`from_recent`] with explicit governing user `roots` for system-folder demotion checks.
pub fn from_recent_with_roots(
    traces: &[Trace],
    query: &str,
    limit: usize,
    only_in: &[String],
    left_out: &crate::catalog::Folded,
    roots: &[std::path::PathBuf],
) -> Vec<FileHit> {
    let query = query.trim();
    if query.is_empty() || limit == 0 {
        return Vec::new();
    }

    let needle: Vec<char> = query.to_lowercase().chars().collect();

    let mut scored: Vec<(crate::registry::MatchClass, usize, &Trace)> = traces
        .iter()
        .filter_map(|trace| {
            let (class, _) = crate::registry::match_name(&needle, &trace.name)?;
            Some((class, trace.name.chars().count(), trace))
        })
        .collect();

    scored.sort_unstable_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.name.cmp(&b.2.name))
    });

    let mut out = Vec::new();

    for (_, _, trace) in scored {
        if out.len() >= limit {
            break;
        }

        let Some(target) = crate::lnk::target_of(&trace.at) else {
            continue;
        };

        // Check existence before canonicalizing so dead shortcuts cost one stat and no handle.
        if !still_there(&target) {
            continue;
        }

        let canonical = canonical_path(&target);

        // Apply both `only_in` and `left_out` on BOTH the raw spelling and the canonical
        // spelling BEFORE counting toward `limit`, so a junction into an excluded folder
        // cannot bypass exclusions (F1.6 m1).
        if (!crate::catalog::inside_any(&canonical, only_in)
            && !crate::catalog::inside_any(&target, only_in))
            || left_out.excludes(std::path::Path::new(&canonical))
            || left_out.excludes(std::path::Path::new(&target))
        {
            continue;
        }

        let path = std::path::Path::new(&canonical);
        let is_dir = path.is_dir();
        let demoted = is_system_demoted(&canonical, roots);

        out.push(FileHit {
            name: crate::files_ops::name_of(path),
            path: canonical,
            is_dir,
            snippet: None,
            demoted,
        });
    }

    out
}

/// Whether the file a shortcut points at is still on the machine.
fn still_there(target: &str) -> bool {
    if target.starts_with("\\\\") || target.starts_with("//") {
        return true;
    }

    std::path::Path::new(target).exists()
}

#[cfg(test)]
mod tests {
    use super::{from_recent, strip_extension, traces, verdict, FileHit, Missing};
    use crate::catalog::Folded;

    fn hit(path: &str) -> FileHit {
        let name = std::path::Path::new(path)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| path.to_string());
        FileHit {
            name,
            path: path.to_string(),
            is_dir: false,
            snippet: None,
            demoted: false,
        }
    }

    #[test]
    fn recent_files_left_out_are_passed_over_before_the_cut() {
        let dir = tempfile::tempdir().expect("temp dir");
        let left = dir.path().join("left out");
        std::fs::create_dir(&left).expect("a folder");
        let recent = dir.path().join("recent");
        std::fs::create_dir(&recent).expect("a folder");
        for (folder, name) in [(&left, "budget a.xlsx"), (&left, "budget b.xlsx")] {
            let real = folder.join(name);
            std::fs::write(&real, b"x").expect("write");
            std::fs::write(
                recent.join(format!("{name}.lnk")),
                a_shortcut_to(&real.to_string_lossy()),
            )
            .expect("write");
        }
        let kept = dir.path().join("budget kept.xlsx");
        std::fs::write(&kept, b"x").expect("write");
        std::fs::write(
            recent.join("budget kept.xlsx.lnk"),
            a_shortcut_to(&kept.to_string_lossy()),
        )
        .expect("write");
        let scope = crate::catalog::Scope {
            roots: Vec::new(),
            excluded: vec![left.clone()],
            ..Default::default()
        };
        let found = from_recent(&traces(&recent, 10), "budget", 2, &[], &scope.folded());
        let found: Vec<String> = found.into_iter().map(|hit| hit.path).collect();
        assert_eq!(found.len(), 1);
        assert!(found[0].to_lowercase().ends_with("budget kept.xlsx"));
    }

    #[test]
    fn a_hit_inside_an_excluded_folder_is_dropped() {
        let hits = [
            r"C:\Users\me\Apple\MobileSync\Backup\Manifest.db",
            r"C:\Users\me\Documents\Manifest.txt",
            r"D:\Phone dumps\Keep\Manifest.db",
            r"D:\Phone dumps\Other\Manifest.db",
        ]
        .map(hit)
        .to_vec();
        let scope = crate::catalog::Scope {
            roots: vec![r"C:\Users\me".into(), r"D:\Phone dumps\Keep".into()],
            excluded: vec![
                r"C:\Users\me\apple\MobileSync".into(),
                r"D:\Phone dumps".into(),
            ],
            ..Default::default()
        };
        let kept: Vec<String> = super::not_left_out(hits, &scope.folded())
            .into_iter()
            .map(|hit| hit.path)
            .collect();
        assert_eq!(
            kept,
            [
                r"C:\Users\me\Documents\Manifest.txt",
                r"D:\Phone dumps\Keep\Manifest.db"
            ]
        );
    }

    #[test]
    fn switched_off_is_not_a_problem_to_report() {
        for building in [true, false] {
            for busy in [true, false] {
                assert_eq!(
                    verdict(false, 0, building, busy),
                    None,
                    "complained while switched off"
                );
            }
        }
    }

    #[test]
    fn our_own_index_is_enough_and_nothing_else_is_mentioned() {
        assert_eq!(verdict(true, 40_000, false, false), None);
        assert_eq!(verdict(true, 1, false, false), None);
    }

    #[test]
    fn a_first_run_says_it_is_working_rather_than_that_it_is_broken() {
        assert_eq!(verdict(true, 0, true, false), Some(Missing::Indexing));
    }

    #[test]
    fn a_locked_index_reports_busy() {
        assert_eq!(verdict(true, 0, false, true), Some(Missing::Busy));
        assert_eq!(verdict(true, 0, true, true), Some(Missing::Busy));
    }

    #[test]
    fn the_remedy_matches_what_is_actually_wrong() {
        assert_eq!(verdict(true, 0, false, true), Some(Missing::Busy));
        assert_eq!(verdict(true, 0, false, false), Some(Missing::Absent));
    }

    fn a_shortcut_to(target: &str) -> Vec<u8> {
        const HAS_LINK_INFO: u32 = 1 << 1;
        const INFO_HEADER: u32 = 0x1C;

        let mut out = vec![0u8; 0x4C];
        out[0..4].copy_from_slice(&0x4Cu32.to_le_bytes());
        out[0x14..0x18].copy_from_slice(&HAS_LINK_INFO.to_le_bytes());

        let path = target.as_bytes();
        let size = INFO_HEADER + path.len() as u32 + 1;

        for field in [size, INFO_HEADER, 0, 0, INFO_HEADER, 0, 0] {
            out.extend_from_slice(&field.to_le_bytes());
        }

        out.extend_from_slice(path);
        out.push(0);
        out
    }

    #[test]
    fn a_shortcut_is_named_after_the_file_it_points_at() {
        assert_eq!(
            strip_extension("budget.xlsx.lnk", "lnk"),
            Some("budget.xlsx")
        );
        assert_eq!(strip_extension("notes.LNK", "lnk"), Some("notes"));
        assert_eq!(strip_extension("notes.url", "lnk"), None);
        assert_eq!(strip_extension("nodots", "lnk"), None);
        assert_eq!(strip_extension(".lnk", "lnk"), None);
    }

    #[test]
    fn only_shortcuts_are_read_from_the_recent_folder() {
        let dir = tempfile::tempdir().expect("temp dir");

        for name in [
            "budget.xlsx.lnk",
            "notes.md.lnk",
            "somewhere.url",
            "f01b4d95cf55d32a.automaticDestinations-ms",
        ] {
            std::fs::write(dir.path().join(name), b"anything").expect("write");
        }

        let mut found: Vec<String> = traces(dir.path(), 10)
            .into_iter()
            .map(|trace| trace.name)
            .collect();
        found.sort();

        assert_eq!(found, vec!["budget.xlsx", "notes.md"]);
    }

    #[test]
    fn the_recent_listing_is_capped_and_takes_the_newest() {
        let dir = tempfile::tempdir().expect("temp dir");
        let now = std::time::SystemTime::now();

        for age in 0..10u64 {
            let at = dir.path().join(format!("file{age}.txt.lnk"));
            std::fs::write(&at, b"anything").expect("write");

            let file = std::fs::File::options()
                .write(true)
                .open(&at)
                .expect("open");
            file.set_modified(now - std::time::Duration::from_secs(age * 60))
                .expect("set the write time");
        }

        let found = traces(dir.path(), 3);

        assert_eq!(
            found.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(),
            vec!["file0.txt", "file1.txt", "file2.txt"],
        );
    }

    #[test]
    fn a_recently_opened_file_is_found_by_its_name() {
        let dir = tempfile::tempdir().expect("temp dir");
        let real = dir.path().join("budget.xlsx");
        std::fs::write(&real, b"a spreadsheet").expect("write");

        let recent = dir.path().join("recent");
        std::fs::create_dir(&recent).expect("a folder");
        std::fs::write(
            recent.join("budget.xlsx.lnk"),
            a_shortcut_to(&real.to_string_lossy()),
        )
        .expect("write");

        let found = from_recent(&traces(&recent, 10), "budget", 5, &[], &Folded::default());

        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].name, "budget.xlsx");
        assert!(found[0].path.to_lowercase().ends_with("budget.xlsx"));
    }

    #[test]
    fn a_shortcut_whose_file_is_gone_is_not_offered() {
        let dir = tempfile::tempdir().expect("temp dir");
        let recent = dir.path().join("recent");
        std::fs::create_dir(&recent).expect("a folder");

        std::fs::write(
            recent.join("deleted.docx.lnk"),
            a_shortcut_to(&dir.path().join("deleted.docx").to_string_lossy()),
        )
        .expect("write");

        assert!(
            from_recent(&traces(&recent, 10), "deleted", 5, &[], &Folded::default()).is_empty(),
            "a row that cannot be opened was offered"
        );
    }

    #[test]
    fn the_folder_setting_narrows_what_was_open_lately() {
        let dir = tempfile::tempdir().expect("temp dir");
        let elsewhere = dir.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).expect("a folder");

        let real = elsewhere.join("budget.xlsx");
        std::fs::write(&real, b"a spreadsheet").expect("write");

        let recent = dir.path().join("recent");
        std::fs::create_dir(&recent).expect("a folder");
        std::fs::write(
            recent.join("budget.xlsx.lnk"),
            a_shortcut_to(&real.to_string_lossy()),
        )
        .expect("write");

        let listing = traces(&recent, 10);

        assert_eq!(
            from_recent(
                &listing,
                "budget",
                5,
                &[elsewhere.to_string_lossy().into_owned()],
                &Folded::default()
            )
            .len(),
            1,
            "the folder it is in should not have excluded it"
        );

        assert!(
            from_recent(
                &listing,
                "budget",
                5,
                &[dir.path().join("nowhere").to_string_lossy().into_owned()],
                &Folded::default()
            )
            .is_empty(),
            "a file outside the only folder asked for was offered anyway"
        );
    }
}
