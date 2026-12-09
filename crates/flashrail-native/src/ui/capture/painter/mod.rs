//! Software drawing for annotations (`Pen`, `Marker`, `Line`, `Arrow`,
//! `Rectangle`, `Ellipse`, `Text`, `TextMark`, `Step`, `Pixelate`, `Spotlight`,
//! `Magnify`) across both live preview `u32` surfaces and saved RGBA images.

use flashrail_core::markup::Rgba as CoreRgba;
use image::{ImageBuffer, Rgba};

mod effects;
mod glyphs;
mod marks;
mod render;
mod shapes;
mod steps;

pub use effects::*;
pub use glyphs::*;
pub use marks::*;
pub use render::*;
pub use shapes::*;
pub use steps::*;

/// A grid of pixels the drawing code can read and write.
pub trait Surface {
    fn width(&self) -> i32;
    fn height(&self) -> i32;
    /// Pixel at `(x, y)` as straight RGBA. Surfaces without alpha report `255`.
    fn read(&self, x: i32, y: i32) -> [u8; 4];
    /// Replaces pixel at `(x, y)`. Surfaces without alpha keep RGB only.
    fn write(&mut self, x: i32, y: i32, rgba: [u8; 4]);
}

/// Window/overlay frame buffer: `0x00RRGGBB` words, `stride` words per row.
pub struct U32Surface<'a> {
    buf: &'a mut [u32],
    stride: i32,
    height: i32,
    key: Option<u32>,
}

impl<'a> U32Surface<'a> {
    pub fn new(buf: &'a mut [u32], stride: i32, height: i32) -> Self {
        U32Surface {
            buf,
            stride,
            height,
            key: None,
        }
    }

    /// Frame whose pixels equal to `key` remain untouched as cut-out holes.
    pub fn keyed(buf: &'a mut [u32], stride: i32, height: i32, key: u32) -> Self {
        U32Surface {
            buf,
            stride,
            height,
            key: Some(key & 0x00FF_FFFF),
        }
    }

    fn index(&self, x: i32, y: i32) -> usize {
        (y * self.stride + x) as usize
    }

    #[inline]
    fn not_key(&self, c: u32) -> u32 {
        let c = c & 0x00FF_FFFF;
        if Some(c) == self.key {
            c ^ 1
        } else {
            c
        }
    }
}

impl Surface for U32Surface<'_> {
    fn width(&self) -> i32 {
        self.stride
    }

    fn height(&self) -> i32 {
        self.height
    }

    fn read(&self, x: i32, y: i32) -> [u8; 4] {
        let [_, r, g, b] = self.buf[self.index(x, y)].to_be_bytes();
        [r, g, b, 255]
    }

    fn write(&mut self, x: i32, y: i32, rgba: [u8; 4]) {
        let at = self.index(x, y);
        self.buf[at] = self.not_key(u32::from_be_bytes([0, rgba[0], rgba[1], rgba[2]]));
    }
}

/// Saved/exported RGBA8 image buffer.
pub struct ImageSurface<'a>(pub &'a mut ImageBuffer<Rgba<u8>, Vec<u8>>);

impl Surface for ImageSurface<'_> {
    fn width(&self) -> i32 {
        self.0.width() as i32
    }

    fn height(&self) -> i32 {
        self.0.height() as i32
    }

    fn read(&self, x: i32, y: i32) -> [u8; 4] {
        self.0[(x as u32, y as u32)].0
    }

    fn write(&mut self, x: i32, y: i32, rgba: [u8; 4]) {
        self.0[(x as u32, y as u32)] = Rgba(rgba);
    }
}

/// Clips writes outside `rect` (`(x0, y0, x1, y1)`, exclusive end).
pub struct Clipped<'a, S: Surface> {
    pub inner: &'a mut S,
    pub rect: (i32, i32, i32, i32),
}

impl<S: Surface> Surface for Clipped<'_, S> {
    fn width(&self) -> i32 {
        self.inner.width().min(self.rect.2).max(0)
    }

    fn height(&self) -> i32 {
        self.inner.height().min(self.rect.3).max(0)
    }

    fn read(&self, x: i32, y: i32) -> [u8; 4] {
        self.inner.read(x, y)
    }

    fn write(&mut self, x: i32, y: i32, rgba: [u8; 4]) {
        if x >= self.rect.0 && y >= self.rect.1 && x < self.rect.2 && y < self.rect.3 {
            self.inner.write(x, y, rgba);
        }
    }
}

fn in_bounds<S: Surface>(s: &S, x: i32, y: i32) -> bool {
    (0..s.width()).contains(&x) && (0..s.height()).contains(&y)
}

fn blend<S: Surface>(s: &mut S, x: i32, y: i32, src: [u8; 4]) {
    let alpha = src[3];
    if alpha == 0 || !in_bounds(s, x, y) {
        return;
    }
    if alpha == 255 {
        s.write(x, y, [src[0], src[1], src[2], 255]);
        return;
    }
    let under = s.read(x, y);
    let (a, rest) = (alpha as u32, 255 - alpha as u32);
    let channel = |i: usize| ((src[i] as u32 * a + under[i] as u32 * rest + 127) / 255) as u8;
    s.write(x, y, [channel(0), channel(1), channel(2), 255]);
}

fn rgba_arr(c: CoreRgba) -> [u8; 4] {
    [c.r, c.g, c.b, c.a]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_u32_frame_round_trips_its_color_channels_and_reads_opaque() {
        let mut words = vec![0u32; 6];
        let mut frame = U32Surface::new(&mut words, 3, 2);
        frame.write(2, 1, [0x12, 0x34, 0x56, 0x00]);
        assert_eq!(frame.read(2, 1), [0x12, 0x34, 0x56, 0xFF]);
        assert_eq!(words[5], 0x0012_3456, "row 1, column 2 of a 3 wide frame");
    }

    #[test]
    fn blending_rounds_to_nearest_and_skips_what_is_off_the_surface() {
        let mut words = vec![0u32; 4];
        let mut frame = U32Surface::new(&mut words, 2, 2);
        blend(&mut frame, 0, 0, [255, 255, 255, 128]);
        assert_eq!(frame.read(0, 0), [128, 128, 128, 255]);
        blend(&mut frame, 1, 0, [9, 8, 7, 255]);
        blend(&mut frame, 1, 0, [200, 200, 200, 0]);
        assert_eq!(frame.read(1, 0), [9, 8, 7, 255]);
        for (x, y) in [(-1, 0), (2, 0), (0, -1), (0, 2)] {
            blend(&mut frame, x, y, [255, 0, 0, 255]);
        }
        assert_eq!(&words[2..], &[0, 0]);
    }
}
