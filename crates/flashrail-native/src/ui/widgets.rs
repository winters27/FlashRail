//! Embedded native GPUI **Widgets** board (`flashrail:widgets`).
//!
//! Renders the built-in widgets (`clock`, `worldclock`, `weather`, `nowplaying`) in a
//! 2-column glass tile board with per-tile Pin/Unpin controls and full keyboard
//! navigation (`Tab` / arrows / `Enter` / `Space`). The visible-only tick task is owned by
//! [`WidgetsCache`] and dropped immediately on `put_away` so a hidden launcher
//! never wakes the machine or makes network calls.

use std::time::Duration;

use flashrail_core::launcher::keys::KeyInput;
use flashrail_core::preferences::{RowCard, Widgets as WidgetsPrefs};
use flashrail_core::widgets::row::{self as row_ids, Shown};
use flashrail_core::weather::Weather;
use flashrail_core::zones::Reading;
use gpui_kit::{
    canvas, div, hsla, point, prelude::*, px, AnyElement, ClickEvent, Context,
    FontWeight, Hsla, PathBuilder, SharedString, Task, Window,
};

use crate::ui::cards;
use crate::ui::faces;
use crate::ui::foot;
use crate::ui::guard::{guard, polled};
use crate::ui::launcher::{chord_caps, CapSeat, LauncherMode, LauncherView, RowColours};

pub const WIDGET_CLOCK: &str = "clock";
pub const WIDGET_WORLD: &str = "worldclock";
pub const WIDGET_WEATHER: &str = "weather";
pub const WIDGET_PLAYING: &str = "nowplaying";

/// The board's clock face, a city's, a day's column, and the hours its weather shows across how
/// wide a strip.
const BOARD_FACE: f32 = 52.0;
const BOARD_CITY_FACE: f32 = 22.0;
const BOARD_DAY: f32 = 41.0;
const BOARD_HOURS: usize = 5;
const BOARD_HOURS_WIDTH: f32 = 264.0;

const WIDGET_IDS: [&str; 4] = [WIDGET_CLOCK, WIDGET_WORLD, WIDGET_WEATHER, WIDGET_PLAYING];
/// The tiles, then "Configure in Settings".
const BOARD_STOPS: usize = WIDGET_IDS.len() + 1;

/// Shared live widget data held on [`LauncherView`] so both the widget row
/// and the embedded Widgets board read the exact same readings.
#[derive(Default)]
pub struct WidgetsCache {
    pub prefs: WidgetsPrefs,
    /// `prefs` has been read from the brain at least once, so the row they name is the one
    /// saved and not the default's.
    pub loaded: bool,
    /// The row under the search field is showing: what the list's top, the feeds and the tick
    /// key on. Changed only by [`LauncherView::shows_changed`].
    pub shown: bool,
    pub world: Vec<(String, Option<Reading>)>,
    pub weather: Option<Result<Weather, String>>,
    pub weather_loading: bool,
    pub media: crate::ui::media::Media,
    /// The Now Playing button the pointer is on.
    pub media_over: Option<flashrail_core::media::Press>,
    pub tick_gen: u64,
    pub tick_task: Option<Task<()>>,
    pub data_gen: u64,
    pub pin_gen: u64,
    pub last_world_minute: Option<u32>,
}

/// Interactive hover/keyboard focus state while [`LauncherMode::Widgets`] is open.
/// `focused`: `0` = Clock, `1` = World Clock, `2` = Weather, `3` = Now Playing, `4` = Configure in Settings.
#[derive(Default)]
pub struct WidgetsBoardState {
    pub focused: usize,
    pub scroll: gpui_kit::ScrollHandle,
    pub hovered_tile: Option<&'static str>,
    pub hovered_pin: Option<&'static str>,
    pub hovered_settings: bool,
}

impl WidgetsBoardState {
    /// Scrolls the focused tile's line into view.
    fn show_focused(&self) {
        if self.focused < WIDGET_IDS.len() {
            self.scroll.scroll_to_item(self.focused.saturating_sub(1));
        }
    }
}

/// Snapshot of local wall-clock time computed without external timezone crates.
pub struct LocalNow {
    pub time_short: String,
    pub time_with_seconds: String,
    pub date_label: String,
    pub minute_of_day: u32,
    pub second: u32,
    pub seconds_to_next_minute: u64,
    /// The seven days around today, today in the middle: each one's weekday, Sunday 0, and its
    /// day of the month.
    pub days: [(u8, u32); 7],
}

fn days_in(year: i32, month: u32) -> u32 {
    match month {
        4 | 6 | 9 | 11 => 30,
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        _ => 31,
    }
}

/// The seven days around `day` of `month`, whose weekday is `weekday`.
fn days_around(year: i32, month: u32, day: u32, weekday: u8) -> [(u8, u32); 7] {
    let before = if month == 1 {
        31
    } else {
        days_in(year, month - 1)
    };
    let here = days_in(year, month);
    std::array::from_fn(|at| {
        let falls = (weekday + 4 + at as u8) % 7;
        let date = match day + at as u32 {
            late if late > here + 3 => late - 3 - here,
            early if early <= 3 => before + early - 3,
            date => date - 3,
        };
        (falls, date)
    })
}

#[cfg(windows)]
pub fn local_now() -> LocalNow {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    let st = unsafe { GetLocalTime() };
    let hour24 = st.wHour as u32;
    let min = st.wMinute as u32;
    let sec = st.wSecond as u32;
    let (hour12, suffix) = match hour24 {
        0 => (12, "AM"),
        1..=11 => (hour24, "AM"),
        12 => (12, "PM"),
        _ => (hour24 - 12, "PM"),
    };
    let weekday = match st.wDayOfWeek {
        0 => "Sunday",
        1 => "Monday",
        2 => "Tuesday",
        3 => "Wednesday",
        4 => "Thursday",
        5 => "Friday",
        _ => "Saturday",
    };
    let month = match st.wMonth {
        1 => "January",
        2 => "February",
        3 => "March",
        4 => "April",
        5 => "May",
        6 => "June",
        7 => "July",
        8 => "August",
        9 => "September",
        10 => "October",
        11 => "November",
        _ => "December",
    };
    let minute_of_day = hour24 * 60 + min;
    LocalNow {
        time_short: format!("{hour12}:{min:02} {suffix}"),
        time_with_seconds: format!("{hour12}:{min:02}:{sec:02} {suffix}"),
        date_label: format!("{weekday}, {month} {}", st.wDay),
        minute_of_day,
        second: sec,
        days: days_around(
            i32::from(st.wYear),
            u32::from(st.wMonth),
            u32::from(st.wDay),
            st.wDayOfWeek as u8,
        ),
        seconds_to_next_minute: (60u64.saturating_sub(sec as u64)).max(1),
    }
}

#[cfg(not(windows))]
pub fn local_now() -> LocalNow {
    LocalNow {
        time_short: "12:00 PM".into(),
        time_with_seconds: "12:00:00 PM".into(),
        date_label: "Today".into(),
        minute_of_day: 720,
        second: 0,
        days: days_around(2026, 1, 4, 0),
        seconds_to_next_minute: 60,
    }
}

fn card_surface(colours: &RowColours) -> Hsla {
    if colours.light {
        hsla(0.0, 0.0, 1.0, 0.74)
    } else if let Some(s) = colours.spectral {
        s.elevated
    } else {
        hsla(0.0, 0.0, 1.0, 0.065)
    }
}

fn focus_ring_border(colours: &RowColours) -> Hsla {
    if colours.light {
        colours.accent_bright.opacity(0.65)
    } else if let Some(s) = colours.spectral {
        s.edge_lit
    } else {
        colours.accent.opacity(0.65)
    }
}

fn card_border(colours: &RowColours, focused: bool, pinned: bool) -> Hsla {
    if focused {
        focus_ring_border(colours)
    } else if pinned {
        if colours.light {
            colours.info_rim
        } else {
            colours.accent.opacity(0.32)
        }
    } else if let Some(s) = colours.spectral {
        s.border
    } else {
        colours.hairline
    }
}

fn subtle_surface(colours: &RowColours) -> Hsla {
    if colours.light {
        hsla(0.0, 0.0, 1.0, 0.62)
    } else {
        hsla(0.0, 0.0, 1.0, 0.07)
    }
}

/// Crisp 12 x 12 dp vector thumbtack pin glyph (same geometry as Clipboard History).
fn pin_glyph(colour: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let unit = bounds.size.width / 12.0;
            let at = |x: f32, y: f32| point(bounds.origin.x + unit * x, bounds.origin.y + unit * y);
            let mut b = PathBuilder::stroke(unit * 1.25);
            b.move_to(at(4.0, 2.2));
            b.line_to(at(8.0, 2.2));
            b.line_to(at(7.3, 6.2));
            b.line_to(at(9.3, 7.6));
            b.line_to(at(2.7, 7.6));
            b.line_to(at(4.7, 6.2));
            b.close();
            b.move_to(at(6.0, 7.6));
            b.line_to(at(6.0, 10.8));
            if let Ok(path) = b.build() {
                window.paint_path(path, colour);
            }
        },
    )
    .size(px(12.0))
    .flex_none()
}

/// Crisp 13 x 13 dp monochrome header icon for Clock, World Clock, and Weather tiles.
fn tile_header_glyph(id: &'static str, colour: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let unit = bounds.size.width / 14.0;
            let at = |x: f32, y: f32| point(bounds.origin.x + unit * x, bounds.origin.y + unit * y);
            let mut b = PathBuilder::stroke(unit * 1.3);
            match id {
                WIDGET_CLOCK => {
                    // Octagonal clock bezel + hands.
                    b.move_to(at(4.5, 1.8));
                    b.line_to(at(9.5, 1.8));
                    b.line_to(at(12.2, 4.5));
                    b.line_to(at(12.2, 9.5));
                    b.line_to(at(9.5, 12.2));
                    b.line_to(at(4.5, 12.2));
                    b.line_to(at(1.8, 9.5));
                    b.line_to(at(1.8, 4.5));
                    b.close();
                    b.move_to(at(7.0, 4.2));
                    b.line_to(at(7.0, 7.2));
                    b.line_to(at(9.4, 8.6));
                }
                WIDGET_WORLD => {
                    // Globe outline + equator + meridian.
                    b.move_to(at(4.5, 1.8));
                    b.line_to(at(9.5, 1.8));
                    b.line_to(at(12.2, 4.5));
                    b.line_to(at(12.2, 9.5));
                    b.line_to(at(9.5, 12.2));
                    b.line_to(at(4.5, 12.2));
                    b.line_to(at(1.8, 9.5));
                    b.line_to(at(1.8, 4.5));
                    b.close();
                    b.move_to(at(2.0, 7.0));
                    b.line_to(at(12.0, 7.0));
                    b.move_to(at(7.0, 1.9));
                    b.line_to(at(5.2, 7.0));
                    b.line_to(at(7.0, 12.1));
                    b.move_to(at(7.0, 1.9));
                    b.line_to(at(8.8, 7.0));
                    b.line_to(at(7.0, 12.1));
                }
                WIDGET_PLAYING => {
                    b.move_to(at(4.6, 10.6));
                    b.line_to(at(4.6, 3.4));
                    b.line_to(at(11.4, 2.0));
                    b.line_to(at(11.4, 9.2));
                    b.move_to(at(4.6, 10.6));
                    b.line_to(at(3.0, 12.0));
                    b.line_to(at(2.0, 10.9));
                    b.line_to(at(4.6, 9.6));
                    b.move_to(at(11.4, 9.2));
                    b.line_to(at(9.8, 10.6));
                    b.line_to(at(8.8, 9.5));
                    b.line_to(at(11.4, 8.2));
                }
                _ => {
                    // Monochrome cloud silhouette.
                    b.move_to(at(3.6, 10.6));
                    b.line_to(at(10.6, 10.6));
                    b.line_to(at(12.1, 9.1));
                    b.line_to(at(12.1, 7.2));
                    b.line_to(at(10.4, 5.8));
                    b.line_to(at(9.0, 3.6));
                    b.line_to(at(6.2, 3.6));
                    b.line_to(at(4.8, 5.8));
                    b.line_to(at(3.4, 6.0));
                    b.line_to(at(2.1, 7.4));
                    b.line_to(at(2.1, 9.2));
                    b.close();
                }
            }
            if let Ok(path) = b.build() {
                window.paint_path(path, colour);
            }
        },
    )
    .size(px(13.0))
    .flex_none()
}

/// A gap in the widget row the pointer holds: the card left of it, where the pointer took it, the
/// card's width then, what the card and its right neighbour share, how far one unit is across,
/// and the card's width where the pointer has it now.
#[derive(Debug, Clone, PartialEq)]
pub struct RowDrag {
    pub at: usize,
    pub id: String,
    pub from_x: f32,
    pub left: u8,
    pub pair: u8,
    pub unit: f32,
    pub now: f32,
}

impl RowDrag {
    /// The gap after card `at` of a row drawn `across` wide, taken at `x`.
    pub fn taken(cards: &[RowCard], at: usize, x: f32, across: f32) -> Option<Self> {
        let (left, right) = (cards.get(at)?, cards.get(at + 1)?);
        let whole: f32 = cards.iter().map(|card| f32::from(card.units)).sum();
        Some(Self {
            at,
            id: left.id.clone(),
            from_x: x,
            left: left.units,
            pair: left.units + right.units,
            unit: crate::ui::cards::unit_across(across, whole),
            now: f32::from(left.units),
        })
    }

    /// Follows the pointer to `x`. Answers whether that changed a width.
    pub fn follow(&mut self, x: f32) -> bool {
        let narrowest = f32::from(flashrail_core::widgets::row::NARROWEST);
        let now = (f32::from(self.left) + (x - self.from_x) / self.unit)
            .clamp(narrowest, f32::from(self.pair) - narrowest);
        let moved = now != self.now;
        self.now = now;
        moved
    }

    /// What letting go here changes: whole units, nearest where the pointer left the gap.
    pub fn change(&self) -> Option<flashrail_core::widgets::row::RowChange> {
        let units = self.now.round() as u8;
        (units != self.left)
            .then(|| flashrail_core::widgets::row::RowChange::Split(self.id.clone(), units))
    }

    /// The widths `cards` are drawn at: the saved ones, but the two beside a gap the pointer
    /// holds where the pointer has them.
    pub fn widths(held: Option<&Self>, cards: &[RowCard]) -> Vec<f32> {
        let mut widths: Vec<f32> = cards.iter().map(|card| f32::from(card.units)).collect();
        if let Some(drag) = held.filter(|drag| drag.at + 1 < cards.len()) {
            widths[drag.at] = drag.now;
            widths[drag.at + 1] = f32::from(drag.pair) - drag.now;
        }
        widths
    }
}

impl LauncherView {
    /// Opens the embedded Widgets board inside the launcher.
    pub(crate) fn open_widgets(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_current_mode(window, cx);
        self.panel = None;
        self.not_drawn = None;
        self.status.clear();
        self.mode = LauncherMode::Widgets(WidgetsBoardState::default());
        self.field.update(cx, |field, cx| {
            field.set_value("", window, cx);
            field.set_placeholder("", window, cx);
        });
        self.refresh_widgets(cx);
        self.arm_widgets_tick(cx);
        self.settle(cx);
        cx.notify();
    }

    /// The widths the row is drawn at ([`RowDrag::widths`]).
    pub fn row_widths(&self, cards: &[RowCard]) -> Vec<f32> {
        RowDrag::widths(self.row_drag.as_ref(), cards)
    }

    /// A press on the gap after card `at`, `x` across the window: the gap is taken.
    pub fn row_drag_started(&mut self, at: usize, x: f32, cx: &mut gpui_kit::Context<Self>) {
        if let Some(drag) = RowDrag::taken(&self.row_cards(), at, x, self.list_width) {
            self.row_drag = Some(drag);
            cx.notify();
        }
    }

    /// The pointer moved with a gap taken (`x` across the window), or let go of it.
    pub fn row_drag_moved(&mut self, x: f32, held: bool, cx: &mut gpui_kit::Context<Self>) {
        let Some(drag) = self.row_drag.as_mut() else {
            return;
        };
        if !held {
            self.row_drag_ended(cx);
            return;
        }
        if drag.follow(x) {
            cx.notify();
        }
    }

    /// The gap let go: the two cards keep the whole units nearest where the pointer left them.
    /// Kept here at once, so the row does not spring back while the change is saved.
    pub fn row_drag_ended(&mut self, cx: &mut gpui_kit::Context<Self>) {
        let Some(drag) = self.row_drag.take() else {
            return;
        };
        cx.notify();
        let Some(change) = drag.change() else {
            return;
        };
        if let Ok(row) = change.apply(&self.widgets.prefs.row_or_pins()) {
            self.widgets.prefs.set_row(row);
        }
        self.change_card(change, None, cx);
    }

    /// The cards the row draws now: the saved row without extension cards whose widget is not
    /// installed.
    pub fn row_cards(&self) -> Vec<RowCard> {
        flashrail_core::widgets::row::pruned(
            &flashrail_core::widgets::row::drawable(&self.widgets.prefs.row_or_pins(), |_| true),
            &self.widget_runs.installed,
        )
    }

    /// Whether the row should show now (`widgets::row::shows`), once the saved row is known.
    pub(crate) fn row_shows(&self, cx: &gpui_kit::App) -> bool {
        self.up && self.row_would_show(cx)
    }

    /// Whether the row would show with the launcher up: what a summon places the window for.
    pub(crate) fn row_would_show(&self, cx: &gpui_kit::App) -> bool {
        self.widgets.loaded
            && flashrail_core::widgets::row::shows(
                Shown {
                    up: true,
                    away: self.away,
                    root: matches!(self.mode, LauncherMode::Root),
                    query_empty: self.query(cx).is_empty(),
                    in_root: self.widgets.prefs.in_root,
                },
                &self.row_cards(),
            )
    }

    /// Whether the showing row holds the card `id`.
    fn row_wants(&self, id: &str) -> bool {
        self.widgets.shown && self.row_cards().iter().any(|card| card.id == id)
    }

    /// Notices the row starting or stopping to show: on show its feeds are read and the clock
    /// ticks; on hide the tick stops (unless the board is open). Answers whether it changed.
    /// Called from `settle`, summon and `put_away`, and when the saved row arrives.
    pub(crate) fn shows_changed(&mut self, cx: &mut Context<Self>) -> bool {
        let now = self.row_shows(cx);
        if now == self.widgets.shown {
            return false;
        }
        self.widgets.shown = now;
        if now {
            self.fetch_feeds(cx);
            self.arm_widgets_tick(cx);
            self.start_due_runs(cx);
        } else {
            self.root_focus = flashrail_core::launcher::focus::RootFocus::List;
            if !matches!(self.mode, LauncherMode::Widgets(_)) {
                self.stop_widgets_tick();
            }
            self.stop_runs_after_grace(cx);
        }
        true
    }

    /// Reads the world clocks and the weather that the board or the showing row draws, while
    /// the launcher is up. Weather with no place named is never fetched.
    fn fetch_feeds(&mut self, cx: &mut Context<Self>) {
        if !self.up {
            return;
        }
        let on_board = matches!(self.mode, LauncherMode::Widgets(_));
        if on_board || self.row_wants(row_ids::WORLD_CLOCK) {
            self.refresh_world_clocks(cx);
        }
        let place_named = !self.widgets.prefs.place.name.is_empty();
        if on_board || (place_named && self.row_wants(row_ids::WEATHER)) {
            // Core `Forecast::at` caches by lat/lon+unit for 10 min and retries errors.
            self.refresh_weather(cx);
        }
        self.follow_media(cx);
    }

    /// Whether a Now Playing widget is drawn, so what is playing is worth reading.
    fn draws_media(&self) -> bool {
        self.up
            && (matches!(self.mode, LauncherMode::Widgets(_))
                || self.row_wants(row_ids::NOW_PLAYING))
    }

    /// Reads what is playing for as long as a Now Playing widget is drawn.
    fn follow_media(&mut self, cx: &mut Context<Self>) {
        if !self.draws_media() || self.widgets.media.follow.is_some() {
            return;
        }
        self.widgets.media.follow = Some(cx.spawn(async move |view, cx| {
            polled("follow what is playing", async move {
                loop {
                    let asked = view.update(cx, |view, _| {
                        if !view.draws_media() {
                            view.widgets.media.follow = None;
                            return None;
                        }
                        Some((view.widgets.media.presses, view.brain.media_now()))
                    });
                    let Ok(Some((presses, read))) = asked else {
                        return;
                    };
                    let read = read.await;
                    let next = view.update(cx, |view, cx| {
                        let taken =
                            view.widgets.media.take(read, presses, std::time::Instant::now());
                        if let Some(cover) = taken.gone {
                            cx.drop_image(cover, None);
                        }
                        if let Some(icon) = taken.gone_app_icon {
                            cx.drop_image(icon, None);
                        }
                        if taken.redraw {
                            cx.notify();
                        }
                        taken.next
                    });
                    let Ok(next) = next else {
                        return;
                    };
                    cx.background_executor().timer(next).await;
                }
            })
            .await
        }));
    }

    /// Does what was pressed on the Now Playing widget; a refusal shows in the foot.
    pub(crate) fn press_media(
        &mut self,
        press: flashrail_core::media::Press,
        cx: &mut Context<Self>,
    ) {
        self.widgets
            .media
            .pressed(press, std::time::Instant::now(), crate::ui::media::unix_ms());
        self.status.clear();
        cx.notify();
        let answer = self.brain.media_press(press);
        cx.spawn(async move |view, cx| {
            polled("a press on what is playing", async move {
                let answer = answer.await;
                let _ = view.update(cx, |view, cx| {
                    if let Err(why) = answer {
                        view.widgets.media.refused();
                        view.status = why;
                    }
                    view.widgets.media.follow = None;
                    view.follow_media(cx);
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    /// What the Now Playing widget draws, its buttons pressing the player.
    pub(crate) fn playing_now(&self, cx: &mut Context<Self>) -> cards::Playing {
        let pressing = cx.entity().downgrade();
        let pointing = cx.entity().downgrade();
        cards::Playing {
            press: Some(std::rc::Rc::new(move |press, _, cx| {
                let _ = pressing.update(cx, |view, cx| view.press_media(press, cx));
            })),
            over: self.widgets.media_over.filter(|_| self.pointer_here),
            on_over: Some(std::rc::Rc::new(move |press, over, _, cx| {
                let _ = pointing.update(cx, |view, cx| {
                    let held = &mut view.widgets.media_over;
                    if over {
                        *held = Some(press);
                    } else if *held == Some(press) {
                        *held = None;
                    }
                    cx.notify();
                });
            })),
            ..self.widgets.media.playing.clone()
        }
    }

    /// Reads the widget preferences again, then the feeds the board or the row draws, strictly
    /// while the launcher is visible (`view.up`).
    pub fn refresh_widgets(&mut self, cx: &mut Context<Self>) {
        self.widgets.data_gen = self.widgets.data_gen.wrapping_add(1);
        let gen = self.widgets.data_gen;
        let prefs_ans = self.brain.widgets_prefs();
        let installed_ans = self.brain.installed_widgets();
        let brain = self.brain.clone();
        let drawn: std::collections::HashSet<String> = self
            .widget_runs
            .by_card
            .iter()
            .filter(|(_, run)| run.card.is_some())
            .map(|(id, _)| id.clone())
            .collect();
        cx.spawn(async move |view, cx| {
            polled("load widgets prefs", async move {
                let prefs = prefs_ans.await;
                let installed = installed_ans.await;
                let ids: Vec<String> = flashrail_core::widgets::row::pruned(
                    &prefs.row_or_pins(),
                    &installed,
                )
                .into_iter()
                .map(|card| card.id)
                .filter(|id| !flashrail_core::widgets::row::is_built_in(id))
                .filter(|id| !drawn.contains(id))
                .collect();
                let kept = if ids.is_empty() {
                    Vec::new()
                } else {
                    brain.saved_cards(ids).await
                };
                let _ = view.update(cx, |view, cx| {
                    if view.widgets.data_gen != gen {
                        return;
                    }
                    view.widgets.prefs = prefs;
                    view.widget_runs.installed = installed;
                    view.take_kept_cards(kept, cx);
                    view.widgets.loaded = true;
                    let was = view.widgets.shown;
                    view.settle(cx);
                    if view.widgets.shown == was {
                        view.fetch_feeds(cx);
                        view.arm_widgets_tick(cx);
                        view.start_due_runs(cx);
                    }
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    fn refresh_world_clocks(&mut self, cx: &mut Context<Self>) {
        let gen = self.widgets.data_gen;
        self.widgets.last_world_minute = Some(local_now().minute_of_day);
        let ans = self.brain.world_clock_readings();
        cx.spawn(async move |view, cx| {
            polled("load world clocks", async move {
                let res = ans.await;
                let _ = view.update(cx, |view, cx| {
                    if view.widgets.data_gen != gen {
                        return;
                    }
                    if let Ok(list) = res {
                        view.widgets.world = list;
                        cx.notify();
                    }
                });
            })
            .await
        })
        .detach();
    }

    fn refresh_weather(&mut self, cx: &mut Context<Self>) {
        let gen = self.widgets.data_gen;
        self.widgets.weather_loading = true;
        let ans = self.brain.weather_now();
        cx.spawn(async move |view, cx| {
            polled("load weather now", async move {
                let res = ans.await;
                let _ = view.update(cx, |view, cx| {
                    if view.widgets.data_gen != gen {
                        return;
                    }
                    view.widgets.weather_loading = false;
                    view.widgets.weather = Some(res);
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    /// Arms a visible-only clock refresh tick owned by `self.widgets.tick_task`.
    /// Dropping `tick_task` on `put_away` cancels the pending timer immediately so
    /// a hidden launcher causes zero background wakeups.
    pub(crate) fn arm_widgets_tick(&mut self, cx: &mut Context<Self>) {
        self.widgets.tick_gen = self.widgets.tick_gen.wrapping_add(1);
        self.widgets.tick_task = None;
        let on_board = matches!(self.mode, LauncherMode::Widgets(_));
        let each_second = self.runs_tick_each_second();
        let has_clock = on_board
            || each_second
            || self.row_wants(row_ids::CLOCK)
            || self.row_wants(row_ids::WORLD_CLOCK);
        if !self.up || !has_clock {
            return;
        }
        let tick_gen = self.widgets.tick_gen;
        let now = local_now();
        let wait = if each_second
            || self.widgets.prefs.seconds && (on_board || self.row_wants(row_ids::CLOCK))
        {
            Duration::from_secs(1)
        } else {
            Duration::from_secs(now.seconds_to_next_minute)
        };
        let task = cx.spawn(async move |view, cx| {
            polled("widgets visible clock tick", async move {
                cx.background_executor().timer(wait).await;
                let _ = view.update(cx, |view, cx| {
                    if !view.up || view.widgets.tick_gen != tick_gen {
                        return;
                    }
                    let on_board = matches!(view.mode, LauncherMode::Widgets(_));
                    let minute_now = local_now().minute_of_day;
                    if (on_board || view.row_wants(row_ids::WORLD_CLOCK))
                        && view.widgets.last_world_minute != Some(minute_now)
                    {
                        view.refresh_world_clocks(cx);
                    }
                    cx.notify();
                    view.arm_widgets_tick(cx);
                });
            })
            .await
        });
        self.widgets.tick_task = Some(task);
    }

    /// Cancels and drops any active widget tick immediately when the launcher hides.
    pub(crate) fn stop_widgets_tick(&mut self) {
        self.widgets.tick_gen = self.widgets.tick_gen.wrapping_add(1);
        self.widgets.tick_task = None;
        self.widgets.media.follow = None;
        self.widgets.media_over = None;
    }

    fn toggle_widget_pin(&mut self, id: &'static str, cx: &mut Context<Self>) {
        let now_pinned = !self.widgets.prefs.pinned.iter().any(|p| p == id);
        self.widgets.pin_gen = self.widgets.pin_gen.wrapping_add(1);
        let pin_gen = self.widgets.pin_gen;
        // Optimistic update for instant UI feedback.
        self.widgets.prefs.pinned.retain(|p| p != id);
        if now_pinned {
            self.widgets.prefs.pinned.push(id.to_string());
        }
        self.status.clear();
        cx.notify();
        let ans = self.brain.set_widget_pinned(id.to_string(), now_pinned);
        cx.spawn(async move |view, cx| {
            polled("toggle widget pin", async move {
                let res = ans.await;
                let _ = view.update(cx, |view, cx| {
                    if view.widgets.pin_gen != pin_gen {
                        return;
                    }
                    match res {
                        Ok(updated) => {
                            view.widgets.prefs = updated;
                            view.arm_widgets_tick(cx);
                        }
                        Err(why) => {
                            view.status = why;
                            view.refresh_widgets(cx);
                        }
                    }
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    pub(crate) fn widgets_key(
        &mut self,
        input: &KeyInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let plain = !input.ctrl && !input.alt && !input.shift && !input.meta;
        match input.key.as_str() {
            "Escape" => {
                self.exit_subview_to_root(window, cx);
                true
            }
            "Tab" if !input.ctrl && !input.alt && !input.meta => {
                if let LauncherMode::Widgets(s) = &mut self.mode {
                    s.focused = if input.shift {
                        (s.focused + BOARD_STOPS - 1) % BOARD_STOPS
                    } else {
                        (s.focused + 1) % BOARD_STOPS
                    };
                    s.show_focused();
                    cx.notify();
                }
                true
            }
            "ArrowRight" | "ArrowDown" if plain => {
                if let LauncherMode::Widgets(s) = &mut self.mode {
                    s.focused = (s.focused + 1) % BOARD_STOPS;
                    s.show_focused();
                    cx.notify();
                }
                true
            }
            "ArrowLeft" | "ArrowUp" if plain => {
                if let LauncherMode::Widgets(s) = &mut self.mode {
                    s.focused = (s.focused + BOARD_STOPS - 1) % BOARD_STOPS;
                    s.show_focused();
                    cx.notify();
                }
                true
            }
            "Enter" | " " if plain => {
                let focused = match &self.mode {
                    LauncherMode::Widgets(s) => s.focused,
                    _ => return true,
                };
                if let Some(&id) = WIDGET_IDS.get(focused) {
                    self.toggle_widget_pin(id, cx);
                } else {
                    self.brain.open_settings(Some("widgets".to_string()));
                }
                true
            }
            // Swallow stray typing so the hidden header field never captures dead keystrokes.
            _ => true,
        }
    }

    pub(crate) fn render_widgets_board(
        &mut self,
        colours: RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (focused, hovered_tile, hovered_pin, hovered_settings, scroll) = match &self.mode {
            LauncherMode::Widgets(s) => {
                (s.focused, s.hovered_tile, s.hovered_pin, s.hovered_settings, s.scroll.clone())
            }
            _ => return div().into_any_element(),
        };
        let now = local_now();
        let inks = cards::inks(&colours);
        let prefs = self.widgets.prefs.clone();
        let world = self.widgets.world.clone();
        let weather = self.widgets.weather.clone();
        let weather_loading = self.widgets.weather_loading;
        let status_text = self.status.clone();

        let make_tile = |idx: usize,
                         id: &'static str,
                         title: &'static str,
                         min_height: f32,
                         content: AnyElement,
                         cx: &mut Context<Self>| {
            let pinned = prefs.pinned.iter().any(|p| p == id);
            let is_focused = focused == idx;
            let tile_hov = hovered_tile == Some(id);
            let pin_hov = hovered_pin == Some(id);
            let pin_color = if pinned {
                if colours.light {
                    colours.info
                } else {
                    colours.accent
                }
            } else if tile_hov || pin_hov || is_focused {
                colours.text
            } else {
                colours.meta.opacity(0.60)
            };

            div()
                .id(SharedString::from(format!("widget-tile-{id}")))
                .debug_selector(move || format!("widget-tile-{id}"))
                .flex_1()
                .min_w(px(260.0))
                .min_h(px(min_height))
                .p(px(15.0))
                .rounded(px(12.0))
                .bg(card_surface(&colours))
                .border_1()
                .border_color(card_border(&colours, is_focused, pinned))
                .flex()
                .flex_col()
                .gap(px(12.0))
                .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                    guard("hover widget tile", || {
                        if let LauncherMode::Widgets(s) = &mut view.mode {
                            if *over {
                                s.hovered_tile = Some(id);
                            } else if s.hovered_tile == Some(id) {
                                s.hovered_tile = None;
                            }
                            cx.notify();
                        }
                    })
                }))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(7.0))
                                .child(tile_header_glyph(id, colours.meta))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(colours.text)
                                        .child(title),
                                ),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("widget-pin-{id}")))
                                .h(px(24.0))
                                .px(px(if pinned || tile_hov || pin_hov { 8.0 } else { 6.0 }))
                                .rounded(px(6.0))
                                .bg(if pinned {
                                    colours.info_fill
                                } else if pin_hov {
                                    colours.hover
                                } else {
                                    subtle_surface(&colours)
                                })
                                .border_1()
                                .border_color(if pinned {
                                    colours.info_rim
                                } else {
                                    colours.hairline
                                })
                                .flex()
                                .items_center()
                                .gap(px(4.0))
                                .cursor_pointer()
                                .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                                    guard("hover widget pin", || {
                                        if let LauncherMode::Widgets(s) = &mut view.mode {
                                            if *over {
                                                s.hovered_pin = Some(id);
                                            } else if s.hovered_pin == Some(id) {
                                                s.hovered_pin = None;
                                            }
                                            cx.notify();
                                        }
                                    })
                                }))
                                .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                                    guard("toggle widget pin click", || {
                                        if let LauncherMode::Widgets(s) = &mut view.mode {
                                            s.focused = idx;
                                        }
                                        view.toggle_widget_pin(id, cx);
                                    })
                                }))
                                .child(pin_glyph(pin_color))
                                .when(pinned, |r| {
                                    r.child(
                                        div()
                                            .text_size(px(10.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pin_color)
                                            .child("In Row"),
                                    )
                                })
                                .when(!pinned && (tile_hov || pin_hov || is_focused), |r| {
                                    r.child(
                                        div()
                                            .text_size(px(10.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(colours.text)
                                            .child("Add to Row"),
                                    )
                                }),
                        ),
                )
                .child(content)
                .into_any_element()
        };

        // 1. Clock tile.
        let clock_time = if prefs.seconds {
            now.time_with_seconds.clone()
        } else {
            now.time_short.clone()
        };
        let clock_content = div()
            .flex_1()
            .w_full()
            .flex()
            .flex_col()
            .justify_between()
            .gap(px(8.0))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_size(px(28.0))
                                    .line_height(px(32.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(colours.text)
                                    .child(clock_time),
                            )
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(colours.meta)
                                    .child(now.date_label.clone()),
                            ),
                    )
                    .child(faces::dial(
                        now.minute_of_day,
                        prefs.seconds.then_some(now.second),
                        BOARD_FACE,
                        colours.light,
                    )),
            )
            .child(cards::days(&inks, &now.days, BOARD_DAY))
            .into_any_element();

        // 2. World Clock tile.
        let world_content = if world.is_empty() {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .justify_center()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(px(12.5))
                        .line_height(px(18.0))
                        .text_color(colours.meta)
                        .child("Choose cities in Settings under Widgets."),
                )
                .into_any_element()
        } else {
            let rows: Vec<AnyElement> = world
                .iter()
                .take(4)
                .map(|(city, reading)| {
                    let time_str = reading
                        .as_ref()
                        .map(|r| r.clock.clone())
                        .unwrap_or_else(|| "-".to_string());
                    let weekday = reading
                        .as_ref()
                        .map(|r| r.weekday.clone())
                        .unwrap_or_default();
                    div()
                        .w_full()
                        .py(px(3.0))
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(10.0))
                                .children(reading.as_ref().map(|there| {
                                    let minute = cards::minute_there(
                                        now.minute_of_day,
                                        there.offset_minutes,
                                    );
                                    faces::dial(minute, None, BOARD_CITY_FACE, colours.light)
                                }))
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(13.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(colours.text)
                                        .child(city.clone()),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .when(!weekday.is_empty(), |r| {
                                    r.child(
                                        div()
                                            .min_w(px(28.0))
                                            .flex()
                                            .justify_end()
                                            .text_size(px(10.5))
                                            .text_color(colours.meta)
                                            .child(weekday),
                                    )
                                })
                                .child(
                                    div()
                                        .min_w(px(44.0))
                                        .flex()
                                        .justify_end()
                                        .text_size(px(13.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(colours.text)
                                        .child(time_str),
                                ),
                        )
                        .into_any_element()
                })
                .collect();
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .children(rows)
                .into_any_element()
        };

        // 3. Weather tile.
        let weather_content = match weather {
            Some(Ok(w)) => {
                let (word, sky) = crate::ui::sky::of_code(w.code, w.is_day);
                let hours = (!w.hours.is_empty()).then(|| {
                    cards::hours(&inks, &w, BOARD_HOURS)
                        .flex_none()
                        .w(px(BOARD_HOURS_WIDTH))
                });
                let now = div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .text_size(px(28.0))
                                    .line_height(px(30.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(colours.text)
                                    .child(format!("{:.0}°{}", w.temperature.round(), w.unit)),
                            )
                            .child(crate::ui::sky::picture(sky, 20.0, colours.light))
                            .child(
                                div()
                                    .pt(px(2.0))
                                    .text_size(px(13.0))
                                    .text_color(colours.meta)
                                    .child(word),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(colours.text)
                                    .child(w.place),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(colours.meta)
                                    .child(format!(
                                        "H {:.0}° · L {:.0}°",
                                        w.high.round(),
                                        w.low.round()
                                    )),
                            ),
                    );
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(24.0))
                    .child(now)
                    .children(hours)
                    .into_any_element()
            }
            Some(Err(why)) => div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(px(12.5))
                        .line_height(px(18.0))
                        .text_color(colours.meta)
                        .child(why),
                )
                .into_any_element(),
            None => div()
                .text_size(px(12.5))
                .text_color(colours.meta)
                .child(if weather_loading {
                    "Looking outside..."
                } else {
                    "No weather reading yet."
                })
                .into_any_element(),
        };

        let clock_tile = make_tile(0, WIDGET_CLOCK, "Clock", 148.0, clock_content, cx);
        let world_tile = make_tile(1, WIDGET_WORLD, "World Clock", 148.0, world_content, cx);
        let weather_tile = make_tile(2, WIDGET_WEATHER, "Weather", 122.0, weather_content, cx);
        let playing = self.playing_now(cx);
        let playing_content = div()
            .w_full()
            .children(cards::now_playing(
                &inks,
                flashrail_core::widgets::row::UNITS,
                &playing,
                crate::ui::media::unix_ms(),
            ))
            .into_any_element();
        let playing_tile =
            make_tile(3, WIDGET_PLAYING, "Now Playing", 96.0, playing_content, cx);

        let body = div()
            .id("widgets-board")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&scroll)
            .w_full()
            .p(px(16.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .w_full()
                    .flex_none()
                    .flex()
                    .gap(px(12.0))
                    .child(clock_tile)
                    .child(world_tile),
            )
            .child(div().w_full().flex_none().flex().gap(px(12.0)).child(weather_tile))
            .child(div().w_full().flex_none().flex().gap(px(12.0)).child(playing_tile));

        let settings_focused = focused == WIDGET_IDS.len();
        let chin = foot::spacer(foot::split_controls(
            &colours,
            ("widgets-foot", "widgets-keys"),
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(11.5))
                .text_color(if status_text.is_empty() {
                    colours.meta
                } else {
                    colours.danger_text
                })
                .child(if status_text.is_empty() {
                    "Tab selects · Enter adds to or removes from the row".to_string()
                } else {
                    status_text
                }),
            div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .child(
                        div()
                            .id("widgets-open-settings")
                            .h(px(foot::CAPSULE_CONTROL_HEIGHT))
                            .px(px(10.0))
                            .rounded(px(foot::CAPSULE_CONTROL_RADIUS))
                            .bg(if hovered_settings || settings_focused {
                                colours.hover
                            } else {
                                subtle_surface(&colours)
                            })
                            .border_1()
                            .border_color(if settings_focused {
                                focus_ring_border(&colours)
                            } else {
                                colours.hairline
                            })
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(colours.text)
                            .on_hover(cx.listener(|view, over: &bool, _, cx| {
                                guard("hover widgets settings", || {
                                    if let LauncherMode::Widgets(s) = &mut view.mode {
                                        s.hovered_settings = *over;
                                        cx.notify();
                                    }
                                })
                            }))
                            .on_click(cx.listener(|view, _: &ClickEvent, _, _| {
                                guard("click widgets settings", || {
                                    view.brain.open_settings(Some("widgets".to_string()));
                                })
                            }))
                            .child("Configure in Settings"),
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
                                    .child("Back"),
                            )
                            .children(chord_caps(&["Esc".to_string()], colours, CapSeat::Foot)),
                    ),
        ));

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

#[cfg(test)]
mod tests {
    use super::*;

    fn dates(year: i32, month: u32, day: u32, weekday: u8) -> Vec<u32> {
        days_around(year, month, day, weekday)
            .iter()
            .map(|(_, date)| *date)
            .collect()
    }

    #[test]
    fn the_days_around_today_run_across_the_ends_of_months() {
        assert_eq!(dates(2026, 12, 12, 6), [9, 10, 11, 12, 13, 14, 15]);
        assert_eq!(dates(2026, 12, 30, 3), [27, 28, 29, 30, 31, 1, 2]);
        assert_eq!(dates(2027, 1, 1, 5), [29, 30, 31, 1, 2, 3, 4]);
        assert_eq!(dates(2027, 3, 1, 1), [26, 27, 28, 1, 2, 3, 4]);
        assert_eq!(dates(2028, 2, 28, 1), [25, 26, 27, 28, 29, 1, 2], "a leap year");
        assert_eq!(dates(2027, 1, 4, 1), [1, 2, 3, 4, 5, 6, 7]);
    }

    #[test]
    fn today_keeps_its_weekday_in_the_middle() {
        let week: Vec<u8> = days_around(2026, 12, 12, 6)
            .iter()
            .map(|(weekday, _)| *weekday)
            .collect();
        assert_eq!(week, [3, 4, 5, 6, 0, 1, 2]);
    }
}
