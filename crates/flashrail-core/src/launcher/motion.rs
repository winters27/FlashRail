//! How a popover appears and goes (the action panel, the Flashrail menu), as v0.4.8's
//! `motion.ts` `popover` transition drew them.
//!
//! In 150 ms and out in 100 ms, eased by `cubicOut`. At progress `t` (0 hidden, 1 shown)
//! the popover is drawn at opacity `t`, lowered by `(1 - t) * 6` px and scaled by
//! `0.97 + 0.03 * t` about its origin. With less motion asked for both take no time: the
//! popover is there, or gone, at once. Only opacity and that transform move; the
//! launcher's own summon has none.

/// How long a popover takes to appear, in milliseconds.
pub const ENTER_MS: f32 = 150.0;
/// How long a popover takes to go, in milliseconds.
pub const EXIT_MS: f32 = 100.0;
/// How far below its place a popover starts, in pixels.
pub const LIFT: f32 = 6.0;

/// How a popover is drawn at one moment of its transition.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub opacity: f32,
    /// Pixels below its resting place.
    pub lowered: f32,
    /// About its origin.
    pub scale: f32,
}

/// How long a state change takes (`--motion-state`): a row's fill, a switch, a control lit
/// under the pointer.
pub const STATE_MS: f32 = 120.0;

/// `cubic-bezier(x1, y1, x2, y2)` at `t` from 0 to 1, as CSS times it: the curve's x solved for
/// `t` by Newton's method, falling back to halving, then its y. `y` may pass 1 on the way.
pub fn cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32, t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let along = |a: f32, b: f32, s: f32| {
        let u = 1.0 - s;
        3.0 * u * u * s * a + 3.0 * u * s * s * b + s * s * s
    };
    let slope = |a: f32, b: f32, s: f32| {
        let u = 1.0 - s;
        3.0 * u * u * a + 6.0 * u * s * (b - a) + 3.0 * s * s * (1.0 - b)
    };
    let mut s = t;
    for _ in 0..8 {
        let off = along(x1, x2, s) - t;
        let d = slope(x1, x2, s);
        if off.abs() < 1e-6 || d.abs() < 1e-6 {
            break;
        }
        s = (s - off / d).clamp(0.0, 1.0);
    }
    if (along(x1, x2, s) - t).abs() > 1e-4 {
        let (mut low, mut high) = (0.0f32, 1.0f32);
        for _ in 0..40 {
            s = (low + high) / 2.0;
            if along(x1, x2, s) < t {
                low = s;
            } else {
                high = s;
            }
        }
    }
    along(y1, y2, s)
}

/// `--ease`, `cubic-bezier(0.175, 0.885, 0.32, 1.25)`: quick off the mark and a touch past the
/// end before it settles.
pub fn ease(t: f32) -> f32 {
    cubic_bezier(0.175, 0.885, 0.32, 1.25, t)
}

/// How far a state change is, from 0 to 1 (passing 1 a little on the way), `elapsed_ms` after
/// it began; at once with less motion asked for.
pub fn state(elapsed_ms: f32, reduced: bool) -> f32 {
    if reduced {
        return 1.0;
    }
    ease(elapsed_ms / STATE_MS)
}

/// Svelte's `cubicOut`.
pub fn cubic_out(t: f32) -> f32 {
    let f = t - 1.0;
    f * f * f + 1.0
}

/// How far shown a popover is, from 0 to 1, `elapsed_ms` after it began to appear
/// (`entering`) or to go.
pub fn shown(elapsed_ms: f32, entering: bool, reduced: bool) -> f32 {
    if reduced {
        return if entering { 1.0 } else { 0.0 };
    }
    let duration = if entering { ENTER_MS } else { EXIT_MS };
    let eased = cubic_out((elapsed_ms / duration).clamp(0.0, 1.0));
    if entering {
        eased
    } else {
        1.0 - eased
    }
}

/// One run of a popover's transition, turned part way: from where the popover was drawn
/// (`from`) to its end (`to`, 1 shown or 0 gone), eased by `cubicOut`, lasting the direction's
/// own duration times the distance it covers. A popover reopened at half shown takes 75 ms to
/// be whole; one closed at 0.875 shown takes 87.5 ms to go. A departure from v0.4.8, whose
/// popovers had separate `in:` and `out:` transitions: a turn there restarted from the far end
/// and jumped. Nothing jumps here.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Run {
    pub from: f32,
    pub to: f32,
    pub duration_ms: f32,
}

impl Run {
    /// A run from `from` towards shown (`entering`) or gone; none of it with less motion.
    pub fn start(from: f32, entering: bool, reduced: bool) -> Run {
        let from = from.clamp(0.0, 1.0);
        let (to, full) = if entering {
            (1.0, ENTER_MS)
        } else {
            (0.0, EXIT_MS)
        };
        Run {
            from,
            to,
            duration_ms: if reduced {
                0.0
            } else {
                full * (to - from).abs()
            },
        }
    }

    /// How far shown the popover is `elapsed_ms` into the run.
    pub fn at(&self, elapsed_ms: f32) -> f32 {
        if self.duration_ms <= 0.0 {
            return self.to;
        }
        let eased = cubic_out((elapsed_ms / self.duration_ms).clamp(0.0, 1.0));
        self.from + (self.to - self.from) * eased
    }

    /// Whether the run still has frames to draw `elapsed_ms` in.
    pub fn moving(&self, elapsed_ms: f32) -> bool {
        elapsed_ms < self.duration_ms
    }
}

/// The popover drawn at progress `t`.
pub fn frame(t: f32) -> Frame {
    let t = t.clamp(0.0, 1.0);
    Frame {
        opacity: t,
        lowered: (1.0 - t) * LIFT,
        scale: 0.97 + 0.03 * t,
    }
}

/// Whether a transition `elapsed_ms` in still has frames to draw.
pub fn moving(elapsed_ms: f32, entering: bool, reduced: bool) -> bool {
    !reduced && elapsed_ms < if entering { ENTER_MS } else { EXIT_MS }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `--ease` starts at 0 and ends at 1, passes 1 on the way (its second control point is at
    /// 1.25), and is quick off the mark; a state change takes 120 ms, and none with less motion.
    #[test]
    fn a_state_change_eases_as_v048s_did() {
        assert!(ease(0.0).abs() < 1e-4);
        assert!((ease(1.0) - 1.0).abs() < 1e-4);
        let peak = (1..100)
            .map(|at| ease(at as f32 / 100.0))
            .fold(0.0, f32::max);
        assert!(peak > 1.0 && peak < 1.15, "the overshoot peaks at {peak}");
        assert!(ease(0.25) > 0.6, "slow off the mark: {}", ease(0.25));
        // A straight line is its own curve.
        assert!((cubic_bezier(0.0, 0.0, 1.0, 1.0, 0.3) - 0.3).abs() < 1e-3);
        assert!((state(60.0, false) - ease(0.5)).abs() < 1e-6);
        assert!((state(120.0, false) - 1.0).abs() < 1e-4);
        assert_eq!(state(0.0, true), 1.0);
    }

    /// A transition turned part way runs from where the popover was drawn, eased by cubicOut,
    /// for the direction's duration times the distance (v0.4.8 restarted from the far end).
    #[test]
    fn a_reversal_runs_from_where_the_popover_was_drawn() {
        // Reopened at half shown: whole at 75 ms, not before.
        let reopened = Run::start(0.5, true, false);
        assert_eq!(reopened.duration_ms, 75.0);
        assert_eq!(reopened.at(0.0), 0.5, "no jump where it turns");
        assert!(reopened.at(74.0) < 1.0 && reopened.moving(74.0));
        assert_eq!(reopened.at(75.0), 1.0);
        assert!(!reopened.moving(75.0));
        // Half the run in is seven eighths of the way from 0.5 to 1.
        assert!((reopened.at(37.5) - (0.5 + 0.5 * 0.875)).abs() < 1e-6);
        // Closed at 0.875 shown: gone at 87.5 ms.
        let closed = Run::start(0.875, false, false);
        assert_eq!(closed.duration_ms, 87.5);
        assert_eq!(closed.at(0.0), 0.875);
        assert!(closed.at(87.0) > 0.0 && closed.moving(87.0));
        assert_eq!(closed.at(87.5), 0.0);
        // A run from rest is the plain transition.
        let opened = Run::start(0.0, true, false);
        for ms in [0.0, 30.0, 75.0, 150.0] {
            assert!((opened.at(ms) - shown(ms, true, false)).abs() < 1e-6);
        }
        let gone = Run::start(1.0, false, false);
        for ms in [0.0, 30.0, 100.0] {
            assert!((gone.at(ms) - shown(ms, false, false)).abs() < 1e-6);
        }
        // Less motion: at the end at once.
        let reduced = Run::start(0.5, true, true);
        assert_eq!(reduced.at(0.0), 1.0);
        assert!(!reduced.moving(0.0));
    }

    /// v0.4.8's numbers: 150 ms in, 100 ms out, cubicOut, opacity t, 6 px of lift and 3 % of
    /// scale at the start; none of it with less motion.
    #[test]
    fn a_popover_moves_as_v048s_did() {
        assert_eq!(
            frame(0.0),
            Frame {
                opacity: 0.0,
                lowered: 6.0,
                scale: 0.97
            }
        );
        assert_eq!(
            frame(1.0),
            Frame {
                opacity: 1.0,
                lowered: 0.0,
                scale: 1.0
            }
        );
        assert_eq!(shown(0.0, true, false), 0.0);
        // Half the time in is seven eighths of the way: cubicOut(0.5) = 0.875.
        assert!((shown(75.0, true, false) - 0.875).abs() < 1e-6);
        assert_eq!(shown(150.0, true, false), 1.0);
        assert_eq!(shown(400.0, true, false), 1.0);
        assert!((shown(50.0, false, false) - 0.125).abs() < 1e-6);
        assert_eq!(shown(100.0, false, false), 0.0);
        assert!(moving(149.0, true, false) && !moving(150.0, true, false));
        assert!(moving(99.0, false, false) && !moving(100.0, false, false));
        assert_eq!(shown(0.0, true, true), 1.0, "less motion: there at once");
        assert_eq!(shown(0.0, false, true), 0.0, "less motion: gone at once");
        assert!(!moving(0.0, true, true));
    }
}
