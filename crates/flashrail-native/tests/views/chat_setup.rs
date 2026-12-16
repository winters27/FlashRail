//! AI Chat's setup surfaces: the model picker, the health banner, Fix and the pasted-key banner.

use std::sync::Arc;
use std::time::Duration;

use flashrail_core::ai::approval::Asking;
use flashrail_core::ai::catalog::{
    words, Access, ChoiceGroup, Choices, Fix, FixAction, Group, Health, KeyCheck, ModelOffer,
    PlanChoice, Service, Spending, Standing, Tone, Verdict, Who,
};
use flashrail_core::ai::chat::{AiSaid, Finished, Summary, Turn};
use flashrail_core::commands::ai::AskOpen;
use flashrail_core::launcher::chip::Asker;
use flashrail_core::presenter::Look;
use flashrail_native::ui::ask::brain::{AskBrain, AskCall, FakeAskBrain};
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
        .filter(|call| matches!(call, AskCall::Ask(_) | AskCall::FollowUp(_)))
        .collect()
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
    assert_eq!(sent(&fake), [AskCall::FollowUp("next question".into())]);

    changes(&view, vcx, vec![AskStreamEvent::Done(Finished::default())], false);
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
    assert_eq!(sent(&fake), [AskCall::FollowUp("still there?".into())]);

    changes(&view, vcx, vec![AskStreamEvent::Done(Finished::default())], false);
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

/// Add this key checks the key; once it is saved the composer empties and the verdict shows for
/// a while.
#[gpui::test]
fn add_this_key_clears_the_composer_on_saved(cx: &mut TestAppContext) {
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
    compose(&view, vcx, &key);
    press(vcx, "enter");
    click(vcx, "ask-banner-btn-0");
    assert!(fake
        .calls()
        .contains(&AskCall::AddKey(key.clone(), Some(Service::Google), false)));
    assert_eq!(composer_text(&view, vcx), "");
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
    assert!(!fake.calls().contains(&AskCall::Stop));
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
    changes(&view, vcx, vec![AskStreamEvent::Failed("Too many requests".into())], false);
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

/// With no key the banner says how to start and its first button has the keyboard; a key typed
/// there lands in the composer, and sending it offers to add it.
#[gpui::test]
fn a_first_timer_without_a_key_sees_how_to_start_and_a_pasted_key_offers_add(
    cx: &mut TestAppContext,
) {
    let (view, vcx, fake) = open(cx, no_key);
    assert_eq!(banner_words(&view, vcx).as_deref(), Some("NoKey sentence"));
    assert_eq!(banner_labels(&view, vcx), [words::get_a_gemini_key(), words::add_a_key()]);
    assert_eq!(banner_focus(&view, vcx), Some(0));
    let key = google_key('x');
    vcx.simulate_input(&key);
    vcx.run_until_parked();
    assert_eq!(composer_text(&view, vcx), key);
    press(vcx, "enter");
    assert_eq!(banner_words(&view, vcx), Some(words::pasted_key(Service::Google)));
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
    changes(&view, vcx, vec![AskStreamEvent::Failed("404 model not found".into())], false);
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
    changes(&view, vcx, vec![AskStreamEvent::Done(Finished::default())], false);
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

/// Two keys in one message: held back, with nothing to add.
#[gpui::test]
fn two_keys_in_a_message_offer_no_add(cx: &mut TestAppContext) {
    let (view, vcx, fake) = open(cx, |_| {});
    compose(&view, vcx, &format!("{} and {}", google_key('x'), google_key('y')));
    press(vcx, "enter");
    assert!(sent(&fake).is_empty());
    assert_eq!(banner_words(&view, vcx), Some(words::pasted_keys()));
    assert_eq!(banner_labels(&view, vcx), ["Edit message"]);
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
    assert!(!calls.iter().any(|call| matches!(call, AskCall::Ask(_) | AskCall::FollowUp(_))));
    let error = launcher.view.read_with(launcher.cx, |view, cx| {
        view.answer_view().and_then(|answer| answer.read(cx).error.clone())
    });
    assert_eq!(error, Some(words::pasted_key(Service::Google)));

    launcher.typed(&format!("again {key}"));
    launcher.pressed("enter");
    let calls = launcher.brain.fake_ask().calls();
    assert!(!calls.iter().any(|call| matches!(call, AskCall::Ask(_) | AskCall::FollowUp(_))));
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

/// Edit message takes the banner away and gives the composer back, its words untouched.
#[gpui::test]
fn edit_message_keeps_the_text_and_focuses_the_composer(cx: &mut TestAppContext) {
    let (view, vcx, _) = open(cx, |_| {});
    let text = format!("use {}", google_key('x'));
    compose(&view, vcx, &text);
    press(vcx, "enter");
    click(vcx, "ask-banner-btn-1");
    assert_eq!(banner_words(&view, vcx), None);
    assert_eq!(composer_text(&view, vcx), text);
    assert!(composer_focused(&view, vcx));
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

/// A letter typed on a banner button goes into the composer.
#[gpui::test]
fn a_typed_key_on_a_banner_button_lands_in_the_composer(cx: &mut TestAppContext) {
    let (view, vcx, _) = open(cx, no_key);
    assert_eq!(banner_focus(&view, vcx), Some(0));
    press(vcx, "h");
    assert_eq!(composer_text(&view, vcx), "h");
    assert!(composer_focused(&view, vcx));
}
