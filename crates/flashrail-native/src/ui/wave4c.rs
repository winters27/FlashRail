use std::collections::BTreeMap;
use std::path::Path;

use flashrail_core::action::ActionInfo;
use flashrail_core::commands::scripts::Finished as ScriptFinished;
use flashrail_core::files_ops::usable_name;
use flashrail_core::launcher::footer;
use flashrail_core::launcher::keys::KeyInput;
use flashrail_core::launcher::panel::{self, Entry as PanelEntry, PanelFlow, PanelKey};
use flashrail_core::launcher::rows::{self, Row};
use flashrail_core::layouts::Layout;
use flashrail_core::navigation::Move;
use flashrail_core::object::Object;
use flashrail_core::scripts::ScriptArgSpec;
use flashrail_core::shell::Ended;
use flashrail_core::snippets::placeholder::Context as SnippetContext;
use gpui_kit::{
    div, hsla, linear_color_stop, linear_gradient, point, prelude::*, px, rgb, AnyElement,
    AnyWindowHandle, BoxShadow, ClickEvent, Context, FontWeight, Hsla, MouseButton, ScrollHandle,
    Window,
};

use crate::ui::extension::icon::render_phosphor_mark;
use crate::ui::glaze;
use crate::ui::guard::{guard, polled};
use crate::ui::icons::Icons;
use crate::ui::launcher::{
    chord_caps, popover_shadow, LauncherMode, LauncherView, RowColours, CHIN_HEIGHT, CONTROL_INSET,
    CONTROL_RADIUS, MENU_GLYPH_BOX, MENU_ITEM, MENU_PADDING, MENU_TEXT, ROW_HEIGHT,
    SEPARATOR_MARGIN_Y, SPECTRAL_TILE_RADIUS, TILE,
};

const LIST_PAD_Y: f32 = 6.0;
const SELECTION_GROUP_HEADER_H: f32 = 26.0;
pub(crate) const EARLY_SCRIPT_DONE_CAP: usize = 16;

fn scroll_offset_into_view(handle: &ScrollHandle, top: f32, item_h: f32) {
    let cur = (-f32::from(handle.offset().y)).max(0.0);
    let max_y = f32::from(handle.max_offset().y).max(0.0);
    let view_h = f32::from(handle.bounds().size.height).max(item_h * 4.0);
    let bottom = top + item_h;
    let next = if top < cur {
        top.clamp(0.0, max_y)
    } else if bottom > cur + view_h {
        (bottom - view_h).clamp(0.0, max_y)
    } else {
        cur
    };
    handle.set_offset(point(px(0.0), px(-next)));
}

fn scroll_row_into_view(handle: &ScrollHandle, index: usize, stride: f32) {
    scroll_offset_into_view(handle, LIST_PAD_Y + index as f32 * stride, stride);
}

fn scroll_by_delta(handle: &ScrollHandle, delta: f32) {
    let cur = (-f32::from(handle.offset().y)).max(0.0);
    let max_y = f32::from(handle.max_offset().y).max(0.0);
    let next = (cur + delta).clamp(0.0, max_y);
    handle.set_offset(point(px(0.0), px(-next)));
}

fn selection_row_top(all_rows: &[Row], filtered: &[usize], pos: usize) -> f32 {
    let mixed_groups = filtered
        .iter()
        .map(|&i| all_rows[i].group.as_str())
        .collect::<std::collections::HashSet<_>>()
        .len()
        > 1;
    let stride = ROW_HEIGHT + 2.0;
    if !mixed_groups {
        return LIST_PAD_Y + pos as f32 * stride;
    }
    let mut y = LIST_PAD_Y;
    let mut last_group = "";
    for (p, &idx) in filtered.iter().enumerate() {
        let group = all_rows[idx].group.as_str();
        if group != last_group {
            last_group = group;
            y += SELECTION_GROUP_HEADER_H;
        }
        if p == pos {
            break;
        }
        y += stride;
    }
    y
}

#[derive(Clone, Debug)]
pub enum ReturnTarget {
    Root,
    Selection(Vec<Object>),
    Switcher,
    FolderBrowse {
        path: String,
        focus_path: Option<String>,
        sort: flashrail_core::folder_browse::FolderSort,
        show_hidden: bool,
    },
}

#[derive(Clone, Debug)]
pub enum PromptKind {
    Quicklink {
        id: String,
        title: String,
        link: String,
    },
    Snippet {
        id: String,
        title: String,
        fields: Vec<String>,
        index: usize,
        drafts: Vec<String>,
    },
    ScriptArgs {
        path: String,
        title: String,
        fields: Vec<ScriptArgSpec>,
        index: usize,
        drafts: Vec<String>,
    },
    RenameFile {
        row: Row,
        parent: String,
    },
    SetAlias {
        row: Row,
        had_alias: bool,
    },
}

pub struct PromptState {
    pub kind: PromptKind,
    pub return_to: ReturnTarget,
    pub busy: bool,
    pub error: Option<String>,
    pub gen: u64,
    pub hovered_primary: bool,
}

pub struct ScriptOutputState {
    pub path: String,
    pub args: Vec<String>,
    pub job: Option<String>,
    pub title: String,
    pub running: bool,
    pub cancelling: bool,
    pub stdout: String,
    pub stderr: String,
    pub code: Option<i32>,
    pub ended: Ended,
    pub truncated: bool,
    pub took_ms: u64,
    pub launch_gen: u64,
    pub stdout_scroll: ScrollHandle,
    pub stderr_scroll: ScrollHandle,
    pub hovered_action: Option<usize>,
}

pub struct MoveDestState {
    pub source_row: Row,
    pub return_to: ReturnTarget,
    pub rows: Vec<Row>,
    pub selected: usize,
    pub loading: bool,
    pub busy: bool,
    pub error: Option<String>,
    pub search_gen: u64,
    pub move_gen: u64,
    pub pending_enter: Option<u64>,
    pub window: Option<AnyWindowHandle>,
    pub scroll: ScrollHandle,
    pub hovered_row: Option<usize>,
    pub hovered_cta: bool,
}

pub struct LayoutPickerState {
    pub target_row: Row,
    pub return_to: ReturnTarget,
    pub all_layouts: Vec<Layout>,
    pub filtered: Vec<usize>,
    pub selected: usize,
    pub loading: bool,
    pub busy: bool,
    pub error: Option<String>,
    pub load_gen: u64,
    pub apply_gen: u64,
    pub pending_enter: Option<u64>,
    pub window: Option<AnyWindowHandle>,
    pub scroll: ScrollHandle,
    pub hovered_row: Option<usize>,
    pub hovered_cta: bool,
}

pub struct SelectionState {
    pub objects: Vec<Object>,
    pub all_rows: Vec<Row>,
    pub filtered: Vec<usize>,
    pub selected: usize,
    pub actions: Vec<PanelEntry>,
    pub actions_for_id: Option<String>,
    pub actions_loading: bool,
    pub actions_gen: u64,
    pub pending_enter: Option<u64>,
    pub panel_wanted: bool,
    pub panel_open: bool,
    pub panel_selected: usize,
    pub panel_filter: String,
    pub panel_scroll: ScrollHandle,
    pub list_scroll: ScrollHandle,
    pub window: Option<AnyWindowHandle>,
    pub hovered_row: Option<usize>,
    pub hovered_action: Option<usize>,
    pub hovered_primary: bool,
    pub hovered_actions_btn: bool,
    pub busy: bool,
    pub error: Option<String>,
    pub run_gen: u64,
}

fn card_surface(colours: &RowColours) -> Hsla {
    if colours.light {
        hsla(0.0, 0.0, 1.0, 0.82)
    } else if let Some(s) = colours.spectral {
        s.elevated
    } else {
        hsla(0.0, 0.0, 1.0, 0.065)
    }
}

fn card_border(colours: &RowColours) -> Hsla {
    if let Some(s) = colours.spectral {
        s.border
    } else {
        colours.hairline_strong
    }
}

fn pill_surface(colours: &RowColours) -> Hsla {
    if colours.light {
        hsla(0.0, 0.0, 0.0, 0.055)
    } else if let Some(s) = colours.spectral {
        s.surface
    } else {
        hsla(0.0, 0.0, 1.0, 0.075)
    }
}

fn card_top_specular(colours: &RowColours) -> Vec<BoxShadow> {
    if colours.light {
        Vec::new()
    } else {
        vec![glaze::shadow(colours.bevel_lit, 0.0, 1.0, 0.0, 0.0, true)]
    }
}

fn row_secondary_ink(selected: bool, colours: &RowColours) -> Hsla {
    if selected && colours.light {
        colours.tile_text
    } else {
        colours.meta
    }
}

fn danger_colors(colours: &RowColours) -> (Hsla, Hsla, Hsla) {
    if colours.light {
        (
            hsla(358.0 / 360.0, 0.68, 0.93, 0.94),
            hsla(358.0 / 360.0, 0.65, 0.45, 0.48),
            rgb(0x8C151B).into(),
        )
    } else {
        (
            hsla(358.0 / 360.0, 0.75, 0.54, 0.16),
            hsla(358.0 / 360.0, 0.75, 0.58, 0.42),
            rgb(0xFF98A0).into(),
        )
    }
}

fn danger_hover_bg(colours: &RowColours) -> Hsla {
    if colours.light {
        hsla(358.0 / 360.0, 0.72, 0.88, 0.96)
    } else {
        hsla(358.0 / 360.0, 0.75, 0.54, 0.26)
    }
}

fn success_colors(colours: &RowColours) -> (Hsla, Hsla, Hsla) {
    if colours.light {
        (
            hsla(148.0 / 360.0, 0.48, 0.92, 0.94),
            hsla(148.0 / 360.0, 0.50, 0.36, 0.45),
            rgb(0x0F5132).into(),
        )
    } else {
        (
            hsla(148.0 / 360.0, 0.65, 0.46, 0.16),
            hsla(148.0 / 360.0, 0.65, 0.50, 0.40),
            rgb(0x6EE7A8).into(),
        )
    }
}

fn warning_colors(colours: &RowColours) -> (Hsla, Hsla, Hsla) {
    if colours.light {
        (
            hsla(38.0 / 360.0, 0.74, 0.92, 0.94),
            hsla(36.0 / 360.0, 0.72, 0.42, 0.48),
            rgb(0x704000).into(),
        )
    } else {
        (
            hsla(38.0 / 360.0, 0.85, 0.54, 0.16),
            hsla(38.0 / 360.0, 0.85, 0.58, 0.42),
            rgb(0xFCD34D).into(),
        )
    }
}

fn accent_badge_colors(colours: &RowColours) -> (Hsla, Hsla, Hsla) {
    if colours.light {
        (
            hsla(192.0 / 360.0, 0.50, 0.92, 0.94),
            hsla(192.0 / 360.0, 0.55, 0.42, 0.45),
            rgb(0x0B4F5C).into(),
        )
    } else {
        (
            colours.accent_bright.opacity(0.16),
            colours.accent_bright.opacity(0.42),
            colours.accent_bright,
        )
    }
}

fn subtle_row_hover(colours: &RowColours) -> Hsla {
    if colours.light {
        hsla(0.0, 0.0, 0.0, 0.055)
    } else {
        hsla(0.0, 0.0, 1.0, 0.065)
    }
}

fn keycaps(keys: &[&str], colours: RowColours, raised: bool) -> gpui_kit::Div {
    let owned: Vec<String> = keys.iter().map(|s| (*s).to_string()).collect();
    div()
        .flex()
        .items_center()
        .gap(px(4.0))
        .children(chord_caps(&owned, colours, raised))
}

fn keycaps_owned(keys: &[String], colours: RowColours, raised: bool) -> gpui_kit::Div {
    div()
        .flex()
        .items_center()
        .gap(px(4.0))
        .children(chord_caps(keys, colours, raised))
}

fn wave4c_chin(
    left: String,
    left_emph: bool,
    right_items: Vec<AnyElement>,
    colours: &RowColours,
) -> AnyElement {
    let mut right_row = div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(6.0));
    for (idx, item) in right_items.into_iter().enumerate() {
        if idx > 0 {
            right_row = right_row.child(
                div()
                    .flex_none()
                    .w(px(1.0))
                    .h(px(14.0))
                    .bg(colours.hairline_strong),
            );
        }
        right_row = right_row.child(item);
    }

    div()
        .h(px(CHIN_HEIGHT))
        .w_full()
        .flex_none()
        .pl(px(16.0))
        .pr(px(10.0))
        .bg(colours.chin)
        .border_t_1()
        .border_color(colours.hairline)
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(
            div()
                .min_w_0()
                .flex_1()
                .text_size(px(12.0))
                .text_color(if left_emph {
                    colours.text
                } else {
                    colours.meta
                })
                .truncate()
                .child(left),
        )
        .child(right_row)
        .into_any_element()
}

fn wave4c_tile(mark: &str, colours: &RowColours, icons: &mut Icons) -> AnyElement {
    if let Some(s) = colours.spectral {
        let glyph = render_phosphor_mark(mark, 16.0, s.tile_glyph, false, icons);
        return div()
            .flex_none()
            .w(px(TILE))
            .h(px(TILE))
            .rounded(px(SPECTRAL_TILE_RADIUS))
            .bg(linear_gradient(
                180.0,
                linear_color_stop(s.tile.0, 0.0),
                linear_color_stop(s.tile.1, 1.0),
            ))
            .shadow(vec![glaze::shadow(colours.bevel_lit, 0.0, 1.0, 0.0, 0.0, true)])
            .flex()
            .items_center()
            .justify_center()
            .children(glyph)
            .into_any_element();
    }
    let glyph = render_phosphor_mark(mark, 16.0, colours.tile_text, colours.light, icons);
    div()
        .flex_none()
        .w(px(TILE))
        .h(px(TILE))
        .rounded(px(7.0))
        .bg(colours.tile)
        .border_1()
        .border_color(colours.hairline_strong)
        .flex()
        .items_center()
        .justify_center()
        .children(glyph)
        .into_any_element()
}

fn wave4c_empty_card(
    mark: &str,
    title: impl Into<String>,
    subtitle: impl Into<String>,
    colours: &RowColours,
    icons: &mut Icons,
) -> AnyElement {
    let (acc_bg, acc_bd, acc_fg) = accent_badge_colors(colours);
    let glyph = render_phosphor_mark(mark, 26.0, acc_fg, colours.light, icons);
    let card_bg = card_surface(colours);
    let border = card_border(colours);
    div()
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .px(px(24.0))
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .w_full()
                .max_w(px(430.0))
                .p(px(20.0))
                .rounded(px(12.0))
                .bg(card_bg)
                .border_1()
                .border_color(border)
                .shadow(card_top_specular(colours))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(10.0))
                .child(
                    div()
                        .size(px(46.0))
                        .rounded(px(11.0))
                        .bg(acc_bg)
                        .border_1()
                        .border_color(acc_bd)
                        .flex()
                        .items_center()
                        .justify_center()
                        .children(glyph),
                )
                .child(
                    div()
                        .text_size(px(14.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(colours.text)
                        .child(title.into()),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(colours.meta)
                        .text_center()
                        .child(subtitle.into()),
                ),
        )
        .into_any_element()
}

fn wave4c_empty_inline(
    mark: &str,
    message: impl Into<String>,
    colours: &RowColours,
    icons: &mut Icons,
) -> AnyElement {
    let glyph = render_phosphor_mark(mark, 30.0, colours.meta.opacity(0.75), colours.light, icons);
    div()
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(10.0))
        .children(glyph)
        .child(
            div()
                .text_size(px(13.0))
                .text_color(colours.meta)
                .child(message.into()),
        )
        .into_any_element()
}

fn format_duration_ms(ms: u64) -> String {
    if ms < 1_000 {
        format!("{ms} ms")
    } else {
        format!("{:.1} s", ms as f64 / 1_000.0)
    }
}

fn basename_of(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

fn is_handoff_action(action_id: &str) -> bool {
    matches!(
        action_id,
        "flashrail.open"
            | "flashrail.reveal"
            | "flashrail.window.focus"
            | "flashrail.paste"
            | "flashrail.launch"
            | "flashrail.url.open"
            | "flashrail.terminal"
            | "flashrail.openInTerminal"
    ) || action_id.ends_with(".open")
        || action_id.ends_with(".reveal")
        || action_id.ends_with(".focus")
        || action_id.ends_with(".paste")
        || action_id.ends_with(".launch")
}

fn selection_mark_for_mode(mode: &str) -> &'static str {
    match mode {
        "folder" => "Folder",
        "file" => "Document",
        "clipboard" => "Clipboard",
        "text" => "Text",
        "reminder-shown" => "Bell",
        "window" => "Window",
        _ => "Document",
    }
}

pub fn preview_quicklink_url(template: &str, typed: &str) -> String {
    let ctx = SnippetContext {
        query: typed.to_string(),
        ..SnippetContext::default()
    };
    flashrail_core::quicklinks::resolve::resolve(template, &ctx)
}

pub fn validate_rename_input(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    usable_name(trimmed).map_err(|why| {
        let mut msg = footer::sentence(&why);
        if !msg.ends_with('.') {
            msg.push('.');
        }
        msg
    })?;
    Ok(trimmed.to_string())
}

fn parent_dir_of(path: &str) -> String {
    Path::new(path)
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn filter_layouts(layouts: &[Layout], query: &str) -> Vec<usize> {
    let needle = query.trim().to_ascii_lowercase();
    layouts
        .iter()
        .enumerate()
        .filter(|(_, l)| {
            needle.is_empty()
                || l.name.to_ascii_lowercase().contains(&needle)
                || l.id.to_ascii_lowercase().contains(&needle)
        })
        .map(|(i, _)| i)
        .collect()
}

fn filter_selection(rows: &[Row], query: &str) -> Vec<usize> {
    let needle = query.trim().to_ascii_lowercase();
    rows.iter()
        .enumerate()
        .filter(|(_, r)| {
            needle.is_empty()
                || r.title.to_ascii_lowercase().contains(&needle)
                || r.source.to_ascii_lowercase().contains(&needle)
                || r.kind.to_ascii_lowercase().contains(&needle)
        })
        .map(|(i, _)| i)
        .collect()
}

pub fn layout_diagram_rect(layout: &Layout) -> (f32, f32, f32, f32) {
    let frame_w = 42.0_f32;
    let frame_h = 26.0_f32;
    let border_px = 1.0_f32;
    let pad = 2.0_f32;
    let content_w = frame_w - border_px * 2.0;
    let content_h = frame_h - border_px * 2.0;
    let inner_w = (content_w - pad * 2.0).max(4.0);
    let inner_h = (content_h - pad * 2.0).max(4.0);

    let lw = if layout.width.is_finite() {
        layout.width.clamp(0.08, 1.0) as f32
    } else {
        0.5
    };
    let lh = if layout.height.is_finite() {
        layout.height.clamp(0.08, 1.0) as f32
    } else {
        1.0
    };
    let lx = if layout.x.is_finite() {
        layout.x.clamp(0.0, (1.0 - lw as f64).max(0.0)) as f32
    } else {
        0.0
    };
    let ly = if layout.y.is_finite() {
        layout.y.clamp(0.0, (1.0 - lh as f64).max(0.0)) as f32
    } else {
        0.0
    };

    let rw = (lw * inner_w).round().clamp(4.0, inner_w);
    let rh = (lh * inner_h).round().clamp(4.0, inner_h);
    let rx = (pad + lx * inner_w)
        .round()
        .clamp(pad, (content_w - pad - rw).max(pad));
    let ry = (pad + ly * inner_h)
        .round()
        .clamp(pad, (content_h - pad - rh).max(pad));
    (rx, ry, rw, rh)
}

fn render_layout_diagram(layout: &Layout, selected: bool, colours: &RowColours) -> AnyElement {
    let frame_w = 42.0_f32;
    let frame_h = 26.0_f32;
    let (rx, ry, rw, rh) = layout_diagram_rect(layout);

    let bezel_bg = if colours.light {
        hsla(0.0, 0.0, 0.0, 0.06)
    } else {
        hsla(0.0, 0.0, 1.0, 0.05)
    };
    let bezel_border = if selected {
        colours.accent_bright.opacity(0.72)
    } else if let Some(s) = colours.spectral {
        s.edge_lit
    } else {
        colours.hairline_strong
    };
    let fill = if selected {
        colours.accent_bright.opacity(if colours.light { 0.85 } else { 0.72 })
    } else if colours.light {
        colours.accent_bright.opacity(0.42)
    } else {
        colours.accent_bright.opacity(0.36)
    };
    let fill_border = if selected {
        colours.accent_bright
    } else {
        colours.accent_bright.opacity(0.65)
    };

    div()
        .relative()
        .flex_none()
        .w(px(frame_w))
        .h(px(frame_h))
        .rounded(px(5.0))
        .bg(bezel_bg)
        .border_1()
        .border_color(bezel_border)
        .child(
            div()
                .absolute()
                .left(px(rx))
                .top(px(ry))
                .w(px(rw))
                .h(px(rh))
                .rounded(px(2.5))
                .bg(fill)
                .border_1()
                .border_color(fill_border),
        )
        .into_any_element()
}

fn layout_coords_label(layout: &Layout) -> String {
    let pct = |v: f64| -> i32 {
        if v.is_finite() {
            (v.clamp(0.0, 1.0) * 100.0).round() as i32
        } else {
            0
        }
    };
    format!(
        "{}%, {}% \u{b7} {}% \u{d7} {}%",
        pct(layout.x),
        pct(layout.y),
        pct(layout.width),
        pct(layout.height)
    )
}

impl PromptKind {
    pub fn crumb_label(&self) -> &'static str {
        match self {
            PromptKind::Quicklink { .. } => "Quicklink",
            PromptKind::Snippet { .. } => "Snippet",
            PromptKind::ScriptArgs { .. } => "Script",
            PromptKind::RenameFile { .. } => "Rename",
            PromptKind::SetAlias { .. } => "Alias",
        }
    }

    pub fn mark_name(&self) -> &'static str {
        match self {
            PromptKind::Quicklink { .. } => "Link",
            PromptKind::Snippet { .. } => "Text",
            PromptKind::ScriptArgs { .. } => "Terminal",
            PromptKind::RenameFile { .. } => "Pencil",
            PromptKind::SetAlias { .. } => "Tag",
        }
    }

    pub fn placeholder(&self) -> String {
        match self {
            PromptKind::Quicklink { title, .. } => format!("Argument for {title}..."),
            PromptKind::Snippet { fields, index, .. } => {
                let name = fields.get(*index).map(String::as_str).unwrap_or("value");
                format!("Value for {name}...")
            }
            PromptKind::ScriptArgs { fields, index, .. } => {
                if let Some(spec) = fields.get(*index) {
                    if spec.optional {
                        format!("{} (optional)...", spec.name)
                    } else {
                        format!("{}...", spec.name)
                    }
                } else {
                    "argument...".to_string()
                }
            }
            PromptKind::RenameFile { .. } => "New file or folder name...".to_string(),
            PromptKind::SetAlias { had_alias, .. } => {
                if *had_alias {
                    "Type a new alias, or clear it and press Enter...".to_string()
                } else {
                    "Type a short alias...".to_string()
                }
            }
        }
    }

    pub fn primary_verb(&self, typed: &str) -> &'static str {
        match self {
            PromptKind::Quicklink { .. } => "Open Quicklink",
            PromptKind::Snippet { fields, index, .. } => {
                if *index + 1 < fields.len() {
                    "Next Field"
                } else {
                    "Paste Snippet"
                }
            }
            PromptKind::ScriptArgs { fields, index, .. } => {
                if *index + 1 < fields.len() {
                    "Next Argument"
                } else {
                    "Run Script"
                }
            }
            PromptKind::RenameFile { .. } => "Rename",
            PromptKind::SetAlias { had_alias, .. } => {
                if *had_alias && typed.trim().is_empty() {
                    "Clear Alias"
                } else if *had_alias {
                    "Save Alias"
                } else {
                    "Set Alias"
                }
            }
        }
    }
}

fn update_selection_object_path(
    target: ReturnTarget,
    object_id: &str,
    new_title: Option<String>,
    new_target: String,
) -> ReturnTarget {
    match target {
        ReturnTarget::Selection(mut objs) => {
            if let Some(obj) = objs.iter_mut().find(|o| o.id == object_id) {
                if let Some(t) = new_title {
                    obj.title = t;
                }
                obj.target = new_target;
            }
            ReturnTarget::Selection(objs)
        }
        ReturnTarget::FolderBrowse {
            path,
            sort,
            show_hidden,
            ..
        } => ReturnTarget::FolderBrowse {
            path,
            focus_path: new_title.map(|_| new_target),
            sort,
            show_hidden,
        },
        other => other,
    }
}

impl LauncherView {
    pub(crate) fn open_panel_flow(
        &mut self,
        flow: PanelFlow,
        row: Row,
        return_to: ReturnTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match flow {
            PanelFlow::RenameFile => self.open_rename_prompt(row, return_to, window, cx),
            PanelFlow::MoveFile => self.open_move_destination(row, return_to, window, cx),
            PanelFlow::SetAlias => self.open_alias_prompt(row, return_to, window, cx),
            PanelFlow::WindowLayout => self.open_layout_picker(row, return_to, window, cx),
            PanelFlow::BrowseFolder => {
                if let Some((folder, focus)) =
                    flashrail_core::folder_browse::browse_target_for_row(&row)
                {
                    self.open_folder_browse(folder, focus, window, cx);
                }
            }
        }
    }

    pub(crate) fn open_quicklink_prompt(
        &mut self,
        id: String,
        title: String,
        link: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_prompt(
            PromptKind::Quicklink { id, title, link },
            ReturnTarget::Root,
            "",
            window,
            cx,
        );
    }

    pub(crate) fn open_snippet_prompt(
        &mut self,
        id: String,
        title: String,
        fields: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if fields.is_empty() {
            return;
        }
        let drafts = vec![String::new(); fields.len()];
        self.open_prompt(
            PromptKind::Snippet {
                id,
                title,
                fields,
                index: 0,
                drafts,
            },
            ReturnTarget::Root,
            "",
            window,
            cx,
        );
    }

    pub(crate) fn open_script_flow(
        &mut self,
        path: String,
        title: String,
        args: Vec<ScriptArgSpec>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if args.is_empty() {
            self.start_script_run(path, title, Vec::new(), window, cx);
        } else {
            let drafts = vec![String::new(); args.len()];
            self.open_prompt(
                PromptKind::ScriptArgs {
                    path,
                    title,
                    fields: args,
                    index: 0,
                    drafts,
                },
                ReturnTarget::Root,
                "",
                window,
                cx,
            );
        }
    }

    pub(crate) fn open_rename_prompt(
        &mut self,
        row: Row,
        return_to: ReturnTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let initial = row.title.clone();
        let parent = parent_dir_of(&row.target);
        let select_stem = if row.mode == "folder" {
            None
        } else {
            initial.rfind('.').filter(|&idx| idx > 0)
        };
        self.open_prompt(
            PromptKind::RenameFile { row, parent },
            return_to,
            &initial,
            window,
            cx,
        );
        if !initial.is_empty() {
            self.field.update(cx, |field, cx| {
                if let Some(dot) = select_stem {
                    field.set_selected_range(0..dot, cx);
                } else {
                    field.select_all(window, cx);
                }
            });
        }
    }

    pub(crate) fn open_alias_prompt(
        &mut self,
        row: Row,
        return_to: ReturnTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let initial = row.alias.clone().unwrap_or_default();
        let had_alias = !initial.is_empty();
        self.open_prompt(
            PromptKind::SetAlias { row, had_alias },
            return_to,
            &initial,
            window,
            cx,
        );
        if had_alias {
            self.field.update(cx, |field, cx| {
                field.select_all(window, cx);
            });
        }
    }

    fn open_prompt(
        &mut self,
        kind: PromptKind,
        return_to: ReturnTarget,
        initial: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.leave_current_mode(window, cx);
        self.panel = None;
        self.not_drawn = None;
        self.status.clear();
        self.undo = None;
        self.undo_selection = None;
        let placeholder = kind.placeholder();
        let gen = self.next_wave4c_gen();
        self.mode = LauncherMode::Prompt(PromptState {
            kind,
            return_to,
            busy: false,
            error: None,
            gen,
            hovered_primary: false,
        });
        self.field.update(cx, |field, cx| {
            field.set_value(initial, window, cx);
            field.set_placeholder(placeholder, window, cx);
            field.focus(window, cx);
        });
        self.settle(cx);
        cx.notify();
    }

    fn return_from_inline(
        &mut self,
        target: ReturnTarget,
        status: Option<String>,
        undo: Option<(u64, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match target {
            ReturnTarget::Root => {
                self.exit_subview_to_root_with(status, undo, window, cx);
            }
            ReturnTarget::Selection(objects) => {
                self.open_selection(objects, false, window, cx);
                if let Some(msg) = status {
                    self.status = msg;
                }
                if let Some(u) = undo {
                    self.undo = Some(u);
                }
                cx.notify();
            }
            ReturnTarget::Switcher => {
                self.open_switcher(window, cx);
                if let Some(msg) = status {
                    self.status = msg;
                }
                if let Some(u) = undo {
                    self.undo = Some(u);
                }
                cx.notify();
            }
            ReturnTarget::FolderBrowse {
                path,
                focus_path,
                sort,
                show_hidden,
            } => {
                self.open_folder_browse_with_opts(path, focus_path, sort, show_hidden, window, cx);
                if let Some(msg) = status {
                    if let LauncherMode::FolderBrowse(s) = &mut self.mode {
                        s.status_notice = Some((msg.clone(), false));
                        s.undo = undo.as_ref().map(|(id, q)| (*id, q.clone()));
                    }
                    self.status = msg;
                }
                if let Some(u) = undo {
                    self.undo = Some(u);
                }
                cx.notify();
            }
        }
    }

    pub(crate) fn prompt_step_back(
        &mut self,
        exit_at_zero: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cur_value = self.query(cx);
        let step_prev = match &mut self.mode {
            LauncherMode::Prompt(s) if s.busy => return,
            LauncherMode::Prompt(s) => match &mut s.kind {
                PromptKind::Snippet {
                    index, drafts, ..
                } if *index > 0 => {
                    if let Some(slot) = drafts.get_mut(*index) {
                        *slot = cur_value;
                    }
                    *index -= 1;
                    let prev_val = drafts.get(*index).cloned().unwrap_or_default();
                    let placeholder = s.kind.placeholder();
                    s.error = None;
                    Some((prev_val, placeholder))
                }
                PromptKind::ScriptArgs {
                    index, drafts, ..
                } if *index > 0 => {
                    if let Some(slot) = drafts.get_mut(*index) {
                        *slot = cur_value;
                    }
                    *index -= 1;
                    let prev_val = drafts.get(*index).cloned().unwrap_or_default();
                    let placeholder = s.kind.placeholder();
                    s.error = None;
                    Some((prev_val, placeholder))
                }
                _ => None,
            },
            _ => return,
        };
        if let Some((prev_val, placeholder)) = step_prev {
            self.field.update(cx, |field, cx| {
                field.set_value(prev_val, window, cx);
                field.set_placeholder(placeholder, window, cx);
                field.focus(window, cx);
            });
            cx.notify();
            return;
        }
        if !exit_at_zero {
            return;
        }
        let target = match &self.mode {
            LauncherMode::Prompt(s) => s.return_to.clone(),
            _ => ReturnTarget::Root,
        };
        self.return_from_inline(target, None, None, window, cx);
    }

    fn prompt_step_forward(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let cur_value = self.query(cx);
        let next_step = match &mut self.mode {
            LauncherMode::Prompt(s) if s.busy => return true,
            LauncherMode::Prompt(s) => match &mut s.kind {
                PromptKind::Snippet {
                    fields,
                    index,
                    drafts,
                    ..
                } if *index + 1 < fields.len() => {
                    if let Some(slot) = drafts.get_mut(*index) {
                        *slot = cur_value;
                    }
                    *index += 1;
                    let next_val = drafts.get(*index).cloned().unwrap_or_default();
                    let placeholder = s.kind.placeholder();
                    s.error = None;
                    Some((next_val, placeholder))
                }
                PromptKind::ScriptArgs {
                    fields,
                    index,
                    drafts,
                    ..
                } if *index + 1 < fields.len() => {
                    if let Some(spec) = fields.get(*index) {
                        if !spec.optional && cur_value.trim().is_empty() {
                            s.error = Some(format!("Type a value for {} first.", spec.name));
                            cx.notify();
                            return true;
                        }
                    }
                    if let Some(slot) = drafts.get_mut(*index) {
                        *slot = cur_value;
                    }
                    *index += 1;
                    let next_val = drafts.get(*index).cloned().unwrap_or_default();
                    let placeholder = s.kind.placeholder();
                    s.error = None;
                    Some((next_val, placeholder))
                }
                _ => None,
            },
            _ => return false,
        };
        if let Some((next_val, placeholder)) = next_step {
            self.field.update(cx, |field, cx| {
                field.set_value(next_val, window, cx);
                field.set_placeholder(placeholder, window, cx);
                field.focus(window, cx);
            });
            cx.notify();
            true
        } else {
            false
        }
    }

    pub(crate) fn prompt_commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.prompt_step_forward(window, cx) {
            return;
        }
        let raw_value = self.query(cx);
        let next_gen = self.next_wave4c_gen();
        let (kind_snapshot, return_to, gen) = match &mut self.mode {
            LauncherMode::Prompt(s) => {
                if s.busy {
                    return;
                }
                match &mut s.kind {
                    PromptKind::Quicklink { .. } => {
                        if raw_value.trim().is_empty() {
                            s.error = Some("Type a search term or argument first.".to_string());
                            cx.notify();
                            return;
                        }
                    }
                    PromptKind::Snippet {
                        index, drafts, ..
                    } => {
                        if let Some(slot) = drafts.get_mut(*index) {
                            *slot = raw_value.clone();
                        }
                    }
                    PromptKind::ScriptArgs {
                        fields,
                        index,
                        drafts,
                        ..
                    } => {
                        if let Some(spec) = fields.get(*index) {
                            if !spec.optional && raw_value.trim().is_empty() {
                                s.error = Some(format!("Type a value for {} first.", spec.name));
                                cx.notify();
                                return;
                            }
                        }
                        if let Some(slot) = drafts.get_mut(*index) {
                            *slot = raw_value.clone();
                        }
                    }
                    PromptKind::RenameFile { .. } => {
                        if let Err(why) = validate_rename_input(&raw_value) {
                            s.error = Some(why);
                            cx.notify();
                            return;
                        }
                    }
                    PromptKind::SetAlias { had_alias, .. } => {
                        if raw_value.trim().is_empty() && !*had_alias {
                            s.error = Some("Type a short alias first.".to_string());
                            cx.notify();
                            return;
                        }
                    }
                }
                s.busy = true;
                s.error = None;
                s.gen = next_gen;
                (s.kind.clone(), s.return_to.clone(), s.gen)
            }
            _ => return,
        };

        let weak_win = window.window_handle();
        match kind_snapshot {
            PromptKind::Quicklink { id, title, .. } => {
                let answer = self.brain.open_quicklink(id, raw_value.trim().to_string());
                cx.spawn(async move |view, cx| {
                    polled("open quicklink with argument", async move {
                        let res = answer.await;
                        let _ = cx.update_window(weak_win, |_, window, cx| {
                            let _ = view.update(cx, |view, cx| {
                                if !matches!(&view.mode, LauncherMode::Prompt(s) if s.gen == gen) {
                                    return;
                                }
                                match res {
                                    Ok(_) => {
                                        view.exit_subview_to_root_with(
                                            Some(format!("Opened {title}")),
                                            None,
                                            window,
                                            cx,
                                        );
                                        view.hide_launcher();
                                    }
                                    Err(why) => {
                                        if let LauncherMode::Prompt(s) = &mut view.mode {
                                            s.busy = false;
                                            s.error = Some(footer::sentence(&why));
                                        }
                                    }
                                }
                                cx.notify();
                            });
                        });
                    })
                    .await
                })
                .detach();
            }
            PromptKind::Snippet {
                id, fields, drafts, ..
            } => {
                let filled: BTreeMap<String, String> = fields
                    .into_iter()
                    .enumerate()
                    .map(|(i, k)| (k, drafts.get(i).cloned().unwrap_or_default()))
                    .collect();
                let answer = self.brain.paste_snippet_filled(id, filled);
                cx.spawn(async move |view, cx| {
                    polled("paste filled snippet", async move {
                        let res = answer.await;
                        let _ = cx.update_window(weak_win, |_, window, cx| {
                            let _ = view.update(cx, |view, cx| {
                                if !matches!(&view.mode, LauncherMode::Prompt(s) if s.gen == gen) {
                                    return;
                                }
                                match res {
                                    Ok(msg) => {
                                        view.exit_subview_to_root_with(
                                            Some(msg),
                                            None,
                                            window,
                                            cx,
                                        );
                                        view.hide_launcher();
                                    }
                                    Err(why) => {
                                        if let LauncherMode::Prompt(s) = &mut view.mode {
                                            s.busy = false;
                                            s.error = Some(footer::sentence(&why));
                                        }
                                    }
                                }
                                cx.notify();
                            });
                        });
                    })
                    .await
                })
                .detach();
            }
            PromptKind::ScriptArgs {
                path,
                title,
                drafts,
                ..
            } => {
                self.start_script_run(path, title, drafts, window, cx);
            }
            PromptKind::RenameFile { row, parent } => {
                let clean = raw_value.trim().to_string();
                let row_id = row.id.clone();
                let new_target = if parent.is_empty() {
                    clean.clone()
                } else {
                    Path::new(&parent)
                        .join(&clean)
                        .to_string_lossy()
                        .into_owned()
                };
                let new_title = clean.clone();
                let answer = self.brain.run_action_with_arg(
                    "flashrail.file.rename".to_string(),
                    row,
                    Some(clean),
                );
                cx.spawn(async move |view, cx| {
                    polled("rename file", async move {
                        let res = answer.await;
                        let _ = cx.update_window(weak_win, |_, window, cx| {
                            let _ = view.update(cx, |view, cx| {
                                if !matches!(&view.mode, LauncherMode::Prompt(s) if s.gen == gen) {
                                    return;
                                }
                                match res {
                                    Ok((msg, undo)) => {
                                        let (final_msg, undo_pair) = if let Some(uid) = undo {
                                            (footer::with_undo(&msg), Some((uid, String::new())))
                                        } else {
                                            (msg, None)
                                        };
                                        let prev_selection = match (&return_to, undo) {
                                            (ReturnTarget::Selection(objs), Some(uid)) => {
                                                Some((uid, objs.clone()))
                                            }
                                            _ => None,
                                        };
                                        let next_target = update_selection_object_path(
                                            return_to,
                                            &row_id,
                                            Some(new_title),
                                            new_target,
                                        );
                                        view.return_from_inline(
                                            next_target,
                                            Some(final_msg),
                                            undo_pair,
                                            window,
                                            cx,
                                        );
                                        if let Some(prev) = prev_selection {
                                            view.undo_selection = Some(prev);
                                        }
                                    }
                                    Err(why) => {
                                        if let LauncherMode::Prompt(s) = &mut view.mode {
                                            s.busy = false;
                                            s.error = Some(footer::sentence(&why));
                                        }
                                    }
                                }
                                cx.notify();
                            });
                        });
                    })
                    .await
                })
                .detach();
            }
            PromptKind::SetAlias { row, .. } => {
                let trimmed = raw_value.trim().to_string();
                let (action_id, arg) = if trimmed.is_empty() {
                    ("flashrail.row.alias.clear".to_string(), None)
                } else {
                    ("flashrail.row.alias".to_string(), Some(trimmed))
                };
                let answer = self.brain.run_action_with_arg(action_id, row, arg);
                cx.spawn(async move |view, cx| {
                    polled("set row alias", async move {
                        let res = answer.await;
                        let _ = cx.update_window(weak_win, |_, window, cx| {
                            let _ = view.update(cx, |view, cx| {
                                if !matches!(&view.mode, LauncherMode::Prompt(s) if s.gen == gen) {
                                    return;
                                }
                                match res {
                                    Ok((msg, _)) => {
                                        view.return_from_inline(
                                            return_to,
                                            Some(msg),
                                            None,
                                            window,
                                            cx,
                                        );
                                    }
                                    Err(why) => {
                                        if let LauncherMode::Prompt(s) = &mut view.mode {
                                            s.busy = false;
                                            s.error = Some(footer::sentence(&why));
                                        }
                                    }
                                }
                                cx.notify();
                            });
                        });
                    })
                    .await
                })
                .detach();
            }
        }
        cx.notify();
    }

    pub(crate) fn prompt_key(
        &mut self,
        input: &KeyInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let plain = !input.ctrl && !input.alt && !input.shift && !input.meta;
        match input.key.as_str() {
            "Escape" => {
                if matches!(&self.mode, LauncherMode::Prompt(s) if s.busy) {
                    return true;
                }
                let target = match &self.mode {
                    LauncherMode::Prompt(s) => s.return_to.clone(),
                    _ => ReturnTarget::Root,
                };
                self.return_from_inline(target, None, None, window, cx);
                true
            }
            "Tab" if input.shift && !input.ctrl && !input.alt && !input.meta => {
                self.prompt_step_back(false, window, cx);
                true
            }
            "Tab" if plain => {
                self.prompt_step_forward(window, cx);
                true
            }
            "Enter" if plain => {
                self.prompt_commit(window, cx);
                true
            }
            _ => false,
        }
    }

    pub(crate) fn prompt_query_changed(&mut self, cx: &mut Context<Self>) {
        if let LauncherMode::Prompt(s) = &mut self.mode {
            if s.error.is_some() {
                s.error = None;
            }
            cx.notify();
        }
    }

    pub(crate) fn render_prompt(
        &mut self,
        colours: RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let typed = self.query(cx);
        let LauncherMode::Prompt(state) = &self.mode else {
            return div().into_any_element();
        };
        let busy = state.busy;
        let error = state.error.clone();
        let hovered_primary = state.hovered_primary;
        let kind = state.kind.clone();
        let verb = kind.primary_verb(&typed);
        let card_bg = card_surface(&colours);
        let border = card_border(&colours);
        let pill_bg = pill_surface(&colours);
        let (acc_bg, acc_bd, acc_fg) = accent_badge_colors(&colours);
        let (err_bg, err_bd, err_fg) = danger_colors(&colours);
        let kind_icon = render_phosphor_mark(
            kind.mark_name(),
            16.0,
            acc_fg,
            colours.light,
            &mut self.icons,
        );

        let (badge_label, heading, step_badge, prev_pills, body_content): (
            &'static str,
            String,
            Option<String>,
            Vec<(String, String)>,
            Vec<AnyElement>,
        ) = match &kind {
            PromptKind::Quicklink { title, link, .. } => {
                let preview = if typed.trim().is_empty() {
                    link.clone()
                } else {
                    preview_quicklink_url(link, typed.trim())
                };
                (
                    "QUICKLINK",
                    title.clone(),
                    None,
                    Vec::new(),
                    vec![
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(colours.meta)
                            .child("Target preview")
                            .into_any_element(),
                        div()
                            .w_full()
                            .px(px(10.0))
                            .py(px(8.0))
                            .rounded(px(8.0))
                            .bg(pill_bg)
                            .border_1()
                            .border_color(border)
                            .shadow(card_top_specular(&colours))
                            .text_size(px(12.0))
                            .text_color(colours.text)
                            .truncate()
                            .child(preview)
                            .into_any_element(),
                    ],
                )
            }
            PromptKind::Snippet {
                title,
                fields,
                index,
                drafts,
                ..
            } => {
                let field_name = fields.get(*index).cloned().unwrap_or_default();
                let step = format!("Field {} of {}", index + 1, fields.len());
                let prev = fields
                    .iter()
                    .take(*index)
                    .enumerate()
                    .map(|(i, k)| (k.clone(), drafts.get(i).cloned().unwrap_or_default()))
                    .collect();
                let footnote = if fields.len() > 1 {
                    "Nothing is pasted until every field is answered. Tab moves forward, Shift+Tab steps back."
                } else {
                    "Nothing is pasted until you press Enter."
                };
                (
                    "SNIPPET",
                    title.clone(),
                    Some(step),
                    prev,
                    vec![
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(colours.meta)
                                    .child("Filling"),
                            )
                            .child(
                                div()
                                    .h(px(22.0))
                                    .px(px(8.0))
                                    .rounded(px(6.0))
                                    .bg(acc_bg)
                                    .border_1()
                                    .border_color(acc_bd)
                                    .flex()
                                    .items_center()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(acc_fg)
                                    .child(field_name),
                            )
                            .into_any_element(),
                        div()
                            .text_size(px(11.5))
                            .text_color(colours.meta)
                            .child(footnote)
                            .into_any_element(),
                    ],
                )
            }
            PromptKind::ScriptArgs {
                title,
                fields,
                index,
                drafts,
                ..
            } => {
                let spec = fields.get(*index);
                let arg_name = spec.map(|s| s.name.clone()).unwrap_or_default();
                let is_optional = spec.is_some_and(|s| s.optional);
                let step = format!("Argument {} of {}", index + 1, fields.len());
                let prev = fields
                    .iter()
                    .take(*index)
                    .enumerate()
                    .map(|(i, k)| (k.name.clone(), drafts.get(i).cloned().unwrap_or_default()))
                    .collect();
                let footnote = if fields.len() > 1 {
                    "Tab moves forward, Shift+Tab steps back, Escape cancels."
                } else {
                    "Press Enter to run or Escape to cancel."
                };
                (
                    "SCRIPT",
                    title.clone(),
                    Some(step),
                    prev,
                    vec![
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(colours.meta)
                                    .child("Argument"),
                            )
                            .child(
                                div()
                                    .h(px(22.0))
                                    .px(px(8.0))
                                    .rounded(px(6.0))
                                    .bg(acc_bg)
                                    .border_1()
                                    .border_color(acc_bd)
                                    .flex()
                                    .items_center()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(acc_fg)
                                    .child(arg_name),
                            )
                            .when(is_optional, |row| {
                                row.child(
                                    div()
                                        .h(px(22.0))
                                        .px(px(7.0))
                                        .rounded(px(6.0))
                                        .bg(pill_bg)
                                        .border_1()
                                        .border_color(colours.hairline_strong)
                                        .flex()
                                        .items_center()
                                        .text_size(px(11.0))
                                        .text_color(colours.meta)
                                        .child("Optional"),
                                )
                            })
                            .into_any_element(),
                        div()
                            .text_size(px(11.5))
                            .text_color(colours.meta)
                            .child(footnote)
                            .into_any_element(),
                    ],
                )
            }
            PromptKind::RenameFile { row, parent } => {
                let target_preview = if typed.trim().is_empty() {
                    row.target.clone()
                } else if parent.is_empty() {
                    typed.trim().to_string()
                } else {
                    Path::new(parent)
                        .join(typed.trim())
                        .to_string_lossy()
                        .into_owned()
                };
                (
                    "RENAME",
                    row.title.clone(),
                    None,
                    Vec::new(),
                    vec![
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(colours.meta)
                            .child("New path")
                            .into_any_element(),
                        div()
                            .w_full()
                            .px(px(10.0))
                            .py(px(8.0))
                            .rounded(px(8.0))
                            .bg(pill_bg)
                            .border_1()
                            .border_color(border)
                            .shadow(card_top_specular(&colours))
                            .text_size(px(12.0))
                            .text_color(colours.text)
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis_start()
                            .child(target_preview)
                            .into_any_element(),
                    ],
                )
            }
            PromptKind::SetAlias { row, had_alias } => {
                let trimmed = typed.trim().to_ascii_lowercase();
                let hint = if trimmed.is_empty() && *had_alias {
                    format!(
                        "Press Enter with an empty field to remove the alias from {}.",
                        row.title
                    )
                } else if trimmed.is_empty() {
                    format!(
                        "Give {} a short keyword so typing it jumps straight to the top.",
                        row.title
                    )
                } else {
                    format!("Typing \"{trimmed}\" will jump directly to {}.", row.title)
                };
                (
                    "ALIAS",
                    row.title.clone(),
                    None,
                    Vec::new(),
                    vec![div()
                        .text_size(px(12.5))
                        .text_color(colours.meta)
                        .child(hint)
                        .into_any_element()],
                )
            }
        };

        let chin_left = if busy {
            "Working...".to_string()
        } else {
            format!("{} \u{b7} {}", kind.crumb_label(), heading)
        };

        let primary_btn = div()
            .id("wave4c-prompt-primary")
            .h(px(26.0))
            .px(px(6.0))
            .rounded(px(6.0))
            .bg(if hovered_primary {
                subtle_row_hover(&colours)
            } else {
                hsla(0.0, 0.0, 0.0, 0.0)
            })
            .cursor_pointer()
            .flex()
            .items_center()
            .gap(px(6.0))
            .on_hover(cx.listener(|view, over: &bool, _, cx| {
                guard("hover wave4c prompt primary", || {
                    if let LauncherMode::Prompt(s) = &mut view.mode {
                        s.hovered_primary = *over;
                        cx.notify();
                    }
                })
            }))
            .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                guard("click wave4c prompt primary", || {
                    view.prompt_commit(window, cx);
                })
            }))
            .child(
                div()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(colours.text)
                    .child(verb),
            )
            .child(keycaps(&["Enter"], colours, false))
            .into_any_element();

        div()
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .w_full()
                    .px(px(18.0))
                    .py(px(16.0))
                    .flex()
                    .flex_col()
                    .justify_center()
                    .child(
                        div()
                            .w_full()
                            .p(px(16.0))
                            .rounded(px(12.0))
                            .bg(card_bg)
                            .border_1()
                            .border_color(border)
                            .shadow(card_top_specular(&colours))
                            .flex()
                            .flex_col()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(8.0))
                                            .min_w_0()
                                            .children(kind_icon)
                                            .child(
                                                div()
                                                    .flex_none()
                                                    .h(px(22.0))
                                                    .px(px(8.0))
                                                    .rounded(px(6.0))
                                                    .bg(acc_bg)
                                                    .border_1()
                                                    .border_color(acc_bd)
                                                    .flex()
                                                    .items_center()
                                                    .text_size(px(10.5))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(acc_fg)
                                                    .child(badge_label),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(14.5))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(colours.text)
                                                    .truncate()
                                                    .child(heading),
                                            ),
                                    )
                                    .when_some(step_badge, |row, step| {
                                        row.child(
                                            div()
                                                .flex_none()
                                                .h(px(22.0))
                                                .px(px(8.0))
                                                .rounded(px(6.0))
                                                .bg(pill_bg)
                                                .border_1()
                                                .border_color(colours.hairline_strong)
                                                .flex()
                                                .items_center()
                                                .text_size(px(11.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(colours.meta)
                                                .child(step),
                                        )
                                    }),
                            )
                            .children(body_content)
                            .when(!prev_pills.is_empty(), |col| {
                                col.child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .gap(px(6.0))
                                        .pt(px(2.0))
                                        .children(prev_pills.into_iter().map(|(k, v)| {
                                            div()
                                                .px(px(8.0))
                                                .py(px(3.0))
                                                .rounded(px(6.0))
                                                .bg(pill_bg)
                                                .border_1()
                                                .border_color(colours.hairline)
                                                .flex()
                                                .items_center()
                                                .gap(px(5.0))
                                                .text_size(px(11.5))
                                                .child(
                                                    div()
                                                        .text_color(colours.meta)
                                                        .child(format!("{k}:")),
                                                )
                                                .child(
                                                    div()
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(colours.text)
                                                        .child(if v.is_empty() {
                                                            "(empty)".to_string()
                                                        } else {
                                                            v
                                                        }),
                                                )
                                        })),
                                )
                            })
                            .when_some(error, |col, err| {
                                col.child(
                                    div()
                                        .px(px(10.0))
                                        .py(px(7.0))
                                        .rounded(px(7.0))
                                        .bg(err_bg)
                                        .border_1()
                                        .border_color(err_bd)
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(err_fg)
                                        .child(err),
                                )
                            }),
                    ),
            )
            .child(wave4c_chin(chin_left, false, vec![primary_btn], &colours))
            .into_any_element()
    }

    pub(crate) fn start_script_run(
        &mut self,
        path: String,
        title: String,
        args: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.leave_current_mode(window, cx);
        self.panel = None;
        self.not_drawn = None;
        self.status.clear();
        self.undo = None;
        self.undo_selection = None;
        let launch_gen = self.next_wave4c_gen();
        let state = ScriptOutputState {
            path: path.clone(),
            args: args.clone(),
            job: None,
            title,
            running: true,
            cancelling: false,
            stdout: String::new(),
            stderr: String::new(),
            code: None,
            ended: Ended::Finished,
            truncated: false,
            took_ms: 0,
            launch_gen,
            stdout_scroll: ScrollHandle::new(),
            stderr_scroll: ScrollHandle::new(),
            hovered_action: None,
        };
        self.mode = LauncherMode::ScriptOutput(state);
        self.field.update(cx, |field, cx| {
            field.set_value("", window, cx);
        });
        window.focus(&self.card_focus, cx);
        let answer = self.brain.run_script(path, args);
        cx.spawn(async move |view, cx| {
            polled("run script", async move {
                let res = answer.await;
                let _ = view.update(cx, |view, cx| {
                    let same = matches!(
                        &view.mode,
                        LauncherMode::ScriptOutput(s) if s.launch_gen == launch_gen
                    );
                    if !same {
                        if let Ok(job) = res {
                            view.brain.cancel_script(job);
                        }
                        return;
                    }
                    match res {
                        Ok(job) => {
                            let early = view
                                .early_script_done
                                .iter()
                                .position(|f| f.job == job)
                                .and_then(|pos| view.early_script_done.remove(pos));
                            if let LauncherMode::ScriptOutput(s) = &mut view.mode {
                                s.job = Some(job.clone());
                                if s.cancelling && early.is_none() {
                                    view.brain.cancel_script(job);
                                }
                            }
                            if let Some(fin) = early {
                                view.apply_script_finished(fin);
                            }
                        }
                        Err(why) => {
                            if let LauncherMode::ScriptOutput(s) = &mut view.mode {
                                s.running = false;
                                s.cancelling = false;
                                s.stderr = why;
                                s.code = None;
                                s.ended = Ended::Finished;
                            }
                        }
                    }
                    cx.notify();
                });
            })
            .await
        })
        .detach();
        self.settle(cx);
        cx.notify();
    }

    fn apply_script_finished(&mut self, fin: ScriptFinished) {
        if let LauncherMode::ScriptOutput(s) = &mut self.mode {
            if s.job.as_deref() == Some(fin.job.as_str()) {
                s.running = false;
                s.cancelling = false;
                s.stdout = fin.stdout;
                s.stderr = fin.stderr;
                s.code = fin.code;
                s.ended = fin.ended;
                s.truncated = fin.truncated;
                s.took_ms = fin.took_ms;
            }
        }
    }

    pub fn script_done_event(&mut self, fin: ScriptFinished, cx: &mut Context<Self>) {
        if let LauncherMode::ScriptOutput(s) = &self.mode {
            if s.job.as_deref() == Some(fin.job.as_str()) {
                self.apply_script_finished(fin);
                cx.notify();
                return;
            }
        }
        if self.early_script_done.len() >= EARLY_SCRIPT_DONE_CAP {
            self.early_script_done.pop_front();
        }
        self.early_script_done.push_back(fin);
    }

    pub(crate) fn script_output_stop_or_exit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        enum StopAction {
            Cancel(Option<String>),
            Exit,
        }
        let action = match &mut self.mode {
            LauncherMode::ScriptOutput(s) if s.running && !s.cancelling => {
                s.cancelling = true;
                StopAction::Cancel(s.job.clone())
            }
            LauncherMode::ScriptOutput(_) => StopAction::Exit,
            _ => return,
        };
        match action {
            StopAction::Cancel(Some(job)) => {
                self.brain.cancel_script(job);
                cx.notify();
            }
            StopAction::Cancel(None) => {
                cx.notify();
            }
            StopAction::Exit => {
                self.exit_subview_to_root(window, cx);
            }
        }
    }

    pub(crate) fn script_output_copy(&mut self, cx: &mut Context<Self>) {
        let text = match &self.mode {
            LauncherMode::ScriptOutput(s) => {
                let has_out = !s.stdout.trim().is_empty();
                let has_err = !s.stderr.trim().is_empty();
                match (has_out, has_err) {
                    (true, true) => format!("{}\n\n--- stderr ---\n{}", s.stdout, s.stderr),
                    (true, false) => s.stdout.clone(),
                    (false, true) => s.stderr.clone(),
                    (false, false) => {
                        self.status = "Nothing to copy.".to_string();
                        cx.notify();
                        return;
                    }
                }
            }
            _ => return,
        };
        let answer = self.brain.copy_text(text);
        cx.spawn(async move |view, cx| {
            polled("copy script output", async move {
                let res = answer.await;
                let _ = view.update(cx, |view, cx| {
                    view.status = match res {
                        Ok(()) => "Copied script output.".to_string(),
                        Err(why) => footer::sentence(&why),
                    };
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    pub(crate) fn script_output_key(
        &mut self,
        input: &KeyInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let ctrl_only = input.ctrl && !input.alt && !input.shift && !input.meta;
        let plain = !input.ctrl && !input.alt && !input.shift && !input.meta;
        match input.key.as_str() {
            "Escape" => {
                self.script_output_stop_or_exit(window, cx);
                true
            }
            "c" | "C" if ctrl_only => {
                self.script_output_copy(cx);
                true
            }
            "r" | "R" if ctrl_only => {
                let rerun = match &self.mode {
                    LauncherMode::ScriptOutput(s) if !s.running => {
                        Some((s.path.clone(), s.title.clone(), s.args.clone()))
                    }
                    _ => None,
                };
                if let Some((path, title, args)) = rerun {
                    self.start_script_run(path, title, args, window, cx);
                }
                true
            }
            key if plain
                && matches!(
                    key,
                    "Down" | "ArrowDown" | "Up" | "ArrowUp" | "PageDown" | "PageUp" | "Home" | "End"
                ) =>
            {
                if let LauncherMode::ScriptOutput(s) = &self.mode {
                    let has_out = !s.stdout.trim().is_empty();
                    let has_err = !s.stderr.trim().is_empty();
                    let target = if has_out {
                        Some(&s.stdout_scroll)
                    } else if has_err {
                        Some(&s.stderr_scroll)
                    } else {
                        None
                    };
                    if let Some(handle) = target {
                        match key {
                            "Down" | "ArrowDown" => scroll_by_delta(handle, 48.0),
                            "Up" | "ArrowUp" => scroll_by_delta(handle, -48.0),
                            "PageDown" => scroll_by_delta(handle, 200.0),
                            "PageUp" => scroll_by_delta(handle, -200.0),
                            "Home" => handle.set_offset(point(px(0.0), px(0.0))),
                            "End" => {
                                let max_y = f32::from(handle.max_offset().y).max(0.0);
                                handle.set_offset(point(px(0.0), px(-max_y)));
                            }
                            _ => {}
                        }
                        cx.notify();
                    }
                }
                true
            }
            _ => false,
        }
    }

    pub(crate) fn render_script_output(
        &mut self,
        colours: RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let LauncherMode::ScriptOutput(s) = &self.mode else {
            return div().into_any_element();
        };
        let path = s.path.clone();
        let running = s.running;
        let cancelling = s.cancelling;
        let stdout = s.stdout.clone();
        let stderr = s.stderr.clone();
        let code = s.code;
        let ended = s.ended;
        let truncated = s.truncated;
        let took_ms = s.took_ms;
        let stdout_scroll = s.stdout_scroll.clone();
        let stderr_scroll = s.stderr_scroll.clone();
        let hovered_action = s.hovered_action;

        let card_bg = card_surface(&colours);
        let border = card_border(&colours);
        let pill_bg = pill_surface(&colours);
        let (acc_bg, acc_bd, acc_fg) = accent_badge_colors(&colours);
        let (ok_bg, ok_bd, ok_fg) = success_colors(&colours);
        let (warn_bg, warn_bd, warn_fg) = warning_colors(&colours);
        let (err_bg, err_bd, err_fg) = danger_colors(&colours);
        let err_hover = danger_hover_bg(&colours);

        let (pill_label, headline, badge_bg, badge_bd, badge_fg) = if running {
            if cancelling {
                (
                    "STOPPING",
                    "Stopping script process. Press Escape again to leave.".to_string(),
                    warn_bg,
                    warn_bd,
                    warn_fg,
                )
            } else {
                (
                    "RUNNING",
                    "Running script. Press Escape to stop.".to_string(),
                    acc_bg,
                    acc_bd,
                    acc_fg,
                )
            }
        } else {
            match ended {
                Ended::Cancelled => (
                    "STOPPED",
                    "Stopped before completion.".to_string(),
                    pill_bg,
                    colours.hairline_strong,
                    colours.meta,
                ),
                Ended::TimedOut => (
                    "TIMED OUT",
                    "Ran too long and was stopped.".to_string(),
                    warn_bg,
                    warn_bd,
                    warn_fg,
                ),
                Ended::Started => (
                    "ELEVATED",
                    "Started in an elevated Windows process.".to_string(),
                    acc_bg,
                    acc_bd,
                    acc_fg,
                ),
                Ended::Finished => match code {
                    Some(0) => (
                        "FINISHED",
                        "Finished cleanly.".to_string(),
                        ok_bg,
                        ok_bd,
                        ok_fg,
                    ),
                    Some(n) => (
                        "FAILED",
                        format!("Exited with code {n}."),
                        err_bg,
                        err_bd,
                        err_fg,
                    ),
                    None => (
                        "FAILED",
                        "Could not start script.".to_string(),
                        err_bg,
                        err_bd,
                        err_fg,
                    ),
                },
            }
        };

        let has_stdout = !stdout.trim().is_empty();
        let has_stderr = !stderr.trim().is_empty();
        let show_elevated = !running && ended == Ended::Started && !has_stdout && !has_stderr;
        let show_quiet = !running && ended != Ended::Started && !has_stdout && !has_stderr;
        let can_copy = has_stdout || has_stderr;
        let err_lower = stderr.to_ascii_lowercase();
        let needs_script_settings = !running
            && ended == Ended::Finished
            && code.is_none()
            && (err_lower.contains("administrator")
                || err_lower.contains("settings")
                || err_lower.contains("approved")
                || err_lower.contains("allow"));
        let script_name = basename_of(&path);
        let chin_emph = !self.status.is_empty();
        let chin_status = if !self.status.is_empty() {
            self.status.clone()
        } else if running {
            format!("Running \u{b7} {script_name}")
        } else if ended == Ended::Started {
            format!("Elevated \u{b7} {script_name}")
        } else if let Some(c) = code {
            format!("Exit code {c} \u{b7} {script_name}")
        } else {
            script_name
        };

        let clock_icon = render_phosphor_mark("Clock", 11.0, colours.meta, colours.light, &mut self.icons);
        let stdout_icon = render_phosphor_mark("Terminal", 12.0, colours.meta, colours.light, &mut self.icons);
        let stderr_icon = render_phosphor_mark("Warning", 12.0, err_fg, colours.light, &mut self.icons);
        let elevated_body = show_elevated.then(|| {
            wave4c_empty_card(
                "Shield",
                "Running as administrator",
                "Windows isolates elevated processes, so FlashRail cannot capture live output or stop this script.",
                &colours,
                &mut self.icons,
            )
        });
        let quiet_body = show_quiet.then(|| {
            wave4c_empty_card(
                "CheckCircle",
                "It printed nothing",
                "The script completed without writing to standard output or error.",
                &colours,
                &mut self.icons,
            )
        });
        let waiting_body = (running && !has_stdout && !has_stderr).then(|| {
            wave4c_empty_card(
                "Clock",
                if cancelling {
                    "Stopping script process..."
                } else {
                    "Waiting for script output..."
                },
                "Output appears here as soon as the command finishes.",
                &colours,
                &mut self.icons,
            )
        });

        let mut right_actions: Vec<AnyElement> = Vec::new();
        if running {
            let allow_exit = cancelling;
            right_actions.push(
                div()
                    .id("wave4c-script-stop")
                    .h(px(26.0))
                    .px(px(6.0))
                    .rounded(px(6.0))
                    .bg(if hovered_action == Some(0) {
                        err_hover
                    } else {
                        hsla(0.0, 0.0, 0.0, 0.0)
                    })
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .on_hover(cx.listener(|view, over: &bool, _, cx| {
                        guard("hover stop script", || {
                            if let LauncherMode::ScriptOutput(s) = &mut view.mode {
                                if *over {
                                    s.hovered_action = Some(0);
                                } else if s.hovered_action == Some(0) {
                                    s.hovered_action = None;
                                }
                                cx.notify();
                            }
                        })
                    }))
                    .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                        guard("click stop script", || {
                            if allow_exit {
                                view.script_output_stop_or_exit(window, cx);
                            } else if matches!(
                                &view.mode,
                                LauncherMode::ScriptOutput(s) if s.running && !s.cancelling
                            ) {
                                view.script_output_stop_or_exit(window, cx);
                            }
                        })
                    }))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(err_fg)
                            .child(if cancelling { "Leave" } else { "Stop" }),
                    )
                    .child(keycaps(&["Esc"], colours, false))
                    .into_any_element(),
            );
        }
        if needs_script_settings {
            right_actions.push(
                div()
                    .id("wave4c-script-settings")
                    .h(px(26.0))
                    .px(px(6.0))
                    .rounded(px(6.0))
                    .bg(if hovered_action == Some(3) {
                        subtle_row_hover(&colours)
                    } else {
                        hsla(0.0, 0.0, 0.0, 0.0)
                    })
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .on_hover(cx.listener(|view, over: &bool, _, cx| {
                        guard("hover script settings", || {
                            if let LauncherMode::ScriptOutput(s) = &mut view.mode {
                                if *over {
                                    s.hovered_action = Some(3);
                                } else if s.hovered_action == Some(3) {
                                    s.hovered_action = None;
                                }
                                cx.notify();
                            }
                        })
                    }))
                    .on_click(cx.listener(|view, _: &ClickEvent, _, _| {
                        guard("click script settings", || {
                            view.brain.open_settings(Some("scripts".to_string()));
                        })
                    }))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(colours.text)
                            .child("Open Script Settings"),
                    )
                    .into_any_element(),
            );
        }
        if !running && can_copy {
            right_actions.push(
                div()
                    .id("wave4c-script-copy")
                    .h(px(26.0))
                    .px(px(6.0))
                    .rounded(px(6.0))
                    .bg(if hovered_action == Some(1) {
                        subtle_row_hover(&colours)
                    } else {
                        hsla(0.0, 0.0, 0.0, 0.0)
                    })
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .on_hover(cx.listener(|view, over: &bool, _, cx| {
                        guard("hover copy script output", || {
                            if let LauncherMode::ScriptOutput(s) = &mut view.mode {
                                if *over {
                                    s.hovered_action = Some(1);
                                } else if s.hovered_action == Some(1) {
                                    s.hovered_action = None;
                                }
                                cx.notify();
                            }
                        })
                    }))
                    .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                        guard("click copy script output", || {
                            view.script_output_copy(cx);
                        })
                    }))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(colours.text)
                            .child("Copy"),
                    )
                    .child(keycaps(&["Ctrl", "C"], colours, false))
                    .into_any_element(),
            );
        }
        if !running {
            right_actions.push(
                div()
                    .id("wave4c-script-rerun")
                    .h(px(26.0))
                    .px(px(6.0))
                    .rounded(px(6.0))
                    .bg(if hovered_action == Some(2) {
                        subtle_row_hover(&colours)
                    } else {
                        hsla(0.0, 0.0, 0.0, 0.0)
                    })
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .on_hover(cx.listener(|view, over: &bool, _, cx| {
                        guard("hover rerun script", || {
                            if let LauncherMode::ScriptOutput(s) = &mut view.mode {
                                if *over {
                                    s.hovered_action = Some(2);
                                } else if s.hovered_action == Some(2) {
                                    s.hovered_action = None;
                                }
                                cx.notify();
                            }
                        })
                    }))
                    .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                        guard("click rerun script", || {
                            let rerun = match &view.mode {
                                LauncherMode::ScriptOutput(s) if !s.running => {
                                    Some((s.path.clone(), s.title.clone(), s.args.clone()))
                                }
                                _ => None,
                            };
                            if let Some((p, t, a)) = rerun {
                                view.start_script_run(p, t, a, window, cx);
                            }
                        })
                    }))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(colours.text)
                            .child("Run Again"),
                    )
                    .child(keycaps(&["Ctrl", "R"], colours, false))
                    .into_any_element(),
            );
        }

        div()
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .w_full()
                    .px(px(16.0))
                    .py(px(12.0))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .min_w_0()
                                    .child(
                                        div()
                                            .flex_none()
                                            .h(px(22.0))
                                            .px(px(8.0))
                                            .rounded(px(6.0))
                                            .bg(badge_bg)
                                            .border_1()
                                            .border_color(badge_bd)
                                            .flex()
                                            .items_center()
                                            .text_size(px(10.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(badge_fg)
                                            .child(pill_label),
                                    )
                                    .child(
                                        div()
                                            .min_w_0()
                                            .text_size(px(12.5))
                                            .text_color(colours.text)
                                            .truncate()
                                            .child(headline),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .when(truncated, |row| {
                                        row.child(
                                            div()
                                                .h(px(22.0))
                                                .px(px(8.0))
                                                .rounded(px(6.0))
                                                .bg(warn_bg)
                                                .border_1()
                                                .border_color(warn_bd)
                                                .flex()
                                                .items_center()
                                                .text_size(px(10.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(warn_fg)
                                                .child("Truncated"),
                                        )
                                    })
                                    .when(!running && took_ms > 0, |row| {
                                        row.child(
                                            div()
                                                .h(px(22.0))
                                                .px(px(8.0))
                                                .rounded(px(6.0))
                                                .bg(card_bg)
                                                .border_1()
                                                .border_color(border)
                                                .flex()
                                                .items_center()
                                                .gap(px(5.0))
                                                .children(clock_icon)
                                                .child(
                                                    div()
                                                        .text_size(px(11.0))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(colours.meta)
                                                        .child(format_duration_ms(took_ms)),
                                                ),
                                        )
                                    }),
                            ),
                    )
                    .when(has_stdout, |col| {
                        col.child(
                            div()
                                .flex_1()
                                .min_h(px(0.0))
                                .w_full()
                                .rounded(px(9.0))
                                .bg(card_bg)
                                .border_1()
                                .border_color(border)
                                .shadow(card_top_specular(&colours))
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .flex_none()
                                        .px(px(11.0))
                                        .py(px(5.5))
                                        .border_b_1()
                                        .border_color(colours.hairline)
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .children(stdout_icon)
                                        .child(
                                            div()
                                                .text_size(px(10.5))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(colours.meta)
                                                .child("STDOUT"),
                                        ),
                                )
                                .child(
                                    div()
                                        .id("wave4c-script-stdout")
                                        .track_scroll(&stdout_scroll)
                                        .flex_1()
                                        .min_h(px(0.0))
                                        .overflow_y_scroll()
                                        .px(px(11.0))
                                        .py(px(8.0))
                                        .font_family("Consolas")
                                        .text_size(px(12.0))
                                        .line_height(px(18.0))
                                        .text_color(colours.text)
                                        .child(stdout),
                                ),
                        )
                    })
                    .when(has_stderr, |col| {
                        col.child(
                            div()
                                .flex_1()
                                .min_h(px(0.0))
                                .w_full()
                                .rounded(px(9.0))
                                .bg(err_bg)
                                .border_1()
                                .border_color(err_bd)
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .flex_none()
                                        .px(px(11.0))
                                        .py(px(5.5))
                                        .border_b_1()
                                        .border_color(err_bd)
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .children(stderr_icon)
                                        .child(
                                            div()
                                                .text_size(px(10.5))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(err_fg)
                                                .child("STDERR"),
                                        ),
                                )
                                .child(
                                    div()
                                        .id("wave4c-script-stderr")
                                        .track_scroll(&stderr_scroll)
                                        .flex_1()
                                        .min_h(px(0.0))
                                        .overflow_y_scroll()
                                        .px(px(11.0))
                                        .py(px(8.0))
                                        .font_family("Consolas")
                                        .text_size(px(12.0))
                                        .line_height(px(18.0))
                                        .text_color(err_fg)
                                        .child(stderr),
                                ),
                        )
                    })
                    .children(elevated_body)
                    .children(quiet_body)
                    .children(waiting_body),
            )
            .child(wave4c_chin(chin_status, chin_emph, right_actions, &colours))
            .into_any_element()
    }

    pub(crate) fn open_move_destination(
        &mut self,
        source_row: Row,
        return_to: ReturnTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.leave_current_mode(window, cx);
        self.panel = None;
        self.not_drawn = None;
        self.status.clear();
        self.undo = None;
        self.undo_selection = None;
        let placeholder = format!("Move {} to folder...", source_row.title);
        self.mode = LauncherMode::MoveDestination(MoveDestState {
            source_row,
            return_to,
            rows: Vec::new(),
            selected: 0,
            loading: true,
            busy: false,
            error: None,
            search_gen: 0,
            move_gen: 0,
            pending_enter: None,
            window: Some(window.window_handle()),
            scroll: ScrollHandle::new(),
            hovered_row: None,
            hovered_cta: false,
        });
        self.field.update(cx, |field, cx| {
            field.set_value("", window, cx);
            field.set_placeholder(placeholder, window, cx);
            field.focus(window, cx);
        });
        self.move_destination_search(cx);
        self.settle(cx);
        cx.notify();
    }

    pub(crate) fn move_destination_query_changed(&mut self, cx: &mut Context<Self>) {
        self.move_destination_search(cx);
    }

    fn move_destination_search(&mut self, cx: &mut Context<Self>) {
        let query = self.query(cx);
        let search_gen = self.next_wave4c_gen();
        let (source, weak_win) = match &mut self.mode {
            LauncherMode::MoveDestination(s) => {
                s.search_gen = search_gen;
                s.loading = true;
                s.pending_enter = None;
                s.error = None;
                (s.source_row.target.clone(), s.window)
            }
            _ => return,
        };
        let answer = self.brain.search_destinations(query, source);
        cx.spawn(async move |view, cx| {
            polled("search move destinations", async move {
                let res = answer.await;
                let commit_now = view
                    .update(cx, |view, cx| {
                        let LauncherMode::MoveDestination(s) = &mut view.mode else {
                            return false;
                        };
                        if s.search_gen != search_gen {
                            return false;
                        }
                        s.loading = false;
                        let should_commit = match res {
                            Ok(rows) => {
                                s.rows = rows;
                                s.selected = 0;
                                s.scroll.set_offset(point(px(0.0), px(0.0)));
                                s.pending_enter.take() == Some(search_gen) && !s.rows.is_empty()
                            }
                            Err(why) => {
                                s.rows.clear();
                                s.selected = 0;
                                s.pending_enter = None;
                                s.error = Some(footer::sentence(&why));
                                false
                            }
                        };
                        cx.notify();
                        should_commit
                    })
                    .unwrap_or(false);
                if commit_now {
                    if let Some(win) = weak_win {
                        let _ = cx.update_window(win, |_, window, cx| {
                            let _ = view.update(cx, |view, cx| {
                                view.move_destination_commit(window, cx);
                            });
                        });
                    }
                }
            })
            .await
        })
        .detach();
    }

    pub(crate) fn move_destination_commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next_gen = self.next_wave4c_gen();
        let (source_row, dest_path, return_to, move_gen) = match &mut self.mode {
            LauncherMode::MoveDestination(s) => {
                if s.busy {
                    return;
                }
                if s.loading {
                    s.pending_enter = Some(s.search_gen);
                    return;
                }
                let Some(dest) = s.rows.get(s.selected) else {
                    return;
                };
                s.busy = true;
                s.error = None;
                s.pending_enter = None;
                s.move_gen = next_gen;
                (
                    s.source_row.clone(),
                    dest.target.clone(),
                    s.return_to.clone(),
                    s.move_gen,
                )
            }
            _ => return,
        };
        let weak_win = window.window_handle();
        let row_id = source_row.id.clone();
        let moved_target = Path::new(&dest_path)
            .join(&source_row.title)
            .to_string_lossy()
            .into_owned();
        let answer = self.brain.run_action_with_arg(
            "flashrail.file.move".to_string(),
            source_row,
            Some(dest_path),
        );
        cx.spawn(async move |view, cx| {
            polled("move file to folder", async move {
                let res = answer.await;
                let _ = cx.update_window(weak_win, |_, window, cx| {
                    let _ = view.update(cx, |view, cx| {
                        if !matches!(
                            &view.mode,
                            LauncherMode::MoveDestination(s) if s.move_gen == move_gen
                        ) {
                            return;
                        }
                        match res {
                            Ok((msg, undo)) => {
                                let (final_msg, undo_pair) = if let Some(uid) = undo {
                                    (footer::with_undo(&msg), Some((uid, String::new())))
                                } else {
                                    (msg, None)
                                };
                                let prev_selection = match (&return_to, undo) {
                                    (ReturnTarget::Selection(objs), Some(uid)) => {
                                        Some((uid, objs.clone()))
                                    }
                                    _ => None,
                                };
                                let next_target = update_selection_object_path(
                                    return_to,
                                    &row_id,
                                    None,
                                    moved_target,
                                );
                                view.return_from_inline(
                                    next_target,
                                    Some(final_msg),
                                    undo_pair,
                                    window,
                                    cx,
                                );
                                if let Some(prev) = prev_selection {
                                    view.undo_selection = Some(prev);
                                }
                            }
                            Err(why) => {
                                if let LauncherMode::MoveDestination(s) = &mut view.mode {
                                    s.busy = false;
                                    s.error = Some(footer::sentence(&why));
                                }
                            }
                        }
                        cx.notify();
                    });
                });
            })
            .await
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn move_destination_key(
        &mut self,
        input: &KeyInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let plain = !input.ctrl && !input.alt && !input.shift && !input.meta;
        if plain && matches!(input.key.as_str(), "Home" | "End") && !self.query(cx).is_empty() {
            return false;
        }
        match input.key.as_str() {
            "Escape" => {
                if matches!(&self.mode, LauncherMode::MoveDestination(s) if s.busy) {
                    return true;
                }
                if !self.query(cx).is_empty() {
                    self.field.update(cx, |field, cx| {
                        field.set_value("", window, cx);
                    });
                    self.move_destination_search(cx);
                    return true;
                }
                let target = match &self.mode {
                    LauncherMode::MoveDestination(s) => s.return_to.clone(),
                    _ => ReturnTarget::Root,
                };
                self.return_from_inline(target, None, None, window, cx);
                true
            }
            "Enter" if plain => {
                self.move_destination_commit(window, cx);
                true
            }
            key if plain
                && matches!(
                    key,
                    "Down" | "ArrowDown" | "Up" | "ArrowUp" | "PageDown" | "PageUp" | "Home" | "End"
                )
                || matches!(
                    self.keys.navigation.get(&input.chord),
                    Some(
                        Move::Next
                            | Move::Previous
                            | Move::PageDown
                            | Move::PageUp
                            | Move::First
                            | Move::Last
                    )
                ) =>
            {
                let nav = self.keys.navigation.get(&input.chord).copied();
                if let LauncherMode::MoveDestination(s) = &mut self.mode {
                    s.pending_enter = None;
                    if s.rows.is_empty() {
                        return true;
                    }
                    let last = s.rows.len() - 1;
                    s.selected = match (input.key.as_str(), nav) {
                        ("Down" | "ArrowDown", _) | (_, Some(Move::Next)) => {
                            (s.selected + 1).min(last)
                        }
                        ("Up" | "ArrowUp", _) | (_, Some(Move::Previous)) => {
                            s.selected.saturating_sub(1)
                        }
                        ("PageDown", _) | (_, Some(Move::PageDown)) => (s.selected + 6).min(last),
                        ("PageUp", _) | (_, Some(Move::PageUp)) => s.selected.saturating_sub(6),
                        ("Home", _) | (_, Some(Move::First)) => 0,
                        ("End", _) | (_, Some(Move::Last)) => last,
                        _ => s.selected,
                    };
                    scroll_row_into_view(&s.scroll, s.selected, ROW_HEIGHT + 2.0);
                    cx.notify();
                }
                true
            }
            _ => false,
        }
    }

    pub(crate) fn render_move_destination(
        &mut self,
        colours: RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let LauncherMode::MoveDestination(s) = &self.mode else {
            return div().into_any_element();
        };
        let source_title = s.source_row.title.clone();
        let rows = s.rows.clone();
        let selected = s.selected;
        let loading = s.loading;
        let busy = s.busy;
        let error = s.error.clone();
        let scroll = s.scroll.clone();
        let hovered_row = s.hovered_row;
        let hovered_cta = s.hovered_cta;
        let (err_bg, err_bd, err_fg) = danger_colors(&colours);

        let body: AnyElement = if rows.is_empty() {
            wave4c_empty_inline(
                if loading { "Clock" } else { "Folder" },
                if loading {
                    "Finding destination folders..."
                } else {
                    "No matching folders found."
                },
                &colours,
                &mut self.icons,
            )
        } else {
            let mut row_els: Vec<AnyElement> = Vec::with_capacity(rows.len());
            for (i, row) in rows.iter().enumerate() {
                let is_sel = i == selected;
                let is_hov = hovered_row == Some(i) && !is_sel;
                let bg = if is_sel {
                    colours.selected
                } else if is_hov {
                    subtle_row_hover(&colours)
                } else {
                    hsla(0.0, 0.0, 0.0, 0.0)
                };
                let sec = row_secondary_ink(is_sel, &colours);
                let tile = wave4c_tile("Folder", &colours, &mut self.icons);
                row_els.push(
                    div()
                        .id(("wave4c-dest-row", i))
                        .h(px(ROW_HEIGHT))
                        .w_full()
                        .px(px(10.0))
                        .rounded(px(8.0))
                        .bg(bg)
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.0))
                        .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                            guard("hover move dest row", || {
                                if let LauncherMode::MoveDestination(st) = &mut view.mode {
                                    if *over {
                                        st.hovered_row = Some(i);
                                    } else if st.hovered_row == Some(i) {
                                        st.hovered_row = None;
                                    }
                                    cx.notify();
                                }
                            })
                        }))
                        .on_click(cx.listener(move |view, ev: &ClickEvent, window, cx| {
                            guard("click move dest row", || {
                                if let LauncherMode::MoveDestination(st) = &mut view.mode {
                                    st.selected = i;
                                    st.pending_enter = None;
                                }
                                if ev.click_count() >= 2 {
                                    view.move_destination_commit(window, cx);
                                } else {
                                    cx.notify();
                                }
                            })
                        }))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(10.0))
                                .child(tile)
                                .child(
                                    div()
                                        .min_w_0()
                                        .flex_1()
                                        .flex()
                                        .items_baseline()
                                        .gap(px(8.0))
                                        .child(
                                            div()
                                                .flex_none()
                                                .text_size(px(13.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(colours.text)
                                                .child(row.title.clone()),
                                        )
                                        .child(
                                            div()
                                                .min_w_0()
                                                .flex_1()
                                                .text_size(px(12.0))
                                                .text_color(sec)
                                                .overflow_hidden()
                                                .whitespace_nowrap()
                                                .text_ellipsis_start()
                                                .child(row.target.clone()),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(11.5))
                                .text_color(sec)
                                .child("Folder"),
                        )
                        .into_any_element(),
                );
            }
            div()
                .id("wave4c-move-dest-list")
                .track_scroll(&scroll)
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .overflow_y_scroll()
                .px(px(10.0))
                .py(px(LIST_PAD_Y))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .children(row_els)
                .into_any_element()
        };

        let chin_left = if busy {
            format!("Moving {source_title}...")
        } else {
            format!("Move {source_title} \u{b7} {} folders", rows.len())
        };
        let mut right_actions = Vec::new();
        if !rows.is_empty() {
            right_actions.push(
                div()
                    .id("wave4c-move-cta")
                    .h(px(26.0))
                    .px(px(6.0))
                    .rounded(px(6.0))
                    .bg(if hovered_cta {
                        subtle_row_hover(&colours)
                    } else {
                        hsla(0.0, 0.0, 0.0, 0.0)
                    })
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .on_hover(cx.listener(|view, over: &bool, _, cx| {
                        guard("hover move cta", || {
                            if let LauncherMode::MoveDestination(st) = &mut view.mode {
                                st.hovered_cta = *over;
                                cx.notify();
                            }
                        })
                    }))
                    .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                        guard("click move cta", || {
                            view.move_destination_commit(window, cx);
                        })
                    }))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(colours.text)
                            .child("Move Here"),
                    )
                    .child(keycaps(&["Enter"], colours, false))
                    .into_any_element(),
            );
        }

        div()
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .flex()
            .flex_col()
            .when_some(error, |col, err| {
                col.child(
                    div()
                        .flex_none()
                        .mx(px(14.0))
                        .mt(px(8.0))
                        .px(px(10.0))
                        .py(px(6.0))
                        .rounded(px(7.0))
                        .bg(err_bg)
                        .border_1()
                        .border_color(err_bd)
                        .text_size(px(12.0))
                        .text_color(err_fg)
                        .child(err),
                )
            })
            .child(body)
            .child(wave4c_chin(chin_left, false, right_actions, &colours))
            .into_any_element()
    }

    pub(crate) fn open_layout_picker(
        &mut self,
        target_row: Row,
        return_to: ReturnTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.leave_current_mode(window, cx);
        self.panel = None;
        self.not_drawn = None;
        self.status.clear();
        self.undo = None;
        self.undo_selection = None;
        let placeholder = format!("Place {} in layout...", target_row.title);
        self.mode = LauncherMode::LayoutPicker(LayoutPickerState {
            target_row,
            return_to,
            all_layouts: Vec::new(),
            filtered: Vec::new(),
            selected: 0,
            loading: true,
            busy: false,
            error: None,
            load_gen: 0,
            apply_gen: 0,
            pending_enter: None,
            window: Some(window.window_handle()),
            scroll: ScrollHandle::new(),
            hovered_row: None,
            hovered_cta: false,
        });
        self.field.update(cx, |field, cx| {
            field.set_value("", window, cx);
            field.set_placeholder(placeholder, window, cx);
            field.focus(window, cx);
        });
        self.layout_picker_refresh(cx);
        self.settle(cx);
        cx.notify();
    }

    pub(crate) fn layout_picker_refresh(&mut self, cx: &mut Context<Self>) {
        let load_gen = self.next_wave4c_gen();
        let weak_win = match &mut self.mode {
            LauncherMode::LayoutPicker(s) => {
                s.load_gen = load_gen;
                s.loading = true;
                s.window
            }
            _ => return,
        };
        let answer = self.brain.window_layouts();
        cx.spawn(async move |view, cx| {
            polled("load window layouts", async move {
                let layouts = answer.await;
                let commit_now = view
                    .update(cx, |view, cx| {
                        let query = view.query(cx);
                        let LauncherMode::LayoutPicker(s) = &mut view.mode else {
                            return false;
                        };
                        if s.load_gen != load_gen {
                            return false;
                        }
                        s.loading = false;
                        s.all_layouts = layouts;
                        s.filtered = filter_layouts(&s.all_layouts, &query);
                        s.selected = 0;
                        let should_commit = s.pending_enter.take() == Some(load_gen);
                        cx.notify();
                        should_commit
                    })
                    .unwrap_or(false);
                if commit_now {
                    if let Some(win) = weak_win {
                        let _ = cx.update_window(win, |_, window, cx| {
                            let _ = view.update(cx, |view, cx| {
                                view.layout_picker_commit(window, cx);
                            });
                        });
                    }
                }
            })
            .await
        })
        .detach();
    }

    pub(crate) fn layout_picker_query_changed(&mut self, cx: &mut Context<Self>) {
        let query = self.query(cx);
        if let LauncherMode::LayoutPicker(s) = &mut self.mode {
            s.filtered = filter_layouts(&s.all_layouts, &query);
            s.selected = 0;
            s.pending_enter = None;
            s.error = None;
            s.scroll.set_offset(point(px(0.0), px(0.0)));
            cx.notify();
        }
    }

    pub(crate) fn layout_picker_commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next_gen = self.next_wave4c_gen();
        let (target_row, layout_arg, return_to, open_settings_instead, apply_gen) =
            match &mut self.mode {
                LauncherMode::LayoutPicker(s) => {
                    if s.busy {
                        return;
                    }
                    if s.loading {
                        s.pending_enter = Some(s.load_gen);
                        return;
                    }
                    if s.all_layouts.is_empty() {
                        (
                            s.target_row.clone(),
                            String::new(),
                            s.return_to.clone(),
                            true,
                            s.apply_gen,
                        )
                    } else {
                        let Some(&idx) = s.filtered.get(s.selected) else {
                            return;
                        };
                        let Some(layout) = s.all_layouts.get(idx) else {
                            return;
                        };
                        let arg = if layout.id.is_empty() {
                            layout.name.clone()
                        } else {
                            layout.id.clone()
                        };
                        s.busy = true;
                        s.error = None;
                        s.pending_enter = None;
                        s.apply_gen = next_gen;
                        (
                            s.target_row.clone(),
                            arg,
                            s.return_to.clone(),
                            false,
                            s.apply_gen,
                        )
                    }
                }
                _ => return,
            };
        if open_settings_instead {
            self.brain.open_settings(Some("layouts".to_string()));
            return;
        }
        let weak_win = window.window_handle();
        let answer = self.brain.run_action_with_arg(
            "flashrail.window.layout".to_string(),
            target_row,
            Some(layout_arg),
        );
        cx.spawn(async move |view, cx| {
            polled("place window in layout", async move {
                let res = answer.await;
                let _ = cx.update_window(weak_win, |_, window, cx| {
                    let _ = view.update(cx, |view, cx| {
                        if !matches!(
                            &view.mode,
                            LauncherMode::LayoutPicker(s) if s.apply_gen == apply_gen
                        ) {
                            return;
                        }
                        match res {
                            Ok((msg, undo)) => {
                                let (final_msg, undo_pair) = if let Some(uid) = undo {
                                    (footer::with_undo(&msg), Some((uid, String::new())))
                                } else {
                                    (msg, None)
                                };
                                match return_to {
                                    ReturnTarget::Root => {
                                        let has_undo = undo_pair.is_some();
                                        view.exit_subview_to_root_with(
                                            Some(final_msg),
                                            undo_pair,
                                            window,
                                            cx,
                                        );
                                        if !has_undo {
                                            view.hide_launcher();
                                        }
                                    }
                                    other => {
                                        view.return_from_inline(
                                            other,
                                            Some(final_msg),
                                            undo_pair,
                                            window,
                                            cx,
                                        );
                                    }
                                }
                            }
                            Err(why) => {
                                if let LauncherMode::LayoutPicker(s) = &mut view.mode {
                                    s.busy = false;
                                    s.error = Some(footer::sentence(&why));
                                }
                            }
                        }
                        cx.notify();
                    });
                });
            })
            .await
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn layout_picker_key(
        &mut self,
        input: &KeyInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let plain = !input.ctrl && !input.alt && !input.shift && !input.meta;
        if plain && matches!(input.key.as_str(), "Home" | "End") && !self.query(cx).is_empty() {
            return false;
        }
        match input.key.as_str() {
            "Escape" => {
                if matches!(&self.mode, LauncherMode::LayoutPicker(s) if s.busy) {
                    return true;
                }
                if !self.query(cx).is_empty() {
                    self.field.update(cx, |field, cx| {
                        field.set_value("", window, cx);
                    });
                    self.layout_picker_query_changed(cx);
                    return true;
                }
                let target = match &self.mode {
                    LauncherMode::LayoutPicker(s) => s.return_to.clone(),
                    _ => ReturnTarget::Root,
                };
                self.return_from_inline(target, None, None, window, cx);
                true
            }
            "Enter" if plain => {
                self.layout_picker_commit(window, cx);
                true
            }
            key if plain
                && matches!(
                    key,
                    "Down" | "ArrowDown" | "Up" | "ArrowUp" | "PageDown" | "PageUp" | "Home" | "End"
                )
                || matches!(
                    self.keys.navigation.get(&input.chord),
                    Some(
                        Move::Next
                            | Move::Previous
                            | Move::PageDown
                            | Move::PageUp
                            | Move::First
                            | Move::Last
                    )
                ) =>
            {
                let nav = self.keys.navigation.get(&input.chord).copied();
                if let LauncherMode::LayoutPicker(s) = &mut self.mode {
                    s.pending_enter = None;
                    if s.filtered.is_empty() {
                        return true;
                    }
                    let last = s.filtered.len() - 1;
                    s.selected = match (input.key.as_str(), nav) {
                        ("Down" | "ArrowDown", _) | (_, Some(Move::Next)) => {
                            (s.selected + 1).min(last)
                        }
                        ("Up" | "ArrowUp", _) | (_, Some(Move::Previous)) => {
                            s.selected.saturating_sub(1)
                        }
                        ("PageDown", _) | (_, Some(Move::PageDown)) => (s.selected + 6).min(last),
                        ("PageUp", _) | (_, Some(Move::PageUp)) => s.selected.saturating_sub(6),
                        ("Home", _) | (_, Some(Move::First)) => 0,
                        ("End", _) | (_, Some(Move::Last)) => last,
                        _ => s.selected,
                    };
                    scroll_row_into_view(&s.scroll, s.selected, 48.0);
                    cx.notify();
                }
                true
            }
            _ => false,
        }
    }

    pub(crate) fn render_layout_picker(
        &mut self,
        colours: RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let LauncherMode::LayoutPicker(s) = &self.mode else {
            return div().into_any_element();
        };
        let target_title = s.target_row.title.clone();
        let all_layouts = s.all_layouts.clone();
        let filtered = s.filtered.clone();
        let selected = s.selected;
        let loading = s.loading;
        let busy = s.busy;
        let error = s.error.clone();
        let scroll = s.scroll.clone();
        let hovered_row = s.hovered_row;
        let hovered_cta = s.hovered_cta;
        let (err_bg, err_bd, err_fg) = danger_colors(&colours);

        let body: AnyElement = if all_layouts.is_empty() && !loading {
            wave4c_empty_card(
                "AppWindowGrid2x2",
                "No custom window layouts yet",
                "Create saved screen zones in Settings > Shortcuts, then press Enter to place any window in one step.",
                &colours,
                &mut self.icons,
            )
        } else if filtered.is_empty() {
            wave4c_empty_inline(
                if loading { "Clock" } else { "MagnifyingGlass" },
                if loading {
                    "Loading saved layouts..."
                } else {
                    "No layouts match that filter."
                },
                &colours,
                &mut self.icons,
            )
        } else {
            div()
                .id("wave4c-layout-list")
                .track_scroll(&scroll)
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .overflow_y_scroll()
                .px(px(10.0))
                .py(px(LIST_PAD_Y))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .children(filtered.iter().enumerate().map(|(pos, &idx)| {
                    let layout = &all_layouts[idx];
                    let is_sel = pos == selected;
                    let is_hov = hovered_row == Some(pos) && !is_sel;
                    let bg = if is_sel {
                        colours.selected
                    } else if is_hov {
                        subtle_row_hover(&colours)
                    } else {
                        hsla(0.0, 0.0, 0.0, 0.0)
                    };
                    let sec = row_secondary_ink(is_sel, &colours);
                    div()
                        .id(("wave4c-layout-row", pos))
                        .h(px(46.0))
                        .w_full()
                        .px(px(10.0))
                        .rounded(px(8.0))
                        .bg(bg)
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.0))
                        .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                            guard("hover layout picker row", || {
                                if let LauncherMode::LayoutPicker(st) = &mut view.mode {
                                    if *over {
                                        st.hovered_row = Some(pos);
                                    } else if st.hovered_row == Some(pos) {
                                        st.hovered_row = None;
                                    }
                                    cx.notify();
                                }
                            })
                        }))
                        .on_click(cx.listener(move |view, ev: &ClickEvent, window, cx| {
                            guard("click layout picker row", || {
                                if let LauncherMode::LayoutPicker(st) = &mut view.mode {
                                    st.selected = pos;
                                    st.pending_enter = None;
                                }
                                if ev.click_count() >= 2 {
                                    view.layout_picker_commit(window, cx);
                                } else {
                                    cx.notify();
                                }
                            })
                        }))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(12.0))
                                .child(render_layout_diagram(layout, is_sel, &colours))
                                .child(
                                    div()
                                        .min_w_0()
                                        .flex_1()
                                        .text_size(px(13.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(colours.text)
                                        .truncate()
                                        .child(layout.name.clone()),
                                ),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(11.5))
                                .text_color(sec)
                                .child(layout_coords_label(layout)),
                        )
                }))
                .into_any_element()
        };

        let show_cta = (!loading && all_layouts.is_empty()) || !filtered.is_empty();
        let cta_label = if all_layouts.is_empty() && !loading {
            "Open Layout Settings"
        } else {
            "Place Window"
        };
        let chin_left = if busy {
            format!("Placing {target_title}...")
        } else {
            format!("Layout for {target_title}")
        };
        let mut right_actions = Vec::new();
        if show_cta {
            right_actions.push(
                div()
                    .id("wave4c-layout-cta")
                    .h(px(26.0))
                    .px(px(6.0))
                    .rounded(px(6.0))
                    .bg(if hovered_cta {
                        subtle_row_hover(&colours)
                    } else {
                        hsla(0.0, 0.0, 0.0, 0.0)
                    })
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .on_hover(cx.listener(|view, over: &bool, _, cx| {
                        guard("hover layout cta", || {
                            if let LauncherMode::LayoutPicker(st) = &mut view.mode {
                                st.hovered_cta = *over;
                                cx.notify();
                            }
                        })
                    }))
                    .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                        guard("click layout cta", || {
                            view.layout_picker_commit(window, cx);
                        })
                    }))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(colours.text)
                            .child(cta_label),
                    )
                    .child(keycaps(&["Enter"], colours, false))
                    .into_any_element(),
            );
        }

        div()
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .flex()
            .flex_col()
            .when_some(error, |col, err| {
                col.child(
                    div()
                        .flex_none()
                        .mx(px(14.0))
                        .mt(px(8.0))
                        .px(px(10.0))
                        .py(px(6.0))
                        .rounded(px(7.0))
                        .bg(err_bg)
                        .border_1()
                        .border_color(err_bd)
                        .text_size(px(12.0))
                        .text_color(err_fg)
                        .child(err),
                )
            })
            .child(body)
            .child(wave4c_chin(chin_left, false, right_actions, &colours))
            .into_any_element()
    }

    pub(crate) fn open_selection(
        &mut self,
        objects: Vec<Object>,
        auto_panel_for_single: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.leave_current_mode(window, cx);
        self.panel = None;
        self.not_drawn = None;
        self.status.clear();
        self.undo = None;
        self.undo_selection = None;
        let all_rows = rows::selection_rows(&objects);
        let filtered: Vec<usize> = (0..all_rows.len()).collect();
        let single_or_empty = all_rows.len() <= 1;
        let panel_wanted = auto_panel_for_single && all_rows.len() == 1;
        let placeholder = format!("Filter {} selected items...", all_rows.len());
        self.mode = LauncherMode::Selection(SelectionState {
            objects,
            all_rows,
            filtered,
            selected: 0,
            actions: Vec::new(),
            actions_for_id: None,
            actions_loading: false,
            actions_gen: 0,
            pending_enter: None,
            panel_wanted,
            panel_open: false,
            panel_selected: 0,
            panel_filter: String::new(),
            panel_scroll: ScrollHandle::new(),
            list_scroll: ScrollHandle::new(),
            window: Some(window.window_handle()),
            hovered_row: None,
            hovered_action: None,
            hovered_primary: false,
            hovered_actions_btn: false,
            busy: false,
            error: None,
            run_gen: 0,
        });
        if single_or_empty {
            self.field.update(cx, |field, cx| {
                field.set_value("", window, cx);
            });
            window.focus(&self.card_focus, cx);
        } else {
            self.field.update(cx, |field, cx| {
                field.set_value("", window, cx);
                field.set_placeholder(placeholder, window, cx);
                field.focus(window, cx);
            });
        }
        self.selection_fetch_actions(cx);
        self.settle(cx);
        cx.notify();
    }

    fn selection_open_panel(&mut self, seed_filter: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let opened = match &mut self.mode {
            LauncherMode::Selection(s) => {
                if s.filtered.is_empty() || s.busy {
                    return;
                }
                if s.actions_loading {
                    if let Some(seed) = seed_filter {
                        if s.panel_wanted {
                            s.panel_filter.push_str(&seed);
                        } else {
                            s.panel_filter = seed;
                        }
                    } else if !s.panel_wanted {
                        s.panel_filter.clear();
                    }
                    s.panel_wanted = true;
                    false
                } else {
                    s.panel_open = true;
                    s.panel_selected = 0;
                    s.panel_filter = seed_filter.unwrap_or_default();
                    s.hovered_action = None;
                    true
                }
            }
            _ => return,
        };
        if opened {
            window.focus(&self.card_focus, cx);
        }
        cx.notify();
    }

    fn selection_close_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus_field = match &mut self.mode {
            LauncherMode::Selection(s) => {
                s.panel_open = false;
                s.panel_filter.clear();
                s.hovered_action = None;
                s.all_rows.len() > 1
            }
            _ => return,
        };
        if focus_field {
            self.field.update(cx, |field, cx| field.focus(window, cx));
        } else {
            window.focus(&self.card_focus, cx);
        }
        cx.notify();
    }

    pub(crate) fn selection_query_changed(&mut self, cx: &mut Context<Self>) {
        let query = self.query(cx);
        let changed_row = match &mut self.mode {
            LauncherMode::Selection(s) => {
                if s.panel_open || s.all_rows.len() <= 1 {
                    return;
                }
                s.filtered = filter_selection(&s.all_rows, &query);
                s.selected = 0;
                s.pending_enter = None;
                s.list_scroll.set_offset(point(px(0.0), px(0.0)));
                true
            }
            _ => false,
        };
        if changed_row {
            self.selection_fetch_actions(cx);
            cx.notify();
        }
    }

    fn selection_current_row(&self) -> Option<Row> {
        let LauncherMode::Selection(s) = &self.mode else {
            return None;
        };
        let &idx = s.filtered.get(s.selected)?;
        s.all_rows.get(idx).cloned()
    }

    pub(crate) fn restore_selection_objects(
        &mut self,
        prev_objects: Vec<Object>,
        cx: &mut Context<Self>,
    ) {
        let query = self.query(cx);
        let restored = if let LauncherMode::Selection(s) = &mut self.mode {
            s.objects = prev_objects;
            s.all_rows = rows::selection_rows(&s.objects);
            s.filtered = if s.all_rows.len() <= 1 {
                (0..s.all_rows.len()).collect()
            } else {
                filter_selection(&s.all_rows, &query)
            };
            s.selected = s.selected.min(s.filtered.len().saturating_sub(1));
            s.actions_for_id = None;
            if s.panel_open {
                s.panel_open = false;
                s.panel_wanted = true;
                s.panel_selected = 0;
                s.hovered_action = None;
            }
            true
        } else {
            false
        };
        if restored {
            self.selection_fetch_actions(cx);
        }
    }

    fn selection_fetch_actions(&mut self, cx: &mut Context<Self>) {
        let Some(row) = self.selection_current_row() else {
            if let LauncherMode::Selection(s) = &mut self.mode {
                s.actions.clear();
                s.actions_for_id = None;
                s.actions_loading = false;
                s.panel_wanted = false;
                s.pending_enter = None;
            }
            return;
        };
        let row_key = panel::asked_for(&row.mode, &row.id, row.alias.as_deref());
        let actions_gen = self.next_wave4c_gen();
        let weak_win = match &mut self.mode {
            LauncherMode::Selection(s) => {
                if s.actions_for_id.as_deref() == Some(row_key.as_str()) && !s.actions_loading {
                    if s.panel_wanted {
                        s.panel_wanted = false;
                        s.panel_open = true;
                        s.panel_selected = 0;
                    }
                    return;
                }
                s.actions.clear();
                s.actions_gen = actions_gen;
                s.actions_loading = true;
                s.actions_for_id = Some(row_key);
                s.pending_enter = None;
                s.error = None;
                s.window
            }
            _ => return,
        };
        let answer = self.brain.actions(row);
        cx.spawn(async move |view, cx| {
            polled("selection row actions", async move {
                let res: Result<Vec<ActionInfo>, String> = answer.await;
                let (focus_modal, run_primary) = view
                    .update(cx, |view, cx| {
                        let LauncherMode::Selection(s) = &mut view.mode else {
                            return (false, None);
                        };
                        if s.actions_gen != actions_gen {
                            return (false, None);
                        }
                        s.actions_loading = false;
                        let mut should_focus = false;
                        let mut primary_to_run = None;
                        match res {
                            Ok(list) => {
                                s.actions = panel::entries(&list);
                                if s.pending_enter.take() == Some(actions_gen) {
                                    primary_to_run = s
                                        .actions
                                        .iter()
                                        .find(|a| a.primary)
                                        .or_else(|| s.actions.first())
                                        .map(|a| a.id.clone());
                                    s.panel_wanted = false;
                                } else if s.panel_wanted {
                                    s.panel_wanted = false;
                                    s.panel_open = true;
                                    s.panel_selected = 0;
                                    should_focus = true;
                                }
                            }
                            Err(why) => {
                                s.actions.clear();
                                s.actions_for_id = None;
                                s.error = Some(footer::sentence(&why));
                                s.panel_wanted = false;
                                s.pending_enter = None;
                            }
                        }
                        cx.notify();
                        (should_focus, primary_to_run)
                    })
                    .unwrap_or((false, None));
                if let Some(win) = weak_win {
                    if let Some(action_id) = run_primary {
                        let _ = cx.update_window(win, |_, window, cx| {
                            let _ = view.update(cx, |view, cx| {
                                view.selection_run_action(action_id, window, cx);
                            });
                        });
                    } else if focus_modal {
                        let _ = cx.update_window(win, |_, window, cx| {
                            let _ = view.update(cx, |view, cx| {
                                window.focus(&view.card_focus, cx);
                            });
                        });
                    }
                }
            })
            .await
        })
        .detach();
    }

    pub(crate) fn selection_run_primary(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let primary_id = match &mut self.mode {
            LauncherMode::Selection(s) => {
                if s.busy || s.filtered.is_empty() {
                    return;
                }
                if s.actions_loading {
                    s.pending_enter = Some(s.actions_gen);
                    return;
                }
                s.actions
                    .iter()
                    .find(|a| a.primary)
                    .or_else(|| s.actions.first())
                    .map(|a| a.id.clone())
            }
            _ => None,
        };
        if let Some(id) = primary_id {
            self.selection_run_action(id, window, cx);
        }
    }

    pub(crate) fn selection_run_action(
        &mut self,
        action_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = self.selection_current_row() else {
            return;
        };
        let next_gen = self.next_wave4c_gen();
        let run_gen = match &mut self.mode {
            LauncherMode::Selection(s) => {
                s.panel_open = false;
                s.panel_filter.clear();
                s.hovered_action = None;
                if let Some(flow) = panel::inline_flow(&action_id) {
                    let objs = s.objects.clone();
                    self.open_panel_flow(flow, row, ReturnTarget::Selection(objs), window, cx);
                    return;
                }
                if s.busy {
                    return;
                }
                s.busy = true;
                s.error = None;
                s.run_gen = next_gen;
                s.run_gen
            }
            _ => return,
        };
        let handoff = is_handoff_action(&action_id);
        let active_query = self.query(cx);
        let weak_win = window.window_handle();
        let answer = self.brain.run_action(action_id, row);
        cx.spawn(async move |view, cx| {
            polled("run selection action", async move {
                let res = answer.await;
                let _ = cx.update_window(weak_win, |_, window, cx| {
                    let _ = view.update(cx, |view, cx| {
                        if !matches!(
                            &view.mode,
                            LauncherMode::Selection(s) if s.run_gen == run_gen
                        ) {
                            return;
                        }
                        match res {
                            Ok((msg, undo)) => {
                                let (final_msg, undo_pair) = if let Some(uid) = undo {
                                    (footer::with_undo(&msg), Some((uid, active_query)))
                                } else {
                                    (msg, None)
                                };
                                if handoff && undo_pair.is_none() {
                                    view.exit_subview_to_root_with(
                                        Some(final_msg),
                                        None,
                                        window,
                                        cx,
                                    );
                                    view.hide_launcher();
                                } else {
                                    if let LauncherMode::Selection(s) = &mut view.mode {
                                        s.busy = false;
                                        let focus_field = s.all_rows.len() > 1;
                                        if focus_field {
                                            view.field.update(cx, |f, cx| f.focus(window, cx));
                                        } else {
                                            window.focus(&view.card_focus, cx);
                                        }
                                    }
                                    view.status = final_msg;
                                    view.undo_selection = None;
                                    if let Some(u) = undo_pair {
                                        view.undo = Some(u);
                                    }
                                }
                            }
                            Err(why) => {
                                if let LauncherMode::Selection(s) = &mut view.mode {
                                    s.busy = false;
                                    s.error = Some(footer::sentence(&why));
                                }
                            }
                        }
                        cx.notify();
                    });
                });
            })
            .await
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn selection_key(
        &mut self,
        input: &KeyInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let opens_panel = self.keys.navigation.get(&input.chord) == Some(&Move::Actions)
            || (input.ctrl
                && !input.alt
                && !input.shift
                && !input.meta
                && input.key.eq_ignore_ascii_case("k"));
        let panel_open = matches!(&self.mode, LauncherMode::Selection(s) if s.panel_open);
        if panel_open {
            let mut close_now = false;
            let (action_to_run, handled) = match &mut self.mode {
                LauncherMode::Selection(s) => {
                    let shown = panel::shown(&s.actions, &s.panel_filter);
                    let pk = panel::key(
                        input,
                        opens_panel,
                        s.panel_selected,
                        shown.len(),
                        &s.panel_filter,
                    );
                    match pk {
                        PanelKey::Close => {
                            close_now = true;
                            (None, true)
                        }
                        PanelKey::ClearFilter => {
                            s.panel_filter.clear();
                            s.panel_selected = 0;
                            s.panel_scroll.set_offset(point(px(0.0), px(0.0)));
                            (None, true)
                        }
                        PanelKey::Select(next) => {
                            s.panel_selected = next;
                            scroll_row_into_view(&s.panel_scroll, next, MENU_ITEM + 2.0);
                            (None, true)
                        }
                        PanelKey::Run(pos) => {
                            let id = shown
                                .get(pos)
                                .and_then(|&idx| s.actions.get(idx))
                                .map(|e| e.id.clone());
                            (id, true)
                        }
                        PanelKey::Type(ch) => {
                            match ch {
                                Some(text) => s.panel_filter.push_str(&text),
                                None => {
                                    s.panel_filter.pop();
                                }
                            }
                            s.panel_selected = 0;
                            s.panel_scroll.set_offset(point(px(0.0), px(0.0)));
                            (None, true)
                        }
                        PanelKey::Nothing => {
                            if !input.composing && !input.dead {
                                if let Some(idx) = panel::shortcut_for(input, &s.actions) {
                                    (s.actions.get(idx).map(|e| e.id.clone()), true)
                                } else {
                                    (None, true)
                                }
                            } else {
                                (None, true)
                            }
                        }
                    }
                }
                _ => (None, false),
            };
            if close_now {
                self.selection_close_panel(window, cx);
                return true;
            }
            if let Some(id) = action_to_run {
                self.selection_run_action(id, window, cx);
            } else if handled {
                cx.notify();
            }
            return handled;
        }

        if input.ctrl
            && !input.alt
            && !input.shift
            && !input.meta
            && input.key.eq_ignore_ascii_case("z")
            && self.selection(cx).is_empty()
            && self.take_back(cx)
        {
            return true;
        }

        if opens_panel {
            self.selection_open_panel(None, window, cx);
            return true;
        }

        let single_item = matches!(&self.mode, LauncherMode::Selection(s) if s.all_rows.len() == 1);
        if single_item
            && input.key == "Backspace"
            && !input.ctrl
            && !input.alt
            && !input.shift
            && !input.meta
        {
            if let LauncherMode::Selection(s) = &mut self.mode {
                if s.actions_loading && s.panel_wanted {
                    s.panel_filter.pop();
                    cx.notify();
                    return true;
                }
            }
        }
        if single_item
            && !input.ctrl
            && !input.alt
            && !input.meta
            && !input.composing
            && !input.dead
        {
            if let Some(ch) = input
                .produced
                .as_deref()
                .filter(|t| !t.is_empty() && !t.chars().all(char::is_control))
            {
                self.selection_open_panel(Some(ch.to_string()), window, cx);
                return true;
            }
        }

        if !input.composing && !input.dead && self.selection(cx).is_empty() {
            let shortcut_action = match &self.mode {
                LauncherMode::Selection(s) if !s.actions_loading && !s.busy => {
                    panel::shortcut_for(input, &s.actions)
                        .and_then(|idx| s.actions.get(idx))
                        .filter(|entry| !entry.primary)
                        .map(|entry| entry.id.clone())
                }
                _ => None,
            };
            if let Some(id) = shortcut_action {
                self.selection_run_action(id, window, cx);
                return true;
            }
        }

        let plain = !input.ctrl && !input.alt && !input.shift && !input.meta;
        if plain
            && matches!(input.key.as_str(), "Home" | "End")
            && !single_item
            && !self.query(cx).is_empty()
        {
            return false;
        }

        match input.key.as_str() {
            "Escape" => {
                if matches!(&self.mode, LauncherMode::Selection(s) if s.busy) {
                    return true;
                }
                if !single_item && !self.query(cx).is_empty() {
                    self.field.update(cx, |field, cx| {
                        field.set_value("", window, cx);
                    });
                    self.selection_query_changed(cx);
                    return true;
                }
                self.exit_subview_to_root(window, cx);
                if single_item {
                    self.hide_launcher();
                }
                true
            }
            "Enter" if plain => {
                self.selection_run_primary(window, cx);
                true
            }
            key if plain
                && matches!(
                    key,
                    "Down" | "ArrowDown" | "Up" | "ArrowUp" | "PageDown" | "PageUp" | "Home" | "End"
                )
                || matches!(
                    self.keys.navigation.get(&input.chord),
                    Some(
                        Move::Next
                            | Move::Previous
                            | Move::PageDown
                            | Move::PageUp
                            | Move::First
                            | Move::Last
                    )
                ) =>
            {
                let nav = self.keys.navigation.get(&input.chord).copied();
                let moved = if let LauncherMode::Selection(s) = &mut self.mode {
                    if s.filtered.is_empty() {
                        false
                    } else {
                        let last = s.filtered.len() - 1;
                        let next = match (input.key.as_str(), nav) {
                            ("Down" | "ArrowDown", _) | (_, Some(Move::Next)) => {
                                (s.selected + 1).min(last)
                            }
                            ("Up" | "ArrowUp", _) | (_, Some(Move::Previous)) => {
                                s.selected.saturating_sub(1)
                            }
                            ("PageDown", _) | (_, Some(Move::PageDown)) => {
                                (s.selected + 6).min(last)
                            }
                            ("PageUp", _) | (_, Some(Move::PageUp)) => s.selected.saturating_sub(6),
                            ("Home", _) | (_, Some(Move::First)) => 0,
                            ("End", _) | (_, Some(Move::Last)) => last,
                            _ => s.selected,
                        };
                        let changed = next != s.selected;
                        s.selected = next;
                        let top = selection_row_top(&s.all_rows, &s.filtered, next);
                        scroll_offset_into_view(&s.list_scroll, top, ROW_HEIGHT + 2.0);
                        changed
                    }
                } else {
                    false
                };
                if moved {
                    self.selection_fetch_actions(cx);
                    cx.notify();
                }
                true
            }
            _ => false,
        }
    }

    pub(crate) fn render_selection(
        &mut self,
        colours: RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let LauncherMode::Selection(s) = &self.mode else {
            return div().into_any_element();
        };
        let all_rows = s.all_rows.clone();
        let filtered = s.filtered.clone();
        let selected = s.selected;
        let scroll = s.list_scroll.clone();
        let hovered_row = s.hovered_row;
        let hovered_primary = s.hovered_primary;
        let hovered_actions_btn = s.hovered_actions_btn;
        let panel_open = s.panel_open;
        let error = s.error.clone();
        let primary_label = s
            .actions
            .iter()
            .find(|a| a.primary)
            .or_else(|| s.actions.first())
            .map(|a| a.title.clone())
            .unwrap_or_else(|| "Run".to_string());
        let (err_bg, err_bd, err_fg) = danger_colors(&colours);

        let body: AnyElement = if all_rows.is_empty() {
            wave4c_empty_card(
                "Document",
                "Nothing was selected",
                "Highlight a file or text first, then press your Act On Selection shortcut.",
                &colours,
                &mut self.icons,
            )
        } else if filtered.is_empty() {
            wave4c_empty_inline(
                "MagnifyingGlass",
                "No selected items match that filter.",
                &colours,
                &mut self.icons,
            )
        } else {
            let mixed_groups = filtered
                .iter()
                .map(|&i| all_rows[i].group.as_str())
                .collect::<std::collections::HashSet<_>>()
                .len()
                > 1;
            let mut items: Vec<AnyElement> = Vec::new();
            let mut last_group = "";
            for (pos, &idx) in filtered.iter().enumerate() {
                let row = &all_rows[idx];
                if mixed_groups && row.group.as_str() != last_group {
                    last_group = row.group.as_str();
                    items.push(
                        div()
                            .h(px(SELECTION_GROUP_HEADER_H))
                            .px(px(10.0))
                            .flex()
                            .items_end()
                            .pb(px(4.0))
                            .text_size(px(11.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(colours.meta)
                            .child(row.group.clone())
                            .into_any_element(),
                    );
                }
                let is_sel = pos == selected;
                let is_hov = hovered_row == Some(pos) && !is_sel;
                let bg = if is_sel {
                    colours.selected
                } else if is_hov {
                    subtle_row_hover(&colours)
                } else {
                    hsla(0.0, 0.0, 0.0, 0.0)
                };
                let sec = row_secondary_ink(is_sel, &colours);
                let tile = wave4c_tile(
                    selection_mark_for_mode(&row.mode),
                    &colours,
                    &mut self.icons,
                );
                let source_el = div()
                    .min_w_0()
                    .flex_1()
                    .text_size(px(12.0))
                    .text_color(sec)
                    .overflow_hidden()
                    .whitespace_nowrap();
                let source_el = if row.keep_tail {
                    source_el.text_ellipsis_start()
                } else {
                    source_el.text_ellipsis()
                }
                .child(row.source.clone());

                items.push(
                    div()
                        .id(("wave4c-sel-row", pos))
                        .h(px(ROW_HEIGHT))
                        .w_full()
                        .px(px(10.0))
                        .rounded(px(8.0))
                        .bg(bg)
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.0))
                        .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                            guard("hover selection row", || {
                                if let LauncherMode::Selection(st) = &mut view.mode {
                                    if *over {
                                        st.hovered_row = Some(pos);
                                    } else if st.hovered_row == Some(pos) {
                                        st.hovered_row = None;
                                    }
                                    cx.notify();
                                }
                            })
                        }))
                        .on_click(cx.listener(move |view, ev: &ClickEvent, window, cx| {
                            guard("click selection row", || {
                                let changed = if let LauncherMode::Selection(st) = &mut view.mode {
                                    let c = st.selected != pos;
                                    st.selected = pos;
                                    c
                                } else {
                                    false
                                };
                                if changed {
                                    view.selection_fetch_actions(cx);
                                }
                                if ev.click_count() >= 2 {
                                    view.selection_run_primary(window, cx);
                                } else {
                                    cx.notify();
                                }
                            })
                        }))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(10.0))
                                .child(tile)
                                .child(
                                    div()
                                        .min_w_0()
                                        .flex_1()
                                        .flex()
                                        .items_baseline()
                                        .gap(px(8.0))
                                        .child(
                                            div()
                                                .flex_none()
                                                .text_size(px(13.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(colours.text)
                                                .child(row.title.clone()),
                                        )
                                        .child(source_el),
                                ),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(11.5))
                                .text_color(sec)
                                .child(row.kind.clone()),
                        )
                        .into_any_element(),
                );
            }

            div()
                .id("wave4c-selection-list")
                .track_scroll(&scroll)
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .overflow_y_scroll()
                .px(px(10.0))
                .py(px(LIST_PAD_Y))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .children(items)
                .into_any_element()
        };

        let chin_emph = !self.status.is_empty();
        let chin_left = if !self.status.is_empty() {
            self.status.clone()
        } else if filtered.len() == 1 {
            "1 selected item".to_string()
        } else {
            format!("{} selected items", filtered.len())
        };
        let actions_keys: Vec<String> =
            footer::keycaps(&footer::actions_chord(&self.keys.navigation));
        let mut right_actions = Vec::new();
        if !filtered.is_empty() {
            right_actions.push(
                div()
                    .id("wave4c-sel-primary-btn")
                    .h(px(26.0))
                    .px(px(6.0))
                    .rounded(px(6.0))
                    .bg(if hovered_primary {
                        subtle_row_hover(&colours)
                    } else {
                        hsla(0.0, 0.0, 0.0, 0.0)
                    })
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .on_hover(cx.listener(|view, over: &bool, _, cx| {
                        guard("hover selection primary", || {
                            if let LauncherMode::Selection(st) = &mut view.mode {
                                st.hovered_primary = *over;
                                cx.notify();
                            }
                        })
                    }))
                    .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                        guard("click selection primary", || {
                            view.selection_run_primary(window, cx);
                        })
                    }))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(colours.text)
                            .child(primary_label),
                    )
                    .child(keycaps(&["Enter"], colours, false))
                    .into_any_element(),
            );
            right_actions.push(
                div()
                    .id("wave4c-sel-actions-btn")
                    .h(px(26.0))
                    .px(px(6.0))
                    .rounded(px(6.0))
                    .bg(if panel_open {
                        colours.chip
                    } else if hovered_actions_btn {
                        subtle_row_hover(&colours)
                    } else {
                        hsla(0.0, 0.0, 0.0, 0.0)
                    })
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .on_hover(cx.listener(|view, over: &bool, _, cx| {
                        guard("hover selection actions", || {
                            if let LauncherMode::Selection(st) = &mut view.mode {
                                st.hovered_actions_btn = *over;
                                cx.notify();
                            }
                        })
                    }))
                    .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                        guard("click selection actions", || {
                            let is_open = matches!(
                                &view.mode,
                                LauncherMode::Selection(st) if st.panel_open
                            );
                            if is_open {
                                view.selection_close_panel(window, cx);
                            } else {
                                view.selection_open_panel(None, window, cx);
                            }
                        })
                    }))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(if panel_open {
                                colours.text
                            } else {
                                colours.meta
                            })
                            .child("Actions"),
                    )
                    .child(keycaps_owned(&actions_keys, colours, false))
                    .into_any_element(),
            );
        }

        div()
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .flex()
            .flex_col()
            .when_some(error, |col, err| {
                col.child(
                    div()
                        .flex_none()
                        .mx(px(14.0))
                        .mt(px(8.0))
                        .px(px(10.0))
                        .py(px(6.0))
                        .rounded(px(7.0))
                        .bg(err_bg)
                        .border_1()
                        .border_color(err_bd)
                        .text_size(px(12.0))
                        .text_color(err_fg)
                        .child(err),
                )
            })
            .child(body)
            .child(wave4c_chin(chin_left, chin_emph, right_actions, &colours))
            .into_any_element()
    }

    pub(crate) fn render_selection_popover(
        &mut self,
        colours: RowColours,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let LauncherMode::Selection(s) = &self.mode else {
            return None;
        };
        if !s.panel_open {
            return None;
        }
        let row_title = self
            .selection_current_row()
            .map(|r| r.title)
            .unwrap_or_default();
        let shown = panel::shown(&s.actions, &s.panel_filter);
        let selected = s.panel_selected.min(shown.len().saturating_sub(1));
        let filter = s.panel_filter.clone();
        let scroll = s.panel_scroll.clone();
        let hovered = s.hovered_action;
        let show_filter = panel::has_filter(s.actions.len(), &filter);
        let actions: Vec<PanelEntry> = shown
            .iter()
            .filter_map(|&idx| s.actions.get(idx).cloned())
            .collect();
        let radius = self.menu_radius();
        let est_h = (32.0 + actions.len() as f32 * (MENU_ITEM + 2.0) + 16.0).min(310.0);
        let lights = self.popover_light(300.0, est_h);

        let mut rows_ui: Vec<AnyElement> = Vec::new();
        if actions.is_empty() {
            rows_ui.push(
                div()
                    .px(px(10.0))
                    .py(px(10.0))
                    .text_size(px(12.0))
                    .text_color(colours.meta)
                    .child("No matching actions")
                    .into_any_element(),
            );
        } else {
            let mut prev_danger = false;
            for (i, entry) in actions.into_iter().enumerate() {
                if i > 0 && entry.danger && !prev_danger {
                    rows_ui.push(
                        div()
                            .flex_none()
                            .h(px(1.0))
                            .mx(px(8.0))
                            .my(px(SEPARATOR_MARGIN_Y))
                            .bg(colours.hairline)
                            .into_any_element(),
                    );
                }
                prev_danger = entry.danger;
                let is_sel = i == selected;
                let is_hov = hovered == Some(i) && !is_sel;
                let bg = if is_sel {
                    colours.selected
                } else if is_hov {
                    subtle_row_hover(&colours)
                } else {
                    hsla(0.0, 0.0, 0.0, 0.0)
                };
                let words = if entry.danger {
                    colours.danger_text
                } else {
                    colours.text
                };
                let base_ink = if entry.danger {
                    words
                } else {
                    colours.tile_text
                };
                let outline = self.icons.tables.action_outline(entry.icon);
                let glyph: AnyElement = if outline.is_some() {
                    self.popover_glyph(
                        outline,
                        MENU_GLYPH_BOX,
                        MENU_GLYPH_BOX,
                        (base_ink, words),
                        if is_sel { 1.0 } else { 0.0 },
                    )
                    .into_any_element()
                } else {
                    let ink = if is_sel { words } else { base_ink };
                    render_phosphor_mark(entry.icon, 15.0, ink, colours.light, &mut self.icons)
                        .unwrap_or_else(|| div().size(px(MENU_GLYPH_BOX)).flex_none().into_any_element())
                };
                let action_id = entry.id.clone();
                let caps: Vec<String> = entry
                    .shortcut
                    .as_ref()
                    .map(panel::keycaps)
                    .unwrap_or_default();
                rows_ui.push(
                    div()
                        .id(("wave4c-sel-act", i))
                        .h(px(MENU_ITEM))
                        .px(px(CONTROL_INSET))
                        .rounded(px(CONTROL_RADIUS))
                        .bg(bg)
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                            guard("hover selection action", || {
                                if let LauncherMode::Selection(st) = &mut view.mode {
                                    if *over {
                                        st.hovered_action = Some(i);
                                    } else if st.hovered_action == Some(i) {
                                        st.hovered_action = None;
                                    }
                                    cx.notify();
                                }
                            })
                        }))
                        .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                            guard("click selection action", || {
                                view.selection_run_action(action_id.clone(), window, cx);
                            })
                        }))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(glyph)
                                .child(
                                    div()
                                        .min_w_0()
                                        .flex_1()
                                        .text_size(px(MENU_TEXT))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(words)
                                        .truncate()
                                        .child(entry.title),
                                ),
                        )
                        .when(!caps.is_empty(), |row| {
                            row.child(keycaps_owned(&caps, colours, true))
                        })
                        .into_any_element(),
                );
            }
        }

        let popover = glaze::face(
            colours.glaze.menu,
            radius,
            div()
                .absolute()
                .right(px(10.0))
                .bottom(px(CHIN_HEIGHT + 6.0))
                .w(px(300.0))
                .max_h(px(310.0))
                .overflow_hidden()
                .rounded(px(radius))
                .shadow(popover_shadow(&colours))
                .flex()
                .flex_col(),
        )
        .id("wave4c-selection-popover")
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|_, _, _, cx| {
                guard("stop selection popover propagation", || {
                    cx.stop_propagation();
                })
            }),
        )
        .when(!row_title.is_empty(), |col| {
            col.child(
                div()
                    .flex_none()
                    .h(px(MENU_ITEM))
                    .px(px(MENU_PADDING + CONTROL_INSET + 3.0))
                    .border_b_1()
                    .border_color(colours.hairline)
                    .flex()
                    .items_center()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(colours.text_2)
                    .truncate()
                    .child(row_title),
            )
        })
        .child(
            div()
                .id("wave4c-selection-popover-scroll")
                .track_scroll(&scroll)
                .flex_1()
                .min_h(px(0.0))
                .overflow_y_scroll()
                .p(px(MENU_PADDING))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .children(rows_ui),
        )
        .when(show_filter, |col| {
            col.child(
                div()
                    .flex_none()
                    .px(px(12.0))
                    .py(px(7.0))
                    .border_t_1()
                    .border_color(colours.hairline)
                    .text_size(px(12.0))
                    .text_color(if filter.is_empty() {
                        colours.meta
                    } else {
                        colours.text
                    })
                    .child(if filter.is_empty() {
                        panel::FILTER_PROMPT.to_string()
                    } else {
                        filter
                    }),
            )
        })
        .children(lights);

        Some(
            div()
                .id("wave4c-selection-popover-backdrop")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _, window, cx| {
                        guard("dismiss selection actions", || {
                            view.selection_close_panel(window, cx);
                        })
                    }),
                )
                .child(popover)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quicklink_preview_encodes_urls_and_leaves_paths_plain() {
        assert_eq!(
            preview_quicklink_url("https://github.com/search?q={query}", "rust gpui"),
            "https://github.com/search?q=rust%20gpui"
        );
        assert_eq!(
            preview_quicklink_url("C:\\Projects\\{query}", "my app"),
            "C:\\Projects\\my app"
        );
    }

    #[test]
    fn rename_validation_rejects_empty_dots_reserved_and_forbidden_chars() {
        assert!(validate_rename_input("   ").is_err());
        assert!(validate_rename_input(".").is_err());
        assert!(validate_rename_input("..").is_err());
        assert!(validate_rename_input("CON.txt").is_err());
        assert!(validate_rename_input("foo:bar.txt").is_err());
        assert!(validate_rename_input("sub/file.txt").is_err());
        assert_eq!(
            validate_rename_input("  Quarterly Report.pdf  "),
            Ok("Quarterly Report.pdf".to_string())
        );
    }

    #[test]
    fn layout_diagram_geometry_never_panics_on_extreme_or_non_finite_coords() {
        let cases = [
            Layout {
                id: "edge-high".into(),
                name: "Edge High".into(),
                x: 0.95,
                y: 0.95,
                width: 0.05,
                height: 0.05,
            },
            Layout {
                id: "boundary-92".into(),
                name: "Boundary 92".into(),
                x: 0.92,
                y: 0.92,
                width: 0.08,
                height: 0.08,
            },
            Layout {
                id: "negative".into(),
                name: "Negative".into(),
                x: -0.5,
                y: -1.0,
                width: -0.2,
                height: 2.5,
            },
            Layout {
                id: "non-finite".into(),
                name: "Non-finite".into(),
                x: f64::NAN,
                y: f64::INFINITY,
                width: f64::NEG_INFINITY,
                height: f64::NAN,
            },
        ];
        for layout in &cases {
            let (rx, ry, rw, rh) = layout_diagram_rect(layout);
            assert!(rx >= 2.0 && ry >= 2.0);
            assert!(rw >= 4.0 && rh >= 4.0);
            assert!(rx + rw <= 38.01, "overflowed right edge: {rx} + {rw}");
            assert!(ry + rh <= 22.01, "overflowed bottom edge: {ry} + {rh}");
        }
    }
}
