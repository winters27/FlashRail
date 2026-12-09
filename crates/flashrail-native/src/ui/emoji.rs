//! Native embedded Emoji Picker view inside [`super::launcher::LauncherView`].
//!
//! Renders an 8-column virtualized emoji grid with "Recently Used", 9 Unicode
//! category filter pills, 6 persisted skin-tone swatches, an inspect strip
//! showing name + `:shortcode:` + Unicode codepoint, and full keyboard + mouse
//! navigation in Spectral Monochrome and Frost Light.

use std::collections::HashSet;

use flashrail_core::emoji::{emoji_shortcode, Primary, Tone, CATEGORIES};
use flashrail_core::launcher::keys::KeyInput;
use flashrail_core::registry::{CommandRecord, SearchResult};
use gpui_kit::{
    div, prelude::*, px, AnyElement, ClickEvent, Context, FontWeight, Hsla, MouseButton,
    MouseDownEvent, ScrollEvent, Window,
};

use crate::ui::guard::{guard, polled};
use crate::ui::launcher::{chord_caps, LauncherMode, LauncherView, RowColours, CHIN_HEIGHT};

pub const COLUMNS: usize = 9;
const HEADING_HEIGHT: f32 = 26.0;
const CELL_ROW_HEIGHT: f32 = 54.0;
const GRID_PAD_X: f32 = 12.0;
const GRID_PAD_Y: f32 = 6.0;
const RECENT_LIMIT: usize = 9;

/// Appends Unicode Variation Selector-16 (`U+FE0F`) to single-scalar text-default
/// emoji (such as `☺` `U+263A`) so DirectWrite renders them in full-color Segoe UI Emoji.
fn color_glyph(raw: &str) -> String {
    let mut chars = raw.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        if (c as u32) < 0x1F000 {
            let mut s = String::with_capacity(raw.len() + 3);
            s.push(c);
            s.push('\u{FE0F}');
            return s;
        }
    }
    raw.to_string()
}

/// Short labels for the 9 Unicode categories in [`CATEGORIES`].
const SHORT_CATEGORIES: [&str; 9] = [
    "Smileys",
    "People",
    "Animals",
    "Food",
    "Travel",
    "Activities",
    "Objects",
    "Symbols",
    "Flags",
];

/// One emoji item in the flattened navigable grid.
#[derive(Clone, Debug)]
pub struct EmojiItem {
    pub id: String,
    pub glyph: String,
    pub name: String,
    pub category: String,
    pub shortcode: String,
}

impl EmojiItem {
    fn from_record(record: &CommandRecord) -> Self {
        let shortcode = if record.keywords.is_empty() {
            String::new()
        } else {
            format!(":{}:", record.keywords.join("_"))
        };
        Self {
            id: record.id.clone(),
            glyph: color_glyph(&record.entrypoint),
            name: record.title.clone(),
            category: record.extension_title.clone(),
            shortcode,
        }
    }

    fn from_search_result(res: &SearchResult) -> Self {
        Self {
            id: res.id.clone(),
            glyph: color_glyph(&res.entrypoint),
            name: res.title.clone(),
            category: res.extension_title.clone(),
            shortcode: emoji_shortcode(&res.id),
        }
    }

    /// Formats the Unicode codepoint(s) of this glyph, e.g. `U+1F600`.
    pub fn codepoints(&self) -> String {
        self.glyph
            .chars()
            .map(|c| format!("U+{:04X}", c as u32))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// One visual row in the virtualized emoji grid.
#[derive(Clone, Debug)]
pub enum GridRow {
    Heading(String),
    Cells { start: usize, end: usize },
}

impl GridRow {
    fn height(&self) -> f32 {
        match self {
            GridRow::Heading(_) => HEADING_HEIGHT,
            GridRow::Cells { .. } => CELL_ROW_HEIGHT,
        }
    }
}

/// Interactive state for the embedded Emoji Picker.
pub struct EmojiState {
    pub tone: Tone,
    /// True once the user explicitly picked a skin tone during this picker session.
    pub tone_changed: bool,
    /// `None` = All categories, `Some(i)` = `CATEGORIES[i]`.
    pub category: Option<usize>,
    pub query: String,
    pub recent: Vec<EmojiItem>,
    pub all_results: Vec<EmojiItem>,
    /// Flattened items in visual display order (recent + sections).
    pub items: Vec<EmojiItem>,
    /// Virtualized row descriptors referencing `items[start..end]`.
    pub rows: Vec<GridRow>,
    /// Prefix-sum Y offset of each row for O(log N) viewport slicing.
    pub row_tops: Vec<f32>,
    pub content_height: f32,
    pub scroll_top: f32,
    pub viewport: f32,
    pub selected: usize,
    pub hovered_cell: Option<usize>,
    pub hovered_category: Option<Option<usize>>,
    pub hovered_tone: Option<usize>,
    pub hovered_back: bool,
    pub loading: bool,
    pub search_gen: u64,
    pub answered_gen: u64,
    /// Queued Enter while a search is still in flight so fast typing never picks stale items.
    pub pending_enter: Option<(u64, Option<Primary>)>,
    /// True once the user steps right into the grid from the end of a non-empty query.
    pub grid_nav: bool,
    /// Sub-view actions popover open (`Ctrl+K`).
    pub actions_open: bool,
    pub action_selected: usize,
    pub hovered_action: Option<usize>,
}

impl Default for EmojiState {
    fn default() -> Self {
        Self {
            tone: Tone::Default,
            tone_changed: false,
            category: None,
            query: String::new(),
            recent: Vec::new(),
            all_results: Vec::new(),
            items: Vec::new(),
            rows: Vec::new(),
            row_tops: Vec::new(),
            content_height: 0.0,
            scroll_top: 0.0,
            viewport: 320.0,
            selected: 0,
            hovered_cell: None,
            hovered_category: None,
            hovered_tone: None,
            hovered_back: false,
            loading: true,
            search_gen: 0,
            answered_gen: 0,
            pending_enter: None,
            grid_nav: false,
            actions_open: false,
            action_selected: 0,
            hovered_action: None,
        }
    }
}

impl EmojiState {
    /// Rebuilds the flattened `items`, `rows`, and `row_tops` from `recent`,
    /// `all_results`, `query`, and `category`.
    pub fn rebuild_grid(&mut self) {
        self.items.clear();
        self.rows.clear();
        self.row_tops.clear();

        let searching = !self.query.trim().is_empty();
        let cat_filter = self.category.and_then(|i| CATEGORIES.get(i).copied());

        if !searching && cat_filter.is_none() && !self.recent.is_empty() {
            self.rows.push(GridRow::Heading("Recently Used".to_string()));
            let start = self.items.len();
            for item in self.recent.iter().take(RECENT_LIMIT) {
                self.items.push(item.clone());
            }
            let end = self.items.len();
            self.push_cell_rows(start, end);
        }

        if searching {
            let start = self.items.len();
            for item in &self.all_results {
                if cat_filter.is_none_or(|c| item.category == c) {
                    self.items.push(item.clone());
                }
            }
            let end = self.items.len();
            if end > start {
                let heading = match cat_filter {
                    Some(cat) => format!("{cat} ({})", end - start),
                    None => format!("Results ({})", end - start),
                };
                self.rows.push(GridRow::Heading(heading));
                self.push_cell_rows(start, end);
            }
        } else if let Some(cat) = cat_filter {
            let start = self.items.len();
            for item in &self.all_results {
                if item.category == cat {
                    self.items.push(item.clone());
                }
            }
            let end = self.items.len();
            if end > start {
                self.rows.push(GridRow::Heading(cat.to_string()));
                self.push_cell_rows(start, end);
            }
        } else {
            // Group by Unicode category in display order.
            let mut seen_cats: HashSet<&str> = HashSet::new();
            for &cat in &CATEGORIES {
                let start = self.items.len();
                for item in &self.all_results {
                    if item.category == cat {
                        self.items.push(item.clone());
                    }
                }
                let end = self.items.len();
                if end > start {
                    seen_cats.insert(cat);
                    self.rows.push(GridRow::Heading(cat.to_string()));
                    self.push_cell_rows(start, end);
                }
            }
            // Any uncategorized fallback items.
            let start = self.items.len();
            for item in &self.all_results {
                if !seen_cats.contains(item.category.as_str()) {
                    self.items.push(item.clone());
                }
            }
            let end = self.items.len();
            if end > start {
                self.rows.push(GridRow::Heading("Other".to_string()));
                self.push_cell_rows(start, end);
            }
        }

        let mut y = GRID_PAD_Y;
        for row in &self.rows {
            self.row_tops.push(y);
            y += row.height();
        }
        self.content_height = y + GRID_PAD_Y;

        if self.items.is_empty() {
            self.selected = 0;
        } else if self.selected >= self.items.len() {
            self.selected = self.items.len() - 1;
        }
        self.clamp_scroll();
    }

    fn push_cell_rows(&mut self, start: usize, end: usize) {
        let mut cursor = start;
        while cursor < end {
            let next = (cursor + COLUMNS).min(end);
            self.rows.push(GridRow::Cells {
                start: cursor,
                end: next,
            });
            cursor = next;
        }
    }

    pub fn selected_item(&self) -> Option<&EmojiItem> {
        self.items.get(self.selected)
    }

    fn clamp_scroll(&mut self) {
        let max = (self.content_height - self.viewport).max(0.0);
        self.scroll_top = self.scroll_top.clamp(0.0, max);
    }

    /// Finds the visual row index and column of `item_idx`.
    fn locate_item(&self, item_idx: usize) -> Option<(usize, usize)> {
        for (row_idx, row) in self.rows.iter().enumerate() {
            if let GridRow::Cells { start, end } = *row {
                if item_idx >= start && item_idx < end {
                    return Some((row_idx, item_idx - start));
                }
            }
        }
        None
    }

    /// Scrolls the grid just enough so `self.selected` is fully visible.
    pub fn reveal_selected(&mut self) {
        let Some((row_idx, _)) = self.locate_item(self.selected) else {
            return;
        };
        let top = self.row_tops.get(row_idx).copied().unwrap_or(0.0);
        let bottom = top + CELL_ROW_HEIGHT;
        if top < self.scroll_top + GRID_PAD_Y {
            // Also keep the heading right above the first row visible.
            let target = if row_idx > 0 && matches!(self.rows[row_idx - 1], GridRow::Heading(_)) {
                self.row_tops[row_idx - 1]
            } else {
                top
            };
            self.scroll_top = (target - GRID_PAD_Y).max(0.0);
        } else if bottom > self.scroll_top + self.viewport - GRID_PAD_Y {
            self.scroll_top = (bottom - self.viewport + GRID_PAD_Y).max(0.0);
        }
        self.clamp_scroll();
    }

    /// Moves selection vertically by `delta_rows` cell rows, preserving column
    /// with zero heap allocation.
    pub fn move_vertical(&mut self, delta_rows: isize) {
        if self.items.is_empty() || delta_rows == 0 {
            return;
        }
        let Some((cur_row, col)) = self.locate_item(self.selected) else {
            return;
        };
        let mut target_row = cur_row;
        let mut remaining = delta_rows.unsigned_abs();
        if delta_rows > 0 {
            let mut r = cur_row + 1;
            while r < self.rows.len() && remaining > 0 {
                if matches!(self.rows[r], GridRow::Cells { .. }) {
                    target_row = r;
                    remaining -= 1;
                }
                r += 1;
            }
        } else {
            let mut r = cur_row;
            while r > 0 && remaining > 0 {
                r -= 1;
                if matches!(self.rows[r], GridRow::Cells { .. }) {
                    target_row = r;
                    remaining -= 1;
                }
            }
        }
        if let GridRow::Cells { start, end } = self.rows[target_row] {
            let len = end - start;
            self.selected = start + col.min(len.saturating_sub(1));
            self.reveal_selected();
        }
    }

    pub fn move_horizontal(&mut self, delta: isize) {
        if self.items.is_empty() {
            return;
        }
        let next = (self.selected as isize + delta)
            .clamp(0, self.items.len().saturating_sub(1) as isize) as usize;
        self.selected = next;
        self.reveal_selected();
    }

    pub fn wheel(&mut self, dy: f32) {
        self.scroll_top -= dy;
        self.clamp_scroll();
    }
}

/// Actions offered in the Emoji Picker's `Ctrl+K` drawer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EmojiAction {
    Paste,
    Copy,
    CopyShortcode,
    CopyCodepoint,
    CycleTone,
    BackToSearch,
}

fn emoji_actions(
    primary: Primary,
    has_item: bool,
    has_shortcode: bool,
) -> Vec<(EmojiAction, &'static str, &'static str)> {
    let mut list = Vec::with_capacity(6);
    if has_item {
        if primary == Primary::Paste {
            list.push((EmojiAction::Paste, "Paste Emoji", "Enter"));
            list.push((EmojiAction::Copy, "Copy Emoji", "Ctrl+C"));
        } else {
            list.push((EmojiAction::Copy, "Copy Emoji", "Enter"));
            list.push((EmojiAction::Paste, "Paste Emoji", ""));
        }
        if has_shortcode {
            list.push((EmojiAction::CopyShortcode, "Copy Shortcode", ""));
        }
        list.push((EmojiAction::CopyCodepoint, "Copy Unicode Codepoint", ""));
    }
    list.push((EmojiAction::CycleTone, "Cycle Skin Tone", "Ctrl+1..6"));
    list.push((EmojiAction::BackToSearch, "Back to Search", "Esc"));
    list
}

fn title_case(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut new_word = true;
    for c in name.chars() {
        if c == ' ' || c == '-' || c == '_' {
            out.push(' ');
            new_word = true;
        } else if new_word {
            for upper in c.to_uppercase() {
                out.push(upper);
            }
            new_word = false;
        } else {
            out.push(c);
        }
    }
    out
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

fn active_pill_fill(colours: &RowColours) -> Hsla {
    if let Some(s) = colours.spectral {
        s.selected_fill
    } else {
        colours.selected
    }
}

fn active_pill_border(colours: &RowColours) -> Hsla {
    if let Some(s) = colours.spectral {
        s.slab_edge
    } else if colours.light {
        gpui_kit::hsla(colours.accent.h, colours.accent.s, colours.accent.l, 0.35)
    } else {
        colours.accent
    }
}

impl LauncherView {
    /// Enters the embedded Emoji Picker view, clearing the search field and
    /// fetching skin tone, recent emoji, and the full emoji corpus.
    pub fn open_emoji(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_embedded_images(window, cx);
        self.menu = None;
        self.panel = None;
        self.not_drawn = None;
        self.status.clear();
        self.mode = LauncherMode::Emoji(EmojiState::default());
        self.field.update(cx, |field, cx| {
            field.set_value("", window, cx);
            field.set_placeholder("Search emoji...", window, cx);
            field.focus(window, cx);
        });
        self.load_emoji_initial(cx);
        self.settle(cx);
        cx.notify();
    }

    fn load_emoji_initial(&mut self, cx: &mut Context<Self>) {
        let tone_answer = self.brain.emoji_tone();
        let search_answer = self.brain.emoji_search(String::new());
        let brain = self.brain.clone();
        let gen = if let LauncherMode::Emoji(state) = &mut self.mode {
            state.search_gen += 1;
            state.loading = true;
            state.search_gen
        } else {
            return;
        };
        cx.spawn(async move |view, cx| {
            polled("load emoji picker", async move {
                let tone = tone_answer.await;
                let recent_records = brain.emoji_recent(tone, RECENT_LIMIT).await;
                let found = search_answer.await;
                let _ = view.update(cx, |view, cx| {
                    let fire_pending = {
                        let LauncherMode::Emoji(state) = &mut view.mode else {
                            return;
                        };
                        // Preserve persisted tone & recent history even if fast typing bumped
                        // `search_gen` before initial load returned.
                        if !state.tone_changed {
                            state.tone = tone;
                            state.recent =
                                recent_records.iter().map(EmojiItem::from_record).collect();
                        }
                        if state.search_gen != gen {
                            cx.notify();
                            return;
                        }
                        state.loading = false;
                        state.answered_gen = gen;
                        match found {
                            Ok(results) => {
                                state.all_results = results
                                    .iter()
                                    .map(EmojiItem::from_search_result)
                                    .collect();
                            }
                            Err(why) => {
                                view.status = why;
                                state.all_results.clear();
                            }
                        }
                        state.selected = 0;
                        state.scroll_top = 0.0;
                        state.rebuild_grid();
                        state
                            .pending_enter
                            .take()
                            .filter(|(g, _)| *g == gen)
                            .map(|(_, act)| act)
                    };
                    if let Some(act) = fire_pending {
                        view.emoji_pick_selected(act, cx);
                    }
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    /// Re-queries the emoji corpus when the search field text changes.
    pub(crate) fn emoji_query_changed(&mut self, cx: &mut Context<Self>) {
        let query = self.query(cx);
        let gen = if let LauncherMode::Emoji(state) = &mut self.mode {
            state.query = query.clone();
            state.search_gen += 1;
            state.pending_enter = None;
            state.grid_nav = false;
            state.actions_open = false;
            state.search_gen
        } else {
            return;
        };
        let answer = self.brain.emoji_search(query);
        cx.spawn(async move |view, cx| {
            polled("search emoji", async move {
                let found = answer.await;
                let _ = view.update(cx, |view, cx| {
                    let fire_pending = {
                        let LauncherMode::Emoji(state) = &mut view.mode else {
                            return;
                        };
                        if state.search_gen != gen {
                            return;
                        }
                        state.loading = false;
                        state.answered_gen = gen;
                        match found {
                            Ok(results) => {
                                state.all_results = results
                                    .iter()
                                    .map(EmojiItem::from_search_result)
                                    .collect();
                            }
                            Err(why) => {
                                view.status = why;
                                state.all_results.clear();
                            }
                        }
                        state.selected = 0;
                        state.scroll_top = 0.0;
                        state.rebuild_grid();
                        state
                            .pending_enter
                            .take()
                            .filter(|(g, _)| *g == gen)
                            .map(|(_, act)| act)
                    };
                    if let Some(act) = fire_pending {
                        view.emoji_pick_selected(act, cx);
                    }
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    fn emoji_set_tone(&mut self, tone: Tone, cx: &mut Context<Self>) {
        if let LauncherMode::Emoji(state) = &mut self.mode {
            if state.tone == tone {
                return;
            }
            state.tone = tone;
            state.tone_changed = true;
        } else {
            return;
        }
        let set_answer = self.brain.emoji_set_tone(tone);
        let query = self.query(cx);
        let brain = self.brain.clone();
        let gen = if let LauncherMode::Emoji(state) = &mut self.mode {
            state.search_gen += 1;
            state.search_gen
        } else {
            return;
        };
        cx.spawn(async move |view, cx| {
            polled("set emoji skin tone", async move {
                let save_res = set_answer.await;
                let recent_records = brain.emoji_recent(tone, RECENT_LIMIT).await;
                let found = brain.emoji_search(query).await;
                let _ = view.update(cx, |view, cx| {
                    if let Err(why) = save_res {
                        view.status = why;
                    }
                    let fire_pending = {
                        let LauncherMode::Emoji(state) = &mut view.mode else {
                            return;
                        };
                        if state.search_gen != gen {
                            return;
                        }
                        state.tone = tone;
                        state.answered_gen = gen;
                        state.recent = recent_records.iter().map(EmojiItem::from_record).collect();
                        if let Ok(results) = found {
                            state.all_results = results
                                .iter()
                                .map(EmojiItem::from_search_result)
                                .collect();
                        }
                        state.rebuild_grid();
                        state
                            .pending_enter
                            .take()
                            .filter(|(g, _)| *g == gen)
                            .map(|(_, act)| act)
                    };
                    if let Some(act) = fire_pending {
                        view.emoji_pick_selected(act, cx);
                    }
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    fn emoji_pick_selected(&mut self, action: Option<Primary>, cx: &mut Context<Self>) {
        let (item, query) = {
            let LauncherMode::Emoji(state) = &mut self.mode else {
                return;
            };
            if state.answered_gen != state.search_gen {
                state.pending_enter = Some((state.search_gen, action));
                return;
            }
            let Some(item) = state.selected_item().cloned() else {
                return;
            };
            (item, state.query.clone())
        };
        let answer = self
            .brain
            .emoji_pick(item.id, item.glyph, query, action);
        cx.spawn(async move |view, cx| {
            polled("pick emoji", async move {
                let outcome = answer.await;
                let _ = view.update(cx, |view, cx| {
                    match outcome {
                        Ok(msg) if !msg.is_empty() => view.status = msg,
                        Ok(_) => {}
                        Err(why) => view.status = why,
                    }
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    fn run_emoji_action(&mut self, action: EmojiAction, window: &mut Window, cx: &mut Context<Self>) {
        if let LauncherMode::Emoji(state) = &mut self.mode {
            state.actions_open = false;
        }
        match action {
            EmojiAction::Paste => self.emoji_pick_selected(Some(Primary::Paste), cx),
            EmojiAction::Copy => self.emoji_pick_selected(Some(Primary::Copy), cx),
            EmojiAction::CopyShortcode => {
                if let LauncherMode::Emoji(state) = &self.mode {
                    if let Some(item) = state.selected_item() {
                        if !item.shortcode.is_empty() {
                            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(
                                item.shortcode.clone(),
                            ));
                            self.status = format!("Copied {}", item.shortcode);
                            cx.notify();
                        }
                    }
                }
            }
            EmojiAction::CopyCodepoint => {
                if let LauncherMode::Emoji(state) = &self.mode {
                    if let Some(item) = state.selected_item() {
                        let cp = item.codepoints();
                        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(cp.clone()));
                        self.status = format!("Copied {cp}");
                        cx.notify();
                    }
                }
            }
            EmojiAction::CycleTone => {
                let next = if let LauncherMode::Emoji(state) = &self.mode {
                    let cur = Tone::ALL.iter().position(|t| *t == state.tone).unwrap_or(0);
                    Tone::ALL[(cur + 1) % Tone::ALL.len()]
                } else {
                    return;
                };
                self.emoji_set_tone(next, cx);
            }
            EmojiAction::BackToSearch => {
                self.exit_subview_to_root(window, cx);
            }
        }
    }

    /// Keyboard handler while [`LauncherMode::Emoji`] is active.
    pub(crate) fn emoji_key(
        &mut self,
        input: &KeyInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let plain = !input.ctrl && !input.alt && !input.shift && !input.meta;

        // Actions drawer captures keys first when open.
        if let LauncherMode::Emoji(state) = &self.mode {
            if state.actions_open {
                let has_item = state.selected_item().is_some();
                let has_sc = state
                    .selected_item()
                    .is_some_and(|i| !i.shortcode.is_empty());
                let actions = emoji_actions(self.keys.emoji, has_item, has_sc);
                match input.key.as_str() {
                    "Escape" => {
                        if let LauncherMode::Emoji(s) = &mut self.mode {
                            s.actions_open = false;
                        }
                        cx.notify();
                        return true;
                    }
                    "k" | "K" if input.ctrl && !input.alt && !input.meta => {
                        if let LauncherMode::Emoji(s) = &mut self.mode {
                            s.actions_open = false;
                        }
                        cx.notify();
                        return true;
                    }
                    "Down" | "ArrowDown" => {
                        if let LauncherMode::Emoji(s) = &mut self.mode {
                            if !actions.is_empty() {
                                s.action_selected = (s.action_selected + 1) % actions.len();
                            }
                        }
                        cx.notify();
                        return true;
                    }
                    "Up" | "ArrowUp" => {
                        if let LauncherMode::Emoji(s) = &mut self.mode {
                            if !actions.is_empty() {
                                s.action_selected = if s.action_selected == 0 {
                                    actions.len() - 1
                                } else {
                                    s.action_selected - 1
                                };
                            }
                        }
                        cx.notify();
                        return true;
                    }
                    "Enter" => {
                        let chosen = if let LauncherMode::Emoji(s) = &self.mode {
                            actions.get(s.action_selected).map(|(a, _, _)| *a)
                        } else {
                            None
                        };
                        if let Some(action) = chosen {
                            self.run_emoji_action(action, window, cx);
                        }
                        return true;
                    }
                    _ => return true,
                }
            }
        }

        // Ctrl+K toggles actions drawer.
        if input.ctrl && !input.alt && !input.meta && matches!(input.key.as_str(), "k" | "K") {
            if let LauncherMode::Emoji(state) = &mut self.mode {
                state.actions_open = !state.actions_open;
                state.action_selected = 0;
            }
            cx.notify();
            return true;
        }

        // Ctrl+1..6 selects skin tone directly.
        if input.ctrl && !input.alt && !input.shift && !input.meta {
            if let Some(digit) = input.key.chars().next().filter(|_| input.key.len() == 1) {
                if ('1'..='6').contains(&digit) {
                    let idx = (digit as u8 - b'1') as usize;
                    if let Some(&tone) = Tone::ALL.get(idx) {
                        self.emoji_set_tone(tone, cx);
                        return true;
                    }
                }
            }
        }

        // Ctrl+C copies selected emoji when no input text is selected.
        if input.ctrl
            && !input.alt
            && !input.shift
            && !input.meta
            && matches!(input.key.as_str(), "c" | "C")
            && self.selection(cx).is_empty()
        {
            self.emoji_pick_selected(Some(Primary::Copy), cx);
            return true;
        }

        let query = self.query(cx);
        let sel_range = self.selection(cx);
        let caret_at_end = sel_range.start == query.len() && sel_range.end == query.len();

        match input.key.as_str() {
            "Escape" => {
                if let LauncherMode::Emoji(s) = &mut self.mode {
                    s.pending_enter = None;
                    s.grid_nav = false;
                }
                let has_cat = matches!(&self.mode, LauncherMode::Emoji(s) if s.category.is_some());
                if !query.is_empty() {
                    self.field
                        .update(cx, |field, cx| field.set_value("", window, cx));
                    self.emoji_query_changed(cx);
                } else if has_cat {
                    if let LauncherMode::Emoji(s) = &mut self.mode {
                        s.category = None;
                        s.selected = 0;
                        s.scroll_top = 0.0;
                        s.rebuild_grid();
                    }
                    cx.notify();
                } else {
                    self.exit_subview_to_root(window, cx);
                }
                true
            }
            "Enter" if plain => {
                self.emoji_pick_selected(None, cx);
                true
            }
            "Down" | "ArrowDown" => {
                if let LauncherMode::Emoji(state) = &mut self.mode {
                    state.pending_enter = None;
                    state.move_vertical(1);
                }
                cx.notify();
                true
            }
            "Up" | "ArrowUp" => {
                if let LauncherMode::Emoji(state) = &mut self.mode {
                    state.pending_enter = None;
                    state.move_vertical(-1);
                }
                cx.notify();
                true
            }
            "PageDown" => {
                if let LauncherMode::Emoji(state) = &mut self.mode {
                    state.pending_enter = None;
                    state.move_vertical(4);
                }
                cx.notify();
                true
            }
            "PageUp" => {
                if let LauncherMode::Emoji(state) = &mut self.mode {
                    state.pending_enter = None;
                    state.move_vertical(-4);
                }
                cx.notify();
                true
            }
            "Tab" if !input.ctrl && !input.alt && !input.meta => {
                if let LauncherMode::Emoji(state) = &mut self.mode {
                    state.pending_enter = None;
                    state.grid_nav = true;
                    state.move_horizontal(if input.shift { -1 } else { 1 });
                }
                cx.notify();
                true
            }
            "Right" | "ArrowRight" if plain && (query.is_empty() || caret_at_end) => {
                if let LauncherMode::Emoji(state) = &mut self.mode {
                    state.pending_enter = None;
                    state.grid_nav = true;
                    state.move_horizontal(1);
                }
                cx.notify();
                true
            }
            "Left" | "ArrowLeft"
                if plain
                    && (query.is_empty()
                        || matches!(&self.mode, LauncherMode::Emoji(s) if s.grid_nav && s.selected > 0)) =>
            {
                if let LauncherMode::Emoji(state) = &mut self.mode {
                    state.pending_enter = None;
                    state.move_horizontal(-1);
                    if state.selected == 0 {
                        state.grid_nav = false;
                    }
                }
                cx.notify();
                true
            }
            _ => false,
        }
    }

    /// Renders the right-side skin tone swatches inside the launcher search bar
    /// when Emoji Picker mode is active.
    pub(crate) fn draw_emoji_header_controls(&self, cx: &mut Context<Self>) -> AnyElement {
        let LauncherMode::Emoji(state) = &self.mode else {
            return div().into_any_element();
        };
        let colours = self.colours;
        let current_tone = state.tone;
        let hovered_tone = state.hovered_tone;

        let swatches: Vec<AnyElement> = Tone::ALL
            .iter()
            .enumerate()
            .map(|(idx, &tone)| {
                let active = tone == current_tone;
                let hovered = hovered_tone == Some(idx);
                let bg = if active {
                    active_pill_fill(&colours)
                } else if hovered {
                    colours.hover
                } else {
                    gpui_kit::transparent_black()
                };
                let border = if active {
                    active_pill_border(&colours)
                } else {
                    gpui_kit::transparent_black()
                };
                div()
                    .id(("emoji-tone", idx))
                    .debug_selector(move || format!("emoji-tone-{idx}"))
                    .size(px(24.0))
                    .rounded(px(6.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .bg(bg)
                    .border_1()
                    .border_color(border)
                    .text_size(px(14.0))
                    .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                        guard("hover emoji skin tone", || {
                            if let LauncherMode::Emoji(s) = &mut view.mode {
                                if *over {
                                    s.hovered_tone = Some(idx);
                                } else if s.hovered_tone == Some(idx) {
                                    s.hovered_tone = None;
                                }
                                cx.notify();
                            }
                        })
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, _: &MouseDownEvent, _, cx| {
                            guard("pick emoji skin tone", || {
                                view.emoji_set_tone(tone, cx);
                            })
                        }),
                    )
                    .child(tone.swatch())
                    .into_any_element()
            })
            .collect();

        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(2.0))
            .px(px(3.0))
            .py(px(2.0))
            .rounded(px(8.0))
            .bg(subtle_surface(&colours))
            .border_1()
            .border_color(colours.hairline)
            .children(swatches)
            .into_any_element()
    }

    /// Renders the embedded Emoji Picker body (category pills + virtualized
    /// 8-column grid + selected emoji inspect strip + optional `Ctrl+K` drawer).
    pub(crate) fn draw_emoji_body(
        &mut self,
        viewport_height: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        const CAT_BAR_H: f32 = 34.0;
        const INSPECT_H: f32 = 34.0;
        let grid_viewport = (viewport_height - CAT_BAR_H - INSPECT_H - 2.0).max(80.0);

        let colours = self.colours;
        let mono_font = crate::ui::launcher::mono_font().family;

        // Update viewport and slice visible rows.
        let (
            active_cat,
            hovered_cat,
            selected_idx,
            hovered_cell,
            loading,
            items_empty,
            visible_rows,
            scroll_top,
            content_height,
            selected_item,
            actions_open,
            action_selected,
            hovered_action,
        ) = {
            let LauncherMode::Emoji(state) = &mut self.mode else {
                return div().into_any_element();
            };
            if (state.viewport - grid_viewport).abs() > 0.5 {
                state.viewport = grid_viewport;
                state.clamp_scroll();
            }
            let top_vis = state.scroll_top - CELL_ROW_HEIGHT;
            let bot_vis = state.scroll_top + state.viewport + CELL_ROW_HEIGHT;
            let mut slice = Vec::new();
            for (row_idx, row) in state.rows.iter().enumerate() {
                let y = state.row_tops[row_idx];
                let h = row.height();
                if y + h >= top_vis && y <= bot_vis {
                    let row_data = match row {
                        GridRow::Heading(title) => (y, Ok(title.clone())),
                        GridRow::Cells { start, end } => {
                            let cells: Vec<(usize, String, String)> = (*start..*end)
                                .map(|i| {
                                    let it = &state.items[i];
                                    (i, it.glyph.clone(), it.name.clone())
                                })
                                .collect();
                            (y, Err(cells))
                        }
                    };
                    slice.push(row_data);
                }
            }
            (
                state.category,
                state.hovered_category,
                state.selected,
                state.hovered_cell,
                state.loading,
                state.items.is_empty(),
                slice,
                state.scroll_top,
                state.content_height,
                state
                    .hovered_cell
                    .and_then(|i| state.items.get(i))
                    .or_else(|| state.selected_item())
                    .cloned(),
                state.actions_open,
                state.action_selected,
                state.hovered_action,
            )
        };

        // 1. Category filter pill strip.
        let mut cat_pills: Vec<AnyElement> = Vec::with_capacity(10);
        let pill_entries: Vec<(Option<usize>, &'static str)> = std::iter::once((None, "All"))
            .chain(
                SHORT_CATEGORIES
                    .iter()
                    .enumerate()
                    .map(|(i, label)| (Some(i), *label)),
            )
            .collect();
        for (pill_idx, (cat_opt, label)) in pill_entries.into_iter().enumerate() {
            let active = active_cat == cat_opt;
            let hovered = hovered_cat == Some(cat_opt);
            let bg = if active {
                active_pill_fill(&colours)
            } else if hovered {
                colours.hover
            } else {
                gpui_kit::transparent_black()
            };
            let border = if active {
                active_pill_border(&colours)
            } else {
                gpui_kit::transparent_black()
            };
            let text_color = if active { colours.text } else { colours.meta };
            cat_pills.push(
                div()
                    .id(("emoji-cat", pill_idx))
                    .debug_selector(move || format!("emoji-cat-{pill_idx}"))
                    .flex_none()
                    .h(px(22.0))
                    .px(px(8.0))
                    .rounded(px(6.0))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .bg(bg)
                    .border_1()
                    .border_color(border)
                    .text_size(px(11.5))
                    .font_weight(if active {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(text_color)
                    .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                        guard("hover emoji category", || {
                            if let LauncherMode::Emoji(s) = &mut view.mode {
                                if *over {
                                    s.hovered_category = Some(cat_opt);
                                } else if s.hovered_category == Some(cat_opt) {
                                    s.hovered_category = None;
                                }
                                cx.notify();
                            }
                        })
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, _: &MouseDownEvent, _, cx| {
                            guard("select emoji category", || {
                                if let LauncherMode::Emoji(s) = &mut view.mode {
                                    s.category = cat_opt;
                                    s.selected = 0;
                                    s.scroll_top = 0.0;
                                    s.rebuild_grid();
                                    cx.notify();
                                }
                            })
                        }),
                    )
                    .child(label)
                    .into_any_element(),
            );
        }

        let category_bar = div()
            .h(px(CAT_BAR_H))
            .w_full()
            .flex_none()
            .px(px(GRID_PAD_X))
            .flex()
            .items_center()
            .gap(px(4.0))
            .border_b_1()
            .border_color(colours.hairline)
            .overflow_hidden()
            .children(cat_pills);

        // 2. Virtualized 8-column emoji grid.
        let mut positioned_rows: Vec<AnyElement> = Vec::with_capacity(visible_rows.len());
        let heading_ink = colours
            .spectral
            .map(|s| s.heading)
            .unwrap_or(colours.meta);

        let has_scrollbar = content_height > grid_viewport + 1.0;
        let row_right_pad = if has_scrollbar {
            GRID_PAD_X + 6.0
        } else {
            GRID_PAD_X
        };
        for (y, entry) in visible_rows {
            let draw_y = y - scroll_top;
            match entry {
                Ok(title) => {
                    positioned_rows.push(
                        div()
                            .absolute()
                            .top(px(draw_y))
                            .left(px(GRID_PAD_X))
                            .right(px(row_right_pad))
                            .h(px(HEADING_HEIGHT))
                            .flex()
                            .items_center()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(heading_ink)
                            .child(title)
                            .into_any_element(),
                    );
                }
                Err(cells) => {
                    let mut row_cells: Vec<AnyElement> = Vec::with_capacity(COLUMNS);
                    for (idx, glyph, _name) in cells {
                        let is_selected = idx == selected_idx;
                        let is_hovered = hovered_cell == Some(idx);
                        let bg = if is_selected {
                            active_pill_fill(&colours)
                        } else if is_hovered {
                            colours.hover
                        } else {
                            gpui_kit::transparent_black()
                        };
                        let border = if is_selected {
                            active_pill_border(&colours)
                        } else {
                            gpui_kit::transparent_black()
                        };
                        row_cells.push(
                            div()
                                .flex_1()
                                .h(px(CELL_ROW_HEIGHT - 4.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    div()
                                        .id(("emoji-cell", idx))
                                        .debug_selector(move || format!("emoji-cell-{idx}"))
                                        .w(px(54.0))
                                        .h(px(48.0))
                                        .rounded(px(9.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .bg(bg)
                                        .border_1()
                                        .border_color(border)
                                        .text_size(px(26.0))
                                        .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                                            guard("hover emoji cell", || {
                                                if let LauncherMode::Emoji(s) = &mut view.mode {
                                                    if *over {
                                                        s.hovered_cell = Some(idx);
                                                    } else if s.hovered_cell == Some(idx) {
                                                        s.hovered_cell = None;
                                                    }
                                                    cx.notify();
                                                }
                                            })
                                        }))
                                        .on_click(cx.listener(
                                            move |view, _: &ClickEvent, _, cx| {
                                                guard("click emoji cell", || {
                                                    if let LauncherMode::Emoji(s) = &mut view.mode {
                                                        s.selected = idx;
                                                    }
                                                    view.emoji_pick_selected(None, cx);
                                                })
                                            },
                                        ))
                                        .child(glyph),
                                )
                                .into_any_element(),
                        );
                    }
                    while row_cells.len() < COLUMNS {
                        row_cells
                            .push(div().flex_1().h(px(CELL_ROW_HEIGHT - 4.0)).into_any_element());
                    }
                    positioned_rows.push(
                        div()
                            .absolute()
                            .top(px(draw_y))
                            .left(px(GRID_PAD_X))
                            .right(px(row_right_pad))
                            .h(px(CELL_ROW_HEIGHT))
                            .flex()
                            .items_center()
                            .gap(px(2.0))
                            .children(row_cells)
                            .into_any_element(),
                    );
                }
            }
        }

        // Scrollbar thumb when content overflows.
        let scrollbar = if content_height > grid_viewport + 1.0 {
            let ratio = (grid_viewport / content_height).clamp(0.08, 1.0);
            let thumb_h = (grid_viewport * ratio).max(24.0);
            let max_scroll = (content_height - grid_viewport).max(1.0);
            let thumb_y = (scroll_top / max_scroll) * (grid_viewport - thumb_h);
            Some(
                div()
                    .absolute()
                    .top(px(thumb_y))
                    .right(px(3.0))
                    .w(px(4.0))
                    .h(px(thumb_h))
                    .rounded(px(2.0))
                    .bg(colours.thumb),
            )
        } else {
            None
        };

        let grid_area = div()
            .id("emoji-grid")
            .debug_selector(|| "emoji-grid".to_string())
            .flex_1()
            .min_h_0()
            .w_full()
            .relative()
            .overflow_hidden()
            .on_scroll(cx.listener(|view, event: &ScrollEvent, _, cx| {
                guard("scroll emoji grid", || {
                    let dy = match event.delta {
                        gpui_kit::ScrollDelta::Lines(delta) => delta.y * 44.0,
                        gpui_kit::ScrollDelta::Pixels(delta) => f32::from(delta.y),
                    };
                    if let LauncherMode::Emoji(s) = &mut view.mode {
                        s.wheel(dy);
                        cx.notify();
                    }
                })
            }))
            .when(items_empty && !loading, |this| {
                this.child(
                    div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_size(px(14.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(colours.text)
                                .child("No matching emoji"),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(colours.meta)
                                .child("Try another keyword or clear the category filter."),
                        ),
                )
            })
            .when(!items_empty, |this| {
                this.children(positioned_rows).children(scrollbar)
            });

        // 3. Selected emoji inspect strip.
        let inspect_bar = div()
            .h(px(INSPECT_H))
            .w_full()
            .flex_none()
            .px(px(GRID_PAD_X + 2.0))
            .flex()
            .items_center()
            .justify_between()
            .border_t_1()
            .border_color(colours.hairline)
            .when_some(selected_item.clone(), |this, item| {
                let codepoint = item.codepoints();
                this.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .min_w_0()
                        .child(div().text_size(px(18.0)).flex_none().child(item.glyph))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(colours.text)
                                .truncate()
                                .child(title_case(&item.name)),
                        )
                        .when(!item.shortcode.is_empty(), |row| {
                            row.child(
                                div()
                                    .font_family(mono_font.clone())
                                    .text_size(px(11.0))
                                    .text_color(colours.meta)
                                    .px(px(5.0))
                                    .py(px(1.0))
                                    .rounded(px(4.0))
                                    .bg(subtle_surface(&colours))
                                    .child(item.shortcode),
                            )
                        }),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .font_family(mono_font)
                                .text_size(px(10.5))
                                .text_color(colours.meta)
                                .child(codepoint),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(colours.meta)
                                .child(item.category),
                        ),
                )
            });

        // 4. Optional Ctrl+K actions drawer anchored bottom-right above chin.
        // Use the keyboard-selected item consistently with `emoji_key` dispatch.
        let drawer_item = match &self.mode {
            LauncherMode::Emoji(s) => s.selected_item().cloned(),
            _ => None,
        };
        let drawer = actions_open.then(|| {
            let has_item = drawer_item.is_some();
            let has_sc = drawer_item.as_ref().is_some_and(|i| !i.shortcode.is_empty());
            let actions = emoji_actions(self.keys.emoji, has_item, has_sc);
            let rows: Vec<AnyElement> = actions
                .into_iter()
                .enumerate()
                .map(|(idx, (act, label, hint))| {
                    let selected = idx == action_selected;
                    let hovered = hovered_action == Some(idx);
                    let bg = if selected {
                        active_pill_fill(&colours)
                    } else if hovered {
                        colours.hover
                    } else {
                        gpui_kit::transparent_black()
                    };
                    div()
                        .id(("emoji-action", idx))
                        .h(px(30.0))
                        .px(px(10.0))
                        .rounded(px(6.0))
                        .flex()
                        .items_center()
                        .justify_between()
                        .cursor_pointer()
                        .bg(bg)
                        .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                            guard("hover emoji action", || {
                                if let LauncherMode::Emoji(s) = &mut view.mode {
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
                            guard("run emoji action", || {
                                view.run_emoji_action(act, window, cx);
                            })
                        }))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(colours.text)
                                .child(label),
                        )
                        .when(!hint.is_empty(), |row| {
                            row.child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(colours.meta)
                                    .child(hint),
                            )
                        })
                        .into_any_element()
                })
                .collect();

            div()
                .id("emoji-actions-backdrop")
                .absolute()
                .inset_0()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _: &MouseDownEvent, _, cx| {
                        guard("dismiss emoji actions", || {
                            if let LauncherMode::Emoji(s) = &mut view.mode {
                                s.actions_open = false;
                                cx.notify();
                            }
                        })
                    }),
                )
                .child(
                    div()
                        .id("emoji-actions-drawer")
                        .debug_selector(|| "emoji-actions-drawer".to_string())
                        .occlude()
                        .absolute()
                        .right(px(12.0))
                        .bottom(px(8.0))
                        .w(px(232.0))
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
                                guard("stop emoji drawer click", || cx.stop_propagation())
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
            .child(category_bar)
            .child(grid_area)
            .child(inspect_bar)
            .children(drawer)
            .into_any_element()
    }

    /// Renders the footer chin while in Emoji Picker mode.
    pub(crate) fn draw_emoji_chin(&self, cx: &mut Context<Self>) -> AnyElement {
        let colours = self.colours;
        let primary_label = match self.keys.emoji {
            Primary::Paste => "Paste",
            Primary::Copy => "Copy",
        };
        let count_text = if let LauncherMode::Emoji(state) = &self.mode {
            if !self.status.is_empty() {
                self.status.clone()
            } else {
                format!("{} emoji", state.items.len())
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
                    .child(count_text),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .child(
                        div()
                            .id("emoji-chin-primary")
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .cursor_pointer()
                            .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                                guard("chin paste emoji", || {
                                    view.emoji_pick_selected(None, cx);
                                })
                            }))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(colours.text)
                                    .child(primary_label),
                            )
                            .children(enter_caps),
                    )
                    .child(
                        div()
                            .id("emoji-chin-actions")
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .cursor_pointer()
                            .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                                guard("chin toggle emoji actions", || {
                                    if let LauncherMode::Emoji(s) = &mut view.mode {
                                        s.actions_open = !s.actions_open;
                                        s.action_selected = 0;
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
