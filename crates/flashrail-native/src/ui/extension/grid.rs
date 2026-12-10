//! Native GPUI renderer for Raycast `<Grid>` (configurable columns, aspect
//! ratios, insets, fit modes, swatches, assets/icons, 2D keyboard navigation,
//! section headers, `Grid.EmptyView`, and pagination).

use flashrail_core::exthost::view::{
    empty_view_of, grid_aspect_ratio, grid_columns, grid_content_of, grid_inset_px, prop_str,
    ExtIconKind, FlatRow, GridContent, NodeId,
};
use gpui_kit::{
    div, hsla, img, prelude::*, px, AnyElement, BoxShadow, ClickEvent, Context, FontWeight,
    ObjectFit, ScrollEvent,
};

use crate::ui::extension::icon::{
    ext_color_hsla, render_ext_icon_resolved, render_monogram_tile, render_pending_tile,
    ResolvedIconAsset,
};
use crate::ui::extension::list::{
    clamp_scroll, render_section_header, render_virtual_scrollbar, LIST_SECTION_HEIGHT,
};
use crate::ui::guard::guard;
use crate::ui::launcher::{LauncherMode, LauncherView, RowColours};

const GRID_PAD_X: f32 = 12.0;
const GRID_PAD_Y: f32 = 8.0;
const GRID_GAP: f32 = 10.0;
const GRID_LABEL_HEIGHT: f32 = 32.0;
const GRID_CARD_PAD: f32 = 8.0;
const GRID_CARD_GAP: f32 = 6.0;

#[derive(Debug, Clone)]
pub(crate) enum GridBand {
    Section {
        id: NodeId,
        count: usize,
    },
    Row {
        items: Vec<(NodeId, usize)>,
    },
}

pub(crate) fn grid_bands(rows: &[FlatRow], cols: usize) -> Vec<GridBand> {
    let cols = cols.max(1);
    let mut bands = Vec::new();
    let mut current: Vec<(NodeId, usize)> = Vec::new();

    for (pos, row) in rows.iter().enumerate() {
        match row {
            FlatRow::Section(sec_id) => {
                if !current.is_empty() {
                    bands.push(GridBand::Row {
                        items: std::mem::take(&mut current),
                    });
                }
                let mut count = 0usize;
                for next in &rows[pos + 1..] {
                    match next {
                        FlatRow::Item { .. } => count += 1,
                        FlatRow::Section(_) => break,
                    }
                }
                bands.push(GridBand::Section { id: *sec_id, count });
            }
            FlatRow::Item { id, index } => {
                current.push((*id, *index));
                if current.len() == cols {
                    bands.push(GridBand::Row {
                        items: std::mem::take(&mut current),
                    });
                }
            }
        }
    }
    if !current.is_empty() {
        bands.push(GridBand::Row { items: current });
    }
    bands
}

pub(crate) fn grid_step_vertical(rows: &[FlatRow], cols: usize, selected: usize, down: bool) -> usize {
    let bands = grid_bands(rows, cols);
    let row_bands: Vec<&Vec<(NodeId, usize)>> = bands
        .iter()
        .filter_map(|b| match b {
            GridBand::Row { items } => Some(items),
            GridBand::Section { .. } => None,
        })
        .collect();
    let Some((band_pos, col_pos)) = row_bands.iter().enumerate().find_map(|(b_idx, items)| {
        items
            .iter()
            .position(|(_, idx)| *idx == selected)
            .map(|c| (b_idx, c))
    }) else {
        return selected;
    };
    let next_band = if down {
        (band_pos + 1).min(row_bands.len().saturating_sub(1))
    } else {
        band_pos.saturating_sub(1)
    };
    let target = row_bands[next_band];
    target[col_pos.min(target.len().saturating_sub(1))].1
}

fn tile_card_height(across: f32, cols: usize, aspect: f32) -> (f32, f32) {
    let inner_w = (across - 2.0 * GRID_PAD_X - GRID_GAP * (cols.saturating_sub(1) as f32)).max(120.0);
    let tile_w = (inner_w / cols.max(1) as f32).floor();
    let media_w = (tile_w - 2.0 * GRID_CARD_PAD).max(40.0);
    let media_h = (media_w / aspect.max(0.35)).clamp(48.0, 180.0).round();
    (media_h, media_h + GRID_CARD_PAD * 2.0 + GRID_CARD_GAP + GRID_LABEL_HEIGHT)
}

fn band_spans(bands: &[GridBand], row_height: f32) -> (Vec<(f32, f32)>, f32) {
    let mut spans = Vec::with_capacity(bands.len());
    let mut y = GRID_PAD_Y;
    for band in bands {
        let h = match band {
            GridBand::Section { .. } => LIST_SECTION_HEIGHT,
            GridBand::Row { .. } => row_height + GRID_GAP,
        };
        spans.push((y, h));
        y += h;
    }
    (spans, y + GRID_PAD_Y)
}

pub(crate) fn ensure_grid_item_visible(
    rows: &[FlatRow],
    cols: usize,
    across: f32,
    aspect: f32,
    selected_index: usize,
    scroll_top: f32,
    viewport: f32,
) -> f32 {
    if viewport <= 0.0 {
        return 0.0;
    }
    let bands = grid_bands(rows, cols);
    let (_, card_h) = tile_card_height(across, cols, aspect);
    let (spans, total) = band_spans(&bands, card_h);
    let Some(pos) = bands.iter().position(|b| {
        matches!(b, GridBand::Row { items } if items.iter().any(|(_, idx)| *idx == selected_index))
    }) else {
        return clamp_scroll(scroll_top, total, viewport);
    };
    let mut top = spans[pos].0;
    if pos > 0 && matches!(bands[pos - 1], GridBand::Section { .. }) {
        top = spans[pos - 1].0;
    }
    let bottom = spans[pos].0 + spans[pos].1 + GRID_PAD_Y;
    let next = if top < scroll_top {
        (top - GRID_PAD_Y).max(0.0)
    } else if bottom > scroll_top + viewport {
        bottom - viewport
    } else {
        scroll_top
    };
    clamp_scroll(next, total, viewport)
}

pub(crate) struct GridRenderSpec {
    pub root_id: NodeId,
    pub loading: bool,
    pub has_more: bool,
    pub viewport: f32,
    pub across: f32,
}

struct GridTileSpec {
    item_id: NodeId,
    index: usize,
    media_h: f32,
    card_h: f32,
    inset_px: f32,
    fit_cover: bool,
    is_selected: bool,
    is_hovered: bool,
}

impl LauncherView {
    pub(crate) fn render_extension_grid(
        &mut self,
        spec: GridRenderSpec,
        rows: &[FlatRow],
        colours: &RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let GridRenderSpec {
            root_id,
            loading,
            has_more,
            viewport,
            across,
        } = spec;
        let (cols, aspect, inset_px, fit_cover, selected, hovered_item, scroll_top, empty_view) = {
            let LauncherMode::Extension(ext) = &mut self.mode else {
                return div().into_any_element();
            };
            ext.viewport = viewport;
            ext.across = across;
            let Some(root) = ext.tree.element(root_id) else {
                return div().into_any_element();
            };
            let cols = grid_columns(root);
            let aspect = grid_aspect_ratio(root);
            let inset_px = grid_inset_px(root);
            let fit_cover = prop_str(root, "fit").eq_ignore_ascii_case("fill");
            let empty_view = if rows.is_empty() {
                empty_view_of(&ext.tree, root, colours.light)
            } else {
                None
            };
            (
                cols,
                aspect,
                inset_px,
                fit_cover,
                ext.selected,
                ext.hovered_item,
                ext.scroll_top,
                empty_view,
            )
        };

        if rows.is_empty() {
            return self.render_extension_empty_view(empty_view, loading, viewport, colours, cx);
        }

        let bands = grid_bands(rows, cols);
        let (media_h, card_h) = tile_card_height(across, cols, aspect);
        let (spans, total_height) = band_spans(&bands, card_h);
        let extra_loading_h = if loading && has_more { 32.0 } else { 0.0 };
        let content_height = total_height + extra_loading_h;
        let scroll_top = clamp_scroll(scroll_top, content_height, viewport);
        if let LauncherMode::Extension(ext) = &mut self.mode {
            ext.scroll_top = scroll_top;
        }

        let visible_top = (scroll_top - card_h).max(0.0);
        let visible_bottom = scroll_top + viewport + card_h;
        let first_idx = spans
            .iter()
            .position(|(y, h)| *y + *h >= visible_top)
            .unwrap_or(bands.len());
        let last_idx = spans
            .iter()
            .rposition(|(y, _)| *y <= visible_bottom)
            .map(|i| i + 1)
            .unwrap_or(first_idx);

        let top_spacer = if first_idx < spans.len() {
            (spans[first_idx].0 - GRID_PAD_Y).max(0.0)
        } else {
            0.0
        };
        let bottom_spacer = if last_idx > 0 && last_idx <= spans.len() {
            let last_end = spans[last_idx - 1].0 + spans[last_idx - 1].1;
            (total_height - GRID_PAD_Y - last_end).max(0.0)
        } else {
            0.0
        };

        let mut band_els: Vec<AnyElement> = Vec::with_capacity(last_idx.saturating_sub(first_idx));
        for band in &bands[first_idx..last_idx.min(bands.len())] {
            match band {
                GridBand::Section { id, count } => {
                    let (title, subtitle) = match &self.mode {
                        LauncherMode::Extension(ext) => ext
                            .tree
                            .element(*id)
                            .map(|n| (prop_str(n, "title"), prop_str(n, "subtitle")))
                            .unwrap_or_default(),
                        _ => (String::new(), String::new()),
                    };
                    band_els.push(render_section_header(title, subtitle, *count, 2.0, colours));
                }
                GridBand::Row { items } => {
                    let mut row_div = div()
                        .w_full()
                        .mb(px(GRID_GAP))
                        .flex()
                        .flex_row()
                        .gap(px(GRID_GAP));
                    for (item_id, index) in items {
                        row_div = row_div.child(self.render_grid_tile(
                            GridTileSpec {
                                item_id: *item_id,
                                index: *index,
                                media_h,
                                card_h,
                                inset_px,
                                fit_cover,
                                is_selected: *index == selected,
                                is_hovered: hovered_item == Some(*index),
                            },
                            colours,
                            cx,
                        ));
                    }
                    for _ in items.len()..cols {
                        row_div = row_div.child(div().flex_1().min_w_0());
                    }
                    band_els.push(row_div.into_any_element());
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

        div()
            .id("ext-grid-viewport")
            .w_full()
            .h(px(viewport))
            .overflow_hidden()
            .relative()
            .on_scroll(cx.listener(move |view, event: &ScrollEvent, _, cx| {
                guard("scroll extension grid", || {
                    view.extension_grid_wheel(event, content_height, card_h, cx);
                })
            }))
            .child(
                div()
                    .w_full()
                    .relative()
                    .top(px(-scroll_top))
                    .px(px(GRID_PAD_X))
                    .py(px(GRID_PAD_Y))
                    .flex()
                    .flex_col()
                    .when(top_spacer > 0.0, |d| d.child(div().h(px(top_spacer))))
                    .children(band_els)
                    .when(bottom_spacer > 0.0, |d| d.child(div().h(px(bottom_spacer))))
                    .children(loading_more),
            )
            .children(scrollbar)
            .into_any_element()
    }

    fn render_grid_tile(
        &mut self,
        spec: GridTileSpec,
        colours: &RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let GridTileSpec {
            item_id,
            index,
            media_h,
            card_h,
            inset_px,
            fit_cover,
            is_selected,
            is_hovered,
        } = spec;
        let (title, subtitle, content) = {
            let LauncherMode::Extension(ext) = &self.mode else {
                return div().flex_1().into_any_element();
            };
            let Some(node) = ext.tree.element(item_id) else {
                return div().flex_1().into_any_element();
            };
            let title = prop_str(node, "title");
            let subtitle = prop_str(node, "subtitle");
            let content = grid_content_of(node.props.get("content"), &title, colours.light);
            (title, subtitle, content)
        };

        let is_swatch = matches!(content, GridContent::Swatch(_));
        let is_image = matches!(content, GridContent::Image { .. });
        let media_el = match content {
            GridContent::Swatch(color) => {
                let swatch_bg = ext_color_hsla(&color, colours);
                div()
                    .size_full()
                    .rounded(px(6.0))
                    .bg(swatch_bg)
                    .border_1()
                    .border_color(if colours.light {
                        hsla(0.0, 0.0, 0.0, 0.10)
                    } else {
                        hsla(0.0, 0.0, 1.0, 0.14)
                    })
                    .into_any_element()
            }
            GridContent::Letters(letters) => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(22.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(colours.tile_text)
                .child(letters)
                .into_any_element(),
            GridContent::Image { source, fallback } => {
                let fake_icon = flashrail_core::exthost::view::ExtIcon {
                    kind: ExtIconKind::Image(source),
                    tint: None,
                    mask: flashrail_core::exthost::view::IconMask::RoundedRectangle,
                    fallback,
                };
                match self.resolve_ext_icon_asset_state(&fake_icon, cx) {
                    ResolvedIconAsset::Loaded(pic) => div()
                        .size_full()
                        .rounded(px(6.0))
                        .overflow_hidden()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            img(pic)
                                .size_full()
                                .rounded(px(5.0))
                                .object_fit(if fit_cover {
                                    ObjectFit::Cover
                                } else {
                                    ObjectFit::Contain
                                }),
                        )
                        .into_any_element(),
                    ResolvedIconAsset::Pending => render_pending_tile(
                        (media_h * 0.65).clamp(32.0, 72.0),
                        px(8.0),
                        colours,
                    ),
                    ResolvedIconAsset::None => {
                        let sz = (media_h * 0.55).clamp(28.0, 48.0);
                        if let Some(fb) = fake_icon.fallback.as_deref() {
                            if !matches!(fb.kind, ExtIconKind::Image(_) | ExtIconKind::Asset(_)) {
                                render_ext_icon_resolved(
                                    fb,
                                    sz,
                                    &title,
                                    ResolvedIconAsset::None,
                                    &mut self.icons,
                                    colours,
                                )
                            } else {
                                render_monogram_tile(&title, sz, px(8.0), colours)
                            }
                        } else {
                            render_monogram_tile(&title, sz, px(8.0), colours)
                        }
                    }
                }
            }
            GridContent::Icon(icon) => {
                let asset = self.resolve_ext_icon_asset_state(&icon, cx);
                let sz = (media_h - inset_px * 2.0).clamp(26.0, 64.0);
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(render_ext_icon_resolved(
                        &icon,
                        sz,
                        &title,
                        asset,
                        &mut self.icons,
                        colours,
                    ))
                    .into_any_element()
            }
        };

        let tile_bg = if is_selected {
            colours.spectral.map(|s| s.slab).unwrap_or_else(|| {
                if colours.light {
                    gpui_kit::rgb(0xE8EEF2).into()
                } else {
                    colours.selected
                }
            })
        } else if is_hovered {
            colours.hover
        } else if colours.light {
            hsla(0.0, 0.0, 0.0, 0.03)
        } else {
            hsla(0.0, 0.0, 1.0, 0.035)
        };
        let (border_color, ring_shadow) = if is_selected {
            let ring = if let Some(s) = colours.spectral {
                s.slab_edge
            } else if colours.light {
                colours.accent
            } else {
                colours.accent.opacity(0.65)
            };
            let shadow_color = if colours.light || colours.spectral.is_some() {
                ring
            } else {
                colours.accent.opacity(0.32)
            };
            (
                ring,
                Some(vec![BoxShadow::new(px(0.0), px(0.0), shadow_color).spread_radius(px(1.0))]),
            )
        } else {
            (colours.hairline, None)
        };

        div()
            .id(("ext-grid-item", index))
            .flex_1()
            .min_w_0()
            .h(px(card_h))
            .p(px(GRID_CARD_PAD))
            .rounded(px(9.0))
            .bg(tile_bg)
            .border_1()
            .border_color(border_color)
            .when_some(ring_shadow, |d, shadows| d.shadow(shadows))
            .cursor_pointer()
            .flex()
            .flex_col()
            .gap(px(GRID_CARD_GAP))
            .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                guard("hover extension grid item", || {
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
                guard("click extension grid item", || {
                    view.extension_select_index(index, false, cx);
                    if event.click_count() >= 2 {
                        view.extension_run_primary_action(window, cx);
                    }
                })
            }))
            .child(
                div()
                    .w_full()
                    .flex_none()
                    .h(px(media_h))
                    .p(px(if is_swatch { 0.0 } else { inset_px }))
                    .rounded(px(6.0))
                    .when(!is_swatch && !is_image, |d| {
                        d.bg(if colours.light {
                            hsla(0.0, 0.0, 0.0, 0.025)
                        } else {
                            hsla(0.0, 0.0, 1.0, 0.025)
                        })
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .overflow_hidden()
                    .child(media_el),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(1.0))
                    .child(
                        div()
                            .w_full()
                            .text_center()
                            .text_size(px(12.0))
                            .line_height(px(16.0))
                            .font_weight(if is_selected {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(colours.text)
                            .truncate()
                            .child(title),
                    )
                    .when(!subtitle.is_empty(), |d| {
                        d.child(
                            div()
                                .w_full()
                                .text_center()
                                .text_size(px(10.5))
                                .line_height(px(14.0))
                                .text_color(colours.meta)
                                .truncate()
                                .child(subtitle),
                        )
                    }),
            )
            .into_any_element()
    }

    fn extension_grid_wheel(
        &mut self,
        event: &ScrollEvent,
        total_height: f32,
        card_h: f32,
        cx: &mut Context<Self>,
    ) {
        let delta_y = f32::from(event.delta.pixel_delta(px(40.0)).y);
        let should_paginate = if let LauncherMode::Extension(ext) = &mut self.mode {
            let next = clamp_scroll(ext.scroll_top - delta_y, total_height, ext.viewport);
            if (next - ext.scroll_top).abs() > 0.25 {
                ext.scroll_top = next;
                cx.notify();
            }
            ext.scroll_top + ext.viewport + card_h * 2.0 >= total_height
        } else {
            false
        };
        if should_paginate {
            self.extension_maybe_load_more(cx);
        }
    }
}
