//! Native GPUI Window Switcher (`Summon::Switcher`, `LauncherMode::Switcher`).

use std::sync::Arc;
use std::time::Duration;

use flashrail_core::action::ActionInfo;
use flashrail_core::action_keys::{Modifier, Shortcut};
use flashrail_core::launcher::footer;
use flashrail_core::launcher::keys::KeyInput;
use flashrail_core::launcher::marks::Icon;
use flashrail_core::launcher::rows::Row;
use flashrail_core::navigation::Move;
use gpui_kit::{
    div, img, prelude::*, px, AnyElement, ClickEvent, Context, FontWeight, Hsla, Image,
    ImageFormat, MouseButton, MouseDownEvent, ObjectFit, ScrollEvent, ScrollHandle, SharedString,
    Window,
};

use crate::ui::guard::{guard, polled};
use crate::ui::icons::Held;
use crate::ui::launcher::{chord_caps, LauncherMode, LauncherView, RowColours, CHIN_HEIGHT};

const ROW_HEIGHT: f32 = 44.0;
const ROW_GAP: f32 = 2.0;
const ROW_STRIDE: f32 = ROW_HEIGHT + ROW_GAP;
const LIST_PAD_Y: f32 = 8.0;
const LIST_PAD_X: f32 = 8.0;
const PREVIEW_STRIP_WIDTH: f32 = 280.0;
const PREVIEW_SETTLE_MS: u64 = 90;
const PRIMARY_WINDOW_ACTION: &str = "flashrail.window.focus";

/// Interactive state for the embedded native Window Switcher.
pub struct SwitcherState {
    pub rows: Vec<Row>,
    pub query: String,
    pub selected: usize,
    pub scroll_top: f32,
    pub viewport: f32,
    pub loading: bool,
    pub search_in_flight: bool,
    pub pending_enter: Option<u64>,
    pub error: Option<String>,
    pub search_gen: u64,
    pub preview_gen: u64,
    pub preview_of: String,
    pub preview_title: String,
    pub preview_subtitle: String,
    pub preview_image: Option<Arc<Image>>,
    pub preview_shown: bool,
    pub stale_images: Vec<Arc<Image>>,
    pub hovered_row: Option<usize>,
    pub actions_open: bool,
    pub actions_loading: bool,
    pub actions_gen: u64,
    pub action_selected: usize,
    pub hovered_action: Option<usize>,
    pub panel_actions: Vec<ActionInfo>,
    pub actions_scroll: ScrollHandle,
}

impl Default for SwitcherState {
    fn default() -> Self {
        Self::new()
    }
}

impl SwitcherState {
    pub fn new() -> Self {
        Self {
            rows: Vec::new(),
            query: String::new(),
            selected: 0,
            scroll_top: 0.0,
            viewport: 360.0,
            loading: true,
            search_in_flight: false,
            pending_enter: None,
            error: None,
            search_gen: 0,
            preview_gen: 0,
            preview_of: String::new(),
            preview_title: String::new(),
            preview_subtitle: String::new(),
            preview_image: None,
            preview_shown: false,
            stale_images: Vec::new(),
            hovered_row: None,
            actions_open: false,
            actions_loading: false,
            actions_gen: 0,
            action_selected: 0,
            hovered_action: None,
            panel_actions: Vec::new(),
            actions_scroll: ScrollHandle::new(),
        }
    }

    pub fn selected_row(&self) -> Option<&Row> {
        self.rows.get(self.selected)
    }

    pub fn stash_preview(&mut self) {
        if let Some(img) = self.preview_image.take() {
            self.stale_images.push(img);
        }
    }

    pub fn flush_stale_images(&mut self, window: &mut Window, cx: &mut gpui_kit::App) {
        for image in self.stale_images.drain(..) {
            if let Some(render) = image.clone().get_render_image(window, cx) {
                cx.drop_image(render, Some(window));
            }
            image.remove_asset(cx);
        }
    }

    pub fn drop_preview_state(&mut self) {
        self.preview_gen += 1;
        self.preview_of.clear();
        self.preview_title.clear();
        self.preview_subtitle.clear();
        self.preview_shown = false;
        self.stash_preview();
    }

    pub fn clamp_selection(&mut self) {
        if self.rows.is_empty() {
            self.selected = 0;
            self.scroll_top = 0.0;
        } else {
            self.selected = self.selected.min(self.rows.len() - 1);
            self.keep_selected_in_view();
        }
    }

    pub fn keep_selected_in_view(&mut self) {
        let top = self.selected as f32 * ROW_STRIDE;
        let bottom = top + ROW_HEIGHT;
        let visible = (self.viewport - LIST_PAD_Y * 2.0).max(ROW_HEIGHT);
        if top < self.scroll_top {
            self.scroll_top = top;
        } else if bottom > self.scroll_top + visible {
            self.scroll_top = (bottom - visible).max(0.0);
        }
        let max_scroll = self.max_scroll();
        self.scroll_top = self.scroll_top.clamp(0.0, max_scroll);
    }

    fn max_scroll(&self) -> f32 {
        let content = self.rows.len() as f32 * ROW_STRIDE + LIST_PAD_Y * 2.0;
        (content - self.viewport).max(0.0)
    }

    pub fn visible_range(&self) -> std::ops::Range<usize> {
        if self.rows.is_empty() {
            return 0..0;
        }
        let first = ((self.scroll_top - LIST_PAD_Y).max(0.0) / ROW_STRIDE).floor() as usize;
        let count = ((self.viewport / ROW_STRIDE).ceil() as usize) + 3;
        let start = first.min(self.rows.len());
        let end = (start + count).min(self.rows.len());
        start..end
    }

    pub fn move_selection(&mut self, mv: Move) -> bool {
        if self.rows.is_empty() {
            return false;
        }
        let page = ((self.viewport / ROW_STRIDE).floor() as usize).max(1);
        let next = match mv {
            Move::Next => (self.selected + 1).min(self.rows.len() - 1),
            Move::Previous => self.selected.saturating_sub(1),
            Move::PageDown => (self.selected + page).min(self.rows.len() - 1),
            Move::PageUp => self.selected.saturating_sub(page),
            Move::First => 0,
            Move::Last => self.rows.len() - 1,
            _ => return false,
        };
        if next == self.selected {
            return false;
        }
        self.selected = next;
        self.keep_selected_in_view();
        true
    }
}

pub fn is_minimized_subtitle(subtitle: &str) -> bool {
    let trimmed = subtitle.trim();
    let lower = trimmed.to_ascii_lowercase();
    lower == "minimized"
        || lower.ends_with(", minimized")
        || lower.ends_with(" · minimized")
}

pub fn clean_window_subtitle(subtitle: &str) -> String {
    let trimmed = subtitle.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower == "minimized" {
        return String::new();
    }
    if lower.ends_with(", minimized") {
        let keep = trimmed.len().saturating_sub(", minimized".len());
        return trimmed[..keep].trim_end().to_string();
    }
    if let Some(prefix) = trimmed.strip_suffix(" · Minimized") {
        return prefix.trim_end().to_string();
    }
    if let Some(prefix) = trimmed.strip_suffix(" · minimized") {
        return prefix.trim_end().to_string();
    }
    trimmed.to_string()
}

fn shortcut_matches(shortcut: &Shortcut, input: &KeyInput) -> bool {
    let want_ctrl = shortcut.modifiers.contains(&Modifier::Ctrl);
    let want_alt = shortcut.modifiers.contains(&Modifier::Alt);
    let want_shift = shortcut.modifiers.contains(&Modifier::Shift);
    want_ctrl == input.ctrl
        && want_alt == input.alt
        && want_shift == input.shift
        && input.key.eq_ignore_ascii_case(&shortcut.key)
}

fn subtle_surface(colours: &RowColours) -> Hsla {
    if colours.light {
        gpui_kit::hsla(0.0, 0.0, 0.0, 0.045)
    } else {
        gpui_kit::hsla(0.0, 0.0, 1.0, 0.055)
    }
}

fn hover_surface(colours: &RowColours) -> Hsla {
    if colours.light {
        gpui_kit::hsla(0.0, 0.0, 0.0, 0.06)
    } else {
        gpui_kit::hsla(0.0, 0.0, 1.0, 0.07)
    }
}

fn preview_frame_bg(colours: &RowColours) -> Hsla {
    if colours.light {
        gpui_kit::hsla(0.0, 0.0, 0.0, 0.03)
    } else {
        gpui_kit::hsla(0.0, 0.0, 0.0, 0.28)
    }
}

fn monogram_for(row: &Row) -> SharedString {
    let source = if let Some(prog) = row.program.as_deref().filter(|s| !s.is_empty()) {
        prog
    } else if !row.subtitle.is_empty() {
        row.subtitle.as_str()
    } else {
        row.title.as_str()
    };
    let ch = source
        .chars()
        .find(|c| c.is_alphanumeric())
        .unwrap_or('W')
        .to_ascii_uppercase();
    SharedString::from(ch.to_string())
}

fn caps_for(chord: &str, colours: RowColours, raised: bool) -> AnyElement {
    let keys = footer::keycaps(chord);
    div()
        .flex()
        .items_center()
        .gap(px(3.0))
        .children(chord_caps(&keys, colours, raised))
        .into_any_element()
}

fn shortcut_caps(shortcut: &Shortcut, colours: RowColours, raised: bool) -> AnyElement {
    let mut parts: Vec<String> = shortcut
        .modifiers
        .iter()
        .map(|m| match m {
            Modifier::Ctrl => "Ctrl".to_string(),
            Modifier::Alt => "Alt".to_string(),
            Modifier::Shift => "Shift".to_string(),
        })
        .collect();
    parts.push(shortcut.key.to_ascii_uppercase());
    caps_for(&parts.join("+"), colours, raised)
}

impl LauncherView {
    pub fn open_switcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let LauncherMode::Switcher(state) = &mut self.mode {
            state.drop_preview_state();
            state.flush_stale_images(window, cx);
            state.actions_open = false;
            state.pending_enter = None;
            state.error = None;
            state.query.clear();
            state.selected = 0;
            state.scroll_top = 0.0;
            state.loading = true;
        } else {
            self.leave_current_mode(window, cx);
            self.mode = LauncherMode::Switcher(SwitcherState::new());
        }
        self.status.clear();
        self.undo = None;
        self.undo_selection = None;
        self.clear_not_drawn(cx);
        self.field.update(cx, |field, cx| {
            field.set_value("", window, cx);
            field.set_placeholder("Filter open windows...", window, cx);
            field.focus(window, cx);
        });
        self.settle(cx);
        self.switcher_refresh(cx);
        cx.notify();
    }

    pub(crate) fn switcher_query_changed(&mut self, cx: &mut Context<Self>) {
        let query = self.query(cx);
        if let LauncherMode::Switcher(state) = &mut self.mode {
            if state.query == query {
                return;
            }
            state.query = query;
            state.selected = 0;
            state.scroll_top = 0.0;
            state.actions_open = false;
            state.pending_enter = None;
        } else {
            return;
        }
        self.switcher_refresh(cx);
    }

    pub(crate) fn switcher_refresh(&mut self, cx: &mut Context<Self>) {
        let (query, gen) = match &mut self.mode {
            LauncherMode::Switcher(state) => {
                state.search_gen += 1;
                state.search_in_flight = true;
                state.pending_enter = None;
                state.loading = state.rows.is_empty();
                state.error = None;
                (state.query.clone(), state.search_gen)
            }
            _ => return,
        };
        let answer = self.brain.search_windows(query);
        cx.spawn(async move |view, cx| {
            polled("switcher search windows", async move {
                let result = answer.await;
                let _ = view.update(cx, |view, cx| {
                    let mut enter_row: Option<Row> = None;
                    let should_preview = if let LauncherMode::Switcher(state) = &mut view.mode {
                        if state.search_gen != gen {
                            return;
                        }
                        state.loading = false;
                        state.search_in_flight = false;
                        let run_pending = state.pending_enter == Some(gen);
                        state.pending_enter = None;
                        match result {
                            Ok(rows) => {
                                state.rows = rows;
                                state.error = None;
                                state.clamp_selection();
                                if run_pending {
                                    enter_row = state.selected_row().cloned();
                                }
                                enter_row.is_none()
                            }
                            Err(err) => {
                                state.rows.clear();
                                state.error = Some(err);
                                state.stash_preview();
                                state.preview_of.clear();
                                state.preview_title.clear();
                                state.preview_subtitle.clear();
                                false
                            }
                        }
                    } else {
                        false
                    };
                    if let Some(row) = enter_row {
                        view.switcher_run_action(
                            PRIMARY_WINDOW_ACTION.to_string(),
                            row,
                            true,
                            cx,
                        );
                    } else if should_preview {
                        view.switcher_schedule_preview(cx);
                    }
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    pub(crate) fn switcher_schedule_preview(&mut self, cx: &mut Context<Self>) {
        let (wanted, title, subtitle, gen) = match &mut self.mode {
            LauncherMode::Switcher(state) => {
                state.preview_gen += 1;
                let gen = state.preview_gen;
                let Some(row) = state.selected_row().cloned() else {
                    state.preview_of.clear();
                    state.preview_title.clear();
                    state.preview_subtitle.clear();
                    state.stash_preview();
                    return;
                };
                let target = row.target.clone();
                if target.is_empty() {
                    state.preview_of.clear();
                    state.preview_title.clear();
                    state.preview_subtitle.clear();
                    state.stash_preview();
                    return;
                }
                if is_minimized_subtitle(&row.subtitle) {
                    state.preview_of = target;
                    state.preview_title = row.title.clone();
                    state.preview_subtitle = clean_window_subtitle(&row.subtitle);
                    state.stash_preview();
                    return;
                }
                if target == state.preview_of && state.preview_image.is_some() {
                    return;
                }
                (
                    target,
                    row.title,
                    clean_window_subtitle(&row.subtitle),
                    gen,
                )
            }
            _ => return,
        };
        let brain = self.brain.clone();
        cx.spawn(async move |view, cx| {
            polled("switcher preview settle", async move {
                cx.background_executor()
                    .timer(Duration::from_millis(PREVIEW_SETTLE_MS))
                    .await;
                let still_wanted = view
                    .update(cx, |view, _| match &mut view.mode {
                        LauncherMode::Switcher(state) if state.preview_gen == gen => true,
                        _ => false,
                    })
                    .unwrap_or(false);
                if !still_wanted {
                    return;
                }
                let result = brain.window_preview_raw(wanted.clone()).await;
                let _ = view.update(cx, |view, cx| {
                    if let LauncherMode::Switcher(state) = &mut view.mode {
                        if state.preview_gen != gen {
                            return;
                        }
                        state.stash_preview();
                        state.preview_of = wanted;
                        state.preview_title = title;
                        state.preview_subtitle = subtitle;
                        if let Ok(Some(bytes)) = result {
                            if !bytes.is_empty() {
                                state.preview_image =
                                    Some(Arc::new(Image::from_bytes(ImageFormat::Png, bytes)));
                                state.preview_shown = true;
                            }
                        }
                        cx.notify();
                    }
                });
            })
            .await
        })
        .detach();
    }

    pub(crate) fn switcher_leave(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let LauncherMode::Switcher(state) = &mut self.mode {
            state.pending_enter = None;
            state.drop_preview_state();
            state.flush_stale_images(window, cx);
        }
        self.brain.forget_window_previews();
    }

    pub(crate) fn switcher_toggle_actions(&mut self, cx: &mut Context<Self>) {
        let (row, gen) = match &mut self.mode {
            LauncherMode::Switcher(state) => {
                state.pending_enter = None;
                if state.actions_open {
                    state.actions_open = false;
                    state.actions_loading = false;
                    state.hovered_action = None;
                    cx.notify();
                    return;
                }
                let Some(row) = state.selected_row().cloned() else {
                    return;
                };
                state.actions_open = true;
                state.actions_loading = true;
                state.actions_gen += 1;
                state.action_selected = 0;
                state.hovered_action = None;
                state.panel_actions.clear();
                (row, state.actions_gen)
            }
            _ => return,
        };
        cx.notify();
        let answer = self.brain.actions(row);
        cx.spawn(async move |view, cx| {
            polled("switcher actions", async move {
                let res = answer.await;
                let _ = view.update(cx, |view, cx| {
                    if let LauncherMode::Switcher(state) = &mut view.mode {
                        if state.actions_gen != gen {
                            return;
                        }
                        state.actions_loading = false;
                        match res {
                            Ok(actions) => {
                                state.panel_actions = actions;
                                state.action_selected = 0;
                            }
                            Err(err) => {
                                state.actions_open = false;
                                view.status = err;
                            }
                        }
                        cx.notify();
                    }
                });
            })
            .await
        })
        .detach();
    }

    fn switcher_run_action(
        &mut self,
        action_id: String,
        row: Row,
        close_after: bool,
        cx: &mut Context<Self>,
    ) {
        if let LauncherMode::Switcher(state) = &mut self.mode {
            state.actions_open = false;
            state.hovered_action = None;
            state.pending_enter = None;
        }
        let answer = self.brain.run_action(action_id, row);
        cx.spawn(async move |view, cx| {
            polled("switcher run action", async move {
                let res = answer.await;
                let _ = view.update(cx, |view, cx| {
                    match res {
                        Ok((msg, _)) => {
                            if close_after {
                                view.brain.forget_window_previews();
                                view.hide_launcher();
                            } else {
                                if !msg.is_empty() {
                                    view.status = msg;
                                }
                                view.switcher_refresh(cx);
                            }
                        }
                        Err(err) => {
                            view.status = err;
                        }
                    }
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    pub(crate) fn switcher_key(
        &mut self,
        input: &KeyInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let actions_open = matches!(&self.mode, LauncherMode::Switcher(s) if s.actions_open);
        if actions_open {
            return self.switcher_actions_key(input, window, cx);
        }

        if input.ctrl
            && !input.alt
            && !input.shift
            && !input.meta
            && input.key.eq_ignore_ascii_case("z")
            && self.selection(cx).is_empty()
            && self.take_back(cx)
        {
            return true;
        }

        let is_actions_chord = self.keys.navigation.get(&input.chord) == Some(&Move::Actions)
            || (input.ctrl && !input.alt && !input.shift && input.key.eq_ignore_ascii_case("k"));
        if is_actions_chord {
            self.switcher_toggle_actions(cx);
            return true;
        }

        let query_empty = matches!(&self.mode, LauncherMode::Switcher(s) if s.query.is_empty());

        match input.key.as_str() {
            "Escape" => {
                self.switcher_leave(window, cx);
                self.hide_launcher();
                true
            }
            "Enter" => {
                let pending = match &mut self.mode {
                    LauncherMode::Switcher(state) if state.search_in_flight => {
                        state.pending_enter = Some(state.search_gen);
                        true
                    }
                    _ => false,
                };
                if pending {
                    return true;
                }
                let row = match &self.mode {
                    LauncherMode::Switcher(state) => state.selected_row().cloned(),
                    _ => None,
                };
                if let Some(row) = row {
                    self.switcher_run_action(PRIMARY_WINDOW_ACTION.to_string(), row, true, cx);
                }
                true
            }
            "ArrowDown" => self.switcher_move(Move::Next, cx),
            "ArrowUp" => self.switcher_move(Move::Previous, cx),
            "PageDown" => self.switcher_move(Move::PageDown, cx),
            "PageUp" => self.switcher_move(Move::PageUp, cx),
            "Home" if query_empty => self.switcher_move(Move::First, cx),
            "End" if query_empty => self.switcher_move(Move::Last, cx),
            _ => {
                if let Some(&mv) = self.keys.navigation.get(&input.chord) {
                    if matches!(
                        mv,
                        Move::Next
                            | Move::Previous
                            | Move::PageDown
                            | Move::PageUp
                            | Move::First
                            | Move::Last
                    ) {
                        if matches!(mv, Move::First | Move::Last) && !query_empty {
                            return false;
                        }
                        return self.switcher_move(mv, cx);
                    }
                }
                false
            }
        }
    }

    fn switcher_move(&mut self, mv: Move, cx: &mut Context<Self>) -> bool {
        let moved = match &mut self.mode {
            LauncherMode::Switcher(state) => {
                state.pending_enter = None;
                state.move_selection(mv)
            }
            _ => false,
        };
        if moved {
            self.switcher_schedule_preview(cx);
            cx.notify();
        }
        true
    }

    fn switcher_actions_key(
        &mut self,
        input: &KeyInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let nav = self.keys.navigation.get(&input.chord).copied();
        if nav == Some(Move::Actions)
            || (input.ctrl && !input.alt && !input.shift && input.key.eq_ignore_ascii_case("k"))
        {
            self.switcher_toggle_actions(cx);
            return true;
        }
        if input.key == "Escape" {
            if let LauncherMode::Switcher(state) = &mut self.mode {
                state.actions_open = false;
                state.hovered_action = None;
            }
            cx.notify();
            return true;
        }
        if input.key == "ArrowDown" || nav == Some(Move::Next) {
            if let LauncherMode::Switcher(state) = &mut self.mode {
                if !state.panel_actions.is_empty() {
                    state.action_selected =
                        (state.action_selected + 1).min(state.panel_actions.len() - 1);
                }
            }
            cx.notify();
            return true;
        }
        if input.key == "ArrowUp" || nav == Some(Move::Previous) {
            if let LauncherMode::Switcher(state) = &mut self.mode {
                state.action_selected = state.action_selected.saturating_sub(1);
            }
            cx.notify();
            return true;
        }
        if input.key == "Home" || nav == Some(Move::First) {
            if let LauncherMode::Switcher(state) = &mut self.mode {
                state.action_selected = 0;
            }
            cx.notify();
            return true;
        }
        if input.key == "End" || nav == Some(Move::Last) {
            if let LauncherMode::Switcher(state) = &mut self.mode {
                state.action_selected = state.panel_actions.len().saturating_sub(1);
            }
            cx.notify();
            return true;
        }
        if input.key == "Enter" {
            let picked = match &self.mode {
                LauncherMode::Switcher(state) => state
                    .panel_actions
                    .get(state.action_selected)
                    .cloned()
                    .zip(state.selected_row().cloned()),
                _ => None,
            };
            if let Some((action, row)) = picked {
                if let Some(flow) = flashrail_core::launcher::panel::inline_flow(&action.id) {
                    self.open_panel_flow(
                        flow,
                        row,
                        crate::ui::wave4c::ReturnTarget::Switcher,
                        window,
                        cx,
                    );
                    return true;
                }
                let close_after = action.id == PRIMARY_WINDOW_ACTION;
                self.switcher_run_action(action.id, row, close_after, cx);
            }
            return true;
        }
        let shortcut_hit = match &self.mode {
            LauncherMode::Switcher(state) => state
                .panel_actions
                .iter()
                .find(|a| {
                    a.shortcut
                        .as_ref()
                        .is_some_and(|sc| shortcut_matches(sc, input))
                })
                .cloned()
                .zip(state.selected_row().cloned()),
            _ => None,
        };
        if let Some((action, row)) = shortcut_hit {
            if let Some(flow) = flashrail_core::launcher::panel::inline_flow(&action.id) {
                self.open_panel_flow(
                    flow,
                    row,
                    crate::ui::wave4c::ReturnTarget::Switcher,
                    window,
                    cx,
                );
                return true;
            }
            let close_after = action.id == PRIMARY_WINDOW_ACTION;
            self.switcher_run_action(action.id, row, close_after, cx);
            return true;
        }
        true
    }

    pub(crate) fn render_switcher_header_right(
        &self,
        colours: &RowColours,
        _cx: &mut Context<Self>,
    ) -> AnyElement {
        let count = match &self.mode {
            LauncherMode::Switcher(state) => state.rows.len(),
            _ => 0,
        };
        let label = if count == 1 {
            "1 open".to_string()
        } else {
            format!("{count} open")
        };
        div()
            .flex_none()
            .h(px(22.0))
            .px(px(8.0))
            .rounded(px(6.0))
            .bg(subtle_surface(colours))
            .border_1()
            .border_color(colours.hairline)
            .flex()
            .items_center()
            .text_size(px(11.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(colours.meta)
            .child(label)
            .into_any_element()
    }

    pub(crate) fn render_switcher_chin(
        &self,
        colours: &RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .flex_none()
            .h(px(CHIN_HEIGHT))
            .w_full()
            .px(px(14.0))
            .border_t_1()
            .border_color(colours.hairline)
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(colours.meta)
                    .truncate()
                    .child(if self.status.is_empty() {
                        "Window Switcher".to_string()
                    } else {
                        self.status.clone()
                    }),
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
                            .gap(px(5.0))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(colours.meta)
                                    .child("Switch"),
                            )
                            .child(caps_for("Enter", *colours, false)),
                    )
                    .child(
                        div()
                            .id("sw-actions-btn")
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .cursor_pointer()
                            .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                                guard("toggle switcher actions", || {
                                    view.switcher_toggle_actions(cx);
                                })
                            }))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(colours.meta)
                                    .child("Actions"),
                            )
                            .child(caps_for(
                                &footer::actions_chord(&self.keys.navigation),
                                *colours,
                                false,
                            )),
                    ),
            )
            .into_any_element()
    }

    pub(crate) fn render_switcher(
        &mut self,
        viewport: f32,
        colours: &RowColours,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let list_h = viewport.max(120.0);
        let (
            range,
            rows_slice,
            selected,
            hovered,
            scroll_top,
            total_rows,
            loading,
            error,
            preview_of,
            preview_title,
            preview_subtitle,
            preview_image,
            preview_shown,
            selected_row,
            actions_open,
            actions_loading,
            panel_actions,
            action_selected,
            hovered_action,
            actions_scroll,
        ) = match &mut self.mode {
            LauncherMode::Switcher(state) => {
                state.flush_stale_images(window, cx);
                state.viewport = list_h;
                let range = state.visible_range();
                let slice: Vec<(usize, Row)> = range
                    .clone()
                    .map(|i| (i, state.rows[i].clone()))
                    .collect();
                (
                    range,
                    slice,
                    state.selected,
                    state.hovered_row,
                    state.scroll_top,
                    state.rows.len(),
                    state.loading,
                    state.error.clone(),
                    state.preview_of.clone(),
                    state.preview_title.clone(),
                    state.preview_subtitle.clone(),
                    state.preview_image.clone(),
                    state.preview_shown,
                    state.selected_row().cloned(),
                    state.actions_open,
                    state.actions_loading,
                    state.panel_actions.clone(),
                    state.action_selected,
                    state.hovered_action,
                    state.actions_scroll.clone(),
                )
            }
            _ => return div().into_any_element(),
        };

        let top_spacer = range.start as f32 * ROW_STRIDE;
        let bottom_spacer = total_rows.saturating_sub(range.end) as f32 * ROW_STRIDE;
        let icon_pixels = (24.0 * f32::from(window.scale_factor())).round().max(16.0) as u32;
        let mut row_els: Vec<AnyElement> = Vec::with_capacity(rows_slice.len());

        for (idx, row) in rows_slice {
            let is_sel = idx == selected;
            let is_hov = hovered == Some(idx);
            let bg = if is_sel {
                colours.selected
            } else if is_hov {
                hover_surface(colours)
            } else {
                gpui_kit::hsla(0.0, 0.0, 0.0, 0.0)
            };
            let border = if is_sel {
                colours.catch
            } else {
                gpui_kit::hsla(0.0, 0.0, 0.0, 0.0)
            };
            let icon_img = match &row.icon {
                Icon::File { path, .. } => {
                    if matches!(self.icons.held(path), Held::Unknown) {
                        self.first_ask(path, cx);
                    }
                    let renderer = cx.svg_renderer();
                    match self.icons.at(path, icon_pixels, &renderer) {
                        Held::Answered(Some(image)) => Some(image),
                        _ => None,
                    }
                }
                _ => None,
            };
            let monogram = monogram_for(&row);
            let is_minimized = is_minimized_subtitle(&row.subtitle);
            let display_subtitle = clean_window_subtitle(&row.subtitle);
            let row_click = row.clone();

            row_els.push(
                div()
                    .id(("sw-row", idx))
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
                        guard("hover switcher row", || {
                            if let LauncherMode::Switcher(s) = &mut view.mode {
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
                            guard("click switcher row", || {
                                let changed = if let LauncherMode::Switcher(s) = &mut view.mode {
                                    let prev = s.selected;
                                    s.selected = idx;
                                    s.pending_enter = None;
                                    prev != idx
                                } else {
                                    false
                                };
                                if event.click_count >= 2 {
                                    view.switcher_run_action(
                                        PRIMARY_WINDOW_ACTION.to_string(),
                                        row_click.clone(),
                                        true,
                                        cx,
                                    );
                                } else {
                                    if changed {
                                        view.switcher_schedule_preview(cx);
                                    }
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
                            .child(if let Some(icon) = icon_img {
                                img(icon)
                                    .size(px(24.0))
                                    .rounded(px(5.0))
                                    .flex_none()
                                    .into_any_element()
                            } else {
                                div()
                                    .size(px(24.0))
                                    .rounded(px(6.0))
                                    .flex_none()
                                    .bg(subtle_surface(colours))
                                    .border_1()
                                    .border_color(colours.hairline)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(colours.meta)
                                    .child(monogram)
                                    .into_any_element()
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .line_height(px(16.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(colours.text)
                                            .truncate()
                                            .child(row.title.clone()),
                                    )
                                    .when(!display_subtitle.is_empty(), |col| {
                                        col.child(
                                            div()
                                                .text_size(px(11.5))
                                                .line_height(px(14.5))
                                                .text_color(colours.meta)
                                                .truncate()
                                                .child(display_subtitle),
                                        )
                                    }),
                            ),
                    )
                    .when(is_minimized, |el| {
                        el.child(
                            div()
                                .flex_none()
                                .h(px(18.0))
                                .px(px(6.0))
                                .rounded(px(4.0))
                                .bg(subtle_surface(colours))
                                .border_1()
                                .border_color(colours.hairline)
                                .flex()
                                .items_center()
                                .text_size(px(10.0))
                                .text_color(colours.meta)
                                .child("Minimized"),
                        )
                    })
                    .into_any_element(),
            );
        }

        let list_body: AnyElement = if loading && total_rows == 0 {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.5))
                .text_color(colours.meta)
                .child("Reading open windows...")
                .into_any_element()
        } else if let Some(err) = error {
            div()
                .flex_1()
                .px(px(20.0))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.5))
                .text_color(colours.danger_text)
                .child(err)
                .into_any_element()
        } else if total_rows == 0 {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(4.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(colours.text)
                        .child("No matching open windows"),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(colours.meta)
                        .child("Try a different title or program name."),
                )
                .into_any_element()
        } else {
            div()
                .id("switcher-list")
                .flex_1()
                .min_w_0()
                .h(px(list_h))
                .overflow_hidden()
                .on_scroll(cx.listener(|view, event: &ScrollEvent, _, cx| {
                    guard("scroll switcher list", || {
                        if let LauncherMode::Switcher(s) = &mut view.mode {
                            let dy = match event.delta {
                                gpui_kit::ScrollDelta::Lines(p) => -p.y * ROW_STRIDE * 1.5,
                                gpui_kit::ScrollDelta::Pixels(p) => -f32::from(p.y),
                            };
                            s.scroll_top = (s.scroll_top + dy).clamp(0.0, s.max_scroll());
                            cx.notify();
                        }
                    })
                }))
                .child(
                    div()
                        .w_full()
                        .px(px(LIST_PAD_X))
                        .py(px(LIST_PAD_Y))
                        .mt(px(-scroll_top))
                        .flex()
                        .flex_col()
                        .gap(px(ROW_GAP))
                        .when(top_spacer > 0.0, |c| c.child(div().h(px(top_spacer))))
                        .children(row_els)
                        .when(bottom_spacer > 0.0, |c| c.child(div().h(px(bottom_spacer)))),
                )
                .into_any_element()
        };

        let preview_pane = if preview_shown {
            let sel_minimized = selected_row
                .as_ref()
                .is_some_and(|r| is_minimized_subtitle(&r.subtitle));
            let matches_selection = selected_row
                .as_ref()
                .is_some_and(|r| !r.target.is_empty() && r.target == preview_of);

            let (frame_body, caption): (AnyElement, Option<(String, String)>) = if sel_minimized {
                let cap = selected_row
                    .as_ref()
                    .map(|r| (r.title.clone(), clean_window_subtitle(&r.subtitle)));
                (
                    div()
                        .px(px(14.0))
                        .text_center()
                        .text_size(px(11.5))
                        .line_height(px(16.0))
                        .text_color(colours.meta)
                        .child("Window is minimized. Press Enter to restore.")
                        .into_any_element(),
                    cap,
                )
            } else if matches_selection {
                let cap = Some((preview_title, preview_subtitle));
                let body = if let Some(picture) = preview_image {
                    img(picture)
                        .rounded(px(5.0))
                        .max_w(px(PREVIEW_STRIP_WIDTH - 36.0))
                        .max_h(px(152.0))
                        .object_fit(ObjectFit::Contain)
                        .into_any_element()
                } else {
                    div()
                        .text_size(px(11.5))
                        .text_color(colours.meta)
                        .child("Preview unavailable")
                        .into_any_element()
                };
                (body, cap)
            } else {
                let cap = selected_row
                    .as_ref()
                    .map(|r| (r.title.clone(), clean_window_subtitle(&r.subtitle)));
                (
                    div()
                        .text_size(px(11.5))
                        .text_color(colours.meta)
                        .child("Loading preview...")
                        .into_any_element(),
                    cap,
                )
            };

            Some(
                div()
                    .flex_none()
                    .w(px(PREVIEW_STRIP_WIDTH))
                    .h(px(list_h))
                    .border_l_1()
                    .border_color(colours.hairline)
                    .p(px(12.0))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .w_full()
                            .h(px(164.0))
                            .rounded(px(8.0))
                            .bg(preview_frame_bg(colours))
                            .border_1()
                            .border_color(colours.hairline)
                            .overflow_hidden()
                            .flex()
                            .items_center()
                            .justify_center()
                            .p(px(6.0))
                            .child(frame_body),
                    )
                    .when_some(caption, |col, (title, subtitle)| {
                        col.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .min_w_0()
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .line_height(px(16.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(colours.text)
                                        .truncate()
                                        .child(title),
                                )
                                .when(!subtitle.is_empty(), |sub| {
                                    sub.child(
                                        div()
                                            .text_size(px(11.0))
                                            .line_height(px(14.5))
                                            .text_color(colours.meta)
                                            .truncate()
                                            .child(subtitle),
                                    )
                                }),
                        )
                    }),
            )
        } else {
            None
        };

        let actions_drawer = if actions_open {
            let mut items: Vec<AnyElement> = Vec::new();
            if actions_loading {
                items.push(
                    div()
                        .px(px(10.0))
                        .py(px(8.0))
                        .text_size(px(12.0))
                        .text_color(colours.meta)
                        .child("Loading actions...")
                        .into_any_element(),
                );
            } else {
                for (i, action) in panel_actions.iter().enumerate() {
                    let is_sel = i == action_selected;
                    let is_hov = hovered_action == Some(i);
                    let bg = if is_sel {
                        colours.selected
                    } else if is_hov {
                        hover_surface(colours)
                    } else {
                        gpui_kit::hsla(0.0, 0.0, 0.0, 0.0)
                    };
                    let act_id = action.id.clone();
                    let close_after = act_id == PRIMARY_WINDOW_ACTION;
                    let title_color = if action.destructive {
                        colours.danger_text
                    } else {
                        colours.text
                    };
                    items.push(
                        div()
                            .id(("sw-act", i))
                            .h(px(32.0))
                            .flex_none()
                            .px(px(10.0))
                            .rounded(px(6.0))
                            .bg(bg)
                            .flex()
                            .items_center()
                            .justify_between()
                            .cursor_pointer()
                            .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                                guard("hover switcher action", || {
                                    if let LauncherMode::Switcher(s) = &mut view.mode {
                                        if *over {
                                            s.hovered_action = Some(i);
                                        } else if s.hovered_action == Some(i) {
                                            s.hovered_action = None;
                                        }
                                        cx.notify();
                                    }
                                })
                            }))
                            .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                                guard("click switcher action", || {
                                    let row = match &view.mode {
                                        LauncherMode::Switcher(s) => s.selected_row().cloned(),
                                        _ => None,
                                    };
                                    if let Some(row) = row {
                                        if let Some(flow) =
                                            flashrail_core::launcher::panel::inline_flow(&act_id)
                                        {
                                            view.open_panel_flow(
                                                flow,
                                                row,
                                                crate::ui::wave4c::ReturnTarget::Switcher,
                                                window,
                                                cx,
                                            );
                                            return;
                                        }
                                        view.switcher_run_action(
                                            act_id.clone(),
                                            row,
                                            close_after,
                                            cx,
                                        );
                                    }
                                })
                            }))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(title_color)
                                    .child(action.title.clone()),
                            )
                            .when_some(action.shortcut.clone(), |el, chord| {
                                el.child(shortcut_caps(&chord, *colours, true))
                            })
                            .into_any_element(),
                    );
                }
            }

            let drawer_max_h = (list_h - 16.0).clamp(120.0, 280.0);
            Some(
                div()
                    .id("sw-actions-drawer")
                    .occlude()
                    .absolute()
                    .right(px(12.0))
                    .bottom(px(8.0))
                    .w(px(236.0))
                    .max_h(px(drawer_max_h))
                    .overflow_y_scroll()
                    .track_scroll(&actions_scroll)
                    .p(px(6.0))
                    .rounded(px(10.0))
                    .bg(colours.menu_fill)
                    .border_1()
                    .border_color(colours.menu_edge)
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .on_mouse_down_out(cx.listener(|view, _: &MouseDownEvent, _, cx| {
                        guard("close switcher actions on outside click", || {
                            if let LauncherMode::Switcher(s) = &mut view.mode {
                                if s.actions_open {
                                    s.actions_open = false;
                                    s.hovered_action = None;
                                    cx.notify();
                                }
                            }
                        })
                    }))
                    .children(items),
            )
        } else {
            None
        };

        div()
            .relative()
            .w_full()
            .h(px(list_h))
            .flex()
            .flex_row()
            .child(list_body)
            .children(preview_pane)
            .children(actions_drawer)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_row(id: &str, title: &str, subtitle: &str) -> Row {
        Row {
            id: format!("window:{id}"),
            mode: "window".to_string(),
            target: id.to_string(),
            title: title.to_string(),
            subtitle: subtitle.to_string(),
            program: Some(subtitle.to_string()),
            ..Default::default()
        }
    }

    #[test]
    fn switcher_selection_clamps_and_scrolls_cleanly() {
        let mut s = SwitcherState::new();
        s.viewport = 160.0;
        s.rows = (0..12)
            .map(|i| sample_row(&i.to_string(), &format!("Window {i}"), "App"))
            .collect();
        assert!(s.move_selection(Move::Last));
        assert_eq!(s.selected, 11);
        assert!(s.scroll_top > 0.0);
        assert!(s.move_selection(Move::First));
        assert_eq!(s.selected, 0);
        assert_eq!(s.scroll_top, 0.0);
    }

    #[test]
    fn drop_preview_state_resets_sticky_strip_and_bumps_generation() {
        let mut s = SwitcherState::new();
        s.preview_shown = true;
        s.preview_of = "101".into();
        let before = s.preview_gen;
        s.drop_preview_state();
        assert!(!s.preview_shown);
        assert!(s.preview_of.is_empty());
        assert_eq!(s.preview_gen, before + 1);
    }

    #[test]
    fn minimized_detection_matches_exact_suffixes_and_strips_duplication() {
        assert!(is_minimized_subtitle("Code, minimized"));
        assert!(is_minimized_subtitle("Notepad · Minimized"));
        assert!(is_minimized_subtitle("Minimized"));
        assert!(!is_minimized_subtitle("minimized-notes.txt"));
        assert_eq!(clean_window_subtitle("Code, minimized"), "Code");
        assert_eq!(clean_window_subtitle("Notepad · Minimized"), "Notepad");
        assert_eq!(clean_window_subtitle("Minimized"), "");
    }
}
