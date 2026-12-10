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

/// Which countdown runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CountdownKind {
    /// A delayed capture.
    Capture,
    /// A recording's count to its go.
    Recording,
}

/// The one countdown that may run: its kind, the whole seconds still to
/// count and when the next of them ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Countdown {
    pub kind: CountdownKind,
    pub steps: u32,
    pub next: Instant,
}

impl Countdown {
    /// A countdown of `length` (whole seconds, at least one) from `now`.
    pub fn start(kind: CountdownKind, length: Duration, now: Instant) -> Countdown {
        let steps = length.as_secs().clamp(1, u64::from(u32::MAX)) as u32;
        Countdown {
            kind,
            steps,
            next: now + Duration::from_secs(1),
        }
    }

    /// Counts the seconds that ended by `now`. True once the last has.
    pub fn step(&mut self, now: Instant) -> bool {
        while self.steps > 0 && self.next <= now {
            self.steps -= 1;
            if self.steps > 0 {
                self.next += Duration::from_secs(1);
            }
        }
        self.steps == 0
    }

    /// Moves the count to end `go` after `now` without ever counting back up.
    pub fn rearm(&mut self, go: Duration, now: Instant) {
        let end = now + go;
        let left = u32::try_from(go.as_nanos().div_ceil(1_000_000_000))
            .unwrap_or(u32::MAX)
            .max(1);
        self.steps = if self.steps == 0 {
            1
        } else {
            self.steps.min(left)
        };
        self.next = end
            .checked_sub(Duration::from_secs(u64::from(self.steps - 1)))
            .unwrap_or(end);
    }

    /// The number shown: seconds left, held at 1 once finished while waiting.
    pub fn shown(&self) -> u32 {
        self.steps.max(1)
    }

    /// When the count next steps, while it still counts.
    pub fn due(&self) -> Option<Instant> {
        (self.steps > 0).then_some(self.next)
    }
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

    #[test]
    fn a_countdown_steps_once_a_second_and_goes_at_its_end() {
        let t0 = Instant::now();
        let mut c = Countdown::start(CountdownKind::Capture, Duration::from_secs(3), t0);
        assert_eq!((c.steps, c.next), (3, t0 + ms(1000)));
        assert!(!c.step(t0 + ms(999)));
        assert!(!c.step(t0 + ms(1000)));
        assert_eq!((c.steps, c.next), (2, t0 + ms(2000)));
        assert!(!c.step(t0 + ms(2000)));
        assert!(c.step(t0 + ms(3000)));
        let mut late = Countdown::start(CountdownKind::Capture, Duration::from_secs(5), t0);
        assert!(!late.step(t0 + ms(3500)));
        assert_eq!((late.steps, late.next), (2, t0 + ms(4000)));
    }

    #[test]
    fn a_recording_count_holds_on_one_and_a_moved_go_never_counts_back_up() {
        let t0 = Instant::now();
        let mut c = Countdown::start(CountdownKind::Recording, Duration::from_secs(3), t0);
        assert_eq!((c.shown(), c.due()), (3, Some(t0 + ms(1000))));
        assert!(c.step(t0 + ms(3000)));
        assert_eq!((c.shown(), c.due()), (1, None), "held on 1, no more wakes");
        let mut c = Countdown::start(CountdownKind::Recording, Duration::from_secs(3), t0);
        c.step(t0 + ms(1000));
        c.rearm(ms(1500), t0 + ms(1000));
        assert_eq!((c.shown(), c.next), (2, t0 + ms(1500)));
        assert!(!c.step(t0 + ms(1500)));
        assert_eq!((c.shown(), c.next), (1, t0 + ms(2500)));
        assert!(c.step(t0 + ms(2500)));
        let mut c = Countdown::start(CountdownKind::Recording, Duration::from_secs(3), t0);
        c.step(t0 + ms(2000));
        c.rearm(ms(1500), t0 + ms(2000));
        assert_eq!((c.shown(), c.next), (1, t0 + ms(3500)));
        let mut c = Countdown::start(CountdownKind::Recording, Duration::from_secs(3), t0);
        c.step(t0 + ms(3000));
        c.rearm(ms(1500), t0 + ms(3000));
        assert_eq!((c.shown(), c.due()), (1, Some(t0 + ms(4500))));
    }
}
