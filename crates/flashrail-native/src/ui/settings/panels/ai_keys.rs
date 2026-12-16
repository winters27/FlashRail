//! Settings > AI's keys and spending: the paste field and its verdict, one card per key with its
//! plan line, model list and Advanced fields, the ways to add a model without a key, and the
//! Spending totals. Every word drawn here comes from the core's catalog commands.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use flashrail_core::ai::catalog::recognize;
use flashrail_core::ai::catalog::{
    words, Group, KeyButton, KeyCard, KeyCheck, ModelOffer, PlanButton, PlanChoice, Service,
    Spending, Surface as AiSurface, Tone, Verdict,
};
use flashrail_core::preferences::Preferences;
use gpui_kit::base::input::{InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    canvas, div, img, point, px, AnyElement, App, AppContext, ClickEvent, Context, Div, Entity,
    FontWeight, Hsla, ImageSource, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Subscription, WeakEntity, Window,
};

use crate::ui::extension::icon::render_phosphor_mark;
use crate::ui::guard::{guard, polled};
use crate::ui::settings::controls::{
    confirm_button, disclosure_group, disclosure_row, focus_ring_shadows, register_kbd_control,
    section, section_with_footer, text_field, CONTROL_RADIUS, ROW_PAD_X,
};
use crate::ui::settings::search::RowAnchor;
use crate::ui::settings::tokens::SettingsTokens;
use crate::ui::settings::SettingsView;

const TITLE_TEXT: f32 = 13.0;
const BODY_TEXT: f32 = 12.0;
const HINT_TEXT: f32 = 11.5;
const MARK_SIZE: f32 = 16.0;
const GLYPH_SIZE: f32 = 12.0;
const MODEL_ROW_HEIGHT: f32 = 44.0;
const MAIN_ROWS_SHOWN: usize = 8;
const CHECKING_LONG_AFTER: Duration = Duration::from_secs(4);

/// One request to the core that answers with a [`KeyCheck`].
#[derive(Clone, Debug, PartialEq)]
pub enum Run {
    Check {
        text: String,
        service: Option<Service>,
        replace: bool,
    },
    Unchecked {
        text: String,
        service: Option<Service>,
    },
    Custom {
        name: String,
        address: String,
        key: Option<String>,
    },
    Local(Service),
}

impl Run {
    fn pasted(&self) -> Option<(&str, Option<Service>)> {
        match self {
            Run::Check { text, service, .. } | Run::Unchecked { text, service } => {
                Some((text.as_str(), *service))
            }
            Run::Custom { .. } | Run::Local(_) => None,
        }
    }

    fn service(&self) -> Option<Service> {
        match self {
            Run::Check { text, service, .. } | Run::Unchecked { text, service } => {
                service.or_else(|| recognize::recognize(text).service)
            }
            Run::Custom { .. } => Some(Service::Custom),
            Run::Local(service) => Some(*service),
        }
    }
}

/// A check still waiting for its answer.
#[derive(Clone, Debug, PartialEq)]
pub struct Checking {
    pub run: Run,
    pub long: bool,
}

/// A key card's Advanced fields, made when the disclosure first opens.
pub struct Advanced {
    pub address: Entity<InputState>,
    pub model: Entity<InputState>,
    pub address_typed: bool,
    pub model_typed: bool,
    pub error: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

/// Settings > AI's key state.
pub struct KeysState {
    pub cards: Vec<KeyCard>,
    pub cards_loaded: bool,
    pub spending: Spending,
    pub paste: Entity<InputState>,
    pub revealed: bool,
    seen: String,
    pub checking: Option<Checking>,
    last_checked: Option<String>,
    pub check: Option<KeyCheck>,
    last_run: Option<Run>,
    pub choosing_service: bool,
    pub note: Option<String>,
    pub open: HashSet<String>,
    pub advanced: HashMap<String, Advanced>,
    pub pending_card: Option<String>,
    pub opened_card: Option<String>,
    card_offsets: Rc<RefCell<HashMap<String, f32>>>,
    pub custom_open: bool,
    pub custom_name: Entity<InputState>,
    pub custom_address: Entity<InputState>,
    pub custom_key: Entity<InputState>,
    pub custom_revealed: bool,
    pub verdict_first_control: Option<usize>,
    token: u64,
}

impl KeysState {
    /// The paste field and the custom form's fields; the paste field's events reach
    /// [`paste_event`] through the subscription returned beside it.
    pub fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> (Self, Subscription) {
        let paste = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(words::paste_placeholder())
                .masked(true)
        });
        let custom_name = cx.new(|cx| InputState::new(window, cx).placeholder("Name"));
        let custom_address =
            cx.new(|cx| InputState::new(window, cx).placeholder("https://example.com/v1"));
        let custom_key = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("API key (optional)")
                .masked(true)
        });
        let subscription = cx.subscribe_in(
            &paste,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, window, cx| {
                guard("settings ai paste field", || paste_event(view, event, window, cx))
            },
        );
        (
            Self {
                cards: Vec::new(),
                cards_loaded: false,
                spending: Spending::default(),
                paste,
                revealed: false,
                seen: String::new(),
                checking: None,
                last_checked: None,
                check: None,
                last_run: None,
                choosing_service: false,
                note: None,
                open: HashSet::new(),
                advanced: HashMap::new(),
                pending_card: None,
                opened_card: None,
                card_offsets: Rc::new(RefCell::new(HashMap::new())),
                custom_open: false,
                custom_name,
                custom_address,
                custom_key,
                custom_revealed: false,
                verdict_first_control: None,
                token: 0,
            },
            subscription,
        )
    }

    /// Whether the disclosure `key` is open.
    pub fn is_open(&self, key: &str) -> bool {
        self.open.contains(key)
    }
}

fn disclosure_key(provider_id: &str, part: &str) -> String {
    format!("{provider_id}:{part}")
}

fn on_view(
    weak: &WeakEntity<SettingsView>,
    act: impl Fn(&mut SettingsView, &mut Window, &mut Context<SettingsView>) + 'static,
) -> impl Fn(&mut Window, &mut App) + 'static {
    let weak = weak.clone();
    move |window, cx| {
        if let Some(view) = weak.upgrade() {
            view.update(cx, |view, cx| act(view, window, cx));
        }
    }
}

/// What the paste field's events start (R19, R29).
pub fn paste_event(
    view: &mut SettingsView,
    event: &InputEvent,
    window: &mut Window,
    cx: &mut Context<SettingsView>,
) {
    let text = view.panels.ai.paste.read(cx).value().to_string();
    match event {
        InputEvent::Change => {
            let before = std::mem::replace(&mut view.panels.ai.seen, text.clone());
            if text.trim().is_empty() {
                let state = &mut view.panels.ai;
                if state.checking.take().is_some() {
                    view.brain.ai_cancel_key_check();
                }
                state.token += 1;
                state.check = None;
                state.choosing_service = false;
                state.last_checked = None;
                cx.notify();
                return;
            }
            let pasted = text.chars().count() > before.chars().count() + 1;
            if pasted || recognize::screen(&text).is_some() {
                check_pasted(view, &text, window, cx);
            }
        }
        InputEvent::PressEnter { .. } | InputEvent::Blur => {
            if !text.trim().is_empty() {
                check_pasted(view, &text, window, cx);
            }
        }
        InputEvent::Focus => {}
    }
}

fn check_pasted(
    view: &mut SettingsView,
    text: &str,
    window: &mut Window,
    cx: &mut Context<SettingsView>,
) {
    let trimmed = text.trim().to_string();
    let state = &view.panels.ai;
    let in_flight = state
        .checking
        .as_ref()
        .and_then(|checking| checking.run.pasted())
        .is_some_and(|(held, _)| held == trimmed);
    if in_flight || state.last_checked.as_deref() == Some(trimmed.as_str()) {
        return;
    }
    run(
        view,
        Run::Check {
            text: trimmed,
            service: None,
            replace: false,
        },
        window,
        cx,
    );
}

/// Sends `run` to the core and shows its answer when it is still the newest.
pub fn run(view: &mut SettingsView, run: Run, window: &mut Window, cx: &mut Context<SettingsView>) {
    let brain = view.brain.clone();
    let state = &mut view.panels.ai;
    state.token += 1;
    let token = state.token;
    state.checking = Some(Checking {
        run: run.clone(),
        long: false,
    });
    state.check = None;
    state.choosing_service = false;
    state.note = None;
    let answer = match run.clone() {
        Run::Check {
            text,
            service,
            replace,
        } => brain.ai_add_key(text, service, replace),
        Run::Unchecked { text, service } => brain.ai_add_key_unchecked(text, service),
        Run::Custom { name, address, key } => brain.ai_add_custom(name, address, key),
        Run::Local(service) => brain.ai_add_local(service),
    };
    cx.spawn_in(window, async move |weak, cx| {
        polled("settings ai key check", async move {
            let check = answer.await;
            let _ = weak.update_in(cx, |view, window, cx| {
                finish(view, token, run, check, window, cx)
            });
        })
        .await
    })
    .detach();
    cx.spawn(async move |weak, cx| {
        polled("settings ai key check long", async move {
            cx.background_executor().timer(CHECKING_LONG_AFTER).await;
            let _ = weak.update(cx, |view, cx| {
                let state = &mut view.panels.ai;
                if state.token == token {
                    if let Some(checking) = state.checking.as_mut() {
                        checking.long = true;
                        cx.notify();
                    }
                }
            });
        })
        .await
    })
    .detach();
    cx.notify();
}

fn finish(
    view: &mut SettingsView,
    token: u64,
    run: Run,
    check: KeyCheck,
    window: &mut Window,
    cx: &mut Context<SettingsView>,
) {
    let state = &mut view.panels.ai;
    if state.token != token {
        return;
    }
    state.checking = None;
    if check.verdict == Verdict::Superseded {
        cx.notify();
        return;
    }
    let from_paste = run.pasted().is_some();
    if let Some((text, _)) = run.pasted() {
        state.last_checked = Some(text.to_string());
    }
    state.choosing_service = check.verdict == Verdict::NeedService;
    state.last_run = Some(run.clone());
    let saved = check.saved;
    state.check = Some(check);
    if saved {
        if from_paste {
            clear_paste(view, window, cx);
        }
        if matches!(run, Run::Custom { .. }) {
            clear_custom(view, window, cx);
        }
        refresh_keys(view, cx);
        refresh_spending(view, cx);
    } else if from_paste {
        view.panels
            .ai
            .paste
            .update(cx, |field, cx| field.select_all(window, cx));
    }
    cx.notify();
}

fn clear_paste(view: &mut SettingsView, window: &mut Window, cx: &mut Context<SettingsView>) {
    let state = &mut view.panels.ai;
    state.seen.clear();
    state.revealed = false;
    state.paste.update(cx, |field, cx| {
        field.set_value("", window, cx);
        field.set_masked(true, window, cx);
    });
}

fn clear_custom(view: &mut SettingsView, window: &mut Window, cx: &mut Context<SettingsView>) {
    let state = &mut view.panels.ai;
    state.custom_open = false;
    state.custom_revealed = false;
    for field in [
        state.custom_name.clone(),
        state.custom_address.clone(),
        state.custom_key.clone(),
    ] {
        field.update(cx, |field, cx| field.set_value("", window, cx));
    }
    state
        .custom_key
        .update(cx, |field, cx| field.set_masked(true, window, cx));
}

/// Reads every key's card again.
pub fn refresh_keys(view: &SettingsView, cx: &mut Context<SettingsView>) {
    let brain = view.brain.clone();
    cx.spawn(async move |weak, cx| {
        polled("settings ai keys", async move {
            let cards = brain.ai_keys().await;
            let _ = weak.update(cx, |view, cx| {
                let state = &mut view.panels.ai;
                state.cards = cards;
                state.cards_loaded = true;
                cx.notify();
            });
        })
        .await
    })
    .detach();
}

/// Reads the spending totals again.
pub fn refresh_spending(view: &SettingsView, cx: &mut Context<SettingsView>) {
    let brain = view.brain.clone();
    cx.spawn(async move |weak, cx| {
        polled("settings ai spending", async move {
            let spending = brain.ai_spending().await;
            let _ = weak.update(cx, |view, cx| {
                view.panels.ai.spending = spending;
                cx.notify();
            });
        })
        .await
    })
    .detach();
}

/// The AI panel was shown: its cards and spending are read, and the core may list keys again.
pub fn shown(view: &SettingsView, cx: &mut Context<SettingsView>) {
    view.brain.ai_surface_opened(AiSurface::Settings);
    refresh_keys(view, cx);
    refresh_spending(view, cx);
}

fn press_key_button(
    view: &mut SettingsView,
    button: &KeyButton,
    window: &mut Window,
    cx: &mut Context<SettingsView>,
) {
    let last = view.panels.ai.last_run.clone();
    let pasted = last
        .as_ref()
        .and_then(Run::pasted)
        .map(|(text, service)| (text.to_string(), service));
    match button {
        KeyButton::CheckAgain => {
            if let Some(again) = last {
                run(view, again, window, cx);
            }
        }
        KeyButton::SaveAnyway => {
            if let Some((text, service)) = pasted {
                run(view, Run::Unchecked { text, service }, window, cx);
            }
        }
        KeyButton::Replace => {
            if let Some((text, service)) = pasted {
                run(
                    view,
                    Run::Check {
                        text,
                        service,
                        replace: true,
                    },
                    window,
                    cx,
                );
            }
        }
        KeyButton::KeepOld => {
            view.panels.ai.check = None;
            clear_paste(view, window, cx);
            cx.notify();
        }
        KeyButton::ChooseService => {
            view.panels.ai.choosing_service = true;
            cx.notify();
        }
        KeyButton::OpenChat => {
            let brain = view.brain.clone();
            cx.spawn(async move |weak, cx| {
                polled("settings ai open chat", async move {
                    let res = brain.open_ask().await;
                    let _ = weak.update(cx, |view, cx| {
                        if let Err(err) = res {
                            view.panels.ai_error = Some(err.into());
                            cx.notify();
                        }
                    });
                })
                .await
            })
            .detach();
        }
        KeyButton::UseForNewChats { .. } => {}
    }
}

fn choose_service(
    view: &mut SettingsView,
    service: Option<Service>,
    window: &mut Window,
    cx: &mut Context<SettingsView>,
) {
    let text = view
        .panels
        .ai
        .last_run
        .as_ref()
        .and_then(Run::pasted)
        .map(|(text, _)| text.to_string())
        .unwrap_or_else(|| view.panels.ai.paste.read(cx).value().trim().to_string());
    match service {
        Some(service) => run(
            view,
            Run::Check {
                text,
                service: Some(service),
                replace: false,
            },
            window,
            cx,
        ),
        None => {
            let state = &mut view.panels.ai;
            state.custom_open = true;
            state.choosing_service = false;
            state
                .custom_key
                .update(cx, |field, cx| field.set_value(text, window, cx));
            cx.notify();
        }
    }
}

fn submit_custom(view: &mut SettingsView, window: &mut Window, cx: &mut Context<SettingsView>) {
    let state = &view.panels.ai;
    let name = state.custom_name.read(cx).value().trim().to_string();
    let address = state.custom_address.read(cx).value().trim().to_string();
    let key = state.custom_key.read(cx).value().trim().to_string();
    run(
        view,
        Run::Custom {
            name,
            address,
            key: (!key.is_empty()).then_some(key),
        },
        window,
        cx,
    );
}

fn after_change(
    view: &SettingsView,
    label: &'static str,
    answer: crate::ui::brain::Answer<Result<(), String>>,
    cx: &mut Context<SettingsView>,
) {
    let brain = view.brain.clone();
    cx.spawn(async move |weak, cx| {
        polled(label, async move {
            let res = answer.await;
            let cards = brain.ai_keys().await;
            let _ = weak.update(cx, |view, cx| {
                if let Err(err) = res {
                    view.panels.ai_error = Some(err.into());
                }
                view.panels.ai.cards = cards;
                cx.notify();
            });
        })
        .await
    })
    .detach();
}

fn set_default(
    view: &mut SettingsView,
    provider_id: String,
    model: String,
    cx: &mut Context<SettingsView>,
) {
    view.panels.ai_error = None;
    let answer = view.brain.ai_set_default(provider_id, model);
    after_change(view, "settings ai set default", answer, cx);
}

fn set_plan(view: &mut SettingsView, provider_id: String, plan: PlanChoice, cx: &mut Context<SettingsView>) {
    let brain = view.brain.clone();
    cx.spawn(async move |weak, cx| {
        polled("settings ai set plan", async move {
            brain.ai_set_plan(provider_id, plan).await;
            let cards = brain.ai_keys().await;
            let _ = weak.update(cx, |view, cx| {
                view.panels.ai.cards = cards;
                cx.notify();
            });
        })
        .await
    })
    .detach();
}

fn open_url(view: &SettingsView, url: String, cx: &mut Context<SettingsView>) {
    let answer = view.brain.open_url(url);
    cx.spawn(async move |weak, cx| {
        polled("settings ai open link", async move {
            if let Err(err) = answer.await {
                let _ = weak.update(cx, |view, cx| {
                    view.panels.ai_error = Some(err.into());
                    cx.notify();
                });
            }
        })
        .await
    })
    .detach();
}

fn check_card_again(view: &mut SettingsView, provider_id: String, cx: &mut Context<SettingsView>) {
    let brain = view.brain.clone();
    cx.spawn(async move |weak, cx| {
        polled("settings ai check card again", async move {
            let card = brain.ai_check_again(provider_id).await;
            let _ = weak.update(cx, |view, cx| {
                let cards = &mut view.panels.ai.cards;
                match cards.iter_mut().find(|held| held.provider_id == card.provider_id) {
                    Some(held) => *held = card,
                    None => cards.push(card),
                }
                cx.notify();
            });
        })
        .await
    })
    .detach();
}

fn remove_key(view: &mut SettingsView, provider_id: String, cx: &mut Context<SettingsView>) {
    let brain = view.brain.clone();
    cx.spawn(async move |weak, cx| {
        polled("settings ai remove key", async move {
            let res = brain.ai_remove_key(provider_id.clone()).await;
            let cards = brain.ai_keys().await;
            let _ = weak.update(cx, |view, cx| {
                let state = &mut view.panels.ai;
                state.cards = cards;
                state.advanced.remove(&provider_id);
                match res {
                    Ok(said) => {
                        state.check = None;
                        state.note = (!said.is_empty()).then_some(said);
                    }
                    Err(err) => view.panels.ai_error = Some(err.into()),
                }
                cx.notify();
            });
        })
        .await
    })
    .detach();
}

fn reset_spending(view: &mut SettingsView, provider_id: String, cx: &mut Context<SettingsView>) {
    let brain = view.brain.clone();
    cx.spawn(async move |weak, cx| {
        polled("settings ai reset spending", async move {
            let _ = brain.ai_usage_reset(provider_id).await;
            let spending = brain.ai_spending().await;
            let _ = weak.update(cx, |view, cx| {
                view.panels.ai.spending = spending;
                cx.notify();
            });
        })
        .await
    })
    .detach();
}

/// Opens or closes the disclosure `key`.
pub fn toggle(view: &mut SettingsView, key: String, cx: &mut Context<SettingsView>) {
    let open = &mut view.panels.ai.open;
    if !open.remove(&key) {
        open.insert(key);
    }
    cx.notify();
}

/// Opens a card's Advanced fields, making them the first time.
pub fn open_advanced(
    view: &mut SettingsView,
    provider_id: &str,
    window: &mut Window,
    cx: &mut Context<SettingsView>,
) {
    view.panels
        .ai
        .open
        .insert(disclosure_key(provider_id, "advanced"));
    if !view.panels.ai.advanced.contains_key(provider_id) {
        let held = view
            .prefs
            .ai
            .providers
            .iter()
            .find(|held| held.id == provider_id)
            .cloned()
            .unwrap_or_default();
        let advanced = make_advanced(provider_id, &held.base_url, &held.model, window, cx);
        view.panels
            .ai
            .advanced
            .insert(provider_id.to_string(), advanced);
    }
    cx.notify();
}

fn make_advanced(
    provider_id: &str,
    address: &str,
    model: &str,
    window: &mut Window,
    cx: &mut Context<SettingsView>,
) -> Advanced {
    let address_field = cx.new(|cx| {
        let mut field = InputState::new(window, cx).placeholder("https://example.com/v1");
        field.set_value(address.to_string(), window, cx);
        field
    });
    let model_field = cx.new(|cx| {
        let mut field = InputState::new(window, cx).placeholder("Model ID");
        field.set_value(model.to_string(), window, cx);
        field
    });
    let for_address = provider_id.to_string();
    let for_model = provider_id.to_string();
    let address_sub = cx.subscribe_in(
        &address_field,
        window,
        move |view: &mut SettingsView, field, event: &InputEvent, _, cx| {
            guard("settings ai advanced address", || {
                advanced_event(view, &for_address, true, field, event, cx)
            })
        },
    );
    let model_sub = cx.subscribe_in(
        &model_field,
        window,
        move |view: &mut SettingsView, field, event: &InputEvent, _, cx| {
            guard("settings ai advanced model", || {
                advanced_event(view, &for_model, false, field, event, cx)
            })
        },
    );
    Advanced {
        address: address_field,
        model: model_field,
        address_typed: false,
        model_typed: false,
        error: None,
        _subscriptions: vec![address_sub, model_sub],
    }
}

fn advanced_event(
    view: &mut SettingsView,
    provider_id: &str,
    address: bool,
    field: &Entity<InputState>,
    event: &InputEvent,
    cx: &mut Context<SettingsView>,
) {
    let Some(advanced) = view.panels.ai.advanced.get_mut(provider_id) else {
        return;
    };
    match event {
        InputEvent::Change => {
            if address {
                advanced.address_typed = true;
            } else {
                advanced.model_typed = true;
            }
            advanced.error = None;
            cx.notify();
        }
        InputEvent::PressEnter { .. } | InputEvent::Blur => {
            let typed = if address {
                std::mem::take(&mut advanced.address_typed)
            } else {
                std::mem::take(&mut advanced.model_typed)
            };
            if !typed {
                return;
            }
            let value = field.read(cx).value().trim().to_string();
            let id = provider_id.to_string();
            let answer = if address {
                view.brain.ai_set_address(id.clone(), value)
            } else {
                view.brain.ai_set_model_id(id.clone(), value)
            };
            let brain = view.brain.clone();
            cx.spawn(async move |weak, cx| {
                polled("settings ai advanced save", async move {
                    let res = answer.await;
                    let cards = brain.ai_keys().await;
                    let _ = weak.update(cx, |view, cx| {
                        if let Some(advanced) = view.panels.ai.advanced.get_mut(&id) {
                            advanced.error = res.err().map(SharedString::from);
                        }
                        view.panels.ai.cards = cards;
                        cx.notify();
                    });
                })
                .await
            })
            .detach();
        }
        InputEvent::Focus => {}
    }
}

/// Puts what preferences hold into every Advanced field nobody has typed in since.
pub fn sync_advanced(
    state: &mut KeysState,
    prefs: &Preferences,
    window: &mut Window,
    cx: &mut Context<SettingsView>,
) {
    for (id, advanced) in &mut state.advanced {
        let Some(held) = prefs.ai.providers.iter().find(|held| &held.id == id) else {
            continue;
        };
        if !advanced.address_typed {
            let address = held.base_url.clone();
            advanced
                .address
                .update(cx, |field, cx| field.set_value(address, window, cx));
        }
        if !advanced.model_typed {
            let model = held.model.clone();
            advanced
                .model
                .update(cx, |field, cx| field.set_value(model, window, cx));
        }
    }
}

fn quiet(text: impl Into<SharedString>, ink: Hsla) -> Div {
    div()
        .text_size(px(HINT_TEXT))
        .line_height(px(16.0))
        .text_color(ink)
        .child(text.into())
}

fn glyph(view: &mut SettingsView, mark: &str, ink: Hsla) -> AnyElement {
    let light = view.tokens.light;
    render_phosphor_mark(mark, GLYPH_SIZE, ink, light, &mut view.icons)
        .unwrap_or_else(|| div().size(px(GLYPH_SIZE)).into_any_element())
}

fn mark_ink(color: Hsla) -> (u8, u8, u8) {
    let ink = color.to_rgb();
    let byte = |part: f32| (part * 255.0).round() as u8;
    (byte(ink.r), byte(ink.g), byte(ink.b))
}

fn tone_ink(tone: Tone, t: &SettingsTokens) -> Hsla {
    match tone {
        Tone::Free | Tone::Paid | Tone::Neutral => t.text_secondary,
        Tone::Caution => t.text_primary,
        Tone::Unavailable => t.text_muted,
    }
}

fn tone_glyph(tone: Tone) -> Option<&'static str> {
    match tone {
        Tone::Free => Some("check"),
        Tone::Caution | Tone::Unavailable => Some("warning"),
        Tone::Paid | Tone::Neutral => None,
    }
}

fn refused(verdict: Verdict) -> bool {
    !matches!(
        verdict,
        Verdict::Accepted
            | Verdict::AcceptedUnlisted
            | Verdict::AlreadyAdded
            | Verdict::AskReplace
            | Verdict::NeedService
            | Verdict::NotCheckedYet
            | Verdict::Superseded
    )
}

fn button(
    view: &SettingsView,
    selector: String,
    label: impl Into<SharedString>,
    on_press: impl Fn(&mut Window, &mut App) + 'static,
) -> Div {
    let id = SharedString::from(selector.clone());
    div()
        .flex_none()
        .debug_selector(move || selector)
        .child(view.panel_button(id, label, on_press))
}

fn hover_listener(
    weak: &WeakEntity<SettingsView>,
    key: SharedString,
) -> impl Fn(&bool, &mut Window, &mut App) + 'static {
    let weak = weak.clone();
    move |over: &bool, _, cx| {
        let over = *over;
        if let Some(view) = weak.upgrade() {
            view.update(cx, |view, cx| view.set_hovered(key.clone(), over, cx));
        }
    }
}

fn link(
    view: &SettingsView,
    weak: &WeakEntity<SettingsView>,
    selector: String,
    label: impl Into<SharedString>,
    on_press: impl Fn(&mut Window, &mut App) + 'static,
) -> Div {
    let t = view.tokens;
    let cb = Rc::new(on_press);
    let cb_kbd = cb.clone();
    let focused = register_kbd_control(Some(Rc::new(move |window, cx| cb_kbd(window, cx))), None);
    let id = SharedString::from(selector.clone());
    let over = view.is_hovered(&selector);
    div().flex_none().debug_selector(move || selector).child(
        div()
            .id(id.clone())
            .px(px(2.0))
            .rounded(px(CONTROL_RADIUS))
            .when(focused, |this| this.shadow(focus_ring_shadows(&t)))
            .cursor_pointer()
            .text_size(px(BODY_TEXT))
            .font_weight(FontWeight::MEDIUM)
            .text_color(if over { t.text_secondary } else { t.text_primary })
            .on_hover(hover_listener(weak, id))
            .on_click(move |_: &ClickEvent, window, cx| guard("settings ai link", || cb(window, cx)))
            .child(label.into()),
    )
}

/// Renders the "Your AI keys" and "Spending" sections.
pub fn render(
    view: &mut SettingsView,
    narrow: bool,
    compact: bool,
    cx: &mut Context<SettingsView>,
) -> Div {
    let keys = keys_section(view, narrow || compact, cx);
    let spending = spending_section(view, cx);
    div().w_full().flex().flex_col().child(keys).child(spending)
}

fn keys_section(view: &mut SettingsView, narrow: bool, cx: &mut Context<SettingsView>) -> Div {
    let t = view.tokens;
    let weak = cx.entity().downgrade();
    let mut rows: Vec<AnyElement> = Vec::new();

    if view.panels.ai.cards_loaded && view.panels.ai.cards.is_empty() {
        let empty = empty_card(view, &weak);
        rows.push(
            view.anchor_block(RowAnchor::AiProvider, empty)
                .into_any_element(),
        );
    }

    rows.push(paste_row(view, narrow, &weak).into_any_element());
    if view.panels.ai.custom_open {
        rows.push(custom_form(view, &weak).into_any_element());
    }

    let cards = view.panels.ai.cards.clone();
    let default_id = super::ai::active_provider(&view.prefs.ai).map(|held| held.id.clone());
    for (at, card) in cards.iter().enumerate() {
        let is_default = default_id.as_deref() == Some(card.provider_id.as_str());
        let body = key_card(view, card, is_default, &weak);
        let tracked = track_card(view, &card.provider_id, body);
        rows.push(if at == 0 {
            view.anchor_block(RowAnchor::AiProvider, tracked)
                .into_any_element()
        } else {
            tracked.into_any_element()
        });
    }
    land_on_pending_card(view);

    let mut without_key = div()
        .w_full()
        .px(px(ROW_PAD_X))
        .py(px(10.0))
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(14.0))
        .child(quiet("Add without a key", t.text_secondary));
    for (selector, label, act) in [
        ("ai-add-claude-code", "Claude Code on this PC", 0u8),
        ("ai-add-ollama", "Ollama on this PC", 1u8),
        ("ai-add-custom", "Another service (advanced)", 2u8),
    ] {
        without_key = without_key.child(link(
            view,
            &weak,
            selector.to_string(),
            label,
            on_view(&weak, move |view, window, cx| match act {
                0 => run(view, Run::Local(Service::ClaudeCode), window, cx),
                1 => run(view, Run::Local(Service::Local), window, cx),
                _ => {
                    view.panels.ai.custom_open = true;
                    cx.notify();
                }
            }),
        ));
    }
    rows.push(without_key.into_any_element());

    let costs_open = view.panels.ai.is_open("costs");
    rows.push(
        disclosure_row(
            "ai-how-costs-work",
            "How costs work",
            None,
            costs_open,
            &t,
            on_view(&weak, |view, _, cx| toggle(view, "costs".to_string(), cx)),
        )
        .into_any_element(),
    );
    if costs_open {
        rows.push(
            disclosure_group(
                vec![div()
                    .px(px(ROW_PAD_X))
                    .py(px(10.0))
                    .text_size(px(BODY_TEXT))
                    .line_height(px(18.0))
                    .text_color(t.text_secondary)
                    .child(words::how_costs_work())
                    .into_any_element()],
                &t,
            )
            .into_any_element(),
        );
    }

    section("Your AI keys", None, rows, &t)
}

fn empty_card(view: &mut SettingsView, weak: &WeakEntity<SettingsView>) -> Div {
    let t = view.tokens;
    let others_open = view.panels.ai.is_open("others");
    let google_key = Service::Google.key_page().unwrap_or_default().to_string();
    let mut card = div()
        .w_full()
        .px(px(ROW_PAD_X))
        .py(px(14.0))
        .flex()
        .flex_col()
        .gap(px(6.0))
        .debug_selector(|| "ai-empty-card".to_string())
        .child(
            div()
                .text_size(px(TITLE_TEXT))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_primary)
                .child(words::empty_title()),
        )
        .child(
            div()
                .text_size(px(BODY_TEXT))
                .line_height(px(18.0))
                .text_color(t.text_secondary)
                .child(words::empty_line()),
        )
        .child(
            div()
                .pt(px(6.0))
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.0))
                .child(button(
                    view,
                    "ai-get-gemini-key".to_string(),
                    words::get_a_gemini_key(),
                    on_view(weak, move |view, _, cx| open_url(view, google_key.clone(), cx)),
                ))
                .child(button(
                    view,
                    "ai-other-services".to_string(),
                    if others_open { "Hide other services" } else { "Other services" },
                    on_view(weak, |view, _, cx| toggle(view, "others".to_string(), cx)),
                )),
        );
    if others_open {
        let mut lines = div().pt(px(6.0)).flex().flex_col().gap(px(8.0));
        for service in Service::KEYED {
            let page = service.key_page().unwrap_or_default().to_string();
            lines = lines.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(BODY_TEXT))
                            .line_height(px(18.0))
                            .text_color(t.text_secondary)
                            .child(words::service_note(service)),
                    )
                    .child(link(
                        view,
                        weak,
                        format!("ai-key-page-{}", service.preset_id().unwrap_or("custom")),
                        "Get a key",
                        on_view(weak, move |view, _, cx| open_url(view, page.clone(), cx)),
                    )),
            );
        }
        card = card.child(lines);
    }
    card
}

fn paste_row(view: &mut SettingsView, narrow: bool, weak: &WeakEntity<SettingsView>) -> Div {
    let t = view.tokens;
    let state = &view.panels.ai;
    let checking = state.checking.as_ref().map(|checking| {
        match checking.run.service() {
            Some(service) if checking.long => words::checking_long(service),
            Some(service) => words::checking(service),
            None => "Checking…".to_string(),
        }
    });
    let can_open_ask = view.brain.can_open_ask();
    let revealed = state.revealed;
    let toggle_reveal = weak.clone();

    let field = div()
        .flex_1()
        .min_w_0()
        .debug_selector(|| "ai-paste-field".to_string())
        .child(text_field(
            "ai-paste-reveal",
            &state.paste,
            true,
            false,
            Some(revealed),
            None,
            &t,
            Some(Box::new(move |window, cx| {
                if let Some(view) = toggle_reveal.upgrade() {
                    view.update(cx, |view, cx| {
                        let next = !view.panels.ai.revealed;
                        view.panels.ai.revealed = next;
                        view.panels
                            .ai
                            .paste
                            .update(cx, |field, cx| field.set_masked(!next, window, cx));
                        cx.notify();
                    });
                }
            })),
        ));

    let mut line = div()
        .w_full()
        .flex()
        .when(narrow, |this| this.flex_wrap())
        .items_center()
        .gap(px(10.0))
        .child(field)
        .when_some(checking, |this, said| {
            this.child(
                div()
                    .flex_none()
                    .max_w(px(260.0))
                    .debug_selector(|| "ai-checking".to_string())
                    .text_size(px(HINT_TEXT))
                    .line_height(px(16.0))
                    .text_color(t.text_muted)
                    .child(said),
            )
        });
    if can_open_ask && !view.panels.ai.cards.is_empty() {
        line = line.child(button(
            view,
            "ai-open-chat".to_string(),
            words::key_button(&KeyButton::OpenChat),
            on_view(weak, |view, window, cx| {
                press_key_button(view, &KeyButton::OpenChat, window, cx)
            }),
        ));
    }

    let mut block = div()
        .w_full()
        .px(px(ROW_PAD_X))
        .py(px(10.0))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .text_size(px(TITLE_TEXT))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_primary)
                .child("Add a key"),
        )
        .child(line);

    view.panels.ai.verdict_first_control = None;
    if let Some(verdict) = verdict_block(view, weak) {
        block = block.child(verdict);
    }
    if let Some(note) = view.panels.ai.note.clone() {
        block = block.child(quiet(note, t.text_secondary).debug_selector(|| "ai-note".to_string()));
    }
    if let Some(err) = view.panels.ai_error.clone() {
        block = block.child(quiet(err, t.danger_text));
    }
    view.anchor_block(RowAnchor::AiKey, block)
}

fn verdict_block(view: &mut SettingsView, weak: &WeakEntity<SettingsView>) -> Option<Div> {
    let t = view.tokens;
    let check = view.panels.ai.check.clone()?;
    let choosing = view.panels.ai.choosing_service;
    let mark = if refused(check.verdict) || check.verdict == Verdict::NeedService {
        "warning"
    } else {
        "check"
    };
    let glyph = glyph(view, mark, t.text_secondary);
    let mut block = div().w_full().flex().flex_col().gap(px(8.0)).child(
        div()
            .w_full()
            .flex()
            .items_start()
            .gap(px(8.0))
            .debug_selector(|| "ai-verdict".to_string())
            .child(div().pt(px(2.0)).flex_none().child(glyph))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(BODY_TEXT))
                    .line_height(px(18.0))
                    .text_color(t.text_primary)
                    .child(check.words.clone()),
            ),
    );

    let mut buttons = div().flex().flex_wrap().items_center().gap(px(8.0));
    let mut any = false;
    let first = view.kbd_controls.borrow().len();
    for (at, pressed) in check.buttons.iter().enumerate() {
        if *pressed == KeyButton::OpenChat && !view.brain.can_open_ask() {
            continue;
        }
        if *pressed == KeyButton::ChooseService && choosing {
            continue;
        }
        let pressed = pressed.clone();
        let label = words::key_button(&pressed);
        any = true;
        buttons = buttons.child(button(
            view,
            format!("ai-verdict-button-{at}"),
            label,
            on_view(weak, move |view, window, cx| press_key_button(view, &pressed, window, cx)),
        ));
    }
    if choosing {
        for service in Service::KEYED {
            any = true;
            buttons = buttons.child(button(
                view,
                format!("ai-service-{}", service.preset_id().unwrap_or("custom")),
                service.name(),
                on_view(weak, move |view, window, cx| {
                    choose_service(view, Some(service), window, cx)
                }),
            ));
        }
        any = true;
        buttons = buttons.child(button(
            view,
            "ai-service-something-else".to_string(),
            "Something else",
            on_view(weak, |view, window, cx| choose_service(view, None, window, cx)),
        ));
    }
    if any {
        view.panels.ai.verdict_first_control = Some(first);
        block = block.child(buttons);
    }
    Some(block)
}

fn track_card(view: &SettingsView, provider_id: &str, body: Div) -> Div {
    let offsets = view.panels.ai.card_offsets.clone();
    let viewport = view.scroll_viewport_y.clone();
    let scroll = view.scroll_handle.clone();
    let id = provider_id.to_string();
    let tracker = canvas(
        move |bounds, _, _| {
            let scroll_y = f32::from(scroll.offset().y);
            let content_y = f32::from(bounds.origin.y) - *viewport.borrow() - scroll_y;
            offsets.borrow_mut().insert(id.clone(), content_y.max(0.0));
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size(px(1.0));
    div().relative().w_full().child(tracker).child(body)
}

fn land_on_pending_card(view: &mut SettingsView) {
    let Some(wanted) = view.panels.ai.pending_card.clone() else {
        return;
    };
    if !view.panels.ai.cards_loaded {
        return;
    }
    if !view.panels.ai.cards.iter().any(|card| card.provider_id == wanted) {
        view.panels.ai.pending_card = None;
        return;
    }
    view.panels.ai.opened_card = Some(wanted.clone());
    let at = view.panels.ai.card_offsets.borrow().get(&wanted).copied();
    if let Some(y) = at {
        view.panels.ai.pending_card = None;
        view.pending_scroll = None;
        view.scroll_handle
            .set_offset(point(px(0.0), px(-(y - 24.0).max(0.0))));
    }
}

fn key_card(
    view: &mut SettingsView,
    card: &KeyCard,
    is_default: bool,
    weak: &WeakEntity<SettingsView>,
) -> Div {
    let t = view.tokens;
    let id = card.provider_id.clone();
    let mark = view
        .icons
        .ai_mark(&id, MARK_SIZE as u32, mark_ink(t.text_secondary));
    let opened = view.panels.ai.opened_card.as_deref() == Some(id.as_str());
    let remove_key_name = format!("ai-remove-{id}");
    let armed = view.is_action_armed(&remove_key_name);

    let again_id = id.clone();
    let remove_id = id.clone();
    let remove_arm = remove_key_name.clone();
    let header = div()
        .w_full()
        .flex()
        .items_center()
        .gap(px(10.0))
        .child(
            img(ImageSource::Image(mark))
                .size(px(MARK_SIZE))
                .flex_none(),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(TITLE_TEXT))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text_primary)
                        .truncate()
                        .child(card.name.clone()),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(quiet(card.place.clone(), t.text_muted))
                        .child(quiet("·", t.text_muted))
                        .child(
                            quiet(card.status.clone(), tone_ink(card.status_tone, &t))
                                .debug_selector({
                                    let id = id.clone();
                                    move || format!("ai-card-status-{id}")
                                }),
                        ),
                ),
        )
        .child(button(
            view,
            format!("ai-check-again-{id}"),
            words::key_button(&KeyButton::CheckAgain),
            on_view(weak, move |view, _, cx| check_card_again(view, again_id.clone(), cx)),
        ))
        .child(
            div()
                .flex_none()
                .debug_selector({
                    let id = id.clone();
                    move || format!("ai-remove-{id}")
                })
                .child(confirm_button(
                    SharedString::from(remove_key_name.clone()),
                    "Remove",
                    "Remove?",
                    armed,
                    &t,
                    on_view(weak, move |view, _, cx| {
                        if view.confirm_or_arm(&remove_arm, cx) {
                            remove_key(view, remove_id.clone(), cx);
                        }
                    }),
                )),
        );

    let mut body = div()
        .w_full()
        .px(px(ROW_PAD_X))
        .py(px(12.0))
        .flex()
        .flex_col()
        .gap(px(10.0))
        .when(opened, |this| this.bg(t.row_highlight))
        .debug_selector({
            let id = id.clone();
            move || format!("ai-card-{id}")
        })
        .child(header);

    if let Some(notice) = card.notice.clone() {
        body = body.child(quiet(notice, t.text_primary));
    }
    if !card.verdict_words.is_empty() {
        let warning = glyph(view, "warning", t.text_secondary);
        body = body.child(
            div()
                .flex()
                .items_start()
                .gap(px(8.0))
                .child(div().pt(px(2.0)).flex_none().child(warning))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(BODY_TEXT))
                        .line_height(px(18.0))
                        .text_color(t.text_primary)
                        .child(card.verdict_words.clone()),
                ),
        );
    }
    if let Some(plan) = card.plan.clone() {
        body = body.child(plan_block(view, &id, card.service, &plan, weak));
    }
    body = body.child(model_list(view, card, is_default, weak));
    body.child(advanced_block(view, card, is_default, weak))
}

fn plan_block(
    view: &mut SettingsView,
    provider_id: &str,
    service: Service,
    plan: &flashrail_core::ai::catalog::PlanLine,
    weak: &WeakEntity<SettingsView>,
) -> Div {
    let t = view.tokens;
    let mut buttons = div().flex().flex_wrap().items_center().gap(px(8.0));
    for pressed in plan.buttons.iter().copied() {
        let selector = format!("ai-plan-{pressed:?}-{provider_id}");
        let id = provider_id.to_string();
        let label = words::plan_button(pressed);
        buttons = match pressed {
            PlanButton::CheckInStudio => {
                let page = service.billing_page().unwrap_or_default().to_string();
                buttons.child(link(
                    view,
                    weak,
                    selector,
                    label,
                    on_view(weak, move |view, _, cx| open_url(view, page.clone(), cx)),
                ))
            }
            choice => {
                let plan = match choice {
                    PlanButton::FreePlan => PlanChoice::Free,
                    PlanButton::Billed => PlanChoice::Billed,
                    _ => PlanChoice::Unknown,
                };
                buttons.child(button(
                    view,
                    selector,
                    label,
                    on_view(weak, move |view, _, cx| set_plan(view, id.clone(), plan, cx)),
                ))
            }
        };
    }
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(
            div()
                .text_size(px(BODY_TEXT))
                .line_height(px(18.0))
                .text_color(t.text_primary)
                .child(plan.text.clone()),
        )
        .child(buttons)
        .when(!plan.note.is_empty(), |this| {
            this.child(quiet(plan.note.clone(), t.text_muted))
        })
        .when(!plan.privacy.is_empty(), |this| {
            this.child(quiet(plan.privacy.clone(), t.text_muted))
        })
}

fn model_list(
    view: &mut SettingsView,
    card: &KeyCard,
    is_default: bool,
    weak: &WeakEntity<SettingsView>,
) -> Div {
    let t = view.tokens;
    let id = card.provider_id.clone();
    let main: Vec<&ModelOffer> = card
        .offers
        .iter()
        .filter(|offer| offer.group == Group::Main)
        .collect();
    let show_all = view.panels.ai.is_open(&disclosure_key(&id, "all"));
    let shown = if show_all {
        main.len()
    } else {
        main.len().min(MAIN_ROWS_SHOWN)
    };

    let mut list = div()
        .w_full()
        .rounded(px(CONTROL_RADIUS))
        .border_1()
        .border_color(t.row_hairline)
        .overflow_hidden()
        .flex()
        .flex_col();
    let mut row_at = 0usize;
    for offer in main.iter().take(shown) {
        list = list.child(model_row(view, &id, offer, is_default, row_at, weak));
        row_at += 1;
    }
    let mut block = div().w_full().flex().flex_col().gap(px(6.0));
    if row_at > 0 {
        block = block.child(list);
    }
    if main.len() > MAIN_ROWS_SHOWN {
        let key = disclosure_key(&id, "all");
        block = block.child(div().flex().child(link(
            view,
            weak,
            format!("ai-show-all-{id}"),
            if show_all {
                "Show fewer".to_string()
            } else {
                format!("Show all {}", main.len())
            },
            on_view(weak, move |view, _, cx| toggle(view, key.clone(), cx)),
        )));
    }

    for (group, part, title) in [
        (Group::MoreVersions, "more", "More versions"),
        (Group::Gone, "gone", "Retired"),
        (Group::NotForChat, "notchat", "Not for chat"),
    ] {
        let offers: Vec<&ModelOffer> = card
            .offers
            .iter()
            .filter(|offer| offer.group == group)
            .collect();
        if offers.is_empty() {
            continue;
        }
        let key = disclosure_key(&id, part);
        let open = view.panels.ai.is_open(&key);
        let toggle_key = key.clone();
        block = block.child(
            div()
                .w_full()
                .debug_selector({
                    let key = key.clone();
                    move || format!("ai-disclosure-{key}")
                })
                .child(disclosure_row(
                    SharedString::from(format!("ai-disclosure-{key}")),
                    format!("{title} ({})", offers.len()),
                    None,
                    open,
                    &t,
                    on_view(weak, move |view, _, cx| toggle(view, toggle_key.clone(), cx)),
                )),
        );
        if open {
            let mut rows = div()
                .w_full()
                .rounded(px(CONTROL_RADIUS))
                .border_1()
                .border_color(t.row_hairline)
                .overflow_hidden()
                .flex()
                .flex_col();
            for offer in offers {
                rows = rows.child(model_row(view, &id, offer, is_default, row_at, weak));
                row_at += 1;
            }
            block = block.child(rows);
        }
    }
    anchored(view, is_default, RowAnchor::AiModel, block)
}

fn anchored(view: &SettingsView, anchor_here: bool, anchor: RowAnchor, block: Div) -> Div {
    if anchor_here {
        view.anchor_block(anchor, block)
    } else {
        block
    }
}

fn model_row(
    view: &mut SettingsView,
    provider_id: &str,
    offer: &ModelOffer,
    is_default: bool,
    at: usize,
    weak: &WeakEntity<SettingsView>,
) -> Div {
    let t = view.tokens;
    let chosen = is_default && offer.default;
    let pickable = offer.pickable && !chosen;
    let set = {
        let id = provider_id.to_string();
        let model = offer.id.clone();
        on_view(weak, move |view, _, cx| set_default(view, id.clone(), model.clone(), cx))
    };
    let set = Rc::new(set);
    let focused = if pickable {
        let kbd = set.clone();
        register_kbd_control(Some(Rc::new(move |window, cx| kbd(window, cx))), None)
    } else {
        false
    };
    let name_ink = if offer.pickable || chosen {
        t.text_primary
    } else {
        t.text_muted
    };
    let glyph_el = tone_glyph(offer.tone).map(|mark| glyph(view, mark, tone_ink(offer.tone, &t)));
    let selector = format!("ai-model-{provider_id}-{at}");
    let row_id = SharedString::from(selector.clone());
    let over = pickable && view.is_hovered(&selector);

    let first = div()
        .w_full()
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(BODY_TEXT))
                        .font_weight(if chosen {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(name_ink)
                        .child(offer.name.clone()),
                )
                .when(chosen, |this| {
                    this.child(
                        div()
                            .flex_none()
                            .text_size(px(HINT_TEXT))
                            .text_color(t.text_secondary)
                            .child(words::default_mark()),
                    )
                }),
        )
        .child(
            div()
                .flex_none()
                .max_w(px(300.0))
                .flex()
                .items_center()
                .gap(px(6.0))
                .children(glyph_el)
                .child(
                    div()
                        .truncate()
                        .text_size(px(HINT_TEXT))
                        .text_color(tone_ink(offer.tone, &t))
                        .child(offer.label.clone()),
                ),
        );

    div()
        .w_full()
        .debug_selector(move || selector)
        .child(
            div()
                .id(row_id.clone())
                .w_full()
                .h(px(MODEL_ROW_HEIGHT))
                .px(px(10.0))
                .flex()
                .flex_col()
                .justify_center()
                .gap(px(2.0))
                .border_b_1()
                .border_color(t.row_hairline)
                .when(chosen, |this| this.bg(t.control_pressed))
                .when(over, |this| this.bg(t.control_hover))
                .when(focused, |this| this.shadow(focus_ring_shadows(&t)))
                .when(pickable, |this| {
                    let set = set.clone();
                    this.cursor_pointer()
                        .on_hover(hover_listener(weak, row_id.clone()))
                        .on_click(move |_: &ClickEvent, window, cx| {
                            guard("settings ai pick model", || set(window, cx))
                        })
                })
                .child(first)
                .child(
                    div()
                        .w_full()
                        .truncate()
                        .text_size(px(HINT_TEXT))
                        .text_color(t.text_muted)
                        .child(offer.detail.clone()),
                ),
        )
}

fn advanced_block(
    view: &mut SettingsView,
    card: &KeyCard,
    is_default: bool,
    weak: &WeakEntity<SettingsView>,
) -> Div {
    let t = view.tokens;
    let id = card.provider_id.clone();
    let key = disclosure_key(&id, "advanced");
    let open = view.panels.ai.is_open(&key) && view.panels.ai.advanced.contains_key(&id);
    let toggle_id = id.clone();
    let row = div()
        .w_full()
        .debug_selector({
            let id = id.clone();
            move || format!("ai-advanced-{id}")
        })
        .child(disclosure_row(
            SharedString::from(format!("ai-advanced-{id}")),
            "Advanced",
            Some("Where requests go and the exact model id".into()),
            open,
            &t,
            on_view(weak, move |view, window, cx| {
                let key = disclosure_key(&toggle_id, "advanced");
                if view.panels.ai.is_open(&key) {
                    view.panels.ai.open.remove(&key);
                    cx.notify();
                } else {
                    open_advanced(view, &toggle_id, window, cx);
                }
            }),
        ));
    let mut block = div().w_full().flex().flex_col().child(row);
    if open {
        if let Some(advanced) = view.panels.ai.advanced.get(&id) {
            let mut fields: Vec<AnyElement> = Vec::new();
            if card.service != Service::ClaudeCode {
                fields.push(
                    field_row(
                        "Address",
                        text_field(
                            SharedString::from(format!("ai-address-{id}")),
                            &advanced.address,
                            true,
                            false,
                            None,
                            advanced.error.clone(),
                            &t,
                            None,
                        ),
                        &t,
                    )
                    .into_any_element(),
                );
            }
            fields.push(
                field_row(
                    "Model ID",
                    text_field(
                        SharedString::from(format!("ai-model-id-{id}")),
                        &advanced.model,
                        true,
                        false,
                        None,
                        None,
                        &t,
                        None,
                    ),
                    &t,
                )
                .into_any_element(),
            );
            block = block.child(disclosure_group(fields, &t));
        }
    }
    anchored(view, is_default, RowAnchor::AiAddress, block)
}

fn field_row(title: &'static str, control: Div, t: &SettingsTokens) -> Div {
    div()
        .w_full()
        .px(px(ROW_PAD_X))
        .py(px(8.0))
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            div()
                .text_size(px(HINT_TEXT))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_secondary)
                .child(title),
        )
        .child(control)
}

fn custom_form(view: &mut SettingsView, weak: &WeakEntity<SettingsView>) -> Div {
    let t = view.tokens;
    let state = &view.panels.ai;
    let revealed = state.custom_revealed;
    let toggle_reveal = weak.clone();
    let key_field = text_field(
        "ai-custom-key-reveal",
        &state.custom_key,
        true,
        false,
        Some(revealed),
        None,
        &t,
        Some(Box::new(move |window, cx| {
            if let Some(view) = toggle_reveal.upgrade() {
                view.update(cx, |view, cx| {
                    let next = !view.panels.ai.custom_revealed;
                    view.panels.ai.custom_revealed = next;
                    view.panels
                        .ai
                        .custom_key
                        .update(cx, |field, cx| field.set_masked(!next, window, cx));
                    cx.notify();
                });
            }
        })),
    );
    let name = text_field(
        "ai-custom-name",
        &state.custom_name,
        false,
        false,
        None,
        None,
        &t,
        None,
    );
    let address = text_field(
        "ai-custom-address",
        &state.custom_address,
        true,
        false,
        None,
        None,
        &t,
        None,
    );
    div()
        .w_full()
        .py(px(6.0))
        .flex()
        .flex_col()
        .debug_selector(|| "ai-custom-form".to_string())
        .child(
            div()
                .px(px(ROW_PAD_X))
                .pt(px(6.0))
                .text_size(px(TITLE_TEXT))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_primary)
                .child("Another service"),
        )
        .child(
            div()
                .px(px(ROW_PAD_X))
                .text_size(px(BODY_TEXT))
                .line_height(px(18.0))
                .text_color(t.text_secondary)
                .child(words::service_note(Service::Custom)),
        )
        .child(field_row("Name", name, &t))
        .child(field_row("Address", address, &t))
        .child(field_row("Key", key_field, &t))
        .child(
            div()
                .px(px(ROW_PAD_X))
                .pt(px(4.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(button(
                    view,
                    "ai-custom-add".to_string(),
                    "Check and add",
                    on_view(weak, |view, window, cx| submit_custom(view, window, cx)),
                ))
                .child(button(
                    view,
                    "ai-custom-cancel".to_string(),
                    "Cancel",
                    on_view(weak, |view, window, cx| clear_custom(view, window, cx)),
                )),
        )
}

fn spending_section(view: &mut SettingsView, cx: &mut Context<SettingsView>) -> Div {
    let t = view.tokens;
    let weak = cx.entity().downgrade();
    let spending = view.panels.ai.spending.clone();
    let total = |title: String, said: String| {
        div()
            .w_full()
            .px(px(ROW_PAD_X))
            .py(px(10.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(14.0))
            .child(
                div()
                    .flex_none()
                    .text_size(px(TITLE_TEXT))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.text_primary)
                    .child(title),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .justify_end()
                    .text_size(px(BODY_TEXT))
                    .line_height(px(18.0))
                    .text_color(t.text_secondary)
                    .child(if said.is_empty() {
                        "Nothing yet".to_string()
                    } else {
                        said
                    }),
            )
    };
    let totals = div()
        .w_full()
        .flex()
        .flex_col()
        .debug_selector(|| "ai-spending".to_string())
        .child(total(words::ai_chat_this_month(), spending.this_month.long.clone()))
        .child(total(words::ai_chat_all_time(), spending.all_time.long.clone()));
    let mut rows = vec![view
        .anchor_block(RowAnchor::AiSpending, totals)
        .into_any_element()];
    for spent in &spending.by_service {
        let key = format!("ai-reset-{}", spent.provider_id);
        let armed = view.is_action_armed(&key);
        let provider = spent.provider_id.clone();
        let arm = key.clone();
        rows.push(
            div()
                .w_full()
                .px(px(ROW_PAD_X))
                .py(px(9.0))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(14.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_size(px(BODY_TEXT))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.text_primary)
                                .child(spent.name.clone()),
                        )
                        .child(quiet(
                            if spent.this_month.long.is_empty() {
                                "Nothing this month".to_string()
                            } else {
                                spent.this_month.long.clone()
                            },
                            t.text_secondary,
                        )),
                )
                .child(
                    div()
                        .flex_none()
                        .debug_selector({
                            let key = key.clone();
                            move || key
                        })
                        .child(confirm_button(
                            SharedString::from(key.clone()),
                            "Reset",
                            "Reset?",
                            armed,
                            &t,
                            on_view(&weak, move |view, _, cx| {
                                if view.confirm_or_arm(&arm, cx) {
                                    reset_spending(view, provider.clone(), cx);
                                }
                            }),
                        )),
                )
                .into_any_element(),
        );
    }
    let footer = div()
        .w_full()
        .px(px(ROW_PAD_X))
        .py(px(8.0))
        .text_size(px(HINT_TEXT))
        .line_height(px(16.0))
        .text_color(t.text_muted)
        .child(spending.checked.clone())
        .into_any_element();
    section_with_footer("Spending", None, rows, footer, &t)
}
