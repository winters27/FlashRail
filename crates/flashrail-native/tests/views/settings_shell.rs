//! Headless GPUI shell tests for the W9.1 Settings window:
//! panel navigation across all 21 panels, instant Search + RowAnchor jump,
//! 5-tier keyboard precedence (M3), two-click Reset arming/disarming, live
//! Trouble banner deep-link jump, and `< 740 px` portrait drawer open/dismiss.

use std::sync::Arc;

use flashrail_core::preferences::Appearance;
use flashrail_core::presenter::Look;
use flashrail_core::status::Trouble;
use flashrail_native::ui::launcher::gpui_key_input;
use flashrail_native::ui::settings::brain::{FakeSettingsBrain, SettingsCall};
use flashrail_native::ui::settings::controls::{OpenSelect, RecorderOutcome, SelectOption};
use flashrail_native::ui::settings::search::{PanelId, RowAnchor};
use flashrail_native::ui::settings::{intercept_settings_keys, SettingsView};
use flashrail_native::ui::theme::{self, Loaded};
use gpui::{point, px, size, Bounds, Entity, TestAppContext, VisualTestContext};

struct SettingsHarness<'a> {
    view: Entity<SettingsView>,
    cx: &'a mut VisualTestContext,
    brain: Arc<FakeSettingsBrain>,
}

fn open_settings(cx: &mut TestAppContext, brain: Arc<FakeSettingsBrain>) -> SettingsHarness<'_> {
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
    cx.run_until_parked();
    SettingsHarness { view, cx, brain }
}

#[gpui::test]
fn settings_navigates_all_twenty_one_panels_without_panic(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeSettingsBrain::new());
    let mut harness = open_settings(cx, brain);

    for panel in PanelId::ALL {
        harness.cx.update(|window, cx| {
            harness
                .view
                .update(cx, |view, cx| view.select_panel(panel, None, window, cx));
        });
        harness.cx.run_until_parked();
        let active = harness
            .view
            .read_with(harness.cx, |view, _| view.active_panel());
        assert_eq!(active, panel);
    }
}

#[gpui::test]
fn settings_search_jumps_to_target_panel_and_highlights_row_anchor(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeSettingsBrain::new());
    let mut harness = open_settings(cx, brain);

    // Focus search via Ctrl+F, type "Transcripts", and commit with Enter.
    harness.cx.simulate_keystrokes("ctrl-f");
    harness.cx.run_until_parked();
    harness.cx.simulate_input("Transcripts");
    harness.cx.run_until_parked();

    let matches = harness
        .view
        .read_with(harness.cx, |view, _| view.search_matches());
    assert!(
        matches
            .iter()
            .any(|m| m.anchor == Some(RowAnchor::DictationTranscripts)),
        "Transcripts must appear in Settings Search"
    );

    harness.cx.simulate_keystrokes("enter");
    harness.cx.run_until_parked();

    let (active, highlighted, query) = harness.view.read_with(harness.cx, |view, _| {
        (
            view.active_panel(),
            view.highlighted_anchor(),
            view.search_query().to_string(),
        )
    });
    assert_eq!(active, PanelId::Dictation);
    assert_eq!(highlighted, Some(RowAnchor::DictationTranscripts));
    assert!(
        query.is_empty(),
        "committing a search jump clears the query"
    );
}

#[gpui::test]
fn settings_five_tier_keyboard_precedence_honors_recorder_select_and_reset(
    cx: &mut TestAppContext,
) {
    let brain = Arc::new(FakeSettingsBrain::new());
    let mut harness = open_settings(cx, brain.clone());

    // Tier 1: Active KeyRecorder swallows Ctrl+W instead of closing Settings.
    harness.cx.update(|_, cx| {
        harness
            .view
            .update(cx, |view, cx| view.start_recording_key("summon", cx));
    });
    harness.cx.simulate_keystrokes("ctrl-w");
    harness.cx.run_until_parked();
    let recorded = harness.view.read_with(harness.cx, |view, _| {
        (
            view.recording_key().is_none(),
            view.last_recorded_key().cloned(),
        )
    });
    assert!(recorded.0);
    assert_eq!(recorded.1, Some(RecorderOutcome::Recorded("Ctrl+W".into())));

    // Tier 2: Open Select popover consumes Esc without touching armed Reset.
    harness.cx.update(|_, cx| {
        harness.view.update(cx, |view, cx| {
            view.press_reset(cx);
            view.show_select(
                OpenSelect {
                    key: "theme".into(),
                    options: vec![
                        SelectOption {
                            value: "spectral".into(),
                            label: "Spectral".into(),
                        },
                        SelectOption {
                            value: "frost".into(),
                            label: "Frost".into(),
                        },
                    ],
                    selected: "spectral".into(),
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
    harness.cx.run_until_parked();
    harness.cx.simulate_keystrokes("escape");
    harness.cx.run_until_parked();

    let (select_open, reset_armed) = harness.view.read_with(harness.cx, |view, _| {
        (view.open_select().is_some(), view.is_reset_armed())
    });
    assert!(!select_open, "Tier 2 Esc dismisses the Select popover");
    assert!(reset_armed, "Tier 2 Esc does not disarm Reset underneath");

    // Tier 5: Next bare Esc disarms Reset.
    harness.cx.simulate_keystrokes("escape");
    harness.cx.run_until_parked();
    let still_armed = harness
        .view
        .read_with(harness.cx, |view, _| view.is_reset_armed());
    assert!(!still_armed, "Tier 5 Esc disarms armed Reset");

    // Two-click Reset calls brain.reset_panel.
    harness.cx.update(|_, cx| {
        harness.view.update(cx, |view, cx| {
            view.press_reset(cx);
            view.press_reset(cx);
        });
    });
    harness.cx.run_until_parked();
    assert!(
        brain
            .calls()
            .contains(&SettingsCall::ResetPanel("general".to_string())),
        "confirming armed Reset must call reset_panel"
    );
}

#[gpui::test]
fn settings_portrait_narrow_drawer_and_trouble_banner_work(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeSettingsBrain::new());
    brain.set_troubles(vec![Trouble {
        id: "dictation-hook".into(),
        message: "The dictation shortcut could not be armed.".into(),
        section: Some("dictation".into()),
    }]);
    let mut harness = open_settings(cx, brain);

    // Resize into portrait `< 740 px` breakpoint.
    harness.cx.simulate_resize(size(px(640.0), px(900.0)));
    harness.cx.update(|window, _| window.refresh());
    harness.cx.run_until_parked();

    // Open narrow drawer with Ctrl+B and dismiss with Tier-3 Esc.
    harness.cx.simulate_keystrokes("ctrl-b");
    harness.cx.run_until_parked();
    assert!(
        harness
            .view
            .read_with(harness.cx, |view, _| view.is_drawer_open()),
        "Ctrl+B opens narrow drawer"
    );

    harness.cx.simulate_keystrokes("escape");
    harness.cx.run_until_parked();
    assert!(
        !harness
            .view
            .read_with(harness.cx, |view, _| view.is_drawer_open()),
        "Esc closes narrow drawer"
    );

    // Deep-link normalization ("history" -> Dictation Transcripts) + trouble state check.
    harness.cx.update(|window, cx| {
        harness.view.update(cx, |view, cx| {
            view.navigate_deep_link("history", window, cx)
        });
    });
    harness.cx.run_until_parked();
    assert_eq!(
        harness
            .view
            .read_with(harness.cx, |view, _| view.active_panel()),
        PanelId::Dictation
    );
    assert_eq!(
        harness
            .view
            .read_with(harness.cx, |view, _| view.troubles().len()),
        1
    );
}
