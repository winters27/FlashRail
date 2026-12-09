//! Embedded native GPUI **Save Workspace** naming view (`flashrail:save-workspace`).
//!
//! Captures the current desktop window arrangement under a name typed into the
//! launcher search field, displaying a live count of open windows that will be
//! saved, then returns cleanly to the Root list with a status summary.

use flashrail_core::launcher::keys::KeyInput;
use gpui_kit::{
    div, hsla, prelude::*, px, AnyElement, ClickEvent, Context, FontWeight, Hsla, Window,
};

use crate::ui::guard::{guard, polled};
use crate::ui::launcher::{chord_caps, LauncherMode, LauncherView, RowColours, CHIN_HEIGHT};

/// State for the embedded Save Workspace naming prompt.
#[derive(Default)]
pub struct WorkspaceState {
    pub window_count: Option<usize>,
    pub saving: bool,
    pub error: Option<String>,
    pub count_gen: u64,
    pub save_gen: u64,
    pub hovered_save: bool,
}

fn card_surface(colours: &RowColours) -> Hsla {
    if colours.light {
        hsla(0.0, 0.0, 1.0, 0.72)
    } else if let Some(s) = colours.spectral {
        s.elevated
    } else {
        hsla(0.0, 0.0, 1.0, 0.065)
    }
}

fn card_border(colours: &RowColours) -> Hsla {
    if let Some(s) = colours.spectral {
        s.border
    } else {
        colours.hairline_strong
    }
}

/// Accessible primary CTA colors across Spectral Dark, other dark themes, and Frost Light.
fn primary_cta_colors(colours: &RowColours, hovered: bool) -> (Hsla, Hsla) {
    if colours.light {
        let bg = if hovered {
            colours.accent_bright.opacity(0.90)
        } else {
            colours.accent_bright
        };
        (bg, gpui_kit::rgb(0xFFFFFF).into())
    } else {
        let bg = if hovered {
            colours.card.primary_hover
        } else {
            colours.card.primary
        };
        (bg, colours.card.primary_words)
    }
}

impl LauncherView {
    pub(crate) fn open_save_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_current_mode(window, cx);
        self.panel = None;
        self.not_drawn = None;
        self.status.clear();
        let mut state = WorkspaceState::default();
        state.count_gen = 1;
        let count_gen = state.count_gen;
        self.mode = LauncherMode::NamingWorkspace(state);
        self.field.update(cx, |field, cx| {
            field.set_value("", window, cx);
            field.set_placeholder("Name this arrangement, then press Enter...", window, cx);
            field.focus(window, cx);
        });
        let count_ans = self.brain.workspace_window_count();
        cx.spawn(async move |view, cx| {
            polled("count workspace windows", async move {
                let count = count_ans.await;
                let _ = view.update(cx, |view, cx| {
                    if let LauncherMode::NamingWorkspace(s) = &mut view.mode {
                        if s.count_gen == count_gen {
                            s.window_count = Some(count);
                            cx.notify();
                        }
                    }
                });
            })
            .await
        })
        .detach();
        self.settle(cx);
        cx.notify();
    }

    pub(crate) fn workspace_commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.query(cx).trim().to_string();
        if name.is_empty() {
            if let LauncherMode::NamingWorkspace(s) = &mut self.mode {
                s.error = Some("Give the workspace a name first.".to_string());
            }
            cx.notify();
            return;
        }
        let save_gen = if let LauncherMode::NamingWorkspace(s) = &mut self.mode {
            if s.saving {
                return;
            }
            if s.window_count == Some(0) {
                s.error = Some("Nothing is open to arrange right now.".to_string());
                cx.notify();
                return;
            }
            s.saving = true;
            s.error = None;
            s.save_gen += 1;
            s.save_gen
        } else {
            return;
        };

        let saved_name = name.clone();
        let answer = self.brain.save_workspace(name);
        let weak_win = window.window_handle();
        cx.spawn(async move |view, cx| {
            polled("save workspace", async move {
                let res = answer.await;
                let _ = cx.update_window(weak_win, |_, window, cx| {
                    let _ = view.update(cx, |view, cx| {
                        let same = matches!(
                            &view.mode,
                            LauncherMode::NamingWorkspace(s) if s.save_gen == save_gen
                        );
                        if !same {
                            return;
                        }
                        match res {
                            Ok(count) => {
                                let noun = if count == 1 { "window" } else { "windows" };
                                view.exit_subview_to_root(window, cx);
                                view.status = format!("Saved {saved_name}, {count} {noun}");
                                // Settle after populating status so Compact mode stays unfolded to show it.
                                view.settle(cx);
                            }
                            Err(why) => {
                                if let LauncherMode::NamingWorkspace(s) = &mut view.mode {
                                    s.saving = false;
                                    s.error = Some(why);
                                }
                            }
                        }
                        cx.notify();
                    });
                });
            })
            .await
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn workspace_key(
        &mut self,
        input: &KeyInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let plain = !input.ctrl && !input.alt && !input.shift && !input.meta;
        match input.key.as_str() {
            "Escape" => {
                if matches!(&self.mode, LauncherMode::NamingWorkspace(s) if s.saving) {
                    return true;
                }
                self.exit_subview_to_root(window, cx);
                true
            }
            "Enter" if plain => {
                self.workspace_commit(window, cx);
                true
            }
            _ => false,
        }
    }

    pub(crate) fn render_workspace(
        &mut self,
        colours: RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let name = self.query(cx);
        let trimmed = name.trim();
        let (window_count, saving, error, hovered_save) = match &self.mode {
            LauncherMode::NamingWorkspace(s) => {
                (s.window_count, s.saving, s.error.clone(), s.hovered_save)
            }
            _ => return div().into_any_element(),
        };

        let count_line = match window_count {
            Some(0) => "No open windows detected to capture right now.".to_string(),
            Some(1) => "1 open window will be captured at its current position.".to_string(),
            Some(n) => format!("{n} open windows will be captured across your displays."),
            None => "Counting open windows...".to_string(),
        };

        let can_save = !trimmed.is_empty() && !saving && window_count != Some(0);
        let preview_title = if trimmed.is_empty() {
            "Untitled Workspace".to_string()
        } else {
            trimmed.to_string()
        };
        let (cta_bg, cta_fg) = primary_cta_colors(&colours, hovered_save);

        let body = div()
            .flex_1()
            .min_h_0()
            .w_full()
            .px(px(28.0))
            .py(px(24.0))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .child(
                div()
                    .w_full()
                    .max_w(px(460.0))
                    .p(px(20.0))
                    .rounded(px(12.0))
                    .bg(card_surface(&colours))
                    .border_1()
                    .border_color(card_border(&colours))
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(15.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if trimmed.is_empty() {
                                        colours.meta
                                    } else {
                                        colours.text
                                    })
                                    .child(preview_title),
                            )
                            .child(
                                div()
                                    .h(px(22.0))
                                    .px(px(8.0))
                                    .rounded(px(5.0))
                                    .bg(colours.info_fill)
                                    .border_1()
                                    .border_color(colours.info_rim)
                                    .flex()
                                    .items_center()
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(colours.info)
                                    .child(match window_count {
                                        Some(1) => "1 window".to_string(),
                                        Some(n) => format!("{n} windows"),
                                        None => "...".to_string(),
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .line_height(px(18.5))
                            .text_color(colours.meta)
                            .child(count_line),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .line_height(px(17.0))
                            .text_color(colours.meta)
                            .child(
                                "Once saved, type this workspace's name in root search anytime to restore every window.",
                            ),
                    )
                    .when_some(error, |box_el, err| {
                        box_el.child(
                            div()
                                .px(px(10.0))
                                .py(px(7.0))
                                .rounded(px(7.0))
                                .bg(colours.danger.opacity(if colours.light { 0.10 } else { 0.16 }))
                                .border_1()
                                .border_color(colours.danger.opacity(0.35))
                                .text_size(px(12.0))
                                .text_color(colours.danger_text)
                                .child(err),
                        )
                    })
                    .child(
                        div()
                            .pt(px(4.0))
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .id("ws-save-btn")
                                    .h(px(30.0))
                                    .px(px(14.0))
                                    .rounded(px(7.0))
                                    .bg(if can_save {
                                        cta_bg
                                    } else {
                                        card_surface(&colours)
                                    })
                                    .border_1()
                                    .border_color(if can_save {
                                        gpui_kit::transparent_black()
                                    } else {
                                        colours.hairline
                                    })
                                    .flex()
                                    .items_center()
                                    .when(can_save, |el| el.cursor_pointer())
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if can_save { cta_fg } else { colours.meta })
                                    .on_hover(cx.listener(|view, over: &bool, _, cx| {
                                        guard("hover ws save", || {
                                            if let LauncherMode::NamingWorkspace(s) = &mut view.mode
                                            {
                                                s.hovered_save = *over;
                                                cx.notify();
                                            }
                                        })
                                    }))
                                    .when(can_save, |el| {
                                        el.on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                                            guard("click ws save", || {
                                                view.workspace_commit(window, cx);
                                            })
                                        }))
                                    })
                                    .child(if saving { "Saving..." } else { "Save Workspace" }),
                            ),
                    ),
            );

        let chin = div()
            .h(px(CHIN_HEIGHT))
            .w_full()
            .flex_none()
            .px(px(16.0))
            .bg(colours.chin)
            .border_t_1()
            .border_color(colours.hairline)
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(colours.meta)
                    .child("Type a name above and press Enter"),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(colours.text)
                                    .child("Save"),
                            )
                            .children(chord_caps(&["Enter".to_string()], colours, false)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(colours.meta)
                                    .child("Cancel"),
                            )
                            .children(chord_caps(&["Esc".to_string()], colours, false)),
                    ),
            );

        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .child(body)
            .child(chin)
            .into_any_element()
    }
}
