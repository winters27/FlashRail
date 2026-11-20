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

use gpui_kit::{div, point, prelude::*, px, relative, BoxShadow, Div, Hsla};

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

/// `count` bands along `mask`: each one's start and length as shares of the layer, and the
/// mask's strength at its middle.
pub fn bands(mask: Mask, count: usize) -> Vec<(f32, f32, f32)> {
    let count = count.max(1);
    let share = 1.0 / count as f32;
    (0..count)
        .map(|at| {
            let start = at as f32 * share;
            (start, share, strength(mask, start + share / 2.0))
        })
        .collect()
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

/// A face, its top and its foot, as a fill: flat when they are one colour.
pub fn face(colours: (Hsla, Hsla), element: Div) -> Div {
    if colours.0 == colours.1 {
        element.bg(colours.0)
    } else {
        element.bg(gpui_kit::linear_gradient(
            180.,
            gpui_kit::linear_color_stop(colours.0, 0.),
            gpui_kit::linear_color_stop(colours.1, 1.),
        ))
    }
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
    let count = count.max(1);
    over.children(
        bands(mask, count)
            .into_iter()
            .enumerate()
            .map(|(at, (start, share, strong))| {
                let band = div().absolute().overflow_hidden().opacity(strong * opacity);
                let inner = div().absolute();
                let shift = -(at as f32);
                let span = count as f32;
                match mask {
                    Mask::Down => band
                        .left_0()
                        .right_0()
                        .top(relative(start))
                        .h(relative(share))
                        .child(whole(
                            inner
                                .left_0()
                                .w_full()
                                .top(relative(shift))
                                .h(relative(span)),
                        )),
                    Mask::Across => band
                        .top_0()
                        .bottom_0()
                        .left(relative(start))
                        .w(relative(share))
                        .child(whole(
                            inner
                                .top_0()
                                .h_full()
                                .left(relative(shift))
                                .w(relative(span)),
                        )),
                }
            }),
    )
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
        for mask in [Mask::Down, Mask::Across] {
            let drawn = bands(mask, 48);
            assert_eq!(drawn.len(), 48);
            let mut reached = 0.0;
            for (start, share, _) in &drawn {
                assert!(
                    (start - reached).abs() < 1e-5,
                    "{mask:?}: a gap or an overlap"
                );
                reached = start + share;
            }
            assert!(
                (reached - 1.0).abs() < 1e-5,
                "{mask:?}: the bands stop at {reached}"
            );
            // The strongest step between neighbours is the mask's slope over one band.
            let step = drawn
                .windows(2)
                .map(|pair| (pair[0].2 - pair[1].2).abs())
                .fold(0.0, f32::max);
            let most = if mask == Mask::Down {
                0.75 / 47.0
            } else {
                2.0 / 47.0
            };
            assert!(step <= most + 1e-5, "{mask:?}: a step of {step}");
        }
        assert_eq!(band_count(Mask::Across, 400.0), 96);
        assert_eq!(band_count(Mask::Down, 250.0), 48);
        assert_eq!(band_count(Mask::Across, 60.0), 30);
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
