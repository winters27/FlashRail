//! Embedded native GPUI **Extension Store** (`flashrail:store` and
//! `flashrail:store-updates`).
//!
//! Covers all 4 Store screens inside `LauncherView`:
//! 1. **Browse List**: scope switcher (`All` / `Installed` / `Updates`), category
//!    pill bar, Node/esbuild readiness banner, extension cards with live
//!    `StoreInstall` progress bars, download counts, `Update` / `Installed` badges,
//!    `Ctrl+T` scope cycling, `Ctrl+R` force refresh, `Ctrl+Shift+X` remove, and
//!    `Ctrl+K` Action Panel (`Copy Source Link`, `Remove`).
//! 2. **Extension Detail (`opened`)**: header, description, clickable screenshot
//!    gallery (`store_gallery`), commands list (marking non-runnable modes),
//!    categories, revision status, and `Install` / `Update` / `Remove` CTAs.
//! 3. **Capability Review (`deciding`)**: honest capability report from
//!    `store_prepare` ("What this code appears to be able to do", unmediated
//!    tags, secrets, npm packages, refused commands, `mac_only` / `api_warning`
//!    / `not_enforced`), `Install` (`Enter`) + `Cancel` (`Escape` -> `store_discard`),
//!    and pinned build progress bar.
//! 4. **Screenshot Lightbox (`enlarged`)**: click or `Escape` closes.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use flashrail_core::extension_install::Progress;
use flashrail_core::launcher::footer;
use flashrail_core::launcher::keys::KeyInput;
use flashrail_core::launcher::rows::Row as LauncherRow;
use flashrail_core::navigation::Move;
use flashrail_core::store::install::Preparation;
use flashrail_core::store::{Browse, Query, Row as StoreRow};
use gpui_kit::{
    div, hsla, img, linear_color_stop, linear_gradient, point, prelude::*, px, AnyElement,
    ClickEvent, Context, FontWeight, Hsla, Image, ImageFormat, MouseButton, MouseDownEvent,
    ObjectFit, ScrollEvent, ScrollHandle, SharedString, Task, Window,
};

use crate::ui::extension::icon::{render_phosphor_mark, validate_raster_bytes_with_dims};
use crate::ui::guard::{guard, polled};
use crate::ui::foot;
use crate::ui::launcher::{chord_caps, CapSeat, LauncherMode, LauncherView, RowColours};

const ROW_HEIGHT: f32 = 58.0;
const ROW_GAP: f32 = 3.0;
const ROW_STRIDE: f32 = ROW_HEIGHT + ROW_GAP;
const LIST_PAD_Y: f32 = 8.0;
const LIST_PAD_X: f32 = 8.0;
const REVIEW_SETTLE: Duration = Duration::from_millis(700);
const STORE_ICON_CACHE_CAP: usize = 256;
const STORE_SHOT_CACHE_CAP: usize = 12;
const STORE_ICON_MAX_EDGE: u32 = 128;
const STORE_RETRY_COOLDOWN: Duration = Duration::from_secs(10);
const SHOT_THUMB_H: f32 = 156.0;
const SHOT_THUMB_PAIR_H: f32 = 142.0;
const SHOT_THUMB_W: f32 = 248.0;
const DETAIL_SCROLL_STEP: f32 = 64.0;
const DETAIL_SCROLL_PAGE: f32 = 240.0;
const GALLERY_STEP_PX: f32 = SHOT_THUMB_W + 10.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StoreImageKind {
    Icon,
    Shot,
}

#[derive(Clone)]
pub enum StoreImageSlot {
    Pending,
    Loaded { image: Arc<Image>, dims: (u32, u32) },
    Missing,
    TransientFail { at: Instant, reason: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoreScope {
    All,
    Installed,
    Updates,
}

impl StoreScope {
    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Installed => "Installed",
            Self::Updates => "Updates",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::All => Self::Installed,
            Self::Installed => Self::Updates,
            Self::Updates => Self::All,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::All => Self::Updates,
            Self::Installed => Self::All,
            Self::Updates => Self::Installed,
        }
    }
}

/// Interactive state for the embedded Extension Store.
pub struct StoreState {
    pub scope: StoreScope,
    pub category: Option<String>,
    pub query: String,
    pub windows_only: bool,
    pub ready: bool,
    pub loading: bool,
    pub error: Option<String>,
    pub browse: Option<Browse>,
    pub selected: usize,
    pub scroll_top: f32,
    pub viewport: f32,
    pub browse_gen: u64,
    pub prefs_gen: u64,
    pub missed_refresh: bool,

    /// Opened Extension Detail row (`Enter` on list).
    pub opened: Option<StoreRow>,
    pub gallery: Vec<String>,
    pub gallery_loading: bool,
    pub gallery_error: Option<String>,
    pub gallery_gen: u64,
    gallery_cache: HashMap<String, Vec<String>>,
    /// Enlarged screenshot index inside `gallery`.
    pub enlarged: Option<usize>,

    /// Scroll handles for category strip, detail body, gallery strip, and capability review.
    pub cat_scroll: ScrollHandle,
    pub detail_scroll: ScrollHandle,
    pub gallery_scroll: ScrollHandle,
    pub review_scroll: ScrollHandle,
    detail_scroll_primed: bool,
    review_scroll_primed: bool,
    cat_scroll_primed: bool,

    /// Prepared capability review screen (`Enter` on detail).
    pub deciding: Option<Preparation>,
    pub deciding_since: Option<Instant>,
    pub prepare_gen: u64,
    pub installing: bool,

    /// Active prepare/install/remove operation.
    pub working_on: Option<String>,
    pub progress_text: Option<String>,
    pub progress_fraction: Option<f32>,

    /// Actions drawer state.
    pub actions_open: bool,
    pub action_selected: usize,
    pub remove_armed_for: Option<String>,
    pub remove_armed_from_drawer: bool,
    pub hovered_action: Option<usize>,
    pub hovered_row: Option<usize>,
    pub hovered_key: Option<SharedString>,
    pub hovered_shot: Option<usize>,
    pub hovered_lightbox_nav: Option<i8>,

    /// Bounded GPU-tracked caches for remote Store icons/avatars and detail screenshots.
    pub icons: HashMap<String, StoreImageSlot>,
    icon_order: VecDeque<String>,
    pub shots: HashMap<String, StoreImageSlot>,
    shot_order: VecDeque<String>,
    shot_tasks: HashMap<String, Task<()>>,
    pub images_gen: u64,
    icons_gen: u64,
    shots_gen: u64,
}

impl StoreState {
    pub fn new(updates: bool) -> Self {
        Self {
            scope: if updates {
                StoreScope::Updates
            } else {
                StoreScope::All
            },
            category: None,
            query: String::new(),
            windows_only: true,
            ready: true,
            loading: true,
            error: None,
            browse: None,
            selected: 0,
            scroll_top: 0.0,
            viewport: 336.0,
            browse_gen: 0,
            prefs_gen: 0,
            missed_refresh: false,
            opened: None,
            gallery: Vec::new(),
            gallery_loading: false,
            gallery_error: None,
            gallery_gen: 0,
            gallery_cache: HashMap::new(),
            enlarged: None,
            cat_scroll: ScrollHandle::new(),
            detail_scroll: ScrollHandle::new(),
            gallery_scroll: ScrollHandle::new(),
            review_scroll: ScrollHandle::new(),
            detail_scroll_primed: false,
            review_scroll_primed: false,
            cat_scroll_primed: false,
            deciding: None,
            deciding_since: None,
            prepare_gen: 0,
            installing: false,
            working_on: None,
            progress_text: None,
            progress_fraction: None,
            actions_open: false,
            action_selected: 0,
            remove_armed_for: None,
            remove_armed_from_drawer: false,
            hovered_action: None,
            hovered_row: None,
            hovered_key: None,
            hovered_shot: None,
            hovered_lightbox_nav: None,
            icons: HashMap::new(),
            icon_order: VecDeque::new(),
            shots: HashMap::new(),
            shot_order: VecDeque::new(),
            shot_tasks: HashMap::new(),
            images_gen: 0,
            icons_gen: 0,
            shots_gen: 0,
        }
    }

    pub fn close_detail(&mut self) {
        self.opened = None;
        self.enlarged = None;
        self.gallery.clear();
        self.gallery_loading = false;
        self.gallery_error = None;
        self.gallery_gen = self.gallery_gen.wrapping_add(1);
        self.prepare_gen = self.prepare_gen.wrapping_add(1);
        self.actions_open = false;
        self.action_selected = 0;
        self.remove_armed_for = None;
        self.remove_armed_from_drawer = false;
        self.hovered_shot = None;
        self.hovered_lightbox_nav = None;
        self.detail_scroll_primed = false;
        self.detail_scroll.set_offset(point(px(0.0), px(0.0)));
        self.gallery_scroll.set_offset(point(px(0.0), px(0.0)));
        self.cancel_pending_shots();
    }

    fn cancel_pending_shots(&mut self) {
        self.shot_tasks.clear();
        let pending_keys: Vec<String> = self
            .shots
            .iter()
            .filter_map(|(k, v)| matches!(v, StoreImageSlot::Pending).then(|| k.clone()))
            .collect();
        for key in pending_keys {
            self.shots.remove(&key);
            self.shot_order.retain(|k| k != &key);
        }
    }

    pub fn drain_shots_into(&mut self, sink: &mut Vec<Arc<Image>>) {
        self.shots_gen = self.shots_gen.wrapping_add(1);
        self.shot_tasks.clear();
        self.shot_order.clear();
        for (_, slot) in self.shots.drain() {
            if let StoreImageSlot::Loaded { image, .. } = slot {
                sink.push(image);
            }
        }
    }

    pub fn drain_images_into(&mut self, sink: &mut Vec<Arc<Image>>) {
        self.images_gen = self.images_gen.wrapping_add(1);
        self.icons_gen = self.icons_gen.wrapping_add(1);
        self.icon_order.clear();
        for (_, slot) in self.icons.drain() {
            if let StoreImageSlot::Loaded { image, .. } = slot {
                sink.push(image);
            }
        }
        self.drain_shots_into(sink);
    }

    pub fn review_settled(&self, now: Instant) -> bool {
        self.deciding_since
            .map(|since| now.saturating_duration_since(since) >= REVIEW_SETTLE)
            .unwrap_or(true)
    }

    pub fn mark_review_settled_for_test(&mut self) {
        self.deciding_since = None;
    }

    pub fn rows(&self) -> &[StoreRow] {
        self.browse
            .as_ref()
            .map(|b| b.rows.as_slice())
            .unwrap_or(&[])
    }

    pub fn selected_row(&self) -> Option<&StoreRow> {
        self.rows().get(self.selected)
    }

    pub fn current_target_row(&self) -> Option<&StoreRow> {
        self.opened.as_ref().or_else(|| self.selected_row())
    }

    fn content_height(&self) -> f32 {
        if self.rows().is_empty() {
            LIST_PAD_Y * 2.0
        } else {
            LIST_PAD_Y * 2.0
                + self.rows().len() as f32 * ROW_HEIGHT
                + self.rows().len().saturating_sub(1) as f32 * ROW_GAP
        }
    }

    fn clamp_scroll(&mut self) {
        let max = (self.content_height() - self.viewport).max(0.0);
        self.scroll_top = self.scroll_top.clamp(0.0, max);
    }

    pub fn reveal_selected(&mut self) {
        let top = LIST_PAD_Y + self.selected as f32 * ROW_STRIDE;
        let bottom = top + ROW_HEIGHT;
        if top < self.scroll_top + LIST_PAD_Y {
            self.scroll_top = (top - LIST_PAD_Y).max(0.0);
        } else if bottom > self.scroll_top + self.viewport - LIST_PAD_Y {
            self.scroll_top = (bottom - self.viewport + LIST_PAD_Y).max(0.0);
        }
        self.clamp_scroll();
    }

    pub fn apply_progress(&mut self, progress: &Progress) {
        match progress {
            Progress::Fetching { done, total } => {
                self.progress_text = Some(format!("Fetching source ({done} / {total})..."));
                self.progress_fraction = (*total > 0).then(|| *done as f32 / *total as f32);
            }
            Progress::Dependencies { said } => {
                self.progress_text = Some(if said.trim().is_empty() {
                    "Installing npm packages...".to_string()
                } else {
                    format!("npm: {}", said.trim())
                });
                self.progress_fraction = None;
            }
            Progress::Building {
                command,
                done,
                total,
            } => {
                self.progress_text = Some(format!("Building {command} ({done} / {total})..."));
                self.progress_fraction = (*total > 0).then(|| *done as f32 / *total as f32);
            }
            Progress::Bundling { said } => {
                self.progress_text = Some(if said.trim().is_empty() {
                    "Bundling commands...".to_string()
                } else {
                    said.trim().to_string()
                });
                self.progress_fraction = None;
            }
        }
    }
}

fn synthetic_store_row(row: &StoreRow) -> LauncherRow {
    LauncherRow {
        id: format!("store:{}", row.name),
        mode: "store-listing".to_string(),
        target: row.name.clone(),
        title: row.title.clone(),
        address: Some(row.source_url.clone()),
        ..LauncherRow::default()
    }
}

fn format_installs(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        format!("{n}")
    }
}

fn short_rev(rev: &str) -> &str {
    if rev.len() > 7 && rev.is_ascii() {
        &rev[..7]
    } else {
        rev
    }
}

fn format_bytes(bytes: u64) -> String {
    if bytes >= 1_048_576 {
        format!("{:.1} MB", bytes as f64 / 1_048_576.0)
    } else if bytes >= 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

fn active_fill(colours: &RowColours) -> Hsla {
    if colours.light {
        colours.selected
    } else {
        colours
            .spectral
            .map(|s| s.slab)
            .unwrap_or(colours.selected)
    }
}

fn active_border(colours: &RowColours) -> Hsla {
    if colours.light {
        colours.hairline_strong
    } else {
        colours
            .spectral
            .map(|s| s.slab_edge)
            .unwrap_or(colours.catch)
    }
}

fn scope_track_fill(colours: &RowColours) -> Hsla {
    colours.chip
}

fn scope_active_fill(colours: &RowColours) -> Hsla {
    if colours.light {
        hsla(0.0, 0.0, 1.0, 0.92)
    } else {
        active_fill(colours)
    }
}

fn scope_active_border(colours: &RowColours) -> Hsla {
    if colours.light {
        colours.hairline_strong
    } else {
        active_border(colours)
    }
}

fn danger_ink(colours: &RowColours) -> Hsla {
    if colours.light {
        gpui_kit::rgb(0x991B1B).into()
    } else {
        colours.danger_text
    }
}

struct LightboxPalette {
    scrim: Hsla,
    stage_bg: Hsla,
    stage_border: Hsla,
    card_bg: Hsla,
    card_border: Hsla,
    card_text: Hsla,
    card_meta: Hsla,
    card_btn_bg: Hsla,
    card_btn_border: Hsla,
    nav_bg: Hsla,
    nav_hover: Hsla,
    nav_border: Hsla,
    nav_border_hover: Hsla,
    nav_ink: Hsla,
}

fn lightbox_palette(colours: &RowColours) -> LightboxPalette {
    let scrim: Hsla = if colours.light {
        gpui_kit::rgb(0x141416).into()
    } else {
        gpui_kit::rgb(0x101012).into()
    };
    let nav_ink: Hsla = gpui_kit::rgb(0xF5F5F7).into();
    LightboxPalette {
        scrim,
        stage_bg: gpui_kit::rgb(0x141416).into(),
        stage_border: nav_ink.opacity(0.16),
        card_bg: gpui_kit::rgb(0x1C1C1E).into(),
        card_border: nav_ink.opacity(0.14),
        card_text: nav_ink,
        card_meta: nav_ink.opacity(0.70),
        card_btn_bg: nav_ink.opacity(0.10),
        card_btn_border: nav_ink.opacity(0.20),
        nav_bg: nav_ink.opacity(0.12),
        nav_hover: nav_ink.opacity(0.22),
        nav_border: nav_ink.opacity(0.18),
        nav_border_hover: nav_ink.opacity(0.32),
        nav_ink,
    }
}

fn render_scroll_overlay(
    scroll: &ScrollHandle,
    colours: &RowColours,
) -> (Option<AnyElement>, Option<AnyElement>) {
    let max_y = f32::from(scroll.max_offset().y).max(0.0);
    if max_y <= 4.0 {
        return (None, None);
    }
    let cur_y = (-f32::from(scroll.offset().y)).clamp(0.0, max_y);
    let fade = (cur_y < max_y - 1.0).then(|| {
        div()
            .absolute()
            .bottom_0()
            .left_0()
            .right_0()
            .h(px(16.0))
            .bg(linear_gradient(
                180.0,
                linear_color_stop(colours.fade.opacity(0.0), 0.0),
                linear_color_stop(colours.fade, 1.0),
            ))
            .into_any_element()
    });
    let vp_h = f32::from(scroll.bounds().size.height);
    let thumb = (vp_h > 24.0).then(|| {
        let total_h = vp_h + max_y;
        let track_h = (vp_h - 12.0).max(20.0);
        let thumb_h = ((vp_h / total_h) * track_h).clamp(24.0, track_h);
        if thumb_h >= track_h - 4.0 {
            return None;
        }
        let thumb_y = 6.0 + (cur_y / max_y) * (track_h - thumb_h);
        Some(
            div()
                .absolute()
                .right(px(3.0))
                .top(px(thumb_y))
                .w(px(3.5))
                .h(px(thumb_h))
                .rounded(px(2.0))
                .bg(colours.thumb)
                .into_any_element(),
        )
    }).flatten();
    (fade, thumb)
}

fn remove_armed_prompt(title: &str, from_drawer: bool) -> String {
    if from_drawer {
        format!(
            "Confirm Remove again to uninstall {title} (deletes its settings and local data)."
        )
    } else {
        format!(
            "Press Ctrl+Shift+X again to uninstall {title} (deletes its settings and local data)."
        )
    }
}

fn store_drawer_entries(
    row: Option<&StoreRow>,
    remove_armed: bool,
) -> Vec<(&'static str, &'static str, &'static [&'static str], bool)> {
    let mut entries = Vec::new();
    if row.is_some_and(|r| !r.source_url.is_empty()) {
        entries.push((
            "flashrail.store.copySource",
            "Copy Source Link",
            &[][..],
            false,
        ));
    }
    if row.is_some_and(|r| r.installed.is_some()) {
        entries.push((
            "flashrail.store.configure",
            "Configure Extension",
            &["Ctrl", ","][..],
            false,
        ));
        entries.push((
            "flashrail.store.remove",
            if remove_armed {
                "Confirm Remove Extension"
            } else {
                "Remove Extension"
            },
            &["Ctrl", "Shift", "X"][..],
            true,
        ));
    }
    entries
}

fn subtle_surface(colours: &RowColours) -> Hsla {
    if colours.light {
        hsla(0.0, 0.0, 1.0, 0.72)
    } else {
        hsla(0.0, 0.0, 1.0, 0.055)
    }
}

/// Accessible primary CTA colors across Spectral Dark, other dark themes, and Frost Light.
fn primary_cta_colors(colours: &RowColours) -> (Hsla, Hsla) {
    if colours.light {
        (colours.accent_bright, gpui_kit::rgb(0xFFFFFF).into())
    } else {
        (colours.card.primary, colours.card.primary_words)
    }
}

fn is_remote_http_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed.starts_with("https://") || trimmed.starts_with("http://")
}

fn decode_store_image(
    bytes: Vec<u8>,
    ext: &str,
    max_edge: Option<u32>,
) -> Option<(Arc<Image>, (u32, u32))> {
    let img_fmt = match ext {
        "png" => image::ImageFormat::Png,
        "jpg" | "jpeg" => image::ImageFormat::Jpeg,
        "gif" => image::ImageFormat::Gif,
        "webp" => image::ImageFormat::WebP,
        "bmp" => image::ImageFormat::Bmp,
        "ico" => image::ImageFormat::Ico,
        _ => return None,
    };
    let (safe_bytes, gpui_fmt, (w, h)) = validate_raster_bytes_with_dims(bytes, img_fmt)?;
    if let Some(limit) = max_edge {
        if w > limit || h > limit {
            let decode_fmt = match gpui_fmt {
                ImageFormat::Png => image::ImageFormat::Png,
                ImageFormat::Jpeg => image::ImageFormat::Jpeg,
                ImageFormat::Bmp => image::ImageFormat::Bmp,
                ImageFormat::Ico => image::ImageFormat::Ico,
                _ => return Some((Arc::new(Image::from_bytes(gpui_fmt, safe_bytes)), (w, h))),
            };
            if let Ok(decoded) = image::load_from_memory_with_format(&safe_bytes, decode_fmt) {
                let resized = decoded.resize(limit, limit, image::imageops::FilterType::Triangle);
                let dims = (resized.width(), resized.height());
                let mut png = std::io::Cursor::new(Vec::new());
                if resized.write_to(&mut png, image::ImageFormat::Png).is_ok() {
                    let out = png.into_inner();
                    if !out.is_empty() {
                        return Some((Arc::new(Image::from_bytes(ImageFormat::Png, out)), dims));
                    }
                }
            }
        }
    }
    Some((Arc::new(Image::from_bytes(gpui_fmt, safe_bytes)), (w, h)))
}

fn fit_lightbox_dims(dims: (u32, u32), max_w: f32, max_h: f32) -> (f32, f32) {
    let (iw, ih) = dims;
    if iw == 0 || ih == 0 {
        return (max_w.min(540.0), max_h.min(340.0));
    }
    let rw = iw as f32;
    let rh = ih as f32;
    let scale = (max_w / rw).min(max_h / rh).min(1.0);
    ((rw * scale).max(64.0), (rh * scale).max(64.0))
}

fn monogram_of(label: &str) -> String {
    label
        .trim()
        .chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "E".to_string())
}

fn render_store_icon(
    slot: Option<&StoreImageSlot>,
    label: &str,
    size: f32,
    radius: f32,
    font_size: f32,
    colours: &RowColours,
) -> AnyElement {
    if let Some(StoreImageSlot::Loaded { image, .. }) = slot {
        return div()
            .size(px(size))
            .rounded(px(radius))
            .flex_none()
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center()
            .child(
                img(image.clone())
                    .size(px(size))
                    .rounded(px(radius))
                    .object_fit(ObjectFit::Contain),
            )
            .into_any_element();
    }
    div()
        .size(px(size))
        .rounded(px(radius))
        .flex_none()
        .bg(subtle_surface(colours))
        .border_1()
        .border_color(colours.hairline)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(font_size))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(colours.text)
        .child(monogram_of(label))
        .into_any_element()
}

fn render_store_avatar(
    slot: Option<&StoreImageSlot>,
    author_label: &str,
    size: f32,
    colours: &RowColours,
) -> AnyElement {
    let frame = div()
        .size(px(size))
        .rounded_full()
        .flex_none()
        .overflow_hidden()
        .bg(subtle_surface(colours))
        .border_1()
        .border_color(colours.hairline)
        .flex()
        .items_center()
        .justify_center();
    if let Some(StoreImageSlot::Loaded { image, .. }) = slot {
        return frame
            .child(
                img(image.clone())
                    .size(px(size))
                    .rounded_full()
                    .object_fit(ObjectFit::Cover),
            )
            .into_any_element();
    }
    frame
        .text_size(px((size * 0.54).max(9.0)))
        .font_weight(FontWeight::MEDIUM)
        .text_color(colours.meta)
        .child(monogram_of(author_label))
        .into_any_element()
}

impl LauncherView {
    /// Opens the embedded Extension Store inside the launcher.
    pub(crate) fn open_store(
        &mut self,
        updates: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_store_on(updates, false, window, cx);
    }

    /// Opens the store on its updates, or on the extensions that come with `widgets`.
    pub(crate) fn open_store_on(
        &mut self,
        updates: bool,
        widgets: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.leave_current_mode(window, cx);
        self.panel = None;
        self.not_drawn = None;
        self.status.clear();
        let mut state = StoreState::new(updates);
        if widgets {
            state.category = Some(flashrail_core::store::WIDGETS_CATEGORY.to_string());
        }
        self.mode = LauncherMode::Store(state);
        let placeholder = if widgets {
            "Search widgets..."
        } else {
            "Search the extension store..."
        };
        self.field.update(cx, |field, cx| {
            field.set_value("", window, cx);
            field.set_placeholder(placeholder, window, cx);
            field.focus(window, cx);
        });
        self.store_reload_prefs_and_browse(cx);
        self.settle(cx);
        cx.notify();
    }

    /// Re-reads `store.windows_only` and Node/esbuild readiness on PreferencesChanged,
    /// deferring browse refresh if the launcher is currently hidden.
    pub(crate) fn store_preferences_changed(&mut self, cx: &mut Context<Self>) {
        if !self.up {
            if let LauncherMode::Store(s) = &mut self.mode {
                s.missed_refresh = true;
            }
            return;
        }
        self.store_reload_prefs_and_browse(cx);
    }

    fn store_reload_prefs_and_browse(&mut self, cx: &mut Context<Self>) {
        let pgen = if let LauncherMode::Store(s) = &mut self.mode {
            s.prefs_gen += 1;
            s.prefs_gen
        } else {
            return;
        };
        let ready_ans = self.brain.store_ready();
        let win_only_ans = self.brain.store_windows_only();
        cx.spawn(async move |view, cx| {
            polled("load store readiness", async move {
                let ready = ready_ans.await.unwrap_or(true);
                let win_only = win_only_ans.await;
                let _ = view.update(cx, |view, cx| {
                    if let LauncherMode::Store(s) = &mut view.mode {
                        if s.prefs_gen != pgen {
                            return;
                        }
                        s.ready = ready;
                        s.windows_only = win_only;
                    } else {
                        return;
                    }
                    view.store_browse_now(false, cx);
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    pub(crate) fn store_query_changed(&mut self, cx: &mut Context<Self>) {
        let query = self.query(cx);
        if let LauncherMode::Store(s) = &mut self.mode {
            if s.opened.is_some() || s.deciding.is_some() || s.enlarged.is_some() {
                return;
            }
            s.query = query;
            s.selected = 0;
            s.scroll_top = 0.0;
            s.actions_open = false;
            s.action_selected = 0;
            s.remove_armed_for = None;
            s.prepare_gen = s.prepare_gen.wrapping_add(1);
        } else {
            return;
        }
        self.store_browse_now(false, cx);
    }

    pub(crate) fn store_browse_now(&mut self, refresh: bool, cx: &mut Context<Self>) {
        let (query, gen) = if let LauncherMode::Store(s) = &mut self.mode {
            s.browse_gen += 1;
            s.loading = true;
            let q = Query {
                text: s.query.clone(),
                category: s.category.clone(),
                installed_only: s.scope == StoreScope::Installed,
                updates_only: s.scope == StoreScope::Updates,
                hide_blocked: s.windows_only,
            };
            (q, s.browse_gen)
        } else {
            return;
        };

        let ans = self.brain.store_browse(query, refresh);
        cx.spawn(async move |view, cx| {
            polled("browse extension store", async move {
                let res = ans.await;
                let _ = view.update(cx, |view, cx| {
                    let LauncherMode::Store(s) = &mut view.mode else {
                        return;
                    };
                    if s.browse_gen != gen {
                        return;
                    }
                    s.loading = false;
                    match res {
                        Ok(browse) => {
                            let opened_name = s.opened.as_ref().map(|r| r.name.clone());
                            s.error = None;
                            if let Some(name) = opened_name {
                                if let Some(updated) = browse.rows.iter().find(|r| r.name == name)
                                {
                                    s.opened = Some(updated.clone());
                                }
                            }
                            s.browse = Some(browse);
                            s.selected = s.selected.min(s.rows().len().saturating_sub(1));
                            s.reveal_selected();
                        }
                        Err(why) => {
                            s.error = Some(why);
                        }
                    }
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    fn store_ensure_image(
        &mut self,
        url: &str,
        kind: StoreImageKind,
        cx: &mut Context<Self>,
    ) {
        if !self.up || !is_remote_http_url(url) {
            return;
        }
        let now = cx.background_executor().now();
        let gen = {
            let LauncherMode::Store(s) = &mut self.mode else {
                return;
            };
            let (cache, order, cap, gen) = match kind {
                StoreImageKind::Icon => (
                    &mut s.icons,
                    &mut s.icon_order,
                    STORE_ICON_CACHE_CAP,
                    s.icons_gen,
                ),
                StoreImageKind::Shot => (
                    &mut s.shots,
                    &mut s.shot_order,
                    STORE_SHOT_CACHE_CAP,
                    s.shots_gen,
                ),
            };
            match cache.get(url) {
                Some(StoreImageSlot::Loaded { .. }) => {
                    if let Some(pos) = order.iter().position(|k| k == url) {
                        if let Some(key) = order.remove(pos) {
                            order.push_back(key);
                        }
                    }
                    return;
                }
                Some(StoreImageSlot::Pending) | Some(StoreImageSlot::Missing) => return,
                Some(StoreImageSlot::TransientFail { at, .. })
                    if now.saturating_duration_since(*at) < STORE_RETRY_COOLDOWN =>
                {
                    return;
                }
                Some(StoreImageSlot::TransientFail { .. }) | None => {
                    let is_new = !cache.contains_key(url);
                    if is_new && cache.len() >= cap {
                        let mut tries = order.len();
                        while cache.len() >= cap && tries > 0 {
                            tries -= 1;
                            let Some(oldest) = order.pop_front() else {
                                break;
                            };
                            if matches!(cache.get(&oldest), Some(StoreImageSlot::Pending)) {
                                order.push_back(oldest);
                                continue;
                            }
                            if let Some(StoreImageSlot::Loaded { image, .. }) =
                                cache.remove(&oldest)
                            {
                                self.ext_images_to_drop.push(image);
                            }
                        }
                        if cache.len() >= cap {
                            return;
                        }
                    }
                    if is_new {
                        order.push_back(url.to_string());
                    }
                    cache.insert(url.to_string(), StoreImageSlot::Pending);
                    gen
                }
            }
        };

        let url_owned = url.to_string();
        let ans = self.brain.extension_remote_image(url_owned.clone());
        let max_edge = match kind {
            StoreImageKind::Icon => Some(STORE_ICON_MAX_EDGE),
            StoreImageKind::Shot => None,
        };
        let url_key = url_owned.clone();
        let task = cx.spawn(async move |view, cx| {
            polled("load store remote image", async move {
                let res = ans.await;
                let decoded = match res {
                    Ok(Some((bytes, ext_name))) => {
                        let out = cx
                            .background_executor()
                            .spawn(async move { decode_store_image(bytes, &ext_name, max_edge) })
                            .await;
                        match out {
                            Some((image, dims)) => Ok(StoreImageSlot::Loaded { image, dims }),
                            None => Ok(StoreImageSlot::Missing),
                        }
                    }
                    Ok(None) => Ok(StoreImageSlot::Missing),
                    Err(why) => Err(why),
                };
                let _ = view.update(cx, |view, cx| {
                    let LauncherMode::Store(s) = &mut view.mode else {
                        return;
                    };
                    let current_gen = match kind {
                        StoreImageKind::Icon => s.icons_gen,
                        StoreImageKind::Shot => s.shots_gen,
                    };
                    if current_gen != gen {
                        return;
                    }
                    if kind == StoreImageKind::Shot {
                        s.shot_tasks.remove(&url_owned);
                    }
                    let cache = match kind {
                        StoreImageKind::Icon => &mut s.icons,
                        StoreImageKind::Shot => &mut s.shots,
                    };
                    if !matches!(cache.get(&url_owned), Some(StoreImageSlot::Pending)) {
                        return;
                    }
                    let slot = match decoded {
                        Ok(slot) => slot,
                        Err(reason) => StoreImageSlot::TransientFail {
                            at: cx.background_executor().now(),
                            reason,
                        },
                    };
                    if let Some(StoreImageSlot::Loaded { image, .. }) = cache.insert(url_owned, slot)
                    {
                        view.ext_images_to_drop.push(image);
                    }
                    cx.notify();
                });
            })
            .await
        });
        if kind == StoreImageKind::Shot {
            if let LauncherMode::Store(s) = &mut self.mode {
                s.shot_tasks.insert(url_key, task);
            }
        } else {
            task.detach();
        }
    }

    fn store_retry_shot(&mut self, url: &str, cx: &mut Context<Self>) {
        let should_retry = if let LauncherMode::Store(s) = &mut self.mode {
            if matches!(
                s.shots.get(url),
                Some(StoreImageSlot::TransientFail { .. }) | Some(StoreImageSlot::Missing)
            ) {
                s.shots.remove(url);
                s.shot_order.retain(|k| k != url);
                s.shot_tasks.remove(url);
                true
            } else {
                false
            }
        } else {
            false
        };
        if should_retry {
            self.store_ensure_image(url, StoreImageKind::Shot, cx);
        }
    }

    fn store_fetch_gallery(&mut self, name: String, force: bool, cx: &mut Context<Self>) {
        let cached = if force {
            None
        } else {
            match &self.mode {
                LauncherMode::Store(s) => s.gallery_cache.get(&name).cloned(),
                _ => None,
            }
        };
        if let Some(urls) = cached {
            if let LauncherMode::Store(s) = &mut self.mode {
                s.gallery = urls.clone();
                s.gallery_loading = false;
                s.gallery_error = None;
            }
            for url in urls.iter().take(STORE_SHOT_CACHE_CAP) {
                self.store_ensure_image(url, StoreImageKind::Shot, cx);
            }
            cx.notify();
            return;
        }
        let gen = if let LauncherMode::Store(s) = &mut self.mode {
            s.gallery_gen = s.gallery_gen.wrapping_add(1);
            s.gallery_loading = true;
            s.gallery_error = None;
            s.gallery_gen
        } else {
            return;
        };
        let ans = self.brain.store_gallery(name.clone());
        cx.spawn(async move |view, cx| {
            polled("load store gallery", async move {
                let res = ans.await;
                let _ = view.update(cx, |view, cx| {
                    let fetched_urls = if let LauncherMode::Store(s) = &mut view.mode {
                        if s.gallery_gen == gen
                            && s.opened.as_ref().is_some_and(|r| r.name == name)
                        {
                            s.gallery_loading = false;
                            match res {
                                Ok(mut urls) => {
                                    urls.truncate(STORE_SHOT_CACHE_CAP);
                                    s.gallery_error = None;
                                    s.gallery_cache.insert(name.clone(), urls.clone());
                                    s.gallery = urls.clone();
                                    Some(urls)
                                }
                                Err(why) => {
                                    s.gallery_error = Some(why);
                                    None
                                }
                            }
                        } else {
                            return;
                        }
                    } else {
                        return;
                    };
                    if let Some(urls) = fetched_urls {
                        for url in urls.iter().take(STORE_SHOT_CACHE_CAP) {
                            view.store_ensure_image(url, StoreImageKind::Shot, cx);
                        }
                    }
                    cx.notify();
                });
            })
            .await
        })
        .detach();
        cx.notify();
    }

    fn store_open_detail(&mut self, row: StoreRow, cx: &mut Context<Self>) {
        let name = row.name.clone();
        let icon_url = row.icon.clone();
        let avatar_url = row.author_avatar.clone();
        let is_native = row.native;
        self.status.clear();
        if let LauncherMode::Store(s) = &mut self.mode {
            let switching = s.opened.as_ref().map(|r| r.name.as_str()) != Some(name.as_str());
            if switching {
                s.drain_shots_into(&mut self.ext_images_to_drop);
            }
            s.opened = Some(row);
            s.gallery.clear();
            s.gallery_loading = false;
            s.gallery_error = None;
            s.enlarged = None;
            s.actions_open = false;
            s.action_selected = 0;
            s.remove_armed_for = None;
            s.hovered_shot = None;
            s.hovered_lightbox_nav = None;
            s.detail_scroll_primed = false;
            s.detail_scroll.set_offset(point(px(0.0), px(0.0)));
            s.gallery_scroll.set_offset(point(px(0.0), px(0.0)));
        } else {
            return;
        }
        self.store_ensure_image(&icon_url, StoreImageKind::Icon, cx);
        self.store_ensure_image(&avatar_url, StoreImageKind::Icon, cx);
        if !is_native {
            self.store_fetch_gallery(name, false, cx);
        } else {
            cx.notify();
        }
    }

    fn store_begin_prepare(&mut self, name: String, cx: &mut Context<Self>) {
        self.status.clear();
        let prep_gen = if let LauncherMode::Store(s) = &mut self.mode {
            if s.working_on.is_some() || !s.ready {
                return;
            }
            s.prepare_gen += 1;
            s.working_on = Some(name.clone());
            s.progress_text = Some("Inspecting source and capabilities...".to_string());
            s.progress_fraction = None;
            s.error = None;
            s.prepare_gen
        } else {
            return;
        };
        let ans = self.brain.store_prepare(name.clone());
        cx.spawn(async move |view, cx| {
            polled("store prepare", async move {
                let res = ans.await;
                let _ = view.update(cx, |view, cx| {
                    let still_same = matches!(
                        &view.mode,
                        LauncherMode::Store(s)
                            if view.up
                                && s.prepare_gen == prep_gen
                                && s.opened.as_ref().is_some_and(|r| r.name == name)
                    );
                    if !still_same {
                        // Release backend staging lock immediately if the user navigated away.
                        if res.is_ok() {
                            let discard = view.brain.store_discard();
                            cx.spawn(async move |_, _| {
                                polled("discard abandoned store prepare", async move {
                                    let _ = discard.await;
                                })
                                .await
                            })
                            .detach();
                        }
                        if let LauncherMode::Store(s) = &mut view.mode {
                            if s.working_on.as_deref() == Some(name.as_str()) && !s.installing {
                                s.working_on = None;
                                s.progress_text = None;
                                s.progress_fraction = None;
                            }
                        }
                        cx.notify();
                        return;
                    }
                    if let LauncherMode::Store(s) = &mut view.mode {
                        s.working_on = None;
                        s.progress_text = None;
                        s.progress_fraction = None;
                        match res {
                            Ok(prep) => {
                                let now = cx.background_executor().now();
                                s.deciding = Some(prep);
                                s.deciding_since = Some(now);
                                s.review_scroll_primed = false;
                                s.review_scroll.set_offset(point(px(0.0), px(0.0)));
                                // Repaint once the 700 ms review settle window elapses.
                                let settle_gen = prep_gen;
                                cx.spawn(async move |view, cx| {
                                    polled("store review settle repaint", async move {
                                        cx.background_executor().timer(REVIEW_SETTLE).await;
                                        let _ = view.update(cx, |view, cx| {
                                            if matches!(
                                                &view.mode,
                                                LauncherMode::Store(s)
                                                    if s.prepare_gen == settle_gen && s.deciding.is_some()
                                            ) {
                                                cx.notify();
                                            }
                                        });
                                    })
                                    .await
                                })
                                .detach();
                            }
                            Err(why) => {
                                view.status = why;
                            }
                        }
                        cx.notify();
                    }
                });
            })
            .await
        })
        .detach();
        cx.notify();
    }

    fn store_accept_install(&mut self, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let name = if let LauncherMode::Store(s) = &mut self.mode {
            if s.working_on.is_some() || s.installing {
                return;
            }
            if !s.review_settled(now) {
                return;
            }
            let Some(prep) = s.deciding.as_ref() else {
                return;
            };
            let n = prep.name.clone();
            s.installing = true;
            s.working_on = Some(n.clone());
            s.progress_text = Some("Installing dependencies and building...".to_string());
            s.progress_fraction = None;
            n
        } else {
            return;
        };
        self.status.clear();

        let ans = self.brain.store_install(name.clone());
        cx.spawn(async move |view, cx| {
            polled("store install", async move {
                let res = ans.await;
                let _ = view.update(cx, |view, cx| {
                    if let LauncherMode::Store(s) = &mut view.mode {
                        s.installing = false;
                        s.working_on = None;
                        s.progress_text = None;
                        s.progress_fraction = None;
                        // Core releases staging whether install succeeds or fails; return from review.
                        s.deciding = None;
                        s.deciding_since = None;
                        let updated = s
                            .opened
                            .as_ref()
                            .is_some_and(|opened| opened.name == name && opened.installed.is_some());
                        match res {
                            Ok(done) => {
                                if let Some(opened) = s.opened.as_mut() {
                                    if opened.name == name {
                                        opened.installed = Some(flashrail_core::store::Installed {
                                            revision: done.revision.clone(),
                                            source: "store".to_string(),
                                            outdated: false,
                                        });
                                    }
                                }
                                let extra = if done.granted_beyond_listed.is_empty() {
                                    String::new()
                                } else {
                                    format!(
                                        ". Also granted: {}",
                                        done.granted_beyond_listed.join(", ")
                                    )
                                };
                                let hint = !view.widget_in_row(&done.installed.extension);
                                view.status = format!(
                                    "{}{extra}",
                                    done.installed.summary(updated, hint)
                                );
                                view.refresh_widgets(cx);
                                view.store_browse_now(false, cx);
                            }
                            Err(why) => {
                                view.status = why;
                            }
                        }
                        cx.notify();
                    }
                });
            })
            .await
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn store_cancel_review(&mut self, cx: &mut Context<Self>) {
        if let LauncherMode::Store(s) = &mut self.mode {
            // Never discard staging while npm/esbuild is actively building inside it.
            if s.installing {
                self.status = "Wait for the build to finish before cancelling.".to_string();
                cx.notify();
                return;
            }
            s.prepare_gen += 1;
            s.deciding = None;
            s.deciding_since = None;
            s.working_on = None;
            s.progress_text = None;
            s.progress_fraction = None;
        } else {
            return;
        }
        let ans = self.brain.store_discard();
        cx.spawn(async move |_, _| {
            polled("store discard", async move {
                let _ = ans.await;
            })
            .await
        })
        .detach();
        cx.notify();
    }

    fn store_run_listing_action(
        &mut self,
        action_id: &'static str,
        from_drawer: bool,
        cx: &mut Context<Self>,
    ) {
        let row = match &mut self.mode {
            LauncherMode::Store(s) => {
                let target = s.current_target_row().cloned();
                if action_id == "flashrail.store.remove" {
                    if s.working_on.is_some() {
                        s.actions_open = false;
                        s.action_selected = 0;
                        s.remove_armed_for = None;
                        s.remove_armed_from_drawer = false;
                        self.status =
                            "Wait for the current extension operation to finish.".to_string();
                        cx.notify();
                        return;
                    }
                    if let Some(r) = &target {
                        if s.remove_armed_for.as_deref() != Some(r.name.as_str()) {
                            s.remove_armed_for = Some(r.name.clone());
                            s.remove_armed_from_drawer = from_drawer;
                            self.status.clear();
                            cx.notify();
                            return;
                        }
                        s.working_on = Some(r.name.clone());
                    }
                }
                s.actions_open = false;
                s.action_selected = 0;
                s.remove_armed_for = None;
                s.remove_armed_from_drawer = false;
                target
            }
            _ => None,
        };
        let Some(store_row) = row else {
            return;
        };
        if action_id == "flashrail.store.configure" {
            self.brain
                .open_settings(Some(format!("extensions:{}", store_row.name)));
            cx.notify();
            return;
        }
        let target_name = store_row.name.clone();
        let obj = synthetic_store_row(&store_row);
        let ans = self.brain.run_action(action_id.to_string(), obj);
        cx.spawn(async move |view, cx| {
            polled("store listing action", async move {
                let res = ans.await;
                let _ = view.update(cx, |view, cx| {
                    if let LauncherMode::Store(s) = &mut view.mode {
                        if action_id == "flashrail.store.remove"
                            && s.working_on.as_deref() == Some(target_name.as_str())
                        {
                            s.working_on = None;
                        }
                    }
                    match res {
                        Ok(outcome) => {
                            view.status = outcome.0;
                            if action_id == "flashrail.store.remove" {
                                if let LauncherMode::Store(s) = &mut view.mode {
                                    if let Some(opened) = s.opened.as_mut() {
                                        if opened.name == target_name {
                                            opened.installed = None;
                                        }
                                    }
                                }
                                view.store_browse_now(false, cx);
                            }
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

    fn store_scroll_handle(handle: &ScrollHandle, delta_y: f32) {
        let cur = -f32::from(handle.offset().y);
        let max_y = f32::from(handle.max_offset().y).max(0.0);
        let next = (cur + delta_y).clamp(0.0, max_y);
        handle.set_offset(point(px(0.0), px(-next)));
    }

    pub(crate) fn store_key(
        &mut self,
        input: &KeyInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let plain = !input.ctrl && !input.alt && !input.shift && !input.meta;
        let is_actions_chord = self.keys.navigation.get(&input.chord) == Some(&Move::Actions)
            || (input.ctrl
                && !input.alt
                && !input.shift
                && !input.meta
                && matches!(input.key.as_str(), "k" | "K"));

        // 1. Lightbox captures all keys (Escape closes, Left/Right steps, R/Enter retries failed shot).
        if matches!(&self.mode, LauncherMode::Store(s) if s.enlarged.is_some()) {
            match input.key.as_str() {
                "Escape" => {
                    if let LauncherMode::Store(s) = &mut self.mode {
                        s.enlarged = None;
                        s.hovered_lightbox_nav = None;
                    }
                    cx.notify();
                }
                "ArrowRight" | "Right" if plain => {
                    if let LauncherMode::Store(s) = &mut self.mode {
                        if let Some(idx) = s.enlarged {
                            if !s.gallery.is_empty() {
                                s.enlarged = Some((idx + 1) % s.gallery.len());
                            }
                        }
                    }
                    cx.notify();
                }
                "ArrowLeft" | "Left" if plain => {
                    if let LauncherMode::Store(s) = &mut self.mode {
                        if let Some(idx) = s.enlarged {
                            if !s.gallery.is_empty() {
                                s.enlarged = Some((idx + s.gallery.len() - 1) % s.gallery.len());
                            }
                        }
                    }
                    cx.notify();
                }
                "r" | "R" | "Enter" if plain => {
                    let retry_url = match &self.mode {
                        LauncherMode::Store(s) => s.enlarged.and_then(|idx| {
                            let url = s.gallery.get(idx)?;
                            matches!(
                                s.shots.get(url),
                                Some(StoreImageSlot::Missing)
                                    | Some(StoreImageSlot::TransientFail { .. })
                            )
                            .then(|| url.clone())
                        }),
                        _ => None,
                    };
                    if let Some(url) = retry_url {
                        self.store_retry_shot(&url, cx);
                        cx.notify();
                    }
                }
                _ => {}
            }
            return true;
        }

        // 2. Capability review captures all keys and supports keyboard scrolling.
        if matches!(&self.mode, LauncherMode::Store(s) if s.deciding.is_some()) {
            match input.key.as_str() {
                "Escape" => {
                    self.store_cancel_review(cx);
                }
                "Enter" if plain => {
                    self.store_accept_install(cx);
                }
                "Down" | "ArrowDown" if plain => {
                    if let LauncherMode::Store(s) = &self.mode {
                        Self::store_scroll_handle(&s.review_scroll, DETAIL_SCROLL_STEP);
                    }
                    cx.notify();
                }
                "Up" | "ArrowUp" if plain => {
                    if let LauncherMode::Store(s) = &self.mode {
                        Self::store_scroll_handle(&s.review_scroll, -DETAIL_SCROLL_STEP);
                    }
                    cx.notify();
                }
                "PageDown" if plain => {
                    if let LauncherMode::Store(s) = &self.mode {
                        Self::store_scroll_handle(&s.review_scroll, DETAIL_SCROLL_PAGE);
                    }
                    cx.notify();
                }
                "PageUp" if plain => {
                    if let LauncherMode::Store(s) = &self.mode {
                        Self::store_scroll_handle(&s.review_scroll, -DETAIL_SCROLL_PAGE);
                    }
                    cx.notify();
                }
                _ => {}
            }
            return true;
        }

        // 3. Actions drawer captures all keys while open.
        if let LauncherMode::Store(s) = &self.mode {
            if s.actions_open {
                let target = s.current_target_row();
                let remove_armed = target
                    .is_some_and(|r| s.remove_armed_for.as_deref() == Some(r.name.as_str()));
                let entries = store_drawer_entries(target, remove_armed);
                let has_installed = target.is_some_and(|r| r.installed.is_some());
                let count = entries.len();
                if input.key == "Escape" || is_actions_chord || count == 0 {
                    if let LauncherMode::Store(s) = &mut self.mode {
                        s.actions_open = false;
                        s.action_selected = 0;
                        s.remove_armed_for = None;
                    }
                    cx.notify();
                    return true;
                }
                if input.ctrl && !input.alt && !input.meta {
                    if !input.shift && input.key == "," && has_installed {
                        self.store_run_listing_action("flashrail.store.configure", true, cx);
                        return true;
                    }
                    if input.shift && input.key.eq_ignore_ascii_case("x") && has_installed {
                        self.store_run_listing_action("flashrail.store.remove", true, cx);
                        return true;
                    }
                }
                match input.key.as_str() {
                    "Down" | "ArrowDown" => {
                        if let LauncherMode::Store(s) = &mut self.mode {
                            s.action_selected = (s.action_selected + 1).min(count - 1);
                            s.remove_armed_for = None;
                        }
                        cx.notify();
                        return true;
                    }
                    "Up" | "ArrowUp" => {
                        if let LauncherMode::Store(s) = &mut self.mode {
                            s.action_selected = s.action_selected.saturating_sub(1);
                            s.remove_armed_for = None;
                        }
                        cx.notify();
                        return true;
                    }
                    "Enter" => {
                        let idx = match &self.mode {
                            LauncherMode::Store(s) => s.action_selected,
                            _ => 0,
                        };
                        if let Some((action_id, _, _, _)) = entries.get(idx) {
                            self.store_run_listing_action(action_id, true, cx);
                        }
                        return true;
                    }
                    _ => return true,
                }
            }
        }

        // 4. Global Store chords.
        if is_actions_chord {
            if let LauncherMode::Store(s) = &mut self.mode {
                let entries = store_drawer_entries(s.current_target_row(), false);
                if !entries.is_empty() {
                    s.actions_open = !s.actions_open;
                    s.action_selected = 0;
                    s.remove_armed_for = None;
                }
            }
            cx.notify();
            return true;
        }
        if input.ctrl && !input.alt && !input.meta {
            match input.key.as_str() {
                "t" | "T" => {
                    if let LauncherMode::Store(s) = &mut self.mode {
                        s.scope = if input.shift {
                            s.scope.prev()
                        } else {
                            s.scope.next()
                        };
                        s.close_detail();
                        s.selected = 0;
                        s.scroll_top = 0.0;
                    }
                    self.store_browse_now(false, cx);
                    return true;
                }
                "r" | "R" if !input.shift => {
                    let opened_name = match &self.mode {
                        LauncherMode::Store(s) => s
                            .opened
                            .as_ref()
                            .filter(|r| !r.native)
                            .map(|r| r.name.clone()),
                        _ => None,
                    };
                    if let Some(name) = opened_name {
                        self.store_fetch_gallery(name, true, cx);
                    }
                    self.store_browse_now(true, cx);
                    return true;
                }
                "," if !input.shift => {
                    let is_installed = matches!(
                        &self.mode,
                        LauncherMode::Store(s)
                            if s.current_target_row().is_some_and(|r| r.installed.is_some())
                    );
                    if is_installed {
                        self.store_run_listing_action("flashrail.store.configure", false, cx);
                        return true;
                    }
                }
                "x" | "X" if input.shift => {
                    let is_installed = matches!(
                        &self.mode,
                        LauncherMode::Store(s)
                            if s.current_target_row().is_some_and(|r| r.installed.is_some())
                    );
                    if is_installed {
                        self.store_run_listing_action("flashrail.store.remove", false, cx);
                    }
                    return true;
                }
                _ => {}
            }
        }

        // 5. Detail or Browse List navigation.
        let in_detail = matches!(&self.mode, LauncherMode::Store(s) if s.opened.is_some());
        match input.key.as_str() {
            "Escape" => {
                if let LauncherMode::Store(s) = &mut self.mode {
                    if s.remove_armed_for.take().is_some() {
                        s.remove_armed_from_drawer = false;
                        cx.notify();
                        return true;
                    }
                }
                if in_detail {
                    if let LauncherMode::Store(s) = &mut self.mode {
                        s.close_detail();
                    }
                    cx.notify();
                } else if !self.query(cx).is_empty() {
                    self.field.update(cx, |f, cx| f.set_value("", window, cx));
                    self.store_query_changed(cx);
                } else {
                    self.exit_subview_to_root(window, cx);
                }
                true
            }
            "Enter" if plain => {
                if in_detail {
                    let (target, ready, busy) = match &self.mode {
                        LauncherMode::Store(s) => (s.opened.clone(), s.ready, s.working_on.is_some()),
                        _ => (None, false, false),
                    };
                    if !busy {
                        if let Some(row) = target {
                            let actionable = ready
                                && !row.native
                                && row.blocked.is_none()
                                && (row.installed.is_none()
                                    || row.installed.as_ref().is_some_and(|i| i.outdated));
                            if actionable {
                                self.store_begin_prepare(row.name, cx);
                            } else if row.installed.is_some() {
                                match self.widget_to_add(&row.name) {
                                    Some(record) => self.add_widget_to_row(record, cx),
                                    None => self.store_run_listing_action(
                                        "flashrail.store.configure",
                                        false,
                                        cx,
                                    ),
                                }
                            }
                        }
                    }
                } else {
                    let chosen = match &self.mode {
                        LauncherMode::Store(s) => s.selected_row().cloned(),
                        _ => None,
                    };
                    if let Some(row) = chosen {
                        self.store_open_detail(row, cx);
                    }
                }
                true
            }
            " " | "Space" | "space" if plain && in_detail => {
                if let LauncherMode::Store(s) = &mut self.mode {
                    if !s.gallery.is_empty() {
                        s.enlarged = Some(0);
                        s.hovered_lightbox_nav = None;
                        cx.notify();
                    }
                }
                true
            }
            "Down" | "ArrowDown" => {
                if in_detail {
                    if let LauncherMode::Store(s) = &self.mode {
                        Self::store_scroll_handle(&s.detail_scroll, DETAIL_SCROLL_STEP);
                    }
                } else if let LauncherMode::Store(s) = &mut self.mode {
                    let len = s.rows().len();
                    if len > 0 {
                        s.selected = (s.selected + 1).min(len - 1);
                        s.remove_armed_for = None;
                        s.reveal_selected();
                    }
                }
                cx.notify();
                true
            }
            "Up" | "ArrowUp" => {
                if in_detail {
                    if let LauncherMode::Store(s) = &self.mode {
                        Self::store_scroll_handle(&s.detail_scroll, -DETAIL_SCROLL_STEP);
                    }
                } else if let LauncherMode::Store(s) = &mut self.mode {
                    s.selected = s.selected.saturating_sub(1);
                    s.remove_armed_for = None;
                    s.reveal_selected();
                }
                cx.notify();
                true
            }
            "PageDown" => {
                if in_detail {
                    if let LauncherMode::Store(s) = &self.mode {
                        Self::store_scroll_handle(&s.detail_scroll, DETAIL_SCROLL_PAGE);
                    }
                } else if let LauncherMode::Store(s) = &mut self.mode {
                    let len = s.rows().len();
                    if len > 0 {
                        s.selected = (s.selected + 6).min(len - 1);
                        s.remove_armed_for = None;
                        s.reveal_selected();
                    }
                }
                cx.notify();
                true
            }
            "PageUp" => {
                if in_detail {
                    if let LauncherMode::Store(s) = &self.mode {
                        Self::store_scroll_handle(&s.detail_scroll, -DETAIL_SCROLL_PAGE);
                    }
                } else if let LauncherMode::Store(s) = &mut self.mode {
                    s.selected = s.selected.saturating_sub(6);
                    s.remove_armed_for = None;
                    s.reveal_selected();
                }
                cx.notify();
                true
            }
            _ => in_detail,
        }
    }

    pub(crate) fn render_store_header_right(
        &self,
        colours: RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (scope, updates_count, hovered_key, hide_scopes) = match &self.mode {
            LauncherMode::Store(s) => (
                s.scope,
                s.browse.as_ref().map(|b| b.updates).unwrap_or(0),
                s.hovered_key.clone(),
                s.opened.is_some() || s.deciding.is_some() || s.enlarged.is_some(),
            ),
            _ => return div().into_any_element(),
        };
        if hide_scopes {
            return div().into_any_element();
        }

        let scopes = [StoreScope::All, StoreScope::Installed, StoreScope::Updates];
        let pills: Vec<AnyElement> = scopes
            .into_iter()
            .map(|sc| {
                let active = sc == scope;
                let key = SharedString::from(format!("store-scope-{}", sc.label()));
                let hov = hovered_key.as_ref() == Some(&key);
                let label = if sc == StoreScope::Updates && updates_count > 0 {
                    format!("Updates ({updates_count})")
                } else {
                    sc.label().to_string()
                };
                div()
                    .id(key.clone())
                    .h(px(24.0))
                    .px(px(8.0))
                    .rounded(px(5.0))
                    .bg(if active {
                        scope_active_fill(&colours)
                    } else if hov {
                        colours.hover
                    } else {
                        gpui_kit::transparent_black()
                    })
                    .border_1()
                    .border_color(if active {
                        scope_active_border(&colours)
                    } else {
                        gpui_kit::transparent_black()
                    })
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .text_size(px(11.0))
                    .font_weight(if active {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if active { colours.text } else { colours.meta })
                    .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                        guard("hover store scope", || {
                            if let LauncherMode::Store(s) = &mut view.mode {
                                if *over {
                                    s.hovered_key = Some(key.clone());
                                } else if s.hovered_key.as_ref() == Some(&key) {
                                    s.hovered_key = None;
                                }
                                cx.notify();
                            }
                        })
                    }))
                    .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                        guard("click store scope", || {
                            if let LauncherMode::Store(s) = &mut view.mode {
                                s.scope = sc;
                                s.close_detail();
                                s.selected = 0;
                                s.scroll_top = 0.0;
                            }
                            view.store_browse_now(false, cx);
                        })
                    }))
                    .child(label)
                    .into_any_element()
            })
            .collect();

        div()
            .flex()
            .items_center()
            .gap(px(3.0))
            .p(px(2.0))
            .rounded(px(7.0))
            .bg(scope_track_fill(&colours))
            .border_1()
            .border_color(colours.hairline)
            .children(pills)
            .into_any_element()
    }

    fn build_store_actions_drawer(
        &self,
        target: Option<&StoreRow>,
        remove_armed: bool,
        action_selected: usize,
        hovered_action: Option<usize>,
        colours: RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let entries = store_drawer_entries(target, remove_armed);
        let red_ink = danger_ink(&colours);
        let items: Vec<AnyElement> = entries
            .into_iter()
            .enumerate()
            .map(|(idx, (id, label, keys, danger))| {
                let is_sel = idx == action_selected;
                let is_hov = hovered_action == Some(idx);
                let bg = if is_sel {
                    if danger {
                        colours.danger.opacity(if colours.light { 0.14 } else { 0.20 })
                    } else {
                        active_fill(&colours)
                    }
                } else if is_hov {
                    colours.hover
                } else {
                    gpui_kit::transparent_black()
                };
                div()
                    .id(("store-action", idx))
                    .h(px(30.0))
                    .px(px(10.0))
                    .rounded(px(6.0))
                    .bg(bg)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .cursor_pointer()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if danger { red_ink } else { colours.text })
                    .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                        guard("hover store action", || {
                            if let LauncherMode::Store(s) = &mut view.mode {
                                if *over {
                                    if s.action_selected != idx {
                                        s.remove_armed_for = None;
                                        s.remove_armed_from_drawer = false;
                                    }
                                    s.hovered_action = Some(idx);
                                    s.action_selected = idx;
                                } else if s.hovered_action == Some(idx) {
                                    s.hovered_action = None;
                                }
                                cx.notify();
                            }
                        })
                    }))
                    .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                        guard("click store action", || {
                            view.store_run_listing_action(id, true, cx);
                        })
                    }))
                    .child(label)
                    .when(!keys.is_empty(), |r| {
                        r.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(2.5))
                                .children(keys.iter().map(|k| {
                                    div()
                                        .h(px(17.0))
                                        .min_w(px(17.0))
                                        .px(px(4.0))
                                        .rounded(px(4.0))
                                        .bg(colours.chip)
                                        .border_1()
                                        .border_color(colours.hairline)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_size(px(10.0))
                                        .text_color(colours.meta)
                                        .child(*k)
                                })),
                        )
                    })
                    .into_any_element()
            })
            .collect();

        div()
            .id("store-actions-backdrop")
            .occlude()
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _: &MouseDownEvent, _, cx| {
                    guard("close store actions", || {
                        cx.stop_propagation();
                        if let LauncherMode::Store(s) = &mut view.mode {
                            s.actions_open = false;
                            s.action_selected = 0;
                            s.remove_armed_for = None;
                        }
                        cx.notify();
                    })
                }),
            )
            .child(
                div()
                    .id("store-actions-drawer")
                    .occlude()
                    .absolute()
                    .right(px(14.0))
                    .bottom(px(10.0))
                    .w(px(258.0))
                    .p(px(6.0))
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
                            guard("absorb store drawer", || cx.stop_propagation())
                        }),
                    )
                    .children(items),
            )
            .into_any_element()
    }
}

struct StoreDetailSnapshot {
    row: StoreRow,
    ready: bool,
    viewport: f32,
    gallery: Vec<String>,
    gallery_loading: bool,
    gallery_error: Option<String>,
    enlarged: Option<usize>,
    working_on: Option<String>,
    progress_text: Option<String>,
    progress_fraction: Option<f32>,
    actions_open: bool,
    action_selected: usize,
    remove_armed: bool,
    remove_armed_from_drawer: bool,
    hovered_action: Option<usize>,
    hovered_shot: Option<usize>,
    hovered_lightbox_nav: Option<i8>,
    hovered_key: Option<SharedString>,
    detail_scroll: ScrollHandle,
    gallery_scroll: ScrollHandle,
    icon_slot: Option<StoreImageSlot>,
    avatar_slot: Option<StoreImageSlot>,
    shot_slots: Vec<Option<StoreImageSlot>>,
    /// The installed widget Enter would put in the row.
    widget_to_add: Option<String>,
}

struct StoreReviewSnapshot {
    prep: Preparation,
    settled: bool,
    installing: bool,
    working_on: Option<String>,
    progress_text: Option<String>,
    progress_fraction: Option<f32>,
    review_scroll: ScrollHandle,
    icon_slot: Option<StoreImageSlot>,
}

struct StoreBrowseSnapshot {
    ready: bool,
    loading: bool,
    error: Option<String>,
    browse: Option<Browse>,
    category: Option<String>,
    selected: usize,
    scroll_top: f32,
    content_h: f32,
    list_vp: f32,
    working_on: Option<String>,
    progress_text: Option<String>,
    actions_open: bool,
    action_selected: usize,
    remove_armed_for: Option<String>,
    remove_armed_from_drawer: bool,
    hovered_action: Option<usize>,
    hovered_row: Option<usize>,
    hovered_key: Option<SharedString>,
    cat_scroll: ScrollHandle,
}

impl LauncherView {
    pub(crate) fn render_store(
        &mut self,
        viewport: f32,
        colours: RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let now = cx.background_executor().now();
        let mut need_prime_notify = false;
        let (
            ready,
            loading,
            error,
            browse,
            category,
            selected,
            scroll_top,
            content_h,
            list_vp,
            opened,
            gallery,
            gallery_loading,
            gallery_error,
            enlarged,
            deciding,
            review_settled,
            installing,
            working_on,
            progress_text,
            progress_fraction,
            actions_open,
            action_selected,
            remove_armed_for,
            remove_armed_from_drawer,
            hovered_action,
            hovered_row,
            hovered_key,
            hovered_shot,
            hovered_lightbox_nav,
            cat_scroll,
            detail_scroll,
            gallery_scroll,
            review_scroll,
        ) = {
            let LauncherMode::Store(s) = &mut self.mode else {
                return div().into_any_element();
            };
            let overhead = 32.0 + if s.ready { 0.0 } else { 32.0 };
            let vp = (viewport - overhead).max(120.0);
            s.viewport = vp;
            s.clamp_scroll();
            if s.deciding.is_some() && !s.review_scroll_primed {
                s.review_scroll_primed = true;
                need_prime_notify = true;
            } else if s.opened.is_some() && !s.detail_scroll_primed {
                s.detail_scroll_primed = true;
                need_prime_notify = true;
            } else if s.opened.is_none()
                && s.deciding.is_none()
                && !s.cat_scroll_primed
                && s.browse.as_ref().is_some_and(|b| !b.categories.is_empty())
            {
                s.cat_scroll_primed = true;
                need_prime_notify = true;
            }
            (
                s.ready,
                s.loading,
                s.error.clone(),
                s.browse.clone(),
                s.category.clone(),
                s.selected,
                s.scroll_top,
                s.content_height(),
                vp,
                s.opened.clone(),
                s.gallery.clone(),
                s.gallery_loading,
                s.gallery_error.clone(),
                s.enlarged,
                s.deciding.clone(),
                s.review_settled(now),
                s.installing,
                s.working_on.clone(),
                s.progress_text.clone(),
                s.progress_fraction,
                s.actions_open,
                s.action_selected,
                s.remove_armed_for.clone(),
                s.remove_armed_from_drawer,
                s.hovered_action,
                s.hovered_row,
                s.hovered_key.clone(),
                s.hovered_shot,
                s.hovered_lightbox_nav,
                s.cat_scroll.clone(),
                s.detail_scroll.clone(),
                s.gallery_scroll.clone(),
                s.review_scroll.clone(),
            )
        };
        if need_prime_notify {
            cx.notify();
        }

        if let Some(prep) = deciding {
            self.store_ensure_image(&prep.icon, StoreImageKind::Icon, cx);
            let icon_slot = match &self.mode {
                LauncherMode::Store(s) => s.icons.get(&prep.icon).cloned(),
                _ => None,
            };
            return self.render_store_review(
                StoreReviewSnapshot {
                    prep,
                    settled: review_settled,
                    installing,
                    working_on,
                    progress_text,
                    progress_fraction,
                    review_scroll,
                    icon_slot,
                },
                colours,
                cx,
            );
        }

        if let Some(row) = opened {
            self.store_ensure_image(&row.icon, StoreImageKind::Icon, cx);
            self.store_ensure_image(&row.author_avatar, StoreImageKind::Icon, cx);
            for url in gallery.iter().take(STORE_SHOT_CACHE_CAP) {
                self.store_ensure_image(url, StoreImageKind::Shot, cx);
            }
            let (icon_slot, avatar_slot, shot_slots) = match &self.mode {
                LauncherMode::Store(s) => (
                    s.icons.get(&row.icon).cloned(),
                    s.icons.get(&row.author_avatar).cloned(),
                    gallery
                        .iter()
                        .take(STORE_SHOT_CACHE_CAP)
                        .map(|u| s.shots.get(u).cloned())
                        .collect::<Vec<_>>(),
                ),
                _ => (None, None, Vec::new()),
            };
            let remove_armed = remove_armed_for.as_deref() == Some(row.name.as_str());
            let widget_to_add = row
                .installed
                .as_ref()
                .filter(|installed| !installed.outdated)
                .and_then(|_| self.widget_to_add(&row.name))
                .map(|record| record.title);
            return self.render_store_detail(
                StoreDetailSnapshot {
                    row,
                    ready,
                    viewport,
                    gallery,
                    gallery_loading,
                    gallery_error,
                    enlarged,
                    working_on,
                    progress_text,
                    progress_fraction,
                    actions_open,
                    action_selected,
                    remove_armed,
                    remove_armed_from_drawer,
                    hovered_action,
                    hovered_shot,
                    hovered_lightbox_nav,
                    hovered_key,
                    detail_scroll,
                    gallery_scroll,
                    icon_slot,
                    avatar_slot,
                    shot_slots,
                    widget_to_add,
                },
                colours,
                cx,
            );
        }

        self.render_store_browse(
            StoreBrowseSnapshot {
                ready,
                loading,
                error,
                browse,
                category,
                selected,
                scroll_top,
                content_h,
                list_vp,
                working_on,
                progress_text,
                actions_open,
                action_selected,
                remove_armed_for,
                remove_armed_from_drawer,
                hovered_action,
                hovered_row,
                hovered_key,
                cat_scroll,
            },
            colours,
            cx,
        )
    }

    #[inline(never)]
    fn render_store_browse(
        &mut self,
        snap: StoreBrowseSnapshot,
        colours: RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let StoreBrowseSnapshot {
            ready,
            loading,
            error,
            browse,
            category,
            selected,
            scroll_top,
            content_h,
            list_vp,
            working_on,
            progress_text,
            actions_open,
            action_selected,
            remove_armed_for,
            remove_armed_from_drawer,
            hovered_action,
            hovered_row,
            hovered_key,
            cat_scroll,
        } = snap;

        let categories = browse
            .as_ref()
            .map(|b| b.categories.clone())
            .unwrap_or_default();
        let rows = browse.as_ref().map(|b| b.rows.clone()).unwrap_or_default();
        let red_ink = danger_ink(&colours);

        let mut cat_pills: Vec<AnyElement> = Vec::new();
        let all_active = category.is_none();
        let all_key = SharedString::from("store-cat-all");
        let all_hov = hovered_key.as_ref() == Some(&all_key);
        cat_pills.push(
            div()
                .id(all_key.clone())
                .flex_none()
                .h(px(22.0))
                .px(px(8.0))
                .rounded(px(6.0))
                .bg(if all_active {
                    active_fill(&colours)
                } else if all_hov {
                    colours.hover
                } else {
                    gpui_kit::transparent_black()
                })
                .border_1()
                .border_color(if all_active {
                    active_border(&colours)
                } else {
                    gpui_kit::transparent_black()
                })
                .flex()
                .items_center()
                .cursor_pointer()
                .text_size(px(11.0))
                .font_weight(if all_active {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .text_color(if all_active { colours.text } else { colours.meta })
                .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                    guard("hover store cat all", || {
                        if let LauncherMode::Store(s) = &mut view.mode {
                            if *over {
                                s.hovered_key = Some(all_key.clone());
                            } else if s.hovered_key.as_ref() == Some(&all_key) {
                                s.hovered_key = None;
                            }
                            cx.notify();
                        }
                    })
                }))
                .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                    guard("store cat all", || {
                        if let LauncherMode::Store(s) = &mut view.mode {
                            s.category = None;
                            s.selected = 0;
                            s.scroll_top = 0.0;
                            s.actions_open = false;
                            s.action_selected = 0;
                            s.remove_armed_for = None;
                        }
                        view.store_browse_now(false, cx);
                    })
                }))
                .child("Any category")
                .into_any_element(),
        );

        for (i, cat) in categories.iter().enumerate() {
            let active = category.as_deref() == Some(cat.name.as_str());
            let name = cat.name.clone();
            let key = SharedString::from(format!("store-cat-{i}"));
            let hov = hovered_key.as_ref() == Some(&key);
            cat_pills.push(
                div()
                    .id(key.clone())
                    .flex_none()
                    .h(px(22.0))
                    .px(px(8.0))
                    .rounded(px(6.0))
                    .bg(if active {
                        active_fill(&colours)
                    } else if hov {
                        colours.hover
                    } else {
                        gpui_kit::transparent_black()
                    })
                    .border_1()
                    .border_color(if active {
                        active_border(&colours)
                    } else {
                        gpui_kit::transparent_black()
                    })
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .text_size(px(11.0))
                    .font_weight(if active {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if active { colours.text } else { colours.meta })
                    .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                        guard("hover store cat", || {
                            if let LauncherMode::Store(s) = &mut view.mode {
                                if *over {
                                    s.hovered_key = Some(key.clone());
                                } else if s.hovered_key.as_ref() == Some(&key) {
                                    s.hovered_key = None;
                                }
                                cx.notify();
                            }
                        })
                    }))
                    .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                        guard("store cat select", || {
                            if let LauncherMode::Store(s) = &mut view.mode {
                                s.category = Some(name.clone());
                                s.selected = 0;
                                s.scroll_top = 0.0;
                                s.actions_open = false;
                                s.action_selected = 0;
                                s.remove_armed_for = None;
                            }
                            view.store_browse_now(false, cx);
                        })
                    }))
                    .child(cat.name.clone())
                    .into_any_element(),
            );
        }

        let cat_max_x = f32::from(cat_scroll.max_offset().x).max(0.0);
        let cat_cur_x = (-f32::from(cat_scroll.offset().x)).clamp(0.0, cat_max_x);
        let cat_right_fade = (cat_max_x > 1.0 && cat_cur_x < cat_max_x - 1.0).then(|| {
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .right_0()
                .w(px(28.0))
                .bg(linear_gradient(
                    90.0,
                    linear_color_stop(colours.fade.opacity(0.0), 0.0),
                    linear_color_stop(colours.fade, 1.0),
                ))
        });

        let cat_bar = div()
            .relative()
            .h(px(32.0))
            .w_full()
            .flex_none()
            .border_b_1()
            .border_color(colours.hairline)
            .overflow_hidden()
            .child(
                div()
                    .id("store-cat-bar")
                    .size_full()
                    .px(px(16.0))
                    .overflow_x_scroll()
                    .restrict_scroll_to_axis()
                    .track_scroll(&cat_scroll)
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .on_scroll(cx.listener(|view, event: &ScrollEvent, _, cx| {
                        guard("scroll store categories", || {
                            let delta = event.delta.pixel_delta(px(40.0));
                            let dx = f32::from(delta.x);
                            let dy = f32::from(delta.y);
                            if let LauncherMode::Store(s) = &view.mode {
                                let max_x = f32::from(s.cat_scroll.max_offset().x).max(0.0);
                                if max_x > 1.0 {
                                    if dx.abs() > dy.abs() && dx.abs() > 0.5 {
                                        cx.stop_propagation();
                                        cx.notify();
                                    } else if dy.abs() > 0.01 {
                                        let cur_x = f32::from(s.cat_scroll.offset().x);
                                        let next_x = (cur_x + dy).clamp(-max_x, 0.0);
                                        if (next_x - cur_x).abs() > 0.5 {
                                            s.cat_scroll.set_offset(point(px(next_x), px(0.0)));
                                            cx.stop_propagation();
                                            cx.notify();
                                        }
                                    }
                                }
                            }
                        })
                    }))
                    .children(cat_pills),
            )
            .children(cat_right_fade);

        let first_idx = ((scroll_top - LIST_PAD_Y).max(0.0) / ROW_STRIDE).floor() as usize;
        let visible_count = (list_vp / ROW_STRIDE).ceil() as usize + 3;
        let last_idx = (first_idx + visible_count).min(rows.len());
        let prefetch_end = (last_idx + 2).min(rows.len());
        let top_spacer = first_idx as f32 * ROW_STRIDE;

        for row in &rows[first_idx..prefetch_end] {
            self.store_ensure_image(&row.icon, StoreImageKind::Icon, cx);
            self.store_ensure_image(&row.author_avatar, StoreImageKind::Icon, cx);
        }
        let visible_slots: Vec<(Option<StoreImageSlot>, Option<StoreImageSlot>)> = match &self.mode
        {
            LauncherMode::Store(s) => rows[first_idx..last_idx]
                .iter()
                .map(|r| {
                    (
                        s.icons.get(&r.icon).cloned(),
                        s.icons.get(&r.author_avatar).cloned(),
                    )
                })
                .collect(),
            _ => Vec::new(),
        };

        let mut row_els: Vec<AnyElement> = Vec::with_capacity(last_idx.saturating_sub(first_idx));
        for (rel, idx) in (first_idx..last_idx).enumerate() {
            let row = &rows[idx];
            let (icon_slot, avatar_slot) = visible_slots
                .get(rel)
                .cloned()
                .unwrap_or((None, None));
            let is_sel = idx == selected;
            let is_hov = hovered_row == Some(idx);
            let is_working = working_on.as_deref() == Some(row.name.as_str());
            let bg = if is_sel {
                active_fill(&colours)
            } else if is_hov {
                colours.hover
            } else {
                gpui_kit::transparent_black()
            };
            let border = if is_sel {
                active_border(&colours)
            } else {
                gpui_kit::transparent_black()
            };

            let status_pill: Option<AnyElement> = if row.blocked.is_some() {
                Some(
                    div()
                        .h(px(20.0))
                        .px(px(7.0))
                        .rounded(px(5.0))
                        .bg(colours.danger.opacity(if colours.light { 0.12 } else { 0.18 }))
                        .border_1()
                        .border_color(colours.danger.opacity(0.32))
                        .flex()
                        .items_center()
                        .text_size(px(10.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(red_ink)
                        .child("macOS only")
                        .into_any_element(),
                )
            } else if let Some(inst) = &row.installed {
                if inst.outdated {
                    let pill = if let Some(sp) = colours.spectral {
                        div()
                            .h(px(20.0))
                            .px(px(7.0))
                            .rounded(px(5.0))
                            .bg(sp.elevated)
                            .border_1()
                            .border_color(colours.hairline_strong)
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .child(div().size(px(5.0)).rounded_full().bg(sp.light))
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(colours.text)
                                    .child("Update"),
                            )
                            .into_any_element()
                    } else {
                        div()
                            .h(px(20.0))
                            .px(px(7.0))
                            .rounded(px(5.0))
                            .bg(colours.info_fill_strong)
                            .border_1()
                            .border_color(colours.info_rim)
                            .flex()
                            .items_center()
                            .text_size(px(10.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(colours.info)
                            .child("Update")
                            .into_any_element()
                    };
                    Some(pill)
                } else {
                    Some(
                        div()
                            .h(px(20.0))
                            .px(px(7.0))
                            .rounded(px(5.0))
                            .bg(subtle_surface(&colours))
                            .border_1()
                            .border_color(colours.hairline)
                            .flex()
                            .items_center()
                            .text_size(px(10.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(colours.meta)
                            .child("Installed")
                            .into_any_element(),
                    )
                }
            } else if row.native {
                Some(
                    div()
                        .h(px(20.0))
                        .px(px(7.0))
                        .rounded(px(5.0))
                        .bg(subtle_surface(&colours))
                        .border_1()
                        .border_color(colours.hairline)
                        .flex()
                        .items_center()
                        .text_size(px(10.5))
                        .text_color(colours.meta)
                        .child("Built here")
                        .into_any_element(),
                )
            } else {
                None
            };

            let cat_mark = if !row.mark.is_empty() {
                render_phosphor_mark(row.mark, 13.0, colours.meta, colours.light, &mut self.icons)
            } else {
                None
            };
            let author_label = if row.author_name.is_empty() {
                row.author.as_str()
            } else {
                row.author_name.as_str()
            };
            let author_avatar_el = (!author_label.is_empty())
                .then(|| render_store_avatar(avatar_slot.as_ref(), author_label, 18.0, &colours));
            let installs_text = (!row.native && row.downloads > 0)
                .then(|| format_installs(row.downloads))
                .unwrap_or_default();

            let row_for_click = row.clone();
            row_els.push(
                div()
                    .id(("store-row", idx))
                    .h(px(ROW_HEIGHT))
                    .w_full()
                    .px(px(8.0))
                    .rounded(px(8.0))
                    .bg(bg)
                    .border_1()
                    .border_color(border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .cursor_pointer()
                    .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                        guard("hover store row", || {
                            if let LauncherMode::Store(s) = &mut view.mode {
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
                            guard("click store row", || {
                                if let LauncherMode::Store(s) = &mut view.mode {
                                    s.selected = idx;
                                    s.remove_armed_for = None;
                                }
                                if event.click_count >= 2 {
                                    view.store_open_detail(row_for_click.clone(), cx);
                                } else {
                                    cx.notify();
                                }
                            })
                        }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(render_store_icon(
                                icon_slot.as_ref(),
                                &row.title,
                                32.0,
                                8.0,
                                13.0,
                                &colours,
                            ))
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
                                            .text_color(colours.text)
                                            .truncate()
                                            .child(row.title.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(if is_working {
                                                colours.info
                                            } else {
                                                colours.meta
                                            })
                                            .truncate()
                                            .child(if is_working {
                                                progress_text
                                                    .clone()
                                                    .unwrap_or_else(|| "Working...".to_string())
                                            } else {
                                                row.description.clone()
                                            }),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .children(status_pill)
                            .child(
                                div()
                                    .w(px(16.0))
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .children(cat_mark),
                            )
                            .child(
                                div()
                                    .w(px(46.0))
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .justify_end()
                                    .text_size(px(11.0))
                                    .text_color(colours.meta)
                                    .child(installs_text),
                            )
                            .child(
                                div()
                                    .w(px(18.0))
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .children(author_avatar_el),
                            ),
                    )
                    .into_any_element(),
            );
        }

        let empty_msg = if let Some(err) = error.clone() {
            err
        } else if loading {
            "Reading the extension store...".to_string()
        } else {
            "No matching extensions found.".to_string()
        };

        let selected_row_ref = rows.get(selected);
        let has_drawer_actions = !store_drawer_entries(selected_row_ref, false).is_empty();
        let remove_armed = selected_row_ref
            .is_some_and(|r| remove_armed_for.as_deref() == Some(r.name.as_str()));
        let drawer = (actions_open && has_drawer_actions).then(|| {
            self.build_store_actions_drawer(
                selected_row_ref,
                remove_armed,
                action_selected,
                hovered_action,
                colours,
                cx,
            )
        });

        let hidden_key = SharedString::from("store-hidden-settings");
        let hidden_hov = hovered_key.as_ref() == Some(&hidden_key);
        let armed_browse_prompt = remove_armed
            .then(|| selected_row_ref.map(|r| remove_armed_prompt(&r.title, remove_armed_from_drawer)))
            .flatten();
        let left_summary: AnyElement = if let Some(prompt) = armed_browse_prompt {
            div()
                .min_w_0()
                .text_size(px(11.5))
                .text_color(red_ink)
                .truncate()
                .child(prompt)
                .into_any_element()
        } else if !self.status.is_empty() {
            div()
                .min_w_0()
                .text_size(px(11.5))
                .text_color(colours.text)
                .truncate()
                .child(self.status.clone())
                .into_any_element()
        } else if let Some(err) = error {
            div()
                .min_w_0()
                .text_size(px(11.5))
                .text_color(red_ink)
                .truncate()
                .child(err)
                .into_any_element()
        } else if let Some(b) = &browse {
            let count_text = format!("{} of {} extensions", b.matched, b.total);
            let hidden = b.hidden;
            div()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(4.0))
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(colours.meta)
                        .truncate()
                        .child(count_text),
                )
                .when(hidden > 0, |row_el| {
                    row_el
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(11.5))
                                .text_color(colours.meta)
                                .child("·"),
                        )
                        .child(
                            div()
                                .id(hidden_key.clone())
                                .flex_none()
                                .px(px(4.0))
                                .py(px(1.0))
                                .rounded(px(4.0))
                                .bg(if hidden_hov {
                                    colours.hover
                                } else {
                                    gpui_kit::transparent_black()
                                })
                                .cursor_pointer()
                                .text_size(px(11.5))
                                .text_color(if hidden_hov {
                                    colours.text
                                } else {
                                    colours.meta
                                })
                                .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                                    guard("hover store hidden count", || {
                                        if let LauncherMode::Store(s) = &mut view.mode {
                                            if *over {
                                                s.hovered_key = Some(hidden_key.clone());
                                            } else if s.hovered_key.as_ref() == Some(&hidden_key) {
                                                s.hovered_key = None;
                                            }
                                            cx.notify();
                                        }
                                    })
                                }))
                                .on_click(cx.listener(|view, _: &ClickEvent, _, _| {
                                    guard("open hidden extensions setting", || {
                                        view.brain.open_settings(Some("extensions".to_string()));
                                    })
                                }))
                                .child(format!("{hidden} hidden")),
                        )
                })
                .into_any_element()
        } else {
            div()
                .min_w_0()
                .text_size(px(11.5))
                .text_color(colours.meta)
                .truncate()
                .child("Extension Store")
                .into_any_element()
        };

        let scrollbar = (content_h > list_vp + 1.0).then(|| {
            let track_h = (list_vp - 12.0).max(20.0);
            let thumb_h = ((list_vp / content_h) * track_h).clamp(24.0, track_h);
            let max_scroll = (content_h - list_vp).max(1.0);
            let thumb_y = 6.0 + (scroll_top / max_scroll) * (track_h - thumb_h);
            div()
                .absolute()
                .right(px(3.0))
                .top(px(thumb_y))
                .w(px(3.5))
                .h(px(thumb_h))
                .rounded(px(2.0))
                .bg(colours.thumb)
        });

        let body = div()
            .id("store-list-viewport")
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .on_scroll(cx.listener(|view, event: &ScrollEvent, _, cx| {
                guard("scroll store list", || {
                    let delta = f32::from(event.delta.pixel_delta(px(40.0)).y);
                    if let LauncherMode::Store(s) = &mut view.mode {
                        s.scroll_top -= delta;
                        s.clamp_scroll();
                    }
                    cx.notify();
                })
            }))
            .child(if rows.is_empty() {
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .px(px(24.0))
                    .text_size(px(13.0))
                    .text_color(colours.meta)
                    .child(empty_msg)
                    .into_any_element()
            } else {
                div()
                    .w_full()
                    .px(px(LIST_PAD_X))
                    .pt(px(LIST_PAD_Y + top_spacer))
                    .pb(px(LIST_PAD_Y))
                    .mt(px(-scroll_top))
                    .flex()
                    .flex_col()
                    .gap(px(ROW_GAP))
                    .children(row_els)
                    .into_any_element()
            })
            .children(scrollbar)
            .children(drawer);

        let actions_caps = footer::keycaps(&footer::actions_chord(&self.keys.navigation));
        let browse_right: AnyElement = if actions_open && has_drawer_actions {
            let run_idx = action_selected;
            let run_action_id = store_drawer_entries(selected_row_ref, remove_armed)
                .get(run_idx)
                .map(|(id, _, _, _)| *id);
            div()
                .flex()
                .items_center()
                .gap(px(12.0))
                .flex_none()
                .when_some(run_action_id, |r, aid| {
                    r.child(
                        div()
                            .id("store-actions-run-btn")
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .cursor_pointer()
                            .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                                guard("click run store action", || {
                                    view.store_run_listing_action(aid, true, cx);
                                })
                            }))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(colours.text)
                                    .child("Run"),
                            )
                            .children(chord_caps(&["Enter".to_string()], colours, CapSeat::Foot)),
                    )
                })
                .child(
                    div()
                        .id("store-actions-close-btn")
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .cursor_pointer()
                        .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                            guard("click close store actions", || {
                                if let LauncherMode::Store(s) = &mut view.mode {
                                    s.actions_open = false;
                                    s.action_selected = 0;
                                    s.remove_armed_for = None;
                                }
                                cx.notify();
                            })
                        }))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(colours.meta)
                                .child("Close"),
                        )
                        .children(chord_caps(&["Esc".to_string()], colours, CapSeat::Foot)),
                )
                .into_any_element()
        } else {
            let open_row = selected_row_ref.cloned();
            div()
                .flex()
                .items_center()
                .gap(px(12.0))
                .flex_none()
                .when_some(open_row, |r, chosen| {
                    r.child(
                        div()
                            .id("store-browse-open-btn")
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .cursor_pointer()
                            .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                                guard("click open store detail", || {
                                    view.store_open_detail(chosen.clone(), cx);
                                })
                            }))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(colours.text)
                                    .child("Open"),
                            )
                            .children(chord_caps(&["Enter".to_string()], colours, CapSeat::Foot)),
                    )
                })
                .when(has_drawer_actions, |r| {
                    r.child(
                        div()
                            .id("store-actions-btn")
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .cursor_pointer()
                            .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                                guard("click store actions btn", || {
                                    if let LauncherMode::Store(s) = &mut view.mode {
                                        let entries =
                                            store_drawer_entries(s.current_target_row(), false);
                                        if !entries.is_empty() {
                                            s.actions_open = !s.actions_open;
                                            s.action_selected = 0;
                                            s.remove_armed_for = None;
                                        }
                                    }
                                    cx.notify();
                                })
                            }))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(colours.meta)
                                    .child("Actions"),
                            )
                            .children(chord_caps(&actions_caps, colours, CapSeat::Foot)),
                    )
                })
                .into_any_element()
        };

        let chin = foot::spacer(foot::split_row(
            &colours,
            ("store-foot", "store-keys"),
            left_summary,
            browse_right,
        ));

        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .when(!ready, |col| {
                col.child(
                    div()
                        .w_full()
                        .px(px(16.0))
                        .py(px(7.0))
                        .bg(colours.info_fill)
                        .border_b_1()
                        .border_color(colours.info_rim)
                        .text_size(px(11.5))
                        .text_color(colours.info)
                        .child("Node.js is required to build and install extensions from the Store."),
                )
            })
            .child(cat_bar)
            .child(body)
            .child(chin)
            .into_any_element()
    }

    #[inline(never)]
    fn render_store_detail(
        &mut self,
        snap: StoreDetailSnapshot,
        colours: RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let lightbox = snap
            .enlarged
            .and_then(|idx| self.render_store_lightbox(&snap, idx, colours, cx));
        let has_drawer_actions = !store_drawer_entries(Some(&snap.row), false).is_empty();
        let detail_drawer = (snap.actions_open && snap.enlarged.is_none() && has_drawer_actions)
            .then(|| {
                self.build_store_actions_drawer(
                    Some(&snap.row),
                    snap.remove_armed,
                    snap.action_selected,
                    snap.hovered_action,
                    colours,
                    cx,
                )
            });
        let gallery_section = self.render_store_gallery(&snap, colours, cx);
        let body_scroll = self.render_store_detail_body(&snap, gallery_section, colours, cx);
        let (detail_fade, detail_thumb) = if snap.enlarged.is_none() {
            render_scroll_overlay(&snap.detail_scroll, &colours)
        } else {
            (None, None)
        };
        let body = div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .child(body_scroll)
            .children(detail_fade)
            .children(detail_thumb)
            .children(detail_drawer)
            .children(lightbox);
        let chin = if let Some(idx) = snap.enlarged {
            self.render_store_lightbox_chin(&snap, idx, colours, cx)
        } else {
            self.render_store_detail_chin(&snap, has_drawer_actions, colours, cx)
        };
        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .child(body)
            .child(chin)
            .into_any_element()
    }

    #[inline(never)]
    fn render_store_lightbox(
        &mut self,
        snap: &StoreDetailSnapshot,
        idx: usize,
        colours: RowColours,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let url = snap.gallery.get(idx)?;
        let total = snap.gallery.len();
        let slot = snap.shot_slots.get(idx).and_then(|s| s.as_ref());
        let max_w = if total > 1 { 612.0 } else { 696.0 };
        let max_h = (snap.viewport - 40.0).max(160.0);
        let lb = lightbox_palette(&colours);
        let retry_url = url.clone();

        let stage_content: AnyElement = match slot {
            Some(StoreImageSlot::Loaded { image, dims }) => {
                let (dw, dh) = fit_lightbox_dims(*dims, max_w, max_h);
                div()
                    .w(px(dw))
                    .h(px(dh))
                    .rounded(px(10.0))
                    .overflow_hidden()
                    .border_1()
                    .border_color(lb.stage_border)
                    .bg(lb.stage_bg)
                    .child(
                        img(image.clone())
                            .size_full()
                            .rounded(px(9.0))
                            .object_fit(ObjectFit::Contain),
                    )
                    .into_any_element()
            }
            Some(StoreImageSlot::Missing) | Some(StoreImageSlot::TransientFail { .. }) => {
                let reason_line = match slot {
                    Some(StoreImageSlot::TransientFail { reason, .. }) if !reason.is_empty() => {
                        Some(reason.clone())
                    }
                    Some(StoreImageSlot::Missing) => {
                        Some("Image was unavailable or unsupported.".to_string())
                    }
                    _ => None,
                };
                div()
                    .max_w(px(360.0))
                    .px(px(18.0))
                    .py(px(14.0))
                    .rounded(px(10.0))
                    .bg(lb.card_bg)
                    .border_1()
                    .border_color(lb.card_border)
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(8.0))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|_, _: &MouseDownEvent, _, cx| {
                            guard("absorb lightbox error card", || cx.stop_propagation())
                        }),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(lb.card_text)
                            .child(format!("Could not load screenshot {}", idx + 1)),
                    )
                    .when_some(reason_line, |card, why| {
                        card.child(
                            div()
                                .text_size(px(11.0))
                                .text_color(lb.card_meta)
                                .child(why),
                        )
                    })
                    .child(
                        div()
                            .id("store-lightbox-retry")
                            .h(px(26.0))
                            .px(px(12.0))
                            .rounded(px(6.0))
                            .bg(lb.card_btn_bg)
                            .border_1()
                            .border_color(lb.card_btn_border)
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(lb.card_text)
                            .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                                guard("retry store shot", || {
                                    view.store_retry_shot(&retry_url, cx);
                                    cx.notify();
                                })
                            }))
                            .child("Try again"),
                    )
                    .into_any_element()
            }
            Some(StoreImageSlot::Pending) | None => div()
                .px(px(16.0))
                .py(px(10.0))
                .rounded(px(8.0))
                .bg(lb.card_bg)
                .border_1()
                .border_color(lb.card_border)
                .text_size(px(12.0))
                .text_color(lb.card_text)
                .child("Loading screenshot...")
                .into_any_element(),
        };

        let prev_btn = (total > 1).then(|| {
            let hov = snap.hovered_lightbox_nav == Some(-1);
            let chevron =
                render_phosphor_mark("caret-left", 15.0, lb.nav_ink, false, &mut self.icons);
            div()
                .id("store-lightbox-prev")
                .absolute()
                .left(px(0.0))
                .size(px(32.0))
                .rounded_full()
                .bg(if hov { lb.nav_hover } else { lb.nav_bg })
                .border_1()
                .border_color(if hov {
                    lb.nav_border_hover
                } else {
                    lb.nav_border
                })
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .on_hover(cx.listener(|view, over: &bool, _, cx| {
                    guard("hover lightbox prev", || {
                        if let LauncherMode::Store(s) = &mut view.mode {
                            if *over {
                                s.hovered_lightbox_nav = Some(-1);
                            } else if s.hovered_lightbox_nav == Some(-1) {
                                s.hovered_lightbox_nav = None;
                            }
                            cx.notify();
                        }
                    })
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _: &MouseDownEvent, _, cx| {
                        guard("lightbox prev", || {
                            cx.stop_propagation();
                            if let LauncherMode::Store(s) = &mut view.mode {
                                if let Some(cur) = s.enlarged {
                                    if !s.gallery.is_empty() {
                                        s.enlarged =
                                            Some((cur + s.gallery.len() - 1) % s.gallery.len());
                                    }
                                }
                            }
                            cx.notify();
                        })
                    }),
                )
                .children(chevron)
        });

        let next_btn = (total > 1).then(|| {
            let hov = snap.hovered_lightbox_nav == Some(1);
            let chevron =
                render_phosphor_mark("caret-right", 15.0, lb.nav_ink, false, &mut self.icons);
            div()
                .id("store-lightbox-next")
                .absolute()
                .right(px(0.0))
                .size(px(32.0))
                .rounded_full()
                .bg(if hov { lb.nav_hover } else { lb.nav_bg })
                .border_1()
                .border_color(if hov {
                    lb.nav_border_hover
                } else {
                    lb.nav_border
                })
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .on_hover(cx.listener(|view, over: &bool, _, cx| {
                    guard("hover lightbox next", || {
                        if let LauncherMode::Store(s) = &mut view.mode {
                            if *over {
                                s.hovered_lightbox_nav = Some(1);
                            } else if s.hovered_lightbox_nav == Some(1) {
                                s.hovered_lightbox_nav = None;
                            }
                            cx.notify();
                        }
                    })
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _: &MouseDownEvent, _, cx| {
                        guard("lightbox next", || {
                            cx.stop_propagation();
                            if let LauncherMode::Store(s) = &mut view.mode {
                                if let Some(cur) = s.enlarged {
                                    if !s.gallery.is_empty() {
                                        s.enlarged = Some((cur + 1) % s.gallery.len());
                                    }
                                }
                            }
                            cx.notify();
                        })
                    }),
                )
                .children(chevron)
        });

        Some(
            div()
                .id("store-lightbox")
                .occlude()
                .absolute()
                .inset_0()
                .p(px(16.0))
                .bg(lb.scrim)
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _: &MouseDownEvent, _, cx| {
                        guard("close store lightbox", || {
                            cx.stop_propagation();
                            if let LauncherMode::Store(s) = &mut view.mode {
                                s.enlarged = None;
                                s.hovered_lightbox_nav = None;
                            }
                            cx.notify();
                        })
                    }),
                )
                .child(
                    div()
                        .relative()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(stage_content)
                        .children(prev_btn)
                        .children(next_btn),
                )
                .into_any_element(),
        )
    }

    #[inline(never)]
    fn render_store_gallery(
        &mut self,
        snap: &StoreDetailSnapshot,
        colours: RowColours,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if let Some(err) = &snap.gallery_error {
            let retry_name = snap.row.name.clone();
            return Some(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(colours.meta)
                            .child("Screenshots"),
                    )
                    .child(
                        div()
                            .w_full()
                            .p(px(12.0))
                            .rounded(px(8.0))
                            .bg(subtle_surface(&colours))
                            .border_1()
                            .border_color(colours.hairline)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(colours.text)
                                            .child("Could not load screenshots"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(colours.meta)
                                            .truncate()
                                            .child(err.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .id("store-gallery-retry")
                                    .flex_none()
                                    .h(px(26.0))
                                    .px(px(10.0))
                                    .rounded(px(6.0))
                                    .bg(subtle_surface(&colours))
                                    .border_1()
                                    .border_color(colours.hairline_strong)
                                    .flex()
                                    .items_center()
                                    .cursor_pointer()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(colours.text)
                                    .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                                        guard("retry store gallery", || {
                                            view.store_fetch_gallery(retry_name.clone(), true, cx);
                                        })
                                    }))
                                    .child("Try again"),
                            ),
                    )
                    .into_any_element(),
            );
        }
        if snap.gallery_loading && snap.gallery.is_empty() {
            return Some(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(colours.meta)
                            .child("Screenshots"),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(SHOT_THUMB_H))
                            .rounded(px(8.0))
                            .bg(subtle_surface(&colours))
                            .border_1()
                            .border_color(colours.hairline)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(11.5))
                            .text_color(colours.meta)
                            .child("Loading screenshots..."),
                    )
                    .into_any_element(),
            );
        }
        if snap.gallery.is_empty() {
            return None;
        }

        let pair_layout = snap.gallery.len() == 2;
        let thumb_h = if pair_layout {
            SHOT_THUMB_PAIR_H
        } else {
            SHOT_THUMB_H
        };
        let detail_w = f32::from(snap.detail_scroll.bounds().size.width);
        let pair_inner_w = if detail_w > 120.0 {
            ((detail_w - 32.0 - 10.0) * 0.5 - 2.0).max(120.0)
        } else {
            311.0
        };
        let shot_els: Vec<AnyElement> = snap
            .gallery
            .iter()
            .take(STORE_SHOT_CACHE_CAP)
            .enumerate()
            .map(|(idx, url)| {
                let slot = snap.shot_slots.get(idx).and_then(|s| s.as_ref());
                let is_hov = snap.hovered_shot == Some(idx);
                let shot_url = url.clone();
                let is_failed = matches!(
                    slot,
                    Some(StoreImageSlot::Missing) | Some(StoreImageSlot::TransientFail { .. })
                );
                let border_col = if is_hov {
                    active_border(&colours)
                } else {
                    colours.hairline
                };
                let inner_h = (thumb_h - 2.0).max(32.0);
                let inner: AnyElement = match slot {
                    Some(StoreImageSlot::Loaded { image, dims }) => {
                        if pair_layout && dims.0 >= dims.1 {
                            img(image.clone())
                                .w(px(pair_inner_w))
                                .h(px(inner_h))
                                .aspect_ratio(pair_inner_w / inner_h)
                                .rounded(px(7.0))
                                .object_fit(ObjectFit::Cover)
                                .into_any_element()
                        } else {
                            let max_w = if pair_layout {
                                pair_inner_w
                            } else {
                                SHOT_THUMB_W - 2.0
                            };
                            let (dw, dh) = fit_lightbox_dims(*dims, max_w, inner_h);
                            img(image.clone())
                                .w(px(dw))
                                .h(px(dh))
                                .aspect_ratio(dw / dh)
                                .rounded(px(7.0))
                                .object_fit(ObjectFit::Contain)
                                .into_any_element()
                        }
                    }
                    Some(StoreImageSlot::Missing)
                    | Some(StoreImageSlot::TransientFail { .. }) => div()
                        .size_full()
                        .px(px(12.0))
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(colours.meta)
                                .child(format!("Screenshot {} unavailable", idx + 1)),
                        )
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(colours.meta)
                                .child("Click to retry"),
                        )
                        .into_any_element(),
                    Some(StoreImageSlot::Pending) | None => div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(11.5))
                        .text_color(colours.meta)
                        .child("Loading preview...")
                        .into_any_element(),
                };

                let base = div()
                    .id(("store-shot", idx))
                    .debug_selector(move || format!("store-shot-{idx}"))
                    .relative()
                    .h(px(thumb_h))
                    .rounded(px(8.0))
                    .overflow_hidden()
                    .bg(subtle_surface(&colours))
                    .border_1()
                    .border_color(border_col)
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                        guard("hover store shot", || {
                            if let LauncherMode::Store(s) = &mut view.mode {
                                if *over {
                                    s.hovered_shot = Some(idx);
                                } else if s.hovered_shot == Some(idx) {
                                    s.hovered_shot = None;
                                }
                                cx.notify();
                            }
                        })
                    }))
                    .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                        guard("open store shot", || {
                            if is_failed {
                                view.store_retry_shot(&shot_url, cx);
                                cx.notify();
                                return;
                            }
                            if let LauncherMode::Store(s) = &mut view.mode {
                                s.enlarged = Some(idx);
                                s.hovered_lightbox_nav = None;
                            }
                            cx.notify();
                        })
                    }))
                    .child(inner);
                if pair_layout {
                    base.flex_1().min_w_0().into_any_element()
                } else {
                    base.flex_none().w(px(SHOT_THUMB_W)).into_any_element()
                }
            })
            .collect();

        let shot_count = shot_els.len();
        let step_controls = (shot_count > 2).then(|| {
            let prev_key = SharedString::from("store-gallery-prev");
            let next_key = SharedString::from("store-gallery-next");
            let prev_hov = snap.hovered_key.as_ref() == Some(&prev_key);
            let next_hov = snap.hovered_key.as_ref() == Some(&next_key);
            let prev_icon = render_phosphor_mark(
                "caret-left",
                12.0,
                if prev_hov { colours.text } else { colours.meta },
                colours.light,
                &mut self.icons,
            );
            let next_icon = render_phosphor_mark(
                "caret-right",
                12.0,
                if next_hov { colours.text } else { colours.meta },
                colours.light,
                &mut self.icons,
            );
            div()
                .flex()
                .items_center()
                .gap(px(4.0))
                .child(
                    div()
                        .id(prev_key.clone())
                        .size(px(20.0))
                        .rounded(px(5.0))
                        .bg(if prev_hov {
                            colours.hover
                        } else {
                            subtle_surface(&colours)
                        })
                        .border_1()
                        .border_color(colours.hairline)
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                            guard("hover gallery prev", || {
                                if let LauncherMode::Store(s) = &mut view.mode {
                                    if *over {
                                        s.hovered_key = Some(prev_key.clone());
                                    } else if s.hovered_key.as_ref() == Some(&prev_key) {
                                        s.hovered_key = None;
                                    }
                                    cx.notify();
                                }
                            })
                        }))
                        .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                            guard("step gallery prev", || {
                                if let LauncherMode::Store(s) = &view.mode {
                                    let max_x = f32::from(s.gallery_scroll.max_offset().x).max(0.0);
                                    let cur_x = f32::from(s.gallery_scroll.offset().x);
                                    let next_x = (cur_x + GALLERY_STEP_PX).clamp(-max_x, 0.0);
                                    s.gallery_scroll.set_offset(point(px(next_x), px(0.0)));
                                    cx.notify();
                                }
                            })
                        }))
                        .children(prev_icon),
                )
                .child(
                    div()
                        .id(next_key.clone())
                        .size(px(20.0))
                        .rounded(px(5.0))
                        .bg(if next_hov {
                            colours.hover
                        } else {
                            subtle_surface(&colours)
                        })
                        .border_1()
                        .border_color(colours.hairline)
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                            guard("hover gallery next", || {
                                if let LauncherMode::Store(s) = &mut view.mode {
                                    if *over {
                                        s.hovered_key = Some(next_key.clone());
                                    } else if s.hovered_key.as_ref() == Some(&next_key) {
                                        s.hovered_key = None;
                                    }
                                    cx.notify();
                                }
                            })
                        }))
                        .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                            guard("step gallery next", || {
                                if let LauncherMode::Store(s) = &view.mode {
                                    let max_x = f32::from(s.gallery_scroll.max_offset().x).max(0.0);
                                    let cur_x = f32::from(s.gallery_scroll.offset().x);
                                    let next_x = (cur_x - GALLERY_STEP_PX).clamp(-max_x, 0.0);
                                    s.gallery_scroll.set_offset(point(px(next_x), px(0.0)));
                                    cx.notify();
                                }
                            })
                        }))
                        .children(next_icon),
                )
        });

        let strip: AnyElement = if pair_layout {
            div()
                .id("store-gallery-strip")
                .w_full()
                .flex()
                .items_center()
                .gap(px(10.0))
                .children(shot_els)
                .into_any_element()
        } else {
            let gal_max_x = f32::from(snap.gallery_scroll.max_offset().x).max(0.0);
            let gal_cur_x = (-f32::from(snap.gallery_scroll.offset().x)).clamp(0.0, gal_max_x);
            let gal_vp_w = f32::from(snap.gallery_scroll.bounds().size.width);
            let right_fade = (shot_count >= 3
                && (gal_max_x <= 1.0 || gal_cur_x < gal_max_x - 1.0))
                .then(|| {
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .right_0()
                        .w(px(24.0))
                        .bg(linear_gradient(
                            90.0,
                            linear_color_stop(colours.fade.opacity(0.0), 0.0),
                            linear_color_stop(colours.fade, 1.0),
                        ))
                });
            let h_indicator = (gal_max_x > 1.0 && gal_vp_w > 40.0).then(|| {
                let total_w = gal_vp_w + gal_max_x;
                let thumb_w = ((gal_vp_w / total_w) * gal_vp_w).clamp(32.0, gal_vp_w);
                let thumb_x = (gal_cur_x / gal_max_x) * (gal_vp_w - thumb_w);
                div()
                    .relative()
                    .w_full()
                    .h(px(3.0))
                    .rounded(px(2.0))
                    .bg(colours.hairline)
                    .child(
                        div()
                            .absolute()
                            .left(px(thumb_x))
                            .top_0()
                            .w(px(thumb_w))
                            .h_full()
                            .rounded(px(2.0))
                            .bg(colours.thumb),
                    )
            });
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .relative()
                        .w_full()
                        .overflow_hidden()
                        .child(
                            div()
                                .id("store-gallery-strip")
                                .debug_selector(|| "store-gallery-strip".to_string())
                                .w_full()
                                .overflow_x_scroll()
                                .restrict_scroll_to_axis()
                                .track_scroll(&snap.gallery_scroll)
                                .flex()
                                .items_center()
                                .gap(px(10.0))
                                .on_scroll(cx.listener(|view, event: &ScrollEvent, _, cx| {
                                    guard("scroll store gallery", || {
                                        let delta = event.delta.pixel_delta(px(40.0));
                                        let dx = f32::from(delta.x);
                                        let dy = f32::from(delta.y);
                                        if let LauncherMode::Store(s) = &view.mode {
                                            let max_x =
                                                f32::from(s.gallery_scroll.max_offset().x).max(0.0);
                                            if dx.abs() > dy.abs() && dx.abs() > 0.5 && max_x > 1.0 {
                                                cx.stop_propagation();
                                                cx.notify();
                                            } else if dy.abs() > 0.01 && max_x > 1.0 {
                                                let cur_x = f32::from(s.gallery_scroll.offset().x);
                                                let next_x = (cur_x + dy).clamp(-max_x, 0.0);
                                                if (next_x - cur_x).abs() > 0.5 {
                                                    s.gallery_scroll
                                                        .set_offset(point(px(next_x), px(0.0)));
                                                    cx.stop_propagation();
                                                    cx.notify();
                                                }
                                            }
                                        }
                                    })
                                }))
                                .children(shot_els),
                        )
                        .children(right_fade),
                )
                .children(h_indicator)
                .into_any_element()
        };

        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(colours.meta)
                                .child(format!("Screenshots ({shot_count})")),
                        )
                        .children(step_controls),
                )
                .child(strip)
                .into_any_element(),
        )
    }

    #[inline(never)]
    fn render_store_detail_body(
        &self,
        snap: &StoreDetailSnapshot,
        gallery_section: Option<AnyElement>,
        colours: RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let row = &snap.row;
        let is_installed = row.installed.is_some();
        let is_outdated = row.installed.as_ref().is_some_and(|i| i.outdated);
        let actionable =
            snap.ready && !row.native && row.blocked.is_none() && (!is_installed || is_outdated);
        let this_busy = snap.working_on.as_deref() == Some(row.name.as_str());
        let any_busy = snap.working_on.is_some();
        let (cta_bg, cta_fg) = primary_cta_colors(&colours);
        let red_ink = danger_ink(&colours);
        let cta_label = if is_outdated {
            "Update"
        } else if is_installed {
            "Installed"
        } else {
            "Install"
        };
        let author_label = if row.author_name.is_empty() {
            row.author.as_str()
        } else {
            row.author_name.as_str()
        };
        let command_els: Vec<AnyElement> = row
            .commands
            .iter()
            .map(|cmd| {
                div()
                    .w_full()
                    .px(px(10.0))
                    .py(px(7.0))
                    .rounded(px(7.0))
                    .bg(subtle_surface(&colours))
                    .border_1()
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
                            .flex_col()
                            .gap(px(1.0))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(colours.text)
                                    .child(cmd.title.clone()),
                            )
                            .when(!cmd.description.is_empty(), |c| {
                                c.child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(colours.meta)
                                        .truncate()
                                        .child(cmd.description.clone()),
                                )
                            }),
                    )
                    .when(!cmd.runnable, |r| {
                        r.child(
                            div()
                                .px(px(6.0))
                                .py(px(2.0))
                                .rounded(px(4.0))
                                .bg(colours.danger.opacity(0.12))
                                .text_size(px(10.0))
                                .text_color(red_ink)
                                .child(cmd.mode.clone()),
                        )
                    })
                    .into_any_element()
            })
            .collect();

        div()
            .id("store-detail-body")
            .size_full()
            .overflow_y_scroll()
            .restrict_scroll_to_axis()
            .track_scroll(&snap.detail_scroll)
            .px(px(16.0))
            .py(px(12.0))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .when(!snap.ready, |col| {
                col.child(
                    div()
                        .w_full()
                        .p(px(10.0))
                        .rounded(px(7.0))
                        .bg(colours.info_fill)
                        .border_1()
                        .border_color(colours.info_rim)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.0))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(colours.info)
                                .child("Node.js is required before installing extensions."),
                        )
                        .child(
                            div()
                                .id("store-detail-node-settings")
                                .px(px(8.0))
                                .py(px(4.0))
                                .rounded(px(5.0))
                                .bg(subtle_surface(&colours))
                                .border_1()
                                .border_color(colours.hairline)
                                .cursor_pointer()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(colours.text)
                                .on_click(cx.listener(|view, _: &ClickEvent, _, _| {
                                    guard("open extensions settings", || {
                                        view.brain.open_settings(Some("extensions".to_string()));
                                    })
                                }))
                                .child("Extensions Settings"),
                        ),
                )
            })
            .when_some(row.blocked.clone(), |col, why| {
                col.child(
                    div()
                        .w_full()
                        .p(px(10.0))
                        .rounded(px(7.0))
                        .bg(colours.danger.opacity(if colours.light { 0.10 } else { 0.16 }))
                        .border_1()
                        .border_color(colours.danger.opacity(0.32))
                        .text_size(px(11.5))
                        .text_color(red_ink)
                        .child(why),
                )
            })
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.0))
                            .child(render_store_icon(
                                snap.icon_slot.as_ref(),
                                &row.title,
                                44.0,
                                10.0,
                                17.0,
                                &colours,
                            ))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(3.0))
                                    .child(
                                        div()
                                            .text_size(px(15.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(colours.text)
                                            .child(row.title.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .when(!author_label.is_empty(), |sub| {
                                                sub.child(
                                                    div().relative().top(px(1.0)).child(
                                                        render_store_avatar(
                                                            snap.avatar_slot.as_ref(),
                                                            author_label,
                                                            15.0,
                                                            &colours,
                                                        ),
                                                    ),
                                                )
                                            })
                                            .child(
                                                div()
                                                    .text_size(px(11.5))
                                                    .text_color(colours.meta)
                                                    .child(format!(
                                                        "by {} · rev {}",
                                                        author_label,
                                                        short_rev(&row.revision)
                                                    )),
                                            ),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .when(is_installed, |row_cta| {
                                let cfg_name = row.name.clone();
                                row_cta.child(
                                    div()
                                        .id("store-detail-configure")
                                        .h(px(30.0))
                                        .px(px(12.0))
                                        .rounded(px(7.0))
                                        .bg(subtle_surface(&colours))
                                        .border_1()
                                        .border_color(colours.hairline)
                                        .flex()
                                        .items_center()
                                        .cursor_pointer()
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(colours.text)
                                        .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                                            guard("configure store extension", || {
                                                view.brain.open_settings(Some(format!(
                                                    "extensions:{cfg_name}"
                                                )));
                                                cx.notify();
                                            })
                                        }))
                                        .child("Configure"),
                                )
                            })
                            .when(actionable, |hdr| {
                                let name_for_cta = row.name.clone();
                                hdr.child(
                                    div()
                                        .id("store-detail-cta")
                                        .debug_selector(|| "store-detail-cta".to_string())
                                        .h(px(30.0))
                                        .px(px(14.0))
                                        .rounded(px(7.0))
                                        .bg(if any_busy {
                                            subtle_surface(&colours)
                                        } else {
                                            cta_bg
                                        })
                                        .flex()
                                        .items_center()
                                        .when(!any_busy, |el| el.cursor_pointer())
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if any_busy { colours.meta } else { cta_fg })
                                        .when(!any_busy, |el| {
                                            el.on_click(cx.listener(
                                                move |view, _: &ClickEvent, _, cx| {
                                                    guard("click store install", || {
                                                        view.store_begin_prepare(
                                                            name_for_cta.clone(),
                                                            cx,
                                                        );
                                                    })
                                                },
                                            ))
                                        })
                                        .child(if this_busy {
                                            "Preparing..."
                                        } else {
                                            cta_label
                                        }),
                                )
                            }),
                    ),
            )
            .child(
                div()
                    .text_size(px(13.0))
                    .line_height(px(19.5))
                    .text_color(colours.text)
                    .child(row.description.clone()),
            )
            .children(gallery_section)
            .when(!row.widgets.is_empty(), |col| {
                col.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(colours.meta)
                                .child(format!("Widgets ({})", row.widgets.len())),
                        )
                        .children(row.widgets.iter().map(|widget| {
                            div()
                                .w_full()
                                .px(px(10.0))
                                .py(px(7.0))
                                .rounded(px(7.0))
                                .bg(subtle_surface(&colours))
                                .border_1()
                                .border_color(colours.hairline)
                                .flex()
                                .flex_col()
                                .gap(px(1.0))
                                .debug_selector(|| "store-widget".to_string())
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(colours.text)
                                        .child(widget.title.clone()),
                                )
                                .when(!widget.description.is_empty(), |c| {
                                    c.child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(colours.meta)
                                            .truncate()
                                            .child(widget.description.clone()),
                                    )
                                })
                        })),
                )
            })
            .when(!command_els.is_empty(), |col| {
                col.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(colours.meta)
                                .child(format!("Commands ({})", command_els.len())),
                        )
                        .children(command_els),
                )
            })
            .into_any_element()
    }

    #[inline(never)]
    fn render_store_lightbox_chin(
        &self,
        snap: &StoreDetailSnapshot,
        idx: usize,
        colours: RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let total = snap.gallery.len();
        let active_slot = snap.shot_slots.get(idx).and_then(|s| s.as_ref());
        let active_failed_url = matches!(
            active_slot,
            Some(StoreImageSlot::Missing) | Some(StoreImageSlot::TransientFail { .. })
        )
        .then(|| snap.gallery.get(idx).cloned())
        .flatten();
        let left_label = if total > 0 {
            format!("{} of {}", idx + 1, total)
        } else {
            "Screenshot preview".to_string()
        };
        foot::spacer(foot::split_row(
            &colours,
            ("store-lightbox-foot", "store-lightbox-keys"),
            div()
                .truncate()
                .text_size(px(11.5))
                .text_color(colours.meta)
                .child(left_label),
            div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .when(total > 1, |r| {
                        r.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .text_color(colours.meta)
                                        .child("Switch"),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(3.0))
                                        .children(chord_caps(&["←".to_string()], colours, CapSeat::Foot))
                                        .children(chord_caps(&["→".to_string()], colours, CapSeat::Foot)),
                                ),
                        )
                    })
                    .when_some(active_failed_url, |r, retry_url| {
                        r.child(
                            div()
                                .id("store-lightbox-chin-retry")
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .cursor_pointer()
                                .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                                    guard("click lightbox chin retry", || {
                                        view.store_retry_shot(&retry_url, cx);
                                        cx.notify();
                                    })
                                }))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(colours.text)
                                        .child("Retry"),
                                )
                                .children(chord_caps(&["R".to_string()], colours, CapSeat::Foot)),
                        )
                    })
                    .child(
                        div()
                            .id("store-lightbox-close-btn")
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .cursor_pointer()
                            .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                                guard("click close store lightbox", || {
                                    if let LauncherMode::Store(s) = &mut view.mode {
                                        s.enlarged = None;
                                        s.hovered_lightbox_nav = None;
                                    }
                                    cx.notify();
                                })
                            }))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(colours.text)
                                    .child("Close"),
                            )
                            .children(chord_caps(&["Esc".to_string()], colours, CapSeat::Foot)),
                    ),
        ))
        .into_any_element()
    }

    #[inline(never)]
    fn render_store_detail_chin(
        &self,
        snap: &StoreDetailSnapshot,
        has_drawer_actions: bool,
        colours: RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let row = &snap.row;
        let is_installed = row.installed.is_some();
        let is_outdated = row.installed.as_ref().is_some_and(|i| i.outdated);
        let actionable =
            snap.ready && !row.native && row.blocked.is_none() && (!is_installed || is_outdated);
        let this_busy = snap.working_on.as_deref() == Some(row.name.as_str());
        let other_busy = snap
            .working_on
            .as_deref()
            .filter(|w| *w != row.name.as_str());
        let any_busy = this_busy || other_busy.is_some();
        let cta_label = if is_outdated {
            "Update"
        } else if is_installed {
            "Installed"
        } else {
            "Install"
        };

        let left_footer = if this_busy {
            let msg = snap
                .progress_text
                .clone()
                .unwrap_or_else(|| "Preparing...".to_string());
            let pct = snap.progress_fraction.unwrap_or(0.35).clamp(0.05, 1.0);
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .w(px(70.0))
                        .h(px(5.0))
                        .rounded(px(2.5))
                        .bg(subtle_surface(&colours))
                        .overflow_hidden()
                        .child(div().w(px(70.0 * pct)).h_full().bg(colours.info)),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(colours.info)
                        .child(msg),
                )
                .into_any_element()
        } else if let Some(other) = other_busy {
            div()
                .min_w_0()
                .text_size(px(11.5))
                .text_color(colours.info)
                .truncate()
                .child(format!("Waiting for {other} to finish..."))
                .into_any_element()
        } else if snap.remove_armed {
            div()
                .min_w_0()
                .text_size(px(11.5))
                .text_color(danger_ink(&colours))
                .truncate()
                .child(remove_armed_prompt(&row.title, snap.remove_armed_from_drawer))
                .into_any_element()
        } else if !self.status.is_empty() {
            div()
                .min_w_0()
                .text_size(px(11.5))
                .text_color(colours.text)
                .truncate()
                .child(self.status.clone())
                .into_any_element()
        } else if is_installed {
            div()
                .text_size(px(11.5))
                .text_color(colours.meta)
                .child("Ctrl+Shift+X removes this extension")
                .into_any_element()
        } else {
            div()
                .text_size(px(11.5))
                .text_color(colours.meta)
                .child(if row.native {
                    "Built into FlashRail".to_string()
                } else {
                    format!("{} installs", format_installs(row.downloads))
                })
                .into_any_element()
        };

        let actions_caps = footer::keycaps(&footer::actions_chord(&self.keys.navigation));
        let detail_right: AnyElement = if snap.actions_open && has_drawer_actions {
            let run_action_id = store_drawer_entries(Some(row), snap.remove_armed)
                .get(snap.action_selected)
                .map(|(id, _, _, _)| *id);
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(12.0))
                .when_some(run_action_id, |r, aid| {
                    r.child(
                        div()
                            .id("store-detail-actions-run")
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .cursor_pointer()
                            .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                                guard("click run detail action", || {
                                    view.store_run_listing_action(aid, true, cx);
                                })
                            }))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(colours.text)
                                    .child("Run"),
                            )
                            .children(chord_caps(&["Enter".to_string()], colours, CapSeat::Foot)),
                    )
                })
                .child(
                    div()
                        .id("store-detail-actions-close")
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .cursor_pointer()
                        .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                            guard("click close detail actions", || {
                                if let LauncherMode::Store(s) = &mut view.mode {
                                    s.actions_open = false;
                                    s.action_selected = 0;
                                    s.remove_armed_for = None;
                                }
                                cx.notify();
                            })
                        }))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(colours.meta)
                                .child("Close"),
                        )
                        .children(chord_caps(&["Esc".to_string()], colours, CapSeat::Foot)),
                )
                .into_any_element()
        } else {
            let primary_name = row.name.clone();
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(12.0))
                .when(!any_busy && (actionable || is_installed), |r| {
                    let adds = !actionable && snap.widget_to_add.is_some();
                    let enter_label = if actionable {
                        cta_label
                    } else if adds {
                        "Add Widget"
                    } else {
                        "Configure"
                    };
                    let is_prepare = actionable;
                    let adding = primary_name.clone();
                    r.child(
                        div()
                            .id("store-detail-primary-btn")
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .cursor_pointer()
                            .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                                guard("click detail primary chin", || {
                                    if is_prepare {
                                        view.store_begin_prepare(primary_name.clone(), cx);
                                    } else if let Some(record) = view.widget_to_add(&adding) {
                                        view.add_widget_to_row(record, cx);
                                    } else {
                                        view.store_run_listing_action(
                                            "flashrail.store.configure",
                                            false,
                                            cx,
                                        );
                                    }
                                })
                            }))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(colours.text)
                                    .child(enter_label),
                            )
                            .children(chord_caps(&["Enter".to_string()], colours, CapSeat::Foot)),
                    )
                })
                .when(has_drawer_actions, |r| {
                    r.child(
                        div()
                            .id("store-detail-actions-btn")
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .cursor_pointer()
                            .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                                guard("click detail actions", || {
                                    if let LauncherMode::Store(s) = &mut view.mode {
                                        if s.enlarged.is_none() {
                                            let entries = store_drawer_entries(
                                                s.current_target_row(),
                                                false,
                                            );
                                            if !entries.is_empty() {
                                                s.actions_open = !s.actions_open;
                                                s.action_selected = 0;
                                                s.remove_armed_for = None;
                                            }
                                        }
                                    }
                                    cx.notify();
                                })
                            }))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(colours.meta)
                                    .child("Actions"),
                            )
                            .children(chord_caps(&actions_caps, colours, CapSeat::Foot)),
                    )
                })
                .child(
                    div()
                        .id("store-detail-back-btn")
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .cursor_pointer()
                        .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                            guard("click detail back", || {
                                if let LauncherMode::Store(s) = &mut view.mode {
                                    s.close_detail();
                                }
                                cx.notify();
                            })
                        }))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(colours.meta)
                                .child("Back"),
                        )
                        .children(chord_caps(&["Esc".to_string()], colours, CapSeat::Foot)),
                )
                .into_any_element()
        };

        foot::spacer(foot::split_row(
            &colours,
            ("store-detail-foot", "store-detail-keys"),
            left_footer,
            detail_right,
        ))
        .into_any_element()
    }

    #[inline(never)]
    fn render_store_review(
        &mut self,
        snap: StoreReviewSnapshot,
        colours: RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let StoreReviewSnapshot {
            prep,
            settled,
            installing,
            working_on,
            progress_text,
            progress_fraction,
            review_scroll,
            icon_slot,
        } = snap;
        let busy = installing || working_on.is_some();
        let can_install = !busy && settled;
        let (cta_bg, cta_fg) = primary_cta_colors(&colours);
        let red_ink = danger_ink(&colours);

        let cap_els: Vec<AnyElement> = if prep.capabilities.is_empty() {
            vec![div()
                .text_size(px(12.0))
                .text_color(colours.meta)
                .child("Nothing in its own source reaches outside itself.")
                .into_any_element()]
        } else {
            prep.capabilities
                .iter()
                .map(|cap| {
                    div()
                        .w_full()
                        .p(px(10.0))
                        .rounded(px(7.0))
                        .bg(subtle_surface(&colours))
                        .border_1()
                        .border_color(colours.hairline)
                        .flex()
                        .flex_col()
                        .gap(px(3.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(colours.text)
                                        .child(cap.title.clone()),
                                )
                                .when(!cap.mediated, |r| {
                                    r.child(
                                        div()
                                            .px(px(7.0))
                                            .py(px(2.0))
                                            .rounded(px(4.0))
                                            .bg(colours.danger.opacity(if colours.light {
                                                0.12
                                            } else {
                                                0.16
                                            }))
                                            .text_size(px(10.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(red_ink)
                                            .child("FlashRail never sees this"),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(colours.meta)
                                .child(cap.detail.clone()),
                        )
                        .into_any_element()
                })
                .collect()
        };

        let has_packages = !prep.packages.is_empty();
        let has_secrets = !prep.secrets.is_empty();
        let has_build_meta = has_packages || has_secrets;
        let pkg_summary = if prep.packages.len() <= 8 {
            prep.packages.join(", ")
        } else {
            format!(
                "{}, +{} more",
                prep.packages[..8].join(", "),
                prep.packages.len() - 8
            )
        };
        let info_glyph = (!prep.not_enforced.is_empty()).then(|| {
            render_phosphor_mark("info", 13.0, colours.info, colours.light, &mut self.icons)
        }).flatten();

        let body_scroll = div()
            .id("store-review-body")
            .size_full()
            .overflow_y_scroll()
            .restrict_scroll_to_axis()
            .track_scroll(&review_scroll)
            .px(px(16.0))
            .pt(px(12.0))
            .pb(px(10.0))
            .flex()
            .flex_col()
            .gap(px(9.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .child(render_store_icon(
                        icon_slot.as_ref(),
                        &prep.title,
                        40.0,
                        10.0,
                        16.0,
                        &colours,
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(15.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(colours.text)
                                    .child(format!("Review {}", prep.title)),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(colours.meta)
                                    .child(format!(
                                        "{} files · {} · rev {}",
                                        prep.files,
                                        format_bytes(prep.bytes),
                                        short_rev(&prep.revision)
                                    )),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(colours.meta)
                            .child("What this code appears to be able to do"),
                    )
                    .children(cap_els),
            )
            .when(!prep.refused.is_empty(), |col| {
                col.child(
                    div()
                        .p(px(10.0))
                        .rounded(px(7.0))
                        .bg(colours.danger.opacity(if colours.light { 0.10 } else { 0.15 }))
                        .border_1()
                        .border_color(colours.danger.opacity(0.32))
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(red_ink)
                                .child("Commands skipped on Windows"),
                        )
                        .children(prep.refused.iter().map(|line| {
                            div()
                                .text_size(px(11.5))
                                .text_color(red_ink)
                                .child(line.clone())
                        })),
                )
            })
            .when(has_build_meta, |col| {
                col.child(
                    div()
                        .px(px(10.0))
                        .py(px(8.0))
                        .rounded(px(7.0))
                        .bg(subtle_surface(&colours))
                        .border_1()
                        .border_color(colours.hairline)
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .when(has_packages, |box_el| {
                            box_el.child(
                                div()
                                    .flex()
                                    .items_baseline()
                                    .justify_between()
                                    .gap(px(10.0))
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_size(px(11.5))
                                            .text_color(colours.meta)
                                            .child(format!(
                                                "npm packages ({})",
                                                prep.packages.len()
                                            )),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .justify_end()
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(colours.text)
                                            .truncate()
                                            .child(pkg_summary),
                                    ),
                            )
                        })
                        .when(has_packages && has_secrets, |box_el| {
                            box_el.child(div().w_full().h(px(1.0)).bg(colours.hairline))
                        })
                        .when(has_secrets, |box_el| {
                            box_el.child(
                                div()
                                    .flex()
                                    .items_baseline()
                                    .justify_between()
                                    .gap(px(10.0))
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_size(px(11.5))
                                            .text_color(colours.meta)
                                            .child("Credentials requested"),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .justify_end()
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(colours.text)
                                            .truncate()
                                            .child(prep.secrets.join(", ")),
                                    ),
                            )
                        }),
                )
            })
            .when_some(prep.api_warning.clone(), |col, warn| {
                col.child(
                    div()
                        .p(px(9.0))
                        .rounded(px(7.0))
                        .bg(colours.info_fill)
                        .border_1()
                        .border_color(colours.info_rim)
                        .text_size(px(11.5))
                        .text_color(colours.info)
                        .child(warn),
                )
            })
            .when(!prep.mac_only.is_empty(), |col| {
                let markers = prep
                    .mac_only
                    .iter()
                    .take(4)
                    .map(|m| {
                        if m.seen_in.is_empty() {
                            m.marker.clone()
                        } else {
                            format!("{} ({})", m.marker, m.seen_in[0])
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                col.child(
                    div()
                        .p(px(9.0))
                        .rounded(px(7.0))
                        .bg(colours.danger.opacity(if colours.light { 0.10 } else { 0.14 }))
                        .border_1()
                        .border_color(colours.danger.opacity(0.32))
                        .text_size(px(11.5))
                        .text_color(red_ink)
                        .child(format!("macOS-specific references found: {markers}")),
                )
            })
            .when(!prep.not_enforced.is_empty(), |col| {
                col.child(
                    div()
                        .px(px(10.0))
                        .py(px(8.0))
                        .rounded(px(7.0))
                        .bg(colours.info_fill)
                        .border_1()
                        .border_color(colours.info_rim)
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .children(info_glyph)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(11.0))
                                .text_color(colours.info)
                                .child(prep.not_enforced),
                        ),
                )
            });

        let (review_fade, review_thumb) = render_scroll_overlay(&review_scroll, &colours);
        let body = div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .child(body_scroll)
            .children(review_fade)
            .children(review_thumb);

        let left_status = if let Some(msg) = progress_text {
            let pct = progress_fraction.unwrap_or(0.4).clamp(0.05, 1.0);
            let label = if !self.status.is_empty() {
                format!("{msg} · {}", self.status)
            } else {
                msg
            };
            div()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .flex_none()
                        .w(px(72.0))
                        .h(px(5.0))
                        .rounded(px(2.5))
                        .bg(subtle_surface(&colours))
                        .overflow_hidden()
                        .child(div().w(px(72.0 * pct)).h_full().bg(colours.info)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(11.5))
                        .text_color(colours.info)
                        .truncate()
                        .child(label),
                )
                .into_any_element()
        } else if !self.status.is_empty() {
            div()
                .min_w_0()
                .text_size(px(11.5))
                .text_color(red_ink)
                .truncate()
                .child(self.status.clone())
                .into_any_element()
        } else {
            div()
                .text_size(px(11.5))
                .text_color(colours.meta)
                .child("Review capabilities before installing")
                .into_any_element()
        };

        let chin = foot::spacer(foot::split_controls(
            &colours,
            ("store-review-foot", "store-review-keys"),
            left_status,
            div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .id("store-review-cancel")
                            .h(px(foot::CAPSULE_CONTROL_HEIGHT))
                            .pl(px(10.0))
                            .pr(px(3.0))
                            .rounded(px(foot::CAPSULE_CONTROL_RADIUS))
                            .bg(subtle_surface(&colours))
                            .border_1()
                            .border_color(colours.hairline)
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .cursor_pointer()
                            .text_size(px(11.5))
                            .text_color(if installing { colours.meta } else { colours.text })
                            .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                                guard("cancel store review", || view.store_cancel_review(cx))
                            }))
                            .child("Cancel")
                            .child(
                                div()
                                    .h(px(16.0))
                                    .px(px(6.0))
                                    .rounded(px(8.0))
                                    .bg(colours.chip)
                                    .border_1()
                                    .border_color(colours.hairline)
                                    .flex()
                                    .items_center()
                                    .text_size(px(9.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(colours.meta)
                                    .child("Esc"),
                            ),
                    )
                    .child(
                        div()
                            .id("store-review-install")
                            .h(px(foot::CAPSULE_CONTROL_HEIGHT))
                            .pl(px(11.0))
                            .pr(px(if can_install { 4.0 } else { 11.0 }))
                            .rounded(px(foot::CAPSULE_CONTROL_RADIUS))
                            .bg(if can_install {
                                cta_bg
                            } else {
                                subtle_surface(&colours)
                            })
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .when(can_install, |el| el.cursor_pointer())
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if can_install { cta_fg } else { colours.meta })
                            .when(can_install, |el| {
                                el.on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                                    guard("accept store install", || view.store_accept_install(cx))
                                }))
                            })
                            .child(if busy { "Installing..." } else { "Install" })
                            .when(can_install, |el| {
                                el.child(
                                    div()
                                        .h(px(16.0))
                                        .px(px(6.0))
                                        .rounded(px(8.0))
                                        .bg(cta_fg.opacity(0.16))
                                        .flex()
                                        .items_center()
                                        .text_size(px(9.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(cta_fg)
                                        .child("Enter"),
                                )
                            }),
                    ),
        ));

        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .child(body)
            .child(chin)
            .into_any_element()
    }
}
