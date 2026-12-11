//! Native GPUI renderer for Raycast `<List>` (rows, sections, colored
//! accessories, split `<List.Item.Detail>`, `List.EmptyView`, and pagination).

use flashrail_core::exthost::view::{
    accessories_of, detail_of, empty_view_of, icon_of, prop_str, shows_detail, Accessory,
    EmptyView, FlatRow, NodeId,
};
use gpui_kit::{
    div, hsla, prelude::*, px, AnyElement, ClickEvent, Context, FontWeight, Hsla, ScrollEvent,
    ScrollHandle,
};

use crate::ui::extension::icon::{ext_color_hsla, render_ext_icon_resolved, tag_pill_palette};
use crate::ui::guard::guard;
use crate::ui::launcher::{LauncherMode, LauncherView, RowColours};

pub(crate) const LIST_ROW_HEIGHT: f32 = 42.0;
pub(crate) const LIST_SECTION_HEIGHT: f32 = 28.0;
pub(crate) const LIST_PAD_X: f32 = 8.0;
pub(crate) const LIST_PAD_Y: f32 = 6.0;
const DETAIL_LIST_WIDTH: f32 = 296.0;

struct ListRowSpec {
    item_id: NodeId,
    index: usize,
    is_selected: bool,
    is_hovered: bool,
    compact: bool,
}

pub(crate) fn list_row_tops(rows: &[FlatRow]) -> (Vec<(f32, f32)>, f32) {
    let mut spans = Vec::with_capacity(rows.len());
    let mut y = LIST_PAD_Y;
    for row in rows {
        let h = match row {
            FlatRow::Section(_) => LIST_SECTION_HEIGHT,
            FlatRow::Item { .. } => LIST_ROW_HEIGHT,
        };
        spans.push((y, h));
        y += h;
    }
    (spans, y + LIST_PAD_Y)
}

pub(crate) fn clamp_scroll(scroll_top: f32, total_height: f32, viewport: f32) -> f32 {
    let max_scroll = (total_height - viewport).max(0.0);
    scroll_top.clamp(0.0, max_scroll)
}

pub(crate) fn ensure_list_item_visible(
    rows: &[FlatRow],
    selected_index: usize,
    scroll_top: f32,
    viewport: f32,
) -> f32 {
    if viewport <= 0.0 {
        return 0.0;
    }
    let (spans, total) = list_row_tops(rows);
    let Some(pos) = rows
        .iter()
        .position(|r| matches!(r, FlatRow::Item { index, .. } if *index == selected_index))
    else {
        return clamp_scroll(scroll_top, total, viewport);
    };
    let (mut top, h) = spans[pos];
    if pos > 0 && matches!(rows[pos - 1], FlatRow::Section(_)) {
        top = spans[pos - 1].0;
    }
    let bottom = spans[pos].0 + h + LIST_PAD_Y;
    let next = if top < scroll_top {
        (top - LIST_PAD_Y).max(0.0)
    } else if bottom > scroll_top + viewport {
        bottom - viewport
    } else {
        scroll_top
    };
    clamp_scroll(next, total, viewport)
}

impl LauncherView {
    pub(crate) fn render_extension_list(
        &mut self,
        root_id: NodeId,
        rows: &[FlatRow],
        loading: bool,
        has_more: bool,
        viewport: f32,
        colours: &RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (selected, hovered_item, scroll_top, is_detail, empty_view, detail_node, detail_scroll, meta_scroll) = {
            let LauncherMode::Extension(ext) = &mut self.mode else {
                return div().into_any_element();
            };
            ext.viewport = viewport;
            let root = match ext.tree.element(root_id) {
                Some(n) => n,
                None => return div().into_any_element(),
            };
            let is_detail = shows_detail(root);
            let empty_view = if rows.is_empty() {
                empty_view_of(&ext.tree, root, colours.light)
            } else {
                None
            };
            let detail_node = if is_detail {
                rows.iter()
                    .find_map(|r| match r {
                        FlatRow::Item { id, index } if *index == ext.selected => {
                            ext.tree.element(*id).and_then(|item| detail_of(&ext.tree, item)).cloned()
                        }
                        _ => None,
                    })
            } else {
                None
            };
            (
                ext.selected,
                ext.hovered_item,
                ext.scroll_top,
                is_detail,
                empty_view,
                detail_node,
                ext.detail_scroll.clone(),
                ext.meta_scroll.clone(),
            )
        };

        if rows.is_empty() {
            return self.render_extension_empty_view(empty_view, loading, viewport, colours, cx);
        }

        let (spans, total_height) = list_row_tops(rows);
        let extra_loading_h = if loading && has_more { 32.0 } else { 0.0 };
        let content_height = total_height + extra_loading_h;
        let scroll_top = clamp_scroll(scroll_top, content_height, viewport);
        if let LauncherMode::Extension(ext) = &mut self.mode {
            ext.scroll_top = scroll_top;
        }

        let visible_top = (scroll_top - LIST_ROW_HEIGHT * 2.0).max(0.0);
        let visible_bottom = scroll_top + viewport + LIST_ROW_HEIGHT * 2.0;

        let first_idx = spans
            .iter()
            .position(|(y, h)| *y + *h >= visible_top)
            .unwrap_or(rows.len());
        let last_idx = spans
            .iter()
            .rposition(|(y, _)| *y <= visible_bottom)
            .map(|i| i + 1)
            .unwrap_or(first_idx);

        let top_spacer = if first_idx < spans.len() {
            (spans[first_idx].0 - LIST_PAD_Y).max(0.0)
        } else {
            0.0
        };
        let bottom_spacer = if last_idx > 0 && last_idx <= spans.len() {
            let last_end = spans[last_idx - 1].0 + spans[last_idx - 1].1;
            (total_height - LIST_PAD_Y - last_end).max(0.0)
        } else {
            0.0
        };

        let mut visible_els: Vec<AnyElement> = Vec::with_capacity(last_idx.saturating_sub(first_idx));
        for row_pos in first_idx..last_idx.min(rows.len()) {
            match rows[row_pos] {
                FlatRow::Section(sec_id) => {
                    let (title, subtitle, count) = self.section_heading_info(sec_id, rows, row_pos);
                    visible_els.push(render_section_header(title, subtitle, count, 10.0, colours));
                }
                FlatRow::Item { id, index } => {
                    visible_els.push(self.render_list_item_row(
                        ListRowSpec {
                            item_id: id,
                            index,
                            is_selected: index == selected,
                            is_hovered: hovered_item == Some(index),
                            compact: is_detail,
                        },
                        colours,
                        cx,
                    ));
                }
            }
        }

        let loading_more = (loading && has_more).then(|| {
            div()
                .w_full()
                .h(px(32.0))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(11.5))
                .text_color(colours.meta)
                .child("Loading more items...")
        });

        let scrollbar = render_virtual_scrollbar(scroll_top, content_height, viewport, colours);

        let list_pane = div()
            .id("ext-list-viewport")
            .h(px(viewport))
            .when(is_detail, |d| {
                d.flex_none()
                    .w(px(DETAIL_LIST_WIDTH))
                    .border_r_1()
                    .border_color(colours.hairline)
            })
            .when(!is_detail, |d| d.w_full())
            .overflow_hidden()
            .relative()
            .on_scroll(cx.listener(move |view, event: &ScrollEvent, _, cx| {
                guard("scroll extension list", || {
                    view.extension_list_wheel(event, content_height, cx);
                })
            }))
            .child(
                div()
                    .w_full()
                    .relative()
                    .top(px(-scroll_top))
                    .px(px(LIST_PAD_X))
                    .py(px(LIST_PAD_Y))
                    .flex()
                    .flex_col()
                    .when(top_spacer > 0.0, |d| d.child(div().h(px(top_spacer))))
                    .children(visible_els)
                    .when(bottom_spacer > 0.0, |d| d.child(div().h(px(bottom_spacer))))
                    .children(loading_more),
            )
            .children(scrollbar);

        if !is_detail {
            return list_pane.into_any_element();
        }

        let detail_pane = match detail_node {
            Some(node) => self.render_extension_detail_view(
                &node,
                true,
                viewport,
                &detail_scroll,
                &meta_scroll,
                colours,
                cx,
            ),
            None => render_empty_detail_pane(viewport, &detail_scroll, colours),
        };

        div()
            .w_full()
            .h(px(viewport))
            .flex()
            .flex_row()
            .child(list_pane)
            .child(detail_pane)
            .into_any_element()
    }

    fn section_heading_info(
        &self,
        sec_id: NodeId,
        rows: &[FlatRow],
        row_pos: usize,
    ) -> (String, String, usize) {
        let mut count = 0usize;
        for row in &rows[row_pos + 1..] {
            match row {
                FlatRow::Item { .. } => count += 1,
                FlatRow::Section(_) => break,
            }
        }
        let LauncherMode::Extension(ext) = &self.mode else {
            return (String::new(), String::new(), count);
        };
        let Some(node) = ext.tree.element(sec_id) else {
            return (String::new(), String::new(), count);
        };
        (prop_str(node, "title"), prop_str(node, "subtitle"), count)
    }

    fn render_list_item_row(
        &mut self,
        spec: ListRowSpec,
        colours: &RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ListRowSpec {
            item_id,
            index,
            is_selected,
            is_hovered,
            compact,
        } = spec;
        let (title, subtitle, icon, accessories) = {
            let LauncherMode::Extension(ext) = &self.mode else {
                return div().into_any_element();
            };
            let Some(node) = ext.tree.element(item_id) else {
                return div().into_any_element();
            };
            (
                prop_str(node, "title"),
                prop_str(node, "subtitle"),
                icon_of(node.props.get("icon"), colours.light),
                if compact {
                    Vec::new()
                } else {
                    accessories_of(node, colours.light)
                },
            )
        };

        let icon_el = icon.as_ref().map(|ic| {
            let asset = self.resolve_ext_icon_asset_state(ic, cx);
            render_ext_icon_resolved(ic, 20.0, &title, asset, &mut self.icons, colours)
        });

        let accessory_els: Vec<AnyElement> = accessories
            .iter()
            .map(|acc| self.render_accessory(acc, colours, cx))
            .collect();

        let (bg, border_color) = if is_selected {
            if let Some(s) = colours.spectral {
                (s.slab, s.slab_edge)
            } else {
                (colours.selected, colours.catch)
            }
        } else if is_hovered {
            (colours.hover, hsla(0.0, 0.0, 0.0, 0.0))
        } else {
            (hsla(0.0, 0.0, 0.0, 0.0), hsla(0.0, 0.0, 0.0, 0.0))
        };

        div()
            .id(("ext-list-item", index))
            .w_full()
            .h(px(LIST_ROW_HEIGHT))
            .px(px(10.0))
            .rounded(px(crate::ui::launcher::row_radius(colours)))
            .bg(bg)
            .border_1()
            .border_color(border_color)
            .cursor_pointer()
            .flex()
            .items_center()
            .gap(px(10.0))
            .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                guard("hover extension list item", || {
                    if let LauncherMode::Extension(ext) = &mut view.mode {
                        if *over {
                            ext.hovered_item = Some(index);
                        } else if ext.hovered_item == Some(index) {
                            ext.hovered_item = None;
                        }
                        cx.notify();
                    }
                })
            }))
            .on_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                guard("click extension list item", || {
                    view.extension_select_index(index, false, cx);
                    if event.click_count() >= 2 {
                        view.extension_run_primary_action(window, cx);
                    }
                })
            }))
            .children(icon_el)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_baseline()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_none()
                            .max_w(if subtitle.is_empty() || compact {
                                gpui_kit::relative(1.0)
                            } else {
                                gpui_kit::relative(0.62)
                            })
                            .text_size(px(13.0))
                            .font_weight(if is_selected {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(colours.text)
                            .truncate()
                            .child(title),
                    )
                    .when(!compact && !subtitle.is_empty(), |d| {
                        d.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(12.0))
                                .text_color(colours.meta)
                                .truncate()
                                .child(subtitle),
                        )
                    }),
            )
            .when(!accessory_els.is_empty(), |d| {
                d.child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .children(accessory_els),
                )
            })
            .into_any_element()
    }

    fn render_accessory(
        &mut self,
        acc: &Accessory,
        colours: &RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(tag) = &acc.tag {
            let (bg, border, fg) = tag_pill_palette(acc.tint.as_ref(), colours);
            let icon_el = acc.icon.as_ref().map(|ic| {
                let asset = self.resolve_ext_icon_asset_state(ic, cx);
                render_ext_icon_resolved(ic, 12.0, tag, asset, &mut self.icons, colours)
            });
            return div()
                .h(px(21.0))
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
                        .whitespace_nowrap()
                        .child(tag.clone()),
                )
                .into_any_element();
        }

        let icon_el = acc.icon.as_ref().map(|ic| {
            let fallback = acc.text.as_deref().unwrap_or("");
            let asset = self.resolve_ext_icon_asset_state(ic, cx);
            render_ext_icon_resolved(ic, 14.0, fallback, asset, &mut self.icons, colours)
        });
        let text_color = acc
            .tint
            .as_ref()
            .map(|c| ext_color_hsla(c, colours))
            .unwrap_or(colours.meta);

        div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .children(icon_el)
            .when_some(acc.text.clone(), |d, text| {
                d.child(
                    div()
                        .text_size(px(12.0))
                        .text_color(text_color)
                        .whitespace_nowrap()
                        .child(text),
                )
            })
            .into_any_element()
    }

    pub(crate) fn render_extension_empty_view(
        &mut self,
        empty: Option<EmptyView>,
        loading: bool,
        viewport: f32,
        colours: &RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (headline, hint, icon) = match empty {
            Some(ev) => (
                if ev.headline.is_empty() {
                    "No Results".to_string()
                } else {
                    ev.headline
                },
                ev.hint,
                ev.icon,
            ),
            None if loading => (
                "Loading...".to_string(),
                "Waiting for extension results.".to_string(),
                None,
            ),
            None => (
                "No Results".to_string(),
                "Try a different search or filter.".to_string(),
                None,
            ),
        };

        let icon_el = icon.as_ref().map(|ic| {
            let asset = self.resolve_ext_icon_asset_state(ic, cx);
            render_ext_icon_resolved(ic, 36.0, &headline, asset, &mut self.icons, colours)
        });

        div()
            .w_full()
            .h(px(viewport))
            .px(px(28.0))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.0))
            .children(icon_el.map(|el| div().mb(px(4.0)).child(el)))
            .child(
                div()
                    .text_size(px(14.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(colours.text)
                    .child(headline),
            )
            .when(!hint.is_empty(), |d| {
                d.child(
                    div()
                        .max_w(px(360.0))
                        .text_center()
                        .text_size(px(12.5))
                        .line_height(px(18.0))
                        .text_color(colours.meta)
                        .child(hint),
                )
            })
            .into_any_element()
    }

    fn extension_list_wheel(
        &mut self,
        event: &ScrollEvent,
        total_height: f32,
        cx: &mut Context<Self>,
    ) {
        let delta_y = f32::from(event.delta.pixel_delta(px(36.0)).y);
        let should_paginate = if let LauncherMode::Extension(ext) = &mut self.mode {
            let next = clamp_scroll(ext.scroll_top - delta_y, total_height, ext.viewport);
            if (next - ext.scroll_top).abs() > 0.25 {
                ext.scroll_top = next;
                cx.notify();
            }
            ext.scroll_top + ext.viewport + LIST_ROW_HEIGHT * 4.0 >= total_height
        } else {
            false
        };
        if should_paginate {
            self.extension_maybe_load_more(cx);
        }
    }
}

pub(crate) fn render_section_header(
    title: String,
    subtitle: String,
    count: usize,
    pad_x: f32,
    colours: &RowColours,
) -> AnyElement {
    let right_label = if !subtitle.is_empty() {
        subtitle
    } else {
        count.to_string()
    };
    let ink: Hsla = colours.spectral.map(|s| s.heading).unwrap_or(colours.meta);
    div()
        .w_full()
        .h(px(LIST_SECTION_HEIGHT))
        .px(px(pad_x))
        .pt(px(6.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(ink)
                .truncate()
                .child(title),
        )
        .child(
            div()
                .flex_none()
                .text_size(px(11.0))
                .text_color(colours.footer)
                .child(right_label),
        )
        .into_any_element()
}

pub(crate) fn render_virtual_scrollbar(
    scroll_top: f32,
    content_height: f32,
    viewport: f32,
    colours: &RowColours,
) -> Option<AnyElement> {
    if content_height <= viewport + 1.0 || viewport <= 24.0 {
        return None;
    }
    let track_h = (viewport - 12.0).max(16.0);
    let thumb_h = ((viewport / content_height) * track_h).clamp(24.0, track_h);
    let max_scroll = (content_height - viewport).max(1.0);
    let ratio = (scroll_top / max_scroll).clamp(0.0, 1.0);
    let top = 6.0 + ratio * (track_h - thumb_h);
    Some(
        div()
            .absolute()
            .top(px(top))
            .right(px(3.0))
            .w(px(3.5))
            .h(px(thumb_h))
            .rounded(px(2.0))
            .bg(colours.thumb)
            .into_any_element(),
    )
}

fn render_empty_detail_pane(
    viewport: f32,
    scroll: &ScrollHandle,
    colours: &RowColours,
) -> AnyElement {
    div()
        .id("ext-item-detail-empty")
        .flex_1()
        .min_w_0()
        .h(px(viewport))
        .overflow_y_scroll()
        .track_scroll(scroll)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(12.0))
        .text_color(colours.meta)
        .child("Select an item to inspect its details.")
        .into_any_element()
}
