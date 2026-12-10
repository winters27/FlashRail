//! Dev/review visual screenshot capture mode for Wave 4B native Raycast
//! extension views and runtime permission card (`--wave4b-shot [out_dir]`).

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use flashrail_core::ai::approval::Asking;
use flashrail_core::exthost::api::UiEvent;
use flashrail_core::launcher::enter::ExtensionLaunch;
use flashrail_core::preferences::{Appearance, Theme};
use flashrail_core::presenter::Look;
use gpui_kit::{App, AsyncApp};
use serde_json::json;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;

use crate::ui::brain::{Brain, FakeBrain};
use crate::ui::drain::{place_window_between_updates, show_window_between_updates};
use crate::ui::guard::polled;
use crate::ui::launcher::{LauncherMode, LauncherView};
use crate::ui::theme;

pub fn run(args: &[OsString]) -> Result<(), String> {
    let out_dir = args
        .first()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("wave4b-shots"));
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
            polled("wave4b-shot runner", async move {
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

                // 01: List (dark)
                apply_theme(dark_look, cx);
                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v, cx| {
                        v.open_extension(sample_launch("s1", "Search Issues", "Linear", "linear", "search-issues"), window, cx);
                        v.extension_ui_event(UiEvent::Render { session: "s1".into(), ops: sample_list_ops(false) }, cx);
                    });
                });
                cx.background_executor().timer(Duration::from_millis(360)).await;
                record(raw_hwnd, "01_ext_list_dark");

                // 03: List (light)
                apply_theme(light_look, cx);
                cx.background_executor().timer(Duration::from_millis(300)).await;
                record(raw_hwnd, "03_ext_list_light");

                // 02: Split List + Detail + ActionPanel (dark)
                apply_theme(dark_look, cx);
                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v, cx| {
                        v.open_extension(sample_launch("s2", "Search Issues", "Linear", "linear", "search-issues"), window, cx);
                        v.extension_ui_event(UiEvent::Render { session: "s2".into(), ops: sample_list_ops(true) }, cx);
                        if let LauncherMode::Extension(ext) = &mut v.mode {
                            ext.actions_open = true;
                        }
                        cx.notify();
                    });
                });
                cx.background_executor().timer(Duration::from_millis(360)).await;
                record(raw_hwnd, "02_ext_list_detail_dark");

                // 04: Grid (dark)
                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v, cx| {
                        v.open_extension(sample_launch("s3", "Design Palette", "Tailwind Colors", "tailwind", "palette"), window, cx);
                        v.extension_ui_event(UiEvent::Render { session: "s3".into(), ops: sample_grid_ops() }, cx);
                    });
                });
                cx.background_executor().timer(Duration::from_millis(360)).await;
                record(raw_hwnd, "04_ext_grid_dark");

                // 05: Grid (light)
                apply_theme(light_look, cx);
                cx.background_executor().timer(Duration::from_millis(300)).await;
                record(raw_hwnd, "05_ext_grid_light");

                // 06: Detail + Metadata + GFM Table + HUD (dark)
                apply_theme(dark_look, cx);
                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v, cx| {
                        v.open_extension(sample_launch("s4", "Release Summary", "GitHub", "github", "release-detail"), window, cx);
                        v.extension_ui_event(UiEvent::Render { session: "s4".into(), ops: sample_detail_ops() }, cx);
                        v.extension_ui_event(UiEvent::Navigation { session: "s4".into(), depth: 2, pop: "h_pop".into() }, cx);
                    });
                });
                cx.background_executor().timer(Duration::from_millis(360)).await;
                record(raw_hwnd, "06_ext_detail_dark");

                // 07: Form (dark)
                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v, cx| {
                        v.open_extension(sample_launch("s5", "Create Issue", "Linear", "linear", "create-issue"), window, cx);
                        v.extension_ui_event(UiEvent::Render { session: "s5".into(), ops: sample_form_ops() }, cx);
                    });
                });
                cx.background_executor().timer(Duration::from_millis(360)).await;
                record(raw_hwnd, "07_ext_form_dark");

                // 08: Form (light)
                apply_theme(light_look, cx);
                cx.background_executor().timer(Duration::from_millis(300)).await;
                record(raw_hwnd, "08_ext_form_light");

                // 09: EmptyView + Toast with button (dark)
                apply_theme(dark_look, cx);
                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v, cx| {
                        v.open_extension(sample_launch("s6", "Search Repositories", "GitHub", "github", "repos"), window, cx);
                        v.extension_ui_event(UiEvent::Render { session: "s6".into(), ops: sample_empty_ops() }, cx);
                        v.extension_ui_event(UiEvent::ShowToast {
                            session: "s6".into(),
                            id: "t1".into(),
                            title: "Rate limit reached".into(),
                            message: "Authenticate with a token to lift the hourly cap.".into(),
                            style: "failure".into(),
                            actions: json!([{ "title": "Configure Token", "handler": "h_cfg" }]),
                        }, cx);
                    });
                });
                cx.background_executor().timer(Duration::from_millis(360)).await;
                record(raw_hwnd, "09_ext_empty_and_toast_dark");

                // 10: Runtime Permission Card (AiAsking) over extension (dark)
                let _ = win.update(cx, |_, window, cx| {
                    view.update(cx, |v, cx| {
                        v.open_extension(sample_launch("s7", "Search Issues", "Linear", "linear", "search-issues"), window, cx);
                        v.extension_ui_event(UiEvent::Render { session: "s7".into(), ops: sample_list_ops(false) }, cx);
                        v.show_permission_ask(Some(Asking {
                            id: "ask-1".into(),
                            title: "Allow Linear to access your clipboard?".into(),
                            subject: "Extension: Linear (search-issues)".into(),
                            touches: "Reads the current text on the system clipboard to pre-fill issue links.".into(),
                            instead: Some("Windows Hello is unavailable on this device; confirming with a keypress instead.".into()),
                            lasting: Some("If you allow this, Linear keeps clipboard access until you revoke it in Settings.".into()),
                        }), cx);
                    });
                });
                cx.background_executor().timer(Duration::from_millis(850)).await;
                record(raw_hwnd, "10_ext_permission_dark");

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

fn sample_launch(
    session: &str,
    title: &str,
    extension_title: &str,
    extension: &str,
    command: &str,
) -> ExtensionLaunch {
    ExtensionLaunch {
        session: session.into(),
        title: title.into(),
        extension_title: extension_title.into(),
        extension: extension.into(),
        command: command.into(),
        stored_fields: serde_json::Map::new(),
    }
}

fn op_create(id: u64, tag: &str, props: serde_json::Value) -> serde_json::Value {
    json!({ "op": "create", "id": id, "$t": tag, "props": props })
}

fn op_append(parent: u64, child: u64) -> serde_json::Value {
    json!({ "op": "append", "parent": parent, "child": child })
}

fn sample_list_ops(showing_detail: bool) -> serde_json::Value {
    serde_json::Value::Array(vec![
        op_create(1, "List", json!({ "searchBarPlaceholder": "Search Linear issues by title or identifier...", "isShowingDetail": showing_detail })),
        op_create(2, "$slot", json!({ "name": "searchBarAccessory" })),
        op_create(3, "List.Dropdown", json!({ "tooltip": "Filter by team", "defaultValue": "all" })),
        op_create(4, "List.Dropdown.Item", json!({ "value": "all", "title": "All Teams" })),
        op_create(5, "List.Dropdown.Item", json!({ "value": "core", "title": "Core Engine" })),
        op_append(3, 4),
        op_append(3, 5),
        op_append(2, 3),
        op_append(1, 2),
        op_create(10, "List.Section", json!({ "title": "In Progress", "subtitle": "3 issues" })),
        op_create(11, "List.Item", json!({
            "id": "FR-412",
            "title": "Native GPUI Raycast extension renderer",
            "subtitle": "FR-412 · Core Engine",
            "icon": { "source": "Bolt", "tintColor": "raycast-blue" },
            "accessories": [
                { "tag": { "value": "High", "color": "raycast-orange" } },
                { "tag": { "value": "Rust", "color": "raycast-purple" } },
                { "text": "2m ago" }
            ]
        })),
        op_create(12, "$slot", json!({ "name": "detail" })),
        op_create(13, "List.Item.Detail", json!({
            "markdown": "# FR-412: Native GPUI Extension Host\n\nReplaces WebView rendering with a pure-Rust GPUI `ViewTree`.\n\n| Surface | Status | Theme |\n| --- | --- | --- |\n| List & Grid | Ready | Dark + Light |\n| Detail & Form | Ready | Dark + Light |\n\n```rust\nlet rows = rows_of(&tree, top, query);\n```"
        })),
        op_create(14, "$slot", json!({ "name": "metadata" })),
        op_create(15, "List.Item.Detail.Metadata", json!({})),
        op_create(16, "List.Item.Detail.Metadata.Label", json!({ "title": "Identifier", "text": "FR-412" })),
        op_create(17, "List.Item.Detail.Metadata.Label", json!({ "title": "Status", "text": { "value": "In Progress", "color": "raycast-blue" } })),
        op_create(18, "List.Item.Detail.Metadata.TagList", json!({ "title": "Labels" })),
        op_create(19, "List.Item.Detail.Metadata.TagList.Item", json!({ "text": "GPUI", "color": "raycast-purple" })),
        op_create(20, "List.Item.Detail.Metadata.TagList.Item", json!({ "text": "Wave 4B", "color": "raycast-green" })),
        op_create(21, "List.Item.Detail.Metadata.Link", json!({ "title": "PR", "text": "winters27/Sill#412", "target": "https://github.com/winters27/Sill" })),
        op_append(18, 19),
        op_append(18, 20),
        op_append(15, 16),
        op_append(15, 17),
        op_append(15, 18),
        op_append(15, 21),
        op_append(14, 15),
        op_append(13, 14),
        op_append(12, 13),
        op_append(11, 12),
        op_create(22, "$slot", json!({ "name": "actions" })),
        op_create(23, "ActionPanel", json!({})),
        op_create(24, "Action.OpenInBrowser", json!({ "title": "Open Issue in Browser", "url": "https://linear.app/issue/FR-412" })),
        op_create(25, "Action.CopyToClipboard", json!({ "title": "Copy Issue ID", "content": "FR-412", "shortcut": { "modifiers": ["ctrl", "shift"], "key": "c" } })),
        op_create(26, "ActionPanel.Submenu", json!({ "title": "Change Status" })),
        op_create(27, "Action", json!({ "title": "Mark Done", "onAction": { "$handler": "h_done" } })),
        op_create(28, "Action", json!({ "title": "Archive Issue", "style": "destructive", "onAction": { "$handler": "h_arch" }, "shortcut": { "modifiers": ["ctrl"], "key": "backspace" } })),
        op_append(26, 27),
        op_append(23, 24),
        op_append(23, 25),
        op_append(23, 26),
        op_append(23, 28),
        op_append(22, 23),
        op_append(11, 22),
        op_create(30, "List.Item", json!({
            "id": "FR-409",
            "title": "Hardware NVENC screen recording pipeline",
            "subtitle": "FR-409 · Snapflare",
            "icon": { "source": "Video", "tintColor": "raycast-green" },
            "accessories": [
                { "tag": { "value": "Shipped", "color": "raycast-green" } },
                { "text": "1h ago" }
            ]
        })),
        op_create(31, "List.Item", json!({
            "id": "FR-405",
            "title": "Lossless FIFO event bus for extension render ops",
            "subtitle": "FR-405 · Architecture",
            "icon": { "source": "Layers", "tintColor": "raycast-magenta" },
            "accessories": [
                { "tag": { "value": "Bug", "color": "raycast-red" } },
                { "text": "Yesterday" }
            ]
        })),
        op_append(10, 11),
        op_append(10, 30),
        op_append(10, 31),
        op_create(40, "List.Section", json!({ "title": "Backlog", "subtitle": "2 issues" })),
        op_create(41, "List.Item", json!({
            "id": "FR-420",
            "title": "Extension preference deep-link from Store and Ctrl+,",
            "subtitle": "FR-420 · UX Craft",
            "icon": { "source": "Gear", "tintColor": "raycast-yellow" },
            "accessories": [
                { "tag": { "value": "Polish", "color": "raycast-blue" } },
                { "text": "3d ago" }
            ]
        })),
        op_create(42, "List.Item", json!({
            "id": "FR-421",
            "title": "Runtime permission approval card with settle guard",
            "subtitle": "FR-421 · Security",
            "icon": { "source": "Lock", "tintColor": "raycast-orange" },
            "accessories": [
                { "tag": { "value": "Security", "color": "raycast-orange" } },
                { "text": "4d ago" }
            ]
        })),
        op_append(40, 41),
        op_append(40, 42),
        op_append(1, 10),
        op_append(1, 40),
        op_append(0, 1),
    ])
}

fn sample_grid_ops() -> serde_json::Value {
    serde_json::Value::Array(vec![
        op_create(1, "Grid", json!({ "columns": 4, "aspectRatio": "4/3", "inset": "small", "searchBarPlaceholder": "Filter color swatches and symbols..." })),
        op_create(2, "Grid.Section", json!({ "title": "Accent Swatches", "subtitle": "4 tokens" })),
        op_create(3, "Grid.Item", json!({ "title": "Cobalt 500", "subtitle": "#3B82F6", "content": { "color": "#3B82F6" } })),
        op_create(4, "Grid.Item", json!({ "title": "Emerald 500", "subtitle": "#10B981", "content": { "color": "#10B981" } })),
        op_create(5, "Grid.Item", json!({ "title": "Amber 500", "subtitle": "#F59E0B", "content": { "color": "#F59E0B" } })),
        op_create(6, "Grid.Item", json!({ "title": "Rose 500", "subtitle": "#F43F5E", "content": { "color": "#F43F5E" } })),
        op_append(2, 3),
        op_append(2, 4),
        op_append(2, 5),
        op_append(2, 6),
        op_create(10, "Grid.Section", json!({ "title": "Quick Symbols", "subtitle": "4 marks" })),
        op_create(11, "Grid.Item", json!({ "title": "Terminal", "subtitle": "CLI", "content": { "source": "Terminal", "tintColor": "raycast-blue" } })),
        op_create(12, "Grid.Item", json!({ "title": "Rocket", "subtitle": "Deploy", "content": "🚀" })),
        op_create(13, "Grid.Item", json!({ "title": "Signal", "subtitle": "Bars 3", "content": { "source": "Signal3", "tintColor": "raycast-green" } })),
        op_create(14, "Grid.Item", json!({ "title": "Monogram", "subtitle": "Fallback", "content": null })),
        op_append(10, 11),
        op_append(10, 12),
        op_append(10, 13),
        op_append(10, 14),
        op_create(20, "$slot", json!({ "name": "actions" })),
        op_create(21, "ActionPanel", json!({})),
        op_create(22, "Action.CopyToClipboard", json!({ "title": "Copy Hex Value", "content": "#3B82F6" })),
        op_append(21, 22),
        op_append(20, 21),
        op_append(1, 20),
        op_append(1, 2),
        op_append(1, 10),
        op_append(0, 1),
    ])
}

fn sample_detail_ops() -> serde_json::Value {
    serde_json::Value::Array(vec![
        op_create(1, "Detail", json!({
            "navigationTitle": "FlashRail v0.9.0 Release Notes",
            "markdown": "# FlashRail Native Extension Host\n\nAll Raycast extension primitives now render natively in **Rust + GPUI** with zero WebView overhead.\n\n> Every render op streams over a lossless FIFO channel straight into `ViewTree`.\n\n## Verified Primitives\n\n- Virtualized `List` and `Grid` with colored tags and pagination\n- Split `List.Item.Detail` and standalone `Detail` with GFM tables\n- Two-column `Form` with `storeValue` persistence and native file pickers\n\n| Metric | Before | Native GPUI |\n| --- | --- | --- |\n| Render engine | WebView | Direct GPU |\n| First paint | 180 ms | < 8 ms |\n\n```rust\nlet actions = collect_actions(&tree, item);\n```"
        })),
        op_create(2, "$slot", json!({ "name": "metadata" })),
        op_create(3, "Detail.Metadata", json!({})),
        op_create(4, "Detail.Metadata.Label", json!({ "title": "Version", "text": "0.9.0-rc1" })),
        op_create(5, "Detail.Metadata.Label", json!({ "title": "Runtime", "text": { "value": "Pure Rust GPUI", "color": "raycast-green" } })),
        op_create(6, "Detail.Metadata.Separator", json!({})),
        op_create(7, "Detail.Metadata.Link", json!({ "title": "Repository", "text": "winters27/Sill", "target": "https://github.com/winters27/Sill" })),
        op_create(8, "Detail.Metadata.TagList", json!({ "title": "Capabilities" })),
        op_create(9, "Detail.Metadata.TagList.Item", json!({ "text": "UI", "color": "raycast-blue" })),
        op_create(10, "Detail.Metadata.TagList.Item", json!({ "text": "Clipboard", "color": "raycast-purple" })),
        op_create(11, "Detail.Metadata.TagList.Item", json!({ "text": "Settings", "color": "raycast-orange" })),
        op_append(8, 9),
        op_append(8, 10),
        op_append(8, 11),
        op_append(3, 4),
        op_append(3, 5),
        op_append(3, 6),
        op_append(3, 7),
        op_append(3, 8),
        op_append(2, 3),
        op_append(1, 2),
        op_create(12, "$slot", json!({ "name": "actions" })),
        op_create(13, "ActionPanel", json!({})),
        op_create(14, "Action.OpenInBrowser", json!({ "title": "Open Release on GitHub", "url": "https://github.com/winters27/Sill" })),
        op_append(13, 14),
        op_append(12, 13),
        op_append(1, 12),
        op_append(0, 1),
    ])
}

fn sample_form_ops() -> serde_json::Value {
    serde_json::Value::Array(vec![
        op_create(1, "Form", json!({ "navigationTitle": "Create Linear Issue" })),
        op_create(90, "$slot", json!({ "name": "searchBarAccessory" })),
        op_create(2, "Form.LinkAccessory", json!({ "text": "API Docs", "target": "https://linear.app/docs" })),
        op_append(90, 2),
        op_create(3, "Form.TextField", json!({ "id": "title", "title": "Title", "defaultValue": "Verify native GPUI extension rendering", "info": "Concise issue summary shown in board lists." })),
        op_create(4, "Form.PasswordField", json!({ "id": "token", "title": "Webhook Secret", "defaultValue": "whsec_982", "error": "Optional secret must be at least 12 characters." })),
        op_create(5, "Form.Dropdown", json!({ "id": "priority", "title": "Priority", "defaultValue": "high" })),
        op_create(6, "Form.Dropdown.Item", json!({ "value": "urgent", "title": "Urgent" })),
        op_create(7, "Form.Dropdown.Item", json!({ "value": "high", "title": "High Priority" })),
        op_create(8, "Form.Dropdown.Item", json!({ "value": "normal", "title": "Normal" })),
        op_append(5, 6),
        op_append(5, 7),
        op_append(5, 8),
        op_create(9, "Form.TagPicker", json!({ "id": "labels", "title": "Labels", "defaultValue": ["gpui", "ux"] })),
        op_create(10, "Form.TagPicker.Item", json!({ "value": "gpui", "title": "GPUI" })),
        op_create(11, "Form.TagPicker.Item", json!({ "value": "ux", "title": "UX Polish" })),
        op_create(12, "Form.TagPicker.Item", json!({ "value": "perf", "title": "Performance" })),
        op_append(9, 10),
        op_append(9, 11),
        op_append(9, 12),
        op_create(13, "Form.FilePicker", json!({ "id": "attachments", "title": "Attachments", "defaultValue": ["C:\\Users\\Brandon\\Pictures\\trace.png"] })),
        op_create(14, "Form.Checkbox", json!({ "id": "notify", "title": "Notifications", "label": "Notify team channel when created", "defaultValue": true })),
        op_create(15, "Form.DatePicker", json!({ "id": "due", "title": "Due Date", "defaultValue": "2026-12-18" })),
        op_create(16, "Form.Separator", json!({})),
        op_create(17, "Form.Description", json!({ "title": "Note", "text": "Fields marked with storeValue remember your last entry automatically." })),
        op_create(20, "$slot", json!({ "name": "actions" })),
        op_create(21, "ActionPanel", json!({})),
        op_create(22, "Action.SubmitForm", json!({ "title": "Create Issue", "onSubmit": { "$handler": "h_submit" } })),
        op_append(21, 22),
        op_append(20, 21),
        op_append(1, 90),
        op_append(1, 3),
        op_append(1, 4),
        op_append(1, 5),
        op_append(1, 9),
        op_append(1, 13),
        op_append(1, 14),
        op_append(1, 15),
        op_append(1, 16),
        op_append(1, 17),
        op_append(1, 20),
        op_append(0, 1),
    ])
}

fn sample_empty_ops() -> serde_json::Value {
    json!([
        { "op": "create", "id": 1, "$t": "List", "props": { "searchBarPlaceholder": "Search GitHub repositories..." } },
        { "op": "create", "id": 2, "$t": "List.EmptyView", "props": {
            "title": "No repositories matched",
            "description": "Connect a GitHub personal access token in Extension Settings to search private repositories.",
            "icon": { "source": "MagnifyingGlass", "tintColor": "raycast-blue" }
        }},
        { "op": "create", "id": 3, "$t": "$slot", "props": { "name": "actions" } },
        { "op": "create", "id": 4, "$t": "ActionPanel", "props": {} },
        { "op": "create", "id": 5, "$t": "Action", "props": { "title": "Open Extension Settings", "onAction": { "$handler": "h_prefs" } } },
        { "op": "append", "parent": 4, "child": 5 },
        { "op": "append", "parent": 3, "child": 4 },
        { "op": "append", "parent": 2, "child": 3 },
        { "op": "append", "parent": 1, "child": 2 },
        { "op": "append", "parent": 0, "child": 1 }
    ])
}

pub(crate) fn capture_window_png(hwnd: isize, dest: &Path) -> Result<(u32, u32), String> {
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
