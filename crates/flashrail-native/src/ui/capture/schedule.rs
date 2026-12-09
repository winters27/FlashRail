//! The editor's frame clock: the pace a small window steps an animation at, and the next tick on a
//! cadence. Nothing here arms a timer; the host asks for the next change and arms one wake for it,
//! so an editor with nothing animating never wakes by itself.

use std::time::{Duration, Instant};

/// How often a small window steps an animation while one runs, about 30
/// times a second, the pace the old timed poll gave them.
pub const FRAME_STEP: Duration = Duration::from_millis(33);

/// The first time after `now` that is a whole number of `step`s after
/// `origin`; `origin` itself while it is still ahead.
pub fn step_after(origin: Instant, step: Duration, now: Instant) -> Instant {
    let Some(gone) = now.checked_duration_since(origin) else {
        return origin;
    };
    let steps = gone.as_nanos() / step.as_nanos().max(1) + 1;
    origin + Duration::from_nanos((step.as_nanos() * steps).min(u128::from(u64::MAX)) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn a_step_after_now_lands_on_the_origins_grid() {
        let t0 = Instant::now();
        assert_eq!(step_after(t0, ms(500), t0), t0 + ms(500));
        assert_eq!(step_after(t0, ms(500), t0 + ms(499)), t0 + ms(500));
        assert_eq!(step_after(t0, ms(500), t0 + ms(500)), t0 + ms(1000));
        assert_eq!(
            step_after(t0 + ms(10), ms(500), t0),
            t0 + ms(10),
            "an origin still ahead"
        );
    }

    #[test]
    fn the_frame_step_is_about_thirty_a_second() {
        assert_eq!(FRAME_STEP, ms(33));
        let t0 = Instant::now();
        assert_eq!(step_after(t0, FRAME_STEP, t0 + ms(70)), t0 + ms(99));
    }
}
