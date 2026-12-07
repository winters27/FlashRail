//! Compact mode: the bar alone while the field is empty, the results laid out at the open
//! window's height as the person types (the drain eases the window's foot), and the bar's
//! favorites.

use flashrail_core::presenter::{Compact, LauncherSize};
use flashrail_native::ui::brain::{BrainCall, FakeBrain};
use gpui::{Modifiers, TestAppContext};

use crate::{open_over, row, Launcher};

/// The default launcher's size, compact, with or without its favorites.
fn compact(favorites: bool) -> LauncherSize {
    LauncherSize {
        width: 750.0,
        height: 475.0,
        compact: Some(Compact { favorites }),
    }
}

/// The view told its size, its window `tall`, and a frame drawn.
fn sized(launcher: &mut Launcher, size: LauncherSize, tall: f32) {
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.set_size(size, cx)));
    launcher
        .cx
        .simulate_resize(gpui::size(gpui::px(750.), gpui::px(tall)));
    launcher.cx.run_until_parked();
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
}

/// The folds the view asked the drain for, in order.
fn folds(launcher: &Launcher) -> Vec<String> {
    launcher
        .commands()
        .into_iter()
        .map(|command| format!("{command:?}"))
        .filter(|said| said.starts_with("Fold"))
        .collect()
}

fn brain() -> std::sync::Arc<FakeBrain> {
    let brain = std::sync::Arc::new(FakeBrain::new());
    brain.set_rows(vec![
        row("app", "Firefox", "", "Application"),
        row("app", "Files", "", "Application"),
    ]);
    brain
}

/// With nothing typed a compact launcher draws its bar alone and searches nothing; the first
/// character asks the drain to open the results and lays the frame out at the open height
/// while the window is still the bar's; emptying the field asks it to close them, and the rows
/// go with the text.
#[gpui::test]
fn a_compact_launcher_opens_its_results_as_the_person_types(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, brain());
    let _ = launcher.commands();
    sized(&mut launcher, compact(false), 61.0);
    assert!(launcher
        .view
        .read_with(launcher.cx, |view, cx| view.bar_only(cx)));
    let searches = |launcher: &Launcher| {
        launcher
            .calls()
            .iter()
            .filter(|call| matches!(call, BrainCall::Search(_)))
            .count()
    };
    let before = searches(&launcher);
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.search(cx)));
    launcher.cx.run_until_parked();
    assert_eq!(searches(&launcher), before, "the bar alone searched");
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        launcher.cx.debug_bounds("row-0").is_none(),
        "the bar alone drew a row"
    );
    assert!(
        folds(&launcher).is_empty(),
        "a fold was asked with nothing typed"
    );

    launcher.typed("fi");
    assert_eq!(
        folds(&launcher),
        ["Fold(true)"],
        "one open for the first character"
    );
    let frame = launcher
        .cx
        .update(|window, cx| view.read(cx).frame_height(window, cx));
    assert_eq!(frame, 475.0, "the frame is laid out at the open height");
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        launcher.cx.debug_bounds("row-0").is_some(),
        "no row is drawn"
    );

    launcher.pressed("backspace backspace");
    assert_eq!(
        folds(&launcher),
        ["Fold(false)"],
        "one close as the field empties"
    );
    assert!(
        launcher.ids().is_empty(),
        "the rows stayed under an empty bar"
    );
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    let frame = launcher
        .cx
        .update(|window, cx| view.read(cx).frame_height(window, cx));
    assert_eq!(
        frame, 61.0,
        "the bar is laid out at the window's own height"
    );
}

/// The results stay drawn while the window shrinks to the bar: the rows are gone from the view
/// (no key or press reaches one), the list and its foot are drawn from the copy at the open
/// height until the window is the bar's, and then nothing of them is.
#[gpui::test]
fn the_results_stay_drawn_until_the_window_has_shrunk_to_the_bar(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, brain());
    sized(&mut launcher, compact(false), 475.0);
    launcher.typed("fi");
    drawn(&mut launcher);
    assert!(
        launcher.cx.debug_bounds("row-0").is_some(),
        "no row is drawn"
    );
    launcher.pressed("backspace backspace");
    drawn(&mut launcher);
    assert!(
        launcher.ids().is_empty(),
        "the rows stayed in the view under the closing fold"
    );
    assert!(
        launcher.cx.debug_bounds("row-0").is_some(),
        "the results vanished in one frame, before the window shrank"
    );
    let view = launcher.view.clone();
    let frame = launcher
        .cx
        .update(|window, cx| view.read(cx).frame_height(window, cx));
    assert_eq!(frame, 475.0, "the frame changed height under the fold");
    // A press on the frozen row opens nothing.
    let at = launcher.cx.debug_bounds("row-0").expect("the frozen row");
    let before = launcher.calls().len();
    launcher.cx.simulate_click(at.center(), Modifiers::none());
    launcher.cx.run_until_parked();
    assert!(
        launcher.calls()[before..]
            .iter()
            .all(|call| !matches!(call, BrainCall::Open(..))),
        "a press on the closing results opened a row"
    );
    // The window is the bar's now: nothing of the results is drawn.
    launcher
        .cx
        .simulate_resize(gpui::size(gpui::px(750.), gpui::px(61.)));
    launcher.cx.run_until_parked();
    drawn(&mut launcher);
    assert!(
        launcher.cx.debug_bounds("row-0").is_none(),
        "the results stayed drawn at the bar's height"
    );
    let frame = launcher
        .cx
        .update(|window, cx| view.read(cx).frame_height(window, cx));
    assert_eq!(frame, 61.0);
}

/// The wash is worked out at the size the frame is laid out at, not the window's own: a fold
/// that changes the window's height at every frame leaves it where it is.
#[gpui::test]
fn a_fold_does_not_work_the_wash_out_again_at_each_height(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, brain());
    let appearance = flashrail_core::preferences::Appearance {
        theme: flashrail_core::preferences::Theme::Oilslick,
        ..Default::default()
    };
    let look = flashrail_core::presenter::Look::of(&appearance);
    let view = launcher.view.clone();
    launcher.cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.set_colours(
                flashrail_native::ui::theme::row_colours(look.theme, look.glass_strength),
                cx,
            );
            view.set_look(
                look,
                flashrail_native::ui::theme::typeface(look.font, Default::default()),
                cx,
            );
        })
    });
    sized(&mut launcher, compact(false), 61.0);
    launcher.typed("fi");
    drawn(&mut launcher);
    let size = |launcher: &mut Launcher| {
        launcher
            .view
            .read_with(launcher.cx, |view, _| view.wash_size())
    };
    assert_eq!(size(&mut launcher), Some((750, 475)), "the open height");
    for tall in [140.0, 300.0, 410.0] {
        launcher
            .cx
            .simulate_resize(gpui::size(gpui::px(750.), gpui::px(tall)));
        drawn(&mut launcher);
        assert_eq!(
            size(&mut launcher),
            Some((750, 475)),
            "the wash was worked out again at {tall}"
        );
    }
}

/// Expanded, the default, never asks for a fold and searches the empty field.
#[gpui::test]
fn an_expanded_launcher_never_folds(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, brain());
    let _ = launcher.commands();
    let expanded = LauncherSize {
        compact: None,
        ..compact(false)
    };
    sized(&mut launcher, expanded, 475.0);
    launcher.typed("fi");
    launcher.pressed("backspace backspace");
    assert!(folds(&launcher).is_empty());
    assert!(!launcher
        .view
        .read_with(launcher.cx, |view, cx| view.bar_only(cx)));
}

/// With the favorites asked for, the bar draws each favorite as an icon while the field is
/// empty, none once something is typed, and a press opens the favorite with nothing typed.
#[gpui::test]
fn the_compact_bar_draws_the_favorites_and_a_press_opens_one(cx: &mut TestAppContext) {
    let brain = brain();
    brain.set_favorites(vec![
        row("app", "Notepad", "", "Application"),
        row("app", "Paint", "", "Application"),
    ]);
    let mut launcher = open_over(cx, brain.clone());
    sized(&mut launcher, compact(false), 61.0);
    assert!(
        launcher.cx.debug_bounds("favorite-0").is_none(),
        "favorites drawn without being asked for"
    );
    sized(&mut launcher, compact(true), 61.0);
    assert!(brain.calls().contains(&BrainCall::Favorites));
    let first = launcher
        .cx
        .debug_bounds("favorite-0")
        .expect("the first favorite in the bar");
    let second = launcher
        .cx
        .debug_bounds("favorite-1")
        .expect("the second favorite in the bar");
    assert!(second.origin.x > first.origin.x, "in the order pinned");
    assert!(
        f32::from(first.origin.y) >= 0.0 && f32::from(first.bottom()) <= 61.0,
        "the favorite is outside the bar: {first:?}"
    );
    launcher
        .cx
        .simulate_click(second.center(), Modifiers::none());
    launcher.cx.run_until_parked();
    assert!(
        brain
            .calls()
            .contains(&BrainCall::Open("app:Paint".to_string(), String::new())),
        "the press did not open the favorite: {:?}",
        brain.calls()
    );

    launcher.typed("n");
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        launcher.cx.debug_bounds("favorite-0").is_none(),
        "the favorites stayed with something typed"
    );
}

/// A frame drawn, and what that started answered.
fn drawn(launcher: &mut Launcher) {
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    launcher.cx.run_until_parked();
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
}

/// The view's status line, and whether it is the bar alone.
fn said(launcher: &mut Launcher) -> (String, bool) {
    launcher.view.read_with(launcher.cx, |view, cx| {
        (view.status().to_string(), view.bar_only(cx))
    })
}

/// A favorite whose open fails, pressed in the bar: the fold opens, the status line says why,
/// the favorites stay where they were, and the next key takes the message and the fold away.
#[gpui::test]
fn a_favorite_that_fails_to_open_opens_the_fold_and_says_why(cx: &mut TestAppContext) {
    let brain = brain();
    brain.set_favorites(vec![row("app", "Notepad", "", "Application")]);
    brain.set_opened(Err("Notepad is not where it was".to_string()));
    let mut launcher = open_over(cx, brain.clone());
    sized(&mut launcher, compact(true), 61.0);
    let _ = launcher.commands();
    let first = launcher
        .cx
        .debug_bounds("favorite-0")
        .expect("the favorite in the bar");
    launcher
        .cx
        .simulate_click(first.center(), Modifiers::none());
    launcher.cx.run_until_parked();
    drawn(&mut launcher);
    assert_eq!(
        said(&mut launcher),
        ("Notepad is not where it was".to_string(), false),
        "the window did not open for what it has to say"
    );
    assert_eq!(folds(&launcher), ["Fold(true)"]);
    assert!(
        launcher.cx.debug_bounds("favorite-0").is_some(),
        "the favorite left the bar as the fold opened"
    );

    // A key is the person's answer: the message goes and the window closes up again.
    launcher.pressed("down");
    drawn(&mut launcher);
    assert_eq!(said(&mut launcher), (String::new(), true));
    assert_eq!(folds(&launcher), ["Fold(false)"]);
}

/// Ctrl and comma in the compact bar opens the native Settings window via the brain
/// without unfolding a not-drawn placeholder.
#[gpui::test]
fn the_settings_chord_in_the_bar_opens_the_fold_and_names_the_view(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, brain());
    sized(&mut launcher, compact(false), 61.0);
    let before = launcher.calls().len();
    let _ = launcher.commands();
    launcher.pressed("ctrl-,");
    drawn(&mut launcher);
    let named = launcher
        .view
        .read_with(launcher.cx, |view, _| view.not_drawn().map(str::to_string));
    assert_eq!(named, None);
    assert_eq!(
        launcher.calls()[before..],
        [BrainCall::OpenSettings(None)],
        "Ctrl+, in compact bar should open native Settings"
    );
    assert!(launcher.cx.debug_bounds("not-drawn").is_none());
}

/// A summon whose restart notice the brain hands over opens the fold over the empty field and
/// shows the notice, the root list under it.
#[gpui::test]
fn a_summon_with_a_restart_notice_opens_the_fold_and_shows_it(cx: &mut TestAppContext) {
    let brain = brain();
    let mut launcher = open_over(cx, brain.clone());
    sized(&mut launcher, compact(false), 61.0);
    assert!(said(&mut launcher).1, "the bar alone before the summon");
    // Put away, then summoned again with a notice waiting.
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|window, cx| view.update(cx, |view, cx| view.put_away(window, cx)));
    brain.set_notice("Flashrail restarted");
    let _ = launcher.commands();
    launcher
        .cx
        .update(|window, cx| view.update(cx, |view, cx| view.summoned(window, cx)));
    launcher.cx.run_until_parked();
    drawn(&mut launcher);
    assert_eq!(
        said(&mut launcher),
        ("Flashrail restarted".to_string(), false)
    );
    assert_eq!(folds(&launcher), ["Fold(true)"]);
    assert!(
        !launcher.ids().is_empty(),
        "the root list is not under the notice"
    );
}

/// The empty bar holds no answer, and no key reaches a row that is not shown: Enter opens
/// nothing, Ctrl and a digit jumps to nothing, the arrows move nothing, Ctrl and K opens no
/// panel. Typing brings the rows, and Enter then opens the first. And with rows held but not
/// drawn (kept for a launcher another program put aside, the field emptied), no key reaches them
/// either.
#[gpui::test]
fn no_key_reaches_a_row_the_bar_does_not_show(cx: &mut TestAppContext) {
    let brain = brain();
    brain.set_numeric(true);
    let mut launcher = open_over(cx, brain.clone());
    assert!(
        !launcher.ids().is_empty(),
        "the root list was asked for before the mode was set"
    );
    sized(&mut launcher, compact(false), 61.0);
    assert!(
        launcher.ids().is_empty(),
        "the empty bar holds the root list the expanded launcher showed"
    );
    let before = launcher.calls().len();
    launcher.pressed("enter ctrl-1 ctrl-2 down up ctrl-k pagedown");
    let after = launcher.calls()[before..].to_vec();
    assert!(
        after.iter().all(|call| !matches!(
            call,
            BrainCall::Open(..) | BrainCall::Actions(_) | BrainCall::RunAction(..)
        )),
        "a key reached a row in the bar: {after:?}"
    );
    let (selected, panel) = launcher.view.read_with(launcher.cx, |view, _| {
        (view.rows().1, view.panel().1.is_some())
    });
    assert_eq!((selected, panel), (0, false));
    assert_eq!(said(&mut launcher), (String::new(), true), "the bar spoke");

    launcher.typed("fi");
    launcher.pressed("enter");
    assert!(
        brain.calls().contains(&BrainCall::Open(
            "app:Firefox".to_string(),
            "fi".to_string()
        )),
        "Enter with rows showing opened nothing: {:?}",
        brain.calls()
    );

    // A row the bar does not show: the rows of "fi", kept while another program has the
    // keyboard, and the field emptied meanwhile. They are there and not drawn, so it is the key
    // gate alone that keeps them from the keys (L1PASSB M11: with the rows empty the case held
    // without it).
    let view = launcher.view.clone();
    launcher.cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.kept_away(cx);
            view.set_query("", window, cx);
        })
    });
    launcher.cx.run_until_parked();
    let (kept, bar) = launcher.view.read_with(launcher.cx, |view, cx| {
        (view.rows().0.len(), view.bar_only(cx))
    });
    assert!(
        kept > 0 && bar,
        "no row was kept under the bar alone ({kept} rows, bar alone {bar})"
    );
    let before = launcher.calls().len();
    launcher.pressed("enter ctrl-1 down ctrl-k");
    let after = launcher.calls()[before..].to_vec();
    assert!(
        after.iter().all(|call| !matches!(
            call,
            BrainCall::Open(..) | BrainCall::Actions(_) | BrainCall::RunAction(..)
        )),
        "a key reached a row the bar does not show: {after:?}"
    );
    let (selected, panel) = launcher.view.read_with(launcher.cx, |view, _| {
        (view.rows().1, view.panel().1.is_some())
    });
    assert_eq!(
        (selected, panel),
        (0, false),
        "a key moved or opened on a row not shown"
    );
}

/// A mode change searches again: expanded to compact empties the answer, back fills it with the
/// root list, and a search the view made before it knew its mode does not land.
#[gpui::test]
fn a_mode_switch_searches_again(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, brain());
    let searches = |launcher: &Launcher| -> Vec<String> {
        launcher
            .calls()
            .into_iter()
            .filter_map(|call| match call {
                BrainCall::Search(query) => Some(query),
                _ => None,
            })
            .collect()
    };
    let first = searches(&launcher).len();
    sized(&mut launcher, compact(false), 61.0);
    assert!(launcher.ids().is_empty());
    assert_eq!(
        searches(&launcher).len(),
        first,
        "the bar asked for nothing"
    );
    let expanded = LauncherSize {
        compact: None,
        ..compact(false)
    };
    sized(&mut launcher, expanded, 475.0);
    assert_eq!(
        searches(&launcher).len(),
        first + 1,
        "the root list was not searched for again"
    );
    assert_eq!(searches(&launcher).last().map(String::as_str), Some(""));
    assert_eq!(launcher.ids().len(), 2, "the root list is not on screen");
}

/// The favorites by keys alone: Tab goes in, the arrows walk them, each is named in a tooltip as
/// it is reached, Enter opens the one it is on, Escape goes back to the field without putting
/// the launcher away, and a letter typed goes to the field.
#[gpui::test]
fn the_favorites_are_reached_walked_named_and_opened_by_keys(cx: &mut TestAppContext) {
    let brain = brain();
    brain.set_favorites(vec![
        row("app", "Notepad", "", "Application"),
        row("app", "Paint", "", "Application"),
        row("app", "Clock", "", "Application"),
    ]);
    let mut launcher = open_over(cx, brain.clone());
    sized(&mut launcher, compact(true), 61.0);
    let focus = |launcher: &mut Launcher| {
        launcher
            .view
            .read_with(launcher.cx, |view, _| view.favorite_focus())
    };
    let tip = |launcher: &mut Launcher| {
        launcher
            .view
            .read_with(launcher.cx, |view, _| view.hint_shown())
            .map(|(_, text)| text)
    };
    assert_eq!(focus(&mut launcher), None);
    assert_eq!(tip(&mut launcher), None);

    launcher.pressed("tab");
    drawn(&mut launcher);
    assert_eq!(focus(&mut launcher), Some(0));
    assert_eq!(
        tip(&mut launcher),
        Some("Notepad".to_string()),
        "the favorite the keyboard is on is not named"
    );
    assert!(
        launcher.cx.debug_bounds("tooltip").is_some(),
        "the tooltip is not drawn"
    );
    launcher.pressed("right");
    assert_eq!(focus(&mut launcher), Some(1));
    launcher.pressed("right right");
    assert_eq!(
        focus(&mut launcher),
        Some(2),
        "Right at the last favorite walks off it"
    );
    launcher.pressed("left");
    assert_eq!(focus(&mut launcher), Some(1));
    assert_eq!(tip(&mut launcher), Some("Paint".to_string()));
    launcher.pressed("enter");
    assert!(
        brain
            .calls()
            .contains(&BrainCall::Open("app:Paint".to_string(), String::new())),
        "Enter did not open the favorite the keyboard was on: {:?}",
        brain.calls()
    );

    // Escape returns to the field and keeps the launcher up; typing then types.
    let _ = launcher.commands();
    launcher.pressed("escape");
    assert_eq!(focus(&mut launcher), None);
    assert!(
        launcher
            .commands()
            .iter()
            .all(|command| !format!("{command:?}").starts_with("Hide")),
        "Escape on a favorite put the launcher away"
    );
    assert_eq!(tip(&mut launcher), None);
    launcher.pressed("right");
    assert_eq!(
        focus(&mut launcher),
        Some(0),
        "Right at the end of an empty field goes in too"
    );
    launcher.typed("f");
    assert_eq!(
        focus(&mut launcher),
        None,
        "a letter stayed in the favorites"
    );
    assert_eq!(launcher.query(), "f");
    // Tab past the last, and Shift+Tab before the first, come back to the field.
    launcher.pressed("backspace");
    launcher.pressed("tab tab tab tab");
    assert_eq!(focus(&mut launcher), None, "Tab past the last stayed in");
    launcher.pressed("tab shift-tab");
    assert_eq!(
        focus(&mut launcher),
        None,
        "Shift+Tab before the first stayed in"
    );
}

/// The core decides how many favorites the bar has room for from the layout the view draws: the
/// numbers it reads are the view's own, and a bar of forty pins draws the ones that fit, the
/// last of them ending where the chip's room begins.
#[gpui::test]
fn a_bar_of_many_pins_draws_the_ones_that_fit(cx: &mut TestAppContext) {
    use flashrail_core::launcher::fold;
    use flashrail_native::ui::launcher::{FAVORITE_BOX, LEAD_BOX, SEARCH_GAP, SEARCH_INSET};
    assert_eq!(
        (
            SEARCH_INSET as f64,
            LEAD_BOX as f64,
            SEARCH_GAP as f64,
            FAVORITE_BOX as f64
        ),
        (
            fold::ROW_INSET,
            fold::LEAD_BOX,
            fold::ROW_GAP,
            fold::FAVORITE_BOX
        ),
        "the core's room for favorites is not the view's layout"
    );
    let brain = brain();
    brain.set_favorites(
        (0..40)
            .map(|at| row("app", &format!("Program {at}"), "", "Application"))
            .collect(),
    );
    brain.set_ai(Ok(flashrail_core::launcher::chip::Asker {
        ready: true,
        id: "claudeCode".into(),
        name: "Claude Code".into(),
        model: "Sonnet 4.5".into(),
        kind: "cli".into(),
        why_not: String::new(),
    }));
    let mut launcher = open_over(cx, brain);
    sized(&mut launcher, compact(true), 61.0);
    let fit = fold::favorites_that_fit(750.0, 40);
    assert!(fit > 0 && fit < 40, "{fit} of 40 fit");
    // Selectors are `'static`: the few this case names are leaked.
    let selector =
        |at: usize| -> &'static str { Box::leak(format!("favorite-{at}").into_boxed_str()) };
    let last = launcher
        .cx
        .debug_bounds(selector(fit - 1))
        .expect("the last favorite that fits is drawn");
    assert!(
        launcher.cx.debug_bounds(selector(fit)).is_none(),
        "a favorite past what fits is drawn"
    );
    let chip = launcher
        .cx
        .debug_bounds("ai-chip")
        .expect("the chip is drawn beside the favorites");
    assert!(
        last.right() <= chip.left(),
        "the favorites run into the chip: {last:?} against {chip:?}"
    );
    let first = launcher
        .cx
        .debug_bounds(selector(0))
        .expect("the first favorite");
    assert!(
        f64::from(f32::from(first.left()))
            >= fold::ROW_INSET + fold::LEAD_BOX + 2.0 * fold::ROW_GAP + fold::FIELD_LEAST,
        "the field has less than its least: the favorites begin at {first:?}"
    );
}

/// The field is not empty, or the favorites are not asked for: Tab and Right are the field's
/// and the launcher's, as they were.
#[gpui::test]
fn tab_and_right_keep_their_meaning_without_favorites_to_reach(cx: &mut TestAppContext) {
    let brain = brain();
    brain.set_favorites(vec![row("app", "Notepad", "", "Application")]);
    let mut launcher = open_over(cx, brain);
    sized(&mut launcher, compact(false), 61.0);
    launcher.pressed("tab right");
    let focus = launcher
        .view
        .read_with(launcher.cx, |view, _| view.favorite_focus());
    assert_eq!(focus, None, "favorites not asked for took the keyboard");
    sized(&mut launcher, compact(true), 61.0);
    launcher.typed("n");
    launcher.pressed("tab");
    let focus = launcher
        .view
        .read_with(launcher.cx, |view, _| view.favorite_focus());
    assert_eq!(focus, None, "the favorites took Tab with text in the field");
}

/// The blur guard kept the window, and another program has the keyboard: the compact launcher
/// folds to its bar with its text kept and its rows hidden, takes no key for them, and opens
/// again when it is in front.
#[gpui::test]
fn a_kept_window_folds_to_its_bar_when_another_program_has_the_keyboard(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, brain());
    sized(&mut launcher, compact(false), 475.0);
    launcher.typed("fi");
    let _ = launcher.commands();
    launcher.cx.deactivate_window();
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.kept_away(cx)));
    drawn(&mut launcher);
    assert_eq!(folds(&launcher), ["Fold(false)"]);
    assert_eq!(launcher.query(), "fi", "the text went with the fold");
    assert!(said(&mut launcher).1);
    let before = launcher.calls().len();
    launcher.pressed("enter");
    assert!(
        launcher.calls()[before..]
            .iter()
            .all(|call| !matches!(call, BrainCall::Open(..))),
        "Enter reached a row the folded launcher hides"
    );
    // In front again: the results open, the rows kept.
    launcher.cx.update(|window, _| window.activate_window());
    launcher.cx.run_until_parked();
    drawn(&mut launcher);
    assert_eq!(folds(&launcher), ["Fold(true)"]);
    assert!(!said(&mut launcher).1);
    assert_eq!(launcher.ids().len(), 2);
}
