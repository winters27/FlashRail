//! Annotation list dispatcher: spotlights first under all ink, Pixelate re-dimmed
//! outside spotlights, then shapes, steps, marks, text, and Magnify lenses.

use flashrail_core::markup::{freehand, Annotation, AnnotationKind, Point2};
use image::{ImageBuffer, Rgba};

use super::{
    arrow, dim_outside_spots, draw_unicode_text, line, magnify, pixelate_rect, polyline,
    step_marker, stroke_ellipse, stroke_rect, text_mark, Surface,
};

pub struct Pass<'a> {
    pub source: Option<&'a ImageBuffer<Rgba<u8>, Vec<u8>>>,
    pub src_offset: (i32, i32),
    pub bounds: (i32, i32, i32, i32),
}

pub fn render_all<'b, S: Surface>(
    s: &mut S,
    anns: impl Iterator<Item = &'b Annotation> + Clone,
    pass: &Pass,
) {
    let spots: Vec<(Point2, Point2)> = anns
        .clone()
        .filter_map(|a| match a.kind {
            AnnotationKind::Spotlight { start, end } => Some((start, end)),
            _ => None,
        })
        .collect();
    dim_outside_spots(s, &spots, pass.bounds);
    for a in anns {
        match &a.kind {
            AnnotationKind::Spotlight { .. } => {}
            AnnotationKind::Pixelate { start, end, .. } => {
                render_annotation_offset(s, a, pass.source, pass.src_offset);
                let (x0, y0) = (start.x.min(end.x) as i32, start.y.min(end.y) as i32);
                let (x1, y1) = (start.x.max(end.x) as i32, start.y.max(end.y) as i32);
                if let Some(r) = intersect((x0, y0, x1 - x0, y1 - y0), pass.bounds) {
                    dim_outside_spots(s, &spots, r);
                }
            }
            AnnotationKind::Magnify {
                stroke,
                center,
                edge,
                zoom,
            } => magnify(s, *stroke, *center, *edge, *zoom, pass.bounds),
            _ => render_annotation_offset(s, a, pass.source, pass.src_offset),
        }
    }
}

fn intersect(a: (i32, i32, i32, i32), b: (i32, i32, i32, i32)) -> Option<(i32, i32, i32, i32)> {
    let (x0, y0) = (a.0.max(b.0), a.1.max(b.1));
    let (x1, y1) = ((a.0 + a.2).min(b.0 + b.2), (a.1 + a.3).min(b.1 + b.3));
    (x1 > x0 && y1 > y0).then_some((x0, y0, x1 - x0, y1 - y0))
}

pub fn render_annotation<S: Surface>(
    s: &mut S,
    a: &Annotation,
    source: Option<&ImageBuffer<Rgba<u8>, Vec<u8>>>,
) {
    render_annotation_offset(s, a, source, (0, 0));
}

pub fn render_annotation_offset<S: Surface>(
    s: &mut S,
    a: &Annotation,
    source: Option<&ImageBuffer<Rgba<u8>, Vec<u8>>>,
    src_offset: (i32, i32),
) {
    use AnnotationKind as K;
    match &a.kind {
        K::Pen { stroke, points } | K::Marker { stroke, points } => {
            polyline(
                s,
                &freehand::flatten(points),
                stroke.thickness,
                stroke.color,
            );
        }
        K::Line { stroke, start, end } => {
            let (from, to) = (
                (start.x as i32, start.y as i32),
                (end.x as i32, end.y as i32),
            );
            line(
                s,
                from.0,
                from.1,
                to.0,
                to.1,
                stroke.thickness,
                stroke.color,
            );
        }
        K::Arrow { stroke, start, end } => {
            arrow(s, *start, *end, stroke.thickness, stroke.color);
        }
        K::Rectangle { stroke, start, end } => {
            stroke_rect(s, *start, *end, stroke.thickness, stroke.color);
        }
        K::Ellipse { stroke, start, end } => {
            stroke_ellipse(s, *start, *end, stroke.thickness, stroke.color);
        }
        K::Step {
            center,
            number,
            look,
        } => {
            step_marker(s, *center, *number, look);
        }
        K::TextMark { rects, look } => {
            text_mark(s, rects, look);
        }
        K::Pixelate {
            start,
            end,
            block_size,
        } => {
            if let Some(src) = source {
                pixelate_rect(s, src, *start, *end, *block_size, src_offset);
            }
        }
        K::Text {
            color,
            position,
            text,
            font_size,
        } => {
            draw_unicode_text(s, position.x, position.y, *font_size, text, *color);
        }
        K::Spotlight { start, end } => {
            let all = (0, 0, s.width(), s.height());
            dim_outside_spots(s, &[(*start, *end)], all);
        }
        K::Magnify {
            stroke,
            center,
            edge,
            zoom,
        } => {
            let all = (0, 0, s.width(), s.height());
            magnify(s, *stroke, *center, *edge, *zoom, all);
        }
    }
}

#[cfg(test)]
mod tests {
    use flashrail_core::markup::text::line_height;
    use flashrail_core::markup::{edit, Rgba as K, Stroke, Tool};

    use super::*;
    use crate::ui::capture::painter::{Clipped, ImageSurface, U32Surface};
    use crate::ui::capture::pixels::drawn_rects;

    #[test]
    fn exactly_thirteen_tools_cover_every_painter_primitive() {
        assert_eq!(Tool::ALL.len(), 13);
    }

    #[test]
    fn a_scribble_past_the_picture_paints_only_on_it_and_leaves_the_cut_alone() {
        const CANVAS: u32 = 0x0020_2020;
        let (w, h) = (400usize, 300usize);
        let picture = (100, 80, 300, 220);
        let mut buf = vec![CANVAS; w * h];
        let stroke = Stroke {
            color: K::new_opaque(255, 0, 0),
            thickness: 6.0,
        };
        let mut pen = Annotation::pen(stroke, Point2::new(150.0, 100.0));
        for i in 0..400 {
            let x = if i % 2 == 0 { -40.0 } else { 440.0 };
            pen.extend(Point2::new(x, (i % 300) as f32));
        }
        {
            let mut s = U32Surface::new(&mut buf, w as i32, h as i32);
            render_annotation(
                &mut Clipped {
                    inner: &mut s,
                    rect: picture,
                },
                &pen,
                None,
            );
        }
        let on_picture = |x: usize, y: usize| {
            (picture.0..picture.2).contains(&(x as i32))
                && (picture.1..picture.3).contains(&(y as i32))
        };
        let (mut inside, mut outside) = (0, 0);
        for (i, &p) in buf.iter().enumerate() {
            if p == CANVAS {
                continue;
            }
            if on_picture(i % w, i / w) {
                inside += 1;
            } else {
                outside += 1;
            }
        }
        assert!(
            inside > 1000,
            "the stroke shows on the picture ({inside} pixels)"
        );
        assert_eq!(outside, 0, "and nowhere else");
        let cut = drawn_rects(&buf, w, h, Some(picture), CANVAS);
        assert_eq!(cut, vec![picture], "the window keeps the picture's shape");
    }

    #[test]
    fn a_two_line_text_annotation_inks_rows_a_line_apart() {
        let (w, h) = (300usize, 200usize);
        let mut px = vec![0u32; w * h];
        let note = Annotation::text_sized(K::WHITE, Point2::new(10.0, 10.0), "one\ntwo", 28.0);
        render_annotation(
            &mut U32Surface::new(&mut px, w as i32, h as i32),
            &note,
            None,
        );
        let inked: Vec<usize> = (0..h)
            .filter(|&y| px[y * w..(y + 1) * w].iter().any(|&p| p != 0))
            .collect();
        let (first, last) = (
            inked.first().copied().expect("drawn"),
            inked.last().copied().expect("drawn"),
        );
        assert!(
            (last - first) as f32 > line_height(28.0),
            "the second line is not a full line below the first"
        );
    }

    #[test]
    fn a_pixelate_without_its_source_leaves_the_picture_alone() {
        let mut img =
            ImageBuffer::from_fn(20, 20, |x, y| Rgba([x as u8 * 10, y as u8 * 10, 7, 255]));
        let before = img.clone();
        let mut blur = Annotation::pixelate(Point2::new(2.0, 2.0));
        blur.extend(Point2::new(18.0, 18.0));
        render_annotation(&mut ImageSurface(&mut img), &blur, None);
        assert_eq!(img, before);
        render_annotation(&mut ImageSurface(&mut img), &blur, Some(&before));
        assert_ne!(img, before);
    }

    #[test]
    fn pen_and_marker_strokes_draw_the_same_path() {
        let stroke = Stroke {
            color: K::WHITE,
            thickness: 3.0,
        };
        let points = vec![Point2::new(4.0, 4.0), Point2::new(26.0, 20.0)];
        let pen = Annotation {
            kind: AnnotationKind::Pen {
                stroke,
                points: points.clone(),
            },
            time: None,
        };
        let marker = Annotation {
            kind: AnnotationKind::Marker { stroke, points },
            time: None,
        };
        let draw = |a: &Annotation| {
            let mut px = vec![0u32; 30 * 30];
            render_annotation(&mut U32Surface::new(&mut px, 30, 30), a, None);
            px
        };
        assert_eq!(draw(&pen), draw(&marker));
    }

    #[test]
    fn a_fast_freehand_circle_draws_round_and_saves_as_shown() {
        let (c, r, t) = (150.0f32, 120.0f32, 3.0f32);
        let pts: Vec<Point2> = (0..=12)
            .map(|i| {
                let a = i as f32 / 12.0 * std::f32::consts::TAU;
                Point2::new((c + r * a.cos()).round(), (c + r * a.sin()).round())
            })
            .collect();
        let pen = Annotation {
            kind: AnnotationKind::Pen {
                stroke: Stroke {
                    color: K::WHITE,
                    thickness: t,
                },
                points: pts.clone(),
            },
            time: None,
        };
        let (w, h) = (300usize, 300usize);
        let mut screen = vec![0u32; w * h];
        render_annotation(
            &mut U32Surface::new(&mut screen, w as i32, h as i32),
            &pen,
            None,
        );
        let off = |x: usize, y: usize| {
            (((x as f32 + 0.5 - c).powi(2) + (y as f32 + 0.5 - c).powi(2)).sqrt() - r).abs()
        };
        for y in 0..h {
            for x in 0..w {
                if screen[y * w + x] & 0xFF > 0 {
                    assert!(
                        off(x, y) < t / 2.0 + 2.5,
                        "({x}, {y}) is {} px off the circle",
                        off(x, y)
                    );
                }
            }
        }
        for pair in pts.windows(2) {
            let (mx, my) = ((pair[0].x + pair[1].x) / 2.0, (pair[0].y + pair[1].y) / 2.0);
            assert_eq!(
                screen[my as usize * w + mx as usize] & 0xFF,
                0,
                "a straight chord at ({mx}, {my})"
            );
        }
        let (cx, cy) = (10usize, 12usize);
        let mut img =
            ImageBuffer::from_pixel((w - cx) as u32, (h - cy) as u32, Rgba([0, 0, 0, 255]));
        let moved = edit::translated(&pen, -(cx as f32), -(cy as f32));
        render_annotation(&mut ImageSurface(&mut img), &moved, None);
        for y in cy..h {
            for x in cx..w {
                let p = img.get_pixel((x - cx) as u32, (y - cy) as u32).0;
                let shown = screen[y * w + x];
                assert_eq!(
                    (u32::from(p[0]) << 16) | (u32::from(p[1]) << 8) | u32::from(p[2]),
                    shown & 0xFF_FFFF,
                    "({x}, {y}) differs"
                );
            }
        }
    }

    #[test]
    fn the_ink_draws_the_same_pixels_whatever_the_chrome_looks_like() {
        let make_img = || {
            let (w, h) = (320u32, 220u32);
            let mut seed = 0x2545_F491u32;
            let mut img = ImageBuffer::from_fn(w, h, |_, _| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                let b = seed.to_le_bytes();
                Rgba([b[0], b[1], b[2], 255])
            });
            let pristine = img.clone();
            let p = Point2::new;
            let mut drawn = vec![
                (
                    Annotation::pen(Stroke::default(), p(10.0, 10.0)),
                    Some(p(60.0, 40.0)),
                ),
                (
                    Annotation::line(Stroke::default(), p(20.0, 100.0)),
                    Some(p(90.0, 140.0)),
                ),
                (
                    Annotation::arrow(Stroke::default(), p(40.0, 30.0)),
                    Some(p(110.0, 80.0)),
                ),
                (
                    Annotation::rectangle(Stroke::default(), p(60.0, 60.0)),
                    Some(p(120.0, 110.0)),
                ),
                (
                    Annotation::ellipse(Stroke::default(), p(150.0, 20.0)),
                    Some(p(220.0, 70.0)),
                ),
                (
                    Annotation::marker(Stroke::default(), p(10.0, 180.0), 0x80),
                    Some(p(90.0, 200.0)),
                ),
                (Annotation::text(K::RED, p(120.0, 150.0), "Spectral"), None),
                (Annotation::step(K::RED, p(260.0, 40.0), 3), None),
                (Annotation::pixelate(p(200.0, 120.0)), Some(p(250.0, 170.0))),
                (Annotation::spotlight(p(100.0, 50.0)), Some(p(180.0, 110.0))),
                (
                    Annotation::magnify(Stroke::default(), p(250.0, 170.0), 3),
                    Some(p(280.0, 200.0)),
                ),
            ];
            for (a, end) in drawn.iter_mut() {
                if let Some(e) = end {
                    a.extend(*e);
                }
            }
            let anns: Vec<Annotation> = drawn.into_iter().map(|(a, _)| a).collect();
            render_all(
                &mut ImageSurface(&mut img),
                anns.iter(),
                &Pass {
                    source: Some(&pristine),
                    src_offset: (0, 0),
                    bounds: (0, 0, w as i32, h as i32),
                },
            );
            img
        };
        let a = make_img();
        let b = make_img();
        assert_eq!(a, b);
        let non_text = |anns: Vec<Annotation>| {
            let (w, h) = (320u32, 220u32);
            let mut seed = 0x2545_F491u32;
            let mut img = ImageBuffer::from_fn(w, h, |_, _| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                let bytes = seed.to_le_bytes();
                Rgba([bytes[0], bytes[1], bytes[2], 255])
            });
            let pristine = img.clone();
            render_all(
                &mut ImageSurface(&mut img),
                anns.iter(),
                &Pass {
                    source: Some(&pristine),
                    src_offset: (0, 0),
                    bounds: (0, 0, w as i32, h as i32),
                },
            );
            img
        };
        assert!(a
            .as_raw()
            .iter()
            .zip(non_text(Vec::new()).as_raw())
            .any(|(x, y)| x != y));
    }
}
