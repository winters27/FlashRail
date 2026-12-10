//! Opening a session: each kind's constructor, the window they share, and
//! getting the keyboard to it on platforms that are reluctant to give it.

use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

use flashrail_core::display_map::{DesktopGeometry, DisplayMap};
use flashrail_core::markup::{AnnotationKind, Edge, History, Palettes};
use flashrail_core::preferences::Screenshot;
use image::{ImageBuffer, Rgba};

use super::cursor::EdCursor;
use super::dock::DockFrame;
use super::flyout::{opening_tool, step_look, tool_stroke, Slider};
use super::geometry::action_room_at;
use super::pick::PickMode;
use super::video::Clip;
use super::*;

type Image = ImageBuffer<Rgba<u8>, Vec<u8>>;

/// An ordinary window's spot and size, for the editor window; `None` for
/// the full-desktop overlay.
type Windowed = Option<((i32, i32), (u32, u32))>;

/// What a session is given besides its picture: its window's facts and the
/// lanes its jobs run on.
type Seat = (HostFacts, Option<Rc<dyn Jobs>>);

/// How long after opening a full-screen capture window behind another takes
/// the foreground back.
const CLAIM_FOCUS: std::time::Duration = std::time::Duration::from_secs(2);

impl Overlay {
    /// The capture screen over `screenshot`, the desktop as it was when the
    /// capture key went. `desktop` is the geometry it was stitched from
    /// (`Captured::geometry`): it spreads the overlay over every monitor
    /// and maps each selection back to the right pixels. `dimmed` is the
    /// picture dimmed, where the screen read made it. `host` is what the
    /// window it shows in is, `jobs` the lanes its work runs on, and
    /// `settings` the session's own copy; what changes in it goes back as a
    /// patch (`take_patch`).
    pub fn new(
        host: HostFacts,
        jobs: Option<Rc<dyn Jobs>>,
        desktop: DesktopGeometry,
        screenshot: ImageBuffer<Rgba<u8>, Vec<u8>>,
        dimmed: Option<Vec<u32>>,
        settings: Screenshot,
    ) -> Self {
        let mut me = Self::build((host, jobs), screenshot, desktop, settings, Mode::Picker, None, None);
        me.take_dimmed(dimmed);
        me.hover.mode = PickMode::parse(&me.settings.capture.capture_mode);
        me.hover.opened_with = me.hover.mode;
        me
    }

    /// The frozen screen, undimmed, with the color loupe at the pointer, for
    /// the editor window's eyedropper. A click answers `ColorPicked`; Esc
    /// or a right click answers `Cancelled`.
    pub fn new_for_color_pick(
        host: HostFacts,
        jobs: Option<Rc<dyn Jobs>>,
        desktop: DesktopGeometry,
        screenshot: ImageBuffer<Rgba<u8>, Vec<u8>>,
        settings: Screenshot,
    ) -> Self {
        let mut me = Self::build((host, jobs), screenshot, desktop, settings, Mode::ColorPick, None, None);
        me.eyedropper = true;
        me
    }

    /// The editor window for a region the picker let go: borderless around
    /// the picture, placed so the picture sits exactly where it was. The
    /// rest of the desktop is live again; only this picture is frozen. Its
    /// selection is locked to the picture, as a video's is to the frame,
    /// and a press on the canvas around it moves the window.
    pub fn new_for_editor(host: HostFacts, jobs: Option<Rc<dyn Jobs>>, chosen: ChosenRegion, settings: Screenshot) -> Self {
        let ChosenRegion { picture, placement } = chosen;
        let canvas = canvas_with(&picture, placement.size, placement.picture_at);
        let mut me = Self::open_editor((host, jobs), canvas, &picture, (placement.pos, placement.size), placement.picture_at, settings);
        // The chrome at the scale its room was kept for.
        me.window_ui = flashrail_core::display_map::sanitize_scale(placement.scale);
        me.room_scale = me.window_ui;
        // Drawn now: the window starts hidden so it can be cut to shape
        // first, and Windows never asks a hidden window to paint. Waiting
        // for that left the editor invisible for good, and the tray, still
        // holding it, ignored every capture after. This frame cuts the
        // shape and then shows the window.
        me.redraw();
        me
    }

    /// The scrolling editor, for a picture taller than the screen: a window
    /// as tall as the work area with the page scrolling inside it and the
    /// page map beside it (`page_map`). Otherwise the editor window.
    pub fn new_for_tall_editor(host: HostFacts, jobs: Option<Rc<dyn Jobs>>, chosen: TallChosen, settings: Screenshot) -> Self {
        let TallChosen { picture, placement } = chosen;
        let (w, view_h) = placement.size;
        let at = placement.picture_at;
        let ui = flashrail_core::display_map::sanitize_scale(placement.scale);
        // The page: the picture with the action row's room under it, never
        // shorter than the window.
        let doc_h = (at.1 + picture.height() as i32 + action_room_at(ui)).max(view_h as i32);
        let canvas = canvas_with(&picture, (w, doc_h as u32), at);
        let mut me = Self::open_editor((host, jobs), canvas, &picture, (placement.pos, placement.size), at, settings);
        me.window_ui = ui;
        me.room_scale = ui;
        let map = crate::ui::capture::page_map::map_rect(w as i32, view_h as i32, placement.map_left, ui);
        me.page = Some(TallPage {
            view: crate::ui::capture::page_map::View { doc_h, view_h: view_h as i32, y: 0 },
            doc: Vec::new(),
            thumb: ImageBuffer::new(0, 0),
            thumb_rx: None,
            map_left: placement.map_left,
            dragging: false,
            hovered: false,
            ink_sig: 0,
        });
        me.draw_thumb(picture, map);
        // The first frame cuts the shape and shows the window, as in
        // `new_for_editor`.
        me.redraw();
        me
    }

    /// Restore annotations carried back from an unpinned screenshot: each mark
    /// is translated from picture `(0, 0)` into this editor's canvas coordinates
    /// and step numbering picks up after the highest restored step.
    pub fn restore_ink(&mut self, ink: Vec<Annotation>) {
        if ink.is_empty() { return; }
        let (ox, oy) = self.picture.or(self.selection).map_or((0, 0), |r| (r.0, r.1));
        for a in ink {
            if let AnnotationKind::Step { number, .. } = &a.kind {
                self.next_step = self.next_step.max(number.saturating_add(1));
            }
            self.ink.push(flashrail_core::markup::edit::translated(&a, ox as f32, oy as f32));
        }
        self.redraw();
    }

    /// What both editor windows share: the canvas in a window at `pos`, the
    /// picture locked in as the selection, and no tool in hand, so the
    /// picture is the window's handle until one is picked and no flyout
    /// covers anything.
    fn open_editor(
        seat: Seat,
        canvas: Image,
        picture: &Image,
        place: ((i32, i32), (u32, u32)),
        at: (i32, i32),
        settings: Screenshot,
    ) -> Self {
        let desktop = DesktopGeometry::bitmap(canvas.width(), canvas.height());
        let mut me = Self::build(seat, canvas, desktop, settings, Mode::Editor, None, Some(place));
        me.state = State::Ready;
        me.selection = Some((at.0, at.1, picture.width() as i32, picture.height() as i32));
        me.picture = me.selection;
        me.ask(HostAsk::Cursor(EdCursor::Default));
        me.armed = false;
        me.flyout = None;
        me.show_palette_of_color();
        me
    }

    /// A video frame to annotate. The whole frame is the selection, locked
    /// (no crop, no new region, no resize), and the finish hands back the
    /// ink and the frame (`compose_overlay_groups`) for the tray to turn
    /// into overlays and burn over the clip with ffmpeg. With a known
    /// `duration_secs` a timeline lets the clip be scrubbed and each new
    /// annotation stamped with how long it shows; without one the bar
    /// stays hidden and all ink spans the clip. Copy and Pin still work and
    /// make a still of the frame as it looks, so the row has no dead buttons.
    pub fn new_for_video(
        host: HostFacts,
        jobs: Option<Rc<dyn Jobs>>,
        frame: ImageBuffer<Rgba<u8>, Vec<u8>>,
        settings: Screenshot,
        video: PathBuf,
        duration_secs: Option<f32>,
    ) -> Self {
        // Not a screen capture: drawn at framebuffer (0, 0) whatever monitor
        // the window lands on, so a monitor-less geometry keeps every
        // mapping an identity.
        let desktop = DesktopGeometry::bitmap(frame.width(), frame.height());
        Self::build((host, jobs), frame, desktop, settings, Mode::Video, Some(Clip::new(video, duration_secs)), None)
    }

    /// The capture screen as the record picker, where every recording
    /// starts: the same drag, handles, magnifier, size chip and mode bar,
    /// so there is no second selector to learn, but only the modes a
    /// recording can take (Region, Screen, All screens) and nothing to draw
    /// with, since nothing drawn here could reach the video. It opens on
    /// Region every time (Print Screen's first mode), so a drag works at
    /// once. Confirming answers `Record`.
    pub fn new_for_region_record(
        host: HostFacts,
        jobs: Option<Rc<dyn Jobs>>,
        desktop: DesktopGeometry,
        screenshot: ImageBuffer<Rgba<u8>, Vec<u8>>,
        dimmed: Option<Vec<u32>>,
        settings: Screenshot,
    ) -> Self {
        let mut me = Self::build((host, jobs), screenshot, desktop, settings, Mode::Record, None, None);
        me.take_dimmed(dimmed);
        me
    }

    /// The capture's dimmed picture, where the screen read made it, so the
    /// first frame does not.
    fn take_dimmed(&mut self, dimmed: Option<Vec<u32>>) {
        let (w, h) = self.shot.dimensions();
        if let Some(d) = dimmed { self.backdrop = crate::ui::capture::backdrop::Backdrop::ready(d, w as usize, h as usize); }
    }

    fn build(
        (mut host, jobs): Seat,
        shot: Image,
        desktop: DesktopGeometry,
        settings: Screenshot,
        mode: Mode,
        clip: Option<Clip>,
        windowed: Windowed,
    ) -> Self {
        let asks = Asks::default();
        // A window of its own opens where and as big as it was asked to,
        // whatever the system made of it (Windows made it at the main
        // screen's scale and stretched it); the host strips its frame so
        // the first frame can cut it to shape while it is still cloaked.
        if let Some((pos, size)) = windowed {
            let size = (size.0.max(1), size.1.max(1));
            host.origin = pos;
            host.size = size;
            asks.push(HostAsk::MoveTo(pos.0, pos.1));
            asks.push(HostAsk::KeepSize(size.0, size.1));
            asks.push(HostAsk::StripFrame);
        }
        // Over the frozen desktop there is no taskbar button; the editor
        // window keeps its own.
        asks.push(HostAsk::SkipTaskbar(windowed.is_none()));
        asks.push(HostAsk::Cursor(EdCursor::Crosshair));
        asks.push(HostAsk::ClaimFocus);

        let (w, h) = (shot.width(), shot.height());
        // A video frame opens with all of it as the selection, so every
        // tool works at once and nothing can be cropped.
        let video = mode == Mode::Video;
        let tool = opening_tool(&settings, mode.tool_set());
        let look = step_look(&settings);
        let frame_origin = desktop.origin();
        // Over the frozen desktop, the pointer's real place from the first
        // frame on: at the frame's corner the bar and the lens were drawn on
        // the first screen, at its scale, then again on the pointer's.
        let pointer = if windowed.is_none() && !video { host.pointer } else { None }
            .map_or((0, 0), |p| flashrail_core::display_map::virtual_to_frame(frame_origin, p));
        let gap = frame_gap((host.refresh_mhz != 0).then_some(host.refresh_mhz));
        let keep_size = host.size;
        let window_ui = flashrail_core::display_map::sanitize_scale(host.scale as f32);
        Overlay {
            keep_size,
            window_ui,
            room_scale: f32::INFINITY,
            screen_scales: host.screen_scales.clone(),
            ui_noted: 0.0,
            closed_by_discard: false,
            host,
            asks,
            jobs,
            frame: Frame::default(),
            mode,
            display: DisplayMap::identity(w, h),
            shot,
            desktop,
            frame_origin,
            origin_noted: false,
            state: if video { State::Ready } else { State::Waiting },
            pointer,
            pointer_win: pointer,
            anchor: (0, 0),
            selection: video.then_some((0, 0, w as i32, h as i32)),
            picture: None,
            crop_drag: None,
            grabbed_edge: Edge::None,
            cleared_selection: None,
            tool,
            armed: true,
            stroke: tool_stroke(&settings, tool),
            ink: Vec::new(),
            history: History::new(),
            draft: None,
            preedit: String::new(),
            next_step: settings.effective_step_start().max(1),
            palette: (settings.capture.palette_index.max(0) as usize).min(Palettes::ALL.len() - 1),
            text_px: Slider::TextSize.usable(settings.capture.text_size_px),
            block_px: Slider::BlockSize.usable(settings.capture.pixelate_block as f32) as u32,
            step_look: look,
            step_part: look.shape.accent_part(),
            mark_style: settings.capture.highlight_style,
            mark_from: None,
            spectrum_at: None,
            words: Words::default(),
            select: SelectMode::default(),
            flyout: None,
            flyout_since: Instant::now(),
            held: None,
            grip_hot: None,
            moves: Default::default(),
            eyedropper: false,
            wants_screen_pick: false,
            mods: Mods::default(),
            settings_base: settings.clone(),
            settings,
            unsent: None,
            tip: None,
            tip_since: Instant::now(),
            tip_warm: None,
            hot: None,
            cooling: None,
            confirm: false,
            opened_at: Instant::now(),
            bar_since: None,
            timed_drawn: super::hover::TimedLook::default(),
            ink_tool: if super::flyout::has_colors(tool) { tool } else { Tool::Pen },
            anim_due: None,
            frame_at: None,
            frame_gap: gap,
            frame_owed: None,
            edge_at: None,
            hover: Hover {
                mode: PickMode::Auto,
                opened_with: PickMode::Auto,
                target: None,
                glide_from: (0, 0, 0, 0),
                glide_at: Instant::now(),
                press_pending: false,
                windows: Vec::new(),
                handles: Vec::new(),
                probe: None,
                asked: None,
                scroll_parts: Vec::new(),
                tab_at: None,
                dock_drawn: DockFrame::default(),
                dock_since: None,
            },
            reading: None,
            read_drawn: None,
            last_pick: None,
            queued: None,
            copying: false,
            plain: false,
            hold_at_press: false,
            clip,
            page: None,
            backdrop: Default::default(),
            cut: Vec::new(),
            shown: false,
            frame_times: std::env::var_os(FRAME_LOG_ENV).map(|_| Vec::new()),
        }
    }

    /// Keep the keyboard on a full-screen capture window (the picker, the
    /// record picker, the color pick); the host calls this on every pass
    /// with whether this window is the foreground one, and a foreground
    /// change wakes one. Windows may refuse focus to a window a background
    /// app opens, and Esc then went to whatever was behind the frozen
    /// screen, which stayed up (Brandon 2026-11-19). So while another window
    /// has the keyboard, the overlay asks for it back for its first 2 s,
    /// and the host holds Esc as a hotkey (`outside_esc`) while this says
    /// `true`. The editor window is an ordinary window someone may well
    /// leave, so it is left alone.
    pub fn guard_focus(&mut self, foreground: bool) -> bool {
        if !self.holds_focus() { return false; }
        if foreground { return false; }
        if self.opened_at.elapsed() < CLAIM_FOCUS { self.ask(HostAsk::ClaimFocus); }
        true
    }

    /// A full-screen capture window that keeps the keyboard (`guard_focus`)
    /// and wants to hear the foreground change.
    pub fn holds_focus(&self) -> bool {
        !matches!(self.mode, Mode::Editor | Mode::Video) && self.queued.is_none()
    }

    /// While this window is behind another in its first 2 s, when it next
    /// claims the foreground back (`guard_focus` does it).
    pub fn foreground_retry_at(&self, now: Instant, foreground: bool) -> Option<Instant> {
        let until = self.opened_at + CLAIM_FOCUS;
        if !self.holds_focus() || now >= until { return None; }
        (!foreground).then(|| (now + crate::ui::capture::schedule::FRAME_STEP).min(until))
    }

    /// Esc pressed while another window had the keyboard, answered as if it
    /// had arrived.
    pub fn outside_esc(&mut self) {
        use super::event::{EdKey as Key, NamedKey};
        if matches!(self.mode, Mode::Editor | Mode::Video) || self.queued.is_some() { return; }
        let answer = match self.reading {
            Some(_) => OverlayOutcome::Cancelled,
            None => self.handle_key(Key::Named(NamedKey::Escape)),
        };
        if !matches!(answer, OverlayOutcome::Continue) { self.queued = Some(answer); }
        self.repaint();
    }
}

/// `picture` on a canvas `size` big, at `at`; the rest is canvas color.
fn canvas_with(picture: &Image, size: (u32, u32), at: (i32, i32)) -> Image {
    let mut canvas = ImageBuffer::from_pixel(size.0, size.1, Rgba(EDITOR_CANVAS));
    image::imageops::replace(&mut canvas, picture, i64::from(at.0), i64::from(at.1));
    canvas
}

/// The time between frames on a screen refreshing at `millihertz` (60 Hz
/// when the system doesn't say), held to 60 to 240 frames a second.
fn frame_gap(millihertz: Option<u32>) -> Duration {
    let hz = millihertz.map_or(60.0, |m| m as f64 / 1000.0).clamp(60.0, 240.0);
    Duration::from_secs_f64(1.0 / hz)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_follow_the_screen_within_sane_bounds() {
        let ms = |g: Duration| (g.as_secs_f64() * 1000.0 * 10.0).round() / 10.0;
        assert_eq!(ms(frame_gap(Some(144_000))), 6.9);
        assert_eq!(ms(frame_gap(None)), 16.7, "unknown is 60 Hz");
        assert_eq!(ms(frame_gap(Some(30_000))), 16.7, "never slower than 60");
        assert_eq!(ms(frame_gap(Some(500_000))), 4.2, "never faster than 240");
    }
}
