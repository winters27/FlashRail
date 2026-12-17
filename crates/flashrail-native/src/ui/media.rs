//! What is playing, as the launcher and the Widgets page follow it: read once a second while a
//! Now Playing widget is drawn, and not at all otherwise.

use std::sync::Arc;
use std::time::{Duration, Instant};

use flashrail_core::media::{Press, Track};
use gpui_kit::{RenderImage, Task};

use crate::ui::cards::{cover_picture, Playing};

/// The time between two readings, and before another try at one that could not be taken.
const EVERY: Duration = Duration::from_secs(1);
const AGAIN: Duration = Duration::from_millis(250);
/// How long a press's answer stands against a player that still reports the state before it.
const PRESS_HOLDS: Duration = Duration::from_secs(2);

/// A reading of the player.
pub type Read = Result<Option<Track>, String>;

/// What is playing, and the readings that keep it current.
#[derive(Default)]
pub struct Media {
    pub playing: Playing,
    /// Whether it plays since the last press, and when that was.
    pressed: Option<(bool, Instant)>,
    /// How many presses there have been: a reading asked for before one says nothing after it.
    pub presses: u64,
    /// The readings, while something draws them.
    pub follow: Option<Task<()>>,
}

/// What a reading changed.
#[derive(Default)]
pub struct Taken {
    pub redraw: bool,
    /// The cover no longer drawn, for its texture to be let go.
    pub gone: Option<Arc<RenderImage>>,
    /// The app icon no longer drawn, for its texture to be let go.
    pub gone_app_icon: Option<Arc<RenderImage>>,
    /// How long until the next reading.
    pub next: Duration,
}

impl Media {
    /// Takes the reading `read`, asked for after `presses` presses and answered at `now`.
    pub fn take(&mut self, read: Read, presses: u64, now: Instant) -> Taken {
        let Ok(track) = read else {
            return Taken {
                next: AGAIN,
                ..Taken::default()
            };
        };
        let behind = self.pressed.is_some_and(|(playing, at)| {
            now.duration_since(at) < PRESS_HOLDS
                && track.as_ref().is_some_and(|track| track.playing != playing)
        });
        if behind || presses != self.presses {
            return Taken {
                redraw: true,
                next: AGAIN,
                ..Taken::default()
            };
        }
        let before = self.playing.track.as_ref().and_then(|track| track.cover.clone());
        let cover = track.as_ref().and_then(|track| track.cover.clone());
        let gone = if before == cover {
            None
        } else {
            let drawn = cover.as_deref().map(cover_picture);
            std::mem::replace(&mut self.playing.cover, drawn)
        };
        let before_icon = self
            .playing
            .track
            .as_ref()
            .and_then(|track| track.app_icon.clone());
        let app_icon = track.as_ref().and_then(|track| track.app_icon.clone());
        let gone_app_icon = if before_icon == app_icon {
            None
        } else {
            let drawn = app_icon.as_deref().map(cover_picture);
            std::mem::replace(&mut self.playing.app_icon, drawn)
        };
        let moving = track.as_ref().is_some_and(|track| track.playing);
        let redraw = moving || !self.playing.heard || self.playing.track != track;
        self.playing.track = track;
        self.playing.heard = true;
        Taken {
            redraw,
            gone,
            gone_app_icon,
            next: EVERY,
        }
    }

    /// `press` was pressed at `now` (`unix_ms` by the wall clock): play and pause show at once.
    pub fn pressed(&mut self, press: Press, now: Instant, unix_ms: f64) {
        self.presses = self.presses.wrapping_add(1);
        self.pressed = None;
        if let (Press::Toggle, Some(track)) = (press, self.playing.track.as_mut()) {
            *track = track.toggled(unix_ms);
            self.pressed = Some((track.playing, now));
        }
    }

    /// The player refused the last press: the next reading says how it really stands.
    pub fn refused(&mut self) {
        self.pressed = None;
    }
}

/// The wall clock, in milliseconds since the Unix epoch.
pub fn unix_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |since| since.as_millis() as f64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flashrail_core::media::cover::{Cover, SIDE};

    fn song(playing: bool) -> Track {
        Track {
            title: "Weightless".into(),
            playing,
            rate: 1.0,
            duration: Some(100.0),
            ..Track::default()
        }
    }

    fn plays(media: &Media) -> bool {
        media
            .playing
            .track
            .as_ref()
            .is_some_and(|track| track.playing)
    }

    #[test]
    fn a_press_shows_at_once_and_a_late_reading_does_not_undo_it() {
        let start = Instant::now();
        let mut media = Media::default();
        media.take(Ok(Some(song(true))), 0, start);
        media.pressed(Press::Toggle, start, 0.0);
        assert!(!plays(&media), "paused as it is pressed");
        let soon = start + Duration::from_millis(300);
        assert_eq!(media.take(Ok(Some(song(true))), 1, soon).next, AGAIN);
        assert!(!plays(&media), "the player has not caught up");
        let later = start + PRESS_HOLDS;
        media.take(Ok(Some(song(true))), 0, later);
        assert!(!plays(&media), "a reading asked for before the press");
        media.take(Ok(Some(song(true))), 1, later);
        assert!(plays(&media), "it never paused, so it is shown playing");
    }

    #[test]
    fn a_refused_press_gives_way_to_the_next_reading() {
        let start = Instant::now();
        let mut media = Media::default();
        media.take(Ok(Some(song(true))), 0, start);
        media.pressed(Press::Toggle, start, 0.0);
        media.refused();
        media.take(Ok(Some(song(true))), 1, start);
        assert!(plays(&media));
    }

    #[test]
    fn a_reading_that_could_not_be_taken_keeps_the_song() {
        let start = Instant::now();
        let mut media = Media::default();
        assert!(!media.take(Err("hidden".into()), 0, start).redraw);
        assert!(!media.playing.heard);
        media.take(Ok(Some(song(true))), 0, start);
        assert_eq!(media.take(Err("hung".into()), 0, start).next, AGAIN);
        assert!(plays(&media));
    }

    #[test]
    fn a_still_player_redraws_nothing_and_a_new_cover_lets_the_last_go() {
        let covered = |shade: u8| Track {
            cover: Some(Arc::new(Cover {
                bgra: vec![shade; (SIDE * SIDE * 4) as usize],
                tone: [shade; 3],
            })),
            ..song(false)
        };
        let start = Instant::now();
        let mut media = Media::default();
        assert!(media.take(Ok(Some(covered(10))), 0, start).redraw);
        let same = media.take(Ok(Some(covered(10))), 0, start);
        assert!(!same.redraw && same.gone.is_none());
        let next = media.take(Ok(Some(covered(90))), 0, start);
        assert!(next.redraw && next.gone.is_some());
        assert!(media.take(Ok(None), 0, start).gone.is_some());
        assert!(media.playing.cover.is_none());
    }

    #[test]
    fn a_new_app_icon_lets_the_last_go_independently_of_cover() {
        let iconed = |shade: u8| Track {
            app_icon: Some(Arc::new(Cover {
                bgra: vec![shade; (SIDE * SIDE * 4) as usize],
                tone: [shade; 3],
            })),
            ..song(false)
        };
        let start = Instant::now();
        let mut media = Media::default();
        assert!(media.take(Ok(Some(iconed(20))), 0, start).redraw);
        assert!(media.playing.app_icon.is_some());
        let same = media.take(Ok(Some(iconed(20))), 0, start);
        assert!(!same.redraw && same.gone_app_icon.is_none());
        let next = media.take(Ok(Some(iconed(120))), 0, start);
        assert!(next.redraw && next.gone_app_icon.is_some());
        assert!(media.take(Ok(None), 0, start).gone_app_icon.is_some());
        assert!(media.playing.app_icon.is_none());
    }
}
