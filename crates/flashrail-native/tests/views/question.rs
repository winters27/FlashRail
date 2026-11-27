//! The question card: drawn over a scrim inside the launcher, Cancel focused, holding the keyboard,
//! answered only by a deliberate press (SECTION-CS3 4).

use std::time::Duration;

use flashrail_core::launcher::question::Button;
use flashrail_core::preferences::{Appearance, Effects, Theme};
use flashrail_core::presenter::{Compact, LauncherSize, Look};
use flashrail_core::questions::{Answer, FrontQuestion};
use flashrail_native::ui::brain::{BrainCall, FakeBrain};
use flashrail_native::ui::theme::{typeface, Loaded};
use gpui::TestAppContext;

use crate::{open, open_over, row, Launcher};

/// A question in front, `id` its number and generation.
fn front(id: u64, title: &str, destructive: bool) -> FrontQuestion {
    FrontQuestion {
        generation: id,
        id,
        title: title.to_string(),
        text: "Some words about it.".to_string(),
        confirm: "Do It".to_string(),
        cancel: "Cancel".to_string(),
        destructive,
        behind: 0,
        deadline: None,
    }
}

/// The launcher in Spectral, the window active, and a frame drawn.
fn spectral(launcher: &mut Launcher) {
    let look = Look::of(&Appearance {
        theme: Theme::Spectral,
        effects: Effects::Full,
        ..Appearance::default()
    });
    let view = launcher.view.clone();
    launcher.cx.update(|window, cx| {
        window.activate_window();
        view.update(cx, |view, cx| {
            view.set_colours(flashrail_native::ui::theme::colours_of(&look), cx);
            view.set_look(look, typeface(look.font, Loaded::default()), cx);
        })
    });
    drawn(launcher);
}

fn drawn(launcher: &mut Launcher) {
    launcher.cx.run_until_parked();
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
}

/// `front` asked: the brain holds it and the change reaches the view, then a frame is drawn.
fn asked(launcher: &mut Launcher, front: FrontQuestion) {
    launcher.brain.set_question(Some(front.clone()));
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.question_changed(Some(front), cx)));
    drawn(launcher);
}

/// The card's settle, passed.
fn settled(launcher: &mut Launcher) {
    launcher
        .cx
        .executor()
        .advance_clock(Duration::from_millis(450));
    drawn(launcher);
}

fn card(launcher: &mut Launcher) -> Option<(u64, Button)> {
    launcher.view.read_with(launcher.cx, |view, _| view.card())
}

fn answers(launcher: &Launcher) -> Vec<(u64, Answer)> {
    launcher
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            BrainCall::AnswerQuestion(id, answer) => Some((id, answer)),
            _ => None,
        })
        .collect()
}

/// The card is drawn on its scrim over the search row and the list, the footer left clear; it
/// holds the keyboard, Cancel focused and ringed and the confirm button not.
#[gpui::test]
fn the_card_draws_over_a_scrim_with_cancel_focused(cx: &mut TestAppContext) {
    let mut launcher = open(cx, vec![row("app", "Firefox", "", "Application")]);
    spectral(&mut launcher);
    asked(&mut launcher, front(1, "Quit All Applications", true));
    let inks = flashrail_native::ui::theme::spectral_colours(true).card;
    let scrim = launcher.cx.debug_bounds("card-scrim").expect("the scrim");
    let window = launcher.cx.update(|window, _| window.viewport_size());
    assert_eq!(
        f32::from(scrim.size.height),
        f32::from(window.height) - flashrail_native::ui::launcher::CHIN_HEIGHT,
        "the scrim covers the footer, or leaves part of the list"
    );
    assert_eq!(launcher.painted_fills("card-scrim"), vec![inks.scrim]);
    let face = launcher.cx.debug_bounds("card").expect("the card");
    assert_eq!(
        f32::from(face.size.width),
        flashrail_native::ui::launcher::CARD_WIDTH.min(f32::from(window.width) - 32.0)
    );
    assert!(launcher.painted_fills("card").contains(&inks.face));
    assert_eq!(card(&mut launcher), Some((1, Button::Cancel)));
    let rings: Vec<(&str, bool)> = launcher.view.read_with(launcher.cx, |view, _| {
        view.card_drawn()
            .iter()
            .map(|(id, _, _, ring)| (*id, *ring))
            .collect()
    });
    assert_eq!(rings, vec![("card-confirm", false), ("card-cancel", true)]);
    let field = launcher
        .cx
        .update(|window, cx| launcher.view.read(cx).field_focused(window, cx));
    assert!(!field, "the field kept the keyboard under the card");
}

/// Letters typed with a card up reach neither the field nor the card: the query and the
/// question are as they were.
#[gpui::test]
fn typed_letters_leave_the_field_and_the_answer_unchanged(cx: &mut TestAppContext) {
    let mut launcher = open(cx, vec![row("app", "Firefox", "", "Application")]);
    launcher.typed("fire");
    spectral(&mut launcher);
    asked(&mut launcher, front(1, "Delete this note?", true));
    settled(&mut launcher);
    launcher.typed("yes");
    launcher.pressed("backspace space down ctrl-k");
    drawn(&mut launcher);
    assert_eq!(
        launcher.query(),
        "fire",
        "typing reached the field under the card"
    );
    assert_eq!(answers(&launcher), Vec::new(), "typing answered the card");
    assert_eq!(card(&mut launcher), Some((1, Button::Cancel)));
    // Enter after the settle presses the focused button: Cancel.
    launcher
        .cx
        .executor()
        .advance_clock(Duration::from_millis(450));
    launcher.pressed("enter");
    assert_eq!(answers(&launcher), vec![(1, Answer::Cancelled)]);
    assert_eq!(card(&mut launcher), None, "the answered card stayed");
}

/// A destructive confirm has the semantic red words on Cancel's quiet face; one that takes
/// nothing away has a light face with the surface's words; Cancel is the quiet face either way.
#[gpui::test]
fn the_destructive_confirm_has_red_words_and_the_other_a_light_face(cx: &mut TestAppContext) {
    let mut launcher = open(cx, vec![row("app", "Firefox", "", "Application")]);
    spectral(&mut launcher);
    let inks = flashrail_native::ui::theme::spectral_colours(true).card;
    let buttons = |launcher: &mut Launcher| {
        launcher.view.read_with(launcher.cx, |view, _| {
            view.card_drawn()
                .iter()
                .map(|(id, face, words, _)| (*id, *face, *words))
                .collect::<Vec<_>>()
        })
    };
    asked(&mut launcher, front(1, "Shut Down?", true));
    assert_eq!(
        buttons(&mut launcher),
        vec![
            ("card-confirm", inks.quiet, inks.danger_words),
            ("card-cancel", inks.quiet, inks.quiet_words),
        ]
    );
    assert!(launcher.painted_fills("card-confirm").contains(&inks.quiet));
    asked(
        &mut launcher,
        front(2, "Keep these display settings?", false),
    );
    assert_eq!(
        buttons(&mut launcher),
        vec![
            ("card-confirm", inks.primary, inks.primary_words),
            ("card-cancel", inks.quiet, inks.quiet_words),
        ]
    );
    assert!(launcher
        .painted_fills("card-confirm")
        .contains(&inks.primary));
}

/// The footer says `Tab` Choose and `Enter` with the focused button's word, and draws no menu
/// button and no Actions while a card is up.
#[gpui::test]
fn the_footer_says_tab_choose_and_enter_with_the_focused_word(cx: &mut TestAppContext) {
    let mut launcher = open(cx, vec![row("app", "Firefox", "", "Application")]);
    spectral(&mut launcher);
    asked(&mut launcher, front(1, "Quit All Applications", true));
    let hints = |launcher: &mut Launcher| {
        launcher
            .view
            .read_with(launcher.cx, |view, _| view.hints_drawn().to_vec())
    };
    assert_eq!(
        hints(&mut launcher),
        vec![
            ("card-tab", "Choose".to_string()),
            ("card-enter", "Cancel".to_string())
        ]
    );
    assert!(
        launcher.cx.debug_bounds("flashrail-menu").is_none(),
        "the menu button is drawn"
    );
    assert!(
        launcher.cx.debug_bounds("footer-actions").is_none(),
        "Actions is drawn"
    );
    launcher.pressed("tab");
    drawn(&mut launcher);
    assert_eq!(card(&mut launcher), Some((1, Button::Confirm)));
    assert_eq!(
        hints(&mut launcher),
        vec![
            ("card-tab", "Choose".to_string()),
            ("card-enter", "Do It".to_string())
        ]
    );
}

/// A card with a deadline repaints its countdown while the launcher is shown, and stops the
/// moment it is put away: nothing runs for a hidden card.
#[gpui::test]
fn the_countdown_asks_one_frame_a_second_only_while_shown(cx: &mut TestAppContext) {
    let mut launcher = open(cx, vec![row("app", "Firefox", "", "Application")]);
    spectral(&mut launcher);
    let now = launcher.cx.update(|_, cx| cx.background_executor().now());
    let counting = FrontQuestion {
        deadline: Some(now + Duration::from_secs(15)),
        cancel: "Revert".into(),
        ..front(10, "Keep these display settings?", false)
    };
    let quiet = |launcher: &mut Launcher| {
        launcher
            .view
            .read_with(launcher.cx, |view, _| view.counting())
    };
    asked(&mut launcher, front(9, "No deadline", false));
    assert!(!quiet(&mut launcher), "a card without a deadline counts");
    asked(&mut launcher, counting);
    assert!(quiet(&mut launcher), "the countdown is not repainted");
    launcher
        .cx
        .executor()
        .advance_clock(Duration::from_millis(1_100));
    drawn(&mut launcher);
    assert!(quiet(&mut launcher), "the countdown stopped while shown");
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|window, cx| view.update(cx, |view, cx| view.put_away(window, cx)));
    drawn(&mut launcher);
    assert!(
        !quiet(&mut launcher),
        "the countdown runs with the launcher hidden"
    );
}

/// A compact launcher opens its fold for a card over an empty field, and folds back once the card
/// is answered.
#[gpui::test]
fn a_compact_launcher_opens_its_fold_for_a_card_and_folds_after(cx: &mut TestAppContext) {
    let brain = std::sync::Arc::new(FakeBrain::new());
    let mut launcher = open_over(cx, brain);
    let view = launcher.view.clone();
    launcher.cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.set_size(
                LauncherSize {
                    width: 750.0,
                    height: 475.0,
                    compact: Some(Compact { favorites: false }),
                },
                cx,
            )
        })
    });
    drawn(&mut launcher);
    let _ = launcher.commands();
    let folds = |launcher: &Launcher| -> Vec<String> {
        launcher
            .commands()
            .into_iter()
            .map(|command| format!("{command:?}"))
            .filter(|said| said.starts_with("Fold"))
            .collect()
    };
    asked(&mut launcher, front(1, "Quit All Applications", true));
    assert_eq!(folds(&launcher), vec!["Fold(true)".to_string()]);
    launcher.pressed("escape");
    drawn(&mut launcher);
    assert_eq!(answers(&launcher), vec![(1, Answer::Cancelled)]);
    assert_eq!(folds(&launcher), vec!["Fold(false)".to_string()]);
}

/// A launcher made again, as a destroyed window is, draws the card waiting in the brain.
#[gpui::test]
fn a_window_made_again_draws_the_pending_card(cx: &mut TestAppContext) {
    let brain = std::sync::Arc::new(FakeBrain::new());
    brain.set_question(Some(front(4, "Keep these display settings?", false)));
    let mut launcher = open_over(cx, brain);
    drawn(&mut launcher);
    assert_eq!(card(&mut launcher), Some((4, Button::Cancel)));
    assert!(
        launcher.cx.debug_bounds("card").is_some(),
        "the card is not drawn"
    );
}

/// Nothing animates with a card up: once the summon's light has risen, nothing moves.
#[gpui::test]
fn nothing_animates_with_a_card_up(cx: &mut TestAppContext) {
    let mut launcher = open(cx, vec![row("app", "Firefox", "", "Application")]);
    spectral(&mut launcher);
    asked(&mut launcher, front(1, "Quit All Applications", true));
    launcher
        .cx
        .executor()
        .advance_clock(Duration::from_millis(200));
    drawn(&mut launcher);
    drawn(&mut launcher);
    let (moving, rising) = launcher.cx.update(|_, cx| {
        let now = cx.background_executor().now();
        let view = launcher.view.read(cx);
        (view.state_moving(), view.light_rising(now))
    });
    assert!(!moving && !rising, "something moves with a card up");
}

/// W1b (CHECK-DELTA-DIFF-CS3 m1): a card Tabbed to Confirm and put away comes back on Cancel with
/// its settle to count again, so an Enter the moment the launcher is summoned answers nothing,
/// however long it was away.
#[gpui::test]
fn a_card_tabbed_to_confirm_and_put_away_comes_back_on_cancel(cx: &mut TestAppContext) {
    let mut launcher = open(cx, vec![row("app", "Firefox", "", "Application")]);
    spectral(&mut launcher);
    asked(&mut launcher, front(1, "Shut Down?", true));
    settled(&mut launcher);
    launcher.pressed("tab");
    drawn(&mut launcher);
    assert_eq!(card(&mut launcher), Some((1, Button::Confirm)));
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|window, cx| view.update(cx, |view, cx| view.put_away(window, cx)));
    drawn(&mut launcher);
    // Away past the settle of every key before the hide.
    settled(&mut launcher);
    launcher
        .cx
        .update(|window, cx| view.update(cx, |view, cx| view.summoned(window, cx)));
    drawn(&mut launcher);
    launcher.pressed("enter");
    drawn(&mut launcher);
    assert_eq!(
        answers(&launcher),
        Vec::new(),
        "an Enter at the summon answered a card put away on Confirm"
    );
    assert_eq!(card(&mut launcher), Some((1, Button::Cancel)));
}

/// A click on the confirm button inside the settle presses nothing; after it, it confirms.
#[gpui::test]
fn a_click_on_confirm_presses_only_after_the_settle(cx: &mut TestAppContext) {
    let mut launcher = open(cx, vec![row("app", "Firefox", "", "Application")]);
    spectral(&mut launcher);
    asked(&mut launcher, front(1, "Quit All Applications", true));
    let at = launcher
        .cx
        .debug_bounds("card-confirm")
        .expect("the confirm button")
        .center();
    launcher.cx.simulate_click(at, gpui::Modifiers::none());
    drawn(&mut launcher);
    assert_eq!(
        answers(&launcher),
        Vec::new(),
        "a click inside the settle answered"
    );
    settled(&mut launcher);
    launcher.cx.simulate_click(at, gpui::Modifiers::none());
    drawn(&mut launcher);
    assert_eq!(answers(&launcher), vec![(1, Answer::Confirmed)]);
}
