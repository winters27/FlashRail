//! Headless GPUI shell tests for the W9.1 Settings window:
//! panel navigation across all 21 panels, instant Search + RowAnchor jump,
//! 5-tier keyboard precedence (M3), two-click Reset arming/disarming, live
//! Trouble banner deep-link jump, and `< 740 px` portrait drawer open/dismiss.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use flashrail_core::bus::Bus;
use flashrail_core::commands::settings::PreferencesChanged;
use flashrail_core::preferences::{Appearance, Theme};
use flashrail_core::presenter::Look;
use flashrail_core::registry::Alias;
use flashrail_core::status::{StatusChanged, Trouble};
use flashrail_core::RegistryUpdated;
use flashrail_native::ui::launcher::gpui_key_input;
use flashrail_native::ui::settings::brain::{FakeSettingsBrain, SettingsBrain, SettingsCall};
use flashrail_native::ui::settings::controls::{OpenSelect, RecorderOutcome, SelectOption};
use flashrail_native::ui::settings::events::SettingsEvents;
use flashrail_native::ui::settings::panels::dictation::KEY_DICTATION_TRIGGER;
use flashrail_native::ui::settings::search::{search_settings, PanelId, RowAnchor};
use flashrail_native::ui::settings::{
    intercept_settings_keys, FocusZone, OpenedSettings, SettingsView,
};
use flashrail_native::ui::theme::{self, Loaded};
use gpui::{
    point, px, size, AppContext, Bounds, Entity, Focusable, TestAppContext, VisualTestContext,
};
use gpui_kit::base::input::InputState;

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
    let harness = open_settings(cx, brain);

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
    assert!(
        harness
            .brain
            .calls()
            .contains(&SettingsCall::GetPreferences),
        "initial load hydrates preferences from SettingsBrain"
    );
}

#[gpui::test]
fn settings_search_jumps_to_target_panel_and_highlights_row_anchor(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeSettingsBrain::new());
    let harness = open_settings(cx, brain);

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
    harness.cx.update(|window, cx| window.draw(cx).clear(cx));
    harness.cx.update(|window, cx| {
        window.simulate_next_frame(cx);
    });
    harness.cx.update(|window, cx| window.draw(cx).clear(cx));
    harness.cx.run_until_parked();

    let (active, highlighted, query, scroll_y) = harness.view.read_with(harness.cx, |view, _| {
        (
            view.active_panel(),
            view.highlighted_anchor(),
            view.search_query().to_string(),
            view.scroll_offset_y(),
        )
    });
    assert_eq!(active, PanelId::Dictation);
    assert_eq!(highlighted, Some(RowAnchor::DictationTranscripts));
    assert!(
        query.is_empty(),
        "committing a search jump clears the query"
    );
    assert!(
        scroll_y < 0.0,
        "jumping to a deep RowAnchor must scroll the viewport down (got scroll_y={scroll_y})"
    );
}

#[gpui::test]
fn settings_five_tier_keyboard_precedence_honors_recorder_select_and_reset(
    cx: &mut TestAppContext,
) {
    let brain = Arc::new(FakeSettingsBrain::new());
    let harness = open_settings(cx, brain);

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

    // Tier 2: Open Select popover blocks unrelated Tier-5 keys (Ctrl+B),
    // navigates with Down, and commits the chosen (key, value) on Enter (M2).
    harness.cx.update(|_, cx| {
        harness.view.update(cx, |view, cx| {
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
    harness.cx.simulate_keystrokes("ctrl-b");
    harness.cx.run_until_parked();
    assert!(
        !harness
            .view
            .read_with(harness.cx, |view, _| view.is_drawer_open()),
        "Tier 2 open Select popover blocks unrelated Tier-5 Ctrl+B"
    );
    harness.cx.simulate_keystrokes("down");
    harness.cx.simulate_keystrokes("enter");
    harness.cx.run_until_parked();
    let (select_open_after_enter, choice) = harness.view.read_with(harness.cx, |view, _| {
        (
            view.open_select().is_some(),
            view.last_select_choice().cloned(),
        )
    });
    assert!(!select_open_after_enter, "Enter closes the Select popover");
    assert_eq!(
        choice,
        Some(("theme".into(), "frost".into())),
        "Enter commits the highlighted Select option"
    );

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
        harness
            .brain
            .calls()
            .contains(&SettingsCall::ResetPanel("general".to_string())),
        "confirming armed Reset must call reset_panel"
    );
}

#[gpui::test]
fn settings_slash_does_not_hijack_focus_from_panel_input(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeSettingsBrain::new());
    let harness = open_settings(cx, brain);

    // Focus an independent panel InputState and press `/`: Search must NOT steal focus (M1).
    let (panel_input, panel_handle, root_handle) = harness.cx.update(|window, cx| {
        let input = cx.new(|cx| InputState::new(window, cx));
        input.update(cx, |field, cx| field.focus(window, cx));
        let panel_handle = input.read(cx).focus_handle(cx);
        let root_handle = harness.view.read(cx).focus_handle(cx);
        (input, panel_handle, root_handle)
    });
    harness.cx.run_until_parked();

    harness.cx.simulate_keystrokes("/");
    harness.cx.run_until_parked();

    let focused_after_panel_slash = harness.cx.update(|window, cx| window.focused(cx));
    assert_eq!(
        focused_after_panel_slash.as_ref(),
        Some(&panel_handle),
        "bare `/` must not hijack focus while a panel InputState is focused"
    );

    // Focusing the root view and pressing `/` DOES move focus into Search.
    harness
        .cx
        .update(|window, cx| window.focus(&root_handle, cx));
    harness.cx.simulate_keystrokes("/");
    harness.cx.run_until_parked();
    let focused_after_root_slash = harness.cx.update(|window, cx| window.focused(cx));
    assert_ne!(
        focused_after_root_slash.as_ref(),
        Some(&root_handle),
        "bare `/` from root focus must move focus to Settings Search"
    );
    assert_ne!(focused_after_root_slash.as_ref(), Some(&panel_handle));
    drop(panel_input);
}

#[gpui::test]
fn settings_portrait_narrow_drawer_and_trouble_banner_work(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeSettingsBrain::new());
    brain.set_troubles(vec![Trouble {
        id: "dictation-hook".into(),
        message: "The dictation shortcut could not be armed.".into(),
        section: Some("dictation".into()),
    }]);
    let harness = open_settings(cx, brain);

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

#[gpui::test]
fn settings_external_preferences_guard_preserves_in_flight_saves_and_refocus_deep_links(
    cx: &mut TestAppContext,
) {
    let brain = Arc::new(FakeSettingsBrain::new());
    let harness = open_settings(cx, brain);

    // Local edit sets notes = true while save_in_flight is simulated active.
    harness.cx.update(|_, cx| {
        harness.view.update(cx, |view, cx| {
            view.update_prefs(|p| p.general.notes = true, cx);
            view.set_save_in_flight_for_test(true);
        });
    });

    // External PreferencesChanged with notes = false must NOT clobber while save_in_flight.
    let mut external = flashrail_core::preferences::Preferences::default();
    external.general.notes = false;
    external.appearance.theme = Theme::FrostLight;
    harness.cx.update(|_, cx| {
        harness.view.update(cx, |view, cx| {
            view.apply_preferences(external.clone(), cx);
        });
    });
    assert!(
        harness
            .view
            .read_with(harness.cx, |view, _| view.prefs().general.notes),
        "PreferencesChanged must not clobber local prefs while save_in_flight"
    );

    // Once save settles, external PreferencesChanged applies and restyles cleanly.
    harness.cx.update(|_, cx| {
        harness.view.update(cx, |view, cx| {
            view.set_save_in_flight_for_test(false);
            view.apply_preferences(external, cx);
        });
    });
    assert!(
        !harness
            .view
            .read_with(harness.cx, |view, _| view.prefs().general.notes),
        "PreferencesChanged applies cleanly once saves settle"
    );
    assert_eq!(
        harness.view.read_with(harness.cx, |view, _| view.theme()),
        Theme::FrostLight
    );

    // Single-instance refocus deep-link moves cleanly between sections on the same view.
    harness.cx.update(|window, cx| {
        harness.view.update(cx, |view, cx| {
            view.navigate_deep_link("shortcuts", window, cx);
        });
    });
    assert_eq!(
        harness
            .view
            .read_with(harness.cx, |view, _| view.active_panel()),
        PanelId::Shortcuts
    );
    harness.cx.update(|window, cx| {
        harness.view.update(cx, |view, cx| {
            view.navigate_deep_link("about", window, cx);
        });
    });
    assert_eq!(
        harness
            .view
            .read_with(harness.cx, |view, _| view.active_panel()),
        PanelId::About
    );
}

#[gpui::test]
fn settings_close_fires_on_closed_once_and_drops_events_cleanly(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeSettingsBrain::new());
    let harness = open_settings(cx, brain);

    let closed_count = Arc::new(AtomicUsize::new(0));
    let counter = closed_count.clone();
    let window_handle = harness.cx.update(|window, cx| {
        harness.view.update(cx, |view, _| {
            view.set_on_closed(Arc::new(move || {
                counter.fetch_add(1, Ordering::SeqCst);
            }));
        });
        window.window_handle()
    });

    // Attach SettingsEvents via OpenedSettings, mirroring drain.rs.
    let bus = Bus::new();
    let events = SettingsEvents::subscribe(&bus);
    assert_eq!(bus.subscribers::<PreferencesChanged>(), 1);
    assert_eq!(bus.subscribers::<StatusChanged>(), 1);

    let opened = OpenedSettings {
        window: window_handle,
        view: harness.view.clone(),
        hwnd: 0x5555,
        backdrop_shown: true,
        events: Some(events.clone()),
    };

    // Repeated close triggers (X / Alt+F4 / CloseSettings) must fire on_closed exactly once.
    harness.cx.update(|window, cx| {
        harness.view.update(cx, |view, cx| {
            view.will_close(window, cx);
            view.will_close(window, cx);
        });
    });
    assert_eq!(closed_count.load(Ordering::SeqCst), 1);

    // Ctrl+W on an already-closed view must remain idempotent and never double-fire on_closed.
    harness.cx.simulate_keystrokes("ctrl-w");
    harness.cx.run_until_parked();
    assert_eq!(closed_count.load(Ordering::SeqCst), 1);

    // Dropping OpenedSettings must unsubscribe all 8 bus channels immediately (C1).
    drop(opened);
    assert_eq!(bus.subscribers::<PreferencesChanged>(), 0);
    assert_eq!(bus.subscribers::<StatusChanged>(), 0);
    bus.publish::<RegistryUpdated>(77);
    assert!(!events.pending());
    assert!(events.take().is_empty());

    // Fresh view: Ctrl+W triggers will_close -> on_closed exactly once.
    let ctrl_w_closed = Arc::new(AtomicUsize::new(0));
    let counter2 = ctrl_w_closed.clone();
    let harness2 = open_settings(cx, Arc::new(FakeSettingsBrain::new()));
    harness2.cx.update(|_, cx| {
        harness2.view.update(cx, |view, _| {
            view.set_on_closed(Arc::new(move || {
                counter2.fetch_add(1, Ordering::SeqCst);
            }));
        });
    });
    harness2.cx.simulate_keystrokes("ctrl-w");
    harness2.cx.run_until_parked();
    assert_eq!(ctrl_w_closed.load(Ordering::SeqCst), 1);
}

#[gpui::test]
fn settings_preload_edit_does_not_overwrite_saved_prefs_with_defaults(cx: &mut TestAppContext) {
    let (gate_tx, gate_rx) = async_channel::bounded::<()>(1);
    let brain = Arc::new(FakeSettingsBrain::new());
    brain.with_state(|s| {
        s.prefs.general.notes = true;
        s.prefs.appearance.theme = Theme::FrostLight;
        s.get_prefs_gate = Some(gate_rx);
    });

    let look = Look::of(&Appearance::default());
    cx.update(|cx| {
        gpui_kit::init(cx);
        theme::apply(look, Loaded::default(), cx);
    });
    let face = theme::typeface(look.font, Loaded::default());
    let view_brain = brain.clone();
    let (view, visual_cx) = cx.add_window_view(|window, cx| {
        let mut view = SettingsView::new(view_brain, look, face, true, window, cx);
        view.read_keys_with(gpui_key_input);
        view
    });

    // Before get_preferences resolves, prefs_loaded is false and update_prefs is a no-op (C1).
    assert!(!view.read_with(visual_cx, |v, _| v.prefs_loaded()));
    visual_cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.update_prefs(|p| p.general.open_at_login = true, cx);
        });
    });
    assert!(
        !brain.calls().contains(&SettingsCall::SetPreferences),
        "pre-load edits must never write default preferences to disk"
    );
    assert!(brain.prefs().general.notes);
    assert!(!brain.prefs().general.open_at_login);

    // Release get_preferences gate -> real user preferences hydrate cleanly.
    let _ = gate_tx.try_send(());
    visual_cx.run_until_parked();
    assert!(view.read_with(visual_cx, |v, _| v.prefs_loaded()));
    assert!(view.read_with(visual_cx, |v, _| v.prefs().general.notes));
    assert_eq!(
        view.read_with(visual_cx, |v, _| v.prefs().appearance.theme),
        Theme::FrostLight
    );
    assert!(brain.prefs().general.notes);
}

#[gpui::test]
fn settings_in_flight_save_merges_deferred_external_and_concurrent_alias(cx: &mut TestAppContext) {
    let (save_tx, save_rx) = async_channel::bounded::<()>(1);
    let brain = Arc::new(FakeSettingsBrain::new());
    let harness = open_settings(cx, brain.clone());

    brain.with_state(|s| {
        s.save_gate = Some(save_rx);
    });

    // Start a local save (paused on save_gate).
    harness.cx.update(|_, cx| {
        harness.view.update(cx, |view, cx| {
            view.update_prefs(|p| p.general.notes = true, cx);
        });
    });

    // While in flight: Core receives an outside alias AND an external PreferencesChanged arrives.
    brain.with_state(|s| {
        s.prefs.aliases.push(Alias {
            command: "git.commit".to_string(),
            alias: "gc".to_string(),
        });
    });
    let mut external = brain.prefs();
    external.appearance.theme = Theme::Oilslick;
    harness.cx.update(|_, cx| {
        harness.view.update(cx, |view, cx| {
            view.apply_preferences(external, cx);
        });
    });

    // Release save_gate -> local edit persists, concurrent alias survives, and
    // deferred external theme merges cleanly (M1).
    let _ = save_tx.try_send(());
    harness.cx.run_until_parked();

    assert!(brain.prefs().general.notes);
    assert_eq!(brain.prefs().aliases.len(), 1);
    assert_eq!(brain.prefs().aliases[0].alias, "gc");
    assert!(harness
        .view
        .read_with(harness.cx, |v, _| v.prefs().general.notes));
    assert_eq!(
        harness
            .view
            .read_with(harness.cx, |v, _| v.prefs().appearance.theme),
        Theme::Oilslick
    );
}

#[gpui::test]
fn settings_reset_cancels_pending_save_and_waits_for_in_flight_save(cx: &mut TestAppContext) {
    let (save_tx, save_rx) = async_channel::bounded::<()>(1);
    let brain = Arc::new(FakeSettingsBrain::new());
    brain.with_state(|s| {
        s.prefs.general.notes = true;
    });
    let harness = open_settings(cx, brain.clone());

    brain.with_state(|s| {
        s.save_gate = Some(save_rx);
    });

    // Save #1 pauses in flight; edit #2 queues pending_save.
    harness.cx.update(|_, cx| {
        harness.view.update(cx, |view, cx| {
            view.update_prefs(|p| p.general.open_at_login = true, cx);
            view.update_prefs(|p| p.general.detailed_log = true, cx);
        });
    });

    // Double-click Reset on General while save #1 is in flight (M3).
    harness.cx.update(|_, cx| {
        harness.view.update(cx, |view, cx| {
            view.press_reset(cx);
            view.press_reset(cx);
        });
    });

    let _ = save_tx.try_send(());
    harness.cx.run_until_parked();

    assert!(
        !brain.prefs().general.open_at_login,
        "reset must not be undone by save #1"
    );
    assert!(
        !brain.prefs().general.detailed_log,
        "queued save #2 must be cancelled by reset"
    );
    assert!(!brain.prefs().general.notes);
    assert!(!harness
        .view
        .read_with(harness.cx, |v, _| v.prefs().general.detailed_log));
}

#[gpui::test]
fn settings_failed_save_rolls_back_control_and_shows_error_banner(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeSettingsBrain::new());
    let harness = open_settings(cx, brain.clone());

    brain.with_state(|s| {
        s.save_error = Some("disk full".to_string());
    });

    harness.cx.update(|_, cx| {
        harness.view.update(cx, |view, cx| {
            view.update_prefs(|p| p.general.notes = true, cx);
        });
    });
    harness.cx.run_until_parked();

    assert!(
        !harness
            .view
            .read_with(harness.cx, |v, _| v.prefs().general.notes),
        "failed save must roll back UI state to last saved snapshot (M4)"
    );
    let err = harness
        .view
        .read_with(harness.cx, |v, _| v.save_error().map(str::to_string));
    assert!(
        err.as_deref().is_some_and(|e| e.contains("disk full")),
        "persistent save error banner must report the failure, got {err:?}"
    );
}

#[gpui::test]
fn settings_recorder_clear_reports_restored_default_and_ctrl_w_closes_over_dropdown(
    cx: &mut TestAppContext,
) {
    let brain = Arc::new(FakeSettingsBrain::new());
    let harness = open_settings(cx, brain);

    // R1: pressing Delete on dictation trigger clears the shortcut honestly to "",
    // while Backspace restores the Ctrl+Alt+D default.
    harness.cx.update(|_, cx| {
        harness.view.update(cx, |view, cx| {
            view.start_recording_key(KEY_DICTATION_TRIGGER, cx);
        });
    });
    harness.cx.simulate_keystrokes("delete");
    harness.cx.run_until_parked();
    assert_eq!(
        harness
            .view
            .read_with(harness.cx, |v, _| v.status_note().map(str::to_string))
            .as_deref(),
        Some("Shortcut cleared")
    );
    harness.view.read_with(harness.cx, |v, _| {
        assert!(v.prefs().dictation.shortcut_modifier.is_empty());
        assert!(v.prefs().dictation.shortcut_key.is_empty());
    });

    harness.cx.update(|_, cx| {
        harness.view.update(cx, |view, cx| {
            view.start_recording_key(KEY_DICTATION_TRIGGER, cx);
        });
    });
    harness.cx.simulate_keystrokes("backspace");
    harness.cx.run_until_parked();
    assert_eq!(
        harness
            .view
            .read_with(harness.cx, |v, _| v.status_note().map(str::to_string))
            .as_deref(),
        Some("Restored default (Ctrl+Alt+D)")
    );

    // m2: Ctrl+W closes an open dropdown and falls through to closing Settings.
    let closed_count = Arc::new(AtomicUsize::new(0));
    let counter = closed_count.clone();
    harness.cx.update(|_, cx| {
        harness.view.update(cx, |view, cx| {
            view.set_on_closed(Arc::new(move || {
                counter.fetch_add(1, Ordering::SeqCst);
            }));
            view.show_select(
                OpenSelect {
                    key: "test.select".into(),
                    options: vec![SelectOption {
                        value: "a".into(),
                        label: "Alpha".into(),
                    }],
                    selected: "a".into(),
                    highlighted: 0,
                    trigger_bounds: Bounds::new(
                        point(px(20.0), px(20.0)),
                        size(px(160.0), px(30.0)),
                    ),
                },
                cx,
            );
        });
    });
    harness.cx.simulate_keystrokes("ctrl-w");
    harness.cx.run_until_parked();
    assert_eq!(closed_count.load(Ordering::SeqCst), 1);
}

#[gpui::test]
fn settings_multi_save_batch_keeps_save_one_when_earlier_external_arrives(cx: &mut TestAppContext) {
    let (save_tx, save_rx) = async_channel::bounded::<()>(1);
    let brain = Arc::new(FakeSettingsBrain::new());
    let harness = open_settings(cx, brain.clone());

    brain.with_state(|s| {
        s.save_gate = Some(save_rx);
    });

    // Save #1 (paused) sets notes = true; edit #2 queues detailed_log = true.
    harness.cx.update(|_, cx| {
        harness.view.update(cx, |view, cx| {
            view.update_prefs(|p| p.general.notes = true, cx);
            view.update_prefs(|p| p.general.detailed_log = true, cx);
        });
    });

    // An external PreferencesChanged captured BEFORE Save #1 (notes = false,
    // theme = Oilslick) arrives while Save #1 is still in flight.
    let mut external = flashrail_core::preferences::Preferences::default();
    external.general.notes = false;
    external.appearance.theme = Theme::Oilslick;
    harness.cx.update(|_, cx| {
        harness.view.update(cx, |view, cx| {
            view.apply_preferences(external, cx);
        });
    });

    // Release Save #1 -> Save #2 runs and finishes -> batch_base merge must keep
    // BOTH Save #1 (notes = true) AND Save #2 (detailed_log = true) AND external theme (M1).
    let _ = save_tx.try_send(());
    harness.cx.run_until_parked();

    assert!(harness
        .view
        .read_with(harness.cx, |v, _| v.prefs().general.notes));
    assert!(harness
        .view
        .read_with(harness.cx, |v, _| v.prefs().general.detailed_log));
    assert_eq!(
        harness
            .view
            .read_with(harness.cx, |v, _| v.prefs().appearance.theme),
        Theme::Oilslick
    );
}

#[gpui::test]
fn settings_close_awaits_in_flight_save_before_sending_final_patch(cx: &mut TestAppContext) {
    let (save_tx, save_rx) = async_channel::bounded::<()>(1);
    let brain = Arc::new(FakeSettingsBrain::new());
    let harness = open_settings(cx, brain.clone());

    brain.with_state(|s| {
        s.save_gate = Some(save_rx);
    });

    // Save #1 pauses in flight; Edit #2 queues pending_save.
    harness.cx.update(|_, cx| {
        harness.view.update(cx, |view, cx| {
            view.update_prefs(|p| p.general.notes = true, cx);
            view.update_prefs(|p| p.general.detailed_log = true, cx);
        });
    });

    // Close window while Save #1 is still blocked on save_gate (M2).
    harness.cx.update(|window, cx| {
        harness.view.update(cx, |view, cx| {
            view.will_close(window, cx);
        });
    });

    // Final patch MUST NOT have run while Save #1 is still blocked!
    assert_eq!(
        brain
            .calls()
            .iter()
            .filter(|c| **c == SettingsCall::SetPreferences)
            .count(),
        0,
        "deferred final save must wait for Save #1 before calling patch_preferences"
    );

    // Release Save #1 -> Save #1 finishes first, then deferred final patch persists Edit #2.
    let _ = save_tx.try_send(());
    harness.cx.run_until_parked();

    assert!(brain.prefs().general.notes);
    assert!(brain.prefs().general.detailed_log);
}

#[gpui::test]
fn settings_keyboard_navigation_tabs_sidebar_and_activates_panel_controls(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeSettingsBrain::new());
    let harness = open_settings(cx, brain);
    harness.cx.update(|window, cx| window.draw(cx).clear(cx));
    harness.cx.run_until_parked();

    // Tab enters sidebar focus on active panel (General = index 0).
    harness.cx.simulate_keystrokes("tab");
    harness.cx.run_until_parked();
    assert_eq!(
        harness.view.read_with(harness.cx, |v, _| v.focus_zone()),
        FocusZone::Sidebar(0)
    );

    // Down moves to the next panel in sidebar order (Appearance).
    harness.cx.simulate_keystrokes("down");
    harness.cx.run_until_parked();
    assert_eq!(
        harness.view.read_with(harness.cx, |v, _| v.active_panel()),
        PanelId::Appearance
    );
    assert_eq!(
        harness.view.read_with(harness.cx, |v, _| v.focus_zone()),
        FocusZone::Sidebar(1)
    );

    // Up returns to General; Tab enters Panel(0) (Open at login toggle) and Space toggles it.
    harness.cx.simulate_keystrokes("up");
    harness.cx.run_until_parked();
    harness.cx.update(|window, cx| window.draw(cx).clear(cx));
    harness.cx.run_until_parked();
    assert_eq!(
        harness.view.read_with(harness.cx, |v, _| v.active_panel()),
        PanelId::General
    );
    let before = harness
        .view
        .read_with(harness.cx, |v, _| v.prefs().general.open_at_login);
    harness.cx.simulate_keystrokes("tab");
    harness.cx.run_until_parked();
    assert_eq!(
        harness.view.read_with(harness.cx, |v, _| v.focus_zone()),
        FocusZone::Panel(0)
    );
    harness.cx.simulate_keystrokes("space");
    harness.cx.run_until_parked();
    let after = harness
        .view
        .read_with(harness.cx, |v, _| v.prefs().general.open_at_login);
    assert_ne!(
        before, after,
        "Space on focused toggle must flip open_at_login"
    );
}

#[gpui::test]
fn settings_reset_undo_and_search_synonyms_work(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeSettingsBrain::new());
    let catalogue = brain.list_own_settings();
    for query in [
        "dark", "light", "color", "colour", "accent", "glass", "font",
    ] {
        let hits = search_settings(query, &catalogue);
        assert!(
            hits.iter().any(|m| m.panel == PanelId::Appearance),
            "Settings search for {query:?} must find Appearance"
        );
    }

    brain.with_state(|s| {
        s.prefs.general.open_at_login = true;
    });
    let harness = open_settings(cx, brain);
    assert!(harness
        .view
        .read_with(harness.cx, |v, _| v.prefs().general.open_at_login));

    // Two-click Reset arms with panel name, resets, and exposes Undo to restore pre-reset prefs.
    harness.cx.update(|_, cx| {
        harness.view.update(cx, |view, cx| {
            view.press_reset(cx);
            view.press_reset(cx);
        });
    });
    harness.cx.run_until_parked();
    assert!(
        !harness
            .view
            .read_with(harness.cx, |v, _| v.prefs().general.open_at_login),
        "Reset must reset general.open_at_login back to default"
    );
    assert!(
        harness
            .view
            .read_with(harness.cx, |v, _| v.has_reset_undo()),
        "Undo must be offered right after Reset"
    );
    harness.cx.update(|_, cx| {
        harness.view.update(cx, |view, cx| {
            view.undo_reset(cx);
        });
    });
    harness.cx.run_until_parked();
    assert!(
        harness
            .view
            .read_with(harness.cx, |v, _| v.prefs().general.open_at_login),
        "Undo must restore pre-reset preferences"
    );
}
