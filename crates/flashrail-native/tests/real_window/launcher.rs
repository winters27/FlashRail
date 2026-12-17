//! The launcher in a real window, over a real brain built on the fake platform.
//!
//! Each case runs in a child process of its own (`--child <case>`), because
//! GPUI's loop runs once per process and ends it. The parent grants the child
//! the right to take the foreground, waits for it, and fails when it does not
//! end with the case's code. The brain is a real `Core` with its data folder
//! under the target folder and the fake platform, so no key is registered and
//! no icon appears; the window, the keyboard focus and the foreground are
//! real, every key reaches the launcher as a message posted to its own window,
//! and every case hands the foreground back.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use flashrail_core::core::{Config, Core};
use flashrail_core::launcher::enter::{Follow, Opened};
use flashrail_core::launcher::rows::Row;
use flashrail_core::paths::{Install, Paths};
use flashrail_core::platform::FakePlatform;
use flashrail_core::presenter::{DialogAnswer, DialogRequest, Dismiss, Shell, Summon};
use flashrail_native::link::In;
use flashrail_native::shell::NativeShell;
use flashrail_native::ui::brain::{
    Answer, Brain, CoreBrain, FoundElsewhere, FoundPages, KeyPrefs, Looking,
};
use flashrail_native::ui::launcher::current;
use gpui_kit::AsyncApp;
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    VK_BACK, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_NEXT, VK_RETURN, VK_TAB,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyWindow, FindWindowW, GetForegroundWindow, IsWindow, IsWindowVisible, PostMessageW,
    WM_CHAR, WM_CLOSE, WM_KEYDOWN, WM_KEYUP,
};

/// The child cases, by name, and the code each ends its process with.
pub const CHILDREN: &[(&str, u32)] = &[
    ("summon_type_dismiss", 0),
    ("toggles_sent_before_the_drain", 0),
    ("a_close_puts_it_away", 0),
    ("a_destroyed_window_is_made_again", 0),
    ("a_window_gpui_removed_is_made_again", 0),
    ("clicking_away_dismisses_once", 0),
    ("a_program_taking_the_keyboard_leaves_the_launcher_up", 0),
    (
        "a_summon_as_another_programs_window_appears_takes_the_keyboard",
        0,
    ),
    (
        "a_keyboard_lost_without_a_message_puts_the_launcher_away",
        0,
    ),
    ("autohide_off_keeps_it_and_the_key_brings_it_forward", 0),
    ("typing_searches_and_enter_opens_the_selected_row", 0),
    ("the_brains_own_search_answers", 0),
    ("a_picker_is_unowned_with_the_launcher_away", 0),
    ("a_question_hides_and_comes_back_with_the_launcher", 0),
    ("an_enter_held_from_the_row_does_not_answer", 0),
    ("the_summon_key_puts_a_card_away", 0),
    ("a_question_asked_hidden_summons_the_launcher", 0),
    (
        "quit_with_a_card_up_answers_it_and_runs_its_at_quit",
        flashrail_supervisor::code::QUIT,
    ),
    ("question_shots", 0),
    (
        "the_tray_menu_runs_beside_the_drain_and_a_summon_closes_it",
        0,
    ),
    (
        "a_quit_ends_the_app_with_0",
        flashrail_supervisor::code::QUIT,
    ),
    (
        "a_restart_ends_the_app_with_75",
        flashrail_supervisor::code::RESTART,
    ),
    ("a_thousand_dismissals_each_run_once", 0),
    ("twenty_summons_and_hides_come_back_to_where_they_began", 0),
    ("a_compact_launcher_opens_downward_from_its_top_edge", 0),
    (
        "a_compact_launcher_opens_downward_with_the_blur_guard_on",
        0,
    ),
    (
        "a_compact_launcher_folds_back_when_another_program_takes_the_keyboard",
        0,
    ),
    ("twenty_folds_come_back_to_where_they_began", 0),
    ("a_long_run_of_summons_stops_climbing", 0),
    ("a_long_run_of_folds_stops_climbing", 0),
    ("frames_with_and_without_effects_are_timed", 0),
    (
        "a_launch_forwarded_while_a_quit_waits_is_left_for_the_next_app",
        flashrail_supervisor::code::QUIT,
    ),
    ("enter_on_an_answer_copies_it", 0),
    ("the_launcher_is_read_and_heard_through_ui_automation", 0),
    ("record_keystrokes", 0),
    ("record_german_keystrokes", 0),
    ("a_summon_keeps_the_query_unselected_when_asked", 0),
    (
        "a_panic_in_a_search_answer_ends_with_76",
        flashrail_supervisor::code::RESTART_AFTER_PANIC,
    ),
    (
        "a_panic_in_the_launchers_render_ends_with_76",
        flashrail_supervisor::code::RESTART_AFTER_PANIC,
    ),
    (
        "a_panic_in_the_fields_observer_ends_with_76",
        flashrail_supervisor::code::RESTART_AFTER_PANIC,
    ),
    (
        "a_panic_in_a_drained_command_ends_with_76",
        flashrail_supervisor::code::RESTART_AFTER_PANIC,
    ),
    ("typing_into_an_unfocused_field_types_once", 0),
    ("a_resize_draws_its_first_frame_at_the_new_size", 0),
    (
        "commands_met_while_the_window_is_busy_are_applied_after_in_order",
        0,
    ),
    ("the_tray_menu_closes_when_the_keyboard_goes_elsewhere", 0),
    (
        "the_tray_menu_then_another_program_puts_the_launcher_away",
        0,
    ),
    (
        "a_file_named_what_was_typed_goes_above_the_typed_address",
        0,
    ),
    ("shots", 0),
    ("shots_light", 0),
    ("shots_oilslick", 0),
    (crate::ime::JAPANESE.case, 0),
    (crate::ime::KOREAN.case, 0),
    (crate::ime::PINYIN.case, 0),
    (crate::steps::CHILD, 0),
    (crate::crash::CHILD, 0xc000_0409),
    (crate::crash::CHILD_AFTER_CAUGHT, 0xc000_0409),
    ("a_screen_narrower_than_the_launcher_holds_it_whole", 0),
    ("a_windows_key_tap_opens_flashrail_and_not_start", 0),
    ("win_left_snaps_the_cases_own_window_and_opens_nothing", 0),
    ("win_with_a_click_between_opens_nothing", 0),
    ("a_held_windows_key_opens_nothing", 0),
    ("the_mouse_hook_lives_only_while_the_windows_key_is_down", 0),
    ("a_tap_with_the_launcher_up_puts_it_away", 0),
    ("with_the_windows_key_off_start_opens", 0),
    ("icons_arrive_with_their_rows", 0),
    ("the_windows_key_down_is_handled_within_2_ms", 0),
    ("the_launcher_shows_and_hides_without_a_transition", 0),
];

/// Runs `case` in a child process and fails unless it ends with its code. A
/// child that outlives its bound is ended first, so no window is left running.
pub fn run_child(case: &str) {
    run_child_for_pid(case);
}

/// Runs `case` in a child process as [`run_child`] does, and answers the child's process id.
pub fn run_child_for_pid(case: &str) -> u32 {
    let (_, code) = CHILDREN
        .iter()
        .find(|(name, _)| *name == case)
        .expect("a child case");
    let exe = std::env::current_exe().expect("the test's own path");
    // A shots child makes files it removes at its end; one that panics is aborted first.
    let _shot_files =
        matches!(case, "shots" | "shots_light" | "shots_oilslick").then(shot_files_guard);
    // This process takes the foreground first, so it can hand it to the child by name: a case
    // that waits for the launcher to be in front then waits on its own window, never on
    // whatever program the person (or the build) last had in front.
    let front = crate::front::Front::take();
    // The person's streams: the child's lines reach this run's output.
    let mut spec = flashrail_core::helper::Spec::person(exe.as_os_str());
    spec.arg("--child").arg(case).env("RUST_BACKTRACE", "1");
    let mut child = flashrail_core::helper::spawn_person(&spec).expect("the child starts");
    front.grant(child.id());
    let bound = if case.starts_with("a_long_run_of_") {
        Duration::from_secs(3_000)
    } else if case == "a_thousand_dismissals_each_run_once" {
        Duration::from_secs(600)
    } else if case == "twenty_summons_and_hides_come_back_to_where_they_began"
        || case == "the_windows_key_down_is_handled_within_2_ms"
    {
        Duration::from_secs(240)
    } else {
        Duration::from_secs(90)
    };
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().expect("the child can be waited on") {
            break status;
        }
        if started.elapsed() > bound {
            let _ = child.kill();
            let _ = child.wait();
            panic!(
                "{case} did not finish in {} s, and was ended",
                bound.as_secs()
            );
        }
        if crate::hold::given_back() {
            let _ = child.kill();
            let _ = child.wait();
            crate::hold::check();
        }
        crate::front::pump();
        std::thread::sleep(Duration::from_millis(50));
    };
    drop(front);
    // A panic in the child, a failed assertion of the case's own included, aborts it (GPUI's
    // loop cannot unwind) with 0xc0000409 after printing its message and backtrace above this
    // line and writing its dump.
    let aborted = status.code() == Some(0xc000_0409_u32 as i32);
    let dumps = crate::crash::dumps_left_by(case, child.id());
    let left = if aborted {
        if dumps.is_empty() {
            "; it wrote no dump".to_string()
        } else {
            let named: Vec<String> = dumps
                .iter()
                .map(|dump| dump.display().to_string())
                .collect();
            format!("; its dumps are {}", named.join(", "))
        }
    } else {
        String::new()
    };
    // A child that exited as it should and still left a dump had a panic that was caught.
    if !aborted && status.code() == Some(*code as i32) && !dumps.is_empty() {
        let named: Vec<String> = dumps
            .iter()
            .map(|dump| dump.display().to_string())
            .collect();
        println!(
            "{case} exited as expected, and left the dump of a panic it caught: {}",
            named.join(", ")
        );
    }
    assert_eq!(
        status.code(),
        Some(*code as i32),
        "{case} exited with {status}{}",
        if aborted {
            format!(
                ": the abort after a panic in the child, whose message and backtrace are printed \
                 above{left}"
            )
        } else {
            String::new()
        }
    );
    if case == "a_launch_forwarded_while_a_quit_waits_is_left_for_the_next_app" {
        let written = std::fs::read_to_string(data_dir_of(case, child.id()).join("acks.log"))
            .unwrap_or_default();
        assert!(
            written.contains("Quitting"),
            "the app never said it was quitting: {written:?}"
        );
        assert!(
            !written.contains("Ack { id: 7 }"),
            "a launch that arrived while the quit waited was acknowledged, so the supervisor would \
             give it to nobody: {written:?}"
        );
    }
    if case == "quit_with_a_card_up_answers_it_and_runs_its_at_quit" {
        let ended = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("after the epoch")
            .as_millis();
        let data = data_dir_of(case, child.id());
        let reverted = std::fs::read_to_string(data.join(AT_QUIT_MARKER)).unwrap_or_default();
        assert_eq!(
            reverted.lines().count(),
            1,
            "what the card owed at the quit ran other than once: {reverted:?}"
        );
        let asked: u128 = std::fs::read_to_string(data.join(QUIT_ASKED))
            .ok()
            .and_then(|said| said.trim().parse().ok())
            .expect("the quit's moment was written");
        let took = Duration::from_millis(ended.saturating_sub(asked) as u64);
        println!(
            "{case}: the app ended {} ms after the quit was asked",
            took.as_millis()
        );
        assert!(
            took <= flashrail_supervisor::QUIT_BOUND,
            "the app took {took:?} to end after the quit, over its bound"
        );
    }
    // The child's core held its data folder open until it ended.
    let _ = std::fs::remove_dir_all(data_dir_of(case, child.id()));
    child.id()
}

/// The German keystrokes, recorded in a child that loads the German layout for its own run. The
/// session's layouts and this thread's are read before and after: whatever the run left loaded
/// is unloaded and the layout this thread typed with made active again, even when the child
/// failed, and the case fails naming what had changed.
pub fn german_keystrokes() {
    let before = crate::layouts::list();
    let typing = crate::layouts::active();
    let ran = std::panic::catch_unwind(|| run_child("record_german_keystrokes"));
    let after = crate::layouts::list();
    let unloaded = crate::layouts::restore();
    let moved = crate::layouts::active();
    if moved != typing {
        crate::layouts::activate(typing);
    }
    let now = crate::layouts::list();
    println!(
        "german_keystrokes: layouts before {before:x?}, after the run {after:x?}, put back \
         {unloaded:x?}, now {now:x?}"
    );
    assert_eq!(
        now, before,
        "the session's layouts could not be put back (unloads: {unloaded:x?})"
    );
    assert_eq!(
        crate::layouts::active(),
        typing,
        "this thread's layout could not be put back"
    );
    if let Err(failed) = ran {
        std::panic::resume_unwind(failed);
    }
    assert_eq!(
        after, before,
        "the run left the session's layouts changed, and they were put back"
    );
    assert_eq!(
        moved, typing,
        "the run changed this thread's layout, and it was put back"
    );
}

/// A scripted row of mode `mode`, whose target is its title.
pub(crate) fn scripted_row(
    id: &str,
    title: &str,
    source: &str,
    kind: &str,
    matched: &[usize],
) -> Row {
    let mode = id.split(':').next().unwrap_or_default().to_string();
    // `kind` is where the row came from, as the brain's results carry it; the words drawn are
    // the core's own for that.
    let group = flashrail_core::launcher::rows::group(None, &mode, kind);
    Row {
        id: id.to_string(),
        title: title.to_string(),
        matched: matched.to_vec(),
        source: flashrail_core::launcher::rows::source(&mode, kind, source, &group),
        kind: flashrail_core::launcher::rows::kind(&mode, kind).to_string(),
        subtitle: source.to_string(),
        target: title.to_string(),
        group,
        icon: flashrail_core::launcher::marks::icon_of(&mode, None, None, source, title, title),
        answer: mode == "answer",
        mode,
        ..Row::default()
    }
}

/// A program of Windows' own, whose icon the brain extracts.
fn system_program(name: &str) -> String {
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".to_string());
    format!("{windir}\\System32\\{name}")
}

/// The rows a scripted search answers: a root list for an empty field (programs with their
/// own icons, Flashrail's commands on their marks, a setting, a switch), thirty for "many", four
/// for anything starting with "f", the calculator's answer for "2+2", and nothing for
/// anything else.
fn scripted(query: &str) -> Vec<Row> {
    if query == "2+2" {
        return vec![scripted_row("answer:2+2", "4", "2+2", "Answer", &[])];
    }
    if query == FALLBACK_FOOT {
        let mut calculator =
            scripted_row("app:calc", "Calculator", "", "Application", &[0, 1, 2, 3]);
        calculator.target = system_program("calc.exe");
        calculator.icon = flashrail_core::launcher::marks::Icon::File {
            path: calculator.target.clone(),
            letter: "C".into(),
        };
        return vec![calculator];
    }
    if query == TYPED_FILE {
        // A fuzzy match that does not name what was typed, ranked above everything a moment
        // later (CB2B M5): the selection must never land on it when the address moves.
        return vec![scripted_row(
            "app:paintbrush",
            "Paintbrush",
            "",
            "Application",
            &[0, 1, 2, 3, 4],
        )];
    }
    if query == "sphinx" {
        return ["Georgia", "Consolas"]
            .into_iter()
            .map(|face| {
                let mut font = scripted_row(&format!("font:{face}"), face, "", "Font", &[]);
                font.mode = "font".into();
                font
            })
            .collect();
    }
    if query == "clip" {
        let mut clipboard = scripted_row(
            "builtin:clipboard",
            "Clipboard History",
            "Everything you copied",
            "Command",
            &[0, 1, 2, 3],
        );
        clipboard.icon = flashrail_core::launcher::marks::Icon::Tile("clipboard".to_string());
        return vec![clipboard];
    }
    if query == "updates" {
        let mut behind = scripted_row(
            "extensions-behind:2",
            "2 extensions have updates",
            "Git, Spotify",
            "Updates",
            &[],
        );
        behind.update = true;
        // The mark the real row wears (`extensions_behind_record`).
        behind.icon = flashrail_core::launcher::marks::Icon::Tile("extensions".to_string());
        let after = scripted_row("app:code", "Notepad", "", "Application", &[]);
        return vec![behind, after];
    }
    if query == crate::win_key::BINDINGS_QUERY {
        return crate::win_key::binding_rows();
    }
    if query == WARM_ICONS {
        return WARM
            .iter()
            .enumerate()
            .map(|(at, exe)| program_row(&format!("app:warm-{at}"), &system_program(exe)))
            .collect();
    }
    if let Some(list) = query
        .strip_prefix(COLD_ICONS)
        .and_then(|n| n.parse::<usize>().ok())
    {
        return cold_programs(list);
    }
    if query == "many" {
        return (1..=30)
            .map(|at| {
                let mut one = scripted_row(
                    &format!("app:item-{at:02}"),
                    &format!("Item {at:02}"),
                    "",
                    "Application",
                    &[],
                );
                one.target = system_program("notepad.exe");
                one.icon = flashrail_core::launcher::marks::Icon::File {
                    path: one.target.clone(),
                    letter: "I".into(),
                };
                one
            })
            .collect();
    }
    if query.is_empty() {
        let row = |id: &str, title: &str, source: &str, kind: &str| {
            scripted_row(id, title, source, kind, &[])
        };
        let program = |id: &str, title: &str, exe: &str| {
            let mut one = row(id, title, "", "Application");
            one.target = system_program(exe);
            one.icon = flashrail_core::launcher::marks::Icon::File {
                path: one.target.clone(),
                letter: flashrail_core::launcher::marks::letter(title),
            };
            one
        };
        let marked = |mut one: Row, mark: &str| {
            one.icon = flashrail_core::launcher::marks::Icon::Tile(mark.to_string());
            one
        };
        let mut notepad = program("app:code", "Notepad", "notepad.exe");
        notepad.alias = Some("np".to_string());
        let mut bluetooth = marked(
            row("system:bluetooth", "Bluetooth", "", "System Control"),
            "general",
        );
        bluetooth.toggle = Some(true);
        return vec![
            notepad,
            program("app:terminal", "Command Prompt", "cmd.exe"),
            marked(
                row(
                    "builtin:clipboard",
                    "Clipboard History",
                    "Everything you copied",
                    "Command",
                ),
                "clipboard",
            ),
            marked(
                row("setting:display", "Display", "System", "Windows Settings"),
                "displays",
            ),
            marked(
                row(
                    "flashrail-setting:appearance:Theme",
                    "Theme",
                    "Appearance",
                    "FlashRail Setting",
                ),
                "appearance",
            ),
            bluetooth,
        ];
    }
    if query == ROOT_F {
        return root_f();
    }
    if query == ROOT_WIFI {
        return root_wifi();
    }
    if !query.starts_with('f') {
        return Vec::new();
    }
    let matched = (0..query.chars().count()).collect::<Vec<_>>();
    let row = |id: &str, title: &str, source: &str, kind: &str| {
        scripted_row(id, title, source, kind, &matched)
    };
    let mut fire = row("emoji:fire", "Fire", "", "Emoji");
    fire.subtitle = "\u{1f525}".to_string();
    fire.icon = flashrail_core::launcher::marks::Icon::Emoji(fire.subtitle.clone());
    vec![
        row("app:firefox", "Firefox", "", "Application"),
        row(
            "setting:firewall",
            "Firewall & network protection",
            "Windows Security",
            "Windows Settings",
        ),
        row(
            "builtin:find-files",
            "Find Files",
            "Search the folders Flashrail reads",
            "Command",
        ),
        fire,
    ]
}

/// The root list for one letter, as C-s1's `f` puts every kind in it (SECTION-CE 13.3, shot 60):
/// programs wearing their own icons (File Explorer with Windows' own Win+E), a Flashrail command
/// on its mark, a system control, Windows pages, a Control Panel applet and a Flashrail setting;
/// the fallback commands follow at the foot.
const ROOT_F: &str = "f";

/// The root list for `wifi` (shot 61): the switch first, then the pages that hold its word.
const ROOT_WIFI: &str = "wifi";

fn root_f() -> Vec<Row> {
    use flashrail_core::launcher::marks::Icon;
    let row = |id: &str, title: &str, source: &str, kind: &str| {
        scripted_row(id, title, source, kind, &[0])
    };
    let program = |id: &str, title: &str, exe: &str| {
        let mut one = row(id, title, "", "Application");
        one.target = if exe == "explorer.exe" {
            let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".to_string());
            format!("{windir}\\{exe}")
        } else {
            system_program(exe)
        };
        one.icon = Icon::File {
            path: one.target.clone(),
            letter: flashrail_core::launcher::marks::letter(title),
        };
        one.shortcut = flashrail_core::launcher::rows::windows_shortcut("app", &one.target)
            .map(str::to_string);
        one
    };
    let marked = |mut one: Row, mark: &str| {
        one.icon = Icon::Tile(mark.to_string());
        one
    };
    let mut focus = marked(
        row("system:focus", "Focus", "", "System Control"),
        "general",
    );
    focus.toggle = Some(false);
    vec![
        program("app:explorer", "File Explorer", "explorer.exe"),
        program("app:fax", "Fax and Scan", "WFS.exe"),
        marked(
            row("builtin:files", "Find Files", "File Search", "Command"),
            "files",
        ),
        focus,
        marked(
            row(
                "setting:fonts",
                "Fonts",
                "Personalization",
                "Windows Settings",
            ),
            "fonts",
        ),
        marked(
            row(
                "setting:folders",
                "File Explorer Options",
                "Appearance and Personalization",
                "Control Panel",
            ),
            "folder",
        ),
        marked(
            row(
                "flashrail-setting:appearance:Font",
                "Font",
                "Appearance",
                "FlashRail Setting",
            ),
            "appearance",
        ),
    ]
}

fn root_wifi() -> Vec<Row> {
    use flashrail_core::launcher::marks::Icon;
    let matched: Vec<usize> = (0..4).collect();
    let mut switch = scripted_row("system:wifi", "Wi-Fi", "", "System Control", &[0, 1, 3, 4]);
    switch.icon = Icon::Tile("general".into());
    switch.toggle = Some(true);
    let page = |id: &str, title: &str, source: &str, kind: &str, mark: &str, at: &[usize]| {
        let mut one = scripted_row(id, title, source, kind, at);
        one.icon = Icon::Tile(mark.into());
        one
    };
    vec![
        switch,
        page(
            "setting:wifi",
            "Wi-Fi",
            "Network & internet",
            "Windows Settings",
            "server",
            &[0, 1, 3, 4],
        ),
        page(
            "setting:known",
            "Manage known Wi-Fi networks",
            "Network & internet",
            "Windows Settings",
            "server",
            &[],
        ),
        page(
            "setting:sharing",
            "Network and Sharing Center",
            "Network and Internet",
            "Control Panel",
            "server",
            &[],
        ),
    ]
    .into_iter()
    .map(|mut one| {
        if one.matched.is_empty() && one.title.contains("Wi-Fi") {
            let at = one.title.find("Wi-Fi").unwrap_or(0);
            one.matched = matched
                .iter()
                .map(|m| at + m)
                .filter(|m| *m != at + 2)
                .collect();
        }
        one
    })
    .collect()
}

/// A brain that counts what the launcher reported, and otherwise is the real
/// one; its search answers from a script when the case asks it to.
pub struct Counting {
    inner: CoreBrain,
    pub shown: AtomicUsize,
    pub painted: AtomicUsize,
    pub searches: AtomicUsize,
    pub scripted: bool,
    /// What a scripted brain says about the first scan: still reading, or done.
    pub reading: std::sync::atomic::AtomicBool,
    pub opened: Mutex<Vec<(String, String)>>,
    /// Whether the last summon took the keyboard. One value, not a record of every summon: a
    /// record would grow inside the cycle case's own readings.
    pub took_focus: Mutex<Option<bool>>,
    /// Who answers a question, when a case says so in place of the core's own settings.
    pub asker: Mutex<Option<flashrail_core::launcher::chip::Asker>>,
    /// Whether file search says it is off, from the next summon.
    pub gap: std::sync::atomic::AtomicBool,
    /// The favorites a case names in place of the core's pinned ones.
    pub favorites: Mutex<Option<Vec<Row>>>,
    /// While set, the scripted search for [`ELSEWHERE`] answers its files and pages at once and
    /// says its tabs come late: they arrive when this is sent to, as a browser's read does.
    pub late_gate: Mutex<Option<async_channel::Receiver<()>>>,
    /// While set with [`Counting::late_gate`], the tab [`ELSEWHERE`] finds is shown at once, in
    /// view above the pages, and the late read gives it again with a second tab.
    pub late_keeps_tab: std::sync::atomic::AtomicBool,
    /// While set, the scripted search for [`LATE_PAGES`] answers its files and the offers at once
    /// and its pages only when this is sent to, as a keystroke whose pages wait for the summon's
    /// update of the history copies does (D250).
    pub pages_wait_gate: Mutex<Option<async_channel::Receiver<()>>>,
    /// While set, the scripted search outside the index for a typed address ([`OFFERED`]'s
    /// first) answers its files only once this is sent to, as a file search still running does:
    /// Enter on the address waits for them (CB3 M4).
    pub files_gate: Mutex<Option<async_channel::Receiver<()>>>,
    /// Every icon extracted fails inside the core's extraction, after the shell gave its handle,
    /// as an extraction can under load, until this many summons have been shown:
    /// `FLASHRAIL_CYCLE_ICON_FAILS=<n>`, for the cycle case's attribution (L1FIX7 M13); none
    /// fails without it.
    pub fail_icons_until: AtomicUsize,
    /// Set when an icon ask fails; the cycle case clears it before each summon. A failed icon
    /// is asked again at every summon until it is answered, so the warm-up ends at a summon
    /// whose asks all succeeded.
    pub icon_failed_since_shown: Arc<std::sync::atomic::AtomicBool>,
}

/// One loss of the keyboard the launcher met: the dismissal count it was stamped with and when;
/// the window in front then (as `WM_ACTIVATE` is sent it is still the launcher itself, read
/// 2026-11-24 in 60 losses of ten runs) and as the blur guard judged it, each with its process;
/// and whether the guard dismissed it (`None` until it judged it, or when the launcher was no
/// longer up or the keyboard was with one of Flashrail's own windows).
#[derive(Clone, Copy, Debug, Default)]
pub struct Blur {
    pub stamp: u64,
    pub at: Option<Instant>,
    pub window: isize,
    pub pid: u32,
    pub judged_window: isize,
    pub judged_pid: u32,
    pub dismissed: Option<bool>,
}

impl Blur {
    /// Whether the window the blur guard judged by was another program's.
    pub fn foreign(&self) -> bool {
        self.judged_pid != 0 && self.judged_pid != std::process::id()
    }
}

/// The window in front now and its process.
fn in_front_with_owner() -> (isize, u32) {
    let window = foreground();
    let mut pid = 0u32;
    // SAFETY: reads the owner of a window handle, or nothing for none.
    unsafe {
        windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(
            hwnd(window),
            Some(&mut pid),
        )
    };
    (window, pid)
}

/// How many losses of the keyboard [`Blurs`] keeps.
const BLURS_KEPT: usize = 64;

/// The last losses of the keyboard the launcher met, newest last, in a ring of fixed size: noting
/// one allocates nothing, so the cycle cases' readings are not moved by it.
pub struct Blurs {
    ring: [Blur; BLURS_KEPT],
    /// How many were ever met: the next is written at this, modulo the ring.
    met: usize,
}

static BLURS: Mutex<Blurs> = Mutex::new(Blurs {
    ring: [Blur {
        stamp: 0,
        at: None,
        window: 0,
        pid: 0,
        judged_window: 0,
        judged_pid: 0,
        dismissed: None,
    }; BLURS_KEPT],
    met: 0,
});

fn blurs() -> std::sync::MutexGuard<'static, Blurs> {
    BLURS.lock().unwrap_or_else(|p| p.into_inner())
}

impl Blurs {
    fn met(&mut self, blur: Blur) {
        self.ring[self.met % BLURS_KEPT] = blur;
        self.met += 1;
    }

    /// The blur guard's answer for the latest loss stamped `stamp` that it had not judged, with
    /// the window in front as it judged.
    fn judged(&mut self, stamp: u64, dismissed: bool, (window, pid): (isize, u32)) {
        for back in 0..self.met.min(BLURS_KEPT) {
            let at = (self.met - 1 - back) % BLURS_KEPT;
            let one = &mut self.ring[at];
            if one.stamp == stamp && one.dismissed.is_none() {
                one.dismissed = Some(dismissed);
                one.judged_window = window;
                one.judged_pid = pid;
                return;
            }
        }
    }

    /// How many were ever met.
    pub fn count(&self) -> usize {
        self.met
    }

    /// Those met since the first `from` (as [`Blurs::count`] said then), oldest first; the ring's
    /// oldest are gone past [`BLURS_KEPT`].
    pub fn since(&self, from: usize) -> Vec<Blur> {
        let from = from.max(self.met.saturating_sub(BLURS_KEPT));
        (from..self.met)
            .map(|n| self.ring[n % BLURS_KEPT])
            .collect()
    }
}

/// Each loss of the keyboard since the `from`th, one to a line: how long ago, the window in front
/// then, and what the blur guard did with it.
pub(crate) fn blurs_said(from: usize) -> String {
    let met = blurs().since(from);
    if met.is_empty() {
        return "  (no loss of the keyboard)".to_string();
    }
    let whose = |pid: u32| {
        if pid == 0 {
            "no window"
        } else if pid == std::process::id() {
            "this process's own"
        } else {
            "another program's"
        }
    };
    met.iter()
        .map(|one| {
            let judged = match one.dismissed {
                Some(dismissed) => format!(
                    "the blur guard {} it with {} ({}) in front",
                    if dismissed { "dismissed" } else { "kept" },
                    crate::front::window_of(hwnd(one.judged_window)),
                    whose(one.judged_pid)
                ),
                None => "not judged by the blur guard".to_string(),
            };
            format!(
                "  {} ms ago, stamp {}, {} ({}) in front at the stamp, {judged}",
                one.at.map_or(0, |at| at.elapsed().as_millis()),
                one.stamp,
                crate::front::window_of(hwnd(one.window)),
                whose(one.pid),
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The query the scripted brain finds files, tabs and pages for.
const ELSEWHERE: &str = "report";
/// A query the scripted brain answers with one group and nothing else, whose tabs can come late.
const ONE_GROUP: &str = "clip";
/// What the scripted brain offers to open as an address, as a path, or to search the web for.
const OFFERED: &[&str] = &[
    "github.com/zed-industries",
    r"C:\Users",
    "weather tomorrow",
    TYPED_FILE,
    FALLBACK_ALONE,
    FALLBACK_FOOT,
    LATE_OVER_SECTION,
    LATE_PAGES,
];

/// A query the scripted brain finds a file and the fallback section for, whose tabs can come
/// late: they land above the section, which stays last (CB3 M6).
const LATE_OVER_SECTION: &str = "wiki";

/// A query the scripted brain finds remembered pages for, which can wait for the summon's update
/// of the history copies (D250, D255).
const LATE_PAGES: &str = "garden";

/// The remembered pages [`LATE_PAGES`] finds.
fn garden_pages() -> Vec<Row> {
    use flashrail_core::browsers::Hit;
    let page = |title: &str, url: &str, visits: i64| {
        flashrail_core::launcher::elsewhere::page_row(&Hit {
            title: title.into(),
            url: url.into(),
            browser: "Firefox".into(),
            bookmark: false,
            visits,
            icon: None,
        })
    };
    let pages = vec![
        page(
            "Garden planner - Spring beds",
            "https://garden.example.com/planner",
            9,
        ),
        page(
            "Raised garden bed plans",
            "https://diy.example.com/raised-garden-bed",
            3,
        ),
    ];
    flashrail_core::launcher::elsewhere::matched(pages, LATE_PAGES)
}

/// A query nothing matches: the fallback commands' section alone (D235 a).
const FALLBACK_ALONE: &str = "qqzzv";
/// A query one command matches: the fallback commands' section at the foot (D235 a).
const FALLBACK_FOOT: &str = "calc";

/// The fallback commands a preferences file with none of its own holds (D235 b).
fn default_fallbacks() -> Vec<flashrail_core::websearch::Command> {
    flashrail_core::websearch::commands(&flashrail_core::preferences::Search::default().fallbacks)
}

/// An address that is also a folder's name, which the scripted brain's files find (CB2 M3).
const TYPED_FILE: &str = "paint.net";
/// The id of that folder's row.
const TYPED_FOLDER: &str = r"file:D:\Tools\paint.net";

/// Files, a tab and pages for [`ELSEWHERE`], built and marked as the core builds them.
fn elsewhere_rows() -> Vec<Row> {
    flashrail_core::launcher::elsewhere::matched(found_elsewhere(), ELSEWHERE)
}

fn found_elsewhere() -> Vec<Row> {
    use flashrail_core::browsers::Hit;
    use flashrail_core::files::FileHit;
    use flashrail_core::launcher::elsewhere::{file_row, page_row, tab_row};
    let file = |name: &str, path: &str, is_dir: bool| {
        file_row(&FileHit {
            name: name.into(),
            path: path.into(),
            is_dir,
            snippet: None,
            demoted: false,
        })
    };
    let page = |title: &str, url: &str, bookmark: bool| {
        page_row(&Hit {
            title: title.into(),
            url: url.into(),
            browser: "Firefox".into(),
            bookmark,
            visits: 4,
            icon: None,
        })
    };
    // A real file and folder, so each row asks the shell for its own icon as a found file's
    // does; removed once the shots are taken.
    let (report, folder) = shot_files();
    vec![
        file("Quarterly report.pdf", &report, false),
        file("Reports", &folder, true),
        // An Edge tab, whose panel can offer Close Tab (D217 b).
        tab_row(
            "tab:firefox:7",
            "Weekly report - Team wiki",
            "Edge",
            Some(r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"),
            Some("https://wiki.example.com/team/weekly-report"),
            "firefox:7",
        ),
        page(
            "Report a bug - GitHub Docs",
            "https://docs.github.com/en/report-a-bug",
            true,
        ),
        page(
            "Annual report 2025",
            "https://example.com/annual-report-2025",
            false,
        ),
    ]
}

impl Brain for Counting {
    fn showing(&self) {
        self.inner.showing();
    }
    fn shown(&self, took_focus: bool) {
        *self.took_focus.lock().unwrap_or_else(|p| p.into_inner()) = Some(took_focus);
        let shown = self.shown.fetch_add(1, Ordering::SeqCst) + 1;
        let until = self.fail_icons_until.load(Ordering::SeqCst);
        if until > 0 {
            // Every extraction fails inside the core's own, after the shell gave its handle,
            // until this many summons have been shown.
            self.inner.0.icons.fail_after_the_handle(shown < until);
        }
        self.inner.shown(took_focus);
    }
    fn painted(&self) {
        self.painted.fetch_add(1, Ordering::SeqCst);
        self.inner.painted();
    }
    fn summon_steps(&self, steps: flashrail_core::timing::Steps) {
        self.inner.summon_steps(steps);
    }
    fn dismissing(&self) {
        self.inner.dismissing();
    }
    fn stays(&self, stamped: u64) -> bool {
        self.inner.stays(stamped)
    }
    fn kept_away(&self) {
        self.inner.kept_away();
    }
    fn regained(&self) {
        self.inner.regained();
    }
    fn blurred(&self, stamped: u64) -> bool {
        // Asked by the blur guard with the launcher up and another program's window in front,
        // which it read just before.
        let judged_by = in_front_with_owner();
        let dismissed = self.inner.blurred(stamped);
        blurs().judged(stamped, dismissed, judged_by);
        dismissed
    }
    fn stamp(&self) -> u64 {
        // Read as the launcher loses the keyboard (`WM_ACTIVATE` or `WM_ACTIVATEAPP`, by the
        // subclass): a direct loss is both, so it is recorded twice with the same stamp.
        let stamp = self.inner.stamp();
        let (window, pid) = in_front_with_owner();
        blurs().met(Blur {
            stamp,
            at: Some(Instant::now()),
            window,
            pid,
            ..Blur::default()
        });
        stamp
    }
    fn summon_on(&self) -> flashrail_core::preferences::SummonOn {
        self.inner.summon_on()
    }
    fn system_settings(&self) -> flashrail_core::session::SystemSettings {
        self.inner.system_settings()
    }
    fn appearance(
        &self,
    ) -> (
        flashrail_core::presenter::LauncherSize,
        flashrail_core::presenter::Look,
    ) {
        self.inner.appearance()
    }
    fn window_failed(&self, why: &str) {
        panic!("the launcher's window could not be made: {why}");
    }
    fn window_made(&self) {
        self.inner.window_made();
    }
    fn placement(&self, failed: Option<&str>) {
        if let Some(why) = failed {
            panic!("the launcher could not be placed: {why}");
        }
    }
    fn ready(&self, since_start: Duration) {
        self.inner.ready(since_start);
    }
    fn start(&self, then: Box<dyn FnOnce() + Send>) {
        self.inner.start(then);
    }
    fn shutdown(&self) {
        self.inner.shutdown();
    }
    fn search(&self, query: String) -> Answer<Result<Vec<Row>, String>> {
        self.searches.fetch_add(1, Ordering::SeqCst);
        if query == OBSERVER_PANIC {
            // Asked for by the field's change observer, on the UI thread, before any answer.
            panic!("on purpose: a search asked for in the field's observer that panics");
        }
        if query == RENDER_PANIC {
            // A row whose icon is asked for while the list is drawn.
            let mut row = scripted_row("app:render", "Render", "", "Application", &[]);
            row.icon = flashrail_core::launcher::marks::Icon::File {
                path: RENDER_PANIC.into(),
                letter: "R".into(),
            };
            return Box::pin(std::future::ready(Ok(vec![row])));
        }
        if query == "panic!" {
            // Polled by the launcher's own task on the UI thread, as every answer is.
            return Box::pin(async { panic!("on purpose: a search answer that panics") });
        }
        if self.scripted && query == "failing" {
            return Box::pin(std::future::ready(Err(
                "search is paused while Flashrail rereads your Start menu. Try again in a moment"
                    .to_string(),
            )));
        }
        if self.scripted {
            // A typed address at the top, as the core's brain puts it (D217 f).
            let browser = flashrail_core::launcher::elsewhere::is_url(&query)
                .then(flashrail_core::browsers::default_browser)
                .flatten()
                .map(|path| path.to_string_lossy().into_owned());
            return Box::pin(std::future::ready(Ok(
                flashrail_core::launcher::elsewhere::with_typed_address(
                    scripted(&query),
                    &query,
                    browser.as_deref(),
                ),
            )));
        }
        self.inner.search(query)
    }
    // A case's rows are its own and the person's files and browser history stay unread; the
    // shots' scripted queries get files, tabs, pages and offers as the core makes them.
    fn elsewhere(&self, query: String) -> Looking {
        let late = self.scripted
            && (query == ELSEWHERE || query == ONE_GROUP || query == LATE_OVER_SECTION)
            && self
                .late_gate
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .is_some();
        let mut rows = if self.scripted && query == ELSEWHERE {
            let mut rows = elsewhere_rows();
            if late && self.late_keeps_tab.load(Ordering::SeqCst) {
                // The tab as the core's tab rows are, so the late read's copy of it is it.
                for row in &mut rows {
                    if row.mode == "browser-tab" {
                        row.id = "browser-tab:firefox:7".into();
                    }
                }
            } else if late {
                rows.retain(|row| row.mode != "browser-tab");
            }
            rows
        } else if self.scripted && query == PREVIEWED {
            previewed_rows()
        } else if self.scripted && query == TYPED_FILE {
            vec![flashrail_core::launcher::elsewhere::file_row(
                &flashrail_core::files::FileHit {
                    name: TYPED_FILE.to_string(),
                    path: r"D:\Tools\paint.net".to_string(),
                    is_dir: true,
                    snippet: None,
                    demoted: false,
                },
            )]
        } else if self.scripted && query == LATE_PAGES {
            garden_pages()
        } else if self.scripted && query == LATE_OVER_SECTION {
            vec![flashrail_core::launcher::elsewhere::file_row(
                &flashrail_core::files::FileHit {
                    name: "Wiki export.html".to_string(),
                    path: r"D:\Notes\Wiki export.html".to_string(),
                    is_dir: false,
                    snippet: None,
                    demoted: false,
                },
            )]
        } else {
            Vec::new()
        };
        let files: Vec<Row> = rows
            .iter()
            .filter(|row| row.mode == "file")
            .cloned()
            .collect();
        let held = (self.scripted && query == OFFERED[0])
            .then(|| {
                self.files_gate
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .take()
            })
            .flatten();
        // Pages that wait for the summon's update answer apart, once the case lets them go, and
        // the rest answers without them (D250).
        let waiting = (self.scripted && query == LATE_PAGES)
            .then(|| {
                self.pages_wait_gate
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .take()
            })
            .flatten();
        let pages: Answer<FoundPages> = match waiting {
            Some(gate) => {
                let apart: Vec<Row> = rows
                    .iter()
                    .filter(|row| row.id.starts_with("browser:"))
                    .cloned()
                    .collect();
                rows.retain(|row| !row.id.starts_with("browser:"));
                Box::pin(async move {
                    let _ = gate.recv().await;
                    FoundPages { rows: apart }
                })
            }
            None => Box::pin(std::future::ready(FoundPages { rows: Vec::new() })),
        };
        if let Some(gate) = held {
            return Looking {
                files: Box::pin(async move {
                    let _ = gate.recv().await;
                    files
                }),
                all: Box::pin(std::future::ready(Ok(FoundElsewhere {
                    rows,
                    tabs_late: late,
                }))),
                pages,
            };
        }
        Looking {
            files: Box::pin(std::future::ready(files)),
            all: Box::pin(std::future::ready(Ok(FoundElsewhere {
                rows,
                tabs_late: late,
            }))),
            pages,
        }
    }
    fn refresh_files(&self, query: String) -> Answer<Result<Vec<Row>, String>> {
        if self.scripted {
            Box::pin(std::future::ready(Ok(Vec::new())))
        } else {
            self.inner.refresh_files(query)
        }
    }
    fn late_tabs(&self, query: String) -> Answer<Vec<Row>> {
        let gate = self
            .late_gate
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        match gate {
            Some(gate) if self.scripted && query == ELSEWHERE => Box::pin(async move {
                let _ = gate.recv().await;
                use flashrail_core::launcher::elsewhere::tab_row;
                vec![
                    tab_row(
                        "browser-tab:firefox:7",
                        "Weekly report - Team wiki",
                        "Firefox",
                        None,
                        Some("https://wiki.example.com/team/weekly-report"),
                        "firefox:7",
                    ),
                    tab_row(
                        "browser-tab:firefox:9",
                        "Report template - Drive",
                        "Firefox",
                        None,
                        Some("https://drive.example.com/templates/report"),
                        "firefox:9",
                    ),
                ]
            }),
            Some(gate) if self.scripted && query == ONE_GROUP => Box::pin(async move {
                let _ = gate.recv().await;
                use flashrail_core::launcher::elsewhere::tab_row;
                vec![tab_row(
                    "browser-tab:firefox:11",
                    "Clipping service - Team wiki",
                    "Firefox",
                    None,
                    Some("https://wiki.example.com/team/clipping-service"),
                    "firefox:11",
                )]
            }),
            Some(gate) if self.scripted && query == LATE_OVER_SECTION => Box::pin(async move {
                let _ = gate.recv().await;
                use flashrail_core::launcher::elsewhere::tab_row;
                vec![tab_row(
                    "browser-tab:firefox:13",
                    "Team wiki - Home",
                    "Firefox",
                    None,
                    Some("https://wiki.example.com/team"),
                    "firefox:13",
                )]
            }),
            _ => Box::pin(std::future::ready(Vec::new())),
        }
    }
    fn offers(&self, typed: String) -> Answer<Vec<Row>> {
        let rows = if self.scripted && OFFERED.contains(&typed.as_str()) {
            // The default browser's own mark on the address and web rows, as the core gives it,
            // and the default fallback commands.
            let browser = flashrail_core::browsers::default_browser()
                .map(|path| path.to_string_lossy().into_owned());
            flashrail_core::launcher::elsewhere::offers(
                &typed,
                browser.as_deref(),
                &default_fallbacks(),
                browser.as_deref(),
            )
        } else {
            Vec::new()
        };
        Box::pin(std::future::ready(rows))
    }
    fn file_search_gap(&self) -> Answer<Option<Row>> {
        let gap = self.gap.load(Ordering::SeqCst).then(|| {
            flashrail_core::launcher::elsewhere::gap_row(flashrail_core::files::Missing::Absent)
        });
        Box::pin(std::future::ready(gap))
    }
    // No update pill, and nothing a case does reaches the network or restarts.
    fn update_progress(&self) -> flashrail_core::update::Progress {
        flashrail_core::update::Progress::Unknown
    }
    fn start_update(
        &self,
        _press: flashrail_core::launcher::footer::UpdatePress,
    ) -> Answer<Result<(), String>> {
        Box::pin(std::future::ready(Ok(())))
    }
    fn open(&self, row: Row, query: String) -> Answer<Result<Opened, String>> {
        self.opened
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push((row.id.clone(), query.clone()));
        // An answer is the brain's to carry out, into the fake clipboard; anything else is
        // only recorded, so no case opens a real program.
        if row.mode == "answer" {
            return self.inner.open(row, query);
        }
        // A favorite whose target is not there any more, for the shots of what the bar says.
        if row.id == "app:gone" {
            return Box::pin(std::future::ready(Err(
                "Old notes is not where it was. Pin it again from its new place.".to_string(),
            )));
        }
        // The clipboard history is a view the launcher does not draw natively yet, as the brain
        // answers for it.
        if row.id == "builtin:clipboard" {
            return Box::pin(std::future::ready(Ok(Opened {
                message: flashrail_core::launcher::enter::not_drawn("The clipboard history"),
                follow: Follow::NotDrawn,
            })));
        }
        Box::pin(std::future::ready(Ok(Opened {
            message: String::new(),
            follow: Follow::Nothing,
        })))
    }
    fn keys(&self) -> Answer<KeyPrefs> {
        self.inner.keys()
    }
    fn held_icon(&self, path: &str) -> Option<Vec<u8>> {
        self.inner.held_icon(path)
    }
    fn icon(&self, path: String) -> Answer<Result<Option<Vec<u8>>, String>> {
        if path == RENDER_PANIC {
            // Asked for by the list's drawing, inside the launcher's render.
            panic!("on purpose: an icon asked for in the launcher's render that panics");
        }
        let failed = Arc::clone(&self.icon_failed_since_shown);
        let asked = self.inner.icon(path);
        Box::pin(async move {
            let answer = asked.await;
            if answer.is_err() {
                failed.store(true, Ordering::SeqCst);
            }
            answer
        })
    }
    fn press_hotkey(&self, accelerator: String) {
        self.inner.press_hotkey(accelerator);
    }
    fn open_settings(&self, section: Option<String>) {
        self.inner.open_settings(section);
    }
    fn building(&self) -> Answer<bool> {
        if self.scripted {
            return Box::pin(std::future::ready(self.reading.load(Ordering::SeqCst)));
        }
        self.inner.building()
    }
    fn launch(
        &self,
        id: String,
    ) -> Answer<Result<flashrail_core::commands::launch::LaunchedCommand, String>> {
        // Recorded only, so no case launches a real command.
        self.opened
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push((id, String::new()));
        Box::pin(std::future::ready(Ok(
            flashrail_core::commands::launch::LaunchedCommand::default(),
        )))
    }
    fn launch_with(
        &self,
        extension: String,
        name: String,
        given: flashrail_core::actions::Given,
    ) -> Answer<Result<flashrail_core::commands::launch::LaunchedCommand, String>> {
        self.inner.launch_with(extension, name, given)
    }
    fn installed_widgets(&self) -> Answer<Vec<flashrail_core::widgets::installed::WidgetRecord>> {
        self.inner.installed_widgets()
    }
    fn run_widget(&self, id: String, asked: bool) -> Answer<Result<String, String>> {
        self.inner.run_widget(id, asked)
    }
    fn saved_cards(
        &self,
        ids: Vec<String>,
    ) -> Answer<Vec<(String, flashrail_core::widgets::saved::Saved)>> {
        self.inner.saved_cards(ids)
    }
    fn save_card(&self, id: String, saved: flashrail_core::widgets::saved::Saved) {
        self.inner.save_card(id, saved)
    }
    fn widget_answering(&self, session: String) {
        self.inner.widget_answering(session)
    }
    fn quit(&self) {
        self.inner.quit();
    }
    fn notice(&self) -> Option<String> {
        self.inner.notice()
    }
    fn summon_checks(&self) {
        // The update checks ask GitHub and the store; the suite reaches no network.
    }
    fn history(&self) -> Answer<Vec<String>> {
        self.inner.history()
    }
    fn complete_path(&self, typed: String) -> Answer<Option<String>> {
        self.inner.complete_path(typed)
    }
    fn ai_ready(&self) -> Answer<Result<flashrail_core::launcher::chip::Asker, String>> {
        if let Some(asker) = self.asker.lock().unwrap_or_else(|p| p.into_inner()).clone() {
            return Box::pin(std::future::ready(Ok(asker)));
        }
        self.inner.ai_ready()
    }
    fn actions(&self, row: Row) -> Answer<Result<Vec<flashrail_core::action::ActionInfo>, String>> {
        self.inner.actions(row)
    }
    fn run_action(&self, id: String, row: Row) -> Answer<Result<(String, Option<u64>), String>> {
        self.run_action_with_arg(id, row, None)
    }
    fn run_action_with_arg(
        &self,
        id: String,
        row: Row,
        _argument: Option<String>,
    ) -> Answer<Result<(String, Option<u64>), String>> {
        self.opened
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push((format!("action:{id}"), row.id));
        Box::pin(std::future::ready(Ok((String::new(), None))))
    }
    fn undo(&self, id: u64) -> Answer<Result<String, String>> {
        self.inner.undo(id)
    }
    fn switches(&self, ids: Vec<String>) -> Answer<Result<Vec<Option<bool>>, String>> {
        self.inner.switches(ids)
    }
    // The shots' files show what the script says they hold; nothing reads a real file.
    fn file_preview(
        &self,
        path: String,
    ) -> Answer<Result<Option<flashrail_core::launcher::preview::Seen>, String>> {
        Box::pin(std::future::ready(Ok(scripted_preview(&path))))
    }
    fn forget_file_previews(&self) {
        self.inner.forget_file_previews();
    }
    fn favorites(&self) -> Answer<Vec<Row>> {
        let named = self
            .favorites
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        match named {
            Some(rows) => Box::pin(std::future::ready(rows)),
            None => self.inner.favorites(),
        }
    }
    fn forwarded(&self, from_a_second_launch: bool, argv: Vec<String>) {
        self.inner.forwarded(from_a_second_launch, argv);
    }
    fn question(&self) -> Option<flashrail_core::questions::FrontQuestion> {
        self.inner.question()
    }
    fn answer_question(&self, id: u64, answer: flashrail_core::questions::Answer) {
        self.inner.answer_question(id, answer);
    }
    fn settings_brain(&self) -> Arc<dyn flashrail_native::ui::settings::brain::SettingsBrain> {
        self.inner.settings_brain()
    }
    fn open_ask(&self, intent: flashrail_core::commands::ai::AskOpen) {
        self.inner.open_ask(intent);
    }
    fn ask_brain(&self) -> Arc<dyn flashrail_native::ui::ask::brain::AskBrain> {
        self.inner.ask_brain()
    }
    fn emoji_tone(&self) -> Answer<flashrail_core::emoji::Tone> {
        self.inner.emoji_tone()
    }
    fn emoji_search(
        &self,
        query: String,
    ) -> Answer<Result<Vec<flashrail_core::registry::SearchResult>, String>> {
        self.inner.emoji_search(query)
    }
    fn emoji_recent(
        &self,
        tone: flashrail_core::emoji::Tone,
        limit: usize,
    ) -> Answer<Vec<flashrail_core::registry::CommandRecord>> {
        self.inner.emoji_recent(tone, limit)
    }
    fn emoji_pick(
        &self,
        id: String,
        glyph: String,
        query: String,
        action: Option<flashrail_core::emoji::Primary>,
    ) -> Answer<Result<String, String>> {
        self.inner.emoji_pick(id, glyph, query, action)
    }
    fn emoji_set_tone(&self, tone: flashrail_core::emoji::Tone) -> Answer<Result<(), String>> {
        self.inner.emoji_set_tone(tone)
    }
    fn clipboard_search(
        &self,
        query: String,
        kind: Option<String>,
    ) -> Answer<Result<Vec<flashrail_core::clipboard::store::Entry>, String>> {
        self.inner.clipboard_search(query, kind)
    }
    fn clipboard_entry(
        &self,
        id: i64,
    ) -> Answer<Result<Option<flashrail_core::clipboard::commands::RawDetail>, String>> {
        self.inner.clipboard_entry(id)
    }
    fn clipboard_paste(
        &self,
        id: i64,
        paste: bool,
        plain_text: bool,
    ) -> Answer<Result<(), String>> {
        self.inner.clipboard_paste(id, paste, plain_text)
    }
    fn clipboard_pin(&self, id: i64, pinned: bool) -> Answer<Result<(), String>> {
        self.inner.clipboard_pin(id, pinned)
    }
    fn clipboard_delete(&self, id: i64) -> Answer<Result<(), String>> {
        self.inner.clipboard_delete(id)
    }
    fn clipboard_clear(&self, everything: bool) -> Answer<Result<usize, String>> {
        self.inner.clipboard_clear(everything)
    }
    fn clipboard_count(&self) -> Answer<Result<i64, String>> {
        self.inner.clipboard_count()
    }
    fn clipboard_last_skipped(&self) -> Answer<Option<flashrail_core::clipboard::monitor::Skipped>> {
        self.inner.clipboard_last_skipped()
    }
    fn clipboard_dismiss_skipped(&self) {
        self.inner.clipboard_dismiss_skipped();
    }
    fn clipboard_keep_current(&self) -> Answer<Result<(), String>> {
        self.inner.clipboard_keep_current()
    }
    fn clipboard_merge(&self, ids: Vec<i64>, separator: String) -> Answer<Result<String, String>> {
        self.inner.clipboard_merge(ids, separator)
    }
    fn clipboard_collections(
        &self,
    ) -> Answer<Result<Vec<flashrail_core::clipboard::store::Collection>, String>> {
        self.inner.clipboard_collections()
    }
    fn clipboard_create_collection(&self, name: String) -> Answer<Result<i64, String>> {
        self.inner.clipboard_create_collection(name)
    }
    fn clipboard_add_to_collection(
        &self,
        collection: i64,
        ids: Vec<i64>,
    ) -> Answer<Result<usize, String>> {
        self.inner.clipboard_add_to_collection(collection, ids)
    }
    fn search_app_volume(&self, query: String) -> Answer<Result<Vec<Row>, String>> {
        self.inner.search_app_volume(query)
    }
    fn search_processes(&self, query: String) -> Answer<Result<Vec<Row>, String>> {
        self.inner.search_processes(query)
    }
    fn search_controls(&self, query: String) -> Answer<Result<Vec<Row>, String>> {
        self.inner.search_controls(query)
    }
    fn workspace_window_count(&self) -> Answer<usize> {
        self.inner.workspace_window_count()
    }
    fn save_workspace(&self, name: String) -> Answer<Result<usize, String>> {
        self.inner.save_workspace(name)
    }
    fn widgets_prefs(&self) -> Answer<flashrail_core::preferences::Widgets> {
        self.inner.widgets_prefs()
    }
    fn set_widget_pinned(
        &self,
        id: String,
        pinned: bool,
    ) -> Answer<Result<flashrail_core::preferences::Widgets, String>> {
        self.inner.set_widget_pinned(id, pinned)
    }
    fn change_card(
        &self,
        change: flashrail_core::widgets::row::RowChange,
    ) -> Answer<Result<flashrail_core::preferences::Widgets, String>> {
        self.inner.change_card(change)
    }
    fn world_clock_readings(
        &self,
    ) -> Answer<Result<Vec<(String, Option<flashrail_core::zones::Reading>)>, String>> {
        self.inner.world_clock_readings()
    }
    fn weather_now(&self) -> Answer<Result<flashrail_core::weather::Weather, String>> {
        self.inner.weather_now()
    }
    fn media_now(&self) -> Answer<flashrail_native::ui::media::Read> {
        self.inner.media_now()
    }
    fn media_press(&self, press: flashrail_core::media::Press) -> Answer<Result<(), String>> {
        self.inner.media_press(press)
    }
    fn store_browse(
        &self,
        query: flashrail_core::store::Query,
        refresh: bool,
    ) -> Answer<Result<flashrail_core::store::Browse, String>> {
        self.inner.store_browse(query, refresh)
    }
    fn store_gallery(&self, name: String) -> Answer<Result<Vec<String>, String>> {
        self.inner.store_gallery(name)
    }
    fn store_prepare(
        &self,
        name: String,
    ) -> Answer<Result<flashrail_core::store::install::Preparation, String>> {
        self.inner.store_prepare(name)
    }
    fn store_install(
        &self,
        name: String,
    ) -> Answer<Result<flashrail_core::store::install::Done, String>> {
        self.inner.store_install(name)
    }
    fn store_discard(&self) -> Answer<Result<(), String>> {
        self.inner.store_discard()
    }
    fn store_ready(&self) -> Answer<Result<bool, String>> {
        self.inner.store_ready()
    }
    fn store_windows_only(&self) -> Answer<bool> {
        self.inner.store_windows_only()
    }
    fn search_windows(&self, query: String) -> Answer<Result<Vec<Row>, String>> {
        self.inner.search_windows(query)
    }
    fn window_preview_raw(&self, id: String) -> Answer<Result<Option<Vec<u8>>, String>> {
        self.inner.window_preview_raw(id)
    }
    fn forget_window_previews(&self) {
        self.inner.forget_window_previews()
    }
    fn key_sheet(&self) -> Answer<Result<Vec<flashrail_core::keysheet::KeySection>, String>> {
        self.inner.key_sheet()
    }
    fn activate_handler(
        &self,
        session: String,
        handler: String,
        args: Option<serde_json::Value>,
    ) -> Answer<Result<serde_json::Value, String>> {
        self.inner.activate_handler(session, handler, args)
    }
    fn perform_builtin(
        &self,
        session: String,
        tag: String,
        props: serde_json::Value,
    ) -> Answer<Result<String, String>> {
        self.inner.perform_builtin(session, tag, props)
    }
    fn unload_extension(&self, session: String) -> Answer<Result<bool, String>> {
        self.inner.unload_extension(session)
    }
    fn extension_asset_raw(
        &self,
        session: String,
        name: String,
    ) -> Answer<Result<Option<(Vec<u8>, String)>, String>> {
        self.inner.extension_asset_raw(session, name)
    }
    fn extension_remote_image(&self, url: String) -> Answer<Result<Option<(Vec<u8>, String)>, String>> {
        self.inner.extension_remote_image(url)
    }
    fn open_url(&self, url: String) -> Answer<Result<(), String>> {
        self.inner.open_url(url)
    }
    fn list_folder(
        &self,
        path: String,
    ) -> Answer<Result<flashrail_core::folder_browse::FolderListing, String>> {
        self.inner.list_folder(path)
    }
    fn folder_summary(
        &self,
        path: String,
    ) -> Answer<Result<flashrail_core::folder_browse::FolderSummary, String>> {
        self.inner.folder_summary(path)
    }
    fn pick_files(
        &self,
        session: String,
        directories: bool,
        multiple: bool,
    ) -> Answer<Result<Vec<String>, String>> {
        self.inner.pick_files(session, directories, multiple)
    }
    fn remember_extension_field(
        &self,
        extension: String,
        command: String,
        id: String,
        value: serde_json::Value,
    ) {
        self.inner
            .remember_extension_field(extension, command, id, value)
    }
    fn ai_outstanding(&self) -> Option<flashrail_core::ai::approval::Asking> {
        self.inner.ai_outstanding()
    }
    fn ai_decide(&self, id: String, allowed: bool) {
        self.inner.ai_decide(id, allowed)
    }
    fn open_quicklink(&self, id: String, query: String) -> Answer<Result<String, String>> {
        self.opened
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push((format!("quicklink:{id}"), query));
        Box::pin(std::future::ready(Ok(String::new())))
    }
    fn paste_snippet_filled(
        &self,
        id: String,
        _values: std::collections::BTreeMap<String, String>,
    ) -> Answer<Result<String, String>> {
        self.opened
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push((format!("snippet:{id}"), String::new()));
        Box::pin(std::future::ready(Ok("Pasted".to_string())))
    }
    fn run_script(&self, path: String, _args: Vec<String>) -> Answer<Result<String, String>> {
        self.opened
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push((format!("script:{path}"), String::new()));
        Box::pin(std::future::ready(Ok("job0".to_string())))
    }
    fn cancel_script(&self, _job: String) -> bool {
        true
    }
    fn search_destinations(&self, query: String, source: String) -> Answer<Result<Vec<Row>, String>> {
        self.inner.search_destinations(query, source)
    }
    fn window_layouts(&self) -> Answer<Vec<flashrail_core::layouts::Layout>> {
        self.inner.window_layouts()
    }
    fn copy_text(&self, _text: String) -> Answer<Result<(), String>> {
        Box::pin(std::future::ready(Ok(())))
    }
}

/// Where the shots' found file and folder are made: in the build's own scratch folder.
fn shot_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("shot-files")
}

/// The shots' found file and folder, made if they are not there yet: their paths.
fn shot_files() -> (String, String) {
    let dir = shot_dir();
    let report = dir.join("Quarterly report.pdf");
    let folder = dir.join("Reports");
    let _ = std::fs::create_dir_all(&folder);
    if !report.exists() {
        let _ = std::fs::write(&report, b"%PDF-1.4\n");
    }
    (
        report.to_string_lossy().into_owned(),
        folder.to_string_lossy().into_owned(),
    )
}

/// The shots' found file and folder removed.
fn shot_files_removed() {
    let _ = std::fs::remove_dir_all(shot_dir());
}

/// Removes a folder when it is dropped, however the code holding it ends: a failed assertion
/// unwinds through it, where a call at the end of the case never runs.
pub struct Removed(pub PathBuf);

impl Drop for Removed {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Held by the parent for a shots child, whose own panic aborts it before it can clean up: the
/// folder `shot_files` made goes when the parent's run of the case ends, a failure included.
pub fn shot_files_guard() -> Removed {
    Removed(shot_dir())
}

/// The guard, checked on every run without a window: a panic through it leaves no folder.
pub fn removed_check() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("removed-check");
    std::fs::create_dir_all(dir.join("Reports")).expect("a folder to remove");
    std::fs::write(dir.join("Quarterly report.pdf"), b"%PDF-1.4\n").expect("a file");
    let unwound = std::panic::catch_unwind(|| {
        let _guard = Removed(dir.clone());
        panic!("a case that fails");
    });
    let left = dir.exists();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(unwound.is_err(), "the check's own panic did not unwind");
    assert!(!left, "the guard left {} after a panic", dir.display());
}

/// The query the scripted brain finds previewed files for, and those files: a text and a
/// picture.
const PREVIEWED: &str = "plan";
const PLAN_TEXT: &str = r"C:\Users\Sam\Documents\Kitchen plan.md";
const PLAN_PICTURE: &str = r"C:\Users\Sam\Pictures\Kitchen plan.png";

fn previewed_rows() -> Vec<Row> {
    use flashrail_core::files::FileHit;
    let file = |name: &str, path: &str| {
        flashrail_core::launcher::elsewhere::file_row(&FileHit {
            name: name.into(),
            path: path.into(),
            is_dir: false,
            snippet: None,
            demoted: false,
        })
    };
    flashrail_core::launcher::elsewhere::matched(
        vec![
            file("Kitchen plan.md", PLAN_TEXT),
            file("Kitchen plan.png", PLAN_PICTURE),
        ],
        PREVIEWED,
    )
}

/// What a scripted file holds: the plan's first lines, and Flashrail's own mark as the picture.
fn scripted_preview(path: &str) -> Option<flashrail_core::launcher::preview::Seen> {
    use flashrail_core::launcher::preview::{lines, Format, Seen};
    match path {
        PLAN_TEXT => Some(Seen::Text(lines(
            "# Kitchen plan\n\nBudget: 4,200\n\n## Order\n\n1. Strip the old units\n\
             2. Move the sink 40 cm left\n3. Tiles: matte, 10 x 20\n\t- grout in warm grey\n\
             4. Worktop: oak, oiled\n\n## Questions\n\n- Does the window sill need replacing?\n\
             - Socket by the hob, or on the island?\n",
        ))),
        PLAN_PICTURE => Some(Seen::Picture {
            format: Format::Png,
            bytes: include_bytes!("../../res/brand/png/icon-256.png").to_vec(),
        }),
        _ => None,
    }
}

/// One child case's brain and shell.
pub struct Case {
    pub core: &'static Core,
    pub shell: Arc<NativeShell>,
    pub brain: Arc<Counting>,
    /// For a case over a link of its own: the supervisor's end of the forward pipe, and a view of
    /// what the link has handed the UI thread and the forwards task has not taken yet.
    pub link: Option<(Mutex<std::io::PipeWriter>, async_channel::Receiver<In>)>,
    /// The case's own window, in front before every summon.
    pub other: isize,
    /// The dismissal count when the last summon was asked for.
    pub toggled_at: std::sync::atomic::AtomicU64,
    /// How many summons the case asked for.
    pub summons: AtomicUsize,
    /// The platform the brain runs on, whose clipboard a case can read.
    pub platform: Arc<FakePlatform>,
    /// The session's last input when the case began.
    pub input_at: u32,
    /// The window in front when the case began: the parent's.
    pub before: isize,
}

/// A link of the case's own, as the supervisor would make one: `Hello` written, the forward pipe's
/// write end kept, and every frame the app writes back appended to `acks.log` in `data` as it
/// arrives.
fn fake_link(
    data: &std::path::Path,
) -> (
    Arc<flashrail_native::link::Link>,
    async_channel::Receiver<In>,
    std::io::PipeWriter,
) {
    use flashrail_supervisor::frames::{read_frame, Frame};
    use std::io::Write;
    use std::os::windows::io::IntoRawHandle;
    let (forward_out, mut forward_in) = std::io::pipe().expect("the forward pipe");
    let (mut ack_out, ack_in) = std::io::pipe().expect("the acknowledgement pipe");
    let identity = flashrail_supervisor::identity();
    forward_in
        .write_all(
            &Frame::Hello {
                build: flashrail_supervisor::BUILD.to_string(),
                identity: identity.id.clone(),
                forwards_enabled: true,
                previous_exit: None,
                session_job: String::new(),
            }
            .encode(),
        )
        .expect("Hello is written");
    let handles = flashrail_native::link::Handles {
        forward: forward_out.into_raw_handle() as isize,
        ack: ack_in.into_raw_handle() as isize,
        job: 0,
    };
    let (link, from_link) =
        flashrail_native::link::open(handles, &identity).expect("the link opens");
    let log = data.join("acks.log");
    std::thread::spawn(move || {
        while let Ok(frame) = read_frame(&mut ack_out) {
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&log)
                .expect("acks.log opens");
            let _ = writeln!(file, "{frame:?}");
        }
    });
    (Arc::new(link), from_link, forward_in)
}

/// The data folder of the child `pid` running `case`, under the target folder.
pub(crate) fn data_dir_of(case: &str, pid: u32) -> PathBuf {
    PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("native-real")
        .join(format!("{case}-{pid}"))
}

/// The cases run with the blur guard off (`FLASHRAIL_NO_AUTOHIDE`). Another program can take the
/// keyboard at any moment of a run; with the guard on, that puts the launcher away, and the next
/// toggle the case means as a hide summons it instead, or the case's next step finds it gone (the
/// shots, C-d). So every case that keeps the launcher up and then puts it away itself, by a toggle
/// or by Escape, runs with the guard off, and [`toggle`] and [`in_front_still`] bring the launcher
/// back in front of a program that took the keyboard before the case goes on. The guard is on for
/// the cases about it and about other dismissals: `clicking_away_dismisses_once`,
/// `a_thousand_dismissals_each_run_once` (which names a round another program took the keyboard
/// in), `the_tray_menu_closes_when_the_keyboard_goes_elsewhere`; for the cases that put the
/// launcher away only by other means or not at all; and, so each feature keeps a case with the
/// defaults the person runs (D246 c, d), for `shots_light` and
/// `a_compact_launcher_opens_downward_with_the_blur_guard_on`, which fail naming the window that
/// took the keyboard when the guard puts the launcher away.
const BLUR_GUARD_OFF: &[&str] = &[
    "autohide_off_keeps_it_and_the_key_brings_it_forward",
    "a_compact_launcher_folds_back_when_another_program_takes_the_keyboard",
    "twenty_folds_come_back_to_where_they_began",
    "twenty_summons_and_hides_come_back_to_where_they_began",
    "a_long_run_of_summons_stops_climbing",
    "a_long_run_of_folds_stops_climbing",
    "frames_with_and_without_effects_are_timed",
    "icons_arrive_with_their_rows",
    "the_launcher_shows_and_hides_without_a_transition",
    "summon_type_dismiss",
    "the_brains_own_search_answers",
    "typing_searches_and_enter_opens_the_selected_row",
    "a_file_named_what_was_typed_goes_above_the_typed_address",
    "a_compact_launcher_opens_downward_from_its_top_edge",
    "a_summon_keeps_the_query_unselected_when_asked",
    "shots",
    "shots_oilslick",
    // A card's cases keep the launcher up through their keys; the one about a hide is not here.
    "an_enter_held_from_the_row_does_not_answer",
    "the_summon_key_puts_a_card_away",
    "a_question_asked_hidden_summons_the_launcher",
    "quit_with_a_card_up_answers_it_and_runs_its_at_quit",
    "question_shots",
];

/// Runs the child case `case` to its end, which ends the process.
pub fn child(case: &str) {
    let panics_on_purpose = CHILDREN.iter().any(|(name, code)| {
        *name == case && *code == flashrail_supervisor::code::RESTART_AFTER_PANIC
    });
    if !panics_on_purpose {
        crate::crash::install(case);
    }
    if BLUR_GUARD_OFF.contains(&case) {
        // Read once, by the core's build.
        // SAFETY: nothing else runs in this process yet.
        unsafe { std::env::set_var("FLASHRAIL_NO_AUTOHIDE", "1") };
    }
    flashrail_native::enter_apartment().expect("the apartment");
    flashrail_core::main_thread::mark();
    let data = data_dir_of(case, std::process::id());
    std::fs::create_dir_all(&data).expect("a data folder");
    if case == "shots_light" {
        // The one light theme, as the preferences file names it.
        std::fs::write(
            data.join("preferences.json"),
            r#"{ "appearance": { "theme": "frost-light" } }"#,
        )
        .expect("the preferences are written");
    }
    if case == "shots_oilslick" {
        // A third theme: a dark one with its own accent and surface, and a chroma wash.
        std::fs::write(
            data.join("preferences.json"),
            r#"{ "appearance": { "theme": "oilslick" } }"#,
        )
        .expect("the preferences are written");
    }
    if case == "a_summon_keeps_the_query_unselected_when_asked" {
        std::fs::write(
            data.join("preferences.json"),
            r#"{ "hotkey": { "selectQueryOnSummon": false } }"#,
        )
        .expect("the preferences are written");
    }
    let (send, receive) = flashrail_native::shell::queue();
    let shell = Arc::new(NativeShell::new(send.clone()));
    let paths = Paths::new(
        data.clone(),
        Install::Development,
        &data,
        &flashrail_core::paths::workspace_root(),
    );
    let platform = Arc::new(FakePlatform::new());
    let core = Core::build(
        Config {
            paths,
            startup: Arc::new(flashrail_core::startup::FakeStartup::new()),
        },
        shell.clone(),
        platform.clone(),
    )
    .expect("a core on the fake platform");
    let brain = Arc::new(Counting {
        inner: CoreBrain(core),
        shown: AtomicUsize::new(0),
        painted: AtomicUsize::new(0),
        searches: AtomicUsize::new(0),
        scripted: case != "the_brains_own_search_answers",
        reading: std::sync::atomic::AtomicBool::new(false),
        opened: Mutex::new(Vec::new()),
        took_focus: Mutex::new(None),
        asker: Mutex::new(None),
        gap: std::sync::atomic::AtomicBool::new(false),
        favorites: Mutex::new(None),
        late_gate: Mutex::new(None),
        late_keeps_tab: std::sync::atomic::AtomicBool::new(false),
        pages_wait_gate: Mutex::new(None),
        files_gate: Mutex::new(None),
        fail_icons_until: AtomicUsize::new(
            std::env::var("FLASHRAIL_CYCLE_ICON_FAILS")
                .ok()
                .and_then(|until| until.parse().ok())
                .unwrap_or(0),
        ),
        icon_failed_since_shown: Arc::default(),
    });
    if brain.fail_icons_until.load(Ordering::SeqCst) > 0 {
        // From before the window is made: its first list asks for its icons as it is made.
        core.icons.fail_after_the_handle(true);
    }
    // The parent's window, which the parent put in front: the keyboard goes back to it at the end.
    let before = foreground();
    // The case's own window, which every summon starts from, so no other program's activation
    // is pending when the launcher is shown.
    let other = other_window();
    if case == "toggles_sent_before_the_drain" {
        // The keyboard starts in the parent's window, another process's: a hide that handed it
        // back gives it there, while Windows' own choice after a hide is a window of this one.
        restore(before);
        let started = Instant::now();
        while foreground() != before {
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "the parent's window could not be put back in front"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        let now = Instant::now();
        shell.summon(Summon::Toggle { pressed_at: now });
        shell.summon(Summon::Toggle { pressed_at: now });
    } else if let Err(why) =
        crate::front::bring(other, crate::front::BOUND, &mut crate::front::pump)
    {
        // Before GPUI's loop runs, so the pump reaches only the case's own plain window.
        panic!("{why}");
    }
    let (link, case_link) =
        if case == "a_launch_forwarded_while_a_quit_waits_is_left_for_the_next_app" {
            let (link, from_link, forward_in) = fake_link(&data);
            (
                Some((link, from_link.clone())),
                Some((Mutex::new(forward_in), from_link)),
            )
        } else {
            (None, None)
        };
    let parts = flashrail_native::Parts {
        brain: brain.clone(),
        shell: shell.clone(),
        send,
        receive,
        core: Some(core),
        link,
        started: None,
        allow_capture: matches!(case, "shots" | "shots_light" | "shots_oilslick"),
    };
    // A case that moves the keyboard elsewhere means a click there; the case about a program
    // taking it turns this back on.
    core.stay_open.set(false);
    let case_name = case.to_string();
    let _ = SHELL.set(shell.clone());
    let test = Case {
        core,
        shell,
        brain,
        link: case_link,
        other,
        toggled_at: std::sync::atomic::AtomicU64::new(0),
        summons: AtomicUsize::new(0),
        platform,
        input_at: last_input(),
        before,
    };
    gpui_kit::application().run(move |cx| {
        flashrail_native::start(parts, cx);
        cx.spawn(async move |cx: &mut AsyncApp| {
            match case_name.as_str() {
                "summon_type_dismiss" => summon_type_dismiss(&test, cx).await,
                "toggles_sent_before_the_drain" => toggles_sent_before_the_drain(&test, cx).await,
                "a_close_puts_it_away" => a_close_puts_it_away(&test, cx).await,
                "a_destroyed_window_is_made_again" => {
                    a_destroyed_window_is_made_again(&test, cx).await
                }
                "a_window_gpui_removed_is_made_again" => {
                    a_window_gpui_removed_is_made_again(&test, cx).await
                }
                "clicking_away_dismisses_once" => clicking_away_dismisses_once(&test, cx).await,
                "a_program_taking_the_keyboard_leaves_the_launcher_up" => {
                    a_program_taking_the_keyboard_leaves_the_launcher_up(&test, cx).await
                }
                "a_summon_as_another_programs_window_appears_takes_the_keyboard" => {
                    a_summon_as_another_programs_window_appears(&test, cx).await
                }
                "a_keyboard_lost_without_a_message_puts_the_launcher_away" => {
                    a_keyboard_lost_without_a_message(&test, cx).await
                }
                "autohide_off_keeps_it_and_the_key_brings_it_forward" => {
                    autohide_off_keeps_it(&test, cx).await
                }
                "typing_searches_and_enter_opens_the_selected_row" => {
                    typing_searches_and_enter_opens(&test, cx).await
                }
                "the_brains_own_search_answers" => the_brains_own_search_answers(&test, cx).await,
                "a_picker_is_unowned_with_the_launcher_away" => {
                    a_picker_is_unowned_with_the_launcher_away(&test, cx).await
                }
                "a_question_hides_and_comes_back_with_the_launcher" => {
                    a_question_hides_and_comes_back_with_the_launcher(&test, cx).await
                }
                "an_enter_held_from_the_row_does_not_answer" => {
                    an_enter_held_from_the_row_does_not_answer(&test, cx).await
                }
                "the_summon_key_puts_a_card_away" => {
                    the_summon_key_puts_a_card_away(&test, cx).await
                }
                "a_question_asked_hidden_summons_the_launcher" => {
                    a_question_asked_hidden_summons_the_launcher(&test, cx).await
                }
                "quit_with_a_card_up_answers_it_and_runs_its_at_quit" => {
                    quit_with_a_card_up_answers_it_and_runs_its_at_quit(&test, cx).await
                }
                "question_shots" => question_shots(&test, cx).await,
                "the_tray_menu_runs_beside_the_drain_and_a_summon_closes_it" => {
                    the_tray_menu(&test, cx).await
                }
                "a_quit_ends_the_app_with_0" => {
                    restore(before);
                    test.shell.exit(0);
                    pause(cx, 10_000).await;
                    panic!("the quit did not end the app");
                }
                "a_restart_ends_the_app_with_75" => {
                    restore(before);
                    test.shell.restart();
                    pause(cx, 10_000).await;
                    panic!("the restart did not end the app");
                }
                "a_thousand_dismissals_each_run_once" => a_thousand_dismissals(&test, cx).await,
                "a_long_run_of_summons_stops_climbing" => a_long_run(&test, cx, false).await,
                "a_long_run_of_folds_stops_climbing" => a_long_run(&test, cx, true).await,
                "frames_with_and_without_effects_are_timed" => {
                    frames_with_and_without_effects_are_timed(&test, cx).await
                }
                "twenty_summons_and_hides_come_back_to_where_they_began" => {
                    twenty_summons_and_hides(&test, cx).await
                }
                "a_compact_launcher_opens_downward_from_its_top_edge" => {
                    a_compact_launcher_opens_downward(&test, cx, false).await
                }
                "a_compact_launcher_opens_downward_with_the_blur_guard_on" => {
                    a_compact_launcher_opens_downward(&test, cx, true).await
                }
                "a_compact_launcher_folds_back_when_another_program_takes_the_keyboard" => {
                    a_compact_launcher_folds_back_when_another_program_takes_the_keyboard(&test, cx)
                        .await
                }
                "twenty_folds_come_back_to_where_they_began" => {
                    twenty_folds_come_back_to_where_they_began(&test, cx).await
                }
                "a_launch_forwarded_while_a_quit_waits_is_left_for_the_next_app" => {
                    forwarded_while_a_quit_waits(&test, cx).await
                }
                "enter_on_an_answer_copies_it" => enter_on_an_answer_copies_it(&test, cx).await,
                "the_launcher_is_read_and_heard_through_ui_automation" => {
                    read_and_heard(&test, cx).await
                }
                "record_keystrokes" => record_keystrokes(&test, cx).await,
                "record_german_keystrokes" => record_german_keystrokes(&test, cx).await,
                "a_summon_keeps_the_query_unselected_when_asked" => {
                    a_summon_keeps_the_query_unselected_when_asked(&test, cx).await
                }
                "a_panic_in_a_search_answer_ends_with_76" => {
                    a_panic_in_a_search_answer_ends_with_76(&test, cx).await
                }
                "a_panic_in_the_launchers_render_ends_with_76" => {
                    a_panic_typed(&test, cx, RENDER_PANIC).await
                }
                "a_panic_in_the_fields_observer_ends_with_76" => {
                    a_panic_typed(&test, cx, OBSERVER_PANIC).await
                }
                "a_panic_in_a_drained_command_ends_with_76" => {
                    a_panic_in_a_drained_command(&test, cx).await
                }
                "typing_into_an_unfocused_field_types_once" => {
                    typing_into_an_unfocused_field_types_once(&test, cx).await
                }
                "a_resize_draws_its_first_frame_at_the_new_size" => {
                    a_resize_draws_its_first_frame_at_the_new_size(&test, cx).await
                }
                "commands_met_while_the_window_is_busy_are_applied_after_in_order" => {
                    commands_met_while_the_window_is_busy(&test, cx).await
                }
                "the_tray_menu_then_another_program_puts_the_launcher_away" => {
                    the_tray_menu_then_another_program_puts_the_launcher_away(&test, cx).await
                }
                "the_tray_menu_closes_when_the_keyboard_goes_elsewhere" => {
                    the_tray_menu_closes_when_the_keyboard_goes_elsewhere(&test, cx).await
                }
                "a_file_named_what_was_typed_goes_above_the_typed_address" => {
                    a_file_named_what_was_typed_goes_above_the_typed_address(&test, cx).await
                }
                "the_launcher_shows_and_hides_without_a_transition" => {
                    the_launcher_shows_and_hides_without_a_transition(&test, cx).await
                }
                "icons_arrive_with_their_rows" => icons_arrive_with_their_rows(&test, cx).await,
                "shots" => shots(&test, cx, "spectral").await,
                "shots_light" => shots(&test, cx, "light").await,
                "shots_oilslick" => shots(&test, cx, "oilslick").await,
                crate::steps::CHILD => crate::steps::steps_twice(&test, cx).await,
                crate::crash::CHILD => crate::crash::a_frame_that_panics_on_purpose(),
                crate::crash::CHILD_AFTER_CAUGHT => crate::crash::a_caught_panic_then_an_abort(),
                ime if crate::ime::probe(ime).is_some() => {
                    let probe = crate::ime::probe(ime).expect("the probe");
                    crate::ime::commit_enter(probe, &test, cx).await
                }
                "a_screen_narrower_than_the_launcher_holds_it_whole" => {
                    a_screen_narrower_than_the_launcher_holds_it_whole(&test, cx).await
                }
                windows_key if crate::win_key::CHILDREN.contains(&windows_key) => {
                    crate::win_key::run(windows_key, &test, cx).await
                }
                other => panic!("no child case {other}"),
            }
            restore(before);
            println!("child {case_name}: ok");
            flashrail_supervisor::self_exit(0);
        })
        .detach();
    });
}

fn hwnd(raw: isize) -> HWND {
    HWND(raw as *mut core::ffi::c_void)
}

pub(crate) fn foreground() -> isize {
    // SAFETY: takes nothing and returns a handle or null.
    unsafe { GetForegroundWindow() }.0 as isize
}

pub(crate) fn restore(window: isize) {
    if window != 0 {
        flashrail_core::summon::force_foreground(hwnd(window));
    }
}

pub(crate) async fn pause(cx: &mut AsyncApp, ms: u64) {
    cx.background_executor()
        .timer(Duration::from_millis(ms))
        .await;
}

/// The child's shell, for [`applied`]: one case runs in each child.
static SHELL: std::sync::OnceLock<Arc<NativeShell>> = std::sync::OnceLock::new();

/// The drain's last applied commands, oldest first, each with the driver's state before and after
/// it and what the driver read and did, and how long ago, one to a line (CB2 M5): printed with
/// every step that never comes, so the next "never" names its route.
pub(crate) fn applied() -> String {
    let Some(shell) = SHELL.get() else {
        return "(no shell yet)".to_string();
    };
    let lines: Vec<String> = shell
        .applied()
        .iter()
        .map(|step| format!("  {} ms ago, {step}", step.at.elapsed().as_millis()))
        .collect();
    if lines.is_empty() {
        "  (nothing applied yet)".to_string()
    } else {
        lines.join("\n")
    }
}

/// Waits up to `seconds` for `holds`, checking every 10 ms; fails naming `what`, with the drain's
/// last applied commands and the last losses of the keyboard, each with the window in front then.
pub(crate) async fn within(
    cx: &mut AsyncApp,
    seconds: u64,
    what: &str,
    mut holds: impl FnMut(&mut AsyncApp) -> bool,
) {
    let started = Instant::now();
    while !holds(cx) {
        assert!(
            started.elapsed() < Duration::from_secs(seconds),
            "never: {what}\nthe drain's last applied commands:\n{}\nthe last losses of the \
             keyboard:\n{}\nthe foreground's last changes:\n{}\n{}",
            applied(),
            blurs_said(0),
            ForeignForeground::said(),
            keyboard_said()
        );
        pause(cx, 10).await;
    }
}

/// The window in front, and the active and focused windows of the launcher's thread as Windows
/// keeps them (`GetGUIThreadInfo`), each said and marked when it is the launcher: a launcher in
/// front whose thread's active window is not the launcher is in front without the keyboard.
fn keyboard_said() -> String {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetGUIThreadInfo, GetWindowThreadProcessId, GUITHREADINFO,
    };
    let Some(raw) = SHELL.get().and_then(|shell| shell.launcher_hwnd()) else {
        return "the keyboard: (no launcher window)".to_string();
    };
    let mark = |window: isize| {
        format!(
            "{}{}",
            crate::front::window_of(hwnd(window)),
            if window == raw { " (the launcher)" } else { "" }
        )
    };
    // SAFETY: reads the thread that owns a window handle, or 0 for none.
    let thread = unsafe { GetWindowThreadProcessId(hwnd(raw), None) };
    let mut info = GUITHREADINFO {
        cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: an owned, sized out-parameter.
    let read = unsafe { GetGUIThreadInfo(thread, &mut info) };
    let thread_said = match read {
        Ok(()) => format!(
            "its thread's active window {}, focus {}",
            mark(info.hwndActive.0 as isize),
            mark(info.hwndFocus.0 as isize)
        ),
        Err(why) => format!("its thread's windows unread: {why}"),
    };
    format!(
        "the keyboard: in front {}; {thread_said}",
        mark(foreground())
    )
}

/// Waits up to 5 s for `holds`.
pub(crate) async fn until(cx: &mut AsyncApp, what: &str, holds: impl FnMut(&mut AsyncApp) -> bool) {
    within(cx, 5, what, holds).await;
}

pub(crate) fn launcher(test: &Case) -> isize {
    test.shell.launcher_hwnd().unwrap_or(0)
}

pub(crate) fn shown(test: &Case) -> bool {
    let raw = launcher(test);
    raw != 0 && flashrail_native::shell::is_visible(raw)
}

/// The field's text, its selection, and whether it has the keyboard.
pub(crate) fn field(cx: &mut AsyncApp) -> (String, std::ops::Range<usize>, bool) {
    let windows = cx.update(|cx| cx.windows());
    for window in windows {
        let read = window.update(cx, |_, window, cx| {
            current(cx).map(|view| {
                let view = view.read(cx);
                (
                    view.query(cx),
                    view.selection(cx),
                    view.field_focused(window, cx),
                )
            })
        });
        if let Ok(Some(state)) = read {
            return state;
        }
    }
    (String::new(), 0..0, false)
}

/// The rows on screen, by id, and the selected one.
fn rows(cx: &mut AsyncApp) -> (Vec<String>, usize) {
    cx.update(|cx| {
        current(cx)
            .map(|view| {
                let (rows, selected) = view.read(cx).rows();
                (rows.iter().map(|row| row.id.clone()).collect(), selected)
            })
            .unwrap_or_default()
    })
}

/// Types `text` into the window `raw`, one posted character at a time.
pub(crate) fn type_into(raw: isize, text: &str) {
    for unit in text.encode_utf16() {
        // SAFETY: posts to a window of this process.
        unsafe { PostMessageW(Some(hwnd(raw)), WM_CHAR, WPARAM(unit as usize), LPARAM(1)) }
            .expect("the character is posted");
    }
}

/// Runs `change` on the launcher's view in its window.
pub(crate) fn on_view(
    cx: &mut AsyncApp,
    change: impl Fn(
        &mut flashrail_native::ui::launcher::LauncherView,
        &mut gpui_kit::Window,
        &mut gpui_kit::Context<flashrail_native::ui::launcher::LauncherView>,
    ),
) {
    let windows = cx.update(|cx| cx.windows());
    for window in windows {
        let _ = window.update(cx, |_, window, cx| {
            if let Some(view) = current(cx) {
                view.update(cx, |view, cx| change(view, window, cx));
            }
        });
    }
}

/// Presses and lets go of the key `vk` in the window `raw`.
fn press(raw: isize, vk: u16) {
    // SAFETY: posts to a window of this process.
    unsafe {
        PostMessageW(Some(hwnd(raw)), WM_KEYDOWN, WPARAM(vk as usize), LPARAM(1))
            .expect("the key is posted");
        PostMessageW(
            Some(hwnd(raw)),
            WM_KEYUP,
            WPARAM(vk as usize),
            LPARAM(0xC000_0001u32 as i32 as isize),
        )
        .expect("the key is let go");
    }
}

/// Puts `window`, one of this process's, in front, waiting out another program that takes the
/// foreground meanwhile, and fails naming the window that kept it. Waits on GPUI's timers, so
/// this thread keeps answering its windows: one that sleeps 5 s is ghosted by Windows.
pub(crate) async fn in_front(window: isize, cx: &mut AsyncApp) {
    let mut bringing = crate::front::Bringing::holding(window, crate::front::BOUND, Duration::ZERO);
    loop {
        match bringing.step() {
            crate::front::Step::Done(Ok(_)) => return,
            crate::front::Step::Done(Err(why)) => panic!("{why}"),
            crate::front::Step::Wait(pause_for) => pause(cx, pause_for.as_millis() as u64).await,
        }
    }
}

/// Waits until the session has had no keyboard or mouse input for 1.5 s, for at most 120 s,
/// on GPUI's timers.
async fn until_still(cx: &mut AsyncApp) {
    let started = Instant::now();
    while crate::front::idle_ms() < 1_500 {
        assert!(
            started.elapsed() < Duration::from_secs(120),
            "the person kept using the keyboard or mouse for 120 s, and a summon would take it"
        );
        pause(cx, 100).await;
    }
}

/// The summon key. A summon starts from the case's own window in front, so the keyboard the
/// launcher takes is this process's and no other program's activation is still on its way; it is
/// counted only with the driver off the screen too, else the case fails naming the driver's last
/// steps. A toggle sent to a launcher that is up first brings it back in front, waiting out
/// another program that took the keyboard meanwhile (CB2 M5, L1PASSB M13), so the toggle means
/// "hide" whatever the case waited through before it; [`toggle_unfocused`] is the toggle a case
/// sends to a launcher it put behind on purpose.
pub(crate) async fn toggle(test: &Case, cx: &mut AsyncApp) {
    if shown(test) && tray_menu() == 0 {
        in_front_still(test, cx, "before a toggle that hides").await;
    }
    toggle_unfocused(test, cx).await;
}

/// The summon key, sent as the launcher is: a launcher that is up but behind another window is
/// brought forward by it rather than hidden.
pub(crate) async fn toggle_unfocused(test: &Case, cx: &mut AsyncApp) {
    toggle_pressed(test, cx, Duration::ZERO).await;
}

/// [`toggle_unfocused`] for a key pressed `ago` before the summon is asked for: the summon's
/// line counts from the key.
pub(crate) async fn toggle_pressed(test: &Case, cx: &mut AsyncApp, ago: Duration) {
    // With the tray menu up the summon is what closes it, so nothing else takes the keyboard.
    if !shown(test) {
        // The launcher takes the keyboard from whoever has it: a key the person presses while
        // it is up goes into its field. A summon waits until the session has been still a while.
        until_still(cx).await;
        if tray_menu() == 0 {
            in_front(test.other, cx).await;
        }
        use flashrail_core::launcher::lifecycle::State;
        let state = test.shell.driver_state();
        assert!(
            !matches!(state, Some(State::Shown | State::Quitting)),
            "a summon was about to be counted with the launcher off the screen and the driver \
             {state:?}\nthe drain's last applied commands:\n{}",
            applied()
        );
        test.toggled_at
            .store(test.core.launcher.went_away_count(), Ordering::SeqCst);
        test.summons.fetch_add(1, Ordering::SeqCst);
    }
    let pressed = Instant::now().checked_sub(ago).unwrap_or_else(Instant::now);
    flashrail_core::summon::toggle_main(test.core, pressed);
}

/// The query whose rows are [`WARM`]'s programs, whose icons R2 has the brain extract first.
const WARM_ICONS: &str = "warmicons";

/// Four programs of Windows' own with icons of their own, left out of the cold lists.
const WARM: [&str; 4] = ["charmap.exe", "osk.exe", "magnify.exe", "narrator.exe"];

/// The queries whose rows are eight programs of Windows' own never drawn before: `icons07` is
/// the eighth eight.
const COLD_ICONS: &str = "icons";

/// A row of the program at `path`, wearing its file icon.
fn program_row(id: &str, path: &str) -> Row {
    let title = std::path::Path::new(path)
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_string())
        .unwrap_or_default();
    let mut one = scripted_row(id, &title, "", "Application", &[]);
    one.target = path.to_string();
    one.icon = flashrail_core::launcher::marks::Icon::File {
        path: path.to_string(),
        letter: flashrail_core::launcher::marks::letter(&title),
    };
    one
}

/// Cold list `list`: eight of Windows' own programs, sorted, none of the root list's or
/// [`WARM`]'s.
fn cold_programs(list: usize) -> Vec<Row> {
    static PROGRAMS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    let programs = PROGRAMS.get_or_init(|| {
        let skipped: Vec<String> = ["notepad.exe", "cmd.exe"]
            .iter()
            .chain(WARM.iter())
            .map(|exe| format!("\\{exe}"))
            .collect();
        let mut found: Vec<String> = std::fs::read_dir(system_program(""))
            .map(|entries| {
                entries
                    .flatten()
                    .map(|entry| entry.path().to_string_lossy().to_string())
                    .filter(|path| path.to_ascii_lowercase().ends_with(".exe"))
                    .filter(|path| {
                        let lower = path.to_ascii_lowercase();
                        !skipped.iter().any(|skip| lower.ends_with(skip.as_str()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        found.sort();
        found
    });
    programs
        .iter()
        .skip(list * 8)
        .take(8)
        .enumerate()
        .map(|(at, path)| program_row(&format!("app:cold-{list}-{at}"), path))
        .collect()
}

/// How the row icons of this summon have arrived so far.
fn icon_tally(cx: &mut AsyncApp) -> flashrail_native::ui::launcher::IconTally {
    let windows = cx.update(|cx| cx.windows());
    for window in windows {
        let read = window.update(cx, |_, _, cx| {
            current(cx).map(|view| view.read(cx).icon_tally())
        });
        if let Ok(Some(tally)) = read {
            return tally;
        }
    }
    Default::default()
}

/// Whether every file icon of the rows on screen has been answered and drawn as it came, none
/// still waiting for the frame that draws it.
fn icons_settled(cx: &mut AsyncApp) -> bool {
    use flashrail_native::ui::icons::Held;
    let windows = cx.update(|cx| cx.windows());
    for window in windows {
        let read = window.update(cx, |_, _, cx| {
            current(cx).map(|view| {
                let view = view.read(cx);
                let answered = view.rows().0.iter().all(|row| match &row.icon {
                    flashrail_core::launcher::marks::Icon::File { path, .. } => {
                        !matches!(view.icons().held(path), Held::Unknown | Held::Asking)
                    }
                    _ => true,
                });
                answered && view.icons_waiting() == 0
            })
        });
        if let Ok(Some(settled)) = read {
            return settled;
        }
    }
    false
}

/// The most a cold list's last icon may come after its rows' first frame, in 19 of 20 summons,
/// in this debug build: V5's figure with headroom. The release pair is held to 100 ms (G3).
const COLD_ICONS_MOST_MS: u64 = 250;

/// The row icons arrive with their rows (SECTION-FEEL D5, D10): a summon whose rows' icons the
/// brain already holds draws every one in the frame that first draws its row, and twenty
/// summons over lists of Windows' own programs never drawn before have every icon on screen
/// within [`COLD_ICONS_MOST_MS`] of the frame that first drew its row in nineteen of them (p95
/// of 20).
async fn icons_arrive_with_their_rows(test: &Case, cx: &mut AsyncApp) {
    until(cx, "the window is made", |_| launcher(test) != 0).await;
    let core = test.core;
    // The root list's programs and WARM's, extracted as an earlier summon would have, off this
    // thread.
    std::thread::spawn(move || {
        for exe in ["notepad.exe", "cmd.exe"].into_iter().chain(WARM) {
            let path = system_program(exe);
            assert!(core.icons.data_uri(&path).is_some(), "no icon for {path}");
        }
    })
    .join()
    .expect("the warm icons were extracted");
    toggle(test, cx).await;
    summoned(test, cx, 0).await;
    type_into(launcher(test), WARM_ICONS);
    until(cx, "the warm list is on screen", |cx| {
        rows(cx).0.first().map(String::as_str) == Some("app:warm-0")
    })
    .await;
    within(cx, 10, "the warm list's icons are drawn", |cx| {
        icon_tally(cx).of >= WARM.len() && icons_settled(cx)
    })
    .await;
    let warm = icon_tally(cx);
    assert_eq!(
        (warm.with, warm.late),
        (warm.of, 0),
        "icons the brain held were not drawn with their rows: {warm:?}"
    );
    toggle(test, cx).await;
    put_away(test, cx, "the launcher hides after the warm list").await;
    let mut summons = Vec::new();
    for list in 0..20 {
        toggle(test, cx).await;
        summoned(test, cx, list + 1).await;
        type_into(launcher(test), &format!("{COLD_ICONS}{list:02}"));
        let first = format!("app:cold-{list}-0");
        until(cx, "the cold list is on screen", |cx| {
            rows(cx).0.first() == Some(&first)
        })
        .await;
        within(
            cx,
            10,
            "the cold list's icons are answered and drawn",
            icons_settled,
        )
        .await;
        summons.push(icon_tally(cx));
        toggle(test, cx).await;
        put_away(test, cx, "the launcher hides after a cold list").await;
    }
    let mut lasts: Vec<u64> = summons.iter().map(|tally| tally.last_ms).collect();
    lasts.sort_unstable();
    // Said whether it passes or not: V5 records it against the bound.
    println!(
        "real_window: R2's cold lists, last icon after the rows' first frame, sorted: {lasts:?} ms"
    );
    assert!(
        lasts[18] <= COLD_ICONS_MOST_MS,
        "the cold lists' icons were not all on screen within {COLD_ICONS_MOST_MS} ms of their \
         rows' first frame in 19 of 20 summons ({} ms): {summons:?}",
        lasts[18]
    );
}

/// Summoned: shown, in front, the field focused with its text selected, the paint reported.
/// Each step that can fail says which: the summon not reported, the keyboard not taken, or a
/// dismissal (the loss of the keyboard) right after it.
pub(crate) async fn summoned(test: &Case, cx: &mut AsyncApp, painted_before: usize) {
    let summons = test.summons.load(Ordering::SeqCst);
    until(cx, "the summon is reported shown", |_| {
        test.brain.shown.load(Ordering::SeqCst) >= summons
    })
    .await;
    let took = *test
        .brain
        .took_focus
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    assert_eq!(took, Some(true), "the summon did not take the keyboard");
    assert_eq!(
        test.core.launcher.went_away_count(),
        test.toggled_at.load(Ordering::SeqCst),
        "the launcher was put away right after its summon (the keyboard went elsewhere)\nthe \
         last losses of the keyboard:\n{}",
        blurs_said(0)
    );
    until(cx, "the launcher is shown", |_| shown(test)).await;
    within_its_screen(launcher(test));
    until(cx, "the launcher is in front", |_| {
        foreground() == launcher(test)
    })
    .await;
    until(cx, "the paint is reported", |_| {
        test.brain.painted.load(Ordering::SeqCst) > painted_before
    })
    .await;
    let (query, selection, focused) = field(cx);
    assert!(focused, "the field does not have the keyboard");
    assert_eq!(
        selection,
        0..query.len(),
        "the query {query:?} is not selected (input from the keyboard or mouse reached this \
         session during the case: {}; the case itself only posts messages, which are not input)",
        last_input() != test.input_at
    );
}

use crate::front::last_input;

/// The launcher's visible frame lies inside the work area of the screen it is on, at whatever
/// scale that screen has.
fn within_its_screen(raw: isize) {
    let frame = flashrail_core::launcher::place::frame(raw).expect("the launcher's rectangles");
    let area =
        flashrail_core::placement::own_area(raw).expect("the work area of the launcher's screen");
    let seen = frame.visible;
    assert!(
        seen.left >= area.left
            && seen.top >= area.top
            && seen.right <= area.right
            && seen.bottom <= area.bottom,
        "the launcher's visible frame {seen:?} is not inside the work area {area:?} of its screen \
         (at {} DPI)",
        flashrail_core::launcher::place::window_dpi(raw)
    );
}

/// Put away: hidden, and the field has let go of the keyboard, so its caret
/// does not blink while nobody sees it.
pub(crate) async fn put_away(test: &Case, cx: &mut AsyncApp, what: &str) {
    until(cx, what, |_| !shown(test)).await;
    until(cx, "the field lets go of the keyboard", |cx| !field(cx).2).await;
}

/// The window's client size, in physical pixels.
fn client_size(raw: isize) -> (i32, i32) {
    let mut rect = windows::Win32::Foundation::RECT::default();
    // SAFETY: a local the call only writes into.
    unsafe { windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd(raw), &mut rect) }
        .expect("the client rectangle");
    (rect.right - rect.left, rect.bottom - rect.top)
}

/// The launcher placed on a work area cut from its own screen to 600 pixels wide, narrower than
/// it is: it lands whole inside that area at the area's width, GPUI draws it at that width, and
/// the next summon on the real screen gives it its full width back.
async fn a_screen_narrower_than_the_launcher_holds_it_whole(test: &Case, cx: &mut AsyncApp) {
    use flashrail_core::launcher::place;
    until(cx, "the window is made", |_| launcher(test) != 0).await;
    let raw = launcher(test);
    let screen = flashrail_core::placement::own_area(raw).expect("the launcher's work area");
    let narrow = flashrail_core::placement::Area {
        left: screen.left,
        top: screen.top,
        right: screen.left + 600,
        bottom: screen.bottom,
    };
    let (size, _) = test.brain.appearance();
    let window = cx
        .update(|cx| cx.windows())
        .into_iter()
        .find(|window| {
            window
                .update(cx, |_, _, cx| current(cx).is_some())
                .unwrap_or(false)
        })
        .expect("the launcher's GPUI window");
    let mut scale = || window.update(cx, |_, window, _| window.scale_factor()).ok();
    let placed = place::place(raw, narrow, size, None, &mut scale);
    let dpi = place::window_dpi(raw);
    assert!(placed.is_ok(), "placing on a 600-wide area: {placed:?}");
    let frame = place::frame(raw).expect("the launcher's rectangles");
    let seen = frame.visible;
    println!(
        "narrow: on a 600-wide area at {dpi} DPI the launcher's visible frame is {seen:?}, its \
         client {:?}",
        frame.client
    );
    assert!(
        seen.left >= narrow.left
            && seen.top >= narrow.top
            && seen.right <= narrow.right
            && seen.bottom <= narrow.bottom,
        "the launcher's visible frame {seen:?} is not inside the 600-wide area {narrow:?} (at {dpi} \
         DPI)"
    );
    let border = frame.visible.width() - frame.client.0;
    assert_eq!(
        frame.client.0,
        600 - border,
        "the launcher is not drawn at the narrow area's width"
    );
    pause(cx, 300).await;
    let drawn = window
        .update(cx, |_, window, _| {
            f32::from(window.viewport_size().width) * window.scale_factor()
        })
        .expect("the window's size");
    assert!(
        (drawn - frame.client.0 as f32).abs() <= 1.0,
        "GPUI draws the launcher {drawn} wide, not at its {} client",
        frame.client.0
    );
    toggle(test, cx).await;
    summoned(test, cx, 0).await;
    assert_eq!(
        client_size(raw).0,
        place::physical(size, place::window_dpi(raw)).0,
        "the summon on the real screen did not give the launcher its full width back"
    );
}

/// Summon, type, dismiss, and summon again: the text is kept and selected.
async fn summon_type_dismiss(test: &Case, cx: &mut AsyncApp) {
    until(cx, "the window is made", |_| launcher(test) != 0).await;
    let (size, _) = test.brain.appearance();
    let dpi = flashrail_core::launcher::place::window_dpi(launcher(test));
    assert_eq!(
        client_size(launcher(test)),
        flashrail_core::launcher::place::physical(size, dpi),
        "the window was made at another size than the launcher's"
    );
    toggle(test, cx).await;
    summoned(test, cx, 0).await;
    type_into(launcher(test), "fire");
    until(cx, "the text reaches the field", |cx| field(cx).0 == "fire").await;
    toggle(test, cx).await;
    put_away(test, cx, "the launcher hides on a second press").await;
    assert_eq!(test.core.launcher.went_away_count(), 1);
    // The tray's mark is asked to follow the taskbar's size as the launcher goes away.
    let follows = || {
        test.platform
            .calls()
            .iter()
            .filter(|call| matches!(call, flashrail_core::platform::PlatformCall::FollowTaskbar))
            .count()
    };
    assert_eq!(
        follows(),
        1,
        "a hide did not ask the tray to follow the taskbar once"
    );
    toggle(test, cx).await;
    summoned(test, cx, 1).await;
    assert_eq!(field(cx).0, "fire", "a summon cleared the query");
    drop(flashrail_core::summon::dismiss(test.core, Dismiss::Restore));
    put_away(test, cx, "the brain's dismissal hides it").await;
    assert_eq!(
        test.core.launcher.went_away_count(),
        2,
        "the brain's dismissal was not counted once"
    );
    assert_eq!(
        follows(),
        2,
        "the brain's dismissal did not ask the tray to follow the taskbar"
    );
}

/// Two presses sent before the drain started show the launcher, then put it away, once each.
async fn toggles_sent_before_the_drain(test: &Case, cx: &mut AsyncApp) {
    until(cx, "both presses are applied", |_| {
        test.core.launcher.went_away_count() == 1
    })
    .await;
    assert!(!shown(test));
    assert_eq!(
        test.brain.shown.load(Ordering::SeqCst),
        1,
        "shown more than once"
    );
    pause(cx, 200).await;
    assert_eq!(
        test.core.launcher.went_away_count(),
        1,
        "a press was applied twice"
    );
    assert_eq!(
        foreground(),
        test.before,
        "the second press did not give the keyboard back to the window it came from"
    );
}

/// A close request hides the launcher and keeps its window; a summon brings it back typeable.
async fn a_close_puts_it_away(test: &Case, cx: &mut AsyncApp) {
    toggle(test, cx).await;
    summoned(test, cx, 0).await;
    let first = launcher(test);
    // SAFETY: posts to a window of this process.
    unsafe { PostMessageW(Some(hwnd(first)), WM_CLOSE, WPARAM(0), LPARAM(0)) }.expect("posted");
    until(cx, "the close hides it", |_| !shown(test)).await;
    // SAFETY: a read of a handle.
    assert!(
        unsafe { IsWindow(Some(hwnd(first))) }.as_bool(),
        "the close destroyed the window"
    );
    toggle(test, cx).await;
    summoned(test, cx, 1).await;
    assert_eq!(launcher(test), first);
    type_into(first, "x");
    until(cx, "the text reaches the field", |cx| field(cx).0 == "x").await;
}

/// A window something else destroyed is made again by the next summon, which shows it typeable.
async fn a_destroyed_window_is_made_again(test: &Case, cx: &mut AsyncApp) {
    toggle(test, cx).await;
    summoned(test, cx, 0).await;
    let first = launcher(test);
    test.core.shell.run_on_main(Box::new(move || {
        // SAFETY: destroys a window of this process on its own thread.
        unsafe { DestroyWindow(hwnd(first)) }.expect("the window is destroyed");
    }));
    until(cx, "the shell lets go of the window", |_| {
        launcher(test) == 0
    })
    .await;
    toggle(test, cx).await;
    until(cx, "a new window is made", |_| {
        let now = launcher(test);
        now != 0 && now != first
    })
    .await;
    summoned(test, cx, 1).await;
    type_into(launcher(test), "y");
    until(cx, "the text reaches the new field", |cx| {
        field(cx).0 == "y"
    })
    .await;
}

/// A window GPUI itself removed, which GPUI forgets before Windows destroys
/// it, is let go by the next command rather than waited on, and the summon
/// that command carries makes a new one and shows it typeable.
async fn a_window_gpui_removed_is_made_again(test: &Case, cx: &mut AsyncApp) {
    toggle(test, cx).await;
    summoned(test, cx, 0).await;
    let first = launcher(test);
    let windows = cx.update(|cx| cx.windows());
    for window in windows {
        let _ = window.update(cx, |_, window, _| window.remove_window());
    }
    toggle(test, cx).await;
    until(cx, "a new window is made", |_| {
        let now = launcher(test);
        now != 0 && now != first
    })
    .await;
    summoned(test, cx, 1).await;
    type_into(launcher(test), "z");
    until(cx, "the text reaches the new field", |cx| {
        field(cx).0 == "z"
    })
    .await;
}

/// A plain top-level window of this process, shown, to take the foreground from the launcher.
fn other_window() -> isize {
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, RegisterClassW, ShowWindow, SW_SHOW, WINDOW_EX_STYLE,
        WNDCLASSW, WS_OVERLAPPEDWINDOW,
    };
    unsafe extern "system" fn procedure(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> windows::Win32::Foundation::LRESULT {
        // SAFETY: the arguments Windows handed in, unchanged.
        unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
    }
    // SAFETY: plain Win32 calls with values owned by this frame.
    unsafe {
        let instance = GetModuleHandleW(None).expect("the module");
        let class = w!("FlashrailRealWindowOther");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(procedure),
            hInstance: instance.into(),
            lpszClassName: class,
            ..Default::default()
        });
        let window = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            w!("Flashrail real-window: another window"),
            WS_OVERLAPPEDWINDOW,
            40,
            40,
            320,
            200,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .expect("another window");
        let _ = ShowWindow(window, SW_SHOW);
        window.0 as isize
    }
}

/// Clicking away hides the launcher once, and leaves the keyboard where it went.
async fn clicking_away_dismisses_once(test: &Case, cx: &mut AsyncApp) {
    // Another program's window, as the person clicks away to: one of Flashrail's own taking the
    // keyboard is no dismissal (D246 c).
    let foreign = Foreign::start(cx).await;
    toggle(test, cx).await;
    summoned(test, cx, 0).await;
    let other = foreign.window;
    flashrail_core::summon::force_foreground(hwnd(other));
    until(cx, "losing the keyboard hides it", |_| !shown(test)).await;
    pause(cx, 200).await;
    assert_eq!(
        test.core.launcher.went_away_count(),
        1,
        "one dismissal ran twice"
    );
    assert_eq!(
        foreground(),
        other,
        "the keyboard was taken back from where it went"
    );
    drop(foreign);
}

/// A program that takes the keyboard by itself, with no press and no key of the person's, leaves
/// the launcher up and in front with what was typed, and typing goes on in it; with the setting
/// off the same loss puts it away.
async fn a_program_taking_the_keyboard_leaves_the_launcher_up(test: &Case, cx: &mut AsyncApp) {
    let foreign = Foreign::start(cx).await;
    test.core.stay_open.set(true);
    toggle(test, cx).await;
    summoned(test, cx, 0).await;
    type_into(launcher(test), "fi");
    until(cx, "the text is in the field", |cx| field(cx).0 == "fi").await;

    let lost = test.core.launcher.stamp();
    flashrail_core::summon::force_foreground(hwnd(foreign.window));
    assert_eq!(foreground(), foreign.window, "the keyboard was not taken");
    until(cx, "the launcher takes the keyboard back", |_| {
        launcher_has_the_keyboard(test)
    })
    .await;
    pause(cx, 200).await;
    assert!(shown(test), "the launcher was put away");
    assert_eq!(
        test.core.launcher.stamp(),
        lost,
        "a dismissal was counted for a launcher that stayed"
    );
    let (text, selected, focused) = field(cx);
    assert_eq!(
        (text.as_str(), selected, focused),
        ("fi", 2..2, true),
        "the field is not as it was: a letter now would not follow the text"
    );
    type_into(launcher(test), "r");
    until(cx, "typing goes on", |cx| field(cx).0 == "fir").await;

    test.core.stay_open.set(false);
    flashrail_core::summon::force_foreground(hwnd(foreign.window));
    until(cx, "with the setting off it is put away", |_| !shown(test)).await;
    assert_eq!(foreground(), foreign.window);
    drop(foreign);
}

/// A summon sent as another program's window appears takes the keyboard: a form held until the
/// summon is sent shows itself, and so takes the foreground, while the launcher is being shown
/// and put in front, and the launcher still ends in front as the active window of its own thread,
/// its field focused and its paint reported. The race of `clicking_away_dismisses_once`'s
/// failure of 2026-11-25 (DIAG-NATIVE-REAL-CB4B failure 3), made certain.
async fn a_summon_as_another_programs_window_appears(test: &Case, cx: &mut AsyncApp) {
    let foreign = Foreign::held(cx).await;
    // As `toggle_unfocused` sends a summon, with the form let go just before it.
    until_still(cx).await;
    in_front(test.other, cx).await;
    test.toggled_at
        .store(test.core.launcher.went_away_count(), Ordering::SeqCst);
    test.summons.fetch_add(1, Ordering::SeqCst);
    foreign.show();
    flashrail_core::summon::toggle_main(test.core, Instant::now());
    summoned(test, cx, 0).await;
    assert!(
        launcher_has_the_keyboard(test),
        "the launcher is not the active window of its thread: {}",
        keyboard_said()
    );
    toggle(test, cx).await;
    put_away(test, cx, "hidden").await;
    drop(foreign);
}

/// **A loss of the keyboard no message tells of still puts the launcher away** (2026-12-16). A
/// launcher up without being the active window of its thread hears no `WM_ACTIVATE` as another
/// program takes the keyboard. With its activation messages kept from it ([`Deaf`]), another
/// program's window in front puts it away within a second, the keyboard left where it went and
/// the file index back to reading changes in batches; with a program's taking-back on, it takes
/// the keyboard back instead.
async fn a_keyboard_lost_without_a_message(test: &Case, cx: &mut AsyncApp) {
    let foreign = Foreign::start(cx).await;
    toggle(test, cx).await;
    summoned(test, cx, 0).await;
    assert!(
        test.core.file_index.is_shown(),
        "the summon left the file index waiting"
    );
    let deaf = Deaf::install(launcher(test));
    flashrail_core::summon::force_foreground(hwnd(foreign.window));
    assert_eq!(
        foreground(),
        foreign.window,
        "the other program's window did not take the keyboard"
    );
    within(
        cx,
        1,
        "the launcher goes away with no activation message",
        |_| !shown(test),
    )
    .await;
    assert!(
        deaf.kept_back() > 0,
        "no activation message was kept from the launcher, so the case proves nothing"
    );
    drop(deaf);
    assert_eq!(
        foreground(),
        foreign.window,
        "the keyboard was taken back from where it went"
    );
    assert_eq!(
        test.core.launcher.went_away_count(),
        test.toggled_at.load(Ordering::SeqCst) + 1,
        "the loss was not counted as one dismissal"
    );
    assert!(
        !test.core.file_index.is_shown(),
        "the file index still reads every change"
    );

    test.core.stay_open.set(true);
    let painted = test.brain.painted.load(Ordering::SeqCst);
    toggle(test, cx).await;
    summoned(test, cx, painted).await;
    let deaf = Deaf::install(launcher(test));
    flashrail_core::summon::force_foreground(hwnd(foreign.window));
    within(
        cx,
        1,
        "the launcher takes the keyboard back with no activation message",
        |_| launcher_has_the_keyboard(test),
    )
    .await;
    assert!(deaf.kept_back() > 0, "no activation message was kept back");
    drop(deaf);
    assert!(shown(test), "the launcher was put away");
    test.core.stay_open.set(false);
    toggle(test, cx).await;
    put_away(test, cx, "hidden").await;
    drop(foreign);
}

/// What [`Deaf`] kept back.
static KEPT_BACK: AtomicUsize = AtomicUsize::new(0);

/// Tells [`Deaf`]'s subclass apart from the launcher's own.
const DEAF_ID: usize = 0xDEAF;

/// Keeps `WM_ACTIVATE` and `WM_ACTIVATEAPP` from everything under it on the launcher's window, its
/// own subclass and GPUI included, for as long as it lives: a subclass set later runs first. The
/// launcher then learns of a loss of the keyboard only as one up without being the active window
/// of its thread does.
struct Deaf(isize);

unsafe extern "system" fn deaf(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::UI::WindowsAndMessaging::{WM_ACTIVATE, WM_ACTIVATEAPP};
    if matches!(message, WM_ACTIVATE | WM_ACTIVATEAPP) {
        KEPT_BACK.fetch_add(1, Ordering::SeqCst);
        return windows::Win32::Foundation::LRESULT(0);
    }
    // SAFETY: the arguments Windows handed in, unchanged.
    unsafe { windows::Win32::UI::Shell::DefSubclassProc(window, message, wparam, lparam) }
}

impl Deaf {
    /// Set on the launcher `raw`, on the thread that owns it.
    fn install(raw: isize) -> Deaf {
        KEPT_BACK.store(0, Ordering::SeqCst);
        // SAFETY: a window of this thread, and a procedure of this executable; removed on drop.
        let set = unsafe {
            windows::Win32::UI::Shell::SetWindowSubclass(hwnd(raw), Some(deaf), DEAF_ID, 0)
        };
        assert!(
            set.as_bool(),
            "the launcher's activation messages could not be kept back"
        );
        Deaf(raw)
    }

    fn kept_back(&self) -> usize {
        KEPT_BACK.load(Ordering::SeqCst)
    }
}

impl Drop for Deaf {
    fn drop(&mut self) {
        // SAFETY: removes the subclass `install` set on the same window.
        let _ = unsafe {
            windows::Win32::UI::Shell::RemoveWindowSubclass(hwnd(self.0), Some(deaf), DEAF_ID)
        };
    }
}

/// Whether the launcher is in front and the active window of its own thread.
fn launcher_has_the_keyboard(test: &Case) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetGUIThreadInfo, GetWindowThreadProcessId, GUITHREADINFO,
    };
    let raw = launcher(test);
    let mut info = GUITHREADINFO {
        cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: reads the thread that owns a window handle, and that thread's windows into an
    // owned, sized out-parameter.
    let read = unsafe { GetGUIThreadInfo(GetWindowThreadProcessId(hwnd(raw), None), &mut info) };
    raw != 0 && foreground() == raw && read.is_ok() && info.hwndActive.0 as isize == raw
}

/// A question's answer as the case hears it, once it comes.
struct Answered {
    heard: std::sync::mpsc::Receiver<flashrail_core::questions::Answer>,
    kept: std::cell::Cell<Option<flashrail_core::questions::Answer>>,
}

impl Answered {
    /// The answer, once it has come.
    fn heard(&self) -> Option<flashrail_core::questions::Answer> {
        if self.kept.get().is_none() {
            self.kept.set(self.heard.try_recv().ok());
        }
        self.kept.get()
    }
}

/// A question asked of the case's core, its answer awaited on the core's runtime: the ask is kept
/// by that task, so it is not withdrawn by being dropped.
fn ask(
    test: &Case,
    question: flashrail_core::questions::Question,
    at_quit: Option<flashrail_core::questions::AtQuit>,
) -> (u64, Answered) {
    let asked = test.core.questions.ask(test.core, question, at_quit);
    let id = asked.id;
    let (send, heard) = std::sync::mpsc::channel();
    drop(test.core.run(async move {
        let _ = send.send(asked.await);
    }));
    (
        id,
        Answered {
            heard,
            kept: std::cell::Cell::new(None),
        },
    )
}

/// A question as the cases ask it: destructive, Cancel focused.
fn case_question(title: &str) -> flashrail_core::questions::Question {
    flashrail_core::questions::Question {
        destructive: true,
        ..flashrail_core::questions::Question::new(
            flashrail_core::questions::Asker::Flashrail("case"),
            title,
            "Nothing happens whatever is pressed.",
            "Do It",
        )
    }
}

/// The card the launcher's view draws: its question and its focused button.
fn card(cx: &mut AsyncApp) -> Option<(u64, flashrail_core::launcher::question::Button)> {
    cx.update(|cx| current(cx).and_then(|view| view.read(cx).card()))
}

/// The launcher up and in front, the active window of its thread, drawing question `id` with
/// Cancel focused and holding the keyboard (judged by the thread's active window, not by the
/// foreground alone, Plan_Traps 2157).
async fn card_up(test: &Case, cx: &mut AsyncApp, id: u64, what: &str) {
    use flashrail_core::launcher::question::Button;
    within(cx, 10, what, |cx| {
        shown(test) && launcher_has_the_keyboard(test) && card(cx) == Some((id, Button::Cancel))
    })
    .await;
    assert!(!field(cx).2, "the field kept the keyboard under a card");
}

/// A question hides and comes back with the launcher: another program taking the keyboard puts
/// the launcher away and the question stays; the next summon draws it again, Cancel focused, and
/// an Enter after the settle answers Cancel (D252 a "Stays, comes back").
async fn a_question_hides_and_comes_back_with_the_launcher(test: &Case, cx: &mut AsyncApp) {
    use flashrail_core::questions::Answer;
    let foreign = Foreign::start(cx).await;
    toggle(test, cx).await;
    summoned(test, cx, 0).await;
    let (id, answer) = ask(test, case_question("Flashrail real-window: a card"), None);
    card_up(test, cx, id, "the card is drawn over the launcher").await;
    flashrail_core::summon::force_foreground(hwnd(foreign.window));
    until(cx, "losing the keyboard hides the launcher", |_| {
        !shown(test)
    })
    .await;
    pause(cx, 300).await;
    assert_eq!(
        test.core.questions.front().map(|front| front.id),
        Some(id),
        "the question went with the launcher"
    );
    assert!(answer.heard().is_none(), "the hide answered the question");
    toggle(test, cx).await;
    card_up(test, cx, id, "the summon draws the card again").await;
    pause(cx, 600).await;
    press(launcher(test), VK_RETURN.0);
    within(cx, 5, "Enter after the settle answers", |_| {
        answer.heard().is_some()
    })
    .await;
    assert_eq!(
        answer.heard(),
        Some(Answer::Cancelled),
        "Enter on a fresh card pressed something else"
    );
    assert!(shown(test), "Cancel put the launcher away");
    toggle(test, cx).await;
    put_away(test, cx, "hidden").await;
    drop(foreign);
}

/// An Enter held down as the card appears, its repeats arriving thirty times a second, answers
/// nothing; let go and pressed again after the settle, it presses the focused Cancel.
async fn an_enter_held_from_the_row_does_not_answer(test: &Case, cx: &mut AsyncApp) {
    use flashrail_core::questions::Answer;
    toggle(test, cx).await;
    summoned(test, cx, 0).await;
    let raw = launcher(test);
    let down = |repeat: bool| {
        // Bit 30 of a key's message says the key was already down: a repeat.
        let lparam = if repeat { 0x4000_0001 } else { 1 };
        // SAFETY: posts to a window of this process.
        unsafe {
            PostMessageW(
                Some(hwnd(raw)),
                WM_KEYDOWN,
                WPARAM(VK_RETURN.0 as usize),
                LPARAM(lparam),
            )
        }
        .expect("the key is posted");
    };
    down(false);
    let (id, answer) = ask(
        test,
        case_question("Flashrail real-window: a held Enter"),
        None,
    );
    for _ in 0..36 {
        pause(cx, 33).await;
        down(true);
    }
    assert!(
        card(cx).is_some_and(|(drawn, _)| drawn == id),
        "the card was not drawn"
    );
    assert!(answer.heard().is_none(), "a held Enter answered the card");
    // SAFETY: posts to a window of this process.
    unsafe {
        PostMessageW(
            Some(hwnd(raw)),
            WM_KEYUP,
            WPARAM(VK_RETURN.0 as usize),
            LPARAM(0xC000_0001u32 as i32 as isize),
        )
    }
    .expect("the key is let go");
    pause(cx, 600).await;
    assert!(
        answer.heard().is_none(),
        "letting go of Enter answered the card"
    );
    press(raw, VK_RETURN.0);
    within(cx, 5, "Enter pressed again answers", |_| {
        answer.heard().is_some()
    })
    .await;
    assert_eq!(answer.heard(), Some(Answer::Cancelled));
    toggle(test, cx).await;
    put_away(test, cx, "hidden").await;
}

/// The summon key with a card up puts the launcher away like any other time; the question stays.
async fn the_summon_key_puts_a_card_away(test: &Case, cx: &mut AsyncApp) {
    toggle(test, cx).await;
    summoned(test, cx, 0).await;
    let (id, answer) = ask(
        test,
        case_question("Flashrail real-window: the summon key"),
        None,
    );
    card_up(test, cx, id, "the card is drawn").await;
    in_front_still(test, cx, "before the summon key").await;
    flashrail_core::summon::toggle_main(test.core, Instant::now());
    put_away(test, cx, "the summon key puts the launcher away").await;
    pause(cx, 300).await;
    assert_eq!(test.core.questions.front().map(|front| front.id), Some(id));
    assert!(answer.heard().is_none(), "the summon key answered the card");
    test.core.questions.withdraw(test.core, id);
}

/// A question asked while the launcher is hidden summons it, with the card in front and the
/// keyboard; Escape cancels it and the launcher stays.
async fn a_question_asked_hidden_summons_the_launcher(test: &Case, cx: &mut AsyncApp) {
    use flashrail_core::questions::Answer;
    until(cx, "the window is made", |_| launcher(test) != 0).await;
    until_still(cx).await;
    in_front(test.other, cx).await;
    assert!(!shown(test), "the launcher was up before the question");
    let (id, answer) = ask(
        test,
        case_question("Flashrail real-window: asked hidden"),
        None,
    );
    card_up(
        test,
        cx,
        id,
        "the question summons the launcher with its card",
    )
    .await;
    press(launcher(test), VK_ESCAPE.0);
    within(cx, 5, "Escape answers", |_| answer.heard().is_some()).await;
    assert_eq!(answer.heard(), Some(Answer::Cancelled));
    pause(cx, 200).await;
    assert!(shown(test), "Escape on a card put the launcher away");
    toggle(test, cx).await;
    put_away(test, cx, "hidden").await;
}

/// The marker the quit case's question owes at the quit, in its data folder.
const AT_QUIT_MARKER: &str = "at-quit.txt";
/// When the quit case asked to quit, in milliseconds since the epoch, in its data folder.
const QUIT_ASKED: &str = "quit-asked.txt";

/// A quit with a card up answers it Quit and runs what it owes, once, inside the quit's bound.
async fn quit_with_a_card_up_answers_it_and_runs_its_at_quit(test: &Case, cx: &mut AsyncApp) {
    toggle(test, cx).await;
    summoned(test, cx, 0).await;
    let marker = test.core.paths.data_dir().join(AT_QUIT_MARKER);
    let (id, _answer) = ask(
        test,
        case_question("Flashrail real-window: a card at the quit"),
        Some(flashrail_core::questions::at_quit(move || {
            use std::io::Write;
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&marker)
                .expect("the marker opens");
            let _ = writeln!(file, "reverted");
        })),
    );
    card_up(test, cx, id, "the card is drawn").await;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("after the epoch")
        .as_millis();
    std::fs::write(test.core.paths.data_dir().join(QUIT_ASKED), now.to_string())
        .expect("the quit's moment is written");
    restore(test.before);
    test.shell.exit(0);
    pause(cx, 10_000).await;
    panic!("the quit did not end the app");
}

/// Every state of the question card drawn over real rows, each held to its card being up with
/// Cancel focused (or Confirm, where it says); with `FLASHRAIL_SHOTS_DIR` set, a picture of each,
/// named `card-<n>-<state>`, for the polish pass.
async fn question_shots(test: &Case, cx: &mut AsyncApp) {
    use flashrail_core::launcher::question::Button;
    use flashrail_core::questions::{Asker, Question};
    let _watch = ForeignForeground::watch();
    let dir = std::env::var_os("FLASHRAIL_SHOTS_DIR").map(PathBuf::from);
    let take = |test: &Case, name: &str| {
        if let Some(dir) = &dir {
            let rect = crate::shot::window_rect(launcher(test));
            crate::shot::take(rect, &dir.join(format!("card-{name}.bmp")));
        }
    };
    toggle(test, cx).await;
    summoned(test, cx, 0).await;
    on_view(cx, |view, window, cx| view.set_query("fire", window, cx));
    until(cx, "the rows are drawn", |cx| rows(cx).0.len() == 4).await;
    let states: Vec<(&str, Question, bool)> = vec![
        (
            "1-quit-all",
            Question {
                destructive: true,
                ..Question::new(
                    Asker::Flashrail("quit-all"),
                    "Quit All Applications",
                    "Ask 7 programs to close? Any with unsaved work will ask you first.",
                    "Close Them",
                )
            },
            false,
        ),
        (
            "2-quit-all-confirm-focused",
            Question {
                destructive: true,
                ..Question::new(
                    Asker::Flashrail("quit-all"),
                    "Quit All Applications",
                    "Ask 7 programs to close? Any with unsaved work will ask you first.",
                    "Close Them",
                )
            },
            true,
        ),
        (
            "3-display-countdown",
            Question {
                deadline: Some(Instant::now() + Duration::from_secs(15)),
                cancel: "Revert".into(),
                ..Question::new(
                    Asker::Flashrail("display-mode"),
                    "Keep these display settings?",
                    "2560 x 1440, 144 Hz",
                    "Keep",
                )
            },
            false,
        ),
        (
            "4-display-keep-focused",
            Question {
                deadline: Some(Instant::now() + Duration::from_secs(15)),
                cancel: "Revert".into(),
                ..Question::new(
                    Asker::Flashrail("display-mode"),
                    "Keep these display settings?",
                    "2560 x 1440, 144 Hz",
                    "Keep",
                )
            },
            true,
        ),
        (
            "6-extension-plain",
            Question::new(
                Asker::Extension {
                    session: "shots".into(),
                },
                "Close these tabs?",
                "3 tabs in this window will close.",
                "Close Tabs",
            ),
            false,
        ),
        (
            "7-power-shut-down",
            Question {
                destructive: true,
                lapses: true,
                ..Question::new(
                    Asker::Flashrail("power"),
                    "Shut Down?",
                    "Unsaved work in open programs may be lost.",
                    "Shut Down",
                )
            },
            false,
        ),
        (
            "8-empty-recycle-bin",
            Question {
                destructive: true,
                lapses: true,
                ..Question::new(
                    Asker::Flashrail("power"),
                    "Empty Recycle Bin?",
                    "Permanently delete 3.7 GB in 412 items. This cannot be undone.",
                    "Empty",
                )
            },
            false,
        ),
    ];
    for (name, question, confirm_focused) in states {
        let (id, _answer) = ask(test, question, None);
        card_up(test, cx, id, &format!("the {name} card is drawn")).await;
        if confirm_focused {
            pause(cx, 450).await;
            press(launcher(test), VK_TAB.0);
            until(cx, "Tab moves to the confirm button", |cx| {
                card(cx) == Some((id, Button::Confirm))
            })
            .await;
        }
        pause(cx, 1_200).await;
        in_front_still(test, cx, &format!("before the {name} shot")).await;
        take(test, name);
        test.core.questions.withdraw(test.core, id);
        until(cx, "the card goes", |cx| card(cx).is_none()).await;
    }
    // An extension's destructive question with one more waiting behind it.
    let destructive = Question {
        destructive: true,
        ..Question::new(
            Asker::Extension {
                session: "shots".into(),
            },
            "Delete this note?",
            "\"Groceries\" will be removed for good.",
            "Delete",
        )
    };
    let behind = Question::new(
        Asker::Extension {
            session: "shots".into(),
        },
        "Delete these 4 notes?",
        "",
        "Delete",
    );
    let (first, _a) = ask(test, destructive, None);
    let (_second, _b) = ask(test, behind, None);
    card_up(test, cx, first, "the extension's card is drawn").await;
    pause(cx, 1_200).await;
    in_front_still(test, cx, "before the extension shot").await;
    take(test, "5-extension-destructive-one-behind");
    // Reduce effects: the same card without the focus ring's coloured sides.
    let look = flashrail_core::presenter::Look::of(&flashrail_core::preferences::Appearance {
        effects: flashrail_core::preferences::Effects::Reduced,
        ..Default::default()
    });
    on_view(cx, |view, _, cx| {
        let face = view.face().clone();
        view.set_colours(flashrail_native::ui::theme::colours_of(&look), cx);
        view.set_look(look, face, cx);
    });
    pause(cx, 800).await;
    take(test, "9-effects-off");
    test.core.questions.withdraw_extensions(test.core);
    let look = flashrail_core::presenter::Look::of(&Default::default());
    on_view(cx, |view, _, cx| {
        let face = view.face().clone();
        view.set_colours(flashrail_native::ui::theme::colours_of(&look), cx);
        view.set_look(look, face, cx);
    });
    until(cx, "the cards go", |cx| card(cx).is_none()).await;
    toggle(test, cx).await;
    put_away(test, cx, "hidden").await;
}

/// Waits for the picker titled `title` of this process to be shown, up to 15 s.
async fn picker_shown(cx: &mut AsyncApp, title: &str) -> isize {
    within(cx, 15, "the picker is shown", |_| dialog(title) != 0).await;
    dialog(title)
}

/// Each of Windows' pickers is shown unowned with the launcher put away first: no owner, the
/// launcher hidden, and a window Alt+Tab lists (no tool-window style, visible, top-level).
/// Closed, it answers nothing chosen.
async fn a_picker_is_unowned_with_the_launcher_away(test: &Case, cx: &mut AsyncApp) {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindow, GetWindowLongPtrW, GWL_EXSTYLE, GW_OWNER, WS_EX_TOOLWINDOW,
    };
    for (title, request) in [
        (
            "Flashrail real-window: a folder",
            DialogRequest::PickFolders {
                title: "Flashrail real-window: a folder".into(),
                multiple: false,
            },
        ),
        (
            "Flashrail real-window: files",
            DialogRequest::PickFiles {
                title: "Flashrail real-window: files".into(),
                filters: vec![flashrail_core::presenter::Filter {
                    name: "Text".into(),
                    extensions: vec!["txt".into()],
                }],
                multiple: true,
            },
        ),
        (
            "Flashrail real-window: save",
            DialogRequest::SaveFile {
                title: "Flashrail real-window: save".into(),
                file_name: Some("notes.txt".into()),
                filters: Vec::new(),
            },
        ),
    ] {
        let painted = test.brain.painted.load(Ordering::SeqCst);
        toggle(test, cx).await;
        summoned(test, cx, painted).await;
        let picking = test
            .core
            .threads
            .handle()
            .spawn(flashrail_core::pickers::pick(
                test.core,
                request,
                flashrail_core::pickers::Back::Stay,
            ));
        let picker = picker_shown(cx, title).await;
        until(cx, "the launcher is put away before the picker", |_| {
            !shown(test)
        })
        .await;
        // SAFETY: reads of a window of this process.
        let (owner, extended) = unsafe {
            (
                GetWindow(hwnd(picker), GW_OWNER)
                    .map(|owner| owner.0 as isize)
                    .unwrap_or(0),
                GetWindowLongPtrW(hwnd(picker), GWL_EXSTYLE) as u32,
            )
        };
        assert_eq!(owner, 0, "{title} is owned");
        assert_eq!(
            extended & WS_EX_TOOLWINDOW.0,
            0,
            "{title} is a tool window, which Alt+Tab leaves out"
        );
        // SAFETY: posts to a dialog of this process.
        unsafe { PostMessageW(Some(hwnd(picker)), WM_CLOSE, WPARAM(0), LPARAM(0)) }
            .expect("the picker is closed");
        within(cx, 10, "the picker answers", |_| picking.is_finished()).await;
        assert_eq!(
            test.core
                .threads
                .handle()
                .block_on(picking)
                .expect("the pick ended"),
            DialogAnswer::Paths(Vec::new()),
            "{title} closed answered something chosen"
        );
    }
}

/// With dismissal on blur forced off, the launcher stays behind another
/// window, and the summon key brings it to the front rather than hiding it.
async fn autohide_off_keeps_it(test: &Case, cx: &mut AsyncApp) {
    toggle(test, cx).await;
    summoned(test, cx, 0).await;
    let other = other_window();
    flashrail_core::summon::force_foreground(hwnd(other));
    until(cx, "the other window is in front", |_| {
        foreground() == other
    })
    .await;
    pause(cx, 200).await;
    assert!(shown(test), "the launcher hid with dismissal forced off");
    assert!(
        !test.core.file_index.is_shown(),
        "a launcher kept up away from the keyboard keeps the file index reading every change"
    );
    toggle_unfocused(test, cx).await;
    until(cx, "the key brings it forward", |_| {
        foreground() == launcher(test)
    })
    .await;
    assert!(shown(test));
    until(cx, "the keyboard back resumes the file index", |_| {
        test.core.file_index.is_shown()
    })
    .await;
    assert_eq!(test.core.launcher.went_away_count(), 0);
    // SAFETY: destroys a window this case made, on its own thread.
    unsafe { DestroyWindow(hwnd(other)) }.expect("destroyed");
}

/// **A file named what was typed takes the typed address's place** (CB2 M3): `paint.net`, with no
/// command of that name (Paintbrush only matches it), puts the address at the top; a folder named
/// so landing with the files moves the address below it, and the selection to the folder, never
/// to Paintbrush above it (CB2B M5), so Enter means the folder.
async fn a_file_named_what_was_typed_goes_above_the_typed_address(test: &Case, cx: &mut AsyncApp) {
    toggle(test, cx).await;
    summoned(test, cx, 0).await;
    type_into(launcher(test), TYPED_FILE);
    until(
        cx,
        "the folder named what was typed lands, then the offers",
        |cx| {
            let (ids, _) = rows(cx);
            ids.iter().any(|id| id == TYPED_FOLDER)
                && ids.iter().any(|id| id.starts_with("fallback:"))
        },
    )
    .await;
    let (ids, selected) = rows(cx);
    let folder = ids
        .iter()
        .position(|id| id == TYPED_FOLDER)
        .expect("the folder");
    let address = ids
        .iter()
        .position(|id| id == "url:typed")
        .expect("the address");
    assert!(
        folder < address,
        "the typed address is above the folder: {ids:?}"
    );
    assert_eq!(
        ids[selected], TYPED_FOLDER,
        "Enter would not mean the folder: {ids:?}"
    );
    press(launcher(test), VK_ESCAPE.0);
    until(cx, "Escape with text typed empties the field", |cx| {
        field(cx).0.is_empty()
    })
    .await;
    in_front_still(test, cx, "before Escape puts it away").await;
    press(launcher(test), VK_ESCAPE.0);
    put_away(test, cx, "Escape on the empty field puts it away").await;
}

/// Typing asks the brain and draws its rows; Down selects the next, Enter
/// opens it with what was typed, Escape empties the field, and Escape again puts the launcher
/// away.
async fn typing_searches_and_enter_opens(test: &Case, cx: &mut AsyncApp) {
    toggle(test, cx).await;
    summoned(test, cx, 0).await;
    type_into(launcher(test), "fi");
    until(cx, "the rows for what was typed are drawn", |cx| {
        rows(cx).0.len() == 4 && field(cx).0 == "fi"
    })
    .await;
    assert_eq!(rows(cx).1, 0, "a new query does not start at the top");
    // Left is the field's: the caret moves one back. Down is the table's: the caret stays,
    // where the field's own Down would have moved it to the end.
    press(launcher(test), VK_LEFT.0);
    until(cx, "Left moves the caret back one", |cx| {
        field(cx).1 == (1..1)
    })
    .await;
    press(launcher(test), VK_DOWN.0);
    until(cx, "Down selects the next row", |cx| rows(cx).1 == 1).await;
    assert_eq!(
        field(cx).1,
        1..1,
        "Down, which the table handled, reached the field too"
    );
    press(launcher(test), VK_RETURN.0);
    until(cx, "Enter opens the selected row", |_| {
        !test.brain.opened.lock().unwrap().is_empty()
    })
    .await;
    assert_eq!(
        test.brain.opened.lock().unwrap().as_slice(),
        [("setting:firewall".to_string(), "fi".to_string())],
        "Enter opened another row, or with another query"
    );
    assert_eq!(
        field(cx).0,
        "fi",
        "a key the table handled reached the field"
    );
    // Escape with text typed empties the field and keeps the launcher up; on the empty field
    // it puts the launcher away (D217 a).
    press(launcher(test), VK_ESCAPE.0);
    until(cx, "Escape with text typed empties the field", |cx| {
        field(cx).0.is_empty()
    })
    .await;
    assert!(shown(test), "Escape with text typed put the launcher away");
    in_front_still(test, cx, "before Escape puts it away").await;
    press(launcher(test), VK_ESCAPE.0);
    put_away(test, cx, "Escape on the empty field puts it away").await;
    assert_eq!(test.core.launcher.went_away_count(), 1);
    toggle(test, cx).await;
    summoned(test, cx, 1).await;
    // The query is selected, so what is typed replaces it.
    type_into(launcher(test), "q");
    until(cx, "no rows are drawn for what nothing matches", |cx| {
        rows(cx).0.is_empty() && field(cx).0 == "q"
    })
    .await;
}

/// The brain's own search answers the launcher: Flashrail's settings are found by name.
async fn the_brains_own_search_answers(test: &Case, cx: &mut AsyncApp) {
    toggle(test, cx).await;
    summoned(test, cx, 0).await;
    type_into(launcher(test), "appearance");
    within(cx, 15, "the brain's search answers with rows", |cx| {
        !rows(cx).0.is_empty() && field(cx).0 == "appearance"
    })
    .await;
    println!(
        "the brain's search for appearance: {} rows, first {:?}",
        rows(cx).0.len(),
        rows(cx).0.first()
    );
    // Selected, so the next key replaces it: the brain is asked for what is in the field.
    toggle(test, cx).await;
    put_away(test, cx, "hidden").await;
    toggle(test, cx).await;
    summoned(test, cx, 1).await;
    type_into(launcher(test), "zqxvj");
    within(
        cx,
        15,
        "the brain finds nothing for what nothing is called",
        |cx| rows(cx).0.is_empty() && field(cx).0 == "zqxvj",
    )
    .await;
}

/// Finds the dialog titled `title` of this process, if it is on the screen.
fn dialog(title: &str) -> isize {
    let title = HSTRING::from(title);
    // SAFETY: two strings that outlive the call.
    let found = unsafe { FindWindowW(w!("#32770"), PCWSTR(title.as_ptr())) }.unwrap_or_default();
    // SAFETY: a read of a handle.
    if found.0.is_null() || !unsafe { IsWindowVisible(found) }.as_bool() {
        0
    } else {
        found.0 as isize
    }
}

/// The tray menu of this process, while it is on the screen (found by PID + title `"FlashRail Tray"`).
fn tray_menu() -> isize {
    use windows::Win32::Foundation::LPARAM;
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowTextW, GetWindowThreadProcessId,
    };
    struct Search {
        pid: u32,
        found: isize,
    }
    unsafe extern "system" fn check(window: HWND, lparam: LPARAM) -> windows::core::BOOL {
        let search = &mut *(lparam.0 as *mut Search);
        let mut pid = 0u32;
        GetWindowThreadProcessId(window, Some(&mut pid));
        if pid != search.pid || !IsWindowVisible(window).as_bool() {
            return windows::core::BOOL(1);
        }
        let mut buf = [0u16; 64];
        let len = GetWindowTextW(window, &mut buf) as usize;
        if len > 0 && String::from_utf16_lossy(&buf[..len]) == "FlashRail Tray" {
            search.found = window.0 as isize;
            return windows::core::BOOL(0);
        }
        windows::core::BOOL(1)
    }
    let mut search = Search {
        pid: std::process::id(),
        found: 0,
    };
    // SAFETY: `search` lives on this stack frame for the synchronous `EnumWindows` walk.
    unsafe {
        let _ = EnumWindows(Some(check), LPARAM(&mut search as *mut Search as isize));
    }
    search.found
}

/// The tray menu opens beside the drain: GPUI's tasks go on while it is up,
/// and a summon closes it and brings the launcher up.
async fn the_tray_menu(test: &Case, cx: &mut AsyncApp) {
    until(cx, "the window is made", |_| launcher(test) != 0).await;
    test.shell.tray_menu((400, 400));
    until(cx, "the menu is up", |_| tray_menu() != 0).await;
    // This case's own waits are GPUI tasks: each one ran while the menu was up.
    let at = Instant::now();
    pause(cx, 100).await;
    assert!(
        at.elapsed() < Duration::from_secs(2),
        "GPUI's tasks waited for the menu"
    );
    assert!(tray_menu() != 0, "the menu closed by itself");
    toggle(test, cx).await;
    until(cx, "a summon closes the menu", |_| tray_menu() == 0).await;
    summoned(test, cx, 0).await;
}

/// A thousand dismissals of every kind, each after a summon, each counted
/// once: the summon key, the brain's own, and the keyboard going elsewhere.
async fn a_thousand_dismissals(test: &Case, cx: &mut AsyncApp) {
    // Each round fires two dismissals at once, in a turn of the UI thread, so the drain meets
    // them together: the loss of the keyboard (its stamp read at that moment, by the subclass)
    // and the brain's dismissal or the summon key, in an order that turns with the round. One
    // of the two must count and the other must not: a loss of the keyboard stamped before the
    // brain's dismissal is stale when the drain reaches it.
    // The keyboard goes elsewhere to the case's own window, on this thread, so its loss is
    // stamped in the same turn as the round's other dismissal (another program's window takes
    // it a moment later, when this thread next pumps, so the summon key would find the launcher
    // still focused). A window of Flashrail's own taking the keyboard is no dismissal (D246 c),
    // so each round's one dismissal is the brain's or the key's.
    let other = test.other;
    // Fewer steals for the case's span: another program's call to take the foreground is refused
    // while the lock holds (the person's own clicks still take it).
    let _locked = ForegroundLock::take();
    // A round another program took the keyboard in is judged by what each dismissal came from
    // (M4): the round's own cause (the brain's dismissal, the summon key, the keyboard going to
    // the case's window) counts exactly once, and each loss of the keyboard the blur guard
    // dismissed on, with another program's window in front, needs a change of the foreground
    // to a window other than the case's, at most one dismissal for each. Ten such rounds fail
    // the case, which can then prove too little (D238 e: round 785, a loss of the keyboard
    // dismissing the launcher before the summon key, is what a window of another process
    // taking the keyboard just before the key gives, reproduced with the parent's window).
    let _watch = ForeignForeground::watch();
    let mut disturbed: Vec<String> = Vec::new();
    let mut expected = 0u64;
    for round in 0..1000u64 {
        toggle(test, cx).await;
        until(cx, "the launcher is shown", |_| shown(test)).await;
        let started = Instant::now();
        while foreground() != launcher(test) {
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "round {round}: the launcher is not in front after 5 s ({} is; input from the \
                 keyboard or mouse reached this session during the case: {})",
                crate::front::holder(),
                last_input() != test.input_at
            );
            pause(cx, 10).await;
        }
        // The out-of-context hook's events from before this moment are delivered by GPUI's
        // loop first, so none is read into this round.
        pause(cx, 20).await;
        let before = test.core.launcher.went_away_count();
        let taken_before = ForeignForeground::taken_except(other).len();
        let blurs_before = blurs().count();
        // Another program's window, other than the case's, that took the keyboard since the
        // round's launcher came to the front, if one did.
        let taken_since = || {
            ForeignForeground::taken_except(other)
                .get(taken_before..)
                .map(<[String]>::to_vec)
                .unwrap_or_default()
        };
        // The losses of the keyboard the blur guard dismissed on in this round with a window
        // other than the case's in front.
        let strays = || -> Vec<Blur> {
            blurs()
                .since(blurs_before)
                .into_iter()
                .filter(|one| one.dismissed == Some(true) && one.judged_window != other)
                .collect()
        };
        let kinds = match round % 3 {
            0 => {
                flashrail_core::summon::force_foreground(hwnd(other));
                drop(flashrail_core::summon::dismiss(test.core, Dismiss::Restore));
                "the keyboard going elsewhere, then the brain's dismissal"
            }
            1 => {
                drop(flashrail_core::summon::dismiss(test.core, Dismiss::Restore));
                flashrail_core::summon::force_foreground(hwnd(other));
                "the brain's dismissal, then the keyboard going elsewhere"
            }
            _ => {
                // The keyboard leaves while the summon key is on its way: the key, applied to a
                // launcher without the keyboard, brings it forward, and the earlier loss of the
                // keyboard dismisses nothing. Then the brain's dismissal ends the round.
                flashrail_core::summon::toggle_main(test.core, Instant::now());
                flashrail_core::summon::force_foreground(hwnd(other));
                until(
                    cx,
                    &format!("round {round}: the summon key brings it forward"),
                    |_| shown(test) && foreground() == launcher(test),
                )
                .await;
                pause(cx, 50).await;
                // Only a loss to another program's window may have dismissed it so far.
                assert_eq!(
                    test.core.launcher.went_away_count() - before,
                    strays().len() as u64,
                    "round {round}: a loss of the keyboard from before the summon key \
                     dismissed it\nthe drain's last applied commands:\n{}\nthe losses of the \
                     keyboard:\n{}",
                    applied(),
                    blurs_said(blurs_before)
                );
                drop(flashrail_core::summon::dismiss(test.core, Dismiss::Restore));
                "the summon key with the keyboard going elsewhere, then the brain's dismissal"
            }
        };
        until(
            cx,
            &format!("round {round}: {kinds} puts the launcher away"),
            |_| !shown(test),
        )
        .await;
        pause(cx, 50).await;
        let (taken, strays) = (taken_since(), strays());
        let counted = test.core.launcher.went_away_count() - before;
        // What the round's own cause counted: every dismissal but the strays.
        let own = counted - strays.len() as u64;
        assert!(
            own == 1 && strays.len() <= taken.len() && strays.iter().all(Blur::foreign),
            "round {round}: {kinds} was counted {own} time(s), with {} dismissal(s) on a loss of \
             the keyboard to another program's window and {} change(s) of the foreground to one \
             ({})\nthe drain's last applied commands:\n{}\nthe losses of the keyboard:\n{}",
            strays.len(),
            taken.len(),
            taken.join("; "),
            applied(),
            blurs_said(blurs_before)
        );
        expected += counted;
        if !taken.is_empty() || !strays.is_empty() {
            println!(
                "round {round}: another program took the keyboard during it ({}); {} of its \
                 dismissals came from that\nthe losses of the keyboard:\n{}",
                taken.join("; "),
                strays.len(),
                blurs_said(blurs_before)
            );
            disturbed.push(format!("round {round}: {}", taken.join("; ")));
            assert!(
                disturbed.len() < 10,
                "another program took the keyboard in {} rounds, so the case proves too little: \
                 {disturbed:?}",
                disturbed.len()
            );
        }
    }
    pause(cx, 200).await;
    assert_eq!(test.core.launcher.went_away_count(), expected);
    println!(
        "a thousand dismissals: {} round(s) another program took the keyboard in: {disturbed:?}",
        disturbed.len()
    );
}

/// Windows' record of each time a window took the foreground while it is watched: a WinEvent hook
/// on the foreground, its callback run by this thread's message loop, keeping each change, whoever
/// asked for it (the hook's own "skip this process" flag skips by the asker, so a case that hands
/// the keyboard to another program's window would not be seen). A window of this process is kept
/// too, marked as such, so a loss of the keyboard to one of Flashrail's own is named as well as
/// another program's. Each is said as the window the event names, with when it came.
struct ForeignForeground(windows::Win32::UI::Accessibility::HWINEVENTHOOK);

/// One change of the foreground: when it was delivered, the window as said, and whether the window
/// is another process's.
struct Change {
    at: Instant,
    window: isize,
    said: String,
    foreign: bool,
}

/// `LockSetForegroundWindow` for as long as it is held: another program's call to take the
/// foreground is refused meanwhile, so fewer rounds of a long case are disturbed (M4).
struct ForegroundLock(bool);

impl ForegroundLock {
    fn take() -> ForegroundLock {
        use windows::Win32::UI::WindowsAndMessaging::{LockSetForegroundWindow, LSFW_LOCK};
        // SAFETY: takes nothing; undone on drop.
        let locked = unsafe { LockSetForegroundWindow(LSFW_LOCK) }.is_ok();
        if !locked {
            println!("the foreground could not be locked: this process is not in front");
        }
        ForegroundLock(locked)
    }
}

impl Drop for ForegroundLock {
    fn drop(&mut self) {
        use windows::Win32::UI::WindowsAndMessaging::{LockSetForegroundWindow, LSFW_UNLOCK};
        if self.0 {
            // SAFETY: undoes the lock taken.
            let _ = unsafe { LockSetForegroundWindow(LSFW_UNLOCK) };
        }
    }
}

static TAKEN: Mutex<Vec<Change>> = Mutex::new(Vec::new());
/// Whether a watch is on, for [`ForeignForeground::said`].
static WATCHING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

impl ForeignForeground {
    fn watch() -> ForeignForeground {
        use windows::Win32::UI::Accessibility::SetWinEventHook;
        use windows::Win32::UI::WindowsAndMessaging::{
            EVENT_SYSTEM_FOREGROUND, WINEVENT_OUTOFCONTEXT,
        };
        unsafe extern "system" fn moved(
            _: windows::Win32::UI::Accessibility::HWINEVENTHOOK,
            _: u32,
            window: HWND,
            _: i32,
            _: i32,
            _: u32,
            _: u32,
        ) {
            let mut pid = 0u32;
            // SAFETY: reads the owner of the window the event names.
            unsafe {
                windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(
                    window,
                    Some(&mut pid),
                )
            };
            // The watch's own: a cycle case that watches keeps its record out of its readings.
            crate::notes::own(|| {
                TAKEN
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .push(Change {
                        at: Instant::now(),
                        window: window.0 as isize,
                        said: crate::front::window_of(window).to_string(),
                        foreign: pid != 0 && pid != std::process::id(),
                    })
            });
        }
        // SAFETY: an out-of-context hook with a procedure of this executable, removed on drop.
        let hook = unsafe {
            SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                None,
                Some(moved),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            )
        };
        assert!(!hook.is_invalid(), "the foreground could not be watched");
        WATCHING.store(true, Ordering::SeqCst);
        ForeignForeground(hook)
    }

    /// Every foreground another process's window other than `case` (the case's own window of
    /// another program, or 0) took, oldest first.
    fn taken_except(case: isize) -> Vec<String> {
        TAKEN
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .filter(|one| one.foreign && one.window != case)
            .map(|one| one.said.clone())
            .collect()
    }

    /// The last twelve changes of the foreground, this process's own windows included, one to a
    /// line with how long ago each was delivered.
    fn said() -> String {
        if !WATCHING.load(Ordering::SeqCst) {
            return "  (not watched in this case)".to_string();
        }
        let taken = TAKEN.lock().unwrap_or_else(|p| p.into_inner());
        if taken.is_empty() {
            return "  (no change)".to_string();
        }
        taken[taken.len().saturating_sub(12)..]
            .iter()
            .map(|one| {
                format!(
                    "  {} ms ago, {} ({})",
                    one.at.elapsed().as_millis(),
                    one.said,
                    if one.foreign {
                        "another program's"
                    } else {
                        "this process's own"
                    }
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

impl Drop for ForeignForeground {
    fn drop(&mut self) {
        WATCHING.store(false, Ordering::SeqCst);
        // SAFETY: the hook `watch` set.
        let _ = unsafe { windows::Win32::UI::Accessibility::UnhookWinEvent(self.0) };
    }
}

/// Rust's live bytes (this executable counts them) and the process's handles once what the
/// last hide started is done (its views' release included), the blocking pool's threads have
/// timed out, and the handles have held for five seconds: Windows' own thread pool and the
/// GPU driver start and end worker threads, each with its handles, on clocks of their own.
///
/// The blocking pool's threads are waited for, not slept out: they end at their ten-second
/// keep-alive after their last task, and a reading with none to end does not wait for them (a
/// fixed 12 s took two thirds of the fold case's time, L1PASSB M13). The 60 s only turns a
/// thread that never ends into a failure.
async fn at_rest(test: &Case, cx: &mut AsyncApp) -> (usize, flashrail_core::resources::Process) {
    until(cx, "what the hide started is done", |_| {
        test.core.launcher.behind_the_hide_done()
    })
    .await;
    within(cx, 60, "the blocking pool's threads end", |_| {
        test.core.threads.workers() == flashrail_core::threads::RUNTIME_WORKERS
    })
    .await;
    let handles =
        |p: &flashrail_core::resources::Process| (p.kernel_handles, p.gdi_objects, p.user_objects);
    // Live bytes are the least read over the steady seconds: work in flight at one reading (a
    // log line being written, a timer's task) is gone at the next, and what stays is in all.
    let live = || {
        flashrail_core::resources::live()
            .expect("the real-window suite counts its allocations")
            .bytes
    };
    let started = Instant::now();
    let mut last = flashrail_core::resources::process();
    // Every reading, so a count that never settles is reported as one still moving. Its buffer is
    // live through every sample of the least, the first included, so it is reserved whole before
    // the first sample: a buffer that grew with the number of samples (12 bytes each, doubling at
    // 16, 32, 64), or one made after the first sample, put its own bytes into the reading of a
    // settle that restarted the least and out of the reading of one that did not. A half-second
    // pause bounds the loop to 121 samples inside the minute, and the guard keeps it inside the
    // buffer whatever the pause does.
    let mut readings = Vec::with_capacity(256);
    readings.push(handles(&last));
    let mut least = live();
    let mut held = 0;
    while held < 10 && started.elapsed() < Duration::from_secs(60) && readings.len() < 256 {
        pause(cx, 500).await;
        let now = flashrail_core::resources::process();
        readings.push(handles(&now));
        if handles(&now) == handles(&last) {
            held += 1;
            least = least.min(live());
            last.commit = last.commit.min(now.commit);
        } else {
            held = 0;
            last = now;
            least = live();
        }
    }
    assert!(
        held >= 10,
        "the process's handles (kernel, GDI, USER) did not hold still for five seconds within a \
         minute; the readings, every half second: {readings:?}"
    );
    (least, last)
}

/// One reading of a cycle gate after `round`, from `bytes` and `handles` read at rest: the live
/// bytes less what the earlier readings hold ([`crate::notes::live_not_own`]), and the census
/// built as the gate's own ([`crate::notes::own`]), so neither this reading nor a later one
/// counts what the readings keep, and nothing another thread does meanwhile is left out. The row
/// icons are read first, outside it: that read runs the view's code.
fn reading(
    test: &Case,
    round: u32,
    bytes: usize,
    handles: &flashrail_core::resources::Process,
    cx: &mut AsyncApp,
) -> crate::gate::Reading {
    let icons = icon_census(cx);
    let icon_cache = test.core.icons.bytes();
    let bytes = crate::notes::live_not_own(bytes);
    // The gate's own: its blocks kept out of the bytes, and the handles its censuses open made
    // on its thread as the gate's (`made::reading`).
    crate::made::reading(|| {
        crate::notes::own(|| {
            let timings = crate::gate::timings_bytes();
            let by_type = crate::handles::by_type();
            let listed = crate::handles::listed();
            let windows = crate::census::windows();
            // Last: the censuses above open thread handles of their own and close them, and the
            // type names come from `by_type`.
            let made = crate::made::census();
            crate::gate::Reading {
                round,
                bytes,
                timings,
                icon_cache,
                kernel: handles.kernel_handles,
                gdi: handles.gdi_objects,
                user: handles.user_objects,
                by_type,
                made,
                threads: listed.iter().map(crate::handles::Thread::said).collect(),
                gui: listed
                    .iter()
                    .filter(|one| one.gui)
                    .map(crate::handles::Thread::said)
                    .collect(),
                tids: listed.iter().map(|one| one.tid).collect(),
                gui_tids: listed
                    .iter()
                    .filter(|one| one.gui)
                    .map(|one| one.tid)
                    .collect(),
                windows,
                icons,
            }
        })
    })
}

/// The cases whose cycle gate judges kernel handles by who made them: their child puts the
/// handle hooks in before anything else runs ([`crate::made`]) and takes them out once judged.
pub const JUDGES_HANDLES: &[&str] = &[
    "twenty_summons_and_hides_come_back_to_where_they_began",
    "twenty_folds_come_back_to_where_they_began",
    "a_long_run_of_summons_stops_climbing",
    "a_long_run_of_folds_stops_climbing",
];

/// Takes the handle hooks out once a case has judged its readings.
fn hooks_out() {
    if let Err(why) = crate::made::remove() {
        panic!("the handle hooks would not come out: {why}");
    }
}

/// The launcher's list row on the screen, read by a thread of its own until `stop` (at most
/// 10 s), each read with its time and whether the window was visible; the UI thread keeps
/// drawing meanwhile. A read of the screen waits for a composition, so reads come a refresh or
/// more apart (about 7 to 14 ms under load), with a 2 ms spin between them.
fn watch_row(
    raw: isize,
    row: (i32, i32, i32, i32),
    stop: Arc<std::sync::atomic::AtomicBool>,
) -> std::thread::JoinHandle<Vec<(Instant, bool, crate::shot::Picture)>> {
    std::thread::spawn(move || {
        let started = Instant::now();
        let mut seen = Vec::new();
        while !stop.load(Ordering::SeqCst) && started.elapsed() < Duration::from_secs(10) {
            // SAFETY: a read of a window's visibility; a window that has gone answers false.
            let visible =
                unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(hwnd(raw)) }
                    .as_bool();
            seen.push((Instant::now(), visible, crate::shot::capture(row)));
            // A spin, not a sleep: a sleep is a whole timer tick (15.6 ms) unless something has
            // raised the timer's rate.
            let read = Instant::now();
            while read.elapsed() < Duration::from_millis(2) {
                std::hint::spin_loop();
            }
        }
        seen
    })
}

/// How far two reads of one row differ: the mean change of a channel, 0 to 255.
fn row_change(a: &crate::shot::Picture, b: &crate::shot::Picture) -> f64 {
    let pixels = (a.pixels.len().min(b.pixels.len()) / 4).max(1);
    let total: f64 = a
        .pixels
        .chunks_exact(4)
        .zip(b.pixels.chunks_exact(4))
        .map(|(x, y)| {
            (0..3)
                .map(|c| (f64::from(x[c]) - f64::from(y[c])).abs())
                .sum::<f64>()
                / 3.0
        })
        .sum();
    total / pixels as f64
}

/// The launcher shows and hides with no transition of Windows' own (SECTION-FEEL D1): read from
/// the screen over a plain black window laid under it, its list row is whole within 34 ms of
/// its first change on the screen, and the screen behind it is back within 50 ms of the window
/// being hidden, where Windows' fade and zoom take 100 ms and more. The summon, asked for 40 ms
/// after its key, is timed from the key and says its steps (D2).
async fn the_launcher_shows_and_hides_without_a_transition(test: &Case, cx: &mut AsyncApp) {
    // One summon and hide first, so the summon read is not the window's first frame.
    toggle(test, cx).await;
    summoned(test, cx, 0).await;
    toggle(test, cx).await;
    put_away(test, cx, "the first summon hides").await;
    let raw = launcher(test);
    let ground = crate::shot::backdrop(raw, false);
    pause(cx, 300).await;
    let placed = crate::shot::window_rect(raw);
    let (left, top, width, height) = placed;
    let row = (left + width / 10, top + height / 2, width * 8 / 10, 1);
    let behind = crate::shot::capture(row);
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let watching = watch_row(raw, row, stop.clone());
    toggle_pressed(test, cx, Duration::from_millis(40)).await;
    summoned(test, cx, 1).await;
    assert_eq!(
        crate::shot::window_rect(raw),
        placed,
        "the summon placed the launcher away from the row being read"
    );
    pause(cx, 450).await;
    toggle(test, cx).await;
    put_away(test, cx, "the summon that was read hides").await;
    pause(cx, 300).await;
    stop.store(true, Ordering::SeqCst);
    let seen = watching.join().expect("the screen's reads");
    // SAFETY: destroys the case's own window, on the thread that made it.
    let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd(ground)) };
    let shown = seen
        .iter()
        .position(|(_, visible, _)| *visible)
        .expect("the launcher was never read visible");
    let hidden = shown
        + seen[shown..]
            .iter()
            .position(|(_, visible, _)| !*visible)
            .expect("the launcher was never read hidden");
    assert!(
        hidden > shown + 1,
        "the launcher was read visible only once"
    );
    let whole = &seen[hidden - 1].2;
    let first = (shown..hidden)
        .find(|&at| row_change(&seen[at].2, &behind) > 4.0)
        .expect("nothing of the launcher was ever on the screen");
    let settled = (first..hidden)
        .rev()
        .take_while(|&at| row_change(&seen[at].2, whole) <= 4.0)
        .last()
        .unwrap_or(hidden - 1);
    let arriving = seen[settled].0.duration_since(seen[first].0);
    let back = (hidden..seen.len())
        .rev()
        .take_while(|&at| row_change(&seen[at].2, &behind) <= 4.0)
        .last()
        .expect("the screen behind the launcher did not come back after the hide");
    let leaving = seen[back].0.duration_since(seen[hidden].0);
    // Said whether it passes or not: the reads' pace is what the two bounds are read against.
    let period = seen[seen.len() - 1]
        .0
        .duration_since(seen[0].0)
        .as_secs_f64()
        * 1000.0
        / seen.len().max(1) as f64;
    println!(
        "real_window: R1 read the row {} times, every {period:.1} ms on average; arriving \
         {arriving:?}, leaving {leaving:?}",
        seen.len()
    );
    assert!(
        arriving <= Duration::from_millis(34),
        "the launcher took {arriving:?} from its first change on the screen to whole (Windows' \
         transition), over {} reads",
        hidden - shown
    );
    assert!(
        leaving <= Duration::from_millis(50),
        "the launcher stayed on the screen {leaving:?} after it was hidden (Windows' transition)"
    );
    let timed = test
        .core
        .timings
        .report()
        .summons
        .last()
        .map(|one| one.shown_ms);
    assert!(
        timed.is_some_and(|ms| ms >= 40),
        "the summon was timed from where the drain began, not from its key 40 ms before: \
         {timed:?} ms to show"
    );
    assert!(
        test.core.timings.last_steps().is_some(),
        "the summon's line said no steps"
    );
}

/// The row icons of the launcher on screen: answered, asked and not answered yet, failed.
fn icon_census(cx: &mut AsyncApp) -> (usize, usize, usize) {
    let windows = cx.update(|cx| cx.windows());
    for window in windows {
        let read = window.update(cx, |_, _, cx| {
            current(cx).map(|view| view.read(cx).icon_census())
        });
        if let Ok(Some(census)) = read {
            return census;
        }
    }
    (0, 0, 0)
}

/// The open windows a cycle case's fake platform answers with at every summon: each summon's
/// reading of them makes and replaces the core's cache of their rows, and a window another
/// program opens or closes on the real desktop moves nothing.
fn the_open_windows() -> Vec<flashrail_core::windowing::Window> {
    vec![
        FakePlatform::window(101, "Kitchen plan.md - Notepad", "Notepad"),
        FakePlatform::window(102, "Downloads", "File Explorer"),
        FakePlatform::window(103, "Calculator", "Calculator"),
    ]
}

/// Summons and hides of the real launcher, typed into each time and each hide's work run to its
/// end (its views' release included), come back to where they began: read at rest after the
/// warm-up and every sixth summon for eighteen more, Rust's live bytes are the same at every
/// reading, the GDI and USER handles are the same at the last as at the first, and the kernel
/// handles Flashrail's own code made, and those no hook saw made, are as many of each type at
/// every reading ([`crate::gate::judged`], [`crate::made`]).
///
/// **The warm-up is named.** Eighteen summons, then until a summon whose row icons were all
/// answered and no read of the icon table in flight (a failed icon is asked again at every summon
/// until it is): the summon timings keep the
/// last twenty summons (48 bytes each, their buffer reaching its full 32 at the seventeenth),
/// the threads the start left (the TLS stack's crypt32 worker, the GPU driver's own) end or
/// settle, and a row icon whose extraction failed (it can, under load) is answered at a later
/// summon and then kept by the view, and one `EtwRegistration` handle appears with the first
/// extraction: about 630 bytes and one handle, once (attributed 2026-11-22 with icons failing
/// until the 25th summon). The view's own icon census is read at each reading for the report.
/// The 18th summon is read too, and when the warm-up goes on past it, what changes from there to
/// the baseline is held to those named moves: at most one `EtwRegistration`, and live bytes by at
/// most what the core's icon cache grew by (L1FIX7 M13).
///
/// Every reading is taken and printed before anything is judged ([`crate::gate::judged`]): live
/// bytes, handle counts, kernel handles by type, the threads and the windows, and the row
/// icons, and at the end what the allocation notes armed at the first reading still hold, by
/// stack. `FLASHRAIL_CYCLE_TRACE_HANDLES=1` also traces kernel handles from the first reading
/// and names the opener of each still open at the last (off by default: with tracing on, a
/// bad handle anywhere in the process is fatal).
async fn twenty_summons_and_hides(test: &Case, cx: &mut AsyncApp) {
    test.core
        .launcher
        .set_release_after(Duration::from_millis(200));
    until(cx, "the window is made", |_| launcher(test) != 0).await;
    // The fake platform keeps every call it is asked: a record of the case's, not the app's.
    test.platform.keep_no_calls();
    test.platform.set_open_windows(the_open_windows());
    let tracing = std::env::var("FLASHRAIL_CYCLE_TRACE_HANDLES").as_deref() == Ok("1");
    // For attribution only: the first reading at the eighteenth summon whatever the icons say,
    // so what the named warm-up waits out shows inside the readings.
    let unsettled = std::env::var("FLASHRAIL_CYCLE_NO_SETTLE").as_deref() == Ok("1");
    // arc-swap's list of per-thread nodes filled before the first summon (`long::saturate`).
    let core = test.core;
    crate::long::saturate(&|| drop(core.registry.ranking()));
    if tracing {
        crate::handles::tracing::start();
    }
    let mut readings: Vec<crate::gate::Reading> = Vec::with_capacity(8);
    // The reading at the 18th summon, when the warm-up went on past it.
    let mut warm_up: Option<crate::gate::Reading> = None;
    // Asked before any reading: the ask runs a callback on the thread pool.
    let pool = crate::handles::pool_worker_place();
    let mut baseline: Option<u32> = None;
    let mut traced = Vec::new();
    // For attribution only: the notes are armed before the first summon, and a snapshot of them
    // is kept at each reading (the gate's own, like the reading), so what moved between two
    // readings is named by its stack. `FLASHRAIL_CYCLE_ATTRIBUTE=1`.
    let attributing = std::env::var("FLASHRAIL_CYCLE_ATTRIBUTE").as_deref() == Ok("1");
    // Made whole before the first reading, so a snapshot kept never grows it between two.
    let mut snapshots: Vec<(u32, crate::notes::Snapshot)> = Vec::with_capacity(16);
    if attributing {
        crate::notes::arm();
    }
    let mut round = 0u32;
    loop {
        round += 1;
        test.brain
            .icon_failed_since_shown
            .store(false, Ordering::SeqCst);
        let painted = test.brain.painted.load(Ordering::SeqCst);
        toggle(test, cx).await;
        summoned(test, cx, painted).await;
        type_into(launcher(test), "fi");
        until(cx, "the text reaches the field", |cx| {
            field(cx).0.contains("fi")
        })
        .await;
        toggle(test, cx).await;
        put_away(test, cx, &format!("round {round}: a second press hides it")).await;
        until(cx, "the hide's work is done", |_| {
            test.core.launcher.behind_the_hide_done()
        })
        .await;
        let settled = match baseline {
            None if round >= 18 => {
                let failed = test.brain.icon_failed_since_shown.load(Ordering::SeqCst);
                assert!(round < 48, "a row icon still failed at the 48th summon");
                // An extraction that fails is answered with no icon now, never an error, so the
                // flag alone never sees one: the icon table's reads must also all be done and
                // the view must wait for no icon.
                let (_, asking, retrying) = icon_census(cx);
                unsettled
                    || (!failed
                        && asking == 0
                        && retrying == 0
                        && test.core.icon_reads.in_flight() == 0
                        && test.core.thumbnail_reads.in_flight() == 0)
            }
            _ => false,
        };
        // The 18th summon is always read: when the warm-up goes on past it, what changes from
        // there to the baseline is judged by name (L1FIX7 M13).
        let due = match baseline {
            None => round == 18 || settled,
            Some(at) => (round - at) % 6 == 0,
        };
        if !due {
            continue;
        }
        let (bytes, handles) = at_rest(test, cx).await;
        let one = reading(test, round, bytes, &handles, cx);
        if baseline.is_none() && !settled {
            println!(
                "the warm-up goes on past summon {round}: icons answered, asking, failed {:?}, {} reads of the icon table in flight",
                one.icons,
                test.core.icon_reads.in_flight()
            );
            warm_up = Some(one);
            continue;
        }
        readings.push(one);
        if attributing {
            snapshots.push((round, crate::notes::own(crate::notes::snapshot)));
            if let Some(one) = readings.last() {
                println!(
                    "reading after summon {round}: {} windows of this process: {:?}",
                    one.windows.len(),
                    one.windows
                );
            }
        }
        if attributing {
            println!(
                "accounting after summon {round}: least {bytes}, the readings' own {:?}",
                crate::notes::own_live()
            );
        }
        if baseline.is_none() {
            baseline = Some(round);
            if tracing {
                traced = crate::notes::own(crate::handles::tracing::still_open);
            }
            if !attributing {
                crate::notes::arm();
                // What the notes hold from here, kept at each reading after it, so a byte that
                // moved between two readings is named by its stack.
                snapshots.push((round, crate::notes::own(crate::notes::snapshot)));
            }
        } else {
            if !attributing {
                snapshots.push((round, crate::notes::own(crate::notes::snapshot)));
            }
            if round - baseline.unwrap_or(round) >= 18 {
                break;
            }
        }
    }
    let (groups, dropped) = crate::notes::live();
    for pair in snapshots.windows(2) {
        let moved = crate::notes::changes(&pair[0].1, &pair[1].1);
        println!(
            "between the readings after summon {} and {} ({dropped} allocations not noted), {} stacks hold other bytes; the smallest changes:",
            pair[0].0,
            pair[1].0,
            moved.len()
        );
        for (bytes, count, frames) in moved.iter().take(10) {
            println!(
                "  {bytes:+} B ({count:+} allocations) from {}",
                frames
                    .iter()
                    .take(14)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" < ")
            );
        }
    }
    let opened = if tracing {
        crate::handles::opened_since(&traced, &crate::symbols::named)
    } else {
        Vec::new()
    };
    let (mut report, mut failed) = crate::gate::judged(&readings, &pool);
    // From the 18th summon to the baseline only the warm-up's named moves: one ETW registration
    // with the first extraction, and per icon answered in the span its picture's bytes, as the
    // core's icon cache counts them.
    if let (Some(warm_up), Some(baseline)) = (&warm_up, readings.first()) {
        let allowed = crate::gate::Allowed {
            bytes: baseline.icon_cache.saturating_sub(warm_up.icon_cache),
            unseen: vec![("EtwRegistration", 1)],
        };
        let (warm_report, warm_failed) =
            crate::gate::judged_allowing(&[warm_up.clone(), baseline.clone()], &pool, &allowed);
        report.push_str(&format!(
            "the warm-up, from summon {} to the baseline at summon {} ({allowed:?} named):\n{warm_report}",
            warm_up.round, baseline.round
        ));
        failed.extend(
            warm_failed
                .into_iter()
                .map(|why| format!("in the warm-up past summon 18: {why}")),
        );
    }
    let notes = crate::notes::lines(&groups, 12);
    println!(
        "{report}allocations still live from the first reading on ({dropped} not noted):\n  {}\nkernel handles opened since and still open:\n  {}",
        notes.join("\n  "),
        opened.join("\n  ")
    );
    assert!(
        failed.is_empty(),
        "the cycle came back changed: {}\n{report}live allocations by stack: {notes:?}\nhandles opened: {opened:?}",
        failed.join("; ")
    );
    hooks_out();
}

/// Runs the child case `case` only when `variable` is 1: a case too long for every run, or one
/// that measures and judges nothing. Otherwise the case is counted as not run, saying how to run
/// it.
pub fn asked_for(case: &str, variable: &str, how: &str) {
    if std::env::var(variable).as_deref() == Ok("1") {
        run_child(case);
    } else {
        crate::not_run(&format!("runs only when asked: set {variable}=1 ({how})"));
    }
}

/// What a frame costs with Spectral's effects drawn and with "Reduce effects", on the thirty-row
/// list: measured and printed, never judged (D288, CHECK-DELTA-DIFF-CE m4). Three hundred frames
/// are drawn for each look, twice in turn; the UI thread's cycles and the whole process's are
/// read over each three hundred and said as milliseconds of one core a frame. The meter itself
/// is checked: a pass with a 2 ms spin in every frame must read about 2 ms a frame more.
async fn frames_with_and_without_effects_are_timed(test: &Case, cx: &mut AsyncApp) {
    use flashrail_core::preferences::{Appearance, Effects};
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn QueryThreadCycleTime(thread: *mut core::ffi::c_void, cycles: *mut u64) -> i32;
        fn QueryProcessCycleTime(process: *mut core::ffi::c_void, cycles: *mut u64) -> i32;
        fn GetCurrentThread() -> *mut core::ffi::c_void;
        fn GetCurrentProcess() -> *mut core::ffi::c_void;
    }
    const FRAMES: u32 = 300;
    // This thread's cycles and the whole process's.
    let cycles = || -> (u64, u64) {
        let (mut thread, mut process) = (0u64, 0u64);
        // SAFETY: pseudo-handles of this thread and process, and owned out-parameters.
        unsafe {
            QueryThreadCycleTime(GetCurrentThread(), &mut thread);
            QueryProcessCycleTime(GetCurrentProcess(), &mut process);
        }
        (thread, process)
    };
    // One core's cycles a millisecond, from a 200 ms spin of this thread.
    let (spun, from) = (Instant::now(), cycles().0);
    while spun.elapsed() < Duration::from_millis(200) {
        std::hint::spin_loop();
    }
    let a_millisecond = (cycles().0 - from) as f64 / 200.0;
    toggle(test, cx).await;
    summoned(test, cx, 0).await;
    on_view(cx, |view, window, cx| view.set_query("many", window, cx));
    until(cx, "thirty rows are drawn", |cx| rows(cx).0.len() == 30).await;
    pause(cx, 600).await;
    let window = cx.update(|cx| cx.windows())[0];
    let scale = window
        .update(cx, |_, window, _| window.scale_factor())
        .expect("the launcher's window can be updated");
    // Each pass: the look's name, the UI thread's and the process's milliseconds a frame.
    let mut passes: Vec<(&str, f64, f64)> = Vec::new();
    for (name, effects, spin) in [
        ("full", Effects::Full, 0u64),
        ("reduced", Effects::Reduced, 0),
        ("full", Effects::Full, 0),
        ("reduced", Effects::Reduced, 0),
        ("reduced with a 2 ms spin", Effects::Reduced, 2),
    ] {
        let look = flashrail_core::presenter::Look::of(&Appearance {
            effects,
            ..Default::default()
        });
        on_view(cx, |view, _, cx| {
            let face = view.face().clone();
            view.set_colours(flashrail_native::ui::theme::colours_of(&look), cx);
            view.set_look(look, face, cx);
        });
        pause(cx, 800).await;
        let drawn = std::rc::Rc::new(std::cell::Cell::new(0u32));
        let before = cycles();
        let mut longest = Duration::ZERO;
        for frame in 0..FRAMES {
            let (seen, asked) = (drawn.clone(), Instant::now());
            window
                .update(cx, move |_, window, _| {
                    window.on_next_frame(move |_, _| {
                        let until = Instant::now() + Duration::from_millis(spin);
                        while Instant::now() < until {
                            std::hint::spin_loop();
                        }
                        seen.set(seen.get() + 1);
                    });
                    window.refresh();
                })
                .expect("the launcher's window can be updated");
            until(cx, "a frame is drawn", |_| drawn.get() > frame).await;
            longest = longest.max(asked.elapsed());
        }
        let after = cycles();
        let a_frame = |cycles: u64| cycles as f64 / a_millisecond / f64::from(FRAMES);
        let (ui, all) = (a_frame(after.0 - before.0), a_frame(after.1 - before.1));
        println!(
            "frames, {name}: {FRAMES} frames of thirty rows at scale {scale}, the UI thread \
             {ui:.3} ms a frame, the process {all:.3} ms a frame, the longest wait for one \
             {} ms",
            longest.as_millis()
        );
        passes.push((name, ui, all));
    }
    let least = |wanted: &str| {
        passes
            .iter()
            .filter(|(name, _, _)| *name == wanted)
            .fold((f64::MAX, f64::MAX), |least, (_, ui, all)| {
                (least.0.min(*ui), least.1.min(*all))
            })
    };
    let (full, reduced, spun) = (
        least("full"),
        least("reduced"),
        least("reduced with a 2 ms spin"),
    );
    println!(
        "effects cost a frame at scale {scale}: UI thread {:+.3} ms, process {:+.3} ms (each \
         look's lower pass of two)",
        full.0 - reduced.0,
        full.1 - reduced.1
    );
    assert!(
        spun.0 - reduced.0 >= 1.6,
        "the frame meter read a 2 ms spin in every frame as {:.3} ms a frame",
        spun.0 - reduced.0
    );
    assert!(
        spun.1 - reduced.1 >= 1.6,
        "the process's frame meter read a 2 ms spin in every frame as {:.3} ms a frame",
        spun.1 - reduced.1
    );
    toggle(test, cx).await;
    put_away(test, cx, "hidden").await;
}

/// Which cycle a long run repeats.
#[derive(Clone, Copy)]
enum Long {
    /// A summon, two letters typed, a hide, the hide's work run to its end.
    Summons,
    /// The compact launcher folded open and closed, each waited out: its two heights.
    Folds { open: i32, bar: i32 },
}

/// One cycle of a long run.
async fn one_cycle(test: &Case, cx: &mut AsyncApp, kind: Long, round: u32) {
    match kind {
        Long::Summons => {
            let painted = test.brain.painted.load(Ordering::SeqCst);
            toggle(test, cx).await;
            summoned(test, cx, painted).await;
            type_into(launcher(test), "fi");
            until(cx, "the text reaches the field", |cx| {
                field(cx).0.contains("fi")
            })
            .await;
            toggle(test, cx).await;
            put_away(test, cx, &format!("round {round}: a second press hides it")).await;
            until(cx, "the hide's work is done", |_| {
                test.core.launcher.behind_the_hide_done()
            })
            .await;
        }
        Long::Folds { open, bar } => {
            in_front_still(test, cx, "before a fold").await;
            on_view(cx, |view, window, cx| view.set_query("f", window, cx));
            fold_readings(test, cx, open).await;
            on_view(cx, |view, window, cx| view.set_query("", window, cx));
            fold_readings(test, cx, bar).await;
        }
    }
}

/// One level of a long run, read at rest after `round` cycles as the gate's own.
async fn level_at_rest(
    test: &Case,
    cx: &mut AsyncApp,
    kind: Long,
    round: u32,
) -> crate::long::Level {
    let folds = matches!(kind, Long::Folds { .. });
    if folds {
        in_front_still(test, cx, "before a level").await;
        // As the fold cycle's readings: the field lets go of the keyboard, so no caret blinks in
        // the frame left standing.
        on_view(cx, |_, window, cx| window.blur(cx));
        pause(cx, 700).await;
    }
    let (bytes, process) = at_rest(test, cx).await;
    let rust_bytes = crate::notes::live_not_own(bytes);
    let level = crate::made::reading(|| {
        crate::notes::own(|| crate::long::level(round, rust_bytes, &process))
    });
    if folds {
        on_view(cx, |view, window, cx| view.take_keyboard(window, cx));
    }
    level
}

/// A long run of the real launcher stops climbing ([`crate::long`]): after a warm-up of
/// [`crate::long::WARM_UP`] cycles a level of every total of the process is read at rest, then
/// one more after each of [`crate::long::SPANS`] stretches of [`crate::long::SPAN`] cycles, and
/// no total may be higher after nearly every stretch than before it. `folds`: the cycle is the
/// compact launcher folded open and closed; otherwise a summon, two letters and a hide.
///
/// Every kernel handle is counted whoever made it (Flashrail's code, a module of Windows' on its
/// call, a thread of Windows' own, or no hook seen), with the process heap's blocks and bytes
/// that are not Rust's, private bytes, GDI and USER objects, threads and Rust's live bytes. A
/// failure names each climbing total with its eleven values and who made the handles that came.
async fn a_long_run(test: &Case, cx: &mut AsyncApp, folds: bool) {
    use crate::long::{SPAN, SPANS, WARM_UP};
    use flashrail_core::launcher::{fold, place};
    test.core
        .launcher
        .set_release_after(Duration::from_millis(200));
    until(cx, "the window is made", |_| launcher(test) != 0).await;
    test.platform.keep_no_calls();
    test.platform.set_open_windows(the_open_windows());
    // Asked before any level: the ask runs a callback on the thread pool.
    let _ = crate::handles::pool_worker_place();
    let core = test.core;
    crate::long::saturate(&|| drop(core.registry.ranking()));
    let (open_size, _) = test.brain.appearance();
    // Only the folds watch the foreground (their launcher is up for minutes): the watch keeps a
    // line for every change, and every summon is two.
    let _watch = folds.then(ForeignForeground::watch);
    let kind = if folds {
        test.shell.resize_launcher(compact_size(test, false));
        pause(cx, 100).await;
        toggle(test, cx).await;
        summoned(test, cx, 0).await;
        let dpi = place::window_dpi(launcher(test));
        let open = place::physical(open_size, dpi).1;
        Long::Folds {
            open,
            bar: fold::bar_at(dpi, open),
        }
    } else {
        Long::Summons
    };
    let mut round = 0u32;
    for _ in 0..WARM_UP {
        round += 1;
        one_cycle(test, cx, kind, round).await;
    }
    // Made whole before the first level, as the gate's own, so no level grows it.
    let mut levels: Vec<crate::long::Level> = crate::notes::own(|| Vec::with_capacity(SPANS + 1));
    levels.push(level_at_rest(test, cx, kind, round).await);
    let first = crate::made::reading(|| crate::notes::own(crate::made::census));
    for _ in 0..SPANS {
        for _ in 0..SPAN {
            round += 1;
            one_cycle(test, cx, kind, round).await;
        }
        levels.push(level_at_rest(test, cx, kind, round).await);
    }
    let (report, climbing) = crate::long::climbs(&levels);
    println!("{report}");
    if !climbing.is_empty() {
        let last = crate::made::reading(|| crate::notes::own(crate::made::census));
        panic!(
            "the long run is still climbing: {}\n{report}handles made since the first level and \
             still open, by who made them:\n  {}\nthe last losses of the keyboard:\n{}\nthe \
             foreground's last changes:\n{}",
            climbing.join("; "),
            crate::long::newcomers(&first, &last).join("\n  "),
            blurs_said(0),
            ForeignForeground::said()
        );
    }
    hooks_out();
    if folds {
        test.shell.resize_launcher(open_size);
        toggle(test, cx).await;
        put_away(test, cx, "hidden").await;
    }
}

/// The launcher made compact: its appearance's size with the compact bar's favorites or not.
fn compact_size(test: &Case, favorites: bool) -> flashrail_core::presenter::LauncherSize {
    let (size, _) = test.brain.appearance();
    flashrail_core::presenter::LauncherSize {
        compact: Some(flashrail_core::presenter::Compact { favorites }),
        ..size
    }
}

/// The window's client height and its top edge, read every few milliseconds until it has held
/// `end` for 100 ms: each reading as (top, height, milliseconds since the first).
async fn fold_readings(test: &Case, cx: &mut AsyncApp, end: i32) -> Vec<(i32, i32, u128)> {
    fold_readings_until(test, cx, end, false)
        .await
        .expect("the readings")
}

/// [`fold_readings`], or `None` as soon as the launcher is no longer up.
async fn fold_readings_while_up(
    test: &Case,
    cx: &mut AsyncApp,
    end: i32,
) -> Option<Vec<(i32, i32, u128)>> {
    fold_readings_until(test, cx, end, true).await
}

async fn fold_readings_until(
    test: &Case,
    cx: &mut AsyncApp,
    end: i32,
    stop_when_away: bool,
) -> Option<Vec<(i32, i32, u128)>> {
    let started = Instant::now();
    let mut seen = Vec::new();
    let mut held_since: Option<Instant> = None;
    loop {
        if stop_when_away && !shown(test) {
            return None;
        }
        let (_, top, _, _) = crate::shot::window_rect(launcher(test));
        let height = client_size(launcher(test)).1;
        seen.push((top, height, started.elapsed().as_millis()));
        if height == end {
            let since = *held_since.get_or_insert_with(Instant::now);
            if since.elapsed() > Duration::from_millis(100) {
                return Some(seen);
            }
        } else {
            held_since = None;
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the window never reached {end}: {seen:?}\nthe launcher is shown: {}; its query {:?}; \
             the keyboard is with {}\nthe last losses of the keyboard:\n{}",
            shown(test),
            field(cx).0,
            crate::front::holder(),
            blurs_said(0)
        );
        pause(cx, 4).await;
    }
}

/// A compact launcher comes up as its bar; typing opens the results downward from a fixed top
/// edge, eased (several heights between the bar's and the open window's, each a step one way)
/// rather than jumping; emptying the field closes them up to the bar the same way.
///
/// Run twice (D246 d): with the blur guard off, and with it on, as the person runs it
/// (`guard_on`), where neither fold may put the launcher away. A dismissal there is let pass
/// only when the blur guard made it with another program's window in front (that program took
/// the keyboard), and the folds are then run again, at most three times in all; any other
/// fails, naming each loss of the keyboard and the window in front.
async fn a_compact_launcher_opens_downward(test: &Case, cx: &mut AsyncApp, guard_on: bool) {
    use flashrail_core::launcher::{fold, place};
    until(cx, "the window is made", |_| launcher(test) != 0).await;
    let (open_size, _) = test.brain.appearance();
    test.shell.resize_launcher(compact_size(test, false));
    pause(cx, 100).await;
    judge_the_judge();
    let attempts = if guard_on { 3 } else { 1 };
    for attempt in 1..=attempts {
        let went = test.core.launcher.went_away_count();
        let blurs_from = blurs().count();
        let painted = painted_so_far(test);
        toggle(test, cx).await;
        summoned(test, cx, painted).await;
        if attempt > 1 {
            // The launcher put away mid-fold keeps its text for the next summon: emptied, so the
            // folds start again from the bar.
            on_view(cx, |view, window, cx| view.set_query("", window, cx));
            until(cx, "the field is emptied for the folds again", |cx| {
                field(cx).0.is_empty()
            })
            .await;
            pause(cx, 300).await;
        }
        assert_eq!(field(cx).0, "", "a fresh launcher has text in its field");
        let dpi = place::window_dpi(launcher(test));
        let open = place::physical(open_size, dpi).1;
        let bar = fold::bar_at(dpi, open);
        assert_eq!(
            client_size(launcher(test)).1,
            bar,
            "it came up as more than its bar"
        );
        let (_, top, _, _) = crate::shot::window_rect(launcher(test));
        let mut away = false;
        for (typed, end) in [(true, open), (false, bar)] {
            let from = client_size(launcher(test)).1;
            let sampler = Heights::start(launcher(test));
            if typed {
                type_into(launcher(test), "fi");
            } else {
                press(launcher(test), VK_BACK.0);
                press(launcher(test), VK_BACK.0);
            }
            let seen = fold_readings_while_up(test, cx, end).await;
            let heights = sampler.finish();
            let Some(seen) = seen else {
                away = true;
                break;
            };
            println!("compact fold to {end}: {seen:?}");
            assert!(
                seen.iter().all(|(at, _, _)| *at == top),
                "the top edge moved from {top}: {seen:?}"
            );
            // Read from a thread of its own every millisecond: several heights between the
            // ends, none a step of more than a quarter of the travel, and at least 90 ms from
            // leaving to reaching (the curve is 120 ms long).
            let (report, failed) = judged_fold(&heights, from, end);
            println!("{report}");
            assert!(
                failed.is_empty(),
                "the fold to {end} was not eased: {}\n{report}",
                failed.join("; ")
            );
        }
        let counted = test.core.launcher.went_away_count() - went;
        if !away && counted == 0 {
            break;
        }
        // The folds put the launcher away: let pass only a dismissal on another program's
        // window taking the keyboard.
        let dismissed: Vec<Blur> = blurs()
            .since(blurs_from)
            .into_iter()
            .filter(|one| one.dismissed == Some(true))
            .collect();
        let foreign_alone =
            guard_on && dismissed.len() as u64 == counted && dismissed.iter().all(Blur::foreign);
        assert!(
            foreign_alone && attempt < attempts,
            "the folds put the launcher away (attempt {attempt}, {counted} dismissal(s)): only \
             another program taking the keyboard may\nthe losses of the keyboard:\n{}\nthe \
             drain's last applied commands:\n{}",
            blurs_said(blurs_from),
            applied()
        );
        println!(
            "attempt {attempt}: another program took the keyboard during the folds, so they run \
             again:\n{}",
            blurs_said(blurs_from)
        );
        if shown(test) {
            toggle(test, cx).await;
            put_away(test, cx, "hidden before the folds run again").await;
        }
    }
    test.shell.resize_launcher(open_size);
    toggle(test, cx).await;
    put_away(test, cx, "hidden").await;
}

/// The paints the launcher has reported so far, for [`summoned`] after an earlier summon.
fn painted_so_far(test: &Case) -> usize {
    test.brain.painted.load(Ordering::SeqCst)
}

/// The client heights of the window `raw`, read from a thread of its own every millisecond on a
/// high-resolution waitable timer (a task of the case waits on the system tick, 15.6 ms, and
/// sees no step finer than that): each as (microseconds since the first, height).
struct Heights {
    stop: Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<Vec<(u128, i32)>>>,
}

impl Heights {
    /// Starts reading the heights of `raw`.
    fn start(raw: isize) -> Heights {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::{
            CreateWaitableTimerExW, SetWaitableTimer, WaitForSingleObject,
        };
        use windows::Win32::UI::WindowsAndMessaging::GetClientRect;
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ending = stop.clone();
        let thread = std::thread::spawn(move || {
            // CREATE_WAITABLE_TIMER_HIGH_RESOLUTION and TIMER_ALL_ACCESS.
            // SAFETY: a timer this thread owns and closes.
            let timer = unsafe { CreateWaitableTimerExW(None, PCWSTR::null(), 0x2, 0x1F_0003) }
                .expect("a high-resolution timer");
            let began = Instant::now();
            let mut seen = Vec::with_capacity(1024);
            while !ending.load(Ordering::SeqCst) {
                // One millisecond, relative (negative, in 100 ns).
                let due = -10_000i64;
                // SAFETY: the timer is this thread's own and `due` outlives the call.
                unsafe { SetWaitableTimer(timer, &due, 0, None, None, false) }
                    .expect("the timer is set");
                // SAFETY: waits on the timer above.
                unsafe { WaitForSingleObject(timer, 100) };
                let mut rect = windows::Win32::Foundation::RECT::default();
                // SAFETY: a local the call only writes into; a window that has gone fails.
                if unsafe { GetClientRect(hwnd(raw), &mut rect) }.is_ok() {
                    seen.push((began.elapsed().as_micros(), rect.bottom - rect.top));
                }
            }
            // SAFETY: the timer made above.
            let _ = unsafe { CloseHandle(timer) };
            seen
        });
        Heights {
            stop,
            thread: Some(thread),
        }
    }

    /// Stops reading and answers every reading.
    fn finish(mut self) -> Vec<(u128, i32)> {
        self.stop.store(true, Ordering::SeqCst);
        self.thread
            .take()
            .expect("the thread")
            .join()
            .expect("the sampler ends")
    }
}

/// What a fold `from` to `end` drew, read at `seen`: the report, and every check that failed.
/// Moving one way only; at least six heights strictly between the ends; no step between two
/// heights drawn above a quarter of the travel; at least 90 ms from the first height other than
/// `from` to the first at `end`.
fn judged_fold(seen: &[(u128, i32)], from: i32, end: i32) -> (String, Vec<String>) {
    let mut failed = Vec::new();
    let sign = (end - from).signum();
    // The heights in the order they were drawn, each once.
    let mut drawn: Vec<(u128, i32)> = Vec::new();
    for (at, height) in seen {
        if drawn.last().map(|(_, last)| *last) != Some(*height) {
            drawn.push((*at, *height));
        }
    }
    let heights: Vec<i32> = drawn.iter().map(|(_, height)| *height).collect();
    if heights.windows(2).any(|two| (two[1] - two[0]) * sign < 0) {
        failed.push(format!("the window turned back: {heights:?}"));
    }
    let between = heights
        .iter()
        .filter(|height| (**height - from) * sign > 0 && (end - **height) * sign > 0)
        .count();
    if between < 6 {
        failed.push(format!("only {between} heights between the ends"));
    }
    let travel = (end - from).abs();
    let steps: Vec<i32> = heights
        .windows(2)
        .map(|two| (two[1] - two[0]).abs())
        .collect();
    let widest = steps.iter().copied().max().unwrap_or(0);
    if widest * 4 > travel {
        failed.push(format!(
            "a step of {widest} px in a travel of {travel}, over a quarter"
        ));
    }
    let left = drawn.iter().find(|(_, height)| *height != from);
    let reached = drawn.iter().find(|(_, height)| *height == end);
    let took_ms = match (left, reached) {
        (Some(left), Some(reached)) => reached.0.saturating_sub(left.0) / 1000,
        _ => 0,
    };
    if took_ms < 90 {
        failed.push(format!("from leaving to reaching took {took_ms} ms"));
    }
    let report = format!(
        "fold {from} to {end}: {} heights drawn, {between} between the ends, widest step {widest} px of {travel}, {took_ms} ms from leaving to reaching: {drawn:?}",
        heights.len()
    );
    (report, failed)
}

/// The judgement is itself made to fail: a jump, the old 8 ms steps on a 15.6 ms tick, and a
/// fold that turns back each name what is wrong, and a frame-paced one is let through.
fn judge_the_judge() {
    let ramp = |steps: &[(u128, i32)]| -> Vec<(u128, i32)> {
        let mut seen = vec![(0u128, 61)];
        seen.extend_from_slice(steps);
        seen
    };
    let jump = ramp(&[(16_000, 475), (200_000, 475)]);
    let (_, failed) = judged_fold(&jump, 61, 475);
    assert!(
        failed.len() >= 3,
        "the judge let a jump through: {failed:?}"
    );
    // 61, 63, 334, 475 in 58 ms: the heights the first record of the old steps shows.
    let stepped = ramp(&[(15_600, 63), (31_200, 334), (62_400, 475)]);
    let (_, failed) = judged_fold(&stepped, 61, 475);
    assert!(
        failed.iter().any(|f| f.contains("heights between")),
        "the judge let the 15.6 ms steps through: {failed:?}"
    );
    let eased = ramp(&[
        (8_000, 130),
        (16_000, 200),
        (24_000, 260),
        (32_000, 315),
        (40_000, 360),
        (48_000, 395),
        (56_000, 420),
        (64_000, 440),
        (72_000, 455),
        (80_000, 464),
        (96_000, 470),
        (112_000, 474),
        (128_000, 475),
    ]);
    let (report, failed) = judged_fold(&eased, 61, 475);
    assert!(
        failed.is_empty(),
        "the judge failed an eased fold: {failed:?}\n{report}"
    );
}

/// Another program's window, made by the case: a PowerShell form with a title of its own, in its
/// own process, so nothing in it is Flashrail's. Ended when this is dropped, so a failed case
/// leaves none behind.
struct Foreign {
    child: std::process::Child,
    window: isize,
    /// The event a held form waits on before it shows itself ([`Foreign::held`]).
    show: Option<windows::Win32::Foundation::HANDLE>,
}

/// The form's title once it is on screen ([`Foreign::start`]).
const FOREIGN_TITLE: &str = "Flashrail real-window: another program";
/// A held form's title while it waits to be shown ([`Foreign::held`]).
const HELD_TITLE: &str = "Flashrail real-window: another program, held";

impl Foreign {
    /// Starts PowerShell with the form `script` makes, unseen but for the form.
    fn spawn(script: &str) -> std::process::Child {
        // CREATE_NO_WINDOW: the PowerShell console stays unseen; the form is the only window.
        let command = format!(
            "Add-Type -AssemblyName System.Windows.Forms; \
             $f = New-Object System.Windows.Forms.Form; \
             $f.StartPosition = 'Manual'; $f.Left = 60; $f.Top = 60; \
             $f.Width = 320; $f.Height = 200; {script}; [void]$f.ShowDialog()"
        );
        let mut spec = flashrail_core::helper::Spec::person("powershell.exe");
        spec.args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            command.as_str(),
        ])
        .stdin(flashrail_core::helper::Io::Null)
        .stdout(flashrail_core::helper::Io::Null)
        .stderr(flashrail_core::helper::Io::Null)
        .creation_flags(0x0800_0000);
        flashrail_core::helper::spawn_person(&spec).expect("PowerShell starts")
    }

    /// The top-level window titled `title`, waited for up to 30 s.
    async fn found(cx: &mut AsyncApp, title: &str) -> isize {
        let title = HSTRING::from(title);
        let mut found = 0isize;
        within(cx, 30, "the other program's window is made", |_| {
            // SAFETY: a lookup by title.
            found = unsafe { FindWindowW(None, PCWSTR(title.as_ptr())) }
                .map(|window| window.0 as isize)
                .unwrap_or(0);
            found != 0
        })
        .await;
        found
    }

    /// Starts the form and returns once it is on screen and in front, so no activation of its
    /// own is still on its way to a summon the case sends next ([`toggle`]). It takes its title
    /// only once shown (`Shown`): WinForms makes the window, titled, before it shows and activates
    /// it, so a title given at the start is found while the form's activation is still to come.
    async fn start(cx: &mut AsyncApp) -> Foreign {
        let child = Foreign::spawn(&format!("$f.Add_Shown({{ $f.Text = '{FOREIGN_TITLE}' }})"));
        let mut foreign = Foreign {
            child,
            window: 0,
            show: None,
        };
        foreign.window = Foreign::found(cx, FOREIGN_TITLE).await;
        flashrail_core::summon::force_foreground(hwnd(foreign.window));
        let form = foreign.window;
        within(cx, 10, "the other program's window is in front", |_| {
            foreground() == form
        })
        .await;
        foreign
    }

    /// Starts the form held: its window is made, titled [`HELD_TITLE`] and hidden, and it shows
    /// itself, and so takes the foreground, only once [`Foreign::show`] is called.
    async fn held(cx: &mut AsyncApp) -> Foreign {
        let name = format!(r"Local\FlashrailRealWindowShowHeld-{}", std::process::id());
        let wide = HSTRING::from(name.as_str());
        // SAFETY: a named manual-reset event, closed on drop.
        let show = unsafe {
            windows::Win32::System::Threading::CreateEventW(
                None,
                true,
                false,
                PCWSTR(wide.as_ptr()),
            )
        }
        .expect("the held form's event");
        let child = Foreign::spawn(&format!(
            "$f.Text = '{HELD_TITLE}'; \
             $e = [System.Threading.EventWaitHandle]::OpenExisting('{name}'); \
             $f.Add_HandleCreated({{ [void]$e.WaitOne(30000) }})"
        ));
        let mut foreign = Foreign {
            child,
            window: 0,
            show: Some(show),
        };
        foreign.window = Foreign::found(cx, HELD_TITLE).await;
        foreign
    }

    /// Lets a held form show itself.
    fn show(&self) {
        if let Some(event) = self.show {
            // SAFETY: the event `held` made.
            unsafe { windows::Win32::System::Threading::SetEvent(event) }
                .expect("the form is let go");
        }
    }
}

impl Drop for Foreign {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(event) = self.show.take() {
            // SAFETY: the event `held` made.
            let _ = unsafe { windows::Win32::Foundation::CloseHandle(event) };
        }
    }
}

/// With the blur guard keeping the window (`dismissOnBlur` off), a compact launcher with text
/// folds to its bar, the text kept, when another program takes the keyboard, and opens its
/// results again when the summon key brings it forward.
async fn a_compact_launcher_folds_back_when_another_program_takes_the_keyboard(
    test: &Case,
    cx: &mut AsyncApp,
) {
    use flashrail_core::launcher::{fold, place};
    until(cx, "the window is made", |_| launcher(test) != 0).await;
    let (open_size, _) = test.brain.appearance();
    test.shell.resize_launcher(compact_size(test, false));
    pause(cx, 100).await;
    toggle(test, cx).await;
    summoned(test, cx, 0).await;
    let dpi = place::window_dpi(launcher(test));
    let open = place::physical(open_size, dpi).1;
    let bar = fold::bar_at(dpi, open);
    type_into(launcher(test), "fi");
    fold_readings(test, cx, open).await;
    assert_eq!(field(cx).0, "fi");

    let foreign = Foreign::start(cx).await;
    flashrail_core::summon::force_foreground(hwnd(foreign.window));
    until(cx, "the other program is in front", |_| {
        foreground() == foreign.window
    })
    .await;
    let seen = fold_readings(test, cx, bar).await;
    println!("the fold to the bar when the keyboard went elsewhere: {seen:?}");
    assert!(
        shown(test),
        "the launcher was put away: the guard was to keep it"
    );
    assert_eq!(field(cx).0, "fi", "the text went with the fold");
    assert_eq!(client_size(launcher(test)).1, bar);
    assert!(
        !test.core.file_index.is_shown(),
        "a launcher kept up behind another program keeps the file index reading every change"
    );

    // The summon key brings it forward: the results open again over the same text.
    toggle_unfocused(test, cx).await;
    until(cx, "the summon key brings it forward", |_| {
        foreground() == launcher(test)
    })
    .await;
    let seen = fold_readings(test, cx, open).await;
    println!("the fold open again in front: {seen:?}");
    assert_eq!(field(cx).0, "fi");
    until(cx, "the keyboard back resumes the file index", |_| {
        test.core.file_index.is_shown()
    })
    .await;
    drop(foreign);

    test.shell.resize_launcher(open_size);
    toggle(test, cx).await;
    put_away(test, cx, "hidden").await;
}

/// The process's own CPU time, kernel and user, in milliseconds.
fn cpu_ms() -> u64 {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let (mut made, mut ended, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    // SAFETY: the pseudo-handle needs no closing; the four out-parameters are locals.
    unsafe {
        GetProcessTimes(
            GetCurrentProcess(),
            &mut made,
            &mut ended,
            &mut kernel,
            &mut user,
        )
    }
    .expect("the process times");
    let ticks =
        |time: FILETIME| (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
    (ticks(kernel) + ticks(user)) / 10_000
}

/// Twenty folds open and twenty closed of the compact launcher, after a warm-up of ten, come back
/// to where they began: read at rest before and after, by the cycle gate's rule
/// ([`crate::gate::judged`]: everything held as often, GPUI's task timings and the pool's GUI
/// workers attributed by thread, kernel handles by who made them), and the CPU time of a fold is
/// printed. Twenty catch
/// a kilobyte kept a fold forty times over a byte's difference; the folds take about 10 s and
/// the case about half a minute, a third of its harness bound (L1PASSB M13). The launcher is up
/// all that time, so the blur guard is off for it (`child`) and it is brought back in front when
/// another program has taken the keyboard ([`in_front_still`]). The allocation notes are armed
/// before the warm-up and kept at both readings, and a failure names every stack whose bytes
/// moved between them, the losses of the keyboard and the foreground's changes.
async fn twenty_folds_come_back_to_where_they_began(test: &Case, cx: &mut AsyncApp) {
    use flashrail_core::launcher::{fold, place};
    test.core
        .launcher
        .set_release_after(Duration::from_millis(200));
    until(cx, "the window is made", |_| launcher(test) != 0).await;
    test.platform.keep_no_calls();
    test.platform.set_open_windows(the_open_windows());
    let attributing = std::env::var("FLASHRAIL_CYCLE_ATTRIBUTE").as_deref() == Ok("1");
    // arc-swap's list of per-thread nodes filled before the first fold (`long::saturate`).
    let core = test.core;
    crate::long::saturate(&|| drop(core.registry.ranking()));
    let phase: Arc<Mutex<&'static str>> = Arc::new(Mutex::new("start"));
    if attributing {
        watch_the_process(phase.clone(), cx);
    }
    let at = |name: &'static str| *phase.lock().unwrap_or_else(|p| p.into_inner()) = name;
    let (open_size, _) = test.brain.appearance();
    // Asked before any reading: the ask runs a callback on the thread pool.
    let pool = crate::handles::pool_worker_place();
    test.shell.resize_launcher(compact_size(test, false));
    pause(cx, 100).await;
    toggle(test, cx).await;
    summoned(test, cx, 0).await;
    let dpi = place::window_dpi(launcher(test));
    let open = place::physical(open_size, dpi).1;
    let bar = fold::bar_at(dpi, open);
    at("warm-up");
    // Each allocation's stack is noted while it lives from before the warm-up, and what the notes
    // hold is kept at both readings, so any byte that moved between them is named by its stack.
    crate::notes::arm();
    // Every change of the foreground from here, for the failure's text: a fold case that another
    // program interrupted says so.
    let _watch = ForeignForeground::watch();
    // For attribution only: the kernel notes the stack of every handle opened from here on
    // (`FLASHRAIL_CYCLE_TRACE_HANDLES=1`; with it on, a bad handle anywhere is fatal).
    let tracing = std::env::var("FLASHRAIL_CYCLE_TRACE_HANDLES").as_deref() == Ok("1");
    if tracing {
        crate::handles::tracing::start();
    }
    // The warm-up: ten folds open and closed, each waited out.
    // Each fold is asked as the field's text is set, which is what the typing does to the view
    // and leaves no edit in the field's undo history (typed edits are kept, to 1,000, until a
    // hide: that is the field's, not the fold's).
    // Each open fold's rows (least, most) and how many opens had the field focused, in the
    // warm-up and in the twenty folds: the folds measured are the folds warmed up.
    let mut warm_seen = (usize::MAX, 0usize, 0usize);
    let mut fold_seen = (usize::MAX, 0usize, 0usize);
    let note_open = |seen: &mut (usize, usize, usize), cx: &mut AsyncApp| {
        let count = rows(cx).0.len();
        seen.0 = seen.0.min(count);
        seen.1 = seen.1.max(count);
        if field(cx).2 {
            seen.2 += 1;
        }
    };
    for _ in 0..10 {
        in_front_still(test, cx, "before a warm-up fold").await;
        on_view(cx, |view, window, cx| view.set_query("f", window, cx));
        fold_readings(test, cx, open).await;
        note_open(&mut warm_seen, cx);
        on_view(cx, |view, window, cx| view.set_query("", window, cx));
        fold_readings(test, cx, bar).await;
    }
    let mut readings: Vec<crate::gate::Reading> = Vec::with_capacity(2);
    let mut snapshots: Vec<crate::notes::Snapshot> = Vec::with_capacity(2);
    let mut traced = Vec::new();
    // What the process uses with the launcher up and nothing happening, per millisecond.
    at("idle");
    let idle_from = cpu_ms();
    pause(cx, 3_000).await;
    let idle_rate = cpu_ms().saturating_sub(idle_from) as f64 / 3_000.0;
    for round in [0u32, 40] {
        at(if round == 0 {
            "first reading"
        } else {
            "twenty folds"
        });
        in_front_still(
            test,
            cx,
            if round == 0 {
                "before the first reading"
            } else {
                "before the twenty folds"
            },
        )
        .await;
        if round == 40 {
            // The first reading blurred the field; the warm-up's folds ran with it focused, and
            // a fold with it unfocused lays out other lines, which grew GPUI's line layout cache
            // once inside the twenty folds (+700 B in 4 of 28 runs, C-r).
            on_view(cx, |view, window, cx| view.take_keyboard(window, cx));
            let cpu_before = cpu_ms();
            let began = Instant::now();
            for _ in 0..20 {
                in_front_still(test, cx, "before a fold").await;
                on_view(cx, |view, window, cx| view.set_query("f", window, cx));
                fold_readings(test, cx, open).await;
                note_open(&mut fold_seen, cx);
                on_view(cx, |view, window, cx| view.set_query("", window, cx));
                fold_readings(test, cx, bar).await;
            }
            let took = began.elapsed();
            assert!(
                (fold_seen.0, fold_seen.1) == (warm_seen.0, warm_seen.1)
                    && warm_seen.2 == 10
                    && fold_seen.2 == 20,
                "the twenty folds ran in a state the warm-up did not: each open's rows (least, \
                 most) and how many opens had the field focused, warm-up {warm_seen:?}, twenty \
                 folds {fold_seen:?}"
            );
            let cpu = cpu_ms().saturating_sub(cpu_before);
            let net = cpu as f64 - idle_rate * took.as_millis() as f64;
            println!(
                "40 folds (20 open, 20 closed) took {} ms of wall time and {cpu} ms of this process's CPU; at rest it uses {idle_rate:.3} ms of CPU a millisecond, so {:.2} ms of CPU a fold beyond it ({:.2} ms a fold with the waits between them)",
                took.as_millis(),
                net / 40.0,
                cpu as f64 / 40.0
            );
        }
        at(if round == 0 {
            "first reading"
        } else {
            "second reading"
        });
        in_front_still(
            test,
            cx,
            if round == 0 {
                "at the first reading"
            } else {
                "after the twenty folds"
            },
        )
        .await;
        // The field lets go of the keyboard, so no caret blinks in the frame left standing: the
        // last frame's own allocations (its scene, its text layout) are the same at both readings.
        on_view(cx, |_, window, cx| window.blur(cx));
        pause(cx, 700).await;
        let (bytes, handles) = at_rest(test, cx).await;
        readings.push(reading(test, round, bytes, &handles, cx));
        snapshots.push(crate::notes::own(crate::notes::snapshot));
        if tracing && round == 0 {
            traced = crate::notes::own(crate::handles::tracing::still_open);
        }
    }
    // Every stack whose bytes differ between the two readings, smallest change first.
    let mut moved = String::new();
    if let [first, .., last] = snapshots.as_slice() {
        let changes = crate::notes::changes(first, last);
        moved.push_str(&format!(
            "between the two readings {} stacks hold other bytes:\n",
            changes.len()
        ));
        for (bytes, count, frames) in &changes {
            moved.push_str(&format!(
                "  {bytes:+} B ({count:+} allocations) from {}\n",
                frames
                    .iter()
                    .take(14)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" < ")
            ));
        }
    }
    if tracing {
        for (what, from) in [("the start", Vec::new()), ("the first reading", traced)] {
            println!(
                "kernel handles opened since {what} and still open:\n  {}",
                crate::handles::opened_since(&from, &crate::symbols::named).join("\n  ")
            );
        }
    }
    // Every reading holds as many live bytes as the first, GPUI's task timings attributed by its
    // own registry. (Each close of the results removed a selected row, and accesskit_windows
    // 0.34.0 left that row's platform node held by UI Automation, 152 B a close, until
    // vendor/accesskit.json's A1 disconnected it.) The kernel handles are judged by who made
    // them ([`crate::gate`]).
    let (groups, dropped) = crate::notes::live();
    let notes = crate::notes::lines(&groups, 12);
    let (report, failed) = crate::gate::judged(&readings, &pool);
    println!(
        "{report}{moved}allocations still live from the warm-up on ({dropped} not noted):\n  {}",
        notes.join("\n  ")
    );
    assert!(
        failed.is_empty(),
        "twenty folds came back changed: {}\n{report}{moved}live allocations by stack: \
         {notes:?}\nthe last losses of the keyboard:\n{}\nthe foreground's last changes:\n{}",
        failed.join("; "),
        blurs_said(0),
        ForeignForeground::said()
    );
    hooks_out();
    test.shell.resize_launcher(open_size);
    toggle(test, cx).await;
    put_away(test, cx, "hidden").await;
}

/// Whether the launcher folded to its bar because a window that is not Flashrail's has the
/// keyboard (the blur guard kept it).
fn is_away(cx: &mut AsyncApp) -> bool {
    let windows = cx.update(|cx| cx.windows());
    for window in windows {
        let read = window.update(cx, |_, _, cx| {
            current(cx).map(|view| view.read(cx).is_away())
        });
        if let Ok(Some(away)) = read {
            return away;
        }
    }
    false
}

/// The launcher is shown, has the keyboard and shows its results again. A case that keeps the
/// launcher up for over a minute finds another program take the keyboard meanwhile now and then
/// (a RemoteApp window of the person's remote session did, 2026-11-22): the blur guard is off for
/// it, so the launcher stays and folds to its bar, and this brings it back in front, waiting the
/// other program out, before the case goes on. A launcher that was put away is a failure that
/// names who took the keyboard.
async fn in_front_still(test: &Case, cx: &mut AsyncApp, when: &str) {
    assert!(
        shown(test),
        "{when}: the launcher was put away; the keyboard is with {}\nthe last losses of the \
         keyboard:\n{}\nthe foreground's last changes:\n{}",
        crate::front::holder(),
        blurs_said(0),
        ForeignForeground::said()
    );
    if foreground() != launcher(test) {
        let holder = crate::front::holder();
        // Only another program's window is forgiven: this process's own holding the keyboard
        // is the regression the cases exist to catch (CB2B m3).
        assert!(
            holder.forgivable(std::process::id(), test.other),
            "{when}: the keyboard went to {holder}, one of this process's own windows\nthe \
             drain's last applied commands:\n{}",
            applied()
        );
        println!("{when}: the keyboard went to {holder}; the launcher is brought back in front");
        in_front(launcher(test), cx).await;
    }
    until(
        cx,
        &format!("{when}: the launcher opens its results again"),
        |cx| !is_away(cx),
    )
    .await;
}

/// For attribution only (`FLASHRAIL_CYCLE_ATTRIBUTE=1`): every 100 ms, what moved in the process
/// and when, against the phase the case is in. A change in the process's GDI and USER counts and
/// in the kernel's events and completion ports, with the session's USER objects by type at that
/// moment; each thread that begins, with where it began, and each that ends; whether a UI
/// Automation client is listening; and the windows that come and go.
fn watch_the_process(phase: Arc<Mutex<&'static str>>, cx: &mut AsyncApp) {
    let began = Instant::now();
    let said = move || *phase.lock().unwrap_or_else(|p| p.into_inner());
    cx.spawn(async move |cx: &mut AsyncApp| {
        let mut known: Vec<u32> = Vec::new();
        let mut alive: Vec<u32> = Vec::new();
        let mut seen = (0u32, 0u32, 0usize, 0usize);
        let mut last_windows: Vec<String> = Vec::new();
        let mut was_listening = false;
        let mut last_table = crate::handles::user_types();
        loop {
            let process = flashrail_core::resources::process();
            let types = crate::handles::by_type();
            let now = (
                process.gdi_objects,
                process.user_objects,
                types.get("Event").copied().unwrap_or(0),
                types.get("IoCompletion").copied().unwrap_or(0),
            );
            let table = crate::handles::user_types();
            if now != seen {
                let moved: Vec<String> = table
                    .keys()
                    .chain(last_table.keys())
                    .collect::<std::collections::BTreeSet<_>>()
                    .into_iter()
                    .filter_map(|kind| {
                        let (was, is) = (
                            last_table.get(kind).copied().unwrap_or(0) as i64,
                            table.get(kind).copied().unwrap_or(0) as i64,
                        );
                        (was != is).then(|| format!("type {kind}: {:+}", is - was))
                    })
                    .collect();
                println!("the session's USER objects moved by {moved:?} since the tick before");
                seen = now;
                println!(
                    "handles at {} ms, phase {:?}: GDI {}, USER {}, Event {}, IoCompletion {}",
                    began.elapsed().as_millis(),
                    said(),
                    now.0,
                    now.1,
                    now.2,
                    now.3
                );
            }
            last_table = table;
            let listed = crate::handles::threads();
            let first = known.is_empty();
            for (tid, name, own) in &listed {
                if !known.contains(tid) {
                    known.push(*tid);
                    if !first {
                        println!(
                            "thread {tid} ({name:?}, {}) first seen at {} ms, phase {:?}, began in {:?}",
                            if *own { "Flashrail's" } else { "outside" },
                            began.elapsed().as_millis(),
                            said(),
                            crate::handles::began_in(*tid)
                        );
                    }
                }
            }
            for gone in alive.iter().filter(|tid| !listed.iter().any(|(t, _, _)| t == *tid)) {
                println!(
                    "thread {gone} ended at {} ms, phase {:?}",
                    began.elapsed().as_millis(),
                    said()
                );
            }
            alive = listed.iter().map(|(tid, _, _)| *tid).collect();
            // SAFETY: a question with no arguments.
            let listening =
                unsafe { windows::Win32::UI::Accessibility::UiaClientsAreListening() }.as_bool();
            if listening != was_listening {
                println!(
                    "UI Automation clients listening: {listening}, at {} ms, phase {:?}",
                    began.elapsed().as_millis(),
                    said()
                );
                was_listening = listening;
            }
            let windows = crate::census::windows();
            if windows != last_windows {
                if !last_windows.is_empty() {
                    println!(
                        "windows at {} ms, phase {:?}: came {:?}, went {:?}",
                        began.elapsed().as_millis(),
                        said(),
                        windows.iter().filter(|w| !last_windows.contains(w)).collect::<Vec<_>>(),
                        last_windows.iter().filter(|w| !windows.contains(w)).collect::<Vec<_>>()
                    );
                }
                last_windows = windows;
            }
            pause(cx, 100).await;
        }
    })
    .detach();
}

/// With `hotkey.selectQueryOnSummon` off, a summon leaves the query as it was, caret at its end.
async fn a_summon_keeps_the_query_unselected_when_asked(test: &Case, cx: &mut AsyncApp) {
    toggle(test, cx).await;
    summoned(test, cx, 0).await;
    type_into(launcher(test), "fi");
    until(cx, "the text reaches the field", |cx| field(cx).0 == "fi").await;
    toggle(test, cx).await;
    put_away(test, cx, "hidden").await;
    toggle(test, cx).await;
    until(cx, "the launcher is shown", |_| shown(test)).await;
    until(cx, "the launcher is in front", |_| {
        foreground() == launcher(test)
    })
    .await;
    until(cx, "the paint is reported", |_| {
        test.brain.painted.load(Ordering::SeqCst) > 1
    })
    .await;
    let (query, selection, focused) = field(cx);
    assert!(focused, "the field does not have the keyboard");
    assert_eq!(query, "fi");
    assert_eq!(
        selection,
        2..2,
        "the summon selected the query against the preference"
    );
}

/// A key a fixture holds: its name, its virtual key in the layout it is pressed on, the
/// modifiers held, and whether it follows the key before it with nothing between (the key after
/// a dead key, which makes one character with it).
#[derive(Clone, Copy)]
pub struct Press {
    pub name: &'static str,
    pub vk: u16,
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    /// The right Alt with the left Ctrl, as Windows gives AltGr.
    pub altgr: bool,
    pub follows: bool,
}

const fn key(name: &'static str, vk: u16) -> Press {
    Press {
        name,
        vk,
        shift: false,
        ctrl: false,
        alt: false,
        altgr: false,
        follows: false,
    }
}

impl Press {
    const fn shift(mut self) -> Press {
        self.shift = true;
        self
    }
    const fn ctrl(mut self) -> Press {
        self.ctrl = true;
        self
    }
    const fn alt(mut self) -> Press {
        self.alt = true;
        self
    }
    const fn altgr(mut self) -> Press {
        self.altgr = true;
        self
    }
    const fn follows(mut self) -> Press {
        self.follows = true;
        self
    }
}

/// The keys the US fixtures hold.
pub const KEYSTROKES: &[Press] = &[
    key("a", 0x41),
    key("shift-a", 0x41).shift(),
    key("space", 0x20),
    key("enter", 0x0D),
    key("escape", 0x1B),
    key("down", 0x28),
    key("home", 0x24),
    key("f5", 0x74),
    key("shift-f10", 0x79).shift(),
    key("ctrl-f", 0x46).ctrl(),
    key("ctrl-shift-i", 0x49).shift().ctrl(),
    key("ctrl-comma", 0xBC).ctrl(),
    key("ctrl-3", 0x33).ctrl(),
    key("ctrl-space", 0x20).ctrl(),
    key("shift-1", 0x31).shift(),
    key("ctrl-shift-slash", 0xBF).shift().ctrl(),
    key("alt-left", 0x25).alt(),
    key("alt-shift-left", 0x25).shift().alt(),
    key("alt-space", 0x20).alt(),
    key("alt-shift-comma", 0xBC).shift().alt(),
    key("alt-shift-period", 0xBE).shift().alt(),
];

/// The keys the German fixtures hold, by the German layout's virtual keys: Z and Y swapped, the
/// umlauts and sharp s, a shifted digit, AltGr's characters, both dead keys with the letter
/// after each, and the chords a German keyboard reaches Flashrail's keys with. None of them puts the
/// launcher away.
pub const GERMAN_KEYSTROKES: &[Press] = &[
    key("de-z", 0x5A),
    key("de-y", 0x59),
    key("de-ue", 0xBA),
    key("de-shift-ue", 0xBA).shift(),
    key("de-ss", 0xDB),
    key("de-shift-ss", 0xDB).shift(),
    key("de-shift-7", 0x37).shift(),
    key("de-altgr-q", 0x51).altgr(),
    key("de-altgr-e", 0x45).altgr(),
    key("de-altgr-7", 0x37).altgr(),
    key("de-altgr-ss", 0xDB).altgr(),
    key("de-altgr-plus", 0xBB).altgr(),
    key("de-altgr-less", 0xE2).altgr(),
    key("de-circumflex", 0xDC),
    key("de-circumflex-e", 0x45).follows(),
    key("de-acute", 0xDD),
    key("de-acute-e", 0x45).follows(),
    key("de-ctrl-comma", 0xBC).ctrl(),
    key("de-ctrl-shift-7", 0x37).shift().ctrl(),
];

/// Every keystroke of [`KEYSTROKES`], on the US layout, as `record` takes them; written to
/// `FLASHRAIL_KEYSTROKES_OUT` when it is set (`npm run fixtures:keystrokes`), otherwise each must
/// match the committed fixture.
async fn record_keystrokes(test: &Case, cx: &mut AsyncApp) {
    // The US layout for this run, whatever the session's own is: loaded and noted unless the
    // session holds it, and unloaded after.
    let (us, held) = crate::layouts::load_for_run(crate::layouts::US);
    toggle(test, cx).await;
    summoned(test, cx, 0).await;
    let typing = crate::layouts::activate(us);
    let entries = record(test, cx, KEYSTROKES, false).await;
    crate::layouts::activate(typing);
    if !held {
        crate::layouts::unload_after_run(us).expect("the US layout is unloaded");
    }
    let committed: serde_json::Value = serde_json::from_str(include_str!(
        "../../../flashrail-core/tests/fixtures/keystrokes/en-US.json"
    ))
    .expect("the committed fixture");
    fixture(entries, Some(committed));
}

/// The German layout's keys, as `record` takes them, with what the field then held. The layout
/// is loaded for this run, made the one this thread types with, and unloaded after (unless the
/// session held it already); the session's layouts must then read as they did. The parent puts
/// them back if this run does not.
async fn record_german_keystrokes(test: &Case, cx: &mut AsyncApp) {
    let before = crate::layouts::list();
    let (german, held) = crate::layouts::load_for_run(crate::layouts::GERMAN);
    println!(
        "record_german_keystrokes: the session's layouts {before:x?}; German {german:#x}, \
         held before: {held}"
    );
    toggle(test, cx).await;
    summoned(test, cx, 0).await;
    let typing = crate::layouts::activate(german);
    let entries = record(test, cx, GERMAN_KEYSTROKES, true).await;
    crate::layouts::activate(typing);
    if !held {
        crate::layouts::unload_after_run(german).expect("the German layout is unloaded");
    }
    assert_eq!(
        crate::layouts::list(),
        before,
        "the session's layouts after the run"
    );
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../flashrail-core/tests/fixtures/keystrokes/de-DE.json"
    );
    let committed = std::fs::read_to_string(path)
        .ok()
        .map(|text| serde_json::from_str(&text).expect("the committed fixture"));
    fixture(entries, committed);
}

/// Writes the fixture to `FLASHRAIL_KEYSTROKES_OUT` when it is set; otherwise it must be `committed`.
fn fixture(entries: Vec<serde_json::Value>, committed: Option<serde_json::Value>) {
    let count = entries.len();
    let fixture = serde_json::json!({
        "gpui": flashrail_core::launcher::keys::fixture_hash(include_bytes!("../../../../vendor/gpui.json")),
        "keys": entries,
    });
    match std::env::var_os("FLASHRAIL_KEYSTROKES_OUT") {
        Some(out) => {
            let text = serde_json::to_string_pretty(&fixture).expect("the fixture") + "\n";
            std::fs::write(&out, text).expect("the fixture is written");
            println!(
                "keystrokes: wrote {count} keys to {}",
                out.to_string_lossy()
            );
        }
        None => assert_eq!(
            committed,
            Some(fixture),
            "Windows or GPUI now gives these keys otherwise: re-run `npm run fixtures:keystrokes`"
        ),
    }
}

/// Each of `keys` pressed into the launcher's window with its modifiers set in this thread's
/// keyboard state, as Windows and GPUI give it to the key table, read by an interceptor of the
/// case's own. With `typed`, the field is emptied before each key that does not follow the one
/// before, and what it holds after the key is kept with it; without, the launcher is put away
/// and summoned again between keys, so whatever a key did is undone.
async fn record(
    test: &Case,
    cx: &mut AsyncApp,
    keys: &[Press],
    typed: bool,
) -> Vec<serde_json::Value> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        MapVirtualKeyW, SetKeyboardState, MAPVK_VK_TO_VSC, VK_CONTROL, VK_LCONTROL, VK_LMENU,
        VK_LSHIFT, VK_MENU, VK_RMENU, VK_SHIFT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{WM_SYSKEYDOWN, WM_SYSKEYUP};
    let seen: Arc<Mutex<Vec<flashrail_core::launcher::keys::RawKey>>> = Arc::default();
    let into = seen.clone();
    let _recorder = cx.update(|cx| {
        cx.intercept_keystrokes(move |event, _, _| {
            into.lock()
                .unwrap()
                .push(flashrail_native::ui::launcher::raw_key(event));
        })
    });
    let raw = launcher(test);
    let mut entries = Vec::new();
    for press in keys {
        let name = press.name;
        if typed && !press.follows {
            on_view(cx, |view, window, cx| view.set_query("", window, cx));
            until(cx, "the field is emptied", |cx| field(cx).0.is_empty()).await;
        }
        let mut state = [0u8; 256];
        for (on, held) in [
            (press.shift, &[VK_SHIFT, VK_LSHIFT][..]),
            (press.ctrl, &[VK_CONTROL, VK_LCONTROL]),
            (press.alt, &[VK_MENU, VK_LMENU]),
            (press.altgr, &[VK_CONTROL, VK_LCONTROL, VK_MENU, VK_RMENU]),
        ] {
            if on {
                for one in held {
                    state[one.0 as usize] = 0x80;
                }
            }
        }
        // SAFETY: this thread's keyboard state, from a buffer this frame owns.
        unsafe { SetKeyboardState(&state) }.expect("the modifiers are set");
        // SAFETY: a read of the thread's layout's scan code for a key.
        let scan = unsafe { MapVirtualKeyW(press.vk as u32, MAPVK_VK_TO_VSC) };
        // Alt alone makes a system key; with Ctrl (AltGr is both) it is an ordinary one.
        let system = press.alt && !press.ctrl && !press.altgr;
        let context: u32 = if system { 1 << 29 } else { 0 };
        let (down, up) = if system {
            (WM_SYSKEYDOWN, WM_SYSKEYUP)
        } else {
            (WM_KEYDOWN, WM_KEYUP)
        };
        let before = seen.lock().unwrap().len();
        // SAFETY: posts to a window of this process.
        unsafe {
            PostMessageW(
                Some(hwnd(raw)),
                down,
                WPARAM(press.vk as usize),
                LPARAM((1 | (scan << 16) | context) as i32 as isize),
            )
            .expect("the key is posted");
        }
        within(cx, 5, &format!("{name} reaches the key table"), |_| {
            seen.lock().unwrap().len() > before
        })
        .await;
        // SAFETY: posts to a window of this process.
        unsafe {
            PostMessageW(
                Some(hwnd(raw)),
                up,
                WPARAM(press.vk as usize),
                LPARAM((1 | (scan << 16) | context | (3u32 << 30)) as i32 as isize),
            )
            .expect("the key is let go");
        }
        pause(cx, 50).await;
        // SAFETY: as above, every key let go.
        unsafe { SetKeyboardState(&[0u8; 256]) }.expect("the modifiers are cleared");
        let key = seen.lock().unwrap()[before].clone();
        let input = flashrail_core::launcher::keys::adapt(&key);
        if typed {
            let held = field(cx).0;
            entries.push(
                serde_json::json!({ "name": name, "raw": key, "input": input, "typed": held }),
            );
        } else {
            entries.push(serde_json::json!({ "name": name, "raw": key, "input": input }));
            // Whatever the key did is undone, so the next starts from the same place.
            drop(flashrail_core::summon::dismiss(test.core, Dismiss::Restore));
            put_away(test, cx, "hidden between keys").await;
            toggle(test, cx).await;
            summoned(test, cx, test.summons.load(Ordering::SeqCst) - 1).await;
        }
    }
    entries
}

/// A panic in an async callback of the launcher's (a search's answer, polled on the UI thread)
/// takes the caught path: the brain stopped and the process ended with 76, never 101.
async fn a_panic_in_a_search_answer_ends_with_76(test: &Case, cx: &mut AsyncApp) {
    toggle(test, cx).await;
    summoned(test, cx, 0).await;
    type_into(launcher(test), "panic!");
    pause(cx, 10_000).await;
    panic!("the panic did not end the app");
}

/// A resize while the launcher is up reaches GPUI: once the window has its new size, the
/// frame drawn next is laid out at it. A resize made while GPUI's app is borrowed loses
/// GPUI's resize callback, and the view goes on drawing at the old size.
async fn a_resize_draws_its_first_frame_at_the_new_size(test: &Case, cx: &mut AsyncApp) {
    use flashrail_core::launcher::place::{physical, window_dpi};
    toggle(test, cx).await;
    summoned(test, cx, 0).await;
    let (size, _) = test.brain.appearance();
    let bigger = flashrail_core::presenter::LauncherSize {
        width: size.width + 40.0,
        height: size.height + 60.0,
        ..size
    };
    let want = physical(bigger, window_dpi(launcher(test)));
    test.shell.resize_launcher(bigger);
    until(cx, "the window takes its new size", |_| {
        client_size(launcher(test)) == want
    })
    .await;
    let seen = std::rc::Rc::new(std::cell::Cell::new(None));
    let window = cx.update(|cx| cx.windows())[0];
    window
        .update(cx, |_, window, _| {
            let seen = seen.clone();
            window.on_next_frame(move |window, _| {
                let drawn = window.viewport_size();
                seen.set(Some((f32::from(drawn.width), f32::from(drawn.height))));
            });
            window.refresh();
        })
        .expect("the launcher's window can be updated");
    until(cx, "a frame is drawn", |_| seen.get().is_some()).await;
    let (width, height) = seen.get().unwrap_or_default();
    assert!(
        (width - bigger.width as f32).abs() < 0.5 && (height - bigger.height as f32).abs() < 0.5,
        "the frame after the resize was laid out at {width} x {height}, not {} x {}",
        bigger.width,
        bigger.height
    );
}

/// Commands the drain meets while GPUI is busy with the window are kept at the head of its
/// queue and applied once each, in order, once the window can be updated again. Here a
/// message loop inside a frame callback (the window procedure's, holding GPUI's app, as a
/// modal loop of Windows' inside one would) runs the drain's wake, so the drain meets the
/// window busy. A loop inside a task would not: GPUI posts no wake while a task runs.
async fn commands_met_while_the_window_is_busy(test: &Case, cx: &mut AsyncApp) {
    // Shown, so it draws frames.
    toggle(test, cx).await;
    summoned(test, cx, 0).await;
    let applied: Arc<Mutex<Vec<&'static str>>> = Arc::default();
    let during: Arc<Mutex<Option<Vec<&'static str>>>> = Arc::default();
    let window = cx.update(|cx| cx.windows())[0];
    let (shell, applied_in, during_in) = (test.shell.clone(), applied.clone(), during.clone());
    window
        .update(cx, move |_, window, _| {
            window.on_next_frame(move |_, _| {
                for name in ["first", "second"] {
                    let applied = applied_in.clone();
                    shell.run_on_main(Box::new(move || applied.lock().unwrap().push(name)));
                }
                let until = Instant::now() + Duration::from_millis(300);
                while Instant::now() < until {
                    crate::front::pump();
                    std::thread::sleep(Duration::from_millis(5));
                }
                *during_in.lock().unwrap() = Some(applied_in.lock().unwrap().clone());
            });
            window.refresh();
        })
        .expect("the launcher's window can be updated");
    until(cx, "the frame callback ran", |_| {
        during.lock().unwrap().is_some()
    })
    .await;
    let during = during.lock().unwrap().clone().unwrap_or_default();
    assert!(
        during.is_empty(),
        "a command was applied while the window was busy: {during:?}"
    );
    until(cx, "both commands are applied", |_| {
        applied.lock().unwrap().len() >= 2
    })
    .await;
    pause(cx, 200).await;
    assert_eq!(*applied.lock().unwrap(), ["first", "second"]);
}

/// The query whose row's icon panics when the list's drawing asks for it.
const RENDER_PANIC: &str = "renderpanic!";
/// The query whose search panics when the field's change observer asks for it.
const OBSERVER_PANIC: &str = "observerpanic!";

/// A panic in the launcher's render, or in the field's change observer, ends the app with
/// 76: `query` typed makes the brain panic on the UI thread inside that callback.
async fn a_panic_typed(test: &Case, cx: &mut AsyncApp, query: &str) {
    toggle(test, cx).await;
    summoned(test, cx, 0).await;
    type_into(launcher(test), query);
    pause(cx, 10_000).await;
    panic!("the panic did not end the app");
}

/// A panic in a command the drain applies ends the app with 76.
async fn a_panic_in_a_drained_command(test: &Case, cx: &mut AsyncApp) {
    until(cx, "the window is made", |_| launcher(test) != 0).await;
    test.shell.run_on_main(Box::new(|| {
        panic!("on purpose: a job the drain runs that panics")
    }));
    pause(cx, 10_000).await;
    panic!("the panic did not end the app");
}

/// Enter on the calculator's answer copies the answer, through the brain's own Enter for an
/// answer row (its copy action), not the index's launch, which knows no such row.
async fn enter_on_an_answer_copies_it(test: &Case, cx: &mut AsyncApp) {
    toggle(test, cx).await;
    summoned(test, cx, 0).await;
    type_into(launcher(test), "2+2");
    until(cx, "the answer row is drawn", |cx| {
        rows(cx).0 == ["answer:2+2"] && field(cx).0 == "2+2"
    })
    .await;
    press(launcher(test), VK_RETURN.0);
    within(cx, 10, "Enter copies the answer", |_| {
        test.platform.clipboard().text.as_deref() == Some("4")
    })
    .await;
    assert_eq!(
        test.brain.opened.lock().unwrap().as_slice(),
        [("answer:2+2".to_string(), "2+2".to_string())]
    );
}

/// The child half of `uia::the_launcher_is_read_and_heard_through_ui_automation`: the root list
/// up until the client has read it and listens, then nothing found for "zqx", then the clipboard
/// history's Enter, which the native launcher names in place of the list.
async fn read_and_heard(test: &Case, cx: &mut AsyncApp) {
    let dir = PathBuf::from(std::env::var_os(crate::uia::DIR_VARIABLE).expect("the case's folder"));
    toggle(test, cx).await;
    summoned(test, cx, 0).await;
    until(cx, "the root rows are drawn", |cx| rows(cx).0.len() > 1).await;
    std::fs::write(dir.join("hwnd.txt"), launcher(test).to_string()).unwrap();
    within(cx, 60, "the client listens", |_| {
        dir.join("ready.txt").exists()
    })
    .await;
    type_into(launcher(test), "zqx");
    until(cx, "nothing is found for zqx", |cx| {
        field(cx).0 == "zqx" && rows(cx).0.is_empty()
    })
    .await;
    pause(cx, 1000).await;
    for _ in 0..3 {
        press(launcher(test), VK_BACK.0);
    }
    type_into(launcher(test), "clip");
    until(cx, "the clipboard history's row is drawn", |cx| {
        field(cx).0 == "clip" && rows(cx).0 == ["builtin:clipboard"]
    })
    .await;
    press(launcher(test), VK_RETURN.0);
    pause(cx, 1000).await;
    std::fs::write(dir.join("done.txt"), "1").unwrap();
}

/// A character typed while the field has let go of the keyboard goes into it once: the key's
/// own message is taken by the table, and the character message after it, which Windows makes
/// of every key it translates, does not type it a second time.
async fn typing_into_an_unfocused_field_types_once(test: &Case, cx: &mut AsyncApp) {
    // The field's keyboard is GPUI's, and this case is about it alone: losing the foreground
    // would put the launcher away and take the focus off the field, whoever took it. Another
    // program can take the foreground at any moment, so the case does not dismiss on it, and
    // takes the foreground itself during the pause to show that it holds.
    test.core.dismiss_on_blur.set(false);
    toggle(test, cx).await;
    summoned(test, cx, 0).await;
    let windows = cx.update(|cx| cx.windows());
    for window in windows {
        let _ = window.update(cx, |_, window, cx| window.blur(cx));
    }
    until(cx, "the field lets go of the keyboard", |cx| !field(cx).2).await;
    let raw = launcher(test);
    // SAFETY: posts to a window of this process: A's key, then its character, as
    // TranslateMessage makes it.
    unsafe {
        PostMessageW(
            Some(hwnd(raw)),
            WM_KEYDOWN,
            WPARAM(0x41),
            LPARAM(0x001E_0001),
        )
        .expect("the key is posted");
        PostMessageW(Some(hwnd(raw)), WM_CHAR, WPARAM(0x61), LPARAM(0x001E_0001))
            .expect("the character is posted");
        PostMessageW(
            Some(hwnd(raw)),
            WM_KEYUP,
            WPARAM(0x41),
            LPARAM(0xC01E_0001u32 as i32 as isize),
        )
        .expect("the key is let go");
    }
    until(cx, "the character reaches the field", |cx| {
        !field(cx).0.is_empty()
    })
    .await;
    flashrail_core::summon::force_foreground(hwnd(test.other));
    until(cx, "another window takes the foreground", |_| {
        foreground() == test.other
    })
    .await;
    pause(cx, 300).await;
    assert!(
        shown(test),
        "the launcher was put away when another window took the foreground"
    );
    let (text, _, focused) = field(cx);
    assert_eq!(
        text, "a",
        "one key typed into the unfocused field gave {text:?}"
    );
    assert!(
        focused,
        "the field did not take the keyboard back ({} is in front; input from the keyboard or \
         mouse reached this session during the case: {})",
        crate::front::holder(),
        last_input() != test.input_at
    );
}

/// The tray menu closes, choosing nothing, when the keyboard goes to another window.
async fn the_tray_menu_closes_when_the_keyboard_goes_elsewhere(test: &Case, cx: &mut AsyncApp) {
    until(cx, "the window is made", |_| launcher(test) != 0).await;
    test.shell.tray_menu((400, 400));
    until(cx, "the menu is up", |_| tray_menu() != 0).await;
    flashrail_core::summon::force_foreground(hwnd(test.other));
    within(
        cx,
        1,
        "the menu closes when the keyboard goes elsewhere",
        |_| tray_menu() == 0,
    )
    .await;
    pause(cx, 200).await;
    assert!(!shown(test), "closing the menu chose Open Flashrail");
}

/// The tray menu over a shown launcher, then another program: the menu, one of Flashrail's own
/// windows, leaves the launcher up; the keyboard then going from the menu to another program's
/// window puts the launcher away exactly once, as if the person had left the launcher itself,
/// and the keyboard stays where it went (D248 c).
async fn the_tray_menu_then_another_program_puts_the_launcher_away(test: &Case, cx: &mut AsyncApp) {
    let foreign = Foreign::start(cx).await;
    let _watch = ForeignForeground::watch();
    toggle(test, cx).await;
    summoned(test, cx, 0).await;
    let before = test.core.launcher.went_away_count();
    let asked = Instant::now();
    test.shell.tray_menu((400, 400));
    until(cx, "the menu is up", |_| tray_menu() != 0).await;
    // The menu taking the keyboard is the launcher's own loss (`WM_ACTIVATE`): the drain judges
    // it, with the menu in front, before the keyboard moves on.
    until(
        cx,
        "the drain applies the blur of the menu taking the keyboard",
        |_| {
            test.shell
                .applied()
                .iter()
                .any(|step| step.command == "blur" && step.at >= asked)
        },
    )
    .await;
    pause(cx, 400).await;
    assert!(
        shown(test) && test.core.launcher.went_away_count() == before,
        "the tray menu taking the keyboard put the launcher away\nthe last losses of the \
         keyboard:\n{}\nthe foreground's last changes:\n{}",
        blurs_said(0),
        ForeignForeground::said()
    );
    flashrail_core::summon::force_foreground(hwnd(foreign.window));
    within(
        cx,
        1,
        "the menu closes when another program takes the keyboard",
        |_| tray_menu() == 0,
    )
    .await;
    let started = Instant::now();
    while shown(test) {
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the launcher stayed up behind another program after its tray menu lost \
             the keyboard to it\nthe last losses of the keyboard:\n{}\nthe foreground's last \
             changes:\n{}",
            blurs_said(0),
            ForeignForeground::said()
        );
        pause(cx, 20).await;
    }
    pause(cx, 200).await;
    assert_eq!(
        test.core.launcher.went_away_count() - before,
        1,
        "the loss of the keyboard from the tray menu to another program was not one dismissal"
    );
    assert_eq!(
        foreground(),
        foreign.window,
        "the keyboard was taken back from where it went"
    );
    drop(foreign);
}

/// A launch the link hands on in the same turn a quit is queued is neither given to the brain
/// nor acknowledged, so the supervisor would give it to the next app; the quit ends the app
/// with 0. The parent reads what the app wrote back.
async fn forwarded_while_a_quit_waits(test: &Case, cx: &mut AsyncApp) {
    use flashrail_supervisor::frames::{Frame, Origin};
    use std::io::Write;
    until(cx, "the window is made", |_| launcher(test) != 0).await;
    let (forward_in, waiting) = test.link.as_ref().expect("the case's own link");
    forward_in
        .lock()
        .unwrap()
        .write_all(
            &Frame::Forward {
                id: 7,
                origin: Origin::Peer,
                payload: "C:\\|flashrail.exe".to_string(),
            }
            .encode(),
        )
        .expect("the forward is written");
    // On the UI thread: neither the forwards task nor the drain runs until this returns, so the
    // forward waits for the forwards task while the quit waits for the drain.
    let started = Instant::now();
    while waiting.is_empty() {
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the link never handed the forward on"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    test.shell.exit(0);
    pause(cx, 10_000).await;
    panic!("the quit did not end the app");
}

/// Every state the launcher has, each held to its assertions; with
/// `FLASHRAIL_SHOTS_DIR` set, a picture of each too, named `<theme>-<n>-<state>`.
/// WCAG's contrast between two sRGB colours.
fn contrast(a: [u8; 3], b: [u8; 3]) -> f64 {
    let luminance = |rgb: [u8; 3]| {
        let linear = |c: u8| {
            let c = f64::from(c) / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(rgb[0]) + 0.7152 * linear(rgb[1]) + 0.0722 * linear(rgb[2])
    };
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Whether Windows shows shadows under windows (`SPI_GETDROPSHADOW`).
fn drop_shadows() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_GETDROPSHADOW, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    };
    let mut on = windows::core::BOOL(0);
    // SAFETY: reads a BOOL into a local of that size.
    unsafe {
        SystemParametersInfoW(
            SPI_GETDROPSHADOW,
            0,
            Some(&mut on as *mut _ as *mut core::ffi::c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    }
    .expect("the shadow setting");
    on.as_bool()
}

/// The field's prompt in `picture`, taken of the launcher window `raw`'s rectangle: along the
/// prompt in runs of 60 px, the contrast of each run's strongest ink against the ground under
/// that run (its median pixel: most of a run of text is ground), the least of the runs that
/// hold ink, with its ink and ground. Measured under the prompt itself, since Spectral's light
/// makes the ground brighter toward the top's middle than at the prompt's start.
fn prompt_contrast(picture: &crate::shot::Picture, raw: isize) -> (f64, [u8; 3], [u8; 3]) {
    use flashrail_native::ui::launcher::{LEAD_BOX, SEARCH_GAP, SEARCH_HEIGHT, SEARCH_INSET};
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    let scale = f64::from(flashrail_core::launcher::place::window_dpi(raw)) / 96.0;
    let (left, top, _, _) = crate::shot::window_rect(raw);
    let mut origin = POINT::default();
    // SAFETY: a local the call only writes into.
    let _ = unsafe { ClientToScreen(hwnd(raw), &mut origin) };
    let (x0, y0) = (origin.x - left, origin.y - top);
    let at = |logical: f32| (f64::from(logical) * scale).round() as i32;
    let text = SEARCH_INSET + LEAD_BOX + SEARCH_GAP;
    let rows = y0 + at(6.0)..y0 + at(SEARCH_HEIGHT - 6.0);
    let luma = |p: [u8; 3]| 2126 * u32::from(p[0]) + 7152 * u32::from(p[1]) + 722 * u32::from(p[2]);
    let mut least: Option<(f64, [u8; 3], [u8; 3])> = None;
    // The prompt is about 250 px long at 18 px: five runs reach past its end.
    for run in 0..5 {
        let columns = x0 + at(text + 60.0 * run as f32)..x0 + at(text + 60.0 * (run + 1) as f32);
        let mut pixels: Vec<[u8; 3]> = rows
            .clone()
            .flat_map(|y| columns.clone().map(move |x| (x, y)))
            .map(|(x, y)| picture.at(x, y))
            .collect();
        pixels.sort_by_key(|p| luma(*p));
        let ground = pixels[pixels.len() / 2];
        let (ratio, ink) = pixels
            .iter()
            .map(|p| (contrast(*p, ground), *p))
            .fold((1.0, ground), |a, b| if b.0 > a.0 { b } else { a });
        // A run with no glyph in it says nothing about the prompt.
        if ratio < 2.0 {
            continue;
        }
        if least.is_none_or(|(at_least, ..)| ratio < at_least) {
            least = Some((ratio, ink, ground));
        }
    }
    least.expect("no run of the prompt holds ink")
}

/// The compositor materials a window can be given, set directly for the bare-sheet probe.
mod material_probe {
    use windows::core::PCSTR;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::DwmSetWindowAttribute;
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};

    fn hwnd(raw: isize) -> HWND {
        HWND(raw as *mut core::ffi::c_void)
    }

    /// `SetWindowCompositionAttribute`'s accent policy: its state, flags and ABGR colour.
    pub fn accent(raw: isize, state: u32, colour: u32, flags: u32) {
        #[repr(C)]
        struct Policy {
            state: u32,
            flags: u32,
            colour: u32,
            animation: u32,
        }
        #[repr(C)]
        struct Data {
            attribute: u32,
            data: *mut core::ffi::c_void,
            size: usize,
        }
        let mut policy = Policy {
            state,
            flags,
            colour,
            animation: 0,
        };
        let mut data = Data {
            attribute: 0x13,
            data: &mut policy as *mut Policy as *mut core::ffi::c_void,
            size: std::mem::size_of::<Policy>(),
        };
        // SAFETY: user32's export by name, called with the documented-in-practice layout, on
        // locals that outlive the call.
        unsafe {
            let user32 = LoadLibraryA(PCSTR(c"user32.dll".as_ptr().cast())).expect("user32");
            let set = GetProcAddress(
                user32,
                PCSTR(c"SetWindowCompositionAttribute".as_ptr().cast()),
            )
            .expect("SetWindowCompositionAttribute");
            let set: unsafe extern "system" fn(HWND, *mut Data) -> i32 = std::mem::transmute(set);
            set(hwnd(raw), &mut data);
        }
    }

    /// The frame extended over the whole client area (`all`), or not at all.
    pub fn extend(raw: isize, all: bool) {
        let side = if all { -1 } else { 0 };
        let margins = [side; 4];
        // SAFETY: dwmapi's export by name, taking a window and four i32 margins that outlive it.
        unsafe {
            let dwm = LoadLibraryA(PCSTR(c"dwmapi.dll".as_ptr().cast())).expect("dwmapi");
            let extend =
                GetProcAddress(dwm, PCSTR(c"DwmExtendFrameIntoClientArea".as_ptr().cast()))
                    .expect("DwmExtendFrameIntoClientArea");
            let extend: unsafe extern "system" fn(HWND, *const [i32; 4]) -> i32 =
                std::mem::transmute(extend);
            extend(hwnd(raw), &margins);
        }
    }

    /// The system backdrop type (`DWMWA_SYSTEMBACKDROP_TYPE`).
    pub fn system(raw: isize, kind: u32) {
        // SAFETY: a DWORD attribute from a local that outlives the call.
        let _ = unsafe {
            DwmSetWindowAttribute(
                hwnd(raw),
                windows::Win32::Graphics::Dwm::DWMWINDOWATTRIBUTE(38),
                &kind as *const u32 as *const core::ffi::c_void,
                4,
            )
        };
    }

    /// The window as GPUI leaves a transparent one: no system backdrop, its frame not extended,
    /// the transparent gradient accent with a clear colour.
    pub fn plain(raw: isize) {
        system(raw, 1);
        extend(raw, false);
        accent(raw, 2, 0, 2);
    }

    /// The window's frame drawn active or inactive (`WM_NCACTIVATE`), which is what a system
    /// backdrop follows: a window summoned to the front is told it is active.
    pub fn activated(raw: isize, active: bool) {
        use windows::Win32::Foundation::{LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{SendMessageW, WM_NCACTIVATE};
        // SAFETY: a message to a window of this thread, with no pointers in it.
        unsafe {
            SendMessageW(
                hwnd(raw),
                WM_NCACTIVATE,
                Some(WPARAM(usize::from(active))),
                Some(LPARAM(0)),
            )
        };
    }
}

/// The launcher put away and summoned again, its field keeping what it held.
async fn summoned_again(test: &Case, cx: &mut AsyncApp) {
    toggle(test, cx).await;
    put_away(test, cx, "hidden").await;
    let painted = test.brain.painted.load(Ordering::SeqCst);
    toggle(test, cx).await;
    summoned(test, cx, painted).await;
}

/// The mean colour of `picture` in the search row's empty middle (the share of its width from
/// 45 % to 75 %, 10 px inside its top and bottom), as red, green and blue, and its luma.
fn sheet_mean(picture: &crate::shot::Picture, raw: isize) -> ([f64; 3], f64) {
    use flashrail_native::ui::launcher::SEARCH_HEIGHT;
    let scale = f64::from(flashrail_core::launcher::place::window_dpi(raw)) / 96.0;
    let rows = (10.0 * scale) as i32..((f64::from(SEARCH_HEIGHT) - 10.0) * scale) as i32;
    let columns =
        (f64::from(picture.width) * 0.45) as i32..(f64::from(picture.width) * 0.75) as i32;
    let mut sum = [0f64; 3];
    let mut count = 0f64;
    for y in rows {
        for x in columns.clone() {
            for (channel, value) in picture.at(x, y).iter().enumerate() {
                sum[channel] += f64::from(*value);
            }
            count += 1.0;
        }
    }
    let mean = sum.map(|total| total / count.max(1.0));
    (mean, 0.2126 * mean[0] + 0.7152 * mean[1] + 0.0722 * mean[2])
}

/// Brandon's picks (`FLASHRAIL_PICK_DIR`): the root for one letter as drawn, then with each of
/// the three strengths of the glass and of the light, the other as drawn, over a dark and a
/// bright scene, as `final-`, `glass-<n>-` and `light-<n>-<dark|bright>`; then the bare sheet each
/// compositor material lays with the page clear, over black, white, red and blue, as
/// `sheet-<material>-<colour>`, with its mean printed: what the washed-out glass came from.
async fn pick_shots(
    test: &Case,
    cx: &mut AsyncApp,
    rect: (i32, i32, i32, i32),
    dir: &std::path::Path,
) {
    use crate::shot::Scene;
    use flashrail_core::preferences::{Backdrop, Theme};
    use flashrail_native::ui::material::{
        material, GLASS, GLASS_PICK, LIGHT, LIGHT_PICK, MATERIAL,
    };
    use flashrail_native::ui::theme::{row_colours, spectral_colours_of};
    on_view(cx, |_, window, cx| window.blur(cx));
    on_view(cx, |view, window, cx| view.set_query(ROOT_F, window, cx));
    until(cx, "the root for one letter is drawn", |cx| {
        rows(cx).0.first().is_some_and(|id| id == "app:explorer")
    })
    .await;
    // The material as drawn first (`final`), then each strength with the other as drawn.
    let strengths = std::iter::once(("final".to_string(), MATERIAL))
        .chain((0..GLASS.len()).map(|at| (format!("glass-{}", at + 1), material(at, LIGHT_PICK))))
        .chain((0..LIGHT.len()).map(|at| (format!("light-{}", at + 1), material(GLASS_PICK, at))));
    for (name, m) in strengths {
        on_view(cx, |view, _, cx| {
            view.set_colours(spectral_colours_of(true, m), cx)
        });
        for (scene, behind) in [(Scene::Dark, "dark"), (Scene::Bright, "bright")] {
            let under = crate::shot::scene(launcher(test), scene);
            // Put away and summoned again over the scene, as a person summons it over a desktop.
            summoned_again(test, cx).await;
            pause(cx, 900).await;
            in_front_still(test, cx, &format!("before {name} over the {behind} scene")).await;
            crate::shot::write(
                &crate::shot::shown(rect),
                &dir.join(format!("{name}-{behind}.bmp")),
            );
            crate::shot::remove(under);
        }
    }
    // The bare sheets: the page clear (a theme with no light of its own, its fill let go).
    on_view(cx, |view, window, cx| view.set_query("", window, cx));
    let mut clear = row_colours(Theme::Frost, 1.0);
    clear.fill = clear.fill.opacity(0.0);
    on_view(cx, |view, _, cx| view.set_colours(clear, cx));
    let raw = launcher(test);
    // The window with no material; Windows' acrylic as an active window and as an inactive one
    // shows it (its fallback colour); and the plain composition blur.
    let materials: [(&str, &dyn Fn(), bool); 4] = [
        ("transparent", &|| material_probe::plain(raw), true),
        (
            "acrylic",
            &|| {
                flashrail_core::summon::apply_backdrop(raw, Backdrop::Acrylic, 232, Theme::Frost);
            },
            true,
        ),
        (
            "acrylic-inactive",
            &|| {
                flashrail_core::summon::apply_backdrop(raw, Backdrop::Acrylic, 232, Theme::Frost);
            },
            false,
        ),
        (
            "blur",
            &|| {
                flashrail_core::summon::apply_backdrop(raw, Backdrop::Blur, 0, Theme::Frost);
            },
            true,
        ),
    ];
    for (named, apply, active) in materials {
        material_probe::plain(raw);
        apply();
        for (colour, behind) in [
            (0x000000, "black"),
            (0xffffff, "white"),
            (0xe53935, "red"),
            (0x0d1220, "navy"),
        ] {
            let under = crate::shot::scene(launcher(test), Scene::Flat(colour));
            summoned_again(test, cx).await;
            pause(cx, 900).await;
            in_front_still(test, cx, &format!("before the {named} sheet over {behind}")).await;
            if !active {
                material_probe::activated(raw, false);
                pause(cx, 600).await;
            }
            // As the display shows it, and as a GDI copy of the screen reads it.
            for (how, picture) in [
                ("display", crate::shot::shown(rect)),
                ("gdi", crate::shot::capture(rect)),
            ] {
                let (mean, luma) = sheet_mean(&picture, launcher(test));
                println!(
                    "sheet: {named} over {behind} (#{colour:06x}), {how}: mean [{:.1}, {:.1}, {:.1}], luma {luma:.1}",
                    mean[0], mean[1], mean[2]
                );
                crate::shot::write(
                    &picture,
                    &dir.join(format!("sheet-{named}-{behind}-{how}.bmp")),
                );
            }
            crate::shot::remove(under);
        }
    }
    material_probe::plain(raw);
    let look = flashrail_core::presenter::Look::of(&Default::default());
    flashrail_core::summon::apply_backdrop(raw, look.backdrop, look.tint_alpha, look.theme);
    on_view(cx, |view, _, cx| {
        view.set_colours(flashrail_native::ui::theme::colours_of(&look), cx)
    });
}

async fn shots(test: &Case, cx: &mut AsyncApp, theme: &str) {
    // Who takes the foreground while the shots are taken, Flashrail's own windows included, so a
    // loss of the keyboard is named by the window that took it (M5).
    let _watch = ForeignForeground::watch();
    let dir = std::env::var_os("FLASHRAIL_SHOTS_DIR").map(PathBuf::from);
    let take = |rect: (i32, i32, i32, i32), name: &str| {
        if let Some(dir) = &dir {
            crate::shot::take(rect, &dir.join(format!("{theme}-{name}.bmp")));
        }
    };
    toggle(test, cx).await;
    summoned(test, cx, 0).await;
    assert_eq!(field(cx).0, "", "a fresh launcher has text in its field");
    pause(cx, 400).await;
    let rect = crate::shot::window_rect(launcher(test));
    // Brandon's picks, asked for by `FLASHRAIL_PICK_DIR`: the strengths and the bare sheets,
    // and nothing else.
    if theme == "spectral" {
        if let Some(pick) = std::env::var_os("FLASHRAIL_PICK_DIR").map(PathBuf::from) {
            pick_shots(test, cx, rect, &pick).await;
            return;
        }
    }
    take(rect, "1-empty");
    // The prompt over a black window and a white window behind the launcher, in this one batch
    // with no Enter before it. The field lets go of the keyboard first, so no caret is drawn
    // beside the prompt, and the window stays the foreground one.
    on_view(cx, |_, window, cx| window.blur(cx));
    for (white, behind) in [(false, "black"), (true, "white")] {
        let backdrop = crate::shot::backdrop(launcher(test), white);
        pause(cx, 700).await;
        // Another program that took the keyboard meanwhile is waited out (the blur guard is off
        // here); one of this process's own windows in front fails, as below.
        in_front_still(
            test,
            cx,
            &format!("before the prompt is read over the {behind} window"),
        )
        .await;
        assert!(
            shown(test) && foreground() == launcher(test),
            "the launcher is not up in front of the {behind} window"
        );
        let picture = crate::shot::capture(rect);
        // Windows' own shadow follows "Show shadows under windows": over the white window, the
        // band just under the launcher's lower edge is darkened only while that is on.
        let under = white.then(|| {
            let (left, top, width, height) = rect;
            let band = crate::shot::capture((left + width / 4, top + height + 2, width / 2, 8));
            (0..width / 2)
                .flat_map(|x| (0..8).map(move |y| (x, y)))
                .map(|(x, y)| band.at(x, y).iter().take(3).copied().min().unwrap_or(255))
                .min()
                .unwrap_or(255)
        });
        crate::shot::remove(backdrop);
        if let Some(darkest) = under {
            let on = drop_shadows();
            println!(
                "shadow: {theme}: shadows under windows {on}, darkest under the launcher {darkest}"
            );
            assert_eq!(
                darkest < 245,
                on,
                "the launcher's shadow does not follow the setting: shadows under windows {on}, \
                 the band under it darkest at {darkest} over white"
            );
        }
        if let Some(dir) = &dir {
            crate::shot::write(
                &picture,
                &dir.join(format!("{theme}-1-empty-over-{behind}.bmp")),
            );
        }
        let (ratio, ink, ground) = prompt_contrast(&picture, launcher(test));
        println!("prompt: {theme} over {behind}: {ratio:.2}:1, ink {ink:?} on {ground:?}");
        assert!(
            ratio >= 4.5,
            "the prompt reads {ratio:.2}:1 over a {behind} window on the {theme} theme \
             (ink {ink:?} on {ground:?})"
        );
    }
    on_view(cx, |view, window, cx| {
        window.focus(&view.field_focus(cx), cx)
    });
    until(cx, "the field has the keyboard again", |cx| field(cx).2).await;
    // GPUI hands a WM_CHAR to the input handler the last drawn frame installed, and drops it
    // when there is none: the field's focus is GPUI state at once, its handler only after the
    // next frame. Characters posted before that frame were lost ("the field holds \"\""), so a
    // frame is drawn first.
    on_view(cx, |_, window, _| window.refresh());
    pause(cx, 100).await;
    type_into(launcher(test), "fire");
    let mut seen = (String::new(), 0);
    let drawn = |cx: &mut AsyncApp, seen: &mut (String, usize)| {
        *seen = (field(cx).0, rows(cx).0.len());
        seen.0 == "fire" && seen.1 == 4
    };
    let started = Instant::now();
    while !drawn(cx, &mut seen) {
        // Says what the field and the list held when it gave up: the shots' state-2 flake
        // (PROOF, L1 pass B's open rows) has never said which of the two was missing.
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "never: the rows are drawn (the field holds {:?}, {} rows)\nthe drain's last applied \
             commands:\n{}",
            seen.0,
            seen.1,
            applied()
        );
        pause(cx, 10).await;
    }
    pause(cx, 400).await;
    take(rect, "2-results");
    press(launcher(test), VK_DOWN.0);
    press(launcher(test), VK_DOWN.0);
    until(cx, "the third row is selected", |cx| rows(cx).1 == 2).await;
    pause(cx, 400).await;
    take(rect, "3-selected-row");
    toggle(test, cx).await;
    put_away(test, cx, "hidden").await;
    toggle(test, cx).await;
    summoned(test, cx, 1).await;
    assert_eq!(field(cx).0, "fire", "a summon cleared the query");
    pause(cx, 400).await;
    take(rect, "4-summoned-again-selected");
    type_into(launcher(test), "zqx");
    until(cx, "nothing is found", |cx| {
        field(cx).0 == "zqx" && rows(cx).0.is_empty()
    })
    .await;
    pause(cx, 400).await;
    take(rect, "5-no-results");
    // Still reading: the first scan running, nothing found yet.
    test.brain.reading.store(true, Ordering::SeqCst);
    on_view(cx, |view, _, cx| view.index_changed(cx));
    pause(cx, 400).await;
    take(rect, "8-still-reading");
    test.brain.reading.store(false, Ordering::SeqCst);
    on_view(cx, |view, _, cx| view.index_changed(cx));
    // Thirty rows, then a screen down: the selection below the fold, brought into view.
    on_view(cx, |view, window, cx| view.set_query("many", window, cx));
    until(cx, "thirty rows are drawn", |cx| rows(cx).0.len() == 30).await;
    pause(cx, 600).await;
    take(rect, "9-thirty-rows");
    press(launcher(test), VK_NEXT.0);
    until(cx, "a screen down is selected", |cx| rows(cx).1 == 9).await;
    pause(cx, 400).await;
    take(rect, "10-thirty-rows-page-down");
    // The status line: Enter on a launch says it is opening it (this brain only records it).
    on_view(cx, |view, window, cx| view.set_query("fire", window, cx));
    until(cx, "the rows are drawn", |cx| rows(cx).0.len() == 4).await;
    press(launcher(test), VK_RETURN.0);
    pause(cx, 600).await;
    take(rect, "11-status-line");
    // The action panel over a row, then the Flashrail menu.
    on_view(cx, |view, _, cx| view.toggle_panel(cx));
    pause(cx, 400).await;
    take(rect, "12-action-panel");
    on_view(cx, |view, _, cx| view.toggle_panel(cx));
    on_view(cx, |view, _, cx| view.toggle_menu(cx));
    pause(cx, 400).await;
    take(rect, "13-flashrail-menu");
    on_view(cx, |view, _, cx| view.toggle_menu(cx));
    // A view Enter cannot open natively, named in place of the list; a key gives the list back.
    let named = |cx: &mut AsyncApp| {
        cx.update(|cx| current(cx).is_some_and(|view| view.read(cx).not_drawn().is_some()))
    };
    on_view(cx, |view, window, cx| view.set_query("clip", window, cx));
    until(cx, "the clipboard history is the row", |cx| {
        rows(cx).0 == ["builtin:clipboard"]
    })
    .await;
    press(launcher(test), VK_RETURN.0);
    until(cx, "the clipboard history is named", named).await;
    pause(cx, 400).await;
    take(rect, "14-not-drawn");
    press(launcher(test), VK_DOWN.0);
    until(cx, "a key gives the list back", |cx| !named(cx)).await;
    // The states no real-window brain produces on its own, each put in place as its event
    // would: a search that fails (its reason drawn in place of the list), the updates row's
    // batch running with its bar and then what it left, and the update pill.
    on_view(cx, |view, window, cx| view.set_query("failing", window, cx));
    until(cx, "the search failed", |cx| {
        cx.update(|cx| current(cx).is_some_and(|view| view.read(cx).search_failure().is_some()))
    })
    .await;
    pause(cx, 400).await;
    take(rect, "15-search-failed");
    on_view(cx, |view, window, cx| view.set_query("updates", window, cx));
    until(cx, "the updates row is drawn", |cx| rows(cx).0.len() == 2).await;
    pause(cx, 400).await;
    take(rect, "16-updates-row");
    on_view(cx, |view, _, cx| {
        view.extension_updates(
            &flashrail_core::store::updates::Standing {
                doing: flashrail_core::store::updates::Doing::Applying {
                    title: "Git".into(),
                    done: 1,
                    total: 2,
                },
                ..Default::default()
            },
            cx,
        );
        view.store_progress(
            &flashrail_core::extension_install::Progress::Fetching { done: 1, total: 2 },
            cx,
        );
    });
    pause(cx, 400).await;
    take(rect, "17-updates-row-running");
    on_view(cx, |view, _, cx| {
        view.extension_updates(&flashrail_core::store::updates::Standing::default(), cx)
    });
    on_view(cx, |view, window, cx| view.set_query("", window, cx));
    toggle(test, cx).await;
    put_away(test, cx, "hidden").await;
    toggle(test, cx).await;
    summoned(test, cx, 2).await;
    for (name, progress) in [
        (
            "18-update-pill-available",
            flashrail_core::update::Progress::Available {
                version: "0.5.0".into(),
                notes: None,
            },
        ),
        (
            "19-update-pill-downloading",
            flashrail_core::update::Progress::Downloading {
                version: "0.5.0".into(),
                percent: Some(40),
            },
        ),
        (
            "20-update-pill-ready",
            flashrail_core::update::Progress::Ready {
                version: "0.5.0".into(),
            },
        ),
    ] {
        on_view(cx, |view, _, cx| view.set_update(&progress, cx));
        pause(cx, 500).await;
        take(rect, name);
    }
    on_view(cx, |view, _, cx| {
        view.set_update(&flashrail_core::update::Progress::Unknown, cx);
    });
    // The AI chip with somebody set up to answer, and a question typed: its mark, the model and
    // the Tab key. Every shot before it has the chip asking for a setup.
    *test.brain.asker.lock().unwrap_or_else(|p| p.into_inner()) =
        Some(flashrail_core::launcher::chip::Asker {
            ready: true,
            id: "claudeCode".into(),
            name: "Claude Code".into(),
            model: "Sonnet 4.5".into(),
            kind: "cli".into(),
            why_not: String::new(),
        });
    on_view(cx, |view, window, cx| {
        view.read_ai(cx);
        view.set_query("fire", window, cx);
    });
    pause(cx, 500).await;
    take(rect, "21-ai-chip-ready");
    // The same chip with the field empty: no Tab key, the same height.
    on_view(cx, |view, window, cx| view.set_query("", window, cx));
    pause(cx, 500).await;
    take(rect, "27-ai-chip-ready-empty");
    *test.brain.asker.lock().unwrap_or_else(|p| p.into_inner()) = None;
    on_view(cx, |view, window, cx| {
        view.read_ai(cx);
        view.set_query("", window, cx);
    });
    // Rows from outside the index: files, a tab and pages; then each offer; then file search
    // saying it is off, which a summon reads.
    on_view(cx, |view, window, cx| view.set_query(ELSEWHERE, window, cx));
    until(cx, "the files, tab and pages are drawn", |cx| {
        rows(cx).0.len() == elsewhere_rows().len()
    })
    .await;
    pause(cx, 500).await;
    take(rect, "22-files-tab-pages");
    // The tab selected: the footer names Switch to Tab; its panel, headed with its title, Close
    // Tab last in the danger ink (D217 b, e). Then Ctrl held over the list: the digits Ctrl and a
    // digit reach, where the kinds are (D217 g).
    let tab_at = rows(cx)
        .0
        .iter()
        .position(|id| id.starts_with("tab:"))
        .expect("the tab row");
    for _ in 0..tab_at {
        press(launcher(test), VK_DOWN.0);
    }
    until(cx, "the tab is selected", |cx| rows(cx).1 == tab_at).await;
    pause(cx, 400).await;
    take(rect, "32-tab-selected-footer");
    on_view(cx, |view, _, cx| view.toggle_panel(cx));
    pause(cx, 600).await;
    take(rect, "33-tab-action-panel");
    on_view(cx, |view, _, cx| view.toggle_panel(cx));
    on_view(cx, |view, _, cx| view.ctrl_changed(true, cx));
    pause(cx, 400).await;
    take(rect, "34-ctrl-held-badges");
    on_view(cx, |view, _, cx| view.ctrl_changed(false, cx));
    for (typed, name) in
        OFFERED
            .iter()
            .zip(["23-offer-address", "24-offer-path", "25-offer-web-search"])
    {
        on_view(cx, |view, window, cx| view.set_query(typed, window, cx));
        until(cx, "the offer is drawn", |cx| {
            rows(cx).0.iter().any(|id| {
                flashrail_core::launcher::elsewhere::offers(typed, None, &default_fallbacks(), None)
                    .iter()
                    .any(|offer| &offer.id == id)
            })
        })
        .await;
        pause(cx, 500).await;
        take(rect, name);
    }
    // The fallback commands (D235): the section alone, at the foot below a command, and the
    // action panel of a web search's row.
    for (typed, name, rows_first) in [
        (FALLBACK_ALONE, "35-fallbacks-alone", 0),
        (FALLBACK_FOOT, "36-fallbacks-at-foot", 1),
    ] {
        on_view(cx, |view, window, cx| view.set_query(typed, window, cx));
        until(cx, "the fallback commands are drawn", |cx| {
            let ids = rows(cx).0;
            ids.len() == rows_first + 3 && ids.last().is_some_and(|id| id == "fallback:quickAi")
        })
        .await;
        pause(cx, 500).await;
        take(rect, name);
    }
    on_view(cx, |view, window, cx| {
        view.set_query(FALLBACK_ALONE, window, cx)
    });
    until(cx, "the fallback commands are drawn", |cx| {
        rows(cx).0.first().is_some_and(|id| id == "fallback:google")
    })
    .await;
    pause(cx, 300).await;
    on_view(cx, |view, _, cx| view.toggle_panel(cx));
    pause(cx, 600).await;
    take(rect, "37-fallback-actions");
    on_view(cx, |view, _, cx| view.toggle_panel(cx));
    // Enter on a typed address while its query's files are still searched: the row says it is
    // opening in its kind's place (CB3 M4). The field is emptied before the files are let go,
    // which drops the held Enter, so nothing opens.
    let (files_send, files_wait) = async_channel::bounded::<()>(1);
    *test.brain.files_gate.lock().unwrap() = Some(files_wait);
    on_view(cx, |view, window, cx| {
        view.set_query(OFFERED[0], window, cx)
    });
    until(cx, "the typed address is drawn", |cx| {
        rows(cx).0.first().is_some_and(|id| id == "url:typed")
    })
    .await;
    pause(cx, 300).await;
    press(launcher(test), VK_RETURN.0);
    until(cx, "the address says it is opening", |cx| {
        cx.update(|cx| current(cx).is_some_and(|view| view.read(cx).opening() == Some("url:typed")))
    })
    .await;
    pause(cx, 400).await;
    take(rect, "38-address-opening");
    on_view(cx, |view, window, cx| view.set_query("", window, cx));
    files_send.try_send(()).expect("the files are let go");
    // The file preview strip over the list: a text file, then a picture.
    on_view(cx, |view, window, cx| view.set_query(PREVIEWED, window, cx));
    until(cx, "the previewed files are drawn", |cx| {
        rows(cx).0.len() == previewed_rows().len()
    })
    .await;
    pause(cx, 600).await;
    take(rect, "28-preview-text");
    press(launcher(test), VK_DOWN.0);
    until(cx, "the picture is selected", |cx| rows(cx).1 == 1).await;
    pause(cx, 600).await;
    take(rect, "29-preview-picture");
    // A font's row with its sample, then the action panel's filter field with a letter typed.
    on_view(cx, |view, window, cx| view.set_query("sphinx", window, cx));
    until(cx, "the fonts are drawn", |cx| rows(cx).0.len() == 2).await;
    pause(cx, 500).await;
    take(rect, "30-font-rows");
    on_view(cx, |view, window, cx| view.set_query("fire", window, cx));
    until(cx, "the rows are drawn", |cx| rows(cx).0.len() == 4).await;
    pause(cx, 300).await;
    on_view(cx, |view, _, cx| view.toggle_panel(cx));
    pause(cx, 300).await;
    type_into(launcher(test), "o");
    pause(cx, 500).await;
    take(rect, "31-panel-filter");
    on_view(cx, |view, _, cx| view.toggle_panel(cx));
    test.brain.gap.store(true, Ordering::SeqCst);
    on_view(cx, |view, window, cx| view.set_query("", window, cx));
    toggle(test, cx).await;
    put_away(test, cx, "hidden").await;
    let painted = test.brain.painted.load(Ordering::SeqCst);
    toggle(test, cx).await;
    summoned(test, cx, painted).await;
    on_view(cx, |view, window, cx| view.set_query("notes", window, cx));
    until(cx, "the file search row is drawn", |cx| {
        rows(cx).0.iter().any(|id| id == "flashrail:file-search")
    })
    .await;
    pause(cx, 500).await;
    take(rect, "26-file-search-off");
    test.brain.gap.store(false, Ordering::SeqCst);
    on_view(cx, |view, window, cx| view.set_query("", window, cx));
    // Spectral's own states (SECTION-CE 13.3): the root for one letter and for `wifi`, a Windows
    // page selected, a web search selected, Quick AI set up, and the root again with every
    // effect off.
    if theme == "spectral" {
        on_view(cx, |view, window, cx| view.set_query(ROOT_F, window, cx));
        until(cx, "the root for one letter is drawn", |cx| {
            rows(cx).0.first().is_some_and(|id| id == "app:explorer")
        })
        .await;
        pause(cx, 600).await;
        take(rect, "60-root-f");
        // The frost over a white and a black desktop: the inks hold either way.
        for (white, behind) in [(true, "white"), (false, "black")] {
            let under = crate::shot::backdrop(launcher(test), white);
            pause(cx, 700).await;
            in_front_still(test, cx, &format!("before 60 over the {behind} window")).await;
            take(rect, &format!("60-root-f-over-{behind}"));
            crate::shot::remove(under);
        }
        // Over a dark and a bright wallpaper's area, saturated colour and an open program's
        // high-contrast content (brief 2, section 9).
        for (scene, behind) in [
            (crate::shot::Scene::Dark, "dark"),
            (crate::shot::Scene::Bright, "bright"),
            (crate::shot::Scene::Colorful, "colorful"),
            (crate::shot::Scene::Contrast, "contrast"),
        ] {
            let under = crate::shot::scene(launcher(test), scene);
            pause(cx, 900).await;
            in_front_still(test, cx, &format!("before 60 over the {behind} scene")).await;
            take(rect, &format!("60-root-f-over-{behind}"));
            crate::shot::remove(under);
        }
        let fonts = rows(cx)
            .0
            .iter()
            .position(|id| id == "setting:fonts")
            .expect("the Windows page");
        for _ in 0..fonts {
            press(launcher(test), VK_DOWN.0);
        }
        until(cx, "the Windows page is selected", |cx| rows(cx).1 == fonts).await;
        pause(cx, 400).await;
        take(rect, "62-footer-setting-selected");
        on_view(cx, |view, window, cx| view.set_query(ROOT_WIFI, window, cx));
        until(cx, "the root for wifi is drawn", |cx| {
            rows(cx).0.first().is_some_and(|id| id == "system:wifi")
        })
        .await;
        pause(cx, 500).await;
        take(rect, "61-root-wifi");
        on_view(cx, |view, window, cx| {
            view.set_query(FALLBACK_ALONE, window, cx)
        });
        // The file search's row (asked at the summon 26 took) may still lead the list.
        until(cx, "the web search is drawn", |cx| {
            rows(cx).0.iter().any(|id| id == "fallback:google")
        })
        .await;
        let google = rows(cx)
            .0
            .iter()
            .position(|id| id == "fallback:google")
            .expect("the web search");
        for _ in 0..google {
            press(launcher(test), VK_DOWN.0);
        }
        until(cx, "the web search is selected", |cx| rows(cx).1 == google).await;
        pause(cx, 500).await;
        println!(
            "shots: 63 drawn with rows {:?}, row {} selected",
            rows(cx).0,
            rows(cx).1
        );
        take(rect, "63-web-search-selected");
        on_view(cx, |view, window, cx| view.set_query("", window, cx));
        pause(cx, 400).await;
        take(rect, "64-quick-ai-unset");
        *test.brain.asker.lock().unwrap_or_else(|p| p.into_inner()) =
            Some(flashrail_core::launcher::chip::Asker {
                ready: true,
                id: "claudeCode".into(),
                name: "Claude Code".into(),
                model: "Sonnet 4.5".into(),
                kind: "cli".into(),
                why_not: String::new(),
            });
        on_view(cx, |view, _, cx| view.read_ai(cx));
        pause(cx, 500).await;
        take(rect, "65-quick-ai-ready");
        *test.brain.asker.lock().unwrap_or_else(|p| p.into_inner()) = None;
        on_view(cx, |view, _, cx| view.read_ai(cx));
        let reduced =
            flashrail_core::presenter::Look::of(&flashrail_core::preferences::Appearance {
                effects: flashrail_core::preferences::Effects::Reduced,
                ..Default::default()
            });
        flashrail_core::presenter::Shell::restyle(test.shell.as_ref(), reduced);
        on_view(cx, |view, window, cx| view.set_query(ROOT_F, window, cx));
        until(cx, "the root for one letter is drawn again", |cx| {
            rows(cx).0.first().is_some_and(|id| id == "app:explorer")
                && cx.update(|cx| current(cx).is_some_and(|view| !view.read(cx).effects_on()))
        })
        .await;
        pause(cx, 500).await;
        take(rect, "70-effects-reduced");
        let full = flashrail_core::presenter::Look::of(&Default::default());
        flashrail_core::presenter::Shell::restyle(test.shell.as_ref(), full);
        on_view(cx, |view, window, cx| view.set_query("", window, cx));
        until(cx, "the effects are back", |cx| {
            cx.update(|cx| current(cx).is_some_and(|view| view.read(cx).effects_on()))
        })
        .await;
    }
    // Compact: the bar alone, the results opened under it, and the bar with its favorites.
    {
        use flashrail_core::launcher::{fold, place};
        let (open_size, _) = test.brain.appearance();
        let dpi = place::window_dpi(launcher(test));
        let open = place::physical(open_size, dpi).1;
        let bar = fold::bar_at(dpi, open);
        test.shell.resize_launcher(compact_size(test, false));
        until(cx, "the launcher is its bar", |_| {
            client_size(launcher(test)).1 == bar
        })
        .await;
        pause(cx, 400).await;
        take(crate::shot::window_rect(launcher(test)), "40-compact-empty");
        on_view(cx, |view, window, cx| view.set_query("fire", window, cx));
        until(cx, "the results are open", |cx| {
            rows(cx).0.len() >= 4 && client_size(launcher(test)).1 == open
        })
        .await;
        pause(cx, 400).await;
        take(
            crate::shot::window_rect(launcher(test)),
            "41-compact-results",
        );
        *test.brain.favorites.lock().unwrap() = Some(scripted("fire"));
        test.shell.resize_launcher(compact_size(test, true));
        on_view(cx, |view, window, cx| view.set_query("", window, cx));
        until(cx, "the bar is back with its favorites", |cx| {
            client_size(launcher(test)).1 == bar
                && cx.update(|cx| {
                    current(cx).is_some_and(|view| !view.read(cx).favorites().is_empty())
                })
        })
        .await;
        pause(cx, 400).await;
        take(
            crate::shot::window_rect(launcher(test)),
            "42-compact-favorites",
        );
        // The keyboard on the first favorite: its ring, and its name beside it.
        press(launcher(test), VK_TAB.0);
        until(cx, "the keyboard is on the first favorite", |cx| {
            cx.update(|cx| {
                current(cx).is_some_and(|view| view.read(cx).favorite_focus() == Some(0))
            })
        })
        .await;
        pause(cx, 400).await;
        take(
            crate::shot::window_rect(launcher(test)),
            "43-compact-favorite-focus",
        );
        press(launcher(test), VK_ESCAPE.0);
        until(cx, "the keyboard is back in the field", |cx| {
            cx.update(|cx| current(cx).is_some_and(|view| view.read(cx).favorite_focus().is_none()))
        })
        .await;
        // What was said under the bar opens it: a favorite that is not there any more, and a
        // view the launcher does not draw yet.
        *test.brain.favorites.lock().unwrap() = Some(vec![scripted_row(
            "app:gone",
            "Old notes",
            "",
            "Application",
            &[],
        )]);
        test.shell.resize_launcher(compact_size(test, false));
        test.shell.resize_launcher(compact_size(test, true));
        until(cx, "the favorite is in the bar", |cx| {
            cx.update(|cx| {
                current(cx).is_some_and(|view| {
                    view.read(cx)
                        .favorites()
                        .first()
                        .is_some_and(|favorite| favorite.id == "app:gone")
                })
            })
        })
        .await;
        pause(cx, 400).await;
        on_view(cx, |view, _, cx| view.open_favorite(0, cx));
        until(cx, "the failed favorite opens the results", |_| {
            client_size(launcher(test)).1 == open
        })
        .await;
        pause(cx, 400).await;
        take(
            crate::shot::window_rect(launcher(test)),
            "44-compact-favorite-failed",
        );
        press(launcher(test), VK_DOWN.0);
        until(cx, "a key closes it again", |_| {
            client_size(launcher(test)).1 == bar
        })
        .await;
        on_view(cx, |view, window, cx| {
            view.summoned_for(&flashrail_core::presenter::Summon::ActOn(Vec::new()), window, cx)
        });
        until(cx, "the view's name opens the results", |_| {
            client_size(launcher(test)).1 == open
        })
        .await;
        pause(cx, 400).await;
        take(
            crate::shot::window_rect(launcher(test)),
            "45-compact-view-named",
        );
        press(launcher(test), VK_DOWN.0);
        until(cx, "a key closes it again", |_| {
            client_size(launcher(test)).1 == bar
        })
        .await;
        *test.brain.favorites.lock().unwrap() = None;
        // The fold in motion: frames taken as the window grows and as it shrinks, the screen
        // read as fast as it can be.
        // From a thread of its own: this task is the UI thread's, and a fold waits for it.
        let frames = |raw: isize, open_rect: (i32, i32, i32, i32)| {
            std::thread::spawn(move || {
                let mut seen = Vec::new();
                let began = Instant::now();
                while began.elapsed() < Duration::from_millis(400) {
                    let height = client_size(raw).1;
                    seen.push((height, crate::shot::capture(open_rect)));
                }
                seen
            })
        };
        let keep = |seen: Vec<(i32, crate::shot::Picture)>, from: i32, end: i32, name: &str| {
            let Some(dir) = &dir else {
                return;
            };
            // The frames between the ends, one for each height, at most five.
            let mut between: Vec<(i32, crate::shot::Picture)> = seen
                .into_iter()
                .filter(|(height, _)| (*height - from) * (end - *height) > 0)
                .collect();
            between.dedup_by_key(|(height, _)| *height);
            let step = (between.len() / 5).max(1);
            for (height, picture) in between.into_iter().step_by(step).take(5) {
                crate::shot::write(&picture, &dir.join(format!("{theme}-{name}-{height}.bmp")));
            }
        };
        let open_rect = {
            on_view(cx, |view, window, cx| view.set_query("fire", window, cx));
            until(cx, "the results are open", |cx| {
                rows(cx).0.len() >= 4 && client_size(launcher(test)).1 == open
            })
            .await;
            pause(cx, 300).await;
            crate::shot::window_rect(launcher(test))
        };
        let reading = frames(launcher(test), open_rect);
        on_view(cx, |view, window, cx| view.set_query("", window, cx));
        while !reading.is_finished() {
            pause(cx, 20).await;
        }
        keep(
            reading.join().expect("the frames"),
            open,
            bar,
            "46-compact-fold-closing",
        );
        until(cx, "the bar", |_| client_size(launcher(test)).1 == bar).await;
        let reading = frames(launcher(test), open_rect);
        on_view(cx, |view, window, cx| view.set_query("fire", window, cx));
        while !reading.is_finished() {
            pause(cx, 20).await;
        }
        keep(
            reading.join().expect("the frames"),
            bar,
            open,
            "47-compact-fold-opening",
        );
        until(cx, "the results are open", |_| {
            client_size(launcher(test)).1 == open
        })
        .await;
        on_view(cx, |view, window, cx| view.set_query("", window, cx));
        until(cx, "the bar", |_| client_size(launcher(test)).1 == bar).await;
        test.shell.resize_launcher(open_size);
        until(cx, "the launcher is open again", |_| {
            client_size(launcher(test)).1 == open
        })
        .await;
        // Tabs a browser's read gives late land below the rows on screen, which stay where
        // they are: the list as the files and pages gave it, then with the tabs.
        let (late_send, late_wait) = async_channel::bounded::<()>(1);
        *test.brain.late_gate.lock().unwrap() = Some(late_wait);
        on_view(cx, |view, window, cx| view.set_query(ELSEWHERE, window, cx));
        until(cx, "the files and pages are drawn without the tab", |cx| {
            let ids = rows(cx).0;
            ids.len() >= 3 && ids.iter().all(|id| !id.contains("tab:"))
        })
        .await;
        pause(cx, 500).await;
        take(rect, "48-late-tabs-before");
        late_send.try_send(()).expect("the late tabs are released");
        until(cx, "the late tabs land", |cx| {
            rows(cx).0.iter().any(|id| id == "browser-tab:firefox:9")
        })
        .await;
        pause(cx, 500).await;
        take(rect, "49-late-tabs-after");
        on_view(cx, |view, window, cx| view.set_query("", window, cx));
        // L1PASSB M8: tabs read late land below a tab already in view, under a heading of
        // their own; and below a list of one group, whose heading is drawn from the first.
        let (late_send, late_wait) = async_channel::bounded::<()>(1);
        *test.brain.late_gate.lock().unwrap() = Some(late_wait);
        test.brain.late_keeps_tab.store(true, Ordering::SeqCst);
        on_view(cx, |view, window, cx| view.set_query(ELSEWHERE, window, cx));
        until(cx, "the files, the tab and the pages are drawn", |cx| {
            let ids = rows(cx).0;
            ids.len() >= 4 && ids.iter().any(|id| id == "browser-tab:firefox:7")
        })
        .await;
        pause(cx, 500).await;
        take(rect, "50-late-tabs-under-a-tab-before");
        late_send.try_send(()).expect("the late tabs are released");
        until(cx, "the late tab lands", |cx| {
            rows(cx).0.iter().any(|id| id == "browser-tab:firefox:9")
        })
        .await;
        pause(cx, 500).await;
        take(rect, "51-late-tabs-under-a-tab-after");
        // The list scrolled to its end, where the late tab's own heading is.
        let last = rows(cx).0.len() - 1;
        press(launcher(test), VK_NEXT.0);
        press(launcher(test), VK_NEXT.0);
        until(cx, "the last row is selected", |cx| rows(cx).1 == last).await;
        pause(cx, 400).await;
        take(rect, "51b-late-tabs-under-a-tab-scrolled");
        test.brain.late_keeps_tab.store(false, Ordering::SeqCst);
        on_view(cx, |view, window, cx| view.set_query("", window, cx));
        // A summon asks again whether files can be searched, so the file-search row the
        // earlier state showed is gone and the next query's answer is one group.
        toggle(test, cx).await;
        put_away(test, cx, "hidden").await;
        let painted = test.brain.painted.load(Ordering::SeqCst);
        toggle(test, cx).await;
        summoned(test, cx, painted).await;
        let (late_send, late_wait) = async_channel::bounded::<()>(1);
        *test.brain.late_gate.lock().unwrap() = Some(late_wait);
        on_view(cx, |view, window, cx| view.set_query(ONE_GROUP, window, cx));
        until(cx, "the one group is drawn", |cx| rows(cx).0.len() == 1).await;
        pause(cx, 500).await;
        take(rect, "52-late-tabs-one-group-before");
        late_send.try_send(()).expect("the late tabs are released");
        until(cx, "the late tab lands", |cx| {
            rows(cx).0.iter().any(|id| id == "browser-tab:firefox:11")
        })
        .await;
        pause(cx, 500).await;
        take(rect, "53-late-tabs-one-group-after");
        on_view(cx, |view, window, cx| view.set_query("", window, cx));
        // CB3 M6: tabs read late land above the fallback section, which stays last.
        let (late_send, late_wait) = async_channel::bounded::<()>(1);
        *test.brain.late_gate.lock().unwrap() = Some(late_wait);
        on_view(cx, |view, window, cx| {
            view.set_query(LATE_OVER_SECTION, window, cx)
        });
        until(cx, "the file and the fallback section are drawn", |cx| {
            let ids = rows(cx).0;
            ids.iter().any(|id| id.starts_with("file:"))
                && ids.last().is_some_and(|id| id == "fallback:quickAi")
        })
        .await;
        pause(cx, 500).await;
        take(rect, "54-late-tabs-above-section-before");
        late_send.try_send(()).expect("the late tabs are released");
        until(cx, "the late tab lands above the section", |cx| {
            let ids = rows(cx).0;
            ids.iter().any(|id| id == "browser-tab:firefox:13")
                && ids.last().is_some_and(|id| id == "fallback:quickAi")
        })
        .await;
        pause(cx, 500).await;
        take(rect, "55-late-tabs-above-section-after");
        on_view(cx, |view, window, cx| view.set_query("", window, cx));
        // D250, D255: pages that wait for the summon's update hold up neither the files nor the
        // fallback section; they land above the section, which moves down and stays last.
        let (wait_send, wait) = async_channel::bounded::<()>(1);
        *test.brain.pages_wait_gate.lock().unwrap() = Some(wait);
        on_view(cx, |view, window, cx| {
            view.set_query(LATE_PAGES, window, cx)
        });
        until(
            cx,
            "the fallback section is drawn without the pages",
            |cx| {
                let ids = rows(cx).0;
                !ids.iter().any(|id| id.starts_with("browser:"))
                    && ids.last().is_some_and(|id| id == "fallback:quickAi")
            },
        )
        .await;
        pause(cx, 500).await;
        take(rect, "58-pages-wait-before");
        wait_send.try_send(()).expect("the pages are released");
        until(cx, "the pages land above the section", |cx| {
            let ids = rows(cx).0;
            ids.iter().filter(|id| id.starts_with("browser:")).count() == 2
                && ids.last().is_some_and(|id| id == "fallback:quickAi")
        })
        .await;
        pause(cx, 500).await;
        take(rect, "59-pages-wait-after");
        on_view(cx, |view, window, cx| view.set_query("", window, cx));
    }
    shot_files_removed();
    let went_before_the_menu = test.core.launcher.went_away_count();
    test.shell
        .tray_menu((rect.0 + rect.2 / 2, rect.1 + rect.3 + 120));
    until(cx, "the menu is up", |_| tray_menu() != 0).await;
    pause(cx, 400).await;
    // The menu, one of Flashrail's own windows, has the keyboard: the launcher stays up under it
    // (with the blur guard on, in `shots_light`, it put the launcher away in ten of ten runs
    // before the guard let Flashrail's own windows be).
    assert!(
        shown(test) && test.core.launcher.went_away_count() == went_before_the_menu,
        "the tray menu taking the keyboard put the launcher away\nthe last losses of the \
         keyboard:\n{}\nthe foreground's last changes:\n{}",
        blurs_said(0),
        ForeignForeground::said()
    );
    let menu_rect = crate::shot::window_rect(tray_menu());
    take(
        (
            menu_rect.0 - 16,
            menu_rect.1 - 16,
            menu_rect.2 + 32,
            menu_rect.3 + 32,
        ),
        "6-tray-menu",
    );
    toggle(test, cx).await;
    until(cx, "a summon closes the menu", |_| tray_menu() == 0).await;
    until(cx, "the launcher is back in front", |_| {
        shown(test) && foreground() == launcher(test)
    })
    .await;
    toggle(test, cx).await;
    put_away(test, cx, "hidden").await;
    pause(cx, 400).await;
    take(rect, "7-hidden");
    println!(
        "shots {theme}: the losses of the keyboard:\n{}\nthe foreground's last changes:\n{}",
        blurs_said(0),
        ForeignForeground::said()
    );
}
