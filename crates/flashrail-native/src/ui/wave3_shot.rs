//! Dev/review visual screenshot capture mode for Wave 3 native Capture, Markup,
//! Pin, and Recording HUD views (`--wave3-shot [out_dir]`).
//!
//! Launches real GPU-rendered GPUI windows seeded with rich synthetic desktop
//! imagery and realistic annotations (zero writes to user data) and writes 8
//! real Windows PNG captures across Spectral Monochrome Dark and Frost Light:
//!
//! 1. `01_capture_overlay_dark`   Capture overlay with 8-handle selection, dim badge & action dock (Dark)
//! 2. `02_capture_eyedropper_light` Capture overlay in Eyedropper mode with hover window highlight & loupe (Light)
//! 3. `03_markup_editor_dark`     13-tool Markup studio with arrows, rect, steps, pixelate, blur, spotlight, text (Dark)
//! 4. `04_markup_editor_light`    13-tool Markup studio with Shadow output frame & Frost Light chrome (Light)
//! 5. `05_markup_crop_dark`       Markup studio with Crop draft overlay + Magnify lens callout (Dark)
//! 6. `06_pin_window_dark`        Frameless always-on-top Pin window with hover glass Edit/Copy/Save pill (Dark)
//! 7. `07_record_countdown_dark`  Screen recording 3-2-1 countdown overlay with MP4/NVENC badge (Dark)
//! 8. `08_record_hud_light`       Floating REC HUD pill with live timer, Pause/Stop/Audio controls (Light)

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use flashrail_core::commands::system::Region;
use flashrail_core::display_map::DesktopGeometry;
use flashrail_core::markup::{
    Annotation, MarkLook, MarkStyle, OutputFrame, Point2, Rect, Rgba, StepLook, StepShape, Stroke,
    Tool,
};
use flashrail_core::preferences::{AfterCapture, Appearance, Screenshot, Theme};
use flashrail_core::presenter::Look;
use flashrail_core::record::{EncoderKind, RecordConfig, RecordFormat, RecordPhase, RecordSnapshot};
use gpui_kit::{App, AsyncApp};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;

use crate::ui::capture::markup::open_markup_window;
use crate::ui::capture::backdrop;
use crate::ui::capture::editor::event::{EdButton, EdEvent};
use crate::ui::capture::editor::host::HostFacts;
use crate::ui::capture::editor::Overlay;
use crate::ui::capture::pin::open_pin_window;
use crate::ui::capture::raster::{render_scene_png, synthetic_desktop_scene};
use crate::ui::capture::record_hud::{
    open_record_window, RECORD_COUNTDOWN_SIZE, RECORD_HUD_SIZE,
};
use crate::ui::drain::{
    apply_rounded_corners_between_updates, open_capture_window, place_window_between_updates,
    show_capture_between_updates, show_window_between_updates,
};
use crate::ui::guard::polled;
use crate::ui::theme;

pub fn run(args: &[OsString]) -> Result<(), String> {
    let out_dir = args
        .first()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("wave3-shots"));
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

        let failures_task = failures_run.clone();
        let out_dir_task = out_dir.clone();

        cx.spawn(async move |cx: &mut AsyncApp| {
            polled("wave3-shot runner", async move {
                let record_err = |label: &str, res: Result<(), String>| {
                    if let Err(e) = res {
                        failures_task
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .push(format!("{label}: {e}"));
                    }
                };

                let dark_desktop = synthetic_desktop_scene(960, 600, false);
                let dark_png =
                    render_scene_png(&dark_desktop, &[], None, OutputFrame::None).unwrap_or_default();
                let light_desktop = synthetic_desktop_scene(960, 600, true);
                let light_png =
                    render_scene_png(&light_desktop, &[], None, OutputFrame::None).unwrap_or_default();

                // ------------------------------------------------ 1 & 2: Capture Overlay
                {
                    let windows = vec![flashrail_core::windows_list::OnScreenWindow {
                        rect: (76, 60, 556, 444),
                        title: "FlashRail Workspace".to_string(),
                        pid: 1,
                        app: "Code.exe".to_string(),
                        hwnd: 1,
                    }];
                    let area = (0, 0, 960, 600);
                    let mut settings = Screenshot::default();
                    settings.after = AfterCapture::Edit;
                    let dark_shot = decoded(&dark_png);
                    let light_shot = decoded(&light_png);

                    backdrop::look::apply(backdrop::look::Look::EDITOR);
                    let opened = cx.update(|cx| {
                        open_capture_window(
                            area,
                            HostFacts::headless((0, 0), (960, 600)),
                            None,
                            None,
                            |facts, _| {
                                let mut overlay = Overlay::new(
                                    facts,
                                    None,
                                    DesktopGeometry::bitmap(960, 600),
                                    dark_shot,
                                    None,
                                    settings.clone(),
                                );
                                overlay.set_windows(windows.clone());
                                overlay
                            },
                            cx,
                        )
                    });
                    if let Ok(cap) = opened {
                        show_capture_between_updates(cap.hwnd, area);
                        let _ = cap.window.update(cx, |_, window, cx| {
                            cap.view.update(cx, |v, cx| {
                                for event in [
                                    EdEvent::CursorMoved(110, 96),
                                    EdEvent::Mouse {
                                        button: EdButton::Left,
                                        pressed: true,
                                    },
                                    EdEvent::CursorMoved(620, 436),
                                    EdEvent::Mouse {
                                        button: EdButton::Left,
                                        pressed: false,
                                    },
                                ] {
                                    v.send(event, cx);
                                }
                            });
                            window.refresh();
                        });
                        settle(cx, 320).await;
                        record_err(
                            "01_capture_overlay_dark",
                            capture_hwnd(cap.hwnd, &out_dir_task.join("01_capture_overlay_dark.png")),
                        );

                        // Close the dark capture, open the second look as the eyedropper
                        let _ = cap.window.update(cx, |_, window, cx| {
                            cap.view.update(cx, |v, cx| v.close(window, cx));
                            window.remove_window();
                        });
                    } else if let Err(e) = opened {
                        record_err("01_capture_overlay_dark", Err(e));
                    }

                    backdrop::look::apply(backdrop::look::Look {
                        scheme: backdrop::look::Scheme::Mono,
                        background: backdrop::look::Background::Black,
                    });
                    let opened_light = cx.update(|cx| {
                        open_capture_window(
                            area,
                            HostFacts::headless((0, 0), (960, 600)),
                            None,
                            None,
                            |facts, _| {
                                let mut overlay = Overlay::new_for_color_pick(
                                    facts,
                                    None,
                                    DesktopGeometry::bitmap(960, 600),
                                    light_shot,
                                    Screenshot::default(),
                                );
                                overlay.set_windows(windows.clone());
                                overlay
                            },
                            cx,
                        )
                    });
                    if let Ok(cap) = opened_light {
                        show_capture_between_updates(cap.hwnd, area);
                        let _ = cap.window.update(cx, |_, window, cx| {
                            cap.view.update(cx, |v, cx| {
                                v.send(EdEvent::CursorMoved(320, 260), cx);
                            });
                            window.refresh();
                        });
                        settle(cx, 320).await;
                        record_err(
                            "02_capture_eyedropper_light",
                            capture_hwnd(
                                cap.hwnd,
                                &out_dir_task.join("02_capture_eyedropper_light.png"),
                            ),
                        );
                        let _ = cap.window.update(cx, |_, window, cx| {
                            cap.view.update(cx, |v, cx| v.close(window, cx));
                            window.remove_window();
                        });
                    } else if let Err(e) = opened_light {
                        record_err("02_capture_eyedropper_light", Err(e));
                    }
                    backdrop::look::apply(backdrop::look::Look::EDITOR);
                }

                // ------------------------------------------------ 3, 4, 5: Markup Studio
                let demo_marks = sample_annotations();
                {
                    let opened = cx.update(|cx| {
                        open_markup_window(
                            None,
                            dark_look,
                            loaded,
                            Screenshot::default(),
                            dark_png.clone(),
                            None,
                            None,
                            cx,
                        )
                    });
                    if let Ok(mk) = opened {
                        place_window_between_updates(mk.hwnd, 1080, 740);
                        show_window_between_updates(mk.hwnd);
                        let _ = mk.window.update(cx, |_, window, cx| {
                            mk.view.update(cx, |v, cx| {
                                v.seed_scene(
                                    demo_marks.clone(),
                                    Tool::Arrow,
                                    OutputFrame::None,
                                    None,
                                    cx,
                                );
                            });
                            window.refresh();
                        });
                        settle(cx, 340).await;
                        record_err(
                            "03_markup_editor_dark",
                            capture_hwnd(mk.hwnd, &out_dir_task.join("03_markup_editor_dark.png")),
                        );

                        // 05: Crop + Magnify lens callout in Spectral Dark
                        let mut crop_marks = demo_marks.clone();
                        let mut mag = Annotation::magnify(
                            Stroke {
                                color: Rgba::from_rgb_hex(0x0A84FF),
                                thickness: 4.0,
                            },
                            Point2::new(760.0, 290.0),
                            2,
                        );
                        mag.extend(Point2::new(840.0, 290.0));
                        crop_marks.push(mag);
                        let _ = mk.window.update(cx, |_, window, cx| {
                            mk.view.update(cx, |v, cx| {
                                v.seed_scene(
                                    crop_marks,
                                    Tool::Crop,
                                    OutputFrame::Border,
                                    Some((70, 56, 580, 448)),
                                    cx,
                                );
                            });
                            window.refresh();
                        });
                        settle(cx, 340).await;
                        record_err(
                            "05_markup_crop_dark",
                            capture_hwnd(mk.hwnd, &out_dir_task.join("05_markup_crop_dark.png")),
                        );

                        // 04: Frost Light with Shadow output frame
                        let _ = mk.window.update(cx, |_, window, cx| {
                            mk.view.update(cx, |v, cx| {
                                v.set_look(light_look, cx);
                                let _ = v.load_image(light_png.clone(), None, cx);
                                v.seed_scene(
                                    demo_marks.clone(),
                                    Tool::Step,
                                    OutputFrame::Shadow,
                                    None,
                                    cx,
                                );
                            });
                            window.refresh();
                        });
                        settle(cx, 340).await;
                        record_err(
                            "04_markup_editor_light",
                            capture_hwnd(mk.hwnd, &out_dir_task.join("04_markup_editor_light.png")),
                        );

                        let _ = mk.window.update(cx, |_, window, cx| {
                            mk.view.update(cx, |v, cx| v.will_close(window, cx));
                            window.remove_window();
                        });
                    } else if let Err(e) = opened {
                        record_err("03_markup_editor_dark", Err(e));
                    }
                }

                // ------------------------------------------------ 6: Pin Window (Dark)
                {
                    let pinned_png = render_scene_png(
                        &dark_desktop,
                        &demo_marks[..4],
                        Some((70, 56, 570, 444)),
                        OutputFrame::None,
                    )
                    .unwrap_or_else(|_| dark_png.clone());

                    let opened = cx.update(|cx| {
                        open_pin_window(
                            None,
                            dark_look,
                            loaded,
                            pinned_png,
                            570,
                            444,
                            1.0,
                            (570.0, 444.0),
                            true,
                            None,
                            None,
                            None,
                            cx,
                        )
                    });
                    if let Ok(pin) = opened {
                        place_window_between_updates(pin.hwnd, 570, 444);
                        show_window_between_updates(pin.hwnd);
                        let _ = pin.window.update(cx, |_, window, cx| {
                            pin.view.update(cx, |v, cx| v.set_show_controls(true, cx));
                            window.refresh();
                        });
                        settle(cx, 320).await;
                        record_err(
                            "06_pin_window_dark",
                            capture_hwnd(pin.hwnd, &out_dir_task.join("06_pin_window_dark.png")),
                        );
                        let _ = pin.window.update(cx, |_, window, cx| {
                            pin.view.update(cx, |v, cx| v.will_close(window, cx));
                            window.remove_window();
                        });
                    } else if let Err(e) = opened {
                        record_err("06_pin_window_dark", Err(e));
                    }
                }

                // ------------------------------------------------ 7: Record Countdown (Dark)
                {
                    let opened = cx.update(|cx| {
                        open_record_window(
                            None,
                            dark_look,
                            loaded,
                            false,
                            RECORD_COUNTDOWN_SIZE,
                            None,
                            None,
                            cx,
                        )
                    });
                    if let Ok(rec) = opened {
                        place_window_between_updates(
                            rec.hwnd,
                            RECORD_COUNTDOWN_SIZE.0 as i32,
                            RECORD_COUNTDOWN_SIZE.1 as i32,
                        );
                        apply_rounded_corners_between_updates(rec.hwnd);
                        show_window_between_updates(rec.hwnd);
                        let snap = RecordSnapshot {
                            phase: RecordPhase::Countdown { remaining: 3 },
                            config: RecordConfig {
                                region: Some(Region {
                                    left: 120,
                                    top: 80,
                                    width: 1280,
                                    height: 720,
                                }),
                                format: RecordFormat::Mp4,
                                encoder: EncoderKind::H264Nvenc,
                                ..RecordConfig::default()
                            },
                            encoder_badge: EncoderKind::H264Nvenc.badge(),
                            ffmpeg_found: true,
                            ..RecordSnapshot::default()
                        };
                        let _ = rec.window.update(cx, |_, window, cx| {
                            rec.view.update(cx, |v, cx| v.seed_snapshot(snap, cx));
                            window.refresh();
                        });
                        settle(cx, 320).await;
                        record_err(
                            "07_record_countdown_dark",
                            capture_hwnd(
                                rec.hwnd,
                                &out_dir_task.join("07_record_countdown_dark.png"),
                            ),
                        );
                        let _ = rec.window.update(cx, |_, window, cx| {
                            rec.view.update(cx, |v, _| v.will_close());
                            window.remove_window();
                        });
                    } else if let Err(e) = opened {
                        record_err("07_record_countdown_dark", Err(e));
                    }
                }

                // ------------------------------------------------ 8: Record HUD Pill (Light)
                {
                    let opened = cx.update(|cx| {
                        open_record_window(
                            None,
                            light_look,
                            loaded,
                            false,
                            RECORD_HUD_SIZE,
                            None,
                            None,
                            cx,
                        )
                    });
                    if let Ok(rec) = opened {
                        place_window_between_updates(
                            rec.hwnd,
                            RECORD_HUD_SIZE.0 as i32,
                            RECORD_HUD_SIZE.1 as i32,
                        );
                        apply_rounded_corners_between_updates(rec.hwnd);
                        show_window_between_updates(rec.hwnd);
                        let snap = RecordSnapshot {
                            phase: RecordPhase::Recording,
                            config: RecordConfig {
                                format: RecordFormat::Mp4,
                                encoder: EncoderKind::H264Nvenc,
                                ..RecordConfig::default()
                            },
                            elapsed_ms: 42_500,
                            bytes_written: 14_820_000,
                            encoder_badge: EncoderKind::H264Nvenc.badge(),
                            ffmpeg_found: true,
                            output_path: None,
                        };
                        let _ = rec.window.update(cx, |_, window, cx| {
                            rec.view.update(cx, |v, cx| v.seed_snapshot(snap, cx));
                            window.refresh();
                        });
                        settle(cx, 320).await;
                        record_err(
                            "08_record_hud_light",
                            capture_hwnd(rec.hwnd, &out_dir_task.join("08_record_hud_light.png")),
                        );
                        let _ = rec.window.update(cx, |_, window, cx| {
                            rec.view.update(cx, |v, _| v.will_close());
                            window.remove_window();
                        });
                    } else if let Err(e) = opened {
                        record_err("08_record_hud_light", Err(e));
                    }
                }

                let _ = cx.update(|cx| cx.quit());
            })
            .await;
        })
        .detach();
    });

    let errs = failures.lock().unwrap_or_else(|p| p.into_inner()).clone();
    if errs.is_empty() {
        Ok(())
    } else {
        Err(errs.join("; "))
    }
}

fn sample_annotations() -> Vec<Annotation> {
    let mut spot = Annotation::spotlight(Point2::new(76.0, 62.0));
    spot.extend(Point2::new(636.0, 502.0));

    let mut rect = Annotation::rectangle(
        Stroke {
            color: Rgba::from_rgb_hex(0x0A84FF),
            thickness: 4.0,
        },
        Point2::new(98.0, 148.0),
    );
    rect.extend(Point2::new(470.0, 214.0));

    let mut arrow = Annotation::arrow(
        Stroke {
            color: Rgba::RED,
            thickness: 4.0,
        },
        Point2::new(560.0, 128.0),
    );
    arrow.extend(Point2::new(474.0, 178.0));

    let hl = Annotation::text_mark(
        vec![Rect {
            x: 280.0,
            y: 250.0,
            w: 250.0,
            h: 26.0,
        }],
        MarkLook {
            style: MarkStyle::Marker,
            color: Rgba::from_rgb_hex(0xFFE600),
            seed: 1,
        },
    );

    let mut pix = Annotation::pixelate(Point2::new(102.0, 358.0));
    pix.extend(Point2::new(340.0, 412.0));

    let step1 = Annotation::step_styled(
        Point2::new(106.0, 126.0),
        1,
        StepLook::recipe(StepShape::Ringed, Rgba::RED),
    );
    let step2 = Annotation::step_styled(
        Point2::new(560.0, 118.0),
        2,
        StepLook::recipe(StepShape::Ringed, Rgba::from_rgb_hex(0x0A84FF)),
    );
    let step3 = Annotation::step_styled(
        Point2::new(360.0, 384.0),
        3,
        StepLook::recipe(StepShape::Ringed, Rgba::from_rgb_hex(0x00B450)),
    );
    let label = Annotation::text_sized(
        Rgba::WHITE,
        Point2::new(420.0, 370.0),
        "REDACTED SECRET",
        16.0,
    );

    vec![spot, rect, arrow, hl, pix, step1, step2, step3, label]
}

/// The rendered scene as the capture editor's picture; blank when it did not decode.
fn decoded(png: &[u8]) -> image::RgbaImage {
    image::load_from_memory(png)
        .map(|picture| picture.to_rgba8())
        .unwrap_or_else(|_| image::RgbaImage::new(960, 600))
}

async fn settle(cx: &mut AsyncApp, ms: u64) {
    cx.background_executor()
        .timer(Duration::from_millis(ms))
        .await;
}

fn capture_hwnd(hwnd_raw: isize, path: &Path) -> Result<(), String> {
    let h = HWND(hwnd_raw as *mut core::ffi::c_void);
    let mut rect = RECT::default();
    // SAFETY: queries DWM extended frame bounds of our own window, falling back to GetWindowRect.
    let ok = unsafe {
        DwmGetWindowAttribute(
            h,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut rect as *mut RECT).cast(),
            std::mem::size_of::<RECT>() as u32,
        )
        .is_ok()
    };
    if !ok {
        unsafe {
            GetWindowRect(h, &mut rect).map_err(|e| format!("GetWindowRect failed: {e}"))?;
        }
    }
    let w = (rect.right - rect.left).max(1);
    let height = (rect.bottom - rect.top).max(1);
    let privacy = flashrail_core::privacy::Privacy::default();
    let allowed = flashrail_core::privacy::allow(&privacy)?;
    let shot =
        flashrail_core::capture::window(&allowed, hwnd_raw, (rect.left, rect.top, w, height))?;
    let png = shot.to_png()?;
    std::fs::write(path, png).map_err(|e| format!("write {} failed: {e}", path.display()))
}
