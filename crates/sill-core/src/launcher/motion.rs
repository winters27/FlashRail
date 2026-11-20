//! How a popover appears and goes (the action panel, the Sill menu), as v0.4.8's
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

/// How far into its appearance (`entering`) or its going a popover is when it is `shown` that
/// far, in milliseconds: [`shown`] the other way round. A transition reversed part way starts
/// from here, so the popover carries on from where it was drawn along the other direction's
/// curve, with no jump. That is not Svelte's reversal, which starts a new eased run from the
/// drawn point lasting the direction's duration times the distance left: reopened at half
/// shown this takes 119 ms where v0.4.8 took 75, and closed at 0.875 shown 96 ms where it took
/// 87.5, a difference inside the 150 ms a popover moves for.
pub fn elapsed_at(shown: f32, entering: bool) -> f32 {
    // cubicOut's inverse: t = 1 + cbrt(y - 1).
    let undo = |y: f32| 1.0 + (y.clamp(0.0, 1.0) - 1.0).cbrt();
    if entering {
        undo(shown) * ENTER_MS
    } else {
        undo(1.0 - shown) * EXIT_MS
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

    /// A transition reversed part way carries on from where it was drawn: the time into the
    /// other direction answers the same shown.
    #[test]
    fn a_reversal_starts_where_the_popover_was_drawn() {
        for (entering, ms) in [
            (true, 0.0),
            (true, 40.0),
            (true, 75.0),
            (true, 150.0),
            (false, 0.0),
            (false, 30.0),
            (false, 100.0),
        ] {
            let at = shown(ms, entering, false);
            let back = elapsed_at(at, entering);
            assert!(
                (back - ms).abs() < 0.01,
                "{entering} {ms} ms: shown {at}, back at {back} ms"
            );
        }
        // Half shown is 20.6 ms into the 100 ms going: 1 - cubicOut(t) = 0.5 at t = 1 - cbrt(0.5).
        assert!((elapsed_at(0.5, false) - 20.63).abs() < 0.01);
        assert!((shown(elapsed_at(0.5, false), false, false) - 0.5).abs() < 0.001);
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
