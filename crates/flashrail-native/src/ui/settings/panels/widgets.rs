//! Widgets Settings panel: the widget row's switch, then one section per built-in widget (`Clock`,
//! `World clock`, `Weather`) with geocoder lookup, direct latitude/longitude
//! validation (`-90..=90`, `-180..=180`), and Fahrenheit/Celsius switcher, then the widgets
//! installed extensions bring, each with a switch putting it in the row.

use gpui_kit::{
    div, prelude::*, px, AnyElement, AppContext, Context, Div, FontWeight, SharedString,
};

use crate::ui::guard::polled;
use crate::ui::settings::controls::{
    editable_list, notice_banner, section, segmented, text_field, toggle, SegmentedOption,
    ROW_PAD_X,
};
use crate::ui::settings::search::RowAnchor;
use crate::ui::settings::SettingsView;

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

/// Puts the built-in widget `pin` (`clock`, `worldclock`, `weather`) in the launcher's widget
/// row or takes it out, making room as the row does; `pinned` follows the row.
fn pin_widget(widgets: &mut flashrail_core::preferences::Widgets, pin: &str, on: bool) {
    if let Some(card) = flashrail_core::widgets::row::built_in_of_pin(pin) {
        place_card(widgets, card, on);
    }
}

/// Puts the card `id` in the launcher's widget row or takes it out, making room as the row does.
fn place_card(widgets: &mut flashrail_core::preferences::Widgets, id: &str, on: bool) {
    use flashrail_core::widgets::row::RowChange;
    let change = if on {
        RowChange::Place(id.to_string())
    } else {
        RowChange::Remove(id.to_string())
    };
    if let Ok(row) = change.apply(&widgets.row_or_pins()) {
        widgets.set_row(row);
    }
}

/// Whether the card `id` is in the row.
fn in_row(widgets: &flashrail_core::preferences::Widgets, id: &str) -> bool {
    widgets.row_or_pins().iter().any(|card| card.id == id)
}

/// What an extension widget's row says beneath its name: its extension and what it shows.
fn widget_line(record: &flashrail_core::widgets::installed::WidgetRecord) -> String {
    let from = if record.extension_title.is_empty() {
        record.extension.as_str()
    } else {
        record.extension_title.as_str()
    };
    if record.description.is_empty() {
        format!("From {from}.")
    } else {
        format!("{}. From {from}.", record.description.trim_end_matches('.'))
    }
}

/// The section of extensions' widgets: one switch each putting it in the row.
fn extension_section(
    view: &SettingsView,
    narrow: bool,
    cx: &mut Context<SettingsView>,
) -> AnyElement {
    let t = view.tokens;
    let w = &view.prefs.widgets;
    let rows: Vec<AnyElement> = if view.panels.installed_widgets.is_empty() {
        vec![crate::ui::settings::controls::row(
            None,
            None,
            None,
            None,
            "None installed",
            Some("Extensions from the Store that come with widgets add them here.".into()),
            div().into_any_element(),
            narrow,
            false,
            view.reduce_motion,
            false,
            &t,
        )
        .into_any_element()]
    } else {
        view.panels
            .installed_widgets
            .iter()
            .map(|record| {
                let on = in_row(w, &record.id);
                let id = record.id.clone();
                let probe = format!("widgets-ext-{}", record.id);
                let entity = cx.entity().downgrade();
                crate::ui::settings::controls::row(
                    None,
                    None,
                    None,
                    None,
                    record.title.clone(),
                    Some(in_row_words(w, on, &widget_line(record)).into()),
                    div()
                        .debug_selector(move || probe.clone())
                        .child(toggle(
                            SharedString::from(format!("widgets-ext-{}", record.id)),
                            on,
                            !on && row_full(w),
                            &t,
                            move |next, _, cx| {
                                if let Some(v) = entity.upgrade() {
                                    let id = id.clone();
                                    v.update(cx, |view, cx| {
                                        view.update_prefs(
                                            |p| place_card(&mut p.widgets, &id, next),
                                            cx,
                                        );
                                    });
                                }
                            },
                        ))
                        .into_any_element(),
                    narrow,
                    false,
                    view.reduce_motion,
                    false,
                    &t,
                )
                .into_any_element()
            })
            .collect()
    };
    section("From extensions", None, rows, &t).into_any_element()
}

/// Whether the widget row has no room for another card (four already).
fn row_full(widgets: &flashrail_core::preferences::Widgets) -> bool {
    widgets.row_or_pins().len() >= flashrail_core::widgets::row::MOST_CARDS
}

/// What a widget's "In root search" row says: its own words, or why it cannot be added now.
fn in_row_words(widgets: &flashrail_core::preferences::Widgets, on: bool, own: &str) -> String {
    if !on && row_full(widgets) {
        flashrail_core::widgets::row::FULL.to_string()
    } else {
        own.to_string()
    }
}

/// Renders the Widgets panel with all 5 `RowAnchor`s painted cleanly.
pub fn render(
    view: &SettingsView,
    narrow: bool,
    compact: bool,
    cx: &mut Context<SettingsView>,
) -> Div {
    let t = view.tokens;
    let w = &view.prefs.widgets;
    let clock_pinned = w.pinned.iter().any(|p| p == "clock");
    let world_pinned = w.pinned.iter().any(|p| p == "worldclock");
    let weather_pinned = w.pinned.iter().any(|p| p == "weather");

    // ------------------------------------------------------------------- Clock
    let e_clock = cx.entity().downgrade();
    let clock_row = view.row_anchor(
        RowAnchor::WidgetsClock,
        "Clock",
        Some(in_row_words(w, clock_pinned, "Show the local time in root search.").into()),
        toggle(
            "widgets-pin-clock",
            clock_pinned,
            !clock_pinned && row_full(w),
            &t,
            move |next, _, cx| {
                if let Some(v) = e_clock.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| pin_widget(&mut p.widgets, "clock", next), cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let e_secs = cx.entity().downgrade();
    let seconds_row = crate::ui::settings::controls::row(
        None,
        None,
        None,
        None,
        "Count the seconds",
        Some("Off by default to avoid redrawing the launcher every second while open.".into()),
        toggle(
            "widgets-clock-seconds",
            w.seconds,
            !clock_pinned,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_secs.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.widgets.seconds = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
        view.reduce_motion,
        !clock_pinned,
        &t,
    );

    let clock_section = section(
        "Clock",
        Some("Local date and time, in the launcher's widget row.".into()),
        vec![clock_row.into_any_element(), seconds_row.into_any_element()],
        &t,
    );

    // ------------------------------------------------------------- World clock
    let e_world = cx.entity().downgrade();
    let world_row = view.row_anchor(
        RowAnchor::WidgetsWorldClock,
        "World clock",
        Some(
            in_row_words(
                w,
                world_pinned,
                "Show clocks for other cities in root search, from your PC's own Windows time zones.",
            )
            .into(),
        ),
        toggle(
            "widgets-pin-worldclock",
            world_pinned,
            !world_pinned && row_full(w),
            &t,
            move |next, _, cx| {
                if let Some(v) = e_world.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(
                            |p| pin_widget(&mut p.widgets, "worldclock", next),
                            cx,
                        );
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let e_city_add = cx.entity().downgrade();
    let e_city_rm = cx.entity().downgrade();
    let cities_header = view.row_anchor(
        RowAnchor::WidgetsWorldClockCities,
        "World clock cities",
        Some("Type city or zone names Windows recognizes (e.g. Tokyo, Paris, Eastern).".into()),
        div()
            .when(narrow || compact, |this| this.w_full())
            .when(!(narrow || compact), |this| this.w(px(280.0)))
            .child(text_field(
                "widgets-city-input",
                &view.panels.widget_city_input,
                false,
                !world_pinned,
                None,
                None,
                &t,
                None,
            ))
            .into_any_element(),
        narrow || compact,
        !world_pinned,
    );
    let cities_list = if world_pinned {
        div()
            .w_full()
            .px(px(ROW_PAD_X))
            .pb(px(14.0))
            .child(editable_list(
                "widgets-world-cities",
                &w.clocks,
                "No world clock cities added yet.",
                "Add city",
                &t,
                move |window, cx| {
                    if let Some(v) = e_city_add.upgrade() {
                        v.update(cx, |view, cx| {
                            let city = view
                                .panels
                                .widget_city_input
                                .read(cx)
                                .value()
                                .trim()
                                .to_string();
                            if city.is_empty() {
                                return;
                            }
                            view.panels
                                .widget_city_input
                                .update(cx, |f, cx| f.set_value("", window, cx));
                            view.update_prefs(
                                |p| {
                                    if !p
                                        .widgets
                                        .clocks
                                        .iter()
                                        .any(|c| c.eq_ignore_ascii_case(&city))
                                    {
                                        p.widgets.clocks.push(city);
                                    }
                                },
                                cx,
                            );
                        });
                    }
                },
                move |idx, _, cx| {
                    if let Some(v) = e_city_rm.upgrade() {
                        v.update(cx, |view, cx| {
                            view.update_prefs(
                                |p| {
                                    if idx < p.widgets.clocks.len() {
                                        p.widgets.clocks.remove(idx);
                                    }
                                },
                                cx,
                            );
                        });
                    }
                },
            ))
    } else {
        let note = if w.clocks.is_empty() {
            "Pin World clock above to add cities.".to_string()
        } else {
            format!("Saved cities (unpinned): {}", w.clocks.join(", "))
        };
        div()
            .w_full()
            .px(px(ROW_PAD_X))
            .pb(px(14.0))
            .text_size(px(12.0))
            .text_color(t.text_muted)
            .opacity(0.6)
            .child(note)
    };

    let world_section = section(
        "World clock",
        Some("Cities tick offline on Windows time zones; no network calls are made.".into()),
        vec![
            world_row.into_any_element(),
            div()
                .w_full()
                .flex()
                .flex_col()
                .child(cities_header)
                .child(cities_list)
                .into_any_element(),
        ],
        &t,
    );

    // ----------------------------------------------------------------- Weather
    let e_weather = cx.entity().downgrade();
    let weather_row = view.row_anchor(
        RowAnchor::WidgetsWeather,
        "Weather",
        Some(
            in_row_words(
                w,
                weather_pinned,
                "Show current conditions in root search, for a place you choose below.",
            )
            .into(),
        ),
        toggle(
            "widgets-pin-weather",
            weather_pinned,
            !weather_pinned && row_full(w),
            &t,
            move |next, _, cx| {
                if let Some(v) = e_weather.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(
                            |p| pin_widget(&mut p.widgets, "weather", next),
                            cx,
                        );
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let place_summary = if w.place.name.trim().is_empty() {
        "No place set yet. Search by city name or enter coordinates directly.".to_string()
    } else if w.place.region.trim().is_empty() {
        format!(
            "Current: {} ({:.3}, {:.3})",
            w.place.name, w.place.latitude, w.place.longitude
        )
    } else {
        format!(
            "Current: {}, {} ({:.3}, {:.3})",
            w.place.name, w.place.region, w.place.latitude, w.place.longitude
        )
    };

    let e_find = cx.entity().downgrade();
    let place_row = view.row_anchor(
        RowAnchor::WidgetsWeatherPlace,
        "Where the weather is for",
        Some(place_summary.into()),
        div()
            .when(narrow || compact, |this| this.w_full())
            .when(!(narrow || compact), |this| this.w(px(320.0)))
            .flex()
            .when(narrow || compact, |this| this.flex_col())
            .items_center()
            .gap(px(8.0))
            .child(div().flex_1().min_w_0().w_full().child(text_field(
                "widgets-weather-search",
                &view.panels.weather_search_input,
                false,
                !weather_pinned,
                None,
                None,
                &t,
                None,
            )))
            .when(weather_pinned, |this| {
                this.child(
                    view.panel_button("widgets-weather-find", "Find", move |window, cx| {
                        if let Some(v) = e_find.upgrade() {
                            let window_handle = window.window_handle();
                            v.update(cx, |view, cx| {
                                let query = view
                                    .panels
                                    .weather_search_input
                                    .read(cx)
                                    .value()
                                    .trim()
                                    .to_string();
                                if query.is_empty() {
                                    return;
                                }
                                let brain = view.brain.clone();
                                cx.spawn(async move |weak, cx| {
                                    polled("settings weather find place", async move {
                                        let res = brain.find_place(query).await;
                                        let _ = cx.update_window(window_handle, |_, window, cx| {
                                            if let Some(view) = weak.upgrade() {
                                                view.update(cx, |view, cx| match res {
                                                    Ok(found) => {
                                                        view.panels.weather_error = None;
                                                        view.panels
                                                            .weather_search_input
                                                            .update(cx, |f, cx| {
                                                                f.set_value("", window, cx)
                                                            });
                                                        view.update_prefs(
                                                            |p| p.widgets.place = found,
                                                            cx,
                                                        );
                                                        view.panels.weather_dirty = false;
                                                        let prefs = view.prefs.clone();
                                                        view.panels
                                                            .sync_from_prefs(&prefs, window, cx);
                                                    }
                                                    Err(err) => {
                                                        view.panels.weather_error =
                                                            Some(err.into());
                                                        cx.notify();
                                                    }
                                                });
                                            }
                                        });
                                    })
                                    .await
                                })
                                .detach();
                            });
                        }
                    }),
                )
            })
            .into_any_element(),
        narrow || compact,
        !weather_pinned,
    );

    let e_apply_coords = cx.entity().downgrade();
    let coords_block = div()
        .w_full()
        .px(px(ROW_PAD_X))
        .pb(px(14.0))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_secondary)
                .child("Direct coordinates (Called / Latitude / Longitude)"),
        )
        .child(
            div()
                .w_full()
                .flex()
                .when(narrow || compact, |this| this.flex_col())
                .gap(px(8.0))
                .child(div().flex_1().min_w_0().child(text_field(
                    "widgets-place-name",
                    &view.panels.weather_name_input,
                    false,
                    !weather_pinned,
                    None,
                    None,
                    &t,
                    None,
                )))
                .child(div().w(px(110.0)).max_w_full().child(text_field(
                    "widgets-place-lat",
                    &view.panels.weather_lat_input,
                    true,
                    !weather_pinned,
                    None,
                    None,
                    &t,
                    None,
                )))
                .child(div().w(px(110.0)).max_w_full().child(text_field(
                    "widgets-place-lon",
                    &view.panels.weather_lon_input,
                    true,
                    !weather_pinned,
                    None,
                    None,
                    &t,
                    None,
                )))
                .when(weather_pinned && view.panels.weather_dirty, |this| {
                    this.child(
                        view.panel_button("widgets-place-apply", "Apply", move |_, cx| {
                            if let Some(v) = e_apply_coords.upgrade() {
                                v.update(cx, |view, cx| view.flush_weather_place(cx));
                            }
                        }),
                    )
                }),
        )
        .when_some(view.panels.weather_error.clone(), |this, err| {
            this.child(notice_banner(err, true, &t))
        });

    let unit_val = if w.fahrenheit { "f" } else { "c" };
    let unit_opts = [
        SegmentedOption {
            value: "f".into(),
            label: "Fahrenheit".into(),
        },
        SegmentedOption {
            value: "c".into(),
            label: "Celsius".into(),
        },
    ];
    let e_unit = cx.entity().downgrade();
    let unit_row = crate::ui::settings::controls::row(
        None,
        None,
        None,
        None,
        "Temperature scale",
        Some("Units shown in the weather widget.".into()),
        segmented(
            "widgets-weather-unit",
            &unit_opts,
            unit_val,
            !weather_pinned,
            &t,
            move |chosen, _, cx| {
                let fahrenheit = chosen.as_ref() != "c";
                if let Some(v) = e_unit.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.widgets.fahrenheit = fahrenheit, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
        view.reduce_motion,
        !weather_pinned,
        &t,
    );

    let weather_rows: Vec<AnyElement> = vec![
        weather_row.into_any_element(),
        div()
            .w_full()
            .flex()
            .flex_col()
            .child(place_row)
            .child(coords_block)
            .into_any_element(),
        unit_row.into_any_element(),
    ];

    let weather_section = section(
        "Weather",
        Some("Only latitude and longitude are ever sent, and only for the place you name here. FlashRail never asks Windows where you are.".into()),
        weather_rows,
        &t,
    );

    let e_in_root = cx.entity().downgrade();
    let in_root_row = crate::ui::settings::controls::row(
        None,
        None,
        None,
        None,
        "Show widgets in root search",
        Some("The widget row under the search field, while nothing is typed.".into()),
        toggle(
            "widgets-in-root",
            w.in_root,
            false,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_in_root.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.widgets.in_root = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
        view.reduce_motion,
        false,
        &t,
    );
    let row_section = section(
        "Widget row",
        Some("Up to four widgets above the results. Ctrl+K on a widget moves, sizes or removes it.".into()),
        vec![in_root_row.into_any_element()],
        &t,
    );

    div()
        .w_full()
        .flex()
        .flex_col()
        .child(row_section)
        .child(clock_section)
        .child(world_section)
        .child(weather_section)
        .child(extension_section(view, narrow, cx))
}

#[cfg(test)]
mod tests {
    use super::*;
    use flashrail_core::preferences::{RowCard, Widgets};

    fn ids(widgets: &Widgets) -> Vec<String> {
        widgets.row_or_pins().into_iter().map(|card| card.id).collect()
    }

    #[test]
    fn a_switch_adds_to_and_takes_from_the_row_and_the_pins_follow() {
        let mut widgets = Widgets::default();
        pin_widget(&mut widgets, "worldclock", true);
        assert_eq!(
            ids(&widgets),
            ["flashrail:clock", "flashrail:weather", "flashrail:worldclock"]
        );
        assert!(widgets.pinned.iter().any(|pin| pin == "worldclock"));
        pin_widget(&mut widgets, "clock", false);
        assert_eq!(ids(&widgets), ["flashrail:weather", "flashrail:worldclock"]);
        assert!(!widgets.pinned.iter().any(|pin| pin == "clock"));
    }

    #[test]
    fn an_extensions_widget_goes_into_the_row_and_out_again() {
        let mut widgets = Widgets::default();
        widgets.set_row(vec![RowCard {
            id: "flashrail:clock".into(),
            units: 6,
        }]);
        place_card(&mut widgets, "ext:pokedex/random", true);
        assert!(in_row(&widgets, "ext:pokedex/random"));
        assert_eq!(ids(&widgets), vec!["flashrail:clock", "ext:pokedex/random"]);
        place_card(&mut widgets, "ext:pokedex/random", false);
        assert!(!in_row(&widgets, "ext:pokedex/random"));
    }

    #[test]
    fn an_extensions_widget_says_what_it_shows_and_where_it_comes_from() {
        let record = flashrail_core::widgets::installed::WidgetRecord {
            extension: "pokedex".into(),
            extension_title: "Pokédex".into(),
            description: "A random Pokémon.".into(),
            ..Default::default()
        };
        assert_eq!(widget_line(&record), "A random Pokémon. From Pokédex.");
        let bare = flashrail_core::widgets::installed::WidgetRecord {
            extension: "pokedex".into(),
            ..Default::default()
        };
        assert_eq!(widget_line(&bare), "From pokedex.");
    }

    #[test]
    fn a_full_row_says_why_a_widget_cannot_be_added() {
        let mut widgets = Widgets::default();
        widgets.set_row(
            ["a", "b", "c", "d"]
                .into_iter()
                .map(|name| RowCard {
                    id: format!("ext:{name}/w"),
                    units: 3,
                })
                .collect(),
        );
        assert!(row_full(&widgets));
        assert_eq!(
            in_row_words(&widgets, false, "own"),
            flashrail_core::widgets::row::FULL
        );
        assert_eq!(in_row_words(&widgets, true, "own"), "own", "one in the row can leave");
        pin_widget(&mut widgets, "clock", true);
        assert_eq!(widgets.row_or_pins().len(), 4, "nothing pushed out");
    }
}
