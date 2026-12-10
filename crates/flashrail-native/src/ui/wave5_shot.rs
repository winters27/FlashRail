use std::ffi::OsString;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use flashrail_core::action::ActionInfo;
use flashrail_core::action_keys::{Modifier, Shortcut};
use flashrail_core::folder_browse::{
    self, FolderEntry, FolderListing, FolderSort, FolderSummary,
};
use flashrail_core::launcher::preview::{Format as PreviewFormat, Seen};
use flashrail_core::preferences::{Appearance, Theme};
use flashrail_core::presenter::Look;
use gpui_kit::{App, AsyncApp};
use image::{ImageFormat, Rgba, RgbaImage};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{
    RedrawWindow, RDW_FRAME, RDW_INVALIDATE, RDW_UPDATENOW,
};

use crate::ui::brain::{Brain, FakeBrain};
use crate::ui::drain::{place_window_between_updates, show_window_between_updates};
use crate::ui::guard::polled;
use crate::ui::launcher::{LauncherMode, LauncherView};
use crate::ui::theme;
use crate::ui::wave4b_shot::capture_window_png;

fn pump_window_paint(hwnd_raw: isize) {
    let h = HWND(hwnd_raw as *mut core::ffi::c_void);
    // SAFETY: invalidates and flushes paint on our own screenshot window between GPUI updates,
    // so captures finish cleanly even if the display is powered off and vsync_park is parked.
    unsafe {
        let _ = RedrawWindow(
            Some(h),
            None,
            None,
            RDW_INVALIDATE | RDW_UPDATENOW | RDW_FRAME,
        );
    }
}

async fn settle_and_paint(raw_hwnd: isize, cx: &mut AsyncApp, wait_ms: u64) {
    cx.background_executor()
        .timer(Duration::from_millis(wait_ms))
        .await;
    pump_window_paint(raw_hwnd);
    cx.background_executor()
        .timer(Duration::from_millis(90))
        .await;
    pump_window_paint(raw_hwnd);
    cx.background_executor()
        .timer(Duration::from_millis(50))
        .await;
    pump_window_paint(raw_hwnd);
}

fn sample_png(w: u32, h: u32) -> Vec<u8> {
    let mut img = RgbaImage::new(w, h);
    let cx = w as f32 * 0.5;
    let cy = h as f32 * 0.5;
    let r = (w.min(h) as f32) * 0.34;
    for y in 0..h {
        let ty = y as f32 / (h.saturating_sub(1).max(1) as f32);
        for x in 0..w {
            let tx = x as f32 / (w.saturating_sub(1).max(1) as f32);
            let br = (20.0 + tx * 40.0) as u8;
            let bg = (28.0 + ty * 64.0) as u8;
            let bb = (46.0 + (1.0 - ty) * 96.0) as u8;
            let dx = x as f32 - cx;
            let dy = y as f32 - cy;
            let dist = (dx * dx + dy * dy).sqrt();
            let ring = (1.0 - ((dist - r).abs() / 3.2).clamp(0.0, 1.0)) * 0.9;
            let pr = (br as f32 * (1.0 - ring) + 127.0 * ring) as u8;
            let pg = (bg as f32 * (1.0 - ring) + 231.0 * ring) as u8;
            let pb = (bb as f32 * (1.0 - ring) + 255.0 * ring) as u8;
            img.put_pixel(x, y, Rgba([pr, pg, pb, 255]));
        }
    }
    let mut out = Cursor::new(Vec::new());
    let _ = img.write_to(&mut out, ImageFormat::Png);
    out.into_inner()
}

fn entry(
    root: &str,
    name: &str,
    is_dir: bool,
    hidden: bool,
    size: u64,
    modified_secs: i64,
) -> FolderEntry {
    let path = format!("{root}\\{name}");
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
        path,
        is_dir,
        hidden,
        size,
        modified_secs: Some(modified_secs),
        extension: ext,
        kind_label,
    }
}

fn sample_actions() -> Vec<ActionInfo> {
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
            id: "flashrail.revealInFolder".into(),
            title: "Show in Folder".into(),
            icon: "Folder",
            primary: false,
            destructive: false,
            shortcut: Some(Shortcut {
                modifiers: vec![Modifier::Ctrl, Modifier::Shift],
                key: "E".into(),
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
            id: "flashrail.file.rename".into(),
            title: "Rename".into(),
            icon: "Pencil",
            primary: false,
            destructive: false,
            shortcut: None,
        },
        ActionInfo {
            id: "flashrail.file.move".into(),
            title: "Move to Folder".into(),
            icon: "Folder",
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

pub fn run(args: &[OsString]) -> Result<(), String> {
    let out_dir = args
        .first()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("wave5-shots"));
    std::fs::create_dir_all(&out_dir)
        .map_err(|e| format!("create output dir {}: {e}", out_dir.display()))?;

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(1_765_000_000);

    let root = r"C:\Users\Brandon\Projects\FlashRail";
    let root_entries = vec![
        entry(root, "crates", true, false, 0, now - 420),
        entry(root, "docs", true, false, 0, now - 7_200),
        entry(root, "scripts", true, false, 0, now - 1_800),
        entry(root, "Cargo.toml", false, false, 4_218, now - 300),
        entry(root, "main.rs", false, false, 8_640, now - 120),
        entry(root, "wallpaper.png", false, false, 245_760, now - 3_900),
        entry(root, "README.md", false, false, 12_890, now - 90_000),
        entry(root, "archive.zip", false, false, 18_420_000, now - 250_000),
        entry(root, ".env.local", false, true, 312, now - 86_400),
        entry(root, ".gitignore", false, true, 640, now - 400_000),
    ];

    let brain = Arc::new(FakeBrain::default());
    brain.set_actions(sample_actions(), ("Done".into(), None));
    brain.set_folder_listing(
        root,
        Ok(FolderListing {
            path: root.into(),
            parent: Some(r"C:\Users\Brandon\Projects".into()),
            breadcrumbs: folder_browse::breadcrumbs_for(Path::new(root)),
            entries: root_entries,
            total_count: 10,
            hidden_count: 2,
            truncated: false,
            focus_path: None,
        }),
    );
    brain.set_folder_listing(
        r"C:\Users\Brandon\Projects\FlashRail\restricted",
        Err("Permission denied for restricted".into()),
    );
    brain.set_folder_summary(
        &format!("{root}\\crates"),
        Ok(FolderSummary {
            path: format!("{root}\\crates"),
            item_count: 7,
            folder_count: 5,
            file_count: 2,
            hidden_count: 1,
            truncated: false,
            sample_names: vec![
                ("flashrail-core".into(), true),
                ("flashrail-index".into(), true),
                ("flashrail-match".into(), true),
                ("flashrail-native".into(), true),
                ("flashrail-supervisor".into(), true),
                ("README.md".into(), false),
            ],
            hidden_sample_names: vec![(".cargo".into(), true)],
        }),
    );

    brain.set_preview(
        &format!("{root}\\main.rs"),
        Ok(Some(Seen::Text(vec![
            "use flashrail_core::folder_browse::{FolderSort, list_folder};".into(),
            "use flashrail_native::ui::launcher::LauncherView;".into(),
            "".into(),
            "pub fn main() -> Result<(), String> {".into(),
            "    let listing = list_folder(r\"C:\\Users\\Brandon\\Projects\")?;".into(),
            "    println!(\"Loaded {} entries\", listing.entries.len());".into(),
            "    for entry in listing.entries.iter().take(8) {".into(),
            "        println!(\"  {} ({})\", entry.name, entry.kind_label);".into(),
            "    }".into(),
            "    Ok(())".into(),
            "}".into(),
        ]))),
    );
    brain.set_preview(
        &format!("{root}\\wallpaper.png"),
        Ok(Some(Seen::Picture {
            format: PreviewFormat::Png,
            bytes: sample_png(320, 200),
        })),
    );
    brain.set_preview(&format!("{root}\\archive.zip"), Ok(None));

    let failures: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let failures_run = failures.clone();
    let brain_dyn: Arc<dyn Brain> = brain.clone();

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

        let (send, _recv) = crate::shell::queue();
        let opened = match crate::ui::open_launcher(
            &brain_dyn,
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
            polled("wave5-shot runner", async move {
                place_window_between_updates(raw_hwnd, 750, 540);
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
                        v.open_folder_browse(
                            root.into(),
                            Some(format!("{root}\\main.rs")),
                            window,
                            cx,
                        );
                    });
                });
                settle_and_paint(raw_hwnd, cx, 220).await;
                record(raw_hwnd, "01_folder_browse_code_dark");

                let _ = win.update(cx, |_, _, cx| {
                    view.update(cx, |v, cx| {
                        if let LauncherMode::FolderBrowse(s) = &v.mode {
                            if let Some(pos) = s.filtered.iter().position(|it| {
                                s.entries[it.entry_idx].name == "wallpaper.png"
                            }) {
                                v.folder_browse_select(pos, true, cx);
                            }
                        }
                    });
                });
                settle_and_paint(raw_hwnd, cx, 220).await;
                record(raw_hwnd, "02_folder_browse_image_dark");

                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v, cx| {
                        v.folder_browse_select(0, true, cx);
                        v.folder_browse_toggle_actions(window, cx);
                    });
                });
                settle_and_paint(raw_hwnd, cx, 220).await;
                record(raw_hwnd, "03_folder_browse_subfolder_actions_dark");

                apply_theme(light_look, cx);
                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v, cx| {
                        if let LauncherMode::FolderBrowse(s) = &mut v.mode {
                            s.actions_open = false;
                            s.show_hidden = true;
                            s.sort = FolderSort::Modified;
                            s.rebuild_filtered(Some(&format!("{root}\\main.rs")));
                        }
                        v.field.update(cx, |f, cx| f.set_value("ma", window, cx));
                        v.folder_browse_query_changed(cx);
                        v.folder_browse_schedule_preview(true, cx);
                    });
                });
                settle_and_paint(raw_hwnd, cx, 220).await;
                record(raw_hwnd, "04_folder_browse_code_light");

                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v, cx| {
                        v.folder_browse_toggle_actions(window, cx);
                    });
                });
                settle_and_paint(raw_hwnd, cx, 120).await;
                let _ = win.update(cx, |_, _, cx| {
                    view.update(cx, |v, cx| {
                        if let LauncherMode::FolderBrowse(s) = &mut v.mode {
                            let shown = s.shown_actions();
                            if let Some(pos) = shown.iter().position(|&i| s.actions[i].danger) {
                                s.actions_selected = pos;
                                s.reveal_action(pos);
                            }
                        }
                        cx.notify();
                    });
                });
                settle_and_paint(raw_hwnd, cx, 120).await;
                record(raw_hwnd, "06_folder_browse_danger_actions_light");

                apply_theme(dark_look, cx);
                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v, cx| {
                        v.folder_browse_navigate(
                            r"C:\Users\Brandon\Projects\FlashRail\restricted".into(),
                            None,
                            window,
                            cx,
                        );
                    });
                });
                settle_and_paint(raw_hwnd, cx, 200).await;
                record(raw_hwnd, "05_folder_browse_error_dark");

                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v, cx| v.put_away(window, cx));
                });
                let _ = cx.update(|cx| cx.quit());
            })
            .await;
        })
        .detach();
    });

    let errs = failures.lock().unwrap_or_else(|p| p.into_inner());
    if !errs.is_empty() {
        return Err(errs.join("; "));
    }
    Ok(())
}
