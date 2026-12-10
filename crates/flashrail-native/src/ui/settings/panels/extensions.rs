//! Extensions panel (6 `RowAnchor`s).
//!
//! Manages Store preferences (Windows-only filter, update checks, auto-update,
//! DPAPI-sealed GitHub token), Node.js runtime readiness, installed extensions
//! with provenance & update actions, expandable per-extension preferences,
//! two-click uninstall, live capability grants, and per-extension resource cost
//! telemetry.

use flashrail_core::store::updates::Doing;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, Context, Div, FontWeight, IntoElement, ParentElement, SharedString, Styled,
};

use crate::ui::guard::polled;
use crate::ui::settings::controls::{
    confirm_button, notice_banner, section, text_field, toggle, CONTROL_RADIUS, ROW_PAD_X,
};
use crate::ui::settings::panels;
use crate::ui::settings::search::RowAnchor;
use crate::ui::settings::SettingsView;

fn format_mb_opt(bytes: Option<u64>) -> String {
    match bytes {
        Some(b) => format!("{:.1} MB", b as f64 / (1024.0 * 1024.0)),
        None => "-".to_string(),
    }
}

/// Renders the Extensions panel with all 6 `RowAnchor`s painted cleanly.
pub fn render(
    view: &SettingsView,
    narrow: bool,
    compact: bool,
    cx: &mut Context<SettingsView>,
) -> Div {
    let t = view.tokens;
    let store = &view.prefs.store;
    let updates = &view.panels.extension_updates;

    // -------------------------------------------------------- Store preferences
    let e_win = cx.entity().downgrade();
    let win_only_row = view.row_anchor(
        RowAnchor::ExtensionsWindowsOnly,
        "Only Windows extensions",
        Some("Hide store listings that do not declare Windows support.".into()),
        toggle(
            "ext-windows-only",
            store.windows_only,
            false,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_win.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.store.windows_only = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let e_chk_toggle = cx.entity().downgrade();
    let e_chk_now = cx.entity().downgrade();
    let e_upd_all = cx.entity().downgrade();
    let behind_count = updates.behind.len();
    let check_updates_row = view.row_anchor(
        RowAnchor::ExtensionsCheckUpdates,
        "Check for extension updates",
        Some(match &updates.doing {
            Doing::Checking => "Checking store for newer extension revisions...".into(),
            Doing::Applying { title, done, total } => {
                format!("Updating {title} ({done} of {total})...").into()
            }
            Doing::Nothing if behind_count > 0 => {
                format!("{behind_count} installed extension(s) have newer revisions.").into()
            }
            Doing::Nothing => {
                "Checks at most once every 6 hours on summon when store extensions are installed."
                    .into()
            }
        }),
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(toggle(
                "ext-check-updates",
                store.check_updates,
                false,
                &t,
                move |next, _, cx| {
                    if let Some(v) = e_chk_toggle.upgrade() {
                        v.update(cx, |view, cx| {
                            view.update_prefs(|p| p.store.check_updates = next, cx);
                        });
                    }
                },
            ))
            .child(
                view.panel_button("ext-check-now", "Check now", move |_, cx| {
                    if let Some(v) = e_chk_now.upgrade() {
                        v.update(cx, |view, cx| {
                            let brain = view.brain.clone();
                            cx.spawn(async move |weak, cx| {
                                polled("settings check extension updates", async move {
                                    brain.check_extension_updates(true).await;
                                    let _ = weak.update(cx, |view, cx| {
                                        panels::refresh_extensions(view, cx);
                                    });
                                })
                                .await
                            })
                            .detach();
                        });
                    }
                }),
            )
            .when(behind_count > 0, |d| {
                d.child(
                    view.panel_button("ext-update-all", "Update all", move |_, cx| {
                        if let Some(v) = e_upd_all.upgrade() {
                            v.update(cx, |view, cx| {
                                let brain = view.brain.clone();
                                cx.spawn(async move |weak, cx| {
                                    polled("settings apply all extension updates", async move {
                                        let res = brain.apply_extension_updates(None).await;
                                        let _ = weak.update(cx, |view, cx| {
                                            if let Err(err) = res {
                                                view.panels.ext_error = Some(err.into());
                                            }
                                            panels::refresh_extensions(view, cx);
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

    let e_auto = cx.entity().downgrade();
    let auto_update_row = view.row_anchor(
        RowAnchor::ExtensionsAutoUpdate,
        "Install extension updates automatically",
        Some("Applies updates that need no new capabilities. Updates requesting new permissions always wait for you.".into()),
        toggle(
            "ext-auto-update",
            store.auto_update,
            !store.check_updates,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_auto.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.store.auto_update = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        !store.check_updates,
    );

    let e_toggle_tok = cx.entity().downgrade();
    let e_save_tok = cx.entity().downgrade();
    let token_row = view.row_anchor(
        RowAnchor::ExtensionsGithubToken,
        "GitHub token",
        Some("Optional token sealed with Windows DPAPI to raise GitHub's 60 req/hr unauthenticated store limit.".into()),
        div()
            .when(narrow || compact, |d| d.w_full())
            .when(!(narrow || compact), |d| d.w(px(340.0)))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(div().flex_1().min_w_0().w_full().child(text_field(
                "ext-github-token",
                &view.panels.ext_token_input,
                true,
                false,
                Some(view.panels.ext_token_revealed),
                None,
                &t,
                Some(Box::new(move |window, cx| {
                    if let Some(v) = e_toggle_tok.upgrade() {
                        v.update(cx, |view, cx| {
                            let next = !view.panels.ext_token_revealed;
                            view.panels.ext_token_revealed = next;
                            view.panels
                                .ext_token_input
                                .update(cx, |f, cx| f.set_masked(!next, window, cx));
                            cx.notify();
                        });
                    }
                })),
            )))
            .when(view.panels.ext_token_dirty, |d| {
                d.child(
                    view.panel_button("ext-github-token-save", "Save", move |_, cx| {
                        if let Some(v) = e_save_tok.upgrade() {
                            v.update(cx, |view, cx| view.flush_extensions_token(cx));
                        }
                    }),
                )
            })
            .into_any_element(),
        narrow || compact,
        false,
    );

    let store_section = section(
        "Extension store",
        Some("Catalogue filtering, update checks, and optional GitHub rate-limit token.".into()),
        vec![
            win_only_row.into_any_element(),
            check_updates_row.into_any_element(),
            auto_update_row.into_any_element(),
            token_row.into_any_element(),
        ],
        &t,
    );

    // --------------------------------------------------- Installed extensions
    let node_ready = view.panels.diagnostics.node_installed;
    let installed = &view.panels.installed_extensions;
    let installed_header = view.row_anchor(
        RowAnchor::ExtensionsInstalled,
        "Installed extensions",
        Some(if node_ready {
            "Node.js runtime is ready. Extensions run isolated, each command in its own worker."
                .into()
        } else {
            "Node.js runtime was not detected. Extensions require Node to run.".into()
        }),
        div()
            .text_size(px(12.0))
            .text_color(t.text_muted)
            .child(format!("{} installed", installed.len()))
            .into_any_element(),
        narrow,
        false,
    );

    let mut installed_list = div()
        .w_full()
        .px(px(ROW_PAD_X))
        .pb(px(14.0))
        .flex()
        .flex_col()
        .gap(px(8.0));

    if let Some(err) = view.panels.ext_error.clone() {
        installed_list = installed_list.child(notice_banner(err, true, &t));
    }
    if let Some(note) = view.panels.ext_note.clone() {
        installed_list = installed_list.child(notice_banner(note, false, &t));
    }

    if installed.is_empty() {
        installed_list = installed_list.child(
            div()
                .text_size(px(12.0))
                .text_color(t.text_muted)
                .child("No extensions installed yet."),
        );
    } else {
        for (idx, ext) in installed.iter().enumerate() {
            let ext_id = ext.extension.clone();
            let has_update = updates.behind.iter().any(|b| b.extension == ext.extension);
            let is_expanded = view.panels.ext_expanded.as_deref() == Some(ext.extension.as_str());
            let confirm_key = format!("ext-uninstall-{}", ext.extension);
            let armed = view.is_action_armed(&confirm_key);
            let origin_tag = match ext.source.as_str() {
                "store" => "Store",
                "folder" => "Local folder",
                _ => "Installed",
            };

            let ext_upd = ext_id.clone();
            let ext_prefs = ext_id.clone();
            let ext_rm = ext_id.clone();
            let e_upd = cx.entity().downgrade();
            let e_prefs = cx.entity().downgrade();
            let e_rm = cx.entity().downgrade();

            let mut card = div()
                .w_full()
                .px(px(12.0))
                .py(px(10.0))
                .rounded(px(CONTROL_RADIUS))
                .bg(t.control_bg)
                .border_1()
                .border_color(if has_update {
                    t.focus_ring
                } else {
                    t.control_border
                })
                .flex()
                .flex_col()
                .gap(px(8.0))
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
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .text_size(px(13.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.text_primary)
                                        .child(if has_update {
                                            format!("{} (Update available)", ext.title)
                                        } else {
                                            ext.title.clone()
                                        }),
                                )
                                .child(div().text_size(px(11.5)).text_color(t.text_muted).child(
                                    format!("{origin_tag} | {} command(s)", ext.commands.len()),
                                )),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap(px(6.0))
                                .when(has_update, |d| {
                                    d.child(view.panel_button(
                                        SharedString::from(format!("ext-update-{idx}")),
                                        "Update",
                                        move |_, cx| {
                                            let id = ext_upd.clone();
                                            if let Some(v) = e_upd.upgrade() {
                                                v.update(cx, |view, cx| {
                                                    let brain = view.brain.clone();
                                                    cx.spawn(async move |weak, cx| {
                                                        polled(
                                                            "settings update extension",
                                                            async move {
                                                                let res = brain
                                                                    .apply_extension_updates(Some(
                                                                        id,
                                                                    ))
                                                                    .await;
                                                                let _ =
                                                                    weak.update(cx, |view, cx| {
                                                                        if let Err(err) = res {
                                                                            view.panels.ext_error =
                                                                                Some(err.into());
                                                                        }
                                                                        panels::refresh_extensions(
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
                                    ))
                                })
                                .child(view.panel_button(
                                    SharedString::from(format!("ext-prefs-{idx}")),
                                    if is_expanded {
                                        "Hide settings"
                                    } else {
                                        "Settings"
                                    },
                                    move |_, cx| {
                                        let id = ext_prefs.clone();
                                        if let Some(v) = e_prefs.upgrade() {
                                            v.update(cx, |view, cx| {
                                                if view.panels.ext_expanded.as_deref()
                                                    == Some(id.as_str())
                                                {
                                                    view.panels.ext_expanded = None;
                                                    cx.notify();
                                                } else {
                                                    view.panels.ext_expanded = Some(id.clone());
                                                    panels::load_extension_prefs(view, id, cx);
                                                }
                                            });
                                        }
                                    },
                                ))
                                .child(confirm_button(
                                    SharedString::from(format!("ext-remove-{idx}")),
                                    "Remove",
                                    "Uninstall?",
                                    armed,
                                    &t,
                                    move |_, cx| {
                                        let key = confirm_key.clone();
                                        let id = ext_rm.clone();
                                        if let Some(v) = e_rm.upgrade() {
                                            v.update(cx, |view, cx| {
                                                if view.confirm_or_arm(&key, cx) {
                                                    let brain = view.brain.clone();
                                                    cx.spawn(async move |weak, cx| {
                                                        polled(
                                                            "settings uninstall extension",
                                                            async move {
                                                                let res =
                                                                    brain.store_uninstall(id).await;
                                                                let _ =
                                                                    weak.update(cx, |view, cx| {
                                                                        match res {
                                                                            Ok(msg) => {
                                                                                view.panels
                                                                                    .ext_error =
                                                                                    None;
                                                                                view.panels
                                                                                    .ext_note =
                                                                                    Some(
                                                                                        msg.into(),
                                                                                    );
                                                                            }
                                                                            Err(err) => {
                                                                                view.panels
                                                                                    .ext_error =
                                                                                    Some(
                                                                                        err.into(),
                                                                                    );
                                                                            }
                                                                        }
                                                                        panels::refresh_extensions(
                                                                            view, cx,
                                                                        );
                                                                    });
                                                            },
                                                        )
                                                        .await
                                                    })
                                                    .detach();
                                                }
                                            });
                                        }
                                    },
                                )),
                        ),
                );

            if is_expanded {
                let prefs = view.panels.ext_prefs.get(&ext.extension).cloned();
                match prefs {
                    None => {
                        card = card.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.text_muted)
                                .child("Loading extension preferences..."),
                        );
                    }
                    Some(list) if list.is_empty() => {
                        card = card.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.text_muted)
                                .child("This extension declares no configurable preferences."),
                        );
                    }
                    Some(list) => {
                        let mut box_div = div()
                            .w_full()
                            .pt(px(6.0))
                            .border_t_1()
                            .border_color(t.row_hairline)
                            .flex()
                            .flex_col()
                            .gap(px(6.0));
                        for (p_idx, pref) in list.iter().enumerate() {
                            let scope = if pref.command_title.is_empty() {
                                pref.title.clone()
                            } else {
                                format!("{} - {}", pref.command_title, pref.title)
                            };
                            let ext_s = ext.extension.clone();
                            let cmd_s = pref.command.clone();
                            let name_s = pref.name.clone();
                            let e_set = cx.entity().downgrade();

                            if pref.kind == "checkbox" {
                                let checked = pref.value.as_bool().unwrap_or(false);
                                box_div = box_div.child(
                                    div()
                                        .w_full()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(8.0))
                                        .child(
                                            div()
                                                .text_size(px(12.0))
                                                .text_color(t.text_primary)
                                                .child(scope),
                                        )
                                        .child(toggle(
                                            SharedString::from(format!(
                                                "ext-pref-cb-{idx}-{p_idx}"
                                            )),
                                            checked,
                                            false,
                                            &t,
                                            move |next, _, cx| {
                                                let ext_s = ext_s.clone();
                                                let cmd_s = cmd_s.clone();
                                                let name_s = name_s.clone();
                                                if let Some(v) = e_set.upgrade() {
                                                    v.update(cx, |view, cx| {
                                                        panels::save_extension_pref(
                                                            view,
                                                            ext_s,
                                                            cmd_s,
                                                            name_s,
                                                            serde_json::Value::Bool(next),
                                                            cx,
                                                        );
                                                    });
                                                }
                                            },
                                        )),
                                );
                            } else {
                                let val_summary = if pref.kind == "password" {
                                    if pref.value.as_bool().unwrap_or(false) {
                                        "Sealed secret is set".to_string()
                                    } else {
                                        "Not set".to_string()
                                    }
                                } else {
                                    match &pref.value {
                                        serde_json::Value::String(s) if !s.is_empty() => s.clone(),
                                        serde_json::Value::Null => "Default".to_string(),
                                        other => other.to_string(),
                                    }
                                };
                                let editing_key =
                                    format!("{}:{}:{}", ext.extension, pref.command, pref.name);
                                let is_editing = view.panels.ext_pref_editing.as_deref()
                                    == Some(editing_key.as_str());
                                let edit_key_open = editing_key.clone();
                                let e_open_edit = cx.entity().downgrade();
                                let e_commit_edit = cx.entity().downgrade();
                                let is_secret = pref.kind == "password";

                                box_div = box_div.child(
                                    div()
                                        .w_full()
                                        .flex()
                                        .flex_col()
                                        .gap(px(4.0))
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
                                                        .text_size(px(12.0))
                                                        .text_color(t.text_primary)
                                                        .child(format!("{scope}: {val_summary}")),
                                                )
                                                .child(view.panel_button(
                                                    SharedString::from(format!(
                                                        "ext-pref-edit-{idx}-{p_idx}"
                                                    )),
                                                    if is_editing { "Cancel" } else { "Edit" },
                                                    move |window, cx| {
                                                        let k = edit_key_open.clone();
                                                        if let Some(v) = e_open_edit.upgrade() {
                                                            v.update(cx, |view, cx| {
                                                                if view
                                                                    .panels
                                                                    .ext_pref_editing
                                                                    .as_deref()
                                                                    == Some(k.as_str())
                                                                {
                                                                    view.panels.ext_pref_editing =
                                                                        None;
                                                                } else {
                                                                    view.panels.ext_pref_editing =
                                                                        Some(k);
                                                                    view.panels
                                                                        .ext_pref_value_input
                                                                        .update(cx, |f, cx| {
                                                                            f.set_masked(
                                                                                is_secret, window,
                                                                                cx,
                                                                            );
                                                                            f.set_value(
                                                                                "", window, cx,
                                                                            );
                                                                        });
                                                                }
                                                                cx.notify();
                                                            });
                                                        }
                                                    },
                                                )),
                                        )
                                        .when(is_editing, |d| {
                                            let ext_c = ext_s.clone();
                                            let cmd_c = cmd_s.clone();
                                            let name_c = name_s.clone();
                                            d.child(
                                                div()
                                                    .w_full()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(8.0))
                                                    .child(div().flex_1().min_w_0().w_full().child(
                                                        text_field(
                                                            SharedString::from(format!(
                                                                "ext-pref-val-{idx}-{p_idx}"
                                                            )),
                                                            &view.panels.ext_pref_value_input,
                                                            true,
                                                            false,
                                                            None,
                                                            None,
                                                            &t,
                                                            None,
                                                        ),
                                                    ))
                                                    .child(view.panel_button(
                                                        SharedString::from(format!(
                                                            "ext-pref-save-{idx}-{p_idx}"
                                                        )),
                                                        "Save",
                                                        move |_, cx| {
                                                            let ext_c = ext_c.clone();
                                                            let cmd_c = cmd_c.clone();
                                                            let name_c = name_c.clone();
                                                            if let Some(v) = e_commit_edit.upgrade()
                                                            {
                                                                v.update(cx, |view, cx| {
                                                                    let val = view
                                                                        .panels
                                                                        .ext_pref_value_input
                                                                        .read(cx)
                                                                        .value()
                                                                        .trim()
                                                                        .to_string();
                                                                    view.panels.ext_pref_editing =
                                                                        None;
                                                                    panels::save_extension_pref(
                                                                        view,
                                                                        ext_c,
                                                                        cmd_c,
                                                                        name_c,
                                                                        serde_json::Value::String(
                                                                            val,
                                                                        ),
                                                                        cx,
                                                                    );
                                                                });
                                                            }
                                                        },
                                                    )),
                                            )
                                        }),
                                );
                            }
                        }
                        card = card.child(box_div);
                    }
                }
            }

            installed_list = installed_list.child(card);
        }
    }

    // Live resource cost table (when any cost data is available)
    if !view.panels.extension_costs.is_empty() {
        let mut cost_box = div()
            .w_full()
            .mt(px(6.0))
            .p(px(10.0))
            .rounded(px(CONTROL_RADIUS))
            .bg(t.control_bg)
            .border_1()
            .border_color(t.control_border)
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(
                div()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.text_primary)
                    .child("What they cost (this run)"),
            );
        for c in &view.panels.extension_costs {
            let cold = c
                .cold_ms
                .map(|m| format!("{m} ms"))
                .unwrap_or_else(|| "-".into());
            let warm = c
                .warm_ms
                .map(|m| format!("{m} ms"))
                .unwrap_or_else(|| "-".into());
            cost_box = cost_box.child(
                div()
                    .w_full()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .text_size(px(11.5))
                    .text_color(t.text_secondary)
                    .child(c.extension.clone())
                    .child(format!(
                        "Cold: {cold} | Warm: {warm} | Peak: {} | Active workers: {}",
                        format_mb_opt(c.held_bytes),
                        c.running.len()
                    )),
            );
        }
        installed_list = installed_list.child(cost_box);
    }

    // --------------------------------------------------- Permissions section
    let perms_header = view.row_anchor(
        RowAnchor::ExtensionsPermissions,
        "Permissions",
        Some("Capabilities each installed extension is allowed to reach without stopping to ask again.".into()),
        div()
            .text_size(px(12.0))
            .text_color(t.text_muted)
            .child(format!("{} grant group(s)", view.panels.extension_grants.len()))
            .into_any_element(),
        narrow,
        false,
    );

    let mut perms_list = div()
        .w_full()
        .px(px(ROW_PAD_X))
        .pb(px(14.0))
        .flex()
        .flex_col()
        .gap(px(8.0));

    let mut any_perm_row = false;
    for (e_idx, ext) in installed.iter().enumerate() {
        if ext.permissions.is_empty() {
            continue;
        }
        any_perm_row = true;
        let mut group = div()
            .w_full()
            .p(px(10.0))
            .rounded(px(CONTROL_RADIUS))
            .bg(t.control_bg)
            .border_1()
            .border_color(t.control_border)
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.text_primary)
                    .child(ext.title.clone()),
            );
        for (p_idx, perm) in ext.permissions.iter().enumerate() {
            let ext_id = ext.extension.clone();
            let cap = perm.capability;
            let e_perm = cx.entity().downgrade();
            group = group.child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(t.text_secondary)
                            .child(perm.plainly),
                    )
                    .child(toggle(
                        SharedString::from(format!("ext-perm-{e_idx}-{p_idx}")),
                        perm.granted,
                        false,
                        &t,
                        move |next, _, cx| {
                            let ext_id = ext_id.clone();
                            if let Some(v) = e_perm.upgrade() {
                                v.update(cx, |view, cx| {
                                    let brain = view.brain.clone();
                                    cx.spawn(async move |weak, cx| {
                                        polled("settings toggle extension permission", async move {
                                            if next {
                                                let _ = brain
                                                    .grant_extension_permission(ext_id, cap)
                                                    .await;
                                            } else {
                                                brain.revoke_extension_grant(ext_id, cap).await;
                                            }
                                            let _ = weak.update(cx, |view, cx| {
                                                panels::refresh_extensions(view, cx);
                                            });
                                        })
                                        .await
                                    })
                                    .detach();
                                });
                            }
                        },
                    )),
            );
        }
        perms_list = perms_list.child(group);
    }
    if !any_perm_row {
        perms_list = perms_list.child(
            div()
                .text_size(px(12.0))
                .text_color(t.text_muted)
                .child("No extension capability grants recorded."),
        );
    }

    let installed_section = section(
        "Installed & permissions",
        Some(
            "Manage installed extensions, their settings, capability grants, and runtime costs."
                .into(),
        ),
        vec![
            installed_header.into_any_element(),
            installed_list.into_any_element(),
            perms_header.into_any_element(),
            perms_list.into_any_element(),
        ],
        &t,
    );

    div()
        .w_full()
        .flex()
        .flex_col()
        .child(div().w_full().pb(px(14.0)).child(notice_banner(
            "No-view extension commands and the Extension Store run natively. Custom interactive extension views are not in the native app yet.",
            false,
            &t,
        )))
        .child(store_section)
        .child(installed_section)
}
