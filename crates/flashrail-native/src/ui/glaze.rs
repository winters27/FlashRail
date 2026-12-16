//! The glaze: the glass a pressable control, a tooltip and a popover are cut from, as v0.4.8's
//! stylesheet draws `.sill-glaze`, `.sill-glaze-control`, `.sill-glaze-card` and `.sill-menu`.
//!
//! A glazed surface is its face (a fill with the light off its top laid over it) and its
//! silhouette outside it, then two layers inside: the rim (light along the edge and a fall of
//! it inwards) and the specular (a highlight hugging the edge). On a card and a popover the rim
//! fades from the top to a quarter at the foot, and the specular is caught across the middle and
//! gone at both ends: in the stylesheet a gradient mask on each layer.
//!
//! GPUI has no mask. A masked layer is drawn as bands across the axis the mask runs along, each
//! a clip of the whole layer at the mask's strength over that band: the same inset shadows,
//! clipped by the GPU to the band (the renderer clips every primitive to its content mask), so
//! a band costs only its own pixels. Enough bands that the step from one to the next is under
//! two levels of eight bits on the strongest layer.
//!
//! CSS gives a shadow's blur as twice the Gaussian's sigma; GPUI's `blur_radius` is the sigma.
//! [`shadow`] takes the stylesheet's numbers and halves the blur.

use gpui_kit::{div, point, prelude::*, px, BoxShadow, Div, Hsla};

/// Which way a layer's mask runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mask {
    /// `linear-gradient(180deg, black, rgba(0, 0, 0, 0.25))`: full along the top, a quarter at
    /// the foot.
    Down,
    /// `linear-gradient(90deg, transparent, black, transparent)`: nothing at either end, full
    /// across the middle.
    Across,
}

/// How strong `mask` is at `at`, a share of the way along it from 0 to 1.
pub fn strength(mask: Mask, at: f32) -> f32 {
    let at = at.clamp(0.0, 1.0);
    match mask {
        Mask::Down => 1.0 - 0.75 * at,
        Mask::Across => 1.0 - (2.0 * at - 1.0).abs(),
    }
}

/// A shadow as the stylesheet writes it: offset, blur and spread in CSS pixels.
pub fn shadow(colour: Hsla, x: f32, y: f32, blur: f32, spread: f32, inset: bool) -> BoxShadow {
    BoxShadow {
        color: colour,
        offset: point(px(x), px(y)),
        blur_radius: px(blur / 2.0),
        spread_radius: px(spread),
        inset,
    }
}

/// The colours one glazed surface is drawn in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Glaze {
    /// A control's face at its top and its foot: its base with the accent's tint mixed in, the
    /// light off its top over that.
    pub control: (Hsla, Hsla),
    /// The AI chip's face while nothing is set up: the accent's fill under the same light.
    pub unset: (Hsla, Hsla),
    /// A tooltip's face: the popover's base with the tint mixed in, the light over it.
    pub card: (Hsla, Hsla),
    /// The AI Chat composer's face: the panel's faint tint with the accent's mixed in, the light
    /// over it, so the card lifts off the pane without becoming a slab on it.
    pub panel: (Hsla, Hsla),
    /// A popover's face: its base lifted, the light over it.
    pub menu: (Hsla, Hsla),
    /// The dark line outside a control: its silhouette.
    pub edge: Hsla,
    /// A control's rim: the light along its top, lit when hovered, the fall inside it, the
    /// bounce along its foot, and the fill the rim layer takes when hovered.
    pub ring: Hsla,
    pub ring_lit: Hsla,
    pub inner: Hsla,
    pub bounce: Hsla,
    pub lift: Hsla,
    /// A control's highlight, lit when hovered, and its softer outer part.
    pub spec: Hsla,
    pub spec_lit: Hsla,
    pub spec_soft: Hsla,
    /// A card's and a popover's rim, its fall inward, and their highlight.
    pub menu_rim: Hsla,
    pub menu_inner: Hsla,
    pub menu_spec: Hsla,
    pub menu_spec_soft: Hsla,
    /// How strongly the rim and the highlight are drawn, on every glazed surface.
    pub opacity: f32,
}

/// A face, its top and its foot, as a fill whose corners are `radius`: flat when they are one
/// colour; otherwise flat bands down it, cut on whole device pixels, one a level of eight bits
/// from the next. GPUI's gradient dithers, which on a face this close to white reads as grain.
pub fn face(colours: (Hsla, Hsla), radius: f32, element: Div) -> Div {
    if colours.0 == colours.1 {
        return element.bg(colours.0);
    }
    element.child(
        gpui_kit::canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let scale = window.scale_factor();
                let radii =
                    gpui_kit::Corners::all(px(radius)).clamp_radii_for_quad_size(bounds.size);
                let (top, bottom) = (f32::from(bounds.top()), f32::from(bounds.bottom()));
                for (near, far, colour) in bands(colours, top, bottom, scale) {
                    let clip = gpui_kit::Bounds::from_corners(
                        gpui_kit::point(bounds.left(), px((near as f32 + 0.01) / scale)),
                        gpui_kit::point(bounds.right(), px((far as f32 - 0.01) / scale)),
                    );
                    window.with_content_mask(
                        Some(gpui_kit::ContentMask { bounds: clip }),
                        |window| {
                            window.paint_quad(gpui_kit::fill(bounds, colour).corner_radii(radii))
                        },
                    );
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full(),
    )
}

/// The flat bands a face from `colours.0` at `from` to `colours.1` at `to` (logical pixels) is
/// drawn in at `scale`: each band's first and last device pixel and its colour, enough of them
/// that no channel steps more than one level from one band to the next.
pub fn bands(colours: (Hsla, Hsla), from: f32, to: f32, scale: f32) -> Vec<(i64, i64, Hsla)> {
    let (a, b) = (colours.0.to_rgb(), colours.1.to_rgb());
    let levels = [a.r - b.r, a.g - b.g, a.b - b.b, a.a - b.a]
        .iter()
        .map(|d| (d.abs() * 255.0).ceil() as usize)
        .max()
        .unwrap_or(0);
    let cut = cuts(from, to, scale, levels + 1);
    let span = (cut[cut.len() - 1] - cut[0]).max(1) as f32;
    cut.windows(2)
        .map(|pair| {
            let middle = ((pair[0] + pair[1]) as f32 / 2.0 - cut[0] as f32) / span;
            (pair[0], pair[1], mixed(colours.0, colours.1, middle))
        })
        .collect()
}

/// How many bands a masked layer is drawn in: the specular's tent runs the mask twice over, so
/// it takes twice the bands for the same step.
pub fn band_count(mask: Mask, length: f32) -> usize {
    let wanted = match mask {
        Mask::Down => 48.0,
        Mask::Across => 96.0,
    };
    // Never thinner than two pixels: the step between them is already under a level there.
    (length / 2.0).clamp(8.0, wanted) as usize
}

/// A layer of `shadows` over the whole of its parent, its corners `radius`, at `opacity`, with
/// `fill` behind the shadows when it has one; masked along `mask` in `count` bands when given.
pub fn layer(
    shadows: Vec<BoxShadow>,
    fill: Option<Hsla>,
    radius: f32,
    opacity: f32,
    mask: Option<(Mask, usize)>,
) -> Div {
    let whole = |element: Div| {
        let element = element.rounded(px(radius)).shadow(shadows.clone());
        match fill {
            Some(fill) => element.bg(fill),
            None => element,
        }
    };
    let over = div().absolute().top_0().left_0().size_full();
    let Some((mask, count)) = mask else {
        return whole(over).opacity(opacity);
    };
    // Painted rather than laid out: a band's clip is widened to whole device pixels on both
    // sides, so bands cut at fractions of a pixel overlap by one and draw that pixel twice
    // (bright dots along a lit edge). Cut here on whole device pixels instead.
    over.child(
        gpui_kit::canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let scale = window.scale_factor();
                let radii =
                    gpui_kit::Corners::all(px(radius)).clamp_radii_for_quad_size(bounds.size);
                let (from, to) = match mask {
                    Mask::Down => (f32::from(bounds.top()), f32::from(bounds.bottom())),
                    Mask::Across => (f32::from(bounds.left()), f32::from(bounds.right())),
                };
                let cuts = cuts(from, to, scale, count);
                for pair in cuts.windows(2) {
                    let (a, b) = (pair[0], pair[1]);
                    // Just inside each edge, so widening to whole pixels lands on the edge.
                    let (near, far) =
                        (px((a as f32 + 0.01) / scale), px((b as f32 - 0.01) / scale));
                    let middle = ((a + b) as f32 / 2.0 / scale - from) / (to - from).max(1.0);
                    let strong = strength(mask, middle) * opacity;
                    let clip = match mask {
                        Mask::Down => gpui_kit::Bounds::from_corners(
                            gpui_kit::point(bounds.left(), near),
                            gpui_kit::point(bounds.right(), far),
                        ),
                        Mask::Across => gpui_kit::Bounds::from_corners(
                            gpui_kit::point(near, bounds.top()),
                            gpui_kit::point(far, bounds.bottom()),
                        ),
                    };
                    let faded: Vec<BoxShadow> = shadows
                        .iter()
                        .map(|one| BoxShadow {
                            color: one.color.opacity(strong),
                            ..one.clone()
                        })
                        .collect();
                    window.with_content_mask(
                        Some(gpui_kit::ContentMask { bounds: clip }),
                        |window| window.paint_inset_shadows(bounds, radii, &faded),
                    );
                }
            },
        )
        .size_full(),
    )
}

/// Where a layer from `from` to `to` (logical pixels) at `scale` is cut into at most `count`
/// bands: whole device pixels, first and last included, each band at least one pixel.
pub fn cuts(from: f32, to: f32, scale: f32, count: usize) -> Vec<i64> {
    let (first, last) = ((from * scale).floor() as i64, (to * scale).ceil() as i64);
    let pixels = (last - first).max(1);
    let count = (count.max(1) as i64).min(pixels);
    (0..=count).map(|at| first + pixels * at / count).collect()
}

impl Glaze {
    /// A control's rim layer: light along its top (lit by `lit`, 0 to 1), a fall inside it, a
    /// bounce along its foot, and the lift under them as the pointer comes.
    pub fn control_rim(&self, radius: f32, lit: f32) -> Div {
        let ring = mixed(self.ring, self.ring_lit, lit);
        layer(
            vec![
                shadow(ring, 0., 1., 0., 0., true),
                shadow(self.inner, 0., 0., 6., 1., true),
                shadow(self.bounce, 0., -0.5, 0., 0., true),
            ],
            Some(self.lift.opacity(lit)),
            radius,
            self.opacity,
            None,
        )
    }

    /// A control's highlight, caught across its middle, lit by `lit`.
    pub fn control_spec(&self, radius: f32, width: f32, lit: f32) -> Div {
        layer(
            vec![
                shadow(mixed(self.spec, self.spec_lit, lit), 0., 0., 2., 1., true),
                shadow(self.spec_soft, 0., 0., 4., 1., true),
            ],
            None,
            radius,
            self.opacity,
            Some((Mask::Across, band_count(Mask::Across, width))),
        )
    }

    /// A card's or a popover's rim: one pixel of the accent on the edge and a soft fall of it
    /// inwards, strongest along the top and a quarter at the foot.
    pub fn menu_rim(&self, radius: f32, height: f32) -> Div {
        layer(
            vec![
                shadow(self.menu_rim, 0., 0., 0., 1., true),
                shadow(self.menu_inner, 0., 0., 8., 1., true),
            ],
            None,
            radius,
            self.opacity,
            Some((Mask::Down, band_count(Mask::Down, height))),
        )
    }

    /// A card's or a popover's highlight, caught across the middle and gone at both ends.
    pub fn menu_spec(&self, radius: f32, width: f32) -> Div {
        layer(
            vec![
                shadow(self.menu_spec, 0., 0., 2., 1., true),
                shadow(self.menu_spec_soft, 0., 0., 4., 1., true),
            ],
            None,
            radius,
            self.opacity,
            Some((Mask::Across, band_count(Mask::Across, width))),
        )
    }
}

/// `from` moved `t` of the way to `to`, channel by channel in straight sRGB.
pub fn mixed(from: Hsla, to: Hsla, t: f32) -> Hsla {
    if t <= 0.0 {
        return from;
    }
    if t >= 1.0 {
        return to;
    }
    let (a, b) = (from.to_rgb(), to.to_rgb());
    let at = |x: f32, y: f32| x + (y - x) * t;
    gpui_kit::Rgba {
        r: at(a.r, b.r),
        g: at(a.g, b.g),
        b: at(a.b, b.b),
        a: at(a.a, b.a),
    }
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rim's mask runs from full at the top to a quarter at the foot, the highlight's from
    /// nothing to full and back; the bands cover the layer once, end to end.
    #[test]
    fn a_masked_layer_is_banded_along_its_mask() {
        assert_eq!(strength(Mask::Down, 0.0), 1.0);
        assert_eq!(strength(Mask::Down, 1.0), 0.25);
        assert_eq!(strength(Mask::Across, 0.0), 0.0);
        assert_eq!(strength(Mask::Across, 0.5), 1.0);
        assert_eq!(strength(Mask::Across, 1.0), 0.0);
        // Cut on whole device pixels at every scale, from the pixel the layer starts in to the
        // one it ends in, each band at least a pixel and none shared: a pixel two bands both
        // drew is twice as bright.
        for (from, to, scale) in [
            (17.3, 417.3, 1.0),
            (17.3, 417.3, 1.25),
            (8.0, 260.0, 1.5),
            (0.0, 3.0, 1.0),
        ] {
            let cut = cuts(from, to, scale, 96);
            assert_eq!(cut[0], (from * scale).floor() as i64);
            assert_eq!(*cut.last().unwrap(), (to * scale).ceil() as i64);
            assert!(cut.windows(2).all(|pair| pair[1] > pair[0]), "{cut:?}");
            assert!(cut.len() - 1 <= 96);
        }
        assert_eq!(cuts(0.0, 3.0, 1.0, 96).len() - 1, 3, "thinner than a pixel");
        // The step between neighbours of 96 bands is under a fortieth of the mask.
        let cut = cuts(0.0, 400.0, 1.0, 96);
        let middles: Vec<f32> = cut
            .windows(2)
            .map(|p| (p[0] + p[1]) as f32 / 800.0)
            .collect();
        for mask in [Mask::Down, Mask::Across] {
            let step = middles
                .windows(2)
                .map(|p| (strength(mask, p[0]) - strength(mask, p[1])).abs())
                .fold(0.0, f32::max);
            assert!(step < 1.0 / 40.0, "{mask:?}: a step of {step}");
        }
        assert_eq!(band_count(Mask::Across, 400.0), 96);
        assert_eq!(band_count(Mask::Down, 250.0), 48);
        assert_eq!(band_count(Mask::Across, 60.0), 30);
    }

    /// A face's light falling down it is cut in flat bands on whole device pixels, end to end,
    /// none more than a level of eight bits from the next, starting and ending near its two
    /// colours.
    #[test]
    fn a_faces_light_is_drawn_in_flat_bands_a_level_apart() {
        let top = gpui_kit::Hsla::from(gpui_kit::rgb(0xfbfbfc));
        let foot = gpui_kit::Hsla::from(gpui_kit::rgb(0xf2f3f4));
        for scale in [1.0, 1.25, 1.5, 1.75] {
            let drawn = bands((top, foot), 10.0, 230.0, scale);
            assert!(drawn.len() >= 9, "{scale}: {} bands", drawn.len());
            assert_eq!(drawn[0].0, (10.0 * scale).floor() as i64);
            assert_eq!(drawn.last().unwrap().1, (230.0 * scale).ceil() as i64);
            assert!(
                drawn.windows(2).all(|p| p[0].1 == p[1].0),
                "{scale}: a gap or an overlap"
            );
            let level = |c: gpui_kit::Hsla| {
                let c = c.to_rgb();
                [c.r, c.g, c.b].map(|v| v * 255.0)
            };
            for pair in drawn.windows(2) {
                let (x, y) = (level(pair[0].2), level(pair[1].2));
                let step = x
                    .iter()
                    .zip(y)
                    .map(|(a, b)| (a - b).abs())
                    .fold(0.0, f32::max);
                assert!(step <= 1.0 + 1e-3, "{scale}: a step of {step} levels");
            }
            let end = |c: gpui_kit::Hsla, to: gpui_kit::Hsla| {
                level(c)
                    .iter()
                    .zip(level(to))
                    .all(|(a, b)| (a - b).abs() <= 1.0)
            };
            assert!(end(drawn[0].2, top) && end(drawn.last().unwrap().2, foot));
        }
    }

    /// The stylesheet's blur is twice GPUI's sigma.
    #[test]
    fn a_shadows_blur_is_the_stylesheets_halved() {
        let drawn = shadow(gpui_kit::black(), 0., 16., 40., -12., false);
        assert_eq!(drawn.blur_radius, px(20.));
        assert_eq!(drawn.spread_radius, px(-12.));
        assert_eq!(drawn.offset, point(px(0.), px(16.)));
    }
}
