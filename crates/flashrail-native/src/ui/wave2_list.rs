//! Embedded native GPUI list sub-views for Wave 2 Part A:
//! 1. **App Volume** (`flashrail:appVolume`): live per-app volume meters, mute toggle,
//!    inline `-`/`+` nudges, `Left`/`Right` volume step, and `Ctrl+K` Action Panel.
//! 2. **Processes** (`flashrail:processes`): memory-ranked running processes with relative
//!    RAM bars, `"Window"` pill badge, `Enter` safe Quit, and `Ctrl+K` Force Quit.
//! 3. **Window Controls ("Press On Screen")** (`flashrail:controls`): UI Automation controls
//!    from the previously focused window with control-kind badges and `Enter` Press.

use flashrail_core::launcher::footer;
use flashrail_core::launcher::keys::KeyInput;
use flashrail_core::navigation::Move;
use flashrail_core::launcher::rows::Row;
use gpui_kit::{
    div, hsla, prelude::*, px, AnyElement, ClickEvent, Context, FontWeight, Hsla, MouseButton,
    MouseDownEvent, ScrollEvent, SharedString, Window,
};

use crate::ui::guard::{guard, polled};
use crate::ui::launcher::{chord_caps, LauncherMode, LauncherView, RowColours, CHIN_HEIGHT};

const ROW_HEIGHT: f32 = 44.0;
const ROW_GAP: f32 = 2.0;
const ROW_STRIDE: f32 = ROW_HEIGHT + ROW_GAP;
const LIST_PAD_Y: f32 = 8.0;
const LIST_PAD_X: f32 = 8.0;

/// Which of the three Wave 2 list sub-views is open inside the launcher.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListSubviewKind {
    AppVolume,
    Processes,
    Controls,
}

impl ListSubviewKind {
    pub fn crumb_label(self) -> &'static str {
        match self {
            Self::AppVolume => "App Volume",
            Self::Processes => "Processes",
            Self::Controls => "Press On Screen",
        }
    }

    pub fn placeholder(self) -> &'static str {
        match self {
            Self::AppVolume => "Filter by program name...",
            Self::Processes => "Filter what is running...",
            Self::Controls => "Filter controls in the front window...",
        }
    }

    pub fn enter_verb(self) -> &'static str {
        match self {
            Self::AppVolume => "Mute",
            Self::Processes => "Quit",
            Self::Controls => "Press",
        }
    }

    pub fn has_actions(self) -> bool {
        matches!(self, Self::AppVolume | Self::Processes)
    }

    pub fn resumes_on_summon(self) -> bool {
        matches!(self, Self::AppVolume | Self::Processes)
    }

    fn primary_action_id(self) -> &'static str {
        match self {
            Self::AppVolume => "flashrail.audio.session.mute",
            Self::Processes => "flashrail.process.quit",
            Self::Controls => "flashrail.control.press",
        }
    }
}

/// Interactive state for an embedded Wave 2 list sub-view.
pub struct ListSubviewState {
    pub kind: ListSubviewKind,
    pub rows: Vec<Row>,
    pub query: String,
    pub selected: usize,
    pub scroll_top: f32,
    pub viewport: f32,
    pub loading: bool,
    pub error: Option<String>,
    pub search_gen: u64,
    pub answered_gen: u64,
    pub pending_action: Option<(u64, &'static str)>,
    pub action_gen: u64,
    pub action_busy: bool,
    pub queued_nudges: i32,
    pub hovered_row: Option<usize>,
    pub hovered_btn: Option<SharedString>,
    pub actions_open: bool,
    pub actions_loading: bool,
    pub actions_gen: u64,
    pub action_selected: usize,
    pub hovered_action: Option<usize>,
    pub panel_actions: Vec<flashrail_core::action::ActionInfo>,
}

impl ListSubviewState {
    pub fn new(kind: ListSubviewKind) -> Self {
        Self {
            kind,
            rows: Vec::new(),
            query: String::new(),
            selected: 0,
            scroll_top: 0.0,
            viewport: 360.0,
            loading: true,
            error: None,
            search_gen: 0,
            answered_gen: 0,
            pending_action: None,
            action_gen: 0,
            action_busy: false,
            queued_nudges: 0,
            hovered_row: None,
            hovered_btn: None,
            actions_open: false,
            actions_loading: false,
            actions_gen: 0,
            action_selected: 0,
            hovered_action: None,
            panel_actions: Vec::new(),
        }
    }

    pub fn selected_row(&self) -> Option<&Row> {
        self.rows.get(self.selected)
    }

    fn content_height(&self) -> f32 {
        if self.rows.is_empty() {
            LIST_PAD_Y * 2.0
        } else {
            LIST_PAD_Y * 2.0
                + self.rows.len() as f32 * ROW_HEIGHT
                + self.rows.len().saturating_sub(1) as f32 * ROW_GAP
        }
    }

    fn clamp_scroll(&mut self) {
        let max = (self.content_height() - self.viewport).max(0.0);
        self.scroll_top = self.scroll_top.clamp(0.0, max);
    }

    pub fn reveal_selected(&mut self) {
        let top = LIST_PAD_Y + self.selected as f32 * ROW_STRIDE;
        let bottom = top + ROW_HEIGHT;
        if top < self.scroll_top + LIST_PAD_Y {
            self.scroll_top = (top - LIST_PAD_Y).max(0.0);
        } else if bottom > self.scroll_top + self.viewport - LIST_PAD_Y {
            self.scroll_top = (bottom - self.viewport + LIST_PAD_Y).max(0.0);
        }
        self.clamp_scroll();
    }
}

/// Parses volume percentage (`0..=100`) and muted flag from an App Volume row.
pub fn parse_volume(row: &Row) -> (u8, bool) {
    let lower = row.subtitle.to_ascii_lowercase();
    let muted = row.toggle == Some(false) || lower.contains("muted");
    let digits: String = row
        .subtitle
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(|c| c.is_ascii_digit())
        .collect();
    let pct = digits.parse::<u8>().unwrap_or(100).min(100);
    (pct, muted)
}

/// Parses working-set megabytes and window flag from a Process row.
/// Handles both `"1433 MB, has a window"` (core format) and `"1.4 GB · Window"`.
pub fn parse_process_meta(row: &Row) -> (u64, bool) {
    let lower = row.subtitle.to_ascii_lowercase();
    let num_str: String = row
        .subtitle
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let val = num_str.parse::<f64>().unwrap_or(0.0);
    let mb = if lower.contains("gb") {
        (val * 1024.0).round() as u64
    } else {
        val.round() as u64
    };
    let has_window = lower.contains("window");
    (mb, has_window)
}

fn format_memory(mb: u64) -> String {
    if mb >= 1024 {
        format!("{:.1} GB", mb as f64 / 1024.0)
    } else {
        format!("{mb} MB")
    }
}

fn active_fill(colours: &RowColours) -> Hsla {
    if colours.light {
        hsla(210.0 / 360.0, 0.22, 0.56, 0.14)
    } else {
        colours.selected
    }
}

fn active_border(colours: &RowColours) -> Hsla {
    if colours.light {
        colours.accent.opacity(0.35)
    } else {
        colours.catch
    }
}

fn subtle_surface(colours: &RowColours) -> Hsla {
    if colours.light {
        hsla(0.0, 0.0, 1.0, 0.62)
    } else {
        hsla(0.0, 0.0, 1.0, 0.045)
    }
}

impl LauncherView {
    /// Opens App Volume, Processes, or Window Controls inside the launcher.
    pub(crate) fn open_list_subview(
        &mut self,
        kind: ListSubviewKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.leave_current_mode(window, cx);
        self.panel = None;
        self.not_drawn = None;
        self.status.clear();
        self.mode = LauncherMode::ListSubview(ListSubviewState::new(kind));
        self.field.update(cx, |field, cx| {
            field.set_value("", window, cx);
            field.set_placeholder(kind.placeholder(), window, cx);
            field.focus(window, cx);
        });
        self.list_subview_refresh(false, cx);
        self.settle(cx);
        cx.notify();
    }

    pub(crate) fn list_subview_query_changed(&mut self, cx: &mut Context<Self>) {
        let query = self.query(cx);
        if let LauncherMode::ListSubview(state) = &mut self.mode {
            state.query = query;
            state.selected = 0;
            state.scroll_top = 0.0;
            state.actions_open = false;
            state.pending_action = None;
            state.queued_nudges = 0;
        } else {
            return;
        }
        self.list_subview_refresh(false, cx);
    }

    pub(crate) fn list_subview_refresh(
        &mut self,
        preserve_selection: bool,
        cx: &mut Context<Self>,
    ) {
        let (kind, query, gen) = if let LauncherMode::ListSubview(state) = &mut self.mode {
            state.search_gen += 1;
            (state.kind, state.query.clone(), state.search_gen)
        } else {
            return;
        };

        let answer = match kind {
            ListSubviewKind::AppVolume => self.brain.search_app_volume(query),
            ListSubviewKind::Processes => self.brain.search_processes(query),
            ListSubviewKind::Controls => self.brain.search_controls(query),
        };

        cx.spawn(async move |view, cx| {
            polled("refresh wave2 list subview", async move {
                let found = answer.await;
                let _ = view.update(cx, |view, cx| {
                    let fire_action = {
                        let LauncherMode::ListSubview(state) = &mut view.mode else {
                            return;
                        };
                        if state.kind != kind || state.search_gen != gen {
                            return;
                        }
                        state.loading = false;
                        state.answered_gen = gen;
                        match found {
                            Ok(rows) => {
                                let prev_id = if preserve_selection {
                                    state.selected_row().map(|r| r.id.clone())
                                } else {
                                    None
                                };
                                state.error = None;
                                state.rows = rows;
                                if let Some(prev) = prev_id {
                                    if let Some(pos) = state.rows.iter().position(|r| r.id == prev)
                                    {
                                        state.selected = pos;
                                    } else {
                                        state.selected =
                                            state.selected.min(state.rows.len().saturating_sub(1));
                                    }
                                } else {
                                    state.selected = 0;
                                }
                            }
                            Err(why) => {
                                state.rows.clear();
                                state.selected = 0;
                                state.error = Some(why);
                            }
                        }
                        state.reveal_selected();
                        let queued = state.pending_action.take();
                        if view.up {
                            queued.and_then(|(g, act)| (g == gen).then_some(act))
                        } else {
                            None
                        }
                    };
                    if let Some(act) = fire_action {
                        view.list_subview_run_action(act, None, cx);
                    }
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    pub(crate) fn list_subview_run_action(
        &mut self,
        action_id: &'static str,
        explicit_row: Option<Row>,
        cx: &mut Context<Self>,
    ) {
        let is_nudge = matches!(
            action_id,
            "flashrail.audio.session.louder" | "flashrail.audio.session.quieter"
        );
        let (kind, row, action_gen) = {
            let LauncherMode::ListSubview(state) = &mut self.mode else {
                return;
            };
            if explicit_row.is_none() && state.answered_gen != state.search_gen {
                state.pending_action = Some((state.search_gen, action_id));
                return;
            }
            if is_nudge && state.action_busy && explicit_row.is_none() {
                state.queued_nudges += if action_id == "flashrail.audio.session.louder" {
                    1
                } else {
                    -1
                };
                return;
            }
            let Some(r) = explicit_row.or_else(|| state.selected_row().cloned()) else {
                return;
            };
            state.actions_open = false;
            state.action_gen += 1;
            state.action_busy = true;
            (state.kind, r, state.action_gen)
        };

        let answer = self.brain.run_action(action_id.to_string(), row);
        cx.spawn(async move |view, cx| {
            polled("run wave2 list subview action", async move {
                let res = answer.await;
                let _ = view.update(cx, |view, cx| {
                    let next_nudge = {
                        let LauncherMode::ListSubview(state) = &mut view.mode else {
                            return;
                        };
                        if !view.up || state.kind != kind || state.action_gen != action_gen {
                            return;
                        }
                        state.action_busy = false;
                        if state.queued_nudges > 0 {
                            state.queued_nudges -= 1;
                            Some("flashrail.audio.session.louder")
                        } else if state.queued_nudges < 0 {
                            state.queued_nudges += 1;
                            Some("flashrail.audio.session.quieter")
                        } else {
                            None
                        }
                    };
                    match res {
                        Ok(outcome) => {
                            if !outcome.0.is_empty() {
                                view.status = outcome.0;
                            }
                            if kind == ListSubviewKind::Controls {
                                view.hide_launcher();
                            } else if let Some(next_act) = next_nudge {
                                view.list_subview_run_action(next_act, None, cx);
                            } else {
                                view.list_subview_refresh(true, cx);
                            }
                        }
                        Err(why) => {
                            if let LauncherMode::ListSubview(state) = &mut view.mode {
                                state.queued_nudges = 0;
                            }
                            view.status = why;
                        }
                    }
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    fn list_subview_open_actions(&mut self, cx: &mut Context<Self>) {
        let (kind, row, gen) = {
            let LauncherMode::ListSubview(state) = &mut self.mode else {
                return;
            };
            if !state.kind.has_actions() {
                return;
            }
            if state.actions_open {
                state.actions_open = false;
                state.actions_loading = false;
                state.actions_gen += 1;
                cx.notify();
                return;
            }
            let Some(r) = state.selected_row().cloned() else {
                return;
            };
            state.actions_open = true;
            state.actions_loading = true;
            state.actions_gen += 1;
            state.panel_actions.clear();
            state.action_selected = 0;
            state.hovered_action = None;
            (state.kind, r, state.actions_gen)
        };
        let answer = self.brain.actions(row);
        cx.spawn(async move |view, cx| {
            polled("load wave2 subview actions", async move {
                let list = answer.await;
                let _ = view.update(cx, |view, cx| {
                    if let LauncherMode::ListSubview(state) = &mut view.mode {
                        if state.kind == kind && state.actions_open && state.actions_gen == gen {
                            state.actions_loading = false;
                            match list {
                                Ok(actions) => {
                                    state.panel_actions = actions;
                                    state.action_selected = 0;
                                    if state.panel_actions.is_empty() {
                                        state.actions_open = false;
                                    }
                                }
                                Err(why) => {
                                    state.actions_open = false;
                                    view.status = why;
                                }
                            }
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

    pub(crate) fn list_subview_key(
        &mut self,
        input: &KeyInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let plain = !input.ctrl && !input.alt && !input.shift && !input.meta;
        let is_actions_chord = self.keys.navigation.get(&input.chord) == Some(&Move::Actions)
            || (input.ctrl
                && !input.alt
                && !input.shift
                && !input.meta
                && matches!(input.key.as_str(), "k" | "K"));

        // Actions drawer captures all navigation and swallows stray keys while open.
        if let LauncherMode::ListSubview(state) = &self.mode {
            if state.actions_open {
                let len = state.panel_actions.len();
                if input.key == "Escape" || is_actions_chord {
                    if let LauncherMode::ListSubview(s) = &mut self.mode {
                        s.actions_open = false;
                        s.actions_loading = false;
                        s.actions_gen += 1;
                    }
                    cx.notify();
                    return true;
                }
                match input.key.as_str() {
                    "Down" | "ArrowDown" => {
                        if let LauncherMode::ListSubview(s) = &mut self.mode {
                            if len > 0 {
                                s.action_selected = (s.action_selected + 1) % len;
                            }
                        }
                        cx.notify();
                        return true;
                    }
                    "Up" | "ArrowUp" => {
                        if let LauncherMode::ListSubview(s) = &mut self.mode {
                            if len > 0 {
                                s.action_selected = if s.action_selected == 0 {
                                    len - 1
                                } else {
                                    s.action_selected - 1
                                };
                            }
                        }
                        cx.notify();
                        return true;
                    }
                    "Enter" => {
                        let chosen = if let LauncherMode::ListSubview(s) = &self.mode {
                            s.panel_actions.get(s.action_selected).map(|a| a.id.clone())
                        } else {
                            None
                        };
                        if let Some(id) = chosen {
                            self.list_subview_run_action_owned(id, cx);
                        }
                        return true;
                    }
                    _ => return true,
                }
            }
        }

        // Actions chord toggles actions drawer for App Volume & Processes.
        if is_actions_chord {
            self.list_subview_open_actions(cx);
            return true;
        }

        // App Volume: Left/Right nudges volume when query is empty; Ctrl+Left/Right always nudges.
        let ctrl_arrow = input.ctrl && !input.alt && !input.shift && !input.meta;
        if (plain || ctrl_arrow)
            && matches!(input.key.as_str(), "Left" | "ArrowLeft" | "Right" | "ArrowRight")
        {
            let can_nudge = matches!(
                &self.mode,
                LauncherMode::ListSubview(s)
                    if s.kind == ListSubviewKind::AppVolume && (ctrl_arrow || s.query.is_empty())
            );
            if can_nudge {
                let action = if matches!(input.key.as_str(), "Right" | "ArrowRight") {
                    "flashrail.audio.session.louder"
                } else {
                    "flashrail.audio.session.quieter"
                };
                self.list_subview_run_action(action, None, cx);
                return true;
            }
        }

        match input.key.as_str() {
            "Escape" => {
                let has_query = !self.query(cx).is_empty();
                if has_query {
                    self.field.update(cx, |f, cx| f.set_value("", window, cx));
                    self.list_subview_query_changed(cx);
                } else {
                    self.exit_subview_to_root(window, cx);
                }
                true
            }
            "Enter" if plain => {
                let kind = match &self.mode {
                    LauncherMode::ListSubview(s) => s.kind,
                    _ => return true,
                };
                self.list_subview_run_action(kind.primary_action_id(), None, cx);
                true
            }
            "Down" | "ArrowDown" => {
                if let LauncherMode::ListSubview(s) = &mut self.mode {
                    s.pending_action = None;
                    s.queued_nudges = 0;
                    if !s.rows.is_empty() {
                        s.selected = (s.selected + 1).min(s.rows.len() - 1);
                        s.reveal_selected();
                    }
                }
                cx.notify();
                true
            }
            "Up" | "ArrowUp" => {
                if let LauncherMode::ListSubview(s) = &mut self.mode {
                    s.pending_action = None;
                    s.queued_nudges = 0;
                    s.selected = s.selected.saturating_sub(1);
                    s.reveal_selected();
                }
                cx.notify();
                true
            }
            "PageDown" => {
                if let LauncherMode::ListSubview(s) = &mut self.mode {
                    s.pending_action = None;
                    s.queued_nudges = 0;
                    if !s.rows.is_empty() {
                        s.selected = (s.selected + 7).min(s.rows.len() - 1);
                        s.reveal_selected();
                    }
                }
                cx.notify();
                true
            }
            "PageUp" => {
                if let LauncherMode::ListSubview(s) = &mut self.mode {
                    s.pending_action = None;
                    s.queued_nudges = 0;
                    s.selected = s.selected.saturating_sub(7);
                    s.reveal_selected();
                }
                cx.notify();
                true
            }
            _ => false,
        }
    }

    fn list_subview_run_action_owned(&mut self, action_id: String, cx: &mut Context<Self>) {
        let (kind, row, action_gen) = {
            let LauncherMode::ListSubview(state) = &mut self.mode else {
                return;
            };
            let Some(r) = state.selected_row().cloned() else {
                return;
            };
            state.actions_open = false;
            state.action_busy = false;
            state.queued_nudges = 0;
            state.action_gen += 1;
            (state.kind, r, state.action_gen)
        };
        let answer = self.brain.run_action(action_id, row);
        cx.spawn(async move |view, cx| {
            polled("run wave2 panel action", async move {
                let res = answer.await;
                let _ = view.update(cx, |view, cx| {
                    let valid = matches!(
                        &view.mode,
                        LauncherMode::ListSubview(s) if view.up && s.kind == kind && s.action_gen == action_gen
                    );
                    if !valid {
                        return;
                    }
                    match res {
                        Ok(outcome) => {
                            if !outcome.0.is_empty() {
                                view.status = outcome.0;
                            }
                            if kind == ListSubviewKind::Controls {
                                view.hide_launcher();
                            } else {
                                view.list_subview_refresh(true, cx);
                            }
                        }
                        Err(why) => view.status = why,
                    }
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    pub(crate) fn render_list_subview_header_right(
        &self,
        colours: RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let count = match &self.mode {
            LauncherMode::ListSubview(s) => s.rows.len(),
            _ => 0,
        };
        let label = match &self.mode {
            LauncherMode::ListSubview(s) => match s.kind {
                ListSubviewKind::AppVolume => format!("{count} playing"),
                ListSubviewKind::Processes => format!("{count} running"),
                ListSubviewKind::Controls => format!("{count} controls"),
            },
            _ => String::new(),
        };
        let hov = match &self.mode {
            LauncherMode::ListSubview(s) => s.hovered_btn.as_deref() == Some("w2-refresh"),
            _ => false,
        };
        div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(colours.meta)
                    .child(label),
            )
            .child(
                div()
                    .id("w2-refresh")
                    .h(px(24.0))
                    .px(px(8.0))
                    .rounded(px(6.0))
                    .bg(if hov {
                        colours.hover
                    } else {
                        subtle_surface(&colours)
                    })
                    .border_1()
                    .border_color(colours.hairline)
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .text_size(px(11.0))
                    .text_color(colours.meta)
                    .on_hover(cx.listener(|view, over: &bool, _, cx| {
                        guard("hover wave2 refresh", || {
                            if let LauncherMode::ListSubview(s) = &mut view.mode {
                                let k = SharedString::from("w2-refresh");
                                if *over {
                                    s.hovered_btn = Some(k);
                                } else if s.hovered_btn.as_ref() == Some(&k) {
                                    s.hovered_btn = None;
                                }
                                cx.notify();
                            }
                        })
                    }))
                    .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                        guard("click wave2 refresh", || {
                            view.list_subview_refresh(true, cx);
                        })
                    }))
                    .child("Refresh"),
            )
            .into_any_element()
    }

    pub(crate) fn render_list_subview(
        &mut self,
        viewport: f32,
        colours: RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (
            kind,
            rows,
            selected,
            hovered_row,
            hovered_btn,
            loading,
            error,
            query,
            scroll_top,
            content_h,
            actions_open,
            actions_loading,
            action_selected,
            hovered_action,
            panel_actions,
        ) = {
            let LauncherMode::ListSubview(s) = &mut self.mode else {
                return div().into_any_element();
            };
            s.viewport = viewport.max(120.0);
            s.clamp_scroll();
            (
                s.kind,
                s.rows.clone(),
                s.selected,
                s.hovered_row,
                s.hovered_btn.clone(),
                s.loading,
                s.error.clone(),
                s.query.clone(),
                s.scroll_top,
                s.content_height(),
                s.actions_open,
                s.actions_loading,
                s.action_selected,
                s.hovered_action,
                s.panel_actions.clone(),
            )
        };

        let max_mb = if kind == ListSubviewKind::Processes {
            rows.iter()
                .map(parse_process_meta)
                .map(|(mb, _)| mb)
                .max()
                .unwrap_or(1)
                .max(1)
        } else {
            1
        };

        let mut list_els: Vec<AnyElement> = Vec::with_capacity(rows.len());
        for (idx, row) in rows.iter().enumerate() {
            let is_sel = idx == selected;
            let is_hov = hovered_row == Some(idx);
            let bg = if is_sel {
                active_fill(&colours)
            } else if is_hov {
                colours.hover
            } else {
                gpui_kit::transparent_black()
            };
            let border = if is_sel {
                active_border(&colours)
            } else {
                gpui_kit::transparent_black()
            };

            let monogram = row
                .title
                .chars()
                .next()
                .map(|c| c.to_uppercase().to_string())
                .unwrap_or_else(|| "?".to_string());

            let right_control: AnyElement = match kind {
                ListSubviewKind::AppVolume => {
                    let (pct, muted) = parse_volume(row);
                    let row_down = row.clone();
                    let row_up = row.clone();
                    let row_mute = row.clone();
                    let down_key = SharedString::from(format!("vol-down-{idx}"));
                    let up_key = SharedString::from(format!("vol-up-{idx}"));
                    let mute_key = SharedString::from(format!("vol-mute-{idx}"));
                    let mute_hovered = hovered_btn.as_ref() == Some(&mute_key);
                    let bar_w = (pct as f32 / 100.0 * 78.0).clamp(0.0, 78.0);
                    let bar_color = if muted {
                        colours.meta.opacity(0.35)
                    } else {
                        colours.accent
                    };

                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .flex_none()
                        .child(
                            div()
                                .id(down_key.clone())
                                .size(px(22.0))
                                .rounded(px(5.0))
                                .bg(if hovered_btn.as_ref() == Some(&down_key) {
                                    colours.hover
                                } else {
                                    subtle_surface(&colours)
                                })
                                .border_1()
                                .border_color(colours.hairline)
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .text_size(px(12.0))
                                .text_color(colours.text)
                                .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                                    guard("hover vol down", || {
                                        if let LauncherMode::ListSubview(s) = &mut view.mode {
                                            if *over {
                                                s.hovered_btn = Some(down_key.clone());
                                            } else if s.hovered_btn.as_ref() == Some(&down_key) {
                                                s.hovered_btn = None;
                                            }
                                            cx.notify();
                                        }
                                    })
                                }))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|_, _: &MouseDownEvent, _, cx| {
                                        guard("stop vol down bubble", || cx.stop_propagation())
                                    }),
                                )
                                .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                                    guard("click vol down", || {
                                        if let LauncherMode::ListSubview(s) = &mut view.mode {
                                            s.selected = idx;
                                        }
                                        view.list_subview_run_action(
                                            "flashrail.audio.session.quieter",
                                            Some(row_down.clone()),
                                            cx,
                                        );
                                    })
                                }))
                                .child("\u{2212}"),
                        )
                        .child(
                            div()
                                .w(px(78.0))
                                .h(px(6.0))
                                .rounded(px(3.0))
                                .bg(subtle_surface(&colours))
                                .border_1()
                                .border_color(colours.hairline)
                                .overflow_hidden()
                                .child(
                                    div()
                                        .w(px(bar_w))
                                        .h_full()
                                        .rounded(px(3.0))
                                        .bg(bar_color),
                                ),
                        )
                        .child(
                            div()
                                .id(up_key.clone())
                                .size(px(22.0))
                                .rounded(px(5.0))
                                .bg(if hovered_btn.as_ref() == Some(&up_key) {
                                    colours.hover
                                } else {
                                    subtle_surface(&colours)
                                })
                                .border_1()
                                .border_color(colours.hairline)
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .text_size(px(12.0))
                                .text_color(colours.text)
                                .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                                    guard("hover vol up", || {
                                        if let LauncherMode::ListSubview(s) = &mut view.mode {
                                            if *over {
                                                s.hovered_btn = Some(up_key.clone());
                                            } else if s.hovered_btn.as_ref() == Some(&up_key) {
                                                s.hovered_btn = None;
                                            }
                                            cx.notify();
                                        }
                                    })
                                }))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|_, _: &MouseDownEvent, _, cx| {
                                        guard("stop vol up bubble", || cx.stop_propagation())
                                    }),
                                )
                                .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                                    guard("click vol up", || {
                                        if let LauncherMode::ListSubview(s) = &mut view.mode {
                                            s.selected = idx;
                                        }
                                        view.list_subview_run_action(
                                            "flashrail.audio.session.louder",
                                            Some(row_up.clone()),
                                            cx,
                                        );
                                    })
                                }))
                                .child("+"),
                        )
                        .child(
                            div()
                                .id(mute_key.clone())
                                .min_w(px(54.0))
                                .h(px(22.0))
                                .px(px(7.0))
                                .rounded(px(5.0))
                                .bg(if muted {
                                    colours.danger.opacity(if colours.light { 0.12 } else { 0.18 })
                                } else if hovered_btn.as_ref() == Some(&mute_key) {
                                    colours.hover
                                } else {
                                    subtle_surface(&colours)
                                })
                                .border_1()
                                .border_color(if muted {
                                    colours.danger.opacity(0.35)
                                } else {
                                    colours.hairline
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if muted {
                                    colours.danger_text
                                } else {
                                    colours.text
                                })
                                .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                                    guard("hover vol mute", || {
                                        if let LauncherMode::ListSubview(s) = &mut view.mode {
                                            if *over {
                                                s.hovered_btn = Some(mute_key.clone());
                                            } else if s.hovered_btn.as_ref() == Some(&mute_key) {
                                                s.hovered_btn = None;
                                            }
                                            cx.notify();
                                        }
                                    })
                                }))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|_, _: &MouseDownEvent, _, cx| {
                                        guard("stop vol mute bubble", || cx.stop_propagation())
                                    }),
                                )
                                .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                                    guard("click vol mute", || {
                                        if let LauncherMode::ListSubview(s) = &mut view.mode {
                                            s.selected = idx;
                                        }
                                        view.list_subview_run_action(
                                            "flashrail.audio.session.mute",
                                            Some(row_mute.clone()),
                                            cx,
                                        );
                                    })
                                }))
                                .child(if muted {
                                    "Muted".to_string()
                                } else if mute_hovered {
                                    "Mute".to_string()
                                } else {
                                    format!("{pct}%")
                                }),
                        )
                        .into_any_element()
                }
                ListSubviewKind::Processes => {
                    let (mb, has_window) = parse_process_meta(row);
                    let ratio = (mb as f32 / max_mb as f32).clamp(0.04, 1.0);
                    let bar_w = (ratio * 72.0).max(4.0);
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .flex_none()
                        .when(has_window, |r| {
                            r.child(
                                div()
                                    .h(px(19.0))
                                    .px(px(6.0))
                                    .rounded(px(4.0))
                                    .bg(colours.info_fill)
                                    .border_1()
                                    .border_color(colours.info_rim)
                                    .flex()
                                    .items_center()
                                    .text_size(px(10.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(colours.info)
                                    .child("Window"),
                            )
                        })
                        .child(
                            div()
                                .w(px(72.0))
                                .h(px(5.0))
                                .rounded(px(2.5))
                                .bg(subtle_surface(&colours))
                                .overflow_hidden()
                                .child(
                                    div()
                                        .w(px(bar_w))
                                        .h_full()
                                        .rounded(px(2.5))
                                        .bg(colours.accent.opacity(0.8)),
                                ),
                        )
                        .child(
                            div()
                                .min_w(px(62.0))
                                .flex()
                                .justify_end()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if colours.light && is_sel {
                                    colours.text.opacity(0.76)
                                } else {
                                    colours.meta
                                })
                                .child(format_memory(mb)),
                        )
                        .into_any_element()
                }
                ListSubviewKind::Controls => {
                    let kind_badge = if !row.kind.is_empty() && row.kind != "Control" {
                        row.kind.clone()
                    } else if !row.subtitle.is_empty() {
                        row.subtitle.clone()
                    } else {
                        "Control".to_string()
                    };
                    // Avoid repeating the kind badge inside the muted context label.
                    let suffix = format!(" · {kind_badge}");
                    let context_label = row
                        .source
                        .strip_suffix(&suffix)
                        .unwrap_or(&row.source)
                        .trim();
                    let show_context = !context_label.is_empty()
                        && context_label != kind_badge
                        && context_label != row.subtitle;
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .flex_none()
                        .when(show_context, |r| {
                            r.child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(if colours.light && is_sel {
                                        colours.text.opacity(0.76)
                                    } else {
                                        colours.meta
                                    })
                                    .child(context_label.to_string()),
                            )
                        })
                        .child(
                            div()
                                .h(px(20.0))
                                .px(px(7.0))
                                .rounded(px(5.0))
                                .bg(subtle_surface(&colours))
                                .border_1()
                                .border_color(colours.hairline)
                                .flex()
                                .items_center()
                                .text_size(px(10.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(colours.text)
                                .child(kind_badge),
                        )
                        .into_any_element()
                }
            };

            let row_click = row.clone();
            list_els.push(
                div()
                    .id(("w2-row", idx))
                    .h(px(ROW_HEIGHT))
                    .w_full()
                    .px(px(10.0))
                    .rounded(px(8.0))
                    .bg(bg)
                    .border_1()
                    .border_color(border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .cursor_pointer()
                    .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                        guard("hover wave2 row", || {
                            if let LauncherMode::ListSubview(s) = &mut view.mode {
                                if *over {
                                    s.hovered_row = Some(idx);
                                } else if s.hovered_row == Some(idx) {
                                    s.hovered_row = None;
                                }
                                cx.notify();
                            }
                        })
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                            guard("click wave2 row", || {
                                if let LauncherMode::ListSubview(s) = &mut view.mode {
                                    s.selected = idx;
                                }
                                if event.click_count >= 2 {
                                    view.list_subview_run_action(
                                        kind.primary_action_id(),
                                        Some(row_click.clone()),
                                        cx,
                                    );
                                } else {
                                    cx.notify();
                                }
                            })
                        }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .size(px(24.0))
                                    .rounded(px(6.0))
                                    .flex_none()
                                    .bg(subtle_surface(&colours))
                                    .border_1()
                                    .border_color(colours.hairline)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(colours.meta)
                                    .child(monogram),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .font_weight(if is_sel {
                                                FontWeight::MEDIUM
                                            } else {
                                                FontWeight::NORMAL
                                            })
                                            .text_color(colours.text)
                                            .truncate()
                                            .child(row.title.clone()),
                                    )
                                    .when(
                                        kind == ListSubviewKind::Processes
                                            && !row.target.is_empty()
                                            && row.target.chars().all(|c| c.is_ascii_digit()),
                                        |c| {
                                            c.child(
                                                div()
                                                    .text_size(px(10.5))
                                                    .text_color(colours.meta)
                                                    .child(format!("PID {}", row.target)),
                                            )
                                        },
                                    ),
                            ),
                    )
                    .child(right_control)
                    .into_any_element(),
            );
        }

        let empty_text = if let Some(err) = error {
            err
        } else if loading {
            match kind {
                ListSubviewKind::AppVolume => "Reading audio sessions...".to_string(),
                ListSubviewKind::Processes => "Reading running processes...".to_string(),
                ListSubviewKind::Controls => "Scanning controls in the front window...".to_string(),
            }
        } else if !query.trim().is_empty() {
            format!("No matches for \"{}\"", query.trim())
        } else {
            match kind {
                ListSubviewKind::AppVolume => "No programs are playing audio right now.".to_string(),
                ListSubviewKind::Processes => "No user processes found.".to_string(),
                ListSubviewKind::Controls => {
                    "No pressable controls found in the previous window.".to_string()
                }
            }
        };

        // Optional actions drawer (never renders an empty box).
        let drawer = (actions_open && (actions_loading || !panel_actions.is_empty())).then(|| {
            let items: Vec<AnyElement> = if actions_loading && panel_actions.is_empty() {
                vec![div()
                    .h(px(28.0))
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .text_size(px(11.5))
                    .text_color(colours.meta)
                    .child("Loading actions...")
                    .into_any_element()]
            } else {
                panel_actions
                    .into_iter()
                    .enumerate()
                    .map(|(idx, act)| {
                        let is_sel = idx == action_selected;
                        let is_hov = hovered_action == Some(idx);
                        let danger = act.id.contains("forceQuit");
                        let bg = if is_sel {
                            if danger {
                                colours.danger.opacity(if colours.light { 0.14 } else { 0.20 })
                            } else {
                                active_fill(&colours)
                            }
                        } else if is_hov {
                            colours.hover
                        } else {
                            gpui_kit::transparent_black()
                        };
                        let act_id = act.id.clone();
                        div()
                            .id(("w2-action", idx))
                            .h(px(30.0))
                            .px(px(10.0))
                            .rounded(px(6.0))
                            .bg(bg)
                            .flex()
                            .items_center()
                            .justify_between()
                            .cursor_pointer()
                            .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                                guard("hover wave2 action", || {
                                    if let LauncherMode::ListSubview(s) = &mut view.mode {
                                        if *over {
                                            s.hovered_action = Some(idx);
                                            s.action_selected = idx;
                                        } else if s.hovered_action == Some(idx) {
                                            s.hovered_action = None;
                                        }
                                        cx.notify();
                                    }
                                })
                            }))
                            .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                                guard("click wave2 action", || {
                                    view.list_subview_run_action_owned(act_id.clone(), cx);
                                })
                            }))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(if danger {
                                        colours.danger_text
                                    } else {
                                        colours.text
                                    })
                                    .child(act.title),
                            )
                            .into_any_element()
                    })
                    .collect()
            };

            div()
                .id("w2-actions-backdrop")
                .absolute()
                .inset_0()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _: &MouseDownEvent, _, cx| {
                        guard("close wave2 actions backdrop", || {
                            if let LauncherMode::ListSubview(s) = &mut view.mode {
                                s.actions_open = false;
                            }
                            cx.notify();
                        })
                    }),
                )
                .child(
                    div()
                        .id("w2-actions-drawer")
                        .absolute()
                        .right(px(14.0))
                        .bottom(px(10.0))
                        .w(px(230.0))
                        .p(px(6.0))
                        .rounded(px(10.0))
                        .bg(colours.menu_fill)
                        .border_1()
                        .border_color(colours.menu_edge)
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|_, _: &MouseDownEvent, _, cx| {
                                guard("absorb wave2 drawer click", || cx.stop_propagation())
                            }),
                        )
                        .children(items),
                )
        });

        let vp = viewport.max(120.0);
        let scrollbar = (content_h > vp + 1.0).then(|| {
            let track_h = (vp - 12.0).max(20.0);
            let thumb_h = ((vp / content_h) * track_h).clamp(24.0, track_h);
            let max_scroll = (content_h - vp).max(1.0);
            let thumb_y = 6.0 + (scroll_top / max_scroll) * (track_h - thumb_h);
            div()
                .absolute()
                .right(px(3.0))
                .top(px(thumb_y))
                .w(px(3.5))
                .h(px(thumb_h))
                .rounded(px(2.0))
                .bg(colours.thumb)
        });

        let body = div()
            .id("w2-list-viewport")
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .on_scroll(cx.listener(|view, event: &ScrollEvent, _, cx| {
                guard("scroll wave2 list", || {
                    let delta = f32::from(event.delta.pixel_delta(px(36.0)).y);
                    if let LauncherMode::ListSubview(s) = &mut view.mode {
                        s.scroll_top -= delta;
                        s.clamp_scroll();
                    }
                    cx.notify();
                })
            }))
            .child(if list_els.is_empty() {
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .px(px(24.0))
                    .text_size(px(13.0))
                    .text_color(colours.meta)
                    .child(empty_text)
                    .into_any_element()
            } else {
                div()
                    .w_full()
                    .px(px(LIST_PAD_X))
                    .py(px(LIST_PAD_Y))
                    .mt(px(-scroll_top))
                    .flex()
                    .flex_col()
                    .gap(px(ROW_GAP))
                    .children(list_els)
                    .into_any_element()
            })
            .children(scrollbar)
            .children(drawer);

        // Footer chin.
        let actions_caps = footer::keycaps(&footer::actions_chord(&self.keys.navigation));
        let actions_label = actions_caps.join("+");
        let enter_verb = match kind {
            ListSubviewKind::AppVolume => {
                let muted = rows.get(selected).is_some_and(|r| parse_volume(r).1);
                if muted { "Unmute" } else { "Mute" }
            }
            _ => kind.enter_verb(),
        };
        let left_hint = if !self.status.is_empty() {
            self.status.clone()
        } else {
            match kind {
                ListSubviewKind::AppVolume if !query.is_empty() => {
                    "Ctrl+Left / Right adjusts volume · Enter mutes".to_string()
                }
                ListSubviewKind::AppVolume => "Left / Right adjusts volume · Enter mutes".to_string(),
                ListSubviewKind::Processes => {
                    format!("Enter quits safely · {actions_label} for Force Quit")
                }
                ListSubviewKind::Controls => "Enter presses control in the front window".to_string(),
            }
        };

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
                    .flex_1()
                    .min_w_0()
                    .text_size(px(11.5))
                    .text_color(colours.meta)
                    .truncate()
                    .child(left_hint),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .flex_none()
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
                                    .child(enter_verb),
                            )
                            .children(chord_caps(&["Enter".to_string()], colours, false)),
                    )
                    .when(kind.has_actions(), |row| {
                        row.child(
                            div()
                                .id("w2-actions-btn")
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .cursor_pointer()
                                .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                                    guard("click wave2 actions", || {
                                        view.list_subview_open_actions(cx);
                                    })
                                }))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .text_color(colours.meta)
                                        .child("Actions"),
                                )
                                .children(chord_caps(&actions_caps, colours, false)),
                        )
                    }),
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
