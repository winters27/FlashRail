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
