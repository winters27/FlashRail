//! General Settings panel: Startup, Opening & Hotkeys, Privacy, Settings File,
//! and Extras.

use flashrail_core::commands::settings::OpenBinding;
use flashrail_core::preferences::{is_windows_key_tap, ALT_SPACE};
use flashrail_core::taps::Modifier as TapModifier;
use gpui_kit::{div, prelude::*, px, AnyElement, Context, Div, SharedString};

use crate::ui::guard::polled;
use crate::ui::settings::controls::{
    key_recorder, notice_banner, section, segmented, toggle, SegmentedOption, ROW_PAD_X,
};
use crate::ui::settings::search::RowAnchor;
use crate::ui::settings::{PostSaveRefresh, SettingsView};

/// Key identifier used by the Summon hotkey `KeyRecorder`.
pub const KEY_SUMMON: &str = "general.summon";

/// Key identifier used by the Window switcher hotkey `KeyRecorder`.
pub const KEY_SWITCHER: &str = "general.switcher";

/// What the welcome asks about opening FlashRail, as this page asks it.
pub(crate) fn opening_rows(
    view: &SettingsView,
    narrow: bool,
    cx: &mut Context<SettingsView>,
) -> Vec<AnyElement> {
    let [windows_key, summon] = open_rows(view, narrow, cx);
    vec![windows_key, summon, open_at_login(view, narrow, cx)]
}

fn open_at_login(view: &SettingsView, narrow: bool, cx: &mut Context<SettingsView>) -> AnyElement {
    let t = view.tokens;
    let prefs = &view.prefs;
    let e_login = cx.entity().downgrade();
    view.row_anchor(
        RowAnchor::GeneralOpenAtLogin,
        "Open at login",
        Some("Start FlashRail automatically when you sign in to Windows.".into()),
        toggle(
            "general-open-at-login",
            prefs.general.open_at_login,
            false,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_login.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.general.open_at_login = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    )
    .into_any_element()
}

/// The Windows key, and the chord beside it.
fn open_rows(
    view: &SettingsView,
    narrow: bool,
    cx: &mut Context<SettingsView>,
) -> [AnyElement; 2] {
    let t = view.tokens;
    let prefs = &view.prefs;
    let win_key_on = prefs.hotkey.windows_key();
    let current_chord = prefs.hotkey.open_chords().next().unwrap_or("").to_string();
    let summon_conflict = view.recorder_note_for(KEY_SUMMON).or_else(|| {
        (!current_chord.is_empty()
            && view
                .conflicts
                .iter()
                .any(|c| c.eq_ignore_ascii_case(&current_chord)))
        .then(|| SharedString::from("Already used by another app"))
    });

    let e_winkey = cx.entity().downgrade();
    let windows_key_row = view.row_anchor(
        RowAnchor::GeneralWindowsKey,
        "Open FlashRail with the Windows key",
        Some(if win_key_on {
            "A lone tap of the Windows key opens FlashRail. Turning it off keeps a chord active so you always have a way in.".into()
        } else {
            format!(
                "Off. FlashRail stays reachable through {}.",
                if current_chord.is_empty() {
                    ALT_SPACE
                } else {
                    current_chord.as_str()
                }
            )
            .into()
        }),
        toggle(
            "general-windows-key",
            win_key_on,
            false,
            &t,
            move |_, _, cx| {
                if let Some(v) = e_winkey.upgrade() {
                    v.update(cx, |view, cx| {
                        let brain = view.brain.clone();
                        cx.spawn(async move |weak, cx| {
                            polled("settings flip windows key", async move {
                                let res = brain.flip_open_binding(OpenBinding::WindowsKey).await;
                                let reloaded = brain.get_preferences().await;
                                let conflicts = brain.hotkey_conflicts().await;
                                let _ = weak.update(cx, |view, cx| {
                                    if let Ok(next_prefs) = reloaded {
                                        view.prefs.hotkey = next_prefs.hotkey.clone();
                                        view.last_saved_prefs.hotkey = next_prefs.hotkey;
                                    }
                                    view.conflicts = conflicts;
                                    match res {
                                        Ok(said) => view.status_note = Some(said.into()),
                                        Err(err) => {
                                            view.status_note =
                                                Some(format!("Could not update hotkey: {err}").into())
                                        }
                                    }
                                    crate::ui::settings::panels::refresh_shortcuts(view, cx);
                                    cx.notify();
                                });
                            })
                            .await
                        })
                        .detach();
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let summon_recording = view
        .recording_key()
        .is_some_and(|r| r.key.as_ref() == KEY_SUMMON);
    let e_summon_start = cx.entity().downgrade();
    let e_summon_cancel = cx.entity().downgrade();
    let e_summon_clear = cx.entity().downgrade();
    let summon_title = if win_key_on {
        "Additional summon hotkey"
    } else {
        "Summon hotkey"
    };
    let summon_hint: SharedString = if win_key_on {
        "Works alongside the Windows key, including inside elevated apps and Remote Desktop.".into()
    } else if current_chord.eq_ignore_ascii_case(ALT_SPACE) {
        "Replaces Windows' Alt+Space window menu to open FlashRail from any app.".into()
    } else {
        "Global Windows shortcut that opens FlashRail from any app, including elevated windows."
            .into()
    };
    let summon_row = view.row_anchor(
        RowAnchor::GeneralSummonHotkey,
        summon_title,
        Some(summon_hint),
        key_recorder(
            "general-summon",
            &current_chord,
            summon_recording,
            summon_conflict,
            &t,
            move |_, cx| {
                if let Some(v) = e_summon_start.upgrade() {
                    v.update(cx, |view, cx| view.start_recording_key(KEY_SUMMON, cx));
                }
            },
            Some(Box::new(move |_, cx| {
                if let Some(v) = e_summon_cancel.upgrade() {
                    v.update(cx, |view, cx| view.cancel_recording_key(cx));
                }
            })),
            if win_key_on {
                Some(Box::new(move |_, cx| {
                    if let Some(v) = e_summon_clear.upgrade() {
                        v.update(cx, |view, cx| {
                            view.clear_recorder_note_for(KEY_SUMMON);
                            view.status_note = Some("Shortcut cleared".into());
                            view.update_prefs_and_refresh(
                                |p| p.hotkey.open.retain(|b| is_windows_key_tap(b)),
                                PostSaveRefresh::Shortcuts,
                                cx,
                            );
                        });
                    }
                }))
            } else {
                None
            },
        )
        .into_any_element(),
        narrow,
        false,
    );
    [
        windows_key_row.into_any_element(),
        summon_row.into_any_element(),
    ]
}

/// Renders the General panel with all 13 `RowAnchor`s painted cleanly.
pub fn render(view: &SettingsView, narrow: bool, cx: &mut Context<SettingsView>) -> Div {
    let t = view.tokens;
    let prefs = &view.prefs;

    // ----------------------------------------------------------------- Startup
    let at_login = open_at_login(view, narrow, cx);
    let e_tray = cx.entity().downgrade();
    let show_in_tray = view.row_anchor(
        RowAnchor::GeneralShowInTray,
        "Show in the system tray",
        Some("Keep a FlashRail icon in the Windows notification area.".into()),
        toggle(
            "general-show-in-tray",
            prefs.general.show_in_tray,
            false,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_tray.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.general.show_in_tray = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let startup_section = section(
        "Startup",
        None,
        vec![
            at_login,
            show_in_tray.into_any_element(),
        ],
        &t,
    );

    // ----------------------------------------------------------------- Opening
    let win_key_on = prefs.hotkey.windows_key();
    let [windows_key_row, summon_row] = open_rows(view, narrow, cx);
    let switcher_recording = view
        .recording_key()
        .is_some_and(|r| r.key.as_ref() == KEY_SWITCHER);
    let switcher_chord = prefs.hotkey.switcher.clone();
    let switcher_conflict = view.recorder_note_for(KEY_SWITCHER).or_else(|| {
        (!switcher_chord.is_empty()
            && view
                .conflicts
                .iter()
                .any(|c| c.eq_ignore_ascii_case(&switcher_chord)))
        .then(|| SharedString::from("Already used by another app"))
    });
    let e_sw_start = cx.entity().downgrade();
    let e_sw_cancel = cx.entity().downgrade();
    let e_sw_clear = cx.entity().downgrade();
    let switcher_row = view.row_anchor(
        RowAnchor::GeneralSwitcherHotkey,
        "Window switcher hotkey",
        Some("Open FlashRail straight into the open-window switcher in one press.".into()),
        key_recorder(
            "general-switcher",
            &switcher_chord,
            switcher_recording,
            switcher_conflict,
            &t,
            move |_, cx| {
                if let Some(v) = e_sw_start.upgrade() {
                    v.update(cx, |view, cx| view.start_recording_key(KEY_SWITCHER, cx));
                }
            },
            Some(Box::new(move |_, cx| {
                if let Some(v) = e_sw_cancel.upgrade() {
                    v.update(cx, |view, cx| view.cancel_recording_key(cx));
                }
            })),
            Some(Box::new(move |_, cx| {
                if let Some(v) = e_sw_clear.upgrade() {
                    v.update(cx, |view, cx| {
                        view.clear_recorder_note_for(KEY_SWITCHER);
                        view.status_note = Some("Shortcut cleared".into());
                        view.update_prefs_and_refresh(
                            |p| p.hotkey.switcher.clear(),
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
    );

    let tap_value = match prefs.taps.modifier {
        None => "off",
        Some(TapModifier::Control) => "ctrl",
        Some(TapModifier::Alt) => "alt",
        Some(TapModifier::Shift) => "shift",
        Some(TapModifier::Win) => "win",
    };
    let mut tap_options = vec![
        SegmentedOption {
            value: "off".into(),
            label: "Off".into(),
        },
        SegmentedOption {
            value: "ctrl".into(),
            label: "Ctrl".into(),
        },
        SegmentedOption {
            value: "alt".into(),
            label: "Alt".into(),
        },
        SegmentedOption {
            value: "shift".into(),
            label: "Shift".into(),
        },
    ];
    if !win_key_on {
        tap_options.push(SegmentedOption {
            value: "win".into(),
            label: "Win".into(),
        });
    }
    let tap_hint: SharedString = if win_key_on {
        "Tap a modifier key twice quickly to open FlashRail. Turn off single-tap Windows key above to use Double-tap: Win.".into()
    } else {
        "Tap a modifier key twice quickly to open FlashRail.".into()
    };
    let e_tap = cx.entity().downgrade();
    let double_tap_row = view.row_anchor(
        RowAnchor::GeneralDoubleTap,
        "Open with a double-tap",
        Some(tap_hint),
        segmented(
            "general-double-tap",
            &tap_options,
            tap_value,
            false,
            &t,
            move |chosen, _, cx| {
                let modifier = match chosen.as_ref() {
                    "ctrl" => Some(TapModifier::Control),
                    "alt" => Some(TapModifier::Alt),
                    "shift" => Some(TapModifier::Shift),
                    "win" if !win_key_on => Some(TapModifier::Win),
                    _ => None,
                };
                if let Some(v) = e_tap.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.taps.modifier = modifier, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let e_blur = cx.entity().downgrade();
    let dismiss_row = view.row_anchor(
        RowAnchor::GeneralDismissOnBlur,
        "Hide when it loses focus",
        Some("Dismiss the launcher automatically when you click into another window.".into()),
        toggle(
            "general-dismiss-blur",
            prefs.hotkey.dismiss_on_blur,
            false,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_blur.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.hotkey.dismiss_on_blur = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let hides = prefs.hotkey.dismiss_on_blur;
    let e_stay = cx.entity().downgrade();
    let stay_row = view.row_anchor(
        RowAnchor::GeneralStayOpen,
        "Stay open when an app takes over",
        Some(if hides {
            "Keeps the launcher and your typing when an app opens and grabs the focus. Clicking away still hides it.".into()
        } else {
            "Only needed while \u{201c}Hide when it loses focus\u{201d} is on.".into()
        }),
        toggle(
            "general-stay-open",
            prefs.hotkey.stay_open,
            !hides,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_stay.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.hotkey.stay_open = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        !hides,
    );

    let e_sel = cx.entity().downgrade();
    let select_row = view.row_anchor(
        RowAnchor::GeneralSelectQuery,
        "Select the search text",
        Some("Highlight the previous query on summon so typing immediately replaces it.".into()),
        toggle(
            "general-select-query",
            prefs.hotkey.select_query_on_summon,
            false,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_sel.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.hotkey.select_query_on_summon = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let e_reset = cx.entity().downgrade();
    let reset_summon_row = view.row_anchor(
        RowAnchor::GeneralResetOnSummon,
        "Return to the root list",
        Some("Clear any open sub-view and return to the root list each time you summon.".into()),
        toggle(
            "general-reset-summon",
            prefs.hotkey.reset_on_summon,
            false,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_reset.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.hotkey.reset_on_summon = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let opening_section = section(
        "Opening",
        Some("Shortcuts and behavior when summoning the launcher.".into()),
        vec![
            windows_key_row,
            summon_row,
            switcher_row.into_any_element(),
            double_tap_row.into_any_element(),
            dismiss_row.into_any_element(),
            stay_row.into_any_element(),
            select_row.into_any_element(),
            reset_summon_row.into_any_element(),
        ],
        &t,
    );

    // ----------------------------------------------------------------- Privacy
    let e_priv = cx.entity().downgrade();
    let private_row = view.row_anchor(
        RowAnchor::GeneralPrivateMode,
        "Private mode",
        Some(if prefs.privacy.paused {
            "Active: clipboard recording, dictation history, and screenshot uploads are paused until you turn this off.".into()
        } else {
            "Pause clipboard history, dictation history, and screenshot uploads in one switch. Stays on across restarts.".into()
        }),
        toggle(
            "general-private-mode",
            prefs.privacy.paused,
            false,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_priv.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.privacy.paused = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let privacy_section = section(
        "Privacy",
        Some("Temporarily pause features that record or save local history.".into()),
        vec![private_row.into_any_element()],
        &t,
    );

    // ----------------------------------------------------------- Settings file
    let e_exp = cx.entity().downgrade();
    let export_row = view.row_anchor(
        RowAnchor::GeneralExport,
        "Export settings",
        Some(
            "Save your preferences to a portable JSON file (API keys and tokens are excluded)."
                .into(),
        ),
        view.panel_button("general-export-btn", "Export...", move |_, cx| {
            if let Some(v) = e_exp.upgrade() {
                v.update(cx, |view, cx| {
                    let brain = view.brain.clone();
                    cx.spawn(async move |weak, cx| {
                        polled("settings export preferences", async move {
                            let res = brain.export_preferences().await;
                            let _ = weak.update(cx, |view, cx| {
                                match res {
                                    Ok(Some(path)) => {
                                        view.panels.transfer_error = None;
                                        view.panels.transfer_note =
                                            Some(format!("Exported to {path}").into());
                                    }
                                    Ok(None) => {}
                                    Err(err) => {
                                        view.panels.transfer_error =
                                            Some(format!("Export failed: {err}").into());
                                    }
                                }
                                cx.notify();
                            });
                        })
                        .await
                    })
                    .detach();
                });
            }
        })
        .into_any_element(),
        narrow,
        false,
    );

    let e_imp = cx.entity().downgrade();
    let import_row = view.row_anchor(
        RowAnchor::GeneralImport,
        "Import settings",
        Some("Load preferences from an exported JSON file while preserving local secrets.".into()),
        view.panel_button("general-import-btn", "Import...", move |_, cx| {
            if let Some(v) = e_imp.upgrade() {
                v.update(cx, |view, cx| {
                    let wait_save = view.wait_for_saves();
                    let brain = view.brain.clone();
                    cx.spawn(async move |weak, cx| {
                        polled("settings import preferences", async move {
                            if let Some(rx) = wait_save {
                                let _ = rx.recv().await;
                            }
                            let res = brain.import_preferences().await;
                            let reloaded = brain.get_preferences().await;
                            let _ = weak.update(cx, |view, cx| {
                                match res {
                                    Ok(Some(summary)) => {
                                        if let Ok(next_prefs) = reloaded {
                                            view.apply_preferences_and_restyle(next_prefs, cx);
                                        }
                                        view.panels.transfer_error = None;
                                        view.panels.transfer_note = Some(
                                            format!(
                                                "Imported {} section(s) from settings file.",
                                                summary.sections.len()
                                            )
                                            .into(),
                                        );
                                    }
                                    Ok(None) => {}
                                    Err(err) => {
                                        view.panels.transfer_error =
                                            Some(format!("Import failed: {err}").into());
                                    }
                                }
                                cx.notify();
                            });
                        })
                        .await
                    })
                    .detach();
                });
            }
        })
        .into_any_element(),
        narrow,
        false,
    );

    let mut transfer_rows: Vec<AnyElement> =
        vec![export_row.into_any_element(), import_row.into_any_element()];
    if let Some(err) = view.panels.transfer_error.clone() {
        transfer_rows.push(
            div()
                .px(px(ROW_PAD_X))
                .py(px(10.0))
                .child(notice_banner(err, true, &t))
                .into_any_element(),
        );
    } else if let Some(note) = view.panels.transfer_note.clone() {
        transfer_rows.push(
            div()
                .px(px(ROW_PAD_X))
                .py(px(10.0))
                .text_size(px(12.5))
                .text_color(t.text_secondary)
                .child(note)
                .into_any_element(),
        );
    }

    let transfer_section = section(
        "Settings file",
        Some("Back up or move your configuration between machines.".into()),
        transfer_rows,
        &t,
    );

    // ------------------------------------------------------------------ Extras
    let e_notes = cx.entity().downgrade();
    let notes_row = view.row_anchor(
        RowAnchor::GeneralNotes,
        "Notes",
        Some(
            "Quick plain-text scratchpad notes opened directly from the launcher."
                .into(),
        ),
        toggle(
            "general-notes",
            prefs.general.notes,
            false,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_notes.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.general.notes = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let extras_section = section(
        "Extras",
        Some("Early prototypes you can opt into.".into()),
        vec![notes_row.into_any_element()],
        &t,
    );

    div()
        .w_full()
        .flex()
        .flex_col()
        .child(startup_section)
        .child(opening_section)
        .child(privacy_section)
        .child(transfer_section)
        .child(extras_section)
}
