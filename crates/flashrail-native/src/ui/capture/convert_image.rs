//! Pure Convert image dialog model and shared form layout pieces used by
//! both Convert dialogs.
//!
//! Picks a picture, an output format (PNG, JPG, WEBP or BMP), an optional
//! shrink divisor (`/1`, `/2`, `/4`), and quality (0..=100 for JPG/WEBP).
//! Inapplicable rows stay in place and dim with Snapflare's exact reasons so
//! the dialog height never changes across formats.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use flashrail_core::convert::{output_beside as core_output_beside, PictureKind};

use crate::ui::capture::backdrop::look::text;
use crate::ui::capture::backdrop::look::widgets::{self, State};
use crate::ui::capture::dialog_shell::{
    ghost_w, inside, label_style, status_style, sub_style, DialogCursor, DialogEvent, DialogShell,
    Grip, Page, Rect, ShellInput, GROUP_LABEL_GAP, GROUP_LABEL_H, ROW_H, ROW_PAD_X, STACK_GAP,
};
use crate::ui::capture::mark;
use crate::ui::capture::schedule;
use crate::ui::capture::text_ui::{self as ui, Style};

pub const CARD_W: u32 = 720;
/// Output group's foot + 24 px + 34 px Convert button + 24 px bottom margin.
pub const CARD_H: u32 = 377;
pub const CARD: (u32, u32) = (CARD_W, CARD_H);

/// Image extensions accepted by the Convert image file picker.
pub const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "webp", "bmp", "gif", "tiff", "tif"];

/// Helper copy for the Quality row when active vs dimmed.
pub const QUALITY_HELPER_LIT: &str = "Smaller file at lower values";
pub const QUALITY_HELPER_DIMMED: &str = "PNG, WEBP, and BMP keep every pixel";
pub const SIZE_HELPER: &str = "Can only shrink";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ImgFormat {
    Png,
    Jpg,
    Webp,
    Bmp,
}

pub const FORMATS: [ImgFormat; 4] = [
    ImgFormat::Png,
    ImgFormat::Jpg,
    ImgFormat::Webp,
    ImgFormat::Bmp,
];

impl ImgFormat {
    pub fn ext(self) -> &'static str {
        match self {
            ImgFormat::Png => "png",
            ImgFormat::Jpg => "jpg",
            ImgFormat::Webp => "webp",
            ImgFormat::Bmp => "bmp",
        }
    }

    pub fn caption(self) -> &'static str {
        match self {
            ImgFormat::Png => "PNG",
            ImgFormat::Jpg => "JPG",
            ImgFormat::Webp => "WEBP",
            ImgFormat::Bmp => "BMP",
        }
    }

    /// Whether the Quality slider applies to this format.
    pub fn has_quality(self) -> bool {
        matches!(self, ImgFormat::Jpg)
    }

    pub fn kind(self) -> PictureKind {
        match self {
            ImgFormat::Png => PictureKind::Png,
            ImgFormat::Jpg => PictureKind::Jpg,
            ImgFormat::Webp => PictureKind::Webp,
            ImgFormat::Bmp => PictureKind::Bmp,
        }
    }
}

/// Output size. Shrinking only: `/1` (Source), `/2` (50%), `/4` (25%).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ImgResize {
    Source,
    P50,
    P25,
}

pub const SIZES: [ImgResize; 3] = [ImgResize::Source, ImgResize::P50, ImgResize::P25];

impl ImgResize {
    pub fn divisor(self) -> Option<u32> {
        match self {
            ImgResize::Source => None,
            ImgResize::P50 => Some(2),
            ImgResize::P25 => Some(4),
        }
    }

    pub fn caption(self) -> &'static str {
        match self {
            ImgResize::Source => "Source",
            ImgResize::P50 => "50%",
            ImgResize::P25 => "25%",
        }
    }
}

/// Helper text displayed under the Quality row for `format`.
pub fn quality_helper(format: ImgFormat) -> &'static str {
    if format.has_quality() {
        QUALITY_HELPER_LIT
    } else {
        QUALITY_HELPER_DIMMED
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Control {
    Convert,
    Source,
    Format(ImgFormat),
    Resize(ImgResize),
    Quality,
}

/// Whether `control` applies to `format`.
pub fn applies(format: ImgFormat, control: Control) -> bool {
    control != Control::Quality || format.has_quality()
}

/// Side effect requested by [`ConvertImageModel`] for the host to dispatch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConvertImageAction {
    PickFile {
        title: &'static str,
        extensions: &'static [&'static str],
    },
    StartConvert {
        src: PathBuf,
        dst: PathBuf,
        kind: PictureKind,
        quality: u8,
        divisor: Option<u32>,
    },
    CancelConvert,
}

/// Result of feeding one event into [`ConvertImageModel`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ConvertImageStep {
    pub repaint: bool,
    pub cursor: DialogCursor,
    pub begin_drag: bool,
    pub minimize: bool,
    pub close: bool,
    pub resize: Option<(u32, u32)>,
    pub action: Option<ConvertImageAction>,
    pub next_timer: Option<Instant>,
}

/// Pure, OS-handle-free state and software renderer for the Convert image dialog.
pub struct ConvertImageModel {
    shell: DialogShell,
    form: Form<Control>,
    source: Option<PathBuf>,
    format: ImgFormat,
    quality: u8,
    resize: ImgResize,
    hot: Option<Control>,
    dragging: bool,
    status: Status,
    status_drawn: Option<(u128, u128)>,
    picking: bool,
}

impl ConvertImageModel {
    pub fn new(scale: f64, work: Option<(i32, i32, i32, i32)>, glass: bool) -> Self {
        let shell = DialogShell::new("Convert image", CARD, scale, work, glass);
        Self {
            shell,
            form: form(),
            source: None,
            format: ImgFormat::Png,
            quality: 90,
            resize: ImgResize::Source,
            hot: None,
            dragging: false,
            status: Status::Idle,
            status_drawn: None,
            picking: false,
        }
    }

    pub fn device_size(&self) -> (u32, u32) {
        self.shell.device_size()
    }

    /// Fixed logical body height across all formats.
    pub fn card_height(&self) -> u32 {
        CARD_H
    }

    pub fn format(&self) -> ImgFormat {
        self.format
    }

    pub fn resize_choice(&self) -> ImgResize {
        self.resize
    }

    pub fn quality(&self) -> u8 {
        self.quality
    }

    pub fn source(&self) -> Option<&Path> {
        self.source.as_deref()
    }

    pub fn converting(&self) -> bool {
        self.status.working()
    }

    pub fn status(&self) -> &Status {
        &self.status
    }

    pub fn form(&self) -> &Form<Control> {
        &self.form
    }

    pub fn next_frame_change(&self, now: Instant) -> Option<Instant> {
        self.status.next_frame_change(now)
    }

    pub fn set_picked(&mut self, picked: Option<Result<PathBuf, String>>) -> bool {
        let was_picking = self.picking;
        self.picking = false;
        match picked {
            Some(Ok(path)) => {
                self.source = Some(path);
                self.status = Status::Idle;
                true
            }
            Some(Err(why)) => {
                self.status = Status::Failed(why);
                true
            }
            None => was_picking,
        }
    }

    pub fn set_working(&mut self, now: Instant) {
        self.dragging = false;
        self.status = Status::Working(now);
    }

    pub fn set_result(&mut self, done: Result<PathBuf, String>) {
        self.status = match done {
            Ok(path) => Status::Saved(path),
            Err(why) => Status::Failed(why),
        };
    }

    pub fn tick(&mut self, now: Instant) -> bool {
        self.status.frame_key(now) != self.status_drawn
    }

    pub fn handle_event(&mut self, event: DialogEvent, now: Instant) -> ConvertImageStep {
        let mut step = ConvertImageStep {
            next_timer: self.status.next_frame_change(now),
            ..ConvertImageStep::default()
        };
        match self.shell.input(event) {
            ShellInput::Close => {
                step.close = true;
            }
            ShellInput::Minimize => {
                step.minimize = true;
            }
            ShellInput::BeginDrag => {
                step.begin_drag = true;
            }
            ShellInput::Rescaled(size) => {
                step.resize = Some(size);
                step.repaint = true;
            }
            ShellInput::Left { strip_changed } => {
                let body_changed = self.hot.take().is_some();
                step.repaint = strip_changed || body_changed;
                step.cursor = DialogCursor::Default;
            }
            ShellInput::Moved { strip_changed } => {
                let mut changed = strip_changed;
                if self.status.working() {
                    self.dragging = false;
                } else if self.dragging {
                    changed |= self.quality_follows_pointer();
                }
                let now_hot = self.control_at(self.shell.cursor);
                if now_hot != self.hot {
                    self.hot = now_hot;
                    changed = true;
                }
                step.repaint = changed;
                step.cursor = if now_hot.is_some() || self.shell.hot_strip().is_some() {
                    DialogCursor::Pointer
                } else {
                    DialogCursor::Default
                };
            }
            ShellInput::Press => {
                if let Some(control) = self.control_at(self.shell.cursor) {
                    step.action = self.press(control);
                    self.hot = self.control_at(self.shell.cursor);
                    step.cursor = if self.hot.is_some() {
                        DialogCursor::Pointer
                    } else {
                        DialogCursor::Default
                    };
                    step.repaint = true;
                    step.next_timer = self.status.next_frame_change(now);
                }
            }
            ShellInput::Release => {
                if self.dragging {
                    self.dragging = false;
                    step.repaint = true;
                }
            }
            ShellInput::Nothing => {}
        }
        step
    }

    pub fn render_into(&mut self, out: &mut [u32], width: u32, height: u32) {
        self.status_drawn = self.status.frame_key(Instant::now());
        let Some(mut page) = self.shell.page(width, height) else {
            return;
        };
        let shown = Shown {
            source: self.source.as_deref(),
            format: self.format,
            resize: self.resize,
            quality: self.quality,
            hot: self.hot,
            dragging: self.dragging,
            status: &self.status,
        };
        paint_body(&mut page, &self.form, &shown);
        self.shell.present(page, out);
    }

    fn control_at(&self, p: (i32, i32)) -> Option<Control> {
        if inside(convert_button(CARD), p) {
            return Some(Control::Convert);
        }
        if self.status.working() {
            return None;
        }
        self.form.hit(p, |c| applies(self.format, c))
    }

    fn press(&mut self, control: Control) -> Option<ConvertImageAction> {
        if self.status.working() {
            return (control == Control::Convert).then_some(ConvertImageAction::CancelConvert);
        }
        match control {
            Control::Source if !self.picking => {
                self.picking = true;
                Some(ConvertImageAction::PickFile {
                    title: "Choose an image",
                    extensions: IMAGE_EXTENSIONS,
                })
            }
            Control::Source => None,
            Control::Format(f) => {
                self.format = f;
                self.status = Status::Idle;
                None
            }
            Control::Resize(r) => {
                self.resize = r;
                None
            }
            Control::Quality => {
                self.dragging = true;
                let _ = self.quality_follows_pointer();
                None
            }
            Control::Convert => self.start_action(),
        }
    }

    fn quality_follows_pointer(&mut self) -> bool {
        let Some(track) = self.form.rect_of(Control::Quality) else {
            return false;
        };
        if let Some(q) = quality_at(self.shell.cursor.0, track) {
            if q != self.quality {
                self.quality = q;
                return true;
            }
        }
        false
    }

    fn start_action(&mut self) -> Option<ConvertImageAction> {
        if self.status.working() {
            return None;
        }
        let Some(src) = self.source.clone() else {
            self.status = Status::Failed("Choose an image to convert first.".to_owned());
            return None;
        };
        let dst = output_beside(&src, self.format.ext());
        Some(ConvertImageAction::StartConvert {
            src,
            dst,
            kind: self.format.kind(),
            quality: self.quality,
            divisor: self.resize.divisor(),
        })
    }
}

pub struct Shown<'a> {
    pub source: Option<&'a Path>,
    pub format: ImgFormat,
    pub resize: ImgResize,
    pub quality: u8,
    pub hot: Option<Control>,
    pub dragging: bool,
    pub status: &'a Status,
}

pub fn paint_body(page: &mut Page, form: &Form<Control>, s: &Shown<'_>) {
    let right = form.right();
    let working = s.status.working();
    form.paint(page, |page, row| match row.ctls.first().map(|&(c, _)| c) {
        Some(Control::Source) => {
            draw_file_row(
                page,
                row,
                right,
                s.source,
                "No image chosen",
                !working && s.hot == Some(Control::Source),
                working,
            );
        }
        Some(Control::Format(_)) => {
            let caption = |c: Control| {
                if let Control::Format(f) = c {
                    f.caption()
                } else {
                    ""
                }
            };
            draw_segments(
                page,
                row,
                right,
                caption,
                Control::Format(s.format),
                s.hot,
                None,
                working,
            );
        }
        Some(Control::Resize(_)) => {
            let caption = |c: Control| {
                if let Control::Resize(z) = c {
                    z.caption()
                } else {
                    ""
                }
            };
            draw_segments(
                page,
                row,
                right,
                caption,
                Control::Resize(s.resize),
                s.hot,
                Some(SIZE_HELPER),
                working,
            );
        }
        Some(Control::Quality) => {
            let lit = !working && applies(s.format, Control::Quality);
            let grip = if !lit {
                Grip::Rest
            } else if s.dragging {
                Grip::Held
            } else if s.hot == Some(Control::Quality) {
                Grip::Hot
            } else {
                Grip::Rest
            };
            draw_quality(page, row, right, s.format, s.quality, lit, grip);
        }
        _ => {}
    });
    convert_button_on(
        page,
        CARD,
        s.hot == Some(Control::Convert),
        working,
    );
    s.status.paint(page, CARD);
}

pub fn form() -> Form<Control> {
    Form::new(CARD_W)
        .group("")
        .file("Image file", Control::Source)
        .group("Output")
        .segments(
            "Format",
            &FORMATS.map(Control::Format),
            &FORMATS.map(ImgFormat::caption),
        )
        .segments(
            "Size",
            &SIZES.map(Control::Resize),
            &SIZES.map(ImgResize::caption),
        )
        .slider("Quality", Control::Quality, readout_room())
}

pub fn readout_room() -> i32 {
    ui::width("100%", value_style()).ceil() as i32 + 12
}

fn value_style() -> Style {
    label_style().tabular()
}

fn draw_quality(
    page: &mut Page,
    row: &Row<Control>,
    right: i32,
    format: ImgFormat,
    quality: u8,
    lit: bool,
    grip: Grip,
) {
    let helper = quality_helper(format);
    page.row_words(row.rect, row.label, Some((helper, text::SUBLINE)), !lit);
    let Some(&(_, track)) = row.ctls.first() else {
        return;
    };
    let readout = format!("{quality}%");
    let room = (row.rect.0, right);
    page.slider(
        track,
        f32::from(quality.min(100)) / 100.0,
        if lit { 1.0 } else { widgets::DIM },
        grip,
        &readout,
        value_style(),
        room,
    );
    let rw = ui::width(&readout, value_style()).ceil() as i32;
    page.text_mid(
        right - rw,
        row.rect,
        &readout,
        value_style(),
        if lit { text::PRIMARY } else { text::HINT },
    );
}

pub fn quality_at(x: i32, track: Rect) -> Option<u8> {
    let (left, _, span, _) = track;
    if span <= 1 {
        return None;
    }
    let t = ((x - left) as f32 / (span - 1) as f32).clamp(0.0, 1.0);
    Some((t * 100.0).round() as u8)
}

// Shared form primitives used by both Convert image and Convert video.

pub const EDGE: i32 = 24;
const TOP: i32 = 20;
const BTN_H: i32 = 34;
const CONVERT_W: i32 = 140;

pub struct Row<C> {
    pub rect: Rect,
    pub label: &'static str,
    pub ctls: Vec<(C, Rect)>,
}

struct Tile<C> {
    title: &'static str,
    rect: Rect,
    rows: Vec<Row<C>>,
}

pub struct Form<C> {
    left: i32,
    span: i32,
    tiles: Vec<Tile<C>>,
}

impl<C: Copy + PartialEq> Form<C> {
    pub fn new(card_w: u32) -> Self {
        Form {
            left: EDGE,
            span: card_w as i32 - 2 * EDGE,
            tiles: Vec::new(),
        }
    }

    pub fn group(mut self, title: &'static str) -> Self {
        let mut y = self
            .tiles
            .last()
            .map_or(TOP, |t| t.rect.1 + t.rect.3 + STACK_GAP);
        if !title.is_empty() {
            y += GROUP_LABEL_H + GROUP_LABEL_GAP;
        }
        self.tiles.push(Tile {
            title,
            rect: (self.left, y, self.span, 2),
            rows: Vec::new(),
        });
        self
    }

    pub fn right(&self) -> i32 {
        self.left + self.span - ROW_PAD_X
    }

    fn row(
        mut self,
        label: &'static str,
        ctls: impl FnOnce(Rect, i32, i32) -> Vec<(C, Rect)>,
    ) -> Self {
        let right = self.right();
        let Some(tile) = self.tiles.last_mut() else {
            return self;
        };
        let n = tile.rows.len() as i32;
        let rect = (
            tile.rect.0,
            tile.rect.1 + 1 + n * (ROW_H + 1),
            tile.rect.2,
            ROW_H,
        );
        tile.rect.3 = (n + 1) * ROW_H + n + 2;
        let ctls = ctls(rect, right, rect.1 + ROW_H / 2);
        tile.rows.push(Row { rect, label, ctls });
        self
    }

    pub fn file(self, label: &'static str, control: C) -> Self {
        self.row(label, |r, _, _| vec![(control, r)])
    }

    pub fn segments(self, label: &'static str, controls: &[C], words: &[&str]) -> Self {
        self.row(label, |_, right, mid| {
            controls
                .iter()
                .copied()
                .zip(widgets::segment_rects(words, right, mid).1)
                .collect()
        })
    }

    pub fn slider(self, label: &'static str, control: C, room: i32) -> Self {
        let left = self
            .tiles
            .last()
            .and_then(|t| t.rows.iter().flat_map(|r| &r.ctls).map(|(_, r)| r.0).min())
            .map_or(self.left + self.span / 2, |x| x - 4);
        self.row(label, |r, right, _| {
            vec![(control, (left, r.1, right - room - left, r.3))]
        })
    }

    pub fn rect_of(&self, control: C) -> Option<Rect> {
        self.items().find(|&(c, _)| c == control).map(|(_, r)| r)
    }

    pub fn hit(&self, p: (i32, i32), allows: impl Fn(C) -> bool) -> Option<C> {
        self.items()
            .find(|&(c, r)| allows(c) && inside(r, p))
            .map(|(c, _)| c)
    }

    pub fn paint(&self, page: &mut Page, mut row: impl FnMut(&mut Page, &Row<C>)) {
        for t in &self.tiles {
            page.group(t.rect, t.title);
            for r in &t.rows {
                row(page, r);
            }
        }
    }

    pub fn bottom(&self) -> i32 {
        self.tiles.last().map_or(TOP, |t| t.rect.1 + t.rect.3)
    }

    pub fn tile_rects(&self) -> Vec<Rect> {
        self.tiles.iter().map(|t| t.rect).collect()
    }

    pub fn rows(&self) -> impl Iterator<Item = &Row<C>> + '_ {
        self.tiles.iter().flat_map(|t| &t.rows)
    }

    fn items(&self) -> impl Iterator<Item = (C, Rect)> + '_ {
        self.rows().flat_map(|r| r.ctls.iter().copied())
    }
}

pub fn convert_button(card: (u32, u32)) -> Rect {
    (
        card.0 as i32 - EDGE - CONVERT_W - 2,
        card.1 as i32 - EDGE - BTN_H,
        CONVERT_W,
        BTN_H,
    )
}

pub fn convert_button_on(page: &mut Page, card: (u32, u32), hovered: bool, working: bool) {
    let state = if hovered { State::Hover } else { State::Rest };
    if working {
        page.button(convert_button(card), "Cancel", false, state);
    } else {
        page.button(convert_button(card), "Convert", true, state);
    }
}

#[allow(clippy::too_many_arguments)]
pub fn draw_segments<C: Copy + PartialEq>(
    page: &mut Page,
    row: &Row<C>,
    right: i32,
    caption: impl Fn(C) -> &'static str,
    picked: C,
    hot: Option<C>,
    helper: Option<&str>,
    dimmed: bool,
) {
    page.row_words(
        row.rect,
        row.label,
        helper.map(|h| (h, text::SUBLINE)),
        dimmed,
    );
    let words: Vec<&str> = row.ctls.iter().map(|&(c, _)| caption(c)).collect();
    let at = |want: Option<C>| row.ctls.iter().position(|&(c, _)| Some(c) == want);
    let active = if dimmed { None } else { at(hot) };
    page.segmented(
        right,
        row.rect.1 + row.rect.3 / 2,
        &words,
        at(Some(picked)).unwrap_or(0),
        active,
        dimmed,
    );
}

pub fn draw_file_row<C>(
    page: &mut Page,
    row: &Row<C>,
    right: i32,
    chosen: Option<&Path>,
    placeholder: &str,
    hovered: bool,
    disabled: bool,
) {
    let mid = row.rect.1 + row.rect.3 / 2;
    let w = ghost_w("Browse...");
    let browse = (right - w, mid - 15, w, 30);
    let room = (browse.0 - 12 - (row.rect.0 + ROW_PAD_X)) as f32;
    let shown = chosen.map(|p| ui::fit_middle(&p.to_string_lossy(), sub_style(), room));
    let helper = match &shown {
        Some(path) => (path.as_str(), text::SUBLINE),
        None => (placeholder, text::HINT),
    };
    page.row_words(row.rect, row.label, Some(helper), disabled);
    let state = if disabled {
        State::Disabled
    } else if hovered {
        State::Hover
    } else {
        State::Rest
    };
    page.button(browse, "Browse...", false, state);
}

/// Outcome / progress status shown beside the Convert button.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Idle,
    Working(Instant),
    Saved(PathBuf),
    Failed(String),
}

impl Status {
    pub fn working(&self) -> bool {
        matches!(self, Status::Working(_))
    }

    pub fn frame_key(&self, now: Instant) -> Option<(u128, u128)> {
        let Status::Working(since) = self else {
            return None;
        };
        let ms = now.saturating_duration_since(*since).as_millis();
        Some((ms / 400, ms / 1000))
    }

    pub fn next_frame_change(&self, now: Instant) -> Option<Instant> {
        let Status::Working(since) = self else {
            return None;
        };
        let dot = schedule::step_after(*since, Duration::from_millis(400), now);
        let second = schedule::step_after(*since, Duration::from_secs(1), now);
        Some(dot.min(second))
    }

    pub fn paint(&self, page: &mut Page, card: (u32, u32)) {
        let style = status_style();
        let button = convert_button(card);
        let line = (EDGE, button.1, button.0 - 16 - EDGE, button.3);
        match self {
            Status::Idle => {}
            Status::Working(since) => {
                let ms = since.elapsed().as_millis();
                let x = page.text_mid(line.0, line, "Working", style, text::SUBLINE);
                page.text_mid(
                    x,
                    line,
                    &".".repeat((ms / 400 % 4) as usize),
                    style,
                    text::SUBLINE,
                );
                let rest = format!("{}s  (keep using the app meanwhile)", ms / 1000);
                let at = x + ui::width("...", style).ceil() as i32 + 8;
                page.text_mid(
                    at,
                    line,
                    &ui::fit_end(&rest, style.tabular(), (line.0 + line.2 - at) as f32),
                    style.tabular(),
                    text::SUBLINE,
                );
            }
            Status::Saved(path) => {
                let name = path.file_name().map_or_else(
                    || path.display().to_string(),
                    |n| n.to_string_lossy().into_owned(),
                );
                let x = page.text_mid(line.0, line, "Saved as ", style, text::PRIMARY);
                page.text_mid(
                    x,
                    line,
                    &ui::fit_middle(&name, style, (line.0 + line.2 - x) as f32),
                    style,
                    text::PRIMARY,
                );
            }
            Status::Failed(why) => {
                let danger = page.look().scheme.danger();
                let mid = line.1 + line.3 / 2;
                mark::mark(page, line.0, mid - 7, 14, false, danger);
                let x = line.0 + 20;
                page.text_mid(
                    x,
                    line,
                    &ui::fit_end(why, style, (line.0 + line.2 - x) as f32),
                    style,
                    danger,
                );
            }
        }
    }
}

/// Output path beside `src`: `<stem>.flashrail.<ext>`.
pub fn output_beside(src: &Path, ext: &str) -> PathBuf {
    core_output_beside(src, ext)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::capture::backdrop::look::Look;
    use crate::ui::capture::dialog_shell::DIALOG_H;

    #[test]
    fn the_running_line_draws_only_when_it_changes() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let working = Status::Working(t0);
        let mut drawn = working.frame_key(t0);
        let mut wake = working.next_frame_change(t0).unwrap();
        let mut frames = Vec::new();
        for ms in (5..2100).step_by(5) {
            let now = at(ms);
            if working.frame_key(now) != drawn {
                assert_eq!(now, wake, "a change the loop would not have woken for");
                frames.push(ms);
                drawn = working.frame_key(now);
                wake = working.next_frame_change(now).unwrap();
            }
        }
        assert_eq!(frames, [400, 800, 1000, 1200, 1600, 2000]);
        assert_eq!(Status::Idle.next_frame_change(t0), None);
    }

    #[test]
    fn the_form_lays_out_settings_groups() {
        let f = form();
        assert_eq!(f.rect_of(Control::Source), Some((24, 21, 672, 56)));
        assert_eq!(f.tile_rects(), [(24, 20, 672, 58), (24, 123, 672, 172)]);
        let rows: Vec<i32> = f.rows().map(|r| r.rect.1).collect();
        assert_eq!(rows, [21, 124, 181, 238]);
        let bmp = f.rect_of(Control::Format(ImgFormat::Bmp)).unwrap();
        assert_eq!(
            (bmp.0 + bmp.2 + 4, bmp.1, bmp.3),
            (f.right(), 124 + 28 - 13, 26)
        );
        let p25 = f.rect_of(Control::Resize(ImgResize::P25)).unwrap();
        assert_eq!(p25.0 + p25.2 + 4, f.right());
        let png = f.rect_of(Control::Format(ImgFormat::Png)).unwrap();
        let track = f.rect_of(Control::Quality).unwrap();
        assert_eq!(
            (track.0, track.1, track.0 + track.2),
            (png.0 - 4, 238, f.right() - readout_room())
        );
    }

    #[test]
    fn the_card_ends_24_px_under_the_button_and_keeps_constant_height() {
        let f = form();
        let button = convert_button(CARD);
        assert_eq!(button.1, f.bottom() + 24);
        assert_eq!(button.1 + button.3 + 24, CARD_H as i32);

        let mut model = ConvertImageModel::new(1.0, None, true);
        let initial_size = model.device_size();
        for fmt in FORMATS {
            let r = model.form().rect_of(Control::Format(fmt)).unwrap();
            let _ = model.handle_event(
                DialogEvent::LeftDown(r.0 + 4, r.1 + DIALOG_H + 4),
                Instant::now(),
            );
            assert_eq!(model.format(), fmt);
            assert_eq!(model.card_height(), CARD_H);
            assert_eq!(model.device_size(), initial_size);
        }
    }

    #[test]
    fn dimmed_rows_take_no_clicks_and_show_snapflare_reasons() {
        let f = form();
        let quality = f.rect_of(Control::Quality).unwrap();
        let p = (quality.0 + 20, quality.1 + 28);
        assert_eq!(
            f.hit(p, |c| applies(ImgFormat::Jpg, c)),
            Some(Control::Quality)
        );
        assert!(f.hit(p, |c| applies(ImgFormat::Webp, c)).is_none());
        assert!(f.hit(p, |c| applies(ImgFormat::Png, c)).is_none());
        assert!(f.hit(p, |c| applies(ImgFormat::Bmp, c)).is_none());
        let png = f.rect_of(Control::Format(ImgFormat::Png)).unwrap();
        assert!(f.hit((png.0 + 2, png.1 - 2), |_| true).is_none());

        assert_eq!(
            quality_helper(ImgFormat::Png),
            "PNG, WEBP, and BMP keep every pixel"
        );
        assert_eq!(
            quality_helper(ImgFormat::Webp),
            "PNG, WEBP, and BMP keep every pixel"
        );
        assert_eq!(
            quality_helper(ImgFormat::Bmp),
            "PNG, WEBP, and BMP keep every pixel"
        );
        assert_eq!(
            quality_helper(ImgFormat::Jpg),
            "Smaller file at lower values"
        );
    }

    #[test]
    fn row_words_stay_clear_of_the_controls() {
        let f = form();
        for row in f.rows() {
            let helper = match row.label {
                "Quality" => QUALITY_HELPER_DIMMED,
                "Size" => SIZE_HELPER,
                _ => "",
            };
            let words = ui::width(row.label, label_style()).max(ui::width(helper, sub_style()));
            let end = row.rect.0 + ROW_PAD_X + words.ceil() as i32;
            let first = row.ctls.iter().map(|(_, r)| r.0).min().unwrap();
            if row.label != "Image file" {
                assert!(
                    end + 24 <= first,
                    "{}: words end {end}, controls start {first}",
                    row.label
                );
            }
        }
    }

    #[test]
    fn quality_runs_along_the_slider_track() {
        let track = form().rect_of(Control::Quality).unwrap();
        let (left, _, span, _) = track;
        assert_eq!(quality_at(left, track), Some(0));
        assert_eq!(quality_at(left - 50, track), Some(0));
        assert_eq!(quality_at(left + span - 1, track), Some(100));
        assert_eq!(quality_at(left + span + 50, track), Some(100));
        assert_eq!(quality_at(left + (span - 1) / 2, track), Some(50));
        assert_eq!(quality_at(0, (0, 0, 1, 36)), None);
        assert!(ImgFormat::Jpg.has_quality());
        assert!(
            !ImgFormat::Png.has_quality()
                && !ImgFormat::Webp.has_quality()
                && !ImgFormat::Bmp.has_quality()
        );
    }

    #[test]
    fn the_copy_goes_beside_the_original_with_a_flashrail_tag() {
        let src = Path::new("shots").join("cat.final.png");
        assert_eq!(
            output_beside(&src, "webp"),
            Path::new("shots").join("cat.final.flashrail.webp")
        );
        assert_eq!(
            output_beside(Path::new(""), "jpg"),
            std::env::temp_dir().join("flashrail.flashrail.jpg")
        );
    }

    #[test]
    fn each_format_asks_for_its_own_kind_and_size() {
        let kinds = FORMATS.map(ImgFormat::kind);
        assert_eq!(
            kinds,
            [
                PictureKind::Png,
                PictureKind::Jpg,
                PictureKind::Webp,
                PictureKind::Bmp,
            ]
        );
        assert_eq!(SIZES.map(ImgResize::divisor), [None, Some(2), Some(4)]);
    }

    #[test]
    fn every_state_draws_at_every_scale() {
        let src = Path::new(r"C:\Users\someone\Pictures\Screenshots\shot.png");
        let failed = Status::Failed("The picture could not be read.".into());
        let saved = Status::Saved(output_beside(src, "jpg"));
        let working = Status::Working(Instant::now());
        let f = form();
        for s in [1.25f32, 1.5, 1.75, 2.0] {
            for (n, (source, hot, status)) in [
                (None, Some(Control::Source), &Status::Idle),
                (Some(src), Some(Control::Convert), &working),
                (Some(src), None, &saved),
                (Some(src), None, &failed),
                (Some(src), Some(Control::Quality), &Status::Idle),
            ]
            .into_iter()
            .enumerate()
            {
                let mut page = Page::offscreen_at(CARD_W, CARD_H, Look::EDITOR, s);
                let dragging = n == 4;
                let shown = Shown {
                    source,
                    format: ImgFormat::Jpg,
                    resize: ImgResize::P50,
                    quality: 72,
                    hot,
                    dragging,
                    status,
                };
                paint_body(&mut page, &f, &shown);
                assert_eq!(page.counts(), (0, 0), "at {s}: case {n}");
            }
        }
    }
}
