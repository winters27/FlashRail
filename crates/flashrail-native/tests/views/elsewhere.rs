//! Below the commands: the file-search row in the same paint, then a moment later what was found
//! outside the index, then the offers.

use std::sync::Arc;
use std::time::Duration;

use flashrail_core::launcher::enter::{Follow, Opened};
use flashrail_native::ui::brain::{BrainCall, FakeBrain};
use gpui::TestAppContext;

use crate::{open_over, row, Launcher};

/// A brain whose search answers Firefox, whose files cannot be searched yet, that finds one file
/// and offers to search the web.
fn brain(found: Result<Vec<flashrail_core::launcher::rows::Row>, String>) -> Arc<FakeBrain> {
    let brain = Arc::new(FakeBrain::new());
    brain.set_rows(vec![row("app", "Firefox", "", "Application")]);
    brain.set_elsewhere(
        found,
        vec![row("websearch", "Search for f", "", "Web Search")],
        Some(row("file-setup", "Reading your files", "", "Files")),
    );
    brain
}

fn later(launcher: &mut Launcher, ms: u64) {
    launcher
        .cx
        .executor()
        .advance_clock(Duration::from_millis(ms));
    launcher.cx.run_until_parked();
}

fn asked_elsewhere(launcher: &Launcher) -> Vec<BrainCall> {
    launcher
        .calls()
        .into_iter()
        .filter(|call| matches!(call, BrainCall::Elsewhere(_) | BrainCall::Offers(_)))
        .collect()
}

#[gpui::test]
fn the_file_search_row_comes_with_the_commands_and_the_rest_after_120_ms(cx: &mut TestAppContext) {
    let found = vec![row("file", "fire.txt", "C:\\fire.txt", "File")];
    let mut launcher = open_over(cx, brain(Ok(found)));
    assert!(
        launcher.calls().contains(&BrainCall::FileSearchGap),
        "a summon asks whether files can be searched"
    );
    launcher.typed("f");
    assert_eq!(
        launcher.ids(),
        ["app:Firefox", "file-setup:Reading your files"],
        "the file-search row is drawn with the commands"
    );
    later(&mut launcher, 119);
    assert_eq!(asked_elsewhere(&launcher), [], "asked before 120 ms");
    later(&mut launcher, 1);
    assert_eq!(
        asked_elsewhere(&launcher),
        [
            BrainCall::Elsewhere("f".into()),
            BrainCall::Offers("f".into())
        ]
    );
    assert_eq!(
        launcher.ids(),
        [
            "app:Firefox",
            "websearch:Search for f",
            "file-setup:Reading your files",
            "file:fire.txt",
        ],
        "web search offers right after main results and above files"
    );
}

/// A browser whose tabs are still being read holds nothing up: the files, pages and offers come
/// as they do, and the tabs are asked for after. **What lands late goes below what is on
/// screen**: with every row in view, the tabs come after the last, and the page row under the
/// pointer is where it was, at the same place, and still the one pointed at.
#[gpui::test]
fn tabs_read_late_land_below_the_rows_on_screen(cx: &mut TestAppContext) {
    let found = vec![
        row("file", "fire.txt", "C:\\fire.txt", "File"),
        row("browser", "Fire safety", "Edge", "History"),
    ];
    let brain = brain(Ok(found));
    brain.set_late_tabs(Some(vec![row("browser-tab", "Fire map", "Edge", "Edge")]));
    let mut launcher = open_over(cx, brain);
    launcher.typed("f");
    later(&mut launcher, 120);
    assert!(launcher.calls().contains(&BrainCall::LateTabs("f".into())));
    assert_eq!(
        launcher.ids(),
        [
            "app:Firefox",
            "websearch:Search for f",
            "file-setup:Reading your files",
            "file:fire.txt",
            "browser:Fire safety",
            "browser-tab:Fire map",
        ]
    );
}

/// **Neither the tabs nor the offers wait for the pages** (D250, D255): with the pages held, as a
/// keystroke's pages wait for its summon's update of the history copies, the files, the tabs and
/// the fallback section land; let go, the pages land above the section, which moves down, and the
/// rows on screen above it stay where they were.
#[gpui::test]
fn the_tabs_and_the_offers_never_wait_for_the_pages(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeBrain::new());
    brain.set_rows(vec![row("app", "Firefox", "", "Application")]);
    let commands = flashrail_core::websearch::commands(
        &flashrail_core::preferences::Search::default().fallbacks,
    );
    let section = flashrail_core::launcher::elsewhere::fallbacks("f", &commands, None);
    brain.set_elsewhere(
        Ok(vec![
            row("file", "fire.txt", "C:\\fire.txt", "File"),
            row("browser-tab", "Fire map", "Edge", "Edge"),
        ]),
        section.clone(),
        None,
    );
    brain.set_pages(vec![row("browser", "Fire safety", "Edge", "History")]);
    brain.hold_pages();
    let mut launcher = open_over(cx, brain.clone());
    launcher.typed("f");
    later(&mut launcher, 120);
    let ids = launcher.ids();
    assert!(
        ids.contains(&"browser-tab:Fire map".to_string())
            && ids.contains(&section[0].id)
            && !ids.contains(&"browser:Fire safety".to_string()),
        "the tabs or the offers waited for the pages: {ids:?}"
    );
    let tab = bounds_of(&mut launcher, "browser-tab:Fire map");

    brain.let_asks_go();
    later(&mut launcher, 10);
    let ids = launcher.ids();
    let at = |id: &str| ids.iter().position(|one| one == id);
    assert!(
        at("app:Firefox").is_some_and(|app| Some(app) < at(&section[0].id))
            && at(&section[0].id).is_some_and(|ws| Some(ws) < at("file:fire.txt"))
            && at("browser-tab:Fire map").is_some_and(|t| Some(t) < at("browser:Fire safety")),
        "expected main -> web search -> files -> tabs -> late pages: {ids:?}"
    );
    assert_eq!(
        bounds_of(&mut launcher, "browser-tab:Fire map"),
        tab,
        "a row on screen moved when the pages landed"
    );
}

/// The page row under the pointer stays put when tabs land: the same row at the same bounds,
/// still the row pointed at.
#[gpui::test]
fn the_row_under_the_pointer_stays_put_when_tabs_land(cx: &mut TestAppContext) {
    let found = vec![
        row("file", "fire.txt", "C:\\fire.txt", "File"),
        row("browser", "Fire safety", "Edge", "History"),
    ];
    let brain = brain(Ok(found));
    let mut launcher = open_over(cx, brain.clone());
    launcher.typed("f");
    later(&mut launcher, 120);
    let page = |launcher: &mut Launcher| {
        launcher
            .ids()
            .iter()
            .position(|id| id == "browser:Fire safety")
            .expect("the page row")
    };
    let at = page(&mut launcher);
    let bounds = launcher
        .cx
        .debug_bounds(Box::leak(format!("row-{at}").into_boxed_str()))
        .expect("the page row drawn");
    launcher
        .cx
        .simulate_mouse_move(bounds.center(), None, gpui::Modifiers::none());
    later(&mut launcher, 10);
    // The next search's tabs come late; its rows are the same until they land.
    brain.set_late_tabs(Some(vec![row("browser-tab", "Fire map", "Edge", "Edge")]));
    launcher.typed(" ");
    later(&mut launcher, 120);
    launcher.cx.run_until_parked();
    assert!(
        launcher.ids().contains(&"browser-tab:Fire map".to_string()),
        "no tabs landed"
    );
    let now = page(&mut launcher);
    let moved = launcher
        .cx
        .debug_bounds(Box::leak(format!("row-{now}").into_boxed_str()))
        .expect("the page row drawn");
    assert_eq!(moved, bounds, "the page row moved when tabs landed");
    let pointed = launcher
        .view
        .read_with(launcher.cx, |view, _| view.pointer_row());
    assert_eq!(pointed, Some(now), "the row pointed at is another row");
}

/// Where `id`'s row is drawn.
fn bounds_of(launcher: &mut Launcher, id: &str) -> gpui::Bounds<gpui::Pixels> {
    let at = launcher
        .ids()
        .iter()
        .position(|one| one == id)
        .unwrap_or_else(|| panic!("no row {id}"));
    launcher
        .cx
        .debug_bounds(Box::leak(format!("row-{at}").into_boxed_str()))
        .unwrap_or_else(|| panic!("the row {id} not drawn"))
}

/// **Late tabs land below a list of one group** (L1PASSB M8): a typed query answered by one
/// group (an application, no web search) draws that group's heading from its first paint, so
/// the tabs read late land below it as a group of their own and the application's row stays
/// where it was.
#[gpui::test]
fn late_tabs_land_below_a_list_of_one_group(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeBrain::new());
    brain.set_rows(vec![row("app", "Firefox", "", "Application")]);
    brain.set_elsewhere(Ok(Vec::new()), Vec::new(), None);
    let mut launcher = open_over(cx, brain.clone());
    launcher.typed("f");
    later(&mut launcher, 120);
    let headed = launcher.view.read_with(launcher.cx, |view, _| {
        matches!(
            view.lines().first(),
            Some(flashrail_core::launcher::list::Line::Heading(_))
        )
    });
    assert!(headed, "a typed query's one group drew no heading");
    let app = bounds_of(&mut launcher, "app:Firefox");
    brain.set_late_tabs(Some(vec![row("browser-tab", "Fire map", "Edge", "Edge")]));
    launcher.typed(" ");
    later(&mut launcher, 120);
    assert_eq!(
        launcher.ids(),
        ["app:Firefox", "browser-tab:Fire map"],
        "no tabs landed"
    );
    assert_eq!(
        bounds_of(&mut launcher, "app:Firefox"),
        app,
        "the row on screen moved"
    );
}

/// **Late tabs land below tabs already in view** (L1PASSB M8): with a tab shown in view above
/// a page and the web search, a tab read late lands below everything under a heading of its
/// own, the tab shown is not shown twice, and the page's row stays where it was.
#[gpui::test]
fn late_tabs_under_tabs_in_view_land_below_everything(cx: &mut TestAppContext) {
    let found = vec![
        row("browser-tab", "Old tab", "Edge", "Edge"),
        row("browser", "Fire safety", "Edge", "History"),
    ];
    let brain = brain(Ok(found));
    let mut launcher = open_over(cx, brain.clone());
    launcher.typed("f");
    later(&mut launcher, 120);
    let page = bounds_of(&mut launcher, "browser:Fire safety");
    brain.set_late_tabs(Some(vec![
        row("browser-tab", "Fire map", "Edge", "Edge"),
        row("browser-tab", "Old tab", "Edge", "Edge"),
    ]));
    launcher.typed(" ");
    later(&mut launcher, 120);
    let ids = launcher.ids();
    assert_eq!(
        ids.last().map(String::as_str),
        Some("browser-tab:Fire map"),
        "{ids:?}"
    );
    assert_eq!(
        ids.iter().filter(|id| *id == "browser-tab:Old tab").count(),
        1,
        "a tab shown was shown twice: {ids:?}"
    );
    let group = launcher.view.read_with(launcher.cx, |view, _| {
        view.rows().0.last().map(|row| row.group.clone())
    });
    assert_eq!(
        group.as_deref(),
        Some(flashrail_core::launcher::elsewhere::MORE_TABS)
    );
    assert_eq!(
        bounds_of(&mut launcher, "browser:Fire safety"),
        page,
        "the page's row moved"
    );
}

#[gpui::test]
fn a_blank_query_gets_only_its_commands(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, brain(Ok(Vec::new())));
    launcher.typed("  ");
    later(&mut launcher, 500);
    assert_eq!(launcher.ids(), ["app:Firefox"]);
    assert_eq!(asked_elsewhere(&launcher), []);
}

#[gpui::test]
fn a_query_replaced_within_120_ms_is_never_looked_for_elsewhere(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, brain(Ok(Vec::new())));
    launcher.typed("f");
    later(&mut launcher, 60);
    launcher.typed("i");
    later(&mut launcher, 200);
    assert_eq!(
        asked_elsewhere(&launcher),
        [
            BrainCall::Elsewhere("fi".into()),
            BrainCall::Offers("fi".into())
        ]
    );
}

#[gpui::test]
fn a_failed_search_elsewhere_says_so_and_the_offers_still_come(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, brain(Err("the index is gone".into())));
    launcher.typed("f");
    later(&mut launcher, 120);
    let status = launcher
        .view
        .read_with(launcher.cx, |view, _| view.status().to_string());
    assert_eq!(status, "File search failed: the index is gone");
    assert_eq!(
        launcher.ids(),
        [
            "app:Firefox",
            "websearch:Search for f",
            "file-setup:Reading your files",
        ],
        "offers should still arrive right after main results when file search fails"
    );
}

/// **Enter on a typed address waits for the files of its query** (CB2B M4), **and a file of
/// that name landing takes the selection the moved address had** (CB2B M5): `paint.net` typed,
/// a fuzzy command (Paintbrush) below the address, the search outside the index held. Enter
/// opens nothing while the files are out; once a folder named `paint.net` lands the address
/// moves below it, the selection goes to the folder, not the first row, and the held Enter
/// opens the folder.
#[gpui::test]
fn enter_on_a_typed_address_waits_for_the_files(cx: &mut TestAppContext) {
    use flashrail_core::launcher::elsewhere::{file_row, with_typed_address};
    let brain = Arc::new(FakeBrain::new());
    let paintbrush = row("app", "Paintbrush", "", "Application");
    brain.set_rows(with_typed_address(vec![paintbrush], "paint.net", None));
    let folder = file_row(&flashrail_core::files::FileHit {
        name: "paint.net".into(),
        path: r"D:\paint.net".into(),
        is_dir: true,
        snippet: None,
        demoted: false,
    });
    brain.set_elsewhere(Ok(vec![folder.clone()]), Vec::new(), None);
    brain.hold_elsewhere();
    let mut launcher = open_over(cx, brain.clone());
    launcher.typed("paint.net");
    later(&mut launcher, 120);
    let at = launcher.selected();
    assert_eq!(launcher.ids()[at], "url:typed", "{:?}", launcher.ids());
    launcher.pressed("enter");
    later(&mut launcher, 50);
    let opened = |launcher: &Launcher| {
        launcher
            .calls()
            .into_iter()
            .filter(|call| matches!(call, BrainCall::Open(..)))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        opened(&launcher),
        [],
        "Enter opened the typed address before the files landed"
    );
    brain.let_asks_go();
    later(&mut launcher, 10);
    let ids = launcher.ids();
    let at = launcher.selected();
    assert_eq!(ids[at], folder.id, "the selection left the folder: {ids:?}");
    assert_eq!(
        opened(&launcher),
        [BrainCall::Open(folder.id.clone(), "paint.net".into())]
    );
}

#[gpui::test]
fn starting_file_search_asks_again_whether_files_can_be_searched(cx: &mut TestAppContext) {
    let brain = brain(Ok(Vec::new()));
    brain.set_opened(Ok(Opened {
        message: "Starting file search.".to_string(),
        follow: Follow::AskFileSearchAgain,
    }));
    let mut launcher = open_over(cx, brain);
    let asked = |launcher: &Launcher| {
        launcher
            .calls()
            .iter()
            .filter(|call| **call == BrainCall::FileSearchGap)
            .count()
    };
    let before = asked(&launcher);
    launcher.pressed("enter");
    assert_eq!(asked(&launcher), before + 1);
}

/// `paint.net` typed with a command `Notes`, a folder `paint.net` found, a page about it
/// remembered and the offers the core makes for it: the search outside the index held, files and
/// the rest apart.
fn paint_net() -> (Arc<FakeBrain>, flashrail_core::launcher::rows::Row) {
    use flashrail_core::launcher::elsewhere::{file_row, offers, with_typed_address};
    let brain = Arc::new(FakeBrain::new());
    brain.set_rows(with_typed_address(
        vec![row("app", "Notes", "", "Application")],
        "paint.net",
        None,
    ));
    let folder = file_row(&flashrail_core::files::FileHit {
        name: "paint.net".into(),
        path: r"D:\paint.net".into(),
        is_dir: true,
        snippet: None,
        demoted: false,
    });
    let commands = flashrail_core::websearch::commands(
        &flashrail_core::preferences::Search::default().fallbacks,
    );
    brain.set_elsewhere(
        Ok(vec![
            folder.clone(),
            row("browser", "Paint.NET download page", "", "Browser"),
        ]),
        offers("paint.net", None, &commands, None),
        None,
    );
    brain.hold_elsewhere();
    (brain, folder)
}

/// The opens the brain was asked for.
fn opened(launcher: &Launcher) -> Vec<BrainCall> {
    launcher
        .calls()
        .into_iter()
        .filter(|call| matches!(call, BrainCall::Open(..)))
        .collect()
}

/// **An Enter held for the files says so and is dropped by a hide** (CB3 M4): Enter on the typed
/// address while the files are still searched opens nothing yet, and the row says it is opening
/// in its kind's place; put away before the files land, nothing opens when they do, and the row
/// says so no longer.
#[gpui::test]
fn an_enter_held_for_the_files_is_dropped_when_the_launcher_is_put_away(cx: &mut TestAppContext) {
    let (brain, _) = paint_net();
    let mut launcher = open_over(cx, brain.clone());
    launcher.typed("paint.net");
    later(&mut launcher, 120);
    let at = launcher.selected();
    assert_eq!(launcher.ids()[at], "url:typed", "{:?}", launcher.ids());
    launcher.pressed("enter");
    later(&mut launcher, 50);
    assert_eq!(opened(&launcher), []);
    let opening = |launcher: &mut Launcher| {
        launcher
            .view
            .read_with(launcher.cx, |view, _| view.opening().map(str::to_string))
    };
    assert_eq!(opening(&mut launcher).as_deref(), Some("url:typed"));
    assert!(
        launcher.cx.debug_bounds("opening").is_some(),
        "the row waiting did not say it was opening"
    );
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|window, cx| view.update(cx, |view, cx| view.put_away(window, cx)));
    brain.let_asks_go();
    later(&mut launcher, 10);
    assert_eq!(opened(&launcher), [], "a page put away was opened");
    assert_eq!(opening(&mut launcher), None);
}

/// **An Enter held for the files is dropped by a move** (CB3 M4): Enter on the typed address,
/// then Down to another row before the files land: nothing opens, neither the address nor the
/// row moved to.
#[gpui::test]
fn an_enter_held_for_the_files_is_dropped_when_the_selection_moves(cx: &mut TestAppContext) {
    let (brain, _) = paint_net();
    let mut launcher = open_over(cx, brain.clone());
    launcher.typed("paint.net");
    later(&mut launcher, 120);
    launcher.pressed("enter");
    later(&mut launcher, 50);
    launcher.pressed("down");
    let at = launcher.selected();
    assert_eq!(launcher.ids()[at], "app:Notes", "{:?}", launcher.ids());
    assert!(launcher.cx.debug_bounds("opening").is_none());
    brain.let_asks_go();
    later(&mut launcher, 10);
    assert_eq!(
        opened(&launcher),
        [],
        "a row Enter was never pressed on was opened"
    );
}

/// **A typed address moved below a file stays with the offers** (CB3 M5, M10): the files land
/// alone first (the pages still held), the address leaves the top and waits rather than sitting
/// under a heading of its own between the files and the pages; once the pages and the offers
/// land it is directly above the fallback section, with the selection on the folder.
#[gpui::test]
fn a_typed_address_moved_below_a_file_lands_with_the_offers(cx: &mut TestAppContext) {
    let (brain, folder) = paint_net();
    let mut launcher = open_over(cx, brain.clone());
    launcher.typed("paint.net");
    later(&mut launcher, 120);
    assert_eq!(launcher.ids()[0], "url:typed", "{:?}", launcher.ids());
    brain.let_files_go();
    later(&mut launcher, 10);
    let ids = launcher.ids();
    assert!(
        ids.contains(&folder.id),
        "the files did not land alone: {ids:?}"
    );
    assert!(
        !ids.iter().any(|id| id.starts_with("browser:")),
        "the pages were not held: {ids:?}"
    );
    assert!(
        !ids.contains(&"url:typed".to_string()),
        "the address sits between the files and the pages: {ids:?}"
    );
    let at = launcher.selected();
    assert_eq!(ids[at], folder.id, "the selection left the folder: {ids:?}");
    brain.let_asks_go();
    later(&mut launcher, 10);
    let ids = launcher.ids();
    let folder_at = ids
        .iter()
        .position(|id| *id == folder.id)
        .expect("the folder");
    let address = ids
        .iter()
        .position(|id| id == "url:typed")
        .expect("the address");
    let page = ids
        .iter()
        .position(|id| id.starts_with("browser:"))
        .expect("the page");
    let section = ids
        .iter()
        .position(|id| id.starts_with(flashrail_core::websearch::ROW_PREFIX))
        .expect("the fallback section");
    assert!(
        folder_at < section && section < page && page < address,
        "expected exact folder match above web search, and demoted address below pages: {ids:?}"
    );
    let at = launcher.selected();
    assert_eq!(ids[at], folder.id, "{ids:?}");
}

/// Web Search / fallback offers appear right after main results and above Files, keeping row 0
/// on the main result so Enter still launches the top app immediately.
#[gpui::test]
fn web_search_appears_after_main_results_and_above_files(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeBrain::new());
    brain.set_rows(vec![row("app", "Spotify", "", "Application")]);
    let commands = flashrail_core::websearch::commands(
        &flashrail_core::preferences::Search::default().fallbacks,
    );
    let web = flashrail_core::launcher::elsewhere::fallbacks("spotify", &commands, None);
    brain.set_elsewhere(
        Ok(vec![
            row("file", "spotify-notes.txt", r"C:\spotify-notes.txt", "File"),
            row(
                "file",
                "spotify-backup.json",
                r"C:\spotify-backup.json",
                "File",
            ),
        ]),
        web.clone(),
        None,
    );
    let mut launcher = open_over(cx, brain);
    launcher.typed("spotify");
    later(&mut launcher, 120);
    let ids = launcher.ids();
    assert_eq!(
        ids,
        [
            "app:Spotify",
            web[0].id.as_str(),
            web[1].id.as_str(),
            web[2].id.as_str(),
            "file:spotify-notes.txt",
            "file:spotify-backup.json",
        ],
        "Web Search must appear immediately after main results and above Files"
    );
    assert_eq!(
        launcher.selected(),
        0,
        "main result remains selected at row 0"
    );
}

/// When no app matches a typed query and a Browser hit lands before Web Search offers,
/// an untouched selection stays pinned at row 0 (`Google Search`) instead of chasing the
/// Browser hit down to row 2.
#[gpui::test]
fn web_search_stays_selected_at_row_zero_when_browser_lands_first(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeBrain::new());
    brain.set_rows(Vec::new());
    let commands = flashrail_core::websearch::commands(
        &flashrail_core::preferences::Search::default().fallbacks,
    );
    let web =
        flashrail_core::launcher::elsewhere::fallbacks("whats the answer to life", &commands, None);
    brain.set_elsewhere(
        Ok(vec![row("browser", "Answer to life", "Zen", "Browser")]),
        web.clone(),
        None,
    );
    let mut launcher = open_over(cx, brain);
    launcher.typed("whats the answer to life");
    later(&mut launcher, 120);
    let ids = launcher.ids();
    assert_eq!(
        ids[0], web[0].id,
        "Web Search should be row 0 when no app matches: {ids:?}"
    );
    assert_eq!(
        launcher.selected(),
        0,
        "untouched selection must stay on row 0 (Web Search) instead of chasing the Browser hit"
    );
}

/// Typing a folder's exact verbatim name (`hiyori`) promotes that exact folder to row 0 (Best
/// Match) ahead of weak scattered index hits and ahead of Web Search fallbacks, while keeping
/// Web Search visible above ordinary child files inside the folder.
#[gpui::test]
fn exact_folder_match_leads_above_weak_results_and_web_search(cx: &mut TestAppContext) {
    use flashrail_core::launcher::elsewhere::{fallbacks, file_row};

    let brain = Arc::new(FakeBrain::new());
    brain.set_rows(vec![row(
        "setting",
        "Hide your account profile information",
        "Personalization",
        "Windows Settings",
    )]);
    let exact_folder = file_row(&flashrail_core::files::FileHit {
        name: "hiyori".into(),
        path: r"C:\hiyori".into(),
        is_dir: true,
        snippet: None,
        demoted: false,
    });
    let nested_file = file_row(&flashrail_core::files::FileHit {
        name: "package.json".into(),
        path: r"C:\hiyori\package.json".into(),
        is_dir: false,
        snippet: None,
        demoted: false,
    });
    let commands = flashrail_core::websearch::commands(
        &flashrail_core::preferences::Search::default().fallbacks,
    );
    let web = fallbacks("hiyori", &commands, None);
    brain.set_elsewhere(
        Ok(vec![exact_folder.clone(), nested_file.clone()]),
        web.clone(),
        None,
    );
    let mut launcher = open_over(cx, brain);
    launcher.typed("hiyori");
    later(&mut launcher, 120);

    let ids = launcher.ids();
    assert_eq!(
        ids[0], exact_folder.id,
        "exact folder match must be row 0 (Best Match): {ids:?}"
    );
    let pos = |id: &str| ids.iter().position(|one| one == id).expect(id);
    assert!(
        pos(&exact_folder.id) < pos(&web[0].id) && pos(&web[0].id) < pos(&nested_file.id),
        "expected exact folder < web search < nested file: {ids:?}"
    );
    assert_eq!(
        launcher.selected(),
        0,
        "untouched selection must land on the exact folder at row 0"
    );
}

/// Pressing Enter before the 120 ms `elsewhere::DELAY` expires on a query with 0 root matches
/// wakes file/fallback lookup immediately (0 ms) and opens the promoted exact folder (or Web
/// Search if no exact file matches), while Escape before files land cancels the held Enter.
#[gpui::test]
fn fast_enter_before_120_ms_wakes_elsewhere_and_opens_exact_folder(cx: &mut TestAppContext) {
    use flashrail_core::launcher::elsewhere::{fallbacks, file_row};

    let commands = flashrail_core::websearch::commands(
        &flashrail_core::preferences::Search::default().fallbacks,
    );

    // 1. Exact folder present: fast Enter at 20 ms wakes lookup immediately and opens `C:\hiyori`.
    let brain = Arc::new(FakeBrain::new());
    brain.set_rows(Vec::new());
    let exact_folder = file_row(&flashrail_core::files::FileHit {
        name: "hiyori".into(),
        path: r"C:\hiyori".into(),
        is_dir: true,
        snippet: None,
        demoted: false,
    });
    let web = fallbacks("hiyori", &commands, None);
    brain.set_elsewhere(Ok(vec![exact_folder.clone()]), web, None);
    let mut launcher = open_over(cx, brain);
    launcher.typed("hiyori");
    later(&mut launcher, 20);
    launcher.pressed("enter");
    launcher.cx.run_until_parked();
    assert_eq!(
        opened(&launcher),
        [BrainCall::Open(exact_folder.id.clone(), "hiyori".into())],
        "fast Enter before 120 ms must wake lookup and open the exact folder without a second Enter"
    );

    // 2. No exact file: fast Enter at 20 ms waits past ordinary files for Web Search and opens row 0.
    let brain_web = Arc::new(FakeBrain::new());
    brain_web.set_rows(Vec::new());
    let prefix_file = file_row(&flashrail_core::files::FileHit {
        name: "hiyori-notes.txt".into(),
        path: r"C:\hiyori-notes.txt".into(),
        is_dir: false,
        snippet: None,
        demoted: false,
    });
    let web2 = fallbacks("hiyori", &commands, None);
    brain_web.set_elsewhere(Ok(vec![prefix_file]), web2.clone(), None);
    let mut launcher_web = open_over(cx, brain_web);
    launcher_web.typed("hiyori");
    later(&mut launcher_web, 20);
    launcher_web.pressed("enter");
    launcher_web.cx.run_until_parked();
    assert_eq!(
        opened(&launcher_web),
        [BrainCall::Open(web2[0].id.clone(), "hiyori".into())],
        "fast Enter with no exact file must open Web Search row 0 instead of an ordinary file"
    );

    // 3. Escape while held Enter waits for slow files drops the held Enter cleanly.
    let brain_cancel = Arc::new(FakeBrain::new());
    brain_cancel.set_rows(Vec::new());
    brain_cancel.set_elsewhere(
        Ok(vec![exact_folder]),
        fallbacks("hiyori", &commands, None),
        None,
    );
    brain_cancel.hold_elsewhere();
    let mut launcher_cancel = open_over(cx, brain_cancel.clone());
    launcher_cancel.typed("hiyori");
    later(&mut launcher_cancel, 20);
    launcher_cancel.pressed("enter");
    launcher_cancel.pressed("escape");
    brain_cancel.let_asks_go();
    later(&mut launcher_cancel, 10);
    assert_eq!(
        opened(&launcher_cancel),
        [],
        "Escape before files land must cancel held Enter"
    );

    // 4. Non-actionable `file-setup` notice as the only row before 120 ms still wakes offers on Enter.
    let brain_gap = Arc::new(FakeBrain::new());
    brain_gap.set_rows(Vec::new());
    let web_gap = fallbacks("hiyori", &commands, None);
    brain_gap.set_elsewhere(
        Ok(Vec::new()),
        web_gap.clone(),
        Some(row("file-setup", "Reading your files", "", "Files")),
    );
    let mut launcher_gap = open_over(cx, brain_gap);
    launcher_gap.typed("hiyori");
    later(&mut launcher_gap, 20);
    launcher_gap.pressed("enter");
    launcher_gap.cx.run_until_parked();
    assert_eq!(
        opened(&launcher_gap),
        [BrainCall::Open(web_gap[0].id.clone(), "hiyori".into())],
        "fast Enter on a sole non-actionable file-setup notice must wake and open Web Search"
    );
}

/// When multiple exact folders arrive for a URL-shaped query (`paint.net`), selection and held
/// Enter follow the shallowest promoted folder at row 0 (not the deeper backup that arrived first);
/// and a no-op arrow key on a 1-row list never pins selection away from row 0 when files promote.
#[gpui::test]
fn multi_folder_typed_address_follows_shallowest_and_noop_arrow_keeps_top(cx: &mut TestAppContext) {
    use flashrail_core::launcher::elsewhere::{fallbacks, file_row, with_typed_address};

    // 1. Multiple exact `paint.net` folders arriving deep-first: shallow `D:\paint.net` wins row 0.
    let brain = Arc::new(FakeBrain::new());
    brain.set_rows(with_typed_address(Vec::new(), "paint.net", None));
    let deep = file_row(&flashrail_core::files::FileHit {
        name: "paint.net".into(),
        path: r"C:\Users\me\backup\paint.net".into(),
        is_dir: true,
        snippet: None,
        demoted: false,
    });
    let shallow = file_row(&flashrail_core::files::FileHit {
        name: "paint.net".into(),
        path: r"D:\paint.net".into(),
        is_dir: true,
        snippet: None,
        demoted: false,
    });
    brain.set_elsewhere(Ok(vec![deep, shallow.clone()]), Vec::new(), None);
    brain.hold_elsewhere();
    let mut launcher = open_over(cx, brain.clone());
    launcher.typed("paint.net");
    later(&mut launcher, 120);
    launcher.pressed("enter");
    brain.let_asks_go();
    later(&mut launcher, 10);
    assert_eq!(launcher.ids()[0], shallow.id);
    assert_eq!(launcher.selected(), 0);
    assert_eq!(
        opened(&launcher),
        [BrainCall::Open(shallow.id.clone(), "paint.net".into())]
    );

    // 2. No-op Down press on a 1-row weak list does not chase the weak row to row 1 at 120 ms.
    let brain2 = Arc::new(FakeBrain::new());
    brain2.set_rows(vec![row(
        "setting",
        "Hide your account profile information",
        "Personalization",
        "Windows Settings",
    )]);
    let hiyori = file_row(&flashrail_core::files::FileHit {
        name: "hiyori".into(),
        path: r"C:\hiyori".into(),
        is_dir: true,
        snippet: None,
        demoted: false,
    });
    let commands = flashrail_core::websearch::commands(
        &flashrail_core::preferences::Search::default().fallbacks,
    );
    brain2.set_elsewhere(
        Ok(vec![hiyori.clone()]),
        fallbacks("hiyori", &commands, None),
        None,
    );
    let mut launcher2 = open_over(cx, brain2);
    launcher2.typed("hiyori");
    launcher2.pressed("down");
    later(&mut launcher2, 120);
    assert_eq!(launcher2.ids()[0], hiyori.id);
    assert_eq!(
        launcher2.selected(),
        0,
        "no-op Down on 1-row list must keep selection on promoted row 0"
    );
}

/// Background `FileIndexChanged` events (caused by unrelated NTFS activity on `C:\`) must NEVER
/// re-run `search()` / `elsewhere()` / `offers()` or wipe results into a `"No results"` flash;
/// instead they query ONLY `refresh_files` off-thread, do nothing when file rows are unchanged,
/// and update ONLY file rows in-place when a matching file is actually created or deleted.
#[gpui::test]
fn file_index_changed_refreshes_files_in_place_without_flashing_or_re_searching(
    cx: &mut TestAppContext,
) {
    use flashrail_core::launcher::elsewhere::{fallbacks, file_row};

    let commands = flashrail_core::websearch::commands(
        &flashrail_core::preferences::Search::default().fallbacks,
    );
    let brain = Arc::new(FakeBrain::new());
    brain.set_rows(Vec::new());
    let hiyori = file_row(&flashrail_core::files::FileHit {
        name: "hiyori".into(),
        path: r"C:\hiyori".into(),
        is_dir: true,
        snippet: None,
        demoted: false,
    });
    let notes = file_row(&flashrail_core::files::FileHit {
        name: "notes.md".into(),
        path: r"C:\hiyori\notes.md".into(),
        is_dir: false,
        snippet: None,
        demoted: false,
    });
    let web = fallbacks("hiyori", &commands, None);
    brain.set_elsewhere(Ok(vec![hiyori.clone()]), web.clone(), None);

    let mut launcher = open_over(cx, brain.clone());
    launcher.typed("hiyori");
    later(&mut launcher, 120);
    let initial_ids = launcher.ids();
    assert_eq!(initial_ids[0], hiyori.id);
    assert!(initial_ids.contains(&web[0].id));

    let count_full_calls = |launcher: &Launcher| {
        launcher
            .calls()
            .into_iter()
            .filter(|call| {
                matches!(
                    call,
                    BrainCall::Search(_) | BrainCall::Elsewhere(_) | BrainCall::Offers(_)
                )
            })
            .count()
    };
    let baseline_full = count_full_calls(&launcher);

    // 1. Unrelated FileIndexChanged (file hits unchanged): zero full re-searches, rows untouched.
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|_, cx| view.update(cx, |v, cx| v.file_index_changed(cx)));
    launcher.cx.run_until_parked();
    assert_eq!(count_full_calls(&launcher), baseline_full);
    assert_eq!(launcher.ids(), initial_ids);
    assert_eq!(launcher.selected(), 0);

    // 2. New matching file arrives on disk: updated in-place below Web Search without re-searching.
    brain.set_elsewhere(Ok(vec![hiyori.clone(), notes.clone()]), web.clone(), None);
    later(&mut launcher, 600);
    launcher
        .cx
        .update(|_, cx| view.update(cx, |v, cx| v.file_index_changed(cx)));
    launcher.cx.run_until_parked();
    assert_eq!(count_full_calls(&launcher), baseline_full);
    assert!(
        launcher
            .calls()
            .iter()
            .any(|call| matches!(call, BrainCall::RefreshFiles(q) if q == "hiyori")),
        "expected file-only RefreshFiles call"
    );
    let after_add = launcher.ids();
    assert_eq!(after_add[0], hiyori.id);
    assert!(after_add.contains(&web[0].id));
    assert!(after_add.contains(&notes.id));

    // 3. Matching file deleted on disk: removed cleanly in-place, row 0 and Web Search intact.
    brain.set_elsewhere(Ok(vec![hiyori.clone()]), web.clone(), None);
    later(&mut launcher, 600);
    launcher
        .cx
        .update(|_, cx| view.update(cx, |v, cx| v.file_index_changed(cx)));
    launcher.cx.run_until_parked();
    assert_eq!(count_full_calls(&launcher), baseline_full);
    assert_eq!(launcher.ids(), initial_ids);
    assert_eq!(launcher.selected(), 0);

    // 4. Rapid burst inside the 500 ms throttle coalesces into one deferred check that runs after
    // 500 ms (and is cancelled cleanly if the launcher is put away first).
    brain.set_elsewhere(Ok(vec![hiyori.clone(), notes.clone()]), web.clone(), None);
    later(&mut launcher, 100);
    let refreshes_before_burst = launcher
        .calls()
        .iter()
        .filter(|c| matches!(c, BrainCall::RefreshFiles(_)))
        .count();
    launcher
        .cx
        .update(|_, cx| view.update(cx, |v, cx| v.file_index_changed(cx)));
    launcher
        .cx
        .update(|_, cx| view.update(cx, |v, cx| v.file_index_changed(cx)));
    launcher.cx.run_until_parked();
    assert_eq!(
        launcher
            .calls()
            .iter()
            .filter(|c| matches!(c, BrainCall::RefreshFiles(_)))
            .count(),
        refreshes_before_burst,
        "burst inside 500 ms window must debounce rather than querying immediately"
    );
    later(&mut launcher, 450);
    assert!(
        launcher.ids().contains(&notes.id),
        "debounced trailing refresh must populate newly created file after 500 ms"
    );

    // Put-away cancels any armed debounce timer so zero hidden work runs.
    later(&mut launcher, 100);
    let refreshes_before_hide = launcher
        .calls()
        .iter()
        .filter(|c| matches!(c, BrainCall::RefreshFiles(_)))
        .count();
    launcher
        .cx
        .update(|_, cx| view.update(cx, |v, cx| v.file_index_changed(cx)));
    launcher
        .cx
        .update(|window, cx| view.update(cx, |v, cx| v.put_away(window, cx)));
    later(&mut launcher, 600);
    assert_eq!(
        launcher
            .calls()
            .iter()
            .filter(|c| matches!(c, BrainCall::RefreshFiles(_)))
            .count(),
        refreshes_before_hide,
        "putting launcher away must cancel armed debounce timer"
    );

    // 5. Cold-start race: FileIndexChanged (`Indexing -> None` + matching file) arriving while
    // `look_elsewhere` is still in flight triggers a deferred file refresh once it settles.
    let cold_brain = Arc::new(FakeBrain::new());
    cold_brain.set_rows(Vec::new());
    cold_brain.set_elsewhere(
        Ok(Vec::new()),
        web.clone(),
        Some(row("file-setup", "Reading your files", "", "Files")),
    );
    cold_brain.hold_elsewhere();
    let mut cold = open_over(cx, cold_brain.clone());
    cold.typed("hiyori");
    later(&mut cold, 120);
    // Files have not landed yet (`elsewhere_pending == Some(id)`): index finishes crawling now!
    cold_brain.set_elsewhere(Ok(vec![hiyori.clone()]), web, None);
    let cold_view = cold.view.clone();
    cold.cx
        .update(|_, cx| cold_view.update(cx, |v, cx| v.file_index_changed(cx)));
    cold.cx.run_until_parked();
    // Release the stale gated `elsewhere` response; deferred refresh populates `C:\hiyori`.
    cold_brain.let_asks_go();
    later(&mut cold, 10);
    assert_eq!(
        cold.ids()[0],
        hiyori.id,
        "deferred refresh after mid-elsewhere FileIndexChanged must populate newly indexed folder"
    );
    assert!(
        !cold.ids().iter().any(|id| id.starts_with("file-setup:")),
        "stale Reading your files notice must be cleared"
    );
}
