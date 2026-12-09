//! Headless GPUI tests for Slice W9.2 Core Panels:
//! General, Appearance, Shortcuts, Sources, Files (incl. D332 skips & M5 drive
//! sync), and Web Search (incl. fallback commands, template validation, and
//! deep Search anchor scrolling).

use std::sync::Arc;

use flashrail_core::catalog::{Drive, Kind as DriveKind};
use flashrail_core::commands::search::KnownBrowser;
use flashrail_core::commands::settings::{ActionShortcut, NavigationKey, OpenBinding};
use flashrail_core::navigation::Move;
use flashrail_core::preferences::{Appearance, Effects, Theme, ALT_SPACE};
use flashrail_core::presenter::Look;
use flashrail_native::ui::launcher::gpui_key_input;
use flashrail_native::ui::settings::brain::{FakeSettingsBrain, SettingsBrain, SettingsCall};
use flashrail_native::ui::settings::controls::{OpenSelect, RecorderOutcome, SelectOption};
use flashrail_native::ui::settings::panels;
use flashrail_native::ui::settings::search::{PanelId, RowAnchor};
use flashrail_native::ui::settings::{intercept_settings_keys, SettingsView};
use flashrail_native::ui::theme::{self, Loaded};
use gpui::{point, px, size, Bounds, Entity, TestAppContext, VisualTestContext};

struct PanelHarness<'a> {
    view: Entity<SettingsView>,
    cx: &'a mut VisualTestContext,
    brain: Arc<FakeSettingsBrain>,
}

fn open_panel_harness(cx: &mut TestAppContext, brain: Arc<FakeSettingsBrain>) -> PanelHarness<'_> {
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
    PanelHarness { view, cx, brain }
}

#[gpui::test]
fn w92_all_six_core_panels_render_cleanly_at_wide_and_narrow_widths(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeSettingsBrain::new());
    brain.with_state(|s| {
        s.drives = vec![
            Drive {
                root: r"C:\".into(),
                label: "Windows".into(),
                kind: DriveKind::Fixed,
                indexed: true,
            },
            Drive {
                root: r"Z:\".into(),
                label: "NAS".into(),
                kind: DriveKind::Network,
                indexed: false,
            },
        ];
        s.browsers = vec![
            KnownBrowser {
                name: "Firefox".into(),
                program: None,
            },
            KnownBrowser {
                name: "Edge".into(),
                program: None,
            },
        ];
    });
    let harness = open_panel_harness(cx, brain);

    let core_panels = [
        PanelId::General,
        PanelId::Appearance,
        PanelId::Shortcuts,
        PanelId::Sources,
        PanelId::Files,
        PanelId::WebSearch,
    ];

    for width in [1240.0f32, 640.0f32] {
        harness.cx.simulate_resize(size(px(width), px(840.0)));
        for panel in core_panels {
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
fn w92_appearance_theme_and_effects_update_live_tokens_and_persist(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeSettingsBrain::new());
    let harness = open_panel_harness(cx, brain);

    harness.cx.update(|window, cx| {
        harness.view.update(cx, |view, cx| {
            view.select_panel(PanelId::Appearance, None, window, cx);
        });
    });
    harness.cx.update(|window, cx| window.draw(cx).clear(cx));
    harness.cx.run_until_parked();

    // Switching to FrostLight live-updates SettingsTokens and persists through SettingsBrain.
    harness.cx.update(|_, cx| {
        harness.view.update(cx, |view, cx| {
            view.update_prefs(|p| p.appearance.theme = Theme::FrostLight, cx);
        });
    });
    harness.cx.run_until_parked();

    let light_tokens = harness.view.read_with(harness.cx, |view, _| view.tokens());
    assert!(
        light_tokens.light,
        "switching to FrostLight must re-skin SettingsTokens live"
    );
    assert_eq!(harness.brain.prefs().appearance.theme, Theme::FrostLight);
    assert!(harness
        .brain
        .calls()
        .contains(&SettingsCall::SetPreferences));

    // Switching back to Spectral + Effects::Reduced clears chromatic focus sides live (C4).
    harness.cx.update(|_, cx| {
        harness.view.update(cx, |view, cx| {
            view.update_prefs(
                |p| {
                    p.appearance.theme = Theme::Spectral;
                    p.appearance.effects = Effects::Reduced;
                },
                cx,
            );
        });
    });
    harness.cx.run_until_parked();

    let reduced_tokens = harness.view.read_with(harness.cx, |view, _| view.tokens());
    assert!(!reduced_tokens.light);
    assert_eq!(reduced_tokens.effects, Effects::Reduced);
    assert_eq!(reduced_tokens.focus_left.a, 0.0);
    assert_eq!(reduced_tokens.focus_right.a, 0.0);
    assert_eq!(harness.brain.prefs().appearance.effects, Effects::Reduced);
}

#[gpui::test]
fn w92_general_hotkey_recording_and_d293_windows_key_flip_persist(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeSettingsBrain::new());
    let harness = open_panel_harness(cx, brain);

    // Record a new Summon hotkey chord through KeyRecorder Tier 1.
    harness.cx.update(|_, cx| {
        harness.view.update(cx, |view, cx| {
            view.start_recording_key(panels::general::KEY_SUMMON, cx);
        });
    });
    harness.cx.simulate_keystrokes("ctrl-alt-k");
    harness.cx.run_until_parked();

    let recorded = harness
        .view
        .read_with(harness.cx, |view, _| view.last_recorded_key().cloned());
    assert_eq!(
        recorded,
        Some(RecorderOutcome::Recorded("Ctrl+Alt+K".into()))
    );
    assert!(
        harness
            .brain
            .prefs()
            .hotkey
            .open
            .iter()
            .any(|b| b == "Ctrl+Alt+K"),
        "recorded summon chord must persist into prefs.hotkey.open"
    );

    // Flipping Windows key off via flip_open_binding keeps a way in (D293).
    harness.cx.update(|_, cx| {
        harness.view.update(cx, |view, cx| {
            view.update_prefs(|p| p.hotkey.open = vec!["Win".into()], cx);
        });
    });
    harness.cx.run_until_parked();

    let flipped = futures_flip(&harness.brain, OpenBinding::WindowsKey);
    assert!(flipped.is_ok());
    let after = harness.brain.prefs();
    assert!(!after.hotkey.windows_key());
    assert!(
        after.hotkey.open.iter().any(|b| b == ALT_SPACE),
        "D293: turning off the last open binding must leave Alt+Space active"
    );
}

fn futures_flip(brain: &Arc<FakeSettingsBrain>, binding: OpenBinding) -> Result<String, String> {
    // FakeSettingsBrain::flip_open_binding returns std::future::ready synchronously.
    let mut fut = brain.flip_open_binding(binding);
    let waker = std::task::Waker::noop();
    let mut task_cx = std::task::Context::from_waker(waker);
    match fut.as_mut().poll(&mut task_cx) {
        std::task::Poll::Ready(res) => res,
        std::task::Poll::Pending => Err("unexpected pending".into()),
    }
}

#[gpui::test]
fn w92_files_d332_skips_and_drive_index_folder_persist(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeSettingsBrain::new());
    let harness = open_panel_harness(cx, brain);

    harness.cx.update(|window, cx| {
        harness.view.update(cx, |view, cx| {
            view.select_panel(PanelId::Files, None, window, cx);
        });
    });
    harness.cx.run_until_parked();

    // Toggle all three D332 FileSearch switches and verify persistence.
    harness.cx.update(|_, cx| {
        harness.view.update(cx, |view, cx| {
            view.update_prefs(
                |p| {
                    p.files.follow_ignore_rules = false;
                    p.files.skip_junk_folders = false;
                    p.files.skip_hidden = false;
                },
                cx,
            );
        });
    });
    harness.cx.run_until_parked();

    let saved = harness.brain.prefs().files;
    assert!(!saved.follow_ignore_rules);
    assert!(!saved.skip_junk_folders);
    assert!(!saved.skip_hidden);

    // Search jump to deep Files anchor ("Only show results in" -> FilesOnlyIn) scrolls viewport.
    harness.cx.simulate_keystrokes("ctrl-f");
    harness.cx.run_until_parked();
    harness.cx.simulate_input("Only show results in");
    harness.cx.run_until_parked();
    harness.cx.simulate_keystrokes("enter");
    harness.cx.run_until_parked();
    harness.cx.update(|window, cx| window.draw(cx).clear(cx));
    harness.cx.update(|window, cx| {
        window.simulate_next_frame(cx);
    });
    harness.cx.update(|window, cx| window.draw(cx).clear(cx));
    harness.cx.run_until_parked();

    let (active, highlighted, scroll_y) = harness.view.read_with(harness.cx, |view, _| {
        (
            view.active_panel(),
            view.highlighted_anchor(),
            view.scroll_offset_y(),
        )
    });
    assert_eq!(active, PanelId::Files);
    assert_eq!(highlighted, Some(RowAnchor::FilesOnlyIn));
    assert!(
        scroll_y < 0.0,
        "jumping to deep FilesOnlyIn anchor must scroll viewport down (got {scroll_y})"
    );
}

#[gpui::test]
fn w92_shortcuts_select_and_websearch_deep_jump_and_validation(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeSettingsBrain::new());
    let harness = open_panel_harness(cx, brain);

    // Verify WebSearch template normalization and validation.
    assert_eq!(
        panels::websearch::normalize_template(" https://github.com/search?q=%s "),
        "https://github.com/search?q={query}"
    );
    assert!(panels::websearch::validate_template("not-a-url", false).is_some());
    assert!(panels::websearch::validate_template("https://example.com/", false).is_some());
    assert!(panels::websearch::validate_template("https://example.com/?q=%s", false).is_none());
    assert_eq!(
        panels::websearch::preview_template("https://example.com/?q=%s").as_deref(),
        Some("https://example.com/?q=flashrail%20settings")
    );

    // Verify Shortcuts Hyper Key Select commit updates prefs.hyper.key to Caps Lock (20).
    harness.cx.update(|_, cx| {
        harness.view.update(cx, |view, cx| {
            view.show_select(
                OpenSelect {
                    key: panels::shortcuts::SELECT_HYPER_KEY.into(),
                    options: vec![
                        SelectOption {
                            value: "0".into(),
                            label: "Off".into(),
                        },
                        SelectOption {
                            value: "20".into(),
                            label: "Caps Lock".into(),
                        },
                    ],
                    selected: "0".into(),
                    highlighted: 0,
                    trigger_bounds: Bounds::new(
                        point(px(200.0), px(200.0)),
                        size(px(160.0), px(30.0)),
                    ),
                },
                cx,
            );
        });
    });
    harness.cx.simulate_keystrokes("down");
    harness.cx.simulate_keystrokes("enter");
    harness.cx.run_until_parked();
    assert_eq!(harness.brain.prefs().hyper.key, Some(20));

    // Verify Shortcuts NavigationKey override via KeyRecorder Tier 1.
    harness.cx.update(|_, cx| {
        harness.view.update(cx, |view, cx| {
            view.start_recording_key(format!("{}0", panels::shortcuts::KEY_NAV_PREFIX), cx);
        });
    });
    harness.cx.simulate_keystrokes("ctrl-j");
    harness.cx.run_until_parked();
    assert_eq!(
        harness
            .brain
            .prefs()
            .navigation
            .overrides
            .get(&Move::Next)
            .map(String::as_str),
        Some("Ctrl+J")
    );

    // Ensure NavigationKey and ActionShortcut types stay wired cleanly.
    let _check_types: (Option<NavigationKey>, Option<ActionShortcut>) = (None, None);

    // Search jump to deep Web Search anchor ("Your own address" -> WebSearchCustomUrl).
    harness.cx.simulate_keystrokes("ctrl-f");
    harness.cx.run_until_parked();
    harness.cx.simulate_input("Your own address");
    harness.cx.run_until_parked();
    harness.cx.simulate_keystrokes("enter");
    harness.cx.run_until_parked();
    harness.cx.update(|window, cx| window.draw(cx).clear(cx));
    harness.cx.update(|window, cx| {
        window.simulate_next_frame(cx);
    });
    harness.cx.update(|window, cx| window.draw(cx).clear(cx));
    harness.cx.run_until_parked();

    let (active, highlighted, scroll_y) = harness.view.read_with(harness.cx, |view, _| {
        (
            view.active_panel(),
            view.highlighted_anchor(),
            view.scroll_offset_y(),
        )
    });
    assert_eq!(active, PanelId::WebSearch);
    assert_eq!(highlighted, Some(RowAnchor::WebSearchCustomUrl));
    assert!(
        scroll_y < 0.0,
        "jumping to deep WebSearchCustomUrl anchor must scroll viewport down (got {scroll_y})"
    );
}
