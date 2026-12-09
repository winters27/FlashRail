//! Text highlights in six light/dark-adaptive styles.

use flashrail_core::markup::mark::{bounds, MarkLook, MarkStyle};
use flashrail_core::markup::{Rect, Rgba as CoreRgba};

use super::steps::sd_round_box;
use super::{blend, in_bounds, rgba_arr, Surface};

fn hash(seed: u32, i: i32) -> f32 {
    let mut x = seed ^ (i as u32).wrapping_mul(0x9E37_79B1);
    x ^= x >> 15;
    x = x.wrapping_mul(0x2C1B_3C6D);
    x ^= x >> 12;
    x = x.wrapping_mul(0x297A_2D39);
    x ^= x >> 15;
    (x as f32 / u32::MAX as f32) * 2.0 - 1.0
}

fn wobble(seed: u32, t: f32) -> f32 {
    let i = t.floor();
    let f = t - i;
    let s = f * f * (3.0 - 2.0 * f);
    hash(seed, i as i32) * (1.0 - s) + hash(seed, i as i32 + 1) * s
}

fn light_under<S: Surface>(s: &S, r: &Rect) -> bool {
    let (mut sum, mut n) = (0.0f32, 0);
    let (x0, y0) = (r.x.max(0.0) as i32, r.y.max(0.0) as i32);
    let (x1, y1) = (
        ((r.x + r.w) as i32).min(s.width() - 1),
        ((r.y + r.h) as i32).min(s.height() - 1),
    );
    let step = (((x1 - x0).max(1) * (y1 - y0).max(1)) as f32 / 400.0)
        .sqrt()
        .max(1.0) as usize;
    for y in (y0..=y1).step_by(step) {
        for x in (x0..=x1).step_by(step) {
            if !in_bounds(s, x, y) {
                continue;
            }
            let p = s.read(x, y);
            sum += 0.299 * p[0] as f32 + 0.587 * p[1] as f32 + 0.114 * p[2] as f32;
            n += 1;
        }
    }
    n == 0 || sum / n as f32 >= 110.0
}

fn ink<S: Surface>(s: &mut S, x: i32, y: i32, c: CoreRgba, a: f32, light: bool) {
    if !in_bounds(s, x, y) || a <= 0.003 {
        return;
    }
    let a = a.clamp(0.0, 1.0);
    let d = s.read(x, y);
    let mix = |dc: u8, cc: u8| {
        let (dc, cc) = (dc as f32, cc as f32);
        let on = if light {
            dc * cc / 255.0
        } else {
            255.0 - (255.0 - dc) * (255.0 - cc) / 255.0
        };
        (dc * (1.0 - a) + on * a).round() as u8
    };
    s.write(x, y, [mix(d[0], c.r), mix(d[1], c.g), mix(d[2], c.b), 255]);
}

struct Cover {
    x0: i32,
    y0: i32,
    w: i32,
    h: i32,
    a: Vec<f32>,
}

impl Cover {
    fn new((x0, y0, x1, y1): (i32, i32, i32, i32)) -> Cover {
        let (w, h) = ((x1 - x0 + 1).max(1), (y1 - y0 + 1).max(1));
        Cover {
            x0,
            y0,
            w,
            h,
            a: vec![0.0; (w * h) as usize],
        }
    }

    fn dab(&mut self, cx: f32, cy: f32, r: f32) {
        let (xa, xb) = ((cx - r - 1.0).floor() as i32, (cx + r + 1.0).ceil() as i32);
        let (ya, yb) = ((cy - r - 1.0).floor() as i32, (cy + r + 1.0).ceil() as i32);
        for y in ya.max(self.y0)..=yb.min(self.y0 + self.h - 1) {
            for x in xa.max(self.x0)..=xb.min(self.x0 + self.w - 1) {
                let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
                let v = (r + 0.5 - d).clamp(0.0, 1.0);
                let i = ((y - self.y0) * self.w + (x - self.x0)) as usize;
                if v > self.a[i] {
                    self.a[i] = v;
                }
            }
        }
    }

    fn trace(&mut self, pts: &[(f32, f32)], radius: &dyn Fn(f32) -> f32) {
        let total: f32 = pts
            .windows(2)
            .map(|w| ((w[1].0 - w[0].0).powi(2) + (w[1].1 - w[0].1).powi(2)).sqrt())
            .sum();
        let mut gone = 0.0;
        for w in pts.windows(2) {
            let len = ((w[1].0 - w[0].0).powi(2) + (w[1].1 - w[0].1).powi(2)).sqrt();
            let n = (len / 0.5).ceil().max(1.0) as i32;
            for i in 0..=n {
                let f = i as f32 / n as f32;
                let t = if total > 0.0 {
                    (gone + len * f) / total
                } else {
                    0.0
                };
                self.dab(
                    w[0].0 + (w[1].0 - w[0].0) * f,
                    w[0].1 + (w[1].1 - w[0].1) * f,
                    radius(t),
                );
            }
            gone += len;
        }
    }

    fn paint<S: Surface>(&self, s: &mut S, c: CoreRgba, alpha: f32) {
        let k = rgba_arr(c);
        for (i, v) in self.a.iter().enumerate() {
            if *v <= 0.0 {
                continue;
            }
            let (x, y) = (self.x0 + i as i32 % self.w, self.y0 + i as i32 / self.w);
            blend(
                s,
                x,
                y,
                [k[0], k[1], k[2], (k[3] as f32 * alpha * v).round() as u8],
            );
        }
    }
}

#[inline]
fn px(v: f32, k: f32) -> f32 {
    v * k
}

pub fn text_mark<S: Surface>(s: &mut S, rects: &[Rect], look: &MarkLook) {
    text_mark_at(s, rects, look, 1.0);
}

pub fn text_mark_at<S: Surface>(s: &mut S, rects: &[Rect], look: &MarkLook, k: f32) {
    let c = look.color.with_alpha(255);
    if look.style == MarkStyle::Circle {
        circle_mark(s, rects, c, look.seed, k);
        return;
    }
    let margin = px(5.0, k).ceil() as i32;
    for (li, r) in rects.iter().enumerate() {
        let seed = look.seed.wrapping_add(li as u32 * 7919);
        let light = light_under(s, r);
        match look.style {
            MarkStyle::Marker => marker_band(s, r, c, seed, light, k),
            MarkStyle::Clean => {
                let d = sd_round_box(
                    r.x + r.w / 2.0,
                    r.y + r.h / 2.0,
                    r.w / 2.0 + px(2.5, k),
                    r.h / 2.0 + px(1.5, k),
                    px(3.5, k),
                );
                sdf_ink(s, r, margin, &d, &|_, _| 0.5, c, light);
            }
            MarkStyle::Lower => {
                let (top, bottom) = (r.y + r.h * 0.62, r.y + r.h + px(2.0, k));
                let mid = (top + bottom) / 2.0;
                let half = (bottom - top) / 2.0;
                let d = move |x: f32, y: f32| {
                    let edge = wobble(seed ^ 0xA5, x / px(19.0, k)) * px(0.6, k);
                    sd_round_box(
                        r.x + r.w / 2.0,
                        mid + edge,
                        r.w / 2.0 + px(2.5, k),
                        half,
                        half * 0.9,
                    )(x, y)
                };
                sdf_ink(s, r, margin, &d, &|_, _| 0.58, c, light);
            }
            MarkStyle::Glow => {
                let core = sd_round_box(
                    r.x + r.w / 2.0,
                    r.y + r.h / 2.0,
                    r.w / 2.0 + px(3.0, k),
                    r.h / 2.0 + px(2.0, k),
                    px(5.0, k),
                );
                let reach = px(12.0, k);
                let (x0, y0) = ((r.x - reach) as i32, (r.y - reach) as i32);
                let (x1, y1) = ((r.x + r.w + reach) as i32, (r.y + r.h + reach) as i32);
                for y in y0..=y1 {
                    for x in x0..=x1 {
                        let d = core(x as f32 + 0.5, y as f32 + 0.5);
                        if d <= 0.0 {
                            continue;
                        }
                        let a = 0.42 * (-d / px(3.5, k)).exp();
                        if a > 0.01 {
                            ink(s, x, y, c, a, light);
                        }
                    }
                }
                sdf_ink(s, r, margin, &core, &|_, _| 0.5, c, light);
            }
            MarkStyle::Underline => {
                let y = r.y + r.h + px(3.0, k);
                let (x0, x1) = (r.x - px(2.0, k), r.x + r.w + px(2.0, k));
                let n = ((x1 - x0) / px(6.0, k)).ceil().max(2.0) as usize;
                let pts: Vec<(f32, f32)> = (0..=n)
                    .map(|i| {
                        let x = x0 + (x1 - x0) * i as f32 / n as f32;
                        let t = i as f32 / n as f32;
                        (
                            x,
                            y + wobble(seed, x / px(23.0, k)) * px(0.9, k)
                                + (t - 0.5).powi(2) * px(-2.0, k)
                                + px(0.5, k),
                        )
                    })
                    .collect();
                let (rx, ry) = (px(4.0, k), px(5.0, k));
                let mut cov = Cover::new((
                    (x0 - rx) as i32,
                    (y - ry) as i32,
                    (x1 + rx) as i32,
                    (y + ry) as i32,
                ));
                cov.trace(&pts, &|t| {
                    px(1.45 - 0.45 * ((t - 0.5).abs() * 2.0).powi(3), k)
                });
                cov.paint(s, c, 0.92);
            }
            MarkStyle::Circle => unreachable!(),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn sdf_ink<S: Surface>(
    s: &mut S,
    r: &Rect,
    m: i32,
    d: &dyn Fn(f32, f32) -> f32,
    alpha: &dyn Fn(f32, f32) -> f32,
    c: CoreRgba,
    light: bool,
) {
    for y in (r.y as i32 - m)..=((r.y + r.h) as i32 + m) {
        for x in (r.x as i32 - m)..=((r.x + r.w) as i32 + m) {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let cov = (0.5 - d(fx, fy)).clamp(0.0, 1.0);
            if cov > 0.0 {
                ink(s, x, y, c, alpha(fx, fy) * cov, light);
            }
        }
    }
}

fn marker_band<S: Surface>(s: &mut S, r: &Rect, c: CoreRgba, seed: u32, light: bool, k: f32) {
    let slant = px(3.5, k);
    let (x0, x1) = (r.x - px(3.0, k), r.x + r.w + px(3.0, k));
    let (y0, y1) = (r.y - px(1.5, k), r.y + r.h + px(1.0, k));
    let h = y1 - y0;
    let tilt = hash(seed, 99) * px(1.1, k);
    let top = |x: f32| {
        y0 + wobble(seed, x / px(21.0, k)) * px(0.8, k) + tilt * (x - x0) / (x1 - x0).max(1.0)
    };
    let bottom = |x: f32| {
        y1 + wobble(seed ^ 0x5bd1, x / px(17.0, k)) * px(0.8, k)
            + tilt * (x - x0) / (x1 - x0).max(1.0)
    };
    for y in (y0 - px(3.0, k)) as i32..=(y1 + px(3.0, k)) as i32 {
        for x in (x0 - px(1.0, k)) as i32..=(x1 + px(1.0, k)) as i32 {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let (t, b) = (top(fx), bottom(fx));
            let v = ((fy - t) / h.max(1.0)).clamp(0.0, 1.0);
            let (l, rr) = (x0 + slant * (1.0 - v), x1 - slant * v);
            let cov = (fy - t + 0.5).clamp(0.0, 1.0)
                * (b - fy + 0.5).clamp(0.0, 1.0)
                * (fx - l + 0.5).clamp(0.0, 1.0)
                * (rr - fx + 0.5).clamp(0.0, 1.0);
            if cov <= 0.0 {
                continue;
            }
            let from_end = (fx - l).min(rr - fx).max(0.0);
            let from_edge = (fy - t).min(b - fy).max(0.0);
            let pool = 0.2 * (1.0 - (from_end / px(6.0, k)).min(1.0)).powi(2);
            let rim = 0.08 * (1.0 - (from_edge / px(1.6, k)).min(1.0));
            let streak = 1.0
                + 0.07 * wobble(seed ^ 0x2f, fy * 0.85 / k)
                + 0.03 * wobble(seed ^ 0x77, fx / px(9.0, k));
            ink(s, x, y, c, ((0.5 + pool + rim) * streak) * cov, light);
        }
    }
}

fn circle_mark<S: Surface>(s: &mut S, rects: &[Rect], c: CoreRgba, seed: u32, k: f32) {
    let b = if k == 1.0 {
        bounds(rects, MarkStyle::Clean)
    } else {
        let own: Vec<Rect> = rects
            .iter()
            .map(|r| Rect {
                x: r.x / k,
                y: r.y / k,
                w: r.w / k,
                h: r.h / k,
            })
            .collect();
        let b = bounds(&own, MarkStyle::Clean);
        Rect {
            x: b.x * k,
            y: b.y * k,
            w: b.w * k,
            h: b.h * k,
        }
    };
    if b.w <= 0.0 {
        return;
    }
    let (hw, hh) = (b.w / 2.0 + px(5.0, k), b.h / 2.0 + px(4.0, k));
    let (cx, cy) = (b.x + b.w / 2.0, b.y + b.h / 2.0);
    let r = hh.min(px(22.0, k));
    let (sx, sy) = (2.0 * (hw - r), 2.0 * (hh - r));
    let arc = std::f32::consts::FRAC_PI_2 * r;
    let total = 2.0 * (sx + sy) + 4.0 * arc;
    let at = |d: f32| -> ((f32, f32), (f32, f32)) {
        let d = d.rem_euclid(total);
        let corner = |k: usize, f: f32| {
            let (ccx, ccy, a0) = match k {
                0 => (cx + hw - r, cy - hh + r, -std::f32::consts::FRAC_PI_2),
                1 => (cx + hw - r, cy + hh - r, 0.0),
                2 => (cx - hw + r, cy + hh - r, std::f32::consts::FRAC_PI_2),
                _ => (cx - hw + r, cy - hh + r, std::f32::consts::PI),
            };
            let a = a0 + f * std::f32::consts::FRAC_PI_2;
            ((ccx + r * a.cos(), ccy + r * a.sin()), (a.cos(), a.sin()))
        };
        let mut d = d;
        let sides = [
            (sx, (cx - hw + r, cy - hh), (1.0, 0.0), (0.0, -1.0)),
            (sy, (cx + hw, cy - hh + r), (0.0, 1.0), (1.0, 0.0)),
            (sx, (cx + hw - r, cy + hh), (-1.0, 0.0), (0.0, 1.0)),
            (sy, (cx - hw, cy + hh - r), (0.0, -1.0), (-1.0, 0.0)),
        ];
        for (k, (len, from, dir, normal)) in sides.into_iter().enumerate() {
            if d <= len {
                return ((from.0 + dir.0 * d, from.1 + dir.1 * d), normal);
            }
            d -= len;
            if d <= arc {
                return corner(k, d / arc.max(1e-3));
            }
            d -= arc;
        }
        corner(3, 1.0)
    };
    let start = total * (0.18 + 0.08 * hash(seed, 5));
    let length = total * 1.035;
    let n = (length / px(4.0, k)).ceil().max(40.0) as usize;
    let pts: Vec<(f32, f32)> = (0..=n)
        .map(|i| {
            let t = i as f32 / n as f32;
            let ((x, y), (nx, ny)) = at(start + length * t);
            let out = px(wobble(seed, t * 7.0) * 1.4 + 2.2 * t - 0.6, k);
            (x + nx * out, y + ny * out)
        })
        .collect();
    let room = px(10.0, k);
    let mut cov = Cover::new((
        (cx - hw - room) as i32,
        (cy - hh - room) as i32,
        (cx + hw + room) as i32,
        (cy + hh + room) as i32,
    ));
    cov.trace(&pts, &|t| {
        px(1.35 - 0.5 * ((t - 0.5).abs() * 2.0).powi(4), k)
    });
    cov.paint(s, c, 0.92);
}

#[cfg(test)]
mod tests {
    use flashrail_core::markup::text::measure;
    use flashrail_core::markup::{MarkLook, MarkStyle, Rgba as K};

    use super::*;
    use crate::ui::capture::painter::{draw_unicode_text, ImageSurface};

    fn text_page(light: bool) -> (image::RgbaImage, Vec<Rect>) {
        let (bg, fg) = if light {
            ([250u8, 250, 247], K::new_opaque(28, 28, 30))
        } else {
            ([30u8, 31, 36], K::new_opaque(228, 228, 232))
        };
        let mut img =
            image::RgbaImage::from_pixel(360, 90, image::Rgba([bg[0], bg[1], bg[2], 255]));
        let mut rects = Vec::new();
        for (i, words) in ["Highlights that sit right on", "the words, line by line."]
            .iter()
            .enumerate()
        {
            let (x, y, px) = (16.0, 14.0 + i as f32 * 34.0, 20.0);
            draw_unicode_text(&mut ImageSurface(&mut img), x, y, px, words, fg);
            let (w, h) = measure(words, px);
            rects.push(Rect {
                x,
                y: y + 2.0,
                w,
                h: h - 4.0,
            });
        }
        (img, rects)
    }

    #[test]
    fn a_highlight_keeps_the_letters_readable_on_light_and_dark_pages() {
        for light in [true, false] {
            let (mut img, rects) = text_page(light);
            let before = img.clone();
            let look = MarkLook {
                style: MarkStyle::Marker,
                color: K::new_opaque(255, 226, 52),
                seed: 1,
            };
            text_mark(&mut ImageSurface(&mut img), &rects, &look);
            let (bx, by) = (rects[0].x as u32 + 1, rects[0].y as u32 + 1);
            assert_ne!(
                img.get_pixel(bx, by),
                before.get_pixel(bx, by),
                "light {light}: the page is colored"
            );
            let contrast = |im: &image::RgbaImage| {
                let (mut lo, mut hi) = (255u8, 0u8);
                for x in rects[0].x as u32..(rects[0].x + rects[0].w) as u32 {
                    for y in rects[0].y as u32..(rects[0].y + rects[0].h) as u32 {
                        let p = im.get_pixel(x, y);
                        let l = ((p[0] as u32 * 3 + p[1] as u32 * 6 + p[2] as u32) / 10) as u8;
                        lo = lo.min(l);
                        hi = hi.max(l);
                    }
                }
                hi - lo
            };
            assert!(
                contrast(&img) as f32 >= contrast(&before) as f32 * 0.6,
                "light {light}: the words still read"
            );
        }
    }

    #[test]
    fn all_six_highlight_styles_ink_on_light_and_dark_pages() {
        for style in MarkStyle::ALL {
            for light in [true, false] {
                let (mut img, rects) = text_page(light);
                let before = img.clone();
                let look = MarkLook {
                    style,
                    color: K::new_opaque(255, 226, 52),
                    seed: 7,
                };
                text_mark(&mut ImageSurface(&mut img), &rects, &look);
                assert_ne!(img, before, "{style:?} light={light} left no mark");
            }
        }
    }
}
