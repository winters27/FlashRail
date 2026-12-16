//! AI Chat's model picker: every model the configured keys can use, the recent ones first and
//! the rest grouped by key, opened above the composer's chip or below the title capsule. Rows
//! keep one height; a row its key cannot use is dimmed and the arrows pass over it.

use flashrail_core::ai::catalog::{words, Choices, ModelOffer, Surface, SETTINGS_KEYS};
use gpui_kit::base::input::{Input, InputEvent, InputState};
use gpui_kit::{
    anchored, deferred, div, point, prelude::*, px, Anchor, AnyElement, Bounds, ClickEvent,
    Context, Entity, FocusHandle, Focusable, FontWeight, MouseDownEvent, Pixels, Role, ScrollHandle,
    SharedString, Subscription, Window,
};

use super::AskView;
use crate::ui::guard::{guard, polled};
use crate::ui::theme;

const WIDTH: f32 = 340.0;
const ROW_HEIGHT: f32 = 44.0;
const HEAD_HEIGHT: f32 = 26.0;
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
const DIMMED: f32 = 0.45;
const PRIORITY: usize = 30;
const RECENT: &str = "Recent";
const LOADING: &str = "Loading\u{2026}";
const SEARCH_PLACEHOLDER: &str = "Search models";

/// One model the picker lists, and the key it belongs to.
#[derive(Debug, Clone, PartialEq)]
pub struct PickerRow {
    pub provider_id: String,
    pub offer: ModelOffer,
}

enum Line {
    Head {
        title: String,
        provider_id: Option<String>,
        tail: String,
    },
    Row(usize),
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
    pub(super) focus_search: bool,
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

    fn layout(&self) -> (Vec<PickerRow>, Vec<Line>) {
        let mut rows = Vec::new();
        let mut lines = Vec::new();
        let Some(choices) = &self.choices else {
            return (rows, lines);
        };
        let recent: Vec<_> = choices
            .recent
            .iter()
            .filter(|choice| self.matches(&choice.offer))
            .collect();
        if !recent.is_empty() {
            lines.push(Line::Head {
                title: RECENT.to_string(),
                provider_id: None,
                tail: String::new(),
            });
            for choice in recent {
                lines.push(Line::Row(rows.len()));
                rows.push(PickerRow {
                    provider_id: choice.provider_id.clone(),
                    offer: choice.offer.clone(),
                });
            }
        }
        for group in &choices.groups {
            let offers: Vec<_> = group
                .offers
                .iter()
                .filter(|offer| self.matches(offer))
                .collect();
            if offers.is_empty() {
                continue;
            }
            lines.push(Line::Head {
                title: group.name.clone(),
                provider_id: Some(group.provider_id.clone()),
                tail: group.tail.clone(),
            });
            for offer in offers {
                lines.push(Line::Row(rows.len()));
                rows.push(PickerRow {
                    provider_id: group.provider_id.clone(),
                    offer: offer.clone(),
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
        let row = pickable[next];
        self.highlighted = Some(row);
        if let Some(line) = lines
            .iter()
            .position(|line| matches!(line, Line::Row(at) if *at == row))
        {
            self.scroll.scroll_to_item(line);
        }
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
            self.open_picker(from_capsule, window, cx);
        }
    }

    fn open_picker(&mut self, from_capsule: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.embedded || self.asking.is_some() {
            return;
        }
        if self.in_flight_turn || self.streaming {
            self.wait_to_switch = true;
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
        self.picker = Some(Picker {
            choices: None,
            highlighted: None,
            query: String::new(),
            search,
            focus: focus.clone(),
            scroll: ScrollHandle::new(),
            from_capsule,
            focus_search: false,
            _search: subscription,
        });
        window.focus(&focus, cx);
        self.brain.ai_surface_opened(Surface::Picker);
        self.fetch_choices(cx);
        cx.notify();
    }

    /// Closes the picker and hands the keyboard back to the composer, its text as it was.
    pub(super) fn close_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.picker.take().is_some() {
            self.composer.update(cx, |input, cx| input.focus(window, cx));
            cx.notify();
        }
    }

    /// Asks the core again what the open picker offers.
    pub(super) fn fetch_choices(&mut self, cx: &mut Context<Self>) {
        if self.picker.is_none() {
            return;
        }
        let answer = self.brain.ai_choices(self.conversation_id());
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
        let Some(picker) = self.picker.as_mut() else {
            return;
        };
        let first = picker.choices.is_none();
        picker.choices = Some(choices);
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
        if first && picker.has_search() {
            picker.focus_search = true;
        }
        cx.notify();
    }

    /// The picker's keys, run right after the window's own chords: the arrows and the page keys
    /// move, Enter picks, Escape closes. With a search field, everything else reaches it.
    pub(super) fn picker_key(
        &mut self,
        key: &str,
        plain: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<bool> {
        let (searches, highlighted) = {
            let picker = self.picker.as_ref()?;
            (picker.has_search(), picker.highlighted)
        };
        let moved = match key {
            "up" | "arrowup" if plain => Some((false, 1)),
            "down" | "arrowdown" if plain => Some((true, 1)),
            "pageup" if plain => Some((false, PAGE)),
            "pagedown" if plain => Some((true, PAGE)),
            _ => None,
        };
        let taken = if let Some((down, by)) = moved {
            if let Some(picker) = self.picker.as_mut() {
                picker.step(down, by);
            }
            true
        } else {
            match key {
                "enter" if plain => {
                    if let Some(at) = highlighted {
                        self.pick(at, window, cx);
                    }
                    true
                }
                "escape" => {
                    self.close_picker(window, cx);
                    true
                }
                _ => !searches,
            }
        };
        cx.notify();
        Some(taken)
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
            cx.notify();
            return;
        }
        self.close_picker(window, cx);
        self.switch_to(row.provider_id, row.offer.id, cx);
    }

    /// Who answers the open conversation from now on (with none open, new chats).
    pub(super) fn switch_to(&mut self, provider: String, model: String, cx: &mut Context<Self>) {
        let answer = self.brain.ai_switch(self.conversation_id(), provider, model);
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
        let inside = picker.focus.contains_focused(window, cx)
            || picker.search.read(cx).focus_handle(cx).is_focused(window);
        if inside {
            self.composer.update(cx, |input, cx| input.focus(window, cx));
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
                    list.push(self.picker_empty(empty.clone(), cx));
                }
                for line in &lines {
                    match line {
                        Line::Head {
                            title,
                            provider_id,
                            tail,
                        } => list.push(self.picker_head(title, provider_id.as_deref(), tail)),
                        Line::Row(at) => {
                            list.push(self.picker_row(*at, &rows[*at], picker.highlighted == Some(*at), cx))
                        }
                    }
                }
            }
        }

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
        let footer = picker
            .choices
            .as_ref()
            .map(|choices| choices.footer.clone())
            .unwrap_or_default();
        let manage = div()
            .id("ask-picker-manage")
            .debug_selector(|| "ask-picker-manage".to_string())
            .flex_none()
            .cursor_pointer()
            .text_color(if self.is_hovered("ask-picker-manage") {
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
                guard("ask picker manage keys", || {
                    view.close_picker(window, cx);
                    view.brain.open_settings(Some(SETTINGS_KEYS.to_string()));
                })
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
                            .id("ask-picker-list")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&picker.scroll)
                            .p(px(INSET))
                            .flex()
                            .flex_col()
                            .children(list),
                    )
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
                .with_priority(PRIORITY)
                .into_any_element(),
        )
    }

    fn picker_empty(&self, empty: String, cx: &mut Context<Self>) -> AnyElement {
        let t = self.tokens;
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
                    .h(px(HEAD_HEIGHT))
                    .px(px(ROW_INSET))
                    .flex_none()
                    .rounded(px(ROW_RADIUS))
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
                        guard("ask picker add key", || {
                            view.close_picker(window, cx);
                            view.brain.open_settings(Some(SETTINGS_KEYS.to_string()));
                        })
                    }))
                    .child(words::add_a_key()),
            )
            .into_any_element()
    }

    fn picker_head(&self, title: &str, provider_id: Option<&str>, tail: &str) -> AnyElement {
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
        div()
            .h(px(HEAD_HEIGHT))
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
            .when(!tail.is_empty(), |head| {
                head.child(
                    div()
                        .flex_none()
                        .font_weight(FontWeight::NORMAL)
                        .child(words::key_ending(tail)),
                )
            })
            .into_any_element()
    }

    fn picker_row(
        &self,
        at: usize,
        row: &PickerRow,
        highlighted: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.tokens;
        let colours = theme::colours_of(&self.look);
        let pickable = row.offer.pickable;
        let second: Vec<String> = [
            row.offer.default.then(words::default_mark),
            (!row.offer.detail.is_empty()).then(|| row.offer.detail.clone()),
        ]
        .into_iter()
        .flatten()
        .collect();
        let name = SharedString::from(format!("{}, {}", row.offer.name, row.offer.label));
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
            .when(!pickable, |row| row.opacity(DIMMED))
            .when(highlighted, |row| row.bg(colours.selected))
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
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(NAME_TEXT))
                            .text_color(t.text_primary)
                            .child(row.offer.name.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(SMALL_TEXT))
                            .text_color(t.text_secondary)
                            .child(row.offer.label.clone()),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .truncate()
                    .text_size(px(SMALL_TEXT))
                    .text_color(t.text_muted)
                    .child(second.join(" \u{b7} ")),
            )
            .into_any_element()
    }
}
