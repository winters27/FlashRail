//! Spectral's optical material (brief 2, section 10): the tokens its six layers are drawn from,
//! and where its light falls.
//!
//! 1. **The native backdrop**: Windows' acrylic, its blur of what is behind the window
//!    (`Theme::material`). Windows takes no strength for it ([`BACKDROP_BLUR`]), and lays a
//!    luminosity layer of its own ([`SHEET_OVER_BLACK`], [`SHEET_OVER_WHITE`]).
//! 2. **Smoked glass**: [`Glass`], the page's own fill over that sheet, dense enough to take
//!    the sheet's lift back out of a dark desktop, smooth, with no grain.
//! 3. **Directional light**: [`Light`], soft white falling from the top bevel's head into the
//!    glass ([`spill`]), and a much weaker reflection rising from the bottom bevel
//!    ([`reflection`]).
//! 4. **Grain**: only where that light falls, as strong as the light is there
//!    ([`crate::ui::grain`]).
//! 5. **Bevel and refraction**: one lit run along each bevel, just inside DWM's ring, graphite
//!    to silver to white at its head ([`bevel`]), the white splitting into a small fringe at its
//!    brightest part only ([`fringe`]).
//! 6. **The interface**: drawn over all of it, never under grain or light.
//!
//! Each layer is a few quads and shadows drawn with the frame the launcher draws anyway; none of
//! them asks for a frame, so nothing is drawn at rest.
//!
//! Lengths are logical pixels unless named device pixels; alphas are white's.

/// Layer 2, the smoked glass: its tint, and how opaque it lies over the acrylic sheet. What
/// shows of the desktop is the sheet at `1 - opacity`: so `opacity` sets how dark and how
/// see-through the glass is, and keeps the inks readable over any wallpaper.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Glass {
    pub tint: u32,
    pub opacity: f32,
}

/// Layers 3 to 5's upper light: how much white its spill lays at the bevel's head
/// (`intensity`), where along the top the head is (`position`, 0 the left edge, 1 the right),
/// how far either side of it the light reaches (`spread`) and how far down (`falloff`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Light {
    pub intensity: f32,
    pub position: f32,
    pub spread: f32,
    pub falloff: f32,
}

/// The corners: a row (and the selected slab), a tile, a popover, a key.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Radii {
    pub row: f32,
    pub tile: f32,
    pub popover: f32,
    pub key: f32,
}

/// Every token of the material, one per thing a person might tune.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Material {
    pub glass: Glass,
    pub light: Light,
    /// The bottom bevel's reflection, as a share of the upper light (its spill, its run, its
    /// fringe and its grain).
    pub bottom_reflection: f32,
    /// A grain's side in device pixels, how strong a grain is where the light is strongest,
    /// and how many pixels there carry one.
    pub grain_scale: f32,
    pub grain_intensity: f32,
    pub grain_density: f32,
    /// The fringe's strongest colour, and how far it runs out from the white head either side.
    pub spectral_intensity: f32,
    pub spectral_spread: f32,
    /// The lit run's thickness, in device pixels.
    pub bevel_thickness: f32,
    /// The selected row: white laid over the glass, and its delicate edge.
    pub selected_opacity: f32,
    pub selected_edge: f32,
    pub radii: Radii,
}

/// Layer 1's blur strength: Windows' acrylic (`DWMWA_SYSTEMBACKDROP_TYPE`) takes a kind and no
/// radius, and its composition blur's accent policy a state, flags and a tint, so the blur is
/// fixed.
pub const BACKDROP_BLUR: Option<f32> = None;

/// The acrylic sheet's luma over a black and over a white desktop, read from the display with
/// the launcher active (2026-11-26, build 26300, dark mode): its luminosity layer lifts black
/// to 54 and holds white to 146, and a near-black navy (#0D1220) reads (55, 60, 74).
pub const SHEET_OVER_BLACK: f32 = 54.0;
pub const SHEET_OVER_WHITE: f32 = 146.0;

/// Three strengths of the glass, lightest to darkest. The one drawn ([`GLASS_PICK`]) keeps every
/// ink at 4.5:1 over a white and a black window under the drawn light; at 0.72 the closest are
/// the prompt in `--text-3` and a source in `--text-2` on the selected slab.
pub const GLASS: [Glass; 3] = [
    Glass {
        tint: 0x111113,
        opacity: 0.68,
    },
    Glass {
        tint: 0x0e0e10,
        opacity: 0.72,
    },
    Glass {
        tint: 0x0b0b0d,
        opacity: 0.80,
    },
];

/// Three strengths of the upper light, softest and narrowest to brightest and broadest.
pub const LIGHT: [Light; 3] = [
    Light {
        intensity: 0.05,
        position: 0.5,
        spread: 150.0,
        falloff: 110.0,
    },
    Light {
        intensity: 0.08,
        position: 0.5,
        spread: 200.0,
        falloff: 120.0,
    },
    Light {
        intensity: 0.11,
        position: 0.5,
        spread: 250.0,
        falloff: 135.0,
    },
];

/// The strengths drawn, as Brandon picked them from the shots (D286): the middle glass and the
/// brightest, broadest light. At 0.72 over a quarter of the acrylic shows through the glass, and
/// the light is soft enough to let the desktop read through where it falls.
pub const GLASS_PICK: usize = 1;
pub const LIGHT_PICK: usize = 2;

/// The material with the glass and the light at the strengths `glass` and `light` (0 to 2).
pub const fn material(glass: usize, light: usize) -> Material {
    Material {
        glass: GLASS[glass],
        light: LIGHT[light],
        bottom_reflection: 0.48,
        grain_scale: 1.0,
        grain_intensity: 0.07,
        grain_density: 0.24,
        spectral_intensity: 0.32,
        spectral_spread: 56.0,
        bevel_thickness: 1.0,
        selected_opacity: 0.075,
        selected_edge: 0.06,
        radii: Radii {
            row: crate::ui::launcher::SPECTRAL_ROW_RADIUS,
            tile: crate::ui::launcher::SPECTRAL_TILE_RADIUS,
            popover: crate::ui::launcher::SPECTRAL_MENU_RADIUS,
            key: crate::ui::launcher::KEY_RADIUS,
        },
    }
}

/// Spectral's material as drawn.
pub const MATERIAL: Material = material(GLASS_PICK, LIGHT_PICK);

/// The standard normal's cumulative distribution, by the same rational approximation of `erf`
/// GPUI's shadow shader uses.
fn phi(x: f32) -> f32 {
    let z = x * std::f32::consts::FRAC_1_SQRT_2;
    let a = z.abs();
    let mut t = 1.0 + (0.278393 + (0.230389 + 0.078108 * (a * a)) * a) * a;
    t *= t;
    let erf = z.signum() * (1.0 - 1.0 / (t * t));
    0.5 + 0.5 * erf
}

/// One soft shape of light: a rectangle blurred by `sigma` and drawn in white at `alpha`, which
/// GPUI's shadow is, exactly, for a shadow with square corners and no spread.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Glow {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
    pub sigma: f32,
    pub alpha: f32,
}

impl Glow {
    /// How much white it lays at `x`, `y`: its alpha, by how much of it reaches `x` across and
    /// `y` down (a blurred rectangle is the product of the two).
    pub fn at(&self, x: f32, y: f32) -> f32 {
        self.alpha * self.across(x) * self.down(y)
    }

    /// The share of it that reaches the column `x`.
    pub fn across(&self, x: f32) -> f32 {
        let s = self.sigma.max(0.01);
        phi((x - self.left) / s) - phi((x - self.left - self.width) / s)
    }

    /// The share of it that reaches the row `y`.
    pub fn down(&self, y: f32) -> f32 {
        let s = self.sigma.max(0.01);
        phi((y - self.top) / s) - phi((y - self.top - self.height) / s)
    }
}

/// How much white `glows` lay together at `x`, `y`.
pub fn light_at(glows: &[Glow], x: f32, y: f32) -> f32 {
    glows.iter().map(|glow| glow.at(x, y)).sum()
}

/// The stacked shapes of a spill: each a half-width and a softness as shares of the light's
/// spread and falloff, and its share of the white at the head. The tight first one is the
/// concentrated light just under the head; the wider, softer ones are its broad fall.
const SPILL: [(f32, f32, f32); 3] = [(0.18, 0.16, 0.5), (0.45, 0.35, 0.25), (0.8, 0.55, 0.25)];

/// The shapes of a light whose head is at `head` across and `edge` down (the window's top or
/// bottom), falling `down` (1 into the window from the top, -1 up from the bottom), with `light`
/// and `intensity` white at the head.
fn glows(light: Light, intensity: f32, head: f32, edge: f32, down: f32) -> Vec<Glow> {
    let shapes: Vec<Glow> = SPILL
        .iter()
        .map(|&(half, soft, _)| {
            let sigma = light.falloff * soft;
            let width = 2.0 * light.spread * half;
            // Its foot one pixel inside the edge (GPUI passes over a shadow whose own rectangle
            // is wholly outside the window), the rest far beyond it, so only its soft fall
            // shows inside the window.
            let height = 4.0 * sigma + 40.0;
            let near = edge + down;
            let top = if down > 0.0 { near - height } else { near };
            Glow {
                left: head - width / 2.0,
                top,
                width,
                height,
                sigma,
                alpha: 1.0,
            }
        })
        .collect();
    // Each its share of the white at the head.
    shapes
        .into_iter()
        .zip(SPILL)
        .map(|(glow, (_, _, share))| Glow {
            alpha: intensity * share / glow.at(head, edge).max(1e-4),
            ..glow
        })
        .collect()
}

/// The upper light's spill in a window `width` across: soft white falling from the top bevel's
/// head into the glass, at the light's intensity there.
pub fn spill(m: &Material, width: f32) -> Vec<Glow> {
    let head = m.light.position * width;
    glows(m.light, m.light.intensity, head, 0.0, 1.0)
}

/// The bottom bevel's reflection in a window `width` by `height`: the upper light's shapes,
/// narrower and shorter, rising from the bottom edge at [`Material::bottom_reflection`] of its
/// white.
pub fn reflection(m: &Material, width: f32, height: f32) -> Vec<Glow> {
    let light = Light {
        spread: m.light.spread * 0.75,
        falloff: m.light.falloff * 0.22,
        ..m.light
    };
    let head = m.light.position * width;
    glows(
        light,
        m.light.intensity * m.bottom_reflection,
        head,
        height,
        -1.0,
    )
}

/// A horizontal run of light along a bevel: from `left`, `width` across, white falling from
/// `from` to `to` (alphas), or a colour of the fringe's (`colour`, an index into
/// `Spectral::fringe`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Run {
    pub left: f32,
    pub width: f32,
    pub from: f32,
    pub to: f32,
    pub colour: Option<usize>,
    /// Which pixel row of the bevel, in device pixels inward from DWM's ring: 0 the lit run,
    /// 1 and 2 the fringe's rows under it.
    pub row: u32,
}

/// The lit run's stops either side of its head, as shares of the light's spread, and its white
/// there as a share of its peak: white at the head, silver, then graphite into the ring.
const BEVEL: [(f32, f32); 4] = [(0.0, 1.0), (0.14, 0.92), (0.42, 0.38), (1.0, 0.0)];

/// How white the run is at its head for a light of `intensity`: full from the middle strength.
fn bevel_peak(intensity: f32) -> f32 {
    (0.55 + 5.0 * intensity).min(1.0)
}

/// The runs between `stops` (offsets from the head and their alphas) mirrored either side of
/// `head`, at `peak`, cut to the window's `width`.
fn mirrored(stops: &[(f32, f32)], head: f32, spread: f32, peak: f32, width: f32) -> Vec<Run> {
    let mut runs = Vec::new();
    for pair in stops.windows(2) {
        let ((near, near_alpha), (far, far_alpha)) = (pair[0], pair[1]);
        for side in [-1.0f32, 1.0] {
            let (a, b) = (head + side * near * spread, head + side * far * spread);
            let (left, right, from, to) = if side < 0.0 {
                (b, a, far_alpha, near_alpha)
            } else {
                (a, b, near_alpha, far_alpha)
            };
            if let Some(run) = cut(left, right, from * peak, to * peak, width) {
                runs.push(run);
            }
        }
    }
    runs
}

/// A run from `left` to `right` falling from `from` to `to`, cut to the window's `width` with
/// its alphas taken where it is cut; none if nothing of it is inside.
fn cut(left: f32, right: f32, from: f32, to: f32, width: f32) -> Option<Run> {
    let (l, r) = (left.max(0.0), right.min(width));
    if r - l < 0.5 {
        return None;
    }
    let along = |x: f32| from + (to - from) * (x - left) / (right - left);
    Some(Run {
        left: l,
        width: r - l,
        from: along(l),
        to: along(r),
        colour: None,
        row: 0,
    })
}

/// The upper bevel's lit run (`share` 1) or the bottom's reflection of it (`share` the
/// reflection's), in a window `width` across.
pub fn bevel(m: &Material, width: f32, share: f32) -> Vec<Run> {
    let spread = m.light.spread * if share < 1.0 { REFLECTED_SPREAD } else { 1.0 };
    mirrored(
        &BEVEL,
        m.light.position * width,
        spread,
        bevel_peak(m.light.intensity) * share,
        width,
    )
}

/// The fringe's colours on each side of the head, nearest row first: cyan and violet out to the
/// left, amber and magenta to the right (`Spectral::fringe`'s order: cyan, violet, magenta,
/// amber, warm red).
const FRINGE: [(usize, usize, u32, f32); 2] = [(0, 3, 1, 1.0), (1, 2, 2, 0.6)];

/// The white under the head in the fringe's first row, as a share of the run's peak: above the
/// fringe's strongest colour, so white stays the dominant light where it splits.
const CORE_WHITE: f32 = 0.4;

/// The white head splitting at its brightest part: under the run's white core, a short cyan
/// run out to the left and an amber one to the right, and under those violet and magenta at a
/// little more than half their strength, each rising over the fringe's spread to its colour
/// beside the core and fading into it. At `strength` of [`Material::spectral_intensity`], in a
/// window `width` across.
pub fn fringe(m: &Material, width: f32, strength: f32) -> Vec<Run> {
    let head = m.light.position * width;
    let core = BEVEL[1].0 * m.light.spread;
    let reach = m.spectral_spread;
    let k = m.spectral_intensity * strength;
    let mut runs = Vec::new();
    // White under the head itself, so the colours split from white at its edges rather than
    // leaving a dark notch between them; at the strength the colours take, it scales with them.
    let white = CORE_WHITE * bevel_peak(m.light.intensity) * strength;
    for (left, right, from, to) in [
        (head - core - reach / 3.0, head, 0.0, white),
        (head, head + core + reach / 3.0, white, 0.0),
    ] {
        if let Some(mut run) = cut(left, right, from, to, width) {
            run.row = 1;
            runs.push(run);
        }
    }
    for (left_colour, right_colour, row, share) in FRINGE {
        let out = if row == 1 { 0.0 } else { 0.25 * reach };
        let alpha = k * share;
        for (side, colour) in [(-1.0f32, left_colour), (1.0, right_colour)] {
            // Out from the core: rising over the spread, then into the core over a third of it.
            let inner = head + side * (core + out);
            let outer = inner + side * reach;
            let into = inner - side * reach / 3.0;
            for (a, b, from, to) in [(outer, inner, 0.0, alpha), (inner, into, alpha, 0.0)] {
                let (left, right, from, to) = if a < b {
                    (a, b, from, to)
                } else {
                    (b, a, to, from)
                };
                if let Some(mut run) = cut(left, right, from, to, width) {
                    run.colour = Some(colour);
                    run.row = row;
                    runs.push(run);
                }
            }
        }
    }
    runs
}

/// The bottom bevel's reflection of the fringe: the same white and colours in the same rows
/// (counted up from the bottom run), at [`Material::bottom_reflection`] of the top's strength, so
/// both bevels read as one light.
pub fn reflected_fringe(m: &Material, width: f32, strength: f32) -> Vec<Run> {
    // Split where the bottom run's own head is: its spread is the shorter one `bevel` gives it.
    let lower = Material {
        light: Light {
            spread: m.light.spread * REFLECTED_SPREAD,
            ..m.light
        },
        ..*m
    };
    fringe(&lower, width, strength * m.bottom_reflection)
}

/// How long the bottom run is, as a share of the top's.
const REFLECTED_SPREAD: f32 = 0.7;

#[cfg(test)]
mod tests {
    use super::*;

    /// The spill lays the light's intensity at the bevel's head and falls away from it: down
    /// into the glass, and either side along the top; by twice its falloff down and its spread
    /// past either side there is next to nothing. The bottom's reflection is the weaker one,
    /// rising from the bottom edge and gone a short way up.
    #[test]
    fn the_light_falls_from_the_bevels_head_and_its_reflection_is_weaker() {
        let m = MATERIAL;
        let (width, height) = (750.0, 475.0);
        let top = spill(&m, width);
        let head = m.light.position * width;
        let at_head = light_at(&top, head, 0.0);
        assert!(
            (at_head - m.light.intensity).abs() < 1e-3,
            "{at_head} at the head"
        );
        let down: Vec<f32> = [0.0, 20.0, 60.0, 120.0, 240.0]
            .iter()
            .map(|y| light_at(&top, head, *y))
            .collect();
        assert!(
            down.windows(2).all(|w| w[1] < w[0]),
            "not falling down: {down:?}"
        );
        assert!(down[4] < 0.002, "still lit two falloffs down: {down:?}");
        let across: Vec<f32> = [0.0, 60.0, 150.0, 300.0]
            .iter()
            .map(|dx| light_at(&top, head + dx, 0.0))
            .collect();
        assert!(
            across.windows(2).all(|w| w[1] < w[0]),
            "not falling across: {across:?}"
        );
        assert!(
            across[3] < 0.15 * at_head,
            "lit past its spread: {across:?}"
        );
        let symmetric = light_at(&top, head - 90.0, 30.0) - light_at(&top, head + 90.0, 30.0);
        assert!(symmetric.abs() < 1e-5);
        let bottom = reflection(&m, width, height);
        let foot = light_at(&bottom, head, height);
        assert!(
            (foot - m.light.intensity * m.bottom_reflection).abs() < 1e-3,
            "{foot}"
        );
        // Clearly there, and still well under the upper light (D287): about half of it.
        assert!(
            foot >= 0.45 * at_head,
            "the reflection is too faint to read: {foot} against {at_head}"
        );
        assert!(
            foot <= 0.5 * at_head,
            "the reflection is not the weaker light"
        );
        assert!(
            light_at(&bottom, head, height - 40.0) < 0.1 * foot,
            "reflection reaches far up"
        );
        assert!(
            light_at(&top, head, height) < 1e-4,
            "the upper light reaches the bottom"
        );
    }

    /// The lit run is white at its head, silver, then graphite to nothing at its spread's ends,
    /// cut to the window and joined without a step; the bottom's is shorter and weaker.
    #[test]
    fn the_bevel_runs_graphite_to_silver_to_white_at_its_head() {
        let m = MATERIAL;
        let width = 750.0;
        let mut runs = bevel(&m, width, 1.0);
        runs.sort_by(|a, b| a.left.total_cmp(&b.left));
        for pair in runs.windows(2) {
            assert!(
                (pair[0].left + pair[0].width - pair[1].left).abs() < 1e-3,
                "{pair:?}"
            );
            assert!(
                (pair[0].to - pair[1].from).abs() < 1e-4,
                "a step in the run: {pair:?}"
            );
        }
        let head = m.light.position * width;
        let start = runs.first().expect("a run");
        let end = runs.last().expect("a run");
        assert!((start.left - (head - m.light.spread)).abs() < 1e-3);
        assert!(start.from == 0.0 && end.to == 0.0, "the run ends lit");
        let peak = runs.iter().map(|r| r.from.max(r.to)).fold(0.0, f32::max);
        assert_eq!(peak, bevel_peak(m.light.intensity));
        assert!(runs.iter().all(|r| r.colour.is_none() && r.row == 0));
        let lower = bevel(&m, width, m.bottom_reflection);
        let lower_peak = lower.iter().map(|r| r.from.max(r.to)).fold(0.0, f32::max);
        assert!((lower_peak - peak * m.bottom_reflection).abs() < 1e-4);
        let span = |runs: &[Run]| {
            runs.iter().map(|r| r.left + r.width).fold(0.0, f32::max)
                - runs.iter().map(|r| r.left).fold(width, f32::min)
        };
        assert!(
            span(&lower) < span(&runs),
            "the reflection's run is not the shorter"
        );
        // At the window's edge a head placed near it is cut, never drawn outside.
        let edge = Material {
            light: Light {
                position: 0.05,
                ..m.light
            },
            ..m
        };
        assert!(bevel(&edge, width, 1.0).iter().all(|r| r.left >= 0.0));
    }

    /// The fringe is small and only at the head: four colours in the rows under the run, none
    /// past the core's edge plus its spread, its strongest colour the token's, far under the
    /// white; white under the head itself in the first row, at least as bright there as either
    /// colour, so no dark notch parts them; nothing at strength 0.
    #[test]
    fn the_fringe_lies_only_at_the_heads_brightest_part() {
        let m = MATERIAL;
        let width = 750.0;
        let runs = fringe(&m, width, 1.0);
        let head = m.light.position * width;
        let core = BEVEL[1].0 * m.light.spread;
        let reach = core + 0.25 * m.spectral_spread + m.spectral_spread;
        for run in &runs {
            assert!((1..=2).contains(&run.row), "{run:?}");
            assert!(run.left >= head - reach - 1e-3 && run.left + run.width <= head + reach + 1e-3);
        }
        let coloured: Vec<&Run> = runs.iter().filter(|r| r.colour.is_some()).collect();
        let mut colours: Vec<usize> = coloured.iter().filter_map(|r| r.colour).collect();
        colours.sort();
        colours.dedup();
        assert_eq!(colours, [0, 1, 2, 3], "cyan, violet, magenta and amber");
        let strongest = coloured
            .iter()
            .map(|r| r.from.max(r.to))
            .fold(0.0, f32::max);
        assert!(
            (strongest - m.spectral_intensity).abs() < 1e-5,
            "{strongest}"
        );
        assert!(
            strongest < 0.5 * bevel_peak(m.light.intensity),
            "the colour outshines the white"
        );
        // Under the head, row 1 is white, as bright as the colours beside it.
        let white_at = |x: f32| {
            runs.iter()
                .filter(|r| r.colour.is_none() && r.row == 1)
                .filter(|r| (r.left..=r.left + r.width).contains(&x))
                .map(|r| r.from + (r.to - r.from) * (x - r.left) / r.width)
                .fold(0.0, f32::max)
        };
        assert!(
            white_at(head) >= strongest,
            "a dark notch under the head: {}",
            white_at(head)
        );
        assert!(white_at(head + 0.5 * core) > 0.0 && white_at(head - 0.5 * core) > 0.0);
        let lit: f32 = coloured.iter().map(|r| r.width).sum::<f32>() / 2.0;
        assert!(lit < 0.25 * width, "the fringe runs {lit} px of the top");
        assert!(fringe(&m, width, 0.0)
            .iter()
            .all(|r| r.from == 0.0 && r.to == 0.0));
    }

    /// The bottom bevel reflects the same spectral light, much weaker: the same four colours and
    /// white under its head in the same rows, at the reflection's share of the top's strength,
    /// split at the bottom run's own head and inside its shorter run (D286).
    #[test]
    fn the_bottom_bevel_reflects_the_same_spectral_light_much_weaker() {
        let m = MATERIAL;
        let width = 750.0;
        let top = fringe(&m, width, 1.0);
        let bottom = reflected_fringe(&m, width, 1.0);
        let colours = |runs: &[Run]| {
            let mut c: Vec<usize> = runs.iter().filter_map(|r| r.colour).collect();
            c.sort();
            c.dedup();
            c
        };
        assert_eq!(
            colours(&bottom),
            colours(&top),
            "the reflection lost a colour"
        );
        assert!(
            bottom.iter().any(|r| r.colour.is_none() && r.row == 1),
            "no white at its head"
        );
        let strongest = |runs: &[Run]| {
            runs.iter()
                .filter(|r| r.colour.is_some())
                .map(|r| r.from.max(r.to))
                .fold(0.0, f32::max)
        };
        let share = strongest(&bottom) / strongest(&top);
        assert!(
            (share - m.bottom_reflection).abs() < 1e-4,
            "the reflection at {share} of the top"
        );
        let run = bevel(&m, width, m.bottom_reflection);
        let (start, end) = (
            run.iter().map(|r| r.left).fold(width, f32::min),
            run.iter().map(|r| r.left + r.width).fold(0.0, f32::max),
        );
        for r in &bottom {
            assert!(
                r.left >= start - 1e-3 && r.left + r.width <= end + 1e-3,
                "{r:?} past the run"
            );
        }
    }

    /// Away from the light the glass is the glass: nothing of the upper light reaches the list's
    /// left side or anywhere a little more than twice its falloff down (D286: the light must
    /// not raise the surface's brightness).
    #[test]
    fn the_glass_away_from_the_light_takes_none_of_it() {
        let m = MATERIAL;
        let top = spill(&m, 750.0);
        for (x, y) in [(40.0, 160.0), (40.0, 400.0), (375.0, 300.0), (720.0, 200.0)] {
            let lit = light_at(&top, x, y);
            assert!(lit < 1.0 / 255.0, "the light lays {lit} at ({x}, {y})");
        }
    }
}
