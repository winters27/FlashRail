//! Dev/review visual screenshot capture mode for Wave 2 native views (`--wave2-shot [out_dir]`).
//!
//! Launches a real GPU-rendered GPUI `LauncherView` seeded with rich in-memory
//! fixtures (zero writes to real user data) and writes 8 real PNG captures via
//! `flashrail_core::capture::window` across Spectral Monochrome Dark and Frost
//! Light themes:
//!
//! 1. `01_app_volume_dark`      App Volume with per-app volume meters & mute state (Spectral Dark)
//! 2. `02_processes_dark`       Processes with RAM bars, Window badges & Ctrl+K drawer (Spectral Dark)
//! 3. `03_controls_light`       Press On Screen (Window Controls) with kind pills (Frost Light)
//! 4. `04_save_workspace_dark`  Save Workspace naming prompt + open window count card (Spectral Dark)
//! 5. `05_widgets_board_dark`   Widgets 2-column glass tile board (Clock, World Clock, Weather, Now Playing) (Spectral Dark)
//! 6. `06_widgets_chin_light`   Root launcher with live pinned Widgets chin strip (Frost Light)
//! 7. `07_store_browse_dark`    Extension Store browse list with scopes, categories & badges (Spectral Dark)
//! 8. `08_store_review_light`   Extension Store capability review screen before install (Frost Light)

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use flashrail_core::launcher::marks::{letter, Icon};
use flashrail_core::launcher::rows::{self, Row};
use flashrail_core::preferences::{Appearance, Theme, Widgets};
use flashrail_core::presenter::Look;
use flashrail_core::store::capability::Reached;
use flashrail_core::store::install::{Preparation, PreparedCommand};
use flashrail_core::store::{Browse, Category, Installed, Row as StoreRow, RowCommand};
use flashrail_core::weather::Weather;
use gpui_kit::{App, AsyncApp};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Gdi::{
    RedrawWindow, RDW_FRAME, RDW_INVALIDATE, RDW_UPDATENOW,
};
use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;

use crate::ui::brain::{Brain, FakeBrain};
use crate::ui::drain::{place_window_between_updates, show_window_between_updates};
use crate::ui::guard::polled;
use crate::ui::launcher::{LauncherMode, LauncherView};
use crate::ui::theme;
use crate::ui::wave2_list::ListSubviewKind;

pub fn run(args: &[OsString]) -> Result<(), String> {
    let out_dir = args
        .first()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("wave2-shots"));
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

        let fake = Arc::new(seeded_brain());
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

        let hwnd = opened.hwnd;
        let win = opened.window;
        let view = opened.view.clone();
        let failures_task = failures_run.clone();

        cx.spawn(async move |cx: &mut AsyncApp| {
            polled("wave2 screenshot capture", async move {
                let record = |name: &str| {
                    pump_window_paint(hwnd);
                    let dest = out_dir.join(format!("{name}.png"));
                    match capture_window_png(hwnd, &dest) {
                        Ok((w, h)) => println!("wave2-shot: {} ({w}x{h})", dest.display()),
                        Err(why) => {
                            eprintln!("wave2-shot: failed {name}: {why}");
                            failures_task
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .push(format!("{name}: {why}"));
                        }
                    }
                };

                let apply_theme = |look: Look, cx: &mut AsyncApp| {
                    let shown = flashrail_core::summon::apply_backdrop(
                        hwnd,
                        look.backdrop,
                        look.tint_alpha,
                        look.theme,
                    );
                    cx.update(|cx| theme::apply(look, loaded, cx));
                    let _ = win.update(cx, |_, _, cx| {
                        view.update(cx, |v: &mut LauncherView, cx| {
                            v.set_colours(theme::colours_shown(&look, shown), cx);
                            v.set_look(look, theme::typeface(look.font, loaded), cx);
                        });
                    });
                };

                place_window_between_updates(hwnd, 680, 460);
                show_window_between_updates(hwnd);
                cx.background_executor()
                    .timer(Duration::from_millis(350))
                    .await;

                // 01: App Volume (Spectral Dark)
                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v: &mut LauncherView, cx| {
                        v.summoned(window, cx);
                        v.open_list_subview(ListSubviewKind::AppVolume, window, cx);
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(420))
                    .await;
                record("01_app_volume_dark");

                // 02: Processes with Ctrl+K drawer open (Spectral Dark)
                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v: &mut LauncherView, cx| {
                        v.open_list_subview(ListSubviewKind::Processes, window, cx);
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(280))
                    .await;
                let _ = win.update(cx, |_, _, cx| {
                    view.update(cx, |v: &mut LauncherView, cx| {
                        if let LauncherMode::ListSubview(s) = &mut v.mode {
                            s.selected = 1;
                            s.actions_open = true;
                            s.actions_loading = false;
                            s.panel_actions = vec![
                                flashrail_core::action::ActionInfo {
                                    id: "flashrail.process.quit".to_string(),
                                    title: "Quit".to_string(),
                                    icon: "",
                                    shortcut: None,
                                    primary: true,
                                    destructive: false,
                                },
                                flashrail_core::action::ActionInfo {
                                    id: "flashrail.process.forceQuit".to_string(),
                                    title: "Force Quit".to_string(),
                                    icon: "",
                                    shortcut: None,
                                    primary: false,
                                    destructive: true,
                                },
                            ];
                        }
                        cx.notify();
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(320))
                    .await;
                record("02_processes_dark");

                // 03: Window Controls / Press On Screen (Frost Light)
                apply_theme(light_look, cx);
                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v: &mut LauncherView, cx| {
                        v.open_list_subview(ListSubviewKind::Controls, window, cx);
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(420))
                    .await;
                record("03_controls_light");

                // 04: Save Workspace naming prompt (Spectral Dark)
                apply_theme(dark_look, cx);
                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v: &mut LauncherView, cx| {
                        v.open_save_workspace(window, cx);
                        v.field.update(cx, |f, cx| {
                            f.set_value("Deep Focus Studio", window, cx);
                        });
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(420))
                    .await;
                record("04_save_workspace_dark");

                // 05: Widgets 2-column board (Spectral Dark)
                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v: &mut LauncherView, cx| {
                        v.open_widgets(window, cx);
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(420))
                    .await;
                record("05_widgets_board_dark");
                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v: &mut LauncherView, cx| {
                        let tab = flashrail_core::launcher::keys::KeyInput {
                            key: "Tab".into(),
                            shift: true,
                            ..Default::default()
                        };
                        v.widgets_key(&tab, window, cx);
                        v.widgets_key(&tab, window, cx);
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(200))
                    .await;
                record("05b_widgets_board_last_dark");

                // 06: Root launcher with live pinned Widgets chin strip (Frost Light)
                apply_theme(light_look, cx);
                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v: &mut LauncherView, cx| {
                        v.exit_subview_to_root(window, cx);
                        v.refresh_widgets(cx);
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(420))
                    .await;
                record("06_widgets_chin_light");

                // 07: Extension Store browse list with real remote icons & avatars (Spectral Dark)
                apply_theme(dark_look, cx);
                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v: &mut LauncherView, cx| {
                        v.open_store(false, window, cx);
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(550))
                    .await;
                record("07_store_browse_dark");

                // 08: Extension Store detail with real icon, avatar & screenshot thumbnails (Spectral Dark)
                let _ = win.update(cx, |_, _, cx| {
                    view.update(cx, |v: &mut LauncherView, cx| {
                        let first = match &v.mode {
                            LauncherMode::Store(s) => s.rows().first().cloned(),
                            _ => None,
                        };
                        if let Some(row) = first {
                            if let LauncherMode::Store(s) = &mut v.mode {
                                s.opened = Some(row);
                                s.gallery = sample_gallery_urls();
                                s.enlarged = None;
                            }
                            cx.notify();
                        }
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(550))
                    .await;
                record("08_store_detail_dark");

                // 09: Extension Store screenshot lightbox (Spectral Dark)
                let _ = win.update(cx, |_, _, cx| {
                    view.update(cx, |v: &mut LauncherView, cx| {
                        if let LauncherMode::Store(s) = &mut v.mode {
                            s.enlarged = Some(0);
                        }
                        cx.notify();
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(380))
                    .await;
                record("09_store_lightbox_dark");

                // 10: Extension Store detail with real icon & screenshots (Frost Light)
                apply_theme(light_look, cx);
                let _ = win.update(cx, |_, _, cx| {
                    view.update(cx, |v: &mut LauncherView, cx| {
                        if let LauncherMode::Store(s) = &mut v.mode {
                            s.enlarged = None;
                        }
                        cx.notify();
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(450))
                    .await;
                record("10_store_detail_light");

                // 11: Extension Store capability review screen with real icon (Frost Light)
                let _ = win.update(cx, |_, _, cx| {
                    view.update(cx, |v: &mut LauncherView, cx| {
                        if let LauncherMode::Store(s) = &mut v.mode {
                            s.deciding = Some(sample_preparation());
                            s.deciding_since = None;
                        }
                        cx.notify();
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(450))
                    .await;
                record("11_store_review_light");

                // 12: Extension Store browse list (Frost Light)
                let _ = win.update(cx, |_, _, cx| {
                    view.update(cx, |v: &mut LauncherView, cx| {
                        if let LauncherMode::Store(s) = &mut v.mode {
                            s.deciding = None;
                            s.deciding_since = None;
                            s.close_detail();
                        }
                        cx.notify();
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(380))
                    .await;
                record("12_store_browse_light");

                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v: &mut LauncherView, cx| v.put_away(window, cx));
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

/// The launcher widgets redesign's review shots (`--redesign-shot [out_dir]`): the root with its
/// widget row and foot capsules in Spectral and Frost Light, a typed search with no row, and a
/// subview's foot.
pub fn run_redesign(args: &[OsString]) -> Result<(), String> {
    let out_dir = args
        .first()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("redesign-shots"));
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
        let fake = Arc::new(seeded_brain());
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
        let hwnd = opened.hwnd;
        let win = opened.window;
        let view = opened.view.clone();
        let failures_task = failures_run.clone();
        let fake_task = fake.clone();
        cx.spawn(async move |cx: &mut AsyncApp| {
            polled("redesign screenshot capture", async move {
                let record = |name: &str| {
                    pump_window_paint(hwnd);
                    let dest = out_dir.join(format!("{name}.png"));
                    match capture_screen_png(hwnd, 16, &dest) {
                        Ok((w, h)) => println!("redesign-shot: {} ({w}x{h})", dest.display()),
                        Err(why) => failures_task
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .push(format!("{name}: {why}")),
                    }
                };
                let apply_theme = |look: Look, cx: &mut AsyncApp| {
                    let shown = flashrail_core::summon::apply_launcher_surface(hwnd, look.theme);
                    cx.update(|cx| theme::apply(look, loaded, cx));
                    let _ = win.update(cx, |_, _, cx| {
                        view.update(cx, |v: &mut LauncherView, cx| {
                            v.set_colours(theme::colours_shown(&look, shown), cx);
                            v.set_look(look, theme::typeface(look.font, loaded), cx);
                        });
                    });
                };
                let pause = |ms: u64, cx: &mut AsyncApp| cx.background_executor().timer(Duration::from_millis(ms));
                place_client(hwnd, 750, 475);
                crate::ui::drain::show_window_quietly_between_updates(hwnd);
                pause(350, cx).await;
                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v: &mut LauncherView, cx| v.summoned(window, cx));
                });
                pause(600, cx).await;
                record("01_root_row_dark");
                let press = |keys: &'static str, cx: &mut AsyncApp| {
                    let _ = win.update(cx, |_, window, cx| {
                        for key in keys.split(' ') {
                            if let Ok(stroke) = gpui_kit::Keystroke::parse(key) {
                                window.dispatch_keystroke(stroke, cx);
                            }
                        }
                    });
                };
                press("up", cx);
                pause(300, cx).await;
                record("05_card_focused_dark");
                press("down", cx);
                pause(200, cx).await;
                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v: &mut LauncherView, cx| {
                        v.field.update(cx, |f, cx| f.set_value("co", window, cx));
                    });
                });
                pause(450, cx).await;
                record("02_typed_dark");
                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v: &mut LauncherView, cx| {
                        v.field.update(cx, |f, cx| f.set_value("", window, cx));
                        v.open_list_subview(ListSubviewKind::AppVolume, window, cx);
                    });
                });
                pause(450, cx).await;
                record("03_subview_dark");
                apply_theme(light_look, cx);
                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v: &mut LauncherView, cx| {
                        v.exit_subview_to_root(window, cx);
                        v.refresh_widgets(cx);
                    });
                });
                pause(600, cx).await;
                record("04_root_row_light");
                let compact = |favorites: bool| flashrail_core::presenter::LauncherSize {
                    width: 750.0,
                    height: 475.0,
                    compact: Some(flashrail_core::presenter::Compact { favorites }),
                };
                let folded = flashrail_core::launcher::fold::ROW as i32;
                apply_theme(dark_look, cx);
                let _ = win.update(cx, |_, _, cx| {
                    view.update(cx, |v: &mut LauncherView, cx| v.set_size(compact(false), cx));
                });
                place_client(hwnd, 750, folded);
                pause(500, cx).await;
                record("06_compact_row_dark");
                let seeded = fake_task.widgets_prefs_now();
                let mut default_row = seeded.clone();
                default_row.set_row(flashrail_core::widgets::row::default_row());
                fake_task.set_widgets_prefs(default_row);
                let _ = win.update(cx, |_, _, cx| {
                    view.update(cx, |v: &mut LauncherView, cx| v.refresh_widgets(cx));
                });
                pause(400, cx).await;
                record("06b_compact_default_row_dark");
                fake_task.set_widgets_prefs(seeded);
                let _ = win.update(cx, |_, _, cx| {
                    view.update(cx, |v: &mut LauncherView, cx| v.refresh_widgets(cx));
                });
                pause(400, cx).await;
                press("down", cx);
                pause(300, cx).await;
                record("07_compact_card_focused_dark");
                press("up", cx);
                let _ = win.update(cx, |_, _, cx| {
                    view.update(cx, |v: &mut LauncherView, cx| v.set_size(compact(true), cx));
                });
                pause(500, cx).await;
                record("08_compact_row_favorites_dark");
                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v: &mut LauncherView, cx| {
                        v.field.update(cx, |f, cx| f.set_value("co", window, cx));
                    });
                });
                place_client(hwnd, 750, 475);
                pause(500, cx).await;
                record("09_compact_typed_dark");
                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v: &mut LauncherView, cx| {
                        v.field.update(cx, |f, cx| f.set_value("", window, cx));
                    });
                });
                place_client(hwnd, 750, folded);
                apply_theme(light_look, cx);
                pause(500, cx).await;
                record("10_compact_row_light");
                apply_theme(dark_look, cx);
                for (name, row) in own_rows() {
                    let mut prefs = fake_task.widgets_prefs_now();
                    prefs.set_row(
                        row.iter()
                            .map(|(id, units)| flashrail_core::preferences::RowCard {
                                id: id.to_string(),
                                units: *units,
                            })
                            .collect(),
                    );
                    fake_task.set_widgets_prefs(prefs);
                    let _ = win.update(cx, |_, _, cx| {
                        view.update(cx, |v: &mut LauncherView, cx| v.refresh_widgets(cx));
                    });
                    pause(350, cx).await;
                    record(name);
                }
                apply_theme(light_look, cx);
                pause(350, cx).await;
                record("24_own_light");
                apply_theme(dark_look, cx);
                for (name, row, track) in playing_rows() {
                    let mut prefs = fake_task.widgets_prefs_now();
                    prefs.set_row(
                        row.iter()
                            .map(|(id, units)| flashrail_core::preferences::RowCard {
                                id: id.to_string(),
                                units: *units,
                            })
                            .collect(),
                    );
                    fake_task.set_widgets_prefs(prefs);
                    fake_task.set_media(Ok(track));
                    let _ = win.update(cx, |_, _, cx| {
                        view.update(cx, |v: &mut LauncherView, cx| v.refresh_widgets(cx));
                    });
                    if name.ends_with("light") {
                        apply_theme(light_look, cx);
                    }
                    pause(1300, cx).await;
                    record(name);
                }
                apply_theme(dark_look, cx);
                let records: Vec<_> = extension_shots()
                    .iter()
                    .flat_map(|(_, pair)| pair.iter().map(|(id, _)| shot_record(id)))
                    .collect();
                for (file, png) in shot_icons(&records) {
                    fake_task.set_icon(&file, Ok(Some(png)));
                }
                fake_task.set_installed_widgets(records);
                for (name, pair) in extension_shots() {
                    let mut prefs = fake_task.widgets_prefs_now();
                    prefs.set_row(
                        pair.iter()
                            .map(|(id, _)| flashrail_core::preferences::RowCard {
                                id: id.to_string(),
                                units: 6,
                            })
                            .collect(),
                    );
                    fake_task.set_widgets_prefs(prefs);
                    let _ = win.update(cx, |_, _, cx| {
                        view.update(cx, |v: &mut LauncherView, cx| v.refresh_widgets(cx));
                    });
                    pause(300, cx).await;
                    let _ = win.update(cx, |_, _, cx| {
                        view.update(cx, |v: &mut LauncherView, cx| {
                            for (id, ops) in &pair {
                                let Some(ops) = ops else { continue };
                                let session = v
                                    .widget_runs()
                                    .by_card
                                    .get(*id)
                                    .and_then(|run| run.session.clone());
                                if let Some(session) = session {
                                    v.extension_ui_event(
                                        flashrail_core::exthost::api::UiEvent::Render {
                                            session,
                                            ops: ops.clone(),
                                        },
                                        cx,
                                    );
                                }
                            }
                        });
                    });
                    pause(400, cx).await;
                    record(name);
                    apply_theme(light_look, cx);
                    pause(300, cx).await;
                    record(&format!("{name}_light"));
                    apply_theme(dark_look, cx);
                }
                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v: &mut LauncherView, cx| v.put_away(window, cx));
                    window.remove_window();
                });
                cx.update(|cx| cx.quit());
            })
            .await
        })
        .detach();
    });
    let failed = failures.lock().unwrap_or_else(|p| p.into_inner()).clone();
    if failed.is_empty() {
        Ok(())
    } else {
        Err(failed.join("; "))
    }
}

fn pump_window_paint(hwnd: isize) {
    let h = HWND(hwnd as *mut _);
    unsafe {
        let _ = RedrawWindow(
            Some(h),
            None,
            None,
            RDW_INVALIDATE | RDW_UPDATENOW | RDW_FRAME,
        );
    }
}

fn capture_window_png(hwnd: isize, dest: &Path) -> Result<(u32, u32), String> {
    let rect = window_rect(hwnd)?;
    let w = (rect.right - rect.left).max(1);
    let h = (rect.bottom - rect.top).max(1);
    let privacy = flashrail_core::privacy::Privacy::default();
    let allowed = flashrail_core::privacy::allow(&privacy)?;
    let shot =
        flashrail_core::capture::window(&allowed, hwnd, (rect.left, rect.top, w, h))?;
    let png = shot.to_png()?;
    std::fs::write(dest, png).map_err(|e| format!("write {} failed: {e}", dest.display()))?;
    Ok((shot.width as u32, shot.height as u32))
}

fn shot_record(id: &str) -> flashrail_core::widgets::installed::WidgetRecord {
    let (extension, name) = flashrail_core::widgets::row::extension_of(id).unwrap_or(("x", "x"));
    flashrail_core::widgets::installed::WidgetRecord {
        id: id.to_string(),
        extension: extension.to_string(),
        name: name.to_string(),
        title: name.replace('-', " "),
        interval_secs: 600,
        entrypoint: format!("C:/shots/{extension}/widgets/{name}.js"),
        icon: Some("icon.png".to_string()),
        ..Default::default()
    }
}

/// The pictures of the extensions `records` name, by the file each is read from.
pub(crate) fn shot_icons(
    records: &[flashrail_core::widgets::installed::WidgetRecord],
) -> Vec<(String, Vec<u8>)> {
    const PAIRS: [([u8; 3], [u8; 3]); 5] = [
        ([88, 101, 242], [255, 255, 255]),
        ([239, 83, 80], [255, 244, 240]),
        ([30, 185, 110], [235, 255, 244]),
        ([255, 152, 0], [255, 250, 235]),
        ([38, 45, 60], [124, 196, 255]),
    ];
    records
        .iter()
        .filter_map(|record| {
            let (ground, middle) = PAIRS[record.extension.len() % PAIRS.len()];
            let file = record.asset(record.icon.as_deref()?)?;
            Some((file, render_badge_png(64, ground, middle)))
        })
        .collect()
}

/// Rows of Flashrail's own cards at the widths that change what they show.
fn own_rows() -> Vec<(&'static str, Vec<(&'static str, u8)>)> {
    use flashrail_core::widgets::row::{CLOCK, WEATHER, WORLD_CLOCK};
    vec![
        ("18_own_halves", vec![(CLOCK, 6), (WORLD_CLOCK, 6)]),
        ("19_own_wide_clock", vec![(CLOCK, 12)]),
        ("20_own_wide_world", vec![(WORLD_CLOCK, 12)]),
        ("21_own_wide_weather", vec![(WEATHER, 12)]),
        ("22_own_thirds", vec![(CLOCK, 4), (WORLD_CLOCK, 4), (WEATHER, 4)]),
        ("23_own_quarters", vec![(CLOCK, 3), (WORLD_CLOCK, 3), (WEATHER, 6)]),
    ]
}

/// A row of Now Playing, and what plays in it.
type PlayingRow = (
    &'static str,
    Vec<(&'static str, u8)>,
    Option<flashrail_core::media::Track>,
);

/// Now Playing at each width, then paused, without a cover, live, and with nothing on.
fn playing_rows() -> Vec<PlayingRow> {
    use flashrail_core::widgets::row::{CLOCK, NOW_PLAYING, WEATHER};
    let on = playing_track();
    let paused = flashrail_core::media::Track {
        playing: false,
        ..on.clone()
    };
    let plain = flashrail_core::media::Track {
        title: "A very long video title that could never fit in the row it is given here".into(),
        artist: "A channel with quite a long name".into(),
        cover: None,
        can_next: false,
        can_previous: false,
        ..on.clone()
    };
    let live = flashrail_core::media::Track {
        title: "Morning radio".into(),
        artist: "Twitch".into(),
        duration: None,
        ..on.clone()
    };
    let halves = vec![(NOW_PLAYING, 6), (CLOCK, 6)];
    let quarters = vec![(NOW_PLAYING, 3), (CLOCK, 3), (WEATHER, 6)];
    vec![
        ("25_playing_wide", vec![(NOW_PLAYING, 12)], Some(on.clone())),
        ("26_playing_eight", vec![(NOW_PLAYING, 8), (CLOCK, 4)], Some(on.clone())),
        ("27_playing_half", halves.clone(), Some(on.clone())),
        ("28_playing_five", vec![(NOW_PLAYING, 5), (WEATHER, 7)], Some(on.clone())),
        ("28b_playing_quarter", quarters.clone(), Some(on.clone())),
        ("28c_paused_quarter", quarters, Some(paused.clone())),
        ("28d_paused_half", halves.clone(), Some(paused)),
        ("28e_plain_half", halves.clone(), Some(plain)),
        ("28f_live_wide", vec![(NOW_PLAYING, 12)], Some(live)),
        ("28g_nothing_half", halves.clone(), None),
        ("29_playing_light", halves, Some(on)),
    ]
}

/// A song with a cover of its own: a low sun over the sea.
pub(crate) fn playing_track() -> flashrail_core::media::Track {
    let side = flashrail_core::media::cover::SIDE;
    let picture = image::RgbImage::from_fn(side, side, |x, y| {
        let (across, down) = (x as f32 / side as f32, y as f32 / side as f32);
        let from_sun = ((across - 0.5).powi(2) + (down - 0.52).powi(2)).sqrt();
        let mix = |top: f32, foot: f32| top + (foot - top) * (down / 0.66).min(1.0);
        if down > 0.66 {
            let lane = (across - 0.5).abs() < 0.16 && (y / 4) % 2 == 0;
            return image::Rgb(if lane { [255, 190, 120] } else { [52, 24, 78] });
        }
        if from_sun < 0.24 {
            return image::Rgb([255, 214, 130]);
        }
        image::Rgb([mix(84.0, 250.0) as u8, mix(38.0, 104.0) as u8, mix(138.0, 110.0) as u8])
    });
    let mut png = std::io::Cursor::new(Vec::new());
    let _ = picture.write_to(&mut png, image::ImageFormat::Png);
    flashrail_core::media::Track {
        cover: flashrail_core::media::cover::Cover::from_picture(&png.into_inner()).map(Arc::new),
        ..crate::ui::cards::sample_track(crate::ui::media::unix_ms())
    }
}

/// Three cities' clocks as they stand now.
pub(crate) fn zones() -> Vec<flashrail_core::zones::Reading> {
    let here = crate::ui::widgets::local_now();
    [("London", 480), ("Tokyo", 1020), ("New York", 180)]
        .into_iter()
        .map(|(city, offset_minutes)| {
            let minute = crate::ui::cards::minute_there(here.minute_of_day, offset_minutes);
            flashrail_core::zones::Reading {
                city: city.to_string(),
                key: String::new(),
                clock: format!("{:02}:{:02}", minute / 60, minute % 60),
                weekday: "Sun".to_string(),
                offset_minutes,
            }
        })
        .collect()
}

/// A widget's render: `top` with `props`, holding `items`.
fn widget_ops(
    top: &str,
    props: serde_json::Value,
    items: &[(&str, serde_json::Value)],
) -> serde_json::Value {
    let mut ops = vec![
        serde_json::json!({ "op": "create", "id": 1, "$t": top, "props": props }),
        serde_json::json!({ "op": "append", "parent": 0, "child": 1 }),
    ];
    for (at, (tag, props)) in items.iter().enumerate() {
        let id = 10 + at as u64;
        ops.push(serde_json::json!({ "op": "create", "id": id, "$t": tag, "props": props }));
        ops.push(serde_json::json!({ "op": "append", "parent": 1, "child": id }));
    }
    serde_json::Value::Array(ops)
}

/// What a widget showing a repository's numbers renders.
pub(crate) fn repo_stats() -> serde_json::Value {
    use serde_json::json;
    widget_ops(
        "Widget.Stats",
        json!({ "isLoading": false }),
        &[
            ("Widget.Stats.Item", json!({ "title": "Stars", "value": "12.4k" })),
            ("Widget.Stats.Item", json!({ "title": "Forks", "value": "1,208" })),
        ],
    )
}

type ShotPair = Vec<(&'static str, Option<serde_json::Value>)>;

/// Rows of two extension cards each, one per template, and what each one's run renders.
fn extension_shots() -> Vec<(&'static str, ShotPair)> {
    use serde_json::json;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_millis() as f64);
    let line: Vec<f64> = (0..40)
        .map(|n| 50.0 + 18.0 * (n as f64 / 4.0).sin() + n as f64)
        .collect();
    vec![
        (
            "13_ext_stats_gauges",
            vec![
                (
                    "ext:github/repo-stats",
                    Some(repo_stats()),
                ),
                (
                    "ext:system-monitor/usage",
                    Some(widget_ops(
                        "Widget.Gauges",
                        json!({ "isLoading": false }),
                        &[
                            ("Widget.Gauges.Item", json!({ "title": "CPU", "fraction": 0.42 })),
                            ("Widget.Gauges.Item", json!({ "title": "Memory", "fraction": 0.71, "value": "71%" })),
                        ],
                    )),
                ),
            ],
        ),
        (
            "14_ext_list_charts",
            vec![
                (
                    "ext:linear/my-issues",
                    Some(widget_ops(
                        "Widget.List",
                        json!({ "isLoading": false }),
                        &[
                            ("Widget.List.Item", json!({ "title": "Fix login flow", "subtitle": "ENG-412" })),
                            ("Widget.List.Item", json!({ "title": "Ship widgets", "subtitle": "ENG-398" })),
                        ],
                    )),
                ),
                (
                    "ext:stocks/watchlist",
                    Some(widget_ops(
                        "Widget.Charts",
                        json!({ "isLoading": false }),
                        &[(
                            "Widget.Charts.Item",
                            json!({ "title": "AAPL", "points": line, "accessories": [{ "text": "$231.40" }] }),
                        )],
                    )),
                ),
            ],
        ),
        (
            "15_ext_media_timer",
            vec![
                (
                    "ext:spotify/now-playing",
                    Some(widget_ops(
                        "Widget.Media",
                        json!({ "isLoading": false, "media": {
                            "title": "Midnight City", "artist": "M83",
                            "duration": 243.0, "position": 81.0, "observedAt": now, "isPlaying": true
                        } }),
                        &[],
                    )),
                ),
                (
                    "ext:timers/focus",
                    Some(widget_ops(
                        "Widget.Timer",
                        json!({ "isLoading": false, "title": "Focus", "subtitle": "Deep work",
                                "endsAt": now + 1_140_000.0, "duration": 1_500_000.0 }),
                        &[],
                    )),
                ),
            ],
        ),
        (
            "16_ext_status_loading",
            vec![
                (
                    "ext:status/github",
                    Some(widget_ops(
                        "Widget.Status",
                        json!({ "isLoading": false, "title": "All systems operational", "subtitle": "Checked 2 min ago" }),
                        &[],
                    )),
                ),
                ("ext:pokedex/random", None),
            ],
        ),
        (
            "17_ext_pictures",
            vec![
                (
                    "ext:pokedex/pokemon-of-the-day",
                    Some(widget_ops(
                        "Widget.Gauges",
                        json!({ "isLoading": false }),
                        &[(
                            "Widget.Gauges.Item",
                            json!({ "title": "Infernape", "value": "Infernape",
                                    "subtitle": "#0392 · Fire / Fighting", "fraction": 1,
                                    "color": "#e56c3e", "icon": shot_picture("#e56c3e") }),
                        )],
                    )),
                ),
                (
                    "ext:github/my-pull-requests",
                    Some(widget_ops(
                        "Widget.List",
                        json!({ "isLoading": false }),
                        &[
                            ("Widget.List.Item", json!({ "title": "Widget row", "subtitle": "#412", "icon": shot_picture("#7FE7FF") })),
                            ("Widget.List.Item", json!({ "title": "Corners", "subtitle": "#398", "icon": { "source": "Star", "tintColor": "#FFC46B" } })),
                        ],
                    )),
                ),
            ],
        ),
    ]
}

/// A plain picture as an extension would name one: a soft disc in `colour`, as a data address.
fn shot_picture(colour: &str) -> String {
    let svg = format!(
        "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 64 64'>\
         <circle cx='32' cy='32' r='26' fill='{colour}'/>\
         <circle cx='24' cy='24' r='8' fill='white' fill-opacity='0.55'/></svg>"
    );
    format!("data:image/svg+xml,{}", svg.replace('#', "%23"))
}

fn place_client(hwnd: isize, logical_w: i32, logical_h: i32) {
    crate::ui::drain::place_client_between_updates(hwnd, logical_w, logical_h);
}

/// The window as the screen shows it, with `pad` pixels of what is around it, so corners,
/// rims and shadows composed by DWM are in the picture.
fn capture_screen_png(hwnd: isize, pad: i32, dest: &Path) -> Result<(u32, u32), String> {
    let rect = window_rect(hwnd)?;
    let privacy = flashrail_core::privacy::Privacy::default();
    let allowed = flashrail_core::privacy::allow(&privacy)?;
    let shot = flashrail_core::capture::region(
        &allowed,
        rect.left - pad,
        rect.top - pad,
        (rect.right - rect.left) + 2 * pad,
        (rect.bottom - rect.top) + 2 * pad,
    )?;
    let png = shot.to_png()?;
    std::fs::write(dest, png).map_err(|e| format!("write {} failed: {e}", dest.display()))?;
    Ok((shot.width as u32, shot.height as u32))
}

fn window_rect(hwnd: isize) -> Result<RECT, String> {
    let mut rect = RECT::default();
    let dwm_ok = unsafe {
        DwmGetWindowAttribute(
            HWND(hwnd as *mut _),
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut rect as *mut RECT as *mut _,
            std::mem::size_of::<RECT>() as u32,
        )
        .is_ok()
    };
    if dwm_ok && rect.right > rect.left && rect.bottom > rect.top {
        return Ok(rect);
    }
    unsafe { GetWindowRect(HWND(hwnd as *mut _), &mut rect) }
        .map_err(|e| format!("GetWindowRect failed: {e}"))?;
    Ok(rect)
}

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

fn seeded_brain() -> FakeBrain {
    let brain = FakeBrain::new();

    brain.set_rows(vec![
        make_row("app:code", "app", "Visual Studio Code", "Application", "Application"),
        make_row("flashrail:widgets", "command", "Widgets", "Pin clock, world clock & weather", "Command"),
        make_row("flashrail:store", "command", "Extension Store", "Browse Raycast extensions for Windows", "Command"),
        make_row("flashrail:appVolume", "command", "App Volume", "Adjust per-app audio levels", "Command"),
        make_row("flashrail:processes", "command", "Processes", "Inspect memory and quit apps", "Command"),
    ]);

    let mut chrome_vol = make_row(
        "appvol:chrome.exe",
        "appvol",
        "Google Chrome",
        "Muted, was at 42%",
        "Audio",
    );
    chrome_vol.toggle = Some(false);
    brain.set_app_volume_rows(vec![
        make_row("appvol:spotify.exe", "appvol", "Spotify", "78%", "Audio"),
        make_row("appvol:discord.exe", "appvol", "Discord", "100%", "Audio"),
        chrome_vol,
        make_row("appvol:obs64.exe", "appvol", "OBS Studio", "64%", "Audio"),
        make_row("appvol:firefox.exe", "appvol", "Firefox", "25%", "Audio"),
    ]);

    let make_proc = |pid: &str, name: &str, subtitle: &str| {
        let mut r = make_row(&format!("proc:{pid}"), "process", name, subtitle, "Process");
        r.target = pid.to_string();
        r
    };
    brain.set_process_rows(vec![
        make_proc("10420", "Visual Studio Code", "1434 MB, has a window"),
        make_proc("2188", "Google Chrome", "980 MB, has a window"),
        make_proc("6640", "Rust Analyzer", "640 MB"),
        make_proc("9120", "Spotify", "312 MB, has a window"),
        make_proc("4012", "Discord", "284 MB, has a window"),
    ]);

    let make_ctrl = |id: &str, title: &str, app: &str, kind: &str| {
        let mut r = make_row(id, "control", title, kind, kind);
        r.source = format!("{app} · {kind}");
        r
    };
    brain.set_control_rows(Ok(vec![
        make_ctrl("ctrl:0", "Run Build Task", "Visual Studio Code", "Button"),
        make_ctrl("ctrl:1", "Problems", "Visual Studio Code", "Tab"),
        make_ctrl("ctrl:2", "Search files by name", "Visual Studio Code", "Edit"),
        make_ctrl("ctrl:3", "Toggle Primary Side Bar", "Visual Studio Code", "MenuItem"),
        make_ctrl("ctrl:4", "Stage All Changes", "Visual Studio Code", "Button"),
    ]));

    brain.set_workspace_windows(6);

    let mut prefs = Widgets::default();
    prefs.set_row(flashrail_core::widgets::row::row_from_pins(&[
        "clock".to_string(),
        "worldclock".to_string(),
        "weather".to_string(),
    ]));
    prefs.seconds = false;
    prefs.fahrenheit = true;
    prefs.place.name = "San Francisco".to_string();
    prefs.clocks = vec!["London".to_string(), "Tokyo".to_string(), "New York".to_string()];
    brain.set_widgets_prefs(prefs);

    brain.set_world_clocks(
        zones()
            .into_iter()
            .map(|there| (there.city.clone(), Some(there)))
            .collect(),
    );

    brain.set_media(Ok(Some(playing_track())));
    brain.set_weather(Ok(Weather {
        place: "San Francisco".to_string(),
        temperature: 64.0,
        feels_like: 62.0,
        high: 69.0,
        low: 53.0,
        code: 2,
        is_day: true,
        unit: 'F',
        hours: hours(),
    }));

    brain.set_store_ready(true);
    brain.set_store_browse(Ok(sample_browse()));
    brain.set_store_gallery(sample_gallery_urls());
    brain.set_store_preparation(Some(sample_preparation()));
    seed_store_assets(&brain);

    brain
}

const ICON_GITHUB: &str = "https://files.raycast.com/shot-icon-github";
const ICON_LINEAR: &str = "https://files.raycast.com/shot-icon-linear";
const ICON_TAILSCALE: &str = "https://files.raycast.com/shot-icon-tailscale";
const ICON_COLOR: &str = "https://files.raycast.com/shot-icon-color";
const AVATAR_RAYCAST: &str = "https://files.raycast.com/shot-avatar-raycast";
const AVATAR_LINEAR: &str = "https://files.raycast.com/shot-avatar-linear";
const AVATAR_TAILSCALE: &str = "https://files.raycast.com/shot-avatar-tailscale";
const AVATAR_THOMAS: &str = "https://files.raycast.com/shot-avatar-thomas";
const SHOT_ONE: &str = "https://files.raycast.com/shot-preview-01";
const SHOT_TWO: &str = "https://files.raycast.com/shot-preview-02";

fn sample_gallery_urls() -> Vec<String> {
    vec![SHOT_ONE.to_string(), SHOT_TWO.to_string()]
}

fn render_badge_png(size: u32, bg: [u8; 3], accent: [u8; 3]) -> Vec<u8> {
    let mut img = image::RgbaImage::new(size, size);
    let c = size as f32 * 0.5;
    let r_outer = size as f32 * 0.48;
    let r_inner = size as f32 * 0.24;
    for y in 0..size {
        for x in 0..size {
            let dx = x as f32 + 0.5 - c;
            let dy = y as f32 + 0.5 - c;
            let dist = (dx * dx + dy * dy).sqrt();
            let grad = (y as f32 / size as f32) * 0.28;
            let px = if dist <= r_inner {
                [accent[0], accent[1], accent[2], 255]
            } else if dist <= r_outer {
                [
                    (bg[0] as f32 * (1.0 - grad)).round() as u8,
                    (bg[1] as f32 * (1.0 - grad)).round() as u8,
                    (bg[2] as f32 * (1.0 - grad)).round() as u8,
                    255,
                ]
            } else {
                [0, 0, 0, 0]
            };
            img.put_pixel(x, y, image::Rgba(px));
        }
    }
    let mut buf = std::io::Cursor::new(Vec::new());
    img.write_to(&mut buf, image::ImageFormat::Png).unwrap();
    buf.into_inner()
}

fn render_mock_screenshot_png(w: u32, h: u32, accent: [u8; 3], alt_accent: [u8; 3]) -> Vec<u8> {
    let mut img = image::RgbaImage::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let t = x as f32 / w as f32;
            let v = y as f32 / h as f32;
            let r = (22.0 + t * accent[0] as f32 * 0.28 + (1.0 - v) * alt_accent[0] as f32 * 0.16)
                .clamp(0.0, 255.0) as u8;
            let g = (24.0 + t * accent[1] as f32 * 0.28 + (1.0 - v) * alt_accent[1] as f32 * 0.16)
                .clamp(0.0, 255.0) as u8;
            let b = (30.0 + t * accent[2] as f32 * 0.28 + (1.0 - v) * alt_accent[2] as f32 * 0.16)
                .clamp(0.0, 255.0) as u8;
            let in_card = x >= w / 9 && x <= w * 8 / 9 && y >= h / 8 && y <= h * 7 / 8;
            let px = if in_card {
                let in_header = y <= h / 8 + h / 7;
                let in_bar = y >= h / 3 && y <= h / 3 + h / 11 && x >= w / 6 && x <= w * 5 / 6;
                let in_row2 =
                    y >= h / 2 && y <= h / 2 + h / 11 && x >= w / 6 && x <= w * 2 / 3;
                if in_bar {
                    [accent[0], accent[1], accent[2], 255]
                } else if in_row2 {
                    [alt_accent[0], alt_accent[1], alt_accent[2], 255]
                } else if in_header {
                    [34, 36, 44, 255]
                } else {
                    [20, 22, 28, 255]
                }
            } else {
                [r, g, b, 255]
            };
            img.put_pixel(x, y, image::Rgba(px));
        }
    }
    let mut buf = std::io::Cursor::new(Vec::new());
    img.write_to(&mut buf, image::ImageFormat::Png).unwrap();
    buf.into_inner()
}

fn seed_store_assets(brain: &FakeBrain) {
    brain.set_ext_remote_image(ICON_GITHUB, render_badge_png(128, [36, 41, 47], [240, 246, 252]), "png");
    brain.set_ext_remote_image(ICON_LINEAR, render_badge_png(128, [94, 106, 210], [255, 255, 255]), "png");
    brain.set_ext_remote_image(ICON_TAILSCALE, render_badge_png(128, [30, 32, 38], [148, 163, 184]), "png");
    brain.set_ext_remote_image(ICON_COLOR, render_badge_png(128, [236, 72, 153], [254, 240, 138]), "png");
    brain.set_ext_remote_image(AVATAR_RAYCAST, render_badge_png(64, [255, 99, 99], [255, 255, 255]), "png");
    brain.set_ext_remote_image(AVATAR_LINEAR, render_badge_png(64, [99, 102, 241], [224, 231, 255]), "png");
    brain.set_ext_remote_image(AVATAR_TAILSCALE, render_badge_png(64, [71, 85, 105], [226, 232, 240]), "png");
    brain.set_ext_remote_image(AVATAR_THOMAS, render_badge_png(64, [16, 185, 129], [209, 250, 229]), "png");
    brain.set_ext_remote_image(
        SHOT_ONE,
        render_mock_screenshot_png(640, 400, [96, 165, 250], [167, 139, 250]),
        "png",
    );
    brain.set_ext_remote_image(
        SHOT_TWO,
        render_mock_screenshot_png(640, 400, [52, 211, 153], [56, 189, 248]),
        "png",
    );
}

fn sample_browse() -> Browse {
    Browse {
        rows: vec![
            StoreRow {
                name: "github".to_string(),
                folder: "extensions/github".to_string(),
                title: "GitHub".to_string(),
                description: "Search repositories, pull requests, issues, and workflow runs across your orgs.".to_string(),
                author: "raycast".to_string(),
                author_name: "Raycast".to_string(),
                author_avatar: AVATAR_RAYCAST.to_string(),
                categories: vec!["Developer Tools".to_string(), "Productivity".to_string()],
                mark: "code",
                platforms: vec!["Windows".to_string(), "macOS".to_string()],
                downloads: 482_900,
                revision: "a91f30c".to_string(),
                icon: ICON_GITHUB.to_string(),
                commands: vec![
                    RowCommand {
                        name: "search-repos".to_string(),
                        title: "Search Repositories".to_string(),
                        description: "Find and open any repository".to_string(),
                        mode: "view".to_string(),
                        runnable: true,
                    },
                    RowCommand {
                        name: "my-prs".to_string(),
                        title: "My Pull Requests".to_string(),
                        description: "Review and merge open PRs".to_string(),
                        mode: "view".to_string(),
                        runnable: true,
                    },
                ],
                installed: Some(Installed {
                    revision: "91ab002".to_string(),
                    source: "store".to_string(),
                    outdated: true,
                }),
                blocked: None,
                source_url: "https://github.com/raycast/extensions/tree/main/extensions/github".to_string(),
                widgets: vec![flashrail_core::store::ListedWidget {
                    name: "my-pull-requests".to_string(),
                    title: "My Pull Requests".to_string(),
                    description: "Your open pull requests and the reviews they wait on".to_string(),
                }],
                native: false,
            },
            StoreRow {
                name: "linear".to_string(),
                folder: "extensions/linear".to_string(),
                title: "Linear".to_string(),
                description: "Create issues, jump to cycles, and update project milestones directly from FlashRail.".to_string(),
                author: "linear".to_string(),
                author_name: "Linear".to_string(),
                author_avatar: AVATAR_LINEAR.to_string(),
                categories: vec!["Productivity".to_string()],
                mark: "check",
                platforms: vec!["Windows".to_string(), "macOS".to_string()],
                downloads: 214_500,
                revision: "f22c8b1".to_string(),
                icon: ICON_LINEAR.to_string(),
                commands: vec![RowCommand {
                    name: "create-issue".to_string(),
                    title: "Create Issue".to_string(),
                    description: "File a new Linear issue".to_string(),
                    mode: "view".to_string(),
                    runnable: true,
                }],
                installed: None,
                blocked: None,
                source_url: "https://github.com/raycast/extensions/tree/main/extensions/linear".to_string(),
                widgets: Vec::new(),
                native: false,
            },
            StoreRow {
                name: "tailscale".to_string(),
                folder: "extensions/tailscale".to_string(),
                title: "Tailscale".to_string(),
                description: "Inspect tailnet devices, copy MagicDNS addresses, and switch exit nodes.".to_string(),
                author: "tailscale".to_string(),
                author_name: "Tailscale".to_string(),
                author_avatar: AVATAR_TAILSCALE.to_string(),
                categories: vec!["Developer Tools".to_string()],
                mark: "globe",
                platforms: vec!["Windows".to_string(), "macOS".to_string()],
                downloads: 129_400,
                revision: "c081e44".to_string(),
                icon: ICON_TAILSCALE.to_string(),
                commands: vec![],
                installed: Some(Installed {
                    revision: "c081e44".to_string(),
                    source: "store".to_string(),
                    outdated: false,
                }),
                blocked: None,
                source_url: String::new(),
                widgets: Vec::new(),
                native: false,
            },
            StoreRow {
                name: "color-picker".to_string(),
                folder: "extensions/color-picker".to_string(),
                title: "Color Picker".to_string(),
                description: "Sample hex, RGB, and HSL palettes and organize brand swatches.".to_string(),
                author: "thomas".to_string(),
                author_name: "Thomas Paul Mann".to_string(),
                author_avatar: AVATAR_THOMAS.to_string(),
                categories: vec!["Design Tools".to_string()],
                mark: "Brush",
                platforms: vec!["Windows".to_string()],
                downloads: 96_300,
                revision: "7b4410a".to_string(),
                icon: ICON_COLOR.to_string(),
                commands: vec![],
                installed: None,
                blocked: None,
                source_url: "https://github.com/raycast/extensions/tree/main/extensions/color-picker".to_string(),
                widgets: Vec::new(),
                native: false,
            },
        ],
        categories: vec![
            Category {
                name: "Developer Tools".to_string(),
                count: 412,
                mark: "code",
            },
            Category {
                name: "Productivity".to_string(),
                count: 328,
                mark: "check",
            },
            Category {
                name: "Design Tools".to_string(),
                count: 94,
                mark: "Brush",
            },
            Category {
                name: "Communication".to_string(),
                count: 71,
                mark: "chat",
            },
        ],
        matched: 4,
        total: 1_240,
        hidden: 184,
        updates: 1,
        fetched_at: 1_796_780_000,
    }
}

fn sample_preparation() -> Preparation {
    Preparation {
        name: "linear".to_string(),
        title: "Linear".to_string(),
        revision: "f22c8b1".to_string(),
        folder: "extensions/linear".to_string(),
        icon: ICON_LINEAR.to_string(),
        source_url: "https://github.com/raycast/extensions/tree/main/extensions/linear".to_string(),
        files: 28,
        bytes: 184_320,
        commands: vec![
            PreparedCommand {
                name: "create-issue".to_string(),
                title: "Create Issue".to_string(),
                description: "File a new Linear issue".to_string(),
                mode: "view".to_string(),
                runnable: true,
            },
            PreparedCommand {
                name: "active-cycle".to_string(),
                title: "Active Cycle".to_string(),
                description: "Browse issues in your active cycle".to_string(),
                mode: "view".to_string(),
                runnable: true,
            },
        ],
        capabilities: vec![
            Reached {
                id: "clipboard".to_string(),
                title: "Read and write clipboard".to_string(),
                detail: "Copies issue links and reads clipboard content when creating an issue.".to_string(),
                seen_in: vec!["src/create-issue.tsx".to_string()],
                mediated: true,
            },
            Reached {
                id: "network".to_string(),
                title: "Connect to the internet".to_string(),
                detail: "Calls Linear's GraphQL API directly from the Node extension runtime.".to_string(),
                seen_in: vec!["src/api/client.ts".to_string(), "src/active-cycle.tsx".to_string()],
                mediated: false,
            },
        ],
        packages: vec![
            "@linear/sdk".to_string(),
            "@raycast/utils".to_string(),
            "date-fns".to_string(),
        ],
        secrets: vec!["Personal API Key".to_string()],
        api_warning: None,
        mac_only: vec![],
        refused: vec![],
        not_enforced: "Unmediated capabilities run directly in Node and are not blocked by FlashRail.",
    }
}

/// An afternoon turning to a clear night with a shower between.
pub(crate) fn hours() -> Vec<flashrail_core::weather::Hour> {
    [(14, 64.0, 2), (15, 63.0, 3), (16, 61.0, 61), (17, 59.0, 1), (18, 57.0, 0), (19, 56.0, 0), (20, 55.0, 2)]
        .into_iter()
        .map(|(hour, temperature, code)| flashrail_core::weather::Hour {
            hour,
            temperature,
            code,
            is_day: hour < 17,
        })
        .collect()
}
