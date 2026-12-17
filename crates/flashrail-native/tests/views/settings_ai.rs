//! Settings > AI: the key field, its verdicts, the key cards and Spending.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use flashrail_core::ai::catalog::effort::Effort;
use flashrail_core::ai::catalog::health::{self, HealthInputs};
use flashrail_core::ai::catalog::recognize;
use flashrail_core::ai::catalog::{
    settings_key, words, Access, EffortBand, EffortLevel, FixAction, Group, KeyButton, KeyCard,
    KeyCheck, KeyFacts, ModelOffer, Plan, PlanChoice, Service, ServiceSpend, Spending, SpentWords,
    Tone, Verdict,
};
use flashrail_core::ai::chat::Finished;
use flashrail_core::ai::provider::{Provider, Wire};
use flashrail_core::preferences::Appearance;
use flashrail_core::presenter::Look;
use flashrail_native::ui::launcher::gpui_key_input;
use flashrail_native::ui::settings::brain::{FakeSettingsBrain, FakeSettingsState, SettingsCall};
use flashrail_native::ui::settings::events::SettingsChanges;
use flashrail_native::ui::settings::search::{PanelId, RowAnchor};
use flashrail_native::ui::settings::{intercept_settings_keys, FocusZone, SettingsView};
use flashrail_native::ui::theme::{self, Loaded};
use gpui::{point, px, size, Entity, Modifiers, TestAppContext, VisualTestContext};
use gpui_kit::base::input::{InputEvent, InputState, TextareaState};

struct Ai<'a> {
    view: Entity<SettingsView>,
    cx: &'a mut VisualTestContext,
    brain: Arc<FakeSettingsBrain>,
}

fn key_of(prefix: &str, fill: char, length: usize) -> String {
    let mut key = prefix.to_string();
    key.extend(std::iter::repeat_n(fill, length - prefix.len()));
    key
}

fn google_key() -> String {
    key_of("AIza", 'x', 39)
}

fn bare_key() -> String {
    key_of("", 'q', 44)
}

fn provider(id: &str, model: &str) -> Provider {
    Provider {
        id: id.to_string(),
        name: id.to_string(),
        wire: Wire::OpenAi,
        base_url: "https://api.example.com/v1".to_string(),
        api_key: key_of("", 'k', 40),
        model: model.to_string(),
        effort: None,
    }
}

fn offer(id: &str, group: Group, default: bool) -> ModelOffer {
    ModelOffer {
        id: id.to_string(),
        name: id.to_string(),
        label: words::free_or_paid(),
        detail: words::if_billed(0.005),
        tone: Tone::Neutral,
        access: Access::FreeOrPaid,
        chat: group != Group::NotForChat,
        key_working: true,
        group,
        pickable: group == Group::Main,
        default,
        rate: None,
    }
}

fn card(id: &str, service: Service, offers: Vec<ModelOffer>, plan: Option<Plan>) -> KeyCard {
    KeyCard {
        provider_id: id.to_string(),
        service,
        name: service.name().to_string(),
        place: words::key_ending("kkkk"),
        status: words::status(Some(Verdict::Accepted), true),
        status_tone: Tone::Neutral,
        verdict_words: String::new(),
        plan: plan.map(|plan| words::plan_line(plan, false)),
        default_model: None,
        notice: None,
        offers,
        effort: None,
    }
}

fn google_card() -> KeyCard {
    card(
        "google",
        Service::Google,
        vec![
            offer("gemini-3.8-flash", Group::Main, true),
            offer("gemini-3.6-flash", Group::Main, false),
            offer("gemini-3.5-flash-lite", Group::Main, false),
            offer("gemini-4-hydrogen", Group::Main, false),
            offer("imagen-5", Group::NotForChat, false),
        ],
        Some(Plan::Unknown),
    )
}

fn openai_card() -> KeyCard {
    card(
        "openai",
        Service::OpenAi,
        vec![
            offer("gpt-6-luna", Group::Main, true),
            offer("text-embedding-4", Group::NotForChat, false),
        ],
        None,
    )
}

fn checked(verdict: Verdict, saved: bool, buttons: Vec<KeyButton>) -> KeyCheck {
    KeyCheck {
        service: Some(Service::Google),
        verdict,
        words: format!("{verdict:?}"),
        saved,
        buttons,
        ..KeyCheck::default()
    }
}

fn spending(said: &str) -> Spending {
    Spending {
        this_month: SpentWords {
            short: said.to_string(),
            long: said.to_string(),
        },
        all_time: SpentWords {
            short: said.to_string(),
            long: said.to_string(),
        },
        rail_foot: String::new(),
        by_service: vec![ServiceSpend {
            provider_id: "google".to_string(),
            name: Service::Google.name().to_string(),
            this_month: SpentWords {
                short: said.to_string(),
                long: said.to_string(),
            },
            answers_this_month: 3,
        }],
        checked: String::new(),
    }
}

fn open(cx: &mut TestAppContext, seed: impl FnOnce(&mut FakeSettingsState)) -> Ai<'_> {
    let brain = Arc::new(FakeSettingsBrain::new());
    brain.with_state(|s| {
        s.prefs.ai.provider = "google".to_string();
        s.prefs.ai.providers = vec![provider("google", "gemini-3.8-flash")];
        s.ai_cards = vec![google_card()];
        s.ai_spending = spending("About 3¢ so far");
        seed(s);
    });
    let look = Look::of(&Appearance::default());
    cx.update(|cx| {
        gpui_kit::init(cx);
        theme::apply(look, Loaded::default(), cx);
    });
    let face = theme::typeface(look.font, Loaded::default());
    let theirs = brain.clone();
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut view = SettingsView::new(theirs, look, face, true, window, cx);
        view.read_keys_with(gpui_key_input);
        view
    });
    cx.update(|_, cx| intercept_settings_keys(&view, |_| true, cx));
    cx.simulate_resize(size(px(1240.0), px(2600.0)));
    cx.run_until_parked();
    let mut ai = Ai { view, cx, brain };
    ai.cx.update(|window, cx| {
        ai.view
            .update(cx, |view, cx| view.select_panel(PanelId::Ai, None, window, cx))
    });
    ai.draw();
    ai
}

impl Ai<'_> {
    fn draw(&mut self) {
        self.cx.run_until_parked();
        self.cx.update(|window, cx| window.draw(cx).clear(cx));
        self.cx.run_until_parked();
        self.cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    fn click(&mut self, probe: &'static str) {
        let at = self
            .cx
            .debug_bounds(probe)
            .unwrap_or_else(|| panic!("{probe} is drawn"))
            .center();
        self.cx.simulate_click(at, Modifiers::none());
        self.draw();
    }

    fn field(&self) -> Entity<InputState> {
        self.view
            .read_with(&*self.cx, |view, _| view.ai_keys().paste.clone())
    }

    fn insert(&mut self, text: &str) {
        let field = self.field();
        let text = text.to_string();
        self.cx
            .update(|window, cx| field.update(cx, |field, cx| field.insert(text, window, cx)));
        self.draw();
    }

    fn type_each(&mut self, text: &str) {
        for typed in text.chars() {
            self.insert(&typed.to_string());
        }
    }

    fn empty_field(&mut self) {
        let field = self.field();
        self.cx
            .update(|window, cx| field.update(cx, |field, cx| field.replace_all("", window, cx)));
        self.draw();
    }

    fn event(&mut self, event: InputEvent) {
        self.cx.update(|window, cx| {
            self.view
                .update(cx, |view, cx| view.ai_paste_event(&event, window, cx))
        });
        self.draw();
    }

    fn field_text(&self) -> String {
        let field = self.field();
        field.read_with(&*self.cx, |field, _| field.value().to_string())
    }

    fn check(&self) -> Option<KeyCheck> {
        self.view
            .read_with(&*self.cx, |view, _| view.ai_keys().check.clone())
    }

    fn calls(&self) -> Vec<SettingsCall> {
        self.brain.calls()
    }

    fn checks_sent(&self) -> Vec<(String, Option<Service>, bool)> {
        self.calls()
            .into_iter()
            .filter_map(|call| match call {
                SettingsCall::AiAddKey(text, service, replace) => Some((text, service, replace)),
                _ => None,
            })
            .collect()
    }

    fn queue(&self, check: KeyCheck) {
        self.brain.with_state(|s| s.ai_checks.push_back(check));
    }

    fn gate(&self) -> async_channel::Sender<KeyCheck> {
        let (tx, rx) = async_channel::bounded(1);
        self.brain.with_state(|s| s.ai_check_gate = Some(rx));
        tx
    }

    fn navigate(&mut self, section: &str) {
        let section = section.to_string();
        self.cx.update(|window, cx| {
            self.view
                .update(cx, |view, cx| view.navigate_deep_link(&section, window, cx))
        });
        self.draw();
    }

    fn instructions_field(&self) -> Entity<TextareaState> {
        self.view
            .read_with(&*self.cx, |view, _| view.ai_keys().instructions.input.clone())
    }

    fn set_instructions(&mut self, text: &str) {
        let field = self.instructions_field();
        let text = text.to_string();
        self.cx
            .update(|window, cx| field.update(cx, |field, cx| field.replace_all(text, window, cx)));
        self.draw();
    }

    fn instructions_text(&self) -> String {
        let field = self.instructions_field();
        field.read_with(&*self.cx, |field, _| field.value().to_string())
    }

    fn instructions_event(&mut self, event: InputEvent) {
        self.cx.update(|window, cx| {
            self.view
                .update(cx, |view, cx| view.ai_instructions_event(&event, window, cx))
        });
        self.draw();
    }
}

#[gpui::test]
fn pasting_a_key_checks_once_and_shows_the_verdict(cx: &mut TestAppContext) {
    let mut ai = open(cx, |_| {});
    ai.queue(KeyCheck {
        words: words::accepted(Service::Google, "Gemini 3.8 Flash"),
        ..checked(Verdict::Accepted, true, vec![KeyButton::OpenChat])
    });
    let key = google_key();
    ai.insert(&key);
    assert_eq!(ai.checks_sent(), vec![(key, None, false)]);
    assert_eq!(
        ai.check().map(|check| check.words),
        Some(words::accepted(Service::Google, "Gemini 3.8 Flash"))
    );
    assert!(ai.cx.debug_bounds("ai-verdict").is_some());

    ai.event(InputEvent::PressEnter {
        secondary: false,
        shift: false,
    });
    ai.event(InputEvent::Blur);
    assert_eq!(ai.checks_sent().len(), 1, "the finished check is not run again");
}

#[gpui::test]
fn a_saved_key_clears_the_field_and_its_undo(cx: &mut TestAppContext) {
    let mut ai = open(cx, |_| {});
    ai.queue(checked(Verdict::Accepted, true, vec![KeyButton::OpenChat]));
    ai.insert(&google_key());
    assert_eq!(ai.field_text(), "");

    let field = ai.field();
    ai.cx
        .update(|window, cx| field.update(cx, |field, cx| field.focus(window, cx)));
    ai.draw();
    ai.cx.simulate_keystrokes("ctrl-z");
    ai.draw();
    assert_eq!(ai.field_text(), "", "undo does not bring the key back");
}

#[gpui::test]
fn a_refused_key_stays_selected_with_check_again(cx: &mut TestAppContext) {
    let mut ai = open(cx, |_| {});
    ai.queue(checked(Verdict::NotAccepted, false, vec![KeyButton::CheckAgain]));
    ai.queue(checked(Verdict::NotAccepted, false, vec![KeyButton::CheckAgain]));
    let key = google_key();
    ai.insert(&key);
    assert_eq!(ai.field_text(), key);
    let field = ai.field();
    let selected = field.read_with(&*ai.cx, |field, _| field.selected_range());
    assert_eq!(selected, 0..key.len(), "the refused text is selected");
    assert_eq!(
        ai.check().map(|check| check.buttons),
        Some(vec![KeyButton::CheckAgain])
    );

    ai.click("ai-verdict-button-0");
    assert_eq!(
        ai.checks_sent(),
        vec![(key.clone(), None, false), (key, None, false)],
        "Check again runs the same text again"
    );
}

#[gpui::test]
fn need_service_chips_send_the_chosen_service(cx: &mut TestAppContext) {
    let mut ai = open(cx, |_| {});
    ai.queue(KeyCheck {
        verdict: Verdict::NeedService,
        words: words::need_service(),
        ..KeyCheck::default()
    });
    let key = bare_key();
    ai.insert(&key);
    assert!(ai.cx.debug_bounds("ai-service-google").is_some());
    ai.click("ai-service-openai");
    assert_eq!(
        ai.checks_sent().last().cloned(),
        Some((key, Some(Service::OpenAi), false))
    );
}

#[gpui::test]
fn replace_asks_after_acceptance(cx: &mut TestAppContext) {
    let mut ai = open(cx, |_| {});
    ai.queue(checked(
        Verdict::AskReplace,
        false,
        vec![KeyButton::Replace, KeyButton::KeepOld],
    ));
    ai.queue(checked(Verdict::Accepted, true, vec![KeyButton::OpenChat]));
    let key = google_key();
    ai.insert(&key);
    assert_eq!(ai.check().map(|check| check.verdict), Some(Verdict::AskReplace));
    ai.click("ai-verdict-button-0");
    assert_eq!(
        ai.checks_sent(),
        vec![(key.clone(), None, false), (key, None, true)]
    );
    assert_eq!(ai.field_text(), "");
}

#[gpui::test]
fn plan_buttons_set_the_plan(cx: &mut TestAppContext) {
    let mut ai = open(cx, |_| {});
    ai.click("ai-plan-FreePlan-google");
    ai.click("ai-plan-Billed-google");
    let plans: Vec<SettingsCall> = ai
        .calls()
        .into_iter()
        .filter(|call| matches!(call, SettingsCall::AiSetPlan(..)))
        .collect();
    assert_eq!(
        plans,
        vec![
            SettingsCall::AiSetPlan("google".into(), PlanChoice::Free),
            SettingsCall::AiSetPlan("google".into(), PlanChoice::Billed),
        ]
    );
}

#[gpui::test]
fn clicking_a_model_sets_the_default(cx: &mut TestAppContext) {
    let mut ai = open(cx, |_| {});
    ai.click("ai-model-google-1");
    assert!(ai.calls().contains(&SettingsCall::AiSetDefault(
        "google".into(),
        "gemini-3.6-flash".into()
    )));
    assert_eq!(
        ai.check().map(|check| check.words),
        Some(words::new_chats_now_use("gemini-3.6-flash"))
    );
}

#[gpui::test]
fn disclosures_are_per_provider(cx: &mut TestAppContext) {
    let mut ai = open(cx, |s| {
        s.prefs.ai.providers.push(provider("openai", "gpt-6-luna"));
        s.ai_cards = vec![google_card(), openai_card()];
    });
    ai.click("ai-disclosure-google:notchat");
    let (google, openai) = ai.view.read_with(&*ai.cx, |view, _| {
        (
            view.ai_keys().is_open("google:notchat"),
            view.ai_keys().is_open("openai:notchat"),
        )
    });
    assert!(google);
    assert!(!openai);
    assert!(ai.cx.debug_bounds("ai-model-google-4").is_some());
}

#[gpui::test]
fn search_for_spending_lands_on_spending(cx: &mut TestAppContext) {
    let mut ai = open(cx, |_| {});
    ai.cx.update(|window, cx| {
        ai.view.update(cx, |view, cx| {
            view.select_panel(PanelId::General, None, window, cx);
            view.set_search_query_for_preview("Spending", window, cx);
            view.commit_search_selection(window, cx);
        })
    });
    ai.draw();
    let (panel, anchor) = ai.view.read_with(&*ai.cx, |view, _| {
        (view.active_panel(), view.highlighted_anchor())
    });
    assert_eq!(panel, PanelId::Ai);
    assert_eq!(anchor, Some(RowAnchor::AiSpending));
    assert!(ai.cx.debug_bounds("ai-spending").is_some());
}

#[gpui::test]
fn search_for_address_opens_advanced(cx: &mut TestAppContext) {
    let mut ai = open(cx, |_| {});
    let first = ai.cx.update(|window, cx| {
        ai.view.update(cx, |view, cx| {
            view.select_panel(PanelId::General, None, window, cx);
            view.set_search_query_for_preview("lm studio", window, cx);
            let first = view.search_matches().first().and_then(|found| found.anchor);
            view.commit_search_selection(window, cx);
            first
        })
    });
    ai.draw();
    assert_eq!(first, Some(RowAnchor::AiAddress));
    let opened = ai.view.read_with(&*ai.cx, |view, _| {
        view.ai_keys().is_open("google:advanced") && view.ai_keys().advanced.contains_key("google")
    });
    assert!(opened, "the default card's Advanced opens on landing");
    assert!(ai.cx.debug_bounds("ai-advanced-google").is_some());
}

#[gpui::test]
fn catalog_changed_refetches_the_cards(cx: &mut TestAppContext) {
    let mut ai = open(cx, |_| {});
    assert_eq!(
        ai.view
            .read_with(&*ai.cx, |view, _| view.ai_keys().cards.len()),
        1
    );
    ai.brain
        .with_state(|s| s.ai_cards = vec![google_card(), openai_card()]);
    ai.view.update(ai.cx, |view, cx| {
        view.apply_changes(
            SettingsChanges {
                ai_catalog: Some(2),
                ..Default::default()
            },
            cx,
        )
    });
    ai.draw();
    assert_eq!(
        ai.view
            .read_with(&*ai.cx, |view, _| view.ai_keys().cards.len()),
        2
    );
}

#[gpui::test]
fn remove_is_two_step(cx: &mut TestAppContext) {
    let mut ai = open(cx, |_| {});
    ai.click("ai-remove-google");
    assert!(!ai.calls().contains(&SettingsCall::AiRemoveKey("google".into())));
    ai.click("ai-remove-google");
    assert!(ai.calls().contains(&SettingsCall::AiRemoveKey("google".into())));
}

#[gpui::test]
fn reset_spending_is_two_step(cx: &mut TestAppContext) {
    let mut ai = open(cx, |_| {});
    ai.click("ai-reset-google");
    assert!(!ai.calls().contains(&SettingsCall::AiUsageReset("google".into())));
    ai.click("ai-reset-google");
    assert!(ai.calls().contains(&SettingsCall::AiUsageReset("google".into())));
}

#[gpui::test]
fn a_long_check_says_google_can_take_a_minute(cx: &mut TestAppContext) {
    let mut ai = open(cx, |_| {});
    let release = ai.gate();
    ai.insert(&google_key());
    let long = |ai: &Ai| {
        ai.view.read_with(&*ai.cx, |view, _| {
            view.ai_keys().checking.as_ref().map(|checking| checking.long)
        })
    };
    assert_eq!(long(&ai), Some(false));
    assert!(ai.cx.debug_bounds("ai-checking").is_some());
    ai.cx.executor().advance_clock(Duration::from_secs(5));
    ai.draw();
    assert_eq!(long(&ai), Some(true));
    assert_eq!(
        words::checking_long(Service::Google),
        "Still checking. Google can take up to a minute to switch on a new key."
    );
    release
        .try_send(checked(Verdict::Accepted, true, Vec::new()))
        .expect("the check waits");
    ai.draw();
    assert_eq!(long(&ai), None);
}

#[gpui::test]
fn emptying_the_field_cancels_the_check(cx: &mut TestAppContext) {
    let mut ai = open(cx, |_| {});
    let release = ai.gate();
    ai.insert(&google_key());
    ai.empty_field();
    assert!(ai.calls().contains(&SettingsCall::AiCancelKeyCheck));
    let checking = ai
        .view
        .read_with(&*ai.cx, |view, _| view.ai_keys().checking.is_some());
    assert!(!checking);
    release
        .try_send(checked(Verdict::Accepted, true, vec![KeyButton::OpenChat]))
        .expect("the check waits");
    ai.draw();
    assert_eq!(ai.check(), None, "the cancelled check's answer is not shown");
}

#[gpui::test]
fn typing_part_of_a_key_checks_nothing(cx: &mut TestAppContext) {
    let mut ai = open(cx, |_| {});
    let key = google_key();
    ai.type_each(&key[..12]);
    assert!(ai.checks_sent().is_empty());
}

#[gpui::test]
fn blur_and_enter_do_not_restart_a_check_in_flight(cx: &mut TestAppContext) {
    let mut ai = open(cx, |_| {});
    let _release = ai.gate();
    ai.insert(&google_key());
    assert_eq!(ai.checks_sent().len(), 1);
    ai.event(InputEvent::PressEnter {
        secondary: false,
        shift: false,
    });
    ai.event(InputEvent::Blur);
    assert_eq!(ai.checks_sent().len(), 1);
}

#[gpui::test]
fn unreachable_offers_save_anyway(cx: &mut TestAppContext) {
    let mut ai = open(cx, |_| {});
    ai.queue(checked(
        Verdict::Unreachable,
        false,
        vec![KeyButton::CheckAgain, KeyButton::SaveAnyway],
    ));
    let key = google_key();
    ai.insert(&key);
    ai.click("ai-verdict-button-1");
    assert!(ai
        .calls()
        .contains(&SettingsCall::AiAddKeyUnchecked(key, None)));
}

#[gpui::test]
fn something_else_opens_the_form_with_the_key(cx: &mut TestAppContext) {
    let mut ai = open(cx, |_| {});
    ai.queue(KeyCheck {
        verdict: Verdict::NeedService,
        words: words::need_service(),
        ..KeyCheck::default()
    });
    let key = bare_key();
    ai.insert(&key);
    ai.click("ai-service-something-else");
    let (open, held) = ai.view.read_with(&*ai.cx, |view, cx| {
        (
            view.ai_keys().custom_open,
            view.ai_keys().custom_key.read(cx).value().to_string(),
        )
    });
    assert!(open);
    assert_eq!(held, key);
    assert!(ai.cx.debug_bounds("ai-custom-form").is_some());
}

#[gpui::test]
fn every_fix_section_resolves_to_the_ai_panel(cx: &mut TestAppContext) {
    let mut ai = open(cx, |_| {});
    let google = provider("google", "gemini-3.8-flash");
    let rejected = BTreeMap::from([(
        "google".to_string(),
        KeyFacts {
            verdict: Some(Verdict::NotAccepted),
            ..KeyFacts::default()
        },
    )]);
    let nobody = BTreeMap::new();
    let standings = [
        health::standing(&HealthInputs {
            answerer: None,
            default: None,
            providers: &[],
            facts: &nobody,
            today: flashrail_core::dates::today(),
            now: 1_765_000_000,
            scoped_to_default: true,
            offers: None,
        }),
        health::standing(&HealthInputs {
            answerer: None,
            default: Some(&google),
            providers: std::slice::from_ref(&google),
            facts: &rejected,
            today: flashrail_core::dates::today(),
            now: 1_765_000_000,
            scoped_to_default: true,
            offers: None,
        }),
    ];
    let sections: Vec<String> = standings
        .iter()
        .flat_map(|standing| standing.fixes.iter())
        .filter_map(|fix| match &fix.action {
            FixAction::OpenSettings { section } => Some(section.clone()),
            _ => None,
        })
        .collect();
    assert!(sections.len() >= 2, "{sections:?}");
    for section in sections {
        ai.cx.update(|window, cx| {
            ai.view
                .update(cx, |view, cx| view.select_panel(PanelId::General, None, window, cx))
        });
        ai.navigate(&section);
        assert_eq!(
            ai.view.read_with(&*ai.cx, |view, _| view.active_panel()),
            PanelId::Ai,
            "{section}"
        );
    }
}

#[gpui::test]
fn a_key_link_opens_that_card(cx: &mut TestAppContext) {
    let mut ai = open(cx, |s| {
        s.prefs.ai.providers.push(provider("openai", "gpt-6-luna"));
        s.ai_cards = vec![google_card(), openai_card()];
    });
    ai.cx.update(|window, cx| {
        ai.view
            .update(cx, |view, cx| view.select_panel(PanelId::General, None, window, cx))
    });
    ai.navigate(&settings_key("openai"));
    ai.draw();
    let (panel, opened, pending) = ai.view.read_with(&*ai.cx, |view, _| {
        (
            view.active_panel(),
            view.ai_keys().opened_card.clone(),
            view.ai_keys().pending_card.clone(),
        )
    });
    assert_eq!(panel, PanelId::Ai);
    assert_eq!(opened.as_deref(), Some("openai"));
    assert_eq!(pending, None);

    ai.navigate(&settings_key("gone"));
    ai.draw();
    let (panel, opened) = ai.view.read_with(&*ai.cx, |view, _| {
        (view.active_panel(), view.ai_keys().opened_card.clone())
    });
    assert_eq!(panel, PanelId::Ai, "a key no longer here lands on the keys");
    assert_eq!(opened, None);
}

#[gpui::test]
fn hovering_a_row_moves_no_other_row(cx: &mut TestAppContext) {
    let mut ai = open(cx, |_| {});
    let before = ai
        .cx
        .debug_bounds("ai-model-google-3")
        .expect("row 3 is drawn");
    assert!(ai.cx.debug_bounds("ai-make-default-google-1").is_none());
    let pickable = ai
        .cx
        .debug_bounds("ai-model-google-1")
        .expect("a pickable row is drawn");
    ai.cx
        .simulate_mouse_move(pickable.center(), None, Modifiers::none());
    ai.draw();
    assert!(
        ai.cx.debug_bounds("ai-make-default-google-1").is_some(),
        "the hover took: the row offers Make default"
    );
    let after = ai
        .cx
        .debug_bounds("ai-model-google-3")
        .expect("row 3 is drawn");
    assert_eq!(before, after);
}

#[gpui::test]
fn stop_checking_cancels_and_keeps_the_text(cx: &mut TestAppContext) {
    let mut ai = open(cx, |_| {});
    let _release = ai.gate();
    let key = google_key();
    ai.insert(&key);
    ai.click("ai-stop-checking");
    assert!(ai.calls().contains(&SettingsCall::AiCancelKeyCheck));
    let checking = ai
        .view
        .read_with(&*ai.cx, |view, _| view.ai_keys().checking.is_some());
    assert!(!checking);
    assert_eq!(ai.field_text(), key, "the text stays in the field");
    assert!(ai.cx.debug_bounds("ai-checking").is_none());
}

#[gpui::test]
fn the_paste_field_keeps_its_width_while_checking(cx: &mut TestAppContext) {
    let mut ai = open(cx, |_| {});
    let idle = ai
        .cx
        .debug_bounds("ai-paste-field")
        .expect("the field is drawn");
    let _release = ai.gate();
    ai.insert(&google_key());
    assert!(ai.cx.debug_bounds("ai-checking").is_some());
    let checking = ai
        .cx
        .debug_bounds("ai-paste-field")
        .expect("the field is drawn");
    assert_eq!(idle.size.width, checking.size.width);
}

#[gpui::test]
fn a_paste_of_several_keys_adds_each_and_says_each(cx: &mut TestAppContext) {
    let mut ai = open(cx, |_| {});
    ai.queue(checked(Verdict::Accepted, true, vec![KeyButton::OpenChat]));
    ai.queue(KeyCheck {
        service: Some(Service::OpenAi),
        ..checked(Verdict::NotAccepted, false, Vec::new())
    });
    let text = format!(
        "GEMINI_API_KEY={} OPENAI_API_KEY={}",
        google_key(),
        key_of("sk-", 'y', 51)
    );
    ai.insert(&text);
    assert!(ai.calls().contains(&SettingsCall::AiAddKeys(text)));
    assert!(ai.checks_sent().is_empty(), "no single-key check runs");
    let said = ai
        .view
        .read_with(&*ai.cx, |view, _| view.ai_keys().checks.len());
    assert_eq!(said, 2);
    assert!(ai.cx.debug_bounds("ai-verdict-0").is_some());
    assert!(ai.cx.debug_bounds("ai-verdict-1").is_some());
    assert_eq!(ai.field_text(), "", "a saved key clears the field");
}

#[gpui::test]
fn use_for_new_chats_sets_the_default_and_says_so(cx: &mut TestAppContext) {
    let mut ai = open(cx, |_| {});
    ai.queue(checked(
        Verdict::Accepted,
        true,
        vec![KeyButton::UseForNewChats {
            provider_id: "openai".into(),
            model: "gpt-6-luna".into(),
            name: "GPT-6 Luna".into(),
        }],
    ));
    ai.insert(&google_key());
    ai.click("ai-verdict-button-0");
    assert!(ai.calls().contains(&SettingsCall::AiSetDefault(
        "openai".into(),
        "gpt-6-luna".into()
    )));
    assert_eq!(
        ai.check().map(|check| check.words),
        Some(words::new_chats_now_use("GPT-6 Luna"))
    );
}

#[gpui::test]
fn check_again_that_changes_nothing_says_checked_just_now(cx: &mut TestAppContext) {
    let mut ai = open(cx, |_| {});
    ai.click("ai-check-again-google");
    assert!(ai
        .calls()
        .contains(&SettingsCall::AiCheckAgain("google".into())));
    let said = ai.view.read_with(&*ai.cx, |view, _| {
        let keys = view.ai_keys();
        keys.card_status(&keys.cards[0])
    });
    assert_eq!(said, "Checked just now");
}

#[gpui::test]
fn a_row_without_detail_draws_no_second_line(cx: &mut TestAppContext) {
    let mut ai = open(cx, |s| {
        let mut card = google_card();
        card.offers[1].detail = String::new();
        s.ai_cards = vec![card];
    });
    assert!(ai.cx.debug_bounds("ai-model-detail-google-0").is_some());
    assert!(ai.cx.debug_bounds("ai-model-detail-google-1").is_none());
}

#[gpui::test]
fn the_same_key_pasted_after_saving_is_checked_again(cx: &mut TestAppContext) {
    let mut ai = open(cx, |_| {});
    ai.queue(checked(Verdict::Accepted, true, vec![KeyButton::OpenChat]));
    ai.queue(checked(Verdict::AlreadyAdded, false, Vec::new()));
    let key = google_key();
    ai.insert(&key);
    assert_eq!(ai.field_text(), "");
    ai.insert(&key);
    assert_eq!(ai.checks_sent().len(), 2);
}

#[gpui::test]
fn removing_a_key_lets_the_same_text_be_checked_again(cx: &mut TestAppContext) {
    let mut ai = open(cx, |_| {});
    ai.queue(checked(Verdict::NotAccepted, false, vec![KeyButton::CheckAgain]));
    ai.queue(checked(Verdict::Accepted, true, vec![KeyButton::OpenChat]));
    let key = google_key();
    ai.insert(&key);
    ai.click("ai-remove-google");
    ai.click("ai-remove-google");
    assert!(ai.calls().contains(&SettingsCall::AiRemoveKey("google".into())));
    ai.event(InputEvent::PressEnter {
        secondary: false,
        shift: false,
    });
    assert_eq!(ai.checks_sent().len(), 2);
}

#[gpui::test]
fn with_no_keys_spending_says_nothing_spent_yet(cx: &mut TestAppContext) {
    let mut ai = open(cx, |s| {
        s.prefs.ai.providers.clear();
        s.prefs.ai.provider = String::new();
        s.ai_cards = Vec::new();
        s.ai_spending = Spending::default();
    });
    ai.draw();
    assert!(ai.cx.debug_bounds("ai-nothing-spent").is_some());
}

#[gpui::test]
fn an_answer_refreshes_spending(cx: &mut TestAppContext) {
    let mut ai = open(cx, |_| {});
    ai.brain
        .with_state(|s| s.ai_spending = spending("About 5¢ so far"));
    ai.view.update(ai.cx, |view, cx| {
        view.apply_changes(
            SettingsChanges {
                ai_done: Some(Finished::default()),
                ..Default::default()
            },
            cx,
        )
    });
    ai.draw();
    let said = ai.view.read_with(&*ai.cx, |view, _| {
        view.ai_keys().spending.this_month.long.clone()
    });
    assert_eq!(said, "About 5¢ so far");
}

#[gpui::test]
fn tab_leaves_the_paste_field_for_the_verdict(cx: &mut TestAppContext) {
    let mut ai = open(cx, |_| {});
    ai.queue(checked(Verdict::NotAccepted, false, vec![KeyButton::CheckAgain]));
    ai.insert(&google_key());
    let field = ai.field();
    ai.cx
        .update(|window, cx| field.update(cx, |field, cx| field.focus(window, cx)));
    ai.draw();
    let first = ai
        .view
        .read_with(&*ai.cx, |view, _| view.ai_keys().verdict_first_control)
        .expect("the verdict has a button");
    ai.cx.simulate_keystrokes("tab");
    ai.draw();
    assert_eq!(
        ai.view.read_with(&*ai.cx, |view, _| view.focus_zone()),
        FocusZone::Panel(first)
    );
}

fn effort_band(shown: Option<Effort>) -> EffortBand {
    EffortBand {
        levels: vec![
            EffortLevel {
                effort: Effort::Low,
                word: words::effort_word(Effort::Low),
                meaning: words::effort_meaning(Effort::Low),
            },
            EffortLevel {
                effort: Effort::Medium,
                word: words::effort_word(Effort::Medium),
                meaning: format!("{}{}", words::usual_prefix(), words::effort_meaning(Effort::Medium)),
            },
            EffortLevel {
                effort: Effort::High,
                word: words::effort_word(Effort::High),
                meaning: words::effort_meaning(Effort::High),
            },
        ],
        shown,
        usual: Some(Effort::Medium),
        cost: "Free on the free plan; if billed, it costs more.".to_string(),
        none_chosen: words::effort_none_chosen("Google"),
    }
}

#[gpui::test]
fn effort_row_appears_only_on_the_default_card_and_sets_new_chat_effort(cx: &mut TestAppContext) {
    let mut ai = open(cx, |s| {
        s.prefs.ai.providers.push(provider("openai", "gpt-6-luna"));
        let mut google = google_card();
        google.effort = Some(effort_band(Some(Effort::Medium)));
        let mut openai = openai_card();
        openai.effort = Some(effort_band(Some(Effort::Medium)));
        s.ai_cards = vec![google, openai];
    });
    let effort_bounds = ai
        .cx
        .debug_bounds("ai-effort-google")
        .expect("effort row is drawn on the default card");
    assert!(
        ai.cx.debug_bounds("ai-effort-meaning-google").is_some(),
        "meaning line is drawn under the segmented control"
    );
    assert!(
        ai.cx.debug_bounds("ai-effort-openai").is_none(),
        "non-default card shows no effort row"
    );
    let plan_bounds = ai
        .cx
        .debug_bounds("ai-plan-FreePlan-google")
        .expect("plan question is drawn");
    let model_bounds = ai
        .cx
        .debug_bounds("ai-model-google-0")
        .expect("model list is drawn");
    assert!(
        effort_bounds.origin.y > plan_bounds.origin.y && effort_bounds.origin.y < model_bounds.origin.y,
        "effort row sits after the plan question and before the model list"
    );

    let seg = ai
        .cx
        .debug_bounds("ai-effort-segmented-google")
        .expect("effort segmented control is drawn");
    let high_click = point(seg.right() - px(10.0), seg.center().y);
    ai.cx.simulate_click(high_click, Modifiers::none());
    ai.draw();

    assert!(
        ai.calls()
            .contains(&SettingsCall::AiSetEffort(None, Some(Effort::High))),
        "clicking High calls ai_set_effort(None, Some(Effort::High)): {:?}",
        ai.calls()
    );
    let shown = ai.view.read_with(&*ai.cx, |view, _| {
        view.ai_keys().cards[0]
            .effort
            .as_ref()
            .and_then(|band| band.shown)
    });
    assert_eq!(shown, Some(Effort::High));
}

#[gpui::test]
fn effort_row_is_absent_when_default_model_has_no_levels(cx: &mut TestAppContext) {
    let ai = open(cx, |_| {});
    assert!(ai.cx.debug_bounds("ai-effort-google").is_none());
}

#[gpui::test]
fn instructions_saves_on_save_button_and_on_blur(cx: &mut TestAppContext) {
    let mut ai = open(cx, |_| {});
    assert!(ai.cx.debug_bounds("ai-instructions-section").is_some());
    assert!(
        ai.cx.debug_bounds("ai-save-instructions").is_none(),
        "Save is hidden while instructions match stored text"
    );

    ai.set_instructions("Keep answers short.");
    let dirty = ai
        .view
        .read_with(&*ai.cx, |view, _| view.ai_keys().instructions.dirty);
    assert!(dirty);
    assert!(
        ai.cx.debug_bounds("ai-save-instructions").is_some(),
        "Save appears when text differs from stored text"
    );

    ai.click("ai-save-instructions");
    assert!(ai.calls().contains(&SettingsCall::AiSetInstructions(
        "Keep answers short.".into()
    )));
    let (dirty_after, stored) = ai.view.read_with(&*ai.cx, |view, _| {
        (
            view.ai_keys().instructions.dirty,
            view.prefs().ai.instructions.clone(),
        )
    });
    assert!(!dirty_after);
    assert_eq!(stored, "Keep answers short.");
    assert!(ai.cx.debug_bounds("ai-save-instructions").is_none());

    ai.set_instructions("Keep answers short. Use plain words.");
    assert!(ai.cx.debug_bounds("ai-save-instructions").is_some());
    ai.instructions_event(InputEvent::Blur);
    assert!(ai.calls().contains(&SettingsCall::AiSetInstructions(
        "Keep answers short. Use plain words.".into()
    )));
    let (dirty_blur, stored_blur) = ai.view.read_with(&*ai.cx, |view, _| {
        (
            view.ai_keys().instructions.dirty,
            view.prefs().ai.instructions.clone(),
        )
    });
    assert!(!dirty_blur);
    assert_eq!(stored_blur, "Keep answers short. Use plain words.");
}

#[gpui::test]
fn instructions_shows_counter_past_1800_and_cuts_a_long_paste(cx: &mut TestAppContext) {
    let mut ai = open(cx, |_| {});

    ai.set_instructions(&"a".repeat(1_800));
    let at_1800 = ai
        .view
        .read_with(&*ai.cx, |view, cx| view.ai_keys().instructions.counter(cx));
    assert_eq!(at_1800, None);
    assert!(ai.cx.debug_bounds("ai-instructions-helper").is_none());

    ai.set_instructions(&"a".repeat(1_850));
    let at_1850 = ai
        .view
        .read_with(&*ai.cx, |view, cx| view.ai_keys().instructions.counter(cx));
    assert_eq!(at_1850.as_deref(), Some("1,850 of 2,000"));
    assert!(ai.cx.debug_bounds("ai-instructions-helper").is_some());

    ai.set_instructions(&"b".repeat(2_200));
    assert_eq!(ai.instructions_text().chars().count(), 2_000);
    let (cut, counter) = ai.view.read_with(&*ai.cx, |view, cx| {
        (
            view.ai_keys().instructions.cut,
            view.ai_keys().instructions.counter(cx),
        )
    });
    assert!(cut);
    assert_eq!(counter, Some(words::instructions_too_long()));
    assert_eq!(
        counter.as_deref(),
        Some("2,000 of 2,000. The rest was cut.")
    );
    assert!(ai.cx.debug_bounds("ai-instructions-helper").is_some());
}

#[gpui::test]
fn instructions_refuses_a_two_key_env_paste_with_the_screens_words(cx: &mut TestAppContext) {
    let mut ai = open(cx, |_| {});
    let env_paste = format!(
        "GEMINI_API_KEY={}\nOPENAI_API_KEY={}",
        google_key(),
        key_of("sk-", 'y', 51)
    );
    let expected = recognize::screen(&env_paste)
        .expect("two-key .env paste is screened")
        .words;

    ai.set_instructions(&env_paste);
    ai.click("ai-save-instructions");

    let (error, stored_view) = ai.view.read_with(&*ai.cx, |view, _| {
        (
            view.ai_keys().instructions.error.clone(),
            view.prefs().ai.instructions.clone(),
        )
    });
    assert_eq!(error.as_deref(), Some(expected.as_str()));
    assert_eq!(stored_view, "", "refused instructions are not stored");
    let stored_brain = ai.brain.with_state(|s| s.prefs.ai.instructions.clone());
    assert_eq!(stored_brain, "", "brain stores nothing on refusal");
    assert!(ai.cx.debug_bounds("ai-instructions-error").is_some());
}

#[gpui::test]
fn instructions_shows_claude_code_note_only_with_claude_code(cx: &mut TestAppContext) {
    let ai = open(cx, |_| {});
    assert!(ai.cx.debug_bounds("ai-instructions-claude-code").is_none());

    let with_cc = open(cx, |s| {
        s.prefs.ai.providers.push(Provider {
            id: "claude-code".to_string(),
            name: "Claude Code".to_string(),
            wire: Wire::ClaudeCode,
            base_url: String::new(),
            api_key: String::new(),
            model: String::new(),
            effort: None,
        });
    });
    assert!(with_cc
        .cx
        .debug_bounds("ai-instructions-claude-code")
        .is_some());
}
