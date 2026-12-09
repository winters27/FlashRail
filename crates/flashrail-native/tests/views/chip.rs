//! The AI chip at the end of the search row: drawn once the brain says who would answer, the
//! Tab key once something is typed, its tooltip below it, and a press naming the AI settings,
//! which are not drawn natively yet.

use flashrail_core::launcher::chip::Asker;
use flashrail_native::ui::brain::{BrainCall, FakeBrain};
use flashrail_native::ui::launcher::HintOn;
use gpui::{Modifiers, TestAppContext};

use crate::hint::{later, tooltip};
use crate::{open_over, Launcher};

fn openai() -> Asker {
    Asker {
        ready: true,
        id: "openai".into(),
        name: "OpenAI".into(),
        model: "gpt-5".into(),
        kind: "key".into(),
        why_not: String::new(),
    }
}

/// Where `named` was drawn, drawing first.
fn drawn(launcher: &mut Launcher, named: &'static str) -> Option<gpui::Bounds<gpui::Pixels>> {
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    launcher.cx.debug_bounds(named)
}

/// Ready: the chip is drawn after the field, the Tab key only once something is typed; a rest
/// on it shows who answers, below it, as the search row leaves no room above.
#[gpui::test]
fn the_ai_chip_says_who_answers_and_offers_tab_once_something_is_typed(cx: &mut TestAppContext) {
    let brain = std::sync::Arc::new(FakeBrain::new());
    brain.set_ai(Ok(openai()));
    let mut launcher = open_over(cx, brain);
    let chip = drawn(&mut launcher, "ai-chip").expect("the chip is drawn");
    assert!(
        f32::from(chip.top()) > 0.0 && f32::from(chip.bottom()) < 60.0,
        "the chip at {chip:?} is not in the search row"
    );
    assert_eq!(
        drawn(&mut launcher, "ai-chip-tab"),
        None,
        "Tab offered with nothing typed"
    );
    launcher.typed("hi");
    assert!(
        drawn(&mut launcher, "ai-chip-tab").is_some(),
        "no Tab with a question typed"
    );
    let chip = drawn(&mut launcher, "ai-chip").expect("the chip is drawn");
    launcher
        .cx
        .simulate_mouse_move(chip.center(), None, Modifiers::none());
    later(&mut launcher, 220);
    assert_eq!(
        tooltip(&mut launcher),
        Some((
            HintOn::Chip,
            "OpenAI answers when you press Tab".to_string()
        ))
    );
    let bubble = launcher.cx.debug_bounds("tooltip").expect("the tooltip");
    assert!(
        f32::from(bubble.top()) >= f32::from(chip.bottom()) + 6.0 - 0.5,
        "the tooltip at {bubble:?} is not below the chip at {chip:?}"
    );
}

/// The chip keeps one height with and without its Tab key, and widens to take the key over the
/// 120 ms state curve rather than at once.
#[gpui::test]
fn the_chip_keeps_its_height_and_widens_for_tab_over_its_curve(cx: &mut TestAppContext) {
    let brain = std::sync::Arc::new(FakeBrain::new());
    brain.set_ai(Ok(openai()));
    let mut launcher = open_over(cx, brain);
    let bare = drawn(&mut launcher, "ai-chip").expect("the chip is drawn");
    launcher.typed("hi");
    let at_once = drawn(&mut launcher, "ai-chip").expect("the chip is drawn");
    later(&mut launcher, 15);
    let midway = drawn(&mut launcher, "ai-chip").expect("the chip is drawn");
    later(&mut launcher, 200);
    let whole = drawn(&mut launcher, "ai-chip").expect("the chip is drawn");
    let width = |b: gpui::Bounds<gpui::Pixels>| f32::from(b.size.width);
    let height = |b: gpui::Bounds<gpui::Pixels>| f32::from(b.size.height);
    assert_eq!(
        height(bare),
        height(whole),
        "the chip changed height for its Tab key"
    );
    assert_eq!(height(bare), 26.0);
    assert!(
        width(whole) > width(bare) + 20.0,
        "no room taken for the key"
    );
    assert!(
        (width(at_once) - width(bare)).abs() < 0.5,
        "the chip jumped {} px wider at once",
        width(at_once) - width(bare)
    );
    assert!(
        width(midway) > width(bare) + 0.5 && width(midway) < width(whole) - 0.5,
        "15 ms in the chip is {} wide, not between {} and {}",
        width(midway),
        width(bare),
        width(whole)
    );
}

/// The Tab key at rest is drawn whole, its drop shadow on every side: nothing between it and
/// the chip clips it to its own box.
#[gpui::test]
fn the_chips_tab_key_is_not_clipped(cx: &mut TestAppContext) {
    let brain = std::sync::Arc::new(FakeBrain::new());
    brain.set_ai(Ok(openai()));
    let mut launcher = open_over(cx, brain);
    launcher.typed("hi");
    later(&mut launcher, 200);
    let key = drawn(&mut launcher, "ai-chip-tab").expect("the Tab key is drawn");
    let clip = launcher
        .view
        .read_with(launcher.cx, |view, _| view.painted_in("ai-chip-tab"))
        .expect("the Tab key's probe was painted")
        .clip;
    // `keycap_drop_raised` falls 1 px and blurs 2: 3 px beyond the key's box on its right and
    // its foot.
    let reach = gpui::px(3.);
    assert!(
        clip.origin.x <= key.origin.x - reach
            && clip.origin.y <= key.origin.y - reach
            && clip.right() >= key.right() + reach
            && clip.bottom() >= key.bottom() + reach,
        "the Tab key {key:?} is clipped to {clip:?}"
    );
}

/// While the Tab key comes in and goes out, it is painted only right of the name sliding out
/// from under it, never over it; its shadow still has room on the right and at the foot.
#[gpui::test]
fn the_chips_tab_key_never_lies_over_the_name_as_it_eases(cx: &mut TestAppContext) {
    let brain = std::sync::Arc::new(FakeBrain::new());
    brain.set_ai(Ok(openai()));
    let mut launcher = open_over(cx, brain);
    drawn(&mut launcher, "ai-chip").expect("the chip is drawn");
    let beside = |launcher: &mut Launcher, when: &str| {
        let who = drawn(launcher, "ai-chip-who").expect("the name is drawn");
        let key = launcher
            .cx
            .debug_bounds("ai-chip-tab")
            .expect("the Tab key is drawn");
        let clip = launcher
            .view
            .read_with(launcher.cx, |view, _| view.painted_in("ai-chip-tab"))
            .expect("the Tab key's probe was painted")
            .clip;
        let painted_from = clip.origin.x.max(key.origin.x);
        assert!(
            f32::from(painted_from) >= f32::from(who.right()) - 0.5,
            "{when}: the Tab key is painted from {painted_from:?}, over the name ending at {:?}",
            who.right()
        );
        assert!(
            clip.right() >= key.right() + gpui::px(3.)
                && clip.bottom() >= key.bottom() + gpui::px(3.),
            "{when}: the key's shadow is cut on its right or foot: {key:?} in {clip:?}"
        );
    };
    launcher.typed("hi");
    later(&mut launcher, 15);
    beside(&mut launcher, "coming in");
    later(&mut launcher, 200);
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|window, cx| view.update(cx, |view, cx| view.set_query("", window, cx)));
    later(&mut launcher, 15);
    beside(&mut launcher, "going out");
}

/// Nobody set up: the chip asks for it; a press names the settings in place of the list, asks
/// the brain for nothing, and leaves the field the keyboard.
#[gpui::test]
fn the_unset_chip_asks_for_a_setup_and_a_press_names_the_ai_settings(cx: &mut TestAppContext) {
    let brain = std::sync::Arc::new(FakeBrain::new());
    brain.set_ai(Ok(Asker {
        why_not: "Nothing is set up to answer yet.".into(),
        ..Asker::default()
    }));
    let mut launcher = open_over(cx, brain);
    let chip = drawn(&mut launcher, "ai-chip").expect("the chip is drawn");
    let before = launcher.calls().len();
    launcher.cx.simulate_click(chip.center(), Modifiers::none());
    assert_eq!(
        launcher
            .view
            .read_with(launcher.cx, |view, _| view.not_drawn().map(str::to_string)),
        None,
        "a press should open native AI settings instead of showing not-drawn"
    );
    assert_eq!(
        launcher.calls()[before..],
        [BrainCall::OpenSettings(Some("ai".into()))],
        "a press on the chip did not ask the brain to open AI settings"
    );
    let view = launcher.view.clone();
    assert!(
        launcher
            .cx
            .update(|window, cx| view.read(cx).field_focused(window, cx)),
        "a press on the chip took the keyboard from the field"
    );
}

/// An answer that failed draws no chip; the preferences changing asks again, and a chip is
/// drawn once the brain can say.
#[gpui::test]
fn a_failed_answer_draws_no_chip_until_it_is_asked_again(cx: &mut TestAppContext) {
    let brain = std::sync::Arc::new(FakeBrain::new());
    let mut launcher = open_over(cx, brain.clone());
    assert_eq!(drawn(&mut launcher, "ai-chip"), None);
    brain.set_ai(Ok(openai()));
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.read_ai(cx)));
    launcher.cx.run_until_parked();
    assert!(drawn(&mut launcher, "ai-chip").is_some());
}

/// A hide with the pointer over the chip (a press on it that opens the settings) leaves GPUI
/// counting the pointer as over it, and sends no event for a move within it at the next summon:
/// the chip is lit, and its tooltip rests, by where the pointer is over it.
#[gpui::test]
fn the_chip_is_lit_by_a_pointer_that_was_over_it_across_a_hide(cx: &mut TestAppContext) {
    let brain = std::sync::Arc::new(FakeBrain::new());
    brain.set_ai(Ok(openai()));
    let mut launcher = open_over(cx, brain);
    let chip = drawn(&mut launcher, "ai-chip").expect("the chip is drawn");
    let lit = |launcher: &mut Launcher| {
        launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
        launcher
            .view
            .read_with(launcher.cx, |view, _| view.chip_lit())
    };
    launcher
        .cx
        .simulate_mouse_move(chip.center(), None, Modifiers::none());
    later(&mut launcher, 400);
    assert!(lit(&mut launcher), "the chip is not lit under the pointer");
    let view = launcher.view.clone();
    launcher.cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.put_away(window, cx);
            view.summoned(window, cx);
        })
    });
    launcher.cx.run_until_parked();
    // One pixel within the chip, the first move of the summon.
    launcher.cx.simulate_mouse_move(
        gpui::point(chip.center().x + gpui::px(1.), chip.center().y),
        None,
        Modifiers::none(),
    );
    assert!(
        lit(&mut launcher),
        "the chip stayed dark with the pointer moving over it"
    );
    later(&mut launcher, 400);
    assert_eq!(
        tooltip(&mut launcher).map(|(on, _)| on),
        Some(HintOn::Chip),
        "no tooltip rested on the chip"
    );
}

/// The pointer resting on the chip, then gone off the window by its top edge with no move out
/// of the chip (GPUI on Windows sends none): the chip's glass goes dark and its tooltip goes.
/// A rest begun on the chip and ended with the pointer gone shows nothing.
#[gpui::test]
fn the_chip_and_its_tooltip_go_with_the_pointer(cx: &mut TestAppContext) {
    let brain = std::sync::Arc::new(FakeBrain::new());
    brain.set_ai(Ok(openai()));
    let mut launcher = open_over(cx, brain);
    let chip = drawn(&mut launcher, "ai-chip").expect("the chip is drawn");
    let lit = |launcher: &mut Launcher| {
        launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
        launcher
            .view
            .read_with(launcher.cx, |view, _| view.chip_lit())
    };
    launcher
        .cx
        .simulate_mouse_move(chip.center(), None, Modifiers::none());
    later(&mut launcher, 400);
    assert!(lit(&mut launcher), "the chip is not lit under the pointer");
    assert_eq!(
        tooltip(&mut launcher).map(|(on, _)| on),
        Some(HintOn::Chip),
        "no tooltip after a rest"
    );
    launcher.cx.simulate_window_hover(false);
    assert!(
        !lit(&mut launcher),
        "the chip stayed lit with the pointer off the window"
    );
    assert_eq!(
        tooltip(&mut launcher),
        None,
        "the tooltip stayed with the pointer off the window"
    );
    // Back, a move off the chip and onto it again starts a new rest; the pointer leaves before
    // it ends.
    launcher.cx.simulate_window_hover(true);
    launcher.cx.simulate_mouse_move(
        gpui::point(gpui::px(40.), gpui::px(400.)),
        None,
        Modifiers::none(),
    );
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    launcher
        .cx
        .simulate_mouse_move(chip.center(), None, Modifiers::none());
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    launcher.cx.simulate_window_hover(false);
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    later(&mut launcher, 400);
    launcher.cx.simulate_window_hover(true);
    assert_eq!(
        tooltip(&mut launcher),
        None,
        "a rest that ended with the pointer gone showed its tooltip"
    );
}
