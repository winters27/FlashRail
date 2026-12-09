//! Files Settings panel: File search toggles, Match options, D332 skip switches
//! (`follow_ignore_rules`, `skip_junk_folders`, `skip_hidden`), live DriveList
//! with M5 root sync, indexed folders, excluded folders, and Only-in filter.

use flashrail_core::catalog::Kind as DriveKind;
use flashrail_core::preferences::default_excluded_folders;
use gpui_kit::{div, prelude::*, px, AnyElement, Context, Div, FontWeight};

use crate::ui::guard::polled;
use crate::ui::settings::controls::{editable_list, section, slider, toggle, ROW_PAD_X};
use crate::ui::settings::search::RowAnchor;
use crate::ui::settings::tokens::CONTROL_RADIUS;
use crate::ui::settings::SettingsView;

fn drive_kind_note(kind: DriveKind) -> (&'static str, bool) {
    match kind {
        DriveKind::Fixed => ("Internal drive", false),
        DriveKind::Removable => ("Removable drive: index goes stale when unplugged", true),
        DriveKind::Network => (
            "Network drive: walking can be slow or trigger cloud downloads",
            true,
        ),
        DriveKind::Optical => ("Optical disc: rarely worth indexing", true),
    }
}

/// Renders the Files panel with all 12 `RowAnchor`s painted cleanly.
pub fn render(view: &SettingsView, narrow: bool, cx: &mut Context<SettingsView>) -> Div {
    let t = view.tokens;
    let files = &view.prefs.files;

    // --------------------------------------------------------------- Searching
    let e_en = cx.entity().downgrade();
    let enabled_row = view.row_anchor(
        RowAnchor::FilesEnabled,
        "Search files",
        Some("Include matching files and folders in launcher search results.".into()),
        toggle(
            "files-enabled",
            files.enabled,
            false,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_en.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.files.enabled = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let e_idx = cx.entity().downgrade();
    let own_index_row = crate::ui::settings::controls::row(
        None,
        None,
        None,
        None,
        "Keep FlashRail's native file index",
        Some("Indexes your drives and chosen folders locally for instant file search.".into()),
        toggle(
            "files-own-index",
            files.index,
            !files.enabled,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_idx.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs_and_refresh(
                            |p| p.files.index = next,
                            crate::ui::settings::PostSaveRefresh::Drives,
                            cx,
                        );
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
        view.reduce_motion,
        !files.enabled,
        &t,
    );

    let e_max = cx.entity().downgrade();
    let max_results_row = view.row_anchor(
        RowAnchor::FilesMaxResults,
        "Maximum file results",
        Some("How many files a single search query can return.".into()),
        slider(
            "files-max-results",
            files.max_results as f32,
            5.0,
            50.0,
            5.0,
            format!("{}", files.max_results),
            !files.enabled,
            None,
            &t,
            move |next, _, cx| {
                let count = next.round().clamp(5.0, 50.0) as u32;
                if let Some(v) = e_max.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.files.max_results = count, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        !files.enabled,
    );

    let searching_section = section(
        "Searching",
        None,
        vec![
            enabled_row.into_any_element(),
            own_index_row.into_any_element(),
            max_results_row.into_any_element(),
        ],
        &t,
    );

    // ---------------------------------------------------------------- Matching
    let e_path = cx.entity().downgrade();
    let match_path_row = view.row_anchor(
        RowAnchor::FilesMatchPath,
        "Match the whole path",
        Some("Match against parent folder names as well as the file name.".into()),
        toggle(
            "files-match-path",
            files.match_path,
            !files.enabled,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_path.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.files.match_path = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        !files.enabled,
    );

    let e_case = cx.entity().downgrade();
    let match_case_row = view.row_anchor(
        RowAnchor::FilesMatchCase,
        "Match case",
        Some("Treat uppercase and lowercase letters as distinct in file searches.".into()),
        toggle(
            "files-match-case",
            files.match_case,
            !files.enabled,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_case.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.files.match_case = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        !files.enabled,
    );

    let e_regex = cx.entity().downgrade();
    let regex_row = view.row_anchor(
        RowAnchor::FilesRegex,
        "Regular expression",
        Some("Interpret file queries as regular expressions.".into()),
        toggle(
            "files-regex",
            files.regex,
            !files.enabled,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_regex.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.files.regex = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        !files.enabled,
    );

    let matching_section = section(
        "Matching",
        Some("Applies to FlashRail's file search.".into()),
        vec![
            match_path_row.into_any_element(),
            match_case_row.into_any_element(),
            regex_row.into_any_element(),
        ],
        &t,
    );

    // --------------------------------------------------- What gets skipped (D332)
    let e_rules = cx.entity().downgrade();
    let ignore_rules_row = view.row_anchor(
        RowAnchor::FilesFollowIgnoreRules,
        "Follow .gitignore and .ignore rules",
        Some("Skip files and folders ignored by repository .gitignore, .ignore, and global git excludes.".into()),
        toggle(
            "files-follow-ignore-rules",
            files.follow_ignore_rules,
            !files.enabled,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_rules.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.files.follow_ignore_rules = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        !files.enabled,
    );

    let e_junk = cx.entity().downgrade();
    let skip_junk_row = view.row_anchor(
        RowAnchor::FilesSkipJunkFolders,
        "Skip common junk folders",
        Some("Skip build and dependency trees (node_modules, target, dist, __pycache__).".into()),
        toggle(
            "files-skip-junk-folders",
            files.skip_junk_folders,
            !files.enabled,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_junk.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.files.skip_junk_folders = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        !files.enabled,
    );

    let e_hidden = cx.entity().downgrade();
    let skip_hidden_row = view.row_anchor(
        RowAnchor::FilesSkipHidden,
        "Skip hidden files and folders",
        Some("Skip hidden Windows items, dotfiles, and .git metadata folders.".into()),
        toggle(
            "files-skip-hidden",
            files.skip_hidden,
            !files.enabled,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_hidden.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.files.skip_hidden = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        !files.enabled,
    );

    let skips_section = section(
        "What gets skipped",
        Some("Keep FlashRail's file index fast and focused on files you actually work on.".into()),
        vec![
            ignore_rules_row.into_any_element(),
            skip_junk_row.into_any_element(),
            skip_hidden_row.into_any_element(),
        ],
        &t,
    );

    // ---------------------------------------------------------- Where it looks
    let drives_header = view.row_anchor(
        RowAnchor::FilesDrives,
        "Drives",
        Some("Toggle whole mounted drives in or out of FlashRail's local file index.".into()),
        div().into_any_element(),
        true,
        false,
    );

    let mut drives_body = div()
        .w_full()
        .px(px(ROW_PAD_X))
        .pb(px(14.0))
        .flex()
        .flex_col()
        .gap(px(6.0));
    if view.panels.drives.is_empty() {
        drives_body = drives_body.child(
            div()
                .px(px(12.0))
                .py(px(10.0))
                .rounded(px(CONTROL_RADIUS))
                .bg(t.control_bg)
                .border_1()
                .border_color(t.control_border)
                .text_size(px(12.5))
                .text_color(t.text_muted)
                .child("No mounted drives reported."),
        );
    } else {
        for (idx, drive) in view.panels.drives.iter().enumerate() {
            let root = drive.root.clone();
            let is_indexed = drive.indexed && files.index;
            let (kind_hint, is_caution) = drive_kind_note(drive.kind);
            let title = if drive.label.trim().is_empty() {
                drive.root.clone()
            } else {
                format!("{} ({})", drive.label, drive.root)
            };
            let e_drv = cx.entity().downgrade();
            drives_body = drives_body.child(
                div()
                    .w_full()
                    .px(px(12.0))
                    .py(px(9.0))
                    .rounded(px(CONTROL_RADIUS))
                    .bg(t.control_bg)
                    .border_1()
                    .border_color(t.control_border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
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
                                    .truncate()
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(if is_caution {
                                        t.warning_text
                                    } else {
                                        t.text_secondary
                                    })
                                    .child(kind_hint),
                            ),
                    )
                    .child(toggle(
                        ("files-drive-toggle", idx),
                        is_indexed,
                        !files.enabled,
                        &t,
                        move |next, _, cx| {
                            if let Some(v) = e_drv.upgrade() {
                                let target_root = root.clone();
                                v.update(cx, |view, cx| {
                                    let brain = view.brain.clone();
                                    cx.spawn(async move |weak, cx| {
                                        polled("settings index folder drive", async move {
                                            let res = brain.index_folder(target_root, next).await;
                                            let drives = if res.is_ok() {
                                                brain.list_drives().await.ok()
                                            } else {
                                                None
                                            };
                                            let fresh_prefs = if res.is_ok() {
                                                brain.get_preferences().await.ok()
                                            } else {
                                                None
                                            };
                                            let _ = weak.update(cx, |view, cx| {
                                                match res {
                                                    Ok(roots) => {
                                                        if let Some(p) = fresh_prefs {
                                                            view.prefs.files = p.files.clone();
                                                            view.last_saved_prefs.files = p.files;
                                                        } else {
                                                            view.prefs.files.roots = roots.clone();
                                                            view.last_saved_prefs.files.roots =
                                                                roots;
                                                        }
                                                        if let Some(d) = drives {
                                                            view.panels.drives = d;
                                                        }
                                                        view.panels.files_note = None;
                                                    }
                                                    Err(err) => {
                                                        view.panels.files_note = Some(
                                                            format!("Drive update failed: {err}")
                                                                .into(),
                                                        );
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
                        },
                    )),
            );
        }
    }

    // Indexed folders (roots)
    let e_root_add = cx.entity().downgrade();
    let e_root_rm = cx.entity().downgrade();
    let roots_header = view.row_anchor(
        RowAnchor::FilesRoots,
        "Folders",
        Some(
            "Extra folders or network shares FlashRail indexes alongside your fixed drives.".into(),
        ),
        div().into_any_element(),
        true,
        false,
    );
    let roots_list =
        div()
            .w_full()
            .px(px(ROW_PAD_X))
            .pb(px(14.0))
            .child(editable_list(
                "files-roots",
                &files.roots,
                "Default: all fixed drives on this PC.",
                "Add folder...",
                &t,
                move |_, cx| {
                    if let Some(v) = e_root_add.upgrade() {
                        v.update(cx, |view, cx| {
                            let brain = view.brain.clone();
                            cx.spawn(async move |weak, cx| {
                                polled("settings files pick root", async move {
                                    if let Some(folder) = brain
                                        .pick_folder("Choose a folder to index".to_string())
                                        .await
                                    {
                                        let _ =
                                            weak.update(cx, |view, cx| {
                                                view.update_prefs_and_refresh(
                                                    |p| {
                                                        if !p.files.roots.iter().any(|r| {
                                                            r.eq_ignore_ascii_case(&folder)
                                                        }) {
                                                            p.files.roots.push(folder);
                                                        }
                                                        p.files.index = true;
                                                    },
                                                    crate::ui::settings::PostSaveRefresh::Drives,
                                                    cx,
                                                );
                                            });
                                    }
                                })
                                .await
                            })
                            .detach();
                        });
                    }
                },
                move |idx, _, cx| {
                    if let Some(v) = e_root_rm.upgrade() {
                        v.update(cx, |view, cx| {
                            view.update_prefs_and_refresh(
                                |p| {
                                    if idx < p.files.roots.len() {
                                        p.files.roots.remove(idx);
                                    }
                                },
                                crate::ui::settings::PostSaveRefresh::Drives,
                                cx,
                            );
                        });
                    }
                },
            ));

    // Excluded folders
    let e_ex_add = cx.entity().downgrade();
    let e_ex_rm = cx.entity().downgrade();
    let e_ex_restore = cx.entity().downgrade();
    let excluded_header = view.row_anchor(
        RowAnchor::FilesExcludedFolders,
        "Excluded folders",
        Some("Folders never walked by FlashRail's file index (supports %ENV% variables).".into()),
        view.panel_button(
            "files-restore-excluded",
            "Restore defaults",
            move |_, cx| {
                if let Some(v) = e_ex_restore.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs_and_refresh(
                            |p| {
                                p.files.excluded_folders = default_excluded_folders();
                            },
                            crate::ui::settings::PostSaveRefresh::Drives,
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
    let excluded_list =
        div()
            .w_full()
            .px(px(ROW_PAD_X))
            .pb(px(14.0))
            .child(editable_list(
                "files-excluded",
                &files.excluded_folders,
                "No excluded folders configured.",
                "Exclude folder...",
                &t,
                move |_, cx| {
                    if let Some(v) = e_ex_add.upgrade() {
                        v.update(cx, |view, cx| {
                            let brain = view.brain.clone();
                            cx.spawn(async move |weak, cx| {
                                polled("settings files pick excluded", async move {
                                    if let Some(folder) = brain
                                        .pick_folder("Choose a folder to exclude".to_string())
                                        .await
                                    {
                                        let _ =
                                            weak.update(cx, |view, cx| {
                                                view.update_prefs_and_refresh(
                                                    |p| {
                                                        if !p.files.excluded_folders.iter().any(
                                                            |r| r.eq_ignore_ascii_case(&folder),
                                                        ) {
                                                            p.files.excluded_folders.push(folder);
                                                        }
                                                    },
                                                    crate::ui::settings::PostSaveRefresh::Drives,
                                                    cx,
                                                );
                                            });
                                    }
                                })
                                .await
                            })
                            .detach();
                        });
                    }
                },
                move |idx, _, cx| {
                    if let Some(v) = e_ex_rm.upgrade() {
                        v.update(cx, |view, cx| {
                            view.update_prefs_and_refresh(
                                |p| {
                                    if idx < p.files.excluded_folders.len() {
                                        p.files.excluded_folders.remove(idx);
                                    }
                                },
                                crate::ui::settings::PostSaveRefresh::Drives,
                                cx,
                            );
                        });
                    }
                },
            ));

    // Only-in filter
    let e_only_add = cx.entity().downgrade();
    let e_only_rm = cx.entity().downgrade();
    let only_in_header = view.row_anchor(
        RowAnchor::FilesOnlyIn,
        "Only show results in",
        Some("Optional folder allow-list applied to whole-volume search results.".into()),
        div().into_any_element(),
        true,
        false,
    );
    let only_in_list =
        div()
            .w_full()
            .px(px(ROW_PAD_X))
            .pb(px(14.0))
            .child(editable_list(
                "files-only-in",
                &files.only_in,
                "Showing results from every indexed location.",
                "Add folder...",
                &t,
                move |_, cx| {
                    if let Some(v) = e_only_add.upgrade() {
                        v.update(cx, |view, cx| {
                            let brain = view.brain.clone();
                            cx.spawn(async move |weak, cx| {
                                polled("settings files pick only-in", async move {
                                    if let Some(folder) = brain
                                        .pick_folder("Limit file results to folder".to_string())
                                        .await
                                    {
                                        let _ =
                                            weak.update(cx, |view, cx| {
                                                view.update_prefs(
                                                    |p| {
                                                        if !p.files.only_in.iter().any(|r| {
                                                            r.eq_ignore_ascii_case(&folder)
                                                        }) {
                                                            p.files.only_in.push(folder);
                                                        }
                                                    },
                                                    cx,
                                                );
                                            });
                                    }
                                })
                                .await
                            })
                            .detach();
                        });
                    }
                },
                move |idx, _, cx| {
                    if let Some(v) = e_only_rm.upgrade() {
                        v.update(cx, |view, cx| {
                            view.update_prefs(
                                |p| {
                                    if idx < p.files.only_in.len() {
                                        p.files.only_in.remove(idx);
                                    }
                                },
                                cx,
                            );
                        });
                    }
                },
            ));

    let mut scope_rows: Vec<AnyElement> = vec![
        div()
            .w_full()
            .flex()
            .flex_col()
            .child(drives_header)
            .child(drives_body)
            .into_any_element(),
        div()
            .w_full()
            .flex()
            .flex_col()
            .child(roots_header)
            .child(roots_list)
            .into_any_element(),
        div()
            .w_full()
            .flex()
            .flex_col()
            .child(excluded_header)
            .child(excluded_list)
            .into_any_element(),
        div()
            .w_full()
            .flex()
            .flex_col()
            .child(only_in_header)
            .child(only_in_list)
            .into_any_element(),
    ];
    if let Some(note) = view.panels.files_note.clone() {
        scope_rows.push(
            div()
                .px(px(ROW_PAD_X))
                .py(px(10.0))
                .child(crate::ui::settings::controls::notice_banner(note, true, &t))
                .into_any_element(),
        );
    }

    let where_section = section(
        "Where it looks",
        Some("Choose drives, folders, exclusions, and result filters.".into()),
        scope_rows,
        &t,
    );

    div()
        .w_full()
        .flex()
        .flex_col()
        .child(searching_section)
        .child(matching_section)
        .child(skips_section)
        .child(where_section)
}
