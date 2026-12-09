//! The editor's framebuffer: 0x00RRGGBB words, one row after the other with
//! the row length equal to the width, the whole buffer drawn every frame.
//! Showing it is the host's job; this only holds the pixels and counts the
//! frames that were finished.

use std::num::NonZeroU32;
use std::ops::{Deref, DerefMut};

#[derive(Debug, Default)]
pub struct Frame {
    px: Vec<u32>,
    w: u32,
    h: u32,
    presented: u64,
}

impl Frame {
    pub fn new() -> Frame {
        Frame::default()
    }

    /// Make the buffer `w` by `h`. What it held is only kept where it still
    /// fits the new size; every frame draws all of it.
    pub fn resize(&mut self, w: NonZeroU32, h: NonZeroU32) {
        if (self.w, self.h) == (w.get(), h.get()) {
            return;
        }
        self.w = w.get();
        self.h = h.get();
        self.px.resize(self.w as usize * self.h as usize, 0);
    }

    /// The pixels to draw into, until the frame is presented.
    pub fn buffer_mut(&mut self) -> Buffer<'_> {
        Buffer { frame: self }
    }

    pub fn size(&self) -> (u32, u32) {
        (self.w, self.h)
    }

    /// The last finished frame, row after row.
    pub fn pixels(&self) -> &[u32] {
        &self.px
    }

    /// How many frames were finished (`Buffer::present`), for a host to see
    /// that there is a new one to show.
    pub fn presented(&self) -> u64 {
        self.presented
    }
}

/// The frame's pixels while it is drawn; `present` finishes it.
pub struct Buffer<'a> {
    frame: &'a mut Frame,
}

impl Buffer<'_> {
    /// The frame is finished: the host shows it.
    pub fn present(self) {
        self.frame.presented += 1;
    }
}

impl Deref for Buffer<'_> {
    type Target = [u32];

    fn deref(&self) -> &[u32] {
        &self.frame.px
    }
}

impl DerefMut for Buffer<'_> {
    fn deref_mut(&mut self) -> &mut [u32] {
        &mut self.frame.px
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nz(v: u32) -> NonZeroU32 {
        NonZeroU32::new(v).unwrap()
    }

    #[test]
    fn a_frame_is_as_big_as_it_was_asked_and_counts_what_is_presented() {
        let mut f = Frame::new();
        assert_eq!((f.size(), f.presented()), ((0, 0), 0));
        f.resize(nz(4), nz(3));
        assert_eq!(f.pixels().len(), 12);
        let mut out = f.buffer_mut();
        out[5] = 0x00_12_34_56;
        assert_eq!(out.len(), 12);
        out.present();
        assert_eq!(f.presented(), 1);
        assert_eq!(f.pixels()[5], 0x00_12_34_56);
        f.resize(nz(2), nz(2));
        assert_eq!((f.size(), f.pixels().len()), ((2, 2), 4));
    }

    #[test]
    fn a_resize_to_the_same_size_keeps_the_pixels() {
        let mut f = Frame::new();
        f.resize(nz(2), nz(2));
        f.buffer_mut()[3] = 7;
        f.resize(nz(2), nz(2));
        assert_eq!(f.pixels()[3], 7);
    }
}
