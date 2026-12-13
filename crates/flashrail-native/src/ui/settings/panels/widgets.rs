//! The Widgets page: the launcher's row worked on in place ([`widget_stage`]), the switch that
//! shows it, then the gallery of every widget, or the settings of the one opened. Each widget's
//! settings start with the switch that puts it in the row, so it can be set up before it goes in.

use gpui_kit::{div, prelude::*, px, AnyElement, Context, Div, FontWeight, SharedString, Window};

use flashrail_core::widgets::row::{
    RowChange, CLOCK, FULL, MOST_CARDS, NOW_PLAYING, WEATHER, WORLD_CLOCK,
};

use crate::ui::guard::polled;
use crate::ui::settings::controls::{
    disclosure_group, disclosure_row, notice_banner, row, section, segmented, text_field, toggle,
    tray, SegmentedOption, ROW_PAD_X,
};
use crate::ui::settings::panels::widget_stage;
use crate::ui::settings::search::RowAnchor;
use crate::ui::settings::{PostSaveRefresh, SettingsView};

/// Parses and validates a latitude (`-90..=90`) or longitude (`-180..=180`) string.
pub fn parse_coordinate(raw: &str, is_latitude: bool) -> Result<f64, SharedString> {
    let trimmed = raw.trim();
    let value: f64 = trimmed.parse().map_err(|_| {
        SharedString::from(if is_latitude {
            "Enter a numeric latitude from -90 to 90."
        } else {
            "Enter a numeric longitude from -180 to 180."
        })
    })?;
    let limit = if is_latitude { 90.0 } else { 180.0 };
    if !value.is_finite() || value.abs() > limit {
        return Err(SharedString::from(if is_latitude {
            "A latitude runs from -90 to 90."
        } else {
            "A longitude runs from -180 to 180."
        }));
    }
    Ok(value)
}

/// The widget whose settings hold the row `anchor`.
pub fn widget_of(anchor: RowAnchor) -> Option<&'static str> {
    match anchor {
        RowAnchor::WidgetsClock => Some(CLOCK),
        RowAnchor::WidgetsWorldClock | RowAnchor::WidgetsWorldClockCities => Some(WORLD_CLOCK),
        RowAnchor::WidgetsWeather | RowAnchor::WidgetsWeatherPlace => Some(WEATHER),
        RowAnchor::WidgetsNowPlaying => Some(NOW_PLAYING),
        _ => None,
    }
}

/// How the page is laid out: its width, and whether its rows stack.
#[derive(Clone, Copy)]
struct Fit {
    narrow: bool,
    stacked: bool,
}

/// Renders the Widgets page, `across` wide.
pub fn render(
    view: &mut SettingsView,
    across: f32,
    narrow: bool,
    compact: bool,
    cx: &mut Context<SettingsView>,
) -> Div {
    let fit = Fit {
        narrow,
        stacked: narrow || compact,
    };
    let stage = widget_stage::stage(view, across, cx);
    let shown = shown_switch(view, fit, cx);
    let open = view.panels.widget_page.open.clone();
    let page = div().w_full().flex().flex_col().child(stage).child(shown);
    match open {
        Some(id) => page
            .child(opened_header(view, &id, cx))
            .child(tray(opened(view, &id, fit, cx), None, &view.tokens)),
        None => page.child(widget_stage::gallery(view, across, cx)),
    }
}

/// The Widgets step of the welcome: the row worked on in place, over FlashRail's own widgets or
/// the settings of the one just opened.
pub(crate) fn welcome(
    view: &mut SettingsView,
    across: f32,
    narrow: bool,
    compact: bool,
    cx: &mut Context<SettingsView>,
) -> Div {
    let fit = Fit {
        narrow,
        stacked: narrow || compact,
    };
    let page = div()
        .w_full()
        .flex()
        .flex_col()
        .child(widget_stage::stage(view, across, cx));
    match view.panels.widget_page.open.clone() {
        Some(id) => page
            .child(opened_header(view, &id, cx))
            .child(tray(opened(view, &id, fit, cx), None, &view.tokens)),
        None => page.child(widget_stage::own_widgets(view, across, cx)),
    }
}

fn shown_switch(view: &SettingsView, fit: Fit, cx: &mut Context<SettingsView>) -> Div {
    let weak = cx.entity().downgrade();
    let switch = toggle(
        "widgets-in-root",
        view.prefs.widgets.in_root,
        false,
        &view.tokens,
        move |next, _, cx| {
            let _ = weak.update(cx, |view, cx| {
                view.update_prefs(|p| p.widgets.in_root = next, cx);
            });
        },
    )
    .into_any_element();
    let shown = plain_row(
        view,
        "Show widgets",
        "Under the search field, until you type.",
        switch,
        fit.narrow,
    );
    section("In the launcher", None, vec![shown], &view.tokens)
}

/// A row with no anchor of its own.
fn plain_row(
    view: &SettingsView,
    title: impl Into<SharedString>,
    hint: impl Into<SharedString>,
    control: AnyElement,
    narrow: bool,
) -> AnyElement {
    row(
        None,
        None,
        None,
        None,
        title,
        Some(hint.into()),
        control,
        narrow,
        false,
        view.reduce_motion,
        false,
        &view.tokens,
    )
    .into_any_element()
}

/// The opened widget's name, where what it shows comes from, and the way back to the gallery.
fn opened_header(view: &SettingsView, id: &str, cx: &mut Context<SettingsView>) -> Div {
    let weak = cx.entity().downgrade();
    let installed = &view.panels.installed_widgets;
    let name = widget_stage::title(installed, id);
    let note = match id {
        WORLD_CLOCK => "Read from Windows' own time zones, with nothing sent anywhere.".to_string(),
        WEATHER => {
            "Only the place you name here is ever sent. FlashRail never asks Windows where you are."
                .to_string()
        }
        NOW_PLAYING => {
            "Whatever your keyboard's media keys control: Spotify, a video in a browser, most players."
                .to_string()
        }
        _ => widget_stage::about(installed, id),
    };
    div()
        .w_full()
        .mb(px(10.0))
        .pl(px(2.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(
            div()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .debug_selector(|| "widget-open-title".to_string())
                        .text_size(px(15.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(view.tokens.text_primary)
                        .child(name),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .line_height(px(16.0))
                        .text_color(view.tokens.text_muted)
                        .child(note),
                ),
        )
        .child(
            div().flex_none().child(view.panel_button("widgets-back", "All widgets", move |_, cx| {
                let _ = weak.update(cx, |view, cx| {
                    view.panels.widget_page.open = None;
                    cx.notify();
                });
            })),
        )
}

/// The switch that puts the widget `id` in the row, or takes it out.
fn row_switch(view: &SettingsView, id: &str, cx: &mut Context<SettingsView>) -> (AnyElement, bool) {
    let cards = view.prefs.widgets.row_or_pins();
    let on = cards.iter().any(|card| card.id == id);
    let shut = !on && cards.len() >= MOST_CARDS;
    let weak = cx.entity().downgrade();
    let widget = id.to_string();
    let probe = id.to_string();
    let switch = div()
        .debug_selector(move || format!("widget-switch-{probe}"))
        .child(toggle(
            SharedString::from(format!("widget-switch-{id}")),
            on,
            shut,
            &view.tokens,
            move |next, _, cx| {
                let change = if next {
                    RowChange::Place(widget.clone())
                } else {
                    RowChange::Remove(widget.clone())
                };
                let _ = weak.update(cx, |view, cx| widget_stage::change_row(view, &change, cx));
            },
        ))
        .into_any_element();
    (switch, shut)
}

/// The first row of a widget's settings: whether it is in the launcher's row, and when it cannot
/// go in, why.
fn in_row(
    view: &SettingsView,
    id: &str,
    anchor: Option<RowAnchor>,
    hint: &str,
    fit: Fit,
    cx: &mut Context<SettingsView>,
) -> AnyElement {
    let (switch, shut) = row_switch(view, id, cx);
    let hint = SharedString::from(if shut { FULL } else { hint }.to_string());
    match anchor {
        Some(anchor) => view
            .row_anchor(anchor, "In your row", Some(hint), switch, fit.narrow, false)
            .into_any_element(),
        None => row(
            None,
            None,
            None,
            None,
            "In your row",
            Some(hint),
            switch,
            fit.narrow,
            false,
            view.reduce_motion,
            false,
            &view.tokens,
        )
        .into_any_element(),
    }
}

/// The settings of the widget `id`.
fn opened(
    view: &SettingsView,
    id: &str,
    fit: Fit,
    cx: &mut Context<SettingsView>,
) -> Vec<AnyElement> {
    match id {
        CLOCK => clock(view, fit, cx),
        WORLD_CLOCK => world_clock(view, fit, cx),
        WEATHER => weather(view, fit, cx),
        NOW_PLAYING => vec![in_row(
            view,
            NOW_PLAYING,
            Some(RowAnchor::WidgetsNowPlaying),
            "The song or video that is on. Enter plays and pauses it.",
            fit,
            cx,
        )],
        _ => extension(view, id, fit, cx),
    }
}

fn clock(view: &SettingsView, fit: Fit, cx: &mut Context<SettingsView>) -> Vec<AnyElement> {
    let anchor = Some(RowAnchor::WidgetsClock);
    let first = in_row(view, CLOCK, anchor, "The time and date here.", fit, cx);
    let weak = cx.entity().downgrade();
    let seconds = toggle(
        "widgets-clock-seconds",
        view.prefs.widgets.seconds,
        false,
        &view.tokens,
        move |next, _, cx| {
            let _ = weak.update(cx, |view, cx| {
                view.update_prefs(|p| p.widgets.seconds = next, cx);
                widget_stage::arm_tick(view, cx);
            });
        },
    )
    .into_any_element();
    let seconds = plain_row(
        view,
        "Count the seconds",
        "The launcher redraws every second while it is open.",
        seconds,
        fit.narrow,
    );
    vec![first, seconds]
}

fn world_clock(
    view: &SettingsView,
    fit: Fit,
    cx: &mut Context<SettingsView>,
) -> Vec<AnyElement> {
    let anchor = Some(RowAnchor::WidgetsWorldClock);
    let first = in_row(view, WORLD_CLOCK, anchor, "The time in other cities.", fit, cx);
    let adding = cx.entity().downgrade();
    let field = div()
        .when(fit.stacked, |this| this.w_full())
        .when(!fit.stacked, |this| this.w(px(320.0)))
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(div().flex_1().min_w_0().child(text_field(
            "widgets-city-input",
            &view.panels.widget_city_input,
            false,
            false,
            None,
            None,
            &view.tokens,
            None,
        )))
        .child(
            view.panel_button("widgets-city-add", "Add", move |window, cx| {
                let _ = adding.update(cx, |view, cx| add_city(view, window, cx));
            }),
        )
        .into_any_element();
    let cities = view.row_anchor(
        RowAnchor::WidgetsWorldClockCities,
        "Cities",
        Some("A city or time zone, like Tokyo, Paris or Eastern.".into()),
        field,
        fit.stacked,
        false,
    );
    let mut rows = vec![first, cities.into_any_element()];
    for (at, city) in view.prefs.widgets.clocks.iter().enumerate() {
        let removing = cx.entity().downgrade();
        let gone = city.clone();
        let remove = view
            .panel_button(("widgets-city-remove", at), "Remove", move |_, cx| {
                let _ = removing.update(cx, |view, cx| {
                    view.update_prefs_and_refresh(
                        |p| p.widgets.clocks.retain(|one| *one != gone),
                        PostSaveRefresh::Widgets,
                        cx,
                    );
                });
            })
            .into_any_element();
        let line = widget_stage::city_line(view, city);
        rows.push(plain_row(view, city.clone(), line, remove, fit.narrow));
    }
    rows
}

/// Adds the typed city to the world clock, once.
pub(crate) fn add_city(
    view: &mut SettingsView,
    window: &mut Window,
    cx: &mut Context<SettingsView>,
) {
    let field = view.panels.widget_city_input.clone();
    let city = field.read(cx).value().trim().to_string();
    if city.is_empty() {
        return;
    }
    field.update(cx, |field, cx| field.set_value("", window, cx));
    view.update_prefs_and_refresh(
        |p| {
            let held = &mut p.widgets.clocks;
            if !held.iter().any(|one| one.eq_ignore_ascii_case(&city)) {
                held.push(city);
            }
        },
        PostSaveRefresh::Widgets,
        cx,
    );
}

fn weather(view: &SettingsView, fit: Fit, cx: &mut Context<SettingsView>) -> Vec<AnyElement> {
    let t = view.tokens;
    let anchor = Some(RowAnchor::WidgetsWeather);
    let first = in_row(
        view,
        WEATHER,
        anchor,
        "The sky now, and the next few hours when it is wide enough.",
        fit,
        cx,
    );
    let place = &view.prefs.widgets.place;
    let summary = match (place.name.trim(), place.region.trim()) {
        ("", _) => "Type a city and press Enter.".to_string(),
        (name, "") => format!("Showing {name}."),
        (name, region) => format!("Showing {name}, {region}."),
    };
    let finding = cx.entity().downgrade();
    let finder = div()
        .when(fit.stacked, |this| this.w_full())
        .when(!fit.stacked, |this| this.w(px(320.0)))
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(div().debug_selector(|| "widgets-weather-search".to_string()).flex_1().min_w_0().child(text_field(
            "widgets-weather-search",
            &view.panels.weather_search_input,
            false,
            false,
            None,
            None,
            &t,
            None,
        )))
        .child(
            view.panel_button("widgets-weather-find", "Find", move |window, cx| {
                let _ = finding.update(cx, |view, cx| find_place(view, window, cx));
            }),
        )
        .into_any_element();
    let place_row = view.row_anchor(
        RowAnchor::WidgetsWeatherPlace,
        "Location",
        Some(summary.into()),
        finder,
        fit.stacked,
        false,
    );
    let failed = view.panels.weather_error.clone().map(|why| {
        div()
            .w_full()
            .px(px(ROW_PAD_X))
            .pb(px(12.0))
            .child(notice_banner(why, true, &t))
    });
    let place_block = div().w_full().flex().flex_col().child(place_row).children(failed);

    let open = view.panels.widget_page.coordinates || view.panels.weather_dirty;
    let disclosing = cx.entity().downgrade();
    let by_hand = div()
        .w_full()
        .flex()
        .flex_col()
        .child(disclosure_row(
            "widgets-coordinates",
            "Enter coordinates instead",
            None,
            open,
            &t,
            move |_, cx| {
                let _ = disclosing.update(cx, |view, cx| {
                    view.panels.widget_page.coordinates = !open;
                    cx.notify();
                });
            },
        ))
        .when(open, |this| {
            this.child(disclosure_group(vec![coordinates(view, fit, cx)], &t))
        });

    let scales = [("f", "Fahrenheit"), ("c", "Celsius")].map(|(value, label)| SegmentedOption {
        value: value.into(),
        label: label.into(),
    });
    let scaling = cx.entity().downgrade();
    let scale = segmented(
        "widgets-weather-unit",
        &scales,
        if view.prefs.widgets.fahrenheit { "f" } else { "c" },
        false,
        &t,
        move |chosen, _, cx| {
            let fahrenheit = chosen.as_ref() != "c";
            let _ = scaling.update(cx, |view, cx| {
                view.update_prefs_and_refresh(
                    |p| p.widgets.fahrenheit = fahrenheit,
                    PostSaveRefresh::Widgets,
                    cx,
                );
            });
        },
    )
    .into_any_element();
    let scale = plain_row(
        view,
        "Temperature",
        "For the weather widget only.",
        scale,
        fit.narrow,
    );
    vec![
        first,
        place_block.into_any_element(),
        by_hand.into_any_element(),
        scale,
    ]
}

/// The name, latitude and longitude fields, and Apply once one is edited.
fn coordinates(view: &SettingsView, fit: Fit, cx: &mut Context<SettingsView>) -> AnyElement {
    let t = view.tokens;
    let applying = cx.entity().downgrade();
    let number = |id: &'static str, input| {
        div()
            .when(fit.stacked, |this| this.w_full())
            .when(!fit.stacked, |this| this.w(px(120.0)))
            .child(text_field(id, input, true, false, None, None, &t, None))
    };
    div()
        .w_full()
        .px(px(ROW_PAD_X))
        .py(px(8.0))
        .flex()
        .when(fit.stacked, |this| this.flex_col())
        .items_center()
        .gap(px(8.0))
        .child(div().flex_1().min_w_0().w_full().child(text_field(
            "widgets-place-name",
            &view.panels.weather_name_input,
            false,
            false,
            None,
            None,
            &t,
            None,
        )))
        .child(number("widgets-place-lat", &view.panels.weather_lat_input))
        .child(number("widgets-place-lon", &view.panels.weather_lon_input))
        .when(view.panels.weather_dirty, |this| {
            this.child(
                view.panel_button("widgets-place-apply", "Apply", move |_, cx| {
                    let _ = applying.update(cx, |view, cx| view.flush_weather_place(cx));
                }),
            )
        })
        .into_any_element()
}

/// Looks the typed city up and makes it the weather's place, or says why it could not.
pub(crate) fn find_place(
    view: &mut SettingsView,
    window: &mut Window,
    cx: &mut Context<SettingsView>,
) {
    let typed = view.panels.weather_search_input.read(cx).value().trim().to_string();
    if typed.is_empty() {
        return;
    }
    let brain = view.brain.clone();
    let handle = window.window_handle();
    cx.spawn(async move |weak, cx| {
        polled("settings weather find place", async move {
            let answer = brain.find_place(typed).await;
            let _ = cx.update_window(handle, |_, window, cx| {
                let _ = weak.update(cx, |view, cx| match answer {
                    Ok(found) => {
                        view.panels.weather_error = None;
                        view.panels.weather_dirty = false;
                        view.panels
                            .weather_search_input
                            .update(cx, |field, cx| field.set_value("", window, cx));
                        view.update_prefs_and_refresh(
                            |p| p.widgets.place = found,
                            PostSaveRefresh::Widgets,
                            cx,
                        );
                        let prefs = view.prefs.clone();
                        view.panels.sync_from_prefs(&prefs, window, cx);
                    }
                    Err(why) => {
                        view.panels.weather_error = Some(why.into());
                        cx.notify();
                    }
                });
            });
        })
        .await
    })
    .detach();
}

fn extension(
    view: &SettingsView,
    id: &str,
    fit: Fit,
    cx: &mut Context<SettingsView>,
) -> Vec<AnyElement> {
    let installed = &view.panels.installed_widgets;
    let Some(record) = installed.iter().find(|record| record.id == id) else {
        return Vec::new();
    };
    let first = in_row(view, id, None, &record.description, fit, cx);
    let weak = cx.entity().downgrade();
    let section_id = format!("extensions:{}", record.extension);
    let button = view
        .panel_button("widgets-extension", "Open", move |window, cx| {
            let _ = weak.update(cx, |view, cx| {
                view.navigate_deep_link(&section_id, window, cx)
            });
        })
        .into_any_element();
    let settings = plain_row(
        view,
        "Extension settings",
        "Its options, permissions and shortcuts.",
        button,
        fit.narrow,
    );
    vec![first, settings]
}
