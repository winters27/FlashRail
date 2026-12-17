//! The rail's row menu (Rename, Pin/Unpin, Copy conversation), inline title rename,
//! the Pinned group head, and the fixed-width More/reply-count slot.

use gpui_kit::base::input::{Input, InputEvent, InputState};
use gpui_kit::{
    anchored, deferred, div, point, prelude::*, px, Anchor, AnyElement, App, Bounds, ClickEvent,
    Context, Entity, FocusHandle, Focusable, FontWeight, KeystrokeEvent, MouseButton,
    MouseDownEvent, Pixels, Point, Role, SharedString, Subscription, Window,
};

use super::{noted_row, AskView, META_TEXT, MICRO_TEXT};
use crate::ui::guard::{guard, polled};
use crate::ui::settings::tokens::SettingsTokens;
use crate::ui::theme;

const MENU_WIDTH: f32 = 176.0;
const MENU_RADIUS: f32 = 10.0;
const MENU_INSET: f32 = 4.0;
const MENU_DEPTH: f32 = 92.0;
const ITEM_HEIGHT: f32 = 28.0;
const ITEM_RADIUS: f32 = 6.0;
const ITEM_PAD_X: f32 = 8.0;
const ITEM_GAP: f32 = 8.0;
const ITEM_GLYPH: f32 = 13.0;
const OPENER_GAP: f32 = 4.0;
const KEY_OFFSET_X: f32 = 12.0;
const HEAD_MT: f32 = 8.0;
const HEAD_MB: f32 = 2.0;
const HEAD_ML: f32 = 12.0;
const MORE_SLOT_WIDTH: f32 = 22.0;
const MORE_SLOT_HEIGHT: f32 = 20.0;
const MORE_RADIUS: f32 = 5.0;
const MORE_GLYPH: f32 = 13.0;
const RENAME_HEIGHT: f32 = 22.0;
const RENAME_RADIUS: f32 = 4.0;
const RENAME_PAD_X: f32 = 5.0;
const ITEM_COUNT: usize = 3;

const LABEL_RENAME: &str = "Rename";
const LABEL_PIN: &str = "Pin";
const LABEL_UNPIN: &str = "Unpin";
const LABEL_COPY: &str = "Copy conversation";
const LABEL_COPIED: &str = "Copied";

/// The open row menu anchored above the rail in the shared overlay layer.
pub(super) struct RowMenu {
    pub(super) conversation: String,
    pub(super) highlighted: usize,
    pub(super) focus: FocusHandle,
    pub(super) opener: Option<Bounds<Pixels>>,
    pub(super) anchor_point: Option<Point<Pixels>>,
    pub(super) return_focus: Option<FocusHandle>,
    pub(super) scroll_soon: bool,
    _focus_out: Subscription,
}

/// An active inline title rename belonging to one rail row.
pub(super) struct Rename {
    pub(super) conversation: String,
    pub(super) original: String,
    pub(super) state: Entity<InputState>,
    pub(super) return_focus: Option<FocusHandle>,
    _sub: Subscription,
}

/// Renders a rail section head ("PINNED", "TODAY", "YESTERDAY", "EARLIER").
pub(super) fn rail_group_head(label: &str, tokens: &SettingsTokens) -> AnyElement {
    let selector = format!("ask-rail-head-{}", label.to_lowercase());
    div()
        .debug_selector(move || selector.clone())
        .pt(px(HEAD_MT))
        .pb(px(HEAD_MB))
        .pl(px(HEAD_ML))
        .text_size(px(MICRO_TEXT))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(tokens.text_muted)
        .child(label.to_uppercase())
        .into_any_element()
}

impl AskView {
    /// Whether the rail row menu is currently open.
    pub fn row_menu_open(&self) -> bool {
        self.row_menu.is_some()
    }

    /// The conversation id the open row menu belongs to.
    pub fn row_menu_conversation(&self) -> Option<&str> {
        self.row_menu.as_ref().map(|m| m.conversation.as_str())
    }

    /// Which item index is currently highlighted in the open row menu.
    pub fn row_menu_highlighted(&self) -> Option<usize> {
        self.row_menu.as_ref().map(|m| m.highlighted)
    }

    /// The labels currently offered by the open row menu.
    pub fn row_menu_labels(&self) -> Vec<&'static str> {
        let Some(menu) = self.row_menu.as_ref() else {
            return Vec::new();
        };
        let pinned = self
            .conversations
            .iter()
            .find(|c| c.id == menu.conversation)
            .is_some_and(|c| c.pinned);
        vec![
            LABEL_RENAME,
            if pinned { LABEL_UNPIN } else { LABEL_PIN },
            LABEL_COPY,
        ]
    }

    /// Whether an inline rail row rename is active.
    pub fn rename_open(&self) -> bool {
        self.rename.is_some()
    }

    /// The conversation id currently being renamed.
    pub fn rename_conversation(&self) -> Option<&str> {
        self.rename.as_ref().map(|r| r.conversation.as_str())
    }

    /// Current text inside the active rename field.
    pub fn rename_text(&self, cx: &App) -> Option<String> {
        self.rename
            .as_ref()
            .map(|r| r.state.read(cx).value().to_string())
    }

    /// Current selected byte range inside the active rename field.
    pub fn rename_selection(&self, cx: &App) -> Option<std::ops::Range<usize>> {
        self.rename
            .as_ref()
            .map(|r| r.state.read(cx).selected_range())
    }

    /// The active rename input entity, for IME tests.
    pub fn rename_input(&self) -> Option<&Entity<InputState>> {
        self.rename.as_ref().map(|r| &r.state)
    }

    /// Whether the active rename field has keyboard focus.
    pub fn rename_focused(&self, window: &Window, cx: &App) -> bool {
        self.rename
            .as_ref()
            .is_some_and(|r| r.state.read(cx).focus_handle(cx).is_focused(window))
    }

    /// Whether the open row menu has keyboard focus.
    pub fn row_menu_focused(&self, window: &Window, cx: &App) -> bool {
        self.row_menu.as_ref().is_some_and(|m| {
            m.focus.is_focused(window) || m.focus.contains_focused(window, cx)
        })
    }

    /// Whether rail row `id` is currently showing its "Copied" feedback.
    pub fn row_copied(&self, id: &str) -> bool {
        self.is_copied(&format!("conv:{id}"))
    }

    /// Last laid-out bounds of rail row `id`'s More button, if rendered.
    pub(crate) fn row_more_bounds(&self, id: &str) -> Option<Bounds<Pixels>> {
        self.more_bounds.borrow().get(id).copied()
    }

    /// The target conversation id for F2 and the menu key: the highlighted rail row while the
    /// rail filter has focus, else the open conversation if it has a saved row.
    pub(super) fn row_chord_target(&self, window: &Window, cx: &App) -> Option<String> {
        if self.sidebar_filter_focused(window, cx) {
            let filtered = self.filtered_conversations();
            if let Some(id) = self
                .sidebar_selected
                .as_ref()
                .filter(|id| filtered.iter().any(|c| &c.id == *id))
            {
                return Some(id.clone());
            }
        }
        let open = self.shown_chat.as_deref()?;
        self.conversations
            .iter()
            .find(|c| c.id == open)
            .map(|c| c.id.clone())
    }

    /// Ensures the rail is open, clears a filter that hides `id`, and scrolls `id` into view.
    pub(super) fn reveal_rail_row(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sidebar_open = true;
        let visible = self.filtered_conversations().iter().any(|c| c.id == id);
        if !visible && !self.sidebar_query.is_empty() {
            self.sidebar_query.clear();
            self.sidebar_filter
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
        if let Some(idx) = self.rail_list_index(id) {
            self.sidebar_scroll.scroll_to_item(idx);
        }
    }

    /// Opens the row menu for `id`, or closes it if already open for `id`.
    pub(super) fn toggle_row_menu(
        &mut self,
        id: String,
        opener: Option<Bounds<Pixels>>,
        anchor_point: Option<Point<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .row_menu
            .as_ref()
            .is_some_and(|m| m.conversation == id)
        {
            self.close_row_menu(true, window, cx);
            return;
        }
        self.open_row_menu(id, opener, anchor_point, false, window, cx);
    }

    /// Opens the row menu for `id` without changing which conversation is open.
    pub(crate) fn open_row_menu(
        &mut self,
        id: String,
        opener: Option<Bounds<Pixels>>,
        anchor_point: Option<Point<Pixels>>,
        scroll_to_row: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.embedded || !self.conversations.iter().any(|c| c.id == id) {
            return;
        }
        let return_focus = if self.picker.is_some() {
            let prev = self.picker_return_focus.take();
            self.drop_picker();
            prev
        } else if let Some(prev_menu) = self.row_menu.take() {
            prev_menu.return_focus
        } else {
            window.focused(cx)
        };
        self.save_rename_no_focus(cx);
        self.hide_tip(cx);
        if scroll_to_row {
            self.reveal_rail_row(&id, window, cx);
        }
        let focus = cx.focus_handle();
        let focus_out = cx.on_focus_out(&focus, window, |view: &mut AskView, _, _, cx| {
            guard("ask row menu blur", || {
                if view.row_menu.take().is_some() {
                    cx.notify();
                }
            })
        });
        self.row_menu = Some(RowMenu {
            conversation: id,
            highlighted: 0,
            focus: focus.clone(),
            opener,
            anchor_point,
            return_focus,
            scroll_soon: scroll_to_row,
            _focus_out: focus_out,
        });
        window.focus(&focus, cx);
        cx.notify();
    }

    /// Closes the row menu, optionally restoring focus to what had it before opening.
    pub(super) fn close_row_menu(
        &mut self,
        restore: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(menu) = self.row_menu.take() {
            if restore {
                self.restore_focus(menu.return_focus, window, cx);
            }
            cx.notify();
        }
    }

    /// Drops the row menu silently without moving focus.
    pub(super) fn drop_row_menu(&mut self) {
        self.row_menu = None;
    }

    /// Handles Up, Down, Enter, Space and Escape while the row menu has keyboard focus.
    pub(super) fn row_menu_key(
        &mut self,
        event: &KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.row_menu_focused(window, cx) {
            return false;
        }
        let key = event.keystroke.key.as_str();
        let mods = &event.keystroke.modifiers;
        let plain = !mods.shift && !mods.control && !mods.alt && !mods.platform;
        match key {
            "up" | "arrowup" if plain => {
                if let Some(menu) = self.row_menu.as_mut() {
                    menu.highlighted = menu.highlighted.saturating_sub(1);
                    cx.notify();
                }
                true
            }
            "down" | "arrowdown" if plain => {
                if let Some(menu) = self.row_menu.as_mut() {
                    menu.highlighted = (menu.highlighted + 1).min(ITEM_COUNT - 1);
                    cx.notify();
                }
                true
            }
            "enter" | "space" if plain => {
                if let Some(at) = self.row_menu.as_ref().map(|m| m.highlighted) {
                    self.run_row_menu_item(at, window, cx);
                }
                true
            }
            "escape" if plain => {
                self.close_row_menu(true, window, cx);
                true
            }
            "tab" if !mods.control && !mods.alt && !mods.platform => {
                self.close_row_menu(true, window, cx);
                true
            }
            _ => true,
        }
    }

    fn run_row_menu_item(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.row_menu.take() else {
            return;
        };
        let id = menu.conversation;
        match at {
            0 => self.start_rename(id, menu.return_focus, window, cx),
            1 => {
                let pinned = self
                    .conversations
                    .iter()
                    .find(|c| c.id == id)
                    .is_some_and(|c| c.pinned);
                self.restore_focus(menu.return_focus, window, cx);
                let ans = self.brain.ai_pin(id, !pinned);
                cx.spawn(async move |view, cx| {
                    polled("ask pin conversation", async move {
                        let list = ans.await;
                        let _ = view.update(cx, |view, cx| {
                            view.take_conversations(list);
                            cx.notify();
                        });
                    })
                    .await
                })
                .detach();
                cx.notify();
            }
            2 => {
                self.restore_focus(menu.return_focus, window, cx);
                let copy_id = id.clone();
                let ans = self.brain.ai_export(id);
                cx.spawn(async move |view, cx| {
                    polled("ask export conversation", async move {
                        if let Some(markdown) = ans.await {
                            let _ = view.update(cx, |view, cx| {
                                view.copy_with_feedback(
                                    format!("conv:{copy_id}"),
                                    markdown,
                                    cx,
                                );
                            });
                        }
                    })
                    .await
                })
                .detach();
                cx.notify();
            }
            _ => {
                self.restore_focus(menu.return_focus, window, cx);
                cx.notify();
            }
        }
    }

    /// Starts inline rename on rail row `id`, opening the rail, clearing a hiding filter,
    /// scrolling the row into view, and selecting the whole title.
    pub(super) fn start_rename(
        &mut self,
        id: String,
        return_focus: Option<FocusHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.embedded {
            return;
        }
        let Some(original) = self
            .conversations
            .iter()
            .find(|c| c.id == id)
            .map(|c| c.title.clone())
        else {
            return;
        };
        if let Some(existing) = self.rename.as_ref() {
            if existing.conversation == id {
                let state = existing.state.clone();
                state.update(cx, |input, cx| input.focus(window, cx));
                cx.notify();
                return;
            }
        }
        let return_focus = return_focus.or_else(|| {
            if self.picker.is_some() {
                self.picker_return_focus.take()
            } else if let Some(prev_menu) = self.row_menu.take() {
                prev_menu.return_focus
            } else {
                window.focused(cx)
            }
        });
        self.drop_picker();
        self.drop_row_menu();
        self.save_rename_no_focus(cx);
        self.reveal_rail_row(&id, window, cx);
        let initial = original.clone();
        let len = initial.len();
        let state = cx.new(|cx| {
            let mut input = InputState::new(window, cx);
            input.set_value(initial, window, cx);
            input.set_selected_range(0..len, cx);
            input
        });
        let sub = cx.subscribe_in(
            &state,
            window,
            |view: &mut AskView, _, event: &InputEvent, _, cx| {
                guard("ask rename input", || {
                    if matches!(event, InputEvent::Blur) {
                        view.save_rename_no_focus(cx);
                    }
                })
            },
        );
        state.update(cx, |input, cx| input.focus(window, cx));
        self.rename = Some(Rename {
            conversation: id,
            original,
            state,
            return_focus,
            _sub: sub,
        });
        cx.notify();
    }

    /// Saves the open rename without changing keyboard focus (used on blur and conversation switch).
    pub(super) fn save_rename_no_focus(&mut self, cx: &mut Context<Self>) {
        let Some(rename) = self.rename.take() else {
            return;
        };
        let text = rename.state.read(cx).value().to_string();
        let folded: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if folded.is_empty() || folded == rename.original {
            cx.notify();
            return;
        }
        let id = rename.conversation;
        let ans = self.brain.ai_rename(id, folded);
        cx.spawn(async move |view, cx| {
            polled("ask rename conversation", async move {
                let res = ans.await;
                let _ = view.update(cx, |view, cx| {
                    match res {
                        Ok(list) => view.take_conversations(list),
                        Err(why) => {
                            view.error = Some(why);
                            view.error_retryable = false;
                        }
                    }
                    cx.notify();
                });
            })
            .await
        })
        .detach();
        cx.notify();
    }

    /// Saves the open rename and returns focus to what had it before renaming (or the composer).
    pub(super) fn commit_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let back = self.rename.as_mut().and_then(|r| r.return_focus.take());
        self.save_rename_no_focus(cx);
        self.restore_focus(back, window, cx);
    }

    /// Cancels the open rename without saving (dropping its blur subscription first) and returns
    /// focus to what had it before renaming (or the composer).
    pub(super) fn cancel_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(rename) = self.rename.take() {
            self.restore_focus(rename.return_focus, window, cx);
            cx.notify();
        }
    }

    /// Discards an active rename silently (used when its row is forgotten).
    pub(super) fn discard_rename(&mut self) {
        self.rename = None;
    }

    /// Handles Enter (save) and Escape (cancel) while the inline rename field has keyboard focus.
    pub(super) fn rename_key(
        &mut self,
        event: &KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.rename_focused(window, cx) {
            return false;
        }
        let key = event.keystroke.key.as_str();
        let mods = &event.keystroke.modifiers;
        let plain = !mods.shift && !mods.control && !mods.alt && !mods.platform;
        match key {
            "enter" if plain => {
                self.commit_rename(window, cx);
                true
            }
            "escape" if plain => {
                self.cancel_rename(window, cx);
                true
            }
            _ => false,
        }
    }

    /// Drops an open row menu or rename whose conversation is no longer in the rail.
    pub(super) fn prune_stale_row_overlays(&mut self) {
        if let Some(menu) = self.row_menu.as_ref() {
            if !self.conversations.iter().any(|c| c.id == menu.conversation) {
                self.row_menu = None;
            }
        }
        if let Some(rename) = self.rename.as_ref() {
            if !self.conversations.iter().any(|c| c.id == rename.conversation) {
                self.rename = None;
            }
        }
    }

    /// Renders the inline rename input replacing a rail row's title.
    pub(super) fn render_rename_field(
        &self,
        rename: &Rename,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.tokens;
        let colours = theme::colours_of(&self.look);
        div()
            .id("ask-rename-field")
            .debug_selector(|| "ask-rename-field".to_string())
            .flex_1()
            .min_w_0()
            .h(px(RENAME_HEIGHT))
            .px(px(RENAME_PAD_X))
            .rounded(px(RENAME_RADIUS))
            .bg(theme::fill_1(t.light))
            .border_1()
            .border_color(colours.card.focus)
            .flex()
            .items_center()
            .text_size(px(META_TEXT))
            .text_color(t.text_primary)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _: &MouseDownEvent, _, cx| {
                    guard("ask rename mouse down", || cx.stop_propagation())
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|_, _: &MouseDownEvent, _, cx| {
                    guard("ask rename right mouse down", || cx.stop_propagation())
                }),
            )
            .child(Input::new(&rename.state))
            .into_any_element()
    }

    /// Renders the rail row's fixed right-hand slot: "Copied" feedback, "More" on hover or while
    /// its menu is open, or the reply count at rest.
    pub(super) fn render_more_slot(
        &self,
        row_id: &str,
        row_title: &str,
        replies: usize,
        hovered: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.tokens;
        let menu_here = self
            .row_menu
            .as_ref()
            .is_some_and(|m| m.conversation == row_id);
        if self.row_copied(row_id) {
            let selector = format!("ask-conv-copied-{row_id}");
            return div()
                .debug_selector(move || selector.clone())
                .flex_none()
                .h(px(MORE_SLOT_HEIGHT))
                .flex()
                .items_center()
                .justify_end()
                .text_size(px(MICRO_TEXT))
                .text_color(t.success_text)
                .child(LABEL_COPIED)
                .into_any_element();
        }
        if hovered || menu_here {
            let more_key = SharedString::from(format!("ask-more-{row_id}"));
            let more_hovered = self.is_hovered(&more_key);
            let selector = format!("ask-more-{row_id}");
            let id = row_id.to_string();
            let more_bounds = self.more_bounds.clone();
            let glyph = crate::ui::extension::icon::render_phosphor_mark(
                "dots-three",
                MORE_GLYPH,
                if more_hovered || menu_here {
                    t.text_primary
                } else {
                    t.text_secondary
                },
                t.light,
                &mut self.icons.borrow_mut(),
            );
            return div()
                .id(more_key.clone())
                .debug_selector(move || selector.clone())
                .role(Role::Button)
                .aria_label(format!("More for {row_title}"))
                .relative()
                .w(px(MORE_SLOT_WIDTH))
                .h(px(MORE_SLOT_HEIGHT))
                .flex_none()
                .rounded(px(MORE_RADIUS))
                .when(more_hovered || menu_here, |btn| btn.bg(theme::fill_2(t.light)))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                    guard("ask more hover", || {
                        view.set_hovered(more_key.clone(), *over, cx);
                    })
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                        guard("ask more press", || {
                            cx.stop_propagation();
                            let opener = view.more_bounds.borrow().get(&id).copied();
                            let anchor = if opener.is_none() {
                                Some(event.position)
                            } else {
                                None
                            };
                            view.toggle_row_menu(id.clone(), opener, anchor, window, cx);
                        })
                    }),
                )
                .child(noted_row(more_bounds, row_id.to_string()))
                .children(glyph)
                .into_any_element();
        }
        div()
            .w(px(MORE_SLOT_WIDTH))
            .h(px(MORE_SLOT_HEIGHT))
            .flex_none()
            .flex()
            .items_center()
            .justify_end()
            .text_size(px(MICRO_TEXT))
            .text_color(t.text_muted)
            .child(replies.to_string())
            .into_any_element()
    }

    fn pressed_outside_row_menu(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        if let Some(menu) = self.row_menu.as_ref() {
            let on_opener = menu.opener.is_some_and(|bounds| bounds.contains(&at))
                || self
                    .more_bounds
                    .borrow()
                    .get(&menu.conversation)
                    .is_some_and(|bounds| bounds.contains(&at));
            if on_opener {
                return;
            }
        }
        if self.row_menu.take().is_some() {
            cx.notify();
        }
    }

    /// Renders the open row menu in the shared overlay layer (`theme::LAYER_MENU`), never clipped
    /// by the rail's scroll container.
    pub(super) fn render_row_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.embedded {
            return None;
        }
        let scroll_soon = self
            .row_menu
            .as_mut()
            .is_some_and(|m| std::mem::take(&mut m.scroll_soon));
        if scroll_soon {
            let weak = cx.entity().downgrade();
            window.defer(cx, move |_, cx| {
                let _ = weak.update(cx, |_, cx| cx.notify());
            });
        }
        let menu = self.row_menu.as_ref()?;
        let pinned = self
            .conversations
            .iter()
            .find(|c| c.id == menu.conversation)
            .is_some_and(|c| c.pinned);
        let t = self.tokens;
        let colours = theme::colours_of(&self.look);
        let glass = colours.glaze;

        let items: [(usize, &'static str, &'static str, &'static str); ITEM_COUNT] = [
            (0, "ask-row-menu-rename", LABEL_RENAME, "pencil"),
            (
                1,
                "ask-row-menu-pin",
                if pinned { LABEL_UNPIN } else { LABEL_PIN },
                if pinned { "push-pin-slash" } else { "push-pin" },
            ),
            (2, "ask-row-menu-copy", LABEL_COPY, "copy-simple"),
        ];

        let mut list = div()
            .relative()
            .w_full()
            .flex()
            .flex_col();
        for (idx, selector, label, icon_name) in items {
            let key = SharedString::from(selector);
            let hovered = self.is_hovered(selector);
            let highlighted = menu.highlighted == idx;
            let glyph = crate::ui::extension::icon::render_phosphor_mark(
                icon_name,
                ITEM_GLYPH,
                if highlighted || hovered {
                    t.text_primary
                } else {
                    t.text_secondary
                },
                t.light,
                &mut self.icons.borrow_mut(),
            );
            list = list.child(
                div()
                    .id(key.clone())
                    .debug_selector(move || selector.to_string())
                    .role(Role::MenuItem)
                    .aria_label(label)
                    .h(px(ITEM_HEIGHT))
                    .w_full()
                    .flex_none()
                    .px(px(ITEM_PAD_X))
                    .rounded(px(ITEM_RADIUS))
                    .flex()
                    .items_center()
                    .gap(px(ITEM_GAP))
                    .cursor_pointer()
                    .text_size(px(META_TEXT))
                    .text_color(if highlighted || hovered {
                        t.text_primary
                    } else {
                        t.text_secondary
                    })
                    .when(highlighted, |row| row.bg(colours.selected))
                    .when(!highlighted && hovered, |row| row.bg(theme::fill_1(t.light)))
                    .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                        guard("ask row menu item hover", || {
                            view.set_hovered(key.clone(), *over, cx);
                            if *over {
                                if let Some(menu) = view.row_menu.as_mut() {
                                    menu.highlighted = idx;
                                }
                            }
                        })
                    }))
                    .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                        guard("ask row menu item click", || {
                            view.run_row_menu_item(idx, window, cx);
                        })
                    }))
                    .children(glyph)
                    .child(div().min_w_0().truncate().child(label)),
            );
        }

        let card = crate::ui::glaze::face(glass.menu, MENU_RADIUS, div())
            .id("ask-row-menu")
            .debug_selector(|| "ask-row-menu".to_string())
            .role(Role::Menu)
            .aria_label("Conversation actions")
            .track_focus(&menu.focus)
            .occlude()
            .relative()
            .w(px(MENU_WIDTH))
            .p(px(MENU_INSET))
            .rounded(px(MENU_RADIUS))
            .shadow(crate::ui::launcher::popover_shadow(&colours))
            .on_mouse_down_out(cx.listener(|view, event: &MouseDownEvent, _, cx| {
                guard("ask row menu outside press", || {
                    view.pressed_outside_row_menu(event.position, cx);
                })
            }))
            .child(glass.menu_rim(MENU_RADIUS, MENU_DEPTH))
            .child(glass.menu_spec(MENU_RADIUS, MENU_WIDTH))
            .child(list);

        let placed = if let Some(at) = menu.anchor_point {
            anchored().anchor(Anchor::TopLeft).position(at)
        } else if let Some(opener) = menu.opener {
            anchored()
                .anchor(Anchor::TopRight)
                .attach(opener, Anchor::BottomRight)
                .offset(point(px(0.0), px(OPENER_GAP)))
        } else if let Some(row_bounds) = self.row_bounds.borrow().get(&menu.conversation).copied() {
            anchored()
                .anchor(Anchor::TopLeft)
                .attach(row_bounds, Anchor::BottomLeft)
                .offset(point(px(KEY_OFFSET_X), px(OPENER_GAP)))
        } else {
            return None;
        };

        Some(
            deferred(placed.snap_to_window().child(card))
                .with_priority(theme::LAYER_MENU)
                .into_any_element(),
        )
    }
}
