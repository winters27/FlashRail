//! Modular Settings panel views and lazy per-panel state containers.
//!
//! Slice W9.2 implements the 6 Core Panels (`General`, `Appearance`,
//! `Shortcuts`, `Sources`, `Files`, `Web Search`). Remaining panels fall back
//! cleanly to the placeholder body painting every [`RowAnchor`] until W9.3/W9.4.

pub mod appearance;
pub mod files;
pub mod general;
pub mod shortcuts;
pub mod sources;
pub mod websearch;

use flashrail_core::catalog::Drive;
use flashrail_core::commands::search::KnownBrowser;
use flashrail_core::commands::settings::{ActionShortcut, NavigationKey};
use flashrail_core::keysheet::KeySection;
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
        };
        (
            state,
            vec![
                action_filter_sub,
                custom_url_sub,
                fallback_name_sub,
                fallback_url_sub,
            ],
        )
    }

    /// Synchronizes panel text inputs when preferences reload from disk or Reset.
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
