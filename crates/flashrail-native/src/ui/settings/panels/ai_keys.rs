//! Settings > AI's keys and spending: the paste field and its verdict, one card per key with its
//! plan line, model list and Advanced fields, the ways to add a model without a key, and the
//! Spending totals. Every word drawn here comes from the core's catalog commands.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use flashrail_core::ai::catalog::effort::Effort;
use flashrail_core::ai::catalog::recognize;
use flashrail_core::ai::catalog::{
    words, EffortBand, Group, KeyButton, KeyCard, KeyCheck, ModelOffer, PlanButton, PlanChoice,
    Service, Spending, Surface as AiSurface, Tone, Verdict,
};
use flashrail_core::commands::ai::INSTRUCTIONS_MOST;
use flashrail_core::preferences::Preferences;
use gpui_kit::base::input::{InputEvent, InputState, TextareaState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    canvas, div, img, point, px, AnyElement, App, AppContext, ClickEvent, Context, Div, Entity,
    FontWeight, Hsla, ImageSource, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Subscription, WeakEntity, Window,
};

use crate::ui::extension::icon::render_phosphor_mark;
use crate::ui::guard::{guard, polled};
use crate::ui::brain::Answer;
use crate::ui::settings::controls::{
    confirm_button, disclosure_group, disclosure_row, focus_ring_shadows, inline_text_field,
    register_kbd_control, section, section_bare, section_with_footer, segmented, text_field, tray,
    SegmentedOption, CONTROL_RADIUS, ROW_PAD_X,
};
use crate::ui::settings::search::RowAnchor;
use crate::ui::settings::tokens::SettingsTokens;
use crate::ui::settings::{FocusZone, SettingsView};

const TITLE_TEXT: f32 = 13.0;
const BODY_TEXT: f32 = 12.0;
const HINT_TEXT: f32 = 11.5;
const BODY_LINE: f32 = 18.0;
const HINT_LINE: f32 = 16.0;
const MARK_SIZE: f32 = 16.0;
const MARK_GAP: f32 = 10.0;
const GLYPH_SIZE: f32 = 12.0;
const MODEL_ROW_HEIGHT: f32 = 44.0;
const MODEL_LABEL_MAX_WIDTH: f32 = 300.0;
const TRACKER_SIZE: f32 = 1.0;
const LANDING_MARGIN: f32 = 24.0;
const PROVIDER_GAP: f32 = 10.0;
const MAIN_ROWS_SHOWN: usize = 8;
const NAME_FIELD_WIDTH: f32 = 280.0;
const NAME_ERROR_GAP: f32 = 4.0;
const CHECKING_LONG_AFTER: Duration = Duration::from_secs(4);
const STOP_CHECKING: &str = "Stop checking";
const MAKE_DEFAULT: &str = "Make default";
const RENAME: &str = "Rename";
const CHECKED_JUST_NOW: &str = "Checked just now";
const NOTHING_SPENT_YET: &str = "Nothing spent yet";
const INSTRUCTIONS_PLACEHOLDER: &str =
    "For example: I'm a nurse in Ohio. Keep answers short and in plain words.";
const INSTRUCTIONS_WARN_AT: usize = 1_800;
const INSTRUCTIONS_MIN_ROWS: usize = 3;
const INSTRUCTIONS_MAX_ROWS: usize = 8;
const SAVED_FLASH_DURATION: Duration = Duration::from_secs(2);

/// One request to the core that answers with a [`KeyCheck`].
#[derive(Clone, Debug, PartialEq)]
pub enum Run {
    Check {
        text: String,
        service: Option<Service>,
    },
    Unchecked {
        text: String,
        service: Option<Service>,
    },
    Several {
        text: String,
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
            Run::Several { text } => Some((text.as_str(), None)),
            Run::Custom { .. } | Run::Local(_) => None,
        }
    }

    fn service(&self) -> Option<Service> {
        match self {
            Run::Check { text, service, .. } | Run::Unchecked { text, service } => {
                service.or_else(|| recognize::recognize(text).service)
            }
            Run::Several { .. } => None,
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

/// Settings > AI's standing Instructions field state.
pub struct InstructionsState {
    pub input: Entity<TextareaState>,
    pub dirty: bool,
    pub cut: bool,
    pub saved_flash: bool,
    pub error: Option<SharedString>,
    saving_text: Option<String>,
    save_token: u64,
    _subscription: Subscription,
}

impl InstructionsState {
    fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(INSTRUCTIONS_MIN_ROWS, INSTRUCTIONS_MAX_ROWS)
                .soft_wrap(true)
                .placeholder(INSTRUCTIONS_PLACEHOLDER)
        });
        let subscription = cx.subscribe_in(
            &input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, window, cx| {
                guard("settings ai instructions", || {
                    instructions_event(view, event, window, cx)
                })
            },
        );
        Self {
            input,
            dirty: false,
            cut: false,
            saved_flash: false,
            error: None,
            saving_text: None,
            save_token: 0,
            _subscription: subscription,
        }
    }

    /// Character counter shown past 1,800 characters or after a long paste is cut.
    pub fn counter(&self, cx: &App) -> Option<String> {
        if self.cut {
            return Some(words::instructions_too_long());
        }
        let count = self.input.read(cx).value().chars().count();
        if count > INSTRUCTIONS_WARN_AT {
            Some(words::instructions_count(count))
        } else {
            None
        }
    }

    /// Clears draft flags after preferences reload wholesale (Reset or Import).
    pub fn clear_dirty(&mut self) {
        self.dirty = false;
        self.cut = false;
        self.saved_flash = false;
        self.error = None;
        self.saving_text = None;
        self.save_token = self.save_token.wrapping_add(1);
    }

    fn sync(&mut self, stored: &str, window: &mut Window, cx: &mut Context<SettingsView>) {
        if self.dirty {
            return;
        }
        if self.input.read(cx).value().as_ref() == stored {
            return;
        }
        let next = stored.to_string();
        self.cut = false;
        self.error = None;
        self.input
            .update(cx, |field, cx| field.set_value(next, window, cx));
    }
}

/// Where an open name field sits: under a verdict line, or in a key card's title.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NamingAt {
    Verdict,
    Card,
}

/// The one name field open for a key.
pub struct Naming {
    pub provider_id: String,
    pub at: NamingAt,
    pub field: Entity<InputState>,
    pub typed: bool,
    pub error: Option<SharedString>,
    opened_with: String,
    _subscription: Subscription,
}
/// Settings > AI's key state.
pub struct KeysState {
    pub cards: Vec<KeyCard>,
    pub cards_loaded: bool,
    pub spending: Spending,
    pub paste: Entity<InputState>,
    pub instructions: InstructionsState,
    pub revealed: bool,
    seen: String,
    pub checking: Option<Checking>,
    last_checked: Option<String>,
    pub check: Option<KeyCheck>,
    pub checks: Vec<KeyCheck>,
    last_run: Option<Run>,
    pub checking_cards: HashSet<String>,
    checked_now: HashMap<String, KeyCard>,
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
    effort_in_flight: bool,
    pending_effort: Option<Effort>,
    pub naming: Option<Naming>,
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
        let instructions = InstructionsState::new(window, cx);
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
                instructions,
                revealed: false,
                seen: String::new(),
                checking: None,
                last_checked: None,
                check: None,
                checks: Vec::new(),
                last_run: None,
                checking_cards: HashSet::new(),
                checked_now: HashMap::new(),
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
                effort_in_flight: false,
                pending_effort: None,
                naming: None,
                token: 0,
            },
            subscription,
        )
    }

    /// Whether the disclosure `key` is open.
    pub fn is_open(&self, key: &str) -> bool {
        self.open.contains(key)
    }

    /// What a key card's status slot says: the checking words while its Check again runs,
    /// "Checked just now" after a check that changed nothing, and the card's status otherwise.
    pub fn card_status(&self, card: &KeyCard) -> String {
        if self.checking_cards.contains(&card.provider_id) {
            words::checking(card.service)
        } else if self.checked_now.get(&card.provider_id) == Some(card) {
            CHECKED_JUST_NOW.to_string()
        } else {
            card.status.clone()
        }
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
                state.checks.clear();
                state.choosing_service = false;
                state.last_checked = None;
                keep_naming(state);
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

/// What the name field's events do: Enter saves, leaving it saves what was typed, and a blur
/// while the window is in the background changes nothing.
pub fn naming_event(
    view: &mut SettingsView,
    event: &InputEvent,
    window: &mut Window,
    cx: &mut Context<SettingsView>,
) {
    let Some(naming) = view.panels.ai.naming.as_mut() else {
        return;
    };
    match event {
        InputEvent::Change => {
            naming.typed = true;
            naming.error = None;
            cx.notify();
        }
        InputEvent::PressEnter { .. } => save_naming(view, true, window, cx),
        InputEvent::Blur => {
            if !window.is_window_active() {
                return;
            }
            if naming.typed {
                save_naming(view, false, window, cx);
            } else {
                close_naming(view, false, window, cx);
            }
        }
        InputEvent::Focus => {}
    }
}

/// Opens the name field for `provider_id`, focused, holding `label` selected.
pub fn open_naming(
    view: &mut SettingsView,
    provider_id: String,
    at: NamingAt,
    label: String,
    window: &mut Window,
    cx: &mut Context<SettingsView>,
) {
    let field = cx.new(|cx| {
        let mut field = InputState::new(window, cx).placeholder(words::name_placeholder());
        field.set_value(label.clone(), window, cx);
        field
    });
    let subscription = cx.subscribe_in(
        &field,
        window,
        |view: &mut SettingsView, _, event: &InputEvent, window, cx| {
            guard("settings ai name field", || naming_event(view, event, window, cx))
        },
    );
    view.kbd_focus = FocusZone::None;
    view.panels.ai.naming = Some(Naming {
        provider_id,
        at,
        field: field.clone(),
        typed: false,
        error: None,
        opened_with: label,
        _subscription: subscription,
    });
    field.update(cx, |field, cx| {
        field.focus(window, cx);
        field.select_all(window, cx);
    });
    cx.notify();
}

/// Closes the name field without saving; `refocus` puts focus where the field was opened from.
pub fn close_naming(
    view: &mut SettingsView,
    refocus: bool,
    window: &mut Window,
    cx: &mut Context<SettingsView>,
) {
    let Some(naming) = view.panels.ai.naming.take() else {
        return;
    };
    let at = naming.at;
    drop(naming);
    view.kbd_focus = FocusZone::None;
    if refocus {
        match at {
            NamingAt::Verdict => {
                let paste = view.panels.ai.paste.clone();
                paste.update(cx, |field, cx| field.focus(window, cx));
            }
            NamingAt::Card => window.focus(&view.focus_handle, cx),
        }
    }
    cx.notify();
}

fn save_naming(
    view: &mut SettingsView,
    refocus: bool,
    window: &mut Window,
    cx: &mut Context<SettingsView>,
) {
    let Some(naming) = view.panels.ai.naming.as_mut() else {
        return;
    };
    let value = naming.field.read(cx).value().to_string();
    if value.trim() == naming.opened_with.trim() {
        close_naming(view, refocus, window, cx);
        return;
    }
    naming.typed = false;
    let id = naming.provider_id.clone();
    let at = naming.at;
    let answer = view.brain.ai_rename_key(id.clone(), value);
    cx.spawn_in(window, async move |weak, cx| {
        polled("settings ai rename key", async move {
            let res = answer.await;
            let _ = weak.update_in(cx, |view, window, cx| {
                named(view, &id, at, res, refocus, window, cx)
            });
        })
        .await
    })
    .detach();
}

fn named(
    view: &mut SettingsView,
    id: &str,
    at: NamingAt,
    res: Result<String, String>,
    refocus: bool,
    window: &mut Window,
    cx: &mut Context<SettingsView>,
) {
    let open = view
        .panels
        .ai
        .naming
        .as_ref()
        .is_some_and(|naming| naming.provider_id == id && naming.at == at);
    match res {
        Ok(said) => {
            if open {
                close_naming(view, refocus, window, cx);
            }
            let state = &mut view.panels.ai;
            match at {
                NamingAt::Verdict => {
                    for check in state.check.iter_mut().chain(state.checks.iter_mut()) {
                        if check.provider_id.as_deref() == Some(id) {
                            if !said.is_empty() {
                                check.words = said.clone();
                            }
                            check
                                .buttons
                                .retain(|pressed| !matches!(pressed, KeyButton::NameKey { .. }));
                        }
                    }
                }
                NamingAt::Card => {
                    if !said.is_empty() {
                        state.note = Some(said);
                    }
                }
            }
            refresh_keys(view, cx);
        }
        Err(err) => match view.panels.ai.naming.as_mut().filter(|_| open) {
            Some(naming) => {
                naming.error = Some(err.into());
                if refocus {
                    let field = naming.field.clone();
                    field.update(cx, |field, cx| field.focus(window, cx));
                }
            }
            None => view.panels.ai_error = Some(err.into()),
        },
    }
    cx.notify();
}

fn keep_naming(state: &mut KeysState) {
    let gone = state.naming.as_ref().is_some_and(|naming| {
        let card_missing = !state
            .cards
            .iter()
            .any(|card| card.provider_id == naming.provider_id);
        let verdict_missing = naming.at == NamingAt::Verdict
            && !state
                .check
                .iter()
                .chain(state.checks.iter())
                .any(|check| check.provider_id.as_deref() == Some(naming.provider_id.as_str()));
        card_missing || verdict_missing
    });
    if gone {
        state.naming = None;
    }
}

fn line_of(state: &mut KeysState, line: Option<usize>) -> Option<&mut KeyCheck> {
    match line {
        None => state.check.as_mut(),
        Some(at) => state.checks.get_mut(at),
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
    let several = recognize::screen(&trimmed).is_some_and(|screened| screened.keys.len() > 1);
    let next = if several {
        Run::Several { text: trimmed }
    } else {
        Run::Check {
            text: trimmed,
            service: None,
        }
    };
    run(view, next, window, cx);
}

fn one(answer: Answer<KeyCheck>) -> Answer<Vec<KeyCheck>> {
    Box::pin(async move { vec![answer.await] })
}

/// Stops the check that is running and keeps what the field holds.
pub fn stop_checking(view: &mut SettingsView, cx: &mut Context<SettingsView>) {
    let state = &mut view.panels.ai;
    if state.checking.take().is_some() {
        view.brain.ai_cancel_key_check();
    }
    state.token += 1;
    cx.notify();
}

/// Sends `run` to the core and shows its answer when it is still the newest.
pub fn run(view: &mut SettingsView, run: Run, window: &mut Window, cx: &mut Context<SettingsView>) {
    let brain = view.brain.clone();
    let state = &mut view.panels.ai;
    if state
        .naming
        .as_ref()
        .is_some_and(|naming| naming.at == NamingAt::Verdict)
    {
        state.naming = None;
    }
    state.token += 1;
    let token = state.token;
    state.checking = Some(Checking {
        run: run.clone(),
        long: false,
    });
    state.check = None;
    state.checks.clear();
    state.choosing_service = false;
    state.note = None;
    let answer = match run.clone() {
        Run::Check { text, service } => one(brain.ai_add_key(text, service)),
        Run::Unchecked { text, service } => one(brain.ai_add_key_unchecked(text, service)),
        Run::Several { text } => brain.ai_add_keys(text),
        Run::Custom { name, address, key } => one(brain.ai_add_custom(name, address, key)),
        Run::Local(service) => one(brain.ai_add_local(service)),
    };
    cx.spawn_in(window, async move |weak, cx| {
        polled("settings ai key check", async move {
            let checks = answer.await;
            let _ = weak.update_in(cx, |view, window, cx| {
                finish(view, token, run, checks, window, cx)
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
    mut checks: Vec<KeyCheck>,
    window: &mut Window,
    cx: &mut Context<SettingsView>,
) {
    let state = &mut view.panels.ai;
    if state.token != token {
        return;
    }
    state.checking = None;
    checks.retain(|check| check.verdict != Verdict::Superseded);
    if checks.is_empty() {
        cx.notify();
        return;
    }
    let from_paste = run.pasted().is_some();
    if let Some((text, _)) = run.pasted() {
        state.last_checked = Some(text.to_string());
    }
    state.last_run = Some(run.clone());
    let saved = checks.iter().any(|check| check.saved);
    if matches!(run, Run::Several { .. }) {
        state.choosing_service = false;
        state.check = None;
        state.checks = checks;
    } else {
        let check = checks.swap_remove(0);
        state.choosing_service = check.verdict == Verdict::NeedService;
        state.checks.clear();
        state.check = Some(check);
    }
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
    state.last_checked = None;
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
                let pending_shown = if view.panels.ai.effort_in_flight {
                    super::ai::active_provider(&view.prefs.ai).and_then(|held| {
                        view.panels
                            .ai
                            .cards
                            .iter()
                            .find(|c| c.provider_id == held.id)
                            .and_then(|c| c.effort.as_ref())
                            .and_then(|b| b.shown)
                    })
                } else {
                    None
                };
                let state = &mut view.panels.ai;
                state.cards = cards;
                state.cards_loaded = true;
                keep_naming(state);
                if let Some(level) = pending_shown {
                    apply_optimistic_effort(&mut view.panels.ai.cards, &view.prefs.ai, Some(level));
                }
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
    line: Option<usize>,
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
        KeyButton::NameKey { provider_id } => open_naming(
            view,
            provider_id.clone(),
            NamingAt::Verdict,
            String::new(),
            window,
            cx,
        ),
        KeyButton::ReplaceInstead {
            provider_id,
            old_id,
            ..
        } => replace_instead(view, line, provider_id.clone(), old_id.clone(), window, cx),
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
        KeyButton::UseForNewChats {
            provider_id,
            model,
            ..
        } => set_default(
            view,
            provider_id.clone(),
            model.clone(),
            Said::Line(line, button.clone()),
            cx,
        ),
    }
}

fn replace_instead(
    view: &mut SettingsView,
    line: Option<usize>,
    new_id: String,
    old_id: String,
    window: &mut Window,
    cx: &mut Context<SettingsView>,
) {
    view.panels.ai_error = None;
    let token = view.panels.ai.token;
    let replaced_id = new_id.clone();
    let answer = view.brain.ai_replace_key(new_id, old_id);
    cx.spawn_in(window, async move |weak, cx| {
        polled("settings ai replace key", async move {
            let res = answer.await;
            let _ = weak.update_in(cx, |view, window, cx| {
                let fresh = view.panels.ai.token == token;
                match res {
                    Ok(said) => {
                        if view
                            .panels
                            .ai
                            .naming
                            .as_ref()
                            .is_some_and(|naming| naming.provider_id == replaced_id)
                        {
                            view.panels.ai.naming = None;
                        }
                        if fresh {
                            if let Some(check) = line_of(&mut view.panels.ai, line) {
                                if !said.is_empty() {
                                    check.words = said;
                                }
                                check.buttons.clear();
                            }
                        }
                    }
                    Err(err) => view.panels.ai_error = Some(err.into()),
                }
                refresh_keys(view, cx);
                refresh_spending(view, cx);
                if fresh {
                    let paste = view.panels.ai.paste.clone();
                    paste.update(cx, |field, cx| field.focus(window, cx));
                }
                cx.notify();
            });
        })
        .await
    })
    .detach();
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

/// Where the words a new default answers with are shown: in place of the verdict (a model row),
/// or on the verdict line whose button was pressed, which loses that button.
enum Said {
    Row,
    Line(Option<usize>, KeyButton),
}

fn set_default(
    view: &mut SettingsView,
    provider_id: String,
    model: String,
    said: Said,
    cx: &mut Context<SettingsView>,
) {
    view.panels.ai_error = None;
    let token = view.panels.ai.token;
    let answer = view.brain.ai_set_default(provider_id, model);
    let brain = view.brain.clone();
    cx.spawn(async move |weak, cx| {
        polled("settings ai set default", async move {
            let res = answer.await;
            let cards = brain.ai_keys().await;
            let _ = weak.update(cx, |view, cx| {
                match res {
                    Ok(answered) => {
                        let state = &mut view.panels.ai;
                        if state.token == token {
                            match said {
                                Said::Row => {
                                    state.checks.clear();
                                    state.choosing_service = false;
                                    state.check = Some(KeyCheck {
                                        verdict: Verdict::Accepted,
                                        words: answered,
                                        ..KeyCheck::default()
                                    });
                                }
                                Said::Line(line, pressed) => {
                                    if let Some(check) = line_of(state, line) {
                                        check.words = answered;
                                        check.buttons.retain(|held| *held != pressed);
                                    }
                                }
                            }
                        }
                    }
                    Err(err) => view.panels.ai_error = Some(err.into()),
                }
                view.panels.ai.cards = cards;
                keep_naming(&mut view.panels.ai);
                cx.notify();
            });
        })
        .await
    })
    .detach();
}

/// Handles edits and blur for the standing Instructions textarea.
pub fn instructions_event(
    view: &mut SettingsView,
    event: &InputEvent,
    window: &mut Window,
    cx: &mut Context<SettingsView>,
) {
    match event {
        InputEvent::Change => {
            let text = view
                .panels
                .ai
                .instructions
                .input
                .read(cx)
                .value()
                .to_string();
            let kept = if text.chars().count() > INSTRUCTIONS_MOST {
                let cut: String = text.chars().take(INSTRUCTIONS_MOST).collect();
                view.panels.ai.instructions.cut = true;
                let value = cut.clone();
                view.panels
                    .ai
                    .instructions
                    .input
                    .update(cx, |field, cx| field.set_value(value, window, cx));
                cut
            } else {
                view.panels.ai.instructions.cut = false;
                text
            };
            view.panels.ai.instructions.dirty = kept != view.prefs.ai.instructions;
            view.panels.ai.instructions.saved_flash = false;
            view.panels.ai.instructions.error = None;
            cx.notify();
        }
        InputEvent::Blur => {
            if view.panels.ai.instructions.dirty {
                save_instructions(view, cx);
            }
        }
        InputEvent::Focus | InputEvent::PressEnter { .. } => {}
    }
}

/// Saves the Instructions field through the core, screening for keys and keeping errors inline.
pub fn save_instructions(view: &mut SettingsView, cx: &mut Context<SettingsView>) {
    let text = view
        .panels
        .ai
        .instructions
        .input
        .read(cx)
        .value()
        .to_string();
    if text == view.prefs.ai.instructions {
        view.panels.ai.instructions.dirty = false;
        view.panels.ai.instructions.error = None;
        cx.notify();
        return;
    }
    if view.panels.ai.instructions.saving_text.as_deref() == Some(text.as_str()) {
        return;
    }
    view.panels.ai.instructions.save_token =
        view.panels.ai.instructions.save_token.wrapping_add(1);
    let token = view.panels.ai.instructions.save_token;
    view.panels.ai.instructions.saving_text = Some(text.clone());
    let answer = view.brain.ai_set_instructions(text);
    cx.spawn(async move |weak, cx| {
        polled("settings ai set instructions", async move {
            let res = answer.await;
            let _ = weak.update(cx, |view, cx| {
                if view.panels.ai.instructions.save_token != token {
                    return;
                }
                view.panels.ai.instructions.saving_text = None;
                match res {
                    Ok(kept) => {
                        let current = view
                            .panels
                            .ai
                            .instructions
                            .input
                            .read(cx)
                            .value()
                            .to_string();
                        view.prefs.ai.instructions = kept.clone();
                        view.last_saved_prefs.ai.instructions = kept.clone();
                        let clean = current == kept;
                        view.panels.ai.instructions.dirty = !clean;
                        view.panels.ai.instructions.error = None;
                        view.panels.ai.instructions.saved_flash = clean;
                        if clean {
                            cx.spawn(async move |weak_flash, cx| {
                                polled("settings ai instructions saved flash", async move {
                                    cx.background_executor().timer(SAVED_FLASH_DURATION).await;
                                    let _ = weak_flash.update(cx, |view, cx| {
                                        if view.panels.ai.instructions.save_token == token
                                            && view.panels.ai.instructions.saved_flash
                                        {
                                            view.panels.ai.instructions.saved_flash = false;
                                            cx.notify();
                                        }
                                    });
                                })
                                .await
                            })
                            .detach();
                        }
                    }
                    Err(err) => {
                        view.panels.ai.instructions.saved_flash = false;
                        view.panels.ai.instructions.error = Some(err.into());
                    }
                }
                cx.notify();
            });
        })
        .await
    })
    .detach();
}

fn apply_optimistic_effort(
    cards: &mut [KeyCard],
    ai: &flashrail_core::preferences::Ai,
    effort: Option<Effort>,
) {
    let Some(default_id) = super::ai::active_provider(ai).map(|held| held.id.as_str()) else {
        return;
    };
    if let Some(card) = cards.iter_mut().find(|c| c.provider_id == default_id) {
        if let Some(band) = card.effort.as_mut() {
            band.shown = effort
                .filter(|level| band.levels.iter().any(|l| l.effort == *level))
                .or(band.usual);
        }
    }
}

fn set_effort(
    view: &mut SettingsView,
    effort: Option<Effort>,
    cx: &mut Context<SettingsView>,
) {
    view.panels.ai_error = None;
    apply_optimistic_effort(&mut view.panels.ai.cards, &view.prefs.ai, effort);
    if view.panels.ai.effort_in_flight {
        view.panels.ai.pending_effort = effort;
        cx.notify();
        return;
    }
    view.panels.ai.effort_in_flight = true;
    launch_set_effort(view, effort, cx);
    cx.notify();
}

fn launch_set_effort(
    view: &mut SettingsView,
    effort: Option<Effort>,
    cx: &mut Context<SettingsView>,
) {
    let brain = view.brain.clone();
    cx.spawn(async move |weak, cx| {
        polled("settings ai set effort", async move {
            let res = brain.ai_set_effort(None, effort).await;
            let drained = weak
                .update(cx, |view, cx| {
                    if let Err(err) = res {
                        view.panels.ai_error = Some(err.into());
                    }
                    if let Some(next) = view.panels.ai.pending_effort.take() {
                        launch_set_effort(view, Some(next), cx);
                        cx.notify();
                        return false;
                    }
                    true
                })
                .unwrap_or(false);
            if !drained {
                return;
            }
            let cards = brain.ai_keys().await;
            let _ = weak.update(cx, |view, cx| {
                if let Some(next) = view.panels.ai.pending_effort.take() {
                    launch_set_effort(view, Some(next), cx);
                    cx.notify();
                    return;
                }
                view.panels.ai.effort_in_flight = false;
                view.panels.ai.cards = cards;
                keep_naming(&mut view.panels.ai);
                cx.notify();
            });
        })
        .await
    })
    .detach();
}

fn set_plan(view: &mut SettingsView, provider_id: String, plan: PlanChoice, cx: &mut Context<SettingsView>) {
    let brain = view.brain.clone();
    cx.spawn(async move |weak, cx| {
        polled("settings ai set plan", async move {
            brain.ai_set_plan(provider_id, plan).await;
            let cards = brain.ai_keys().await;
            let _ = weak.update(cx, |view, cx| {
                view.panels.ai.cards = cards;
                keep_naming(&mut view.panels.ai);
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
    let state = &mut view.panels.ai;
    state.checking_cards.insert(provider_id.clone());
    state.checked_now.remove(&provider_id);
    cx.notify();
    cx.spawn(async move |weak, cx| {
        polled("settings ai check card again", async move {
            let card = brain.ai_check_again(provider_id.clone()).await;
            let _ = weak.update(cx, |view, cx| {
                let state = &mut view.panels.ai;
                state.checking_cards.remove(&provider_id);
                let held = state
                    .cards
                    .iter_mut()
                    .find(|held| held.provider_id == card.provider_id);
                let unchanged = held.as_deref() == Some(&card);
                if unchanged {
                    state.checked_now.insert(card.provider_id.clone(), card.clone());
                }
                match held {
                    Some(held) => *held = card,
                    None => state.cards.push(card),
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
                state.last_checked = None;
                match res {
                    Ok(said) => {
                        state.check = None;
                        state.checks.clear();
                        state.note = (!said.is_empty()).then_some(said);
                    }
                    Err(err) => view.panels.ai_error = Some(err.into()),
                }
                keep_naming(&mut view.panels.ai);
                cx.notify();
            });
        })
        .await
    })
    .detach();
}

fn reset_spending(view: &mut SettingsView, accounts: Vec<String>, cx: &mut Context<SettingsView>) {
    let brain = view.brain.clone();
    cx.spawn(async move |weak, cx| {
        polled("settings ai reset spending", async move {
            for account in accounts {
                let _ = brain.ai_usage_reset(account).await;
            }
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
                        keep_naming(&mut view.panels.ai);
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
    state.instructions.sync(&prefs.ai.instructions, window, cx);
}

fn quiet(text: impl Into<SharedString>, ink: Hsla) -> Div {
    div()
        .text_size(px(HINT_TEXT))
        .line_height(px(HINT_LINE))
        .text_color(ink)
        .child(text.into())
}

fn body(text: impl Into<SharedString>, ink: Hsla) -> Div {
    div()
        .text_size(px(BODY_TEXT))
        .line_height(px(BODY_LINE))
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
        Tone::Caution => Some("warning"),
        Tone::Paid | Tone::Neutral | Tone::Unavailable => None,
    }
}

fn refused(verdict: Verdict) -> bool {
    !matches!(
        verdict,
        Verdict::Accepted
            | Verdict::AcceptedUnlisted
            | Verdict::AlreadyAdded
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
    link_with(view, weak, selector, label, false, on_press)
}

fn quiet_link(
    view: &SettingsView,
    weak: &WeakEntity<SettingsView>,
    selector: String,
    label: impl Into<SharedString>,
    on_press: impl Fn(&mut Window, &mut App) + 'static,
) -> Div {
    link_with(view, weak, selector, label, true, on_press)
}

fn link_with(
    view: &SettingsView,
    weak: &WeakEntity<SettingsView>,
    selector: String,
    label: impl Into<SharedString>,
    quiet: bool,
    on_press: impl Fn(&mut Window, &mut App) + 'static,
) -> Div {
    let t = view.tokens;
    let cb = Rc::new(on_press);
    let cb_kbd = cb.clone();
    let focused = register_kbd_control(Some(Rc::new(move |window, cx| cb_kbd(window, cx))), None);
    let id = SharedString::from(selector.clone());
    let over = view.is_hovered(&selector);
    let (rest, hover) = if quiet {
        (t.text_secondary, t.text_primary)
    } else {
        (t.text_primary, t.text_secondary)
    };
    div().flex_none().debug_selector(move || selector).child(
        div()
            .id(id.clone())
            .px(px(2.0))
            .rounded(px(CONTROL_RADIUS))
            .when(focused, |this| this.shadow(focus_ring_shadows(&t)))
            .cursor_pointer()
            .text_size(px(if quiet { HINT_TEXT } else { BODY_TEXT }))
            .line_height(px(if quiet { HINT_LINE } else { BODY_LINE }))
            .when(!quiet, |this| this.font_weight(FontWeight::MEDIUM))
            .text_color(if over { hover } else { rest })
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
    let mut surfaces: Vec<AnyElement> = Vec::new();
    let mut rows: Vec<AnyElement> = Vec::new();

    if view.panels.ai.cards_loaded && view.panels.ai.cards.is_empty() {
        let empty = empty_card(view, &weak);
        rows.push(
            view.anchor_block(RowAnchor::AiProvider, empty)
                .into_any_element(),
        );
    }

    rows.push(paste_row(view, &weak).into_any_element());
    if view.panels.ai.custom_open {
        rows.push(custom_form(view, &weak).into_any_element());
    }
    surfaces.push(tray(rows, None, &t).into_any_element());

    let cards = view.panels.ai.cards.clone();
    let default_id = super::ai::active_provider(&view.prefs.ai).map(|held| held.id.clone());
    for (at, card) in cards.iter().enumerate() {
        let is_default = default_id.as_deref() == Some(card.provider_id.as_str());
        let surface = tray(key_card(view, card, is_default, narrow, &weak), None, &t);
        let tracked = track_card(view, &card.provider_id, surface);
        surfaces.push(if at == 0 {
            view.anchor_block(RowAnchor::AiProvider, tracked)
                .into_any_element()
        } else {
            tracked.into_any_element()
        });
    }
    land_on_pending_card(view);

    let mut rows: Vec<AnyElement> = Vec::new();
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
                    .line_height(px(BODY_LINE))
                    .text_color(t.text_secondary)
                    .child(words::how_costs_work())
                    .into_any_element()],
                &t,
            )
            .into_any_element(),
        );
    }
    surfaces.push(tray(rows, None, &t).into_any_element());

    section_bare(
        "Your AI keys",
        None,
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(PROVIDER_GAP))
            .children(surfaces),
        &t,
    )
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
                .line_height(px(BODY_LINE))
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
                            .line_height(px(BODY_LINE))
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

fn paste_row(view: &mut SettingsView, weak: &WeakEntity<SettingsView>) -> Div {
    let t = view.tokens;
    let state = &view.panels.ai;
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
        .child(div().w_full().flex().child(field));

    view.panels.ai.verdict_first_control = None;
    if let Some(status) = status_line(view, weak) {
        block = block.child(status);
    }
    if let Some(note) = view.panels.ai.note.clone() {
        block = block.child(quiet(note, t.text_secondary).debug_selector(|| "ai-note".to_string()));
    }
    if let Some(err) = view.panels.ai_error.clone() {
        block = block.child(quiet(err, t.danger_text));
    }
    view.anchor_block(RowAnchor::AiKey, block)
}

fn status_line(view: &mut SettingsView, weak: &WeakEntity<SettingsView>) -> Option<Div> {
    let t = view.tokens;
    let first = view.kbd_controls.borrow().len();
    if let Some(checking) = view.panels.ai.checking.as_ref() {
        let said = match checking.run.service() {
            Some(service) if checking.long => words::checking_long(service),
            Some(service) => words::checking(service),
            None => "Checking…".to_string(),
        };
        let line = div()
            .w_full()
            .flex()
            .items_start()
            .gap(px(10.0))
            .child(
                quiet(said, t.text_muted)
                    .min_w_0()
                    .debug_selector(|| "ai-checking".to_string()),
            )
            .child(quiet_link(
                view,
                weak,
                "ai-stop-checking".to_string(),
                STOP_CHECKING,
                on_view(weak, |view, _, cx| stop_checking(view, cx)),
            ));
        view.panels.ai.verdict_first_control = Some(first);
        return Some(line);
    }

    let checks = view.panels.ai.checks.clone();
    if !checks.is_empty() {
        let mut block = div().w_full().flex().flex_col().gap(px(8.0));
        let mut any = false;
        let mut offers_chat = false;
        for (at, check) in checks.iter().enumerate() {
            offers_chat |= check.buttons.contains(&KeyButton::OpenChat);
            let selector = format!("ai-verdict-{at}");
            let naming_verdict = view
                .panels
                .ai
                .naming
                .as_ref()
                .filter(|naming| naming.at == NamingAt::Verdict)
                .map(|naming| naming.provider_id.as_str());
            let pressable: Vec<(usize, KeyButton)> = check
                .buttons
                .iter()
                .cloned()
                .enumerate()
                .filter(|(_, pressed)| {
                    matches!(
                        pressed,
                        KeyButton::UseForNewChats { .. }
                            | KeyButton::NameKey { .. }
                            | KeyButton::ReplaceInstead { .. }
                    )
                })
                .filter(|(_, pressed)| match pressed {
                    KeyButton::NameKey { provider_id } => naming_verdict != Some(provider_id.as_str()),
                    _ => true,
                })
                .collect();
            let mut line = div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(verdict_words(view, check, selector.clone()));
            if !pressable.is_empty() {
                any = true;
                line = line.child(key_buttons(view, weak, &selector, Some(at), pressable));
            }
            if let Some(naming) =
                naming_block(view, check.provider_id.as_deref(), NamingAt::Verdict)
            {
                line = line.child(naming);
            }
            block = block.child(line);
        }
        if offers_chat && view.brain.can_open_ask() {
            any = true;
            block = block.child(div().flex().child(open_chat_button(view, weak)));
        }
        if any {
            view.panels.ai.verdict_first_control = Some(first);
        }
        return Some(block);
    }

    if view.panels.ai.check.is_none() {
        if !view.brain.can_open_ask() || view.panels.ai.cards.is_empty() {
            return None;
        }
        view.panels.ai.verdict_first_control = Some(first);
        return Some(div().flex().child(open_chat_button(view, weak)));
    }
    verdict_block(view, weak, first)
}

fn open_chat_button(view: &SettingsView, weak: &WeakEntity<SettingsView>) -> Div {
    button(
        view,
        "ai-open-chat".to_string(),
        words::key_button(&KeyButton::OpenChat),
        on_view(weak, |view, window, cx| {
            press_key_button(view, None, &KeyButton::OpenChat, window, cx)
        }),
    )
}

fn verdict_words(view: &mut SettingsView, check: &KeyCheck, selector: String) -> Div {
    let t = view.tokens;
    let mark = if refused(check.verdict) || check.verdict == Verdict::NeedService {
        "warning"
    } else {
        "check"
    };
    let glyph = glyph(view, mark, t.text_secondary);
    div()
        .w_full()
        .flex()
        .items_start()
        .gap(px(8.0))
        .debug_selector(move || selector)
        .child(div().pt(px(2.0)).flex_none().child(glyph))
        .child(body(check.words.clone(), t.text_primary).flex_1().min_w_0())
}

fn key_buttons(
    view: &SettingsView,
    weak: &WeakEntity<SettingsView>,
    selector: &str,
    line: Option<usize>,
    pressable: Vec<(usize, KeyButton)>,
) -> Div {
    let t = view.tokens;
    let mut buttons = div().flex().flex_wrap().items_center().gap(px(8.0));
    for (at, pressed) in pressable {
        let label = words::key_button(&pressed);
        let armed_label = match &pressed {
            KeyButton::ReplaceInstead { old, .. } => Some(words::confirm_replace(old)),
            _ => None,
        };
        buttons = match armed_label {
            Some(armed_label) => {
                let key = format!("ai-replace-instead-{}", line.unwrap_or(0));
                let armed = view.is_action_armed(&key);
                let arm = key.clone();
                buttons.child(
                    div()
                        .flex_none()
                        .debug_selector({
                            let key = key.clone();
                            move || key
                        })
                        .child(confirm_button(
                            SharedString::from(key),
                            label,
                            armed_label,
                            armed,
                            &t,
                            on_view(weak, move |view, window, cx| {
                                if view.confirm_or_arm(&arm, cx) {
                                    press_key_button(view, line, &pressed, window, cx);
                                }
                            }),
                        )),
                )
            }
            None => buttons.child(button(
                view,
                format!("{selector}-button-{at}"),
                label,
                on_view(weak, move |view, window, cx| {
                    press_key_button(view, line, &pressed, window, cx)
                }),
            )),
        };
    }
    buttons
}

fn naming_block(view: &SettingsView, provider_id: Option<&str>, at: NamingAt) -> Option<Div> {
    let t = view.tokens;
    let naming = view
        .panels
        .ai
        .naming
        .as_ref()
        .filter(|naming| naming.at == at && Some(naming.provider_id.as_str()) == provider_id)?;
    let field = div()
        .w_full()
        .max_w(px(NAME_FIELD_WIDTH))
        .debug_selector(|| "ai-name-field".to_string())
        .child(inline_text_field(
            &naming.field,
            false,
            naming.error.is_some(),
            &t,
        ));
    Some(
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(NAME_ERROR_GAP))
            .child(field)
            .when_some(naming.error.clone(), |this, error| {
                this.child(name_error(error, &t))
            }),
    )
}

fn name_error(error: SharedString, t: &SettingsTokens) -> Div {
    quiet(error, t.danger_text).debug_selector(|| "ai-name-error".to_string())
}

fn verdict_block(view: &mut SettingsView, weak: &WeakEntity<SettingsView>, first: usize) -> Option<Div> {
    let check = view.panels.ai.check.clone()?;
    let choosing = view.panels.ai.choosing_service;
    let can_open_ask = view.brain.can_open_ask();
    let mut block = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(verdict_words(view, &check, "ai-verdict".to_string()));

    let naming_verdict = view
        .panels
        .ai
        .naming
        .as_ref()
        .filter(|naming| naming.at == NamingAt::Verdict)
        .map(|naming| naming.provider_id.as_str());
    let pressable: Vec<(usize, KeyButton)> = check
        .buttons
        .iter()
        .cloned()
        .enumerate()
        .filter(|(_, pressed)| !(*pressed == KeyButton::OpenChat && !can_open_ask))
        .filter(|(_, pressed)| !(*pressed == KeyButton::ChooseService && choosing))
        .filter(|(_, pressed)| match pressed {
            KeyButton::NameKey { provider_id } => naming_verdict != Some(provider_id.as_str()),
            _ => true,
        })
        .collect();
    let mut any = !pressable.is_empty();
    let mut buttons = key_buttons(view, weak, "ai-verdict", None, pressable);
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
    if let Some(naming) = naming_block(view, check.provider_id.as_deref(), NamingAt::Verdict) {
        block = block.child(naming);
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
    .size(px(TRACKER_SIZE));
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
            .set_offset(point(px(0.0), px(-(y - LANDING_MARGIN).max(0.0))));
    }
}

fn key_card(
    view: &mut SettingsView,
    card: &KeyCard,
    is_default: bool,
    narrow: bool,
    weak: &WeakEntity<SettingsView>,
) -> Vec<AnyElement> {
    let t = view.tokens;
    let id = card.provider_id.clone();
    let mark = view
        .icons
        .ai_mark(&id, MARK_SIZE as u32, mark_ink(t.text_secondary));
    let opened = view.panels.ai.opened_card.as_deref() == Some(id.as_str());
    let remove_key_name = format!("ai-remove-{id}");
    let armed = view.is_action_armed(&remove_key_name);
    let checking = view.panels.ai.checking_cards.contains(&id);
    let status = view.panels.ai.card_status(card);
    let status_ink = if checking {
        t.text_muted
    } else {
        tone_ink(card.status_tone, &t)
    };

    let again_id = id.clone();
    let remove_id = id.clone();
    let remove_arm = remove_key_name.clone();
    let naming = view
        .panels
        .ai
        .naming
        .as_ref()
        .filter(|naming| naming.at == NamingAt::Card && naming.provider_id == id)
        .map(|naming| (naming.field.clone(), naming.error.clone()));
    let title = match &naming {
        Some((field, error)) => div().flex_1().min_w_0().child(
            div()
                .w_full()
                .max_w(px(NAME_FIELD_WIDTH))
                .debug_selector(|| "ai-name-field".to_string())
                .child(inline_text_field(field, true, error.is_some(), &t)),
        ),
        None => div()
            .flex_1()
            .min_w_0()
            .text_size(px(TITLE_TEXT))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.text_primary)
            .truncate()
            .child(card.name.clone()),
    };
    let rename = (card.nameable && naming.is_none()).then(|| {
        let rename_id = id.clone();
        let label = card.label.clone();
        button(
            view,
            format!("ai-rename-{id}"),
            RENAME,
            on_view(weak, move |view, window, cx| {
                open_naming(
                    view,
                    rename_id.clone(),
                    NamingAt::Card,
                    label.clone(),
                    window,
                    cx,
                )
            }),
        )
    });
    let title_line = div()
        .w_full()
        .flex()
        .when(narrow, |this| this.flex_wrap())
        .items_center()
        .gap(px(MARK_GAP))
        .child(
            img(ImageSource::Image(mark))
                .size(px(MARK_SIZE))
                .flex_none(),
        )
        .child(title)
        .children(rename)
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
    let place_line = div()
        .pl(px(MARK_SIZE + MARK_GAP))
        .flex()
        .items_center()
        .gap(px(4.0))
        .child(quiet(card.place.clone(), t.text_muted))
        .child(quiet("·", t.text_muted))
        .child(quiet(status, status_ink).debug_selector({
            let id = id.clone();
            move || format!("ai-card-status-{id}")
        }));
    let is_naming = naming.is_some();
    let name_error_line = naming
        .and_then(|(_, error)| error)
        .map(|error| div().pl(px(MARK_SIZE + MARK_GAP)).child(name_error(error, &t)));
    let header = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(if is_naming { 4.0 } else { 2.0 }))
        .child(title_line)
        .children(name_error_line)
        .child(place_line);

    let mut main = div()
        .w_full()
        .px(px(ROW_PAD_X))
        .py(px(12.0))
        .flex()
        .flex_col()
        .gap(px(10.0))
        .debug_selector({
            let id = id.clone();
            move || format!("ai-card-{id}")
        })
        .child(header);

    if let Some(notice) = card.notice.clone() {
        main = main.child(quiet(notice, t.text_primary));
    }
    if !card.verdict_words.is_empty() {
        let warning = glyph(view, "warning", t.text_secondary);
        main = main.child(
            div()
                .flex()
                .items_start()
                .gap(px(8.0))
                .child(div().pt(px(2.0)).flex_none().child(warning))
                .child(body(card.verdict_words.clone(), t.text_primary).flex_1().min_w_0()),
        );
    }
    if let Some(plan) = card.plan.clone() {
        main = main.child(plan_block(view, &id, card.service, &plan, weak));
    }
    if is_default {
        if let Some(band) = card.effort.as_ref().filter(|band| !band.levels.is_empty()) {
            main = main.child(effort_block(view, &id, band, narrow, weak));
        }
    }
    main = main.child(model_list(view, card, is_default, weak));

    let mut rows = vec![main];
    rows.extend(group_rows(view, card, is_default, weak));
    rows.push(advanced_block(view, card, is_default, weak));
    rows.into_iter()
        .map(|row| {
            div()
                .w_full()
                .when(opened, |this| this.bg(t.row_highlight))
                .child(row)
                .into_any_element()
        })
        .collect()
}

fn effort_block(
    view: &mut SettingsView,
    provider_id: &str,
    band: &EffortBand,
    narrow: bool,
    weak: &WeakEntity<SettingsView>,
) -> Div {
    let t = view.tokens;
    let options: Vec<SegmentedOption> = band
        .levels
        .iter()
        .map(|level| SegmentedOption {
            value: SharedString::from(level.effort.wire()),
            label: SharedString::from(level.word.clone()),
        })
        .collect();
    let selected = band.shown.map(Effort::wire).unwrap_or("");
    let meaning = band
        .shown
        .and_then(|shown| band.levels.iter().find(|level| level.effort == shown))
        .map(|level| level.meaning.as_str())
        .unwrap_or(band.none_chosen.as_str());
    let stacked = narrow || band.levels.len() >= 5;
    let weak_change = weak.clone();
    let row_selector = format!("ai-effort-{provider_id}");
    let seg_selector = format!("ai-effort-segmented-{provider_id}");
    let meaning_selector = format!("ai-effort-meaning-{provider_id}");
    let cost_selector = format!("ai-effort-cost-{provider_id}");
    let left_col = div()
        .when(!stacked, |this| this.flex_1().min_w_0())
        .when(stacked, |this| this.w_full())
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(
            div()
                .text_size(px(TITLE_TEXT))
                .line_height(px(BODY_LINE))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_primary)
                .child("Effort for new chats"),
        )
        .child(
            quiet(meaning.to_string(), t.text_secondary)
                .debug_selector(move || meaning_selector),
        )
        .when(!band.cost.is_empty(), |this| {
            this.child(
                quiet(band.cost.clone(), t.text_muted)
                    .debug_selector(move || cost_selector),
            )
        });
    let control = div()
        .flex_none()
        .debug_selector(move || seg_selector)
        .child(segmented(
            "ai-effort",
            &options,
            selected,
            false,
            &t,
            move |chosen, _, cx| {
                if let Some(level) = Effort::from_wire(chosen.as_ref()) {
                    if let Some(view) = weak_change.upgrade() {
                        view.update(cx, |view, cx| {
                            set_effort(view, Some(level), cx)
                        });
                    }
                }
            },
        ));
    let row = div()
        .w_full()
        .pt(px(10.0))
        .pb(px(10.0))
        .border_t_1()
        .border_b_1()
        .border_color(t.row_hairline)
        .flex()
        .when(stacked, |this| this.flex_col().items_start().gap(px(8.0)))
        .when(!stacked, |this| {
            this.items_center().justify_between().gap(px(12.0))
        })
        .debug_selector(move || row_selector)
        .child(left_col)
        .child(control);
    view.anchor_block(RowAnchor::AiEffort, row)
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
                .line_height(px(BODY_LINE))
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
    anchored(view, is_default, RowAnchor::AiModel, block)
}

fn group_rows(
    view: &mut SettingsView,
    card: &KeyCard,
    is_default: bool,
    weak: &WeakEntity<SettingsView>,
) -> Vec<Div> {
    let t = view.tokens;
    let id = card.provider_id.clone();
    let mut row_at = card
        .offers
        .iter()
        .filter(|offer| offer.group == Group::Main)
        .count()
        .min(if view.panels.ai.is_open(&disclosure_key(&id, "all")) {
            usize::MAX
        } else {
            MAIN_ROWS_SHOWN
        });
    let mut found = Vec::new();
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
        let mut row = div().w_full().flex().flex_col().child(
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
            row = row.child(div().w_full().px(px(ROW_PAD_X)).pb(px(12.0)).child(rows));
        }
        found.push(row);
    }
    found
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
        on_view(weak, move |view, _, cx| {
            set_default(view, id.clone(), model.clone(), Said::Row, cx)
        })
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
    let offers_default = pickable && (over || focused);
    let make_default_selector = format!("ai-make-default-{provider_id}-{at}");
    let detail_selector = format!("ai-model-detail-{provider_id}-{at}");

    let first = div()
        .w_full()
        .flex()
        .items_center()
        .gap(px(8.0))
        .line_height(px(BODY_LINE))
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
                })
                .when(offers_default, |this| {
                    this.child(
                        div()
                            .flex_none()
                            .debug_selector(move || make_default_selector)
                            .text_size(px(HINT_TEXT))
                            .text_color(t.text_secondary)
                            .child(MAKE_DEFAULT),
                    )
                }),
        )
        .child(
            div()
                .flex_none()
                .max_w(px(MODEL_LABEL_MAX_WIDTH))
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
                .when(!offer.detail.is_empty(), |this| {
                    this.child(
                        div()
                            .w_full()
                            .debug_selector(move || detail_selector)
                            .truncate()
                            .text_size(px(HINT_TEXT))
                            .line_height(px(HINT_LINE))
                            .text_color(t.text_muted)
                            .child(offer.detail.clone()),
                    )
                }),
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
                .line_height(px(BODY_LINE))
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
                    .line_height(px(BODY_LINE))
                    .text_color(t.text_secondary)
                    .child(if said.is_empty() {
                        "Nothing yet".to_string()
                    } else {
                        said
                    }),
            )
    };
    let nothing_spent = view.panels.ai.cards_loaded
        && view.panels.ai.cards.is_empty()
        && spending.this_month.long.is_empty()
        && spending.all_time.long.is_empty()
        && spending.by_service.is_empty();
    let totals = if nothing_spent {
        div()
            .w_full()
            .px(px(ROW_PAD_X))
            .py(px(10.0))
            .debug_selector(|| "ai-spending".to_string())
            .child(
                body(NOTHING_SPENT_YET, t.text_secondary)
                    .debug_selector(|| "ai-nothing-spent".to_string()),
            )
    } else {
        div()
            .w_full()
            .flex()
            .flex_col()
            .debug_selector(|| "ai-spending".to_string())
            .child(total(words::ai_chat_this_month(), spending.this_month.long.clone()))
            .child(total(words::ai_chat_all_time(), spending.all_time.long.clone()))
    };
    let mut rows = vec![view
        .anchor_block(RowAnchor::AiSpending, totals)
        .into_any_element()];
    for spent in &spending.by_service {
        let key = format!("ai-reset-{}", spent.provider_id);
        let armed = view.is_action_armed(&key);
        let accounts: Vec<String> = std::iter::once(spent.provider_id.clone())
            .chain(spent.also.iter().cloned())
            .collect();
        let arm = key.clone();
        rows.push(
            div()
                .w_full()
                .px(px(ROW_PAD_X))
                .py(px(9.0))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(14.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(BODY_TEXT))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.text_primary)
                                .child(spent.name.clone()),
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
                                            reset_spending(view, accounts.clone(), cx);
                                        }
                                    }),
                                )),
                        ),
                )
                .child(quiet(
                    if spent.this_month.long.is_empty() {
                        "Nothing this month".to_string()
                    } else {
                        spent.this_month.long.clone()
                    },
                    t.text_secondary,
                ))
                .into_any_element(),
        );
    }
    if spending.checked.is_empty() {
        return section("Spending", None, rows, &t);
    }
    let footer = div()
        .w_full()
        .px(px(ROW_PAD_X))
        .py(px(8.0))
        .text_size(px(HINT_TEXT))
        .line_height(px(HINT_LINE))
        .text_color(t.text_muted)
        .child(spending.checked.clone())
        .into_any_element();
    section_with_footer("Spending", None, rows, footer, &t)
}
