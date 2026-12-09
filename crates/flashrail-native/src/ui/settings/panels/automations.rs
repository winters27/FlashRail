//! Automations panel (1 `RowAnchor`).
//!
//! Reads Windows Task Scheduler tasks inside `\Flashrail`, flags any suspect
//! or tampered tasks honestly instead of hiding them, removes tasks behind a
//! two-click confirmation, and schedules new triggers for safe schedulable
//! actions without keeping any idle background timer inside Flashrail.

use flashrail_core::automation::{Trigger, When};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AppContext, Context, Div, FontWeight, IntoElement, ParentElement, SharedString, Styled,
};

use crate::ui::guard::polled;
use crate::ui::settings::controls::{
    confirm_button, notice_banner, section, segmented, select_trigger, text_field, SegmentedOption,
    SelectOption, CONTROL_RADIUS, ROW_PAD_X,
};
use crate::ui::settings::panels;
use crate::ui::settings::search::RowAnchor;
use crate::ui::settings::SettingsView;

/// Select key for choosing which schedulable action a new trigger runs.
pub const SELECT_AUTOMATION_ACTION: &str = "automations.action";

/// Renders the Automations panel with `RowAnchor::AutomationsTriggers` painted cleanly.
pub fn render(
    view: &SettingsView,
    narrow: bool,
    compact: bool,
    cx: &mut Context<SettingsView>,
) -> Div {
    let t = view.tokens;
    let rows = &view.panels.automations;

    let e_refresh = cx.entity().downgrade();
    let header_row = view.row_anchor(
        RowAnchor::AutomationsTriggers,
        "Triggers in Task Scheduler",
        Some("Stored directly in Windows Task Scheduler (\\Flashrail) so scheduled runs survive restarts with zero idle CPU inside FlashRail.".into()),
        div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(t.text_muted)
                    .child(format!("{} trigger(s)", rows.len())),
            )
            .child(view.panel_button("auto-refresh", "Refresh", move |_, cx| {
                if let Some(v) = e_refresh.upgrade() {
                    v.update(cx, |view, cx| panels::refresh_automations(view, cx));
                }
            }))
            .into_any_element(),
        narrow,
        false,
    );

    let mut list = div()
        .w_full()
        .px(px(ROW_PAD_X))
        .pb(px(12.0))
        .flex()
        .flex_col()
        .gap(px(8.0));

    if rows.is_empty() {
        list = list.child(
            div()
                .text_size(px(12.0))
                .text_color(t.text_muted)
                .child("No scheduled triggers in Task Scheduler yet."),
        );
    } else {
        for (idx, row) in rows.iter().enumerate() {
            let confirm_key = format!("auto-rm-{}", row.name);
            let armed = view.is_action_armed(&confirm_key);
            let task_name = row.name.clone();
            let e_rm = cx.entity().downgrade();

            let mut card = div()
                .w_full()
                .px(px(12.0))
                .py(px(10.0))
                .rounded(px(CONTROL_RADIUS))
                .bg(t.control_bg)
                .border_1()
                .border_color(if row.suspect.is_some() {
                    t.warning_accent
                } else {
                    t.control_border
                })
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
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .text_size(px(13.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.text_primary)
                                        .child(match &row.title {
                                            Some(title) => format!("{} ({title})", row.name),
                                            None => row.name.clone(),
                                        }),
                                )
                                .child(div().text_size(px(11.5)).text_color(t.text_muted).child(
                                    format!(
                                        "{} | Next: {}",
                                        if row.enabled { "Enabled" } else { "Disabled" },
                                        row.next.as_deref().unwrap_or("none scheduled")
                                    ),
                                )),
                        )
                        .child(confirm_button(
                            SharedString::from(format!("auto-remove-{idx}")),
                            "Remove",
                            "Remove trigger?",
                            armed,
                            &t,
                            move |_, cx| {
                                let key = confirm_key.clone();
                                let name = task_name.clone();
                                if let Some(v) = e_rm.upgrade() {
                                    v.update(cx, |view, cx| {
                                        if view.confirm_or_arm(&key, cx) {
                                            let brain = view.brain.clone();
                                            cx.spawn(async move |weak, cx| {
                                                polled(
                                                    "settings automation unschedule",
                                                    async move {
                                                        let res = brain.unschedule(name).await;
                                                        let _ = weak.update(cx, |view, cx| {
                                                            match res {
                                                                Ok(()) => {
                                                                    view.panels.auto_error = None;
                                                                    view.panels.auto_note = Some(
                                                                        "Trigger removed.".into(),
                                                                    );
                                                                }
                                                                Err(err) => {
                                                                    view.panels.auto_error =
                                                                        Some(err.into());
                                                                }
                                                            }
                                                            panels::refresh_automations(view, cx);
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
                );

            if let Some(target) = &row.target {
                if !target.is_empty() {
                    card = card.child(
                        div()
                            .text_size(px(11.5))
                            .text_color(t.text_secondary)
                            .child(format!("Target: {target}")),
                    );
                }
            }
            if let Some(suspect) = &row.suspect {
                card = card.child(notice_banner(
                    format!("Unverified task: {suspect}"),
                    true,
                    &t,
                ));
            }
            list = list.child(card);
        }
    }

    // -------------------------------------------------------- Add trigger form
    let offers = &view.panels.auto_offers;
    let chosen_action_id = if !view.panels.auto_action.is_empty()
        && offers.iter().any(|o| o.id == view.panels.auto_action)
    {
        view.panels.auto_action.clone()
    } else {
        offers.first().map(|o| o.id.clone()).unwrap_or_default()
    };
    let chosen_action_label = offers
        .iter()
        .find(|o| o.id == chosen_action_id)
        .map(|o| o.title.as_str())
        .unwrap_or("Choose action...");

    let act_open = view
        .open_select()
        .is_some_and(|o| o.key.as_ref() == SELECT_AUTOMATION_ACTION);
    let e_act = cx.entity().downgrade();
    let e_when = cx.entity().downgrade();
    let e_sched = cx.entity().downgrade();

    let when_opts = [
        SegmentedOption {
            value: "daily".into(),
            label: "Daily".into(),
        },
        SegmentedOption {
            value: "logon".into(),
            label: "At logon".into(),
        },
        SegmentedOption {
            value: "unlock".into(),
            label: "On unlock".into(),
        },
    ];
    let when_val = view.panels.auto_when_kind.as_str();
    let is_daily = when_val == "daily";

    let add_form = div()
        .w_full()
        .px(px(ROW_PAD_X))
        .pb(px(14.0))
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(
            div()
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_primary)
                .child("Add a trigger"),
        )
        .child(
            div()
                .w_full()
                .flex()
                .when(narrow || compact, |d| d.flex_col())
                .items_center()
                .gap(px(8.0))
                .child(div().flex_1().min_w_0().w_full().child(text_field(
                    "auto-name-input",
                    &view.panels.auto_name_input,
                    false,
                    false,
                    None,
                    None,
                    &t,
                    None,
                )))
                .child(select_trigger(
                    "auto-action-select",
                    SharedString::from(SELECT_AUTOMATION_ACTION),
                    chosen_action_label,
                    act_open,
                    offers.is_empty(),
                    &view.trigger_bounds,
                    &t,
                    move |_, cx| {
                        if let Some(v) = e_act.upgrade() {
                            v.update(cx, |view, cx| {
                                let opts: Vec<SelectOption> = view
                                    .panels
                                    .auto_offers
                                    .iter()
                                    .map(|o| SelectOption {
                                        value: o.id.clone().into(),
                                        label: o.title.clone().into(),
                                    })
                                    .collect();
                                let cur = view.panels.auto_action.clone();
                                view.toggle_select(
                                    SharedString::from(SELECT_AUTOMATION_ACTION),
                                    opts,
                                    SharedString::from(cur),
                                    cx,
                                );
                            });
                        }
                    },
                )),
        )
        .child(
            div()
                .w_full()
                .flex()
                .when(narrow || compact, |d| d.flex_col())
                .items_center()
                .gap(px(8.0))
                .child(div().flex_1().min_w_0().w_full().child(text_field(
                    "auto-target-input",
                    &view.panels.auto_target_input,
                    true,
                    false,
                    None,
                    None,
                    &t,
                    None,
                )))
                .child(segmented(
                    "auto-when-kind",
                    &when_opts,
                    when_val,
                    false,
                    &t,
                    move |chosen, _, cx| {
                        let next = chosen.to_string();
                        if let Some(v) = e_when.upgrade() {
                            v.update(cx, |view, cx| {
                                view.panels.auto_when_kind = next;
                                cx.notify();
                            });
                        }
                    },
                )),
        )
        .child(
            div()
                .w_full()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.0))
                .when(is_daily, |d| {
                    d.child(div().w(px(72.0)).child(text_field(
                        "auto-hour-input",
                        &view.panels.auto_hour_input,
                        true,
                        false,
                        None,
                        None,
                        &t,
                        None,
                    )))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(t.text_muted)
                            .child(":"),
                    )
                    .child(div().w(px(72.0)).child(text_field(
                        "auto-min-input",
                        &view.panels.auto_min_input,
                        true,
                        false,
                        None,
                        None,
                        &t,
                        None,
                    )))
                })
                .child(
                    view.panel_button("auto-schedule-submit", "Schedule", move |window, cx| {
                        let action_id = chosen_action_id.clone();
                        if let Some(v) = e_sched.upgrade() {
                            let window_handle = window.window_handle();
                            v.update(cx, |view, cx| {
                                let name = view
                                    .panels
                                    .auto_name_input
                                    .read(cx)
                                    .value()
                                    .trim()
                                    .to_string();
                                let target = view
                                    .panels
                                    .auto_target_input
                                    .read(cx)
                                    .value()
                                    .trim()
                                    .to_string();
                                if name.is_empty() {
                                    view.panels.auto_error =
                                        Some("Enter a name for the trigger.".into());
                                    cx.notify();
                                    return;
                                }
                                if action_id.is_empty() {
                                    view.panels.auto_error =
                                        Some("Choose an action to schedule.".into());
                                    cx.notify();
                                    return;
                                }
                                let when = match view.panels.auto_when_kind.as_str() {
                                    "logon" => When::AtLogon,
                                    "unlock" => When::OnUnlock,
                                    _ => {
                                        let h = view
                                            .panels
                                            .auto_hour_input
                                            .read(cx)
                                            .value()
                                            .trim()
                                            .parse::<u8>();
                                        let m = view
                                            .panels
                                            .auto_min_input
                                            .read(cx)
                                            .value()
                                            .trim()
                                            .parse::<u8>();
                                        match (h, m) {
                                            (Ok(hour), Ok(minute))
                                                if hour <= 23 && minute <= 59 =>
                                            {
                                                When::Daily { hour, minute }
                                            }
                                            _ => {
                                                view.panels.auto_error = Some(
                                                    "Enter a valid 24-hour time (00-23 : 00-59)."
                                                        .into(),
                                                );
                                                cx.notify();
                                                return;
                                            }
                                        }
                                    }
                                };
                                let trigger = Trigger {
                                    name,
                                    action: action_id,
                                    target,
                                    kind: None,
                                    argument: None,
                                    when,
                                };
                                view.panels.auto_error = None;
                                let brain = view.brain.clone();
                                cx.spawn(async move |weak, cx| {
                                    polled("settings automation schedule", async move {
                                        let res = brain.schedule(trigger).await;
                                        let _ = cx.update_window(window_handle, |_, window, cx| {
                                            if let Some(view) = weak.upgrade() {
                                                view.update(cx, |view, cx| match res {
                                                    Ok(msg) => {
                                                        view.panels.auto_error = None;
                                                        view.panels.auto_note = Some(msg.into());
                                                        view.panels
                                                            .auto_name_input
                                                            .update(cx, |f, cx| {
                                                                f.set_value("", window, cx)
                                                            });
                                                        view.panels
                                                            .auto_target_input
                                                            .update(cx, |f, cx| {
                                                                f.set_value("", window, cx)
                                                            });
                                                        panels::refresh_automations(view, cx);
                                                    }
                                                    Err(err) => {
                                                        view.panels.auto_error = Some(err.into());
                                                        cx.notify();
                                                    }
                                                });
                                            }
                                        });
                                    })
                                    .await
                                })
                                .detach();
                            });
                        }
                    }),
                ),
        )
        .when_some(view.panels.auto_error.clone(), |d, err| {
            d.child(notice_banner(err, true, &t))
        })
        .when_some(view.panels.auto_note.clone(), |d, note| {
            d.child(notice_banner(note, false, &t))
        });

    let info = div()
        .w_full()
        .px(px(ROW_PAD_X))
        .pb(px(14.0))
        .child(notice_banner(
            "Only actions that can run unattended without an approval prompt can be scheduled here. Shell scripts and file writes are intentionally excluded.",
            false,
            &t,
        ));

    let triggers_section = section(
        "Scheduled automations",
        Some("Run safe FlashRail actions on a schedule via Windows Task Scheduler.".into()),
        vec![
            header_row.into_any_element(),
            list.into_any_element(),
            add_form.into_any_element(),
            info.into_any_element(),
        ],
        &t,
    );

    div().w_full().flex().flex_col().child(triggers_section)
}
