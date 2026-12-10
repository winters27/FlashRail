use std::path::Path;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use flashrail_core::folder_browse::{
    self, Breadcrumb, FilteredItem, FolderEntry, FolderListing, FolderSort, FolderSummary,
};
use flashrail_core::launcher::footer;
use flashrail_core::launcher::keys::KeyInput;
use flashrail_core::launcher::panel::{self, Entry as PanelEntry, PanelKey};
use flashrail_core::launcher::preview::{self, Format as PreviewFormat, Seen};
use flashrail_core::navigation::Move;
use gpui_kit::{
    div, hsla, img, linear_color_stop, linear_gradient, point, prelude::*, px, rgb, AnyElement,
    BoxShadow, ClickEvent, Context, FontWeight, Hsla, Image, MouseButton, MouseDownEvent,
    ObjectFit, ScrollEvent, ScrollHandle, SharedString, Task, Window,
};

use crate::ui::extension::icon::{render_phosphor_mark, validate_raster_bytes_with_dims};
use crate::ui::glaze;
use crate::ui::guard::{guard, polled};
use crate::ui::icons::Held;
use crate::ui::launcher::{
    chord_caps, popover_shadow, LauncherMode, LauncherView, RowColours, CHIN_HEIGHT, CONTROL_INSET,
    CONTROL_RADIUS, MENU_GLYPH_BOX, MENU_ITEM, MENU_PADDING, MENU_TEXT,
};
use crate::ui::wave4c::ReturnTarget;

const LIST_WIDTH: f32 = 316.0;
const ROW_H: f32 = 34.0;
const LIST_PAD_Y: f32 = 6.0;
const LIST_PAD_X: f32 = 8.0;
const MAX_PREVIEW_LINES: usize = 120;
const PREVIEW_TEXT_LIMIT_BYTES: u64 = 8 * 1024;
const PREVIEW_IMAGE_LIMIT_BYTES: u64 = 2 * 1024 * 1024;
const ACTION_PANEL_WIDTH: f32 = 304.0;
const ACTION_LIST_VIEW_H: f32 = 248.0;

#[derive(Clone)]
pub enum FolderPreviewContent {
    Empty,
    Loading,
    Text {
        lines: Vec<String>,
        truncated: bool,
    },
    Image {
        image: Arc<Image>,
        dims: Option<(u32, u32)>,
    },
    Folder(FolderSummary),
    Unavailable(&'static str),
}

pub struct FolderBrowseState {
    pub path: String,
    pub parent: Option<String>,
    pub breadcrumbs: Vec<Breadcrumb>,
    pub entries: Vec<FolderEntry>,
    pub filtered: Vec<FilteredItem>,
    pub total_count: usize,
    pub hidden_count: usize,
    pub truncated: bool,
    pub sort: FolderSort,
    pub show_hidden: bool,
    pub query: String,
    pub selected: usize,
    pub pending_focus_path: Option<String>,
    pub scroll_top: f32,
    pub viewport: f32,
    pub loading: bool,
    pub error: Option<String>,
    pub list_gen: u64,
    pub list_task: Option<Task<()>>,

    pub preview_path: Option<String>,
    pub preview_gen: u64,
    pub preview_content: FolderPreviewContent,
    pub stale_images: Vec<Arc<Image>>,
    pub preview_scroll: ScrollHandle,
    pub preview_task: Option<Task<()>>,

    pub actions: Vec<PanelEntry>,
    pub actions_for_path: String,
    pub actions_gen: u64,
    pub actions_loading: bool,
    pub actions_open: bool,
    pub actions_selected: usize,
    pub actions_filter: String,
    pub actions_hovered: Option<usize>,
    pub actions_scroll: ScrollHandle,
    pub action_busy: bool,
    pub action_gen: u64,

    pub hovered_row: Option<usize>,
    pub hovered_crumb: Option<usize>,
    pub hovered_up: bool,
    pub hovered_sort: bool,
    pub hovered_hidden: bool,
    pub hovered_sample: Option<usize>,
    pub hovered_error_up: bool,

    pub status_notice: Option<(String, bool)>,
    pub undo: Option<(u64, String)>,
    pub placeholder_name: String,
}

impl FolderBrowseState {
    pub fn new(path: String, focus_path: Option<String>) -> Self {
        let expanded = folder_browse::expand_env_path(&path);
        let norm = folder_browse::normalize_display_path(&expanded);
        let p = Path::new(&norm);
        let placeholder_name = folder_browse::folder_display_name(&norm);
        Self {
            parent: folder_browse::parent_folder_of(p),
            breadcrumbs: folder_browse::breadcrumbs_for(p),
            path: norm,
            entries: Vec::new(),
            filtered: Vec::new(),
            total_count: 0,
            hidden_count: 0,
            truncated: false,
            sort: FolderSort::Name,
            show_hidden: false,
            query: String::new(),
            selected: 0,
            pending_focus_path: focus_path,
            scroll_top: 0.0,
            viewport: 320.0,
            loading: true,
            error: None,
            list_gen: 0,
            list_task: None,
            preview_path: None,
            preview_gen: 0,
            preview_content: FolderPreviewContent::Empty,
            stale_images: Vec::new(),
            preview_scroll: ScrollHandle::new(),
            preview_task: None,
            actions: Vec::new(),
            actions_for_path: String::new(),
            actions_gen: 0,
            actions_loading: false,
            actions_open: false,
            actions_selected: 0,
            actions_filter: String::new(),
            actions_hovered: None,
            actions_scroll: ScrollHandle::new(),
            action_busy: false,
            action_gen: 0,
            hovered_row: None,
            hovered_crumb: None,
            hovered_up: false,
            hovered_sort: false,
            hovered_hidden: false,
            hovered_sample: None,
            hovered_error_up: false,
            status_notice: None,
            undo: None,
            placeholder_name,
        }
    }

    pub fn selected_entry(&self) -> Option<&FolderEntry> {
        let item = self.filtered.get(self.selected)?;
        self.entries.get(item.entry_idx)
    }

    pub fn content_height(&self) -> f32 {
        LIST_PAD_Y * 2.0 + self.filtered.len() as f32 * ROW_H
    }

    pub fn clamp_scroll(&mut self) {
        let max = (self.content_height() - self.viewport).max(0.0);
        self.scroll_top = self.scroll_top.clamp(0.0, max);
    }

    pub fn reveal_selected(&mut self) {
        if self.filtered.is_empty() {
            self.scroll_top = 0.0;
            return;
        }
        let top = LIST_PAD_Y + self.selected as f32 * ROW_H;
        let bottom = top + ROW_H;
        if top < self.scroll_top + LIST_PAD_Y {
            self.scroll_top = (top - LIST_PAD_Y).max(0.0);
        } else if bottom > self.scroll_top + self.viewport - LIST_PAD_Y {
            self.scroll_top = (bottom - self.viewport + LIST_PAD_Y).max(0.0);
        }
        self.clamp_scroll();
    }

    pub fn wheel(&mut self, dy: f32) {
        self.scroll_top -= dy;
        self.clamp_scroll();
    }

    pub fn rebuild_filtered(&mut self, prefer_path: Option<&str>) {
        let prev_path = prefer_path
            .map(str::to_string)
            .or_else(|| self.selected_entry().map(|e| e.path.clone()));

        self.filtered = folder_browse::filter_and_sort(
            &self.entries,
            &self.query,
            self.sort,
            self.show_hidden,
        );

        if self.filtered.is_empty() {
            self.selected = 0;
            self.scroll_top = 0.0;
            return;
        }

        if let Some(target) = prev_path {
            if let Some(pos) = self.filtered.iter().position(|item| {
                self.entries
                    .get(item.entry_idx)
                    .is_some_and(|e| folder_browse::paths_equal(&e.path, &target))
            }) {
                self.selected = pos;
                self.reveal_selected();
                return;
            }
        }

        if self.selected >= self.filtered.len() {
            self.selected = self.filtered.len() - 1;
        }
        self.clamp_scroll();
    }

    pub fn stash_images(&mut self) {
        if let FolderPreviewContent::Image { image, .. } =
            std::mem::replace(&mut self.preview_content, FolderPreviewContent::Empty)
        {
            self.stale_images.push(image);
        }
    }

    pub fn set_preview_content(&mut self, next: FolderPreviewContent) {
        if let FolderPreviewContent::Image { image, .. } =
            std::mem::replace(&mut self.preview_content, next)
        {
            self.stale_images.push(image);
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

    pub fn shown_actions(&self) -> Vec<usize> {
        panel::shown(&self.actions, &self.actions_filter)
    }

    pub fn reveal_action(&self, pos: usize) {
        let shown = self.shown_actions();
        let mut y = MENU_PADDING;
        let mut saw_danger_sep = false;
        let mut target_y = MENU_PADDING;
        for (idx, &entry_idx) in shown.iter().enumerate() {
            if idx > 0 && !saw_danger_sep && self.actions[entry_idx].danger {
                y += 9.0;
                saw_danger_sep = true;
            }
            if idx == pos {
                target_y = y;
                break;
            }
            y += MENU_ITEM;
        }
        let cur = (-f32::from(self.actions_scroll.offset().y)).max(0.0);
        let max_y = f32::from(self.actions_scroll.max_offset().y).max(0.0);
        let view_h = f32::from(self.actions_scroll.bounds().size.height).max(ACTION_LIST_VIEW_H);
        let bottom = target_y + MENU_ITEM + MENU_PADDING;
        let next = if target_y < cur + MENU_PADDING {
            (target_y - MENU_PADDING).clamp(0.0, max_y)
        } else if bottom > cur + view_h {
            (bottom - view_h).clamp(0.0, max_y)
        } else {
            cur
        };
        self.actions_scroll.set_offset(point(px(0.0), px(-next)));
    }
}

fn now_unix_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn active_fill(colours: &RowColours) -> Hsla {
    if colours.light {
        hsla(0.0, 0.0, 1.0, 0.44)
    } else {
        colours.selected
    }
}

fn active_border(colours: &RowColours) -> Hsla {
    if colours.light {
        hsla(0.0, 0.0, 0.0, 0.14)
    } else {
        colours.catch
    }
}

fn subtle_surface(colours: &RowColours) -> Hsla {
    if colours.light {
        hsla(0.0, 0.0, 0.0, 0.045)
    } else {
        hsla(0.0, 0.0, 1.0, 0.045)
    }
}

fn code_well_bg(colours: &RowColours) -> Hsla {
    colours.card.face
}

fn folder_tint(colours: &RowColours) -> (Hsla, Hsla) {
    if colours.light {
        (hsla(38.0 / 360.0, 0.78, 0.44, 0.14), rgb(0x9A6700).into())
    } else {
        (hsla(38.0 / 360.0, 0.85, 0.62, 0.14), rgb(0xF0B85A).into())
    }
}

fn semantic_file_mark(ext: Option<&str>) -> &'static str {
    let Some(ext) = ext else {
        return "file";
    };
    match ext {
        "rs" | "ts" | "mts" | "cts" | "tsx" | "js" | "mjs" | "cjs" | "jsx" | "py" | "go" | "c"
        | "h" | "cpp" | "cc" | "cxx" | "hpp" | "cs" | "java" | "swift" | "kt" | "svelte"
        | "html" | "htm" | "css" | "scss" | "json" | "jsonc" | "toml" | "yaml" | "yml" | "xml"
        | "sql" => "code",
        "ps1" | "sh" | "bash" | "zsh" | "bat" | "cmd" => "terminal",
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg" | "ico" => "image",
        "zip" | "7z" | "rar" | "tar" | "gz" | "xz" | "cab" | "iso" | "nupkg" | "jar" => "package",
        "mp4" | "mkv" | "mov" | "avi" | "webm" | "wmv" | "m4v" => "film-strip",
        "mp3" | "wav" | "flac" | "aac" | "ogg" | "m4a" | "wma" => "speaker-high",
        "md" | "markdown" | "txt" | "log" | "csv" | "tsv" | "pdf" | "doc" | "docx" => "file-text",
        _ => "file",
    }
}

fn unavailable_reason(entry: &FolderEntry) -> &'static str {
    if entry.size == 0 {
        return "Empty file";
    }
    let Some(ext) = entry.extension.as_deref() else {
        return "Preview unavailable for this file";
    };
    match ext {
        "pdf" => "PDF preview is not rendered inline",
        "zip" | "7z" | "rar" | "tar" | "gz" | "xz" | "cab" | "iso" => {
            "Archive contents are not expanded inline"
        }
        "mp4" | "mkv" | "mov" | "avi" | "webm" | "wmv" | "m4v" => {
            "Video preview is not rendered inline"
        }
        "mp3" | "wav" | "flac" | "aac" | "ogg" | "m4a" | "wma" => {
            "Audio preview is not played inline"
        }
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" => {
            if entry.size > PREVIEW_IMAGE_LIMIT_BYTES {
                "Image exceeds 2 MB inline preview limit"
            } else {
                "Image preview unavailable"
            }
        }
        "exe" | "dll" | "sys" | "msi" | "pdb" | "wasm" => "Binary executable",
        _ => "Preview unavailable for this file",
    }
}

fn render_highlighted_name(
    name: &str,
    matched: &[usize],
    colours: &RowColours,
    selected: bool,
    hidden: bool,
) -> AnyElement {
    let base_ink = if hidden && !selected {
        colours.meta
    } else {
        colours.text
    };
    if matched.is_empty() {
        return div()
            .flex_1()
            .min_w_0()
            .text_size(px(12.5))
            .font_weight(if selected {
                FontWeight::MEDIUM
            } else {
                FontWeight::NORMAL
            })
            .text_color(base_ink)
            .truncate()
            .child(name.to_string())
            .into_any_element();
    }

    let mut runs: Vec<(String, bool)> = Vec::new();
    let mut cur = String::new();
    let mut cur_hit = false;
    for (i, ch) in name.chars().enumerate() {
        let hit = matched.binary_search(&i).is_ok();
        if i > 0 && hit != cur_hit {
            runs.push((std::mem::take(&mut cur), cur_hit));
        }
        cur_hit = hit;
        cur.push(ch);
    }
    if !cur.is_empty() {
        runs.push((cur, cur_hit));
    }

    let match_ink = colours.matched;

    div()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .flex()
        .items_center()
        .children(runs.into_iter().map(|(seg, hit)| {
            div()
                .flex_none()
                .text_size(px(12.5))
                .font_weight(if hit {
                    FontWeight::SEMIBOLD
                } else if selected {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .text_color(if hit { match_ink } else { base_ink })
                .child(seg)
        }))
        .into_any_element()
}

fn render_action_title(
    title: &str,
    filter: &str,
    primary: bool,
    danger: bool,
    ink: Hsla,
    colours: &RowColours,
) -> AnyElement {
    let Some(range) = panel::matched(title, filter) else {
        return div()
            .flex_1()
            .min_w_0()
            .text_size(px(MENU_TEXT))
            .font_weight(if primary {
                FontWeight::MEDIUM
            } else {
                FontWeight::NORMAL
            })
            .text_color(ink)
            .truncate()
            .child(title.to_string())
            .into_any_element();
    };

    let match_ink = if danger { ink } else { colours.matched };
    let head = title[..range.start].to_string();
    let mid = title[range.start..range.end].to_string();
    let tail = title[range.end..].to_string();

    div()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .flex()
        .items_center()
        .when(!head.is_empty(), |el| {
            el.child(
                div()
                    .flex_none()
                    .text_size(px(MENU_TEXT))
                    .font_weight(if primary {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(ink)
                    .child(head),
            )
        })
        .child(
            div()
                .flex_none()
                .text_size(px(MENU_TEXT))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(match_ink)
                .child(mid),
        )
        .when(!tail.is_empty(), |el| {
            el.child(
                div()
                    .flex_none()
                    .text_size(px(MENU_TEXT))
                    .font_weight(if primary {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(ink)
                    .child(tail),
            )
        })
        .into_any_element()
}

fn is_mutating_action(action_id: &str) -> bool {
    matches!(
        action_id,
        "flashrail.file.recycle"
            | "flashrail.file.compress"
            | "flashrail.file.rename"
            | "flashrail.file.move"
            | "flashrail.image.toPng"
            | "flashrail.image.toJpeg"
    )
}

fn is_handoff_action(action_id: &str) -> bool {
    matches!(
        action_id,
        "flashrail.launch" | "flashrail.file.terminal" | "flashrail.revealInFolder"
    )
}

fn filter_folder_actions(mut entries: Vec<PanelEntry>, is_dir: bool) -> Vec<PanelEntry> {
    if !is_dir {
        entries.retain(|e| e.id != "flashrail.folder.browse");
    } else {
        for e in &mut entries {
            if e.id == "flashrail.launch" {
                e.title = "Open in Explorer".to_string();
            }
        }
        if let Some(pos) = entries
            .iter()
            .position(|e| e.id == "flashrail.folder.browse")
        {
            let mut browse = entries.remove(pos);
            browse.title = "Open Folder".to_string();
            browse.primary = true;
            browse.shortcut = Some(flashrail_core::action_keys::Shortcut {
                modifiers: Vec::new(),
                key: "enter".to_string(),
            });
            for other in &mut entries {
                if other.primary {
                    other.primary = false;
                    other.shortcut = None;
                }
            }
            entries.insert(0, browse);
        }
    }
    entries
}

fn pluralize(n: usize, singular: &str, plural: &str) -> String {
    if n == 1 {
        format!("{n} {singular}")
    } else {
        format!("{n} {plural}")
    }
}

impl LauncherView {
    pub fn open_folder_browse(
        &mut self,
        path: String,
        focus_path: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_folder_browse_with_opts(path, focus_path, FolderSort::Name, false, window, cx);
    }

    pub(crate) fn open_folder_browse_with_opts(
        &mut self,
        path: String,
        focus_path: Option<String>,
        sort: FolderSort,
        show_hidden: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.leave_current_mode(window, cx);
        let mut state = FolderBrowseState::new(path, focus_path);
        state.sort = sort;
        state.show_hidden = show_hidden;
        let placeholder = format!(
            "Filter {}...",
            folder_browse::folder_display_name(&state.path)
        );
        self.mode = LauncherMode::FolderBrowse(Box::new(state));
        self.panel = None;
        self.menu = None;
        self.not_drawn = None;
        self.status.clear();
        self.undo = None;
        self.undo_selection = None;
        self.field.update(cx, |field, cx| {
            field.set_value("", window, cx);
            field.set_placeholder(&placeholder, window, cx);
            field.focus(window, cx);
        });
        self.settle(cx);
        self.folder_browse_load(true, cx);
        cx.notify();
    }

    pub fn folder_browse_navigate(
        &mut self,
        path: String,
        focus_path: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let expanded = folder_browse::expand_env_path(&path);
        let norm = folder_browse::normalize_display_path(&expanded);
        let display_name = folder_browse::folder_display_name(&norm);
        let placeholder = format!("Filter {display_name}...");
        if let LauncherMode::FolderBrowse(s) = &mut self.mode {
            s.stash_images();
            s.flush_stale_images(window, cx);
            s.list_task = None;
            s.preview_task = None;
            s.preview_gen += 1;
            s.preview_path = None;
            s.preview_content = FolderPreviewContent::Empty;
            s.preview_scroll.set_offset(point(px(0.0), px(0.0)));
            s.entries.clear();
            s.filtered.clear();
            s.total_count = 0;
            s.hidden_count = 0;
            s.truncated = false;
            s.actions_open = false;
            s.actions_filter.clear();
            s.actions.clear();
            s.actions_for_path.clear();
            s.actions_gen += 1;
            s.actions_loading = false;
            s.actions_selected = 0;
            s.actions_hovered = None;
            s.action_busy = false;
            s.action_gen += 1;
            s.undo = None;
            s.path = norm.clone();
            s.placeholder_name = display_name;
            let p = Path::new(&norm);
            s.parent = folder_browse::parent_folder_of(p);
            s.breadcrumbs = folder_browse::breadcrumbs_for(p);
            s.query.clear();
            s.selected = 0;
            s.scroll_top = 0.0;
            s.pending_focus_path = focus_path;
            s.error = None;
            s.loading = true;
            s.hovered_row = None;
            s.hovered_crumb = None;
            s.hovered_sample = None;
            s.hovered_error_up = false;
            s.status_notice = None;
        }
        self.brain.forget_file_previews();
        self.field.update(cx, |field, cx| {
            field.set_value("", window, cx);
            field.set_placeholder(&placeholder, window, cx);
            field.focus(window, cx);
        });
        self.folder_browse_load(true, cx);
        cx.notify();
    }

    pub(crate) fn folder_browse_reload(
        &mut self,
        focus_path: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if let LauncherMode::FolderBrowse(s) = &mut self.mode {
            if let Some(fp) = focus_path {
                s.pending_focus_path = Some(fp);
            }
            s.error = None;
            s.loading = true;
            s.preview_task = None;
            s.preview_gen += 1;
            s.preview_path = None;
            s.actions_for_path.clear();
            s.actions.clear();
            s.actions_gen += 1;
            s.actions_loading = false;
        }
        self.brain.forget_file_previews();
        self.folder_browse_load(true, cx);
        cx.notify();
    }

    pub fn folder_browse_go_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let nav = match &self.mode {
            LauncherMode::FolderBrowse(s) => s.parent.clone().map(|par| (par, s.path.clone())),
            _ => None,
        };
        if let Some((parent, current)) = nav {
            self.folder_browse_navigate(parent, Some(current), window, cx);
        } else if let LauncherMode::FolderBrowse(s) = &mut self.mode {
            s.status_notice = Some(("Already at drive root".to_string(), false));
            cx.notify();
        }
    }

    fn folder_browse_load(&mut self, immediate_preview: bool, cx: &mut Context<Self>) {
        let (path, gen) = match &mut self.mode {
            LauncherMode::FolderBrowse(s) => {
                s.list_gen += 1;
                s.loading = true;
                (s.path.clone(), s.list_gen)
            }
            _ => return,
        };
        let answer = self.brain.list_folder(path);
        let task = cx.spawn(async move |view, cx| {
            polled("list folder", async move {
                let res = answer.await;
                let _ = view.update(cx, |view, cx| {
                    let applied = if let LauncherMode::FolderBrowse(s) = &mut view.mode {
                        if s.list_gen != gen {
                            false
                        } else {
                            s.loading = false;
                            s.list_task = None;
                            match res {
                                Ok(FolderListing {
                                    path,
                                    parent,
                                    breadcrumbs,
                                    entries,
                                    total_count,
                                    hidden_count,
                                    truncated,
                                    focus_path,
                                }) => {
                                    s.path = path;
                                    s.parent = parent;
                                    s.breadcrumbs = breadcrumbs;
                                    s.entries = entries;
                                    s.total_count = total_count;
                                    s.hidden_count = hidden_count;
                                    s.truncated = truncated;
                                    s.error = None;
                                    let focus = s.pending_focus_path.take().or(focus_path);
                                    if let Some(ref target) = focus {
                                        if s.entries.iter().any(|e| {
                                            e.hidden && folder_browse::paths_equal(&e.path, target)
                                        }) {
                                            s.show_hidden = true;
                                        }
                                    }
                                    s.rebuild_filtered(focus.as_deref());
                                }
                                Err(why) => {
                                    s.pending_focus_path = None;
                                    s.entries.clear();
                                    s.filtered.clear();
                                    s.total_count = 0;
                                    s.hidden_count = 0;
                                    s.truncated = false;
                                    s.selected = 0;
                                    s.error = Some(why);
                                    s.set_preview_content(FolderPreviewContent::Empty);
                                    s.preview_path = None;
                                }
                            }
                            true
                        }
                    } else {
                        false
                    };
                    if applied && view.up {
                        view.folder_browse_schedule_preview(immediate_preview, cx);
                        view.folder_browse_load_actions(cx);
                        cx.notify();
                    }
                });
            })
            .await
        });
        if let LauncherMode::FolderBrowse(s) = &mut self.mode {
            s.list_task = Some(task);
        }
    }

    pub(crate) fn folder_browse_query_changed(&mut self, cx: &mut Context<Self>) {
        let q = self.query(cx);
        let changed = if let LauncherMode::FolderBrowse(s) = &mut self.mode {
            if s.query == q {
                false
            } else {
                s.query = q;
                s.status_notice = None;
                s.undo = None;
                s.rebuild_filtered(None);
                true
            }
        } else {
            false
        };
        if changed {
            self.folder_browse_schedule_preview(false, cx);
            self.folder_browse_load_actions(cx);
            cx.notify();
        }
    }

    pub(crate) fn folder_browse_select(&mut self, idx: usize, reveal: bool, cx: &mut Context<Self>) {
        let changed = if let LauncherMode::FolderBrowse(s) = &mut self.mode {
            if s.filtered.is_empty() {
                false
            } else {
                let clamped = idx.min(s.filtered.len() - 1);
                let diff = clamped != s.selected;
                s.selected = clamped;
                if reveal {
                    s.reveal_selected();
                }
                diff
            }
        } else {
            false
        };
        if changed {
            self.folder_browse_schedule_preview(false, cx);
            self.folder_browse_load_actions(cx);
            cx.notify();
        }
    }

    pub(crate) fn folder_browse_schedule_preview(&mut self, immediate: bool, cx: &mut Context<Self>) {
        if !self.up {
            return;
        }
        let target = match &mut self.mode {
            LauncherMode::FolderBrowse(s) => {
                let Some(entry) = s.selected_entry().cloned() else {
                    s.preview_task = None;
                    s.preview_gen += 1;
                    s.preview_path = None;
                    s.set_preview_content(FolderPreviewContent::Empty);
                    return;
                };
                if s.preview_path.as_deref() == Some(entry.path.as_str())
                    && !matches!(s.preview_content, FolderPreviewContent::Empty)
                {
                    return;
                }
                s.preview_gen += 1;
                s.preview_path = Some(entry.path.clone());
                s.preview_scroll.set_offset(point(px(0.0), px(0.0)));
                if immediate || matches!(s.preview_content, FolderPreviewContent::Empty) {
                    s.set_preview_content(FolderPreviewContent::Loading);
                }
                (entry, s.preview_gen)
            }
            _ => return,
        };

        let (entry, gen) = target;
        let delay = if immediate {
            std::time::Duration::ZERO
        } else {
            preview::SETTLE
        };
        let brain = self.brain.clone();
        let task = cx.spawn(async move |view, cx| {
            polled("folder browse preview", async move {
                if !delay.is_zero() {
                    cx.background_executor().timer(delay).await;
                }
                let still_wanted = view
                    .read_with(cx, |v, _| {
                        v.up && matches!(
                            &v.mode,
                            LauncherMode::FolderBrowse(s) if s.preview_gen == gen
                        )
                    })
                    .unwrap_or(false);
                if !still_wanted {
                    return;
                }

                let next = if entry.is_dir {
                    match brain.folder_summary(entry.path.clone()).await {
                        Ok(summary) => FolderPreviewContent::Folder(summary),
                        Err(_) => {
                            FolderPreviewContent::Unavailable("Could not read folder contents")
                        }
                    }
                } else {
                    match brain.file_preview(entry.path.clone()).await {
                        Ok(Some(Seen::Text(lines))) => {
                            let truncated = lines.len() > MAX_PREVIEW_LINES
                                || entry.size > PREVIEW_TEXT_LIMIT_BYTES;
                            let clipped = if lines.len() > MAX_PREVIEW_LINES {
                                lines.into_iter().take(MAX_PREVIEW_LINES).collect()
                            } else {
                                lines
                            };
                            FolderPreviewContent::Text {
                                lines: clipped,
                                truncated,
                            }
                        }
                        Ok(Some(Seen::Picture { format, bytes })) => {
                            let img_fmt = match format {
                                PreviewFormat::Png => image::ImageFormat::Png,
                                PreviewFormat::Jpeg => image::ImageFormat::Jpeg,
                                PreviewFormat::Gif => image::ImageFormat::Gif,
                                PreviewFormat::Webp => image::ImageFormat::WebP,
                                PreviewFormat::Bmp => image::ImageFormat::Bmp,
                            };
                            let validated = cx
                                .background_executor()
                                .spawn(async move {
                                    validate_raster_bytes_with_dims(bytes, img_fmt)
                                })
                                .await;
                            match validated {
                                Some((safe, gpui_fmt, dims)) => FolderPreviewContent::Image {
                                    image: Arc::new(Image::from_bytes(gpui_fmt, safe)),
                                    dims: Some(dims),
                                },
                                None => {
                                    FolderPreviewContent::Unavailable("Image preview unavailable")
                                }
                            }
                        }
                        Ok(None) => FolderPreviewContent::Unavailable(unavailable_reason(&entry)),
                        Err(_) => FolderPreviewContent::Unavailable("Could not read file preview"),
                    }
                };

                let _ = view.update(cx, |view, cx| {
                    if !view.up {
                        return;
                    }
                    if let LauncherMode::FolderBrowse(s) = &mut view.mode {
                        if s.preview_gen == gen {
                            s.set_preview_content(next);
                            s.preview_task = None;
                            cx.notify();
                        }
                    }
                });
            })
            .await
        });

        if let LauncherMode::FolderBrowse(s) = &mut self.mode {
            s.preview_task = Some(task);
        }
    }

    fn folder_browse_load_actions(&mut self, cx: &mut Context<Self>) {
        if !self.up {
            return;
        }
        let want = match &mut self.mode {
            LauncherMode::FolderBrowse(s) => {
                let Some(entry) = s.selected_entry().cloned() else {
                    s.actions_gen += 1;
                    s.actions.clear();
                    s.actions_for_path.clear();
                    s.actions_loading = false;
                    s.actions_selected = 0;
                    s.actions_hovered = None;
                    return;
                };
                if s.actions_for_path == entry.path && (!s.actions.is_empty() || s.actions_loading) {
                    return;
                }
                s.actions_gen += 1;
                s.actions_for_path = entry.path.clone();
                s.actions.clear();
                s.actions_selected = 0;
                s.actions_hovered = None;
                s.actions_loading = true;
                (entry.to_row(), entry.is_dir, s.actions_gen)
            }
            _ => return,
        };

        let (row, is_dir, gen) = want;
        let answer = self.brain.actions(row);
        cx.spawn(async move |view, cx| {
            polled("folder browse actions", async move {
                let res = answer.await;
                let _ = view.update(cx, |view, cx| {
                    if !view.up {
                        return;
                    }
                    if let LauncherMode::FolderBrowse(s) = &mut view.mode {
                        if s.actions_gen == gen {
                            s.actions_loading = false;
                            let raw = res
                                .map(|list| panel::entries(&list))
                                .unwrap_or_default();
                            s.actions = filter_folder_actions(raw, is_dir);
                            let shown_len = s.shown_actions().len();
                            if shown_len == 0 {
                                s.actions_selected = 0;
                            } else if s.actions_selected >= shown_len {
                                s.actions_selected = shown_len - 1;
                            }
                            cx.notify();
                        }
                    }
                });
            })
            .await
        })
        .detach();
    }

    fn folder_browse_open_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let entry = match &self.mode {
            LauncherMode::FolderBrowse(s) if !(s.loading && s.entries.is_empty()) => {
                s.selected_entry().cloned()
            }
            _ => None,
        };
        let Some(entry) = entry else {
            return;
        };
        if entry.is_dir {
            self.folder_browse_navigate(entry.path, None, window, cx);
            return;
        }
        let row = entry.to_row();
        let answer = self.brain.open(row, String::new());
        cx.spawn(async move |view, cx| {
            polled("open file from folder browse", async move {
                let res = answer.await;
                let _ = view.update_in(cx, |view, window, cx| {
                    match res {
                        Ok(opened) => {
                            if !opened.message.is_empty() {
                                view.status = opened.message.clone();
                                if let LauncherMode::FolderBrowse(s) = &mut view.mode {
                                    s.status_notice = Some((opened.message, false));
                                }
                            }
                            view.followed(opened.follow, window, cx);
                        }
                        Err(why) => {
                            let msg = footer::sentence(&why);
                            view.status = msg.clone();
                            if let LauncherMode::FolderBrowse(s) = &mut view.mode {
                                s.status_notice = Some((msg, true));
                            }
                        }
                    }
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    pub(crate) fn folder_browse_toggle_actions(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let opening = if let LauncherMode::FolderBrowse(s) = &mut self.mode {
            if s.loading && s.entries.is_empty() {
                return;
            }
            if s.selected_entry().is_none() {
                s.status_notice = Some((footer::NO_ACTIONS.to_string(), false));
                cx.notify();
                return;
            }
            s.actions_open = !s.actions_open;
            s.actions_filter.clear();
            s.actions_selected = 0;
            s.actions_hovered = None;
            s.actions_scroll.set_offset(point(px(0.0), px(0.0)));
            s.actions_open
        } else {
            return;
        };
        if opening {
            self.folder_browse_load_actions(cx);
            window.focus(&self.card_focus, cx);
        } else {
            self.field.update(cx, |f, cx| f.focus(window, cx));
        }
        cx.notify();
    }

    fn folder_browse_run_action(
        &mut self,
        entry_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let picked = match &mut self.mode {
            LauncherMode::FolderBrowse(s) => {
                if s.action_busy || (s.loading && s.entries.is_empty()) {
                    return;
                }
                s.actions_open = false;
                s.actions_filter.clear();
                s.actions_hovered = None;
                let Some(action) = s.actions.get(entry_idx).cloned() else {
                    return;
                };
                let Some(item) = s.selected_entry().cloned() else {
                    return;
                };
                (
                    action,
                    item,
                    s.path.clone(),
                    s.sort,
                    s.show_hidden,
                    s.query.clone(),
                )
            }
            _ => return,
        };
        self.field.update(cx, |f, cx| f.focus(window, cx));
        let (action, item, current_dir, sort, show_hidden, action_query) = picked;

        if action.id == "flashrail.folder.browse" && item.is_dir {
            self.folder_browse_navigate(item.path, None, window, cx);
            return;
        }
        if action.primary && !item.is_dir {
            self.folder_browse_open_selected(window, cx);
            return;
        }

        let row = item.to_row();
        if let Some(flow) = panel::inline_flow(&action.id) {
            self.open_panel_flow(
                flow,
                row,
                ReturnTarget::FolderBrowse {
                    path: current_dir,
                    focus_path: Some(item.path),
                    sort,
                    show_hidden,
                },
                window,
                cx,
            );
            return;
        }

        let action_gen = if let LauncherMode::FolderBrowse(s) = &mut self.mode {
            s.action_busy = true;
            s.action_gen += 1;
            s.action_gen
        } else {
            return;
        };
        cx.notify();

        let action_id = action.id.clone();
        let refresh_after = is_mutating_action(&action_id);
        let handoff = is_handoff_action(&action_id);
        let answer = self.brain.run_action(action_id.clone(), row);
        cx.spawn(async move |view, cx| {
            polled("folder browse action", async move {
                let res = answer.await;
                let _ = view.update(cx, |view, cx| {
                    let mut should_reload = false;
                    let mut should_hide = false;
                    if let LauncherMode::FolderBrowse(s) = &mut view.mode {
                        if s.action_gen != action_gen {
                            return;
                        }
                        s.action_busy = false;
                        let same_dir = folder_browse::paths_equal(&s.path, &current_dir);
                        match res {
                            Ok((msg, undo)) => {
                                let final_msg = if let Some(uid) = undo {
                                    if same_dir {
                                        s.undo = Some((uid, action_query.clone()));
                                    }
                                    view.undo = Some((uid, action_query.clone()));
                                    footer::with_undo(&msg)
                                } else {
                                    msg
                                };
                                s.status_notice = Some((final_msg.clone(), false));
                                view.status = final_msg;
                                should_reload = refresh_after && same_dir && view.up;
                                should_hide = handoff && undo.is_none() && view.up;
                            }
                            Err(why) => {
                                let msg = footer::sentence(&why);
                                s.status_notice = Some((msg.clone(), true));
                                view.status = msg;
                            }
                        }
                    }
                    if should_reload {
                        view.folder_browse_reload(None, cx);
                    }
                    if should_hide {
                        flashrail_core::summon::forget_foreground();
                        view.hide_launcher();
                    }
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    fn folder_browse_undo(&mut self, cx: &mut Context<Self>) -> bool {
        let query = self.query(cx);
        let uid = match &mut self.mode {
            LauncherMode::FolderBrowse(s) => s
                .undo
                .take_if(|(_, said)| *said == query)
                .map(|(id, _)| id),
            _ => None,
        };
        let Some(id) = uid else {
            return false;
        };
        if self.undo.as_ref().is_some_and(|(u, _)| *u == id) {
            self.undo = None;
        }
        let origin_dir = match &self.mode {
            LauncherMode::FolderBrowse(s) => s.path.clone(),
            _ => return false,
        };
        let answer = self.brain.undo(id);
        cx.spawn(async move |view, cx| {
            polled("folder browse undo", async move {
                let res = answer.await;
                let _ = view.update(cx, |view, cx| {
                    let mut reload = false;
                    if let LauncherMode::FolderBrowse(s) = &mut view.mode {
                        match res {
                            Ok(msg) => {
                                s.status_notice = Some((msg.clone(), false));
                                view.status = msg;
                                reload =
                                    folder_browse::paths_equal(&s.path, &origin_dir) && view.up;
                            }
                            Err(why) => {
                                let msg = footer::sentence(&why);
                                s.status_notice = Some((msg.clone(), true));
                                view.status = msg;
                            }
                        }
                    }
                    if reload {
                        view.folder_browse_reload(None, cx);
                    }
                    cx.notify();
                });
            })
            .await
        })
        .detach();
        true
    }

    pub(crate) fn folder_browse_key(
        &mut self,
        input: &KeyInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if input.ctrl && !input.alt && !input.shift && !input.meta && input.key == "," {
            self.settings(None, cx);
            return true;
        }

        let actions_open = matches!(&self.mode, LauncherMode::FolderBrowse(s) if s.actions_open);
        if actions_open {
            if (input.ctrl || input.meta) && !input.alt && !input.shift && input.key == "Backspace"
            {
                if let LauncherMode::FolderBrowse(s) = &mut self.mode {
                    s.actions_filter.clear();
                    s.actions_selected = 0;
                    s.actions_scroll.set_offset(point(px(0.0), px(0.0)));
                }
                cx.notify();
                return true;
            }
            if (input.ctrl || input.meta)
                && !input.alt
                && !input.shift
                && input.key.eq_ignore_ascii_case("V")
            {
                if let Some(pasted) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    let first_line = pasted.lines().next().unwrap_or("").trim();
                    if !first_line.is_empty() {
                        if let LauncherMode::FolderBrowse(s) = &mut self.mode {
                            s.actions_filter.push_str(first_line);
                            s.actions_selected = 0;
                            s.actions_scroll.set_offset(point(px(0.0), px(0.0)));
                        }
                        cx.notify();
                    }
                }
                return true;
            }

            let opens = self.keys.navigation.get(&input.chord) == Some(&Move::Actions)
                || ((input.ctrl || input.meta)
                    && !input.alt
                    && !input.shift
                    && input.key.eq_ignore_ascii_case("K"));
            let key_action = match &self.mode {
                LauncherMode::FolderBrowse(s) => {
                    let shown = s.shown_actions();
                    panel::key(
                        input,
                        opens,
                        s.actions_selected,
                        shown.len(),
                        &s.actions_filter,
                    )
                }
                _ => return true,
            };
            match key_action {
                PanelKey::Close => {
                    if let LauncherMode::FolderBrowse(s) = &mut self.mode {
                        s.actions_open = false;
                        s.actions_filter.clear();
                        s.actions_hovered = None;
                    }
                    self.field.update(cx, |f, cx| f.focus(window, cx));
                    cx.notify();
                }
                PanelKey::ClearFilter => {
                    if let LauncherMode::FolderBrowse(s) = &mut self.mode {
                        s.actions_filter.clear();
                        s.actions_selected = 0;
                        s.actions_scroll.set_offset(point(px(0.0), px(0.0)));
                    }
                    cx.notify();
                }
                PanelKey::Select(at) => {
                    if let LauncherMode::FolderBrowse(s) = &mut self.mode {
                        s.actions_selected = at;
                        s.reveal_action(at);
                    }
                    cx.notify();
                }
                PanelKey::Run(at) => {
                    let entry_idx = match &self.mode {
                        LauncherMode::FolderBrowse(s) => s.shown_actions().get(at).copied(),
                        _ => None,
                    };
                    if let Some(idx) = entry_idx {
                        self.folder_browse_run_action(idx, window, cx);
                    }
                }
                PanelKey::Type(Some(text)) => {
                    if let LauncherMode::FolderBrowse(s) = &mut self.mode {
                        if !s.actions_filter.is_empty() || !text.trim().is_empty() {
                            s.actions_filter.push_str(&text);
                            s.actions_selected = 0;
                            s.actions_scroll.set_offset(point(px(0.0), px(0.0)));
                        }
                    }
                    cx.notify();
                }
                PanelKey::Type(None) => {
                    if let LauncherMode::FolderBrowse(s) = &mut self.mode {
                        s.actions_filter.pop();
                        s.actions_selected = 0;
                        s.actions_scroll.set_offset(point(px(0.0), px(0.0)));
                    }
                    cx.notify();
                }
                PanelKey::Nothing => {
                    if !input.composing && !input.dead {
                        let shortcut_hit = match &self.mode {
                            LauncherMode::FolderBrowse(s) => panel::shortcut_for(input, &s.actions),
                            _ => None,
                        };
                        if let Some(idx) = shortcut_hit {
                            self.folder_browse_run_action(idx, window, cx);
                        }
                    }
                }
            }
            return true;
        }

        if (input.ctrl || input.meta) && !input.alt && !input.shift && input.key == "Z" {
            let query = self.query(cx);
            let undo_matches = matches!(
                &self.mode,
                LauncherMode::FolderBrowse(s)
                    if s.undo.as_ref().is_some_and(|(_, said)| *said == query)
            );
            if undo_matches {
                return self.folder_browse_undo(cx);
            }
        }

        let opens_actions = self.keys.navigation.get(&input.chord) == Some(&Move::Actions)
            || ((input.ctrl || input.meta)
                && !input.alt
                && !input.shift
                && input.key.eq_ignore_ascii_case("K"));
        if opens_actions {
            self.folder_browse_toggle_actions(window, cx);
            return true;
        }

        if (input.ctrl || input.meta)
            && !input.alt
            && !input.shift
            && input.key.eq_ignore_ascii_case("H")
        {
            let toggled = if let LauncherMode::FolderBrowse(s) = &mut self.mode {
                s.show_hidden = !s.show_hidden;
                s.rebuild_filtered(None);
                true
            } else {
                false
            };
            if toggled {
                self.folder_browse_schedule_preview(false, cx);
                self.folder_browse_load_actions(cx);
                cx.notify();
            }
            return true;
        }

        if (input.ctrl || input.meta) && !input.alt && input.key.eq_ignore_ascii_case("S") {
            let cycled = if let LauncherMode::FolderBrowse(s) = &mut self.mode {
                s.sort = if input.shift {
                    s.sort.prev()
                } else {
                    s.sort.next()
                };
                s.rebuild_filtered(None);
                true
            } else {
                false
            };
            if cycled {
                self.folder_browse_schedule_preview(false, cx);
                self.folder_browse_load_actions(cx);
                cx.notify();
            }
            return true;
        }

        if ((input.ctrl || input.meta) && !input.alt && !input.shift && matches!(input.key.as_str(), "Down" | "Up"))
            || (input.shift && !input.ctrl && !input.alt && !input.meta && matches!(input.key.as_str(), "PageDown" | "PageUp"))
        {
            if let LauncherMode::FolderBrowse(s) = &self.mode {
                let delta = match input.key.as_str() {
                    "Down" => 51.0,
                    "Up" => -51.0,
                    "PageDown" => 170.0,
                    "PageUp" => -170.0,
                    _ => 0.0,
                };
                let cur = (-f32::from(s.preview_scroll.offset().y)).max(0.0);
                let max_y = f32::from(s.preview_scroll.max_offset().y).max(0.0);
                let next = (cur + delta).clamp(0.0, max_y);
                s.preview_scroll.set_offset(point(px(0.0), px(-next)));
                cx.notify();
            }
            return true;
        }

        if (input.key == "F5" && !input.ctrl && !input.alt && !input.shift && !input.meta)
            || ((input.ctrl || input.meta) && !input.alt && !input.shift && input.key == "R")
        {
            self.folder_browse_reload(None, cx);
            return true;
        }

        let sel_range = self.selection(cx);
        let text_selected = !sel_range.is_empty();
        if !text_selected && !input.composing {
            let direct_action = match &self.mode {
                LauncherMode::FolderBrowse(s) if !(s.loading && s.entries.is_empty()) => {
                    panel::shortcut_for(input, &s.actions)
                }
                _ => None,
            };
            if let Some(at) = direct_action {
                let is_primary = match &self.mode {
                    LauncherMode::FolderBrowse(s) => {
                        s.actions.get(at).is_some_and(|e| e.primary)
                    }
                    _ => false,
                };
                if !is_primary {
                    self.folder_browse_run_action(at, window, cx);
                    return true;
                }
            }
        }

        let query = self.query(cx);
        let query_empty = query.is_empty();
        let caret_at_end = sel_range.is_empty() && sel_range.end == query.len();
        let plain = !input.ctrl && !input.alt && !input.shift && !input.meta;

        if input.alt && !input.ctrl && !input.shift && !input.meta && !input.repeat {
            if input.key == "Left" || input.key == "Up" {
                self.folder_browse_go_up(window, cx);
                return true;
            }
            if input.key == "Right" {
                let is_dir = matches!(
                    &self.mode,
                    LauncherMode::FolderBrowse(s)
                        if !(s.loading && s.entries.is_empty())
                            && s.selected_entry().is_some_and(|e| e.is_dir)
                );
                if is_dir {
                    self.folder_browse_open_selected(window, cx);
                }
                return true;
            }
        }

        match input.key.as_str() {
            "Escape" if plain => {
                if !query_empty {
                    self.field.update(cx, |f, cx| f.set_value("", window, cx));
                    self.folder_browse_query_changed(cx);
                } else {
                    self.exit_subview_to_root(window, cx);
                }
                true
            }
            "Backspace" if plain && query_empty => {
                if !input.repeat {
                    self.folder_browse_go_up(window, cx);
                }
                true
            }
            "Left" if plain && query_empty => {
                if !input.repeat {
                    self.folder_browse_go_up(window, cx);
                }
                true
            }
            "Right"
                if (plain || input.ctrl)
                    && !input.alt
                    && !input.shift
                    && !input.meta
                    && caret_at_end =>
            {
                let is_dir = matches!(
                    &self.mode,
                    LauncherMode::FolderBrowse(s)
                        if !(s.loading && s.entries.is_empty())
                            && s.selected_entry().is_some_and(|e| e.is_dir)
                );
                if is_dir {
                    if !input.repeat {
                        self.folder_browse_open_selected(window, cx);
                    }
                    true
                } else {
                    false
                }
            }
            "Enter" if plain => {
                if !input.repeat {
                    self.folder_browse_open_selected(window, cx);
                }
                true
            }
            "Down" if plain => {
                let next = match &self.mode {
                    LauncherMode::FolderBrowse(s) if !s.filtered.is_empty() => {
                        Some((s.selected + 1) % s.filtered.len())
                    }
                    _ => None,
                };
                if let Some(i) = next {
                    self.folder_browse_select(i, true, cx);
                }
                true
            }
            "Up" if plain => {
                let next = match &self.mode {
                    LauncherMode::FolderBrowse(s) if !s.filtered.is_empty() => {
                        Some((s.selected + s.filtered.len() - 1) % s.filtered.len())
                    }
                    _ => None,
                };
                if let Some(i) = next {
                    self.folder_browse_select(i, true, cx);
                }
                true
            }
            "PageDown" if plain => {
                let next = match &self.mode {
                    LauncherMode::FolderBrowse(s) if !s.filtered.is_empty() => {
                        let page = ((s.viewport / ROW_H).floor() as usize).max(1);
                        Some((s.selected + page).min(s.filtered.len() - 1))
                    }
                    _ => None,
                };
                if let Some(i) = next {
                    self.folder_browse_select(i, true, cx);
                }
                true
            }
            "PageUp" if plain => {
                let next = match &self.mode {
                    LauncherMode::FolderBrowse(s) if !s.filtered.is_empty() => {
                        let page = ((s.viewport / ROW_H).floor() as usize).max(1);
                        Some(s.selected.saturating_sub(page))
                    }
                    _ => None,
                };
                if let Some(i) = next {
                    self.folder_browse_select(i, true, cx);
                }
                true
            }
            "Home" if plain && query_empty => {
                self.folder_browse_select(0, true, cx);
                true
            }
            "End" if plain && query_empty => {
                let last = match &self.mode {
                    LauncherMode::FolderBrowse(s) if !s.filtered.is_empty() => {
                        Some(s.filtered.len() - 1)
                    }
                    _ => None,
                };
                if let Some(i) = last {
                    self.folder_browse_select(i, true, cx);
                }
                true
            }
            "Tab" if plain => true,
            _ => false,
        }
    }

    pub(crate) fn draw_folder_browse_header_controls(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let colours = self.colours;
        let (sort, show_hidden, hovered_sort, hovered_hidden) = match &self.mode {
            LauncherMode::FolderBrowse(s) => {
                (s.sort, s.show_hidden, s.hovered_sort, s.hovered_hidden)
            }
            _ => return div().into_any_element(),
        };

        let sort_bg = if hovered_sort {
            colours.hover
        } else {
            subtle_surface(&colours)
        };
        let hidden_bg = if show_hidden {
            if colours.light {
                colours.tile
            } else {
                colours.selected
            }
        } else if hovered_hidden {
            colours.hover
        } else {
            subtle_surface(&colours)
        };
        let hidden_border = if show_hidden {
            if colours.light {
                colours.accent.opacity(0.45)
            } else {
                colours.catch
            }
        } else {
            colours.hairline
        };
        let hidden_ink = if show_hidden {
            if colours.light {
                colours.matched
            } else {
                colours.text
            }
        } else {
            colours.meta
        };

        let sort_icon = render_phosphor_mark(
            "caret-up-down",
            12.0,
            colours.meta,
            colours.light,
            &mut self.icons,
        );
        let eye_icon = render_phosphor_mark(
            if show_hidden { "eye" } else { "eye-slash" },
            12.0,
            hidden_ink,
            colours.light,
            &mut self.icons,
        );

        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(
                div()
                    .id("fb-sort-pill")
                    .debug_selector(|| "fb-sort-pill".to_string())
                    .h(px(26.0))
                    .px(px(9.0))
                    .rounded(px(6.0))
                    .bg(sort_bg)
                    .border_1()
                    .border_color(colours.hairline)
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .cursor_pointer()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(colours.text)
                    .on_hover(cx.listener(|view, over: &bool, _, cx| {
                        guard("hover folder sort pill", || {
                            if let LauncherMode::FolderBrowse(s) = &mut view.mode {
                                s.hovered_sort = *over;
                                cx.notify();
                            }
                        })
                    }))
                    .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                        guard("cycle folder sort", || {
                            if let LauncherMode::FolderBrowse(s) = &mut view.mode {
                                s.sort = s.sort.next();
                                s.rebuild_filtered(None);
                            }
                            view.folder_browse_schedule_preview(false, cx);
                            view.folder_browse_load_actions(cx);
                            cx.notify();
                        })
                    }))
                    .children(sort_icon)
                    .child(sort.label()),
            )
            .child(
                div()
                    .id("fb-hidden-pill")
                    .debug_selector(|| "fb-hidden-pill".to_string())
                    .h(px(26.0))
                    .px(px(8.0))
                    .rounded(px(6.0))
                    .bg(hidden_bg)
                    .border_1()
                    .border_color(hidden_border)
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .cursor_pointer()
                    .text_size(px(11.5))
                    .font_weight(if show_hidden {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(hidden_ink)
                    .on_hover(cx.listener(|view, over: &bool, _, cx| {
                        guard("hover folder hidden pill", || {
                            if let LauncherMode::FolderBrowse(s) = &mut view.mode {
                                s.hovered_hidden = *over;
                                cx.notify();
                            }
                        })
                    }))
                    .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                        guard("toggle hidden files", || {
                            if let LauncherMode::FolderBrowse(s) = &mut view.mode {
                                s.show_hidden = !s.show_hidden;
                                s.rebuild_filtered(None);
                            }
                            view.folder_browse_schedule_preview(false, cx);
                            view.folder_browse_load_actions(cx);
                            cx.notify();
                        })
                    }))
                    .children(eye_icon)
                    .child("Hidden")
                    .when(show_hidden, |el| {
                        el.child(
                            div()
                                .size(px(5.0))
                                .flex_none()
                                .rounded(px(3.0))
                                .bg(if colours.light {
                                    colours.matched
                                } else {
                                    colours.accent_bright
                                }),
                        )
                    }),
            )
            .into_any_element()
    }

    pub(crate) fn draw_folder_browse_body(
        &mut self,
        viewport: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colours = self.colours;
        let mono_font = crate::ui::launcher::mono_font().family;
        let now_secs = now_unix_seconds();
        let breadcrumb_h = 32.0;
        let list_viewport = (viewport - breadcrumb_h).max(120.0);

        let sync_placeholder = if let LauncherMode::FolderBrowse(s) = &mut self.mode {
            s.flush_stale_images(window, cx);
            s.viewport = list_viewport;
            s.clamp_scroll();
            let want = folder_browse::folder_display_name(&s.path);
            if s.placeholder_name != want {
                s.placeholder_name = want.clone();
                Some(format!("Filter {want}..."))
            } else {
                None
            }
        } else {
            None
        };
        if let Some(placeholder) = sync_placeholder {
            self.field
                .update(cx, |field, cx| field.set_placeholder(&placeholder, window, cx));
        }

        let (
            breadcrumbs,
            has_parent,
            hovered_up,
            hovered_crumb,
            hovered_row,
            hovered_sample,
            hovered_error_up,
            loading,
            error,
            query,
            sort,
            show_hidden,
            total_count,
            entries_len,
            hidden_count,
            truncated,
            filtered_len,
            selected_idx,
            scroll_top,
            content_height,
            visible_rows,
            selected_entry,
            preview_content,
            preview_scroll,
            current_path,
        ) = match &self.mode {
            LauncherMode::FolderBrowse(s) => {
                let content_h = s.content_height();
                let start = (((s.scroll_top - LIST_PAD_Y) / ROW_H).floor() as isize).max(0) as usize;
                let end = (((s.scroll_top + list_viewport - LIST_PAD_Y) / ROW_H).ceil() as usize + 1)
                    .min(s.filtered.len());
                let rows: Vec<(usize, f32, FolderEntry, Vec<usize>)> = (start..end)
                    .filter_map(|idx| {
                        let item = s.filtered.get(idx)?;
                        let entry = s.entries.get(item.entry_idx)?.clone();
                        let y = LIST_PAD_Y + idx as f32 * ROW_H;
                        Some((idx, y, entry, item.matched.clone()))
                    })
                    .collect();
                (
                    s.breadcrumbs.clone(),
                    s.parent.is_some(),
                    s.hovered_up,
                    s.hovered_crumb,
                    s.hovered_row,
                    s.hovered_sample,
                    s.hovered_error_up,
                    s.loading,
                    s.error.clone(),
                    s.query.clone(),
                    s.sort,
                    s.show_hidden,
                    s.total_count,
                    s.entries.len(),
                    s.hidden_count,
                    s.truncated,
                    s.filtered.len(),
                    s.selected,
                    s.scroll_top,
                    content_h,
                    rows,
                    s.selected_entry().cloned(),
                    s.preview_content.clone(),
                    s.preview_scroll.clone(),
                    s.path.clone(),
                )
            }
            _ => return div().into_any_element(),
        };

        let up_ink = if !has_parent {
            colours.meta.opacity(0.42)
        } else if hovered_up {
            colours.text
        } else {
            colours.meta
        };
        let up_glyph = render_phosphor_mark("arrow-up", 12.0, up_ink, colours.light, &mut self.icons);
        let chev_ink = if colours.light {
            colours.tile_text
        } else {
            colours.meta.opacity(0.65)
        };

        let displayed_crumbs: Vec<(Option<usize>, Option<String>, String, String, bool)> =
            if breadcrumbs.len() <= 4 {
                breadcrumbs
                    .iter()
                    .enumerate()
                    .map(|(i, c)| {
                        (
                            Some(i),
                            None,
                            c.label.clone(),
                            c.path.clone(),
                            i + 1 == breadcrumbs.len(),
                        )
                    })
                    .collect()
            } else {
                let last = breadcrumbs.len() - 1;
                let collapse_dest = breadcrumbs[last - 2].path.clone();
                vec![
                    (
                        Some(0),
                        None,
                        breadcrumbs[0].label.clone(),
                        breadcrumbs[0].path.clone(),
                        false,
                    ),
                    (None, Some(collapse_dest), String::new(), String::new(), false),
                    (
                        Some(last - 1),
                        None,
                        breadcrumbs[last - 1].label.clone(),
                        breadcrumbs[last - 1].path.clone(),
                        false,
                    ),
                    (
                        Some(last),
                        None,
                        breadcrumbs[last].label.clone(),
                        breadcrumbs[last].path.clone(),
                        true,
                    ),
                ]
            };

        let mut crumb_els: Vec<AnyElement> = Vec::new();
        for (pos, (orig_idx, collapse_target, label, target_path, is_last)) in
            displayed_crumbs.into_iter().enumerate()
        {
            if pos > 0 {
                let sep = render_phosphor_mark(
                    "caret-right",
                    10.0,
                    chev_ink,
                    colours.light,
                    &mut self.icons,
                );
                crumb_els.push(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .children(sep)
                        .into_any_element(),
                );
            }
            if let Some(ci) = orig_idx {
                let is_hov = hovered_crumb == Some(ci) && !is_last;
                let dest = target_path.clone();
                crumb_els.push(
                    div()
                        .id(("fb-crumb", ci))
                        .debug_selector(move || format!("fb-crumb-{ci}"))
                        .h(px(22.0))
                        .px(px(6.0))
                        .rounded(px(5.0))
                        .bg(if is_hov {
                            colours.hover
                        } else {
                            gpui_kit::transparent_black()
                        })
                        .flex()
                        .items_center()
                        .max_w(px(160.0))
                        .when(!is_last, |el| el.cursor_pointer())
                        .text_size(px(11.5))
                        .font_weight(if is_last {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if is_last || is_hov {
                            colours.text
                        } else {
                            colours.meta
                        })
                        .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                            guard("hover breadcrumb", || {
                                if let LauncherMode::FolderBrowse(s) = &mut view.mode {
                                    if *over {
                                        s.hovered_crumb = Some(ci);
                                    } else if s.hovered_crumb == Some(ci) {
                                        s.hovered_crumb = None;
                                    }
                                    cx.notify();
                                }
                            })
                        }))
                        .when(!is_last, |el| {
                            el.on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                                guard("click breadcrumb", || {
                                    view.folder_browse_navigate(dest.clone(), None, window, cx);
                                })
                            }))
                        })
                        .child(div().truncate().child(label))
                        .into_any_element(),
                );
            } else {
                let ellipsis_key = usize::MAX - 1;
                let is_hov = hovered_crumb == Some(ellipsis_key);
                let dots = render_phosphor_mark(
                    "dots-three",
                    14.0,
                    if is_hov {
                        colours.text
                    } else if colours.light {
                        colours.tile_text
                    } else {
                        colours.meta
                    },
                    colours.light,
                    &mut self.icons,
                );
                let dest = collapse_target.unwrap_or_default();
                crumb_els.push(
                    div()
                        .id("fb-crumb-ellipsis")
                        .h(px(22.0))
                        .px(px(4.0))
                        .rounded(px(5.0))
                        .bg(if is_hov {
                            colours.hover
                        } else {
                            gpui_kit::transparent_black()
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(!dest.is_empty(), |el| el.cursor_pointer())
                        .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                            guard("hover breadcrumb ellipsis", || {
                                if let LauncherMode::FolderBrowse(s) = &mut view.mode {
                                    if *over {
                                        s.hovered_crumb = Some(ellipsis_key);
                                    } else if s.hovered_crumb == Some(ellipsis_key) {
                                        s.hovered_crumb = None;
                                    }
                                    cx.notify();
                                }
                            })
                        }))
                        .when(!dest.is_empty(), |el| {
                            el.on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                                guard("click breadcrumb ellipsis", || {
                                    view.folder_browse_navigate(dest.clone(), None, window, cx);
                                })
                            }))
                        })
                        .children(dots)
                        .into_any_element(),
                );
            }
        }

        let count_label = if error.is_some() {
            "Unavailable".to_string()
        } else if loading && entries_len == 0 {
            "Reading...".to_string()
        } else if !query.trim().is_empty() {
            if truncated {
                format!("{filtered_len} of first {entries_len}+")
            } else {
                format!("{filtered_len} of {total_count}")
            }
        } else if truncated {
            format!("{filtered_len}+ items")
        } else {
            let base = pluralize(filtered_len, "item", "items");
            if hidden_count > 0 && !show_hidden {
                format!("{base} · {hidden_count} hidden")
            } else {
                base
            }
        };

        let breadcrumb_bar = div()
            .id("fb-breadcrumb-bar")
            .debug_selector(|| "fb-breadcrumb-bar".to_string())
            .h(px(breadcrumb_h))
            .w_full()
            .flex_none()
            .pl(px(11.0))
            .pr(px(16.0))
            .border_b_1()
            .border_color(colours.hairline)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(3.0))
                    .overflow_hidden()
                    .child(
                        div()
                            .id("fb-up-btn")
                            .debug_selector(|| "fb-up-btn".to_string())
                            .size(px(22.0))
                            .flex_none()
                            .rounded(px(5.0))
                            .bg(if has_parent && hovered_up {
                                colours.hover
                            } else {
                                gpui_kit::transparent_black()
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(has_parent, |el| el.cursor_pointer())
                            .on_hover(cx.listener(|view, over: &bool, _, cx| {
                                guard("hover up button", || {
                                    if let LauncherMode::FolderBrowse(s) = &mut view.mode {
                                        s.hovered_up = *over;
                                        cx.notify();
                                    }
                                })
                            }))
                            .when(has_parent, |el| {
                                el.on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                                    guard("click up button", || {
                                        view.folder_browse_go_up(window, cx);
                                    })
                                }))
                            })
                            .children(up_glyph),
                    )
                    .children(crumb_els),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(11.0))
                    .text_color(colours.meta)
                    .child(count_label),
            );

        if let Some(err_msg) = error {
            let warn_icon = render_phosphor_mark(
                "warning",
                24.0,
                colours.danger_text,
                colours.light,
                &mut self.icons,
            );
            let cta_bg = if hovered_error_up {
                colours.card.quiet_hover
            } else if colours.light {
                colours.card.face
            } else {
                colours.card.quiet
            };
            let cta_border = colours.card.ring;

            return div()
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .flex_col()
                .child(breadcrumb_bar)
                .child(
                    div()
                        .debug_selector(|| "fb-error-state".to_string())
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .px(px(28.0))
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .size(px(46.0))
                                .rounded(px(12.0))
                                .bg(subtle_surface(&colours))
                                .border_1()
                                .border_color(colours.hairline)
                                .flex()
                                .items_center()
                                .justify_center()
                                .children(warn_icon),
                        )
                        .child(
                            div()
                                .text_size(px(14.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(colours.text)
                                .text_center()
                                .child("Could not open folder"),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(colours.meta)
                                .text_center()
                                .child(err_msg),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(colours.meta)
                                .text_center()
                                .child(folder_browse::truncate_path_segments(&current_path, 58)),
                        )
                        .when(has_parent, |this| {
                            this.child(
                                div()
                                    .id("fb-error-go-up")
                                    .mt(px(6.0))
                                    .h(px(28.0))
                                    .px(px(14.0))
                                    .rounded(px(7.0))
                                    .bg(cta_bg)
                                    .border_1()
                                    .border_color(cta_border)
                                    .flex()
                                    .items_center()
                                    .cursor_pointer()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(colours.text)
                                    .on_hover(cx.listener(|view, over: &bool, _, cx| {
                                        guard("hover error go up", || {
                                            if let LauncherMode::FolderBrowse(s) = &mut view.mode {
                                                s.hovered_error_up = *over;
                                                cx.notify();
                                            }
                                        })
                                    }))
                                    .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                                        guard("click error go up", || {
                                            view.folder_browse_go_up(window, cx);
                                        })
                                    }))
                                    .child("Go to Parent Folder"),
                            )
                        }),
                )
                .into_any_element();
        }

        let icon_px = (18.0 * self.scale).round().max(16.0) as u32;
        let mut to_ask_icons: Vec<String> = Vec::new();
        let (f_bg, f_ink) = folder_tint(&colours);

        let mut row_els: Vec<AnyElement> = Vec::with_capacity(visible_rows.len());
        for (idx, y, entry, matched) in visible_rows {
            let draw_y = y - scroll_top;
            let is_selected = idx == selected_idx;
            let is_hovered = hovered_row == Some(idx);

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

            let icon_el: AnyElement = if entry.is_dir {
                let glyph = render_phosphor_mark(
                    if is_selected { "folder-open" } else { "folder" },
                    13.0,
                    f_ink,
                    colours.light,
                    &mut self.icons,
                );
                div()
                    .size(px(20.0))
                    .flex_none()
                    .rounded(px(5.0))
                    .bg(f_bg)
                    .flex()
                    .items_center()
                    .justify_center()
                    .children(glyph)
                    .into_any_element()
            } else {
                let held = self.icons.at(&entry.path, icon_px, &cx.svg_renderer());
                let picture = match held {
                    Held::Answered(pic) => pic,
                    Held::Unknown => {
                        if let Some(png) = self.brain.held_icon(&entry.path) {
                            for dropped in self.icons.answered(entry.path.clone(), Ok(Some(png))) {
                                cx.drop_image(dropped, Some(window));
                            }
                            if let Held::Answered(pic) =
                                self.icons.at(&entry.path, icon_px, &cx.svg_renderer())
                            {
                                pic
                            } else {
                                None
                            }
                        } else {
                            if self.up {
                                to_ask_icons.push(entry.path.clone());
                            }
                            None
                        }
                    }
                    Held::Asking | Held::Failed => None,
                };
                if let Some(pic) = picture {
                    img(pic)
                        .size(px(18.0))
                        .flex_none()
                        .object_fit(ObjectFit::Contain)
                        .into_any_element()
                } else {
                    let glyph = render_phosphor_mark(
                        semantic_file_mark(entry.extension.as_deref()),
                        13.0,
                        colours.meta,
                        colours.light,
                        &mut self.icons,
                    );
                    div()
                        .size(px(20.0))
                        .flex_none()
                        .rounded(px(5.0))
                        .bg(subtle_surface(&colours))
                        .flex()
                        .items_center()
                        .justify_center()
                        .children(glyph)
                        .into_any_element()
                }
            };

            let hidden_mark = entry.hidden.then(|| {
                render_phosphor_mark(
                    "eye-slash",
                    10.5,
                    colours.meta,
                    colours.light,
                    &mut self.icons,
                )
            });

            let trailing: AnyElement = if entry.is_dir {
                let chev = render_phosphor_mark(
                    "caret-right",
                    11.0,
                    if is_selected {
                        colours.text.opacity(0.75)
                    } else {
                        chev_ink
                    },
                    colours.light,
                    &mut self.icons,
                );
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .when_some(hidden_mark.flatten(), |el, m| el.child(m))
                    .children(chev)
                    .into_any_element()
            } else {
                let meta_str = match sort {
                    FolderSort::Modified => entry
                        .modified_secs
                        .map(|t| folder_browse::format_relative_time(now_secs, t))
                        .unwrap_or_default(),
                    FolderSort::Kind => entry.kind_label.clone(),
                    FolderSort::Name | FolderSort::Size => folder_browse::format_size(entry.size),
                };
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .when_some(hidden_mark.flatten(), |el, m| el.child(m))
                    .child(
                        div()
                            .max_w(px(88.0))
                            .truncate()
                            .text_size(px(10.5))
                            .text_color(if is_selected {
                                colours.text.opacity(0.76)
                            } else {
                                colours.meta
                            })
                            .child(meta_str),
                    )
                    .into_any_element()
            };

            row_els.push(
                div()
                    .id(("fb-row", idx))
                    .debug_selector(move || format!("fb-row-{idx}"))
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
                        guard("hover folder browse row", || {
                            if let LauncherMode::FolderBrowse(s) = &mut view.mode {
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
                        cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                            guard("click folder browse row", || {
                                if event.click_count >= 2 {
                                    view.folder_browse_select(idx, false, cx);
                                    view.folder_browse_open_selected(window, cx);
                                } else {
                                    view.folder_browse_select(idx, false, cx);
                                }
                            })
                        }),
                    )
                    .child(icon_el)
                    .child(render_highlighted_name(
                        &entry.name,
                        &matched,
                        &colours,
                        is_selected,
                        entry.hidden,
                    ))
                    .child(trailing)
                    .into_any_element(),
            );
        }

        for path in to_ask_icons {
            self.ask_icon(path, cx);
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

        let left_empty_state: Option<AnyElement> = if filtered_len == 0 && loading {
            Some(
                div()
                    .debug_selector(|| "fb-loading-state".to_string())
                    .size_full()
                    .px(px(18.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(12.0))
                    .text_color(colours.meta)
                    .child("Reading folder...")
                    .into_any_element(),
            )
        } else if filtered_len == 0 && !loading {
            let empty_icon = render_phosphor_mark(
                "folder-open",
                22.0,
                colours.meta,
                colours.light,
                &mut self.icons,
            );
            let (headline, hint) = if !query.trim().is_empty() {
                let extra = if hidden_count > 0 && !show_hidden {
                    format!("{hidden_count} hidden items · Ctrl+H to show")
                } else {
                    "Press Escape to clear filter.".to_string()
                };
                (format!("No matches for \"{}\"", query.trim()), extra)
            } else if hidden_count > 0 && !show_hidden {
                (
                    "Only hidden items here".to_string(),
                    format!("{hidden_count} hidden · Press Ctrl+H to show"),
                )
            } else {
                (
                    "This folder is empty".to_string(),
                    if has_parent {
                        "Press Backspace to go up.".to_string()
                    } else {
                        "No files or folders found.".to_string()
                    },
                )
            };
            Some(
                div()
                    .debug_selector(|| "fb-empty-state".to_string())
                    .size_full()
                    .px(px(18.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(6.0))
                    .children(empty_icon)
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(colours.text)
                            .text_center()
                            .child(headline),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(colours.meta)
                            .text_center()
                            .child(hint),
                    )
                    .into_any_element(),
            )
        } else {
            None
        };

        let left_pane = div()
            .id("fb-list")
            .debug_selector(|| "fb-list".to_string())
            .w(px(LIST_WIDTH))
            .h_full()
            .flex_none()
            .relative()
            .overflow_hidden()
            .border_r_1()
            .border_color(colours.hairline)
            .on_scroll(cx.listener(|view, event: &ScrollEvent, _, cx| {
                guard("scroll folder browse list", || {
                    let dy = match event.delta {
                        gpui_kit::ScrollDelta::Lines(delta) => delta.y * ROW_H,
                        gpui_kit::ScrollDelta::Pixels(delta) => f32::from(delta.y),
                    };
                    if let LauncherMode::FolderBrowse(s) = &mut view.mode {
                        s.wheel(dy);
                        cx.notify();
                    }
                })
            }))
            .when_some(left_empty_state, |this, el| this.child(el))
            .when(filtered_len > 0, |this| {
                this.children(row_els).children(scrollbar)
            });

        let heading_ink = colours.spectral.map(|s| s.heading).unwrap_or(colours.meta);
        let path_value_ink = if colours.light {
            colours.tile_text
        } else {
            colours.meta
        };

        let right_pane: AnyElement = if let Some(entry) = selected_entry {
            let mut image_dims: Option<(u32, u32)> = None;
            let mut folder_summary_meta: Option<String> = None;

            let preview_body: AnyElement = match &preview_content {
                FolderPreviewContent::Text { lines, truncated } => {
                    let well_bg = code_well_bg(&colours);
                    let overflows = lines.len() * 17 > 218 || *truncated;
                    let line_rows: Vec<AnyElement> = lines
                        .iter()
                        .enumerate()
                        .map(|(i, line)| {
                            div()
                                .w_full()
                                .flex()
                                .items_start()
                                .gap(px(10.0))
                                .child(
                                    div()
                                        .w(px(26.0))
                                        .flex_none()
                                        .text_right()
                                        .font_family(mono_font.clone())
                                        .text_size(px(10.5))
                                        .line_height(px(17.0))
                                        .text_color(heading_ink)
                                        .child(format!("{}", i + 1)),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .font_family(mono_font.clone())
                                        .text_size(px(11.5))
                                        .line_height(px(17.0))
                                        .text_color(colours.text)
                                        .child(if line.is_empty() {
                                            " ".to_string()
                                        } else {
                                            line.clone()
                                        }),
                                )
                                .into_any_element()
                        })
                        .collect();

                    let bottom_fade = overflows.then(|| {
                        div()
                            .absolute()
                            .left(px(1.0))
                            .right(px(1.0))
                            .bottom(px(1.0))
                            .h(px(18.0))
                            .rounded_b(px(7.0))
                            .bg(linear_gradient(
                                180.0,
                                linear_color_stop(well_bg.opacity(0.0), 0.0),
                                linear_color_stop(well_bg, 1.0),
                            ))
                    });

                    div()
                        .size_full()
                        .p(px(12.0))
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .relative()
                                .flex_1()
                                .min_h_0()
                                .w_full()
                                .rounded(px(8.0))
                                .bg(well_bg)
                                .border_1()
                                .border_color(colours.hairline)
                                .overflow_hidden()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .id("fb-text-preview")
                                        .debug_selector(|| "fb-text-preview".to_string())
                                        .flex_1()
                                        .min_h_0()
                                        .w_full()
                                        .overflow_y_scroll()
                                        .track_scroll(&preview_scroll)
                                        .p(px(10.0))
                                        .when(overflows, |el| el.pb(px(18.0)))
                                        .flex()
                                        .flex_col()
                                        .children(line_rows)
                                        .when(*truncated, |this| {
                                            this.child(
                                                div()
                                                    .mt(px(8.0))
                                                    .pl(px(36.0))
                                                    .text_size(px(10.5))
                                                    .text_color(colours.meta)
                                                    .child("Showing first preview lines"),
                                            )
                                        }),
                                )
                                .children(bottom_fade),
                        )
                        .into_any_element()
                }
                FolderPreviewContent::Image { image, dims } => {
                    image_dims = *dims;
                    div()
                        .debug_selector(|| "fb-image-preview".to_string())
                        .size_full()
                        .p(px(14.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .rounded(px(9.0))
                                .overflow_hidden()
                                .border_1()
                                .border_color(colours.hairline)
                                .bg(code_well_bg(&colours))
                                .p(px(4.0))
                                .child(
                                    img(image.clone())
                                        .rounded(px(5.0))
                                        .max_w(px(348.0))
                                        .max_h(px(214.0))
                                        .object_fit(ObjectFit::Contain),
                                ),
                        )
                        .into_any_element()
                }
                FolderPreviewContent::Folder(summary) => {
                    let count_str = if summary.truncated {
                        format!("{}+ items", summary.item_count)
                    } else if summary.item_count == 0 {
                        "Empty".to_string()
                    } else {
                        format!(
                            "{} ({}, {})",
                            pluralize(summary.item_count, "item", "items"),
                            pluralize(summary.folder_count, "folder", "folders"),
                            pluralize(summary.file_count, "file", "files"),
                        )
                    };
                    folder_summary_meta = Some(count_str);

                    let header_badge = if summary.truncated {
                        format!("{}+ items", summary.item_count)
                    } else {
                        pluralize(summary.item_count, "item", "items")
                    };

                    let mut combined: Vec<(String, bool, bool)> = summary
                        .sample_names
                        .iter()
                        .map(|(n, d)| (n.clone(), *d, false))
                        .collect();
                    if show_hidden {
                        combined.extend(
                            summary
                                .hidden_sample_names
                                .iter()
                                .map(|(n, d)| (n.clone(), *d, true)),
                        );
                        combined.sort_by(|(an, ad, _), (bn, bd, _)| {
                            bd.cmp(ad)
                                .then_with(|| an.to_ascii_lowercase().cmp(&bn.to_ascii_lowercase()))
                                .then_with(|| an.cmp(bn))
                        });
                        combined.truncate(folder_browse::MAX_SUMMARY_SAMPLES);
                    }

                    let pool_total = if show_hidden {
                        summary.item_count
                    } else {
                        summary.item_count.saturating_sub(summary.hidden_count)
                    };
                    let remaining = pool_total.saturating_sub(combined.len());

                    let folder_path = summary.path.clone();
                    let sample_els: Vec<AnyElement> = combined
                        .iter()
                        .enumerate()
                        .map(|(si, (name, is_dir, is_hidden))| {
                            let parent_folder = folder_path.clone();
                            let child_path = Path::new(&parent_folder)
                                .join(name)
                                .to_string_lossy()
                                .into_owned();
                            let child_is_dir = *is_dir;
                            let is_hov = hovered_sample == Some(si);
                            let icon = render_phosphor_mark(
                                if child_is_dir {
                                    "folder"
                                } else {
                                    semantic_file_mark(
                                        Path::new(name)
                                            .extension()
                                            .and_then(|e| e.to_str())
                                            .map(|e| e.to_ascii_lowercase())
                                            .as_deref(),
                                    )
                                },
                                12.0,
                                if child_is_dir { f_ink } else { colours.meta },
                                colours.light,
                                &mut self.icons,
                            );
                            div()
                                .id(("fb-sample", si))
                                .h(px(24.0))
                                .w_full()
                                .px(px(7.0))
                                .rounded(px(5.0))
                                .bg(if is_hov {
                                    colours.hover
                                } else {
                                    gpui_kit::transparent_black()
                                })
                                .flex()
                                .items_center()
                                .gap(px(7.0))
                                .cursor_pointer()
                                .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                                    guard("hover folder sample", || {
                                        if let LauncherMode::FolderBrowse(s) = &mut view.mode {
                                            if *over {
                                                s.hovered_sample = Some(si);
                                            } else if s.hovered_sample == Some(si) {
                                                s.hovered_sample = None;
                                            }
                                            cx.notify();
                                        }
                                    })
                                }))
                                .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                                    guard("click folder sample", || {
                                        if child_is_dir {
                                            view.folder_browse_navigate(
                                                child_path.clone(),
                                                None,
                                                window,
                                                cx,
                                            );
                                        } else {
                                            view.folder_browse_navigate(
                                                parent_folder.clone(),
                                                Some(child_path.clone()),
                                                window,
                                                cx,
                                            );
                                        }
                                    })
                                }))
                                .children(icon)
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(px(12.0))
                                        .text_color(if *is_hidden {
                                            colours.meta
                                        } else {
                                            colours.text
                                        })
                                        .truncate()
                                        .child(name.clone()),
                                )
                                .into_any_element()
                        })
                        .collect();

                    let empty_note = if summary.item_count == 0 {
                        "Empty folder".to_string()
                    } else if summary.hidden_count > 0 && !show_hidden {
                        format!(
                            "Only hidden items ({} hidden)",
                            summary.hidden_count
                        )
                    } else {
                        "Empty folder".to_string()
                    };

                    div()
                        .debug_selector(|| "fb-folder-preview".to_string())
                        .size_full()
                        .p(px(12.0))
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .flex_1()
                                .min_h_0()
                                .w_full()
                                .rounded(px(8.0))
                                .bg(code_well_bg(&colours))
                                .border_1()
                                .border_color(colours.hairline)
                                .p(px(10.0))
                                .flex()
                                .flex_col()
                                .gap(px(4.0))
                                .child(
                                    div()
                                        .px(px(7.0))
                                        .pb(px(3.0))
                                        .w_full()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .text_size(px(11.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(heading_ink)
                                                .child("Contents"),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(11.0))
                                                .text_color(colours.meta)
                                                .child(header_badge),
                                        ),
                                )
                                .when(sample_els.is_empty(), |this| {
                                    this.child(
                                        div()
                                            .flex_1()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_size(px(12.0))
                                            .text_color(colours.meta)
                                            .child(empty_note),
                                    )
                                })
                                .when(!sample_els.is_empty(), |this| {
                                    let hidden_note = (!show_hidden && summary.hidden_count > 0)
                                        .then(|| format!("{} hidden", summary.hidden_count));
                                    this.children(sample_els)
                                        .when(remaining > 0 || hidden_note.is_some(), |inner| {
                                            let note = match (remaining > 0, hidden_note) {
                                                (true, Some(h)) => {
                                                    if summary.truncated {
                                                        format!("+ {remaining}+ more · {h}")
                                                    } else {
                                                        format!("+ {remaining} more · {h}")
                                                    }
                                                }
                                                (true, None) => {
                                                    if summary.truncated {
                                                        format!("+ {remaining}+ more items")
                                                    } else {
                                                        format!("+ {remaining} more")
                                                    }
                                                }
                                                (false, Some(h)) => h,
                                                (false, None) => String::new(),
                                            };
                                            inner.child(
                                                div()
                                                    .px(px(7.0))
                                                    .pt(px(3.0))
                                                    .text_size(px(11.0))
                                                    .text_color(colours.meta)
                                                    .child(note),
                                            )
                                        })
                                }),
                        )
                        .into_any_element()
                }
                FolderPreviewContent::Unavailable(reason) => {
                    let glyph = render_phosphor_mark(
                        if entry.is_dir {
                            "folder"
                        } else {
                            semantic_file_mark(entry.extension.as_deref())
                        },
                        24.0,
                        if entry.is_dir { f_ink } else { colours.meta },
                        colours.light,
                        &mut self.icons,
                    );
                    div()
                        .debug_selector(|| "fb-unavailable-preview".to_string())
                        .size_full()
                        .p(px(18.0))
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .size(px(48.0))
                                .rounded(px(12.0))
                                .bg(subtle_surface(&colours))
                                .border_1()
                                .border_color(colours.hairline)
                                .flex()
                                .items_center()
                                .justify_center()
                                .children(glyph),
                        )
                        .child(
                            div()
                                .max_w(px(300.0))
                                .text_size(px(13.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(colours.text)
                                .text_center()
                                .truncate()
                                .child(entry.name.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(colours.meta)
                                .text_center()
                                .child(*reason),
                        )
                        .into_any_element()
                }
                FolderPreviewContent::Loading => div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(11.5))
                    .text_color(colours.meta)
                    .child("Loading preview...")
                    .into_any_element(),
                FolderPreviewContent::Empty => div().size_full().into_any_element(),
            };

            let meta_row = |label: &'static str, value: String, value_ink: Hsla| {
                div()
                    .h(px(20.0))
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(11.0))
                            .text_color(colours.meta)
                            .child(label),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .text_size(px(11.5))
                            .text_color(value_ink)
                            .truncate()
                            .child(value),
                    )
            };

            let size_or_items = if entry.is_dir {
                (
                    "Items",
                    folder_summary_meta.unwrap_or_else(|| "Folder".to_string()),
                )
            } else if let Some((w, h)) = image_dims {
                (
                    "Size",
                    format!("{} · {w} × {h}", folder_browse::format_size(entry.size)),
                )
            } else {
                ("Size", folder_browse::format_size(entry.size))
            };

            let modified_label = entry
                .modified_secs
                .map(|t| folder_browse::format_relative_time(now_secs, t))
                .unwrap_or_else(|| "Unknown".to_string());

            div()
                .id("fb-preview")
                .debug_selector(|| "fb-preview".to_string())
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .flex_col()
                .child(div().flex_1().min_h_0().w_full().child(preview_body))
                .child(
                    div()
                        .flex_none()
                        .w_full()
                        .border_t_1()
                        .border_color(colours.hairline)
                        .px(px(14.0))
                        .py(px(9.0))
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .pb(px(2.0))
                                .text_size(px(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(heading_ink)
                                .child("Information"),
                        )
                        .child(meta_row("Kind", entry.kind_label.clone(), colours.text))
                        .child(meta_row(size_or_items.0, size_or_items.1, colours.text))
                        .child(meta_row("Modified", modified_label, colours.text))
                        .child(meta_row(
                            "Path",
                            folder_browse::truncate_path_segments(&entry.path, 42),
                            path_value_ink,
                        )),
                )
                .into_any_element()
        } else {
            div()
                .id("fb-preview")
                .debug_selector(|| "fb-preview".to_string())
                .flex_1()
                .min_w_0()
                .h_full()
                .p(px(18.0))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(4.0))
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(colours.meta)
                        .child(folder_browse::folder_display_name(&current_path)),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(colours.meta)
                        .child(folder_browse::truncate_path_segments(&current_path, 48)),
                )
                .into_any_element()
        };

        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .child(breadcrumb_bar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .flex_row()
                    .child(left_pane)
                    .child(right_pane),
            )
            .into_any_element()
    }

    pub(crate) fn draw_folder_browse_chin(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let colours = self.colours;
        let (status_notice, selected_is_dir, has_selection, has_parent, folder_name) =
            match &self.mode {
                LauncherMode::FolderBrowse(s) => (
                    s.status_notice.clone(),
                    s.selected_entry().is_some_and(|e| e.is_dir),
                    s.selected_entry().is_some(),
                    s.parent.is_some(),
                    folder_browse::folder_display_name(&s.path),
                ),
                _ => return div().into_any_element(),
            };

        let left_el: AnyElement = if let Some((msg, is_err)) = status_notice {
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(12.0))
                .text_color(if is_err {
                    colours.danger_text
                } else {
                    colours.meta
                })
                .truncate()
                .child(msg)
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(12.0))
                .text_color(colours.footer)
                .truncate()
                .child(folder_name)
                .into_any_element()
        };

        let primary_label = if selected_is_dir {
            "Open Folder"
        } else {
            "Open"
        };
        let actions_chord = footer::keycaps(&footer::actions_chord(&self.keys.navigation));

        div()
            .id("fb-chin")
            .debug_selector(|| "fb-chin".to_string())
            .h(px(CHIN_HEIGHT))
            .w_full()
            .flex_none()
            .pl(px(16.0))
            .pr(px(8.0))
            .bg(colours.chin)
            .border_t_1()
            .border_color(colours.hairline)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.0))
            .child(left_el)
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .when(has_selection, |this| {
                        this.child(
                            div()
                                .id("fb-chin-open")
                                .h(px(24.0))
                                .px(px(CONTROL_INSET))
                                .rounded(px(CONTROL_RADIUS))
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .cursor_pointer()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(colours.text)
                                .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                                    guard("chin open folder entry", || {
                                        view.folder_browse_open_selected(window, cx);
                                    })
                                }))
                                .child(primary_label)
                                .children(chord_caps(&[footer::legend("Enter")], colours, false)),
                        )
                    })
                    .when(has_parent, |this| {
                        this.child(
                            div()
                                .id("fb-chin-up")
                                .h(px(24.0))
                                .px(px(CONTROL_INSET))
                                .rounded(px(CONTROL_RADIUS))
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .cursor_pointer()
                                .text_size(px(12.0))
                                .text_color(colours.footer)
                                .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                                    guard("chin go up", || {
                                        view.folder_browse_go_up(window, cx);
                                    })
                                }))
                                .child("Up")
                                .children(chord_caps(
                                    &[footer::legend("Backspace")],
                                    colours,
                                    false,
                                )),
                        )
                    })
                    .when(has_selection, |this| {
                        this.child(div().w(px(1.0)).h(px(14.0)).bg(colours.hairline_strong))
                            .child(
                                div()
                                    .id("fb-chin-actions")
                                    .h(px(24.0))
                                    .px(px(CONTROL_INSET))
                                    .rounded(px(CONTROL_RADIUS))
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .cursor_pointer()
                                    .text_size(px(12.0))
                                    .text_color(colours.footer)
                                    .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                                        guard("chin toggle folder actions", || {
                                            view.folder_browse_toggle_actions(window, cx);
                                        })
                                    }))
                                    .child("Actions")
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(3.0))
                                            .children(chord_caps(&actions_chord, colours, false)),
                                    ),
                            )
                    }),
            )
            .into_any_element()
    }

    pub(crate) fn render_folder_browse_popover(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let colours = self.colours;
        let (title, actions, shown, selected, filter, scroll, loading) = match &self.mode {
            LauncherMode::FolderBrowse(s) if s.actions_open => (
                s.selected_entry()
                    .map(|e| e.name.clone())
                    .unwrap_or_default(),
                s.actions.clone(),
                s.shown_actions(),
                s.actions_selected,
                s.actions_filter.clone(),
                s.actions_scroll.clone(),
                s.actions_loading,
            ),
            _ => return None,
        };

        let show_filter = panel::has_filter(actions.len(), &filter);
        let search_glyph = render_phosphor_mark(
            "magnifying-glass",
            12.0,
            colours.meta,
            colours.light,
            &mut self.icons,
        );

        let mut rows: Vec<AnyElement> = Vec::with_capacity(shown.len() + 1);
        let mut saw_danger_sep = false;
        for (pos, &entry_idx) in shown.iter().enumerate() {
            let entry = &actions[entry_idx];
            if pos > 0 && !saw_danger_sep && entry.danger {
                saw_danger_sep = true;
                rows.push(
                    div()
                        .flex_none()
                        .h(px(1.0))
                        .mx(px(8.0))
                        .my(px(4.0))
                        .bg(colours.hairline)
                        .into_any_element(),
                );
            }
            let is_sel = pos == selected;
            let fill = if is_sel {
                colours.selected
            } else {
                gpui_kit::transparent_black()
            };
            let ink = if entry.danger {
                colours.danger_text
            } else {
                colours.text
            };
            let icon_el = render_phosphor_mark(
                entry.icon,
                14.0,
                if entry.danger {
                    colours.danger_text
                } else if is_sel {
                    colours.text
                } else {
                    colours.meta
                },
                colours.light,
                &mut self.icons,
            );
            let caps = entry
                .shortcut
                .as_ref()
                .map(panel::keycaps)
                .unwrap_or_default();

            rows.push(
                div()
                    .id(("fb-act", pos))
                    .debug_selector(move || format!("fb-act-{pos}"))
                    .h(px(MENU_ITEM))
                    .w_full()
                    .px(px(8.0))
                    .rounded(px(6.0))
                    .bg(fill)
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .cursor_pointer()
                    .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                        guard("hover folder action", || {
                            if *over {
                                if let LauncherMode::FolderBrowse(s) = &mut view.mode {
                                    if s.actions_selected != pos {
                                        s.actions_selected = pos;
                                        cx.notify();
                                    }
                                }
                            }
                        })
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, _: &MouseDownEvent, window, cx| {
                            guard("run folder action click", || {
                                cx.stop_propagation();
                                view.folder_browse_run_action(entry_idx, window, cx);
                            })
                        }),
                    )
                    .child(
                        div()
                            .size(px(MENU_GLYPH_BOX))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .children(icon_el),
                    )
                    .child(render_action_title(
                        &entry.title,
                        &filter,
                        entry.primary,
                        entry.danger,
                        ink,
                        &colours,
                    ))
                    .when(!caps.is_empty(), |this| {
                        this.child(
                            div()
                                .flex_none()
                                .flex()
                                .items_center()
                                .gap(px(3.0))
                                .children(chord_caps(&caps, colours, true)),
                        )
                    })
                    .into_any_element(),
            );
        }

        let (pop_bg, pop_border, scrim_bg): (Hsla, Hsla, Hsla) = if colours.light {
            (
                colours.menu_fill,
                colours.menu_edge,
                hsla(0.0, 0.0, 0.0, 0.12),
            )
        } else {
            (
                colours.menu_fill,
                colours.menu_edge,
                colours.card.scrim,
            )
        };

        let pop_shadow: Vec<BoxShadow> = if colours.light {
            popover_shadow(&colours)
        } else {
            vec![
                BoxShadow {
                    color: hsla(0.0, 0.0, 0.0, 0.56),
                    offset: point(px(0.0), px(12.0)),
                    blur_radius: px(28.0),
                    spread_radius: px(-4.0),
                    inset: false,
                },
                BoxShadow {
                    color: hsla(0.0, 0.0, 0.0, 0.36),
                    offset: point(px(0.0), px(3.0)),
                    blur_radius: px(8.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
            ]
        };

        let top_catch = (!colours.light).then(|| {
            div()
                .absolute()
                .top_0()
                .left(px(10.0))
                .right(px(10.0))
                .h(px(1.0))
                .bg(colours.card.lit)
        });

        let popover_shell = if colours.light {
            glaze::face(
                colours.glaze.menu,
                10.0,
                div()
                    .absolute()
                    .right(px(16.0))
                    .bottom(px(CHIN_HEIGHT + 8.0))
                    .w(px(ACTION_PANEL_WIDTH))
                    .max_h(px(320.0))
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(pop_border)
                    .shadow(pop_shadow)
                    .flex()
                    .flex_col()
                    .overflow_hidden(),
            )
        } else {
            div()
                .absolute()
                .right(px(16.0))
                .bottom(px(CHIN_HEIGHT + 8.0))
                .w(px(ACTION_PANEL_WIDTH))
                .max_h(px(320.0))
                .rounded(px(10.0))
                .bg(pop_bg)
                .border_1()
                .border_color(pop_border)
                .shadow(pop_shadow)
                .flex()
                .flex_col()
                .overflow_hidden()
        };

        let popover = popover_shell
            .id("fb-actions-popover")
            .debug_selector(|| "fb-actions-popover".to_string())
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _: &MouseDownEvent, _, cx| {
                    guard("stop left inside folder actions popover", || {
                        cx.stop_propagation();
                    })
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|_, _: &MouseDownEvent, _, cx| {
                    guard("stop right inside folder actions popover", || {
                        cx.stop_propagation();
                    })
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|_, _: &MouseDownEvent, _, cx| {
                    guard("stop middle inside folder actions popover", || {
                        cx.stop_propagation();
                    })
                }),
            )
            .children(top_catch)
            .child(
                div()
                    .h(px(30.0))
                    .px(px(12.0))
                    .flex_none()
                    .border_b_1()
                    .border_color(colours.hairline)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(colours.meta)
                            .truncate()
                            .child(title),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(10.5))
                            .text_color(colours.meta)
                            .child(pluralize(shown.len(), "action", "actions")),
                    ),
            )
            .child(
                div()
                    .id("fb-actions-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .p(px(MENU_PADDING))
                    .flex()
                    .flex_col()
                    .when(loading && rows.is_empty(), |this| {
                        this.child(
                            div()
                                .py(px(14.0))
                                .text_center()
                                .text_size(px(12.0))
                                .text_color(colours.meta)
                                .child("Loading actions..."),
                        )
                    })
                    .when(!loading && rows.is_empty(), |this| {
                        let msg = if filter.is_empty() {
                            "No actions available".to_string()
                        } else {
                            format!("No actions for \"{}\"", filter.trim())
                        };
                        this.child(
                            div()
                                .py(px(14.0))
                                .text_center()
                                .text_size(px(12.0))
                                .text_color(colours.meta)
                                .child(msg),
                        )
                    })
                    .children(rows),
            )
            .when(show_filter, |this| {
                this.child(
                    div()
                        .h(px(32.0))
                        .px(px(MENU_PADDING + CONTROL_INSET))
                        .flex_none()
                        .border_t_1()
                        .border_color(colours.hairline)
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .size(px(MENU_GLYPH_BOX))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .children(search_glyph),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(12.0))
                                .text_color(if filter.is_empty() {
                                    colours.meta
                                } else {
                                    colours.text
                                })
                                .truncate()
                                .child(if filter.is_empty() {
                                    SharedString::from(panel::FILTER_PROMPT)
                                } else {
                                    SharedString::from(filter.clone())
                                }),
                        ),
                )
            });

        Some(
            div()
                .id("fb-actions-scrim")
                .debug_selector(|| "fb-actions-scrim".to_string())
                .occlude()
                .absolute()
                .inset_0()
                .bg(scrim_bg)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _: &MouseDownEvent, window, cx| {
                        guard("dismiss folder actions scrim left", || {
                            cx.stop_propagation();
                            if let LauncherMode::FolderBrowse(s) = &mut view.mode {
                                s.actions_open = false;
                                s.actions_filter.clear();
                                s.actions_hovered = None;
                            }
                            view.field.update(cx, |f, cx| f.focus(window, cx));
                            cx.notify();
                        })
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|view, _: &MouseDownEvent, window, cx| {
                        guard("dismiss folder actions scrim right", || {
                            cx.stop_propagation();
                            if let LauncherMode::FolderBrowse(s) = &mut view.mode {
                                s.actions_open = false;
                                s.actions_filter.clear();
                                s.actions_hovered = None;
                            }
                            view.field.update(cx, |f, cx| f.focus(window, cx));
                            cx.notify();
                        })
                    }),
                )
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(|view, _: &MouseDownEvent, window, cx| {
                        guard("dismiss folder actions scrim middle", || {
                            cx.stop_propagation();
                            if let LauncherMode::FolderBrowse(s) = &mut view.mode {
                                s.actions_open = false;
                                s.actions_filter.clear();
                                s.actions_hovered = None;
                            }
                            view.field.update(cx, |f, cx| f.focus(window, cx));
                            cx.notify();
                        })
                    }),
                )
                .child(popover)
                .into_any_element(),
        )
    }
}
