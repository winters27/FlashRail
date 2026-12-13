//! The keyboard reference sheet (`KeyAction::KeySheet`, `LauncherMode::KeySheet`).

use flashrail_core::keysheet::{KeySection, OPENING};
use flashrail_core::launcher::footer;
use flashrail_core::launcher::keys::KeyInput;
use flashrail_core::navigation::Move;
use gpui_kit::{
    div, hsla, point, prelude::*, px, AnyElement, ClickEvent, Context, FontWeight, Hsla,
    ScrollHandle, Window,
};

use crate::ui::guard::{guard, polled};
use crate::ui::foot;
use crate::ui::launcher::{chord_caps, CapSeat, LauncherMode, LauncherView, RowColours};

const KEYSHEET_STEP_PX: f32 = 48.0;
const KEYSHEET_PAGE_PX: f32 = 220.0;

fn caps_for(chord: &str, colours: RowColours, seat: CapSeat) -> AnyElement {
    let keys = footer::keycaps(chord);
    div()
        .flex()
        .items_center()
        .gap(px(3.0))
        .children(chord_caps(&keys, colours, seat))
        .into_any_element()
}

/// Interactive state for the embedded live Keyboard Reference Sheet.
pub struct KeySheetState {
    pub sections: Vec<KeySection>,
    pub loading: bool,
    pub error: Option<String>,
    pub scroll: ScrollHandle,
    pub load_gen: u64,
}

impl Default for KeySheetState {
    fn default() -> Self {
        Self::new()
    }
}

impl KeySheetState {
    pub fn new() -> Self {
        Self {
            sections: Vec::new(),
            loading: true,
            error: None,
            scroll: ScrollHandle::new(),
            load_gen: 0,
        }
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
    pub fn open_key_sheet(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_current_mode(window, cx);
        let mut state = KeySheetState::new();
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
            self.exit_subview_to_root(window, cx);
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

    pub(crate) fn render_key_sheet_chin(
        &self,
        colours: &RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        foot::split_row(
            colours,
            ("keysheet-foot", "keysheet-keys"),
            div()
                .text_size(px(11.5))
                .text_color(colours.meta)
                .child("Keyboard reference"),
            div()
                    .id("keysheet-back")
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .cursor_pointer()
                    .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                        guard("close key sheet", || {
                            view.exit_subview_to_root(window, cx);
                        })
                    }))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(colours.meta)
                            .child("Close"),
                    )
                    .child(caps_for("Esc", *colours, CapSeat::Foot)),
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
                        .child(caps_for(&line.chord, *colours, CapSeat::Row))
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
