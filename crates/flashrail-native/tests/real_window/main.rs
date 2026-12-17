//! The real-window suite: cases that need a desktop session, a real GPUI window and real input.
//!
//! `cargo test` builds this target and runs it with no arguments, where it prints a skip line and
//! passes, so a type error here still turns `npm run verify` red without a window ever
//! opening on a build agent. `npm run verify:native-real` runs it with `FLASHRAIL_REAL_WINDOW=1`.
//! `--list` and `--list --ignored` answer in libtest's format, which `scripts/test-names.mjs`
//! reads.
//!
//! A positional argument filters the cases as libtest's does (a name containing it, or equal to it
//! with `--exact`; `--skip` leaves names containing its value out), so a filtered `cargo test`
//! run, such as command-bodies' `-- calls::`, never opens a window for a case it did not name.
//!
//! A case that runs GPUI runs it in a child process of this executable, started with
//! `--child <name>`, because GPUI's loop runs once per process.

mod census;
mod crash;
mod front;
mod gate;
mod handles;
/// Who made each kernel handle, and the kernel rule both cycle gates judge by: one file with the
/// core's `tests/memory.rs`, as the census is.
#[path = "../../../flashrail-core/tests/census/made.rs"]
mod made;
#[path = "../../../flashrail-core/tests/census/notes.rs"]
mod notes;
/// The long run's rule, its levels and arc-swap's saturation: one file with the core's.
#[path = "../../../flashrail-core/tests/census/long.rs"]
mod long;
#[path = "../../../flashrail-core/tests/census/symbols.rs"]
mod symbols;
mod hold;
mod ime;
mod launch;
mod launcher;
mod layouts;
mod shot;
mod steps;
mod uia;
mod win_key;

/// The app's counting allocator, so a child case can read Rust's live bytes as the app does,
/// noting each allocation's stack while a case arms it ([`notes`]).
#[global_allocator]
static ALLOCATOR: notes::Noting = notes::Noting;

/// A case that runs the child case of the same name.
macro_rules! in_child {
    ($($name:ident),* $(,)?) => {
        $(fn $name() { launcher::run_child(stringify!($name)) })*
    };
}

in_child!(
    summon_type_dismiss,
    toggles_sent_before_the_drain,
    a_close_puts_it_away,
    a_destroyed_window_is_made_again,
    a_window_gpui_removed_is_made_again,
    clicking_away_dismisses_once,
    a_program_taking_the_keyboard_leaves_the_launcher_up,
    a_summon_as_another_programs_window_appears_takes_the_keyboard,
    a_keyboard_lost_without_a_message_puts_the_launcher_away,
    autohide_off_keeps_it_and_the_key_brings_it_forward,
    typing_searches_and_enter_opens_the_selected_row,
    the_brains_own_search_answers,
    a_picker_is_unowned_with_the_launcher_away,
    a_question_hides_and_comes_back_with_the_launcher,
    an_enter_held_from_the_row_does_not_answer,
    the_summon_key_puts_a_card_away,
    a_question_asked_hidden_summons_the_launcher,
    quit_with_a_card_up_answers_it_and_runs_its_at_quit,
    question_shots,
    the_tray_menu_runs_beside_the_drain_and_a_summon_closes_it,
    a_quit_ends_the_app_with_0,
    a_restart_ends_the_app_with_75,
    a_thousand_dismissals_each_run_once,
    twenty_summons_and_hides_come_back_to_where_they_began,
    a_compact_launcher_opens_downward_from_its_top_edge,
    a_compact_launcher_opens_downward_with_the_blur_guard_on,
    a_compact_launcher_folds_back_when_another_program_takes_the_keyboard,
    twenty_folds_come_back_to_where_they_began,
    a_launch_forwarded_while_a_quit_waits_is_left_for_the_next_app,
    enter_on_an_answer_copies_it,
    record_keystrokes,
    a_summon_keeps_the_query_unselected_when_asked,
    a_panic_in_a_search_answer_ends_with_76,
    a_panic_in_the_launchers_render_ends_with_76,
    a_panic_in_the_fields_observer_ends_with_76,
    a_panic_in_a_drained_command_ends_with_76,
    typing_into_an_unfocused_field_types_once,
    a_resize_draws_its_first_frame_at_the_new_size,
    commands_met_while_the_window_is_busy_are_applied_after_in_order,
    the_tray_menu_closes_when_the_keyboard_goes_elsewhere,
    the_tray_menu_then_another_program_puts_the_launcher_away,
    a_file_named_what_was_typed_goes_above_the_typed_address,
    shots,
    shots_light,
    shots_oilslick,
    a_screen_narrower_than_the_launcher_holds_it_whole,
    the_message_loop_steps_twice_for_each_message,
    a_windows_key_tap_opens_flashrail_and_not_start,
    win_left_snaps_the_cases_own_window_and_opens_nothing,
    win_with_a_click_between_opens_nothing,
    a_held_windows_key_opens_nothing,
    the_mouse_hook_lives_only_while_the_windows_key_is_down,
    a_tap_with_the_launcher_up_puts_it_away,
    icons_arrive_with_their_rows,
    the_windows_key_down_is_handled_within_2_ms,
    the_launcher_shows_and_hides_without_a_transition,
);

fn a_long_run_of_summons_stops_climbing() {
    launcher::asked_for(
        "a_long_run_of_summons_stops_climbing",
        "FLASHRAIL_LONG_RUNS",
        "npm run verify:native-long",
    )
}

fn a_long_run_of_folds_stops_climbing() {
    launcher::asked_for(
        "a_long_run_of_folds_stops_climbing",
        "FLASHRAIL_LONG_RUNS",
        "npm run verify:native-long",
    )
}

fn frames_with_and_without_effects_are_timed() {
    launcher::asked_for(
        "frames_with_and_without_effects_are_timed",
        "FLASHRAIL_MEASURE_FRAMES",
        "a measurement, D288",
    )
}

/// Every case: its name as `--list` prints it, and its body, which panics to fail.
const CASES: &[(&str, fn())] = &[
    (
        "front::another_process_taking_the_foreground_is_waited_out_or_named",
        front::another_process_taking_the_foreground_is_waited_out_or_named,
    ),
    ("launcher::summon_type_dismiss", summon_type_dismiss),
    (
        "launcher::toggles_sent_before_the_drain",
        toggles_sent_before_the_drain,
    ),
    ("launcher::a_close_puts_it_away", a_close_puts_it_away),
    (
        "launcher::a_destroyed_window_is_made_again",
        a_destroyed_window_is_made_again,
    ),
    (
        "launcher::a_window_gpui_removed_is_made_again",
        a_window_gpui_removed_is_made_again,
    ),
    (
        "launcher::clicking_away_dismisses_once",
        clicking_away_dismisses_once,
    ),
    (
        "launcher::a_program_taking_the_keyboard_leaves_the_launcher_up",
        a_program_taking_the_keyboard_leaves_the_launcher_up,
    ),
    (
        "launcher::a_summon_as_another_programs_window_appears_takes_the_keyboard",
        a_summon_as_another_programs_window_appears_takes_the_keyboard,
    ),
    (
        "launcher::a_keyboard_lost_without_a_message_puts_the_launcher_away",
        a_keyboard_lost_without_a_message_puts_the_launcher_away,
    ),
    (
        "launcher::autohide_off_keeps_it_and_the_key_brings_it_forward",
        autohide_off_keeps_it_and_the_key_brings_it_forward,
    ),
    (
        "launcher::typing_searches_and_enter_opens_the_selected_row",
        typing_searches_and_enter_opens_the_selected_row,
    ),
    (
        "launcher::the_brains_own_search_answers",
        the_brains_own_search_answers,
    ),
    (
        "launcher::a_picker_is_unowned_with_the_launcher_away",
        a_picker_is_unowned_with_the_launcher_away,
    ),
    (
        "launcher::a_question_hides_and_comes_back_with_the_launcher",
        a_question_hides_and_comes_back_with_the_launcher,
    ),
    (
        "launcher::an_enter_held_from_the_row_does_not_answer",
        an_enter_held_from_the_row_does_not_answer,
    ),
    (
        "launcher::the_summon_key_puts_a_card_away",
        the_summon_key_puts_a_card_away,
    ),
    (
        "launcher::a_question_asked_hidden_summons_the_launcher",
        a_question_asked_hidden_summons_the_launcher,
    ),
    (
        "launcher::quit_with_a_card_up_answers_it_and_runs_its_at_quit",
        quit_with_a_card_up_answers_it_and_runs_its_at_quit,
    ),
    ("launcher::question_shots", question_shots),
    (
        "launcher::the_tray_menu_runs_beside_the_drain_and_a_summon_closes_it",
        the_tray_menu_runs_beside_the_drain_and_a_summon_closes_it,
    ),
    (
        "launcher::a_quit_ends_the_app_with_0",
        a_quit_ends_the_app_with_0,
    ),
    (
        "launcher::a_restart_ends_the_app_with_75",
        a_restart_ends_the_app_with_75,
    ),
    (
        "launcher::a_thousand_dismissals_each_run_once",
        a_thousand_dismissals_each_run_once,
    ),
    (
        "launcher::twenty_summons_and_hides_come_back_to_where_they_began",
        twenty_summons_and_hides_come_back_to_where_they_began,
    ),
    (
        "launcher::a_compact_launcher_opens_downward_from_its_top_edge",
        a_compact_launcher_opens_downward_from_its_top_edge,
    ),
    (
        "launcher::a_compact_launcher_opens_downward_with_the_blur_guard_on",
        a_compact_launcher_opens_downward_with_the_blur_guard_on,
    ),
    (
        "launcher::a_compact_launcher_folds_back_when_another_program_takes_the_keyboard",
        a_compact_launcher_folds_back_when_another_program_takes_the_keyboard,
    ),
    (
        "launcher::twenty_folds_come_back_to_where_they_began",
        twenty_folds_come_back_to_where_they_began,
    ),
    (
        "launcher::a_long_run_of_summons_stops_climbing",
        a_long_run_of_summons_stops_climbing,
    ),
    (
        "launcher::a_long_run_of_folds_stops_climbing",
        a_long_run_of_folds_stops_climbing,
    ),
    (
        "launcher::frames_with_and_without_effects_are_timed",
        frames_with_and_without_effects_are_timed,
    ),
    (
        "launcher::a_launch_forwarded_while_a_quit_waits_is_left_for_the_next_app",
        a_launch_forwarded_while_a_quit_waits_is_left_for_the_next_app,
    ),
    (
        "launcher::enter_on_an_answer_copies_it",
        enter_on_an_answer_copies_it,
    ),
    (
        "uia::the_launcher_is_read_and_heard_through_ui_automation",
        uia::the_launcher_is_read_and_heard_through_ui_automation,
    ),
    ("launcher::record_keystrokes", record_keystrokes),
    (
        "launcher::record_german_keystrokes",
        launcher::german_keystrokes,
    ),
    (
        "layouts::a_layout_a_killed_run_left_loaded_is_unloaded_by_the_next",
        layouts::a_layout_a_killed_run_left_loaded_is_unloaded_by_the_next,
    ),
    (
        "launcher::a_summon_keeps_the_query_unselected_when_asked",
        a_summon_keeps_the_query_unselected_when_asked,
    ),
    (
        "launcher::a_panic_in_a_search_answer_ends_with_76",
        a_panic_in_a_search_answer_ends_with_76,
    ),
    (
        "launcher::a_panic_in_the_launchers_render_ends_with_76",
        a_panic_in_the_launchers_render_ends_with_76,
    ),
    (
        "launcher::a_panic_in_the_fields_observer_ends_with_76",
        a_panic_in_the_fields_observer_ends_with_76,
    ),
    (
        "launcher::a_panic_in_a_drained_command_ends_with_76",
        a_panic_in_a_drained_command_ends_with_76,
    ),
    (
        "launcher::typing_into_an_unfocused_field_types_once",
        typing_into_an_unfocused_field_types_once,
    ),
    (
        "launcher::a_resize_draws_its_first_frame_at_the_new_size",
        a_resize_draws_its_first_frame_at_the_new_size,
    ),
    (
        "launcher::commands_met_while_the_window_is_busy_are_applied_after_in_order",
        commands_met_while_the_window_is_busy_are_applied_after_in_order,
    ),
    (
        "launcher::the_tray_menu_closes_when_the_keyboard_goes_elsewhere",
        the_tray_menu_closes_when_the_keyboard_goes_elsewhere,
    ),
    (
        "launcher::the_tray_menu_then_another_program_puts_the_launcher_away",
        the_tray_menu_then_another_program_puts_the_launcher_away,
    ),
    (
        "launcher::a_file_named_what_was_typed_goes_above_the_typed_address",
        a_file_named_what_was_typed_goes_above_the_typed_address,
    ),
    (
        "launcher::a_screen_narrower_than_the_launcher_holds_it_whole",
        a_screen_narrower_than_the_launcher_holds_it_whole,
    ),
    (
        "steps::the_message_loop_steps_twice_for_each_message",
        the_message_loop_steps_twice_for_each_message,
    ),
    (
        "win_key::a_windows_key_tap_opens_flashrail_and_not_start",
        a_windows_key_tap_opens_flashrail_and_not_start,
    ),
    (
        "win_key::win_left_snaps_the_cases_own_window_and_opens_nothing",
        win_left_snaps_the_cases_own_window_and_opens_nothing,
    ),
    (
        "win_key::win_with_a_click_between_opens_nothing",
        win_with_a_click_between_opens_nothing,
    ),
    (
        "win_key::a_held_windows_key_opens_nothing",
        a_held_windows_key_opens_nothing,
    ),
    (
        "win_key::the_mouse_hook_lives_only_while_the_windows_key_is_down",
        the_mouse_hook_lives_only_while_the_windows_key_is_down,
    ),
    (
        "win_key::a_tap_with_the_launcher_up_puts_it_away",
        a_tap_with_the_launcher_up_puts_it_away,
    ),
    (
        "win_key::with_the_windows_key_off_start_opens",
        win_key::with_the_windows_key_off_start_opens,
    ),
    (
        "win_key::the_windows_key_down_is_handled_within_2_ms",
        the_windows_key_down_is_handled_within_2_ms,
    ),
    (
        "crash::a_panic_in_a_case_leaves_a_backtrace_and_a_dump",
        crash::a_panic_in_a_case_leaves_a_backtrace_and_a_dump,
    ),
    (
        "crash::a_panic_after_a_caught_one_leaves_a_dump_of_its_own",
        crash::a_panic_after_a_caught_one_leaves_a_dump_of_its_own,
    ),
    (
        "hold::the_banner_is_kept_out_of_every_capture",
        hold::the_banner_is_kept_out_of_every_capture,
    ),
    (
        "launcher::the_launcher_shows_and_hides_without_a_transition",
        the_launcher_shows_and_hides_without_a_transition,
    ),
    (
        "launcher::icons_arrive_with_their_rows",
        icons_arrive_with_their_rows,
    ),
    ("launcher::shots", shots),
    ("launcher::shots_light", shots_light),
    ("launcher::shots_oilslick", shots_oilslick),
    (
        "launch::from_pwsh_in_a_pseudoconsole_the_app_starts",
        launch::from_pwsh_in_a_pseudoconsole_the_app_starts,
    ),
    (
        "launch::the_stop_notice_stays_until_it_is_dismissed",
        launch::the_stop_notice_stays_until_it_is_dismissed,
    ),
    (
        "launch::the_first_launch_reaches_the_brain_after_its_start",
        launch::the_first_launch_reaches_the_brain_after_its_start,
    ),
    (
        "launch::a_second_launch_brings_the_launcher_up_in_front_and_a_third_puts_it_away",
        launch::a_second_launch_brings_the_launcher_up_in_front_and_a_third_puts_it_away,
    ),
    (
        "launch::ending_the_supervisor_alone_ends_the_app_and_its_job",
        launch::ending_the_supervisor_alone_ends_the_app_and_its_job,
    ),
    (
        "launch::a_restart_manager_shutdown_ends_the_pair_and_starts_nothing",
        launch::a_restart_manager_shutdown_ends_the_pair_and_starts_nothing,
    ),
    (
        "ime::the_japanese_imes_commit_enter_opens_nothing",
        ime::the_japanese_imes_commit_enter_opens_nothing,
    ),
    (
        "ime::the_korean_imes_commit_enter_opens_the_row",
        ime::the_korean_imes_commit_enter_opens_the_row,
    ),
    (
        "ime::the_pinyin_imes_commit_enter_opens_nothing",
        ime::the_pinyin_imes_commit_enter_opens_nothing,
    ),
];

/// Why the case running now did not run, when it could not: counted apart from the cases that
/// passed, and named in the run's last line.
static NOT_RUN: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Ends the case running now as not run, for `why`; the case returns right after.
pub fn not_run(why: &str) {
    *NOT_RUN.lock().unwrap_or_else(|p| p.into_inner()) = Some(why.to_string());
}

/// libtest options that take a value, so the value is not read as a filter.
const VALUED: &[&str] = &[
    "--test-threads",
    "--format",
    "--color",
    "--logfile",
    "--skip",
    "-Z",
];

/// The cases a run takes, in order.
fn selected<'a>(cases: &'a [(&'a str, fn())], args: &[String]) -> Vec<&'a (&'a str, fn())> {
    let exact = args.iter().any(|a| a == "--exact");
    let (mut filters, mut skips) = (Vec::new(), Vec::new());
    let mut rest = args.iter();
    while let Some(a) = rest.next() {
        if a == "--skip" {
            skips.extend(rest.next().map(String::as_str));
        } else if VALUED.contains(&a.as_str()) {
            rest.next();
        } else if !a.starts_with('-') {
            filters.push(a.as_str());
        }
    }
    let hit = |name: &str, f: &str| if exact { name == f } else { name.contains(f) };
    cases
        .iter()
        .filter(|(name, _)| filters.is_empty() || filters.iter().any(|f| hit(name, f)))
        .filter(|(name, _)| !skips.iter().any(|s| hit(name, s)))
        .collect()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [flag, case] = args.as_slice() {
        if flag == "--child" {
            assert!(
                launcher::CHILDREN.iter().any(|(name, _)| name == case),
                "no child case {case}"
            );
            if launcher::JUDGES_HANDLES.contains(&case.as_str()) {
                // Before anything else runs, so every handle the case's own code makes is seen
                // made ([`made`]).
                if let Err(why) = made::install() {
                    panic!("the handle hooks would not go in: {why}");
                }
            }
            launcher::child(case);
            return;
        }
        if flag == "--thief" {
            front::thief(case);
            return;
        }
    }
    if args.as_slice() == ["--trace-check"] {
        handles::tracing::self_check();
        return;
    }
    if args.as_slice() == ["--made-check"] {
        made::self_check();
        return;
    }
    // What a killed run left loaded, unloaded; `native-real` runs this before and after the
    // suite.
    if args.iter().any(|a| a == "--layouts-restore") {
        for (layout, unloaded) in layouts::restore() {
            println!("layouts-restore: {layout:#x} {unloaded:?}");
        }
        return;
    }
    selection_holds();
    hold::release_holds();
    let cases = selected(CASES, &args);
    if args.iter().any(|a| a == "--list") {
        let ignored = args.iter().any(|a| a == "--ignored");
        let listed: &[&(&str, fn())] = if ignored { &[] } else { &cases };
        for (name, _) in listed {
            println!("{name}: test");
        }
        println!("{} tests, 0 benchmarks", listed.len());
        return;
    }
    // The attribution tools' own checks, on every run, headless: the cycle gate's judgement,
    // the allocation notes, and the census of this process's handles and threads.
    // Each is run whatever the one before it said, and all that failed are named.
    let failed: Vec<&str> = [
        ("the cycle gate's judgement", gate::self_check as fn()),
        ("GPUI's task timings, as the gate counts them", gate::timings_check),
        ("the allocation notes", notes::self_check),
        ("the cycle gate's own blocks", notes::own_self_check),
        ("the shot folder's guard", launcher::removed_check),
        ("the keyboard's re-take forgives only another program", front::forgiveness_holds),
        ("the handle census", handles_hold),
        ("the window census", census::self_check),
        ("the handle trace's decoder", handles::tracing::decode_check),
        ("the kernel's handle trace", trace_in_a_process_of_its_own),
        ("who made each handle, by its stack", made::rules_check),
        ("who made each handle", made_in_a_process_of_its_own),
        ("the long run's rule and its heap reading", long::self_check),
    ]
    .into_iter()
    .filter(|(_, check)| std::panic::catch_unwind(check).is_err())
    .map(|(name, _)| name)
    .collect();
    assert!(failed.is_empty(), "the attribution tools' self-checks failed: {}", failed.join(", "));
    if std::env::var("FLASHRAIL_REAL_WINDOW").as_deref() != Ok("1") {
        println!(
            "real_window: skipped, set FLASHRAIL_REAL_WINDOW=1 (npm run verify:native-real) to run it"
        );
        return;
    }
    // The person's keyboard and mouse are held while the cases run, and given back when the run
    // ends, a failed one included. Taking them back with Esc fails the run, whenever it happens.
    let _hold = hold::take();
    let mut not_run = Vec::new();
    for (name, case) in &cases {
        hold::check();
        hold::keep();
        println!("real_window: {name} ...");
        case();
        hold::check();
        match NOT_RUN.lock().unwrap_or_else(|p| p.into_inner()).take() {
            Some(why) => {
                println!("real_window: {name} NOT RUN: {why}");
                not_run.push(*name);
            }
            None => println!("real_window: {name} ok"),
        }
    }
    hold::check();
    if not_run.is_empty() {
        println!("real_window: {} cases passed", cases.len());
    } else {
        println!(
            "real_window: {} cases passed, {} not run: {}",
            cases.len() - not_run.len(),
            not_run.len(),
            not_run.join(", ")
        );
    }
}

/// The handle census, checked on every run: an Event opened is counted as one more Event, and an
/// unnamed thread this executable starts, its handle kept, is counted as Flashrail's thread, not
/// left out with the OS's, and listed as begun in Flashrail's image.
fn handles_hold() {
    let before = handles::by_type();
    // SAFETY: an unnamed event, closed below.
    let event = unsafe { windows::Win32::System::Threading::CreateEventW(None, true, false, None) }
        .expect("an event");
    let (release, wait) = std::sync::mpsc::channel::<()>();
    let thread = std::thread::spawn(move || {
        let _ = wait.recv();
    });
    let after = handles::by_type();
    let count = |map: &std::collections::BTreeMap<String, usize>, kind: &str| {
        map.get(kind).copied().unwrap_or(0)
    };
    assert_eq!(
        count(&after, "Event"),
        count(&before, "Event") + 1,
        "the handle census missed an event: {before:?} then {after:?}"
    );
    assert_eq!(
        count(&after, "Thread"),
        count(&before, "Thread") + 1,
        "the handle census left out an unnamed thread of Flashrail's: {before:?} then {after:?}"
    );
    let threads = handles::threads();
    assert!(
        threads.iter().filter(|(_, _, own)| *own).count() >= 2,
        "the thread list did not find this executable's threads: {threads:?}"
    );
    let _ = release.send(());
    let _ = thread.join();
    // SAFETY: the event made above.
    let _ = unsafe { windows::Win32::Foundation::CloseHandle(event) };
}

/// The kernel's handle trace, checked in a process of its own: once on, tracing makes a bad
/// handle anywhere in the process fatal, so it never runs in this one.
fn trace_in_a_process_of_its_own() {
    let exe = std::env::current_exe().expect("this executable");
    // The person's streams: what it read (frames, or the lack of them) and why it failed reach
    // this run's output.
    let mut spec = flashrail_core::helper::Spec::person(exe.as_os_str());
    spec.arg("--trace-check");
    let status = flashrail_core::helper::spawn_person(&spec)
        .expect("the trace check starts")
        .wait()
        .expect("the trace check runs");
    assert!(status.success(), "the kernel's handle trace check exited {status}");
}

/// The handle hooks, checked in a process of their own: they rewrite that process's `ntdll`.
fn made_in_a_process_of_its_own() {
    let exe = std::env::current_exe().expect("this executable");
    let mut spec = flashrail_core::helper::Spec::person(exe.as_os_str());
    spec.arg("--made-check");
    let status = flashrail_core::helper::spawn_person(&spec)
        .expect("the hooks' check starts")
        .wait()
        .expect("the hooks' check runs");
    assert!(status.success(), "the handle hooks' check exited {status}");
}

/// The filter, checked on every run before any case: a filtered run that took every case would
/// open real windows for cases nobody asked for.
fn selection_holds() {
    fn nothing() {}
    let probe: &[(&str, fn())] = &[("calls::a", nothing), ("window::opens", nothing)];
    let count = |args: &[&str]| {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        selected(probe, &args).len()
    };
    assert_eq!(count(&[]), 2, "no filter takes every case");
    assert_eq!(count(&["calls::"]), 1, "a positional filter is honoured");
    assert_eq!(
        count(&["window", "--exact"]),
        0,
        "--exact takes whole names"
    );
    assert_eq!(
        count(&["--test-threads", "1"]),
        2,
        "an option's value is not a filter"
    );
    assert_eq!(count(&["--skip", "calls::"]), 1, "--skip leaves names out");
}
