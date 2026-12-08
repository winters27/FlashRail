//! AI Chat panel (6 `RowAnchor`s).
//!
//! Renders the configured AI providers with crisp monochrome provider marks,
//! per-provider model/address/key setup (with native GPUI masked input),
//! per-provider token & cost usage with reset, SearXNG web search address, and
//! Windows Hello approval gate with live enrollment status.

use flashrail_core::ai::provider::{self, Provider, Wire};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, img, px, Context, Div, FontWeight, ImageSource, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled,
};

use crate::ui::guard::{guard, polled};
use crate::ui::settings::controls::{
    notice_banner, section, select_trigger, text_field, toggle, SelectOption, CONTROL_RADIUS,
    ROW_PAD_X,
};
use crate::ui::settings::panels;
use crate::ui::settings::search::RowAnchor;
use crate::ui::settings::SettingsView;

/// Select key for choosing a model from the active provider's fetched model list.
pub const SELECT_AI_MODEL: &str = "ai.model";
/// Select key for adding a known provider from `ai_known()`.
pub const SELECT_AI_ADD_PROVIDER: &str = "ai.add_provider";

/// Validates an optional AI endpoint URL (`http://` or `https://`).
pub fn validate_http_url(raw: &str, label: &str) -> Option<SharedString> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        None
    } else {
        Some(format!("{label} must start with https:// or http://.").into())
    }
}

/// Formats a token count cleanly (`1.2k`, `3.4M`, or exact count).
fn format_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

/// Returns the active provider selected in `prefs.ai` (falling back to the sole
/// configured provider if `prefs.ai.provider` is empty).
pub fn active_provider(ai: &flashrail_core::preferences::Ai) -> Option<&Provider> {
    if !ai.provider.is_empty() {
        if let Some(found) = ai.providers.iter().find(|p| p.id == ai.provider) {
            return Some(found);
        }
    }
    if ai.providers.len() == 1 {
        ai.providers.first()
    } else {
        None
    }
}

/// Renders the AI Chat panel with all 6 `RowAnchor`s painted cleanly.
pub fn render(
    view: &mut SettingsView,
    narrow: bool,
    compact: bool,
    cx: &mut Context<SettingsView>,
) -> Div {
    let t = view.tokens;
    let ink = if t.light {
        (24u8, 24u8, 28u8)
    } else {
        (232u8, 232u8, 236u8)
    };
    let ai = view.prefs.ai.clone();
    let chosen = active_provider(&ai).cloned();
    let chosen_id = chosen.as_ref().map(|p| p.id.clone()).unwrap_or_default();
    let is_cli = chosen.as_ref().is_some_and(|p| p.wire == Wire::ClaudeCode);
    let is_local = chosen
        .as_ref()
        .is_some_and(|p| provider::is_on_this_network(&p.base_url));

    // ------------------------------------------------------------- Provider list
    let mut chips = div()
        .w_full()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(8.0));
    for p in &ai.providers {
        let selected = p.id == chosen_id;
        let mark = view.icons.ai_mark(&p.id, 16, ink);
        let pid = p.id.clone();
        let pid_rm = p.id.clone();
        let e_sel = cx.entity().downgrade();
        let e_rm = cx.entity().downgrade();
        let label = if p.name.trim().is_empty() {
            p.id.clone()
        } else {
            p.name.clone()
        };

        chips = chips.child(
            div()
                .flex()
                .items_center()
                .gap(px(4.0))
                .rounded(px(CONTROL_RADIUS))
                .bg(if selected {
                    t.control_pressed
                } else {
                    t.control_bg
                })
                .border_1()
                .border_color(if selected {
                    t.control_border_lit
                } else {
                    t.control_border
                })
                .pl(px(8.0))
                .pr(px(4.0))
                .h(px(30.0))
                .child(
                    div()
                        .id(SharedString::from(format!("ai-select-{}", p.id)))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .cursor_pointer()
                        .on_click(move |_, window, cx| {
                            guard("settings ai select provider", || {
                                let pid = pid.clone();
                                if let Some(v) = e_sel.upgrade() {
                                    v.update(cx, |view, cx| {
                                        view.select_ai_provider(&pid, window, cx);
                                    });
                                }
                            });
                        })
                        .child(img(ImageSource::Image(mark)).w(px(14.0)).h(px(14.0)))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(if selected {
                                    FontWeight::MEDIUM
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(t.text_primary)
                                .child(label),
                        ),
                )
                .child({
                    let rm_key = format!("ai-remove-{}", p.id);
                    let armed = view.is_action_armed(&rm_key);
                    if armed {
                        div()
                            .id(SharedString::from(format!("ai-remove-{}", p.id)))
                            .h(px(20.0))
                            .px(px(6.0))
                            .rounded(px(CONTROL_RADIUS - 2.0))
                            .bg(t.danger_fill)
                            .border_1()
                            .border_color(t.danger_border)
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.danger_text)
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .on_click(move |_, window, cx| {
                                guard("settings ai remove armed", || {
                                    let pid_rm = pid_rm.clone();
                                    let key = rm_key.clone();
                                    if let Some(v) = e_rm.upgrade() {
                                        v.update(cx, |view, cx| {
                                            if view.confirm_or_arm(&key, cx) {
                                                view.remove_ai_provider(&pid_rm, window, cx);
                                            }
                                        });
                                    }
                                });
                            })
                            .child("Remove?")
                    } else {
                        div()
                            .id(SharedString::from(format!("ai-remove-{}", p.id)))
                            .w(px(20.0))
                            .h(px(20.0))
                            .rounded(px(4.0))
                            .text_size(px(11.0))
                            .text_color(t.text_muted)
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_center()
                            .on_click(move |_, window, cx| {
                                guard("settings ai remove arm", || {
                                    let pid_rm = pid_rm.clone();
                                    let key = rm_key.clone();
                                    if let Some(v) = e_rm.upgrade() {
                                        v.update(cx, |view, cx| {
                                            if view.confirm_or_arm(&key, cx) {
                                                view.remove_ai_provider(&pid_rm, window, cx);
                                            }
                                        });
                                    }
                                });
                            })
                            .child("\u{2715}")
                    }
                }),
        );
    }

    let add_open = view
        .open_select()
        .is_some_and(|o| o.key.as_ref() == SELECT_AI_ADD_PROVIDER);
    let e_add = cx.entity().downgrade();
    let e_chat = cx.entity().downgrade();
    let can_open_ask = view.brain.can_open_ask();
    let provider_controls = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(8.0))
        .child(select_trigger(
            "ai-add-provider-select",
            SharedString::from(SELECT_AI_ADD_PROVIDER),
            "Add provider...",
            add_open,
            false,
            &view.trigger_bounds,
            &t,
            move |_, cx| {
                if let Some(v) = e_add.upgrade() {
                    v.update(cx, |view, cx| {
                        let existing: Vec<String> = view
                            .prefs
                            .ai
                            .providers
                            .iter()
                            .map(|p| p.id.clone())
                            .collect();
                        let mut opts: Vec<SelectOption> = view
                            .panels
                            .ai_offers
                            .iter()
                            .filter(|o| !existing.contains(&o.provider.id))
                            .map(|o| SelectOption {
                                value: o.provider.id.clone().into(),
                                label: o.provider.name.clone().into(),
                            })
                            .collect();
                        opts.push(SelectOption {
                            value: "custom".into(),
                            label: "Custom OpenAI-compatible...".into(),
                        });
                        view.toggle_select(
                            SharedString::from(SELECT_AI_ADD_PROVIDER),
                            opts,
                            SharedString::from(""),
                            cx,
                        );
                    });
                }
            },
        ))
        .when(can_open_ask, |this| {
            this.child(
                view.panel_button("ai-open-chat", "Open Chat", move |_, cx| {
                    if let Some(v) = e_chat.upgrade() {
                        v.update(cx, |view, cx| {
                            let brain = view.brain.clone();
                            cx.spawn(async move |weak, cx| {
                                polled("settings open ai chat", async move {
                                    let res = brain.open_ask().await;
                                    let _ = weak.update(cx, |view, cx| {
                                        if let Err(err) = res {
                                            view.panels.ai_error = Some(err.into());
                                            cx.notify();
                                        }
                                    });
                                })
                                .await
                            })
                            .detach();
                        });
                    }
                }),
            )
        });

    let provider_hint = match &chosen {
        Some(p) => {
            if let Some(missing) = provider::what_is_missing(p) {
                format!("Active: {} ({missing})", p.name)
            } else {
                format!("Active: {}.", p.name)
            }
        }
        None => {
            if can_open_ask {
                "Add an AI provider below to answer questions with Tab in the launcher.".to_string()
            } else {
                "Add an AI provider below to prepare your model and credentials.".to_string()
            }
        }
    };
    let provider_row = view.row_anchor(
        RowAnchor::AiProvider,
        "Provider",
        Some(provider_hint.into()),
        provider_controls.into_any_element(),
        narrow,
        false,
    );

    // ------------------------------------------------------------- Model row
    let has_provider = chosen.is_some();
    let model_disabled = !has_provider || is_cli;
    let fetched_models = view.panels.ai_models.clone();
    let e_refresh_models = cx.entity().downgrade();
    let e_pick_model = cx.entity().downgrade();
    let e_save_model = cx.entity().downgrade();
    let model_open = view
        .open_select()
        .is_some_and(|o| o.key.as_ref() == SELECT_AI_MODEL);
    let active_model_label = chosen
        .as_ref()
        .map(|p| {
            if p.model.trim().is_empty() {
                "Choose model...".to_string()
            } else {
                p.model.clone()
            }
        })
        .unwrap_or_else(|| "None".to_string());

    let model_control = div()
        .when(narrow || compact, |d| d.w_full())
        .when(!(narrow || compact), |d| d.w(px(340.0)))
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(8.0))
        .when(!fetched_models.is_empty() && !model_disabled, |d| {
            d.child(select_trigger(
                "ai-model-select",
                SharedString::from(SELECT_AI_MODEL),
                active_model_label.clone(),
                model_open,
                model_disabled,
                &view.trigger_bounds,
                &t,
                move |_, cx| {
                    if let Some(v) = e_pick_model.upgrade() {
                        v.update(cx, |view, cx| {
                            let opts: Vec<SelectOption> = view
                                .panels
                                .ai_models
                                .iter()
                                .map(|m| SelectOption {
                                    value: m.id.clone().into(),
                                    label: m.label.clone().into(),
                                })
                                .collect();
                            let current = active_provider(&view.prefs.ai)
                                .map(|p| p.model.clone())
                                .unwrap_or_default();
                            view.toggle_select(
                                SharedString::from(SELECT_AI_MODEL),
                                opts,
                                SharedString::from(current),
                                cx,
                            );
                        });
                    }
                },
            ))
        })
        .child(div().flex_1().min_w_0().w_full().child(text_field(
            "ai-model-input",
            &view.panels.ai_model_input,
            true,
            model_disabled,
            None,
            None,
            &t,
            None,
        )))
        .when(!model_disabled, |d| {
            d.child(view.panel_button(
                "ai-refresh-models",
                if view.panels.ai_models_loading {
                    "Checking..."
                } else {
                    "Refresh"
                },
                move |_, cx| {
                    if let Some(v) = e_refresh_models.upgrade() {
                        v.update(cx, |view, cx| {
                            view.flush_ai_fields(cx);
                            panels::refresh_ai_models(view, cx);
                        });
                    }
                },
            ))
        })
        .when(!model_disabled && view.panels.ai_fields_dirty, |d| {
            d.child(view.panel_button("ai-save-model", "Save", move |_, cx| {
                if let Some(v) = e_save_model.upgrade() {
                    v.update(cx, |view, cx| view.flush_ai_fields(cx));
                }
            }))
        });

    let model_row = view.row_anchor(
        RowAnchor::AiModel,
        "Model",
        Some(if is_cli {
            "Claude Code uses whatever model your local CLI is configured with.".into()
        } else {
            "Model ID for requests. Press Refresh to list models.".into()
        }),
        model_control.into_any_element(),
        narrow || compact,
        model_disabled,
    );

    // ------------------------------------------------------------- Address row
    let addr_disabled = !has_provider || is_cli;
    let e_save_addr = cx.entity().downgrade();
    let address_row = view.row_anchor(
        RowAnchor::AiAddress,
        "Address",
        Some(if is_cli {
            "Claude Code runs the local CLI binary directly; no endpoint URL is used.".into()
        } else {
            "API base URL (https:// required for remote hosts).".into()
        }),
        div()
            .when(narrow || compact, |d| d.w_full())
            .when(!(narrow || compact), |d| d.w(px(340.0)))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(div().flex_1().min_w_0().w_full().child(text_field(
                "ai-address-input",
                &view.panels.ai_address_input,
                true,
                addr_disabled,
                None,
                view.panels.ai_address_error.clone(),
                &t,
                None,
            )))
            .when(!addr_disabled && view.panels.ai_fields_dirty, |d| {
                d.child(view.panel_button("ai-save-addr", "Save", move |_, cx| {
                    if let Some(v) = e_save_addr.upgrade() {
                        v.update(cx, |view, cx| view.flush_ai_fields(cx));
                    }
                }))
            })
            .into_any_element(),
        narrow || compact,
        addr_disabled,
    );

    // ------------------------------------------------------------- API key row
    let key_disabled = !has_provider || is_cli;
    let e_toggle_key = cx.entity().downgrade();
    let e_save_key = cx.entity().downgrade();
    let key_hint = if is_cli {
        "Uses your signed-in Claude Code session; FlashRail stores no key."
    } else if is_local {
        "Optional for local or LAN endpoints. Sealed with Windows DPAPI if set."
    } else {
        "Sealed with Windows DPAPI; never stored in plain text."
    };
    let key_row = view.row_anchor(
        RowAnchor::AiKey,
        "API key",
        Some(key_hint.into()),
        div()
            .when(narrow || compact, |d| d.w_full())
            .when(!(narrow || compact), |d| d.w(px(340.0)))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(div().flex_1().min_w_0().w_full().child(text_field(
                "ai-api-key-reveal",
                &view.panels.ai_key_input,
                true,
                key_disabled,
                Some(view.panels.ai_key_revealed),
                None,
                &t,
                Some(Box::new(move |window, cx| {
                    if let Some(v) = e_toggle_key.upgrade() {
                        v.update(cx, |view, cx| {
                            let next = !view.panels.ai_key_revealed;
                            view.panels.ai_key_revealed = next;
                            view.panels
                                .ai_key_input
                                .update(cx, |f, cx| f.set_masked(!next, window, cx));
                            cx.notify();
                        });
                    }
                })),
            )))
            .when(!key_disabled && view.panels.ai_fields_dirty, |d| {
                d.child(view.panel_button("ai-save-key", "Save", move |_, cx| {
                    if let Some(v) = e_save_key.upgrade() {
                        v.update(cx, |view, cx| view.flush_ai_fields(cx));
                    }
                }))
            })
            .into_any_element(),
        narrow || compact,
        key_disabled,
    );

    let mut provider_rows = vec![provider_row.into_any_element()];
    if !ai.providers.is_empty() {
        provider_rows.push(
            div()
                .w_full()
                .px(px(ROW_PAD_X))
                .pb(px(12.0))
                .child(chips)
                .into_any_element(),
        );
    }
    if let Some(err) = view.panels.ai_error.clone() {
        provider_rows.push(
            div()
                .w_full()
                .px(px(ROW_PAD_X))
                .pb(px(10.0))
                .child(notice_banner(err, true, &t))
                .into_any_element(),
        );
    }
    provider_rows.push(model_row.into_any_element());
    provider_rows.push(address_row.into_any_element());
    provider_rows.push(key_row.into_any_element());

    // Per-provider usage summary (when usage exists for the chosen provider)
    if let Some(u) = view
        .panels
        .ai_usage
        .iter()
        .find(|u| u.provider == chosen_id)
        .cloned()
    {
        let cost_str = match u.all.spent.cost {
            Some(c) => format!("${c:.4}"),
            None => "unpriced".to_string(),
        };
        let summary = format!(
            "All time: {} answers, {} in / {} out tokens ({cost_str}). Today: {} answers.",
            u.all.spent.answers,
            format_tokens(u.all.spent.input),
            format_tokens(u.all.spent.output),
            u.today.spent.answers,
        );
        let reset_pid = chosen_id.clone();
        let e_reset_usage = cx.entity().downgrade();
        provider_rows.push(
            div()
                .w_full()
                .px(px(ROW_PAD_X))
                .py(px(10.0))
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(t.text_secondary)
                        .child(summary),
                )
                .child(
                    view.panel_button("ai-reset-usage", "Reset usage", move |_, cx| {
                        let pid = reset_pid.clone();
                        if let Some(v) = e_reset_usage.upgrade() {
                            v.update(cx, |view, cx| {
                                let brain = view.brain.clone();
                                cx.spawn(async move |weak, cx| {
                                    polled("settings ai reset usage", async move {
                                        let next = brain.ai_usage_reset(pid).await;
                                        let _ = weak.update(cx, |view, cx| {
                                            view.panels.ai_usage = next;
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
        );
    }

    let provider_section = section("AI provider", None, provider_rows, &t);

    // ------------------------------------------------------------- Tools & safety
    let e_save_searx = cx.entity().downgrade();
    let searx_row = view.row_anchor(
        RowAnchor::AiSearxng,
        "SearXNG address",
        Some("Optional SearXNG URL for web search.".into()),
        div()
            .when(narrow || compact, |d| d.w_full())
            .when(!(narrow || compact), |d| d.w(px(340.0)))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(div().flex_1().min_w_0().w_full().child(text_field(
                "ai-searxng-input",
                &view.panels.ai_searxng_input,
                true,
                false,
                None,
                view.panels.ai_searxng_error.clone(),
                &t,
                None,
            )))
            .when(view.panels.ai_searxng_dirty, |d| {
                d.child(view.panel_button("ai-save-searxng", "Save", move |_, cx| {
                    if let Some(v) = e_save_searx.upgrade() {
                        v.update(cx, |view, cx| view.flush_ai_fields(cx));
                    }
                }))
            })
            .into_any_element(),
        narrow || compact,
        false,
    );

    let hello_hint = match &view.panels.ai_hello {
        Some(h) if h.ready => {
            "Windows Hello is enrolled on this PC. Running commands or writing files will ask for your fingerprint, face, or PIN.".to_string()
        }
        Some(h) => format!(
            "Windows Hello is not enrolled here ({}). Heavy actions fall back to an interactive approval card.",
            h.why.as_deref().unwrap_or("unavailable")
        ),
        None => "Checking Windows Hello availability on this machine...".to_string(),
    };
    let e_hello = cx.entity().downgrade();
    let hello_row = view.row_anchor(
        RowAnchor::AiWindowsHello,
        "Windows Hello to run a command or write a file",
        Some(hello_hint.into()),
        toggle(
            "ai-windows-hello",
            ai.hello_for_heavy_actions,
            false,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_hello.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.ai.hello_for_heavy_actions = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let safety_section = section(
        "Web search & safety",
        Some("Optional search endpoint and biometric confirmation for destructive actions.".into()),
        vec![searx_row.into_any_element(), hello_row.into_any_element()],
        &t,
    );

    div()
        .w_full()
        .flex()
        .flex_col()
        .when(!can_open_ask, |this| {
            this.child(div().w_full().pb(px(14.0)).child(notice_banner(
                "The AI Chat window is not in the native app yet. Providers and keys saved here carry over when it arrives.",
                false,
                &t,
            )))
        })
        .child(provider_section)
        .child(safety_section)
}
