//! The one way UI drawing writes pixels.
//!
//! Every window frame is `0x00RRGGBB` (or `0xAARRGGBB` when premultiplied for
//! translucent overlays). UI text and the look's surfaces write through
//! [`PixelWriter`], so a frame with rules of its own (the editor's, which
//! must never hold its cut-out color) can enforce them in one place, its
//! `put`. Includes bounded byte [`lru::Lru`], 55% selection [`dim`], pure
//! [`drawn_rects`] region scanning, and zero-copy straight-BGRA
//! [`gpui_kit::RenderImage`] builders.

use std::sync::Arc;

use flashrail_core::display_map::{sanitize_scale, to_device, to_device_rect};
use gpui_kit::RenderImage;

/// Bounded-byte LRU cache with O(1) lookup, insert, and eviction.
pub mod lru {
    use std::collections::HashMap;
    use std::hash::Hash;

    const NIL: usize = usize::MAX;

    struct Node<K, V> {
        key: K,
        value: V,
        bytes: usize,
        newer: usize,
        older: usize,
    }

    pub struct Lru<K, V> {
        map: HashMap<K, usize>,
        nodes: Vec<Option<Node<K, V>>>,
        free: Vec<usize>,
        newest: usize,
        oldest: usize,
        entries: usize,
        budget: usize,
    }

    /// Approximate heap bytes kept by a hashbrown `HashMap` of `capacity` slots.
    pub fn table_bytes(capacity: usize, slot: usize) -> usize {
        if capacity == 0 {
            return 0;
        }
        let buckets = match capacity {
            0..=3 => 4,
            4..=7 => 8,
            _ => (capacity * 8).div_ceil(7).next_power_of_two(),
        };
        buckets * slot + buckets + 16
    }

    impl<K: Hash + Eq + Clone, V> Lru<K, V> {
        pub fn new(budget: usize) -> Self {
            Lru {
                map: HashMap::new(),
                nodes: Vec::new(),
                free: Vec::new(),
                newest: NIL,
                oldest: NIL,
                entries: 0,
                budget,
            }
        }

        pub fn len(&self) -> usize {
            self.map.len()
        }

        pub fn is_empty(&self) -> bool {
            self.map.is_empty()
        }

        pub fn entry_bytes(&self) -> usize {
            self.entries
        }

        pub fn bytes(&self) -> usize {
            self.entries
                + table_bytes(self.map.capacity(), std::mem::size_of::<(K, usize)>())
                + self.nodes.capacity() * std::mem::size_of::<Option<Node<K, V>>>()
                + self.free.capacity() * std::mem::size_of::<usize>()
        }

        pub fn get(&mut self, key: &K) -> Option<&V> {
            let at = *self.map.get(key)?;
            self.unlink(at);
            self.link_newest(at);
            self.nodes[at].as_ref().map(|n| &n.value)
        }

        pub fn insert(&mut self, key: K, value: V, bytes: usize) {
            if let Some(at) = self.map.get(&key).copied() {
                self.unlink(at);
                if let Some(old) = self.nodes[at].as_mut() {
                    self.entries = self.entries - old.bytes + bytes;
                    old.value = value;
                    old.bytes = bytes;
                }
                self.link_newest(at);
            } else {
                let node = Node {
                    key: key.clone(),
                    value,
                    bytes,
                    newer: NIL,
                    older: NIL,
                };
                let at = match self.free.pop() {
                    Some(at) => {
                        self.nodes[at] = Some(node);
                        at
                    }
                    None => {
                        self.nodes.push(Some(node));
                        self.nodes.len() - 1
                    }
                };
                self.map.insert(key, at);
                self.entries += bytes;
                self.link_newest(at);
            }
            while self.entries > self.budget && self.map.len() > 1 {
                let at = self.oldest;
                self.unlink(at);
                if let Some(gone) = self.nodes[at].take() {
                    self.map.remove(&gone.key);
                    self.entries -= gone.bytes;
                }
                self.free.push(at);
            }
        }

        pub fn empty(&mut self, unique: impl Fn(&V) -> bool) -> usize {
            let held: usize = self
                .nodes
                .iter()
                .flatten()
                .filter(|n| !unique(&n.value))
                .map(|n| n.bytes)
                .sum();
            let freed = self.bytes() - held;
            *self = Lru::new(self.budget);
            freed
        }

        fn link_newest(&mut self, at: usize) {
            let was = self.newest;
            if let Some(node) = self.nodes[at].as_mut() {
                node.newer = NIL;
                node.older = was;
            }
            match was {
                NIL => self.oldest = at,
                w => {
                    if let Some(node) = self.nodes[w].as_mut() {
                        node.newer = at;
                    }
                }
            }
            self.newest = at;
        }

        fn unlink(&mut self, at: usize) {
            let Some((newer, older)) = self.nodes[at].as_ref().map(|n| (n.newer, n.older)) else {
                return;
            };
            match newer {
                NIL => self.newest = older,
                n => {
                    if let Some(node) = self.nodes[n].as_mut() {
                        node.older = older;
                    }
                }
            }
            match older {
                NIL => self.oldest = newer,
                o => {
                    if let Some(node) = self.nodes[o].as_mut() {
                        node.newer = newer;
                    }
                }
            }
        }
    }
}

/// The frozen screen dimmed outside the active selection: 55% per channel.
pub mod dim {
    #[inline]
    pub const fn dim(c: u32) -> u32 {
        (c * 36_045) >> 16
    }

    #[inline]
    pub const fn dim_word(r: u32, g: u32, b: u32) -> u32 {
        dim(r) << 16 | dim(g) << 8 | dim(b)
    }

    pub fn dim_row(out: &mut [u32], rgba: &[u8]) {
        for (d, p) in out.iter_mut().zip(rgba.chunks_exact(4)) {
            *d = dim_word(u32::from(p[0]), u32::from(p[1]), u32::from(p[2]));
        }
    }
}

pub use lru::{table_bytes, Lru};

/// A frame that can be read and written, `0x00RRGGBB`.
pub trait PixelWriter {
    fn size(&self) -> (i32, i32);
    fn read(&self, x: i32, y: i32) -> u32;
    fn put(&mut self, x: i32, y: i32, color: u32);
    fn cut_out(&self) -> Option<u32> {
        None
    }
    fn fill_run(&mut self, x0: i32, x1: i32, y: i32, color: u32) {
        let (w, h) = self.size();
        if y < 0 || y >= h {
            return;
        }
        for x in x0.max(0)..x1.min(w) {
            self.put(x, y, color);
        }
    }
    fn scale(&self) -> f32;
    fn device(&mut self) -> Option<&mut dyn PixelWriter>;
    fn device_origin(&self) -> (i32, i32);
    fn device_clip(&self) -> (i32, i32, i32, i32);
    fn mismatch(&self);
}

/// Runs `f` against `out`'s backing device writer when `out.scale() != 1.0`.
pub fn on_device<R>(
    out: &mut dyn PixelWriter,
    f: impl FnOnce(&mut dyn PixelWriter, f32, (i32, i32)) -> R,
) -> Option<R> {
    let s = out.scale();
    if s == 1.0 {
        return None;
    }
    let (origin, clip) = (out.device_origin(), out.device_clip());
    let dev = out.device()?;
    let mut clipped = DeviceClip {
        inner: dev,
        rect: clip,
    };
    Some(f(&mut clipped, s, origin))
}

struct DeviceClip<'a> {
    inner: &'a mut dyn PixelWriter,
    rect: (i32, i32, i32, i32),
}

impl DeviceClip<'_> {
    fn inside(&self, x: i32, y: i32) -> bool {
        x >= self.rect.0
            && y >= self.rect.1
            && x < self.rect.0 + self.rect.2
            && y < self.rect.1 + self.rect.3
    }
}

impl PixelWriter for DeviceClip<'_> {
    fn size(&self) -> (i32, i32) {
        self.inner.size()
    }
    fn read(&self, x: i32, y: i32) -> u32 {
        self.inner.read(x, y)
    }
    fn put(&mut self, x: i32, y: i32, color: u32) {
        if self.inside(x, y) {
            self.inner.put(x, y, color);
        }
    }
    fn cut_out(&self) -> Option<u32> {
        self.inner.cut_out()
    }
    fn fill_run(&mut self, x0: i32, x1: i32, y: i32, color: u32) {
        if y < self.rect.1 || y >= self.rect.1 + self.rect.3 {
            return;
        }
        self.inner.fill_run(
            x0.max(self.rect.0),
            x1.min(self.rect.0 + self.rect.2),
            y,
            color,
        );
    }
    fn scale(&self) -> f32 {
        1.0
    }
    fn device(&mut self) -> Option<&mut dyn PixelWriter> {
        None
    }
    fn device_origin(&self) -> (i32, i32) {
        (0, 0)
    }
    fn device_clip(&self) -> (i32, i32, i32, i32) {
        self.rect
    }
    fn mismatch(&self) {
        self.inner.mismatch();
    }
}

/// Overlapping rectangle of `(x, y, w, h)` bounds.
pub fn intersect(a: (i32, i32, i32, i32), b: (i32, i32, i32, i32)) -> (i32, i32, i32, i32) {
    let (x0, y0) = (a.0.max(b.0), a.1.max(b.1));
    let (x1, y1) = ((a.0 + a.2).min(b.0 + b.2), (a.1 + a.3).min(b.1 + b.3));
    (x0, y0, (x1 - x0).max(0), (y1 - y0).max(0))
}

/// Intersects `rect` (in `inner`'s logical space) against `inner.device_clip()`.
pub fn clip_through(inner: &dyn PixelWriter, rect: (i32, i32, i32, i32)) -> (i32, i32, i32, i32) {
    let (s, o) = (inner.scale(), inner.device_origin());
    let r = to_device_rect(rect, s);
    intersect(inner.device_clip(), (r.0 + o.0, r.1 + o.1, r.2, r.3))
}

/// A logical frame over a device [`PixelWriter`] at `s` device pixels per logical pixel.
pub struct Scaled<'a> {
    inner: &'a mut dyn PixelWriter,
    s: f32,
    origin: (i32, i32),
    w: i32,
    h: i32,
    clip: (i32, i32, i32, i32),
    mismatched: std::cell::Cell<u64>,
    logical_reads: std::cell::Cell<u64>,
}

impl<'a> Scaled<'a> {
    pub fn new(inner: &'a mut dyn PixelWriter, s: f32) -> Scaled<'a> {
        let s = sanitize_scale(s);
        let (dw, dh) = inner.size();
        let (w, h) = ((dw as f32 / s).ceil() as i32, (dh as f32 / s).ceil() as i32);
        let clip = inner.device_clip();
        Scaled {
            inner,
            s,
            origin: (0, 0),
            w,
            h,
            clip,
            mismatched: Default::default(),
            logical_reads: Default::default(),
        }
    }

    pub fn at(
        inner: &'a mut dyn PixelWriter,
        s: f32,
        origin: (i32, i32),
        size: (i32, i32),
    ) -> Scaled<'a> {
        let s = sanitize_scale(s);
        let (w, h) = (size.0.max(0), size.1.max(0));
        let span = (to_device(w as f32, s), to_device(h as f32, s));
        let clip = intersect(inner.device_clip(), (origin.0, origin.1, span.0, span.1));
        Scaled {
            inner,
            s,
            origin,
            w,
            h,
            clip,
            mismatched: Default::default(),
            logical_reads: Default::default(),
        }
    }

    pub fn counts(&self) -> (u64, u64) {
        (self.mismatched.get(), self.logical_reads.get())
    }

    #[inline]
    fn dx(&self, v: i32) -> i32 {
        self.origin.0 + to_device(v as f32, self.s)
    }

    #[inline]
    fn dy(&self, v: i32) -> i32 {
        self.origin.1 + to_device(v as f32, self.s)
    }
}

impl PixelWriter for Scaled<'_> {
    fn size(&self) -> (i32, i32) {
        (self.w, self.h)
    }

    fn read(&self, x: i32, y: i32) -> u32 {
        if self.s != 1.0 {
            self.logical_reads.set(self.logical_reads.get() + 1);
        }
        let (dw, dh) = self.inner.size();
        self.inner.read(
            self.dx(x).clamp(0, (dw - 1).max(0)),
            self.dy(y).clamp(0, (dh - 1).max(0)),
        )
    }

    fn put(&mut self, x: i32, y: i32, color: u32) {
        if x < 0 || y < 0 || x >= self.w || y >= self.h {
            return;
        }
        self.fill_run(x, x + 1, y, color);
    }

    fn cut_out(&self) -> Option<u32> {
        self.inner.cut_out()
    }

    fn fill_run(&mut self, x0: i32, x1: i32, y: i32, color: u32) {
        if y < 0 || y >= self.h {
            return;
        }
        let c = self.clip;
        let (a, b) = (
            self.dx(x0.max(0)).max(c.0),
            self.dx(x1.min(self.w)).min(c.0 + c.2),
        );
        if a >= b {
            return;
        }
        for row in self.dy(y).max(c.1)..self.dy(y + 1).min(c.1 + c.3) {
            self.inner.fill_run(a, b, row, color);
        }
    }

    fn scale(&self) -> f32 {
        self.s
    }

    fn device(&mut self) -> Option<&mut dyn PixelWriter> {
        Some(&mut *self.inner)
    }

    fn device_origin(&self) -> (i32, i32) {
        self.origin
    }

    fn device_clip(&self) -> (i32, i32, i32, i32) {
        self.clip
    }

    fn mismatch(&self) {
        self.mismatched.set(self.mismatched.get() + 1);
    }
}

/// Plain device frame of `w * h` `0x00RRGGBB` words.
pub struct Pixels<'a> {
    buf: &'a mut [u32],
    w: i32,
    h: i32,
}

impl<'a> Pixels<'a> {
    pub fn new(buf: &'a mut [u32], w: usize, h: usize) -> Pixels<'a> {
        assert!(
            buf.len() >= w * h,
            "a {w}x{h} frame needs {} words, got {}",
            w * h,
            buf.len()
        );
        Pixels {
            buf,
            w: w as i32,
            h: h as i32,
        }
    }
}

impl PixelWriter for Pixels<'_> {
    fn size(&self) -> (i32, i32) {
        (self.w, self.h)
    }

    fn read(&self, x: i32, y: i32) -> u32 {
        self.buf[(y * self.w + x) as usize]
    }

    fn put(&mut self, x: i32, y: i32, color: u32) {
        self.buf[(y * self.w + x) as usize] = color & 0x00FF_FFFF;
    }

    fn fill_run(&mut self, x0: i32, x1: i32, y: i32, color: u32) {
        if y < 0 || y >= self.h {
            return;
        }
        let (a, b) = (x0.max(0), x1.min(self.w));
        if a >= b {
            return;
        }
        let row = (y * self.w) as usize;
        self.buf[row + a as usize..row + b as usize].fill(color & 0x00FF_FFFF);
    }

    fn scale(&self) -> f32 {
        1.0
    }

    fn device(&mut self) -> Option<&mut dyn PixelWriter> {
        None
    }

    fn device_origin(&self) -> (i32, i32) {
        (0, 0)
    }

    fn device_clip(&self) -> (i32, i32, i32, i32) {
        (0, 0, self.w, self.h)
    }

    fn mismatch(&self) {}
}

/// `src` over `dst` at coverage `a` (0 to 255), per channel, rounded.
#[inline]
pub fn mix(dst: u32, src: u32, a: u32) -> u32 {
    if a == 0 {
        return dst;
    }
    if a >= 255 {
        return src & 0x00FF_FFFF;
    }
    let inv = 255 - a;
    let ch = |s: u32| ((((src >> s) & 0xFF) * a + ((dst >> s) & 0xFF) * inv + 127) / 255) << s;
    ch(16) | ch(8) | ch(0)
}

/// Exclusive window-shape rectangle `(x0, y0, x1, y1)` in window pixels.
pub type Rect = (i32, i32, i32, i32);

/// Maximum rectangles a shaped window region should pass to `SetWindowRgn`.
pub const MAX_RECTS: usize = 400;

/// Scans `buf` (`w * h`, `0RGB`) and coalesces non-`clear` spans into merged
/// vertical rectangles, treating everything inside `keep` as drawn.
pub fn drawn_rects_counted(
    buf: &[u32],
    w: usize,
    h: usize,
    keep: Option<Rect>,
    clear: u32,
) -> (Vec<Rect>, usize) {
    let mut scanned = 0usize;
    let mut out: Vec<Rect> = Vec::new();
    let mut open: Vec<Rect> = Vec::new();
    let mut runs: Vec<(i32, i32)> = Vec::new();
    for y in 0..h {
        runs.clear();
        let row = &buf[y * w..(y + 1) * w];
        let (kx0, kx1) = match keep {
            Some((x0, y0, x1, y1)) if (y as i32) >= y0 && (y as i32) < y1 => {
                (x0.max(0) as usize, (x1.max(0) as usize).min(w))
            }
            _ => (0, 0),
        };
        let in_keep = |i: usize| i >= kx0 && i < kx1;
        let mut x = 0;
        while x < w {
            let start = x;
            if !in_keep(x) {
                scanned += 1;
                if row[x] == clear {
                    x += 1;
                    continue;
                }
                x += 1;
            }
            while x < w {
                if in_keep(x) {
                    x = kx1;
                    continue;
                }
                scanned += 1;
                if row[x] == clear {
                    break;
                }
                x += 1;
            }
            runs.push((start as i32, x as i32));
            if x < w {
                x += 1;
            }
        }
        let same = open.len() == runs.len()
            && open
                .iter()
                .zip(&runs)
                .all(|(r, s)| r.0 == s.0 && r.2 == s.1);
        if same {
            for r in &mut open {
                r.3 = y as i32 + 1;
            }
        } else {
            out.append(&mut open);
            open.extend(runs.iter().map(|&(a, b)| (a, y as i32, b, y as i32 + 1)));
        }
    }
    out.append(&mut open);
    (out, scanned)
}

pub fn drawn_rects(buf: &[u32], w: usize, h: usize, keep: Option<Rect>, clear: u32) -> Vec<Rect> {
    drawn_rects_counted(buf, w, h, keep, clear).0
}

pub fn bounded_rects(rects: Vec<Rect>) -> Vec<Rect> {
    if rects.len() <= MAX_RECTS {
        return rects;
    }
    let around = rects
        .iter()
        .fold((i32::MAX, i32::MAX, i32::MIN, i32::MIN), |a, r| {
            (a.0.min(r.0), a.1.min(r.1), a.2.max(r.2), a.3.max(r.3))
        });
    vec![around]
}

/// Whether pixel `(x, y)` is inside a `w` x `h` rectangle with corners of
/// radius `r` (pixel centers tested, so the edge is symmetric).
pub fn inside_rounded(x: i32, y: i32, w: i32, h: i32, r: i32) -> bool {
    if x < 0 || y < 0 || x >= w || y >= h {
        return false;
    }
    let r = r.min(w / 2).min(h / 2).max(0);
    if r == 0 {
        return true;
    }
    let (cx, cy) = (x as f32 + 0.5, y as f32 + 0.5);
    let ox = if cx < r as f32 {
        r as f32
    } else if cx > (w - r) as f32 {
        (w - r) as f32
    } else {
        return true;
    };
    let oy = if cy < r as f32 {
        r as f32
    } else if cy > (h - r) as f32 {
        (h - r) as f32
    } else {
        return true;
    };
    let (dx, dy) = (cx - ox, cy - oy);
    dx * dx + dy * dy <= (r * r) as f32
}

/// A `w` x `h` rounded rectangle as window-shape rectangles (`(x0, y0, x1, y1)`):
/// one per corner row, one for the straight middle.
pub fn rounded(w: i32, h: i32, r: i32) -> Vec<Rect> {
    let mut out: Vec<Rect> = Vec::new();
    for y in 0..h {
        let x0 = (0..w).find(|&x| inside_rounded(x, y, w, h, r)).unwrap_or(w);
        let x1 = (0..w)
            .rev()
            .find(|&x| inside_rounded(x, y, w, h, r))
            .map_or(0, |x| x + 1);
        if x0 >= x1 {
            continue;
        }
        match out.last_mut() {
            Some(last) if last.0 == x0 && last.2 == x1 && last.3 == y => last.3 = y + 1,
            _ => out.push((x0, y, x1, y + 1)),
        }
    }
    out
}

/// Converts overlay/cutout pixels into straight BGRA8 bytes for GPUI:
/// - `0` (transparent cutout) -> `[0, 0, 0, 0]`
/// - opaque `0x00RRGGBB` (`word != 0`, `a == 0`) or `0xFFRRGGBB` -> `[B, G, R, 255]`
/// - translucent premultiplied `0xAARRGGBB` (`1 <= a <= 254`) -> unpremultiplied `(c * 255 + a / 2) / a`
pub fn to_straight_bgra(words: &[u32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(words.len() * 4);
    for &w in words {
        if w == 0 {
            out.extend_from_slice(&[0, 0, 0, 0]);
            continue;
        }
        let a = w >> 24;
        let r = (w >> 16) & 0xFF;
        let g = (w >> 8) & 0xFF;
        let b = w & 0xFF;
        if a == 0 || a == 255 {
            out.extend_from_slice(&[b as u8, g as u8, r as u8, 255]);
        } else {
            let ur = ((r * 255 + a / 2) / a).min(255) as u8;
            let ug = ((g * 255 + a / 2) / a).min(255) as u8;
            let ub = ((b * 255 + a / 2) / a).min(255) as u8;
            out.extend_from_slice(&[ub, ug, ur, a as u8]);
        }
    }
    out
}

/// Converts an opaque `0x00RRGGBB` pixel buffer (preserving `0x000000` black as opaque) into `[B, G, R, 255]`.
pub fn opaque_xrgb_to_bgra(words: &[u32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(words.len() * 4);
    for &w in words {
        out.extend_from_slice(&[
            (w & 0xFF) as u8,
            ((w >> 8) & 0xFF) as u8,
            ((w >> 16) & 0xFF) as u8,
            255,
        ]);
    }
    out
}

/// Wraps straight BGRA8 bytes directly in a `gpui_kit::RenderImage` with no PNG round-trip.
pub fn bgra_to_render_image(width: u32, height: u32, bgra: Vec<u8>) -> Arc<RenderImage> {
    assert!(
        width > 0 && height > 0,
        "RenderImage dimensions must be non-zero"
    );
    assert_eq!(
        bgra.len(),
        width as usize * height as usize * 4,
        "RenderImage BGRA buffer size mismatch"
    );
    let buf = image::ImageBuffer::<image::Rgba<u8>, Vec<u8>>::from_raw(width, height, bgra)
        .expect("BGRA buffer length verified above");
    Arc::new(RenderImage::new([image::Frame::new(buf)]))
}

pub fn xrgb_to_render_image(width: u32, height: u32, words: &[u32]) -> Arc<RenderImage> {
    bgra_to_render_image(width, height, to_straight_bgra(words))
}

pub fn opaque_xrgb_to_render_image(width: u32, height: u32, words: &[u32]) -> Arc<RenderImage> {
    bgra_to_render_image(width, height, opaque_xrgb_to_bgra(words))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[test]
    fn mixing_rounds_and_keeps_the_ends_exact() {
        assert_eq!(mix(0x000000, 0xFFFFFF, 128), 0x808080);
        assert_eq!(mix(0x123456, 0xABCDEF, 0), 0x123456);
        assert_eq!(mix(0x123456, 0xABCDEF, 255), 0xABCDEF);
    }

    #[test]
    fn runs_are_clipped_to_the_frame() {
        let mut buf = vec![0u32; 12];
        let mut p = Pixels::new(&mut buf, 4, 3);
        p.fill_run(-5, 2, 1, 0xFF);
        p.fill_run(3, 99, 1, 0xEE);
        p.fill_run(0, 4, 7, 0xDD);
        assert_eq!(buf, [0, 0, 0, 0, 0xFF, 0xFF, 0, 0xEE, 0, 0, 0, 0]);
    }

    #[test]
    fn scaled_blocks_tile_the_device_frame() {
        let (dw, dh) = (1500usize, 9usize);
        let mut buf = vec![0u32; dw * dh];
        let mut dev = Pixels::new(&mut buf, dw, dh);
        let mut out = Scaled::new(&mut dev, 1.5);
        assert_eq!(out.size(), (1000, 6));
        for y in 1..6 {
            out.fill_run(0, 1000, y, 7);
        }
        for x in 0..1000 {
            out.put(x, 0, x as u32 + 1);
        }
        let row: Vec<u32> = buf[..dw].to_vec();
        assert!(
            row.windows(2).all(|p| p[1] == p[0] || p[1] == p[0] + 1),
            "a gap or overlap"
        );
        assert_eq!((row[0], row[dw - 1]), (1, 1000));
        assert_eq!(&buf[dw..2 * dw], &row[..], "row 0 is device rows 0 and 1");
        assert!(
            buf[2 * dw..].iter().all(|&p| p == 7),
            "rows 1 to 5 cover device rows 2 to 8"
        );
    }

    #[test]
    fn scaled_at_one_is_the_identity() {
        let mut a = vec![0u32; 12];
        let mut b = vec![0u32; 12];
        let mut plain = Pixels::new(&mut a, 4, 3);
        plain.fill_run(1, 3, 1, 0x55);
        plain.put(3, 2, 0x66);
        let mut dev = Pixels::new(&mut b, 4, 3);
        let mut out = Scaled::new(&mut dev, 1.0);
        out.fill_run(1, 3, 1, 0x55);
        out.put(3, 2, 0x66);
        assert_eq!((out.read(3, 2), out.scale()), (0x66, 1.0));
        assert_eq!(a, b);
    }

    #[test]
    fn a_scaled_sub_frame_sits_at_its_origin() {
        let mut buf = vec![0u32; 10 * 10];
        let mut dev = Pixels::new(&mut buf, 10, 10);
        let mut out = Scaled::at(&mut dev, 2.0, (3, 4), (2, 2));
        out.put(1, 1, 9);
        out.put(2, 0, 8);
        assert_eq!(out.device_origin(), (3, 4));
        let lit: Vec<usize> = buf
            .iter()
            .enumerate()
            .filter(|(_, &p)| p != 0)
            .map(|(i, _)| i)
            .collect();
        assert_eq!(
            lit,
            vec![6 * 10 + 5, 6 * 10 + 6, 7 * 10 + 5, 7 * 10 + 6],
            "one 2x2 block at (5, 6)"
        );
    }

    #[test]
    fn every_channel_value_is_fifty_five_percent_rounded_down() {
        for c in 0..=255u32 {
            assert_eq!(dim::dim(c), c * 55 / 100, "{c}");
        }
        assert_eq!(dim::dim_word(255, 100, 1), 140 << 16 | 55 << 8);
    }

    #[test]
    fn the_least_recently_used_go_first_and_the_budget_holds() {
        let mut lru: Lru<u32, u32> = Lru::new(100);
        for k in 0..5 {
            lru.insert(k, k, 20);
        }
        assert_eq!((lru.len(), lru.entry_bytes()), (5, 100));
        assert_eq!(lru.get(&0), Some(&0));
        lru.insert(5, 5, 20);
        assert_eq!(lru.get(&1), None);
        assert!(lru.get(&0).is_some() && lru.get(&5).is_some());
        for k in 6..200 {
            lru.insert(k, k, 7 + k as usize % 13);
            assert!(
                lru.entry_bytes() <= 100,
                "{} bytes after {k}",
                lru.entry_bytes()
            );
        }
        lru.insert(1000, 0, 500);
        assert_eq!((lru.len(), lru.entry_bytes()), (1, 500));
    }

    #[test]
    fn an_insert_that_replaces_gives_the_old_bytes_back() {
        let mut lru: Lru<&str, u8> = Lru::new(1 << 20);
        lru.insert("a", 1, 300);
        lru.insert("a", 2, 120);
        assert_eq!((lru.len(), lru.entry_bytes()), (1, 120));
        assert_eq!(lru.get(&"a"), Some(&2));
        let one = lru.bytes();
        assert!(one >= 120 + table_bytes(1, std::mem::size_of::<(&str, usize)>()));
    }

    #[test]
    fn emptying_frees_the_storage_and_counts_only_what_is_let_go() {
        let mut lru: Lru<u32, Arc<Vec<u8>>> = Lru::new(1 << 20);
        let kept = Arc::new(vec![0u8; 50]);
        lru.insert(1, kept.clone(), 50);
        lru.insert(2, Arc::new(vec![0u8; 70]), 70);
        let before = lru.bytes();
        let freed = lru.empty(|v| Arc::strong_count(v) == 1);
        assert_eq!(
            freed,
            before - 50,
            "the entry still held elsewhere is not counted"
        );
        assert_eq!((lru.len(), lru.bytes()), (0, 0));
        lru.insert(3, kept, 50);
        assert_eq!(lru.get(&3).map(|v| v.len()), Some(50));
    }

    #[test]
    fn table_bytes_follow_the_bucket_counts() {
        assert_eq!(table_bytes(0, 8), 0);
        assert_eq!(table_bytes(3, 8), 4 * 8 + 4 + 16);
        assert_eq!(table_bytes(7, 8), 8 * 8 + 8 + 16);
        assert_eq!(table_bytes(14, 8), 16 * 8 + 16 + 16);
        assert_eq!(table_bytes(28, 8), 32 * 8 + 32 + 16);
        let mut m: HashMap<u32, u32> = HashMap::new();
        m.insert(1, 1);
        assert_eq!(table_bytes(m.capacity(), 8), 4 * 8 + 4 + 16);
    }

    #[test]
    fn straight_bgra_unpremultiplies_cuts_out_zero_and_wraps_render_image() {
        let words = [0x0000_0000, 0x0012_3456, 0xFFAB_CDEF, 0x8040_2010];
        let bgra = to_straight_bgra(&words);
        assert_eq!(
            bgra,
            vec![0, 0, 0, 0, 0x56, 0x34, 0x12, 255, 0xEF, 0xCD, 0xAB, 255, 32, 64, 128, 128,]
        );
        let opaque = opaque_xrgb_to_bgra(&[0x0000_0000, 0x0012_3456]);
        assert_eq!(opaque, vec![0, 0, 0, 255, 0x56, 0x34, 0x12, 255]);
        let img = bgra_to_render_image(2, 2, bgra.clone());
        assert_eq!(img.as_bytes(0), Some(bgra.as_slice()));
    }

    #[test]
    fn a_rounded_rectangle_cuts_only_its_corners() {
        let (w, h, r) = (60, 40, 8);
        let rects = rounded(w, h, r);
        let covered = |x: i32, y: i32| {
            rects
                .iter()
                .any(|&(x0, y0, x1, y1)| x >= x0 && x < x1 && y >= y0 && y < y1)
        };
        assert!(
            !covered(0, 0)
                && !covered(w - 1, 0)
                && !covered(0, h - 1)
                && !covered(w - 1, h - 1)
        );
        assert!(
            covered(w / 2, 0)
                && covered(0, h / 2)
                && covered(w - 1, h / 2)
                && covered(w / 2, h - 1)
        );
        for y in 0..h {
            for x in 0..w {
                assert_eq!(covered(x, y), inside_rounded(x, y, w, h, r), "({x}, {y})");
            }
        }
        assert!(rects.iter().any(|&(x0, _, x1, _)| x0 == 0 && x1 == w));
        assert!(rects.len() < 2 * r as usize + 2);
        assert_eq!(rounded(10, 5, 0), vec![(0, 0, 10, 5)]);
    }
}
