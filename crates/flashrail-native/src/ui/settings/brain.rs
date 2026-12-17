//! The Settings window's dedicated backend contract: [`SettingsBrain`],
//! [`CoreSettingsBrain`], and [`FakeSettingsBrain`].
//!
//! Every `flashrail-core` async command runs inside `Core::run(...)` so it
//! executes on the core's Tokio runtime (`brainFutureRules`), and every
//! synchronous blocking command runs inside `core.threads.handle().spawn_blocking(...)`
//! within `Core::run(...)` so it never blocks Tokio worker threads or the UI thread.

use std::sync::{Arc, Mutex};

use flashrail_core::action::Capability;
use flashrail_core::ai::catalog::effort::Effort;
use flashrail_core::ai::catalog::{
    KeyCard, KeyCheck, PlanChoice, Service, Spending, Surface as AiSurface,
};
use flashrail_core::ai::chat::Summary as AiSummary;
use flashrail_core::ai::ledger::Usage;
use flashrail_core::ai::mcp::client::Tool as McpTool;
use flashrail_core::ai::provider::Provider;
use flashrail_core::automation::Trigger;
use flashrail_core::catalog::Drive;
use flashrail_core::commands::ai::{HelloHere, Model as AiModel, Offer as AiOffer};
use flashrail_core::commands::automation::{Offer as AutomationOffer, Row as AutomationRow};
use flashrail_core::commands::diagnostics::Diagnostics;
use flashrail_core::commands::extensions::{ExtensionCost, GrantedTo};
use flashrail_core::commands::search::KnownBrowser;
use flashrail_core::commands::settings::{
    ActionShortcut, Imported, IndexPage, NavigationKey, OpenBinding, ToneChoice,
};
use flashrail_core::commands::store::{ExtensionPreference, Installed, Pinned};
use flashrail_core::commands::system::VoiceStatus;
use flashrail_core::core::Core;
use flashrail_core::dictation::assets::{Engine as DictationEngine, WhisperModel};
use flashrail_core::dictation::commands::HookState;
use flashrail_core::dictation::engine_update::EngineStanding;
use flashrail_core::dictation::history::{
    Entry as DictationEntry, Range as HistoryRange, Stats as DictationStats,
};
use flashrail_core::dictation::models::{AudioInputDevice, LocalSetupStatus};
use flashrail_core::keysheet::{KeyOwner, KeySection};
use flashrail_core::preferences::Preferences;
use flashrail_core::quicklinks::store::Quicklink;
use flashrail_core::quicklinks::transfer::Summary as QuicklinkImportSummary;
use flashrail_core::record::contract::{EncoderKind, MicList, ProbeResult, ProbeStatus};
use flashrail_core::settings_index::Setting;
use flashrail_core::snippets::expander::{
    key_capture_channel, CapturedKey, KeyCaptureRx, KeyCaptureTx,
};
use flashrail_core::snippets::store::Snippet;
use flashrail_core::snippets::transfer::Summary as SnippetImportSummary;
use flashrail_core::status::{Surface, Trouble};
use flashrail_core::store::updates::Standing as ExtensionUpdatesStanding;
use flashrail_core::system_shortcuts::PrintScreenStatus;
use flashrail_core::timing::Report as TimingReport;
use flashrail_core::update::{Progress as UpdateProgress, UpdateState};
use flashrail_core::weather::{Place, Weather};
use flashrail_core::websearch::Engine as SearchEngine;
use flashrail_core::widgets::saved::Saved as SavedCard;
use flashrail_core::zones::Reading as ZoneReading;

use crate::ui::brain::Answer;

const STOPPING: &str = "Flashrail is stopping";

/// Every backend operation the native Settings window needs across all 21 panels.
pub trait SettingsBrain: Send + Sync + 'static {
    // ------------------------------------------------- Core Preferences & Meta
    fn get_preferences(&self) -> Answer<Result<Preferences, String>>;
    fn set_preferences(&self, prefs: Preferences) -> Answer<Result<(), String>>;
    fn patch_preferences(
        &self,
        base: Preferences,
        next: Preferences,
    ) -> Answer<Result<Preferences, String>>;
    fn flip_open_binding(&self, binding: OpenBinding) -> Answer<Result<String, String>>;
    fn reset_panel(&self, panel: String) -> Answer<Result<(), String>>;
    fn resettable_panels(&self) -> Answer<Vec<String>>;
    fn export_preferences(&self) -> Answer<Result<Option<String>, String>>;
    fn import_preferences(&self) -> Answer<Result<Option<Imported>, String>>;
    fn list_own_settings(&self) -> Vec<Setting>;
    fn status_troubles(&self) -> Answer<Vec<Trouble>>;
    fn forget_unreadable(&self) -> Answer<()>;
    fn hotkey_conflicts(&self) -> Answer<Vec<String>>;
    fn pick_folder(&self, title: String) -> Answer<Option<String>>;
    fn pick_file(
        &self,
        title: String,
        filter: String,
        extensions: Vec<String>,
    ) -> Answer<Option<String>>;

    // ------------------------------------------------------- Shortcuts & Index
    fn keyboard_reference(&self) -> Answer<Result<Vec<KeySection>, String>>;
    fn key_owners(&self, accelerator: String) -> Answer<Result<Vec<KeyOwner>, String>>;
    fn navigation_keys(&self) -> Answer<Result<Vec<NavigationKey>, String>>;
    fn action_shortcuts(&self) -> Answer<Result<Vec<ActionShortcut>, String>>;
    fn index_rows(&self, query: String, mode: Option<String>) -> Answer<Result<IndexPage, String>>;
    fn set_alias(&self, command: String, alias: String) -> Answer<Result<Preferences, String>>;
    fn set_command_hotkey(
        &self,
        command: String,
        accelerator: String,
    ) -> Answer<Result<Preferences, String>>;
    fn set_hidden(&self, command: String, hidden: bool) -> Answer<Result<Preferences, String>>;

    // ------------------------------------------------------------- Files & Web
    fn list_drives(&self) -> Answer<Result<Vec<Drive>, String>>;
    fn index_folder(&self, path: String, indexed: bool) -> Answer<Result<Vec<String>, String>>;
    fn search_engines(&self) -> Answer<Result<Vec<SearchEngine>, String>>;
    fn browser_profiles(&self) -> Answer<Result<Vec<KnownBrowser>, String>>;

    // ------------------------------------------------------------ Productivity
    fn clipboard_count(&self) -> Answer<Result<i64, String>>;
    fn clipboard_clear(&self, everything: bool) -> Answer<Result<usize, String>>;

    fn list_snippets(&self) -> Answer<Vec<Snippet>>;
    fn save_snippet(&self, snippet: Snippet) -> Answer<Result<(), String>>;
    fn delete_snippet(&self, id: String) -> Answer<Result<(), String>>;
    fn export_snippets(&self) -> Answer<Result<Option<String>, String>>;
    fn import_snippets(&self) -> Answer<Result<Option<SnippetImportSummary>, String>>;

    fn list_quicklinks(&self) -> Answer<Vec<Quicklink>>;
    fn save_quicklink(&self, link: Quicklink) -> Answer<Result<Vec<Quicklink>, String>>;
    fn delete_quicklink(&self, id: String) -> Answer<Result<Vec<Quicklink>, String>>;
    fn export_quicklinks(&self) -> Answer<Result<Option<String>, String>>;
    fn import_quicklinks(&self) -> Answer<Result<Option<QuicklinkImportSummary>, String>>;
    fn quicklink_scheme_to_allow(&self, link: String) -> Option<String>;

    fn emoji_tones(&self) -> Answer<Vec<ToneChoice>>;
    fn find_place(&self, name: String) -> Answer<Result<Place, String>>;

    // --------------------------------------------------- Screenshot & Recording
    fn list_record_mics(&self) -> Answer<Result<MicList, String>>;
    fn probe_record_encoder(&self, retry: bool) -> Answer<ProbeResult>;
    fn screenshot_folders(&self) -> Answer<(String, String)>;
    fn is_recording_active(&self) -> Answer<bool>;
    fn print_screen_status(&self) -> Answer<PrintScreenStatus>;
    fn open_print_screen_settings(&self, uri: String) -> Answer<Result<(), String>>;
    fn retry_hotkey_conflicts(&self) -> Answer<Vec<String>>;

    /// Starts a foreground-scoped `WH_KEYBOARD_LL` hotkey capture session for
    /// `hwnd` so Print Screen, media/browser keys, and already-bound hotkeys
    /// record cleanly in Settings without firing old actions or Snipping Tool.
    fn begin_hotkey_capture(&self, hwnd: isize) -> Option<(u64, KeyCaptureRx)> {
        let _ = hwnd;
        None
    }

    /// Ends the hotkey capture session returned by [`Self::begin_hotkey_capture`].
    fn end_hotkey_capture(&self, session: u64) {
        let _ = session;
    }

    // ---------------------------------------------------- AI, Dictation & TTS
    fn ai_known(&self) -> Vec<AiOffer>;
    fn ai_hello(&self) -> Answer<Result<HelloHere, String>>;
    fn ai_models(&self, provider: Provider) -> Answer<Result<Vec<AiModel>, String>>;
    fn ai_usage(&self) -> Answer<Vec<Usage>>;
    fn ai_usage_reset(&self, provider: String) -> Answer<Vec<Usage>>;
    fn ai_add_key(&self, text: String, service: Option<Service>) -> Answer<KeyCheck>;
    fn ai_add_keys(&self, text: String) -> Answer<Vec<KeyCheck>>;
    fn ai_add_key_unchecked(&self, text: String, service: Option<Service>) -> Answer<KeyCheck>;
    fn ai_add_custom(&self, name: String, address: String, key: Option<String>)
        -> Answer<KeyCheck>;
    fn ai_add_local(&self, service: Service) -> Answer<KeyCheck>;
    fn ai_cancel_key_check(&self);
    fn ai_remove_key(&self, id: String) -> Answer<Result<String, String>>;
    /// Names a key, or with an empty name gives it back its service's name; answers what to say.
    fn ai_rename_key(&self, id: String, name: String) -> Answer<Result<String, String>>;
    /// Moves the key just added (`new_id`) into `old_id`'s place; answers what to say.
    fn ai_replace_key(&self, new_id: String, old_id: String) -> Answer<Result<String, String>>;
    fn ai_set_default(&self, id: String, model: String) -> Answer<Result<String, String>>;
    fn ai_set_effort(
        &self,
        conversation: Option<String>,
        effort: Option<Effort>,
    ) -> Answer<Result<Vec<AiSummary>, String>>;
    fn ai_set_instructions(&self, text: String) -> Answer<Result<String, String>>;
    fn ai_set_plan(&self, id: String, plan: PlanChoice) -> Answer<()>;
    fn ai_set_address(&self, id: String, url: String) -> Answer<Result<(), String>>;
    fn ai_set_model_id(&self, id: String, model: String) -> Answer<Result<(), String>>;
    fn ai_check_again(&self, id: String) -> Answer<KeyCard>;
    fn ai_keys(&self) -> Answer<Vec<KeyCard>>;
    fn ai_spending(&self) -> Answer<Spending>;
    fn ai_surface_opened(&self, surface: AiSurface);
    fn open_url(&self, url: String) -> Answer<Result<(), String>>;
    fn open_ask(&self) -> Answer<Result<(), String>>;
    /// How FlashRail is opened and where its icon is, once Windows has answered for the key.
    fn welcome(&self) -> Answer<Option<flashrail_core::welcome::Welcome>>;
    /// Puts the launcher on screen, on `command` if one is named.
    fn open_launcher(&self, command: Option<String>);
    /// Whether the native shell can actually open the AI Chat window (`Window::Ask`).
    fn can_open_ask(&self) -> bool {
        false
    }

    fn list_audio_input_devices(&self) -> Answer<Result<Vec<AudioInputDevice>, String>>;
    fn list_whisper_models(&self) -> Answer<Vec<WhisperModel>>;
    fn get_local_dictation_status(&self) -> Answer<LocalSetupStatus>;
    fn install_local_dictation(&self, model_id: String) -> Answer<Result<(), String>>;
    fn stop_local_dictation_install(&self) -> Answer<bool>;
    fn check_whisper_engine(&self, force: bool) -> Answer<EngineStanding>;
    fn update_whisper_engine(&self, retry: bool) -> Answer<Result<(), String>>;
    fn remove_whisper_model(&self, model_id: String) -> Answer<Result<bool, String>>;
    fn stop_whisper_server(&self) -> Answer<()>;
    fn unload_local_dictation(&self) -> Answer<()>;
    fn dictation_hook_state(&self) -> Answer<HookState>;
    fn reset_dictation_hook(&self) -> Answer<()>;
    fn dictation_history(&self) -> Answer<Vec<DictationEntry>>;
    fn dictation_stats(&self, range: HistoryRange) -> Answer<DictationStats>;
    fn forget_transcription(&self, at: i64) -> Answer<Result<bool, String>>;
    fn clear_dictation_history(&self) -> Answer<Result<usize, String>>;

    fn piper_voices(&self) -> Answer<Vec<VoiceStatus>>;
    fn install_piper_voice(&self, voice: String) -> Answer<Result<(), String>>;
    fn remove_piper_voice(&self, voice: String) -> Answer<Result<bool, String>>;
    fn speak_sample(&self, text: String) -> Answer<Result<(), String>>;
    fn speak_piper_sample(&self, voice: String, text: String) -> Answer<Result<(), String>>;

    // ------------------------------- Extensions, MCP, Automations, Advanced, About
    fn installed_extensions(&self) -> Answer<Result<Vec<Installed>, String>>;
    /// The extensions' widgets installed, for the Widgets panel.
    fn installed_widgets(&self) -> Answer<Vec<flashrail_core::widgets::installed::WidgetRecord>>;
    /// The clocks of the world clock's saved cities, for the Widgets panel's preview.
    fn world_clock_readings(&self) -> Answer<Result<Vec<(String, Option<ZoneReading>)>, String>>;
    /// The weather at the saved place.
    fn weather_now(&self) -> Answer<Result<Weather, String>>;
    /// What is playing, for the Now Playing widget.
    fn media_now(&self) -> Answer<crate::ui::media::Read>;
    /// The last cards the extensions' widgets `ids` drew, those that have one.
    fn saved_cards(&self, ids: Vec<String>) -> Answer<Vec<(String, SavedCard)>>;
    /// A picture a widget's card names by its address: its bytes and their kind.
    fn card_picture(&self, url: String) -> Answer<Option<(Vec<u8>, String)>>;
    /// An extension's own picture, the file at `path`, and its kind.
    fn own_picture(&self, path: String) -> Answer<Option<(Vec<u8>, String)>>;
    fn store_pins(&self) -> Answer<Result<Vec<Pinned>, String>>;
    fn store_uninstall(&self, extension: String) -> Answer<Result<String, String>>;
    fn extension_resources(&self) -> Answer<Result<Vec<ExtensionCost>, String>>;
    fn extension_grants(&self) -> Answer<Vec<GrantedTo>>;
    fn grant_extension_permission(
        &self,
        extension: String,
        capability: Capability,
    ) -> Answer<Result<(), String>>;
    fn revoke_extension_grant(&self, extension: String, capability: Capability) -> Answer<()>;
    fn extension_preferences(
        &self,
        extension: String,
    ) -> Answer<Result<Vec<ExtensionPreference>, String>>;
    fn set_extension_preference(
        &self,
        extension: String,
        command: String,
        name: String,
        value: serde_json::Value,
    ) -> Answer<Result<(), String>>;
    fn extension_updates(&self) -> Answer<Result<ExtensionUpdatesStanding, String>>;
    fn check_extension_updates(&self, force: bool) -> Answer<()>;
    fn apply_extension_updates(&self, extension: Option<String>) -> Answer<Result<(), String>>;

    fn mcp_tools(
        &self,
        name: String,
        command: String,
        args: Vec<String>,
    ) -> Answer<Result<Vec<McpTool>, String>>;

    fn automations(&self) -> Answer<Result<Vec<AutomationRow>, String>>;
    fn schedulable(&self) -> Answer<Vec<AutomationOffer>>;
    fn schedule(&self, trigger: Trigger) -> Answer<Result<String, String>>;
    fn unschedule(&self, name: String) -> Answer<Result<(), String>>;

    fn diagnostics(&self) -> Answer<Result<Diagnostics, String>>;
    fn timings(&self) -> Answer<TimingReport>;
    fn rebuild_index(&self) -> Answer<()>;
    fn clear_usage_history(&self) -> Answer<Result<(), String>>;
    fn open_data_folder(&self) -> Answer<Result<(), String>>;
    fn open_log(&self) -> Answer<Result<(), String>>;
    fn export_diagnostics(&self) -> Answer<Result<String, String>>;
    fn activity(&self) -> Answer<Vec<flashrail_core::activity::Done>>;
    fn undo_activity(&self, id: u64) -> Answer<Result<String, String>>;
    fn clear_activity(&self) -> Answer<()>;

    fn update_state(&self) -> Answer<UpdateState>;
    fn check_for_update(&self, force: bool) -> Answer<()>;
    fn install_update(&self) -> Answer<Result<(), String>>;
    fn restart_for_update(&self) -> Answer<Result<(), String>>;
}

/// Real Settings brain backed by the running `&'static Core`.
pub struct CoreSettingsBrain(pub &'static Core);

impl CoreSettingsBrain {
    /// Runs a synchronous blocking `flashrail-core` call on Tokio's blocking
    /// pool inside `core.run(...)` so it never blocks Tokio workers or the UI thread.
    fn blocking<T: Send + 'static>(
        &self,
        work: impl FnOnce(&'static Core) -> T + Send + 'static,
    ) -> Answer<Option<T>> {
        let core = self.0;
        let handle = core.run(async move {
            core.threads
                .handle()
                .spawn_blocking(move || work(core))
                .await
                .ok()
        });
        Box::pin(async move { handle.await.ok().flatten().flatten() })
    }
}

impl SettingsBrain for CoreSettingsBrain {
    fn get_preferences(&self) -> Answer<Result<Preferences, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::settings::get_preferences(core));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn set_preferences(&self, prefs: Preferences) -> Answer<Result<(), String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::settings::set_preferences(
            core, prefs,
        ));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn patch_preferences(
        &self,
        base: Preferences,
        next: Preferences,
    ) -> Answer<Result<Preferences, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::settings::patch_preferences(
            core, base, next,
        ));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn flip_open_binding(&self, binding: OpenBinding) -> Answer<Result<String, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::settings::flip_open_binding(
            core, binding,
        ));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn reset_panel(&self, panel: String) -> Answer<Result<(), String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::settings::reset_panel(core, panel));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn resettable_panels(&self) -> Answer<Vec<String>> {
        let core = self.0;
        let work = core.run(async move {
            flashrail_core::commands::settings::resettable_panels()
                .await
                .into_iter()
                .map(str::to_string)
                .collect()
        });
        Box::pin(async move { work.await.ok().flatten().unwrap_or_default() })
    }

    fn export_preferences(&self) -> Answer<Result<Option<String>, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::settings::export_preferences(core));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn import_preferences(&self) -> Answer<Result<Option<Imported>, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::settings::import_preferences(core));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn list_own_settings(&self) -> Vec<Setting> {
        flashrail_core::commands::settings::list_own_settings()
    }

    fn status_troubles(&self) -> Answer<Vec<Trouble>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::settings::status_troubles(core));
        Box::pin(async move { work.await.ok().flatten().unwrap_or_default() })
    }

    fn forget_unreadable(&self) -> Answer<()> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::settings::forget_unreadable(
            core,
            Surface::Settings,
        ));
        Box::pin(async move {
            let _ = work.await;
        })
    }

    fn hotkey_conflicts(&self) -> Answer<Vec<String>> {
        let core = self.0;
        let work = core.run(async move {
            // Flush one main-thread turn so any queued `hotkey_host::rebind` / `register`
            // calls have already published their updated conflicts.
            let (tx, rx) = async_channel::bounded::<()>(1);
            core.shell.run_on_main(Box::new(move || {
                let _ = tx.try_send(());
            }));
            let _ = rx.recv().await;
            flashrail_core::commands::settings::hotkey_conflicts(core).await
        });
        Box::pin(async move { work.await.ok().flatten().unwrap_or_default() })
    }

    fn pick_folder(&self, title: String) -> Answer<Option<String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::settings::pick_folder(core, title));
        Box::pin(async move { work.await.ok().flatten().flatten() })
    }

    fn pick_file(
        &self,
        title: String,
        filter: String,
        extensions: Vec<String>,
    ) -> Answer<Option<String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::settings::pick_file(
            core, title, filter, extensions,
        ));
        Box::pin(async move { work.await.ok().flatten().flatten() })
    }

    fn keyboard_reference(&self) -> Answer<Result<Vec<KeySection>, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::settings::keyboard_reference(core));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn key_owners(&self, accelerator: String) -> Answer<Result<Vec<KeyOwner>, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::settings::key_owners(
            core,
            accelerator,
        ));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn navigation_keys(&self) -> Answer<Result<Vec<NavigationKey>, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::settings::navigation_keys(core));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn action_shortcuts(&self) -> Answer<Result<Vec<ActionShortcut>, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::settings::action_shortcuts(core));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn index_rows(&self, query: String, mode: Option<String>) -> Answer<Result<IndexPage, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::settings::index_rows(
            core, query, mode,
        ));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn set_alias(&self, command: String, alias: String) -> Answer<Result<Preferences, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::settings::set_alias(
            core, command, alias,
        ));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn set_command_hotkey(
        &self,
        command: String,
        accelerator: String,
    ) -> Answer<Result<Preferences, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::settings::set_command_hotkey(
            core,
            command,
            accelerator,
        ));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn set_hidden(&self, command: String, hidden: bool) -> Answer<Result<Preferences, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::settings::set_hidden(
            core, command, hidden,
        ));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn list_drives(&self) -> Answer<Result<Vec<Drive>, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::search::list_drives(core));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn index_folder(&self, path: String, indexed: bool) -> Answer<Result<Vec<String>, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::search::index_folder(
            core, path, indexed,
        ));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn search_engines(&self) -> Answer<Result<Vec<SearchEngine>, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::search::search_engines());
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn browser_profiles(&self) -> Answer<Result<Vec<KnownBrowser>, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::search::browser_profiles());
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn clipboard_count(&self) -> Answer<Result<i64, String>> {
        let work = self.blocking(flashrail_core::clipboard::commands::clipboard_count);
        Box::pin(async move { work.await.unwrap_or(Err(STOPPING.into())) })
    }

    fn clipboard_clear(&self, everything: bool) -> Answer<Result<usize, String>> {
        let work = self.blocking(move |core| {
            flashrail_core::clipboard::commands::clipboard_clear(core, everything)
        });
        Box::pin(async move { work.await.unwrap_or(Err(STOPPING.into())) })
    }

    fn list_snippets(&self) -> Answer<Vec<Snippet>> {
        let work = self.blocking(flashrail_core::snippets::commands::list_snippets);
        Box::pin(async move { work.await.unwrap_or_default() })
    }

    fn save_snippet(&self, snippet: Snippet) -> Answer<Result<(), String>> {
        let work = self
            .blocking(move |core| flashrail_core::snippets::commands::save_snippet(core, snippet));
        Box::pin(async move { work.await.unwrap_or(Err(STOPPING.into())) })
    }

    fn delete_snippet(&self, id: String) -> Answer<Result<(), String>> {
        let work =
            self.blocking(move |core| flashrail_core::snippets::commands::delete_snippet(core, id));
        Box::pin(async move { work.await.unwrap_or(Err(STOPPING.into())) })
    }

    fn export_snippets(&self) -> Answer<Result<Option<String>, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::snippets::commands::export_snippets(core));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn import_snippets(&self) -> Answer<Result<Option<SnippetImportSummary>, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::snippets::commands::import_snippets(core));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn list_quicklinks(&self) -> Answer<Vec<Quicklink>> {
        let work = self.blocking(flashrail_core::quicklinks::commands::list_quicklinks);
        Box::pin(async move { work.await.unwrap_or_default() })
    }

    fn save_quicklink(&self, link: Quicklink) -> Answer<Result<Vec<Quicklink>, String>> {
        let work = self
            .blocking(move |core| flashrail_core::quicklinks::commands::save_quicklink(core, link));
        Box::pin(async move { work.await.unwrap_or(Err(STOPPING.into())) })
    }

    fn delete_quicklink(&self, id: String) -> Answer<Result<Vec<Quicklink>, String>> {
        let work = self
            .blocking(move |core| flashrail_core::quicklinks::commands::delete_quicklink(core, id));
        Box::pin(async move { work.await.unwrap_or(Err(STOPPING.into())) })
    }

    fn export_quicklinks(&self) -> Answer<Result<Option<String>, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::quicklinks::commands::export_quicklinks(
            core,
        ));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn import_quicklinks(&self) -> Answer<Result<Option<QuicklinkImportSummary>, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::quicklinks::commands::import_quicklinks(
            core,
        ));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn quicklink_scheme_to_allow(&self, link: String) -> Option<String> {
        flashrail_core::quicklinks::commands::quicklink_scheme_to_allow(link)
    }

    fn emoji_tones(&self) -> Answer<Vec<ToneChoice>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::settings::emoji_tones());
        Box::pin(async move { work.await.ok().flatten().unwrap_or_default() })
    }

    fn find_place(&self, name: String) -> Answer<Result<Place, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::system::find_place(name));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn ai_known(&self) -> Vec<AiOffer> {
        flashrail_core::commands::ai::ai_known()
    }

    fn ai_hello(&self) -> Answer<Result<HelloHere, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::ai::ai_hello());
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn ai_models(&self, provider: Provider) -> Answer<Result<Vec<AiModel>, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::ai::ai_models(provider));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn ai_usage(&self) -> Answer<Vec<Usage>> {
        let work = self.blocking(flashrail_core::commands::ai::ai_usage);
        Box::pin(async move { work.await.unwrap_or_default() })
    }

    fn ai_usage_reset(&self, provider: String) -> Answer<Vec<Usage>> {
        let work =
            self.blocking(move |core| flashrail_core::commands::ai::ai_usage_reset(core, provider));
        Box::pin(async move { work.await.unwrap_or_default() })
    }

    fn ai_add_key(&self, text: String, service: Option<Service>) -> Answer<KeyCheck> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::ai::ai_add_key(core, text, service));
        Box::pin(async move { work.await.ok().flatten().unwrap_or_else(stopped_check) })
    }

    fn ai_add_keys(&self, text: String) -> Answer<Vec<KeyCheck>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::ai::ai_add_keys(core, text));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| vec![stopped_check()])
        })
    }

    fn ai_add_key_unchecked(&self, text: String, service: Option<Service>) -> Answer<KeyCheck> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::ai::ai_add_key_unchecked(
            core, text, service,
        ));
        Box::pin(async move { work.await.ok().flatten().unwrap_or_else(stopped_check) })
    }

    fn ai_add_custom(
        &self,
        name: String,
        address: String,
        key: Option<String>,
    ) -> Answer<KeyCheck> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::ai::ai_add_custom(
            core, name, address, key,
        ));
        Box::pin(async move { work.await.ok().flatten().unwrap_or_else(stopped_check) })
    }

    fn ai_add_local(&self, service: Service) -> Answer<KeyCheck> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::ai::ai_add_local(core, service));
        Box::pin(async move { work.await.ok().flatten().unwrap_or_else(stopped_check) })
    }

    fn ai_cancel_key_check(&self) {
        flashrail_core::commands::ai::ai_cancel_key_check(self.0);
    }

    fn ai_remove_key(&self, id: String) -> Answer<Result<String, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::ai::ai_remove_key(core, id));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn ai_rename_key(&self, id: String, name: String) -> Answer<Result<String, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::ai::ai_rename_key(core, id, name));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn ai_replace_key(&self, new_id: String, old_id: String) -> Answer<Result<String, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::ai::ai_replace_key(core, new_id, old_id));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn ai_set_default(&self, id: String, model: String) -> Answer<Result<String, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::ai::ai_set_default(core, id, model));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn ai_set_effort(
        &self,
        conversation: Option<String>,
        effort: Option<Effort>,
    ) -> Answer<Result<Vec<AiSummary>, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::ai::ai_set_effort(
            core,
            conversation,
            effort,
        ));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn ai_set_instructions(&self, text: String) -> Answer<Result<String, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::ai::ai_set_instructions(core, text));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn ai_set_plan(&self, id: String, plan: PlanChoice) -> Answer<()> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::ai::ai_set_plan(core, id, plan));
        Box::pin(async move {
            let _ = work.await;
        })
    }

    fn ai_set_address(&self, id: String, url: String) -> Answer<Result<(), String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::ai::ai_set_address(core, id, url));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn ai_set_model_id(&self, id: String, model: String) -> Answer<Result<(), String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::ai::ai_set_model_id(core, id, model));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn ai_check_again(&self, id: String) -> Answer<KeyCard> {
        let core = self.0;
        let fallback = id.clone();
        let work = core.run(flashrail_core::commands::ai::ai_check_again(core, id));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| stopped_card(fallback))
        })
    }

    fn ai_keys(&self) -> Answer<Vec<KeyCard>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::ai::ai_keys(core));
        Box::pin(async move { work.await.ok().flatten().unwrap_or_default() })
    }

    fn ai_spending(&self) -> Answer<Spending> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::ai::ai_spending(core));
        Box::pin(async move { work.await.ok().flatten().unwrap_or_default() })
    }

    fn ai_surface_opened(&self, surface: AiSurface) {
        flashrail_core::commands::ai::ai_surface_opened(self.0, surface);
    }

    fn open_url(&self, url: String) -> Answer<Result<(), String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::extensions::open_safe_url(
            core, url,
        ));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn welcome(&self) -> Answer<Option<flashrail_core::welcome::Welcome>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::settings::welcome(core));
        Box::pin(async move { work.await.ok().flatten().flatten() })
    }

    fn open_launcher(&self, command: Option<String>) {
        flashrail_core::summon::show_with(self.0, command);
    }

    fn open_ask(&self) -> Answer<Result<(), String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::ai::open_ask(core));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn can_open_ask(&self) -> bool {
        self.0
            .shell
            .can_open(flashrail_core::presenter::Window::Ask)
    }

    fn list_audio_input_devices(&self) -> Answer<Result<Vec<AudioInputDevice>, String>> {
        let work = self.blocking(flashrail_core::dictation::commands::list_audio_input_devices);
        Box::pin(async move { work.await.unwrap_or(Err(STOPPING.into())) })
    }

    fn list_whisper_models(&self) -> Answer<Vec<WhisperModel>> {
        let work = self.blocking(flashrail_core::dictation::commands::list_whisper_models);
        Box::pin(async move { work.await.unwrap_or_default() })
    }

    fn get_local_dictation_status(&self) -> Answer<LocalSetupStatus> {
        let work = self.blocking(flashrail_core::dictation::commands::get_local_dictation_status);
        Box::pin(async move { work.await.unwrap_or_else(default_local_dictation_status) })
    }

    fn install_local_dictation(&self, model_id: String) -> Answer<Result<(), String>> {
        let core = self.0;
        let work =
            core.run(flashrail_core::dictation::commands::install_local_dictation(core, model_id));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn stop_local_dictation_install(&self) -> Answer<bool> {
        let work = self.blocking(flashrail_core::dictation::commands::stop_local_dictation_install);
        Box::pin(async move { work.await.unwrap_or(false) })
    }

    fn check_whisper_engine(&self, force: bool) -> Answer<EngineStanding> {
        let core = self.0;
        let work = core.run(flashrail_core::dictation::commands::check_whisper_engine(
            core, force,
        ));
        Box::pin(async move { work.await.ok().flatten().unwrap_or_default() })
    }

    fn update_whisper_engine(&self, retry: bool) -> Answer<Result<(), String>> {
        let core = self.0;
        let work = core.run(flashrail_core::dictation::commands::update_whisper_engine(
            core, retry,
        ));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn remove_whisper_model(&self, model_id: String) -> Answer<Result<bool, String>> {
        let work = self.blocking(move |core| {
            flashrail_core::dictation::commands::remove_whisper_model(core, model_id)
        });
        Box::pin(async move { work.await.unwrap_or(Err(STOPPING.into())) })
    }

    fn stop_whisper_server(&self) -> Answer<()> {
        let work = self.blocking(flashrail_core::dictation::commands::stop_whisper_server);
        Box::pin(async move {
            let _ = work.await;
        })
    }

    fn unload_local_dictation(&self) -> Answer<()> {
        let work = self.blocking(flashrail_core::dictation::commands::unload_local_dictation);
        Box::pin(async move {
            let _ = work.await;
        })
    }

    fn dictation_hook_state(&self) -> Answer<HookState> {
        let work = self.blocking(flashrail_core::dictation::commands::dictation_hook_state);
        Box::pin(async move { work.await.unwrap_or_default() })
    }

    fn reset_dictation_hook(&self) -> Answer<()> {
        let work = self.blocking(flashrail_core::dictation::commands::reset_dictation_hook);
        Box::pin(async move {
            let _ = work.await;
        })
    }

    fn dictation_history(&self) -> Answer<Vec<DictationEntry>> {
        let work = self.blocking(flashrail_core::dictation::commands::dictation_history);
        Box::pin(async move { work.await.unwrap_or_default() })
    }

    fn dictation_stats(&self, range: HistoryRange) -> Answer<DictationStats> {
        let work = self.blocking(move |core| {
            flashrail_core::dictation::commands::dictation_stats(core, range)
        });
        Box::pin(async move { work.await.unwrap_or_default() })
    }

    fn forget_transcription(&self, at: i64) -> Answer<Result<bool, String>> {
        let work = self.blocking(move |core| {
            flashrail_core::dictation::commands::forget_transcription(core, at)
        });
        Box::pin(async move { work.await.unwrap_or(Err(STOPPING.into())) })
    }

    fn clear_dictation_history(&self) -> Answer<Result<usize, String>> {
        let work = self.blocking(flashrail_core::dictation::commands::clear_dictation_history);
        Box::pin(async move { work.await.unwrap_or(Err(STOPPING.into())) })
    }

    fn piper_voices(&self) -> Answer<Vec<VoiceStatus>> {
        let work = self.blocking(flashrail_core::commands::system::piper_voices);
        Box::pin(async move { work.await.unwrap_or_default() })
    }

    fn install_piper_voice(&self, voice: String) -> Answer<Result<(), String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::system::install_piper_voice(
            core, voice,
        ));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn remove_piper_voice(&self, voice: String) -> Answer<Result<bool, String>> {
        let work = self.blocking(move |core| {
            flashrail_core::commands::system::remove_piper_voice(core, voice)
        });
        Box::pin(async move { work.await.unwrap_or(Err(STOPPING.into())) })
    }

    fn speak_sample(&self, text: String) -> Answer<Result<(), String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::system::speak_sample(core, text));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn speak_piper_sample(&self, voice: String, text: String) -> Answer<Result<(), String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::system::speak_piper_sample(
            core, voice, text,
        ));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn installed_extensions(&self) -> Answer<Result<Vec<Installed>, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::store::installed_extensions(core));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn installed_widgets(&self) -> Answer<Vec<flashrail_core::widgets::installed::WidgetRecord>> {
        let core = self.0;
        let work = core.run(async move { flashrail_core::commands::launch::installed_widgets(core) });
        Box::pin(async move { work.await.ok().flatten().unwrap_or_default() })
    }

    fn world_clock_readings(&self) -> Answer<Result<Vec<(String, Option<ZoneReading>)>, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::system::world_clock_readings(core));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn weather_now(&self) -> Answer<Result<Weather, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::system::weather_now(core));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn media_now(&self) -> Answer<crate::ui::media::Read> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::system::media_now(core));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn saved_cards(&self, ids: Vec<String>) -> Answer<Vec<(String, SavedCard)>> {
        let core = self.0;
        let work = core.run(async move {
            core.threads
                .handle()
                .spawn_blocking(move || flashrail_core::commands::launch::saved_cards(core, ids))
                .await
                .unwrap_or_default()
        });
        Box::pin(async move { work.await.ok().flatten().unwrap_or_default() })
    }

    fn card_picture(&self, url: String) -> Answer<Option<(Vec<u8>, String)>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::extensions::extension_remote_image(
            core, url,
        ));
        Box::pin(async move { work.await.ok().flatten().and_then(Result::ok).flatten() })
    }

    fn own_picture(&self, path: String) -> Answer<Option<(Vec<u8>, String)>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::system::app_icon_png(core, path));
        Box::pin(async move {
            let png = work.await.ok().flatten().and_then(Result::ok).flatten()?;
            Some((png, "png".to_string()))
        })
    }

    fn store_pins(&self) -> Answer<Result<Vec<Pinned>, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::store::store_pins(core));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn store_uninstall(&self, extension: String) -> Answer<Result<String, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::store::store_uninstall(
            core, extension,
        ));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn extension_resources(&self) -> Answer<Result<Vec<ExtensionCost>, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::extensions::extension_resources(
            core,
        ));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn extension_grants(&self) -> Answer<Vec<GrantedTo>> {
        let work = self.blocking(flashrail_core::commands::extensions::extension_grants);
        Box::pin(async move { work.await.unwrap_or_default() })
    }

    fn grant_extension_permission(
        &self,
        extension: String,
        capability: Capability,
    ) -> Answer<Result<(), String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::store::grant_extension_permission(
            core, extension, capability,
        ));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn revoke_extension_grant(&self, extension: String, capability: Capability) -> Answer<()> {
        let work = self.blocking(move |core| {
            flashrail_core::commands::extensions::revoke_extension_grant(
                core, extension, capability,
            )
        });
        Box::pin(async move {
            let _ = work.await;
        })
    }

    fn extension_preferences(
        &self,
        extension: String,
    ) -> Answer<Result<Vec<ExtensionPreference>, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::store::extension_preferences(
            core, extension,
        ));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn set_extension_preference(
        &self,
        extension: String,
        command: String,
        name: String,
        value: serde_json::Value,
    ) -> Answer<Result<(), String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::store::set_extension_preference(
            core, extension, command, name, value,
        ));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn extension_updates(&self) -> Answer<Result<ExtensionUpdatesStanding, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::extension_updates::extension_updates(core));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn check_extension_updates(&self, force: bool) -> Answer<()> {
        let core = self.0;
        let work = core
            .run(flashrail_core::commands::extension_updates::check_extension_updates(core, force));
        Box::pin(async move {
            let _ = work.await;
        })
    }

    fn apply_extension_updates(&self, extension: Option<String>) -> Answer<Result<(), String>> {
        let core = self.0;
        let work = core.run(
            flashrail_core::commands::extension_updates::apply_extension_updates(core, extension),
        );
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn mcp_tools(
        &self,
        name: String,
        command: String,
        args: Vec<String>,
    ) -> Answer<Result<Vec<McpTool>, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::mcp::mcp_tools(
            core, name, command, args,
        ));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn automations(&self) -> Answer<Result<Vec<AutomationRow>, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::automation::automations(core));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn schedulable(&self) -> Answer<Vec<AutomationOffer>> {
        let work = self.blocking(flashrail_core::commands::automation::schedulable);
        Box::pin(async move { work.await.unwrap_or_default() })
    }

    fn schedule(&self, trigger: Trigger) -> Answer<Result<String, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::automation::schedule(
            core, trigger,
        ));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn unschedule(&self, name: String) -> Answer<Result<(), String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::automation::unschedule(name));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn diagnostics(&self) -> Answer<Result<Diagnostics, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::diagnostics::diagnostics(core));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn timings(&self) -> Answer<TimingReport> {
        let work = self.blocking(flashrail_core::commands::search::timings);
        Box::pin(async move { work.await.unwrap_or_else(default_timing_report) })
    }

    fn rebuild_index(&self) -> Answer<()> {
        let work = self.blocking(flashrail_core::commands::system::rebuild_index);
        Box::pin(async move {
            let _ = work.await;
        })
    }

    fn clear_usage_history(&self) -> Answer<Result<(), String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::system::clear_usage_history(core));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn open_data_folder(&self) -> Answer<Result<(), String>> {
        let work = self.blocking(flashrail_core::commands::system::open_data_folder);
        Box::pin(async move { work.await.unwrap_or(Err(STOPPING.into())) })
    }

    fn open_log(&self) -> Answer<Result<(), String>> {
        let work = self.blocking(flashrail_core::commands::system::open_log);
        Box::pin(async move { work.await.unwrap_or(Err(STOPPING.into())) })
    }

    fn export_diagnostics(&self) -> Answer<Result<String, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::diagnostics::export_diagnostics(
            core,
        ));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn activity(&self) -> Answer<Vec<flashrail_core::activity::Done>> {
        let work = self.blocking(flashrail_core::commands::system::activity);
        Box::pin(async move { work.await.unwrap_or_default() })
    }

    fn undo_activity(&self, id: u64) -> Answer<Result<String, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::system::undo_activity(core, id));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn clear_activity(&self) -> Answer<()> {
        let work = self.blocking(flashrail_core::commands::system::clear_activity);
        Box::pin(async move {
            let _ = work.await;
        })
    }

    fn update_state(&self) -> Answer<UpdateState> {
        let work = self.blocking(flashrail_core::commands::update::update_state);
        Box::pin(async move { work.await.unwrap_or_else(default_update_state) })
    }

    fn check_for_update(&self, force: bool) -> Answer<()> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::update::check_for_update(
            core, force,
        ));
        Box::pin(async move {
            let _ = work.await;
        })
    }

    fn install_update(&self) -> Answer<Result<(), String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::update::install_update(core));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn restart_for_update(&self) -> Answer<Result<(), String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::update::restart_for_update(core));
        Box::pin(async move { work.await.ok().flatten().unwrap_or(Err(STOPPING.into())) })
    }

    fn list_record_mics(&self) -> Answer<Result<MicList, String>> {
        let work = self.blocking(|core| core.recording.probe_mics());
        Box::pin(async move { work.await.unwrap_or(Err(STOPPING.into())) })
    }

    fn probe_record_encoder(&self, retry: bool) -> Answer<ProbeResult> {
        let work = self.blocking(move |core| {
            let state = flashrail_core::record::probe_worker::resolve_state_dir(None);
            if retry {
                let probe_sub = flashrail_core::record::contract::StateSub::Probe.folder();
                if let Ok(ref s) = state {
                    core.recording
                        .probe_cache()
                        .clear_and_delete(&s.path().join(probe_sub));
                } else {
                    core.recording.probe_cache().clear();
                }
                core.recording
                    .probe_cache()
                    .clear_and_delete(&core.paths.data_dir().join(probe_sub));
            }
            let data_dir = core.paths.data_dir().to_path_buf();
            let Ok(ff) = flashrail_core::ffmpeg::verify_in(
                &data_dir,
                core.recording.ffmpeg_seen(),
                core.recording.tickets().as_atomic(),
            ) else {
                return ProbeResult {
                    encoder: EncoderKind::Libx264,
                    status: ProbeStatus::Failed,
                };
            };
            let Ok(state) = state else {
                return ProbeResult {
                    encoder: EncoderKind::Libx264,
                    status: ProbeStatus::Failed,
                };
            };
            let map = flashrail_core::record::capture::read_display_map();
            let size = flashrail_core::record::capture::plan(
                &map,
                flashrail_core::record::capture::Target::Monitor {
                    at: flashrail_core::record::capture::cursor_position(),
                },
                (0, 0),
            )
            .first
            .size();
            flashrail_core::record::probe_worker::pick_encoder(
                &ff,
                core.recording.probe_cache(),
                state.path(),
                flashrail_core::record::RecordArea::Monitor,
                size,
                false,
                &core.recording.exit_flag(),
            )
        });
        Box::pin(async move {
            work.await.unwrap_or(ProbeResult {
                encoder: EncoderKind::Libx264,
                status: ProbeStatus::Failed,
            })
        })
    }

    fn screenshot_folders(&self) -> Answer<(String, String)> {
        let work = self.blocking(|core| {
            let data_dir = core.paths.data_dir();
            let shots = flashrail_core::commands::system::screenshots_dir(data_dir)
                .to_string_lossy()
                .to_string();
            let recs = flashrail_core::record::recordings_dir(data_dir)
                .to_string_lossy()
                .to_string();
            (shots, recs)
        });
        Box::pin(async move { work.await.unwrap_or_default() })
    }

    fn is_recording_active(&self) -> Answer<bool> {
        let work = self.blocking(flashrail_core::commands::system::is_recording_active);
        Box::pin(async move { work.await.unwrap_or(false) })
    }

    fn print_screen_status(&self) -> Answer<PrintScreenStatus> {
        let work = self.blocking(flashrail_core::system_shortcuts::probe_print_screen_status);
        Box::pin(async move { work.await.unwrap_or_default() })
    }

    fn open_print_screen_settings(&self, uri: String) -> Answer<Result<(), String>> {
        let work = self.blocking(move |core| {
            flashrail_core::system_shortcuts::open_print_screen_settings(core, &uri)
        });
        Box::pin(async move { work.await.unwrap_or(Err(STOPPING.into())) })
    }

    fn retry_hotkey_conflicts(&self) -> Answer<Vec<String>> {
        let core = self.0;
        let work = core.run(async move {
            flashrail_core::hotkey_host::retry_conflicts(core).await;
            // Wait one main-thread turn so queued `register` calls publish their updated conflicts.
            let (tx, rx) = async_channel::bounded::<()>(1);
            core.shell.run_on_main(Box::new(move || {
                let _ = tx.try_send(());
            }));
            let _ = rx.recv().await;
            flashrail_core::commands::settings::hotkey_conflicts(core).await
        });
        Box::pin(async move { work.await.ok().flatten().unwrap_or_default() })
    }

    fn begin_hotkey_capture(&self, hwnd: isize) -> Option<(u64, KeyCaptureRx)> {
        flashrail_core::snippets::expander::begin_key_capture(self.0, hwnd)
    }

    fn end_hotkey_capture(&self, session: u64) {
        flashrail_core::snippets::expander::end_key_capture(self.0, session);
    }
}

fn stopped_check() -> KeyCheck {
    KeyCheck {
        verdict: flashrail_core::ai::catalog::Verdict::Unexpected,
        words: STOPPING.to_string(),
        ..KeyCheck::default()
    }
}

fn stopped_card(provider_id: String) -> KeyCard {
    KeyCard {
        provider_id,
        service: Service::Custom,
        name: String::new(),
        place: String::new(),
        status: String::new(),
        status_tone: flashrail_core::ai::catalog::Tone::Neutral,
        verdict_words: STOPPING.to_string(),
        plan: None,
        default_model: None,
        notice: None,
        offers: Vec::new(),
        effort: None,
        label: String::new(),
        nameable: false,
    }
}

fn default_local_dictation_status() -> LocalSetupStatus {
    LocalSetupStatus {
        engine_installed: false,
        model_installed: false,
        model_id: String::new(),
        download_bytes: 0,
        server_running: false,
        server: None,
        engine_version: None,
        engine: EngineStanding::default(),
        model_label: String::new(),
        model_memory_bytes: 0,
        runs_on: DictationEngine::Whisper,
        loaded: false,
        installing: None,
    }
}

fn default_timing_report() -> TimingReport {
    TimingReport {
        cold_start_ms: None,
        summons: Vec::new(),
        median_ms: None,
        sources: Vec::new(),
        extensions: Vec::new(),
        paints: Vec::new(),
    }
}

fn default_update_state() -> UpdateState {
    UpdateState {
        progress: UpdateProgress::Unknown,
        current: env!("CARGO_PKG_VERSION").to_string(),
        checked_recently: false,
    }
}

/// Recorded calls on [`FakeSettingsBrain`] for headless `#[gpui::test]` assertions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingsCall {
    WeatherNow,
    MediaNow,
    GetPreferences,
    SetPreferences,
    FlipOpenBinding(OpenBinding),
    ResetPanel(String),
    ExportPreferences,
    ImportPreferences,
    StatusTroubles,
    ForgetUnreadable,
    HotkeyConflicts,
    PickFolder(String),
    PickFile(String),
    IndexFolder(String, bool),
    ClipboardClear(bool),
    RebuildIndex,
    ClearUsageHistory,
    OpenDataFolder,
    OpenLog,
    ExportDiagnostics,
    CheckForUpdate(bool),
    InstallUpdate,
    RestartForUpdate,
    ListRecordMics,
    ProbeRecordEncoder(bool),
    PrintScreenStatus,
    OpenPrintScreenSettings(String),
    RetryHotkeyConflicts,
    BeginHotkeyCapture(isize),
    EndHotkeyCapture(u64),
    InstallLocalDictation(String),
    StopLocalDictationInstall,
    UnloadLocalDictation,
    OpenLauncher(Option<String>),
    AiAddKey(String, Option<Service>),
    AiAddKeys(String),
    AiAddKeyUnchecked(String, Option<Service>),
    AiAddCustom(String, String, Option<String>),
    AiAddLocal(Service),
    AiCancelKeyCheck,
    AiRemoveKey(String),
    AiRenameKey(String, String),
    AiReplaceKey(String, String),
    AiSetDefault(String, String),
    AiSetEffort(Option<String>, Option<Effort>),
    AiSetInstructions(String),
    AiSetPlan(String, PlanChoice),
    AiSetAddress(String, String),
    AiSetModelId(String, String),
    AiCheckAgain(String),
    AiKeys,
    AiSpending,
    AiSurfaceOpened(AiSurface),
    AiUsageReset(String),
    OpenUrl(String),
}

/// Mutable in-memory state behind [`FakeSettingsBrain`].
pub struct FakeSettingsState {
    pub prefs: Preferences,
    pub troubles: Vec<Trouble>,
    pub conflicts: Vec<String>,
    pub resettable: Vec<String>,
    pub drives: Vec<Drive>,
    pub engines: Vec<SearchEngine>,
    pub browsers: Vec<KnownBrowser>,
    pub clipboard_count: i64,
    pub snippets: Vec<Snippet>,
    pub quicklinks: Vec<Quicklink>,
    pub devices: Vec<AudioInputDevice>,
    pub whisper_models: Vec<WhisperModel>,
    pub local_dictation: LocalSetupStatus,
    pub engine_standing: EngineStanding,
    pub hook_state: HookState,
    pub dictation_history: Vec<DictationEntry>,
    pub dictation_stats: DictationStats,
    pub piper_voices: Vec<VoiceStatus>,
    pub installed_extensions: Vec<Installed>,
    pub installed_widgets: Vec<flashrail_core::widgets::installed::WidgetRecord>,
    /// The cities whose clock can be read, by the name they are saved under.
    pub zones: Vec<ZoneReading>,
    pub weather: Option<Weather>,
    pub playing: Option<flashrail_core::media::Track>,
    pub saved_cards: Vec<(String, SavedCard)>,
    /// Picture files by their path.
    pub pictures: std::collections::HashMap<String, Vec<u8>>,
    pub store_pins: Vec<Pinned>,
    pub extension_costs: Vec<ExtensionCost>,
    pub extension_grants: Vec<GrantedTo>,
    pub extension_updates: ExtensionUpdatesStanding,
    pub automations: Vec<AutomationRow>,
    pub schedulable: Vec<AutomationOffer>,
    pub diagnostics: Diagnostics,
    pub timings: TimingReport,
    pub update_state: UpdateState,
    pub picked_folder: Option<String>,
    pub picked_file: Option<String>,
    pub save_error: Option<String>,
    pub get_prefs_gate: Option<async_channel::Receiver<()>>,
    pub save_gate: Option<async_channel::Receiver<()>>,
    /// When set, a local dictation install answers with what this sends.
    pub install_gate: Option<async_channel::Receiver<Result<(), String>>>,
    pub record_mics: MicList,
    pub record_mics_gate: Option<async_channel::Receiver<()>>,
    pub record_probe: ProbeResult,
    pub screenshot_default_folder: String,
    pub recordings_default_folder: String,
    pub recording_active: bool,
    pub print_screen_status: PrintScreenStatus,
    pub open_print_screen_error: Option<String>,
    pub hook_capture_tx: Option<KeyCaptureTx>,
    pub hook_capture_seq: u64,
    pub hook_capture_active: Option<u64>,
    /// What `ai_keys` answers.
    pub ai_cards: Vec<KeyCard>,
    /// What `ai_spending` answers.
    pub ai_spending: Spending,
    /// The answers key checks give, in order; an empty queue answers a default check.
    pub ai_checks: std::collections::VecDeque<KeyCheck>,
    /// When set, the next key check answers with what this sends.
    pub ai_check_gate: Option<async_channel::Receiver<KeyCheck>>,
    /// What `ai_remove_key` answers.
    pub ai_removed: String,
    /// What `ai_rename_key` answers; unset answers `Ok(words::named(name))`.
    pub ai_rename: Option<Result<String, String>>,
    /// What `ai_replace_key` answers; unset answers `Ok("")`.
    pub ai_replace: Option<Result<String, String>>,
    /// What `ai_set_default` answers; unset answers `Ok(words::new_chats_now_use(model))`.
    pub ai_default: Option<Result<String, String>>,
    pub calls: Vec<SettingsCall>,
}

impl Default for FakeSettingsState {
    fn default() -> Self {
        Self {
            prefs: Preferences::default(),
            troubles: Vec::new(),
            conflicts: Vec::new(),
            resettable: flashrail_core::preferences_transfer::PANELS
                .iter()
                .map(|p| p.id.to_string())
                .collect(),
            drives: Vec::new(),
            engines: Vec::new(),
            browsers: Vec::new(),
            clipboard_count: 0,
            snippets: Vec::new(),
            quicklinks: Vec::new(),
            devices: Vec::new(),
            whisper_models: Vec::new(),
            local_dictation: default_local_dictation_status(),
            engine_standing: EngineStanding::default(),
            hook_state: HookState::default(),
            dictation_history: Vec::new(),
            dictation_stats: DictationStats::default(),
            piper_voices: Vec::new(),
            installed_extensions: Vec::new(),
            installed_widgets: Vec::new(),
            zones: Vec::new(),
            weather: None,
            playing: None,
            saved_cards: Vec::new(),
            pictures: std::collections::HashMap::new(),
            store_pins: Vec::new(),
            extension_costs: Vec::new(),
            extension_grants: Vec::new(),
            extension_updates: ExtensionUpdatesStanding::default(),
            automations: Vec::new(),
            schedulable: Vec::new(),
            diagnostics: Diagnostics::default(),
            timings: default_timing_report(),
            update_state: default_update_state(),
            picked_folder: None,
            picked_file: None,
            save_error: None,
            get_prefs_gate: None,
            save_gate: None,
            install_gate: None,
            record_mics: MicList::default(),
            record_mics_gate: None,
            record_probe: ProbeResult {
                encoder: EncoderKind::H264Nvenc,
                status: ProbeStatus::Cached,
            },
            screenshot_default_folder: r"C:\Users\test\Pictures\FlashRail".to_string(),
            recordings_default_folder: r"C:\Users\test\Videos\FlashRail".to_string(),
            recording_active: false,
            print_screen_status: PrintScreenStatus::default(),
            open_print_screen_error: None,
            hook_capture_tx: None,
            hook_capture_seq: 0,
            hook_capture_active: None,
            ai_cards: Vec::new(),
            ai_spending: Spending::default(),
            ai_checks: std::collections::VecDeque::new(),
            ai_check_gate: None,
            ai_removed: String::new(),
            ai_rename: None,
            ai_replace: None,
            ai_default: None,
            calls: Vec::new(),
        }
    }
}

/// In-memory headless test double for [`SettingsBrain`].
#[derive(Default)]
pub struct FakeSettingsBrain {
    state: Arc<Mutex<FakeSettingsState>>,
}

impl FakeSettingsBrain {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_state<R>(&self, f: impl FnOnce(&mut FakeSettingsState) -> R) -> R {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        f(&mut guard)
    }

    pub fn calls(&self) -> Vec<SettingsCall> {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .calls
            .clone()
    }

    pub fn prefs(&self) -> Preferences {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .prefs
            .clone()
    }

    pub fn set_troubles(&self, troubles: Vec<Trouble>) {
        self.with_state(|s| s.troubles = troubles);
    }

    pub fn set_conflicts(&self, conflicts: Vec<String>) {
        self.with_state(|s| s.conflicts = conflicts);
    }

    pub fn set_print_screen_status(&self, status: PrintScreenStatus) {
        self.with_state(|s| s.print_screen_status = status);
    }

    fn next_check(&self) -> Answer<KeyCheck> {
        let (gate, queued) = self.with_state(|s| match s.ai_check_gate.take() {
            Some(rx) => (Some(rx), None),
            None => (None, s.ai_checks.pop_front()),
        });
        match gate {
            Some(rx) => Box::pin(async move { rx.recv().await.unwrap_or_default() }),
            None => Box::pin(std::future::ready(queued.unwrap_or_default())),
        }
    }

    /// Sends a simulated low-level hook key into the active `FakeSettingsBrain`
    /// capture session (returns `true` if a session was active).
    pub fn send_captured_key(
        &self,
        key: impl Into<String>,
        ctrl: bool,
        alt: bool,
        shift: bool,
        win: bool,
    ) -> bool {
        let key = key.into();
        self.with_state(|s| {
            let (Some(session), Some(tx)) = (s.hook_capture_active, s.hook_capture_tx.as_ref())
            else {
                return false;
            };
            tx.send(CapturedKey {
                session,
                key,
                ctrl,
                alt,
                shift,
                win,
            })
        })
    }
}

impl SettingsBrain for FakeSettingsBrain {
    fn get_preferences(&self) -> Answer<Result<Preferences, String>> {
        let gate = self.with_state(|s| s.get_prefs_gate.take());
        let state = self.state.clone();
        if let Some(rx) = gate {
            return Box::pin(async move {
                let _ = rx.recv().await;
                let mut guard = state.lock().unwrap_or_else(|p| p.into_inner());
                guard.calls.push(SettingsCall::GetPreferences);
                Ok(guard.prefs.clone())
            });
        }
        let prefs = self.with_state(|s| {
            s.calls.push(SettingsCall::GetPreferences);
            s.prefs.clone()
        });
        Box::pin(std::future::ready(Ok(prefs)))
    }

    fn set_preferences(&self, prefs: Preferences) -> Answer<Result<(), String>> {
        let res = self.with_state(|s| {
            s.calls.push(SettingsCall::SetPreferences);
            if let Some(err) = &s.save_error {
                return Err(err.clone());
            }
            s.prefs = prefs;
            Ok(())
        });
        Box::pin(std::future::ready(res))
    }

    fn patch_preferences(
        &self,
        base: Preferences,
        next: Preferences,
    ) -> Answer<Result<Preferences, String>> {
        let gate = self.with_state(|s| s.save_gate.take());
        let state = self.state.clone();
        if let Some(rx) = gate {
            return Box::pin(async move {
                let _ = rx.recv().await;
                let mut guard = state.lock().unwrap_or_else(|p| p.into_inner());
                guard.calls.push(SettingsCall::SetPreferences);
                if let Some(err) = &guard.save_error {
                    return Err(err.clone());
                }
                let merged = flashrail_core::commands::settings::merge_preferences(
                    &base,
                    &next,
                    &guard.prefs,
                );
                guard.prefs = merged.clone();
                Ok(merged)
            });
        }
        let res = self.with_state(|s| {
            s.calls.push(SettingsCall::SetPreferences);
            if let Some(err) = &s.save_error {
                return Err(err.clone());
            }
            let merged =
                flashrail_core::commands::settings::merge_preferences(&base, &next, &s.prefs);
            s.prefs = merged.clone();
            Ok(merged)
        });
        Box::pin(std::future::ready(res))
    }

    fn flip_open_binding(&self, binding: OpenBinding) -> Answer<Result<String, String>> {
        let said = self.with_state(|s| {
            s.calls.push(SettingsCall::FlipOpenBinding(binding));
            flashrail_core::commands::settings::flip_open(&mut s.prefs.hotkey, binding)
        });
        Box::pin(std::future::ready(Ok(said)))
    }

    fn reset_panel(&self, panel: String) -> Answer<Result<(), String>> {
        let res = self.with_state(|s| {
            s.calls.push(SettingsCall::ResetPanel(panel.clone()));
            match flashrail_core::preferences_transfer::reset(&s.prefs, &panel) {
                Ok(next) => {
                    s.prefs = next;
                    Ok(())
                }
                Err(err) => Err(err),
            }
        });
        Box::pin(std::future::ready(res))
    }

    fn resettable_panels(&self) -> Answer<Vec<String>> {
        let panels = self.with_state(|s| s.resettable.clone());
        Box::pin(std::future::ready(panels))
    }

    fn export_preferences(&self) -> Answer<Result<Option<String>, String>> {
        self.with_state(|s| s.calls.push(SettingsCall::ExportPreferences));
        Box::pin(std::future::ready(Ok(Some(
            r"C:\Users\test\flashrail.flashrail-settings.json".to_string(),
        ))))
    }

    fn import_preferences(&self) -> Answer<Result<Option<Imported>, String>> {
        self.with_state(|s| s.calls.push(SettingsCall::ImportPreferences));
        Box::pin(std::future::ready(Ok(None)))
    }

    fn list_own_settings(&self) -> Vec<Setting> {
        flashrail_core::commands::settings::list_own_settings()
    }

    fn status_troubles(&self) -> Answer<Vec<Trouble>> {
        let troubles = self.with_state(|s| {
            s.calls.push(SettingsCall::StatusTroubles);
            s.troubles.clone()
        });
        Box::pin(std::future::ready(troubles))
    }

    fn forget_unreadable(&self) -> Answer<()> {
        self.with_state(|s| s.calls.push(SettingsCall::ForgetUnreadable));
        Box::pin(std::future::ready(()))
    }

    fn hotkey_conflicts(&self) -> Answer<Vec<String>> {
        let conflicts = self.with_state(|s| {
            s.calls.push(SettingsCall::HotkeyConflicts);
            s.conflicts.clone()
        });
        Box::pin(std::future::ready(conflicts))
    }

    fn pick_folder(&self, title: String) -> Answer<Option<String>> {
        let picked = self.with_state(|s| {
            s.calls.push(SettingsCall::PickFolder(title));
            s.picked_folder.clone()
        });
        Box::pin(std::future::ready(picked))
    }

    fn pick_file(
        &self,
        title: String,
        _filter: String,
        _extensions: Vec<String>,
    ) -> Answer<Option<String>> {
        let picked = self.with_state(|s| {
            s.calls.push(SettingsCall::PickFile(title));
            s.picked_file.clone()
        });
        Box::pin(std::future::ready(picked))
    }

    fn keyboard_reference(&self) -> Answer<Result<Vec<KeySection>, String>> {
        Box::pin(std::future::ready(Ok(Vec::new())))
    }

    fn key_owners(&self, _accelerator: String) -> Answer<Result<Vec<KeyOwner>, String>> {
        Box::pin(std::future::ready(Ok(Vec::new())))
    }

    fn navigation_keys(&self) -> Answer<Result<Vec<NavigationKey>, String>> {
        Box::pin(std::future::ready(Ok(Vec::new())))
    }

    fn action_shortcuts(&self) -> Answer<Result<Vec<ActionShortcut>, String>> {
        Box::pin(std::future::ready(Ok(Vec::new())))
    }

    fn index_rows(
        &self,
        _query: String,
        _mode: Option<String>,
    ) -> Answer<Result<IndexPage, String>> {
        Box::pin(std::future::ready(Ok(IndexPage {
            rows: Vec::new(),
            total: 0,
        })))
    }

    fn set_alias(&self, _command: String, _alias: String) -> Answer<Result<Preferences, String>> {
        let prefs = self.prefs();
        Box::pin(std::future::ready(Ok(prefs)))
    }

    fn set_command_hotkey(
        &self,
        _command: String,
        _accelerator: String,
    ) -> Answer<Result<Preferences, String>> {
        let prefs = self.prefs();
        Box::pin(std::future::ready(Ok(prefs)))
    }

    fn set_hidden(&self, _command: String, _hidden: bool) -> Answer<Result<Preferences, String>> {
        let prefs = self.prefs();
        Box::pin(std::future::ready(Ok(prefs)))
    }

    fn list_drives(&self) -> Answer<Result<Vec<Drive>, String>> {
        let drives = self.with_state(|s| s.drives.clone());
        Box::pin(std::future::ready(Ok(drives)))
    }

    fn index_folder(&self, path: String, indexed: bool) -> Answer<Result<Vec<String>, String>> {
        let roots = self.with_state(|s| {
            s.calls
                .push(SettingsCall::IndexFolder(path.clone(), indexed));
            let is_fixed = s.drives.iter().any(|d| {
                d.kind == flashrail_core::catalog::Kind::Fixed && d.root.eq_ignore_ascii_case(&path)
            });
            if indexed {
                s.prefs
                    .files
                    .excluded_folders
                    .retain(|e| !e.eq_ignore_ascii_case(&path));
                if !is_fixed
                    && !s
                        .prefs
                        .files
                        .roots
                        .iter()
                        .any(|r| r.eq_ignore_ascii_case(&path))
                {
                    s.prefs.files.roots.push(path.clone());
                }
                s.prefs.files.index = true;
            } else {
                s.prefs
                    .files
                    .roots
                    .retain(|r| !r.eq_ignore_ascii_case(&path));
                if is_fixed
                    && !s
                        .prefs
                        .files
                        .excluded_folders
                        .iter()
                        .any(|e| e.eq_ignore_ascii_case(&path))
                {
                    s.prefs.files.excluded_folders.push(path.clone());
                }
            }
            for d in &mut s.drives {
                if d.root.eq_ignore_ascii_case(&path) {
                    d.indexed = indexed;
                }
            }
            s.prefs.files.roots.clone()
        });
        Box::pin(std::future::ready(Ok(roots)))
    }

    fn search_engines(&self) -> Answer<Result<Vec<SearchEngine>, String>> {
        let engines = self.with_state(|s| s.engines.clone());
        Box::pin(std::future::ready(Ok(engines)))
    }

    fn browser_profiles(&self) -> Answer<Result<Vec<KnownBrowser>, String>> {
        let browsers = self.with_state(|s| s.browsers.clone());
        Box::pin(std::future::ready(Ok(browsers)))
    }

    fn clipboard_count(&self) -> Answer<Result<i64, String>> {
        let count = self.with_state(|s| s.clipboard_count);
        Box::pin(std::future::ready(Ok(count)))
    }

    fn clipboard_clear(&self, everything: bool) -> Answer<Result<usize, String>> {
        let cleared = self.with_state(|s| {
            s.calls.push(SettingsCall::ClipboardClear(everything));
            let n = s.clipboard_count.max(0) as usize;
            s.clipboard_count = 0;
            n
        });
        Box::pin(std::future::ready(Ok(cleared)))
    }

    fn list_snippets(&self) -> Answer<Vec<Snippet>> {
        let items = self.with_state(|s| s.snippets.clone());
        Box::pin(std::future::ready(items))
    }

    fn save_snippet(&self, snippet: Snippet) -> Answer<Result<(), String>> {
        self.with_state(|s| {
            s.snippets.retain(|one| one.id != snippet.id);
            s.snippets.push(snippet);
        });
        Box::pin(std::future::ready(Ok(())))
    }

    fn delete_snippet(&self, id: String) -> Answer<Result<(), String>> {
        self.with_state(|s| s.snippets.retain(|one| one.id != id));
        Box::pin(std::future::ready(Ok(())))
    }

    fn export_snippets(&self) -> Answer<Result<Option<String>, String>> {
        Box::pin(std::future::ready(Ok(None)))
    }

    fn import_snippets(&self) -> Answer<Result<Option<SnippetImportSummary>, String>> {
        Box::pin(std::future::ready(Ok(None)))
    }

    fn list_quicklinks(&self) -> Answer<Vec<Quicklink>> {
        let items = self.with_state(|s| s.quicklinks.clone());
        Box::pin(std::future::ready(items))
    }

    fn save_quicklink(&self, link: Quicklink) -> Answer<Result<Vec<Quicklink>, String>> {
        let items = self.with_state(|s| {
            s.quicklinks.retain(|one| one.id != link.id);
            s.quicklinks.push(link);
            s.quicklinks.clone()
        });
        Box::pin(std::future::ready(Ok(items)))
    }

    fn delete_quicklink(&self, id: String) -> Answer<Result<Vec<Quicklink>, String>> {
        let items = self.with_state(|s| {
            s.quicklinks.retain(|one| one.id != id);
            s.quicklinks.clone()
        });
        Box::pin(std::future::ready(Ok(items)))
    }

    fn export_quicklinks(&self) -> Answer<Result<Option<String>, String>> {
        Box::pin(std::future::ready(Ok(None)))
    }

    fn import_quicklinks(&self) -> Answer<Result<Option<QuicklinkImportSummary>, String>> {
        Box::pin(std::future::ready(Ok(None)))
    }

    fn quicklink_scheme_to_allow(&self, link: String) -> Option<String> {
        flashrail_core::quicklinks::commands::quicklink_scheme_to_allow(link)
    }

    fn emoji_tones(&self) -> Answer<Vec<ToneChoice>> {
        Box::pin(std::future::ready(Vec::new()))
    }

    fn find_place(&self, name: String) -> Answer<Result<Place, String>> {
        Box::pin(std::future::ready(Ok(Place {
            name,
            region: String::new(),
            latitude: 0.0,
            longitude: 0.0,
        })))
    }

    fn ai_known(&self) -> Vec<AiOffer> {
        flashrail_core::commands::ai::ai_known()
    }

    fn ai_hello(&self) -> Answer<Result<HelloHere, String>> {
        Box::pin(std::future::ready(Ok(HelloHere {
            ready: true,
            why: None,
        })))
    }

    fn ai_models(&self, _provider: Provider) -> Answer<Result<Vec<AiModel>, String>> {
        Box::pin(std::future::ready(Ok(Vec::new())))
    }

    fn ai_usage(&self) -> Answer<Vec<Usage>> {
        Box::pin(std::future::ready(Vec::new()))
    }

    fn ai_usage_reset(&self, provider: String) -> Answer<Vec<Usage>> {
        self.with_state(|s| s.calls.push(SettingsCall::AiUsageReset(provider)));
        Box::pin(std::future::ready(Vec::new()))
    }

    fn ai_add_key(&self, text: String, service: Option<Service>) -> Answer<KeyCheck> {
        self.with_state(|s| s.calls.push(SettingsCall::AiAddKey(text, service)));
        self.next_check()
    }

    fn ai_add_keys(&self, text: String) -> Answer<Vec<KeyCheck>> {
        let found = flashrail_core::ai::catalog::recognize::screen(&text)
            .map(|screened| screened.keys.len())
            .unwrap_or_default();
        let checks = self.with_state(|s| {
            s.calls.push(SettingsCall::AiAddKeys(text));
            (0..found)
                .map(|_| s.ai_checks.pop_front().unwrap_or_default())
                .collect()
        });
        Box::pin(std::future::ready(checks))
    }

    fn ai_add_key_unchecked(&self, text: String, service: Option<Service>) -> Answer<KeyCheck> {
        self.with_state(|s| s.calls.push(SettingsCall::AiAddKeyUnchecked(text, service)));
        self.next_check()
    }

    fn ai_add_custom(
        &self,
        name: String,
        address: String,
        key: Option<String>,
    ) -> Answer<KeyCheck> {
        self.with_state(|s| s.calls.push(SettingsCall::AiAddCustom(name, address, key)));
        self.next_check()
    }

    fn ai_add_local(&self, service: Service) -> Answer<KeyCheck> {
        self.with_state(|s| s.calls.push(SettingsCall::AiAddLocal(service)));
        self.next_check()
    }

    fn ai_cancel_key_check(&self) {
        self.with_state(|s| s.calls.push(SettingsCall::AiCancelKeyCheck));
    }

    fn ai_remove_key(&self, id: String) -> Answer<Result<String, String>> {
        let said = self.with_state(|s| {
            s.ai_cards.retain(|card| card.provider_id != id);
            s.calls.push(SettingsCall::AiRemoveKey(id));
            s.ai_removed.clone()
        });
        Box::pin(std::future::ready(Ok(said)))
    }

    fn ai_rename_key(&self, id: String, name: String) -> Answer<Result<String, String>> {
        let said = self.with_state(|s| {
            s.calls.push(SettingsCall::AiRenameKey(id, name.clone()));
            s.ai_rename
                .clone()
                .unwrap_or_else(|| Ok(flashrail_core::ai::catalog::words::named(&name)))
        });
        Box::pin(std::future::ready(said))
    }

    fn ai_replace_key(&self, new_id: String, old_id: String) -> Answer<Result<String, String>> {
        let said = self.with_state(|s| {
            s.calls.push(SettingsCall::AiReplaceKey(new_id, old_id));
            s.ai_replace.clone().unwrap_or_else(|| Ok(String::new()))
        });
        Box::pin(std::future::ready(said))
    }

    fn ai_set_default(&self, id: String, model: String) -> Answer<Result<String, String>> {
        let said = self.with_state(|s| {
            s.calls.push(SettingsCall::AiSetDefault(id, model.clone()));
            s.ai_default
                .clone()
                .unwrap_or_else(|| Ok(flashrail_core::ai::catalog::words::new_chats_now_use(&model)))
        });
        Box::pin(std::future::ready(said))
    }

    fn ai_set_effort(
        &self,
        conversation: Option<String>,
        effort: Option<Effort>,
    ) -> Answer<Result<Vec<AiSummary>, String>> {
        self.with_state(|s| {
            s.calls
                .push(SettingsCall::AiSetEffort(conversation, effort));
            let default_id = if !s.prefs.ai.provider.is_empty() {
                Some(s.prefs.ai.provider.clone())
            } else if s.prefs.ai.providers.len() == 1 {
                s.prefs.ai.providers.first().map(|p| p.id.clone())
            } else {
                None
            };
            if let Some(id) = default_id {
                if let Some(provider) = s.prefs.ai.providers.iter_mut().find(|p| p.id == id) {
                    provider.effort = effort;
                }
                if let Some(card) = s.ai_cards.iter_mut().find(|c| c.provider_id == id) {
                    if let Some(band) = card.effort.as_mut() {
                        band.shown = effort
                            .filter(|level| band.levels.iter().any(|l| l.effort == *level))
                            .or(band.usual);
                    }
                }
            }
        });
        Box::pin(std::future::ready(Ok(Vec::new())))
    }

    fn ai_set_instructions(&self, text: String) -> Answer<Result<String, String>> {
        let res = self.with_state(|s| {
            s.calls.push(SettingsCall::AiSetInstructions(text.clone()));
            if let Some(screened) = flashrail_core::ai::catalog::recognize::screen(&text) {
                return Err(screened.words);
            }
            let kept: String = text
                .chars()
                .take(flashrail_core::commands::ai::INSTRUCTIONS_MOST)
                .collect();
            s.prefs.ai.instructions = kept.clone();
            Ok(kept)
        });
        Box::pin(std::future::ready(res))
    }

    fn ai_set_plan(&self, id: String, plan: PlanChoice) -> Answer<()> {
        self.with_state(|s| s.calls.push(SettingsCall::AiSetPlan(id, plan)));
        Box::pin(std::future::ready(()))
    }

    fn ai_set_address(&self, id: String, url: String) -> Answer<Result<(), String>> {
        self.with_state(|s| s.calls.push(SettingsCall::AiSetAddress(id, url)));
        Box::pin(std::future::ready(Ok(())))
    }

    fn ai_set_model_id(&self, id: String, model: String) -> Answer<Result<(), String>> {
        self.with_state(|s| s.calls.push(SettingsCall::AiSetModelId(id, model)));
        Box::pin(std::future::ready(Ok(())))
    }

    fn ai_check_again(&self, id: String) -> Answer<KeyCard> {
        let card = self.with_state(|s| {
            s.calls.push(SettingsCall::AiCheckAgain(id.clone()));
            s.ai_cards.iter().find(|card| card.provider_id == id).cloned()
        });
        Box::pin(std::future::ready(card.unwrap_or_else(|| stopped_card(id))))
    }

    fn ai_keys(&self) -> Answer<Vec<KeyCard>> {
        let cards = self.with_state(|s| {
            s.calls.push(SettingsCall::AiKeys);
            s.ai_cards.clone()
        });
        Box::pin(std::future::ready(cards))
    }

    fn ai_spending(&self) -> Answer<Spending> {
        let spending = self.with_state(|s| {
            s.calls.push(SettingsCall::AiSpending);
            s.ai_spending.clone()
        });
        Box::pin(std::future::ready(spending))
    }

    fn ai_surface_opened(&self, surface: AiSurface) {
        self.with_state(|s| s.calls.push(SettingsCall::AiSurfaceOpened(surface)));
    }

    fn open_url(&self, url: String) -> Answer<Result<(), String>> {
        self.with_state(|s| s.calls.push(SettingsCall::OpenUrl(url)));
        Box::pin(std::future::ready(Ok(())))
    }

    fn welcome(&self) -> Answer<Option<flashrail_core::welcome::Welcome>> {
        let said = self.with_state(|s| {
            let chord = s.prefs.hotkey.open_chords().next().unwrap_or_default();
            flashrail_core::welcome::greeting(&flashrail_core::welcome::Facts {
                windows_key: s.prefs.hotkey.windows_key(),
                summon: chord,
                summon_taken: s.conflicts.iter().any(|taken| taken == chord),
                tray: s.prefs.general.show_in_tray,
            })
        });
        Box::pin(std::future::ready(Some(said)))
    }

    fn open_launcher(&self, command: Option<String>) {
        self.with_state(|s| s.calls.push(SettingsCall::OpenLauncher(command)));
    }

    fn open_ask(&self) -> Answer<Result<(), String>> {
        Box::pin(std::future::ready(Ok(())))
    }

    fn can_open_ask(&self) -> bool {
        true
    }

    fn list_audio_input_devices(&self) -> Answer<Result<Vec<AudioInputDevice>, String>> {
        let devices = self.with_state(|s| s.devices.clone());
        Box::pin(std::future::ready(Ok(devices)))
    }

    fn list_whisper_models(&self) -> Answer<Vec<WhisperModel>> {
        let models = self.with_state(|s| s.whisper_models.clone());
        Box::pin(std::future::ready(models))
    }

    fn get_local_dictation_status(&self) -> Answer<LocalSetupStatus> {
        let status = self.with_state(|s| s.local_dictation.clone());
        Box::pin(std::future::ready(status))
    }

    fn install_local_dictation(&self, model_id: String) -> Answer<Result<(), String>> {
        let gate = self.with_state(|s| {
            s.calls.push(SettingsCall::InstallLocalDictation(model_id));
            s.install_gate.take()
        });
        match gate {
            Some(rx) => Box::pin(async move { rx.recv().await.unwrap_or(Ok(())) }),
            None => Box::pin(std::future::ready(Ok(()))),
        }
    }

    fn stop_local_dictation_install(&self) -> Answer<bool> {
        self.with_state(|s| s.calls.push(SettingsCall::StopLocalDictationInstall));
        Box::pin(std::future::ready(true))
    }

    fn check_whisper_engine(&self, _force: bool) -> Answer<EngineStanding> {
        let standing = self.with_state(|s| s.engine_standing.clone());
        Box::pin(std::future::ready(standing))
    }

    fn update_whisper_engine(&self, _retry: bool) -> Answer<Result<(), String>> {
        Box::pin(std::future::ready(Ok(())))
    }

    fn remove_whisper_model(&self, _model_id: String) -> Answer<Result<bool, String>> {
        Box::pin(std::future::ready(Ok(true)))
    }

    fn stop_whisper_server(&self) -> Answer<()> {
        Box::pin(std::future::ready(()))
    }

    fn unload_local_dictation(&self) -> Answer<()> {
        self.with_state(|s| {
            s.calls.push(SettingsCall::UnloadLocalDictation);
            s.local_dictation.loaded = false;
        });
        Box::pin(std::future::ready(()))
    }

    fn dictation_hook_state(&self) -> Answer<HookState> {
        let state = self.with_state(|s| s.hook_state.clone());
        Box::pin(std::future::ready(state))
    }

    fn reset_dictation_hook(&self) -> Answer<()> {
        Box::pin(std::future::ready(()))
    }

    fn dictation_history(&self) -> Answer<Vec<DictationEntry>> {
        let history = self.with_state(|s| s.dictation_history.clone());
        Box::pin(std::future::ready(history))
    }

    fn dictation_stats(&self, _range: HistoryRange) -> Answer<DictationStats> {
        let stats = self.with_state(|s| s.dictation_stats.clone());
        Box::pin(std::future::ready(stats))
    }

    fn forget_transcription(&self, at: i64) -> Answer<Result<bool, String>> {
        let removed = self.with_state(|s| {
            let before = s.dictation_history.len();
            s.dictation_history.retain(|e| e.at != at);
            s.dictation_history.len() != before
        });
        Box::pin(std::future::ready(Ok(removed)))
    }

    fn clear_dictation_history(&self) -> Answer<Result<usize, String>> {
        let count = self.with_state(|s| {
            let n = s.dictation_history.len();
            s.dictation_history.clear();
            n
        });
        Box::pin(std::future::ready(Ok(count)))
    }

    fn piper_voices(&self) -> Answer<Vec<VoiceStatus>> {
        let voices = self.with_state(|s| s.piper_voices.clone());
        Box::pin(std::future::ready(voices))
    }

    fn install_piper_voice(&self, _voice: String) -> Answer<Result<(), String>> {
        Box::pin(std::future::ready(Ok(())))
    }

    fn remove_piper_voice(&self, _voice: String) -> Answer<Result<bool, String>> {
        Box::pin(std::future::ready(Ok(true)))
    }

    fn speak_sample(&self, _text: String) -> Answer<Result<(), String>> {
        Box::pin(std::future::ready(Ok(())))
    }

    fn speak_piper_sample(&self, _voice: String, _text: String) -> Answer<Result<(), String>> {
        Box::pin(std::future::ready(Ok(())))
    }

    fn installed_extensions(&self) -> Answer<Result<Vec<Installed>, String>> {
        let items = self.with_state(|s| s.installed_extensions.clone());
        Box::pin(std::future::ready(Ok(items)))
    }

    fn installed_widgets(&self) -> Answer<Vec<flashrail_core::widgets::installed::WidgetRecord>> {
        let items = self.with_state(|s| s.installed_widgets.clone());
        Box::pin(std::future::ready(items))
    }

    fn world_clock_readings(&self) -> Answer<Result<Vec<(String, Option<ZoneReading>)>, String>> {
        let read = self.with_state(|s| {
            let known = s.zones.clone();
            s.prefs
                .widgets
                .clocks
                .iter()
                .map(|city| {
                    let there = known.iter().find(|zone| zone.city == *city).cloned();
                    (city.clone(), there)
                })
                .collect()
        });
        Box::pin(std::future::ready(Ok(read)))
    }

    fn weather_now(&self) -> Answer<Result<Weather, String>> {
        let read = self.with_state(|s| {
            s.calls.push(SettingsCall::WeatherNow);
            s.weather
                .clone()
                .map(|weather| Weather {
                    place: s.prefs.widgets.place.name.clone(),
                    ..weather
                })
                .ok_or_else(|| "could not reach the forecast".to_string())
        });
        Box::pin(std::future::ready(read))
    }

    fn media_now(&self) -> Answer<crate::ui::media::Read> {
        let read = self.with_state(|s| {
            s.calls.push(SettingsCall::MediaNow);
            s.playing.clone()
        });
        Box::pin(std::future::ready(Ok(read)))
    }

    fn saved_cards(&self, ids: Vec<String>) -> Answer<Vec<(String, SavedCard)>> {
        let kept = self.with_state(|s| {
            s.saved_cards
                .iter()
                .filter(|(id, _)| ids.contains(id))
                .cloned()
                .collect()
        });
        Box::pin(std::future::ready(kept))
    }

    fn card_picture(&self, _: String) -> Answer<Option<(Vec<u8>, String)>> {
        Box::pin(std::future::ready(None))
    }

    fn own_picture(&self, path: String) -> Answer<Option<(Vec<u8>, String)>> {
        let kept = self.with_state(|s| s.pictures.get(&path).cloned());
        Box::pin(std::future::ready(kept.map(|png| (png, "png".to_string()))))
    }

    fn store_pins(&self) -> Answer<Result<Vec<Pinned>, String>> {
        let pins = self.with_state(|s| s.store_pins.clone());
        Box::pin(std::future::ready(Ok(pins)))
    }

    fn store_uninstall(&self, extension: String) -> Answer<Result<String, String>> {
        self.with_state(|s| s.installed_extensions.retain(|e| e.extension != extension));
        Box::pin(std::future::ready(Ok(format!("Removed {extension}"))))
    }

    fn extension_resources(&self) -> Answer<Result<Vec<ExtensionCost>, String>> {
        let costs = self.with_state(|s| s.extension_costs.clone());
        Box::pin(std::future::ready(Ok(costs)))
    }

    fn extension_grants(&self) -> Answer<Vec<GrantedTo>> {
        let grants = self.with_state(|s| s.extension_grants.clone());
        Box::pin(std::future::ready(grants))
    }

    fn grant_extension_permission(
        &self,
        _extension: String,
        _capability: Capability,
    ) -> Answer<Result<(), String>> {
        Box::pin(std::future::ready(Ok(())))
    }

    fn revoke_extension_grant(&self, _extension: String, _capability: Capability) -> Answer<()> {
        Box::pin(std::future::ready(()))
    }

    fn extension_preferences(
        &self,
        _extension: String,
    ) -> Answer<Result<Vec<ExtensionPreference>, String>> {
        Box::pin(std::future::ready(Ok(Vec::new())))
    }

    fn set_extension_preference(
        &self,
        _extension: String,
        _command: String,
        _name: String,
        _value: serde_json::Value,
    ) -> Answer<Result<(), String>> {
        Box::pin(std::future::ready(Ok(())))
    }

    fn extension_updates(&self) -> Answer<Result<ExtensionUpdatesStanding, String>> {
        let standing = self.with_state(|s| s.extension_updates.clone());
        Box::pin(std::future::ready(Ok(standing)))
    }

    fn check_extension_updates(&self, _force: bool) -> Answer<()> {
        Box::pin(std::future::ready(()))
    }

    fn apply_extension_updates(&self, _extension: Option<String>) -> Answer<Result<(), String>> {
        Box::pin(std::future::ready(Ok(())))
    }

    fn mcp_tools(
        &self,
        _name: String,
        _command: String,
        _args: Vec<String>,
    ) -> Answer<Result<Vec<McpTool>, String>> {
        Box::pin(std::future::ready(Ok(Vec::new())))
    }

    fn automations(&self) -> Answer<Result<Vec<AutomationRow>, String>> {
        let rows = self.with_state(|s| s.automations.clone());
        Box::pin(std::future::ready(Ok(rows)))
    }

    fn schedulable(&self) -> Answer<Vec<AutomationOffer>> {
        let offers = self.with_state(|s| s.schedulable.clone());
        Box::pin(std::future::ready(offers))
    }

    fn schedule(&self, _trigger: Trigger) -> Answer<Result<String, String>> {
        Box::pin(std::future::ready(Ok("Scheduled".to_string())))
    }

    fn unschedule(&self, name: String) -> Answer<Result<(), String>> {
        self.with_state(|s| s.automations.retain(|r| r.name != name));
        Box::pin(std::future::ready(Ok(())))
    }

    fn diagnostics(&self) -> Answer<Result<Diagnostics, String>> {
        let diag = self.with_state(|s| s.diagnostics.clone());
        Box::pin(std::future::ready(Ok(diag)))
    }

    fn timings(&self) -> Answer<TimingReport> {
        let report = self.with_state(|s| s.timings.clone());
        Box::pin(std::future::ready(report))
    }

    fn rebuild_index(&self) -> Answer<()> {
        self.with_state(|s| s.calls.push(SettingsCall::RebuildIndex));
        Box::pin(std::future::ready(()))
    }

    fn clear_usage_history(&self) -> Answer<Result<(), String>> {
        self.with_state(|s| s.calls.push(SettingsCall::ClearUsageHistory));
        Box::pin(std::future::ready(Ok(())))
    }

    fn open_data_folder(&self) -> Answer<Result<(), String>> {
        self.with_state(|s| s.calls.push(SettingsCall::OpenDataFolder));
        Box::pin(std::future::ready(Ok(())))
    }

    fn open_log(&self) -> Answer<Result<(), String>> {
        self.with_state(|s| s.calls.push(SettingsCall::OpenLog));
        Box::pin(std::future::ready(Ok(())))
    }

    fn export_diagnostics(&self) -> Answer<Result<String, String>> {
        self.with_state(|s| s.calls.push(SettingsCall::ExportDiagnostics));
        Box::pin(std::future::ready(Ok(
            r"C:\Users\test\flashrail-diagnostics.txt".to_string(),
        )))
    }

    fn activity(&self) -> Answer<Vec<flashrail_core::activity::Done>> {
        Box::pin(std::future::ready(Vec::new()))
    }

    fn undo_activity(&self, _id: u64) -> Answer<Result<String, String>> {
        Box::pin(std::future::ready(Ok("Undone".to_string())))
    }

    fn clear_activity(&self) -> Answer<()> {
        Box::pin(std::future::ready(()))
    }

    fn update_state(&self) -> Answer<UpdateState> {
        let state = self.with_state(|s| s.update_state.clone());
        Box::pin(std::future::ready(state))
    }

    fn check_for_update(&self, force: bool) -> Answer<()> {
        self.with_state(|s| s.calls.push(SettingsCall::CheckForUpdate(force)));
        Box::pin(std::future::ready(()))
    }

    fn install_update(&self) -> Answer<Result<(), String>> {
        self.with_state(|s| s.calls.push(SettingsCall::InstallUpdate));
        Box::pin(std::future::ready(Ok(())))
    }

    fn restart_for_update(&self) -> Answer<Result<(), String>> {
        self.with_state(|s| s.calls.push(SettingsCall::RestartForUpdate));
        Box::pin(std::future::ready(Ok(())))
    }

    fn list_record_mics(&self) -> Answer<Result<MicList, String>> {
        let gate = self.with_state(|s| s.record_mics_gate.take());
        let state = self.state.clone();
        if let Some(rx) = gate {
            return Box::pin(async move {
                let _ = rx.recv().await;
                let mut guard = state.lock().unwrap_or_else(|p| p.into_inner());
                guard.calls.push(SettingsCall::ListRecordMics);
                Ok(guard.record_mics.clone())
            });
        }
        let mics = self.with_state(|s| {
            s.calls.push(SettingsCall::ListRecordMics);
            s.record_mics.clone()
        });
        Box::pin(std::future::ready(Ok(mics)))
    }

    fn probe_record_encoder(&self, retry: bool) -> Answer<ProbeResult> {
        let res = self.with_state(|s| {
            s.calls.push(SettingsCall::ProbeRecordEncoder(retry));
            s.record_probe.clone()
        });
        Box::pin(std::future::ready(res))
    }

    fn screenshot_folders(&self) -> Answer<(String, String)> {
        let pair = self.with_state(|s| {
            (
                s.screenshot_default_folder.clone(),
                s.recordings_default_folder.clone(),
            )
        });
        Box::pin(std::future::ready(pair))
    }

    fn is_recording_active(&self) -> Answer<bool> {
        let active = self.with_state(|s| s.recording_active);
        Box::pin(std::future::ready(active))
    }

    fn print_screen_status(&self) -> Answer<PrintScreenStatus> {
        let status = self.with_state(|s| {
            s.calls.push(SettingsCall::PrintScreenStatus);
            s.print_screen_status.clone()
        });
        Box::pin(std::future::ready(status))
    }

    fn open_print_screen_settings(&self, uri: String) -> Answer<Result<(), String>> {
        let res = self.with_state(|s| {
            s.calls.push(SettingsCall::OpenPrintScreenSettings(uri));
            match s.open_print_screen_error.clone() {
                Some(err) => Err(err),
                None => Ok(()),
            }
        });
        Box::pin(std::future::ready(res))
    }

    fn retry_hotkey_conflicts(&self) -> Answer<Vec<String>> {
        let conflicts = self.with_state(|s| {
            s.calls.push(SettingsCall::RetryHotkeyConflicts);
            s.conflicts.clone()
        });
        Box::pin(std::future::ready(conflicts))
    }

    fn begin_hotkey_capture(&self, hwnd: isize) -> Option<(u64, KeyCaptureRx)> {
        if hwnd == 0 {
            return None;
        }
        let (tx, rx) = key_capture_channel();
        let session = self.with_state(|s| {
            s.calls.push(SettingsCall::BeginHotkeyCapture(hwnd));
            s.hook_capture_seq += 1;
            let id = s.hook_capture_seq;
            s.hook_capture_active = Some(id);
            s.hook_capture_tx = Some(tx);
            id
        });
        Some((session, rx))
    }

    fn end_hotkey_capture(&self, session: u64) {
        self.with_state(|s| {
            s.calls.push(SettingsCall::EndHotkeyCapture(session));
            if s.hook_capture_active == Some(session) {
                s.hook_capture_active = None;
                s.hook_capture_tx = None;
            }
        });
    }
}
