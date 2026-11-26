//! Spectral's grain: one tile of fine noise, made once per display scale and repeated under the
//! launcher's words (SECTION-CE 5.1).
//!
//! The tile is 128 device pixels square, each pixel white or black at an alpha of at most
//! [`PEAK`] (`--grain-peak`), about 0.005 on average, from a fixed seed, so every summon draws the
//! same grain. It is made at the first frame drawn in Spectral with effects on, kept while that
//! holds at that scale, and let go when the theme or the effects change or memory runs low.
//! Nothing about it moves: no frame is drawn for it.

/// The tile's side, in device pixels.
pub const TILE: u32 = 128;

/// The strongest any pixel of the grain is drawn, either way (`--grain-peak`): at most three
/// levels of eight bits over Spectral's surface, about one on average, so the launcher's
/// grain is not seen at a normal viewing distance and only shows in a close crop (Brandon,
/// 2026-11-25, on 0.05: "way too much").
pub const PEAK: f32 = 0.012;

/// The tile's pixels, straight RGBA: noise roughly normal, each pixel white where it is above
/// nothing and black where below, at `|n|` of [`PEAK`], `n` a sum of three uniforms halved and
/// held inside one.
pub fn pixels() -> Vec<u8> {
    let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut uniform = || {
        // xorshift64*: fixed, fast, and the same tile on every machine.
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        let bits = state.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 40;
        bits as f32 / (1u64 << 24) as f32 * 2.0 - 1.0
    };
    let mut out = Vec::with_capacity((TILE * TILE * 4) as usize);
    for _ in 0..TILE * TILE {
        let n = ((uniform() + uniform() + uniform()) / 2.0).clamp(-1.0, 1.0);
        let value = if n >= 0.0 { 255 } else { 0 };
        let alpha = (n.abs() * PEAK * 255.0).round() as u8;
        out.extend_from_slice(&[value, value, value, alpha]);
    }
    out
}

/// The tile as a PNG, for GPUI's image cache.
pub fn png() -> Option<Vec<u8>> {
    let mut pixmap = tiny_skia::Pixmap::new(TILE, TILE)?;
    // tiny-skia holds premultiplied pixels and writes them back straight.
    for (into, from) in pixmap.data_mut().chunks_mut(4).zip(pixels().chunks(4)) {
        let alpha = from[3];
        let value = if from[0] == 255 { alpha } else { 0 };
        into.copy_from_slice(&[value, value, value, alpha]);
    }
    pixmap.encode_png().ok()
}

/// Where each copy of a tile `tile` logical pixels square goes to cover `width` by `height`: its
/// left and top, row by row.
pub fn placed(width: f32, height: f32, tile: f32) -> Vec<(f32, f32)> {
    if tile <= 0.0 || width <= 0.0 || height <= 0.0 {
        return Vec::new();
    }
    let across = (width / tile).ceil() as usize;
    let down = (height / tile).ceil() as usize;
    (0..down)
        .flat_map(|row| (0..across).map(move |column| (column as f32 * tile, row as f32 * tile)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tile is the same every time, never stronger than its peak either way, about 0.02 on
    /// average, and both white and black; it covers a 750 by 475 window in 24 copies at 100 %.
    #[test]
    fn the_grain_is_one_fixed_faint_tile() {
        let tile = pixels();
        assert_eq!(tile, pixels(), "the tile changed between two makings");
        assert_eq!(tile.len(), (TILE * TILE * 4) as usize);
        let alphas: Vec<f32> = tile.chunks(4).map(|p| f32::from(p[3]) / 255.0).collect();
        let peak = alphas.iter().copied().fold(0.0, f32::max);
        let mean = alphas.iter().sum::<f32>() / alphas.len() as f32;
        assert!(peak <= PEAK + 0.5 / 255.0, "peak {peak}");
        assert!((0.003..=0.007).contains(&mean), "mean {mean}");
        let white = tile.chunks(4).filter(|p| p[0] == 255 && p[3] > 0).count();
        let black = tile.chunks(4).filter(|p| p[0] == 0 && p[3] > 0).count();
        assert!(
            white > 4_000 && black > 4_000,
            "white {white}, black {black}"
        );
        assert_eq!(placed(750.0, 475.0, 128.0).len(), 24);
        assert_eq!(placed(750.0, 475.0, 128.0 / 1.5).len(), 9 * 6);
        assert!(png().is_some());
    }
}
