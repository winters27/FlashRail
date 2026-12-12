//! The action panel: its keys, its filter, an action's own chord, the undo it offers, and a
//! switch read again in place after an action.

use gpui::TestAppContext;
use flashrail_core::action::ActionInfo;
use flashrail_core::action_keys::{Modifier, Shortcut};
use flashrail_native::shell::Command;
use flashrail_native::ui::brain::{BrainCall, FakeBrain};

use crate::{open_over, row, Launcher};

fn actions() -> Vec<ActionInfo> {
    let action = |id: &str, title: &str, primary, shortcut| ActionInfo {
        id: id.to_string(),
        title: title.to_string(),
        icon: "Gear",
        primary,
        shortcut,
        destructive: false,
    };
    vec![
        action("flashrail.open", "Open", true, None),
        action(
            "flashrail.copyPath",
            "Copy Path",
            false,
            Some(Shortcut {
                modifiers: vec![Modifier::Ctrl, Modifier::Shift],
                key: "c".to_string(),
            }),
        ),
        action("flashrail.file.trash", "Move to Recycle Bin", false, None),
    ]
}

fn panel(launcher: &mut Launcher) -> Option<(usize, String)> {
    launcher.view.read_with(launcher.cx, |view, _| {
        view.panel()
            .1
            .map(|(selected, filter)| (selected, filter.to_string()))
    })
}

fn status(launcher: &mut Launcher) -> String {
    launcher
        .view
        .read_with(launcher.cx, |view, _| view.status().to_string())
}

fn brain() -> std::sync::Arc<FakeBrain> {
    let brain = std::sync::Arc::new(FakeBrain::new());
    brain.set_rows(vec![row("file", "report.pdf", "C:\\report.pdf", "File")]);
    brain.set_actions(
        actions(),
        ("Moved report.pdf to the bin".to_string(), Some(7)),
    );
    brain
}

#[gpui::test]
fn the_panel_opens_moves_runs_and_offers_the_undo(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, brain());
    launcher.pressed("ctrl-k");
    assert_eq!(panel(&mut launcher), Some((0, String::new())));
    launcher.pressed("up");
    assert_eq!(panel(&mut launcher), Some((2, String::new())), "Up wraps");
    launcher.pressed("enter");
    assert_eq!(
        panel(&mut launcher),
        None,
        "running an entry closes the panel"
    );
    assert!(launcher.calls().contains(&BrainCall::RunAction(
        "flashrail.file.trash".into(),
        "file:report.pdf".into()
    )));
    assert_eq!(
        status(&mut launcher),
        "Moved report.pdf to the bin \u{b7} Ctrl+Z to undo"
    );
    launcher.pressed("ctrl-z");
    assert!(launcher.calls().contains(&BrainCall::Undo(7)));
    assert_eq!(status(&mut launcher), "Put back");
}

#[gpui::test]
fn the_filter_takes_the_keys_and_escape_clears_it_then_closes(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, brain());
    launcher.pressed("ctrl-k");
    launcher.typed("pa");
    assert_eq!(panel(&mut launcher), Some((0, "pa".to_string())));
    assert_eq!(
        launcher.query(),
        "",
        "the field did not take the panel's keys"
    );
    let _ = launcher.commands();
    launcher.pressed("escape");
    assert_eq!(panel(&mut launcher), Some((0, String::new())));
    launcher.pressed("escape");
    assert_eq!(panel(&mut launcher), None);
    assert!(
        !launcher
            .commands()
            .iter()
            .any(|command| matches!(command, Command::Hide)),
        "Escape in the panel put the launcher away"
    );
    launcher.pressed("ctrl-k");
    launcher.pressed("ctrl-k");
    assert_eq!(
        panel(&mut launcher),
        None,
        "the chord that opens it closes it"
    );
}

/// With five actions or fewer, a filter emptied (Escape, or Backspace to nothing) and so no
/// longer drawn still filters the next letter typed.
#[gpui::test]
fn an_emptied_filter_takes_the_next_letter(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, brain());
    launcher.pressed("ctrl-k");
    launcher.typed("pa");
    launcher.pressed("escape");
    assert_eq!(panel(&mut launcher), Some((0, String::new())));
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    launcher.typed("c");
    assert_eq!(
        panel(&mut launcher),
        Some((0, "c".to_string())),
        "a letter after Escape went nowhere"
    );
    launcher.pressed("backspace");
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    launcher.typed("m");
    assert_eq!(
        panel(&mut launcher),
        Some((0, "m".to_string())),
        "a letter after Backspace to nothing went nowhere"
    );
}

/// With more than five actions the filter is a field with the keyboard: its caret moves and its
/// selection is typed over, as in the search field; Escape empties it, and closing the panel
/// hands the keyboard back to the search field.
#[gpui::test]
fn the_filter_is_a_field_with_a_caret(cx: &mut TestAppContext) {
    let brain = brain();
    let mut many = actions();
    for title in ["Rename", "Reveal", "Share"] {
        many.push(ActionInfo {
            id: format!("flashrail.{title}"),
            title: title.to_string(),
            icon: "Gear",
            primary: false,
            shortcut: None,
            destructive: false,
        });
    }
    brain.set_actions(many, (String::new(), None));
    let mut launcher = open_over(cx, brain);
    launcher.pressed("ctrl-k");
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    let focused = |launcher: &mut Launcher| {
        let view = launcher.view.clone();
        launcher.cx.update(|window, cx| {
            let view = view.read(cx);
            (
                view.filter_focused(window, cx),
                view.field_focused(window, cx),
            )
        })
    };
    assert_eq!(
        focused(&mut launcher),
        (true, false),
        "the filter field has no keyboard"
    );
    launcher.typed("rame");
    launcher.pressed("left left");
    launcher.typed("n");
    assert_eq!(
        panel(&mut launcher),
        Some((0, "ranme".to_string())),
        "the letter did not go in at the caret"
    );
    launcher.pressed("shift-home");
    launcher.typed("Re");
    assert_eq!(panel(&mut launcher), Some((0, "Reme".to_string())));
    launcher.pressed("escape");
    assert_eq!(panel(&mut launcher), Some((0, String::new())));
    launcher.typed("sh");
    assert_eq!(panel(&mut launcher), Some((0, "sh".to_string())));
    assert_eq!(
        launcher.query(),
        "",
        "the search field took the filter's letters"
    );
    launcher.pressed("escape escape");
    assert_eq!(panel(&mut launcher), None);
    assert_eq!(
        focused(&mut launcher),
        (false, true),
        "the search field did not get the keyboard back"
    );
}

#[gpui::test]
fn an_actions_own_chord_runs_it(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, brain());
    launcher.pressed("ctrl-shift-c");
    assert!(launcher.calls().contains(&BrainCall::RunAction(
        "flashrail.copyPath".into(),
        "file:report.pdf".into()
    )));
}

#[gpui::test]
fn the_action_key_says_when_there_is_nothing_to_act_on(cx: &mut TestAppContext) {
    let bare = std::sync::Arc::new(FakeBrain::new());
    bare.set_rows(vec![row("app", "Firefox", "", "Application")]);
    let mut launcher = open_over(cx, bare);
    launcher.pressed("ctrl-k");
    assert_eq!(panel(&mut launcher), None);
    assert_eq!(status(&mut launcher), "No actions here");
}

#[gpui::test]
fn a_switch_reads_where_it_is_after_an_action_without_a_search(cx: &mut TestAppContext) {
    let brain = brain();
    let mut switch = row("system", "Bluetooth", "", "System Control");
    switch.toggle = Some(false);
    brain.set_rows(vec![switch]);
    brain.set_switched(true);
    let mut launcher = open_over(cx, brain);
    let searches = |launcher: &Launcher| {
        launcher
            .calls()
            .iter()
            .filter(|call| matches!(call, BrainCall::Search(_)))
            .count()
    };
    let before = searches(&launcher);
    launcher.pressed("ctrl-k down enter");
    assert!(launcher
        .calls()
        .contains(&BrainCall::Switches(vec!["system:Bluetooth".into()])));
    let toggle = launcher
        .view
        .read_with(launcher.cx, |view, _| view.rows().0[0].toggle);
    assert_eq!(toggle, Some(true));
    assert_eq!(searches(&launcher), before, "the list was searched again");
}

/// A frame drawn `after_ms` from now: how far shown the Flashrail menu and the action panel are.
fn drawn_after(launcher: &mut Launcher, after_ms: u64) -> (Option<f32>, Option<f32>) {
    launcher
        .cx
        .executor()
        .advance_clock(std::time::Duration::from_millis(after_ms));
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    launcher
        .view
        .read_with(launcher.cx, |view, _| view.popovers_drawn())
}

/// The action panel and the Flashrail menu appear over 150 ms and go over 100 ms, still drawn
/// while they go, as v0.4.8's popovers did.
#[gpui::test]
fn the_popovers_appear_over_150_ms_and_go_over_100(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, brain());
    launcher.pressed("ctrl-k");
    let (_, opened) = drawn_after(&mut launcher, 0);
    assert_eq!(opened, Some(0.0), "the panel starts hidden");
    let (_, half) = drawn_after(&mut launcher, 75);
    assert!(
        half.is_some_and(|t| (t - 0.875).abs() < 0.01),
        "half way in: {half:?}"
    );
    assert_eq!(drawn_after(&mut launcher, 75).1, Some(1.0));
    launcher.pressed("escape");
    assert_eq!(panel(&mut launcher), None);
    assert_eq!(
        drawn_after(&mut launcher, 0).1,
        Some(1.0),
        "it starts going at the next frame"
    );
    let (_, going) = drawn_after(&mut launcher, 50);
    assert!(
        going.is_some_and(|t| t > 0.0 && t < 0.2),
        "half way out the panel is still drawn, nearly gone: {going:?}"
    );
    assert_eq!(drawn_after(&mut launcher, 50).1, None, "gone at 100 ms");

    let view = launcher.view.clone();
    launcher
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.toggle_menu(cx)));
    assert_eq!(drawn_after(&mut launcher, 0).0, Some(0.0));
    assert_eq!(drawn_after(&mut launcher, 150).0, Some(1.0));
}

/// A popover closed while it still appears goes from how far it was shown, and one reopened while
/// it still goes comes back from there: neither jumps.
#[gpui::test]
fn a_popover_reversed_part_way_carries_on_from_where_it_was(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, brain());
    launcher.pressed("ctrl-k");
    drawn_after(&mut launcher, 0);
    let (_, coming) = drawn_after(&mut launcher, 75);
    let coming = coming.expect("the panel is drawn");
    launcher.pressed("escape");
    let (_, going) = drawn_after(&mut launcher, 0);
    assert!(
        going.is_some_and(|t| (t - coming).abs() < 0.01),
        "closed at {coming} shown, it went from {going:?}"
    );
    let (_, going) = drawn_after(&mut launcher, 10);
    let going = going.expect("the panel is still going");
    launcher.pressed("ctrl-k");
    let (_, back) = drawn_after(&mut launcher, 0);
    assert!(
        back.is_some_and(|t| (t - going).abs() < 0.01),
        "reopened at {going} shown, it came back from {back:?}"
    );
}

/// A popover open when the launcher is put away is not drawn again at the next summon: a hidden
/// window draws no frame for it to go in.
#[gpui::test]
fn a_popover_open_at_a_dismissal_is_not_drawn_at_the_next_summon(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, brain());
    let view = launcher.view.clone();
    for open in ["the action panel", "the Flashrail menu"] {
        if open == "the action panel" {
            launcher.pressed("ctrl-k");
        } else {
            launcher
                .cx
                .update(|_, cx| view.update(cx, |view, cx| view.toggle_menu(cx)));
        }
        drawn_after(&mut launcher, 200);
        assert_ne!(
            drawn_after(&mut launcher, 0),
            (None, None),
            "{open} is not drawn"
        );
        launcher.cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.put_away(window, cx);
                view.summoned(window, cx);
            })
        });
        assert_eq!(
            drawn_after(&mut launcher, 0),
            (None, None),
            "{open}, open at the dismissal, is drawn in the summon's first frame"
        );
    }
}

/// A Flashrail menu on its way out takes no press: Escape, then a press where "Quit Flashrail" is drawn
/// within its 100 ms, quits nothing.
#[gpui::test]
fn a_closing_menu_takes_no_press(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, brain());
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.toggle_menu(cx)));
    drawn_after(&mut launcher, 200);
    let quit = launcher
        .cx
        .debug_bounds("flashrail-menu-entry-5")
        .expect("Quit Flashrail is not drawn");
    launcher.pressed("escape");
    drawn_after(&mut launcher, 0);
    drawn_after(&mut launcher, 40);
    assert!(
        launcher
            .view
            .read_with(launcher.cx, |view, _| view.popovers_drawn().0.is_some()),
        "the menu is not drawn while it goes"
    );
    launcher
        .cx
        .simulate_click(quit.center(), gpui::Modifiers::none());
    launcher.cx.run_until_parked();
    assert!(
        !launcher.calls().contains(&BrainCall::Quit),
        "a press on the closing menu quit Flashrail"
    );
}

/// An action panel on its way out takes no press either: Escape, then a press where its first
/// action is drawn within its 100 ms, runs nothing.
#[gpui::test]
fn a_closing_panel_takes_no_press(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, brain());
    launcher.pressed("ctrl-k");
    drawn_after(&mut launcher, 200);
    let first = launcher
        .cx
        .debug_bounds("action-panel-entry-0")
        .expect("the panel's first action is not drawn");
    launcher.pressed("escape");
    drawn_after(&mut launcher, 0);
    drawn_after(&mut launcher, 40);
    assert!(
        launcher
            .view
            .read_with(launcher.cx, |view, _| view.popovers_drawn().1.is_some()),
        "the panel is not drawn while it goes"
    );
    launcher
        .cx
        .simulate_click(first.center(), gpui::Modifiers::none());
    launcher.cx.run_until_parked();
    assert!(
        !launcher
            .calls()
            .iter()
            .any(|call| matches!(call, BrainCall::RunAction(..) | BrainCall::Open(..))),
        "a press on the closing panel ran its action"
    );
}

/// With less motion asked for, a popover is there at once and gone at once.
#[gpui::test]
fn with_less_motion_a_popover_comes_and_goes_at_once(cx: &mut TestAppContext) {
    let brain = brain();
    brain.set_system_settings(flashrail_core::session::SystemSettings {
        reduce_motion: true,
        ..Default::default()
    });
    let mut launcher = open_over(cx, brain);
    launcher.pressed("ctrl-k");
    assert_eq!(drawn_after(&mut launcher, 0).1, Some(1.0));
    launcher.pressed("escape");
    assert_eq!(drawn_after(&mut launcher, 0).1, None);
}

/// The filter's words start on the entries' labels' column, after a search glyph on their
/// glyphs' column; each entry the filter keeps lights the letters it matched.
#[gpui::test]
fn the_filter_sits_on_the_entries_columns_and_lights_their_matches(cx: &mut TestAppContext) {
    let brain = brain();
    let mut many = actions();
    for title in ["Rename", "Reveal", "Share"] {
        many.push(ActionInfo {
            id: format!("flashrail.{title}"),
            title: title.to_string(),
            icon: "Gear",
            primary: false,
            shortcut: None,
            destructive: false,
        });
    }
    brain.set_actions(many, (String::new(), None));
    let mut launcher = open_over(cx, brain);
    launcher.pressed("ctrl-k");
    launcher.typed("pa");
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    let entry = launcher
        .cx
        .debug_bounds("action-panel-entry-0")
        .expect("an entry is drawn");
    let field = launcher
        .cx
        .debug_bounds("action-panel-filter")
        .expect("the filter is drawn");
    // An entry: its inset, its glyph's box, the gap, then its label.
    let label = f32::from(entry.origin.x) + 8.0 + 16.0 + 8.0;
    assert_eq!(
        f32::from(field.origin.x),
        label,
        "the filter's words are not on the labels' column"
    );
    let lit = launcher
        .view
        .read_with(launcher.cx, |view, _| view.panel_lit().to_vec());
    assert_eq!(lit, [Some(5..7)], "Copy Path's \"Pa\" is not lit");
}

/// **The panel is headed with the row it acts on, and what takes something away is drawn in
/// the danger ink** (D217 b): the header names the selected row above the entries, and Close
/// Tab's words are the danger ink, the others' not.
#[gpui::test]
fn the_panel_names_its_row_and_draws_a_closing_entry_in_the_danger_ink(cx: &mut TestAppContext) {
    let brain = std::sync::Arc::new(FakeBrain::new());
    brain.set_rows(vec![row("browser-tab", "Weekly report", "Edge", "Tab")]);
    let entry = |id: &str, title: &str, primary, destructive| ActionInfo {
        id: id.to_string(),
        title: title.to_string(),
        icon: "Globe",
        primary,
        shortcut: None,
        destructive,
    };
    brain.set_actions(
        vec![
            entry("flashrail.browser.tab.focus", "Switch to Tab", true, false),
            entry("flashrail.browser.tab.close", "Close Tab", false, true),
        ],
        (String::new(), None),
    );
    let mut launcher = open_over(cx, brain);
    launcher.pressed("ctrl-k");
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    let header = launcher
        .cx
        .debug_bounds("action-panel-header")
        .expect("the panel's header is drawn");
    let first = launcher
        .cx
        .debug_bounds("action-panel-entry-0")
        .expect("an entry is drawn");
    assert!(header.origin.y < first.origin.y, "the header is not above the entries");
    let entries = launcher
        .view
        .read_with(launcher.cx, |view, _| view.panel().0.to_vec());
    assert_eq!(
        entries.iter().map(|one| one.danger).collect::<Vec<_>>(),
        [false, true],
        "Close Tab is not the one drawn in the danger ink"
    );
}

fn width_of(launcher: &mut Launcher, name: &'static str) -> f32 {
    launcher.cx.update(|window, _| window.refresh());
    launcher.cx.run_until_parked();
    let found = launcher
        .cx
        .debug_bounds(name)
        .unwrap_or_else(|| panic!("{name} is not drawn"));
    f32::from(found.size.width)
}

/// The popovers are as wide as their words: the Flashrail menu its own narrow width with every
/// entry whole, the action panel no wider than short actions need.
#[gpui::test]
fn the_popovers_are_as_wide_as_their_words(cx: &mut TestAppContext) {
    use flashrail_native::ui::launcher::{MENU_WIDTH, PANEL_NARROWEST, PANEL_WIDEST};
    let mut launcher = open_over(cx, brain());
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.toggle_menu(cx)));
    let menu = width_of(&mut launcher, "flashrail-menu-surface");
    assert_eq!(menu, MENU_WIDTH);
    assert!(
        menu < PANEL_NARROWEST,
        "the Flashrail menu's few words in {menu}"
    );
    launcher
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.toggle_menu(cx)));

    launcher.pressed("ctrl-k");
    let short = width_of(&mut launcher, "action-panel");
    assert!(
        (PANEL_NARROWEST..PANEL_WIDEST).contains(&short),
        "short actions in a panel {short} wide"
    );
}

/// A long action widens the panel, up to its widest, and the panel keeps that width while its
/// filter hides the entry that set it.
#[gpui::test]
fn the_panel_keeps_its_longest_actions_width_while_filtered(cx: &mut TestAppContext) {
    use flashrail_native::ui::launcher::{PANEL_NARROWEST, PANEL_WIDEST};
    let brain = brain();
    let mut long = actions();
    long[1].title = "Copy the path of the file that is selected here".to_string();
    brain.set_actions(long, (String::new(), None));
    let mut launcher = open_over(cx, brain);
    launcher.pressed("ctrl-k");
    let wide = width_of(&mut launcher, "action-panel");
    assert!(
        wide > PANEL_NARROWEST + 40.0 && wide <= PANEL_WIDEST,
        "a long action in a panel {wide} wide"
    );
    launcher.typed("open");
    assert_eq!(
        width_of(&mut launcher, "action-panel"),
        wide,
        "typing in the filter resized the panel"
    );
}
