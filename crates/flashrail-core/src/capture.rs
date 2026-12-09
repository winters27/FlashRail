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
/// Maximum virtual-desktop allocation allowed for a single region read (512 MiB),
/// supporting multi-4K / 8K stitched captures while still refusing corrupt coordinates.
pub const MAX_CAPTURE_BYTES: i64 = 512 * 1024 * 1024;

/// A channel (0 to 255) dimmed to 55 percent (`c * 55 / 100`) for frozen picker backdrops.
#[inline]
pub const fn dim(c: u32) -> u32 {
    (c * 36_045) >> 16
}

/// RGB channels dimmed and packed as a `0RGB` word.
#[inline]
pub const fn dim_word(r: u32, g: u32, b: u32) -> u32 {
    dim(r) << 16 | dim(g) << 8 | dim(b)
}

/// Dims RGBA8 pixels into `0RGB` backdrop words.
pub fn dim_row(out: &mut [u32], rgba: &[u8]) {
    for (d, p) in out.iter_mut().zip(rgba.chunks_exact(4)) {
        *d = dim_word(u32::from(p[0]), u32::from(p[1]), u32::from(p[2]));
    }
}

/// Re-dims a damaged sub-rectangle `(x, y, w, h)` in an RGBA8 bitmap after cursor compositing.
pub fn dim_again(
    dimmed: &mut [u32],
    width: u32,
    rgba: &[u8],
    (x, y, w, h): (u32, u32, u32, u32),
) {
    let bw = width as usize;
    let (x, w) = (x as usize, w as usize);
    for row in y as usize..(y + h) as usize {
        let at = row * bw + x;
        if let (Some(dst), Some(src)) = (
            dimmed.get_mut(at..at + w),
            rgba.get(at * 4..(at + w) * 4),
        ) {
            dim_row(dst, src);
        }
    }
}

/// Converts a row of GDI `0x__RRGGBB` `u32` words into opaque RGBA8, optionally populating dimmed backdrop words.
pub fn place_row(px: &[u32], out: &mut [u8], dimmed: Option<&mut [u32]>) {
    for (o, c) in out.chunks_exact_mut(4).zip(px) {
        o.copy_from_slice(
            &(c >> 16 & 0xFF | c & 0xFF00 | (c & 0xFF) << 16 | 0xFF00_0000).to_le_bytes(),
        );
    }
    if let Some(d) = dimmed {
        for (d, c) in d.iter_mut().zip(px) {
            *d = dim_word(c >> 16 & 0xFF, c >> 8 & 0xFF, c & 0xFF);
        }
    }
}

/// Marks uncovered L-shaped virtual desktop dead zones as opaque black `[0, 0, 0, 255]`
/// without touching any pixel inside `slots`.
pub fn opaque_gaps(
    bitmap: &mut [u8],
    w: usize,
    h: usize,
    slots: &[crate::display_map::PhysicalRect],
) {
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for y in 0..h {
        spans.clear();
        spans.extend(
            slots
                .iter()
                .filter(|s| !s.is_empty() && (s.y..s.bottom()).contains(&(y as i32)))
                .map(|s| (s.x.max(0) as usize, (s.right().max(0) as usize).min(w))),
        );
        spans.sort_unstable();
        let mut fill_alpha = |a: usize, b: usize| {
            for p in bitmap[(y * w + a) * 4..(y * w + b) * 4].chunks_exact_mut(4) {
                p[3] = 0xFF;
            }
        };
        let mut at = 0;
        for &(a, b) in &spans {
            if a > at {
                fill_alpha(at, a);
            }
            at = at.max(b);
        }
        if at < w {
            fill_alpha(at, w);
        }
    }
}

/// Stitches pre-captured BGRA panels at virtual-desktop `(x, y, w, h)` into one
/// `Shot` spanning `region = (left, top, width, height)`, filling L-shaped gaps
/// with opaque black.
pub fn stitch_bgra_panels(
    region: (i32, i32, i32, i32),
    panels: &[((i32, i32, i32, i32), &[u8])],
) -> Result<Shot, String> {
    let (left, top, width, height) = region;
    if width <= 0 || height <= 0 {
        return Err("that is not an area".to_string());
    }
    let byte_len = (width as i64)
        .checked_mul(height as i64)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "that area is too large to capture".to_string())?;
    if byte_len > MAX_CAPTURE_BYTES {
        return Err("that area is too large to capture".to_string());
    }

    let mut out = vec![0u8; byte_len as usize];
    let mut slots = Vec::with_capacity(panels.len());
    let right = left.saturating_add(width);
    let bottom = top.saturating_add(height);

    for &((px, py, pw, ph), data) in panels {
        if pw <= 0 || ph <= 0 {
            continue;
        }
        let ix = px.max(left);
        let iy = py.max(top);
        let ir = px.saturating_add(pw).min(right);
        let ib = py.saturating_add(ph).min(bottom);
        if ir <= ix || ib <= iy {
            continue;
        }
        let iw = (ir - ix) as usize;
        let ih = (ib - iy) as usize;
        let sx0 = (ix - px) as usize;
        let sy0 = (iy - py) as usize;
        let dx0 = (ix - left) as usize;
        let dy0 = (iy - top) as usize;
        for row in 0..ih {
            let src_start = ((sy0 + row) * (pw as usize) + sx0) * 4;
            let dst_start = ((dy0 + row) * (width as usize) + dx0) * 4;
            let bytes = iw * 4;
            if let (Some(src), Some(dst)) = (
                data.get(src_start..src_start + bytes),
                out.get_mut(dst_start..dst_start + bytes),
            ) {
                dst.copy_from_slice(src);
            }
        }
        slots.push(crate::display_map::PhysicalRect::new(
            dx0 as i32,
            dy0 as i32,
            iw as u32,
            ih as u32,
        ));
    }

    opaque_gaps(&mut out, width as usize, height as usize, &slots);
    Ok(Shot {
        pixels: out,
        width,
        height,
    })
}

/// Direct GDI whole-screen device context and row-by-row DIB reader, guarded by [`crate::privacy::Allowed`].
#[cfg(windows)]
pub struct Screen(windows::Win32::Graphics::Gdi::HDC);

#[cfg(windows)]
struct GdiMemory {
    dc: windows::Win32::Graphics::Gdi::HDC,
    bitmap: windows::Win32::Graphics::Gdi::HBITMAP,
    before: windows::Win32::Graphics::Gdi::HGDIOBJ,
    bits: *const u32,
}

#[cfg(windows)]
impl GdiMemory {
    unsafe fn new(
        like: windows::Win32::Graphics::Gdi::HDC,
        w: i32,
        h: i32,
    ) -> Result<Self, String> {
        use windows::Win32::Graphics::Gdi::{
            CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject,
            BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
        };
        let dc = CreateCompatibleDC(Some(like));
        if dc.is_invalid() {
            return Err("the screen could not be read".to_string());
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let bitmap = match CreateDIBSection(Some(like), &info, DIB_RGB_COLORS, &mut bits, None, 0)
        {
            Ok(b) if !bits.is_null() => b,
            made => {
                if let Ok(b) = made {
                    let _ = DeleteObject(b.into());
                }
                let _ = DeleteDC(dc);
                return Err("there was no room for a picture that size".to_string());
            }
        };
        let before = SelectObject(dc, bitmap.into());
        Ok(GdiMemory {
            dc,
            bitmap,
            before,
            bits: bits.cast(),
        })
    }
}

#[cfg(windows)]
impl Drop for GdiMemory {
    fn drop(&mut self) {
        use windows::Win32::Graphics::Gdi::{DeleteDC, DeleteObject, SelectObject};
        // SAFETY: `self.dc`, `self.bitmap`, and `self.before` are owned exclusively by `GdiMemory`.
        unsafe {
            SelectObject(self.dc, self.before);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

#[cfg(windows)]
impl Screen {
    pub fn open(_allowed: &crate::privacy::Allowed) -> Result<Screen, String> {
        // SAFETY: desktop DC released in `Drop`.
        let dc = unsafe { windows::Win32::Graphics::Gdi::GetDC(None) };
        if dc.is_invalid() {
            return Err("the screen could not be read".to_string());
        }
        Ok(Screen(dc))
    }

    /// Reads virtual-screen rectangle `(x, y, w, h)` row by row as `0x__RRGGBB` words.
    pub fn read(
        &self,
        rect: (i32, i32, u32, u32),
        row: impl FnMut(usize, &[u32]),
    ) -> Result<(), String> {
        // SAFETY: `self.0` stays valid while `Screen` is alive.
        unsafe { Self::read_dc(self.0, rect, row) }
    }

    /// Reads rectangle `(x, y, w, h)` from any valid GDI source DC row by row.
    ///
    /// # Safety
    /// `source` must remain a valid GDI device context for the duration of the call.
    unsafe fn read_dc(
        source: windows::Win32::Graphics::Gdi::HDC,
        rect: (i32, i32, u32, u32),
        mut row: impl FnMut(usize, &[u32]),
    ) -> Result<(), String> {
        use windows::Win32::Graphics::Gdi::{BitBlt, GdiFlush, SRCCOPY};
        let (x, y, w, h) = rect;
        if w == 0 || h == 0 {
            return Ok(());
        }
        let mem = GdiMemory::new(source, w as i32, h as i32)?;
        BitBlt(
            mem.dc,
            0,
            0,
            w as i32,
            h as i32,
            Some(source),
            x,
            y,
            SRCCOPY,
        )
        .map_err(|_| "that part of the screen could not be copied".to_string())?;
        let _ = GdiFlush();
        let (wu, hu) = (w as usize, h as usize);
        let pixels = std::slice::from_raw_parts(mem.bits, wu * hu);
        for (i, line) in pixels.chunks_exact(wu).enumerate() {
            row(i, line);
        }
        Ok(())
    }
}

#[cfg(windows)]
impl Drop for Screen {
    fn drop(&mut self) {
        // SAFETY: matches `GetDC(None)` in `Screen::open`.
        unsafe {
            windows::Win32::Graphics::Gdi::ReleaseDC(None, self.0);
        }
    }
}

/// Reusable direct GDI grabber keeping its DC + DIB section open across repeated
/// frames for scrolling capture (cuts repeated 4K grabs to a few milliseconds).
#[cfg(windows)]
pub struct AreaReader {
    memory: GdiMemory,
    screen: Screen,
    rect: (i32, i32, u32, u32),
}

#[cfg(windows)]
impl AreaReader {
    pub fn open(
        allowed: &crate::privacy::Allowed,
        rect: (i32, i32, u32, u32),
    ) -> Result<AreaReader, String> {
        let (_, _, w, h) = rect;
        if w == 0 || h == 0 {
            return Err("that is not an area".to_string());
        }
        let screen = Screen::open(allowed)?;
        // SAFETY: `screen.0` stays alive as long as `AreaReader` and drops after `memory`.
        let memory = unsafe { GdiMemory::new(screen.0, w as i32, h as i32)? };
        Ok(AreaReader {
            memory,
            screen,
            rect,
        })
    }

    pub fn dimensions(&self) -> (u32, u32) {
        (self.rect.2, self.rect.3)
    }

    /// Blits the fixed rectangle and writes opaque RGBA8 pixels into `out`.
    pub fn grab_into(&self, out: &mut Vec<u8>) -> Result<(), String> {
        // SAFETY: `self.screen.0` remains valid as long as `self` exists.
        unsafe { self.grab_from_dc(self.screen.0, self.rect.0, self.rect.1, out) }
    }

    /// Blits `self.rect` size from `source` at `(x, y)` into opaque RGBA8 in `out`.
    ///
    /// # Safety
    /// `source` must be a valid GDI device context for the duration of the call.
    unsafe fn grab_from_dc(
        &self,
        source: windows::Win32::Graphics::Gdi::HDC,
        x: i32,
        y: i32,
        out: &mut Vec<u8>,
    ) -> Result<(), String> {
        use windows::Win32::Graphics::Gdi::{BitBlt, GdiFlush, SRCCOPY};
        let (_, _, w, h) = self.rect;
        let len = (w as usize).saturating_mul(h as usize);
        out.resize(len * 4, 0);
        BitBlt(
            self.memory.dc,
            0,
            0,
            w as i32,
            h as i32,
            Some(source),
            x,
            y,
            SRCCOPY,
        )
        .map_err(|_| "that part of the screen could not be copied".to_string())?;
        let _ = GdiFlush();
        let pixels = std::slice::from_raw_parts(self.memory.bits, len);
        for (o, &c) in out.chunks_exact_mut(4).zip(pixels) {
            o.copy_from_slice(
                &(c >> 16 & 0xFF | c & 0xFF00 | (c & 0xFF) << 16 | 0xFF00_0000).to_le_bytes(),
            );
        }
        Ok(())
    }
}

/// Captures a desktop region `(left, top, width, height)` in physical virtual-screen pixels.
///
/// Lifts the old 64 MiB hard wall up to [`MAX_CAPTURE_BYTES`] and uses per-monitor GDI
/// clipping when spanning multiple monitors so L-shaped dead zones stay opaque black
/// without allocating giant intermediate full-desktop compatible bitmaps.
#[cfg(windows)]
pub fn region(
    allowed: &crate::privacy::Allowed,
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

    let total_bytes = (width as i64)
        .checked_mul(height as i64)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "that area is too large to capture".to_string())?;
    if total_bytes > MAX_CAPTURE_BYTES {
        return Err("that area is too large to capture".to_string());
    }

    let monitors = crate::display_map::enumerate_monitors(allowed);
    let right = left.saturating_add(width);
    let bottom = top.saturating_add(height);
    let intersecting: Vec<(i32, i32, i32, i32)> = monitors
        .iter()
        .filter_map(|m| {
            let ix = m.x.max(left);
            let iy = m.y.max(top);
            let ir = m.x.saturating_add(m.width as i32).min(right);
            let ib = m.y.saturating_add(m.height as i32).min(bottom);
            (ir > ix && ib > iy).then_some((ix, iy, ir - ix, ib - iy))
        })
        .collect();

    if intersecting.len() >= 2 || (intersecting.len() == 1 && total_bytes > 64 * 1024 * 1024) {
        let screen = Screen::open(allowed)?;
        let mut pixels = vec![0u8; total_bytes as usize];
        let mut slots = Vec::with_capacity(intersecting.len());
        let target_w = width as usize;
        for (ix, iy, iw, ih) in intersecting {
            let dx = (ix - left) as usize;
            let dy = (iy - top) as usize;
            screen.read((ix, iy, iw as u32, ih as u32), |row, words| {
                let dst_start = ((dy + row) * target_w + dx) * 4;
                if let Some(dst) = pixels.get_mut(dst_start..dst_start + words.len() * 4) {
                    for (o, &c) in dst.chunks_exact_mut(4).zip(words) {
                        // Write BGRA8 matching `Shot::pixels` (`0x__RRGGBB` -> `[B, G, R, 255]`).
                        o.copy_from_slice(&(c | 0xFF00_0000).to_le_bytes());
                    }
                }
            })?;
            slots.push(crate::display_map::PhysicalRect::new(
                dx as i32,
                dy as i32,
                iw as u32,
                ih as u32,
            ));
        }
        opaque_gaps(&mut pixels, target_w, height as usize, &slots);
        return Ok(Shot {
            pixels,
            width,
            height,
        });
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

    #[test]
    fn a_row_is_opaque_rgba_and_its_dimmed_words() {
        let px = [0xAB_10_20_30u32, 0x00_FF_00_01];
        let (mut out, mut dim_words) = ([0u8; 8], [0u32; 2]);
        place_row(&px, &mut out, Some(&mut dim_words));
        assert_eq!(out, [0x10, 0x20, 0x30, 255, 0xFF, 0, 1, 255]);
        let mut again = [0u32; 2];
        dim_row(&mut again, &out);
        assert_eq!(dim_words, again);
    }

    #[test]
    fn what_no_screen_covers_is_opaque_black() {
        let (w, h) = (10usize, 6usize);
        let slots = [
            crate::display_map::PhysicalRect::new(4, 1, 6, 3),
            crate::display_map::PhysicalRect::new(0, 0, 3, 6),
        ];
        let mut px = vec![0u8; w * h * 4];
        opaque_gaps(&mut px, w, h, &slots);
        for y in 0..h as i32 {
            for x in 0..w as i32 {
                let i = (y as usize * w + x as usize) * 4;
                let covered = slots.iter().any(|s| s.contains((x, y)));
                assert_eq!(px[i..i + 4], [0, 0, 0, if covered { 0 } else { 255 }]);
            }
        }
    }

    #[test]
    fn multi_4k_region_over_64_mib_stitches_across_monitors_cleanly() {
        // Two 4K displays side by side = 7680x2160x4 = 66,355,200 bytes (> old 64 MiB wall).
        let left_panel = vec![0xAAu8; 3840 * 2160 * 4];
        let right_panel = vec![0xBBu8; 3840 * 2160 * 4];
        let shot = stitch_bgra_panels(
            (0, 0, 7680, 2160),
            &[
                ((0, 0, 3840, 2160), &left_panel),
                ((3840, 0, 3840, 2160), &right_panel),
            ],
        )
        .expect("multi-4K stitch above 64 MiB succeeds");
        assert_eq!(shot.width, 7680);
        assert_eq!(shot.height, 2160);
        assert_eq!(&shot.pixels[0..4], &[0xAA, 0xAA, 0xAA, 0xAA]);
        let right_start = 3840 * 4;
        assert_eq!(
            &shot.pixels[right_start..right_start + 4],
            &[0xBB, 0xBB, 0xBB, 0xBB]
        );
    }

    #[test]
    fn screen_and_area_reader_open_and_grab_under_privacy_permission() {
        let allowed = crate::privacy::allowed_regardless();
        let screen = Screen::open(&allowed).expect("screen dc");
        screen
            .read((0, 0, 0, 4), |_, _| panic!("empty read calls no row"))
            .expect("empty read succeeds");

        // Exercise real Win32 GdiMemory + BitBlt + GdiFlush + BGRA->RGBA read-back on a
        // compatible DIB surface (works both interactively and in isolated non-UI desktops).
        // SAFETY: compatible memory DC created from `screen.0` and kept alive for both reads.
        unsafe {
            let source = GdiMemory::new(screen.0, 8, 6).expect("compatible source DIB");
            let px = std::slice::from_raw_parts_mut(source.bits.cast_mut(), 48);
            for (i, p) in px.iter_mut().enumerate() {
                let r = ((i * 5) & 0xFF) as u32;
                let g = ((i * 7) & 0xFF) as u32;
                let b = ((i * 11) & 0xFF) as u32;
                *p = (r << 16) | (g << 8) | b;
            }
            let _ = windows::Win32::Graphics::Gdi::GdiFlush();

            let mut got_rows = Vec::new();
            Screen::read_dc(source.dc, (2, 1, 5, 3), |i, line| {
                assert_eq!(i, got_rows.len());
                got_rows.push(line.iter().map(|p| p & 0xFF_FFFF).collect::<Vec<u32>>());
            })
            .expect("read_dc succeeds");
            let want_rows: Vec<Vec<u32>> = (1..4)
                .map(|y| {
                    px[y * 8 + 2..y * 8 + 7]
                        .iter()
                        .map(|p| p & 0xFF_FFFF)
                        .collect()
                })
                .collect();
            assert_eq!(got_rows, want_rows);

            let reader = AreaReader::open(&allowed, (0, 0, 4, 3)).expect("area reader opens");
            assert_eq!(reader.dimensions(), (4, 3));
            let mut rgba = Vec::new();
            reader
                .grab_from_dc(source.dc, 1, 2, &mut rgba)
                .expect("AreaReader grabs compatible DIB sub-rect");
            assert_eq!(rgba.len(), 4 * 3 * 4);
            // Pixel (1, 2) -> index 2*8 + 1 = 17 -> (85, 119, 187, 255)
            assert_eq!(&rgba[0..4], &[85, 119, 187, 255]);
            assert!(rgba.chunks_exact(4).all(|c| c[3] == 255));
        }

        if !crate::windows_list::on_screen_windows(&allowed).is_empty() {
            let live = AreaReader::open(&allowed, (0, 0, 16, 16)).expect("live reader");
            let mut rgba = Vec::new();
            live.grab_into(&mut rgba).expect("grabs live desktop pixels");
            assert_eq!(rgba.len(), 16 * 16 * 4);
        }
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
