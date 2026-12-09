//! Numbered step markers across 9 SDF StepShapes plus Terminal 5x7 pixel digits.

use flashrail_core::markup::step::{
    self as st, digit_px, extent, pill_half_width, StepLook, StepShape,
};
use flashrail_core::markup::text::TextRect;
use flashrail_core::markup::{Point2, Rgba as CoreRgba};

use super::glyphs::layout_text;
use super::{blend, draw_number, rgba_arr, Surface};

fn sdf_box(cx: f32, cy: f32, (l, t, r, b): (f32, f32, f32, f32)) -> (i32, i32, i32, i32) {
    (
        (cx + l).floor() as i32 - 1,
        (cy + t).floor() as i32 - 1,
        (cx + r).ceil() as i32 + 1,
        (cy + b).ceil() as i32 + 1,
    )
}

fn finer(a: i32, b: i32, k: f32) -> (i32, i32) {
    (
        (a as f32 * k).floor() as i32,
        ((b + 1) as f32 * k).ceil() as i32 - 1,
    )
}

fn fill_sdf<S: Surface>(
    s: &mut S,
    (x0, y0, x1, y1): (i32, i32, i32, i32),
    color: CoreRgba,
    d: &dyn Fn(f32, f32) -> f32,
    k: f32,
) {
    let c = rgba_arr(color);
    if c[3] == 0 {
        return;
    }
    if k != 1.0 {
        let ((xa, xb), (ya, yb)) = (finer(x0, x1, k), finer(y0, y1, k));
        for y in ya..=yb {
            for x in xa..=xb {
                let cov = (0.5 - d((x as f32 + 0.5) / k, (y as f32 + 0.5) / k) * k).clamp(0.0, 1.0);
                if cov <= 0.0 {
                    continue;
                }
                blend(
                    s,
                    x,
                    y,
                    [c[0], c[1], c[2], (c[3] as f32 * cov).round() as u8],
                );
            }
        }
        return;
    }
    for y in y0..=y1 {
        for x in x0..=x1 {
            let cov = (0.5 - d(x as f32 + 0.5, y as f32 + 0.5)).clamp(0.0, 1.0);
            if cov <= 0.0 {
                continue;
            }
            blend(
                s,
                x,
                y,
                [c[0], c[1], c[2], (c[3] as f32 * cov).round() as u8],
            );
        }
    }
}

fn shadow_sdf<S: Surface>(
    s: &mut S,
    (x0, y0, x1, y1): (i32, i32, i32, i32),
    d: &dyn Fn(f32, f32) -> f32,
    k: f32,
) {
    const DROP: f32 = 1.5;
    const SOFT: f32 = 3.0;
    const DARK: f32 = 0.42;
    let (ys, xs) = ((y0 - 1, y1 + (SOFT + DROP) as i32 + 1), (x0 - 2, x1 + 2));
    let ((xa, xb), (ya, yb)) = if k == 1.0 {
        (xs, ys)
    } else {
        (finer(xs.0, xs.1, k), finer(ys.0, ys.1, k))
    };
    for y in ya..=yb {
        for x in xa..=xb {
            let (px, py) = ((x as f32 + 0.5) / k, (y as f32 + 0.5) / k);
            let t = ((SOFT - d(px, py - DROP)) / (2.0 * SOFT)).clamp(0.0, 1.0);
            let a = DARK * t * t * (3.0 - 2.0 * t);
            if a <= 0.004 {
                continue;
            }
            blend(s, x, y, [0, 0, 0, (a * 255.0).round() as u8]);
        }
    }
}

fn sd_circle(cx: f32, cy: f32, r: f32) -> impl Fn(f32, f32) -> f32 {
    move |x, y| ((x - cx).powi(2) + (y - cy).powi(2)).sqrt() - r
}

pub(super) fn sd_round_box(
    cx: f32,
    cy: f32,
    hw: f32,
    hh: f32,
    rad: f32,
) -> impl Fn(f32, f32) -> f32 {
    move |x, y| {
        let qx = (x - cx).abs() - hw + rad;
        let qy = (y - cy).abs() - hh + rad;
        (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - rad
    }
}

fn sd_pin(cx: f32, hy: f32, r: f32, ty: f32) -> impl Fn(f32, f32) -> f32 {
    let dist = (ty - hy).max(r + 1.0);
    let py = r * r / dist;
    let px = (r * r - py * py).max(0.0).sqrt();
    let (tip, left, right) = ((cx, ty), (cx - px, hy + py), (cx + px, hy + py));
    let edge = |a: (f32, f32), b: (f32, f32), x: f32, y: f32| {
        let (ex, ey) = (b.0 - a.0, b.1 - a.1);
        let len = (ex * ex + ey * ey).sqrt().max(1e-3);
        ((x - a.0) * ey - (y - a.1) * ex) / len
    };
    move |x, y| {
        let tri = edge(tip, left, x, y)
            .max(edge(left, right, x, y))
            .max(edge(right, tip, x, y));
        let head = ((x - cx).powi(2) + (y - hy).powi(2)).sqrt() - r;
        head.min(tri)
    }
}

fn step_digits<S: Surface>(s: &mut S, cx: f32, cy: f32, number: u32, px: f32, color: CoreRgba) {
    let text = number.min(999).to_string();
    let block = layout_text(&text, px);
    let clip = TextRect::new(-10_000.0, -10_000.0, 20_000.0, 20_000.0);
    let glyphs: Vec<_> = block.visible_glyphs(clip).collect();
    if glyphs.is_empty() {
        return;
    }
    let gx0 = glyphs.iter().map(|g| g.x).min().unwrap_or(0);
    let gy0 = glyphs.iter().map(|g| g.y).min().unwrap_or(0);
    let gx1 = glyphs.iter().map(|g| g.x + g.w as i32).max().unwrap_or(0);
    let gy1 = glyphs.iter().map(|g| g.y + g.h as i32).max().unwrap_or(0);
    let (w, h) = ((gx1 - gx0 + 1).max(1) as usize, (gy1 - gy0).max(1) as usize);
    let mut cov = vec![0u8; w * h];
    for g in glyphs {
        for row in 0..g.h {
            for col in 0..g.w {
                let i = (g.y - gy0) as usize + row;
                let j = (g.x - gx0) as usize + col;
                let v = g.coverage[row * g.w + col];
                if v > cov[i * w + j] {
                    cov[i * w + j] = v;
                }
            }
        }
    }
    for i in 0..h {
        for j in (1..w).rev() {
            let left = (cov[i * w + j - 1] as f32 * 0.9) as u8;
            if left > cov[i * w + j] {
                cov[i * w + j] = left;
            }
        }
    }
    let inked = |v: &u8| *v > 60;
    let rows: Vec<usize> = (0..h)
        .filter(|&i| cov[i * w..(i + 1) * w].iter().any(inked))
        .collect();
    let cols: Vec<usize> = (0..w)
        .filter(|&j| (0..h).any(|i| inked(&cov[i * w + j])))
        .collect();
    let (Some(&r0), Some(&r1), Some(&c0), Some(&c1)) =
        (rows.first(), rows.last(), cols.first(), cols.last())
    else {
        return;
    };
    let ox = (cx - (c0 + c1 + 1) as f32 / 2.0).round() as i32;
    let oy = (cy - (r0 + r1 + 1) as f32 / 2.0).round() as i32;
    let c = rgba_arr(color);
    for i in 0..h {
        for j in 0..w {
            let v = cov[i * w + j];
            if v == 0 {
                continue;
            }
            let a = ((c[3] as u32 * v as u32 + 127) / 255) as u8;
            blend(s, ox + j as i32, oy + i as i32, [c[0], c[1], c[2], a]);
        }
    }
}

pub fn step_marker<S: Surface>(s: &mut S, center: Point2, number: u32, look: &StepLook) {
    step_marker_at(s, center, number, look, 1.0);
}

pub fn step_marker_at<S: Surface>(s: &mut S, center: Point2, number: u32, look: &StepLook, k: f32) {
    let (cx, cy) = (center.x / k, center.y / k);
    let r = st::RADIUS;
    let area = sdf_box(cx, cy, extent(number, look));
    let digits = number.min(999).to_string().len();
    let px = digit_px(digits, look.shape);
    let mut middle = (cx, cy);
    match look.shape {
        StepShape::Disc => {
            let body = sd_circle(cx, cy, r);
            if look.shadow {
                shadow_sdf(s, area, &body, k);
            }
            fill_sdf(s, area, look.body, &body, k);
        }
        StepShape::Ringed => {
            let ring = sd_circle(cx, cy, r - 1.0 + st::RING);
            if look.shadow {
                shadow_sdf(s, area, &ring, k);
            }
            fill_sdf(s, area, look.ring, &ring, k);
            fill_sdf(s, area, look.body, &sd_circle(cx, cy, r - 1.0), k);
        }
        StepShape::Outlined => {
            let ring = sd_circle(cx, cy, r + 1.0);
            if look.shadow {
                shadow_sdf(s, area, &ring, k);
            }
            fill_sdf(s, area, look.ring, &ring, k);
            fill_sdf(
                s,
                area,
                look.body,
                &sd_circle(cx, cy, r + 1.0 - st::THICK_RING),
                k,
            );
        }
        StepShape::Square => {
            let half = r - 1.0;
            let ring = sd_round_box(cx, cy, half + st::RING, half + st::RING, 7.0 + st::RING);
            if look.shadow {
                shadow_sdf(s, area, &ring, k);
            }
            fill_sdf(s, area, look.ring, &ring, k);
            fill_sdf(
                s,
                area,
                look.body,
                &sd_round_box(cx, cy, half, half, 7.0),
                k,
            );
        }
        StepShape::Halo => {
            let body = sd_circle(cx, cy, r);
            let faint = look
                .ring
                .with_alpha((look.ring.a as f32 * 0.32).round() as u8);
            fill_sdf(s, area, faint, &sd_circle(cx, cy, r + st::HALO), k);
            if look.shadow {
                shadow_sdf(s, area, &body, k);
            }
            fill_sdf(s, area, look.body, &body, k);
        }
        StepShape::Pin => {
            let head = r - 1.0;
            let hy = cy - st::PIN_RISE;
            let ring = sd_pin(cx, hy, head + st::RING, cy);
            if look.shadow {
                shadow_sdf(s, area, &ring, k);
            }
            fill_sdf(s, area, look.ring, &ring, k);
            fill_sdf(
                s,
                area,
                look.body,
                &sd_pin(cx, hy, head, cy - st::RING * 1.6),
                k,
            );
            middle = (cx, hy);
        }
        StepShape::Hollow => {
            let body = sd_circle(cx, cy, r);
            if look.shadow {
                shadow_sdf(s, area, &body, k);
            }
            fill_sdf(s, area, look.body, &body, k);
            let (mid, half) = (r - 1.5, 1.5);
            fill_sdf(
                s,
                area,
                look.ring,
                &move |x: f32, y: f32| {
                    (((x - cx).powi(2) + (y - cy).powi(2)).sqrt() - mid).abs() - half
                },
                k,
            );
        }
        StepShape::Pill => {
            let (hw, hh) = (pill_half_width(number), r - 1.0);
            let ring = sd_round_box(cx, cy, hw + st::RING, hh + st::RING, hh + st::RING);
            if look.shadow {
                shadow_sdf(s, area, &ring, k);
            }
            fill_sdf(s, area, look.ring, &ring, k);
            fill_sdf(s, area, look.body, &sd_round_box(cx, cy, hw, hh, hh), k);
        }
        StepShape::Terminal => {
            let half = r + 1.0;
            let body = sd_round_box(cx, cy, half, half, 1.0);
            if look.shadow {
                shadow_sdf(s, area, &body, k);
            }
            fill_sdf(s, area, look.body, &body, k);
            let (arm, t) = (9.0, 2.0);
            for (sx, sy) in [(-1.0f32, -1.0f32), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                let (ex, ey) = (cx + sx * half, cy + sy * half);
                let along_x = sd_round_box(
                    ex - sx * arm / 2.0,
                    ey - sy * t / 2.0,
                    arm / 2.0,
                    t / 2.0,
                    0.0,
                );
                let along_y = sd_round_box(
                    ex - sx * t / 2.0,
                    ey - sy * arm / 2.0,
                    t / 2.0,
                    arm / 2.0,
                    0.0,
                );
                fill_sdf(s, area, look.ring, &along_x, k);
                fill_sdf(s, area, look.ring, &along_y, k);
            }
            let base: f32 = if digits <= 2 { 2.0 } else { 1.0 };
            let scale = ((base * k).round() as i32).max(1);
            let n = digits as i32;
            let tw = n * 5 * scale + (n - 1) * scale;
            let th = 7 * scale;
            draw_number(
                s,
                (cx * k - tw as f32 / 2.0).round() as i32,
                (cy * k - th as f32 / 2.0).round() as i32,
                scale,
                number,
                look.number,
            );
            return;
        }
    }
    step_digits(s, middle.0 * k, middle.1 * k, number, px * k, look.number);
}

#[cfg(test)]
mod tests {
    use flashrail_core::markup::Rgba as K;

    use super::*;
    use crate::ui::capture::backdrop::look::fingerprint;
    use crate::ui::capture::painter::U32Surface;

    #[test]
    fn every_step_style_stays_inside_its_extent_and_shows_its_number() {
        for shape in StepShape::ALL {
            for (number, look) in [
                (3, StepLook::recipe(shape, K::RED)),
                (12, StepLook::recipe(shape, K::new_opaque(255, 230, 0))),
            ] {
                let (w, h) = (160, 160);
                let mut buf = vec![0u32; (w * h) as usize];
                let (cx, cy) = (80.0, 90.0);
                let mut look = look;
                look.shadow = false;
                {
                    let mut s = U32Surface::new(&mut buf, w, h);
                    step_marker(&mut s, Point2::new(cx, cy), number, &look);
                }
                let (l, t, r, b) = extent(number, &look);
                let mut lit = 0;
                for y in 0..h {
                    for x in 0..w {
                        if buf[(y * w + x) as usize] == 0 {
                            continue;
                        }
                        lit += 1;
                        let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                        assert!(
                            fx >= cx + l - 1.0
                                && fx <= cx + r + 1.0
                                && fy >= cy + t - 1.0
                                && fy <= cy + b + 1.0,
                            "{shape:?} {number}: ink at ({x}, {y}) outside {:?}",
                            (l, t, r, b)
                        );
                    }
                }
                assert!(lit > 300, "{shape:?} is drawn");
                let n = look.number;
                let want = ((n.r as u32) << 16) | ((n.g as u32) << 8) | n.b as u32;
                assert!(
                    buf.contains(&want),
                    "{shape:?} {number}: no digits in {:06X}",
                    want
                );
            }
        }
    }

    #[test]
    fn the_terminal_steps_digits_keep_their_pixels() {
        let (w, h) = (240, 80);
        let mut buf = vec![0x00F4_F4F2u32; (w * h) as usize];
        {
            let mut s = U32Surface::new(&mut buf, w, h);
            for (i, n) in [3u32, 12, 407].into_iter().enumerate() {
                step_marker(
                    &mut s,
                    Point2::new(40.0 + 80.0 * i as f32, 40.0),
                    n,
                    &StepLook::recipe(StepShape::Terminal, K::new_opaque(220, 38, 38)),
                );
            }
        }
        assert_eq!(
            fingerprint(&buf),
            8959412109976127597,
            "the Terminal step's pixels changed"
        );
    }
}
