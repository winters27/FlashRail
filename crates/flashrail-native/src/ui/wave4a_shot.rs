//! Dev/review visual screenshot capture mode for Wave 4A native views (`--wave4a-shot [out_dir]`).

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use flashrail_core::dictation::panel::PanelStatus;
use flashrail_core::frame::RgbaImage;
use flashrail_core::keysheet::{KeyLine, KeySection, ACTING, ANYWHERE, MOVING, OPENING};
use flashrail_core::launcher::marks::{letter, Icon};
use flashrail_core::launcher::rows::Row;
use flashrail_core::preferences::{Appearance, Theme};
use flashrail_core::presenter::Look;
use flashrail_core::welcome::{greeting, Facts};
use gpui_kit::{App, AppContext, AsyncApp};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;

use crate::ui::brain::{Brain, FakeBrain};
use crate::ui::dictation::{dictation_window_options, DictationView, COUNT};
use crate::ui::drain::{place_window_between_updates, show_window_between_updates};
use crate::ui::guard::polled;
use crate::ui::launcher::LauncherView;
use crate::ui::note::{note_window_options, NoteView, Standing};
use crate::ui::theme;

pub fn run(args: &[OsString]) -> Result<(), String> {
    let out_dir = args
        .first()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("wave4a-shots"));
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

        let win = opened.window;
        let view = opened.view.clone();
        let raw_hwnd = opened.hwnd;
        let out = out_dir.clone();
        let errs = failures_run.clone();

        cx.spawn(async move |cx: &mut AsyncApp| {
            polled("wave4a-shot runner", async move {
                place_window_between_updates(raw_hwnd, 750, 540);
                show_window_between_updates(raw_hwnd);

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
                    view.update(cx, |v: &mut LauncherView, cx| v.open_switcher(window, cx));
                });
                cx.background_executor()
                    .timer(Duration::from_millis(420))
                    .await;
                record(raw_hwnd, "01_switcher_dark");

                apply_theme(light_look, cx);
                cx.background_executor()
                    .timer(Duration::from_millis(320))
                    .await;
                record(raw_hwnd, "02_switcher_light");

                apply_theme(dark_look, cx);
                fake.set_welcome(Some(sample_welcome(false)));
                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v: &mut LauncherView, cx| v.open_welcome(window, cx));
                });
                cx.background_executor()
                    .timer(Duration::from_millis(360))
                    .await;
                record(raw_hwnd, "03_welcome_dark");

                fake.set_welcome(Some(sample_welcome(true)));
                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v: &mut LauncherView, cx| v.open_welcome(window, cx));
                });
                cx.background_executor()
                    .timer(Duration::from_millis(360))
                    .await;
                record(raw_hwnd, "04_welcome_taken_dark");

                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v: &mut LauncherView, cx| {
                        v.open_key_sheet(true, window, cx)
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(360))
                    .await;
                record(raw_hwnd, "05_keysheet_dark");

                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v: &mut LauncherView, cx| v.put_away(window, cx));
                    window.remove_window();
                });

                let bands = sample_bands();
                for (name, status, look) in [
                    ("06_dictation_listening_dark", PanelStatus::Listening, dark_look),
                    (
                        "07_dictation_transcribing_dark",
                        PanelStatus::Transcribing,
                        dark_look,
                    ),
                    (
                        "08_dictation_confirming_light",
                        PanelStatus::Confirming,
                        light_look,
                    ),
                ] {
                    let face = theme::typeface(look.font, loaded);
                    let opened_d = cx.update(|cx| {
                        let mut h = 0isize;
                        let r =
                            gpui_kit::open_window(dictation_window_options(None, cx), cx, |w, cx| {
                                h = crate::ui::hwnd_of(w).unwrap_or(0);
                                cx.new(|_| {
                                    DictationView::new_preview(status, &bands, look, face, false)
                                })
                            });
                        r.map(|(w, _)| (w, h))
                    });
                    if let Ok((dw, dh)) = opened_d {
                        place_window_between_updates(dh, 276, 108);
                        show_window_between_updates(dh);
                        cx.background_executor()
                            .timer(Duration::from_millis(320))
                            .await;
                        record(dh, name);
                        let _ = dw.update(cx, |_, w, _| w.remove_window());
                    }
                }

                for (name, look, standing) in [
                    ("09_note_dark", dark_look, Standing::Saved),
                    ("10_note_light", light_look, Standing::Failed),
                ] {
                    let face = theme::typeface(look.font, loaded);
                    let opened_n = cx.update(|cx| {
                        let mut h = 0isize;
                        let r = gpui_kit::open_window(
                            note_window_options(Some((1920.0, 1080.0)), None, cx),
                            cx,
                            |w, cx| {
                                h = crate::ui::hwnd_of(w).unwrap_or(0);
                                cx.new(|cx| {
                                    NoteView::new_preview(
                                        "note-1".into(),
                                        "Wave 4A checklist\n\n- Window Switcher with 280 px live preview\n- First-run Welcome and live KeySheet\n- Floating Dictation pill (Listening, Transcribing, Copied, Confirming)\n- Standalone Note scratchpad with debounced flush".into(),
                                        standing,
                                        false,
                                        look,
                                        face,
                                        false,
                                        w,
                                        cx,
                                    )
                                })
                            },
                        );
                        r.map(|(w, _)| (w, h))
                    });
                    if let Ok((nw, nh)) = opened_n {
                        flashrail_core::summon::dark_sheet(nh, look.theme);
                        place_window_between_updates(nh, 480, 420);
                        show_window_between_updates(nh);
                        cx.background_executor()
                            .timer(Duration::from_millis(360))
                            .await;
                        record(nh, name);
                        let _ = nw.update(cx, |_, w, _| w.remove_window());
                    }
                }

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

fn capture_window_png(hwnd: isize, dest: &Path) -> Result<(u32, u32), String> {
    let rect = window_rect(hwnd)?;
    let w = (rect.right - rect.left).max(1);
    let h = (rect.bottom - rect.top).max(1);
    let allowed = flashrail_core::privacy::allowed_regardless();
    let shot = flashrail_core::capture::window(&allowed, hwnd, (rect.left, rect.top, w, h))?;
    let png = shot.to_png()?;
    std::fs::write(dest, png).map_err(|e| format!("write {}: {e}", dest.display()))?;
    Ok((shot.width as u32, shot.height as u32))
}

fn window_rect(raw: isize) -> Result<RECT, String> {
    let h = HWND(raw as *mut core::ffi::c_void);
    let mut rect = RECT::default();
    let ok = unsafe {
        DwmGetWindowAttribute(
            h,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut rect as *mut _ as *mut core::ffi::c_void,
            std::mem::size_of::<RECT>() as u32,
        )
        .is_ok()
    };
    if !ok {
        unsafe { GetWindowRect(h, &mut rect) }.map_err(|e| format!("GetWindowRect: {e}"))?;
    }
    Ok(rect)
}

fn sample_preview_png() -> Vec<u8> {
    let (w, h) = (360u32, 224u32);
    let mut img = RgbaImage::from_pixel(w, h, [22, 24, 30, 255]);
    for y in 0..28 {
        for x in 0..w {
            img.put_pixel(x, y, [32, 35, 44, 255]);
        }
    }
    for y in 28..h {
        for x in 0..76 {
            img.put_pixel(x, y, [27, 29, 36, 255]);
        }
    }
    for row in 0..7 {
        let y0 = 44 + row * 22;
        let len = 120 + ((row * 53) % 130);
        for y in y0..(y0 + 8).min(h) {
            for x in 96..(96 + len).min(w - 16) {
                let c = if row == 2 {
                    [124, 178, 212, 255]
                } else {
                    [78, 84, 98, 255]
                };
                img.put_pixel(x, y, c);
            }
        }
    }
    let mut bgra = Vec::with_capacity((w * h * 4) as usize);
    for px in img.pixels() {
        bgra.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
    }
    flashrail_core::capture::Shot {
        width: w as i32,
        height: h as i32,
        pixels: bgra,
    }
    .to_png()
    .unwrap_or_default()
}

fn sample_bands() -> [f32; COUNT] {
    let mut out = [0.0f32; COUNT];
    for (i, slot) in out.iter_mut().enumerate() {
        let u = i as f32 / (COUNT - 1) as f32;
        let env = (std::f32::consts::PI * u).sin();
        let wave = 0.45 + 0.55 * (u * 14.0).sin().abs();
        *slot = (env * wave).clamp(0.05, 0.98);
    }
    out
}

fn sample_welcome(taken: bool) -> flashrail_core::welcome::Welcome {
    greeting(&Facts {
        windows_key: !taken,
        summon: "Alt+Space",
        summon_taken: taken,
        tray: true,
        roots: vec!["C:\\Users\\Brandon".into(), "D:\\Projects".into()],
    })
}

fn seeded_brain() -> FakeBrain {
    let brain = FakeBrain::new();
    let rows = vec![
        Row {
            id: "window:1001".into(),
            mode: "window".into(),
            target: "1001".into(),
            title: "crates/flashrail-native - Visual Studio Code".into(),
            subtitle: "Visual Studio Code".into(),
            program: Some("Visual Studio Code".into()),
            icon: Icon::Letter(letter("Visual Studio Code")),
            ..Default::default()
        },
        Row {
            id: "window:1002".into(),
            mode: "window".into(),
            target: "1002".into(),
            title: "FlashRail Design Review - Zen Browser".into(),
            subtitle: "Zen Browser".into(),
            program: Some("Zen Browser".into()),
            icon: Icon::Letter(letter("Zen Browser")),
            ..Default::default()
        },
        Row {
            id: "window:1003".into(),
            mode: "window".into(),
            target: "1003".into(),
            title: "Windows Terminal - pwsh".into(),
            subtitle: "Windows Terminal · Minimized".into(),
            program: Some("Windows Terminal".into()),
            icon: Icon::Letter(letter("Windows Terminal")),
            ..Default::default()
        },
        Row {
            id: "window:1004".into(),
            mode: "window".into(),
            target: "1004".into(),
            title: "Obsidian Vault - Brain".into(),
            subtitle: "Obsidian".into(),
            program: Some("Obsidian".into()),
            icon: Icon::Letter(letter("Obsidian")),
            ..Default::default()
        },
    ];
    brain.set_switcher_windows(rows);
    brain.set_window_preview("1001", sample_preview_png());
    brain.set_welcome(Some(sample_welcome(false)));
    brain.set_key_sheet(vec![
        KeySection {
            title: OPENING,
            keys: vec![
                KeyLine {
                    chord: "Win".into(),
                    does: "Open FlashRail".into(),
                    changed: false,
                    contested: false,
                    refused: false,
                },
                KeyLine {
                    chord: "Ctrl+Alt+W".into(),
                    does: "Open the window switcher".into(),
                    changed: false,
                    contested: false,
                    refused: false,
                },
            ],
        },
        KeySection {
            title: ANYWHERE,
            keys: vec![KeyLine {
                chord: "Alt+Space".into(),
                does: "Additional summon hotkey".into(),
                changed: false,
                contested: false,
                refused: true,
            }],
        },
        KeySection {
            title: MOVING,
            keys: vec![
                KeyLine {
                    chord: "Down".into(),
                    does: "Next row".into(),
                    changed: false,
                    contested: false,
                    refused: false,
                },
                KeyLine {
                    chord: "Ctrl+K".into(),
                    does: "Open actions".into(),
                    changed: false,
                    contested: false,
                    refused: false,
                },
            ],
        },
        KeySection {
            title: ACTING,
            keys: vec![KeyLine {
                chord: "Enter".into(),
                does: "Run the selected row".into(),
                changed: false,
                contested: false,
                refused: false,
            }],
        },
    ]);
    brain
}
