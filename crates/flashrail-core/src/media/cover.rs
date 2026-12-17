//! The cover of what is playing: a small square cut from the picture the player hands over, and
//! the colour it reads as. Read once for a track, not once a reading.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A cover's side in pixels: the widget draws it 40 points across, sharp up to 250%.
pub const SIDE: u32 = 100;

/// How long after a track first shows its picture is read again: a player often names the next
/// track before it hands over its cover, and until then gives the last one's.
pub const SETTLES: Duration = Duration::from_secs(4);

/// A cover, ready to draw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cover {
    /// [`SIDE`] squared pixels, blue first, opaque.
    pub bgra: Vec<u8>,
    /// Its most telling colour, red first; a grey for a picture without one.
    pub tone: [u8; 3],
}

impl Cover {
    /// The middle square of the picture `bytes` holds, whatever its format.
    pub fn from_picture(bytes: &[u8]) -> Option<Self> {
        let picture = image::load_from_memory(bytes).ok()?;
        let side = picture.width().min(picture.height());
        if side == 0 {
            return None;
        }
        let (left, top) = (
            (picture.width() - side) / 2,
            (picture.height() - side) / 2,
        );
        let square = picture
            .crop_imm(left, top, side, side)
            .thumbnail_exact(SIDE, SIDE)
            .to_rgb8();
        let tone = tone_of(square.pixels().map(|pixel| pixel.0));
        let bgra = square
            .pixels()
            .flat_map(|pixel| {
                let [red, green, blue] = pixel.0;
                [blue, green, red, 255]
            })
            .collect();
        Some(Self { bgra, tone })
    }

    /// An application icon (`bytes` as PNG or similar), resized to [`SIDE`] with straight alpha
    /// preserved so transparent icon silhouettes and corner badges composite cleanly.
    pub fn from_icon(bytes: &[u8]) -> Option<Self> {
        let picture = image::load_from_memory(bytes).ok()?;
        if picture.width() == 0 || picture.height() == 0 {
            return None;
        }
        let rgba = picture
            .resize_exact(SIDE, SIDE, image::imageops::FilterType::Lanczos3)
            .to_rgba8();
        let tone = tone_of(
            rgba.pixels()
                .filter(|pixel| pixel.0[3] >= 64)
                .map(|pixel| [pixel.0[0], pixel.0[1], pixel.0[2]]),
        );
        let bgra = rgba
            .pixels()
            .flat_map(|pixel| {
                let [red, green, blue, alpha] = pixel.0;
                [blue, green, red, alpha]
            })
            .collect();
        Some(Self { bgra, tone })
    }
}

/// The colour `pixels` read as: the mean of them all, each counted by how vivid it is, so a small
/// bright figure outweighs a large dull ground.
fn tone_of(pixels: impl Iterator<Item = [u8; 3]>) -> [u8; 3] {
    let mut sum = [0.0f64; 3];
    let mut whole = 0.0;
    for pixel in pixels {
        let most = f64::from(*pixel.iter().max().unwrap_or(&0));
        let least = f64::from(*pixel.iter().min().unwrap_or(&0));
        let vivid = (most - least) / 255.0;
        let weight = 0.002 + vivid * vivid;
        for (total, channel) in sum.iter_mut().zip(pixel) {
            *total += f64::from(channel) * weight;
        }
        whole += weight;
    }
    if whole == 0.0 {
        return [128; 3];
    }
    sum.map(|total| (total / whole).round() as u8)
}

struct Kept {
    track: String,
    since: Instant,
    /// The picture as the player gave it, to know it again without decoding it.
    picture: Option<Vec<u8>>,
    cover: Option<Arc<Cover>>,
}

/// The cover of the track last read, plus per-executable extracted app icons.
#[derive(Default)]
pub struct Covers {
    kept: Mutex<Option<Kept>>,
    /// Extracted app icons keyed by lowercase executable path (cached at most once per app,
    /// bounded to keep idle and active memory tiny).
    app_icons: Mutex<HashMap<String, Option<Arc<Cover>>>>,
}

/// Most distinct app icons kept in memory before recycling the small cache.
const MAX_APP_ICONS: usize = 32;

impl Covers {
    /// The cover of `track`, `picture` read for it unless the one kept is settled. The same
    /// picture read twice is the same [`Arc`].
    pub fn of(
        &self,
        track: &str,
        now: Instant,
        picture: impl FnOnce() -> Option<Vec<u8>>,
    ) -> Option<Arc<Cover>> {
        let mut kept = self.kept.lock().unwrap_or_else(|p| p.into_inner());
        let since = match kept.as_ref().filter(|kept| kept.track == track) {
            Some(kept) if now.duration_since(kept.since) >= SETTLES => return kept.cover.clone(),
            Some(kept) => kept.since,
            None => now,
        };
        let picture = picture();
        let cover = match kept.take() {
            Some(before) if before.picture == picture => before.cover,
            _ => picture.as_deref().and_then(Cover::from_picture).map(Arc::new),
        };
        *kept = Some(Kept {
            track: track.to_string(),
            since,
            picture,
            cover: cover.clone(),
        });
        cover
    }

    /// The extracted application icon for `exe_path`, cached at most once per path
    /// (including misses) with no lock held during extraction.
    pub fn app_icon(
        &self,
        exe_path: &str,
        extract: impl FnOnce() -> Option<Vec<u8>>,
    ) -> Option<Arc<Cover>> {
        let key = exe_path.trim().to_ascii_lowercase();
        if key.is_empty() {
            return None;
        }
        {
            let cache = self.app_icons.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(found) = cache.get(&key) {
                return found.clone();
            }
        }
        let icon = extract().as_deref().and_then(Cover::from_icon).map(Arc::new);
        let mut cache = self.app_icons.lock().unwrap_or_else(|p| p.into_inner());
        if cache.len() >= MAX_APP_ICONS {
            cache.clear();
        }
        cache.insert(key, icon.clone());
        icon
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn picture(width: u32, height: u32, at: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
        let drawn = image::RgbImage::from_fn(width, height, |x, y| image::Rgb(at(x, y)));
        let mut png = std::io::Cursor::new(Vec::new());
        drawn
            .write_to(&mut png, image::ImageFormat::Png)
            .expect("a picture");
        png.into_inner()
    }

    #[test]
    fn a_wide_picture_is_cut_to_its_middle_square() {
        let wide = picture(300, 100, |x, _| {
            if (100..200).contains(&x) {
                [200, 40, 40]
            } else {
                [0, 0, 255]
            }
        });
        let cover = Cover::from_picture(&wide).expect("a cover");
        assert_eq!(cover.bgra.len(), (SIDE * SIDE * 4) as usize);
        let middle = ((SIDE / 2 * SIDE + SIDE / 2) * 4) as usize;
        assert_eq!(cover.bgra[middle..middle + 4], [40, 40, 200, 255], "blue first");
        assert_eq!(cover.tone, [200, 40, 40], "nothing of the sides is left");
    }

    #[test]
    fn a_small_vivid_figure_outweighs_a_dull_ground() {
        let lit = picture(100, 100, |x, y| {
            if x < 30 && y < 30 {
                [240, 120, 20]
            } else {
                [30, 30, 32]
            }
        });
        let [red, green, blue] = Cover::from_picture(&lit).expect("a cover").tone;
        assert!(red > 200 && green < 150 && blue < 60, "{red} {green} {blue}");
    }

    #[test]
    fn what_is_not_a_picture_is_no_cover() {
        assert_eq!(Cover::from_picture(b"not a picture"), None);
    }

    #[test]
    fn a_tracks_picture_is_read_until_it_settles_and_then_kept() {
        let covers = Covers::default();
        let start = Instant::now();
        let reads = Cell::new(0);
        let red = picture(8, 8, |_, _| [200, 0, 0]);
        let blue = picture(8, 8, |_, _| [0, 0, 200]);
        let read = |bytes: &[u8]| {
            reads.set(reads.get() + 1);
            Some(bytes.to_vec())
        };
        let first = covers.of("one", start, || read(&red)).expect("a cover");
        let soon = start + Duration::from_secs(1);
        let again = covers.of("one", soon, || read(&red)).expect("a cover");
        assert!(Arc::ptr_eq(&first, &again), "the same picture is the same cover");
        let late = covers.of("two", soon, || read(&red)).expect("the last one's");
        assert!(Arc::ptr_eq(&first, &late));
        let own = covers
            .of("two", soon + Duration::from_secs(1), || read(&blue))
            .expect("its own");
        assert_eq!(own.tone, [0, 0, 200], "its cover came after its name");
        assert_eq!(reads.get(), 4);
        let settled = soon + SETTLES;
        assert!(covers.of("two", settled, || read(&red)).is_some());
        assert_eq!(reads.get(), 4, "a settled cover is not read again");
        assert_eq!(covers.of("three", settled, || None), None);
    }

    #[test]
    fn from_icon_preserves_alpha_and_ignores_transparent_border_for_tone() {
        let drawn = image::RgbaImage::from_fn(32, 32, |x, y| {
            if (8..24).contains(&x) && (8..24).contains(&y) {
                image::Rgba([30, 210, 90, 255])
            } else {
                image::Rgba([0, 0, 0, 0])
            }
        });
        let mut png = std::io::Cursor::new(Vec::new());
        drawn
            .write_to(&mut png, image::ImageFormat::Png)
            .expect("an icon png");
        let icon = Cover::from_icon(&png.into_inner()).expect("icon cover");
        assert_eq!(icon.bgra.len(), (SIDE * SIDE * 4) as usize);
        assert_eq!(icon.bgra[3], 0, "transparent corner preserves zero alpha");
        let mid = ((SIDE / 2 * SIDE + SIDE / 2) * 4) as usize;
        assert_eq!(icon.bgra[mid + 3], 255, "opaque center stays opaque");
        let [r, g, b] = icon.tone;
        assert!(g > 180 && r < 60 && b < 120, "tone comes from visible pixels: {r} {g} {b}");
    }

    #[test]
    fn app_icon_is_extracted_at_most_once_per_path_case_insensitively() {
        let covers = Covers::default();
        let calls = Cell::new(0);
        let green = picture(16, 16, |_, _| [30, 210, 90]);
        let first = covers
            .app_icon(r"C:\Apps\StreamNook.exe", || {
                calls.set(calls.get() + 1);
                Some(green.clone())
            })
            .expect("first icon");
        let second = covers
            .app_icon(r"c:\apps\streamnook.exe", || {
                calls.set(calls.get() + 1);
                Some(green.clone())
            })
            .expect("cached icon");
        assert_eq!(calls.get(), 1);
        assert!(Arc::ptr_eq(&first, &second));
        assert!(covers
            .app_icon(r"C:\Apps\Missing.exe", || {
                calls.set(calls.get() + 1);
                None
            })
            .is_none());
        assert!(covers
            .app_icon(r"C:\Apps\Missing.exe", || {
                calls.set(calls.get() + 1);
                Some(green)
            })
            .is_none());
        assert_eq!(calls.get(), 2, "misses are cached too");
    }
}
