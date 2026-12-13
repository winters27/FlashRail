//! Headless GPUI tests for Slice W9.3 Productivity Panels:
//! Clipboard, Snippets, Quicklinks, Emoji, Widgets, and Screenshot.

use std::sync::Arc;

use flashrail_core::clipboard::sensitive::Policy as SecretPolicy;
use flashrail_core::emoji::{Primary as EmojiPrimary, Tone};
use flashrail_core::preferences::{AfterCapture, Appearance};
use flashrail_core::presenter::Look;
use flashrail_core::quicklinks::store::Quicklink;
use flashrail_core::snippets::store::Snippet;
use flashrail_native::ui::launcher::gpui_key_input;
use flashrail_native::ui::settings::brain::{FakeSettingsBrain, SettingsBrain, SettingsCall};
use flashrail_native::ui::settings::controls::RecorderOutcome;
use flashrail_native::ui::settings::panels;
use flashrail_native::ui::settings::search::{PanelId, RowAnchor};
use flashrail_native::ui::settings::{intercept_settings_keys, SettingsView};
use flashrail_native::ui::theme::{self, Loaded};
use gpui::{px, size, Entity, TestAppContext, VisualTestContext};

struct ProductivityHarness<'a> {
    view: Entity<SettingsView>,
    cx: &'a mut VisualTestContext,
    brain: Arc<FakeSettingsBrain>,
}

fn open_productivity_harness(
    cx: &mut TestAppContext,
    brain: Arc<FakeSettingsBrain>,
) -> ProductivityHarness<'_> {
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
    ProductivityHarness { view, cx, brain }
}

fn poll_ready<T>(mut fut: flashrail_native::ui::brain::Answer<T>) -> T {
    let waker = std::task::Waker::noop();
    let mut task_cx = std::task::Context::from_waker(waker);
    match fut.as_mut().poll(&mut task_cx) {
        std::task::Poll::Ready(val) => val,
        std::task::Poll::Pending => panic!("FakeSettingsBrain future unexpectedly pending"),
    }
}

#[gpui::test]
fn w93_all_six_productivity_panels_render_cleanly_at_wide_and_narrow_widths(
    cx: &mut TestAppContext,
) {
    let brain = Arc::new(FakeSettingsBrain::new());
    brain.with_state(|s| {
        s.clipboard_count = 42;
        s.snippets = vec![Snippet {
            id: "s1".into(),
            name: "Signature".into(),
            keyword: ";sig".into(),
            content: "Best regards, Brandon".into(),
            whole_word: true,
            ..Snippet::default()
        }];
        s.quicklinks = vec![Quicklink {
            id: "q1".into(),
            name: "Rust Docs".into(),
            link: "https://docs.rs/{query}".into(),
            keyword: "rs".into(),
            ..Quicklink::default()
        }];
    });
    let harness = open_productivity_harness(cx, brain);

    let panels = [
        PanelId::Clipboard,
        PanelId::Snippets,
        PanelId::Quicklinks,
        PanelId::Emoji,
        PanelId::Widgets,
        PanelId::Screenshot,
    ];

    for width in [1240.0f32, 640.0f32] {
        harness.cx.simulate_resize(size(px(width), px(840.0)));
        for panel in panels {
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
fn w93_clipboard_policy_and_snippets_quicklinks_crud_round_trip(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeSettingsBrain::new());
    brain.with_state(|s| s.clipboard_count = 15);
    let harness = open_productivity_harness(cx, brain);

    // Clipboard policy + retention persistence.
    harness.cx.update(|_, cx| {
        harness.view.update(cx, |view, cx| {
            view.update_prefs(
                |p| {
                    p.clipboard.secrets = SecretPolicy::Redact;
                    p.clipboard.encrypt_images = true;
                    p.clipboard.retain_days = 14;
                },
                cx,
            );
        });
    });
    harness.cx.run_until_parked();

    let clip = harness.brain.prefs().clipboard;
    assert_eq!(clip.secrets, SecretPolicy::Redact);
    assert!(clip.encrypt_images);
    assert_eq!(clip.retain_days, 14);

    let cleared = poll_ready(harness.brain.clipboard_clear(true)).expect("clear ok");
    assert_eq!(cleared, 15);
    assert!(harness
        .brain
        .calls()
        .contains(&SettingsCall::ClipboardClear(true)));

    // Snippets save -> list -> delete round-trip.
    let snip = Snippet {
        id: "snip-test".into(),
        name: "Standup".into(),
        keyword: ";su".into(),
        content: "Yesterday / Today / Blockers".into(),
        whole_word: true,
        ..Snippet::default()
    };
    poll_ready(harness.brain.save_snippet(snip)).expect("save snippet ok");
    assert_eq!(poll_ready(harness.brain.list_snippets()).len(), 1);
    poll_ready(harness.brain.delete_snippet("snip-test".into())).expect("delete snippet ok");
    assert!(poll_ready(harness.brain.list_snippets()).is_empty());

    // Quicklinks custom scheme detection and save -> delete round-trip.
    assert_eq!(
        harness
            .brain
            .quicklink_scheme_to_allow("notion://page/123".into()),
        Some("notion".into())
    );
    assert_eq!(
        harness
            .brain
            .quicklink_scheme_to_allow("https://example.com/?q={query}".into()),
        None
    );
    let link = Quicklink {
        id: "ql-test".into(),
        name: "Notion".into(),
        link: "notion://page/123".into(),
        allowed_scheme: "notion".into(),
        ..Quicklink::default()
    };
    let after_save = poll_ready(harness.brain.save_quicklink(link)).expect("save quicklink ok");
    assert_eq!(after_save.len(), 1);
    let after_del =
        poll_ready(harness.brain.delete_quicklink("ql-test".into())).expect("delete quicklink ok");
    assert!(after_del.is_empty());
}

#[gpui::test]
fn w93_emoji_widgets_coordinate_validation_and_screenshot_deep_scroll(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeSettingsBrain::new());
    let harness = open_productivity_harness(cx, brain);

    // Widgets coordinate range validation.
    assert!(panels::widgets::parse_coordinate("91.0", true).is_err());
    assert!(panels::widgets::parse_coordinate("-90.5", true).is_err());
    assert!(panels::widgets::parse_coordinate("181", false).is_err());
    assert!(panels::widgets::parse_coordinate("not-a-number", true).is_err());
    assert_eq!(
        panels::widgets::parse_coordinate("47.6062", true).ok(),
        Some(47.6062)
    );
    assert_eq!(
        panels::widgets::parse_coordinate("-122.3321", false).ok(),
        Some(-122.3321)
    );

    // Emoji skin tone + Enter primary action + Screenshot settings persistence.
    harness.cx.update(|_, cx| {
        harness.view.update(cx, |view, cx| {
            view.update_prefs(
                |p| {
                    p.emoji.tone = Tone::Medium;
                    p.emoji.primary = EmojiPrimary::Copy;
                    p.widgets.pinned = vec!["clock".into(), "weather".into()];
                    p.screenshot.after = AfterCapture::Copy;
                    p.screenshot.colour = "#0a84ff".into();
                    p.screenshot.upload.provider = "custom".into();
                },
                cx,
            );
        });
    });
    harness.cx.run_until_parked();

    let saved = harness.brain.prefs();
    assert_eq!(saved.emoji.tone, Tone::Medium);
    assert_eq!(saved.emoji.primary, EmojiPrimary::Copy);
    assert_eq!(saved.screenshot.after, AfterCapture::Copy);
    assert_eq!(saved.screenshot.colour, "#0a84ff");
    assert_eq!(saved.screenshot.upload.provider, "custom");

    // Screenshot capture hotkey via KeyRecorder Tier 1.
    harness.cx.update(|_, cx| {
        harness.view.update(cx, |view, cx| {
            view.start_recording_key(panels::screenshot::KEY_CAPTURE, cx);
        });
    });
    harness.cx.simulate_keystrokes("ctrl-shift-s");
    harness.cx.run_until_parked();
    assert_eq!(
        harness
            .view
            .read_with(harness.cx, |view, _| view.last_recorded_key().cloned()),
        Some(RecorderOutcome::Recorded("Ctrl+Shift+S".into()))
    );
    assert_eq!(harness.brain.prefs().hotkey.capture, "Ctrl+Shift+S");

    // Deep Search jump into Screenshot ("JSON path" -> ScreenshotUploadJsonPath) scrolls viewport.
    harness.cx.simulate_keystrokes("ctrl-f");
    harness.cx.run_until_parked();
    harness.cx.simulate_input("JSON path");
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
    assert_eq!(active, PanelId::Screenshot);
    assert_eq!(highlighted, Some(RowAnchor::ScreenshotUploadJsonPath));
    assert!(
        scroll_y < 0.0,
        "jumping to deep ScreenshotUploadJsonPath anchor must scroll viewport down (got {scroll_y})"
    );
}

#[gpui::test]
fn card7f_screenshot_panel_disclosure_mics_probe_retry_hotkeys_and_search(
    cx: &mut TestAppContext,
) {
    use flashrail_core::record::contract::{EncoderKind, Mic, MicList, ProbeResult, ProbeStatus};

    let (mic_tx, mic_rx) = async_channel::bounded::<()>(1);
    let brain = Arc::new(FakeSettingsBrain::new());
    brain.with_state(|s| {
        s.record_mics_gate = Some(mic_rx);
        s.record_mics = MicList {
            mics: vec![Mic {
                id: "mic-1".into(),
                name: "USB Studio Mic".into(),
                is_default: true,
            }],
            default_id: Some("mic-1".into()),
        };
        s.record_probe = ProbeResult {
            encoder: EncoderKind::Libx264,
            status: ProbeStatus::Failed,
        };
        s.prefs.hotkey.capture = "PrintScreen".into();
        s.recording_active = true;
    });
    let harness = open_productivity_harness(cx, brain);

    // Open Screenshot panel: "More recording options" starts collapsed, mic probe is in flight.
    harness.cx.update(|window, cx| {
        harness
            .view
            .update(cx, |view, cx| view.select_panel(PanelId::Screenshot, None, window, cx));
    });
    harness.cx.run_until_parked();
    harness.cx.update(|window, cx| window.draw(cx).clear(cx));

    assert!(
        !harness
            .view
            .read_with(harness.cx, |v, _| v.screenshot_more_recording_open()),
        "More recording options must start collapsed"
    );
    assert!(
        harness
            .view
            .read_with(harness.cx, |v, _| v.screenshot_mics_loading()),
        "Mic dropdown must stay in 'Looking for microphones...' while async probe runs"
    );

    // Release mic probe and verify dropdown hydrates cleanly.
    mic_tx.try_send(()).expect("release mic probe");
    harness.cx.run_until_parked();
    harness.cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        !harness
            .view
            .read_with(harness.cx, |v, _| v.screenshot_mics_loading()),
        "Mic probe completion clears loading state"
    );
    assert!(harness.brain.calls().contains(&SettingsCall::ListRecordMics));
    assert!(harness
        .brain
        .calls()
        .contains(&SettingsCall::ProbeRecordEncoder(false)));

    // Toggle "More recording options" open, draw with ProbeRetry offered, retry probe, then close.
    harness.cx.update(|_, cx| {
        harness
            .view
            .update(cx, |view, cx| view.toggle_screenshot_more_recording(cx));
    });
    harness.cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(harness
        .view
        .read_with(harness.cx, |v, _| v.screenshot_more_recording_open()));

    harness.cx.update(|_, cx| {
        harness
            .view
            .update(cx, |view, cx| view.retry_screenshot_encoder_probe(cx));
    });
    harness.cx.run_until_parked();
    assert!(harness
        .brain
        .calls()
        .contains(&SettingsCall::ProbeRecordEncoder(true)));

    harness.cx.update(|_, cx| {
        harness
            .view
            .update(cx, |view, cx| view.toggle_screenshot_more_recording(cx));
    });
    harness.cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(!harness
        .view
        .read_with(harness.cx, |v, _| v.screenshot_more_recording_open()));

    // Record all 5 extended ShotHotkeys through KeyRecorder Tier 1.
    for (key_const, stroke, expected) in [
        (panels::screenshot::KEY_RECORD, "ctrl-shift-r", "Ctrl+Shift+R"),
        (
            panels::screenshot::KEY_LAST_REGION,
            "ctrl-shift-l",
            "Ctrl+Shift+L",
        ),
        (panels::screenshot::KEY_TEXT, "ctrl-shift-t", "Ctrl+Shift+T"),
        (panels::screenshot::KEY_QR, "ctrl-shift-q", "Ctrl+Shift+Q"),
        (panels::screenshot::KEY_SCROLL, "ctrl-shift-x", "Ctrl+Shift+X"),
    ] {
        harness.cx.update(|_, cx| {
            harness
                .view
                .update(cx, |view, cx| view.start_recording_key(key_const, cx));
        });
        harness.cx.simulate_keystrokes(stroke);
        harness.cx.run_until_parked();
        assert_eq!(
            harness
                .view
                .read_with(harness.cx, |view, _| view.last_recorded_key().cloned()),
            Some(RecorderOutcome::Recorded(expected.into()))
        );
    }
    let hk = harness.brain.prefs().screenshot.hotkeys;
    assert_eq!(hk.record, "Ctrl+Shift+R");
    assert_eq!(hk.last_region, "Ctrl+Shift+L");
    assert_eq!(hk.text, "Ctrl+Shift+T");
    assert_eq!(hk.qr, "Ctrl+Shift+Q");
    assert_eq!(hk.scroll, "Ctrl+Shift+X");

    // Settings search lands on new Screenshot titles, including auto-opening More recording options.
    for (query, expected_anchor, expects_disclosure) in [
        ("Keep the last 10 captures", RowAnchor::ScreenshotKeepRecent, false),
        ("Highlight clicks", RowAnchor::ScreenshotRecordShowClicks, true),
        ("Record screen hotkey", RowAnchor::ScreenshotRecordHotkey, false),
    ] {
        harness.cx.update(|window, cx| {
            harness.view.update(cx, |view, cx| {
                view.set_screenshot_more_recording_open(false, cx);
                view.select_panel(PanelId::General, None, window, cx);
            });
        });
        harness.cx.simulate_keystrokes("ctrl-f");
        harness.cx.run_until_parked();
        harness.cx.simulate_input(query);
        harness.cx.run_until_parked();
        harness.cx.simulate_keystrokes("enter");
        harness.cx.run_until_parked();
        harness.cx.update(|window, cx| window.draw(cx).clear(cx));
        harness.cx.update(|window, cx| window.simulate_next_frame(cx));
        harness.cx.update(|window, cx| window.draw(cx).clear(cx));
        harness.cx.run_until_parked();

        let (active, highlighted, disclosure) = harness.view.read_with(harness.cx, |v, _| {
            (
                v.active_panel(),
                v.highlighted_anchor(),
                v.screenshot_more_recording_open(),
            )
        });
        assert_eq!(active, PanelId::Screenshot, "query={query}");
        assert_eq!(highlighted, Some(expected_anchor), "query={query}");
        assert_eq!(disclosure, expects_disclosure, "query={query}");
    }
}

#[gpui::test]
fn print_screen_hook_capture_binds_screenshot_and_opens_windows_settings(cx: &mut TestAppContext) {
    use flashrail_core::system_shortcuts::{PrintScreenStatus, PRINT_SCREEN_PAGE_NEW};

    let brain = Arc::new(FakeSettingsBrain::new());
    brain.set_print_screen_status(PrintScreenStatus {
        windows_takes_print_screen: true,
        rival: Some("ShareX".to_string()),
        switch_name: "Use the Print screen key to open screen capture".to_string(),
        page_path: "Bluetooth & devices > Keyboard".to_string(),
        page_uri: PRINT_SCREEN_PAGE_NEW.to_string(),
    });
    let harness = open_productivity_harness(cx, brain.clone());

    harness.cx.update(|window, cx| {
        harness.view.update(cx, |view, cx| {
            view.set_window_hwnd(0x1234);
            view.select_panel(PanelId::Screenshot, None, window, cx);
        });
    });
    harness.cx.run_until_parked();
    assert!(
        brain.calls().contains(&SettingsCall::PrintScreenStatus),
        "opening Screenshot panel must probe Print Screen status"
    );

    // Arm Screenshot hotkey recorder and deliver bare PrintScreen through the hook capture channel.
    harness.cx.update(|_, cx| {
        harness.view.update(cx, |view, cx| {
            view.start_recording_key(panels::screenshot::KEY_CAPTURE, cx);
        });
    });
    harness.cx.run_until_parked();
    assert!(
        brain
            .calls()
            .contains(&SettingsCall::BeginHotkeyCapture(0x1234)),
        "arming recorder must begin scoped hook capture for window HWND"
    );
    assert!(
        brain.send_captured_key("PrintScreen", false, false, false, false),
        "hook capture channel must be live while recording"
    );
    harness.cx.run_until_parked();

    assert_eq!(brain.prefs().hotkey.capture, "PrintScreen");
    assert!(
        harness
            .view
            .read_with(harness.cx, |v, _| v.recording_key().is_none()),
        "recording must end once PrintScreen binds"
    );
    assert!(
        brain.calls().contains(&SettingsCall::EndHotkeyCapture(1)),
        "finishing PrintScreen recording must release hook capture session"
    );

    // Cancel clears an active capture session cleanly.
    harness.cx.update(|_, cx| {
        harness.view.update(cx, |view, cx| {
            view.start_recording_key(panels::screenshot::KEY_CAPTURE_SCREEN, cx);
            view.cancel_recording_key(cx);
        });
    });
    harness.cx.run_until_parked();
    assert!(
        brain.calls().contains(&SettingsCall::EndHotkeyCapture(2)),
        "cancelling recording must end the hook capture session"
    );

    // One-click "Set Screenshot to Print Screen" and "Open Windows Settings" actions.
    harness.cx.update(|_, cx| {
        harness.view.update(cx, |view, cx| {
            view.update_prefs(|p| p.hotkey.capture = "Ctrl+Shift+S".into(), cx);
        });
    });
    harness.cx.run_until_parked();
    assert_eq!(brain.prefs().hotkey.capture, "Ctrl+Shift+S");

    brain.set_conflicts(vec!["PrintScreen".to_string()]);
    harness.cx.update(|_, cx| {
        harness.view.update(cx, |view, cx| {
            view.use_print_screen_for_capture(cx);
            view.open_windows_print_screen_settings(cx);
        });
    });
    harness.cx.run_until_parked();
    assert_eq!(brain.prefs().hotkey.capture, "PrintScreen");
    assert!(
        brain.calls().contains(&SettingsCall::OpenPrintScreenSettings(
            PRINT_SCREEN_PAGE_NEW.to_string()
        )),
        "Open Windows Settings button must open the detected ms-settings URI"
    );

    // Error state propagates without losing live Print Screen status.
    brain.with_state(|s| s.open_print_screen_error = Some("access was denied".to_string()));
    harness.cx.update(|_, cx| {
        harness.view.update(cx, |view, cx| {
            view.open_windows_print_screen_settings(cx);
        });
    });
    harness.cx.run_until_parked();
    assert_eq!(
        harness
            .view
            .read_with(harness.cx, |v, _| v.screenshot_print_screen_error().map(str::to_string)),
        Some("access was denied".to_string())
    );

    // Retry conflicts queries backend when conflicts exist (populated by the Shortcuts save above).
    harness.cx.update(|_, cx| {
        harness.view.update(cx, |view, cx| {
            view.retry_hotkey_conflicts(cx);
        });
    });
    harness.cx.run_until_parked();
    assert!(brain.calls().contains(&SettingsCall::RetryHotkeyConflicts));

    // Closing Settings while a recorder is armed releases the hook capture session cleanly.
    harness.cx.update(|window, cx| {
        harness.view.update(cx, |view, cx| {
            view.start_recording_key(panels::screenshot::KEY_TEXT, cx);
            view.will_close(window, cx);
        });
    });
    harness.cx.run_until_parked();
    assert!(
        brain.calls().contains(&SettingsCall::EndHotkeyCapture(3)),
        "closing Settings while recording must end the active hook capture session"
    );
}

/// The Widgets page open over `row`, with one extension's widget installed.
fn open_widgets_page<'a>(cx: &'a mut TestAppContext, row: &[(&str, u8)]) -> ProductivityHarness<'a> {
    let brain = Arc::new(FakeSettingsBrain::new());
    brain.with_state(|state| {
        state.installed_widgets = vec![flashrail_core::widgets::installed::WidgetRecord {
            id: "ext:pokedex/random".into(),
            extension: "pokedex".into(),
            extension_title: "Pokédex".into(),
            name: "random".into(),
            title: "Random Pokémon".into(),
            ..Default::default()
        }];
        state.prefs.widgets.set_row(
            row.iter()
                .map(|(id, units)| flashrail_core::preferences::RowCard {
                    id: (*id).into(),
                    units: *units,
                })
                .collect(),
        );
    });
    let harness = open_productivity_harness(cx, brain);
    harness.cx.update(|window, cx| {
        harness
            .view
            .update(cx, |view, cx| view.select_panel(PanelId::Widgets, None, window, cx));
    });
    harness.cx.run_until_parked();
    harness.cx.update(|window, cx| window.draw(cx).clear(cx));
    harness
}

fn redraw(harness: &mut ProductivityHarness) {
    harness.cx.run_until_parked();
    harness.cx.update(|window, cx| window.draw(cx).clear(cx));
}

fn middle_of(harness: &mut ProductivityHarness, probe: &'static str) -> gpui::Point<gpui::Pixels> {
    harness
        .cx
        .debug_bounds(probe)
        .unwrap_or_else(|| panic!("{probe} is drawn"))
        .center()
}

/// Presses `probe` and drags it `by` across before letting go.
fn drag_across(harness: &mut ProductivityHarness, probe: &'static str, by: f32) {
    let from = middle_of(harness, probe);
    let to = gpui::point(from.x + px(by), from.y);
    harness
        .cx
        .simulate_mouse_down(from, gpui::MouseButton::Left, gpui::Modifiers::none());
    redraw(harness);
    for step in 1..=4 {
        let at = gpui::point(from.x + (to.x - from.x) * (step as f32 / 4.0), from.y);
        harness
            .cx
            .simulate_mouse_move(at, gpui::MouseButton::Left, gpui::Modifiers::none());
        redraw(harness);
    }
    harness
        .cx
        .simulate_mouse_up(to, gpui::MouseButton::Left, gpui::Modifiers::none());
    redraw(harness);
}

fn row_of(harness: &ProductivityHarness) -> Vec<(String, u8)> {
    harness.view.read_with(&*harness.cx, |view, _| {
        view.prefs()
            .widgets
            .row_or_pins()
            .into_iter()
            .map(|card| (card.id, card.units))
            .collect()
    })
}

fn opened_widget(harness: &ProductivityHarness) -> Option<String> {
    harness
        .view
        .read_with(&*harness.cx, |view, _| view.opened_widget().map(str::to_string))
}

fn scroll_down(harness: &mut ProductivityHarness) {
    for _ in 0..4 {
        harness.cx.simulate_event(gpui::ScrollEvent {
            position: gpui::point(px(800.0), px(500.0)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(-600.0))),
            ..Default::default()
        });
        redraw(harness);
    }
}

#[gpui::test]
fn a_press_in_the_gallery_puts_a_widget_in_the_row_and_another_takes_it_out(
    cx: &mut TestAppContext,
) {
    let mut harness = open_widgets_page(cx, &[("flashrail:clock", 12)]);
    scroll_down(&mut harness);
    let offer = middle_of(&mut harness, "widget-offer-ext:pokedex/random");
    harness.cx.simulate_click(offer, gpui::Modifiers::none());
    redraw(&mut harness);
    assert!(
        row_of(&harness)
            .iter()
            .any(|(id, _)| id == "ext:pokedex/random"),
        "the press added it: {:?}",
        row_of(&harness)
    );
    assert_eq!(opened_widget(&harness), None, "it needs no setting up");
    let offer = middle_of(&mut harness, "widget-offer-ext:pokedex/random");
    harness.cx.simulate_click(offer, gpui::Modifiers::none());
    redraw(&mut harness);
    assert_eq!(row_of(&harness), [("flashrail:clock".to_string(), 12)]);
}

#[gpui::test]
fn a_widget_with_nothing_to_show_yet_opens_its_settings_as_it_goes_in(cx: &mut TestAppContext) {
    let mut harness = open_widgets_page(cx, &[("flashrail:clock", 12)]);
    scroll_down(&mut harness);
    let offer = middle_of(&mut harness, "widget-offer-flashrail:weather");
    harness.cx.simulate_click(offer, gpui::Modifiers::none());
    redraw(&mut harness);
    assert_eq!(row_of(&harness).len(), 2);
    assert_eq!(opened_widget(&harness).as_deref(), Some("flashrail:weather"));
    assert!(
        !harness.brain.calls().contains(&SettingsCall::WeatherNow),
        "no forecast is asked for before a place is named"
    );
}

#[gpui::test]
fn a_full_row_takes_no_more_widgets(cx: &mut TestAppContext) {
    let full = [
        ("flashrail:clock", 3),
        ("flashrail:worldclock", 3),
        ("flashrail:weather", 3),
        ("ext:other/one", 3),
    ];
    let mut harness = open_widgets_page(cx, &full);
    scroll_down(&mut harness);
    let offer = middle_of(&mut harness, "widget-offer-ext:pokedex/random");
    harness.cx.simulate_click(offer, gpui::Modifiers::none());
    redraw(&mut harness);
    assert_eq!(row_of(&harness).len(), 4);
    assert!(!row_of(&harness)
        .iter()
        .any(|(id, _)| id == "ext:pokedex/random"));
}

#[gpui::test]
fn a_widget_on_the_stage_opens_when_pressed_and_moves_when_dragged(cx: &mut TestAppContext) {
    let row = [("flashrail:clock", 6), ("ext:pokedex/random", 6)];
    let mut harness = open_widgets_page(cx, &row);
    let clock = middle_of(&mut harness, "stage-widget-0");
    harness.cx.simulate_click(clock, gpui::Modifiers::none());
    redraw(&mut harness);
    assert_eq!(opened_widget(&harness).as_deref(), Some("flashrail:clock"));
    harness.cx.simulate_click(clock, gpui::Modifiers::none());
    redraw(&mut harness);
    assert_eq!(opened_widget(&harness), None, "a second press closes it");

    drag_across(&mut harness, "stage-widget-0", 400.0);
    let ids: Vec<String> = row_of(&harness).into_iter().map(|(id, _)| id).collect();
    assert_eq!(ids, ["ext:pokedex/random", "flashrail:clock"]);
    assert_eq!(opened_widget(&harness), None, "a drag is not a press");
}

#[gpui::test]
fn the_gap_between_two_widgets_on_the_stage_resizes_them(cx: &mut TestAppContext) {
    let row = [("flashrail:clock", 6), ("ext:pokedex/random", 6)];
    let mut harness = open_widgets_page(cx, &row);
    drag_across(&mut harness, "stage-gap-0", -120.0);
    let units: Vec<u8> = row_of(&harness).into_iter().map(|(_, units)| units).collect();
    assert_eq!(units.iter().sum::<u8>(), 12, "the row stays whole: {units:?}");
    assert!(units[0] < 6, "the left one gave way: {units:?}");
}

#[gpui::test]
fn a_widgets_corner_button_takes_it_out(cx: &mut TestAppContext) {
    let row = [("flashrail:clock", 6), ("ext:pokedex/random", 6)];
    let mut harness = open_widgets_page(cx, &row);
    let over = middle_of(&mut harness, "stage-widget-1");
    harness
        .cx
        .simulate_mouse_move(over, None, gpui::Modifiers::none());
    redraw(&mut harness);
    let corner = middle_of(&mut harness, "stage-remove-1");
    harness.cx.simulate_click(corner, gpui::Modifiers::none());
    redraw(&mut harness);
    assert_eq!(row_of(&harness), [("flashrail:clock".to_string(), 12)]);
    assert_eq!(opened_widget(&harness), None);
}

#[gpui::test]
fn a_searched_widget_setting_opens_the_widget_that_holds_it(cx: &mut TestAppContext) {
    let mut harness = open_widgets_page(cx, &[("flashrail:clock", 12)]);
    harness.cx.update(|window, cx| {
        harness.view.update(cx, |view, cx| {
            view.select_panel(
                PanelId::Widgets,
                Some(RowAnchor::WidgetsWeatherPlace),
                window,
                cx,
            )
        });
    });
    redraw(&mut harness);
    assert_eq!(opened_widget(&harness).as_deref(), Some("flashrail:weather"));
}

/// Enter in the city search names the place, and the forecast for it is read once it is saved.
#[gpui::test]
fn enter_in_the_weathers_city_search_sets_the_place_and_reads_its_weather(
    cx: &mut TestAppContext,
) {
    let mut harness = open_widgets_page(cx, &[("flashrail:weather", 12)]);
    let tile = middle_of(&mut harness, "stage-widget-0");
    harness.cx.simulate_click(tile, gpui::Modifiers::none());
    redraw(&mut harness);
    let field = middle_of(&mut harness, "widgets-weather-search");
    harness.cx.simulate_click(field, gpui::Modifiers::none());
    redraw(&mut harness);
    harness.cx.simulate_input("Oslo");
    harness.cx.simulate_keystrokes("enter");
    redraw(&mut harness);
    harness
        .cx
        .executor()
        .advance_clock(std::time::Duration::from_secs(2));
    redraw(&mut harness);
    assert_eq!(harness.brain.prefs().widgets.place.name, "Oslo");
    assert!(harness.brain.calls().contains(&SettingsCall::WeatherNow));
}

/// Every engine has a row with its switch; switched on it is offered, its row stays where it was,
/// and its knob glides across rather than jumping.
#[gpui::test]
fn a_search_engines_switch_offers_it_and_its_knob_glides(cx: &mut TestAppContext) {
    use flashrail_core::preferences::Fallback;
    use flashrail_native::ui::settings::controls::{SWITCH_KNOB, SWITCH_MS, SWITCH_TRAVEL};
    let harness = open_productivity_harness(cx, Arc::new(FakeSettingsBrain::new()));
    harness.cx.update(|window, cx| {
        harness.view.update(cx, |view, cx| {
            view.select_panel(
                PanelId::WebSearch,
                Some(RowAnchor::WebSearchFallbacks),
                window,
                cx,
            )
        });
    });
    harness.cx.run_until_parked();
    let offered = |brain: &FakeSettingsBrain| {
        let on = brain.prefs().search.fallbacks;
        on.contains(&Fallback::BuiltIn("ecosia".into()))
    };
    let mut drawn = |cx: &mut VisualTestContext, name: &'static str| {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx)
        });
        cx.debug_bounds(name)
            .unwrap_or_else(|| panic!("{name} is not drawn"))
    };
    const KNOB: &str = "switch-knob-websearch-engine-ecosia";
    let row = drawn(harness.cx, "engine-row-ecosia");
    for _ in 0..12 {
        if f32::from(drawn(harness.cx, KNOB).center().y) < 700.0 {
            break;
        }
        harness.cx.simulate_event(gpui::ScrollEvent {
            position: gpui::point(px(800.0), px(500.0)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(-200.0))),
            ..Default::default()
        });
        harness.cx.run_until_parked();
    }
    let off = drawn(harness.cx, KNOB);
    let place = drawn(harness.cx, "engine-row-ecosia").origin.y;
    assert!(!offered(&harness.brain), "Ecosia is offered by default");
    assert_eq!(f32::from(off.size.width), SWITCH_KNOB);

    harness
        .cx
        .simulate_click(off.center(), gpui::Modifiers::none());
    harness.cx.run_until_parked();
    assert!(offered(&harness.brain), "the switch did not offer Ecosia");
    let start = f32::from(drawn(harness.cx, KNOB).origin.x - off.origin.x);
    assert!(start < 4.0, "the knob jumped {start} px across at once");
    harness
        .cx
        .executor()
        .advance_clock(std::time::Duration::from_millis(100));
    let half = drawn(harness.cx, KNOB);
    let across = f32::from(half.origin.x - off.origin.x);
    assert!(
        across > 1.0 && across < SWITCH_TRAVEL - 1.0 && f32::from(half.size.width) > SWITCH_KNOB,
        "100 ms in, the knob is {across} px across"
    );
    harness
        .cx
        .executor()
        .advance_clock(std::time::Duration::from_millis(SWITCH_MS as u64));
    let on = drawn(harness.cx, KNOB);
    assert_eq!(f32::from(on.origin.x - off.origin.x), SWITCH_TRAVEL);
    assert_eq!(f32::from(on.size.width), SWITCH_KNOB);
    assert_eq!(
        drawn(harness.cx, "engine-row-ecosia").origin.y,
        place,
        "the row moved when it was switched on (first drawn at {row:?})"
    );

    harness
        .cx
        .simulate_click(on.center(), gpui::Modifiers::none());
    harness.cx.run_until_parked();
    assert!(!offered(&harness.brain), "switched off, it is still offered");
}
