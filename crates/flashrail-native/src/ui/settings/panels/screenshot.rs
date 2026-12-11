//! Screenshot & Recording Settings panel: Capture workflow, Recording options
//! (with labeled "More recording options" disclosure, async mic discovery, and
//! encoder probe retry), Files & history, Shortcuts (including all 5 extended
//! ShotHotkeys and Print Screen card), Editor defaults (Spectral sliders), and
//! Sharing (Nowhere / Imgur / Custom).

use flashrail_core::file_name::{self, NameFacts};
use flashrail_core::preferences::{
    AfterCapture, AfterCapture3, OutputFrame, RecordArea, RecordEncoder, RecordFormat,
    RecordQuality, RecordSize, SwitchKey,
};
use flashrail_core::record::contract::{EncoderKind, ProbeStatus};
use flashrail_core::system_shortcuts::is_plain_print_screen;
use gpui_kit::{div, prelude::*, px, rgb, ClickEvent, Context, Div, FontWeight, Hsla, SharedString};

use crate::ui::guard::guard;
use crate::ui::settings::controls::{
    disclosure_group, disclosure_row, key_recorder, notice_banner, register_kbd_control, section,
    section_with_footer, segmented, select_trigger, spectral_slider, text_field, toggle,
    top_bevel_shadow, SegmentedOption, SelectOption, CONTROL_RADIUS,
};
use crate::ui::settings::search::RowAnchor;
use crate::ui::settings::tokens::{CONTROL_HEIGHT, ROW_PAD_X, SECTION_RADIUS};
use crate::ui::settings::{PostSaveRefresh, SettingsView};

/// KeyRecorder identifier for area screenshot hotkey (`prefs.hotkey.capture`).
pub const KEY_CAPTURE: &str = "screenshot.capture";

/// KeyRecorder identifier for whole-screen hotkey (`prefs.hotkey.capture_screen`).
pub const KEY_CAPTURE_SCREEN: &str = "screenshot.capture_screen";

/// KeyRecorder identifier for screen recording toggle (`prefs.screenshot.hotkeys.record`).
pub const KEY_RECORD: &str = "screenshot.record";

/// KeyRecorder identifier for capture last region (`prefs.screenshot.hotkeys.last_region`).
pub const KEY_LAST_REGION: &str = "screenshot.last_region";

/// KeyRecorder identifier for extract text OCR (`prefs.screenshot.hotkeys.text`).
pub const KEY_TEXT: &str = "screenshot.text";

/// KeyRecorder identifier for read QR code (`prefs.screenshot.hotkeys.qr`).
pub const KEY_QR: &str = "screenshot.qr";

/// KeyRecorder identifier for scrolling capture (`prefs.screenshot.hotkeys.scroll`).
pub const KEY_SCROLL: &str = "screenshot.scroll";

/// Select dropdown identifier for recording microphone (`prefs.screenshot.record.mic_id`).
pub const SELECT_RECORD_MIC: &str = "screenshot.record_mic";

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

fn conflict_for(view: &SettingsView, key_const: &str, accelerator: &str) -> Option<SharedString> {
    if let Some(note) = view.recorder_note_for(key_const) {
        return Some(note);
    }
    let trimmed = accelerator.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Plain Print Screen conflicts are already explained with live Windows/rival detail
    // in the Print Screen & Snipping Tool band directly below Shortcuts.
    if is_plain_print_screen(trimmed)
        && view.screenshot_print_screen_loaded
        && (view.screenshot_print_screen.windows_takes_print_screen
            || view.screenshot_print_screen.rival.is_some())
    {
        return None;
    }
    view.conflicts
        .iter()
        .any(|c| c.trim().eq_ignore_ascii_case(trimmed))
        .then(|| SharedString::from("Already used by another app"))
}

fn encoder_label(kind: EncoderKind) -> &'static str {
    match kind {
        EncoderKind::H264Nvenc => "NVIDIA NVENC",
        EncoderKind::H264Amf => "AMD AMF",
        EncoderKind::H264Qsv => "Intel Quick Sync",
        EncoderKind::H264Mf => "Media Foundation",
        EncoderKind::Libx264 => "Processor (CPU)",
    }
}

fn hold_line_text(key: &str, tail: &str) -> SharedString {
    let label = SwitchKey::parse(key).name();
    format!("Hold {label} {tail}.").into()
}

/// Renders the expanded Screenshot & Recording panel preserving all 13 legacy
/// `RowAnchor`s plus all expanded Capture, Recording, Files, and Shortcuts rows.
pub fn render(
    view: &SettingsView,
    narrow: bool,
    compact: bool,
    cx: &mut Context<SettingsView>,
) -> Div {
    let t = view.tokens;
    let shot = &view.prefs.screenshot;
    let capture = &shot.capture;
    let rec = &shot.record;
    let hotkey = &view.prefs.hotkey;
    let shot_keys = &shot.hotkeys;
    let is_gif = rec.resolved_format() == RecordFormat::Gif;
    let sound_is_both = rec.sound.trim().eq_ignore_ascii_case("both");

    // ----------------------------------------------------------------- Capture
    let after_mode = shot.after_mode();
    let after_val = match after_mode {
        AfterCapture3::Edit => "edit",
        AfterCapture3::CopyAndEdit => "copy_edit",
        AfterCapture3::CopyOnly => "copy",
    };
    let after_opts = [
        SegmentedOption {
            value: "edit".into(),
            label: "Edit".into(),
        },
        SegmentedOption {
            value: "copy_edit".into(),
            label: "Copy + edit".into(),
        },
        SegmentedOption {
            value: "copy".into(),
            label: "Copy only".into(),
        },
    ];
    let after_hold = hold_line_text(
        &capture.switch_key,
        if after_mode == AfterCapture3::CopyOnly {
            "to open the editor"
        } else {
            "to copy only"
        },
    );
    let e_after = cx.entity().downgrade();
    let after_row = view.row_anchor(
        RowAnchor::ScreenshotAfter,
        "Open the editor after taking one",
        Some(after_hold),
        segmented(
            "screenshot-after",
            &after_opts,
            after_val,
            false,
            &t,
            move |chosen, _, cx| {
                let (after, copy_and_edit) = match chosen.as_ref() {
                    "copy" => (AfterCapture::Copy, false),
                    "copy_edit" => (AfterCapture::Edit, true),
                    _ => (AfterCapture::Edit, false),
                };
                if let Some(v) = e_after.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(
                            |p| {
                                p.screenshot.after = after;
                                p.screenshot.capture.copy_and_edit = copy_and_edit;
                            },
                            cx,
                        );
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let e_close_copy = cx.entity().downgrade();
    let close_after_copy_row = view.row_anchor(
        RowAnchor::ScreenshotCloseAfterCopy,
        "Close the editor after copying",
        Some("Copying is the last step: the editor gets out of the way.".into()),
        toggle(
            "screenshot-close-after-copy",
            capture.close_after_copy,
            false,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_close_copy.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.screenshot.capture.close_after_copy = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let scroll_after_mode = AfterCapture3::parse(&capture.scroll_after_capture);
    let scroll_after_val = scroll_after_mode.name();
    let scroll_after_opts = [
        SegmentedOption {
            value: AfterCapture3::Edit.name().into(),
            label: "Edit".into(),
        },
        SegmentedOption {
            value: AfterCapture3::CopyAndEdit.name().into(),
            label: "Copy + edit".into(),
        },
        SegmentedOption {
            value: AfterCapture3::CopyOnly.name().into(),
            label: "Copy only".into(),
        },
    ];
    let scroll_hold = hold_line_text(
        &capture.scroll_switch_key,
        if scroll_after_mode == AfterCapture3::CopyOnly {
            "to open the editor"
        } else {
            "to copy only"
        },
    );
    let e_scroll_after = cx.entity().downgrade();
    let scroll_after_row = view.row_anchor(
        RowAnchor::ScreenshotScrollAfter,
        "After a scrolling capture",
        Some(scroll_hold),
        segmented(
            "screenshot-scroll-after",
            &scroll_after_opts,
            scroll_after_val,
            false,
            &t,
            move |chosen, _, cx| {
                let next = chosen.to_string();
                if let Some(v) = e_scroll_after.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(
                            |p| p.screenshot.capture.scroll_after_capture = next,
                            cx,
                        );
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

    let e_resize = cx.entity().downgrade();
    let resizable_row = view.row_anchor(
        RowAnchor::ScreenshotResizableSelection,
        "Resize selection before editing",
        Some("Keep handles on screen so you can adjust the area.".into()),
        toggle(
            "screenshot-resizable-selection",
            capture.resizable_selection,
            false,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_resize.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(
                            |p| p.screenshot.capture.resizable_selection = next,
                            cx,
                        );
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let e_cursor = cx.entity().downgrade();
    let cursor_row = view.row_anchor(
        RowAnchor::ScreenshotCaptureCursor,
        "Include the mouse pointer",
        Some("Keep the cursor visible in captured screenshots.".into()),
        toggle(
            "screenshot-capture-cursor",
            capture.capture_cursor,
            false,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_cursor.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.screenshot.capture.capture_cursor = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let frame_val = shot.output_frame().name();
    let frame_opts = [
        SegmentedOption {
            value: OutputFrame::None.name().into(),
            label: "None".into(),
        },
        SegmentedOption {
            value: OutputFrame::Border.name().into(),
            label: "Border".into(),
        },
        SegmentedOption {
            value: OutputFrame::Shadow.name().into(),
            label: "Shadow".into(),
        },
    ];
    let e_frame = cx.entity().downgrade();
    let frame_row = view.row_anchor(
        RowAnchor::ScreenshotOutputFrame,
        "Frame",
        Some("Around images you save or copy.".into()),
        segmented(
            "screenshot-output-frame",
            &frame_opts,
            frame_val,
            false,
            &t,
            move |chosen, _, cx| {
                let next = chosen.to_string();
                if let Some(v) = e_frame.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.screenshot.capture.output_frame = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let e_confirm = cx.entity().downgrade();
    let confirm_close_row = view.row_anchor(
        RowAnchor::ScreenshotConfirmOnClose,
        "Confirm before discarding",
        Some("Ask before Esc or Close throws away unsaved marks.".into()),
        toggle(
            "screenshot-confirm-close",
            capture.confirm_on_close,
            false,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_confirm.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.screenshot.capture.confirm_on_close = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let qr_val = if capture.open_qr_links { "open" } else { "copy" };
    let qr_opts = [
        SegmentedOption {
            value: "copy".into(),
            label: "Copy".into(),
        },
        SegmentedOption {
            value: "open".into(),
            label: "Open in browser".into(),
        },
    ];
    let qr_hold = hold_line_text(
        &capture.qr_switch_key,
        if capture.open_qr_links {
            "to copy links instead"
        } else {
            "to open links instead"
        },
    );
    let e_qr_links = cx.entity().downgrade();
    let qr_links_row = view.row_anchor(
        RowAnchor::ScreenshotQrLinks,
        "Links in QR codes",
        Some(qr_hold),
        segmented(
            "screenshot-qr-links",
            &qr_opts,
            qr_val,
            false,
            &t,
            move |chosen, _, cx| {
                let open = chosen.as_ref() == "open";
                if let Some(v) = e_qr_links.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.screenshot.capture.open_qr_links = open, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let switch_val = SwitchKey::parse(&capture.switch_key).name();
    let switch_opts = [
        SegmentedOption {
            value: "Shift".into(),
            label: "Shift".into(),
        },
        SegmentedOption {
            value: "Ctrl".into(),
            label: "Ctrl".into(),
        },
        SegmentedOption {
            value: "Alt".into(),
            label: "Alt".into(),
        },
    ];
    let e_switch = cx.entity().downgrade();
    let switch_key_row = view.row_anchor(
        RowAnchor::ScreenshotSwitchKey,
        "Switch key",
        Some("Hold while releasing a capture to flip between opening the editor and copying only.".into()),
        segmented(
            "screenshot-switch-key",
            &switch_opts,
            &switch_val,
            false,
            &t,
            move |chosen, _, cx| {
                let next = chosen.to_string();
                if let Some(v) = e_switch.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(
                            |p| {
                                p.screenshot.capture.switch_key = next.clone();
                                p.screenshot.capture.scroll_switch_key = next.clone();
                                p.screenshot.capture.qr_switch_key = next;
                            },
                            cx,
                        );
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let capture_section = section(
        "Capture",
        Some("What goes into a capture and what happens right after.".into()),
        vec![
            after_row.into_any_element(),
            close_after_copy_row.into_any_element(),
            scroll_after_row.into_any_element(),
            click_win_row.into_any_element(),
            resizable_row.into_any_element(),
            cursor_row.into_any_element(),
            frame_row.into_any_element(),
            confirm_close_row.into_any_element(),
            qr_links_row.into_any_element(),
            switch_key_row.into_any_element(),
        ],
        &t,
    );

    // --------------------------------------------------------------- Recording
    let fmt_val = match rec.resolved_format() {
        RecordFormat::Mp4 => "MP4",
        RecordFormat::Mkv => "MKV",
        RecordFormat::Gif => "GIF",
    };
    let fmt_opts = [
        SegmentedOption {
            value: "MP4".into(),
            label: "MP4".into(),
        },
        SegmentedOption {
            value: "MKV".into(),
            label: "MKV".into(),
        },
        SegmentedOption {
            value: "GIF".into(),
            label: "GIF".into(),
        },
    ];
    let e_fmt = cx.entity().downgrade();
    let rec_format_row = view.row_anchor(
        RowAnchor::ScreenshotRecordFormat,
        "Record as",
        Some("Video container or animated GIF.".into()),
        segmented(
            "screenshot-record-format",
            &fmt_opts,
            fmt_val,
            false,
            &t,
            move |chosen, _, cx| {
                let pick = chosen.to_string();
                if let Some(v) = e_fmt.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(
                            |p| match pick.as_str() {
                                "GIF" => {
                                    p.screenshot.record.format = "GIF".to_string();
                                }
                                "MKV" => {
                                    p.screenshot.record.format = "MP4".to_string();
                                    p.screenshot.record.container = "MKV".to_string();
                                }
                                _ => {
                                    p.screenshot.record.format = "MP4".to_string();
                                    p.screenshot.record.container = "MP4".to_string();
                                }
                            },
                            cx,
                        );
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let e_fps = cx.entity().downgrade();
    let rec_fps_control = if is_gif {
        let gif_fps_opts = [
            SegmentedOption {
                value: "10".into(),
                label: "10 fps".into(),
            },
            SegmentedOption {
                value: "15".into(),
                label: "15 fps".into(),
            },
            SegmentedOption {
                value: "20".into(),
                label: "20 fps".into(),
            },
        ];
        let cur = rec.gif_fps.to_string();
        segmented(
            "screenshot-record-gif-fps",
            &gif_fps_opts,
            &cur,
            false,
            &t,
            move |chosen, _, cx| {
                if let Ok(fps) = chosen.parse::<u32>() {
                    if let Some(v) = e_fps.upgrade() {
                        v.update(cx, |view, cx| {
                            view.update_prefs(|p| p.screenshot.record.gif_fps = fps, cx);
                        });
                    }
                }
            },
        )
    } else {
        let video_fps_opts = [
            SegmentedOption {
                value: "30".into(),
                label: "30 fps".into(),
            },
            SegmentedOption {
                value: "60".into(),
                label: "60 fps".into(),
            },
        ];
        let cur = if rec.fps == 30 { "30" } else { "60" };
        segmented(
            "screenshot-record-fps",
            &video_fps_opts,
            cur,
            false,
            &t,
            move |chosen, _, cx| {
                if let Ok(fps) = chosen.parse::<u32>() {
                    if let Some(v) = e_fps.upgrade() {
                        v.update(cx, |view, cx| {
                            view.update_prefs(|p| p.screenshot.record.fps = fps, cx);
                        });
                    }
                }
            },
        )
    };
    let rec_fps_row = view.row_anchor(
        RowAnchor::ScreenshotRecordFps,
        "Frame rate",
        Some(if is_gif {
            "GIF playback frame rate.".into()
        } else {
            "Video capture frame rate.".into()
        }),
        rec_fps_control.into_any_element(),
        narrow,
        false,
    );

    let quality_val = rec.resolved_quality().name();
    let quality_opts = [
        SegmentedOption {
            value: RecordQuality::High.name().into(),
            label: "High".into(),
        },
        SegmentedOption {
            value: RecordQuality::Balanced.name().into(),
            label: "Balanced".into(),
        },
        SegmentedOption {
            value: RecordQuality::Small.name().into(),
            label: "Small".into(),
        },
    ];
    let e_quality = cx.entity().downgrade();
    let rec_quality_row = view.row_anchor(
        RowAnchor::ScreenshotRecordQuality,
        "Quality",
        Some(if is_gif {
            "GIF sets its size by frame rate.".into()
        } else {
            "Visual detail versus file size.".into()
        }),
        segmented(
            "screenshot-record-quality",
            &quality_opts,
            quality_val,
            is_gif,
            &t,
            move |chosen, _, cx| {
                let next = chosen.to_string();
                if let Some(v) = e_quality.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.screenshot.record.quality = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        is_gif,
    );

    let sound_val = match rec.sound.trim().to_ascii_lowercase().as_str() {
        "mic" => "Mic",
        "pc" | "system" => "PC",
        "both" => "Both",
        _ => "None",
    };
    let sound_opts = [
        SegmentedOption {
            value: "None".into(),
            label: "None".into(),
        },
        SegmentedOption {
            value: "Mic".into(),
            label: "Mic".into(),
        },
        SegmentedOption {
            value: "PC".into(),
            label: "PC".into(),
        },
        SegmentedOption {
            value: "Both".into(),
            label: "Both".into(),
        },
    ];
    let e_sound = cx.entity().downgrade();
    let rec_sound_row = view.row_anchor(
        RowAnchor::ScreenshotRecordSound,
        "Sound",
        Some(if is_gif {
            "GIF has no sound.".into()
        } else {
            "Audio sources recorded alongside video.".into()
        }),
        segmented(
            "screenshot-record-sound",
            &sound_opts,
            sound_val,
            is_gif,
            &t,
            move |chosen, _, cx| {
                let next = chosen.to_string();
                if let Some(v) = e_sound.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.screenshot.record.sound = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        is_gif,
    );

    let mics_looking = view.screenshot_mics_loading && view.screenshot_mics.is_none();
    let mics_error = view.screenshot_mics_error.as_deref();
    let mics_devices = view
        .screenshot_mics
        .as_ref()
        .map(|l| l.mics.as_slice())
        .unwrap_or(&[]);
    let mic_missing = !rec.mic_id.trim().is_empty()
        && view.screenshot_mics.is_some()
        && !mics_devices.iter().any(|m| m.id == rec.mic_id);
    let mic_hint: SharedString = if is_gif {
        "GIF has no sound.".into()
    } else if let Some(err) = mics_error.filter(|_| !mics_looking) {
        format!("Couldn't check microphones: {err}").into()
    } else if mic_missing {
        "Not connected, so Windows default is used.".into()
    } else {
        "Used when Sound is Mic or Both.".into()
    };
    let mic_control = if mics_looking {
        div()
            .min_w(px(200.0))
            .h(px(CONTROL_HEIGHT))
            .px(px(9.0))
            .rounded(px(CONTROL_RADIUS))
            .bg(t.control_bg)
            .border_1()
            .border_color(t.control_border)
            .flex()
            .items_center()
            .text_size(px(12.5))
            .text_color(t.text_muted)
            .child("Looking for microphones...")
            .into_any_element()
    } else {
        let default_label = mics_devices
            .iter()
            .find(|m| m.is_default)
            .map(|m| format!("System default ({})", m.name))
            .unwrap_or_else(|| "System default".to_string());
        let current_label = if rec.mic_id.trim().is_empty() {
            default_label.clone()
        } else if let Some(found) = mics_devices.iter().find(|m| m.id == rec.mic_id) {
            found.name.clone()
        } else if !rec.mic_name.trim().is_empty() {
            format!("{} (disconnected)", rec.mic_name)
        } else {
            default_label.clone()
        };
        let mut options = vec![SelectOption {
            value: "".into(),
            label: default_label.into(),
        }];
        for mic in mics_devices {
            options.push(SelectOption {
                value: mic.id.clone().into(),
                label: mic.name.clone().into(),
            });
        }
        let open = view
            .open_select()
            .is_some_and(|o| o.key.as_ref() == SELECT_RECORD_MIC);
        let selected: SharedString = rec.mic_id.clone().into();
        let e_mic = cx.entity().downgrade();
        let trigger = select_trigger(
            "screenshot-record-mic",
            SELECT_RECORD_MIC.into(),
            current_label,
            open,
            is_gif,
            &view.trigger_bounds,
            &t,
            move |_, cx| {
                if let Some(v) = e_mic.upgrade() {
                    let opts = options.clone();
                    let sel = selected.clone();
                    v.update(cx, |view, cx| {
                        view.toggle_select(SELECT_RECORD_MIC.into(), opts, sel, cx);
                    });
                }
            },
        );
        if mics_error.is_some() && !is_gif {
            let e_retry_mics = cx.entity().downgrade();
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.0))
                .child(view.panel_button(
                    "screenshot-mics-retry",
                    "Try again",
                    move |_, cx| {
                        if let Some(v) = e_retry_mics.upgrade() {
                            v.update(cx, |view, cx| view.retry_screenshot_mics(cx));
                        }
                    },
                ))
                .child(trigger)
                .into_any_element()
        } else {
            trigger.into_any_element()
        }
    };
    let rec_mic_row = view.row_anchor(
        RowAnchor::ScreenshotRecordMic,
        "Microphone",
        Some(mic_hint),
        mic_control,
        narrow,
        is_gif,
    );

    let e_more = cx.entity().downgrade();
    let more_disclosure = disclosure_row(
        "screenshot-more-recording",
        "More recording options",
        Some("Resolution, countdown, click rings, capture area, encoder, sound quality, tracks, cursor, and GIF width.".into()),
        view.screenshot_more_recording_open,
        &t,
        move |_, cx| {
            if let Some(v) = e_more.upgrade() {
                v.update(cx, |view, cx| view.toggle_screenshot_more_recording(cx));
            }
        },
    );

    let mut recording_rows = Vec::new();
    if view.screenshot_recording_active {
        recording_rows.push(
            div()
                .w_full()
                .px(px(14.0))
                .py(px(8.0))
                .child(notice_banner(
                    "Changes apply to the next recording.",
                    false,
                    &t,
                ))
                .into_any_element(),
        );
    }
    recording_rows.push(rec_format_row.into_any_element());
    recording_rows.push(rec_fps_row.into_any_element());
    recording_rows.push(rec_quality_row.into_any_element());
    recording_rows.push(rec_sound_row.into_any_element());
    recording_rows.push(rec_mic_row.into_any_element());
    recording_rows.push(more_disclosure.into_any_element());

    if view.screenshot_more_recording_open {
        let size_val = rec.resolved_size().name();
        let size_opts = [
            SegmentedOption {
                value: RecordSize::Source.name().into(),
                label: "Source".into(),
            },
            SegmentedOption {
                value: RecordSize::P1440.name().into(),
                label: "1440p".into(),
            },
            SegmentedOption {
                value: RecordSize::P1080.name().into(),
                label: "1080p".into(),
            },
            SegmentedOption {
                value: RecordSize::P720.name().into(),
                label: "720p".into(),
            },
        ];
        let e_size = cx.entity().downgrade();
        let rec_size_row = view.row_anchor(
            RowAnchor::ScreenshotRecordResolution,
            "Resolution",
            Some("Larger screens are scaled down, never up.".into()),
            segmented(
                "screenshot-record-size",
                &size_opts,
                size_val,
                false,
                &t,
                move |chosen, _, cx| {
                    let next = chosen.to_string();
                    if let Some(v) = e_size.upgrade() {
                        v.update(cx, |view, cx| {
                            view.update_prefs(|p| p.screenshot.record.size = next, cx);
                        });
                    }
                },
            )
            .into_any_element(),
            narrow,
            false,
        );

        let cd_val = match rec.countdown_seconds {
            3 => "3",
            5 => "5",
            _ => "0",
        };
        let cd_opts = [
            SegmentedOption {
                value: "0".into(),
                label: "Off".into(),
            },
            SegmentedOption {
                value: "3".into(),
                label: "3 s".into(),
            },
            SegmentedOption {
                value: "5".into(),
                label: "5 s".into(),
            },
        ];
        let e_cd = cx.entity().downgrade();
        let rec_cd_row = view.row_anchor(
            RowAnchor::ScreenshotRecordCountdown,
            "Countdown",
            Some("Esc cancels it, and the count stays out of the clip.".into()),
            segmented(
                "screenshot-record-countdown",
                &cd_opts,
                cd_val,
                false,
                &t,
                move |chosen, _, cx| {
                    if let Ok(secs) = chosen.parse::<u32>() {
                        if let Some(v) = e_cd.upgrade() {
                            v.update(cx, |view, cx| {
                                view.update_prefs(
                                    |p| p.screenshot.record.countdown_seconds = secs,
                                    cx,
                                );
                            });
                        }
                    }
                },
            )
            .into_any_element(),
            narrow,
            false,
        );

        let e_clicks = cx.entity().downgrade();
        let rec_clicks_row = view.row_anchor(
            RowAnchor::ScreenshotRecordShowClicks,
            "Highlight clicks",
            Some("A ring shows where you click.".into()),
            toggle(
                "screenshot-record-clicks",
                rec.show_clicks,
                false,
                &t,
                move |next, _, cx| {
                    if let Some(v) = e_clicks.upgrade() {
                        v.update(cx, |view, cx| {
                            view.update_prefs(|p| p.screenshot.record.show_clicks = next, cx);
                        });
                    }
                },
            )
            .into_any_element(),
            narrow,
            false,
        );

        let area_val = rec.resolved_area().name();
        let area_opts = [
            SegmentedOption {
                value: RecordArea::Monitor.name().into(),
                label: "This monitor".into(),
            },
            SegmentedOption {
                value: RecordArea::All.name().into(),
                label: "All monitors".into(),
            },
        ];
        let area_hint = if rec.resolved_area() == RecordArea::All {
            "Enter in the record picker records every monitor."
        } else {
            "Enter in the record picker records the pointer's monitor."
        };
        let e_area = cx.entity().downgrade();
        let rec_area_row = view.row_anchor(
            RowAnchor::ScreenshotRecordArea,
            "Capture area",
            Some(area_hint.into()),
            segmented(
                "screenshot-record-area",
                &area_opts,
                area_val,
                false,
                &t,
                move |chosen, _, cx| {
                    let next = chosen.to_string();
                    if let Some(v) = e_area.upgrade() {
                        v.update(cx, |view, cx| {
                            view.update_prefs(|p| p.screenshot.record.area = next, cx);
                        });
                    }
                },
            )
            .into_any_element(),
            narrow,
            false,
        );

        let enc_val = rec.resolved_encoder().name();
        let enc_opts = [
            SegmentedOption {
                value: RecordEncoder::Auto.name().into(),
                label: "Auto".into(),
            },
            SegmentedOption {
                value: RecordEncoder::Gpu.name().into(),
                label: "Graphics card".into(),
            },
            SegmentedOption {
                value: RecordEncoder::Cpu.name().into(),
                label: "Processor".into(),
            },
        ];
        let probe_failed = !view.screenshot_probing
            && view
                .screenshot_probe_result
                .as_ref()
                .is_some_and(|p| p.status == ProbeStatus::Failed);
        let offer_retry = probe_failed && rec.resolved_encoder() != RecordEncoder::Cpu;
        let enc_hint: SharedString = if rec.resolved_encoder() == RecordEncoder::Cpu {
            "Using processor (CPU).".into()
        } else if view.screenshot_probing {
            "Checking graphics card encoders...".into()
        } else if let Some(ref res) = view.screenshot_probe_result {
            if res.status == ProbeStatus::Failed {
                "Graphics card encoder could not be verified. Using processor fallback.".into()
            } else {
                format!("Ready: {}.", encoder_label(res.encoder)).into()
            }
        } else {
            "Automatically picks the fastest verified encoder.".into()
        };
        let e_enc = cx.entity().downgrade();
        let e_retry = cx.entity().downgrade();
        let enc_control = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .when(offer_retry, |this| {
                this.child(view.panel_button(
                    "screenshot-probe-retry",
                    "Try again",
                    move |_, cx| {
                        if let Some(v) = e_retry.upgrade() {
                            v.update(cx, |view, cx| view.retry_screenshot_encoder_probe(cx));
                        }
                    },
                ))
            })
            .child(segmented(
                "screenshot-record-encoder",
                &enc_opts,
                enc_val,
                false,
                &t,
                move |chosen, _, cx| {
                    let next = chosen.to_string();
                    if let Some(v) = e_enc.upgrade() {
                        v.update(cx, |view, cx| {
                            view.update_prefs(|p| p.screenshot.record.encoder = next, cx);
                        });
                    }
                },
            ));
        let rec_encoder_row = view.row_anchor(
            RowAnchor::ScreenshotRecordEncoder,
            "Encoder",
            Some(enc_hint),
            enc_control.into_any_element(),
            narrow || compact,
            false,
        );

        let kbps_val = match rec.audio_kbps {
            128 => "128",
            256 => "256",
            _ => "160",
        };
        let kbps_opts = [
            SegmentedOption {
                value: "128".into(),
                label: "128 kbps".into(),
            },
            SegmentedOption {
                value: "160".into(),
                label: "160 kbps".into(),
            },
            SegmentedOption {
                value: "256".into(),
                label: "256 kbps".into(),
            },
        ];
        let e_kbps = cx.entity().downgrade();
        let rec_kbps_row = view.row_anchor(
            RowAnchor::ScreenshotRecordAudioKbps,
            "Sound quality",
            Some(if is_gif {
                "GIF has no sound.".into()
            } else {
                "AAC audio bitrate for recorded tracks.".into()
            }),
            segmented(
                "screenshot-record-kbps",
                &kbps_opts,
                kbps_val,
                is_gif,
                &t,
                move |chosen, _, cx| {
                    if let Ok(kbps) = chosen.parse::<u32>() {
                        if let Some(v) = e_kbps.upgrade() {
                            v.update(cx, |view, cx| {
                                view.update_prefs(|p| p.screenshot.record.audio_kbps = kbps, cx);
                            });
                        }
                    }
                },
            )
            .into_any_element(),
            narrow,
            is_gif,
        );

        let tracks_disabled = is_gif || !sound_is_both;
        let tracks_hint = if is_gif {
            "GIF has no sound."
        } else if !sound_is_both {
            "Needs Sound set to Both."
        } else {
            "Saves the mix, the mic, and PC sound as separate tracks."
        };
        let e_tracks = cx.entity().downgrade();
        let rec_tracks_row = view.row_anchor(
            RowAnchor::ScreenshotRecordSeparateTracks,
            "Separate tracks",
            Some(tracks_hint.into()),
            toggle(
                "screenshot-record-tracks",
                rec.separate_tracks,
                tracks_disabled,
                &t,
                move |next, _, cx| {
                    if let Some(v) = e_tracks.upgrade() {
                        v.update(cx, |view, cx| {
                            view.update_prefs(|p| p.screenshot.record.separate_tracks = next, cx);
                        });
                    }
                },
            )
            .into_any_element(),
            narrow,
            tracks_disabled,
        );

        let e_rec_cursor = cx.entity().downgrade();
        let rec_cursor_row = view.row_anchor(
            RowAnchor::ScreenshotRecordCursor,
            "Include cursor in recording",
            Some("Show the mouse pointer in screen recordings.".into()),
            toggle(
                "screenshot-record-cursor",
                rec.show_cursor,
                false,
                &t,
                move |next, _, cx| {
                    if let Some(v) = e_rec_cursor.upgrade() {
                        v.update(cx, |view, cx| {
                            view.update_prefs(|p| p.screenshot.record.show_cursor = next, cx);
                        });
                    }
                },
            )
            .into_any_element(),
            narrow,
            false,
        );

        let gif_w_val = match rec.gif_width {
            640 => "640",
            960 => "960",
            1280 => "1280",
            _ => "0",
        };
        let gif_w_opts = [
            SegmentedOption {
                value: "640".into(),
                label: "640".into(),
            },
            SegmentedOption {
                value: "960".into(),
                label: "960".into(),
            },
            SegmentedOption {
                value: "1280".into(),
                label: "1280".into(),
            },
            SegmentedOption {
                value: "0".into(),
                label: "Source".into(),
            },
        ];
        let e_gif_w = cx.entity().downgrade();
        let rec_gif_w_row = view.row_anchor(
            RowAnchor::ScreenshotRecordGifWidth,
            "GIF width",
            Some(if is_gif {
                "Maximum pixel width for recorded GIFs.".into()
            } else {
                "Applies when Record as is GIF.".into()
            }),
            segmented(
                "screenshot-record-gif-width",
                &gif_w_opts,
                gif_w_val,
                !is_gif,
                &t,
                move |chosen, _, cx| {
                    if let Ok(w) = chosen.parse::<u32>() {
                        if let Some(v) = e_gif_w.upgrade() {
                            v.update(cx, |view, cx| {
                                view.update_prefs(|p| p.screenshot.record.gif_width = w, cx);
                            });
                        }
                    }
                },
            )
            .into_any_element(),
            narrow,
            !is_gif,
        );

        let more_rows = vec![
            rec_size_row.into_any_element(),
            rec_cd_row.into_any_element(),
            rec_clicks_row.into_any_element(),
            rec_area_row.into_any_element(),
            rec_encoder_row.into_any_element(),
            rec_kbps_row.into_any_element(),
            rec_tracks_row.into_any_element(),
            rec_cursor_row.into_any_element(),
            rec_gif_w_row.into_any_element(),
        ];
        recording_rows.push(disclosure_group(more_rows, &t).into_any_element());
    }

    let recording_section = section(
        "Recording",
        Some("How screen videos and GIFs are recorded.".into()),
        recording_rows,
        &t,
    );

    // ------------------------------------------------------------------- Files
    let shots_path = if shot.folders.save_directory.trim().is_empty() {
        if view.screenshot_default_folder.is_empty() {
            "Pictures\\FlashRail (default)".to_string()
        } else {
            view.screenshot_default_folder.clone()
        }
    } else {
        shot.folders.save_directory.clone()
    };
    let shots_custom = !shot.folders.save_directory.trim().is_empty();
    let e_browse_shots = cx.entity().downgrade();
    let e_reset_shots = cx.entity().downgrade();
    let shots_folder_row = view.row_anchor(
        RowAnchor::ScreenshotFolder,
        "Screenshots folder",
        Some(shots_path.into()),
        div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .when(shots_custom, |this| {
                this.child(view.panel_button(
                    "screenshot-folder-reset",
                    "Default",
                    move |_, cx| {
                        if let Some(v) = e_reset_shots.upgrade() {
                            v.update(cx, |view, cx| {
                                view.update_prefs(
                                    |p| p.screenshot.folders.save_directory.clear(),
                                    cx,
                                );
                            });
                        }
                    },
                ))
            })
            .child(view.panel_button(
                "screenshot-folder-browse",
                "Browse...",
                move |_, cx| {
                    if let Some(v) = e_browse_shots.upgrade() {
                        v.update(cx, |view, cx| view.browse_screenshot_folder(false, cx));
                    }
                },
            ))
            .into_any_element(),
        narrow,
        false,
    );

    let preset_idx = file_name::preset_index(&capture.file_name_pattern).unwrap_or(0);
    let fname_val = match preset_idx {
        1 => "date",
        2 => "app_date",
        _ => "default",
    };
    let fname_opts = [
        SegmentedOption {
            value: "default".into(),
            label: "FlashRail".into(),
        },
        SegmentedOption {
            value: "date".into(),
            label: "Date".into(),
        },
        SegmentedOption {
            value: "app_date".into(),
            label: "App + date".into(),
        },
    ];
    let mut sample_facts = NameFacts::now(1280, 720);
    sample_facts.app = "Chrome".to_string();
    sample_facts.title = "Notes".to_string();
    let sample_name = file_name::render(&capture.file_name_pattern, &sample_facts);
    let e_fname = cx.entity().downgrade();
    let file_names_row = view.row_anchor(
        RowAnchor::ScreenshotFileNames,
        "File names",
        Some(format!("Next: {sample_name}.png").into()),
        segmented(
            "screenshot-file-names",
            &fname_opts,
            fname_val,
            false,
            &t,
            move |chosen, _, cx| {
                let pattern = match chosen.as_ref() {
                    "date" => file_name::PRESETS[1].1,
                    "app_date" => file_name::PRESETS[2].1,
                    _ => file_name::PRESETS[0].1,
                }
                .to_string();
                if let Some(v) = e_fname.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.screenshot.capture.file_name_pattern = pattern, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let recs_path = if shot.folders.recordings_directory.trim().is_empty() {
        if view.screenshot_recordings_default_folder.is_empty() {
            "Videos\\FlashRail (default)".to_string()
        } else {
            view.screenshot_recordings_default_folder.clone()
        }
    } else {
        shot.folders.recordings_directory.clone()
    };
    let recs_custom = !shot.folders.recordings_directory.trim().is_empty();
    let e_browse_recs = cx.entity().downgrade();
    let e_reset_recs = cx.entity().downgrade();
    let recs_folder_row = view.row_anchor(
        RowAnchor::ScreenshotRecordingsFolder,
        "Recordings folder",
        Some(recs_path.into()),
        div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .when(recs_custom, |this| {
                this.child(view.panel_button(
                    "screenshot-recordings-folder-reset",
                    "Default",
                    move |_, cx| {
                        if let Some(v) = e_reset_recs.upgrade() {
                            v.update(cx, |view, cx| {
                                view.update_prefs(
                                    |p| p.screenshot.folders.recordings_directory.clear(),
                                    cx,
                                );
                            });
                        }
                    },
                ))
            })
            .child(view.panel_button(
                "screenshot-recordings-folder-browse",
                "Browse...",
                move |_, cx| {
                    if let Some(v) = e_browse_recs.upgrade() {
                        v.update(cx, |view, cx| view.browse_screenshot_folder(true, cx));
                    }
                },
            ))
            .into_any_element(),
        narrow,
        false,
    );

    let e_keep_recent = cx.entity().downgrade();
    let keep_recent_row = view.row_anchor(
        RowAnchor::ScreenshotKeepRecent,
        "Keep the last 10 captures",
        Some("For the tray's Recent list. Turning off wipes stored captures immediately.".into()),
        toggle(
            "screenshot-keep-recent",
            capture.keep_recent,
            false,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_keep_recent.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.screenshot.capture.keep_recent = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let files_section = section(
        "Files",
        Some("Where captures and recordings are saved, and what they are called.".into()),
        vec![
            shots_folder_row.into_any_element(),
            file_names_row.into_any_element(),
            recs_folder_row.into_any_element(),
            keep_recent_row.into_any_element(),
        ],
        &t,
    );

    // --------------------------------------------------------------- Shortcuts
    let hotkey_row = |anchor: RowAnchor,
                      title: &'static str,
                      hint: &'static str,
                      id_prefix: &'static str,
                      key_const: &'static str,
                      accel: &str,
                      clear_fn: fn(&mut flashrail_core::preferences::Preferences)| {
        let conflict = conflict_for(view, key_const, accel);
        let rec_active = view
            .recording_key()
            .is_some_and(|r| r.key.as_ref() == key_const);
        let e_start = cx.entity().downgrade();
        let e_cancel = cx.entity().downgrade();
        let e_clear = cx.entity().downgrade();
        view.row_anchor(
            anchor,
            title,
            Some(hint.into()),
            key_recorder(
                id_prefix,
                accel,
                rec_active,
                conflict,
                &t,
                move |_, cx| {
                    if let Some(v) = e_start.upgrade() {
                        v.update(cx, |view, cx| view.start_recording_key(key_const, cx));
                    }
                },
                Some(Box::new(move |_, cx| {
                    if let Some(v) = e_cancel.upgrade() {
                        v.update(cx, |view, cx| view.cancel_recording_key(cx));
                    }
                })),
                Some(Box::new(move |_, cx| {
                    if let Some(v) = e_clear.upgrade() {
                        v.update(cx, |view, cx| {
                            view.clear_recorder_note_for(key_const);
                            view.status_note = Some("Shortcut cleared".into());
                            view.update_prefs_and_refresh(
                                clear_fn,
                                PostSaveRefresh::Shortcuts,
                                cx,
                            );
                        });
                    }
                })),
            )
            .into_any_element(),
            narrow,
            false,
        )
    };

    let capture_row = hotkey_row(
        RowAnchor::ScreenshotHotkey,
        "Screenshot hotkey",
        "Capture a selected region or window from anywhere in Windows.",
        "screenshot-capture",
        KEY_CAPTURE,
        &hotkey.capture,
        |p| p.hotkey.capture.clear(),
    );
    let capture_screen_row = hotkey_row(
        RowAnchor::ScreenshotScreenHotkey,
        "Whole screen hotkey",
        "Copy every connected monitor at once in a single press.",
        "screenshot-capture-screen",
        KEY_CAPTURE_SCREEN,
        &hotkey.capture_screen,
        |p| p.hotkey.capture_screen.clear(),
    );
    let record_key_row = hotkey_row(
        RowAnchor::ScreenshotRecordHotkey,
        "Record screen hotkey",
        "Start a screen recording or stop the active recording.",
        "screenshot-record-key",
        KEY_RECORD,
        &shot_keys.record,
        |p| p.screenshot.hotkeys.record.clear(),
    );
    let last_region_key_row = hotkey_row(
        RowAnchor::ScreenshotLastRegionHotkey,
        "Capture last region hotkey",
        "Take the previously selected screen area again immediately.",
        "screenshot-last-region-key",
        KEY_LAST_REGION,
        &shot_keys.last_region,
        |p| p.screenshot.hotkeys.last_region.clear(),
    );
    let text_key_row = hotkey_row(
        RowAnchor::ScreenshotTextHotkey,
        "Extract text hotkey",
        "Select any screen region and copy its text with OCR.",
        "screenshot-text-key",
        KEY_TEXT,
        &shot_keys.text,
        |p| p.screenshot.hotkeys.text.clear(),
    );
    let qr_key_row = hotkey_row(
        RowAnchor::ScreenshotQrHotkey,
        "Read QR code hotkey",
        "Select a QR code on screen to copy or open its payload.",
        "screenshot-qr-key",
        KEY_QR,
        &shot_keys.qr,
        |p| p.screenshot.hotkeys.qr.clear(),
    );
    let scroll_key_row = hotkey_row(
        RowAnchor::ScreenshotScrollHotkey,
        "Scrolling capture hotkey",
        "Select a tall scrollable region to stitch into one image.",
        "screenshot-scroll-key",
        KEY_SCROLL,
        &shot_keys.scroll,
        |p| p.screenshot.hotkeys.scroll.clear(),
    );

    let mut shortcut_rows = vec![
        capture_row.into_any_element(),
        capture_screen_row.into_any_element(),
        record_key_row.into_any_element(),
        last_region_key_row.into_any_element(),
        text_key_row.into_any_element(),
        qr_key_row.into_any_element(),
        scroll_key_row.into_any_element(),
    ];

    let uses_print_screen = [
        hotkey.capture.as_str(),
        hotkey.capture_screen.as_str(),
        shot_keys.record.as_str(),
        shot_keys.last_region.as_str(),
        shot_keys.text.as_str(),
        shot_keys.qr.as_str(),
        shot_keys.scroll.as_str(),
    ]
    .into_iter()
    .any(is_plain_print_screen);

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum CardTone {
        Healthy,
        Info,
        Warning,
        Danger,
    }

    let ps = &view.screenshot_print_screen;
    let ps_loaded = view.screenshot_print_screen_loaded;
    let ps_err = view.screenshot_print_screen_error.as_ref();
    let (ps_detail, ps_detail_color, ps_tone): (String, Hsla, CardTone) = if !ps_loaded {
        (
            "Checking Windows Print Screen setting...".to_string(),
            t.text_secondary,
            if ps_err.is_some() {
                CardTone::Danger
            } else {
                CardTone::Info
            },
        )
    } else if uses_print_screen {
        match (ps.windows_takes_print_screen, ps.rival.as_deref()) {
            (true, Some(rival)) => (
                format!(
                    "Windows and {rival} both want Print Screen. Turn off \"{}\".",
                    ps.switch_name
                ),
                t.warning_text,
                if ps_err.is_some() {
                    CardTone::Danger
                } else {
                    CardTone::Warning
                },
            ),
            (true, None) => (
                format!(
                    "Windows opens the Snipping Tool. Turn off \"{}\".",
                    ps.switch_name
                ),
                t.warning_text,
                if ps_err.is_some() {
                    CardTone::Danger
                } else {
                    CardTone::Warning
                },
            ),
            (false, Some(rival)) => (
                format!(
                    "{rival} is running and wants Print Screen too. Quit it or change its shortcut to use FlashRail's."
                ),
                t.warning_text,
                if ps_err.is_some() {
                    CardTone::Danger
                } else {
                    CardTone::Warning
                },
            ),
            (false, None) => (
                format!(
                    "FlashRail has Print Screen. \"{}\" is off.",
                    ps.switch_name
                ),
                t.text_secondary,
                if ps_err.is_some() {
                    CardTone::Danger
                } else {
                    CardTone::Healthy
                },
            ),
        }
    } else {
        match (ps.windows_takes_print_screen, ps.rival.as_deref()) {
            (true, None) => (
                format!(
                    "Press Print Screen in any shortcut above or use the button below, then turn off \"{}\".",
                    ps.switch_name
                ),
                t.text_secondary,
                if ps_err.is_some() {
                    CardTone::Danger
                } else {
                    CardTone::Info
                },
            ),
            (true, Some(rival)) => (
                format!(
                    "{rival} is running and \"{}\" is on. Press Print Screen above or use the button below, then turn off the Windows switch.",
                    ps.switch_name
                ),
                t.warning_text,
                if ps_err.is_some() {
                    CardTone::Danger
                } else {
                    CardTone::Warning
                },
            ),
            (false, Some(rival)) => (
                format!(
                    "{rival} is running and may use Print Screen. Press Print Screen above or use the button below."
                ),
                t.warning_text,
                if ps_err.is_some() {
                    CardTone::Danger
                } else {
                    CardTone::Warning
                },
            ),
            (false, None) => (
                "Windows Snipping Tool is off. Press Print Screen in any shortcut above, or set Screenshot hotkey below."
                    .to_string(),
                t.text_secondary,
                if ps_err.is_some() {
                    CardTone::Danger
                } else {
                    CardTone::Info
                },
            ),
        }
    };

    let (band_bg, dot_color) = match ps_tone {
        CardTone::Healthy => (t.disclosure_bg, t.success_accent),
        CardTone::Info => (t.disclosure_bg, t.info_dot),
        CardTone::Warning => (t.warning_fill, t.warning_accent),
        CardTone::Danger => (t.danger_fill, t.danger_accent),
    };

    // Fixed left-aligned bottom action row so "Open Windows Settings" never teleports
    // across the band when toggling Print Screen on or off, with genuine surface lift
    // off the recessed well on both Dark and Frost Light.
    let mut ps_actions = div()
        .w_full()
        .pt(px(4.0))
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(8.0));
    if !uses_print_screen {
        let e_use_prtsc = cx.entity().downgrade();
        let use_cb = std::rc::Rc::new(move |_window: &mut gpui_kit::Window, cx: &mut gpui_kit::App| {
            if let Some(v) = e_use_prtsc.upgrade() {
                v.update(cx, |view, cx| view.use_print_screen_for_capture(cx));
            }
        });
        let use_kbd = use_cb.clone();
        let kbd_focused = register_kbd_control(Some(use_kbd), None);
        let primary_bg = if t.light { t.nav_pill } else { t.accent };
        let primary_fg: Hsla = if t.light { t.section_bg } else { t.accent_text };
        let mut btn = div()
            .id("screenshot-use-printscreen")
            .h(px(CONTROL_HEIGHT))
            .px(px(12.0))
            .rounded(px(CONTROL_RADIUS))
            .bg(primary_bg)
            .text_size(px(12.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(primary_fg)
            .cursor_pointer()
            .flex()
            .items_center()
            .on_click(move |_: &ClickEvent, window, cx| {
                guard("settings use print screen click", || use_cb(window, cx))
            })
            .child("Set Screenshot to Print Screen");
        if kbd_focused {
            btn = btn.shadow(crate::ui::settings::controls::focus_ring_shadows(&t));
        }
        ps_actions = ps_actions.child(btn);
    }
    {
        let e_open_win = cx.entity().downgrade();
        let open_cb =
            std::rc::Rc::new(move |_window: &mut gpui_kit::Window, cx: &mut gpui_kit::App| {
                if let Some(v) = e_open_win.upgrade() {
                    v.update(cx, |view, cx| view.open_windows_print_screen_settings(cx));
                }
            });
        let open_kbd = open_cb.clone();
        let kbd_focused = register_kbd_control(Some(open_kbd), None);
        // Lifted fill off the recessed footer band on both Frost Light (#FFFFFF on #F6F7F9)
        // and Dark (#27272E on #1B1B20).
        let sec_bg = if t.light { t.section_bg } else { t.control_bg };
        let mut shadows = vec![top_bevel_shadow(t.top_bevel)];
        if kbd_focused {
            shadows.extend(crate::ui::settings::controls::focus_ring_shadows(&t));
        }
        let open_btn = div()
            .id("screenshot-open-win-settings")
            .h(px(CONTROL_HEIGHT))
            .px(px(11.0))
            .rounded(px(CONTROL_RADIUS))
            .bg(sec_bg)
            .border_1()
            .border_color(t.control_border)
            .shadow(shadows)
            .text_size(px(12.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.text_primary)
            .cursor_pointer()
            .flex()
            .items_center()
            .on_click(move |_: &ClickEvent, window, cx| {
                guard("settings open windows print screen click", || {
                    open_cb(window, cx)
                })
            })
            .child("Open Windows Settings");
        ps_actions = ps_actions.child(open_btn);
    }

    let print_screen_band = div()
        .id("screenshot-print-screen-card")
        .w_full()
        .px(px(ROW_PAD_X))
        .pt(px(10.0))
        .pb(px(16.0))
        .bg(band_bg)
        .rounded_b(px(SECTION_RADIUS - 1.0))
        .border_t_1()
        .border_color(t.row_hairline)
        .flex()
        .flex_col()
        .items_start()
        .gap(px(4.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(7.0))
                .child(
                    div()
                        .w(px(7.0))
                        .h(px(7.0))
                        .rounded(px(4.0))
                        .bg(dot_color)
                        .flex_shrink_0(),
                )
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text_primary)
                        .child("Print Screen and the Snipping Tool"),
                ),
        )
        .child(
            div()
                .w_full()
                .text_size(px(12.0))
                .line_height(px(17.0))
                .text_color(ps_detail_color)
                .child(ps_detail),
        )
        .when_some(ps_err.cloned(), |d, err| {
            d.child(
                div()
                    .w_full()
                    .text_size(px(11.5))
                    .line_height(px(16.0))
                    .text_color(t.danger_text)
                    .child(err),
            )
        })
        .child(
            div()
                .text_size(px(11.5))
                .line_height(px(16.0))
                .text_color(t.text_muted)
                .child(format!("Windows Settings > {}", ps.page_path)),
        )
        .child(ps_actions);
    let shortcuts_section = section_with_footer(
        "Shortcuts",
        Some("Global keys that work from anywhere while FlashRail runs.".into()),
        shortcut_rows,
        print_screen_band.into_any_element(),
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
        Some("Starting markup tool when the screenshot editor opens.".into()),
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
                        view.update_prefs(
                            |p| {
                                p.screenshot.tool = tool.clone();
                                p.screenshot.capture.last_tool =
                                    flashrail_core::markup::Tool::from_pref(&tool)
                                        .name()
                                        .to_owned();
                            },
                            cx,
                        );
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
                        view.update_prefs(
                            |p| {
                                p.screenshot.colour = hex_str.to_string();
                                if let Some(rgba) = flashrail_core::markup::Rgba::from_hex(hex_str) {
                                    let argb = rgba.to_argb();
                                    for (name, style) in &mut p.screenshot.capture.tool_styles {
                                        if name != "Marker" {
                                            style.color_argb = argb;
                                        }
                                    }
                                }
                            },
                            cx,
                        );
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
        spectral_slider(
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
                        view.update_prefs(
                            |p| {
                                p.screenshot.step_from = n;
                                p.screenshot.step_start = n;
                            },
                            cx,
                        );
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
        spectral_slider(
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
                        view.update_prefs(
                            |p| {
                                p.screenshot.weight = w;
                                for (name, style) in &mut p.screenshot.capture.tool_styles {
                                    if name != "Marker" {
                                        style.thickness = w as f32;
                                    }
                                }
                            },
                            cx,
                        );
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let editor_section = section(
        "Editor defaults",
        Some("Starting tool, ink, badge number, and stroke weight.".into()),
        vec![
            tool_row.into_any_element(),
            colour_row.into_any_element(),
            step_row.into_any_element(),
            weight_row.into_any_element(),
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
        .child(capture_section)
        .child(recording_section)
        .child(files_section)
        .child(shortcuts_section)
        .child(editor_section)
        .child(sharing_section)
}
