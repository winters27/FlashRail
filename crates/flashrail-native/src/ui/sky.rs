//! The sky in words and in colour: what a WMO weather code is called, and its picture drawn as
//! filled shapes on a 16-unit box (an amber sun and moon, a soft cloud, blue rain, pale snow, a
//! bolt), so it stays sharp at any size and scale.

use gpui_kit::{
    canvas, linear_color_stop, linear_gradient, point, prelude::*, px, rgb, Background, Bounds,
    Canvas, PathBuilder, Pixels, Point, Window,
};

/// What the sky is doing, as far as its picture goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sky {
    Clear,
    ClearNight,
    Partly,
    PartlyNight,
    Cloud,
    Fog,
    Rain,
    Snow,
    Storm,
}

/// A WMO weather code in a word or two, and its picture.
pub fn of_code(code: u8, is_day: bool) -> (&'static str, Sky) {
    let by_light = |day: Sky, night: Sky| if is_day { day } else { night };
    match code {
        0 => ("Clear", by_light(Sky::Clear, Sky::ClearNight)),
        1 => ("Mostly clear", by_light(Sky::Partly, Sky::PartlyNight)),
        2 => ("Partly cloudy", by_light(Sky::Partly, Sky::PartlyNight)),
        45 | 48 => ("Fog", Sky::Fog),
        51..=57 => ("Drizzle", Sky::Rain),
        61..=67 | 80..=82 => ("Rain", Sky::Rain),
        71..=77 | 85..=86 => ("Snow", Sky::Snow),
        95..=99 => ("Thunderstorm", Sky::Storm),
        _ => ("Cloudy", Sky::Cloud),
    }
}

/// An hour of the day, 0 to 23, as its column is headed.
pub fn hour_words(hour: u8) -> String {
    let (shown, half) = match hour % 24 {
        0 => (12, "AM"),
        early @ 1..=11 => (early, "AM"),
        12 => (12, "PM"),
        late => (late - 12, "PM"),
    };
    format!("{shown} {half}")
}

fn shade(top: u32, foot: u32) -> Background {
    linear_gradient(
        180.0,
        linear_color_stop(rgb(top), 0.0),
        linear_color_stop(rgb(foot), 1.0),
    )
}

/// The colours of a picture on a dark or a light tile: a cloud pale on the one is grey on the
/// other, and the rest a step deeper on the light one.
struct Inks {
    sun: Background,
    ray: Background,
    moon: Background,
    cloud: Background,
    fog: Background,
    rain: Background,
    snow: Background,
    bolt: Background,
}

fn inks(light: bool) -> Inks {
    if light {
        Inks {
            sun: shade(0xffbf2e, 0xf59a0b),
            ray: rgb(0xf5a310).into(),
            moon: shade(0xf7b733, 0xe8960c),
            cloud: shade(0xc3c5ca, 0xa3a6ad),
            fog: rgb(0x9a9da4).into(),
            rain: rgb(0x2f86e8).into(),
            snow: rgb(0x58a9e6).into(),
            bolt: shade(0xffb21f, 0xf08c00),
        }
    } else {
        Inks {
            sun: shade(0xffdb70, 0xffab2e),
            ray: rgb(0xffc04d).into(),
            moon: shade(0xffdc7a, 0xffb63d),
            cloud: shade(0xfafafa, 0xcfd0d4),
            fog: rgb(0xc6c7cb).into(),
            rain: rgb(0x5cb3ff).into(),
            snow: rgb(0xc4e6ff).into(),
            bolt: shade(0xffdb70, 0xffab2e),
        }
    }
}

/// The eight ways a sun's rays point.
const DIAGONAL: f32 = std::f32::consts::FRAC_1_SQRT_2;
const RAYS: [(f32, f32); 8] = [
    (0.0, -1.0),
    (DIAGONAL, -DIAGONAL),
    (1.0, 0.0),
    (DIAGONAL, DIAGONAL),
    (0.0, 1.0),
    (-DIAGONAL, DIAGONAL),
    (-1.0, 0.0),
    (-DIAGONAL, -DIAGONAL),
];

/// Where a picture is drawn: its box, and one sixteenth of it.
struct Pen<'a> {
    bounds: Bounds<Pixels>,
    unit: Pixels,
    window: &'a mut Window,
}

impl Pen<'_> {
    fn at(&self, x: f32, y: f32) -> Point<Pixels> {
        point(
            self.bounds.origin.x + self.unit * x,
            self.bounds.origin.y + self.unit * y,
        )
    }

    fn round(&self, radius: f32) -> Point<Pixels> {
        point(self.unit * radius, self.unit * radius)
    }

    fn fill(&mut self, path: PathBuilder, ink: Background) {
        if let Ok(path) = path.build() {
            self.window.paint_path(path, ink);
        }
    }

    fn disc(&mut self, (x, y): (f32, f32), radius: f32, ink: Background) {
        let mut path = PathBuilder::fill();
        path.move_to(self.at(x - radius, y));
        path.arc_to(self.round(radius), px(0.0), false, true, self.at(x + radius, y));
        path.arc_to(self.round(radius), px(0.0), false, true, self.at(x - radius, y));
        path.close();
        self.fill(path, ink);
    }

    fn lines(&mut self, width: f32, lines: &[((f32, f32), (f32, f32))], ink: Background) {
        for ((from_x, from_y), (to_x, to_y)) in lines {
            let mut path = PathBuilder::stroke(self.unit * width);
            path.move_to(self.at(*from_x, *from_y));
            path.line_to(self.at(*to_x, *to_y));
            self.fill(path, ink);
            self.disc((*from_x, *from_y), width / 2.0, ink);
            self.disc((*to_x, *to_y), width / 2.0, ink);
        }
    }

    fn sun(&mut self, (x, y): (f32, f32), size: f32, inks: &Inks) {
        let rays: Vec<_> = RAYS
            .iter()
            .map(|(dx, dy)| {
                let along = |reach: f32| (x + dx * reach * size, y + dy * reach * size);
                (along(5.2), along(6.5))
            })
            .collect();
        self.lines(1.3 * size, &rays, inks.ray);
        self.disc((x, y), 3.6 * size, inks.sun);
    }

    fn moon(&mut self, (x, y): (f32, f32), size: f32, ink: Background) {
        let place = |dx: f32, dy: f32| (x + dx * size, y + dy * size);
        let (tip, horn) = (place(1.5, -5.5), place(5.5, 1.8));
        let mut path = PathBuilder::fill();
        path.move_to(self.at(tip.0, tip.1));
        path.arc_to(
            self.round(5.6 * size),
            px(0.0),
            true,
            false,
            self.at(horn.0, horn.1),
        );
        path.arc_to(
            self.round(4.9 * size),
            px(0.0),
            false,
            true,
            self.at(tip.0, tip.1),
        );
        path.close();
        self.fill(path, ink);
    }

    /// A cloud whose foot stands at `foot`, its left side at `left`, 13 units wide at `size` 1.
    fn cloud(&mut self, (left, foot): (f32, f32), size: f32, ink: Background) {
        let place = |dx: f32, up: f32| (left + dx * size, foot - up * size);
        let corners = [
            (3.0, 3.0, place(2.6, 5.95)),
            (4.1, 4.1, place(10.2, 6.7)),
            (3.4, 3.4, place(10.1, 0.0)),
        ];
        let start = place(3.0, 0.0);
        let mut path = PathBuilder::fill();
        path.move_to(self.at(start.0, start.1));
        for (rx, ry, to) in corners {
            path.arc_to(
                point(self.unit * rx * size, self.unit * ry * size),
                px(0.0),
                false,
                true,
                self.at(to.0, to.1),
            );
        }
        path.close();
        self.fill(path, ink);
    }

    fn draw(&mut self, sky: Sky, inks: &Inks) {
        match sky {
            Sky::Clear => self.sun((8.0, 8.0), 1.0, inks),
            Sky::ClearNight => self.moon((7.6, 8.2), 1.0, inks.moon),
            Sky::Partly => {
                self.sun((6.0, 6.0), 0.82, inks);
                self.cloud((4.6, 14.4), 0.82, inks.cloud);
            }
            Sky::PartlyNight => {
                self.moon((8.4, 5.8), 0.82, inks.moon);
                self.cloud((1.4, 14.4), 0.82, inks.cloud);
            }
            Sky::Cloud => self.cloud((1.2, 12.8), 1.04, inks.cloud),
            Sky::Fog => {
                self.cloud((2.4, 9.6), 0.86, inks.cloud);
                self.lines(
                    1.3,
                    &[((2.4, 11.8), (13.0, 11.8)), ((4.6, 14.2), (11.2, 14.2))],
                    inks.fog,
                );
            }
            Sky::Rain => {
                self.cloud((1.8, 9.8), 0.95, inks.cloud);
                self.lines(
                    1.4,
                    &[
                        ((5.2, 11.8), (4.4, 14.2)),
                        ((8.6, 11.8), (7.8, 14.2)),
                        ((12.0, 11.8), (11.2, 14.2)),
                    ],
                    inks.rain,
                );
            }
            Sky::Snow => {
                self.cloud((1.8, 9.8), 0.95, inks.cloud);
                for at in [(4.6, 12.2), (8.0, 14.0), (11.4, 12.2)] {
                    self.disc(at, 1.05, inks.snow);
                }
            }
            Sky::Storm => {
                self.cloud((1.8, 9.6), 0.95, inks.cloud);
                let mut bolt = PathBuilder::fill();
                let (x, y) = (8.9, 8.4);
                bolt.move_to(self.at(x, y));
                for (x, y) in [(5.6, 12.4), (7.9, 12.4), (7.0, 15.6), (10.6, 11.2), (8.2, 11.2)] {
                    bolt.line_to(self.at(x, y));
                }
                bolt.close();
                self.fill(bolt, inks.bolt);
            }
        }
    }
}

/// The picture of `sky`, `size` square, for a dark or a `light` tile.
pub fn picture(sky: Sky, size: f32, light: bool) -> Canvas<()> {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let unit = bounds.size.width / 16.0;
            Pen {
                bounds,
                unit,
                window,
            }
            .draw(sky, &inks(light));
        },
    )
    .size(px(size))
    .flex_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_reads_as_the_sky_it_names() {
        assert_eq!(of_code(0, true), ("Clear", Sky::Clear));
        assert_eq!(of_code(0, false), ("Clear", Sky::ClearNight));
        assert_eq!(of_code(1, true), ("Mostly clear", Sky::Partly));
        assert_eq!(of_code(2, false), ("Partly cloudy", Sky::PartlyNight));
        assert_eq!(of_code(3, true), ("Cloudy", Sky::Cloud), "three is overcast");
        assert_eq!(of_code(63, true).1, Sky::Rain);
        assert_eq!(of_code(75, false).1, Sky::Snow);
        assert_eq!(of_code(95, true).1, Sky::Storm);
    }

    #[test]
    fn an_hour_reads_on_the_twelve_hour_clock() {
        let read: Vec<String> = [0, 1, 11, 12, 13, 23].into_iter().map(hour_words).collect();
        assert_eq!(read, ["12 AM", "1 AM", "11 AM", "12 PM", "1 PM", "11 PM"]);
    }
}
