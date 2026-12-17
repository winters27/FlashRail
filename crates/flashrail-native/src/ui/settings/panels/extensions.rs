//! Extensions panel (6 `RowAnchor`s).
//!
//! Manages Store preferences (Windows-only filter, update checks, auto-update,
//! DPAPI-sealed GitHub token), Node.js runtime readiness, installed extensions
//! with provenance & update actions, expandable per-extension preferences,
//! two-click uninstall, live capability grants, and per-extension resource cost
//! telemetry.

use flashrail_core::store::updates::Doing;
use gpui_kit::prelude::{FluentBuilder, InteractiveElement, StatefulInteractiveElement};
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
        .pt(px(10.0))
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
                                format!("{} · {}", pref.command_title, pref.title)
                            };
                            let ext_s = ext.extension.clone();
                            let cmd_s = pref.command.clone();
                            let name_s = pref.name.clone();
                            let e_set = cx.entity().downgrade();
                            let is_missing_required = pref.required
                                && match &pref.value {
                                    serde_json::Value::Null => true,
                                    serde_json::Value::String(s) => s.trim().is_empty(),
                                    serde_json::Value::Bool(b) if pref.kind == "password" => !*b,
                                    _ => false,
                                };
                            let label_row = div()
                                .flex()
                                .items_center()
                                .flex_wrap()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.text_primary)
                                        .child(scope.clone()),
                                )
                                .when(pref.required, |r| {
                                    r.child(
                                        div()
                                            .px(px(5.0))
                                            .py(px(1.0))
                                            .rounded(px(4.0))
                                            .bg(if is_missing_required {
                                                t.danger_fill
                                            } else {
                                                t.control_bg
                                            })
                                            .border_1()
                                            .border_color(if is_missing_required {
                                                t.danger_border
                                            } else {
                                                t.control_border
                                            })
                                            .text_size(px(10.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(if is_missing_required {
                                                t.danger_text
                                            } else {
                                                t.text_muted
                                            })
                                            .child(if is_missing_required {
                                                "Required"
                                            } else {
                                                "Set"
                                            }),
                                    )
                                });

                            if pref.kind == "checkbox" {
                                let checked = pref.value.as_bool().unwrap_or(false);
                                box_div = box_div.child(
                                    div()
                                        .w_full()
                                        .py(px(3.0))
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
                                                .child(label_row)
                                                .when(!pref.description.is_empty(), |col| {
                                                    col.child(
                                                        div()
                                                            .text_size(px(11.0))
                                                            .text_color(t.text_muted)
                                                            .child(pref.description.clone()),
                                                    )
                                                }),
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
                            } else if pref.kind == "dropdown" && !pref.choices.is_empty() {
                                let mut choice_row = div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(5.0));
                                for (c_idx, choice) in pref.choices.iter().enumerate() {
                                    let active = choice.value == pref.value;
                                    let ext_c = ext_s.clone();
                                    let cmd_c = cmd_s.clone();
                                    let name_c = name_s.clone();
                                    let val_c = choice.value.clone();
                                    let e_ch = cx.entity().downgrade();
                                    choice_row = choice_row.child(
                                        div()
                                            .id(SharedString::from(format!(
                                                "ext-pref-dd-{idx}-{p_idx}-{c_idx}"
                                            )))
                                            .h(px(24.0))
                                            .px(px(9.0))
                                            .rounded(px(6.0))
                                            .bg(if active {
                                                t.accent.opacity(0.14)
                                            } else {
                                                t.control_bg
                                            })
                                            .border_1()
                                            .border_color(if active {
                                                t.accent
                                            } else {
                                                t.control_border
                                            })
                                            .flex()
                                            .items_center()
                                            .cursor_pointer()
                                            .text_size(px(11.5))
                                            .font_weight(if active {
                                                FontWeight::MEDIUM
                                            } else {
                                                FontWeight::NORMAL
                                            })
                                            .text_color(if active {
                                                t.text_primary
                                            } else {
                                                t.text_secondary
                                            })
                                            .on_click(cx.listener(move |view, _: &gpui_kit::ClickEvent, _, cx| {
                                                crate::ui::guard::guard("save extension dropdown preference", || {
                                                    let _ = &e_ch;
                                                    panels::save_extension_pref(
                                                        view,
                                                        ext_c.clone(),
                                                        cmd_c.clone(),
                                                        name_c.clone(),
                                                        val_c.clone(),
                                                        cx,
                                                    );
                                                })
                                            }))
                                            .child(choice.title.clone()),
                                    );
                                }
                                box_div = box_div.child(
                                    div()
                                        .w_full()
                                        .py(px(3.0))
                                        .flex()
                                        .flex_col()
                                        .gap(px(5.0))
                                        .child(label_row)
                                        .when(!pref.description.is_empty(), |col| {
                                            col.child(
                                                div()
                                                    .text_size(px(11.0))
                                                    .text_color(t.text_muted)
                                                    .child(pref.description.clone()),
                                            )
                                        })
                                        .child(choice_row),
                                );
                            } else if pref.kind == "file" || pref.kind == "directory" {
                                let is_dir = pref.kind == "directory";
                                let current_path = pref
                                    .value
                                    .as_str()
                                    .filter(|s| !s.is_empty())
                                    .map(str::to_string);
                                let ext_p = ext_s.clone();
                                let cmd_p = cmd_s.clone();
                                let name_p = name_s.clone();
                                let title_p = pref.title.clone();
                                let e_pick = cx.entity().downgrade();
                                let ext_clr = ext_s.clone();
                                let cmd_clr = cmd_s.clone();
                                let name_clr = name_s.clone();
                                let e_clr = cx.entity().downgrade();
                                box_div = box_div.child(
                                    div()
                                        .w_full()
                                        .py(px(3.0))
                                        .flex()
                                        .flex_col()
                                        .gap(px(4.0))
                                        .child(
                                            div()
                                                .w_full()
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
                                                        .child(label_row)
                                                        .child(
                                                            div()
                                                                .text_size(px(11.0))
                                                                .text_color(t.text_muted)
                                                                .truncate()
                                                                .child(
                                                                    current_path
                                                                        .clone()
                                                                        .unwrap_or_else(|| {
                                                                            if is_dir {
                                                                                "No folder chosen"
                                                                                    .to_string()
                                                                            } else {
                                                                                "No file chosen"
                                                                                    .to_string()
                                                                            }
                                                                        }),
                                                                ),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(6.0))
                                                        .child(view.panel_button(
                                                            SharedString::from(format!(
                                                                "ext-pref-pick-{idx}-{p_idx}"
                                                            )),
                                                            "Choose...",
                                                            move |_, cx| {
                                                                let ext_p = ext_p.clone();
                                                                let cmd_p = cmd_p.clone();
                                                                let name_p = name_p.clone();
                                                                let title_p = title_p.clone();
                                                                if let Some(v) = e_pick.upgrade() {
                                                                    v.update(cx, |view, cx| {
                                                                        let brain =
                                                                            view.brain.clone();
                                                                        cx.spawn(
                                                                            async move |weak, cx| {
                                                                                polled(
                                                                                    "pick extension pref path",
                                                                                    async move {
                                                                                        let chosen = if is_dir {
                                                                                            brain.pick_folder(title_p).await
                                                                                        } else {
                                                                                            brain.pick_file(title_p, "All files".into(), Vec::new()).await
                                                                                        };
                                                                                        if let Some(path) = chosen {
                                                                                            let _ = weak.update(cx, |view, cx| {
                                                                                                panels::save_extension_pref(
                                                                                                    view,
                                                                                                    ext_p,
                                                                                                    cmd_p,
                                                                                                    name_p,
                                                                                                    serde_json::Value::String(path),
                                                                                                    cx,
                                                                                                );
                                                                                            });
                                                                                        }
                                                                                    },
                                                                                )
                                                                                .await
                                                                            },
                                                                        )
                                                                        .detach();
                                                                    });
                                                                }
                                                            },
                                                        ))
                                                        .when(current_path.is_some(), |r| {
                                                            r.child(view.panel_button(
                                                                SharedString::from(format!(
                                                                    "ext-pref-clr-{idx}-{p_idx}"
                                                                )),
                                                                "Clear",
                                                                move |_, cx| {
                                                                    let ext_clr = ext_clr.clone();
                                                                    let cmd_clr = cmd_clr.clone();
                                                                    let name_clr = name_clr.clone();
                                                                    if let Some(v) = e_clr.upgrade()
                                                                    {
                                                                        v.update(cx, |view, cx| {
                                                                            panels::save_extension_pref(
                                                                                view,
                                                                                ext_clr,
                                                                                cmd_clr,
                                                                                name_clr,
                                                                                serde_json::Value::String(String::new()),
                                                                                cx,
                                                                            );
                                                                        });
                                                                    }
                                                                },
                                                            ))
                                                        }),
                                                ),
                                        ),
                                );
                            } else {
                                let is_secret = pref.kind == "password";
                                let secret_is_set =
                                    is_secret && pref.value.as_bool().unwrap_or(false);
                                let existing_text = if is_secret {
                                    String::new()
                                } else {
                                    match &pref.value {
                                        serde_json::Value::String(s) => s.clone(),
                                        serde_json::Value::Null => String::new(),
                                        other => other.to_string(),
                                    }
                                };
                                let val_summary = if is_secret {
                                    if secret_is_set {
                                        "Sealed secret is set".to_string()
                                    } else {
                                        "Not set".to_string()
                                    }
                                } else {
                                    match &pref.value {
                                        serde_json::Value::String(s) if !s.is_empty() => {
                                            if pref.is_default {
                                                format!("{s} (default)")
                                            } else {
                                                s.clone()
                                            }
                                        }
                                        serde_json::Value::Null => "Default".to_string(),
                                        other => other.to_string(),
                                    }
                                };
                                let edit_tuple = (
                                    ext.extension.clone(),
                                    pref.command.clone(),
                                    pref.name.clone(),
                                    is_secret,
                                    secret_is_set,
                                );
                                let is_editing =
                                    view.panels.ext_pref_editing.as_ref() == Some(&edit_tuple);
                                let edit_open = edit_tuple.clone();
                                let e_open_edit = cx.entity().downgrade();
                                let e_commit_edit = cx.entity().downgrade();
                                let e_clear_secret = cx.entity().downgrade();
                                let e_reveal_secret = cx.entity().downgrade();
                                let revealed = view.panels.ext_pref_revealed;
                                let ext_clr = ext_s.clone();
                                let cmd_clr = cmd_s.clone();
                                let name_clr = name_s.clone();

                                box_div = box_div.child(
                                    div()
                                        .w_full()
                                        .py(px(3.0))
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
                                                        .flex_1()
                                                        .min_w_0()
                                                        .flex()
                                                        .flex_col()
                                                        .gap(px(2.0))
                                                        .child(label_row)
                                                        .child(
                                                            div()
                                                                .text_size(px(11.0))
                                                                .text_color(t.text_muted)
                                                                .truncate()
                                                                .child(if pref.description.is_empty() {
                                                                    val_summary.clone()
                                                                } else {
                                                                    format!(
                                                                        "{val_summary} · {}",
                                                                        pref.description
                                                                    )
                                                                }),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(6.0))
                                                        .when(secret_is_set && !is_editing, |r| {
                                                            r.child(view.panel_button(
                                                                SharedString::from(format!(
                                                                    "ext-pref-clr-sec-{idx}-{p_idx}"
                                                                )),
                                                                "Clear",
                                                                move |_, cx| {
                                                                    let ext_clr = ext_clr.clone();
                                                                    let cmd_clr = cmd_clr.clone();
                                                                    let name_clr = name_clr.clone();
                                                                    if let Some(v) =
                                                                        e_clear_secret.upgrade()
                                                                    {
                                                                        v.update(cx, |view, cx| {
                                                                            panels::save_extension_pref(
                                                                                view,
                                                                                ext_clr,
                                                                                cmd_clr,
                                                                                name_clr,
                                                                                serde_json::Value::String(
                                                                                    String::new(),
                                                                                ),
                                                                                cx,
                                                                            );
                                                                        });
                                                                    }
                                                                },
                                                            ))
                                                        })
                                                        .child(view.panel_button(
                                                            SharedString::from(format!(
                                                                "ext-pref-edit-{idx}-{p_idx}"
                                                            )),
                                                            if is_editing { "Cancel" } else { "Edit" },
                                                            move |window, cx| {
                                                                let k = edit_open.clone();
                                                                let seed = existing_text.clone();
                                                                if let Some(v) =
                                                                    e_open_edit.upgrade()
                                                                {
                                                                    v.update(cx, |view, cx| {
                                                                        if view
                                                                            .panels
                                                                            .ext_pref_editing
                                                                            .as_ref()
                                                                            == Some(&k)
                                                                        {
                                                                            view.panels
                                                                                .ext_pref_editing =
                                                                                None;
                                                                            view.panels
                                                                                .ext_pref_revealed =
                                                                                false;
                                                                        } else {
                                                                            view.panels
                                                                                .ext_pref_editing =
                                                                                Some(k);
                                                                            view.panels
                                                                                .ext_pref_revealed =
                                                                                false;
                                                                            view.panels
                                                                                .ext_pref_value_input
                                                                                .update(cx, |f, cx| {
                                                                                    f.set_masked(
                                                                                        is_secret,
                                                                                        window,
                                                                                        cx,
                                                                                    );
                                                                                    f.set_placeholder(
                                                                                        if is_secret
                                                                                            && secret_is_set
                                                                                        {
                                                                                            "Enter new secret..."
                                                                                        } else {
                                                                                            "New value..."
                                                                                        },
                                                                                        window,
                                                                                        cx,
                                                                                    );
                                                                                    f.set_value(
                                                                                        seed,
                                                                                        window,
                                                                                        cx,
                                                                                    );
                                                                                    f.focus(
                                                                                        window,
                                                                                        cx,
                                                                                    );
                                                                                });
                                                                        }
                                                                        cx.notify();
                                                                    });
                                                                }
                                                            },
                                                        )),
                                                ),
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
                                                    .when(is_secret, |row| {
                                                        row.child(view.panel_button(
                                                            SharedString::from(format!(
                                                                "ext-pref-reveal-{idx}-{p_idx}"
                                                            )),
                                                            if revealed { "Hide" } else { "Show" },
                                                            move |window, cx| {
                                                                if let Some(v) =
                                                                    e_reveal_secret.upgrade()
                                                                {
                                                                    v.update(cx, |view, cx| {
                                                                        let next = !view
                                                                            .panels
                                                                            .ext_pref_revealed;
                                                                        view.panels
                                                                            .ext_pref_revealed =
                                                                            next;
                                                                        view.panels
                                                                            .ext_pref_value_input
                                                                            .update(cx, |f, cx| {
                                                                                f.set_masked(
                                                                                    !next, window,
                                                                                    cx,
                                                                                );
                                                                            });
                                                                        cx.notify();
                                                                    });
                                                                }
                                                            },
                                                        ))
                                                    })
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
                                                                    view.panels.ext_pref_revealed =
                                                                        false;
                                                                    if is_secret && val.is_empty() {
                                                                        view.panels.ext_note = if secret_is_set {
                                                                            Some(
                                                                                "Kept existing secret (use Clear to remove it)."
                                                                                    .into(),
                                                                            )
                                                                        } else {
                                                                            None
                                                                        };
                                                                        cx.notify();
                                                                    } else {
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
                                                                    }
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

    let perm_ext_count = installed
        .iter()
        .filter(|e| !e.permissions.is_empty())
        .count();
    let granted_count: usize = installed
        .iter()
        .flat_map(|e| &e.permissions)
        .filter(|p| p.granted)
        .count();
    let perms_header = view.row_anchor(
        RowAnchor::ExtensionsPermissions,
        "Permissions",
        Some("Capabilities each installed extension is allowed to reach without stopping to ask again.".into()),
        div()
            .text_size(px(12.0))
            .text_color(t.text_muted)
            .child(if perm_ext_count == 0 {
                "None declared".to_string()
            } else {
                format!("{granted_count} granted across {perm_ext_count} extension(s)")
            })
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
                                            let err = if next {
                                                brain
                                                    .grant_extension_permission(ext_id, cap)
                                                    .await
                                                    .err()
                                            } else {
                                                brain.revoke_extension_grant(ext_id, cap).await;
                                                None
                                            };
                                            let _ = weak.update(cx, |view, cx| {
                                                view.panels.ext_error = err.map(Into::into);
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
        .child(store_section)
        .child(installed_section)
}
