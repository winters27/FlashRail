//! Settings > AI: the key field, its verdicts, the key cards and Spending.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use flashrail_core::ai::catalog::health::{self, HealthInputs};
use flashrail_core::ai::catalog::naming::Qualifier;
use flashrail_core::ai::catalog::{
    settings_key, words, Access, FixAction, Group, KeyButton, KeyCard, KeyCheck, KeyFacts,
    ModelOffer, Plan, PlanChoice, Service, ServiceSpend, Spending, SpentWords, Tone, Verdict,
};
use flashrail_core::ai::chat::Finished;
use flashrail_core::ai::provider::{Provider, Wire};
use flashrail_core::preferences::Appearance;
use flashrail_core::presenter::Look;
use flashrail_native::ui::launcher::gpui_key_input;
use flashrail_native::ui::settings::brain::{FakeSettingsBrain, FakeSettingsState, SettingsCall};
use flashrail_native::ui::settings::events::SettingsChanges;
use flashrail_native::ui::settings::panels::ai_keys::NamingAt;
use flashrail_native::ui::settings::search::{PanelId, RowAnchor};
use flashrail_native::ui::settings::{intercept_settings_keys, FocusZone, SettingsView};
use flashrail_native::ui::theme::{self, Loaded};
use gpui::{px, size, Entity, Focusable, Modifiers, TestAppContext, VisualTestContext};
use gpui_kit::base::input::{InputEvent, InputState};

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
        label: String::new(),
        nameable: false,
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
            also: Vec::new(),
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

    fn checks_sent(&self) -> Vec<(String, Option<Service>)> {
        self.calls()
            .into_iter()
            .filter_map(|call| match call {
                SettingsCall::AiAddKey(text, service) => Some((text, service)),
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

    fn naming(&self) -> Option<(String, NamingAt, Option<String>)> {
        self.view.read_with(&*self.cx, |view, _| {
            view.ai_keys().naming.as_ref().map(|naming| {
                (
                    naming.provider_id.clone(),
                    naming.at,
                    naming.error.as_ref().map(|error| error.to_string()),
                )
            })
        })
    }

    fn name_field(&self) -> Entity<InputState> {
        self.view.read_with(&*self.cx, |view, _| {
            view.ai_keys()
                .naming
                .as_ref()
                .map(|naming| naming.field.clone())
                .expect("the name field is open")
        })
    }

    fn type_name(&mut self, text: &str) {
        let field = self.name_field();
        let text = text.to_string();
        self.cx
            .update(|window, cx| field.update(cx, |field, cx| field.replace_all(text, window, cx)));
        self.draw();
    }

    fn enter_name(&mut self) {
        let event = InputEvent::PressEnter {
            secondary: false,
            shift: false,
        };
        self.cx.update(|window, cx| {
            self.view
                .update(cx, |view, cx| view.ai_name_event(&event, window, cx))
        });
        self.draw();
    }

    fn focused(&mut self, field: &Entity<InputState>) -> bool {
        self.cx
            .update(|window, cx| field.read(cx).focus_handle(cx).is_focused(window))
    }

    fn renames(&self) -> Vec<SettingsCall> {
        self.calls()
            .into_iter()
            .filter(|call| matches!(call, SettingsCall::AiRenameKey(..)))
            .collect()
    }
}

const SECOND: &str = "google-1797400000";

fn second_card() -> KeyCard {
    KeyCard {
        provider_id: SECOND.to_string(),
        place: words::key_ending("9fZk"),
        nameable: true,
        ..google_card()
    }
}

fn two_google_keys(s: &mut FakeSettingsState) {
    s.prefs
        .ai
        .providers
        .push(provider(SECOND, "gemini-3.8-flash"));
    let first = KeyCard {
        nameable: true,
        ..google_card()
    };
    s.ai_cards = vec![first, second_card()];
}

fn name_second() -> KeyButton {
    KeyButton::NameKey {
        provider_id: SECOND.to_string(),
    }
}

fn use_second() -> KeyButton {
    KeyButton::UseForNewChats {
        provider_id: SECOND.to_string(),
        model: "gemini-3.8-flash".to_string(),
        name: words::this_key(),
        model_name: "Gemini 3.8 Flash".to_string(),
    }
}

fn replace_first() -> KeyButton {
    KeyButton::ReplaceInstead {
        provider_id: SECOND.to_string(),
        old_id: "google".to_string(),
        old: words::key_ending("kkkk"),
    }
}

fn beside_check() -> KeyCheck {
    KeyCheck {
        words: words::beside(Service::Google, "your key ending kkkk"),
        provider_id: Some(SECOND.to_string()),
        tail: "9fZk".to_string(),
        ..checked(
            Verdict::Accepted,
            true,
            vec![name_second(), use_second(), replace_first()],
        )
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
    assert_eq!(ai.checks_sent(), vec![(key, None)]);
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
        vec![(key.clone(), None), (key, None)],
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
        Some((key, Some(Service::OpenAi)))
    );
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
            model_name: "GPT-6 Luna".into(),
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
        Some(words::new_chats_now_use("gpt-6-luna")),
        "the words are the ones the core answered with"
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

#[gpui::test]
fn naming_a_second_key(cx: &mut TestAppContext) {
    let mut ai = open(cx, two_google_keys);
    ai.queue(beside_check());
    ai.insert(&google_key());
    assert_eq!(ai.naming(), None);

    ai.click("ai-verdict-button-0");
    assert_eq!(
        ai.naming().map(|(id, at, _)| (id, at)),
        Some((SECOND.to_string(), NamingAt::Verdict))
    );
    let field = ai.name_field();
    assert!(ai.focused(&field), "the name field opens focused");
    assert!(
        ai.cx.debug_bounds("ai-verdict-button-0").is_none(),
        "Name this key hides while the name field is open"
    );
    let line = ai.cx.debug_bounds("ai-verdict").expect("the verdict is drawn");
    let drawn = ai
        .cx
        .debug_bounds("ai-name-field")
        .expect("the name field is drawn");
    assert!(drawn.origin.y > line.origin.y, "the field sits under the verdict");

    ai.type_name("Draft");
    ai.cx.simulate_keystrokes("escape");
    ai.draw();
    assert_eq!(ai.naming(), None, "Escape closes the field");
    assert!(ai.renames().is_empty(), "Escape saves nothing");
    let paste = ai.field();
    assert!(ai.focused(&paste), "focus goes back to the paste field");

    ai.click("ai-verdict-button-0");
    ai.brain
        .with_state(|s| s.ai_rename = Some(Err(words::name_taken("Work"))));
    ai.type_name("Work");
    ai.enter_name();
    assert_eq!(
        ai.renames(),
        vec![SettingsCall::AiRenameKey(SECOND.into(), "Work".into())]
    );
    assert_eq!(
        ai.naming().and_then(|(_, _, error)| error),
        Some(words::name_taken("Work")),
        "the field stays open with the refusal"
    );
    assert!(ai.cx.debug_bounds("ai-name-error").is_some());

    ai.brain.with_state(|s| s.ai_rename = None);
    ai.type_name("Home");
    ai.enter_name();
    assert_eq!(ai.naming(), None);
    let check = ai.check().expect("the verdict stays");
    assert_eq!(check.words, words::named("Home"));
    assert_eq!(check.buttons, vec![use_second(), replace_first()]);
}

#[gpui::test]
fn naming_a_key_from_an_env_line(cx: &mut TestAppContext) {
    let mut ai = open(cx, two_google_keys);
    let name_first = KeyButton::NameKey {
        provider_id: "google".to_string(),
    };
    ai.queue(KeyCheck {
        words: format!(
            "{}{}",
            words::key_ending_lead("kkkk"),
            words::accepted(Service::Google, "Gemini 3.8 Flash")
        ),
        provider_id: Some("google".to_string()),
        ..checked(Verdict::Accepted, true, vec![name_first.clone()])
    });
    ai.queue(KeyCheck {
        words: format!(
            "{}{}",
            words::key_ending_lead("9fZk"),
            words::beside(Service::Google, "your key ending kkkk")
        ),
        ..beside_check()
    });
    let text = format!(
        "GEMINI_API_KEY={} OPENAI_API_KEY={}",
        google_key(),
        key_of("sk-", 'y', 51)
    );
    ai.insert(&text);
    assert!(ai.cx.debug_bounds("ai-verdict-1-button-0").is_some());
    assert!(
        ai.cx.debug_bounds("ai-replace-instead-1").is_some(),
        ".env lines offer Replace instead"
    );

    ai.click("ai-verdict-1-button-0");
    assert_eq!(
        ai.naming().map(|(id, at, _)| (id, at)),
        Some((SECOND.to_string(), NamingAt::Verdict))
    );
    let line = ai.cx.debug_bounds("ai-verdict-1").expect("line 1 is drawn");
    let drawn = ai
        .cx
        .debug_bounds("ai-name-field")
        .expect("the name field is drawn");
    assert!(drawn.origin.y > line.origin.y, "the field sits under the line it names");

    ai.type_name("Work");
    ai.enter_name();
    assert_eq!(
        ai.renames(),
        vec![SettingsCall::AiRenameKey(SECOND.into(), "Work".into())]
    );
    let checks = ai
        .view
        .read_with(&*ai.cx, |view, _| view.ai_keys().checks.clone());
    assert_eq!(checks[1].words, words::named("Work"));
    assert_eq!(checks[1].buttons, vec![use_second(), replace_first()]);
    assert_eq!(checks[0].buttons, vec![name_first], "the other line keeps its button");
}

#[gpui::test]
fn rename_shows_where_keys_meet(cx: &mut TestAppContext) {
    let mut ai = open(cx, |s| {
        s.prefs
            .ai
            .providers
            .push(provider(SECOND, "gemini-3.8-flash"));
        s.prefs.ai.providers.push(provider("openai", "gpt-6-luna"));
        let first = KeyCard {
            name: "Personal".to_string(),
            label: "Personal".to_string(),
            nameable: true,
            ..google_card()
        };
        s.ai_cards = vec![first, second_card(), openai_card()];
    });
    assert!(ai.cx.debug_bounds("ai-rename-google").is_some());
    assert!(ai.cx.debug_bounds("ai-rename-google-1797400000").is_some());
    assert!(
        ai.cx.debug_bounds("ai-rename-openai").is_none(),
        "a key with nothing to tell apart has no Rename"
    );

    ai.click("ai-rename-google");
    assert_eq!(
        ai.naming().map(|(id, at, _)| (id, at)),
        Some(("google".to_string(), NamingAt::Card))
    );
    let field = ai.name_field();
    let (value, selected) = field.read_with(&*ai.cx, |field, _| {
        (field.value().to_string(), field.selected_range())
    });
    assert_eq!(value, "Personal");
    assert_eq!(selected, 0..value.len(), "the name opens selected");
    assert!(ai.focused(&field), "the name field opens focused");
    assert!(ai.cx.debug_bounds("ai-name-field").is_some());
    assert!(
        ai.cx.debug_bounds("ai-rename-google").is_none(),
        "Rename hides while that card's name field is open"
    );

    ai.enter_name();
    assert_eq!(ai.naming(), None, "Enter on the unchanged name closes it");
    assert!(ai.renames().is_empty(), "an unchanged name is not sent");

    ai.click("ai-rename-google-1797400000");
    let field = ai.name_field();
    assert_eq!(
        field.read_with(&*ai.cx, |field, _| field.value().to_string()),
        ""
    );
    ai.type_name("Work");
    ai.enter_name();
    assert_eq!(
        ai.renames(),
        vec![SettingsCall::AiRenameKey(SECOND.into(), "Work".into())]
    );
    assert_eq!(ai.naming(), None);
    assert_eq!(
        ai.view
            .read_with(&*ai.cx, |view, _| view.ai_keys().note.clone()),
        Some(words::named("Work"))
    );
}

#[gpui::test]
fn replace_instead_asks_once_then_replaces(cx: &mut TestAppContext) {
    let mut ai = open(cx, two_google_keys);
    let said = words::replaced("your key ending kkkk");
    ai.brain
        .with_state(|s| s.ai_replace = Some(Ok(said.clone())));
    ai.queue(beside_check());
    ai.insert(&google_key());
    let rest = ai
        .cx
        .debug_bounds("ai-replace-instead-0")
        .expect("Replace instead is drawn");

    ai.click("ai-replace-instead-0");
    assert!(
        !ai.calls()
            .iter()
            .any(|call| matches!(call, SettingsCall::AiReplaceKey(..))),
        "the first press only asks"
    );
    let armed = ai
        .cx
        .debug_bounds("ai-replace-instead-0")
        .expect("the armed button is drawn");
    assert_eq!(rest.origin.x, armed.origin.x, "the button's left edge stays");
    assert!(
        armed.size.width >= rest.size.width,
        "the armed button stays at least as wide as its rest width: {armed:?} from {rest:?}"
    );

    ai.click("ai-replace-instead-0");
    assert!(ai
        .calls()
        .contains(&SettingsCall::AiReplaceKey(SECOND.into(), "google".into())));
    let check = ai.check().expect("the verdict stays");
    assert_eq!(check.words, said);
    assert!(check.buttons.is_empty());
    let paste = ai.field();
    assert!(ai.focused(&paste), "the paste field has focus");
}

#[gpui::test]
fn use_for_new_chats_takes_the_cores_words(cx: &mut TestAppContext) {
    let mut ai = open(cx, two_google_keys);
    let said = words::new_chats_now_use(&words::model_on_key(
        "Gemini 3.8 Flash",
        Some(&Qualifier::Named("Work".into())),
    ));
    ai.brain
        .with_state(|s| s.ai_default = Some(Ok(said.clone())));
    ai.queue(beside_check());
    ai.insert(&google_key());

    ai.click("ai-verdict-button-1");
    assert!(ai.calls().contains(&SettingsCall::AiSetDefault(
        SECOND.into(),
        "gemini-3.8-flash".into()
    )));
    let check = ai.check().expect("the verdict stays");
    assert_eq!(check.words, said);
    assert_eq!(check.buttons, vec![name_second(), replace_first()]);
}

#[gpui::test]
fn reset_covers_every_removed_key(cx: &mut TestAppContext) {
    let mut ai = open(cx, |s| {
        s.ai_spending.by_service = vec![ServiceSpend {
            provider_id: SECOND.to_string(),
            name: words::removed_keys(Service::Google.name(), 2),
            this_month: SpentWords::default(),
            answers_this_month: 2,
            also: vec!["google-1797500000".to_string()],
        }];
    });
    let resets = |ai: &Ai| -> Vec<SettingsCall> {
        ai.calls()
            .into_iter()
            .filter(|call| matches!(call, SettingsCall::AiUsageReset(..)))
            .collect()
    };
    let reads = |ai: &Ai| {
        ai.calls()
            .iter()
            .filter(|call| **call == SettingsCall::AiSpending)
            .count()
    };
    ai.click("ai-reset-google-1797400000");
    assert!(resets(&ai).is_empty(), "the first press only asks");
    let before = reads(&ai);

    ai.click("ai-reset-google-1797400000");
    assert_eq!(
        resets(&ai),
        vec![
            SettingsCall::AiUsageReset(SECOND.into()),
            SettingsCall::AiUsageReset("google-1797500000".into()),
        ]
    );
    assert_eq!(reads(&ai) - before, 1, "spending is read once after");
}
