//! Geometry for editing marks after they are drawn: hit testing, bounds,
//! translation, step numbering, and crop clamping.

use super::{mark, step, text, Annotation, AnnotationKind, Point2, Rect};

pub const HIT_SLOP: f32 = 5.0;

pub fn text_extent(words: &str, font_size: f32) -> (f32, f32) {
    match words {
        "" => (0.0, text::line_height(text::clamp_px(font_size))),
        content => text::measure(content, font_size),
    }
}

fn text_box(position: Point2, words: &str, font_size: f32) -> Rect {
    let (w, h) = text_extent(words, font_size);
    Rect {
        x: position.x,
        y: position.y,
        w,
        h,
    }
}

fn dist(a: Point2, b: Point2) -> f32 {
    let (dx, dy) = (a.x - b.x, a.y - b.y);
    (dx * dx + dy * dy).sqrt()
}

fn dist_to_segment(p: Point2, a: Point2, b: Point2) -> f32 {
    let (ux, uy) = (b.x - a.x, b.y - a.y);
    let length_sq = ux * ux + uy * uy;
    if length_sq <= f32::EPSILON {
        return dist(p, a);
    }
    let along = (((p.x - a.x) * ux + (p.y - a.y) * uy) / length_sq).clamp(0.0, 1.0);
    dist(p, Point2::new(a.x + ux * along, a.y + uy * along))
}

fn reach(thickness: f32) -> f32 {
    HIT_SLOP + thickness * 0.5
}

fn near_path(points: &[Point2], p: Point2, within: f32) -> bool {
    if let [dot] = points {
        return dist(p, *dot) <= within;
    }
    points
        .windows(2)
        .any(|pair| dist_to_segment(p, pair[0], pair[1]) <= within)
}

fn near_box_outline(a: Point2, b: Point2, p: Point2, within: f32) -> bool {
    let frame = Rect::from_corners(a, b);
    let (left, top) = (frame.x, frame.y);
    let (right, bottom) = (frame.x + frame.w, frame.y + frame.h);
    let ring = [
        Point2::new(left, top),
        Point2::new(right, top),
        Point2::new(right, bottom),
        Point2::new(left, bottom),
        Point2::new(left, top),
    ];
    near_path(&ring, p, within)
}

fn near_ellipse_outline(a: Point2, b: Point2, p: Point2, within: f32) -> bool {
    let frame = Rect::from_corners(a, b);
    let (half_w, half_h) = (frame.w / 2.0, frame.h / 2.0);
    if half_w <= within || half_h <= within {
        return near_box_outline(a, b, p, within);
    }
    let centre = Point2::new(frame.x + half_w, frame.y + half_h);
    let from_centre = dist(p, centre);
    if from_centre <= f32::EPSILON {
        return half_w.min(half_h) <= within;
    }
    let (dir_x, dir_y) = (
        (p.x - centre.x) / from_centre,
        (p.y - centre.y) / from_centre,
    );
    let inverse_radius = ((dir_x / half_w).powi(2) + (dir_y / half_h).powi(2)).sqrt();
    if inverse_radius <= f32::EPSILON {
        return false;
    }
    (from_centre - 1.0 / inverse_radius).abs() <= within
}

fn grow(r: Rect, by: f32) -> Rect {
    Rect {
        x: r.x - by,
        y: r.y - by,
        w: r.w + by * 2.0,
        h: r.h + by * 2.0,
    }
}

fn step_box(center: Point2, number: u32, look: &step::StepLook) -> Rect {
    let (left, top, right, bottom) = step::extent(number, look);
    Rect {
        x: center.x + left,
        y: center.y + top,
        w: right - left,
        h: bottom - top,
    }
}

fn arrow_head_reach(thickness: f32) -> f32 {
    (thickness * 2.0).max(5.0)
}

pub fn hit_test(a: &Annotation, p: Point2) -> bool {
    use AnnotationKind as K;
    match &a.kind {
        K::Pen { stroke, points } | K::Marker { stroke, points } => {
            let within = reach(stroke.thickness);
            let longest = points
                .windows(2)
                .map(|w| dist(w[0], w[1]))
                .fold(0.0f32, f32::max);
            let b = span(points, within + longest * 2.0 / 3.0);
            if p.x < b.x || p.y < b.y || p.x > b.x + b.w || p.y > b.y + b.h {
                return false;
            }
            near_path(&super::freehand::flatten(points), p, within)
        }
        K::Line { stroke, start, end } => near_path(&[*start, *end], p, reach(stroke.thickness)),
        K::Arrow { stroke, start, end } => {
            dist_to_segment(p, *start, *end) <= reach(stroke.thickness)
                || dist(p, *end) <= arrow_head_reach(stroke.thickness) + HIT_SLOP
        }
        K::Rectangle { stroke, start, end } => {
            near_box_outline(*start, *end, p, reach(stroke.thickness))
        }
        K::Ellipse { stroke, start, end } => {
            near_ellipse_outline(*start, *end, p, reach(stroke.thickness))
        }
        K::Text {
            position,
            text: words,
            font_size,
            ..
        } => grow(text_box(*position, words, *font_size), HIT_SLOP).contains(p),
        K::Step {
            center,
            number,
            look,
        } => grow(step_box(*center, *number, look), HIT_SLOP).contains(p),
        K::TextMark { rects, .. } => rects.iter().any(|line| grow(*line, HIT_SLOP).contains(p)),
        K::Pixelate { start, end, .. } | K::Spotlight { start, end } => {
            grow(Rect::from_corners(*start, *end), HIT_SLOP).contains(p)
        }
        K::Magnify { center, edge, .. } => {
            dist(p, *center) <= super::magnify_radius(*center, *edge) + HIT_SLOP
        }
    }
}

pub fn hit_test_topmost(annotations: &[Annotation], p: Point2) -> Option<usize> {
    let topmost = |want_spotlight: bool| {
        annotations.iter().rposition(|a| {
            matches!(a.kind, AnnotationKind::Spotlight { .. }) == want_spotlight && hit_test(a, p)
        })
    };
    topmost(false).or_else(|| topmost(true))
}

fn span(points: &[Point2], pad: f32) -> Rect {
    let Some(first) = points.first() else {
        return Rect {
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 0.0,
        };
    };
    let (mut low, mut high) = (*first, *first);
    for q in points {
        low = Point2::new(low.x.min(q.x), low.y.min(q.y));
        high = Point2::new(high.x.max(q.x), high.y.max(q.y));
    }
    Rect {
        x: low.x - pad,
        y: low.y - pad,
        w: (high.x - low.x) + pad * 2.0,
        h: (high.y - low.y) + pad * 2.0,
    }
}

pub fn bounds(a: &Annotation) -> Rect {
    use AnnotationKind as K;
    match &a.kind {
        K::Pen { stroke, points } | K::Marker { stroke, points } => {
            span(&super::freehand::curve(points), stroke.thickness / 2.0)
        }
        K::Line { stroke, start, end }
        | K::Rectangle { stroke, start, end }
        | K::Ellipse { stroke, start, end } => span(&[*start, *end], stroke.thickness / 2.0),
        K::Arrow { stroke, start, end } => {
            span(&[*start, *end], arrow_head_reach(stroke.thickness))
        }
        K::Pixelate { start, end, .. } | K::Spotlight { start, end } => span(&[*start, *end], 0.0),
        K::Magnify {
            stroke,
            center,
            edge,
            ..
        } => {
            let outer = super::magnify_radius(*center, *edge) + stroke.thickness / 2.0;
            grow(
                Rect {
                    x: center.x,
                    y: center.y,
                    w: 0.0,
                    h: 0.0,
                },
                outer,
            )
        }
        K::Text {
            position,
            text: words,
            font_size,
            ..
        } => text_box(*position, words, *font_size),
        K::Step {
            center,
            number,
            look,
        } => step_box(*center, *number, look),
        K::TextMark { rects, look } => mark::bounds(rects, look.style),
    }
}

pub fn translate(a: &mut Annotation, dx: f32, dy: f32) {
    use AnnotationKind as K;
    let nudge = |q: &mut Point2| *q = Point2::new(q.x + dx, q.y + dy);
    match &mut a.kind {
        K::Pen { points, .. } | K::Marker { points, .. } => points.iter_mut().for_each(nudge),
        K::Line { start, end, .. }
        | K::Arrow { start, end, .. }
        | K::Rectangle { start, end, .. }
        | K::Ellipse { start, end, .. }
        | K::Pixelate { start, end, .. }
        | K::Spotlight { start, end }
        | K::Magnify {
            center: start,
            edge: end,
            ..
        } => {
            nudge(start);
            nudge(end);
        }
        K::Text {
            position: anchor, ..
        }
        | K::Step { center: anchor, .. } => nudge(anchor),
        K::TextMark { rects, .. } => {
            for line in rects.iter_mut() {
                line.x += dx;
                line.y += dy;
            }
        }
    }
}

pub fn translated(a: &Annotation, dx: f32, dy: f32) -> Annotation {
    let mut copy = a.clone();
    translate(&mut copy, dx, dy);
    copy
}

pub fn next_step_number(annotations: &[Annotation]) -> u32 {
    let highest = annotations.iter().filter_map(|a| match a.kind {
        AnnotationKind::Step { number, .. } => Some(number),
        _ => None,
    });
    highest.max().map_or(1, |n| n.saturating_add(1))
}

pub fn clamp_crop(
    rect: (i32, i32, i32, i32),
    img_w: i32,
    img_h: i32,
) -> Option<(i32, i32, i32, i32)> {
    if img_w <= 0 || img_h <= 0 {
        return None;
    }
    let x0 = rect.0.clamp(0, img_w - 1);
    let y0 = rect.1.clamp(0, img_h - 1);
    let x1 = (rect.0 + rect.2).clamp(x0 + 1, img_w);
    let y1 = (rect.1 + rect.3).clamp(y0 + 1, img_h);
    let (w, h) = (x1 - x0, y1 - y0);
    (w >= 4 && h >= 4).then_some((x0, y0, w, h))
}

#[cfg(test)]
mod tests {
    use super::super::{Rgba, StepLook, StepShape, Stroke};
    use super::*;

    fn pt(x: f32, y: f32) -> Point2 {
        Point2::new(x, y)
    }

    fn ink() -> Stroke {
        Stroke {
            color: Rgba::RED,
            thickness: 4.0,
        }
    }

    fn dragged(make: fn(Stroke, Point2) -> Annotation, start: Point2, end: Point2) -> Annotation {
        let mut mark = make(ink(), start);
        mark.extend(end);
        mark
    }

    #[test]
    fn a_pen_path_is_hit_along_each_segment_only() {
        let mut path = Annotation::pen(ink(), pt(10.0, 10.0));
        path.extend(pt(50.0, 10.0));
        path.extend(pt(50.0, 40.0));
        assert!(hit_test(&path, pt(30.0, 12.0)));
        assert!(hit_test(&path, pt(48.0, 30.0)));
        assert!(!hit_test(&path, pt(30.0, 35.0)));
        assert!(!hit_test(&path, pt(200.0, 200.0)));
    }

    #[test]
    fn a_one_point_pen_path_is_a_dot() {
        let dot = Annotation::pen(ink(), pt(10.0, 10.0));
        assert!(hit_test(&dot, pt(14.0, 14.0)));
        assert!(!hit_test(&dot, pt(40.0, 40.0)));
    }

    #[test]
    fn a_line_is_hit_on_the_segment_not_beyond_it() {
        let line = dragged(Annotation::line, pt(0.0, 0.0), pt(100.0, 100.0));
        assert!(hit_test(&line, pt(51.0, 49.0)));
        assert!(!hit_test(&line, pt(50.0, 70.0)));
        assert!(!hit_test(&line, pt(-40.0, -40.0)));
    }

    #[test]
    fn an_arrow_head_reaches_further_than_its_shaft() {
        let arrow = dragged(Annotation::arrow, pt(0.0, 0.0), pt(100.0, 0.0));
        assert!(hit_test(&arrow, pt(50.0, 6.0)));
        assert!(!hit_test(&arrow, pt(50.0, 10.0)));
        assert!(hit_test(&arrow, pt(100.0, 10.0)));
        assert!(!hit_test(&arrow, pt(50.0, 30.0)));
    }

    #[test]
    fn a_rectangle_is_a_hollow_frame() {
        let frame = dragged(Annotation::rectangle, pt(10.0, 10.0), pt(110.0, 60.0));
        assert!(hit_test(&frame, pt(60.0, 12.0)));
        assert!(hit_test(&frame, pt(108.0, 35.0)));
        assert!(hit_test(&frame, pt(60.0, 60.0)));
        assert!(!hit_test(&frame, pt(60.0, 35.0)));
    }

    #[test]
    fn an_ellipse_is_a_hollow_ring() {
        let ring = dragged(Annotation::ellipse, pt(0.0, 0.0), pt(200.0, 100.0));
        assert!(hit_test(&ring, pt(100.0, 2.0)));
        assert!(hit_test(&ring, pt(198.0, 50.0)));
        assert!(!hit_test(&ring, pt(100.0, 50.0)));
        assert!(!hit_test(&ring, pt(0.0, 0.0)));
    }

    #[test]
    fn a_flattened_ellipse_is_hit_like_a_line() {
        let flat = dragged(Annotation::ellipse, pt(0.0, 50.0), pt(100.0, 50.0));
        assert!(hit_test(&flat, pt(50.0, 52.0)));
        assert!(!hit_test(&flat, pt(50.0, 70.0)));
    }

    #[test]
    fn the_marker_is_six_times_wider_to_click() {
        let mut swipe = Annotation::marker(ink(), pt(0.0, 0.0), 0xC8);
        swipe.extend(pt(100.0, 0.0));
        assert!(hit_test(&swipe, pt(50.0, 16.0)));
        assert!(!hit_test(&swipe, pt(50.0, 18.0)));
    }

    #[test]
    fn text_is_hit_inside_its_measured_box_plus_slop() {
        let at = pt(20.0, 30.0);
        let label = Annotation::text(Rgba::RED, at, "hi");
        let (w, h) = text_extent("hi", text::DEFAULT_PX);
        assert!(w > 0.0 && h > 0.0);
        assert!(hit_test(&label, pt(at.x + 2.0, at.y + 2.0)));
        assert!(hit_test(
            &label,
            pt(at.x + w + HIT_SLOP - 1.0, at.y + h + HIT_SLOP - 1.0)
        ));
        assert!(!hit_test(&label, pt(at.x + w + HIT_SLOP + 1.0, at.y + 2.0)));
        assert!(!hit_test(&label, pt(at.x + 2.0, at.y + h + HIT_SLOP + 1.0)));
    }

    #[test]
    fn empty_text_is_one_line_tall_and_no_width() {
        let (w, h) = text_extent("", 30.0);
        assert_eq!(w, 0.0);
        assert_eq!(h, text::line_height(text::clamp_px(30.0)));
    }

    #[test]
    fn a_spotlight_wins_only_where_nothing_lies_above_it() {
        let mut spot = Annotation::spotlight(pt(0.0, 0.0));
        spot.extend(pt(200.0, 200.0));
        let top = Annotation::step(Rgba::RED, pt(100.0, 100.0), 1);
        let marks = vec![top, spot];
        assert_eq!(hit_test_topmost(&marks, pt(100.0, 100.0)), Some(0));
        assert_eq!(hit_test_topmost(&marks, pt(20.0, 20.0)), Some(1));
    }

    #[test]
    fn step_shapes_and_next_step_number_match_canvas() {
        let pin = Annotation::step_styled(
            pt(100.0, 100.0),
            1,
            StepLook::recipe(StepShape::Pin, Rgba::RED),
        );
        assert!(hit_test(&pin, pt(100.0, 100.0 - step::PIN_RISE)));
        assert!(!hit_test(&pin, pt(100.0, 130.0)));
        let pill = Annotation::step_styled(
            pt(50.0, 50.0),
            123,
            StepLook::recipe(StepShape::Pill, Rgba::RED),
        );
        assert!(bounds(&pill).w > step::RADIUS * 2.0);
        assert_eq!(next_step_number(&[pin, pill]), 124);
        assert_eq!(next_step_number(&[]), 1);
    }

    #[test]
    fn translate_and_clamp_crop_work_cleanly() {
        let mut rect = dragged(Annotation::rectangle, pt(10.0, 20.0), pt(60.0, 70.0));
        translate(&mut rect, 5.0, -5.0);
        let b = bounds(&rect);
        assert_eq!((b.x, b.y), (13.0, 13.0));
        assert_eq!(clamp_crop((-5, -5, 20, 20), 100, 100), Some((0, 0, 15, 15)));
        assert_eq!(clamp_crop((0, 0, 2, 2), 100, 100), None);
    }
}
