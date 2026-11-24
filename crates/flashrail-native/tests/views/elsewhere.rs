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
