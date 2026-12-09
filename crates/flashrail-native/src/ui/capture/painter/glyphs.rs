//! Terminal step 5x7 bitmap digits, solid discs, and Noto Sans annotation text.

use std::cell::RefCell;

use flashrail_core::markup::text::{
    layout_locked, layout_uncached, GlyphCache, TextBlock, TextRect,
};
use flashrail_core::markup::Rgba as CoreRgba;

use super::{blend, rgba_arr, Surface};

pub const DIGIT_W: i32 = 5;

const DIGIT_ART: [&str; 10] = [
    ".###. #...# #..## #.#.# ##..# #...# .###.",
    "..#.. .##.. ..#.. ..#.. ..#.. ..#.. .###.",
    ".###. #...# ....# ...#. ..#.. .#... #####",
    "####. ....# ....# .###. ....# ....# ####.",
    "...#. ..##. .#.#. #..#. ##### ...#. ...#.",
    "##### #.... ####. ....# ....# #...# .###.",
    "..##. .#... #.... ####. #...# #...# .###.",
    "##### ....# ...#. ..#.. .#... .#... .#...",
    ".###. #...# #...# .###. #...# #...# .###.",
    ".###. #...# #...# .#### ....# ...#. .##..",
];

const fn decode(picture: &str) -> [u8; 7] {
    let bytes = picture.as_bytes();
    let mut rows = [0u8; 7];
    let mut row = 0;
    while row < 7 {
        let mut col = 0;
        while col < 5 {
            if bytes[row * 6 + col] == b'#' {
                rows[row] |= 0b1_0000 >> col;
            }
            col += 1;
        }
        row += 1;
    }
    rows
}

const fn decode_all() -> [[u8; 7]; 10] {
    let mut table = [[0u8; 7]; 10];
    let mut i = 0;
    while i < 10 {
        table[i] = decode(DIGIT_ART[i]);
        i += 1;
    }
    table
}

const DIGITS: [[u8; 7]; 10] = decode_all();

pub(super) fn layout_text(text: &str, px: f32) -> TextBlock {
    thread_local! {
        static MARKUP_GLYPHS: RefCell<GlyphCache> = RefCell::new(GlyphCache::new());
    }
    MARKUP_GLYPHS.with(|cell| match cell.try_borrow_mut() {
        Ok(mut cache) => layout_locked(&mut cache, text, px),
        Err(_) => layout_uncached(text, px),
    })
}

pub fn draw_number<S: Surface>(s: &mut S, x: i32, y: i32, scale: i32, n: u32, color: CoreRgba) {
    let rgba = rgba_arr(color);
    let advance = (DIGIT_W + 1) * scale;
    for (i, d) in n.min(999).to_string().bytes().enumerate() {
        let left = x + i as i32 * advance;
        for (row, bits) in DIGITS[usize::from(d - b'0')].iter().enumerate() {
            let top = y + row as i32 * scale;
            for col in (0..DIGIT_W).filter(|col| bits & (0b10000 >> col) != 0) {
                fill_square(s, left + col * scale, top, scale, rgba);
            }
        }
    }
}

pub fn fill_disc<S: Surface>(s: &mut S, cx: i32, cy: i32, r: i32, color: CoreRgba) {
    if r <= 0 {
        return;
    }
    let rgba = rgba_arr(color);
    for dy in -r..=r {
        let reach = int_sqrt(r * r - dy * dy);
        for dx in -reach..=reach {
            blend(s, cx + dx, cy + dy, rgba);
        }
    }
}

fn int_sqrt(v: i32) -> i32 {
    let mut w = (v as f64).sqrt() as i32;
    while w * w > v {
        w -= 1;
    }
    while (w + 1) * (w + 1) <= v {
        w += 1;
    }
    w
}

fn fill_square<S: Surface>(s: &mut S, x: i32, y: i32, size: i32, rgba: [u8; 4]) {
    for py in y..y + size {
        for px in x..x + size {
            blend(s, px, py, rgba);
        }
    }
}

pub fn draw_unicode_text<S: Surface>(
    s: &mut S,
    x: f32,
    y: f32,
    px: f32,
    text: &str,
    color: CoreRgba,
) {
    if text.is_empty() {
        return;
    }
    let block = layout_text(text, px);
    blit_text_block(s, x.round() as i32, y.round() as i32, &block, color);
}

pub fn blit_text_block<S: Surface>(
    s: &mut S,
    ox: i32,
    oy: i32,
    block: &TextBlock,
    color: CoreRgba,
) {
    let [r, g, b, alpha] = rgba_arr(color);
    if alpha == 0 {
        return;
    }
    let on_surface = TextRect::new(-ox as f32, -oy as f32, s.width() as f32, s.height() as f32);
    for glyph in block.visible_glyphs(on_surface) {
        if glyph.w == 0 {
            continue;
        }
        let rows = glyph.coverage.chunks_exact(glyph.w).take(glyph.h);
        for (row, line) in rows.enumerate() {
            let y = oy + glyph.y + row as i32;
            for (col, &cover) in line.iter().enumerate().filter(|(_, c)| **c != 0) {
                let a = ((alpha as u32 * cover as u32 + 127) / 255) as u8;
                blend(s, ox + glyph.x + col as i32, y, [r, g, b, a]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use flashrail_core::markup::Rgba as K;

    use super::*;
    use crate::ui::capture::painter::U32Surface;

    fn frame(w: i32, h: i32) -> Vec<u32> {
        vec![0; (w * h) as usize]
    }

    #[test]
    fn the_digits_keep_their_shipped_rows() {
        let hash = DIGITS
            .iter()
            .flatten()
            .fold(0xcbf2_9ce4_8422_2325u64, |h, &b| {
                (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
            });
        assert_eq!(
            DIGITS[0],
            [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110]
        );
        assert_eq!(hash, 0xcb99_f42c_490c_5f2a, "a digit's pixels moved");
    }

    #[test]
    fn numbers_place_each_digit_one_cell_apart_and_stop_at_999() {
        let mut px = frame(20, 8);
        draw_number(&mut U32Surface::new(&mut px, 20, 8), 0, 0, 1, 11, K::WHITE);
        let row3: Vec<usize> = (0..20).filter(|&x| px[3 * 20 + x] != 0).collect();
        assert_eq!(row3, vec![2, 2 + (DIGIT_W as usize + 1)]);
        let (mut a, mut b) = (frame(80, 20), frame(80, 20));
        draw_number(
            &mut U32Surface::new(&mut a, 80, 20),
            1,
            2,
            2,
            12_345,
            K::WHITE,
        );
        draw_number(&mut U32Surface::new(&mut b, 80, 20), 1, 2, 2, 999, K::WHITE);
        assert_eq!(a, b);
        assert!(a.iter().any(|&p| p != 0));
    }

    #[test]
    fn a_disc_covers_exactly_the_pixels_within_its_radius() {
        let mut px = frame(21, 21);
        fill_disc(&mut U32Surface::new(&mut px, 21, 21), 10, 10, 6, K::WHITE);
        for y in 0..21i32 {
            for x in 0..21i32 {
                let inside = (x - 10).pow(2) + (y - 10).pow(2) <= 36;
                assert_eq!(px[(y * 21 + x) as usize] != 0, inside, "({x}, {y})");
            }
        }
        let mut none = frame(3, 3);
        fill_disc(&mut U32Surface::new(&mut none, 3, 3), 1, 1, 0, K::WHITE);
        assert!(none.iter().all(|&p| p == 0));
    }

    #[test]
    fn typed_text_draws_scripts_beyond_ascii() {
        for sample in ["Grüße", "Привет", "50 % ± ½"] {
            let mut px = frame(400, 120);
            draw_unicode_text(
                &mut U32Surface::new(&mut px, 400, 120),
                10.0,
                10.0,
                32.0,
                sample,
                K::WHITE,
            );
            assert!(px.iter().any(|&p| p != 0), "nothing drawn for {sample}");
        }
    }

    #[test]
    fn typed_text_has_soft_edges() {
        let mut px = frame(300, 100);
        draw_unicode_text(
            &mut U32Surface::new(&mut px, 300, 100),
            10.0,
            10.0,
            48.0,
            "Sé",
            K::WHITE,
        );
        let in_between = px.iter().filter(|&&p| p != 0 && p != 0x00FF_FFFF).count();
        assert!(in_between > 0, "every pixel was either fully on or off");
    }

    #[test]
    fn typed_text_off_the_surface_is_skipped_and_text_across_its_edge_is_cut() {
        let mut px = frame(64, 64);
        for at in [-500.0, 500.0] {
            draw_unicode_text(
                &mut U32Surface::new(&mut px, 64, 64),
                at,
                at,
                32.0,
                "clipped",
                K::WHITE,
            );
        }
        assert!(px.iter().all(|&p| p == 0), "text far outside left a mark");
        draw_unicode_text(
            &mut U32Surface::new(&mut px, 64, 64),
            -10.0,
            20.0,
            32.0,
            "clipped",
            K::WHITE,
        );
        assert!(px.iter().any(|&p| p != 0), "the part inside was not drawn");
    }
}
