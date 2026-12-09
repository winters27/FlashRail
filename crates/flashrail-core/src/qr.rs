//! Reading a QR code off a picture, including light-on-dark and 2x upscaled
//! passes for dense or dark-mode screens.

const MOST_BYTES: usize = 4 * 1024;

pub fn decode_bgra(pixels: &[u8], width: i32, height: i32) -> Result<Vec<String>, String> {
    let (w, h) = usable(pixels, width, height)?;
    let mut luma = Vec::with_capacity(w * h);
    for px in pixels[..w * h * 4].chunks_exact(4) {
        let (b, g, r) = (f32::from(px[0]), f32::from(px[1]), f32::from(px[2]));
        luma.push((0.114 * b + 0.587 * g + 0.299 * r) as u8);
    }
    Ok(decode_luma_passes(&luma, w, h))
}

pub fn decode_codes(img: &image::RgbaImage) -> Vec<String> {
    let (w, h) = (img.width() as usize, img.height() as usize);
    if w == 0 || h == 0 {
        return Vec::new();
    }
    let luma: Vec<u8> = img
        .pixels()
        .map(|p| (0.299 * f32::from(p[0]) + 0.587 * f32::from(p[1]) + 0.114 * f32::from(p[2])) as u8)
        .collect();
    decode_luma_passes(&luma, w, h)
}

fn decode_luma_passes(luma: &[u8], w: usize, h: usize) -> Vec<String> {
    let found = detect(luma, w, h);
    if !found.is_empty() {
        return found;
    }
    let inv = inverted(luma);
    let found = detect(&inv, w, h);
    if !found.is_empty() {
        return found;
    }
    if w.min(h) < 400 {
        let big = upscale_2x(luma, w, h);
        let big_inv = inverted(&big);
        let found = detect(&big_inv, w * 2, h * 2);
        if !found.is_empty() {
            return found;
        }
        let found = detect(&big, w * 2, h * 2);
        if !found.is_empty() {
            return found;
        }
    }
    Vec::new()
}

fn detect(luma: &[u8], w: usize, h: usize) -> Vec<String> {
    let mut prepared =
        rqrr::PreparedImage::prepare_from_greyscale(w, h, |x, y| luma[y * w + x]);
    let mut found = Vec::new();
    for grid in prepared.detect_grids() {
        if let Ok((_, content)) = grid.decode() {
            let content: String = content.chars().take(MOST_BYTES).collect();
            if !content.is_empty() && !found.contains(&content) {
                found.push(content);
            }
        }
    }
    found
}

fn inverted(luma: &[u8]) -> Vec<u8> {
    luma.iter().map(|&v| 255 - v).collect()
}

fn upscale_2x(luma: &[u8], w: usize, h: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        let row = &luma[y * w..(y + 1) * w];
        for _ in 0..2 {
            for &px in row {
                out.push(px);
                out.push(px);
            }
        }
    }
    out
}

fn usable(pixels: &[u8], width: i32, height: i32) -> Result<(usize, usize), String> {
    if width <= 0 || height <= 0 {
        return Err("that picture has no size".to_string());
    }
    let (w, h) = (width as usize, height as usize);
    let wanted = w
        .checked_mul(h)
        .and_then(|count| count.checked_mul(4))
        .ok_or_else(|| "that picture is too large to read".to_string())?;
    if pixels.len() < wanted {
        return Err("that picture is smaller than it says it is".to_string());
    }
    Ok((w, h))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CODE: &[&str] = &[
        "#######...##.##...#######",
        "#.....#.#..#..#...#.....#",
        "#.###.#.###.#.###.#.###.#",
        "#.###.#.#.####....#.###.#",
        "#.###.#..#.#..#.#.#.###.#",
        "#.....#..#..##....#.....#",
        "#######.#.#.#.#.#.#######",
        "........#.#....##........",
        "#.....#.#.#####..##..###.",
        "#...#..##..#...#...#####.",
        "#.....#...#.##.##..###.##",
        "####......##..#..##..#..#",
        "....#######.#.#.#.#.....#",
        "#.#.#.....#..#.##..#...#.",
        "#.#..#############.###.##",
        "#..##..##.##..##..##.##.#",
        "#.#.#.#...###########.#..",
        "........##..#..##...#....",
        "#######..######.#.#.#...#",
        "#.....#.....#.###...#...#",
        "#.###.#...#.#########.#..",
        "#.###.#..#..#....##....##",
        "#.###.#..##.#...#....##.#",
        "#.....#.....#...##.##...#",
        "#######.##.#...####..#..#",
    ];

    const PAYLOAD: &str = "https://sill.winters.app";

    fn picture(modules: &[&str], scale: usize, quiet: usize) -> (Vec<u8>, i32, i32) {
        let side = modules.len();
        let pixels_side = (side + quiet * 2) * scale;
        let mut out = vec![255u8; pixels_side * pixels_side * 4];

        for (row, line) in modules.iter().enumerate() {
            for (column, module) in line.chars().enumerate() {
                if module != '#' {
                    continue;
                }
                for y in 0..scale {
                    for x in 0..scale {
                        let px = (quiet + column) * scale + x;
                        let py = (quiet + row) * scale + y;
                        let at = (py * pixels_side + px) * 4;
                        out[at] = 0;
                        out[at + 1] = 0;
                        out[at + 2] = 0;
                        out[at + 3] = 255;
                    }
                }
            }
        }

        (out, pixels_side as i32, pixels_side as i32)
    }

    #[test]
    fn a_known_code_decodes() {
        let (pixels, width, height) = picture(CODE, 4, 4);
        let found = decode_bgra(&pixels, width, height).expect("reads the picture");
        assert_eq!(found, vec![PAYLOAD.to_string()]);
    }

    #[test]
    fn a_bigger_drawing_of_the_same_code_reads_the_same() {
        let (pixels, width, height) = picture(CODE, 9, 6);
        let found = decode_bgra(&pixels, width, height).expect("reads the picture");
        assert_eq!(found, vec![PAYLOAD.to_string()]);
    }

    #[test]
    fn dark_mode_inverted_and_tiny_qr_codes_decode() {
        let (mut dark, width, height) = picture(CODE, 4, 4);
        for px in dark.chunks_exact_mut(4) {
            for c in 0..3 {
                px[c] = 255 - px[c];
            }
        }
        assert_eq!(
            decode_bgra(&dark, width, height).expect("inverted reads"),
            vec![PAYLOAD.to_string()]
        );

        let (tiny, tw, th) = picture(CODE, 1, 4);
        assert_eq!(
            decode_bgra(&tiny, tw, th).expect("1px modules upscale cleanly"),
            vec![PAYLOAD.to_string()]
        );
    }

    #[test]
    fn a_picture_with_no_code_says_so() {
        let blank = vec![255u8; 64 * 64 * 4];
        assert_eq!(decode_bgra(&blank, 64, 64), Ok(Vec::new()));

        let mut stripes = vec![255u8; 64 * 64 * 4];
        for (at, byte) in stripes.iter_mut().enumerate() {
            if (at / 4 / 64) % 2 == 0 {
                *byte = 0;
            }
        }
        assert_eq!(decode_bgra(&stripes, 64, 64), Ok(Vec::new()));
    }

    #[test]
    fn a_picture_smaller_than_it_claims_is_refused() {
        let small = vec![255u8; 10 * 10 * 4];
        assert!(decode_bgra(&small, 100, 100).is_err());
        assert!(decode_bgra(&small, 0, 10).is_err());
        assert!(decode_bgra(&small, 10, -1).is_err());
        assert!(decode_bgra(&small, i32::MAX, i32::MAX).is_err());
    }
}
