//! AI Chat's setup surfaces: the model picker, the health banner, Fix and the pasted-key banner.

use std::sync::Arc;
use std::time::Duration;

use flashrail_core::ai::approval::Asking;
use flashrail_core::ai::catalog::effort::Effort;
use flashrail_core::ai::catalog::{
    words, Access, ChoiceGroup, Choices, EffortBand, EffortLevel, Fix, FixAction, Group, Health,
    KeyCheck, ModelOffer, PlanChoice, Service, Spending, Standing, Tone, Verdict, Who,
};
use flashrail_core::ai::chat::{
    AiDone, AiNoted, AiSaid, AiThought, AiTurn, Finished, Noted, Spent, Summary, Thought, Turn,
    TurnBegun,
};
use flashrail_core::ai::openai::Attached;
use flashrail_core::commands::ai::AskOpen;
use flashrail_core::launcher::chip::Asker;
use flashrail_core::presenter::Look;
use flashrail_native::ui::ask::brain::{AskBrain, AskCall, FakeAskBrain};
use flashrail_native::ui::ask::chip::chip_style;
use flashrail_native::ui::ask::events::{AskChanges, AskStreamEvent};
use flashrail_native::ui::ask::{intercept_ask_keys, AskView};
use flashrail_native::ui::brain::FakeBrain;
use gpui::{Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext};

use crate::open_over;

fn google_key(fill: char) -> String {
    format!("AIza{}", fill.to_string().repeat(35))
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_secs() as i64)
        .unwrap_or(0)
}

fn standing(health: Health, blocks: bool, fixes: Vec<Fix>) -> Standing {
    Standing {
        health,
        word: format!("{health:?} word"),
        sentence: format!("{health:?} sentence"),
        fixes,
        blocks_send: blocks,
        learned_at: None,
    }
}

fn fixes() -> Vec<Fix> {
    vec![
        Fix {
            label: "Continue with Model B".into(),
            action: FixAction::Switch {
                provider: "google".into(),
                model: "m-b".into(),
            },
        },
        Fix {
            label: "Choose another model".into(),
            action: FixAction::OpenPicker,
        },
    ]
}

fn who(standing: Standing) -> Who {
    Who {
        provider_id: "google".into(),
        provider_name: "Google Gemini".into(),
        model: "m-a".into(),
        model_name: "Model A".into(),
        line: "Model A".into(),
        standing,
        follows_default: false,
        plan: PlanChoice::Unknown,
        place: String::new(),
        local: false,
        effort: String::new(),
        band: None,
    }
}

fn chat(id: &str, age: i64, open: bool, stands: Standing) -> Summary {
    Summary {
        id: id.into(),
        title: format!("Chat {id}"),
        replies: 1,
        age,
        open,
        who: Some(who(stands)),
        pinned: false,
    }
}

fn works() -> Standing {
    standing(Health::Works, false, Vec::new())
}

fn offer(id: &str, name: &str, pickable: bool) -> ModelOffer {
    ModelOffer {
        id: id.into(),
        name: name.into(),
        label: "Free on the free plan".into(),
        detail: String::new(),
        tone: Tone::Neutral,
        access: Access::FreeOrPaid,
        chat: true,
        key_working: true,
        group: Group::Main,
        pickable,
        default: false,
        rate: None,
    }
}

fn choices(offers: Vec<ModelOffer>) -> Choices {
    Choices {
        recent: Vec::new(),
        groups: vec![ChoiceGroup {
            provider_id: "google".into(),
            name: "Google Gemini".into(),
            tail: "x7Qa".into(),
            status: "Works".into(),
            offers,
        }],
        footer: words::footer_this_chat(),
        empty: None,
        effort: None,
    }
}

fn three() -> Choices {
    choices(vec![
        offer("m-a", "Model A", true),
        offer("m-b", "Model B", false),
        offer("m-c", "Model C", true),
    ])
}

fn spoken() -> Vec<Turn> {
    vec![
        Turn {
            role: "user".into(),
            text: "hello".into(),
            attachments: Vec::new(),
            parts: Vec::new(),
        },
        Turn {
            role: "assistant".into(),
            text: "hi".into(),
            attachments: Vec::new(),
            parts: Vec::new(),
        },
    ]
}

fn open(
    cx: &mut TestAppContext,
    setup: impl FnOnce(&FakeAskBrain),
) -> (Entity<AskView>, &mut VisualTestContext, Arc<FakeAskBrain>) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        let look = Look::of(&flashrail_core::preferences::Appearance::default());
        flashrail_native::ui::theme::apply(look, Default::default(), cx);
    });
    let fake = Arc::new(FakeAskBrain::new());
    setup(&fake);
    let brain: Arc<dyn AskBrain> = fake.clone();
    let look = Look::of(&flashrail_core::preferences::Appearance::default());
    let face = flashrail_native::ui::theme::typeface(look.font, Default::default());
    let (view, vcx) = cx.add_window_view(|window, cx| {
        let mut view = AskView::new(brain, look, face, false, window, cx);
        view.apply_intent(AskOpen::Default, window, cx);
        view
    });
    vcx.update(|_, cx| intercept_ask_keys(&view, |_| true, cx));
    vcx.run_until_parked();
    drawn(vcx);
    (view, vcx, fake)
}

fn drawn(vcx: &mut VisualTestContext) {
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.run_until_parked();
}

fn compose(view: &Entity<AskView>, vcx: &mut VisualTestContext, text: &str) {
    vcx.update(|window, cx| view.update(cx, |v, cx| v.compose(text, window, cx)));
    vcx.run_until_parked();
}

fn press(vcx: &mut VisualTestContext, keys: &str) {
    vcx.simulate_keystrokes(keys);
    vcx.run_until_parked();
    drawn(vcx);
}

fn click(vcx: &mut VisualTestContext, selector: &'static str) {
    let at = vcx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is not drawn"));
    vcx.simulate_click(at.center(), Modifiers::none());
    vcx.run_until_parked();
    drawn(vcx);
}

fn pressed_down(vcx: &mut VisualTestContext, selector: &'static str) {
    let at = vcx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is not drawn"))
        .center();
    vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    drawn(vcx);
    vcx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    drawn(vcx);
}

fn changes(view: &Entity<AskView>, vcx: &mut VisualTestContext, stream: Vec<AskStreamEvent>, catalog: bool) {
    vcx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.apply_changes(
                AskChanges {
                    stream,
                    preferences: None,
                    system_settings: None,
                    catalog: catalog.then_some(1),
                },
                cx,
            )
        })
    });
    vcx.run_until_parked();
    drawn(vcx);
}

fn sent(fake: &FakeAskBrain) -> Vec<AskCall> {
    fake.calls()
        .into_iter()
        .filter(|call| matches!(call, AskCall::Ask(..) | AskCall::FollowUp(..)))
        .collect()
}

fn turn_begin(fake: &FakeAskBrain, conversation: &str) -> AskStreamEvent {
    AskStreamEvent::Turn(TurnBegun {
        token: fake.last_token(),
        conversation: conversation.into(),
    })
}

fn banner_words(view: &Entity<AskView>, vcx: &mut VisualTestContext) -> Option<String> {
    view.read_with(vcx, |v, _| v.banner().map(|banner| banner.words))
}

fn banner_labels(view: &Entity<AskView>, vcx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(vcx, |v, _| {
        v.banner()
            .map(|banner| banner.buttons.into_iter().map(|button| button.label).collect())
            .unwrap_or_default()
    })
}

fn banner_focus(view: &Entity<AskView>, vcx: &mut VisualTestContext) -> Option<usize> {
    let view = view.clone();
    vcx.update(|window, cx| view.read(cx).banner_focused(window))
}

fn composer_focused(view: &Entity<AskView>, vcx: &mut VisualTestContext) -> bool {
    let view = view.clone();
    vcx.update(|window, cx| view.read(cx).composer_focused(window, cx))
}

fn composer_text(view: &Entity<AskView>, vcx: &mut VisualTestContext) -> String {
    view.read_with(vcx, |v, cx| v.composer_text(cx))
}

fn picker_open(view: &Entity<AskView>, vcx: &mut VisualTestContext) -> bool {
    view.read_with(vcx, |v, _| v.picker_open())
}

fn highlighted(view: &Entity<AskView>, vcx: &mut VisualTestContext) -> Option<String> {
    view.read_with(vcx, |v, _| {
        let (rows, on) = v.picker_rows();
        on.and_then(|at| rows.get(at).map(|row| row.offer.id.clone()))
    })
}

fn broken_default(fake: &FakeAskBrain, health: Health, blocks: bool) {
    let mut ready = fake.ready.lock().unwrap();
    ready.ready = !blocks;
    ready.standing = Some(standing(health, blocks, fixes()));
}

fn no_key(fake: &FakeAskBrain) {
    let mut ready = fake.ready.lock().unwrap();
    ready.ready = false;
    ready.id = String::new();
    ready.name = String::new();
    ready.model = String::new();
    ready.standing = Some(standing(
        Health::NoKey,
        true,
        vec![
            Fix {
                label: words::get_a_gemini_key(),
                action: FixAction::OpenUrl {
                    url: "https://aistudio.google.com/apikey".into(),
                },
            },
            Fix {
                label: words::add_a_key(),
                action: FixAction::OpenSettings {
                    section: "ai:keys".into(),
                },
            },
        ],
    ));
}

fn one_open_chat(fake: &FakeAskBrain, stands: Standing) {
    *fake.conversations.lock().unwrap() = vec![chat("c1", 10, true, stands)];
    *fake.turns.lock().unwrap() = spoken();
}

fn card() -> Asking {
    Asking {
        id: "ask:1".into(),
        title: "Run shell command".into(),
        subject: "git status".into(),
        touches: "Reads repository state".into(),
        instead: None,
        lasting: None,
    }
}

/// The default cannot answer but the open conversation's model can: it sends. Then the other
/// way round: it does not.
#[gpui::test]
fn send_reads_the_open_conversations_standing_not_the_default(cx: &mut TestAppContext) {
    let (view, vcx, fake) = open(cx, |fake| {
        broken_default(fake, Health::KeyRemoved, true);
        one_open_chat(fake, works());
    });
    assert!(!view.read_with(vcx, |v, _| v.send_block()));
    compose(&view, vcx, "next question");
    press(vcx, "enter");
    assert_eq!(
        sent(&fake),
        [AskCall::FollowUp(fake.last_token(), "c1".into(), "next question".into())]
    );

    changes(
        &view,
        vcx,
        vec![turn_begin(&fake, "c1"), AskStreamEvent::Done(Finished::default())],
        false,
    );
    {
        let mut ready = fake.ready.lock().unwrap();
        ready.ready = true;
        ready.standing = Some(works());
    }
    *fake.conversations.lock().unwrap() =
        vec![chat("c1", 10, true, standing(Health::KeyRemoved, true, fixes()))];
    changes(&view, vcx, Vec::new(), true);
    assert!(view.read_with(vcx, |v, _| v.send_block()));
    compose(&view, vcx, "another question");
    press(vcx, "enter");
    assert_eq!(sent(&fake).len(), 1, "a removed key on the open conversation still sent");
    assert_eq!(composer_text(&view, vcx), "another question");
}

/// Only a removed key (or a service that cannot chat) blocks: a retired model still sends.
#[gpui::test]
fn a_removed_key_blocks_send_and_a_retired_model_does_not(cx: &mut TestAppContext) {
    let (view, vcx, fake) = open(cx, |fake| {
        one_open_chat(fake, standing(Health::Retired, false, fixes()));
    });
    assert_eq!(banner_words(&view, vcx).as_deref(), Some("Retired sentence"));
    compose(&view, vcx, "still there?");
    press(vcx, "enter");
    assert_eq!(
        sent(&fake),
        [AskCall::FollowUp(fake.last_token(), "c1".into(), "still there?".into())]
    );

    changes(
        &view,
        vcx,
        vec![turn_begin(&fake, "c1"), AskStreamEvent::Done(Finished::default())],
        false,
    );
    *fake.conversations.lock().unwrap() =
        vec![chat("c1", 10, true, standing(Health::KeyRemoved, true, fixes()))];
    changes(&view, vcx, Vec::new(), true);
    compose(&view, vcx, "and now?");
    press(vcx, "enter");
    assert_eq!(sent(&fake).len(), 1);
    assert_eq!(banner_words(&view, vcx).as_deref(), Some("KeyRemoved sentence"));
}

/// A message holding a key is held back: nothing sent, no turn, the text kept, and the banner
/// says why.
#[gpui::test]
fn a_key_in_the_composer_is_never_sent(cx: &mut TestAppContext) {
    let (view, vcx, fake) = open(cx, |_| {});
    let text = format!("here it is {}", google_key('x'));
    compose(&view, vcx, &text);
    press(vcx, "enter");
    assert!(sent(&fake).is_empty());
    assert!(view.read_with(vcx, |v, _| v.turns.is_empty()));
    assert_eq!(composer_text(&view, vcx), text);
    assert_eq!(banner_words(&view, vcx), Some(words::pasted_key(Service::Google)));
    assert_eq!(banner_labels(&view, vcx), ["Add this key", "Edit message"]);
}

/// Add this key checks the key; once it is saved the key alone leaves the composer and the
/// verdict shows for a while.
#[gpui::test]
fn add_this_key_takes_only_the_key_out_of_the_composer(cx: &mut TestAppContext) {
    let (view, vcx, fake) = open(cx, |fake| {
        *fake.key_check.lock().unwrap() = KeyCheck {
            service: Some(Service::Google),
            verdict: Verdict::Accepted,
            words: "Google accepted this key.".into(),
            saved: true,
            ..KeyCheck::default()
        };
    });
    let key = google_key('x');
    compose(&view, vcx, &format!("my key is {key}"));
    press(vcx, "enter");
    click(vcx, "ask-banner-btn-0");
    assert!(fake
        .calls()
        .contains(&AskCall::AddKey(key.clone(), Some(Service::Google), false)));
    assert_eq!(composer_text(&view, vcx), "my key is");
    assert_eq!(banner_words(&view, vcx).as_deref(), Some("Google accepted this key."));
    assert!(sent(&fake).is_empty());
    vcx.executor().advance_clock(Duration::from_secs(7));
    vcx.run_until_parked();
    assert_eq!(banner_words(&view, vcx), None);
}

/// Down moves past nothing it cannot pick, Enter switches to the row and closes the picker.
#[gpui::test]
fn picker_keys_move_pick_and_close(cx: &mut TestAppContext) {
    let (view, vcx, fake) = open(cx, |fake| {
        one_open_chat(fake, works());
        *fake.choices.lock().unwrap() = choices(vec![
            offer("m-a", "Model A", true),
            offer("m-b", "Model B", true),
            offer("m-c", "Model C", true),
        ]);
    });
    press(vcx, "ctrl-m");
    assert!(picker_open(&view, vcx));
    assert!(fake.calls().contains(&AskCall::Choices(Some("c1".into()))));
    assert_eq!(highlighted(&view, vcx).as_deref(), Some("m-a"), "the current model is on");
    press(vcx, "down");
    assert_eq!(highlighted(&view, vcx).as_deref(), Some("m-b"));
    press(vcx, "enter");
    assert!(fake
        .calls()
        .contains(&AskCall::Switch(Some("c1".into()), "google".into(), "m-b".into())));
    assert!(!picker_open(&view, vcx));
}

/// Escape in the picker closes it and leaves the answer arriving.
#[gpui::test]
fn picker_escape_does_not_stop_the_answer(cx: &mut TestAppContext) {
    let (view, vcx, fake) = open(cx, |fake| {
        one_open_chat(fake, works());
        *fake.choices.lock().unwrap() = three();
    });
    compose(&view, vcx, "a question");
    press(vcx, "enter");
    assert!(view.read_with(vcx, |v, _| v.streaming));
    press(vcx, "ctrl-m");
    assert!(picker_open(&view, vcx));
    press(vcx, "escape");
    assert!(!picker_open(&view, vcx));
    assert!(!fake
        .calls()
        .iter()
        .any(|call| matches!(call, AskCall::Stop | AskCall::StopTurn(_))));
    assert!(view.read_with(vcx, |v, _| v.streaming));
}

/// Enter is the picker's while it is open, even with a card up.
#[gpui::test]
fn picker_enter_does_not_answer_an_approval_card(cx: &mut TestAppContext) {
    let (view, vcx, fake) = open(cx, |fake| {
        one_open_chat(fake, works());
        *fake.choices.lock().unwrap() = three();
    });
    press(vcx, "ctrl-m");
    vcx.update(|_, cx| {
        view.update(cx, |v, _| {
            v.asking = Some(card());
            v.mark_approval_settled_for_test();
        })
    });
    press(vcx, "enter");
    assert!(fake
        .calls()
        .contains(&AskCall::Switch(Some("c1".into()), "google".into(), "m-a".into())));
    assert!(!fake
        .calls()
        .iter()
        .any(|call| matches!(call, AskCall::Decide(_, _))));
}

/// Closing the picker, by Escape or by Ctrl+M again, hands the keyboard back to the composer
/// with its words.
#[gpui::test]
fn picker_returns_focus_to_the_composer(cx: &mut TestAppContext) {
    let (view, vcx, _) = open(cx, |fake| {
        one_open_chat(fake, works());
        *fake.choices.lock().unwrap() = three();
    });
    compose(&view, vcx, "draft");
    press(vcx, "ctrl-m");
    assert!(!composer_focused(&view, vcx));
    press(vcx, "x");
    assert_eq!(composer_text(&view, vcx), "draft", "the open picker let a key reach the composer");
    press(vcx, "escape");
    assert!(composer_focused(&view, vcx));
    assert_eq!(composer_text(&view, vcx), "draft");
    press(vcx, "ctrl-m");
    press(vcx, "ctrl-m");
    assert!(!picker_open(&view, vcx));
    assert!(composer_focused(&view, vcx));
}

/// Fix opens its conversation and puts the keyboard on the banner's first button, which fixes
/// that conversation alone.
#[gpui::test]
fn fix_opens_the_row_and_focuses_the_banner(cx: &mut TestAppContext) {
    let (view, vcx, fake) = open(cx, |fake| {
        *fake.conversations.lock().unwrap() = vec![
            chat("c1", 10, true, works()),
            chat("c2", 20, false, standing(Health::Retired, false, fixes())),
        ];
    });
    click(vcx, "ask-fix-c2");
    assert!(fake.calls().contains(&AskCall::Resume("c2".into())));
    assert_eq!(view.read_with(vcx, |v, _| v.conversation_id()).as_deref(), Some("c2"));
    assert_eq!(banner_focus(&view, vcx), Some(0));
    click(vcx, "ask-banner-btn-0");
    assert!(fake
        .calls()
        .contains(&AskCall::Fix("c2".into(), "google".into(), "m-b".into())));
    assert!(!fake
        .calls()
        .iter()
        .any(|call| matches!(call, AskCall::Switch(..))));
    assert!(composer_focused(&view, vcx));
}

/// A banner whose button has the keyboard going away gives the keyboard to the composer.
#[gpui::test]
fn a_banner_button_hands_focus_back_when_it_goes(cx: &mut TestAppContext) {
    let (view, vcx, fake) = open(cx, |fake| {
        *fake.conversations.lock().unwrap() = vec![
            chat("c1", 10, true, works()),
            chat("c2", 20, false, standing(Health::Retired, false, fixes())),
        ];
    });
    click(vcx, "ask-fix-c2");
    assert_eq!(banner_focus(&view, vcx), Some(0));
    *fake.conversations.lock().unwrap() = vec![
        chat("c1", 10, false, works()),
        chat("c2", 20, true, works()),
    ];
    changes(&view, vcx, Vec::new(), true);
    assert_eq!(banner_words(&view, vcx), None);
    assert!(composer_focused(&view, vcx));
}

/// Opening a conversation whose model was retired shows its banner and leaves the keyboard in
/// the composer.
#[gpui::test]
fn opening_a_broken_chat_keeps_focus_in_the_composer(cx: &mut TestAppContext) {
    let (view, vcx, _) = open(cx, |fake| {
        *fake.conversations.lock().unwrap() = vec![
            chat("c1", 10, true, works()),
            chat("c2", 20, false, standing(Health::Retired, false, fixes())),
        ];
    });
    vcx.update(|window, cx| {
        view.update(cx, |v, cx| v.apply_intent(AskOpen::Conversations, window, cx))
    });
    press(vcx, "down");
    press(vcx, "down");
    press(vcx, "enter");
    assert_eq!(view.read_with(vcx, |v, _| v.conversation_id()).as_deref(), Some("c2"));
    assert_eq!(banner_words(&view, vcx).as_deref(), Some("Retired sentence"));
    assert_eq!(banner_focus(&view, vcx), None);
    assert!(composer_focused(&view, vcx));
}

/// The trouble line steps aside only for a standing the failed turn taught.
#[gpui::test]
fn the_error_banner_hides_only_for_a_fact_this_turn_taught(cx: &mut TestAppContext) {
    let (view, vcx, fake) = open(cx, |fake| one_open_chat(fake, works()));
    compose(&view, vcx, "a question");
    press(vcx, "enter");
    let mut taught = standing(Health::DailyLimit, false, fixes());
    taught.learned_at = Some(now() + 5);
    *fake.conversations.lock().unwrap() = vec![chat("c1", 10, true, taught)];
    changes(
        &view,
        vcx,
        vec![
            turn_begin(&fake, "c1"),
            AskStreamEvent::Failed("Too many requests".into()),
        ],
        false,
    );
    assert_eq!(banner_words(&view, vcx).as_deref(), Some("DailyLimit sentence"));
    assert!(vcx.debug_bounds("ask-error-banner").is_none());

    let mut old = standing(Health::DailyLimit, false, fixes());
    old.learned_at = Some(1);
    *fake.conversations.lock().unwrap() = vec![chat("c1", 10, true, old)];
    changes(&view, vcx, Vec::new(), true);
    assert!(vcx.debug_bounds("ask-error-banner").is_some());
}

/// The rail's foot says what this month cost and opens Settings at Spending.
#[gpui::test]
fn the_rail_foot_opens_spending(cx: &mut TestAppContext) {
    let (_view, vcx, fake) = open(cx, |fake| {
        *fake.spending.lock().unwrap() = Spending {
            rail_foot: "This month: about 42¢".into(),
            ..Spending::default()
        };
    });
    click(vcx, "ask-rail-foot");
    assert!(fake
        .calls()
        .contains(&AskCall::OpenSettings(Some("ai:spending".into()))));
}

/// While an answer arrives the chip says to wait, and the picker switches nothing.
#[gpui::test]
fn switching_mid_turn_says_to_wait(cx: &mut TestAppContext) {
    let (view, vcx, fake) = open(cx, |fake| {
        one_open_chat(fake, works());
        *fake.choices.lock().unwrap() = three();
    });
    compose(&view, vcx, "a question");
    press(vcx, "enter");
    pressed_down(vcx, "ask-whom-chip");
    assert!(picker_open(&view, vcx));
    assert_eq!(view.read_with(vcx, |v, _| v.composer_says()), words::wait_to_switch());
    press(vcx, "enter");
    assert!(!fake
        .calls()
        .iter()
        .any(|call| matches!(call, AskCall::Switch(..))));
}

/// With no key the hero says how to start, with Get a Gemini key first and Add a key opening
/// Settings at the keys, and no banner beside it; a key sent alone is offered to be added.
#[gpui::test]
fn a_first_timer_without_a_key_sees_how_to_start_and_a_pasted_key_offers_add(
    cx: &mut TestAppContext,
) {
    let (view, vcx, fake) = open(cx, no_key);
    let hero = view.read_with(vcx, |v, _| v.setup_hero()).expect("the setup hero");
    assert_eq!(hero.words, "NoKey sentence");
    let labels: Vec<String> = hero.buttons.into_iter().map(|button| button.label).collect();
    assert_eq!(labels, [words::get_a_gemini_key(), words::add_a_key()]);
    assert_eq!(banner_words(&view, vcx), None);
    assert!(vcx.debug_bounds("ask-banner").is_none());
    click(vcx, "ask-hero-btn-1");
    assert!(fake.calls().contains(&AskCall::OpenSettings(Some("ai:keys".into()))));
    let key = google_key('x');
    compose(&view, vcx, &key);
    press(vcx, "enter");
    assert_eq!(banner_words(&view, vcx), Some(words::pasted_key_offer(Service::Google)));
    assert_eq!(banner_labels(&view, vcx), ["Add this key", "Edit message"]);
    assert!(sent(&fake).is_empty());
}

/// Past ten rows the picker searches: typing narrows it and Enter picks what is left.
#[gpui::test]
fn picker_search_filters_as_you_type(cx: &mut TestAppContext) {
    let (view, vcx, fake) = open(cx, |fake| {
        let mut offers: Vec<ModelOffer> = (0..10)
            .map(|at| offer(&format!("m-{at}"), &format!("Model {at}"), true))
            .collect();
        offers.push(offer("neon-flash", "Neon Flash", true));
        *fake.choices.lock().unwrap() = choices(offers);
    });
    press(vcx, "ctrl-m");
    assert!(view.read_with(vcx, |v, _| v.picker_searches()));
    assert_eq!(view.read_with(vcx, |v, _| v.picker_rows().0.len()), 11);
    vcx.simulate_input("neon");
    vcx.run_until_parked();
    drawn(vcx);
    assert_eq!(view.read_with(vcx, |v, _| v.picker_rows().0.len()), 1);
    press(vcx, "enter");
    assert!(fake
        .calls()
        .contains(&AskCall::Switch(None, "google".into(), "neon-flash".into())));
}

/// Pressing the chip opens the picker and pressing it again closes it, each on the press.
#[gpui::test]
fn pressing_the_chip_while_open_closes_it(cx: &mut TestAppContext) {
    let (view, vcx, _) = open(cx, |fake| *fake.choices.lock().unwrap() = three());
    let at = vcx.debug_bounds("ask-whom-chip").expect("the chip").center();
    vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    drawn(vcx);
    assert!(picker_open(&view, vcx), "a press opens it");
    vcx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    drawn(vcx);
    vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    drawn(vcx);
    assert!(!picker_open(&view, vcx), "a second press closes it");
    vcx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    assert!(!picker_open(&view, vcx));
    assert!(composer_focused(&view, vcx));
}

/// A 404 on a retired model shows the retired banner alone.
#[gpui::test]
fn a_404_on_a_retired_model_shows_one_banner(cx: &mut TestAppContext) {
    let (view, vcx, fake) = open(cx, |fake| {
        one_open_chat(fake, standing(Health::Retired, false, fixes()))
    });
    compose(&view, vcx, "a question");
    press(vcx, "enter");
    let mut retired = standing(Health::Retired, false, fixes());
    retired.learned_at = Some(now() + 5);
    *fake.conversations.lock().unwrap() = vec![chat("c1", 10, true, retired)];
    changes(
        &view,
        vcx,
        vec![
            turn_begin(&fake, "c1"),
            AskStreamEvent::Failed("404 model not found".into()),
        ],
        false,
    );
    assert!(vcx.debug_bounds("ask-banner").is_some());
    assert!(vcx.debug_bounds("ask-error-banner").is_none());
}

/// The rail's foot is read again when an answer ends.
#[gpui::test]
fn the_rail_foot_moves_after_an_answer(cx: &mut TestAppContext) {
    let (view, vcx, fake) = open(cx, |fake| {
        one_open_chat(fake, works());
        *fake.spending.lock().unwrap() = Spending {
            rail_foot: "This month: about 1¢".into(),
            ..Spending::default()
        };
    });
    compose(&view, vcx, "a question");
    press(vcx, "enter");
    fake.spending.lock().unwrap().rail_foot = "This month: about 2¢".into();
    changes(
        &view,
        vcx,
        vec![turn_begin(&fake, "c1"), AskStreamEvent::Done(Finished::default())],
        false,
    );
    assert_eq!(
        view.read_with(vcx, |v, _| v.spending.rail_foot.clone()),
        "This month: about 2¢"
    );
}

fn launcher_brain(fake_ask: impl FnOnce(&FakeAskBrain)) -> Arc<FakeBrain> {
    let brain = Arc::new(FakeBrain::new());
    brain.set_ai(Ok(Asker {
        ready: true,
        id: "openai".into(),
        name: "OpenAI".into(),
        model: "gpt-5.2".into(),
        ..Asker::default()
    }));
    fake_ask(&brain.fake_ask());
    brain
}

/// The launcher's answer stays plain: no health banner however the model stands.
#[gpui::test]
fn the_launcher_answer_draws_no_health_banner(cx: &mut TestAppContext) {
    let brain = launcher_brain(|ask| {
        broken_default(ask, Health::Retired, false);
        *ask.conversations.lock().unwrap() =
            vec![chat("c7", 0, true, standing(Health::Retired, false, fixes()))];
    });
    let mut launcher = open_over(cx, brain);
    launcher.typed("what is rust");
    launcher.pressed("tab");
    launcher.brain.fake_ask().bus.publish::<AiSaid>("Rust.".into());
    launcher.cx.run_until_parked();
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(launcher.cx.debug_bounds("ask-embedded-transcript").is_some());
    assert!(launcher.cx.debug_bounds("ask-banner").is_none());
    let banner = launcher.view.read_with(launcher.cx, |view, cx| {
        view.answer_view().and_then(|answer| answer.read(cx).banner())
    });
    assert_eq!(banner, None);
}

/// While Add this key checks, the banner says so, longer after a while, and a second press does
/// nothing.
#[gpui::test]
fn add_this_key_waits_with_words_and_ignores_a_second_press(cx: &mut TestAppContext) {
    let (gate, held) = async_channel::bounded::<()>(1);
    let (view, vcx, fake) = open(cx, |fake| {
        *fake.key_check_held.lock().unwrap() = Some(held);
    });
    compose(&view, vcx, &google_key('x'));
    press(vcx, "enter");
    click(vcx, "ask-banner-btn-0");
    assert_eq!(banner_words(&view, vcx), Some(words::checking(Service::Google)));
    assert_eq!(banner_labels(&view, vcx)[0], "Checking\u{2026}");
    click(vcx, "ask-banner-btn-0");
    let checks = fake
        .calls()
        .iter()
        .filter(|call| matches!(call, AskCall::AddKey(..)))
        .count();
    assert_eq!(checks, 1);
    vcx.executor().advance_clock(Duration::from_secs(5));
    vcx.run_until_parked();
    assert_eq!(banner_words(&view, vcx), Some(words::checking_long(Service::Google)));
    let _ = gate.try_send(());
    vcx.run_until_parked();
}

/// Two keys in one message: held back, Add these keys checks each, the banner says a line per
/// key, and a key that was saved leaves the composer.
#[gpui::test]
fn two_keys_in_a_message_offer_to_add_each(cx: &mut TestAppContext) {
    let second_words =
        "Google accepted this key. To use it instead of your key ending x7Qa, add it on its own.";
    let (view, vcx, fake) = open(cx, |fake| {
        *fake.key_checks.lock().unwrap() = vec![
            KeyCheck {
                service: Some(Service::Google),
                verdict: Verdict::Accepted,
                words: "Google accepted this key.".into(),
                saved: true,
                ..KeyCheck::default()
            },
            KeyCheck {
                service: Some(Service::Google),
                verdict: Verdict::Accepted,
                words: second_words.into(),
                saved: false,
                ..KeyCheck::default()
            },
        ];
    });
    let (first, second) = (google_key('x'), google_key('y'));
    compose(&view, vcx, &format!("{first} and {second}"));
    press(vcx, "enter");
    assert!(sent(&fake).is_empty());
    assert_eq!(banner_words(&view, vcx), Some(words::pasted_keys()));
    assert_eq!(banner_labels(&view, vcx), ["Add these keys", "Edit message"]);
    click(vcx, "ask-banner-btn-0");
    assert!(fake.calls().contains(&AskCall::AddKeys(format!("{first}\n{second}"))));
    assert_eq!(
        banner_words(&view, vcx),
        Some(format!("Google accepted this key.\n{second_words}"))
    );
    assert_eq!(composer_text(&view, vcx), format!("and {second}"));
    assert!(sent(&fake).is_empty());
}

/// A key asked from the launcher, first or as a follow-up, is never sent, and the launcher says
/// why.
#[gpui::test]
fn a_key_from_the_launcher_is_never_sent(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, launcher_brain(|_| {}));
    let key = google_key('x');
    launcher.typed(&key);
    launcher.pressed("tab");
    let calls = launcher.brain.fake_ask().calls();
    assert!(!calls.iter().any(|call| matches!(call, AskCall::Ask(..) | AskCall::FollowUp(..))));
    let error = launcher.view.read_with(launcher.cx, |view, cx| {
        view.answer_view().and_then(|answer| answer.read(cx).error.clone())
    });
    assert_eq!(error, Some(words::pasted_key(Service::Google)));

    launcher.typed(&format!("again {key}"));
    launcher.pressed("enter");
    let calls = launcher.brain.fake_ask().calls();
    assert!(!calls.iter().any(|call| matches!(call, AskCall::Ask(..) | AskCall::FollowUp(..))));
    let status = launcher
        .view
        .read_with(launcher.cx, |view, _| view.status().to_string());
    assert_eq!(status, words::pasted_key(Service::Google));
}

/// With no conversation open the banner speaks of the default, and its button sets it.
#[gpui::test]
fn the_default_banner_sets_the_default(cx: &mut TestAppContext) {
    let (view, vcx, fake) = open(cx, |fake| {
        let mut ready = fake.ready.lock().unwrap();
        ready.standing = Some(standing(
            Health::Retired,
            false,
            vec![Fix {
                label: "Use Model B for new chats".into(),
                action: FixAction::SetDefault {
                    provider: "google".into(),
                    model: "m-b".into(),
                },
            }],
        ));
    });
    assert_eq!(banner_words(&view, vcx).as_deref(), Some("Retired sentence"));
    click(vcx, "ask-banner-btn-0");
    assert!(fake
        .calls()
        .contains(&AskCall::SetDefault("google".into(), "m-b".into())));
    assert!(!fake
        .calls()
        .iter()
        .any(|call| matches!(call, AskCall::Switch(..) | AskCall::Fix(..))));
}

/// Edit message takes the banner away and gives the composer back, its words untouched and the
/// key selected.
#[gpui::test]
fn edit_message_keeps_the_text_and_focuses_the_composer(cx: &mut TestAppContext) {
    let (view, vcx, _) = open(cx, |_| {});
    let key = google_key('x');
    let text = format!("use {key}");
    compose(&view, vcx, &text);
    press(vcx, "enter");
    click(vcx, "ask-banner-btn-1");
    assert_eq!(banner_words(&view, vcx), None);
    assert_eq!(composer_text(&view, vcx), text);
    assert!(composer_focused(&view, vcx));
    let selected = view.read_with(vcx, |v, cx| v.composer_selection(cx));
    assert_eq!(selected, 4..4 + key.len(), "the key is selected");
}

/// The arrows pass over a model its key cannot use.
#[gpui::test]
fn picker_arrows_skip_unpickable_rows(cx: &mut TestAppContext) {
    let (view, vcx, _) = open(cx, |fake| *fake.choices.lock().unwrap() = three());
    press(vcx, "ctrl-m");
    assert_eq!(highlighted(&view, vcx).as_deref(), Some("m-a"));
    press(vcx, "down");
    assert_eq!(highlighted(&view, vcx).as_deref(), Some("m-c"));
    press(vcx, "up");
    assert_eq!(highlighted(&view, vcx).as_deref(), Some("m-a"));
}

/// Ctrl+Enter on a row the rail's keys are on opens it at its banner.
#[gpui::test]
fn ctrl_enter_on_a_highlighted_row_opens_its_banner(cx: &mut TestAppContext) {
    let (view, vcx, fake) = open(cx, |fake| {
        *fake.conversations.lock().unwrap() = vec![
            chat("c1", 10, true, works()),
            chat("c2", 20, false, standing(Health::Retired, false, fixes())),
        ];
    });
    vcx.update(|window, cx| {
        view.update(cx, |v, cx| v.apply_intent(AskOpen::Conversations, window, cx))
    });
    press(vcx, "down");
    press(vcx, "down");
    press(vcx, "ctrl-enter");
    assert!(fake.calls().contains(&AskCall::Resume("c2".into())));
    assert_eq!(banner_focus(&view, vcx), Some(0));
}

/// A card arriving closes the picker and hands the keyboard back to the composer.
#[gpui::test]
fn an_approval_card_closes_the_picker(cx: &mut TestAppContext) {
    let (view, vcx, _) = open(cx, |fake| *fake.choices.lock().unwrap() = three());
    press(vcx, "ctrl-m");
    assert!(picker_open(&view, vcx));
    changes(&view, vcx, vec![AskStreamEvent::Asking(Some(card()))], false);
    assert!(!picker_open(&view, vcx));
    assert!(composer_focused(&view, vcx));
    press(vcx, "ctrl-m");
    assert!(!picker_open(&view, vcx), "the picker does not open over a card");
}

fn blocked_chat(fake: &FakeAskBrain) {
    one_open_chat(fake, standing(Health::KeyRemoved, true, fixes()));
}

/// A letter typed on a banner button is typed into the composer.
#[gpui::test]
fn a_letter_on_a_banner_button_is_typed_into_the_composer(cx: &mut TestAppContext) {
    let (view, vcx, _) = open(cx, blocked_chat);
    assert_eq!(banner_focus(&view, vcx), Some(0));
    press(vcx, "h");
    assert_eq!(composer_text(&view, vcx), "h");
    assert!(composer_focused(&view, vcx));
}

/// Ctrl+V on a banner button pastes into the composer, which takes the keyboard; so does
/// Shift+Insert.
#[gpui::test]
fn a_paste_on_a_banner_button_lands_in_the_composer(cx: &mut TestAppContext) {
    let (view, vcx, fake) = open(cx, blocked_chat);
    assert_eq!(banner_focus(&view, vcx), Some(0));
    vcx.update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string("pasted words".into())));
    press(vcx, "ctrl-v");
    assert_eq!(composer_text(&view, vcx), "pasted words");
    assert!(composer_focused(&view, vcx));
    press(vcx, "enter");
    assert!(sent(&fake).is_empty());
    assert_eq!(banner_focus(&view, vcx), Some(0));
    press(vcx, "shift-insert");
    assert_eq!(composer_text(&view, vcx), "pasted wordspasted words");
    assert!(composer_focused(&view, vcx));
}

/// Enter on a chat that cannot send puts the keyboard on the banner's first button.
#[gpui::test]
fn enter_on_a_blocked_chat_moves_to_the_banner(cx: &mut TestAppContext) {
    let (view, vcx, fake) = open(cx, blocked_chat);
    compose(&view, vcx, "still there?");
    assert!(composer_focused(&view, vcx));
    press(vcx, "enter");
    assert!(sent(&fake).is_empty());
    assert_eq!(banner_focus(&view, vcx), Some(0));
}

/// The picker opened from a banner about the default sets the default, and says so.
#[gpui::test]
fn the_picker_from_a_default_banner_sets_the_default(cx: &mut TestAppContext) {
    let (view, vcx, fake) = open(cx, |fake| {
        let mut follows = chat("c1", 10, true, works());
        if let Some(who) = follows.who.as_mut() {
            who.follows_default = true;
        }
        *fake.conversations.lock().unwrap() = vec![follows];
        *fake.turns.lock().unwrap() = spoken();
        *fake.choices.lock().unwrap() = three();
        fake.ready.lock().unwrap().standing = Some(standing(Health::Retired, false, fixes()));
    });
    assert_eq!(banner_words(&view, vcx).as_deref(), Some("Retired sentence"));
    click(vcx, "ask-banner-btn-1");
    assert!(picker_open(&view, vcx));
    assert!(fake.calls().contains(&AskCall::Choices(None)));
    assert_eq!(
        view.read_with(vcx, |v, _| v.picker_footer()),
        Some(words::footer_new_chat())
    );
    press(vcx, "enter");
    assert!(fake
        .calls()
        .contains(&AskCall::Switch(None, "google".into(), "m-a".into())));
}

/// While Add this key checks, Stop checking ends the check and leaves the key to add again.
#[gpui::test]
fn stop_checking_ends_the_check_and_keeps_the_key(cx: &mut TestAppContext) {
    let (gate, held) = async_channel::bounded::<()>(1);
    let (view, vcx, fake) = open(cx, |fake| {
        *fake.key_check_held.lock().unwrap() = Some(held);
        *fake.key_check.lock().unwrap() = KeyCheck {
            service: Some(Service::Google),
            verdict: Verdict::Accepted,
            words: "Google accepted this key.".into(),
            saved: true,
            ..KeyCheck::default()
        };
    });
    let key = google_key('x');
    compose(&view, vcx, &key);
    press(vcx, "enter");
    click(vcx, "ask-banner-btn-0");
    assert_eq!(
        banner_labels(&view, vcx),
        ["Checking\u{2026}", "Stop checking", "Edit message"]
    );
    click(vcx, "ask-banner-btn-1");
    assert!(fake.calls().contains(&AskCall::CancelKeyCheck));
    assert_eq!(banner_labels(&view, vcx), ["Add this key", "Edit message"]);
    let _ = gate.try_send(());
    vcx.run_until_parked();
    assert_eq!(banner_labels(&view, vcx), ["Add this key", "Edit message"]);
    assert_eq!(composer_text(&view, vcx), key);
}

/// Without a search field, letters jump to the first model they start, and the typed start is
/// forgotten after a second.
#[gpui::test]
fn picker_letters_jump_to_a_model(cx: &mut TestAppContext) {
    let (view, vcx, _) = open(cx, |fake| {
        *fake.choices.lock().unwrap() = choices(vec![
            offer("m-a", "Alpha", true),
            offer("m-b", "Beta", true),
            offer("m-c", "Bravo", true),
        ]);
    });
    press(vcx, "ctrl-m");
    assert_eq!(highlighted(&view, vcx).as_deref(), Some("m-a"));
    press(vcx, "b");
    assert_eq!(highlighted(&view, vcx).as_deref(), Some("m-b"));
    press(vcx, "r");
    assert_eq!(highlighted(&view, vcx).as_deref(), Some("m-c"));
    vcx.executor().advance_clock(Duration::from_millis(1100));
    vcx.run_until_parked();
    press(vcx, "a");
    assert_eq!(highlighted(&view, vcx).as_deref(), Some("m-a"));
}

/// Tab walks the picker's search, its list and its footer link, and round again.
#[gpui::test]
fn tab_walks_the_picker(cx: &mut TestAppContext) {
    let (view, vcx, fake) = open(cx, |fake| {
        let offers: Vec<ModelOffer> = (0..11)
            .map(|at| offer(&format!("m-{at}"), &format!("Model {at}"), true))
            .collect();
        *fake.choices.lock().unwrap() = choices(offers);
    });
    press(vcx, "ctrl-m");
    let stop = |view: &Entity<AskView>, vcx: &mut VisualTestContext| {
        let view = view.clone();
        vcx.update(|window, cx| view.read(cx).picker_stop(window))
    };
    assert_eq!(stop(&view, vcx), Some("search"));
    press(vcx, "tab");
    assert_eq!(stop(&view, vcx), Some("list"));
    press(vcx, "tab");
    assert_eq!(stop(&view, vcx), Some("manage"));
    press(vcx, "tab");
    assert_eq!(stop(&view, vcx), Some("search"));
    press(vcx, "shift-tab");
    assert_eq!(stop(&view, vcx), Some("manage"));
    press(vcx, "enter");
    assert!(fake.calls().contains(&AskCall::OpenSettings(Some("ai:keys".into()))));
    assert!(!picker_open(&view, vcx));
}

/// Resting on the rail's Fix shows what it does and its keys.
#[gpui::test]
fn the_rail_fix_says_its_keys(cx: &mut TestAppContext) {
    let (_view, vcx, _) = open(cx, |fake| {
        *fake.conversations.lock().unwrap() = vec![
            chat("c1", 10, true, works()),
            chat("c2", 20, false, standing(Health::Retired, false, fixes())),
        ];
    });
    let at = vcx.debug_bounds("ask-fix-c2").expect("the Fix").center();
    vcx.simulate_mouse_move(at, None, Modifiers::none());
    vcx.run_until_parked();
    drawn(vcx);
    vcx.executor().advance_clock(Duration::from_millis(400));
    vcx.run_until_parked();
    drawn(vcx);
    assert!(vcx.debug_bounds("ask-fix-tip").is_some());
}

/// The capsule says where an answer comes from only off a key, and the tally gives speed only
/// for a model on this machine.
#[gpui::test]
fn place_and_speed_show_only_for_a_local_model(cx: &mut TestAppContext) {
    let (view, vcx, fake) = open(cx, |fake| one_open_chat(fake, works()));
    let spent = flashrail_core::ai::chat::Spent {
        input: 900,
        output: 340,
        rate: Some(72.0),
        answers: 1,
        ..Default::default()
    };
    vcx.update(|_, cx| view.update(cx, |v, _| v.spent = spent));
    assert_eq!(view.read_with(vcx, |v, _| v.place()), "");
    assert!(!view.read_with(vcx, |v, _| v.tally()).iter().any(|part| part.contains("tok/s")));
    assert!(!view
        .read_with(vcx, |v, _| v.tally_card())
        .contains(&words::speed(72.0)));

    let mut local = chat("c1", 10, true, works());
    if let Some(who) = local.who.as_mut() {
        who.place = "on this PC".into();
        who.local = true;
    }
    *fake.conversations.lock().unwrap() = vec![local];
    changes(&view, vcx, Vec::new(), true);
    assert_eq!(view.read_with(vcx, |v, _| v.place()), "on this PC");
    assert!(view.read_with(vcx, |v, _| v.tally()).contains(&"72 tok/s".to_string()));
    assert!(view
        .read_with(vcx, |v, _| v.tally_card())
        .contains(&words::speed(72.0)));
}

/// The trouble line steps aside only for the failed turn's own error: a later one shows.
#[gpui::test]
fn a_later_error_shows_beside_a_taught_banner(cx: &mut TestAppContext) {
    let (view, vcx, fake) = open(cx, |fake| one_open_chat(fake, works()));
    compose(&view, vcx, "a question");
    press(vcx, "enter");
    let mut taught = standing(
        Health::NoCredit,
        false,
        vec![Fix {
            label: "Add credit".into(),
            action: FixAction::OpenUrl {
                url: "https://example.com/billing".into(),
            },
        }],
    );
    taught.learned_at = Some(now() + 5);
    *fake.conversations.lock().unwrap() = vec![chat("c1", 10, true, taught)];
    changes(
        &view,
        vcx,
        vec![
            turn_begin(&fake, "c1"),
            AskStreamEvent::Failed("Out of credit".into()),
        ],
        false,
    );
    assert!(vcx.debug_bounds("ask-error-banner").is_none());
    *fake.open_url_result.lock().unwrap() = Err("The link did not open".into());
    click(vcx, "ask-banner-btn-0");
    assert!(vcx.debug_bounds("ask-error-banner").is_some());
}

/// The picker scrolls the row it opens on into view.
#[gpui::test]
fn the_picker_opens_on_its_row_in_view(cx: &mut TestAppContext) {
    let (view, vcx, _) = open(cx, |fake| {
        let mut current = chat("c1", 10, true, works());
        if let Some(who) = current.who.as_mut() {
            who.model = "m-29".into();
        }
        *fake.conversations.lock().unwrap() = vec![current];
        *fake.turns.lock().unwrap() = spoken();
        let offers: Vec<ModelOffer> = (0..30)
            .map(|at| offer(&format!("m-{at}"), &format!("Model {at}"), true))
            .collect();
        *fake.choices.lock().unwrap() = choices(offers);
    });
    press(vcx, "ctrl-m");
    drawn(vcx);
    assert_eq!(highlighted(&view, vcx).as_deref(), Some("m-29"));
    let card = vcx.debug_bounds("ask-picker").expect("the picker");
    let row = vcx.debug_bounds("ask-picker-row-29").expect("the row");
    assert!(
        row.bottom() <= card.bottom() && row.top() >= card.top(),
        "the row it opened on is out of view: {row:?} in {card:?}"
    );
}

/// The picker's choices are read again when an answer ends.
#[gpui::test]
fn the_picker_reads_its_choices_again_at_turn_end(cx: &mut TestAppContext) {
    let (view, vcx, fake) = open(cx, |fake| {
        one_open_chat(fake, works());
        *fake.choices.lock().unwrap() = three();
    });
    compose(&view, vcx, "a question");
    press(vcx, "enter");
    press(vcx, "ctrl-m");
    let asked = |fake: &FakeAskBrain| {
        fake.calls()
            .iter()
            .filter(|call| matches!(call, AskCall::Choices(_)))
            .count()
    };
    let before = asked(&fake);
    changes(
        &view,
        vcx,
        vec![turn_begin(&fake, "c1"), AskStreamEvent::Done(Finished::default())],
        false,
    );
    assert!(asked(&fake) > before);
}

/// A key asked as a launcher follow-up is said once, on the status line, not on the answer's
/// trouble line too.
#[gpui::test]
fn a_refused_launcher_follow_up_is_said_once(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, launcher_brain(|_| {}));
    launcher.typed("what is rust");
    launcher.pressed("tab");
    launcher.brain.fake_ask().bus.publish::<AiSaid>("Rust.".into());
    launcher
        .brain
        .fake_ask()
        .bus
        .publish::<AiDone>(Finished::default());
    launcher.cx.run_until_parked();
    launcher.typed(&format!("my key {}", google_key('x')));
    launcher.pressed("enter");
    let status = launcher
        .view
        .read_with(launcher.cx, |view, _| view.status().to_string());
    assert_eq!(status, words::pasted_key(Service::Google));
    let error = launcher.view.read_with(launcher.cx, |view, cx| {
        view.answer_view().and_then(|answer| answer.read(cx).error.clone())
    });
    assert_eq!(error, None);
}

fn effort_band(shown: Option<Effort>, usual: Option<Effort>) -> EffortBand {
    let levels = [
        Effort::Low,
        Effort::Medium,
        Effort::High,
        Effort::ExtraHigh,
        Effort::Max,
    ]
    .into_iter()
    .map(|effort| EffortLevel {
        effort,
        word: words::effort_word(effort),
        meaning: if usual == Some(effort) {
            format!("{}{}", words::usual_prefix(), words::effort_meaning(effort))
        } else {
            words::effort_meaning(effort)
        },
    })
    .collect();
    EffortBand {
        levels,
        shown,
        usual,
        cost: "On the free plan, more thinking only takes longer.".into(),
        none_chosen: words::effort_none_chosen("Google"),
    }
}

fn two_exchanges() -> Vec<Turn> {
    vec![
        Turn {
            role: "user".into(),
            text: "first question".into(),
            attachments: vec![Attached {
                name: "big.png".into(),
                kind: "image".into(),
                body: String::new(),
                bytes: 5_000_000,
            }],
            parts: Vec::new(),
        },
        Turn {
            role: "assistant".into(),
            text: "first answer".into(),
            attachments: Vec::new(),
            parts: Vec::new(),
        },
        Turn {
            role: "user".into(),
            text: "second question".into(),
            attachments: Vec::new(),
            parts: Vec::new(),
        },
        Turn {
            role: "assistant".into(),
            text: "second answer".into(),
            attachments: Vec::new(),
            parts: Vec::new(),
        },
    ]
}

fn hover(vcx: &mut VisualTestContext, selector: &'static str) {
    let at = vcx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is not drawn"))
        .center();
    vcx.simulate_mouse_move(at, None, Modifiers::none());
    vcx.run_until_parked();
    drawn(vcx);
}

/// The composer chip carries no outline, formats `{model} · {effort}`, keeps the effort word
/// whole while the model name shrinks first, and opens the picker on Enter or Space when focused.
#[gpui::test]
fn chip_shows_effort_without_outline_and_shortens_name_first(cx: &mut TestAppContext) {
    let style = chip_style();
    assert!(!style.has_outline, "composer chip must not draw an outline");
    assert!(!style.has_border, "composer chip must not draw a border");
    assert!(style.hover_fill && style.focus_fill);

    let (view, vcx, _) = open(cx, |fake| {
        let mut c = chat("c1", 10, true, works());
        if let Some(w) = c.who.as_mut() {
            w.model_name = "Very Long Model Name For Truncation Check Preview".into();
            w.effort = "Extra high".into();
        }
        *fake.conversations.lock().unwrap() = vec![c];
        *fake.turns.lock().unwrap() = spoken();
        *fake.choices.lock().unwrap() = three();
    });

    assert_eq!(
        view.read_with(vcx, |v, _| v.whom()),
        "Very Long Model Name For Truncation Check Preview \u{b7} Extra high"
    );
    let chip_bounds = vcx.debug_bounds("ask-whom-chip").expect("chip drawn");
    let model_bounds = vcx.debug_bounds("ask-whom-model").expect("model span drawn");
    let effort_bounds = vcx.debug_bounds("ask-whom-effort").expect("effort span drawn");
    assert!(
        effort_bounds.right() <= chip_bounds.right(),
        "effort span must fit inside chip: {effort_bounds:?} in {chip_bounds:?}"
    );
    assert!(
        model_bounds.right() <= effort_bounds.left(),
        "model span sits before effort span"
    );

    vcx.update(|window, cx| view.update(cx, |v, cx| v.focus_chip(window, cx)));
    vcx.run_until_parked();
    press(vcx, "enter");
    assert!(picker_open(&view, vcx), "Enter on focused chip opens picker");
    press(vcx, "escape");
    assert!(!picker_open(&view, vcx));

    vcx.update(|window, cx| view.update(cx, |v, cx| v.focus_chip(window, cx)));
    vcx.run_until_parked();
    press(vcx, "space");
    assert!(picker_open(&view, vcx), "Space on focused chip opens picker");
}

/// The effort band renders only when the model offers levels, clicks choose without closing,
/// and mid-turn effort changes show "Applies from your next message." while model picks wait.
#[gpui::test]
fn effort_band_shows_only_with_levels_and_keeps_picker_open_on_click(cx: &mut TestAppContext) {
    let (view, vcx, fake) = open(cx, |fake| {
        one_open_chat(fake, works());
        *fake.choices.lock().unwrap() = three();
    });
    press(vcx, "ctrl-m");
    assert!(
        vcx.debug_bounds("ask-effort-band").is_none(),
        "no band when model offers no levels"
    );
    press(vcx, "escape");

    fake.choices.lock().unwrap().effort = Some(effort_band(Some(Effort::Medium), Some(Effort::Medium)));
    press(vcx, "ctrl-m");
    assert!(vcx.debug_bounds("ask-effort-band").is_some(), "band is drawn");
    assert_eq!(
        view.read_with(vcx, |v, _| v.picker_effort_meaning()),
        Some(format!(
            "{}{}",
            words::usual_prefix(),
            words::effort_meaning(Effort::Medium)
        ))
    );
    click(vcx, "ask-effort-high");
    assert!(picker_open(&view, vcx), "clicking effort keeps picker open");
    assert!(fake
        .calls()
        .contains(&AskCall::SetEffort(Some("c1".into()), Some(Effort::High))));
    assert_eq!(
        view.read_with(vcx, |v, _| v.picker_effort_cost()),
        Some("On the free plan, more thinking only takes longer.".into())
    );
    press(vcx, "escape");

    compose(&view, vcx, "mid turn question");
    press(vcx, "enter");
    assert!(view.read_with(vcx, |v, _| v.streaming));
    press(vcx, "ctrl-m");
    assert_eq!(
        view.read_with(vcx, |v, _| v.picker_footer()),
        Some(words::footer_this_chat()),
        "footer only says wait after a model pick"
    );
    click(vcx, "ask-effort-max");
    assert_eq!(
        view.read_with(vcx, |v, _| v.picker_effort_cost()),
        Some(words::effort_pending())
    );
    assert!(fake
        .calls()
        .contains(&AskCall::SetEffort(Some("c1".into()), Some(Effort::Max))));
    click(vcx, "ask-picker-row-0");
    assert_eq!(
        view.read_with(vcx, |v, _| v.picker_footer()),
        Some(words::wait_to_switch())
    );
}

/// R-B31: Down moves the model highlight off the current model, Tab moves focus to the band,
/// Right chooses the next level, Up/Down do nothing in the band, and Enter closes without
/// switching models or opening Settings.
#[gpui::test]
fn effort_band_keyboard_down_tab_right_enter_does_not_switch_model(cx: &mut TestAppContext) {
    let (view, vcx, fake) = open(cx, |fake| {
        one_open_chat(fake, works());
        let mut c = three();
        c.effort = Some(effort_band(Some(Effort::Medium), Some(Effort::Medium)));
        *fake.choices.lock().unwrap() = c;
    });
    press(vcx, "ctrl-m");
    assert_eq!(highlighted(&view, vcx).as_deref(), Some("m-a"));
    press(vcx, "down");
    assert_eq!(highlighted(&view, vcx).as_deref(), Some("m-c"));
    press(vcx, "tab");
    let stop = vcx.update(|window, cx| view.read(cx).picker_stop(window));
    assert_eq!(stop, Some("band"));
    press(vcx, "right");
    press(vcx, "up");
    press(vcx, "down");
    assert_eq!(highlighted(&view, vcx).as_deref(), Some("m-c"));
    press(vcx, "enter");

    assert!(!picker_open(&view, vcx), "Enter in band closes picker");
    assert!(!fake
        .calls()
        .iter()
        .any(|call| matches!(call, AskCall::Switch(..))));
    assert!(!fake
        .calls()
        .iter()
        .any(|call| matches!(call, AskCall::OpenSettings(_))));
    let effort_calls: Vec<_> = fake
        .calls()
        .into_iter()
        .filter(|call| matches!(call, AskCall::SetEffort(..)))
        .collect();
    assert_eq!(
        effort_calls,
        vec![AskCall::SetEffort(Some("c1".into()), Some(Effort::High))]
    );
}

/// R-B36: Only one `ai_set_effort` call is in flight at a time; rapid Right presses advance
/// immediately in the band and coalesce to the last level pressed.
#[gpui::test]
fn effort_choices_are_serialized_in_flight_and_rapid_right_lands_on_last(cx: &mut TestAppContext) {
    let (gate, held) = async_channel::bounded::<()>(1);
    let (view, vcx, fake) = open(cx, |fake| {
        one_open_chat(fake, works());
        let mut c = three();
        c.effort = Some(effort_band(Some(Effort::Low), Some(Effort::Medium)));
        *fake.choices.lock().unwrap() = c;
        *fake.effort_held.lock().unwrap() = Some(held);
    });
    press(vcx, "ctrl-m");
    press(vcx, "tab");
    press(vcx, "right");
    press(vcx, "right");
    press(vcx, "right");

    assert_eq!(
        view.read_with(vcx, |v, _| v.picker_effort_shown()),
        Some(Effort::ExtraHigh)
    );
    let in_flight: Vec<_> = fake
        .calls()
        .into_iter()
        .filter(|call| matches!(call, AskCall::SetEffort(..)))
        .collect();
    assert_eq!(
        in_flight,
        vec![AskCall::SetEffort(Some("c1".into()), Some(Effort::Medium))],
        "only one ai_set_effort may be in flight at once"
    );

    *fake.effort_held.lock().unwrap() = None;
    let _ = gate.try_send(());
    vcx.run_until_parked();
    let all: Vec<_> = fake
        .calls()
        .into_iter()
        .filter(|call| matches!(call, AskCall::SetEffort(..)))
        .collect();
    assert_eq!(
        all,
        vec![
            AskCall::SetEffort(Some("c1".into()), Some(Effort::Medium)),
            AskCall::SetEffort(Some("c1".into()), Some(Effort::ExtraHigh)),
        ]
    );
}

/// Again appears only on the last answer, replaces in place without duplicating the question,
/// restores the old answer on 429, and Retry repeats Again without a duplicate FollowUp (R-B47).
#[gpui::test]
fn again_appears_only_on_last_answer_replaces_in_place_and_retries_without_duplicate(
    cx: &mut TestAppContext,
) {
    let (view, vcx, fake) = open(cx, |fake| {
        *fake.conversations.lock().unwrap() = vec![chat("c1", 10, true, works())];
        *fake.turns.lock().unwrap() = two_exchanges();
    });

    hover(vcx, "ask-turn-1");
    assert_eq!(view.read_with(vcx, |v, _| v.hovered_turn()), Some(1));
    assert!(vcx.debug_bounds("ask-turn-copy-1").is_some());
    assert!(
        vcx.debug_bounds("ask-turn-again-1").is_none(),
        "earlier answer must not show Again"
    );

    hover(vcx, "ask-turn-3");
    assert_eq!(view.read_with(vcx, |v, _| v.hovered_turn()), Some(3));
    assert!(vcx.debug_bounds("ask-turn-copy-3").is_some());
    assert!(vcx.debug_bounds("ask-turn-again-3").is_some());

    click(vcx, "ask-turn-again-3");
    assert!(fake
        .calls()
        .iter()
        .any(|call| matches!(call, AskCall::Again(_, id) if id == "c1")));
    assert!(!fake
        .calls()
        .iter()
        .any(|call| matches!(call, AskCall::FollowUp(..))));
    assert_eq!(
        view.read_with(vcx, |v, _| v.turns.len()),
        3,
        "old answer set aside, no duplicate user question added"
    );

    changes(
        &view,
        vcx,
        vec![turn_begin(&fake, "c1"), AskStreamEvent::Failed("429 Too Many Requests".into())],
        false,
    );
    view.read_with(vcx, |v, _| {
        assert_eq!(v.turns.len(), 4, "failed Again restores old answer");
        assert_eq!(v.turns[3].text, "second answer");
    });
    assert!(vcx.debug_bounds("ask-retry-btn").is_some());

    click(vcx, "ask-retry-btn");
    let again_count = fake
        .calls()
        .iter()
        .filter(|call| matches!(call, AskCall::Again(_, id) if id == "c1"))
        .count();
    assert_eq!(again_count, 2, "Retry after failed Again calls ai_again");
    assert!(!fake
        .calls()
        .iter()
        .any(|call| matches!(call, AskCall::FollowUp(..))));
    assert_eq!(
        view.read_with(vcx, |v, _| v.turns.iter().filter(|t| t.role == "user").count()),
        2,
        "still only two user questions"
    );
}

/// Your message shows Copy and Edit on hover; Edit shows the replaces-many helper and dropped
/// attachment note, screens keys, supports Up in an empty composer, Shift+Enter, Escape,
/// composer focus isolation, draft preservation when a turn starts, and inline error on failure.
#[gpui::test]
fn user_message_copy_edit_up_key_editor_controls_and_failed_edit(cx: &mut TestAppContext) {
    let (view, vcx, fake) = open(cx, |fake| {
        *fake.conversations.lock().unwrap() = vec![chat("c1", 10, true, works())];
        *fake.turns.lock().unwrap() = two_exchanges();
    });

    hover(vcx, "ask-user-turn-0");
    assert_eq!(view.read_with(vcx, |v, _| v.hovered_turn()), Some(0));
    assert!(vcx.debug_bounds("ask-user-copy-0").is_some());
    assert!(vcx.debug_bounds("ask-user-edit-0").is_some());
    click(vcx, "ask-user-copy-0");
    let clip = vcx.read(|cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(clip.as_deref(), Some("first question"));

    hover(vcx, "ask-user-turn-0");
    assert_eq!(view.read_with(vcx, |v, _| v.hovered_turn()), Some(0));
    click(vcx, "ask-user-edit-0");
    assert!(view.read_with(vcx, |v, _| v.editor_open()));
    assert_eq!(
        view.read_with(vcx, |v, _| v.editor_helper()),
        Some(words::edit_replaces())
    );
    assert_eq!(
        view.read_with(vcx, |v, _| v.editor_dropped_attachments()),
        vec![words::edit_drops_attachment("big.png")]
    );

    // Key pasted in editor is screened and refused inline without sending.
    let secret = google_key('z');
    vcx.simulate_input(&format!(" {secret}"));
    vcx.run_until_parked();
    press(vcx, "enter");
    assert!(!fake
        .calls()
        .iter()
        .any(|call| matches!(call, AskCall::Edit(..))));
    assert_eq!(
        view.read_with(vcx, |v, _| v.editor_helper()),
        Some(words::pasted_key(Service::Google))
    );

    press(vcx, "escape");
    assert!(!view.read_with(vcx, |v, _| v.editor_open()));
    assert!(composer_focused(&view, vcx));

    // Up in an empty composer opens the editor on the last user message (no replaces-many line).
    press(vcx, "up");
    assert!(view.read_with(vcx, |v, _| v.editor_open()));
    assert_eq!(
        view.read_with(vcx, |v, cx| v.editor_text(cx)).as_deref(),
        Some("second question")
    );
    assert_eq!(view.read_with(vcx, |v, _| v.editor_helper()), None);

    // Shift+Enter inserts a newline without sending.
    press(vcx, "shift-enter");
    assert!(view.read_with(vcx, |v, _| v.editor_open()));
    assert!(view
        .read_with(vcx, |v, cx| v.editor_text(cx))
        .unwrap()
        .contains('\n'));
    vcx.simulate_input("line two");
    vcx.run_until_parked();

    // Clicking composer while editor is open lets composer own Enter and closes editor keeping text.
    compose(&view, vcx, "from composer");
    press(vcx, "enter");
    assert!(!view.read_with(vcx, |v, _| v.editor_open()));
    assert_eq!(
        view.read_with(vcx, |v, _| v.editor_draft().map(str::to_string)).as_deref(),
        Some("second question\nline two")
    );
    assert!(fake
        .calls()
        .iter()
        .any(|call| matches!(call, AskCall::FollowUp(_, id, q) if id == "c1" && q == "from composer")));
    assert!(!fake
        .calls()
        .iter()
        .any(|call| matches!(call, AskCall::Edit(..))));

    // Finish that follow-up, then submit an Edit that fails: conversation is restored,
    // editor reopens with edited text and inline error, and no error banner / Retry shows.
    changes(
        &view,
        vcx,
        vec![turn_begin(&fake, "c1"), AskStreamEvent::Done(Finished::default())],
        false,
    );
    *fake.turns.lock().unwrap() = two_exchanges();
    vcx.update(|_, cx| view.update(cx, |v, _| v.turns = two_exchanges()));
    drawn(vcx);
    press(vcx, "up");
    vcx.simulate_input(" revised");
    vcx.run_until_parked();
    let edited_expected = view.read_with(vcx, |v, cx| v.editor_text(cx)).unwrap();
    press(vcx, "enter");
    assert!(fake.calls().iter().any(|call| matches!(
        call,
        AskCall::Edit(_, id, 0, exp, txt)
            if id == "c1" && exp == "second question" && txt == &edited_expected
    )));

    changes(
        &view,
        vcx,
        vec![turn_begin(&fake, "c1"), AskStreamEvent::Failed("Edit failed".into())],
        false,
    );
    assert!(view.read_with(vcx, |v, _| v.editor_open()), "failed Edit reopens editor");
    assert_eq!(
        view.read_with(vcx, |v, cx| v.editor_text(cx)).as_deref(),
        Some(edited_expected.as_str())
    );
    assert_eq!(
        view.read_with(vcx, |v, _| v.editor_helper()).as_deref(),
        Some("Edit failed")
    );
    assert!(
        vcx.debug_bounds("ask-error-banner").is_none(),
        "failed Edit shows its error only in the editor, with no Retry banner"
    );
    assert_eq!(view.read_with(vcx, |v, _| v.turns.len()), 4);
}

/// R-B17: Opening the editor with Up when a long answer pushed the user bubble off screen
/// scrolls the editor back inside the transcript's visible bounds.
#[gpui::test]
fn opening_editor_with_up_scrolls_it_into_view(cx: &mut TestAppContext) {
    let long_answer = (0..60)
        .map(|i| format!("Paragraph {i}: filler line to push the transcript far past one viewport."))
        .collect::<Vec<_>>()
        .join("\n\n");
    let (view, vcx, _) = open(cx, |fake| {
        *fake.conversations.lock().unwrap() = vec![chat("c1", 10, true, works())];
        *fake.turns.lock().unwrap() = vec![
            Turn {
                role: "user".into(),
                text: "question at the top".into(),
                attachments: Vec::new(),
                parts: Vec::new(),
            },
            Turn {
                role: "assistant".into(),
                text: long_answer,
                attachments: Vec::new(),
                parts: Vec::new(),
            },
        ];
    });
    vcx.update(|_, cx| view.update(cx, |v, cx| v.scroll_by(10_000.0, cx)));
    drawn(vcx);

    let vp = vcx.debug_bounds("ask-transcript").expect("transcript drawn");
    let bubble = vcx.debug_bounds("ask-user-turn-0").expect("user turn drawn");
    assert!(
        bubble.top() < vp.top(),
        "user bubble must start scrolled off screen before Up: {bubble:?} vs {vp:?}"
    );

    press(vcx, "up");
    assert!(view.read_with(vcx, |v, _| v.editor_open()));
    let vp = vcx.debug_bounds("ask-transcript").expect("transcript drawn");
    let editor = vcx.debug_bounds("ask-edit-box").expect("editor drawn");
    assert!(
        editor.top() >= vp.top() && editor.bottom() <= vp.bottom(),
        "editor must scroll inside transcript visible bounds: {editor:?} vs {vp:?}"
    );
}

/// R-B38 (views): Two views sharing one bus each see only their own turn block; an approval
/// card raised with no turn running still draws in AI Chat.
#[gpui::test]
fn two_views_on_one_bus_isolate_their_turn_blocks_and_cards_draw_outside_blocks(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        let look = Look::of(&flashrail_core::preferences::Appearance::default());
        flashrail_native::ui::theme::apply(look, Default::default(), cx);
    });
    let fake = Arc::new(FakeAskBrain::new());
    *fake.publish_turn.lock().unwrap() = false;
    let look = Look::of(&flashrail_core::preferences::Appearance::default());
    let face = flashrail_native::ui::theme::typeface(look.font, Default::default());

    let brain1: Arc<dyn AskBrain> = fake.clone();
    let w1 = cx.add_window(|window, cx| AskView::new(brain1, look, face.clone(), false, window, cx));
    let v1 = w1.root(cx).unwrap();
    let ev1 = brain1_events(&fake);
    cx.update(|cx| v1.update(cx, |v, _| v.set_events(ev1.clone())));

    let brain2: Arc<dyn AskBrain> = fake.clone();
    let w2 = cx.add_window(|window, cx| AskView::new(brain2, look, face, false, window, cx));
    let v2 = w2.root(cx).unwrap();
    let ev2 = brain1_events(&fake);
    cx.update(|cx| v2.update(cx, |v, _| v.set_events(ev2.clone())));
    cx.run_until_parked();

    cx.update(|cx| v1.update(cx, |v, cx| v.ask("First view question".into(), cx)));
    let t1 = fake.last_token();
    fake.bus.publish::<AiTurn>(TurnBegun {
        token: t1,
        conversation: "c1".into(),
    });
    fake.bus.publish::<AiSaid>("Kept from view one.".into());
    cx.update(|cx| {
        v1.update(cx, |v, cx| v.apply_changes(ev1.take(), cx));
        v2.update(cx, |v, cx| v.apply_changes(ev2.take(), cx));
    });

    cx.update(|cx| v2.update(cx, |v, cx| v.ask("Second view question".into(), cx)));
    let t2 = fake.last_token();
    fake.bus.publish::<AiNoted>(Noted {
        words: words::stopped_asked(),
    });
    fake.bus.publish::<AiDone>(Finished::default());
    fake.bus.publish::<AiTurn>(TurnBegun {
        token: t2,
        conversation: "c2".into(),
    });
    fake.bus.publish::<AiSaid>("Whole answer for view two.".into());
    fake.bus.publish::<AiDone>(Finished::default());

    cx.update(|cx| {
        v1.update(cx, |v, cx| v.apply_changes(ev1.take(), cx));
        v2.update(cx, |v, cx| v.apply_changes(ev2.take(), cx));
    });
    cx.run_until_parked();

    cx.read(|cx| {
        let one = v1.read(cx);
        assert_eq!(one.answer_text().as_deref(), Some("Kept from view one."));
        assert_eq!(one.turn_notes(), &[words::stopped_asked()]);
        assert_eq!(one.conversation_id().as_deref(), Some("c1"));
        let two = v2.read(cx);
        assert_eq!(two.answer_text().as_deref(), Some("Whole answer for view two."));
        assert!(two.turn_notes().is_empty());
        assert_eq!(two.conversation_id().as_deref(), Some("c2"));
    });

    // Approval card arriving with no turn running still renders.
    let mut vcx1 = VisualTestContext::from_window(w1.into(), cx);
    vcx1.update(|_, cx| {
        v1.update(cx, |v, cx| {
            v.apply_changes(
                AskChanges {
                    stream: vec![AskStreamEvent::Asking(Some(card()))],
                    preferences: None,
                    system_settings: None,
                    catalog: None,
                },
                cx,
            )
        })
    });
    drawn(&mut vcx1);
    assert!(vcx1.debug_bounds("ask-approval-card").is_some());
}

fn brain1_events(fake: &FakeAskBrain) -> Arc<flashrail_native::ui::ask::events::AskEvents> {
    flashrail_native::ui::ask::events::AskEvents::subscribe(&fake.bus)
}

/// R-B39 + R-B44: `shown_chat` owns identity across external opens, restarts via `ai_opened`,
/// deleting the shown chat, and a late `ai_opened` resolving after `AiTurn`.
#[gpui::test]
fn shown_chat_owns_identity_across_external_open_restart_delete_and_late_opened(
    cx: &mut TestAppContext,
) {
    // 1. Restart via `ai_opened`, picking a model names "c1", not None.
    let (view, vcx, fake) = open(cx, |fake| {
        *fake.conversations.lock().unwrap() = vec![
            chat("c1", 10, true, works()),
            chat("c2", 20, false, works()),
        ];
        *fake.turns.lock().unwrap() = spoken();
        *fake.choices.lock().unwrap() = three();
    });
    assert_eq!(view.read_with(vcx, |v, _| v.conversation_id()).as_deref(), Some("c1"));
    press(vcx, "ctrl-m");
    press(vcx, "enter");
    assert!(fake
        .calls()
        .contains(&AskCall::Switch(Some("c1".into()), "google".into(), "m-a".into())));

    // 2. Another surface opens c2 and reloads the list: title and next follow-up still name c1.
    *fake.conversations.lock().unwrap() = vec![
        chat("c1", 10, false, works()),
        chat("c2", 5, true, works()),
    ];
    changes(&view, vcx, Vec::new(), true);
    assert_eq!(view.read_with(vcx, |v, _| v.chat_title().to_string()), "Chat c1");
    compose(&view, vcx, "stay on c1");
    press(vcx, "enter");
    assert!(fake
        .calls()
        .iter()
        .any(|call| matches!(call, AskCall::FollowUp(_, id, q) if id == "c1" && q == "stay on c1")));
    changes(
        &view,
        vcx,
        vec![turn_begin(&fake, "c1"), AskStreamEvent::Done(Finished::default())],
        false,
    );

    // 3. Deleting the shown chat clears shown_chat, so picking a model switches the default (None).
    vcx.update(|_, cx| view.update(cx, |v, cx| v.press_bin("c1".into(), cx)));
    vcx.update(|_, cx| view.update(cx, |v, cx| v.press_bin("c1".into(), cx)));
    vcx.run_until_parked();
    drawn(vcx);
    assert_eq!(view.read_with(vcx, |v, _| v.conversation_id()), None);
    press(vcx, "ctrl-m");
    press(vcx, "enter");
    assert!(fake
        .calls()
        .contains(&AskCall::Switch(None, "google".into(), "m-a".into())));

    // 4. Held `ai_opened` resolving "old" after `AiTurn(token, "new")` leaves follow-up naming "new".
    let (gate, held) = async_channel::bounded::<()>(1);
    let (view2, vcx2, fake2) = open(cx, |fake| {
        *fake.opened_held.lock().unwrap() = Some(held);
        *fake.opened_result.lock().unwrap() = Some((Some("old".into()), spoken(), Spent::default()));
        *fake.ask_conversation.lock().unwrap() = Some("new".into());
    });
    vcx2.update(|window, cx| {
        view2.update(cx, |v, cx| {
            v.apply_intent(AskOpen::Ask("first in new".into()), window, cx)
        })
    });
    vcx2.run_until_parked();
    changes(
        &view2,
        vcx2,
        vec![
            turn_begin(&fake2, "new"),
            AskStreamEvent::Said("Answer.".into()),
            AskStreamEvent::Done(Finished::default()),
        ],
        false,
    );
    let _ = gate.try_send(());
    vcx2.run_until_parked();
    drawn(vcx2);
    assert_eq!(
        view2.read_with(vcx2, |v, _| v.conversation_id()).as_deref(),
        Some("new")
    );
    compose(&view2, vcx2, "follow up in new");
    press(vcx2, "enter");
    assert!(fake2.calls().iter().any(
        |call| matches!(call, AskCall::FollowUp(_, id, q) if id == "new" && q == "follow up in new")
    ));
}

/// R-B45: Retry reads `ai_transcript_of(id)`: if the question was not stored it sends FollowUp
/// without touching earlier answers; if it was stored it sends Again with no second FollowUp.
#[gpui::test]
fn retry_checks_stored_transcript_before_deciding_follow_up_or_again(cx: &mut TestAppContext) {
    let (view, vcx, fake) = open(cx, |fake| {
        one_open_chat(fake, works());
        fake.transcripts
            .lock()
            .unwrap()
            .insert("c1".into(), Some((spoken(), Spent::default())));
    });
    *fake.turn_result.lock().unwrap() = Err("Send gate closed".into());
    compose(&view, vcx, "unsaved question");
    press(vcx, "enter");
    assert!(vcx.debug_bounds("ask-retry-btn").is_some());

    *fake.turn_result.lock().unwrap() = Ok(String::new());
    click(vcx, "ask-retry-btn");
    let followups: Vec<_> = fake
        .calls()
        .into_iter()
        .filter(|call| matches!(call, AskCall::FollowUp(_, id, q) if id == "c1" && q == "unsaved question"))
        .collect();
    assert_eq!(followups.len(), 2, "unsaved follow-up retries via FollowUp");
    assert!(!fake
        .calls()
        .iter()
        .any(|call| matches!(call, AskCall::Again(..))));
    assert_eq!(view.read_with(vcx, |v, _| v.turns[1].text.clone()), "hi");

    // Now the stored transcript ends with the user question: Retry must call Again, not FollowUp.
    let mut stored_with_user = spoken();
    stored_with_user.push(Turn {
        role: "user".into(),
        text: "unsaved question".into(),
        attachments: Vec::new(),
        parts: Vec::new(),
    });
    fake.transcripts
        .lock()
        .unwrap()
        .insert("c1".into(), Some((stored_with_user, Spent::default())));
    changes(
        &view,
        vcx,
        vec![turn_begin(&fake, "c1"), AskStreamEvent::Failed("Network dropped".into())],
        false,
    );
    click(vcx, "ask-retry-btn");
    assert!(fake
        .calls()
        .iter()
        .any(|call| matches!(call, AskCall::Again(_, id) if id == "c1")));
    let followups_after = fake
        .calls()
        .iter()
        .filter(|call| matches!(call, AskCall::FollowUp(..)))
        .count();
    assert_eq!(followups_after, 2, "stored follow-up retries via Again, not a third FollowUp");
}

/// R-B49: Clearing the queued stream between `AiTurn` and the first `AiSaid` still delivers
/// the answer because `last_turn_seen` is preserved across `clear_stale_stream`.
#[gpui::test]
fn clear_stale_stream_after_ai_turn_still_delivers_the_answer(cx: &mut TestAppContext) {
    let (view, vcx, fake) = open(cx, |fake| one_open_chat(fake, works()));
    let ev = brain1_events(&fake);
    vcx.update(|_, cx| view.update(cx, |v, _| v.set_events(ev)));

    compose(&view, vcx, "keep listening");
    press(vcx, "enter");
    changes(&view, vcx, vec![turn_begin(&fake, "c1")], false);
    vcx.update(|_, cx| view.read(cx).clear_stale_stream_for_test());
    changes(
        &view,
        vcx,
        vec![
            AskStreamEvent::Said("Still delivered.".into()),
            AskStreamEvent::Done(Finished::default()),
        ],
        false,
    );
    assert_eq!(
        view.read_with(vcx, |v, _| v.answer_text()).as_deref(),
        Some("Still delivered.")
    );
}

/// D-B10, D-B17, R-B43: `AiThought` draws a closed "Thought for" line and `AiNoted` draws a
/// note line in AI Chat; the launcher's embedded answer draws neither.
#[gpui::test]
fn note_line_and_silent_thought_line_draw_in_chat_and_stay_out_of_launcher(
    cx: &mut TestAppContext,
) {
    let (view, vcx, fake) = open(cx, |fake| one_open_chat(fake, works()));
    compose(&view, vcx, "think quietly");
    press(vcx, "enter");
    changes(
        &view,
        vcx,
        vec![
            turn_begin(&fake, "c1"),
            AskStreamEvent::Thought(Thought { ms: 3_400 }),
            AskStreamEvent::Said("Answer.".into()),
            AskStreamEvent::Noted(Noted {
                words: words::effort_refused("Gemini 3.8 Flash", "High", false),
            }),
            AskStreamEvent::Done(Finished::default()),
        ],
        false,
    );
    assert!(vcx.debug_bounds("ask-thought-line").is_some());
    assert!(vcx.debug_bounds("ask-turn-note-0").is_some());
    assert_eq!(
        view.read_with(vcx, |v, _| v.turn_notes().to_vec()),
        vec![words::effort_refused("Gemini 3.8 Flash", "High", false)]
    );

    let mut launcher = open_over(cx, launcher_brain(|_| {}));
    launcher.typed("quick question");
    launcher.pressed("tab");
    let ask = launcher.brain.fake_ask();
    ask.bus.publish::<AiThought>(Thought { ms: 3_400 });
    ask.bus.publish::<AiSaid>("Quick answer.".into());
    ask.bus.publish::<AiNoted>(Noted {
        words: words::effort_refused("Gemini 3.8 Flash", "High", false),
    });
    ask.bus.publish::<AiDone>(Finished::default());
    launcher.cx.run_until_parked();
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(launcher.cx.debug_bounds("ask-thought-line").is_none());
    assert!(launcher.cx.debug_bounds("ask-turn-note-0").is_none());
}
