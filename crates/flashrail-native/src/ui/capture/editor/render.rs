//! Drawing a frame, back to front: the capture dimmed outside the selection
//! (or the highlight), the ink, the typing frame and caret, Highlight's
//! aim, the select-mode pick, the selection's frame and handles, the hover
//! highlight, the size chip, the panels and the flyout, the dock, the
//! magnifier or loupe, the timeline, the tip, and last the notice bar, so
//! nothing ever covers it. The scrolling editor draws its whole page and
//! shows a slice; the editor window is then cut to shape.

use std::num::NonZeroU32;
use std::time::Duration;

use std::cell::RefCell;

use flashrail_core::markup::text::{layout_locked, layout_uncached, GlyphCache, TextBlock};
use flashrail_core::markup::{AnnotationKind, MarkLook};

use crate::ui::capture::pixels::{drawn_rects_counted, bounded_rects, PixelWriter, Scaled};

use super::chrome::*;
use super::dock::{draw_dock, draw_reading_frame_at, draw_target_at, DockAnim, ReadLook};
use super::flyout::{ease_out, flyout_layout, FLYOUT_OPEN};
use super::geometry::{rect_contains, Rect4};
use super::paint::{word, Canvas};
use super::panels::PanelHot;
use super::video::{draw_timeline_bar, visible_at, DURATIONS};
use super::*;
use super::pick::{self, PickMode};
use crate::ui::capture::painter;

/// The pace of the animations nothing in the event stream drives while
/// they run (the highlight's glide, the flyout's slide, a button easing):
/// 30 frames a second, halved for those. Asking for the next frame without
/// waiting hands it straight back and spins a core. At rest
/// nothing is paced: the loop wakes when a timed look changes.
const ANIM_FRAME: Duration = Duration::from_millis(33);

/// The dashed frame around text being typed.
const TYPING_FRAME: u32 = 0x00_88_88_8C;
const CARET: u32 = 0x00_E8_E8_EC;
/// The Esc confirmation's warn color (the look's, on Mono).
const ASK_WARN: u32 = 0x00_FF_B0_20;

impl Overlay {
    /// The open flyout as it draws this frame.
    fn flyout_frame(&self) -> Option<FlyoutFrame> {
        let (rect, on_right, pointer_y) = self.flyout_rect()?;
        let tool = self.flyout?;
        let layout = flyout_layout(tool);
        let values = layout.sliders.iter().map(|(s, _)| self.slider_value(*s)).collect();
        let grip = layout.sliders.iter()
            .map(|&(s, _)| (s, self.grip(GripAt::Slider(s))))
            .find(|g| g.1 != super::glass::Grip::Rest);
        Some(FlyoutFrame {
            rect,
            on_right,
            pointer_y,
            layout,
            values,
            color: self.stroke.color,
            palette: self.palette,
            open: ease_out(self.flyout_since.elapsed().as_secs_f32() / FLYOUT_OPEN.as_secs_f32()),
            picking: self.eyedropper,
            spectrum_at: self.spectrum_at,
            step: (tool == Tool::Step).then_some((self.step_look, self.step_part)),
            mark: (tool == Tool::Highlight).then_some(MarkLook { style: self.mark_style, color: self.stroke.color, seed: 11 }),
            shadow: !self.is_editor(),
            grip,
            sample: grip.and_then(|(s, _)| self.sample_card(s)),
        })
    }

    /// The dock's animations for this frame, noted so `tick` knows it is
    /// drawn: Tab's press only (the sweep and the decode are gone).
    fn dock_anim(&mut self) -> DockAnim {
        if self.shown && self.hover.dock_since.is_none() { self.hover.dock_since = Some(Instant::now()); }
        self.hover.dock_drawn = self.dock_frame();
        DockAnim { sweep: None, decode: None, pressed: self.hover.dock_drawn.pressed, cursor_on: self.hover.dock_drawn.cursor_on }
    }

    pub(super) fn redraw(&mut self) {
        // With a button held every mouse move asks for a frame, and each
        // redraws the whole window; past the screen's own rate that is work
        // no one sees, and it kept a core busy for as long as a stroke went
        // on. So a frame asked for sooner than the screen's frame time after
        // the last is put off to it (`tick` asks for it then), the window
        // keeping what it shows meanwhile.
        if matches!(self.state, State::Inking | State::Moving | State::Resizing | State::Dragging) {
            let ready = self.frame_at.map(|t| t + self.frame_gap).filter(|t| *t > Instant::now());
            if ready.is_some() {
                self.frame_owed = ready;
                return;
            }
        }
        self.frame_owed = None;
        self.frame_at = Some(Instant::now());
        if !self.shown { flashrail_core::detail!("the overlay's first frame is asked for"); }
        // Where the window really is decides every mapping below.
        self.sync_frame_origin();
        self.refresh_map();
        let size = self.host.size;
        let (Some(w), Some(h)) = (NonZeroU32::new(size.0), NonZeroU32::new(size.1)) else { return };
        // The glass blurs the capture under it while Windows' transparency
        // effects are on (read once a frame); solid otherwise.
        super::glass::set_blur(crate::ui::capture::backdrop::look::glass::translucency_available());

        // Everything that reads `self` through a method is settled before the
        // framebuffer borrows the frame.
        let actions = self.actions();
        let playhead_grip = self.grip(GripAt::Playhead);
        let slots = self.tool_set().slots();
        let editor = self.is_editor();
        let locked = self.mode.locked();
        // The chrome's scale this frame. The capture, the ink and what frames
        // the picture (the selection, the highlight, the reading look, the
        // size readout) are drawn in device pixels; the rest of the chrome
        // in chrome space (device / ui), through a scaled writer.
        let ui = self.ui();
        self.note_ui(ui);
        let to_c =|r: Rect4| super::geometry::to_chrome(r, ui);
        let near_pointer = self.chrome_bounds(self.pointer);
        let near_pointer_c = to_c(near_pointer);
        let around_selection = self.selection.map(|s| self.panel_bounds(s));
        let flyout = self.flyout_frame();
        let (aimed_word, highlight_note) = self.highlight_hint();
        // "Reading the text...": busy while the words are read.
        let busy_since = self.words_busy_since();
        self.words.drawn_sweep = busy_since.map_or(0, |t| crate::ui::capture::backdrop::look::busy::frame_key(t.elapsed()));
        let note_sweep = busy_since.and_then(|t| crate::ui::capture::backdrop::look::busy::sweep(t.elapsed()));
        let pointer = self.pointer;
        let cp = self.cp();
        let in_selection = self.pointer_in_selection();
        // Crop in hand: the crop's handles show, since they drag now.
        let crop_in_hand = editor && self.armed && self.tool == Tool::Crop && !self.select.on;
        // Where the eyedropper would take its color.
        let picking_here = self.eyedropper
            && !flyout.as_ref().is_some_and(|f| rect_contains(f.rect, cp))
            && (!editor || in_selection);
        let hover = self.hover_showing()
            .then(|| self.hover.target.as_ref().map(|(r, name)| (self.shown_target(), name.clone(), (r.2, r.3))))
            .flatten();
        let gliding = hover.is_some() && self.hover.glide_at.elapsed() < pick::GLIDE;
        // The work area of the monitor a box's tag belongs on (the frame
        // spans every monitor): the one under the box's top left corner,
        // just inside it, where the tag sits, so a box spanning two screens
        // ("All screens") keeps its tag at its own corner.
        let screen_of = |r: Rect4| self.usable(self.chrome_bounds((r.0 + (r.2 / 2).min(16), r.1 + (r.3 / 2).min(16))));
        let hover_screen = hover.as_ref().map(|(r, ..)| screen_of(*r));
        let sel_screen = self.selection.map(screen_of);
        // The box as its line is drawn: kept on the screen under its middle
        // (Brandon 2026-11-29: the dotted line spilled onto the monitor
        // beside it). The editor window has no screens in it.
        let (line, slack) = (super::glass::hair_px(ui), super::glass::td(16, ui));
        let lined = |r: Rect4| if editor { r } else { super::geometry::line_on_screen(r, self.panel_bounds(r), line, slack) };
        let hover_box = hover.as_ref().map(|(r, ..)| lined(*r));
        let sel_box = self.selection.map(lined);
        let pick_mode = self.hover.mode.available(self.screens());
        let dock = (self.state == State::Waiting && self.mode.hovers()).then(|| self.mode_bar());
        let dock_anim = dock.as_ref().map(|_| self.dock_anim());
        self.read_drawn = self.read_frame();
        let read_look = self.reading_kind().map(|kind| ReadLook {
            kind,
            reading: self.reading.map(|r| r.since.elapsed()),
            sweep: self.reading.and_then(|r| crate::ui::capture::backdrop::look::busy::sweep(r.since.elapsed())),
            links_open: self.links_open(),
        });
        let offset = self.bitmap_offset();
        let picture_bounds = self.picture_bounds();
        // What the panels stand beside, and their monitor, in chrome space.
        let panel_space = self.panel_space();
        let playhead = self.clip.as_ref().map(|c| c.at);
        // Copies, taken before the window's pixels are borrowed below.
        let (hot, cooling, tip_up) = (self.hot, self.cooling, self.tip_shown());
        let column_look = ColumnLook {
            active: (self.armed && !self.select.on).then_some(self.tool),
            moving: self.select.on,
            ink: self.ink_slot(),
            can_undo: self.history.can_undo(),
            can_redo: self.history.can_redo(),
            shadow: !editor,
        };
        self.timed_drawn = self.timed_look(Instant::now());
        // Notices sit above the picture/selection (off the screenshot) whenever
        // there is headroom, never following the pointer so they hold still.
        let notice_picture = (self.page.is_none()).then(|| if editor { self.picture } else { self.selection }).flatten().map(to_c);
        let notice_space = to_c(around_selection.unwrap_or(near_pointer));
        // What follows the pointer (the Highlight note, the loupe, the
        // magnifier, the crop's size chip) stays inside the picture in the
        // editor window, flipped inward or left out, so sweeping the pointer
        // across the picture never changes the window's cut.
        let pointer_space = super::geometry::pointer_space(editor, self.picture, self.page.as_ref().map(|p| (p.view.y, p.view.view_h)), near_pointer);
        let pointer_space_c = to_c(pointer_space);
        // The column, which a notice must not cover.
        let notice_column = panel_space.filter(|_| self.mode != Mode::Record).map(|(sel, bounds)| {
            let o = super::panels::tool_panel_origin_for(slots, bounds, sel, self.actions());
            let (cw, ch) = super::panels::tool_panel_dims(slots);
            (o.0, o.1, cw, ch)
        });

        // The panels, from the moment a region is picked. TEXT and QR read
        // and close, so they show none. Only the bottom capture-mode dock runs
        // the entrance flash (Brandon 2026-12-05: the tool containers stay calm).
        let ready = self.state == State::Ready;
        let editing = matches!(self.state, State::Ready | State::Inking | State::Resizing | State::Typing | State::Moving);
        let panels = panel_space.filter(|_| editing && read_look.is_none() && !self.plain);
        // And through the capture type bar, once it is on screen (before its
        // first frame is, nobody sees it).
        self.bar_since = dock.as_ref().filter(|_| self.shown).and(self.bar_since.or_else(|| Some(Instant::now())));
        let bar_flash = super::flash::running(self.bar_since);

        self.frame.resize(w, h);
        let mut out = self.frame.buffer_mut();
        let (win_w, shown_h) = (w.get() as usize, h.get() as usize);
        // A release that copies and closes: the frozen screen alone,
        // undimmed, until the window goes (`plain`), so nothing of the
        // selection or the editor is seen while the copy finishes.
        if self.plain {
            let shot = crate::ui::capture::backdrop::Shot { rgba: self.shot.as_raw(), width: self.shot.width() as usize, height: self.shot.height() as usize, offset };
            out[..].copy_from_slice(super::session::plain_frame(&mut self.backdrop, win_w, shown_h, &shot));
            out.present();
            return;
        }
        // The scrolling editor paints its whole page, in page pixels like any
        // picture, and copies the slice on screen at the end.
        let view = self.page.as_ref().map(|p| p.view);
        let mut doc = self.page.as_mut().map(|p| std::mem::take(&mut p.doc));
        let win_h = view.map_or(shown_h, |v| v.doc_h as usize);
        let px: &mut [u32] = match doc.as_mut() {
            Some(page) => { page.resize(win_w * win_h, 0); page }
            None => &mut out[..],
        };
        let whole = (0, 0, win_w as i32, win_h as i32);
        // The editor window cuts away its bare canvas color afterwards, so
        // nothing drawn through the look may land on it.
        let mut c = if editor { Canvas::keyed(px, win_w, win_h, EDITOR_CLEAR) } else { Canvas::new(px, win_w, win_h) };
        // While the highlight shows, a press that hasn't moved yet is no
        // selection to draw.
        let sel_corners = self.selection.filter(|_| hover.is_none()).map(|(x, y, w, h)| (x, y, x + w, y + h));

        // The capture, dimmed outside the selection, or before one exists
        // outside the highlight; a color pick dims nothing. Pixels off the
        // capture (a gap between monitors of different sizes, a window the
        // WM pushed past it) are black.
        let started = Instant::now();
        let shot = crate::ui::capture::backdrop::Shot { rgba: self.shot.as_raw(), width: self.shot.width() as usize, height: self.shot.height() as usize, offset };
        let cropping_dim = picture_bounds
            .zip(sel_corners)
            .filter(|&((px, py, pw, ph), (sx0, sy0, sx1, sy1))| {
                (sx0, sy0, sx1 - sx0, sy1 - sy0) != (px, py, pw, ph)
            });
        let lit = if self.mode == Mode::ColorPick {
            Some((0, 0, win_w as i32, win_h as i32))
        } else if let Some(((px, py, pw, ph), _)) = cropping_dim {
            Some((px, py, px + pw, py + ph))
        } else {
            hover.as_ref().map(|((x, y, w, h), ..)| (*x, *y, x + w, y + h)).or(sel_corners)
        };
        c.base().copy_from_slice(self.backdrop.frame(win_w, win_h, &shot, lit));
        let backdrop_time = started.elapsed();

        // The ink, clipped to the picture; in a video only what shows at the
        // playhead.
        let ink = self.ink.iter().filter(move |a| playhead.map_or(true, |t| visible_at(a, t))).chain(self.draft.iter());
        let pass = painter::Pass { source: Some(&self.shot), src_offset: offset, bounds: picture_bounds.unwrap_or(whole) };
        {
            let (x, y, w, h) = pass.bounds;
            let mut s = c.surface();
            painter::render_all(&mut painter::Clipped { inner: &mut s, rect: (x, y, x + w, y + h) }, ink, &pass);
        }

        if let Some(((px, py, pw, ph), (sx0, sy0, sx1, sy1))) = cropping_dim {
            let x0 = px.max(0);
            let y0 = py.max(0);
            let x1 = (px + pw).min(win_w as i32);
            let y1 = (py + ph).min(win_h as i32);
            for y in y0..y1 {
                let spans = if y >= sy0 && y < sy1 {
                    [(x0, x1.min(sx0).max(x0)), (x0.max(sx1).min(x1), x1)]
                } else {
                    [(x0, x1), (x1, x1)]
                };
                for (a, b) in spans {
                    for x in a..b {
                        let p = c.read(x, y);
                        let dimmed = crate::ui::capture::pixels::dim::dim_word(
                            (p >> 16) & 0xFF,
                            (p >> 8) & 0xFF,
                            p & 0xFF,
                        );
                        c.put(x, y, dimmed);
                    }
                }
            }
        }

        // Typing: a dashed frame around the text and a caret. Neither is
        // ever in a finished picture.
        if self.state == State::Typing {
            if let Some(AnnotationKind::Text { color, position, text, font_size }) = self.draft.as_ref().map(|a| &a.kind) {
                draw_typing(&mut c, (position.x as i32, position.y as i32), text, &self.preedit, *font_size, *color, ui);
            }
        }

        // Highlight in hand: the word a press takes, outlined in its color,
        // or a word on what the reading found.
        if let Some(r) = aimed_word {
            let (px, py) = (super::glass::td(3, ui), super::glass::td(2, ui));
            let (x0, y0) = (r.x.floor() as i32 - px, r.y.floor() as i32 - py);
            dashed_px(&mut c, (x0, y0, (r.x + r.w).ceil() as i32 + px, (r.y + r.h).ceil() as i32 + py), word(self.stroke.color), ui);
        }
        if let Some(note) = &highlight_note {
            if busy_since.is_some() {
                draw_busy_tooltip(&mut Scaled::new(&mut c, ui), pointer_space_c, note, (cp.0 + 16, cp.1 + 18), !editor, note_sweep);
            } else {
                draw_tooltip(&mut Scaled::new(&mut c, ui), pointer_space_c, note, cp.0 + 16, cp.1 + 18, !editor);
            }
        }

        // Select mode's pick: a dashed white box with solid white corners,
        // so it reads as held rather than as another region.
        if let Some(a) = self.select.picked.and_then(|i| self.ink.get(i)) {
            let b = flashrail_core::markup::edit::bounds(a);
            let pad = super::glass::td(5, ui);
            let (x0, y0) = (b.x as i32 - pad, b.y as i32 - pad);
            let (x1, y1) = ((b.x + b.w) as i32 + pad, (b.y + b.h) as i32 + pad);
            super::glass::draw_pick(&mut c, (x0, y0, x1, y1), ui);
        }

        // The selection: the reading look in TEXT and QR, else the blue frame
        // and, where it can be dragged, its eight handles.
        if let Some((x0, y0, x1, y1)) = sel_corners.map(|s| sel_box.map_or(s, |(x, y, w, h)| (x, y, x + w, y + h))) {
            match &read_look {
                Some(look) => draw_reading_frame_at(&mut c, (x0, y0, x1 - x0, y1 - y0), sel_screen.unwrap_or(whole), look, None, ui),
                None => {
                    // Handles only where they can be grabbed: a settled box
                    // that can still be pulled (record region, the in-place
                    // editor, Crop). Mid-drag the button is already down,
                    // so there they would only be clutter.
                    let grabbable = super::handles_shown(locked, crop_in_hand, self.state, self.crop_drag.is_some());
                    // The opal glow only over a capture: in the editor
                    // window it would land on the cut-away canvas.
                    draw_selection_frame_at(&mut c, (x0, y0, x1, y1), grabbable, !editor, ui);
                }
            }
        }
        if let Some((r, name, size)) = &hover {
            let r = hover_box.unwrap_or(*r);
            match &read_look {
                Some(look) => draw_reading_frame_at(&mut c, r, hover_screen.unwrap_or(whole), look, Some(name), ui),
                None => draw_target_at(&mut c, r, hover_screen.unwrap_or(whole), name, *size, ui),
            }
        }

        // Where the editor window can't be cut to shape, an edge so it reads
        // as a window over the live desktop.
        if editor && !cfg!(windows) {
            c.outline(0, 0, win_w as i32, win_h as i32, EDITOR_FRAME);
        }

        // The size chip, whenever there is a selection, mid-drag too. Not in
        // the editor window, whose size was settled in the picker, except
        // while a crop is dragged (people crop to exact sizes); not in TEXT
        // and QR either, where what is read matters, not how big.
        let wants_size = read_look.is_none() && (!editor || self.crop_drag.is_some());
        if let Some(sel) = self.selection.filter(|r| wants_size && r.2 > 8 && r.3 > 8) {
            let chip_space = if editor { pointer_space } else { around_selection.unwrap_or(whole) };
            draw_dimension_chip_at(&mut c, chip_space, sel, sel.2 as u32, sel.3 as u32, !editor, ui);
        }

        // Everything from here on is chrome, laid out in chrome space (at
        // 1x the frame itself, which is the same pixels without the wrapper).
        let mut scaled_chrome;
        let ch: &mut dyn PixelWriter = if ui == 1.0 { &mut c } else { scaled_chrome = Scaled::new(&mut c, ui); &mut scaled_chrome };

        if let Some((sel, bounds)) = panels {
            // Record mode is the selection alone: no column, just the bar.
            let lit = |b: PanelHot| super::hover::hover_level_of(hot, cooling, b);
            if let Some(f) = &flyout { draw_flyout(&mut *ch, f); }
            if self.mode != Mode::Record {
                draw_tool_panel_for(&mut *ch, slots, bounds, sel, actions, column_look, |i| lit(PanelHot::Slot(i)));
            }
            draw_action_panel(&mut *ch, bounds, sel, actions, !editor, |i| lit(PanelHot::Action(i)));
        }

        // The dock. Before a region exists the overlay is a dimmed desktop
        // that would say nothing about the modes or the way out; the dock
        // does, and goes as soon as a drag starts.
        if let (Some(dock), Some(anim)) = (&dock, &dock_anim) {
            let over = dock.chips.iter().find(|(_, r)| rect_contains(*r, cp)).map(|(m, _)| *m);
            draw_dock(&mut *ch, dock, pick_mode, over, anim);
            if let Some(t) = bar_flash { super::flash::draw(&mut *ch, dock.rect, super::flash::Way::Right, t); }
        }

        // The eyedropper's loupe; else the magnifier, while an edge is being
        // placed by the pixel (where a drag can start: Screen and All screens
        // take a click) and off the dock. Once a region is picked the lens
        // would only be in the way.
        let on_dock = dock.as_ref().is_some_and(|d| rect_contains(d.rect, cp));
        let can_drag = locked || pick_mode == PickMode::Auto;
        if picking_here {
            // Over the panels it opens up and left, away from the column and
            // its flyout.
            let color_pick = self.mode == Mode::ColorPick;
            draw_color_loupe(&mut *ch, pointer_space_c, &self.shot, pointer, offset, !color_pick, color_pick);
        } else if matches!(self.state, State::Waiting | State::Dragging) && can_drag && !on_dock {
            draw_magnifier(&mut *ch, pointer_space_c, &self.shot, pointer, offset);
        }

        // The timeline, only for a video whose length is known.
        if let Some((clip, total)) = self.clip.as_ref().and_then(|clip| Some((clip, clip.duration?))) {
            let starts: Vec<f32> = self.ink.iter().filter_map(|a| a.time.map(|(start, _)| start)).collect();
            draw_timeline_bar(&mut *ch, near_pointer_c, clip.at, total, DURATIONS[clip.choice % DURATIONS.len()].1, &starts, playhead_grip);
        }

        // Only once the pointer has rested: the button's own hover already
        // said what a click would hit.
        if let Some((label, x, y)) = self.tip.filter(|_| ready && tip_up) {
            draw_tooltip(&mut *ch, near_pointer_c, label, x, y, !editor);
        }

        // The notice bar: the Esc confirmation, else select mode's cue, else
        // the word that a copy worked.
        if self.confirm {
            let lines = ["Close without saving your marks?", "[Esc] again to discard  //  any other key keeps editing"];
            draw_notice_bar(&mut *ch, &lines, notice_picture, notice_column, notice_space, ASK_WARN, !editor);
        } else if self.select.on {
            // With something picked the cue shrinks: the recipe is known by
            // then.
            let how = if self.select.picked.is_some() {
                "drag to move  //  [Del] removes"
            } else {
                "click ink to move it  //  [Del] removes  //  [S] or a tool key exits"
            };
            draw_notice_bar(&mut *ch, &["Select mode", how], notice_picture, notice_column, notice_space, crate::ui::capture::backdrop::look::text::PRIMARY, !editor);
        }
        let chrome_time = started.elapsed();

        // The scrolling editor: the slice of the page on screen, then the
        // page map over it, in window pixels.
        let scroll_y = view.map_or(0, |v| v.y);
        if let (Some(v), Some(page_px)) = (view, doc.as_ref()) {
            let from = (v.y as usize * win_w).min(page_px.len());
            let n = (shown_h * win_w).min(page_px.len() - from).min(out.len());
            out[..n].copy_from_slice(&page_px[from..from + n]);
            // The map shows once its first thumbnail has landed.
            let page = self.page.as_ref().filter(|p| p.thumb.width() > 0);
            if let (Some(page), Some((_, pic_y, _, pic_h))) = (page, self.picture) {
                let column = crate::ui::capture::page_map::map_rect(win_w as i32, v.view_h, page.map_left, ui);
                // Through a keyed frame: a dimmed thumbnail pixel that lands
                // on the cut-out color must not punch a hole in the map.
                let mut keyed = Canvas::keyed(&mut out[..], win_w, shown_h, EDITOR_CLEAR);
                crate::ui::capture::page_map::draw(&mut keyed, column, &page.thumb, v, pic_y, pic_h,
                                      crate::ui::capture::backdrop::look::text::SELECTED, page.hovered || page.dragging, ui);
            }
        }
        // The editor window: cut away every pixel still bare canvas, every
        // frame. The whole picture is kept, cropped-off part included (its
        // dimmed pixels can match the canvas and would be cut into holes),
        // and is skipped rather than read, so the cut costs only the margins.
        if editor && cfg!(windows) {
            let keep = self.picture
                .map(|(x, y, w, h)| (x, (y - scroll_y).max(0), x + w, (y + h - scroll_y).min(shown_h as i32)))
                .or(sel_corners);
            let rects = bounded_rects(drawn_rects_counted(&out, win_w, shown_h, keep, EDITOR_CLEAR).0);
            if rects != self.cut {
                self.asks.push(HostAsk::Region(rects.clone()));
                self.cut = rects;
            }
        }
        out.present();
        if let (Some(page), Some(page_px)) = (self.page.as_mut(), doc) { page.doc = page_px; }

        if !self.shown {
            self.shown = true;
            self.host.visible = true;
            flashrail_core::detail!("the overlay's first frame is drawn");
            self.asks.push(HostAsk::FirstFrame);
            self.asks.push(HostAsk::ClaimFocus);
            // On screen from now: the dock's sweep starts here.
            self.hover.dock_since = Some(Instant::now());
            // The flash starts here too.
            self.bar_since = dock.as_ref().map(|_| Instant::now());
        }
        if let Some(times) = self.frame_times.as_mut() {
            let ms = |d: Duration| d.as_secs_f32() * 1000.0;
            times.push((ms(backdrop_time), ms(chrome_time), ms(started.elapsed())));
        }

        // The highlight's glide, the flyout's slide and a button easing lit
        // or back have no events behind them, so while one runs this frame
        // arms the next, at 60 frames a second, for the loop to wake at.
        // Only at rest in `Ready`: while drawing, resizing or typing, input
        // brings frames already, and pacing those would only add lag.
        // Nothing else arms one: a tip coming up or a notice going are
        // `next_frame_change`'s (`timed_look`).
        let sliding = (self.flyout.is_some() && self.flyout_since.elapsed() < FLYOUT_OPEN) || self.hover_easing();
        // The flash on the capture mode dock, at rest.
        let bar_running = super::flash::running(self.bar_since).is_some();
        let animating = gliding || bar_running || (ready && self.selection.is_some() && sliding);
        self.anim_due = self.frame_at.filter(|_| animating).map(|t| t + ANIM_FRAME / 2);
    }
}

/// Text being typed at `at`: a composition in progress drawn dimmed after
/// what is typed (it isn't stored, so it is measured as if it were), a
/// dashed frame around it all and a 1 px caret at the end of the last
/// line. Measured with the rasterizer that paints the glyphs, so it fits
/// accents, wide scripts and several lines.
/// The text is the picture's own pixels; its frame and caret are chrome on
/// the device frame, a hairline at the chrome's scale `ui` and as far out.
fn draw_typing(c: &mut Canvas, at: (i32, i32), text: &str, preedit: &str, px: f32, color: flashrail_core::markup::Rgba, ui: f32) {
    let pad = super::glass::td(4, ui);
    let composed = (!preedit.is_empty()).then(|| [text, preedit].concat());
    let block = layout_text(composed.as_deref().unwrap_or(text), px);
    if composed.is_some() {
        let mut surface = c.surface();
        painter::blit_text_block(&mut surface, at.0, at.1, &block, color.with_alpha(0x99));
    }
    let (w, h) = (block.width().ceil() as i32, block.height().ceil() as i32);
    dashed_px(c, (at.0 - pad, at.1 - pad, at.0 + w.max(2) + pad, at.1 + h + pad), TYPING_FRAME, ui);
    let (caret_x, caret_y) = block.caret();
    let x = at.0 + caret_x.round() as i32 + 1;
    let top = at.1 + caret_y.round() as i32;
    for y in top..top + block.line_height.round() as i32 {
        for dx in 0..super::glass::hair_px(ui) { c.set(x + dx, y, CARET); }
    }
}

/// Text laid out with the rasterizer that paints the glyphs, through this
/// thread's glyph cache; uncached while the cache is already borrowed.
fn layout_text(text: &str, px: f32) -> TextBlock {
    thread_local! {
        static TYPING_GLYPHS: RefCell<GlyphCache> = RefCell::new(GlyphCache::new());
    }
    TYPING_GLYPHS.with(|cell| match cell.try_borrow_mut() {
        Ok(mut cache) => layout_locked(&mut cache, text, px),
        Err(_) => layout_uncached(text, px),
    })
}

/// `Canvas::dashed` a hairline thick at the chrome's scale `ui` (rings inside
/// the corners `(x0, y0)` to `(x1, y1)`, exclusive).
fn dashed_px(c: &mut Canvas, (x0, y0, x1, y1): (i32, i32, i32, i32), rgb: u32, ui: f32) {
    for j in 0..super::glass::hair_px(ui) { c.dashed(x0 + j, y0 + j, x1 - j, y1 - j, rgb); }
}
