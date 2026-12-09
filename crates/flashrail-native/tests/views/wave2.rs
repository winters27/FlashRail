//! GPUI view tests for Wave 2 native embedded views:
//! - App Volume (`flashrail:appVolume`)
//! - Processes (`flashrail:processes`)
//! - Window Controls / Press On Screen (`flashrail:controls`)
//! - Save Workspace (`flashrail:save-workspace`)
//! - Widgets Board (`flashrail:widgets`) + Live Launcher Chin Strip (`footer-widgets`)
//! - Extension Store (`flashrail:store` & `flashrail:store-updates`)

use std::sync::Arc;

use flashrail_core::action::ActionInfo;
use flashrail_core::launcher::marks::{letter, Icon};
use flashrail_core::launcher::rows::{self, Row};
use flashrail_core::preferences::Widgets;
use flashrail_core::presenter::Summon;
use flashrail_core::store::capability::Reached;
use flashrail_core::store::install::{Preparation, PreparedCommand};
use flashrail_core::store::{Browse, Category, Row as StoreRow};
use flashrail_core::weather::Weather;
use flashrail_native::shell::Command;
use flashrail_native::ui::brain::{BrainCall, FakeBrain};
use flashrail_native::ui::launcher::LauncherMode;
use flashrail_native::ui::store::StoreScope;
use flashrail_native::ui::wave2_list::{parse_process_meta, parse_volume, ListSubviewKind};
use gpui::TestAppContext;

use crate::{open_over, Launcher};

fn make_row(id: &str, mode: &str, title: &str, subtitle: &str, kind: &str) -> Row {
    Row {
        id: id.to_string(),
        title: title.to_string(),
        subtitle: subtitle.to_string(),
        source: subtitle.to_string(),
        kind: kind.to_string(),
        mode: mode.to_string(),
        target: title.to_string(),
        group: rows::group(None, mode, kind),
        icon: Icon::Letter(letter(title)),
        ..Row::default()
    }
}

fn summon(launcher: &mut Launcher, request: Summon) {
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|window, cx| view.update(cx, |v, cx| v.summoned_for(&request, window, cx)));
    launcher.cx.run_until_parked();
}

#[gpui::test]
fn app_volume_opens_navigates_nudges_and_resumes_across_hide(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeBrain::new());
    let mut discord = make_row(
        "appvol:discord.exe",
        "appvol",
        "Discord",
        "Muted, was at 40%",
        "Audio",
    );
    discord.toggle = Some(false);
    assert_eq!(parse_volume(&discord), (40, true));

    brain.set_app_volume_rows(vec![
        make_row("appvol:spotify.exe", "appvol", "Spotify", "80%", "Audio"),
        discord,
    ]);
    let mut launcher = open_over(cx, brain.clone());

    summon(&mut launcher, Summon::Run("flashrail:appVolume".into()));
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::ListSubview(s) if s.kind == ListSubviewKind::AppVolume && s.rows.len() == 2
    )));

    // Right arrow bumps volume via real core action ID.
    launcher.pressed("right");
    assert!(launcher.calls().iter().any(|c| matches!(
        c,
        BrainCall::RunAction(id, _) if id == "flashrail.audio.session.louder"
    )));

    // Enter toggles mute via real core action ID.
    launcher.pressed("enter");
    assert!(launcher.calls().iter().any(|c| matches!(
        c,
        BrainCall::RunAction(id, _) if id == "flashrail.audio.session.mute"
    )));

    // Ctrl+Left still nudges volume even when a filter query is typed.
    launcher.typed("spot");
    launcher.pressed("ctrl-left");
    assert!(launcher.calls().iter().any(|c| matches!(
        c,
        BrainCall::RunAction(id, _) if id == "flashrail.audio.session.quieter"
    )));

    // Hide keeps App Volume mode open (resuming) while clearing transient action queues.
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|window, cx| view.update(cx, |v, cx| v.put_away(window, cx)));
    launcher.cx.run_until_parked();
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::ListSubview(s)
            if s.kind == ListSubviewKind::AppVolume && s.pending_action.is_none()
    )));

    // Escape clears filter first, then returns cleanly to Root.
    launcher.pressed("escape");
    launcher.pressed("escape");
    assert!(launcher
        .view
        .read_with(launcher.cx, |v, _| matches!(v.mode(), LauncherMode::Root)));
}

#[gpui::test]
fn processes_opens_ctrl_k_drawer_and_quits(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeBrain::new());
    let mut code = make_row("proc:1001", "process", "Code", "1434 MB, has a window", "Process");
    code.target = "1001".into();
    assert_eq!(parse_process_meta(&code), (1434, true));
    let gb_row = make_row("proc:1002", "process", "Studio", "1.5 GB · Window", "Process");
    assert_eq!(parse_process_meta(&gb_row), (1536, true));

    brain.set_process_rows(vec![
        code,
        make_row("proc:2002", "process", "Rust Analyzer", "512 MB", "Process"),
    ]);
    brain.set_actions(
        vec![
            ActionInfo {
                id: "flashrail.process.quit".into(),
                title: "Quit".into(),
                icon: "",
                shortcut: None,
                primary: true,
                destructive: false,
            },
            ActionInfo {
                id: "flashrail.process.forceQuit".into(),
                title: "Force Quit".into(),
                icon: "",
                shortcut: None,
                primary: false,
                destructive: true,
            },
        ],
        ("Quit sent".into(), None),
    );
    let mut launcher = open_over(cx, brain);

    summon(&mut launcher, Summon::Run("flashrail:processes".into()));
    launcher.pressed("ctrl-k");
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::ListSubview(s)
            if s.kind == ListSubviewKind::Processes
                && s.actions_open
                && s.panel_actions.len() == 2
    )));

    // Escape closes the action drawer first without exiting Processes.
    launcher.pressed("escape");
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::ListSubview(s) if s.kind == ListSubviewKind::Processes && !s.actions_open
    )));

    // Enter quits selected process via real core action ID.
    launcher.pressed("enter");
    assert!(launcher.calls().iter().any(|c| matches!(
        c,
        BrainCall::RunAction(id, _) if id == "flashrail.process.quit"
    )));
}

#[gpui::test]
fn controls_hides_launcher_on_press_and_resets_to_root_on_hide(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeBrain::new());
    brain.set_control_rows(Ok(vec![make_row(
        "ctrl:0",
        "control",
        "Submit",
        "Button",
        "Button",
    )]));
    let mut launcher = open_over(cx, brain);

    summon(&mut launcher, Summon::Run("flashrail:controls".into()));
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::ListSubview(s) if s.kind == ListSubviewKind::Controls && s.rows.len() == 1
    )));

    // Pressing Enter runs flashrail.control.press and sends Command::Hide (not bare dismissing).
    launcher.pressed("enter");
    assert!(launcher.calls().iter().any(|c| matches!(
        c,
        BrainCall::RunAction(id, _) if id == "flashrail.control.press"
    )));
    assert!(launcher
        .commands()
        .iter()
        .any(|c| matches!(c, Command::Hide)));

    // Controls is transient: hiding resets back to Root.
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|window, cx| view.update(cx, |v, cx| v.put_away(window, cx)));
    launcher.cx.run_until_parked();
    assert!(launcher
        .view
        .read_with(launcher.cx, |v, _| matches!(v.mode(), LauncherMode::Root)));
}

#[gpui::test]
fn save_workspace_validates_empty_name_clears_error_on_edit_and_commits(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeBrain::new());
    brain.set_workspace_windows(4);
    let mut launcher = open_over(cx, brain);

    summon(&mut launcher, Summon::Run("flashrail:save-workspace".into()));
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::NamingWorkspace(s) if s.window_count == Some(4)
    )));

    // Empty name stays on NamingWorkspace with an inline error.
    launcher.pressed("enter");
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::NamingWorkspace(s) if s.error.is_some()
    )));

    // Typing clears the inline error immediately.
    launcher.typed("Studio");
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::NamingWorkspace(s) if s.error.is_none()
    )));

    // Pressing Enter calls save_workspace and returns to Root.
    launcher.pressed("enter");
    assert!(launcher
        .calls()
        .contains(&BrainCall::SaveWorkspace("Studio".into())));
    assert!(launcher
        .view
        .read_with(launcher.cx, |v, _| matches!(v.mode(), LauncherMode::Root)));
}

#[gpui::test]
fn widgets_board_supports_keyboard_pinning_and_stays_quiet_when_hidden(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeBrain::new());
    let mut prefs = Widgets::default();
    prefs.pinned = vec!["clock".into(), "weather".into()];
    brain.set_widgets_prefs(prefs);
    brain.set_world_clocks(vec![(
        "London".into(),
        Some(flashrail_core::zones::Reading {
            city: "London".into(),
            key: "GMT Standard Time".into(),
            clock: "18:00".into(),
            weekday: "Wed".into(),
            offset_minutes: 480,
        }),
    )]);
    brain.set_weather(Ok(Weather {
        place: "Seattle".into(),
        temperature: 58.0,
        feels_like: 56.0,
        high: 62.0,
        low: 48.0,
        code: 3,
        is_day: true,
        unit: 'F',
    }));
    let mut launcher = open_over(cx, brain);

    // Pinned widgets are loaded into the launcher chin cache once summoned.
    assert!(launcher.view.read_with(launcher.cx, |v, _| v
        .widgets()
        .prefs
        .pinned
        .len()
        == 2
        && v.widgets()
            .weather
            .as_ref()
            .is_some_and(|r| r.as_ref().is_ok_and(|w| w.place == "Seattle"))));

    summon(&mut launcher, Summon::Run("flashrail:widgets".into()));
    assert!(launcher
        .view
        .read_with(launcher.cx, |v, _| matches!(v.mode(), LauncherMode::Widgets(_))));

    // Typing does not pollute the query; Enter toggles pin on the focused tile (Clock).
    launcher.typed("abc");
    assert_eq!(launcher.query(), "");
    launcher.pressed("enter");
    assert!(launcher
        .calls()
        .contains(&BrainCall::SetWidgetPinned("clock".into(), false)));

    // Hiding drops the owned tick task and prevents hidden weather fetches.
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|window, cx| view.update(cx, |v, cx| v.put_away(window, cx)));
    launcher.cx.run_until_parked();
    assert!(launcher
        .view
        .read_with(launcher.cx, |v, _| v.widgets().tick_task.is_none()));
    let before = launcher.calls().len();
    launcher
        .cx
        .update(|_, cx| view.update(cx, |v, cx| v.refresh_widgets(cx)));
    launcher.cx.run_until_parked();
    assert!(
        !launcher.calls()[before..]
            .iter()
            .any(|c| matches!(c, BrainCall::WeatherNow | BrainCall::WorldClockReadings)),
        "hidden widgets board must not fetch weather or world clocks"
    );

    launcher.pressed("escape");
    assert!(launcher
        .view
        .read_with(launcher.cx, |v, _| matches!(v.mode(), LauncherMode::Root)));
}

#[gpui::test]
fn store_browses_prepares_guards_settle_and_discards_on_hide_or_escape(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeBrain::new());
    brain.set_store_ready(true);
    brain.set_store_browse(Ok(Browse {
        rows: vec![StoreRow {
            name: "linear".into(),
            folder: "extensions/linear".into(),
            title: "Linear".into(),
            description: "Track issues fast.".into(),
            author: "linear".into(),
            author_name: "Linear".into(),
            author_avatar: String::new(),
            categories: vec!["Productivity".into()],
            mark: "check",
            platforms: vec!["Windows".into()],
            downloads: 42_000,
            revision: "abc1234".into(),
            icon: String::new(),
            commands: vec![],
            installed: None,
            blocked: None,
            source_url: String::new(),
            native: false,
        }],
        categories: vec![Category {
            name: "Productivity".into(),
            count: 1,
            mark: "check",
        }],
        matched: 1,
        total: 1,
        hidden: 0,
        updates: 0,
        fetched_at: 1_796_780_000,
    }));
    brain.set_store_preparation(Some(Preparation {
        name: "linear".into(),
        title: "Linear".into(),
        revision: "abc1234".into(),
        folder: "extensions/linear".into(),
        icon: String::new(),
        source_url: String::new(),
        files: 4,
        bytes: 4096,
        commands: vec![PreparedCommand {
            name: "issues".into(),
            title: "Issues".into(),
            description: "Browse issues".into(),
            mode: "view".into(),
            runnable: true,
        }],
        capabilities: vec![Reached {
            id: "network".into(),
            title: "Network".into(),
            detail: "Calls Linear API".into(),
            seen_in: vec!["src/index.tsx".into()],
            mediated: false,
        }],
        packages: vec!["@linear/sdk".into()],
        secrets: vec![],
        api_warning: None,
        mac_only: vec![],
        refused: vec!["Menu bar command skipped on Windows.".into()],
        not_enforced: "Unmediated capabilities run in Node.",
    }));

    let mut launcher = open_over(cx, brain);
    summon(&mut launcher, Summon::Run("flashrail:store".into()));
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::Store(s) if s.scope == StoreScope::All && s.rows().len() == 1
    )));

    // Ctrl+T cycles scope All -> Installed -> Updates -> All.
    launcher.pressed("ctrl-t");
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::Store(s) if s.scope == StoreScope::Installed
    )));
    launcher.pressed("ctrl-t");
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::Store(s) if s.scope == StoreScope::Updates
    )));
    launcher.pressed("ctrl-t");
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::Store(s) if s.scope == StoreScope::All
    )));

    // Enter opens detail; Enter again prepares install (capability review).
    launcher.pressed("enter");
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::Store(s) if s.opened.is_some() && s.deciding.is_none()
    )));

    launcher.pressed("enter");
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::Store(s) if s.deciding.is_some()
    )));
    assert!(launcher
        .calls()
        .contains(&BrainCall::StorePrepare("linear".into())));

    // Immediate Enter inside 700 ms settle window must NOT trigger store_install.
    launcher.pressed("enter");
    assert!(!launcher
        .calls()
        .iter()
        .any(|c| matches!(c, BrainCall::StoreInstall(_))));

    // Escape from capability review discards staging and stays in detail.
    launcher.pressed("escape");
    assert!(launcher.calls().contains(&BrainCall::StoreDiscard));
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::Store(s) if s.deciding.is_none() && s.opened.is_some()
    )));

    // Re-prepare and verify switching directly to Clipboard via hotkey also discards staging.
    launcher.pressed("enter");
    let discards_switch_before = launcher
        .calls()
        .iter()
        .filter(|c| matches!(c, BrainCall::StoreDiscard))
        .count();
    summon(&mut launcher, Summon::Run("flashrail:clipboard".into()));
    let discards_switch_after = launcher
        .calls()
        .iter()
        .filter(|c| matches!(c, BrainCall::StoreDiscard))
        .count();
    assert_eq!(
        discards_switch_after,
        discards_switch_before + 1,
        "switching from Store Capability Review to Clipboard must discard staging"
    );

    // Return to Store, re-prepare, and verify hiding the launcher also discards staging.
    summon(&mut launcher, Summon::Run("flashrail:store".into()));
    launcher.pressed("enter");
    launcher.pressed("enter");
    let discards_before = launcher
        .calls()
        .iter()
        .filter(|c| matches!(c, BrainCall::StoreDiscard))
        .count();
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|window, cx| view.update(cx, |v, cx| v.put_away(window, cx)));
    launcher.cx.run_until_parked();
    let discards_after = launcher
        .calls()
        .iter()
        .filter(|c| matches!(c, BrainCall::StoreDiscard))
        .count();
    assert_eq!(
        discards_after,
        discards_before + 1,
        "hiding while Capability Review is open must discard staging"
    );

    // Escape from detail returns to browse list; Escape again exits to Root.
    launcher.pressed("escape");
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::Store(s) if s.opened.is_none()
    )));
    launcher.pressed("escape");
    assert!(launcher
        .view
        .read_with(launcher.cx, |v, _| matches!(v.mode(), LauncherMode::Root)));
}
