//! Headless GPUI behavioral tests for Wave 4B: native Raycast extension views
//! (`List`, `Grid`, `Detail`, `Form`, `ActionPanel`, `Submenu`, `Dropdown`,
//! `Pagination`, `Navigation`, `Toast`, `EmptyView`, `OpenPreferences`) and the
//! runtime capability approval card (`AiAsking`).

use std::sync::Arc;
use std::time::Duration;

use flashrail_core::ai::approval::Asking;
use flashrail_core::commands::launch::LaunchedCommand;
use flashrail_core::exthost::api::UiEvent;
use flashrail_core::launcher::enter::{ExtensionLaunch, Follow, Opened};
use flashrail_core::launcher::question;
use flashrail_core::launcher::rows::{row as build_row, Row};
use flashrail_core::presenter::Summon;
use flashrail_core::registry::SearchResult;
use flashrail_native::ui::brain::{BrainCall, FakeBrain};
use flashrail_native::ui::launcher::LauncherMode;
use gpui::TestAppContext;
use serde_json::{json, Map};

use crate::{open_over, Launcher};

fn drawn(launcher: &mut Launcher) {
    launcher.cx.run_until_parked();
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
}

fn launch(session: &str, ext: &str, cmd: &str) -> ExtensionLaunch {
    ExtensionLaunch {
        session: session.into(),
        title: "Demo Command".into(),
        extension_title: "Demo Ext".into(),
        extension: ext.into(),
        command: cmd.into(),
        stored_fields: Map::new(),
    }
}

fn ext_row(extension: &str, command: &str, mode: &str, title: &str) -> Row {
    build_row(&SearchResult {
        id: format!("{extension}:{command}"),
        extension: extension.into(),
        extension_title: extension.into(),
        title: title.into(),
        subtitle: String::new(),
        mode: mode.into(),
        entrypoint: String::new(),
        icon: None,
        panel: None,
        toggle: None,
        matched: Vec::new(),
        alias: None,
        heading: None,
        strong: false,
        learned: false,
    })
}

#[gpui::test]
fn extension_list_renders_filters_dropdown_paginates_actions_and_unloads(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeBrain::new());
    let row = ext_row("github", "search-prs", "view", "Search Pull Requests");
    assert_eq!(row.kind, "Command");
    assert_eq!(row.extension_slug(), Some("github"));
    brain.set_rows(vec![row]);
    brain.set_opened(Ok(Opened {
        message: String::new(),
        follow: Follow::OpenExtension(launch("sess-1", "github", "search-prs")),
    }));

    let mut launcher = open_over(cx, brain);

    let view = launcher.view.clone();
    launcher.cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.extension_ui_event(
                UiEvent::Render {
                    session: "sess-1".into(),
                    ops: json!([
                        { "op": "create", "id": 1, "$t": "List", "props": {
                            "searchBarPlaceholder": "Find PRs...",
                            "onSearchTextChange": { "$handler": "h_search" },
                            "pagination": { "hasMore": true, "pageSize": 2, "onLoadMore": { "$handler": "h_more" } }
                        }},
                        { "op": "create", "id": 2, "$t": "$slot", "props": { "name": "searchBarAccessory" } },
                        { "op": "create", "id": 3, "$t": "List.Dropdown", "props": {
                            "id": "state", "storeValue": true, "defaultValue": "open",
                            "onChange": { "$handler": "h_dd" }
                        }},
                        { "op": "create", "id": 4, "$t": "List.Dropdown.Item", "props": { "value": "open", "title": "Open" } },
                        { "op": "create", "id": 5, "$t": "List.Dropdown.Item", "props": { "value": "closed", "title": "Closed" } },
                        { "op": "append", "parent": 3, "child": 4 },
                        { "op": "append", "parent": 3, "child": 5 },
                        { "op": "append", "parent": 2, "child": 3 },
                        { "op": "append", "parent": 1, "child": 2 },
                        { "op": "create", "id": 10, "$t": "List.Item", "props": { "id": "pr-1", "title": "Fix GPU backdrop" } },
                        { "op": "create", "id": 11, "$t": "$slot", "props": { "name": "actions" } },
                        { "op": "create", "id": 12, "$t": "ActionPanel", "props": {} },
                        { "op": "create", "id": 13, "$t": "Action.CopyToClipboard", "props": {
                            "title": "Copy URL", "content": "https://example.com/1",
                            "shortcut": { "modifiers": ["ctrl", "shift"], "key": "c" }
                        }},
                        { "op": "create", "id": 14, "$t": "ActionPanel.Submenu", "props": { "title": "Status" } },
                        { "op": "create", "id": 15, "$t": "Action", "props": { "title": "Merge PR", "onAction": { "$handler": "h_merge" } } },
                        { "op": "append", "parent": 14, "child": 15 },
                        { "op": "append", "parent": 12, "child": 13 },
                        { "op": "append", "parent": 12, "child": 14 },
                        { "op": "append", "parent": 11, "child": 12 },
                        { "op": "append", "parent": 10, "child": 11 },
                        { "op": "create", "id": 20, "$t": "List.Item", "props": { "id": "pr-2", "title": "Add table parser" } },
                        { "op": "append", "parent": 1, "child": 10 },
                        { "op": "append", "parent": 1, "child": 20 },
                        { "op": "append", "parent": 0, "child": 1 }
                    ]),
                },
                cx,
            );
        });
    });

    launcher.pressed("enter");
    launcher.cx.run_until_parked();

    assert!(launcher
        .view
        .read_with(launcher.cx, |v, _| matches!(v.mode(), LauncherMode::Extension(_))));
    assert!(launcher.calls().contains(&BrainCall::ActivateHandler(
        "sess-1".into(),
        "h_dd".into(),
        Some(json!(["open"]))
    )));

    launcher.pressed("down");
    launcher.cx.run_until_parked();
    assert!(launcher.calls().contains(&BrainCall::ActivateHandler(
        "sess-1".into(),
        "h_more".into(),
        None
    )));

    launcher.pressed("up");
    launcher.pressed("ctrl-shift-c");
    launcher.cx.run_until_parked();
    assert!(launcher.calls().iter().any(|c| matches!(
        c,
        BrainCall::PerformBuiltin(s, tag, _) if s == "sess-1" && tag == "Action.CopyToClipboard"
    )));

    launcher.pressed("ctrl-p");
    launcher.pressed("down");
    launcher.pressed("enter");
    launcher.cx.run_until_parked();
    assert!(launcher.calls().contains(&BrainCall::RememberExtensionField(
        "github".into(),
        "search-prs".into(),
        "state".into(),
        json!("closed"),
    )));

    launcher.pressed("ctrl-k");
    launcher.pressed("down");
    launcher.pressed("enter");
    launcher.pressed("enter");
    launcher.cx.run_until_parked();
    assert!(launcher.calls().contains(&BrainCall::ActivateHandler(
        "sess-1".into(),
        "h_merge".into(),
        None
    )));

    launcher.pressed("ctrl-,");
    launcher.cx.run_until_parked();
    assert!(launcher
        .calls()
        .contains(&BrainCall::OpenSettings(Some("extensions:github".into()))));

    launcher.typed("gpu");
    launcher.cx.run_until_parked();
    launcher.pressed("escape");
    launcher.cx.run_until_parked();
    assert!(launcher
        .view
        .read_with(launcher.cx, |v, _| matches!(v.mode(), LauncherMode::Extension(e) if e.query.is_empty())));
    assert!(launcher.calls().contains(&BrainCall::ActivateHandler(
        "sess-1".into(),
        "h_search".into(),
        Some(json!([""])),
    )));

    launcher.pressed("escape");
    launcher.cx.run_until_parked();
    assert!(launcher
        .view
        .read_with(launcher.cx, |v, _| matches!(v.mode(), LauncherMode::Root)));
    assert!(launcher
        .calls()
        .contains(&BrainCall::UnloadExtension("sess-1".into())));
}

#[gpui::test]
fn extension_grid_navigation_push_pop_set_search_text_and_closed(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeBrain::new());
    brain.set_rows(vec![ext_row("colors", "grid", "view", "Color Grid")]);
    brain.set_opened(Ok(Opened {
        message: String::new(),
        follow: Follow::OpenExtension(launch("sess-grid", "colors", "grid")),
    }));

    let mut launcher = open_over(cx, brain);
    launcher.cx.update(|window, _| window.activate_window());
    launcher.pressed("enter");
    drawn(&mut launcher);

    let view = launcher.view.clone();
    launcher.cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.extension_ui_event(
                UiEvent::Render {
                    session: "sess-grid".into(),
                    ops: json!([
                        { "op": "create", "id": 1, "$t": "Grid", "props": {
                            "columns": 2,
                            "onSearchTextChange": { "$handler": "h_search" }
                        }},
                        { "op": "create", "id": 2, "$t": "Grid.Item", "props": { "title": "A" } },
                        { "op": "create", "id": 3, "$t": "Grid.Item", "props": { "title": "B" } },
                        { "op": "create", "id": 4, "$t": "Grid.Item", "props": { "title": "C" } },
                        { "op": "create", "id": 5, "$t": "Grid.Item", "props": { "title": "D" } },
                        { "op": "append", "parent": 1, "child": 2 },
                        { "op": "append", "parent": 1, "child": 3 },
                        { "op": "append", "parent": 1, "child": 4 },
                        { "op": "append", "parent": 1, "child": 5 },
                        { "op": "append", "parent": 0, "child": 1 }
                    ]),
                },
                cx,
            );
        });
    });
    launcher.cx.run_until_parked();

    launcher.pressed("right");
    launcher.pressed("down");
    let sel_after_rd = launcher.view.read_with(launcher.cx, |v, _| match v.mode() {
        LauncherMode::Extension(e) => e.selected,
        _ => 99,
    });
    assert_eq!(sel_after_rd, 3);
    launcher.pressed("left");
    launcher.pressed("up");
    let sel_after_lu = launcher.view.read_with(launcher.cx, |v, _| match v.mode() {
        LauncherMode::Extension(e) => e.selected,
        _ => 99,
    });
    assert_eq!(sel_after_lu, 0);

    let view = launcher.view.clone();
    launcher.cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.extension_ui_event(
                UiEvent::SetSearchText {
                    session: "sess-grid".into(),
                    text: "blue".into(),
                },
                cx,
            );
        });
    });
    launcher.cx.run_until_parked();
    assert!(!launcher.calls().iter().any(|c| matches!(
        c,
        BrainCall::ActivateHandler(s, h, _) if s == "sess-grid" && h == "h_search"
    )));

    let view = launcher.view.clone();
    launcher.cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.extension_ui_event(
                UiEvent::Navigation {
                    session: "sess-grid".into(),
                    depth: 2,
                    pop: "h_pop".into(),
                },
                cx,
            );
        });
    });
    launcher.cx.run_until_parked();
    launcher.pressed("escape");
    launcher.cx.run_until_parked();
    assert!(launcher.calls().contains(&BrainCall::ActivateHandler(
        "sess-grid".into(),
        "h_pop".into(),
        None
    )));
    assert!(launcher
        .view
        .read_with(launcher.cx, |v, _| matches!(v.mode(), LauncherMode::Extension(_))));

    let view = launcher.view.clone();
    launcher.cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.extension_ui_event(
                UiEvent::ShowToast {
                    session: "sess-grid".into(),
                    id: "t1".into(),
                    title: "Saved".into(),
                    message: String::new(),
                    style: "success".into(),
                    actions: json!([{
                        "title": "Retry",
                        "handler": "h_retry",
                        "shortcut": { "modifiers": ["ctrl"], "key": "r" }
                    }]),
                },
                cx,
            );
        });
    });
    launcher.pressed("ctrl-r");
    launcher.cx.run_until_parked();
    assert!(launcher.calls().contains(&BrainCall::ActivateHandler(
        "sess-grid".into(),
        "h_retry".into(),
        None
    )));

    let view = launcher.view.clone();
    launcher.cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.extension_ui_event(
                UiEvent::OpenPreferences {
                    session: "sess-grid".into(),
                    extension: "colors".into(),
                    command: Some("grid".into()),
                },
                cx,
            );
        });
    });
    assert!(launcher
        .calls()
        .contains(&BrainCall::OpenSettings(Some("extensions:colors:grid".into()))));

    let view = launcher.view.clone();
    launcher.cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.extension_ui_event(
                UiEvent::Closed {
                    session: "sess-grid".into(),
                    reason: "idle".into(),
                },
                cx,
            );
        });
    });
    launcher.cx.run_until_parked();
    assert!(launcher
        .view
        .read_with(launcher.cx, |v, _| matches!(v.mode(), LauncherMode::Root)));
    assert!(!launcher
        .calls()
        .contains(&BrainCall::UnloadExtension("sess-grid".into())));
}

#[gpui::test]
fn extension_form_seeds_survives_file_picker_hide_and_submits(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeBrain::new());
    let mut stored = Map::new();
    stored.insert("repo".into(), json!("winters27/Sill"));
    brain.set_ext_stored_fields(stored);
    brain.set_ext_picked_files(vec!["C:\\demo\\trace.png".into()]);
    brain.set_reset_on_summon(true);
    brain.set_rows(vec![ext_row("linear", "create", "view", "Create Issue")]);
    brain.set_opened(Ok(Opened {
        message: String::new(),
        follow: Follow::OpenExtension(launch("sess-form", "linear", "create")),
    }));

    let mut launcher = open_over(cx, brain);
    launcher.cx.update(|window, _| window.activate_window());
    launcher.pressed("enter");
    drawn(&mut launcher);

    let view = launcher.view.clone();
    launcher.cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.extension_ui_event(
                UiEvent::Render {
                    session: "sess-form".into(),
                    ops: json!([
                        { "op": "create", "id": 1, "$t": "Form", "props": { "navigationTitle": "New Issue" } },
                        { "op": "create", "id": 2, "$t": "Form.TextField", "props": {
                            "id": "repo", "title": "Repository", "storeValue": true, "defaultValue": "fallback",
                            "onBlur": { "$handler": "h_blur_repo" }
                        }},
                        { "op": "create", "id": 7, "$t": "Form.TextField", "props": {
                            "id": "controlled", "title": "Controlled", "value": "synced-by-useForm"
                        }},
                        { "op": "create", "id": 8, "$t": "Form.FilePicker", "props": {
                            "id": "files", "title": "Attachments", "canChooseFiles": true
                        }},
                        { "op": "create", "id": 3, "$t": "Form.Checkbox", "props": { "id": "draft", "label": "Draft", "defaultValue": true } },
                        { "op": "create", "id": 4, "$t": "$slot", "props": { "name": "actions" } },
                        { "op": "create", "id": 5, "$t": "ActionPanel", "props": {} },
                        { "op": "create", "id": 6, "$t": "Action.SubmitForm", "props": { "title": "Submit", "onSubmit": { "$handler": "h_submit" } } },
                        { "op": "append", "parent": 5, "child": 6 },
                        { "op": "append", "parent": 4, "child": 5 },
                        { "op": "append", "parent": 1, "child": 2 },
                        { "op": "append", "parent": 1, "child": 7 },
                        { "op": "append", "parent": 1, "child": 8 },
                        { "op": "append", "parent": 1, "child": 3 },
                        { "op": "append", "parent": 1, "child": 4 },
                        { "op": "append", "parent": 0, "child": 1 }
                    ]),
                },
                cx,
            );
        });
    });
    drawn(&mut launcher);

    // Tab advances focus (repo -> controlled -> files) and fires repo's onBlur.
    launcher.pressed("tab");
    drawn(&mut launcher);
    assert!(launcher.calls().iter().any(|c| matches!(
        c,
        BrainCall::ActivateHandler(s, h, Some(args))
            if s == "sess-form" && h == "h_blur_repo" && args[0]["target"]["id"] == json!("repo")
    )));
    launcher.pressed("tab");
    drawn(&mut launcher);

    // Activate FilePicker via Space: the async picker finishes BEFORE resummon,
    // and preserve_across_picker_summon must still keep the Form open across put_away + summoned.
    launcher.pressed("space");
    launcher.cx.run_until_parked();
    let view = launcher.view.clone();
    launcher.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.put_away(window, cx);
            v.summoned(window, cx);
        });
    });
    launcher.cx.run_until_parked();
    assert!(
        launcher
            .view
            .read_with(launcher.cx, |v, _| matches!(v.mode(), LauncherMode::Extension(_))),
        "Form must stay open across FilePicker hide/resummon even after picker resolves first"
    );

    launcher.pressed("ctrl-enter");
    launcher.cx.run_until_parked();
    assert!(launcher.calls().iter().any(|c| matches!(
        c,
        BrainCall::ActivateHandler(s, h, Some(args))
            if s == "sess-form"
                && h == "h_submit"
                && args[0]["repo"] == json!("winters27/Sill")
                && args[0]["controlled"] == json!("synced-by-useForm")
                && args[0]["files"] == json!(["C:\\demo\\trace.png"])
                && args[0]["draft"] == json!(true)
    )));
    assert!(launcher.calls().contains(&BrainCall::RememberExtensionField(
        "linear".into(),
        "create".into(),
        "repo".into(),
        json!("winters27/Sill"),
    )));
}

#[gpui::test]
fn permission_card_enforces_settle_guard_and_root_ctrl_comma_deep_links(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeBrain::new());
    let row = ext_row("spotify", "play", "no-view", "Play Pause");
    assert_eq!(row.kind, "Command");
    brain.set_rows(vec![row]);
    let mut launcher = open_over(cx, brain);
    launcher.cx.update(|window, _| window.activate_window());
    drawn(&mut launcher);

    launcher.pressed("ctrl-,");
    launcher.cx.run_until_parked();
    assert!(launcher
        .calls()
        .contains(&BrainCall::OpenSettings(Some("extensions:spotify".into()))));

    let ask1 = Asking {
        id: "perm-1".into(),
        title: "Allow Spotify to control local playback?".into(),
        subject: "Extension: Spotify".into(),
        touches: "Controls local playback".into(),
        instead: None,
        lasting: Some("Remembered for Spotify".into()),
    };
    launcher.brain.set_ai_asking(Some(ask1.clone()));
    let view = launcher.view.clone();
    launcher.cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.show_permission_ask(Some(ask1), cx);
        });
    });
    drawn(&mut launcher);

    // Tab moves focus to Allow, but immediate Enter is blocked by question::SETTLE.
    launcher.pressed("tab");
    launcher.pressed("enter");
    assert!(!launcher
        .calls()
        .iter()
        .any(|c| matches!(c, BrainCall::AiDecide(_, _))));

    // Stray typing resets focus back to Deny and restarts settle.
    launcher.pressed("a");
    // Right on Deny stays on Deny (never silently wraps to Allow).
    launcher.pressed("right");
    launcher
        .cx
        .background_executor
        .advance_clock(question::SETTLE + Duration::from_millis(50));
    launcher.cx.run_until_parked();
    launcher.pressed("enter");
    assert!(launcher
        .calls()
        .contains(&BrainCall::AiDecide("perm-1".into(), false)));

    let ask2 = Asking {
        id: "perm-2".into(),
        title: "Allow Clipboard Read?".into(),
        subject: "Extension: Linear".into(),
        touches: "Reads clipboard".into(),
        instead: None,
        lasting: None,
    };
    launcher.brain.set_ai_asking(Some(ask2.clone()));
    let view = launcher.view.clone();
    launcher.cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.show_permission_ask(Some(ask2), cx);
        });
    });
    drawn(&mut launcher);
    // Hide + resummon while focused on Allow resets to Deny and restarts settle.
    launcher.pressed("tab");
    let view = launcher.view.clone();
    launcher.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.put_away(window, cx);
            v.summoned(window, cx);
        });
    });
    drawn(&mut launcher);
    launcher.pressed("tab");
    let settle_gen_after_tab = launcher
        .view
        .read_with(launcher.cx, |v, _| v.permission_settle_gen());
    assert!(settle_gen_after_tab.unwrap_or(0) > 0);
    launcher.pressed("enter");
    assert!(!launcher
        .calls()
        .contains(&BrainCall::AiDecide("perm-2".into(), true)));

    launcher
        .cx
        .background_executor
        .advance_clock(question::SETTLE + Duration::from_millis(50));
    launcher.cx.run_until_parked();
    launcher.pressed("enter");
    assert!(launcher
        .calls()
        .contains(&BrainCall::AiDecide("perm-2".into(), true)));
}

#[gpui::test]
fn summon_run_opens_extension_view_natively(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeBrain::new());
    brain.set_launched(Ok(LaunchedCommand {
        session: "sess-hotkey".into(),
        title: "Search Issues".into(),
        extension_title: "Linear".into(),
        extension: "linear".into(),
        command: "search-issues".into(),
        mode: "view".into(),
        message: String::new(),
        toggle: None,
        stored_fields: Map::new(),
    }));

    let launcher = open_over(cx, brain);
    let view = launcher.view.clone();
    launcher.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.summoned_for(&Summon::Run("linear:search-issues".into()), window, cx);
        });
    });
    launcher.cx.run_until_parked();
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::Extension(ext) if ext.session == "sess-hotkey" && ext.extension == "linear"
    )));
}

#[gpui::test]
fn launch_command_from_a_widget_opens_that_command_with_its_inputs(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeBrain::new());
    brain.set_launched(Ok(LaunchedCommand {
        session: "sess-pokemon".into(),
        title: "Search Pokémon".into(),
        extension_title: "Pokédex".into(),
        extension: "pokedex".into(),
        command: "pokemon".into(),
        mode: "view".into(),
        message: String::new(),
        toggle: None,
        stored_fields: Map::new(),
    }));
    let launcher = open_over(cx, brain.clone());
    let view = launcher.view.clone();
    let mut arguments = Map::new();
    arguments.insert("search".into(), json!("25"));
    launcher.cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.extension_ui_event(
                UiEvent::LaunchCommand {
                    session: "widget-1".into(),
                    extension: "pokedex".into(),
                    name: "pokemon".into(),
                    arguments: arguments.clone(),
                    context: None,
                },
                cx,
            );
        });
    });
    launcher.cx.run_until_parked();
    assert!(brain.calls().contains(&BrainCall::LaunchWith(
        "pokedex".into(),
        "pokemon".into(),
        flashrail_core::actions::Given {
            arguments,
            context: None
        }
    )));
    assert!(launcher.view.read_with(launcher.cx, |v, _| matches!(
        v.mode(),
        LauncherMode::Extension(ext) if ext.session == "sess-pokemon"
    )));
}

#[gpui::test]
fn controlled_form_preserves_typing_before_ipc_and_blocks_space_hijack(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeBrain::new());
    brain.set_rows(vec![ext_row("linear", "ctrl", "view", "Controlled Form")]);
    brain.set_opened(Ok(Opened {
        message: String::new(),
        follow: Follow::OpenExtension(launch("sess-ctrl", "linear", "ctrl")),
    }));

    let mut launcher = open_over(cx, brain);
    launcher.cx.update(|window, _| window.activate_window());
    launcher.pressed("enter");
    drawn(&mut launcher);

    let view = launcher.view.clone();
    launcher.cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.extension_ui_event(
                UiEvent::Render {
                    session: "sess-ctrl".into(),
                    ops: json!([
                        { "op": "create", "id": 1, "$t": "Form", "props": { "navigationTitle": "Controlled" } },
                        { "op": "create", "id": 2, "$t": "Form.Checkbox", "props": { "id": "flag", "label": "Flag", "defaultValue": false } },
                        { "op": "create", "id": 3, "$t": "Form.TextField", "props": {
                            "id": "title", "title": "Title", "value": "Hello", "onChange": { "$handler": "h_chg" }
                        }},
                        { "op": "create", "id": 4, "$t": "Form.TextArea", "props": {
                            "id": "body", "title": "Body", "value": "Note", "onChange": { "$handler": "h_body" }
                        }},
                        { "op": "append", "parent": 1, "child": 2 },
                        { "op": "append", "parent": 1, "child": 3 },
                        { "op": "append", "parent": 1, "child": 4 },
                        { "op": "append", "parent": 0, "child": 1 }
                    ]),
                },
                cx,
            );
        });
    });
    drawn(&mut launcher);

    // Autofocus moved onto `title` (index 1) even though `flag` (index 0) is a Checkbox.
    // Typing " world" must NOT toggle Checkbox or revert before Node sends a new Render!
    let title_input = launcher.view.read_with(launcher.cx, |v, _| match v.mode() {
        LauncherMode::Extension(ext) => ext.form_inputs.get("title").cloned().expect("title input"),
        _ => panic!("expected extension mode"),
    });
    launcher.cx.update(|window, cx| {
        title_input.update(cx, |i, cx| {
            i.focus(window, cx);
            i.set_value("Hello world".to_string(), window, cx);
        });
    });
    drawn(&mut launcher);
    // Simulate Space while text input holds focus: Checkbox must stay false.
    launcher.pressed("space");
    drawn(&mut launcher);
    let (title_val, flag_val, input_text) = launcher.view.read_with(launcher.cx, |v, cx| match v.mode() {
        LauncherMode::Extension(ext) => (
            ext.form_values.get("title").cloned(),
            ext.form_values.get("flag").cloned(),
            ext.form_inputs.get("title").map(|i| i.read(cx).value().to_string()),
        ),
        _ => (None, None, None),
    });
    assert_eq!(title_val, Some(json!("Hello world ")));
    assert_eq!(input_text.as_deref(), Some("Hello world "));
    assert_eq!(flag_val, Some(json!(false)));

    // Programmatic reset from Node Render clears the controlled field without echoing onChange.
    let calls_before = launcher.calls().len();
    let view = launcher.view.clone();
    launcher.cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.extension_ui_event(
                UiEvent::Render {
                    session: "sess-ctrl".into(),
                    ops: json!([
                        { "op": "updateProps", "id": 3, "props": { "id": "title", "title": "Title", "value": "", "onChange": { "$handler": "h_chg" } } }
                    ]),
                },
                cx,
            );
        });
    });
    drawn(&mut launcher);
    let cleared_text = launcher.view.read_with(launcher.cx, |v, cx| match v.mode() {
        LauncherMode::Extension(ext) => ext.form_inputs.get("title").map(|i| i.read(cx).value().to_string()),
        _ => None,
    });
    assert_eq!(cleared_text.as_deref(), Some(""));
    assert!(launcher.calls()[calls_before..]
        .iter()
        .all(|c| !matches!(c, BrainCall::ActivateHandler(_, h, _) if h == "h_chg")));
}

#[gpui::test]
fn early_view_toast_survives_mount_and_no_view_toast_updates_and_hides(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeBrain::new());
    brain.set_rows(vec![ext_row("gh", "issues", "view", "Issues")]);
    brain.set_opened(Ok(Opened {
        message: String::new(),
        follow: Follow::OpenExtension(launch("sess-toast", "gh", "issues")),
    }));

    let mut launcher = open_over(cx, brain);
    let view = launcher.view.clone();
    launcher.cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            // No-view command: ShowToast -> UpdateToast -> HideToast updates & clears root status.
            v.extension_ui_event(
                UiEvent::ShowToast {
                    session: "sess-noview".into(),
                    id: "t-nv".into(),
                    title: "Uploading".into(),
                    message: String::new(),
                    style: "animated".into(),
                    actions: json!([]),
                },
                cx,
            );
            assert_eq!(v.status(), "Uploading");
            v.extension_ui_event(
                UiEvent::UpdateToast {
                    session: "sess-noview".into(),
                    id: "t-nv".into(),
                    title: "Uploaded".into(),
                    message: "Done".into(),
                    style: "success".into(),
                    actions: json!([]),
                },
                cx,
            );
            assert_eq!(v.status(), "Uploaded: Done");
            v.extension_ui_event(
                UiEvent::HideToast {
                    session: "sess-noview".into(),
                    id: "t-nv".into(),
                },
                cx,
            );
            assert_eq!(v.status(), "");

            // Early ShowToast for a view command arriving before open_extension survives onto ext.toast!
            v.extension_ui_event(
                UiEvent::ShowToast {
                    session: "sess-toast".into(),
                    id: "t-early".into(),
                    title: "Loaded cache".into(),
                    message: "3 items".into(),
                    style: "success".into(),
                    actions: json!([]),
                },
                cx,
            );
        });
    });

    launcher.pressed("enter");
    launcher.cx.run_until_parked();
    let toast_title = launcher.view.read_with(launcher.cx, |v, _| match v.mode() {
        LauncherMode::Extension(ext) => ext.toast.as_ref().map(|t| t.title.clone()),
        _ => None,
    });
    assert_eq!(toast_title.as_deref(), Some("Loaded cache"));
}

#[gpui::test]
fn file_picker_summon_before_resolve_and_builtin_callback_error_guard(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeBrain::new());
    brain.set_reset_on_summon(true);
    let pick_tx = brain.hold_ext_pick();
    brain.set_ext_builtin_result(Some(Err("clipboard denied".into())));
    brain.set_rows(vec![ext_row("linear", "fp", "view", "Pick And Copy")]);
    brain.set_opened(Ok(Opened {
        message: String::new(),
        follow: Follow::OpenExtension(launch("sess-fp", "linear", "fp")),
    }));

    let mut launcher = open_over(cx, brain);
    launcher.cx.update(|window, _| window.activate_window());
    launcher.pressed("enter");
    drawn(&mut launcher);

    let view = launcher.view.clone();
    launcher.cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.extension_ui_event(
                UiEvent::Render {
                    session: "sess-fp".into(),
                    ops: json!([
                        { "op": "create", "id": 1, "$t": "Form", "props": { "navigationTitle": "Files" } },
                        { "op": "create", "id": 2, "$t": "Form.FilePicker", "props": { "id": "files", "title": "Files", "canChooseFiles": true } },
                        { "op": "create", "id": 3, "$t": "$slot", "props": { "name": "actions" } },
                        { "op": "create", "id": 4, "$t": "ActionPanel", "props": {} },
                        { "op": "create", "id": 5, "$t": "Action.CopyToClipboard", "props": {
                            "title": "Copy", "content": "abc", "onCopy": { "$handler": "h_on_copy" },
                            "shortcut": { "modifiers": ["ctrl", "shift"], "key": "c" }
                        }},
                        { "op": "append", "parent": 4, "child": 5 },
                        { "op": "append", "parent": 3, "child": 4 },
                        { "op": "append", "parent": 1, "child": 2 },
                        { "op": "append", "parent": 1, "child": 3 },
                        { "op": "append", "parent": 0, "child": 1 }
                    ]),
                },
                cx,
            );
        });
    });
    drawn(&mut launcher);

    // Built-in Action.CopyToClipboard fails -> onCopy callback MUST NOT fire.
    launcher.pressed("ctrl-shift-c");
    launcher.cx.run_until_parked();
    assert!(!launcher
        .calls()
        .iter()
        .any(|c| matches!(c, BrainCall::ActivateHandler(_, h, _) if h == "h_on_copy")));

    // Now make built-in succeed -> onCopy fires strictly after Ok.
    launcher.brain.set_ext_builtin_result(None);
    launcher.pressed("ctrl-shift-c");
    launcher.cx.run_until_parked();
    assert!(launcher.calls().iter().any(|c| matches!(
        c,
        BrainCall::ActivateHandler(s, h, Some(args)) if s == "sess-fp" && h == "h_on_copy" && args[0] == json!("abc")
    )));

    // Start FilePicker (pending), hide & resummon BEFORE pick resolves (real Windows ordering!),
    // then resolve pick, then hide & resummon again -> second dismiss+summon MUST reset to Root!
    launcher.pressed("space");
    launcher.cx.run_until_parked();
    let view = launcher.view.clone();
    launcher.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.put_away(window, cx);
            v.summoned(window, cx);
        });
    });
    launcher.cx.run_until_parked();
    assert!(launcher
        .view
        .read_with(launcher.cx, |v, _| matches!(v.mode(), LauncherMode::Extension(_))));

    let _ = pick_tx.try_send(Ok(vec!["C:\\demo\\pic.png".into()]));
    launcher.cx.run_until_parked();

    let view = launcher.view.clone();
    launcher.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.put_away(window, cx);
            v.summoned(window, cx);
        });
    });
    launcher.cx.run_until_parked();
    assert!(
        launcher
            .view
            .read_with(launcher.cx, |v, _| matches!(v.mode(), LauncherMode::Root)),
        "Subsequent dismiss+summon after completed FilePicker must reset to Root"
    );
}
