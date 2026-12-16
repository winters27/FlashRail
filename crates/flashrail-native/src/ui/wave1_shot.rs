//! Dev/review visual screenshot capture mode for Wave 1 native views (`--wave1-shot [out_dir]`).
//!
//! Launches real GPU-rendered GPUI windows (`LauncherView` in Emoji, Clipboard and
//! compact Answer modes, and standalone `AskView`) seeded with rich in-memory fixtures (zero
//! writes to real user data) and writes real PNG captures via
//! `flashrail_core::capture::window` across Spectral Monochrome Dark and Frost
//! Light themes.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use flashrail_core::ai::approval::{AiAsking, Asking};
use flashrail_core::ai::chat::{
    AiDone, AiSaid, AiUsed, AiUsing, Finished, Spent, Step, Summary, Turn, Used,
};
use flashrail_core::ai::openai::{Attached, Part};
use flashrail_core::clipboard::commands::RawDetail;
use flashrail_core::clipboard::kind::Kind;
use flashrail_core::clipboard::monitor::Skipped;
use flashrail_core::clipboard::store::{Collection, Entry};
use flashrail_core::commands::ai::AskOpen;
use flashrail_core::preferences::{Appearance, Theme};
use flashrail_core::presenter::{Compact, LauncherSize, Look};
use gpui_kit::{App, AsyncApp};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;

use crate::ui::ask::brain::{AskBrain, FakeAskBrain};
use crate::ui::ask::{open_ask_window, AskView};
use crate::ui::brain::{Brain, FakeBrain};
use crate::ui::drain::{
    place_client_between_updates, place_window_between_updates, show_window_between_updates,
};
use crate::ui::guard::polled;
use crate::ui::launcher::LauncherView;
use crate::ui::theme;

/// What the compact launcher is asked in the answer shots, and its answer in two pieces: what
/// has arrived while it is still writing, and the rest.
const ANSWER_QUESTION: &str = "What is taking up space in my Downloads folder?";
const ANSWER_WORDS: [&str; 2] = [
    "Your **Downloads** folder holds 9.8 GB. The largest files:\n\n1. `ubuntu-24.04-desktop-amd64.iso`, 5.7 GB\n2. `holiday-photos-2026.zip`, 2.1 GB\n",
    "3. `screen-recording-12-01.mkv`, 880 MB\n4. `Flashrail-0.5.0-setup.exe`, 96 MB\n\nThe ISO and the installer are safe to delete once you have used them.",
];
const APPROVAL_QUESTION: &str = "Turn my speakers down to 30%";

pub fn run(args: &[OsString]) -> Result<(), String> {
    let out_dir = args
        .first()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("wave1-shots"));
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

        // 1. Seed LauncherView for Emoji & Clipboard captures.
        let fake_launcher = Arc::new(seeded_launcher_brain());
        let launcher_brain: Arc<dyn Brain> = fake_launcher.clone();
        let (send, _rx) = crate::shell::queue();
        let opened_launcher = match crate::ui::open_launcher(
            &launcher_brain,
            &send,
            None,
            (flashrail_core::launcher_size(&Appearance::default()), dark_look),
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

        // 2. Seed standalone AskView for AI Chat captures.
        let fake_ask = Arc::new(seeded_ask_brain());
        let ask_brain: Arc<dyn AskBrain> = fake_ask.clone();
        let opened_ask = match open_ask_window(
            ask_brain,
            dark_look,
            loaded,
            (1920.0, 1080.0),
            None,
            AskOpen::Default,
            None,
            None,
            cx,
        ) {
            Ok(o) => o,
            Err(why) => {
                failures_run
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .push(format!("open ask: {why}"));
                cx.quit();
                return;
            }
        };

        let l_hwnd = opened_launcher.hwnd;
        let l_win = opened_launcher.window;
        let l_view = opened_launcher.view.clone();
        let a_hwnd = opened_ask.hwnd;
        let a_win = opened_ask.window;
        let a_view = opened_ask.view.clone();
        let failures_task = failures_run.clone();
        let fake_task = fake_launcher.clone();

        cx.spawn(async move |cx: &mut AsyncApp| {
            polled("wave1 screenshot capture", async move {
                let record = |hwnd: isize, name: &str| {
                    let dest = out_dir.join(format!("{name}.png"));
                    match capture_window_png(hwnd, &dest) {
                        Ok((w, h)) => println!("wave1-shot: {} ({w}x{h})", dest.display()),
                        Err(why) => {
                            eprintln!("wave1-shot: failed {name}: {why}");
                            failures_task
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .push(format!("{name}: {why}"));
                        }
                    }
                };

                // --- Launcher embedded views (Emoji & Clipboard) ---
                place_window_between_updates(l_hwnd, 680, 460);
                show_window_between_updates(l_hwnd);
                cx.background_executor()
                    .timer(Duration::from_millis(350))
                    .await;

                // 01: Emoji Picker Dark (Spectral)
                let _ = l_win.update(cx, |_, window, cx| {
                    l_view.update(cx, |v: &mut LauncherView, cx| {
                        v.summoned(window, cx);
                        v.open_emoji(window, cx);
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(450))
                    .await;
                record(l_hwnd, "01_emoji_dark");

                // 02: Emoji Picker Frost Light
                let shown_light = flashrail_core::summon::apply_backdrop(
                    l_hwnd,
                    light_look.backdrop,
                    light_look.tint_alpha,
                    light_look.theme,
                );
                cx.update(|cx| theme::apply(light_look, loaded, cx));
                let _ = l_win.update(cx, |_, _, cx| {
                    l_view.update(cx, |v: &mut LauncherView, cx| {
                        v.set_colours(theme::colours_shown(&light_look, shown_light), cx);
                        v.set_look(light_look, theme::typeface(light_look.font, loaded), cx);
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(400))
                    .await;
                record(l_hwnd, "02_emoji_light");

                // 03: Clipboard History Dark (Text + Code + Skipped Banner)
                let shown_dark = flashrail_core::summon::apply_backdrop(
                    l_hwnd,
                    dark_look.backdrop,
                    dark_look.tint_alpha,
                    dark_look.theme,
                );
                cx.update(|cx| theme::apply(dark_look, loaded, cx));
                let _ = l_win.update(cx, |_, window, cx| {
                    l_view.update(cx, |v: &mut LauncherView, cx| {
                        v.set_colours(theme::colours_shown(&dark_look, shown_dark), cx);
                        v.set_look(dark_look, theme::typeface(dark_look.font, loaded), cx);
                        v.open_clipboard(window, cx);
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(450))
                    .await;
                record(l_hwnd, "03_clipboard_text_dark");

                // 04: Clipboard History Dark (Image Preview)
                let _ = l_win.update(cx, |_, _, cx| {
                    l_view.update(cx, |v: &mut LauncherView, cx| {
                        v.clipboard_select(1, cx);
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(400))
                    .await;
                record(l_hwnd, "04_clipboard_image_dark");

                // 05: Clipboard History Frost Light (Color Swatch Preview)
                let shown_light = flashrail_core::summon::apply_backdrop(
                    l_hwnd,
                    light_look.backdrop,
                    light_look.tint_alpha,
                    light_look.theme,
                );
                cx.update(|cx| theme::apply(light_look, loaded, cx));
                let _ = l_win.update(cx, |_, _, cx| {
                    l_view.update(cx, |v: &mut LauncherView, cx| {
                        v.set_colours(theme::colours_shown(&light_look, shown_light), cx);
                        v.set_look(light_look, theme::typeface(light_look.font, loaded), cx);
                        v.clipboard_select(2, cx);
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(420))
                    .await;
                record(l_hwnd, "05_clipboard_color_light");

                // 05c-05h: a compact launcher answering in place, the stream published on the
                // fake AI brain's bus as the core publishes it. Each is taken twice: the window
                // alone, which nothing on screen can cover, and from the screen (`_glass`), where
                // the compositor's glass is in the picture.
                let record_screen = |hwnd: isize, name: &str| {
                    record(hwnd, name);
                    let dest = out_dir.join(format!("{name}_glass.png"));
                    match capture_screen_png(hwnd, 16, &dest) {
                        Ok((w, h)) => println!("wave1-shot: {} ({w}x{h})", dest.display()),
                        Err(why) => failures_task
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .push(format!("{name}: {why}")),
                    }
                };
                let ask_bus = fake_task.fake_ask().bus.clone();
                let compact = LauncherSize {
                    width: 750.0,
                    height: 475.0,
                    compact: Some(Compact { favorites: false }),
                };
                let shown_dark = flashrail_core::summon::apply_backdrop(
                    l_hwnd,
                    dark_look.backdrop,
                    dark_look.tint_alpha,
                    dark_look.theme,
                );
                cx.update(|cx| theme::apply(dark_look, loaded, cx));
                let _ = l_win.update(cx, |_, window, cx| {
                    l_view.update(cx, |v: &mut LauncherView, cx| {
                        v.set_colours(theme::colours_shown(&dark_look, shown_dark), cx);
                        v.set_look(dark_look, theme::typeface(dark_look.font, loaded), cx);
                        v.exit_subview_to_root(window, cx);
                        v.set_size(compact, cx);
                        v.open_answer(ANSWER_QUESTION.into(), window, cx);
                    });
                });
                place_client_between_updates(l_hwnd, 750, 475);
                show_window_between_updates(l_hwnd);
                cx.background_executor()
                    .timer(Duration::from_millis(900))
                    .await;
                record_screen(l_hwnd, "05c_compact_answering_dark");

                ask_bus.publish::<AiUsing>(Step {
                    id: "s1".into(),
                    tool: "list_directory".into(),
                    subject: "Downloads".into(),
                });
                ask_bus.publish::<AiUsed>(Used {
                    id: "s1".into(),
                    ok: true,
                });
                ask_bus.publish::<AiSaid>(ANSWER_WORDS[0].into());
                cx.background_executor()
                    .timer(Duration::from_millis(700))
                    .await;
                record_screen(l_hwnd, "05d_compact_writing_dark");

                ask_bus.publish::<AiSaid>(ANSWER_WORDS[1].into());
                ask_bus.publish::<AiDone>(Finished::default());
                cx.background_executor()
                    .timer(Duration::from_millis(600))
                    .await;
                record_screen(l_hwnd, "05e_compact_answered_dark");

                let shown_light = flashrail_core::summon::apply_backdrop(
                    l_hwnd,
                    light_look.backdrop,
                    light_look.tint_alpha,
                    light_look.theme,
                );
                cx.update(|cx| theme::apply(light_look, loaded, cx));
                let _ = l_win.update(cx, |_, _, cx| {
                    l_view.update(cx, |v: &mut LauncherView, cx| {
                        v.set_colours(theme::colours_shown(&light_look, shown_light), cx);
                        v.set_look(light_look, theme::typeface(light_look.font, loaded), cx);
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(600))
                    .await;
                record_screen(l_hwnd, "05f_compact_answered_light");

                let _ = l_win.update(cx, |_, window, cx| {
                    l_view.update(cx, |v: &mut LauncherView, cx| {
                        v.exit_subview_to_root(window, cx);
                        v.open_answer(APPROVAL_QUESTION.into(), window, cx);
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(900))
                    .await;
                record_screen(l_hwnd, "05g_compact_answering_light");

                ask_bus.publish::<AiAsking>(Some(Asking {
                    id: "ask:7".into(),
                    title: "Set the volume".into(),
                    subject: "Speakers to 30%".into(),
                    touches: "Changes this machine's sound".into(),
                    instead: None,
                    lasting: None,
                }));
                cx.background_executor()
                    .timer(Duration::from_millis(200))
                    .await;
                let _ = l_win.update(cx, |_, _, cx| {
                    l_view.update(cx, |v: &mut LauncherView, cx| {
                        if let Some(answer) = v.answer_view().cloned() {
                            answer.update(cx, |a: &mut AskView, cx| {
                                a.mark_approval_settled_for_test();
                                cx.notify();
                            });
                        }
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(500))
                    .await;
                record_screen(l_hwnd, "05h_compact_approval_light");

                let _ = l_win.update(cx, |_, window, cx| {
                    l_view.update(cx, |v: &mut LauncherView, cx| v.exit_subview_to_root(window, cx));
                });

                // Close launcher window before shooting standalone Ask window.
                let _ = l_win.update(cx, |_, window, cx| {
                    l_view.update(cx, |v: &mut LauncherView, cx| v.put_away(window, cx));
                    window.remove_window();
                });

                // --- Standalone AI Chat Window (Window::Ask) ---
                cx.update(|cx| theme::apply(dark_look, loaded, cx));
                place_window_between_updates(a_hwnd, 940, 680);
                show_window_between_updates(a_hwnd);
                cx.background_executor()
                    .timer(Duration::from_millis(450))
                    .await;

                // 06: AI Chat Ready Hero (Dark Spectral)
                record(a_hwnd, "06_ask_hero_dark");

                let _ = a_win.update(cx, |_, _, cx| {
                    a_view.update(cx, |v: &mut AskView, cx| {
                        v.attachments.push(Attached {
                            name: "release-notes.md".into(),
                            kind: "text".into(),
                            body: String::new(),
                            bytes: 18_400,
                        });
                        cx.notify();
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(350))
                    .await;
                record(a_hwnd, "06b_ask_carrying_dark");
                let mut kept = Vec::new();
                let _ = a_win.update(cx, |_, _, cx| {
                    a_view.update(cx, |v: &mut AskView, cx| {
                        v.attachments.clear();
                        kept = std::mem::take(&mut v.conversations);
                        cx.notify();
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(300))
                    .await;
                record(a_hwnd, "06c_ask_rail_empty_dark");
                let _ = a_win.update(cx, |_, _, cx| {
                    a_view.update(cx, |v: &mut AskView, cx| {
                        v.conversations = kept;
                        cx.notify();
                    });
                });

                // 07: AI Chat Rich Conversation (Thinking + Tool Step + Markdown Code Block + Tally)
                let _ = a_win.update(cx, |_, _, cx| {
                    a_view.update(cx, |v: &mut AskView, cx| {
                        v.turns = sample_turns();
                        v.spent = Spent {
                            input: 1_240,
                            output: 412,
                            cost: Some(0.0068),
                            unpriced: 0,
                            rate: Some(74.0),
                            answers: 2,
                            generating_ms: 5_560,
                            ..Default::default()
                        };
                        cx.notify();
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(420))
                    .await;
                record(a_hwnd, "07_ask_transcript_dark");

                let _ = a_win.update(cx, |_, _, cx| {
                    a_view.update(cx, |v: &mut AskView, cx| v.press_bin("c2".into(), cx));
                });
                cx.background_executor()
                    .timer(Duration::from_millis(300))
                    .await;
                record(a_hwnd, "07e_ask_bin_armed_dark");
                let _ = a_win.update(cx, |_, _, cx| {
                    a_view.update(cx, |v: &mut AskView, cx| {
                        v.disarm_forget();
                        cx.notify();
                    });
                });

                let _ = a_win.update(cx, |_, _, cx| {
                    a_view.update(cx, |v: &mut AskView, cx| {
                        v.turns.push(Turn {
                            role: "user".into(),
                            text: "And on the light theme?".into(),
                            attachments: Vec::new(),
                            parts: Vec::new(),
                        });
                        v.streaming = true;
                        v.streaming_parts.clear();
                        cx.notify();
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(900))
                    .await;
                record(a_hwnd, "07b_ask_thinking_dark");

                let _ = a_win.update(cx, |_, _, cx| {
                    a_view.update(cx, |v: &mut AskView, cx| {
                        v.streaming_parts = vec![Part::Thinking {
                            text: "The light theme draws the same path with darker ink.".into(),
                            ms: None,
                        }];
                        v.follow_the_answer();
                        cx.notify();
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(700))
                    .await;
                record(a_hwnd, "07c_ask_thinking_live_dark");

                let _ = a_win.update(cx, |_, _, cx| {
                    a_view.update(cx, |v: &mut AskView, cx| {
                        v.streaming_parts = vec![Part::Text {
                            text: "The same path works on the light theme; only the ink".into(),
                        }];
                        v.follow_the_answer();
                        cx.notify();
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(600))
                    .await;
                record(a_hwnd, "07d_ask_writing_dark");
                let _ = a_win.update(cx, |_, _, cx| {
                    a_view.update(cx, |v: &mut AskView, cx| {
                        v.streaming = false;
                        v.streaming_parts.clear();
                        v.turns.pop();
                        cx.notify();
                    });
                });

                // 08: AI Chat Approval Card (Frost Light)
                let shown_light = flashrail_core::summon::apply_backdrop(
                    a_hwnd,
                    light_look.backdrop,
                    light_look.tint_alpha,
                    light_look.theme,
                );
                cx.update(|cx| theme::apply(light_look, loaded, cx));
                let _ = a_win.update(cx, |_, _, cx| {
                    a_view.update(cx, |v: &mut AskView, cx| {
                        v.set_frosted(shown_light, cx);
                        v.set_look(light_look, theme::typeface(light_look.font, loaded), cx);
                        v.asking = Some(Asking {
                            id: "ask:42".into(),
                            title: "Run PowerShell script".into(),
                            subject: "cargo test -p flashrail-core --lib".into(),
                            touches: "Runs a local build and test command in C:\\Sill".into(),
                            instead: Some(
                                "Windows Hello is not enrolled on this device, so Enter confirms."
                                    .into(),
                            ),
                            lasting: None,
                        });
                        v.mark_approval_settled_for_test();
                        cx.notify();
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(420))
                    .await;
                record(a_hwnd, "08_ask_approval_light");

                let _ = a_win.update(cx, |_, window, cx| {
                    a_view.update(cx, |v: &mut AskView, cx| v.will_close(window, cx));
                    window.remove_window();
                });
                cx.update(|cx| cx.quit());
            })
            .await
        })
        .detach();
    });

    let failed = failures.lock().unwrap_or_else(|p| p.into_inner());
    if !failed.is_empty() {
        return Err(format!(
            "{} screenshot capture(s) failed: {}",
            failed.len(),
            failed.join("; ")
        ));
    }
    Ok(())
}

/// The window's bounds as DWM draws them, else as Windows places it.
fn window_rect(raw_hwnd: isize) -> Result<RECT, String> {
    let h = HWND(raw_hwnd as *mut core::ffi::c_void);
    let mut rect = RECT::default();
    // SAFETY: local RECT written by DwmGetWindowAttribute / GetWindowRect.
    unsafe {
        let dwm_ok = DwmGetWindowAttribute(
            h,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut rect as *mut RECT).cast(),
            std::mem::size_of::<RECT>() as u32,
        )
        .is_ok();
        if !dwm_ok {
            GetWindowRect(h, &mut rect).map_err(|e| format!("GetWindowRect: {e}"))?;
        }
    }
    Ok(rect)
}

/// The window as the screen shows it, `pad` pixels of what is around it included, so the
/// compositor's glass, rim and corners are in the picture.
fn capture_screen_png(raw_hwnd: isize, pad: i32, path: &Path) -> Result<(u32, u32), String> {
    let rect = window_rect(raw_hwnd)?;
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
    std::fs::write(path, png).map_err(|e| format!("write {} failed: {e}", path.display()))?;
    Ok((shot.width as u32, shot.height as u32))
}

fn capture_window_png(raw_hwnd: isize, path: &Path) -> Result<(u32, u32), String> {
    let rect = window_rect(raw_hwnd)?;
    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    if width <= 0 || height <= 0 {
        return Err(format!("invalid window bounds {width}x{height}"));
    }

    let privacy = flashrail_core::privacy::Privacy::default();
    let allowed = flashrail_core::privacy::allow(&privacy)?;
    let shot =
        flashrail_core::capture::window(&allowed, raw_hwnd, (rect.left, rect.top, width, height))?;
    let png = shot.to_png()?;
    std::fs::write(path, png).map_err(|e| format!("write {} failed: {e}", path.display()))?;
    Ok((shot.width as u32, shot.height as u32))
}

fn synthetic_preview_png() -> Vec<u8> {
    let w = 240u32;
    let h = 136u32;
    let mut pix = tiny_skia::Pixmap::new(w, h).expect("pixmap");
    for y in 0..h {
        for x in 0..w {
            let fx = x as f32 / w as f32;
            let fy = y as f32 / h as f32;
            let r = (24.0 + fx * 64.0) as u8;
            let g = (30.0 + fy * 115.0) as u8;
            let b = (48.0 + (1.0 - fx) * 145.0) as u8;
            let idx = ((y * w + x) * 4) as usize;
            let d = pix.data_mut();
            d[idx] = r;
            d[idx + 1] = g;
            d[idx + 2] = b;
            d[idx + 3] = 255;
        }
    }
    pix.encode_png().unwrap_or_default()
}

fn seeded_launcher_brain() -> FakeBrain {
    let brain = FakeBrain::new();
    brain.set_emoji_recent(vec![
        "emoji:\u{1F525}".into(),
        "emoji:\u{1F680}".into(),
        "emoji:\u{2728}".into(),
        "emoji:\u{1F44D}".into(),
        "emoji:\u{1F389}".into(),
        "emoji:\u{1F9E0}".into(),
        "emoji:\u{26A1}".into(),
        "emoji:\u{2705}".into(),
    ]);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(1_796_780_000);

    let img_png = synthetic_preview_png();
    let entries = vec![
        Entry {
            id: 1,
            kind: Kind::Text,
            text: "pub fn clipboard_entry_raw(core: &'static Core, id: i64) -> Result<Option<RawDetail>, String> {\n    let clipboard = history(core)?;\n    clipboard.now_viewing(id);\n    // Zero-base64 PNG bytes directly into GPUI Image::from_bytes\n}".into(),
            first_seen: now - 300,
            last_seen: now - 45,
            uses: 4,
            pinned: true,
            app: Some("Code.exe".into()),
            app_path: None,
            bytes: 215,
            rich: true,
            title: Some("clipboard_entry_raw() signature".into()),
        },
        Entry {
            id: 2,
            kind: Kind::Image,
            text: "Image 240x136".into(),
            first_seen: now - 600,
            last_seen: now - 180,
            uses: 2,
            pinned: true,
            app: Some("Snapflare.exe".into()),
            app_path: None,
            bytes: img_png.len() as i64,
            rich: false,
            title: Some("Spectral Gradient Capture".into()),
        },
        Entry {
            id: 3,
            kind: Kind::Color,
            text: "#7FE7FF".into(),
            first_seen: now - 1_200,
            last_seen: now - 900,
            uses: 3,
            pinned: false,
            app: Some("Figma.exe".into()),
            app_path: None,
            bytes: 7,
            rich: false,
            title: None,
        },
        Entry {
            id: 4,
            kind: Kind::Link,
            text: "https://github.com/longbridge/gpui-kit".into(),
            first_seen: now - 4_000,
            last_seen: now - 3_600,
            uses: 1,
            pinned: false,
            app: Some("msedge.exe".into()),
            app_path: None,
            bytes: 38,
            rich: false,
            title: None,
        },
        Entry {
            id: 5,
            kind: Kind::Text,
            text: "Meeting notes: finalize Wave 1 visual polish pass and verify Frost Light contrast across all panels.".into(),
            first_seen: now - 95_000,
            last_seen: now - 95_000,
            uses: 1,
            pinned: false,
            app: Some("Obsidian.exe".into()),
            app_path: None,
            bytes: 99,
            rich: false,
            title: None,
        },
    ];
    brain.set_clipboard_detail(
        2,
        RawDetail {
            entry: entries[1].clone(),
            image_png: Some(img_png),
            app_icon_png: None,
        },
    );
    brain.set_clipboard_entries(entries);
    brain.set_clipboard_collections(vec![
        Collection {
            id: 1,
            name: "rust".into(),
            created: now - 86_400,
            count: 6,
        },
        Collection {
            id: 2,
            name: "colors".into(),
            created: now - 86_400,
            count: 4,
        },
    ]);
    brain.set_clipboard_skipped(Some(Skipped {
        what: "GitHub token".into(),
        length: 40,
    }));
    brain
}

fn seeded_ask_brain() -> FakeAskBrain {
    let brain = FakeAskBrain::new();
    *brain.conversations.lock().unwrap() = vec![
        Summary {
            id: "c1".into(),
            title: "Zero-copy PNG decoding in GPUI".into(),
            replies: 3,
            age: 180,
            open: true,
            ..Default::default()
        },
        Summary {
            id: "c2".into(),
            title: "Explain Windows DWM extended bounds".into(),
            replies: 2,
            age: 5_400,
            open: false,
            ..Default::default()
        },
        Summary {
            id: "c3".into(),
            title: "SQLite FTS5 prefix query tuning".into(),
            replies: 4,
            age: 100_000,
            open: false,
            ..Default::default()
        },
        Summary {
            id: "c4".into(),
            title: "Draft release notes for FlashRail".into(),
            replies: 1,
            age: 420_000,
            open: false,
            ..Default::default()
        },
    ];
    brain
}

fn sample_turns() -> Vec<Turn> {
    vec![
        Turn {
            role: "user".into(),
            text: "How should we avoid base64 overhead when rendering clipboard screenshots in GPUI?"
                .into(),
            attachments: Vec::new(),
            parts: Vec::new(),
        },
        Turn {
            role: "assistant".into(),
            text: "Skip the data URI string and pass raw PNG bytes directly into Image::from_bytes."
                .into(),
            attachments: Vec::new(),
            parts: vec![
                Part::Thinking {
                    text: "Clipboard blobs are already stored as PNG bytes in SQLite. Encoding to base64 and decoding back wastes CPU and doubles peak memory.".into(),
                    ms: Some(1_240),
                },
                Part::Step {
                    id: "step-1".into(),
                    tool: "read_file".into(),
                    subject: "crates/flashrail-core/src/clipboard/commands.rs".into(),
                    ok: Some(true),
                },
                Part::Text {
                    text: "### Direct PNG path\n\nReturn raw `Vec<u8>` bytes from `clipboard_entry_raw()` and hand them directly to GPUI:\n\n- **Zero base64 encoding** on the SQLite worker thread\n- **Immediate GPU texture cleanup** via `cx.drop_image` on selection change or hide\n\n```rust\nlet handle = Arc::new(Image::from_bytes(ImageFormat::Png, bytes));\n```"
                        .into(),
                },
            ],
        },
    ]
}
