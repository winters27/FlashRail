//! The tools: taking one up and putting it down, its flyout's controls
//! (sliders, palettes, swatches, the spectrum, the eyedropper, Step's and
//! Highlight's looks), what each tool's first press makes, and the words
//! Highlight reads off the picture.
//!
//! Picking a tool slides its settings out beside its button; picking it
//! again tucks them away. Each tool keeps its own color and width
//! (`settings.tool_styles`), and the session saves them back when a
//! control is let go.

use flashrail_core::markup::mark::{in_reading_order, span, word_at};
use flashrail_core::markup::{
    Annotation, AnnotationKind, MarkLook, Palettes, Point2, Rect, Rgba as Color, StepPart, StepShape,
};
use flashrail_core::preferences::ToolStyle;

use super::chrome::{pixel_at, InkSlot};
use super::flyout::{
    flyout_layout, has_colors, has_flyout, shifted, slider_track, spectrum_color, tool_stroke, Slider, FLYOUT_GAP,
};
use super::paint::word;
use super::geometry::{crop, rect_contains, Rect4};
use super::panels::{flyout_foot, slot_rect, tool_panel_dims, tool_panel_origin_for, ToolSlot};
use super::*;

/// How far beside a word a Highlight press still takes it.
const MARK_REACH: f32 = 14.0;
/// How near the open flyout's centred top or foot must come to the column's
/// to sit level with it instead.
const FLYOUT_SNAP: i32 = 8;

/// The flyout's top `y`, level with the column's `top` (or its top for a
/// foot level with the column's, `foot`) when it comes within
/// `FLYOUT_SNAP` of one and that still fits the monitor's `lo..=hi`: a near
/// miss reads as slightly off (the 3 px the live polish pass found).
fn level_with_column(y: i32, top: i32, foot: i32, (lo, hi): (i32, i32)) -> i32 {
    [top, foot].into_iter().find(|&e| (y - e).abs() <= FLYOUT_SNAP && (lo..=hi).contains(&e)).unwrap_or(y)
}

/// Where a flyout `w` wide hangs off the column at `col` (`col_w` wide) on a
/// monitor spanning `(left, width)`: its left edge, and whether that is the
/// column's right. On the side away from the selection (`right`) where it
/// fits, else the other side, so it is never off the screen: with the whole
/// screen captured the column stands at the screen's edge and its flyouts
/// opened past it (Brandon 2026-11-29). With room on neither, against the
/// monitor's edge on the roomier one.
pub(super) fn flyout_side(col: i32, col_w: i32, w: i32, (left, width): (i32, i32), right: bool) -> (i32, bool) {
    let (on_left, on_right) = (col - FLYOUT_GAP - w, col + col_w + FLYOUT_GAP);
    let (fits_left, fits_right) = (on_left >= left, on_right + w <= left + width);
    let side = match (fits_left, fits_right) {
        (true, true) => right,
        (false, false) => left + width - (col + col_w) >= col - left,
        (_, fits) => fits,
    };
    if side { (on_right.min(left + width - w).max(left), true) } else { (on_left.max(left), false) }
}

/// What a press on the ink slot does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum InkPress {
    /// Nothing in hand: pick this tool up (its flyout opens with it).
    PickUp(Tool),
    /// A colored tool in hand: open or close its flyout.
    Toggle(Tool),
    /// A tool that takes no color: nothing.
    Inert,
}

/// The ink slot's press for the tool in hand (`None`: nothing) and the last
/// colored tool.
pub(super) fn ink_press(in_hand: Option<Tool>, ink_tool: Tool) -> InkPress {
    match in_hand {
        None => InkPress::PickUp(ink_tool),
        Some(t) if has_colors(t) => InkPress::Toggle(t),
        Some(_) => InkPress::Inert,
    }
}

/// Whose color the slot shows, and whether it is live (dimmed and inert
/// while the tool in hand takes no color).
pub(super) fn ink_shows(in_hand: Option<Tool>, ink_tool: Tool) -> (Tool, bool) {
    match in_hand {
        Some(t) if has_colors(t) => (t, true),
        Some(_) => (ink_tool, false),
        None => (ink_tool, true),
    }
}

/// The last colored tool once `picked` is taken up.
pub(super) fn next_ink_tool(ink_tool: Tool, picked: Tool) -> Tool { if has_colors(picked) { picked } else { ink_tool } }

impl Overlay {
    /// `t` from its button or its key: its own color and width, its flyout
    /// out (or tucked away when it already is).
    pub(super) fn pick_tool(&mut self, t: Tool) {
        // A tool this session doesn't show can't be reached by its key either.
        if !self.tool_set().has(t) { return; }
        // In the editor window the tools toggle: the one in hand, picked
        // again, goes down, and the picture moves the window again.
        // (Not while marks are moved: then it is how drawing goes on.)
        if self.is_editor() && self.armed && t == self.tool && !self.select.on {
            self.put_tool_down();
            return;
        }
        self.armed = true;
        self.ink_tool = next_ink_tool(self.ink_tool, t);
        let slide_out = has_flyout(t) && self.flyout != Some(t);
        if t != self.tool {
            self.stroke = tool_stroke(&self.settings, t);
            if t == Tool::Step { self.step_part = self.step_look.shape.accent_part(); }
            self.tool = t;
            self.show_palette_of_color();
            // The next capture opens on this tool (never on Crop).
            if t.can_open_with() {
                self.settings.capture.last_tool = t.name().to_owned();
                self.note_settings();
            }
        }
        self.leave_select_mode();
        self.flyout = slide_out.then_some(t);
        if slide_out { self.flyout_since = Instant::now(); }
        self.stop_picking();
        // The pointer hasn't moved, so the tip from before the click would
        // stay up, on top of the flyout; and a slider it was on may be
        // another now (or none), its lifted thumb and sample card with it.
        self.refresh_tip();
        self.refresh_grip();
        self.repaint();
    }

    /// The ink slot as it shows now: the color of the tool in hand when it
    /// draws in one (Step's picked part), else the last colored tool's,
    /// dimmed and inert while the tool in hand takes none.
    pub(super) fn ink_slot(&self) -> InkSlot {
        let (shown, live) = ink_shows(self.armed.then_some(self.tool), self.ink_tool);
        InkSlot { color: self.ink_color_of(shown), live }
    }

    fn ink_color_of(&self, t: Tool) -> u32 {
        if t == Tool::Step { return word(self.step_look.part(self.step_part)); }
        if t == self.tool { return word(self.stroke.color); }
        word(tool_stroke(&self.settings, t).color)
    }

    /// A click on the ink slot: with nothing in hand it picks up the last
    /// colored tool (its flyout opens with it); with a colored tool it opens
    /// or closes that tool's flyout; with a colorless one it does nothing.
    pub(super) fn press_ink_slot(&mut self) {
        match ink_press(self.armed.then_some(self.tool), self.ink_tool) {
            InkPress::PickUp(t) => self.pick_tool(t),
            InkPress::Toggle(t) => {
                if self.flyout == Some(t) {
                    self.flyout = None;
                } else {
                    self.flyout = Some(t);
                    self.flyout_since = Instant::now();
                    self.show_palette_of_color();
                }
                self.stop_picking();
                self.refresh_tip();
                self.repaint();
            }
            InkPress::Inert => {}
        }
    }

    /// No tool in hand (the editor window): the flyout tucks away and a
    /// drag on the picture moves the window.
    pub(super) fn put_tool_down(&mut self) {
        self.armed = false;
        self.flyout = None;
        self.eyedropper = false;
        self.leave_select_mode();
        self.refresh_tip();
        self.update_cursor();
        self.repaint();
    }

    /// Turn the flyout to the palette holding the tool's color, so its
    /// swatch is the one ringed; left as it is when the shown palette has
    /// the color, or none does.
    pub(super) fn show_palette_of_color(&mut self) {
        let palettes = &Palettes::ALL;
        let has_it = |i: usize| palettes[i].colors.contains(&self.stroke.color);
        if has_it(self.palette.min(palettes.len() - 1)) { return; }
        if let Some(i) = (0..palettes.len()).find(|&i| has_it(i)) { self.palette = i; }
    }

    /// The open flyout: its rectangle, whether it hangs off the column's
    /// right (else left), and its tool button's middle as a distance down
    /// from its top, for the pointer. Centered on the button, kept on the
    /// monitor. In chrome space.
    pub(super) fn flyout_rect(&self) -> Option<(Rect4, bool, i32)> {
        let tool = self.flyout?;
        if self.mode == Mode::Record { return None; }
        let (sel, bounds) = self.panel_space()?;
        let slots = self.tool_set().slots();
        let origin = tool_panel_origin_for(slots, bounds, sel, self.actions());
        let index = slots.iter().position(|s| *s == ToolSlot::Tool(tool))?;
        let (_, button_y, _, button_h) = slot_rect(slots, origin, index);
        let layout = flyout_layout(tool);
        let (w, h) = (layout.w, layout.h);
        let (x, on_right) = flyout_side(origin.0, tool_panel_dims(slots).0, w, (bounds.0, bounds.2), origin.0 >= sel.0 + sel.2);
        let mid = button_y + button_h / 2;
        let foot = flyout_foot(bounds, sel, self.actions(), (x, w), mid);
        let (lo, hi) = (bounds.1, (foot - h).max(bounds.1));
        let y = level_with_column((mid - h / 2).clamp(lo, hi), origin.1, origin.1 + tool_panel_dims(slots).1 - h, (lo, hi));
        Some(((x, y, w, h), on_right, mid - y))
    }

    /// The slider row under the pointer, when it is on the open flyout.
    pub(super) fn slider_at_pointer(&self) -> Option<(Slider, Rect4)> {
        let (r, ..) = self.flyout_rect()?;
        let p = self.cp();
        if !rect_contains(r, p) { return None; }
        flyout_layout(self.flyout?).sliders.into_iter()
            .map(|(s, row)| (s, shifted(row, (r.0, r.1))))
            .find(|(_, row)| rect_contains(*row, p))
    }

    /// The sample stroke card for `slider` on the open flyout (hovered or
    /// dragged), when it shapes a line the card can show.
    pub(super) fn sample_card(&self, slider: Slider) -> Option<super::flyout::SampleCard> {
        use super::flyout::{card_size, mark_height, mark_width, sample_card_rect, shows_sample, SampleCard};
        let tool = self.flyout?;
        if !shows_sample(tool, slider) { return None; }
        let (flyout, on_right, _) = self.flyout_rect()?;
        let (sel, bounds) = self.panel_space()?;
        let slots = self.tool_set().slots();
        let origin = tool_panel_origin_for(slots, bounds, sel, self.actions());
        let (cw, ch) = tool_panel_dims(slots);
        let row = flyout_layout(tool).sliders.into_iter().find(|(s, _)| *s == slider)?.1;
        let stroke = self.stroke;
        let opacity = self.settings.capture.marker_opacity;
        // The line as it will be drawn (Marker's is wider than its Size), in
        // chrome pixels.
        let line = mark_width(tool, stroke, opacity) / self.ui();
        let size = card_size(mark_height(tool, line));
        let rect = sample_card_rect(flyout, on_right, (origin.0, origin.1, cw, ch), shifted(row, (flyout.0, flyout.1)), size, bounds)?;
        Some(SampleCard { rect, tool, stroke, opacity })
    }

    /// The slider a press would take hold of here: a flyout slider's row,
    /// or the video timeline's bar off its chip (where a press seeks).
    fn grip_under_pointer(&self) -> Option<GripAt> {
        if let Some((s, _)) = self.slider_at_pointer() { return Some(GripAt::Slider(s)); }
        self.timeline_len()?;
        let bar = super::video::timeline_bar_rect(self.pointer_bounds());
        let p = self.cp();
        (rect_contains(bar, p) && !rect_contains(super::video::timeline_chip_rect(bar), p)).then_some(GripAt::Playhead)
    }

    /// How `at`'s thumb is drawn this frame: held while it is dragged,
    /// lifted under the pointer.
    pub(super) fn grip(&self, at: GripAt) -> super::glass::Grip {
        use super::glass::Grip;
        let held = match self.held {
            Some(Held::Slider(s)) => Some(GripAt::Slider(s)),
            Some(Held::Playhead) => Some(GripAt::Playhead),
            _ => None,
        };
        if held == Some(at) { Grip::Held } else if held.is_none() && self.grip_hot == Some(at) { Grip::Hover } else { Grip::Rest }
    }

    /// Note the slider under the pointer; true when it changed, so the
    /// thumb it lifts (or lets down) is redrawn.
    pub(super) fn refresh_grip(&mut self) -> bool {
        let now = self.grip_under_pointer();
        std::mem::replace(&mut self.grip_hot, now) != now
    }

    /// A press on the flyout's colors: a swatch is the tool's color now, an
    /// arrow turns the palette, the spectrum starts a color drag, the
    /// eyedropper arms or disarms. `true` when it was one of those.
    pub(super) fn press_flyout_colors(&mut self) -> bool {
        let Some(((fx, fy, ..), ..)) = self.flyout_rect() else { return false };
        let Some(block) = self.flyout.and_then(|t| flyout_layout(t).colors) else { return false };
        let p = self.cp();
        let hit = |r: Rect4| rect_contains(shifted(r, (fx, fy)), p);
        if hit(block.eyedropper) {
            self.eyedropper = !self.eyedropper;
            // The editor window holds only its picture; to pick from the
            // whole screen it asks for a color pick over it.
            self.wants_screen_pick = self.eyedropper && self.is_editor();
            self.tip = None;
            self.update_cursor();
            self.repaint();
            return true;
        }
        if hit(block.spectrum) {
            self.held = Some(Held::Spectrum);
            self.color_from_spectrum();
            return true;
        }
        let count = Palettes::ALL.len();
        if hit(block.prev) {
            self.palette = (self.palette + count - 1) % count;
            self.settings.capture.palette_index = self.palette as i32;
        } else if hit(block.next) {
            self.palette = (self.palette + 1) % count;
            self.settings.capture.palette_index = self.palette as i32;
        } else if let Some(i) = block.swatches.iter().position(|r| hit(*r)) {
            self.set_color(Palettes::get(self.palette).colors[i]);
        } else {
            return false;
        }
        self.save_sliders();
        self.repaint();
        true
    }

    /// A press on Highlight's looks or Step's controls: a look tile is the
    /// next highlight's look; a shape tile is the next marker's shape (in
    /// the same main color), a part chip points the colors at that part,
    /// the switch turns the shadow on or off. `true` when it was one.
    pub(super) fn press_flyout_looks(&mut self) -> bool {
        let Some(((fx, fy, ..), ..)) = self.flyout_rect() else { return false };
        let Some(layout) = self.flyout.map(flyout_layout) else { return false };
        let p = self.cp();
        let hit = |r: &Rect4| rect_contains(shifted(*r, (fx, fy)), p);
        if let Some(tiles) = layout.looks {
            let Some(i) = tiles.iter().position(hit) else { return false };
            self.mark_style = MarkStyle::ALL[i];
            self.save_sliders();
            self.repaint();
            return true;
        }
        let Some(panel) = layout.step else { return false };
        if let Some(i) = panel.tiles.iter().position(hit) {
            let shape = StepShape::ALL[i];
            if shape != self.step_look.shape { self.step_look = self.step_look.with_shape(shape); }
            self.step_part = shape.accent_part();
        } else if let Some(i) = panel.parts.iter().position(hit) {
            let part = StepPart::ALL[i];
            // A disc has no ring to paint; the press is taken all the same.
            if part == StepPart::Ring && !self.step_look.shape.has_ring() { return true; }
            self.step_part = part;
        } else if hit(&panel.shadow) {
            self.step_look.shadow = !self.step_look.shadow;
        } else {
            return false;
        }
        self.stroke.color = self.step_look.part(self.step_part);
        self.spectrum_at = None;
        self.show_palette_of_color();
        self.stop_picking();
        self.save_sliders();
        self.repaint();
        true
    }

    /// The tool draws in `c` from now on, the text being typed included.
    /// Any color picked puts the eyedropper down.
    pub(super) fn set_color(&mut self, c: Color) {
        self.stroke.color = c;
        // Step: the part being painted.
        if self.tool == Tool::Step { self.step_look.set_part(self.step_part, c); }
        if let Some(Annotation { kind: AnnotationKind::Text { color, .. }, .. }) = self.draft.as_mut() { *color = c; }
        self.stop_picking();
        self.repaint();
    }

    /// The spectrum's color under the pointer, while it is pressed or
    /// dragged; saved when the button comes up.
    pub(super) fn color_from_spectrum(&mut self) {
        let Some(((fx, fy, ..), ..)) = self.flyout_rect() else { return };
        let Some(block) = self.flyout.and_then(|t| flyout_layout(t).colors) else { return };
        let (sx, sy, sw, sh) = shifted(block.spectrum, (fx, fy));
        let along = |p: i32, start: i32, len: i32| ((p - start) as f32 / (len - 1).max(1) as f32).clamp(0.0, 1.0);
        let p = self.cp();
        let (u, v) = (along(p.0, sx, sw), along(p.1, sy, sh));
        self.spectrum_at = Some((u, v));
        self.set_color(spectrum_color(u, v));
    }

    /// Put the eyedropper down, nothing picked.
    pub(super) fn stop_picking(&mut self) {
        if !std::mem::take(&mut self.eyedropper) { return; }
        self.update_cursor();
        self.repaint();
    }

    /// The eyedropper's click: the tool takes the color of the pixel under
    /// it. In the editor window only the picture counts; the canvas around
    /// it is no part of the capture.
    pub(super) fn pick_color_at_pointer(&mut self) {
        if self.is_editor() && !self.pointer_in_selection() { return; }
        let Some(c) = self.color_at_pointer() else { return };
        self.spectrum_at = None;
        self.set_color(c);
        self.show_palette_of_color();
        self.save_sliders();
    }

    /// The captured pixel under the pointer, opaque.
    pub(super) fn color_at_pointer(&self) -> Option<Color> { pixel_at(&self.shot, self.pointer, self.bitmap_offset()) }

    pub(super) fn slider_value(&self, s: Slider) -> f32 {
        match s {
            Slider::Width => self.stroke.thickness,
            Slider::Opacity => f32::from(self.settings.capture.marker_opacity),
            Slider::TextSize => self.text_px,
            Slider::BlockSize => self.block_px as f32,
            Slider::Zoom => self.settings.capture.magnify_zoom as f32,
        }
    }

    /// Set the held slider from the pointer's place along its track.
    pub(super) fn slider_to_pointer(&mut self, s: Slider) {
        let Some(((fx, fy, ..), ..)) = self.flyout_rect() else { return };
        let Some((_, row)) = self.flyout.and_then(|t| flyout_layout(t).sliders.into_iter().find(|(x, _)| *x == s)) else { return };
        let (tx, _, tw, _) = slider_track(shifted(row, (fx, fy)));
        if tw < 2 { return; }
        let share = (self.cp().0 - tx) as f32 / (tw - 1) as f32;
        let share = if share.is_finite() { share.clamp(0.0, 1.0) } else { 0.0 };
        let (lo, hi) = s.range();
        let value = (lo + share * (hi - lo)).round();
        if value == self.slider_value(s) { return; }
        match s {
            Slider::Width => self.stroke.thickness = value,
            Slider::Opacity => self.settings.capture.marker_opacity = value as u8,
            Slider::TextSize => {
                self.text_px = value;
                // The text being typed takes the size, so the slider
                // previews on it.
                if let Some(Annotation { kind: AnnotationKind::Text { font_size, .. }, .. }) = self.draft.as_mut() { *font_size = value; }
            }
            Slider::BlockSize => self.block_px = value as u32,
            // Saved with the rest when the drag ends.
            Slider::Zoom => self.settings.capture.magnify_zoom = value as u32,
        }
        self.repaint();
    }

    /// The tool's style and every slider into the settings, to be saved, so
    /// the next capture opens with them. When a control is let go or a
    /// color is picked.
    pub(super) fn save_sliders(&mut self) {
        // Step's own color is its body's; the rest of its look goes whole.
        let color = if self.tool == Tool::Step {
            self.settings.capture.step_look = Some(self.step_look);
            self.step_look.body.with_alpha(0xFF)
        } else {
            self.stroke.color
        };
        if self.tool == Tool::Highlight { self.settings.capture.highlight_style = self.mark_style; }
        self.settings.set_tool_style(self.tool, ToolStyle { color_argb: color.to_argb(), thickness: self.stroke.thickness });
        self.settings.capture.text_size_px = self.text_px;
        self.settings.capture.pixelate_block = self.block_px;
        self.note_settings();
    }

    /// What a press with the tool in hand starts drawing. Step, Text,
    /// Highlight and Crop draw nothing that way: Step places on the click,
    /// Text types, Highlight snaps to words and Crop changes the picture.
    pub(super) fn start_annotation(&self) -> Option<Annotation> {
        let at = Point2::new(self.pointer.0 as f32, self.pointer.1 as f32);
        let s = self.stroke;
        Some(match self.tool {
            Tool::Pen => Annotation::pen(s, at),
            Tool::Line => Annotation::line(s, at),
            Tool::Arrow => Annotation::arrow(s, at),
            Tool::Rectangle => Annotation::rectangle(s, at),
            Tool::Ellipse => Annotation::ellipse(s, at),
            Tool::Marker => Annotation::marker(s, at, self.settings.capture.marker_opacity),
            Tool::Spotlight => Annotation::spotlight(at),
            Tool::Magnify => Annotation::magnify(s, at, self.settings.capture.magnify_zoom),
            Tool::Pixelate => {
                let mut blur = Annotation::pixelate(at);
                if let AnnotationKind::Pixelate { block_size, .. } = &mut blur.kind { *block_size = self.block_px; }
                blur
            }
            Tool::Step | Tool::Text | Tool::Highlight | Tool::Crop => return None,
        })
    }

    /// Whether this editor read words for Highlight, so its close ends the
    /// reading child kept for it.
    pub(crate) fn read_any_words(&self) -> bool { self.words.of.is_some() }

    /// Highlight's words: take a reading that finished, and start one on
    /// the selection's picture when this rectangle isn't read (or being
    /// read) yet, never while the selection is dragged or resized. The
    /// reading runs on a `Read` job; the newest one waiting takes an older
    /// one's place.
    pub(super) fn read_words(&mut self) {
        let reply = self.words.job.as_ref().map(|(rx, at)| (rx.try_recv(), *at));
        if let Some((reply, (ox, oy))) = reply {
            use std::sync::mpsc::TryRecvError;
            let (ox, oy) = (ox as f32, oy as f32);
            match reply {
                Ok(Ok(boxes)) => {
                    let words = boxes.into_iter().map(|b| Word {
                        rect: Rect { x: ox + b.rect.0, y: oy + b.rect.1, w: b.rect.2, h: b.rect.3 },
                        line: b.line,
                    }).collect();
                    self.words.found = Some(in_reading_order(words));
                    self.words.job = None;
                    self.repaint();
                }
                Ok(Err(why)) => {
                    self.words.error = Some(why);
                    self.words.found = Some(Vec::new());
                    self.words.job = None;
                    self.repaint();
                }
                Err(TryRecvError::Disconnected) => {
                    self.words.found = Some(Vec::new());
                    self.words.job = None;
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        if matches!(self.state, State::Dragging | State::Resizing) || matches!(self.mode, Mode::Video | Mode::Record) {
            return;
        }
        let (Some(r), Some(sel)) = (self.selection_in_bitmap(), self.selection) else { return };
        if r.2 < 4 || r.3 < 4 || self.words.of == Some(r) { return; }
        let Some(jobs) = self.jobs.clone() else { return };
        self.words = Words { of: Some(r), ..Words::default() };
        let picture = crop(&self.shot, r);
        let (answer, rx) = wake::waking_channel(jobs.waker());
        let failed = answer.clone();
        if let Err(why) = jobs.read_words(picture, answer) {
            let _ = failed.send(Err(why));
        }
        self.words.job = Some((rx, (sel.0, sel.1)));
        self.words.since = Some(Instant::now());
        self.repaint();
    }

    /// While Highlight's words are read and its tip says so: the reading's
    /// start, for the busy words' sweep.
    pub(super) fn words_busy_since(&self) -> Option<Instant> {
        self.words.job.as_ref()?;
        self.highlight_hint().1?;
        self.words.since
    }

    /// Highlight: a press on a word, or just beside one, starts a highlight
    /// there.
    pub(super) fn press_highlight(&mut self) {
        let at = Point2::new(self.pointer.0 as f32, self.pointer.1 as f32);
        let Some(words) = self.words.found.as_ref() else { return };
        let Some(i) = word_at(words, at, MARK_REACH) else { return };
        // Each highlight wobbles its own way.
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.subsec_nanos() ^ d.as_secs() as u32);
        let look = MarkLook { style: self.mark_style, color: self.stroke.color, seed };
        self.draft = Some(Annotation { kind: AnnotationKind::TextMark { rects: span(words, i, i), look }, time: None });
        self.mark_from = Some(i);
        self.state = State::Inking;
        self.repaint();
    }

    /// Highlight while dragging: every word from where it began to the one
    /// nearest the pointer, in reading order.
    pub(super) fn drag_highlight(&mut self) {
        let (Some(words), Some(from)) = (self.words.found.as_ref(), self.mark_from) else { return };
        let at = Point2::new(self.pointer.0 as f32, self.pointer.1 as f32);
        let Some(to) = word_at(words, at, f32::MAX) else { return };
        let Some(Annotation { kind: AnnotationKind::TextMark { rects, .. }, .. }) = self.draft.as_mut() else { return };
        *rects = span(words, from, to);
        self.repaint();
    }

    /// Highlight in hand and not dragging: the word a press would take, to
    /// outline, or what to say instead (reading, nothing found, can't read).
    pub(super) fn highlight_hint(&self) -> (Option<Rect>, Option<String>) {
        let aiming = self.tool == Tool::Highlight && self.armed && self.state != State::Inking && self.pointer_in_selection();
        if !aiming { return (None, None); }
        if self.words.job.is_some() { return (None, Some("Reading the text...".into())); }
        let Some(words) = &self.words.found else { return (None, None) };
        if let Some(why) = &self.words.error {
            // The first sentence of the reason, short enough for one line.
            let first = why.split(". ").next().unwrap_or(why).trim_end_matches('.');
            return (None, Some(format!("Can't read text: {}", first.chars().take(70).collect::<String>())));
        }
        if words.is_empty() { return (None, Some("No text found here".into())); }
        let at = Point2::new(self.pointer.0 as f32, self.pointer.1 as f32);
        (word_at(words, at, MARK_REACH).and_then(|i| span(words, i, i).into_iter().next()), None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every place the column can stand, each flyout whole on its monitor.
    #[test]
    fn a_flyout_is_always_on_its_own_monitor() {
        let screen = (2560, 2560);
        // Beside a selection: the side away from it.
        assert_eq!(flyout_side(4000, 42, 256, screen, true), (4048, true));
        assert_eq!(flyout_side(3000, 42, 256, screen, false), (3000 - 6 - 256, false));
        // The whole screen captured: the column at the left edge, its flyout
        // to the right of it, not past the edge.
        assert_eq!(flyout_side(2560, 42, 256, screen, false), (2608, true));
        // The column fits at the right edge but a flyout does not.
        assert_eq!(flyout_side(5078, 42, 256, screen, true), (5078 - 6 - 256, false));
        for right in [true, false] {
            for col in 2560..=5078 {
                let (x, _) = flyout_side(col, 42, 256, screen, right);
                assert!(x >= 2560 && x + 256 <= 5120, "column at {col}: flyout at {x}");
            }
        }
    }

    #[test]
    fn the_ink_slot_picks_up_toggles_or_rests() {
        // Nothing in hand: the last colored tool is picked up.
        assert_eq!(ink_press(None, Tool::Arrow), InkPress::PickUp(Tool::Arrow));
        assert_eq!(ink_shows(None, Tool::Arrow), (Tool::Arrow, true));
        // A colored tool: its own flyout opens or closes, its color shows.
        assert_eq!(ink_press(Some(Tool::Step), Tool::Pen), InkPress::Toggle(Tool::Step));
        assert_eq!(ink_shows(Some(Tool::Step), Tool::Pen), (Tool::Step, true));
        // A tool with no color: inert, showing the last colored tool dimmed.
        for t in [Tool::Pixelate, Tool::Spotlight, Tool::Crop] {
            assert_eq!(ink_press(Some(t), Tool::Pen), InkPress::Inert, "{t:?}");
            assert_eq!(ink_shows(Some(t), Tool::Pen), (Tool::Pen, false), "{t:?}");
        }
    }

    #[test]
    fn a_flyout_that_nearly_meets_the_columns_top_or_foot_sits_level_with_it() {
        let fits = (0, 1000);
        // The live 3 px miss, either way, and one at the snap's reach.
        assert_eq!(level_with_column(21, 18, 300, fits), 18);
        assert_eq!(level_with_column(15, 18, 300, fits), 18);
        assert_eq!(level_with_column(18 + FLYOUT_SNAP, 18, 300, fits), 18);
        assert_eq!(level_with_column(296, 18, 300, fits), 300, "the foot too");
        // Well clear of both, it stays centred on its button.
        assert_eq!(level_with_column(18 + FLYOUT_SNAP + 1, 18, 300, fits), 18 + FLYOUT_SNAP + 1);
        assert_eq!(level_with_column(150, 18, 300, fits), 150);
        // Never off the monitor for the sake of it.
        assert_eq!(level_with_column(21, 18, 300, (20, 1000)), 21);
    }

    #[test]
    fn the_ink_tool_follows_the_colored_tools_taken_up() {
        let mut ink = Tool::Pen;
        for (picked, want) in [(Tool::Arrow, Tool::Arrow), (Tool::Pixelate, Tool::Arrow), (Tool::Text, Tool::Text), (Tool::Crop, Tool::Text)] {
            ink = next_ink_tool(ink, picked);
            assert_eq!(ink, want, "after {picked:?}");
        }
    }
}
