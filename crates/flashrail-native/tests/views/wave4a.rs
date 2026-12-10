//! Headless GPUI tests for Wave 4A: Window Switcher, First-Run Welcome, KeySheet,
//! standalone Note window, and floating Dictation pill.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use flashrail_core::bus::Bus;
use flashrail_core::dictation::panel::{
    DictationBands, DictationHidden, DictationStatus, PanelStatus,
};
use flashrail_core::keysheet::{KeyLine, KeySection, OPENING};
use flashrail_core::launcher::rows::Row;
use flashrail_core::preferences::Appearance;
use flashrail_core::presenter::{Look, Summon};
use flashrail_core::welcome::{greeting, Does, Facts};
use flashrail_native::ui::brain::{BrainCall, FakeBrain};
use flashrail_native::ui::dictation::{DictationEvents, DictationView, COUNT};
use flashrail_native::ui::launcher::LauncherMode;
use flashrail_native::ui::note::{FakeNoteBrain, NoteView, Standing};
use flashrail_native::ui::theme;
use gpui::TestAppContext;

use crate::open_over;

fn win_row(id: &str, title: &str, app: &str) -> Row {
    Row {
        id: format!("window:{id}"),
        mode: "window".into(),
        target: id.into(),
        title: title.into(),
        subtitle: app.into(),
        program: Some(app.into()),
        ..Default::default()
    }
}

#[gpui::test]
fn switcher_searches_previews_focuses_and_forgets_on_escape(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeBrain::new());
    brain.set_switcher_windows(vec![
        win_row("101", "Editor - VS Code", "VS Code"),
        win_row("102", "Terminal - pwsh", "Windows Terminal · Minimized"),
    ]);
    brain.set_window_preview(
        "101",
        flashrail_core::capture::Shot {
            width: 4,
            height: 4,
            pixels: [120u8, 80, 40, 255].repeat(16),
        }
        .to_png()
        .unwrap(),
    );
    let mut launcher = open_over(cx, brain);

    let view = launcher.view.clone();
    launcher.cx.update(|window, cx| {
        view.update(cx, |v, cx| v.summoned_for(&Summon::Switcher, window, cx))
    });
    launcher.cx.run_until_parked();
    launcher
        .cx
        .background_executor
        .advance_clock(Duration::from_millis(120));
    launcher.cx.run_until_parked();

    let calls = launcher.calls();
    assert!(calls.contains(&BrainCall::SearchWindows(String::new())));
    assert!(calls.contains(&BrainCall::WindowPreview("101".into())));

    let preview_shown = launcher.view.read_with(launcher.cx, |v, _| match v.mode() {
        LauncherMode::Switcher(s) => s.preview_shown && s.preview_image.is_some(),
        _ => false,
    });
    assert!(preview_shown, "first window preview should open sticky strip");

    launcher.pressed("down");
    launcher.cx.run_until_parked();
    launcher
        .cx
        .background_executor
        .advance_clock(Duration::from_millis(120));
    launcher.cx.run_until_parked();
    assert!(
        !launcher
            .calls()
            .contains(&BrainCall::WindowPreview("102".into())),
        "minimized window must skip live thumbnail capture"
    );

    launcher.pressed("escape");
    launcher.cx.run_until_parked();
    assert!(launcher.calls().contains(&BrainCall::ForgetWindowPreviews));
}

#[gpui::test]
fn welcome_opens_keysheet_and_finishes_to_root(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeBrain::new());
    let sample = greeting(&Facts {
        windows_key: true,
        summon: "Alt+Space",
        summon_taken: false,
        tray: true,
        roots: vec!["C:\\Users\\Test".into()],
    });
    let show_keys_idx = sample
        .steps
        .iter()
        .position(|s| s.does == Does::ShowKeys)
        .expect("welcome includes ShowKeys step");
    let finish_idx = sample
        .steps
        .iter()
        .position(|s| s.does == Does::Finish)
        .expect("welcome includes Finish step");

    brain.set_welcome(Some(sample));
    brain.set_key_sheet(vec![KeySection {
        title: OPENING,
        keys: vec![KeyLine {
            chord: "Win".into(),
            does: "Open FlashRail".into(),
            changed: false,
            contested: false,
            refused: false,
        }],
    }]);
    let mut launcher = open_over(cx, brain);

    let view = launcher.view.clone();
    launcher.cx.update(|window, cx| {
        view.update(cx, |v, cx| v.summoned_for(&Summon::Welcome, window, cx))
    });
    launcher.cx.run_until_parked();
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::Welcome(s) if s.welcome.is_some()
    )));

    for _ in 0..show_keys_idx {
        launcher.pressed("down");
    }
    launcher.pressed("enter");
    launcher.cx.run_until_parked();
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::KeySheet(s) if !s.sections.is_empty() && s.return_to_welcome.is_some()
    )));

    launcher.pressed("escape");
    launcher.cx.run_until_parked();
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::Welcome(s) if s.welcome.is_some() && s.selected == show_keys_idx
    )));

    for _ in show_keys_idx..finish_idx {
        launcher.pressed("down");
    }
    launcher.pressed("enter");
    launcher.cx.run_until_parked();
    assert!(launcher
        .view
        .read_with(launcher.cx, |v, _| matches!(v.mode(), LauncherMode::Root)));
}

#[gpui::test]
fn note_view_loads_saves_on_flush_and_deletes_cleanly(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeNoteBrain::new());
    brain.insert("n1", "initial text");
    brain.insert("n2", "second note");
    let look = Look::of(&Appearance::default());
    let face = theme::typeface(look.font, theme::Loaded::default());
    let b_ref = brain.clone();

    let (view, vcx) = cx.add_window_view(|window, cx| {
        NoteView::new(b_ref, "n1".into(), look, face, false, None, window, cx)
    });
    vcx.run_until_parked();

    assert_eq!(view.read_with(vcx, |v, _| v.note_id().to_string()), "n1");
    assert_eq!(
        view.read_with(vcx, |v, cx| v.current_text(cx)),
        "initial text"
    );
    assert_eq!(view.read_with(vcx, |v, _| v.standing()), Standing::Saved);

    view.update_in(vcx, |v, window, cx| {
        v.set_editor_text("edited body", window, cx);
    });
    vcx.run_until_parked();
    assert_eq!(view.read_with(vcx, |v, _| v.standing()), Standing::Unsaved);

    let release_write = brain.hold_next_write();
    view.update(vcx, |v, cx| v.flush_now(cx));
    vcx.run_until_parked();
    assert_eq!(view.read_with(vcx, |v, _| v.standing()), Standing::Saving);

    view.update_in(vcx, |v, window, cx| {
        v.open_note("n2".into(), window, cx);
    });
    vcx.run_until_parked();
    assert_eq!(
        view.read_with(vcx, |v, _| v.note_id().to_string()),
        "n1",
        "must not switch to n2 while n1 write is still in flight"
    );

    let _ = release_write.try_send(());
    vcx.run_until_parked();
    assert_eq!(
        brain.stored_text("n1").as_deref(),
        Some("edited body"),
        "n1 edit must be saved before loading n2"
    );
    assert_eq!(view.read_with(vcx, |v, _| v.note_id().to_string()), "n2");
    assert_eq!(
        view.read_with(vcx, |v, cx| v.current_text(cx)),
        "second note"
    );

    view.update_in(vcx, |v, window, cx| {
        v.trigger_delete_click(window, cx);
    });
    vcx.run_until_parked();
    assert!(view.read_with(vcx, |v, _| v.is_delete_armed()));
    assert_eq!(brain.stored_text("n2").as_deref(), Some("second note"));

    view.update_in(vcx, |v, window, cx| {
        v.trigger_delete_click(window, cx);
    });
    vcx.run_until_parked();
    assert!(brain.stored_text("n2").is_none());

    brain.set_fail_reads(Some("disk busy".into()));
    view.update_in(vcx, |v, window, cx| {
        v.open_note("n1".into(), window, cx);
    });
    vcx.run_until_parked();
    assert_eq!(
        view.read_with(vcx, |v, _| v.load_error().map(str::to_string)),
        Some("disk busy".to_string())
    );

    brain.set_fail_reads(None);
    view.update_in(vcx, |v, window, cx| {
        v.open_note("n1".into(), window, cx);
    });
    vcx.run_until_parked();
    assert_eq!(
        view.read_with(vcx, |v, cx| v.current_text(cx)),
        "edited body"
    );

    view.update_in(vcx, |v, window, cx| {
        v.open_note(String::new(), window, cx);
    });
    vcx.run_until_parked();
    assert_eq!(view.read_with(vcx, |v, _| v.note_id().to_string()), "");
    assert_eq!(
        view.read_with(vcx, |v, cx| v.current_text(cx)),
        "",
        "opening a blank note while another note is open must clear Textarea synchronously"
    );
}

#[gpui::test]
fn dictation_view_follows_bus_status_bands_and_hide(cx: &mut TestAppContext) {
    let bus = Bus::new();
    let events = DictationEvents::subscribe(&bus);
    let events_check = Arc::clone(&events);
    let hide_count = Arc::new(AtomicUsize::new(0));
    let hide_cb_count = Arc::clone(&hide_count);
    let on_hide: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        hide_cb_count.fetch_add(1, Ordering::SeqCst);
    });
    let look = Look::of(&Appearance::default());
    let face = theme::typeface(look.font, theme::Loaded::default());

    let (view, vcx) = cx.add_window_view(|_, cx| {
        let mut v = DictationView::new(
            PanelStatus::Listening,
            look,
            face,
            true,
            "Escape".into(),
            Some(on_hide),
            cx,
        );
        v.attach_events(events, cx);
        v
    });
    vcx.run_until_parked();

    bus.publish::<DictationBands>(vec![0.8; COUNT]);
    bus.publish::<DictationStatus>(PanelStatus::Transcribing);
    vcx.run_until_parked();
    assert_eq!(
        view.read_with(vcx, |v, _| v.status()),
        PanelStatus::Transcribing
    );
    let center = view.read_with(vcx, |v, _| v.waveform_shown()[COUNT / 2]);
    assert!(
        center > 0.5,
        "reduced-motion Transcribing must show a visible static center pulse, got {center}"
    );

    bus.publish::<DictationStatus>(PanelStatus::Saved);
    vcx.run_until_parked();
    assert_eq!(view.read_with(vcx, |v, _| v.status()), PanelStatus::Saved);

    bus.publish::<DictationStatus>(PanelStatus::Copied);
    vcx.run_until_parked();
    assert_eq!(view.read_with(vcx, |v, _| v.status()), PanelStatus::Copied);

    bus.publish::<DictationHidden>(());
    vcx.run_until_parked();
    assert!(!view.read_with(vcx, |v, _| v.is_visible_state()));
    assert_eq!(hide_count.load(Ordering::SeqCst), 1);

    events_check.unsubscribe();
    assert_eq!(bus.subscribers::<DictationStatus>(), 0);
    assert_eq!(bus.subscribers::<DictationBands>(), 0);
    assert_eq!(bus.subscribers::<DictationHidden>(), 0);
}
