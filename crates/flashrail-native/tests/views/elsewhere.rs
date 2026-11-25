//! Below the commands: the file-search row in the same paint, then a moment later what was found
//! outside the index, then the offers.

use std::sync::Arc;
use std::time::Duration;

use gpui::TestAppContext;
use flashrail_core::launcher::enter::{Follow, Opened};
use flashrail_native::ui::brain::{BrainCall, FakeBrain};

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
            "file-setup:Reading your files",
            "file:fire.txt",
            "websearch:Search for f"
        ],
        "found below the commands, the offers last"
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
    assert!(launcher
        .calls()
        .contains(&BrainCall::LateTabs("f".into())));
    assert_eq!(
        launcher.ids(),
        [
            "app:Firefox",
            "file-setup:Reading your files",
            "file:fire.txt",
            "browser:Fire safety",
            "websearch:Search for f",
            "browser-tab:Fire map",
        ]
    );
}

/// **Pages from history copies still being made fresh are taken again** (D247 b): the pages of
/// the copies on disk come with the rest, the fresh copies' after, and a page visited since
/// lands below the pages on screen while the page shown stays where it was.
#[gpui::test]
fn pages_made_fresh_late_land_below_the_pages_on_screen(cx: &mut TestAppContext) {
    let found = vec![
        row("file", "fire.txt", "C:\\fire.txt", "File"),
        row("browser", "Fire safety", "Edge", "History"),
    ];
    let brain = brain(Ok(found));
    brain.set_fresh_pages(Some(Some(vec![
        row("browser", "Fire drill", "Edge", "History"),
        row("browser", "Fire safety", "Edge", "History"),
    ])));
    let mut launcher = open_over(cx, brain.clone());
    launcher.typed("f");
    later(&mut launcher, 120);
    let ids = launcher.ids();
    let at = |id: &str| ids.iter().position(|one| one == id);
    assert_eq!(
        ids.iter().filter(|id| *id == "browser:Fire safety").count(),
        1,
        "a page shown was shown twice: {ids:?}"
    );
    assert!(
        at("browser:Fire safety") < at("browser:Fire drill"),
        "the page visited since moved the page shown: {ids:?}"
    );

    // Nothing lands when the pages are the fresh copies' already.
    brain.set_fresh_pages(None);
    let page = bounds_of(&mut launcher, "browser:Fire safety");
    launcher.typed(" ");
    later(&mut launcher, 120);
    assert!(!launcher.ids().contains(&"browser:Fire drill".to_string()));
    assert_eq!(bounds_of(&mut launcher, "browser:Fire safety"), page);
}

/// **A page the fresh copies no longer hold goes** (CB4 M4): a page deleted from the browser's
/// history since its copy was made is shown from the copy on disk, and taken away once the fresh
/// copies answer without it; fresh copies that hold no page take every page row away; an update
/// that answered nothing (it failed) changes nothing.
#[gpui::test]
fn a_page_the_fresh_copies_no_longer_hold_goes(cx: &mut TestAppContext) {
    let found = vec![
        row("file", "fire.txt", "C:\\fire.txt", "File"),
        row("browser", "Fire safety", "Edge", "History"),
        row("browser", "Fire deleted", "Edge", "History"),
    ];
    let brain = brain(Ok(found));
    brain.set_fresh_pages(Some(Some(vec![row(
        "browser",
        "Fire safety",
        "Edge",
        "History",
    )])));
    let mut launcher = open_over(cx, brain.clone());
    launcher.typed("f");
    later(&mut launcher, 120);
    let ids = launcher.ids();
    assert!(
        !ids.contains(&"browser:Fire deleted".to_string()),
        "a page the fresh copies no longer hold stayed: {ids:?}"
    );
    assert!(ids.contains(&"browser:Fire safety".to_string()), "{ids:?}");

    brain.set_fresh_pages(Some(Some(Vec::new())));
    launcher.typed(" ");
    later(&mut launcher, 120);
    let ids = launcher.ids();
    assert!(
        !ids.iter().any(|id| id.starts_with("browser:")),
        "fresh copies holding no page left pages: {ids:?}"
    );
    assert!(ids.contains(&"file:fire.txt".to_string()), "{ids:?}");

    brain.set_fresh_pages(Some(None));
    launcher.typed("i");
    later(&mut launcher, 120);
    let ids = launcher.ids();
    assert!(
        ids.contains(&"browser:Fire safety".to_string())
            && ids.contains(&"browser:Fire deleted".to_string()),
        "an update that answered nothing took pages away: {ids:?}"
    );
}

/// **Neither the tabs nor the offers wait for the pages** (D250): with the pages held, as a
/// keystroke's pages wait for its summon's update of the history copies, the files, the tabs and
/// the fallback section land; let go, the pages land above the section, and the rows on screen
/// stay where they were.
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
        at("browser:Fire safety").is_some_and(|page| Some(page) < at(&section[0].id)),
        "the pages did not land above the fallback section: {ids:?}"
    );
    assert_eq!(
        ids[ids.len() - section.len()..]
            .iter()
            .cloned()
            .collect::<Vec<_>>(),
        section.iter().map(|row| row.id.clone()).collect::<Vec<_>>(),
        "the fallback section is not last"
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
    assert!(launcher.ids().contains(&"browser-tab:Fire map".to_string()), "no tabs landed");
    let now = page(&mut launcher);
    let moved = launcher
        .cx
        .debug_bounds(Box::leak(format!("row-{now}").into_boxed_str()))
        .expect("the page row drawn");
    assert_eq!(moved, bounds, "the page row moved when tabs landed");
    let pointed = launcher.view.read_with(launcher.cx, |view, _| view.pointer_row());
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
        launcher.ids().last().map(String::as_str),
        Some("websearch:Search for f")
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
        page < address && address + 1 == section,
        "the address is not directly above the fallback section: {ids:?}"
    );
    let at = launcher.selected();
    assert_eq!(ids[at], folder.id, "{ids:?}");
}
