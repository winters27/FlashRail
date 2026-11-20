//! A popover's scale as it appears and goes, through the vendored GPUI's
//! `Window::with_paint_scale`: what is painted inside is drawn smaller about one of its
//! corners. Its layout and hitboxes are its own size; only the paint is scaled.

use gpui_kit::{
    Anchor, AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId,
    IntoElement, LayoutId, Pixels, Window,
};

/// `child` painted at `scale` about its `corner`.
pub struct Scaled {
    child: AnyElement,
    corner: Anchor,
    scale: f32,
}

impl Scaled {
    pub fn new(child: impl IntoElement, corner: Anchor, scale: f32) -> Scaled {
        Scaled {
            child: child.into_any_element(),
            corner,
            scale,
        }
    }
}

impl IntoElement for Scaled {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Scaled {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let child = &mut self.child;
        window.with_paint_scale(bounds.corner(self.corner), self.scale, |window| {
            child.prepaint(window, cx);
        });
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let child = &mut self.child;
        window.with_paint_scale(bounds.corner(self.corner), self.scale, |window| {
            child.paint(window, cx)
        });
    }
}

/// One popover's transition: what was drawn last, what is going, and since when.
#[derive(Debug)]
pub struct Pop<T> {
    drawn: Option<T>,
    leaving: Option<T>,
    since: Option<std::time::Instant>,
}

impl<T> Default for Pop<T> {
    fn default() -> Self {
        Pop {
            drawn: None,
            leaving: None,
            since: None,
        }
    }
}

/// A popover to draw: its state, how far shown it is, and whether it is still moving.
pub struct Drawn<T> {
    pub state: T,
    pub shown: f32,
    pub moving: bool,
}

impl<T: Clone> Pop<T> {
    /// What to draw at `now` for a popover that is `open`, or that has closed and is still
    /// going: an opening starts the appearance, a closing keeps the last state drawn going.
    pub fn step(
        &mut self,
        open: Option<&T>,
        now: std::time::Instant,
        reduced: bool,
    ) -> Option<Drawn<T>> {
        use sill_core::launcher::motion;
        let into = |since: Option<std::time::Instant>| {
            since.map_or(f32::MAX, |since| {
                now.saturating_duration_since(since).as_secs_f32() * 1000.0
            })
        };
        // A reversal part way starts the other direction from where the popover was drawn.
        let from = |shown: f32, entering: bool| {
            let ms = motion::elapsed_at(shown, entering);
            now.checked_sub(std::time::Duration::from_secs_f32(ms / 1000.0))
                .unwrap_or(now)
        };
        match (self.drawn.is_some(), open.is_some()) {
            (false, true) => {
                let going = self
                    .leaving
                    .is_some()
                    .then(|| motion::shown(into(self.since), false, reduced));
                self.since = Some(going.map_or(now, |shown| from(shown, true)));
                self.leaving = None;
            }
            (true, false) => {
                let coming = motion::shown(into(self.since), true, reduced);
                self.since = Some(from(coming, false));
                self.leaving = self.drawn.take();
            }
            _ => {}
        }
        self.drawn = open.cloned();
        let elapsed = self.since.map_or(f32::MAX, |since| {
            now.saturating_duration_since(since).as_secs_f32() * 1000.0
        });
        let entering = open.is_some();
        let state = match open {
            Some(open) => open.clone(),
            None => self.leaving.clone()?,
        };
        let shown = motion::shown(elapsed, entering, reduced);
        let moving = motion::moving(elapsed, entering, reduced);
        if !entering && !moving {
            self.leaving = None;
            return None;
        }
        Some(Drawn {
            state,
            shown,
            moving,
        })
    }
}
