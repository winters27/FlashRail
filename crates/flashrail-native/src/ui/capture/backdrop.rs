//! Capture overlay backdrop and Spectral Monochrome look engine.
//!
//! Includes [`Backdrop`] (incremental 55%-dimmed selection backdrop built with
//! [`crate::ui::capture::pixels::dim::dim_row`]) and [`look`]: Spectral tokens,
//! optical lighting, procedural grain, CPU box sprites, blur glass
//! (`O(N)` 3-pass `box_pass`, `sigma=12`, `0.15` chroma, `#1E1E22` 0.86 overlay),
//! anti-aliased line icons, and Spectral widgets.

use crate::ui::capture::pixels::dim;

/// Selection rectangle in frame space, `(x0, y0, x1, y1)`, exclusive end.
pub type SelRect = (i32, i32, i32, i32);

#[derive(Default)]
pub struct Backdrop {
    key: Option<(usize, usize, (i32, i32))>,
    composed: Vec<u32>,
    shown: Option<SelRect>,
}

/// Captured desktop frame sampled by [`Backdrop`] in RGBA8 order.
pub struct Shot<'a> {
    pub rgba: &'a [u8],
    pub width: usize,
    pub height: usize,
    pub offset: (i32, i32),
}

impl Shot<'_> {
    fn row_span(&self, y: usize, win_w: usize) -> Option<(usize, usize, usize)> {
        let sy = y as i64 + self.offset.1 as i64;
        if sy < 0 || sy >= self.height as i64 {
            return None;
        }
        let ox = self.offset.0 as i64;
        let a = (-ox).clamp(0, win_w as i64) as usize;
        let b = (self.width as i64 - ox).clamp(0, win_w as i64) as usize;
        if a >= b {
            return None;
        }
        let src = (sy as usize * self.width + (a as i64 + ox) as usize) * 4;
        Some((a, b, src))
    }
}

#[inline]
fn pack(px: &[u8]) -> u32 {
    ((px[0] as u32) << 16) | ((px[1] as u32) << 8) | px[2] as u32
}

impl Backdrop {
    pub fn ready(dimmed: Vec<u32>, w: usize, h: usize) -> Backdrop {
        if dimmed.len() != w * h {
            return Backdrop::default();
        }
        Backdrop {
            key: Some((w, h, (0, 0))),
            composed: dimmed,
            shown: None,
        }
    }

    pub fn invalidate(&mut self) {
        self.key = None;
    }

    pub fn frame(
        &mut self,
        win_w: usize,
        win_h: usize,
        shot: &Shot,
        sel: Option<SelRect>,
    ) -> &[u32] {
        let key = (win_w, win_h, shot.offset);
        let sel = sel.and_then(|r| clamp(r, win_w, win_h));
        if self.key != Some(key) || self.composed.len() != win_w * win_h {
            self.build(win_w, win_h, shot);
            self.key = Some(key);
            self.shown = None;
            if let Some(r) = sel {
                self.paint_bright(win_w, shot, r);
            }
            self.shown = sel;
        } else if self.shown != sel {
            if let Some(old) = self.shown {
                self.restore(win_w, shot, old, sel);
            }
            if let Some(r) = sel {
                self.paint_bright(win_w, shot, r);
            }
            self.shown = sel;
        }
        &self.composed
    }

    fn build(&mut self, win_w: usize, win_h: usize, shot: &Shot) {
        self.composed = Vec::new();
        self.composed = vec![0; win_w * win_h];
        for y in 0..win_h {
            self.dim_span(win_w, shot, y, 0, win_w);
        }
    }

    fn dim_span(&mut self, win_w: usize, shot: &Shot, y: usize, x0: usize, x1: usize) {
        let out = &mut self.composed[y * win_w + x0..y * win_w + x1];
        let Some((a0, b0, src)) = shot.row_span(y, win_w) else {
            return out.fill(0);
        };
        let (a, b) = (a0.clamp(x0, x1), b0.clamp(x0, x1));
        out[..a - x0].fill(0);
        out[b - x0..].fill(0);
        if a >= b {
            return;
        }
        let start = src + (a - a0) * 4;
        dim::dim_row(
            &mut out[a - x0..b - x0],
            &shot.rgba[start..start + (b - a) * 4],
        );
    }

    fn restore(&mut self, win_w: usize, shot: &Shot, old: SelRect, keep: Option<SelRect>) {
        let (x0, y0, x1, y1) = old;
        for y in y0..y1 {
            let spans: [(i32, i32); 2] = match keep {
                Some((kx0, ky0, kx1, ky1)) if y >= ky0 && y < ky1 => {
                    [(x0, x1.min(kx0).max(x0)), (x0.max(kx1).min(x1), x1)]
                }
                _ => [(x0, x1), (x1, x1)],
            };
            for (a, b) in spans {
                if a < b {
                    self.dim_span(win_w, shot, y as usize, a as usize, b as usize);
                }
            }
        }
    }

    fn paint_bright(&mut self, win_w: usize, shot: &Shot, r: SelRect) {
        let (x0, y0, x1, y1) = r;
        for y in y0 as usize..y1 as usize {
            let row = y * win_w;
            let out = &mut self.composed[row + x0 as usize..row + x1 as usize];
            out.fill(0);
            let Some((a0, b0, src)) = shot.row_span(y, win_w) else {
                continue;
            };
            let (a, b) = (a0.max(x0 as usize), b0.min(x1 as usize));
            if a < b {
                let start = src + (a - a0) * 4;
                let px = &shot.rgba[start..start + (b - a) * 4];
                let dst = &mut out[a - x0 as usize..b - x0 as usize];
                for (d, p) in dst.iter_mut().zip(px.chunks_exact(4)) {
                    *d = pack(p);
                }
            }
        }
    }
}

fn clamp(r: SelRect, w: usize, h: usize) -> Option<SelRect> {
    let (x0, y0, x1, y1) = r;
    let c = (
        x0.clamp(0, w as i32),
        y0.clamp(0, h as i32),
        x1.clamp(0, w as i32),
        y1.clamp(0, h as i32),
    );
    (c.0 < c.2 && c.1 < c.3).then_some(c)
}

/// Spectral Monochrome look tokens, lighting, glass blur, sprites, icons, and widgets.
#[allow(dead_code)]
pub mod look {
    use std::sync::atomic::{AtomicU8, Ordering};

    use flashrail_core::display_map::to_device_rect;

    use crate::ui::capture::pixels::{mix, on_device, PixelWriter};

    pub mod spectral {
        pub const CANVAS: u32 = 0x09090B;
        pub const SURFACE: u32 = 0x111113;
        pub const ELEVATED: u32 = 0x19191C;
        pub const SELECTED: u32 = 0x242427;
        pub const BORDER: u32 = 0x2D2D31;
        pub const EDGE_LIT: u32 = 0x3A3A3F;
        pub const HEADING: u32 = 0x909096;
        pub const LEGEND: u32 = 0xC4C4CA;
        pub const LIGHT_WHITE: u32 = 0xFFFFFF;
        pub const BUTTON_HOVER: u32 = 0x2A2A2E;
        pub const TEXT: u32 = 0xF2F2F4;
        pub const TEXT_2: u32 = 0xA8A8AE;
        pub const INFO_TEXT: u32 = 0xD8D8DC;
        pub const DANGER: u32 = 0xEF4444;
        pub const DANGER_TEXT: u32 = 0xFCA5A5;
        pub const FRINGE: [u32; 5] = [0x7FE7FF, 0xB79CFF, 0xFF7AD9, 0xFFC46B, 0xFF7A66];

        pub mod radius {
            pub const ROW: f32 = 6.0;
            pub const TILE: f32 = 6.0;
            pub const POPOVER: f32 = 10.0;
            pub const KEY: f32 = 4.0;
        }

        #[derive(Clone, Copy, Debug, PartialEq)]
        pub struct Glass {
            pub tint: u32,
            pub opacity: f32,
        }

        #[derive(Clone, Copy, Debug, PartialEq)]
        pub struct Light {
            pub intensity: f32,
            pub position: f32,
            pub spread: f32,
            pub falloff: f32,
        }

        #[derive(Clone, Copy, Debug, PartialEq)]
        pub struct Radii {
            pub row: f32,
            pub tile: f32,
            pub popover: f32,
            pub key: f32,
        }

        #[derive(Clone, Copy, Debug, PartialEq)]
        pub struct Material {
            pub glass: Glass,
            pub light: Light,
            pub bottom_reflection: f32,
            pub grain_scale: f32,
            pub grain_intensity: f32,
            pub grain_density: f32,
            pub spectral_intensity: f32,
            pub spectral_spread: f32,
            pub bevel_thickness: f32,
            pub selected_opacity: f32,
            pub selected_edge: f32,
            pub radii: Radii,
        }

        pub const GLASS: [Glass; 3] = [
            Glass {
                tint: 0x111113,
                opacity: 0.86,
            },
            Glass {
                tint: 0x0e0e10,
                opacity: 0.90,
            },
            Glass {
                tint: 0x0b0b0d,
                opacity: 0.94,
            },
        ];

        pub const LIGHT: [Light; 3] = [
            Light {
                intensity: 0.07,
                position: 0.5,
                spread: 150.0,
                falloff: 110.0,
            },
            Light {
                intensity: 0.11,
                position: 0.5,
                spread: 200.0,
                falloff: 120.0,
            },
            Light {
                intensity: 0.17,
                position: 0.5,
                spread: 250.0,
                falloff: 135.0,
            },
        ];

        pub const GLASS_PICK: usize = 1;
        pub const LIGHT_PICK: usize = 2;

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
                    row: radius::ROW,
                    tile: radius::TILE,
                    popover: radius::POPOVER,
                    key: radius::KEY,
                },
            }
        }

        pub const MATERIAL: Material = material(GLASS_PICK, LIGHT_PICK);

        pub mod snap {
            use super::Glass;

            pub const GLASS_OPACITY: f32 = 0.90;
            pub const SECONDARY: Glass = Glass {
                tint: 0x111113,
                opacity: GLASS_OPACITY,
            };
            pub const OVERLAY_TINT: u32 = 0x1E1E22;
            pub const OVERLAY: Glass = Glass {
                tint: OVERLAY_TINT,
                opacity: 0.86,
            };
            pub const OVERLAY_CHROMA: f32 = 0.15;
            pub const BLACK: Glass = Glass {
                tint: 0x060607,
                opacity: 0.96,
            };
            pub const BLACK_ELEVATED: u32 = 0x0e0e10;
            pub const BLACK_SELECTED: u32 = 0x19191c;
            pub const BLACK_BORDER: u32 = 0x232326;
            pub const HINT: u32 = 0x84848a;
            pub const STEP_IDLE: u32 = 0x7a7a80;
            pub const DISABLED: u32 = 0x4a4a50;
            pub const TOOL_PICKED: f32 = 0.14;
            pub const ROW_HOVER: f32 = 0.075;
            pub const NAV_HOVER: f32 = 0.045;
            pub const TOOL_HOVER: f32 = 0.06;
            pub const CHIP_RING: f32 = 0.10;
            pub const CHIP_IDLE: u32 = 0x1f1f22;
            pub const CHIP_HOVER: u32 = 0x28282c;
            pub const PANEL_CHIP_IDLE: u32 = 0x252528;
            pub const PANEL_CHIP_HOVER: u32 = 0x2f2f33;
            pub const CHIP_PICKED: u32 = 0x46464a;
            pub const KEY_FACE: u32 = 0x232327;
            pub const MENU_EDGE: f32 = 0.10;
            pub const BAR_EDGE: f32 = 0.07;
            pub const DWM_CORNER: f32 = 8.0;
            pub const DROP_ALPHA: f32 = 0.55;
            pub const DROP_BLUR: f32 = 50.0;
            pub const DROP_Y: i32 = 18;
            pub const REC_RED: u32 = super::DANGER;
            pub const REC_PAUSED: u32 = super::HEADING;
            pub const REC_SOUND: u32 = super::TEXT_2;
            pub const BASE_TINT: u32 = super::CANVAS;
            pub const SECONDARY_TINT: u32 = 0x141416;
            pub const WINDOW_OPACITY: f32 = 0.88;
            pub const WINDOW_GLASS: Glass = Glass {
                tint: BASE_TINT,
                opacity: WINDOW_OPACITY,
            };
            pub const WINDOW_BACKDROP: super::super::glass::Backdrop =
                super::super::glass::Backdrop::Blur;
            pub const GROUP_OPACITY: f32 = 0.94;
            pub const GROUP: u32 = 0x1D1D20;
            pub const GROUP_LIFT: f32 = 0.012;
            pub const GROUP_SINK: f32 = 0.004;
            pub const GROUP_RING: (f32, f32) = (0.045, 0.11);
            pub const INTERACTIVE: u32 = 0x29292D;
            pub const INTERACTIVE_HOVER: u32 = 0x323236;
            pub const CONTROL_RING: (f32, f32) = (0.04, 0.09);
            pub const DISABLED_TEXT: u32 = 0x68686E;
            pub const TRACK_RING: (u32, u32) = (super::BORDER, 0x1E1E21);
            pub const TRACK_SHADOW: (i32, f32, f32) = (1, 2.0, 0.45);
            pub const SEGMENT: (u32, u32) = (0x404045, 0x36363B);
            pub const SEGMENT_RING: (f32, f32) = (0.05, 0.16);
            pub const SWITCH_ON: u32 = 0x56565C;
            pub const NAV_PICKED: (f32, f32) = (0.085, 0.065);
            pub const NAV_PICKED_TOP: f32 = 0.09;
            pub const POPOVER_BLUR: f32 = 12.0;
            pub const POPOVER_TINT: f32 = 0.92;
            pub const POPOVER_RING: (f32, f32) = (0.07, 0.12);
            pub const POPOVER_SHADOW: (i32, f32, f32) = (12, 24.0, 0.40);
            pub const PRIMARY_LIGHT: f32 = 0.20;
            pub const PRIMARY_GRAIN: f32 = 0.16;
            pub const PRIMARY_GRAIN_DENSITY: f32 = 0.34;
            pub const WHITE_FRINGE: (f32, f32, f32) = (0.55, 0.6, 1.2);
            pub const ONBOARDING_GRAIN: f32 = 0.16;
            pub const ONBOARDING_GRAIN_DENSITY: f32 = 0.9;
            pub const PRIMARY_REFLECTION: f32 = 0.24;
            pub const LOWER_RUN: f32 = 1.5;

            pub mod radius {
                pub const CONTROL: f32 = 6.0;
                pub const SEGMENT: f32 = 3.0;
            }
        }
    }

    pub mod material {
        pub use super::spectral::{Light, Material};

        fn phi(x: f32) -> f32 {
            let z = x * std::f32::consts::FRAC_1_SQRT_2;
            let a = z.abs();
            let mut t = 1.0 + (0.278393 + (0.230389 + 0.078108 * (a * a)) * a) * a;
            t *= t;
            let erf = z.signum() * (1.0 - 1.0 / (t * t));
            0.5 + 0.5 * erf
        }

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
            pub fn at(&self, x: f32, y: f32) -> f32 {
                self.alpha * self.across(x) * self.down(y)
            }

            pub fn across(&self, x: f32) -> f32 {
                let s = self.sigma.max(0.01);
                phi((x - self.left) / s) - phi((x - self.left - self.width) / s)
            }

            pub fn down(&self, y: f32) -> f32 {
                let s = self.sigma.max(0.01);
                phi((y - self.top) / s) - phi((y - self.top - self.height) / s)
            }
        }

        pub fn light_at(glows: &[Glow], x: f32, y: f32) -> f32 {
            glows.iter().map(|glow| glow.at(x, y)).sum()
        }

        const SPILL: [(f32, f32, f32); 3] =
            [(0.18, 0.16, 0.5), (0.45, 0.35, 0.25), (0.8, 0.55, 0.25)];

        fn glows(light: Light, intensity: f32, head: f32, edge: f32, down: f32) -> Vec<Glow> {
            SPILL
                .iter()
                .map(|&(half, soft, share)| {
                    let sigma = light.falloff * soft;
                    let width = 2.0 * light.spread * half;
                    let height = 4.0 * sigma + 40.0;
                    let near = edge + down;
                    let top = if down > 0.0 { near - height } else { near };
                    let glow = Glow {
                        left: head - width / 2.0,
                        top,
                        width,
                        height,
                        sigma,
                        alpha: 1.0,
                    };
                    Glow {
                        alpha: intensity * share / glow.at(head, edge).max(1e-4),
                        ..glow
                    }
                })
                .collect()
        }

        pub fn spill(m: &Material, width: f32) -> Vec<Glow> {
            glows(
                m.light,
                m.light.intensity,
                m.light.position * width,
                0.0,
                1.0,
            )
        }

        pub fn reflection(m: &Material, width: f32, height: f32) -> Vec<Glow> {
            let light = Light {
                spread: m.light.spread * 0.75,
                falloff: m.light.falloff * 0.22,
                ..m.light
            };
            glows(
                light,
                m.light.intensity * m.bottom_reflection,
                m.light.position * width,
                height,
                -1.0,
            )
        }

        #[derive(Clone, Copy, Debug, PartialEq)]
        pub struct Run {
            pub left: f32,
            pub width: f32,
            pub from: f32,
            pub to: f32,
            pub colour: Option<usize>,
            pub row: u32,
        }

        const BEVEL: [(f32, f32); 4] = [(0.0, 1.0), (0.14, 0.92), (0.42, 0.38), (1.0, 0.0)];

        fn bevel_peak(intensity: f32) -> f32 {
            (0.55 + 5.0 * intensity).min(1.0)
        }

        fn mirrored(
            stops: &[(f32, f32)],
            head: f32,
            spread: f32,
            peak: f32,
            width: f32,
        ) -> Vec<Run> {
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

        const REFLECTED_SPREAD: f32 = 0.7;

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

        const FRINGE: [(usize, usize, u32, f32); 2] = [(0, 3, 1, 1.0), (1, 2, 2, 0.6)];
        const CORE_WHITE: f32 = 0.4;

        pub fn fringe(m: &Material, width: f32, strength: f32) -> Vec<Run> {
            let head = m.light.position * width;
            let core = BEVEL[1].0 * m.light.spread;
            let reach = m.spectral_spread;
            let k = m.spectral_intensity * strength;
            let mut runs = Vec::new();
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
                    let inner = head + side * (core + out);
                    let outer = inner + side * reach;
                    let into = inner - side * reach / 3.0;
                    for (a, b, from, to) in [(outer, inner, 0.0, alpha), (inner, into, alpha, 0.0)]
                    {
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

        pub fn reflected_fringe(m: &Material, width: f32, strength: f32) -> Vec<Run> {
            let lower = Material {
                light: Light {
                    spread: m.light.spread * REFLECTED_SPREAD,
                    ..m.light
                },
                ..*m
            };
            fringe(&lower, width, strength * m.bottom_reflection)
        }

        pub fn run_at(run: &Run, x: f32) -> f32 {
            if x < run.left || x > run.left + run.width || run.width <= 0.0 {
                return 0.0;
            }
            run.from + (run.to - run.from) * (x - run.left) / run.width
        }
    }

    pub mod grain {
        use super::material::Glow;
        use super::spectral::Material;

        #[derive(Clone, Copy, Debug, PartialEq)]
        pub struct Speck {
            pub x: u32,
            pub y: u32,
            pub alpha: f32,
            pub light: bool,
        }

        pub const FLOOR: f32 = 0.08;
        pub const LIGHT_SHARE: f32 = 0.62;

        fn hashes(x: u32, y: u32) -> [f32; 3] {
            let mut state = (u64::from(x) << 32 | u64::from(y)) ^ 0x9e37_79b9_7f4a_7c15;
            let mut next = || {
                state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
                let mut z = state;
                z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
                z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
                z ^= z >> 31;
                (z >> 40) as f32 / (1u64 << 24) as f32
            };
            [next(), next(), next()]
        }

        pub fn specks(
            glows: &[Glow],
            peak: f32,
            m: &Material,
            width: u32,
            rows: std::ops::Range<u32>,
            scale: f32,
        ) -> Vec<Speck> {
            let step = m.grain_scale.max(1.0).round() as u32;
            let mut out = Vec::new();
            if peak <= 0.0 || scale <= 0.0 || m.grain_density <= 0.0 {
                return out;
            }
            let middle = |at: u32| (at as f32 + 0.5 * step as f32) / scale;
            let columns: Vec<u32> = (0..width).step_by(step as usize).collect();
            let across: Vec<Vec<f32>> = glows
                .iter()
                .map(|glow| {
                    columns
                        .iter()
                        .map(|&x| glow.alpha * glow.across(middle(x)))
                        .collect()
                })
                .collect();
            let brightest: Vec<f32> = across
                .iter()
                .map(|a| a.iter().copied().fold(0.0, f32::max))
                .collect();
            for y in rows.step_by(step as usize) {
                let down: Vec<f32> = glows.iter().map(|glow| glow.down(middle(y))).collect();
                let most: f32 = down.iter().zip(&brightest).map(|(d, b)| d * b).sum();
                if most < FLOOR * peak {
                    continue;
                }
                for (column, &x) in columns.iter().enumerate() {
                    let lit: f32 = down.iter().zip(&across).map(|(d, a)| d * a[column]).sum();
                    out.extend(speck_at(x, y, lit / peak, m));
                }
            }
            out
        }

        pub fn speck_at(x: u32, y: u32, share: f32, m: &Material) -> Option<Speck> {
            let share = share.min(1.0);
            if share < FLOOR {
                return None;
            }
            let [keep, strength, kind] = hashes(x, y);
            if keep >= m.grain_density * share.powf(1.5) {
                return None;
            }
            Some(Speck {
                x,
                y,
                alpha: m.grain_intensity * share * (0.4 + 0.6 * strength),
                light: kind < LIGHT_SHARE,
            })
        }
    }

    pub mod base {
        use flashrail_core::display_map::to_device_box;

        use crate::ui::capture::pixels::{mix, on_device, PixelWriter};

        use super::grain::{self, Speck};
        use super::material::{self, Glow, Run};
        use super::spectral::{self, Light, Material};

        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum Expression {
            Onboarding,
            Primary,
            PrimarySmall,
            Menu,
            Secondary,
            Hosted,
        }

        impl Expression {
            pub fn material(self, width: f32) -> (Material, f32) {
                let base = spectral::MATERIAL;
                match self {
                    Expression::Onboarding => {
                        let light = Light {
                            intensity: 0.20,
                            spread: 320.0f32.min(width * 0.4),
                            falloff: 170.0,
                            ..base.light
                        };
                        (
                            Material {
                                light,
                                grain_intensity: spectral::snap::ONBOARDING_GRAIN,
                                grain_density: spectral::snap::ONBOARDING_GRAIN_DENSITY,
                                ..base
                            },
                            1.0,
                        )
                    }
                    Expression::Primary => {
                        use spectral::snap;
                        let light = Light {
                            intensity: snap::PRIMARY_LIGHT,
                            falloff: 110.0,
                            spread: 250.0f32.min(width * 0.34),
                            ..base.light
                        };
                        (
                            Material {
                                light,
                                bottom_reflection: snap::PRIMARY_REFLECTION,
                                grain_intensity: snap::PRIMARY_GRAIN,
                                grain_density: snap::PRIMARY_GRAIN_DENSITY,
                                ..base
                            },
                            0.7,
                        )
                    }
                    Expression::PrimarySmall => {
                        let light = Light {
                            intensity: 0.13,
                            falloff: 80.0,
                            spread: 180.0f32.min(width * 0.34),
                            ..base.light
                        };
                        (Material { light, ..base }, 0.0)
                    }
                    Expression::Menu => {
                        let light = Light {
                            intensity: 0.16,
                            falloff: 110.0,
                            spread: 170.0f32.min(width * 0.48),
                            ..base.light
                        };
                        (
                            Material {
                                light,
                                bottom_reflection: 0.18,
                                ..base
                            },
                            0.5,
                        )
                    }
                    Expression::Secondary | Expression::Hosted => (
                        Material {
                            grain_density: 0.0,
                            ..base
                        },
                        0.0,
                    ),
                }
            }

            pub fn lit(self) -> bool {
                matches!(
                    self,
                    Expression::Onboarding
                        | Expression::Primary
                        | Expression::PrimarySmall
                        | Expression::Menu
                )
            }
        }

        pub const SECONDARY_EDGE: (f32, f32) = (spectral::snap::MENU_EDGE, 0.03);
        pub const TOP_ROW: i32 = 0;
        pub const BOTTOM_ROW: i32 = 2;
        const RUN_PEAK: f32 = 0.9;
        const VISIBLE: f32 = 0.5 / 255.0;

        pub struct LightField {
            key: (u32, u32, u32, Expression),
            width: u32,
            height: u32,
            scale: f32,
            expression: Expression,
            across: Vec<Vec<f32>>,
            down: Vec<Vec<f32>>,
            lit_rows: Vec<bool>,
            top_runs: Vec<Run>,
            bottom_runs: Vec<Run>,
            specks: Vec<Speck>,
            thick: i32,
        }

        impl LightField {
            pub fn new(width: u32, height: u32, scale: f32, expression: Expression) -> LightField {
                let scale = if scale > 0.0 { scale } else { 1.0 };
                let (lw, lh) = (width as f32 / scale, height as f32 / scale);
                let (m, fringe) = expression.material(lw);
                let mut glows: Vec<Glow> = Vec::new();
                let (mut top_runs, mut bottom_runs, mut specks) =
                    (Vec::new(), Vec::new(), Vec::new());
                if expression.lit() {
                    let top = material::spill(&m, lw);
                    let bottom = material::reflection(&m, lw, lh);
                    specks = grain::specks(&top, m.light.intensity, &m, width, 0..height, scale);
                    specks.extend(grain::specks(
                        &bottom,
                        m.light.intensity,
                        &m,
                        width,
                        0..height,
                        scale,
                    ));
                    glows.extend(top);
                    glows.extend(bottom);
                    top_runs = material::bevel(&m, lw, 1.0)
                        .into_iter()
                        .map(|r| Run {
                            from: r.from * RUN_PEAK,
                            to: r.to * RUN_PEAK,
                            ..r
                        })
                        .collect();
                    top_runs.extend(material::fringe(&m, lw, fringe));
                    let lower = if expression == Expression::Primary {
                        m.bottom_reflection * spectral::snap::LOWER_RUN
                    } else {
                        m.bottom_reflection
                    };
                    bottom_runs = material::bevel(&m, lw, lower);
                    bottom_runs.extend(material::reflected_fringe(&m, lw, fringe));
                } else if expression == Expression::Secondary {
                    let (peak, end) = SECONDARY_EDGE;
                    let (corner, half) = (spectral::snap::DWM_CORNER.min(lw / 4.0), lw / 2.0);
                    top_runs = vec![
                        Run {
                            left: 0.0,
                            width: corner,
                            from: 0.0,
                            to: end,
                            colour: None,
                            row: 0,
                        },
                        Run {
                            left: corner,
                            width: half - corner,
                            from: end,
                            to: peak,
                            colour: None,
                            row: 0,
                        },
                        Run {
                            left: half,
                            width: half - corner,
                            from: peak,
                            to: end,
                            colour: None,
                            row: 0,
                        },
                        Run {
                            left: lw - corner,
                            width: corner,
                            from: end,
                            to: 0.0,
                            colour: None,
                            row: 0,
                        },
                    ];
                }
                let middle = |at: u32| (at as f32 + 0.5) / scale;
                let across: Vec<Vec<f32>> = glows
                    .iter()
                    .map(|g| (0..width).map(|x| g.alpha * g.across(middle(x))).collect())
                    .collect();
                let down: Vec<Vec<f32>> = glows
                    .iter()
                    .map(|g| (0..height).map(|y| g.down(middle(y))).collect())
                    .collect();
                let brightest: Vec<f32> = across
                    .iter()
                    .map(|a| a.iter().copied().fold(0.0, f32::max))
                    .collect();
                let lit_rows = (0..height as usize)
                    .map(|y| {
                        down.iter()
                            .zip(&brightest)
                            .map(|(d, b)| d[y] * b)
                            .sum::<f32>()
                            >= VISIBLE
                    })
                    .collect();
                LightField {
                    key: (width, height, scale.to_bits(), expression),
                    width,
                    height,
                    scale,
                    expression,
                    across,
                    down,
                    lit_rows,
                    top_runs,
                    bottom_runs,
                    specks,
                    thick: (m.bevel_thickness * scale).floor().max(1.0) as i32,
                }
            }

            pub fn fits(
                &self,
                width: u32,
                height: u32,
                scale: f32,
                expression: Expression,
            ) -> bool {
                self.key == (width, height, scale.to_bits(), expression)
            }

            pub fn bytes(&self) -> usize {
                let tables: usize = self
                    .across
                    .iter()
                    .chain(&self.down)
                    .map(|t| t.len() * 4)
                    .sum();
                tables
                    + self.lit_rows.len()
                    + (self.top_runs.len() + self.bottom_runs.len()) * std::mem::size_of::<Run>()
                    + self.specks.len() * std::mem::size_of::<Speck>()
            }

            pub fn light_at(&self, x: usize, y: usize) -> f32 {
                if y >= self.lit_rows.len() || !self.lit_rows[y] || x >= self.width as usize {
                    return 0.0;
                }
                self.across
                    .iter()
                    .zip(&self.down)
                    .map(|(a, d)| a[x] * d[y])
                    .sum()
            }

            fn smooth(&self, out: &mut dyn PixelWriter, tint: u32, rect: (i32, i32, i32, i32)) {
                let (fw, fh) = out.size();
                let (x0, y0) = (rect.0.max(0), rect.1.max(0));
                let (x1, y1) = ((rect.0 + rect.2).min(fw), (rect.1 + rect.3).min(fh));
                for y in y0..y1 {
                    out.fill_run(x0, x1, y, tint);
                    if !self.lit_rows.get(y as usize).copied().unwrap_or(false) {
                        continue;
                    }
                    for x in x0..x1 {
                        let a = self.light_at(x as usize, y as usize);
                        if a >= VISIBLE {
                            out.put(x, y, mix(tint, 0xFFFFFF, (a * 255.0).round() as u32));
                        }
                    }
                }
            }

            pub fn draw(&self, out: &mut dyn PixelWriter, tint: u32) {
                let drawn = on_device(out, |dev, s, origin| {
                    debug_assert!(origin == (0, 0) && (s - self.scale).abs() < 1e-6);
                    self.draw_px(dev, tint);
                });
                if drawn.is_none() {
                    self.draw_px(out, tint);
                }
            }

            fn draw_px(&self, out: &mut dyn PixelWriter, tint: u32) {
                let (fw, fh) = out.size();
                self.smooth(out, tint, (0, 0, fw, fh));
                for s in &self.specks {
                    let (x, y) = (s.x as i32, s.y as i32);
                    if x >= fw || y >= fh {
                        continue;
                    }
                    let under = out.read(x, y);
                    let k = (s.alpha * 255.0).round() as u32;
                    out.put(
                        x,
                        y,
                        mix(under, if s.light { 0xFFFFFF } else { 0x000000 }, k),
                    );
                }
                self.runs(out);
            }

            pub fn draw_smooth(
                &self,
                out: &mut dyn PixelWriter,
                tint: u32,
                rect: (i32, i32, i32, i32),
            ) {
                let drawn = on_device(out, |dev, s, o| {
                    let r = to_device_box(rect, s);
                    self.smooth(dev, tint, (r.0 + o.0, r.1 + o.1, r.2, r.3));
                });
                if drawn.is_none() {
                    self.smooth(out, tint, rect);
                }
            }

            fn runs(&self, out: &mut dyn PixelWriter) {
                let (fw, fh) = out.size();
                for (runs, top) in [(&self.top_runs, true), (&self.bottom_runs, false)] {
                    for run in runs.iter() {
                        let edge = if top { TOP_ROW } else { BOTTOM_ROW };
                        let (first, rows) = if run.row == 0 {
                            (edge, self.thick)
                        } else {
                            (edge + self.thick - 1 + run.row as i32, 1)
                        };
                        let colour = run.colour.map_or(0xFFFFFF, |c| spectral::FRINGE[c]);
                        let (l, r) = (
                            (run.left * self.scale).floor() as i32,
                            ((run.left + run.width) * self.scale).ceil() as i32,
                        );
                        for inward in first..first + rows {
                            let y = if top { inward } else { fh - 1 - inward };
                            if y < 0 || y >= fh {
                                continue;
                            }
                            for x in l.max(0)..r.min(fw) {
                                let middle = (x as f32 + 0.5) / self.scale;
                                if middle >= run.left + run.width {
                                    continue;
                                }
                                let a = material::run_at(run, middle);
                                if a < VISIBLE {
                                    continue;
                                }
                                let under = out.read(x, y);
                                out.put(x, y, mix(under, colour, (a * 255.0).round() as u32));
                            }
                        }
                    }
                }
            }

            pub fn expression(&self) -> Expression {
                self.expression
            }
            pub fn size(&self) -> (u32, u32) {
                (self.width, self.height)
            }
        }
    }

    pub mod paint {
        use std::collections::HashMap;
        use std::sync::Arc;

        use flashrail_core::display_map::{to_device, to_device_box};

        use crate::ui::capture::pixels::{on_device, PixelWriter};

        #[derive(Debug, Clone, Copy, PartialEq)]
        pub struct Rgba(pub f32, pub f32, pub f32, pub f32);

        impl Rgba {
            pub fn hex(c: u32) -> Rgba {
                Rgba(
                    ((c >> 16) & 0xFF) as f32 / 255.0,
                    ((c >> 8) & 0xFF) as f32 / 255.0,
                    (c & 0xFF) as f32 / 255.0,
                    1.0,
                )
            }
            pub fn hexa(c: u32, a: f32) -> Rgba {
                Rgba {
                    3: a,
                    ..Rgba::hex(c)
                }
            }
            pub const fn white(a: f32) -> Rgba {
                Rgba(1.0, 1.0, 1.0, a)
            }
            pub const fn black(a: f32) -> Rgba {
                Rgba(0.0, 0.0, 0.0, a)
            }
            pub const CLEAR: Rgba = Rgba(0.0, 0.0, 0.0, 0.0);
            fn pre(self) -> [f32; 4] {
                [self.0 * self.3, self.1 * self.3, self.2 * self.3, self.3]
            }
        }

        #[derive(Clone)]
        pub struct Mask {
            pub w: usize,
            pub h: usize,
            pub a: Vec<f32>,
            pub k: f32,
        }

        pub fn hair(k: f32) -> f32 {
            k.floor().max(1.0)
        }

        impl Mask {
            pub fn new(w: usize, h: usize) -> Mask {
                Mask {
                    w,
                    h,
                    a: vec![0.0; w * h],
                    k: 1.0,
                }
            }

            pub fn new_at(lw: usize, lh: usize, k: f32) -> Mask {
                let mut m = Mask::new(
                    (lw as f32 * k).ceil() as usize,
                    (lh as f32 * k).ceil() as usize,
                );
                m.k = k;
                m
            }

            pub fn rrect_at(
                k: f32,
                lw: usize,
                lh: usize,
                rect: (f32, f32, f32, f32),
                r: f32,
            ) -> Mask {
                if k == 1.0 {
                    return Mask::rrect(lw, lh, rect, r);
                }
                let mut m = Mask::rrect(
                    (lw as f32 * k).ceil() as usize,
                    (lh as f32 * k).ceil() as usize,
                    (rect.0 * k, rect.1 * k, rect.2 * k, rect.3 * k),
                    r * k,
                );
                m.k = k;
                m
            }

            pub fn at(&self, x: i32, y: i32) -> f32 {
                if x < 0 || y < 0 || x >= self.w as i32 || y >= self.h as i32 {
                    0.0
                } else {
                    self.a[y as usize * self.w + x as usize]
                }
            }

            pub fn rrect(w: usize, h: usize, rect: (f32, f32, f32, f32), r: f32) -> Mask {
                let mut m = Mask::new(w, h);
                let (rx, ry, rw, rh) = rect;
                let r = r.min(rw / 2.0).min(rh / 2.0).max(0.0);
                let inside = |px: f32, py: f32| {
                    if px < rx || py < ry || px > rx + rw || py > ry + rh {
                        return false;
                    }
                    let cx = px.clamp(rx + r, rx + rw - r);
                    let cy = py.clamp(ry + r, ry + rh - r);
                    (px - cx).powi(2) + (py - cy).powi(2) <= r * r
                };
                let (x0, y0) = (rx.floor().max(0.0) as usize, ry.floor().max(0.0) as usize);
                let (x1, y1) = (
                    ((rx + rw).ceil() as usize).min(w),
                    ((ry + rh).ceil() as usize).min(h),
                );
                for y in y0..y1 {
                    for x in x0..x1 {
                        let (fx, fy) = (x as f32, y as f32);
                        let solid = fx >= rx + r.max(1.0)
                            && fx + 1.0 <= rx + rw - r.max(1.0)
                            && fy >= ry
                            && fy + 1.0 <= ry + rh
                            || fy >= ry + r.max(1.0)
                                && fy + 1.0 <= ry + rh - r.max(1.0)
                                && fx >= rx
                                && fx + 1.0 <= rx + rw;
                        m.a[y * w + x] = if solid {
                            1.0
                        } else {
                            let mut n = 0;
                            for sy in 0..4 {
                                for sx in 0..4 {
                                    if inside(
                                        fx + (sx as f32 + 0.5) / 4.0,
                                        fy + (sy as f32 + 0.5) / 4.0,
                                    ) {
                                        n += 1;
                                    }
                                }
                            }
                            n as f32 / 16.0
                        };
                    }
                }
                m
            }

            pub fn shifted(&self, dx: i32, dy: i32) -> Mask {
                let mut m = Mask::new(self.w, self.h);
                m.k = self.k;
                for y in 0..self.h as i32 {
                    for x in 0..self.w as i32 {
                        m.a[y as usize * self.w + x as usize] = self.at(x - dx, y - dy);
                    }
                }
                m
            }

            pub fn minus(&self, other: &Mask) -> Mask {
                Mask {
                    w: self.w,
                    h: self.h,
                    a: self
                        .a
                        .iter()
                        .zip(&other.a)
                        .map(|(a, b)| a * (1.0 - b))
                        .collect(),
                    k: self.k,
                }
            }

            pub fn times(&self, other: &Mask) -> Mask {
                Mask {
                    w: self.w,
                    h: self.h,
                    a: self.a.iter().zip(&other.a).map(|(a, b)| a * b).collect(),
                    k: self.k,
                }
            }

            pub fn inverted(&self) -> Mask {
                Mask {
                    w: self.w,
                    h: self.h,
                    a: self.a.iter().map(|a| 1.0 - a).collect(),
                    k: self.k,
                }
            }

            pub fn blurred(&self, sigma: f32) -> Mask {
                let mut m = self.blurred_px(sigma);
                m.k = self.k;
                m
            }

            fn blurred_px(&self, sigma: f32) -> Mask {
                if sigma <= 0.0 {
                    return self.clone();
                }
                if sigma < 2.0 {
                    let r = (3.0 * sigma).ceil() as i32;
                    let k: Vec<f32> = (-r..=r)
                        .map(|i| (-(i * i) as f32 / (2.0 * sigma * sigma)).exp())
                        .collect();
                    let sum: f32 = k.iter().sum();
                    let pass = |m: &Mask, horizontal: bool| {
                        let mut out = Mask::new(m.w, m.h);
                        for y in 0..m.h as i32 {
                            for x in 0..m.w as i32 {
                                let mut s = 0.0;
                                for (j, w) in k.iter().enumerate() {
                                    let d = j as i32 - r;
                                    s += w * if horizontal {
                                        m.at(x + d, y)
                                    } else {
                                        m.at(x, y + d)
                                    };
                                }
                                out.a[y as usize * m.w + x as usize] = s / sum;
                            }
                        }
                        out
                    };
                    return pass(&pass(self, true), false);
                }
                let mut m = self.clone();
                let r = ((sigma * sigma * 4.0 + 1.0).sqrt() * 0.5).round().max(1.0) as i32;
                for _ in 0..3 {
                    m = m.box_pass(r, true).box_pass(r, false);
                }
                m
            }

            pub(crate) fn box_pass(&self, r: i32, horizontal: bool) -> Mask {
                let mut out = Mask::new(self.w, self.h);
                let n = f64::from(2 * r + 1);
                let r = r as usize;
                let (w, h) = (self.w, self.h);
                if horizontal {
                    for (row, to) in self
                        .a
                        .chunks_exact(w.max(1))
                        .zip(out.a.chunks_exact_mut(w.max(1)))
                    {
                        let mut sum: f64 = row.iter().take(r).map(|v| f64::from(*v)).sum();
                        for x in 0..w {
                            if x + r < w {
                                sum += f64::from(row[x + r]);
                            }
                            if x > r {
                                sum -= f64::from(row[x - r - 1]);
                            }
                            to[x] = (sum / n) as f32;
                        }
                    }
                } else {
                    let mut sums = vec![0f64; w];
                    let row = |y: usize| &self.a[y * w..(y + 1) * w];
                    for y in 0..r.min(h) {
                        for (s, v) in sums.iter_mut().zip(row(y)) {
                            *s += f64::from(*v);
                        }
                    }
                    for y in 0..h {
                        if y + r < h {
                            for (s, v) in sums.iter_mut().zip(row(y + r)) {
                                *s += f64::from(*v);
                            }
                        }
                        if y > r {
                            for (s, v) in sums.iter_mut().zip(row(y - r - 1)) {
                                *s -= f64::from(*v);
                            }
                        }
                        for (to, s) in out.a[y * w..(y + 1) * w].iter_mut().zip(&sums) {
                            *to = (*s / n) as f32;
                        }
                    }
                }
                out
            }
        }

        #[derive(Clone)]
        pub struct Sprite {
            pub w: usize,
            pub h: usize,
            pub ox: i32,
            pub oy: i32,
            pub px: Vec<[f32; 4]>,
            pub q: Vec<[u8; 4]>,
            pub raw: &'static [u8],
            pub k: f32,
        }

        impl Sprite {
            pub fn new(w: usize, h: usize, ox: i32, oy: i32) -> Sprite {
                Sprite {
                    w,
                    h,
                    ox,
                    oy,
                    px: vec![[0.0; 4]; w * h],
                    q: Vec::new(),
                    raw: &[],
                    k: 1.0,
                }
            }

            pub fn new_like(m: &Mask, lox: i32, loy: i32) -> Sprite {
                let (ox, oy) = (to_device(lox as f32, m.k), to_device(loy as f32, m.k));
                Sprite {
                    k: m.k,
                    ..Sprite::new(m.w, m.h, ox, oy)
                }
            }

            pub const fn borrowed_bytes(w: usize, h: usize, raw: &'static [u8], k: f32) -> Sprite {
                Sprite {
                    w,
                    h,
                    ox: 0,
                    oy: 0,
                    px: Vec::new(),
                    q: Vec::new(),
                    raw,
                    k,
                }
            }

            pub fn pixels(&self) -> impl Iterator<Item = [f32; 4]> + '_ {
                (0..self.w * self.h).map(|i| self.at(i))
            }

            pub fn freeze(mut self) -> Sprite {
                self.q = self
                    .px
                    .iter()
                    .map(|p| p.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8))
                    .collect();
                self.px = Vec::new();
                self
            }

            #[inline]
            pub fn at(&self, i: usize) -> [f32; 4] {
                if !self.raw.is_empty() {
                    let p = &self.raw[i * 4..i * 4 + 4];
                    let a = p[3] as f32 / 255.0;
                    return [
                        p[0] as f32 / 255.0 * a,
                        p[1] as f32 / 255.0 * a,
                        p[2] as f32 / 255.0 * a,
                        a,
                    ];
                }
                if self.q.is_empty() {
                    self.px[i]
                } else {
                    self.q[i].map(|v| v as f32 / 255.0)
                }
            }

            pub fn paint(&mut self, mask: &Mask, color: &dyn Fn(usize, usize) -> Rgba) {
                for y in 0..self.h {
                    for x in 0..self.w {
                        let cov = mask.a[y * mask.w + x];
                        if cov <= 0.0 {
                            continue;
                        }
                        let [r, g, b, a] = color(x, y).pre();
                        let s = [r * cov, g * cov, b * cov, a * cov];
                        let d = &mut self.px[y * self.w + x];
                        for i in 0..4 {
                            d[i] = s[i] + d[i] * (1.0 - s[3]);
                        }
                    }
                }
            }

            pub fn paint_under(&mut self, mask: &Mask, color: Rgba) {
                let [r, g, b, a] = color.pre();
                for (i, d) in self.px.iter_mut().enumerate() {
                    let cov = mask.a[i];
                    if cov <= 0.0 {
                        continue;
                    }
                    let s = [r * cov, g * cov, b * cov, a * cov];
                    for k in 0..4 {
                        d[k] += s[k] * (1.0 - d[3]);
                    }
                }
            }

            pub fn bytes(&self) -> usize {
                self.px.len() * 16 + self.q.len() * 4 + 64
            }
        }

        pub fn vertical(
            top: Rgba,
            bottom: Rgba,
            y0: f32,
            y1: f32,
        ) -> impl Fn(usize, usize) -> Rgba {
            move |_, y| {
                lerp(
                    top,
                    bottom,
                    ((y as f32 + 0.5 - y0) / (y1 - y0).max(1.0)).clamp(0.0, 1.0),
                )
            }
        }

        pub fn lerp(a: Rgba, b: Rgba, t: f32) -> Rgba {
            let (p, q) = (a.pre(), b.pre());
            let m: Vec<f32> = (0..4).map(|i| p[i] + (q[i] - p[i]) * t).collect();
            if m[3] <= 1e-6 {
                return Rgba::CLEAR;
            }
            Rgba(m[0] / m[3], m[1] / m[3], m[2] / m[3], m[3])
        }

        pub fn stops(list: &[(f32, Rgba)], t: f32) -> Rgba {
            let t = t.clamp(0.0, 1.0);
            let mut prev = list[0];
            for &next in &list[1..] {
                if t <= next.0 {
                    let span = (next.0 - prev.0).max(1e-6);
                    return lerp(prev.1, next.1, (t - prev.0) / span);
                }
                prev = next;
            }
            prev.1
        }

        #[derive(Clone, Copy)]
        pub struct BoxSpec {
            pub w: f32,
            pub h: f32,
            pub r: f32,
            pub fill: (Rgba, Rgba),
            pub border: Option<(Rgba, Rgba)>,
            pub inset_top: Option<Rgba>,
            pub inset_bottom: Option<Rgba>,
            pub inset_shadow: Option<(i32, f32, Rgba)>,
            pub drop: Option<(i32, f32, Rgba)>,
            pub drop2: Option<(i32, f32, Rgba)>,
            pub k: f32,
        }

        impl BoxSpec {
            pub const fn new(w: f32, h: f32, r: f32, top: Rgba, bottom: Rgba) -> BoxSpec {
                BoxSpec {
                    w,
                    h,
                    r,
                    fill: (top, bottom),
                    border: None,
                    inset_top: None,
                    inset_bottom: None,
                    inset_shadow: None,
                    drop: None,
                    drop2: None,
                    k: 1.0,
                }
            }

            pub const fn at(self, k: f32) -> BoxSpec {
                BoxSpec { k, ..self }
            }

            pub fn render(&self) -> Sprite {
                let k = self.k;
                let (w, h) = if k == 1.0 {
                    (self.w, self.h)
                } else {
                    ((self.w * k).round(), (self.h * k).round())
                };
                let radius = self.r * k;
                let dev = |d: Option<(i32, f32, Rgba)>| {
                    d.map(|(dy, blur, c)| (to_device(dy as f32, k), blur * k, c))
                };
                let (drop, drop2, inset_shadow) =
                    (dev(self.drop), dev(self.drop2), dev(self.inset_shadow));
                let reach = |d: Option<(i32, f32, Rgba)>| {
                    d.map_or(0, |(dy, blur, _)| {
                        dy.unsigned_abs() as i32 + (blur * 1.5).ceil() as i32 + 1
                    })
                };
                let pad = reach(drop).max(reach(drop2));
                let (bw, bh) = (w.ceil() as usize, h.ceil() as usize);
                let (sw, sh) = (bw + 2 * pad as usize, bh + 2 * pad as usize);
                let mut s = Sprite::new(sw, sh, pad, pad);
                s.k = k;
                let p = pad as f32;
                let outer = Mask::rrect(sw, sh, (p, p, w, h), radius);
                s.paint(&outer, &vertical(self.fill.0, self.fill.1, p, p + h));
                let line = hair(k);
                let bw_px = if self.border.is_some() { line } else { 0.0 };
                let inner = Mask::rrect(
                    sw,
                    sh,
                    (p + bw_px, p + bw_px, w - 2.0 * bw_px, h - 2.0 * bw_px),
                    (radius - bw_px).max(0.0),
                );
                let lines = line as i32;
                if let Some(c) = self.inset_top {
                    s.paint(&inner.minus(&inner.shifted(0, lines)), &move |_, _| c);
                }
                if let Some(c) = self.inset_bottom {
                    s.paint(&inner.minus(&inner.shifted(0, -lines)), &move |_, _| c);
                }
                if let Some((dy, blur, c)) = inset_shadow {
                    let cast = inner.shifted(0, dy).inverted().blurred(blur / 2.0);
                    s.paint(&inner.times(&cast), &move |_, _| c);
                }
                if let Some((side, top)) = self.border {
                    let ring = outer.minus(&inner);
                    s.paint(&ring, &move |x, y| {
                        let (fx, fy) = (x as f32 + 0.5 - p, y as f32 + 0.5 - p);
                        let near_top = fy < line || (fy < radius && (fy < fx.min(w - fx)));
                        if near_top && fy < h / 2.0 {
                            top
                        } else {
                            side
                        }
                    });
                }
                for d in [drop, drop2].into_iter().flatten() {
                    let (dy, blur, c) = d;
                    let cast = outer.shifted(0, dy).blurred(blur / 2.0).minus(&outer);
                    s.paint_under(&cast, c);
                }
                s
            }
        }

        pub fn blit(out: &mut dyn PixelWriter, s: &Sprite, x: i32, y: i32, fade: f32) {
            if s.k != out.scale() {
                out.mismatch();
            }
            let drawn = on_device(out, |dev, scale, origin| {
                let (dx, dy) = (
                    origin.0 + to_device(x as f32, scale),
                    origin.1 + to_device(y as f32, scale),
                );
                blit_px(dev, s, dx, dy, fade);
            });
            if drawn.is_none() {
                blit_px(out, s, x, y, fade);
            }
        }

        pub fn blit_inside(
            out: &mut dyn PixelWriter,
            s: &Sprite,
            x: i32,
            y: i32,
            offset: (i32, i32),
            fade: f32,
        ) {
            if s.k != out.scale() {
                out.mismatch();
            }
            let drawn = on_device(out, |dev, scale, origin| {
                let (dx, dy) = (
                    origin.0 + to_device(x as f32, scale),
                    origin.1 + to_device(y as f32, scale),
                );
                blit_px(dev, s, dx + offset.0, dy + offset.1, fade);
            });
            if drawn.is_none() {
                blit_px(out, s, x + offset.0, y + offset.1, fade);
            }
        }

        pub fn ring_around(
            out: &mut dyn PixelWriter,
            face: (i32, i32, i32, i32),
            grow: i32,
            radius: f32,
            color: Rgba,
        ) {
            let ring = |dev: &mut dyn PixelWriter, s: f32, o: (i32, i32)| {
                let fb = to_device_box(face, s);
                let g = to_device(grow as f32, s);
                let (x, y, w, h) = (fb.0 - g + o.0, fb.1 - g + o.1, fb.2 + 2 * g, fb.3 + 2 * g);
                let (line, r) = (hair(s), radius * s);
                const PAD: usize = 4;
                let (sw, sh) = (w.max(0) as usize + 2 * PAD, h.max(0) as usize + 2 * PAD);
                let p = PAD as f32;
                let outer = Mask::rrect(sw, sh, (p, p, w as f32, h as f32), r);
                let inner = Mask::rrect(
                    sw,
                    sh,
                    (
                        p + line,
                        p + line,
                        w as f32 - 2.0 * line,
                        h as f32 - 2.0 * line,
                    ),
                    r - line,
                );
                let mut sp = Sprite::new(sw, sh, PAD as i32, PAD as i32);
                sp.paint(&outer.minus(&inner), &move |_, _| color);
                blit_px(dev, &sp, x, y, 1.0);
            };
            if on_device(out, |dev, s, o| ring(dev, s, o)).is_none() {
                ring(out, 1.0, (0, 0));
            }
        }

        pub(super) fn blit_px(out: &mut dyn PixelWriter, s: &Sprite, x: i32, y: i32, fade: f32) {
            let (fw, fh) = out.size();
            let cut = out.cut_out();
            for sy in 0..s.h as i32 {
                let ty = y - s.oy + sy;
                if ty < 0 || ty >= fh {
                    continue;
                }
                for sx in 0..s.w as i32 {
                    let tx = x - s.ox + sx;
                    if tx < 0 || tx >= fw {
                        continue;
                    }
                    let [r, g, b, a] = s.at(sy as usize * s.w + sx as usize);
                    let a = a * fade;
                    if a <= 0.0005 {
                        continue;
                    }
                    let d = out.read(tx, ty);
                    if cut == Some(d) {
                        if a < 0.5 {
                            continue;
                        }
                        let un = |v: f32| ((v / a).clamp(0.0, 1.0) * 255.0).round() as u32;
                        out.put(
                            tx,
                            ty,
                            un(r * fade) << 16 | un(g * fade) << 8 | un(b * fade),
                        );
                        continue;
                    }
                    let ch = |v: f32, sh: u32| {
                        let under = ((d >> sh) & 0xFF) as f32 / 255.0;
                        (((v * fade + under * (1.0 - a)) * 255.0)
                            .round()
                            .clamp(0.0, 255.0) as u32)
                            << sh
                    };
                    out.put(tx, ty, ch(r, 16) | ch(g, 8) | ch(b, 0));
                }
            }
        }

        pub fn mix(a: &Sprite, b: &Sprite, t: f32) -> Sprite {
            assert!(a.w == b.w && a.h == b.h, "eased sprites must match");
            let mut s = a.clone();
            for (d, q) in s.px.iter_mut().zip(&b.px) {
                for i in 0..4 {
                    d[i] += (q[i] - d[i]) * t;
                }
            }
            s
        }

        pub const GRAIN_TILE: usize = 256;

        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum GrainFreq {
            Welcome,
            Widget,
        }

        impl GrainFreq {
            pub fn freq(self) -> f32 {
                match self {
                    GrainFreq::Welcome => 0.95,
                    GrainFreq::Widget => 1.15,
                }
            }
        }

        pub fn with_grain<R>(freq: GrainFreq, f: impl FnOnce(&[[f32; 2]]) -> R) -> R {
            thread_local! {
                static WELCOME_TILE: Vec<[f32; 2]> = grain_tile(0.95);
                static WIDGET_TILE: Vec<[f32; 2]> = grain_tile(1.15);
            }
            match freq {
                GrainFreq::Welcome => WELCOME_TILE.with(|t| f(t)),
                GrainFreq::Widget => WIDGET_TILE.with(|t| f(t)),
            }
        }

        pub fn grain_tile(freq: f32) -> Vec<[f32; 2]> {
            let noise = Turbulence::new(0);
            let n = GRAIN_TILE;
            let mut out = vec![[0f32; 2]; n * n];
            for y in 0..n {
                for x in 0..n {
                    let ch = |c: usize| {
                        let v = noise.turbulence(c, (x as f64, y as f64), freq as f64, 2, n as f64);
                        ((v * 255.0 + 255.0) / 2.0).clamp(0.0, 255.0) / 255.0
                    };
                    let (r, g, b, a) = (ch(0), ch(1), ch(2), ch(3));
                    out[y * n + x] = [(0.213 * r + 0.715 * g + 0.072 * b) as f32, a as f32];
                }
            }
            out
        }

        struct Turbulence {
            lattice: Vec<usize>,
            gradient: Vec<Vec<[f64; 2]>>,
        }

        const B_SIZE: usize = 0x100;
        const BM: i64 = 0xff;
        const PERLIN_N: f64 = 4096.0;

        impl Turbulence {
            fn new(seed: i64) -> Turbulence {
                const M: i64 = 2_147_483_647;
                let random = |s: i64| {
                    let r = 16807 * (s % 127_773) - 2836 * (s / 127_773);
                    if r <= 0 {
                        r + M
                    } else {
                        r
                    }
                };
                let mut s = if seed <= 0 {
                    -(seed % (M - 1)) + 1
                } else {
                    seed
                };
                if s > M - 1 {
                    s = M - 1;
                }
                let mut lattice = vec![0usize; B_SIZE + B_SIZE + 2];
                let mut gradient = vec![vec![[0f64; 2]; B_SIZE + B_SIZE + 2]; 4];
                for g in gradient.iter_mut() {
                    for (i, cell) in g.iter_mut().take(B_SIZE).enumerate() {
                        lattice[i] = i;
                        for c in cell.iter_mut() {
                            s = random(s);
                            *c = ((s % (2 * B_SIZE as i64)) - B_SIZE as i64) as f64 / B_SIZE as f64;
                        }
                        let len = (cell[0] * cell[0] + cell[1] * cell[1]).sqrt();
                        if len > 0.0 {
                            cell[0] /= len;
                            cell[1] /= len;
                        }
                    }
                }
                let mut i = B_SIZE - 1;
                while i > 0 {
                    let k = lattice[i];
                    s = random(s);
                    let j = (s % B_SIZE as i64) as usize;
                    lattice[i] = lattice[j];
                    lattice[j] = k;
                    i -= 1;
                }
                for i in 0..B_SIZE + 2 {
                    lattice[B_SIZE + i] = lattice[i];
                    for g in gradient.iter_mut() {
                        g[B_SIZE + i] = g[i];
                    }
                }
                Turbulence { lattice, gradient }
            }

            fn noise2(&self, ch: usize, v: (f64, f64), stitch: (i64, i64, i64, i64)) -> f64 {
                let (w, h, wrap_x, wrap_y) = stitch;
                let t = v.0 + PERLIN_N;
                let (mut bx0, rx0) = ((t as i64) & BM, t - (t as i64) as f64);
                let mut bx1 = (bx0 + 1) & BM;
                let t = v.1 + PERLIN_N;
                let (mut by0, ry0) = ((t as i64) & BM, t - (t as i64) as f64);
                let mut by1 = (by0 + 1) & BM;
                if bx0 >= wrap_x {
                    bx0 -= w;
                }
                if bx1 >= wrap_x {
                    bx1 -= w;
                }
                if by0 >= wrap_y {
                    by0 -= h;
                }
                if by1 >= wrap_y {
                    by1 -= h;
                }
                let (bx0, bx1, by0, by1) = (
                    (bx0 & BM) as usize,
                    (bx1 & BM) as usize,
                    (by0 & BM) as usize,
                    (by1 & BM) as usize,
                );
                let (rx1, ry1) = (rx0 - 1.0, ry0 - 1.0);
                let (i, j) = (self.lattice[bx0], self.lattice[bx1]);
                let (b00, b10, b01, b11) = (
                    self.lattice[i + by0],
                    self.lattice[j + by0],
                    self.lattice[i + by1],
                    self.lattice[j + by1],
                );
                let s = |t: f64| t * t * (3.0 - 2.0 * t);
                let (sx, sy) = (s(rx0), s(ry0));
                let g = &self.gradient[ch];
                let lerp_f = |t: f64, a: f64, b: f64| a + t * (b - a);
                let a = lerp_f(
                    sx,
                    rx0 * g[b00][0] + ry0 * g[b00][1],
                    rx1 * g[b10][0] + ry0 * g[b10][1],
                );
                let b = lerp_f(
                    sx,
                    rx0 * g[b01][0] + ry1 * g[b01][1],
                    rx1 * g[b11][0] + ry1 * g[b11][1],
                );
                lerp_f(sy, a, b)
            }

            fn turbulence(
                &self,
                ch: usize,
                point: (f64, f64),
                base: f64,
                octaves: u32,
                tile: f64,
            ) -> f64 {
                let (lo, hi) = ((tile * base).floor() / tile, (tile * base).ceil() / tile);
                let f = if lo > 0.0 && base / lo < hi / base {
                    lo
                } else {
                    hi
                };
                let mut w = (tile * f + 0.5) as i64;
                let mut wrap = (PERLIN_N + w as f64) as i64;
                let (mut v, mut ratio, mut sum) = ((point.0 * f, point.1 * f), 1.0, 0.0);
                for _ in 0..octaves {
                    sum += self.noise2(ch, v, (w, w, wrap, wrap)) / ratio;
                    v = (v.0 * 2.0, v.1 * 2.0);
                    ratio *= 2.0;
                    w *= 2;
                    wrap = 2 * wrap - PERLIN_N as i64;
                }
                sum
            }
        }

        pub const CACHE_BUDGET: usize = 8 << 20;

        pub struct Cache<K: std::hash::Hash + Eq + Clone> {
            pub(super) map: HashMap<K, (Arc<Sprite>, u64)>,
            bytes: usize,
            clock: u64,
            pub inserts: u64,
            pub misses: u64,
            k: f32,
        }

        impl<K: std::hash::Hash + Eq + Clone> Default for Cache<K> {
            fn default() -> Self {
                Cache {
                    map: HashMap::new(),
                    bytes: 0,
                    clock: 0,
                    inserts: 0,
                    misses: 0,
                    k: 1.0,
                }
            }
        }

        impl<K: std::hash::Hash + Eq + Clone> Cache<K> {
            pub fn k(&self) -> f32 {
                self.k
            }

            pub fn set_scale(&mut self, k: f32) {
                if k == self.k {
                    return;
                }
                self.k = k;
                self.map = HashMap::new();
                self.bytes = 0;
            }

            fn budget(&self) -> usize {
                (CACHE_BUDGET as f32 * (self.k * self.k).max(1.0)) as usize
            }

            pub fn get(&mut self, key: &K, make: impl FnOnce() -> Sprite) -> Arc<Sprite> {
                self.clock += 1;
                let now = self.clock;
                if let Some((s, used)) = self.map.get_mut(key) {
                    *used = now;
                    return s.clone();
                }
                self.misses += 1;
                self.inserts += 1;
                let s = Arc::new(make().freeze());
                self.bytes += s.bytes();
                self.map.insert(key.clone(), (s.clone(), now));
                while self.bytes > self.budget() && self.map.len() > 1 {
                    let Some(oldest) = self
                        .map
                        .iter()
                        .min_by_key(|(_, (_, u))| *u)
                        .map(|(k, _)| k.clone())
                    else {
                        break;
                    };
                    if let Some((gone, _)) = self.map.remove(&oldest) {
                        self.bytes -= gone.bytes();
                    }
                }
                s
            }

            pub fn bytes(&self) -> usize {
                self.bytes
            }
        }
    }

    pub mod glass {
        use flashrail_core::display_map::{to_device, to_device_box};

        use crate::ui::capture::pixels::{mix, on_device, PixelWriter};

        use std::sync::atomic::{AtomicU8, Ordering};

        use super::paint::Sprite;
        use super::spectral;

        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Backdrop {
            System,
            Blur,
        }

        /// Whether this Windows has system backdrops (build 22621 and later): 0 unread, 1 yes, 2 no.
        static BACKDROPS: AtomicU8 = AtomicU8::new(0);

        /// Whether this build of Windows can draw a system backdrop, read once.
        fn has_backdrops() -> bool {
            #[cfg(windows)]
            {
                match BACKDROPS.load(Ordering::Relaxed) {
                    1 => true,
                    2 => false,
                    _ => {
                        let yes = windows_build_number() >= 22621;
                        BACKDROPS.store(if yes { 1 } else { 2 }, Ordering::Relaxed);
                        yes
                    }
                }
            }
            #[cfg(not(windows))]
            {
                false
            }
        }

        /// Whether Windows draws acrylic behind a window right now: a build with system backdrops
        /// and transparency effects on. Read at each present (one registry DWORD), so switching
        /// transparency effects off turns the glass opaque on the next frame rather than leaving
        /// the desktop sharp behind it.
        pub fn translucency_available() -> bool {
            #[cfg(windows)]
            {
                has_backdrops() && transparency_effects_on()
            }
            #[cfg(not(windows))]
            {
                has_backdrops()
            }
        }

        /// `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize\EnableTransparency`:
        /// on unless it says 0.
        #[cfg(windows)]
        fn transparency_effects_on() -> bool {
            use windows::core::w;
            use windows::Win32::System::Registry::{
                RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD,
            };
            let mut value: u32 = 1;
            let mut size = std::mem::size_of::<u32>() as u32;
            // SAFETY: `value` and `size` outlive the call, and `size` is `value`'s.
            let read = unsafe {
                RegGetValueW(
                    HKEY_CURRENT_USER,
                    w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
                    w!("EnableTransparency"),
                    RRF_RT_REG_DWORD,
                    None,
                    Some((&mut value as *mut u32).cast()),
                    Some(&mut size),
                )
            };
            read.is_err() || value != 0
        }

        /// This machine's Windows build number, read from the registry rather than from
        /// `GetVersionEx`, which reports what an application's compatibility manifest says it
        /// supports. 0 when it cannot be read, which callers treat as too old for anything.
        #[cfg(windows)]
        pub(crate) fn windows_build_number() -> u32 {
            use windows::{
                core::{w, PCWSTR},
                Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ},
            };

            const VERSION_KEY: PCWSTR = w!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion");
            const BUILD_VALUE: PCWSTR = w!("CurrentBuildNumber");

            let mut text = [0u16; 32];
            let mut bytes = std::mem::size_of_val(&text) as u32;
            // SAFETY: `text` and `bytes` outlive the call, and `bytes` tells the API
            // how much room `text` has.
            let read = unsafe {
                RegGetValueW(
                    HKEY_LOCAL_MACHINE,
                    VERSION_KEY,
                    BUILD_VALUE,
                    RRF_RT_REG_SZ,
                    None,
                    Some(text.as_mut_ptr().cast()),
                    Some(&mut bytes),
                )
            };
            read.ok().map_or(0, |()| build_from_reg_sz(&text, bytes))
        }

        /// Parse a `REG_SZ` the registry wrote into `text`. `bytes` is the size it
        /// reported, which counts the terminating NUL.
        pub(crate) fn build_from_reg_sz(text: &[u16], bytes: u32) -> u32 {
            let units = (bytes as usize / 2).saturating_sub(1).min(text.len());
            String::from_utf16_lossy(&text[..units])
                .trim()
                .parse()
                .unwrap_or(0)
        }

        #[inline]
        fn alpha_of(c: u32, a: u32) -> u32 {
            let m = ((c >> 16) & 0xFF).max((c >> 8) & 0xFF).max(c & 0xFF);
            let t = m.saturating_sub(0x40).min(0x50);
            a + ((255 - a) * t + 0x28) / 0x50
        }

        pub type Opaque = (i32, i32, i32, i32, f32);

        pub(crate) fn mark(buf: &mut [u32], width: usize, faces: &[Opaque], alpha: u32) {
            if width == 0 {
                return;
            }
            let h = (buf.len() / width) as i32;
            for &(x, y, w, hh, r) in faces {
                let r = r.min(w as f32 / 2.0).min(hh as f32 / 2.0).max(0.0);
                let (fx0, fy0, fx1, fy1) = (x as f32, y as f32, (x + w) as f32, (y + hh) as f32);
                for row in y.max(0)..(y + hh).min(h) {
                    let start = row as usize * width;
                    for col in x.max(0)..(x + w).min(width as i32) {
                        let (px, py) = (col as f32 + 0.5, row as f32 + 0.5);
                        let (cx, cy) = (px.clamp(fx0 + r, fx1 - r), py.clamp(fy0 + r, fy1 - r));
                        if (px - cx).powi(2) + (py - cy).powi(2) <= r * r {
                            let p = &mut buf[start + col as usize];
                            if *p >> 24 < alpha {
                                *p = (*p & 0x00FF_FFFF) | alpha << 24;
                            }
                        }
                    }
                }
            }
        }

        #[derive(Clone, Copy, Default)]
        pub struct Faces<'a> {
            pub opaque: &'a [Opaque],
            pub dense: &'a [Opaque],
        }

        impl<'a> Faces<'a> {
            pub fn opaque(opaque: &'a [Opaque]) -> Faces<'a> {
                Faces { opaque, dense: &[] }
            }
        }

        pub fn present(buf: &mut [u32], width: usize, opacity: f32, glass: bool, faces: Faces) {
            present_at(buf, width, opacity, glass, faces, 1.0);
        }

        pub fn present_at(
            buf: &mut [u32],
            width: usize,
            opacity: f32,
            glass: bool,
            faces: Faces,
            scale: f32,
        ) {
            if !glass || opacity >= 1.0 {
                for p in buf.iter_mut() {
                    *p |= 0xFF00_0000;
                }
                return;
            }
            let device = |list: &[Opaque]| -> Vec<Opaque> {
                list.iter()
                    .map(|&(x, y, w, h, r)| {
                        let d = to_device_box((x, y, w, h), scale);
                        (d.0, d.1, d.2, d.3, r * scale)
                    })
                    .collect()
            };
            let (dense_faces, opaque_faces) = (device(faces.dense), device(faces.opaque));
            let dense = (spectral::snap::GROUP_OPACITY.clamp(0.0, 1.0) * 255.0).round() as u32;
            mark(buf, width, &dense_faces, dense.min(0xFE));
            mark(buf, width, &opaque_faces, 0xFF);
            premultiply(buf, opacity);
        }

        pub(crate) fn premultiply(buf: &mut [u32], opacity: f32) {
            let a = (opacity.clamp(0.0, 1.0) * 255.0).round() as u32;
            for p in buf.iter_mut() {
                if *p >> 24 == 0xFF {
                    continue;
                }
                let c = *p & 0x00FF_FFFF;
                let k = alpha_of(c, a).max(*p >> 24);
                let ch = |s: u32| ((((c >> s) & 0xFF) * k + 127) / 255) << s;
                *p = (k << 24) | ch(16) | ch(8) | ch(0);
            }
        }

        #[allow(clippy::too_many_arguments)]
        pub fn smoke(
            out: &mut dyn PixelWriter,
            r: (i32, i32, i32, i32),
            face: &Sprite,
            tint: u32,
            strength: f32,
            sigma: f32,
            blur: bool,
            chroma: f32,
        ) {
            if face.k != out.scale() {
                out.mismatch();
            }
            let drawn = on_device(out, |dev, s, o| {
                let at = (
                    o.0 + to_device(r.0 as f32, s),
                    o.1 + to_device(r.1 as f32, s),
                );
                smoke_px(
                    dev,
                    (at.0, at.1, face.w as i32, face.h as i32),
                    face,
                    tint,
                    strength,
                    sigma * s,
                    blur,
                    chroma,
                );
            });
            if drawn.is_none() {
                smoke_px(out, r, face, tint, strength, sigma, blur, chroma);
            }
        }

        #[allow(clippy::too_many_arguments)]
        fn smoke_px(
            out: &mut dyn PixelWriter,
            r: (i32, i32, i32, i32),
            face: &Sprite,
            tint: u32,
            strength: f32,
            sigma: f32,
            blur: bool,
            chroma: f32,
        ) {
            let (w, h) = (face.w as i32, face.h as i32);
            if w <= 0 || h <= 0 {
                return;
            }
            let live = blur && out.cut_out().is_none();
            let mut behind = if live {
                blur_frame(out, (r.0, r.1, w, h), sigma)
            } else {
                Vec::new()
            };
            if chroma < 1.0 {
                let keep = (chroma.clamp(0.0, 1.0) * 255.0).round() as u32;
                for p in &mut behind {
                    let (r8, g8, b8) = ((*p >> 16) & 0xFF, (*p >> 8) & 0xFF, *p & 0xFF);
                    let grey = (r8 * 54 + g8 * 183 + b8 * 18 + 127) / 255;
                    *p = mix(grey * 0x01_01_01, *p, keep);
                }
            }
            let k = (strength.clamp(0.0, 1.0) * 255.0).round() as u32;
            let (fw, fh) = out.size();
            let cut = out.cut_out();
            for y in 0..h {
                let ty = r.1 + y;
                if ty < 0 || ty >= fh {
                    continue;
                }
                for x in 0..w {
                    let tx = r.0 + x;
                    let i = (y * w + x) as usize;
                    let a = face.at(i)[3];
                    if tx < 0 || tx >= fw || a <= 0.002 {
                        continue;
                    }
                    let c = if live { mix(behind[i], tint, k) } else { tint };
                    let under = out.read(tx, ty);
                    let v = if cut == Some(under) {
                        if a < 0.5 {
                            continue;
                        }
                        c
                    } else if a >= 0.998 {
                        c
                    } else {
                        mix(under, c, (a * 255.0).round() as u32)
                    };
                    out.put(tx, ty, v);
                }
            }
        }

        pub const BLUR_STEP: i32 = 4;

        pub fn blur_frame(
            out: &dyn PixelWriter,
            rect: (i32, i32, i32, i32),
            sigma: f32,
        ) -> Vec<u32> {
            let (fw, fh) = out.size();
            let (rw, rh) = (rect.2.max(0), rect.3.max(0));
            if rw == 0 || rh == 0 || fw == 0 || fh == 0 {
                return Vec::new();
            }
            let s = BLUR_STEP;
            let small_sigma = (sigma / s as f32).max(0.5);
            let r = ((small_sigma * small_sigma * 4.0 + 1.0).sqrt() * 0.5)
                .round()
                .max(1.0) as i32;
            let margin = 3 * r + 1;
            let (cx0, cy0) = (rect.0.div_euclid(s) - margin, rect.1.div_euclid(s) - margin);
            let (cx1, cy1) = (
                (rect.0 + rw - 1).div_euclid(s) + margin + 1,
                (rect.1 + rh - 1).div_euclid(s) + margin + 1,
            );
            let (cw, ch) = ((cx1 - cx0) as usize, (cy1 - cy0) as usize);
            let mut planes = [
                vec![0f32; cw * ch],
                vec![0f32; cw * ch],
                vec![0f32; cw * ch],
            ];
            for cy in 0..ch {
                for cx in 0..cw {
                    let (x0, y0) = ((cx0 + cx as i32) * s, (cy0 + cy as i32) * s);
                    let mut sum = [0u32; 3];
                    for y in 0..s {
                        for x in 0..s {
                            let c = out.read((x0 + x).clamp(0, fw - 1), (y0 + y).clamp(0, fh - 1));
                            sum[0] += (c >> 16) & 0xFF;
                            sum[1] += (c >> 8) & 0xFF;
                            sum[2] += c & 0xFF;
                        }
                    }
                    let n = (s * s) as f32;
                    for k in 0..3 {
                        planes[k][cy * cw + cx] = sum[k] as f32 / n;
                    }
                }
            }
            let mut line = Vec::new();
            for plane in planes.iter_mut() {
                for _ in 0..3 {
                    box_pass(plane, cw, ch, r, true, &mut line);
                    box_pass(plane, cw, ch, r, false, &mut line);
                }
            }
            let mut picture = vec![0u32; (rw * rh) as usize];
            for y in 0..rh {
                let gy = ((rect.1 + y) as f32 + 0.5) / s as f32 - 0.5 - cy0 as f32;
                let (y0, ty) = (gy.floor().max(0.0) as usize, gy - gy.floor());
                let y1 = (y0 + 1).min(ch - 1);
                for x in 0..rw {
                    let gx = ((rect.0 + x) as f32 + 0.5) / s as f32 - 0.5 - cx0 as f32;
                    let (x0, tx) = (gx.floor().max(0.0) as usize, gx - gx.floor());
                    let x1 = (x0 + 1).min(cw - 1);
                    let at = |p: &Vec<f32>| {
                        let top = p[y0 * cw + x0] * (1.0 - tx) + p[y0 * cw + x1] * tx;
                        let bottom = p[y1 * cw + x0] * (1.0 - tx) + p[y1 * cw + x1] * tx;
                        (top * (1.0 - ty) + bottom * ty).round().clamp(0.0, 255.0) as u32
                    };
                    picture[(y * rw + x) as usize] =
                        at(&planes[0]) << 16 | at(&planes[1]) << 8 | at(&planes[2]);
                }
            }
            picture
        }

        /// O(N) running-sum box filter along rows or columns, edges clamped.
        pub fn box_pass(
            p: &mut [f32],
            w: usize,
            h: usize,
            r: i32,
            horizontal: bool,
            line: &mut Vec<f32>,
        ) {
            let (n, lines) = if horizontal { (w, h) } else { (h, w) };
            let at = |l: usize, i: usize| if horizontal { l * w + i } else { i * w + l };
            let k = (2 * r + 1) as f32;
            for l in 0..lines {
                line.clear();
                line.extend((0..n).map(|i| p[at(l, i)]));
                let get = |i: i32| line[i.clamp(0, n as i32 - 1) as usize];
                let mut sum: f32 = (-r..=r).map(get).sum();
                for i in 0..n as i32 {
                    p[at(l, i as usize)] = sum / k;
                    sum += get(i + r + 1) - get(i - r);
                }
            }
        }
    }

    pub mod icon {
        use crate::ui::capture::pixels::PixelWriter;

        use super::paint::{self, Mask, Rgba, Sprite};

        pub fn stroke(m: &mut Mask, a: (f32, f32), b: (f32, f32), width: f32) {
            let k = m.k;
            let (a, b, width) = ((a.0 * k, a.1 * k), (b.0 * k, b.1 * k), width * k);
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let len2 = (dx * dx + dy * dy).max(1e-6);
            for y in 0..m.h {
                for x in 0..m.w {
                    let mut n = 0;
                    for sy in 0..4 {
                        for sx in 0..4 {
                            let (px, py) = (
                                x as f32 + (sx as f32 + 0.5) / 4.0,
                                y as f32 + (sy as f32 + 0.5) / 4.0,
                            );
                            let t = (((px - a.0) * dx + (py - a.1) * dy) / len2).clamp(0.0, 1.0);
                            let (qx, qy) = (a.0 + t * dx - px, a.1 + t * dy - py);
                            if qx * qx + qy * qy <= (width / 2.0).powi(2) {
                                n += 1;
                            }
                        }
                    }
                    let i = y * m.w + x;
                    m.a[i] = m.a[i].max(n as f32 / 16.0);
                }
            }
        }

        pub fn ring(m: &mut Mask, cx: f32, cy: f32, r: f32, w: f32) {
            cover(m, |px, py| {
                (((px - cx).powi(2) + (py - cy).powi(2)).sqrt() - r).abs() <= w / 2.0
            });
        }

        pub fn disc(m: &mut Mask, cx: f32, cy: f32, r: f32) {
            cover(m, |px, py| (px - cx).powi(2) + (py - cy).powi(2) <= r * r);
        }

        pub fn rect_outline(m: &mut Mask, x: f32, y: f32, w: f32, h: f32, r: f32) {
            let k = m.k;
            let outer = Mask::rrect(
                m.w,
                m.h,
                ((x - 0.7) * k, (y - 0.7) * k, (w + 1.4) * k, (h + 1.4) * k),
                (r + 0.7) * k,
            );
            let inner = Mask::rrect(
                m.w,
                m.h,
                ((x + 0.7) * k, (y + 0.7) * k, (w - 1.4) * k, (h - 1.4) * k),
                (r - 0.7).max(0.0) * k,
            );
            let rmask = outer.minus(&inner);
            for (a, b) in m.a.iter_mut().zip(&rmask.a) {
                *a = a.max(*b);
            }
        }

        fn cover(m: &mut Mask, inside: impl Fn(f32, f32) -> bool) {
            let k = m.k;
            for y in 0..m.h {
                for x in 0..m.w {
                    let mut n = 0;
                    for sy in 0..4 {
                        for sx in 0..4 {
                            if inside(
                                (x as f32 + (sx as f32 + 0.5) / 4.0) / k,
                                (y as f32 + (sy as f32 + 0.5) / 4.0) / k,
                            ) {
                                n += 1;
                            }
                        }
                    }
                    let i = y * m.w + x;
                    m.a[i] = m.a[i].max(n as f32 / 16.0);
                }
            }
        }

        pub fn blit_mask(out: &mut dyn PixelWriter, m: &Mask, x: i32, y: i32, color: u32) {
            let mut sp = Sprite::new_like(m, 0, 0);
            sp.paint(m, &move |_, _| Rgba::hex(color));
            paint::blit(out, &sp, x, y, 1.0);
        }

        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum Icon {
            Capture,
            FullScreen,
            Record,
            Stop,
            Cancel,
            Annotate,
            Settings,
            Update,
            Quit,
            Info,
        }

        pub fn mask(icon: Icon, size: usize) -> Mask {
            mask_at(icon, size, 1.0)
        }

        pub fn mask_at(icon: Icon, size: usize, k: f32) -> Mask {
            if k != 1.0 {
                let mut m = Mask::new_at(16, 16, size as f32 * k / 16.0);
                draw(icon, &mut m);
                m.k = k;
                return m;
            }
            let mut m = Mask::new(16, 16);
            draw(icon, &mut m);
            if size == 16 {
                return m;
            }
            let k = 16.0 / size as f32;
            let mut out = Mask::new(size, size);
            for y in 0..size {
                for x in 0..size {
                    let (x0, y0) = (x as f32 * k, y as f32 * k);
                    let mut sum = 0.0;
                    for sy in 0..4 {
                        for sx in 0..4 {
                            sum += m.at(
                                (x0 + (sx as f32 + 0.5) * k / 4.0) as i32,
                                (y0 + (sy as f32 + 0.5) * k / 4.0) as i32,
                            );
                        }
                    }
                    out.a[y * size + x] = sum / 16.0;
                }
            }
            out
        }

        fn draw(icon: Icon, m: &mut Mask) {
            let s = |m: &mut Mask, a: (f32, f32), b: (f32, f32)| stroke(m, a, b, 1.4);
            match icon {
                Icon::Capture => {
                    for (a, b) in [
                        ((2.0, 5.0), (2.0, 2.5)),
                        ((2.0, 2.5), (4.5, 2.5)),
                        ((11.5, 2.5), (14.0, 2.5)),
                        ((14.0, 2.5), (14.0, 5.0)),
                        ((14.0, 11.0), (14.0, 13.5)),
                        ((14.0, 13.5), (11.5, 13.5)),
                        ((4.5, 13.5), (2.0, 13.5)),
                        ((2.0, 13.5), (2.0, 11.0)),
                    ] {
                        s(m, a, b);
                    }
                }
                Icon::FullScreen => {
                    rect_outline(m, 1.5, 2.5, 13.0, 9.0, 1.5);
                    s(m, (5.5, 14.0), (10.5, 14.0));
                }
                Icon::Record => {
                    ring(m, 8.0, 8.0, 5.5, 1.4);
                    disc(m, 8.0, 8.0, 2.0);
                }
                Icon::Stop => {
                    ring(m, 8.0, 8.0, 5.5, 1.4);
                    let k = m.k;
                    let sq = Mask::rrect(m.w, m.h, (5.8 * k, 5.8 * k, 4.4 * k, 4.4 * k), 0.8 * k);
                    for (a, b) in m.a.iter_mut().zip(&sq.a) {
                        *a = a.max(*b);
                    }
                }
                Icon::Cancel => {
                    ring(m, 8.0, 8.0, 5.5, 1.4);
                    s(m, (6.0, 6.0), (10.0, 10.0));
                    s(m, (10.0, 6.0), (6.0, 10.0));
                }
                Icon::Annotate => {
                    for (a, b) in [
                        ((3.0, 13.0), (4.0, 9.5)),
                        ((4.0, 9.5), (10.5, 3.0)),
                        ((10.5, 3.0), (12.5, 5.0)),
                        ((12.5, 5.0), (6.0, 11.5)),
                        ((6.0, 11.5), (3.0, 13.0)),
                    ] {
                        s(m, a, b);
                    }
                }
                Icon::Settings => {
                    ring(m, 8.0, 8.0, 2.2, 1.4);
                    for (a, b) in [
                        ((8.0, 1.8), (8.0, 3.8)),
                        ((8.0, 12.2), (8.0, 14.2)),
                        ((1.8, 8.0), (3.8, 8.0)),
                        ((12.2, 8.0), (14.2, 8.0)),
                        ((3.6, 3.6), (5.0, 5.0)),
                        ((11.0, 11.0), (12.4, 12.4)),
                        ((3.6, 12.4), (5.0, 11.0)),
                        ((11.0, 5.0), (12.4, 3.6)),
                    ] {
                        s(m, a, b);
                    }
                }
                Icon::Update => {
                    for (a, b) in [
                        ((8.0, 2.0), (8.0, 10.0)),
                        ((5.0, 7.0), (8.0, 10.0)),
                        ((8.0, 10.0), (11.0, 7.0)),
                        ((3.0, 13.0), (13.0, 13.0)),
                    ] {
                        s(m, a, b);
                    }
                }
                Icon::Info => {
                    ring(m, 8.0, 8.0, 6.0, 1.4);
                    disc(m, 8.0, 5.2, 1.0);
                    s(m, (8.0, 7.6), (8.0, 11.2));
                }
                Icon::Quit => {
                    s(m, (8.0, 2.0), (8.0, 7.0));
                    cover(m, |px, py| {
                        let (dx, dy) = (px - 8.0, py - 9.0);
                        let d = (dx * dx + dy * dy).sqrt();
                        (d - 5.0).abs() <= 0.7 && !(dy < -2.0 && dx.abs() < 3.6)
                    });
                }
            }
        }
    }

    pub mod widgets {
        use std::sync::Arc;

        use flashrail_core::display_map::to_device;

        use crate::ui::capture::pixels::{mix, PixelWriter};
        use crate::ui::capture::text_ui::{self, Curve, Style, Weight};

        use super::paint::{self, BoxSpec, Cache, Mask, Rgba, Sprite};
        use super::{Look, Scheme};

        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum State {
            Rest,
            Hover,
            Pressed,
            Disabled,
        }

        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum Key {
            Tile {
                w: i32,
                h: i32,
                on: u32,
            },
            Slab {
                w: i32,
                h: i32,
            },
            Ghost {
                w: i32,
                h: i32,
                state: State,
            },
            White {
                w: i32,
                h: i32,
                state: State,
            },
            Key {
                w: i32,
                h: i32,
                small: bool,
            },
            Chip {
                w: i32,
                h: i32,
                picked: bool,
                state: State,
            },
            PanelChip {
                w: i32,
                h: i32,
                picked: bool,
                state: State,
            },
            SwitchTrack {
                on: bool,
            },
            Knob {
                on: bool,
            },
            Well {
                w: i32,
                h: i32,
            },
            Track {
                w: i32,
                h: i32,
            },
            Segment {
                w: i32,
                h: i32,
            },
            Swatch {
                scheme: Scheme,
                picked: bool,
                hovered: bool,
            },
            FocusRing {
                w: i32,
                h: i32,
                r: i32,
            },
        }

        pub type Sprites = Cache<(Key, Look)>;

        pub fn sprite(cache: &mut Sprites, key: Key, look: Look) -> Arc<Sprite> {
            let key = sane(key);
            let k = cache.k();
            cache.get(&(key, look), || build(key, look, k))
        }

        fn sane(key: Key) -> Key {
            let d = |v: i32| v.clamp(1, 8192);
            match key {
                Key::Tile { w, h, on } => Key::Tile {
                    w: d(w),
                    h: d(h),
                    on,
                },
                Key::Slab { w, h } => Key::Slab { w: d(w), h: d(h) },
                Key::Ghost { w, h, state } => Key::Ghost {
                    w: d(w),
                    h: d(h),
                    state,
                },
                Key::White { w, h, state } => Key::White {
                    w: d(w),
                    h: d(h),
                    state,
                },
                Key::Key { w, h, small } => Key::Key {
                    w: d(w),
                    h: d(h),
                    small,
                },
                Key::Chip {
                    w,
                    h,
                    picked,
                    state,
                } => Key::Chip {
                    w: d(w),
                    h: d(h),
                    picked,
                    state,
                },
                Key::PanelChip {
                    w,
                    h,
                    picked,
                    state,
                } => Key::PanelChip {
                    w: d(w),
                    h: d(h),
                    picked,
                    state,
                },
                Key::Well { w, h } => Key::Well { w: d(w), h: d(h) },
                Key::Track { w, h } => Key::Track { w: d(w), h: d(h) },
                Key::Segment { w, h } => Key::Segment { w: d(w), h: d(h) },
                Key::FocusRing { w, h, r } => Key::FocusRing {
                    w: d(w),
                    h: d(h),
                    r: r.clamp(0, 64),
                },
                k => k,
            }
        }

        fn w(a: f32) -> Rgba {
            Rgba::white(a)
        }
        fn hex(c: u32) -> Rgba {
            Rgba::hex(c)
        }

        fn over_glass(tint: u32, step: u32) -> f32 {
            let (g, s) = ((tint & 0xFF) as f32, (step & 0xFF) as f32);
            ((s - g) / (255.0 - g)).clamp(0.0, 1.0)
        }

        pub(crate) fn build(key: Key, look: Look, k: f32) -> Sprite {
            use super::spectral::{self as sp, snap};
            let boxed = |w: f32, h: f32, r: f32, top: Rgba, bottom: Rgba| {
                BoxSpec::new(w, h, r, top, bottom).at(k)
            };
            match key {
                Key::Tile { w: bw, h: bh, on } => {
                    let step = over_glass(
                        on,
                        if look.black() {
                            look.elevated()
                        } else {
                            snap::GROUP
                        },
                    );
                    let (top, foot) = (
                        w(step + snap::GROUP_LIFT),
                        w((step - snap::GROUP_SINK).max(0.0)),
                    );
                    let mut s = boxed(bw as f32, bh as f32, super::radius::TILE, top, foot);
                    s.border = Some((w(snap::GROUP_RING.0), w(snap::GROUP_RING.1)));
                    s.render()
                }
                Key::Slab { w: bw, h: bh } => boxed(
                    bw as f32,
                    bh as f32,
                    super::radius::ROW,
                    w(snap::ROW_HOVER),
                    w(snap::ROW_HOVER),
                )
                .render(),
                Key::Ghost {
                    w: bw,
                    h: bh,
                    state,
                } => {
                    let fill = match state {
                        State::Hover => snap::INTERACTIVE_HOVER,
                        State::Pressed => look.selected(),
                        State::Rest => snap::INTERACTIVE,
                        State::Disabled => look.elevated(),
                    };
                    let mut s = boxed(
                        bw as f32,
                        bh as f32,
                        snap::radius::CONTROL,
                        hex(fill),
                        hex(fill),
                    );
                    if state != State::Disabled {
                        s.border = Some((w(snap::CONTROL_RING.0), w(snap::CONTROL_RING.1)));
                    }
                    s.render()
                }
                Key::White {
                    w: bw,
                    h: bh,
                    state,
                } => white(bw, bh, state, look.scheme, snap::radius::CONTROL, k),
                Key::Key { w: bw, h: bh, .. } => {
                    let face = hex(snap::KEY_FACE);
                    let mut s = boxed(bw as f32, bh as f32, super::radius::KEY, face, face);
                    s.border = Some((hex(look.border()), hex(sp::EDGE_LIT)));
                    s.render()
                }
                Key::Chip {
                    w: bw,
                    h: bh,
                    picked,
                    state,
                } => chip(
                    bw,
                    bh,
                    picked,
                    state,
                    (snap::CHIP_IDLE, snap::CHIP_HOVER),
                    k,
                ),
                Key::PanelChip {
                    w: bw,
                    h: bh,
                    picked,
                    state,
                } => chip(
                    bw,
                    bh,
                    picked,
                    state,
                    (snap::PANEL_CHIP_IDLE, snap::PANEL_CHIP_HOVER),
                    k,
                ),
                Key::SwitchTrack { on } => {
                    if on {
                        let face = if look.scheme == Scheme::Mono {
                            snap::SWITCH_ON
                        } else {
                            look.scheme.white_stops().0
                        };
                        boxed(38.0, 22.0, 11.0, hex(face), hex(face)).render()
                    } else {
                        let well = if look.black() { 0x030304 } else { sp::CANVAS };
                        let mut s = boxed(38.0, 22.0, 11.0, hex(well), hex(well));
                        s.border = Some((hex(look.border()), hex(look.border())));
                        s.render()
                    }
                }
                Key::Knob { on } => {
                    let fill = match (on, look.scheme) {
                        (true, Scheme::Mono) => sp::TEXT,
                        (true, _) => sp::SURFACE,
                        _ => sp::HEADING,
                    };
                    let side = knob_side(k) as f32 / k;
                    boxed(side, side, side / 2.0, hex(fill), hex(fill)).render()
                }
                Key::Well { w: bw, h: bh } => {
                    let well = if look.black() { 0x030304 } else { sp::CANVAS };
                    let mut s = boxed(
                        bw as f32,
                        bh as f32,
                        snap::radius::CONTROL,
                        hex(well),
                        hex(well),
                    );
                    s.border = Some((hex(look.border()), hex(look.border())));
                    s.render()
                }
                Key::Track { w: bw, h: bh } => {
                    let well = if look.black() { 0x030304 } else { sp::CANVAS };
                    let mut s = boxed(
                        bw as f32,
                        bh as f32,
                        snap::radius::CONTROL,
                        hex(well),
                        hex(well),
                    );
                    let (side, top) = if look.black() {
                        (look.border(), look.border())
                    } else {
                        snap::TRACK_RING
                    };
                    s.border = Some((hex(side), hex(top)));
                    let (down, blur, shade) = snap::TRACK_SHADOW;
                    s.inset_shadow = Some((down, blur, Rgba::black(shade)));
                    s.render()
                }
                Key::Segment { w: bw, h: bh } => {
                    let (top, foot) = snap::SEGMENT;
                    let mut s = boxed(
                        bw as f32,
                        bh as f32,
                        snap::radius::SEGMENT,
                        hex(top),
                        hex(foot),
                    );
                    s.border = Some((w(snap::SEGMENT_RING.0), w(snap::SEGMENT_RING.1)));
                    s.render()
                }
                Key::Swatch {
                    scheme,
                    picked,
                    hovered,
                } => {
                    let pad = 4;
                    let size = 22 + 2 * pad;
                    let dot =
                        Mask::rrect_at(k, size, size, (pad as f32, pad as f32, 22.0, 22.0), 11.0);
                    let mut s = Sprite::new_like(&dot, pad as i32, pad as i32);
                    let c = hex(scheme.accent());
                    s.paint(&dot, &move |_, _| c);
                    if picked || hovered {
                        let (gap, width, color) = if picked {
                            (2.0, 1.5, hex(sp::TEXT))
                        } else {
                            (2.0, 1.0, w(0.25))
                        };
                        let o = pad as f32 - gap - width;
                        let outer = Mask::rrect_at(
                            k,
                            size,
                            size,
                            (o, o, 22.0 + 2.0 * (gap + width), 22.0 + 2.0 * (gap + width)),
                            11.0 + gap + width,
                        );
                        let inner = Mask::rrect_at(
                            k,
                            size,
                            size,
                            (o + width, o + width, 22.0 + 2.0 * gap, 22.0 + 2.0 * gap),
                            11.0 + gap,
                        );
                        s.paint(&outer.minus(&inner), &move |_, _| color);
                    }
                    s
                }
                Key::FocusRing { w: bw, h: bh, r } => {
                    let pad = 4;
                    let (sw, sh) = (bw as usize + 2 * pad, bh as usize + 2 * pad);
                    let o = pad as f32 - 3.0;
                    let line = paint::hair(k) / k;
                    let outer = Mask::rrect_at(
                        k,
                        sw,
                        sh,
                        (o, o, bw as f32 + 6.0, bh as f32 + 6.0),
                        r as f32 + 3.0,
                    );
                    let inner = Mask::rrect_at(
                        k,
                        sw,
                        sh,
                        (
                            o + line,
                            o + line,
                            bw as f32 + 6.0 - 2.0 * line,
                            bh as f32 + 6.0 - 2.0 * line,
                        ),
                        r as f32 + 3.0 - line,
                    );
                    let mut s = Sprite::new_like(&outer, pad as i32, pad as i32);
                    s.paint(&outer.minus(&inner), &|_, _| w(0.35));
                    s
                }
            }
        }

        fn knob_inset(k: f32) -> i32 {
            to_device(3.0, k)
        }

        pub(crate) fn knob_side(k: f32) -> i32 {
            to_device(22.0, k) - 2 * knob_inset(k)
        }

        pub fn knob_place(on: bool, k: f32) -> (i32, i32) {
            let inset = knob_inset(k);
            (
                if on {
                    to_device(38.0, k) - inset - knob_side(k)
                } else {
                    inset
                },
                inset,
            )
        }

        fn chip(
            bw: i32,
            bh: i32,
            picked: bool,
            state: State,
            (idle, hovered_c): (u32, u32),
            k: f32,
        ) -> Sprite {
            use super::spectral::snap;
            let (bw, bh) = (bw as f32, bh as f32);
            if picked {
                let face = hex(snap::CHIP_PICKED);
                let mut s = BoxSpec::new(bw, bh, super::radius::KEY, face, face).at(k);
                s.border = Some((w(snap::CHIP_RING), w(snap::CHIP_RING)));
                let mut sprite = s.render();
                if state == State::Disabled {
                    for p in sprite.px.iter_mut() {
                        for v in p.iter_mut() {
                            *v *= 0.6;
                        }
                    }
                }
                return sprite;
            }
            match state {
                State::Disabled => Sprite {
                    k,
                    ..Sprite::new(1, 1, 0, 0)
                },
                State::Hover => {
                    BoxSpec::new(bw, bh, super::radius::KEY, hex(hovered_c), hex(hovered_c))
                        .at(k)
                        .render()
                }
                _ => BoxSpec::new(bw, bh, super::radius::KEY, hex(idle), hex(idle))
                    .at(k)
                    .render(),
            }
        }

        pub(super) fn white(
            bw: i32,
            bh: i32,
            state: State,
            scheme: Scheme,
            r: f32,
            k: f32,
        ) -> Sprite {
            let p = FRINGE_ROOM;
            let m = Mask::rrect_at(
                k,
                (bw + 2 * p) as usize,
                (bh + 2 * p) as usize,
                (p as f32, p as f32, bw as f32, bh as f32),
                r,
            );
            let mut s = Sprite::new_like(&m, p, p);
            let lit = scheme == Scheme::Mono && state != State::Disabled;
            let (face, _) = scheme.white_stops();
            let fill = match (scheme, state) {
                (Scheme::Mono, State::Hover) => super::spectral::LIGHT_WHITE,
                (Scheme::Mono, State::Pressed) => super::spectral::LEGEND,
                (sc, State::Hover) => super::lift_white(sc.accent(), 0.35),
                (sc, State::Pressed) => super::lift_white(sc.accent(), 0.05),
                _ => face,
            };
            let c = hex(fill);
            s.paint(&m, &move |_, _| c);
            if lit {
                prism(&mut s, &m, bw, bh, r, true);
            }
            if state == State::Disabled {
                for px in s.px.iter_mut() {
                    for v in px.iter_mut() {
                        *v *= 0.4;
                    }
                }
            }
            s
        }

        fn prism(s: &mut Sprite, face: &Mask, bw: i32, bh: i32, r: f32, bold: bool) {
            let k = face.k;
            let reach = prism_reach(bw, bh, k);
            s.paint(face, &|x, y| {
                let (c, f) = prism_at(bw, k, x, y, reach);
                Rgba::hexa(c, 0.55 * f)
            });
            prism_edge(s, face, bw, bh, r, if bold { 2.0 } else { 1.0 });
        }

        fn prism_reach(bw: i32, bh: i32, k: f32) -> f32 {
            (bh as f32 * k * 1.1).min(bw as f32 * k * 0.7).max(1.0)
        }

        fn prism_at(bw: i32, k: f32, x: usize, y: usize, reach: f32) -> (u32, f32) {
            let pk = FRINGE_ROOM as f32 * k;
            let (qx, qy) = (pk + bw as f32 * k, pk);
            let (dx, dy) = (qx - (x as f32 + 0.5), (y as f32 + 0.5) - qy);
            let t = dy.max(0.0).atan2(dx.max(0.0)) / std::f32::consts::FRAC_PI_2;
            let fade = (1.0 - (dx * dx + dy * dy).sqrt() / reach).clamp(0.0, 1.0);
            (spectrum_loop(0.05 + 0.7 * t), fade * fade)
        }

        fn prism_edge(s: &mut Sprite, face: &Mask, bw: i32, bh: i32, r: f32, hairs: f32) {
            const SILVER: u32 = 0xC4C4CA;
            let k = face.k;
            let (pk, bwk, bhk) = (FRINGE_ROOM as f32 * k, bw as f32 * k, bh as f32 * k);
            let reach = prism_reach(bw, bh, k) * 2.2;
            let width = paint::hair(k) * hairs;
            let mut ring = Mask::rrect(
                s.w,
                s.h,
                (pk - width, pk - width, bwk + 2.0 * width, bhk + 2.0 * width),
                r * k + width,
            );
            ring.k = k;
            let ring = ring.minus(face);
            s.paint(&ring, &|x, y| {
                let (c, f) = prism_at(bw, k, x, y, reach);
                Rgba::hex(mix(SILVER, c, (f.sqrt() * 255.0).round() as u32))
            });
        }

        pub fn value_bubble(bw: i32, bh: i32, k: f32) -> Sprite {
            let p = FRINGE_ROOM;
            let r = bh as f32 / 2.0;
            let m = Mask::rrect_at(
                k,
                (bw + 2 * p) as usize,
                (bh + 2 * p) as usize,
                (p as f32, p as f32, bw as f32, bh as f32),
                r,
            );
            let mut s = Sprite::new_like(&m, p, p);
            let face = Rgba::hexa(super::spectral::snap::OVERLAY_TINT, 0.94);
            s.paint(&m, &move |_, _| face);
            prism_edge(&mut s, &m, bw, bh, r, 1.5);
            s
        }

        pub fn spectrum_loop(t: f32) -> u32 {
            use super::spectral::FRINGE;
            let n = FRINGE.len() as f32;
            let at = t.rem_euclid(1.0) * n;
            let i = at.floor() as usize % FRINGE.len();
            mix(
                FRINGE[i],
                FRINGE[(i + 1) % FRINGE.len()],
                ((at - at.floor()) * 255.0).round() as u32,
            )
        }

        const FRINGE_ROOM: i32 = 3;

        /// The main button's split-band edge: a cool band (cyan into violet, left to right) and a
        /// warm one (magenta into amber) hugging the outline just outside it, each the outline
        /// grown by the reach and moved by the shift, the cool one up and left, the warm one down
        /// and right. Strongest along the lit top, falling away down the sides to nothing at the
        /// foot; never on the face. Kept for the outline renders' "today" row.
        #[cfg(test)]
        fn fringe(s: &mut Sprite, face: &Mask, bw: i32, bh: i32, r: f32) {
            use super::spectral::{snap, FRINGE};
            let (peak, shift, reach) = snap::WHITE_FRINGE;
            let k = face.k;
            let p = FRINGE_ROOM as f32 * k;
            let (bwk, bhk) = (bw as f32 * k, bh as f32 * k);
            let (reach, shift) = (reach * k, shift * k);
            let band = |d: f32| {
                let mut m = Mask::rrect(
                    s.w,
                    s.h,
                    (
                        p - reach + d,
                        p - reach + d,
                        bwk + 2.0 * reach,
                        bhk + 2.0 * reach,
                    ),
                    r * k + reach,
                );
                m.k = k;
                m.minus(face)
            };
            let (cool, warm) = (band(-shift), band(shift));
            let across = move |x: usize| {
                (((x as f32 + 0.5 - p) / bwk.max(1.0)).clamp(0.0, 1.0) * 255.0).round() as u32
            };
            let fall = move |y: usize| {
                peak * (1.0 - ((y as f32 + 0.5 - p) / bhk.max(1.0)).clamp(0.0, 1.0)).powi(2)
            };
            s.paint(&cool, &|x, y| {
                Rgba::hexa(mix(FRINGE[0], FRINGE[1], across(x)), fall(y))
            });
            s.paint(&warm, &|x, y| {
                Rgba::hexa(mix(FRINGE[2], FRINGE[3], across(x)), fall(y))
            });
        }

        /// Outline styles for the white buttons, rendered side by side.
        #[cfg(test)]
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub(crate) enum Outline {
            /// Today's split bands.
            Split,
            /// A crisp hairline ring, the spectrum running once round it.
            Ring,
            /// The same ring lit along the top, fading out down the sides.
            LitTop,
            /// A ring a step wider with a soft glow of the spectrum outside it.
            Halo,
            /// The ring two hairlines wide, at full strength.
            Bold,
            /// The spectrum in the face's top right corner, fading into the white.
            Corner,
            /// The corner's sheen with the edge lit there too, both fading away from it along
            /// the top and down the side.
            CornerRing,
            /// The corner's sheen inside a clean border all round that turns into the spectrum
            /// at the corner, a hairline wide or (`true`) two.
            CleanEdge(bool),
        }

        /// The main button's face, `bw` by `bh` at `k`, in `outline` instead of the split fringe
        /// (Mono, at rest), for the outline renders.
        #[cfg(test)]
        pub(crate) fn white_with(bw: i32, bh: i32, k: f32, outline: Outline) -> Sprite {
            use super::spectral::snap;
            let p = FRINGE_ROOM;
            let r = snap::radius::CONTROL;
            let m = Mask::rrect_at(
                k,
                (bw + 2 * p) as usize,
                (bh + 2 * p) as usize,
                (p as f32, p as f32, bw as f32, bh as f32),
                r,
            );
            let mut s = Sprite::new_like(&m, p, p);
            let (pk, bwk, bhk) = (p as f32 * k, bw as f32 * k, bh as f32 * k);
            let (cx, cy) = (pk + bwk / 2.0, pk + bhk / 2.0);
            // Round the outline: the angle about the middle on the box squared up.
            let round = move |x: usize, y: usize| {
                let (dx, dy) = (
                    (x as f32 + 0.5 - cx) / bwk.max(1.0),
                    (y as f32 + 0.5 - cy) / bhk.max(1.0),
                );
                (dy.atan2(dx) / std::f32::consts::TAU + 0.625).rem_euclid(1.0)
            };
            let (sw, sh) = (s.w, s.h);
            let ring = |width: f32| {
                let mut g = Mask::rrect(
                    sw,
                    sh,
                    (
                        pk - width,
                        pk - width,
                        bwk + 2.0 * width,
                        bhk + 2.0 * width,
                    ),
                    r * k + width,
                );
                g.k = k;
                g.minus(&m)
            };
            let line = paint::hair(k);
            match outline {
                Outline::Split => fringe(&mut s, &m, bw, bh, r),
                Outline::Ring => {
                    let g = ring(line);
                    s.paint(&g, &|x, y| Rgba::hexa(spectrum_loop(round(x, y)), 0.9));
                }
                Outline::Bold => {
                    let g = ring(2.0 * line);
                    s.paint(&g, &|x, y| Rgba::hexa(spectrum_loop(round(x, y)), 1.0));
                }
                Outline::Corner | Outline::CornerRing | Outline::CleanEdge(_) => {}
                Outline::LitTop => {
                    let g = ring(line);
                    let fall = move |y: usize| {
                        (1.0 - ((y as f32 + 0.5 - pk) / (bhk * 0.75).max(1.0)).clamp(0.0, 1.0))
                            .powf(1.5)
                    };
                    s.paint(&g, &|x, y| {
                        Rgba::hexa(
                            spectrum_loop((x as f32 + 0.5 - pk) / bwk.max(1.0) * 0.8),
                            0.95 * fall(y),
                        )
                    });
                }
                Outline::Halo => {
                    let glow = ring(2.5 * k).blurred(1.5 * k);
                    s.paint(&glow, &|x, y| Rgba::hexa(spectrum_loop(round(x, y)), 0.35));
                    let g = ring(line);
                    s.paint(&g, &|x, y| Rgba::hexa(spectrum_loop(round(x, y)), 0.85));
                }
            }
            let c = hex(Scheme::Mono.white_stops().0);
            s.paint(&m, &move |_, _| c);
            if let Outline::CleanEdge(bold) = outline {
                prism(&mut s, &m, bw, bh, r, bold);
            }
            if matches!(outline, Outline::Corner | Outline::CornerRing) {
                // From the top right corner: the spectrum across the quarter turn (cyan along
                // the top into amber down the side), strongest at the corner and gone a little
                // past the middle of the face.
                let (qx, qy) = (pk + bwk, pk);
                let reach = (bhk * 1.1).min(bwk * 0.7).max(1.0);
                let at = move |x: usize, y: usize, reach: f32| {
                    let (dx, dy) = (qx - (x as f32 + 0.5), (y as f32 + 0.5) - qy);
                    let t = dy.max(0.0).atan2(dx.max(0.0)) / std::f32::consts::FRAC_PI_2;
                    let fade = (1.0 - (dx * dx + dy * dy).sqrt() / reach).clamp(0.0, 1.0);
                    (spectrum_loop(0.05 + 0.7 * t), fade * fade)
                };
                s.paint(&m, &|x, y| {
                    let (c, f) = at(x, y, reach);
                    Rgba::hexa(c, 0.55 * f)
                });
                if outline == Outline::CornerRing {
                    let g = ring(2.0 * line);
                    s.paint(&g, &|x, y| {
                        let (c, f) = at(x, y, reach * 1.8);
                        Rgba::hexa(c, f.sqrt())
                    });
                }
            }
            s
        }

        pub const DIM: f32 = 0.45;

        pub fn segment_style() -> Style {
            Style::new(12.5, Weight::Medium)
        }

        #[allow(clippy::type_complexity)]
        pub fn segment_rects(
            words: &[&str],
            right: i32,
            mid: i32,
        ) -> ((i32, i32, i32, i32), Vec<(i32, i32, i32, i32)>) {
            let widths: Vec<i32> = words
                .iter()
                .map(|w| text_ui::width(w, segment_style()).ceil() as i32 + 28)
                .collect();
            let well_w = widths.iter().sum::<i32>() + 8;
            let well = (right - well_w, mid - 17, well_w, 34);
            let mut x = well.0 + 4;
            let segs = widths
                .iter()
                .map(|w| {
                    let r = (x, well.1 + 4, *w, 26);
                    x += w;
                    r
                })
                .collect();
            (well, segs)
        }

        #[allow(clippy::too_many_arguments)]
        pub fn segmented(
            out: &mut dyn PixelWriter,
            cache: &mut Sprites,
            look: Look,
            right: i32,
            mid: i32,
            words: &[&str],
            picked: usize,
            active_idx: Option<usize>,
            off: bool,
        ) -> Vec<(i32, i32, i32, i32)> {
            let fade = if off { DIM } else { 1.0 };
            let (well, segs) = segment_rects(words, right, mid);
            paint::blit(
                out,
                &sprite(cache, Key::Track { w: well.2, h: 34 }, look),
                well.0,
                well.1,
                fade,
            );
            for (i, (r, word)) in segs.iter().zip(words).enumerate() {
                let is_picked = i == picked;
                if is_picked {
                    paint::blit(
                        out,
                        &sprite(cache, Key::Segment { w: r.2, h: r.3 }, look),
                        r.0,
                        r.1,
                        fade,
                    );
                }
                let color = if off && is_picked {
                    super::text::HINT
                } else if off {
                    super::text::DISABLED
                } else if is_picked || active_idx == Some(i) {
                    super::text::PRIMARY
                } else {
                    super::text::NAV_IDLE
                };
                let style = segment_style();
                let w = text_ui::width(word, style);
                let top = r.1 + ((r.3 as f32 - text_ui::line_height(style)) / 2.0).round() as i32;
                text_ui::draw_top(
                    out,
                    r.0 as f32 + ((r.2 as f32 - w) / 2.0).round(),
                    top,
                    word,
                    style,
                    color,
                    Curve::Light,
                );
            }
            segs
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub enum Scheme {
        Mono,
        Pink,
        Green,
        Cyan,
        Yellow,
        Orange,
    }

    impl Scheme {
        pub const ALL: [Scheme; 6] = [
            Scheme::Mono,
            Scheme::Pink,
            Scheme::Green,
            Scheme::Cyan,
            Scheme::Yellow,
            Scheme::Orange,
        ];

        pub fn name(self) -> &'static str {
            match self {
                Scheme::Mono => "Mono",
                Scheme::Pink => "Pink",
                Scheme::Green => "Green",
                Scheme::Cyan => "Cyan",
                Scheme::Yellow => "Yellow",
                Scheme::Orange => "Orange",
            }
        }

        pub fn parse(s: &str) -> Scheme {
            Scheme::ALL
                .into_iter()
                .find(|c| c.name().eq_ignore_ascii_case(s.trim()))
                .unwrap_or(Scheme::Mono)
        }

        pub fn accent(self) -> u32 {
            match self {
                Scheme::Mono => spectral::TEXT,
                Scheme::Pink => 0xFC0C7A,
                Scheme::Green => 0x2BE38A,
                Scheme::Cyan => 0x2CC7EC,
                Scheme::Yellow => 0xF5CB3A,
                Scheme::Orange => 0xFF7A1F,
            }
        }

        pub fn warn(self) -> u32 {
            match self {
                Scheme::Yellow => 0xFF8A3D,
                Scheme::Orange => 0xFFE23D,
                _ => 0xFFB020,
            }
        }

        pub fn danger(self) -> u32 {
            match self {
                Scheme::Pink => 0xFF6A33,
                Scheme::Yellow => 0xFF4D6A,
                Scheme::Orange => 0xFF3B5C,
                _ => 0xFF5C3A,
            }
        }

        pub fn ok(self) -> u32 {
            match self {
                Scheme::Green => 0x7FD7FF,
                _ => 0x3DF5C8,
            }
        }

        pub fn white_stops(self) -> (u32, u32) {
            let face = match self {
                Scheme::Mono => spectral::TEXT,
                s => lift_white(s.accent(), 0.20),
            };
            (face, face)
        }

        pub fn on_white(self) -> u32 {
            spectral::SURFACE
        }
    }

    pub fn lift_white(c: u32, t: f32) -> u32 {
        let ch = |s: u32| {
            let v = ((c >> s) & 0xFF) as f32;
            ((v + (255.0 - v) * t).round() as u32) << s
        };
        ch(16) | ch(8) | ch(0)
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub enum Background {
        Soft,
        Black,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub struct Look {
        pub scheme: Scheme,
        pub background: Background,
    }

    impl Look {
        pub const EDITOR: Look = Look {
            scheme: Scheme::Mono,
            background: Background::Soft,
        };

        pub fn black(self) -> bool {
            self.background == Background::Black
        }

        pub fn glass(self) -> spectral::Glass {
            if self.black() {
                spectral::snap::BLACK
            } else {
                spectral::snap::WINDOW_GLASS
            }
        }

        pub fn menu_glass(self) -> spectral::Glass {
            if self.black() {
                spectral::snap::BLACK
            } else {
                spectral::snap::SECONDARY
            }
        }

        pub fn elevated(self) -> u32 {
            if self.black() {
                spectral::snap::BLACK_ELEVATED
            } else {
                spectral::ELEVATED
            }
        }

        pub fn selected(self) -> u32 {
            if self.black() {
                spectral::snap::BLACK_SELECTED
            } else {
                spectral::SELECTED
            }
        }

        pub fn border(self) -> u32 {
            if self.black() {
                spectral::snap::BLACK_BORDER
            } else {
                spectral::BORDER
            }
        }

        pub fn window_body(self) -> (u32, u32) {
            let t = self.glass().tint;
            (t, t)
        }

        pub fn menu_body(self) -> (u32, u32) {
            let t = self.menu_glass().tint;
            (t, t)
        }

        pub fn tile(self) -> (u32, u32) {
            (self.elevated(), self.elevated())
        }

        pub fn page(self) -> u32 {
            self.glass().tint
        }
    }

    pub mod text {
        use super::spectral::{self, snap};
        pub const PRIMARY: u32 = spectral::TEXT;
        pub const MENU: u32 = spectral::TEXT;
        pub const ACTION: u32 = spectral::TEXT_2;
        pub const SUBLINE: u32 = spectral::TEXT_2;
        pub const NAV_IDLE: u32 = spectral::TEXT_2;
        pub const CAPTION: u32 = spectral::HEADING;
        pub const ICON: u32 = spectral::HEADING;
        pub const HINT: u32 = snap::HINT;
        pub const STEP_IDLE: u32 = snap::STEP_IDLE;
        pub const DISABLED: u32 = snap::DISABLED;
        pub const DISABLED_CONTROL: u32 = snap::DISABLED_TEXT;
        pub const SELECTED: u32 = spectral::TEXT;
        pub const GHOST: u32 = spectral::LEGEND;
        pub const KEY: u32 = spectral::LEGEND;
        pub const SMALL_KEY: u32 = spectral::LEGEND;
        pub const CHIP: u32 = spectral::TEXT_2;
    }

    pub mod radius {
        pub const WINDOW: f32 = 12.0;
        pub const MENU: f32 = super::spectral::radius::POPOVER;
        pub const TILE: f32 = 8.0;
        pub const ROW: f32 = super::spectral::radius::ROW;
        pub const KEY: f32 = super::spectral::radius::KEY;
    }

    pub fn window_body(out: &mut dyn PixelWriter, look: Look) {
        let (w, h) = out.size();
        let tint = look.glass().tint;
        for y in 0..h {
            out.fill_run(0, w, y, tint);
        }
    }

    pub fn lighten(out: &mut dyn PixelWriter, x: i32, y: i32, w: i32, h: i32, a: f32) {
        let drawn = on_device(out, |dev, s, o| {
            let mut r = to_device_rect((x, y, w, h), s);
            let line = paint::hair(s) as i32;
            if h == 1 && w > 1 {
                r.3 = line;
            }
            if w == 1 {
                r.2 = line;
            }
            lighten(dev, r.0 + o.0, r.1 + o.1, r.2, r.3, a);
        });
        if drawn.is_some() {
            return;
        }
        let (fw, fh) = out.size();
        let k = (a * 255.0).round() as u32;
        for py in y.max(0)..(y + h).min(fh) {
            for px in x.max(0)..(x + w).min(fw) {
                let under = out.read(px, py);
                out.put(px, py, mix(under, 0xFFFFFF, k));
            }
        }
    }

    pub fn fingerprint(px: &[u32]) -> u64 {
        px.iter()
            .flat_map(|p| p.to_le_bytes())
            .fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
                (h ^ b as u64).wrapping_mul(0x0100_0000_01b3)
            })
    }

    static CURRENT: AtomicU8 = AtomicU8::new(0);

    /// The look the dialogs draw with.
    pub fn current() -> Look {
        let v = CURRENT.load(Ordering::Relaxed);
        Look {
            scheme: Scheme::ALL
                .get((v & 0x7F) as usize)
                .copied()
                .unwrap_or(Scheme::Mono),
            background: if v & 0x80 != 0 {
                Background::Black
            } else {
                Background::Soft
            },
        }
    }

    /// Take `look` from every dialog's next frame.
    pub fn apply(look: Look) {
        let i = Scheme::ALL
            .iter()
            .position(|s| *s == look.scheme)
            .unwrap_or(0) as u8;
        CURRENT.store(
            i | if look.black() { 0x80 } else { 0 },
            Ordering::Relaxed,
        );
    }

    /// Held by every test that flips the global look ([`apply`]), so tests on other threads
    /// never see it change mid-check.
    #[cfg(test)]
    pub(crate) fn test_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub mod strip {
        use super::paint::Mask;

        /// A one-stroke icon line from `a` to `b`, `width` thick, anti-aliased: in logical
        /// pixels, drawn at the mask's scale.
        pub fn stroke(m: &mut Mask, a: (f32, f32), b: (f32, f32), width: f32) {
            super::icon::stroke(m, a, b, width);
        }
    }

    /// Busy words and the reading tags' glyphs.
    ///
    /// Busy words stay white while a soft, narrow spectral band passes through them from left
    /// to right: one pass in [`PASS`], then [`REST`] of plain white before the next. The band
    /// takes the white at most 60 % of the way to the spectrum, so the words read at its peak.
    /// While Windows animations are off they are plain white.
    ///
    /// The glyphs replace the old command-line prompt ("> QR --open") on the reading modes'
    /// tags: what the tag is about, drawn before plain words.
    pub mod busy {
        use std::time::{Duration, Instant};

        use crate::ui::capture::pixels::{mix, on_device, PixelWriter, Pixels, Scaled};
        use crate::ui::capture::text_ui::{self, Curve, Style};

        use super::paint::Mask;
        use super::widgets::spectrum_loop;

        /// One pass of the band through the words, and the plain white after it.
        pub const PASS: Duration = Duration::from_millis(2000);
        pub const REST: Duration = Duration::from_millis(1200);
        /// The sweep's frame pace while the band passes.
        pub const FRAME: Duration = Duration::from_millis(33);

        /// Past the words' end: the band is far enough right that none of it shows.
        const PAST: f32 = 1.25;
        /// The band's half width, as a share of the words' width.
        const HALF: f32 = 0.16;
        /// The most the band takes the white toward the spectrum.
        const PEAK: f32 = 0.6;

        /// How far through its pass the band is `t` after the words went busy: 0
        /// to 1 across the words over [`PASS`], then past their end for [`REST`].
        pub fn phase(t: Duration) -> f32 {
            let cycle = (PASS + REST).as_secs_f32();
            (t.as_secs_f32() % cycle / PASS.as_secs_f32()).min(PAST)
        }

        /// The band's phase `t` after the words went busy, or `None` (plain white)
        /// while Windows animations are off.
        pub fn sweep(t: Duration) -> Option<f32> {
            animations_on().then(|| phase(t))
        }

        /// The sweep's frame `t` after the words went busy: a new one each
        /// [`FRAME`] while the band passes, held through the rest; one value
        /// always while animations are off. A window redraws when it changes.
        pub fn frame_key(t: Duration) -> u32 {
            frame_key_at(t, animations_on())
        }

        /// [`frame_key`] with animations `on` or off.
        fn frame_key_at(t: Duration, on: bool) -> u32 {
            if !on {
                return 0;
            }
            let cycle = (PASS + REST).as_millis();
            let (n, at) = ((t.as_millis() / cycle) as u32, t.as_millis() % cycle);
            let step = if at < PASS.as_millis() {
                (at / FRAME.as_millis()) as u32 + 1
            } else {
                0
            };
            n.wrapping_mul(1000).wrapping_add(step)
        }

        /// When [`frame_key`] next changes after `now` for words busy since
        /// `since`; `None` while animations are off.
        pub fn next_change(since: Instant, now: Instant) -> Option<Instant> {
            next_change_at(since, now, animations_on())
        }

        /// [`next_change`] with animations `on` or off.
        fn next_change_at(since: Instant, now: Instant, on: bool) -> Option<Instant> {
            if !on {
                return None;
            }
            let cycle = (PASS + REST).as_nanos();
            let at = now.saturating_duration_since(since).as_nanos() % cycle;
            let frame = FRAME.as_nanos();
            let wait = if at < PASS.as_nanos() {
                frame - at % frame
            } else {
                cycle - at
            };
            Some(now + Duration::from_nanos(wait as u64))
        }

        /// Windows' "Animation effects" (`SPI_GETCLIENTAREAANIMATION`): on unless
        /// it says off.
        pub fn animations_on() -> bool {
            #[cfg(windows)]
            {
                use windows::core::BOOL;
                use windows::Win32::UI::WindowsAndMessaging::{
                    SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION,
                    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
                };
                let mut on = BOOL(1);
                // SAFETY: `on` outlives the call and is the BOOL this action fills.
                let read = unsafe {
                    SystemParametersInfoW(
                        SPI_GETCLIENTAREAANIMATION,
                        0,
                        Some((&mut on as *mut BOOL).cast()),
                        SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
                    )
                };
                read.is_err() || on.as_bool()
            }
            #[cfg(not(windows))]
            {
                true
            }
        }

        /// The band's colour and strength at `u` along the words (0 at their left
        /// edge, 1 at their right) at `phase`: cyan at its leading edge into amber
        /// at its tail, strongest at its middle.
        fn band(u: f32, phase: f32) -> (u32, f32) {
            // From just before the words to just past them, so a pass starts and
            // ends on plain white with no jump.
            let centre = -0.35 + 1.7 * phase;
            let d = (u - centre) / HALF;
            let tint = spectrum_loop(0.05 + 0.7 * ((1.0 - d) / 2.0).clamp(0.0, 1.0));
            (tint, PEAK * (-d * d).exp())
        }

        /// `s` in `style` from `x`, its line's top at `top`, in `color`; with
        /// `sweep` (from [`sweep`]) the band passing through it. Returns its advance,
        /// as `text_ui::draw_top` does.
        pub fn draw_top(
            out: &mut dyn PixelWriter,
            x: f32,
            top: i32,
            s: &str,
            style: Style,
            color: u32,
            sweep: Option<f32>,
        ) -> f32 {
            let Some(phase) = sweep.filter(|p| *p < PAST) else {
                return text_ui::draw_top(out, x, top, s, style, color, Curve::Light);
            };
            let advance = text_ui::width(s, style);
            let paint = |dev: &mut dyn PixelWriter, k: f32, o: (i32, i32)| {
                // The words white on black: their coverage, rasterized through the
                // frame's own logical-to-device mapping (the cover's device pixel
                // `(cx, cy)` is the frame's `(bx + cx, by + cy)`), so they land on
                // exactly the pixels the plain path draws and never jump as the
                // band comes and goes at a fractional scale.
                const MARGIN: i32 = 3;
                let (left, right) = (o.0 as f32 + x * k, o.0 as f32 + (x + advance) * k);
                let lh = text_ui::line_height(style);
                let (bx, by) = (
                    left.floor() as i32 - MARGIN,
                    o.1 + (top as f32 * k).floor() as i32 - MARGIN,
                );
                let dw = ((right.ceil() as i32 + MARGIN) - bx).max(1) as usize;
                let dh = (((lh * k).ceil() as i32) + 2 * MARGIN + 1).max(1) as usize;
                let mut cover = vec![0u32; dw * dh];
                {
                    let mut px = Pixels::new(&mut cover, dw, dh);
                    let size = (
                        (x + advance).ceil() as i32 + MARGIN,
                        top + lh.ceil() as i32 + MARGIN,
                    );
                    let mut at = Scaled::at(&mut px, k, (o.0 - bx, o.1 - by), size);
                    text_ui::draw_top(&mut at, x, top, s, style, 0xFF_FF_FF, Curve::Light);
                }
                let span = (right - left).max(1.0);
                let (fw, fh) = dev.size();
                for cy in 0..dh {
                    for cx in 0..dw {
                        let a = cover[cy * dw + cx] & 0xFF;
                        if a == 0 {
                            continue;
                        }
                        let (px, py) = (bx + cx as i32, by + cy as i32);
                        if px < 0 || py < 0 || px >= fw || py >= fh {
                            continue;
                        }
                        let (tint, strength) = band((px as f32 + 0.5 - left) / span, phase);
                        let c = mix(color, tint, (strength * 255.0).round() as u32);
                        let under = dev.read(px, py);
                        dev.put(px, py, mix(under, c, a));
                    }
                }
            };
            if on_device(out, |dev, k, o| paint(dev, k, o)).is_none() {
                paint(out, 1.0, (0, 0));
            }
            advance
        }

        /// What a reading tag is about.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum Glyph {
            /// Reading text: three lines of it.
            Text,
            /// A QR code: three finder squares and a dot.
            Qr,
            /// A scrolling capture: an arrow down.
            Scroll,
        }

        /// The glyph's side on a tag.
        pub const GLYPH: i32 = 14;

        /// `g` in `color`, `side` square, its top left at `(x, y)`; drawn on a
        /// 14-unit grid at the frame's scale.
        pub fn glyph(out: &mut dyn PixelWriter, g: Glyph, (x, y): (i32, i32), side: usize, color: u32) {
            use super::{icon, strip};
            let mut m = Mask::new_at(side, side, out.scale());
            let u = side as f32 / 14.0;
            match g {
                Glyph::Text => {
                    for (y0, len) in [(3.0, 12.0), (7.0, 12.0), (11.0, 7.5)] {
                        strip::stroke(&mut m, (u, y0 * u), ((1.0 + len) * u, y0 * u), 1.6 * u);
                    }
                }
                Glyph::Qr => {
                    for (cx, cy) in [(1.0, 1.0), (8.5, 1.0), (1.0, 8.5)] {
                        icon::rect_outline(&mut m, cx * u, cy * u, 4.5 * u, 4.5 * u, 0.8 * u);
                    }
                    for (cx, cy) in [(3.25, 3.25), (10.75, 3.25), (3.25, 10.75)] {
                        icon::disc(&mut m, cx * u, cy * u, 0.9 * u);
                    }
                    icon::disc(&mut m, 11.0 * u, 11.0 * u, 1.5 * u);
                }
                Glyph::Scroll => {
                    strip::stroke(&mut m, (7.0 * u, 1.5 * u), (7.0 * u, 12.0 * u), 1.6 * u);
                    strip::stroke(&mut m, (3.0 * u, 8.0 * u), (7.0 * u, 12.0 * u), 1.6 * u);
                    strip::stroke(&mut m, (11.0 * u, 8.0 * u), (7.0 * u, 12.0 * u), 1.6 * u);
                }
            }
            icon::blit_mask(out, &m, x, y, color);
        }

        #[cfg(test)]
        mod tests {
            use super::*;
            use crate::ui::capture::text_ui::Weight;

            #[test]
            fn a_pass_crosses_the_words_then_rests_plain() {
                assert_eq!(phase(Duration::ZERO), 0.0);
                assert!((phase(PASS / 2) - 0.5).abs() < 1e-3);
                // Resting: the band is past the words, so none of it shows.
                assert_eq!(phase(PASS + REST / 2), PAST);
                let (_, end) = band(1.0, PAST);
                assert!(end < 0.01, "{end}");
                // The next pass starts over.
                assert!(phase(PASS + REST + Duration::from_millis(1)) < 0.01);
            }

            #[test]
            fn the_band_peaks_at_sixty_percent_inside_the_words() {
                let peak = (0..=100)
                    .map(|i| band(i as f32 / 100.0, 0.5).1)
                    .fold(0.0f32, f32::max);
                assert!((peak - PEAK).abs() < 0.01, "{peak}");
                // A pass starts before the words and ends past them, so neither end
                // of it shows a jump from plain white.
                assert!(band(0.0, 0.0).1 < 0.01);
                assert!(band(1.0, 1.0).1 < 0.01);
            }

            #[test]
            fn frames_step_through_the_pass_and_hold_through_the_rest() {
                let at = |ms: u64| frame_key_at(Duration::from_millis(ms), true);
                assert_ne!(at(0), at(40));
                assert_eq!(at(2100), at(3100), "held while resting");
                assert_ne!(at(3100), at(3250), "the next pass moves again");
                let since = Instant::now();
                let next = next_change_at(since, since + Duration::from_millis(10), true).unwrap();
                assert_eq!(next.duration_since(since), Duration::from_millis(33));
                let next = next_change_at(since, since + Duration::from_millis(2500), true).unwrap();
                assert_eq!(next.duration_since(since), PASS + REST);
                // Animations off: one frame, and no wake at all.
                assert_eq!(
                    frame_key_at(Duration::from_millis(40), false),
                    frame_key_at(Duration::from_millis(900), false)
                );
                assert!(next_change_at(since, since + Duration::from_millis(10), false).is_none());
            }

            /// The band's path lays the words on exactly the plain path's pixels at
            /// fractional scales too (odd places, where a pen half a device pixel
            /// off would move them), so nothing jumps as a pass starts or rests.
            #[test]
            fn the_band_path_lands_on_the_plain_paths_pixels_at_every_scale() {
                let style = Style::new(12.5, Weight::SemiBold);
                for k in [1.0f32, 1.25, 1.5, 1.75] {
                    for (x, top) in [(7.0f32, 9), (8.0, 8), (11.5, 13)] {
                        let (w, h) = (300usize, 70usize);
                        let draw = |sweep| {
                            let mut px = vec![0x00_1E_1E_22u32; w * h];
                            {
                                let mut dev = Pixels::new(&mut px, w, h);
                                let mut out = Scaled::new(&mut dev, k);
                                draw_top(
                                    &mut out,
                                    x,
                                    top,
                                    "Reading the text...",
                                    style,
                                    0xF2_F2_F4,
                                    sweep,
                                );
                            }
                            px
                        };
                        // Phase 1.2: the band path, its band too far right to tint.
                        let (plain, band) = (draw(None), draw(Some(1.2)));
                        let off = plain
                            .iter()
                            .zip(&band)
                            .map(|(a, b)| {
                                (0..3)
                                    .map(|i| {
                                        ((a >> (8 * i) & 0xFF) as i32 - (b >> (8 * i) & 0xFF) as i32)
                                            .abs()
                                    })
                                    .max()
                                    .unwrap()
                            })
                            .max()
                            .unwrap();
                        assert!(
                            off <= 2,
                            "at {k}, ({x}, {top}): the words moved ({off} levels apart)"
                        );
                    }
                }
            }

            #[test]
            fn busy_words_are_white_at_rest_and_tinted_mid_pass() {
                let (w, h) = (160usize, 30usize);
                let style = Style::new(12.5, Weight::SemiBold);
                let draw = |sweep| {
                    let mut px = vec![0x00_1E_1E_22u32; w * h];
                    draw_top(
                        &mut Pixels::new(&mut px, w, h),
                        4.0,
                        6,
                        "Reading text",
                        style,
                        0xF2_F2_F4,
                        sweep,
                    );
                    px
                };
                let plain = draw(None);
                assert_eq!(draw(Some(PAST)), plain, "resting looks plain");
                let mid = draw(Some(0.5));
                assert_ne!(mid, plain);
                // Only the words' own pixels change, and none goes dark.
                for (a, b) in plain.iter().zip(&mid) {
                    if a == &0x00_1E_1E_22 {
                        assert_eq!(b, a);
                    }
                }
            }

            #[test]
            fn every_reading_glyph_draws_inside_its_square_and_nothing_outside() {
                for g in [Glyph::Text, Glyph::Qr, Glyph::Scroll] {
                    let (w, h) = (40usize, 40usize);
                    let mut px = vec![0x00_1E_1E_22u32; w * h];
                    glyph(
                        &mut Pixels::new(&mut px, w, h),
                        g,
                        (10, 10),
                        GLYPH as usize,
                        0xF2_F2_F4,
                    );
                    let lit = px.iter().filter(|p| **p != 0x00_1E_1E_22).count();
                    assert!(lit > 10, "{g:?} is drawn");
                    for y in 0..h {
                        for x in 0..w {
                            let inside = (10..10 + GLYPH as usize).contains(&x)
                                && (10..10 + GLYPH as usize).contains(&y);
                            if !inside {
                                assert_eq!(px[y * w + x], 0x00_1E_1E_22, "{g:?} left ink at {x},{y}");
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::capture::pixels::Pixels;

    fn reference(win_w: usize, win_h: usize, shot: &Shot, sel: Option<SelRect>) -> Vec<u32> {
        let mut out = vec![0; win_w * win_h];
        for y in 0..win_h {
            for x in 0..win_w {
                let sx = x as i32 + shot.offset.0;
                let sy = y as i32 + shot.offset.1;
                let (r, g, b) = if sx >= 0
                    && sy >= 0
                    && (sx as usize) < shot.width
                    && (sy as usize) < shot.height
                {
                    let s = (sy as usize * shot.width + sx as usize) * 4;
                    (
                        shot.rgba[s] as u32,
                        shot.rgba[s + 1] as u32,
                        shot.rgba[s + 2] as u32,
                    )
                } else {
                    (0, 0, 0)
                };
                let inside = sel.is_some_and(|(x0, y0, x1, y1)| {
                    (x as i32) >= x0 && (x as i32) < x1 && (y as i32) >= y0 && (y as i32) < y1
                });
                let (r, g, b) = if inside {
                    (r, g, b)
                } else {
                    (r * 55 / 100, g * 55 / 100, b * 55 / 100)
                };
                out[y * win_w + x] = (r << 16) | (g << 8) | b;
            }
        }
        out
    }

    fn noise(w: usize, h: usize) -> Vec<u8> {
        let mut s: u32 = 0x9E37_79B9;
        (0..w * h * 4)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 17;
                s ^= s << 5;
                s as u8
            })
            .collect()
    }

    #[test]
    fn matches_the_original_through_a_drag() {
        let (sw, sh) = (61, 47);
        let rgba = noise(sw, sh);
        for offset in [(0, 0), (5, 3), (-4, -6), (9, -2)] {
            let shot = Shot {
                rgba: &rgba,
                width: sw,
                height: sh,
                offset,
            };
            let (ww, wh) = (58, 50);
            let mut b = Backdrop::default();
            let drag = [
                None,
                Some((10, 10, 11, 11)),
                Some((10, 10, 30, 25)),
                Some((10, 10, 20, 40)),
                Some((5, 2, 57, 49)),
                Some((40, 30, 70, 90)),
                Some((-8, -8, 3, 3)),
                Some((20, 20, 20, 30)),
                Some((12, 14, 33, 29)),
                None,
            ];
            for sel in drag {
                assert_eq!(
                    b.frame(ww, wh, &shot, sel),
                    &reference(ww, wh, &shot, sel)[..],
                    "offset {offset:?} sel {sel:?}"
                );
            }
            b.invalidate();
            assert_eq!(
                b.frame(ww, wh, &shot, Some((1, 1, 9, 9))),
                &reference(ww, wh, &shot, Some((1, 1, 9, 9)))[..]
            );
        }
    }

    #[test]
    fn a_ready_picture_is_used_for_its_own_frame_only() {
        let (w, h) = (61, 47);
        let rgba = noise(w, h);
        let whole = Shot {
            rgba: &rgba,
            width: w,
            height: h,
            offset: (0, 0),
        };
        let dimmed = reference(w, h, &whole, None);
        let mut b = Backdrop::ready(dimmed.clone(), w, h);
        let at = b.composed.as_ptr();
        assert_eq!(b.frame(w, h, &whole, None), &dimmed[..]);
        assert_eq!(b.composed.as_ptr(), at, "not built again");
        for sel in [
            Some((10, 10, 30, 25)),
            Some((5, 2, 57, 46)),
            Some((40, 30, 70, 90)),
            None,
        ] {
            assert_eq!(
                b.frame(w, h, &whole, sel),
                &reference(w, h, &whole, sel)[..],
                "{sel:?}"
            );
        }
        let moved = Shot {
            rgba: &rgba,
            width: w,
            height: h,
            offset: (3, 1),
        };
        let mut b = Backdrop::ready(dimmed.clone(), w, h);
        assert_eq!(
            b.frame(w, h, &moved, None),
            &reference(w, h, &moved, None)[..]
        );
        let mut b = Backdrop::ready(dimmed, w, h - 1);
        assert_eq!(
            b.frame(w, h, &whole, None),
            &reference(w, h, &whole, None)[..]
        );
    }

    #[test]
    fn snapflares_own_tokens_and_flashrail_tokens_hold() {
        use look::spectral::{self, snap, *};
        let lum = |c: u32| ((c >> 16) & 0xFF) + ((c >> 8) & 0xFF) + (c & 0xFF);
        let chroma = |c: u32| {
            let ch = [(c >> 16) & 0xFF, (c >> 8) & 0xFF, c & 0xFF];
            ch.iter().max().unwrap() - ch.iter().min().unwrap()
        };
        for c in [
            snap::HINT,
            snap::STEP_IDLE,
            snap::DISABLED,
            snap::BLACK_ELEVATED,
            snap::BLACK_SELECTED,
            snap::BLACK_BORDER,
            snap::WINDOW_GLASS.tint,
            snap::SECONDARY.tint,
            snap::OVERLAY.tint,
            snap::BLACK.tint,
        ] {
            assert!(chroma(c) <= 6, "{c:06x} has a colour cast");
        }
        assert!(
            lum(HEADING) > lum(snap::HINT)
                && lum(snap::HINT) > lum(snap::STEP_IDLE)
                && lum(snap::STEP_IDLE) > lum(snap::DISABLED)
        );
        assert!(
            lum(snap::BLACK.tint) < lum(snap::BLACK_ELEVATED)
                && lum(snap::BLACK_ELEVATED) < lum(snap::BLACK_SELECTED)
        );
        assert!(snap::NAV_HOVER < snap::ROW_HOVER && snap::ROW_HOVER < snap::TOOL_PICKED);
        assert!(snap::BAR_EDGE < snap::MENU_EDGE);
        assert_eq!(snap::REC_RED, DANGER);
        assert_eq!(
            [
                CANVAS,
                SURFACE,
                ELEVATED,
                SELECTED,
                BORDER,
                EDGE_LIT,
                HEADING,
                LEGEND,
                LIGHT_WHITE,
                BUTTON_HOVER,
            ],
            [
                0x09090b, 0x111113, 0x19191c, 0x242427, 0x2d2d31, 0x3a3a3f, 0x909096, 0xc4c4ca,
                0xffffff, 0x2a2a2e,
            ]
        );
        assert_eq!(
            spectral::MATERIAL.light,
            spectral::LIGHT[spectral::LIGHT_PICK]
        );
    }

    #[test]
    fn material_light_bevel_fringe_and_grain_invariants_hold() {
        use look::grain;
        use look::material::{bevel, fringe, light_at, reflection, run_at, spill, Run};
        use look::spectral::MATERIAL;
        let m = MATERIAL;
        let (width, height) = (750.0, 475.0);
        let top = spill(&m, width);
        let head = m.light.position * width;
        let at_head = light_at(&top, head, 0.0);
        assert!((at_head - m.light.intensity).abs() < 1e-3);
        let bottom = reflection(&m, width, height);
        let foot = light_at(&bottom, head, height);
        assert!((foot - m.light.intensity * m.bottom_reflection).abs() < 1e-3);
        let mut runs = bevel(&m, width, 1.0);
        runs.sort_by(|a, b| a.left.total_cmp(&b.left));
        for pair in runs.windows(2) {
            assert!((pair[0].left + pair[0].width - pair[1].left).abs() < 1e-3);
        }
        let f_runs = fringe(&m, width, 1.0);
        let white_at = |x: f32| {
            f_runs
                .iter()
                .filter(|r| r.colour.is_none() && r.row == 1)
                .map(|r| run_at(r, x))
                .fold(0.0, f32::max)
        };
        let strongest = f_runs
            .iter()
            .filter(|r| r.colour.is_some())
            .map(|r| r.from.max(r.to))
            .fold(0.0, f32::max);
        assert!(white_at(head) >= strongest);
        let specks = grain::specks(&top, m.light.intensity, &m, 750, 0..475, 1.0);
        assert!(!specks.is_empty());
        assert!(specks.iter().all(|s| {
            light_at(&top, s.x as f32 + 0.5, s.y as f32 + 0.5) / m.light.intensity >= grain::FLOOR
        }));
        let _ = std::mem::size_of::<Run>();
    }

    #[test]
    fn base_light_field_and_smooth_group_hold() {
        use look::base::{Expression, LightField, TOP_ROW};
        let (w, h) = (960usize, 400usize);
        let field = LightField::new(w as u32, h as u32, 1.0, Expression::Primary);
        let mut buf = vec![0u32; w * h];
        let mut out = Pixels::new(&mut buf, w, h);
        field.draw(&mut out, 0x0E0E10);
        field.draw_smooth(&mut out, 0x0E0E10, (240, 20, 480, 60));
        for y in 20..80 {
            let row: Vec<i32> = (240..720).map(|x| (buf[y * w + x] & 0xFF) as i32).collect();
            assert!(row.windows(2).all(|p| (p[0] - p[1]).abs() <= 1));
        }
        let mut sec_buf = vec![0u32; 300 * 200];
        let sec = LightField::new(300, 200, 1.0, Expression::Secondary);
        sec.draw(&mut Pixels::new(&mut sec_buf, 300, 200), 0x0E0E10);
        assert!(
            sec_buf[TOP_ROW as usize * 300 + 150] != 0x0E0E10
                && sec_buf[20 * 300 + 150] == 0x0E0E10
        );
    }

    #[test]
    fn the_frame_blur_is_flat_on_flat_soft_on_an_edge_and_still_as_it_moves() {
        use look::glass::{blur_frame, mark, premultiply, present, Faces};
        let (w, h) = (256usize, 128usize);
        let mut flat = vec![0x00405060u32; w * h];
        let f = Pixels::new(&mut flat, w, h);
        assert!(blur_frame(&f, (40, 30, 90, 50), 12.0)
            .iter()
            .all(|&c| c == 0x00405060));
        let mut edge: Vec<u32> = (0..w * h)
            .map(|i| if i % w < 128 { 0x00FFFFFF } else { 0 })
            .collect();
        let e = Pixels::new(&mut edge, w, h);
        let out = blur_frame(&e, (64, 40, 128, 20), 12.0);
        let row: Vec<i32> = (0..128)
            .map(|x| (out[10 * 128 + x] & 0xFF) as i32)
            .collect();
        assert!(row[0] > 200 && row[127] < 55);
        assert!(row.windows(2).all(|p| p[1] <= p[0] && p[0] - p[1] <= 12));
        let a = blur_frame(&e, (100, 40, 40, 10), 12.0);
        let b = blur_frame(&e, (103, 41, 40, 10), 12.0);
        for (x, y) in [(110, 45), (120, 48), (135, 46)] {
            assert_eq!(
                a[((y - 40) * 40 + x - 100) as usize],
                b[((y - 41) * 40 + x - 103) as usize]
            );
        }

        let mut live = [0x00F2F2F4u32, 0x000E0E10, 0x00191C19, 0x00000000];
        premultiply(&mut live, 0.90);
        assert_eq!(&live, &[0xFFF2F2F4, 0xE60D0D0E, 0xE6171917, 0xE6000000]);
        let mut off = [0x00F2F2F4u32, 0x000E0E10];
        present(&mut off, 2, 0.90, false, Faces::default());
        assert_eq!(off, [0xFFF2F2F4, 0xFF0E0E10]);
        let mut dense = vec![0x000E0E10u32; 20 * 10];
        mark(&mut dense, 20, &[(4, 2, 12, 6, 2.0)], 0xF0);
        premultiply(&mut dense, 0.82);
        assert_eq!(dense[4 * 20 + 8] >> 24, 0xF0);
    }

    #[test]
    fn paint_sprites_icons_and_widgets_hold() {
        use look::icon::{mask, mask_at, Icon};
        use look::paint::{
            blit, lerp, mix, with_grain, BoxSpec, GrainFreq, Mask, Rgba, GRAIN_TILE,
        };
        use look::spectral::snap;
        use look::widgets::{build, knob_place, knob_side, sprite, Key, Sprites, State};
        use look::{Look, Scheme};

        let m = lerp(Rgba::white(0.05), Rgba::CLEAR, 0.5);
        assert!((m.0 - 1.0).abs() < 1e-5 && (m.3 - 0.025).abs() < 1e-5);

        let mut a =
            BoxSpec::new(20.0, 10.0, 4.0, Rgba::hex(0x202024), Rgba::hex(0x202024)).render();
        let b = BoxSpec::new(20.0, 10.0, 4.0, Rgba::hex(0x606064), Rgba::hex(0x606064)).render();
        let mut buf = vec![0x101012u32; 20 * 10];
        blit(
            &mut Pixels::new(&mut buf, 20, 10),
            &mix(&a, &b, 0.5),
            0,
            0,
            1.0,
        );
        assert!(((buf[5 * 20 + 10] >> 16) & 0xFF).abs_diff(0x40) <= 1);
        a = BoxSpec::new(40.0, 20.0, 6.0, Rgba::hex(0x1C1C20), Rgba::hex(0x1C1C20))
            .at(2.0)
            .render();
        assert_eq!((a.w, a.h, a.k), (80, 40, 2.0));

        let mask40 = Mask::rrect(40, 23, (5.0, 3.0, 30.0, 17.0), 4.0);
        let box_b = mask40.box_pass(3, true);
        assert!((box_b.at(20, 10) - 1.0).abs() < 1e-5);

        with_grain(GrainFreq::Widget, |t| {
            let n = GRAIN_TILE;
            let mean: f32 = t.iter().map(|p| p[0]).sum::<f32>() / (n * n) as f32;
            assert!((mean - 0.5).abs() < 0.08);
        });

        for icon in [
            Icon::Capture,
            Icon::FullScreen,
            Icon::Record,
            Icon::Stop,
            Icon::Cancel,
            Icon::Annotate,
            Icon::Settings,
            Icon::Update,
            Icon::Quit,
        ] {
            let m16 = mask(icon, 16);
            let m32 = mask_at(icon, 16, 2.0);
            assert!(m16.a.iter().sum::<f32>() > 8.0);
            assert_eq!((m32.w, m32.h, m32.k), (32, 32, 2.0));
        }

        let mut cache = Sprites::default();
        let look = Look::EDITOR;
        for _ in 0..3 {
            sprite(
                &mut cache,
                Key::Ghost {
                    w: 80,
                    h: 30,
                    state: State::Hover,
                },
                look,
            );
        }
        assert_eq!(cache.inserts, 1);

        let tile_s = build(
            Key::Tile {
                w: 120,
                h: 60,
                on: look.glass().tint,
            },
            look,
            1.0,
        );
        let mut tbuf = vec![look.glass().tint; 120 * 60];
        blit(&mut Pixels::new(&mut tbuf, 120, 60), &tile_s, 0, 0, 1.0);
        let mid = tbuf[30 * 120 + 60];
        for sh in [16, 8, 0] {
            assert!(((mid >> sh) & 0xFF).abs_diff((snap::GROUP >> sh) & 0xFF) <= 2);
        }

        for k in [1.0f32, 1.25, 1.5, 1.75, 2.0] {
            let (kx, ky) = knob_place(true, k);
            let side = knob_side(k);
            assert_eq!(
                ky * 2 + side,
                flashrail_core::display_map::to_device(22.0, k)
            );
            assert!(kx > ky);
        }
        assert_eq!(Scheme::parse("pink"), Scheme::Pink);
        assert_eq!(Scheme::parse("unknown"), Scheme::Mono);
    }

    #[test]
    fn the_global_look_round_trips_through_apply_and_current() {
        use look::{apply, current, test_lock, Background, Look, Scheme};

        let _held = test_lock();
        let before = current();
        for scheme in Scheme::ALL {
            for background in [Background::Soft, Background::Black] {
                let look = Look { scheme, background };
                apply(look);
                assert_eq!(current(), look);
            }
        }
        apply(before);
        assert_eq!(current(), before);
    }

    #[test]
    fn the_strip_stroke_draws_the_icon_line() {
        use look::paint::Mask;

        let mut a = Mask::new_at(12, 12, 1.0);
        let mut b = Mask::new_at(12, 12, 1.0);
        look::strip::stroke(&mut a, (2.0, 6.5), (10.0, 6.5), 1.4);
        look::icon::stroke(&mut b, (2.0, 6.5), (10.0, 6.5), 1.4);
        assert_eq!(a.a, b.a);
        assert!(a.a.iter().any(|v| *v > 0.9), "the line has a solid middle");
        assert_eq!(a.a[0], 0.0, "and nothing in the far corner");
    }

    #[test]
    fn a_registry_build_string_reads_as_a_number_and_a_bad_one_as_zero() {
        use look::glass::build_from_reg_sz;

        let text: Vec<u16> = "22631\0".encode_utf16().chain([0; 26]).collect();
        assert_eq!(build_from_reg_sz(&text, 12), 22631);
        let junk: Vec<u16> = "nope\0".encode_utf16().chain([0; 27]).collect();
        assert_eq!(build_from_reg_sz(&junk, 10), 0);
        assert_eq!(build_from_reg_sz(&[], 0), 0);
    }

    #[cfg(windows)]
    #[test]
    fn this_windows_has_a_build_number_and_glass_is_decided_without_panicking() {
        use look::glass::{translucency_available, windows_build_number};

        assert!(windows_build_number() >= 10_000);
        assert_eq!(translucency_available(), translucency_available());
    }

    #[test]
    fn every_outline_style_makes_a_white_button_with_its_room_around_the_face() {
        use look::widgets::{white_with, Outline};

        let styles = [
            Outline::Split,
            Outline::Ring,
            Outline::LitTop,
            Outline::Halo,
            Outline::Bold,
            Outline::Corner,
            Outline::CornerRing,
            Outline::CleanEdge(false),
            Outline::CleanEdge(true),
        ];
        for k in [1.0f32, 1.5] {
            let mut seen = std::collections::HashSet::new();
            for style in styles {
                let s = white_with(84, 32, k, style);
                assert_eq!(s.w, ((84 + 6) as f32 * k).ceil() as usize, "{style:?}");
                assert_eq!(s.h, ((32 + 6) as f32 * k).ceil() as usize, "{style:?}");
                let mid = s.at(s.h / 2 * s.w + s.w / 2);
                assert!(mid[3] > 0.99, "{style:?} has a solid face");
                seen.insert(
                    s.pixels()
                        .flat_map(|p| p.map(|v| (v * 255.0).round() as u8))
                        .fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
                            (h ^ b as u64).wrapping_mul(0x0100_0000_01b3)
                        }),
                );
            }
            assert!(seen.len() >= 6, "the styles look different at {k}");
        }
        let ring = white_with(84, 32, 1.0, Outline::Ring);
        assert!(ring.at(0 * ring.w + ring.w / 2)[3] < 0.2, "nothing in the far edge");
        assert!(
            ring.at(2 * ring.w + ring.w / 2)[3] > 0.05,
            "the ring sits in the room just outside the face"
        );
    }
}
