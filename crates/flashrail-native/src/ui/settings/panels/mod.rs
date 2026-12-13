//! Modular Settings panel views and lazy per-panel state containers.
//!
//! All 21 panels are implemented natively across Slices W9.2, W9.3, and W9.4,
//! covering all 160 `RowAnchor`s with zero placeholder fallback.

pub mod about;
pub mod advanced;
pub mod ai;
pub mod appearance;
pub mod automations;
pub mod clipboard;
pub mod dictation;
pub mod emoji;
pub mod extensions;
pub mod files;
pub mod general;
pub mod mcp;
pub mod quicklinks;
pub mod screenshot;
pub mod scripts;
pub mod shortcuts;
pub mod snippets;
pub mod sources;
pub mod tts;
pub mod websearch;
pub mod widget_stage;
pub mod widgets;

use std::collections::HashMap;

use flashrail_core::activity::Done;
use flashrail_core::ai::ledger::Usage;
use flashrail_core::ai::mcp::client::Tool as McpTool;
use flashrail_core::catalog::Drive;
use flashrail_core::commands::ai::{HelloHere, Model as AiModel, Offer as AiOffer};
use flashrail_core::commands::automation::{Offer as AutomationOffer, Row as AutomationRow};
use flashrail_core::commands::diagnostics::Diagnostics;
use flashrail_core::commands::extensions::{ExtensionCost, GrantedTo};
use flashrail_core::commands::search::KnownBrowser;
use flashrail_core::commands::settings::{ActionShortcut, IndexPage, NavigationKey, ToneChoice};
use flashrail_core::commands::store::{ExtensionPreference, Installed};
use flashrail_core::commands::system::{VoiceDownloading, VoiceStatus};
use flashrail_core::dictation::assets::WhisperModel;
use flashrail_core::dictation::commands::HookState;
use flashrail_core::dictation::history::{
    Entry as DictationEntry, Range as HistoryRange, Stats as DictationStats,
};
use flashrail_core::dictation::models::{AudioInputDevice, LocalSetupStatus, SetupProgress};
use flashrail_core::keysheet::KeySection;
use flashrail_core::quicklinks::store::Quicklink;
use flashrail_core::snippets::store::Snippet;
use flashrail_core::store::updates::Standing as ExtensionUpdatesStanding;
use flashrail_core::timing::Report as TimingReport;
use flashrail_core::update::{Progress as UpdateProgress, UpdateState};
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
    pub keymap_selected_key: Option<SharedString>,
    pub action_filter_input: Entity<InputState>,
    pub action_filter: String,
    pub show_unbound_actions: bool,
    pub default_replace_selection: bool,
    pub binding_arg_input: Entity<InputState>,
    pub layout_editing_idx: Option<usize>,
    pub layout_name_input: Entity<InputState>,
    pub layout_x_input: Entity<InputState>,
    pub layout_y_input: Entity<InputState>,
    pub layout_w_input: Entity<InputState>,
    pub layout_h_input: Entity<InputState>,
    pub layout_error: Option<SharedString>,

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
    /// The search engines as last drawn, so one switched off keeps its row.
    pub engine_rows: Vec<flashrail_core::websearch::Offer>,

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
    pub snippet_collection_input: Entity<InputState>,
    pub snippet_tags_input: Entity<InputState>,
    pub snippet_only_in_input: Entity<InputState>,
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
    pub installed_widgets: Vec<flashrail_core::widgets::installed::WidgetRecord>,
    pub widget_page: widget_stage::WidgetPage,

    // Screenshot
    pub screenshot_imgur_input: Entity<InputState>,
    pub screenshot_imgur_revealed: bool,
    pub screenshot_url_input: Entity<InputState>,
    pub screenshot_field_input: Entity<InputState>,
    pub screenshot_json_input: Entity<InputState>,
    pub screenshot_upload_dirty: bool,
    pub screenshot_upload_error: Option<SharedString>,

    // AI Chat
    pub ai_loaded: bool,
    pub ai_offers: Vec<AiOffer>,
    pub ai_hello: Option<HelloHere>,
    pub ai_models: Vec<AiModel>,
    pub ai_models_loading: bool,
    pub ai_usage: Vec<Usage>,
    pub ai_model_input: Entity<InputState>,
    pub ai_address_input: Entity<InputState>,
    pub ai_key_input: Entity<InputState>,
    pub ai_key_revealed: bool,
    pub ai_searxng_input: Entity<InputState>,
    pub ai_fields_dirty: bool,
    pub ai_searxng_dirty: bool,
    pub ai_address_error: Option<SharedString>,
    pub ai_searxng_error: Option<SharedString>,
    pub ai_error: Option<SharedString>,

    // Dictation
    pub dictation_loaded: bool,
    pub dictation_hook: HookState,
    pub audio_devices: Vec<AudioInputDevice>,
    pub whisper_models: Vec<WhisperModel>,
    pub dictation_more_engines: Option<bool>,
    pub dictation_local_status: Option<LocalSetupStatus>,
    pub dictation_setup: Option<SetupProgress>,
    /// The speech model install drawn on its card, from Install to done.
    pub dictation_install: Option<dictation::InstallRun>,
    pub dictation_history: Vec<DictationEntry>,
    pub dictation_stats: DictationStats,
    pub dictation_stats_range: HistoryRange,
    pub dictation_key_input: Entity<InputState>,
    pub dictation_key_revealed: bool,
    pub dictation_endpoint_input: Entity<InputState>,
    pub dictation_instructions_input: Entity<InputState>,
    pub dictation_vocab_input: Entity<InputState>,
    pub dictation_filter_input: Entity<InputState>,
    pub dictation_filter: String,
    pub dictation_fields_dirty: bool,
    pub dictation_endpoint_error: Option<SharedString>,
    pub dictation_error: Option<SharedString>,

    // Text to Speech
    pub tts_loaded: bool,
    pub piper_voices: Vec<VoiceStatus>,
    pub voice_download: Option<VoiceDownloading>,
    pub tts_voice_input: Entity<InputState>,
    pub tts_address_input: Entity<InputState>,
    pub tts_key_input: Entity<InputState>,
    pub tts_key_revealed: bool,
    pub tts_model_input: Entity<InputState>,
    pub tts_dirty: bool,
    pub tts_address_error: Option<SharedString>,
    pub tts_error: Option<SharedString>,

    // Extensions
    pub extensions_loaded: bool,
    pub installed_extensions: Vec<Installed>,
    pub extension_updates: ExtensionUpdatesStanding,
    pub extension_costs: Vec<ExtensionCost>,
    pub extension_grants: Vec<GrantedTo>,
    pub ext_expanded: Option<String>,
    pub ext_prefs: HashMap<String, Vec<ExtensionPreference>>,
    pub ext_pref_editing: Option<(String, String, String, bool, bool)>,
    pub ext_pref_revealed: bool,
    pub ext_pref_value_input: Entity<InputState>,
    pub ext_token_input: Entity<InputState>,
    pub ext_token_revealed: bool,
    pub ext_token_dirty: bool,
    pub ext_error: Option<SharedString>,
    pub ext_note: Option<SharedString>,

    // Scripts
    pub scripts_timeout_input: Entity<InputState>,
    pub scripts_timeout_dirty: bool,
    pub scripts_timeout_error: Option<SharedString>,

    // MCP Servers
    pub mcp_name_input: Entity<InputState>,
    pub mcp_cmd_input: Entity<InputState>,
    pub mcp_args_input: Entity<InputState>,
    pub mcp_probing: Option<String>,
    pub mcp_probed: HashMap<String, Vec<McpTool>>,
    pub mcp_action_server: String,
    pub mcp_act_tool_input: Entity<InputState>,
    pub mcp_act_title_input: Entity<InputState>,
    pub mcp_act_kinds_input: Entity<InputState>,
    pub mcp_act_arg_input: Entity<InputState>,
    pub mcp_error: Option<SharedString>,

    // Automations
    pub automations_loaded: bool,
    pub automations: Vec<AutomationRow>,
    pub auto_offers: Vec<AutomationOffer>,
    pub auto_action: String,
    pub auto_when_kind: String,
    pub auto_name_input: Entity<InputState>,
    pub auto_target_input: Entity<InputState>,
    pub auto_hour_input: Entity<InputState>,
    pub auto_min_input: Entity<InputState>,
    pub auto_error: Option<SharedString>,
    pub auto_note: Option<SharedString>,

    // Advanced
    pub advanced_loaded: bool,
    pub activity: Vec<Done>,
    pub index_page: IndexPage,
    pub index_query_input: Entity<InputState>,
    pub index_query: String,
    pub index_mode: Option<String>,
    pub index_alias_editing: Option<String>,
    pub index_alias_input: Entity<InputState>,
    pub adv_excluded_input: Entity<InputState>,
    pub diagnostics: Diagnostics,
    pub timings: TimingReport,
    pub exported_diag_path: Option<SharedString>,
    pub adv_error: Option<SharedString>,
    pub adv_note: Option<SharedString>,

    // About
    pub about_loaded: bool,
    pub update_state: UpdateState,
    pub about_error: Option<SharedString>,
}

impl PanelsState {
    /// Creates per-panel `InputState` entities and returns their subscriptions
    /// so [`SettingsView`] holds them for the lifetime of the window.
    pub fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> (Self, Vec<Subscription>) {
        let action_filter_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Filter action shortcuts..."));
        let binding_arg_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Argument (optional)"));
        let layout_name_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Name (e.g. Left 70%)"));
        let layout_x_input = cx.new(|cx| InputState::new(window, cx).placeholder("X % (0)"));
        let layout_y_input = cx.new(|cx| InputState::new(window, cx).placeholder("Y % (0)"));
        let layout_w_input = cx.new(|cx| InputState::new(window, cx).placeholder("Width % (50)"));
        let layout_h_input = cx.new(|cx| InputState::new(window, cx).placeholder("Height % (100)"));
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
        let snippet_collection_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Collection (optional)"));
        let snippet_tags_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Tags (comma-separated)"));
        let snippet_only_in_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Only in apps (e.g. code.exe)"));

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

        // AI Chat inputs
        let ai_model_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Model ID (e.g. gpt-5.2)"));
        let ai_address_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("https://api.openai.com/v1"));
        let ai_key_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("API key")
                .masked(true)
        });
        let ai_searxng_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("https://search.example.com"));

        // Dictation inputs
        let dictation_key_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Cloud API key")
                .masked(true)
        });
        let dictation_endpoint_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("https://api.example.com/v1"));
        let dictation_instructions_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Formatting or tone instructions...")
        });
        let dictation_vocab_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Names, jargon, acronyms..."));
        let dictation_filter_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Filter transcripts..."));

        // TTS inputs
        let tts_voice_input = cx.new(|cx| InputState::new(window, cx).placeholder("alloy"));
        let tts_address_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("https://api.openai.com/v1"));
        let tts_key_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("API key")
                .masked(true)
        });
        let tts_model_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("gpt-4o-mini-tts"));

        // Extensions inputs
        let ext_pref_value_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("New value..."));
        let ext_token_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("ghp_... (optional)")
                .masked(true)
        });

        // Scripts input
        let scripts_timeout_input = cx.new(|cx| InputState::new(window, cx).placeholder("60"));

        // MCP inputs
        let mcp_name_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Name (e.g. github)"));
        let mcp_cmd_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Command (e.g. npx)"));
        let mcp_args_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Args (space-separated)"));
        let mcp_act_tool_input = cx.new(|cx| InputState::new(window, cx).placeholder("Tool name"));
        let mcp_act_title_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Title (optional)"));
        let mcp_act_kinds_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Kinds (e.g. file, text)"));
        let mcp_act_arg_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Arg name (optional)"));

        // Automations inputs
        let auto_name_input = cx.new(|cx| InputState::new(window, cx).placeholder("Trigger name"));
        let auto_target_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Target path or URL"));
        let auto_hour_input = cx.new(|cx| InputState::new(window, cx).placeholder("09"));
        let auto_min_input = cx.new(|cx| InputState::new(window, cx).placeholder("00"));

        // Advanced inputs
        let index_query_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search indexed commands..."));
        let index_alias_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Short alias..."));
        let adv_excluded_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Word to exclude..."));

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
                guard("settings web custom url input", || match event {
                    InputEvent::Change => {
                        let typed = field.read(cx).value().to_string();
                        view.panels.custom_url_dirty =
                            typed.trim() != view.prefs.web_search.custom_url;
                        view.panels.custom_url_error = websearch::validate_template(&typed, true);
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } | InputEvent::Blur => {
                        if view.panels.custom_url_dirty {
                            view.flush_websearch_custom_url(cx);
                        }
                    }
                    InputEvent::Focus => {}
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

        let widget_city_sub = cx.subscribe_in(
            &widget_city_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, window, cx| {
                guard("settings widget city input", || match event {
                    InputEvent::PressEnter { .. } => widgets::add_city(view, window, cx),
                    InputEvent::Change => {
                        view.panels.weather_error = None;
                        cx.notify();
                    }
                    InputEvent::Focus | InputEvent::Blur => {}
                })
            },
        );

        let weather_search_sub = cx.subscribe_in(
            &weather_search_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, window, cx| {
                guard("settings weather search input", || match event {
                    InputEvent::PressEnter { .. } => widgets::find_place(view, window, cx),
                    InputEvent::Change => {
                        view.panels.weather_error = None;
                        cx.notify();
                    }
                    InputEvent::Focus | InputEvent::Blur => {}
                })
            },
        );

        let weather_name_sub = cx.subscribe_in(
            &weather_name_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, _, cx| {
                guard("settings weather name input", || match event {
                    InputEvent::Change => {
                        view.panels.weather_dirty = true;
                        view.panels.weather_error = None;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } => {
                        if view.panels.weather_dirty {
                            view.flush_weather_place(cx);
                        }
                    }
                    InputEvent::Blur => {
                        let lat_ok = !view
                            .panels
                            .weather_lat_input
                            .read(cx)
                            .value()
                            .trim()
                            .is_empty();
                        let lon_ok = !view
                            .panels
                            .weather_lon_input
                            .read(cx)
                            .value()
                            .trim()
                            .is_empty();
                        if view.panels.weather_dirty && lat_ok && lon_ok {
                            view.flush_weather_place(cx);
                        }
                    }
                    InputEvent::Focus => {}
                })
            },
        );

        let weather_lat_sub = cx.subscribe_in(
            &weather_lat_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, _, cx| {
                guard("settings weather lat input", || match event {
                    InputEvent::Change => {
                        view.panels.weather_dirty = true;
                        view.panels.weather_error = None;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } => {
                        if view.panels.weather_dirty {
                            view.flush_weather_place(cx);
                        }
                    }
                    InputEvent::Blur => {
                        let lat_ok = !view
                            .panels
                            .weather_lat_input
                            .read(cx)
                            .value()
                            .trim()
                            .is_empty();
                        let lon_ok = !view
                            .panels
                            .weather_lon_input
                            .read(cx)
                            .value()
                            .trim()
                            .is_empty();
                        if view.panels.weather_dirty && lat_ok && lon_ok {
                            view.flush_weather_place(cx);
                        }
                    }
                    InputEvent::Focus => {}
                })
            },
        );

        let weather_lon_sub = cx.subscribe_in(
            &weather_lon_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, _, cx| {
                guard("settings weather lon input", || match event {
                    InputEvent::Change => {
                        view.panels.weather_dirty = true;
                        view.panels.weather_error = None;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } => {
                        if view.panels.weather_dirty {
                            view.flush_weather_place(cx);
                        }
                    }
                    InputEvent::Blur => {
                        let lat_ok = !view
                            .panels
                            .weather_lat_input
                            .read(cx)
                            .value()
                            .trim()
                            .is_empty();
                        let lon_ok = !view
                            .panels
                            .weather_lon_input
                            .read(cx)
                            .value()
                            .trim()
                            .is_empty();
                        if view.panels.weather_dirty && lat_ok && lon_ok {
                            view.flush_weather_place(cx);
                        }
                    }
                    InputEvent::Focus => {}
                })
            },
        );

        let screenshot_imgur_sub = cx.subscribe_in(
            &screenshot_imgur_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, _, cx| {
                guard("settings screenshot imgur input", || match event {
                    InputEvent::Change => {
                        view.panels.screenshot_upload_dirty = true;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } | InputEvent::Blur => {
                        if view.panels.screenshot_upload_dirty {
                            view.flush_screenshot_upload(cx);
                        }
                    }
                    InputEvent::Focus => {}
                })
            },
        );

        let screenshot_url_sub = cx.subscribe_in(
            &screenshot_url_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, _, cx| {
                guard("settings screenshot url input", || match event {
                    InputEvent::Change => {
                        view.panels.screenshot_upload_dirty = true;
                        view.panels.screenshot_upload_error = None;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } | InputEvent::Blur => {
                        if view.panels.screenshot_upload_dirty {
                            view.flush_screenshot_upload(cx);
                        }
                    }
                    InputEvent::Focus => {}
                })
            },
        );

        let screenshot_field_sub = cx.subscribe_in(
            &screenshot_field_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, _, cx| {
                guard("settings screenshot field input", || match event {
                    InputEvent::Change => {
                        view.panels.screenshot_upload_dirty = true;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } | InputEvent::Blur => {
                        if view.panels.screenshot_upload_dirty {
                            view.flush_screenshot_upload(cx);
                        }
                    }
                    InputEvent::Focus => {}
                })
            },
        );

        let screenshot_json_sub = cx.subscribe_in(
            &screenshot_json_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, _, cx| {
                guard("settings screenshot json input", || match event {
                    InputEvent::Change => {
                        view.panels.screenshot_upload_dirty = true;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } | InputEvent::Blur => {
                        if view.panels.screenshot_upload_dirty {
                            view.flush_screenshot_upload(cx);
                        }
                    }
                    InputEvent::Focus => {}
                })
            },
        );

        let ai_model_sub = cx.subscribe_in(
            &ai_model_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, _, cx| {
                guard("settings ai model input", || match event {
                    InputEvent::Change => {
                        view.panels.ai_fields_dirty = true;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } | InputEvent::Blur => {
                        if view.panels.ai_fields_dirty {
                            view.flush_ai_fields(cx);
                        }
                    }
                    InputEvent::Focus => {}
                })
            },
        );
        let ai_address_sub = cx.subscribe_in(
            &ai_address_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, _, cx| {
                guard("settings ai address input", || match event {
                    InputEvent::Change => {
                        view.panels.ai_fields_dirty = true;
                        view.panels.ai_address_error = None;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } | InputEvent::Blur => {
                        if view.panels.ai_fields_dirty {
                            view.flush_ai_fields(cx);
                        }
                    }
                    InputEvent::Focus => {}
                })
            },
        );
        let ai_key_sub = cx.subscribe_in(
            &ai_key_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, _, cx| {
                guard("settings ai key input", || match event {
                    InputEvent::Change => {
                        view.panels.ai_fields_dirty = true;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } | InputEvent::Blur => {
                        if view.panels.ai_fields_dirty {
                            view.flush_ai_fields(cx);
                        }
                    }
                    InputEvent::Focus => {}
                })
            },
        );
        let ai_searxng_sub = cx.subscribe_in(
            &ai_searxng_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, _, cx| {
                guard("settings ai searxng input", || match event {
                    InputEvent::Change => {
                        view.panels.ai_searxng_dirty = true;
                        view.panels.ai_searxng_error = None;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } | InputEvent::Blur => {
                        if view.panels.ai_searxng_dirty {
                            view.flush_ai_fields(cx);
                        }
                    }
                    InputEvent::Focus => {}
                })
            },
        );

        let dict_key_sub = cx.subscribe_in(
            &dictation_key_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, _, cx| {
                guard("settings dictation key input", || match event {
                    InputEvent::Change => {
                        view.panels.dictation_fields_dirty = true;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } | InputEvent::Blur => {
                        if view.panels.dictation_fields_dirty {
                            view.flush_dictation_fields(cx);
                        }
                    }
                    InputEvent::Focus => {}
                })
            },
        );
        let dict_ep_sub = cx.subscribe_in(
            &dictation_endpoint_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, _, cx| {
                guard("settings dictation endpoint input", || match event {
                    InputEvent::Change => {
                        view.panels.dictation_fields_dirty = true;
                        view.panels.dictation_endpoint_error = None;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } | InputEvent::Blur => {
                        if view.panels.dictation_fields_dirty {
                            view.flush_dictation_fields(cx);
                        }
                    }
                    InputEvent::Focus => {}
                })
            },
        );
        let dict_inst_sub = cx.subscribe_in(
            &dictation_instructions_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, _, cx| {
                guard("settings dictation instructions input", || match event {
                    InputEvent::Change => {
                        view.panels.dictation_fields_dirty = true;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } | InputEvent::Blur => {
                        if view.panels.dictation_fields_dirty {
                            view.flush_dictation_fields(cx);
                        }
                    }
                    InputEvent::Focus => {}
                })
            },
        );
        let dict_vocab_sub = cx.subscribe_in(
            &dictation_vocab_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, _, cx| {
                guard("settings dictation vocab input", || match event {
                    InputEvent::Change => {
                        view.panels.dictation_fields_dirty = true;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } | InputEvent::Blur => {
                        if view.panels.dictation_fields_dirty {
                            view.flush_dictation_fields(cx);
                        }
                    }
                    InputEvent::Focus => {}
                })
            },
        );
        let dict_filter_sub = cx.subscribe_in(
            &dictation_filter_input,
            window,
            |view: &mut SettingsView, field, event: &InputEvent, _, cx| {
                guard("settings dictation filter input", || {
                    if matches!(event, InputEvent::Change) {
                        let typed = field.read(cx).value().to_string();
                        if view.panels.dictation_filter != typed {
                            view.panels.dictation_filter = typed;
                            cx.notify();
                        }
                    }
                })
            },
        );

        let tts_voice_sub = cx.subscribe_in(
            &tts_voice_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, _, cx| {
                guard("settings tts voice input", || match event {
                    InputEvent::Change => {
                        view.panels.tts_dirty = true;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } | InputEvent::Blur => {
                        if view.panels.tts_dirty {
                            view.flush_tts_fields(cx);
                        }
                    }
                    InputEvent::Focus => {}
                })
            },
        );
        let tts_addr_sub = cx.subscribe_in(
            &tts_address_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, _, cx| {
                guard("settings tts address input", || match event {
                    InputEvent::Change => {
                        view.panels.tts_dirty = true;
                        view.panels.tts_address_error = None;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } | InputEvent::Blur => {
                        if view.panels.tts_dirty {
                            view.flush_tts_fields(cx);
                        }
                    }
                    InputEvent::Focus => {}
                })
            },
        );
        let tts_key_sub = cx.subscribe_in(
            &tts_key_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, _, cx| {
                guard("settings tts key input", || match event {
                    InputEvent::Change => {
                        view.panels.tts_dirty = true;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } | InputEvent::Blur => {
                        if view.panels.tts_dirty {
                            view.flush_tts_fields(cx);
                        }
                    }
                    InputEvent::Focus => {}
                })
            },
        );
        let tts_model_sub = cx.subscribe_in(
            &tts_model_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, _, cx| {
                guard("settings tts model input", || match event {
                    InputEvent::Change => {
                        view.panels.tts_dirty = true;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } | InputEvent::Blur => {
                        if view.panels.tts_dirty {
                            view.flush_tts_fields(cx);
                        }
                    }
                    InputEvent::Focus => {}
                })
            },
        );

        let ext_token_sub = cx.subscribe_in(
            &ext_token_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, _, cx| {
                guard("settings extensions github token input", || match event {
                    InputEvent::Change => {
                        view.panels.ext_token_dirty = true;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } | InputEvent::Blur => {
                        if view.panels.ext_token_dirty {
                            view.flush_extensions_token(cx);
                        }
                    }
                    InputEvent::Focus => {}
                })
            },
        );

        let ext_pref_value_sub = cx.subscribe_in(
            &ext_pref_value_input,
            window,
            |view: &mut SettingsView, field, event: &InputEvent, _, cx| {
                guard("settings extension pref value input", || {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        if let Some((ext_id, cmd_id, pref_name, is_secret, secret_is_set)) =
                            view.panels.ext_pref_editing.take()
                        {
                            view.panels.ext_pref_revealed = false;
                            let val = field.read(cx).value().trim().to_string();
                            if is_secret && val.is_empty() {
                                view.panels.ext_note = if secret_is_set {
                                    Some("Kept existing secret (use Clear to remove it).".into())
                                } else {
                                    None
                                };
                                cx.notify();
                            } else {
                                save_extension_pref(
                                    view,
                                    ext_id,
                                    cmd_id,
                                    pref_name,
                                    serde_json::Value::String(val),
                                    cx,
                                );
                            }
                        }
                    }
                })
            },
        );

        let scripts_timeout_sub = cx.subscribe_in(
            &scripts_timeout_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, _, cx| {
                guard("settings scripts timeout input", || match event {
                    InputEvent::Change => {
                        view.panels.scripts_timeout_dirty = true;
                        view.panels.scripts_timeout_error = None;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } | InputEvent::Blur => {
                        if view.panels.scripts_timeout_dirty {
                            view.flush_scripts_timeout(cx);
                        }
                    }
                    InputEvent::Focus => {}
                })
            },
        );

        let index_query_sub = cx.subscribe_in(
            &index_query_input,
            window,
            |view: &mut SettingsView, field, event: &InputEvent, _, cx| {
                guard("settings advanced index query input", || {
                    if matches!(event, InputEvent::Change) {
                        let typed = field.read(cx).value().to_string();
                        if view.panels.index_query != typed {
                            view.panels.index_query = typed;
                            refresh_index_rows(view, cx);
                        }
                    }
                })
            },
        );

        let mcp_name_sub = cx.subscribe_in(
            &mcp_name_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, _, cx| {
                guard("settings mcp name input", || {
                    if matches!(event, InputEvent::Change) {
                        view.panels.mcp_error = None;
                        cx.notify();
                    }
                })
            },
        );
        let mcp_cmd_sub = cx.subscribe_in(
            &mcp_cmd_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, _, cx| {
                guard("settings mcp cmd input", || {
                    if matches!(event, InputEvent::Change) {
                        view.panels.mcp_error = None;
                        cx.notify();
                    }
                })
            },
        );
        let mcp_act_tool_sub = cx.subscribe_in(
            &mcp_act_tool_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, _, cx| {
                guard("settings mcp action tool input", || {
                    if matches!(event, InputEvent::Change) {
                        view.panels.mcp_error = None;
                        cx.notify();
                    }
                })
            },
        );
        let auto_name_sub = cx.subscribe_in(
            &auto_name_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, _, cx| {
                guard("settings automations name input", || {
                    if matches!(event, InputEvent::Change) {
                        view.panels.auto_error = None;
                        cx.notify();
                    }
                })
            },
        );
        let auto_target_sub = cx.subscribe_in(
            &auto_target_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, _, cx| {
                guard("settings automations target input", || {
                    if matches!(event, InputEvent::Change) {
                        view.panels.auto_error = None;
                        cx.notify();
                    }
                })
            },
        );
        let auto_hour_sub = cx.subscribe_in(
            &auto_hour_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, _, cx| {
                guard("settings automations hour input", || {
                    if matches!(event, InputEvent::Change) {
                        view.panels.auto_error = None;
                        cx.notify();
                    }
                })
            },
        );
        let auto_min_sub = cx.subscribe_in(
            &auto_min_input,
            window,
            |view: &mut SettingsView, _, event: &InputEvent, _, cx| {
                guard("settings automations minute input", || {
                    if matches!(event, InputEvent::Change) {
                        view.panels.auto_error = None;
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
            keymap_selected_key: None,
            action_filter_input,
            action_filter: String::new(),
            show_unbound_actions: false,
            default_replace_selection: true,
            binding_arg_input,
            layout_editing_idx: None,
            layout_name_input,
            layout_x_input,
            layout_y_input,
            layout_w_input,
            layout_h_input,
            layout_error: None,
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
            engine_rows: Vec::new(),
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
            snippet_collection_input,
            snippet_tags_input,
            snippet_only_in_input,
            snippet_whole_word: true,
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
            installed_widgets: Vec::new(),
            widget_page: widget_stage::WidgetPage::default(),
            screenshot_imgur_input,
            screenshot_imgur_revealed: false,
            screenshot_url_input,
            screenshot_field_input,
            screenshot_json_input,
            screenshot_upload_dirty: false,
            screenshot_upload_error: None,
            ai_loaded: false,
            ai_offers: Vec::new(),
            ai_hello: None,
            ai_models: Vec::new(),
            ai_models_loading: false,
            ai_usage: Vec::new(),
            ai_model_input,
            ai_address_input,
            ai_key_input,
            ai_key_revealed: false,
            ai_searxng_input,
            ai_fields_dirty: false,
            ai_searxng_dirty: false,
            ai_address_error: None,
            ai_searxng_error: None,
            ai_error: None,
            dictation_loaded: false,
            dictation_hook: HookState::default(),
            audio_devices: Vec::new(),
            whisper_models: Vec::new(),
            dictation_more_engines: None,
            dictation_local_status: None,
            dictation_setup: None,
            dictation_install: None,
            dictation_history: Vec::new(),
            dictation_stats: DictationStats::default(),
            dictation_stats_range: HistoryRange::AllTime,
            dictation_key_input,
            dictation_key_revealed: false,
            dictation_endpoint_input,
            dictation_instructions_input,
            dictation_vocab_input,
            dictation_filter_input,
            dictation_filter: String::new(),
            dictation_fields_dirty: false,
            dictation_endpoint_error: None,
            dictation_error: None,
            tts_loaded: false,
            piper_voices: Vec::new(),
            voice_download: None,
            tts_voice_input,
            tts_address_input,
            tts_key_input,
            tts_key_revealed: false,
            tts_model_input,
            tts_dirty: false,
            tts_address_error: None,
            tts_error: None,
            extensions_loaded: false,
            installed_extensions: Vec::new(),
            extension_updates: ExtensionUpdatesStanding::default(),
            extension_costs: Vec::new(),
            extension_grants: Vec::new(),
            ext_expanded: None,
            ext_prefs: HashMap::new(),
            ext_pref_editing: None,
            ext_pref_revealed: false,
            ext_pref_value_input,
            ext_token_input,
            ext_token_revealed: false,
            ext_token_dirty: false,
            ext_error: None,
            ext_note: None,
            scripts_timeout_input,
            scripts_timeout_dirty: false,
            scripts_timeout_error: None,
            mcp_name_input,
            mcp_cmd_input,
            mcp_args_input,
            mcp_probing: None,
            mcp_probed: HashMap::new(),
            mcp_action_server: String::new(),
            mcp_act_tool_input,
            mcp_act_title_input,
            mcp_act_kinds_input,
            mcp_act_arg_input,
            mcp_error: None,
            automations_loaded: false,
            automations: Vec::new(),
            auto_offers: Vec::new(),
            auto_action: String::new(),
            auto_when_kind: "daily".to_string(),
            auto_name_input,
            auto_target_input,
            auto_hour_input,
            auto_min_input,
            auto_error: None,
            auto_note: None,
            advanced_loaded: false,
            activity: Vec::new(),
            index_page: IndexPage {
                rows: Vec::new(),
                total: 0,
            },
            index_query_input,
            index_query: String::new(),
            index_mode: None,
            index_alias_editing: None,
            index_alias_input,
            adv_excluded_input,
            diagnostics: Diagnostics::default(),
            timings: TimingReport {
                cold_start_ms: None,
                summons: Vec::new(),
                median_ms: None,
                sources: Vec::new(),
                extensions: Vec::new(),
                paints: Vec::new(),
            },
            exported_diag_path: None,
            adv_error: None,
            adv_note: None,
            about_loaded: false,
            update_state: UpdateState {
                progress: UpdateProgress::Unknown,
                current: String::new(),
                checked_recently: false,
            },
            about_error: None,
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
                widget_city_sub,
                weather_search_sub,
                weather_name_sub,
                weather_lat_sub,
                weather_lon_sub,
                screenshot_imgur_sub,
                screenshot_url_sub,
                screenshot_field_sub,
                screenshot_json_sub,
                ai_model_sub,
                ai_address_sub,
                ai_key_sub,
                ai_searxng_sub,
                dict_key_sub,
                dict_ep_sub,
                dict_inst_sub,
                dict_vocab_sub,
                dict_filter_sub,
                tts_voice_sub,
                tts_addr_sub,
                tts_key_sub,
                tts_model_sub,
                ext_token_sub,
                ext_pref_value_sub,
                scripts_timeout_sub,
                index_query_sub,
                mcp_name_sub,
                mcp_cmd_sub,
                mcp_act_tool_sub,
                auto_name_sub,
                auto_target_sub,
                auto_hour_sub,
                auto_min_sub,
            ],
        )
    }

    /// Clears all per-panel dirty draft flags and inline validation errors when
    /// preferences are replaced wholesale (Reset or Import Settings).
    pub fn clear_dirty_and_errors(&mut self) {
        self.custom_url_dirty = false;
        self.custom_url_error = None;
        self.weather_dirty = false;
        self.weather_error = None;
        self.screenshot_upload_dirty = false;
        self.screenshot_upload_error = None;
        self.ai_fields_dirty = false;
        self.ai_searxng_dirty = false;
        self.ai_address_error = None;
        self.ai_searxng_error = None;
        self.ai_error = None;
        self.dictation_fields_dirty = false;
        self.dictation_endpoint_error = None;
        self.dictation_error = None;
        self.tts_dirty = false;
        self.tts_address_error = None;
        self.tts_error = None;
        self.ext_token_dirty = false;
        self.ext_error = None;
        self.scripts_timeout_dirty = false;
        self.scripts_timeout_error = None;
        self.custom_url_needs_sync = true;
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
        if !self.ai_fields_dirty {
            let active = ai::active_provider(&prefs.ai);
            let model = active.map(|p| p.model.clone()).unwrap_or_default();
            let addr = active.map(|p| p.base_url.clone()).unwrap_or_default();
            let key = active.map(|p| p.api_key.clone()).unwrap_or_default();
            self.ai_model_input
                .update(cx, |f, cx| f.set_value(model, window, cx));
            self.ai_address_input
                .update(cx, |f, cx| f.set_value(addr, window, cx));
            self.ai_key_input
                .update(cx, |f, cx| f.set_value(key, window, cx));
            self.ai_fields_dirty = false;
        }
        if !self.ai_searxng_dirty {
            let searx = prefs.ai.search.clone();
            self.ai_searxng_input
                .update(cx, |f, cx| f.set_value(searx, window, cx));
            self.ai_searxng_dirty = false;
        }
        if !self.dictation_fields_dirty {
            let d = &prefs.dictation;
            let key = d.provider.api_key.clone().unwrap_or_default();
            let ep = d.provider.base_url.clone().unwrap_or_default();
            self.dictation_key_input
                .update(cx, |f, cx| f.set_value(key, window, cx));
            self.dictation_endpoint_input
                .update(cx, |f, cx| f.set_value(ep, window, cx));
            self.dictation_instructions_input.update(cx, |f, cx| {
                f.set_value(d.custom_instructions.clone(), window, cx)
            });
            self.dictation_vocab_input
                .update(cx, |f, cx| f.set_value(d.vocabulary.clone(), window, cx));
            self.dictation_fields_dirty = false;
        }
        if !self.tts_dirty {
            let tts = &prefs.tts;
            self.tts_voice_input
                .update(cx, |f, cx| f.set_value(tts.voice.clone(), window, cx));
            self.tts_address_input.update(cx, |f, cx| {
                f.set_value(
                    tts.provider.base_url.clone().unwrap_or_default(),
                    window,
                    cx,
                )
            });
            self.tts_key_input.update(cx, |f, cx| {
                f.set_value(tts.provider.api_key.clone().unwrap_or_default(), window, cx)
            });
            self.tts_model_input.update(cx, |f, cx| {
                f.set_value(
                    tts.provider.last_model_id.clone().unwrap_or_default(),
                    window,
                    cx,
                )
            });
            self.tts_dirty = false;
        }
        if !self.ext_token_dirty {
            let tok = prefs.store.github_token.clone().unwrap_or_default();
            self.ext_token_input
                .update(cx, |f, cx| f.set_value(tok, window, cx));
            self.ext_token_dirty = false;
        }
        if !self.scripts_timeout_dirty {
            let secs = prefs.scripts.timeout_seconds.to_string();
            self.scripts_timeout_input
                .update(cx, |f, cx| f.set_value(secs, window, cx));
            self.scripts_timeout_dirty = false;
        }
    }

    pub fn clear_snippet_draft(&mut self, window: &mut Window, cx: &mut Context<SettingsView>) {
        self.snippet_editing_id = None;
        self.snippet_whole_word = true;
        self.snippet_error = None;
        self.snippet_name_input
            .update(cx, |f, cx| f.set_value("", window, cx));
        self.snippet_keyword_input
            .update(cx, |f, cx| f.set_value("", window, cx));
        self.snippet_content_input
            .update(cx, |f, cx| f.set_value("", window, cx));
        self.snippet_collection_input
            .update(cx, |f, cx| f.set_value("", window, cx));
        self.snippet_tags_input
            .update(cx, |f, cx| f.set_value("", window, cx));
        self.snippet_only_in_input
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
        self.snippet_collection_input
            .update(cx, |f, cx| f.set_value(s.collection.clone(), window, cx));
        let tags = s.tags.join(", ");
        self.snippet_tags_input
            .update(cx, |f, cx| f.set_value(tags, window, cx));
        let only_in = s.only_in.join(", ");
        self.snippet_only_in_input
            .update(cx, |f, cx| f.set_value(only_in, window, cx));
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

/// Exhaustively renders the active Settings panel, `across` wide, for all 21 [`PanelId`]s.
pub fn render_panel(
    view: &mut SettingsView,
    across: f32,
    narrow: bool,
    compact: bool,
    cx: &mut Context<SettingsView>,
) -> Div {
    match view.active_panel() {
        PanelId::General => general::render(view, narrow, cx),
        PanelId::Appearance => appearance::render(view, narrow, cx),
        PanelId::Shortcuts => shortcuts::render(view, narrow, compact, cx),
        PanelId::Sources => sources::render(view, narrow, cx),
        PanelId::Files => files::render(view, narrow, cx),
        PanelId::WebSearch => websearch::render(view, narrow, compact, cx),
        PanelId::Clipboard => clipboard::render(view, narrow, compact, cx),
        PanelId::Snippets => snippets::render(view, narrow, compact, cx),
        PanelId::Quicklinks => quicklinks::render(view, narrow, compact, cx),
        PanelId::Emoji => emoji::render(view, narrow, cx),
        PanelId::Widgets => widgets::render(view, across, narrow, compact, cx),
        PanelId::Screenshot => screenshot::render(view, narrow, compact, cx),
        PanelId::Ai => ai::render(view, narrow, compact, cx),
        PanelId::Dictation => dictation::render(view, narrow, compact, cx),
        PanelId::Tts => tts::render(view, narrow, compact, cx),
        PanelId::Extensions => extensions::render(view, narrow, compact, cx),
        PanelId::Scripts => scripts::render(view, narrow, compact, cx),
        PanelId::Mcp => mcp::render(view, narrow, compact, cx),
        PanelId::Automations => automations::render(view, narrow, compact, cx),
        PanelId::Advanced => advanced::render(view, narrow, compact, cx),
        PanelId::About => about::render(view, narrow, cx),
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
        PanelId::Clipboard => {
            view.panels.clipboard_loaded = true;
            refresh_clipboard(view, cx);
        }
        PanelId::Widgets => widget_stage::refresh(view, cx),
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
        PanelId::Ai if !view.panels.ai_loaded => {
            view.panels.ai_loaded = true;
            refresh_ai(view, cx);
        }
        PanelId::Dictation => {
            view.panels.dictation_loaded = true;
            refresh_dictation(view, cx);
        }
        PanelId::Tts if !view.panels.tts_loaded => {
            view.panels.tts_loaded = true;
            refresh_tts(view, cx);
        }
        PanelId::Extensions if !view.panels.extensions_loaded => {
            view.panels.extensions_loaded = true;
            refresh_extensions(view, cx);
        }
        PanelId::Automations if !view.panels.automations_loaded => {
            view.panels.automations_loaded = true;
            refresh_automations(view, cx);
        }
        PanelId::Advanced => {
            view.panels.advanced_loaded = true;
            refresh_advanced(view, cx);
        }
        PanelId::About if !view.panels.about_loaded => {
            view.panels.about_loaded = true;
            refresh_about(view, cx);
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

/// Refreshes AI known offers, Windows Hello readiness, and usage ledger.
pub fn refresh_ai(view: &mut SettingsView, cx: &mut Context<SettingsView>) {
    view.panels.ai_offers = view.brain.ai_known();
    let brain = view.brain.clone();
    cx.spawn(async move |weak, cx| {
        polled("settings refresh ai", async move {
            let hello = brain.ai_hello().await.ok();
            let usage = brain.ai_usage().await;
            let _ = weak.update(cx, |view, cx| {
                view.panels.ai_hello = hello;
                view.panels.ai_usage = usage;
                cx.notify();
            });
        })
        .await
    })
    .detach();
}

/// Fetches available models for the currently active AI provider.
pub fn refresh_ai_models(view: &mut SettingsView, cx: &mut Context<SettingsView>) {
    let Some(provider) = ai::active_provider(&view.prefs.ai).cloned() else {
        return;
    };
    view.panels.ai_models_loading = true;
    view.panels.ai_error = None;
    cx.notify();
    let brain = view.brain.clone();
    cx.spawn(async move |weak, cx| {
        polled("settings refresh ai models", async move {
            let res = brain.ai_models(provider).await;
            let _ = weak.update(cx, |view, cx| {
                view.panels.ai_models_loading = false;
                match res {
                    Ok(models) => {
                        view.panels.ai_models = models;
                        view.panels.ai_error = None;
                    }
                    Err(err) => {
                        view.panels.ai_error = Some(err.into());
                    }
                }
                cx.notify();
            });
        })
        .await
    })
    .detach();
}

/// Refreshes dictation hook status, audio inputs, Whisper models, local status,
/// transcript history, and speaking statistics.
pub fn refresh_dictation(view: &SettingsView, cx: &mut Context<SettingsView>) {
    let brain = view.brain.clone();
    let range = view.panels.dictation_stats_range;
    cx.spawn(async move |weak, cx| {
        polled("settings refresh dictation", async move {
            let hook = brain.dictation_hook_state().await;
            let devices = brain.list_audio_input_devices().await.unwrap_or_default();
            let models = brain.list_whisper_models().await;
            let local = brain.get_local_dictation_status().await;
            let history = brain.dictation_history().await;
            let stats = brain.dictation_stats(range).await;
            let _ = weak.update(cx, |view, cx| {
                view.panels.dictation_hook = hook;
                view.panels.audio_devices = devices;
                view.panels.whisper_models = models;
                view.whisper_update_dot = local.engine.update.is_some();
                if let (None, Some(id)) = (&view.panels.dictation_install, &local.installing) {
                    view.panels.dictation_install = Some(dictation::InstallRun::new(id.clone()));
                }
                view.panels.dictation_local_status = Some(local);
                view.panels.dictation_history = history;
                view.panels.dictation_stats = stats;
                cx.notify();
            });
        })
        .await
    })
    .detach();
}

/// Refreshes dictation transcript history and stats.
pub fn refresh_dictation_history(view: &SettingsView, cx: &mut Context<SettingsView>) {
    let brain = view.brain.clone();
    let range = view.panels.dictation_stats_range;
    cx.spawn(async move |weak, cx| {
        polled("settings refresh dictation history", async move {
            let history = brain.dictation_history().await;
            let stats = brain.dictation_stats(range).await;
            let _ = weak.update(cx, |view, cx| {
                view.panels.dictation_history = history;
                view.panels.dictation_stats = stats;
                cx.notify();
            });
        })
        .await
    })
    .detach();
}

/// Refreshes dictation statistics for the currently selected range.
pub fn refresh_dictation_stats(view: &SettingsView, cx: &mut Context<SettingsView>) {
    let brain = view.brain.clone();
    let range = view.panels.dictation_stats_range;
    cx.spawn(async move |weak, cx| {
        polled("settings refresh dictation stats", async move {
            let stats = brain.dictation_stats(range).await;
            let _ = weak.update(cx, |view, cx| {
                view.panels.dictation_stats = stats;
                cx.notify();
            });
        })
        .await
    })
    .detach();
}

/// Refreshes offline Piper voice statuses.
pub fn refresh_tts(view: &SettingsView, cx: &mut Context<SettingsView>) {
    let brain = view.brain.clone();
    cx.spawn(async move |weak, cx| {
        polled("settings refresh tts", async move {
            let voices = brain.piper_voices().await;
            let _ = weak.update(cx, |view, cx| {
                view.panels.piper_voices = voices;
                cx.notify();
            });
        })
        .await
    })
    .detach();
}

/// Refreshes installed extensions, updates standing, costs, grants, and Node status.
pub fn refresh_extensions(view: &SettingsView, cx: &mut Context<SettingsView>) {
    let brain = view.brain.clone();
    cx.spawn(async move |weak, cx| {
        polled("settings refresh extensions", async move {
            let installed = brain.installed_extensions().await.unwrap_or_default();
            let updates = brain.extension_updates().await.unwrap_or_default();
            let costs = brain.extension_resources().await.unwrap_or_default();
            let grants = brain.extension_grants().await;
            let diag = brain.diagnostics().await.ok();
            let _ = weak.update(cx, |view, cx| {
                view.extension_update_dot = !updates.behind.is_empty();
                view.panels.installed_extensions = installed;
                view.panels.extension_updates = updates;
                view.panels.extension_costs = costs;
                view.panels.extension_grants = grants;
                if let Some(d) = diag {
                    view.panels.diagnostics = d;
                }
                cx.notify();
            });
        })
        .await
    })
    .detach();
}

/// Loads per-extension preferences when an extension card is expanded.
pub fn load_extension_prefs(
    view: &SettingsView,
    extension: String,
    cx: &mut Context<SettingsView>,
) {
    let brain = view.brain.clone();
    cx.spawn(async move |weak, cx| {
        polled("settings load extension prefs", async move {
            let res = brain.extension_preferences(extension.clone()).await;
            let _ = weak.update(cx, |view, cx| {
                match res {
                    Ok(list) => {
                        view.panels.ext_prefs.insert(extension, list);
                    }
                    Err(err) => {
                        view.panels.ext_error = Some(err.into());
                    }
                }
                cx.notify();
            });
        })
        .await
    })
    .detach();
}

/// Saves a single extension preference value and reloads that extension's list.
pub fn save_extension_pref(
    view: &SettingsView,
    extension: String,
    command: String,
    name: String,
    value: serde_json::Value,
    cx: &mut Context<SettingsView>,
) {
    let brain = view.brain.clone();
    let saved_name = name.clone();
    cx.spawn(async move |weak, cx| {
        polled("settings save extension pref", async move {
            let res = brain
                .set_extension_preference(extension.clone(), command, name, value)
                .await;
            let reloaded = brain.extension_preferences(extension.clone()).await;
            let _ = weak.update(cx, |view, cx| {
                match res {
                    Ok(()) => {
                        view.panels.ext_error = None;
                        view.panels.ext_note =
                            Some(format!("Saved preference \"{saved_name}\".").into());
                        if let Ok(list) = reloaded {
                            view.panels.ext_prefs.insert(extension, list);
                        }
                    }
                    Err(err) => {
                        view.panels.ext_note = None;
                        view.panels.ext_error = Some(err.into());
                    }
                }
                cx.notify();
            });
        })
        .await
    })
    .detach();
}

/// Refreshes Task Scheduler automation triggers and schedulable action offers.
pub fn refresh_automations(view: &SettingsView, cx: &mut Context<SettingsView>) {
    let brain = view.brain.clone();
    cx.spawn(async move |weak, cx| {
        polled("settings refresh automations", async move {
            let rows = brain.automations().await;
            let offers = brain.schedulable().await;
            let _ = weak.update(cx, |view, cx| {
                match rows {
                    Ok(list) => {
                        view.panels.automations = list;
                        view.panels.auto_error = None;
                    }
                    Err(err) => {
                        view.panels.auto_error = Some(err.into());
                    }
                }
                view.panels.auto_offers = offers;
                cx.notify();
            });
        })
        .await
    })
    .detach();
}

/// Refreshes Activity log, IndexList page, Diagnostics, and Timings.
pub fn refresh_advanced(view: &SettingsView, cx: &mut Context<SettingsView>) {
    let brain = view.brain.clone();
    let query = view.panels.index_query.clone();
    let mode = view.panels.index_mode.clone();
    cx.spawn(async move |weak, cx| {
        polled("settings refresh advanced", async move {
            let activity = brain.activity().await;
            let page = brain.index_rows(query, mode).await.unwrap_or(IndexPage {
                rows: Vec::new(),
                total: 0,
            });
            let diag = brain.diagnostics().await.ok();
            let timings = brain.timings().await;
            let _ = weak.update(cx, |view, cx| {
                view.panels.activity = activity;
                view.panels.index_page = page;
                if let Some(d) = diag {
                    view.panels.diagnostics = d;
                }
                view.panels.timings = timings;
                cx.notify();
            });
        })
        .await
    })
    .detach();
}

/// Refreshes only `IndexList` rows for the current search query & mode filter.
pub fn refresh_index_rows(view: &SettingsView, cx: &mut Context<SettingsView>) {
    let brain = view.brain.clone();
    let query = view.panels.index_query.clone();
    let mode = view.panels.index_mode.clone();
    cx.spawn(async move |weak, cx| {
        polled("settings refresh index rows", async move {
            let page = brain.index_rows(query, mode).await.unwrap_or(IndexPage {
                rows: Vec::new(),
                total: 0,
            });
            let _ = weak.update(cx, |view, cx| {
                view.panels.index_page = page;
                cx.notify();
            });
        })
        .await
    })
    .detach();
}

/// Persists a command hotkey via `SettingsBrain::set_command_hotkey` and refreshes rows.
pub fn save_command_hotkey(
    view: &SettingsView,
    command: String,
    accelerator: String,
    cx: &mut Context<SettingsView>,
) {
    let brain = view.brain.clone();
    cx.spawn(async move |weak, cx| {
        polled("settings set command hotkey", async move {
            let res = brain.set_command_hotkey(command, accelerator).await;
            let _ = weak.update(cx, |view, cx| {
                if let Ok(prefs) = res {
                    view.prefs.bindings = prefs.bindings.clone();
                    view.last_saved_prefs.bindings = prefs.bindings;
                }
                refresh_index_rows(view, cx);
            });
        })
        .await
    })
    .detach();
}

/// Refreshes live signed-updater state and diagnostics version for the About panel.
pub fn refresh_about(view: &SettingsView, cx: &mut Context<SettingsView>) {
    let brain = view.brain.clone();
    cx.spawn(async move |weak, cx| {
        polled("settings refresh about", async move {
            let state = brain.update_state().await;
            let diag = brain.diagnostics().await.ok();
            let _ = weak.update(cx, |view, cx| {
                if let Some(d) = diag {
                    view.panels.diagnostics = d;
                }
                view.apply_update_state(state, cx);
            });
        })
        .await
    })
    .detach();
}
