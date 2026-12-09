//! Native file index and Recent folder results blended into one ranking (F1.6).

use crate::files::FileHit;

fn hit(path: &str) -> FileHit {
    FileHit {
        name: path.rsplit('\\').next().unwrap_or(path).to_string(),
        path: path.to_string(),
        is_dir: false,
        snippet: None,
        demoted: false,
    }
}

fn demoted_hit(path: &str) -> FileHit {
    FileHit {
        demoted: true,
        ..hit(path)
    }
}

/// A case-sensitive pair from the native index (`README.md` + `readme.md`) must never be
/// collapsed by `blend` (F1.6 m1).
#[test]
fn blend_keeps_a_case_pair_from_the_index() {
    let ours = vec![hit(r"C:\repo\README.md"), hit(r"C:\repo\readme.md")];
    let lately = vec![hit(r"C:\repo\README.md"), hit(r"C:\other\readme.md")];

    let blended = crate::commands::search::blend(ours, lately, "readme", 10);
    let paths: Vec<&str> = blended.iter().map(|h| h.path.as_str()).collect();

    assert!(
        paths.contains(&r"C:\repo\README.md") && paths.contains(&r"C:\repo\readme.md"),
        "both case-sensitive index rows must survive: {paths:?}"
    );
    assert_eq!(
        paths.iter().filter(|&&p| p == r"C:\repo\README.md").count(),
        1,
        "exact Recent duplicate must be dropped: {paths:?}"
    );
    assert!(
        paths.contains(&r"C:\other\readme.md"),
        "distinct Recent file must stay: {paths:?}"
    );
}

/// A Recent row whose lowercase canonical path matches a single index row is deduplicated
/// (F1.6 m1).
#[test]
fn recent_in_another_case_dedups() {
    let ours = vec![hit(r"C:\work\notes.md")];
    let lately = vec![hit(r"c:\WORK\Notes.MD")];

    let blended = crate::commands::search::blend(ours, lately, "notes", 10);
    assert_eq!(blended.len(), 1, "{blended:?}");
    assert_eq!(blended[0].path, r"C:\work\notes.md");
}

/// Non-demoted user files rank ahead of demoted system files at the same match class.
#[test]
fn blend_ranks_user_files_ahead_of_demoted_system_files() {
    let ours = vec![demoted_hit(r"C:\Windows\budget.md")];
    let lately = vec![hit(r"C:\Users\me\budget.md")];

    let blended = crate::commands::search::blend(ours, lately, "budget", 10);
    assert_eq!(blended.len(), 2);
    assert_eq!(blended[0].path, r"C:\Users\me\budget.md");
    assert_eq!(blended[1].path, r"C:\Windows\budget.md");
}

#[test]
fn a_recent_file_that_matches_exactly_beats_a_weak_one_from_the_index() {
    let ours = vec![hit(r"C:\archive\budget-notes-old-copy.md")];
    let lately = vec![hit(r"C:\work\budget.md")];

    let blended = crate::commands::search::blend(ours, lately, "budget", 10);

    assert_eq!(
        blended[0].path, r"C:\work\budget.md",
        "the exact match was pushed below the weaker one: {blended:?}"
    );
}

#[test]
fn two_equally_good_answers_keep_the_index_ahead() {
    let ours = vec![hit(r"C:\work\notes.md")];
    let lately = vec![hit(r"C:\elsewhere\notes.md")];

    let blended = crate::commands::search::blend(ours, lately, "notes", 10);

    assert_eq!(blended[0].path, r"C:\work\notes.md", "{blended:?}");
    assert_eq!(blended.len(), 2);
}

#[test]
fn the_same_file_from_the_index_and_from_recent_is_listed_once() {
    let ours = vec![hit(r"C:\work\notes.md")];
    let lately = vec![hit(r"c:\WORK\notes.md")];

    assert_eq!(
        crate::commands::search::blend(ours, lately, "notes", 10).len(),
        1
    );
}

#[test]
fn blending_with_nothing_recent_changes_nothing() {
    let ours = vec![
        hit(r"C:\work\notes.md"),
        hit(r"C:\work\notebook.md"),
        hit(r"C:\work\notes-from-the-meeting.md"),
    ];
    let before: Vec<String> = ours.iter().map(|h| h.path.clone()).collect();

    let blended = crate::commands::search::blend(ours, Vec::new(), "notes", 10);
    let after: Vec<String> = blended.iter().map(|h| h.path.clone()).collect();

    assert_eq!(after, before);
}
