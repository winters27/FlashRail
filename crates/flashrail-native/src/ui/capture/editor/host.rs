//! What the editor asks of its window, and what it reads of it.
//!
//! The editor never calls a window itself. Everything it wants done to the
//! window it pushes as a `HostAsk`; the host takes them after each call into
//! the editor (`Overlay::take_asks`) and carries them out. Everything it
//! wants to know of the window it reads from `HostFacts`, which the host
//! hands over at open and `Overlay::handle_event` keeps current from the
//! `Resized`, `Moved` and `ScaleChanged` events.

use std::cell::RefCell;

use super::cursor::EdCursor;
use crate::ui::capture::pixels::Rect;

/// One thing the editor wants done to its window.
#[derive(Debug, Clone, PartialEq)]
pub enum HostAsk {
    /// The first frame is drawn: show the window (uncloak it), then focus it.
    FirstFrame,
    /// Cut the window to these rectangles. Only pushed when the cut changed.
    Region(Vec<Rect>),
    /// Take the title bar and border styles off the window.
    StripFrame,
    /// Take the keyboard.
    ClaimFocus,
    /// Ask for this size again: a window moved to a screen of another scale
    /// keeps its pixel size.
    KeepSize(u32, u32),
    SkipTaskbar(bool),
    /// Put the window's top left here, virtual-screen pixels.
    MoveTo(i32, i32),
    /// The press that is down moves the window.
    DragWindow,
    Hide(bool),
    Cursor(EdCursor),
    /// Where an input method's candidate window goes (window pixels).
    ImeArea(Rect),
    ImeAllowed(bool),
    /// Draw the next frame.
    Redraw,
}

/// What the editor reads of its window.
#[derive(Debug, Clone, PartialEq)]
pub struct HostFacts {
    /// The window's handle, 0 where there is none (a headless run).
    pub hwnd: isize,
    /// The window's client top left, virtual-screen pixels.
    pub origin: (i32, i32),
    /// The window's client size, device pixels.
    pub size: (u32, u32),
    /// The monitor the window is on, and its work area (virtual-screen
    /// pixels, as `(x, y, w, h)`).
    pub monitor_rect: (i32, i32, i32, i32),
    pub work_rect: (i32, i32, i32, i32),
    /// That monitor's refresh rate, millihertz; 0 where it is not known.
    pub refresh_mhz: u32,
    /// The window is on screen.
    pub visible: bool,
    /// The window's display scale.
    pub scale: f64,
    /// The pointer when the window opened, virtual-screen pixels.
    pub pointer: Option<(i32, i32)>,
    /// Each monitor of the frozen desktop (virtual-screen pixels, as
    /// `(x, y, w, h)`) with its display scale from the system.
    pub screen_scales: Vec<((i32, i32, i32, i32), f32)>,
}

impl HostFacts {
    /// A window at `origin` of this `size`, on one monitor exactly its size,
    /// at 100 %, on screen: what a headless run stands in for a window with.
    pub fn headless(origin: (i32, i32), size: (u32, u32)) -> HostFacts {
        let rect = (origin.0, origin.1, size.0 as i32, size.1 as i32);
        HostFacts {
            hwnd: 0,
            origin,
            size,
            monitor_rect: rect,
            work_rect: rect,
            refresh_mhz: 0,
            visible: true,
            scale: 1.0,
            pointer: None,
            screen_scales: vec![(rect, 1.0)],
        }
    }
}

/// The asks pushed since the host last took them. Shared-borrow pushing, so
/// a method that only reads the editor can still ask for a cursor.
#[derive(Debug, Default)]
pub(super) struct Asks(RefCell<Vec<HostAsk>>);

impl Asks {
    /// Push `ask`; a redraw asked while one is already waiting is one.
    pub(super) fn push(&self, ask: HostAsk) {
        let mut asks = self.0.borrow_mut();
        if ask == HostAsk::Redraw && asks.contains(&HostAsk::Redraw) {
            return;
        }
        asks.push(ask);
    }

    pub(super) fn take(&self) -> Vec<HostAsk> {
        std::mem::take(&mut *self.0.borrow_mut())
    }

    #[cfg(test)]
    pub(super) fn peek(&self) -> Vec<HostAsk> {
        self.0.borrow().clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_come_out_in_order_and_a_redraw_asked_twice_is_one() {
        let asks = Asks::default();
        asks.push(HostAsk::Redraw);
        asks.push(HostAsk::ClaimFocus);
        asks.push(HostAsk::Redraw);
        assert_eq!(asks.peek(), [HostAsk::Redraw, HostAsk::ClaimFocus]);
        assert_eq!(asks.take(), [HostAsk::Redraw, HostAsk::ClaimFocus]);
        assert!(asks.take().is_empty());
        asks.push(HostAsk::Redraw);
        assert_eq!(asks.take(), [HostAsk::Redraw], "asked again once taken");
    }

    #[test]
    fn a_headless_window_is_its_own_monitor_at_full_scale() {
        let f = HostFacts::headless((-100, 20), (640, 480));
        assert_eq!(f.monitor_rect, (-100, 20, 640, 480));
        assert_eq!(f.screen_scales, [((-100, 20, 640, 480), 1.0)]);
        assert!(f.visible && f.scale == 1.0 && f.hwnd == 0);
    }
}
