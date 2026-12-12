//! Web Search & Browser Settings panel: Browser pages (bookmarks/history +
//! detected browsers), Open tabs (including honest Firefox RAM cost note),
//! Browser picker, the search engines the launcher offers, each with its switch, custom ones with
//! `{query}` / `%s` URL validation and live preview, and default Web Search settings.

use flashrail_core::preferences::Fallback;
use flashrail_core::websearch::{engine_for, listed, moved, offers, Offer, ENGINES, QUICK_AI};
use gpui_kit::{div, prelude::*, px, Context, Div, FontWeight, SharedString};

use crate::ui::settings::controls::{
    notice_banner, section, select_trigger, slider, text_field, toggle, SelectOption, ROW_PAD_X,
};
use crate::ui::settings::search::RowAnchor;
use crate::ui::settings::tokens::CONTROL_RADIUS;
use crate::ui::settings::SettingsView;

/// Select key for the "Browser for web searches" dropdown.
pub const SELECT_BROWSER: &str = "websearch.browser";

/// Select key for the built-in default search engine dropdown.
pub const SELECT_ENGINE: &str = "websearch.engine";

/// Normalizes a user-entered search template (`%s` -> `{query}`) and trims whitespace.
pub fn normalize_template(raw: &str) -> String {
    raw.trim().replace("%s", "{query}")
}

/// Validates a web search URL template. Accepts `http://` or `https://` with
/// `{query}` (or `%s`, which is normalized to `{query}`).
pub fn validate_template(raw: &str, allow_empty: bool) -> Option<SharedString> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return if allow_empty {
            None
        } else {
            Some("Enter a URL containing {query} or %s.".into())
        };
    }
    let normalized = normalize_template(trimmed);
    if !normalized.starts_with("https://") && !normalized.starts_with("http://") {
        return Some("Address must start with https:// or http://.".into());
    }
    if !normalized.contains("{query}") {
        return Some("Include {query} (or %s) where the search words go.".into());
    }
    None
}

/// Produces a live preview URL for a template using a sample query.
pub fn preview_template(raw: &str) -> Option<String> {
    let normalized = normalize_template(raw);
    if normalized.is_empty() || validate_template(&normalized, false).is_some() {
        return None;
    }
    Some(normalized.replace("{query}", "flashrail%20settings"))
}

fn engine_name(id: &str) -> &str {
    if id == QUICK_AI {
        return "Quick AI";
    }
    ENGINES
        .iter()
        .find(|e| e.id == id)
        .map(|e| e.name)
        .unwrap_or(id)
}

/// Changes the engines' rows as Settings draws them, and saves what they now say: the ones on,
/// in order, and an engine chosen as the default only while it is first.
fn change_engines(
    view: &mut SettingsView,
    change: impl FnOnce(&mut Vec<Offer>),
    cx: &mut Context<SettingsView>,
) {
    let mut rows = offers(
        &view.panels.engine_rows,
        &view.prefs.search.fallbacks,
        &view.prefs.web_search,
    );
    change(&mut rows);
    view.panels.engine_rows = rows.clone();
    view.update_prefs(
        |p| {
            p.search.fallbacks = listed(&rows);
            p.web_search.engine = engine_for(&rows);
        },
        cx,
    );
}

const ENGINE_LOGO: f32 = 22.0;

/// One engine: its logo, its name, and the switch that offers it; on, the buttons that move it.
/// One of the person's own is taken away rather than switched off.
fn engine_row(
    view: &SettingsView,
    idx: usize,
    row: &Offer,
    can_rise: bool,
    can_sink: bool,
    cx: &mut Context<SettingsView>,
) -> Div {
    let t = view.tokens;
    let (id, name, address) = match &row.what {
        Fallback::BuiltIn(id) => (id.as_str(), engine_name(id).to_string(), None),
        Fallback::Own { name, url } => ("", name.clone(), Some(url.clone())),
    };
    let quick_ai = id == QUICK_AI;
    let own = address.is_some();
    let offered = view.prefs.web_search.enabled || quick_ai;
    let logo = match crate::ui::engine_art::art(id) {
        Some(art) => crate::ui::launcher::engine_logo(art, ENGINE_LOGO, 5.0),
        None => div()
            .size(px(ENGINE_LOGO))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(5.0))
            .border_1()
            .border_color(t.control_border)
            .child(crate::ui::launcher::plain_mark(
                quick_ai,
                13.0,
                t.text_secondary,
            )),
    };
    let mover = |name: &'static str, label: &'static str, up: bool| {
        let weak = cx.entity().downgrade();
        view.panel_button((name, idx), label, move |_, cx| {
            if let Some(v) = weak.upgrade() {
                v.update(cx, |view, cx| {
                    change_engines(view, |rows| *rows = moved(rows, idx, up), cx);
                });
            }
        })
    };
    let weak = cx.entity().downgrade();
    let key = if own {
        format!("own-{idx}")
    } else {
        id.to_string()
    };
    let named = key.clone();
    div()
        .debug_selector(move || format!("engine-row-{named}"))
        .w_full()
        .min_h(px(40.0))
        .px(px(10.0))
        .py(px(6.0))
        .when(idx > 0, |this| {
            this.border_t_1().border_color(t.control_border)
        })
        .flex()
        .items_center()
        .gap(px(10.0))
        .child(
            div()
                .flex_none()
                .opacity(if row.on && offered { 1.0 } else { 0.55 })
                .child(logo),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_baseline()
                .gap(px(8.0))
                .child(
                    div()
                        .flex_none()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if row.on {
                            t.text_primary
                        } else {
                            t.text_secondary
                        })
                        .child(name),
                )
                .children(address.map(|url| {
                    div()
                        .min_w_0()
                        .text_size(px(11.5))
                        .font_family("Cascadia Mono")
                        .text_color(t.text_muted)
                        .truncate()
                        .child(url)
                })),
        )
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(4.0))
                .when(row.on && can_rise, |this| {
                    this.child(mover("websearch-fb-up", "Up", true))
                })
                .when(row.on && can_sink, |this| {
                    this.child(mover("websearch-fb-down", "Down", false))
                }),
        )
        .child(if own {
            view.panel_button(("websearch-fb-rm", idx), "Remove", move |_, cx| {
                if let Some(v) = weak.upgrade() {
                    v.update(cx, |view, cx| {
                        change_engines(
                            view,
                            |rows| {
                                rows.remove(idx);
                            },
                            cx,
                        );
                    });
                }
            })
            .into_any_element()
        } else {
            toggle(
                SharedString::from(format!("websearch-engine-{key}")),
                row.on,
                !offered,
                &t,
                move |next, _, cx| {
                    if let Some(v) = weak.upgrade() {
                        v.update(cx, |view, cx| {
                            change_engines(view, |rows| rows[idx].on = next, cx);
                        });
                    }
                },
            )
            .into_any_element()
        })
}

/// Renders the Web Search panel with all 11 `RowAnchor`s painted cleanly.
pub fn render(
    view: &SettingsView,
    narrow: bool,
    compact: bool,
    cx: &mut Context<SettingsView>,
) -> Div {
    let t = view.tokens;
    let browsers = &view.prefs.browsers;
    let search = &view.prefs.search;
    let web = &view.prefs.web_search;

    // ---------------------------------------------------------- Browser pages
    let e_bp = cx.entity().downgrade();
    let detected_names: Vec<String> = view
        .panels
        .browsers
        .iter()
        .map(|b| b.name.clone())
        .collect();
    let bp_hint = if detected_names.is_empty() {
        "Read local bookmarks and browsing history from installed browsers. Nothing leaves your PC."
            .to_string()
    } else {
        format!(
            "Detected on this PC: {}. Nothing leaves your machine.",
            detected_names.join(", ")
        )
    };
    let browser_pages_row = view.row_anchor(
        RowAnchor::WebSearchBrowserPages,
        "Search browser pages",
        Some(bp_hint.into()),
        toggle(
            "websearch-browser-pages",
            browsers.enabled,
            false,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_bp.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.browsers.enabled = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let e_bm = cx.entity().downgrade();
    let bookmarks_row = view.row_anchor(
        RowAnchor::WebSearchBookmarks,
        "Bookmarks",
        Some("Include saved browser bookmarks in launcher results.".into()),
        toggle(
            "websearch-bookmarks",
            browsers.bookmarks,
            !browsers.enabled,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_bm.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.browsers.bookmarks = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        !browsers.enabled,
    );

    let e_hist = cx.entity().downgrade();
    let history_row = view.row_anchor(
        RowAnchor::WebSearchHistory,
        "History",
        Some("Include visited pages from browser history.".into()),
        toggle(
            "websearch-history",
            browsers.history,
            !browsers.enabled,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_hist.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.browsers.history = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        !browsers.enabled,
    );

    let e_bmax = cx.entity().downgrade();
    let max_browser_row = view.row_anchor(
        RowAnchor::WebSearchMaxResults,
        "Maximum browser results",
        Some("How many bookmarks or history entries a single query can show.".into()),
        slider(
            "websearch-max-results",
            browsers.max_results as f32,
            2.0,
            20.0,
            1.0,
            format!("{}", browsers.max_results),
            !browsers.enabled,
            None,
            &t,
            move |next, _, cx| {
                let n = next.round().clamp(2.0, 20.0) as u32;
                if let Some(v) = e_bmax.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.browsers.max_results = n, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        !browsers.enabled,
    );

    let browser_section = section(
        "Browser pages",
        Some("Search bookmarks and visited pages from your local browsers.".into()),
        vec![
            browser_pages_row.into_any_element(),
            bookmarks_row.into_any_element(),
            history_row.into_any_element(),
            max_browser_row.into_any_element(),
        ],
        &t,
    );

    // -------------------------------------------------------------- Open tabs
    let e_tabs = cx.entity().downgrade();
    let tabs_row = view.row_anchor(
        RowAnchor::WebSearchOpenTabs,
        "Open browser tabs",
        Some("Search and switch directly to tabs open in running browsers.".into()),
        toggle(
            "websearch-open-tabs",
            browsers.tabs,
            false,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_tabs.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.browsers.tabs = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let e_ff = cx.entity().downgrade();
    let firefox_row = view.row_anchor(
        RowAnchor::WebSearchTabsFirefox,
        "Include Firefox and browsers built on it",
        Some("Reading Firefox/Zen tabs enables their accessibility engine (~95 MB extra RAM inside the browser until restarted).".into()),
        toggle(
            "websearch-tabs-firefox",
            browsers.tabs_firefox,
            !browsers.tabs,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_ff.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.browsers.tabs_firefox = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        !browsers.tabs,
    );

    let mut tabs_rows = vec![tabs_row.into_any_element()];
    if browsers.tabs {
        tabs_rows.push(firefox_row.into_any_element());
    }
    let tabs_section = section("Open tabs", None, tabs_rows, &t);

    // -------------------------------------------------- Search engines & Web
    let browser_label = if search.web_browser.trim().is_empty() {
        "Windows default browser".to_string()
    } else {
        search.web_browser.clone()
    };
    let browser_open = view
        .open_select()
        .is_some_and(|o| o.key.as_ref() == SELECT_BROWSER);
    let e_browser = cx.entity().downgrade();
    let browser_picker_row = view.row_anchor(
        RowAnchor::WebSearchBrowser,
        "Browser for web searches",
        Some("Which browser opens fallback web searches from the launcher.".into()),
        select_trigger(
            "websearch-browser-select",
            SharedString::from(SELECT_BROWSER),
            browser_label,
            browser_open,
            false,
            &view.trigger_bounds,
            &t,
            move |_, cx| {
                if let Some(v) = e_browser.upgrade() {
                    v.update(cx, |view, cx| {
                        let mut opts = vec![SelectOption {
                            value: String::new().into(),
                            label: "Windows default browser".into(),
                        }];
                        for b in &view.panels.browsers {
                            opts.push(SelectOption {
                                value: b.name.clone().into(),
                                label: b.name.clone().into(),
                            });
                        }
                        let selected = view.prefs.search.web_browser.clone().into();
                        view.toggle_select(SharedString::from(SELECT_BROWSER), opts, selected, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let rows = offers(&view.panels.engine_rows, &search.fallbacks, web);
    let on_count = rows.iter().filter(|row| row.on).count();
    let fallbacks_header = view.row_anchor(
        RowAnchor::WebSearchFallbacks,
        "Search engines",
        Some(
            "Switch on the ones the launcher offers for what you typed. They show in this order."
                .into(),
        ),
        div()
            .text_size(px(12.0))
            .text_color(t.text_muted)
            .child(format!("{on_count} on"))
            .into_any_element(),
        narrow,
        false,
    );

    let first_on = rows.iter().position(|row| row.on);
    let last_on = rows.iter().rposition(|row| row.on);
    let mut fb_list = div()
        .mx(px(ROW_PAD_X))
        .mb(px(12.0))
        .rounded(px(CONTROL_RADIUS))
        .bg(t.control_bg)
        .border_1()
        .border_color(t.control_border)
        .flex()
        .flex_col();
    for (idx, row) in rows.iter().enumerate() {
        fb_list = fb_list.child(engine_row(
            view,
            idx,
            row,
            Some(idx) != first_on,
            Some(idx) != last_on,
            cx,
        ));
    }

    // Inline custom search engine / bang builder
    let draft_fb_url = view.panels.fallback_url_input.read(cx).value().to_string();
    let draft_fb_preview = preview_template(&draft_fb_url);
    let e_add_custom_fb = cx.entity().downgrade();
    let custom_fb_form = div()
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
                .child("Add a custom web search"),
        )
        .child(
            div()
                .w_full()
                .flex()
                .when(narrow || compact, |this| this.flex_col())
                .gap(px(8.0))
                .child(div().flex_1().min_w_0().child(text_field(
                    "websearch-fb-name",
                    &view.panels.fallback_name_input,
                    false,
                    false,
                    None,
                    None,
                    &t,
                    None,
                )))
                .child(div().flex_1().min_w_0().child(text_field(
                    "websearch-fb-url",
                    &view.panels.fallback_url_input,
                    true,
                    false,
                    None,
                    None,
                    &t,
                    None,
                )))
                .child(view.panel_button(
                    "websearch-fb-add-custom",
                    "Add search",
                    move |window, cx| {
                        if let Some(v) = e_add_custom_fb.upgrade() {
                            v.update(cx, |view, cx| {
                                let name = view
                                    .panels
                                    .fallback_name_input
                                    .read(cx)
                                    .value()
                                    .trim()
                                    .to_string();
                                let raw_url =
                                    view.panels.fallback_url_input.read(cx).value().to_string();
                                if name.is_empty() {
                                    view.panels.fallback_error =
                                        Some("Enter a name for the custom search.".into());
                                    cx.notify();
                                    return;
                                }
                                if let Some(err) = validate_template(&raw_url, false) {
                                    view.panels.fallback_error = Some(err);
                                    cx.notify();
                                    return;
                                }
                                let url = normalize_template(&raw_url);
                                view.panels.fallback_error = None;
                                view.panels
                                    .fallback_name_input
                                    .update(cx, |f, cx| f.set_value("", window, cx));
                                view.panels
                                    .fallback_url_input
                                    .update(cx, |f, cx| f.set_value("", window, cx));
                                view.update_prefs(
                                    |p| {
                                        p.search.fallbacks.push(Fallback::Own { name, url });
                                    },
                                    cx,
                                );
                            });
                        }
                    },
                )),
        )
        .when_some(draft_fb_preview, |this, preview| {
            this.child(
                div()
                    .text_size(px(11.5))
                    .font_family("Cascadia Mono")
                    .text_color(t.text_muted)
                    .truncate()
                    .child(format!("Preview: {preview}")),
            )
        })
        .when_some(view.panels.fallback_error.clone(), |this, err| {
            this.child(notice_banner(err, true, &t))
        });

    let e_web_en = cx.entity().downgrade();
    let web_enabled_row = view.row_anchor(
        RowAnchor::WebSearchEnabled,
        "Offer to search the web",
        Some("Offer a web search action directly when typing in the launcher.".into()),
        toggle(
            "websearch-enabled",
            web.enabled,
            false,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_web_en.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.web_search.enabled = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let engine_open = view
        .open_select()
        .is_some_and(|o| o.key.as_ref() == SELECT_ENGINE);
    let e_engine = cx.entity().downgrade();
    let engine_row = view.row_anchor(
        RowAnchor::WebSearchEngine,
        "Engine",
        Some("Default built-in search engine when no custom address is set.".into()),
        select_trigger(
            "websearch-engine-select",
            SharedString::from(SELECT_ENGINE),
            engine_name(&web.engine),
            engine_open,
            !web.enabled,
            &view.trigger_bounds,
            &t,
            move |_, cx| {
                if let Some(v) = e_engine.upgrade() {
                    v.update(cx, |view, cx| {
                        let opts: Vec<SelectOption> = view
                            .panels
                            .engines
                            .iter()
                            .map(|e| SelectOption {
                                value: e.id.into(),
                                label: e.name.into(),
                            })
                            .collect();
                        let selected = view.prefs.web_search.engine.clone().into();
                        view.toggle_select(SharedString::from(SELECT_ENGINE), opts, selected, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        !web.enabled,
    );

    let custom_url_live = view.panels.custom_url_input.read(cx).value().to_string();
    let custom_preview = preview_template(&custom_url_live);
    let e_save_url = cx.entity().downgrade();
    let custom_url_row = view.row_anchor(
        RowAnchor::WebSearchCustomUrl,
        "Your own address",
        Some(match custom_preview {
            Some(p) => format!("Overrides the built-in engine. Preview: {p}").into(),
            None => "Optional custom URL template with {query} or %s (wins over Engine when set)."
                .into(),
        }),
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(div().w(px(260.0)).max_w_full().child(text_field(
                "websearch-custom-url",
                &view.panels.custom_url_input,
                true,
                !web.enabled,
                None,
                view.panels.custom_url_error.clone(),
                &t,
                None,
            )))
            .when(
                web.enabled
                    && view.panels.custom_url_dirty
                    && view.panels.custom_url_error.is_none(),
                |this| {
                    this.child(view.panel_button(
                        "websearch-custom-url-save",
                        "Save",
                        move |_, cx| {
                            if let Some(v) = e_save_url.upgrade() {
                                v.update(cx, |view, cx| view.flush_websearch_custom_url(cx));
                            }
                        },
                    ))
                },
            )
            .into_any_element(),
        narrow,
        !web.enabled,
    );

    let search_section = section(
        "Web search & fallbacks",
        Some(
            "Configure fallback search commands, custom engines, and which browser opens them."
                .into(),
        ),
        vec![
            browser_picker_row.into_any_element(),
            div()
                .w_full()
                .flex()
                .flex_col()
                .child(fallbacks_header)
                .child(fb_list)
                .child(custom_fb_form)
                .into_any_element(),
            web_enabled_row.into_any_element(),
            engine_row.into_any_element(),
            custom_url_row.into_any_element(),
        ],
        &t,
    );

    div()
        .w_full()
        .flex()
        .flex_col()
        .child(browser_section)
        .child(tabs_section)
        .child(search_section)
}
