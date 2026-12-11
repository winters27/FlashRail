//! Advanced panel (9 `RowAnchor`s).
//!
//! Renders the per-run Activity log with single-use Undo and Clear, the
//! searchable & filterable `IndexList` with inline Alias editing, Hotkey
//! `KeyRecorder`s, and Hide toggles, excluded terms (`Hidden entries`), index
//! rebuild with live source counts, two-click usage history wipe, live
//! diagnostics & timing readings, data folder/log openers, detailed logging,
//! and diagnostics bundle export with persistent written path.

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, Context, Div, FontWeight, IntoElement, ParentElement, SharedString, Styled,
};

use crate::ui::guard::polled;
use crate::ui::settings::controls::{
    confirm_button, editable_list, key_recorder, notice_banner, section, select_trigger,
    text_field, toggle, SelectOption, CONTROL_RADIUS, ROW_PAD_X,
};
use crate::ui::settings::panels;
use crate::ui::settings::search::RowAnchor;
use crate::ui::settings::SettingsView;

/// Select key for filtering `IndexList` by command mode.
pub const SELECT_INDEX_MODE: &str = "advanced.index_mode";
/// KeyRecorder prefix for binding a command hotkey directly from `IndexList`.
pub const KEY_INDEX_CMD_PREFIX: &str = "advanced.cmd_hotkey:";

/// Renders the Advanced panel with all 9 `RowAnchor`s painted cleanly.
pub fn render(
    view: &SettingsView,
    narrow: bool,
    compact: bool,
    cx: &mut Context<SettingsView>,
) -> Div {
    let t = view.tokens;
    let diag = &view.panels.diagnostics;
    let timings = &view.panels.timings;

    // ------------------------------------------------------------- Activity log
    let e_clear_act = cx.entity().downgrade();
    let activity_header = view.row_anchor(
        RowAnchor::AdvancedActivity,
        "What FlashRail has done",
        Some(
            "Per-run record of reversible actions. Cleared automatically when FlashRail exits."
                .into(),
        ),
        div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(t.text_muted)
                    .child(format!("{} entry(ies)", view.panels.activity.len())),
            )
            .when(!view.panels.activity.is_empty(), |d| {
                d.child(
                    view.panel_button("adv-activity-clear", "Clear", move |_, cx| {
                        if let Some(v) = e_clear_act.upgrade() {
                            v.update(cx, |view, cx| {
                                let brain = view.brain.clone();
                                cx.spawn(async move |weak, cx| {
                                    polled("settings clear activity", async move {
                                        brain.clear_activity().await;
                                        let _ = weak.update(cx, |view, cx| {
                                            view.panels.activity.clear();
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
            })
            .into_any_element(),
        narrow,
        false,
    );

    let mut activity_list = div()
        .w_full()
        .px(px(ROW_PAD_X))
        .pb(px(14.0))
        .flex()
        .flex_col()
        .gap(px(6.0));
    if view.panels.activity.is_empty() {
        activity_list = activity_list.child(
            div()
                .text_size(px(12.0))
                .text_color(t.text_muted)
                .child("Nothing recorded in this session yet."),
        );
    } else {
        for item in view.panels.activity.iter().take(20) {
            let id = item.id;
            let e_undo = cx.entity().downgrade();
            activity_list = activity_list.child(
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
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.text_primary)
                                    .child(format!("{} - {}", item.action, item.target)),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.text_muted)
                                    .child(item.message.clone()),
                            ),
                    )
                    .when(item.undoable, |d| {
                        d.child(view.panel_button(
                            SharedString::from(format!("adv-undo-{id}")),
                            "Undo",
                            move |_, cx| {
                                if let Some(v) = e_undo.upgrade() {
                                    v.update(cx, |view, cx| {
                                        let brain = view.brain.clone();
                                        cx.spawn(async move |weak, cx| {
                                            polled("settings undo activity", async move {
                                                let res = brain.undo_activity(id).await;
                                                let next = brain.activity().await;
                                                let _ = weak.update(cx, |view, cx| {
                                                    match res {
                                                        Ok(msg) => {
                                                            view.panels.adv_note = Some(msg.into());
                                                            view.panels.adv_error = None;
                                                        }
                                                        Err(err) => {
                                                            view.panels.adv_error =
                                                                Some(err.into());
                                                        }
                                                    }
                                                    view.panels.activity = next;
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
                    }),
            );
        }
    }

    let activity_section = section(
        "Activity",
        Some("Recent actions taken by FlashRail during this session.".into()),
        vec![
            activity_header.into_any_element(),
            activity_list.into_any_element(),
        ],
        &t,
    );

    // --------------------------------------------------- IndexList & Exclusions
    let page = &view.panels.index_page;
    let mode_open = view
        .open_select()
        .is_some_and(|o| o.key.as_ref() == SELECT_INDEX_MODE);
    let current_mode = view.panels.index_mode.clone().unwrap_or_default();
    let mode_label = if current_mode.is_empty() {
        "All kinds".to_string()
    } else {
        current_mode.clone()
    };
    let e_mode = cx.entity().downgrade();

    let index_header = view.row_anchor(
        RowAnchor::AdvancedIndexList,
        "What FlashRail found",
        Some(format!(
            "Showing {} of {} indexed command(s). Set aliases, bind direct hotkeys, or hide individual items.",
            page.rows.len(),
            page.total
        ).into()),
        div()
            .when(narrow || compact, |d| d.w_full())
            .when(!(narrow || compact), |d| d.w(px(340.0)))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(div().flex_1().min_w_0().w_full().child(text_field(
                "adv-index-query",
                &view.panels.index_query_input,
                false,
                false,
                None,
                None,
                &t,
                None,
            )))
            .child(select_trigger(
                "adv-index-mode-select",
                SharedString::from(SELECT_INDEX_MODE),
                mode_label,
                mode_open,
                false,
                &view.trigger_bounds,
                &t,
                move |_, cx| {
                    if let Some(v) = e_mode.upgrade() {
                        v.update(cx, |view, cx| {
                            let mut opts = vec![SelectOption {
                                value: "".into(),
                                label: "All kinds".into(),
                            }];
                            for s in &view.panels.diagnostics.by_source {
                                opts.push(SelectOption {
                                    value: s.mode.clone().into(),
                                    label: format!("{} ({})", s.mode, s.count).into(),
                                });
                            }
                            let cur = view.panels.index_mode.clone().unwrap_or_default();
                            view.toggle_select(
                                SharedString::from(SELECT_INDEX_MODE),
                                opts,
                                SharedString::from(cur),
                                cx,
                            );
                        });
                    }
                },
            ))
            .into_any_element(),
        narrow || compact,
        false,
    );

    let mut index_rows_div = div()
        .w_full()
        .px(px(ROW_PAD_X))
        .pb(px(14.0))
        .flex()
        .flex_col()
        .gap(px(6.0));

    if page.rows.is_empty() {
        index_rows_div = index_rows_div.child(
            div()
                .text_size(px(12.0))
                .text_color(t.text_muted)
                .child("No indexed commands match the current filter."),
        );
    } else {
        for (idx, row) in page.rows.iter().take(40).enumerate() {
            let cmd_id = row.id.clone();
            let rec_key = format!("{KEY_INDEX_CMD_PREFIX}{}", row.id);
            let recording = view
                .recording_key()
                .is_some_and(|r| r.key.as_ref() == rec_key.as_str());
            let editing_alias = view.panels.index_alias_editing.as_deref() == Some(row.id.as_str());
            let cur_alias = row.alias.clone().unwrap_or_default();
            let cur_hotkey = row.hotkey.clone().unwrap_or_default();

            let id_alias_open = cmd_id.clone();
            let init_alias = cur_alias.clone();
            let id_alias_save = cmd_id.clone();
            let id_hide = cmd_id.clone();
            let next_hidden = !row.hidden;
            let rk_start = rec_key.clone();
            let rk_clear = rec_key.clone();
            let cmd_note = view.recorder_note_for(rec_key.as_str());
            let id_clear_hk = cmd_id.clone();

            let e_open_al = cx.entity().downgrade();
            let e_save_al = cx.entity().downgrade();
            let e_hide = cx.entity().downgrade();
            let e_hk_start = cx.entity().downgrade();
            let e_hk_cancel = cx.entity().downgrade();
            let e_hk_clear = cx.entity().downgrade();

            index_rows_div = index_rows_div.child(
                div()
                    .w_full()
                    .px(px(10.0))
                    .py(px(8.0))
                    .rounded(px(CONTROL_RADIUS))
                    .bg(t.control_bg)
                    .border_1()
                    .border_color(t.control_border)
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(1.0))
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.text_primary)
                                            .child(if cur_alias.is_empty() {
                                                row.title.clone()
                                            } else {
                                                format!("{} (alias: {cur_alias})", row.title)
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(t.text_muted)
                                            .child(row.mode.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(view.panel_button(
                                        SharedString::from(format!("adv-alias-btn-{idx}")),
                                        if editing_alias {
                                            "Cancel"
                                        } else if cur_alias.is_empty() {
                                            "Alias"
                                        } else {
                                            "Edit alias"
                                        },
                                        move |window, cx| {
                                            let id = id_alias_open.clone();
                                            let initial = init_alias.clone();
                                            if let Some(v) = e_open_al.upgrade() {
                                                v.update(cx, |view, cx| {
                                                    if view.panels.index_alias_editing.as_deref()
                                                        == Some(id.as_str())
                                                    {
                                                        view.panels.index_alias_editing = None;
                                                    } else {
                                                        view.panels.index_alias_editing = Some(id);
                                                        view.panels.index_alias_input.update(
                                                            cx,
                                                            |f, cx| {
                                                                f.set_value(initial, window, cx)
                                                            },
                                                        );
                                                    }
                                                    cx.notify();
                                                });
                                            }
                                        },
                                    ))
                                    .child(key_recorder(
                                        &format!("adv-hk-{idx}"),
                                        &cur_hotkey,
                                        recording,
                                        cmd_note,
                                        &t,
                                        move |_, cx| {
                                            let rk = rk_start.clone();
                                            if let Some(v) = e_hk_start.upgrade() {
                                                v.update(cx, |view, cx| {
                                                    view.start_recording_key(rk, cx)
                                                });
                                            }
                                        },
                                        Some(Box::new(move |_, cx| {
                                            if let Some(v) = e_hk_cancel.upgrade() {
                                                v.update(cx, |view, cx| {
                                                    view.cancel_recording_key(cx)
                                                });
                                            }
                                        })),
                                        Some(Box::new(move |_, cx| {
                                            let id = id_clear_hk.clone();
                                            let rk = rk_clear.clone();
                                            if let Some(v) = e_hk_clear.upgrade() {
                                                v.update(cx, |view, cx| {
                                                    view.clear_recorder_note_for(rk.as_str());
                                                    view.status_note = Some("Shortcut cleared".into());
                                                    panels::save_command_hotkey(
                                                        view,
                                                        id,
                                                        String::new(),
                                                        cx,
                                                    );
                                                });
                                            }
                                        })),
                                    ))
                                    .child(view.panel_button(
                                        SharedString::from(format!("adv-hide-{idx}")),
                                        if row.hidden { "Unhide" } else { "Hide" },
                                        move |_, cx| {
                                            let id = id_hide.clone();
                                            if let Some(v) = e_hide.upgrade() {
                                                v.update(cx, |view, cx| {
                                                    let brain = view.brain.clone();
                                                    cx.spawn(async move |weak, cx| {
                                                        polled(
                                                            "settings toggle hidden command",
                                                            async move {
                                                                let res = brain
                                                                    .set_hidden(id, next_hidden)
                                                                    .await;
                                                                let _ =
                                                                    weak.update(cx, |view, cx| {
                                                                        if let Ok(prefs) = res {
                                                                            view.prefs
                                                                                .sources
                                                                                .hidden = prefs
                                                                                .sources
                                                                                .hidden
                                                                                .clone();
                                                                            view.last_saved_prefs
                                                                                .sources
                                                                                .hidden = prefs
                                                                                .sources
                                                                                .hidden;
                                                                        }
                                                                        panels::refresh_index_rows(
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
                    )
                    .when(editing_alias, |d| {
                        d.child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(div().flex_1().min_w_0().w_full().child(text_field(
                                    SharedString::from(format!("adv-alias-in-{idx}")),
                                    &view.panels.index_alias_input,
                                    false,
                                    false,
                                    None,
                                    None,
                                    &t,
                                    None,
                                )))
                                .child(view.panel_button(
                                    SharedString::from(format!("adv-alias-save-{idx}")),
                                    "Save alias",
                                    move |_, cx| {
                                        let id = id_alias_save.clone();
                                        if let Some(v) = e_save_al.upgrade() {
                                            v.update(cx, |view, cx| {
                                                let alias = view
                                                    .panels
                                                    .index_alias_input
                                                    .read(cx)
                                                    .value()
                                                    .trim()
                                                    .to_string();
                                                view.panels.index_alias_editing = None;
                                                let brain = view.brain.clone();
                                                cx.spawn(async move |weak, cx| {
                                                    polled(
                                                        "settings set command alias",
                                                        async move {
                                                            let res =
                                                                brain.set_alias(id, alias).await;
                                                            let _ = weak.update(cx, |view, cx| {
                                                                if let Ok(prefs) = res {
                                                                    view.prefs.aliases =
                                                                        prefs.aliases.clone();
                                                                    view.last_saved_prefs.aliases =
                                                                        prefs.aliases;
                                                                }
                                                                panels::refresh_index_rows(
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
                        )
                    }),
            );
        }
    }

    // --------------------------------------------------------- Hidden entries
    let e_excl_add = cx.entity().downgrade();
    let e_excl_rm = cx.entity().downgrade();
    let hidden_header = view.row_anchor(
        RowAnchor::AdvancedHiddenEntries,
        "Hidden entries",
        Some(
            "Words excluded from launcher results (matched case-insensitively against titles)."
                .into(),
        ),
        div()
            .when(narrow || compact, |d| d.w_full())
            .when(!(narrow || compact), |d| d.w(px(260.0)))
            .child(text_field(
                "adv-excluded-input",
                &view.panels.adv_excluded_input,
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
    let hidden_list = div()
        .w_full()
        .px(px(ROW_PAD_X))
        .pb(px(14.0))
        .child(editable_list(
            "adv-excluded-list",
            &view.prefs.sources.excluded,
            "No excluded terms added.",
            "Add term",
            &t,
            move |window, cx| {
                if let Some(v) = e_excl_add.upgrade() {
                    v.update(cx, |view, cx| {
                        let term = view
                            .panels
                            .adv_excluded_input
                            .read(cx)
                            .value()
                            .trim()
                            .to_string();
                        if term.is_empty() {
                            return;
                        }
                        view.panels
                            .adv_excluded_input
                            .update(cx, |f, cx| f.set_value("", window, cx));
                        view.update_prefs(
                            |p| {
                                if !p
                                    .sources
                                    .excluded
                                    .iter()
                                    .any(|e| e.eq_ignore_ascii_case(&term))
                                {
                                    p.sources.excluded.push(term);
                                }
                            },
                            cx,
                        );
                    });
                }
            },
            move |idx, _, cx| {
                if let Some(v) = e_excl_rm.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(
                            |p| {
                                if idx < p.sources.excluded.len() {
                                    p.sources.excluded.remove(idx);
                                }
                            },
                            cx,
                        );
                    });
                }
            },
        ));

    // --------------------------------------------------- Rebuild & Usage
    let e_rebuild = cx.entity().downgrade();
    let rebuild_row = view.row_anchor(
        RowAnchor::AdvancedRebuildIndex,
        "Rebuild the index",
        Some(
            format!(
                "{} indexed command(s) across {} source(s).",
                diag.indexed_commands,
                diag.by_source.len()
            )
            .into(),
        ),
        view.panel_button("adv-rebuild-index", "Rebuild now", move |_, cx| {
            if let Some(v) = e_rebuild.upgrade() {
                v.update(cx, |view, cx| {
                    let brain = view.brain.clone();
                    cx.spawn(async move |weak, cx| {
                        polled("settings rebuild index", async move {
                            brain.rebuild_index().await;
                            let _ = weak.update(cx, |view, cx| {
                                view.panels.adv_note = Some("Index rebuild started.".into());
                                panels::refresh_advanced(view, cx);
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

    let forget_armed = view.is_action_armed("adv-forget-usage");
    let e_forget = cx.entity().downgrade();
    let usage_row = view.row_anchor(
        RowAnchor::AdvancedUsageHistory,
        "Usage history",
        Some(
            format!(
                "{} distinct entry(ies) ranked by frecency. Forgetting resets ranking order.",
                diag.launched_entries
            )
            .into(),
        ),
        confirm_button(
            "adv-forget-usage",
            "Forget history",
            "Forget all usage?",
            forget_armed,
            &t,
            move |_, cx| {
                if let Some(v) = e_forget.upgrade() {
                    v.update(cx, |view, cx| {
                        if view.confirm_or_arm("adv-forget-usage", cx) {
                            let brain = view.brain.clone();
                            cx.spawn(async move |weak, cx| {
                                polled("settings clear usage history", async move {
                                    let res = brain.clear_usage_history().await;
                                    let _ = weak.update(cx, |view, cx| {
                                        match res {
                                            Ok(()) => {
                                                view.panels.adv_note =
                                                    Some("Usage history cleared.".into());
                                                view.panels.adv_error = None;
                                            }
                                            Err(err) => {
                                                view.panels.adv_error = Some(err.into());
                                            }
                                        }
                                        panels::refresh_advanced(view, cx);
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

    let index_section = section(
        "Index & exclusions",
        Some("Browse indexed commands, exclude noisy entries, rebuild the index, or clear ranking history.".into()),
        vec![
            index_header.into_any_element(),
            index_rows_div.into_any_element(),
            div()
                .w_full()
                .flex()
                .flex_col()
                .child(hidden_header)
                .child(hidden_list)
                .into_any_element(),
            rebuild_row.into_any_element(),
            usage_row.into_any_element(),
        ],
        &t,
    );

    // --------------------------------------------------- Diagnostics & Data
    let summon_ms = timings
        .median_ms
        .map(|m| format!("{m} ms"))
        .unwrap_or_else(|| "-".into());
    let cold_ms = timings
        .cold_start_ms
        .map(|m| format!("{m} ms"))
        .unwrap_or_else(|| "-".into());
    let hook_status = if !diag.keyboard_hook_installed {
        "Not installed (no hook features enabled)".to_string()
    } else if diag.keyboard_keys_seen == 0 {
        "Installed, 0 keys seen yet".to_string()
    } else {
        format!("Active ({} keys seen)", diag.keyboard_keys_seen)
    };

    let diag_card = div()
        .w_full()
        .px(px(ROW_PAD_X))
        .py(px(12.0))
        .flex()
        .flex_wrap()
        .gap(px(12.0))
        .child(
            div()
                .text_size(px(12.0))
                .text_color(t.text_secondary)
                .child(format!("Summon median: {summon_ms}")),
        )
        .child(
            div()
                .text_size(px(12.0))
                .text_color(t.text_secondary)
                .child(format!("Startup: {cold_ms}")),
        )
        .child(
            div()
                .text_size(px(12.0))
                .text_color(t.text_secondary)
                .child(format!("Keyboard hook: {hook_status}")),
        );

    let e_data_dir = cx.entity().downgrade();
    let data_folder_row = view.row_anchor(
        RowAnchor::AdvancedDataFolder,
        "Data folder",
        Some(if diag.data_dir.is_empty() {
            "Where preferences, history, and logs live on disk.".into()
        } else {
            diag.data_dir.clone().into()
        }),
        view.panel_button("adv-open-data-folder", "Open folder", move |_, cx| {
            if let Some(v) = e_data_dir.upgrade() {
                v.update(cx, |view, cx| {
                    let brain = view.brain.clone();
                    cx.spawn(async move |weak, cx| {
                        polled("settings open data folder", async move {
                            let res = brain.open_data_folder().await;
                            let _ = weak.update(cx, |view, cx| {
                                if let Err(err) = res {
                                    view.panels.adv_error = Some(err.into());
                                    cx.notify();
                                }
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

    let e_log = cx.entity().downgrade();
    let log_row = view.row_anchor(
        RowAnchor::AdvancedLog,
        "Log",
        Some("Open the rotating diagnostic log file in your default editor.".into()),
        view.panel_button("adv-open-log", "Open log", move |_, cx| {
            if let Some(v) = e_log.upgrade() {
                v.update(cx, |view, cx| {
                    let brain = view.brain.clone();
                    cx.spawn(async move |weak, cx| {
                        polled("settings open log", async move {
                            let res = brain.open_log().await;
                            let _ = weak.update(cx, |view, cx| {
                                if let Err(err) = res {
                                    view.panels.adv_error = Some(err.into());
                                    cx.notify();
                                }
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

    let e_det = cx.entity().downgrade();
    let detailed_log_row = view.row_anchor(
        RowAnchor::AdvancedDetailedLog,
        "Detailed logging",
        Some(
            "Include per-keystroke and per-summon timing lines in the log while troubleshooting."
                .into(),
        ),
        toggle(
            "adv-detailed-log",
            view.prefs.general.detailed_log,
            false,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_det.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.general.detailed_log = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let e_export = cx.entity().downgrade();
    let export_hint = match &view.panels.exported_diag_path {
        Some(path) => format!("Written to: {path}"),
        None => "Writes a scrubbed diagnostic bundle (without secrets) into your data folder."
            .to_string(),
    };
    let export_row = view.row_anchor(
        RowAnchor::AdvancedExportDiagnostics,
        "Export diagnostics",
        Some(export_hint.into()),
        view.panel_button("adv-export-diagnostics", "Export bundle", move |_, cx| {
            if let Some(v) = e_export.upgrade() {
                v.update(cx, |view, cx| {
                    let brain = view.brain.clone();
                    cx.spawn(async move |weak, cx| {
                        polled("settings export diagnostics", async move {
                            let res = brain.export_diagnostics().await;
                            let _ = weak.update(cx, |view, cx| {
                                match res {
                                    Ok(path) => {
                                        view.panels.exported_diag_path = Some(path.into());
                                        view.panels.adv_error = None;
                                    }
                                    Err(err) => {
                                        view.panels.adv_error = Some(err.into());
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

    let mut data_rows = vec![
        diag_card.into_any_element(),
        data_folder_row.into_any_element(),
        log_row.into_any_element(),
        detailed_log_row.into_any_element(),
        export_row.into_any_element(),
    ];
    if let Some(err) = view.panels.adv_error.clone() {
        data_rows.push(
            div()
                .w_full()
                .px(px(ROW_PAD_X))
                .pb(px(10.0))
                .child(notice_banner(err, true, &t))
                .into_any_element(),
        );
    }
    if let Some(note) = view.panels.adv_note.clone() {
        data_rows.push(
            div()
                .w_full()
                .px(px(ROW_PAD_X))
                .pb(px(10.0))
                .child(notice_banner(note, false, &t))
                .into_any_element(),
        );
    }

    let data_section = section(
        "Diagnostics & data",
        Some("Live timings, hook telemetry, log files, and scrubbed support bundles.".into()),
        data_rows,
        &t,
    );

    div()
        .w_full()
        .flex()
        .flex_col()
        .child(activity_section)
        .child(index_section)
        .child(data_section)
}
