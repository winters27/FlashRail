//! Pure click-ring pool model for screen recordings: 3-ring pool, 60*s canvas,
//! 14*s outer ring radius (4*s white band + 1*s dark edge), 300 ms linear fade,
//! and premultiplied 0xAARRGGBB (BGRA) pixel generation for `UpdateLayeredWindow`.

use std::time::{Duration, Instant};

use crate::ui::capture::schedule::FRAME_STEP;

/// How long one click ring takes to fade out completely.
pub const FADE: Duration = Duration::from_millis(300);
/// Maximum rings visible simultaneously; a fourth click recycles the oldest.
pub const POOL: usize = 3;
/// Window side, outer radius, white band width, and dark edge width at 100% scale.
pub const SIDE: f32 = 60.0;
pub const OUTER: f32 = 14.0;
pub const BAND: f32 = 4.0;
pub const EDGE: f32 = 1.0;
/// Dark edge opacity so the ring stays visible over pure white surfaces.
pub const EDGE_ALPHA: f32 = 0.7;

fn inside(d: f32, r: f32) -> f32 {
    (r - d + 0.5).clamp(0.0, 1.0)
}

/// Returns `(side, pixels)` at `scale` as top-down premultiplied `0xAARRGGBB` words.
pub fn ring_pixels(scale: f32) -> (u32, Vec<u32>) {
    let side = (SIDE * scale).round().max(1.0) as u32;
    let c = side as f32 / 2.0;
    let (outer, edge, band) = (OUTER * scale, EDGE * scale, BAND * scale);
    let (white_out, white_in, dark_in) =
        (outer - edge, outer - edge - band, outer - 2.0 * edge - band);
    let mut px = Vec::with_capacity((side * side) as usize);
    for y in 0..side {
        for x in 0..side {
            let d = ((x as f32 + 0.5 - c).powi(2) + (y as f32 + 0.5 - c).powi(2)).sqrt();
            let white = inside(d, white_out) - inside(d, white_in);
            let dark = inside(d, outer) - inside(d, dark_in) - white;
            let a = (white + dark.max(0.0) * EDGE_ALPHA).clamp(0.0, 1.0);
            let (a, v) = ((a * 255.0).round() as u32, (white * 255.0).round() as u32);
            px.push((a << 24) | (v << 16) | (v << 8) | v);
        }
    }
    (side, px)
}

/// Constant alpha `t` into the ring's fade, or `None` once finished.
pub fn fade_alpha(t: Duration) -> Option<u8> {
    (t < FADE).then(|| (255.0 * (1.0 - t.as_secs_f32() / FADE.as_secs_f32())).round() as u8)
}

/// Payload for presenting a newly triggered ring slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RingTrigger {
    pub slot: usize,
    pub origin: (i32, i32),
    pub side: u32,
    pub pixels: Vec<u32>,
}

/// Per-slot fade step produced by [`ClickRingPool::tick`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RingUpdate {
    Fade { slot: usize, alpha: u8 },
    Hide { slot: usize },
}

#[derive(Debug, Clone, Copy, Default)]
struct RingSlot {
    at: Option<Instant>,
    alpha: u8,
}

/// Pure fixed-size click ring pool tracking slot recycling and fade timing.
#[derive(Debug, Clone)]
pub struct ClickRingPool {
    slots: Vec<RingSlot>,
}

impl Default for ClickRingPool {
    fn default() -> Self {
        Self::with_capacity(POOL)
    }
}

impl ClickRingPool {
    pub fn with_capacity(count: usize) -> Self {
        Self {
            slots: vec![RingSlot::default(); count],
        }
    }

    pub fn len(&self) -> usize {
        self.slots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    pub fn active_count(&self) -> usize {
        self.slots.iter().filter(|s| s.at.is_some()).count()
    }

    /// Selects a free slot (else the oldest active slot) and builds its ring bitmap at `(x, y)`.
    pub fn prepare_trigger(&self, x: i32, y: i32, scale: f32) -> Option<RingTrigger> {
        let slot = self.slots.iter().position(|r| r.at.is_none()).or_else(|| {
            self.slots
                .iter()
                .enumerate()
                .min_by_key(|(_, r)| r.at)
                .map(|(i, _)| i)
        })?;
        let (side, pixels) = ring_pixels(scale);
        let half = (side / 2) as i32;
        Some(RingTrigger {
            slot,
            origin: (x - half, y - half),
            side,
            pixels,
        })
    }

    /// Records that `slot` was successfully presented at `now` with full opacity.
    pub fn mark_shown(&mut self, slot: usize, now: Instant) {
        if let Some(entry) = self.slots.get_mut(slot) {
            entry.at = Some(now);
            entry.alpha = 255;
        }
    }

    /// Convenience helper combining [`Self::prepare_trigger`] and [`Self::mark_shown`].
    pub fn trigger(&mut self, x: i32, y: i32, scale: f32, now: Instant) -> Option<RingTrigger> {
        let trig = self.prepare_trigger(x, y, scale)?;
        self.mark_shown(trig.slot, now);
        Some(trig)
    }

    /// Steps every active ring's fade to `now` and returns the Win32 updates to apply.
    pub fn tick(&mut self, now: Instant) -> Vec<RingUpdate> {
        let mut updates = Vec::new();
        for (slot, ring) in self.slots.iter_mut().enumerate() {
            let Some(at) = ring.at else { continue };
            match fade_alpha(now.saturating_duration_since(at)) {
                Some(a) if a != ring.alpha => {
                    ring.alpha = a;
                    updates.push(RingUpdate::Fade { slot, alpha: a });
                }
                Some(_) => {}
                None => {
                    ring.at = None;
                    ring.alpha = 0;
                    updates.push(RingUpdate::Hide { slot });
                }
            }
        }
        updates
    }

    /// Next animation deadline while any ring is showing.
    pub fn next_frame_change(&self, now: Instant) -> Option<Instant> {
        self.slots
            .iter()
            .filter_map(|r| r.at)
            .map(|at| (now + FRAME_STEP).min(at + FADE))
            .min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alpha(p: u32) -> u32 {
        p >> 24
    }

    #[test]
    fn a_ring_is_antialiased_white_with_a_dark_edge_and_clear_inside() {
        for scale in [1.0, 1.5, 2.0] {
            let (side, px) = ring_pixels(scale);
            assert_eq!(side, (60.0 * scale) as u32);
            let at = |x: u32, y: u32| px[(y * side + x) as usize];
            let c = side / 2;
            assert_eq!(alpha(at(c, c)), 0, "clear in the middle");
            assert_eq!(alpha(at(0, 0)), 0, "clear in the corners");
            let band = at(c + (11.0 * scale) as u32, c);
            assert_eq!(band, 0xFFFF_FFFF, "{scale}: {band:#x}");
            assert!(
                px.iter().any(|&p| (1..255).contains(&alpha(p))),
                "antialiased"
            );
            let edge = at(c + (13.5 * scale) as u32, c);
            assert!(
                alpha(edge) > 0 && (edge & 0xFF) < 0xFF,
                "{scale}: {edge:#x}"
            );
            assert!(px
                .iter()
                .all(|&p| ((p >> 16) & 0xFF) <= alpha(p) && (p & 0xFF) <= alpha(p)));
        }
    }

    #[test]
    fn a_ring_shows_at_once_and_fades_out_in_300_ms() {
        assert_eq!(fade_alpha(Duration::ZERO), Some(255));
        assert!(fade_alpha(Duration::from_millis(150)).is_some_and(|a| (120..=135).contains(&a)));
        assert!(fade_alpha(Duration::from_millis(299)).is_some_and(|a| a > 0));
        assert_eq!(fade_alpha(FADE), None);
    }

    #[test]
    fn the_pool_reuses_the_oldest_slot_and_hides_when_faded() {
        let mut pool = ClickRingPool::default();
        assert_eq!(pool.len(), POOL);
        let t0 = Instant::now();
        let first = pool.trigger(100, 100, 1.0, t0).expect("slot 0");
        assert_eq!(first.slot, 0);
        assert_eq!(first.origin, (70, 70));
        assert_eq!(pool.next_frame_change(t0), Some(t0 + FRAME_STEP));

        let second = pool
            .trigger(110, 100, 1.0, t0 + Duration::from_millis(10))
            .expect("slot 1");
        let third = pool
            .trigger(120, 100, 1.0, t0 + Duration::from_millis(20))
            .expect("slot 2");
        assert_eq!((second.slot, third.slot), (1, 2));
        assert_eq!(pool.active_count(), 3);

        let fourth = pool
            .trigger(130, 100, 1.0, t0 + Duration::from_millis(30))
            .expect("recycles oldest slot 0");
        assert_eq!(fourth.slot, 0);
        assert_eq!(pool.active_count(), 3);

        let mid = pool.tick(t0 + Duration::from_millis(150));
        assert_eq!(mid.len(), 3);
        assert!(mid.iter().all(|u| matches!(u, RingUpdate::Fade { .. })));

        let end = pool.tick(t0 + FADE + Duration::from_millis(40));
        assert_eq!(
            end,
            vec![
                RingUpdate::Hide { slot: 0 },
                RingUpdate::Hide { slot: 1 },
                RingUpdate::Hide { slot: 2 },
            ]
        );
        assert_eq!(pool.active_count(), 0);
        assert_eq!(pool.next_frame_change(t0), None);
    }
}
