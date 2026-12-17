//! Dev/review visual screenshot capture mode for Wave 1 native views (`--wave1-shot [out_dir]`).
//!
//! Launches real GPU-rendered GPUI windows (`LauncherView` in Emoji, Clipboard and
//! compact Answer modes, and standalone `AskView`) seeded with rich in-memory fixtures (zero
//! writes to real user data) and writes real PNG captures via
//! `flashrail_core::capture::window` across Spectral Monochrome Dark and Frost
//! Light themes.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use flashrail_core::ai::approval::{AiAsking, Asking};
use flashrail_core::ai::catalog::effort::Effort;
use flashrail_core::ai::catalog::health::{self, HealthInputs};
use flashrail_core::ai::catalog::offers::{self, OfferInputs};
use flashrail_core::ai::catalog::{
    naming, plans, recognize, words, Access, Choice, ChoiceGroup, Choices, EffortBand, EffortLevel,
    Fix, FixAction, Group, Health, KeyButton, KeyCheck, KeyFacts, ListedModel, Listing, ModelOffer,
    Plan, PlanChoice, Service,
    Standing, Tone, Verdict, Who, SETTINGS_KEYS,
};
use flashrail_core::ai::chat::{
    AiDone, AiSaid, AiUsed, AiUsing, Answerer, Finished, Spent, Step, Summary, Turn, Used,
};
use flashrail_core::ai::provider::Provider;
use flashrail_core::ai::openai::{Attached, Part};
use flashrail_core::clipboard::commands::RawDetail;
use flashrail_core::clipboard::kind::Kind;
use flashrail_core::clipboard::monitor::Skipped;
use flashrail_core::clipboard::store::{Collection, Entry};
use flashrail_core::commands::ai::{AskOpen, Ready};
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
        let ask_task = fake_ask.clone();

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

                // 06d-07o: who answers each conversation and whether that still works, the
                // picker, a key typed into the composer and the tally's card.
                let _ = a_win.update(cx, |_, _, cx| {
                    a_view.update(cx, |v: &mut AskView, cx| {
                        v.conversations = health_rows("c1");
                        v.shown_chat = Some("c1".into());
                        cx.notify();
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(350))
                    .await;
                record(a_hwnd, "06d_ask_rail_health_dark");

                let _ = a_win.update(cx, |_, _, cx| {
                    a_view.update(cx, |v: &mut AskView, cx| {
                        v.conversations = health_rows("c2");
                        v.shown_chat = Some("c2".into());
                        v.turns = plain_turns();
                        cx.notify();
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(350))
                    .await;
                record(a_hwnd, "07f_ask_banner_retired_dark");

                let _ = a_win.update(cx, |_, _, cx| {
                    a_view.update(cx, |v: &mut AskView, cx| {
                        v.conversations = health_rows("");
                        v.shown_chat = None;
                        v.turns.clear();
                        v.spent = Spent::default();
                        v.ready = Ready {
                            ready: true,
                            id: "google".into(),
                            name: Service::Google.name().into(),
                            model: "Gemini 2.5 Pro".into(),
                            kind: "key".into(),
                            standing: Some(shot_standing(Health::Retired, "Gemini 2.5 Pro", true)),
                            ..Ready::default()
                        };
                        cx.notify();
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(400))
                    .await;
                record(a_hwnd, "07g_ask_banner_default_dark");

                *ask_task.choices.lock().unwrap_or_else(|p| p.into_inner()) = shot_choices(false);
                let _ = a_win.update(cx, |_, window, cx| {
                    a_view.update(cx, |v: &mut AskView, cx| {
                        v.ready = shot_ready();
                        v.conversations = health_rows("c1");
                        v.shown_chat = Some("c1".into());
                        v.turns = sample_turns();
                        v.toggle_picker(false, window, cx);
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(450))
                    .await;
                record(a_hwnd, "07h_ask_picker_dark");

                *ask_task.choices.lock().unwrap_or_else(|p| p.into_inner()) = shot_choices(true);
                let _ = a_win.update(cx, |_, window, cx| {
                    a_view.update(cx, |v: &mut AskView, cx| {
                        v.toggle_picker(false, window, cx);
                        v.toggle_picker(false, window, cx);
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(300))
                    .await;
                let _ = a_win.update(cx, |_, window, cx| {
                    a_view.update(cx, |v: &mut AskView, cx| {
                        v.search_picker("flash", window, cx)
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(350))
                    .await;
                record(a_hwnd, "07i_ask_picker_search_dark");

                let key = format!("AIza{}", "x".repeat(35));
                let _ = a_win.update(cx, |_, window, cx| {
                    a_view.update(cx, |v: &mut AskView, cx| {
                        v.toggle_picker(false, window, cx);
                        v.compose(&format!("Here is my key {key}"), window, cx);
                        v.send(window, cx);
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(400))
                    .await;
                record(a_hwnd, "07j_ask_pasted_key_dark");

                let (checked, held) = async_channel::bounded::<()>(1);
                *ask_task
                    .key_check_held
                    .lock()
                    .unwrap_or_else(|p| p.into_inner()) = Some(held);
                let _ = a_win.update(cx, |_, window, cx| {
                    a_view.update(cx, |v: &mut AskView, cx| v.press_banner(0, window, cx));
                });
                cx.background_executor()
                    .timer(Duration::from_millis(400))
                    .await;
                record(a_hwnd, "07o_ask_add_key_checking_dark");
                let _ = a_win.update(cx, |_, window, cx| {
                    a_view.update(cx, |v: &mut AskView, cx| {
                        v.press_banner(2, window, cx);
                        v.compose("", window, cx);
                    });
                });
                drop(checked);

                let _ = a_win.update(cx, |_, _, cx| {
                    a_view.update(cx, |v: &mut AskView, cx| {
                        v.spent = Spent {
                            input: 9_800,
                            output: 2_600,
                            cost: Some(0.0042),
                            unpriced: 0,
                            rate: Some(45.0),
                            answers: 3,
                            generating_ms: 6_200,
                            ..Default::default()
                        };
                        v.ready.price = Some(flashrail_core::ai::pricing::Rate {
                            input: 0.75,
                            output: 3.75,
                        });
                        v.tally_card_forced = true;
                        cx.notify();
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(400))
                    .await;
                record(a_hwnd, "07k_ask_tally_hover_dark");

                let _ = a_win.update(cx, |_, _, cx| {
                    a_view.update(cx, |v: &mut AskView, cx| {
                        v.tally_card_forced = false;
                        v.spent = Spent::default();
                        v.turns.clear();
                        v.conversations.clear();
                        v.shown_chat = None;
                        v.ready = Ready {
                            ready: false,
                            standing: Some(shot_standing(Health::NoKey, "", true)),
                            ..Ready::default()
                        };
                        cx.notify();
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(400))
                    .await;
                record(a_hwnd, "07m_ask_no_key_dark");

                *ask_task.choices.lock().unwrap_or_else(|p| p.into_inner()) = shot_empty_choices();
                let _ = a_win.update(cx, |_, window, cx| {
                    a_view.update(cx, |v: &mut AskView, cx| {
                        v.ready = shot_ready();
                        v.conversations = health_rows("c3");
                        v.shown_chat = Some("c3".into());
                        v.turns = sample_turns();
                        v.toggle_picker(false, window, cx);
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(450))
                    .await;
                record(a_hwnd, "07n_ask_picker_empty_dark");
                let _ = a_win.update(cx, |_, window, cx| {
                    a_view.update(cx, |v: &mut AskView, cx| {
                        v.toggle_picker(false, window, cx);
                        v.conversations = health_rows("c1");
                        v.shown_chat = Some("c1".into());
                        cx.notify();
                    });
                });

                // 07p: Model picker with Effort band (Low..Max on free plan, D-B7 fit proof)
                *ask_task.choices.lock().unwrap_or_else(|p| p.into_inner()) = shot_effort_choices();
                let _ = a_win.update(cx, |_, window, cx| {
                    a_view.update(cx, |v: &mut AskView, cx| {
                        let mut ready = shot_ready();
                        ready.effort = words::effort_word(Effort::High);
                        v.ready = ready;
                        v.conversations = pinned_effort_rows("c1");
                        v.shown_chat = Some("c1".into());
                        v.turns = silent_thought_turns();
                        v.turn_notes = vec![words::effort_refused("Gemini 3.8 Flash", "Max", false)];
                        v.toggle_picker(false, window, cx);
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(450))
                    .await;
                record(a_hwnd, "07p_ask_picker_effort_band_dark");

                // 07q: Pinned group + row menu open + silent-thought & refusal note + chip with effort
                let _ = a_win.update(cx, |_, window, cx| {
                    a_view.update(cx, |v: &mut AskView, cx| {
                        v.toggle_picker(false, window, cx);
                        v.open_row_menu("c1".into(), None, None, false, window, cx);
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(120))
                    .await;
                let _ = a_win.update(cx, |_, window, cx| {
                    a_view.update(cx, |v: &mut AskView, cx| {
                        if let Some(opener) = v.row_more_bounds("c1") {
                            v.open_row_menu("c1".into(), Some(opener), None, false, window, cx);
                        }
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(300))
                    .await;
                record(a_hwnd, "07q_ask_row_menu_pinned_dark");

                // 07r: Inline editor open on an earlier message with replacement helper line
                let _ = a_win.update(cx, |_, window, cx| {
                    a_view.update(cx, |v: &mut AskView, cx| {
                        v.turns = multi_turn_for_edit();
                        v.turn_notes.clear();
                        v.edit_message(0, window, cx);
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(400))
                    .await;
                record(a_hwnd, "07r_ask_edit_inline_dark");
                let _ = a_win.update(cx, |_, window, cx| {
                    a_view.update(cx, |v: &mut AskView, cx| {
                        v.conversations = health_rows("c1");
                        v.shown_chat = Some("c1".into());
                        v.turns = sample_turns();
                        v.turn_notes.clear();
                        v.will_close(window, cx);
                        cx.notify();
                    });
                });

                let named = two_keys(true, false);
                let both = [
                    ("c1", "google", "gemini-3.8-flash"),
                    ("c2", SECOND_KEY_ID, "gemini-3.8-pro"),
                    ("c3", SECOND_KEY_ID, "gemini-3.8-flash"),
                    ("c4", "google", "gemini-3.8-flash-lite"),
                ];
                let _ = a_win.update(cx, |_, _, cx| {
                    a_view.update(cx, |v: &mut AskView, cx| {
                        v.ready = named.ready();
                        v.conversations = named.rows("c1", &both);
                        v.turns = plain_turns();
                        cx.notify();
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(400))
                    .await;
                record(a_hwnd, "07p_ask_two_keys_rail_dark");

                *ask_task.choices.lock().unwrap_or_else(|p| p.into_inner()) = named.choices();
                let _ = a_win.update(cx, |_, window, cx| {
                    a_view.update(cx, |v: &mut AskView, cx| v.toggle_picker(false, window, cx));
                });
                cx.background_executor()
                    .timer(Duration::from_millis(450))
                    .await;
                record(a_hwnd, "07q_ask_two_keys_picker_dark");

                let refused = two_keys(true, true);
                let _ = a_win.update(cx, |_, window, cx| {
                    a_view.update(cx, |v: &mut AskView, cx| {
                        v.toggle_picker(false, window, cx);
                        v.conversations = refused.rows("c1", &both);
                        cx.notify();
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(400))
                    .await;
                record(a_hwnd, "07r_ask_two_keys_fix_dark");

                let pasted = two_keys(false, false);
                *ask_task
                    .key_check_held
                    .lock()
                    .unwrap_or_else(|p| p.into_inner()) = None;
                *ask_task.key_check.lock().unwrap_or_else(|p| p.into_inner()) = pasted.pasted_check();
                let second = format!("AIza{}B2c3", "y".repeat(31));
                let _ = a_win.update(cx, |_, window, cx| {
                    a_view.update(cx, |v: &mut AskView, cx| {
                        v.conversations = pasted.rows(
                            "c1",
                            &[
                                ("c1", "google", "gemini-3.8-flash"),
                                ("c2", "google", "gemini-3.8-pro"),
                                ("c4", "google", "gemini-3.8-flash-lite"),
                            ],
                        );
                        v.compose(&second, window, cx);
                        v.send(window, cx);
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(300))
                    .await;
                let _ = a_win.update(cx, |_, window, cx| {
                    a_view.update(cx, |v: &mut AskView, cx| v.press_banner(0, window, cx));
                });
                cx.background_executor()
                    .timer(Duration::from_millis(450))
                    .await;
                record(a_hwnd, "07s_ask_pasted_second_key_dark");

                let unnamed = two_keys(false, false);
                let mut roomy = None;
                let _ = a_win.update(cx, |_, window, cx| {
                    roomy = Some(window.viewport_size());
                    a_view.update(cx, |v: &mut AskView, cx| {
                        v.press_banner(1, window, cx);
                        v.conversations = unnamed.rows(
                            "c1",
                            &[
                                ("c1", "google", LONG_MODEL_ID),
                                ("c2", SECOND_KEY_ID, LONG_MODEL_ID),
                                ("c4", "google", "gemini-3.8-flash"),
                            ],
                        );
                        cx.notify();
                    });
                    window.resize(gpui_kit::size(
                        gpui_kit::px(crate::ui::ask::ASK_LEAST.0 as f32),
                        gpui_kit::px(crate::ui::ask::ASK_LEAST.1 as f32),
                    ));
                });
                cx.background_executor()
                    .timer(Duration::from_millis(600))
                    .await;
                record(a_hwnd, "07t_ask_long_model_narrow_dark");
                let _ = a_win.update(cx, |_, window, cx| {
                    if let Some(roomy) = roomy {
                        window.resize(roomy);
                    }
                    a_view.update(cx, |v: &mut AskView, cx| {
                        v.ready = shot_ready();
                        v.conversations = health_rows("c1");
                        cx.notify();
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(400))
                    .await;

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

                let _ = a_win.update(cx, |_, _, cx| {
                    a_view.update(cx, |v: &mut AskView, cx| {
                        v.asking = None;
                        v.conversations = health_rows("c3");
                        cx.notify();
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(400))
                    .await;
                record(a_hwnd, "07l_ask_banner_light");

                // 07s: Effort band (Low..Max, free plan) in Frost Light
                *ask_task.choices.lock().unwrap_or_else(|p| p.into_inner()) = shot_effort_choices();
                let _ = a_win.update(cx, |_, window, cx| {
                    a_view.update(cx, |v: &mut AskView, cx| {
                        let mut ready = shot_ready();
                        ready.effort = words::effort_word(Effort::High);
                        v.ready = ready;
                        v.conversations = pinned_effort_rows("c1");
                        v.shown_chat = Some("c1".into());
                        v.turns = silent_thought_turns();
                        v.toggle_picker(false, window, cx);
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(450))
                    .await;
                record(a_hwnd, "07s_ask_picker_effort_light");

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

/// The fake brain's default for new chats, as the shots start with it.
fn shot_ready() -> Ready {
    Ready {
        ready: true,
        id: "openai".into(),
        name: "OpenAI".into(),
        model: "gpt-5.2".into(),
        kind: "key".into(),
        ..Ready::default()
    }
}

/// How a conversation on `model` stands with `health`, in the words and fixes the core gives
/// it; `default` words it for new chats.
fn shot_standing(health: Health, model: &str, default: bool) -> Standing {
    let flash = "Gemini 3.8 Flash";
    let note = words::access_note(&Access::FreeOrPaid, Some(0.005));
    let fixes = match health {
        Health::Works => Vec::new(),
        Health::NoKey => vec![
            Fix {
                label: words::get_a_gemini_key(),
                action: FixAction::OpenUrl {
                    url: Service::Google.key_page().unwrap_or_default().to_string(),
                },
            },
            Fix {
                label: words::add_a_key(),
                action: FixAction::OpenSettings {
                    section: SETTINGS_KEYS.to_string(),
                },
            },
        ],
        Health::KeyRemoved => vec![
            Fix {
                label: words::continue_with(flash, note.as_deref()),
                action: FixAction::Switch {
                    provider: "google".into(),
                    model: "gemini-3.8-flash".into(),
                },
            },
            Fix {
                label: words::add_a_key(),
                action: FixAction::OpenSettings {
                    section: SETTINGS_KEYS.to_string(),
                },
            },
        ],
        _ => vec![
            if default {
                Fix {
                    label: words::use_for_new_chats(flash, note.as_deref()),
                    action: FixAction::SetDefault {
                        provider: "google".into(),
                        model: "gemini-3.8-flash".into(),
                    },
                }
            } else {
                Fix {
                    label: words::continue_with(flash, note.as_deref()),
                    action: FixAction::Switch {
                        provider: "google".into(),
                        model: "gemini-3.8-flash".into(),
                    },
                }
            },
            Fix {
                label: words::choose_another_model(),
                action: FixAction::OpenPicker,
            },
        ],
    };
    Standing {
        health,
        word: words::health_word(health, model),
        sentence: words::health_sentence(health, Service::Google, model, "4 PM", default),
        fixes,
        blocks_send: matches!(health, Health::NoKey | Health::KeyRemoved),
        learned_at: None,
    }
}

/// The rail's four conversations, one working and three not, `open` the one open.
fn health_rows(open: &str) -> Vec<Summary> {
    [
        ("c1", "Zero-copy PNG decoding in GPUI", 180, "google", "Google Gemini", "Gemini 3.8 Flash", Health::Works),
        ("c2", "Explain Windows DWM extended bounds", 5_400, "google", "Google Gemini", "Gemini 2.5 Pro", Health::Retired),
        ("c3", "SQLite FTS5 prefix query tuning", 100_000, "openai", "OpenAI", "GPT-5.2", Health::KeyRemoved),
        ("c4", "Draft release notes for FlashRail", 420_000, "google", "Google Gemini", "Gemini 3.8 Flash", Health::DailyLimit),
    ]
    .into_iter()
    .map(|(id, title, age, provider, service, model, health)| Summary {
        id: id.into(),
        title: title.into(),
        replies: 2,
        age,
        open: id == open,
        who: Some(Who {
            provider_id: provider.into(),
            provider_name: service.into(),
            model: model.to_lowercase().replace(' ', "-"),
            model_name: model.into(),
            line: model.into(),
            standing: shot_standing(health, model, false),
            follows_default: false,
            plan: PlanChoice::Unknown,
            place: String::new(),
            local: false,
            effort: String::new(),
            band: None,
            key: String::new(),
        }),
        pinned: false,
    })
    .collect()
}

fn shot_offer(id: &str, name: &str, label: String, cost: Option<f64>, pickable: bool) -> ModelOffer {
    ModelOffer {
        id: id.into(),
        name: name.into(),
        label,
        detail: cost.map(words::question).unwrap_or_default(),
        tone: if pickable { Tone::Neutral } else { Tone::Unavailable },
        access: Access::FreeOrPaid,
        chat: true,
        key_working: true,
        group: Group::Main,
        pickable,
        default: false,
        rate: None,
    }
}

/// The offers the core builds for a key of `service` from `listed`, its default `model`, as the
/// picker lists them (nothing that cannot chat).
fn built_offers(id: &str, service: Service, model: &str, listed: &[(&str, &str)]) -> Vec<ModelOffer> {
    let mut provider = flashrail_core::ai::provider::KNOWN
        .iter()
        .find(|known| known.id == id)
        .map(|known| known.provider())
        .unwrap_or_default();
    provider.api_key = "x".repeat(39);
    provider.model = model.to_string();
    let listing = Listing {
        models: listed
            .iter()
            .map(|(id, name)| ListedModel {
                id: (*id).to_string(),
                name: (*name).to_string(),
                chat: match service {
                    Service::Google => plans::google_chats(id),
                    Service::OpenAi => plans::openai_chats(id),
                    _ => true,
                },
                ..ListedModel::default()
            })
            .collect(),
        ..Listing::default()
    };
    let facts = KeyFacts {
        verdict: Some(Verdict::Accepted),
        listing: Some(listing.clone()),
        ..KeyFacts::default()
    };
    offers::build(&OfferInputs {
        service,
        provider: &provider,
        listing: &listing,
        facts: Some(&facts),
        usage: None,
        today: flashrail_core::dates::today(),
    })
    .into_iter()
    .filter(|offer| offer.group != Group::NotForChat)
    .collect()
}

/// What the picker offers two keys; `many` lists enough Google versions to bring the search.
fn shot_choices(many: bool) -> Choices {
    let mut listed = vec![
        ("gemini-3.8-flash", "Gemini 3.8 Flash"),
        ("gemini-3.8-pro", "Gemini 3.8 Pro"),
        ("gemini-3.8-flash-lite", "Gemini 3.8 Flash-Lite"),
        ("gemini-2.5-pro", "Gemini 2.5 Pro"),
    ];
    if many {
        listed.extend([
            ("gemini-3-flash-preview", "Gemini 3 Flash Preview"),
            ("gemini-3.6-flash", "Gemini 3.6 Flash"),
            ("gemini-3.5-flash-lite", "Gemini 3.5 Flash-Lite"),
            ("gemini-4-hydrogen", "Gemini 4 Hydrogen"),
            ("gemini-4-carbon", "Gemini 4 Carbon"),
            ("gemini-4-neon", "Gemini 4 Neon"),
            ("gemma-4", "Gemma 4"),
        ]);
    }
    let google = built_offers("google", Service::Google, "gemini-3.8-flash", &listed);
    let openai: Vec<ModelOffer> = built_offers(
        "openai",
        Service::OpenAi,
        "gpt-6-luna",
        &[("gpt-6-luna", "GPT-6 Luna"), ("gpt-5.4-mini", "GPT-5.4 mini")],
    )
    .into_iter()
    .map(|offer| ModelOffer { default: false, ..offer })
    .collect();
    let recent = google
        .iter()
        .find(|offer| offer.default)
        .cloned()
        .map(|offer| Choice {
            provider_id: "google".into(),
            offer,
            key: String::new(),
        });
    Choices {
        recent: recent.into_iter().collect(),
        groups: vec![
            ChoiceGroup {
                provider_id: "google".into(),
                name: Service::Google.name().into(),
                tail: "x7Qa".into(),
                status: "Works".into(),
                offers: google,
                label: String::new(),
                key: String::new(),
            },
            ChoiceGroup {
                provider_id: "openai".into(),
                name: Service::OpenAi.name().into(),
                tail: "m2Fd".into(),
                status: "Works".into(),
                offers: openai,
                label: String::new(),
                key: String::new(),
            },
        ],
        footer: words::footer_this_chat(),
        empty: None,
        effort: None,
    }
}

/// A picker with nothing a key can use now.
fn shot_empty_choices() -> Choices {
    Choices {
        recent: Vec::new(),
        groups: vec![ChoiceGroup {
            provider_id: "openai".into(),
            name: Service::OpenAi.name().into(),
            tail: "m2Fd".into(),
            status: "Out of credit".into(),
            offers: vec![
                shot_offer("gpt-5.2", "GPT-5.2", words::key_not_working(), None, false),
                shot_offer("gpt-5.2-mini", "GPT-5.2 mini", words::key_not_working(), None, false),
            ],
            label: String::new(),
            key: String::new(),
        }],
        footer: words::footer_this_chat(),
        empty: Some(words::nothing_pickable()),
        effort: None,
    }
}

/// Picker with a five-level Low..Max Effort band on Google's free plan (D-B7 fit proof).
fn shot_effort_choices() -> Choices {
    let mut choices = shot_choices(false);
    let levels = [
        Effort::Low,
        Effort::Medium,
        Effort::High,
        Effort::ExtraHigh,
        Effort::Max,
    ];
    choices.effort = Some(EffortBand {
        levels: levels
            .iter()
            .map(|level| EffortLevel {
                effort: *level,
                word: words::effort_word(*level),
                meaning: if *level == Effort::Medium {
                    format!("{}{}", words::usual_prefix(), words::effort_meaning(*level))
                } else {
                    words::effort_meaning(*level)
                },
            })
            .collect(),
        shown: Some(Effort::High),
        usual: Some(Effort::Medium),
        cost: words::effort_cost(
            Access::Free {
                per_day: None,
                scope: flashrail_core::ai::catalog::FreeScope::Model,
            },
            Plan::Free {
                since: 1_788_201_736,
                source: flashrail_core::ai::catalog::PlanSource::Said,
            },
            false,
        )
        .to_string(),
        none_chosen: words::effort_none_chosen(Service::Google.short()),
    });
    choices
}

/// Rail rows with one pinned conversation carrying High effort.
fn pinned_effort_rows(open: &str) -> Vec<Summary> {
    let mut rows = health_rows(open);
    if let Some(first) = rows.first_mut() {
        first.pinned = true;
        if let Some(who) = first.who.as_mut() {
            who.effort = words::effort_word(Effort::High);
        }
    }
    rows
}

/// Transcript with a closed silent-thought line before the answer text.
fn silent_thought_turns() -> Vec<Turn> {
    vec![
        Turn {
            role: "user".into(),
            text: "How should we size the model picker's effort band so nothing jumps?".into(),
            attachments: Vec::new(),
            parts: Vec::new(),
        },
        Turn {
            role: "assistant".into(),
            text: "Keep the band fixed between the scrolling list and the footer, reserve two lines for the meaning, and one for the cost.".into(),
            attachments: Vec::new(),
            parts: vec![
                Part::Thinking {
                    text: String::new(),
                    ms: Some(2_400),
                },
                Part::Text {
                    text: "Keep the band fixed between the scrolling list and the footer, reserve two lines for the meaning, and one for the cost.".into(),
                },
            ],
        },
    ]
}

/// Two-exchange transcript so editing the first question shows the replacement warning line.
fn multi_turn_for_edit() -> Vec<Turn> {
    let mut turns = plain_turns();
    turns.push(Turn {
        role: "user".into(),
        text: "Does that work on a high-DPI second monitor too?".into(),
        attachments: Vec::new(),
        parts: Vec::new(),
    });
    turns.push(Turn {
        role: "assistant".into(),
        text: "Yes, DWM returns physical pixels for whichever monitor holds the window.".into(),
        attachments: Vec::new(),
        parts: Vec::new(),
    });
    turns
}

const SECOND_KEY_ID: &str = "google-1797400000";
const LONG_MODEL_ID: &str = "gemini-3.8-flash-thinking-preview-12-2026";

/// Two Google keys and the facts the core holds for them: the first unnamed, the second named
/// Work when `named`; `refused` has Google refuse the first.
struct TwoKeys {
    providers: Vec<Provider>,
    facts: BTreeMap<String, KeyFacts>,
}

fn google_key_of(id: &str, name: &str, key: String) -> Provider {
    let mut provider = flashrail_core::ai::provider::KNOWN
        .iter()
        .find(|known| known.id == "google")
        .map(|known| known.provider())
        .unwrap_or_default();
    provider.id = id.to_string();
    if !name.is_empty() {
        provider.name = name.to_string();
    }
    provider.api_key = key;
    provider.model = "gemini-3.8-flash".into();
    provider
}

fn two_keys(named: bool, refused: bool) -> TwoKeys {
    let listing = Listing {
        models: [
            ("gemini-3.8-flash", "Gemini 3.8 Flash"),
            ("gemini-3.8-pro", "Gemini 3.8 Pro"),
            ("gemini-3.8-flash-lite", "Gemini 3.8 Flash-Lite"),
            (LONG_MODEL_ID, "Gemini 3.8 Flash Thinking Preview 12-2026"),
        ]
        .into_iter()
        .map(|(id, name)| ListedModel {
            id: id.to_string(),
            name: name.to_string(),
            chat: plans::google_chats(id),
            ..ListedModel::default()
        })
        .collect(),
        ..Listing::default()
    };
    let providers = vec![
        google_key_of("google", "", format!("AIza{}x7Qa", "x".repeat(31))),
        google_key_of(
            SECOND_KEY_ID,
            if named { "Work" } else { "" },
            format!("AIza{}B2c3", "y".repeat(31)),
        ),
    ];
    let facts = providers
        .iter()
        .map(|provider| {
            let verdict = if refused && provider.id == "google" {
                Verdict::NotAccepted
            } else {
                Verdict::Accepted
            };
            (
                provider.id.clone(),
                KeyFacts {
                    verdict: Some(verdict),
                    listing: Some(listing.clone()),
                    ..KeyFacts::default()
                },
            )
        })
        .collect();
    TwoKeys { providers, facts }
}

impl TwoKeys {
    fn who(&self, provider: &str, model: &str) -> Option<Who> {
        let answerer = Answerer {
            provider: provider.to_string(),
            model: model.to_string(),
            effort: None,
        };
        health::who(&HealthInputs {
            answerer: Some(&answerer),
            default: self.providers.first(),
            providers: &self.providers,
            facts: &self.facts,
            today: flashrail_core::dates::today(),
            now: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |since| since.as_secs() as i64),
            scoped_to_default: false,
            offers: None,
        })
    }

    /// The rail's conversations, each `(id, key, model)`, `open` the one open.
    fn rows(&self, open: &str, on: &[(&str, &str, &str)]) -> Vec<Summary> {
        let titles = [
            ("c1", "Zero-copy PNG decoding in GPUI", 180),
            ("c2", "Explain Windows DWM extended bounds", 5_400),
            ("c3", "SQLite FTS5 prefix query tuning", 100_000),
            ("c4", "Draft release notes for FlashRail", 420_000),
        ];
        on.iter()
            .filter_map(|(id, provider, model)| {
                let (_, title, age) = titles.iter().find(|(at, _, _)| at == id)?;
                Some(Summary {
                    id: (*id).to_string(),
                    title: (*title).to_string(),
                    replies: 2,
                    age: *age,
                    open: *id == open,
                    who: self.who(provider, model),
                    pinned: false,
                })
            })
            .collect()
    }

    fn ready(&self) -> Ready {
        Ready {
            ready: true,
            id: "google".into(),
            name: Service::Google.name().into(),
            model: "Gemini 3.8 Flash".into(),
            kind: "key".into(),
            key: naming::key_names(&self.providers)
                .remove("google")
                .map(|name| name.key)
                .unwrap_or_default(),
            ..Ready::default()
        }
    }

    fn offers_of(&self, provider: &Provider) -> Vec<ModelOffer> {
        let facts = self.facts.get(&provider.id);
        let Some(listing) = facts.and_then(|facts| facts.listing.clone()) else {
            return Vec::new();
        };
        offers::build(&OfferInputs {
            service: Service::Google,
            provider,
            listing: &listing,
            facts,
            usage: None,
            today: flashrail_core::dates::today(),
        })
        .into_iter()
        .filter(|offer| offer.group != Group::NotForChat)
        .map(|mut offer| {
            offer.default &= provider.id == "google";
            offer
        })
        .collect()
    }

    /// What the picker offers the two keys, the way the core's choices group them.
    fn choices(&self) -> Choices {
        let mut names = naming::key_names(&self.providers);
        let groups: Vec<ChoiceGroup> = self
            .providers
            .iter()
            .map(|provider| {
                let name = names.remove(&provider.id).unwrap_or_else(|| {
                    naming::key_name(provider, &self.providers)
                });
                ChoiceGroup {
                    provider_id: provider.id.clone(),
                    name: name.title,
                    tail: recognize::tail(&provider.api_key),
                    status: "Works".into(),
                    offers: self.offers_of(provider),
                    label: name.label,
                    key: name.key,
                }
            })
            .collect();
        let recent = [("google", "gemini-3.8-flash"), (SECOND_KEY_ID, "gemini-3.8-pro")]
            .into_iter()
            .filter_map(|(provider, model)| {
                let group = groups.iter().find(|group| group.provider_id == provider)?;
                let offer = group.offers.iter().find(|offer| offer.id == model)?;
                Some(Choice {
                    provider_id: provider.to_string(),
                    offer: offer.clone(),
                    key: group.key.clone(),
                })
            })
            .collect();
        let effort = self.providers.first().and_then(|provider| {
            let facts = self.facts.get(&provider.id);
            let offers = self.offers_of(provider);
            let access = offers
                .iter()
                .find(|offer| offer.id == "gemini-3.8-flash")
                .map(|offer| &offer.access);
            flashrail_core::ai::catalog::effort::band_for(
                provider,
                "gemini-3.8-flash",
                provider.effort,
                facts,
                access,
            )
        });
        Choices {
            recent,
            groups,
            footer: words::footer_this_chat(),
            empty: None,
            effort,
        }
    }

    /// A key pasted beside the first, as the core answers its check.
    fn pasted_check(&self) -> KeyCheck {
        let names = naming::key_names(&self.providers);
        let first = names.get("google").cloned();
        let second = self.providers.iter().find(|provider| provider.id == SECOND_KEY_ID);
        let offers = second.map(|provider| self.offers_of(provider)).unwrap_or_default();
        let suggested = offers::suggest(&offers, Service::Google).cloned();
        KeyCheck {
            service: Some(Service::Google),
            verdict: Verdict::Accepted,
            words: words::beside(
                Service::Google,
                &first.as_ref().map(|name| name.mention.clone()).unwrap_or_default(),
            ),
            saved: true,
            provider_id: Some(SECOND_KEY_ID.into()),
            tail: second.map(|provider| recognize::tail(&provider.api_key)).unwrap_or_default(),
            buttons: vec![
                KeyButton::UseForNewChats {
                    provider_id: SECOND_KEY_ID.into(),
                    model: suggested.as_ref().map(|offer| offer.id.clone()).unwrap_or_default(),
                    name: words::this_key(),
                    model_name: suggested.map(|offer| offer.name).unwrap_or_default(),
                },
                KeyButton::NameKey {
                    provider_id: SECOND_KEY_ID.into(),
                },
                KeyButton::ReplaceInstead {
                    provider_id: SECOND_KEY_ID.into(),
                    old_id: "google".into(),
                    old: first.map(|name| name.key).unwrap_or_default(),
                },
            ],
            offers,
        }
    }
}

/// A short exchange in ordinary sentences, for a conversation shown under its banner.
fn plain_turns() -> Vec<Turn> {
    vec![
        Turn {
            role: "user".into(),
            text: "Why does a maximized window report bounds past the screen edge?".into(),
            attachments: Vec::new(),
            parts: Vec::new(),
        },
        Turn {
            role: "assistant".into(),
            text: "Windows keeps an invisible resize border around the frame, and GetWindowRect counts it. Ask DWM for the extended frame bounds instead and you get the edges you see.".into(),
            attachments: Vec::new(),
            parts: Vec::new(),
        },
    ]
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
