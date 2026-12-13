//! The widgets' other pictures: a clock's face, pale by day and navy by night, a song's cover,
//! and the colours a widget's readings take when it names none.

use gpui_kit::{rgb, Canvas, Hsla};

use crate::ui::pen::{self, shade, Pen};

/// A colour for a reading, deeper on a light tile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hue {
    Blue,
    Green,
    Amber,
    Violet,
    Pink,
    Coral,
}

impl Hue {
    const IN_TURN: [Hue; 6] = [
        Hue::Blue,
        Hue::Green,
        Hue::Amber,
        Hue::Violet,
        Hue::Pink,
        Hue::Coral,
    ];

    /// The colour of the reading at `at`, so neighbours differ.
    pub fn at(at: usize) -> Self {
        Self::IN_TURN[at % Self::IN_TURN.len()]
    }

    /// The colour `words` always get.
    pub fn of(words: &str) -> Self {
        Self::at(words.bytes().fold(7usize, |sum, byte| {
            sum.wrapping_mul(31).wrapping_add(usize::from(byte))
        }))
    }

    /// Its lit and its deep end.
    fn ends(self, light: bool) -> (u32, u32) {
        match (self, light) {
            (Hue::Blue, false) => (0x7cc4ff, 0x3d9bff),
            (Hue::Green, false) => (0x7fe8a5, 0x38c76e),
            (Hue::Amber, false) => (0xffc552, 0xff9f2e),
            (Hue::Violet, false) => (0xcbb5ff, 0x9a78ff),
            (Hue::Pink, false) => (0xffa3de, 0xf763bb),
            (Hue::Coral, false) => (0xffa192, 0xff6a55),
            (Hue::Blue, true) => (0x3f9bff, 0x1873e0),
            (Hue::Green, true) => (0x34c06a, 0x1c9a4d),
            (Hue::Amber, true) => (0xffb02e, 0xeb8700),
            (Hue::Violet, true) => (0x9a78ff, 0x7449e6),
            (Hue::Pink, true) => (0xf064b4, 0xd13c93),
            (Hue::Coral, true) => (0xff7a66, 0xe54b35),
        }
    }

    pub fn ink(self, light: bool) -> Hsla {
        let (lit, deep) = self.ends(light);
        rgb(if light { deep } else { lit }).into()
    }
}

/// Whether `minute` of the day is between six and six, when a clock's face is pale.
pub fn by_day(minute: u32) -> bool {
    (6 * 60..18 * 60).contains(&(minute % (24 * 60)))
}

/// Where a hand `reach` long points after `turn` of a whole turn, from the top, on a face whose
/// middle is (8, 8).
fn hand(turn: f32, reach: f32) -> (f32, f32) {
    let (sin, cos) = (turn * std::f32::consts::TAU).sin_cos();
    (8.0 + sin * reach, 8.0 - cos * reach)
}

/// How far round the hour and the minute hand are at `minute` of the day.
pub fn turns(minute: u32) -> (f32, f32) {
    let minute = minute % (12 * 60);
    (minute as f32 / 720.0, (minute % 60) as f32 / 60.0)
}

/// A clock's face at `minute` of the day, `size` across, with a hand for `second` when it counts
/// them.
pub fn dial(minute: u32, second: Option<u32>, size: f32, light: bool) -> Canvas<()> {
    pen::picture(size, 16.0, move |pen| {
        let day = by_day(minute);
        let (rim, face, ink, tick) = match (day, light) {
            (true, false) => (0xffffff, shade(0xffffff, 0xdfe3ea), 0x1c1d21, 0x9ba0aa),
            (true, true) => (0xd3d6dc, shade(0xffffff, 0xeff1f4), 0x1c1d21, 0x9ba0aa),
            (false, false) => (0x4d5d92, shade(0x2c3762, 0x161c36), 0xf4f6ff, 0x7180b4),
            (false, true) => (0x2c3762, shade(0x3a4678, 0x1d2546), 0xf4f6ff, 0x8594c6),
        };
        pen.disc((8.0, 8.0), 8.0, rgb(rim).into());
        pen.disc((8.0, 8.0), 7.6, face);
        for hour in 0..12 {
            let turn = hour as f32 / 12.0;
            let (long, width) = if hour % 3 == 0 { (5.6, 0.5) } else { (6.3, 0.32) };
            pen.lines(width, &[(hand(turn, long), hand(turn, 6.7))], rgb(tick).into());
        }
        let (hours, minutes) = turns(minute);
        pen.lines(1.15, &[((8.0, 8.0), hand(hours, 3.5))], rgb(ink).into());
        pen.lines(0.85, &[((8.0, 8.0), hand(minutes, 5.5))], rgb(ink).into());
        match second {
            Some(second) => {
                let turn = (second % 60) as f32 / 60.0;
                let sweep = rgb(0xff7a1f).into();
                pen.lines(0.4, &[(hand(turn + 0.5, 1.6), hand(turn, 6.1))], sweep);
                pen.disc((8.0, 8.0), 0.85, sweep);
            }
            None => pen.disc((8.0, 8.0), 0.85, rgb(ink).into()),
        }
    })
}

/// A song's cover where it brings none: its own two colours and a note.
pub fn cover(title: &str, size: f32, light: bool) -> Canvas<()> {
    let hue = Hue::of(title);
    let (lit, _) = hue.ends(light);
    let next = Hue::at(Hue::IN_TURN.iter().position(|one| *one == hue).unwrap_or(0) + 3);
    let (_, deep) = next.ends(light);
    pen::picture(size, 16.0, move |pen| {
        square(pen, 3.4, shade(lit, deep));
        draw_note(pen, rgb(0xffffff).into());
    })
}

/// Two beamed quavers.
fn draw_note(pen: &mut Pen, ink: gpui_kit::Background) {
    pen.disc((6.0, 11.0), 1.45, ink);
    pen.disc((10.8, 10.0), 1.45, ink);
    pen.lines(
        0.75,
        &[((7.05, 10.9), (7.05, 5.2)), ((11.85, 9.9), (11.85, 4.2))],
        ink,
    );
    pen.lines(1.35, &[((7.35, 5.4), (11.55, 4.5))], ink);
}

/// The cover's place with nothing playing: a grey square and its note.
pub fn quiet_cover(size: f32, light: bool) -> Canvas<()> {
    let (ground, note) = if light {
        (shade(0xe6e7ea, 0xd8dade), 0x8c9098)
    } else {
        (shade(0x343538, 0x28292c), 0x8e9096)
    };
    pen::picture(size, 16.0, move |pen| {
        square(pen, 3.4, ground);
        draw_note(pen, rgb(note).into());
    })
}

/// A cover's colour as an ink that reads on a tile: its hue kept, its lightness set by the tile;
/// `plain` for one without a hue.
pub fn lit([red, green, blue]: [u8; 3], light: bool, plain: Hsla) -> Hsla {
    let tone: Hsla = gpui_kit::Rgba {
        r: f32::from(red) / 255.0,
        g: f32::from(green) / 255.0,
        b: f32::from(blue) / 255.0,
        a: 1.0,
    }
    .into();
    let spread = red.max(green).max(blue) - red.min(green).min(blue);
    if spread < 18 {
        return plain;
    }
    Hsla {
        s: tone.s.clamp(0.55, 0.9),
        l: if light { 0.42 } else { 0.7 },
        ..tone
    }
}

/// The whole square, its corners `radius` round.
fn square(pen: &mut Pen, radius: f32, ink: gpui_kit::Background) {
    let (near, far) = (radius, 16.0 - radius);
    let mut path = gpui_kit::PathBuilder::fill();
    path.move_to(pen.at(near, 0.0));
    for (side, corner) in [
        ((far, 0.0), (16.0, near)),
        ((16.0, far), (far, 16.0)),
        ((near, 16.0), (0.0, far)),
        ((0.0, near), (near, 0.0)),
    ] {
        path.line_to(pen.at(side.0, side.1));
        path.arc_to(
            pen.round(radius),
            gpui_kit::px(0.0),
            false,
            true,
            pen.at(corner.0, corner.1),
        );
    }
    path.close();
    pen.fill(path, ink);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_face_is_pale_from_six_to_six() {
        assert!(!by_day(5 * 60 + 59));
        assert!(by_day(6 * 60));
        assert!(by_day(17 * 60 + 59));
        assert!(!by_day(18 * 60));
        assert!(!by_day(24 * 60 + 10), "past midnight is the next night");
    }

    #[test]
    fn a_covers_colour_keeps_its_hue_and_reads_on_either_tile() {
        let plain = gpui_kit::white();
        let dark = lit([60, 10, 40], false, plain);
        let pale = lit([60, 10, 40], true, plain);
        assert_eq!((dark.l, pale.l), (0.7, 0.42));
        assert_eq!(dark.h, pale.h);
        assert_eq!(lit([120, 122, 125], false, plain), plain, "a grey cover has no hue");
    }

    #[test]
    fn the_hands_point_at_the_time() {
        assert_eq!(turns(0), (0.0, 0.0));
        assert_eq!(turns(15 * 60), (0.25, 0.0), "three in the afternoon");
        assert_eq!(turns(18 * 60 + 30), (390.0 / 720.0, 0.5), "half past six is past the six");
        let (x, y) = hand(0.25, 4.0);
        assert!((x - 12.0).abs() < 1e-4 && (y - 8.0).abs() < 1e-4, "a quarter points right");
    }

    #[test]
    fn neighbouring_readings_differ_and_a_songs_colour_stays_its_own() {
        for at in 0..12 {
            assert_ne!(Hue::at(at), Hue::at(at + 1));
        }
        assert_eq!(Hue::of("Midnight City"), Hue::of("Midnight City"));
    }
}
