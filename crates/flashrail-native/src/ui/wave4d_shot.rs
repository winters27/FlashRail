use std::ffi::OsString;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use flashrail_core::exthost::api::UiEvent;
use flashrail_core::launcher::enter::ExtensionLaunch;
use flashrail_core::preferences::{Appearance, Theme};
use flashrail_core::presenter::Look;
use gpui_kit::{App, AsyncApp};
use image::{ImageFormat, Rgba, RgbaImage};
use serde_json::{json, Map};

use crate::ui::brain::{Brain, FakeBrain};
use crate::ui::drain::{place_window_between_updates, show_window_between_updates};
use crate::ui::guard::polled;
use crate::ui::launcher::LauncherView;
use crate::ui::theme;
use crate::ui::wave4b_shot::capture_window_png;

fn gradient_png(w: u32, h: u32, top: [u8; 3], bottom: [u8; 3], ring: [u8; 3]) -> Vec<u8> {
    let mut img = RgbaImage::new(w, h);
    let cx = w as f32 * 0.5;
    let cy = h as f32 * 0.5;
    let r = (w.min(h) as f32) * 0.28;
    for y in 0..h {
        let t = y as f32 / (h.saturating_sub(1).max(1) as f32);
        let br = (top[0] as f32 * (1.0 - t) + bottom[0] as f32 * t) as u8;
        let bg = (top[1] as f32 * (1.0 - t) + bottom[1] as f32 * t) as u8;
        let bb = (top[2] as f32 * (1.0 - t) + bottom[2] as f32 * t) as u8;
        for x in 0..w {
            let dx = x as f32 - cx;
            let dy = y as f32 - cy;
            let dist = (dx * dx + dy * dy).sqrt();
            let edge = ((dist - r).abs() - 2.2).clamp(0.0, 1.5) / 1.5;
            let blend = 1.0 - edge;
            let r_ch = (br as f32 * (1.0 - blend) + ring[0] as f32 * blend) as u8;
            let g_ch = (bg as f32 * (1.0 - blend) + ring[1] as f32 * blend) as u8;
            let b_ch = (bb as f32 * (1.0 - blend) + ring[2] as f32 * blend) as u8;
            img.put_pixel(x, y, Rgba([r_ch, g_ch, b_ch, 255]));
        }
    }
    let mut out = Cursor::new(Vec::new());
    let _ = img.write_to(&mut out, ImageFormat::Png);
    out.into_inner()
}

fn sample_launch(
    session: &str,
    title: &str,
    ext_title: &str,
    ext: &str,
    cmd: &str,
) -> ExtensionLaunch {
    ExtensionLaunch {
        session: session.into(),
        title: title.into(),
        extension_title: ext_title.into(),
        extension: ext.into(),
        command: cmd.into(),
        stored_fields: Map::new(),
    }
}

fn remote_grid_ops() -> serde_json::Value {
    json!([
        { "op": "create", "id": 1, "$t": "Grid", "props": {
            "columns": 4,
            "isLoading": true,
            "searchBarPlaceholder": "Search design assets..."
        }},
        { "op": "create", "id": 2, "$t": "Grid.Section", "props": {
            "title": "Featured Packs",
            "subtitle": "Remote CDN thumbnails"
        }},
        { "op": "create", "id": 10, "$t": "Grid.Item", "props": {
            "id": "g1",
            "title": "Nebula Glass",
            "subtitle": "4K Wallpaper",
            "content": { "source": "https://cdn.example.com/packs/nebula.png" }
        }},
        { "op": "create", "id": 11, "$t": "Grid.Item", "props": {
            "id": "g2",
            "title": "Amber Horizon",
            "subtitle": "Gradient Pack",
            "content": { "source": "https://cdn.example.com/packs/amber.png" }
        }},
        { "op": "create", "id": 12, "$t": "Grid.Item", "props": {
            "id": "g3",
            "title": "Emerald Mesh",
            "subtitle": "Icon Kit",
            "content": { "source": "https://cdn.example.com/packs/emerald.png" }
        }},
        { "op": "create", "id": 13, "$t": "Grid.Item", "props": {
            "id": "g4",
            "title": "Cobalt Wave",
            "subtitle": "Shader Set",
            "content": { "source": "https://cdn.example.com/packs/cobalt.png" }
        }},
        { "op": "append", "parent": 2, "child": 10 },
        { "op": "append", "parent": 2, "child": 11 },
        { "op": "append", "parent": 2, "child": 12 },
        { "op": "append", "parent": 2, "child": 13 },
        { "op": "append", "parent": 1, "child": 2 },
        { "op": "append", "parent": 0, "child": 1 }
    ])
}

fn markdown_detail_ops() -> serde_json::Value {
    let md = concat!(
        "# Release Checklist\n\n",
        "Review the [Deployment Guide](https://flashrail.app/docs/deploy) and ",
        "check [Release Status](https://status.flashrail.app) before signing.\n\n",
        "- Read [Security Policy](https://flashrail.app/security) for SSRF rules\n",
        "- Contact [Release Engineering](mailto:ops@flashrail.app) for rollback windows\n",
        "- Untrusted [Blocked Script](javascript:alert(1)) stays plain text\n\n",
        "> Verified against [GPUI InteractiveText](https://github.com/zed-industries/zed) on Windows.\n\n",
        "| Surface | Status | Reference |\n",
        "| --- | --- | --- |\n",
        "| Remote Icons | Ready | [Spec](https://flashrail.app/spec/icons) |\n",
        "| Markdown Links | Ready | [Allow-list](https://flashrail.app/spec/reach) |\n"
    );
    json!([
        { "op": "create", "id": 1, "$t": "Detail", "props": {
            "navigationTitle": "Release Checklist",
            "markdown": md
        }},
        { "op": "create", "id": 2, "$t": "$slot", "props": { "name": "metadata" } },
        { "op": "create", "id": 3, "$t": "Detail.Metadata", "props": {} },
        { "op": "create", "id": 4, "$t": "Detail.Metadata.Label", "props": { "title": "Channel", "text": "Native GPUI" } },
        { "op": "create", "id": 5, "$t": "Detail.Metadata.Link", "props": {
            "title": "Documentation",
            "text": "flashrail.app",
            "target": "https://flashrail.app"
        }},
        { "op": "append", "parent": 3, "child": 4 },
        { "op": "append", "parent": 3, "child": 5 },
        { "op": "append", "parent": 2, "child": 3 },
        { "op": "append", "parent": 1, "child": 2 },
        { "op": "append", "parent": 0, "child": 1 }
    ])
}

fn form_dropdown_ops() -> serde_json::Value {
    json!([
        { "op": "create", "id": 1, "$t": "Form", "props": {
            "navigationTitle": "Deploy Release"
        }},
        { "op": "create", "id": 2, "$t": "Form.TextField", "props": {
            "id": "title", "title": "Release Name", "defaultValue": "FlashRail 1.0 Native"
        }},
        { "op": "create", "id": 3, "$t": "Form.TextField", "props": {
            "id": "branch", "title": "Git Branch", "defaultValue": "feat/f16-core-integration"
        }},
        { "op": "create", "id": 4, "$t": "Form.Checkbox", "props": {
            "id": "canary", "title": "Rollout", "label": "Start with 10% canary ring", "defaultValue": true
        }},
        { "op": "create", "id": 5, "$t": "Form.TextArea", "props": {
            "id": "notes", "title": "Release Notes", "defaultValue": "Native GPUI launcher, remote icons, clickable markdown links, and root-mounted dropdown overlays."
        }},
        { "op": "create", "id": 6, "$t": "Form.Dropdown", "props": {
            "id": "region", "title": "Target Region", "defaultValue": "us-prod-west"
        }},
        { "op": "create", "id": 20, "$t": "Form.Dropdown.Section", "props": { "title": "Production" } },
        { "op": "create", "id": 21, "$t": "Form.Dropdown.Item", "props": { "value": "us-prod-west", "title": "US West (Production)" } },
        { "op": "create", "id": 22, "$t": "Form.Dropdown.Item", "props": { "value": "us-prod-east", "title": "US East (Production)" } },
        { "op": "create", "id": 23, "$t": "Form.Dropdown.Item", "props": { "value": "eu-prod-central", "title": "EU Central (Production)" } },
        { "op": "create", "id": 24, "$t": "Form.Dropdown.Item", "props": { "value": "ap-prod-tokyo", "title": "Asia Pacific (Production)" } },
        { "op": "append", "parent": 20, "child": 21 },
        { "op": "append", "parent": 20, "child": 22 },
        { "op": "append", "parent": 20, "child": 23 },
        { "op": "append", "parent": 20, "child": 24 },
        { "op": "create", "id": 30, "$t": "Form.Dropdown.Section", "props": { "title": "Staging & QA" } },
        { "op": "create", "id": 31, "$t": "Form.Dropdown.Item", "props": { "value": "us-stage", "title": "US Staging Cluster" } },
        { "op": "create", "id": 32, "$t": "Form.Dropdown.Item", "props": { "value": "eu-stage", "title": "EU Staging Cluster" } },
        { "op": "create", "id": 33, "$t": "Form.Dropdown.Item", "props": { "value": "qa-canary", "title": "QA Canary Sandbox" } },
        { "op": "create", "id": 34, "$t": "Form.Dropdown.Item", "props": { "value": "local-dev", "title": "Local Development" } },
        { "op": "append", "parent": 30, "child": 31 },
        { "op": "append", "parent": 30, "child": 32 },
        { "op": "append", "parent": 30, "child": 33 },
        { "op": "append", "parent": 30, "child": 34 },
        { "op": "append", "parent": 6, "child": 20 },
        { "op": "append", "parent": 6, "child": 30 },
        { "op": "append", "parent": 1, "child": 2 },
        { "op": "append", "parent": 1, "child": 3 },
        { "op": "append", "parent": 1, "child": 4 },
        { "op": "append", "parent": 1, "child": 5 },
        { "op": "append", "parent": 1, "child": 6 },
        { "op": "append", "parent": 0, "child": 1 }
    ])
}

pub fn run(args: &[OsString]) -> Result<(), String> {
    let out_dir = args
        .first()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("wave4d-shots"));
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
        fake.set_ext_remote_image(
            "https://cdn.example.com/packs/nebula.png",
            gradient_png(128, 96, [44, 62, 168], [164, 52, 178], [244, 212, 255]),
            "png",
        );
        fake.set_ext_remote_image(
            "https://cdn.example.com/packs/amber.png",
            gradient_png(128, 96, [224, 118, 36], [142, 42, 68], [255, 232, 186]),
            "png",
        );
        fake.set_ext_remote_image(
            "https://cdn.example.com/packs/emerald.png",
            gradient_png(128, 96, [24, 148, 118], [18, 72, 96], [198, 255, 234]),
            "png",
        );
        fake.set_ext_remote_image(
            "https://cdn.example.com/packs/cobalt.png",
            gradient_png(128, 96, [32, 110, 214], [18, 38, 92], [190, 224, 255]),
            "png",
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
            polled("wave4d-shot runner", async move {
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
                        v.open_extension(
                            sample_launch(
                                "w4d-1",
                                "Browse Packs",
                                "Design Gallery",
                                "gallery",
                                "browse",
                            ),
                            window,
                            cx,
                        );
                        v.extension_ui_event(
                            UiEvent::Render {
                                session: "w4d-1".into(),
                                ops: remote_grid_ops(),
                            },
                            cx,
                        );
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(450))
                    .await;
                record(raw_hwnd, "01_ext_remote_images_loading_dark");

                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v, cx| {
                        v.open_extension(
                            sample_launch(
                                "w4d-2",
                                "Release Checklist",
                                "Release Ops",
                                "release-ops",
                                "checklist",
                            ),
                            window,
                            cx,
                        );
                        v.extension_ui_event(
                            UiEvent::Render {
                                session: "w4d-2".into(),
                                ops: markdown_detail_ops(),
                            },
                            cx,
                        );
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(360))
                    .await;
                record(raw_hwnd, "02_ext_markdown_links_dark");

                apply_theme(light_look, cx);
                cx.background_executor()
                    .timer(Duration::from_millis(300))
                    .await;
                record(raw_hwnd, "05_ext_markdown_links_light");

                apply_theme(dark_look, cx);

                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v, cx| {
                        v.open_extension(
                            sample_launch(
                                "w4d-3",
                                "Deploy Release",
                                "Release Ops",
                                "release-ops",
                                "deploy",
                            ),
                            window,
                            cx,
                        );
                        v.extension_ui_event(
                            UiEvent::Render {
                                session: "w4d-3".into(),
                                ops: form_dropdown_ops(),
                            },
                            cx,
                        );
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(240))
                    .await;
                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v, cx| {
                        v.form_open_dropdown_popover("region".into(), window, cx);
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(320))
                    .await;
                record(raw_hwnd, "03_form_dropdown_popover_dark");

                apply_theme(light_look, cx);
                let _ = win.update(cx, |_, _, cx| {
                    view.update(cx, |v, cx| {
                        if let crate::ui::launcher::LauncherMode::Extension(ext) = &mut v.mode {
                            ext.form_dropdown_filter = "prod".into();
                            ext.form_dropdown_selected = 1;
                        }
                        cx.notify();
                    });
                });
                cx.background_executor()
                    .timer(Duration::from_millis(320))
                    .await;
                record(raw_hwnd, "04_form_dropdown_popover_light");

                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v, cx| v.put_away(window, cx));
                });
                let _ = cx.update(|cx| cx.quit());
            })
            .await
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
