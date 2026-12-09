//! Snippets Settings panel: keyword expansion toggle, searchable snippet CRUD
//! editor (name, keyword, content, whole-word toggle, placeholders hint),
//! two-click Delete confirmation, and Export/Import actions.

use flashrail_core::snippets::store::Snippet;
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

/// Renders the Snippets panel with all 3 `RowAnchor`s painted cleanly.
pub fn render(
    view: &SettingsView,
    narrow: bool,
    compact: bool,
    cx: &mut Context<SettingsView>,
) -> Div {
    let t = view.tokens;
    let expand_on = view.prefs.snippets.expand_keywords;

    // --------------------------------------------------------------- Expansion
    let e_exp = cx.entity().downgrade();
    let expand_row = view.row_anchor(
        RowAnchor::SnippetsExpand,
        "Expand keywords as I type",
        Some("Watch typing system-wide and replace snippet keywords in place. Snippets remain searchable in the launcher either way.".into()),
        toggle(
            "snippets-expand",
            expand_on,
            false,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_exp.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.snippets.expand_keywords = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let expansion_section = section(
        "Auto-expansion",
        Some("Type short keywords anywhere in Windows to insert saved text.".into()),
        vec![expand_row.into_any_element()],
        &t,
    );

    // -------------------------------------------------------- Library & Editor
    let editing_existing = view.panels.snippet_editing_id.is_some();
    let e_save = cx.entity().downgrade();
    let e_cancel = cx.entity().downgrade();
    let e_word = cx.entity().downgrade();

    let library_header = view.row_anchor(
        RowAnchor::SnippetsAdd,
        "Snippets",
        Some("Placeholders supported in content: {date}, {time}, {clipboard}, {cursor}.".into()),
        div()
            .w(px(210.0))
            .max_w_full()
            .child(text_field(
                "snippets-filter",
                &view.panels.snippet_filter_input,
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

    let form_card = div().w_full().px(px(ROW_PAD_X)).pb(px(14.0)).child(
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
                        "Edit snippet"
                    } else {
                        "New snippet"
                    }),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .when(narrow || compact, |this| this.flex_col())
                    .gap(px(8.0))
                    .child(div().flex_1().min_w_0().child(text_field(
                        "snippets-name-input",
                        &view.panels.snippet_name_input,
                        false,
                        false,
                        None,
                        None,
                        &t,
                        None,
                    )))
                    .child(div().flex_1().min_w_0().child(text_field(
                        "snippets-keyword-input",
                        &view.panels.snippet_keyword_input,
                        true,
                        false,
                        None,
                        None,
                        &t,
                        None,
                    ))),
            )
            .child(text_field(
                "snippets-content-input",
                &view.panels.snippet_content_input,
                false,
                false,
                None,
                None,
                &t,
                None,
            ))
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.0))
                    .child(div().flex_1().min_w(px(140.0)).child(text_field(
                        "snippets-collection-input",
                        &view.panels.snippet_collection_input,
                        false,
                        false,
                        None,
                        None,
                        &t,
                        None,
                    )))
                    .child(div().flex_1().min_w(px(140.0)).child(text_field(
                        "snippets-tags-input",
                        &view.panels.snippet_tags_input,
                        false,
                        false,
                        None,
                        None,
                        &t,
                        None,
                    )))
                    .child(div().flex_1().min_w(px(140.0)).child(text_field(
                        "snippets-only-in-input",
                        &view.panels.snippet_only_in_input,
                        false,
                        false,
                        None,
                        None,
                        &t,
                        None,
                    ))),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(toggle(
                                "snippets-whole-word",
                                view.panels.snippet_whole_word,
                                false,
                                &t,
                                move |next, _, cx| {
                                    if let Some(v) = e_word.upgrade() {
                                        v.update(cx, |view, cx| {
                                            view.panels.snippet_whole_word = next;
                                            cx.notify();
                                        });
                                    }
                                },
                            ))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(t.text_secondary)
                                    .child("Expand only as a whole word"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .when(editing_existing, |this| {
                                this.child(view.panel_button(
                                    "snippets-cancel-edit",
                                    "Cancel",
                                    move |window, cx| {
                                        if let Some(v) = e_cancel.upgrade() {
                                            v.update(cx, |view, cx| {
                                                view.panels.clear_snippet_draft(window, cx);
                                                cx.notify();
                                            });
                                        }
                                    },
                                ))
                            })
                            .child(view.panel_button(
                                "snippets-save-btn",
                                if editing_existing {
                                    "Update snippet"
                                } else {
                                    "Add snippet"
                                },
                                move |window, cx| {
                                    if let Some(v) = e_save.upgrade() {
                                        v.update(cx, |view, cx| {
                                            save_snippet_draft(view, window, cx);
                                        });
                                    }
                                },
                            )),
                    ),
            )
            .when_some(view.panels.snippet_error.clone(), |this, err| {
                this.child(notice_banner(err, true, &t))
            }),
    );

    let filter = view.panels.snippet_filter.trim().to_ascii_lowercase();
    let mut list = div()
        .w_full()
        .px(px(ROW_PAD_X))
        .pb(px(14.0))
        .flex()
        .flex_col()
        .gap(px(6.0));
    let matching: Vec<&Snippet> = view
        .panels
        .snippets
        .iter()
        .filter(|s| {
            filter.is_empty()
                || s.name.to_ascii_lowercase().contains(&filter)
                || s.keyword.to_ascii_lowercase().contains(&filter)
                || s.content.to_ascii_lowercase().contains(&filter)
        })
        .collect();

    if matching.is_empty() {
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
                .child(if view.panels.snippets.is_empty() {
                    "No snippets saved yet. Add one above."
                } else {
                    "No snippets match that filter."
                }),
        );
    } else {
        for (idx, item) in matching.into_iter().enumerate() {
            let id = item.id.clone();
            let arm_key = format!("snippets.del:{id}");
            let is_armed = view.is_action_armed(&arm_key);
            let edit_snap = item.clone();
            let e_edit = cx.entity().downgrade();
            let e_del = cx.entity().downgrade();
            let keyword_badge = if item.keyword.trim().is_empty() {
                None
            } else {
                Some(SharedString::from(item.keyword.clone()))
            };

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
                                    .when_some(keyword_badge, |this, kw| {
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
                                                .child(kw),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(t.text_secondary)
                                    .truncate()
                                    .child(item.content.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(view.panel_button(
                                ("snippets-edit", idx),
                                "Edit",
                                move |window, cx| {
                                    if let Some(v) = e_edit.upgrade() {
                                        let s = edit_snap.clone();
                                        v.update(cx, |view, cx| {
                                            view.panels.load_snippet_draft(&s, window, cx);
                                            cx.notify();
                                        });
                                    }
                                },
                            ))
                            .child(confirm_button(
                                ("snippets-delete", idx),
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
                                                delete_snippet(view, target_id, cx);
                                            }
                                        });
                                    }
                                },
                            )),
                    ),
            );
        }
    }

    let library_section = section(
        "Snippet library",
        Some("Create, edit, and organize reusable text expansions.".into()),
        vec![div()
            .w_full()
            .flex()
            .flex_col()
            .child(library_header)
            .child(form_card)
            .child(list)
            .into_any_element()],
        &t,
    );

    // ------------------------------------------------------------- Transfer
    let e_exp_btn = cx.entity().downgrade();
    let e_imp_btn = cx.entity().downgrade();
    let transfer_row = view.row_anchor(
        RowAnchor::SnippetsTransfer,
        "Import and export",
        Some("Back up your snippets or import a FlashRail/Raycast snippets file.".into()),
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(
                view.panel_button("snippets-export-btn", "Export...", move |_, cx| {
                    if let Some(v) = e_exp_btn.upgrade() {
                        v.update(cx, |view, cx| {
                            let brain = view.brain.clone();
                            cx.spawn(async move |weak, cx| {
                                polled("settings export snippets", async move {
                                    let res = brain.export_snippets().await;
                                    let _ = weak.update(cx, |view, cx| {
                                        match res {
                                            Ok(Some(path)) => {
                                                view.panels.snippet_note = Some(
                                                    format!("Exported snippets to {path}").into(),
                                                );
                                            }
                                            Ok(None) => {}
                                            Err(err) => {
                                                view.panels.snippet_note =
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
                view.panel_button("snippets-import-btn", "Import...", move |_, cx| {
                    if let Some(v) = e_imp_btn.upgrade() {
                        v.update(cx, |view, cx| {
                            let brain = view.brain.clone();
                            cx.spawn(async move |weak, cx| {
                                polled("settings import snippets", async move {
                                    let res = brain.import_snippets().await;
                                    let list = brain.list_snippets().await;
                                    let _ = weak.update(cx, |view, cx| {
                                        view.panels.snippets = list;
                                        match res {
                                            Ok(Some(sum)) => {
                                                view.panels.snippet_note = Some(
                                                    format!(
                                                    "Imported {} added, {} updated, {} skipped.",
                                                    sum.added, sum.updated, sum.skipped
                                                )
                                                    .into(),
                                                );
                                            }
                                            Ok(None) => {}
                                            Err(err) => {
                                                view.panels.snippet_note =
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
    if let Some(note) = view.panels.snippet_note.clone() {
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
        Some("Move snippets between machines.".into()),
        transfer_rows,
        &t,
    );

    div()
        .w_full()
        .flex()
        .flex_col()
        .child(expansion_section)
        .child(library_section)
        .child(transfer_section)
}

/// Validates and persists the current snippet draft through `SettingsBrain::save_snippet`.
pub fn save_snippet_draft(
    view: &mut SettingsView,
    window: &mut gpui_kit::Window,
    cx: &mut Context<SettingsView>,
) {
    let name = view
        .panels
        .snippet_name_input
        .read(cx)
        .value()
        .trim()
        .to_string();
    let keyword = view
        .panels
        .snippet_keyword_input
        .read(cx)
        .value()
        .trim()
        .to_string();
    let content = view
        .panels
        .snippet_content_input
        .read(cx)
        .value()
        .to_string();

    if name.is_empty() {
        view.panels.snippet_error = Some("Enter a snippet name.".into());
        cx.notify();
        return;
    }
    if content.trim().is_empty() {
        view.panels.snippet_error = Some("Enter snippet text to expand.".into());
        cx.notify();
        return;
    }

    let existing = view
        .panels
        .snippet_editing_id
        .as_ref()
        .and_then(|id| view.panels.snippets.iter().find(|s| &s.id == id))
        .cloned();
    let id = existing.as_ref().map(|s| s.id.clone()).unwrap_or_else(|| {
        let next = (1usize..)
            .find(|n| {
                !view
                    .panels
                    .snippets
                    .iter()
                    .any(|s| s.id == format!("snippet-{n}"))
            })
            .unwrap_or(1);
        format!("snippet-{next}")
    });

    let collection = view
        .panels
        .snippet_collection_input
        .read(cx)
        .value()
        .trim()
        .to_string();
    let tags: Vec<String> = view
        .panels
        .snippet_tags_input
        .read(cx)
        .value()
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    let only_in: Vec<String> = view
        .panels
        .snippet_only_in_input
        .read(cx)
        .value()
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();

    let snippet = Snippet {
        id,
        name,
        keyword,
        content,
        whole_word: view.panels.snippet_whole_word,
        collection,
        tags,
        only_in,
        ..existing.unwrap_or_default()
    };

    let window_handle = window.window_handle();
    let brain = view.brain.clone();
    cx.spawn(async move |weak, cx| {
        polled("settings save snippet", async move {
            let res = brain.save_snippet(snippet).await;
            let list = brain.list_snippets().await;
            let _ = cx.update_window(window_handle, |_, window, cx| {
                if let Some(view) = weak.upgrade() {
                    view.update(cx, |view, cx| {
                        view.panels.snippets = list;
                        if let Err(err) = res {
                            view.panels.snippet_error = Some(format!("Save failed: {err}").into());
                        } else {
                            view.panels.clear_snippet_draft(window, cx);
                            view.panels.snippet_note = Some("Snippet saved.".into());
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

fn delete_snippet(view: &mut SettingsView, id: String, cx: &mut Context<SettingsView>) {
    let brain = view.brain.clone();
    cx.spawn(async move |weak, cx| {
        polled("settings delete snippet", async move {
            let res = brain.delete_snippet(id).await;
            let list = brain.list_snippets().await;
            let _ = weak.update(cx, |view, cx| {
                view.panels.snippets = list;
                if let Err(err) = res {
                    view.panels.snippet_error = Some(format!("Delete failed: {err}").into());
                }
                cx.notify();
            });
        })
        .await
    })
    .detach();
}
