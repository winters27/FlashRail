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

/// One popover's transition: what was drawn last, what is going, and the run it is on since
/// when.
#[derive(Debug)]
pub struct Pop<T> {
    drawn: Option<T>,
    leaving: Option<T>,
    run: Option<(flashrail_core::launcher::motion::Run, std::time::Instant)>,
}

impl<T> Default for Pop<T> {
    fn default() -> Self {
        Pop {
            drawn: None,
            leaving: None,
            run: None,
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
        use flashrail_core::launcher::motion::Run;
        let into =
            |since: std::time::Instant| now.saturating_duration_since(since).as_secs_f32() * 1000.0;
        // Where the popover is drawn now: on its run, or at rest (shown while drawn, else gone).
        let drawn_at = |pop: &Pop<T>| match pop.run {
            Some((run, since)) => run.at(into(since)),
            None if pop.drawn.is_some() => 1.0,
            None => 0.0,
        };
        // A change of direction starts a new run from where the popover was drawn, so nothing
        // jumps (v0.4.8's `in:` and `out:` pair restarted from the far end).
        match (self.drawn.is_some(), open.is_some()) {
            (false, true) => {
                let from = if self.leaving.is_some() {
                    drawn_at(self)
                } else {
                    0.0
                };
                self.run = Some((Run::start(from, true, reduced), now));
                self.leaving = None;
            }
            (true, false) => {
                let from = drawn_at(self);
                self.run = Some((Run::start(from, false, reduced), now));
                self.leaving = self.drawn.take();
            }
            _ => {}
        }
        self.drawn = open.cloned();
        let entering = open.is_some();
        let state = match open {
            Some(open) => open.clone(),
            None => self.leaving.clone()?,
        };
        let (shown, moving) = match self.run {
            Some((run, since)) => (run.at(into(since)), run.moving(into(since))),
            None => (if entering { 1.0 } else { 0.0 }, false),
        };
        if !entering && !moving {
            self.leaving = None;
            self.run = None;
            return None;
        }
        Some(Drawn {
            state,
            shown,
            moving,
        })
    }
}

/// One value moving to where its state puts it.
#[derive(Clone, Copy, Debug)]
struct Tween {
    from: [f32; 4],
    to: [f32; 4],
    since: std::time::Instant,
    /// Straight in time rather than on `--ease`: the update bar's fill.
    linear: bool,
}

/// The 120 ms state changes, keyed by what moves (a row by its id, a switch, a control): each
/// value eases to its new target from wherever it was drawn, on `--ease`, which passes the end a
/// little before it settles. A key seen for the first time is drawn at its target at once, and a
/// key not asked for in a frame is forgotten, so a row that leaves takes its fade with it.
#[derive(Default)]
pub struct Tweens {
    held: std::collections::HashMap<String, Tween>,
    asked: std::collections::HashSet<String>,
    /// Whether a value asked for in the frame being drawn is still moving.
    pub moving: bool,
}

impl Tweens {
    /// A frame begins: nothing asked for yet, nothing moving.
    pub fn begin(&mut self) {
        self.asked.clear();
        self.moving = false;
    }

    /// The frame is drawn: what it did not ask for is let go.
    pub fn end(&mut self) {
        let asked = &self.asked;
        self.held.retain(|key, _| asked.contains(key));
    }

    /// Lets go of everything: nothing moves while the window is away.
    pub fn clear(&mut self) {
        self.held.clear();
        self.asked.clear();
        self.moving = false;
    }

    /// `key`'s four channels now, moving to `target` (`ease` when it changes, at once with
    /// `reduced`), at `now`.
    pub fn value(
        &mut self,
        key: &str,
        target: [f32; 4],
        now: std::time::Instant,
        reduced: bool,
    ) -> [f32; 4] {
        self.moved(key, target, now, reduced, false)
    }

    /// `key`'s one number now, moving to `target` straight in time over the same 120 ms.
    pub fn linear(
        &mut self,
        key: &str,
        target: f32,
        now: std::time::Instant,
        reduced: bool,
    ) -> f32 {
        self.moved(key, [target, 0.0, 0.0, 0.0], now, reduced, true)[0]
    }

    fn moved(
        &mut self,
        key: &str,
        target: [f32; 4],
        now: std::time::Instant,
        reduced: bool,
        linear: bool,
    ) -> [f32; 4] {
        self.asked.insert(key.to_string());
        let held = self.held.entry(key.to_string()).or_insert(Tween {
            from: target,
            to: target,
            since: now,
            linear,
        });
        let at = |tween: &Tween| {
            let elapsed = now.saturating_duration_since(tween.since).as_secs_f32() * 1000.0;
            let t = if tween.linear && !reduced {
                (elapsed / flashrail_core::launcher::motion::STATE_MS).clamp(0.0, 1.0)
            } else {
                flashrail_core::launcher::motion::state(elapsed, reduced)
            };
            let mut out = [0.0; 4];
            for (c, slot) in out.iter_mut().enumerate() {
                *slot = tween.from[c] + (tween.to[c] - tween.from[c]) * t;
            }
            (
                out,
                // A value at rest (first drawn, or settled) has nowhere to move.
                !reduced
                    && tween.from != tween.to
                    && elapsed < flashrail_core::launcher::motion::STATE_MS,
            )
        };
        if held.to != target {
            let (drawn, _) = at(held);
            *held = Tween {
                from: drawn,
                to: target,
                since: now,
                linear,
            };
        }
        let (value, moving) = at(held);
        self.moving |= moving;
        if moving {
            value
        } else {
            target
        }
    }

    /// `key`'s colour now, moving to `target`; channels kept inside what a colour can be.
    pub fn colour(
        &mut self,
        key: &str,
        target: gpui_kit::Hsla,
        now: std::time::Instant,
        reduced: bool,
    ) -> gpui_kit::Hsla {
        let rgb = target.to_rgb();
        // Premultiplied, so a fade from nothing does not pass through black.
        let [r, g, b, a] = self.value(
            key,
            [rgb.r * rgb.a, rgb.g * rgb.a, rgb.b * rgb.a, rgb.a],
            now,
            reduced,
        );
        let a = a.clamp(0.0, 1.0);
        let channel = |c: f32| {
            if a > 0.0 {
                (c / a).clamp(0.0, 1.0)
            } else {
                0.0
            }
        };
        gpui_kit::Rgba {
            r: channel(r),
            g: channel(g),
            b: channel(b),
            a,
        }
        .into()
    }

    /// `key`'s one number now, moving to `target`; it may pass the target on the way.
    pub fn number(
        &mut self,
        key: &str,
        target: f32,
        now: std::time::Instant,
        reduced: bool,
    ) -> f32 {
        self.value(key, [target, 0.0, 0.0, 0.0], now, reduced)[0]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// A popover closed while it is still coming goes from where it was drawn in the going's
    /// 100 ms times the distance, and one reopened while going comes back in 150 ms times the
    /// distance, with no jump at either turn.
    #[test]
    fn a_popover_turned_part_way_runs_from_where_it_was_drawn() {
        let start = Instant::now();
        let at = |us: u64| start + Duration::from_micros(us);
        let mut pop: Pop<u8> = Pop::default();
        assert!(pop
            .step(Some(&1), at(0), false)
            .is_some_and(|d| d.shown == 0.0));
        // cubicOut is half way at 1 - cbrt(0.5) of its 150 ms: 30.94 ms.
        let half = pop.step(Some(&1), at(30_942), false).expect("coming").shown;
        assert!((half - 0.5).abs() < 1e-3, "half shown: {half}");
        let turned = pop.step(None, at(30_942), false).expect("going").shown;
        assert!(
            (turned - half).abs() < 1e-6,
            "jumped from {half} to {turned}"
        );
        // From 0.5, going takes 50 ms.
        assert!(pop.step(None, at(30_942 + 49_000), false).is_some());
        assert!(pop.step(None, at(30_942 + 50_000), false).is_none());
        // Reopened a quarter of the way into going, it comes back from where it was.
        let mut pop: Pop<u8> = Pop::default();
        pop.step(Some(&1), at(0), false);
        pop.step(Some(&1), at(200_000), false);
        pop.step(None, at(200_000), false);
        let going = pop.step(None, at(206_000), false).expect("going").shown;
        let back = pop
            .step(Some(&1), at(206_000), false)
            .expect("coming")
            .shown;
        assert!((back - going).abs() < 1e-6, "jumped from {going} to {back}");
        let whole = 206_000 + (150_000.0 * (1.0 - going)) as u64 + 1;
        let drawn = pop.step(Some(&1), at(whole), false).expect("shown");
        assert!(drawn.shown == 1.0 && !drawn.moving);
        let before = pop.step(Some(&1), at(whole - 2_000), false).expect("shown");
        assert!(before.shown < 1.0, "whole before its run ended");
    }

    /// A value first drawn sits at its target; a change eases there over 120 ms from where it
    /// was drawn, passing the end a little; with less motion it is there at once; a key not
    /// asked for in a frame is let go.
    #[test]
    fn a_state_change_eases_to_its_target_from_where_it_was() {
        let mut tweens = Tweens::default();
        let start = Instant::now();
        let ms = |n: u64| start + Duration::from_millis(n);
        tweens.begin();
        assert_eq!(tweens.number("knob", 0.0, ms(0), false), 0.0);
        assert!(!tweens.moving);
        tweens.begin();
        let early = tweens.number("knob", 10.0, ms(0), false);
        assert!(early.abs() < 1e-3 && tweens.moving);
        let past = (1..12)
            .map(|at| tweens.number("knob", 10.0, ms(at * 10), false))
            .fold(0.0, f32::max);
        assert!(past > 10.0, "never passed the end: {past}");
        assert_eq!(tweens.number("knob", 10.0, ms(130), false), 10.0);
        // Turned back part way, it starts from where it was drawn.
        tweens.number("knob", 0.0, ms(200), false);
        let half = tweens.number("knob", 0.0, ms(230), false);
        let back = tweens.number("knob", 10.0, ms(230), false);
        assert!((back - half).abs() < 1e-3, "jumped from {half} to {back}");
        assert_eq!(tweens.number("other", 5.0, ms(230), true), 5.0);
        assert_eq!(
            tweens.number("knob", 0.0, ms(231), true),
            0.0,
            "less motion waits"
        );
        tweens.end();
        tweens.begin();
        tweens.end();
        assert!(tweens.held.is_empty(), "keys not asked for stay");
    }
}
