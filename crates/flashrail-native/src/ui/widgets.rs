//! Embedded native GPUI **Widgets** board (`flashrail:widgets`) and compact
//! **Launcher Chin Strip** (`footer-widgets`).
//!
//! Renders the 3 built-in widgets (`clock`, `worldclock`, `weather`) in a
//! 2-column glass tile board with per-tile Pin/Unpin controls and full keyboard
//! navigation (`Tab` / arrows / `Enter` / `Space`), plus compact pinned readouts
//! in the launcher footer chin. The visible-only tick task is owned by
//! [`WidgetsCache`] and dropped immediately on `put_away` so a hidden launcher
//! never wakes the machine or makes network calls.

use std::time::Duration;

use flashrail_core::launcher::keys::KeyInput;
use flashrail_core::preferences::Widgets as WidgetsPrefs;
use flashrail_core::weather::Weather;
use flashrail_core::zones::Reading;
use gpui_kit::{
    canvas, div, hsla, point, prelude::*, px, relative, AnyElement, ClickEvent, Context,
    FontWeight, Hsla, PathBuilder, SharedString, Task, Window,
};

use crate::ui::guard::{guard, polled};
use crate::ui::launcher::{chord_caps, LauncherMode, LauncherView, RowColours, CHIN_HEIGHT};

pub const WIDGET_CLOCK: &str = "clock";
pub const WIDGET_WORLD: &str = "worldclock";
pub const WIDGET_WEATHER: &str = "weather";

const WIDGET_IDS: [&str; 3] = [WIDGET_CLOCK, WIDGET_WORLD, WIDGET_WEATHER];

/// Shared live widget data held on [`LauncherView`] so both the footer chin
/// strip and the embedded Widgets board read the exact same readings.
#[derive(Default)]
pub struct WidgetsCache {
    pub prefs: WidgetsPrefs,
    pub world: Vec<(String, Option<Reading>)>,
    pub weather: Option<Result<Weather, String>>,
    pub weather_loading: bool,
    pub tick_gen: u64,
    pub tick_task: Option<Task<()>>,
    pub data_gen: u64,
    pub pin_gen: u64,
    pub last_world_minute: Option<u32>,
}

/// Interactive hover/keyboard focus state while [`LauncherMode::Widgets`] is open.
/// `focused`: `0` = Clock, `1` = World Clock, `2` = Weather, `3` = Configure in Settings.
#[derive(Default)]
pub struct WidgetsBoardState {
    pub focused: usize,
    pub hovered_tile: Option<&'static str>,
    pub hovered_pin: Option<&'static str>,
    pub hovered_settings: bool,
}

/// Snapshot of local wall-clock time computed without external timezone crates.
pub struct LocalNow {
    pub time_short: String,
    pub time_with_seconds: String,
    pub date_label: String,
    pub day_progress: f32,
    pub minute_of_day: u32,
    pub seconds_to_next_minute: u64,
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
        day_progress: (minute_of_day as f32 / 1440.0).clamp(0.0, 1.0),
        minute_of_day,
        seconds_to_next_minute: (60u64.saturating_sub(sec as u64)).max(1),
    }
}

#[cfg(not(windows))]
pub fn local_now() -> LocalNow {
    LocalNow {
        time_short: "12:00 PM".into(),
        time_with_seconds: "12:00:00 PM".into(),
        date_label: "Today".into(),
        day_progress: 0.5,
        minute_of_day: 720,
        seconds_to_next_minute: 60,
    }
}

/// Weather icon kind for monochrome vector rendering (never full-color Windows emoji).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WeatherKind {
    Sun,
    Moon,
    PartlyCloudy,
    Cloud,
    Fog,
    Rain,
    Snow,
    Storm,
}

/// Maps WMO weather interpretation codes to a concise condition word and vector glyph kind.
pub fn weather_words(code: u8, is_day: bool) -> (&'static str, WeatherKind) {
    match code {
        0 => (
            if is_day { "Clear" } else { "Clear night" },
            if is_day {
                WeatherKind::Sun
            } else {
                WeatherKind::Moon
            },
        ),
        1..=3 => ("Partly cloudy", WeatherKind::PartlyCloudy),
        45 | 48 => ("Fog", WeatherKind::Fog),
        51..=57 => ("Drizzle", WeatherKind::Rain),
        61..=67 | 80..=82 => ("Rain", WeatherKind::Rain),
        71..=77 | 85..=86 => ("Snow", WeatherKind::Snow),
        95..=99 => ("Thunderstorm", WeatherKind::Storm),
        _ => ("Cloudy", WeatherKind::Cloud),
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

/// Crisp monochrome vector weather glyph matching Spectral Monochrome Dark & Frost Light.
fn weather_glyph(kind: WeatherKind, size: f32, colour: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let unit = bounds.size.width / 16.0;
            let at = |x: f32, y: f32| point(bounds.origin.x + unit * x, bounds.origin.y + unit * y);
            let mut b = PathBuilder::stroke(unit * 1.45);
            let draw_cloud = |b: &mut PathBuilder, dy: f32| {
                b.move_to(at(3.6, 11.4 + dy));
                b.line_to(at(12.4, 11.4 + dy));
                b.line_to(at(14.0, 9.8 + dy));
                b.line_to(at(14.0, 8.0 + dy));
                b.line_to(at(12.2, 6.4 + dy));
                b.line_to(at(10.4, 4.2 + dy));
                b.line_to(at(7.2, 4.2 + dy));
                b.line_to(at(5.6, 6.4 + dy));
                b.line_to(at(3.8, 6.6 + dy));
                b.line_to(at(2.2, 8.2 + dy));
                b.line_to(at(2.2, 10.0 + dy));
                b.close();
            };
            match kind {
                WeatherKind::Sun => {
                    b.move_to(at(6.2, 4.8));
                    b.line_to(at(9.8, 4.8));
                    b.line_to(at(11.2, 6.2));
                    b.line_to(at(11.2, 9.8));
                    b.line_to(at(9.8, 11.2));
                    b.line_to(at(6.2, 11.2));
                    b.line_to(at(4.8, 9.8));
                    b.line_to(at(4.8, 6.2));
                    b.close();
                    for (x1, y1, x2, y2) in [
                        (8.0, 1.6, 8.0, 3.2),
                        (8.0, 12.8, 8.0, 14.4),
                        (1.6, 8.0, 3.2, 8.0),
                        (12.8, 8.0, 14.4, 8.0),
                        (3.4, 3.4, 4.5, 4.5),
                        (11.5, 11.5, 12.6, 12.6),
                        (12.6, 3.4, 11.5, 4.5),
                        (4.5, 11.5, 3.4, 12.6),
                    ] {
                        b.move_to(at(x1, y1));
                        b.line_to(at(x2, y2));
                    }
                }
                WeatherKind::Moon => {
                    b.move_to(at(10.8, 2.8));
                    b.line_to(at(6.8, 3.8));
                    b.line_to(at(4.2, 6.8));
                    b.line_to(at(4.4, 10.6));
                    b.line_to(at(7.4, 13.0));
                    b.line_to(at(11.6, 12.4));
                    b.line_to(at(13.0, 10.4));
                    b.line_to(at(9.8, 10.2));
                    b.line_to(at(8.0, 8.2));
                    b.line_to(at(8.4, 5.2));
                    b.close();
                }
                WeatherKind::PartlyCloudy => {
                    // Sun rays peeking top-left + cloud in front.
                    b.move_to(at(5.0, 1.8));
                    b.line_to(at(5.0, 3.2));
                    b.move_to(at(1.8, 5.0));
                    b.line_to(at(3.2, 5.0));
                    b.move_to(at(2.6, 2.6));
                    b.line_to(at(3.6, 3.6));
                    b.move_to(at(4.0, 5.4));
                    b.line_to(at(4.8, 4.0));
                    b.line_to(at(6.8, 4.0));
                    draw_cloud(&mut b, 1.4);
                }
                WeatherKind::Cloud => {
                    draw_cloud(&mut b, 0.4);
                }
                WeatherKind::Fog => {
                    for y in [4.5, 8.0, 11.5] {
                        b.move_to(at(2.4, y));
                        b.line_to(at(13.6, y));
                    }
                }
                WeatherKind::Rain => {
                    draw_cloud(&mut b, -1.2);
                    for x in [5.2, 8.4, 11.4] {
                        b.move_to(at(x, 11.6));
                        b.line_to(at(x - 1.0, 14.2));
                    }
                }
                WeatherKind::Snow => {
                    draw_cloud(&mut b, -1.2);
                    for x in [5.0, 8.2, 11.4] {
                        b.move_to(at(x, 12.0));
                        b.line_to(at(x, 14.0));
                        b.move_to(at(x - 1.0, 13.0));
                        b.line_to(at(x + 1.0, 13.0));
                    }
                }
                WeatherKind::Storm => {
                    draw_cloud(&mut b, -1.4);
                    b.move_to(at(8.6, 10.6));
                    b.line_to(at(6.6, 13.0));
                    b.line_to(at(8.8, 13.0));
                    b.line_to(at(7.4, 15.2));
                }
            }
            if let Ok(path) = b.build() {
                window.paint_path(path, colour);
            }
        },
    )
    .size(px(size))
    .flex_none()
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

    /// Loads widget preferences and refreshes live World Clock + Weather readings
    /// strictly while the launcher is visible (`view.up`). Skips redundant weather
    /// network fetches when place & unit have not changed and a reading is already cached.
    pub fn refresh_widgets(&mut self, cx: &mut Context<Self>) {
        self.widgets.data_gen = self.widgets.data_gen.wrapping_add(1);
        let gen = self.widgets.data_gen;
        let prefs_ans = self.brain.widgets_prefs();
        cx.spawn(async move |view, cx| {
            polled("load widgets prefs", async move {
                let prefs = prefs_ans.await;
                let _ = view.update(cx, |view, cx| {
                    if view.widgets.data_gen != gen {
                        return;
                    }
                    view.widgets.prefs = prefs;
                    let on_board = matches!(view.mode, LauncherMode::Widgets(_));
                    let wants_world = on_board
                        || view.widgets.prefs.pinned.iter().any(|p| p == WIDGET_WORLD);
                    let wants_weather = on_board
                        || view.widgets.prefs.pinned.iter().any(|p| p == WIDGET_WEATHER);
                    if view.up {
                        if wants_world {
                            view.refresh_world_clocks(cx);
                        }
                        if wants_weather {
                            // Core `Forecast::at` caches by lat/lon+unit for 10 min and retries errors.
                            view.refresh_weather(cx);
                        }
                        view.arm_widgets_tick(cx);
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
        let has_clock = on_board
            || self
                .widgets
                .prefs
                .pinned
                .iter()
                .any(|p| p == WIDGET_CLOCK || p == WIDGET_WORLD);
        if !self.up || !has_clock {
            return;
        }
        let tick_gen = self.widgets.tick_gen;
        let now = local_now();
        let wait = if self.widgets.prefs.seconds
            && (on_board || self.widgets.prefs.pinned.iter().any(|p| p == WIDGET_CLOCK))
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
                    if (on_board || view.widgets.prefs.pinned.iter().any(|p| p == WIDGET_WORLD))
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
                        (s.focused + 3) % 4
                    } else {
                        (s.focused + 1) % 4
                    };
                    cx.notify();
                }
                true
            }
            "ArrowRight" | "ArrowDown" if plain => {
                if let LauncherMode::Widgets(s) = &mut self.mode {
                    s.focused = (s.focused + 1) % 4;
                    cx.notify();
                }
                true
            }
            "ArrowLeft" | "ArrowUp" if plain => {
                if let LauncherMode::Widgets(s) = &mut self.mode {
                    s.focused = (s.focused + 3) % 4;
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

    /// Compact pinned-widget strip rendered inside the launcher footer chin (`footer-widgets`).
    pub(crate) fn render_widgets_chin(&self, colours: RowColours) -> Option<AnyElement> {
        if self.widgets.prefs.pinned.is_empty() {
            return None;
        }
        let now = local_now();
        let mut items: Vec<AnyElement> = Vec::new();
        for id in &self.widgets.prefs.pinned {
            let piece: Option<AnyElement> = match id.as_str() {
                WIDGET_CLOCK => {
                    let time_str = if self.widgets.prefs.seconds {
                        now.time_with_seconds.clone()
                    } else {
                        now.time_short.clone()
                    };
                    Some(
                        div()
                            .flex_none()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(colours.text)
                            .whitespace_nowrap()
                            .child(time_str)
                            .into_any_element(),
                    )
                }
                WIDGET_WORLD => {
                    if self.widgets.world.is_empty() {
                        Some(
                            div()
                                .flex_none()
                                .text_size(px(11.0))
                                .text_color(colours.meta)
                                .whitespace_nowrap()
                                .child("No cities")
                                .into_any_element(),
                        )
                    } else {
                        let summary = self
                            .widgets
                            .world
                            .iter()
                            .take(2)
                            .map(|(city, reading)| {
                                let t = reading
                                    .as_ref()
                                    .map(|r| r.clock.as_str())
                                    .unwrap_or("-");
                                format!("{city} {t}")
                            })
                            .collect::<Vec<_>>()
                            .join(" · ");
                        Some(
                            div()
                                .max_w(px(190.0))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_size(px(11.0))
                                .text_color(colours.meta)
                                .child(summary)
                                .into_any_element(),
                        )
                    }
                }
                WIDGET_WEATHER => match &self.widgets.weather {
                    Some(Ok(w)) => {
                        let (_, kind) = weather_words(w.code, w.is_day);
                        Some(
                            div()
                                .flex_none()
                                .flex()
                                .items_center()
                                .gap(px(4.0))
                                .text_size(px(11.5))
                                .text_color(colours.text)
                                .whitespace_nowrap()
                                .child(weather_glyph(kind, 13.0, colours.meta))
                                .child(format!("{:.0}°{}", w.temperature.round(), w.unit))
                                .into_any_element(),
                        )
                    }
                    _ => Some(
                        div()
                            .flex_none()
                            .text_size(px(11.0))
                            .text_color(colours.meta)
                            .whitespace_nowrap()
                            .child(if self.widgets.weather_loading {
                                "Weather..."
                            } else {
                                "Set city"
                            })
                            .into_any_element(),
                    ),
                },
                _ => None,
            };

            if let Some(el) = piece {
                if !items.is_empty() {
                    items.push(
                        div()
                            .w(px(1.0))
                            .h(px(11.0))
                            .flex_none()
                            .bg(colours.hairline)
                            .into_any_element(),
                    );
                }
                items.push(el);
            }
        }

        if items.is_empty() {
            return None;
        }

        Some(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .px(px(9.0))
                .h(px(23.0))
                .rounded(px(6.0))
                .bg(subtle_surface(&colours))
                .border_1()
                .border_color(colours.hairline)
                .children(items)
                .into_any_element(),
        )
    }

    pub(crate) fn render_widgets_board(
        &mut self,
        colours: RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (focused, hovered_tile, hovered_pin, hovered_settings) = match &self.mode {
            LauncherMode::Widgets(s) => {
                (s.focused, s.hovered_tile, s.hovered_pin, s.hovered_settings)
            }
            _ => return div().into_any_element(),
        };
        let now = local_now();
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
                                            .child("Pinned"),
                                    )
                                })
                                .when(!pinned && (tile_hov || pin_hov || is_focused), |r| {
                                    r.child(
                                        div()
                                            .text_size(px(10.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(colours.text)
                                            .child("Pin"),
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
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(px(28.0))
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
            .child(
                div()
                    .mt(px(4.0))
                    .w_full()
                    .h(px(3.5))
                    .rounded(px(2.0))
                    .bg(subtle_surface(&colours))
                    .overflow_hidden()
                    .child(
                        div()
                            .w(relative(now.day_progress.clamp(0.02, 1.0)))
                            .h_full()
                            .rounded(px(2.0))
                            .bg(colours.accent),
                    ),
            )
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
                                .text_size(px(13.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(colours.text)
                                .child(city.clone()),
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
                let (word, kind) = weather_words(w.code, w.is_day);
                div()
                    .w_full()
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
                            .child(weather_glyph(kind, 18.0, colours.text))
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
                    )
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

        let body = div()
            .id("widgets-board")
            .flex_1()
            .min_h_0()
            .w_full()
            .p(px(16.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .w_full()
                    .flex()
                    .gap(px(12.0))
                    .child(clock_tile)
                    .child(world_tile),
            )
            .child(div().w_full().flex().gap(px(12.0)).child(weather_tile));

        let settings_focused = focused == 3;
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
                        "Tab selects · Enter pins to footer".to_string()
                    } else {
                        status_text
                    }),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .child(
                        div()
                            .id("widgets-open-settings")
                            .h(px(24.0))
                            .px(px(9.0))
                            .rounded(px(6.0))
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
