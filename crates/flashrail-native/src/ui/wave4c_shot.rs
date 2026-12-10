use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use flashrail_core::action::ActionInfo;
use flashrail_core::action_keys::{Modifier, Shortcut};
use flashrail_core::commands::scripts::Finished as ScriptFinished;
use flashrail_core::launcher::rows::Row;
use flashrail_core::layouts::Layout;
use flashrail_core::object::{Object, ObjectKind};
use flashrail_core::preferences::{Appearance, Theme};
use flashrail_core::presenter::Look;
use flashrail_core::shell::Ended;
use gpui_kit::{App, AsyncApp};

use crate::ui::brain::{Brain, FakeBrain};
use crate::ui::drain::{place_window_between_updates, show_window_between_updates};
use crate::ui::guard::polled;
use crate::ui::launcher::{LauncherMode, LauncherView};
use crate::ui::theme;
use crate::ui::wave4b_shot::capture_window_png;
use crate::ui::wave4c::{PromptKind, ReturnTarget};

pub fn run(args: &[OsString]) -> Result<(), String> {
    let out_dir = args
        .first()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("wave4c-shots"));
    std::fs::create_dir_all(&out_dir)
        .map_err(|e| format!("could not create {}: {e}", out_dir.display()))?;

    crate::enter_apartment().map_err(|e| e.to_string())?;
    let failures: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let failures_run = failures.clone();

    gpui_kit::application().run(move |cx: &mut App| {
        gpui_kit::init(cx);
        cx.set_quit_mode(gpui_kit::QuitMode::Explicit);

        let mut loaded = theme::Loaded::default();
        for (family, outcome) in crate::fonts::register(cx) {
            if outcome.is_ok() {
                loaded.satoshi |= family == crate::fonts::SATOSHI_FAMILY;
                loaded.inter |= family == crate::fonts::INTER_FAMILY;
            }
        }

        let dark_look = Look::of(&Appearance::default());
        let mut light_app = Appearance::default();
        light_app.theme = Theme::FrostLight;
        let light_look = Look::of(&light_app);
        theme::apply(dark_look, loaded, cx);

        let fake = Arc::new(FakeBrain::new());
        fake.set_destinations(Ok(vec![
            Row {
                id: "dest:1".into(),
                title: "Design Specs".into(),
                target: "C:\\Users\\Brandon\\Documents\\Design Specs".into(),
                mode: "folder".into(),
                ..Row::default()
            },
            Row {
                id: "dest:2".into(),
                title: "Quarterly Archive".into(),
                target: "C:\\Users\\Brandon\\Documents\\Archive\\2026\\Q4".into(),
                mode: "folder".into(),
                ..Row::default()
            },
            Row {
                id: "dest:3".into(),
                title: "Desktop".into(),
                target: "C:\\Users\\Brandon\\Desktop".into(),
                mode: "folder".into(),
                ..Row::default()
            },
            Row {
                id: "dest:4".into(),
                title: "Downloads".into(),
                target: "C:\\Users\\Brandon\\Downloads".into(),
                mode: "folder".into(),
                ..Row::default()
            },
        ]));
        fake.set_layouts(vec![
            Layout {
                id: "layout-left-wide".into(),
                name: "Primary Two-Thirds Left".into(),
                x: 0.0,
                y: 0.0,
                width: 0.66,
                height: 1.0,
            },
            Layout {
                id: "layout-right-rail".into(),
                name: "Reference Right Rail".into(),
                x: 0.66,
                y: 0.0,
                width: 0.34,
                height: 1.0,
            },
            Layout {
                id: "layout-center-focus".into(),
                name: "Centered Focus".into(),
                x: 0.14,
                y: 0.08,
                width: 0.72,
                height: 0.84,
            },
            Layout {
                id: "layout-top-right".into(),
                name: "Top-Right PiP Corner".into(),
                x: 0.58,
                y: 0.0,
                width: 0.42,
                height: 0.46,
            },
        ]);
        fake.set_actions(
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
                    shortcut: Some(Shortcut {
                        modifiers: vec![Modifier::Ctrl],
                        key: "r".into(),
                    }),
                    destructive: false,
                },
                ActionInfo {
                    id: "flashrail.file.move".into(),
                    title: "Move to Folder".into(),
                    icon: "Folder".into(),
                    primary: false,
                    shortcut: Some(Shortcut {
                        modifiers: vec![Modifier::Ctrl, Modifier::Alt],
                        key: "m".into(),
                    }),
                    destructive: false,
                },
                ActionInfo {
                    id: "flashrail.copyPath".into(),
                    title: "Copy Path".into(),
                    icon: "Clipboard".into(),
                    primary: false,
                    shortcut: Some(Shortcut {
                        modifiers: vec![Modifier::Ctrl, Modifier::Shift],
                        key: "c".into(),
                    }),
                    destructive: false,
                },
                ActionInfo {
                    id: "flashrail.file.trash".into(),
                    title: "Move to Recycle Bin".into(),
                    icon: "Trash".into(),
                    primary: false,
                    shortcut: None,
                    destructive: true,
                },
            ],
            (String::new(), None),
        );

        let brain: Arc<dyn Brain> = fake.clone();
        let (send, _rx) = crate::shell::queue();
        let opened = match crate::ui::open_launcher(
            &brain,
            &send,
            None,
            (
                flashrail_core::launcher_size(&Appearance::default()),
                dark_look,
            ),
            loaded,
            cx,
        ) {
            Ok(o) => o,
            Err(why) => {
                failures_run
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .push(format!("open launcher: {why}"));
                cx.quit();
                return;
            }
        };

        let win = opened.window;
        let view = opened.view.clone();
        let raw_hwnd = opened.hwnd;
        let out = out_dir.clone();
        let errs = failures_run.clone();

        cx.spawn(async move |cx: &mut AsyncApp| {
            polled("wave4c-shot runner", async move {
                place_window_between_updates(raw_hwnd, 750, 520);
                show_window_between_updates(raw_hwnd);
                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v, cx| v.summoned(window, cx));
                });

                let record = |hwnd: isize, name: &str| {
                    let path = out.join(format!("{name}.png"));
                    match capture_window_png(hwnd, &path) {
                        Ok((w, h)) => println!("shot {name} -> {} ({w}x{h})", path.display()),
                        Err(e) => {
                            eprintln!("shot {name} FAILED: {e}");
                            errs.lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .push(format!("{name}: {e}"));
                        }
                    }
                };

                let apply_theme = |look: Look, cx: &mut AsyncApp| {
                    let shown = flashrail_core::summon::apply_backdrop(
                        raw_hwnd,
                        look.backdrop,
                        look.tint_alpha,
                        look.theme,
                    );
                    let _ = cx.update(|cx| theme::apply(look, loaded, cx));
                    let _ = win.update(cx, |_, _, cx| {
                        view.update(cx, |v: &mut LauncherView, cx| {
                            v.set_colours(theme::colours_shown(&look, shown), cx);
                            v.set_look(look, theme::typeface(look.font, loaded), cx);
                        });
                    });
                };

                apply_theme(dark_look, cx);
                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v, cx| {
                        v.open_quicklink_prompt(
                            "ql-gh".into(),
                            "GitHub Code Search".into(),
                            "https://github.com/search?type=code&q={query}".into(),
                            window,
                            cx,
                        );
                        v.field.update(cx, |f, cx| {
                            f.set_value("gpui ViewTree", window, cx);
                        });
                    });
                });
                cx.background_executor().timer(Duration::from_millis(220)).await;
                record(raw_hwnd, "01_prompt_quicklink_dark");

                apply_theme(light_look, cx);
                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v, cx| {
                        v.open_snippet_prompt(
                            "sn-pr".into(),
                            "Release Note Entry".into(),
                            vec!["version".into(), "summary".into(), "reviewer".into()],
                            window,
                            cx,
                        );
                        if let LauncherMode::Prompt(p) = &mut v.mode {
                            if let PromptKind::Snippet { index, drafts, .. } = &mut p.kind {
                                if let Some(slot) = drafts.get_mut(0) {
                                    *slot = "v0.5.0".into();
                                }
                                *index = 1;
                            }
                        }
                        v.field.update(cx, |f, cx| {
                            f.set_value("Native GPUI inline prompts and script runner", window, cx);
                            f.set_placeholder("Value for summary...", window, cx);
                        });
                    });
                });
                cx.background_executor().timer(Duration::from_millis(220)).await;
                record(raw_hwnd, "02_prompt_snippet_light");

                apply_theme(dark_look, cx);
                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v, cx| {
                        v.start_script_run(
                            "C:\\Scripts\\git-status.ps1".into(),
                            "Workspace Git Status".into(),
                            vec!["--short".into()],
                            window,
                            cx,
                        );
                    });
                });
                cx.background_executor().timer(Duration::from_millis(80)).await;
                let _ = win.update(cx, |_, _, cx| {
                    view.update(cx, |v, cx| {
                        v.script_done_event(
                            ScriptFinished {
                                job: "job0".into(),
                                title: "Workspace Git Status".into(),
                                stdout: "On branch feat/f16-core-integration\nM  crates/flashrail-core/src/launcher/enter.rs\nA  crates/flashrail-native/src/ui/wave4c.rs\n42 files verified".into(),
                                stderr: "warning: LF will be replaced by CRLF on checkout".into(),
                                code: Some(0),
                                ended: Ended::Finished,
                                truncated: false,
                                took_ms: 148,
                            },
                            cx,
                        );
                    });
                });
                cx.background_executor().timer(Duration::from_millis(220)).await;
                record(raw_hwnd, "03_script_output_dark");

                apply_theme(light_look, cx);
                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v, cx| {
                        v.start_script_run(
                            "C:\\Scripts\\deploy-check.ps1".into(),
                            "Build Verification".into(),
                            Vec::new(),
                            window,
                            cx,
                        );
                    });
                });
                cx.background_executor().timer(Duration::from_millis(220)).await;
                record(raw_hwnd, "04_script_output_running_light");

                apply_theme(dark_look, cx);
                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v, cx| {
                        v.open_move_destination(
                            Row {
                                id: "file:report".into(),
                                title: "Quarterly Report.pdf".into(),
                                target: "C:\\Users\\Brandon\\Quarterly Report.pdf".into(),
                                mode: "file".into(),
                                ..Row::default()
                            },
                            ReturnTarget::Root,
                            window,
                            cx,
                        );
                    });
                });
                cx.background_executor().timer(Duration::from_millis(220)).await;
                record(raw_hwnd, "05_move_destination_dark");

                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v, cx| {
                        v.open_layout_picker(
                            Row {
                                id: "window:101".into(),
                                title: "Visual Studio Code".into(),
                                target: "101".into(),
                                mode: "window".into(),
                                ..Row::default()
                            },
                            ReturnTarget::Root,
                            window,
                            cx,
                        );
                    });
                });
                cx.background_executor().timer(Duration::from_millis(220)).await;
                record(raw_hwnd, "06_layout_picker_dark");

                apply_theme(light_look, cx);
                cx.background_executor().timer(Duration::from_millis(220)).await;
                record(raw_hwnd, "07_layout_picker_light");

                apply_theme(dark_look, cx);
                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v, cx| {
                        v.open_selection(
                            vec![Object {
                                kind: ObjectKind::File,
                                id: "sel:1".into(),
                                target: "C:\\Users\\Brandon\\Documents\\Roadmap.md".into(),
                                title: "Roadmap.md".into(),
                                mode: "file".into(),
                                address: None,
                                program: None,
                            }],
                            true,
                            window,
                            cx,
                        );
                    });
                });
                cx.background_executor().timer(Duration::from_millis(240)).await;
                record(raw_hwnd, "08_selection_act_on_dark");

                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v, cx| {
                        v.start_script_run(
                            "C:\\Scripts\\flush-dns.ps1".into(),
                            "Flush DNS Cache".into(),
                            Vec::new(),
                            window,
                            cx,
                        );
                    });
                });
                cx.background_executor().timer(Duration::from_millis(80)).await;
                let _ = win.update(cx, |_, _, cx| {
                    view.update(cx, |v, cx| {
                        v.script_done_event(
                            ScriptFinished {
                                job: "job0".into(),
                                title: "Flush DNS Cache".into(),
                                stdout: String::new(),
                                stderr: String::new(),
                                code: None,
                                ended: Ended::Started,
                                truncated: false,
                                took_ms: 0,
                            },
                            cx,
                        );
                    });
                });
                cx.background_executor().timer(Duration::from_millis(220)).await;
                record(raw_hwnd, "09_script_output_elevated_dark");

                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v, cx| v.put_away(window, cx));
                    window.remove_window();
                });
                cx.update(|cx| cx.quit());
            })
            .await;
        })
        .detach();
    });

    let errs = failures.lock().unwrap_or_else(|p| p.into_inner());
    if errs.is_empty() {
        Ok(())
    } else {
        Err(errs.join("; "))
    }
}
