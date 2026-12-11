//! The footer: the status line's words and when they go, and the Flashrail menu's keys.

use flashrail_core::launcher::enter::{Follow, Opened};
use flashrail_native::shell::Command;
use flashrail_native::ui::brain::{BrainCall, FakeBrain};
use gpui::TestAppContext;

use crate::{open_over, row, Launcher};

/// Put away, then summoned as the drain summons: the view's summon once before the window is
/// shown and once more after it takes the keyboard, both called here as `summoned`, the worst a
/// caller can do.
fn summoned_again(launcher: &mut Launcher) {
    let view = launcher.view.clone();
    launcher.cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.put_away(window, cx);
            view.summoned(window, cx);
            view.summoned(window, cx);
        })
    });
    launcher.cx.run_until_parked();
}

/// The Actions trigger wears its lit fill while its panel is open, as the Flashrail button does while
/// its menu is, and lets it go as the panel closes.
#[gpui::test]
fn the_actions_trigger_stays_lit_while_its_panel_is_open(cx: &mut TestAppContext) {
    let brain = std::sync::Arc::new(FakeBrain::new());
    brain.set_rows(vec![row("app", "Firefox", "", "Application")]);
    brain.set_actions(
        vec![flashrail_core::action::ActionInfo {
            id: "flashrail.open".into(),
            title: "Open".into(),
            icon: "Gear",
            primary: true,
            shortcut: None,
            destructive: false,
        }],
        (String::new(), None),
    );
    let mut launcher = open_over(cx, brain);
    let lit =
        flashrail_native::ui::theme::row_colours(flashrail_core::preferences::Theme::Frost, 1.0)
            .chip
            .to_rgb()
            .a;
    let fill = |launcher: &mut Launcher| {
        launcher
            .cx
            .executor()
            .advance_clock(std::time::Duration::from_millis(200));
        launcher.cx.run_until_parked();
        launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
        launcher
            .view
            .read_with(launcher.cx, |view, _| view.footer_fill("footer-actions"))
            .expect("the Actions trigger is drawn")
            .to_rgb()
            .a
    };
    assert_eq!(fill(&mut launcher), 0.0, "lit with nothing open");
    launcher.pressed("ctrl-k");
    assert!(
        launcher
            .view
            .read_with(launcher.cx, |view, _| view.panel().1.is_some()),
        "Ctrl K did not open the panel"
    );
    assert!(
        (fill(&mut launcher) - lit).abs() < 1e-3,
        "not lit while its panel is open"
    );
    launcher.pressed("escape");
    assert_eq!(fill(&mut launcher), 0.0, "still lit with the panel closed");
}

/// How many times the brain saw `call`.
fn count(brain: &FakeBrain, call: &BrainCall) -> usize {
    brain.calls().iter().filter(|seen| *seen == call).count()
}

fn status(launcher: &mut Launcher) -> String {
    launcher
        .view
        .read_with(launcher.cx, |view, _| view.status().to_string())
}

#[gpui::test]
fn what_enter_came_to_stays_on_the_status_line_until_the_next_summon(cx: &mut TestAppContext) {
    let brain = std::sync::Arc::new(FakeBrain::new());
    brain.set_rows(vec![row("answer", "4", "2+2", "Answer")]);
    brain.set_opened(Ok(Opened {
        message: "Copied 4".to_string(),
        follow: Follow::Nothing,
    }));
    let mut launcher = open_over(cx, brain.clone());
    launcher.pressed("enter");
    assert_eq!(status(&mut launcher), "Copied 4");
    summoned_again(&mut launcher);
    assert_eq!(
        status(&mut launcher),
        "",
        "a summon clears what the last launch said"
    );
    brain.set_opened(Err("could not open: no such command: app:x".to_string()));
    launcher.pressed("enter");
    // The reason is passed through as the brain wrote it, but it starts a sentence on the line.
    assert_eq!(
        status(&mut launcher),
        "Could not open: no such command: app:x"
    );
}

#[gpui::test]
fn a_restarts_notice_is_on_the_status_line_at_the_next_summon_once(cx: &mut TestAppContext) {
    let brain = std::sync::Arc::new(FakeBrain::new());
    let mut launcher = open_over(cx, brain.clone());
    assert_eq!(status(&mut launcher), "");
    brain.set_notice("Flashrail stopped unexpectedly and was started again (code=0x4c).");
    let asked = |brain: &FakeBrain| {
        [
            BrainCall::Notice,
            BrainCall::History,
            BrainCall::FileSearchGap,
            BrainCall::SummonChecks,
        ]
        .map(|call| count(brain, &call))
    };
    let before = asked(&brain);
    summoned_again(&mut launcher);
    assert_eq!(
        status(&mut launcher),
        "Flashrail stopped unexpectedly and was started again (code=0x4c).",
        "the summon that shows the notice wiped it"
    );
    assert_eq!(
        asked(&brain),
        before.map(|n| n + 1),
        "the notice, the history, the file-search gap and the update checks are each asked once \
         per summon"
    );
    summoned_again(&mut launcher);
    assert_eq!(status(&mut launcher), "", "the notice is shown once");
}

#[gpui::test]
fn a_launch_that_says_nothing_leaves_opening_on_the_line(cx: &mut TestAppContext) {
    let brain = std::sync::Arc::new(FakeBrain::new());
    brain.set_rows(vec![row("app", "Firefox", "", "Application")]);
    let mut launcher = open_over(cx, brain);
    launcher.pressed("enter");
    assert_eq!(status(&mut launcher), "Opening Firefox");
}

#[gpui::test]
fn the_flashrail_menu_takes_its_keys_and_runs_its_entry(cx: &mut TestAppContext) {
    let brain = std::sync::Arc::new(FakeBrain::new());
    brain.set_rows(vec![row("app", "Firefox", "", "Application")]);
    let mut launcher = open_over(cx, brain);
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.toggle_menu(cx)));
    let menu = |launcher: &mut Launcher| launcher.view.read_with(launcher.cx, |v, _| v.menu());
    assert_eq!(menu(&mut launcher), Some(0));
    launcher.pressed("up");
    assert_eq!(menu(&mut launcher), Some(5), "Up wraps to Quit Flashrail");
    launcher.pressed("down down down");
    assert_eq!(menu(&mut launcher), Some(2));
    assert_eq!(
        launcher.selected(),
        0,
        "the menu's arrows do not move the list"
    );
    let before = launcher.calls().len();
    launcher.pressed("enter");
    assert_eq!(menu(&mut launcher), None);
    // Extensions settings now open natively through the brain.
    assert_eq!(
        launcher
            .view
            .read_with(launcher.cx, |v, _| v.not_drawn().map(str::to_string)),
        None
    );
    assert_eq!(
        launcher.calls()[before..],
        [BrainCall::OpenSettings(Some("extensions".into()))],
        "the menu's settings entry did not open the Extensions panel"
    );
    assert!(
        !launcher
            .calls()
            .iter()
            .any(|call| matches!(call, BrainCall::Open(..))),
        "the menu's Enter opened the selected row"
    );
    launcher
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.toggle_menu(cx)));
    let _ = launcher.commands();
    launcher.pressed("escape");
    assert_eq!(menu(&mut launcher), None);
    assert!(
        !launcher
            .commands()
            .iter()
            .any(|command| matches!(command, Command::Hide)),
        "Escape with the menu open closed the launcher"
    );
}

/// Every entry of the Flashrail menu that opens a settings section is named as not drawn
/// natively, and asks the brain nothing: Settings, Appearance, Extensions and About alike.
#[gpui::test]
fn every_settings_entry_of_the_menu_is_named_and_asks_the_brain_nothing(cx: &mut TestAppContext) {
    use flashrail_core::launcher::footer::{settings_section, MENU};
    let brain = std::sync::Arc::new(FakeBrain::new());
    brain.set_rows(vec![row("app", "Firefox", "", "Application")]);
    let mut launcher = open_over(cx, brain);
    let view = launcher.view.clone();
    let settings: Vec<usize> = MENU
        .iter()
        .enumerate()
        .filter(|(_, entry)| settings_section(entry.item).is_some())
        .map(|(at, _)| at)
        .collect();
    assert_eq!(
        settings.len(),
        4,
        "the entries that open a settings section"
    );
    for at in settings {
        let label = MENU[at].label;
        summoned_again(&mut launcher);
        assert_eq!(
            launcher
                .view
                .read_with(launcher.cx, |v, _| v.not_drawn().map(str::to_string)),
            None,
            "{label}: the summon left a view named"
        );
        launcher
            .cx
            .update(|_, cx| view.update(cx, |view, cx| view.toggle_menu(cx)));
        if at > 0 {
            launcher.pressed(&vec!["down"; at].join(" "));
        }
        assert_eq!(
            launcher.view.read_with(launcher.cx, |v, _| v.menu()),
            Some(at),
            "{label}: the menu is not on it"
        );
        let before = launcher.calls().len();
        launcher.pressed("enter");
        let expected_section = settings_section(MENU[at].item)
            .flatten()
            .map(str::to_string);
        assert_eq!(
            launcher
                .view
                .read_with(launcher.cx, |v, _| v.not_drawn().map(str::to_string)),
            None,
            "{label}: native Settings should not show not-drawn"
        );
        assert_eq!(
            launcher.calls()[before..],
            [BrainCall::OpenSettings(expected_section)],
            "{label}: the entry did not ask the brain to open Settings"
        );
    }
}

#[gpui::test]
fn the_update_pill_gives_way_to_the_status_line_and_its_press_failing_says_why(
    cx: &mut TestAppContext,
) {
    use flashrail_core::launcher::footer::UpdatePress;
    use flashrail_core::update::Progress;
    let brain = std::sync::Arc::new(FakeBrain::new());
    brain.set_update(Progress::Available {
        version: "0.5.0".into(),
        notes: None,
    });
    brain.set_rows(vec![row("app", "Firefox", "", "Application")]);
    let mut launcher = open_over(cx, brain.clone());
    let shown = |launcher: &mut Launcher| {
        launcher.view.read_with(launcher.cx, |view, _| {
            view.update_pill_shown().map(|pill| pill.words.clone())
        })
    };
    let view = launcher.view.clone();
    // Not drawn until the native app installs and updates itself, and a press does nothing.
    assert_eq!(shown(&mut launcher), None, "the pill is drawn before SHIP");
    launcher
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.press_update(cx)));
    launcher.cx.run_until_parked();
    assert!(
        !brain
            .calls()
            .iter()
            .any(|call| matches!(call, BrainCall::StartUpdate(_))),
        "a pill not drawn was pressed"
    );
    launcher
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.draw_update_pill(true, cx)));
    assert_eq!(shown(&mut launcher).as_deref(), Some("Update to 0.5.0"));
    launcher
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.press_update(cx)));
    launcher.cx.run_until_parked();
    assert!(brain
        .calls()
        .contains(&BrainCall::StartUpdate(UpdatePress::Install)));
    assert_eq!(
        status(&mut launcher),
        "The update could not be installed: offline"
    );
    assert_eq!(shown(&mut launcher), None, "the status line beats the pill");
    summoned_again(&mut launcher);
    assert_eq!(
        shown(&mut launcher).as_deref(),
        Some("Update to 0.5.0"),
        "the pill returns when the status clears"
    );
    launcher.cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.set_update(&Progress::UpToDate, cx);
        })
    });
    assert_eq!(shown(&mut launcher), None, "nothing newer, nothing said");
}

/// A footer control's fill after the clock has run the 120 ms easing and a frame is drawn.
fn lit_fill(launcher: &mut Launcher, id: &'static str) -> gpui::Rgba {
    launcher
        .cx
        .executor()
        .advance_clock(std::time::Duration::from_millis(200));
    launcher.cx.run_until_parked();
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    launcher
        .view
        .read_with(launcher.cx, |view, _| view.footer_fill(id))
        .unwrap_or_else(|| panic!("{id} is not drawn"))
        .to_rgb()
}

fn pointer_to(launcher: &mut Launcher, x: f32, y: f32) {
    launcher.cx.simulate_mouse_move(
        gpui::point(gpui::px(x), gpui::px(y)),
        None,
        gpui::Modifiers::none(),
    );
}

/// The pointer rests on Open, which stops being drawn (a query nothing answers); it moves up to
/// the field, and Open is drawn again (rows return): Open is not lit, for the pointer is not on
/// it. A control is lit by where the pointer is over it, not by a hover that never ended.
#[gpui::test]
fn a_footer_control_drawn_again_away_from_the_pointer_is_not_lit(cx: &mut TestAppContext) {
    let brain = std::sync::Arc::new(FakeBrain::new());
    brain.set_rows(vec![row("app", "Firefox", "", "Application")]);
    let mut launcher = open_over(cx, brain.clone());
    for _ in 0..3 {
        lit_fill(&mut launcher, "footer-open");
    }
    let resting = lit_fill(&mut launcher, "footer-open");
    let open = launcher
        .cx
        .debug_bounds("footer-open")
        .expect("Open is drawn beside a row");
    launcher
        .cx
        .simulate_mouse_move(open.center(), None, gpui::Modifiers::none());
    assert_ne!(
        lit_fill(&mut launcher, "footer-open"),
        resting,
        "Open is not lit under the pointer"
    );
    brain.set_rows(Vec::new());
    launcher.typed("zzzz");
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        launcher.cx.debug_bounds("footer-open").is_none(),
        "Open is drawn with no row"
    );
    pointer_to(&mut launcher, 40.0, 20.0);
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    brain.set_rows(vec![row("app", "Firefox", "", "Application")]);
    for _ in 0..3 {
        launcher.pressed("backspace");
    }
    for _ in 0..3 {
        lit_fill(&mut launcher, "footer-open");
    }
    assert!(
        launcher.cx.debug_bounds("footer-open").is_some(),
        "Open did not come back"
    );
    assert_eq!(
        lit_fill(&mut launcher, "footer-open"),
        resting,
        "Open is lit with the pointer over the field"
    );
}

/// The update pill, pressed under the pointer (the press fails and the status line takes its
/// place), is not lit when it comes back at the next summon with the pointer moved elsewhere.
#[gpui::test]
fn the_update_pill_back_after_the_status_line_is_not_lit_by_a_pointer_that_left(
    cx: &mut TestAppContext,
) {
    use flashrail_core::update::Progress;
    let brain = std::sync::Arc::new(FakeBrain::new());
    brain.set_update(Progress::Available {
        version: "0.5.0".into(),
        notes: None,
    });
    brain.set_rows(vec![row("app", "Firefox", "", "Application")]);
    let mut launcher = open_over(cx, brain);
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.draw_update_pill(true, cx)));
    for _ in 0..3 {
        lit_fill(&mut launcher, "update-pill");
    }
    let resting = lit_fill(&mut launcher, "update-pill");
    let pill = launcher
        .cx
        .debug_bounds("update-pill")
        .expect("the pill is drawn");
    launcher
        .cx
        .simulate_mouse_move(pill.center(), None, gpui::Modifiers::none());
    assert_ne!(
        lit_fill(&mut launcher, "update-pill"),
        resting,
        "the pill is not lit under the pointer"
    );
    launcher
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.press_update(cx)));
    launcher.cx.run_until_parked();
    assert_eq!(
        status(&mut launcher),
        "The update could not be installed: offline"
    );
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    pointer_to(&mut launcher, 40.0, 20.0);
    summoned_again(&mut launcher);
    pointer_to(&mut launcher, 41.0, 20.0);
    for _ in 0..3 {
        lit_fill(&mut launcher, "update-pill");
    }
    assert_eq!(
        lit_fill(&mut launcher, "update-pill"),
        resting,
        "the pill came back lit with the pointer over the field"
    );
}

/// The extension-updates row: Enter applies and the row shows the batch's line, Enter again
/// while it runs does nothing, the store's install fills its bar, and once every one left asks
/// for more an Enter is refused by name for the store, which is not in Flashrail yet.
#[gpui::test]
fn the_updates_row_applies_once_shows_its_batch_and_sends_a_parked_one_to_the_store(
    cx: &mut TestAppContext,
) {
    use flashrail_core::extension_install::Progress;
    use flashrail_core::store::updates::{Doing, Standing};
    let brain = std::sync::Arc::new(FakeBrain::new());
    let mut behind = row("extensions-behind", "2 extensions", "", "Updates");
    behind.update = true;
    brain.set_rows(vec![behind]);
    let mut launcher = open_over(cx, brain);
    let opens = |launcher: &Launcher| {
        launcher
            .calls()
            .iter()
            .filter(|call| matches!(call, BrainCall::Open(..)))
            .count()
    };
    launcher.pressed("enter");
    assert_eq!(opens(&launcher), 1, "Enter applies the updates");
    let view = launcher.view.clone();
    let running = |launcher: &mut Launcher| {
        launcher
            .view
            .read_with(launcher.cx, |view, _| view.updating().clone())
    };
    assert!(
        running(&mut launcher).running,
        "the row runs before any event says so"
    );
    launcher.pressed("enter");
    assert_eq!(
        opens(&launcher),
        1,
        "a second Enter while it runs applied again"
    );
    launcher.cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.extension_updates(
                &Standing {
                    doing: Doing::Applying {
                        title: "Git".into(),
                        done: 0,
                        total: 2,
                    },
                    ..Standing::default()
                },
                cx,
            );
            view.store_progress(&Progress::Fetching { done: 1, total: 2 }, cx);
        })
    });
    let now = running(&mut launcher);
    assert_eq!(now.under(), "Fetching 1 of 2 files");
    assert_eq!(now.far, Some(0.17));
    launcher.cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.extension_updates(
                &Standing {
                    asking: vec!["Git".into()],
                    ..Standing::default()
                },
                cx,
            )
        })
    });
    launcher.pressed("enter");
    launcher.cx.run_until_parked();
    assert_eq!(opens(&launcher), 1, "a parked batch was applied again");
    assert_eq!(
        launcher
            .view
            .read_with(launcher.cx, |view, _| view.not_drawn().map(str::to_string)),
        None
    );
    assert!(launcher.view.read_with(launcher.cx, |view, _| matches!(
        view.mode(),
        flashrail_native::ui::launcher::LauncherMode::Store(s)
            if s.scope == flashrail_native::ui::store::StoreScope::Updates
    )));
    assert_eq!(status(&mut launcher), "");
}

/// The updates row is stacked in the list's lines the moment its batch says something, not when
/// the next frame is drawn, so a key held in between works out its scroll from the heights that
/// frame will draw.
#[gpui::test]
fn the_updates_row_is_stacked_in_the_lines_before_any_frame_is_drawn(cx: &mut TestAppContext) {
    use flashrail_core::launcher::list::Line;
    use flashrail_core::store::updates::{Failure, Standing};
    let brain = std::sync::Arc::new(FakeBrain::new());
    let mut behind = row("extensions-behind", "2 extensions", "", "Updates");
    behind.update = true;
    brain.set_rows(vec![behind, row("app", "Notepad", "", "Application")]);
    let mut launcher = open_over(cx, brain);
    let view = launcher.view.clone();
    let stacked = |lines: &[Line]| lines.contains(&Line::Stacked(0));
    assert!(
        !stacked(
            &launcher
                .view
                .read_with(launcher.cx, |view, _| view.lines().to_vec())
        ),
        "stacked at rest"
    );
    // Read inside the same update that says it, before anything is drawn.
    let lines = launcher.cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.extension_updates(
                &Standing {
                    failed: vec![Failure {
                        title: "Git".into(),
                        why: "npm was not found".into(),
                    }],
                    ..Standing::default()
                },
                cx,
            );
            view.lines().to_vec()
        })
    });
    assert!(
        stacked(&lines),
        "not stacked until a frame is drawn: {lines:?}"
    );
}

/// A batch that cannot say how far it is sweeps a 40 % piece across its bar, and with less motion
/// asked for the bar is filled across its whole track instead, still.
#[gpui::test]
fn with_less_motion_a_batch_with_no_figure_fills_its_whole_bar(cx: &mut TestAppContext) {
    let brain = std::sync::Arc::new(FakeBrain::new());
    let mut behind = row("extensions-behind", "2 extensions", "", "Updates");
    behind.update = true;
    brain.set_rows(vec![behind, row("app", "Notepad", "", "Application")]);
    let mut launcher = open_over(cx, brain);
    in_front(&mut launcher);
    let bounds = |launcher: &mut Launcher, named: &'static str| {
        launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
        launcher.cx.debug_bounds(named)
    };
    launcher.pressed("enter");
    let bar = bounds(&mut launcher, "update-bar").expect("the bar");
    let piece = bounds(&mut launcher, "update-bar-piece").expect("the sweep");
    assert!(
        (f32::from(piece.size.width) - f32::from(bar.size.width) * 0.4).abs() < 0.5,
        "the sweep is {:?} of {:?}",
        piece.size.width,
        bar.size.width
    );
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|_, cx| view.update(cx, |view, _| view.set_reduce_motion(true)));
    let piece = bounds(&mut launcher, "update-bar-piece").expect("the still fill");
    assert_eq!(piece.size.width, bar.size.width, "the fill spans the track");
    assert_eq!(piece.left(), bar.left());
    // The drawn quad, not the view's own record of it: the track's fill at 0.4, standing still.
    let still = launcher.painted_fills("update-bar-piece");
    assert_eq!(
        still.last().map(|ink| ink.a),
        Some(0.4),
        "the still bar is not drawn at 0.4: {still:?}"
    );
    // What the frames before asked for is delivered; the still bar asks for nothing more.
    launcher
        .cx
        .update(|window, cx| window.simulate_next_frame(cx));
    launcher
        .cx
        .executor()
        .advance_clock(std::time::Duration::from_millis(200));
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    let asked = launcher
        .cx
        .update(|window, cx| window.simulate_next_frame(cx));
    assert_eq!(asked, 0, "the bar with less motion asked for a frame");
}

/// The test window brought in front, as a summoned launcher is.
fn in_front(launcher: &mut Launcher) {
    launcher.cx.update(|window, _| window.activate_window());
    launcher.cx.run_until_parked();
    assert!(
        launcher.cx.update(|window, _| window.is_window_active()),
        "the test window did not come in front"
    );
}

/// Behind another window a batch with no figure draws its bar still, across the whole track, and
/// asks for no frame: the sweep is a loop with no end, run only in front.
#[gpui::test]
fn behind_another_window_the_sweep_stands_still(cx: &mut TestAppContext) {
    let brain = std::sync::Arc::new(FakeBrain::new());
    let mut behind = row("extensions-behind", "2 extensions", "", "Updates");
    behind.update = true;
    brain.set_rows(vec![behind, row("app", "Notepad", "", "Application")]);
    let mut launcher = open_over(cx, brain);
    in_front(&mut launcher);
    launcher.pressed("enter");
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    let swept = launcher
        .cx
        .debug_bounds("update-bar-piece")
        .expect("the sweep");
    let bar = launcher.cx.debug_bounds("update-bar").expect("the bar");
    assert!(
        swept.size.width < bar.size.width,
        "the bar in front does not sweep"
    );
    let asked = launcher
        .cx
        .update(|window, cx| window.simulate_next_frame(cx));
    assert!(asked > 0, "the sweep in front asked for no frame");
    launcher.cx.deactivate_window();
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    // What the frame before asked for is delivered; the still bar asks for nothing more.
    launcher
        .cx
        .update(|window, cx| window.simulate_next_frame(cx));
    launcher
        .cx
        .executor()
        .advance_clock(std::time::Duration::from_millis(200));
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    let asked = launcher
        .cx
        .update(|window, cx| window.simulate_next_frame(cx));
    assert_eq!(asked, 0, "the sweep behind another window asked for frames");
    let bar = launcher.cx.debug_bounds("update-bar").expect("the bar");
    let piece = launcher
        .cx
        .debug_bounds("update-bar-piece")
        .expect("the still fill");
    assert_eq!(piece.size.width, bar.size.width, "the bar is not still");
}

/// The updates row is 48 tall while it stacks its batch's line under its title, and its bar sits
/// inside it with air under it; at rest it is a row's 40.
#[gpui::test]
fn the_stacked_updates_row_holds_its_line_and_bar_inside_it(cx: &mut TestAppContext) {
    let brain = std::sync::Arc::new(FakeBrain::new());
    let mut behind = row("extensions-behind", "2 extensions", "", "Updates");
    behind.update = true;
    brain.set_rows(vec![behind, row("app", "Notepad", "", "Application")]);
    let mut launcher = open_over(cx, brain);
    let bounds = |launcher: &mut Launcher, named: &'static str| {
        launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
        launcher.cx.debug_bounds(named)
    };
    let at_rest = bounds(&mut launcher, "row-0").expect("the updates row");
    assert_eq!(f32::from(at_rest.size.height), 40.0);
    launcher.pressed("enter");
    let stacked = bounds(&mut launcher, "row-0").expect("the updates row");
    let bar = bounds(&mut launcher, "update-bar").expect("the bar");
    let next = bounds(&mut launcher, "row-1").expect("the row under it");
    assert_eq!(
        f32::from(stacked.size.height),
        48.0,
        "the stacked row's height"
    );
    assert!(
        f32::from(bar.bottom()) <= f32::from(stacked.bottom()) - 4.0,
        "the bar ends at {:?}, within 4 of the row's foot at {:?}",
        bar.bottom(),
        stacked.bottom()
    );
    assert!(bar.top() > stacked.top(), "the bar starts above the row");
    assert!(
        next.top() >= stacked.bottom(),
        "the row under it is not moved down for the taller row"
    );
}

/// An apply the brain refuses, or that ends before its batch can say where it stands (the
/// core stopping, a panic), leaves the row a row again: not running, so no frame is asked for
/// its sweep, and a second Enter applies again.
#[gpui::test]
fn a_refused_apply_lets_the_updates_row_go(cx: &mut TestAppContext) {
    let brain = std::sync::Arc::new(FakeBrain::new());
    let mut behind = row("extensions-behind", "2 extensions", "", "Updates");
    behind.update = true;
    brain.set_rows(vec![behind]);
    brain.set_opened(Err("Flashrail is stopping".to_string()));
    let mut launcher = open_over(cx, brain);
    launcher.pressed("enter");
    let row = launcher
        .view
        .read_with(launcher.cx, |view, _| view.updating().clone());
    assert!(
        !row.running,
        "a refused apply left the row running, its sweep asking for frames"
    );
    assert_eq!(status(&mut launcher), "Flashrail is stopping");
    launcher.pressed("enter");
    assert_eq!(
        launcher
            .calls()
            .iter()
            .filter(|call| matches!(call, BrainCall::Open(..)))
            .count(),
        2,
        "the row refused a second Enter"
    );
}

/// The foot floats as two capsules in the window's bottom corners, each its margin in from the
/// edges; a status line too long for the room gives way inside the left capsule and never
/// reaches the keys' capsule.
#[gpui::test]
fn the_foot_floats_as_two_capsules_and_a_long_status_gives_way(cx: &mut TestAppContext) {
    use flashrail_native::ui::foot::{CAPSULE_EDGE, CAPSULE_HEIGHT};
    let brain = std::sync::Arc::new(FakeBrain::new());
    brain.set_rows(vec![row("app", "Firefox", "", "Application")]);
    brain.set_opened(Ok(Opened {
        message: "a status line that runs on ".repeat(20),
        follow: Follow::Nothing,
    }));
    let mut launcher = open_over(cx, brain);
    let (width, height) = launcher.cx.update(|window, _| {
        let size = window.viewport_size();
        (f32::from(size.width), f32::from(size.height))
    });
    for said in ["nothing said", "a long status line"] {
        let side = launcher
            .cx
            .debug_bounds("footer-side")
            .expect("the left capsule");
        let keys = launcher
            .cx
            .debug_bounds("footer-keys")
            .expect("the keys' capsule");
        let (side_x, side_w) = (f32::from(side.origin.x), f32::from(side.size.width));
        let (keys_x, keys_w) = (f32::from(keys.origin.x), f32::from(keys.size.width));
        assert!(
            (side_x - CAPSULE_EDGE).abs() < 0.5,
            "{said}: the left capsule at {side_x}"
        );
        assert!(
            (keys_x + keys_w - (width - CAPSULE_EDGE)).abs() < 0.5,
            "{said}: the keys' capsule ends at {}, not {}",
            keys_x + keys_w,
            width - CAPSULE_EDGE
        );
        for (name, found) in [("left", side), ("keys'", keys)] {
            let bottom = f32::from(found.origin.y + found.size.height);
            assert!(
                (bottom - (height - CAPSULE_EDGE)).abs() < 0.5,
                "{said}: the {name} capsule's foot at {bottom}"
            );
            assert!((f32::from(found.size.height) - CAPSULE_HEIGHT).abs() < 0.5);
        }
        assert!(
            side_x + side_w + CAPSULE_EDGE <= keys_x + 0.5,
            "{said}: the left capsule runs into the keys' ({side_x} + {side_w}, keys at {keys_x})"
        );
        launcher.pressed("enter");
    }
    assert!(status(&mut launcher).starts_with("a status line"));
}

/// The keys' capsule keeps its right edge whether the selected row has actions or not; it hugs
/// what it holds, so it keeps no empty room for an Actions control not drawn.
#[gpui::test]
fn the_keys_capsule_keeps_its_right_edge_with_or_without_actions(cx: &mut TestAppContext) {
    let brain = std::sync::Arc::new(FakeBrain::new());
    brain.set_rows(vec![
        row("app", "Firefox", "", "Application"),
        row("app", "Files", "", "Application"),
    ]);
    let mut launcher = open_over(cx, brain.clone());
    let keys_end = |launcher: &mut Launcher| {
        launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(launcher.cx.debug_bounds("footer-open").is_some(), "Open is offered");
        let keys = launcher
            .cx
            .debug_bounds("footer-keys")
            .expect("the keys' capsule");
        keys.origin.x + keys.size.width
    };
    let bare = keys_end(&mut launcher);
    assert!(launcher.cx.debug_bounds("footer-actions").is_none());
    brain.set_actions(
        vec![flashrail_core::action::ActionInfo {
            id: "flashrail.open".into(),
            title: "Open".into(),
            icon: "Gear",
            primary: true,
            shortcut: None,
            destructive: false,
        }],
        (String::new(), None),
    );
    launcher.pressed("down");
    let with = keys_end(&mut launcher);
    assert!(launcher.cx.debug_bounds("footer-actions").is_some());
    assert_eq!(bare, with, "the keys' capsule's right edge moved as Actions came");
    assert!(
        launcher.cx.debug_bounds("footer-actions-room").is_none()
            && launcher.cx.debug_bounds("footer-open-room").is_none(),
        "an empty room is kept in the capsule"
    );
}

/// The update pill lights under the pointer, easing there as the footer's other controls do,
/// and lets go once the pointer has left the window by its bottom edge with no move off it.
#[gpui::test]
fn the_update_pill_lights_under_the_pointer_and_not_off_the_window(cx: &mut TestAppContext) {
    use flashrail_core::update::Progress;
    let brain = std::sync::Arc::new(FakeBrain::new());
    brain.set_update(Progress::Available {
        version: "0.5.0".into(),
        notes: None,
    });
    brain.set_rows(vec![row("app", "Firefox", "", "Application")]);
    let mut launcher = open_over(cx, brain);
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.draw_update_pill(true, cx)));
    let fill = |launcher: &mut Launcher| {
        launcher
            .cx
            .executor()
            .advance_clock(std::time::Duration::from_millis(200));
        launcher.cx.run_until_parked();
        launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
        launcher
            .view
            .read_with(launcher.cx, |view, _| view.footer_fill("update-pill"))
            .expect("the pill is drawn")
            .to_rgb()
    };
    let resting = fill(&mut launcher);
    let pill = launcher
        .cx
        .debug_bounds("update-pill")
        .expect("the pill is drawn");
    launcher
        .cx
        .simulate_mouse_move(pill.center(), None, gpui::Modifiers::none());
    let lit = fill(&mut launcher);
    assert_ne!(lit, resting, "the pill is not lit under the pointer");
    launcher.cx.simulate_window_hover(false);
    assert_eq!(
        fill(&mut launcher),
        resting,
        "the pill stayed lit with the pointer off the window"
    );
}
