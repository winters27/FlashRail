//! Answer mode: a question asked with Tab is answered in place under the field, in compact and
//! full mode, by the AI Chat window's own transcript hearing the stream itself; the field asks
//! the follow-up, Enter copies, Ctrl+Enter moves the conversation to AI Chat, Escape stops and
//! goes back.

use std::sync::Arc;

use flashrail_core::ai::approval::{AiAsking, Asking};
use flashrail_core::ai::chat::{AiDone, AiSaid, Finished, Summary};
use flashrail_core::commands::ai::AskOpen;
use flashrail_core::launcher::chip::Asker;
use flashrail_core::presenter::{Compact, LauncherSize};
use flashrail_native::ui::ask::answer::{why_not, Moment, COPIED};
use flashrail_native::ui::ask::brain::AskCall;
use flashrail_native::ui::brain::{BrainCall, FakeBrain};
use flashrail_native::ui::launcher::LauncherMode;
use flashrail_native::ui::orb;
use gpui::TestAppContext;

use crate::{open_over, Launcher};

const QUESTION: &str = "what is rust";
const ANSWER: &str = "Rust is a systems programming language.";

/// A brain somebody is set up to answer for, whose conversation `c7` is the open one.
fn ready_brain() -> Arc<FakeBrain> {
    let brain = Arc::new(FakeBrain::new());
    brain.set_ai(Ok(Asker {
        ready: true,
        id: "openai".into(),
        name: "OpenAI".into(),
        model: "gpt-5.2".into(),
        ..Asker::default()
    }));
    *brain
        .fake_ask()
        .ask_conversation
        .lock()
        .unwrap_or_else(|p| p.into_inner()) = Some("c7".into());
    *brain
        .fake_ask()
        .conversations
        .lock()
        .unwrap_or_else(|p| p.into_inner()) = vec![Summary {
        id: "c7".into(),
        title: QUESTION.into(),
        replies: 1,
        age: 0,
        open: true,
        ..Default::default()
    }];
    brain
}

fn asked(launcher: &mut Launcher, question: &str) {
    launcher.typed(question);
    launcher.pressed("tab");
}

/// The answer's words arrive and the turn ends, as the core publishes them.
fn arrives(launcher: &mut Launcher, words: &str) {
    let ask = launcher.brain.fake_ask();
    ask.bus.publish::<AiSaid>(words.to_string());
    ask.bus.publish::<AiDone>(Finished::default());
    launcher.cx.run_until_parked();
}

fn in_answer(launcher: &mut Launcher) -> bool {
    launcher
        .view
        .read_with(launcher.cx, |view, _| matches!(view.mode(), LauncherMode::Answer(_)))
}

fn moment(launcher: &mut Launcher) -> Moment {
    launcher
        .view
        .read_with(launcher.cx, |view, cx| view.answer_moment(cx))
}

fn ask_calls(launcher: &Launcher) -> Vec<AskCall> {
    launcher.brain.fake_ask().calls()
}

fn status(launcher: &mut Launcher) -> String {
    launcher
        .view
        .read_with(launcher.cx, |view, _| view.status().to_string())
}

fn hearing(launcher: &Launcher) -> usize {
    launcher.brain.fake_ask().bus.subscribers::<AiSaid>()
}

fn hide(launcher: &mut Launcher) {
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|window, cx| view.update(cx, |view, cx| view.put_away(window, cx)));
    launcher.cx.run_until_parked();
}

fn summon(launcher: &mut Launcher) {
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|window, cx| view.update(cx, |view, cx| view.summoned(window, cx)));
    launcher.cx.run_until_parked();
}

fn drawn(launcher: &mut Launcher) {
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
}

/// Tab with words asks them of the model and answers under the field: no AI Chat window, the
/// field emptied for a follow-up, and the answer drawn inside the launcher as it arrives.
#[gpui::test]
fn tab_answers_in_the_launcher_and_opens_no_window(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, ready_brain());
    asked(&mut launcher, QUESTION);
    assert!(in_answer(&mut launcher), "Tab with words did not answer in place");
    assert!(
        ask_calls(&launcher)
            .iter()
            .any(|call| matches!(call, AskCall::Ask(_, q) if q == QUESTION)),
        "{:?}",
        ask_calls(&launcher)
    );
    assert!(
        !launcher
            .calls()
            .iter()
            .any(|call| matches!(call, BrainCall::OpenAsk(_))),
        "Tab with words opened the AI Chat window"
    );
    assert_eq!(launcher.query(), "", "the question stayed in the field");
    assert!(moment(&mut launcher).answering);
    arrives(&mut launcher, ANSWER);
    let answer = launcher.view.read_with(launcher.cx, |view, cx| {
        view.answer_view()
            .and_then(|answer| answer.read(cx).answer_text())
    });
    assert_eq!(answer.as_deref(), Some(ANSWER));
    drawn(&mut launcher);
    assert!(
        launcher.cx.debug_bounds("ask-embedded-transcript").is_some(),
        "the answer was not drawn in the launcher"
    );
    assert!(launcher.cx.debug_bounds("answer-copy").is_some());
}

/// A compact launcher showing its bar alone unfolds for the answer, as for any view.
#[gpui::test]
fn a_compact_launcher_unfolds_for_the_answer(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, ready_brain());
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
    launcher.cx.run_until_parked();
    assert!(launcher
        .view
        .read_with(launcher.cx, |view, cx| view.bar_only(cx)));
    asked(&mut launcher, QUESTION);
    assert!(in_answer(&mut launcher));
    assert_eq!(launcher.query(), "");
    assert!(
        !launcher
            .view
            .read_with(launcher.cx, |view, cx| view.bar_only(cx)),
        "a compact launcher kept its bar alone over the answer"
    );
    let folds: Vec<String> = launcher
        .commands()
        .into_iter()
        .map(|command| format!("{command:?}"))
        .filter(|said| said.starts_with("Fold"))
        .collect();
    assert_eq!(folds.last().map(String::as_str), Some("Fold(Open)"));
}

/// Enter with words asks them next in the same conversation and empties the field; while the
/// answer still arrives it asks nothing and says why.
#[gpui::test]
fn enter_with_words_asks_them_next(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, ready_brain());
    asked(&mut launcher, QUESTION);
    launcher.typed("and how old is it");
    launcher.pressed("enter");
    assert!(
        !ask_calls(&launcher)
            .iter()
            .any(|call| matches!(call, AskCall::FollowUp(..))),
        "a follow-up was asked while the answer still arrived"
    );
    assert_eq!(status(&mut launcher), why_not(moment(&mut launcher)));
    assert_eq!(launcher.query(), "and how old is it");
    arrives(&mut launcher, ANSWER);
    launcher.pressed("enter");
    assert!(ask_calls(&launcher)
        .iter()
        .any(|call| matches!(call, AskCall::FollowUp(_, id, q) if id == "c7" && q == "and how old is it")));
    assert_eq!(launcher.query(), "", "the follow-up stayed in the field");
    assert!(in_answer(&mut launcher));
    assert!(moment(&mut launcher).answering);
}

/// Escape while the answer arrives stops it and stays; Escape once it is in goes back to the
/// search, and the answer stops hearing the stream.
#[gpui::test]
fn escape_stops_an_answer_arriving_then_goes_back(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, ready_brain());
    asked(&mut launcher, QUESTION);
    assert_eq!(hearing(&launcher), 1, "the answer does not hear the stream");
    launcher.pressed("escape");
    assert!(ask_calls(&launcher)
        .iter()
        .any(|call| matches!(call, AskCall::StopTurn(_))));
    assert!(in_answer(&mut launcher), "Escape while answering left the answer");
    arrives(&mut launcher, ANSWER);
    launcher.pressed("escape");
    assert!(!in_answer(&mut launcher), "Escape once answered stayed");
    assert_eq!(hearing(&launcher), 0, "the answer still hears the stream once left");
    assert_eq!(
        launcher
            .view
            .read_with(launcher.cx, |view, cx| view.query(cx)),
        ""
    );
}

/// Ctrl+Enter once the answer is in continues the same conversation in AI Chat and leaves the
/// launcher's answer; while it arrives it opens nothing.
#[gpui::test]
fn ctrl_enter_continues_in_ai_chat(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, ready_brain());
    asked(&mut launcher, QUESTION);
    launcher.pressed("ctrl-enter");
    assert!(
        !launcher
            .calls()
            .iter()
            .any(|call| matches!(call, BrainCall::OpenAsk(_))),
        "Ctrl+Enter opened AI Chat while the answer arrived"
    );
    arrives(&mut launcher, ANSWER);
    launcher.pressed("ctrl-enter");
    assert!(launcher
        .calls()
        .contains(&BrainCall::OpenAsk(AskOpen::Resume("c7".into()))));
    assert!(!in_answer(&mut launcher));
}

/// Enter with nothing typed copies the answer and says so.
#[gpui::test]
fn enter_copies_the_answer(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, ready_brain());
    asked(&mut launcher, QUESTION);
    arrives(&mut launcher, ANSWER);
    launcher.pressed("enter");
    assert!(launcher.calls().contains(&BrainCall::CopyText(ANSWER.into())));
    assert_eq!(status(&mut launcher), COPIED);
}

/// A card the answer raises is drawn in place, not over the launcher: Enter allows it only once
/// it has settled, and Escape refuses the next.
#[gpui::test]
fn a_card_in_the_answer_takes_enter_once_settled_and_escape(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, ready_brain());
    asked(&mut launcher, QUESTION);
    let card = |id: &str| Asking {
        id: id.into(),
        title: "Run PowerShell script".into(),
        subject: "Get-Volume".into(),
        touches: "Reads this machine's volume".into(),
        instead: None,
        lasting: None,
    };
    let raise = |launcher: &mut Launcher, asking: Asking| {
        launcher
            .brain
            .fake_ask()
            .bus
            .publish::<AiAsking>(Some(asking.clone()));
        let view = launcher.view.clone();
        launcher.cx.update(|_, cx| {
            view.update(cx, |view, cx| view.show_permission_ask(Some(asking), cx))
        });
        launcher.cx.run_until_parked();
    };
    raise(&mut launcher, card("ask:1"));
    assert!(moment(&mut launcher).asking, "the answer did not draw the card");
    assert_eq!(
        launcher
            .view
            .read_with(launcher.cx, |view, _| view.permission_settle_gen()),
        None,
        "the launcher drew the card over the answer as well"
    );
    drawn(&mut launcher);
    assert!(
        launcher.cx.debug_bounds("answer-allow").is_none()
            && launcher.cx.debug_bounds("answer-keys").is_none(),
        "the foot offered the card's keys beside the card's own buttons"
    );
    launcher.pressed("enter");
    assert!(
        !ask_calls(&launcher)
            .iter()
            .any(|call| matches!(call, AskCall::Decide(..))),
        "Enter allowed a card before it settled"
    );
    let settle = |launcher: &mut Launcher| {
        let view = launcher.view.clone();
        launcher.cx.update(|_, cx| {
            let answer = view.read(cx).answer_view().cloned();
            if let Some(answer) = answer {
                answer.update(cx, |answer, _| answer.mark_approval_settled_for_test());
            }
        });
    };
    settle(&mut launcher);
    launcher.pressed("enter");
    assert!(ask_calls(&launcher).contains(&AskCall::Decide("ask:1".into(), true)));
    raise(&mut launcher, card("ask:2"));
    launcher.pressed("escape");
    assert!(ask_calls(&launcher).contains(&AskCall::Decide("ask:2".into(), false)));
    assert!(in_answer(&mut launcher), "Escape on a card left the answer");
}

/// A card left up across a hide counts its settle again from the summon: the Enter that brings
/// the launcher back to something else never allows it.
#[gpui::test]
fn a_card_settles_again_after_a_summon(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, ready_brain());
    asked(&mut launcher, QUESTION);
    launcher
        .brain
        .fake_ask()
        .bus
        .publish::<AiAsking>(Some(Asking {
            id: "ask:9".into(),
            title: "Run PowerShell script".into(),
            subject: "Get-Volume".into(),
            touches: "Reads this machine's volume".into(),
            instead: None,
            lasting: None,
        }));
    launcher.cx.run_until_parked();
    let view = launcher.view.clone();
    launcher.cx.update(|_, cx| {
        let answer = view.read(cx).answer_view().cloned();
        if let Some(answer) = answer {
            answer.update(cx, |answer, _| answer.mark_approval_settled_for_test());
        }
    });
    hide(&mut launcher);
    summon(&mut launcher);
    launcher.pressed("enter");
    assert!(
        !ask_calls(&launcher)
            .iter()
            .any(|call| matches!(call, AskCall::Decide(..))),
        "the first Enter after a summon allowed a card settled before the hide"
    );
    assert!(moment(&mut launcher).asking);
}

/// A hide keeps the answer for the next summon, its orb still while hidden.
#[gpui::test]
fn a_hide_keeps_the_answer_and_its_orb_rests(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, ready_brain());
    asked(&mut launcher, QUESTION);
    let motion = |launcher: &mut Launcher| {
        launcher.view.read_with(launcher.cx, |view, cx| {
            view.answer_view()
                .map(|answer| answer.read(cx).orb_motion())
        })
    };
    assert_eq!(motion(&mut launcher), Some(orb::Motion::Live));
    hide(&mut launcher);
    assert_eq!(motion(&mut launcher), Some(orb::Motion::Still));
    summon(&mut launcher);
    assert!(in_answer(&mut launcher), "a summon lost the answer");
    assert_eq!(motion(&mut launcher), Some(orb::Motion::Live));
    assert_eq!(hearing(&launcher), 1);
}

/// With the search reset at every summon the answer goes, and stops hearing the stream.
#[gpui::test]
fn reset_on_summon_lets_the_answer_go(cx: &mut TestAppContext) {
    let brain = ready_brain();
    brain.set_reset_on_summon(true);
    let mut launcher = open_over(cx, brain);
    asked(&mut launcher, QUESTION);
    arrives(&mut launcher, ANSWER);
    assert!(in_answer(&mut launcher));
    hide(&mut launcher);
    summon(&mut launcher);
    assert!(!in_answer(&mut launcher), "a reset summon kept the answer");
    assert_eq!(hearing(&launcher), 0);
}
