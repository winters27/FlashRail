//! Capturing the OS mouse pointer image (opaque, translucent, and XOR-inverting
//! I-beam pixels) and compositing it onto a captured RGBA bitmap.

use crate::display_map::DisplayMap;
use crate::frame::RgbaImage;
use crate::privacy::Allowed;

/// Composites the live OS cursor into `bitmap` using `map` to locate it.
/// Returns the bounding rectangle touched in bitmap pixels, or `None` if hidden
/// or off-bitmap.
#[cfg(windows)]
pub fn draw_into(
    _allowed: &Allowed,
    bitmap: &mut RgbaImage,
    map: &DisplayMap,
) -> Option<(u32, u32, u32, u32)> {
    let cursor = imp::read()?;
    let (bx, by) = map.logical_to_physical((cursor.pos.0 as f32, cursor.pos.1 as f32));
    let at = (
        bx.round() as i32 - cursor.hotspot.0,
        by.round() as i32 - cursor.hotspot.1,
    );
    composite(
        bitmap,
        at,
        cursor.sprite.w,
        cursor.sprite.h,
        &cursor.sprite.rgba,
    );
    on_bitmap(at, (cursor.sprite.w, cursor.sprite.h), bitmap.dimensions())
}

#[cfg(not(windows))]
pub fn draw_into(
    _allowed: &Allowed,
    _bitmap: &mut RgbaImage,
    _map: &DisplayMap,
) -> Option<(u32, u32, u32, u32)> {
    None
}

/// Computes the clipped rectangle touched on `bitmap` when placing a sprite of `size` at `at`.
pub fn on_bitmap(
    at: (i32, i32),
    size: (usize, usize),
    bitmap: (u32, u32),
) -> Option<(u32, u32, u32, u32)> {
    let span = |at: i32, len: usize, whole: u32| {
        let (a, b) = (at.max(0), (at + len as i32).min(whole as i32));
        (a < b).then(|| (a as u32, (b - a) as u32))
    };
    let ((x, w), (y, h)) = (span(at.0, size.0, bitmap.0)?, span(at.1, size.1, bitmap.1)?);
    Some((x, y, w, h))
}

/// Blends straight-alpha RGBA `sprite_rgba` of dimensions `(sprite_w, sprite_h)` onto `dst` at `at`.
pub fn composite(
    dst: &mut RgbaImage,
    at: (i32, i32),
    sprite_w: usize,
    sprite_h: usize,
    sprite_rgba: &[u8],
) {
    let (dw, dh) = (dst.width as i32, dst.height as i32);
    for sy in 0..sprite_h as i32 {
        for sx in 0..sprite_w as i32 {
            let (x, y) = (at.0 + sx, at.1 + sy);
            if x < 0 || y < 0 || x >= dw || y >= dh {
                continue;
            }
            let i = (sy as usize * sprite_w + sx as usize) * 4;
            let a = sprite_rgba[i + 3] as u32;
            if a == 0 {
                continue;
            }
            let mut px = dst.get_pixel(x as u32, y as u32);
            for c in 0..3 {
                px[c] =
                    ((sprite_rgba[i + c] as u32 * a + px[c] as u32 * (255 - a) + 127) / 255) as u8;
            }
            dst.put_pixel(x as u32, y as u32, px);
        }
    }
}

/// Recovers straight RGBA alpha from two BGRA renders of a cursor icon: one over
/// pure black (`0x00`) and one over pure white (`0xFF`). Inverting I-beam pixels
/// render darker over white than black and are resolved to solid black.
pub fn unblend(black: &[u8], white: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; black.len()];
    for (i, (b, w)) in black.chunks_exact(4).zip(white.chunks_exact(4)).enumerate() {
        let o = &mut out[i * 4..i * 4 + 4];
        let diff = (0..3).map(|c| w[c] as i32 - b[c] as i32).max().unwrap_or(0);
        if diff < 0 {
            o.copy_from_slice(&[0, 0, 0, 255]);
            continue;
        }
        let a = 255 - diff.min(255);
        if a == 0 {
            continue;
        }
        let un = |c: u8| ((c as i32 * 255 + a / 2) / a).min(255) as u8;
        o.copy_from_slice(&[un(b[2]), un(b[1]), un(b[0]), a as u8]);
    }
    out
}

#[cfg(windows)]
mod imp {
    use super::unblend;
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, GetObjectW,
        SelectObject, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        DrawIconEx, GetCursorInfo, GetIconInfo, CURSORINFO, CURSOR_SHOWING, DI_NORMAL, HICON,
        ICONINFO,
    };

    pub struct Sprite {
        pub w: usize,
        pub h: usize,
        pub rgba: Vec<u8>,
    }

    pub struct Pointer {
        pub pos: (i32, i32),
        pub hotspot: (i32, i32),
        pub sprite: Sprite,
    }

    pub fn read() -> Option<Pointer> {
        // SAFETY: Win32 handles queried below (`hbmColor`, `hbmMask`, `dc`, `bmp`) are
        // deleted before returning on every path.
        unsafe {
            let mut ci = CURSORINFO {
                cbSize: std::mem::size_of::<CURSORINFO>() as u32,
                ..Default::default()
            };
            GetCursorInfo(&mut ci).ok()?;
            if ci.flags.0 & CURSOR_SHOWING.0 == 0 || ci.hCursor.is_invalid() {
                return None;
            }
            let icon = HICON(ci.hCursor.0);
            let mut ii = ICONINFO::default();
            GetIconInfo(icon, &mut ii).ok()?;
            let size = bitmap_size(ii.hbmColor)
                .or_else(|| bitmap_size(ii.hbmMask).map(|(w, h)| (w, h / 2)));
            for b in [ii.hbmColor, ii.hbmMask] {
                if !b.is_invalid() {
                    let _ = DeleteObject(b.into());
                }
            }
            let (w, h) = size.filter(|&(w, h)| w > 0 && h > 0 && w <= 256 && h <= 256)?;
            let black = render(icon, w, h, 0x00)?;
            let white = render(icon, w, h, 0xFF)?;
            Some(Pointer {
                pos: (ci.ptScreenPos.x, ci.ptScreenPos.y),
                hotspot: (ii.xHotspot as i32, ii.yHotspot as i32),
                sprite: Sprite {
                    w,
                    h,
                    rgba: unblend(&black, &white),
                },
            })
        }
    }

    unsafe fn bitmap_size(bmp: HBITMAP) -> Option<(usize, usize)> {
        if bmp.is_invalid() {
            return None;
        }
        let mut bm = BITMAP::default();
        let got = GetObjectW(
            bmp.into(),
            std::mem::size_of::<BITMAP>() as i32,
            Some(std::ptr::from_mut(&mut bm).cast()),
        );
        (got > 0).then(|| {
            (
                bm.bmWidth.max(0) as usize,
                bm.bmHeight.unsigned_abs() as usize,
            )
        })
    }

    unsafe fn render(icon: HICON, w: usize, h: usize, bg: u8) -> Option<Vec<u8>> {
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() {
            return None;
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let out = match CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(bmp) if !bits.is_null() => {
                let old = SelectObject(dc, bmp.into());
                std::ptr::write_bytes(bits.cast::<u8>(), bg, w * h * 4);
                let drawn =
                    DrawIconEx(dc, 0, 0, icon, w as i32, h as i32, 0, None, DI_NORMAL).is_ok();
                let _ = GdiFlush();
                let pixels = drawn
                    .then(|| std::slice::from_raw_parts(bits.cast::<u8>(), w * h * 4).to_vec());
                SelectObject(dc, old);
                let _ = DeleteObject(bmp.into());
                pixels
            }
            _ => None,
        };
        let _ = DeleteDC(dc);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opaque_pixels_keep_their_color_and_clear_ones_vanish() {
        let black = [0, 0, 255, 0, 0, 0, 0, 0];
        let white = [0, 0, 255, 0, 255, 255, 255, 0];
        let out = unblend(&black, &white);
        assert_eq!(&out[0..4], &[255, 0, 0, 255]);
        assert_eq!(out[7], 0);
    }

    #[test]
    fn a_half_clear_pixel_comes_back_at_its_own_color() {
        let out = unblend(&[128, 128, 128, 0], &[255, 255, 255, 0]);
        assert!((out[3] as i32 - 128).abs() <= 1);
        assert!(out[0] >= 250, "the color is white, not grey");
    }

    #[test]
    fn an_inverting_pixel_is_drawn_black() {
        assert_eq!(
            unblend(&[255, 255, 255, 0], &[0, 0, 0, 0]),
            vec![0, 0, 0, 255]
        );
    }

    #[test]
    fn composite_clips_cleanly_at_bitmap_edges() {
        let mut dst = RgbaImage::from_pixel(4, 4, [10, 20, 30, 255]);
        let sprite = [
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 0,
        ];
        composite(&mut dst, (-1, -1), 2, 2, &sprite);
        // Only sprite bottom-right pixel (alpha 0) lands on (0, 0), so dst unchanged.
        assert_eq!(dst.get_pixel(0, 0), [10, 20, 30, 255]);
        composite(&mut dst, (2, 2), 2, 2, &sprite);
        assert_eq!(dst.get_pixel(2, 2), [255, 0, 0, 255]);
        assert_eq!(dst.get_pixel(3, 2), [0, 255, 0, 255]);
        assert_eq!(on_bitmap((-1, -1), (2, 2), (4, 4)), Some((0, 0, 1, 1)));
    }
}
