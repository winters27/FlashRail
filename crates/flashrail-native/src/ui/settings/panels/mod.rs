//! Modular Settings panel views and lazy per-panel state containers.
//!
//! Slices W9.2 and W9.3 implement the 6 Core Panels (`General`, `Appearance`,
//! `Shortcuts`, `Sources`, `Files`, `Web Search`) and the 6 Productivity Panels
//! (`Clipboard`, `Snippets`, `Quicklinks`, `Emoji`, `Widgets`, `Screenshot`).
//! Remaining W9.4 panels fall back cleanly to the placeholder body painting
//! every [`RowAnchor`].

pub mod appearance;
pub mod clipboard;
pub mod emoji;
pub mod files;
pub mod general;
pub mod quicklinks;
pub mod screenshot;
pub mod shortcuts;
pub mod snippets;
pub mod sources;
pub mod websearch;
pub mod widgets;

use flashrail_core::catalog::Drive;
use flashrail_core::commands::search::KnownBrowser;
use flashrail_core::commands::settings::{ActionShortcut, NavigationKey, ToneChoice};
use flashrail_core::keysheet::KeySection;
use flashrail_core::quicklinks::store::Quicklink;
use flashrail_core::snippets::store::Snippet;
use flashrail_core::websearch::Engine as SearchEngine;
use gpui_kit::base::input::{InputEvent, InputState};
use gpui_kit::{AppContext, Context, Div, Entity, SharedString, Subscription, Window};

use crate::ui::guard::{guard, polled};
use crate::ui::settings::search::PanelId;
use crate::ui::settings::SettingsView;

/// Lazy per-panel view state held on [`SettingsView`].
pub struct PanelsState {
    // General
    pub transfer_note: Option<SharedString>,
    pub transfer_error: Option<SharedString>,

    // Shortcuts
    pub shortcuts_loaded: bool,
    pub keyboard_reference: Vec<KeySection>,
    pub navigation_keys: Vec<NavigationKey>,
    pub action_shortcuts: Vec<ActionShortcut>,
    pub keymap_filter: Option<&'static str>,
    pub action_filter_input: Entity<InputState>,
    pub action_filter: String,
    pub show_unbound_actions: bool,
    pub default_replace_selection: bool,

    // Files
    pub drives_loaded: bool,
    pub drives: Vec<Drive>,
    pub files_note: Option<SharedString>,

    // Web Search
    pub websearch_loaded: bool,
    pub engines: Vec<SearchEngine>,
    pub browsers: Vec<KnownBrowser>,
    pub custom_url_input: Entity<InputState>,
    pub custom_url_dirty: bool,
    pub custom_url_needs_sync: bool,
    pub custom_url_error: Option<SharedString>,
    pub fallback_name_input: Entity<InputState>,
    pub fallback_url_input: Entity<InputState>,
    pub fallback_error: Option<SharedString>,

    // Clipboard
    pub clipboard_loaded: bool,
    pub clipboard_count: Option<i64>,
    pub clipboard_ignore_input: Entity<InputState>,
    pub clipboard_note: Option<SharedString>,

    // Snippets
    pub snippets_loaded: bool,
    pub snippets: Vec<Snippet>,
    pub snippet_filter_input: Entity<InputState>,
    pub snippet_filter: String,
    pub snippet_editing_id: Option<String>,
    pub snippet_name_input: Entity<InputState>,
    pub snippet_keyword_input: Entity<InputState>,
    pub snippet_content_input: Entity<InputState>,
    pub snippet_whole_word: bool,
    pub snippet_error: Option<SharedString>,
    pub snippet_note: Option<SharedString>,

    // Quicklinks
    pub quicklinks_loaded: bool,
    pub quicklinks: Vec<Quicklink>,
    pub quicklink_editing_id: Option<String>,
    pub quicklink_name_input: Entity<InputState>,
    pub quicklink_keyword_input: Entity<InputState>,
    pub quicklink_link_input: Entity<InputState>,
    pub quicklink_open_with_input: Entity<InputState>,
    pub quicklink_allowed_scheme: String,
    pub quicklink_error: Option<SharedString>,
    pub quicklink_note: Option<SharedString>,

    // Emoji
    pub emoji_loaded: bool,
    pub emoji_tones: Vec<ToneChoice>,

    // Widgets
    pub widget_city_input: Entity<InputState>,
    pub weather_search_input: Entity<InputState>,
    pub weather_name_input: Entity<InputState>,
    pub weather_lat_input: Entity<InputState>,
    pub weather_lon_input: Entity<InputState>,
    pub weather_dirty: bool,
    pub weather_error: Option<SharedString>,

    // Screenshot
    pub screenshot_imgur_input: Entity<InputState>,
    pub screenshot_imgur_revealed: bool,
    pub screenshot_url_input: Entity<InputState>,
    pub screenshot_field_input: Entity<InputState>,
    pub screenshot_json_input: Entity<InputState>,
    pub screenshot_upload_dirty: bool,
    pub screenshot_upload_error: Option<SharedString>,
}

impl PanelsState {
    /// Creates per-panel `InputState` entities and returns their subscriptions
    /// so [`SettingsView`] holds them for the lifetime of the window.
    pub fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> (Self, Vec<Subscription>) {
        let action_filter_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Filter action shortcuts..."));
        let custom_url_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("https://example.com/search?q={query}")
        });
        let fallback_name_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Name (e.g. GitHub)"));
        let fallback_url_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("https://github.com/search?q={query}")
        });

        let clipboard_ignore_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("App name (e.g. 1password.exe)"));

        let snippet_filter_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Filter snippets..."));
        let snippet_name_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Name (e.g. Email signature)"));
        let snippet_keyword_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Keyword (e.g. ;sig)"));
        let snippet_content_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Expansion text ({date}, {clipboard})...")
        });

        let quicklink_name_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Name (e.g. GitHub Issues)"));
        let quicklink_keyword_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Keyword (optional)"));
        let quicklink_link_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("https://example.com/?q={query} or C:\\Folder")
        });
        let quicklink_open_with_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Default app or path to .exe"));

        let widget_city_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("City or zone (e.g. Tokyo)"));
        let weather_search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search city name..."));
        let weather_name_input = cx.new(|cx| InputState::new(window, cx).placeholder("Place name"));
        let weather_lat_input = cx.new(|cx| InputState::new(window, cx).placeholder("Latitude"));
        let weather_lon_input = cx.new(|cx| InputState::new(window, cx).placeholder("Longitude"));

        let screenshot_imgur_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Imgur Client ID")
                .masked(true)
        });
        let screenshot_url_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("https://uploads.example.com/upload")
        });
        let screenshot_field_input = cx.new(|cx| InputState::new(window, cx).placeholder("file"));
        let screenshot_json_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("data.link (optional)"));

        let action_filter_sub = cx.subscribe_in(
            &action_filter_input,
            window,
            |view: &mut SettingsView, field, event: &InputEvent, _, cx| {
                guard("settings action filter input", || {
                    if matches!(event, InputEvent::Change) {
                        let typed = field.read(cx).value().to_string();
                        if view.panels.action_filter != typed {
                            view.panels.action_filter = typed;
                            cx.notify();
                        }
                    }
                })
            },
        );

        let custom_url_sub = cx.subscribe_in(
            &custom_url_input,
            window,
            |view: &mut SettingsView, field, event: &InputEvent, _, cx| {
                guard("settings web custom url input", || {
                    if matches!(event, InputEvent::Change) {
                        let typed = field.read(cx).value().to_string();
                        view.panels.custom_url_dirty =
                            typed.trim() != view.prefs.web_search.custom_url;
                        view.panels.custom_url_error = websearch::validate_template(&typed, true);
                        cx.notify();
                    }
                })
            },
        );

        let fallback_name_sub = cx.subscribe_in(
            &fallback_name_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, _, cx| {
                guard("settings web fallback name input", || {
                    if matches!(event, InputEvent::Change) {
                        view.panels.fallback_error = None;
                        cx.notify();
                    }
                })
            },
        );

        let fallback_url_sub = cx.subscribe_in(
            &fallback_url_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, _, cx| {
                guard("settings web fallback url input", || {
                    if matches!(event, InputEvent::Change) {
                        view.panels.fallback_error = None;
                        cx.notify();
                    }
                })
            },
        );

        let snippet_filter_sub = cx.subscribe_in(
            &snippet_filter_input,
            window,
            |view: &mut SettingsView, field, event: &InputEvent, _, cx| {
                guard("settings snippet filter input", || {
                    if matches!(event, InputEvent::Change) {
                        let typed = field.read(cx).value().to_string();
                        if view.panels.snippet_filter != typed {
                            view.panels.snippet_filter = typed;
                            cx.notify();
                        }
                    }
                })
            },
        );

        let snippet_name_sub = cx.subscribe_in(
            &snippet_name_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, _, cx| {
                guard("settings snippet name input", || {
                    if matches!(event, InputEvent::Change) {
                        view.panels.snippet_error = None;
                        cx.notify();
                    }
                })
            },
        );

        let snippet_content_sub = cx.subscribe_in(
            &snippet_content_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, _, cx| {
                guard("settings snippet content input", || {
                    if matches!(event, InputEvent::Change) {
                        view.panels.snippet_error = None;
                        cx.notify();
                    }
                })
            },
        );

        let quicklink_name_sub = cx.subscribe_in(
            &quicklink_name_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, _, cx| {
                guard("settings quicklink name input", || {
                    if matches!(event, InputEvent::Change) {
                        view.panels.quicklink_error = None;
                        cx.notify();
                    }
                })
            },
        );

        let quicklink_link_sub = cx.subscribe_in(
            &quicklink_link_input,
            window,
            |view: &mut SettingsView, field, event: &InputEvent, _, cx| {
                guard("settings quicklink link input", || {
                    if matches!(event, InputEvent::Change) {
                        let link = field.read(cx).value().trim().to_string();
                        let needed = view.brain.quicklink_scheme_to_allow(link);
                        let matches_allowed = needed.as_deref().is_some_and(|s| {
                            s.eq_ignore_ascii_case(&view.panels.quicklink_allowed_scheme)
                        });
                        if !matches_allowed {
                            view.panels.quicklink_allowed_scheme.clear();
                        }
                        view.panels.quicklink_error = None;
                        cx.notify();
                    }
                })
            },
        );

        let weather_name_sub = cx.subscribe_in(
            &weather_name_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, _, cx| {
                guard("settings weather name input", || {
                    if matches!(event, InputEvent::Change) {
                        view.panels.weather_dirty = true;
                        view.panels.weather_error = None;
                        cx.notify();
                    }
                })
            },
        );

        let weather_lat_sub = cx.subscribe_in(
            &weather_lat_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, _, cx| {
                guard("settings weather lat input", || {
                    if matches!(event, InputEvent::Change) {
                        view.panels.weather_dirty = true;
                        view.panels.weather_error = None;
                        cx.notify();
                    }
                })
            },
        );

        let weather_lon_sub = cx.subscribe_in(
            &weather_lon_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, _, cx| {
                guard("settings weather lon input", || {
                    if matches!(event, InputEvent::Change) {
                        view.panels.weather_dirty = true;
                        view.panels.weather_error = None;
                        cx.notify();
                    }
                })
            },
        );

        let screenshot_imgur_sub = cx.subscribe_in(
            &screenshot_imgur_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, _, cx| {
                guard("settings screenshot imgur input", || {
                    if matches!(event, InputEvent::Change) {
                        view.panels.screenshot_upload_dirty = true;
                        cx.notify();
                    }
                })
            },
        );

        let screenshot_url_sub = cx.subscribe_in(
            &screenshot_url_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, _, cx| {
                guard("settings screenshot url input", || {
                    if matches!(event, InputEvent::Change) {
                        view.panels.screenshot_upload_dirty = true;
                        view.panels.screenshot_upload_error = None;
                        cx.notify();
                    }
                })
            },
        );

        let screenshot_field_sub = cx.subscribe_in(
            &screenshot_field_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, _, cx| {
                guard("settings screenshot field input", || {
                    if matches!(event, InputEvent::Change) {
                        view.panels.screenshot_upload_dirty = true;
                        cx.notify();
                    }
                })
            },
        );

        let screenshot_json_sub = cx.subscribe_in(
            &screenshot_json_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, _, cx| {
                guard("settings screenshot json input", || {
                    if matches!(event, InputEvent::Change) {
                        view.panels.screenshot_upload_dirty = true;
                        cx.notify();
                    }
                })
            },
        );

        let state = Self {
            transfer_note: None,
            transfer_error: None,
            shortcuts_loaded: false,
            keyboard_reference: Vec::new(),
            navigation_keys: Vec::new(),
            action_shortcuts: Vec::new(),
            keymap_filter: None,
            action_filter_input,
            action_filter: String::new(),
            show_unbound_actions: false,
            default_replace_selection: true,
            drives_loaded: false,
            drives: Vec::new(),
            files_note: None,
            websearch_loaded: false,
            engines: flashrail_core::websearch::ENGINES.to_vec(),
            browsers: Vec::new(),
            custom_url_input,
            custom_url_dirty: false,
            custom_url_needs_sync: false,
            custom_url_error: None,
            fallback_name_input,
            fallback_url_input,
            fallback_error: None,
            clipboard_loaded: false,
            clipboard_count: None,
            clipboard_ignore_input,
            clipboard_note: None,
            snippets_loaded: false,
            snippets: Vec::new(),
            snippet_filter_input,
            snippet_filter: String::new(),
            snippet_editing_id: None,
            snippet_name_input,
            snippet_keyword_input,
            snippet_content_input,
            snippet_whole_word: false,
            snippet_error: None,
            snippet_note: None,
            quicklinks_loaded: false,
            quicklinks: Vec::new(),
            quicklink_editing_id: None,
            quicklink_name_input,
            quicklink_keyword_input,
            quicklink_link_input,
            quicklink_open_with_input,
            quicklink_allowed_scheme: String::new(),
            quicklink_error: None,
            quicklink_note: None,
            emoji_loaded: false,
            emoji_tones: Vec::new(),
            widget_city_input,
            weather_search_input,
            weather_name_input,
            weather_lat_input,
            weather_lon_input,
            weather_dirty: false,
            weather_error: None,
            screenshot_imgur_input,
            screenshot_imgur_revealed: false,
            screenshot_url_input,
            screenshot_field_input,
            screenshot_json_input,
            screenshot_upload_dirty: false,
            screenshot_upload_error: None,
        };
        (
            state,
            vec![
                action_filter_sub,
                custom_url_sub,
                fallback_name_sub,
                fallback_url_sub,
                snippet_filter_sub,
                snippet_name_sub,
                snippet_content_sub,
                quicklink_name_sub,
                quicklink_link_sub,
                weather_name_sub,
                weather_lat_sub,
                weather_lon_sub,
                screenshot_imgur_sub,
                screenshot_url_sub,
                screenshot_field_sub,
                screenshot_json_sub,
            ],
        )
    }

    /// Synchronizes panel text inputs when preferences reload from disk, Import, or Reset.
    pub fn sync_from_prefs(
        &mut self,
        prefs: &flashrail_core::preferences::Preferences,
        window: &mut Window,
        cx: &mut Context<SettingsView>,
    ) {
        if !self.custom_url_dirty {
            let url = prefs.web_search.custom_url.clone();
            self.custom_url_input
                .update(cx, |field, cx| field.set_value(url, window, cx));
        }
        if !self.weather_dirty {
            let name = prefs.widgets.place.name.clone();
            let lat = if prefs.widgets.place.name.is_empty() && prefs.widgets.place.latitude == 0.0
            {
                String::new()
            } else {
                format!("{:.4}", prefs.widgets.place.latitude)
            };
            let lon = if prefs.widgets.place.name.is_empty() && prefs.widgets.place.longitude == 0.0
            {
                String::new()
            } else {
                format!("{:.4}", prefs.widgets.place.longitude)
            };
            self.weather_name_input
                .update(cx, |f, cx| f.set_value(name, window, cx));
            self.weather_lat_input
                .update(cx, |f, cx| f.set_value(lat, window, cx));
            self.weather_lon_input
                .update(cx, |f, cx| f.set_value(lon, window, cx));
            self.weather_dirty = false;
        }
        if !self.screenshot_upload_dirty {
            let up = &prefs.screenshot.upload;
            self.screenshot_imgur_input.update(cx, |f, cx| {
                f.set_value(up.imgur_client_id.clone(), window, cx)
            });
            self.screenshot_url_input
                .update(cx, |f, cx| f.set_value(up.custom_url.clone(), window, cx));
            self.screenshot_field_input
                .update(cx, |f, cx| f.set_value(up.custom_field.clone(), window, cx));
            self.screenshot_json_input.update(cx, |f, cx| {
                f.set_value(up.custom_json_path.clone(), window, cx)
            });
            self.screenshot_upload_dirty = false;
        }
    }

    pub fn clear_snippet_draft(&mut self, window: &mut Window, cx: &mut Context<SettingsView>) {
        self.snippet_editing_id = None;
        self.snippet_whole_word = false;
        self.snippet_error = None;
        self.snippet_name_input
            .update(cx, |f, cx| f.set_value("", window, cx));
        self.snippet_keyword_input
            .update(cx, |f, cx| f.set_value("", window, cx));
        self.snippet_content_input
            .update(cx, |f, cx| f.set_value("", window, cx));
    }

    pub fn load_snippet_draft(
        &mut self,
        s: &Snippet,
        window: &mut Window,
        cx: &mut Context<SettingsView>,
    ) {
        self.snippet_editing_id = Some(s.id.clone());
        self.snippet_whole_word = s.whole_word;
        self.snippet_error = None;
        self.snippet_name_input
            .update(cx, |f, cx| f.set_value(s.name.clone(), window, cx));
        self.snippet_keyword_input
            .update(cx, |f, cx| f.set_value(s.keyword.clone(), window, cx));
        self.snippet_content_input
            .update(cx, |f, cx| f.set_value(s.content.clone(), window, cx));
    }

    pub fn clear_quicklink_draft(&mut self, window: &mut Window, cx: &mut Context<SettingsView>) {
        self.quicklink_editing_id = None;
        self.quicklink_allowed_scheme.clear();
        self.quicklink_error = None;
        self.quicklink_name_input
            .update(cx, |f, cx| f.set_value("", window, cx));
        self.quicklink_keyword_input
            .update(cx, |f, cx| f.set_value("", window, cx));
        self.quicklink_link_input
            .update(cx, |f, cx| f.set_value("", window, cx));
        self.quicklink_open_with_input
            .update(cx, |f, cx| f.set_value("", window, cx));
    }

    pub fn load_quicklink_draft(
        &mut self,
        q: &Quicklink,
        window: &mut Window,
        cx: &mut Context<SettingsView>,
    ) {
        self.quicklink_editing_id = Some(q.id.clone());
        self.quicklink_allowed_scheme = q.allowed_scheme.clone();
        self.quicklink_error = None;
        self.quicklink_name_input
            .update(cx, |f, cx| f.set_value(q.name.clone(), window, cx));
        self.quicklink_keyword_input
            .update(cx, |f, cx| f.set_value(q.keyword.clone(), window, cx));
        self.quicklink_link_input
            .update(cx, |f, cx| f.set_value(q.link.clone(), window, cx));
        self.quicklink_open_with_input
            .update(cx, |f, cx| f.set_value(q.open_with.clone(), window, cx));
    }
}

/// Renders the active panel if implemented, or `None` to fall back to the
/// placeholder body painting every [`RowAnchor`].
pub fn render_panel(
    view: &mut SettingsView,
    narrow: bool,
    compact: bool,
    cx: &mut Context<SettingsView>,
) -> Option<Div> {
    match view.active_panel() {
        PanelId::General => Some(general::render(view, narrow, cx)),
        PanelId::Appearance => Some(appearance::render(view, narrow, cx)),
        PanelId::Shortcuts => Some(shortcuts::render(view, narrow, compact, cx)),
        PanelId::Sources => Some(sources::render(view, narrow, cx)),
        PanelId::Files => Some(files::render(view, narrow, cx)),
        PanelId::WebSearch => Some(websearch::render(view, narrow, compact, cx)),
        PanelId::Clipboard => Some(clipboard::render(view, narrow, compact, cx)),
        PanelId::Snippets => Some(snippets::render(view, narrow, compact, cx)),
        PanelId::Quicklinks => Some(quicklinks::render(view, narrow, compact, cx)),
        PanelId::Emoji => Some(emoji::render(view, narrow, cx)),
        PanelId::Widgets => Some(widgets::render(view, narrow, compact, cx)),
        PanelId::Screenshot => Some(screenshot::render(view, narrow, compact, cx)),
        _ => None,
    }
}

/// Lazily hydrates live backend data when navigating into a panel.
pub fn ensure_loaded(view: &mut SettingsView, panel: PanelId, cx: &mut Context<SettingsView>) {
    match panel {
        PanelId::Shortcuts if !view.panels.shortcuts_loaded => {
            view.panels.shortcuts_loaded = true;
            refresh_shortcuts(view, cx);
        }
        PanelId::Files if !view.panels.drives_loaded => {
            view.panels.drives_loaded = true;
            refresh_drives(view, cx);
        }
        PanelId::WebSearch if !view.panels.websearch_loaded => {
            view.panels.websearch_loaded = true;
            refresh_websearch(view, cx);
        }
        PanelId::Clipboard if !view.panels.clipboard_loaded => {
            view.panels.clipboard_loaded = true;
            refresh_clipboard(view, cx);
        }
        PanelId::Snippets if !view.panels.snippets_loaded => {
            view.panels.snippets_loaded = true;
            refresh_snippets(view, cx);
        }
        PanelId::Quicklinks if !view.panels.quicklinks_loaded => {
            view.panels.quicklinks_loaded = true;
            refresh_quicklinks(view, cx);
        }
        PanelId::Emoji if !view.panels.emoji_loaded => {
            view.panels.emoji_loaded = true;
            refresh_emoji(view, cx);
        }
        _ => {}
    }
}

/// Refreshes keyboard reference, navigation keys, action shortcuts, and hotkey conflicts.
pub fn refresh_shortcuts(view: &SettingsView, cx: &mut Context<SettingsView>) {
    let brain = view.brain.clone();
    cx.spawn(async move |weak, cx| {
        polled("settings refresh shortcuts", async move {
            let reference = brain.keyboard_reference().await.unwrap_or_default();
            let nav = brain.navigation_keys().await.unwrap_or_default();
            let actions = brain.action_shortcuts().await.unwrap_or_default();
            let conflicts = brain.hotkey_conflicts().await;
            let _ = weak.update(cx, |view, cx| {
                view.panels.keyboard_reference = reference;
                view.panels.navigation_keys = nav;
                view.panels.action_shortcuts = actions;
                view.conflicts = conflicts;
                cx.notify();
            });
        })
        .await
    })
    .detach();
}

/// Refreshes mounted drives list from `SettingsBrain::list_drives`.
pub fn refresh_drives(view: &SettingsView, cx: &mut Context<SettingsView>) {
    let brain = view.brain.clone();
    cx.spawn(async move |weak, cx| {
        polled("settings refresh drives", async move {
            let drives = brain.list_drives().await.unwrap_or_default();
            let _ = weak.update(cx, |view, cx| {
                view.panels.drives = drives;
                cx.notify();
            });
        })
        .await
    })
    .detach();
}

/// Refreshes built-in search engines and detected browser profiles.
pub fn refresh_websearch(view: &SettingsView, cx: &mut Context<SettingsView>) {
    let brain = view.brain.clone();
    cx.spawn(async move |weak, cx| {
        polled("settings refresh websearch", async move {
            let engines = brain
                .search_engines()
                .await
                .unwrap_or_else(|_| flashrail_core::websearch::ENGINES.to_vec());
            let browsers = brain.browser_profiles().await.unwrap_or_default();
            let _ = weak.update(cx, |view, cx| {
                if !engines.is_empty() {
                    view.panels.engines = engines;
                }
                view.panels.browsers = browsers;
                cx.notify();
            });
        })
        .await
    })
    .detach();
}

/// Refreshes live stored clipboard item count.
pub fn refresh_clipboard(view: &SettingsView, cx: &mut Context<SettingsView>) {
    let brain = view.brain.clone();
    cx.spawn(async move |weak, cx| {
        polled("settings refresh clipboard", async move {
            let count = brain.clipboard_count().await.ok();
            let _ = weak.update(cx, |view, cx| {
                view.panels.clipboard_count = count;
                cx.notify();
            });
        })
        .await
    })
    .detach();
}

/// Refreshes saved snippets list.
pub fn refresh_snippets(view: &SettingsView, cx: &mut Context<SettingsView>) {
    let brain = view.brain.clone();
    cx.spawn(async move |weak, cx| {
        polled("settings refresh snippets", async move {
            let items = brain.list_snippets().await;
            let _ = weak.update(cx, |view, cx| {
                view.panels.snippets = items;
                cx.notify();
            });
        })
        .await
    })
    .detach();
}

/// Refreshes saved quicklinks list.
pub fn refresh_quicklinks(view: &SettingsView, cx: &mut Context<SettingsView>) {
    let brain = view.brain.clone();
    cx.spawn(async move |weak, cx| {
        polled("settings refresh quicklinks", async move {
            let items = brain.list_quicklinks().await;
            let _ = weak.update(cx, |view, cx| {
                view.panels.quicklinks = items;
                cx.notify();
            });
        })
        .await
    })
    .detach();
}

/// Refreshes Unicode emoji tone choices.
pub fn refresh_emoji(view: &SettingsView, cx: &mut Context<SettingsView>) {
    let brain = view.brain.clone();
    cx.spawn(async move |weak, cx| {
        polled("settings refresh emoji", async move {
            let tones = brain.emoji_tones().await;
            let _ = weak.update(cx, |view, cx| {
                view.panels.emoji_tones = tones;
                cx.notify();
            });
        })
        .await
    })
    .detach();
}
