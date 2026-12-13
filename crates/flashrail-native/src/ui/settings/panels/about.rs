//! About panel (3 `RowAnchor`s).
//!
//! Displays the FlashRail identity hero, current version, Rust + GPUI credits,
//! live signed-update state machine (`Unknown` -> `UpToDate` -> `Available` ->
//! `Downloading` -> `Ready` / `Failed`), and AGPL-3.0 licence details.

use flashrail_core::update::Progress;
use gpui_kit::{
    div, linear_color_stop, linear_gradient, px, relative, Context, Div, FontWeight, IntoElement,
    ParentElement, SharedString, Styled,
};

use crate::ui::guard::polled;
use crate::ui::settings::controls::{
    notice_banner, section, top_bevel_shadow, CONTROL_RADIUS, ROW_PAD_X,
};
use crate::ui::settings::panels;
use crate::ui::settings::search::RowAnchor;
use crate::ui::settings::SettingsView;

/// Renders the About panel with all 3 `RowAnchor`s painted cleanly.
pub fn render(view: &SettingsView, narrow: bool, cx: &mut Context<SettingsView>) -> Div {
    let t = view.tokens;
    let update = &view.panels.update_state;
    let version = if !update.current.is_empty() {
        update.current.clone()
    } else if !view.panels.diagnostics.version.is_empty() {
        view.panels.diagnostics.version.clone()
    } else {
        env!("CARGO_PKG_VERSION").to_string()
    };

    let weak = cx.entity().downgrade();
    let see_welcome = view.panel_button("about-welcome", "See the welcome", move |window, cx| {
        let _ = weak.update(cx, |view, cx| {
            crate::ui::settings::onboarding::open(view, true, window, cx)
        });
    });
    let hero = div()
        .relative()
        .w_full()
        .mb(px(14.0))
        .p(px(16.0))
        .rounded(px(8.0))
        .bg(t.section_bg)
        .border_1()
        .border_color(t.section_border)
        .shadow(vec![top_bevel_shadow(t.top_bevel)])
        .overflow_hidden()
        .flex()
        .flex_col()
        .gap(px(8.0))
        // Subtle 1 px spectral top hairline along the About hero card (R1).
        .child(
            div()
                .absolute()
                .top_0()
                .left(px(16.0))
                .right(px(16.0))
                .h(px(1.0))
                .bg(linear_gradient(
                    90.0,
                    linear_color_stop(t.focus_left.opacity(if t.light { 0.0 } else { 0.45 }), 0.0),
                    linear_color_stop(
                        t.focus_right.opacity(if t.light { 0.0 } else { 0.45 }),
                        1.0,
                    ),
                )),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(
                    div()
                        .size(px(28.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(crate::ui::launcher::mark_vector(t.text_primary, 28.0)),
                )
                .child(
                    div()
                        .text_size(px(17.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.text_primary)
                        .child("FlashRail"),
                )
                .child(div().flex_1())
                .child(see_welcome),
        )
        .child(
            div()
                .text_size(px(12.0))
                .text_color(t.text_secondary)
                .child("Written in Rust with GPUI. Extensions run on a bundled Node, each command in its own worker."),
        );

    let version_row = view.row_anchor(
        RowAnchor::AboutVersion,
        "Version",
        Some("Native Windows launcher build currently running.".into()),
        div()
            .text_size(px(12.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.text_primary)
            .child(version)
            .into_any_element(),
        narrow,
        false,
    );

    let e_check = cx.entity().downgrade();
    let e_install = cx.entity().downgrade();
    let e_restart = cx.entity().downgrade();

    let (update_hint, update_control, download_pct, failed_why, release_notes) = match &update
        .progress
    {
        Progress::Unknown => (
            "Signed updates are checked on demand when you summon FlashRail or press Check now."
                .to_string(),
            view.panel_button("about-check-updates", "Check now", move |_, cx| {
                if let Some(v) = e_check.upgrade() {
                    v.update(cx, |view, cx| {
                        let brain = view.brain.clone();
                        cx.spawn(async move |weak, cx| {
                            polled("settings about check update", async move {
                                brain.check_for_update(true).await;
                                let next = brain.update_state().await;
                                let _ = weak.update(cx, |view, cx| {
                                    view.apply_update_state(next, cx);
                                });
                            })
                            .await
                        })
                        .detach();
                    });
                }
            })
            .into_any_element(),
            None,
            None,
            None,
        ),
        Progress::UpToDate => (
            "FlashRail is up to date.".to_string(),
            view.panel_button("about-recheck-updates", "Check again", move |_, cx| {
                if let Some(v) = e_check.upgrade() {
                    v.update(cx, |view, cx| {
                        let brain = view.brain.clone();
                        cx.spawn(async move |weak, cx| {
                            polled("settings about recheck update", async move {
                                brain.check_for_update(true).await;
                                let next = brain.update_state().await;
                                let _ = weak.update(cx, |view, cx| {
                                    view.apply_update_state(next, cx);
                                });
                            })
                            .await
                        })
                        .detach();
                    });
                }
            })
            .into_any_element(),
            None,
            None,
            None,
        ),
        Progress::Available { version, notes } => (
            format!("Version {version} is available and verified.").to_string(),
            view.panel_button(
                "about-install-update",
                "Update and restart",
                move |_, cx| {
                    if let Some(v) = e_install.upgrade() {
                        v.update(cx, |view, cx| {
                            let brain = view.brain.clone();
                            cx.spawn(async move |weak, cx| {
                                polled("settings about install update", async move {
                                    let res = brain.install_update().await;
                                    let next = brain.update_state().await;
                                    let _ = weak.update(cx, |view, cx| {
                                        if let Err(err) = res {
                                            view.panels.about_error = Some(err.into());
                                        }
                                        view.apply_update_state(next, cx);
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
            None,
            None,
            notes.clone(),
        ),
        Progress::Downloading { version, percent } => (
            match percent {
                Some(p) => format!("Downloading version {version} ({p}%)..."),
                None => format!("Downloading version {version}..."),
            },
            div()
                .text_size(px(12.0))
                .text_color(t.text_secondary)
                .child("Downloading...")
                .into_any_element(),
            Some(percent.unwrap_or(50)),
            None,
            None,
        ),
        Progress::Ready { version } => (
            format!("Version {version} is downloaded and verified. Restart to finish installing."),
            view.panel_button("about-restart-update", "Restart now", move |_, cx| {
                if let Some(v) = e_restart.upgrade() {
                    v.update(cx, |view, cx| {
                        view.panels.about_error = None;
                        let brain = view.brain.clone();
                        cx.spawn(async move |weak, cx| {
                            polled("settings about restart update", async move {
                                if let Err(err) = brain.restart_for_update().await {
                                    let _ = weak.update(cx, |view, cx| {
                                        view.panels.about_error = Some(err.into());
                                        cx.notify();
                                    });
                                }
                            })
                            .await
                        })
                        .detach();
                    });
                }
            })
            .into_any_element(),
            None,
            None,
            None,
        ),
        Progress::Failed { why } => (
            "Last update check could not complete.".to_string(),
            view.panel_button("about-retry-updates", "Try again", move |_, cx| {
                if let Some(v) = e_check.upgrade() {
                    v.update(cx, |view, cx| {
                        view.panels.about_error = None;
                        panels::refresh_about(view, cx);
                        let brain = view.brain.clone();
                        cx.spawn(async move |weak, cx| {
                            polled("settings about retry update", async move {
                                brain.check_for_update(true).await;
                                let next = brain.update_state().await;
                                let _ = weak.update(cx, |view, cx| {
                                    view.apply_update_state(next, cx);
                                });
                            })
                            .await
                        })
                        .detach();
                    });
                }
            })
            .into_any_element(),
            None,
            Some(why.clone()),
            None,
        ),
    };

    let updates_row = view.row_anchor(
        RowAnchor::AboutUpdates,
        "Updates",
        Some(update_hint.into()),
        update_control,
        narrow,
        false,
    );

    let mut build_rows = vec![
        version_row.into_any_element(),
        updates_row.into_any_element(),
    ];

    if let Some(pct) = download_pct {
        let frac = (f32::from(pct.min(100))) / 100.0;
        build_rows.push(
            div()
                .w_full()
                .px(px(ROW_PAD_X))
                .pb(px(12.0))
                .child(
                    div()
                        .w_full()
                        .h(px(5.0))
                        .rounded(px(3.0))
                        .bg(t.control_border)
                        .child(
                            div()
                                .h_full()
                                .w(relative(frac))
                                .rounded(px(3.0))
                                .bg(t.focus_ring),
                        ),
                )
                .into_any_element(),
        );
    }

    if let Some(notes) = release_notes {
        if !notes.trim().is_empty() {
            build_rows.push(
                div()
                    .w_full()
                    .px(px(ROW_PAD_X))
                    .pb(px(12.0))
                    .child(
                        div()
                            .w_full()
                            .p(px(10.0))
                            .rounded(px(CONTROL_RADIUS))
                            .bg(t.control_bg)
                            .border_1()
                            .border_color(t.control_border)
                            .text_size(px(12.0))
                            .text_color(t.text_secondary)
                            .child(notes),
                    )
                    .into_any_element(),
            );
        }
    }

    if let Some(err) =
        failed_why.or_else(|| view.panels.about_error.as_ref().map(ToString::to_string))
    {
        build_rows.push(
            div()
                .w_full()
                .px(px(ROW_PAD_X))
                .pb(px(12.0))
                .child(notice_banner(SharedString::from(err), true, &t))
                .into_any_element(),
        );
    }

    let license_row = view.row_anchor(
        RowAnchor::AboutLicence,
        "License",
        Some("GNU Affero General Public License v3 (AGPL-3.0-only).".into()),
        div()
            .text_size(px(12.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.text_primary)
            .child("AGPL-3.0")
            .into_any_element(),
        narrow,
        false,
    );
    build_rows.push(license_row.into_any_element());

    let build_section = section(
        "Build",
        Some("Current release, signed updater status, and license.".into()),
        build_rows,
        &t,
    );

    div()
        .w_full()
        .flex()
        .flex_col()
        .child(hero)
        .child(build_section)
}
