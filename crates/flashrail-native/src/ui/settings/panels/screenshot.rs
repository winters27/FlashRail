//! Screenshot Settings panel: Capture hotkeys (`KeyRecorder`), After-capture
//! behavior, Click-a-window, Editor defaults (Tool, 6 Colour swatches, Badges
//! start at, Stroke width, Filled shapes), and Sharing (Nowhere / Imgur / Custom).

use flashrail_core::preferences::AfterCapture;
use gpui_kit::{div, prelude::*, px, rgb, ClickEvent, Context, Div, Hsla, SharedString};

use crate::ui::guard::guard;
use crate::ui::settings::controls::{
    key_recorder, notice_banner, section, segmented, slider, text_field, toggle, SegmentedOption,
};
use crate::ui::settings::search::RowAnchor;
use crate::ui::settings::SettingsView;

/// KeyRecorder identifier for area screenshot hotkey (`prefs.hotkey.capture`).
pub const KEY_CAPTURE: &str = "screenshot.capture";

/// KeyRecorder identifier for whole-screen hotkey (`prefs.hotkey.capture_screen`).
pub const KEY_CAPTURE_SCREEN: &str = "screenshot.capture_screen";

struct ColourSwatch {
    hex: &'static str,
    rgb: u32,
}

const MARKUP_SWATCHES: [ColourSwatch; 6] = [
    ColourSwatch {
        hex: "#ff3b30",
        rgb: 0xFF3B30,
    },
    ColourSwatch {
        hex: "#ffcc00",
        rgb: 0xFFCC00,
    },
    ColourSwatch {
        hex: "#34c759",
        rgb: 0x34C759,
    },
    ColourSwatch {
        hex: "#0a84ff",
        rgb: 0x0A84FF,
    },
    ColourSwatch {
        hex: "#000000",
        rgb: 0x000000,
    },
    ColourSwatch {
        hex: "#ffffff",
        rgb: 0xFFFFFF,
    },
];

/// Renders the Screenshot panel with all 13 `RowAnchor`s painted cleanly.
pub fn render(
    view: &SettingsView,
    narrow: bool,
    compact: bool,
    cx: &mut Context<SettingsView>,
) -> Div {
    let t = view.tokens;
    let shot = &view.prefs.screenshot;
    let hotkey = &view.prefs.hotkey;

    // -------------------------------------------------------------- Taking one
    let capture_conflict = view
        .conflicts
        .iter()
        .find(|c| {
            !hotkey.capture.is_empty()
                && c.to_ascii_lowercase()
                    .contains(&hotkey.capture.to_ascii_lowercase())
        })
        .cloned()
        .map(SharedString::from);
    let cap_rec = view
        .recording_key()
        .is_some_and(|r| r.key.as_ref() == KEY_CAPTURE);
    let e_cap_start = cx.entity().downgrade();
    let e_cap_cancel = cx.entity().downgrade();
    let e_cap_clear = cx.entity().downgrade();
    let capture_row = view.row_anchor(
        RowAnchor::ScreenshotHotkey,
        "Screenshot hotkey",
        Some("Capture a selected region or window from anywhere in Windows.".into()),
        key_recorder(
            "screenshot-capture",
            &hotkey.capture,
            cap_rec,
            capture_conflict,
            &t,
            move |_, cx| {
                if let Some(v) = e_cap_start.upgrade() {
                    v.update(cx, |view, cx| view.start_recording_key(KEY_CAPTURE, cx));
                }
            },
            Some(Box::new(move |_, cx| {
                if let Some(v) = e_cap_cancel.upgrade() {
                    v.update(cx, |view, cx| view.cancel_recording_key(cx));
                }
            })),
            Some(Box::new(move |_, cx| {
                if let Some(v) = e_cap_clear.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.hotkey.capture.clear(), cx);
                    });
                }
            })),
        )
        .into_any_element(),
        narrow,
        false,
    );

    let capture_screen_conflict = view
        .conflicts
        .iter()
        .find(|c| {
            !hotkey.capture_screen.is_empty()
                && c.to_ascii_lowercase()
                    .contains(&hotkey.capture_screen.to_ascii_lowercase())
        })
        .cloned()
        .map(SharedString::from);
    let scr_rec = view
        .recording_key()
        .is_some_and(|r| r.key.as_ref() == KEY_CAPTURE_SCREEN);
    let e_scr_start = cx.entity().downgrade();
    let e_scr_cancel = cx.entity().downgrade();
    let e_scr_clear = cx.entity().downgrade();
    let capture_screen_row = view.row_anchor(
        RowAnchor::ScreenshotScreenHotkey,
        "Whole screen hotkey",
        Some("Copy every connected monitor at once in a single press.".into()),
        key_recorder(
            "screenshot-capture-screen",
            &hotkey.capture_screen,
            scr_rec,
            capture_screen_conflict,
            &t,
            move |_, cx| {
                if let Some(v) = e_scr_start.upgrade() {
                    v.update(cx, |view, cx| {
                        view.start_recording_key(KEY_CAPTURE_SCREEN, cx)
                    });
                }
            },
            Some(Box::new(move |_, cx| {
                if let Some(v) = e_scr_cancel.upgrade() {
                    v.update(cx, |view, cx| view.cancel_recording_key(cx));
                }
            })),
            Some(Box::new(move |_, cx| {
                if let Some(v) = e_scr_clear.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.hotkey.capture_screen.clear(), cx);
                    });
                }
            })),
        )
        .into_any_element(),
        narrow,
        false,
    );

    let after_val = match shot.after {
        AfterCapture::Edit => "edit",
        AfterCapture::Copy => "copy",
    };
    let after_opts = [
        SegmentedOption {
            value: "edit".into(),
            label: "Open editor".into(),
        },
        SegmentedOption {
            value: "copy".into(),
            label: "Copy straight away".into(),
        },
    ];
    let e_after = cx.entity().downgrade();
    let after_row = view.row_anchor(
        RowAnchor::ScreenshotAfter,
        "Open the editor after taking one",
        Some("Editor lets you draw arrows, boxes, and redactions before copying.".into()),
        segmented(
            "screenshot-after",
            &after_opts,
            after_val,
            false,
            &t,
            move |chosen, _, cx| {
                let after = match chosen.as_ref() {
                    "copy" => AfterCapture::Copy,
                    _ => AfterCapture::Edit,
                };
                if let Some(v) = e_after.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.screenshot.after = after, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let e_click = cx.entity().downgrade();
    let click_win_row = view.row_anchor(
        RowAnchor::ScreenshotClickWindow,
        "Click a window to take it",
        Some(
            "Single-click a highlighted window in the picker instead of dragging around it.".into(),
        ),
        toggle(
            "screenshot-click-window",
            shot.click_a_window,
            false,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_click.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.screenshot.click_a_window = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let taking_section = section(
        "Taking one",
        Some("Global capture shortcuts and post-capture workflow.".into()),
        vec![
            capture_row.into_any_element(),
            capture_screen_row.into_any_element(),
            after_row.into_any_element(),
            click_win_row.into_any_element(),
        ],
        &t,
    );

    // --------------------------------------------------------- Editor defaults
    let tool_opts = [
        SegmentedOption {
            value: "box".into(),
            label: "Box".into(),
        },
        SegmentedOption {
            value: "arrow".into(),
            label: "Arrow".into(),
        },
        SegmentedOption {
            value: "pen".into(),
            label: "Pen".into(),
        },
        SegmentedOption {
            value: "highlight".into(),
            label: "Highlight".into(),
        },
        SegmentedOption {
            value: "hide".into(),
            label: "Hide".into(),
        },
        SegmentedOption {
            value: "step".into(),
            label: "Badge".into(),
        },
    ];
    let e_tool = cx.entity().downgrade();
    let tool_row = view.row_anchor(
        RowAnchor::ScreenshotTool,
        "Tool",
        Some("Markup tool selected automatically when the screenshot editor opens.".into()),
        segmented(
            "screenshot-tool",
            &tool_opts,
            &shot.tool,
            false,
            &t,
            move |chosen, _, cx| {
                if let Some(v) = e_tool.upgrade() {
                    let tool = chosen.to_string();
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.screenshot.tool = tool, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow || compact,
        false,
    );

    let mut swatch_row_el = div().flex().flex_wrap().items_center().gap(px(8.0));
    for (idx, swatch) in MARKUP_SWATCHES.iter().enumerate() {
        let selected = shot.colour.eq_ignore_ascii_case(swatch.hex);
        let hover_key = SharedString::from(format!("screenshot-colour-{idx}"));
        let hovered = view.is_hovered(hover_key.as_ref());
        let hover_clone = hover_key.clone();
        let hex_str = swatch.hex;
        let fill: Hsla = rgb(swatch.rgb).into();

        swatch_row_el = swatch_row_el.child(
            div()
                .id(hover_key)
                .w(px(26.0))
                .h(px(26.0))
                .rounded(px(13.0))
                .p(px(2.0))
                .border_1()
                .border_color(if selected {
                    t.focus_ring
                } else if hovered {
                    t.control_border_lit
                } else {
                    t.control_border
                })
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                    guard("settings screenshot colour hover", || {
                        view.set_hovered(hover_clone.clone(), *over, cx)
                    })
                }))
                .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                    guard("settings screenshot colour pick", || {
                        view.update_prefs(|p| p.screenshot.colour = hex_str.to_string(), cx);
                    })
                }))
                .child(div().size_full().rounded(px(11.0)).bg(fill)),
        );
    }

    let colour_row = view.row_anchor(
        RowAnchor::ScreenshotColour,
        "Colour",
        Some("Default ink colour when opening the markup editor.".into()),
        swatch_row_el.into_any_element(),
        narrow,
        false,
    );

    let e_step = cx.entity().downgrade();
    let step_row = view.row_anchor(
        RowAnchor::ScreenshotStepFrom,
        "Badges start at",
        Some("First number placed by the numbered walkthrough badge tool.".into()),
        slider(
            "screenshot-step-from",
            shot.step_from as f32,
            1.0,
            20.0,
            1.0,
            format!("{}", shot.step_from),
            false,
            None,
            &t,
            move |next, _, cx| {
                let n = next.round().clamp(1.0, 20.0) as u32;
                if let Some(v) = e_step.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.screenshot.step_from = n, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let e_weight = cx.entity().downgrade();
    let weight_row = view.row_anchor(
        RowAnchor::ScreenshotStrokeWidth,
        "Stroke width",
        Some("Default thickness of boxes, arrows, and freehand strokes.".into()),
        slider(
            "screenshot-stroke-width",
            shot.weight as f32,
            1.0,
            12.0,
            1.0,
            format!("{} px", shot.weight),
            false,
            None,
            &t,
            move |next, _, cx| {
                let w = next.round().clamp(1.0, 12.0) as u32;
                if let Some(v) = e_weight.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.screenshot.weight = w, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let e_fill = cx.entity().downgrade();
    let fill_row = crate::ui::settings::controls::row(
        None,
        None,
        None,
        None,
        "Filled shapes",
        Some("Start boxes and ellipses filled solid rather than outlined.".into()),
        toggle(
            "screenshot-filled-shapes",
            shot.fill,
            false,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_fill.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.screenshot.fill = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
        view.reduce_motion,
        false,
        &t,
    );

    let editor_section = section(
        "Editor defaults",
        Some("Starting tool, ink, badge number, and stroke weight.".into()),
        vec![
            tool_row.into_any_element(),
            colour_row.into_any_element(),
            step_row.into_any_element(),
            weight_row.into_any_element(),
            fill_row.into_any_element(),
        ],
        &t,
    );

    // ----------------------------------------------------------------- Sharing
    let provider = shot.upload.provider.as_str();
    let provider_opts = [
        SegmentedOption {
            value: "".into(),
            label: "Nowhere".into(),
        },
        SegmentedOption {
            value: "imgur".into(),
            label: "Imgur".into(),
        },
        SegmentedOption {
            value: "custom".into(),
            label: "Custom".into(),
        },
    ];
    let e_prov = cx.entity().downgrade();
    let upload_to_row = view.row_anchor(
        RowAnchor::ScreenshotUploadTo,
        "Upload to",
        Some("Optional upload target when you explicitly ask for a shareable link. Off by default; never uploads automatically.".into()),
        segmented(
            "screenshot-upload-to",
            &provider_opts,
            provider,
            false,
            &t,
            move |chosen, _, cx| {
                let next = chosen.to_string();
                if let Some(v) = e_prov.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.screenshot.upload.provider = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let is_imgur = provider == "imgur";
    let is_custom = provider == "custom";
    let e_toggle_secret = cx.entity().downgrade();
    let e_save_upload = cx.entity().downgrade();
    let imgur_row = view.row_anchor(
        RowAnchor::ScreenshotImgurClientId,
        "Imgur client ID",
        Some(
            "Sealed with Windows DPAPI before writing to disk. Only used when Upload to is Imgur."
                .into(),
        ),
        div()
            .when(narrow || compact, |this| this.w_full())
            .when(!(narrow || compact), |this| this.w(px(340.0)))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(div().flex_1().min_w_0().w_full().child(text_field(
                "screenshot-imgur-reveal",
                &view.panels.screenshot_imgur_input,
                true,
                !is_imgur,
                Some(view.panels.screenshot_imgur_revealed),
                None,
                &t,
                Some(Box::new(move |window, cx| {
                    if let Some(v) = e_toggle_secret.upgrade() {
                        v.update(cx, |view, cx| {
                            let next = !view.panels.screenshot_imgur_revealed;
                            view.panels.screenshot_imgur_revealed = next;
                            view.panels
                                .screenshot_imgur_input
                                .update(cx, |f, cx| f.set_masked(!next, window, cx));
                            cx.notify();
                        });
                    }
                })),
            )))
            .when(is_imgur && view.panels.screenshot_upload_dirty, |this| {
                this.child(
                    view.panel_button("screenshot-imgur-save", "Save", move |_, cx| {
                        if let Some(v) = e_save_upload.upgrade() {
                            v.update(cx, |view, cx| view.flush_screenshot_upload(cx));
                        }
                    }),
                )
            })
            .into_any_element(),
        narrow || compact,
        !is_imgur,
    );

    let e_save_custom = cx.entity().downgrade();
    let custom_url_row = view.row_anchor(
        RowAnchor::ScreenshotUploadAddress,
        "Upload address",
        Some("POST endpoint receiving the captured PNG file when Upload to is Custom.".into()),
        div()
            .when(narrow || compact, |this| this.w_full())
            .when(!(narrow || compact), |this| this.w(px(340.0)))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(div().flex_1().min_w_0().w_full().child(text_field(
                "screenshot-custom-url",
                &view.panels.screenshot_url_input,
                true,
                !is_custom,
                None,
                view.panels.screenshot_upload_error.clone(),
                &t,
                None,
            )))
            .when(is_custom && view.panels.screenshot_upload_dirty, |this| {
                this.child(
                    view.panel_button("screenshot-custom-save", "Save", move |_, cx| {
                        if let Some(v) = e_save_custom.upgrade() {
                            v.update(cx, |view, cx| view.flush_screenshot_upload(cx));
                        }
                    }),
                )
            })
            .into_any_element(),
        narrow || compact,
        !is_custom,
    );

    let e_save_field = cx.entity().downgrade();
    let custom_field_row = view.row_anchor(
        RowAnchor::ScreenshotUploadFormField,
        "Form field",
        Some("Multipart form field name carrying the image file (e.g. file or image).".into()),
        div()
            .when(narrow || compact, |this| this.w_full())
            .when(!(narrow || compact), |this| this.w(px(300.0)))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(div().flex_1().min_w_0().w_full().child(text_field(
                "screenshot-custom-field",
                &view.panels.screenshot_field_input,
                true,
                !is_custom,
                None,
                None,
                &t,
                None,
            )))
            .when(is_custom && view.panels.screenshot_upload_dirty, |this| {
                this.child(view.panel_button(
                    "screenshot-custom-field-save",
                    "Save",
                    move |_, cx| {
                        if let Some(v) = e_save_field.upgrade() {
                            v.update(cx, |view, cx| view.flush_screenshot_upload(cx));
                        }
                    },
                ))
            })
            .into_any_element(),
        narrow || compact,
        !is_custom,
    );

    let e_save_json = cx.entity().downgrade();
    let custom_json_row = view.row_anchor(
        RowAnchor::ScreenshotUploadJsonPath,
        "JSON path",
        Some("Dotted path to the returned URL inside JSON (e.g. data.link), or blank if the response body is the URL.".into()),
        div()
            .when(narrow || compact, |this| this.w_full())
            .when(!(narrow || compact), |this| this.w(px(300.0)))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(div().flex_1().min_w_0().w_full().child(text_field(
                "screenshot-custom-json",
                &view.panels.screenshot_json_input,
                true,
                !is_custom,
                None,
                None,
                &t,
                None,
            )))
            .when(is_custom && view.panels.screenshot_upload_dirty, |this| {
                this.child(
                    view.panel_button("screenshot-custom-json-save", "Save", move |_, cx| {
                        if let Some(v) = e_save_json.upgrade() {
                            v.update(cx, |view, cx| view.flush_screenshot_upload(cx));
                        }
                    }),
                )
            })
            .into_any_element(),
        narrow || compact,
        !is_custom,
    );

    let sharing_section = section(
        "Sharing",
        Some("Optional image host for shareable links.".into()),
        vec![
            upload_to_row.into_any_element(),
            imgur_row.into_any_element(),
            custom_url_row.into_any_element(),
            custom_field_row.into_any_element(),
            custom_json_row.into_any_element(),
        ],
        &t,
    );

    div()
        .w_full()
        .flex()
        .flex_col()
        .child(div().w_full().pb(px(14.0)).child(notice_banner(
            "Screen capture and the markup overlay are not in the native app yet. Preferences saved here carry over when they arrive.",
            false,
            &t,
        )))
        .child(taking_section)
        .child(editor_section)
        .child(sharing_section)
}
