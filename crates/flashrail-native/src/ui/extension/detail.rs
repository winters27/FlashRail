//! Shared native GPUI renderer for Raycast `<Detail>` and `<List.Item.Detail>`.

use flashrail_core::exthost::view::{metadata_of, prop_str, ElementNode, MetaRow};
use gpui_kit::{
    div, hsla, prelude::*, px, AnyElement, ClickEvent, ClipboardItem, Context, FontWeight,
    ScrollHandle, SharedString,
};
use serde_json::json;

use crate::ui::ask::markdown::{
    parse_blocks, render_heading_interactive, render_inline_interactive,
    render_inline_muted_interactive, render_table_interactive, LinkOpener, MdBlock,
};
use crate::ui::extension::icon::{ext_color_hsla, render_ext_icon_resolved, tag_pill_palette};
use crate::ui::guard::guard;
use crate::ui::launcher::{LauncherView, RowColours};
use crate::ui::settings::tokens::SettingsTokens;

impl LauncherView {
    pub(crate) fn render_extension_detail_view(
        &mut self,
        node: &ElementNode,
        beside: bool,
        viewport: f32,
        scroll: &ScrollHandle,
        meta_scroll: &ScrollHandle,
        colours: &RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (markdown, meta_rows, is_loading) = {
            let tree = match &self.mode {
                crate::ui::launcher::LauncherMode::Extension(ext) => &ext.tree,
                _ => return div().into_any_element(),
            };
            let md = prop_str(node, "markdown");
            let md = if md.is_empty() { tree.text(node) } else { md };
            let meta = tree
                .slot(node, "metadata")
                .map(|m| metadata_of(tree, m, colours.light))
                .unwrap_or_default();
            let is_loading = flashrail_core::exthost::view::prop_bool(node, "isLoading");
            (md, meta, is_loading)
        };

        let tokens = SettingsTokens::of(&self.look, false);
        let mono_font = SharedString::from("Consolas");
        let scope = if beside { "side" } else { "full" };
        let weak_view = cx.entity().downgrade();
        let on_link: LinkOpener = std::rc::Rc::new(move |url, _window, app| {
            let _ = weak_view.update(app, |view, cx| {
                view.open_markdown_link(url, cx);
            });
        });
        let blocks = parse_blocks(&markdown);
        let md_els: Vec<AnyElement> = blocks
            .into_iter()
            .enumerate()
            .map(|(blk_idx, block)| {
                render_md_block(scope, blk_idx, block, &tokens, &mono_font, Some(on_link.clone()), cx)
            })
            .collect();

        if beside {
            let meta_el = (!meta_rows.is_empty()).then(|| {
                let rows = self.render_meta_rows(&meta_rows, colours, cx);
                div()
                    .w_full()
                    .flex_none()
                    .mt(px(14.0))
                    .pt(px(12.0))
                    .border_t_1()
                    .border_color(colours.hairline)
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .children(rows)
            });

            return div()
                .id("ext-item-detail-scroll")
                .flex_1()
                .min_w_0()
                .h(px(viewport))
                .overflow_y_scroll()
                .track_scroll(scroll)
                .child(
                    div()
                        .w_full()
                        .px(px(16.0))
                        .py(px(14.0))
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .when(md_els.is_empty() && meta_rows.is_empty(), |d| {
                            d.min_h(px((viewport - 28.0).max(80.0)))
                                .items_center()
                                .justify_center()
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .text_color(colours.meta)
                                        .child(if is_loading {
                                            "Loading details..."
                                        } else {
                                            "No details for this item."
                                        }),
                                )
                        })
                        .children(md_els)
                        .children(meta_el),
                )
                .into_any_element();
        }

        let has_meta = !meta_rows.is_empty();
        let meta_sidebar = has_meta.then(|| {
            let rows = self.render_meta_rows(&meta_rows, colours, cx);
            div()
                .id("ext-detail-meta-scroll")
                .flex_none()
                .w(px(264.0))
                .h(px(viewport))
                .overflow_y_scroll()
                .track_scroll(meta_scroll)
                .border_l_1()
                .border_color(colours.hairline)
                .bg(if colours.light {
                    hsla(0.0, 0.0, 0.0, 0.02)
                } else {
                    hsla(0.0, 0.0, 1.0, 0.02)
                })
                .child(
                    div()
                        .w_full()
                        .px(px(16.0))
                        .py(px(14.0))
                        .flex()
                        .flex_col()
                        .gap(px(10.0))
                        .children(rows),
                )
        });

        div()
            .w_full()
            .h(px(viewport))
            .flex()
            .flex_row()
            .child(
                div()
                    .id("ext-detail-md-scroll")
                    .flex_1()
                    .min_w_0()
                    .h(px(viewport))
                    .overflow_y_scroll()
                    .track_scroll(scroll)
                    .child(
                        div()
                            .w_full()
                            .px(px(20.0))
                            .py(px(16.0))
                            .flex()
                            .flex_col()
                            .gap(px(8.0))
                            .when(md_els.is_empty() && is_loading, |d| {
                                d.min_h(px((viewport - 32.0).max(80.0)))
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .text_color(colours.meta)
                                            .child("Loading..."),
                                    )
                            })
                            .children(md_els),
                    ),
            )
            .children(meta_sidebar)
            .into_any_element()
    }

    fn render_meta_rows(
        &mut self,
        rows: &[MetaRow],
        colours: &RowColours,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut out = Vec::with_capacity(rows.len());
        for (idx, row) in rows.iter().enumerate() {
            match row {
                MetaRow::Separator => {
                    out.push(
                        div()
                            .w_full()
                            .h(px(1.0))
                            .my(px(2.0))
                            .bg(colours.hairline)
                            .into_any_element(),
                    );
                }
                MetaRow::Label {
                    title,
                    text,
                    icon,
                    tint,
                } => {
                    let icon_el = icon.as_ref().map(|ic| {
                        let asset = self.resolve_ext_icon_asset_state(ic, cx);
                        render_ext_icon_resolved(ic, 14.0, title, asset, &mut self.icons, colours)
                    });
                    let value_color = tint
                        .as_ref()
                        .map(|c| ext_color_hsla(c, colours))
                        .unwrap_or(colours.text);
                    out.push(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(11.5))
                                    .text_color(colours.meta)
                                    .child(title.clone()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .justify_end()
                                    .gap(px(5.0))
                                    .children(icon_el)
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(value_color)
                                            .truncate()
                                            .child(text.clone()),
                                    ),
                            )
                            .into_any_element(),
                    );
                }
                MetaRow::Link { title, text, url } => {
                    let target_url = url.clone();
                    let link_color: gpui_kit::Hsla = if colours.light {
                        gpui_kit::rgb(0x1E40AF).into()
                    } else {
                        gpui_kit::rgb(0x60A5FA).into()
                    };
                    out.push(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(11.5))
                                    .text_color(colours.meta)
                                    .child(title.clone()),
                            )
                            .child(
                                div()
                                    .id(("ext-meta-link", idx))
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .justify_end()
                                    .gap(px(4.0))
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                                        guard("open extension metadata link", || {
                                            let u = target_url.clone();
                                            view.extension_run_builtin(
                                                "Action.OpenInBrowser".to_string(),
                                                json!({ "url": u }),
                                                cx,
                                            );
                                        })
                                    }))
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(link_color)
                                            .truncate()
                                            .child(text.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_size(px(10.5))
                                            .text_color(link_color)
                                            .child("↗"),
                                    ),
                            )
                            .into_any_element(),
                    );
                }
                MetaRow::Tags { title, tags } => {
                    let mut pill_els = Vec::with_capacity(tags.len());
                    for tag in tags {
                        let (bg, border, fg) = tag_pill_palette(tag.tint.as_ref(), colours);
                        let icon_el = tag.icon.as_ref().map(|ic| {
                            let asset = self.resolve_ext_icon_asset_state(ic, cx);
                            render_ext_icon_resolved(
                                ic,
                                12.0,
                                &tag.text,
                                asset,
                                &mut self.icons,
                                colours,
                            )
                        });
                        pill_els.push(
                            div()
                                .h(px(22.0))
                                .px(px(7.0))
                                .rounded(px(5.0))
                                .bg(bg)
                                .border_1()
                                .border_color(border)
                                .flex()
                                .items_center()
                                .gap(px(4.0))
                                .children(icon_el)
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(fg)
                                        .child(tag.text.clone()),
                                )
                                .into_any_element(),
                        );
                    }
                    out.push(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap(px(5.0))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(colours.meta)
                                    .child(title.clone()),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(5.0))
                                    .children(pill_els),
                            )
                            .into_any_element(),
                    );
                }
            }
        }
        out
    }
}

fn render_md_block(
    scope: &'static str,
    idx: usize,
    block: MdBlock,
    tokens: &SettingsTokens,
    mono_font: &SharedString,
    on_link: Option<LinkOpener>,
    cx: &mut Context<LauncherView>,
) -> AnyElement {
    match block {
        MdBlock::Heading { level, text } => {
            let (size, pt) = match level {
                1 => (17.5, 6.0),
                2 => (15.0, 5.0),
                3 => (13.5, 4.0),
                _ => (12.5, 3.0),
            };
            div()
                .w_full()
                .flex_none()
                .pt(px(pt))
                .child(render_heading_interactive(
                    SharedString::from(format!("ext-md-{scope}-{idx}-h")),
                    &text,
                    size,
                    tokens,
                    mono_font,
                    on_link,
                ))
                .into_any_element()
        }
        MdBlock::Paragraph(text) => render_inline_interactive(
            SharedString::from(format!("ext-md-{scope}-{idx}-p")),
            &text,
            tokens,
            mono_font,
            on_link,
        ),
        MdBlock::BulletList(items) => div()
            .w_full()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .children(items.into_iter().enumerate().map(|(item_idx, item)| {
                div()
                    .w_full()
                    .flex_none()
                    .flex()
                    .items_start()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_none()
                            .h(px(21.5))
                            .flex()
                            .items_center()
                            .child(
                                div()
                                    .size(px(4.0))
                                    .rounded(px(2.0))
                                    .bg(tokens.text_muted),
                            ),
                    )
                    .child(
                        div().flex_1().min_w_0().child(render_inline_interactive(
                            SharedString::from(format!("ext-md-{scope}-{idx}-ul-{item_idx}")),
                            &item,
                            tokens,
                            mono_font,
                            on_link.clone(),
                        )),
                    )
            }))
            .into_any_element(),
        MdBlock::OrderedList(items) => div()
            .w_full()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .children(items.into_iter().enumerate().map(|(item_idx, (num, item))| {
                div()
                    .w_full()
                    .flex_none()
                    .flex()
                    .items_start()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_none()
                            .h(px(21.5))
                            .flex()
                            .items_center()
                            .text_size(px(12.5))
                            .text_color(tokens.text_muted)
                            .child(format!("{num}.")),
                    )
                    .child(
                        div().flex_1().min_w_0().child(render_inline_interactive(
                            SharedString::from(format!("ext-md-{scope}-{idx}-ol-{item_idx}")),
                            &item,
                            tokens,
                            mono_font,
                            on_link.clone(),
                        )),
                    )
            }))
            .into_any_element(),
        MdBlock::Quote(text) => div()
            .w_full()
            .flex_none()
            .pl(px(12.0))
            .py(px(3.0))
            .border_l_2()
            .border_color(if tokens.light {
                tokens.accent.opacity(0.55)
            } else {
                tokens.text_muted.opacity(0.60)
            })
            .child(render_inline_muted_interactive(
                SharedString::from(format!("ext-md-{scope}-{idx}-q")),
                &text,
                tokens,
                mono_font,
                on_link,
            ))
            .into_any_element(),
        MdBlock::Rule => div()
            .w_full()
            .flex_none()
            .my(px(4.0))
            .h(px(1.0))
            .bg(tokens.row_hairline)
            .into_any_element(),
        MdBlock::Table { headers, rows } => render_table_interactive(
            &format!("ext-md-{scope}-{idx}-tbl"),
            &headers,
            &rows,
            tokens,
            on_link,
        ),
        MdBlock::CodeBlock { lang, code } => {
            let copy_code = code.clone();
            div()
                .w_full()
                .flex_none()
                .my(px(3.0))
                .rounded(px(8.0))
                .bg(tokens.control_bg)
                .border_1()
                .border_color(tokens.row_hairline)
                .overflow_hidden()
                .flex()
                .flex_col()
                .child(
                    div()
                        .w_full()
                        .h(px(28.0))
                        .px(px(10.0))
                        .border_b_1()
                        .border_color(tokens.row_hairline)
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(tokens.text_muted)
                                .child(if lang.is_empty() {
                                    "code".to_string()
                                } else {
                                    lang
                                }),
                        )
                        .child(
                            div()
                                .id(("ext-md-copy", idx))
                                .px(px(7.0))
                                .py(px(2.0))
                                .rounded(px(5.0))
                                .bg(tokens.window_bg)
                                .border_1()
                                .border_color(tokens.control_border)
                                .cursor_pointer()
                                .text_size(px(10.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(tokens.text_secondary)
                                .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                                    guard("copy extension markdown code", || {
                                        let text = copy_code.clone();
                                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                                        view.extension_set_notice("Copied code block", cx);
                                    })
                                }))
                                .child("Copy"),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .p(px(10.0))
                        .font_family(mono_font.clone())
                        .text_size(px(12.0))
                        .line_height(px(18.0))
                        .text_color(tokens.text_primary)
                        .child(code),
                )
                .into_any_element()
        }
    }
}
