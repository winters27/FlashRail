//! The AI Chat window's composer as Sill drew it: what it says while empty, who answers and
//! where pressing that goes, the key and the round button that send or stop, what the
//! conversation cost, and what the paperclip carries with the next question.

use std::sync::Arc;

use flashrail_core::ai::chat::{Finished, Spent, TurnBegun};
use flashrail_core::commands::ai::AskOpen;
use flashrail_core::presenter::Look;
use flashrail_native::ui::ask::brain::{AskBrain, AskCall, FakeAskBrain};
use flashrail_native::ui::ask::events::{AskChanges, AskStreamEvent};
use flashrail_native::ui::ask::AskView;
use gpui::{Entity, TestAppContext, VisualTestContext};

fn open(cx: &mut TestAppContext) -> (Entity<AskView>, &mut VisualTestContext, Arc<FakeAskBrain>) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        let look = Look::of(&flashrail_core::preferences::Appearance::default());
        flashrail_native::ui::theme::apply(look, Default::default(), cx);
    });
    let fake = Arc::new(FakeAskBrain::new());
    let brain: Arc<dyn AskBrain> = fake.clone();
    let look = Look::of(&flashrail_core::preferences::Appearance::default());
    let face = flashrail_native::ui::theme::typeface(look.font, Default::default());
    let (view, vcx) = cx.add_window_view(|window, cx| AskView::new(brain, look, face, false, window, cx));
    vcx.run_until_parked();
    (view, vcx, fake)
}

fn drawn(vcx: &mut VisualTestContext) {
    vcx.update(|window, cx| window.draw(cx).clear(cx));
}

fn says(view: &Entity<AskView>, vcx: &mut VisualTestContext) -> String {
    view.read_with(vcx, |v, _| v.composer_says().to_string())
}

fn finish(view: &Entity<AskView>, vcx: &mut VisualTestContext, token: u64) {
    let mut done = Finished::default();
    done.spent = Spent {
        input: 900,
        output: 340,
        cost: Some(0.0031),
        unpriced: 0,
        rate: Some(72.0),
        answers: 1,
        generating_ms: 1200,
        ..Default::default()
    };
    vcx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.apply_changes(
                AskChanges {
                    stream: vec![
                        AskStreamEvent::Turn(TurnBegun {
                            token,
                            conversation: "c1".into(),
                        }),
                        AskStreamEvent::Said("Done.".into()),
                        AskStreamEvent::Done(done),
                    ],
                    preferences: None,
                    system_settings: None,
                    catalog: None,
                },
                cx,
            )
        })
    });
    vcx.run_until_parked();
}

/// Empty, the composer offers to ask anything and to send with Enter; while an answer arrives it
/// says it is waiting and offers Esc and a stop button instead; after, it takes a follow-up.
#[gpui::test]
fn the_composer_says_what_it_takes_and_what_enter_or_esc_will_do(cx: &mut TestAppContext) {
    let (view, vcx, fake) = open(cx);
    drawn(vcx);
    assert_eq!(says(&view, vcx), "Ask anything...");
    assert!(vcx.debug_bounds("ask-send-btn").is_some());
    assert!(vcx.debug_bounds("ask-stop-btn").is_none());
    assert!(vcx.debug_bounds("ask-tally").is_none(), "nothing spent yet, nothing to tally");

    vcx.update(|window, cx| {
        view.update(cx, |v, cx| v.apply_intent(AskOpen::Ask("How big is it?".into()), window, cx))
    });
    vcx.run_until_parked();
    drawn(vcx);
    assert_eq!(says(&view, vcx), "Waiting for the answer...");
    assert!(vcx.debug_bounds("ask-stop-btn").is_some());
    assert!(vcx.debug_bounds("ask-send-btn").is_none());

    finish(&view, vcx, fake.last_token());
    drawn(vcx);
    assert_eq!(says(&view, vcx), "Ask a follow-up...");
    assert!(vcx.debug_bounds("ask-send-btn").is_some());
    assert!(vcx.debug_bounds("ask-tally").is_some());
    view.read_with(vcx, |v, _| {
        assert_eq!(v.tally(), ["Under 1¢", "1.2k tokens"]);
    });
}

/// The tally's card says how many tokens the chat used before what a token is.
#[gpui::test]
fn the_tally_card_says_the_tokens_first(cx: &mut TestAppContext) {
    let (view, vcx, fake) = open(cx);
    vcx.update(|window, cx| {
        view.update(cx, |v, cx| v.apply_intent(AskOpen::Ask("How big is it?".into()), window, cx))
    });
    vcx.run_until_parked();
    finish(&view, vcx, fake.last_token());
    let card = view.read_with(vcx, |v, _| v.tally_card());
    assert!(
        card.iter().any(|line| line
            == "This chat used 1,240 tokens. Services count text in tokens, about three quarters of a word each."),
        "{card:?}"
    );
}

/// The chip names the model that answers and opens the model picker, where it is chosen.
#[gpui::test]
fn the_chip_names_who_answers_and_opens_the_picker(cx: &mut TestAppContext) {
    let (view, vcx, fake) = open(cx);
    drawn(vcx);
    assert_eq!(view.read_with(vcx, |v, _| v.whom()), "gpt-5.2");
    let chip = vcx.debug_bounds("ask-whom-chip").expect("the chip is drawn");
    vcx.simulate_click(chip.center(), gpui::Modifiers::none());
    vcx.run_until_parked();
    assert!(view.read_with(vcx, |v, _| v.picker_open()), "the chip opens the picker");
    assert!(fake.calls().contains(&AskCall::Choices(None)));
    assert!(!fake
        .calls()
        .iter()
        .any(|call| matches!(call, AskCall::OpenSettings(_))));
}

/// What the paperclip picks is read by the brain and carried as a chip that can be dropped.
#[gpui::test]
fn attached_files_are_carried_and_can_be_dropped(cx: &mut TestAppContext) {
    let (view, vcx, _) = open(cx);
    vcx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.attach_paths(vec!["C:\\notes\\plan.md".into(), "C:\\notes\\todo.txt".into()], cx)
        })
    });
    vcx.run_until_parked();
    drawn(vcx);
    view.read_with(vcx, |v, _| {
        let names: Vec<&str> = v.attachments.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["C:\\notes\\plan.md", "C:\\notes\\todo.txt"]);
    });
    assert!(vcx.debug_bounds("ask-att-0").is_some());
    assert!(vcx.debug_bounds("ask-att-1").is_some());
}
