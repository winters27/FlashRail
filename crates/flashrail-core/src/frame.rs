//! Framing screenshots for save or clipboard output: a thin border or a soft
//! drop shadow on a transparent margin (laid over white for clipboard and opaque
//! formats).

pub use crate::preferences::OutputFrame;

/// Width of the border, in pixels.
pub const BORDER: u32 = 2;
/// Transparent margin around a shadowed picture.
pub const MARGIN: u32 = 24;
/// Border color: mid grey readable on both light and dark screenshots.
pub const BORDER_RGB: [u8; 3] = [0x80, 0x80, 0x80];
const DROP: i32 = 6;
const BLUR: i32 = 4;
const SHADOW_ALPHA: f32 = 0.45;

/// Self-contained RGBA8 pixel buffer shared across `frame`, `save`, `copy`, and `cursor`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl RgbaImage {
    /// Allocates an RGBA8 image filled with `pixel`.
    pub fn from_pixel(width: u32, height: u32, pixel: [u8; 4]) -> Self {
        let count = (width as usize).saturating_mul(height as usize);
        let mut rgba = Vec::with_capacity(count.saturating_mul(4));
        for _ in 0..count {
            rgba.extend_from_slice(&pixel);
        }
        Self {
            width,
            height,
            rgba,
        }
    }

    /// Constructs from raw RGBA8 bytes, validating exact byte length (`w * h * 4`).
    pub fn from_raw(width: u32, height: u32, rgba: Vec<u8>) -> Result<Self, String> {
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or_else(|| "image dimensions overflow".to_string())?;
        if rgba.len() != expected {
            return Err(format!(
                "expected {expected} RGBA bytes for {width}x{height}, got {}",
                rgba.len()
            ));
        }
        Ok(Self {
            width,
            height,
            rgba,
        })
    }

    /// Converts an opaque screen [`crate::capture::Shot`] (BGRA8) into RGBA8 with alpha 255.
    pub fn from_shot(shot: &crate::capture::Shot) -> Self {
        let w = shot.width.max(0) as u32;
        let h = shot.height.max(0) as u32;
        let mut rgba = shot.pixels.clone();
        for px in rgba.chunks_exact_mut(4) {
            px.swap(0, 2);
            px[3] = 255;
        }
        Self {
            width: w,
            height: h,
            rgba,
        }
    }

    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn get_pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        [
            self.rgba[idx],
            self.rgba[idx + 1],
            self.rgba[idx + 2],
            self.rgba[idx + 3],
        ]
    }

    pub fn put_pixel(&mut self, x: u32, y: u32, px: [u8; 4]) {
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        self.rgba[idx..idx + 4].copy_from_slice(&px);
    }

    pub fn pixels(&self) -> impl Iterator<Item = [u8; 4]> + '_ {
        self.rgba.chunks_exact(4).map(|c| [c[0], c[1], c[2], c[3]])
    }
}

/// Dimensions of a `dims` screenshot once framed in `style` for the clipboard.
pub fn clipboard_size(dims: (u32, u32), style: OutputFrame) -> (u32, u32) {
    let grow = match style {
        OutputFrame::None => 0,
        OutputFrame::Border => 2 * BORDER,
        OutputFrame::Shadow => 2 * MARGIN,
    };
    (dims.0 + grow, dims.1 + grow)
}

/// Returns `img` framed according to `style`.
pub fn apply(img: &RgbaImage, style: OutputFrame) -> RgbaImage {
    match style {
        OutputFrame::None => img.clone(),
        OutputFrame::Border => border(img),
        OutputFrame::Shadow => shadow(img),
    }
}

/// Frames `img` for clipboard placement, laying transparent shadow margins onto white.
pub fn for_clipboard(img: &RgbaImage, style: OutputFrame) -> RgbaImage {
    let framed = apply(img, style);
    if style == OutputFrame::Shadow {
        on_white(&framed)
    } else {
        framed
    }
}

fn replace_at(dst: &mut RgbaImage, src: &RgbaImage, ox: u32, oy: u32) {
    let src_stride = (src.width as usize) * 4;
    for y in 0..src.height {
        let src_start = (y as usize) * src_stride;
        let dst_start = (((oy + y) as usize) * (dst.width as usize) + (ox as usize)) * 4;
        dst.rgba[dst_start..dst_start + src_stride]
            .copy_from_slice(&src.rgba[src_start..src_start + src_stride]);
    }
}

fn overlay_at(dst: &mut RgbaImage, src: &RgbaImage, ox: u32, oy: u32) {
    for y in 0..src.height {
        for x in 0..src.width {
            let fg = src.get_pixel(x, y);
            let a = fg[3] as u32;
            if a == 255 {
                dst.put_pixel(ox + x, oy + y, fg);
            } else if a > 0 {
                let bg = dst.get_pixel(ox + x, oy + y);
                let out_a = a + ((bg[3] as u32) * (255 - a) + 127) / 255;
                if out_a == 0 {
                    dst.put_pixel(ox + x, oy + y, [0, 0, 0, 0]);
                } else {
                    let blend = |f: u8, b: u8| -> u8 {
                        let num = (f as u32) * a * 255 + (b as u32) * (bg[3] as u32) * (255 - a);
                        ((num / 255 + out_a / 2) / out_a).min(255) as u8
                    };
                    dst.put_pixel(
                        ox + x,
                        oy + y,
                        [
                            blend(fg[0], bg[0]),
                            blend(fg[1], bg[1]),
                            blend(fg[2], bg[2]),
                            out_a.min(255) as u8,
                        ],
                    );
                }
            }
        }
    }
}

fn border(img: &RgbaImage) -> RgbaImage {
    let (w, h) = (img.width + 2 * BORDER, img.height + 2 * BORDER);
    let [r, g, b] = BORDER_RGB;
    let mut out = RgbaImage::from_pixel(w, h, [r, g, b, 255]);
    replace_at(&mut out, img, BORDER, BORDER);
    out
}

fn shadow(img: &RgbaImage) -> RgbaImage {
    let (iw, ih) = (img.width as i32, img.height as i32);
    let m = MARGIN as i32;
    let (w, h) = (iw + 2 * m, ih + 2 * m);
    let mut mask = vec![0f32; (w * h) as usize];
    for y in (m + DROP).max(0)..(m + DROP + ih).min(h) {
        let row = (y * w) as usize;
        for x in m..m + iw {
            mask[row + x as usize] = 1.0;
        }
    }
    for _ in 0..3 {
        blur_rows(&mut mask, w, h, BLUR);
        blur_cols(&mut mask, w, h, BLUR);
    }
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for a in mask {
        let alpha = (a * SHADOW_ALPHA * 255.0).round().clamp(0.0, 255.0) as u8;
        rgba.extend_from_slice(&[0, 0, 0, alpha]);
    }
    let mut out = RgbaImage {
        width: w as u32,
        height: h as u32,
        rgba,
    };
    overlay_at(&mut out, img, MARGIN, MARGIN);
    out
}

fn blur_rows(v: &mut [f32], w: i32, h: i32, r: i32) {
    let mut line = vec![0f32; w as usize];
    let n = (2 * r + 1) as f32;
    for y in 0..h {
        let row = (y * w) as usize;
        line.copy_from_slice(&v[row..row + w as usize]);
        let at = |x: i32| {
            if x < 0 || x >= w {
                0.0
            } else {
                line[x as usize]
            }
        };
        let mut sum: f32 = (-r..=r).map(at).sum();
        for x in 0..w {
            v[row + x as usize] = sum / n;
            sum += at(x + r + 1) - at(x - r);
        }
    }
}

fn blur_cols(v: &mut [f32], w: i32, h: i32, r: i32) {
    let mut col = vec![0f32; h as usize];
    let n = (2 * r + 1) as f32;
    for x in 0..w {
        for y in 0..h {
            col[y as usize] = v[(y * w + x) as usize];
        }
        let at = |y: i32| {
            if y < 0 || y >= h {
                0.0
            } else {
                col[y as usize]
            }
        };
        let mut sum: f32 = (-r..=r).map(at).sum();
        for y in 0..h {
            v[(y * w + x) as usize] = sum / n;
            sum += at(y + r + 1) - at(y - r);
        }
    }
}

/// Composites `img` over solid white, producing alpha 255 everywhere.
pub fn on_white(img: &RgbaImage) -> RgbaImage {
    let mut rgba = Vec::with_capacity(img.rgba.len());
    for px in img.rgba.chunks_exact(4) {
        let a = px[3] as u32;
        let mix = |c: u8| ((c as u32 * a + 255 * (255 - a) + 127) / 255) as u8;
        rgba.extend_from_slice(&[mix(px[0]), mix(px[1]), mix(px[2]), 255]);
    }
    RgbaImage {
        width: img.width,
        height: img.height,
        rgba,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pic() -> RgbaImage {
        RgbaImage::from_pixel(40, 30, [200, 30, 30, 255])
    }

    #[test]
    fn a_frame_grows_the_picture_on_every_side() {
        for (style, want) in [
            (OutputFrame::None, (40, 30)),
            (OutputFrame::Border, (44, 34)),
            (OutputFrame::Shadow, (88, 78)),
        ] {
            assert_eq!(clipboard_size((40, 30), style), want, "{style:?}");
        }
    }

    #[test]
    fn none_leaves_the_picture_alone() {
        assert_eq!(apply(&pic(), OutputFrame::None), pic());
    }

    #[test]
    fn the_clipboard_size_is_known_before_the_copy() {
        for (style, want) in [
            (OutputFrame::None, (40, 30)),
            (OutputFrame::Border, (44, 34)),
            (OutputFrame::Shadow, (88, 78)),
        ] {
            assert_eq!(clipboard_size((40, 30), style), want, "{style:?}");
            assert_eq!(for_clipboard(&pic(), style).dimensions(), want, "{style:?}");
        }
    }

    #[test]
    fn a_border_adds_two_grey_pixels_all_round() {
        let b = apply(&pic(), OutputFrame::Border);
        assert_eq!(b.dimensions(), (44, 34));
        assert_eq!(b.get_pixel(0, 0), [0x80, 0x80, 0x80, 255]);
        assert_eq!(b.get_pixel(1, 17), [0x80, 0x80, 0x80, 255]);
        assert_eq!(
            b.get_pixel(2, 2),
            [200, 30, 30, 255],
            "the picture starts inside the border"
        );
    }

    #[test]
    fn a_shadow_adds_a_transparent_margin_darker_below() {
        let s = apply(&pic(), OutputFrame::Shadow);
        assert_eq!(s.dimensions(), (40 + 2 * MARGIN, 30 + 2 * MARGIN));
        assert_eq!(s.get_pixel(0, 0)[3], 0, "the corner is clear");
        assert_eq!(
            s.get_pixel(MARGIN + 5, MARGIN + 5),
            [200, 30, 30, 255],
            "the picture is untouched"
        );
        let below = s.get_pixel(MARGIN + 20, MARGIN + 30 + 3)[3];
        let above = s.get_pixel(MARGIN + 20, MARGIN - 3)[3];
        assert!(
            below > above && below > 40,
            "the shadow falls below: {below} vs {above}"
        );
    }

    #[test]
    fn the_clipboard_and_jpeg_get_the_shadow_on_white() {
        let c = for_clipboard(&pic(), OutputFrame::Shadow);
        assert_eq!(
            c.get_pixel(0, 0),
            [255, 255, 255, 255],
            "white, not black, where the margin was clear"
        );
        assert!(c.pixels().all(|p| p[3] == 255));
        assert_eq!(
            for_clipboard(&pic(), OutputFrame::Border),
            apply(&pic(), OutputFrame::Border)
        );
    }
}
