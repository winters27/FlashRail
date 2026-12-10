use std::collections::BTreeMap;
use std::sync::Arc;

use flashrail_core::action::ActionInfo;
use flashrail_core::commands::scripts::Finished as ScriptFinished;
use flashrail_core::launcher::enter::{Follow, Opened};
use flashrail_core::launcher::rows::Row;
use flashrail_core::layouts::Layout;
use flashrail_core::object::{Object, ObjectKind};
use flashrail_core::presenter::Summon;
use flashrail_core::scripts::ScriptArgSpec;
use flashrail_core::shell::Ended;
use flashrail_native::ui::brain::{BrainCall, FakeBrain};
use flashrail_native::ui::launcher::LauncherMode;
use gpui::TestAppContext;

use crate::{open_over, row};

#[gpui::test]
fn quicklink_and_multifield_snippet_with_step_back_work_natively(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeBrain::new());
    brain.set_rows(vec![row("ql:gh", "GitHub", "", "Quicklink")]);
    brain.set_opened(Ok(Opened {
        message: String::new(),
        follow: Follow::FillQuicklink {
            id: "ql-1".into(),
            title: "GitHub".into(),
            link: "https://github.com/search?q={query}".into(),
        },
    }));
    let mut launcher = open_over(cx, brain.clone());
    launcher.pressed("enter");
    assert!(launcher
        .view
        .read_with(launcher.cx, |v, _| matches!(v.mode(), LauncherMode::Prompt(_))));
    launcher.typed("flashrail");
    launcher.pressed("enter");
    assert!(brain
        .calls()
        .contains(&BrainCall::OpenQuicklink("ql-1".into(), "flashrail".into())));
    assert!(launcher
        .view
        .read_with(launcher.cx, |v, _| matches!(v.mode(), LauncherMode::Root)));

    brain.set_opened(Ok(Opened {
        message: String::new(),
        follow: Follow::FillSnippet {
            id: "sn-1".into(),
            title: "Greeting".into(),
            fields: vec!["name".into(), "role".into()],
        },
    }));
    launcher.pressed("enter");
    launcher.typed("Alcie");
    launcher.pressed("enter");
    launcher.pressed("shift-tab");
    assert_eq!(launcher.query(), "Alcie");
    launcher.pressed("backspace");
    launcher.pressed("backspace");
    launcher.pressed("backspace");
    launcher.typed("ice");
    launcher.pressed("enter");
    launcher.typed("Engineer");
    launcher.pressed("enter");

    let mut expected = BTreeMap::new();
    expected.insert("name".into(), "Alice".into());
    expected.insert("role".into(), "Engineer".into());
    assert!(brain
        .calls()
        .contains(&BrainCall::PasteSnippetFilled("sn-1".into(), expected)));
}

#[gpui::test]
fn script_args_output_early_completion_cancel_copy_and_rerun_work(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeBrain::new());
    brain.set_rows(vec![row("script:deploy", "Deploy", "", "Script")]);
    brain.set_opened(Ok(Opened {
        message: String::new(),
        follow: Follow::RunScript {
            path: "C:\\Scripts\\deploy.ps1".into(),
            title: "Deploy".into(),
            args: vec![ScriptArgSpec {
                name: "env".into(),
                optional: false,
            }],
        },
    }));
    brain.set_script_job_result(Ok("job9".into()));
    let mut launcher = open_over(cx, brain.clone());

    launcher.pressed("enter");
    launcher.pressed("enter");
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::Prompt(s) if s.error.is_some()
    )));
    launcher.typed("staging");
    launcher.pressed("enter");
    assert!(brain.calls().contains(&BrainCall::RunScript(
        "C:\\Scripts\\deploy.ps1".into(),
        vec!["staging".into()]
    )));
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::ScriptOutput(s) if s.running && s.job.as_deref() == Some("job9")
    )));

    launcher.pressed("escape");
    assert!(brain.calls().contains(&BrainCall::CancelScript("job9".into())));
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::ScriptOutput(s) if s.cancelling
    )));

    let view = launcher.view.clone();
    launcher.cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.script_done_event(
                ScriptFinished {
                    job: "job9".into(),
                    title: "Deploy".into(),
                    stdout: "partial log".into(),
                    stderr: String::new(),
                    code: None,
                    ended: Ended::Cancelled,
                    truncated: false,
                    took_ms: 42,
                },
                cx,
            );
        });
    });
    launcher.cx.run_until_parked();
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::ScriptOutput(s) if !s.running && s.stdout == "partial log" && s.ended == Ended::Cancelled
    )));

    launcher.pressed("ctrl-c");
    assert!(brain
        .calls()
        .contains(&BrainCall::CopyText("partial log".into())));

    brain.set_script_job_result(Ok("job10".into()));
    launcher.pressed("ctrl-r");
    let runs = brain
        .calls()
        .iter()
        .filter(|c| matches!(c, BrainCall::RunScript(..)))
        .count();
    assert_eq!(runs, 2);

    launcher.cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.script_done_event(
                ScriptFinished {
                    job: "job10".into(),
                    title: "Deploy".into(),
                    stdout: "ok".into(),
                    stderr: String::new(),
                    code: Some(0),
                    ended: Ended::Finished,
                    truncated: false,
                    took_ms: 15,
                },
                cx,
            );
        });
    });
    launcher.cx.run_until_parked();
    launcher.pressed("escape");
    assert!(launcher
        .view
        .read_with(launcher.cx, |v, _| matches!(v.mode(), LauncherMode::Root)));
}

#[gpui::test]
fn panel_rename_move_alias_and_layout_picker_flows_work_end_to_end(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeBrain::new());
    let mut file_row = row("file", "draft.txt", "", "File");
    file_row.id = "file:a".into();
    file_row.target = "C:\\Users\\Brandon\\draft.txt".into();
    file_row.alias = Some("dr".into());
    brain.set_rows(vec![file_row.clone()]);
    brain.set_actions(
        vec![
            ActionInfo {
                id: "flashrail.open".into(),
                title: "Open".into(),
                icon: "ArrowNe".into(),
                primary: true,
                shortcut: None,
                destructive: false,
            },
            ActionInfo {
                id: "flashrail.file.rename".into(),
                title: "Rename".into(),
                icon: "Pencil".into(),
                primary: false,
                shortcut: None,
                destructive: false,
            },
            ActionInfo {
                id: "flashrail.file.move".into(),
                title: "Move to Folder".into(),
                icon: "Folder".into(),
                primary: false,
                shortcut: None,
                destructive: false,
            },
            ActionInfo {
                id: "flashrail.row.alias".into(),
                title: "Set Alias".into(),
                icon: "Pencil".into(),
                primary: false,
                shortcut: None,
                destructive: false,
            },
            ActionInfo {
                id: "flashrail.window.layout".into(),
                title: "Place in Layout".into(),
                icon: "AppWindowGrid2x2".into(),
                primary: false,
                shortcut: None,
                destructive: false,
            },
        ],
        ("Moved draft.txt to Docs".into(), Some(77)),
    );
    brain.set_destinations(Ok(vec![
        Row {
            id: "d:1".into(),
            title: "Archive".into(),
            target: "C:\\Users\\Brandon\\Archive".into(),
            mode: "folder".into(),
            ..Row::default()
        },
        Row {
            id: "d:2".into(),
            title: "Docs".into(),
            target: "C:\\Users\\Brandon\\Docs".into(),
            mode: "folder".into(),
            ..Row::default()
        },
    ]));
    brain.set_layouts(vec![Layout {
        id: "lay-1".into(),
        name: "Left Two-Thirds".into(),
        x: 0.0,
        y: 0.0,
        width: 0.66,
        height: 1.0,
    }]);

    let mut launcher = open_over(cx, brain.clone());

    launcher.pressed("ctrl-k");
    launcher.pressed("down");
    launcher.pressed("enter");
    assert!(launcher
        .view
        .read_with(launcher.cx, |v, _| matches!(v.mode(), LauncherMode::Prompt(_))));
    assert_eq!(launcher.query(), "draft.txt");
    assert_eq!(launcher.view.read_with(launcher.cx, |v, cx| v.selection(cx)), 0..5);
    launcher.typed(":bad");
    launcher.pressed("enter");
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::Prompt(s) if s.error.is_some()
    )));
    let view = launcher.view.clone();
    launcher.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.field().update(cx, |f, cx| f.set_value("final.txt", window, cx));
        });
    });
    launcher.cx.run_until_parked();
    launcher.pressed("enter");
    assert!(brain.calls().contains(&BrainCall::RunActionWithArg(
        "flashrail.file.rename".into(),
        "file:a".into(),
        Some("final.txt".into())
    )));

    launcher.pressed("ctrl-k");
    launcher.pressed("down");
    launcher.pressed("down");
    launcher.pressed("enter");
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::MoveDestination(s) if s.rows.len() == 2
    )));
    launcher.pressed("down");
    launcher.pressed("enter");
    assert!(brain.calls().contains(&BrainCall::RunActionWithArg(
        "flashrail.file.move".into(),
        "file:a".into(),
        Some("C:\\Users\\Brandon\\Docs".into())
    )));

    launcher.pressed("ctrl-k");
    launcher.pressed("down");
    launcher.pressed("down");
    launcher.pressed("down");
    launcher.pressed("enter");
    assert_eq!(launcher.query(), "dr");
    assert_eq!(launcher.view.read_with(launcher.cx, |v, cx| v.selection(cx)), 0..2);
    launcher.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.field().update(cx, |f, cx| f.set_value("", window, cx));
        });
    });
    launcher.cx.run_until_parked();
    launcher.pressed("enter");
    assert!(brain.calls().contains(&BrainCall::RunActionWithArg(
        "flashrail.row.alias.clear".into(),
        "file:a".into(),
        None
    )));

    launcher.pressed("ctrl-k");
    launcher.pressed("down");
    launcher.pressed("down");
    launcher.pressed("down");
    launcher.pressed("down");
    launcher.pressed("enter");
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::LayoutPicker(s) if s.filtered.len() == 1
    )));
    launcher.pressed("enter");
    assert!(brain.calls().contains(&BrainCall::RunActionWithArg(
        "flashrail.window.layout".into(),
        "file:a".into(),
        Some("lay-1".into())
    )));
}

#[gpui::test]
fn act_on_selection_auto_opens_panel_for_single_and_stays_closed_for_multiple(
    cx: &mut TestAppContext,
) {
    let brain = Arc::new(FakeBrain::new());
    brain.set_actions(
        vec![
            ActionInfo {
                id: "flashrail.open".into(),
                title: "Open".into(),
                icon: "ArrowNe".into(),
                primary: true,
                shortcut: None,
                destructive: false,
            },
            ActionInfo {
                id: "flashrail.file.rename".into(),
                title: "Rename".into(),
                icon: "Pencil".into(),
                primary: false,
                shortcut: None,
                destructive: false,
            },
        ],
        ("Opened".into(), None),
    );
    let mut launcher = open_over(cx, brain.clone());
    let view = launcher.view.clone();

    let one = vec![Object {
        kind: ObjectKind::File,
        id: "sel:one".into(),
        target: "C:\\Users\\Brandon\\notes.md".into(),
        title: "notes.md".into(),
        mode: "file".into(),
        address: None,
        program: None,
    }];
    launcher.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.summoned_for(&Summon::ActOn(one), window, cx);
        });
    });
    launcher.cx.run_until_parked();
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::Selection(s) if s.panel_open && s.all_rows.len() == 1
    )));

    launcher.pressed("down");
    launcher.pressed("enter");
    assert!(launcher
        .view
        .read_with(launcher.cx, |v, _| matches!(v.mode(), LauncherMode::Prompt(_))));
    launcher.pressed("escape");
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::Selection(s) if !s.panel_open && s.all_rows.len() == 1
    )));

    let two = vec![
        Object {
            kind: ObjectKind::File,
            id: "sel:1".into(),
            target: "C:\\Users\\Brandon\\a.txt".into(),
            title: "a.txt".into(),
            mode: "file".into(),
            address: None,
            program: None,
        },
        Object {
            kind: ObjectKind::Text,
            id: "sel:2".into(),
            target: "Selected paragraph".into(),
            title: "Selection".into(),
            mode: "text".into(),
            address: None,
            program: None,
        },
    ];
    launcher.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.summoned_for(&Summon::ActOn(two), window, cx);
        });
    });
    launcher.cx.run_until_parked();
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::Selection(s) if !s.panel_open && s.all_rows.len() == 2
    )));
    launcher.pressed("down");
    launcher.pressed("enter");
    assert!(brain
        .calls()
        .contains(&BrainCall::RunAction("flashrail.open".into(), "sel:2".into())));
}

#[gpui::test]
fn script_early_done_pre_job_cancel_and_reset_on_summon_preservation(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeBrain::new());
    brain.set_rows(vec![row("script:fast", "Fast Script", "", "Script")]);
    brain.set_opened(Ok(Opened {
        message: String::new(),
        follow: Follow::RunScript {
            path: "C:\\Scripts\\fast.ps1".into(),
            title: "Fast Script".into(),
            args: Vec::new(),
        },
    }));
    brain.set_script_job_result(Ok("job-early".into()));
    brain.hold_run_script();

    let mut launcher = open_over(cx, brain.clone());
    let view = launcher.view.clone();

    launcher.pressed("enter");
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::ScriptOutput(s) if s.running && s.job.is_none()
    )));

    launcher.cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.script_done_event(
                ScriptFinished {
                    job: "job-early".into(),
                    title: "Fast Script".into(),
                    stdout: "hello".into(),
                    stderr: "warn".into(),
                    code: Some(0),
                    ended: Ended::Finished,
                    truncated: false,
                    took_ms: 9,
                },
                cx,
            );
        });
    });
    brain.let_asks_go();
    launcher.cx.run_until_parked();
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::ScriptOutput(s) if !s.running && s.stdout == "hello" && s.stderr == "warn"
    )));

    launcher.pressed("ctrl-c");
    assert!(brain
        .calls()
        .contains(&BrainCall::CopyText("hello\n\n--- stderr ---\nwarn".into())));

    brain.set_reset_on_summon(true);
    launcher.cx.update(|window, cx| {
        view.update(cx, |v, cx| v.summoned(window, cx));
    });
    launcher.cx.run_until_parked();
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::ScriptOutput(_)
    )));

    brain.set_script_job_result(Ok("job-late".into()));
    brain.hold_run_script();
    launcher.pressed("ctrl-r");
    launcher.pressed("escape");
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::ScriptOutput(s) if s.running && s.cancelling && s.job.is_none()
    )));
    brain.let_asks_go();
    launcher.cx.run_until_parked();
    assert!(brain
        .calls()
        .contains(&BrainCall::CancelScript("job-late".into())));
}

#[gpui::test]
fn move_destination_and_layout_picker_defer_enter_while_loading(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeBrain::new());
    let mut file_row = row("file", "spec.pdf", "", "File");
    file_row.id = "file:spec".into();
    file_row.target = "C:\\Users\\Brandon\\spec.pdf".into();
    brain.set_rows(vec![file_row.clone()]);
    brain.set_actions(
        vec![
            ActionInfo {
                id: "flashrail.file.move".into(),
                title: "Move to Folder".into(),
                icon: "Folder".into(),
                primary: false,
                shortcut: None,
                destructive: false,
            },
            ActionInfo {
                id: "flashrail.window.layout".into(),
                title: "Place in Layout".into(),
                icon: "AppWindowGrid2x2".into(),
                primary: false,
                shortcut: None,
                destructive: false,
            },
        ],
        ("Done".into(), None),
    );
    brain.set_destinations(Ok(vec![Row {
        id: "d:docs".into(),
        title: "Docs".into(),
        target: "C:\\Users\\Brandon\\Docs".into(),
        mode: "folder".into(),
        ..Row::default()
    }]));
    brain.set_layouts(vec![Layout {
        id: "lay-wide".into(),
        name: "Wide".into(),
        x: 0.0,
        y: 0.0,
        width: 0.66,
        height: 1.0,
    }]);

    let mut launcher = open_over(cx, brain.clone());

    brain.hold_destinations();
    launcher.pressed("ctrl-k");
    launcher.pressed("enter");
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::MoveDestination(s) if s.loading
    )));
    launcher.pressed("enter");
    assert!(!brain.calls().iter().any(|c| matches!(
        c,
        BrainCall::RunActionWithArg(id, ..) if id == "flashrail.file.move"
    )));
    brain.let_asks_go();
    launcher.cx.run_until_parked();
    assert!(brain.calls().contains(&BrainCall::RunActionWithArg(
        "flashrail.file.move".into(),
        "file:spec".into(),
        Some("C:\\Users\\Brandon\\Docs".into())
    )));

    brain.hold_layouts();
    launcher.pressed("ctrl-k");
    launcher.pressed("down");
    launcher.pressed("enter");
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::LayoutPicker(s) if s.loading
    )));
    launcher.pressed("enter");
    assert!(!brain
        .calls()
        .iter()
        .any(|c| matches!(c, BrainCall::OpenSettings(_))));
    brain.let_asks_go();
    launcher.cx.run_until_parked();
    assert!(brain.calls().contains(&BrainCall::RunActionWithArg(
        "flashrail.window.layout".into(),
        "file:spec".into(),
        Some("lay-wide".into())
    )));
}

#[gpui::test]
fn switcher_actions_include_window_layout_and_return_to_switcher(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeBrain::new());
    let mut win_row = row("window", "Code", "", "Window");
    win_row.id = "win:42".into();
    win_row.target = "42".into();
    brain.set_switcher_windows(vec![win_row]);
    brain.set_actions(
        vec![ActionInfo {
            id: "flashrail.window.layout".into(),
            title: "Place in Layout".into(),
            icon: "AppWindowGrid2x2".into(),
            primary: false,
            shortcut: None,
            destructive: false,
        }],
        ("Placed Code".into(), Some(12)),
    );
    brain.set_layouts(vec![Layout {
        id: "lay-left".into(),
        name: "Left".into(),
        x: 0.0,
        y: 0.0,
        width: 0.5,
        height: 1.0,
    }]);

    let mut launcher = open_over(cx, brain.clone());
    let view = launcher.view.clone();
    launcher.cx.update(|window, cx| {
        view.update(cx, |v, cx| v.summoned_for(&Summon::Switcher, window, cx));
    });
    launcher.cx.run_until_parked();

    launcher.pressed("ctrl-k");
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::Switcher(s) if s.actions_open && s.panel_actions.iter().any(|a| a.id == "flashrail.window.layout")
    )));
    launcher.pressed("enter");
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::LayoutPicker(_)
    )));
    launcher.pressed("enter");
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::Switcher(_)
    )));
    launcher.pressed("ctrl-z");
    assert!(brain.calls().contains(&BrainCall::Undo(12)));
}

#[gpui::test]
fn selection_defers_loading_updates_paths_on_rename_and_supports_undo(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeBrain::new());
    brain.set_actions(
        vec![
            ActionInfo {
                id: "flashrail.copyPath".into(),
                title: "Copy Path".into(),
                icon: "Clipboard".into(),
                primary: true,
                shortcut: None,
                destructive: false,
            },
            ActionInfo {
                id: "flashrail.file.rename".into(),
                title: "Rename".into(),
                icon: "Pencil".into(),
                primary: false,
                shortcut: None,
                destructive: false,
            },
        ],
        ("Renamed".into(), Some(88)),
    );

    let mut launcher = open_over(cx, brain.clone());
    let view = launcher.view.clone();

    let two = vec![
        Object {
            kind: ObjectKind::File,
            id: "sel:1".into(),
            target: "C:\\Users\\Brandon\\first.txt".into(),
            title: "first.txt".into(),
            mode: "file".into(),
            address: None,
            program: None,
        },
        Object {
            kind: ObjectKind::File,
            id: "sel:2".into(),
            target: "C:\\Users\\Brandon\\second.txt".into(),
            title: "second.txt".into(),
            mode: "file".into(),
            address: None,
            program: None,
        },
    ];
    launcher.cx.update(|window, cx| {
        view.update(cx, |v, cx| v.summoned_for(&Summon::ActOn(two), window, cx));
    });
    launcher.cx.run_until_parked();

    brain.hold_actions();
    launcher.pressed("down");
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::Selection(s) if s.actions_loading && s.actions.is_empty()
    )));
    launcher.pressed("enter");
    assert!(!brain
        .calls()
        .iter()
        .any(|c| matches!(c, BrainCall::RunAction(..))));
    brain.let_asks_go();
    launcher.cx.run_until_parked();
    assert!(brain
        .calls()
        .contains(&BrainCall::RunAction("flashrail.copyPath".into(), "sel:2".into())));
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::Selection(_)
    )));

    launcher.pressed("ctrl-k");
    launcher.pressed("down");
    launcher.pressed("enter");
    launcher.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.field().update(cx, |f, cx| f.set_value("renamed.txt", window, cx));
        });
    });
    launcher.cx.run_until_parked();
    launcher.pressed("enter");
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::Selection(s)
            if s.objects.iter().any(|o| o.id == "sel:2" && o.title == "renamed.txt" && o.target.ends_with("renamed.txt"))
    )));
    launcher.pressed("ctrl-z");
    assert!(brain.calls().contains(&BrainCall::Undo(88)));
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::Selection(s)
            if s.objects.iter().any(|o| o.id == "sel:2" && o.title == "second.txt" && o.target.ends_with("second.txt"))
    )));

    launcher.typed("second");
    launcher.pressed("enter");
    launcher.pressed("ctrl-z");
    let undo_calls = brain
        .calls()
        .iter()
        .filter(|c| matches!(c, BrainCall::Undo(88)))
        .count();
    assert_eq!(undo_calls, 2);

    launcher.pressed("enter");
    brain.hold_actions();
    let one = vec![Object {
        kind: ObjectKind::File,
        id: "sel:single".into(),
        target: "C:\\Users\\Brandon\\single.txt".into(),
        title: "single.txt".into(),
        mode: "file".into(),
        address: None,
        program: None,
    }];
    launcher.cx.update(|window, cx| {
        view.update(cx, |v, cx| v.summoned_for(&Summon::ActOn(one), window, cx));
    });
    launcher.cx.run_until_parked();
    launcher.pressed("ctrl-z");
    let undo_calls_after_resummon = brain
        .calls()
        .iter()
        .filter(|c| matches!(c, BrainCall::Undo(88)))
        .count();
    assert_eq!(undo_calls_after_resummon, 2);
    launcher.typed("re");
    brain.let_asks_go();
    launcher.cx.run_until_parked();
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::Selection(s) if s.panel_open && s.panel_filter == "re"
    )));
}

#[gpui::test]
fn prompt_shift_tab_preserves_drafts_and_never_exits_at_step_zero(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeBrain::new());
    brain.set_rows(vec![row("sn:multi", "Multi", "", "Snippet")]);
    brain.set_opened(Ok(Opened {
        message: String::new(),
        follow: Follow::FillSnippet {
            id: "sn-2".into(),
            title: "Multi".into(),
            fields: vec!["first".into(), "second".into()],
        },
    }));
    let mut launcher = open_over(cx, brain.clone());

    launcher.pressed("enter");
    launcher.typed("alpha");
    launcher.pressed("shift-tab");
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::Prompt(_)
    )));
    assert_eq!(launcher.query(), "alpha");

    launcher.pressed("tab");
    launcher.typed("beta-draft");
    launcher.pressed("shift-tab");
    assert_eq!(launcher.query(), "alpha");
    launcher.pressed("tab");
    assert_eq!(launcher.query(), "beta-draft");
    launcher.pressed("enter");

    let mut expected = BTreeMap::new();
    expected.insert("first".into(), "alpha".into());
    expected.insert("second".into(), "beta-draft".into());
    assert!(brain
        .calls()
        .contains(&BrainCall::PasteSnippetFilled("sn-2".into(), expected)));
}
