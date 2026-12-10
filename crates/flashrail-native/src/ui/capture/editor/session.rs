//! What the tray asks of an open overlay, the coordinate mapping between
//! the framebuffer, the capture and the desktop, and the ways a session
//! finishes.

use flashrail_core::display_map as vdesk;
use flashrail_core::display_map::DisplayMap;
use flashrail_core::preferences::{AfterCapture3, CaptureSettings, RecordArea, SwitchKey};
use flashrail_core::read::ReadKind;
use image::{ImageBuffer, Rgba};

use super::flyout::{step_look, tool_stroke, Slider};
use super::geometry::{action_room_at, chosen_for, crop, spot_open_clear_of, spot_under, Rect4, EDITOR_EDGE};
use super::panels::{
    Action, CAPTURE_ACTIONS, CAPTURE_ACTIONS_UPLOAD, LOCKED_ACTIONS, LOCKED_ACTIONS_UPLOAD, RECORD_ACTIONS,
};
use super::*;
use super::pick::PickMode;
use crate::ui::capture::painter::{self, ImageSurface};

type Image = ImageBuffer<Rgba<u8>, Vec<u8>>;

/// The key whose hold flips what a capture does.
pub(super) fn switch_key(settings: &Screenshot) -> SwitchKey {
    SwitchKey::parse(&settings.capture.switch_key)
}

/// The key that flips what a QR link does. Anything unknown reads as
/// its default, Ctrl.
pub(super) fn qr_switch_key(settings: &Screenshot) -> SwitchKey {
    SwitchKey::parse_or(&settings.capture.qr_switch_key, SwitchKey::Ctrl)
}

pub(super) fn scroll_switch_key(settings: &Screenshot) -> SwitchKey {
    SwitchKey::parse_or(&settings.capture.scroll_switch_key, SwitchKey::Shift)
}

/// Whether the action bar offers Upload: an upload service is chosen (off is an
/// empty provider). A service that is chosen but incomplete still shows the
/// button, and pressing it says what is missing.
pub(super) fn upload_offered(settings: &Screenshot) -> bool {
    !matches!(flashrail_core::upload::target(&settings.upload), Err(flashrail_core::upload::Refusal::NotSetUp))
}

/// Which desktop area a recording covers.
pub(super) fn record_area(settings: &Screenshot) -> RecordArea {
    RecordArea::parse(&settings.record.area)
}

/// What the editor writes into the settings, field by field: `to` takes
/// from `mine` every one that differs from `base`, so a change made
/// elsewhere meanwhile in any other field stays.
fn lay_changes(base: &CaptureSettings, mine: &CaptureSettings, to: &mut CaptureSettings) {
    macro_rules! carry {
        ($($field:ident),* $(,)?) => {
            $(if base.$field != mine.$field { to.$field = mine.$field.clone(); })*
        };
    }
    carry!(
        capture_mode,
        palette_index,
        text_size_px,
        pixelate_block,
        highlight_style,
        last_tool,
        step_look,
        marker_opacity,
        magnify_zoom,
    );
    let tools = base.tool_styles.keys().chain(mine.tool_styles.keys());
    for name in tools {
        if base.tool_styles.get(name) != mine.tool_styles.get(name) {
            match mine.tool_styles.get(name) {
                Some(style) => { to.tool_styles.insert(name.clone(), *style); }
                None => { to.tool_styles.remove(name); }
            }
        }
    }
}

impl Overlay {
    /// The window's id, which the host routes its events by.
    pub fn window_id(&self) -> isize { self.host.hwnd }

    /// What the overlay wants done to its window since the host last asked,
    /// in the order it asked.
    pub fn take_asks(&self) -> Vec<HostAsk> { self.asks.take() }

    /// The frame drawn last, to show.
    pub fn frame(&self) -> &Frame { &self.frame }

    /// The window's facts as the host reads them now (its monitor, its
    /// refresh rate, whether it is on screen).
    pub fn set_host_facts(&mut self, facts: HostFacts) { self.host = facts; }

    /// The capture's logical to device mapping, handed over right after the
    /// window opens (the constructors' signatures stay as they are). A map
    /// whose device size isn't the bitmap's is ignored: the 1x identity
    /// already in place always agrees with the frame, and a wrong map would
    /// move the crop instead of correcting it.
    pub fn set_display_map(&mut self, map: DisplayMap) {
        if map.physical_size() == self.shot.dimensions() { self.display = map; }
    }

    /// The chrome's scale (device pixels per chrome pixel): in a window of
    /// its own, its screen's; over the frozen desktop, the screen holding the
    /// selection's middle, or the pointer before there is a selection. One
    /// scale for all the chrome of a frame (the panels, tips and lenses
    /// follow where the work is), from the monitors' scales read at open
    /// (`screen_scales`), so every hit test and every frame agree.
    pub(super) fn ui(&self) -> f32 {
        if matches!(self.mode, Mode::Editor | Mode::Video) { return self.window_ui; }
        let at = self.selection.map_or(self.pointer, |(x, y, w, h)| (x + w / 2, y + h / 2));
        scale_on(&self.screen_scales, vdesk::frame_to_virtual(self.frame_origin, at))
    }

    /// The log says which scale the chrome is drawn at when it changes, so a
    /// live run shows what the overlay took.
    pub(super) fn note_ui(&mut self, ui: f32) {
        if ui == self.ui_noted { return; }
        self.ui_noted = ui;
        flashrail_core::detail!("the overlay's chrome is drawn at {:.0} % ({:?})", ui * 100.0, self.mode);
    }

    /// `r` (frame pixels) in chrome space, rounded outward.
    pub(super) fn to_chrome(&self, r: Rect4) -> Rect4 { super::geometry::to_chrome(r, self.ui()) }

    /// The pointer in chrome space, for the chrome's hit tests.
    pub(super) fn cp(&self) -> (i32, i32) { super::geometry::chrome_point(self.pointer, self.ui()) }

    /// What the panels lay themselves out by, in chrome space: the panels'
    /// selection (`panel_sel`) and its monitor's bounds.
    pub(super) fn panel_space(&self) -> Option<(Rect4, Rect4)> {
        let sel = self.panel_sel()?;
        Some((self.to_chrome(sel), self.to_chrome(self.panel_bounds(sel))))
    }

    /// The bounds of the screen under the pointer, in chrome space.
    pub(super) fn pointer_bounds(&self) -> Rect4 { self.to_chrome(self.chrome_bounds(self.pointer)) }

    /// The windows that were on screen when it froze (frontmost first,
    /// virtual-screen pixels), for the hover highlight.
    pub fn set_windows(&mut self, windows: Vec<flashrail_core::windows_list::OnScreenWindow>) {
        self.hover.handles = windows.iter().map(|w| w.hwnd).collect();
        self.hover.windows = windows.into_iter().map(|w| (w.rect, w.title)).collect();
        self.update_target();
    }

    /// The color a color-pick session answered: the eyedropper's tool takes
    /// it as if it had come from the picture.
    pub fn take_screen_color(&mut self, c: flashrail_core::markup::Rgba) {
        self.spectrum_at = None;
        self.set_color(c.with_alpha(0xFF));
        self.show_palette_of_color();
        self.save_sliders();
        self.ask(HostAsk::ClaimFocus);
    }

    /// The color-pick session was cancelled: the eyedropper goes down.
    pub fn screen_color_cancelled(&mut self) {
        self.stop_picking();
        self.ask(HostAsk::ClaimFocus);
    }

    /// The rectangle the picker last took, once (virtual-screen pixels):
    /// the tray keeps it for "Capture last region".
    pub fn take_picked_rect(&mut self) -> Option<(i32, i32, i32, i32)> { self.last_pick.take() }

    /// The selection of a capture being finished in place on the frozen
    /// desktop, in virtual-screen pixels, edits included: what "Capture
    /// last region" takes again. `None` for any other session.
    pub fn picker_rect(&self) -> Option<(i32, i32, i32, i32)> {
        let sel = self.selection.filter(|_| self.is_picker())?;
        Some(vdesk::frame_rect_to_virtual(self.frame_origin, sel))
    }

    /// Open this picker in SCROLL mode, for its own hotkey or tray row.
    pub fn open_scroll(&mut self) {
        if self.is_picker() { self.set_pick_mode(PickMode::Scroll); }
    }

    /// Open this picker in TEXT or QR mode, for its hotkey or tray row. Like
    /// any reading mode it isn't kept for the next capture.
    pub fn open_reading(&mut self, kind: ReadKind) {
        if !self.is_picker() { return; }
        self.set_pick_mode(match kind {
            ReadKind::Text => PickMode::Text,
            ReadKind::Qr => PickMode::Qr,
        });
    }

    /// Select `pic` (virtual-screen pixels) as if it had just been dragged,
    /// for "Capture last region" when the picture is edited in place.
    pub fn preselect(&mut self, pic: (i32, i32, i32, i32)) {
        let (x, y) = vdesk::virtual_to_frame(self.frame_origin, (pic.0, pic.1));
        self.selection = Some((x, y, pic.2, pic.3));
        self.state = State::Ready;
        self.tip = None;
        self.repaint();
    }

    /// TEXT or QR handed its picture over and waits for the answer.
    pub fn is_reading(&self) -> bool { self.reading.is_some() }

    /// Note what changed in `settings` since the last time, for the tray to
    /// save (`take_patch`). The session never writes settings.json itself:
    /// its copy dates from when it opened, and saving all of it undid
    /// changes made elsewhere meanwhile.
    pub(super) fn note_settings(&mut self) {
        let against = self.unsent.as_ref().unwrap_or(&self.settings_base);
        if against.capture == self.settings.capture { return; }
        self.unsent = Some(self.settings.clone());
    }

    /// What this session changed at its save points (a slider let go, a
    /// tool or color picked, a mode chosen) since the host last asked, as
    /// the settings it stood on and the settings it wants. A slider still
    /// being dragged isn't in it: one save when it is let go, not one per
    /// move.
    pub fn take_patch(&mut self) -> Option<(Screenshot, Screenshot)> {
        let next = self.unsent.take()?;
        let base = std::mem::replace(&mut self.settings_base, next.clone());
        Some((base, next))
    }

    /// The settings as saved now become this session's copy, with its own
    /// changes not yet handed over laid on top. The values it keeps outside
    /// `settings` (sizes, the stroke) are read again, so its next save
    /// can't write old ones back.
    pub fn adopt_settings(&mut self, saved: &Screenshot) {
        let upload_was_offered = upload_offered(&self.settings);
        let mut next = saved.clone();
        let kept = self.unsent.take().map(|mine| {
            lay_changes(&self.settings_base.capture, &mine.capture, &mut next.capture);
            next.clone()
        }).filter(|n| n.capture != saved.capture);
        self.settings = next;
        self.settings_base = saved.clone();
        self.unsent = kept;
        self.text_px = Slider::TextSize.usable(self.settings.capture.text_size_px);
        self.block_px = Slider::BlockSize.usable(self.settings.capture.pixelate_block as f32) as u32;
        self.stroke = tool_stroke(&self.settings, self.tool);
        self.step_look = step_look(&self.settings);
        if self.tool == Tool::Step { self.stroke.color = self.step_look.part(self.step_part); }
        if upload_offered(&self.settings) != upload_was_offered {
            self.hot = None;
            self.cooling = None;
            self.tip = None;
            self.repaint();
        }
    }

    /// Its picture is on the way to the clipboard: the window stays as it
    /// is, taking no input, until the tray closes it at the copy's answer.
    pub fn set_copying(&mut self) {
        self.copying = true;
        self.tip = None;
        self.repaint();
    }

    pub fn is_copying(&self) -> bool { self.copying }

    /// Off screen while a Save As dialog is up, and back with the picture
    /// and its ink when the dialog is cancelled.
    pub fn set_hidden(&mut self, hidden: bool) {
        self.ask(HostAsk::Hide(hidden));
        self.host.visible = !hidden;
        if hidden { return; }
        // Showing the window again re-applies `WS_CAPTION | WS_BORDER` on
        // Windows; strip them again and force `redraw` to re-apply the region.
        if self.is_editor() {
            self.ask(HostAsk::StripFrame);
            self.cut.clear();
        }
        // Keys let go while the dialog had the keyboard never reached this
        // window; Shift or Ctrl would otherwise still read as held.
        self.mods = Mods::default();
        self.tip = None;
        self.ask(HostAsk::ClaimFocus);
        self.repaint();
    }

    /// Where a notice `size` big goes once this window closes, in
    /// virtual-screen pixels: centered under the selection, or just inside
    /// its foot when the screen ends there, on the selection's monitor.
    pub fn notice_spot(&self, size: (u32, u32)) -> Option<(i32, i32)> {
        let sel = self.panel_sel()?;
        let spot = spot_under(sel, self.panel_bounds(sel), size, self.ui());
        Some(vdesk::frame_to_virtual(self.window_origin(), spot))
    }

    /// Where a toast `size` big goes while the editor stays open (a Copy
    /// that keeps it), in virtual-screen pixels: never over the action bar.
    pub fn notice_spot_open(&self, size: (u32, u32)) -> Option<(i32, i32)> {
        let dev_sel = self.panel_sel()?;
        let (sel, bounds) = self.panel_space()?;
        let s = self.ui();
        let actions = self.actions();
        let row = super::panels::action_panel_origin(bounds, sel, actions);
        let row_dims = super::panels::action_panel_dims(actions);
        // In virtual-screen pixels, against the monitor rather than the
        // editor window, so the toast can sit on the desktop around it; the
        // panels laid out in chrome space come back to device pixels first.
        let origin = self.window_origin();
        let v = |r: Rect4| { let (x, y) = vdesk::frame_to_virtual(origin, (r.0, r.1)); (x, y, r.2, r.3) };
        let back = |r: Rect4| v(super::geometry::to_device_rect(r, s));
        let monitor = self.is_editor().then_some(self.host.monitor_rect);
        let screen = monitor.unwrap_or_else(|| v(self.panel_bounds(dev_sel)));
        // Clear of the tool column too (record mode shows none).
        let slots = self.tool_set().slots();
        let column = (self.mode != Mode::Record).then(|| {
            let o = super::panels::tool_panel_origin_for(slots, bounds, sel, self.actions());
            let (cw, ch) = super::panels::tool_panel_dims(slots);
            back((o.0, o.1, cw, ch))
        });
        Some(spot_open_clear_of(v(dev_sel), back((row.0, row.1, row_dims.0, row_dims.1)), column, screen, (size.0 as i32, size.1 as i32), s))
    }

    /// The editor is closing because its "Close without saving your
    /// marks?" was answered yes.
    pub fn closed_by_discard(&self) -> bool { self.closed_by_discard }

    /// The virtual-screen point under framebuffer (0, 0) now. The editor
    /// window may have been dragged since it opened, so it asks the window.
    fn window_origin(&self) -> (i32, i32) {
        if !self.is_editor() { return self.frame_origin; }
        self.host.origin
    }

    // Pointer, ink and painter are in frame (framebuffer) pixels; the
    // capture is in bitmap pixels; a pin wants virtual-screen pixels.
    // `virtual_desktop` does the arithmetic, these feed it.

    /// Read where the window really is before a frame. Nothing changes when
    /// the window manager honoured the placement; when it didn't (macOS
    /// with separate Spaces, a WM refusing negative positions) this keeps
    /// the crop, the pin and the magnifier on the pixels being looked at.
    /// A bitmap with no monitors (a video frame, the editor canvas) is
    /// drawn at framebuffer (0, 0) anyway and is skipped.
    pub(super) fn sync_frame_origin(&mut self) {
        if self.desktop.monitors().is_empty() { return; }
        let at = self.host.origin;
        if at != self.frame_origin {
            self.frame_origin = at;
            // The dim samples the capture through this offset.
            self.backdrop.invalidate();
        }
        if self.frame_origin != self.desktop.origin() && !self.origin_noted {
            self.origin_noted = true;
            let (dx, dy) = self.desktop.origin();
            let (fx, fy) = self.frame_origin;
            flashrail_core::detail!("the window manager put the overlay at {fx},{fy}, not the desktop's {dx},{dy}; selections are mapped through the difference");
        }
    }

    /// Where framebuffer (0, 0) is in the captured bitmap.
    pub(super) fn bitmap_offset(&self) -> (i32, i32) { vdesk::bitmap_offset(self.desktop.origin(), self.frame_origin) }

    /// The selection as a rectangle of the captured bitmap.
    pub(super) fn selection_in_bitmap(&self) -> Option<Rect4> {
        Some(vdesk::frame_rect_to_bitmap(self.desktop.origin(), self.frame_origin, self.selection?))
    }

    /// The frame rectangle the chrome near `point` lays itself out in: that
    /// point's monitor, clipped to the framebuffer, so panels, the
    /// magnifier and tips stay on the screen being worked on instead of
    /// flipping onto the next one. In the scrolling editor, the slice of
    /// the page on screen.
    pub(super) fn chrome_bounds(&self, point: (i32, i32)) -> Rect4 {
        let size = self.host.size;
        if let Some(page) = &self.page { return (0, page.view.y, size.0 as i32, page.view.view_h); }
        vdesk::monitor_bounds_in_frame(self.desktop.monitors(), self.frame_origin, size, point)
    }

    /// The chrome bounds for what hangs off the selection: the monitor
    /// holding its center.
    pub(super) fn panel_bounds(&self, sel: Rect4) -> Rect4 { self.chrome_bounds((sel.0 + sel.2 / 2, sel.1 + sel.3 / 2)) }

    /// This session's action row (each list says why it lacks what it lacks);
    /// Upload stands before Close in every row but the record picker's while
    /// an upload service is chosen.
    pub(super) fn actions(&self) -> &'static [Action] {
        let upload = upload_offered(&self.settings);
        match self.mode {
            Mode::Record => &RECORD_ACTIONS,
            m if m.locked() && upload => &LOCKED_ACTIONS_UPLOAD,
            m if m.locked() => &LOCKED_ACTIONS,
            _ if upload => &CAPTURE_ACTIONS_UPLOAD,
            _ => &CAPTURE_ACTIONS,
        }
    }

    /// The picture's rectangle: in the editor window the whole picture (a
    /// crop dims part of it but keeps it), elsewhere the selection.
    pub(super) fn picture_bounds(&self) -> Option<Rect4> {
        if self.is_editor() { self.picture.or(self.selection) } else { self.selection }
    }

    /// What the panels stand beside: the picture bounds, so a crop never
    /// moves them onto the picture. In the scrolling editor only the part
    /// of the picture on screen, less the action row's room at its foot, so
    /// the panels stay in view as the page scrolls.
    pub(super) fn panel_sel(&self) -> Option<Rect4> {
        let pic = self.picture_bounds()?;
        let Some(page) = &self.page else { return Some(pic) };
        let v = page.view;
        let s = self.ui();
        let top = (v.y + vdesk::to_device(EDITOR_EDGE as f32, s)).max(pic.1);
        let bottom = (v.y + v.view_h - action_room_at(s)).min(pic.1 + pic.3);
        Some((pic.0, top, pic.2, (bottom - top).max(1)))
    }

    /// Hand the region just let go to an editor window, or `None` to keep
    /// editing it here (it would not fit with its tools on the monitor, or
    /// the capture is not 1:1 with the screen). Its chrome takes the scale
    /// of the screen under the region's middle, as the window will.
    fn hand_off(&self) -> Option<OverlayOutcome> {
        let pic = vdesk::frame_rect_to_virtual(self.frame_origin, self.selection?);
        let picture = crop(&self.shot, self.selection_in_bitmap()?);
        let s = scale_on(&self.screen_scales, (pic.0 + pic.2 / 2, pic.1 + pic.3 / 2));
        Some(OverlayOutcome::Chosen(Box::new(chosen_for(picture, pic, self.desktop.monitors(), s)?)))
    }

    /// A region was just picked (a drag let go, a click, Ctrl+A). SCROLL
    /// follows and stitches it, TEXT and QR read it; otherwise the picker
    /// copies it and closes (copy only, or the reverse when `switch` says
    /// the switch key is held), hands it to an editor window, or keeps
    /// editing it in place when no editor window would fit.
    pub(super) fn finish_selection(&mut self, switch: bool) -> OverlayOutcome {
        let picker = self.is_picker();
        if picker && self.hover.mode == PickMode::Scroll {
            if let Some(sel) = self.selection {
                // SCROLL's own key, held as the part is clicked, flips what
                // follows.
                let flip = self.key_down(scroll_switch_key(&self.settings));
                return OverlayOutcome::Scroll(vdesk::frame_rect_to_virtual(self.frame_origin, sel), flip);
            }
        }
        if let (Some(kind), true) = (self.hover.mode.reads(), picker) {
            if let Some(r) = self.selection_in_bitmap() {
                let flip = self.qr_key_down();
                self.reading = Some(Reading { since: Instant::now(), flip });
                self.repaint();
                return OverlayOutcome::ReadText(crop(&self.shot, r), kind, flip);
            }
        }
        if picker {
            if let Some(sel) = self.selection { self.last_pick = Some(vdesk::frame_rect_to_virtual(self.frame_origin, sel)); }
            if after_release(&self.settings, switch) == AfterRelease::CopyAndClose {
                if let Some(r) = self.selection_in_bitmap() {
                    // Decided here, before any frame: the window shows only
                    // the frozen screen until it closes (Brandon 2026-11-29:
                    // with Copy only, "a quick flash of the editor tools"
                    // came before it closed).
                    self.plain = true;
                    return OverlayOutcome::Copied(crop(&self.shot, r));
                }
            }
            if !self.settings.capture.resizable_selection {
                if let Some(handed) = self.hand_off() { return handed; }
            } else if self.settings.after_mode() == AfterCapture3::CopyAndEdit && !switch {
                if let Some(r) = self.selection_in_bitmap() {
                    self.repaint();
                    return OverlayOutcome::CopiedOpen(crop(&self.shot, r));
                }
            }
        }
        self.repaint();
        OverlayOutcome::Continue
    }

    /// `base` (frame pixels) cut from the capture with the ink on screen
    /// painted over it, in its own pixels. Pixelate samples a copy taken
    /// before any ink, so the order things are drawn in never changes what
    /// it shows.
    pub(super) fn inked(&self, base: Rect4) -> Image {
        let mut img = crop(&self.shot, vdesk::frame_rect_to_bitmap(self.desktop.origin(), self.frame_origin, base));
        let pristine = img.clone();
        let (dx, dy) = (-base.0 as f32, -base.1 as f32);
        let moved: Vec<_> = self.ink.iter().filter(|a| self.shows(a)).map(|a| flashrail_core::markup::edit::translated(a, dx, dy)).collect();
        let bounds = (0, 0, img.width() as i32, img.height() as i32);
        painter::render_all(&mut ImageSurface(&mut img), moved.iter(),
                            &painter::Pass { source: Some(&pristine), src_offset: (0, 0), bounds });
        img
    }

    /// The finished picture: the selection with its ink, the same pixels
    /// for every way of finishing. The ink is painted on the whole picture
    /// (past a crop, in the editor window) and cut to the selection last,
    /// so a lens or a pixelation near the crop's edge reads what it showed
    /// on screen. In a video only the ink showing at the playhead goes in.
    fn compose_final(&self) -> Option<Image> {
        if self.state != State::Ready { return None; }
        let sel = self.selection?;
        let base = self.picture_bounds().unwrap_or(sel);
        let img = self.inked(base);
        Some(if base == sel { img } else { crop(&img, (sel.0 - base.0, sel.1 - base.1, sel.2, sel.3)) })
    }

    /// Enter, Save, Ctrl+S, a right click. Record mode records instead. A
    /// video hands back its ink and frame; the burn thread builds the
    /// overlays (`compose_overlay_groups`), since each timed run may need
    /// an ffmpeg seek that would freeze the event loop here.
    pub(super) fn commit(&mut self) -> OverlayOutcome {
        if self.mode == Mode::Record { return self.commit_as_record(); }
        if let Some(clip) = &self.clip {
            if self.state != State::Ready { return OverlayOutcome::Continue; }
            return OverlayOutcome::AcceptedVideo(VideoCommit {
                annotations: self.ink.clone(),
                frame: self.shot.clone(),
                frame_t: clip.frame_t,
                duration: clip.duration,
            });
        }
        self.compose_final().map_or(OverlayOutcome::Continue, OverlayOutcome::Accepted)
    }

    /// The soak build's copy: what the Copy button answers.
    #[cfg(feature = "soak")]
    pub(crate) fn soak_copy(&mut self) -> OverlayOutcome { self.commit_as_copy() }

    pub(super) fn commit_as_copy(&mut self) -> OverlayOutcome {
        let Some(img) = self.compose_final() else { return OverlayOutcome::Continue };
        if self.settings.capture.close_after_copy { return OverlayOutcome::Copied(img); }
        // Nothing closes; the tray's toast says it worked, clear of the bar.
        OverlayOutcome::CopiedOpen(img)
    }

    /// Copy the words in the picture as it looks now (a blurred name stays
    /// unread). The editor stays; the tray says what was copied.
    pub(super) fn commit_as_text(&mut self) -> OverlayOutcome {
        self.compose_final().map_or(OverlayOutcome::Continue, |img| OverlayOutcome::ReadText(img, ReadKind::Text, false))
    }

    /// Upload: the picture as Copy gives it, with no output frame. The editor
    /// stays; the host says the link or why there is none.
    pub(super) fn commit_as_upload(&mut self) -> OverlayOutcome {
        self.compose_final().map_or(OverlayOutcome::Continue, OverlayOutcome::Upload)
    }

    /// Save As. A video's Save burns the clip, which has no format to pick,
    /// and record mode saves nothing: there it is the plain finish.
    pub(super) fn commit_as_save_as(&mut self) -> OverlayOutcome {
        if matches!(self.mode, Mode::Video | Mode::Record) { return self.commit(); }
        self.compose_final().map_or(OverlayOutcome::Continue, OverlayOutcome::SaveAs)
    }

    /// The selection as what to record (`record_pick`). No picture: the
    /// rectangle is all this session makes; the tray clamps and rounds a
    /// region. Only the record picker has Screen and All screens to read
    /// whole; the capture window's Record records its selection.
    pub(super) fn commit_as_record(&mut self) -> OverlayOutcome {
        let Some(sel) = self.selection.filter(|_| self.state == State::Ready) else { return OverlayOutcome::Continue };
        let mode = if self.mode == Mode::Record { self.hover.mode.available(self.screens()) } else { PickMode::Auto };
        OverlayOutcome::Record(self.record_pick_for(mode, Some(sel)))
    }

    /// Enter in the record picker with nothing picked yet: what the bar's
    /// mode lights, or in Region the Capture area setting.
    pub(super) fn record_unpicked(&mut self) -> OverlayOutcome {
        let mode = self.hover.mode.available(self.screens());
        OverlayOutcome::Record(self.record_pick_for(mode, None))
    }

    fn record_pick_for(&self, mode: PickMode, sel: Option<Rect4>) -> RecordPick {
        let size = self.host.size;
        let whole = (0, 0, size.0 as i32, size.1 as i32);
        let at = sel.map_or(self.pointer, |r| (r.0 + r.2 / 2, r.1 + r.3 / 2));
        record_pick(mode, sel, self.chrome_bounds(at), whole, self.pointer, record_area(&self.settings), self.frame_origin)
    }

    /// The pin opens over the region it was cut from. Its window is placed
    /// in virtual-screen pixels, which the selection only equals on one
    /// unscaled screen at the origin, so the selection is lifted through
    /// the framebuffer's origin (negative on a monitor left of or above the
    /// primary), or through where the editor window is now.
    pub(super) fn commit_as_pin(&mut self) -> OverlayOutcome {
        let Some(sel) = self.selection else { return OverlayOutcome::Continue };
        let at = vdesk::frame_to_virtual(self.window_origin(), (sel.0, sel.1));
        let Some(rendered) = self.compose_final() else { return OverlayOutcome::Continue };
        let source = (!self.ink.is_empty()).then(|| {
            let base = crop(&self.shot, vdesk::frame_rect_to_bitmap(self.desktop.origin(), self.frame_origin, sel));
            let (dx, dy) = (-sel.0 as f32, -sel.1 as f32);
            let ink = self.ink.iter()
                .filter(|a| self.shows(a))
                .map(|a| flashrail_core::markup::edit::translated(a, dx, dy))
                .collect();
            Box::new(PinEditable { base, ink })
        });
        OverlayOutcome::Pinned(PinPayload { rendered, source }, at)
    }
}

/// A monitor (virtual-screen pixels) and its display scale.
pub(super) type ScreenScale = (Rect4, f32);

/// The scale of the monitor holding the virtual-screen point `p` among
/// `screens` (each with its own scale), or of the nearest one off them all
/// (a gap between monitors of different sizes); 1 with none.
pub(super) fn scale_on(screens: &[ScreenScale], p: (i32, i32)) -> f32 {
    let off = |&((x, y, w, h), _): &ScreenScale| {
        let dx = (x - p.0).max(p.0 - (x + w - 1)).max(0) as i64;
        let dy = (y - p.1).max(p.1 - (y + h - 1)).max(0) as i64;
        dx * dx + dy * dy
    };
    screens.iter().min_by_key(|s| off(s)).map_or(1.0, |&(_, s)| flashrail_core::display_map::sanitize_scale(s))
}

/// What the record picker records. `sel` is the picked rectangle (`None`:
/// Enter before anything was picked), `screen` the monitor under it (or
/// under `pointer` with nothing picked) and `whole` every monitor, all in
/// frame pixels; `mode` is the bar's mode as offered. Screen's whole
/// monitor records that monitor and All screens' whole desktop records every
/// one, read whole by the session; any other rectangle (a drag, a window
/// clicked, a pick resized) is a region. With nothing picked Screen and All
/// screens record what they light, and Region the Capture area setting
/// (`area`), so the shortcut then Enter records as the shortcut alone used
/// to. Frame pixels go out as virtual-screen ones through `origin`.
pub(super) fn record_pick(mode: PickMode, sel: Option<Rect4>, screen: Rect4, whole: Rect4, pointer: (i32, i32),
                          area: RecordArea, origin: (i32, i32)) -> RecordPick {
    let center = |r: Rect4| vdesk::frame_to_virtual(origin, (r.0 + r.2 / 2, r.1 + r.3 / 2));
    match sel {
        Some(r) if mode == PickMode::AllScreens && r == whole => RecordPick::AllScreens,
        Some(r) if mode == PickMode::Screen && r == screen => RecordPick::Screen(center(r)),
        Some(r) => RecordPick::Region(vdesk::frame_rect_to_virtual(origin, r)),
        None => match mode {
            PickMode::AllScreens => RecordPick::AllScreens,
            // One screen is every screen: it records as Screen.
            PickMode::Auto if area == RecordArea::All && screen != whole => RecordPick::AllScreens,
            _ => RecordPick::Screen(vdesk::frame_to_virtual(origin, pointer)),
        },
    }
}

/// What a release in the picker leads to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AfterRelease {
    /// The picture is copied and the window closes, showing nothing of the
    /// editor on the way.
    CopyAndClose,
    /// The editor opens on it (copied first or not).
    Editor,
}

/// The release's answer under `settings`, the editor's switch key held at
/// the release or not: Copy only copies and closes unless the switch is
/// held, the others open the editor unless it is.
pub(super) fn after_release(settings: &Screenshot, switch_held: bool) -> AfterRelease {
    if settings.opens_editor(switch_held) { AfterRelease::Editor } else { AfterRelease::CopyAndClose }
}

#[cfg(test)]
mod release_tests {
    use super::*;
    use flashrail_core::preferences::AfterCapture;

    #[test]
    fn copy_only_closes_unless_the_switch_is_held_and_the_others_open_the_editor_unless_it_is() {
        let mut s = Screenshot::default();
        for (after, plain, held) in [
            (AfterCapture3::CopyOnly, AfterRelease::CopyAndClose, AfterRelease::Editor),
            (AfterCapture3::CopyAndEdit, AfterRelease::Editor, AfterRelease::CopyAndClose),
            (AfterCapture3::Edit, AfterRelease::Editor, AfterRelease::CopyAndClose),
        ] {
            s.after = if after == AfterCapture3::CopyOnly { AfterCapture::Copy } else { AfterCapture::Edit };
            s.capture.copy_and_edit = after == AfterCapture3::CopyAndEdit;
            assert_eq!(after_release(&s, false), plain, "{after:?}");
            assert_eq!(after_release(&s, true), held, "{after:?} with the switch held");
        }
    }

    /// The frame a copy-and-close release shows until the window goes is the
    /// frozen screen itself, undimmed: no selection, no dimming, no tools.
    #[test]
    fn the_plain_frame_is_the_frozen_screen_undimmed() {
        let (w, h) = (64usize, 40usize);
        let rgba: Vec<u8> = (0..w * h).flat_map(|i| [(i % 251) as u8, (i * 7 % 253) as u8, (i * 13 % 241) as u8, 255]).collect();
        let shot = crate::ui::capture::backdrop::Shot { rgba: &rgba, width: w, height: h, offset: (0, 0) };
        let mut backdrop = crate::ui::capture::backdrop::Backdrop::default();
        let frame = plain_frame(&mut backdrop, w, h, &shot).to_vec();
        for (i, px) in frame.iter().enumerate() {
            let [r, g, b, _] = [rgba[4 * i], rgba[4 * i + 1], rgba[4 * i + 2], 255];
            assert_eq!(px & 0xFF_FFFF, (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b), "pixel {i}");
        }
    }
}

/// The frame a copy-and-close release shows (`Overlay::plain`): the frozen
/// screen, undimmed, nothing over it.
pub(super) fn plain_frame<'a>(backdrop: &'a mut crate::ui::capture::backdrop::Backdrop, w: usize, h: usize, shot: &crate::ui::capture::backdrop::Shot) -> &'a [u32] {
    backdrop.frame(w, h, shot, Some((0, 0, w as i32, h as i32)))
}

#[cfg(test)]
mod record_pick_tests {
    use super::*;

    /// Two 1920 x 1080 monitors side by side, the framebuffer's (0, 0) at
    /// the virtual desktop's (-1920, 0).
    const LEFT: Rect4 = (0, 0, 1920, 1080);
    const WHOLE: Rect4 = (0, 0, 3840, 1080);
    const ORIGIN: (i32, i32) = (-1920, 0);

    /// Brandon's two screens: the 150 % 4K at the origin and the 200 %
    /// portrait to its left; a point takes the scale of the screen under it,
    /// or the nearest one.
    #[test]
    fn the_chrome_takes_the_scale_of_the_screen_under_it() {
        let screens = [((0, 0, 3840, 2160), 1.5), ((-1800, 0, 1800, 2880), 2.0)];
        assert_eq!(scale_on(&screens, (1920, 1080)), 1.5);
        assert_eq!(scale_on(&screens, (-900, 2500)), 2.0);
        assert_eq!(scale_on(&screens, (0, 0)), 1.5);
        assert_eq!(scale_on(&screens, (-1, 0)), 2.0);
        assert_eq!(scale_on(&screens, (2000, 2700)), 1.5, "below the 4K, off every screen: the nearest");
        assert_eq!(scale_on(&[], (5, 5)), 1.0);
    }

    #[test]
    fn each_mode_maps_to_its_capture_target() {
        let pick = |mode, sel| record_pick(mode, sel, LEFT, WHOLE, (300, 200), RecordArea::Monitor, ORIGIN);
        // Screen's click took the monitor: it records that monitor, by its middle.
        assert_eq!(pick(PickMode::Screen, Some(LEFT)), RecordPick::Screen((-960, 540)));
        assert_eq!(pick(PickMode::AllScreens, Some(WHOLE)), RecordPick::AllScreens);
        // A drag, a window clicked, or a pick resized afterwards: a region.
        assert_eq!(pick(PickMode::Auto, Some((100, 50, 640, 360))), RecordPick::Region((-1820, 50, 640, 360)));
        assert_eq!(pick(PickMode::Screen, Some((0, 0, 1900, 1080))), RecordPick::Region((-1920, 0, 1900, 1080)));
        assert_eq!(pick(PickMode::AllScreens, Some(LEFT)), RecordPick::Region((-1920, 0, 1920, 1080)));
        // Region's click on the bare desktop took the monitor's rectangle: still a region.
        assert_eq!(pick(PickMode::Auto, Some(LEFT)), RecordPick::Region((-1920, 0, 1920, 1080)));
    }

    #[test]
    fn enter_with_nothing_picked_records_the_lit_mode_or_the_capture_area() {
        let enter = |mode, area, screen| record_pick(mode, None, screen, WHOLE, (300, 200), area, ORIGIN);
        assert_eq!(enter(PickMode::Screen, RecordArea::All, LEFT), RecordPick::Screen((-1620, 200)), "the pointer's monitor");
        assert_eq!(enter(PickMode::AllScreens, RecordArea::Monitor, LEFT), RecordPick::AllScreens);
        assert_eq!(enter(PickMode::Auto, RecordArea::Monitor, LEFT), RecordPick::Screen((-1620, 200)));
        assert_eq!(enter(PickMode::Auto, RecordArea::All, LEFT), RecordPick::AllScreens);
        // One monitor: All monitors records it as Screen.
        assert_eq!(enter(PickMode::Auto, RecordArea::All, WHOLE), RecordPick::Screen((-1620, 200)));
    }
}

#[cfg(test)]
mod upload_tests {
    use super::super::event::{EdButton, EdEvent};
    use super::super::panels::{
        action_panel_origin, action_rects, slot_rect, tool_panel_origin, tool_panel_origin_for, PanelHot,
    };
    use super::*;

    fn with_provider(provider: &str) -> Screenshot {
        let mut s = Screenshot::default();
        s.upload.provider = provider.to_owned();
        s
    }

    fn editor(settings: Screenshot) -> Overlay {
        let picture = ImageBuffer::from_pixel(400, 300, Rgba([200, 120, 40, 255]));
        let placement = EditorPlacement { pos: (100, 80), size: (900, 700), picture_at: (250, 200), scale: 1.0 };
        Overlay::new_for_editor(HostFacts::headless((100, 80), (900, 700)), None, ChosenRegion { picture, placement }, settings)
    }

    fn picker(settings: Screenshot) -> Overlay {
        let (w, h) = (640u32, 480u32);
        let shot = ImageBuffer::from_pixel(w, h, Rgba([30, 60, 90, 255]));
        Overlay::new(HostFacts::headless((0, 0), (w, h)), None, DesktopGeometry::bitmap(w, h), shot, None, settings)
    }

    #[test]
    fn the_bar_has_no_upload_unless_an_upload_service_is_chosen() {
        for (provider, offered) in [("", false), ("none", false), (" ", false), ("unheard-of", false), ("imgur", true), ("custom", true)] {
            let settings = with_provider(provider);
            assert_eq!(upload_offered(&settings), offered, "{provider:?}");
            for (what, me) in [("editor", editor(settings.clone())), ("capture", picker(settings.clone()))] {
                assert_eq!(me.actions().contains(&Action::Upload), offered, "{what} with {provider:?}");
            }
        }
        let off = editor(Screenshot::default());
        assert_eq!(off.actions(), &LOCKED_ACTIONS[..], "SF's own bar");
        assert_eq!(picker(Screenshot::default()).actions(), &CAPTURE_ACTIONS[..], "SF's own bar");
    }

    #[test]
    fn upload_stands_just_before_close_in_a_capture_and_a_locked_picture_and_never_in_the_record_picker() {
        let on = with_provider("imgur");
        for (what, me) in [("editor", editor(on.clone())), ("capture", picker(on.clone()))] {
            let actions = me.actions();
            let at = actions.iter().position(|&a| a == Action::Upload).unwrap_or_else(|| panic!("{what} offers Upload"));
            assert_eq!(actions[at + 1], Action::Close, "{what}: just before Close");
            assert_eq!(actions.len(), if what == "editor" { 5 } else { 6 }, "{what}");
        }
        let mut record = picker(on);
        record.mode = Mode::Record;
        assert_eq!(record.actions(), &RECORD_ACTIONS[..]);
    }

    #[test]
    fn adopting_settings_adds_and_removes_the_upload_slot_and_asks_for_a_frame_only_then() {
        let mut me = editor(Screenshot::default());
        me.take_asks();
        me.adopt_settings(&with_provider("imgur"));
        assert!(me.actions().contains(&Action::Upload), "added");
        assert!(me.take_asks().contains(&HostAsk::Redraw), "the bar is drawn again");
        me.adopt_settings(&with_provider("custom"));
        assert!(me.actions().contains(&Action::Upload), "still there");
        assert!(!me.take_asks().contains(&HostAsk::Redraw), "the bar did not change");
        me.adopt_settings(&Screenshot::default());
        assert!(!me.actions().contains(&Action::Upload), "removed");
        assert!(me.take_asks().contains(&HostAsk::Redraw), "the bar is drawn again");
    }

    #[test]
    fn the_column_stands_where_snapflare_puts_it_with_upload_off_and_clear_of_the_wider_row_with_it_on() {
        let sel = (540, 0, 100, 30);
        let place = |settings: Screenshot| {
            let mut me = picker(settings);
            me.selection = Some(sel);
            me.state = State::Ready;
            me
        };
        let off = place(Screenshot::default());
        let (sel_c, bounds) = off.panel_space().unwrap();
        let slots = off.tool_set().slots();
        let snapflare = tool_panel_origin(slots, bounds, sel_c);
        assert_eq!(tool_panel_origin_for(slots, bounds, sel_c, off.actions()), snapflare);

        let mut on = place(with_provider("imgur"));
        let widened = tool_panel_origin_for(slots, bounds, sel_c, on.actions());
        assert!(widened.0 < snapflare.0, "the wider row pushes the column further left");
        let row = action_panel_origin(bounds, sel_c, on.actions());
        let (cw, _) = super::super::panels::tool_panel_dims(slots);
        assert!(widened.0 + cw <= row.0, "the column clears the row with Upload");

        for i in 0..slots.len() {
            let (x, y, w, h) = slot_rect(slots, widened, i);
            on.pointer = (x + w / 2, y + h / 2);
            assert!(matches!(on.hot_button(), Some(PanelHot::Slot(n)) if n == i), "slot {i} is hit where it is drawn");
        }
    }

    #[test]
    fn pressing_upload_answers_with_the_picture_and_leaves_the_editor_open() {
        let mut me = editor(with_provider("imgur"));
        let (sel, bounds) = me.panel_space().unwrap();
        let actions = me.actions();
        let at = actions.iter().position(|&a| a == Action::Upload).unwrap();
        let (x, y, w, h) = action_rects(action_panel_origin(bounds, sel, actions), actions)[at];
        me.handle_event(EdEvent::CursorMoved(x + w / 2, y + h / 2));
        match me.handle_event(EdEvent::Mouse { button: EdButton::Left, pressed: true }) {
            OverlayOutcome::Upload(picture) => assert_eq!(picture.dimensions(), (400, 300)),
            _ => panic!("the Upload button answers Upload"),
        }
        assert_eq!(me.state, State::Ready, "the editor is still there");
        assert!(!me.is_copying());
    }
}
