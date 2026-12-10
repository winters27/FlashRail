//! Native GPUI First-Run Welcome (`Summon::Welcome`, `LauncherMode::Welcome`)
//! and Keyboard Reference Sheet (`KeyAction::KeySheet`, `LauncherMode::KeySheet`).

use flashrail_core::keysheet::{KeySection, OPENING};
use flashrail_core::launcher::footer;
use flashrail_core::launcher::keys::KeyInput;
use flashrail_core::navigation::Move;
use flashrail_core::welcome::{Does, Welcome};
use gpui_kit::{
    div, hsla, point, prelude::*, px, AnyElement, ClickEvent, Context, FontWeight, Hsla,
    MouseButton, MouseDownEvent, ScrollHandle, Window,
};

use crate::ui::guard::{guard, polled};
use crate::ui::launcher::{chord_caps, LauncherMode, LauncherView, RowColours, CHIN_HEIGHT};

const KEYSHEET_STEP_PX: f32 = 48.0;
const KEYSHEET_PAGE_PX: f32 = 220.0;

fn caps_for(chord: &str, colours: RowColours, raised: bool) -> AnyElement {
    let keys = footer::keycaps(chord);
    div()
        .flex()
        .items_center()
        .gap(px(3.0))
        .children(chord_caps(&keys, colours, raised))
        .into_any_element()
}

/// Interactive state for the embedded First-Run Welcome screen.
pub struct WelcomeState {
    pub welcome: Option<Welcome>,
    pub loading: bool,
    pub selected: usize,
    pub hovered: Option<usize>,
    pub scroll: ScrollHandle,
    pub load_gen: u64,
}

impl Default for WelcomeState {
    fn default() -> Self {
        Self::new()
    }
}

impl WelcomeState {
    pub fn new() -> Self {
        Self {
            welcome: None,
            loading: true,
            selected: 0,
            hovered: None,
            scroll: ScrollHandle::new(),
            load_gen: 0,
        }
    }

    pub fn step_count(&self) -> usize {
        self.welcome.as_ref().map_or(0, |w| w.steps.len())
    }

    pub fn move_selection(&mut self, mv: Move) -> bool {
        let len = self.step_count();
        if len == 0 {
            return false;
        }
        let next = match mv {
            Move::Next | Move::PageDown => (self.selected + 1).min(len - 1),
            Move::Previous | Move::PageUp => self.selected.saturating_sub(1),
            Move::First => 0,
            Move::Last => len - 1,
            _ => return false,
        };
        if next == self.selected {
            return false;
        }
        self.selected = next;
        true
    }
}

/// Interactive state for the embedded live Keyboard Reference Sheet.
pub struct KeySheetState {
    pub sections: Vec<KeySection>,
    pub loading: bool,
    pub error: Option<String>,
    pub scroll: ScrollHandle,
    pub return_to_welcome: Option<(Option<Welcome>, usize)>,
    pub load_gen: u64,
}

impl KeySheetState {
    pub fn new(return_to_welcome: Option<(Option<Welcome>, usize)>) -> Self {
        Self {
            sections: Vec::new(),
            loading: true,
            error: None,
            scroll: ScrollHandle::new(),
            return_to_welcome,
            load_gen: 0,
        }
    }
}

fn hover_surface(colours: &RowColours) -> Hsla {
    if colours.light {
        hsla(0.0, 0.0, 0.0, 0.05)
    } else {
        hsla(0.0, 0.0, 1.0, 0.06)
    }
}

fn card_surface(colours: &RowColours) -> Hsla {
    if colours.light {
        hsla(0.0, 0.0, 0.0, 0.035)
    } else {
        hsla(0.0, 0.0, 1.0, 0.035)
    }
}

fn danger_badge_surface(colours: &RowColours) -> Hsla {
    if colours.light {
        hsla(0.0, 0.72, 0.50, 0.10)
    } else {
        hsla(0.0, 0.72, 0.55, 0.14)
    }
}

fn danger_badge_border(colours: &RowColours) -> Hsla {
    if colours.light {
        hsla(0.0, 0.72, 0.45, 0.28)
    } else {
        hsla(0.0, 0.72, 0.58, 0.28)
    }
}

impl LauncherView {
    pub fn open_welcome(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_current_mode(window, cx);
        let mut state = WelcomeState::new();
        state.load_gen = 1;
        let gen = state.load_gen;
        self.mode = LauncherMode::Welcome(state);
        self.status.clear();
        self.clear_not_drawn(cx);
        self.settle(cx);
        let win_handle = window.window_handle();
        let answer = self.brain.welcome(false);
        cx.spawn(async move |view, cx| {
            polled("welcome load", async move {
                let res = answer.await;
                let drop_to_root = view
                    .update(cx, |view, cx| {
                        let drop = if let LauncherMode::Welcome(s) = &mut view.mode {
                            if s.load_gen != gen {
                                return false;
                            }
                            s.loading = false;
                            match res {
                                Ok(Some(welcome)) => {
                                    s.welcome = Some(welcome);
                                    s.selected = 0;
                                    false
                                }
                                Ok(None) | Err(_) => true,
                            }
                        } else {
                            false
                        };
                        cx.notify();
                        drop
                    })
                    .unwrap_or(false);
                if drop_to_root {
                    let _ = win_handle.update(cx, |_, window, cx| {
                        let _ = view.update(cx, |view, cx| view.exit_subview_to_root(window, cx));
                    });
                }
            })
            .await
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn welcome_refresh(&mut self, cx: &mut Context<Self>) {
        let gen = match &mut self.mode {
            LauncherMode::Welcome(s) => {
                s.load_gen += 1;
                s.load_gen
            }
            _ => return,
        };
        let answer = self.brain.welcome(true);
        cx.spawn(async move |view, cx| {
            polled("welcome refresh", async move {
                let res = answer.await;
                let _ = view.update(cx, |view, cx| {
                    if let LauncherMode::Welcome(s) = &mut view.mode {
                        if s.load_gen != gen {
                            return;
                        }
                        s.loading = false;
                        if let Ok(Some(welcome)) = res {
                            let max_idx = welcome.steps.len().saturating_sub(1);
                            s.selected = s.selected.min(max_idx);
                            s.welcome = Some(welcome);
                        }
                        cx.notify();
                    }
                });
            })
            .await
        })
        .detach();
    }

    pub fn open_key_sheet(
        &mut self,
        return_to_welcome: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let saved_welcome = if return_to_welcome {
            match &self.mode {
                LauncherMode::Welcome(s) => Some((s.welcome.clone(), s.selected)),
                _ => Some((None, 0)),
            }
        } else {
            self.leave_current_mode(window, cx);
            None
        };
        let mut state = KeySheetState::new(saved_welcome);
        state.load_gen = 1;
        let gen = state.load_gen;
        self.mode = LauncherMode::KeySheet(state);
        self.status.clear();
        self.clear_not_drawn(cx);
        self.settle(cx);
        let answer = self.brain.key_sheet();
        cx.spawn(async move |view, cx| {
            polled("key sheet load", async move {
                let res = answer.await;
                let _ = view.update(cx, |view, cx| {
                    if let LauncherMode::KeySheet(s) = &mut view.mode {
                        if s.load_gen != gen {
                            return;
                        }
                        s.loading = false;
                        match res {
                            Ok(sections) => {
                                s.sections = sections;
                                s.error = None;
                            }
                            Err(err) => {
                                s.error = Some(err);
                            }
                        }
                        cx.notify();
                    }
                });
            })
            .await
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn key_sheet_return_to_welcome(&mut self, cx: &mut Context<Self>) -> bool {
        let saved = match &mut self.mode {
            LauncherMode::KeySheet(s) => s.return_to_welcome.take(),
            _ => None,
        };
        let Some((welcome, selected)) = saved else {
            return false;
        };
        let mut state = WelcomeState::new();
        state.loading = welcome.is_none();
        state.welcome = welcome;
        state.selected = selected;
        state.load_gen = 1;
        self.mode = LauncherMode::Welcome(state);
        self.welcome_refresh(cx);
        cx.notify();
        true
    }

    fn run_welcome_step(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let does = match &self.mode {
            LauncherMode::Welcome(s) => s
                .welcome
                .as_ref()
                .and_then(|w| w.steps.get(index))
                .map(|step| step.does),
            _ => None,
        };
        let Some(does) = does else {
            return;
        };
        match does {
            Does::ChooseKey => self.brain.open_settings(Some("general".to_string())),
            Does::ChooseFolders => self.brain.open_settings(Some("files".to_string())),
            Does::ShowKeys => self.open_key_sheet(true, window, cx),
            Does::Finish => self.exit_subview_to_root(window, cx),
        }
    }

    pub(crate) fn welcome_key(
        &mut self,
        input: &KeyInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match input.key.as_str() {
            "Escape" => {
                self.exit_subview_to_root(window, cx);
                true
            }
            "Enter" => {
                let idx = match &self.mode {
                    LauncherMode::Welcome(s) => s.selected,
                    _ => return true,
                };
                self.run_welcome_step(idx, window, cx);
                true
            }
            "ArrowDown" => self.welcome_move(Move::Next, cx),
            "ArrowUp" => self.welcome_move(Move::Previous, cx),
            "Home" => self.welcome_move(Move::First, cx),
            "End" => self.welcome_move(Move::Last, cx),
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
                        return self.welcome_move(mv, cx);
                    }
                }
                false
            }
        }
    }

    fn welcome_move(&mut self, mv: Move, cx: &mut Context<Self>) -> bool {
        if let LauncherMode::Welcome(s) = &mut self.mode {
            if s.move_selection(mv) {
                cx.notify();
            }
        }
        true
    }

    fn key_sheet_scroll_by(&mut self, mv: Move, cx: &mut Context<Self>) -> bool {
        if let LauncherMode::KeySheet(s) = &self.mode {
            let current = -f32::from(s.scroll.offset().y);
            let max_y = f32::from(s.scroll.max_offset().y).max(0.0);
            let next = match mv {
                Move::Next => (current + KEYSHEET_STEP_PX).min(max_y),
                Move::Previous => (current - KEYSHEET_STEP_PX).max(0.0),
                Move::PageDown => (current + KEYSHEET_PAGE_PX).min(max_y),
                Move::PageUp => (current - KEYSHEET_PAGE_PX).max(0.0),
                Move::First => 0.0,
                Move::Last => max_y,
                _ => return false,
            };
            s.scroll.set_offset(point(px(0.0), px(-next)));
            cx.notify();
            return true;
        }
        false
    }

    pub(crate) fn key_sheet_key(
        &mut self,
        input: &KeyInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if input.key == "Escape" {
            if !self.key_sheet_return_to_welcome(cx) {
                self.exit_subview_to_root(window, cx);
            }
            return true;
        }
        match input.key.as_str() {
            "ArrowDown" => self.key_sheet_scroll_by(Move::Next, cx),
            "ArrowUp" => self.key_sheet_scroll_by(Move::Previous, cx),
            "PageDown" => self.key_sheet_scroll_by(Move::PageDown, cx),
            "PageUp" => self.key_sheet_scroll_by(Move::PageUp, cx),
            "Home" => self.key_sheet_scroll_by(Move::First, cx),
            "End" => self.key_sheet_scroll_by(Move::Last, cx),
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
                        return self.key_sheet_scroll_by(mv, cx);
                    }
                }
                false
            }
        }
    }

    pub(crate) fn render_welcome_chin(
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
                    .child("Welcome to FlashRail"),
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
                                    .child("Choose"),
                            )
                            .child(caps_for("Enter", *colours, false)),
                    )
                    .child(
                        div()
                            .id("welcome-skip")
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .cursor_pointer()
                            .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                                guard("skip welcome", || {
                                    view.exit_subview_to_root(window, cx);
                                })
                            }))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(colours.meta)
                                    .child("Start searching"),
                            )
                            .child(caps_for("Esc", *colours, false)),
                    ),
            )
            .into_any_element()
    }

    pub(crate) fn render_welcome(
        &mut self,
        viewport: f32,
        colours: &RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let body_h = viewport.max(120.0);
        let (welcome, loading, selected, hovered, scroll) = match &self.mode {
            LauncherMode::Welcome(s) => (
                s.welcome.clone(),
                s.loading,
                s.selected,
                s.hovered,
                s.scroll.clone(),
            ),
            _ => return div().into_any_element(),
        };

        if loading && welcome.is_none() {
            return div()
                .w_full()
                .h(px(body_h))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.5))
                .text_color(colours.meta)
                .child("Preparing FlashRail...")
                .into_any_element();
        }

        let Some(said) = welcome else {
            return div().w_full().h(px(body_h)).into_any_element();
        };

        let opening_color = if said.summon_taken {
            colours.danger_text
        } else {
            colours.text
        };

        let mut step_els: Vec<AnyElement> = Vec::with_capacity(said.steps.len());
        for (idx, step) in said.steps.iter().enumerate() {
            let is_sel = idx == selected;
            let is_hov = hovered == Some(idx);
            let bg = if is_sel {
                colours.selected
            } else if is_hov {
                hover_surface(colours)
            } else {
                hsla(0.0, 0.0, 0.0, 0.0)
            };
            let border = if is_sel {
                colours.catch
            } else {
                hsla(0.0, 0.0, 0.0, 0.0)
            };
            step_els.push(
                div()
                    .id(("welcome-step", idx))
                    .w_full()
                    .px(px(12.0))
                    .py(px(8.0))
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
                        guard("hover welcome step", || {
                            if let LauncherMode::Welcome(s) = &mut view.mode {
                                if *over {
                                    s.hovered = Some(idx);
                                } else if s.hovered == Some(idx) {
                                    s.hovered = None;
                                }
                                cx.notify();
                            }
                        })
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, _: &MouseDownEvent, window, cx| {
                            guard("click welcome step", || {
                                if let LauncherMode::Welcome(s) = &mut view.mode {
                                    s.selected = idx;
                                }
                                view.run_welcome_step(idx, window, cx);
                            })
                        }),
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
                                    .text_size(px(13.0))
                                    .line_height(px(17.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(colours.text)
                                    .child(step.title.clone()),
                            )
                            .child(
                                div()
                                    .max_w(px(560.0))
                                    .text_size(px(12.0))
                                    .line_height(px(17.0))
                                    .text_color(colours.meta)
                                    .child(step.subtitle.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(14.0))
                            .text_color(if is_sel || is_hov {
                                colours.text
                            } else {
                                colours.meta
                            })
                            .child("›"),
                    )
                    .into_any_element(),
            );
        }

        div()
            .id("welcome-scroll")
            .w_full()
            .h(px(body_h))
            .overflow_y_scroll()
            .track_scroll(&scroll)
            .py(px(14.0))
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(
                div()
                    .px(px(18.0))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .when(said.summon_taken, |row| {
                                row.child(
                                    div()
                                        .size(px(6.0))
                                        .rounded_full()
                                        .flex_none()
                                        .bg(colours.danger_text),
                                )
                            })
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .line_height(px(19.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(opening_color)
                                    .child(said.opening.headline),
                            ),
                    )
                    .child(
                        div()
                            .max_w(px(580.0))
                            .text_size(px(12.0))
                            .line_height(px(18.0))
                            .text_color(colours.meta)
                            .child(said.opening.body),
                    ),
            )
            .child(
                div()
                    .px(px(18.0))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(px(13.5))
                            .line_height(px(18.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(colours.text)
                            .child(said.tray.headline),
                    )
                    .child(
                        div()
                            .max_w(px(580.0))
                            .text_size(px(12.0))
                            .line_height(px(18.0))
                            .text_color(colours.meta)
                            .child(said.tray.body),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .px(px(18.0))
                    .child(div().w_full().h(px(1.0)).bg(colours.hairline)),
            )
            .child(
                div()
                    .w_full()
                    .px(px(6.0))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .children(step_els),
            )
            .into_any_element()
    }

    pub(crate) fn render_key_sheet_chin(
        &self,
        colours: &RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let back_to_welcome = matches!(
            &self.mode,
            LauncherMode::KeySheet(s) if s.return_to_welcome.is_some()
        );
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
                    .child("Keyboard reference"),
            )
            .child(
                div()
                    .id("keysheet-back")
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .cursor_pointer()
                    .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                        guard("close key sheet", || {
                            if !view.key_sheet_return_to_welcome(cx) {
                                view.exit_subview_to_root(window, cx);
                            }
                        })
                    }))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(colours.meta)
                            .child(if back_to_welcome { "Back" } else { "Close" }),
                    )
                    .child(caps_for("Esc", *colours, false)),
            )
            .into_any_element()
    }

    pub(crate) fn render_key_sheet(
        &mut self,
        viewport: f32,
        colours: &RowColours,
        _cx: &mut Context<Self>,
    ) -> AnyElement {
        let body_h = viewport.max(120.0);
        let (sections, loading, error, scroll) = match &self.mode {
            LauncherMode::KeySheet(s) => (
                s.sections.clone(),
                s.loading,
                s.error.clone(),
                s.scroll.clone(),
            ),
            _ => return div().into_any_element(),
        };

        if loading && sections.is_empty() {
            return div()
                .w_full()
                .h(px(body_h))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.5))
                .text_color(colours.meta)
                .child("Reading keyboard shortcuts...")
                .into_any_element();
        }

        if let Some(err) = error {
            return div()
                .w_full()
                .h(px(body_h))
                .px(px(18.0))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.5))
                .text_color(colours.danger_text)
                .child(err)
                .into_any_element();
        }

        let mut section_els: Vec<AnyElement> = Vec::with_capacity(sections.len());
        for sec in sections {
            let is_opening = sec.title == OPENING;
            let section_heading = if is_opening {
                "Opening FlashRail"
            } else {
                sec.title
            };
            let mut rows: Vec<AnyElement> = Vec::with_capacity(sec.keys.len());
            for (idx, line) in sec.keys.into_iter().enumerate() {
                let broken = line.contested || line.refused;
                let note = if line.refused {
                    if is_opening {
                        Some("Taken by another app · hook active")
                    } else {
                        Some("Taken by another app")
                    }
                } else if line.contested {
                    Some("Contested")
                } else {
                    None
                };
                rows.push(
                    div()
                        .w_full()
                        .min_h(px(32.0))
                        .px(px(10.0))
                        .py(px(6.0))
                        .when(idx > 0, |row| {
                            row.border_t_1().border_color(colours.hairline)
                        })
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .text_color(if broken {
                                            colours.danger_text
                                        } else {
                                            colours.text
                                        })
                                        .truncate()
                                        .child(line.does),
                                )
                                .when_some(note, |el, msg| {
                                    el.child(
                                        div()
                                            .flex_none()
                                            .px(px(6.0))
                                            .py(px(1.5))
                                            .rounded(px(4.0))
                                            .bg(danger_badge_surface(colours))
                                            .border_1()
                                            .border_color(danger_badge_border(colours))
                                            .text_size(px(10.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(colours.danger_text)
                                            .child(msg),
                                    )
                                }),
                        )
                        .child(caps_for(&line.chord, *colours, false))
                        .into_any_element(),
                );
            }

            section_els.push(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(5.0))
                    .child(
                        div()
                            .px(px(14.0))
                            .text_size(px(11.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(colours.meta)
                            .child(section_heading),
                    )
                    .child(
                        div()
                            .w_full()
                            .rounded(px(8.0))
                            .bg(card_surface(colours))
                            .border_1()
                            .border_color(colours.hairline)
                            .px(px(4.0))
                            .py(px(2.0))
                            .flex()
                            .flex_col()
                            .children(rows),
                    )
                    .into_any_element(),
            );
        }

        div()
            .id("keysheet-scroll")
            .w_full()
            .h(px(body_h))
            .overflow_y_scroll()
            .track_scroll(&scroll)
            .px(px(16.0))
            .py(px(14.0))
            .flex()
            .flex_col()
            .gap(px(14.0))
            .children(section_els)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flashrail_core::welcome::{greeting, Facts};

    #[test]
    fn welcome_state_clamps_navigation_to_real_step_count() {
        let mut s = WelcomeState::new();
        assert!(!s.move_selection(Move::Next));
        let w = greeting(&Facts {
            windows_key: true,
            summon: "Alt+Space",
            summon_taken: false,
            tray: true,
            roots: vec!["C:\\Users\\Brandon".into()],
        });
        let count = w.steps.len();
        s.welcome = Some(w);
        assert!(s.move_selection(Move::Last));
        assert_eq!(s.selected, count - 1);
        assert!(!s.move_selection(Move::Next));
        assert!(s.move_selection(Move::First));
        assert_eq!(s.selected, 0);
    }
}
