//! Taking a picture of the screen.
//!
//! Ported from AuraKey's `ocr_watcher.rs`, which shares this author: the BitBlt
//! into a memory device context and the `GetDIBits` read-back with a negative
//! height are its work. What is added here is saying when it failed, cleaning
//! up on every path out of it, and knowing where the screen actually is when
//! there is more than one of them.
//!
//! ## Nothing runs until it is asked for
//!
//! There is no capture thread, no timer and nothing watching a screen. A
//! picture is taken when something asks for one and the device contexts are
//! released before the call returns, so this costs exactly what it is used.

/// A picture of part of the screen.
///
/// Its `Debug` says the size rather than the pixels: a failed assertion
/// printing thirty megabytes of them helps nobody.
pub struct Shot {
    /// Bgra8, top row first, which is what both the recogniser and PNG want.
    pub pixels: Vec<u8>,
    pub width: i32,
    pub height: i32,
}

impl std::fmt::Debug for Shot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Shot {}x{} ({} bytes)",
            self.width,
            self.height,
            self.pixels.len()
        )
    }
}

impl Shot {
    /// The picture as a PNG, which is how the clipboard and disk want it.
    ///
    /// Bgra to Rgba on the way out, the same swap the recogniser needs in the
    /// other direction.
    pub fn to_png(&self) -> Result<Vec<u8>, String> {
        self.encode_png(png::Compression::default())
    }

    fn encode_png(&self, compression: png::Compression) -> Result<Vec<u8>, String> {
        let mut rgba = self.pixels.clone();
        for pixel in rgba.chunks_exact_mut(4) {
            pixel.swap(0, 2);
            // The screen has no transparency, and BitBlt leaves this channel
            // as whatever was in the buffer. Left alone, a capture can come
            // out fully transparent.
            pixel[3] = 255;
        }

        let mut out = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut out, self.width as u32, self.height as u32);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_compression(compression);
            let mut writer = encoder
                .write_header()
                .map_err(|err| format!("could not write that picture: {err}"))?;
            writer
                .write_image_data(&rgba)
                .map_err(|err| format!("could not write that picture: {err}"))?;
        }

        Ok(out)
    }

    /// The picture for showing rather than keeping: the fastest PNG there is.
    ///
    /// The capture overlay shows the frozen screen as its background, and that
    /// is the whole virtual screen on every press. It reaches the page through
    /// WebView2's custom-scheme stream, which is slow with large bodies.
    /// Measured on 3640x2241 across two displays: a raw BMP is 32.6 MB and
    /// took the overlay about 400 ms to show; this is 2.3 MB and 22 ms to
    /// encode.
    pub fn to_png_for_showing(&self) -> Result<Vec<u8>, String> {
        self.encode_png(png::Compression::Fastest)
    }
}

/// Fast-encodes an un-premultiplied RGBA8 buffer into PNG (`Compression::Fastest`)
/// for low-latency live preview updates without pulling extra crates.
pub fn encode_fast_png_rgba(rgba: &[u8], width: u32, height: u32) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fastest);
        let mut writer = encoder
            .write_header()
            .map_err(|err| format!("could not write preview picture: {err}"))?;
        writer
            .write_image_data(rgba)
            .map_err(|err| format!("could not write preview picture: {err}"))?;
    }
    Ok(out)
}

impl Shot {

    /// The `(left, top, width, height)` piece of this picture, or `None` when
    /// any of it falls outside.
    pub fn crop(&self, left: i32, top: i32, width: i32, height: i32) -> Option<Shot> {
        let inside = left >= 0
            && top >= 0
            && width > 0
            && height > 0
            && left + width <= self.width
            && top + height <= self.height;

        inside.then(|| Shot {
            pixels: cut(&self.pixels, self.width, (left, top, width, height)),
            width,
            height,
        })
    }
}

/// A smaller copy, no larger than `most` on its longer side.
///
/// A preview of a window is looked at in a strip a few hundred pixels wide,
/// and the window itself can be four million pixels. Sending the original
/// would be a multi-megabyte picture per press of an arrow key, so it is made
/// small **before** it is encoded rather than after: the encoding is the
/// expensive half and there is no reason to spend it on pixels nobody sees.
///
/// Averaged rather than sampled. Taking every eighth pixel of a window full of
/// one-pixel text turns it into noise, which reads as a broken preview rather
/// than a small one; averaging the block each output pixel covers gives
/// something that still looks like the window.
///
/// Returns the shot untouched when it is already small enough, so nothing is
/// paid to shrink something that does not need it.
pub fn thumbnail(shot: &Shot, most: i32) -> Shot {
    let longest = shot.width.max(shot.height);

    if most <= 0 || longest <= most || shot.width <= 0 || shot.height <= 0 {
        return Shot {
            pixels: shot.pixels.clone(),
            width: shot.width,
            height: shot.height,
        };
    }

    // At least one pixel each way. A window one pixel tall is silly but it is
    // not a reason to produce a picture with no rows in it.
    let width = ((shot.width * most) / longest).max(1);
    let height = ((shot.height * most) / longest).max(1);

    let mut pixels = vec![0u8; (width as usize) * (height as usize) * 4];

    for y in 0..height {
        // The block of source rows this output row covers.
        let from_y = (y * shot.height) / height;
        let to_y = (((y + 1) * shot.height) / height)
            .max(from_y + 1)
            .min(shot.height);

        for x in 0..width {
            let from_x = (x * shot.width) / width;
            let to_x = (((x + 1) * shot.width) / width)
                .max(from_x + 1)
                .min(shot.width);

            let mut totals = [0u32; 4];
            let mut counted = 0u32;

            for sy in from_y..to_y {
                for sx in from_x..to_x {
                    let at = ((sy as usize) * (shot.width as usize) + sx as usize) * 4;
                    if at + 3 >= shot.pixels.len() {
                        continue;
                    }

                    for channel in 0..4 {
                        totals[channel] += u32::from(shot.pixels[at + channel]);
                    }
                    counted += 1;
                }
            }

            if counted == 0 {
                continue;
            }

            let out = ((y as usize) * (width as usize) + x as usize) * 4;
            for channel in 0..4 {
                pixels[out + channel] = (totals[channel] / counted) as u8;
            }
        }
    }

    Shot {
        pixels,
        width,
        height,
    }
}

/// Everything the screens cover, as one rectangle.
///
/// With more than one display this is bigger than any of them, and its origin
/// can be negative: a monitor to the left of the primary one starts at a
/// negative x. Anything positioning an overlay over "the whole screen" needs
/// this rather than the primary display's size.
#[cfg(windows)]
pub fn virtual_screen() -> (i32, i32, i32, i32) {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
        SM_YVIRTUALSCREEN,
    };

    // SAFETY: reads four documented system metrics and returns integers.
    unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    }
}

#[cfg(not(windows))]
pub fn virtual_screen() -> (i32, i32, i32, i32) {
    (0, 0, 0, 0)
}

/// A picture of one rectangle of the screen.
///
/// Coordinates are the screen's own, so they can be negative on a multi-display
/// desk. They are physical pixels rather than the ones a window reports, which
/// differ by the display's scaling.
///
/// ## Why it takes a permission it never reads
///
/// `_allowed` is [`crate::privacy::Allowed`], which nothing outside
/// `privacy` can construct. So private mode is not a check this function
/// remembers to make; it is a value the caller cannot produce while private
/// mode is on, and a new way of photographing the screen does not compile
/// until it has asked for one.
///
/// This is the chokepoint every picture passes through, which is what makes
/// the claim checkable: the screenshot commands, the picker, the switcher's
/// previews, reading text out of the screen and handing the screen to a model
/// are all this function, twice.
#[cfg(windows)]
pub fn region(
    _allowed: &crate::privacy::Allowed,
    left: i32,
    top: i32,
    width: i32,
    height: i32,
) -> Result<Shot, String> {
    use windows::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC,
        GetDIBits, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
        HGDIOBJ, SRCCOPY,
    };

    if width <= 0 || height <= 0 {
        return Err("that is not an area".to_string());
    }

    // A drag across two 4K displays is already 33 megabytes of pixels. Beyond
    // this something has gone wrong with the coordinates rather than somebody
    // having asked for it.
    const TOO_BIG: i64 = 64 * 1024 * 1024;
    if (width as i64) * (height as i64) * 4 > TOO_BIG {
        return Err("that area is too large to capture".to_string());
    }

    // SAFETY: every handle created below is released on every path out,
    // including the early returns, which is what the nested blocks are for.
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            return Err("the screen could not be read".to_string());
        }

        let memory = CreateCompatibleDC(Some(screen));
        if memory.is_invalid() {
            ReleaseDC(None, screen);
            return Err("the screen could not be read".to_string());
        }

        let bitmap = CreateCompatibleBitmap(screen, width, height);
        if bitmap.is_invalid() {
            let _ = DeleteDC(memory);
            ReleaseDC(None, screen);
            return Err("there was no room for a picture that size".to_string());
        }

        let previous = SelectObject(memory, HGDIOBJ(bitmap.0));

        let copied = BitBlt(
            memory,
            0,
            0,
            width,
            height,
            Some(screen),
            left,
            top,
            SRCCOPY,
        )
        .is_ok();

        let mut pixels = vec![0u8; (width as usize) * (height as usize) * 4];

        // A negative height asks for the rows top down. Without it the picture
        // comes back upside down, which is the classic form of this bug.
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let rows = GetDIBits(
            memory,
            bitmap,
            0,
            height as u32,
            Some(pixels.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        );

        SelectObject(memory, previous);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(memory);
        ReleaseDC(None, screen);

        if !copied {
            return Err("that part of the screen could not be copied".to_string());
        }
        // AuraKey ignores this, which is fine for a watcher that will look
        // again in a moment. A picture somebody asked for should say so
        // instead of coming back blank.
        if rows == 0 {
            return Err("that picture came back empty".to_string());
        }

        Ok(Shot {
            pixels,
            width,
            height,
        })
    }
}

#[cfg(not(windows))]
pub fn region(
    _allowed: &crate::privacy::Allowed,
    _left: i32,
    _top: i32,
    _width: i32,
    _height: i32,
) -> Result<Shot, String> {
    Err("screen capture needs Windows".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A picture of one flat colour, for the tests that only care about size.
    fn flat(width: i32, height: i32, colour: [u8; 4]) -> Shot {
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        for _ in 0..(width * height) {
            pixels.extend_from_slice(&colour);
        }

        Shot {
            pixels,
            width,
            height,
        }
    }

    mod making_it_small {
        use super::*;

        #[test]
        fn the_longer_side_becomes_the_limit() {
            let small = thumbnail(&flat(1600, 900, [1, 2, 3, 255]), 400);

            assert_eq!(small.width, 400);
            assert_eq!(small.height, 225);
            assert_eq!(small.pixels.len(), 400 * 225 * 4);
        }

        /// A tall window is limited by its height, not by its width.
        #[test]
        fn a_tall_picture_is_limited_the_same_way() {
            let small = thumbnail(&flat(600, 1200, [0, 0, 0, 255]), 300);

            assert_eq!(small.height, 300);
            assert_eq!(small.width, 150);
        }

        /// Nothing is paid to shrink something that does not need it.
        #[test]
        fn something_already_small_is_left_exactly_alone() {
            let already = flat(120, 80, [9, 9, 9, 255]);
            let same = thumbnail(&already, 400);

            assert_eq!(same.width, 120);
            assert_eq!(same.height, 80);
            assert_eq!(same.pixels, already.pixels);
        }

        /// Averaged rather than sampled: half black and half white makes grey,
        /// where taking every other pixel would make one or the other.
        #[test]
        fn the_block_is_averaged_and_not_sampled() {
            // Two pixels wide, one tall: black then white.
            let pair = shot_from(2, 1, &[[0, 0, 0, 255], [255, 255, 255, 255]]);
            let one = thumbnail(&pair, 1);

            assert_eq!(one.width, 1);
            assert_eq!(one.height, 1);
            assert_eq!(&one.pixels[..3], &[127, 127, 127]);
        }

        /// Taking every eighth pixel of a window full of one-pixel text turns
        /// it into noise, which reads as a broken preview rather than a small
        /// one. This is that case: a single bright pixel in a dark field must
        /// still lighten the block it lands in.
        #[test]
        fn one_bright_pixel_still_shows_in_its_block() {
            let mut field = flat(4, 1, [0, 0, 0, 255]);
            field.pixels[8] = 255;
            field.pixels[9] = 255;
            field.pixels[10] = 255;

            let one = thumbnail(&field, 1);
            assert_eq!(one.pixels[0], 63, "the bright pixel was sampled away");
        }

        /// A window one pixel tall is silly, and not a reason to produce a
        /// picture with no rows in it.
        #[test]
        fn nothing_ever_comes_back_with_no_pixels() {
            let sliver = thumbnail(&flat(2000, 1, [5, 5, 5, 255]), 100);

            assert_eq!(sliver.width, 100);
            assert_eq!(sliver.height, 1);
            assert!(!sliver.pixels.is_empty());
        }

        #[test]
        fn a_limit_of_nothing_changes_nothing() {
            let original = flat(40, 40, [1, 1, 1, 255]);
            assert_eq!(thumbnail(&original, 0).width, 40);
        }
    }

    /// A picture built pixel by pixel, for the tests that care about colour.
    fn shot_from(width: i32, height: i32, pixels: &[[u8; 4]]) -> Shot {
        Shot {
            pixels: pixels.iter().flatten().copied().collect(),
            width,
            height,
        }
    }

    fn shot(width: i32, height: i32, pixels: Vec<u8>) -> Shot {
        Shot {
            pixels,
            width,
            height,
        }
    }

    /// The screen has no transparency, and BitBlt does not set that channel.
    ///
    /// Left as it came out of the buffer, a capture encodes as fully
    /// transparent and every viewer shows nothing at all. This is the bug that
    /// makes a screenshot look like it failed when the pixels are all there.
    #[test]
    fn a_capture_is_opaque_however_the_buffer_arrived() {
        // Bgra with a zero alpha, which is what an uninitialised buffer gives.
        let png = shot(1, 1, vec![30, 20, 10, 0]).to_png().expect("encodes");

        let (rgba, _, _) = crate::ocr::bgra_from_png(&png).expect("decodes");

        // Read back as Bgra, so this is the alpha.
        assert_eq!(rgba[3], 255, "the picture came out transparent");
    }

    /// Bgra in, Rgba out, which is the swap PNG needs.
    #[test]
    fn the_channels_are_put_the_way_a_png_wants_them() {
        let png = shot(1, 1, vec![30, 20, 10, 255]).to_png().expect("encodes");

        // Decoding swaps them back, so what comes out should match what went in.
        let (bgra, width, height) = crate::ocr::bgra_from_png(&png).expect("decodes");

        assert_eq!((width, height), (1, 1));
        assert_eq!(&bgra[..3], &[30, 20, 10]);
    }

    #[test]
    fn the_size_survives_the_trip_through_a_png() {
        let png = shot(4, 3, vec![0u8; 4 * 3 * 4]).to_png().expect("encodes");

        let (_, width, height) = crate::ocr::bgra_from_png(&png).expect("decodes");

        assert_eq!((width, height), (4, 3));
    }

    /// The frozen screen the overlay shows: the same pixels, opaque, smaller.
    #[test]
    fn the_frozen_screen_survives_the_fast_png() {
        let two_by_one = shot(2, 1, vec![1, 2, 3, 0, 4, 5, 6, 0]);
        let png = two_by_one.to_png_for_showing().expect("encodes");

        let (bgra, width, height) = crate::ocr::bgra_from_png(&png).expect("decodes");
        assert_eq!((width, height), (2, 1));
        assert_eq!(bgra, vec![1, 2, 3, 255, 4, 5, 6, 255]);
    }

    /// The selection is cut out of the frozen screen rather than read again.
    #[test]
    fn a_selection_is_cut_from_the_frozen_screen() {
        // Three by two: each pixel's first byte is its index.
        let pixels = (0..6u8).flat_map(|i| [i, 0, 0, 255]).collect();
        let screen = shot(3, 2, pixels);

        let piece = screen.crop(1, 1, 2, 1).expect("inside");
        assert_eq!((piece.width, piece.height), (2, 1));
        assert_eq!(piece.pixels, vec![4, 0, 0, 255, 5, 0, 0, 255]);
    }

    #[test]
    fn a_selection_past_the_frozen_screen_is_refused() {
        let screen = flat(10, 10, [0, 0, 0, 255]);

        assert!(screen.crop(5, 5, 6, 1).is_none());
        assert!(screen.crop(-1, 0, 2, 2).is_none());
        assert!(screen.crop(0, 0, 0, 5).is_none());
        assert!(screen.crop(0, 0, 10, 10).is_some());
    }

    #[test]
    fn an_empty_area_is_refused_rather_than_captured() {
        let anyway = crate::privacy::allowed_regardless();
        assert!(region(&anyway, 0, 0, 0, 100).is_err());
        assert!(region(&anyway, 0, 0, 100, 0).is_err());
        assert!(region(&anyway, 0, 0, -5, -5).is_err());
    }

    /// Coordinates that have gone wrong ask for something enormous, and the
    /// allocation is what would be noticed rather than the mistake.
    #[test]
    fn an_absurd_area_is_refused_before_anything_is_allocated() {
        let err = region(
            &crate::privacy::allowed_regardless(),
            0,
            0,
            100_000,
            100_000,
        )
        .expect_err("should refuse");

        assert!(err.contains("too large"), "{err}");
    }
}

/// A picture of one window, even where something is sitting on top of it.
///
/// `PrintWindow` with `PW_RENDERFULLCONTENT` asks the window to draw itself
/// rather than copying what is on screen, so an overlapped window still comes
/// out whole. Reading the screen instead would capture whatever is covering
/// it, which is the version of this bug people notice immediately.
///
/// It is not universal: a window drawing through a path that will not
/// re-render on demand comes back blank or partly blank. So the result is
/// checked, and a blank one falls back to reading the screen, which is at
/// least what somebody can see.
#[cfg(windows)]
pub fn window(
    allowed: &crate::privacy::Allowed,
    handle: isize,
    fallback: (i32, i32, i32, i32),
) -> Result<Shot, String> {
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
        ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HGDIOBJ,
    };
    use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;
    // Under Storage::Xps, not WindowsAndMessaging where the Win32 docs group
    // it. The crate files it by the header it is declared in.
    use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};

    let (left, top, width, height) = fallback;
    if width <= 0 || height <= 0 {
        return Err("that window has no size".to_string());
    }

    // PW_RENDERFULLCONTENT. Not named in the crate's constants, and it is what
    // makes this work on a composited window at all.
    const FULL_CONTENT: u32 = 0x00000002;

    // SAFETY: every handle is released on each path out, and the window handle
    // is revalidated by the caller before it gets here.
    let taken = unsafe {
        let hwnd = HWND(handle as *mut core::ffi::c_void);

        /*
         * Drawn whole, then cut down to what is seen.
         *
         * `PrintWindow` draws from the corner `GetWindowRect` names, and that
         * rectangle includes the invisible resize border: about 5 px on the
         * left, right and bottom of an ordinary window, and on all four sides
         * of a maximised one. `fallback` is the visible frame. Drawn into a
         * bitmap the visible size, the border came out as a flat band down the
         * left edge and the same width of the window was cut off the right.
         */
        let mut whole = RECT::default();
        let placed = GetWindowRect(hwnd, &mut whole).ok().and_then(|()| {
            let whole = (
                whole.left,
                whole.top,
                whole.right - whole.left,
                whole.bottom - whole.top,
            );
            visible_within(whole, fallback).map(|at| (whole.2, whole.3, at))
        });
        let (drawn_width, drawn_height, (inset_x, inset_y)) =
            placed.unwrap_or((width, height, (0, 0)));

        let screen = GetDC(None);
        let memory = CreateCompatibleDC(Some(screen));
        let bitmap = CreateCompatibleBitmap(screen, drawn_width, drawn_height);
        let previous = SelectObject(memory, HGDIOBJ(bitmap.0));

        let drew = PrintWindow(hwnd, memory, PRINT_WINDOW_FLAGS(FULL_CONTENT)).as_bool();

        let mut pixels = vec![0u8; (drawn_width as usize) * (drawn_height as usize) * 4];
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: drawn_width,
                biHeight: -drawn_height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let rows = GetDIBits(
            memory,
            bitmap,
            0,
            drawn_height as u32,
            Some(pixels.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        );

        SelectObject(memory, previous);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(memory);
        ReleaseDC(None, screen);

        (drew && rows != 0).then(|| cut(&pixels, drawn_width, (inset_x, inset_y, width, height)))
    };

    match taken {
        Some(pixels) if !blank(&pixels) => Ok(Shot {
            pixels,
            width,
            height,
        }),
        // Either it refused to draw, or it drew nothing. Reading the screen
        // gets whatever is actually there, which is worse than the window on
        // its own and much better than an empty rectangle.
        _ => region(allowed, left, top, width, height),
    }
}

#[cfg(not(windows))]
pub fn window(
    _allowed: &crate::privacy::Allowed,
    _handle: isize,
    _fallback: (i32, i32, i32, i32),
) -> Result<Shot, String> {
    Err("window capture needs Windows".to_string())
}

/// Turns off the fade Windows plays when a window is shown or hidden.
///
/// For the capture overlay and the launcher; `who` names the window in what is
/// said when it cannot be turned off. Hidden with the fade on, a window stays on
/// screen for most of a tenth of a second at falling strength, and anything that
/// reads the screen in that time photographs it; shown with it on, it fades and
/// grows in over about as long.
#[cfg(windows)]
pub fn without_fade(handle: isize, who: &str) {
    use windows::core::BOOL;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_TRANSITIONS_FORCEDISABLED};

    let off = BOOL(1);
    // SAFETY: the attribute id and the size match the DWM contract, and the
    // value outlives the call.
    let result = unsafe {
        DwmSetWindowAttribute(
            HWND(handle as *mut core::ffi::c_void),
            DWMWA_TRANSITIONS_FORCEDISABLED,
            &off as *const _ as *const core::ffi::c_void,
            std::mem::size_of_val(&off) as u32,
        )
    };

    if let Err(err) = result {
        crate::say!("{who} will fade as it is shown and hidden: {err}");
    }
}

#[cfg(not(windows))]
pub fn without_fade(_handle: isize, _who: &str) {}

/// Returns once a window that has just been hidden is off the screen.
///
/// Two things have to be true, and neither is by the time `hide` returns.
/// Windows has to have hidden it, which Tauri does on the event loop's
/// thread, so this waits for `IsWindowVisible` to say so, bounded in case it
/// never does. Then the compositor has to have drawn a frame without it:
/// `DwmFlush` returns after the next composition pass, and the second call is
/// for a pass that was already under way when the window went.
#[cfg(windows)]
pub fn off_screen(handle: isize) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::DwmFlush;
    use windows::Win32::UI::WindowsAndMessaging::IsWindowVisible;

    const PATIENCE: std::time::Duration = std::time::Duration::from_millis(250);

    let hwnd = HWND(handle as *mut core::ffi::c_void);
    let started = std::time::Instant::now();
    // SAFETY: a stale handle answers false rather than faulting.
    while unsafe { IsWindowVisible(hwnd) }.as_bool() && started.elapsed() < PATIENCE {
        std::thread::sleep(std::time::Duration::from_millis(2));
    }

    // SAFETY: no arguments; it fails rather than blocks when composition is
    // off, and either way the screen is as settled as it is going to get.
    unsafe {
        let _ = DwmFlush();
        let _ = DwmFlush();
    }
}

#[cfg(not(windows))]
pub fn off_screen(_handle: isize) {}

/// Where the visible frame starts inside the whole window, both given as
/// `(left, top, width, height)` in screen pixels.
///
/// `None` when the frame does not fit inside the window, which a window
/// moving between the two reads can cause; the caller then draws the visible
/// size from the corner, which is wrong by the border at worst.
fn visible_within(
    whole: (i32, i32, i32, i32),
    visible: (i32, i32, i32, i32),
) -> Option<(i32, i32)> {
    let (x, y) = (visible.0 - whole.0, visible.1 - whole.1);
    let fits = x >= 0 && y >= 0 && x + visible.2 <= whole.2 && y + visible.3 <= whole.3;

    fits.then_some((x, y))
}

/// The `(left, top, width, height)` piece of a Bgra picture `width` wide.
///
/// Rows the picture does not have come back as zeros rather than a panic,
/// though `visible_within` means none are ever asked for.
fn cut(
    pixels: &[u8],
    width: i32,
    (left, top, out_width, out_height): (i32, i32, i32, i32),
) -> Vec<u8> {
    let row = out_width as usize * 4;
    let mut out = vec![0u8; row * out_height as usize];

    for y in 0..out_height as usize {
        let from = ((top as usize + y) * width as usize + left as usize) * 4;
        if let Some(source) = pixels.get(from..from + row) {
            out[y * row..(y + 1) * row].copy_from_slice(source);
        }
    }

    out
}

#[cfg(test)]
mod cutting_to_the_frame {
    use super::*;

    /// The Notepad window this was found on, measured on 2026-10-03:
    /// `GetWindowRect` against `DWMWA_EXTENDED_FRAME_BOUNDS`.
    #[test]
    fn an_ordinary_window_starts_past_its_left_border() {
        let whole = (50, 230, 1298, 1007);
        let visible = (55, 230, 1288, 1002);

        assert_eq!(visible_within(whole, visible), Some((5, 0)));
    }

    /// A maximised window hangs over the screen edge on every side.
    #[test]
    fn a_maximised_window_is_inset_on_top_as_well() {
        let whole = (-8, -8, 1936, 1048);
        let visible = (0, 0, 1920, 1032);

        assert_eq!(visible_within(whole, visible), Some((8, 8)));
    }

    #[test]
    fn a_frame_outside_the_window_is_not_trusted() {
        assert_eq!(visible_within((0, 0, 100, 100), (-1, 0, 100, 100)), None);
        assert_eq!(visible_within((0, 0, 100, 100), (5, 0, 100, 100)), None);
    }

    /// The band the border leaves is what went into every window capture.
    /// Here it is the first two columns, and the window's own right edge is
    /// the last one; the cut must drop the first and keep the second.
    #[test]
    fn the_border_band_is_dropped_and_the_right_edge_kept() {
        const BAND: [u8; 4] = [32, 32, 32, 255];
        const BODY: [u8; 4] = [200, 200, 200, 255];
        const EDGE: [u8; 4] = [0, 0, 255, 255];

        // Six wide, two tall: band, band, body, body, edge, band.
        let row = [BAND, BAND, BODY, BODY, EDGE, BAND];
        let pixels: Vec<u8> = row.iter().chain(row.iter()).flatten().copied().collect();

        let seen = cut(&pixels, 6, (2, 0, 3, 2));
        let seen: Vec<[u8; 4]> = seen
            .chunks_exact(4)
            .map(|p| [p[0], p[1], p[2], p[3]])
            .collect();

        assert_eq!(seen, vec![BODY, BODY, EDGE, BODY, BODY, EDGE]);
    }
}

/// Whether a picture is one flat colour, which is what a refusal looks like.
///
/// `PrintWindow` can report success and produce nothing at all, so the result
/// has to be looked at rather than trusted. Sampled rather than scanned in
/// full: a window is hundreds of thousands of pixels and the question is only
/// whether any two of them differ.
fn blank(pixels: &[u8]) -> bool {
    if pixels.len() < 8 {
        return true;
    }

    let first = &pixels[..4];
    // Every four hundredth pixel, which finds any real content immediately and
    // costs nothing on a window that genuinely is empty.
    pixels
        .chunks_exact(4)
        .step_by(97)
        .all(|pixel| pixel[..3] == first[..3])
}
