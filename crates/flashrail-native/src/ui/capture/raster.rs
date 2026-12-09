//! `tiny-skia` software rasterizer for FlashRail's 13-tool annotation studio.
//!
//! Renders every [`AnnotationKind`] cleanly into a premultiplied RGBA
//! `tiny_skia::Pixmap`, applies crop and [`OutputFrame`] (`Plain`, `Border`,
//! `Shadow`), and encodes straight to PNG bytes for GPUI `Image::from_bytes`
//! display, clipboard copy, save, upload, and pinning — with zero new crates.

use flashrail_core::markup::{
    freehand, magnify_radius, Annotation, AnnotationKind, ArrowHead, OutputFrame, Point2, Rect,
    Rgba, StepLook, StepShape, STEP_BASE_RADIUS,
};
use tiny_skia::{
    BlendMode, Color, FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, PixmapPaint,
    Stroke as SkiaStroke, Transform,
};

/// Decoded RGBA8 pixel buffer (un-premultiplied).
#[derive(Clone, Debug)]
pub struct RgbaBuffer {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Decodes PNG bytes into an un-premultiplied RGBA8 buffer using `flashrail-core`'s PNG decoder.
pub fn decode_png_rgba(png_bytes: &[u8]) -> Result<RgbaBuffer, String> {
    let (mut bgra, w, h) = flashrail_core::ocr::bgra_from_png(png_bytes)?;
    if w <= 0 || h <= 0 {
        return Err("image has empty dimensions".to_string());
    }
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    Ok(RgbaBuffer {
        width: w as u32,
        height: h as u32,
        rgba: bgra,
    })
}

/// Encodes a premultiplied `tiny_skia::Pixmap` to PNG bytes.
pub fn pixmap_to_png(pixmap: &Pixmap) -> Result<Vec<u8>, String> {
    pixmap
        .encode_png()
        .map_err(|e| format!("could not encode PNG: {e}"))
}

fn skia_color(c: Rgba) -> Color {
    Color::from_rgba8(c.r, c.g, c.b, c.a)
}

fn premul_pixmap_from_rgba(buf: &RgbaBuffer) -> Result<Pixmap, String> {
    let mut pixmap = Pixmap::new(buf.width, buf.height)
        .ok_or_else(|| "could not allocate raster canvas".to_string())?;
    let dst = pixmap.data_mut();
    for (s, d) in buf.rgba.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
        let a = u16::from(s[3]);
        if a == 255 {
            d.copy_from_slice(s);
        } else if a == 0 {
            d.copy_from_slice(&[0, 0, 0, 0]);
        } else {
            d[0] = ((u16::from(s[0]) * a + 127) / 255) as u8;
            d[1] = ((u16::from(s[1]) * a + 127) / 255) as u8;
            d[2] = ((u16::from(s[2]) * a + 127) / 255) as u8;
            d[3] = s[3];
        }
    }
    Ok(pixmap)
}

/// Renders the base image + all annotations + optional crop + output frame into a `Pixmap`.
pub fn render_scene(
    base: &RgbaBuffer,
    annotations: &[Annotation],
    crop: Option<(i32, i32, i32, i32)>,
    frame: OutputFrame,
) -> Result<Pixmap, String> {
    let mut canvas = premul_pixmap_from_rgba(base)?;

    // 1. Pixelate & Blur redaction marks operate directly on the base pixels first.
    for ann in annotations {
        match &ann.kind {
            AnnotationKind::Pixelate {
                start,
                end,
                block_size,
            } => apply_pixelate(&mut canvas, Rect::from_corners(*start, *end), *block_size),
            AnnotationKind::Blur { start, end, radius } => {
                apply_box_blur(&mut canvas, Rect::from_corners(*start, *end), *radius);
            }
            _ => {}
        }
    }

    // 2. Spotlight pass dims everything outside the union of spotlight rects.
    let spotlights: Vec<Rect> = annotations
        .iter()
        .filter_map(|a| match a.kind {
            AnnotationKind::Spotlight { start, end } => {
                let r = Rect::from_corners(start, end);
                (!r.is_empty()).then_some(r)
            }
            _ => None,
        })
        .collect();
    if !spotlights.is_empty() {
        apply_spotlights(&mut canvas, &spotlights);
    }

    // 3. Magnify lenses sample from the post-redaction premultiplied canvas
    // so lenses never expose redacted areas or break premultiplied alpha invariants.
    let has_magnify = annotations
        .iter()
        .any(|a| matches!(a.kind, AnnotationKind::Magnify { .. }));
    if has_magnify {
        let snapshot = canvas.clone();
        for ann in annotations {
            if let AnnotationKind::Magnify {
                stroke,
                center,
                edge,
                zoom,
            } = &ann.kind
            {
                draw_magnify(&mut canvas, &snapshot, *center, *edge, *zoom, *stroke);
            }
        }
    }

    // 4. All vector marks (highlights, markers, shapes, lines, arrows, pens, text, steps).
    for ann in annotations {
        match &ann.kind {
            AnnotationKind::Highlight { color, start, end } => {
                draw_filled_rect(&mut canvas, Rect::from_corners(*start, *end), *color, 4.0);
            }
            AnnotationKind::Marker { stroke, points } => {
                draw_freehand(&mut canvas, points, stroke.color, stroke.thickness, true);
            }
            AnnotationKind::Pen { stroke, points } => {
                draw_freehand(&mut canvas, points, stroke.color, stroke.thickness, false);
            }
            AnnotationKind::Line { stroke, start, end } => {
                draw_segment(&mut canvas, *start, *end, stroke.color, stroke.thickness);
            }
            AnnotationKind::Arrow {
                stroke,
                start,
                end,
                head,
            } => {
                draw_arrow(&mut canvas, *start, *end, *head, stroke.color, stroke.thickness);
            }
            AnnotationKind::Rectangle {
                stroke,
                start,
                end,
                filled,
            } => {
                let r = Rect::from_corners(*start, *end);
                if *filled {
                    draw_filled_rect(&mut canvas, r, stroke.color, 3.0);
                } else {
                    draw_stroked_rect(&mut canvas, r, stroke.color, stroke.thickness);
                }
            }
            AnnotationKind::Ellipse {
                stroke,
                start,
                end,
                filled,
            } => {
                draw_ellipse(
                    &mut canvas,
                    Rect::from_corners(*start, *end),
                    stroke.color,
                    stroke.thickness,
                    *filled,
                );
            }
            AnnotationKind::Text {
                color,
                position,
                text,
                font_size,
                backdrop,
            } => {
                draw_text_mark(&mut canvas, *position, text, *color, *font_size, *backdrop);
            }
            AnnotationKind::Step {
                center,
                number,
                look,
            } => {
                draw_step_badge(&mut canvas, *center, *number, *look);
            }
            AnnotationKind::Pixelate { .. }
            | AnnotationKind::Blur { .. }
            | AnnotationKind::Spotlight { .. }
            | AnnotationKind::Magnify { .. } => {}
        }
    }

    // 5. Optional crop.
    let cropped = if let Some((cx, cy, cw, ch)) = crop {
        crop_pixmap(&canvas, cx, cy, cw, ch)?
    } else {
        canvas
    };

    // 6. Optional output frame (`Plain`, `Border`, `Shadow`).
    apply_output_frame(&cropped, frame)
}

/// Convenience wrapper returning standard-compression PNG bytes for Copy/Save/Pin/Upload.
pub fn render_scene_png(
    base: &RgbaBuffer,
    annotations: &[Annotation],
    crop: Option<(i32, i32, i32, i32)>,
    frame: OutputFrame,
) -> Result<Vec<u8>, String> {
    let pixmap = render_scene(base, annotations, crop, frame)?;
    pixmap_to_png(&pixmap)
}

/// Low-latency preview PNG (`Compression::Fastest`) for live Markup canvas redraws.
pub fn render_scene_fast_png(
    base: &RgbaBuffer,
    annotations: &[Annotation],
    crop: Option<(i32, i32, i32, i32)>,
    frame: OutputFrame,
) -> Result<Vec<u8>, String> {
    let pixmap = render_scene(base, annotations, crop, frame)?;
    // Un-premultiply only semi-transparent pixels; opaque pixels copy directly.
    let src = pixmap.data();
    let mut rgba = Vec::with_capacity(src.len());
    for p in src.chunks_exact(4) {
        let a = p[3];
        if a == 255 || a == 0 {
            rgba.extend_from_slice(p);
        } else {
            let af = f32::from(a) / 255.0;
            rgba.push(((f32::from(p[0]) / af).min(255.0)) as u8);
            rgba.push(((f32::from(p[1]) / af).min(255.0)) as u8);
            rgba.push(((f32::from(p[2]) / af).min(255.0)) as u8);
            rgba.push(a);
        }
    }
    flashrail_core::capture::encode_fast_png_rgba(&rgba, pixmap.width(), pixmap.height())
}

// ---------------------------------------------------------------------------
// Pixel Effects (Pixelate, Blur, Spotlight, Magnify)
// ---------------------------------------------------------------------------

fn clamp_rect_u32(r: Rect, w: u32, h: u32) -> Option<(u32, u32, u32, u32)> {
    let x0 = (r.x.floor() as i32).clamp(0, w as i32) as u32;
    let y0 = (r.y.floor() as i32).clamp(0, h as i32) as u32;
    let x1 = ((r.x + r.w).ceil() as i32).clamp(0, w as i32) as u32;
    let y1 = ((r.y + r.h).ceil() as i32).clamp(0, h as i32) as u32;
    (x1 > x0 && y1 > y0).then_some((x0, y0, x1, y1))
}

fn apply_pixelate(pixmap: &mut Pixmap, rect: Rect, block_size: u32) {
    let (w, h) = (pixmap.width(), pixmap.height());
    let Some((x0, y0, x1, y1)) = clamp_rect_u32(rect, w, h) else {
        return;
    };
    let step = block_size.max(4);
    let data = pixmap.data_mut();
    let mut by = y0;
    while by < y1 {
        let by_end = (by + step).min(y1);
        let mut bx = x0;
        while bx < x1 {
            let bx_end = (bx + step).min(x1);
            let mut sum = [0u64; 4];
            let mut count = 0u64;
            for y in by..by_end {
                for x in bx..bx_end {
                    let i = ((y * w + x) * 4) as usize;
                    for c in 0..4 {
                        sum[c] += u64::from(data[i + c]);
                    }
                    count += 1;
                }
            }
            if count > 0 {
                let avg = [
                    (sum[0] / count) as u8,
                    (sum[1] / count) as u8,
                    (sum[2] / count) as u8,
                    (sum[3] / count) as u8,
                ];
                for y in by..by_end {
                    for x in bx..bx_end {
                        let i = ((y * w + x) * 4) as usize;
                        data[i..i + 4].copy_from_slice(&avg);
                    }
                }
            }
            bx = bx_end;
        }
        by = by_end;
    }
}

fn apply_box_blur(pixmap: &mut Pixmap, rect: Rect, radius: u32) {
    let (w, h) = (pixmap.width(), pixmap.height());
    let Some((x0, y0, x1, y1)) = clamp_rect_u32(rect, w, h) else {
        return;
    };
    let rw = (x1 - x0) as usize;
    let rh = (y1 - y0) as usize;
    let rad = (radius.clamp(2, 16)) as usize;
    let mut src = vec![0u8; rw * rh * 4];
    {
        let data = pixmap.data();
        for y in 0..rh {
            let from = (((y0 as usize + y) * w as usize + x0 as usize) * 4) as usize;
            let to = y * rw * 4;
            src[to..to + rw * 4].copy_from_slice(&data[from..from + rw * 4]);
        }
    }
    let mut tmp = vec![0u8; rw * rh * 4];
    // 2-pass separable box blur approximates a clean Gaussian smoothly and quickly.
    for _ in 0..2 {
        // Horizontal pass.
        for y in 0..rh {
            let row = y * rw * 4;
            for x in 0..rw {
                let lo = x.saturating_sub(rad);
                let hi = (x + rad).min(rw - 1);
                let mut sum = [0u32; 4];
                let count = (hi - lo + 1) as u32;
                for sx in lo..=hi {
                    let i = row + sx * 4;
                    for c in 0..4 {
                        sum[c] += u32::from(src[i + c]);
                    }
                }
                let out = row + x * 4;
                for c in 0..4 {
                    tmp[out + c] = (sum[c] / count) as u8;
                }
            }
        }
        // Vertical pass.
        for y in 0..rh {
            let lo = y.saturating_sub(rad);
            let hi = (y + rad).min(rh - 1);
            let count = (hi - lo + 1) as u32;
            for x in 0..rw {
                let mut sum = [0u32; 4];
                for sy in lo..=hi {
                    let i = (sy * rw + x) * 4;
                    for c in 0..4 {
                        sum[c] += u32::from(tmp[i + c]);
                    }
                }
                let out = (y * rw + x) * 4;
                for c in 0..4 {
                    src[out + c] = (sum[c] / count) as u8;
                }
            }
        }
    }
    let data = pixmap.data_mut();
    for y in 0..rh {
        let to = (((y0 as usize + y) * w as usize + x0 as usize) * 4) as usize;
        let from = y * rw * 4;
        data[to..to + rw * 4].copy_from_slice(&src[from..from + rw * 4]);
    }
}

fn apply_spotlights(pixmap: &mut Pixmap, rects: &[Rect]) {
    let (w, h) = (pixmap.width(), pixmap.height());
    let data = pixmap.data_mut();
    for y in 0..h {
        let fy = y as f32 + 0.5;
        for x in 0..w {
            let fx = x as f32 + 0.5;
            let lit = rects.iter().any(|r| r.contains(Point2::new(fx, fy)));
            if !lit {
                let i = ((y * w + x) * 4) as usize;
                // Dim outside spotlight to ~42% brightness.
                data[i] = ((u16::from(data[i]) * 108) / 255) as u8;
                data[i + 1] = ((u16::from(data[i + 1]) * 108) / 255) as u8;
                data[i + 2] = ((u16::from(data[i + 2]) * 108) / 255) as u8;
            }
        }
    }
    // Crisp hairline border around each spotlight opening.
    for r in rects {
        draw_stroked_rect(pixmap, *r, Rgba::new(255, 255, 255, 190), 1.5);
    }
}

fn draw_magnify(
    pixmap: &mut Pixmap,
    source: &Pixmap,
    center: Point2,
    edge: Point2,
    zoom: u32,
    stroke: flashrail_core::markup::Stroke,
) {
    let radius = magnify_radius(center, edge);
    if radius < 8.0 {
        return;
    }
    let (w, h) = (pixmap.width(), pixmap.height());
    let (sw, sh) = (source.width(), source.height());
    let sdata = source.data();
    let zoom_f = (zoom.clamp(2, 4)) as f32;
    let r2 = radius * radius;
    let x0 = ((center.x - radius).floor() as i32).clamp(0, w as i32) as u32;
    let y0 = ((center.y - radius).floor() as i32).clamp(0, h as i32) as u32;
    let x1 = ((center.x + radius).ceil() as i32).clamp(0, w as i32) as u32;
    let y1 = ((center.y + radius).ceil() as i32).clamp(0, h as i32) as u32;
    let data = pixmap.data_mut();
    for y in y0..y1 {
        let dy = y as f32 + 0.5 - center.y;
        for x in x0..x1 {
            let dx = x as f32 + 0.5 - center.x;
            if dx * dx + dy * dy <= r2 {
                let sx = (center.x + dx / zoom_f).round() as i32;
                let sy = (center.y + dy / zoom_f).round() as i32;
                let sx = sx.clamp(0, sw as i32 - 1) as u32;
                let sy = sy.clamp(0, sh as i32 - 1) as u32;
                let si = ((sy * sw + sx) * 4) as usize;
                let di = ((y * w + x) * 4) as usize;
                data[di..di + 4].copy_from_slice(&sdata[si..si + 4]);
            }
        }
    }
    // Outer ring + subtle white inner lip.
    draw_circle_outline(pixmap, center, radius, Rgba::new(255, 255, 255, 210), stroke.thickness + 2.0);
    draw_circle_outline(pixmap, center, radius, stroke.color, stroke.thickness);
}

// ---------------------------------------------------------------------------
// Vector Drawing Primitives
// ---------------------------------------------------------------------------

fn paint_of(color: Rgba, blend: BlendMode) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color(skia_color(color));
    paint.anti_alias = true;
    paint.blend_mode = blend;
    paint
}

fn stroke_of(width: f32) -> SkiaStroke {
    SkiaStroke {
        // Keep width >= 1.5 so tiny-skia 0.11.4 never enters its hairline cubic
        // rasterizer path (`hairline_aa.rs` asserts on curved hairlines).
        width: width.max(1.5),
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..SkiaStroke::default()
    }
}

fn draw_freehand(pixmap: &mut Pixmap, points: &[Point2], color: Rgba, width: f32, marker: bool) {
    let smoothed = freehand::flatten(points);
    if smoothed.is_empty() {
        return;
    }
    let mut pb = PathBuilder::new();
    pb.move_to(smoothed[0].x, smoothed[0].y);
    if smoothed.len() == 1 {
        pb.line_to(smoothed[0].x + 0.1, smoothed[0].y + 0.1);
    } else {
        for p in &smoothed[1..] {
            pb.line_to(p.x, p.y);
        }
    }
    if let Some(path) = pb.finish() {
        let blend = if marker {
            BlendMode::SourceOver
        } else {
            BlendMode::SourceOver
        };
        let paint = paint_of(color, blend);
        pixmap.stroke_path(&path, &paint, &stroke_of(width), Transform::identity(), None);
    }
}

fn draw_segment(pixmap: &mut Pixmap, a: Point2, b: Point2, color: Rgba, width: f32) {
    let mut pb = PathBuilder::new();
    pb.move_to(a.x, a.y);
    pb.line_to(b.x, b.y);
    if let Some(path) = pb.finish() {
        let paint = paint_of(color, BlendMode::SourceOver);
        pixmap.stroke_path(&path, &paint, &stroke_of(width), Transform::identity(), None);
    }
}

fn draw_arrow(
    pixmap: &mut Pixmap,
    start: Point2,
    end: Point2,
    head: ArrowHead,
    color: Rgba,
    width: f32,
) {
    let dx = end.x - start.x;
    let dy = end.y - start.y;
    let len = (dx * dx + dy * dy).sqrt();
    if len < 2.0 {
        return;
    }
    let ux = dx / len;
    let uy = dy / len;
    let px = -uy;
    let py = ux;

    let head_len = (width * 3.8).clamp(14.0, 38.0).min(len * 0.75);
    let head_half_w = head_len * 0.46;

    // Shorten shaft slightly for solid/barbed arrowheads so the tip stays needle-sharp.
    let shaft_end = match head {
        ArrowHead::Open => end,
        ArrowHead::Solid | ArrowHead::Barbed => Point2::new(
            end.x - ux * head_len * 0.58,
            end.y - uy * head_len * 0.58,
        ),
    };
    draw_segment(pixmap, start, shaft_end, color, width);

    let left = Point2::new(
        end.x - ux * head_len + px * head_half_w,
        end.y - uy * head_len + py * head_half_w,
    );
    let right = Point2::new(
        end.x - ux * head_len - px * head_half_w,
        end.y - uy * head_len - py * head_half_w,
    );

    match head {
        ArrowHead::Open => {
            let mut pb = PathBuilder::new();
            pb.move_to(left.x, left.y);
            pb.line_to(end.x, end.y);
            pb.line_to(right.x, right.y);
            if let Some(path) = pb.finish() {
                let paint = paint_of(color, BlendMode::SourceOver);
                pixmap.stroke_path(&path, &paint, &stroke_of(width), Transform::identity(), None);
            }
        }
        ArrowHead::Solid => {
            let mut pb = PathBuilder::new();
            pb.move_to(end.x, end.y);
            pb.line_to(left.x, left.y);
            pb.line_to(right.x, right.y);
            pb.close();
            if let Some(path) = pb.finish() {
                let paint = paint_of(color, BlendMode::SourceOver);
                pixmap.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
            }
        }
        ArrowHead::Barbed => {
            let notch = Point2::new(end.x - ux * head_len * 0.72, end.y - uy * head_len * 0.72);
            let mut pb = PathBuilder::new();
            pb.move_to(end.x, end.y);
            pb.line_to(left.x, left.y);
            pb.line_to(notch.x, notch.y);
            pb.line_to(right.x, right.y);
            pb.close();
            if let Some(path) = pb.finish() {
                let paint = paint_of(color, BlendMode::SourceOver);
                pixmap.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
            }
        }
    }
}

fn rounded_rect_path(r: Rect, radius: f32) -> Option<tiny_skia::Path> {
    if r.w <= 0.5 || r.h <= 0.5 {
        return None;
    }
    let rad = radius.clamp(0.0, (r.w * 0.5).min(r.h * 0.5));
    let (x0, y0, x1, y1) = (r.x, r.y, r.x + r.w, r.y + r.h);
    let mut pb = PathBuilder::new();
    if rad <= 0.5 {
        pb.move_to(x0, y0);
        pb.line_to(x1, y0);
        pb.line_to(x1, y1);
        pb.line_to(x0, y1);
        pb.close();
    } else {
        let k = rad * 0.552_284_8;
        pb.move_to(x0 + rad, y0);
        pb.line_to(x1 - rad, y0);
        pb.cubic_to(x1 - rad + k, y0, x1, y0 + rad - k, x1, y0 + rad);
        pb.line_to(x1, y1 - rad);
        pb.cubic_to(x1, y1 - rad + k, x1 - rad + k, y1, x1 - rad, y1);
        pb.line_to(x0 + rad, y1);
        pb.cubic_to(x0 + rad - k, y1, x0, y1 - rad + k, x0, y1 - rad);
        pb.line_to(x0, y0 + rad);
        pb.cubic_to(x0, y0 + rad - k, x0 + rad - k, y0, x0 + rad, y0);
        pb.close();
    }
    pb.finish()
}

fn draw_filled_rect(pixmap: &mut Pixmap, r: Rect, color: Rgba, radius: f32) {
    if let Some(path) = rounded_rect_path(r, radius) {
        let paint = paint_of(color, BlendMode::SourceOver);
        pixmap.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
    }
}

fn draw_stroked_rect(pixmap: &mut Pixmap, r: Rect, color: Rgba, width: f32) {
    if let Some(path) = rounded_rect_path(r, 3.0) {
        let paint = paint_of(color, BlendMode::SourceOver);
        pixmap.stroke_path(&path, &paint, &stroke_of(width), Transform::identity(), None);
    }
}

fn ellipse_path(r: Rect) -> Option<tiny_skia::Path> {
    if r.w <= 0.5 || r.h <= 0.5 {
        return None;
    }
    let rx = r.w * 0.5;
    let ry = r.h * 0.5;
    let cx = r.x + rx;
    let cy = r.y + ry;
    let kx = rx * 0.552_284_8;
    let ky = ry * 0.552_284_8;
    let mut pb = PathBuilder::new();
    pb.move_to(cx, cy - ry);
    pb.cubic_to(cx + kx, cy - ry, cx + rx, cy - ky, cx + rx, cy);
    pb.cubic_to(cx + rx, cy + ky, cx + kx, cy + ry, cx, cy + ry);
    pb.cubic_to(cx - kx, cy + ry, cx - rx, cy + ky, cx - rx, cy);
    pb.cubic_to(cx - rx, cy - ky, cx - kx, cy - ry, cx, cy - ry);
    pb.close();
    pb.finish()
}

fn draw_ellipse(pixmap: &mut Pixmap, r: Rect, color: Rgba, width: f32, filled: bool) {
    if let Some(path) = ellipse_path(r) {
        let paint = paint_of(color, BlendMode::SourceOver);
        if filled {
            pixmap.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
        } else {
            pixmap.stroke_path(&path, &paint, &stroke_of(width), Transform::identity(), None);
        }
    }
}

fn draw_circle_fill(pixmap: &mut Pixmap, c: Point2, radius: f32, color: Rgba) {
    let r = Rect {
        x: c.x - radius,
        y: c.y - radius,
        w: radius * 2.0,
        h: radius * 2.0,
    };
    draw_ellipse(pixmap, r, color, 1.0, true);
}

fn draw_circle_outline(pixmap: &mut Pixmap, c: Point2, radius: f32, color: Rgba, width: f32) {
    let r = Rect {
        x: c.x - radius,
        y: c.y - radius,
        w: radius * 2.0,
        h: radius * 2.0,
    };
    draw_ellipse(pixmap, r, color, width, false);
}

// ---------------------------------------------------------------------------
// Step Badges & Crisp Vector-Block Glyphs
// ---------------------------------------------------------------------------

fn draw_step_badge(pixmap: &mut Pixmap, center: Point2, number: u32, look: StepLook) {
    let r = STEP_BASE_RADIUS;
    let text = number.to_string();
    let extra_w = if text.len() > 2 {
        8.0
    } else if text.len() > 1 {
        4.0
    } else {
        0.0
    };

    if look.shadow {
        let sh = Point2::new(center.x, center.y + 2.0);
        match look.shape {
            StepShape::Square | StepShape::Terminal => {
                draw_filled_rect(
                    pixmap,
                    Rect {
                        x: sh.x - r - extra_w * 0.5,
                        y: sh.y - r,
                        w: (r * 2.0) + extra_w,
                        h: r * 2.0,
                    },
                    Rgba::new(0, 0, 0, 88),
                    6.0,
                );
            }
            _ => draw_circle_fill(pixmap, sh, r + 1.5, Rgba::new(0, 0, 0, 88)),
        }
    }

    match look.shape {
        StepShape::Disc => {
            draw_circle_fill(pixmap, center, r, look.body);
        }
        StepShape::Ringed => {
            draw_circle_fill(pixmap, center, r, look.body);
            draw_circle_outline(pixmap, center, r, look.ring, 2.2);
        }
        StepShape::Outlined => {
            draw_circle_fill(pixmap, center, r, look.body);
            draw_circle_outline(pixmap, center, r, look.ring, 3.0);
        }
        StepShape::Halo => {
            draw_circle_fill(pixmap, center, r + 4.5, look.ring.with_alpha(72));
            draw_circle_fill(pixmap, center, r, look.body);
        }
        StepShape::Hollow => {
            draw_circle_fill(pixmap, center, r, look.body);
            draw_circle_outline(pixmap, center, r, look.ring, 2.5);
        }
        StepShape::Square => {
            let rect = Rect {
                x: center.x - r - extra_w * 0.5,
                y: center.y - r,
                w: (r * 2.0) + extra_w,
                h: r * 2.0,
            };
            draw_filled_rect(pixmap, rect, look.body, 6.0);
            draw_stroked_rect(pixmap, rect, look.ring, 2.0);
        }
        StepShape::Pill => {
            let rect = Rect {
                x: center.x - r - extra_w,
                y: center.y - r,
                w: (r + extra_w) * 2.0,
                h: r * 2.0,
            };
            draw_filled_rect(pixmap, rect, look.body, r);
            if let Some(p) = rounded_rect_path(rect, r) {
                let paint = paint_of(look.ring, BlendMode::SourceOver);
                pixmap.stroke_path(&p, &paint, &stroke_of(2.0), Transform::identity(), None);
            }
        }
        StepShape::Pin => {
            // Map pin pointing down to `center`.
            let head = Point2::new(center.x, center.y - r * 1.15);
            let mut pb = PathBuilder::new();
            pb.move_to(head.x - r * 0.65, head.y + r * 0.55);
            pb.line_to(center.x, center.y);
            pb.line_to(head.x + r * 0.65, head.y + r * 0.55);
            pb.close();
            if let Some(path) = pb.finish() {
                let paint = paint_of(look.body, BlendMode::SourceOver);
                pixmap.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
            }
            draw_circle_fill(pixmap, head, r, look.body);
            draw_circle_outline(pixmap, head, r, look.ring, 2.0);
            draw_bitmap_string_centered(pixmap, head, &text, look.number, 2.0);
            return;
        }
        StepShape::Terminal => {
            let rect = Rect {
                x: center.x - r - extra_w * 0.5,
                y: center.y - r,
                w: (r * 2.0) + extra_w,
                h: r * 2.0,
            };
            draw_filled_rect(pixmap, rect, look.body, 3.0);
            draw_stroked_rect(pixmap, rect, look.ring, 2.0);
        }
    }

    draw_bitmap_string_centered(pixmap, center, &text, look.number, 2.0);
}

fn draw_text_mark(
    pixmap: &mut Pixmap,
    position: Point2,
    text: &str,
    color: Rgba,
    font_size: f32,
    backdrop: bool,
) {
    if text.trim().is_empty() {
        return;
    }
    let scale = (font_size / 8.5).clamp(1.5, 6.0);
    let char_w = 6.0 * scale;
    let line_h = 9.0 * scale;
    let lines: Vec<&str> = text.split('\n').collect();
    let max_cols = lines.iter().map(|l| l.chars().count()).max().unwrap_or(1);
    let pad_x = 10.0;
    let pad_y = 7.0;
    let box_rect = Rect {
        x: position.x,
        y: position.y,
        w: (max_cols as f32) * char_w + pad_x * 2.0,
        h: (lines.len() as f32) * line_h + pad_y * 2.0 - scale * 1.5,
    };

    if backdrop {
        let lum = 0.2126 * f32::from(color.r)
            + 0.7152 * f32::from(color.g)
            + 0.0722 * f32::from(color.b);
        let bg = if lum > 150.0 {
            Rgba::new(14, 15, 20, 224)
        } else {
            Rgba::new(250, 250, 252, 232)
        };
        draw_filled_rect(pixmap, box_rect, bg, 6.0);
        draw_stroked_rect(pixmap, box_rect, color.with_alpha(170), 1.5);
    }

    for (li, line) in lines.iter().enumerate() {
        let y = position.y + pad_y + (li as f32) * line_h;
        for (ci, ch) in line.chars().enumerate() {
            let x = position.x + pad_x + (ci as f32) * char_w;
            draw_glyph_5x7(pixmap, x, y, ch, color, scale);
        }
    }
}

fn draw_bitmap_string_centered(
    pixmap: &mut Pixmap,
    center: Point2,
    text: &str,
    color: Rgba,
    scale: f32,
) {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return;
    }
    let char_w = 6.0 * scale;
    let total_w = (chars.len() as f32) * char_w - scale;
    let total_h = 7.0 * scale;
    let start_x = center.x - total_w * 0.5;
    let start_y = center.y - total_h * 0.5;
    for (i, ch) in chars.into_iter().enumerate() {
        draw_glyph_5x7(pixmap, start_x + (i as f32) * char_w, start_y, ch, color, scale);
    }
}

/// Crisp 5x7 pixel font covering full printable ASCII (mixed case + all punctuation).
fn glyph_bits(ch: char) -> [u8; 7] {
    match ch {
        '0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111],
        '3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        '6' => [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
        '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
        'A' => [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'B' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110],
        'C' => [0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110],
        'D' => [0b11100, 0b10010, 0b10001, 0b10001, 0b10001, 0b10010, 0b11100],
        'E' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111],
        'F' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000],
        'G' => [0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01110],
        'H' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'I' => [0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        'J' => [0b00111, 0b00010, 0b00010, 0b00010, 0b10010, 0b10010, 0b01100],
        'K' => [0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001],
        'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
        'M' => [0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001],
        'N' => [0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001],
        'O' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'P' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
        'Q' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101],
        'R' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001],
        'S' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
        'T' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        'U' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'V' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
        'W' => [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001],
        'X' => [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001],
        'Y' => [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100],
        'Z' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111],
        'a' => [0b00000, 0b00000, 0b01110, 0b00001, 0b01111, 0b10001, 0b01111],
        'b' => [0b10000, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b11110],
        'c' => [0b00000, 0b00000, 0b01110, 0b10000, 0b10000, 0b10001, 0b01110],
        'd' => [0b00001, 0b00001, 0b01111, 0b10001, 0b10001, 0b10001, 0b01111],
        'e' => [0b00000, 0b00000, 0b01110, 0b10001, 0b11111, 0b10000, 0b01110],
        'f' => [0b00110, 0b01001, 0b01000, 0b11100, 0b01000, 0b01000, 0b01000],
        'g' => [0b00000, 0b01111, 0b10001, 0b01111, 0b00001, 0b10001, 0b01110],
        'h' => [0b10000, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b10001],
        'i' => [0b00100, 0b00000, 0b01100, 0b00100, 0b00100, 0b00100, 0b01110],
        'j' => [0b00010, 0b00000, 0b00110, 0b00010, 0b00010, 0b10010, 0b01100],
        'k' => [0b10000, 0b10000, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010],
        'l' => [0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        'm' => [0b00000, 0b00000, 0b11010, 0b10101, 0b10101, 0b10001, 0b10001],
        'n' => [0b00000, 0b00000, 0b11110, 0b10001, 0b10001, 0b10001, 0b10001],
        'o' => [0b00000, 0b00000, 0b01110, 0b10001, 0b10001, 0b10001, 0b01110],
        'p' => [0b00000, 0b11110, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
        'q' => [0b00000, 0b01111, 0b10001, 0b01111, 0b00001, 0b00001, 0b00001],
        'r' => [0b00000, 0b00000, 0b10110, 0b11001, 0b10000, 0b10000, 0b10000],
        's' => [0b00000, 0b00000, 0b01111, 0b10000, 0b01110, 0b00001, 0b11110],
        't' => [0b01000, 0b01000, 0b11100, 0b01000, 0b01000, 0b01001, 0b00110],
        'u' => [0b00000, 0b00000, 0b10001, 0b10001, 0b10001, 0b10011, 0b01101],
        'v' => [0b00000, 0b00000, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
        'w' => [0b00000, 0b00000, 0b10001, 0b10001, 0b10101, 0b10101, 0b01010],
        'x' => [0b00000, 0b00000, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001],
        'y' => [0b00000, 0b10001, 0b10001, 0b01111, 0b00001, 0b10001, 0b01110],
        'z' => [0b00000, 0b00000, 0b11111, 0b00010, 0b00100, 0b01000, 0b11111],
        ':' => [0b00000, 0b00100, 0b00100, 0b00000, 0b00100, 0b00100, 0b00000],
        ';' => [0b00000, 0b00100, 0b00100, 0b00000, 0b00100, 0b00100, 0b01000],
        '-' => [0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000],
        '_' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b11111],
        '!' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00000, 0b00100],
        '?' => [0b01110, 0b10001, 0b00001, 0b00110, 0b00100, 0b00000, 0b00100],
        '.' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00100],
        ',' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00100, 0b01000],
        '/' => [0b00001, 0b00010, 0b00010, 0b00100, 0b01000, 0b01000, 0b10000],
        '\\' => [0b10000, 0b01000, 0b01000, 0b00100, 0b00010, 0b00010, 0b00001],
        '|' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        '+' => [0b00000, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0b00000],
        '=' => [0b00000, 0b00000, 0b11111, 0b00000, 0b11111, 0b00000, 0b00000],
        '#' => [0b01010, 0b01010, 0b11111, 0b01010, 0b11111, 0b01010, 0b01010],
        '@' => [0b01110, 0b10001, 0b10111, 0b10101, 0b10110, 0b10000, 0b01110],
        '$' => [0b00100, 0b01111, 0b10100, 0b01110, 0b00101, 0b11110, 0b00100],
        '%' => [0b11001, 0b11010, 0b00010, 0b00100, 0b01000, 0b01011, 0b10011],
        '&' => [0b01100, 0b10010, 0b10100, 0b01000, 0b10101, 0b10010, 0b01101],
        '*' => [0b00000, 0b10101, 0b01110, 0b11111, 0b01110, 0b10101, 0b00000],
        '^' => [0b00100, 0b01010, 0b10001, 0b00000, 0b00000, 0b00000, 0b00000],
        '~' => [0b00000, 0b00000, 0b01001, 0b10110, 0b00000, 0b00000, 0b00000],
        '\'' => [0b00100, 0b00100, 0b01000, 0b00000, 0b00000, 0b00000, 0b00000],
        '"' => [0b01010, 0b01010, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000],
        '(' => [0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010],
        ')' => [0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000],
        '[' => [0b01110, 0b01000, 0b01000, 0b01000, 0b01000, 0b01000, 0b01110],
        ']' => [0b01110, 0b00010, 0b00010, 0b00010, 0b00010, 0b00010, 0b01110],
        '{' => [0b00110, 0b01000, 0b01000, 0b10000, 0b01000, 0b01000, 0b00110],
        '}' => [0b01100, 0b00010, 0b00010, 0b00001, 0b00010, 0b00010, 0b01100],
        '<' => [0b00010, 0b00100, 0b01000, 0b10000, 0b01000, 0b00100, 0b00010],
        '>' => [0b01000, 0b00100, 0b00010, 0b00001, 0b00010, 0b00100, 0b01000],
        ' ' => [0; 7],
        _ => [0b01110, 0b10001, 0b00001, 0b00110, 0b00100, 0b00000, 0b00100],
    }
}

fn draw_glyph_5x7(pixmap: &mut Pixmap, x: f32, y: f32, ch: char, color: Rgba, scale: f32) {
    let rows = glyph_bits(ch);
    // Align bitmap glyph blocks to integer pixels with anti_alias = false:
    // sharper glyphs AND avoids tiny-skia 0.11.4's sub-pixel fill_rect debug_assert
    // in scan/hairline_aa.rs when 1.0 < width < 2.0 across a pixel boundary.
    let mut paint = paint_of(color, BlendMode::SourceOver);
    paint.anti_alias = false;
    let step = scale.round().max(1.0);
    let ox = x.round();
    let oy = y.round();
    for (ry, bits) in rows.iter().enumerate() {
        for rx in 0..5 {
            if (bits >> (4 - rx)) & 1 == 1 {
                if let Some(rect) = tiny_skia::Rect::from_xywh(
                    ox + (rx as f32) * step,
                    oy + (ry as f32) * step,
                    step,
                    step,
                ) {
                    pixmap.fill_rect(rect, &paint, Transform::identity(), None);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Crop & Output Frame
// ---------------------------------------------------------------------------

fn crop_pixmap(src: &Pixmap, cx: i32, cy: i32, cw: i32, ch: i32) -> Result<Pixmap, String> {
    let sw = src.width() as i32;
    let sh = src.height() as i32;
    let x0 = cx.clamp(0, sw - 1) as u32;
    let y0 = cy.clamp(0, sh - 1) as u32;
    let w = cw.clamp(1, sw - x0 as i32) as u32;
    let h = ch.clamp(1, sh - y0 as i32) as u32;
    let mut out = Pixmap::new(w, h).ok_or_else(|| "could not allocate crop canvas".to_string())?;
    let sdata = src.data();
    let ddata = out.data_mut();
    for y in 0..h {
        let from = (((y0 + y) * src.width() + x0) * 4) as usize;
        let to = (y * w * 4) as usize;
        ddata[to..to + (w * 4) as usize].copy_from_slice(&sdata[from..from + (w * 4) as usize]);
    }
    Ok(out)
}

fn apply_output_frame(src: &Pixmap, frame: OutputFrame) -> Result<Pixmap, String> {
    match frame {
        OutputFrame::None => Ok(src.clone()),
        OutputFrame::Border => {
            let b = OutputFrame::BORDER_PX;
            let (nw, nh) = frame.framed_size(src.width(), src.height());
            let mut out = Pixmap::new(nw, nh)
                .ok_or_else(|| "could not allocate bordered canvas".to_string())?;
            out.fill(Color::from_rgba8(32, 34, 42, 255));
            out.draw_pixmap(
                b as i32,
                b as i32,
                src.as_ref(),
                &PixmapPaint::default(),
                Transform::identity(),
                None,
            );
            draw_stroked_rect(
                &mut out,
                Rect {
                    x: 1.0,
                    y: 1.0,
                    w: (nw - 2) as f32,
                    h: (nh - 2) as f32,
                },
                Rgba::new(255, 255, 255, 64),
                1.0,
            );
            Ok(out)
        }
        OutputFrame::Shadow => {
            let m = OutputFrame::SHADOW_MARGIN_PX;
            let (nw, nh) = frame.framed_size(src.width(), src.height());
            let mut out = Pixmap::new(nw, nh)
                .ok_or_else(|| "could not allocate shadow canvas".to_string())?;
            // Soft layered drop shadow behind the image on a transparent margin.
            for step in (1..=8).rev() {
                let spread = (step as f32) * 2.2;
                let alpha = (28u8).saturating_sub((step as u8) * 3);
                draw_filled_rect(
                    &mut out,
                    Rect {
                        x: (m as f32) - spread * 0.5,
                        y: (m as f32) + 4.0 - spread * 0.25,
                        w: (src.width() as f32) + spread,
                        h: (src.height() as f32) + spread,
                    },
                    Rgba::new(0, 0, 0, alpha),
                    10.0 + spread * 0.4,
                );
            }
            out.draw_pixmap(
                m as i32,
                m as i32,
                src.as_ref(),
                &PixmapPaint::default(),
                Transform::identity(),
                None,
            );
            draw_stroked_rect(
                &mut out,
                Rect {
                    x: m as f32,
                    y: m as f32,
                    w: src.width() as f32,
                    h: src.height() as f32,
                },
                Rgba::new(255, 255, 255, 48),
                1.0,
            );
            Ok(out)
        }
    }
}

/// Generates a crisp synthetic desktop/dashboard scene (RGBA8) for `--wave3-shot`
/// and headless view tests so real screenshots showcase realistic UI behind annotations.
pub fn synthetic_desktop_scene(width: u32, height: u32, light: bool) -> RgbaBuffer {
    let mut pixmap = Pixmap::new(width, height).expect("valid dimensions");
    let bg = if light {
        Color::from_rgba8(236, 240, 246, 255)
    } else {
        Color::from_rgba8(18, 20, 26, 255)
    };
    pixmap.fill(bg);

    // Subtle app window card in center-left.
    let card = Rect {
        x: (width as f32) * 0.08,
        y: (height as f32) * 0.10,
        w: (width as f32) * 0.58,
        h: (height as f32) * 0.74,
    };
    let card_bg = if light {
        Rgba::opaque(252, 253, 255)
    } else {
        Rgba::opaque(26, 29, 38)
    };
    let card_border = if light {
        Rgba::opaque(205, 212, 224)
    } else {
        Rgba::opaque(52, 56, 70)
    };
    draw_filled_rect(&mut pixmap, card, card_bg, 12.0);
    draw_stroked_rect(&mut pixmap, card, card_border, 1.5);

    // Titlebar bar & traffic/status pills.
    draw_filled_rect(
        &mut pixmap,
        Rect {
            x: card.x + 16.0,
            y: card.y + 16.0,
            w: 140.0,
            h: 14.0,
        },
        if light {
            Rgba::opaque(34, 42, 58)
        } else {
            Rgba::opaque(216, 222, 234)
        },
        4.0,
    );
    // Code / metric bars inside the mock window.
    let bar_colors = [
        Rgba::from_rgb_hex(0x0A84FF),
        Rgba::from_rgb_hex(0x34C759),
        Rgba::from_rgb_hex(0xFF9F0A),
        Rgba::from_rgb_hex(0xBF5AF2),
        Rgba::from_rgb_hex(0xFF453A),
    ];
    for i in 0..8 {
        let y = card.y + 58.0 + (i as f32) * 34.0;
        if y + 20.0 > card.y + card.h - 24.0 {
            break;
        }
        let col = bar_colors[i % bar_colors.len()];
        draw_filled_rect(
            &mut pixmap,
            Rect {
                x: card.x + 20.0,
                y,
                w: 72.0 + ((i * 29) % 110) as f32,
                h: 14.0,
            },
            col.with_alpha(if light { 210 } else { 190 }),
            4.0,
        );
        draw_filled_rect(
            &mut pixmap,
            Rect {
                x: card.x + 210.0,
                y,
                w: 120.0 + ((i * 43) % 140) as f32,
                h: 14.0,
            },
            if light {
                Rgba::opaque(222, 227, 236)
            } else {
                Rgba::opaque(44, 48, 62)
            },
            4.0,
        );
    }

    // Secondary inspector card on the right.
    let side = Rect {
        x: (width as f32) * 0.70,
        y: (height as f32) * 0.16,
        w: (width as f32) * 0.24,
        h: (height as f32) * 0.62,
    };
    draw_filled_rect(&mut pixmap, side, card_bg, 12.0);
    draw_stroked_rect(&mut pixmap, side, card_border, 1.5);
    for j in 0..4 {
        let y = side.y + 24.0 + (j as f32) * 58.0;
        if y + 40.0 > side.y + side.h - 14.0 {
            break;
        }
        draw_filled_rect(
            &mut pixmap,
            Rect {
                x: side.x + 14.0,
                y,
                w: side.w - 28.0,
                h: 42.0,
            },
            if light {
                Rgba::opaque(238, 242, 248)
            } else {
                Rgba::opaque(34, 38, 50)
            },
            8.0,
        );
    }

    RgbaBuffer {
        width,
        height,
        rgba: pixmap.data().to_vec(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flashrail_core::markup::{Stroke, Tool};

    #[test]
    fn renders_all_annotation_kinds_and_output_frames_cleanly() {
        let base = synthetic_desktop_scene(320, 200, false);
        let mut arrow = Annotation::arrow(Stroke::default(), Point2::new(20.0, 20.0), ArrowHead::Barbed);
        arrow.extend(Point2::new(140.0, 90.0));
        let mut rect = Annotation::rectangle(Stroke::default(), Point2::new(150.0, 20.0), false);
        rect.extend(Point2::new(260.0, 80.0));
        let mut pix = Annotation::pixelate(Point2::new(30.0, 120.0), 8);
        pix.extend(Point2::new(100.0, 170.0));
        let mut blur = Annotation::blur(Point2::new(110.0, 120.0), 4);
        blur.extend(Point2::new(180.0, 170.0));
        let mut spot = Annotation::spotlight(Point2::new(140.0, 15.0));
        spot.extend(Point2::new(280.0, 110.0));
        let mut mag = Annotation::magnify(Stroke::default(), Point2::new(220.0, 145.0), 2);
        mag.extend(Point2::new(255.0, 145.0));
        let step = Annotation::step(
            Point2::new(60.0, 60.0),
            1,
            StepLook::recipe(StepShape::Ringed, Rgba::BLUE),
        );
        let text = Annotation::text(Rgba::WHITE, Point2::new(160.0, 95.0), "CHECK THIS", 16.0);

        let marks = vec![arrow, rect, pix, blur, spot, mag, step, text];
        let png = render_scene_png(&base, &marks, None, OutputFrame::Shadow).expect("renders");
        assert!(png.starts_with(&[137, 80, 78, 71]), "valid PNG signature");

        let decoded = decode_png_rgba(&png).expect("decodes back");
        assert_eq!(
            (decoded.width, decoded.height),
            OutputFrame::Shadow.framed_size(320, 200)
        );
        let _ = Tool::ALL;
    }
}
