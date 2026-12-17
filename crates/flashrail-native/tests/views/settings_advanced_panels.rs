//! Headless GPUI tests for Slice W9.4 Power & System Panels:
//! AI, Dictation, Text to Speech, Extensions, Scripts, MCP Servers,
//! Automations, Advanced, and About.

use std::sync::Arc;

use flashrail_core::ai::provider::{Provider, Wire};
use flashrail_core::commands::automation::{Offer as AutomationOffer, Row as AutomationRow};
use flashrail_core::commands::diagnostics::Diagnostics;
use flashrail_core::commands::store::{Installed, InstalledCommand, PermissionState};
use flashrail_core::commands::system::{VoiceDownloading, VoiceStatus};
use flashrail_core::dictation::assets::{Engine as DictationEngine, WhisperModel};
use flashrail_core::dictation::history::{Entry as DictationEntry, Stats as DictationStats};
use flashrail_core::dictation::models::{AudioInputDevice, SetupProgress, KEEP_WARM_STOPS};
use flashrail_core::preferences::{Appearance, McpAction, McpServer};
use flashrail_core::presenter::Look;
use flashrail_core::update::Progress as UpdateProgress;
use flashrail_native::ui::launcher::gpui_key_input;
use flashrail_native::ui::settings::brain::{FakeSettingsBrain, SettingsCall};
use flashrail_native::ui::settings::panels;
use flashrail_native::ui::settings::search::{PanelId, RowAnchor};
use flashrail_native::ui::settings::{intercept_settings_keys, SettingsView};
use flashrail_native::ui::theme::{self, Loaded};
use gpui::{px, size, Entity, Modifiers, TestAppContext, VisualTestContext};

struct AdvancedHarness<'a> {
    view: Entity<SettingsView>,
    cx: &'a mut VisualTestContext,
    #[allow(dead_code)]
    brain: Arc<FakeSettingsBrain>,
}

fn open_advanced_harness(
    cx: &mut TestAppContext,
    brain: Arc<FakeSettingsBrain>,
) -> AdvancedHarness<'_> {
    let look = Look::of(&Appearance::default());
    cx.update(|cx| {
        gpui_kit::init(cx);
        theme::apply(look, Loaded::default(), cx);
    });
    let face = theme::typeface(look.font, Loaded::default());
    let view_brain = brain.clone();
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut view = SettingsView::new(view_brain, look, face, true, window, cx);
        view.read_keys_with(gpui_key_input);
        view
    });
    cx.update(|_, cx| {
        intercept_settings_keys(&view, |_| true, cx);
    });
    cx.simulate_resize(size(px(1240.0), px(840.0)));
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.run_until_parked();
    AdvancedHarness { view, cx, brain }
}

fn rich_w94_brain() -> Arc<FakeSettingsBrain> {
    let brain = Arc::new(FakeSettingsBrain::new());
    brain.with_state(|s| {
        s.prefs.ai.provider = "openai".to_string();
        s.prefs.ai.providers = vec![Provider {
            id: "openai".to_string(),
            name: "OpenAI".to_string(),
            wire: Wire::OpenAi,
            base_url: "https://api.openai.com/v1".to_string(),
            api_key: "sk-test-1234".to_string(),
            model: "gpt-5.2".to_string(),
            effort: None,
        }];
        s.prefs.mcp.servers = vec![McpServer {
            name: "filesystem".to_string(),
            command: "npx".to_string(),
            args: vec![
                "-y".to_string(),
                "@modelcontextprotocol/server-filesystem".to_string(),
            ],
            actions: vec![McpAction {
                tool: "read_file".to_string(),
                title: "Read with MCP".to_string(),
                acts_on: vec!["file".to_string()],
                argument: "path".to_string(),
            }],
        }];
        s.devices = vec![
            AudioInputDevice {
                id: "mic-1".to_string(),
                name: "USB Studio Mic".to_string(),
                is_default: true,
            },
            AudioInputDevice {
                id: "mic-2".to_string(),
                name: "Bluetooth Headset".to_string(),
                is_default: false,
            },
        ];
        s.whisper_models = vec![WhisperModel {
            id: "small.en".to_string(),
            label: "Small".to_string(),
            size_bytes: 487_614_201,
            installed: true,
            engine: DictationEngine::Whisper,
        }];
        s.dictation_history = vec![DictationEntry {
            at: 1_700_000_000,
            text: "Hello from FlashRail native settings".to_string(),
            words: 5,
            spoken_ms: 2_100,
            transcribe_ms: 350,
            provider: "local".to_string(),
            model: "small.en".to_string(),
            app: Some("Code.exe".to_string()),
        }];
        s.dictation_stats = DictationStats {
            dictations: 12,
            total_words: 940,
            spoken_seconds: 320,
            words_per_minute: 176,
            seconds_saved: 1_090,
        };
        s.piper_voices = vec![VoiceStatus {
            id: "en_US-amy-medium".to_string(),
            label: "Amy".to_string(),
            locale: "English (US)".to_string(),
            note: "Warm and even.".to_string(),
            installed: true,
            bytes: 63_201_294,
        }];
        s.installed_extensions = vec![Installed {
            extension: "github".to_string(),
            title: "GitHub".to_string(),
            icon: None,
            commands: vec![InstalledCommand {
                id: "github.search".to_string(),
                title: "Search Repositories".to_string(),
                subtitle: "GitHub".to_string(),
                mode: "view".to_string(),
                runnable: true,
            }],
            source: "store".to_string(),
            revision: "abc1234".to_string(),
            path: String::new(),
            installed_at: 1_700_000_000,
            permissions: vec![PermissionState {
                capability: flashrail_core::action::Capability::Network,
                plainly: "Reach the network",
                granted: true,
            }],
        }];
        s.automations = vec![AutomationRow {
            name: "Morning notes".to_string(),
            enabled: true,
            next: Some("Tomorrow 09:00".to_string()),
            title: Some("Open URL".to_string()),
            target: Some("https://example.com".to_string()),
            suspect: None,
        }];
        s.schedulable = vec![AutomationOffer {
            id: "flashrail.openUrl".to_string(),
            title: "Open URL".to_string(),
        }];
        s.diagnostics = Diagnostics {
            version: "0.5.0".to_string(),
            data_dir: r"C:\Users\test\AppData\Roaming\Flashrail".to_string(),
            file_index_entries: 42_000,
            file_index_ready: true,
            indexed_commands: 128,
            launched_entries: 42,
            node_installed: true,
            ..Diagnostics::default()
        };
    });
    brain
}

#[gpui::test]
fn w94_all_nine_power_and_system_panels_render_cleanly_at_wide_and_narrow_widths(
    cx: &mut TestAppContext,
) {
    let harness = open_advanced_harness(cx, rich_w94_brain());

    let w94_panels = [
        PanelId::Ai,
        PanelId::Dictation,
        PanelId::Tts,
        PanelId::Extensions,
        PanelId::Scripts,
        PanelId::Mcp,
        PanelId::Automations,
        PanelId::Advanced,
        PanelId::About,
    ];

    for width in [1240.0f32, 640.0f32] {
        harness.cx.simulate_resize(size(px(width), px(840.0)));
        for panel in w94_panels {
            harness.cx.update(|window, cx| {
                harness
                    .view
                    .update(cx, |view, cx| view.select_panel(panel, None, window, cx));
            });
            harness.cx.run_until_parked();
            harness.cx.update(|window, cx| window.draw(cx).clear(cx));
            harness.cx.run_until_parked();
            assert_eq!(
                harness
                    .view
                    .read_with(harness.cx, |view, _| view.active_panel()),
                panel
            );
        }
    }
}

#[gpui::test]
fn w94_dictation_deep_link_history_scrolls_to_transcripts_anchor(cx: &mut TestAppContext) {
    let harness = open_advanced_harness(cx, rich_w94_brain());

    harness.cx.update(|window, cx| {
        harness.view.update(cx, |view, cx| {
            view.navigate_deep_link("history", window, cx)
        });
    });
    harness.cx.run_until_parked();
    harness.cx.update(|window, cx| window.draw(cx).clear(cx));
    harness.cx.update(|window, cx| {
        window.simulate_next_frame(cx);
    });
    harness.cx.update(|window, cx| window.draw(cx).clear(cx));
    harness.cx.run_until_parked();

    let (panel, hi, scroll_y) = harness.view.read_with(harness.cx, |view, _| {
        (
            view.active_panel(),
            view.highlighted_anchor(),
            view.scroll_offset_y(),
        )
    });
    assert_eq!(panel, PanelId::Dictation);
    assert_eq!(hi, Some(RowAnchor::DictationTranscripts));
    assert!(
        scroll_y < 0.0,
        "deep-linking \"history\" should scroll down to DictationTranscripts, got scroll_y={scroll_y}"
    );
}

#[gpui::test]
fn dictation_more_engines_hides_cloud_and_whisper_until_asked_or_in_use(cx: &mut TestAppContext) {
    fn show(harness: &mut AdvancedHarness<'_>, anchor: Option<RowAnchor>) -> bool {
        harness.cx.update(|window, cx| {
            harness.view.update(cx, |view, cx| {
                view.select_panel(PanelId::Dictation, anchor, window, cx)
            });
        });
        harness.cx.update(|window, cx| window.draw(cx).clear(cx));
        harness
            .view
            .read_with(harness.cx, |view, _| view.dictation_more_engines_open())
    }

    {
        let mut local = open_advanced_harness(cx, rich_w94_brain());
        assert!(
            !show(&mut local, None),
            "local dictation starts with More engines closed"
        );
        assert!(
            show(&mut local, Some(RowAnchor::DictationBackend)),
            "a search landing on Backend opens the disclosure it lives in"
        );
    }

    let brain = rich_w94_brain();
    brain.with_state(|s| s.prefs.dictation.provider_id = "groq".to_string());
    let mut cloud = open_advanced_harness(cx, brain);
    assert!(
        show(&mut cloud, None),
        "a cloud backend in use is never tucked away"
    );
}

#[gpui::test]
fn installing_a_model_draws_on_its_card_and_ends_cleanly_every_way(cx: &mut TestAppContext) {
    const MB: u64 = 1024 * 1024;
    let brain = rich_w94_brain();
    brain.with_state(|s| {
        s.prefs.dictation.provider_id = "local".to_string();
        s.whisper_models.push(WhisperModel {
            id: "parakeet-v3".to_string(),
            label: "Parakeet v3".to_string(),
            size_bytes: 640 * MB,
            installed: false,
            engine: DictationEngine::Parakeet,
        });
    });
    fn install(harness: &mut AdvancedHarness<'_>) {
        harness.cx.update(|_, cx| {
            harness.view.update(cx, |view, cx| {
                panels::dictation::start_install(view, "parakeet-v3".to_string(), cx)
            })
        });
        harness.cx.update(|window, cx| window.draw(cx).clear(cx));
    }
    fn step(harness: &mut AdvancedHarness<'_>, stage: SetupProgress) {
        harness.cx.update(|_, cx| {
            harness
                .view
                .update(cx, |view, cx| view.apply_dictation_setup(stage, cx))
        });
        harness.cx.update(|window, cx| window.draw(cx).clear(cx));
    }
    fn fraction(harness: &mut AdvancedHarness<'_>) -> Option<f32> {
        harness
            .view
            .read_with(harness.cx, |view, _| view.dictation_install().map(|run| run.fraction()))
    }
    fn error(harness: &mut AdvancedHarness<'_>) -> Option<String> {
        harness
            .view
            .read_with(harness.cx, |view, _| view.dictation_error().map(|e| e.to_string()))
    }
    fn setup_bar(harness: &mut AdvancedHarness<'_>) -> bool {
        harness
            .view
            .read_with(harness.cx, |view, _| view.dictation_setup().is_some())
    }
    let gate = |brain: &FakeSettingsBrain| {
        let (tx, rx) = async_channel::bounded::<Result<(), String>>(1);
        brain.with_state(|s| s.install_gate = Some(rx));
        tx
    };
    let model = |done: u64| SetupProgress::Model {
        bytes_downloaded: done * MB,
        total_bytes: 640 * MB,
    };

    let mut harness = open_advanced_harness(cx, brain.clone());
    harness.cx.update(|window, cx| {
        harness.view.update(cx, |view, cx| {
            view.select_panel(PanelId::Dictation, None, window, cx)
        });
    });
    harness.cx.run_until_parked();

    let stopped = gate(&brain);
    install(&mut harness);
    assert_eq!(
        fraction(&mut harness),
        Some(0.0),
        "the card shows the run from the click"
    );
    step(&mut harness, model(320));
    let halfway = fraction(&mut harness).expect("still running");
    assert!(halfway > 0.0);
    step(&mut harness, model(100));
    assert_eq!(
        fraction(&mut harness),
        Some(halfway),
        "the bar never goes back"
    );

    harness.cx.update(|_, cx| {
        harness
            .view
            .update(cx, panels::dictation::stop_install)
    });
    harness.cx.run_until_parked();
    assert!(brain.with_state(|s| s.calls.contains(&SettingsCall::StopLocalDictationInstall)));
    step(
        &mut harness,
        SetupProgress::Failed {
            error: "The download was stopped.".to_string(),
        },
    );
    stopped
        .try_send(Err("The download was stopped.".to_string()))
        .expect("the install is waiting");
    harness.cx.run_until_parked();
    assert_eq!(fraction(&mut harness), None);
    assert_eq!(
        error(&mut harness),
        None,
        "a stop the person asked for is not an error"
    );
    assert!(!setup_bar(&mut harness), "nothing finished stays on screen");

    let failed = gate(&brain);
    install(&mut harness);
    step(&mut harness, model(10));
    step(
        &mut harness,
        SetupProgress::Failed {
            error: "Transfer interrupted".to_string(),
        },
    );
    failed
        .try_send(Err("Transfer interrupted".to_string()))
        .expect("the install is waiting");
    harness.cx.run_until_parked();
    assert_eq!(fraction(&mut harness), None);
    assert_eq!(
        error(&mut harness).as_deref(),
        Some("Transfer interrupted"),
        "a real failure is said once, in the banner"
    );

    install(&mut harness);
    assert_eq!(error(&mut harness), None, "a fresh install clears the old error");
    step(&mut harness, SetupProgress::Ready);
    harness.cx.run_until_parked();
    assert_eq!(fraction(&mut harness), None, "the card ends as installed");
    assert!(!setup_bar(&mut harness));
    assert_eq!(
        brain.with_state(|s| s
            .calls
            .iter()
            .filter(|call| matches!(call, SettingsCall::InstallLocalDictation(id) if id == "parakeet-v3"))
            .count()),
        3
    );
}

#[gpui::test]
fn dictation_keep_warm_slider_renders_steps_and_hides_for_cloud(cx: &mut TestAppContext) {
    let brain = rich_w94_brain();
    brain.with_state(|s| {
        s.prefs.dictation.provider_id = "local".to_string();
        s.prefs.dictation.keep_warm_seconds = 30;
    });
    let harness = open_advanced_harness(cx, brain.clone());
    harness.cx.update(|window, cx| {
        harness.view.update(cx, |view, cx| {
            view.select_panel(PanelId::Dictation, None, window, cx)
        });
    });
    harness.cx.run_until_parked();
    harness.cx.update(|window, cx| window.draw(cx).clear(cx));

    assert!(
        harness.cx.debug_bounds("dictation-keep-warm-track").is_some(),
        "Keep model warm slider must render for local dictation"
    );

    let dec = harness
        .cx
        .debug_bounds("dictation-keep-warm-dec")
        .expect("dec button");
    harness.cx.simulate_click(dec.center(), Modifiers::none());
    harness.cx.run_until_parked();
    harness.cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(
        brain.with_state(|s| s.prefs.dictation.keep_warm_seconds),
        0,
        "stepping down from 30s sets keep_warm_seconds to Off (0)"
    );

    for &want in &KEEP_WARM_STOPS[1..] {
        let inc = harness
            .cx
            .debug_bounds("dictation-keep-warm-inc")
            .expect("inc button");
        harness.cx.simulate_click(inc.center(), Modifiers::none());
        harness.cx.run_until_parked();
        harness.cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(
            brain.with_state(|s| s.prefs.dictation.keep_warm_seconds),
            want,
            "stepping up should land on {want}s"
        );
    }

    harness.cx.update(|_, cx| {
        harness.view.update(cx, |view, cx| {
            view.update_prefs(|p| p.dictation.provider_id = "groq".to_string(), cx);
        });
    });
    harness.cx.run_until_parked();
    harness.cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        harness.cx.debug_bounds("dictation-keep-warm-track").is_none(),
        "Keep model warm slider must hide for cloud dictation backends"
    );
}

#[gpui::test]
fn w94_live_download_progress_and_about_update_transitions_and_validators(cx: &mut TestAppContext) {
    // Pure validation contracts
    assert!(panels::ai::validate_http_url("", "Address").is_none());
    assert!(panels::ai::validate_http_url("https://api.openai.com/v1", "Address").is_none());
    assert!(panels::ai::validate_http_url("ftp://bad.example", "Address").is_some());

    assert_eq!(panels::scripts::parse_timeout_seconds("60"), Ok(60));
    assert!(panels::scripts::parse_timeout_seconds("0").is_err());
    assert!(panels::scripts::parse_timeout_seconds("3601").is_err());
    assert!(panels::scripts::parse_timeout_seconds("abc").is_err());

    assert_eq!(
        panels::dictation::split_trigger_chord("Ctrl+Alt+D"),
        ("Control+Alt".to_string(), "D".to_string())
    );

    let harness = open_advanced_harness(cx, rich_w94_brain());

    // Live DictationSetup progress bar
    harness.cx.update(|window, cx| {
        harness.view.update(cx, |view, cx| {
            view.select_panel(PanelId::Dictation, None, window, cx);
            view.apply_dictation_setup(
                SetupProgress::Model {
                    bytes_downloaded: 240_000_000,
                    total_bytes: 480_000_000,
                },
                cx,
            );
        });
    });
    harness.cx.update(|window, cx| window.draw(cx).clear(cx));

    // Live Piper VoiceDownload progress bar
    harness.cx.update(|window, cx| {
        harness.view.update(cx, |view, cx| {
            view.select_panel(PanelId::Tts, None, window, cx);
            view.apply_voice_download(
                VoiceDownloading {
                    fraction: 0.65,
                    stage: "Downloading Amy...".to_string(),
                },
                cx,
            );
        });
    });
    harness.cx.update(|window, cx| window.draw(cx).clear(cx));

    // Live About update state machine transitions
    harness.cx.update(|window, cx| {
        harness.view.update(cx, |view, cx| {
            view.select_panel(PanelId::About, None, window, cx)
        });
    });
    for progress in [
        UpdateProgress::UpToDate,
        UpdateProgress::Available {
            version: "0.6.0".to_string(),
            notes: Some("Native GPUI Settings".to_string()),
        },
        UpdateProgress::Downloading {
            version: "0.6.0".to_string(),
            percent: Some(42),
        },
        UpdateProgress::Ready {
            version: "0.6.0".to_string(),
        },
        UpdateProgress::Failed {
            why: "Offline".to_string(),
        },
    ] {
        harness.cx.update(|_, cx| {
            harness
                .view
                .update(cx, |view, cx| view.apply_update_progress(progress, cx));
        });
        harness.cx.update(|window, cx| window.draw(cx).clear(cx));
    }
    harness.cx.run_until_parked();
}
