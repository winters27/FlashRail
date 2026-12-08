//! Clipboard Settings panel: Recording, Password Policy, Images & DPAPI Lock,
//! Retention/Max Cap, Ignored Applications, and Two-Click Clear History.

use flashrail_core::clipboard::sensitive::Policy as SecretPolicy;
use gpui_kit::{div, prelude::*, px, AnyElement, Context, Div};

use crate::ui::guard::polled;
use crate::ui::settings::controls::{
    confirm_button, editable_list, notice_banner, section, segmented, slider, text_field, toggle,
    SegmentedOption, ROW_PAD_X,
};
use crate::ui::settings::search::RowAnchor;
use crate::ui::settings::SettingsView;

const ARM_CLEAR_UNPINNED: &str = "clipboard.clear_unpinned";
const ARM_CLEAR_ALL: &str = "clipboard.clear_all";

/// Renders the Clipboard panel with all 8 `RowAnchor`s painted cleanly.
pub fn render(
    view: &SettingsView,
    narrow: bool,
    compact: bool,
    cx: &mut Context<SettingsView>,
) -> Div {
    let t = view.tokens;
    let clip = &view.prefs.clipboard;

    // --------------------------------------------------------------- Recording
    let e_en = cx.entity().downgrade();
    let enabled_row = view.row_anchor(
        RowAnchor::ClipboardEnabled,
        "Record what I copy",
        Some("Keep a local searchable history of text and images copied to the clipboard.".into()),
        toggle(
            "clipboard-enabled",
            clip.enabled,
            false,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_en.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.clipboard.enabled = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let secret_val = match clip.secrets {
        SecretPolicy::Skip => "skip",
        SecretPolicy::Redact => "redact",
        SecretPolicy::Keep => "keep",
    };
    let secret_opts = [
        SegmentedOption {
            value: "skip".into(),
            label: "Skip".into(),
        },
        SegmentedOption {
            value: "redact".into(),
            label: "Redact".into(),
        },
        SegmentedOption {
            value: "keep".into(),
            label: "Keep".into(),
        },
    ];
    let e_sec = cx.entity().downgrade();
    let secrets_row = view.row_anchor(
        RowAnchor::ClipboardSecrets,
        "Things that look like passwords",
        Some("How to handle copied tokens, API keys, and password-like strings.".into()),
        segmented(
            "clipboard-secrets",
            &secret_opts,
            secret_val,
            !clip.enabled,
            &t,
            move |chosen, _, cx| {
                let policy = match chosen.as_ref() {
                    "redact" => SecretPolicy::Redact,
                    "keep" => SecretPolicy::Keep,
                    _ => SecretPolicy::Skip,
                };
                if let Some(v) = e_sec.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.clipboard.secrets = policy, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        !clip.enabled,
    );

    let e_img = cx.entity().downgrade();
    let keep_images_row = view.row_anchor(
        RowAnchor::ClipboardKeepImages,
        "Keep images",
        Some("Store copied screenshots and pictures alongside text entries.".into()),
        toggle(
            "clipboard-keep-images",
            clip.keep_images,
            !clip.enabled,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_img.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.clipboard.keep_images = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        !clip.enabled,
    );

    let enc_disabled = !clip.enabled || !clip.keep_images;
    let e_enc = cx.entity().downgrade();
    let encrypt_images_row = view.row_anchor(
        RowAnchor::ClipboardEncryptImages,
        "Lock stored pictures",
        Some("Encrypt saved clipboard images with Windows DPAPI tied to your Windows account (text stays searchable).".into()),
        toggle(
            "clipboard-encrypt-images",
            clip.encrypt_images,
            enc_disabled,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_enc.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.clipboard.encrypt_images = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        enc_disabled,
    );

    let recording_section = section(
        "Recording",
        Some("Control what FlashRail saves from your Windows clipboard.".into()),
        vec![
            enabled_row.into_any_element(),
            secrets_row.into_any_element(),
            keep_images_row.into_any_element(),
            encrypt_images_row.into_any_element(),
        ],
        &t,
    );

    // --------------------------------------------------------------- Retention
    let days_label = if clip.retain_days == 0 {
        "Forever".to_string()
    } else {
        format!("{} days", clip.retain_days)
    };
    let e_days = cx.entity().downgrade();
    let retain_days_row = view.row_anchor(
        RowAnchor::ClipboardRetainDays,
        "Keep history for",
        Some("How long unpinned items stay in history (0 keeps them indefinitely).".into()),
        slider(
            "clipboard-retain-days",
            clip.retain_days as f32,
            0.0,
            90.0,
            5.0,
            days_label,
            !clip.enabled,
            None,
            &t,
            move |next, _, cx| {
                let days = next.round().clamp(0.0, 90.0) as u32;
                if let Some(v) = e_days.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.clipboard.retain_days = days, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        !clip.enabled,
    );

    let max_label = if clip.max_entries == 0 {
        "No cap".to_string()
    } else {
        format!("{}", clip.max_entries)
    };
    let e_max = cx.entity().downgrade();
    let max_entries_row = view.row_anchor(
        RowAnchor::ClipboardMaxEntries,
        "Keep at most",
        Some("Maximum number of unpinned clipboard items retained on disk (0 removes cap).".into()),
        slider(
            "clipboard-max-entries",
            clip.max_entries as f32,
            0.0,
            20_000.0,
            1_000.0,
            max_label,
            !clip.enabled,
            None,
            &t,
            move |next, _, cx| {
                let count = next.round().clamp(0.0, 20_000.0) as u32;
                if let Some(v) = e_max.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.clipboard.max_entries = count, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        !clip.enabled,
    );

    let retention_section = section(
        "Retention",
        Some("Limit how long and how many unpinned entries are kept.".into()),
        vec![
            retain_days_row.into_any_element(),
            max_entries_row.into_any_element(),
        ],
        &t,
    );

    // ------------------------------------------------------------ Ignored apps
    let e_add_app = cx.entity().downgrade();
    let e_rm_app = cx.entity().downgrade();
    let ignored_header = view.row_anchor(
        RowAnchor::ClipboardIgnoredApps,
        "Ignored applications",
        Some("Copies made inside these programs are never recorded (password managers already opt out).".into()),
        div()
            .when(narrow || compact, |d| d.w_full())
            .when(!(narrow || compact), |d| d.w(px(280.0)))
            .flex()
            .when(narrow || compact, |this| this.flex_col())
            .items_center()
            .gap(px(8.0))
            .child(div().flex_1().min_w_0().w_full().child(text_field(
                "clipboard-ignored-app-input",
                &view.panels.clipboard_ignore_input,
                false,
                false,
                None,
                None,
                &t,
                None,
            )))
            .into_any_element(),
        narrow || compact,
        false,
    );
    let ignored_list = div()
        .w_full()
        .px(px(ROW_PAD_X))
        .pb(px(14.0))
        .child(editable_list(
            "clipboard-ignored-apps",
            &clip.ignored_apps,
            "No ignored applications listed.",
            "Add application",
            &t,
            move |window, cx| {
                if let Some(v) = e_add_app.upgrade() {
                    v.update(cx, |view, cx| {
                        let raw = view
                            .panels
                            .clipboard_ignore_input
                            .read(cx)
                            .value()
                            .trim()
                            .to_string();
                        if raw.is_empty() {
                            return;
                        }
                        view.panels
                            .clipboard_ignore_input
                            .update(cx, |f, cx| f.set_value("", window, cx));
                        view.update_prefs(
                            |p| {
                                if !p
                                    .clipboard
                                    .ignored_apps
                                    .iter()
                                    .any(|a| a.eq_ignore_ascii_case(&raw))
                                {
                                    p.clipboard.ignored_apps.push(raw);
                                }
                            },
                            cx,
                        );
                    });
                }
            },
            move |idx, _, cx| {
                if let Some(v) = e_rm_app.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(
                            |p| {
                                if idx < p.clipboard.ignored_apps.len() {
                                    p.clipboard.ignored_apps.remove(idx);
                                }
                            },
                            cx,
                        );
                    });
                }
            },
        ));

    // -------------------------------------------------------------- Stored now
    let count_hint = match view.panels.clipboard_count {
        Some(0) => "Clipboard history is currently empty.".to_string(),
        Some(1) => "1 entry stored locally.".to_string(),
        Some(n) => format!("{n} entries stored locally."),
        None => "Checking stored clipboard entries...".to_string(),
    };
    let armed_unpinned = view.is_action_armed(ARM_CLEAR_UNPINNED);
    let armed_all = view.is_action_armed(ARM_CLEAR_ALL);
    let e_clear_unpinned = cx.entity().downgrade();
    let e_clear_all = cx.entity().downgrade();

    let clear_row = view.row_anchor(
        RowAnchor::ClipboardClear,
        "Stored now",
        Some(count_hint.into()),
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(confirm_button(
                "clipboard-clear-unpinned",
                "Clear unpinned",
                "Confirm clear unpinned?",
                armed_unpinned,
                &t,
                move |_, cx| {
                    if let Some(v) = e_clear_unpinned.upgrade() {
                        v.update(cx, |view, cx| {
                            if view.confirm_or_arm(ARM_CLEAR_UNPINNED, cx) {
                                run_clipboard_clear(view, false, cx);
                            }
                        });
                    }
                },
            ))
            .child(confirm_button(
                "clipboard-clear-all",
                "Clear everything",
                "Confirm clear all?",
                armed_all,
                &t,
                move |_, cx| {
                    if let Some(v) = e_clear_all.upgrade() {
                        v.update(cx, |view, cx| {
                            if view.confirm_or_arm(ARM_CLEAR_ALL, cx) {
                                run_clipboard_clear(view, true, cx);
                            }
                        });
                    }
                },
            ))
            .into_any_element(),
        narrow || compact,
        false,
    );

    let mut storage_rows: Vec<AnyElement> = vec![
        div()
            .w_full()
            .flex()
            .flex_col()
            .child(ignored_header)
            .child(ignored_list)
            .into_any_element(),
        clear_row.into_any_element(),
    ];
    if let Some(note) = view.panels.clipboard_note.clone() {
        storage_rows.push(
            div()
                .px(px(ROW_PAD_X))
                .py(px(10.0))
                .child(notice_banner(note, false, &t))
                .into_any_element(),
        );
    }

    let storage_section = section(
        "Exclusions & storage",
        Some("Exclude sensitive programs and manage stored history.".into()),
        storage_rows,
        &t,
    );

    div()
        .w_full()
        .flex()
        .flex_col()
        .child(div().w_full().pb(px(14.0)).child(notice_banner(
            "Background clipboard recording and retention run natively. The Clipboard History viewer window is not in the native app yet.",
            false,
            &t,
        )))
        .child(recording_section)
        .child(retention_section)
        .child(storage_section)
}

fn run_clipboard_clear(view: &mut SettingsView, everything: bool, cx: &mut Context<SettingsView>) {
    let brain = view.brain.clone();
    cx.spawn(async move |weak, cx| {
        polled("settings clipboard clear", async move {
            let res = brain.clipboard_clear(everything).await;
            let count = brain.clipboard_count().await.ok();
            let _ = weak.update(cx, |view, cx| {
                if let Some(c) = count {
                    view.panels.clipboard_count = Some(c);
                }
                match res {
                    Ok(removed) => {
                        view.panels.clipboard_note =
                            Some(format!("Removed {removed} clipboard entry(ies).").into());
                    }
                    Err(err) => {
                        view.panels.clipboard_note =
                            Some(format!("Could not clear clipboard: {err}").into());
                    }
                }
                cx.notify();
            });
        })
        .await
    })
    .detach();
}
