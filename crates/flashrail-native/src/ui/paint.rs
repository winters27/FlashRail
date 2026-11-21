//! What GPUI cannot draw itself, drawn on the CPU with tiny-skia (already in GPUI's tree through
//! resvg) and handed to GPUI as a picture: the chroma wash two themes lay across the window.
//!
//! A gradient whose shape is given in shares of its box, as every one here is, is the same
//! gradient stretched to any box, so one picture serves every size of what it fills.

use flashrail_core::preferences::Theme;
use tiny_skia::{
    Color, GradientStop, LinearGradient, Paint, Pixmap, Point, RadialGradient, Rect, SpreadMode,
    Transform,
};

/// One colour stop: where along the gradient, from 0 to 1, its colour and its alpha before the
/// chroma strength is applied.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stop {
    pub at: f32,
    pub rgb: [u8; 3],
    pub alpha: f32,
}

/// One layer of a wash, its shape given in shares of the box it fills.
#[derive(Clone, Debug, PartialEq)]
pub enum Layer {
    /// `radial-gradient(ellipse <rx> <ry> at <x> <y>, ...)`.
    Radial {
        radii: (f32, f32),
        centre: (f32, f32),
        stops: Vec<Stop>,
    },
    /// `linear-gradient(180deg, ...)`: down the box.
    Down { stops: Vec<Stop> },
}

const fn stop(at: f32, rgb: [u8; 3], alpha: f32) -> Stop {
    Stop { at, rgb, alpha }
}

/// The theme's chroma wash (`--chroma`), its layers from the top down as the stylesheet lists
/// them, each alpha before `--chroma-strength`; none for a theme without one. A stop the
/// stylesheet writes `transparent` keeps the colour before it at no alpha, which is what a
/// browser's premultiplied interpolation towards transparent draws.
pub fn chroma(theme: Theme) -> Option<Vec<Layer>> {
    let radial = |rx, ry, x, y, stops: Vec<Stop>| Layer::Radial {
        radii: (rx, ry),
        centre: (x, y),
        stops,
    };
    match theme {
        Theme::Oilslick => Some(vec![
            radial(
                0.96,
                0.93,
                0.28,
                0.20,
                vec![
                    stop(0.0, [0, 29, 35], 0.11),
                    stop(0.42, [37, 24, 0], 0.09),
                    stop(1.0, [37, 24, 0], 0.0),
                ],
            ),
            radial(
                1.0,
                0.96,
                0.76,
                0.62,
                vec![
                    stop(0.0, [55, 0, 47], 0.11),
                    stop(0.38, [0, 30, 20], 0.09),
                    stop(0.72, [45, 19, 0], 0.07),
                    stop(1.0, [45, 19, 0], 0.0),
                ],
            ),
            radial(
                0.80,
                0.70,
                0.50,
                0.30,
                vec![
                    stop(0.0, [48, 30, 120], 0.165),
                    stop(0.42, [42, 27, 102], 0.09),
                    stop(1.0, [42, 27, 102], 0.0),
                ],
            ),
        ]),
        Theme::Aberration => Some(vec![
            Layer::Down {
                stops: vec![
                    stop(0.0, [0, 46, 22], 0.06),
                    stop(0.5, [0, 46, 22], 0.0),
                    stop(0.5, [48, 0, 46], 0.0),
                    stop(1.0, [48, 0, 46], 0.06),
                ],
            },
            radial(
                0.78,
                1.30,
                0.96,
                0.50,
                vec![
                    stop(0.0, [0, 26, 68], 0.15),
                    stop(0.45, [0, 34, 52], 0.083),
                    stop(1.0, [0, 34, 52], 0.0),
                ],
            ),
            radial(
                0.78,
                1.30,
                0.04,
                0.50,
                vec![
                    stop(0.0, [92, 26, 0], 0.17),
                    stop(0.45, [58, 32, 0], 0.094),
                    stop(1.0, [58, 32, 0], 0.0),
                ],
            ),
        ]),
        _ => None,
    }
}

/// How many steps each pair of stops is cut into.
const STEPS: usize = 8;

/// `stops` with each alpha times `strength`, every pair cut into [`STEPS`] stops mixed
/// premultiplied, as a browser mixes them: tiny-skia mixes straight between stops, which would
/// shift a pair of unequal alpha by more than a level once the strength is raised. Each is its
/// position and straight RGBA from 0 to 1.
pub fn expanded(stops: &[Stop], strength: f32) -> Vec<(f32, [f32; 4])> {
    let premultiplied = |one: &Stop| {
        let alpha = (one.alpha * strength).clamp(0.0, 1.0);
        let [r, g, b] = one.rgb.map(|c| f32::from(c) / 255.0 * alpha);
        [r, g, b, alpha]
    };
    let straight = |c: [f32; 4]| {
        if c[3] > 0.0 {
            [c[0] / c[3], c[1] / c[3], c[2] / c[3], c[3]]
        } else {
            [0.0; 4]
        }
    };
    let mut out = Vec::new();
    for (at, one) in stops.iter().enumerate() {
        let here = premultiplied(one);
        if let Some(next) = stops.get(at + 1) {
            let there = premultiplied(next);
            for step in 0..STEPS {
                let f = step as f32 / STEPS as f32;
                let mixed = [0, 1, 2, 3].map(|c| here[c] + (there[c] - here[c]) * f);
                // A stop at no alpha keeps its neighbour's colour, so nothing darkens towards it.
                let colour = if mixed[3] > 0.0 {
                    straight(mixed)
                } else {
                    let near = straight(if here[3] > 0.0 { here } else { there });
                    [near[0], near[1], near[2], 0.0]
                };
                out.push((one.at + (next.at - one.at) * f, colour));
            }
        } else {
            let near = straight(here);
            let colour = if here[3] > 0.0 {
                near
            } else {
                out.last()
                    .map(|(_, c)| [c[0], c[1], c[2], 0.0])
                    .unwrap_or([0.0; 4])
            };
            out.push((one.at, colour));
        }
    }
    out
}

/// A keycap's face (`--keycap`): `radial-gradient(75% 75% at 50% 92%, ...)`, lit at its foot,
/// from `--grey-2` (#1c1c1f) to #0e0f11 on the dark themes and #eaebee to #c7c9cf on the light.
pub fn keycap(light: bool) -> Layer {
    let (inner, outer) = if light {
        ([0xea, 0xeb, 0xee], [0xc7, 0xc9, 0xcf])
    } else {
        ([0x1c, 0x1c, 0x1f], [0x0e, 0x0f, 0x11])
    };
    Layer::Radial {
        radii: (0.75, 0.75),
        centre: (0.5, 0.92),
        stops: vec![stop(0.0, inner, 1.0), stop(1.0, outer, 1.0)],
    }
}

/// A keycap's face on a raised surface (the AI chip, a popover): the same ellipse; on the light
/// theme white at the foot to #eceef1 at the edge, lighter than the surfaces it sits on, where
/// `--keycap`'s face is darker than them and reads as pressed in. The dark themes' face is
/// already lighter than its grounds and stays.
pub fn keycap_raised(light: bool) -> Layer {
    if !light {
        return keycap(false);
    }
    Layer::Radial {
        radii: (0.75, 0.75),
        centre: (0.5, 0.92),
        stops: vec![
            stop(0.0, [0xff, 0xff, 0xff], 1.0),
            stop(1.0, [0xec, 0xee, 0xf1], 1.0),
        ],
    }
}

/// The size a keycap's face is drawn at, stretched to each cap: a gradient given in shares of
/// its box is the same gradient at any size.
pub const KEYCAP_FACE: u32 = 64;

/// The stops of one layer as tiny-skia takes them.
fn stops_of(stops: &[Stop], strength: f32) -> Vec<GradientStop> {
    expanded(stops, strength)
        .into_iter()
        .map(|(at, [r, g, b, a])| {
            GradientStop::new(
                at,
                Color::from_rgba(r, g, b, a).unwrap_or(Color::TRANSPARENT),
            )
        })
        .collect()
}

/// `layers` drawn over one another, the stylesheet's last at the bottom, into a picture
/// `width` by `height` pixels, each alpha times `strength`, as a PNG; none when there is nothing
/// to draw.
pub fn wash_png(layers: &[Layer], strength: f32, width: u32, height: u32) -> Option<Vec<u8>> {
    if strength <= 0.0 || layers.is_empty() {
        return None;
    }
    let mut pixmap = Pixmap::new(width.max(1), height.max(1))?;
    let (w, h) = (pixmap.width() as f32, pixmap.height() as f32);
    let area = Rect::from_xywh(0.0, 0.0, w, h)?;
    for layer in layers.iter().rev() {
        let shader = match layer {
            Layer::Radial {
                radii,
                centre,
                stops,
            } => RadialGradient::new(
                Point::from_xy(0.0, 0.0),
                Point::from_xy(0.0, 0.0),
                1.0,
                stops_of(stops, strength),
                SpreadMode::Pad,
                Transform::from_row(
                    radii.0 * w,
                    0.0,
                    0.0,
                    radii.1 * h,
                    centre.0 * w,
                    centre.1 * h,
                ),
            ),
            Layer::Down { stops } => LinearGradient::new(
                Point::from_xy(0.0, 0.0),
                Point::from_xy(0.0, h),
                stops_of(stops, strength),
                SpreadMode::Pad,
                Transform::identity(),
            ),
        }?;
        let paint = Paint {
            shader,
            anti_alias: false,
            ..Paint::default()
        };
        pixmap.fill_rect(area, &paint, Transform::identity(), None);
    }
    pixmap.encode_png().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A wash draws where its layers put colour: Oilslick's violet is strongest high in the
    /// middle, Aberration's warm fringe on the left and its cool one on the right; a strength of
    /// nothing, or a theme with no wash, draws nothing.
    #[test]
    fn a_wash_puts_its_colour_where_its_layers_say() {
        let pixel = |png: &[u8], x: u32, y: u32| {
            let picture = Pixmap::decode_png(png).expect("a PNG");
            let one = picture.pixel(x, y).expect("inside").demultiply();
            [one.red(), one.green(), one.blue(), one.alpha()]
        };
        let oilslick = chroma(Theme::Oilslick).expect("a wash");
        let png = wash_png(&oilslick, 1.0, 200, 100).expect("drawn");
        let high = pixel(&png, 100, 30);
        assert!(
            high[3] > 0 && high[2] > high[1],
            "no violet high in the middle: {high:?}"
        );
        let aberration = chroma(Theme::Aberration).expect("a wash");
        let png = wash_png(&aberration, 1.0, 200, 100).expect("drawn");
        let (left, right) = (pixel(&png, 4, 50), pixel(&png, 195, 50));
        assert!(left[0] > left[2], "the left fringe is not warm: {left:?}");
        assert!(
            right[2] > right[0],
            "the right fringe is not cool: {right:?}"
        );
        assert!(wash_png(&oilslick, 0.0, 200, 100).is_none());
        assert!(chroma(Theme::Frost).is_none() && chroma(Theme::Moss).is_none());
    }
}
