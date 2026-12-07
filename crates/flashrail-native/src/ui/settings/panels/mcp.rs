//! MCP Servers panel (3 `RowAnchor`s).
//!
//! Declares Model Context Protocol servers, probes live tools on demand via
//! `brain.mcp_tools(...)`, maps discovered tools to Flashrail ObjectKinds for
//! the action panel, and documents lazy cold-start behavior.

use flashrail_core::preferences::{McpAction, McpServer};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, Context, Div, FontWeight, IntoElement, ParentElement, SharedString, Styled,
};

use crate::ui::guard::polled;
use crate::ui::settings::controls::{
    notice_banner, section, select_trigger, text_field, SelectOption, CONTROL_RADIUS, ROW_PAD_X,
};
use crate::ui::settings::search::RowAnchor;
use crate::ui::settings::SettingsView;

/// Select key for choosing which MCP server an action mapping attaches to.
pub const SELECT_MCP_SERVER: &str = "mcp.action_server";

/// Renders the MCP Servers panel with all 3 `RowAnchor`s painted cleanly.
pub fn render(
    view: &SettingsView,
    narrow: bool,
    compact: bool,
    cx: &mut Context<SettingsView>,
) -> Div {
    let t = view.tokens;
    let servers = &view.prefs.mcp.servers;

    // ------------------------------------------------------------- Servers list
    let servers_header = view.row_anchor(
        RowAnchor::McpServers,
        "Servers",
        Some("Declarative MCP servers. Nothing runs in the background until you press Check or invoke one of its actions.".into()),
        div()
            .text_size(px(12.0))
            .text_color(t.text_muted)
            .child(format!("{} server(s)", servers.len()))
            .into_any_element(),
        narrow,
        false,
    );

    let mut server_list = div()
        .w_full()
        .px(px(ROW_PAD_X))
        .pb(px(12.0))
        .flex()
        .flex_col()
        .gap(px(8.0));

    if servers.is_empty() {
        server_list = server_list.child(
            div()
                .text_size(px(12.0))
                .text_color(t.text_muted)
                .child("No MCP servers configured yet."),
        );
    } else {
        for (idx, srv) in servers.iter().enumerate() {
            let name_check = srv.name.clone();
            let cmd_check = srv.command.clone();
            let args_check = srv.args.clone();
            let e_check = cx.entity().downgrade();
            let e_rm = cx.entity().downgrade();
            let probed = view.panels.mcp_probed.get(&srv.name).cloned();
            let probing = view.panels.mcp_probing.as_deref() == Some(srv.name.as_str());

            let cmdline = if srv.args.is_empty() {
                srv.command.clone()
            } else {
                format!("{} {}", srv.command, srv.args.join(" "))
            };

            let mut card = div()
                .w_full()
                .px(px(12.0))
                .py(px(10.0))
                .rounded(px(CONTROL_RADIUS))
                .bg(t.control_bg)
                .border_1()
                .border_color(t.control_border)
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
                                        .child(srv.name.clone()),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(t.text_muted)
                                        .child(cmdline),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(view.panel_button(
                                    SharedString::from(format!("mcp-check-{idx}")),
                                    if probing { "Checking..." } else { "Check" },
                                    move |_, cx| {
                                        let name = name_check.clone();
                                        let cmd = cmd_check.clone();
                                        let args = args_check.clone();
                                        if let Some(v) = e_check.upgrade() {
                                            v.update(cx, |view, cx| {
                                                view.panels.mcp_probing = Some(name.clone());
                                                view.panels.mcp_error = None;
                                                cx.notify();
                                                let brain = view.brain.clone();
                                                cx.spawn(async move |weak, cx| {
                                                    polled("settings mcp check tools", async move {
                                                        let res = brain
                                                            .mcp_tools(name.clone(), cmd, args)
                                                            .await;
                                                        let _ = weak.update(cx, |view, cx| {
                                                            if view.panels.mcp_probing.as_deref()
                                                                == Some(name.as_str())
                                                            {
                                                                view.panels.mcp_probing = None;
                                                            }
                                                            match res {
                                                                Ok(tools) => {
                                                                    view.panels
                                                                        .mcp_probed
                                                                        .insert(name, tools);
                                                                }
                                                                Err(err) => {
                                                                    view.panels.mcp_error =
                                                                        Some(err.into());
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
                                ))
                                .child(view.panel_button(
                                    SharedString::from(format!("mcp-remove-{idx}")),
                                    "Remove",
                                    move |_, cx| {
                                        if let Some(v) = e_rm.upgrade() {
                                            v.update(cx, |view, cx| {
                                                view.update_prefs(
                                                    |p| {
                                                        if idx < p.mcp.servers.len() {
                                                            p.mcp.servers.remove(idx);
                                                        }
                                                    },
                                                    cx,
                                                );
                                            });
                                        }
                                    },
                                )),
                        ),
                );

            if let Some(tools) = probed {
                let summary = if tools.is_empty() {
                    "Connected, but the server advertised zero tools.".to_string()
                } else {
                    let names: Vec<&str> = tools.iter().take(6).map(|t| t.name.as_str()).collect();
                    if tools.len() > 6 {
                        format!(
                            "Tools ({}): {}, +{} more",
                            tools.len(),
                            names.join(", "),
                            tools.len() - 6
                        )
                    } else {
                        format!("Tools ({}): {}", tools.len(), names.join(", "))
                    }
                };
                card = card.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.text_secondary)
                        .child(summary),
                );
            }

            server_list = server_list.child(card);
        }
    }

    // Add server form
    let e_add_srv = cx.entity().downgrade();
    let add_server_form = div()
        .w_full()
        .px(px(ROW_PAD_X))
        .pb(px(14.0))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_secondary)
                .child("Add a server"),
        )
        .child(
            div()
                .w_full()
                .flex()
                .when(narrow || compact, |d| d.flex_col())
                .gap(px(8.0))
                .child(div().flex_1().min_w_0().w_full().child(text_field(
                    "mcp-add-name",
                    &view.panels.mcp_name_input,
                    true,
                    false,
                    None,
                    None,
                    &t,
                    None,
                )))
                .child(div().flex_1().min_w_0().w_full().child(text_field(
                    "mcp-add-cmd",
                    &view.panels.mcp_cmd_input,
                    true,
                    false,
                    None,
                    None,
                    &t,
                    None,
                )))
                .child(div().flex_1().min_w_0().w_full().child(text_field(
                    "mcp-add-args",
                    &view.panels.mcp_args_input,
                    true,
                    false,
                    None,
                    None,
                    &t,
                    None,
                )))
                .child(
                    view.panel_button("mcp-add-submit", "Add server", move |window, cx| {
                        if let Some(v) = e_add_srv.upgrade() {
                            v.update(cx, |view, cx| {
                                let name = view
                                    .panels
                                    .mcp_name_input
                                    .read(cx)
                                    .value()
                                    .trim()
                                    .to_string();
                                let command = view
                                    .panels
                                    .mcp_cmd_input
                                    .read(cx)
                                    .value()
                                    .trim()
                                    .to_string();
                                let args: Vec<String> = view
                                    .panels
                                    .mcp_args_input
                                    .read(cx)
                                    .value()
                                    .split_whitespace()
                                    .map(str::to_string)
                                    .collect();
                                if name.is_empty() || command.is_empty() {
                                    view.panels.mcp_error =
                                        Some("Enter both a server name and a command.".into());
                                    cx.notify();
                                    return;
                                }
                                if view
                                    .prefs
                                    .mcp
                                    .servers
                                    .iter()
                                    .any(|s| s.name.eq_ignore_ascii_case(&name))
                                {
                                    view.panels.mcp_error = Some(
                                        format!("A server named \"{name}\" already exists.").into(),
                                    );
                                    cx.notify();
                                    return;
                                }
                                view.panels.mcp_error = None;
                                view.panels
                                    .mcp_name_input
                                    .update(cx, |f, cx| f.set_value("", window, cx));
                                view.panels
                                    .mcp_cmd_input
                                    .update(cx, |f, cx| f.set_value("", window, cx));
                                view.panels
                                    .mcp_args_input
                                    .update(cx, |f, cx| f.set_value("", window, cx));
                                if view.panels.mcp_action_server.is_empty() {
                                    view.panels.mcp_action_server = name.clone();
                                }
                                view.update_prefs(
                                    |p| {
                                        p.mcp.servers.push(McpServer {
                                            name,
                                            command,
                                            args,
                                            actions: Vec::new(),
                                        });
                                    },
                                    cx,
                                );
                            });
                        }
                    }),
                ),
        )
        .when_some(view.panels.mcp_error.clone(), |d, err| {
            d.child(notice_banner(err, true, &t))
        });

    let servers_section = section(
        "MCP servers",
        Some("Connect local Model Context Protocol tools into FlashRail actions.".into()),
        vec![
            servers_header.into_any_element(),
            server_list.into_any_element(),
            add_server_form.into_any_element(),
        ],
        &t,
    );

    // --------------------------------------------------- Actions from a server
    let target_server = if !view.panels.mcp_action_server.is_empty()
        && servers
            .iter()
            .any(|s| s.name == view.panels.mcp_action_server)
    {
        view.panels.mcp_action_server.clone()
    } else {
        servers.first().map(|s| s.name.clone()).unwrap_or_default()
    };

    let srv_open = view
        .open_select()
        .is_some_and(|o| o.key.as_ref() == SELECT_MCP_SERVER);
    let e_srv_pick = cx.entity().downgrade();
    let actions_header = view.row_anchor(
        RowAnchor::McpActions,
        "Actions from a server",
        Some("Expose specific MCP tools in the action panel for chosen FlashRail object kinds (e.g. file, text, url).".into()),
        select_trigger(
            "mcp-action-server-select",
            SharedString::from(SELECT_MCP_SERVER),
            if target_server.is_empty() {
                "No server"
            } else {
                target_server.as_str()
            },
            srv_open,
            servers.is_empty(),
            &view.trigger_bounds,
            &t,
            move |_, cx| {
                if let Some(v) = e_srv_pick.upgrade() {
                    v.update(cx, |view, cx| {
                        let opts: Vec<SelectOption> = view
                            .prefs
                            .mcp
                            .servers
                            .iter()
                            .map(|s| SelectOption {
                                value: s.name.clone().into(),
                                label: s.name.clone().into(),
                            })
                            .collect();
                        let cur = view.panels.mcp_action_server.clone();
                        view.toggle_select(
                            SharedString::from(SELECT_MCP_SERVER),
                            opts,
                            SharedString::from(cur),
                            cx,
                        );
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        servers.is_empty(),
    );

    let mut action_rows = div()
        .w_full()
        .px(px(ROW_PAD_X))
        .pb(px(14.0))
        .flex()
        .flex_col()
        .gap(px(8.0));

    if let Some((s_idx, srv)) = servers
        .iter()
        .enumerate()
        .find(|(_, s)| s.name == target_server)
    {
        for (a_idx, act) in srv.actions.iter().enumerate() {
            let e_rm_act = cx.entity().downgrade();
            let title = if act.title.trim().is_empty() {
                act.tool.clone()
            } else {
                format!("{} ({})", act.title, act.tool)
            };
            let meta = format!(
                "Acts on: {} | Arg: {}",
                if act.acts_on.is_empty() {
                    "any".to_string()
                } else {
                    act.acts_on.join(", ")
                },
                if act.argument.is_empty() {
                    "(none)"
                } else {
                    act.argument.as_str()
                }
            );
            action_rows = action_rows.child(
                div()
                    .w_full()
                    .px(px(10.0))
                    .py(px(8.0))
                    .rounded(px(CONTROL_RADIUS))
                    .bg(t.control_bg)
                    .border_1()
                    .border_color(t.control_border)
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
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.text_primary)
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.text_muted)
                                    .child(meta),
                            ),
                    )
                    .child(view.panel_button(
                        SharedString::from(format!("mcp-act-rm-{s_idx}-{a_idx}")),
                        "Remove",
                        move |_, cx| {
                            if let Some(v) = e_rm_act.upgrade() {
                                v.update(cx, |view, cx| {
                                    view.update_prefs(
                                        |p| {
                                            if let Some(server) = p.mcp.servers.get_mut(s_idx) {
                                                if a_idx < server.actions.len() {
                                                    server.actions.remove(a_idx);
                                                }
                                            }
                                        },
                                        cx,
                                    );
                                });
                            }
                        },
                    )),
            );
        }

        let e_add_act = cx.entity().downgrade();
        action_rows = action_rows.child(
            div()
                .w_full()
                .flex()
                .when(narrow || compact, |d| d.flex_col())
                .gap(px(8.0))
                .child(div().flex_1().min_w_0().w_full().child(text_field(
                    "mcp-act-tool",
                    &view.panels.mcp_act_tool_input,
                    true,
                    false,
                    None,
                    None,
                    &t,
                    None,
                )))
                .child(div().flex_1().min_w_0().w_full().child(text_field(
                    "mcp-act-title",
                    &view.panels.mcp_act_title_input,
                    true,
                    false,
                    None,
                    None,
                    &t,
                    None,
                )))
                .child(div().flex_1().min_w_0().w_full().child(text_field(
                    "mcp-act-kinds",
                    &view.panels.mcp_act_kinds_input,
                    true,
                    false,
                    None,
                    None,
                    &t,
                    None,
                )))
                .child(div().flex_1().min_w_0().w_full().child(text_field(
                    "mcp-act-arg",
                    &view.panels.mcp_act_arg_input,
                    true,
                    false,
                    None,
                    None,
                    &t,
                    None,
                )))
                .child(
                    view.panel_button("mcp-act-add", "Add action", move |window, cx| {
                        if let Some(v) = e_add_act.upgrade() {
                            v.update(cx, |view, cx| {
                                let tool = view
                                    .panels
                                    .mcp_act_tool_input
                                    .read(cx)
                                    .value()
                                    .trim()
                                    .to_string();
                                let title = view
                                    .panels
                                    .mcp_act_title_input
                                    .read(cx)
                                    .value()
                                    .trim()
                                    .to_string();
                                let acts_on: Vec<String> = view
                                    .panels
                                    .mcp_act_kinds_input
                                    .read(cx)
                                    .value()
                                    .split(',')
                                    .map(|s| s.trim().to_string())
                                    .filter(|s| !s.is_empty())
                                    .collect();
                                let argument = view
                                    .panels
                                    .mcp_act_arg_input
                                    .read(cx)
                                    .value()
                                    .trim()
                                    .to_string();
                                if tool.is_empty() {
                                    view.panels.mcp_error =
                                        Some("Enter the MCP tool name to map.".into());
                                    cx.notify();
                                    return;
                                }
                                view.panels.mcp_error = None;
                                view.panels
                                    .mcp_act_tool_input
                                    .update(cx, |f, cx| f.set_value("", window, cx));
                                view.panels
                                    .mcp_act_title_input
                                    .update(cx, |f, cx| f.set_value("", window, cx));
                                view.panels
                                    .mcp_act_kinds_input
                                    .update(cx, |f, cx| f.set_value("", window, cx));
                                view.panels
                                    .mcp_act_arg_input
                                    .update(cx, |f, cx| f.set_value("", window, cx));
                                view.update_prefs(
                                    |p| {
                                        if let Some(server) = p.mcp.servers.get_mut(s_idx) {
                                            server.actions.push(McpAction {
                                                tool,
                                                title,
                                                acts_on,
                                                argument,
                                            });
                                        }
                                    },
                                    cx,
                                );
                            });
                        }
                    }),
                ),
        );
    }

    let slow_row = view.row_anchor(
        RowAnchor::McpSlowStart,
        "Starting one takes a moment",
        Some("MCP server processes are spawned only when you run one of their actions or press Check, keeping idle memory and CPU at zero.".into()),
        div()
            .text_size(px(12.0))
            .text_color(t.text_muted)
            .child("On demand")
            .into_any_element(),
        narrow,
        false,
    );

    let actions_section = section(
        "Action panel mapping",
        Some("Map MCP server tools to FlashRail object kinds so they appear in the action panel without polling servers.".into()),
        vec![
            actions_header.into_any_element(),
            action_rows.into_any_element(),
            slow_row.into_any_element(),
        ],
        &t,
    );

    div()
        .w_full()
        .flex()
        .flex_col()
        .child(servers_section)
        .child(actions_section)
}
