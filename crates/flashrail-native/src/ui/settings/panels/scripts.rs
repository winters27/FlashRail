//! Scripts panel (4 `RowAnchor`s).
//!
//! Configures script command scanning, per-script timeout (`1..=3600` seconds),
//! watched script folders via the Windows folder picker, and individual scripts
//! explicitly allowed to request UAC elevation.

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{div, px, Context, Div, IntoElement, ParentElement, SharedString, Styled};

use crate::ui::guard::polled;
use crate::ui::settings::controls::{
    editable_list, notice_banner, section, text_field, toggle, ROW_PAD_X,
};
use crate::ui::settings::search::RowAnchor;
use crate::ui::settings::SettingsView;

/// Parses and validates a script timeout in seconds (`1..=3600`).
pub fn parse_timeout_seconds(raw: &str) -> Result<u64, SharedString> {
    let parsed = raw
        .trim()
        .parse::<u64>()
        .map_err(|_| SharedString::from("Enter a whole number of seconds between 1 and 3600."))?;
    if !(1..=3600).contains(&parsed) {
        return Err("Timeout must be between 1 and 3600 seconds.".into());
    }
    Ok(parsed)
}

/// Renders the Scripts panel with all 4 `RowAnchor`s painted cleanly.
pub fn render(
    view: &SettingsView,
    narrow: bool,
    compact: bool,
    cx: &mut Context<SettingsView>,
) -> Div {
    let t = view.tokens;
    let sc = &view.prefs.scripts;

    let e_run = cx.entity().downgrade();
    let run_row = view.row_anchor(
        RowAnchor::ScriptsRun,
        "Run script commands",
        Some("Scan the folders below for PowerShell, batch, Python, and shell scripts you can run from FlashRail.".into()),
        toggle("scripts-enabled", sc.enabled, false, &t, move |next, _, cx| {
            if let Some(v) = e_run.upgrade() {
                v.update(cx, |view, cx| {
                    view.update_prefs(|p| p.scripts.enabled = next, cx);
                });
            }
        })
        .into_any_element(),
        narrow,
        false,
    );

    let e_save_timeout = cx.entity().downgrade();
    let timeout_row = view.row_anchor(
        RowAnchor::ScriptsTimeout,
        "Stop a script after",
        Some("Seconds before a non-interactive script is stopped (1 to 3600).".into()),
        div()
            .when(narrow || compact, |d| d.w_full())
            .when(!(narrow || compact), |d| d.w(px(220.0)))
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(div().flex_1().min_w_0().w_full().child(text_field(
                "scripts-timeout-input",
                &view.panels.scripts_timeout_input,
                true,
                !sc.enabled,
                None,
                view.panels.scripts_timeout_error.clone(),
                &t,
                None,
            )))
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(t.text_muted)
                    .child("sec"),
            )
            .when(sc.enabled && view.panels.scripts_timeout_dirty, |d| {
                d.child(
                    view.panel_button("scripts-timeout-save", "Save", move |_, cx| {
                        if let Some(v) = e_save_timeout.upgrade() {
                            v.update(cx, |view, cx| view.flush_scripts_timeout(cx));
                        }
                    }),
                )
            })
            .into_any_element(),
        narrow || compact,
        !sc.enabled,
    );

    let general_section = section(
        "Script commands",
        Some("Local scripts run directly on your machine with your own environment.".into()),
        vec![run_row.into_any_element(), timeout_row.into_any_element()],
        &t,
    );

    // --------------------------------------------------------- Script folders
    let e_add_folder = cx.entity().downgrade();
    let e_rm_folder = cx.entity().downgrade();
    let folders_header = view.row_anchor(
        RowAnchor::ScriptsFolders,
        "Folders scanned for scripts",
        Some("Scanned one level deep. FlashRail never scans Documents or PATH unless you add a folder here.".into()),
        div()
            .text_size(px(12.0))
            .text_color(t.text_muted)
            .child(format!("{} folder(s)", sc.folders.len()))
            .into_any_element(),
        narrow,
        !sc.enabled,
    );
    let folders_list = div()
        .w_full()
        .px(px(ROW_PAD_X))
        .pb(px(14.0))
        .child(editable_list(
            "scripts-folders-list",
            &sc.folders,
            "No script folders added yet.",
            "Add folder...",
            &t,
            move |_, cx| {
                if let Some(v) = e_add_folder.upgrade() {
                    v.update(cx, |view, cx| {
                        let brain = view.brain.clone();
                        cx.spawn(async move |weak, cx| {
                            polled("settings scripts pick folder", async move {
                                let picked = brain
                                    .pick_folder("Choose a folder containing scripts".to_string())
                                    .await;
                                if let Some(path) = picked {
                                    let _ = weak.update(cx, |view, cx| {
                                        view.update_prefs(
                                            |p| {
                                                if !p
                                                    .scripts
                                                    .folders
                                                    .iter()
                                                    .any(|f| f.eq_ignore_ascii_case(&path))
                                                {
                                                    p.scripts.folders.push(path);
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
                if let Some(v) = e_rm_folder.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(
                            |p| {
                                if idx < p.scripts.folders.len() {
                                    p.scripts.folders.remove(idx);
                                }
                            },
                            cx,
                        );
                    });
                }
            },
        ));

    // --------------------------------------------------- Elevated scripts list
    let e_add_elev = cx.entity().downgrade();
    let e_rm_elev = cx.entity().downgrade();
    let elevated_header = view.row_anchor(
        RowAnchor::ScriptsElevated,
        "Scripts allowed to run as administrator",
        Some("Named one file at a time, never whole folders. Windows UAC still prompts before elevation.".into()),
        div()
            .text_size(px(12.0))
            .text_color(t.text_muted)
            .child(format!("{} script(s)", sc.elevated.len()))
            .into_any_element(),
        narrow,
        !sc.enabled,
    );
    let elevated_notice = div()
        .w_full()
        .px(px(ROW_PAD_X))
        .pb(px(8.0))
        .child(notice_banner(
            "Only scripts explicitly added here may request administrator rights. A script's own header can ask for UAC, never grant it.",
            false,
            &t,
        ));
    let elevated_list = div()
        .w_full()
        .px(px(ROW_PAD_X))
        .pb(px(14.0))
        .child(editable_list(
            "scripts-elevated-list",
            &sc.elevated,
            "No scripts allowed to request administrator rights.",
            "Allow script...",
            &t,
            move |_, cx| {
                if let Some(v) = e_add_elev.upgrade() {
                    v.update(cx, |view, cx| {
                        let brain = view.brain.clone();
                        cx.spawn(async move |weak, cx| {
                            polled("settings scripts pick elevated file", async move {
                                let picked = brain
                                    .pick_file(
                                        "Choose a script allowed to request administrator rights"
                                            .to_string(),
                                        "Scripts".to_string(),
                                        vec![
                                            "ps1".into(),
                                            "cmd".into(),
                                            "bat".into(),
                                            "py".into(),
                                            "sh".into(),
                                            "exe".into(),
                                        ],
                                    )
                                    .await;
                                if let Some(path) = picked {
                                    let _ = weak.update(cx, |view, cx| {
                                        view.update_prefs(
                                            |p| {
                                                if !p
                                                    .scripts
                                                    .elevated
                                                    .iter()
                                                    .any(|f| f.eq_ignore_ascii_case(&path))
                                                {
                                                    p.scripts.elevated.push(path);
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
                if let Some(v) = e_rm_elev.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(
                            |p| {
                                if idx < p.scripts.elevated.len() {
                                    p.scripts.elevated.remove(idx);
                                }
                            },
                            cx,
                        );
                    });
                }
            },
        ));

    let folders_section = section(
        "Folders & elevation",
        Some("Choose where scripts live and which individual files may request UAC.".into()),
        vec![
            div()
                .w_full()
                .flex()
                .flex_col()
                .child(folders_header)
                .child(folders_list)
                .into_any_element(),
            div()
                .w_full()
                .flex()
                .flex_col()
                .child(elevated_header)
                .child(elevated_notice)
                .child(elevated_list)
                .into_any_element(),
        ],
        &t,
    );

    div()
        .w_full()
        .flex()
        .flex_col()
        .child(general_section)
        .child(folders_section)
}
