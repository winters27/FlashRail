//! Settings > AI: the key field, its verdicts, the key cards and Spending.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use flashrail_core::action::Capability;
use flashrail_core::ai::catalog::effort::Effort;
use flashrail_core::ai::catalog::health::{self, HealthInputs};
use flashrail_core::ai::catalog::naming::Qualifier;
use flashrail_core::ai::catalog::recognize;
use flashrail_core::ai::catalog::{
    settings_key, words, Access, EffortBand, EffortLevel, FixAction, Group, KeyButton, KeyCard,
    KeyCheck, KeyFacts, ModelOffer, Plan, PlanChoice, Service, ServiceSpend, Spending, SpentWords,
    Surface as AiSurface, Tone, Verdict,
};
use flashrail_core::ai::chat::{Finished, Summary as AiSummary};
use flashrail_core::ai::ledger::Usage;
use flashrail_core::ai::mcp::client::Tool as McpTool;
use flashrail_core::ai::provider::{Provider, Wire};
use flashrail_core::automation::Trigger;
use flashrail_core::catalog::Drive;
use flashrail_core::commands::ai::{HelloHere, Model as AiModel, Offer as AiOffer};
use flashrail_core::commands::automation::{Offer as AutomationOffer, Row as AutomationRow};
use flashrail_core::commands::diagnostics::Diagnostics;
use flashrail_core::commands::extensions::{ExtensionCost, GrantedTo};
use flashrail_core::commands::search::KnownBrowser;
use flashrail_core::commands::settings::{
    ActionShortcut, Imported, IndexPage, NavigationKey, OpenBinding, ToneChoice,
};
use flashrail_core::commands::store::{ExtensionPreference, Installed, Pinned};
use flashrail_core::commands::system::VoiceStatus;
use flashrail_core::dictation::assets::WhisperModel;
use flashrail_core::dictation::commands::HookState;
use flashrail_core::dictation::engine_update::EngineStanding;
use flashrail_core::dictation::history::{
    Entry as DictationEntry, Range as HistoryRange, Stats as DictationStats,
};
use flashrail_core::dictation::models::{AudioInputDevice, LocalSetupStatus};
use flashrail_core::keysheet::{KeyOwner, KeySection};
use flashrail_core::preferences::{Appearance, Preferences};
use flashrail_core::presenter::Look;
use flashrail_core::quicklinks::store::Quicklink;
use flashrail_core::quicklinks::transfer::Summary as QuicklinkImportSummary;
use flashrail_core::record::contract::{MicList, ProbeResult};
use flashrail_core::settings_index::Setting;
use flashrail_core::snippets::store::Snippet;
use flashrail_core::snippets::transfer::Summary as SnippetImportSummary;
use flashrail_core::status::Trouble;
use flashrail_core::store::updates::Standing as ExtensionUpdatesStanding;
use flashrail_core::system_shortcuts::PrintScreenStatus;
use flashrail_core::timing::Report as TimingReport;
use flashrail_core::update::UpdateState;
use flashrail_core::weather::{Place, Weather};
use flashrail_core::websearch::Engine as SearchEngine;
use flashrail_core::widgets::saved::Saved as SavedCard;
use flashrail_core::zones::Reading as ZoneReading;
use flashrail_native::ui::brain::Answer;
use flashrail_native::ui::launcher::gpui_key_input;
use flashrail_native::ui::settings::brain::{
    FakeSettingsBrain, FakeSettingsState, SettingsBrain, SettingsCall,
};
use flashrail_native::ui::settings::events::SettingsChanges;
use flashrail_native::ui::settings::panels::ai_keys::NamingAt;
use flashrail_native::ui::settings::search::{PanelId, RowAnchor};
use flashrail_native::ui::settings::{intercept_settings_keys, FocusZone, SettingsView};
use flashrail_native::ui::theme::{self, Loaded};
use gpui::{point, px, size, Entity, Focusable, Modifiers, TestAppContext, VisualTestContext};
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
        status: words::status(Some(Verdict::Accepted)),
        status_tone: Tone::Neutral,
        verdict_words: String::new(),
        plan: plan.map(|plan| words::plan_line(plan, false)),
        default_model: None,
        notice: None,
        offers,
        effort: None,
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

/// Wraps [`FakeSettingsBrain`] with per-call async gates on `ai_set_effort` so tests can
/// resolve effort writes out of order without modifying shared test-double files.
struct GatedEffortBrain {
    inner: Arc<FakeSettingsBrain>,
    effort_gates: Arc<Mutex<VecDeque<async_channel::Receiver<()>>>>,
    dispatched: Arc<Mutex<Vec<Option<Effort>>>>,
}

impl GatedEffortBrain {
    fn new(inner: Arc<FakeSettingsBrain>) -> Self {
        Self {
            inner,
            effort_gates: Arc::new(Mutex::new(VecDeque::new())),
            dispatched: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn push_gate(&self) -> async_channel::Sender<()> {
        let (tx, rx) = async_channel::bounded(1);
        self.effort_gates
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push_back(rx);
        tx
    }

    fn dispatched(&self) -> Vec<Option<Effort>> {
        self.dispatched
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }
}

macro_rules! fwd_brain {
    ($(fn $name:ident(&self $(, $arg:ident : $ty:ty)*) -> $ret:ty;)*) => {
        $(
            fn $name(&self $(, $arg : $ty)*) -> $ret {
                self.inner.$name($($arg),*)
            }
        )*
    };
}

impl SettingsBrain for GatedEffortBrain {
    fwd_brain! {
        fn get_preferences(&self) -> Answer<Result<Preferences, String>>;
        fn set_preferences(&self, prefs: Preferences) -> Answer<Result<(), String>>;
        fn patch_preferences(&self, base: Preferences, next: Preferences) -> Answer<Result<Preferences, String>>;
        fn flip_open_binding(&self, binding: OpenBinding) -> Answer<Result<String, String>>;
        fn reset_panel(&self, panel: String) -> Answer<Result<(), String>>;
        fn resettable_panels(&self) -> Answer<Vec<String>>;
        fn export_preferences(&self) -> Answer<Result<Option<String>, String>>;
        fn import_preferences(&self) -> Answer<Result<Option<Imported>, String>>;
        fn list_own_settings(&self) -> Vec<Setting>;
        fn status_troubles(&self) -> Answer<Vec<Trouble>>;
        fn forget_unreadable(&self) -> Answer<()>;
        fn hotkey_conflicts(&self) -> Answer<Vec<String>>;
        fn pick_folder(&self, title: String) -> Answer<Option<String>>;
        fn pick_file(&self, title: String, filter: String, extensions: Vec<String>) -> Answer<Option<String>>;
        fn keyboard_reference(&self) -> Answer<Result<Vec<KeySection>, String>>;
        fn key_owners(&self, accelerator: String) -> Answer<Result<Vec<KeyOwner>, String>>;
        fn navigation_keys(&self) -> Answer<Result<Vec<NavigationKey>, String>>;
        fn action_shortcuts(&self) -> Answer<Result<Vec<ActionShortcut>, String>>;
        fn index_rows(&self, query: String, mode: Option<String>) -> Answer<Result<IndexPage, String>>;
        fn set_alias(&self, command: String, alias: String) -> Answer<Result<Preferences, String>>;
        fn set_command_hotkey(&self, command: String, accelerator: String) -> Answer<Result<Preferences, String>>;
        fn set_hidden(&self, command: String, hidden: bool) -> Answer<Result<Preferences, String>>;
        fn list_drives(&self) -> Answer<Result<Vec<Drive>, String>>;
        fn index_folder(&self, path: String, indexed: bool) -> Answer<Result<Vec<String>, String>>;
        fn search_engines(&self) -> Answer<Result<Vec<SearchEngine>, String>>;
        fn browser_profiles(&self) -> Answer<Result<Vec<KnownBrowser>, String>>;
        fn clipboard_count(&self) -> Answer<Result<i64, String>>;
        fn clipboard_clear(&self, everything: bool) -> Answer<Result<usize, String>>;
        fn list_snippets(&self) -> Answer<Vec<Snippet>>;
        fn save_snippet(&self, snippet: Snippet) -> Answer<Result<(), String>>;
        fn delete_snippet(&self, id: String) -> Answer<Result<(), String>>;
        fn export_snippets(&self) -> Answer<Result<Option<String>, String>>;
        fn import_snippets(&self) -> Answer<Result<Option<SnippetImportSummary>, String>>;
        fn list_quicklinks(&self) -> Answer<Vec<Quicklink>>;
        fn save_quicklink(&self, link: Quicklink) -> Answer<Result<Vec<Quicklink>, String>>;
        fn delete_quicklink(&self, id: String) -> Answer<Result<Vec<Quicklink>, String>>;
        fn export_quicklinks(&self) -> Answer<Result<Option<String>, String>>;
        fn import_quicklinks(&self) -> Answer<Result<Option<QuicklinkImportSummary>, String>>;
        fn quicklink_scheme_to_allow(&self, link: String) -> Option<String>;
        fn emoji_tones(&self) -> Answer<Vec<ToneChoice>>;
        fn find_place(&self, name: String) -> Answer<Result<Place, String>>;
        fn list_record_mics(&self) -> Answer<Result<MicList, String>>;
        fn probe_record_encoder(&self, retry: bool) -> Answer<ProbeResult>;
        fn screenshot_folders(&self) -> Answer<(String, String)>;
        fn is_recording_active(&self) -> Answer<bool>;
        fn print_screen_status(&self) -> Answer<PrintScreenStatus>;
        fn open_print_screen_settings(&self, uri: String) -> Answer<Result<(), String>>;
        fn retry_hotkey_conflicts(&self) -> Answer<Vec<String>>;
        fn ai_known(&self) -> Vec<AiOffer>;
        fn ai_hello(&self) -> Answer<Result<HelloHere, String>>;
        fn ai_models(&self, provider: Provider) -> Answer<Result<Vec<AiModel>, String>>;
        fn ai_usage(&self) -> Answer<Vec<Usage>>;
        fn ai_usage_reset(&self, provider: String) -> Answer<Vec<Usage>>;
        fn ai_add_key(&self, text: String, service: Option<Service>) -> Answer<KeyCheck>;
        fn ai_add_keys(&self, text: String) -> Answer<Vec<KeyCheck>>;
        fn ai_add_key_unchecked(&self, text: String, service: Option<Service>) -> Answer<KeyCheck>;
        fn ai_add_custom(&self, name: String, address: String, key: Option<String>) -> Answer<KeyCheck>;
        fn ai_add_local(&self, service: Service) -> Answer<KeyCheck>;
        fn ai_cancel_key_check(&self) -> ();
        fn ai_remove_key(&self, id: String) -> Answer<Result<String, String>>;
        fn ai_rename_key(&self, id: String, name: String) -> Answer<Result<String, String>>;
        fn ai_replace_key(&self, new_id: String, old_id: String) -> Answer<Result<String, String>>;
        fn ai_set_default(&self, id: String, model: String) -> Answer<Result<String, String>>;
        fn ai_set_instructions(&self, text: String) -> Answer<Result<String, String>>;
        fn ai_set_plan(&self, id: String, plan: PlanChoice) -> Answer<()>;
        fn ai_set_address(&self, id: String, url: String) -> Answer<Result<(), String>>;
        fn ai_set_model_id(&self, id: String, model: String) -> Answer<Result<(), String>>;
        fn ai_check_again(&self, id: String) -> Answer<KeyCard>;
        fn ai_keys(&self) -> Answer<Vec<KeyCard>>;
        fn ai_spending(&self) -> Answer<Spending>;
        fn ai_surface_opened(&self, surface: AiSurface) -> ();
        fn open_url(&self, url: String) -> Answer<Result<(), String>>;
        fn open_ask(&self) -> Answer<Result<(), String>>;
        fn welcome(&self) -> Answer<Option<flashrail_core::welcome::Welcome>>;
        fn open_launcher(&self, command: Option<String>) -> ();
        fn can_open_ask(&self) -> bool;
        fn list_audio_input_devices(&self) -> Answer<Result<Vec<AudioInputDevice>, String>>;
        fn list_whisper_models(&self) -> Answer<Vec<WhisperModel>>;
        fn get_local_dictation_status(&self) -> Answer<LocalSetupStatus>;
        fn install_local_dictation(&self, model_id: String) -> Answer<Result<(), String>>;
        fn stop_local_dictation_install(&self) -> Answer<bool>;
        fn check_whisper_engine(&self, force: bool) -> Answer<EngineStanding>;
        fn update_whisper_engine(&self, retry: bool) -> Answer<Result<(), String>>;
        fn remove_whisper_model(&self, model_id: String) -> Answer<Result<bool, String>>;
        fn stop_whisper_server(&self) -> Answer<()>;
        fn unload_local_dictation(&self) -> Answer<()>;
        fn dictation_hook_state(&self) -> Answer<HookState>;
        fn reset_dictation_hook(&self) -> Answer<()>;
        fn dictation_history(&self) -> Answer<Vec<DictationEntry>>;
        fn dictation_stats(&self, range: HistoryRange) -> Answer<DictationStats>;
        fn forget_transcription(&self, at: i64) -> Answer<Result<bool, String>>;
        fn clear_dictation_history(&self) -> Answer<Result<usize, String>>;
        fn piper_voices(&self) -> Answer<Vec<VoiceStatus>>;
        fn install_piper_voice(&self, voice: String) -> Answer<Result<(), String>>;
        fn remove_piper_voice(&self, voice: String) -> Answer<Result<bool, String>>;
        fn speak_sample(&self, text: String) -> Answer<Result<(), String>>;
        fn speak_piper_sample(&self, voice: String, text: String) -> Answer<Result<(), String>>;
        fn installed_extensions(&self) -> Answer<Result<Vec<Installed>, String>>;
        fn installed_widgets(&self) -> Answer<Vec<flashrail_core::widgets::installed::WidgetRecord>>;
        fn world_clock_readings(&self) -> Answer<Result<Vec<(String, Option<ZoneReading>)>, String>>;
        fn weather_now(&self) -> Answer<Result<Weather, String>>;
        fn media_now(&self) -> Answer<flashrail_native::ui::media::Read>;
        fn saved_cards(&self, ids: Vec<String>) -> Answer<Vec<(String, SavedCard)>>;
        fn card_picture(&self, url: String) -> Answer<Option<(Vec<u8>, String)>>;
        fn own_picture(&self, path: String) -> Answer<Option<(Vec<u8>, String)>>;
        fn store_pins(&self) -> Answer<Result<Vec<Pinned>, String>>;
        fn store_uninstall(&self, extension: String) -> Answer<Result<String, String>>;
        fn extension_resources(&self) -> Answer<Result<Vec<ExtensionCost>, String>>;
        fn extension_grants(&self) -> Answer<Vec<GrantedTo>>;
        fn grant_extension_permission(&self, extension: String, capability: Capability) -> Answer<Result<(), String>>;
        fn revoke_extension_grant(&self, extension: String, capability: Capability) -> Answer<()>;
        fn extension_preferences(&self, extension: String) -> Answer<Result<Vec<ExtensionPreference>, String>>;
        fn set_extension_preference(&self, extension: String, command: String, name: String, value: serde_json::Value) -> Answer<Result<(), String>>;
        fn extension_updates(&self) -> Answer<Result<ExtensionUpdatesStanding, String>>;
        fn check_extension_updates(&self, force: bool) -> Answer<()>;
        fn apply_extension_updates(&self, extension: Option<String>) -> Answer<Result<(), String>>;
        fn mcp_tools(&self, name: String, command: String, args: Vec<String>) -> Answer<Result<Vec<McpTool>, String>>;
        fn automations(&self) -> Answer<Result<Vec<AutomationRow>, String>>;
        fn schedulable(&self) -> Answer<Vec<AutomationOffer>>;
        fn schedule(&self, trigger: Trigger) -> Answer<Result<String, String>>;
        fn unschedule(&self, name: String) -> Answer<Result<(), String>>;
        fn diagnostics(&self) -> Answer<Result<Diagnostics, String>>;
        fn timings(&self) -> Answer<TimingReport>;
        fn rebuild_index(&self) -> Answer<()>;
        fn clear_usage_history(&self) -> Answer<Result<(), String>>;
        fn open_data_folder(&self) -> Answer<Result<(), String>>;
        fn open_log(&self) -> Answer<Result<(), String>>;
        fn export_diagnostics(&self) -> Answer<Result<String, String>>;
        fn activity(&self) -> Answer<Vec<flashrail_core::activity::Done>>;
        fn undo_activity(&self, id: u64) -> Answer<Result<String, String>>;
        fn clear_activity(&self) -> Answer<()>;
        fn update_state(&self) -> Answer<UpdateState>;
        fn check_for_update(&self, force: bool) -> Answer<()>;
        fn install_update(&self) -> Answer<Result<(), String>>;
        fn restart_for_update(&self) -> Answer<Result<(), String>>;
    }

    fn ai_set_effort(
        &self,
        conversation: Option<String>,
        effort: Option<Effort>,
    ) -> Answer<Result<Vec<AiSummary>, String>> {
        self.dispatched
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(effort);
        let gate = self
            .effort_gates
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .pop_front();
        let inner = self.inner.clone();
        Box::pin(async move {
            if let Some(rx) = gate {
                let _ = rx.recv().await;
            }
            inner.ai_set_effort(conversation, effort).await
        })
    }
}

fn quiet_prefs() -> Preferences {
    let mut prefs = Preferences::default();
    prefs.hotkey.open.clear();
    prefs.hotkey.switcher.clear();
    prefs.hotkey.capture.clear();
    prefs.hotkey.capture_screen.clear();
    prefs.bindings.clear();
    prefs.snippets.expand_keywords = false;
    prefs.taps.modifier = None;
    prefs.hyper.key = None;
    prefs
}

#[gpui::test]
fn effort_row_renders_cost_and_serializes_out_of_order_clicks(cx: &mut TestAppContext) {
    let inner = Arc::new(FakeSettingsBrain::new());
    inner.with_state(|s| {
        s.prefs = quiet_prefs();
        s.prefs.ai.provider = "google".to_string();
        s.prefs.ai.providers = vec![provider("google", "gemini-3.8-flash")];
        let mut google = google_card();
        google.effort = Some(effort_band(Some(Effort::Medium)));
        s.ai_cards = vec![google];
        s.ai_spending = spending("About 3¢ so far");
    });
    let gated = Arc::new(GatedEffortBrain::new(inner.clone()));
    let look = Look::of(&Appearance::default());
    cx.update(|cx| {
        gpui_kit::init(cx);
        theme::apply(look, Loaded::default(), cx);
    });
    let face = theme::typeface(look.font, Loaded::default());
    let brain_dyn: Arc<dyn SettingsBrain> = gated.clone();
    let (view, vcx) = cx.add_window_view(|window, cx| {
        let mut view = SettingsView::new(brain_dyn, look, face, true, window, cx);
        view.read_keys_with(gpui_key_input);
        view
    });
    vcx.update(|_, cx| intercept_settings_keys(&view, |_| true, cx));
    vcx.simulate_resize(size(px(1240.0), px(2600.0)));
    vcx.run_until_parked();
    let mut ai = Ai {
        view,
        cx: vcx,
        brain: inner,
    };
    ai.cx.update(|window, cx| {
        ai.view
            .update(cx, |view, cx| view.select_panel(PanelId::Ai, None, window, cx))
    });
    ai.draw();

    assert!(
        ai.cx.debug_bounds("ai-effort-cost-google").is_some(),
        "band.cost line is rendered inside the effort row"
    );

    let seg = ai
        .cx
        .debug_bounds("ai-effort-segmented-google")
        .expect("effort segmented control is drawn");
    let low_click = point(seg.left() + px(10.0), seg.center().y);
    let high_click = point(seg.right() - px(10.0), seg.center().y);

    let release_first = gated.push_gate();
    let release_second = gated.push_gate();

    ai.cx.simulate_click(low_click, Modifiers::none());
    ai.draw();
    assert_eq!(gated.dispatched(), vec![Some(Effort::Low)]);
    let shown_after_low = ai.view.read_with(&*ai.cx, |view, _| {
        view.ai_keys().cards[0]
            .effort
            .as_ref()
            .and_then(|band| band.shown)
    });
    assert_eq!(shown_after_low, Some(Effort::Low));

    ai.cx.simulate_click(high_click, Modifiers::none());
    ai.draw();
    assert_eq!(
        gated.dispatched(),
        vec![Some(Effort::Low)],
        "second click queues while first ai_set_effort is in flight"
    );
    let shown_after_high = ai.view.read_with(&*ai.cx, |view, _| {
        view.ai_keys().cards[0]
            .effort
            .as_ref()
            .and_then(|band| band.shown)
    });
    assert_eq!(
        shown_after_high,
        Some(Effort::High),
        "optimistic update shows the latest level immediately"
    );

    // Release the second gate before the first so an unserialized implementation would resolve
    // High first and then overwrite it with Low when the earlier future finishes.
    release_second.try_send(()).expect("second gate accepts");
    ai.draw();
    release_first.try_send(()).expect("first gate accepts");
    ai.draw();

    assert_eq!(
        gated.dispatched(),
        vec![Some(Effort::Low), Some(Effort::High)]
    );
    let final_shown = ai.view.read_with(&*ai.cx, |view, _| {
        view.ai_keys().cards[0]
            .effort
            .as_ref()
            .and_then(|band| band.shown)
    });
    assert_eq!(
        final_shown,
        Some(Effort::High),
        "rapid clicks end on the last level clicked"
    );
    assert_eq!(
        ai.brain.prefs().ai.providers[0].effort,
        Some(Effort::High),
        "persisted effort matches the last level clicked"
    );
}

#[gpui::test]
fn instructions_footer_keeps_zero_layout_jump_and_panel_switch_flushes_dirty(
    cx: &mut TestAppContext,
) {
    let mut ai = open(cx, |_| {});
    let searx_idle = ai
        .cx
        .debug_bounds("ai-searxng-input")
        .expect("SearXNG input is drawn")
        .origin
        .y;
    let hello_idle = ai
        .cx
        .debug_bounds("switch-knob-ai-windows-hello")
        .expect("Windows Hello toggle is drawn")
        .origin
        .y;

    ai.set_instructions("Keep answers short.");
    assert!(ai.cx.debug_bounds("ai-save-instructions").is_some());
    let searx_dirty = ai
        .cx
        .debug_bounds("ai-searxng-input")
        .expect("SearXNG input stays drawn")
        .origin
        .y;
    let hello_dirty = ai
        .cx
        .debug_bounds("switch-knob-ai-windows-hello")
        .expect("Windows Hello toggle stays drawn")
        .origin
        .y;
    assert_eq!(f32::from(searx_dirty - searx_idle), 0.0);
    assert_eq!(f32::from(hello_dirty - hello_idle), 0.0);

    ai.click("ai-save-instructions");
    assert!(ai.cx.debug_bounds("ai-instructions-saved").is_some());
    let searx_saved = ai
        .cx
        .debug_bounds("ai-searxng-input")
        .expect("SearXNG input stays drawn")
        .origin
        .y;
    let hello_saved = ai
        .cx
        .debug_bounds("switch-knob-ai-windows-hello")
        .expect("Windows Hello toggle stays drawn")
        .origin
        .y;
    assert_eq!(f32::from(searx_saved - searx_idle), 0.0);
    assert_eq!(f32::from(hello_saved - hello_idle), 0.0);

    ai.set_instructions("Keep answers short and direct.");
    ai.instructions_event(InputEvent::Blur);
    let searx_blur = ai
        .cx
        .debug_bounds("ai-searxng-input")
        .expect("SearXNG input stays drawn")
        .origin
        .y;
    let hello_blur = ai
        .cx
        .debug_bounds("switch-knob-ai-windows-hello")
        .expect("Windows Hello toggle stays drawn")
        .origin
        .y;
    assert_eq!(f32::from(searx_blur - searx_idle), 0.0);
    assert_eq!(f32::from(hello_blur - hello_idle), 0.0);

    ai.set_instructions("Prefer metric units.");
    assert!(ai
        .view
        .read_with(&*ai.cx, |view, _| view.ai_keys().instructions.dirty));
    ai.cx.update(|window, cx| {
        ai.view.update(cx, |view, cx| {
            view.select_panel(PanelId::General, None, window, cx)
        })
    });
    ai.draw();

    assert!(
        ai.calls()
            .contains(&SettingsCall::AiSetInstructions("Prefer metric units.".into())),
        "switching away from PanelId::Ai flushes dirty Instructions via ai_set_instructions"
    );
    assert_eq!(ai.brain.prefs().ai.instructions, "Prefer metric units.");
    assert!(!ai
        .view
        .read_with(&*ai.cx, |view, _| view.ai_keys().instructions.dirty));
}

#[gpui::test]
fn search_finds_ai_instructions_and_effort(cx: &mut TestAppContext) {
    let mut ai = open(cx, |s| {
        let mut google = google_card();
        google.effort = Some(effort_band(Some(Effort::Medium)));
        s.ai_cards = vec![google];
    });

    let instructions_first = ai.cx.update(|window, cx| {
        ai.view.update(cx, |view, cx| {
            view.select_panel(PanelId::General, None, window, cx);
            view.set_search_query_for_preview("instructions", window, cx);
            let matches = view.search_matches();
            let hit = matches
                .iter()
                .find(|m| m.panel == PanelId::Ai && m.anchor == Some(RowAnchor::AiInstructions))
                .cloned();
            view.commit_search_selection(window, cx);
            hit
        })
    });
    ai.draw();
    assert!(
        instructions_first.is_some(),
        "searching 'instructions' returns AI Chat RowAnchor::AiInstructions"
    );
    assert_eq!(
        ai.view.read_with(&*ai.cx, |view, _| (
            view.active_panel(),
            view.highlighted_anchor()
        )),
        (PanelId::Ai, Some(RowAnchor::AiInstructions))
    );

    let effort_first = ai.cx.update(|window, cx| {
        ai.view.update(cx, |view, cx| {
            view.select_panel(PanelId::General, None, window, cx);
            view.set_search_query_for_preview("effort", window, cx);
            let matches = view.search_matches();
            let hit = matches
                .iter()
                .find(|m| m.panel == PanelId::Ai && m.anchor == Some(RowAnchor::AiEffort))
                .cloned();
            view.commit_search_selection(window, cx);
            hit
        })
    });
    ai.draw();
    assert!(
        effort_first.is_some(),
        "searching 'effort' returns AI Chat RowAnchor::AiEffort"
    );
    assert_eq!(
        ai.view.read_with(&*ai.cx, |view, _| (
            view.active_panel(),
            view.highlighted_anchor()
        )),
        (PanelId::Ai, Some(RowAnchor::AiEffort))
    );

    for (query, expected) in [
        ("system prompt", RowAnchor::AiInstructions),
        ("thinking", RowAnchor::AiEffort),
        ("reasoning", RowAnchor::AiEffort),
    ] {
        let found = ai.cx.update(|window, cx| {
            ai.view.update(cx, |view, cx| {
                view.set_search_query_for_preview(query, window, cx);
                view.search_matches()
                    .into_iter()
                    .any(|m| m.panel == PanelId::Ai && m.anchor == Some(expected))
            })
        });
        assert!(found, "keyword '{query}' finds {expected:?}");
    }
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
