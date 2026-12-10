//! Dev/review visual screenshot capture mode for Wave 3 native Capture, Markup,
//! Pin, Tray Menu, Scroll HUD, Toast, Convert Dialogs, and Recording HUD views
//! (`--wave3-shot [out_dir]`).
//!
//! Launches real GPU-rendered GPUI windows and pure software renderers seeded
//! with rich synthetic desktop imagery and realistic annotations (zero writes to
//! user data) and writes 15 real Windows PNG captures:
//!
//! 1.  `01_capture_overlay_dark`       Capture overlay with 8-handle selection, dim badge & action dock (Dark)
//! 2.  `02_capture_eyedropper_light`   Capture overlay in Eyedropper mode with hover window highlight & loupe (Light)
//! 3.  `03_markup_editor_dark`         13-tool Markup studio with arrows, rect, steps, pixelate, blur, spotlight, text (Dark)
//! 4.  `04_markup_editor_light`        13-tool Markup studio with Shadow output frame & Frost Light chrome (Light)
//! 5.  `05_markup_crop_dark`           Markup studio with Crop draft overlay + Magnify lens callout (Dark)
//! 6.  `06_pin_window_dark`            Frameless always-on-top Pin window with hover glass Edit/Copy/Save pill (Dark)
//! 7.  `07_record_countdown_dark`      Screen recording 3-2-1 countdown overlay with MP4/NVENC badge (Dark)
//! 8.  `08_record_hud_light`           Floating REC HUD pill with live timer, Pause/Stop/Audio controls (Light)
//! 9.  `09_tray_menu_dark`             Acrylic glass tray menu over dark striped backdrop with Recent 2x5 thumbs
//! 10. `10_scroll_hud_dark`            Scrolling capture HUD showing live height "4,210 px" + "Too fast" lost hint
//! 11. `11_toast_dark`                 Copy notice + warning notice toast pills over dark desktop backdrop
//! 12. `12_convert_image_dark`         Convert image dialog on dialog_shell with PNG dimmed quality reason
//! 13. `13_convert_video_dark`         Convert video dialog on dialog_shell with MP4/GIF options
//! 14. `14_editor_flyout_color_upload` EditorView with open Color Spectrum flyout (16 swatches, no HEX) + Upload slot
//! 15. `15_overlay_150dpi`             EditorView rendered at 1.5x scale factor proving crisp 150% DPI chrome & tiles

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use flashrail_core::display_map::{DesktopGeometry, MonitorRect};
use flashrail_core::markup::{
    Annotation, MarkLook, MarkStyle, Point2, Rect, Rgba, StepLook, StepShape, Stroke, Tool,
};
use flashrail_core::preferences::{AfterCapture, Appearance, Screenshot};
use flashrail_core::presenter::Look;
use flashrail_core::recent::{RecentEntry, THUMB};
use flashrail_core::record::{RecordFormat, Sound};
use gpui_kit::{App, AsyncApp};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;

use crate::ui::capture::backdrop;
use crate::ui::capture::convert_image;
use crate::ui::capture::convert_video;
use crate::ui::capture::countdown;
use crate::ui::capture::editor::event::{EdButton, EdEvent};
use crate::ui::capture::editor::host::HostFacts;
use crate::ui::capture::editor::{chosen_for, Overlay, OverlayOutcome};
use crate::ui::capture::markup::{drive, scene, EditorView};
use crate::ui::capture::outcome::Opening;
use crate::ui::capture::pin::{PinEvent, PinPayload, PinView};
use crate::ui::capture::pixels::inside_rounded;
use crate::ui::capture::rec_indicator;
use crate::ui::capture::scroll_hud;
use crate::ui::capture::toast;
use crate::ui::drain::{open_capture_window, show_capture_between_updates};
use crate::ui::guard::polled;
use crate::ui::{theme, tray_menu};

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

                let dark_desktop = scene::desktop(960, 600, false);
                let dark_png = scene::desktop_png(960, 600, false);
                let light_desktop = scene::desktop(960, 600, true);
                let light_png = scene::desktop_png(960, 600, true);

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
                    record_err(
                        "03_markup_editor_dark",
                        editor_shot(
                            cx,
                            &dark_desktop,
                            demo_marks.clone(),
                            |_| drive::pick(Tool::Arrow),
                            &out_dir_task.join("03_markup_editor_dark.png"),
                        )
                        .await,
                    );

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
                    record_err(
                        "05_markup_crop_dark",
                        editor_shot(
                            cx,
                            &dark_desktop,
                            crop_marks,
                            |view| {
                                let mut events = drive::pick(Tool::Crop);
                                events.extend(drive::drag(
                                    view.at(70, 56),
                                    &[view.at(300, 250)],
                                    view.at(650, 504),
                                ));
                                events
                            },
                            &out_dir_task.join("05_markup_crop_dark.png"),
                        )
                        .await,
                    );

                    record_err(
                        "04_markup_editor_light",
                        editor_shot(
                            cx,
                            &light_desktop,
                            demo_marks.clone(),
                            |_| drive::pick(Tool::Step),
                            &out_dir_task.join("04_markup_editor_light.png"),
                        )
                        .await,
                    );
                }

                // ------------------------------------------------ 6: Pin Window (Dark)
                {
                    let pinned_png = pinned_picture(&dark_desktop, &demo_marks[..4], (70, 56, 570, 444))
                        .unwrap_or_else(|| dark_png.clone());
                    record_err(
                        "06_pin_window_dark",
                        pin_shot(&pinned_png, &out_dir_task.join("06_pin_window_dark.png")),
                    );
                }

                // ------------------------------------------------ 7: Record Countdown (Dark)
                {
                    let (buf, size) = countdown::render(
                        &countdown::Shown {
                            number: 3,
                            line: Some("Mic and PC sound".to_owned()),
                            waiting: false,
                        },
                        1.0,
                    );
                    record_err(
                        "07_record_countdown_dark",
                        write_xrgb_png(
                            &buf,
                            size,
                            &out_dir_task.join("07_record_countdown_dark.png"),
                        ),
                    );
                }

                // ------------------------------------------------ 8: Recording Indicator
                {
                    let (buf, size) = rec_indicator::render_snapshot(
                        Duration::from_secs(42),
                        false,
                        "Mic and PC sound",
                        None,
                        false,
                        None,
                        1.0,
                    );
                    record_err(
                        "08_record_hud_light",
                        write_xrgb_png(
                            &buf,
                            size,
                            &out_dir_task.join("08_record_hud_light.png"),
                        ),
                    );
                }

                backdrop::look::apply(backdrop::look::Look::EDITOR);

                // ------------------------------------------------ 9: Acrylic Glass Tray Menu (Dark)
                {
                    record_err(
                        "09_tray_menu_dark",
                        tray_menu_shot(
                            &dark_desktop,
                            &light_desktop,
                            &out_dir_task.join("09_tray_menu_dark.png"),
                        ),
                    );
                }

                // ------------------------------------------------ 10: Scrolling Capture HUD (Dark)
                {
                    record_err(
                        "10_scroll_hud_dark",
                        scroll_hud_shot(&out_dir_task.join("10_scroll_hud_dark.png")),
                    );
                }

                // ------------------------------------------------ 11: Copy & Warning Toasts (Dark)
                {
                    record_err(
                        "11_toast_dark",
                        toast_shot(&out_dir_task.join("11_toast_dark.png")),
                    );
                }

                // ------------------------------------------------ 12: Convert Image Dialog (Dark)
                {
                    record_err(
                        "12_convert_image_dark",
                        convert_image_shot(&out_dir_task.join("12_convert_image_dark.png")),
                    );
                }

                // ------------------------------------------------ 13: Convert Video Dialog (Dark)
                {
                    record_err(
                        "13_convert_video_dark",
                        convert_video_shot(&out_dir_task.join("13_convert_video_dark.png")),
                    );
                }

                // ------------------------------------------------ 14: Color Spectrum Flyout + Upload Slot
                {
                    let mut upload_settings = Screenshot::default();
                    upload_settings.upload.provider = "imgur".to_owned();
                    upload_settings.upload.imgur_client_id = "demo-client".to_owned();
                    record_err(
                        "14_editor_flyout_color_upload",
                        editor_flyout_shot(
                            cx,
                            &dark_desktop,
                            demo_marks.clone(),
                            upload_settings,
                            1.0,
                            &out_dir_task.join("14_editor_flyout_color_upload.png"),
                        )
                        .await,
                    );
                }

                // ------------------------------------------------ 15: 150% DPI Overlay / Editor
                {
                    let mut upload_settings = Screenshot::default();
                    upload_settings.upload.provider = "imgur".to_owned();
                    upload_settings.upload.imgur_client_id = "demo-client".to_owned();
                    record_err(
                        "15_overlay_150dpi",
                        editor_flyout_shot(
                            cx,
                            &dark_desktop,
                            demo_marks,
                            upload_settings,
                            1.5,
                            &out_dir_task.join("15_overlay_150dpi.png"),
                        )
                        .await,
                    );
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

/// The editor over `picture` with `marks` restored and what `steps` makes of the opened editor
/// driven, its window's frame written to `path` as a PNG.
async fn editor_shot(
    cx: &mut AsyncApp,
    picture: &image::RgbaImage,
    marks: Vec<Annotation>,
    steps: impl FnOnce(&EditorView) -> Vec<EdEvent>,
    path: &Path,
) -> Result<(), String> {
    let mut view = EditorView::over(picture.clone(), Screenshot::default())
        .ok_or_else(|| "no editor window fits the picture".to_string())?;
    view.overlay_mut().restore_ink(marks);
    let events = steps(&view);
    view.run(Vec::new());
    view.run(events);
    settle(cx, 220).await;
    view.run(vec![EdEvent::Redraw]);
    let png = view
        .frame_png()
        .ok_or_else(|| "the editor drew no frame".to_string())?;
    std::fs::write(path, png).map_err(|e| format!("write {} failed: {e}", path.display()))
}

/// `area` (left, top, width, height) of `picture` as the editor accepts it with `marks` on it,
/// as a PNG; `None` when the editor does not answer with a picture.
fn pinned_picture(
    picture: &image::RgbaImage,
    marks: &[Annotation],
    area: (u32, u32, u32, u32),
) -> Option<Vec<u8>> {
    let cut = image::imageops::crop_imm(picture, area.0, area.1, area.2, area.3).to_image();
    let moved = marks
        .iter()
        .map(|mark| flashrail_core::markup::edit::translated(mark, -(area.0 as f32), -(area.1 as f32)))
        .collect();
    let mut view = EditorView::over(cut, Screenshot::default())?;
    view.overlay_mut().restore_ink(moved);
    view.run(drive::enter());
    view.take_outcomes().into_iter().find_map(|outcome| match outcome {
        OverlayOutcome::Accepted(done) => Some(scene::png_of(&done)),
        _ => None,
    })
}

/// Renders a pinned capture through the pure `PinView` model with its hover pill visible
/// and writes the frame as a PNG to `path`.
fn pin_shot(png: &[u8], path: &Path) -> Result<(), String> {
    let rendered = image::load_from_memory(png)
        .map_err(|e| format!("decode pin picture failed: {e}"))?
        .to_rgba8();
    let (w, h) = rendered.dimensions();
    let mut view = PinView::new(
        PinPayload {
            rendered,
            source: None,
        },
        1.0,
    );
    if let Some((_, btns)) = view.pill_layout() {
        let r = btns[0].1;
        view.handle_event(PinEvent::CursorMoved(r.0 + r.2 / 2, r.1 + r.3 / 2));
    } else {
        view.handle_event(PinEvent::CursorMoved(16, 16));
    }
    let frame = view.render(w as usize, h as usize);
    write_xrgb_png(&frame, (w, h), path)
}

fn write_xrgb_png(frame: &[u32], (w, h): (u32, u32), path: &Path) -> Result<(), String> {
    let mut rgba = Vec::with_capacity(frame.len() * 4);
    for &px in frame {
        rgba.extend_from_slice(&[
            ((px >> 16) & 0xFF) as u8,
            ((px >> 8) & 0xFF) as u8,
            (px & 0xFF) as u8,
            255,
        ]);
    }
    let image = image::RgbaImage::from_raw(w, h, rgba)
        .ok_or_else(|| "frame buffer size mismatch".to_string())?;
    let out = scene::png_of(&image);
    std::fs::write(path, out).map_err(|e| format!("write {} failed: {e}", path.display()))
}

fn striped_backdrop(w: u32, h: u32) -> image::RgbaImage {
    image::RgbaImage::from_fn(w, h, |x, y| {
        let diag = (x + y) % 44;
        let stripe = diag < 18;
        let gx = x as f32 / w.max(1) as f32;
        let gy = y as f32 / h.max(1) as f32;
        let glow = (1.0 - ((gx - 0.55).powi(2) + (gy - 0.42).powi(2)).sqrt() * 1.4).max(0.0);
        let base_r = if stripe { 34.0 } else { 19.0 } + glow * 26.0;
        let base_g = if stripe { 41.0 } else { 23.0 } + glow * 34.0;
        let base_b = if stripe { 56.0 } else { 32.0 } + glow * 54.0;
        image::Rgba([
            base_r.min(255.0) as u8,
            base_g.min(255.0) as u8,
            base_b.min(255.0) as u8,
            255,
        ])
    })
}

fn composite_premul_glass(
    bg: &mut image::RgbaImage,
    fg: &[u32],
    (fw, fh): (u32, u32),
    (ox, oy): (u32, u32),
    corner_radius: i32,
) {
    let (bw, bh) = bg.dimensions();
    for y in 0..fh {
        let dy = oy + y;
        if dy >= bh {
            continue;
        }
        for x in 0..fw {
            let dx = ox + x;
            if dx >= bw {
                continue;
            }
            if corner_radius > 0
                && !inside_rounded(x as i32, y as i32, fw as i32, fh as i32, corner_radius)
            {
                continue;
            }
            let px = fg[(y * fw + x) as usize];
            let a = (px >> 24) & 0xFF;
            let sr = (px >> 16) & 0xFF;
            let sg = (px >> 8) & 0xFF;
            let sb = px & 0xFF;
            let dst = bg.get_pixel_mut(dx, dy);
            let inv = 255 - a;
            dst[0] = (sr + ((u32::from(dst[0]) * inv + 127) / 255)).min(255) as u8;
            dst[1] = (sg + ((u32::from(dst[1]) * inv + 127) / 255)).min(255) as u8;
            dst[2] = (sb + ((u32::from(dst[2]) * inv + 127) / 255)).min(255) as u8;
            dst[3] = 255;
        }
    }
}

fn composite_xrgb_rounded(
    bg: &mut image::RgbaImage,
    fg: &[u32],
    (fw, fh): (u32, u32),
    (ox, oy): (u32, u32),
    corner_radius: i32,
) {
    let (bw, bh) = bg.dimensions();
    for y in 0..fh {
        let dy = oy + y;
        if dy >= bh {
            continue;
        }
        for x in 0..fw {
            let dx = ox + x;
            if dx >= bw {
                continue;
            }
            if corner_radius > 0
                && !inside_rounded(x as i32, y as i32, fw as i32, fh as i32, corner_radius)
            {
                continue;
            }
            let px = fg[(y * fw + x) as usize];
            let dst = bg.get_pixel_mut(dx, dy);
            dst[0] = ((px >> 16) & 0xFF) as u8;
            dst[1] = ((px >> 8) & 0xFF) as u8;
            dst[2] = (px & 0xFF) as u8;
            dst[3] = 255;
        }
    }
}

fn seeded_recent_entries(
    dark: &image::RgbaImage,
    light: &image::RgbaImage,
) -> Vec<RecentEntry> {
    let crops: [(bool, u32, u32, u32, u32, (u32, u32)); 10] = [
        (false, 40, 30, 560, 350, (1920, 1080)),
        (true, 60, 40, 540, 340, (1440, 900)),
        (false, 220, 90, 580, 360, (1280, 720)),
        (true, 120, 110, 520, 330, (1600, 900)),
        (false, 320, 60, 600, 380, (960, 600)),
        (true, 40, 180, 560, 350, (1280, 840)),
        (false, 100, 140, 500, 320, (1024, 640)),
        (true, 260, 50, 580, 360, (1920, 1200)),
        (false, 80, 70, 640, 400, (1366, 768)),
        (true, 180, 120, 520, 325, (1180, 740)),
    ];
    let base_ms: u64 = 1_765_350_000_000;
    crops
        .iter()
        .enumerate()
        .map(|(i, &(is_light, x, y, w, h, dims))| {
            let src = if is_light { light } else { dark };
            let cut = image::imageops::crop_imm(src, x, y, w, h).to_image();
            let thumb = image::imageops::resize(
                &cut,
                THUMB.0,
                THUMB.1,
                image::imageops::FilterType::Triangle,
            );
            RecentEntry {
                id: format!("{}-1-{i}", base_ms - (i as u64) * 420_000),
                ms: base_ms - (i as u64) * 420_000,
                size: dims,
                thumb,
            }
        })
        .collect()
}

fn tray_menu_shot(
    dark: &image::RgbaImage,
    light: &image::RgbaImage,
    path: &Path,
) -> Result<(), String> {
    let state = tray_menu::MenuState {
        capture_key: Some("Ctrl + Shift + 1".to_owned()),
        full_key: Some("Ctrl + Shift + 2".to_owned()),
        record_key: Some("Ctrl + Shift + R".to_owned()),
        record: tray_menu::RecordRow::Idle,
        capture_counting: false,
        saving: false,
        sound: Sound::Both,
        last_region: true,
        format: RecordFormat::Mp4,
        update: None,
        update_dot: false,
        finishing: None,
        attention: Vec::new(),
        held_line: None,
        asking: None,
    };
    let recent = Arc::new(seeded_recent_entries(dark, light));
    let (mut model, _, (mw, mh)) = tray_menu::TrayMenuModel::new(
        (1880, 1040),
        (0, 0, 1920, 1040),
        (0, 0, 1920, 1080),
        1.0,
        state,
        Some(recent),
        true,
        0,
    );
    let _ = model.handle_input(tray_menu::TrayInput::KeyPressed(tray_menu::TrayKey::ArrowDown));
    let _ = model.handle_input(tray_menu::TrayInput::KeyPressed(tray_menu::TrayKey::ArrowDown));
    let mut menu_buf = vec![0u32; (mw * mh) as usize];
    model.render_into(&mut menu_buf, mw, mh);

    let pad = 28u32;
    let mut canvas = striped_backdrop(mw + pad * 2, mh + pad * 2);
    composite_premul_glass(&mut canvas, &menu_buf, (mw, mh), (pad, pad), 10);
    std::fs::write(path, scene::png_of(&canvas))
        .map_err(|e| format!("write {} failed: {e}", path.display()))
}

fn composite_scroll_hud(
    bg: &mut image::RgbaImage,
    place: scroll_hud::Place,
    height: u32,
    lost: bool,
) {
    let ((wx, wy, ww, wh), _, _, _) = scroll_hud::geometry(place);
    if ww <= 0 || wh <= 0 {
        return;
    }
    let (w, h) = (ww as usize, wh as usize);
    let mut buf = vec![0u32; w * h];
    scroll_hud::draw(&mut buf, w, h, place, height, lost, Some(0.45));
    let kept = scroll_hud::shape(place, lost);
    let (bw, bh) = (bg.width() as i32, bg.height() as i32);
    for (x0, y0, x1, y1) in kept {
        for y in y0.max(0)..y1.min(wh) {
            let dy = wy + y;
            if dy < 0 || dy >= bh {
                continue;
            }
            for x in x0.max(0)..x1.min(ww) {
                let dx = wx + x;
                if dx < 0 || dx >= bw {
                    continue;
                }
                let px = buf[y as usize * w + x as usize];
                if px == 0 {
                    continue;
                }
                let dst = bg.get_pixel_mut(dx as u32, dy as u32);
                dst[0] = ((px >> 16) & 0xFF) as u8;
                dst[1] = ((px >> 8) & 0xFF) as u8;
                dst[2] = (px & 0xFF) as u8;
                dst[3] = 255;
            }
        }
    }
}

fn scroll_hud_shot(path: &Path) -> Result<(), String> {
    let (cw, ch) = (1080u32, 440u32);
    let mut canvas = scene::desktop(cw, ch, false);
    let work = (0, 0, cw as i32, ch as i32);
    let left_place = scroll_hud::Place {
        area: (48, 74, 460, 290),
        work,
        s: 1.0,
    };
    let right_place = scroll_hud::Place {
        area: (572, 74, 460, 290),
        work,
        s: 1.0,
    };
    composite_scroll_hud(&mut canvas, left_place, 4_210, false);
    composite_scroll_hud(&mut canvas, right_place, 4_210, true);
    std::fs::write(path, scene::png_of(&canvas))
        .map_err(|e| format!("write {} failed: {e}", path.display()))
}

fn toast_shot(path: &Path) -> Result<(), String> {
    let copy_notice = toast::Notice::copied((1280, 840));
    let warn_notice = toast::Notice::notify(
        "FlashRail: couldn't read it",
        "No text found in selection",
        true,
    );
    let (copy_buf, (cw, ch)) = toast::render(&copy_notice, 1.0);
    let (warn_buf, (ww, wh)) = toast::render(&warn_notice, 1.0);

    let pad = 28u32;
    let gap = 16u32;
    let canvas_w = cw.max(ww) + pad * 2;
    let canvas_h = ch + wh + gap + pad * 2;
    let mut canvas = striped_backdrop(canvas_w, canvas_h);
    composite_xrgb_rounded(&mut canvas, &copy_buf, (cw, ch), (pad, pad), toast::RADIUS);
    composite_xrgb_rounded(
        &mut canvas,
        &warn_buf,
        (ww, wh),
        (pad, pad + ch + gap),
        toast::RADIUS,
    );
    std::fs::write(path, scene::png_of(&canvas))
        .map_err(|e| format!("write {} failed: {e}", path.display()))
}

fn convert_image_shot(path: &Path) -> Result<(), String> {
    let mut model = convert_image::ConvertImageModel::new(1.0, Some((0, 0, 1920, 1040)), true);
    model.set_picked(Some(Ok(PathBuf::from(
        r"C:\Users\Brandon\Pictures\FlashRail\dashboard-capture.png",
    ))));
    let (w, h) = model.device_size();
    let mut buf = vec![0u32; (w * h) as usize];
    model.render_into(&mut buf, w, h);

    let pad = 28u32;
    let mut canvas = striped_backdrop(w + pad * 2, h + pad * 2);
    composite_premul_glass(&mut canvas, &buf, (w, h), (pad, pad), 10);
    std::fs::write(path, scene::png_of(&canvas))
        .map_err(|e| format!("write {} failed: {e}", path.display()))
}

fn convert_video_shot(path: &Path) -> Result<(), String> {
    let mut model = convert_video::ConvertVideoModel::new(1.0, Some((0, 0, 1920, 1040)), true);
    model.set_picked(Some(Ok(PathBuf::from(
        r"C:\Users\Brandon\Videos\FlashRail\demo-recording.mp4",
    ))));
    let (w, h) = model.device_size();
    let mut buf = vec![0u32; (w * h) as usize];
    model.render_into(&mut buf, w, h);

    let pad = 28u32;
    let mut canvas = striped_backdrop(w + pad * 2, h + pad * 2);
    composite_premul_glass(&mut canvas, &buf, (w, h), (pad, pad), 10);
    std::fs::write(path, scene::png_of(&canvas))
        .map_err(|e| format!("write {} failed: {e}", path.display()))
}

async fn editor_flyout_shot(
    cx: &mut AsyncApp,
    picture: &image::RgbaImage,
    marks: Vec<Annotation>,
    settings: Screenshot,
    scale: f32,
    path: &Path,
) -> Result<(), String> {
    let screen = MonitorRect::new(0, 0, 2880, 1620);
    let (pw, ph) = (picture.width() as i32, picture.height() as i32);
    let pic = ((2880 - pw) / 2, (1620 - ph) / 2, pw, ph);
    let chosen = chosen_for(picture.clone(), pic, &[screen], scale)
        .ok_or_else(|| format!("no editor window fits picture at {scale}x"))?;
    let placement = chosen.placement;
    let mut facts = HostFacts::headless(placement.pos, placement.size);
    facts.scale = f64::from(scale);
    facts.screen_scales = vec![(facts.monitor_rect, scale)];
    let mut view = EditorView::new(Opening::Region(Box::new(chosen)), facts, None, settings);
    view.overlay_mut().restore_ink(marks);
    view.run(Vec::new());
    view.run(drive::pick(Tool::Arrow));
    settle(cx, 220).await;
    view.run(vec![EdEvent::Redraw]);
    let png = view
        .frame_png()
        .ok_or_else(|| format!("the editor drew no frame at {scale}x"))?;
    std::fs::write(path, png).map_err(|e| format!("write {} failed: {e}", path.display()))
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
