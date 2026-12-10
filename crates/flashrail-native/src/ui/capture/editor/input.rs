//! Input: the event router, the pointer, the keyboard and typing, Esc and
//! the confirmations it arms, and undo.
//!
//! Esc cancels an active interaction first (the eyedropper, a crop being
//! dragged, ink being drawn, a held annotation, select mode) and otherwise
//! closes the overlay in one press. When `ConfirmOnClose` is on and there is
//! unsaved ink, Esc arms a confirmation first and a second Esc closes.

use flashrail_core::markup::edit;
use flashrail_core::markup::text::{pop_grapheme, sanitize_input};
use flashrail_core::markup::{hit_test_edge_scaled, Annotation, AnnotationKind, EditOp, Edge, Point2};
use flashrail_core::preferences::SwitchKey;

use super::cursor::EdCursor as CursorIcon;
use super::event::{EdButton, EdEvent, EdIme as Ime, EdKey as Key, NamedKey};
use super::geometry::{crop_rect, rect_contains, rect_from, resized, CropDrag, CropGrab, Rect4};
use super::panels::{action_at, action_panel_origin, slot_at, tool_panel_origin_for, Action, ToolSlot};
use super::video::{timeline_bar_rect, timeline_chip_rect, visible_at, DURATIONS};
use super::*;
use super::pick::PickMode;

type Out = OverlayOutcome;

impl Overlay {
    pub fn clear_copying(&mut self) {
        if self.copying {
            self.copying = false;
            self.repaint();
        }
    }

    pub fn handle_event(&mut self, event: EdEvent) -> OverlayOutcome {
        // What the window is, as the host last said.
        match &event {
            EdEvent::Resized(w, h) => self.host.size = (*w, *h),
            EdEvent::Moved(x, y) => self.host.origin = (*x, *y),
            EdEvent::ScaleChanged(scale) => self.host.scale = *scale,
            _ => {}
        }
        // The editor window dragged onto a monitor of another scale keeps its
        // pixel size: the picture stays 1:1 and the canvas around it never
        // grows a black band. (A full-screen capture window never moves.)
        // Its chrome takes the new screen's scale, never past the one its
        // room was kept for (`chrome_scale_after_move`).
        if let EdEvent::ScaleChanged(scale_factor) = &event {
            if self.is_editor() {
                self.ask(HostAsk::KeepSize(self.keep_size.0, self.keep_size.1));
            }
            self.window_ui = chrome_scale_after_move(*scale_factor, self.room_scale);
            self.tip = None;
            // The page map's column changed size: its page is drawn again for it.
            if let Some(page) = self.page.as_mut() { page.ink_sig = 0; }
            self.repaint();
        }
        // Copying: only drawing goes on until the tray closes the window.
        if self.copying {
            if matches!(event, EdEvent::Redraw | EdEvent::Resized(..)) { self.redraw(); }
            return Out::Continue;
        }
        if let Some(answer) = self.queued.take() { return answer; }
        // Reading: the screen holds still; only Esc and closing count.
        if self.reading.is_some() {
            return match event {
                EdEvent::CloseRequested => Out::Cancelled,
                EdEvent::Key { key: Key::Named(NamedKey::Escape), pressed: true, .. } => Out::Cancelled,
                EdEvent::Redraw | EdEvent::Resized(..) => { self.redraw(); Out::Continue }
                _ => Out::Continue,
            };
        }
        // The scrolling editor's wheel and page map come first.
        if self.page.is_some() {
            if let Some(answer) = self.page_map_event(&event) { return answer; }
        }
        match event {
            EdEvent::CloseRequested => self.request_close(),
            EdEvent::ModifiersChanged(m) => { self.mods = m; Out::Continue }
            EdEvent::Key { key, text, pressed: true } => {
                self.key_with_text(key, text)
            }
            // Dead keys, compose sequences and input methods arrive here,
            // not as a key's text. Only while typing: `set_typing` turns the
            // input method on for the Text tool and off after, so tool
            // letters stay one key press the rest of the time.
            EdEvent::Ime(ime) => self.on_ime(ime),
            EdEvent::CursorMoved(x, y) => self.pointer_moved((x, y)),
            EdEvent::Mouse { button: EdButton::Left, pressed: true } => self.left_down(),
            EdEvent::Mouse { button: EdButton::Left, pressed: false } => self.left_up(),
            EdEvent::Mouse { button: EdButton::Right, pressed: true } => self.right_down(),
            // The pointer left (in the cut-out editor window, any move off the
            // picture and panels): a tip would stay over a button no one
            // points at.
            EdEvent::CursorLeft => {
                let had_tip = self.tip.take().is_some();
                // The button it was on eases back to rest.
                if let Some((left, _)) = self.hot.take() {
                    self.cooling = Some((left, Instant::now(), self.hover_level(left)));
                }
                // A slider's lifted thumb goes back down (a held one stays
                // held: the drag follows the pointer off the window).
                let had_grip = self.grip_hot.take().is_some();
                if had_tip || had_grip || self.cooling.is_some() { self.repaint(); }
                Out::Continue
            }
            EdEvent::Resized(..) => { self.repaint(); Out::Continue }
            EdEvent::Redraw => { self.redraw(); Out::Continue }
            _ => Out::Continue,
        }
    }

    /// The pointer moved to window point `at`.
    pub(super) fn pointer_moved(&mut self, at: (i32, i32)) -> OverlayOutcome {
        self.pointer_win = at;
        self.pointer = self.page_point(at);
        // A held control follows the pointer wherever it goes, even far off
        // the control itself.
        match self.held {
            Some(Held::Slider(s)) => { self.slider_to_pointer(s); return Out::Continue; }
            Some(Held::Spectrum) => { self.color_from_spectrum(); return Out::Continue; }
            Some(Held::Playhead) => { self.scrub_to_pointer(false); return Out::Continue; }
            None => {}
        }
        if let (Some(drag), Some(pic)) = (self.crop_drag, self.picture) {
            self.selection = Some(crop_rect(drag, self.pointer, pic));
            self.repaint();
            return Out::Continue;
        }
        let p = self.pointer;
        match self.state {
            State::Dragging => {
                self.selection = Some(rect_from(self.anchor, p));
                self.repaint();
            }
            State::Inking if self.tool == Tool::Highlight => self.drag_highlight(),
            State::Inking => {
                // A freehand stroke first takes the points the mouse passed
                // through that this window never heard (`moves`).
                let between = if self.draft.as_ref().is_some_and(is_freehand) {
                    self.moves.since_last(&self.host, at)
                } else { Vec::new() };
                let between: Vec<(i32, i32)> = between.into_iter().map(|q| self.page_point(q)).collect();
                if let Some(a) = self.draft.as_mut() {
                    for q in between { a.extend(Point2::new(q.0 as f32, q.1 as f32)); }
                    a.extend(Point2::new(p.0 as f32, p.1 as f32));
                    self.repaint();
                }
            }
            State::Resizing => {
                if let Some(sel) = self.selection { self.selection = Some(resized(sel, self.grabbed_edge, p)); }
                self.repaint();
            }
            State::Moving => {
                if let Some(a) = self.select.picked.and_then(|i| self.ink.get_mut(i)) {
                    let (dx, dy) = ((p.0 - self.select.last.0) as f32, (p.1 - self.select.last.1) as f32);
                    edit::translate(a, dx, dy);
                    self.select.moved.0 += dx;
                    self.select.moved.1 += dy;
                }
                self.select.last = p;
                self.repaint();
            }
            State::Ready => {
                // The cursor says what a press does here, the button under
                // it eases lit, and after a rest a tip names it. The
                // eyedropper's lens follows the pointer, and so does
                // Highlight's outline of a word.
                self.update_cursor();
                let hot_changed = self.refresh_hot();
                let tip_changed = self.refresh_tip();
                let grip_changed = self.refresh_grip();
                let follows = self.eyedropper || (self.tool == Tool::Highlight && self.armed);
                if hot_changed || tip_changed || grip_changed || follows { self.repaint(); }
            }
            State::Waiting => {
                // The magnifier and the highlight follow the pointer, so the
                // first edge can be placed to the pixel.
                self.update_target();
                let on_dock = self.mode.hovers() && rect_contains(self.mode_bar().rect, self.cp());
                self.ask(HostAsk::Cursor(if on_dock { CursorIcon::Pointer } else { CursorIcon::Crosshair }));
                self.repaint();
            }
            // Text's flyout stays usable while typing: its sliders lift
            // under the pointer here too.
            State::Typing => { if self.refresh_grip() { self.repaint(); } }
        }
        Out::Continue
    }

    /// The edge or corner of `r` under the pointer, its reach at the
    /// chrome's scale, as the handles are drawn.
    pub(super) fn edge_at(&self, r: Rect4) -> Edge {
        let as_f = |(x, y, w, h): Rect4| (x as f32, y as f32, w as f32, h as f32);
        hit_test_edge_scaled(as_f(r), (self.pointer.0 as f32, self.pointer.1 as f32), self.ui())
    }

    pub(super) fn pointer_in_selection(&self) -> bool { self.selection.is_some_and(|r| rect_contains(r, self.pointer)) }

    fn start_region(&mut self) {
        self.state = State::Dragging;
        self.anchor = self.pointer;
        self.selection = Some((self.pointer.0, self.pointer.1, 0, 0));
        self.repaint();
    }

    fn left_down(&mut self) -> OverlayOutcome {
        if self.mode == Mode::ColorPick {
            return self.color_at_pointer().map_or(Out::Continue, Out::ColorPicked);
        }
        // An armed confirmation owns the click as it owns the keys: Close
        // again goes through with it; anywhere else calls it off, and the
        // click is swallowed so an answer never doubles as a stroke.
        if self.confirm {
            let on_close = self.panel_space().is_some_and(|(sel, bounds)| {
                let actions = self.actions();
                let origin = action_panel_origin(bounds, sel, actions);
                matches!(action_at(origin, self.cp(), actions), Some((_, Action::Close)))
            });
            if on_close { return self.discard_session(); }
            self.confirm = false;
            self.repaint();
            return Out::Continue;
        }
        let on_flyout = self.flyout_rect().is_some_and(|(r, ..)| rect_contains(r, self.cp()));
        // The eyedropper takes the color under the click anywhere but on the
        // flyout, whose controls stay live (its own button puts it down, a
        // swatch picks that color instead).
        if self.eyedropper && !on_flyout {
            self.pick_color_at_pointer();
            return Out::Continue;
        }
        // The flyout before the typing check below, so Text's size slider
        // and colors change the words being typed instead of ending them. A
        // press on its padding is swallowed rather than drawing under it.
        if let Some((s, _)) = self.slider_at_pointer() {
            self.held = Some(Held::Slider(s));
            self.slider_to_pointer(s);
            // Held shows (the thumb lifts, its value floats over it) even
            // when the press lands on the value it already has.
            self.repaint();
            return Out::Continue;
        }
        if self.press_flyout_looks() { return Out::Continue; }
        if self.press_flyout_colors() {
            let screen = std::mem::take(&mut self.wants_screen_pick);
            return if screen { Out::PickScreenColor } else { Out::Continue };
        }
        if on_flyout { return Out::Continue; }
        // A click anywhere while typing keeps what was typed, then goes on
        // to do what it would have done.
        if self.state == State::Typing { self.finish_text(); }
        // The panels before anything that draws, so a button always wins
        // over a stroke starting inside the selection.
        if self.state == State::Ready {
            if let Some(answer) = self.press_panels() { return answer; }
        }
        match self.state {
            State::Waiting => {
                let dock = self.mode_bar();
                let cp = self.cp();
                if rect_contains(dock.rect, cp) {
                    if let Some(&(mode, _)) = dock.chips.iter().find(|(_, r)| rect_contains(*r, cp)) {
                        self.set_pick_mode(mode);
                    }
                    return Out::Continue;
                }
                self.update_target();
                // Screen and All screens take a click, never a drag; the
                // reading modes drag like Region.
                if matches!(self.hover.mode.available(self.screens()), PickMode::Screen | PickMode::AllScreens) {
                    self.hover.press_pending = true;
                } else {
                    self.start_region();
                }
            }
            State::Ready => self.press_on_picture(),
            _ => {}
        }
        Out::Continue
    }

    /// A press on the tool column, the action row or the timeline, with
    /// what it answers. `None` when it was on none of them.
    fn press_panels(&mut self) -> Option<OverlayOutcome> {
        // In chrome space, where the panels are laid out.
        let (sel, bounds) = self.panel_space()?;
        let p = self.cp();
        let slots = self.tool_set().slots();
        // Record mode shows no column, so its buttons take no clicks there.
        let slot = slot_at(slots, tool_panel_origin_for(slots, bounds, sel, self.actions()), p).filter(|_| self.mode != Mode::Record);
        if let Some((_, slot)) = slot {
            match slot {
                ToolSlot::Move => self.toggle_select_mode(),
                ToolSlot::Tool(t) => self.pick_tool(t),
                ToolSlot::Ink => self.press_ink_slot(),
                ToolSlot::Undo => self.undo(),
                ToolSlot::Redo => self.redo(),
            }
            self.repaint();
            return Some(Out::Continue);
        }
        let actions = self.actions();
        if let Some((_, action)) = action_at(action_panel_origin(bounds, sel, actions), p, actions) {
            let shift = self.mods.shift_key();
            return Some(match action {
                Action::Pin => self.commit_as_pin(),
                Action::Copy if shift => self.commit_as_text(),
                Action::Copy => self.commit_as_copy(),
                Action::Save if shift => self.commit_as_save_as(),
                Action::Save => self.commit(),
                Action::Record => self.commit_as_record(),
                Action::Upload => self.commit_as_upload(),
                Action::Close => self.request_close(),
            });
        }
        // The timeline exists only in a video with a known length, so it can
        // never take a click anywhere else.
        self.timeline_len()?;
        let bar = timeline_bar_rect(bounds);
        if rect_contains(timeline_chip_rect(bar), p) {
            if let Some(clip) = self.clip.as_mut() { clip.choice = (clip.choice + 1) % DURATIONS.len(); }
            self.repaint();
            return Some(Out::Continue);
        }
        if rect_contains(bar, p) {
            // Seek to the press, then follow the drag until the release.
            self.held = Some(Held::Playhead);
            self.scrub_to_pointer(true);
            return Some(Out::Continue);
        }
        None
    }

    /// A press with a region picked, off the panels.
    fn press_on_picture(&mut self) {
        // An edge or corner wins over drawing: it resizes. Not on a locked
        // selection, whose picture or frame the ink is pinned to, and not in
        // select mode, which gives the edge band back to ink drawn against
        // the border.
        if let Some(sel) = self.selection.filter(|_| !self.mode.locked() && !self.select.on) {
            let edge = self.edge_at(sel);
            if edge != Edge::None {
                self.state = State::Resizing;
                self.grabbed_edge = edge;
                self.repaint();
                return;
            }
        }
        // Select mode takes the topmost ink under the press and holds it. A
        // press on nothing only drops the pick: it never starts a region, so
        // no stray click here loses ink.
        if self.select.on {
            self.select.picked = self.ink_at_pointer();
            if self.select.picked.is_some() {
                self.state = State::Moving;
                self.select.last = self.pointer;
                self.select.moved = (0.0, 0.0);
            }
            self.repaint();
            return;
        }
        // Crop in hand: a press on the picture takes the crop's edge or
        // corner under it, or starts a new crop.
        if self.is_editor() && self.armed && self.tool == Tool::Crop {
            if let (Some(pic), Some(sel)) = (self.picture, self.selection) {
                if rect_contains(pic, self.pointer) {
                    let grab = match self.edge_at(sel) {
                        Edge::None => CropGrab::New(self.pointer),
                        edge => CropGrab::Edge(edge),
                    };
                    self.crop_drag = Some(CropDrag { before: sel, grab });
                    self.repaint();
                    return;
                }
            }
        }
        if !self.pointer_in_selection() {
            if self.is_editor() {
                // The canvas around the picture is the window's handle.
                self.ask(HostAsk::DragWindow);
            } else {
                // A press outside starts a new region. The old ink goes onto
                // the undo log first, so undoing brings it back with the
                // region it was drawn in, not this fresh one.
                self.clear_ink_recoverably();
                self.start_region();
                self.next_step = self.settings.effective_step_start().max(1);
            }
            return;
        }
        // Nothing drawn here could reach a recording.
        if self.mode == Mode::Record { return; }
        // No tool in hand: the picture moves the editor window.
        if self.is_editor() && !self.armed {
            self.ask(HostAsk::DragWindow);
            return;
        }
        // With a tool in hand a press always draws, over a mark or not:
        // moving is Move's alone (Brandon 2026-11-29: writing a T, its second
        // stroke picked up the first).
        let at = Point2::new(self.pointer.0 as f32, self.pointer.1 as f32);
        match self.tool {
            // Step places a numbered marker where it is clicked; there is no
            // drag.
            Tool::Step => {
                self.add_ink(Annotation::step_styled(at, self.next_step, self.step_look));
                self.next_step = self.next_step.saturating_add(1);
                self.repaint();
            }
            Tool::Text => self.start_typing(at),
            Tool::Highlight => self.press_highlight(),
            _ => {
                if let Some(a) = self.start_annotation() {
                    self.draft = Some(a);
                    self.state = State::Inking;
                    // A freehand stroke takes the moves the window misses.
                    if self.draft.as_ref().is_some_and(is_freehand) { self.moves.start(&self.host, self.pointer_win); }
                    self.repaint();
                }
            }
        }
    }

    /// Place the Text caret at `at`, in Text's own size.
    fn start_typing(&mut self, at: Point2) {
        let px = self.text_px;
        self.draft = Some(Annotation::text_sized(self.stroke.color, at, "", px));
        self.state = State::Typing;
        self.set_typing(true);
        // An input method's candidate window goes by the caret, so it never
        // covers what is being typed.
        self.ask(HostAsk::ImeArea((at.x as i32, at.y as i32, 1, px.ceil() as i32)));
        flashrail_core::detail!("typing from ({}, {})", at.x, at.y);
        self.repaint();
    }

    /// `a` joins the ink as one undo step. In a video it is stamped with its
    /// window then (`ink_window`); untouched (playhead at 0, chip at "End")
    /// that is none, so such a session burns exactly as one without a
    /// timeline.
    pub(super) fn add_ink(&mut self, mut a: Annotation) {
        if self.clip.is_some() { a.time = self.ink_window(); }
        self.ink.push(a.clone());
        self.history.record(EditOp::Add { index: self.ink.len() - 1, annotation: a });
    }

    fn left_up(&mut self) -> OverlayOutcome {
        match self.held {
            // A slider or the spectrum let go: its value is saved, so the
            // next session opens with it.
            Some(Held::Slider(_) | Held::Spectrum) => {
                self.held = None;
                self.save_sliders();
                // The value's bubble goes; the thumb stays lifted only if
                // the pointer is still on its row.
                self.refresh_grip();
                self.repaint();
                return Out::Continue;
            }
            // The playhead let go: one exact frame where it stopped, since
            // the drag only swapped frames now and then.
            Some(Held::Playhead) => {
                self.held = None;
                self.refresh_grip();
                self.scrub_to_pointer(true);
            }
            None => {}
        }
        if self.crop_drag.is_some() {
            self.finish_crop();
            return Out::Continue;
        }
        match self.state {
            State::Waiting if std::mem::take(&mut self.hover.press_pending) => return self.take_target(),
            State::Dragging => {
                let r = rect_from(self.anchor, self.pointer);
                match (r.2 < 4, r.3 < 4) {
                    // A click, not a drag: take what the highlight shows.
                    (true, true) => return self.take_target(),
                    (false, false) => {
                        self.selection = Some(r);
                        self.state = State::Ready;
                        let switch = self.switch_held();
                        return self.finish_selection(switch);
                    }
                    // A sliver: nothing to take.
                    _ => {
                        self.state = State::Waiting;
                        self.selection = None;
                    }
                }
                self.repaint();
            }
            State::Inking => {
                // A click with Spotlight or Magnify made nothing worth keeping
                // (it would dim everything, or be a dot).
                if let Some(a) = self.draft.take().filter(|a| !a.is_degenerate()) { self.add_ink(a); }
                self.state = State::Ready;
                self.repaint();
            }
            State::Moving => self.finish_move(),
            State::Resizing => {
                self.state = State::Ready;
                self.grabbed_edge = Edge::None;
                self.ask(HostAsk::Cursor(CursorIcon::Crosshair));
                self.repaint();
            }
            _ => {}
        }
        Out::Continue
    }

    /// A right click finishes the capture, or drops the stroke being drawn.
    /// It backs out of a color pick.
    fn right_down(&mut self) -> OverlayOutcome {
        if self.mode == Mode::ColorPick { return Out::Cancelled; }
        if self.state != State::Inking { return self.commit(); }
        self.draft = None;
        self.state = State::Ready;
        self.repaint();
        Out::Continue
    }

    /// Ctrl+A: the whole monitor under the pointer, or every monitor when the
    /// selection already is that monitor. Before any region exists it
    /// finishes like a drag let go. A locked selection has nothing to pick.
    fn select_all(&mut self) -> OverlayOutcome {
        if self.mode.locked() || !matches!(self.state, State::Waiting | State::Ready) { return Out::Continue; }
        let size = self.host.size;
        let screen = self.chrome_bounds(self.pointer);
        let next = if self.selection == Some(screen) { (0, 0, size.0 as i32, size.1 as i32) } else { screen };
        let first = self.state == State::Waiting;
        self.selection = Some(next);
        self.state = State::Ready;
        self.tip = None;
        if first {
            // Ctrl is part of this shortcut, so it is the switch key only when
            // it was already held as the capture key went.
            let switch = self.hold_at_press || (session::switch_key(&self.settings) != SwitchKey::Ctrl && self.switch_held());
            return self.finish_selection(switch);
        }
        self.repaint();
        Out::Continue
    }

    /// A key, preferring the text the platform made of it while typing.
    /// That text is what the keystroke produces after the layout, dead keys
    /// and modifiers ("é" from ' then e, "ł" from AltGr+L, "Ω" on a Greek
    /// layout), which the key's own identity can't say. Control characters
    /// (Enter, Tab, Backspace and Esc come with text of their own) drop
    /// through to `handle_key`, which owns every command key.
    fn key_with_text(&mut self, key: Key, text: Option<String>) -> OverlayOutcome {
        if self.state == State::Typing && !self.mods.control_key() {
            let typed = text.as_deref().map(sanitize_input).unwrap_or_default();
            // A new line only ever comes from Enter, which `handle_key`
            // treats as finishing; that decision stays there.
            if !typed.is_empty() && !typed.contains('\n') {
                self.insert_text(&typed);
                return Out::Continue;
            }
        }
        self.handle_key(key)
    }

    fn insert_text(&mut self, typed: &str) {
        if typed.is_empty() { return; }
        if let Some(Annotation { kind: AnnotationKind::Text { text, .. }, .. }) = self.draft.as_mut() {
            text.push_str(typed);
            self.repaint();
        }
    }

    /// The input method on for typing and off after, any half-composed text
    /// dropped. Always on, an East Asian input method would swallow the
    /// one-letter tool keys.
    fn set_typing(&mut self, on: bool) {
        self.preedit.clear();
        self.ask(HostAsk::ImeAllowed(on));
    }

    fn on_ime(&mut self, ime: Ime) -> OverlayOutcome {
        if self.state != State::Typing { return Out::Continue; }
        match ime {
            // Final: in it goes, exactly as the input method built it.
            Ime::Commit(s) => {
                self.preedit.clear();
                self.insert_text(&sanitize_input(&s));
            }
            // Still composing: shown after the caret, never stored, gone if
            // the typing is cancelled.
            Ime::Preedit(s) => {
                self.preedit = sanitize_input(&s);
                self.repaint();
            }
            Ime::Enabled | Ime::Disabled => {
                self.preedit.clear();
                self.repaint();
            }
        }
        Out::Continue
    }

    /// Keep what was typed, if anything was, and stop typing.
    fn finish_text(&mut self) {
        if let Some(a) = self.draft.take() {
            if matches!(&a.kind, AnnotationKind::Text { text, .. } if !text.trim().is_empty()) { self.add_ink(a); }
        }
        self.state = State::Ready;
        self.set_typing(false);
        self.repaint();
    }

    /// The keys while typing: Esc drops the text, Enter keeps it (Shift+Enter
    /// starts a new line), Backspace takes back one visible character.
    fn typing_key(&mut self, key: Key) -> OverlayOutcome {
        flashrail_core::detail!("typing key {key:?}");
        match key {
            Key::Named(NamedKey::Escape) => {
                self.draft = None;
                self.state = State::Ready;
                self.set_typing(false);
                self.repaint();
            }
            Key::Named(NamedKey::Enter) if self.mods.shift_key() => self.insert_text("\n"),
            Key::Named(NamedKey::Enter) => self.finish_text(),
            Key::Named(NamedKey::Backspace) => {
                // The input method cancels its own half-composed text; this
                // removes one character as seen, which for combining marks
                // or joined emoji is several code points.
                if let Some(Annotation { kind: AnnotationKind::Text { text, .. }, .. }) = self.draft.as_mut() {
                    pop_grapheme(text);
                    self.repaint();
                }
            }
            // For layouts and platforms that give a key no text;
            // `key_with_text` covers the usual case.
            Key::Named(NamedKey::Space) => self.insert_text(" "),
            // Ctrl with a letter is a command (Ctrl+Z, Ctrl+S), not text.
            Key::Character(s) if !self.mods.control_key() => self.insert_text(&sanitize_input(&s)),
            _ => {}
        }
        Out::Continue
    }

    pub(super) fn handle_key(&mut self, key: Key) -> OverlayOutcome {
        flashrail_core::detail!("key {:?} while {:?} with {:?}", key, self.state, self.mods);
        // A color pick knows one key: Esc backs out.
        if self.mode == Mode::ColorPick {
            return if key == Key::Named(NamedKey::Escape) { Out::Cancelled } else { Out::Continue };
        }
        if self.state == State::Typing { return self.typing_key(key); }
        // An armed confirmation owns the keyboard: Esc again goes through
        // with it, any other key calls it off. Enter deliberately does not
        // confirm: everywhere else Enter saves, and a stray Esc followed by
        // the Enter meant all along must never lose work. A bare modifier
        // isn't an answer, so reaching for Ctrl+Z doesn't count.
        if self.confirm && !is_modifier_key(&key) {
            if key == Key::Named(NamedKey::Escape) { return self.discard_session(); }
            self.confirm = false;
            self.repaint();
            return Out::Continue;
        }
        // A held annotation has moved on screen but isn't on the undo log
        // until it is let go. Delete, undo and redo all drop the pick, which
        // would lose that step and leave the picture out of step with the
        // log, so the move is settled first, as if the button came up.
        let edits = matches!(key, Key::Named(NamedKey::Delete | NamedKey::Backspace))
            || (matches!(key, Key::Character(_)) && self.mods.control_key());
        if self.state == State::Moving && edits { self.finish_move(); }
        match key {
            Key::Named(NamedKey::Escape) => self.escape(),
            // The record picker's bar offers Enter to start before anything
            // is picked; a right click there still starts nothing.
            Key::Named(NamedKey::Enter) if self.mode == Mode::Record && self.state == State::Waiting => self.record_unpicked(),
            Key::Named(NamedKey::Enter) => self.commit(),
            // Tab: the next capture mode, before any region exists.
            Key::Named(NamedKey::Tab) if self.state == State::Waiting && self.mode.hovers() => {
                self.hover.tab_at = Some(Instant::now());
                let next = self.hover.mode.next(self.screens(), self.is_picker());
                self.set_pick_mode(next);
                Out::Continue
            }
            // Delete and Backspace remove the annotation picked in select
            // mode (undoably), and do nothing without one.
            Key::Named(NamedKey::Delete | NamedKey::Backspace) => {
                self.delete_picked();
                Out::Continue
            }
            Key::Character(s) => self.letter_key(&s),
            _ => Out::Continue,
        }
    }

    /// A character key outside typing: shortcuts.
    fn letter_key(&mut self, s: &str) -> OverlayOutcome {
        let (ctrl, shift) = (self.mods.control_key(), self.mods.shift_key());
        // Ctrl+A picks the whole screen, in record mode too.
        if ctrl && s.eq_ignore_ascii_case("a") { return self.select_all(); }
        // Record mode has no tools and nothing to save, copy or pin; every
        // other letter would promise something it can't do.
        if self.mode == Mode::Record { return Out::Continue; }
        let Some(c) = s.chars().next() else { return Out::Continue };
        let letter = c.to_ascii_lowercase();
        // Undo and redo work with no region on screen too: that is exactly
        // what a confirmed Esc leaves, and Ctrl+Z is the way back.
        if ctrl && matches!(letter, 'z' | 'y') {
            if letter == 'y' || shift { self.redo() } else { self.undo() }
            return Out::Continue;
        }
        if self.state != State::Ready { return Out::Continue; }
        if ctrl {
            return match (letter, shift) {
                ('s', true) => self.commit_as_save_as(),
                ('s', false) => self.commit(),
                // Ctrl+Shift+C copies the words in the picture.
                ('c', true) => self.commit_as_text(),
                ('c', false) => self.commit_as_copy(),
                ('p', _) => self.commit_as_pin(),
                _ => Out::Continue,
            };
        }
        if letter == 's' {
            // S: select mode, as its button. No tool's key is S.
            self.toggle_select_mode();
        } else if let Some(t) = Tool::from_key(c) {
            // As its button: out of select mode (or the next click would move
            // ink instead of drawing) and its flyout out.
            self.pick_tool(t);
        }
        Out::Continue
    }

    fn escape(&mut self) -> OverlayOutcome {
        if self.eyedropper {
            self.stop_picking();
            return Out::Continue;
        }
        // A crop being dragged goes back to how it was at the press.
        if let Some(drag) = self.crop_drag.take() {
            self.selection = Some(drag.before);
        } else if self.state == State::Inking {
            self.draft = None;
            self.state = State::Ready;
        } else if self.state == State::Moving {
            // Put it back where it was. Nothing was logged, so nothing to undo.
            let (dx, dy) = self.select.moved;
            if let Some(a) = self.select.picked.and_then(|i| self.ink.get_mut(i)) { edit::translate(a, -dx, -dy); }
            self.select.moved = (0.0, 0.0);
            self.state = State::Ready;
            if !self.select.on { self.select.picked = None; }
        } else if self.select.on || self.select.picked.is_some() {
            self.leave_select_mode();
        } else if self.has_unsaved_work() {
            if !self.settings.capture.confirm_on_close { return self.discard_session(); }
            self.confirm = true;
        } else {
            return Out::Cancelled;
        }
        self.repaint();
        Out::Continue
    }

    /// An update wants to restart Snapflare: with marks to lose, the editor
    /// comes forward and asks its own discard question (`false`); with
    /// nothing to lose it can close now (`true`).
    pub fn ask_to_close(&mut self) -> bool {
        if !self.has_unsaved_work() { return true; }
        self.confirm = true;
        self.ask(HostAsk::ClaimFocus);
        self.repaint();
        false
    }

    fn discard_session(&mut self) -> OverlayOutcome {
        self.confirm = false;
        // Noted, so a Restart now waiting on this question goes ahead
        // only when the editor closed through its answer.
        self.closed_by_discard = true;
        Out::Cancelled
    }

    /// Whether closing would lose work: ink on the picture, ink being drawn,
    /// or anything the undo log could still bring back (a cleared picture
    /// is one Ctrl+Z away).
    fn has_unsaved_work(&self) -> bool {
        !self.ink.is_empty() || self.draft.is_some() || self.history.holds_recoverable_work()
    }

    /// The Close button and the window manager's close: they ask when
    /// `confirm_on_close` is on; with nothing to lose or confirmation off,
    /// the overlay closes directly.
    fn request_close(&mut self) -> OverlayOutcome {
        if !self.has_unsaved_work() { return Out::Cancelled; }
        if !self.settings.capture.confirm_on_close { return self.discard_session(); }
        self.confirm = true;
        self.repaint();
        Out::Continue
    }

    pub(super) fn leave_select_mode(&mut self) {
        self.select.on = false;
        self.select.picked = None;
    }

    /// The topmost ink under the pointer. In a video only what shows at the
    /// playhead counts: what can't be seen can't be clicked.
    pub(super) fn ink_at_pointer(&self) -> Option<usize> {
        let p = Point2::new(self.pointer.0 as f32, self.pointer.1 as f32);
        match &self.clip {
            Some(clip) => self.ink.iter().rposition(|a| visible_at(a, clip.at) && edit::hit_test(a, p)),
            None => edit::hit_test_topmost(&self.ink, p),
        }
    }

    /// Select mode on or off: the column's Move button and S.
    pub(super) fn toggle_select_mode(&mut self) {
        if self.select.on {
            self.leave_select_mode();
        } else {
            self.select.on = true;
            self.flyout = None;
            self.stop_picking();
        }
        self.refresh_tip();
        self.refresh_grip();
        self.update_cursor();
        self.repaint();
    }

    /// A held annotation let go: its whole drag is one undo step, so one
    /// Ctrl+Z puts it back where it started. Also before any key that would
    /// drop the pick mid-drag.
    fn finish_move(&mut self) {
        self.state = State::Ready;
        let (dx, dy) = std::mem::take(&mut self.select.moved);
        if let Some(index) = self.select.picked.filter(|_| (dx, dy) != (0.0, 0.0)) {
            self.history.record(EditOp::Move { index, dx, dy });
        }
        if !self.select.on { self.select.picked = None; }
        self.repaint();
    }

    /// Remove the annotation picked in select mode, logged so undo and redo
    /// both replay it.
    fn delete_picked(&mut self) {
        let Some(index) = self.select.picked.take() else { return };
        if index >= self.ink.len() { return; }
        let annotation = self.ink.remove(index);
        self.history.record(EditOp::Delete { index, annotation });
        self.next_step =
            edit::next_step_number(&self.ink).max(self.settings.effective_step_start().max(1));
        self.repaint();
    }

    pub(super) fn undo(&mut self) {
        // A crop still being dragged is let go first, so it is what's undone.
        if self.crop_drag.is_some() { self.finish_crop(); }
        let Some(op) = self.history.undo(&mut self.ink) else { return };
        if let EditOp::Crop { before, .. } = op { self.selection = Some(before); }
        self.after_history();
        // Undoing the clear that Esc (or a press outside the region) made
        // brings the region back with the ink, right where it was, rather
        // than leaving a region to drag again first.
        let cleared = matches!(op, EditOp::Clear { .. });
        if cleared && self.state == State::Waiting && self.selection.is_none() && !self.ink.is_empty() {
            if let Some(r) = self.cleared_selection {
                self.selection = Some(r);
                self.state = State::Ready;
            }
        }
    }

    pub(super) fn redo(&mut self) {
        if self.crop_drag.is_some() { self.finish_crop(); }
        let Some(op) = self.history.redo(&mut self.ink) else { return };
        if let EditOp::Crop { after, .. } = op { self.selection = Some(after); }
        self.after_history();
    }

    /// A crop let go: a click (no rectangle to speak of) leaves the crop as
    /// it was; anything else is one undo step.
    fn finish_crop(&mut self) {
        let Some(drag) = self.crop_drag.take() else { return };
        let now = self.selection.unwrap_or(drag.before);
        if now.2 < 4 || now.3 < 4 {
            self.selection = Some(drag.before);
        } else if now != drag.before {
            self.history.record(EditOp::Crop { before: drag.before, after: now });
        }
        self.repaint();
    }

    /// After any undo or redo: the Step numbers follow the markers left, and
    /// the select-mode pick goes, since indices shift.
    fn after_history(&mut self) {
        self.next_step =
            edit::next_step_number(&self.ink).max(self.settings.effective_step_start().max(1));
        self.select.picked = None;
        self.repaint();
    }

    /// Take the ink off the picture without destroying it. Both ways of
    /// clearing a region (a confirmed Esc, a press outside it) once threw
    /// the ink away, so one stray key could wipe minutes of work. Now it
    /// goes onto the undo log as one step, and `undo` restores the region
    /// with it.
    fn clear_ink_recoverably(&mut self) {
        if self.ink.is_empty() { return; }
        if self.selection.is_some() { self.cleared_selection = self.selection; }
        let annotations = std::mem::take(&mut self.ink);
        self.history.record(EditOp::Clear { annotations });
        self.select.picked = None;
    }

    /// Whether the switch key flips this capture: held as the hotkey went,
    /// or held now, as the region is let go.
    pub(super) fn switch_held(&self) -> bool { self.hold_at_press || self.key_down(session::switch_key(&self.settings)) }

    /// Whether QR's own key is down now, flipping what a link does. Only
    /// now: a key held as the capture key went was about the capture.
    pub(super) fn qr_key_down(&self) -> bool { self.key_down(session::qr_switch_key(&self.settings)) }

    pub(super) fn key_down(&self, key: SwitchKey) -> bool {
        match key {
            SwitchKey::Shift => self.mods.shift_key(),
            SwitchKey::Ctrl => self.mods.control_key(),
            SwitchKey::Alt => self.mods.alt_key(),
            // Any other key: Windows says whether it is down even when the
            // keyboard went elsewhere.
            #[cfg(windows)]
            SwitchKey::Key(vk) => unsafe {
                windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(vk as i32) as u16 & 0x8000 != 0
            },
            #[cfg(not(windows))]
            SwitchKey::Key(_) => false,
        }
    }
}

/// The chrome's scale once a window of its own lands on a screen of
/// `scale_factor`: that screen's, capped at `room` (the scale the window's
/// room for its chrome was kept for), since the window keeps its size.
pub(super) fn chrome_scale_after_move(scale_factor: f64, room: f32) -> f32 {
    flashrail_core::display_map::sanitize_scale(scale_factor as f32).min(room)
}

/// A mark drawn by dragging along a path (Pen and Marker), as opposed to
/// one stretched between two corners.
fn is_freehand(a: &Annotation) -> bool { matches!(a.kind, AnnotationKind::Pen { .. } | AnnotationKind::Marker { .. }) }

/// A bare modifier press. Hosts send these as ordinary keys, and they
/// must not count as "any other key" while a confirmation is up: reaching
/// for Ctrl+Z would quietly dismiss it.
pub(super) fn is_modifier_key(key: &Key) -> bool {
    use NamedKey::*;
    matches!(key, Key::Named(
        Shift | Control | Alt | AltGraph | Super | Meta | Hyper | Fn | FnLock
            | CapsLock | NumLock | ScrollLock | Symbol | SymbolLock
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bare_modifier_is_no_answer_to_a_confirmation() {
        for k in [NamedKey::Shift, NamedKey::Control, NamedKey::Alt, NamedKey::AltGraph, NamedKey::CapsLock] {
            assert!(is_modifier_key(&Key::Named(k)), "{k:?}");
        }
        for k in [NamedKey::Escape, NamedKey::Enter, NamedKey::Tab, NamedKey::Delete] {
            assert!(!is_modifier_key(&Key::Named(k)), "{k:?}");
        }
        assert!(!is_modifier_key(&Key::Character("p".into())));
    }

    /// An editor window opened on the 150 % screen and dragged to the 200 %
    /// one keeps its chrome at 150 % (its room was kept for that); back on a
    /// 100 % screen it takes 100 %; a window with no room to keep takes any.
    #[test]
    fn a_moved_window_never_outgrows_its_room() {
        assert_eq!(chrome_scale_after_move(2.0, 1.5), 1.5);
        assert_eq!(chrome_scale_after_move(1.0, 1.5), 1.0);
        assert_eq!(chrome_scale_after_move(2.0, f32::INFINITY), 2.0);
        assert_eq!(chrome_scale_after_move(f64::NAN, 1.5), 1.0);
    }

    #[test]
    fn clear_copying_unfreezes_editor_input_after_copy_failure() {
        let mut settings = Screenshot::default();
        settings.step_start = 4;
        let pic = ImageBuffer::from_pixel(200, 120, Rgba([40, 40, 44, 255]));
        let mut overlay = Overlay::new(
            HostFacts::headless((0, 0), (200, 120)),
            None,
            DesktopGeometry::bitmap(200, 120),
            pic,
            None,
            settings,
        );
        assert_eq!(overlay.next_step, 4);
        overlay.set_copying();
        assert!(overlay.is_copying());
        assert!(matches!(
            overlay.handle_event(EdEvent::Key {
                key: Key::Named(NamedKey::Escape),
                text: None,
                pressed: true,
            }),
            OverlayOutcome::Continue
        ));
        overlay.clear_copying();
        assert!(!overlay.is_copying());
        assert!(matches!(
            overlay.handle_event(EdEvent::Key {
                key: Key::Named(NamedKey::Escape),
                text: None,
                pressed: true,
            }),
            OverlayOutcome::Cancelled
        ));
    }
}
