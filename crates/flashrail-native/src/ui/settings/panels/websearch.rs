//! Web Search & Browser Settings panel: Browser pages (bookmarks/history +
//! detected browsers), Open tabs (including honest Firefox RAM cost note),
//! Browser picker, ordered Fallback commands with custom `{query}` / `%s` URL
//! validation and live preview, and default Web Search settings.

use flashrail_core::preferences::Fallback;
use flashrail_core::websearch::{ENGINES, QUICK_AI};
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

/// Select key for the "Add fallback command" built-in picker.
pub const SELECT_ADD_FALLBACK: &str = "websearch.add_fallback";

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

    let tabs_section = section(
        "Open tabs",
        Some("Jump straight to live tabs across your running browser windows.".into()),
        vec![tabs_row.into_any_element(), firefox_row.into_any_element()],
        &t,
    );

    // ----------------------------------------------- Fallback commands & Web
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

    let add_fb_open = view
        .open_select()
        .is_some_and(|o| o.key.as_ref() == SELECT_ADD_FALLBACK);
    let e_add_fb = cx.entity().downgrade();
    let fallbacks_header = view.row_anchor(
        RowAnchor::WebSearchFallbacks,
        "Fallback commands",
        Some(
            "Shown under \"Use query with...\" in this order when searching the web or asking AI."
                .into(),
        ),
        select_trigger(
            "websearch-add-fallback",
            SharedString::from(SELECT_ADD_FALLBACK),
            "Add built-in...",
            add_fb_open,
            false,
            &view.trigger_bounds,
            &t,
            move |_, cx| {
                if let Some(v) = e_add_fb.upgrade() {
                    v.update(cx, |view, cx| {
                        let mut opts: Vec<SelectOption> = view
                            .panels
                            .engines
                            .iter()
                            .map(|e| SelectOption {
                                value: e.id.into(),
                                label: e.name.into(),
                            })
                            .collect();
                        opts.push(SelectOption {
                            value: QUICK_AI.into(),
                            label: "Quick AI".into(),
                        });
                        view.toggle_select(
                            SharedString::from(SELECT_ADD_FALLBACK),
                            opts,
                            String::new().into(),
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

    let mut fb_list = div()
        .w_full()
        .px(px(ROW_PAD_X))
        .pb(px(12.0))
        .flex()
        .flex_col()
        .gap(px(6.0));
    let fb_count = search.fallbacks.len();
    for (idx, fb) in search.fallbacks.iter().enumerate() {
        let (title, sub) = match fb {
            Fallback::BuiltIn(id) => (
                engine_name(id).to_string(),
                if id == QUICK_AI {
                    "Built-in AI prompt".to_string()
                } else {
                    ENGINES
                        .iter()
                        .find(|e| e.id == id)
                        .map(|e| e.url.to_string())
                        .unwrap_or_else(|| "Built-in search engine".to_string())
                },
            ),
            Fallback::Own { name, url } => (name.clone(), url.clone()),
        };

        let e_up = cx.entity().downgrade();
        let e_down = cx.entity().downgrade();
        let e_rm = cx.entity().downgrade();
        fb_list = fb_list.child(
            div()
                .w_full()
                .px(px(10.0))
                .py(px(8.0))
                .rounded(px(CONTROL_RADIUS))
                .bg(t.control_bg)
                .border_1()
                .border_color(t.control_border)
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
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
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.text_primary)
                                .truncate()
                                .child(title),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .font_family("Cascadia Mono")
                                .text_color(t.text_muted)
                                .truncate()
                                .child(sub),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .when(idx > 0, |this| {
                            this.child(view.panel_button(
                                ("websearch-fb-up", idx),
                                "Up",
                                move |_, cx| {
                                    if let Some(v) = e_up.upgrade() {
                                        v.update(cx, |view, cx| {
                                            view.update_prefs(
                                                |p| {
                                                    if idx > 0 && idx < p.search.fallbacks.len() {
                                                        p.search.fallbacks.swap(idx, idx - 1);
                                                    }
                                                },
                                                cx,
                                            );
                                        });
                                    }
                                },
                            ))
                        })
                        .when(idx + 1 < fb_count, |this| {
                            this.child(view.panel_button(
                                ("websearch-fb-down", idx),
                                "Down",
                                move |_, cx| {
                                    if let Some(v) = e_down.upgrade() {
                                        v.update(cx, |view, cx| {
                                            view.update_prefs(
                                                |p| {
                                                    if idx + 1 < p.search.fallbacks.len() {
                                                        p.search.fallbacks.swap(idx, idx + 1);
                                                    }
                                                },
                                                cx,
                                            );
                                        });
                                    }
                                },
                            ))
                        })
                        .child(view.panel_button(
                            ("websearch-fb-rm", idx),
                            "Remove",
                            move |_, cx| {
                                if let Some(v) = e_rm.upgrade() {
                                    v.update(cx, |view, cx| {
                                        view.update_prefs(
                                            |p| {
                                                if idx < p.search.fallbacks.len() {
                                                    p.search.fallbacks.remove(idx);
                                                }
                                            },
                                            cx,
                                        );
                                    });
                                }
                            },
                        )),
                ),
        );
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
