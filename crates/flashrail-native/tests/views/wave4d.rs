use std::io::Cursor;
use std::sync::Arc;
use std::time::Duration;

use flashrail_core::exthost::api::UiEvent;
use flashrail_core::launcher::enter::ExtensionLaunch;
use flashrail_core::presenter::Look;
use flashrail_native::ui::ask::brain::{AskBrain, AskCall, FakeAskBrain};
use flashrail_native::ui::ask::markdown::extract_safe_links;
use flashrail_native::ui::ask::AskView;
use flashrail_native::ui::brain::{BrainCall, FakeBrain};
use flashrail_native::ui::extension::AssetSlot;
use flashrail_native::ui::launcher::LauncherMode;
use gpui::TestAppContext;
use image::{ImageFormat, Rgba, RgbaImage};
use serde_json::{json, Map, Value};

use crate::{open_over, Launcher};

fn drawn(launcher: &mut Launcher) {
    launcher.cx.run_until_parked();
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
}

fn tiny_png() -> Vec<u8> {
    let img = RgbaImage::from_pixel(4, 4, Rgba([64, 142, 240, 255]));
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, ImageFormat::Png).unwrap();
    out.into_inner()
}

fn launch(session: &str) -> ExtensionLaunch {
    ExtensionLaunch {
        session: session.into(),
        title: "Demo".into(),
        extension_title: "Demo Ext".into(),
        extension: "demo".into(),
        command: "run".into(),
        stored_fields: Map::new(),
    }
}

#[gpui::test]
fn remote_image_icon_fetches_once_renders_and_drops_on_hide_or_stale(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeBrain::new());
    let url = "https://cdn.example.com/icon.png";
    brain.set_ext_remote_image(url, tiny_png(), "png");
    let mut launcher = open_over(cx, brain.clone());

    let view = launcher.view.clone();
    launcher.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.open_extension(launch("s-img"), window, cx);
            v.extension_ui_event(
                UiEvent::Render {
                    session: "s-img".into(),
                    ops: json!([
                        { "op": "create", "id": 1, "$t": "List", "props": {} },
                        { "op": "create", "id": 2, "$t": "List.Item", "props": {
                            "id": "i1",
                            "title": "Remote Asset",
                            "icon": { "source": url }
                        }},
                        { "op": "append", "parent": 1, "child": 2 },
                        { "op": "append", "parent": 0, "child": 1 }
                    ]),
                },
                cx,
            );
        });
    });

    drawn(&mut launcher);
    drawn(&mut launcher);

    let fetches = brain
        .calls()
        .into_iter()
        .filter(|c| matches!(c, BrainCall::ExtensionRemoteImage(u) if u == url))
        .count();
    assert_eq!(fetches, 1, "remote image should be fetched exactly once");

    let loaded = launcher.cx.read(|cx| match view.read(cx).mode() {
        LauncherMode::Extension(ext) => {
            matches!(ext.remote_images.get(url), Some(AssetSlot::Loaded(_)))
        }
        _ => false,
    });
    assert!(loaded, "remote image should decode into AssetSlot::Loaded");

    launcher.cx.update(|window, cx| {
        view.update(cx, |v, cx| v.put_away(window, cx));
    });
    let cleared = launcher.cx.read(|cx| match view.read(cx).mode() {
        LauncherMode::Extension(ext) => ext.remote_images.is_empty(),
        _ => false,
    });
    assert!(cleared, "real put_away hide must drain remote_images");

    let held_url = "https://cdn.example.com/late.png";
    brain.set_ext_remote_image(held_url, tiny_png(), "png");
    brain.hold_remote_images();

    launcher.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.summoned(window, cx);
            v.extension_ui_event(
                UiEvent::Render {
                    session: "s-img".into(),
                    ops: json!([
                        { "op": "remove", "parent": 1, "child": 2 },
                        { "op": "create", "id": 3, "$t": "List.Item", "props": {
                            "id": "i2",
                            "title": "Late Asset",
                            "icon": { "source": held_url }
                        }},
                        { "op": "append", "parent": 1, "child": 3 }
                    ]),
                },
                cx,
            );
        });
    });
    drawn(&mut launcher);
    assert!(brain.waiting_asks() > 0);

    launcher.cx.update(|window, cx| {
        view.update(cx, |v, cx| v.put_away(window, cx));
    });
    brain.let_asks_go();
    launcher.cx.run_until_parked();

    let still_empty = launcher.cx.read(|cx| match view.read(cx).mode() {
        LauncherMode::Extension(ext) => ext.remote_images.is_empty(),
        _ => false,
    });
    assert!(
        still_empty,
        "in-flight remote image resolving after put_away must not re-populate cache"
    );
}

#[gpui::test]
fn markdown_links_open_safe_urls_and_exclude_unsafe_schemes(cx: &mut TestAppContext) {
    let links = extract_safe_links(
        "Read [Docs](https://flashrail.app/docs \"Guide\"), [Wiki](https://en.wikipedia.org/wiki/Rust_(programming_language)), [Mail](mailto:hi@flashrail.app), [Exe](C:\\Windows\\System32\\cmd.exe), [Unc](\\\\attacker\\share\\a.lnk), [Bin](powershell.exe), [Anchor](#top), **[Bold](https://flashrail.app/bold)**, ![Chart](https://flashrail.app/chart.png), and [Bad](javascript:alert(1)).",
    );
    assert_eq!(links.len(), 4);
    assert_eq!(links[0].1, "https://flashrail.app/docs");
    assert_eq!(
        links[1].1,
        "https://en.wikipedia.org/wiki/Rust_(programming_language)"
    );
    assert_eq!(links[2].1, "mailto:hi@flashrail.app");
    assert_eq!(links[3].1, "https://flashrail.app/bold");

    let brain = Arc::new(FakeBrain::new());
    let mut launcher = open_over(cx, brain.clone());
    let view = launcher.view.clone();
    launcher.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.open_extension(launch("s-md"), window, cx);
            v.open_markdown_link("https://flashrail.app/docs".into(), cx);
        });
    });
    launcher.cx.run_until_parked();

    assert!(brain
        .calls()
        .contains(&BrainCall::OpenUrl("https://flashrail.app/docs".into())));

    let ask_brain = Arc::new(FakeAskBrain::new());
    *ask_brain.open_url_result.lock().unwrap() = Err("No mail handler".into());
    let ask_dyn: Arc<dyn AskBrain> = ask_brain.clone();
    let look = Look::of(&flashrail_core::preferences::Appearance::default());
    let face = flashrail_native::ui::theme::typeface(look.font, Default::default());
    let (ask_view, vcx) = cx.add_window_view(|window, cx| {
        let mut v = AskView::new(ask_dyn, look, face, false, window, cx);
        v.last_prompt = Some(("previous question".into(), Vec::new()));
        v
    });
    vcx.update(|_, cx| {
        ask_view.update(cx, |v, cx| {
            v.open_markdown_link("mailto:ops@flashrail.app".into(), cx);
        });
    });
    vcx.run_until_parked();
    assert!(ask_brain
        .calls()
        .contains(&AskCall::OpenUrl("mailto:ops@flashrail.app".into())));
    let (err_text, retryable) = vcx.read(|cx| {
        let v = ask_view.read(cx);
        (v.error.clone(), v.error_retryable)
    });
    assert_eq!(err_text.as_deref(), Some("No mail handler"));
    assert!(
        !retryable,
        "link-open error must not arm chat Retry button"
    );
}

#[gpui::test]
fn extension_loading_bar_tracks_clock_and_clears_when_idle_or_crashed(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeBrain::new());
    let mut launcher = open_over(cx, brain);
    let view = launcher.view.clone();

    launcher.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.open_extension(launch("s-load"), window, cx);
        });
    });
    drawn(&mut launcher);
    let cold_started = launcher.cx.read(|cx| match view.read(cx).mode() {
        LauncherMode::Extension(ext) => ext.loading_started.is_some(),
        _ => false,
    });
    assert!(cold_started, "cold-start before first Render must show loading bar");

    launcher.cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.extension_ui_event(
                UiEvent::Render {
                    session: "s-load".into(),
                    ops: json!([
                        { "op": "create", "id": 1, "$t": "List", "props": { "isLoading": true } },
                        { "op": "append", "parent": 0, "child": 1 }
                    ]),
                },
                cx,
            );
        });
    });
    drawn(&mut launcher);

    let (left0, width0, alpha0) =
        flashrail_core::launcher::updates::bar_piece(734.0, None, false, Duration::from_millis(0));
    let (left1, _, _) = flashrail_core::launcher::updates::bar_piece(
        734.0,
        None,
        false,
        Duration::from_millis(400),
    );
    let (left_still, width_still, alpha_still) = flashrail_core::launcher::updates::bar_piece(
        734.0,
        None,
        true,
        Duration::from_millis(400),
    );
    assert!(left1 > left0, "animated sweep must advance across the bar");
    assert!(width0 < 734.0 && (alpha0 - 1.0).abs() < 0.01);
    assert_eq!(left_still, 0.0);
    assert_eq!(width_still, 734.0);
    assert!(alpha_still < 0.7, "reduced-motion bar stays full-width calm");

    launcher.cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.extension_ui_event(
                UiEvent::Crashed {
                    session: "s-load".into(),
                    reason: "boom".into(),
                },
                cx,
            );
        });
    });
    drawn(&mut launcher);
    let crashed_loading = launcher.cx.read(|cx| match view.read(cx).mode() {
        LauncherMode::Extension(ext) => ext.loading_started.is_some(),
        _ => true,
    });
    assert!(
        !crashed_loading,
        "crashed extension with stale isLoading=true must never spin loading_bar"
    );

    launcher.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.open_extension(launch("s-load-2"), window, cx);
            v.extension_ui_event(
                UiEvent::Render {
                    session: "s-load-2".into(),
                    ops: json!([
                        { "op": "create", "id": 1, "$t": "List", "props": { "isLoading": false } },
                        { "op": "append", "parent": 0, "child": 1 }
                    ]),
                },
                cx,
            );
        });
    });
    drawn(&mut launcher);
    let cleared = launcher.cx.read(|cx| match view.read(cx).mode() {
        LauncherMode::Extension(ext) => ext.loading_started.is_none(),
        _ => false,
    });
    assert!(cleared, "loading=false must clear loading_started");
}

#[gpui::test]
fn form_dropdown_floating_popover_filters_picks_escapes_tabs_and_clears_on_swap(
    cx: &mut TestAppContext,
) {
    let brain = Arc::new(FakeBrain::new());
    let mut launcher = open_over(cx, brain.clone());
    let view = launcher.view.clone();

    launcher.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.open_extension(launch("s-form"), window, cx);
            v.extension_ui_event(
                UiEvent::Render {
                    session: "s-form".into(),
                    ops: json!([
                        { "op": "create", "id": 1, "$t": "Form", "props": {} },
                        { "op": "create", "id": 2, "$t": "Form.Dropdown", "props": {
                            "id": "region",
                            "title": "Region",
                            "defaultValue": "us-west",
                            "onChange": { "$handler": "h_region" }
                        }},
                        { "op": "create", "id": 10, "$t": "Form.Dropdown.Item", "props": { "value": "us-west", "title": "US West" } },
                        { "op": "create", "id": 11, "$t": "Form.Dropdown.Item", "props": { "value": "eu-central", "title": "EU Central" } },
                        { "op": "create", "id": 12, "$t": "Form.Dropdown.Item", "props": { "value": "ap-tokyo", "title": "Asia Tokyo" } },
                        { "op": "append", "parent": 2, "child": 10 },
                        { "op": "append", "parent": 2, "child": 11 },
                        { "op": "append", "parent": 2, "child": 12 },
                        { "op": "create", "id": 3, "$t": "Form.Checkbox", "props": {
                            "id": "dry", "title": "Dry Run", "label": "Simulate deploy"
                        }},
                        { "op": "append", "parent": 1, "child": 2 },
                        { "op": "append", "parent": 1, "child": 3 },
                        { "op": "append", "parent": 0, "child": 1 }
                    ]),
                },
                cx,
            );
        });
    });
    drawn(&mut launcher);

    launcher.pressed("space");
    drawn(&mut launcher);

    let (open_key, modal_focus) = launcher.cx.read(|cx| {
        let v = view.read(cx);
        let k = match v.mode() {
            LauncherMode::Extension(ext) => ext.form_open_dropdown.clone(),
            _ => None,
        };
        (k, v.uses_modal_focus())
    });
    assert_eq!(open_key.as_deref(), Some("region"));
    assert!(modal_focus, "open form dropdown popover must engage modal focus");

    launcher.pressed("space");
    launcher.pressed("escape");
    drawn(&mut launcher);
    let closed_after_space_escape = launcher.cx.read(|cx| match view.read(cx).mode() {
        LauncherMode::Extension(ext) => ext.form_open_dropdown.is_none(),
        _ => false,
    });
    assert!(
        closed_after_space_escape,
        "Space on empty filter must not trap first Escape"
    );

    launcher.pressed("space");
    launcher.pressed("e");
    launcher.pressed("u");
    drawn(&mut launcher);

    let filter = launcher.cx.read(|cx| match view.read(cx).mode() {
        LauncherMode::Extension(ext) => ext.form_dropdown_filter.clone(),
        _ => String::new(),
    });
    assert_eq!(filter, "eu");

    launcher.pressed("escape");
    drawn(&mut launcher);
    let (still_open, cleared_filter) = launcher.cx.read(|cx| match view.read(cx).mode() {
        LauncherMode::Extension(ext) => (
            ext.form_open_dropdown.is_some(),
            ext.form_dropdown_filter.is_empty(),
        ),
        _ => (false, false),
    });
    assert!(still_open, "first Escape clears filter before closing popover");
    assert!(cleared_filter);

    launcher.pressed("e");
    launcher.pressed("u");
    launcher.pressed("enter");
    drawn(&mut launcher);

    let (closed, val, modal_after) = launcher.cx.read(|cx| {
        let v = view.read(cx);
        match v.mode() {
            LauncherMode::Extension(ext) => (
                ext.form_open_dropdown.is_none(),
                ext.form_values.get("region").cloned(),
                v.uses_modal_focus(),
            ),
            _ => (false, None, true),
        }
    });
    assert!(closed);
    assert_eq!(val, Some(Value::String("eu-central".into())));
    assert!(!modal_after, "closing popover restores non-modal form focus");
    assert!(brain.calls().iter().any(|c| matches!(
        c,
        BrainCall::ActivateHandler(_, handler, _) if handler == "h_region"
    )));

    launcher.pressed("space");
    drawn(&mut launcher);
    launcher.cx.update(|window, cx| {
        view.update(cx, |v, cx| v.put_away(window, cx));
    });
    let closed_on_hide = launcher.cx.read(|cx| match view.read(cx).mode() {
        LauncherMode::Extension(ext) => ext.form_open_dropdown.is_none(),
        _ => false,
    });
    assert!(closed_on_hide, "put_away must close open Form.Dropdown popover");

    launcher.cx.update(|window, cx| {
        view.update(cx, |v, cx| v.summoned(window, cx));
    });
    drawn(&mut launcher);
    launcher.pressed("space");
    drawn(&mut launcher);
    launcher.pressed("tab");
    drawn(&mut launcher);
    let (closed_by_tab, focus_idx) = launcher.cx.read(|cx| match view.read(cx).mode() {
        LauncherMode::Extension(ext) => (ext.form_open_dropdown.is_none(), ext.form_focus_index),
        _ => (false, 0),
    });
    assert!(closed_by_tab, "Tab closes open form dropdown popover");
    assert_eq!(focus_idx, 1, "Tab advances focus to the next form field");

    launcher.pressed("shift-tab");
    launcher.pressed("space");
    drawn(&mut launcher);
    launcher.cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.extension_ui_event(
                UiEvent::Render {
                    session: "s-form".into(),
                    ops: json!([
                        { "op": "remove", "parent": 0, "child": 1 },
                        { "op": "create", "id": 50, "$t": "List", "props": {} },
                        { "op": "append", "parent": 0, "child": 50 }
                    ]),
                },
                cx,
            );
        });
    });
    drawn(&mut launcher);
    let (cleared_on_swap, modal_after_swap) = launcher.cx.read(|cx| {
        let v = view.read(cx);
        match v.mode() {
            LauncherMode::Extension(ext) => {
                (ext.form_open_dropdown.is_none(), v.uses_modal_focus())
            }
            _ => (false, true),
        }
    });
    assert!(
        cleared_on_swap && !modal_after_swap,
        "swapping Form -> List while Form.Dropdown is open must clear modal focus"
    );
}

#[gpui::test]
fn form_dropdown_long_list_reveals_on_first_frame_and_supports_paste(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeBrain::new());
    let mut launcher = open_over(cx, brain);
    let view = launcher.view.clone();

    let mut ops = vec![
        json!({ "op": "create", "id": 1, "$t": "Form", "props": {} }),
        json!({ "op": "create", "id": 2, "$t": "Form.Dropdown", "props": {
            "id": "cluster",
            "title": "Cluster",
            "defaultValue": "opt-15"
        }}),
    ];
    for s in 0..3 {
        let sec_id = 10 + s;
        ops.push(json!({ "op": "create", "id": sec_id, "$t": "Form.Dropdown.Section", "props": { "title": format!("Group {s}") } }));
        for i in 0..6 {
            let num = s * 6 + i;
            let item_id = 100 + num;
            ops.push(json!({ "op": "create", "id": item_id, "$t": "Form.Dropdown.Item", "props": {
                "value": format!("opt-{num}"),
                "title": format!("Cluster Option {num}")
            }}));
            ops.push(json!({ "op": "append", "parent": sec_id, "child": item_id }));
        }
        ops.push(json!({ "op": "append", "parent": 2, "child": sec_id }));
    }
    ops.push(json!({ "op": "append", "parent": 1, "child": 2 }));
    ops.push(json!({ "op": "append", "parent": 0, "child": 1 }));

    launcher.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.open_extension(launch("s-long"), window, cx);
            v.extension_ui_event(
                UiEvent::Render {
                    session: "s-long".into(),
                    ops: Value::Array(ops),
                },
                cx,
            );
        });
    });
    drawn(&mut launcher);

    launcher.pressed("space");
    drawn(&mut launcher);

    let y_open = launcher.cx.read(|cx| match view.read(cx).mode() {
        LauncherMode::Extension(ext) => -f32::from(ext.form_dropdown_scroll.offset().y),
        _ => 0.0,
    });
    assert!(
        y_open > 100.0,
        "Frame 1 open with pre-selected option #15 must scroll down immediately (got y={y_open})"
    );

    launcher.pressed("home");
    drawn(&mut launcher);
    let y_home = launcher.cx.read(|cx| match view.read(cx).mode() {
        LauncherMode::Extension(ext) => -f32::from(ext.form_dropdown_scroll.offset().y),
        _ => 999.0,
    });
    assert!(y_home <= 1.0, "Home must scroll back to top (got y={y_home})");

    launcher.pressed("end");
    drawn(&mut launcher);
    let y_end = launcher.cx.read(|cx| match view.read(cx).mode() {
        LauncherMode::Extension(ext) => -f32::from(ext.form_dropdown_scroll.offset().y),
        _ => 0.0,
    });
    assert!(y_end > 100.0, "End must scroll cleanly to bottom (got y={y_end})");

    launcher.cx.update(|_, cx| {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("Option 15\nsecond line".into()));
    });
    launcher.pressed("ctrl-v");
    drawn(&mut launcher);
    let pasted = launcher.cx.read(|cx| match view.read(cx).mode() {
        LauncherMode::Extension(ext) => ext.form_dropdown_filter.clone(),
        _ => String::new(),
    });
    assert_eq!(pasted, "Option 15", "Ctrl+V must paste trimmed first line into dropdown filter");
}

#[gpui::test]
fn detail_markdown_pictures_load_in_paragraphs_and_table_cells(cx: &mut TestAppContext) {
    let brain = Arc::new(FakeBrain::new());
    let tag = "https://cdn.example.com/392.png";
    let cell = "https://cdn.example.com/390.png";
    brain.set_ext_remote_image(tag, tiny_png(), "png");
    brain.set_ext_remote_image(cell, tiny_png(), "png");
    let mut launcher = open_over(cx, brain.clone());
    let markdown = format!(
        "# Infernape\n\n<img src=\"{tag}\" alt=\"392\" width=\"144\" height=\"144\" />\n\n\
         | Chimchar |\n| --- |\n| ![390]({cell}) |\n"
    );

    let view = launcher.view.clone();
    launcher.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.open_extension(launch("s-md"), window, cx);
            v.extension_ui_event(
                UiEvent::Render {
                    session: "s-md".into(),
                    ops: json!([
                        { "op": "create", "id": 1, "$t": "Detail", "props": { "markdown": markdown } },
                        { "op": "append", "parent": 0, "child": 1 }
                    ]),
                },
                cx,
            );
        });
    });
    drawn(&mut launcher);
    drawn(&mut launcher);

    for url in [tag, cell] {
        let fetched = brain
            .calls()
            .into_iter()
            .filter(|c| matches!(c, BrainCall::ExtensionRemoteImage(u) if u == url))
            .count();
        assert_eq!(fetched, 1, "{url} is fetched once");
        let loaded = launcher.cx.read(|cx| match view.read(cx).mode() {
            LauncherMode::Extension(ext) => {
                matches!(ext.remote_images.get(url), Some(AssetSlot::Loaded(_)))
            }
            _ => false,
        });
        assert!(loaded, "{url} is loaded for drawing");
    }
}
