//! Pixel primitives for the editor's chrome, on a 0RGB `u32` framebuffer.
//!
//! Every shape is clipped to the buffer. Rectangles take their corners as
//! `x0, y0` (inclusive) to `x1, y1` (exclusive) unless a function says
//! otherwise; an outline whose rectangle runs off the buffer is drawn along
//! the buffer's edge instead, so a frame cut by the screen still reads as a
//! frame.

use flashrail_core::markup::Rgba as Color;

use crate::ui::capture::painter::U32Surface;

/// A mutable view of a framebuffer: its pixels, row length and row count.
/// In the editor window it carries the cut-out color, which chrome drawn
/// through [`PixelWriter`] never writes (it would punch a hole).
pub(crate) struct Canvas<'a> {
    // Private: every write goes through a method that keeps the cut-out
    // color off, except `base`, the one unguarded copy (the backdrop).
    px: &'a mut [u32],
    pub w: usize,
    pub h: usize,
    key: Option<u32>,
}

impl<'a> Canvas<'a> {
    pub fn new(px: &'a mut [u32], w: usize, h: usize) -> Self {
        Canvas {
            px,
            w,
            h,
            key: None,
        }
    }

    /// A frame whose pixels equal to `key` are cut away afterwards.
    pub fn keyed(px: &'a mut [u32], w: usize, h: usize, key: u32) -> Self {
        Canvas {
            px,
            w,
            h,
            key: Some(key & 0x00FF_FFFF),
        }
    }

    /// The frame's words, unguarded: only for laying the backdrop (the
    /// capture, dimmed, and the canvas around it, which is the cut-out color
    /// on purpose).
    pub fn base(&mut self) -> &mut [u32] {
        self.px
    }

    /// `c`, nudged off the cut-out color by one step of blue.
    #[inline]
    fn not_key(&self, c: u32) -> u32 {
        let c = c & 0x00FF_FFFF;
        if Some(c) == self.key {
            c ^ 1
        } else {
            c
        }
    }

    /// The painter's view of these pixels, for text, numbers and shapes.
    pub fn surface(&mut self) -> U32Surface<'_> {
        // Keyed like the canvas, so the painter's ink never lands on the
        // cut-out color either.
        match self.key {
            Some(k) => U32Surface::keyed(&mut *self.px, self.w as i32, self.h as i32, k),
            None => U32Surface::new(&mut *self.px, self.w as i32, self.h as i32),
        }
    }

    fn index(&self, x: i32, y: i32) -> Option<usize> {
        let inside = x >= 0 && y >= 0 && (x as usize) < self.w && (y as usize) < self.h;
        inside.then(|| y as usize * self.w + x as usize)
    }

    /// One pixel, ignored off the buffer.
    pub fn set(&mut self, x: i32, y: i32, rgb: u32) {
        let rgb = self.not_key(rgb);
        if let Some(i) = self.index(x, y) {
            self.px[i] = rgb;
        }
    }

    /// The part of a rectangle on the buffer, as corners, or `None` when no
    /// pixel of it is.
    fn visible(&self, x0: i32, y0: i32, x1: i32, y1: i32) -> Option<(usize, usize, usize, usize)> {
        let (w, h) = (self.w as i32, self.h as i32);
        let (xa, xb) = (x0.clamp(0, w), x1.clamp(0, w));
        let (ya, yb) = (y0.clamp(0, h), y1.clamp(0, h));
        (xb > xa && yb > ya).then_some((xa as usize, ya as usize, xb as usize, yb as usize))
    }

    #[cfg(test)]
    pub fn fill(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, rgb: u32) {
        let Some((xa, ya, xb, yb)) = self.visible(x0, y0, x1, y1) else {
            return;
        };
        let rgb = self.not_key(rgb);
        for row in self.px.chunks_exact_mut(self.w).take(yb).skip(ya) {
            row[xa..xb].fill(rgb);
        }
    }

    /// A 1 px frame just inside the visible part of the rectangle.
    pub fn outline(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, rgb: u32) {
        self.frame(x0, y0, x1, y1, rgb, |_| true);
    }

    /// `outline`, three pixels on and three off, counted along the buffer
    /// so neighbouring dashed frames line up.
    pub fn dashed(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, rgb: u32) {
        self.frame(x0, y0, x1, y1, rgb, |i| (i / 3) % 2 == 0);
    }

    fn frame(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, rgb: u32, on: impl Fn(usize) -> bool) {
        let Some((xa, ya, xb, yb)) = self.visible(x0, y0, x1, y1) else {
            return;
        };
        let (w, rgb) = (self.w, self.not_key(rgb));
        for x in (xa..xb).filter(|&x| on(x)) {
            self.px[ya * w + x] = rgb;
            self.px[(yb - 1) * w + x] = rgb;
        }
        for y in (ya..yb).filter(|&y| on(y)) {
            self.px[y * w + xa] = rgb;
            self.px[y * w + xb - 1] = rgb;
        }
    }

    /// Lay `rgb` at opacity `a` (0 to 255) over one pixel. (The chrome
    /// blends through `glass::blend_at`, on any frame.)
    #[cfg(test)]
    pub fn blend(&mut self, x: i32, y: i32, rgb: u32, a: u32) {
        let Some(i) = self.index(x, y) else { return };
        let under = self.px[i];
        let mix = |shift: u32| {
            let (top, bottom) = ((rgb >> shift) & 0xFF, (under >> shift) & 0xFF);
            ((top * a + bottom * (255 - a) + 127) / 255).min(255) << shift
        };
        self.px[i] = self.not_key(mix(16) | mix(8) | mix(0));
    }

    /// A 1 px ring laid over the picture at opacity `a`, corners included
    /// (`x1`, `y1` inclusive). The rows and the columns are blended in two
    /// passes, so each corner pixel takes the color twice.
    #[cfg(test)]
    pub fn blend_ring(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, rgb: u32, a: u32) {
        if a == 0 {
            return;
        }
        for x in x0..=x1 {
            self.blend(x, y0, rgb, a);
            self.blend(x, y1, rgb, a);
        }
        for y in y0..=y1 {
            self.blend(x0, y, rgb, a);
            self.blend(x1, y, rgb, a);
        }
    }

    /// A 1 px line from `a` to `b`, both ends included (Bresenham).
    pub fn line(&mut self, a: (i32, i32), b: (i32, i32), rgb: u32) {
        let (mut x, mut y) = a;
        let (run, rise) = ((b.0 - x).abs(), -(b.1 - y).abs());
        let (sx, sy) = (if b.0 > x { 1 } else { -1 }, if b.1 > y { 1 } else { -1 });
        let mut err = run + rise;
        loop {
            self.set(x, y, rgb);
            if (x, y) == b {
                break;
            }
            let twice = 2 * err;
            if twice >= rise {
                err += rise;
                x += sx;
            }
            if twice <= run {
                err += run;
                y += sy;
            }
        }
    }
}

/// The look's sprites and UI text draw on the editor through this, so the
/// cut-out color is guarded in one place.
impl crate::ui::capture::pixels::PixelWriter for Canvas<'_> {
    fn size(&self) -> (i32, i32) {
        (self.w as i32, self.h as i32)
    }
    fn cut_out(&self) -> Option<u32> {
        self.key
    }
    fn read(&self, x: i32, y: i32) -> u32 {
        self.px[y as usize * self.w + x as usize]
    }
    fn put(&mut self, x: i32, y: i32, color: u32) {
        let c = self.not_key(color);
        self.px[y as usize * self.w + x as usize] = c;
    }
    fn fill_run(&mut self, x0: i32, x1: i32, y: i32, color: u32) {
        if y < 0 || y >= self.h as i32 {
            return;
        }
        let (a, b) = (x0.max(0), x1.min(self.w as i32));
        if a >= b {
            return;
        }
        let c = self.not_key(color);
        let row = y as usize * self.w;
        self.px[row + a as usize..row + b as usize].fill(c);
    }
    fn scale(&self) -> f32 {
        1.0
    }
    fn device(&mut self) -> Option<&mut dyn crate::ui::capture::pixels::PixelWriter> {
        None
    }
    fn device_origin(&self) -> (i32, i32) {
        (0, 0)
    }
    fn device_clip(&self) -> (i32, i32, i32, i32) {
        (0, 0, self.w as i32, self.h as i32)
    }
    fn mismatch(&self) {}
}

/// `dst` moved toward `src` by `a` (0 to 1), channel by channel.
pub(super) fn mix_rgb(dst: u32, src: u32, a: f32) -> u32 {
    let a = a.clamp(0.0, 1.0);
    [16u32, 8, 0].into_iter().fold(0, |out, shift| {
        let (from, to) = (
            ((dst >> shift) & 0xFF) as f32,
            ((src >> shift) & 0xFF) as f32,
        );
        out | (((from + (to - from) * a).round() as u32) << shift)
    })
}

/// A color as the framebuffer's 0RGB word, alpha dropped.
pub(super) fn word(c: Color) -> u32 {
    (u32::from(c.r) << 16) | (u32::from(c.g) << 8) | u32::from(c.b)
}

/// A framebuffer word as an opaque color.
pub(super) fn color(rgb: u32) -> Color {
    Color::new_opaque((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blank(w: usize, h: usize) -> Vec<u32> {
        vec![0; w * h]
    }

    #[test]
    fn a_frame_cut_by_the_buffer_runs_along_its_edge() {
        let mut px = blank(10, 10);
        Canvas::new(&mut px, 10, 10).outline(-5, 2, 4, 6, 7);
        // The left side falls off the buffer, so column 0 carries it.
        assert_eq!(px[2 * 10], 7);
        assert_eq!(px[5 * 10 + 3], 7);
        assert_eq!(px[3 * 10 + 2], 0, "the inside stays clear");
        // Nothing at all for a rectangle entirely off the buffer.
        let mut px = blank(10, 10);
        Canvas::new(&mut px, 10, 10).outline(12, 0, 20, 5, 7);
        assert!(px.iter().all(|&p| p == 0));
    }

    #[test]
    fn fills_clip_and_inverted_rectangles_draw_nothing() {
        let mut px = blank(6, 4);
        let mut c = Canvas::new(&mut px, 6, 4);
        c.fill(4, 2, 99, 99, 1);
        c.fill(3, 3, 1, 1, 2);
        assert_eq!(px.iter().filter(|&&p| p == 1).count(), 4);
        assert!(!px.contains(&2));
    }

    #[test]
    fn dashes_go_three_on_three_off() {
        let mut px = blank(12, 3);
        Canvas::new(&mut px, 12, 3).dashed(0, 0, 12, 3, 9);
        let top: Vec<bool> = px[..12].iter().map(|&p| p == 9).collect();
        assert_eq!(&top[..6], &[true, true, true, false, false, false]);
    }

    #[test]
    fn a_ring_brightens_its_corners_twice() {
        let mut px = blank(5, 5);
        Canvas::new(&mut px, 5, 5).blend_ring(1, 1, 3, 3, 0x00_FF_FF_FF, 128);
        let (corner, side) = (px[5 + 1] & 0xFF, px[5 + 2] & 0xFF);
        assert_eq!(side, 128);
        assert!(corner > side, "corner {corner} side {side}");
    }

    #[test]
    fn lines_include_both_ends() {
        let mut px = blank(9, 9);
        Canvas::new(&mut px, 9, 9).line((1, 7), (7, 1), 5);
        assert_eq!(px[7 * 9 + 1], 5);
        assert_eq!(px[9 + 7], 5);
        assert_eq!(px.iter().filter(|&&p| p == 5).count(), 7);
    }

    #[test]
    fn the_editor_frame_never_writes_its_cut_out_color() {
        use crate::ui::capture::pixels::PixelWriter;
        let key = 0x00_0A_0B_0C;
        let mut px = blank(4, 2);
        let mut c = Canvas::keyed(&mut px, 4, 2, key);
        c.put(0, 0, key);
        c.fill_run(1, 4, 1, key);
        c.put(1, 0, 0x00_11_22_33);
        assert_eq!(px[0], key ^ 1);
        assert!(px[5..8].iter().all(|&p| p == key ^ 1));
        assert_eq!(px[1], 0x00_11_22_33);
        // A plain canvas writes what it is told.
        let mut px = blank(1, 1);
        Canvas::new(&mut px, 1, 1).put(0, 0, key);
        assert_eq!(px[0], key);
    }

    #[test]
    fn colors_round_trip_through_the_framebuffer_word() {
        let c = Color::new_opaque(0x12, 0x34, 0x56);
        assert_eq!(word(c), 0x00_12_34_56);
        assert_eq!(color(word(c)), c);
        assert_eq!(mix_rgb(0, 0x00_FF_FF_FF, 0.5), 0x00_80_80_80);
        assert_eq!(mix_rgb(0x00_10_20_30, 0, 2.0), 0);
    }
}
