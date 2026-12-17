//! Dev/review visual screenshot capture mode (`--settings-shot [out_dir]`).
//!
//! Launches a real GPU-rendered GPUI `SettingsView` window backed by a richly
//! seeded in-memory `FakeSettingsBrain` (zero writes to real user preferences),
//! steps through representative panels, themes, and narrow drawer/search states,
//! and writes real PNG captures via `flashrail_core::capture::window`
//! (`PrintWindow(PW_RENDERFULLCONTENT)` cropped to `DWMWA_EXTENDED_FRAME_BOUNDS`).

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use flashrail_core::ai::catalog::effort;
use flashrail_core::ai::catalog::naming;
use flashrail_core::ai::catalog::offers::{self, OfferInputs};
use flashrail_core::ai::catalog::{
    plans, recognize, words, KeyButton, KeyCard, KeyCheck, KeyFacts, ListedModel, Listing, Plan,
    PlanSource, Service, ServiceSpend, Spending, Tone, Verdict,
};
use flashrail_core::ai::chat::Spent;
use flashrail_core::ai::provider::{Provider, Wire};
use flashrail_core::catalog::{Drive, Kind as DriveKind};
use flashrail_core::commands::diagnostics::Diagnostics;
use flashrail_core::commands::search::KnownBrowser;
use flashrail_core::commands::store::{Installed, InstalledCommand, PermissionState};
use flashrail_core::commands::system::VoiceStatus;
use flashrail_core::dictation::assets::{Engine as DictationEngine, WhisperModel};
use flashrail_core::dictation::history::{Entry as DictationEntry, Stats as DictationStats};
use flashrail_core::dictation::models::AudioInputDevice;
use flashrail_core::preferences::{Appearance, Theme};
use flashrail_core::presenter::Look;
use flashrail_core::quicklinks::store::Quicklink;
use flashrail_core::snippets::store::Snippet;
use flashrail_core::status::Trouble;
use flashrail_core::update::{Progress as UpdateProgress, UpdateState};
use gpui_kit::{App, AsyncApp, Context};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Gdi::{
    RedrawWindow, RDW_FRAME, RDW_INVALIDATE, RDW_UPDATENOW,
};
use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;

use crate::ui::drain::{place_window_between_updates, show_window_between_updates};
use crate::ui::guard::polled;
use crate::ui::settings::brain::FakeSettingsBrain;
use crate::ui::settings::onboarding::{self, Step};
use crate::ui::settings::panels::ai_keys::{self, Checking, NamingAt, Run};
use crate::ui::settings::search::{PanelId, RowAnchor};
use crate::ui::settings::{open_settings_window, FocusZone, SettingsView};
use crate::ui::theme;

struct ShotSpec {
    name: &'static str,
    panel: PanelId,
    theme: Theme,
    width: i32,
    height: i32,
    drawer_open: bool,
    search_query: Option<&'static str>,
    focus_panel_control: Option<usize>,
    anchor: Option<RowAnchor>,
    screenshot_more_open: bool,
}

const SHOTS: &[ShotSpec] = &[
    ShotSpec {
        name: "01_general_dark",
        panel: PanelId::General,
        theme: Theme::Spectral,
        width: 1040,
        height: 760,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: None,
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "02_appearance_dark",
        panel: PanelId::Appearance,
        theme: Theme::Spectral,
        width: 1040,
        height: 760,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: None,
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "03_appearance_light",
        panel: PanelId::Appearance,
        theme: Theme::FrostLight,
        width: 1040,
        height: 760,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: None,
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "04_shortcuts_keymap",
        panel: PanelId::Shortcuts,
        theme: Theme::Spectral,
        width: 1040,
        height: 760,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: None,
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "05_files_d332",
        panel: PanelId::Files,
        theme: Theme::Spectral,
        width: 1040,
        height: 760,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: None,
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "06_websearch",
        panel: PanelId::WebSearch,
        theme: Theme::Spectral,
        width: 1040,
        height: 760,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: None,
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "07_ai_provider",
        panel: PanelId::Ai,
        theme: Theme::Spectral,
        width: 1040,
        height: 760,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: None,
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "08_dictation",
        panel: PanelId::Dictation,
        theme: Theme::Spectral,
        width: 1040,
        height: 760,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: None,
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "08b_dictation_speech_model",
        panel: PanelId::Dictation,
        theme: Theme::Spectral,
        width: 1040,
        height: 760,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: Some(RowAnchor::DictationSpeechModel),
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "08d_dictation_installing",
        panel: PanelId::Dictation,
        theme: Theme::Spectral,
        width: 1040,
        height: 760,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: Some(RowAnchor::DictationSpeechModel),
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "08d_dictation_installing_light",
        panel: PanelId::Dictation,
        theme: Theme::FrostLight,
        width: 1040,
        height: 760,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: Some(RowAnchor::DictationSpeechModel),
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "08c_dictation_more_engines",
        panel: PanelId::Dictation,
        theme: Theme::Spectral,
        width: 1040,
        height: 760,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: Some(RowAnchor::DictationBackend),
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "08e_dictation_nano",
        panel: PanelId::Dictation,
        theme: Theme::Spectral,
        width: 1040,
        height: 760,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: Some(RowAnchor::DictationSpeechModel),
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "09_about",
        panel: PanelId::About,
        theme: Theme::Spectral,
        width: 1040,
        height: 760,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: None,
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "10_narrow_drawer_search",
        panel: PanelId::General,
        theme: Theme::Spectral,
        width: 640,
        height: 720,
        drawer_open: true,
        search_query: Some("theme"),
        focus_panel_control: None,
        anchor: None,
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "11_keyboard_focus_ring",
        panel: PanelId::General,
        theme: Theme::Spectral,
        width: 1040,
        height: 760,
        drawer_open: false,
        search_query: None,
        focus_panel_control: Some(1),
        anchor: None,
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "12_screenshot_dark",
        panel: PanelId::Screenshot,
        theme: Theme::Spectral,
        width: 1040,
        height: 760,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: None,
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "13_screenshot_expanded_dark",
        panel: PanelId::Screenshot,
        theme: Theme::Spectral,
        width: 1040,
        height: 760,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: Some(RowAnchor::ScreenshotRecordFormat),
        screenshot_more_open: true,
    },
    ShotSpec {
        name: "14_screenshot_light",
        panel: PanelId::Screenshot,
        theme: Theme::FrostLight,
        width: 1040,
        height: 760,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: None,
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "15_screenshot_expanded_light",
        panel: PanelId::Screenshot,
        theme: Theme::FrostLight,
        width: 1040,
        height: 760,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: Some(RowAnchor::ScreenshotRecordFormat),
        screenshot_more_open: true,
    },
    ShotSpec {
        name: "16_screenshot_shortcuts_dark",
        panel: PanelId::Screenshot,
        theme: Theme::Spectral,
        width: 1040,
        height: 760,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: Some(RowAnchor::ScreenshotHotkey),
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "17_screenshot_shortcuts_light",
        panel: PanelId::Screenshot,
        theme: Theme::FrostLight,
        width: 1040,
        height: 760,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: Some(RowAnchor::ScreenshotHotkey),
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "18_widgets_gallery_dark",
        panel: PanelId::Widgets,
        theme: Theme::Spectral,
        width: 1040,
        height: 1180,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: None,
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "18b_widgets_weather_dark",
        panel: PanelId::Widgets,
        theme: Theme::Spectral,
        width: 1040,
        height: 1020,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: Some(RowAnchor::WidgetsWeather),
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "18h_widgets_playing_dark",
        panel: PanelId::Widgets,
        theme: Theme::Spectral,
        width: 1040,
        height: 1020,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: Some(RowAnchor::WidgetsNowPlaying),
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "18c_widgets_world_dark",
        panel: PanelId::Widgets,
        theme: Theme::Spectral,
        width: 1040,
        height: 1020,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: Some(RowAnchor::WidgetsWorldClock),
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "18d_widgets_empty_dark",
        panel: PanelId::Widgets,
        theme: Theme::Spectral,
        width: 1040,
        height: 1180,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: None,
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "18e_widgets_narrow_dark",
        panel: PanelId::Widgets,
        theme: Theme::Spectral,
        width: 640,
        height: 1180,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: None,
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "18f_widgets_focused_dark",
        panel: PanelId::Widgets,
        theme: Theme::Spectral,
        width: 1040,
        height: 760,
        drawer_open: false,
        search_query: None,
        focus_panel_control: Some(2),
        anchor: None,
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "18g_widgets_gallery_light",
        panel: PanelId::Widgets,
        theme: Theme::FrostLight,
        width: 1040,
        height: 1180,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: None,
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "20a_welcome_dark",
        panel: PanelId::Widgets,
        theme: Theme::Spectral,
        width: 1040,
        height: 780,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: None,
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "20p_welcome_opening_dark",
        panel: PanelId::Widgets,
        theme: Theme::Spectral,
        width: 1040,
        height: 780,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: None,
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "20b_shortcut_dark",
        panel: PanelId::Widgets,
        theme: Theme::Spectral,
        width: 1040,
        height: 780,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: None,
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "20c_look_dark",
        panel: PanelId::Widgets,
        theme: Theme::Spectral,
        width: 1040,
        height: 780,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: None,
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "20d_widgets_dark",
        panel: PanelId::Widgets,
        theme: Theme::Spectral,
        width: 1040,
        height: 780,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: None,
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "20e_more_dark",
        panel: PanelId::Widgets,
        theme: Theme::Spectral,
        width: 1040,
        height: 780,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: None,
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "20f_shortcut_taken_dark",
        panel: PanelId::Widgets,
        theme: Theme::Spectral,
        width: 1040,
        height: 780,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: None,
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "20g_widgets_city_dark",
        panel: PanelId::Widgets,
        theme: Theme::Spectral,
        width: 1040,
        height: 780,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: None,
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "20h_welcome_narrow_dark",
        panel: PanelId::Widgets,
        theme: Theme::Spectral,
        width: 640,
        height: 640,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: None,
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "20i_more_narrow_dark",
        panel: PanelId::Widgets,
        theme: Theme::Spectral,
        width: 640,
        height: 640,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: None,
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "20j_welcome_light",
        panel: PanelId::Widgets,
        theme: Theme::FrostLight,
        width: 1040,
        height: 780,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: None,
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "20k_shortcut_light",
        panel: PanelId::Widgets,
        theme: Theme::FrostLight,
        width: 1040,
        height: 780,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: None,
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "20l_look_light",
        panel: PanelId::Widgets,
        theme: Theme::FrostLight,
        width: 1040,
        height: 780,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: None,
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "20m_widgets_light",
        panel: PanelId::Widgets,
        theme: Theme::FrostLight,
        width: 1040,
        height: 780,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: None,
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "20n_more_light",
        panel: PanelId::Widgets,
        theme: Theme::FrostLight,
        width: 1040,
        height: 780,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: None,
        screenshot_more_open: false,
    },
    ShotSpec {
        name: "20o_look_ember",
        panel: PanelId::Widgets,
        theme: Theme::Ember,
        width: 1040,
        height: 780,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor: None,
        screenshot_more_open: false,
    },
    ai_shot("40_ai_empty_dark", Theme::Spectral, None),
    ai_shot("41_ai_checking_dark", Theme::Spectral, None),
    ai_shot("42_ai_google_unknown_plan_dark", Theme::Spectral, None),
    ai_shot("43_ai_need_service_dark", Theme::Spectral, None),
    ai_shot("44_ai_second_key_dark", Theme::Spectral, None),
    ai_shot("45_ai_free_plan_dark", Theme::Spectral, None),
    ai_shot("46_ai_billed_dark", Theme::Spectral, None),
    ai_shot("47_ai_three_keys_dark", Theme::Spectral, Some(RowAnchor::AiProvider)),
    ai_shot("48_ai_not_for_chat_open_dark", Theme::Spectral, Some(RowAnchor::AiModel)),
    ai_shot("49_ai_spending_dark", Theme::Spectral, Some(RowAnchor::AiSpending)),
    ai_shot("50_ai_advanced_dark", Theme::Spectral, Some(RowAnchor::AiAddress)),
    ai_shot("51_ai_google_light", Theme::FrostLight, None),
    ai_shot("52_ai_refused_dark", Theme::Spectral, None),
    ai_shot("53_ai_still_checking_dark", Theme::Spectral, None),
    ai_shot("54_ai_custom_form_dark", Theme::Spectral, Some(RowAnchor::AiKey)),
    ai_shot("55_ai_instructions_dark", Theme::Spectral, Some(RowAnchor::AiInstructions)),
    ai_shot("56_ai_instructions_light", Theme::FrostLight, Some(RowAnchor::AiInstructions)),
    ai_shot("55_ai_naming_dark", Theme::Spectral, None),
    ai_shot("56_ai_two_keys_named_dark", Theme::Spectral, Some(RowAnchor::AiProvider)),
    ai_shot("57_ai_name_taken_dark", Theme::Spectral, None),
    ai_shot("58_ai_two_keys_spending_dark", Theme::Spectral, Some(RowAnchor::AiSpending)),
    ai_shot("59_ai_refilled_dark", Theme::Spectral, None),
    ai_shot("60_ai_card_rename_dark", Theme::Spectral, Some(RowAnchor::AiProvider)),
    ai_shot("61_ai_two_keys_light", Theme::FrostLight, Some(RowAnchor::AiProvider)),
    notices(
        "20q_welcome_failed_dark",
        PanelId::General,
        Theme::Spectral,
        None,
    ),
    notices(
        "21_notice_top_dark",
        PanelId::General,
        Theme::Spectral,
        None,
    ),
    notices(
        "21_notice_general_dark",
        PanelId::General,
        Theme::Spectral,
        Some(RowAnchor::GeneralImport),
    ),
    notices(
        "21_notice_shortcuts_dark",
        PanelId::Shortcuts,
        Theme::Spectral,
        Some(RowAnchor::ShortcutsCustomLayouts),
    ),
    notices(
        "21_notice_widgets_dark",
        PanelId::Widgets,
        Theme::Spectral,
        Some(RowAnchor::WidgetsWeatherPlace),
    ),
    notices(
        "21_notice_files_dark",
        PanelId::Files,
        Theme::Spectral,
        Some(RowAnchor::FilesOnlyIn),
    ),
    notices(
        "21_notice_websearch_dark",
        PanelId::WebSearch,
        Theme::Spectral,
        Some(RowAnchor::WebSearchFallbacks),
    ),
    notices(
        "21_notice_clipboard_dark",
        PanelId::Clipboard,
        Theme::Spectral,
        Some(RowAnchor::ClipboardClear),
    ),
    notices(
        "21_notice_snippets_dark",
        PanelId::Snippets,
        Theme::Spectral,
        Some(RowAnchor::SnippetsAdd),
    ),
    notices(
        "21_notice_quicklinks_dark",
        PanelId::Quicklinks,
        Theme::Spectral,
        Some(RowAnchor::QuicklinksAdd),
    ),
    notices(
        "21_notice_screenshot_dark",
        PanelId::Screenshot,
        Theme::Spectral,
        Some(RowAnchor::ScreenshotRecordFormat),
    ),
    notices("21_notice_ai_dark", PanelId::Ai, Theme::Spectral, None),
    notices(
        "21_notice_dictation_dark",
        PanelId::Dictation,
        Theme::Spectral,
        Some(RowAnchor::DictationSpeechModel),
    ),
    notices("21_notice_tts_dark", PanelId::Tts, Theme::Spectral, None),
    notices(
        "21_notice_extensions_dark",
        PanelId::Extensions,
        Theme::Spectral,
        Some(RowAnchor::ExtensionsInstalled),
    ),
    notices(
        "21_notice_scripts_dark",
        PanelId::Scripts,
        Theme::Spectral,
        Some(RowAnchor::ScriptsElevated),
    ),
    notices(
        "21_notice_mcp_dark",
        PanelId::Mcp,
        Theme::Spectral,
        Some(RowAnchor::McpServers),
    ),
    notices(
        "21_notice_automations_dark",
        PanelId::Automations,
        Theme::Spectral,
        Some(RowAnchor::AutomationsTriggers),
    ),
    notices(
        "21_notice_advanced_dark",
        PanelId::Advanced,
        Theme::Spectral,
        Some(RowAnchor::AdvancedExportDiagnostics),
    ),
    notices(
        "21_notice_about_dark",
        PanelId::About,
        Theme::Spectral,
        Some(RowAnchor::AboutUpdates),
    ),
    notices(
        "20r_welcome_failed_light",
        PanelId::General,
        Theme::FrostLight,
        None,
    ),
    notices(
        "21_notice_top_light",
        PanelId::General,
        Theme::FrostLight,
        None,
    ),
    notices(
        "21_notice_general_light",
        PanelId::General,
        Theme::FrostLight,
        Some(RowAnchor::GeneralImport),
    ),
    notices(
        "21_notice_shortcuts_light",
        PanelId::Shortcuts,
        Theme::FrostLight,
        Some(RowAnchor::ShortcutsCustomLayouts),
    ),
    notices(
        "21_notice_widgets_light",
        PanelId::Widgets,
        Theme::FrostLight,
        Some(RowAnchor::WidgetsWeatherPlace),
    ),
    notices(
        "21_notice_files_light",
        PanelId::Files,
        Theme::FrostLight,
        Some(RowAnchor::FilesOnlyIn),
    ),
    notices(
        "21_notice_websearch_light",
        PanelId::WebSearch,
        Theme::FrostLight,
        Some(RowAnchor::WebSearchFallbacks),
    ),
    notices(
        "21_notice_clipboard_light",
        PanelId::Clipboard,
        Theme::FrostLight,
        Some(RowAnchor::ClipboardClear),
    ),
    notices(
        "21_notice_snippets_light",
        PanelId::Snippets,
        Theme::FrostLight,
        Some(RowAnchor::SnippetsAdd),
    ),
    notices(
        "21_notice_quicklinks_light",
        PanelId::Quicklinks,
        Theme::FrostLight,
        Some(RowAnchor::QuicklinksAdd),
    ),
    notices(
        "21_notice_screenshot_light",
        PanelId::Screenshot,
        Theme::FrostLight,
        Some(RowAnchor::ScreenshotRecordFormat),
    ),
    notices("21_notice_ai_light", PanelId::Ai, Theme::FrostLight, None),
    notices(
        "21_notice_dictation_light",
        PanelId::Dictation,
        Theme::FrostLight,
        Some(RowAnchor::DictationSpeechModel),
    ),
    notices("21_notice_tts_light", PanelId::Tts, Theme::FrostLight, None),
    notices(
        "21_notice_extensions_light",
        PanelId::Extensions,
        Theme::FrostLight,
        Some(RowAnchor::ExtensionsInstalled),
    ),
    notices(
        "21_notice_scripts_light",
        PanelId::Scripts,
        Theme::FrostLight,
        Some(RowAnchor::ScriptsElevated),
    ),
    notices(
        "21_notice_mcp_light",
        PanelId::Mcp,
        Theme::FrostLight,
        Some(RowAnchor::McpServers),
    ),
    notices(
        "21_notice_automations_light",
        PanelId::Automations,
        Theme::FrostLight,
        Some(RowAnchor::AutomationsTriggers),
    ),
    notices(
        "21_notice_advanced_light",
        PanelId::Advanced,
        Theme::FrostLight,
        Some(RowAnchor::AdvancedExportDiagnostics),
    ),
    notices(
        "21_notice_about_light",
        PanelId::About,
        Theme::FrostLight,
        Some(RowAnchor::AboutUpdates),
    ),
];

/// A capture of `panel` in `theme` with its notices showing ([`show_notices`]), tall enough and
/// scrolled to `anchor` so they are in view.
const fn notices(
    name: &'static str,
    panel: PanelId,
    theme: Theme,
    anchor: Option<RowAnchor>,
) -> ShotSpec {
    ShotSpec {
        name,
        panel,
        theme,
        width: 1040,
        height: 1040,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor,
        screenshot_more_open: false,
    }
}

const fn ai_shot(name: &'static str, theme: Theme, anchor: Option<RowAnchor>) -> ShotSpec {
    ShotSpec {
        name,
        panel: PanelId::Ai,
        theme,
        width: 1040,
        height: 900,
        drawer_open: false,
        search_query: None,
        focus_panel_control: None,
        anchor,
        screenshot_more_open: false,
    }
}

/// The notices the capture `shot` shows, and none for any other: a failed save and a standing
/// trouble above the page (`_top_`), a failed save on the welcome (`_failed_`), or every error and
/// note `panel` can show (`21_notice_`), each worded as the page words it.
fn show_notices(
    view: &mut SettingsView,
    shot: &str,
    panel: PanelId,
    cx: &mut Context<SettingsView>,
) {
    let top = shot.contains("_top_");
    view.save_error = (top || shot.contains("_failed_"))
        .then(|| "Could not save settings: the settings file is read-only.".into());
    let troubles = if top {
        vec![Trouble {
            id: "dictation-hook".into(),
            message: "The dictation shortcut could not be armed: another app holds Ctrl+Win."
                .into(),
            section: Some("dictation".into()),
        }]
    } else {
        Vec::new()
    };
    view.apply_troubles(troubles, cx);
    let page_shot = shot.starts_with("21_notice_");
    if page_shot {
        view.onboarding = None;
    }
    let shown = page_shot && !top;
    view.screenshot_recording_active = shown && panel == PanelId::Screenshot;
    if !shown {
        return;
    }
    let p = &mut view.panels;
    match panel {
        PanelId::General => {
            p.transfer_error =
                Some("Import failed: the file is not a FlashRail settings export.".into());
        }
        PanelId::Shortcuts => p.layout_error = Some("Width must be at least 5%.".into()),
        PanelId::Widgets => {
            p.weather_error = Some("Could not find that place. Try a nearby city.".into());
        }
        PanelId::Files => p.files_note = Some("Drive update failed: drive D: is not ready.".into()),
        PanelId::WebSearch => {
            p.fallback_error = Some("Enter a name for the custom search.".into());
        }
        PanelId::Clipboard => p.clipboard_note = Some("Removed 214 clipboard entries.".into()),
        PanelId::Snippets => {
            p.snippet_error = Some("Enter snippet text to expand.".into());
            p.snippet_note = Some("Snippet saved.".into());
        }
        PanelId::Quicklinks => {
            p.quicklink_error = Some("Enter a URL, folder path, or deep link.".into());
            p.quicklink_note = Some("Quicklink saved.".into());
        }
        PanelId::Ai => {
            p.ai_error = Some("Could not list models: the key was refused (401).".into());
        }
        PanelId::Dictation => {
            p.dictation_error = Some("The download stopped: the connection was reset.".into());
        }
        PanelId::Tts => p.tts_error = Some("Could not reach the voice service.".into()),
        PanelId::Extensions => {
            p.ext_error = Some("Install failed: the package is not a Raycast extension.".into());
            p.ext_note = Some("Installed Speedtest.".into());
        }
        PanelId::Mcp => p.mcp_error = Some("A server named \"github\" already exists.".into()),
        PanelId::Automations => {
            p.auto_error = Some("Enter a valid 24-hour time (00-23 : 00-59).".into());
            p.auto_note = Some("Trigger removed.".into());
        }
        PanelId::Advanced => {
            p.adv_error = Some("Could not export diagnostics: the folder is not writable.".into());
            p.adv_note = Some("Index rebuild started.".into());
        }
        PanelId::About => {
            p.about_error = Some("Could not check for updates: the server did not answer.".into());
        }
        _ => {}
    }
}

/// The step of the welcome a capture shows, when it shows one.
fn welcome_step(shot: &str) -> Option<Step> {
    let shown = shot.strip_prefix("20")?;
    Step::ALL.into_iter().find(|step| {
        let name = match step {
            Step::Welcome => "_welcome_",
            Step::Shortcut => "_shortcut_",
            Step::Look => "_look_",
            Step::Widgets => "_widgets_",
            Step::More => "_more_",
        };
        shown.contains(name)
    })
}

/// Runs the standalone Settings visual screenshot capture pass and exits cleanly.
pub fn run(args: &[OsString]) -> Result<(), String> {
    let mut out_dir = PathBuf::from("docs/media/settings-preview");
    let mut only: Vec<String> = Vec::new();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let s = arg.to_string_lossy();
        if s == "--only" {
            if let Some(val) = iter.next() {
                for part in val.to_string_lossy().split(',') {
                    let trimmed = part.trim();
                    if !trimmed.is_empty() {
                        only.push(trimmed.to_string());
                    }
                }
            }
        } else if !s.starts_with("--") {
            out_dir = PathBuf::from(arg);
        }
    }

    std::fs::create_dir_all(&out_dir)
        .map_err(|e| format!("could not create screenshot directory: {e}"))?;

    crate::enter_apartment().map_err(|e| e.to_string())?;
    let brain = seeded_preview_brain();
    let failures: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let failures_run = failures.clone();

    gpui_kit::application().run(move |cx: &mut App| {
        gpui_kit::init(cx);
        cx.set_quit_mode(gpui_kit::QuitMode::Explicit);

        let mut loaded = theme::Loaded::default();
        for (family, outcome) in crate::fonts::register(cx) {
            if outcome.is_ok() {
                loaded.satoshi |= family == crate::fonts::SATOSHI_FAMILY;
                loaded.inter |= family == crate::fonts::INTER_FAMILY;
            }
        }

        let initial_look = Look::of(&Appearance::default());
        theme::apply(initial_look, loaded, cx);

        let opened = match open_settings_window(
            brain.clone(),
            initial_look,
            loaded,
            (1920.0, 1080.0),
            None,
            Some("general"),
            None,
            cx,
        ) {
            Ok(opened) => opened,
            Err(why) => {
                eprintln!("settings-shot: could not open window: {why}");
                failures_run
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .push(format!("open window: {why}"));
                cx.quit();
                return;
            }
        };

        let s_hwnd = opened.hwnd;
        let window_handle = opened.window;
        let view_handle = opened.view.clone();
        let brain_task = brain.clone();
        let failures_task = failures_run.clone();

        cx.spawn(async move |cx: &mut AsyncApp| {
            polled("settings screenshot capture", async move {
                show_window_between_updates(s_hwnd);
                cx.background_executor()
                    .timer(Duration::from_millis(450))
                    .await;

                let mut last_theme = Theme::Spectral;
                for spec in SHOTS {
                    if !only.is_empty() && !only.iter().any(|k| spec.name.contains(k.as_str())) {
                        continue;
                    }

                    // Position and size window (in physical pixels scaled to monitor DPI).
                    place_window_between_updates(s_hwnd, spec.width, spec.height);

                    if spec.theme != last_theme {
                        last_theme = spec.theme;
                        // Keep FakeSettingsBrain + SettingsView.prefs in sync so the Appearance
                        // panel highlights the active theme swatch (M3).
                        let next_prefs = brain_task.with_state(|s| {
                            s.prefs.appearance.theme = spec.theme;
                            s.prefs.clone()
                        });
                        let look = Look::of(&next_prefs.appearance);
                        let shown = flashrail_core::summon::apply_backdrop(
                            s_hwnd,
                            look.backdrop,
                            look.tint_alpha,
                            look.theme,
                        );
                        cx.update(|cx| theme::apply(look, loaded, cx));
                        let _ = window_handle.update(cx, |_, _, cx| {
                            view_handle.update(cx, |view: &mut SettingsView, cx| {
                                view.set_frosted(shown, cx);
                                view.apply_preferences_and_restyle(next_prefs, cx);
                            });
                        });
                    }

                    let target_panel = spec.panel;
                    let want_drawer = spec.drawer_open;
                    let want_search = spec.search_query;
                    let want_anchor = spec.anchor;
                    let want_more = spec.screenshot_more_open;
                    let want_focus = spec
                        .focus_panel_control
                        .map(FocusZone::Panel)
                        .unwrap_or(FocusZone::None);
                    let shot_name = spec.name;
                    if shot_name == "16_screenshot_shortcuts_dark" {
                        brain.set_print_screen_status(
                            flashrail_core::system_shortcuts::PrintScreenStatus {
                                windows_takes_print_screen: false,
                                rival: None,
                                switch_name: "Use the Print screen key to open screen capture"
                                    .to_string(),
                                page_path: "Bluetooth & devices > Keyboard".to_string(),
                                page_uri: flashrail_core::system_shortcuts::PRINT_SCREEN_PAGE_NEW
                                    .to_string(),
                            },
                        );
                    } else if shot_name == "17_screenshot_shortcuts_light" {
                        brain.set_print_screen_status(
                            flashrail_core::system_shortcuts::PrintScreenStatus {
                                windows_takes_print_screen: true,
                                rival: None,
                                switch_name: "Use the Print screen key to open screen capture"
                                    .to_string(),
                                page_path: "Bluetooth & devices > Keyboard".to_string(),
                                page_uri: flashrail_core::system_shortcuts::PRINT_SCREEN_PAGE_NEW
                                    .to_string(),
                            },
                        );
                    }
                    let _ = window_handle.update(cx, |_, window, cx| {
                        view_handle.update(cx, |view: &mut SettingsView, cx| {
                            if shot_name == "16_screenshot_shortcuts_dark" {
                                view.use_print_screen_for_capture(cx);
                            } else if shot_name == "17_screenshot_shortcuts_light" {
                                view.update_prefs(|p| p.hotkey.capture = "Ctrl+Shift+S".into(), cx);
                            } else if shot_name == "08e_dictation_nano" {
                                view.update_prefs(
                                    |p| p.dictation.model_id = "cohere-transcribe-2-nano".into(),
                                    cx,
                                );
                            }
                            if target_panel == PanelId::Widgets {
                                let row = if shot_name.starts_with("18d") {
                                    Vec::new()
                                } else {
                                    widgets_row()
                                };
                                view.update_prefs(|p| p.widgets.set_row(row), cx);
                            }
                            show_notices(view, shot_name, target_panel, cx);
                            view.panels.dictation_install = shot_name
                                .starts_with("08d_dictation_installing")
                                .then(installing_preview);
                            let ai_shot = shot_name.contains("_ai_");
                            if ai_shot {
                                seed_ai_shot(&brain, view, shot_name);
                            }
                            view.select_panel(target_panel, want_anchor, window, cx);
                            if ai_shot {
                                ai_shot_state(view, shot_name, window, cx);
                            }
                            view.set_screenshot_more_recording_open(want_more, cx);
                            view.set_drawer_open_for_preview(want_drawer, cx);
                            view.set_search_query_for_preview(
                                want_search.unwrap_or(""),
                                window,
                                cx,
                            );
                            view.set_focus_zone_for_preview(want_focus, cx);
                            if let Some(step) = welcome_step(shot_name) {
                                let taken = shot_name.contains("taken");
                                brain.with_state(|s| {
                                    s.prefs.hotkey.open = if taken {
                                        vec!["Alt+Space".into()]
                                    } else {
                                        vec!["Win".into(), "Alt+Space".into()]
                                    };
                                    s.conflicts = if taken {
                                        vec!["Alt+Space".into()]
                                    } else {
                                        Vec::new()
                                    };
                                    view.prefs.hotkey = s.prefs.hotkey.clone();
                                });
                                if shot_name.contains("opening") {
                                    onboarding::open(view, false, window, cx);
                                } else {
                                    onboarding::show(view, step, window, cx);
                                }
                                view.panels.widget_page.open = shot_name
                                    .contains("city")
                                    .then(|| flashrail_core::widgets::row::WORLD_CLOCK.to_string());
                            }
                        });
                        window.refresh();
                    });

                    // Pump Win32 WM_PAINT between GPUI updates so unchanged-size panels,
                    // lazy FakeSettingsBrain hydration, and two-frame anchor scroll always
                    // flush to the DXGI swapchain before PrintWindow captures.
                    cx.background_executor()
                        .timer(Duration::from_millis(120))
                        .await;
                    pump_window_paint(s_hwnd);
                    let _ = window_handle.update(cx, |_, window, _| {
                        window.refresh();
                    });
                    cx.background_executor()
                        .timer(Duration::from_millis(120))
                        .await;
                    pump_window_paint(s_hwnd);
                    if want_anchor.is_some() {
                        let _ = window_handle.update(cx, |_, window, _| {
                            window.refresh();
                        });
                        cx.background_executor()
                            .timer(Duration::from_millis(120))
                            .await;
                        pump_window_paint(s_hwnd);
                        cx.background_executor()
                            .timer(Duration::from_millis(1500))
                            .await;
                        let _ = window_handle.update(cx, |_, window, _| {
                            window.refresh();
                        });
                        cx.background_executor()
                            .timer(Duration::from_millis(80))
                            .await;
                        pump_window_paint(s_hwnd);
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(180))
                        .await;

                    let dest = out_dir.join(format!("{}.png", spec.name));
                    match capture_window_png(s_hwnd, &dest) {
                        Ok((w, h)) => {
                            println!("settings-shot: {} ({w}x{h})", dest.display());
                        }
                        Err(why) => {
                            eprintln!("settings-shot: failed {}: {why}", spec.name);
                            failures_task
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .push(format!("{}: {why}", spec.name));
                        }
                    }
                }

                let _ = window_handle.update(cx, |_, window, cx| {
                    view_handle.update(cx, |view: &mut SettingsView, cx| {
                        view.will_close(window, cx);
                    });
                    window.remove_window();
                });
                cx.update(|cx| cx.quit());
            })
            .await
        })
        .detach();
    });

    let failed = failures.lock().unwrap_or_else(|p| p.into_inner());
    if !failed.is_empty() {
        return Err(format!(
            "{} screenshot capture(s) failed: {}",
            failed.len(),
            failed.join("; ")
        ));
    }

    Ok(())
}

fn pump_window_paint(hwnd_raw: isize) {
    let h = HWND(hwnd_raw as *mut core::ffi::c_void);
    // SAFETY: invalidates and flushes paint on our own Settings window between GPUI updates.
    unsafe {
        let _ = RedrawWindow(
            Some(h),
            None,
            None,
            RDW_INVALIDATE | RDW_UPDATENOW | RDW_FRAME,
        );
    }
}

fn capture_window_png(hwnd_raw: isize, dest: &Path) -> Result<(u32, u32), String> {
    let h = HWND(hwnd_raw as *mut core::ffi::c_void);
    let mut rect = RECT::default();
    // SAFETY: local RECT written by DwmGetWindowAttribute / GetWindowRect.
    unsafe {
        let dwm_ok = DwmGetWindowAttribute(
            h,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut rect as *mut RECT).cast(),
            size_of::<RECT>() as u32,
        )
        .is_ok();
        if !dwm_ok {
            GetWindowRect(h, &mut rect).map_err(|e| format!("GetWindowRect: {e}"))?;
        }
    }

    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    if width <= 0 || height <= 0 {
        return Err(format!("invalid window bounds {width}x{height}"));
    }

    // Reuse flashrail-core's PrintWindow(PW_RENDERFULLCONTENT) window capture
    // cropped to DWMWA_EXTENDED_FRAME_BOUNDS so invisible resize borders are
    // stripped and overlapping windows never occlude the capture.
    let privacy = flashrail_core::privacy::Privacy::default();
    let allowed = flashrail_core::privacy::allow(&privacy)?;
    let shot =
        flashrail_core::capture::window(&allowed, hwnd_raw, (rect.left, rect.top, width, height))?;
    let png = shot.to_png()?;
    std::fs::write(dest, png).map_err(|e| format!("write {}: {e}", dest.display()))?;
    Ok((shot.width as u32, shot.height as u32))
}

/// Parakeet part way through its download, with four seconds of speed behind it.
fn installing_preview() -> crate::ui::settings::panels::dictation::InstallRun {
    use flashrail_core::dictation::models::SetupProgress;
    const MB: u64 = 1024 * 1024;
    let now = std::time::Instant::now();
    let mut run = crate::ui::settings::panels::dictation::InstallRun::new("parakeet-v3");
    for second in 0..=4u64 {
        run.observe(
            &SetupProgress::Model {
                bytes_downloaded: (180 + second * 14) * MB,
                total_bytes: 640 * MB,
            },
            now - Duration::from_secs(4 - second),
        );
    }
    run
}

/// The clock, the weather and an extension's widget: one card of each kind.
fn widgets_row() -> Vec<flashrail_core::preferences::RowCard> {
    use flashrail_core::widgets::row::{CLOCK, WEATHER};
    [(CLOCK, 3), (WEATHER, 6), ("ext:github/repo-stats", 3)]
        .into_iter()
        .map(|(id, units)| flashrail_core::preferences::RowCard {
            id: id.into(),
            units,
        })
        .collect()
}

fn seeded_preview_brain() -> Arc<FakeSettingsBrain> {
    let brain = Arc::new(FakeSettingsBrain::new());
    brain.with_state(|s| {
        s.prefs.ai.provider = "openai".to_string();
        s.prefs.ai.providers = vec![
            Provider {
                id: "openai".to_string(),
                name: "OpenAI".to_string(),
                wire: Wire::OpenAi,
                base_url: "https://api.openai.com/v1".to_string(),
                api_key: "sk-preview-masked-key".to_string(),
                model: "gpt-5.2".to_string(),
                effort: None,
            },
            Provider {
                id: "claudeCode".to_string(),
                name: "Claude Code".to_string(),
                wire: Wire::ClaudeCode,
                base_url: String::new(),
                api_key: String::new(),
                model: String::new(),
                effort: None,
            },
        ];
        s.prefs.files.roots = vec![r"C:\Users\Brandon\Projects".to_string()];
        s.drives = vec![
            Drive {
                root: r"C:\".to_string(),
                label: "Windows SSD".to_string(),
                kind: DriveKind::Fixed,
                indexed: true,
            },
            Drive {
                root: r"D:\".to_string(),
                label: "Media".to_string(),
                kind: DriveKind::Fixed,
                indexed: false,
            },
        ];
        s.browsers = vec![
            KnownBrowser {
                name: "Chrome".to_string(),
                program: Some("chrome.exe".to_string()),
            },
            KnownBrowser {
                name: "Edge".to_string(),
                program: Some("msedge.exe".to_string()),
            },
        ];
        s.snippets = vec![
            Snippet {
                id: "s1".into(),
                name: "Email sign-off".into(),
                keyword: ";sig".into(),
                content: "Best,\nBrandon".into(),
                whole_word: true,
                ..Snippet::default()
            },
            Snippet {
                id: "s2".into(),
                name: "Today ISO date".into(),
                keyword: ";date".into(),
                content: "{date}".into(),
                whole_word: true,
                ..Snippet::default()
            },
        ];
        s.quicklinks = vec![
            Quicklink {
                id: "q1".into(),
                name: "Rust Docs".into(),
                link: "https://docs.rs/{query}".into(),
                keyword: "rs".into(),
                ..Quicklink::default()
            },
            Quicklink {
                id: "q2".into(),
                name: "GitHub Issues".into(),
                link: "https://github.com/issues?q={query}".into(),
                keyword: "gh".into(),
                ..Quicklink::default()
            },
        ];
        s.devices = vec![
            AudioInputDevice {
                id: "mic-1".into(),
                name: "Shure MV7 USB".into(),
                is_default: true,
            },
            AudioInputDevice {
                id: "mic-2".into(),
                name: "AirPods Pro Hands-Free".into(),
                is_default: false,
            },
        ];
        s.whisper_models = vec![
            WhisperModel {
                id: "small.en".into(),
                label: "Small".into(),
                size_bytes: 487_614_201,
                installed: true,
                engine: DictationEngine::Whisper,
            },
            WhisperModel {
                id: "cohere-transcribe-2-nano".into(),
                label: "Cohere Transcribe 2 Nano (quick, accurate, 14 languages)".into(),
                size_bytes: 545_625_179,
                installed: false,
                engine: DictationEngine::Cohere,
            },
            WhisperModel {
                id: "parakeet-v3".into(),
                label: "Parakeet v3 (fast, punctuates, keeps up with pauses)".into(),
                size_bytes: 670_619_706,
                installed: false,
                engine: DictationEngine::Parakeet,
            },
        ];
        s.dictation_history = vec![DictationEntry {
            at: 1_700_000_000,
            text: "Ship the Raycast-calm compact Settings layout after visual review.".into(),
            words: 10,
            spoken_ms: 3_200,
            transcribe_ms: 280,
            provider: "local".into(),
            model: "small.en".into(),
            app: Some("Code.exe".into()),
        }];
        s.dictation_stats = DictationStats {
            dictations: 48,
            total_words: 3_420,
            spoken_seconds: 1_180,
            words_per_minute: 174,
            seconds_saved: 3_950,
        };
        s.piper_voices = vec![VoiceStatus {
            id: "en_US-amy-medium".into(),
            label: "Amy".into(),
            locale: "English (US)".into(),
            note: "Warm and even. The one to try first.".into(),
            installed: true,
            bytes: 63_201_294,
        }];
        s.prefs.widgets.in_root = true;
        s.prefs.widgets.clocks = vec!["London".into(), "Tokyo".into()];
        s.prefs.widgets.place = flashrail_core::weather::Place {
            name: "San Francisco".into(),
            region: "California".into(),
            latitude: 37.77,
            longitude: -122.42,
        };
        s.zones = crate::ui::wave2_shot::zones();
        s.playing = Some(crate::ui::wave2_shot::playing_track());
        s.weather = Some(flashrail_core::weather::Weather {
            place: String::new(),
            temperature: 64.0,
            feels_like: 63.0,
            high: 69.0,
            low: 53.0,
            code: 2,
            is_day: true,
            unit: 'F',
            hours: crate::ui::wave2_shot::hours(),
        });
        s.saved_cards = vec![(
            "ext:github/repo-stats".into(),
            flashrail_core::widgets::saved::Saved {
                checked_at_ms: 0,
                ops: crate::ui::wave2_shot::repo_stats(),
            },
        )];
        s.installed_widgets = vec![
            flashrail_core::widgets::installed::WidgetRecord {
                id: "ext:github/repo-stats".into(),
                extension: "github".into(),
                extension_title: "GitHub".into(),
                name: "repo-stats".into(),
                title: "Repository Stats".into(),
                description: "Stars and forks of a repository".into(),
                ..Default::default()
            },
            flashrail_core::widgets::installed::WidgetRecord {
                id: "ext:pokedex/random".into(),
                extension: "pokedex".into(),
                extension_title: "Pokédex".into(),
                name: "random".into(),
                title: "Random Pokémon".into(),
                description: "A different Pokémon each time".into(),
                ..Default::default()
            },
            flashrail_core::widgets::installed::WidgetRecord {
                id: "ext:github/notifications".into(),
                extension: "github".into(),
                extension_title: "GitHub".into(),
                name: "notifications".into(),
                title: "Notifications".into(),
                description: "Unread notifications".into(),
                ..Default::default()
            },
        ];
        for record in &mut s.installed_widgets {
            record.entrypoint = format!("C:/shots/{}/widgets/{}.js", record.extension, record.name);
            record.icon = Some("icon.png".into());
        }
        s.pictures = crate::ui::wave2_shot::shot_icons(&s.installed_widgets)
            .into_iter()
            .collect();
        s.installed_extensions = vec![Installed {
            extension: "github".into(),
            title: "GitHub".into(),
            icon: None,
            commands: vec![InstalledCommand {
                id: "github.search".into(),
                title: "Search Repositories".into(),
                subtitle: "GitHub".into(),
                mode: "view".into(),
                runnable: true,
            }],
            source: "store".into(),
            revision: "a1b2c3d".into(),
            path: String::new(),
            installed_at: 1_700_000_000,
            permissions: vec![PermissionState {
                capability: flashrail_core::action::Capability::Network,
                plainly: "Reach the network",
                granted: true,
            }],
        }];
        s.diagnostics = Diagnostics {
            version: env!("CARGO_PKG_VERSION").to_string(),
            data_dir: r"C:\Users\Brandon\AppData\Roaming\Flashrail".into(),
            file_index_entries: 184_200,
            file_index_ready: true,
            indexed_commands: 1_428,
            launched_entries: 94,
            node_installed: true,
            ..Diagnostics::default()
        };
        s.update_state = UpdateState {
            progress: UpdateProgress::UpToDate,
            current: env!("CARGO_PKG_VERSION").to_string(),
            checked_recently: true,
        };
    });
    brain
}

fn now_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() as i64)
}

/// A key made of one repeated character after `prefix`, `length` characters in all.
fn preview_key(prefix: &str, fill: char, length: usize) -> String {
    let mut key = prefix.to_string();
    key.extend(std::iter::repeat_n(fill, length.saturating_sub(prefix.len())));
    key
}

const GOOGLE_TAIL: &str = "x7Qa";
const OPENAI_TAIL: &str = "m2Fd";

fn preview_key_ending(prefix: &str, fill: char, length: usize, tail: &str) -> String {
    let mut key = preview_key(prefix, fill, length.saturating_sub(tail.len()));
    key.push_str(tail);
    key
}

fn google_preview_key() -> String {
    preview_key_ending("AIza", 'x', 39, GOOGLE_TAIL)
}

fn preview_provider(id: &str, key: String, model: &str) -> Provider {
    let mut provider = flashrail_core::ai::provider::KNOWN
        .iter()
        .find(|known| known.id == id)
        .map(|known| known.provider())
        .unwrap_or_default();
    provider.api_key = key;
    provider.model = model.to_string();
    provider
}

fn preview_card(
    provider: &Provider,
    service: Service,
    listed: &[(&str, &str)],
    plan: Option<Plan>,
) -> KeyCard {
    let listing = Listing {
        models: listed
            .iter()
            .map(|(id, name)| ListedModel {
                id: (*id).to_string(),
                name: (*name).to_string(),
                chat: match service {
                    Service::Google => plans::google_chats(id),
                    Service::OpenAi => plans::openai_chats(id),
                    _ => true,
                },
                ..ListedModel::default()
            })
            .collect(),
        ..Listing::default()
    };
    let facts = KeyFacts {
        verdict: Some(Verdict::Accepted),
        plan: plan.unwrap_or_default(),
        listing: Some(listing.clone()),
        ..KeyFacts::default()
    };
    let offers = offers::build(&OfferInputs {
        service,
        provider,
        listing: &listing,
        facts: Some(&facts),
        usage: None,
        today: flashrail_core::dates::today(),
    });
    let default_model = offers
        .iter()
        .find(|offer| offer.default)
        .map(|offer| offer.name.clone());
    let place = match service {
        Service::ClaudeCode => words::place_claude_code(),
        _ => words::key_ending(&provider.api_key[provider.api_key.len().saturating_sub(4)..]),
    };
    let default_access = offers
        .iter()
        .find(|offer| offer.default)
        .map(|offer| &offer.access);
    let effort_band = effort::band_for(
        provider,
        &provider.model,
        provider.effort,
        Some(&facts),
        default_access,
    );
    KeyCard {
        provider_id: provider.id.clone(),
        service,
        name: service.name().to_string(),
        place,
        status: words::status(Some(Verdict::Accepted)),
        status_tone: Tone::Neutral,
        verdict_words: String::new(),
        plan: plan.map(|plan| words::plan_line(plan, false)),
        default_model,
        notice: None,
        offers,
        effort: effort_band,
        label: String::new(),
        nameable: false,
    }
}

const GOOGLE_LISTED: &[(&str, &str)] = &[
    ("gemini-2.5-pro", "Gemini 2.5 Pro"),
    ("gemini-3-flash-preview", "Gemini 3 Flash Preview"),
    ("gemma-4", "Gemma 4"),
    ("gemini-3.5-flash-lite", "Gemini 3.5 Flash-Lite"),
    ("gemini-3.6-flash", "Gemini 3.6 Flash"),
    ("gemini-4-hydrogen", "Gemini 4 Hydrogen"),
    ("gemini-4-carbon", "Gemini 4 Carbon"),
    ("gemini-4-neon", "Gemini 4 Neon"),
    ("gemini-3.8-flash", "Gemini 3.8 Flash"),
    ("gemini-3.8-flash-tts", "Gemini 3.8 Flash TTS"),
    ("gemini-embedding-002", "Gemini Embedding 2"),
    ("imagen-5", "Imagen 5"),
    ("veo-4", "Veo 4"),
    ("lyria-3", "Lyria 3"),
];

const OPENAI_LISTED: &[(&str, &str)] = &[
    ("gpt-5.4-mini", "GPT-5.4 mini"),
    ("gpt-6-luna", "GPT-6 Luna"),
    ("gpt-6.1-terra", "GPT-6.1 Terra"),
    ("text-embedding-4", "Text Embedding 4"),
];

const CLAUDE_CODE_LISTED: &[(&str, &str)] = &[("sonnet", "Sonnet"), ("opus", "Opus")];

fn google_preview(plan: Plan) -> (Provider, KeyCard) {
    let google = preview_provider("google", google_preview_key(), "gemini-3.8-flash");
    let card = preview_card(&google, Service::Google, GOOGLE_LISTED, Some(plan));
    (google, card)
}

const SECOND_GOOGLE: &str = "google-1797400000";
const SECOND_TAIL: &str = "9fZk";

/// A Google key's card with the title, label, place and Rename the core gives it among `providers`.
fn named_google_card(provider: &Provider, providers: &[Provider]) -> KeyCard {
    let mut card = preview_card(provider, Service::Google, GOOGLE_LISTED, Some(Plan::Unknown));
    let name = naming::key_name(provider, providers);
    let named = naming::is_named(provider);
    if named {
        card.place = words::service_and_key(
            &naming::default_name(Service::Google),
            &recognize::tail(&provider.api_key),
        );
    }
    card.nameable = named || name.qualifier.is_some();
    card.name = name.title;
    card.label = name.label;
    card
}

/// Two preview Google keys, each named as given, with their cards.
fn two_google_keys(first: Option<&str>, second: Option<&str>) -> (Vec<Provider>, Vec<KeyCard>) {
    let (mut personal, _) = google_preview(Plan::Unknown);
    let mut work = preview_provider(
        "google",
        preview_key_ending("AIza", 'w', 39, SECOND_TAIL),
        "gemini-3.8-flash",
    );
    work.id = SECOND_GOOGLE.to_string();
    if let Some(name) = first {
        personal.name = name.to_string();
    }
    if let Some(name) = second {
        work.name = name.to_string();
    }
    let providers = vec![personal, work];
    let cards = providers
        .iter()
        .map(|provider| named_google_card(provider, &providers))
        .collect();
    (providers, cards)
}

/// The verdict the core gives the second Google key once it sits beside the first.
fn beside_preview(providers: &[Provider]) -> KeyCheck {
    let names = naming::key_names(providers);
    let first = &names["google"];
    KeyCheck {
        service: Some(Service::Google),
        verdict: Verdict::Accepted,
        words: words::beside(Service::Google, &first.mention),
        saved: true,
        provider_id: Some(SECOND_GOOGLE.to_string()),
        tail: SECOND_TAIL.to_string(),
        buttons: vec![
            KeyButton::NameKey {
                provider_id: SECOND_GOOGLE.to_string(),
            },
            KeyButton::UseForNewChats {
                provider_id: SECOND_GOOGLE.to_string(),
                model: "gemini-3.8-flash".to_string(),
                name: words::this_key(),
                model_name: "Gemini 3.8 Flash".to_string(),
            },
            KeyButton::ReplaceInstead {
                provider_id: SECOND_GOOGLE.to_string(),
                old_id: "google".to_string(),
                old: first.key.clone(),
            },
        ],
        ..KeyCheck::default()
    }
}

/// Spending split by key: each key on its own row, and two removed keys sharing one.
fn two_keys_spending(providers: &[Provider]) -> Spending {
    let names = naming::key_names(providers);
    let personal = Spent {
        answers: 31,
        free_plan: 31,
        maybe: Some(0.16),
        ..Spent::default()
    };
    let work = Spent {
        answers: 9,
        cost: Some(0.21),
        ..Spent::default()
    };
    let removed = Spent {
        answers: 4,
        cost: Some(0.05),
        ..Spent::default()
    };
    let mut month = personal.clone();
    month.merge(&work);
    month.merge(&removed);
    let row = |provider_id: &str, name: String, spent: &Spent, also: Vec<String>| ServiceSpend {
        provider_id: provider_id.to_string(),
        name,
        this_month: words::spent(spent),
        answers_this_month: spent.answers,
        also,
    };
    Spending {
        this_month: words::spent(&month),
        all_time: words::spent(&month),
        rail_foot: words::this_month(&month),
        by_service: vec![
            row("google", names["google"].full.clone(), &personal, Vec::new()),
            row(SECOND_GOOGLE, names[SECOND_GOOGLE].full.clone(), &work, Vec::new()),
            row(
                "google-1797300000",
                words::removed_keys(&naming::default_name(Service::Google), 2),
                &removed,
                vec!["google-1797350000".to_string()],
            ),
        ],
        checked: words::checked(plans::oldest_checked(), flashrail_core::dates::today()),
    }
}

fn spending_preview() -> Spending {
    let google = Spent {
        answers: 31,
        free_plan: 31,
        maybe: Some(0.16),
        ..Spent::default()
    };
    let openai = Spent {
        answers: 11,
        cost: Some(0.42),
        ..Spent::default()
    };
    let mut month = google.clone();
    month.merge(&openai);
    let mut all = month.clone();
    all.merge(&Spent {
        answers: 64,
        cost: Some(1.18),
        ..Spent::default()
    });
    Spending {
        this_month: words::spent(&month),
        all_time: words::spent(&all),
        rail_foot: words::this_month(&month),
        by_service: vec![
            ServiceSpend {
                provider_id: "google".into(),
                name: Service::Google.name().into(),
                this_month: words::spent(&google),
                answers_this_month: google.answers,
                also: Vec::new(),
            },
            ServiceSpend {
                provider_id: "openai".into(),
                name: Service::OpenAi.name().into(),
                this_month: words::spent(&openai),
                answers_this_month: openai.answers,
                also: Vec::new(),
            },
        ],
        checked: words::checked(plans::oldest_checked(), flashrail_core::dates::today()),
    }
}

/// Puts the keys an AI shot shows into the fake brain and the view's preferences.
fn seed_ai_shot(brain: &FakeSettingsBrain, view: &mut SettingsView, shot: &str) {
    let unknown = google_preview(Plan::Unknown);
    let mut two_keys = false;
    let (providers, cards) = if shot.contains("_empty_") || shot.contains("_checking_") {
        (Vec::new(), Vec::new())
    } else if shot.contains("_second_key_") || shot.contains("_naming_") {
        two_keys = true;
        two_google_keys(None, None)
    } else if shot.contains("_name_taken_") {
        two_keys = true;
        two_google_keys(Some("Work"), None)
    } else if shot.contains("_two_keys_") || shot.contains("_card_rename_") {
        two_keys = true;
        two_google_keys(None, Some("Work"))
    } else if shot.contains("_refilled_") {
        let (mut google, _) = google_preview(Plan::Unknown);
        google.api_key = preview_key_ending("AIza", 'w', 39, SECOND_TAIL);
        let card = named_google_card(&google, std::slice::from_ref(&google));
        (vec![google], vec![card])
    } else if shot.contains("_free_plan_") {
        let (google, card) = google_preview(Plan::Free {
            since: now_seconds(),
            source: PlanSource::Said,
        });
        (vec![google], vec![card])
    } else if shot.contains("_billed_") {
        let (google, card) = google_preview(Plan::Paid {
            since: now_seconds(),
            source: PlanSource::Said,
        });
        (vec![google], vec![card])
    } else if shot.contains("_three_keys_")
        || shot.contains("_spending_")
        || shot.contains("_instructions_")
    {
        let openai = preview_provider(
            "openai",
            preview_key_ending("sk-", 'y', 48, OPENAI_TAIL),
            "gpt-6-luna",
        );
        let claude = preview_provider("claudeCode", String::new(), "sonnet");
        let openai_card = preview_card(&openai, Service::OpenAi, OPENAI_LISTED, None);
        let claude_card = preview_card(&claude, Service::ClaudeCode, CLAUDE_CODE_LISTED, None);
        (
            vec![unknown.0, openai, claude],
            vec![unknown.1, openai_card, claude_card],
        )
    } else {
        (vec![unknown.0], vec![unknown.1])
    };
    let spending = if cards.is_empty() {
        Spending::default()
    } else if two_keys {
        two_keys_spending(&providers)
    } else {
        spending_preview()
    };
    let ai = brain.with_state(|s| {
        s.prefs.ai.provider = providers.first().map(|p| p.id.clone()).unwrap_or_default();
        s.prefs.ai.providers = providers;
        s.ai_cards = cards;
        s.ai_spending = spending;
        s.prefs.ai.clone()
    });
    view.prefs.ai = ai;
    let state = &mut view.panels.ai;
    state.checking = None;
    state.check = None;
    state.checks.clear();
    state.choosing_service = false;
    state.custom_open = false;
    state.note = None;
    state.naming = None;
    state.open.clear();
}

/// Sets the paste field, verdict and disclosures an AI shot shows.
fn ai_shot_state(
    view: &mut SettingsView,
    shot: &str,
    window: &mut gpui_kit::Window,
    cx: &mut gpui_kit::Context<SettingsView>,
) {
    let google_key = google_preview_key();
    let pasted = if shot.contains("_checking_") || shot.contains("_refused_") {
        google_key.clone()
    } else if shot.contains("_need_service_") {
        preview_key("", 'z', 44)
    } else {
        String::new()
    };
    let providers = view.prefs.ai.providers.clone();
    let state = &mut view.panels.ai;
    state
        .paste
        .update(cx, |field, cx| field.set_value(pasted.clone(), window, cx));

    let checking = |long: bool| Checking {
        run: Run::Check {
            text: google_key.clone(),
            service: None,
        },
        long,
    };
    if shot.contains("_still_checking_") {
        state.checking = Some(checking(true));
    } else if shot.contains("_checking_") {
        state.checking = Some(checking(false));
    } else if shot.contains("_need_service_") {
        state.check = Some(KeyCheck {
            verdict: Verdict::NeedService,
            words: words::need_service(),
            ..KeyCheck::default()
        });
        state.choosing_service = true;
    } else if shot.contains("_second_key_")
        || shot.contains("_naming_")
        || shot.contains("_name_taken_")
    {
        state.check = Some(beside_preview(&providers));
    } else if shot.contains("_refilled_") {
        let (old, _) = google_preview(Plan::Unknown);
        let mention = naming::key_name(&old, std::slice::from_ref(&old)).mention;
        state.check = Some(KeyCheck {
            service: Some(Service::Google),
            verdict: Verdict::Accepted,
            words: words::refilled(Service::Google, &mention),
            saved: true,
            provider_id: Some(old.id.clone()),
            tail: SECOND_TAIL.to_string(),
            buttons: vec![KeyButton::OpenChat],
            ..KeyCheck::default()
        });
    } else if shot.contains("_refused_") {
        state.check = Some(KeyCheck {
            service: Some(Service::Google),
            verdict: Verdict::NotAccepted,
            words: words::not_accepted(Service::Google),
            buttons: vec![KeyButton::CheckAgain],
            ..KeyCheck::default()
        });
    } else if shot.contains("_unknown_plan_") || shot.contains("_google_light") {
        state.check = Some(KeyCheck {
            service: Some(Service::Google),
            verdict: Verdict::Accepted,
            words: words::accepted(Service::Google, "Gemini 3.8 Flash"),
            saved: true,
            buttons: vec![KeyButton::OpenChat],
            ..KeyCheck::default()
        });
    } else if shot.contains("_not_for_chat_") {
        state.open.insert("google:notchat".to_string());
    } else if shot.contains("_custom_form_") {
        state.custom_open = true;
        state
            .custom_name
            .update(cx, |field, cx| field.set_value("Home server", window, cx));
        state.custom_address.update(cx, |field, cx| {
            field.set_value("https://ai.example.com/v1", window, cx)
        });
    } else if shot.contains("_instructions_") {
        let draft = "I'm a nurse in Ohio. Keep answers short, practical, and in plain words.";
        state
            .instructions
            .input
            .update(cx, |field, cx| field.set_value(draft, window, cx));
        state.instructions.dirty = true;
    }
    if shot.contains("_naming_") || shot.contains("_name_taken_") {
        ai_keys::open_naming(
            view,
            SECOND_GOOGLE.to_string(),
            NamingAt::Verdict,
            String::new(),
            window,
            cx,
        );
        if let Some(naming) = view.panels.ai.naming.as_mut() {
            naming
                .field
                .update(cx, |field, cx| field.set_value("Work", window, cx));
            if shot.contains("_name_taken_") {
                naming.error = Some(words::name_taken("Work").into());
            }
        }
    } else if shot.contains("_card_rename_") {
        ai_keys::open_naming(
            view,
            SECOND_GOOGLE.to_string(),
            NamingAt::Card,
            "Work".to_string(),
            window,
            cx,
        );
    }
    cx.notify();
}
