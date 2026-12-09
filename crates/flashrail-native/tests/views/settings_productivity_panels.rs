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
