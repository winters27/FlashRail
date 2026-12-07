//! Quicklinks Settings panel: CRUD quicklink editor (name, URL/path template
//! with `{query}` preview, keyword, Open-with app picker, live custom-scheme
//! caution via `quicklink_scheme_to_allow`), two-click Delete, and Export/Import.

use flashrail_core::quicklinks::store::Quicklink;
use gpui_kit::{
    div, prelude::*, px, AnyElement, AppContext, Context, Div, FontWeight, SharedString,
};

use crate::ui::guard::polled;
use crate::ui::settings::controls::{
    confirm_button, notice_banner, section, text_field, toggle, ROW_PAD_X,
};
use crate::ui::settings::search::RowAnchor;
use crate::ui::settings::tokens::CONTROL_RADIUS;
use crate::ui::settings::SettingsView;

/// Renders the Quicklinks panel with all 3 `RowAnchor`s painted cleanly.
pub fn render(
    view: &SettingsView,
    narrow: bool,
    compact: bool,
    cx: &mut Context<SettingsView>,
) -> Div {
    let t = view.tokens;
    let editing_existing = view.panels.quicklink_editing_id.is_some();

    let live_link = view
        .panels
        .quicklink_link_input
        .read(cx)
        .value()
        .to_string();
    let scheme_to_allow = view
        .brain
        .quicklink_scheme_to_allow(live_link.trim().to_string());
    let live_preview = if live_link.contains("{query}") {
        Some(live_link.replace("{query}", "flashrail"))
    } else {
        None
    };

    let e_save = cx.entity().downgrade();
    let e_cancel = cx.entity().downgrade();
    let e_scheme = cx.entity().downgrade();

    let quicklinks_header = view.row_anchor(
        RowAnchor::QuicklinksAdd,
        "Quicklinks",
        Some(
            "Open URLs, folders, or deep links directly. Include {query} to pass launcher text."
                .into(),
        ),
        div().into_any_element(),
        true,
        false,
    );

    let form_card = div()
        .w_full()
        .px(px(ROW_PAD_X))
        .pb(px(14.0))
        .child(
            div()
                .w_full()
                .p(px(12.0))
                .rounded(px(CONTROL_RADIUS + 2.0))
                .bg(t.control_bg)
                .border_1()
                .border_color(t.control_border)
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text_primary)
                        .child(if editing_existing {
                            "Edit quicklink"
                        } else {
                            "New quicklink"
                        }),
                )
                .child(
                    div()
                        .w_full()
                        .flex()
                        .when(narrow || compact, |this| this.flex_col())
                        .gap(px(8.0))
                        .child(div().flex_1().min_w_0().child(text_field(
                            "quicklinks-name-input",
                            &view.panels.quicklink_name_input,
                            false,
                            false,
                            None,
                            None,
                            &t,
                            None,
                        )))
                        .child(div().flex_1().min_w_0().child(text_field(
                            "quicklinks-keyword-input",
                            &view.panels.quicklink_keyword_input,
                            true,
                            false,
                            None,
                            None,
                            &t,
                            None,
                        ))),
                )
                .child(text_field(
                    "quicklinks-link-input",
                    &view.panels.quicklink_link_input,
                    true,
                    false,
                    None,
                    None,
                    &t,
                    None,
                ))
                .when_some(live_preview, |this, preview| {
                    this.child(
                        div()
                            .text_size(px(11.5))
                            .font_family("Cascadia Mono")
                            .text_color(t.text_muted)
                            .truncate()
                            .child(format!("Preview: {preview}")),
                    )
                })
                .when_some(scheme_to_allow.clone(), |this, scheme| {
                    let allowed = view
                        .panels
                        .quicklink_allowed_scheme
                        .eq_ignore_ascii_case(&scheme);
                    let scheme_toggle_val = scheme.clone();
                    this.child(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .child(notice_banner(
                                format!(
                                    "\"{scheme}://\" is a custom application scheme. Explicitly allow it on this link so Flashrail can launch it."
                                ),
                                false,
                                &t,
                            ))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(toggle(
                                        "quicklinks-allow-scheme",
                                        allowed,
                                        false,
                                        &t,
                                        move |next, _, cx| {
                                            if let Some(v) = e_scheme.upgrade() {
                                                let s = scheme_toggle_val.clone();
                                                v.update(cx, |view, cx| {
                                                    view.panels.quicklink_allowed_scheme =
                                                        if next { s } else { String::new() };
                                                    cx.notify();
                                                });
                                            }
                                        },
                                    ))
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .text_color(t.text_primary)
                                            .child(format!("Allow {scheme}:// for this quicklink")),
                                    ),
                            ),
                    )
                })
                .child(
                    div()
                        .w_full()
                        .flex()
                        .justify_end()
                        .gap(px(8.0))
                        .when(editing_existing, |this| {
                            this.child(view.panel_button(
                                "quicklinks-cancel-edit",
                                "Cancel",
                                move |window, cx| {
                                    if let Some(v) = e_cancel.upgrade() {
                                        v.update(cx, |view, cx| {
                                            view.panels.clear_quicklink_draft(window, cx);
                                            cx.notify();
                                        });
                                    }
                                },
                            ))
                        })
                        .child(view.panel_button(
                            "quicklinks-save-btn",
                            if editing_existing {
                                "Update quicklink"
                            } else {
                                "Add quicklink"
                            },
                            move |window, cx| {
                                if let Some(v) = e_save.upgrade() {
                                    v.update(cx, |view, cx| {
                                        save_quicklink_draft(view, window, cx);
                                    });
                                }
                            },
                        )),
                )
                .when_some(view.panels.quicklink_error.clone(), |this, err| {
                    this.child(notice_banner(err, true, &t))
                }),
        );

    let e_pick_app = cx.entity().downgrade();
    let open_with_row = view.row_anchor(
        RowAnchor::QuicklinksOpenWith,
        "Open with",
        Some("Optional browser or app executable for the quicklink above (leave blank for Windows default).".into()),
        div()
            .when(narrow || compact, |d| d.w_full())
            .when(!(narrow || compact), |d| d.w(px(340.0)))
            .flex()
            .when(narrow || compact, |this| this.flex_col())
            .items_center()
            .gap(px(8.0))
            .child(div().flex_1().min_w_0().w_full().child(text_field(
                "quicklinks-open-with-input",
                &view.panels.quicklink_open_with_input,
                true,
                false,
                None,
                None,
                &t,
                None,
            )))
            .child(view.panel_button("quicklinks-pick-app", "Browse...", move |window, cx| {
                if let Some(v) = e_pick_app.upgrade() {
                    let window_handle = window.window_handle();
                    v.update(cx, |view, cx| {
                        let brain = view.brain.clone();
                        cx.spawn(async move |weak, cx| {
                            polled("settings quicklink pick app", async move {
                                if let Some(path) = brain
                                    .pick_file(
                                        "Choose application".to_string(),
                                        "Applications".to_string(),
                                        vec!["exe".to_string()],
                                    )
                                    .await
                                {
                                    let _ = cx.update_window(window_handle, |_, window, cx| {
                                        if let Some(view) = weak.upgrade() {
                                            view.update(cx, |view, cx| {
                                                view.panels.quicklink_open_with_input.update(
                                                    cx,
                                                    |f, cx| f.set_value(path, window, cx),
                                                );
                                                cx.notify();
                                            });
                                        }
                                    });
                                }
                            })
                            .await
                        })
                        .detach();
                    });
                }
            }))
            .into_any_element(),
        narrow || compact,
        false,
    );

    let mut list = div()
        .w_full()
        .px(px(ROW_PAD_X))
        .pb(px(14.0))
        .flex()
        .flex_col()
        .gap(px(6.0));
    if view.panels.quicklinks.is_empty() {
        list = list.child(
            div()
                .px(px(12.0))
                .py(px(10.0))
                .rounded(px(CONTROL_RADIUS))
                .bg(t.control_bg)
                .border_1()
                .border_color(t.control_border)
                .text_size(px(12.5))
                .text_color(t.text_muted)
                .child("No quicklinks saved yet. Add one above."),
        );
    } else {
        for (idx, item) in view.panels.quicklinks.iter().enumerate() {
            let id = item.id.clone();
            let arm_key = format!("quicklinks.del:{id}");
            let is_armed = view.is_action_armed(&arm_key);
            let edit_snap = item.clone();
            let e_edit = cx.entity().downgrade();
            let e_del = cx.entity().downgrade();
            let kw =
                (!item.keyword.trim().is_empty()).then(|| SharedString::from(item.keyword.clone()));

            list = list.child(
                div()
                    .w_full()
                    .px(px(12.0))
                    .py(px(9.0))
                    .rounded(px(CONTROL_RADIUS))
                    .bg(t.control_bg)
                    .border_1()
                    .border_color(t.control_border)
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.text_primary)
                                            .truncate()
                                            .child(item.name.clone()),
                                    )
                                    .when_some(kw, |this, k| {
                                        this.child(
                                            div()
                                                .px(px(6.0))
                                                .py(px(1.0))
                                                .rounded(px(4.0))
                                                .bg(t.keycap_bg)
                                                .border_1()
                                                .border_color(t.keycap_border)
                                                .font_family("Cascadia Mono")
                                                .text_size(px(11.0))
                                                .text_color(t.keycap_text)
                                                .child(k),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_family("Cascadia Mono")
                                    .text_color(t.text_secondary)
                                    .truncate()
                                    .child(item.link.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(view.panel_button(
                                ("quicklinks-edit", idx),
                                "Edit",
                                move |window, cx| {
                                    if let Some(v) = e_edit.upgrade() {
                                        let q = edit_snap.clone();
                                        v.update(cx, |view, cx| {
                                            view.panels.load_quicklink_draft(&q, window, cx);
                                            cx.notify();
                                        });
                                    }
                                },
                            ))
                            .child(confirm_button(
                                ("quicklinks-delete", idx),
                                "Delete",
                                "Confirm delete?",
                                is_armed,
                                &t,
                                move |_, cx| {
                                    if let Some(v) = e_del.upgrade() {
                                        let target_id = id.clone();
                                        let key = arm_key.clone();
                                        v.update(cx, |view, cx| {
                                            if view.confirm_or_arm(&key, cx) {
                                                delete_quicklink(view, target_id, cx);
                                            }
                                        });
                                    }
                                },
                            )),
                    ),
            );
        }
    }

    let main_section = section(
        "Quicklinks",
        Some("Bookmarks, parameterized search links, and folder shortcuts.".into()),
        vec![
            div()
                .w_full()
                .flex()
                .flex_col()
                .child(quicklinks_header)
                .child(form_card)
                .into_any_element(),
            open_with_row.into_any_element(),
            list.into_any_element(),
        ],
        &t,
    );

    // -------------------------------------------------------------- Transfer
    let e_exp = cx.entity().downgrade();
    let e_imp = cx.entity().downgrade();
    let transfer_row = view.row_anchor(
        RowAnchor::QuicklinksTransfer,
        "Import and export",
        Some("Back up your quicklinks or import from JSON.".into()),
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(
                view.panel_button("quicklinks-export-btn", "Export...", move |_, cx| {
                    if let Some(v) = e_exp.upgrade() {
                        v.update(cx, |view, cx| {
                            let brain = view.brain.clone();
                            cx.spawn(async move |weak, cx| {
                                polled("settings export quicklinks", async move {
                                    let res = brain.export_quicklinks().await;
                                    let _ = weak.update(cx, |view, cx| {
                                        match res {
                                            Ok(Some(path)) => {
                                                view.panels.quicklink_note = Some(
                                                    format!("Exported quicklinks to {path}").into(),
                                                );
                                            }
                                            Ok(None) => {}
                                            Err(err) => {
                                                view.panels.quicklink_note =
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
                }),
            )
            .child(
                view.panel_button("quicklinks-import-btn", "Import...", move |_, cx| {
                    if let Some(v) = e_imp.upgrade() {
                        v.update(cx, |view, cx| {
                            let brain = view.brain.clone();
                            cx.spawn(async move |weak, cx| {
                                polled("settings import quicklinks", async move {
                                    let res = brain.import_quicklinks().await;
                                    let list = brain.list_quicklinks().await;
                                    let _ = weak.update(cx, |view, cx| {
                                        view.panels.quicklinks = list;
                                        match res {
                                            Ok(Some(sum)) => {
                                                view.panels.quicklink_note = Some(
                                                    format!(
                                                    "Imported {} added, {} updated, {} skipped.",
                                                    sum.added, sum.updated, sum.skipped
                                                )
                                                    .into(),
                                                );
                                            }
                                            Ok(None) => {}
                                            Err(err) => {
                                                view.panels.quicklink_note =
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
                }),
            )
            .into_any_element(),
        narrow,
        false,
    );

    let mut transfer_rows: Vec<AnyElement> = vec![transfer_row.into_any_element()];
    if let Some(note) = view.panels.quicklink_note.clone() {
        transfer_rows.push(
            div()
                .px(px(ROW_PAD_X))
                .py(px(10.0))
                .child(notice_banner(note, false, &t))
                .into_any_element(),
        );
    }

    let transfer_section = section(
        "Transfer",
        Some("Move quicklinks between machines.".into()),
        transfer_rows,
        &t,
    );

    div()
        .w_full()
        .flex()
        .flex_col()
        .child(main_section)
        .child(transfer_section)
}

/// Validates and persists the active quicklink draft through `SettingsBrain::save_quicklink`.
pub fn save_quicklink_draft(
    view: &mut SettingsView,
    window: &mut gpui_kit::Window,
    cx: &mut Context<SettingsView>,
) {
    let name = view
        .panels
        .quicklink_name_input
        .read(cx)
        .value()
        .trim()
        .to_string();
    let link = view
        .panels
        .quicklink_link_input
        .read(cx)
        .value()
        .trim()
        .to_string();
    let keyword = view
        .panels
        .quicklink_keyword_input
        .read(cx)
        .value()
        .trim()
        .to_string();
    let open_with = view
        .panels
        .quicklink_open_with_input
        .read(cx)
        .value()
        .trim()
        .to_string();

    if name.is_empty() {
        view.panels.quicklink_error = Some("Enter a quicklink name.".into());
        cx.notify();
        return;
    }
    if link.is_empty() {
        view.panels.quicklink_error = Some("Enter a URL, folder path, or deep link.".into());
        cx.notify();
        return;
    }
    let scheme_needed = view.brain.quicklink_scheme_to_allow(link.clone());
    if let Some(scheme) = &scheme_needed {
        if !view
            .panels
            .quicklink_allowed_scheme
            .eq_ignore_ascii_case(scheme)
        {
            view.panels.quicklink_error = Some(
                format!("Toggle \"Allow {scheme}://\" above before saving this custom scheme.")
                    .into(),
            );
            cx.notify();
            return;
        }
    }

    let existing = view
        .panels
        .quicklink_editing_id
        .as_ref()
        .and_then(|id| view.panels.quicklinks.iter().find(|q| &q.id == id))
        .cloned();
    let id = existing.as_ref().map(|q| q.id.clone()).unwrap_or_else(|| {
        let next = (1usize..)
            .find(|n| {
                !view
                    .panels
                    .quicklinks
                    .iter()
                    .any(|q| q.id == format!("quicklink-{n}"))
            })
            .unwrap_or(1);
        format!("quicklink-{next}")
    });

    let quicklink = Quicklink {
        id,
        name,
        link,
        keyword,
        open_with,
        allowed_scheme: scheme_needed.unwrap_or_default(),
        ..existing.unwrap_or_default()
    };

    let window_handle = window.window_handle();
    let brain = view.brain.clone();
    cx.spawn(async move |weak, cx| {
        polled("settings save quicklink", async move {
            let res = brain.save_quicklink(quicklink).await;
            let _ = cx.update_window(window_handle, |_, window, cx| {
                if let Some(view) = weak.upgrade() {
                    view.update(cx, |view, cx| {
                        match res {
                            Ok(list) => {
                                view.panels.quicklinks = list;
                                view.panels.clear_quicklink_draft(window, cx);
                                view.panels.quicklink_note = Some("Quicklink saved.".into());
                            }
                            Err(err) => {
                                view.panels.quicklink_error =
                                    Some(format!("Save failed: {err}").into());
                            }
                        }
                        cx.notify();
                    });
                }
            });
        })
        .await
    })
    .detach();
}

fn delete_quicklink(view: &mut SettingsView, id: String, cx: &mut Context<SettingsView>) {
    let brain = view.brain.clone();
    cx.spawn(async move |weak, cx| {
        polled("settings delete quicklink", async move {
            let res = brain.delete_quicklink(id).await;
            let _ = weak.update(cx, |view, cx| {
                match res {
                    Ok(list) => view.panels.quicklinks = list,
                    Err(err) => {
                        view.panels.quicklink_error = Some(format!("Delete failed: {err}").into());
                    }
                }
                cx.notify();
            });
        })
        .await
    })
    .detach();
}
