use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use flashrail_core::action::ActionInfo;
use flashrail_core::action_keys::{Modifier, Shortcut};
use flashrail_core::folder_browse::{
    self, FolderEntry, FolderListing, FolderSort, FolderSummary,
};
use flashrail_core::launcher::preview::{Format as PreviewFormat, Seen};
use flashrail_native::shell::Command;
use flashrail_native::ui::brain::{BrainCall, FakeBrain};
use flashrail_native::ui::folder_browse::FolderPreviewContent;
use flashrail_native::ui::launcher::LauncherMode;
use gpui::{ClipboardItem, InputPreference, Keystroke, KeystrokeEvent, TestAppContext};
use image::{ImageFormat, Rgba, RgbaImage};

use crate::{open_over, row};

fn make_png(w: u32, h: u32) -> Vec<u8> {
    let img = RgbaImage::from_pixel(w, h, Rgba([60, 140, 220, 255]));
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, ImageFormat::Png).expect("png");
    out.into_inner()
}

fn entry(
    dir: &str,
    name: &str,
    is_dir: bool,
    hidden: bool,
    size: u64,
    modified_secs: i64,
) -> FolderEntry {
    let ext = if is_dir {
        None
    } else {
        Path::new(name)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
    };
    let kind_label = folder_browse::kind_label(is_dir, ext.as_deref());
    FolderEntry {
        name: name.into(),
        path: format!("{dir}\\{name}"),
        is_dir,
        hidden,
        size,
        modified_secs: Some(modified_secs),
        extension: ext,
        kind_label,
    }
}

fn sample_listing(dir: &str, parent: Option<&str>, entries: Vec<FolderEntry>) -> FolderListing {
    let hidden_count = entries.iter().filter(|e| e.hidden).count();
    let total_count = entries.len();
    FolderListing {
        path: dir.into(),
        parent: parent.map(str::to_string),
        breadcrumbs: folder_browse::breadcrumbs_for(Path::new(dir)),
        entries,
        total_count,
        hidden_count,
        truncated: false,
        focus_path: None,
    }
}

fn file_actions() -> Vec<ActionInfo> {
    vec![
        ActionInfo {
            id: "flashrail.launch".into(),
            title: "Open".into(),
            icon: "ArrowNe",
            primary: true,
            destructive: false,
            shortcut: None,
        },
        ActionInfo {
            id: "flashrail.folder.browse".into(),
            title: "Browse Folder".into(),
            icon: "Finder",
            primary: false,
            destructive: false,
            shortcut: None,
        },
        ActionInfo {
            id: "flashrail.copyPath".into(),
            title: "Copy Path".into(),
            icon: "Clipboard",
            primary: false,
            destructive: false,
            shortcut: Some(Shortcut {
                modifiers: vec![Modifier::Ctrl, Modifier::Shift],
                key: "C".into(),
            }),
        },
        ActionInfo {
            id: "flashrail.file.terminal".into(),
            title: "Open Terminal Here".into(),
            icon: "Terminal",
            primary: false,
            destructive: false,
            shortcut: Some(Shortcut {
                modifiers: vec![Modifier::Ctrl, Modifier::Shift],
                key: "T".into(),
            }),
        },
        ActionInfo {
            id: "flashrail.image.toPng".into(),
            title: "Convert to PNG".into(),
            icon: "Image",
            primary: false,
            destructive: false,
            shortcut: None,
        },
        ActionInfo {
            id: "flashrail.file.rename".into(),
            title: "Rename".into(),
            icon: "Pencil",
            primary: false,
            destructive: false,
            shortcut: None,
        },
        ActionInfo {
            id: "flashrail.file.recycle".into(),
            title: "Move to Recycle Bin".into(),
            icon: "Trash",
            primary: false,
            destructive: true,
            shortcut: None,
        },
    ]
}

#[gpui::test]
fn root_right_arrow_and_action_panel_open_folder_browse(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeBrain::default());
    let mut folder_search_row = row("file", "Projects", r"C:\Users\Brandon\Projects", "Folder");
    folder_search_row.target = r"C:\Users\Brandon\Projects".into();
    let mut plain_file_row = row(
        "file",
        "Cargo.toml",
        r"C:\Users\Brandon\Projects\Cargo.toml",
        "File",
    );
    plain_file_row.target = r"C:\Users\Brandon\Projects\Cargo.toml".into();
    let mut typed_path_row = row("file", r"C:\", r"C:\", "Path");
    typed_path_row.target = r"C:\".into();

    brain.set_rows(vec![folder_search_row, plain_file_row, typed_path_row]);
    brain.set_actions(file_actions(), ("Done".into(), None));
    brain.set_folder_listing(
        r"C:\Users\Brandon\Projects",
        Ok(sample_listing(
            r"C:\Users\Brandon\Projects",
            Some(r"C:\Users\Brandon"),
            vec![
                entry(r"C:\Users\Brandon\Projects", "src", true, false, 0, 100),
                entry(
                    r"C:\Users\Brandon\Projects",
                    "Cargo.toml",
                    false,
                    false,
                    512,
                    200,
                ),
            ],
        )),
    );
    brain.set_folder_listing(
        r"C:\",
        Ok(sample_listing(
            r"C:\",
            None,
            vec![entry(r"C:\", "Users", true, false, 0, 100)],
        )),
    );

    let mut launcher = open_over(cx, brain.clone());
    launcher.pressed("right");
    launcher.cx.run_until_parked();

    launcher.view.read_with(launcher.cx, |v, _| match v.mode() {
        LauncherMode::FolderBrowse(s) => {
            assert_eq!(s.path, r"C:\Users\Brandon\Projects");
            assert_eq!(s.filtered.len(), 2);
            assert_eq!(s.entries[s.filtered[0].entry_idx].name, "src");
        }
        _ => panic!("expected FolderBrowse mode after Right on folder row"),
    });

    launcher.pressed("escape");
    launcher.cx.run_until_parked();
    assert!(launcher
        .view
        .read_with(launcher.cx, |v, _| matches!(v.mode(), LauncherMode::Root)));

    launcher.pressed("down");
    launcher.cx.run_until_parked();
    launcher.pressed("ctrl-k");
    launcher.cx.run_until_parked();
    launcher.pressed("b r o w s e");
    launcher.pressed("enter");
    launcher.cx.run_until_parked();

    launcher.view.read_with(launcher.cx, |v, _| match v.mode() {
        LauncherMode::FolderBrowse(s) => {
            assert_eq!(s.path, r"C:\Users\Brandon\Projects");
            assert_eq!(
                s.selected_entry().map(|e| e.name.as_str()),
                Some("Cargo.toml"),
                "Root Action Panel Browse Folder on a file should open parent focused on the file"
            );
        }
        _ => panic!("expected FolderBrowse via Root Ctrl+K Browse Folder"),
    });

    launcher.pressed("escape");
    launcher.cx.run_until_parked();
    launcher.pressed("down");
    launcher.pressed("down");
    launcher.cx.run_until_parked();
    launcher.pressed("right");
    launcher.cx.run_until_parked();

    launcher.view.read_with(launcher.cx, |v, _| match v.mode() {
        LauncherMode::FolderBrowse(s) => {
            assert_eq!(s.path, r"C:\");
            assert_eq!(s.entries[s.filtered[0].entry_idx].name, "Users");
        }
        _ => panic!("plain Right on typed Path row should open FolderBrowse directly"),
    });

    let typed_file = r"C:\Users\Brandon\Projects\Cargo.toml";
    let mut redirected = sample_listing(
        r"C:\Users\Brandon\Projects",
        Some(r"C:\Users\Brandon"),
        vec![entry(
            r"C:\Users\Brandon\Projects",
            "Cargo.toml",
            false,
            false,
            128,
            200,
        )],
    );
    redirected.focus_path = Some(typed_file.into());
    brain.set_folder_listing(typed_file, Ok(redirected));

    let view = launcher.view.clone();
    launcher.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.open_folder_browse(typed_file.into(), None, window, cx);
        });
    });
    launcher.cx.run_until_parked();
    launcher.view.read_with(launcher.cx, |v, _| match v.mode() {
        LauncherMode::FolderBrowse(s) => {
            assert_eq!(s.path, r"C:\Users\Brandon\Projects");
            assert_eq!(
                s.placeholder_name, "Projects",
                "redirected typed file path should refresh search placeholder to parent folder"
            );
        }
        _ => panic!("expected FolderBrowse after typed file redirect"),
    });
}

#[gpui::test]
fn folder_browse_navigation_up_repeat_guard_and_escape_layering(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeBrain::default());
    let root = r"C:\Work";
    let child = r"C:\Work\crates";
    brain.set_folder_listing(
        root,
        Ok(sample_listing(
            root,
            Some(r"C:\"),
            vec![
                entry(root, "alpha", true, false, 0, 100),
                entry(root, "crates", true, false, 0, 200),
                entry(root, "readme.md", false, false, 128, 300),
            ],
        )),
    );
    brain.set_folder_listing(
        child,
        Ok(sample_listing(
            child,
            Some(root),
            vec![entry(child, "lib.rs", false, false, 900, 400)],
        )),
    );

    let mut launcher = open_over(cx, brain.clone());
    let view = launcher.view.clone();
    launcher.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.open_folder_browse(root.into(), None, window, cx);
        });
    });
    launcher.cx.run_until_parked();

    launcher.pressed("down");
    launcher.pressed("enter");
    launcher.cx.run_until_parked();

    launcher.view.read_with(launcher.cx, |v, _| match v.mode() {
        LauncherMode::FolderBrowse(s) => {
            assert_eq!(s.path, child);
            assert_eq!(s.selected_entry().map(|e| e.name.as_str()), Some("lib.rs"));
        }
        _ => panic!("expected drilled into child folder"),
    });

    launcher.cx.update(|window, cx| {
        let held_bs = KeystrokeEvent {
            keystroke: Keystroke::parse("backspace").expect("backspace"),
            input_preference: InputPreference::KeyBindings,
            is_held: true,
            action: None,
            context_stack: Vec::new(),
        };
        view.update(cx, |v, cx| {
            v.key(&held_bs, window, cx);
        });
    });
    launcher.cx.run_until_parked();
    launcher.view.read_with(launcher.cx, |v, _| match v.mode() {
        LauncherMode::FolderBrowse(s) => {
            assert_eq!(
                s.path, child,
                "held/repeat Backspace must not overshoot up to parent folder"
            );
        }
        _ => panic!("expected still in child folder"),
    });

    launcher.pressed("backspace");
    launcher.cx.run_until_parked();

    launcher.view.read_with(launcher.cx, |v, _| match v.mode() {
        LauncherMode::FolderBrowse(s) => {
            assert_eq!(s.path, root);
            assert_eq!(
                s.selected_entry().map(|e| e.name.as_str()),
                Some("crates"),
                "stepping up should re-select the folder we just left"
            );
        }
        _ => panic!("expected parent folder after Backspace"),
    });

    launcher.typed("read");
    launcher.cx.run_until_parked();
    launcher.pressed("escape");
    launcher.cx.run_until_parked();
    launcher.view.read_with(launcher.cx, |v, _| match v.mode() {
        LauncherMode::FolderBrowse(s) => {
            assert!(s.query.is_empty());
            assert_eq!(s.filtered.len(), 3);
        }
        _ => panic!("first Escape should clear filter without exiting"),
    });

    launcher.pressed("escape");
    launcher.cx.run_until_parked();
    assert!(launcher
        .view
        .read_with(launcher.cx, |v, _| matches!(v.mode(), LauncherMode::Root)));
}

#[gpui::test]
fn folder_browse_navigation_clears_stale_rows_and_blocks_wrong_target_actions(
    cx: &mut TestAppContext,
) {
    let brain = Arc::new(FakeBrain::default());
    let dir_a = r"C:\Important";
    let dir_b = r"C:\Important\slow";
    brain.set_actions(file_actions(), ("Done".into(), None));
    brain.set_folder_listing(
        dir_a,
        Ok(sample_listing(
            dir_a,
            Some(r"C:\"),
            vec![
                entry(dir_a, "slow", true, false, 0, 100),
                entry(dir_a, "secret.txt", false, false, 400, 200),
            ],
        )),
    );
    brain.set_folder_listing(
        dir_b,
        Ok(sample_listing(
            dir_b,
            Some(dir_a),
            vec![entry(dir_b, "dest.txt", false, false, 200, 300)],
        )),
    );

    let mut launcher = open_over(cx, brain.clone());
    let view = launcher.view.clone();
    launcher.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.open_folder_browse(dir_a.into(), None, window, cx);
        });
    });
    launcher.cx.run_until_parked();

    brain.hold_folders();
    launcher.pressed("enter");
    launcher.cx.run_until_parked();

    launcher.view.read_with(launcher.cx, |v, _| match v.mode() {
        LauncherMode::FolderBrowse(s) => {
            assert_eq!(s.path, dir_b);
            assert!(s.loading);
            assert!(
                s.entries.is_empty() && s.filtered.is_empty(),
                "navigating must clear previous folder rows synchronously"
            );
            assert!(s.selected_entry().is_none());
        }
        _ => panic!("expected loading FolderBrowse"),
    });

    let calls_before = brain.calls().len();
    launcher.pressed("ctrl-shift-c");
    launcher.pressed("ctrl-k");
    launcher.cx.run_until_parked();
    assert_eq!(
        brain.calls().len(),
        calls_before,
        "shortcuts and actions must not act on previous folder while loading"
    );

    brain.let_asks_go();
    launcher.cx.run_until_parked();
    launcher.view.read_with(launcher.cx, |v, _| match v.mode() {
        LauncherMode::FolderBrowse(s) => {
            assert!(!s.loading);
            assert_eq!(s.selected_entry().map(|e| e.name.as_str()), Some("dest.txt"));
        }
        _ => panic!("expected folder B loaded"),
    });
}

#[gpui::test]
fn folder_browse_filter_hidden_sort_and_focused_hidden_autoreveal(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeBrain::default());
    let root = r"C:\Proj";
    brain.set_folder_listing(
        root,
        Ok(sample_listing(
            root,
            Some(r"C:\"),
            vec![
                entry(root, "docs", true, false, 0, 50),
                entry(root, "small.txt", false, false, 200, 900),
                entry(root, "large.rs", false, false, 50_000, 100),
                entry(root, ".env", false, true, 64, 500),
            ],
        )),
    );

    let mut launcher = open_over(cx, brain);
    let view = launcher.view.clone();
    launcher.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.open_folder_browse(root.into(), Some(format!("{root}\\.env")), window, cx);
        });
    });
    launcher.cx.run_until_parked();

    launcher.view.read_with(launcher.cx, |v, _| match v.mode() {
        LauncherMode::FolderBrowse(s) => {
            assert!(
                s.show_hidden,
                "explicitly focusing a hidden file must enable show_hidden"
            );
            assert_eq!(s.selected_entry().map(|e| e.name.as_str()), Some(".env"));
            assert!(s.pending_focus_path.is_none());
        }
        _ => panic!("expected FolderBrowse with .env selected"),
    });

    launcher.pressed("ctrl-h");
    launcher.cx.run_until_parked();
    launcher.view.read_with(launcher.cx, |v, _| match v.mode() {
        LauncherMode::FolderBrowse(s) => {
            assert!(!s.show_hidden);
            assert_eq!(s.filtered.len(), 3);
        }
        _ => panic!("expected hidden off"),
    });

    launcher.pressed("ctrl-s");
    launcher.cx.run_until_parked();
    launcher.view.read_with(launcher.cx, |v, _| match v.mode() {
        LauncherMode::FolderBrowse(s) => {
            assert_eq!(s.sort, FolderSort::Modified);
            assert_eq!(s.entries[s.filtered[1].entry_idx].name, "small.txt");
        }
        _ => panic!("expected Modified sort"),
    });

    launcher.pressed("ctrl-s");
    launcher.cx.run_until_parked();
    launcher.view.read_with(launcher.cx, |v, _| match v.mode() {
        LauncherMode::FolderBrowse(s) => {
            assert_eq!(s.sort, FolderSort::Size);
            assert_eq!(s.entries[s.filtered[1].entry_idx].name, "large.rs");
        }
        _ => panic!("expected Size sort"),
    });

    launcher.typed(".e");
    launcher.cx.run_until_parked();
    launcher.view.read_with(launcher.cx, |v, _| match v.mode() {
        LauncherMode::FolderBrowse(s) => {
            assert!(!s.show_hidden);
            assert_eq!(s.filtered.len(), 1);
            assert_eq!(s.entries[s.filtered[0].entry_idx].name, ".env");
        }
        _ => panic!("typing a dot prefix should reveal hidden dotfiles"),
    });
}

#[gpui::test]
fn folder_browse_split_preview_debounce_reload_summon_and_put_away_drop(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeBrain::default());
    let root = r"C:\Media";
    brain.set_folder_listing(
        root,
        Ok(sample_listing(
            root,
            Some(r"C:\"),
            vec![
                entry(root, "sub", true, false, 0, 100),
                entry(root, "code.rs", false, false, 400, 200),
                entry(root, "hero.png", false, false, 8_000, 300),
            ],
        )),
    );
    brain.set_folder_summary(
        &format!("{root}\\sub"),
        Ok(FolderSummary {
            path: format!("{root}\\sub"),
            item_count: 2,
            folder_count: 0,
            file_count: 2,
            hidden_count: 0,
            truncated: false,
            sample_names: vec![("a.txt".into(), false), ("b.txt".into(), false)],
            hidden_sample_names: Vec::new(),
        }),
    );
    brain.set_preview(
        &format!("{root}\\code.rs"),
        Ok(Some(Seen::Text(vec!["fn hi() {}".into()]))),
    );
    brain.set_preview(
        &format!("{root}\\hero.png"),
        Ok(Some(Seen::Picture {
            format: PreviewFormat::Png,
            bytes: make_png(64, 48),
        })),
    );

    let mut launcher = open_over(cx, brain.clone());
    let view = launcher.view.clone();
    launcher.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.open_folder_browse(root.into(), None, window, cx);
        });
    });
    launcher.cx.run_until_parked();

    launcher.pressed("down");
    launcher.pressed("down");
    launcher.cx.executor().advance_clock(Duration::from_millis(120));
    launcher.cx.run_until_parked();

    launcher.view.read_with(launcher.cx, |v, _| match v.mode() {
        LauncherMode::FolderBrowse(s) => {
            assert!(matches!(
                s.preview_content,
                FolderPreviewContent::Image {
                    dims: Some((64, 48)),
                    ..
                }
            ));
        }
        _ => panic!("expected image preview with decoded dimensions"),
    });

    assert!(
        !brain
            .calls()
            .iter()
            .any(|c| matches!(c, BrainCall::FilePreview(p) if p.ends_with("code.rs"))),
        "debounced arrow-past should never read skipped file preview"
    );

    let forgets_before = brain
        .calls()
        .iter()
        .filter(|c| matches!(c, BrainCall::ForgetFilePreviews))
        .count();
    let previews_before = brain
        .calls()
        .iter()
        .filter(|c| matches!(c, BrainCall::FilePreview(p) if p.ends_with("hero.png")))
        .count();
    launcher.pressed("f5");
    launcher.cx.run_until_parked();
    let forgets_after = brain
        .calls()
        .iter()
        .filter(|c| matches!(c, BrainCall::ForgetFilePreviews))
        .count();
    let previews_after = brain
        .calls()
        .iter()
        .filter(|c| matches!(c, BrainCall::FilePreview(p) if p.ends_with("hero.png")))
        .count();
    assert!(forgets_after > forgets_before, "F5 must forget cached previews");
    assert!(
        previews_after > previews_before,
        "F5 must re-fetch selected file preview"
    );

    launcher.cx.update(|window, cx| {
        view.update(cx, |v, cx| v.put_away(window, cx));
    });
    launcher.cx.run_until_parked();

    launcher.view.read_with(launcher.cx, |v, _| match v.mode() {
        LauncherMode::FolderBrowse(s) => {
            assert!(matches!(s.preview_content, FolderPreviewContent::Empty));
            assert!(s.stale_images.is_empty());
            assert!(s.preview_task.is_none());
            assert!(s.list_task.is_none());
        }
        _ => panic!("put_away should keep FolderBrowse resumable while dropping images"),
    });

    let lists_before_summon = brain
        .calls()
        .iter()
        .filter(|c| matches!(c, BrainCall::ListFolder(_)))
        .count();
    launcher.cx.update(|window, cx| {
        view.update(cx, |v, cx| v.summoned(window, cx));
    });
    launcher.cx.run_until_parked();
    let lists_after_summon = brain
        .calls()
        .iter()
        .filter(|c| matches!(c, BrainCall::ListFolder(_)))
        .count();
    assert!(
        lists_after_summon > lists_before_summon,
        "re-summoning FolderBrowse must refresh folder entries"
    );
}

#[gpui::test]
fn folder_browse_action_panel_chords_paste_undo_handoff_and_convert_refresh(
    cx: &mut TestAppContext,
) {
    let brain = Arc::new(FakeBrain::default());
    let root = r"C:\Docs";
    brain.set_actions(file_actions(), ("Copied path".into(), Some(42)));
    brain.set_folder_listing(
        root,
        Ok(sample_listing(
            root,
            Some(r"C:\"),
            vec![entry(root, "photo.jpg", false, false, 300, 100)],
        )),
    );

    let mut launcher = open_over(cx, brain.clone());
    let view = launcher.view.clone();
    launcher.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.open_folder_browse(root.into(), None, window, cx);
        });
    });
    launcher.cx.run_until_parked();

    launcher.typed("pho");
    launcher.cx.run_until_parked();

    launcher.pressed("ctrl-k");
    launcher.cx.run_until_parked();
    launcher.pressed("ctrl-shift-c");
    launcher.cx.run_until_parked();
    assert!(
        brain.calls().iter().any(|c| matches!(
            c,
            BrainCall::RunAction(id, target) if id == "flashrail.copyPath" && target.ends_with("photo.jpg")
        )),
        "displayed shortcut chord must execute even while Action Panel is open"
    );

    launcher.pressed("ctrl-z");
    launcher.cx.run_until_parked();
    assert!(
        brain.calls().iter().any(|c| matches!(c, BrainCall::Undo(42))),
        "Ctrl+Z must undo immediately even when a filter query is active"
    );

    launcher.pressed("ctrl-k");
    launcher.cx.run_until_parked();
    launcher.cx.update(|_, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string("Convert\nsecond line".into()));
    });
    launcher.pressed("ctrl-v");
    launcher.cx.run_until_parked();
    launcher.view.read_with(launcher.cx, |v, _| match v.mode() {
        LauncherMode::FolderBrowse(s) => {
            assert_eq!(s.actions_filter, "Convert");
        }
        _ => panic!("expected pasted filter in Action Panel"),
    });

    let lists_before_convert = brain
        .calls()
        .iter()
        .filter(|c| matches!(c, BrainCall::ListFolder(_)))
        .count();
    brain.set_actions(file_actions(), ("Wrote photo.png".into(), None));
    launcher.pressed("enter");
    launcher.cx.run_until_parked();
    let lists_after_convert = brain
        .calls()
        .iter()
        .filter(|c| matches!(c, BrainCall::ListFolder(_)))
        .count();
    assert!(
        lists_after_convert > lists_before_convert,
        "Convert to PNG must refresh the folder listing"
    );

    let _ = launcher.commands();
    brain.set_actions(file_actions(), ("Opened terminal".into(), None));
    launcher.pressed("ctrl-shift-t");
    launcher.cx.run_until_parked();
    assert!(
        launcher
            .commands()
            .iter()
            .any(|cmd| matches!(cmd, Command::Hide)),
        "Open Terminal Here handoff action must hide launcher"
    );
}

#[gpui::test]
fn folder_browse_rename_preserves_sort_hidden_and_reloads_on_recycle(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeBrain::default());
    let root = r"C:\Docs";
    brain.set_actions(file_actions(), ("Done".into(), None));
    brain.set_folder_listing(
        root,
        Ok(sample_listing(
            root,
            Some(r"C:\"),
            vec![entry(root, ".draft.txt", false, true, 300, 100)],
        )),
    );

    let mut launcher = open_over(cx, brain.clone());
    let view = launcher.view.clone();
    launcher.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.open_folder_browse(root.into(), Some(format!("{root}\\.draft.txt")), window, cx);
        });
    });
    launcher.cx.run_until_parked();
    launcher.pressed("ctrl-s");
    launcher.pressed("ctrl-s");
    launcher.cx.run_until_parked();

    launcher.pressed("ctrl-k");
    launcher.pressed("r e n");
    launcher.pressed("enter");
    launcher.cx.run_until_parked();
    assert!(launcher
        .view
        .read_with(launcher.cx, |v, _| matches!(v.mode(), LauncherMode::Prompt(_))));

    brain.set_actions(
        file_actions(),
        ("Renamed .draft.txt to .final.txt".into(), None),
    );
    brain.set_folder_listing(
        root,
        Ok(sample_listing(
            root,
            Some(r"C:\"),
            vec![entry(root, ".final.txt", false, true, 300, 200)],
        )),
    );
    launcher.pressed("ctrl-a");
    launcher.typed(".final.txt");
    launcher.pressed("enter");
    launcher.cx.run_until_parked();

    launcher.view.read_with(launcher.cx, |v, _| match v.mode() {
        LauncherMode::FolderBrowse(s) => {
            assert_eq!(s.path, root);
            assert_eq!(s.sort, FolderSort::Size);
            assert!(s.show_hidden);
            assert_eq!(
                s.selected_entry().map(|e| e.name.as_str()),
                Some(".final.txt")
            );
        }
        _ => panic!("Rename from FolderBrowse must preserve sort & show_hidden and focus renamed file"),
    });

    let lists_before = brain
        .calls()
        .iter()
        .filter(|c| matches!(c, BrainCall::ListFolder(_)))
        .count();
    brain.set_actions(
        file_actions(),
        ("Moved .final.txt to the recycle bin".into(), None),
    );
    brain.set_folder_listing(root, Ok(sample_listing(root, Some(r"C:\"), vec![])));
    launcher.pressed("ctrl-k");
    launcher.pressed("r e c y c l e");
    launcher.pressed("enter");
    launcher.cx.run_until_parked();

    let lists_after = brain
        .calls()
        .iter()
        .filter(|c| matches!(c, BrainCall::ListFolder(_)))
        .count();
    assert!(
        lists_after > lists_before,
        "recycling a file should reload the current folder listing"
    );
}
