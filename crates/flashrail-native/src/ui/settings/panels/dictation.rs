//! Dictation panel (22 `RowAnchor`s, including Transcripts and DictationStats).
//!
//! Configures voice-to-text trigger & hook health, output routing, system vs
//! prioritized microphone order, listening behavior, Local Whisper / Parakeet
//! engine & model downloads with live progress bars, Cloud API credentials
//! (native GPUI masked input), personalization, searchable transcript history
//! with copy/delete/two-click clear, and WPM / time-saved statistics.

use flashrail_core::dictation::history::Range as HistoryRange;
use flashrail_core::dictation::models::{OutputMode, SetupProgress};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, relative, ClipboardItem, Context, Div, FontWeight, IntoElement, ParentElement,
    SharedString, Styled,
};

use crate::ui::guard::polled;
use crate::ui::settings::controls::{
    confirm_button, key_recorder, notice_banner, section, segmented, select_trigger, text_field,
    toggle, SegmentedOption, SelectOption, CONTROL_RADIUS, ROW_PAD_X,
};
use crate::ui::settings::panels;
use crate::ui::settings::search::RowAnchor;
use crate::ui::settings::{PostSaveRefresh, SettingsView};

/// KeyRecorder key for the global dictation trigger chord.
pub const KEY_DICTATION_TRIGGER: &str = "dictation.trigger";
/// KeyRecorder key for finishing an active recording.
pub const KEY_DICTATION_FINISH: &str = "dictation.finish";
/// KeyRecorder key for cancelling an active recording.
pub const KEY_DICTATION_CANCEL: &str = "dictation.cancel";
/// Select key for dictation language ISO code (or auto-detect).
pub const SELECT_DICTATION_LANGUAGE: &str = "dictation.language";
/// Select key for transcript retention period in days.
pub const SELECT_DICTATION_RETAIN: &str = "dictation.retain_days";

const LANGUAGES: &[(&str, &str)] = &[
    ("", "Auto-detect"),
    ("en", "English"),
    ("es", "Spanish"),
    ("fr", "French"),
    ("de", "German"),
    ("it", "Italian"),
    ("pt", "Portuguese"),
    ("ja", "Japanese"),
    ("zh", "Chinese"),
    ("ko", "Korean"),
];

fn format_mb(bytes: u64) -> String {
    format!("{:.0} MB", bytes as f64 / (1024.0 * 1024.0))
}

fn format_duration(secs: u64) -> String {
    if secs >= 3600 {
        format!("{}h {}m", secs / 3600, (secs % 3600) / 60)
    } else if secs >= 60 {
        format!("{}m {}s", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    }
}

/// Joins `shortcut_modifier` + `shortcut_key` into a chord string for `key_recorder`.
pub fn format_trigger_chord(modifier: &str, key: &str) -> String {
    let m = modifier.trim();
    let k = key.trim();
    match (m.is_empty(), k.is_empty()) {
        (true, true) => String::new(),
        (true, false) => k.to_string(),
        (false, true) => m.to_string(),
        (false, false) => format!("{m}+{k}"),
    }
}

/// Splits a recorded chord string (e.g. `"Ctrl+Alt+D"`) back into
/// `(shortcut_modifier, shortcut_key)`.
pub fn split_trigger_chord(chord: &str) -> (String, String) {
    let parts: Vec<&str> = chord
        .split('+')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    match parts.as_slice() {
        [] => (String::new(), String::new()),
        [only] => (String::new(), (*only).to_string()),
        [mods @ .., key] => {
            let norm_mods: Vec<&str> = mods
                .iter()
                .map(|m| {
                    if m.eq_ignore_ascii_case("ctrl") {
                        "Control"
                    } else {
                        *m
                    }
                })
                .collect();
            (norm_mods.join("+"), (*key).to_string())
        }
    }
}

/// Renders the Dictation panel with all 22 `RowAnchor`s painted cleanly.
pub fn render(
    view: &SettingsView,
    narrow: bool,
    compact: bool,
    cx: &mut Context<SettingsView>,
) -> Div {
    let t = view.tokens;
    let d = &view.prefs.dictation;
    let is_local = d.provider_id == "local";
    let is_custom = d.provider_id == "custom";

    // --------------------------------------------------------- Trigger & Hook
    let hook = &view.panels.dictation_hook;
    let hook_summary = if !d.enabled {
        "Dictation is off. Turn it on to speak directly into any focused app.".to_string()
    } else if hook.listening && !hook.recording {
        "Hook looks stuck (listening without recording). Press Reset hook to recover.".to_string()
    } else if hook.armed {
        format!(
            "Hook armed ({} keys seen, {} triggers matched).",
            hook.keys_seen, hook.triggers_seen
        )
    } else {
        "Hook is not armed yet.".to_string()
    };

    let e_en = cx.entity().downgrade();
    let e_reset_hook = cx.entity().downgrade();
    let enabled_row = view.row_anchor(
        RowAnchor::DictationEnabled,
        "Dictation",
        Some(hook_summary.into()),
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(toggle(
                "dictation-enabled",
                d.enabled,
                false,
                &t,
                move |next, _, cx| {
                    if let Some(v) = e_en.upgrade() {
                        v.update(cx, |view, cx| {
                            view.update_prefs_and_refresh(
                                |p| p.dictation.enabled = next,
                                crate::ui::settings::PostSaveRefresh::Dictation,
                                cx,
                            );
                        });
                    }
                },
            ))
            .when(d.enabled, |div_el| {
                div_el.child(view.panel_button(
                    "dictation-reset-hook",
                    "Reset hook",
                    move |_, cx| {
                        if let Some(v) = e_reset_hook.upgrade() {
                            v.update(cx, |view, cx| {
                                let brain = view.brain.clone();
                                cx.spawn(async move |weak, cx| {
                                    polled("settings reset dictation hook", async move {
                                        brain.reset_dictation_hook().await;
                                        let next = brain.dictation_hook_state().await;
                                        let _ = weak.update(cx, |view, cx| {
                                            view.panels.dictation_hook = next;
                                            cx.notify();
                                        });
                                    })
                                    .await
                                })
                                .detach();
                            });
                        }
                    },
                ))
            })
            .into_any_element(),
        narrow,
        false,
    );

    let trigger_chord = format_trigger_chord(&d.shortcut_modifier, &d.shortcut_key);
    let trigger_conflict = view
        .recorder_note_for(KEY_DICTATION_TRIGGER)
        .or_else(|| {
            (!trigger_chord.is_empty()
                && view
                    .conflicts
                    .iter()
                    .any(|c| c.eq_ignore_ascii_case(trigger_chord.trim())))
            .then(|| SharedString::from("Already used by another app"))
        });
    let trig_rec = view
        .recording_key()
        .is_some_and(|r| r.key.as_ref() == KEY_DICTATION_TRIGGER);
    let e_trig_s = cx.entity().downgrade();
    let e_trig_c = cx.entity().downgrade();
    let e_trig_cl = cx.entity().downgrade();
    let trigger_row = view.row_anchor(
        RowAnchor::DictationTrigger,
        "Trigger shortcut",
        Some("Global shortcut that starts and stops voice recording.".into()),
        key_recorder(
            "dictation-trigger",
            &trigger_chord,
            trig_rec,
            trigger_conflict,
            &t,
            move |_, cx| {
                if let Some(v) = e_trig_s.upgrade() {
                    v.update(cx, |view, cx| {
                        view.start_recording_key(KEY_DICTATION_TRIGGER, cx)
                    });
                }
            },
            Some(Box::new(move |_, cx| {
                if let Some(v) = e_trig_c.upgrade() {
                    v.update(cx, |view, cx| view.cancel_recording_key(cx));
                }
            })),
            Some(Box::new(move |_, cx| {
                if let Some(v) = e_trig_cl.upgrade() {
                    v.update(cx, |view, cx| {
                        view.clear_recorder_note_for(KEY_DICTATION_TRIGGER);
                        view.status_note = Some("Shortcut cleared".into());
                        view.update_prefs_and_refresh(
                            |p| {
                                p.dictation.shortcut_modifier.clear();
                                p.dictation.shortcut_key.clear();
                            },
                            PostSaveRefresh::Dictation,
                            cx,
                        );
                    });
                }
            })),
        )
        .into_any_element(),
        narrow,
        false,
    );

    let out_val = match d.output_mode {
        OutputMode::Paste => "paste",
        OutputMode::Clipboard => "clipboard",
        OutputMode::None => "none",
    };
    let out_opts = [
        SegmentedOption {
            value: "paste".into(),
            label: "Paste".into(),
        },
        SegmentedOption {
            value: "clipboard".into(),
            label: "Copy".into(),
        },
        SegmentedOption {
            value: "none".into(),
            label: "History only".into(),
        },
    ];
    let e_out = cx.entity().downgrade();
    let output_row = view.row_anchor(
        RowAnchor::DictationOutputMode,
        "Where the transcript goes",
        Some(
            "Paste types straight into the focused window; Copy keeps it on the clipboard safely."
                .into(),
        ),
        segmented(
            "dictation-output-mode",
            &out_opts,
            out_val,
            false,
            &t,
            move |chosen, _, cx| {
                let next = match chosen.as_ref() {
                    "clipboard" => OutputMode::Clipboard,
                    "none" => OutputMode::None,
                    _ => OutputMode::Paste,
                };
                if let Some(v) = e_out.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.dictation.output_mode = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let mut trigger_rows = vec![enabled_row.into_any_element()];
    if d.enabled {
        trigger_rows.push(trigger_row.into_any_element());
        trigger_rows.push(output_row.into_any_element());
    }
    let trigger_section = section("Trigger & output", None, trigger_rows, &t);

    // ------------------------------------------------------------- Microphone
    let default_mic_name = view
        .panels
        .audio_devices
        .iter()
        .find(|dev| dev.is_default)
        .map(|dev| dev.name.as_str())
        .unwrap_or("System default");
    let e_sys_mic = cx.entity().downgrade();
    let sys_mic_row = view.row_anchor(
        RowAnchor::DictationSystemMic,
        "Use the system default microphone",
        Some(format!("Current Windows default: {default_mic_name}.").into()),
        toggle(
            "dictation-sys-mic",
            d.use_system_microphone,
            false,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_sys_mic.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.dictation.use_system_microphone = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let mic_prio_header = view.row_anchor(
        RowAnchor::DictationMicPriority,
        "Microphone priority",
        Some("Used when system default is off: FlashRail picks the highest connected microphone from this list.".into()),
        div()
            .text_size(px(12.0))
            .text_color(t.text_muted)
            .child(format!("{} preferred", d.device_priority.len()))
            .into_any_element(),
        narrow,
        d.use_system_microphone,
    );

    let mut mic_list = div()
        .w_full()
        .px(px(ROW_PAD_X))
        .pb(px(14.0))
        .flex()
        .flex_col()
        .gap(px(6.0));
    if d.use_system_microphone {
        mic_list = mic_list.child(div().text_size(px(12.0)).text_color(t.text_muted).child(
            "Turn off \"Use the system default microphone\" above to rank preferred inputs.",
        ));
    } else {
        for (idx, dev_id) in d.device_priority.iter().enumerate() {
            let label = view
                .panels
                .audio_devices
                .iter()
                .find(|a| a.id == *dev_id)
                .map(|a| a.name.clone())
                .unwrap_or_else(|| format!("{dev_id} (disconnected)"));
            let e_up = cx.entity().downgrade();
            let e_dn = cx.entity().downgrade();
            let e_rm = cx.entity().downgrade();
            let can_up = idx > 0;
            let can_dn = idx + 1 < d.device_priority.len();
            mic_list = mic_list.child(
                div()
                    .w_full()
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(CONTROL_RADIUS))
                    .bg(t.control_bg)
                    .border_1()
                    .border_color(t.control_border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(t.text_primary)
                            .child(format!("{}. {label}", idx + 1)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .when(can_up, |el| {
                                el.child(view.panel_button(
                                    SharedString::from(format!("dict-mic-up-{idx}")),
                                    "Up",
                                    move |_, cx| {
                                        if let Some(v) = e_up.upgrade() {
                                            v.update(cx, |view, cx| {
                                                view.update_prefs(
                                                    |p| {
                                                        if idx > 0
                                                            && idx
                                                                < p.dictation.device_priority.len()
                                                        {
                                                            p.dictation
                                                                .device_priority
                                                                .swap(idx, idx - 1);
                                                        }
                                                    },
                                                    cx,
                                                );
                                            });
                                        }
                                    },
                                ))
                            })
                            .when(can_dn, |el| {
                                el.child(view.panel_button(
                                    SharedString::from(format!("dict-mic-dn-{idx}")),
                                    "Down",
                                    move |_, cx| {
                                        if let Some(v) = e_dn.upgrade() {
                                            v.update(cx, |view, cx| {
                                                view.update_prefs(
                                                    |p| {
                                                        if idx + 1
                                                            < p.dictation.device_priority.len()
                                                        {
                                                            p.dictation
                                                                .device_priority
                                                                .swap(idx, idx + 1);
                                                        }
                                                    },
                                                    cx,
                                                );
                                            });
                                        }
                                    },
                                ))
                            })
                            .child(view.panel_button(
                                SharedString::from(format!("dict-mic-rm-{idx}")),
                                "Remove",
                                move |_, cx| {
                                    if let Some(v) = e_rm.upgrade() {
                                        v.update(cx, |view, cx| {
                                            view.update_prefs(
                                                |p| {
                                                    if idx < p.dictation.device_priority.len() {
                                                        p.dictation.device_priority.remove(idx);
                                                    }
                                                },
                                                cx,
                                            );
                                        });
                                    }
                                },
                            )),
                    ),
            );
        }

        // Offer detected microphones not yet in priority list
        let unranked: Vec<_> = view
            .panels
            .audio_devices
            .iter()
            .filter(|a| !d.device_priority.contains(&a.id))
            .cloned()
            .collect();
        if !unranked.is_empty() {
            let mut add_bar = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.0))
                .pt(px(4.0));
            for (u_idx, dev) in unranked.into_iter().enumerate() {
                let id_add = dev.id.clone();
                let e_add = cx.entity().downgrade();
                add_bar = add_bar.child(view.panel_button(
                    SharedString::from(format!("dict-mic-add-{u_idx}")),
                    format!("+ {}", dev.name),
                    move |_, cx| {
                        let id = id_add.clone();
                        if let Some(v) = e_add.upgrade() {
                            v.update(cx, |view, cx| {
                                view.update_prefs(
                                    |p| {
                                        if !p.dictation.device_priority.contains(&id) {
                                            p.dictation.device_priority.push(id);
                                        }
                                    },
                                    cx,
                                );
                            });
                        }
                    },
                ));
            }
            mic_list = mic_list.child(add_bar);
        }
    }

    let mut mic_rows = vec![sys_mic_row.into_any_element()];
    if !d.use_system_microphone {
        mic_rows.push(mic_prio_header.into_any_element());
        mic_rows.push(mic_list.into_any_element());
    }
    let mic_section = section("Microphone", None, mic_rows, &t);

    // -------------------------------------------------------------- Listening
    let e_mute = cx.entity().downgrade();
    let mute_row = view.row_anchor(
        RowAnchor::DictationMute,
        "Mute everything else while recording",
        Some("Prevents speakers or music from bleeding into your transcript.".into()),
        toggle(
            "dictation-mute",
            d.mute_while_recording,
            false,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_mute.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.dictation.mute_while_recording = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let lang_val = d.language.as_deref().unwrap_or("");
    let lang_label = LANGUAGES
        .iter()
        .find(|(code, _)| *code == lang_val)
        .map(|(_, label)| *label)
        .unwrap_or(lang_val);
    let lang_open = view
        .open_select()
        .is_some_and(|o| o.key.as_ref() == SELECT_DICTATION_LANGUAGE);
    let e_lang = cx.entity().downgrade();
    let lang_row = view.row_anchor(
        RowAnchor::DictationLanguage,
        "Language",
        Some("Hint the speech model for faster, cleaner transcription or auto-detect.".into()),
        select_trigger(
            "dictation-language-select",
            SharedString::from(SELECT_DICTATION_LANGUAGE),
            lang_label,
            lang_open,
            false,
            &view.trigger_bounds,
            &t,
            move |_, cx| {
                if let Some(v) = e_lang.upgrade() {
                    v.update(cx, |view, cx| {
                        let opts: Vec<SelectOption> = LANGUAGES
                            .iter()
                            .map(|(code, label)| SelectOption {
                                value: (*code).into(),
                                label: (*label).into(),
                            })
                            .collect();
                        let cur = view.prefs.dictation.language.clone().unwrap_or_default();
                        view.toggle_select(
                            SharedString::from(SELECT_DICTATION_LANGUAGE),
                            opts,
                            SharedString::from(cur),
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

    let fin_rec = view
        .recording_key()
        .is_some_and(|r| r.key.as_ref() == KEY_DICTATION_FINISH);
    let can_rec = view
        .recording_key()
        .is_some_and(|r| r.key.as_ref() == KEY_DICTATION_CANCEL);
    let e_fin_s = cx.entity().downgrade();
    let e_fin_c = cx.entity().downgrade();
    let e_can_s = cx.entity().downgrade();
    let e_can_c = cx.entity().downgrade();
    let keys_row = view.row_anchor(
        RowAnchor::DictationKeys,
        "Finish and cancel keys",
        Some("Keys pressed while recording to finish transcription or discard.".into()),
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.text_muted)
                            .child("Finish:"),
                    )
                    .child(key_recorder(
                        "dictation-finish-key",
                        &d.finish_key,
                        fin_rec,
                        view.recorder_note_for(KEY_DICTATION_FINISH),
                        &t,
                        move |_, cx| {
                            if let Some(v) = e_fin_s.upgrade() {
                                v.update(cx, |view, cx| {
                                    view.start_recording_key(KEY_DICTATION_FINISH, cx)
                                });
                            }
                        },
                        Some(Box::new(move |_, cx| {
                            if let Some(v) = e_fin_c.upgrade() {
                                v.update(cx, |view, cx| view.cancel_recording_key(cx));
                            }
                        })),
                        None,
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.text_muted)
                            .child("Cancel:"),
                    )
                    .child(key_recorder(
                        "dictation-cancel-key",
                        &d.cancel_key,
                        can_rec,
                        view.recorder_note_for(KEY_DICTATION_CANCEL),
                        &t,
                        move |_, cx| {
                            if let Some(v) = e_can_s.upgrade() {
                                v.update(cx, |view, cx| {
                                    view.start_recording_key(KEY_DICTATION_CANCEL, cx)
                                });
                            }
                        },
                        Some(Box::new(move |_, cx| {
                            if let Some(v) = e_can_c.upgrade() {
                                v.update(cx, |view, cx| view.cancel_recording_key(cx));
                            }
                        })),
                        None,
                    )),
            )
            .into_any_element(),
        narrow || compact,
        false,
    );

    let e_conf_can = cx.entity().downgrade();
    let confirm_cancel_row = view.row_anchor(
        RowAnchor::DictationConfirmCancel,
        "Ask before discarding",
        Some("Require a second press of the cancel key before discarding a dictation.".into()),
        toggle(
            "dictation-confirm-cancel",
            d.confirm_cancel,
            false,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_conf_can.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.dictation.confirm_cancel = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let e_cues = cx.entity().downgrade();
    let cues_row = view.row_anchor(
        RowAnchor::DictationCues,
        "Start and stop cues",
        Some("Play subtle audio cues when dictation starts and finishes.".into()),
        toggle(
            "dictation-cues",
            d.sound_enabled,
            false,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_cues.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.dictation.sound_enabled = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let listening_section = section(
        "Listening",
        Some("Audio isolation, language hint, recording controls, and sound cues.".into()),
        vec![
            mute_row.into_any_element(),
            lang_row.into_any_element(),
            keys_row.into_any_element(),
            confirm_cancel_row.into_any_element(),
            cues_row.into_any_element(),
        ],
        &t,
    );

    // --------------------------------------------------- Speech engine & models
    let backend_opts = [
        SegmentedOption {
            value: "local".into(),
            label: "Local".into(),
        },
        SegmentedOption {
            value: "openai".into(),
            label: "OpenAI".into(),
        },
        SegmentedOption {
            value: "groq".into(),
            label: "Groq".into(),
        },
        SegmentedOption {
            value: "custom".into(),
            label: "Custom".into(),
        },
    ];
    let e_backend = cx.entity().downgrade();
    let backend_row = view.row_anchor(
        RowAnchor::DictationBackend,
        "Backend",
        Some("Local runs offline on this PC with no audio sent out.".into()),
        segmented(
            "dictation-backend",
            &backend_opts,
            &d.provider_id,
            false,
            &t,
            move |chosen, _, cx| {
                let next = chosen.to_string();
                if let Some(v) = e_backend.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.dictation.provider_id = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let e_toggle_key = cx.entity().downgrade();
    let e_save_cloud = cx.entity().downgrade();
    let api_key_row = view.row_anchor(
        RowAnchor::DictationApiKey,
        "API key",
        Some("Sealed with Windows DPAPI before writing to disk. Used only for cloud transcription backends.".into()),
        div()
            .when(narrow || compact, |el| el.w_full())
            .when(!(narrow || compact), |el| el.w(px(340.0)))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(div().flex_1().min_w_0().w_full().child(text_field(
                "dictation-api-key",
                &view.panels.dictation_key_input,
                true,
                is_local,
                Some(view.panels.dictation_key_revealed),
                None,
                &t,
                Some(Box::new(move |window, cx| {
                    if let Some(v) = e_toggle_key.upgrade() {
                        v.update(cx, |view, cx| {
                            let next = !view.panels.dictation_key_revealed;
                            view.panels.dictation_key_revealed = next;
                            view.panels
                                .dictation_key_input
                                .update(cx, |f, cx| f.set_masked(!next, window, cx));
                            cx.notify();
                        });
                    }
                })),
            )))
            .when(!is_local && view.panels.dictation_fields_dirty, |el| {
                el.child(
                    view.panel_button("dictation-cloud-save", "Save", move |_, cx| {
                        if let Some(v) = e_save_cloud.upgrade() {
                            v.update(cx, |view, cx| view.flush_dictation_fields(cx));
                        }
                    }),
                )
            })
            .into_any_element(),
        narrow || compact,
        is_local,
    );

    let e_save_ep = cx.entity().downgrade();
    let endpoint_row = view.row_anchor(
        RowAnchor::DictationCustomEndpoint,
        "Custom endpoint",
        Some("OpenAI-compatible /v1/audio/transcriptions base URL when Backend is Custom.".into()),
        div()
            .when(narrow || compact, |el| el.w_full())
            .when(!(narrow || compact), |el| el.w(px(340.0)))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(div().flex_1().min_w_0().w_full().child(text_field(
                "dictation-endpoint",
                &view.panels.dictation_endpoint_input,
                true,
                !is_custom,
                None,
                view.panels.dictation_endpoint_error.clone(),
                &t,
                None,
            )))
            .when(is_custom && view.panels.dictation_fields_dirty, |el| {
                el.child(
                    view.panel_button("dictation-ep-save", "Save", move |_, cx| {
                        if let Some(v) = e_save_ep.upgrade() {
                            v.update(cx, |view, cx| view.flush_dictation_fields(cx));
                        }
                    }),
                )
            })
            .into_any_element(),
        narrow || compact,
        !is_custom,
    );

    // Local Speech Model + Engine Status + Setup Progress
    let local_status = &view.panels.dictation_local_status;
    let e_check_eng = cx.entity().downgrade();
    let e_upd_eng = cx.entity().downgrade();
    let e_stop_srv = cx.entity().downgrade();

    let model_status_hint = match local_status {
        Some(st) => {
            let eng_v = st.engine_version.as_deref().unwrap_or("not installed");
            let srv = if st.server_running {
                "server running"
            } else if st.loaded {
                "Parakeet loaded"
            } else {
                "idle"
            };
            format!(
                "Active model: {} | Engine: {eng_v} ({srv}).",
                st.model_label
            )
        }
        None => format!("Selected local model: {}.", d.model_id),
    };

    let speech_model_header = view.row_anchor(
        RowAnchor::DictationSpeechModel,
        "Speech model",
        Some(model_status_hint.into()),
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.0))
            .child(
                view.panel_button("dict-check-engine", "Check engine", move |_, cx| {
                    if let Some(v) = e_check_eng.upgrade() {
                        v.update(cx, |view, cx| {
                            let brain = view.brain.clone();
                            cx.spawn(async move |weak, cx| {
                                polled("settings check whisper engine", async move {
                                    let standing = brain.check_whisper_engine(true).await;
                                    let _ = weak.update(cx, |view, cx| {
                                        if let Some(st) =
                                            view.panels.dictation_local_status.as_mut()
                                        {
                                            st.engine = standing;
                                        }
                                        cx.notify();
                                    });
                                })
                                .await
                            })
                            .detach();
                        });
                    }
                }),
            )
            .when(
                local_status
                    .as_ref()
                    .is_some_and(|st| st.engine.update.is_some()),
                |el| {
                    el.child(view.panel_button(
                        "dict-update-engine",
                        "Update engine",
                        move |_, cx| {
                            if let Some(v) = e_upd_eng.upgrade() {
                                v.update(cx, |view, cx| {
                                    let brain = view.brain.clone();
                                    cx.spawn(async move |weak, cx| {
                                        polled("settings update whisper engine", async move {
                                            let res = brain.update_whisper_engine(false).await;
                                            let _ = weak.update(cx, |view, cx| {
                                                if let Err(err) = res {
                                                    view.panels.dictation_error = Some(err.into());
                                                }
                                                panels::refresh_dictation(view, cx);
                                            });
                                        })
                                        .await
                                    })
                                    .detach();
                                });
                            }
                        },
                    ))
                },
            )
            .when(
                local_status.as_ref().is_some_and(|st| st.server_running),
                |el| {
                    el.child(
                        view.panel_button("dict-stop-server", "Stop server", move |_, cx| {
                            if let Some(v) = e_stop_srv.upgrade() {
                                v.update(cx, |view, cx| {
                                    let brain = view.brain.clone();
                                    cx.spawn(async move |weak, cx| {
                                        polled("settings stop whisper server", async move {
                                            brain.stop_whisper_server().await;
                                            let _ = weak.update(cx, |view, cx| {
                                                panels::refresh_dictation(view, cx);
                                            });
                                        })
                                        .await
                                    })
                                    .detach();
                                });
                            }
                        }),
                    )
                },
            )
            .into_any_element(),
        narrow,
        !is_local,
    );

    let mut model_cards = div()
        .w_full()
        .px(px(ROW_PAD_X))
        .pb(px(14.0))
        .flex()
        .flex_col()
        .gap(px(8.0));

    if let Some(progress) = &view.panels.dictation_setup {
        let (label, frac) = match progress {
            SetupProgress::Engine => ("Preparing whisper.cpp engine...".to_string(), 0.1f32),
            SetupProgress::EngineDownload {
                bytes_downloaded,
                total_bytes,
            } => {
                let f = if *total_bytes > 0 {
                    (*bytes_downloaded as f32 / *total_bytes as f32).clamp(0.0, 1.0)
                } else {
                    0.5
                };
                (
                    format!("Downloading whisper.cpp engine ({:.0}%)...", f * 100.0),
                    f,
                )
            }
            SetupProgress::Model {
                bytes_downloaded,
                total_bytes,
            } => {
                let f = if *total_bytes > 0 {
                    (*bytes_downloaded as f32 / *total_bytes as f32).clamp(0.0, 1.0)
                } else {
                    0.5
                };
                (
                    format!("Downloading speech model ({:.0}%)...", f * 100.0),
                    f,
                )
            }
            SetupProgress::Verifying => ("Verifying SHA-256 checksum...".to_string(), 0.9),
            SetupProgress::Starting => ("Starting local speech server...".to_string(), 0.95),
            SetupProgress::Ready => ("Local dictation is ready.".to_string(), 1.0),
            SetupProgress::Failed { error } => (format!("Setup failed: {error}"), 0.0),
        };
        model_cards = model_cards.child(
            div()
                .w_full()
                .p(px(10.0))
                .rounded(px(CONTROL_RADIUS))
                .bg(t.control_bg)
                .border_1()
                .border_color(t.focus_ring)
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(t.text_primary)
                        .child(label),
                )
                .child(
                    div()
                        .w_full()
                        .h(px(4.0))
                        .rounded(px(2.0))
                        .bg(t.control_border)
                        .child(
                            div()
                                .h_full()
                                .w(relative(frac))
                                .rounded(px(2.0))
                                .bg(t.focus_ring),
                        ),
                ),
        );
    }

    if let Some(err) = view.panels.dictation_error.clone() {
        model_cards = model_cards.child(notice_banner(err, true, &t));
    }

    for m in &view.panels.whisper_models {
        let active = d.model_id == m.id;
        let mid_use = m.id.clone();
        let mid_inst = m.id.clone();
        let mid_rm = m.id.clone();
        let e_use = cx.entity().downgrade();
        let e_inst = cx.entity().downgrade();
        let e_rm = cx.entity().downgrade();

        let mut btns = div().flex().items_center().gap(px(6.0));
        if m.installed {
            if !active {
                btns = btns.child(view.panel_button(
                    SharedString::from(format!("dict-model-use-{}", m.id)),
                    "Use",
                    move |_, cx| {
                        let id = mid_use.clone();
                        if let Some(v) = e_use.upgrade() {
                            v.update(cx, |view, cx| {
                                view.update_prefs(|p| p.dictation.model_id = id, cx);
                                panels::refresh_dictation(view, cx);
                            });
                        }
                    },
                ));
            }
            btns = btns.child({
                let rm_key = format!("dict-model-rm-{}", m.id);
                let armed = view.is_action_armed(&rm_key);
                confirm_button(
                    SharedString::from(format!("dict-model-rm-{}", m.id)),
                    "Remove",
                    "Remove model?",
                    armed,
                    &t,
                    move |_, cx| {
                        let id = mid_rm.clone();
                        let key = rm_key.clone();
                        if let Some(v) = e_rm.upgrade() {
                            v.update(cx, |view, cx| {
                                if view.confirm_or_arm(&key, cx) {
                                    let brain = view.brain.clone();
                                    cx.spawn(async move |weak, cx| {
                                        polled("settings remove whisper model", async move {
                                            let res = brain.remove_whisper_model(id).await;
                                            let _ = weak.update(cx, |view, cx| {
                                                if let Err(err) = res {
                                                    view.panels.dictation_error = Some(err.into());
                                                }
                                                panels::refresh_dictation(view, cx);
                                            });
                                        })
                                        .await
                                    })
                                    .detach();
                                }
                            });
                        }
                    },
                )
            });
        } else {
            btns = btns.child(view.panel_button(
                SharedString::from(format!("dict-model-inst-{}", m.id)),
                format!("Install ({})", format_mb(m.size_bytes)),
                move |_, cx| {
                    let id = mid_inst.clone();
                    if let Some(v) = e_inst.upgrade() {
                        v.update(cx, |view, cx| {
                            let brain = view.brain.clone();
                            cx.spawn(async move |weak, cx| {
                                polled("settings install local dictation", async move {
                                    let res = brain.install_local_dictation(id).await;
                                    let _ = weak.update(cx, |view, cx| {
                                        if let Err(err) = res {
                                            view.panels.dictation_error = Some(err.into());
                                        }
                                        panels::refresh_dictation(view, cx);
                                    });
                                })
                                .await
                            })
                            .detach();
                        });
                    }
                },
            ));
        }

        model_cards =
            model_cards.child(
                div()
                    .w_full()
                    .px(px(10.0))
                    .py(px(8.0))
                    .rounded(px(CONTROL_RADIUS))
                    .bg(t.control_bg)
                    .border_1()
                    .border_color(if active {
                        t.focus_ring
                    } else {
                        t.control_border
                    })
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(1.0))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.text_primary)
                                    .child(if active {
                                        format!("{} - Selected", m.label)
                                    } else {
                                        m.label.clone()
                                    }),
                            )
                            .child(div().text_size(px(11.0)).text_color(t.text_muted).child(
                                format!(
                                    "{} | {}",
                                    format_mb(m.size_bytes),
                                    if m.installed {
                                        "Installed"
                                    } else {
                                        "Not downloaded"
                                    }
                                ),
                            )),
                    )
                    .child(btns),
            );
    }

    let mut engine_rows = vec![backend_row.into_any_element()];
    if !is_local {
        engine_rows.push(api_key_row.into_any_element());
    }
    if is_custom {
        engine_rows.push(endpoint_row.into_any_element());
    }
    engine_rows.push(speech_model_header.into_any_element());
    engine_rows.push(model_cards.into_any_element());
    let engine_section = section("Speech engine", None, engine_rows, &t);

    // -------------------------------------------------------- Personalization
    let e_save_inst = cx.entity().downgrade();
    let instructions_row = view.row_anchor(
        RowAnchor::DictationCustomInstructions,
        "Custom instructions",
        Some("Tone or formatting guidance sent with Whisper prompts.".into()),
        div()
            .when(narrow || compact, |el| el.w_full())
            .when(!(narrow || compact), |el| el.w(px(340.0)))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(div().flex_1().min_w_0().w_full().child(text_field(
                "dictation-instructions",
                &view.panels.dictation_instructions_input,
                false,
                false,
                None,
                None,
                &t,
                None,
            )))
            .when(view.panels.dictation_fields_dirty, |el| {
                el.child(
                    view.panel_button("dictation-inst-save", "Save", move |_, cx| {
                        if let Some(v) = e_save_inst.upgrade() {
                            v.update(cx, |view, cx| view.flush_dictation_fields(cx));
                        }
                    }),
                )
            })
            .into_any_element(),
        narrow || compact,
        false,
    );

    let e_app_ctx = cx.entity().downgrade();
    let app_context_row = view.row_anchor(
        RowAnchor::DictationAppContext,
        "Use the frontmost application",
        Some("Include the active app name in the prompt and tag saved transcripts with it.".into()),
        toggle(
            "dictation-app-context",
            d.app_context,
            false,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_app_ctx.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.dictation.app_context = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let e_save_vocab = cx.entity().downgrade();
    let vocab_row = view.row_anchor(
        RowAnchor::DictationVocabulary,
        "Vocabulary",
        Some("Comma-separated names or terms to bias decoding.".into()),
        div()
            .when(narrow || compact, |el| el.w_full())
            .when(!(narrow || compact), |el| el.w(px(340.0)))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(div().flex_1().min_w_0().w_full().child(text_field(
                "dictation-vocab",
                &view.panels.dictation_vocab_input,
                false,
                false,
                None,
                None,
                &t,
                None,
            )))
            .when(view.panels.dictation_fields_dirty, |el| {
                el.child(
                    view.panel_button("dictation-vocab-save", "Save", move |_, cx| {
                        if let Some(v) = e_save_vocab.upgrade() {
                            v.update(cx, |view, cx| view.flush_dictation_fields(cx));
                        }
                    }),
                )
            })
            .into_any_element(),
        narrow || compact,
        false,
    );

    let personalization_section = section(
        "Personalization",
        None,
        vec![
            instructions_row.into_any_element(),
            app_context_row.into_any_element(),
            vocab_row.into_any_element(),
        ],
        &t,
    );

    // --------------------------------------------------- History, Stats & Transcripts
    let e_keep = cx.entity().downgrade();
    let keep_history_row = view.row_anchor(
        RowAnchor::DictationKeepHistory,
        "Keep a history",
        Some("Save completed transcripts locally so you can copy them again or review speaking stats.".into()),
        toggle(
            "dictation-keep-history",
            d.keep_history,
            false,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_keep.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.dictation.keep_history = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let retain_label = match d.retain_days {
        0 => "Forever",
        7 => "7 days",
        30 => "30 days",
        90 => "90 days",
        365 => "1 year",
        _ => "Custom",
    };
    let retain_open = view
        .open_select()
        .is_some_and(|o| o.key.as_ref() == SELECT_DICTATION_RETAIN);
    let e_retain = cx.entity().downgrade();
    let retain_row = view.row_anchor(
        RowAnchor::DictationRetainDays,
        "Keep transcripts for",
        Some(
            "Older transcripts are pruned on the next dictation. Forever keeps everything.".into(),
        ),
        select_trigger(
            "dictation-retain-select",
            SharedString::from(SELECT_DICTATION_RETAIN),
            retain_label,
            retain_open,
            !d.keep_history,
            &view.trigger_bounds,
            &t,
            move |_, cx| {
                if let Some(v) = e_retain.upgrade() {
                    v.update(cx, |view, cx| {
                        let opts = vec![
                            SelectOption {
                                value: "0".into(),
                                label: "Forever".into(),
                            },
                            SelectOption {
                                value: "7".into(),
                                label: "7 days".into(),
                            },
                            SelectOption {
                                value: "30".into(),
                                label: "30 days".into(),
                            },
                            SelectOption {
                                value: "90".into(),
                                label: "90 days".into(),
                            },
                            SelectOption {
                                value: "365".into(),
                                label: "1 year".into(),
                            },
                        ];
                        let cur = view.prefs.dictation.retain_days.to_string();
                        view.toggle_select(
                            SharedString::from(SELECT_DICTATION_RETAIN),
                            opts,
                            SharedString::from(cur),
                            cx,
                        );
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        !d.keep_history,
    );

    let stats = &view.panels.dictation_stats;
    let range_val = match view.panels.dictation_stats_range {
        HistoryRange::Today => "today",
        HistoryRange::Week => "week",
        HistoryRange::Month => "month",
        HistoryRange::AllTime => "all",
    };
    let range_opts = [
        SegmentedOption {
            value: "today".into(),
            label: "Today".into(),
        },
        SegmentedOption {
            value: "week".into(),
            label: "Week".into(),
        },
        SegmentedOption {
            value: "month".into(),
            label: "Month".into(),
        },
        SegmentedOption {
            value: "all".into(),
            label: "All time".into(),
        },
    ];
    let e_range = cx.entity().downgrade();
    let stats_row = view.row_anchor(
        RowAnchor::DictationStats,
        "Dictation statistics",
        Some(
            format!(
                "{} {} | {} {} | {} WPM | {} saved (vs 40 WPM typing)",
                stats.dictations,
                if stats.dictations == 1 {
                    "dictation"
                } else {
                    "dictations"
                },
                stats.total_words,
                if stats.total_words == 1 {
                    "word"
                } else {
                    "words"
                },
                stats.words_per_minute,
                format_duration(stats.seconds_saved)
            )
            .into(),
        ),
        segmented(
            "dictation-stats-range",
            &range_opts,
            range_val,
            false,
            &t,
            move |chosen, _, cx| {
                let next = match chosen.as_ref() {
                    "today" => HistoryRange::Today,
                    "week" => HistoryRange::Week,
                    "month" => HistoryRange::Month,
                    _ => HistoryRange::AllTime,
                };
                if let Some(v) = e_range.upgrade() {
                    v.update(cx, |view, cx| {
                        view.panels.dictation_stats_range = next;
                        panels::refresh_dictation_stats(view, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow || compact,
        false,
    );

    let filter = view.panels.dictation_filter.trim().to_ascii_lowercase();
    let filtered_history: Vec<_> = view
        .panels
        .dictation_history
        .iter()
        .filter(|entry| {
            filter.is_empty()
                || entry.text.to_ascii_lowercase().contains(&filter)
                || entry
                    .app
                    .as_deref()
                    .is_some_and(|a| a.to_ascii_lowercase().contains(&filter))
        })
        .take(30)
        .cloned()
        .collect();

    let transcripts_header = view.row_anchor(
        RowAnchor::DictationTranscripts,
        "Transcripts",
        Some(
            {
                let count = view.panels.dictation_history.len();
                format!(
                    "{count} saved {}.",
                    if count == 1 {
                        "transcript"
                    } else {
                        "transcripts"
                    }
                )
            }
            .into(),
        ),
        div()
            .when(narrow || compact, |el| el.w_full())
            .when(!(narrow || compact), |el| el.w(px(280.0)))
            .child(text_field(
                "dictation-history-filter",
                &view.panels.dictation_filter_input,
                false,
                false,
                None,
                None,
                &t,
                None,
            ))
            .into_any_element(),
        narrow || compact,
        false,
    );

    let mut transcripts_list = div()
        .w_full()
        .px(px(ROW_PAD_X))
        .pb(px(12.0))
        .flex()
        .flex_col()
        .gap(px(6.0));
    if filtered_history.is_empty() {
        transcripts_list =
            transcripts_list.child(div().text_size(px(12.0)).text_color(t.text_muted).child(
                if filter.is_empty() {
                    "No transcripts saved yet."
                } else {
                    "No transcripts match that filter."
                },
            ));
    } else {
        for (idx, item) in filtered_history.iter().enumerate() {
            let text_copy = item.text.clone();
            let at = item.at;
            let e_del = cx.entity().downgrade();
            let meta = match &item.app {
                Some(app) => format!("{} words | {app}", item.words),
                None => format!("{} words", item.words),
            };
            transcripts_list = transcripts_list.child(
                div()
                    .w_full()
                    .px(px(10.0))
                    .py(px(8.0))
                    .rounded(px(CONTROL_RADIUS))
                    .bg(t.control_bg)
                    .border_1()
                    .border_color(t.control_border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(t.text_primary)
                                    .child(item.text.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(t.text_muted)
                                    .child(meta),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(view.panel_button(
                                SharedString::from(format!("dict-tr-copy-{idx}")),
                                "Copy",
                                move |_, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        text_copy.clone(),
                                    ));
                                },
                            ))
                            .child(view.panel_button(
                                SharedString::from(format!("dict-tr-del-{idx}")),
                                "Delete",
                                move |_, cx| {
                                    if let Some(v) = e_del.upgrade() {
                                        v.update(cx, |view, cx| {
                                            let brain = view.brain.clone();
                                            cx.spawn(async move |weak, cx| {
                                                polled(
                                                    "settings forget transcription",
                                                    async move {
                                                        let _ =
                                                            brain.forget_transcription(at).await;
                                                        let _ = weak.update(cx, |view, cx| {
                                                            panels::refresh_dictation_history(
                                                                view, cx,
                                                            );
                                                        });
                                                    },
                                                )
                                                .await
                                            })
                                            .detach();
                                        });
                                    }
                                },
                            )),
                    ),
            );
        }
    }

    let clear_armed = view.is_action_armed("dict-clear-history");
    let e_clear = cx.entity().downgrade();
    let clear_history_row = view.row_anchor(
        RowAnchor::DictationClearHistory,
        "Clear dictation history",
        Some("Permanently remove all saved transcripts from disk.".into()),
        confirm_button(
            "dictation-clear-history",
            "Clear history",
            "Delete all transcripts?",
            clear_armed,
            &t,
            move |_, cx| {
                if let Some(v) = e_clear.upgrade() {
                    v.update(cx, |view, cx| {
                        if view.confirm_or_arm("dict-clear-history", cx) {
                            let brain = view.brain.clone();
                            cx.spawn(async move |weak, cx| {
                                polled("settings clear dictation history", async move {
                                    let _ = brain.clear_dictation_history().await;
                                    let _ = weak.update(cx, |view, cx| {
                                        panels::refresh_dictation_history(view, cx);
                                    });
                                })
                                .await
                            })
                            .detach();
                        }
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let history_section = section(
        "History & transcripts",
        None,
        vec![
            keep_history_row.into_any_element(),
            retain_row.into_any_element(),
            stats_row.into_any_element(),
            transcripts_header.into_any_element(),
            transcripts_list.into_any_element(),
            clear_history_row.into_any_element(),
        ],
        &t,
    );

    let mut root = div()
        .w_full()
        .flex()
        .flex_col()
        .child(trigger_section);
    if d.enabled {
        root = root.child(mic_section).child(listening_section);
    }
    root.child(engine_section)
        .child(personalization_section)
        .child(history_section)
}
