//! The assistant's face, as Sill drew it: light moving inside a glass sphere.
//!
//! Sill's `Orb.svelte` was one WebGL fragment shader; this is the same shader worked out on the
//! CPU into a picture the size of the sphere in device pixels, a few thousand pixels for the
//! inline face and about twenty thousand for the hero. Domain-warped noise churns a body mixed
//! from the theme's accent and its ground, a brighter current runs through it, a milky glass
//! drifts over it, and the light falls on it from the top left, lensed toward the rim.
//!
//! Nothing is worked out while the orb is still: [`Motion::Still`] is one picture, kept until
//! the size or the colours change. A moving orb is redrawn by its owner's ticker, on a
//! background thread, at [`Motion::interval`].

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::RenderImage;

use crate::ui::theme::Palette;

/// `--orb-inline`: the face beside a line of text.
pub const INLINE: f32 = 28.0;
/// `--orb-hero`: the face an empty chat opens with.
pub const HERO: f32 = 96.0;
/// Where the clock starts, so the first picture is not the noise's origin.
const CLOCK_START: f32 = 7.0;
/// How fast the swell follows its target, per sixtieth of a second.
const SWELL_EASE: f32 = 0.06;
/// The pulse a live turn breathes at, in radians a second.
const PULSE_RATE: f32 = 3.93;

/// How the orb moves: not at all, the slow drift of a window at rest, or the churn of a turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    Still,
    Drift,
    Live,
}

impl Motion {
    /// How fast the light travels. Zero is no loop at all, not a loop at no speed.
    pub fn pace(self) -> f32 {
        match self {
            Motion::Still => 0.0,
            Motion::Drift => 0.35,
            Motion::Live => 1.6,
        }
    }

    /// How hard the sphere breathes. Only a turn in flight breathes: a window with nothing in
    /// flight pulsing would say something that is not true.
    pub fn swell(self) -> f32 {
        match self {
            Motion::Live => 1.0,
            Motion::Still | Motion::Drift => 0.0,
        }
    }

    /// How long between pictures: a drift moves slowly enough that fifteen a second reads as
    /// smooth.
    pub fn interval(self) -> Option<Duration> {
        match self {
            Motion::Still => None,
            Motion::Drift => Some(Duration::from_millis(66)),
            Motion::Live => Some(Duration::from_millis(33)),
        }
    }
}

/// The three colours the shader mixes, linear in sRGB as the stylesheet's `color-mix` is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Colours {
    pub deep: [f32; 3],
    pub light: [f32; 3],
    pub glass: [f32; 3],
}

impl Colours {
    /// `--orb-deep` (the accent 38% into the ground), `--orb-light` (the accent's brightest
    /// step) and `--orb-glass` (white), for the theme `palette`.
    pub fn of(palette: Palette) -> Colours {
        let accent = rgb(palette.accent);
        let ground = rgb(palette.core);
        Colours {
            deep: std::array::from_fn(|i| accent[i] * 0.38 + ground[i] * 0.62),
            light: rgb(palette.accent_bright),
            glass: [1.0, 1.0, 1.0],
        }
    }
}

fn rgb(hex: u32) -> [f32; 3] {
    [
        ((hex >> 16) & 0xff) as f32 / 255.0,
        ((hex >> 8) & 0xff) as f32 / 255.0,
        (hex & 0xff) as f32 / 255.0,
    ]
}

/// The orb's time and breath. Time accumulates through the pace rather than being scaled by
/// it, so a change of pace bends the motion instead of jumping it, and it carries across turns
/// so the fluid picks up where it settled.
#[derive(Clone, Debug)]
pub struct Clock {
    time: f32,
    breathe: f32,
    last: Option<Instant>,
    born: Instant,
}

impl Default for Clock {
    fn default() -> Self {
        Self::new(Instant::now())
    }
}

impl Clock {
    pub fn new(now: Instant) -> Self {
        Self {
            time: CLOCK_START,
            breathe: 0.0,
            last: None,
            born: now,
        }
    }

    /// Moves the clock on to `now` at `motion`'s pace and gives the shader's time and swell.
    pub fn advance(&mut self, now: Instant, motion: Motion) -> (f32, f32) {
        let dt = self
            .last
            .map(|last| now.saturating_duration_since(last).as_secs_f32().min(0.25))
            .unwrap_or(0.0);
        self.last = Some(now);
        self.time += dt * motion.pace();
        let ease = 1.0 - (1.0 - SWELL_EASE).powf(dt * 60.0);
        self.breathe += (motion.swell() - self.breathe) * ease;
        let seconds = now.saturating_duration_since(self.born).as_secs_f32();
        let pulse = 0.5 + 0.5 * (seconds * PULSE_RATE).sin();
        (self.time, self.breathe * pulse)
    }

    /// Settles: the next picture is drawn at rest, without a jump when motion starts again.
    pub fn settle(&mut self) {
        self.last = None;
        self.breathe = 0.0;
    }

    pub fn time(&self) -> f32 {
        self.time
    }
}

fn hash(x: i32, y: i32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x27d4_eb2d) ^ (y as u32).wrapping_mul(0x1656_67b1);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2c1b_3c6d);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297a_2d39);
    h ^= h >> 15;
    (h >> 8) as f32 / (1u32 << 24) as f32
}

fn noise(x: f32, y: f32) -> f32 {
    let (ix, iy) = (x.floor(), y.floor());
    let (fx, fy) = (x - ix, y - iy);
    let ux = fx * fx * fx * (fx * (fx * 6.0 - 15.0) + 10.0);
    let uy = fy * fy * fy * (fy * (fy * 6.0 - 15.0) + 10.0);
    let (i, j) = (ix as i32, iy as i32);
    let a = hash(i, j);
    let b = hash(i.wrapping_add(1), j);
    let c = hash(i, j.wrapping_add(1));
    let d = hash(i.wrapping_add(1), j.wrapping_add(1));
    let top = a + (b - a) * ux;
    let bottom = c + (d - c) * ux;
    top + (bottom - top) * uy
}

fn fbm(mut x: f32, mut y: f32) -> f32 {
    let mut value = 0.0;
    let mut amplitude = 0.55;
    for _ in 0..3 {
        value += amplitude * noise(x, y);
        x = x * 2.02 + 7.3;
        y = y * 2.02 + 3.1;
        amplitude *= 0.45;
    }
    value
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

/// One picture of the orb, `side` device pixels square, at shader time `time` with swell
/// `breathe`: straight-alpha BGRA, transparent outside the sphere.
pub fn paint(side: u32, time: f32, breathe: f32, colours: Colours) -> Vec<u8> {
    let side = side.max(1);
    let n = side as f32;
    let feather = (2.5 / n).max(0.04);
    let t = time;
    let mut out = vec![0u8; (side * side * 4) as usize];
    for row in 0..side {
        let fy = n - (row as f32 + 0.5);
        for column in 0..side {
            let fx = column as f32 + 0.5;
            let grow = 1.0 + 0.08 * breathe;
            let px = (fx * 2.0 - n) / n * grow;
            let py = (fy * 2.0 - n) / n * grow;
            let r = (px * px + py * py).sqrt();
            let alpha = 1.0 - smoothstep(1.0 - feather, 1.0, r);
            if alpha <= 0.0 {
                continue;
            }
            let z = (1.0 - r * r).max(0.0).sqrt();
            let lens = 1.15 - 0.4 * z;
            let (qx, qy) = (px * lens, py * lens);
            let wx = fbm(qx + t * 0.16, qy - t * 0.11);
            let wy = fbm(qx - t * 0.13 + 5.2, qy + t * 0.17 + 1.3);
            let body = fbm(qx * 1.1 + 2.4 * wx + t * 0.05, qy * 1.1 + 2.4 * wy + t * 0.05);
            let vein = smoothstep(
                0.48,
                0.92,
                fbm(
                    qx * 0.8 + 2.0 * wx + 2.7 + t * 0.04,
                    qy * 0.8 + 2.0 * wy + 9.1 - t * 0.03,
                ),
            );
            let milk = smoothstep(
                0.5,
                0.95,
                fbm(
                    qx * 0.8 - 1.8 * wx + 11.0 - t * 0.03,
                    qy * 0.8 - 1.8 * wy + 4.0 + t * 0.04,
                ),
            );
            let mut col = mix(colours.deep, colours.light, smoothstep(0.05, 0.85, body));
            col = mix(col, colours.light, vein * 0.5);
            col = mix(col, colours.glass, milk * 0.35);
            let shade = 0.82 + 0.3 * z;
            let core = 1.0 + 0.3 * (1.0 - smoothstep(0.0, 1.0, r));
            let under = 1.0 - 0.18 * smoothstep(0.4, 1.0, r) * (-py).clamp(0.0, 1.0);
            let (hx, hy) = (px + 0.38, py - 0.45);
            let highlight = (1.0 - (hx * hx + hy * hy).sqrt() / 1.15).max(0.0).powf(3.5) * 0.4;
            let at = ((row * side + column) * 4) as usize;
            let channel = |c: usize| {
                let v = col[c] * shade * core * under + colours.glass[c] * highlight;
                (v.clamp(0.0, 1.0) * 255.0).round() as u8
            };
            out[at] = channel(2);
            out[at + 1] = channel(1);
            out[at + 2] = channel(0);
            out[at + 3] = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }
    out
}

/// The picture `bgra`, `side` pixels square, as an image GPUI can draw.
pub fn picture(side: u32, bgra: Vec<u8>) -> Arc<RenderImage> {
    crate::ui::capture::pixels::bgra_to_render_image(side.max(1), side.max(1), bgra)
}

/// One orb on screen: its picture, the pictures it has let go of (each is dropped from the
/// GPU's atlas with the window at hand), and its clock.
#[derive(Default)]
pub struct Face {
    pub clock: Clock,
    image: Option<(u32, Colours, Arc<RenderImage>)>,
    stale: Vec<Arc<RenderImage>>,
    /// Whether a ticker is redrawing it.
    pub ticking: bool,
}

impl Face {
    /// The picture for a face `side` device pixels across in `colours`: the last one drawn when
    /// it still fits, else one drawn now at the clock's present time.
    pub fn current(&mut self, side: u32, colours: Colours) -> Arc<RenderImage> {
        if let Some((drawn, drawn_in, image)) = &self.image {
            if *drawn == side && *drawn_in == colours {
                return image.clone();
            }
        }
        let image = picture(side, paint(side, self.clock.time(), 0.0, colours));
        self.replace(side, colours, image.clone());
        image
    }

    /// What the ticker needs to draw the next picture: the size and colours drawn last.
    pub fn drawn(&self) -> Option<(u32, Colours)> {
        self.image.as_ref().map(|(side, colours, _)| (*side, *colours))
    }

    /// A picture the ticker drew. Dropped when the face has changed size or colours since.
    pub fn take(&mut self, side: u32, colours: Colours, bgra: Vec<u8>) {
        if self.drawn() == Some((side, colours)) {
            self.replace(side, colours, picture(side, bgra));
        }
    }

    fn replace(&mut self, side: u32, colours: Colours, image: Arc<RenderImage>) {
        if let Some((_, _, old)) = self.image.replace((side, colours, image)) {
            self.stale.push(old);
        }
    }

    /// The pictures let go of since the last frame, to drop from the atlas now.
    pub fn stale(&mut self) -> Vec<Arc<RenderImage>> {
        std::mem::take(&mut self.stale)
    }

    /// Lets go of everything: the face is no longer drawn.
    pub fn forget(&mut self) {
        if let Some((_, _, old)) = self.image.take() {
            self.stale.push(old);
        }
        self.clock.settle();
    }
}

/// The device-pixel side for a face `size` logical pixels across at `scale`.
pub fn side(size: f32, scale: f32) -> u32 {
    (size * scale.max(1.0)).ceil() as u32
}

#[cfg(test)]
mod tests {
    use super::*;
    use flashrail_core::preferences::Theme;

    fn alpha_at(bgra: &[u8], side: u32, x: u32, y: u32) -> u8 {
        bgra[((y * side + x) * 4 + 3) as usize]
    }

    #[test]
    fn a_picture_is_a_sphere_clear_outside_and_solid_inside() {
        let colours = Colours::of(crate::ui::theme::palette(Theme::Frost));
        let side = 64;
        let bgra = paint(side, 7.0, 0.0, colours);
        assert_eq!(bgra.len(), (side * side * 4) as usize);
        assert_eq!(alpha_at(&bgra, side, 0, 0), 0, "a corner is outside the sphere");
        assert_eq!(alpha_at(&bgra, side, side - 1, side - 1), 0);
        assert_eq!(alpha_at(&bgra, side, side / 2, side / 2), 255, "the middle is solid");
        let rim = alpha_at(&bgra, side, side / 2, 0);
        assert!(rim < 255, "the rim is feathered, read {rim}");
    }

    #[test]
    fn the_light_falls_from_the_top_left() {
        let colours = Colours::of(crate::ui::theme::palette(Theme::Graphite));
        let side = 96;
        let bgra = paint(side, 7.0, 0.0, colours);
        let luma = |x: u32, y: u32| {
            let at = ((y * side + x) * 4) as usize;
            bgra[at] as u32 + bgra[at + 1] as u32 + bgra[at + 2] as u32
        };
        let upper_left: u32 = (28..36).flat_map(|y| (28..36).map(move |x| (x, y))).map(|(x, y)| luma(x, y)).sum();
        let lower_right: u32 = (60..68).flat_map(|y| (60..68).map(move |x| (x, y))).map(|(x, y)| luma(x, y)).sum();
        assert!(upper_left > lower_right, "{upper_left} should outshine {lower_right}");
    }

    #[test]
    fn spectral_draws_a_colourless_orb() {
        let colours = Colours::of(crate::ui::theme::voice_palette(Theme::Spectral));
        let side = 48;
        let bgra = paint(side, 9.0, 0.0, colours);
        for pixel in bgra.chunks_exact(4).filter(|p| p[3] > 0) {
            let spread = pixel[..3].iter().max().unwrap() - pixel[..3].iter().min().unwrap();
            assert!(spread <= 6, "a spectral orb pixel leans to a hue: {pixel:?}");
        }
    }

    fn mean_light(theme: Theme) -> f32 {
        let colours = Colours::of(crate::ui::theme::voice_palette(theme));
        let bgra = paint(64, 9.0, 0.0, colours);
        let solid: Vec<&[u8]> = bgra.chunks_exact(4).filter(|p| p[3] == 255).collect();
        let sum: u32 = solid
            .iter()
            .map(|p| p[..3].iter().map(|&c| c as u32).sum::<u32>())
            .sum();
        sum as f32 / (solid.len() * 3) as f32
    }

    #[test]
    fn spectral_orb_is_as_light_as_sills_glass_not_a_white_disc() {
        let (spectral, frost) = (mean_light(Theme::Spectral), mean_light(Theme::Frost));
        assert!(
            (spectral - frost).abs() <= frost * 0.08,
            "Spectral's orb averages {spectral:.0}, Sill's {frost:.0}"
        );
    }

    #[test]
    fn time_moves_the_fluid_and_still_does_not_move_the_clock() {
        let colours = Colours::of(crate::ui::theme::palette(Theme::Frost));
        assert_ne!(paint(32, 7.0, 0.0, colours), paint(32, 7.5, 0.0, colours));
        let start = Instant::now();
        let mut clock = Clock::new(start);
        clock.advance(start, Motion::Still);
        let (time, swell) = clock.advance(start + Duration::from_millis(200), Motion::Still);
        assert_eq!(time, CLOCK_START);
        assert_eq!(swell, 0.0);
        let (moved, _) = clock.advance(start + Duration::from_millis(400), Motion::Live);
        assert!(moved > CLOCK_START);
    }

    #[test]
    fn only_a_live_turn_breathes() {
        let start = Instant::now();
        let mut drift = Clock::new(start);
        let mut live = Clock::new(start);
        let mut swell_drift = 0.0;
        let mut swell_live = 0.0f32;
        for frame in 1..=60 {
            let now = start + Duration::from_millis(frame * 33);
            swell_drift = drift.advance(now, Motion::Drift).1;
            swell_live = swell_live.max(live.advance(now, Motion::Live).1);
        }
        assert_eq!(swell_drift, 0.0);
        assert!(swell_live > 0.5, "a live orb swells, read {swell_live}");
    }

    #[test]
    fn a_face_keeps_its_picture_until_size_or_colours_change() {
        let frost = Colours::of(crate::ui::theme::palette(Theme::Frost));
        let ember = Colours::of(crate::ui::theme::palette(Theme::Ember));
        let mut face = Face::default();
        let first = face.current(30, frost);
        assert!(Arc::ptr_eq(&first, &face.current(30, frost)));
        assert!(face.stale().is_empty());
        face.current(40, frost);
        face.current(40, ember);
        assert_eq!(face.stale().len(), 2, "each replaced picture is let go of");
        face.take(40, frost, paint(40, 8.0, 0.0, frost));
        assert!(face.stale().is_empty(), "a picture for colours no longer drawn is dropped");
        face.forget();
        assert_eq!(face.stale().len(), 1);
        assert!(face.drawn().is_none());
    }
}
