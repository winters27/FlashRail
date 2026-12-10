//! The GPUI view that drives the capture editor (`Window::Capture`).
//!
//! `OverlayView` turns GPUI's input into the editor's events, paints the editor's frame as
//! tiles, and hands what the editor asks and answers to the host that owns the window.

use std::sync::Arc;

use gpui_kit::{
    div, prelude::*, px, size, App, Bounds, Context, FocusHandle, Focusable, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Window,
};

use std::collections::VecDeque;
use std::ops::Range;
use std::time::Instant;

use gpui_kit::{
    canvas, point, CursorHideMode, ElementInputHandler, EntityInputHandler, EventEmitter,
    KeyUpEvent, Keystroke, Modifiers, ModifiersChangedEvent, MouseExitEvent, Pixels, Point,
    RenderImage, ScrollDelta, ScrollEvent, Task, UTF16Selection,
};

use crate::ui::capture::editor::event::{
    EdButton, EdDelta, EdEvent, EdIme, EdKey, Mods, NamedKey,
};
use crate::ui::capture::editor::host::HostAsk;
use crate::ui::capture::editor::wake::Waker;
use crate::ui::capture::editor::{Overlay, OverlayOutcome};
use crate::ui::capture::pixels::Rect;
use crate::ui::capture::tiles::{paint_base_tile, PaddedTile, TileSet};
use crate::ui::guard::{guard, polled};

pub const CAPTURE_WINDOW_TITLE: &str = "FlashRail Capture";

/// What GPUI's Windows layer multiplied a wheel notch by: the system's lines per notch, or,
/// while Shift is held, its characters per notch (GPUI then reports the notch as sideways
/// movement). The editor counts notches, as winit reports them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WheelSteps {
    pub lines: f32,
    pub chars: f32,
}

impl WheelSteps {
    /// Windows' own defaults.
    pub const DEFAULT: Self = Self {
        lines: 3.0,
        chars: 3.0,
    };

    /// The settings as Windows holds them now, read the way GPUI reads them.
    pub fn now() -> Self {
        #[cfg(windows)]
        {
            use windows::Win32::UI::WindowsAndMessaging::{
                SystemParametersInfoW, SPI_GETWHEELSCROLLCHARS, SPI_GETWHEELSCROLLLINES,
                SYSTEM_PARAMETERS_INFO_ACTION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
            };
            let read = |action: SYSTEM_PARAMETERS_INFO_ACTION, fallback: f32| {
                let mut value = 0u32;
                // SAFETY: `value` outlives the call and is the UINT this action fills.
                let got = unsafe {
                    SystemParametersInfoW(
                        action,
                        0,
                        Some((&mut value as *mut u32).cast()),
                        SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
                    )
                };
                if got.is_ok() {
                    value as f32
                } else {
                    fallback
                }
            };
            Self {
                lines: read(SPI_GETWHEELSCROLLLINES, Self::DEFAULT.lines),
                chars: read(SPI_GETWHEELSCROLLCHARS, Self::DEFAULT.chars),
            }
        }
        #[cfg(not(windows))]
        {
            Self::DEFAULT
        }
    }
}

/// What the pointer, keyboard and wheel gave the view, as GPUI describes it.
pub enum Input<'a> {
    Modifiers(Modifiers),
    Key {
        keystroke: &'a Keystroke,
        pressed: bool,
    },
    Moved(Point<Pixels>),
    Button {
        button: MouseButton,
        pressed: bool,
        at: Point<Pixels>,
    },
    Wheel(&'a ScrollDelta, WheelSteps),
    Left,
}

/// Turns GPUI input into the editor's events: positions in device pixels, modifiers as the
/// editor reads them, and each key with the text it types only when no input handler is
/// about to receive that text.
#[derive(Debug, Clone)]
pub struct Translator {
    /// Device pixels per logical pixel.
    pub scale: f32,
    /// The editor is typing text: the input handler gets the characters, so a printable key
    /// is not sent as a key as well.
    pub typing: bool,
    /// An input method holds a composition: it owns the keyboard until it commits.
    pub composing: bool,
    held: Modifiers,
    at: Option<(i32, i32)>,
}

impl Translator {
    pub fn new(scale: f32) -> Self {
        Self {
            scale,
            typing: false,
            composing: false,
            held: Modifiers::default(),
            at: None,
        }
    }

    fn device(&self, p: Point<Pixels>) -> (i32, i32) {
        (
            (f32::from(p.x) * self.scale).round() as i32,
            (f32::from(p.y) * self.scale).round() as i32,
        )
    }

    pub fn translate(&mut self, input: Input<'_>) -> Vec<EdEvent> {
        match input {
            Input::Modifiers(now) => self.modifiers(now),
            Input::Key { keystroke, pressed } => self.key(keystroke, pressed),
            Input::Moved(p) => {
                let at = self.device(p);
                self.at = Some(at);
                vec![EdEvent::CursorMoved(at.0, at.1)]
            }
            Input::Button {
                button,
                pressed,
                at,
            } => {
                let Some(button) = editor_button(button) else {
                    return Vec::new();
                };
                let spot = self.device(at);
                let mut events = Vec::new();
                if self.at != Some(spot) {
                    self.at = Some(spot);
                    events.push(EdEvent::CursorMoved(spot.0, spot.1));
                }
                events.push(EdEvent::Mouse { button, pressed });
                events
            }
            Input::Wheel(delta, steps) => match delta {
                ScrollDelta::Lines(p) if p.y != 0.0 && steps.lines > 0.0 => {
                    vec![EdEvent::Wheel(EdDelta::Lines(p.y / steps.lines))]
                }
                ScrollDelta::Lines(p) if self.held.shift && p.x != 0.0 && steps.chars > 0.0 => {
                    vec![EdEvent::Wheel(EdDelta::Lines(p.x / steps.chars))]
                }
                ScrollDelta::Pixels(p) if f32::from(p.y) != 0.0 => {
                    vec![EdEvent::Wheel(EdDelta::Pixels(f32::from(p.y) * self.scale))]
                }
                _ => Vec::new(),
            },
            Input::Left => {
                self.at = None;
                vec![EdEvent::CursorLeft]
            }
        }
    }

    /// GPUI reports a bare modifier only as a change of the held set. The editor, as under
    /// winit, is told the set and then each modifier that moved as a key, Shift, Control,
    /// Alt, Super in that order. Control is not held while Alt is: Ctrl+Alt is AltGr.
    fn modifiers(&mut self, now: Modifiers) -> Vec<EdEvent> {
        let before = std::mem::replace(&mut self.held, now);
        if before == now {
            return Vec::new();
        }
        let mut events = vec![EdEvent::ModifiersChanged(Mods {
            shift: now.shift,
            control: now.control && !now.alt,
            alt: now.alt,
        })];
        for (was, is, key) in [
            (before.shift, now.shift, NamedKey::Shift),
            (before.control, now.control, NamedKey::Control),
            (before.alt, now.alt, NamedKey::Alt),
            (before.platform, now.platform, NamedKey::Super),
        ] {
            if was != is {
                events.push(EdEvent::Key {
                    key: EdKey::Named(key),
                    text: None,
                    pressed: is,
                });
            }
        }
        events
    }

    fn key(&mut self, keystroke: &Keystroke, pressed: bool) -> Vec<EdEvent> {
        let typed = keystroke
            .key_char
            .as_deref()
            .filter(|t| t.chars().next().is_some_and(|c| !c.is_control()))
            .map(str::to_owned);
        if pressed && (self.composing || (self.typing && typed.is_some())) {
            return Vec::new();
        }
        let key = match keystroke.key.as_str() {
            "escape" => EdKey::Named(NamedKey::Escape),
            "enter" => EdKey::Named(NamedKey::Enter),
            "backspace" => EdKey::Named(NamedKey::Backspace),
            "delete" => EdKey::Named(NamedKey::Delete),
            "tab" => EdKey::Named(NamedKey::Tab),
            "space" => EdKey::Named(NamedKey::Space),
            "left" => EdKey::Named(NamedKey::ArrowLeft),
            "right" => EdKey::Named(NamedKey::ArrowRight),
            "up" => EdKey::Named(NamedKey::ArrowUp),
            "down" => EdKey::Named(NamedKey::ArrowDown),
            "home" => EdKey::Named(NamedKey::Home),
            "end" => EdKey::Named(NamedKey::End),
            "pageup" => EdKey::Named(NamedKey::PageUp),
            "pagedown" => EdKey::Named(NamedKey::PageDown),
            other if other.chars().count() > 1 => EdKey::Named(NamedKey::Other),
            other => EdKey::Character(typed.clone().unwrap_or_else(|| other.to_owned())),
        };
        let text = typed.filter(|_| pressed && !self.typing);
        vec![EdEvent::Key {
            key,
            text,
            pressed,
        }]
    }
}

fn editor_button(button: MouseButton) -> Option<EdButton> {
    match button {
        MouseButton::Left => Some(EdButton::Left),
        MouseButton::Right => Some(EdButton::Right),
        MouseButton::Middle => Some(EdButton::Middle),
        _ => None,
    }
}

/// The channel a worker's answer wakes the view through, and the waker that feeds it. The
/// waker goes to the editor's `Jobs` before the editor is built; the view takes the rest.
pub struct Wake {
    waker: Waker,
    rx: async_channel::Receiver<()>,
}

impl Wake {
    pub fn new() -> Self {
        let (tx, rx) = async_channel::bounded::<()>(1);
        let waker = Waker::new(Arc::new(move || {
            let _ = tx.try_send(());
        }));
        Self { waker, rx }
    }

    pub fn waker(&self) -> Waker {
        self.waker.clone()
    }
}

impl Default for Wake {
    fn default() -> Self {
        Self::new()
    }
}

/// What the view tells its host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayEvent {
    /// `take_asks` has something new.
    Asked,
    /// `take_outcomes` has something new.
    Answered,
}

/// The capture screen and the editor in a GPUI window: one `editor::Overlay` driven by the
/// window's input, shown through padded tiles of its frame.
pub struct OverlayView {
    overlay: Overlay,
    focus: FocusHandle,
    translator: Translator,
    waker: Waker,
    tiles: TileSet,
    stale: Vec<Arc<RenderImage>>,
    presented: u64,
    rebuilt: usize,
    scale: Option<f32>,
    size: Option<(u32, u32)>,
    redraw: bool,
    asks: Vec<HostAsk>,
    outcomes: Vec<OverlayOutcome>,
    fresh_asks: bool,
    fresh_outcomes: bool,
    ime_area: Option<Rect>,
    marked: Option<Range<usize>>,
    armed: Option<Instant>,
    clock: Option<Task<()>>,
    wake_task: Option<Task<()>>,
    cursor_mode: CursorHideMode,
}

impl EventEmitter<OverlayEvent> for OverlayView {}

impl OverlayView {
    pub fn new(overlay: Overlay, wake: Wake, cx: &mut Context<Self>) -> Self {
        let cursor_mode = cx.cursor_hide_mode();
        cx.set_cursor_hide_mode(CursorHideMode::Never);
        let rx = wake.rx;
        let wake_task = cx.spawn(async move |view, cx| {
            polled("the capture overlay's wake loop", async move {
                while rx.recv().await.is_ok() {
                    if view.update(cx, |view, cx| view.woken(cx)).is_err() {
                        break;
                    }
                }
            })
            .await
        });
        let mut view = Self {
            overlay,
            focus: cx.focus_handle(),
            translator: Translator::new(1.0),
            waker: wake.waker,
            tiles: TileSet::new(),
            stale: Vec::new(),
            presented: 0,
            rebuilt: 0,
            scale: None,
            size: None,
            redraw: true,
            asks: Vec::new(),
            outcomes: Vec::new(),
            fresh_asks: false,
            fresh_outcomes: false,
            ime_area: None,
            marked: None,
            armed: None,
            clock: None,
            wake_task: Some(wake_task),
            cursor_mode,
        };
        view.pump(Vec::new());
        view
    }

    pub fn overlay(&self) -> &Overlay {
        &self.overlay
    }

    pub fn overlay_mut(&mut self) -> &mut Overlay {
        &mut self.overlay
    }

    /// The tiles the last frame was cut into, as painted.
    pub fn tiles(&self) -> &[PaddedTile] {
        self.tiles.tiles()
    }

    /// How many tiles the last present rebuilt.
    pub fn rebuilt(&self) -> usize {
        self.rebuilt
    }

    /// The editor is typing text, so the input handler is registered.
    pub fn typing(&self) -> bool {
        self.translator.typing
    }

    /// What the editor asked of its window since the host last took them, in order. Redraws,
    /// and the input method's asks, are the view's own and never appear here.
    pub fn take_asks(&mut self) -> Vec<HostAsk> {
        std::mem::take(&mut self.asks)
    }

    /// What the editor answered since the host last took them, in order.
    pub fn take_outcomes(&mut self) -> Vec<OverlayOutcome> {
        std::mem::take(&mut self.outcomes)
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus.focus(window, cx);
    }

    /// Sends the editor `event` as the window's input would, then draws.
    pub fn send(&mut self, event: EdEvent, cx: &mut Context<Self>) {
        self.run(vec![event]);
        self.flush(cx, true);
    }

    /// Gives the images back to the GPU and the cursor mode back to the app.
    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.set_cursor_hide_mode(self.cursor_mode);
        self.clock = None;
        self.armed = None;
        self.wake_task = None;
        self.stale
            .extend(self.tiles.tiles().iter().map(|tile| tile.image.clone()));
        self.tiles = TileSet::new();
        self.presented = 0;
        self.drop_stale(window, cx);
    }

    fn drop_stale(&mut self, window: &mut Window, cx: &mut App) {
        for image in self.stale.drain(..) {
            cx.drop_image(image, Some(window));
        }
    }

    /// `events` through the editor, then the editor's pass for what moves without events.
    fn run(&mut self, events: Vec<EdEvent>) {
        self.pump(events);
        self.overlay.tick();
        self.pump(Vec::new());
    }

    /// Runs `events` through the editor, and the events its own asks lead to, collecting
    /// what the host is to see.
    fn pump(&mut self, events: Vec<EdEvent>) {
        let mut queue: VecDeque<EdEvent> = events.into();
        loop {
            if let Some(event) = queue.pop_front() {
                let outcome = self.overlay.handle_event(event);
                if !matches!(outcome, OverlayOutcome::Continue) {
                    self.outcomes.push(outcome);
                    self.fresh_outcomes = true;
                }
            }
            for ask in self.overlay.take_asks() {
                match ask {
                    HostAsk::Redraw => self.redraw = true,
                    HostAsk::ImeAllowed(on) => {
                        if on != self.translator.typing {
                            queue.push_back(EdEvent::Ime(if on {
                                EdIme::Enabled
                            } else {
                                EdIme::Disabled
                            }));
                        }
                        self.translator.typing = on;
                        if !on {
                            self.translator.composing = false;
                            self.marked = None;
                        }
                    }
                    HostAsk::ImeArea(area) => self.ime_area = Some(area),
                    other => {
                        self.asks.push(other);
                        self.fresh_asks = true;
                    }
                }
            }
            if queue.is_empty() {
                break;
            }
        }
    }

    /// Tells the host what is new, asks for a frame if the editor wants one and re-arms the
    /// clock for the editor's next change.
    fn flush(&mut self, cx: &mut Context<Self>, notify: bool) {
        if std::mem::take(&mut self.fresh_asks) {
            cx.emit(OverlayEvent::Asked);
        }
        if std::mem::take(&mut self.fresh_outcomes) {
            cx.emit(OverlayEvent::Answered);
        }
        let drawn = self.overlay.frame().presented() != self.presented;
        if notify && (self.redraw || drawn) {
            cx.notify();
        }
        self.arm(cx);
    }

    fn input(&mut self, input: Input<'_>, cx: &mut Context<Self>) {
        let events = self.translator.translate(input);
        if events.is_empty() {
            return;
        }
        self.run(events);
        self.flush(cx, true);
    }

    fn woken(&mut self, cx: &mut Context<Self>) {
        self.waker.begin_drain();
        self.tick(cx);
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        self.armed = None;
        self.run(Vec::new());
        self.flush(cx, true);
    }

    /// One timer, for the instant the editor next changes by itself; none while it is at rest.
    fn arm(&mut self, cx: &mut Context<Self>) {
        let next = self.overlay.next_frame_change(Instant::now());
        if next == self.armed {
            return;
        }
        self.armed = next;
        self.clock = None;
        let Some(at) = next else {
            return;
        };
        let wait = at.saturating_duration_since(Instant::now());
        self.clock = Some(cx.spawn(async move |view, cx| {
            polled("the capture overlay's clock", async move {
                cx.background_executor().timer(wait).await;
                let _ = view.update(cx, |view, cx| view.tick(cx));
            })
            .await
        }));
    }

    /// The window as it is now, told to the editor, and the frame it draws handed to the
    /// tiles. Images the tiles replaced go back to the GPU.
    fn settle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let scale = window.scale_factor();
        let viewport = window.viewport_size();
        let size = (
            (f32::from(viewport.width) * scale).round() as u32,
            (f32::from(viewport.height) * scale).round() as u32,
        );
        let mut events = Vec::new();
        if self.scale != Some(scale) {
            self.scale = Some(scale);
            self.translator.scale = scale;
            events.push(EdEvent::ScaleChanged(f64::from(scale)));
        }
        if self.size != Some(size) {
            self.size = Some(size);
            events.push(EdEvent::Resized(size.0, size.1));
        }
        if !events.is_empty() {
            self.pump(events);
        }
        if std::mem::take(&mut self.redraw) {
            self.pump(vec![EdEvent::Redraw]);
        }
        let frame = self.overlay.frame();
        if frame.presented() != self.presented {
            self.presented = frame.presented();
            let (w, h) = frame.size();
            let before: Vec<Arc<RenderImage>> = self
                .tiles
                .tiles()
                .iter()
                .map(|tile| tile.image.clone())
                .collect();
            self.rebuilt = self.tiles.update(frame.pixels(), w, h);
            for image in before {
                if !self
                    .tiles
                    .tiles()
                    .iter()
                    .any(|tile| Arc::ptr_eq(&tile.image, &image))
                {
                    self.stale.push(image);
                }
            }
        }
        self.drop_stale(window, cx);
        self.flush(cx, false);
    }
}

impl Focusable for OverlayView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for OverlayView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        guard("capture overlay view render", || {
            self.settle(window, cx);
            let tiles = self.tiles.tiles().to_vec();
            let focus = self.focus.clone();
            let typing = self.translator.typing.then(|| cx.entity());
            let mut root = div()
                .id("capture-overlay-view")
                .relative()
                .size_full()
                .overflow_hidden()
                .track_focus(&self.focus)
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                    guard("a key down in the capture overlay", || {
                        this.input(
                            Input::Key {
                                keystroke: &event.keystroke,
                                pressed: true,
                            },
                            cx,
                        )
                    })
                }))
                .on_key_up(cx.listener(|this, event: &KeyUpEvent, _, cx| {
                    guard("a key up in the capture overlay", || {
                        this.input(
                            Input::Key {
                                keystroke: &event.keystroke,
                                pressed: false,
                            },
                            cx,
                        )
                    })
                }))
                .on_modifiers_changed(cx.listener(
                    |this, event: &ModifiersChangedEvent, _, cx| {
                        guard("a modifier in the capture overlay", || {
                            this.input(Input::Modifiers(event.modifiers), cx)
                        })
                    },
                ))
                .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                    guard("a pointer move in the capture overlay", || {
                        this.input(Input::Moved(event.position), cx)
                    })
                }))
                .on_mouse_exit(cx.listener(|this, _: &MouseExitEvent, _, cx| {
                    guard("the pointer leaving the capture overlay", || {
                        this.input(Input::Left, cx)
                    })
                }))
                .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                    guard("a wheel step in the capture overlay", || {
                        this.input(Input::Wheel(&event.delta, WheelSteps::now()), cx)
                    })
                }));
            for button in [MouseButton::Left, MouseButton::Right, MouseButton::Middle] {
                root = root
                    .on_mouse_down(
                        button,
                        cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                            guard("a press in the capture overlay", || {
                                this.input(
                                    Input::Button {
                                        button,
                                        pressed: true,
                                        at: event.position,
                                    },
                                    cx,
                                )
                            })
                        }),
                    )
                    .on_mouse_up(
                        button,
                        cx.listener(move |this, event: &MouseUpEvent, _, cx| {
                            guard("a release in the capture overlay", || {
                                this.input(
                                    Input::Button {
                                        button,
                                        pressed: false,
                                        at: event.position,
                                    },
                                    cx,
                                )
                            })
                        }),
                    );
            }
            root.child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        for tile in &tiles {
                            let _ = paint_base_tile(window, tile, (0, 0));
                        }
                        if let Some(view) = typing {
                            window.handle_input(&focus, ElementInputHandler::new(bounds, view), cx);
                        }
                    },
                )
                .absolute()
                .size_full(),
            )
        })
    }
}

impl EntityInputHandler for OverlayView {
    fn text_for_range(
        &mut self,
        _range: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        *adjusted_range = Some(0..0);
        Some(String::new())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: 0..0,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked.clone()
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.marked.take().is_some() {
            self.translator.composing = false;
            self.send(EdEvent::Ime(EdIme::Preedit(String::new())), cx);
        }
    }

    fn replace_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let kept: String = text.chars().filter(|c| !c.is_control()).collect();
        if kept.is_empty() && !text.is_empty() {
            return;
        }
        self.marked = None;
        self.translator.composing = false;
        let event = if kept.is_empty() {
            EdIme::Preedit(String::new())
        } else {
            EdIme::Commit(kept)
        };
        self.send(EdEvent::Ime(event), cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        new_text: &str,
        _new_selected_range: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked = (!new_text.is_empty()).then(|| 0..new_text.encode_utf16().count());
        self.translator.composing = self.marked.is_some();
        self.send(EdEvent::Ime(EdIme::Preedit(new_text.to_owned())), cx);
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let (x, y, w, h) = self.ime_area?;
        let scale = self.translator.scale.max(f32::EPSILON);
        Some(Bounds {
            origin: element_bounds.origin + point(px(x as f32 / scale), px(y as f32 / scale)),
            size: size(px(w as f32 / scale), px(h as f32 / scale)),
        })
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn held(shift: bool, control: bool, alt: bool, platform: bool) -> Modifiers {
        Modifiers {
            shift,
            control,
            alt,
            platform,
            function: false,
        }
    }

    fn stroke(modifiers: Modifiers, key: &str, key_char: Option<&str>) -> Keystroke {
        Keystroke {
            modifiers,
            key: key.to_owned(),
            key_char: key_char.map(str::to_owned),
        }
    }

    fn bare(key: NamedKey, pressed: bool) -> EdEvent {
        EdEvent::Key {
            key: EdKey::Named(key),
            text: None,
            pressed,
        }
    }

    #[test]
    fn a_bare_modifier_is_the_held_set_then_one_key_per_modifier_that_moved() {
        let mut translator = Translator::new(1.0);
        let all = held(true, true, true, true);
        assert_eq!(
            translator.translate(Input::Modifiers(all)),
            [
                EdEvent::ModifiersChanged(Mods {
                    shift: true,
                    control: false,
                    alt: true,
                }),
                bare(NamedKey::Shift, true),
                bare(NamedKey::Control, true),
                bare(NamedKey::Alt, true),
                bare(NamedKey::Super, true),
            ]
        );
        assert_eq!(
            translator.translate(Input::Modifiers(held(true, false, true, true))),
            [
                EdEvent::ModifiersChanged(Mods {
                    shift: true,
                    control: false,
                    alt: true,
                }),
                bare(NamedKey::Control, false),
            ]
        );
        assert_eq!(
            translator.translate(Input::Modifiers(Modifiers::default())),
            [
                EdEvent::ModifiersChanged(Mods::default()),
                bare(NamedKey::Shift, false),
                bare(NamedKey::Alt, false),
                bare(NamedKey::Super, false),
            ]
        );
        assert!(translator
            .translate(Input::Modifiers(Modifiers::default()))
            .is_empty());
    }

    #[test]
    fn control_with_alt_is_altgr_and_types_its_text() {
        let mut translator = Translator::new(1.0);
        let altgr = held(false, true, true, false);
        let events = translator.translate(Input::Modifiers(altgr));
        assert_eq!(
            events[0],
            EdEvent::ModifiersChanged(Mods {
                shift: false,
                control: false,
                alt: true,
            })
        );
        let q = stroke(altgr, "q", Some("@"));
        assert_eq!(
            translator.translate(Input::Key {
                keystroke: &q,
                pressed: true
            }),
            [EdEvent::Key {
                key: EdKey::Character("@".into()),
                text: Some("@".into()),
                pressed: true,
            }]
        );
    }

    #[test]
    fn while_typing_a_printable_key_sends_no_text_and_no_key() {
        let mut translator = Translator::new(1.0);
        translator.typing = true;
        let none = Modifiers::default();
        let a = stroke(none, "a", Some("a"));
        assert!(translator
            .translate(Input::Key {
                keystroke: &a,
                pressed: true
            })
            .is_empty());
        let space = stroke(none, "space", Some(" "));
        assert!(translator
            .translate(Input::Key {
                keystroke: &space,
                pressed: true
            })
            .is_empty());
        let enter = stroke(none, "enter", Some("\n"));
        assert_eq!(
            translator.translate(Input::Key {
                keystroke: &enter,
                pressed: true
            }),
            [bare(NamedKey::Enter, true)]
        );
        let undo = stroke(held(false, true, false, false), "z", None);
        assert_eq!(
            translator.translate(Input::Key {
                keystroke: &undo,
                pressed: true
            }),
            [EdEvent::Key {
                key: EdKey::Character("z".into()),
                text: None,
                pressed: true,
            }]
        );
        translator.typing = false;
        assert_eq!(
            translator.translate(Input::Key {
                keystroke: &a,
                pressed: true
            }),
            [EdEvent::Key {
                key: EdKey::Character("a".into()),
                text: Some("a".into()),
                pressed: true,
            }]
        );
    }

    #[test]
    fn a_composition_holds_the_keyboard_until_it_commits() {
        let mut translator = Translator::new(1.0);
        translator.typing = true;
        translator.composing = true;
        let enter = stroke(Modifiers::default(), "enter", None);
        assert!(translator
            .translate(Input::Key {
                keystroke: &enter,
                pressed: true
            })
            .is_empty());
        assert_eq!(
            translator.translate(Input::Key {
                keystroke: &enter,
                pressed: false
            }),
            [bare(NamedKey::Enter, false)]
        );
        translator.composing = false;
        assert_eq!(
            translator.translate(Input::Key {
                keystroke: &enter,
                pressed: true
            }),
            [bare(NamedKey::Enter, true)]
        );
    }

    #[test]
    fn positions_are_device_pixels_and_a_press_carries_its_own() {
        let mut translator = Translator::new(1.25);
        assert_eq!(
            translator.translate(Input::Moved(point(px(100.0), px(50.0)))),
            [EdEvent::CursorMoved(125, 63)]
        );
        assert_eq!(
            translator.translate(Input::Button {
                button: MouseButton::Left,
                pressed: true,
                at: point(px(100.0), px(50.0)),
            }),
            [EdEvent::Mouse {
                button: EdButton::Left,
                pressed: true
            }]
        );
        assert_eq!(
            translator.translate(Input::Button {
                button: MouseButton::Left,
                pressed: false,
                at: point(px(33.3), px(8.0)),
            }),
            [
                EdEvent::CursorMoved(42, 10),
                EdEvent::Mouse {
                    button: EdButton::Left,
                    pressed: false
                }
            ]
        );
        assert!(translator
            .translate(Input::Button {
                button: MouseButton::Navigate(gpui_kit::NavigationDirection::Back),
                pressed: true,
                at: point(px(0.0), px(0.0)),
            })
            .is_empty());
        assert_eq!(translator.translate(Input::Left), [EdEvent::CursorLeft]);
    }

    #[test]
    fn the_wheel_counts_notches_and_pixels_in_device_pixels() {
        let mut translator = Translator::new(2.0);
        let steps = WheelSteps::DEFAULT;
        assert_eq!(
            translator.translate(Input::Wheel(&ScrollDelta::Lines(point(0.0, 3.0)), steps)),
            [EdEvent::Wheel(EdDelta::Lines(1.0))]
        );
        assert_eq!(
            translator.translate(Input::Wheel(
                &ScrollDelta::Pixels(point(px(0.0), px(10.0))),
                steps
            )),
            [EdEvent::Wheel(EdDelta::Pixels(20.0))]
        );
        assert!(translator
            .translate(Input::Wheel(&ScrollDelta::Lines(point(3.0, 0.0)), steps))
            .is_empty());
    }

    #[test]
    fn a_notch_is_one_notch_whatever_the_lines_per_notch_setting() {
        let mut translator = Translator::new(1.0);
        for lines in [1.0, 3.0, 5.0, 12.0] {
            let steps = WheelSteps { lines, chars: 3.0 };
            assert_eq!(
                translator.translate(Input::Wheel(
                    &ScrollDelta::Lines(point(0.0, -lines)),
                    steps
                )),
                [EdEvent::Wheel(EdDelta::Lines(-1.0))],
                "{lines} lines per notch"
            );
        }
        let off = WheelSteps {
            lines: 0.0,
            chars: 0.0,
        };
        assert!(translator
            .translate(Input::Wheel(&ScrollDelta::Lines(point(0.0, 0.0)), off))
            .is_empty());
    }

    #[test]
    fn a_notch_with_shift_held_still_scrolls_the_page_as_winit_reports_it() {
        let mut translator = Translator::new(1.0);
        translator.translate(Input::Modifiers(Modifiers {
            shift: true,
            ..Modifiers::default()
        }));
        let steps = WheelSteps {
            lines: 3.0,
            chars: 4.0,
        };
        assert_eq!(
            translator.translate(Input::Wheel(&ScrollDelta::Lines(point(8.0, 0.0)), steps)),
            [EdEvent::Wheel(EdDelta::Lines(2.0))]
        );
    }
}
