//! AI Chat's model picker: every model the configured keys can use, the recent ones first and
//! the rest grouped by key, opened above the composer's chip or below the title capsule. Rows
//! keep one height; a row its key cannot use is quieter and the arrows pass over it.

use std::time::Duration;

use flashrail_core::ai::catalog::effort::Effort;
use flashrail_core::ai::catalog::{
    words, ChoiceGroup, Choices, EffortBand, ModelOffer, Surface, SETTINGS_KEYS,
};
use gpui_kit::base::input::{Input, InputEvent, InputState};
use gpui_kit::{
    anchored, deferred, div, linear_color_stop, linear_gradient, point, prelude::*, px, Anchor,
    AnyElement, Bounds, ClickEvent, Context, Entity, FocusHandle, Focusable, FontWeight,
    KeystrokeEvent, MouseDownEvent, Pixels, Role, ScrollHandle, SharedString, Subscription, Window,
};

use super::AskView;
use crate::ui::guard::{guard, polled};
use crate::ui::settings::tokens::CONTROL_RADIUS;
use crate::ui::theme;

const WIDTH: f32 = 340.0;
const ROW_HEIGHT: f32 = 44.0;
const HEAD_HEIGHT: f32 = 26.0;
const HEAD_GAP_TOP: f32 = 8.0;
const HEAD_PAD_TOP: f32 = 6.0;
const SEARCH_HEIGHT: f32 = 30.0;
const FOOT_HEIGHT: f32 = 32.0;
const RADIUS: f32 = 12.0;
const ROW_RADIUS: f32 = 8.0;
const INSET: f32 = 6.0;
const ROW_INSET: f32 = 10.0;
const OPENER_GAP: f32 = 6.0;
const LINE_GAP: f32 = 2.0;
const ITEM_GAP: f32 = 8.0;
const MARK: f32 = 12.0;
const NAME_TEXT: f32 = 12.0;
const SMALL_TEXT: f32 = 10.0;
const TALLEST: f32 = 0.6;
const SEARCH_FROM: usize = 10;
const PAGE: usize = 6;
const TYPED_RESETS: Duration = Duration::from_secs(1);
const DEFAULT_MARK: &str = "Default";
const RECENT: &str = "Recent";
const LOADING: &str = "Loading\u{2026}";
const SEARCH_PLACEHOLDER: &str = "Search models";
const LIST_FADE_HEIGHT: f32 = 14.0;
const LIST_PAD_BOTTOM: f32 = 10.0;
const BAND_TITLE: &str = "Effort";
const BAND_HEAD_HEIGHT: f32 = 22.0;
const BAND_LEVEL_HEIGHT: f32 = 24.0;
const BAND_LEVEL_PAD: f32 = 6.0;
const BAND_TRACK_PAD: f32 = 2.0;
const BAND_GAP: f32 = 4.0;
const BAND_PAD_Y: f32 = 8.0;
const BAND_LINE: f32 = 14.0;
const BAND_TEXT_GAP: f32 = 2.0;
const BAND_TEXT_BOX: f32 = 44.0;
const BAND_TEXT_BOX_COMPACT: f32 = 30.0;
const BAND_MEANING_TWO: f32 = 28.0;
const BAND_COMPACT_HEIGHT: f32 = 560.0;

/// One model the picker lists, and the key it belongs to.
#[derive(Debug, Clone, PartialEq)]
pub struct PickerRow {
    pub provider_id: String,
    pub offer: ModelOffer,
    pub key: String,
}

enum Line {
    Head {
        title: String,
        provider_id: Option<String>,
        tail: String,
        key: String,
    },
    Row(usize, bool),
}

/// The picker while it is open: what the core offered, the row the keyboard is on and what the
/// search field narrows the list to.
pub(super) struct Picker {
    pub(super) choices: Option<Choices>,
    pub(super) highlighted: Option<usize>,
    pub(super) query: String,
    pub(super) search: Entity<InputState>,
    pub(super) focus: FocusHandle,
    pub(super) scroll: ScrollHandle,
    pub(super) from_capsule: bool,
    pub(super) for_default: bool,
    pub(super) focus_search: bool,
    typed: String,
    typed_round: u64,
    search_focus: FocusHandle,
    band_focus: FocusHandle,
    manage_focus: FocusHandle,
    add_focus: FocusHandle,
    pending_effort: Option<Effort>,
    hovered_effort: Option<Effort>,
    effort_error: Option<String>,
    wait_model_switch: bool,
    _search: Subscription,
}

impl Picker {
    fn every_row(&self) -> usize {
        self.choices.as_ref().map_or(0, |choices| {
            choices.recent.len()
                + choices
                    .groups
                    .iter()
                    .map(|group| group.offers.len())
                    .sum::<usize>()
        })
    }

    /// Whether the list is long enough to carry a search field.
    pub(super) fn has_search(&self) -> bool {
        self.every_row() > SEARCH_FROM
    }

    fn matches(&self, offer: &ModelOffer) -> bool {
        let needle = self.query.trim().to_lowercase();
        needle.is_empty()
            || offer.name.to_lowercase().contains(&needle)
            || offer.id.to_lowercase().contains(&needle)
    }

    fn key_matches(&self, group: &ChoiceGroup) -> bool {
        let needle = self.query.trim().to_lowercase();
        !needle.is_empty()
            && ((!group.label.is_empty() && group.label.to_lowercase().contains(&needle))
                || (!group.tail.is_empty() && group.tail.to_lowercase() == needle))
    }

    fn layout(&self) -> (Vec<PickerRow>, Vec<Line>) {
        let mut rows = Vec::new();
        let mut lines = Vec::new();
        let Some(choices) = &self.choices else {
            return (rows, lines);
        };
        let found_key = |provider_id: &str| {
            choices
                .groups
                .iter()
                .any(|group| group.provider_id == provider_id && self.key_matches(group))
        };
        let recent: Vec<_> = choices
            .recent
            .iter()
            .filter(|choice| self.matches(&choice.offer) || found_key(&choice.provider_id))
            .collect();
        if !recent.is_empty() {
            lines.push(Line::Head {
                title: RECENT.to_string(),
                provider_id: None,
                tail: String::new(),
                key: String::new(),
            });
            for choice in recent {
                lines.push(Line::Row(rows.len(), true));
                rows.push(PickerRow {
                    provider_id: choice.provider_id.clone(),
                    offer: choice.offer.clone(),
                    key: choice.key.clone(),
                });
            }
        }
        for group in &choices.groups {
            let whole = self.key_matches(group);
            let offers: Vec<_> = group
                .offers
                .iter()
                .filter(|offer| whole || self.matches(offer))
                .collect();
            if offers.is_empty() {
                continue;
            }
            lines.push(Line::Head {
                title: group.name.clone(),
                provider_id: Some(group.provider_id.clone()),
                tail: group.tail.clone(),
                key: group.key.clone(),
            });
            for offer in offers {
                lines.push(Line::Row(rows.len(), false));
                rows.push(PickerRow {
                    provider_id: group.provider_id.clone(),
                    offer: offer.clone(),
                    key: group.key.clone(),
                });
            }
        }
        (rows, lines)
    }

    /// The rows shown now, in order.
    pub(super) fn rows(&self) -> Vec<PickerRow> {
        self.layout().0
    }

    fn first_pickable(&self) -> Option<usize> {
        self.rows().iter().position(|row| row.offer.pickable)
    }

    fn step(&mut self, down: bool, by: usize) {
        let (rows, lines) = self.layout();
        let pickable: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| row.offer.pickable)
            .map(|(at, _)| at)
            .collect();
        let Some(last) = pickable.len().checked_sub(1) else {
            self.highlighted = None;
            return;
        };
        let at = self
            .highlighted
            .and_then(|on| pickable.iter().position(|row| *row == on));
        let next = match (at, down) {
            (None, true) => 0,
            (None, false) => last,
            (Some(at), true) => (at + by).min(last),
            (Some(at), false) => at.saturating_sub(by),
        };
        self.highlighted = Some(pickable[next]);
        self.reveal(&lines);
    }

    fn reveal(&self, lines: &[Line]) {
        let Some(row) = self.highlighted else {
            return;
        };
        if let Some(line) = lines
            .iter()
            .position(|line| matches!(line, Line::Row(at, _) if *at == row))
        {
            self.scroll.scroll_to_item(line);
        }
    }

    fn jump_to_typed(&mut self) {
        let typed = self.typed.to_lowercase();
        let (rows, lines) = self.layout();
        if let Some(at) = rows.iter().position(|row| {
            row.offer.pickable
                && (row.offer.name.to_lowercase().starts_with(&typed)
                    || (!row.key.is_empty() && row.key.to_lowercase().starts_with(&typed)))
        }) {
            self.highlighted = Some(at);
            self.reveal(&lines);
        }
    }

    fn band(&self) -> Option<&EffortBand> {
        self.choices
            .as_ref()?
            .effort
            .as_ref()
            .filter(|band| !band.levels.is_empty())
    }

    fn has_band(&self) -> bool {
        self.band().is_some()
    }

    fn shown_effort(&self) -> Option<Effort> {
        self.pending_effort
            .or_else(|| self.band().and_then(|band| band.shown))
    }

    fn stops(&self) -> Vec<FocusHandle> {
        let mut stops = Vec::new();
        if self.has_search() {
            stops.push(self.search_focus.clone());
        }
        stops.push(self.focus.clone());
        if self.has_band() {
            stops.push(self.band_focus.clone());
        }
        if self.choices.as_ref().is_some_and(|choices| choices.empty.is_some()) {
            stops.push(self.add_focus.clone());
        }
        stops.push(self.manage_focus.clone());
        stops
    }
}

impl AskView {
    /// Whether the model picker is open.
    pub fn picker_open(&self) -> bool {
        self.picker.is_some()
    }

    /// The picker's rows as shown, and the one the keyboard is on.
    pub fn picker_rows(&self) -> (Vec<PickerRow>, Option<usize>) {
        self.picker
            .as_ref()
            .map(|picker| (picker.rows(), picker.highlighted))
            .unwrap_or_default()
    }

    /// Whether the picker shows its search field.
    pub fn picker_searches(&self) -> bool {
        self.picker.as_ref().is_some_and(Picker::has_search)
    }

    /// What the open picker's footer says.
    pub fn picker_footer(&self) -> Option<String> {
        let picker = self.picker.as_ref()?;
        if picker.wait_model_switch && (self.in_flight_turn || self.streaming) {
            return Some(words::wait_to_switch());
        }
        if picker.for_default {
            return Some(words::footer_new_chat());
        }
        picker.choices.as_ref().map(|choices| choices.footer.clone())
    }

    /// The open picker's effort band, when the current model offers known levels.
    pub fn picker_effort_band(&self) -> Option<EffortBand> {
        self.picker.as_ref()?.band().cloned()
    }

    /// Which effort level the open picker's band currently shows as active.
    pub fn picker_effort_shown(&self) -> Option<Effort> {
        self.picker.as_ref()?.shown_effort()
    }

    /// The meaning line currently shown in the open picker's effort band.
    pub fn picker_effort_meaning(&self) -> Option<String> {
        let picker = self.picker.as_ref()?;
        let band = picker.band()?;
        let active = picker.hovered_effort.or_else(|| picker.shown_effort());
        if let Some(level) = active {
            if let Some(entry) = band.levels.iter().find(|item| item.effort == level) {
                return Some(entry.meaning.clone());
            }
        }
        Some(band.none_chosen.clone())
    }

    /// The cost, pending or error line currently shown in the open picker's effort band.
    pub fn picker_effort_cost(&self) -> Option<String> {
        let picker = self.picker.as_ref()?;
        let band = picker.band()?;
        if let Some(err) = &picker.effort_error {
            Some(err.clone())
        } else if (self.streaming || self.in_flight_turn) && self.effort_waiting_next_turn {
            Some(words::effort_pending())
        } else {
            Some(band.cost.clone())
        }
    }

    /// Which part of the open picker has the keyboard: "search", "list", "band", "add-key" or "manage".
    pub fn picker_stop(&self, window: &Window) -> Option<&'static str> {
        let picker = self.picker.as_ref()?;
        [
            (&picker.search_focus, "search"),
            (&picker.focus, "list"),
            (&picker.band_focus, "band"),
            (&picker.add_focus, "add-key"),
            (&picker.manage_focus, "manage"),
        ]
        .into_iter()
        .find(|(handle, _)| handle.is_focused(window))
        .map(|(_, stop)| stop)
    }

    /// Puts `text` in the picker's search field.
    pub fn search_picker(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(picker) = &self.picker {
            let search = picker.search.clone();
            search.update(cx, |input, cx| input.set_value(text.to_string(), window, cx));
            if let Some(picker) = self.picker.as_mut() {
                picker.query = text.to_string();
                picker.highlighted = picker.first_pickable();
            }
            cx.notify();
        }
    }

    /// Opens the picker, or closes it when it is open. `from_capsule` hangs it under the title
    /// capsule instead of over the composer's chip.
    pub fn toggle_picker(&mut self, from_capsule: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.picker.is_some() {
            self.close_picker(window, cx);
        } else {
            self.open_picker(from_capsule, false, window, cx);
        }
    }

    /// Opens the picker; `for_default` picks the model new chats use.
    pub(super) fn open_picker(
        &mut self,
        from_capsule: bool,
        for_default: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.embedded || self.asking.is_some() {
            return;
        }
        self.hide_tip(cx);
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(SEARCH_PLACEHOLDER));
        let subscription = cx.subscribe_in(
            &search,
            window,
            |view: &mut AskView, field, event: &InputEvent, _, cx| {
                guard("ask picker search", || {
                    if !matches!(event, InputEvent::Change) {
                        return;
                    }
                    let query = field.read(cx).value().to_string();
                    if let Some(picker) = view.picker.as_mut() {
                        if picker.query != query {
                            picker.query = query;
                            picker.highlighted = picker.first_pickable();
                            cx.notify();
                        }
                    }
                })
            },
        );
        let focus = cx.focus_handle();
        let search_focus = search.read(cx).focus_handle(cx);
        self.picker = Some(Picker {
            choices: None,
            highlighted: None,
            query: String::new(),
            search,
            focus: focus.clone(),
            scroll: ScrollHandle::new(),
            from_capsule,
            for_default,
            focus_search: false,
            typed: String::new(),
            typed_round: 0,
            search_focus,
            band_focus: cx.focus_handle(),
            manage_focus: cx.focus_handle(),
            add_focus: cx.focus_handle(),
            pending_effort: None,
            hovered_effort: None,
            effort_error: None,
            wait_model_switch: false,
            _search: subscription,
        });
        window.focus(&focus, cx);
        self.brain.ai_surface_opened(Surface::Picker);
        self.fetch_choices(cx);
        cx.notify();
    }

    /// Closes the picker and hands the keyboard back to what had focus before it opened (or the composer).
    pub(super) fn close_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_picker_restoring_focus(window, cx);
    }

    /// Asks the core again what the open picker offers.
    pub(super) fn fetch_choices(&mut self, cx: &mut Context<Self>) {
        let Some(picker) = &self.picker else {
            return;
        };
        let conversation = if picker.for_default {
            None
        } else {
            self.conversation_id()
        };
        let answer = self.brain.ai_choices(conversation);
        cx.spawn(async move |view, cx| {
            polled("ask picker choices", async move {
                let choices = answer.await;
                let _ = view.update(cx, |view, cx| view.take_choices(choices, cx));
            })
            .await
        })
        .detach();
    }

    fn take_choices(&mut self, choices: Choices, cx: &mut Context<Self>) {
        let current = self
            .open_summary()
            .and_then(|summary| summary.who.as_ref())
            .map(|who| (who.provider_id.clone(), who.model.to_lowercase()));
        let clear_pending = !self.effort_in_flight && self.pending_effort.is_none();
        let Some(picker) = self.picker.as_mut() else {
            return;
        };
        let first = picker.choices.is_none();
        picker.choices = Some(choices);
        if clear_pending {
            picker.pending_effort = None;
        }
        let rows = picker.rows();
        let still = picker
            .highlighted
            .filter(|at| rows.get(*at).is_some_and(|row| row.offer.pickable));
        picker.highlighted = if first {
            current
                .and_then(|(provider, model)| {
                    rows.iter().position(|row| {
                        row.offer.pickable
                            && row.provider_id == provider
                            && row.offer.id.to_lowercase() == model
                    })
                })
                .or_else(|| picker.first_pickable())
        } else {
            still.or_else(|| picker.first_pickable())
        };
        if first {
            let (_, lines) = picker.layout();
            picker.reveal(&lines);
        }
        if first && picker.has_search() {
            picker.focus_search = true;
        }
        cx.notify();
    }

    /// The picker's keys, run right after the window's own chords: the arrows and the page keys
    /// move, Enter picks (or presses the footer control the keyboard is on), Tab walks the
    /// search, the list and the footer, Escape closes. With a search field, everything else
    /// reaches it; without one, typed letters jump to the first model they start.
    pub(super) fn picker_key(
        &mut self,
        event: &KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<bool> {
        let key = event.keystroke.key.as_str();
        let mods = &event.keystroke.modifiers;
        let plain = !mods.shift && !mods.control && !mods.alt && !mods.platform;
        let (searches, highlighted, on_band, on_manage, on_add) = {
            let picker = self.picker.as_ref()?;
            (
                picker.has_search(),
                picker.highlighted,
                picker.band_focus.is_focused(window),
                picker.manage_focus.is_focused(window),
                picker.add_focus.is_focused(window),
            )
        };
        if on_band {
            let taken = match key {
                "left" | "arrowleft" if plain => {
                    self.step_effort(-1, cx);
                    true
                }
                "right" | "arrowright" if plain => {
                    self.step_effort(1, cx);
                    true
                }
                "home" if plain => {
                    self.pick_effort_end(false, cx);
                    true
                }
                "end" if plain => {
                    self.pick_effort_end(true, cx);
                    true
                }
                "up" | "arrowup" | "down" | "arrowdown" | "pageup" | "pagedown" if plain => true,
                "enter" if plain => {
                    self.close_picker(window, cx);
                    true
                }
                "tab" if !mods.control && !mods.alt && !mods.platform => {
                    self.walk_picker(mods.shift, window, cx);
                    true
                }
                "escape" => {
                    self.close_picker(window, cx);
                    true
                }
                _ => true,
            };
            cx.notify();
            return Some(taken);
        }
        let return_to_list = |picker: &Picker| {
            if picker.has_search() {
                picker.search_focus.clone()
            } else {
                picker.focus.clone()
            }
        };
        let moved = match key {
            "up" | "arrowup" if plain => Some((false, 1)),
            "down" | "arrowdown" if plain => Some((true, 1)),
            "pageup" if plain => Some((false, PAGE)),
            "pagedown" if plain => Some((true, PAGE)),
            _ => None,
        };
        let taken = if let Some((down, by)) = moved {
            let refocus = if on_manage || on_add {
                self.picker.as_ref().map(&return_to_list)
            } else {
                None
            };
            if let Some(picker) = self.picker.as_mut() {
                picker.step(down, by);
            }
            if let Some(target) = refocus {
                window.focus(&target, cx);
            }
            true
        } else {
            match key {
                "enter" | "space" if plain && (on_manage || on_add) => {
                    self.manage_keys(window, cx);
                    true
                }
                "enter" if plain => {
                    if let Some(at) = highlighted {
                        self.pick(at, window, cx);
                    }
                    true
                }
                "tab" if !mods.control && !mods.alt && !mods.platform => {
                    self.walk_picker(mods.shift, window, cx);
                    true
                }
                "escape" => {
                    self.close_picker(window, cx);
                    true
                }
                _ if searches => false,
                _ => {
                    if self.type_ahead(event, cx) && (on_manage || on_add) {
                        if let Some(target) = self.picker.as_ref().map(&return_to_list) {
                            window.focus(&target, cx);
                        }
                    }
                    true
                }
            }
        };
        cx.notify();
        Some(taken)
    }

    fn walk_picker(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(picker) = self.picker.as_ref() else {
            return;
        };
        let stops = picker.stops();
        let count = stops.len();
        let next = match stops.iter().position(|handle| handle.is_focused(window)) {
            Some(at) if back => (at + count - 1) % count,
            Some(at) => (at + 1) % count,
            None => 0,
        };
        window.focus(&stops[next], cx);
    }

    fn type_ahead(&mut self, event: &KeystrokeEvent, cx: &mut Context<Self>) -> bool {
        let mods = &event.keystroke.modifiers;
        if mods.control || mods.alt || mods.platform {
            return false;
        }
        let Some(text) = event.keystroke.key_char.clone() else {
            return false;
        };
        let Some(picker) = self.picker.as_mut() else {
            return false;
        };
        if text.is_empty()
            || text.chars().any(char::is_control)
            || (text == " " && picker.typed.is_empty())
        {
            return false;
        }
        picker.typed.push_str(&text);
        picker.typed_round = picker.typed_round.wrapping_add(1);
        let round = picker.typed_round;
        picker.jump_to_typed();
        cx.spawn(async move |view, cx| {
            polled("ask picker typed prefix", async move {
                cx.background_executor().timer(TYPED_RESETS).await;
                let _ = view.update(cx, |view, _| {
                    if let Some(picker) =
                        view.picker.as_mut().filter(|picker| picker.typed_round == round)
                    {
                        picker.typed.clear();
                    }
                });
            })
            .await
        })
        .detach();
        true
    }

    fn step_effort(&mut self, delta: isize, cx: &mut Context<Self>) {
        let next = {
            let Some(picker) = self.picker.as_ref() else {
                return;
            };
            let Some(band) = picker.band() else {
                return;
            };
            let count = band.levels.len();
            if count == 0 {
                return;
            }
            let current = picker
                .shown_effort()
                .and_then(|shown| band.levels.iter().position(|item| item.effort == shown));
            let target = match current {
                Some(idx) => {
                    if delta < 0 {
                        idx.saturating_sub(delta.unsigned_abs())
                    } else {
                        (idx + delta as usize).min(count - 1)
                    }
                }
                None => {
                    if delta < 0 {
                        0
                    } else {
                        0
                    }
                }
            };
            band.levels[target].effort
        };
        self.choose_effort(next, cx);
    }

    fn pick_effort_end(&mut self, last: bool, cx: &mut Context<Self>) {
        let level = {
            let Some(picker) = self.picker.as_ref() else {
                return;
            };
            let Some(band) = picker.band() else {
                return;
            };
            if last {
                band.levels.last()
            } else {
                band.levels.first()
            }
            .map(|item| item.effort)
        };
        if let Some(level) = level {
            self.choose_effort(level, cx);
        }
    }

    /// Chooses `level` from the picker's effort band, serializing writes so at most one
    /// `ai_set_effort` call is in flight at a time.
    pub(super) fn choose_effort(&mut self, level: Effort, cx: &mut Context<Self>) {
        let for_default = self.picker.as_ref().is_some_and(|picker| picker.for_default);
        if let Some(picker) = self.picker.as_mut() {
            picker.pending_effort = Some(level);
            picker.effort_error = None;
        }
        if self.streaming || self.in_flight_turn {
            self.effort_waiting_next_turn = true;
        }
        let conversation = if for_default {
            None
        } else {
            self.conversation_id()
        };
        if self.effort_in_flight {
            self.pending_effort = Some(level);
            self.pending_effort_chat = conversation;
            cx.notify();
            return;
        }
        self.effort_in_flight = true;
        self.launch_set_effort(conversation, level, cx);
        cx.notify();
    }

    fn launch_set_effort(
        &mut self,
        conversation: Option<String>,
        level: Effort,
        cx: &mut Context<Self>,
    ) {
        let answer = self.brain.ai_set_effort(conversation, Some(level));
        cx.spawn(async move |view, cx| {
            polled("ask set effort", async move {
                let res = answer.await;
                let _ = view.update(cx, |view, cx| view.finish_set_effort(res, cx));
            })
            .await
        })
        .detach();
    }

    fn finish_set_effort(
        &mut self,
        outcome: Result<Vec<flashrail_core::ai::chat::Summary>, String>,
        cx: &mut Context<Self>,
    ) {
        match outcome {
            Ok(list) => {
                self.take_conversations(list);
                if let Some(picker) = self.picker.as_mut() {
                    picker.effort_error = None;
                }
            }
            Err(why) => {
                if let Some(picker) = self.picker.as_mut() {
                    picker.effort_error = Some(why);
                } else {
                    self.error = Some(why);
                    self.error_retryable = false;
                }
            }
        }
        if let Some(next) = self.pending_effort.take() {
            let conversation = self.pending_effort_chat.clone();
            self.launch_set_effort(conversation, next, cx);
            cx.notify();
            return;
        }
        self.effort_in_flight = false;
        self.refresh_ready(cx);
        if self.picker.is_some() {
            self.fetch_choices(cx);
        }
        cx.notify();
    }

    fn manage_keys(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_picker(window, cx);
        self.brain.open_settings(Some(SETTINGS_KEYS.to_string()));
    }

    fn pick(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self
            .picker
            .as_ref()
            .and_then(|picker| picker.rows().get(at).cloned())
        else {
            return;
        };
        if !row.offer.pickable {
            return;
        }
        if self.in_flight_turn || self.streaming {
            self.wait_to_switch = true;
            if let Some(picker) = self.picker.as_mut() {
                picker.wait_model_switch = true;
            }
            cx.notify();
            return;
        }
        let for_default = self.picker.as_ref().is_some_and(|picker| picker.for_default);
        self.close_picker(window, cx);
        if self.kept_banner_provider() == Some(row.provider_id.as_str()) {
            self.drop_kept_banner(None);
        }
        let conversation = if for_default {
            None
        } else {
            self.conversation_id()
        };
        let answer = self.brain.ai_switch(conversation, row.provider_id, row.offer.id);
        self.take_switched(answer, cx);
    }

    /// Who answers the open conversation from now on, from a banner's Fix: the default for new
    /// chats never moves.
    pub(super) fn fix_to(&mut self, provider: String, model: String, cx: &mut Context<Self>) {
        let Some(conversation) = self.conversation_id() else {
            return;
        };
        let answer = self.brain.ai_fix(conversation, provider, model);
        self.take_switched(answer, cx);
    }

    fn take_switched(
        &mut self,
        answer: super::brain::Answer<Result<Vec<flashrail_core::ai::chat::Summary>, String>>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |view, cx| {
            polled("ask switch model", async move {
                let switched = answer.await;
                let _ = view.update(cx, |view, cx| {
                    match switched {
                        Ok(list) => view.take_conversations(list),
                        Err(why) => {
                            view.error = Some(why);
                            view.error_retryable = false;
                        }
                    }
                    view.refresh_ready(cx);
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    /// A press outside the open picker closes it; one on the chip or the capsule is theirs. The
    /// keyboard goes back to the composer only when it was still in the picker.
    fn pressed_outside_picker(
        &mut self,
        at: gpui_kit::Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let on_opener = [self.chip_bounds.get(), self.capsule_bounds.get()]
            .into_iter()
            .flatten()
            .any(|bounds: Bounds<Pixels>| bounds.contains(&at));
        if on_opener {
            return;
        }
        let Some(picker) = self.picker.take() else {
            return;
        };
        self.picker_focus_sub = None;
        let back = self.picker_return_focus.take();
        let inside = picker.focus.contains_focused(window, cx)
            || picker.band_focus.is_focused(window)
            || picker.manage_focus.is_focused(window)
            || picker.add_focus.is_focused(window)
            || picker.search.read(cx).focus_handle(cx).is_focused(window);
        if inside {
            self.restore_focus(back, window, cx);
        }
        cx.notify();
    }

    /// The open picker, in the window's overlay layer: anchored above the chip, or under the
    /// capsule when it opened from there.
    pub(super) fn render_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.embedded {
            return None;
        }
        let focus_search = self
            .picker
            .as_mut()
            .is_some_and(|picker| std::mem::take(&mut picker.focus_search));
        let picker = self.picker.as_ref()?;
        if focus_search {
            let field = picker.search.read(cx).focus_handle(cx);
            window.defer(cx, move |window, cx| window.focus(&field, cx));
        }
        let opener = if picker.from_capsule {
            self.capsule_bounds.get()
        } else {
            self.chip_bounds.get()
        }?;
        let t = self.tokens;
        let colours = theme::colours_of(&self.look);
        let glass = colours.glaze;
        let tallest = f32::from(window.viewport_size().height) * TALLEST;
        let (rows, lines) = picker.layout();

        let band_focused = picker.band_focus.is_focused(window);
        let mut list: Vec<AnyElement> = Vec::new();
        match &picker.choices {
            None => list.push(
                div()
                    .h(px(ROW_HEIGHT))
                    .px(px(ROW_INSET))
                    .flex()
                    .items_center()
                    .text_size(px(NAME_TEXT))
                    .text_color(t.text_muted)
                    .child(LOADING)
                    .into_any_element(),
            ),
            Some(choices) => {
                if let Some(empty) = &choices.empty {
                    list.push(self.picker_empty(empty.clone(), &picker.add_focus, window, cx));
                }
                for (idx, line) in lines.iter().enumerate() {
                    match line {
                        Line::Head {
                            title,
                            provider_id,
                            tail,
                            key,
                        } => list.push(self.picker_head(
                            title,
                            provider_id.as_deref(),
                            tail,
                            key,
                            idx == 0,
                        )),
                        Line::Row(at, recent) => list.push(self.picker_row(
                            *at,
                            &rows[*at],
                            *recent,
                            picker.highlighted == Some(*at),
                            band_focused,
                            cx,
                        )),
                    }
                }
            }
        }
        let effort_band = self.render_effort_band(window, cx);

        let search = picker.has_search().then(|| {
            div()
                .h(px(SEARCH_HEIGHT))
                .mx(px(INSET))
                .mt(px(INSET))
                .px(px(ROW_INSET))
                .flex_none()
                .rounded(px(ROW_RADIUS))
                .bg(theme::fill_1(t.light))
                .flex()
                .items_center()
                .text_size(px(NAME_TEXT))
                .text_color(t.text_primary)
                .child(Input::new(&picker.search))
        });
        let footer = self.picker_footer().unwrap_or_default();
        let manage_lit = self.is_hovered("ask-picker-manage") || picker.manage_focus.is_focused(window);
        let manage = div()
            .id("ask-picker-manage")
            .debug_selector(|| "ask-picker-manage".to_string())
            .role(Role::Button)
            .aria_label(words::manage_keys())
            .track_focus(&picker.manage_focus)
            .flex_none()
            .cursor_pointer()
            .when(picker.manage_focus.is_focused(window), |link| link.underline())
            .text_color(if manage_lit {
                t.text_primary
            } else {
                t.text_secondary
            })
            .on_hover(cx.listener(|view, over: &bool, _, cx| {
                guard("ask picker manage hover", || {
                    view.set_hovered(SharedString::from("ask-picker-manage"), *over, cx)
                })
            }))
            .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                guard("ask picker manage keys", || view.manage_keys(window, cx))
            }))
            .child(words::manage_keys());

        let card = crate::ui::glaze::face(glass.menu, RADIUS, div())
            .id("ask-picker")
            .debug_selector(|| "ask-picker".to_string())
            .role(Role::ListBox)
            .aria_label("Models")
            .track_focus(&picker.focus)
            .occlude()
            .relative()
            .w(px(WIDTH))
            .max_h(px(tallest))
            .rounded(px(RADIUS))
            .shadow(crate::ui::launcher::popover_shadow(&colours))
            .on_mouse_down_out(cx.listener(|view, event: &MouseDownEvent, window, cx| {
                guard("ask picker outside press", || {
                    view.pressed_outside_picker(event.position, window, cx)
                })
            }))
            .child(glass.menu_rim(RADIUS, tallest))
            .child(glass.menu_spec(RADIUS, WIDTH))
            .child(
                div()
                    .relative()
                    .w_full()
                    .max_h(px(tallest))
                    .flex()
                    .flex_col()
                    .children(search)
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .id("ask-picker-list")
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_y_scroll()
                                    .track_scroll(&picker.scroll)
                                    .pt(px(INSET))
                                    .px(px(INSET))
                                    .pb(px(LIST_PAD_BOTTOM))
                                    .flex()
                                    .flex_col()
                                    .children(list),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .bottom_0()
                                    .left_0()
                                    .right_0()
                                    .h(px(LIST_FADE_HEIGHT))
                                    .bg(linear_gradient(
                                        180.0,
                                        linear_color_stop(glass.menu.1.opacity(0.0), 0.0),
                                        linear_color_stop(glass.menu.1, 1.0),
                                    )),
                            ),
                    )
                    .children(effort_band)
                    .child(
                        div()
                            .h(px(FOOT_HEIGHT))
                            .flex_none()
                            .px(px(ROW_INSET + INSET))
                            .border_t_1()
                            .border_color(theme::hairline(t.light))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(ITEM_GAP))
                            .text_size(px(SMALL_TEXT))
                            .child(
                                div()
                                    .debug_selector(|| "ask-picker-footer".to_string())
                                    .min_w_0()
                                    .truncate()
                                    .text_color(t.text_muted)
                                    .child(footer),
                            )
                            .child(manage),
                    ),
            );

        let placed = if picker.from_capsule {
            anchored()
                .anchor(Anchor::TopRight)
                .attach(opener, Anchor::BottomRight)
                .offset(point(px(0.0), px(OPENER_GAP)))
        } else {
            anchored()
                .anchor(Anchor::BottomLeft)
                .attach(opener, Anchor::TopLeft)
                .offset(point(px(0.0), px(-OPENER_GAP)))
        };
        Some(
            deferred(placed.snap_to_window().child(card))
                .with_priority(theme::LAYER_MENU)
                .into_any_element(),
        )
    }

    fn picker_empty(
        &self,
        empty: String,
        focus: &FocusHandle,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.tokens;
        let colours = theme::colours_of(&self.look);
        let focused = focus.is_focused(window);
        div()
            .debug_selector(|| "ask-picker-empty".to_string())
            .px(px(ROW_INSET))
            .py(px(ITEM_GAP))
            .flex()
            .flex_col()
            .items_start()
            .gap(px(ITEM_GAP))
            .child(
                div()
                    .text_size(px(NAME_TEXT))
                    .text_color(t.text_secondary)
                    .child(empty),
            )
            .child(
                div()
                    .id("ask-picker-add-key")
                    .debug_selector(|| "ask-picker-add-key".to_string())
                    .role(Role::Button)
                    .aria_label(words::add_a_key())
                    .track_focus(focus)
                    .h(px(HEAD_HEIGHT))
                    .px(px(ROW_INSET))
                    .flex_none()
                    .rounded(px(ROW_RADIUS))
                    .border_1()
                    .border_color(if focused {
                        colours.card.focus
                    } else {
                        gpui_kit::transparent_black()
                    })
                    .bg(if self.is_hovered("ask-picker-add-key") {
                        theme::fill_3(t.light)
                    } else {
                        theme::fill_2(t.light)
                    })
                    .on_hover(cx.listener(|view, over: &bool, _, cx| {
                        guard("ask picker add key hover", || {
                            view.set_hovered(SharedString::from("ask-picker-add-key"), *over, cx)
                        })
                    }))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .text_size(px(NAME_TEXT))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.text_primary)
                    .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                        guard("ask picker add key", || view.manage_keys(window, cx))
                    }))
                    .child(words::add_a_key()),
            )
            .into_any_element()
    }

    fn picker_head(
        &self,
        title: &str,
        provider_id: Option<&str>,
        tail: &str,
        key: &str,
        first: bool,
    ) -> AnyElement {
        let t = self.tokens;
        let mark = provider_id.map(|id| {
            let rgb = t.text_secondary.to_rgb();
            let side = (MARK * self.scale.max(1.0)).round() as u32;
            let picture = self.icons.borrow_mut().ai_mark(
                id,
                side,
                (
                    (rgb.r * 255.0).round() as u8,
                    (rgb.g * 255.0).round() as u8,
                    (rgb.b * 255.0).round() as u8,
                ),
            );
            gpui_kit::img(picture).size(px(MARK)).flex_none()
        });
        let sub = if !tail.is_empty() {
            words::key_ending(tail)
        } else if !key.is_empty() {
            key.to_string()
        } else {
            String::new()
        };
        div()
            .h(px(if first { HEAD_HEIGHT } else { HEAD_HEIGHT + HEAD_PAD_TOP }))
            .when(!first, |head| {
                head.mt(px(HEAD_GAP_TOP))
                    .pt(px(HEAD_PAD_TOP))
                    .border_t_1()
                    .border_color(theme::hairline(t.light))
            })
            .px(px(ROW_INSET))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(ITEM_GAP))
            .text_size(px(SMALL_TEXT))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(t.text_muted)
            .children(mark)
            .child(div().min_w_0().truncate().child(title.to_string()))
            .when(!sub.is_empty(), |head| {
                head.child(
                    div()
                        .flex_none()
                        .font_weight(FontWeight::NORMAL)
                        .child(sub),
                )
            })
            .into_any_element()
    }

    fn render_effort_band(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let picker = self.picker.as_ref()?;
        let band = picker.band()?;
        let t = self.tokens;
        let colours = theme::colours_of(&self.look);
        let shown = picker.shown_effort();
        let band_focused = picker.band_focus.is_focused(window);
        let meaning = self.picker_effort_meaning().unwrap_or_default();
        let cost = self.picker_effort_cost().unwrap_or_default();
        let has_error = picker.effort_error.is_some();
        let compact = f32::from(window.viewport_size().height) < BAND_COMPACT_HEIGHT;
        let model_name = if picker.for_default {
            self.ready.model.clone()
        } else {
            self.answerer()
                .map(|(_, model, _, _)| model)
                .unwrap_or_default()
        };
        let heading = if model_name.is_empty() {
            BAND_TITLE.to_string()
        } else {
            format!("{BAND_TITLE} \u{b7} {model_name}")
        };

        let make_row = |items: &[(usize, &flashrail_core::ai::catalog::EffortLevel)]| {
            let mut row = div()
                .h(px(BAND_LEVEL_HEIGHT))
                .w_full()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(BAND_TRACK_PAD));
            for (idx, item) in items {
                let level = item.effort;
                let wire = level.wire();
                let selected = shown == Some(level);
                let hovered = picker.hovered_effort == Some(level);
                let idx = *idx;
                row = row.child(
                    div()
                        .id(("ask-effort-level", idx))
                        .debug_selector(move || format!("ask-effort-{wire}"))
                        .role(Role::Button)
                        .aria_label(item.word.clone())
                        .flex_1()
                        .h(px(BAND_LEVEL_HEIGHT))
                        .px(px(BAND_LEVEL_PAD))
                        .rounded(px(CONTROL_RADIUS))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .whitespace_nowrap()
                        .text_size(px(NAME_TEXT))
                        .font_weight(if selected {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if selected || hovered {
                            t.text_primary
                        } else {
                            t.text_secondary
                        })
                        .when(selected, |pill| pill.bg(t.segmented_active_bg))
                        .when(!selected && hovered, |pill| pill.bg(theme::fill_1(t.light)))
                        .border_1()
                        .border_color(if selected && band_focused {
                            colours.card.focus
                        } else if selected && t.segmented_active_border.a > 0.0 {
                            t.segmented_active_border
                        } else {
                            gpui_kit::transparent_black()
                        })
                        .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                            guard("ask effort level hover", || {
                                if let Some(picker) = view.picker.as_mut() {
                                    if *over {
                                        picker.hovered_effort = Some(level);
                                    } else if picker.hovered_effort == Some(level) {
                                        picker.hovered_effort = None;
                                    }
                                    cx.notify();
                                }
                            })
                        }))
                        .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                            guard("ask effort level click", || view.choose_effort(level, cx))
                        }))
                        .child(item.word.clone()),
                );
            }
            row
        };

        let indexed: Vec<(usize, &flashrail_core::ai::catalog::EffortLevel)> =
            band.levels.iter().enumerate().collect();
        let rows: Vec<_> = if indexed.len() >= 6 {
            let split = indexed.len().div_ceil(2);
            vec![make_row(&indexed[..split]), make_row(&indexed[split..])]
        } else {
            vec![make_row(&indexed)]
        };

        Some(
            div()
                .id("ask-effort-band")
                .debug_selector(|| "ask-effort-band".to_string())
                .track_focus(&picker.band_focus)
                .flex_none()
                .px(px(ROW_INSET + INSET))
                .py(px(BAND_PAD_Y))
                .border_t_1()
                .border_color(theme::hairline(t.light))
                .flex()
                .flex_col()
                .gap(px(BAND_GAP))
                .child(
                    div()
                        .h(px(BAND_HEAD_HEIGHT))
                        .flex_none()
                        .flex()
                        .items_center()
                        .text_size(px(SMALL_TEXT))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.text_muted)
                        .child(div().min_w_0().truncate().child(heading)),
                )
                .child(
                    div()
                        .w_full()
                        .p(px(BAND_TRACK_PAD))
                        .rounded(px(ROW_RADIUS))
                        .bg(t.segmented_track)
                        .border_1()
                        .border_color(if band_focused && shown.is_none() {
                            colours.card.focus
                        } else {
                            t.control_border
                        })
                        .flex()
                        .flex_col()
                        .gap(px(BAND_TRACK_PAD))
                        .children(rows),
                )
                .child(
                    div()
                        .h(px(if compact {
                            BAND_TEXT_BOX_COMPACT
                        } else {
                            BAND_TEXT_BOX
                        }))
                        .flex_none()
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        .gap(px(BAND_TEXT_GAP))
                        .child(
                            div()
                                .debug_selector(|| "ask-effort-meaning".to_string())
                                .w_full()
                                .when(!compact, |el| el.max_h(px(BAND_MEANING_TWO)))
                                .overflow_hidden()
                                .when(compact, |el| el.truncate())
                                .text_size(px(SMALL_TEXT))
                                .line_height(px(BAND_LINE))
                                .text_color(t.text_secondary)
                                .child(meaning),
                        )
                        .child(
                            div()
                                .debug_selector(|| "ask-effort-cost".to_string())
                                .w_full()
                                .h(px(BAND_LINE))
                                .flex_none()
                                .truncate()
                                .text_size(px(SMALL_TEXT))
                                .line_height(px(BAND_LINE))
                                .text_color(if has_error {
                                    t.danger_text
                                } else {
                                    t.text_muted
                                })
                                .child(cost),
                        ),
                )
                .into_any_element(),
        )
    }

    fn picker_row(
        &self,
        at: usize,
        row: &PickerRow,
        recent: bool,
        highlighted: bool,
        band_focused: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.tokens;
        let colours = theme::colours_of(&self.look);
        let pickable = row.offer.pickable;
        let name = SharedString::from(if row.key.is_empty() {
            format!("{}, {}", row.offer.name, row.offer.label)
        } else {
            format!("{} \u{b7} {}, {}", row.offer.name, row.key, row.offer.label)
        });
        let second = match (recent && !row.key.is_empty(), row.offer.detail.is_empty()) {
            (true, true) => row.key.clone(),
            (true, false) => format!("{} \u{b7} {}", row.key, row.offer.detail),
            (false, _) => row.offer.detail.clone(),
        };
        let key = SharedString::from(format!("ask-picker-row-{at}"));
        let hovered = self.is_hovered(&key);
        div()
            .id(("ask-picker-row", at))
            .debug_selector(move || format!("ask-picker-row-{at}"))
            .role(Role::ListBoxOption)
            .aria_label(name)
            .h(px(ROW_HEIGHT))
            .w_full()
            .flex_none()
            .px(px(ROW_INSET))
            .rounded(px(ROW_RADIUS))
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(LINE_GAP))
            .when(highlighted, |row| {
                row.bg(if band_focused {
                    colours.selected.opacity(0.4)
                } else {
                    colours.selected
                })
            })
            .when(pickable && !highlighted && hovered, |row| row.bg(theme::fill_1(t.light)))
            .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                guard("ask picker row hover", || view.set_hovered(key.clone(), *over, cx))
            }))
            .when(pickable, |row| {
                row.cursor_pointer()
            })
            .when(pickable, |row| {
                row.on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                    guard("ask picker row", || view.pick(at, window, cx))
                }))
            })
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(ITEM_GAP))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(NAME_TEXT))
                            .text_color(if pickable { t.text_primary } else { t.text_muted })
                            .child(row.offer.name.clone()),
                    )
                    .when(row.offer.default, |line| {
                        line.child(
                            div()
                                .flex_none()
                                .text_size(px(SMALL_TEXT))
                                .text_color(t.text_muted)
                                .child(DEFAULT_MARK),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(SMALL_TEXT))
                            .text_color(t.text_secondary)
                            .child(row.offer.label.clone()),
                    ),
            )
            .when(!second.is_empty(), |row_el| {
                row_el.child(
                    div()
                        .w_full()
                        .truncate()
                        .text_size(px(SMALL_TEXT))
                        .text_color(t.text_muted)
                        .child(second),
                )
            })
            .into_any_element()
    }
}
