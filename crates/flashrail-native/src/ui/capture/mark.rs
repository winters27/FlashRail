//! The warning and notice exclamation mark drawn on toasts and banners.

use crate::ui::capture::backdrop::look::{
    icon,
    paint::{self as lp, Mask, Rgba, Sprite},
    strip,
};
use crate::ui::capture::pixels::PixelWriter;

fn paint_mask(out: &mut dyn PixelWriter, m: &Mask, x: i32, y: i32, color: u32) {
    let mut sp = Sprite::new_like(m, 0, 0);
    sp.paint(m, &move |_, _| Rgba::hex(color));
    lp::blit(out, &sp, x, y, 1.0);
}

/// A `size` px "!" mark: a triangle (`warn`) or a disc, in `color`.
pub fn mark(out: &mut dyn PixelWriter, x: i32, y: i32, size: usize, warn: bool, color: u32) {
    let (s, k) = (size as f32, out.scale());
    let mut m = Mask::new_at(size, size, k);
    if warn {
        let (mw, mh) = (m.w, m.h);
        for py in 0..mh {
            for px in 0..mw {
                let mut n = 0;
                for sy in 0..4 {
                    for sx in 0..4 {
                        let (fx, fy) = (
                            (px as f32 + (sx as f32 + 0.5) / 4.0) / k,
                            (py as f32 + (sy as f32 + 0.5) / 4.0) / k,
                        );
                        let half = (fy - 0.5) / (s - 1.0) * (s / 2.0);
                        if fy >= 0.5 && fy <= s - 0.5 && (fx - s / 2.0).abs() <= half {
                            n += 1;
                        }
                    }
                }
                m.a[py * mw + px] = n as f32 / 16.0;
            }
        }
    } else {
        icon::disc(&mut m, s / 2.0, s / 2.0, s / 2.0);
    }
    paint_mask(out, &m, x, y, color);
    let mut bang = Mask::new_at(size, size, k);
    let top = if warn { s * 0.36 } else { s * 0.25 };
    strip::stroke(&mut bang, (s / 2.0, top), (s / 2.0, s * 0.6), 1.5);
    icon::disc(&mut bang, s / 2.0, s * 0.77, 0.95);
    paint_mask(out, &bang, x, y, 0x101012);
}
