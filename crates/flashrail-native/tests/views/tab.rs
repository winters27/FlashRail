//! Tab and `?` at the root: Tab finishes a path or asks the model what was typed, and `?` on an
//! empty field is the keyboard reference's; neither types itself.

use flashrail_core::ai::chat::{AiDone, Finished};
use flashrail_core::launcher::chip::Asker;
use flashrail_core::launcher::enter::not_drawn;
use flashrail_native::ui::ask::brain::AskCall;
use flashrail_native::ui::brain::{BrainCall, FakeBrain};
use gpui::TestAppContext;

use crate::{open_over, Launcher};

fn status(launcher: &mut Launcher) -> String {
    launcher
        .view
        .read_with(launcher.cx, |view, _| view.status().to_string())
}

fn named(launcher: &mut Launcher) -> Option<String> {
    launcher
        .view
        .read_with(launcher.cx, |view, _| view.not_drawn().map(str::to_string))
}

/// A path finishes itself in the field; Tab never types a tab.
#[gpui::test]
fn tab_finishes_a_path_typed(cx: &mut TestAppContext) {
    let brain = std::sync::Arc::new(FakeBrain::new());
    brain.set_completion(Some("C:\\Users\\"));
    let mut launcher = open_over(cx, brain);
    launcher.pressed("tab");
    assert_eq!(launcher.query(), "", "Tab typed into an empty field");
    assert!(
        !launcher
            .calls()
            .iter()
            .any(|call| matches!(call, BrainCall::CompletePath(_))),
        "Tab with nothing typed asked for a completion"
    );
    launcher.typed("C:\\Us");
    launcher.pressed("tab");
    assert!(launcher
        .calls()
        .contains(&BrainCall::CompletePath("C:\\Us".to_string())));
    assert_eq!(launcher.query(), "C:\\Users\\");
}

/// One completion at a time: Tab pressed again while a folder is still being read asks for
/// nothing more; once it answers, the next Tab asks again.
#[gpui::test]
fn a_completion_still_running_takes_no_second_tab(cx: &mut TestAppContext) {
    let brain = std::sync::Arc::new(FakeBrain::new());
    brain.set_completion(Some("\\\\nas\\share\\Documents\\"));
    brain.hold_completions();
    let mut launcher = open_over(cx, brain.clone());
    launcher.typed("\\\\nas\\share\\Doc");
    let asked = |launcher: &Launcher| {
        launcher
            .calls()
            .iter()
            .filter(|call| matches!(call, BrainCall::CompletePath(_)))
            .count()
    };
    launcher.pressed("tab");
    launcher.pressed("tab");
    launcher.pressed("tab");
    assert_eq!(asked(&launcher), 1, "a Tab while one ran asked again");
    brain.let_completions_go();
    launcher.cx.run_until_parked();
    assert_eq!(launcher.query(), "\\\\nas\\share\\Documents\\");
    launcher.typed("x");
    launcher.pressed("tab");
    assert_eq!(
        asked(&launcher),
        2,
        "the next Tab after the answer asked nothing"
    );
}

/// A Tab for other text gives up the wait for the first text's folder: of two Tabs into folders
/// on a share that does not answer, one wait remains.
#[gpui::test]
fn a_tab_for_other_text_gives_up_the_wait_for_the_first(cx: &mut TestAppContext) {
    let brain = std::sync::Arc::new(FakeBrain::new());
    brain.set_completion(Some("\\\\nas\\share\\Documents\\"));
    brain.hold_completions();
    let mut launcher = open_over(cx, brain.clone());
    launcher.typed("\\\\nas\\share\\Doc");
    launcher.pressed("tab");
    assert_eq!(brain.waiting_completions(), 1);
    for _ in 0.."\\\\nas\\share\\Doc".len() {
        launcher.pressed("backspace");
    }
    launcher.typed("C:\\Us");
    launcher.pressed("tab");
    assert_eq!(
        brain.waiting_completions(),
        1,
        "the first text's wait was kept beside the second's"
    );
}

/// A completion stuck on one text holds no Tab for another: a share that does not answer
/// leaves Tab working on the next path typed, and the stuck one's late answer is dropped.
#[gpui::test]
fn a_stuck_completion_holds_no_tab_for_other_text(cx: &mut TestAppContext) {
    let brain = std::sync::Arc::new(FakeBrain::new());
    brain.set_completion(Some("\\\\nas\\share\\Documents\\"));
    brain.hold_completions();
    let mut launcher = open_over(cx, brain.clone());
    launcher.typed("\\\\nas\\share\\Doc");
    launcher.pressed("tab");
    for _ in 0.."\\\\nas\\share\\Doc".len() {
        launcher.pressed("backspace");
    }
    assert_eq!(launcher.query(), "");
    brain.set_completion(Some("C:\\Users\\"));
    launcher.typed("C:\\Us");
    launcher.pressed("tab");
    let asked: Vec<String> = launcher
        .calls()
        .iter()
        .filter_map(|call| match call {
            BrainCall::CompletePath(typed) => Some(typed.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        asked,
        ["\\\\nas\\share\\Doc", "C:\\Us"],
        "a Tab on other text asked nothing while the first read was stuck"
    );
    // The other text's answer first, then the stuck one's, late: it is dropped, since the field
    // no longer holds what it was asked for.
    brain.let_completion_go(1);
    launcher.cx.run_until_parked();
    assert_eq!(launcher.query(), "C:\\Users\\");
    brain.let_completion_go(0);
    launcher.cx.run_until_parked();
    assert_eq!(
        launcher.query(),
        "C:\\Users\\",
        "the stuck completion's late answer was applied"
    );
}

/// Words and Tab: nobody set up says why on the status line and stays; somebody set up answers
/// in place, in the launcher, asking the model and opening no window; the brain failing says
/// why.
#[gpui::test]
fn tab_asks_the_model_or_says_why_it_cannot(cx: &mut TestAppContext) {
    let brain = std::sync::Arc::new(FakeBrain::new());
    brain.set_ai(Ok(Asker {
        why_not: "Nothing is set up to answer yet.".into(),
        ..Asker::default()
    }));
    let mut launcher = open_over(cx, brain.clone());
    launcher.typed("what is rust");
    launcher.pressed("tab");
    assert_eq!(
        status(&mut launcher),
        "Nothing is set up to answer yet. Set one up in Settings."
    );
    assert_eq!(launcher.query(), "what is rust", "the question went");
    brain.set_ai(Ok(Asker {
        ready: true,
        id: "openai".into(),
        name: "OpenAI".into(),
        ..Asker::default()
    }));
    launcher.pressed("tab");
    assert_eq!(named(&mut launcher), None);
    assert!(
        brain
            .fake_ask()
            .calls()
            .iter()
            .any(|call| matches!(call, AskCall::Ask(_, q) if q == "what is rust")),
        "Tab with a ready AI provider did not ask the typed question"
    );
    assert!(
        !launcher
            .calls()
            .iter()
            .any(|call| matches!(call, BrainCall::OpenAsk(_))),
        "Tab with a ready AI provider opened the AI Chat window"
    );
    brain
        .fake_ask()
        .bus
        .publish::<AiDone>(Finished::default());
    launcher.cx.run_until_parked();
    launcher.pressed("escape");
    launcher.typed("what is rust");
    brain.set_ai(Err("the brain stopped".into()));
    launcher.pressed("tab");
    assert_eq!(status(&mut launcher), "The brain stopped");
}

/// Tab on an empty field is Quick AI's (SECTION-CE 4.7, the Tab key always shown): with nobody
/// set up it goes to the AI settings, as a press on the control does (named as not drawn
/// natively); with somebody set up it would open Quick AI with an empty prompt, named the same
/// way; nothing is typed either way.
#[gpui::test]
fn tab_on_an_empty_field_opens_quick_ai_or_its_settings(cx: &mut TestAppContext) {
    let brain = std::sync::Arc::new(FakeBrain::new());
    brain.set_ai(Ok(Asker {
        why_not: "Nothing is set up to answer yet.".into(),
        ..Asker::default()
    }));
    let mut launcher = open_over(cx, brain.clone());
    launcher.pressed("tab");
    assert_eq!(
        named(&mut launcher),
        None,
        "Tab on an empty field with nobody set up should open native AI settings, not show not-drawn"
    );
    assert!(
        launcher
            .calls()
            .contains(&BrainCall::OpenSettings(Some("ai".into()))),
        "Tab on an empty field with nobody set up did not open the AI settings"
    );
    assert_eq!(launcher.query(), "");
    launcher.pressed("down");
    brain.set_ai(Ok(Asker {
        ready: true,
        id: "openai".into(),
        name: "OpenAI".into(),
        ..Asker::default()
    }));
    launcher.pressed("tab");
    assert_eq!(named(&mut launcher), None);
    assert!(
        launcher.calls().contains(&BrainCall::OpenAsk(
            flashrail_core::commands::ai::AskOpen::Default
        )),
        "Tab on an empty field with a ready AI provider should open native AI Chat"
    );
    assert_eq!(launcher.query(), "");
}

/// `?` on an exactly empty field opens the native keyboard reference and types nothing;
/// after returning to root, typing text followed by `?` inserts `?`.
#[gpui::test]
fn a_question_mark_on_an_empty_field_is_the_keyboard_reference(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, std::sync::Arc::new(FakeBrain::new()));
    launcher.pressed("?");
    assert_eq!(launcher.query(), "");
    assert!(
        launcher.view.read_with(launcher.cx, |view, _| matches!(
            view.mode(),
            flashrail_native::ui::launcher::LauncherMode::KeySheet(_)
        )),
        "? on an empty field should open the native KeySheet"
    );
    launcher.pressed("escape");
    launcher.typed("why");
    launcher.pressed("?");
    assert_eq!(launcher.query(), "why?");
}
