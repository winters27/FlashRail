//! Native embedded Clipboard History view inside [`super::launcher::LauncherView`].
//!
//! Renders a split-pane history browser (268px grouped virtualized list on the
//! left, rich preview + Information metadata table on the right) with zero-base64
//! PNG image previews, real CSS color swatches, multi-pick merge, credential-skip
//! recovery banner, live bus updates with deferred hidden refresh, and full
//! keyboard chords in Spectral Monochrome and Frost Light.

use std::sync::Arc;

use flashrail_core::clipboard::commands::RawDetail;
use flashrail_core::clipboard::kind::Kind;
use flashrail_core::clipboard::monitor::Skipped;
use flashrail_core::clipboard::store::{Collection, Entry};
use flashrail_core::launcher::keys::KeyInput;
use gpui_kit::{
    canvas, div, img, point, prelude::*, px, AnyElement, ClickEvent, Context, FontWeight, Hsla,
    Image, ImageFormat, MouseButton, MouseDownEvent, ObjectFit, PathBuilder, ScrollEvent,
    ScrollHandle, Window,
};

use crate::ui::guard::{guard, polled};
use crate::ui::launcher::{chord_caps, LauncherMode, LauncherView, RowColours, CHIN_HEIGHT};

const LIST_WIDTH: f32 = 268.0;
const HEADING_H: f32 = 24.0;
const ROW_H: f32 = 36.0;
const LIST_PAD_Y: f32 = 6.0;
const LIST_PAD_X: f32 = 8.0;

/// Kind filter options cycled by `Ctrl+T` / `Ctrl+Shift+T`.
pub const KIND_FILTERS: [(Option<&str>, &str); 7] = [
    (None, "All Types"),
    (Some("text"), "Text"),
    (Some("link"), "Links"),
    (Some("image"), "Images"),
    (Some("color"), "Colors"),
    (Some("file"), "Files"),
    (Some("email"), "Email"),
];

/// One row in the left grouped clipboard list.
#[derive(Clone, Debug)]
pub enum ClipLine {
    Heading(&'static str),
    Item(usize),
}

impl ClipLine {
    fn height(&self) -> f32 {
        match self {
            ClipLine::Heading(_) => HEADING_H,
            ClipLine::Item(_) => ROW_H,
        }
    }
}

/// Interactive state for the embedded Clipboard History view.
pub struct ClipboardState {
    pub query: String,
    /// Index into [`KIND_FILTERS`].
    pub kind_idx: usize,
    pub entries: Vec<Entry>,
    pub lines: Vec<ClipLine>,
    pub line_tops: Vec<f32>,
    pub content_height: f32,
    pub scroll_top: f32,
    pub viewport: f32,
    pub selected: usize,
    pub total_count: i64,
    pub detail: Option<RawDetail>,
    pub preview_image: Option<Arc<Image>>,
    pub app_icon_image: Option<Arc<Image>>,
    /// Replaced GPU images queued for `drop_image` on the next frame with `window`.
    pub stale_images: Vec<Arc<Image>>,
    pub preview_scroll: ScrollHandle,
    pub skipped: Option<Skipped>,
    pub collections: Vec<Collection>,
    pub picked: Vec<i64>,
    pub missed_refresh: bool,
    pub loading: bool,
    pub search_gen: u64,
    pub answered_gen: u64,
    pub pending_enter: Option<(u64, bool, bool)>,
    pub detail_gen: u64,
    pub hovered_row: Option<usize>,
    pub hovered_kind: bool,
    pub hovered_keep: bool,
    pub hovered_dismiss: bool,
    pub hovered_collection: Option<usize>,
    pub actions_open: bool,
    pub action_selected: usize,
    pub hovered_action: Option<usize>,
    /// Two-click confirmation armed for `Clear Unpinned`.
    pub confirm_clear: bool,
}

impl Default for ClipboardState {
    fn default() -> Self {
        Self {
            query: String::new(),
            kind_idx: 0,
            entries: Vec::new(),
            lines: Vec::new(),
            line_tops: Vec::new(),
            content_height: 0.0,
            scroll_top: 0.0,
            viewport: 320.0,
            selected: 0,
            total_count: 0,
            detail: None,
            preview_image: None,
            app_icon_image: None,
            stale_images: Vec::new(),
            preview_scroll: ScrollHandle::new(),
            skipped: None,
            collections: Vec::new(),
            picked: Vec::new(),
            missed_refresh: false,
            loading: true,
            search_gen: 0,
            answered_gen: 0,
            pending_enter: None,
            detail_gen: 0,
            hovered_row: None,
            hovered_kind: false,
            hovered_keep: false,
            hovered_dismiss: false,
            hovered_collection: None,
            actions_open: false,
            action_selected: 0,
            hovered_action: None,
            confirm_clear: false,
        }
    }
}

impl ClipboardState {
    pub fn selected_entry(&self) -> Option<&Entry> {
        self.entries.get(self.selected)
    }

    pub fn kind_param(&self) -> Option<String> {
        KIND_FILTERS
            .get(self.kind_idx)
            .and_then(|(k, _)| k.map(str::to_string))
    }

    pub fn kind_label(&self) -> &'static str {
        KIND_FILTERS
            .get(self.kind_idx)
            .map(|(_, l)| *l)
            .unwrap_or("All Types")
    }

    /// Rebuilds grouped list headings (`Pinned`, `Today`, `Yesterday`, `This Week`, `Earlier`).
    pub fn rebuild_lines(&mut self, now_secs: i64) {
        self.lines.clear();
        self.line_tops.clear();

        let mut last_bucket: Option<&'static str> = None;
        for (idx, entry) in self.entries.iter().enumerate() {
            let bucket = if entry.pinned {
                "Pinned"
            } else {
                age_bucket(now_secs, entry.last_seen)
            };
            if last_bucket != Some(bucket) {
                self.lines.push(ClipLine::Heading(bucket));
                last_bucket = Some(bucket);
            }
            self.lines.push(ClipLine::Item(idx));
        }

        let mut y = LIST_PAD_Y;
        for line in &self.lines {
            self.line_tops.push(y);
            y += line.height();
        }
        self.content_height = y + LIST_PAD_Y;

        if self.entries.is_empty() {
            self.selected = 0;
        } else if self.selected >= self.entries.len() {
            self.selected = self.entries.len() - 1;
        }
        self.clamp_scroll();
    }

    fn clamp_scroll(&mut self) {
        let max = (self.content_height - self.viewport).max(0.0);
        self.scroll_top = self.scroll_top.clamp(0.0, max);
    }

    pub fn reveal_selected(&mut self) {
        let Some(line_idx) = self
            .lines
            .iter()
            .position(|line| matches!(line, ClipLine::Item(i) if *i == self.selected))
        else {
            return;
        };
        let top = self.line_tops[line_idx];
        let bottom = top + ROW_H;
        if top < self.scroll_top + LIST_PAD_Y {
            let target = if line_idx > 0 && matches!(self.lines[line_idx - 1], ClipLine::Heading(_))
            {
                self.line_tops[line_idx - 1]
            } else {
                top
            };
            self.scroll_top = (target - LIST_PAD_Y).max(0.0);
        } else if bottom > self.scroll_top + self.viewport - LIST_PAD_Y {
            self.scroll_top = (bottom - self.viewport + LIST_PAD_Y).max(0.0);
        }
        self.clamp_scroll();
    }

    pub fn wheel(&mut self, dy: f32) {
        self.scroll_top -= dy;
        self.clamp_scroll();
    }

    pub fn stash_images(&mut self) {
        if let Some(img) = self.preview_image.take() {
            self.stale_images.push(img);
        }
        if let Some(img) = self.app_icon_image.take() {
            self.stale_images.push(img);
        }
    }

    pub fn flush_stale_images(&mut self, window: &mut Window, cx: &mut gpui_kit::App) {
        for image in self.stale_images.drain(..) {
            if let Some(render) = image.clone().get_render_image(window, cx) {
                cx.drop_image(render, Some(window));
            }
            image.remove_asset(cx);
        }
    }

    pub fn toggle_pick(&mut self, id: i64) {
        if let Some(pos) = self.picked.iter().position(|x| *x == id) {
            self.picked.remove(pos);
        } else {
            self.picked.push(id);
        }
    }
}

fn now_unix_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn age_bucket(now_secs: i64, then_secs: i64) -> &'static str {
    let delta = (now_secs - then_secs).max(0);
    if delta < 60 * 60 * 24 {
        "Today"
    } else if delta < 60 * 60 * 48 {
        "Yesterday"
    } else if delta < 60 * 60 * 24 * 7 {
        "This Week"
    } else {
        "Earlier"
    }
}

pub fn relative_time(now_secs: i64, then_secs: i64) -> String {
    let delta = (now_secs - then_secs).max(0);
    if delta < 60 {
        "Just now".to_string()
    } else if delta < 3600 {
        format!("{}m ago", delta / 60)
    } else if delta < 86400 {
        format!("{}h ago", delta / 3600)
    } else if delta < 172_800 {
        "Yesterday".to_string()
    } else {
        format!("{}d ago", delta / 86400)
    }
}

pub fn format_bytes(bytes: i64) -> String {
    let b = bytes.max(0) as f64;
    if b < 1024.0 {
        format!("{} B", bytes.max(0))
    } else if b < 1024.0 * 1024.0 {
        format!("{:.1} KB", b / 1024.0)
    } else {
        format!("{:.1} MB", b / (1024.0 * 1024.0))
    }
}

fn kind_display(kind: Kind, rich: bool) -> &'static str {
    match kind {
        Kind::Text if rich => "Rich Text",
        Kind::Text => "Plain Text",
        Kind::Link => "Link",
        Kind::Email => "Email",
        Kind::Color => "Color",
        Kind::File => "File Path",
        Kind::Image => "Image",
    }
}

fn single_line_preview(entry: &Entry) -> String {
    if let Some(title) = entry.title.as_deref().filter(|t| !t.trim().is_empty()) {
        return title.trim().to_string();
    }
    let mut out = String::with_capacity(80);
    let mut prev_ws = true;
    for c in entry.text.chars() {
        if c.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(c);
            prev_ws = false;
        }
        if out.len() >= 96 {
            break;
        }
    }
    let trimmed = out.trim();
    if trimmed.is_empty() {
        kind_display(entry.kind, entry.rich).to_string()
    } else {
        trimmed.to_string()
    }
}

/// Parses `#RGB`, `#RGBA`, `#RRGGBB`, `#RRGGBBAA`, `rgb(...)`, `rgba(...)`, or `hsl(...)`
/// into an [`Hsla`] color for live clipboard color swatches.
pub fn parse_css_color(raw: &str) -> Option<Hsla> {
    let s = raw.trim();
    if let Some(hex) = s.strip_prefix('#') {
        if !hex.is_ascii() {
            return None;
        }
        let (r, g, b, a) = match hex.len() {
            3 => {
                let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
                let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
                let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
                (r, g, b, 255u8)
            }
            4 => {
                let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
                let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
                let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
                let a = u8::from_str_radix(&hex[3..4], 16).ok()? * 17;
                (r, g, b, a)
            }
            6 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                (r, g, b, 255u8)
            }
            8 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
                (r, g, b, a)
            }
            _ => return None,
        };
        return Some(
            gpui_kit::Rgba {
                r: r as f32 / 255.0,
                g: g as f32 / 255.0,
                b: b as f32 / 255.0,
                a: a as f32 / 255.0,
            }
            .into(),
        );
    }

    let lower = s.to_ascii_lowercase();
    if let Some(inner) = lower
        .strip_prefix("rgb(")
        .or_else(|| lower.strip_prefix("rgba("))
        .and_then(|rest| rest.strip_suffix(')'))
    {
        let nums: Vec<f32> = inner
            .split([',', '/', ' '])
            .filter(|t| !t.is_empty())
            .filter_map(|t| t.parse::<f32>().ok())
            .collect();
        if nums.len() >= 3 {
            let a = nums.get(3).copied().unwrap_or(1.0).clamp(0.0, 1.0);
            return Some(
                gpui_kit::Rgba {
                    r: (nums[0] / 255.0).clamp(0.0, 1.0),
                    g: (nums[1] / 255.0).clamp(0.0, 1.0),
                    b: (nums[2] / 255.0).clamp(0.0, 1.0),
                    a,
                }
                .into(),
            );
        }
    }

    if let Some(inner) = lower
        .strip_prefix("hsl(")
        .or_else(|| lower.strip_prefix("hsla("))
        .and_then(|rest| rest.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner
            .split([',', '/', ' '])
            .filter(|t| !t.is_empty())
            .collect();
        if parts.len() >= 3 {
            let h = parts[0].trim_end_matches("deg").parse::<f32>().ok()?;
            let sat = parts[1].trim_end_matches('%').parse::<f32>().ok()? / 100.0;
            let light = parts[2].trim_end_matches('%').parse::<f32>().ok()? / 100.0;
            let a = parts
                .get(3)
                .and_then(|s| s.parse::<f32>().ok())
                .unwrap_or(1.0)
                .clamp(0.0, 1.0);
            return Some(gpui_kit::hsla(
                (h.rem_euclid(360.0)) / 360.0,
                sat.clamp(0.0, 1.0),
                light.clamp(0.0, 1.0),
                a,
            ));
        }
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClipAction {
    Paste,
    PastePlain,
    Copy,
    TogglePin,
    MergePicked,
    Delete,
    ClearUnpinned,
    BackToSearch,
}

fn clip_actions(
    entry: Option<&Entry>,
    picked_len: usize,
    confirm_clear: bool,
) -> Vec<(ClipAction, &'static str, &'static str, bool)> {
    let mut list = Vec::with_capacity(8);
    if let Some(entry) = entry {
        list.push((ClipAction::Paste, "Paste", "Enter", false));
        if entry.rich {
            list.push((
                ClipAction::PastePlain,
                "Paste as Plain Text",
                "Ctrl+Shift+Enter",
                false,
            ));
        }
        list.push((ClipAction::Copy, "Copy to Clipboard", "Ctrl+C", false));
        list.push((
            ClipAction::TogglePin,
            if entry.pinned { "Unpin Entry" } else { "Pin Entry" },
            "Ctrl+P",
            false,
        ));
    }
    if picked_len >= 2 {
        list.push((ClipAction::MergePicked, "Merge Picked Entries", "Ctrl+M", false));
    }
    if entry.is_some() {
        list.push((ClipAction::Delete, "Delete Entry", "Ctrl+Del", true));
    }
    list.push((
        ClipAction::ClearUnpinned,
        if confirm_clear {
            "Confirm Clear Unpinned?"
        } else {
            "Clear Unpinned History"
        },
        "",
        true,
    ));
    list.push((ClipAction::BackToSearch, "Back to Search", "Esc", false));
    list
}

fn subtle_surface(colours: &RowColours) -> Hsla {
    if let Some(s) = colours.spectral {
        s.elevated
    } else if colours.light {
        gpui_kit::hsla(0.0, 0.0, 1.0, 0.62)
    } else {
        gpui_kit::hsla(0.0, 0.0, 1.0, 0.06)
    }
}

fn active_fill(colours: &RowColours) -> Hsla {
    if let Some(s) = colours.spectral {
        s.selected_fill
    } else {
        colours.selected
    }
}

fn active_border(colours: &RowColours) -> Hsla {
    if let Some(s) = colours.spectral {
        s.slab_edge
    } else if colours.light {
        gpui_kit::hsla(colours.accent.h, colours.accent.s, colours.accent.l, 0.35)
    } else {
        colours.accent
    }
}

/// Crisp 11 px vector pin glyph replacing the plain 6 px circle dot on pinned rows.
fn pin_glyph(color: Hsla) -> AnyElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let x = f32::from(bounds.origin.x);
            let y = f32::from(bounds.origin.y);
            let w = f32::from(bounds.size.width);
            let h = f32::from(bounds.size.height);
            let mut b = PathBuilder::stroke(px(1.25));
            // Angled thumbtack head + needle.
            b.move_to(point(px(x + w * 0.55), px(y + h * 0.14)));
            b.line_to(point(px(x + w * 0.86), px(y + h * 0.45)));
            b.line_to(point(px(x + w * 0.58), px(y + h * 0.62)));
            b.line_to(point(px(x + w * 0.38), px(y + h * 0.42)));
            b.close();
            b.move_to(point(px(x + w * 0.46), px(y + h * 0.54)));
            b.line_to(point(px(x + w * 0.16), px(y + h * 0.84)));
            if let Ok(path) = b.build() {
                window.paint_path(path, color);
            }
        },
    )
    .size(px(12.0))
    .flex_none()
    .into_any_element()
}

/// Crisp 13 px vector privacy shield icon for the skipped-credential banner.
fn shield_glyph(color: Hsla) -> AnyElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let x = f32::from(bounds.origin.x);
            let y = f32::from(bounds.origin.y);
            let w = f32::from(bounds.size.width);
            let h = f32::from(bounds.size.height);
            let mut b = PathBuilder::stroke(px(1.3));
            b.move_to(point(px(x + w * 0.50), px(y + h * 0.10)));
            b.line_to(point(px(x + w * 0.86), px(y + h * 0.24)));
            b.line_to(point(px(x + w * 0.82), px(y + h * 0.58)));
            b.line_to(point(px(x + w * 0.50), px(y + h * 0.90)));
            b.line_to(point(px(x + w * 0.18), px(y + h * 0.58)));
            b.line_to(point(px(x + w * 0.14), px(y + h * 0.24)));
            b.close();
            if let Ok(path) = b.build() {
                window.paint_path(path, color);
            }
        },
    )
    .size(px(13.0))
    .flex_none()
    .into_any_element()
}

impl LauncherView {
    /// Enters the embedded Clipboard History view, clearing the search field
    /// and loading entries, count, collections, and any skipped-credential notice.
    pub fn open_clipboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_embedded_images(window, cx);
        self.menu = None;
        self.panel = None;
        self.not_drawn = None;
        self.status.clear();
        self.mode = LauncherMode::Clipboard(ClipboardState::default());
        self.field.update(cx, |field, cx| {
            field.set_value("", window, cx);
            field.set_placeholder("Search clipboard history...", window, cx);
            field.focus(window, cx);
        });
        self.clipboard_refresh(cx);
        self.settle(cx);
        cx.notify();
    }

    /// Called on `ClipboardChanged` bus events. Refreshes immediately if visible
    /// in Clipboard mode; otherwise defers until the next summon.
    pub fn clipboard_changed(&mut self, cx: &mut Context<Self>) {
        let should_refresh = match &mut self.mode {
            LauncherMode::Clipboard(state) => {
                if self.up {
                    true
                } else {
                    state.missed_refresh = true;
                    false
                }
            }
            _ => false,
        };
        if should_refresh {
            self.clipboard_refresh(cx);
        }
    }

    /// Called on `ClipboardSkipped` bus events.
    pub fn clipboard_skipped(&mut self, skipped: Skipped, cx: &mut Context<Self>) {
        if let LauncherMode::Clipboard(state) = &mut self.mode {
            state.skipped = Some(skipped);
            cx.notify();
        }
    }

    pub(crate) fn clipboard_query_changed(&mut self, cx: &mut Context<Self>) {
        let query = self.query(cx);
        let (kind, gen) = if let LauncherMode::Clipboard(state) = &mut self.mode {
            state.query = query.clone();
            state.search_gen += 1;
            state.pending_enter = None;
            state.actions_open = false;
            state.confirm_clear = false;
            (state.kind_param(), state.search_gen)
        } else {
            return;
        };
        // Fast search-only path on keystrokes (avoids 4x SQLite/threadpool hops per letter).
        let search_ans = self.brain.clipboard_search(query, kind);
        cx.spawn(async move |view, cx| {
            polled("search clipboard entries", async move {
                let found = search_ans.await;
                let _ = view.update(cx, |view, cx| {
                    let (selected_id, fire_pending) = {
                        let LauncherMode::Clipboard(state) = &mut view.mode else {
                            return;
                        };
                        if state.search_gen != gen {
                            return;
                        }
                        state.loading = false;
                        state.answered_gen = gen;
                        match found {
                            Ok(entries) => {
                                state.entries = entries;
                                state.selected = 0;
                                state.scroll_top = 0.0;
                            }
                            Err(why) => {
                                view.status = why;
                                state.entries.clear();
                            }
                        }
                        state.rebuild_lines(now_unix_seconds());
                        let fire = state
                            .pending_enter
                            .take()
                            .filter(|(g, _, _)| *g == gen)
                            .map(|(_, paste, plain)| (paste, plain));
                        (state.selected_entry().map(|e| e.id), fire)
                    };
                    if let Some((paste, plain)) = fire_pending {
                        view.clipboard_paste_selected(paste, plain, cx);
                    } else if let Some(id) = selected_id {
                        view.clipboard_load_detail(id, cx);
                    } else if let LauncherMode::Clipboard(state) = &mut view.mode {
                        state.detail_gen += 1;
                        state.detail = None;
                        state.stash_images();
                    }
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    pub(crate) fn clipboard_refresh(&mut self, cx: &mut Context<Self>) {
        let (query, kind, gen) = if let LauncherMode::Clipboard(state) = &mut self.mode {
            state.search_gen += 1;
            state.missed_refresh = false;
            (state.query.clone(), state.kind_param(), state.search_gen)
        } else {
            return;
        };
        let search_ans = self.brain.clipboard_search(query, kind);
        let count_ans = self.brain.clipboard_count();
        let skipped_ans = self.brain.clipboard_last_skipped();
        let cols_ans = self.brain.clipboard_collections();
        cx.spawn(async move |view, cx| {
            polled("refresh clipboard history", async move {
                let found = search_ans.await;
                let count = count_ans.await;
                let skipped = skipped_ans.await;
                let cols = cols_ans.await;
                let _ = view.update(cx, |view, cx| {
                    let (selected_id, fire_pending) = {
                        let LauncherMode::Clipboard(state) = &mut view.mode else {
                            return;
                        };
                        if state.search_gen != gen {
                            return;
                        }
                        state.loading = false;
                        state.answered_gen = gen;
                        if let Ok(total) = count {
                            state.total_count = total;
                        }
                        state.skipped = skipped;
                        if let Ok(list) = cols {
                            state.collections = list;
                        }
                        match found {
                            Ok(entries) => {
                                let prev_id = state.selected_entry().map(|e| e.id);
                                state.entries = entries;
                                if let Some(prev) = prev_id {
                                    if let Some(pos) = state.entries.iter().position(|e| e.id == prev)
                                    {
                                        state.selected = pos;
                                    } else {
                                        state.selected = 0;
                                    }
                                } else {
                                    state.selected = 0;
                                }
                            }
                            Err(why) => {
                                view.status = why;
                                state.entries.clear();
                            }
                        }
                        state.rebuild_lines(now_unix_seconds());
                        state.reveal_selected();
                        let fire = state
                            .pending_enter
                            .take()
                            .filter(|(g, _, _)| *g == gen)
                            .map(|(_, paste, plain)| (paste, plain));
                        (state.selected_entry().map(|e| e.id), fire)
                    };
                    if let Some((paste, plain)) = fire_pending {
                        view.clipboard_paste_selected(paste, plain, cx);
                    } else if let Some(id) = selected_id {
                        view.clipboard_load_detail(id, cx);
                    } else if let LauncherMode::Clipboard(state) = &mut view.mode {
                        state.detail_gen += 1;
                        state.detail = None;
                        state.stash_images();
                    }
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    pub(crate) fn clipboard_load_detail(&mut self, id: i64, cx: &mut Context<Self>) {
        let gen = if let LauncherMode::Clipboard(state) = &mut self.mode {
            state.detail_gen += 1;
            state.detail_gen
        } else {
            return;
        };
        let answer = self.brain.clipboard_entry(id);
        cx.spawn(async move |view, cx| {
            polled("load clipboard detail", async move {
                let detail = answer.await;
                let _ = view.update(cx, |view, cx| {
                    if !view.up {
                        return;
                    }
                    let LauncherMode::Clipboard(state) = &mut view.mode else {
                        return;
                    };
                    if state.detail_gen != gen {
                        return;
                    }
                    state.stash_images();
                    if let Ok(Some(raw)) = detail {
                        state.preview_image = raw
                            .image_png
                            .as_ref()
                            .filter(|b| !b.is_empty())
                            .map(|bytes| Arc::new(Image::from_bytes(ImageFormat::Png, bytes.clone())));
                        state.app_icon_image = raw
                            .app_icon_png
                            .as_ref()
                            .filter(|b| !b.is_empty())
                            .map(|bytes| Arc::new(Image::from_bytes(ImageFormat::Png, bytes.clone())));
                        state.detail = Some(raw);
                    } else {
                        state.detail = None;
                    }
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    pub(crate) fn clipboard_select(&mut self, idx: usize, cx: &mut Context<Self>) {
        let target_id = if let LauncherMode::Clipboard(state) = &mut self.mode {
            if state.entries.is_empty() {
                return;
            }
            let clamped = idx.min(state.entries.len() - 1);
            if clamped == state.selected && state.detail.is_some() {
                return;
            }
            state.selected = clamped;
            state.reveal_selected();
            state.preview_scroll.set_offset(point(px(0.0), px(0.0)));
            state.entries.get(clamped).map(|e| e.id)
        } else {
            return;
        };
        if let Some(id) = target_id {
            self.clipboard_load_detail(id, cx);
        }
        cx.notify();
    }

    fn clipboard_cycle_kind(&mut self, step: isize, cx: &mut Context<Self>) {
        if let LauncherMode::Clipboard(state) = &mut self.mode {
            let len = KIND_FILTERS.len() as isize;
            state.kind_idx = (state.kind_idx as isize + step).rem_euclid(len) as usize;
            state.selected = 0;
            state.scroll_top = 0.0;
        } else {
            return;
        }
        self.clipboard_refresh(cx);
    }

    fn clipboard_paste_selected(&mut self, paste: bool, plain: bool, cx: &mut Context<Self>) {
        let id = if let LauncherMode::Clipboard(state) = &mut self.mode {
            if state.answered_gen != state.search_gen {
                state.pending_enter = Some((state.search_gen, paste, plain));
                return;
            }
            let Some(entry) = state.selected_entry() else {
                return;
            };
            entry.id
        } else {
            return;
        };
        let answer = self.brain.clipboard_paste(id, paste, plain);
        cx.spawn(async move |view, cx| {
            polled("paste clipboard entry", async move {
                let res = answer.await;
                let _ = view.update(cx, |view, cx| {
                    match res {
                        Ok(()) => {
                            view.status = if paste {
                                if plain {
                                    "Pasted as plain text".to_string()
                                } else {
                                    "Pasted".to_string()
                                }
                            } else {
                                "Copied to clipboard".to_string()
                            };
                        }
                        Err(why) => view.status = why,
                    }
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    fn clipboard_toggle_pin(&mut self, cx: &mut Context<Self>) {
        let (id, next_pin) = if let LauncherMode::Clipboard(state) = &self.mode {
            let Some(entry) = state.selected_entry() else {
                return;
            };
            (entry.id, !entry.pinned)
        } else {
            return;
        };
        let answer = self.brain.clipboard_pin(id, next_pin);
        cx.spawn(async move |view, cx| {
            polled("pin clipboard entry", async move {
                let res = answer.await;
                let _ = view.update(cx, |view, cx| {
                    match res {
                        Ok(()) => {
                            view.status = if next_pin {
                                "Pinned entry".to_string()
                            } else {
                                "Unpinned entry".to_string()
                            };
                            view.clipboard_refresh(cx);
                        }
                        Err(why) => {
                            view.status = why;
                            cx.notify();
                        }
                    }
                });
            })
            .await
        })
        .detach();
    }

    fn clipboard_delete_selected(&mut self, cx: &mut Context<Self>) {
        let id = if let LauncherMode::Clipboard(state) = &mut self.mode {
            let Some(entry) = state.selected_entry() else {
                return;
            };
            let id = entry.id;
            state.picked.retain(|x| *x != id);
            id
        } else {
            return;
        };
        let answer = self.brain.clipboard_delete(id);
        cx.spawn(async move |view, cx| {
            polled("delete clipboard entry", async move {
                let res = answer.await;
                let _ = view.update(cx, |view, cx| {
                    match res {
                        Ok(()) => {
                            view.status = "Deleted entry".to_string();
                            view.clipboard_refresh(cx);
                        }
                        Err(why) => {
                            view.status = why;
                            cx.notify();
                        }
                    }
                });
            })
            .await
        })
        .detach();
    }

    fn clipboard_clear_unpinned(&mut self, cx: &mut Context<Self>) {
        let answer = self.brain.clipboard_clear(false);
        cx.spawn(async move |view, cx| {
            polled("clear unpinned clipboard", async move {
                let res = answer.await;
                let _ = view.update(cx, |view, cx| {
                    match res {
                        Ok(n) => {
                            if let LauncherMode::Clipboard(state) = &mut view.mode {
                                state.picked.retain(|id| {
                                    state
                                        .entries
                                        .iter()
                                        .any(|e| e.id == *id && e.pinned)
                                });
                            }
                            view.status = format!("Cleared {n} unpinned entries");
                            view.clipboard_refresh(cx);
                        }
                        Err(why) => {
                            view.status = why;
                            cx.notify();
                        }
                    }
                });
            })
            .await
        })
        .detach();
    }

    fn clipboard_keep_current(&mut self, cx: &mut Context<Self>) {
        let answer = self.brain.clipboard_keep_current();
        cx.spawn(async move |view, cx| {
            polled("keep skipped clipboard entry", async move {
                let res = answer.await;
                let _ = view.update(cx, |view, cx| {
                    match res {
                        Ok(()) => {
                            if let LauncherMode::Clipboard(s) = &mut view.mode {
                                s.skipped = None;
                            }
                            view.status = "Saved to clipboard history".to_string();
                            view.clipboard_refresh(cx);
                        }
                        Err(why) => {
                            view.status = why;
                            cx.notify();
                        }
                    }
                });
            })
            .await
        })
        .detach();
    }

    fn clipboard_merge_picked(&mut self, cx: &mut Context<Self>) {
        let ids = if let LauncherMode::Clipboard(state) = &self.mode {
            if state.picked.len() < 2 {
                return;
            }
            state.picked.clone()
        } else {
            return;
        };
        let count = ids.len();
        let answer = self.brain.clipboard_merge(ids, "\n".to_string());
        cx.spawn(async move |view, cx| {
            polled("merge clipboard entries", async move {
                let res = answer.await;
                let _ = view.update(cx, |view, cx| {
                    match res {
                        Ok(merged) => {
                            if let LauncherMode::Clipboard(s) = &mut view.mode {
                                s.picked.clear();
                            }
                            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(merged));
                            view.status = format!("Merged {count} entries to clipboard");
                        }
                        Err(why) => view.status = why,
                    }
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    fn run_clip_action(
        &mut self,
        action: ClipAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if action == ClipAction::ClearUnpinned {
            let armed = if let LauncherMode::Clipboard(state) = &mut self.mode {
                if !state.confirm_clear {
                    state.confirm_clear = true;
                    cx.notify();
                    return;
                }
                state.confirm_clear = false;
                state.actions_open = false;
                true
            } else {
                false
            };
            if armed {
                self.clipboard_clear_unpinned(cx);
            }
            return;
        }
        if let LauncherMode::Clipboard(state) = &mut self.mode {
            state.actions_open = false;
            state.confirm_clear = false;
        }
        match action {
            ClipAction::Paste => self.clipboard_paste_selected(true, false, cx),
            ClipAction::PastePlain => self.clipboard_paste_selected(true, true, cx),
            ClipAction::Copy => self.clipboard_paste_selected(false, false, cx),
            ClipAction::TogglePin => self.clipboard_toggle_pin(cx),
            ClipAction::MergePicked => self.clipboard_merge_picked(cx),
            ClipAction::Delete => self.clipboard_delete_selected(cx),
            ClipAction::ClearUnpinned => {}
            ClipAction::BackToSearch => self.exit_subview_to_root(window, cx),
        }
    }

    /// Keyboard handler while [`LauncherMode::Clipboard`] is active.
    pub(crate) fn clipboard_key(
        &mut self,
        input: &KeyInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let plain = !input.ctrl && !input.alt && !input.shift && !input.meta;

        // Actions drawer intercepts first.
        if let LauncherMode::Clipboard(state) = &self.mode {
            if state.actions_open {
                let actions = clip_actions(
                    state.selected_entry(),
                    state.picked.len(),
                    state.confirm_clear,
                );
                match input.key.as_str() {
                    "Escape" => {
                        if let LauncherMode::Clipboard(s) = &mut self.mode {
                            s.actions_open = false;
                            s.confirm_clear = false;
                        }
                        cx.notify();
                        return true;
                    }
                    "k" | "K" if input.ctrl && !input.alt && !input.meta => {
                        if let LauncherMode::Clipboard(s) = &mut self.mode {
                            s.actions_open = false;
                            s.confirm_clear = false;
                        }
                        cx.notify();
                        return true;
                    }
                    "Down" | "ArrowDown" => {
                        if let LauncherMode::Clipboard(s) = &mut self.mode {
                            if !actions.is_empty() {
                                s.action_selected = (s.action_selected + 1) % actions.len();
                                s.confirm_clear = false;
                            }
                        }
                        cx.notify();
                        return true;
                    }
                    "Up" | "ArrowUp" => {
                        if let LauncherMode::Clipboard(s) = &mut self.mode {
                            if !actions.is_empty() {
                                s.action_selected = if s.action_selected == 0 {
                                    actions.len() - 1
                                } else {
                                    s.action_selected - 1
                                };
                                s.confirm_clear = false;
                            }
                        }
                        cx.notify();
                        return true;
                    }
                    "Enter" => {
                        let chosen = if let LauncherMode::Clipboard(s) = &self.mode {
                            actions.get(s.action_selected).map(|(a, ..)| *a)
                        } else {
                            None
                        };
                        if let Some(act) = chosen {
                            self.run_clip_action(act, window, cx);
                        }
                        return true;
                    }
                    _ => return true,
                }
            }
        }

        // Ctrl+K toggles actions drawer.
        if input.ctrl && !input.alt && !input.meta && matches!(input.key.as_str(), "k" | "K") {
            if let LauncherMode::Clipboard(state) = &mut self.mode {
                state.actions_open = !state.actions_open;
                state.action_selected = 0;
                state.confirm_clear = false;
            }
            cx.notify();
            return true;
        }

        // Ctrl+T / Ctrl+Shift+T cycles kind filter.
        if input.ctrl && !input.alt && !input.meta && matches!(input.key.as_str(), "t" | "T") {
            self.clipboard_cycle_kind(if input.shift { -1 } else { 1 }, cx);
            return true;
        }

        // Ctrl+P toggles pin.
        if input.ctrl && !input.alt && !input.shift && !input.meta && matches!(input.key.as_str(), "p" | "P")
        {
            self.clipboard_toggle_pin(cx);
            return true;
        }

        // Ctrl+M merges picked entries.
        if input.ctrl && !input.alt && !input.shift && !input.meta && matches!(input.key.as_str(), "m" | "M")
        {
            self.clipboard_merge_picked(cx);
            return true;
        }

        // Ctrl+C copies selected entry when no search text is selected.
        if input.ctrl
            && !input.alt
            && !input.shift
            && !input.meta
            && matches!(input.key.as_str(), "c" | "C")
            && self.selection(cx).is_empty()
        {
            self.clipboard_paste_selected(false, false, cx);
            return true;
        }

        // Ctrl+Shift+Enter pastes as plain text.
        if input.ctrl && input.shift && !input.alt && !input.meta && input.key == "Enter" {
            self.clipboard_paste_selected(true, true, cx);
            return true;
        }

        // Ctrl+Delete deletes selected unpinned entry ONLY when search query is empty
        // (so Ctrl+Delete while typing keeps standard Windows delete-next-word behavior).
        if input.ctrl && !input.alt && !input.meta && input.key == "Delete" && self.query(cx).is_empty()
        {
            let is_pinned = matches!(
                &self.mode,
                LauncherMode::Clipboard(s) if s.selected_entry().is_some_and(|e| e.pinned)
            );
            if is_pinned && !input.shift {
                self.status = "Pinned entry protected. Unpin or use Actions -> Delete.".to_string();
                cx.notify();
            } else {
                self.clipboard_delete_selected(cx);
            }
            return true;
        }

        match input.key.as_str() {
            "Escape" => {
                let (has_picked, has_kind) = if let LauncherMode::Clipboard(s) = &self.mode {
                    (!s.picked.is_empty(), s.kind_idx != 0)
                } else {
                    (false, false)
                };
                if has_picked {
                    if let LauncherMode::Clipboard(s) = &mut self.mode {
                        s.picked.clear();
                    }
                    cx.notify();
                } else if !self.query(cx).is_empty() {
                    self.field
                        .update(cx, |field, cx| field.set_value("", window, cx));
                    self.clipboard_query_changed(cx);
                } else if has_kind {
                    if let LauncherMode::Clipboard(s) = &mut self.mode {
                        s.kind_idx = 0;
                    }
                    self.clipboard_refresh(cx);
                } else {
                    self.exit_subview_to_root(window, cx);
                }
                true
            }
            "Enter" if plain => {
                self.clipboard_paste_selected(true, false, cx);
                true
            }
            "Down" | "ArrowDown" => {
                let (next_idx, picked_changed) = if let LauncherMode::Clipboard(s) = &mut self.mode {
                    let prev_id = s.selected_entry().map(|e| e.id);
                    let next = (s.selected + 1).min(s.entries.len().saturating_sub(1));
                    let next_id = s.entries.get(next).map(|e| e.id);
                    let mut changed = false;
                    if input.shift {
                        if let Some(id) = prev_id {
                            if !s.picked.contains(&id) {
                                s.picked.push(id);
                                changed = true;
                            }
                        }
                        if let Some(id) = next_id {
                            if !s.picked.contains(&id) {
                                s.picked.push(id);
                                changed = true;
                            }
                        }
                    }
                    (next, changed)
                } else {
                    return true;
                };
                self.clipboard_select(next_idx, cx);
                if picked_changed {
                    cx.notify();
                }
                true
            }
            "Up" | "ArrowUp" => {
                let (next_idx, picked_changed) = if let LauncherMode::Clipboard(s) = &mut self.mode {
                    let prev_id = s.selected_entry().map(|e| e.id);
                    let next = s.selected.saturating_sub(1);
                    let next_id = s.entries.get(next).map(|e| e.id);
                    let mut changed = false;
                    if input.shift {
                        if let Some(id) = prev_id {
                            if !s.picked.contains(&id) {
                                s.picked.push(id);
                                changed = true;
                            }
                        }
                        if let Some(id) = next_id {
                            if !s.picked.contains(&id) {
                                s.picked.push(id);
                                changed = true;
                            }
                        }
                    }
                    (next, changed)
                } else {
                    return true;
                };
                self.clipboard_select(next_idx, cx);
                if picked_changed {
                    cx.notify();
                }
                true
            }
            "PageDown" => {
                let next = if let LauncherMode::Clipboard(s) = &self.mode {
                    (s.selected + 8).min(s.entries.len().saturating_sub(1))
                } else {
                    return true;
                };
                self.clipboard_select(next, cx);
                true
            }
            "PageUp" => {
                let next = if let LauncherMode::Clipboard(s) = &self.mode {
                    s.selected.saturating_sub(8)
                } else {
                    return true;
                };
                self.clipboard_select(next, cx);
                true
            }
            _ => false,
        }
    }

    /// Renders the right-side Kind filter pill (and optional picked count pill)
    /// inside the launcher search bar while Clipboard History mode is active.
    pub(crate) fn draw_clipboard_header_controls(&self, cx: &mut Context<Self>) -> AnyElement {
        let LauncherMode::Clipboard(state) = &self.mode else {
            return div().into_any_element();
        };
        let colours = self.colours;
        let kind_label = state.kind_label();
        let kind_filtered = state.kind_idx != 0;
        let hovered = state.hovered_kind;
        let picked_len = state.picked.len();

        let pill_bg = if kind_filtered {
            active_fill(&colours)
        } else if hovered {
            colours.hover
        } else {
            subtle_surface(&colours)
        };
        let pill_border = if kind_filtered {
            active_border(&colours)
        } else {
            colours.hairline
        };

        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(6.0))
            .when(picked_len > 0, |this| {
                this.child(
                    div()
                        .id("clipboard-picked-pill")
                        .h(px(26.0))
                        .px(px(8.0))
                        .rounded(px(7.0))
                        .bg(colours.info_fill)
                        .border_1()
                        .border_color(colours.info_rim)
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .text_size(px(11.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(colours.info)
                        .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                            guard("merge picked clipboard", || {
                                view.clipboard_merge_picked(cx);
                            })
                        }))
                        .child(if picked_len >= 2 {
                            format!("Merge {picked_len} (Ctrl+M)")
                        } else {
                            format!("{picked_len} picked")
                        }),
                )
            })
            .child(
                div()
                    .id("clipboard-kind-filter")
                    .debug_selector(|| "clipboard-kind-filter".to_string())
                    .h(px(26.0))
                    .px(px(9.0))
                    .rounded(px(7.0))
                    .bg(pill_bg)
                    .border_1()
                    .border_color(pill_border)
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .cursor_pointer()
                    .on_hover(cx.listener(|view, over: &bool, _, cx| {
                        guard("hover clipboard kind filter", || {
                            if let LauncherMode::Clipboard(s) = &mut view.mode {
                                s.hovered_kind = *over;
                                cx.notify();
                            }
                        })
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|view, _: &MouseDownEvent, _, cx| {
                            guard("cycle clipboard kind backward", || {
                                view.clipboard_cycle_kind(-1, cx);
                            })
                        }),
                    )
                    .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                        guard("cycle clipboard kind filter", || {
                            view.clipboard_cycle_kind(1, cx);
                        })
                    }))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if kind_filtered {
                                colours.text
                            } else {
                                colours.meta
                            })
                            .child(kind_label),
                    )
                    .child(
                        div()
                            .text_size(px(10.0))
                            .text_color(colours.meta)
                            .child("Ctrl+T"),
                    ),
            )
            .into_any_element()
    }

    /// Renders the split-pane Clipboard History body.
    pub(crate) fn draw_clipboard_body(
        &mut self,
        viewport_height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colours = self.colours;
        let mono_font = crate::ui::launcher::mono_font().family;
        let now_secs = now_unix_seconds();

        // Flush any stale GPU images from previous selections now that we have `window`.
        if let LauncherMode::Clipboard(state) = &mut self.mode {
            state.flush_stale_images(window, cx);
        }

        let (
            skipped,
            collections,
            hovered_keep,
            hovered_dismiss,
            hovered_col,
            list_viewport,
            visible_lines,
            scroll_top,
            content_height,
            selected_idx,
            hovered_row,
            entries_empty,
            loading,
            selected_entry,
            detail,
            preview_image,
            app_icon_image,
            preview_scroll,
            picked,
            actions_open,
            action_selected,
            hovered_action,
            confirm_clear,
        ) = {
            let LauncherMode::Clipboard(state) = &mut self.mode else {
                return div().into_any_element();
            };
            let banner_h = if state.skipped.is_some() { 34.0 } else { 0.0 };
            let cols_h = if !state.collections.is_empty() { 30.0 } else { 0.0 };
            let list_vp = (viewport_height - banner_h - cols_h).max(100.0);
            if (state.viewport - list_vp).abs() > 0.5 {
                state.viewport = list_vp;
                state.clamp_scroll();
            }
            let top_vis = state.scroll_top - ROW_H;
            let bot_vis = state.scroll_top + state.viewport + ROW_H;
            let mut slice = Vec::new();
            for (line_idx, line) in state.lines.iter().enumerate() {
                let y = state.line_tops[line_idx];
                let h = line.height();
                if y + h >= top_vis && y <= bot_vis {
                    match *line {
                        ClipLine::Heading(h) => slice.push((y, Ok(h))),
                        ClipLine::Item(idx) => {
                            let e = &state.entries[idx];
                            slice.push((
                                y,
                                Err((
                                    idx,
                                    e.id,
                                    e.kind,
                                    e.pinned,
                                    single_line_preview(e),
                                    if e.kind == Kind::Color {
                                        parse_css_color(&e.text)
                                    } else {
                                        None
                                    },
                                )),
                            ));
                        }
                    }
                }
            }
            (
                state.skipped.clone(),
                state.collections.clone(),
                state.hovered_keep,
                state.hovered_dismiss,
                state.hovered_collection,
                list_vp,
                slice,
                state.scroll_top,
                state.content_height,
                state.selected,
                state.hovered_row,
                state.entries.is_empty(),
                state.loading,
                state.selected_entry().cloned(),
                state.detail.clone(),
                state.preview_image.clone(),
                state.app_icon_image.clone(),
                state.preview_scroll.clone(),
                state.picked.clone(),
                state.actions_open,
                state.action_selected,
                state.hovered_action,
                state.confirm_clear,
            )
        };

        // 1. Optional skipped-credential banner (shield icon + calm Dismiss primary, quieter Save it anyway).
        let skipped_banner = skipped.map(|skip| {
            let banner_bg = if colours.light {
                colours.info_fill
            } else {
                gpui_kit::hsla(colours.info.h, colours.info.s * 0.45, 0.17, 1.0)
            };
            div()
                .h(px(34.0))
                .w_full()
                .flex_none()
                .px(px(12.0))
                .bg(banner_bg)
                .border_b_1()
                .border_color(colours.info_rim)
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .child(shield_glyph(colours.info))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(colours.text)
                                .child(format!(
                                    "Skipped a {} ({} chars) for your privacy.",
                                    skip.what, skip.length
                                )),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .id("clipboard-keep-skipped")
                                .h(px(22.0))
                                .px(px(8.0))
                                .rounded(px(5.0))
                                .bg(if hovered_keep {
                                    colours.hover
                                } else {
                                    gpui_kit::transparent_black()
                                })
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .text_size(px(11.0))
                                .text_color(colours.meta)
                                .on_hover(cx.listener(|view, over: &bool, _, cx| {
                                    guard("hover keep skipped", || {
                                        if let LauncherMode::Clipboard(s) = &mut view.mode {
                                            s.hovered_keep = *over;
                                            cx.notify();
                                        }
                                    })
                                }))
                                .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                                    guard("keep skipped clipboard", || {
                                        view.clipboard_keep_current(cx);
                                    })
                                }))
                                .child("Save it anyway"),
                        )
                        .child(
                            div()
                                .id("clipboard-dismiss-skipped")
                                .h(px(22.0))
                                .px(px(8.0))
                                .rounded(px(5.0))
                                .bg(if hovered_dismiss {
                                    active_fill(&colours)
                                } else {
                                    subtle_surface(&colours)
                                })
                                .border_1()
                                .border_color(colours.hairline_strong)
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(colours.text)
                                .on_hover(cx.listener(|view, over: &bool, _, cx| {
                                    guard("hover dismiss skipped", || {
                                        if let LauncherMode::Clipboard(s) = &mut view.mode {
                                            s.hovered_dismiss = *over;
                                            cx.notify();
                                        }
                                    })
                                }))
                                .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                                    guard("dismiss skipped banner", || {
                                        view.brain.clipboard_dismiss_skipped();
                                        if let LauncherMode::Clipboard(s) = &mut view.mode {
                                            s.skipped = None;
                                            cx.notify();
                                        }
                                    })
                                }))
                                .child("Dismiss"),
                        ),
                )
        });

        // 2. Optional collections strip.
        let collections_bar = (!collections.is_empty()).then(|| {
            let pills: Vec<AnyElement> = collections
                .iter()
                .enumerate()
                .map(|(i, col)| {
                    let name = col.name.clone();
                    let hovered = hovered_col == Some(i);
                    div()
                        .id(("clip-col", i))
                        .h(px(20.0))
                        .px(px(7.0))
                        .rounded(px(5.0))
                        .bg(if hovered {
                            colours.hover
                        } else {
                            subtle_surface(&colours)
                        })
                        .border_1()
                        .border_color(colours.hairline)
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .text_size(px(11.0))
                        .text_color(colours.meta)
                        .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                            guard("hover clipboard collection", || {
                                if let LauncherMode::Clipboard(s) = &mut view.mode {
                                    if *over {
                                        s.hovered_collection = Some(i);
                                    } else if s.hovered_collection == Some(i) {
                                        s.hovered_collection = None;
                                    }
                                    cx.notify();
                                }
                            })
                        }))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view, _: &MouseDownEvent, window, cx| {
                                guard("filter clipboard collection", || {
                                    let q = format!("tag:{name} ");
                                    view.field.update(cx, |f, cx| f.set_value(&q, window, cx));
                                    view.clipboard_query_changed(cx);
                                })
                            }),
                        )
                        .child(format!("{} ({})", col.name, col.count))
                        .into_any_element()
                })
                .collect();

            div()
                .h(px(30.0))
                .w_full()
                .flex_none()
                .px(px(10.0))
                .border_b_1()
                .border_color(colours.hairline)
                .flex()
                .items_center()
                .gap(px(5.0))
                .overflow_hidden()
                .children(pills)
        });

        // 3. Left grouped virtualized list.
        let heading_ink = colours.spectral.map(|s| s.heading).unwrap_or(colours.meta);
        let mut positioned_lines: Vec<AnyElement> = Vec::with_capacity(visible_lines.len());
        for (y, item) in visible_lines {
            let draw_y = y - scroll_top;
            match item {
                Ok(heading) => {
                    positioned_lines.push(
                        div()
                            .absolute()
                            .top(px(draw_y))
                            .left(px(LIST_PAD_X + 4.0))
                            .right(px(LIST_PAD_X))
                            .h(px(HEADING_H))
                            .flex()
                            .items_center()
                            .text_size(px(10.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(heading_ink)
                            .child(heading)
                            .into_any_element(),
                    );
                }
                Err((idx, id, kind, pinned, title, color_swatch)) => {
                    let is_selected = idx == selected_idx;
                    let is_hovered = hovered_row == Some(idx);
                    let pick_pos = picked.iter().position(|x| *x == id).map(|p| p + 1);
                    let bg = if is_selected {
                        active_fill(&colours)
                    } else if is_hovered {
                        colours.hover
                    } else {
                        gpui_kit::transparent_black()
                    };
                    let border = if is_selected {
                        active_border(&colours)
                    } else {
                        gpui_kit::transparent_black()
                    };

                    let badge: AnyElement = if let Some(swatch) = color_swatch {
                        div()
                            .size(px(18.0))
                            .flex_none()
                            .rounded(px(5.0))
                            .bg(swatch)
                            .border_1()
                            .border_color(colours.hairline_strong)
                            .into_any_element()
                    } else {
                        let glyph = match kind {
                            Kind::Text => "T",
                            Kind::Link => "↗",
                            Kind::Email => "@",
                            Kind::Color => "●",
                            Kind::File => "▤",
                            Kind::Image => "▣",
                        };
                        div()
                            .size(px(18.0))
                            .flex_none()
                            .rounded(px(5.0))
                            .bg(subtle_surface(&colours))
                            .border_1()
                            .border_color(colours.hairline)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(10.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(colours.meta)
                            .child(glyph)
                            .into_any_element()
                    };

                    positioned_lines.push(
                        div()
                            .id(("clip-row", idx))
                            .debug_selector(move || format!("clip-row-{idx}"))
                            .absolute()
                            .top(px(draw_y + 1.0))
                            .left(px(LIST_PAD_X))
                            .right(px(LIST_PAD_X))
                            .h(px(ROW_H - 2.0))
                            .px(px(8.0))
                            .rounded(px(7.0))
                            .bg(bg)
                            .border_1()
                            .border_color(border)
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .cursor_pointer()
                            .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                                guard("hover clipboard row", || {
                                    if let LauncherMode::Clipboard(s) = &mut view.mode {
                                        if *over {
                                            s.hovered_row = Some(idx);
                                        } else if s.hovered_row == Some(idx) {
                                            s.hovered_row = None;
                                        }
                                        cx.notify();
                                    }
                                })
                            }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                                    guard("click clipboard row", || {
                                        if event.modifiers.control {
                                            if let LauncherMode::Clipboard(s) = &mut view.mode {
                                                s.toggle_pick(id);
                                                cx.notify();
                                            }
                                        } else if event.click_count >= 2 {
                                            view.clipboard_select(idx, cx);
                                            view.clipboard_paste_selected(true, false, cx);
                                        } else {
                                            view.clipboard_select(idx, cx);
                                        }
                                    })
                                }),
                            )
                            .child(badge)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(12.5))
                                    .text_color(colours.text)
                                    .truncate()
                                    .child(title),
                            )
                            .when_some(pick_pos, |row, num| {
                                row.child(
                                    div()
                                        .flex_none()
                                        .h(px(16.0))
                                        .min_w(px(16.0))
                                        .px(px(4.0))
                                        .rounded(px(8.0))
                                        .bg(colours.info_fill)
                                        .text_size(px(10.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(colours.info)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(num.to_string()),
                                )
                            })
                            .when(pinned && pick_pos.is_none(), |row| {
                                row.child(pin_glyph(colours.meta))
                            })
                            .into_any_element(),
                    );
                }
            }
        }

        let scrollbar = if content_height > list_viewport + 1.0 {
            let ratio = (list_viewport / content_height).clamp(0.08, 1.0);
            let thumb_h = (list_viewport * ratio).max(24.0);
            let max_scroll = (content_height - list_viewport).max(1.0);
            let thumb_y = (scroll_top / max_scroll) * (list_viewport - thumb_h);
            Some(
                div()
                    .absolute()
                    .top(px(thumb_y))
                    .right(px(2.0))
                    .w(px(3.5))
                    .h(px(thumb_h))
                    .rounded(px(2.0))
                    .bg(colours.thumb),
            )
        } else {
            None
        };

        let left_pane = div()
            .id("clipboard-list")
            .debug_selector(|| "clipboard-list".to_string())
            .w(px(LIST_WIDTH))
            .h_full()
            .flex_none()
            .relative()
            .overflow_hidden()
            .border_r_1()
            .border_color(colours.hairline)
            .on_scroll(cx.listener(|view, event: &ScrollEvent, _, cx| {
                guard("scroll clipboard list", || {
                    let dy = match event.delta {
                        gpui_kit::ScrollDelta::Lines(delta) => delta.y * 36.0,
                        gpui_kit::ScrollDelta::Pixels(delta) => f32::from(delta.y),
                    };
                    if let LauncherMode::Clipboard(s) = &mut view.mode {
                        s.wheel(dy);
                        cx.notify();
                    }
                })
            }))
            .when(entries_empty && !loading, |this| {
                this.child(
                    div()
                        .size_full()
                        .px(px(16.0))
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(5.0))
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(colours.text)
                                .child("No clipboard entries"),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_center()
                                .text_color(colours.meta)
                                .child("Copy text, links, colors, or images and they appear here."),
                        ),
                )
            })
            .when(!entries_empty, |this| {
                this.children(positioned_lines).children(scrollbar)
            });

        // 4. Right preview + metadata pane.
        let active_entry = detail
            .as_ref()
            .map(|d| &d.entry)
            .or(selected_entry.as_ref());

        let right_pane = div()
            .id("clipboard-preview")
            .debug_selector(|| "clipboard-preview".to_string())
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .when_some(active_entry, |this, entry| {
                let preview_content: AnyElement = match entry.kind {
                    Kind::Image => {
                        if let Some(image_handle) = preview_image.clone() {
                            div()
                                .size_full()
                                .p(px(14.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    div()
                                        .rounded(px(8.0))
                                        .overflow_hidden()
                                        .border_1()
                                        .border_color(colours.hairline)
                                        .bg(subtle_surface(&colours))
                                        .p(px(3.0))
                                        .child(
                                            img(image_handle)
                                                .rounded(px(5.0))
                                                .max_w(px(360.0))
                                                .max_h(px(180.0))
                                                .object_fit(ObjectFit::Contain),
                                        ),
                                )
                                .into_any_element()
                        } else {
                            div()
                                .size_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(12.0))
                                .text_color(colours.meta)
                                .child(entry.text.clone())
                                .into_any_element()
                        }
                    }
                    Kind::Color => {
                        let swatch = parse_css_color(&entry.text)
                            .unwrap_or_else(|| subtle_surface(&colours));
                        div()
                            .size_full()
                            .p(px(18.0))
                            .flex()
                            .flex_col()
                            .items_center()
                            .justify_center()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .w(px(160.0))
                                    .h(px(92.0))
                                    .rounded(px(12.0))
                                    .bg(swatch)
                                    .border_1()
                                    .border_color(colours.hairline_strong),
                            )
                            .child(
                                div()
                                    .font_family(mono_font.clone())
                                    .text_size(px(14.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(colours.text)
                                    .child(entry.text.trim().to_string()),
                            )
                            .into_any_element()
                    }
                    _ => {
                        let use_mono = matches!(entry.kind, Kind::Link | Kind::File | Kind::Email)
                            || entry.text.contains("```")
                            || entry.text.contains("fn ")
                            || entry.text.contains("const ");
                        let shown_text: String = if entry.text.chars().count() > 6000 {
                            let mut s: String = entry.text.chars().take(6000).collect();
                            s.push_str("\n...");
                            s
                        } else {
                            entry.text.clone()
                        };
                        div()
                            .id("clipboard-text-scroll")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&preview_scroll)
                            .p(px(14.0))
                            .child(
                                div()
                                    .w_full()
                                    .when(use_mono, |el| el.font_family(mono_font.clone()))
                                    .text_size(px(if use_mono { 12.0 } else { 13.0 }))
                                    .line_height(px(19.0))
                                    .text_color(colours.text)
                                    .child(shown_text),
                            )
                            .into_any_element()
                    }
                };

                // Metadata rows.
                let chars = entry.text.chars().count();
                let words = entry.text.split_whitespace().count();
                let source_name = entry
                    .app
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Unknown")
                    .to_string();
                let copied_rel = relative_time(now_secs, entry.last_seen);
                let size_text = if entry.kind == Kind::Image {
                    format_bytes(entry.bytes)
                } else {
                    format!("{chars} chars · {words} words")
                };

                let meta_row = |label: &'static str, value: AnyElement| {
                    div()
                        .h(px(21.0))
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(colours.meta)
                                .flex_none()
                                .child(label),
                        )
                        .child(value)
                };

                let source_val = div()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .min_w_0()
                    .when_some(app_icon_image.clone(), |row, icon| {
                        row.child(
                            img(icon)
                                .size(px(13.0))
                                .rounded(px(3.0))
                                .flex_none(),
                        )
                    })
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(colours.text)
                            .truncate()
                            .child(source_name),
                    )
                    .into_any_element();

                let info_table = div()
                    .w_full()
                    .flex_none()
                    .px(px(12.0))
                    .py(px(8.0))
                    .border_t_1()
                    .border_color(colours.hairline)
                    .child(
                        div()
                            .w_full()
                            .px(px(10.0))
                            .py(px(7.0))
                            .rounded(px(8.0))
                            .bg(subtle_surface(&colours))
                            .border_1()
                            .border_color(colours.hairline)
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(heading_ink)
                                    .mb(px(2.0))
                                    .child("Information"),
                            )
                            .child(meta_row("Source", source_val))
                            .child(div().h(px(1.0)).w_full().bg(colours.hairline))
                            .child(meta_row(
                                "Content Type",
                                div()
                                    .text_size(px(11.5))
                                    .text_color(colours.text)
                                    .child(kind_display(entry.kind, entry.rich))
                                    .into_any_element(),
                            ))
                            .child(div().h(px(1.0)).w_full().bg(colours.hairline))
                            .child(meta_row(
                                if entry.kind == Kind::Image {
                                    "Size"
                                } else {
                                    "Length"
                                },
                                div()
                                    .text_size(px(11.5))
                                    .text_color(colours.text)
                                    .child(size_text)
                                    .into_any_element(),
                            ))
                            .child(div().h(px(1.0)).w_full().bg(colours.hairline))
                            .child(meta_row(
                                "Copied",
                                div()
                                    .text_size(px(11.5))
                                    .text_color(colours.text)
                                    .child(if entry.uses > 1 {
                                        format!("{copied_rel} · {}x", entry.uses)
                                    } else {
                                        copied_rel
                                    })
                                    .into_any_element(),
                            )),
                    );

                this.child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .overflow_hidden()
                        .child(preview_content),
                )
                .child(info_table)
            })
            .when(active_entry.is_none(), |this| {
                this.items_center().justify_center().child(
                    div()
                        .text_size(px(12.0))
                        .text_color(colours.meta)
                        .child("Select an entry to preview"),
                )
            });

        // 5. Optional Ctrl+K actions drawer (using selected_entry consistently with key dispatch).
        let drawer = actions_open.then(|| {
            let actions = clip_actions(selected_entry.as_ref(), picked.len(), confirm_clear);
            let rows: Vec<AnyElement> = actions
                .into_iter()
                .enumerate()
                .map(|(idx, (act, label, hint, danger))| {
                    let selected = idx == action_selected;
                    let hovered = hovered_action == Some(idx);
                    let bg = if selected {
                        if danger {
                            colours.danger.opacity(if colours.light { 0.14 } else { 0.20 })
                        } else {
                            active_fill(&colours)
                        }
                    } else if hovered {
                        colours.hover
                    } else {
                        gpui_kit::transparent_black()
                    };
                    let ink = if danger {
                        colours.danger_text
                    } else {
                        colours.text
                    };
                    div()
                        .id(("clip-action", idx))
                        .h(px(30.0))
                        .px(px(10.0))
                        .rounded(px(6.0))
                        .flex()
                        .items_center()
                        .justify_between()
                        .cursor_pointer()
                        .bg(bg)
                        .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                            guard("hover clipboard action", || {
                                if let LauncherMode::Clipboard(s) = &mut view.mode {
                                    if *over {
                                        s.hovered_action = Some(idx);
                                        s.action_selected = idx;
                                    } else if s.hovered_action == Some(idx) {
                                        s.hovered_action = None;
                                    }
                                    cx.notify();
                                }
                            })
                        }))
                        .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                            guard("run clipboard action", || {
                                view.run_clip_action(act, window, cx);
                            })
                        }))
                        .child(div().text_size(px(12.5)).text_color(ink).child(label))
                        .when(!hint.is_empty(), |row| {
                            row.child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(colours.meta)
                                    .child(hint),
                            )
                        })
                        .into_any_element()
                })
                .collect();

            div()
                .id("clipboard-actions-backdrop")
                .absolute()
                .inset_0()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _: &MouseDownEvent, _, cx| {
                        guard("dismiss clipboard actions", || {
                            if let LauncherMode::Clipboard(s) = &mut view.mode {
                                s.actions_open = false;
                                s.confirm_clear = false;
                                cx.notify();
                            }
                        })
                    }),
                )
                .child(
                    div()
                        .id("clipboard-actions-drawer")
                        .debug_selector(|| "clipboard-actions-drawer".to_string())
                        .occlude()
                        .absolute()
                        .right(px(12.0))
                        .bottom(px(8.0))
                        .w(px(248.0))
                        .p(px(5.0))
                        .rounded(px(10.0))
                        .bg(colours.menu_fill)
                        .border_1()
                        .border_color(colours.menu_edge)
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|_, _: &MouseDownEvent, _, cx| {
                                guard("stop clipboard drawer click", || cx.stop_propagation())
                            }),
                        )
                        .children(rows),
                )
        });

        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .relative()
            .flex()
            .flex_col()
            .children(skipped_banner)
            .children(collections_bar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .child(left_pane)
                    .child(right_pane),
            )
            .children(drawer)
            .into_any_element()
    }

    /// Renders the footer chin while in Clipboard History mode.
    pub(crate) fn draw_clipboard_chin(&self, cx: &mut Context<Self>) -> AnyElement {
        let colours = self.colours;
        let left_text = if !self.status.is_empty() {
            self.status.clone()
        } else if let LauncherMode::Clipboard(state) = &self.mode {
            if state.entries.len() as i64 == state.total_count {
                format!("{} items", state.total_count)
            } else {
                format!("{} of {} items", state.entries.len(), state.total_count)
            }
        } else {
            String::new()
        };

        let enter_caps = chord_caps(&["Enter".to_string()], colours, false);
        let action_caps = chord_caps(&["Ctrl".to_string(), "K".to_string()], colours, false);

        div()
            .h(px(CHIN_HEIGHT))
            .w_full()
            .flex_none()
            .px(px(14.0))
            .bg(colours.chin)
            .border_t_1()
            .border_color(colours.hairline)
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(colours.footer)
                    .child(left_text),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .child(
                        div()
                            .id("clipboard-chin-paste")
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .cursor_pointer()
                            .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                                guard("chin paste clipboard", || {
                                    view.clipboard_paste_selected(true, false, cx);
                                })
                            }))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(colours.text)
                                    .child("Paste"),
                            )
                            .children(enter_caps),
                    )
                    .child(
                        div()
                            .id("clipboard-chin-actions")
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .cursor_pointer()
                            .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                                guard("chin toggle clipboard actions", || {
                                    if let LauncherMode::Clipboard(s) = &mut view.mode {
                                        s.actions_open = !s.actions_open;
                                        s.action_selected = 0;
                                        s.confirm_clear = false;
                                        cx.notify();
                                    }
                                })
                            }))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(colours.footer)
                                    .child("Actions"),
                            )
                            .children(action_caps),
                    ),
            )
            .into_any_element()
    }
}
