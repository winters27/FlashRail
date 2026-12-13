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
    prefs.place.name = "Seattle".into();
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
        hours: Vec::new(),
    }));
    let mut launcher = open_over(cx, brain);

    // The default row's cards are read once summoned, the weather for its named place.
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
            .any(|c| matches!(c, BrainCall::WeatherNow | BrainCall::WorldClockReadings | BrainCall::MediaNow)),
        "hidden widgets board must not fetch weather, world clocks or what is playing"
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
            widgets: Vec::new(),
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

fn make_test_png(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
    let img = image::RgbaImage::from_pixel(w, h, image::Rgba(rgba));
    let mut buf = std::io::Cursor::new(Vec::new());
    img.write_to(&mut buf, image::ImageFormat::Png).unwrap();
    buf.into_inner()
}

#[gpui::test]
fn store_loads_remote_icons_avatars_screenshots_and_drains_on_hide(cx: &mut TestAppContext) {
    use flashrail_native::ui::store::StoreImageSlot;

    let icon_url = "https://files.raycast.com/test-icon-translate";
    let avatar_url = "https://files.raycast.com/test-avatar-author";
    let shot_one = "https://files.raycast.com/test-shot-one";
    let shot_two = "https://files.raycast.com/test-shot-two";

    let brain = Arc::new(FakeBrain::new());
    brain.set_store_ready(true);
    brain.set_ext_remote_image(icon_url, make_test_png(256, 256, [66, 133, 244, 255]), "png");
    brain.set_ext_remote_image(avatar_url, make_test_png(192, 192, [52, 168, 83, 255]), "png");
    brain.set_ext_remote_image(shot_one, make_test_png(640, 400, [30, 32, 38, 255]), "png");
    brain.set_ext_remote_image(shot_two, make_test_png(400, 600, [48, 36, 56, 255]), "png");
    brain.set_store_gallery(vec![shot_one.to_string(), shot_two.to_string()]);
    brain.set_store_browse(Ok(Browse {
        rows: vec![StoreRow {
            name: "translate".into(),
            folder: "extensions/translate".into(),
            title: "Google Translate".into(),
            description: "Translate text fast.".into(),
            author: "gebeto".into(),
            author_name: "Slavik Nychkalo".into(),
            author_avatar: avatar_url.into(),
            categories: vec!["Productivity".into()],
            mark: "globe",
            platforms: vec!["Windows".into()],
            downloads: 547_300,
            revision: "e38232e".into(),
            icon: icon_url.into(),
            commands: vec![],
            installed: None,
            blocked: None,
            source_url: String::new(),
            widgets: Vec::new(),
            native: false,
        }],
        categories: vec![Category {
            name: "Productivity".into(),
            count: 1,
            mark: "globe",
        }],
        matched: 1,
        total: 1,
        hidden: 0,
        updates: 0,
        fetched_at: 1_796_780_000,
    }));

    let mut launcher = open_over(cx, brain);
    summon(&mut launcher, Summon::Run("flashrail:store".into()));
    launcher.cx.run_until_parked();

    let (icon_dims, avatar_dims) = launcher.view.read_with(launcher.cx, |v, _| {
        let LauncherMode::Store(s) = v.mode() else {
            panic!("expected store mode");
        };
        let icon_d = match s.icons.get(icon_url) {
            Some(StoreImageSlot::Loaded { dims, .. }) => Some(*dims),
            _ => None,
        };
        let avatar_d = match s.icons.get(avatar_url) {
            Some(StoreImageSlot::Loaded { dims, .. }) => Some(*dims),
            _ => None,
        };
        (icon_d, avatar_d)
    });
    assert_eq!(
        icon_dims,
        Some((128, 128)),
        "oversized store icon should load and downscale to crisp 128x128"
    );
    assert_eq!(
        avatar_dims,
        Some((128, 128)),
        "oversized author avatar should load and downscale to crisp 128x128"
    );

    launcher.pressed("enter");
    launcher.cx.run_until_parked();

    let (shot1_dims, shot2_dims) = launcher.view.read_with(launcher.cx, |v, _| {
        let LauncherMode::Store(s) = v.mode() else {
            panic!("expected store mode");
        };
        let s1 = match s.shots.get(shot_one) {
            Some(StoreImageSlot::Loaded { dims, .. }) => Some(*dims),
            _ => None,
        };
        let s2 = match s.shots.get(shot_two) {
            Some(StoreImageSlot::Loaded { dims, .. }) => Some(*dims),
            _ => None,
        };
        (s1, s2)
    });
    assert_eq!(shot1_dims, Some((640, 400)));
    assert_eq!(shot2_dims, Some((400, 600)));

    let view = launcher.view.clone();
    launcher.cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            if let LauncherMode::Store(s) = v.mode_mut() {
                s.enlarged = Some(0);
            }
            cx.notify();
        });
    });
    launcher.cx.run_until_parked();
    launcher.pressed("right");
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::Store(s) if s.enlarged == Some(1)
    )));
    launcher.pressed("escape");
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::Store(s) if s.enlarged.is_none() && s.opened.is_some()
    )));

    launcher
        .cx
        .update(|window, cx| view.update(cx, |v, cx| v.put_away(window, cx)));
    launcher.cx.run_until_parked();
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::Store(s) if s.icons.is_empty() && s.shots.is_empty() && s.images_gen > 0
    )));
}

#[gpui::test]
fn store_lightbox_occludes_background_and_gallery_scroll_stays_isolated(cx: &mut TestAppContext) {
    use flashrail_core::store::RowCommand;
    use gpui::{point, px, size, Modifiers};

    let shots: Vec<String> = (1..=6)
        .map(|i| format!("https://files.raycast.com/test-gallery-shot-{i}"))
        .collect();
    let brain = Arc::new(FakeBrain::new());
    brain.set_store_ready(true);
    for (i, url) in shots.iter().enumerate() {
        brain.set_ext_remote_image(
            url,
            make_test_png(640, 400, [30 + (i as u8 * 20), 40, 60, 255]),
            "png",
        );
    }
    brain.set_store_gallery(shots.clone());
    let commands: Vec<RowCommand> = (1..=10)
        .map(|i| RowCommand {
            name: format!("cmd-{i}"),
            title: format!("Command {i}"),
            description: format!("Runs command number {i} inside the extension."),
            mode: "view".into(),
            runnable: true,
        })
        .collect();
    brain.set_store_browse(Ok(Browse {
        rows: vec![StoreRow {
            name: "spotify".into(),
            folder: "extensions/spotify".into(),
            title: "Spotify Player".into(),
            description: "Control playback and search playlists.".into(),
            author: "mattisssa".into(),
            author_name: "Mattis".into(),
            author_avatar: String::new(),
            categories: vec!["Media".into()],
            mark: "music-note",
            platforms: vec!["Windows".into()],
            downloads: 400_000,
            revision: "1234abc".into(),
            icon: String::new(),
            commands,
            installed: None,
            blocked: None,
            source_url: "https://github.com/raycast/extensions/tree/main/extensions/spotify"
                .into(),
            widgets: Vec::new(),
            native: false,
        }],
        categories: vec![Category {
            name: "Media".into(),
            count: 1,
            mark: "music-note",
        }],
        matched: 1,
        total: 1,
        hidden: 0,
        updates: 0,
        fetched_at: 1_796_780_000,
    }));

    let mut launcher = open_over(cx, brain);
    launcher.cx.simulate_resize(size(px(680.0), px(460.0)));
    summon(&mut launcher, Summon::Run("flashrail:store".into()));
    launcher.cx.run_until_parked();
    assert!(
        !launcher.view.read_with(launcher.cx, |v, _| v.uses_modal_focus()),
        "Browse should keep search input focus"
    );

    launcher.pressed("enter");
    launcher.cx.run_until_parked();
    assert!(
        launcher.view.read_with(launcher.cx, |v, _| v.uses_modal_focus()),
        "Detail should take modal focus so stray keys never edit the search bar"
    );

    // Measure exact coordinates of the first screenshot thumbnail and Install CTA.
    let shot0_bounds = launcher
        .cx
        .debug_bounds("store-shot-0")
        .expect("store-shot-0 should render");
    let cta_bounds = launcher
        .cx
        .debug_bounds("store-detail-cta")
        .expect("store-detail-cta should render");
    let strip_bounds = launcher
        .cx
        .debug_bounds("store-gallery-strip")
        .expect("store-gallery-strip should render");

    // Vertical mouse wheel over the 6-shot strip pans gallery horizontally without moving Detail Y.
    launcher.cx.simulate_event(gpui::ScrollEvent {
        position: strip_bounds.center(),
        delta: gpui::ScrollDelta::Pixels(point(px(0.0), px(-120.0))),
        ..Default::default()
    });
    launcher.cx.run_until_parked();
    let (gal_x, det_y) = launcher.view.read_with(launcher.cx, |v, _| {
        let LauncherMode::Store(s) = v.mode() else {
            panic!("expected store");
        };
        (
            f32::from(s.gallery_scroll.offset().x),
            f32::from(s.detail_scroll.offset().y),
        )
    });
    assert!(
        gal_x < -10.0,
        "vertical wheel over overflowing gallery strip must pan horizontally, got x={gal_x}"
    );
    assert_eq!(
        det_y, 0.0,
        "vertical wheel over overflowing gallery strip must NOT double-scroll Detail Y, got y={det_y}"
    );

    // Precision touchpad vertical swipe with small horizontal jitter (0.4 px X, -120 px Y)
    // must NOT be swallowed: it pans the overflowing gallery horizontally rather than freezing.
    let gal_x_before_jitter = gal_x;
    launcher.cx.simulate_event(gpui::ScrollEvent {
        position: strip_bounds.center(),
        delta: gpui::ScrollDelta::Pixels(point(px(0.4), px(-120.0))),
        ..Default::default()
    });
    launcher.cx.run_until_parked();
    let gal_x_after_jitter = launcher.view.read_with(launcher.cx, |v, _| {
        let LauncherMode::Store(s) = v.mode() else {
            panic!("expected store");
        };
        f32::from(s.gallery_scroll.offset().x)
    });
    assert!(
        gal_x_after_jitter < gal_x_before_jitter - 10.0,
        "vertical touchpad swipe with small X jitter must still pan gallery (before={gal_x_before_jitter}, after={gal_x_after_jitter})"
    );

    // Horizontal wheel (Shift+Wheel / trackpad X) never scrolls Detail Y.
    launcher.cx.simulate_event(gpui::ScrollEvent {
        position: strip_bounds.center(),
        delta: gpui::ScrollDelta::Pixels(point(px(-80.0), px(0.0))),
        ..Default::default()
    });
    launcher.cx.run_until_parked();
    let det_y_after_x = launcher.view.read_with(launcher.cx, |v, _| {
        let LauncherMode::Store(s) = v.mode() else {
            panic!("expected store");
        };
        f32::from(s.detail_scroll.offset().y)
    });
    assert_eq!(
        det_y_after_x, 0.0,
        "horizontal wheel must never scroll Detail vertically"
    );

    // Space opens Lightbox from Detail; clicking directly over store-shot-0 closes Lightbox
    // cleanly without bubbling MouseUp to re-open it.
    launcher.pressed("space");
    launcher.cx.run_until_parked();
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::Store(s) if s.enlarged == Some(0)
    )));
    launcher
        .cx
        .simulate_click(shot0_bounds.center(), Modifiers::none());
    launcher.cx.run_until_parked();
    assert!(
        launcher.view.read_with(launcher.cx, |v, _| matches!(
            v.mode(),
            LauncherMode::Store(s) if s.enlarged.is_none()
        )),
        "clicking lightbox over underlying thumbnail must close lightbox without re-opening"
    );

    // Re-open Lightbox and click directly over the Install CTA behind the scrim: must close
    // Lightbox WITHOUT clicking through to start store_prepare.
    launcher.pressed("space");
    launcher.cx.run_until_parked();
    launcher
        .cx
        .simulate_click(cta_bounds.center(), Modifiers::none());
    launcher.cx.run_until_parked();
    assert!(
        launcher.view.read_with(launcher.cx, |v, _| matches!(
            v.mode(),
            LauncherMode::Store(s) if s.enlarged.is_none() && s.working_on.is_none()
        )),
        "clicking lightbox over Install CTA must occlude CTA"
    );
    assert!(
        !launcher
            .calls()
            .iter()
            .any(|c| matches!(c, BrainCall::StorePrepare(_))),
        "occluded Install CTA must not trigger store_prepare"
    );

    // Keyboard Down/PageDown scrolls Detail without closing it.
    launcher.pressed("pagedown");
    launcher.cx.run_until_parked();
    let (still_opened, scrolled_y) = launcher.view.read_with(launcher.cx, |v, _| {
        let LauncherMode::Store(s) = v.mode() else {
            panic!("expected store");
        };
        (s.opened.is_some(), f32::from(s.detail_scroll.offset().y))
    });
    assert!(still_opened, "PageDown must stay on Detail");
    assert!(
        scrolled_y < -10.0,
        "PageDown on Detail must scroll detail_scroll, got {scrolled_y}"
    );
}

#[gpui::test]
fn store_actions_clamp_confirm_remove_and_bump_gallery_gen_on_close(cx: &mut TestAppContext) {
    use flashrail_core::store::Installed;

    let brain = Arc::new(FakeBrain::new());
    brain.set_store_ready(true);
    brain.set_store_browse(Ok(Browse {
        rows: vec![StoreRow {
            name: "github".into(),
            folder: "extensions/github".into(),
            title: "GitHub".into(),
            description: "Manage repos and pull requests.".into(),
            author: "raycast".into(),
            author_name: "Raycast".into(),
            author_avatar: String::new(),
            categories: vec!["Developer Tools".into()],
            mark: "code",
            platforms: vec!["Windows".into()],
            downloads: 480_000,
            revision: "a91f30c".into(),
            icon: String::new(),
            commands: vec![],
            installed: Some(Installed {
                revision: "a91f30c".into(),
                source: "store".into(),
                outdated: false,
            }),
            blocked: None,
            source_url: "https://github.com/raycast/extensions/tree/main/extensions/github".into(),
            widgets: Vec::new(),
            native: false,
        }],
        categories: vec![Category {
            name: "Developer Tools".into(),
            count: 1,
            mark: "code",
        }],
        matched: 1,
        total: 1,
        hidden: 0,
        updates: 0,
        fetched_at: 1_796_780_000,
    }));

    let mut launcher = open_over(cx, brain);
    summon(&mut launcher, Summon::Run("flashrail:store".into()));
    launcher.cx.run_until_parked();

    // Open Actions Drawer on Browse: Up at index 0 must clamp to 0 (never wrap onto Remove).
    launcher.pressed("ctrl-k");
    launcher.cx.run_until_parked();
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::Store(s) if s.actions_open && s.action_selected == 0
    )));
    launcher.pressed("up");
    assert!(
        launcher.view.read_with(launcher.cx, |v, _| matches!(
            v.mode(),
            LauncherMode::Store(s) if s.action_selected == 0
        )),
        "Up at index 0 must clamp instead of wrapping onto destructive Remove"
    );

    // Clicking the top-left `<- Store` pill closes Actions Drawer BEFORE leaving Store.
    let back_bounds = launcher
        .cx
        .debug_bounds("subview-back")
        .expect("subview-back pill should render");
    launcher
        .cx
        .simulate_click(back_bounds.center(), gpui::Modifiers::none());
    launcher.cx.run_until_parked();
    assert!(
        launcher.view.read_with(launcher.cx, |v, _| matches!(
            v.mode(),
            LauncherMode::Store(s) if !s.actions_open
        )),
        "step_back must close Actions Drawer while staying in Store"
    );

    // Arm Remove in Actions Drawer -> Escape disarms cleanly without leaving stale status text.
    launcher.pressed("ctrl-k");
    launcher.pressed("down");
    launcher.pressed("down");
    launcher.pressed("enter");
    launcher.cx.run_until_parked();
    assert!(
        launcher.view.read_with(launcher.cx, |v, _| matches!(
            v.mode(),
            LauncherMode::Store(s)
                if s.actions_open && s.remove_armed_for.as_deref() == Some("github")
        )),
        "first Remove invocation must arm confirmation without immediate deletion"
    );
    assert!(
        !launcher
            .calls()
            .iter()
            .any(|c| matches!(c, BrainCall::RunAction(id, _) if id == "flashrail.store.remove")),
        "remove action must not fire on the first confirmation press"
    );
    launcher.pressed("escape");
    launcher.cx.run_until_parked();
    assert!(
        launcher.view.read_with(launcher.cx, |v, _| matches!(
            v.mode(),
            LauncherMode::Store(s) if !s.actions_open && s.remove_armed_for.is_none()
        )),
        "Escape closing Actions Drawer must disarm remove_armed_for"
    );

    // Arm Remove via Ctrl+Shift+X -> put_away (hide) must disarm so next summon cannot single-press delete.
    launcher.pressed("ctrl-shift-x");
    launcher.cx.run_until_parked();
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::Store(s) if s.remove_armed_for.as_deref() == Some("github")
    )));
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|window, cx| view.update(cx, |v, cx| v.put_away(window, cx)));
    launcher.cx.run_until_parked();
    assert!(
        launcher.view.read_with(launcher.cx, |v, _| matches!(
            v.mode(),
            LauncherMode::Store(s) if s.remove_armed_for.is_none()
        )),
        "put_away must clear remove_armed_for so re-summon never performs hidden single-press delete"
    );
    launcher
        .cx
        .update(|window, cx| view.update(cx, |v, cx| v.summoned(window, cx)));
    launcher.cx.run_until_parked();

    // Re-open Actions Drawer, arm Remove, then confirm with second Enter.
    launcher.pressed("ctrl-k");
    launcher.pressed("down");
    launcher.pressed("down");
    launcher.pressed("enter");
    launcher.cx.run_until_parked();
    launcher.pressed("enter");
    launcher.cx.run_until_parked();
    assert!(
        launcher
            .calls()
            .iter()
            .any(|c| matches!(c, BrainCall::RunAction(id, _) if id == "flashrail.store.remove")),
        "second confirmation press must execute removal"
    );

    // Opening Detail, arming Remove via Ctrl+Shift+X, and pressing Escape disarms BEFORE exiting Detail.
    launcher.pressed("enter");
    launcher.cx.run_until_parked();
    let gen_open = launcher.view.read_with(launcher.cx, |v, _| {
        let LauncherMode::Store(s) = v.mode() else {
            panic!("expected store");
        };
        s.gallery_gen
    });
    launcher.cx.update(|_, cx| {
        view.update(cx, |v, _| {
            if let LauncherMode::Store(s) = v.mode_mut() {
                s.remove_armed_for = Some("github".into());
            }
        });
    });
    launcher.pressed("escape");
    launcher.cx.run_until_parked();
    assert!(
        launcher.view.read_with(launcher.cx, |v, _| matches!(
            v.mode(),
            LauncherMode::Store(s) if s.opened.is_some() && s.remove_armed_for.is_none()
        )),
        "first Escape on Detail when remove is armed must disarm in place without exiting Detail"
    );
    launcher.pressed("escape");
    launcher.cx.run_until_parked();
    let (opened_after, gen_after) = launcher.view.read_with(launcher.cx, |v, _| {
        let LauncherMode::Store(s) = v.mode() else {
            panic!("expected store");
        };
        (s.opened.is_some(), s.gallery_gen)
    });
    assert!(!opened_after);
    assert!(
        gen_after > gen_open,
        "closing Detail must bump gallery_gen to invalidate stale gallery callbacks"
    );
}

#[gpui::test]
fn a_store_listing_names_the_widgets_it_brings(cx: &mut TestAppContext) {
    use flashrail_core::store::ListedWidget;

    let brain = Arc::new(FakeBrain::new());
    brain.set_store_browse(Ok(Browse {
        rows: vec![StoreRow {
            name: "quota".into(),
            folder: "extensions/quota".into(),
            title: "Magpie Quota".into(),
            description: "How much of your plan is left.".into(),
            author: "magpie".into(),
            author_name: String::new(),
            author_avatar: String::new(),
            categories: vec!["Productivity".into()],
            mark: "",
            platforms: vec!["Windows".into()],
            downloads: 120,
            revision: "1234abc".into(),
            icon: String::new(),
            commands: Vec::new(),
            widgets: vec![ListedWidget {
                name: "usage".into(),
                title: "Quota".into(),
                description: "What is left this month.".into(),
            }],
            installed: None,
            blocked: None,
            source_url: String::new(),
            native: false,
        }],
        categories: Vec::new(),
        matched: 1,
        total: 1,
        hidden: 0,
        updates: 0,
        fetched_at: 1_796_780_000,
    }));

    let mut launcher = open_over(cx, brain);
    summon(&mut launcher, Summon::Run("flashrail:store".into()));
    launcher.cx.run_until_parked();
    launcher.pressed("enter");
    launcher.cx.run_until_parked();
    assert!(
        launcher.cx.debug_bounds("store-widget").is_some(),
        "the detail lists the widget"
    );
}

#[gpui::test]
fn enter_on_an_installed_listing_puts_its_widget_in_the_launcher(cx: &mut TestAppContext) {
    use flashrail_core::store::ListedWidget;

    let brain = Arc::new(FakeBrain::new());
    brain.set_installed_widgets(vec![flashrail_core::widgets::installed::WidgetRecord {
        id: "ext:quota/usage".into(),
        extension: "quota".into(),
        name: "usage".into(),
        title: "Quota".into(),
        interval_secs: 600,
        ..Default::default()
    }]);
    brain.set_store_browse(Ok(Browse {
        rows: vec![StoreRow {
            name: "quota".into(),
            folder: "extensions/quota".into(),
            title: "Magpie Quota".into(),
            description: "How much of your plan is left.".into(),
            author: "magpie".into(),
            author_name: String::new(),
            author_avatar: String::new(),
            categories: vec!["Productivity".into()],
            mark: "",
            platforms: vec!["Windows".into()],
            downloads: 120,
            revision: "1234abc".into(),
            icon: String::new(),
            commands: Vec::new(),
            widgets: vec![ListedWidget {
                name: "usage".into(),
                title: "Quota".into(),
                description: String::new(),
            }],
            installed: Some(flashrail_core::store::Installed {
                revision: "1234abc".into(),
                source: "store".into(),
                outdated: false,
            }),
            blocked: None,
            source_url: String::new(),
            native: false,
        }],
        categories: Vec::new(),
        matched: 1,
        total: 1,
        hidden: 0,
        updates: 0,
        fetched_at: 1_796_780_000,
    }));

    let mut launcher = open_over(cx, brain.clone());
    summon(&mut launcher, Summon::Run("flashrail:store".into()));
    launcher.cx.run_until_parked();
    launcher.pressed("enter");
    launcher.cx.run_until_parked();
    launcher.pressed("enter");
    launcher.cx.run_until_parked();
    assert!(
        brain.calls().iter().any(|call| matches!(
            call,
            BrainCall::ChangeCard(flashrail_core::widgets::row::RowChange::Place(id))
                if id == "ext:quota/usage"
        )),
        "Enter places the widget"
    );
    let said = launcher
        .view
        .read_with(launcher.cx, |view, _| view.status().to_string());
    assert_eq!(said, "Added Quota to the launcher");
}

#[gpui::test]
fn the_widget_store_opens_on_the_extensions_that_bring_widgets(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeBrain::new());
    let mut launcher = open_over(cx, brain);
    summon(&mut launcher, Summon::Run("flashrail:store-widgets".into()));
    launcher.cx.run_until_parked();
    let category = launcher.view.read_with(launcher.cx, |view, _| match view.mode() {
        LauncherMode::Store(store) => store.category.clone(),
        _ => None,
    });
    assert_eq!(category.as_deref(), Some(flashrail_core::store::WIDGETS_CATEGORY));
}
