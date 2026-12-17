//! Your message's hover actions (Copy and Edit) and the in-place message editor.

use flashrail_core::ai::catalog::recognize;
use flashrail_core::ai::catalog::words;
use flashrail_core::ai::chat::Turn;
use flashrail_core::ai::openai::Attached;
use gpui_kit::base::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::{
    div, prelude::*, px, AnyElement, App, ClickEvent, Context, Entity, Focusable, FontWeight,
    KeystrokeEvent, Role, SharedString, Subscription, Window,
};

use super::actions::quiet_action;
use super::{noted, AskView};
use crate::ui::guard::guard;
use crate::ui::theme;

const BUBBLE_MAX: f32 = 540.0;
const BUBBLE_PAD_X: f32 = 14.0;
const BUBBLE_PAD_Y: f32 = 10.0;
const BUBBLE_RADIUS: f32 = 14.0;
const BUBBLE_TEXT: f32 = 13.5;
const BUBBLE_LINE: f32 = 20.0;
const BUBBLE_GAP: f32 = 6.0;
const ATT_PAD_X: f32 = 6.0;
const ATT_PAD_Y: f32 = 2.0;
const ATT_RADIUS: f32 = 4.0;
const ATT_TEXT: f32 = 10.5;
const ATT_GAP: f32 = 5.0;
const ACTION_ROW_HEIGHT: f32 = 20.0;
const ACTION_ROW_GAP: f32 = 2.0;
const EDITOR_BTN_HEIGHT: f32 = 26.0;
const EDITOR_BTN_PAD: f32 = 10.0;
const EDITOR_CANCEL_PAD: f32 = 8.0;
const EDITOR_FOOTER_GAP: f32 = 12.0;
const EDITOR_BTN_RADIUS: f32 = 6.0;
const EDITOR_BTN_TEXT: f32 = 12.0;
const HELPER_TEXT: f32 = 11.5;
const HELPER_LINE: f32 = 16.0;
const SCROLL_MARGIN: f32 = 16.0;

/// An open in-place editor replacing one user message bubble.
pub(super) struct Editor {
    pub(super) conversation: String,
    pub(super) from_last: usize,
    pub(super) expected: String,
    pub(super) state: Entity<TextareaState>,
    pub(super) error: Option<String>,
    pub(super) dropped_attachments: Vec<String>,
    pub(super) replaces_many: bool,
    pub(super) scroll_soon: bool,
    pub(super) _sub: Subscription,
}

/// Deferred reopen payload used when a failed or stopped Edit restores the editor on the next frame.
pub(super) struct ReopenEditor {
    pub(super) conversation: String,
    pub(super) from_last: usize,
    pub(super) expected: String,
    pub(super) text: String,
    pub(super) error: Option<String>,
    pub(super) dropped_attachments: Vec<String>,
    pub(super) replaces_many: bool,
}

/// Preserved draft text saved when a turn starting closed an open editor.
pub(super) struct EditorDraft {
    pub(super) conversation: String,
    pub(super) from_last: usize,
    pub(super) expected: String,
    pub(super) text: String,
}

/// Counts how many user turns follow `turn_idx` (`0` is the last user message).
pub(super) fn from_last_for(turns: &[Turn], turn_idx: usize) -> Option<usize> {
    if turns.get(turn_idx).is_none_or(|t| t.role != "user") {
        return None;
    }
    Some(
        turns[turn_idx + 1..]
            .iter()
            .filter(|t| t.role == "user")
            .count(),
    )
}

impl AskView {
    /// Whether the in-place message editor is open.
    pub fn editor_open(&self) -> bool {
        self.editor.is_some()
    }

    /// Current text inside the open in-place editor.
    pub fn editor_text(&self, cx: &App) -> Option<String> {
        self.editor
            .as_ref()
            .map(|ed| ed.state.read(cx).value().to_string())
    }

    /// Helper or error line currently shown inside the open editor.
    pub fn editor_helper(&self) -> Option<String> {
        let ed = self.editor.as_ref()?;
        if let Some(err) = &ed.error {
            Some(err.clone())
        } else if ed.replaces_many {
            Some(words::edit_replaces())
        } else {
            None
        }
    }

    /// Size-dropped attachment warnings currently shown inside the open editor.
    pub fn editor_dropped_attachments(&self) -> Vec<String> {
        self.editor
            .as_ref()
            .map(|ed| {
                ed.dropped_attachments
                    .iter()
                    .map(|name| words::edit_drops_attachment(name))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Whether the open editor has keyboard focus.
    pub fn editor_focused(&self, window: &Window, cx: &App) -> bool {
        self.editor
            .as_ref()
            .is_some_and(|ed| ed.state.read(cx).focus_handle(cx).is_focused(window))
    }

    /// Draft text preserved when a turn starting closed the editor.
    pub fn editor_draft(&self) -> Option<&str> {
        self.editor_draft.as_ref().map(|d| d.text.as_str())
    }

    /// Opens the in-place editor on user message `turn_idx`.
    pub fn edit_message(
        &mut self,
        turn_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.embedded || self.streaming || self.in_flight_turn {
            return;
        }
        let Some(conversation) = self.shown_chat.clone() else {
            return;
        };
        let Some(from_last) = from_last_for(&self.turns, turn_idx) else {
            return;
        };
        let turn = &self.turns[turn_idx];
        let expected = turn.text.clone();
        let initial = self
            .editor_draft
            .as_ref()
            .filter(|d| {
                d.conversation == conversation
                    && d.from_last == from_last
                    && d.expected == expected
            })
            .map(|d| d.text.clone())
            .unwrap_or_else(|| expected.clone());
        let dropped_attachments: Vec<String> = turn
            .attachments
            .iter()
            .filter(|att| att.body.is_empty())
            .map(|att| att.name.clone())
            .collect();
        let replaces_many = self.turns[turn_idx + 1..]
            .iter()
            .filter(|t| t.role == "assistant")
            .count()
            > 1;
        self.open_editor_state(
            ReopenEditor {
                conversation,
                from_last,
                expected,
                text: initial,
                error: None,
                dropped_attachments,
                replaces_many,
            },
            window,
            cx,
        );
    }

    /// Opens the in-place editor on the last user message (Up in an empty composer).
    pub fn edit_last_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(last_user) = self.turns.iter().rposition(|t| t.role == "user") {
            self.edit_message(last_user, window, cx);
        }
    }

    fn open_editor_state(
        &mut self,
        reopen: ReopenEditor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let initial = reopen.text;
        let end = initial.len();
        let state = cx.new(|cx| {
            let mut area = TextareaState::new(window, cx)
                .auto_grow(1, 8)
                .soft_wrap(true);
            area.set_value(initial, window, cx);
            area.set_selected_range(end..end, cx);
            area
        });
        let sub = cx.subscribe_in(
            &state,
            window,
            |view: &mut AskView, _, event: &InputEvent, _, cx| {
                guard("ask editor change", || {
                    if matches!(event, InputEvent::Change) {
                        if let Some(ed) = view.editor.as_mut() {
                            ed.error = None;
                        }
                        cx.notify();
                    }
                })
            },
        );
        state.update(cx, |area, cx| area.focus(window, cx));
        self.editor_bounds.set(None);
        self.editor = Some(Editor {
            conversation: reopen.conversation,
            from_last: reopen.from_last,
            expected: reopen.expected,
            state,
            error: reopen.error,
            dropped_attachments: reopen.dropped_attachments,
            replaces_many: reopen.replaces_many,
            scroll_soon: true,
            _sub: sub,
        });
        cx.notify();
    }

    /// Reopens the editor queued by a failed or stopped Edit turn once a window is available.
    pub(super) fn materialize_reopen_editor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(reopen) = self.pending_reopen_editor.take() {
            if self.shown_chat.as_deref() == Some(reopen.conversation.as_str()) {
                self.open_editor_state(reopen, window, cx);
            }
        }
    }

    /// Cancels the open editor, discards its draft and returns focus to the composer.
    pub(super) fn cancel_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor_draft = None;
        if self.editor.take().is_some() {
            self.editor_bounds.set(None);
            self.composer.update(cx, |input, cx| input.focus(window, cx));
            cx.notify();
        }
    }

    /// Closes the editor when a turn starts anywhere, preserving its draft text.
    pub(super) fn close_editor_keeping_draft(&mut self, cx: &App) {
        if let Some(ed) = self.editor.take() {
            let text = ed.state.read(cx).value().to_string();
            self.editor_draft = Some(EditorDraft {
                conversation: ed.conversation,
                from_last: ed.from_last,
                expected: ed.expected,
                text,
            });
            self.editor_bounds.set(None);
        }
    }

    /// Drops the editor and any preserved draft when leaving a conversation or closing the window.
    pub(super) fn drop_editor(&mut self) {
        self.editor = None;
        self.editor_draft = None;
        self.pending_reopen_editor = None;
        self.editor_bounds.set(None);
    }

    /// Schedules scrolling the opened editor into the visible transcript bounds after layout.
    pub(super) fn schedule_editor_scroll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.editor.as_ref().is_some_and(|ed| ed.scroll_soon) {
            return;
        }
        let weak = cx.entity().downgrade();
        window.defer(cx, move |_, cx| {
            let _ = weak.update(cx, |view, cx| view.apply_editor_scroll(cx));
        });
    }

    fn apply_editor_scroll(&mut self, cx: &mut Context<Self>) {
        let Some(ed) = self.editor.as_mut() else {
            return;
        };
        if !ed.scroll_soon {
            return;
        }
        let (Some(box_bounds), Some(vp_bounds)) =
            (self.editor_bounds.get(), self.transcript_bounds.get())
        else {
            return;
        };
        ed.scroll_soon = false;
        let delta = if box_bounds.top() < vp_bounds.top() {
            Some(f32::from(box_bounds.top() - vp_bounds.top()) - SCROLL_MARGIN)
        } else if box_bounds.bottom() > vp_bounds.bottom() {
            Some(f32::from(box_bounds.bottom() - vp_bounds.bottom()) + SCROLL_MARGIN)
        } else {
            None
        };
        if let Some(delta) = delta {
            self.scroll_by(delta, cx);
        }
    }

    /// Handles Enter (send), Shift+Enter (newline) and Escape (cancel) while the editor has focus.
    pub(super) fn editor_key(
        &mut self,
        event: &KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.editor_focused(window, cx) {
            return false;
        }
        let key = event.keystroke.key.as_str();
        let mods = &event.keystroke.modifiers;
        let plain = !mods.shift && !mods.control && !mods.alt && !mods.platform;
        match key {
            "enter" if !mods.shift && !mods.alt => {
                self.send_editor(window, cx);
                true
            }
            "escape" if plain => {
                self.cancel_editor(window, cx);
                true
            }
            _ => false,
        }
    }

    /// Validates and submits the open editor as an in-place Edit turn.
    pub(super) fn send_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.streaming || self.in_flight_turn {
            return;
        }
        let Some(text) = self.editor.as_ref().map(|ed| ed.state.read(cx).value().to_string())
        else {
            return;
        };
        let trimmed = text.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        if let Some(screened) = recognize::screen(&trimmed) {
            if let Some(ed) = self.editor.as_mut() {
                ed.error = Some(screened.words);
            }
            cx.notify();
            return;
        }
        if self.send_block() {
            let sentence = self.block_sentence();
            if let Some(ed) = self.editor.as_mut() {
                ed.error = Some(sentence);
            }
            cx.notify();
            return;
        }
        let Some(ed) = self.editor.take() else {
            return;
        };
        self.editor_draft = None;
        self.editor_bounds.set(None);
        let kept_turns = self.turns.clone();
        if let Some(at) = self
            .turns
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, t)| t.role == "user")
            .nth(ed.from_last)
            .map(|(idx, _)| idx)
        {
            let kept_att: Vec<Attached> = self.turns[at]
                .attachments
                .iter()
                .filter(|att| !att.body.is_empty())
                .cloned()
                .collect();
            self.turns.truncate(at);
            self.turns.push(Turn {
                role: "user".into(),
                text: trimmed.clone(),
                attachments: kept_att,
                parts: Vec::new(),
            });
        }
        self.composer.update(cx, |input, cx| input.focus(window, cx));
        self.launch_edit(
            super::EditSubmit {
                conversation: ed.conversation,
                from_last: ed.from_last,
                expected: ed.expected,
                edited: trimmed,
                dropped_attachments: ed.dropped_attachments,
                replaces_many: ed.replaces_many,
                kept_turns,
            },
            cx,
        );
    }

    /// Renders either the in-place editor or the user bubble with reserved hover actions.
    pub(super) fn render_user_turn(
        &self,
        turn_idx: usize,
        turn: &Turn,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let from_last = from_last_for(&self.turns, turn_idx);
        if let Some(ed) = self.editor.as_ref() {
            if from_last == Some(ed.from_last)
                && self.shown_chat.as_deref() == Some(ed.conversation.as_str())
            {
                return self.render_editor_box(ed, turn, cx);
            }
        }
        let t = self.tokens;
        let hovered = self.hovered_turn == Some(turn_idx);
        let copy_key = format!("user:{turn_idx}");
        let copied = self.is_copied(&copy_key);
        let copy_btn_key = SharedString::from(format!("ask-user-copy-{turn_idx}"));
        let edit_btn_key = SharedString::from(format!("ask-user-edit-{turn_idx}"));
        let copy_hovered = self.is_hovered(&copy_btn_key);
        let edit_hovered = self.is_hovered(&edit_btn_key);
        let turn_text = turn.text.clone();
        let show_actions = !self.embedded && !self.streaming && !self.in_flight_turn;
        let can_edit = self.shown_chat.is_some();

        div()
            .id(("ask-user-turn", turn_idx))
            .debug_selector(move || format!("ask-user-turn-{turn_idx}"))
            .w_full()
            .flex()
            .flex_col()
            .items_end()
            .gap(px(ACTION_ROW_GAP))
            .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                guard("ask user turn hover", || {
                    if *over {
                        view.hovered_turn = Some(turn_idx);
                    } else if view.hovered_turn == Some(turn_idx) {
                        view.hovered_turn = None;
                    }
                    cx.notify();
                })
            }))
            .child(
                div()
                    .max_w(px(BUBBLE_MAX))
                    .px(px(BUBBLE_PAD_X))
                    .py(px(BUBBLE_PAD_Y))
                    .rounded(px(BUBBLE_RADIUS))
                    .bg(t.section_bg)
                    .border_1()
                    .border_color(t.section_border)
                    .flex()
                    .flex_col()
                    .gap(px(BUBBLE_GAP))
                    .when(!turn.attachments.is_empty(), |box_el| {
                        box_el.child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap(px(ATT_GAP))
                                .children(turn.attachments.iter().map(|a| {
                                    div()
                                        .px(px(ATT_PAD_X))
                                        .py(px(ATT_PAD_Y))
                                        .rounded(px(ATT_RADIUS))
                                        .bg(t.control_bg)
                                        .text_size(px(ATT_TEXT))
                                        .text_color(t.text_muted)
                                        .child(a.name.clone())
                                })),
                        )
                    })
                    .child(
                        div()
                            .text_size(px(BUBBLE_TEXT))
                            .line_height(px(BUBBLE_LINE))
                            .text_color(t.text_primary)
                            .child(turn.text.clone()),
                    ),
            )
            .when(!self.embedded, |col| {
                col.child(
                    div()
                        .h(px(ACTION_ROW_HEIGHT))
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap(px(ACTION_ROW_GAP))
                        .when(show_actions && (hovered || copied), |bar| {
                            bar.child(
                                quiet_action(
                                    ("ask-user-copy", turn_idx),
                                    format!("ask-user-copy-{turn_idx}"),
                                    if copied { "Copied" } else { "Copy" },
                                    None,
                                    copy_hovered,
                                    copied,
                                    &t,
                                )
                                .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                                    guard("ask user copy hover", || {
                                        view.set_hovered(copy_btn_key.clone(), *over, cx);
                                    })
                                }))
                                .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                                    guard("ask copy user turn", || {
                                        view.copy_with_feedback(
                                            copy_key.clone(),
                                            turn_text.clone(),
                                            cx,
                                        );
                                    })
                                })),
                            )
                            .when(can_edit, |bar| {
                                bar.child(
                                    quiet_action(
                                        ("ask-user-edit", turn_idx),
                                        format!("ask-user-edit-{turn_idx}"),
                                        "Edit",
                                        None,
                                        edit_hovered,
                                        false,
                                        &t,
                                    )
                                    .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                                        guard("ask user edit hover", || {
                                            view.set_hovered(edit_btn_key.clone(), *over, cx);
                                        })
                                    }))
                                    .on_click(cx.listener(
                                        move |view, _: &ClickEvent, window, cx| {
                                            guard("ask edit user turn", || {
                                                view.edit_message(turn_idx, window, cx);
                                            })
                                        },
                                    )),
                                )
                            })
                        }),
                )
            })
            .into_any_element()
    }

    fn render_editor_box(
        &self,
        editor: &Editor,
        turn: &Turn,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.tokens;
        let colours = theme::colours_of(&self.look);
        let cancel_hovered = self.is_hovered("ask-edit-cancel");
        let send_hovered = self.is_hovered("ask-edit-send");
        let can_send = !editor.state.read(cx).value().trim().is_empty();
        let helper = self.editor_helper();
        let is_error = editor.error.is_some();
        let dropped = self.editor_dropped_attachments();
        let kept_attachments: Vec<&Attached> = turn
            .attachments
            .iter()
            .filter(|a| !a.body.is_empty())
            .collect();

        div()
            .id("ask-edit-box")
            .debug_selector(|| "ask-edit-box".to_string())
            .relative()
            .w_full()
            .pb(px(ACTION_ROW_GAP))
            .flex()
            .justify_end()
            .child(
                div()
                    .relative()
                    .w_full()
                    .max_w(px(BUBBLE_MAX))
                    .px(px(BUBBLE_PAD_X))
                    .py(px(BUBBLE_PAD_Y))
                    .rounded(px(BUBBLE_RADIUS))
                    .bg(t.section_bg)
                    .border_1()
                    .border_color(colours.card.focus)
                    .flex()
                    .flex_col()
                    .gap(px(BUBBLE_GAP))
                    .child(noted(self.editor_bounds.clone()))
                    .when(!kept_attachments.is_empty(), |box_el| {
                        box_el.child(
                            div()
                                .debug_selector(|| "ask-edit-attachments".to_string())
                                .flex()
                                .flex_wrap()
                                .gap(px(ATT_GAP))
                                .children(kept_attachments.into_iter().map(|a| {
                                    div()
                                        .px(px(ATT_PAD_X))
                                        .py(px(ATT_PAD_Y))
                                        .rounded(px(ATT_RADIUS))
                                        .bg(t.control_bg)
                                        .text_size(px(ATT_TEXT))
                                        .text_color(t.text_muted)
                                        .child(a.name.clone())
                                })),
                        )
                    })
                    .child(
                        div()
                            .w_full()
                            .text_size(px(BUBBLE_TEXT))
                            .line_height(px(BUBBLE_LINE))
                            .text_color(t.text_primary)
                            .child(Textarea::new(&editor.state)),
                    )
                    .when(!dropped.is_empty(), |box_el| {
                        box_el.child(
                            div()
                                .debug_selector(|| "ask-edit-dropped".to_string())
                                .flex()
                                .flex_col()
                                .text_size(px(HELPER_TEXT))
                                .line_height(px(HELPER_LINE))
                                .text_color(t.text_muted)
                                .children(dropped.into_iter().map(|line| div().child(line))),
                        )
                    })
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(EDITOR_FOOTER_GAP))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .when_some(helper, |slot, line| {
                                        slot.child(
                                            div()
                                                .debug_selector(|| "ask-edit-helper".to_string())
                                                .text_size(px(HELPER_TEXT))
                                                .line_height(px(HELPER_LINE))
                                                .text_color(if is_error {
                                                    t.danger_text
                                                } else {
                                                    t.text_muted
                                                })
                                                .child(line),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .gap(px(BUBBLE_GAP))
                                    .child(
                                        div()
                                            .id("ask-edit-cancel")
                                            .debug_selector(|| "ask-edit-cancel".to_string())
                                            .role(Role::Button)
                                            .aria_label("Cancel")
                                            .h(px(EDITOR_BTN_HEIGHT))
                                            .px(px(EDITOR_CANCEL_PAD))
                                            .rounded(px(EDITOR_BTN_RADIUS))
                                            .bg(if cancel_hovered {
                                                theme::fill_2(t.light)
                                            } else {
                                                theme::fill_1(t.light)
                                            })
                                            .flex()
                                            .items_center()
                                            .cursor_pointer()
                                            .text_size(px(EDITOR_BTN_TEXT))
                                            .text_color(if cancel_hovered {
                                                t.text_primary
                                            } else {
                                                t.text_secondary
                                            })
                                            .on_hover(cx.listener(|view, over: &bool, _, cx| {
                                                guard("ask edit cancel hover", || {
                                                    view.set_hovered(
                                                        SharedString::from("ask-edit-cancel"),
                                                        *over,
                                                        cx,
                                                    );
                                                })
                                            }))
                                            .on_click(cx.listener(
                                                |view, _: &ClickEvent, window, cx| {
                                                    guard("ask edit cancel", || {
                                                        view.cancel_editor(window, cx)
                                                    })
                                                },
                                            ))
                                            .child("Cancel"),
                                    )
                                    .child(
                                        div()
                                            .id("ask-edit-send")
                                            .debug_selector(|| "ask-edit-send".to_string())
                                            .role(Role::Button)
                                            .aria_label("Send")
                                            .h(px(EDITOR_BTN_HEIGHT))
                                            .px(px(EDITOR_BTN_PAD))
                                            .rounded(px(EDITOR_BTN_RADIUS))
                                            .bg(if can_send {
                                                t.accent
                                            } else {
                                                theme::fill_2(t.light)
                                            })
                                            .opacity(if can_send && send_hovered {
                                                0.9
                                            } else {
                                                1.0
                                            })
                                            .when(can_send, |btn| btn.cursor_pointer())
                                            .flex()
                                            .items_center()
                                            .text_size(px(EDITOR_BTN_TEXT))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(if can_send {
                                                t.accent_text
                                            } else {
                                                t.text_muted
                                            })
                                            .on_hover(cx.listener(|view, over: &bool, _, cx| {
                                                guard("ask edit send hover", || {
                                                    view.set_hovered(
                                                        SharedString::from("ask-edit-send"),
                                                        *over,
                                                        cx,
                                                    );
                                                })
                                            }))
                                            .on_click(cx.listener(
                                                |view, _: &ClickEvent, window, cx| {
                                                    guard("ask edit send", || {
                                                        view.send_editor(window, cx)
                                                    })
                                                },
                                            ))
                                            .child("Send"),
                                    ),
                            ),
                    ),
            )
            .into_any_element()
    }
}
