//! Freehand ink (Pen and Marker) drawn as a smooth curve through its points.
//!
//! First a centripetal Catmull-Rom curve ([`curve`]), then adaptive Gaussian
//! steadying ([`flatten`]) that keeps sharp turns and tight bends intact while
//! removing hand tremor.

use super::Point2;

pub const TOLERANCE: f32 = 0.2;
const MAX_CHORDS: usize = 32;

fn sub(a: Point2, b: Point2) -> Point2 {
    Point2::new(a.x - b.x, a.y - b.y)
}

fn len(a: Point2) -> f32 {
    (a.x * a.x + a.y * a.y).sqrt()
}

pub fn pieces(points: &[Point2]) -> Vec<[Point2; 4]> {
    let mut pts: Vec<Point2> = Vec::with_capacity(points.len());
    for &p in points {
        if pts.last() != Some(&p) {
            pts.push(p);
        }
    }
    if pts.len() < 2 {
        return Vec::new();
    }
    let n = pts.len();
    let beyond = |a: Point2, b: Point2, c: Option<Point2>| match c {
        Some(c) => Point2::new(
            (5.0 * a.x - 4.0 * b.x + c.x) / 2.0,
            (5.0 * a.y - 4.0 * b.y + c.y) / 2.0,
        ),
        None => Point2::new(2.0 * a.x - b.x, 2.0 * a.y - b.y),
    };
    (0..n - 1)
        .map(|i| {
            let (p1, p2) = (pts[i], pts[i + 1]);
            let p0 = if i == 0 {
                beyond(p1, p2, pts.get(2).copied())
            } else {
                pts[i - 1]
            };
            let p3 = if i + 2 < n {
                pts[i + 2]
            } else {
                beyond(p2, p1, i.checked_sub(1).map(|j| pts[j]))
            };
            let (d1, d2, d3) = (
                len(sub(p1, p0)).sqrt(),
                len(sub(p2, p1)).sqrt(),
                len(sub(p3, p2)).sqrt(),
            );
            let c1 = if d1 > 0.0 {
                let (a, b, c) = (d1 * d1, d2 * d2, 2.0 * d1 * d1 + 3.0 * d1 * d2 + d2 * d2);
                let k = 3.0 * d1 * (d1 + d2);
                Point2::new(
                    (a * p2.x - b * p0.x + c * p1.x) / k,
                    (a * p2.y - b * p0.y + c * p1.y) / k,
                )
            } else {
                p1
            };
            let c2 = if d3 > 0.0 {
                let (a, b, c) = (d3 * d3, d2 * d2, 2.0 * d3 * d3 + 3.0 * d3 * d2 + d2 * d2);
                let k = 3.0 * d3 * (d3 + d2);
                Point2::new(
                    (a * p1.x - b * p3.x + c * p2.x) / k,
                    (a * p1.y - b * p3.y + c * p2.y) / k,
                )
            } else {
                p2
            };
            [p1, c1, c2, p2]
        })
        .collect()
}

fn at(b: &[Point2; 4], t: f32) -> Point2 {
    let u = 1.0 - t;
    let (w0, w1, w2, w3) = (
        u * u * u,
        3.0 * u * u * t,
        3.0 * u * t * t,
        t * t * t,
    );
    Point2::new(
        w0 * b[0].x + w1 * b[1].x + w2 * b[2].x + w3 * b[3].x,
        w0 * b[0].y + w1 * b[1].y + w2 * b[2].y + w3 * b[3].y,
    )
}

fn chords(b: &[Point2; 4]) -> usize {
    let dd = |a: Point2, m: Point2, c: Point2| {
        len(Point2::new(a.x - 2.0 * m.x + c.x, a.y - 2.0 * m.y + c.y))
    };
    let worst = dd(b[0], b[1], b[2]).max(dd(b[1], b[2], b[3]));
    ((0.75 * worst / TOLERANCE).sqrt().ceil() as usize).clamp(1, MAX_CHORDS)
}

pub fn curve(points: &[Point2]) -> Vec<Point2> {
    let pieces = pieces(points);
    let Some(first) = pieces.first() else {
        return points.first().map(|p| vec![*p]).unwrap_or_default();
    };
    let mut out = vec![first[0]];
    for b in &pieces {
        let n = chords(b);
        for i in 1..n {
            out.push(at(b, i as f32 / n as f32));
        }
        out.push(b[3]);
    }
    out
}

pub const STEADY: f32 = 10.0;
const STEP: f32 = 1.0;
const KEEP_BEND: f32 = 0.35;
const BEND: usize = 10;
const LIGHTEST: f32 = 2.0;
const GROWTH: f32 = 0.3;
const PRE: f32 = 2.0;
const SHORT: usize = 6;
const CORNER_COS: f32 = 0.5;
const CORNER_SHARE: f32 = 0.75;

fn resample(line: &[Point2]) -> Vec<Point2> {
    let total: f32 = line.windows(2).map(|w| len(sub(w[1], w[0]))).sum();
    let steps = (total / STEP).ceil() as usize;
    if steps < 2 {
        return line.to_vec();
    }
    let gap = total / steps as f32;
    let mut out = Vec::with_capacity(steps + 1);
    out.push(line[0]);
    let (mut seg, mut into) = (0usize, 0.0f32);
    for _ in 1..steps {
        let mut want = gap;
        loop {
            let (a, b) = (line[seg], line[seg + 1]);
            let l = len(sub(b, a));
            if l - into >= want || seg + 2 >= line.len() {
                into = (into + want).min(l);
                let t = if l > 0.0 { into / l } else { 0.0 };
                out.push(Point2::new(a.x + t * (b.x - a.x), a.y + t * (b.y - a.y)));
                break;
            }
            want -= l - into;
            seg += 1;
            into = 0.0;
        }
    }
    out.push(*line.last().unwrap_or(&line[0]));
    out
}

fn evened(r: &[Point2], anchors: &[usize], sigma: impl Fn(usize) -> f32) -> Vec<Point2> {
    let mut out = r.to_vec();
    for pair in anchors.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        for (i, slot) in out.iter_mut().enumerate().take(b).skip(a + 1) {
            let s = sigma(i).max(0.5);
            let w = ((3.0 * s).ceil() as usize).min(i - a).min(b - i);
            let q = (-1.0 / (2.0 * s * s)).exp();
            let (mut x, mut y, mut sum) = (r[i].x, r[i].y, 1.0f32);
            let (mut k, mut step) = (1.0f32, q);
            for d in 1..=w {
                k *= step;
                step *= q * q;
                let (lo, hi) = (r[i - d], r[i + d]);
                x += k * (lo.x + hi.x);
                y += k * (lo.y + hi.y);
                sum += 2.0 * k;
            }
            *slot = Point2::new(x / sum, y / sum);
        }
    }
    out
}

fn turn(r: &[Point2], i: usize, span: usize) -> f32 {
    if i < span || i + span >= r.len() {
        return 0.0;
    }
    let (u, v) = (sub(r[i], r[i - span]), sub(r[i + span], r[i]));
    let (lu, lv) = (len(u), len(v));
    if lu > 0.0 && lv > 0.0 {
        ((u.x * v.x + u.y * v.y) / (lu * lv))
            .clamp(-1.0, 1.0)
            .acos()
    } else {
        0.0
    }
}

fn corners(pre: &[Point2]) -> Vec<usize> {
    let n = pre.len();
    if n <= 2 * SHORT {
        return Vec::new();
    }
    let sharp = CORNER_COS.acos();
    let short: Vec<f32> = (0..n).map(|i| turn(pre, i, SHORT)).collect();
    (SHORT..n - SHORT)
        .filter(|&i| {
            let t = short[i];
            t >= sharp
                && t >= CORNER_SHARE * turn(pre, i, 2 * SHORT).max(t)
                && short[i - SHORT..i].iter().all(|&o| o < t)
                && short[i + 1..=i + SHORT].iter().all(|&o| o <= t)
        })
        .collect()
}

fn strengths(pre: &[Point2]) -> Vec<f32> {
    let n = pre.len();
    let mut sum = vec![0.0f32; n + 1];
    for j in 1..n.saturating_sub(1) {
        let (u, v) = (sub(pre[j], pre[j - 1]), sub(pre[j + 1], pre[j]));
        let t = (u.x * v.y - u.y * v.x).atan2(u.x * v.x + u.y * v.y);
        sum[j + 1] = sum[j] + t;
    }
    if n >= 2 {
        sum[n] = sum[n - 1];
    }
    let mut s: Vec<f32> = (0..n)
        .map(|i| {
            let (a, b) = (i.saturating_sub(BEND), (i + BEND).min(n - 1));
            let net = if b > a + 1 {
                (sum[b] - sum[a + 1]).abs()
            } else {
                0.0
            };
            let radius = if net > 1e-6 {
                (b - a) as f32 * STEP / net
            } else {
                f32::MAX
            };
            (KEEP_BEND * radius).clamp(LIGHTEST, STEADY)
        })
        .collect();
    for i in 1..n {
        s[i] = s[i].min(s[i - 1] + GROWTH);
    }
    for i in (0..n.saturating_sub(1)).rev() {
        s[i] = s[i].min(s[i + 1] + GROWTH);
    }
    s
}

pub fn flatten(points: &[Point2]) -> Vec<Point2> {
    let Some(&o) = points.first() else {
        return Vec::new();
    };
    let near: Vec<Point2> = points.iter().map(|p| sub(*p, o)).collect();
    steadied(&near)
        .into_iter()
        .map(|p| Point2::new(p.x + o.x, p.y + o.y))
        .collect()
}

fn steadied(points: &[Point2]) -> Vec<Point2> {
    let line = curve(points);
    if line.len() <= 2 {
        return line;
    }
    let r = resample(&line);
    if r.len() <= 2 {
        return r;
    }
    let ends = [0, r.len() - 1];
    let pre = evened(&r, &ends, |_| PRE / STEP);
    let mut anchors = vec![0];
    anchors.extend(corners(&pre));
    anchors.push(r.len() - 1);
    let strength = strengths(&pre);
    let mut held = r.clone();
    for &a in &anchors[1..anchors.len() - 1] {
        held[a] = pre[a];
    }
    let even = evened(&held, &anchors, |i| strength[i] / STEP);
    let mut keep = vec![false; even.len()];
    for &a in &anchors {
        keep[a] = true;
    }
    even.iter()
        .enumerate()
        .filter(|&(i, _)| i % 2 == 0 || keep[i])
        .map(|(_, p)| *p)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dist_to_segment(p: Point2, a: Point2, b: Point2) -> f32 {
        let (ab, ap) = (sub(b, a), sub(p, a));
        let l2 = ab.x * ab.x + ab.y * ab.y;
        let t = if l2 > 0.0 {
            ((ap.x * ab.x + ap.y * ab.y) / l2).clamp(0.0, 1.0)
        } else {
            0.0
        };
        len(sub(p, Point2::new(a.x + t * ab.x, a.y + t * ab.y)))
    }

    fn circle(samples: usize, r: f32) -> Vec<Point2> {
        (0..=samples)
            .map(|i| {
                let a = i as f32 / samples as f32 * std::f32::consts::TAU;
                Point2::new((200.0 + r * a.cos()).round(), (200.0 + r * a.sin()).round())
            })
            .collect()
    }

    #[test]
    fn a_fast_circle_comes_out_round() {
        let r = 120.0;
        let line = flatten(&circle(12, r));
        let off = |p: &Point2| (len(sub(*p, Point2::new(200.0, 200.0))) - r).abs();
        let worst = line.iter().map(off).fold(0.0f32, f32::max);
        assert!(worst < 1.75, "strays {worst} px from the true circle");
        let longest = line
            .windows(2)
            .map(|w| len(sub(w[1], w[0])))
            .fold(0.0f32, f32::max);
        assert!(longest < 16.0, "a {longest} px straight run");
    }

    #[test]
    fn a_straight_drag_stays_straight() {
        let pts: Vec<Point2> = (0..12)
            .map(|i| Point2::new(10.0 + 17.0 * i as f32, 40.0 + 6.0 * i as f32))
            .collect();
        let (a, b) = (pts[0], pts[pts.len() - 1]);
        for p in flatten(&pts) {
            assert!(dist_to_segment(p, a, b) < 1e-3, "{p:?} left the line");
        }
        let pts = [
            Point2::new(0.0, 0.0),
            Point2::new(3.0, 0.0),
            Point2::new(50.0, 0.0),
            Point2::new(52.0, 0.0),
        ];
        for p in flatten(&pts) {
            assert!(p.y.abs() < 1e-4 && (-1e-3..=52.001).contains(&p.x), "{p:?}");
        }
    }

    #[test]
    fn curve_passes_every_sample_and_keeps_endpoints() {
        let pts = circle(9, 60.0);
        let curved = curve(&pts);
        for p in &pts {
            assert!(curved.contains(p), "{p:?} skipped");
        }
        let steady = flatten(&pts);
        assert_eq!(steady.first(), pts.first());
        assert_eq!(steady.last(), pts.last());
    }

    #[test]
    fn sharp_corner_and_small_loop_keep_shape() {
        let vee: Vec<Point2> = (0..=40)
            .map(|i| {
                let x = i as f32 * 3.0;
                let y = if i <= 20 {
                    i as f32 * 4.0
                } else {
                    (40 - i) as f32 * 4.0
                };
                Point2::new(x, y)
            })
            .collect();
        let line = flatten(&vee);
        let tip = line
            .iter()
            .max_by(|a, b| a.y.total_cmp(&b.y))
            .copied()
            .unwrap();
        assert!((tip.y - 80.0).abs() < 4.5, "tip collapsed to {tip:?}");
        assert!(flatten(&[]).is_empty());
        assert_eq!(flatten(&[Point2::new(5.0, 6.0)]), vec![Point2::new(5.0, 6.0)]);
    }
}
