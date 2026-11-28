//! The images a row's icon slot draws: file icons the brain extracted, and Flashrail's marks.
//!
//! A file icon is asked for once per path and kept, at most [`KEPT`] of them, the oldest
//! forgotten first, its texture let go from every window's atlas; what the brain already holds
//! is kept the moment its row is first drawn, until an answer lands the slot is empty, and a
//! path with no icon draws the lettered tile. Each picture is decoded here as it is made, so
//! the frame that asks for it draws it. A failed ask is not kept: the row is lettered until the
//! list next changes, and asked again then. A mark is Phosphor's
//! path data made into a small SVG, drawn by GPUI's own image element.
//!
//! The brain extracts a file icon larger than any slot draws it (64 pixels). GPUI samples an
//! image bilinearly with no smaller copies to fall back on, so a picture drawn at a third of its
//! size skips pixels and its edges break up. Each slot size is drawn from a picture made here at
//! that slot's size in device pixels with a Lanczos filter, so the GPU draws it pixel for pixel.
//! An area average was tried first and drew as soft as before: Lanczos keeps an icon's edges.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use gpui_kit::{Image, ImageFormat, RenderImage, SvgRenderer};

/// How many file icons are kept.
pub const KEPT: usize = 400;

/// What the kept file icons may hold between them (see [`Icons::file_bytes`]): the oldest are
/// forgotten past this as they are past [`KEPT`], so 400 large icons do not hold what 400 small
/// ones would.
pub const KEPT_BYTES: usize = 32 * 1024 * 1024;

/// What the cache holds for a path.
#[derive(Clone)]
pub enum Held {
    /// Asked for, and not answered yet.
    Asking,
    /// The file's icon as a decoded picture, or none.
    Answered(Option<Arc<RenderImage>>),
    /// Not asked for yet, or asked and failed before the list last changed.
    Unknown,
    /// Asked, and the ask failed: lettered until the list changes and it is asked again.
    Failed,
}

/// A file's icon as the brain extracted it, and the pictures of it made for the sizes drawn.
struct Found {
    /// The PNG the brain answered.
    png: Vec<u8>,
    /// Its picture at each size in device pixels it was drawn at, decoded, the latest last.
    drawn: Vec<(u32, Arc<RenderImage>)>,
    /// A picture of it would not decode: the row is lettered, and it is not tried again.
    broken: bool,
}

impl Found {
    fn new(png: Vec<u8>) -> Found {
        Found {
            png,
            drawn: Vec::new(),
            broken: false,
        }
    }

    /// Its picture `pixels` across, made and decoded once, here on the UI thread, so the frame
    /// that asks for it draws it (GPUI decodes an `Image` in the background, a frame later):
    /// the answered PNG made smaller by [`picture`], or the PNG itself when it is no larger.
    /// `None` when it does not decode.
    fn at(&mut self, pixels: u32, renderer: &SvgRenderer) -> Option<Arc<RenderImage>> {
        if let Some(at) = self.drawn.iter().position(|(size, _)| *size == pixels) {
            let picture = self.drawn.remove(at);
            self.drawn.push(picture);
        } else {
            if self.broken {
                return None;
            }
            let bytes = picture(&self.png, pixels).unwrap_or_else(|| self.png.clone());
            match Image::from_bytes(ImageFormat::Png, bytes).to_image_data(renderer.clone()) {
                Ok(image) => self.drawn.push((pixels, image)),
                Err(_) => {
                    self.broken = true;
                    return None;
                }
            }
        }
        self.drawn.last().map(|(_, image)| image.clone())
    }

    /// What it holds: the answered PNG, and each decoded picture.
    fn bytes(&self) -> usize {
        self.png.len()
            + self
                .drawn
                .iter()
                .map(|(_, image)| image.as_bytes(0).map_or(0, <[u8]>::len))
                .sum::<usize>()
    }

    fn images(self) -> impl Iterator<Item = Arc<RenderImage>> {
        self.drawn.into_iter().map(|(_, image)| image)
    }
}

/// The lobes of the Lanczos filter [`picture`] makes pictures with.
const LOBES: f32 = 3.0;

/// The Lanczos filter's weight `x` source steps from a new pixel's centre.
fn lanczos(x: f32) -> f32 {
    let sinc = |v: f32| {
        if v.abs() < 1e-6 {
            1.0
        } else {
            let turned = std::f32::consts::PI * v;
            turned.sin() / turned
        }
    };
    if x.abs() >= LOBES {
        0.0
    } else {
        sinc(x) * sinc(x / LOBES)
    }
}

/// For each of `made` new pixels along a side of `source` old ones, the old pixels it is made
/// from and their weights, summing to one.
fn taps(source: u32, made: u32) -> Vec<Vec<(usize, f32)>> {
    let step = source as f32 / made as f32;
    (0..made)
        .map(|at| {
            let centre = (at as f32 + 0.5) * step;
            let first = (centre - LOBES * step).floor().max(0.0) as u32;
            let last = ((centre + LOBES * step).ceil() as u32).min(source);
            let mut weights: Vec<(usize, f32)> = (first..last)
                .map(|old| (old as usize, lanczos((old as f32 + 0.5 - centre) / step)))
                .collect();
            let total: f32 = weights.iter().map(|(_, w)| w).sum();
            for (_, weight) in &mut weights {
                *weight /= total;
            }
            weights
        })
        .collect()
}

/// `png` made `pixels` across on its longer side with a Lanczos filter (three lobes, widened to
/// the step, so every old pixel counts and edges stay sharp), in premultiplied channels so a
/// transparent pixel lends no colour; `None` when `png` is no larger, or does not decode.
pub fn picture(png: &[u8], pixels: u32) -> Option<Vec<u8>> {
    let source = tiny_skia::Pixmap::decode_png(png).ok()?;
    let (width, height) = (source.width(), source.height());
    let longer = width.max(height);
    if pixels == 0 || longer <= pixels {
        return None;
    }
    let ratio = longer as f32 / pixels as f32;
    let across = ((width as f32 / ratio).round() as u32).max(1);
    let down = ((height as f32 / ratio).round() as u32).max(1);
    let from = source.data();
    // Across first, into `across` by `height`; then down.
    let mut wide = vec![0.0f32; (across * height * 4) as usize];
    for (x, weights) in taps(width, across).iter().enumerate() {
        for y in 0..height as usize {
            for &(old, weight) in weights {
                let at = (y * width as usize + old) * 4;
                for channel in 0..4 {
                    wide[(y * across as usize + x) * 4 + channel] += from[at + channel] as f32 * weight;
                }
            }
        }
    }
    let mut made = tiny_skia::Pixmap::new(across, down)?;
    let into = made.data_mut();
    for (y, weights) in taps(height, down).iter().enumerate() {
        for x in 0..across as usize {
            let mut sum = [0.0f32; 4];
            for &(old, weight) in weights {
                for (channel, total) in sum.iter_mut().enumerate() {
                    *total += wide[(old * across as usize + x) * 4 + channel] * weight;
                }
            }
            // The filter rings past the old range: alpha back into 0 to 255, each colour into
            // 0 to its alpha, as premultiplied colour must be.
            let alpha = sum[3].round().clamp(0.0, 255.0);
            let at = (y * across as usize + x) * 4;
            for channel in 0..3 {
                into[at + channel] = sum[channel].round().clamp(0.0, alpha) as u8;
            }
            into[at + 3] = alpha as u8;
        }
    }
    made.encode_png().ok()
}

/// The file icons answered so far, and the marks made so far.
#[derive(Default)]
pub struct Icons {
    files: HashMap<String, Option<Found>>,
    order: VecDeque<String>,
    asking: HashSet<String>,
    failed: HashSet<String>,
    marks: HashMap<(&'static str, u32, [u8; 4], bool), Arc<Image>>,
    ai_marks: HashMap<(String, u32, [u8; 3]), Arc<Image>>,
    /// The brain's tables of Flashrail's marks: their drawings and their tiles' hues.
    pub tables: flashrail_core::launcher::marks::Marks,
}

impl Icons {
    /// What is held for `path`: an answered icon as the picture last drawn of it, or none
    /// before any is drawn.
    pub fn held(&self, path: &str) -> Held {
        if let Some(icon) = self.files.get(path) {
            return Held::Answered(
                icon.as_ref()
                    .and_then(|found| found.drawn.last().map(|(_, image)| image.clone())),
            );
        }
        if self.asking.contains(path) {
            return Held::Asking;
        }
        if self.failed.contains(path) {
            return Held::Failed;
        }
        Held::Unknown
    }

    /// Whether `path` has an answered icon to draw: one not known to fail to decode.
    pub fn has_picture(&self, path: &str) -> bool {
        matches!(self.files.get(path), Some(Some(found)) if !found.broken)
    }

    /// Whether `answer` is the icon already held for `path`, byte for byte: answering it again
    /// changes nothing, on screen or here.
    pub fn holds(&self, path: &str, answer: &Result<Option<Vec<u8>>, String>) -> bool {
        matches!(
            (self.files.get(path), answer),
            (Some(Some(found)), Ok(Some(png))) if found.png == *png
        )
    }

    /// What is held for `path`, an answered icon as its picture `pixels` across in device
    /// pixels, made and decoded the first time it is drawn at that size (`renderer` is GPUI's);
    /// an icon whose picture does not decode is answered as none.
    pub fn at(&mut self, path: &str, pixels: u32, renderer: &SvgRenderer) -> Held {
        match self.files.get_mut(path) {
            Some(Some(found)) => Held::Answered(found.at(pixels, renderer)),
            Some(None) => Held::Answered(None),
            None => self.held(path),
        }
    }

    /// How many file icons are answered, asked for and not answered yet, and failed and waiting
    /// to be asked again: what a resource gate reads to know every icon has settled.
    pub fn census(&self) -> (usize, usize, usize) {
        (self.files.len(), self.asking.len(), self.failed.len())
    }

    /// The list changed: a path whose ask failed is asked again when it is next drawn.
    pub fn retry_failures(&mut self) {
        self.failed.clear();
    }

    /// Every ask still waiting is given up: its rows are asked for again as they are next drawn.
    pub fn cancel_asks(&mut self) {
        self.asking = HashSet::new();
    }

    /// Marks `path` as asked for.
    pub fn asking(&mut self, path: &str) {
        self.asking.insert(path.to_string());
    }

    /// The brain answered for `path`: PNG bytes, none, or a failure, which is not kept.
    /// Answers the images forgotten to make room, which GPUI still holds (its asset cache keeps
    /// every image drawn, and its atlas every texture) until the caller lets them go; an image
    /// whose bytes another kept path draws is not among them.
    pub fn answered(
        &mut self,
        path: String,
        answer: Result<Option<Vec<u8>>, String>,
    ) -> Vec<Arc<RenderImage>> {
        self.asking.remove(&path);
        let Ok(bytes) = answer else {
            self.failed.insert(path);
            return Vec::new();
        };
        // The same bytes again (the ask that checks a file the brain already held) change
        // nothing: the pictures drawn stay, so the row does not blink.
        if let (Some(Some(found)), Some(png)) = (self.files.get(&path), bytes.as_ref()) {
            if found.png == *png {
                return Vec::new();
            }
        }
        let icon = bytes.map(Found::new);
        let mut forgotten = Vec::new();
        match self.files.insert(path.clone(), icon) {
            None => self.order.push_back(path),
            // Answered again: the pictures of the old answer go.
            Some(old) => forgotten.extend(old.into_iter().flat_map(Found::images)),
        }
        let mut held = self.file_bytes();
        // Past the count, or past the bytes: a few big icons hold as much as many small ones.
        // The one just answered is never the one forgotten to make room for itself.
        while self.order.len() > KEPT || (held > KEPT_BYTES && self.order.len() > 1) {
            if let Some(oldest) = self.order.pop_front() {
                if let Some(Some(found)) = self.files.remove(&oldest) {
                    held = held.saturating_sub(found.bytes());
                    forgotten.extend(found.images());
                }
            }
        }
        forgotten.retain(|image| {
            !self
                .files
                .values()
                .flatten()
                .flat_map(|found| found.drawn.iter())
                .any(|(_, kept)| kept.id == image.id)
        });
        forgotten
    }

    /// What the kept file icons hold: each answered PNG's bytes, and each picture made of it with
    /// the decoded copy GPUI keeps (width x height x 4, from the PNG's header).
    pub fn file_bytes(&self) -> usize {
        self.files.values().flatten().map(Found::bytes).sum()
    }

    /// What the marks hold: each drawing's SVG text, and GPUI's decoded copy at its size.
    pub fn mark_bytes(&self) -> usize {
        let svg = |image: &Arc<Image>, size: u32| image.bytes().len() + (size * size * 4) as usize;
        self.marks
            .iter()
            .map(|((_, size, _, _), image)| svg(image, *size))
            .chain(
                self.ai_marks
                    .iter()
                    .map(|((_, size, _), image)| svg(image, *size)),
            )
            .sum()
    }

    /// Lets every file icon go but those of `keep` (the rows on screen, which the next summon's
    /// first frame draws), handing back the pictures let go, whose textures the caller lets go
    /// from the atlas. The marks stay: each a small drawing, kept so a summon after a trim
    /// draws its tiles in its first frame. The containers are replaced, not cleared, so the
    /// room of what went goes too.
    pub fn forget_but(&mut self, keep: &HashSet<String>) -> Vec<Arc<RenderImage>> {
        let files = std::mem::take(&mut self.files);
        let order = std::mem::take(&mut self.order);
        let mut forgotten = Vec::new();
        for (path, found) in files {
            if keep.contains(&path) {
                self.files.insert(path, found);
            } else {
                forgotten.extend(found.into_iter().flat_map(Found::images));
            }
        }
        self.order = order
            .into_iter()
            .filter(|path| self.files.contains_key(path))
            .collect();
        forgotten
    }

    /// How many marks are kept now.
    pub fn marks_kept(&self) -> usize {
        self.marks.len() + self.ai_marks.len()
    }

    /// How many file icons are kept now.
    pub fn len(&self) -> usize {
        self.files.len()
    }

    /// Whether no file icon is kept.
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// The inks drawing `path` has been filled with at `size` points, each `(r, g, b, alpha)`
    /// with alpha out of 255.
    pub fn inks_of(&self, path: &str, size: u32) -> Vec<[u8; 4]> {
        let mut inks: Vec<[u8; 4]> = self
            .marks
            .keys()
            .filter(|(drawn, at, _, _)| *drawn == path && *at == size)
            .map(|(_, _, ink, _)| *ink)
            .collect();
        inks.sort_unstable();
        inks
    }

    /// The AI provider `id`'s mark at `size` points, its monochrome parts in `ink`.
    pub fn ai_mark(&mut self, id: &str, size: u32, ink: (u8, u8, u8)) -> Arc<Image> {
        let tables = &self.tables;
        self.ai_marks
            .entry((id.to_string(), size, [ink.0, ink.1, ink.2]))
            .or_insert_with(|| {
                let svg = tables.ai_mark(id, ink, size);
                Arc::new(Image::from_bytes(ImageFormat::Svg, svg.into_bytes()))
            })
            .clone()
    }

    /// Flashrail's drawing `path`, a 256-unit Phosphor outline, filled in `rgba` at `size` points.
    pub fn mark(&mut self, path: &'static str, size: u32, rgba: (u8, u8, u8, f32)) -> Arc<Image> {
        self.line(path, size, rgba, false)
    }

    /// Flashrail's line drawing `path`, as [`Self::mark`], a weight up when `heavier`: Phosphor
    /// Regular's 16-unit line with an 8-unit stroke round it in the same ink is Bold's 24.
    /// A light line on a dark ground is drawn so: an image is blended with no text gamma, and
    /// a thin light line on dark loses about half its ink to its edges and breaks into dots.
    pub fn line(
        &mut self,
        path: &'static str,
        size: u32,
        rgba: (u8, u8, u8, f32),
        heavier: bool,
    ) -> Arc<Image> {
        let key = (
            path,
            size,
            [rgba.0, rgba.1, rgba.2, (rgba.3 * 255.0) as u8],
            heavier,
        );
        self.marks
            .entry(key)
            .or_insert_with(|| {
                let (r, g, b, a) = rgba;
                let stroke = if heavier {
                    format!(
                        " stroke=\"#{r:02x}{g:02x}{b:02x}\" stroke-opacity=\"{a}\" \
                         stroke-width=\"8\" stroke-linejoin=\"round\""
                    )
                } else {
                    String::new()
                };
                let svg = format!(
                    "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{size}\" height=\"{size}\" \
                     viewBox=\"0 0 256 256\"><path fill=\"#{r:02x}{g:02x}{b:02x}\" \
                     fill-opacity=\"{a}\"{stroke} d=\"{path}\"/></svg>"
                );
                Arc::new(Image::from_bytes(ImageFormat::Svg, svg.into_bytes()))
            })
            .clone()
    }
}

/// The bytes a PNG decodes to, from its header's width and height: zero for anything else.
pub fn decoded_png(png: &[u8]) -> usize {
    if png.len() < 24 || &png[1..4] != b"PNG" || &png[12..16] != b"IHDR" {
        return 0;
    }
    let width = u32::from_be_bytes([png[16], png[17], png[18], png[19]]) as usize;
    let height = u32::from_be_bytes([png[20], png[21], png[22], png[23]]) as usize;
    width * height * 4
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A real PNG's header gives its decoded size, width by height by four; anything else none.
    #[test]
    fn a_pngs_decoded_size_comes_from_its_header() {
        let picture = tiny_skia::Pixmap::new(16, 24).expect("a pixmap");
        let png = picture.encode_png().expect("a PNG");
        assert_eq!(decoded_png(&png), 16 * 24 * 4);
        assert_eq!(decoded_png(b"<svg/>"), 0);
        assert_eq!(decoded_png(&png[..20]), 0, "a header cut short");
    }

    /// What the pictures of a first draw of 30 rows cost on the UI thread (CHECK-DELTA-DIFF-CS2
    /// m6): thirty System32 programs' icons as the brain extracts them, each made at the slot's
    /// size in device pixels at 100 % (26) and 150 % (39), five times over. Prints each time;
    /// run on the release profile with `--ignored --nocapture`.
    #[test]
    #[ignore = "times real icons: --release --ignored --nocapture"]
    fn the_pictures_of_a_first_draw_are_timed() {
        let brain = flashrail_core::icons::Icons::new(None);
        let system = flashrail_core::icons::expand_env(r"%SystemRoot%\System32");
        let mut programs: Vec<std::path::PathBuf> = std::fs::read_dir(&system)
            .expect("System32")
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.extension()
                    .is_some_and(|x| x.eq_ignore_ascii_case("exe"))
            })
            .collect();
        programs.sort();
        let mut pngs = Vec::new();
        for path in programs {
            if pngs.len() == 30 {
                break;
            }
            let path = path.to_string_lossy().to_string();
            let png = brain
                .data_uri(&path)
                .and_then(|uri| flashrail_core::launcher::marks::png_of(&uri));
            if let Some(png) = png {
                pngs.push((path, png));
            }
        }
        assert_eq!(pngs.len(), 30, "thirty icons");
        for (scale, pixels) in [("100 %", 26), ("150 %", 39)] {
            let mut times = Vec::new();
            for _ in 0..5 {
                let mut icons = Icons::default();
                for (path, png) in &pngs {
                    icons.answered(path.clone(), Ok(Some(png.clone())));
                }
                let renderer = gpui_kit::SvgRenderer::new(Arc::new(()));
                let started = std::time::Instant::now();
                for (path, _) in &pngs {
                    let _ = icons.at(path, pixels, &renderer);
                }
                times.push(started.elapsed().as_secs_f64() * 1000.0);
            }
            println!("m6: 30 rows' pictures at {scale} ({pixels} px): {times:.2?} ms");
        }
    }

    /// Large icons are forgotten by what they hold, not only by how many there are: 100 PNGs of
    /// 1024 by 1024 (4 MiB decoded each) are far under [`KEPT`] and far over [`KEPT_BYTES`].
    #[test]
    fn large_icons_are_kept_to_a_byte_cap_as_well_as_a_count() {
        let mut icons = Icons::default();
        let png = |n: u8| {
            let mut square = tiny_skia::Pixmap::new(1024, 1024).expect("a pixmap");
            square.fill(tiny_skia::Color::from_rgba8(n, 0, 7, 255));
            square.encode_png().expect("a PNG")
        };
        // Each drawn at its own size, so its decoded picture is 4 MiB.
        let renderer = gpui_kit::SvgRenderer::new(Arc::new(()));
        for n in 0..100u8 {
            let path = format!("C:\\big{n}.exe");
            icons.answered(path.clone(), Ok(Some(png(n))));
            icons.at(&path, 1024, &renderer);
        }
        // The next answer makes room.
        icons.answered("C:\\none.exe".to_string(), Ok(None));
        assert!(
            icons.file_bytes() <= KEPT_BYTES,
            "{} bytes held past the cap of {KEPT_BYTES}",
            icons.file_bytes()
        );
        assert!(
            icons.len() < 100 && icons.len() >= 2,
            "{} kept",
            icons.len()
        );
        assert!(
            matches!(icons.held("C:\\big99.exe"), Held::Answered(Some(_))),
            "the newest icon was forgotten"
        );
        assert!(
            matches!(icons.held("C:\\big0.exe"), Held::Unknown),
            "the oldest icon was kept"
        );
    }

    /// A file icon is drawn from a picture of the slot's size in device pixels, made once per
    /// size; an icon no larger than the slot is drawn as answered.
    #[test]
    fn a_file_icon_is_drawn_from_a_picture_of_its_slots_size() {
        let mut icons = Icons::default();
        let mut square = tiny_skia::Pixmap::new(64, 64).expect("a pixmap");
        square.fill(tiny_skia::Color::from_rgba8(200, 40, 40, 255));
        let png = square.encode_png().expect("a PNG");
        icons.answered("C:\\app.exe".to_string(), Ok(Some(png.clone())));
        let renderer = gpui_kit::SvgRenderer::new(Arc::new(()));
        let side = |held: Held| match held {
            Held::Answered(Some(image)) => {
                let size = image.size(0);
                (size.width.0 as u32, size.height.0 as u32)
            }
            _ => panic!("no picture"),
        };
        assert_eq!(side(icons.at("C:\\app.exe", 26, &renderer)), (26, 26), "at 100 %");
        assert_eq!(side(icons.at("C:\\app.exe", 39, &renderer)), (39, 39), "at 150 %");
        let Held::Answered(Some(again)) = icons.at("C:\\app.exe", 26, &renderer) else {
            panic!("no picture");
        };
        let Held::Answered(Some(first)) = icons.at("C:\\app.exe", 26, &renderer) else {
            panic!("no picture");
        };
        assert!(Arc::ptr_eq(&again, &first), "the picture was made again");
        assert_eq!(
            side(icons.at("C:\\app.exe", 64, &renderer)),
            (64, 64),
            "a picture made at the icon's own size"
        );
    }

    /// A picture keeps no detail finer than its own pixels, and keeps its edges: one-pixel
    /// stripes of black and white made 26 across from 64 are grey everywhere, where sampling them
    /// would keep stripes; a black half beside a white half turns within two new pixels.
    #[test]
    fn a_picture_keeps_no_detail_finer_than_its_pixels() {
        let mut halves = tiny_skia::Pixmap::new(64, 64).expect("a pixmap");
        for (at, pixel) in halves.pixels_mut().iter_mut().enumerate() {
            let v = if at % 64 < 32 { 0 } else { 255 };
            *pixel = tiny_skia::PremultipliedColorU8::from_rgba(v, v, v, 255).expect("opaque");
        }
        let made = picture(&halves.encode_png().expect("a PNG"), 26).expect("made");
        let made = tiny_skia::Pixmap::decode_png(&made).expect("decoded");
        let row: Vec<u8> = made.pixels()[..26].iter().map(|p| p.red()).collect();
        assert!(
            row[..12].iter().all(|v| *v <= 10) && row[14..].iter().all(|v| *v >= 245),
            "the edge spread past two pixels: {row:?}"
        );
        let mut stripes = tiny_skia::Pixmap::new(64, 64).expect("a pixmap");
        for (at, pixel) in stripes.pixels_mut().iter_mut().enumerate() {
            let white = at % 2 == 0;
            let v = if white { 255 } else { 0 };
            *pixel = tiny_skia::PremultipliedColorU8::from_rgba(v, v, v, 255).expect("opaque");
        }
        let made = picture(&stripes.encode_png().expect("a PNG"), 26).expect("made");
        let made = tiny_skia::Pixmap::decode_png(&made).expect("decoded");
        assert_eq!((made.width(), made.height()), (26, 26));
        for pixel in made.pixels() {
            assert!(
                // 2.46 stripes a pixel: at most 1.46 of them white, at least 1.
                (100..=156).contains(&pixel.red()) && pixel.alpha() == 255,
                "a pixel of {} where the stripes average to grey",
                pixel.red()
            );
        }
        assert_eq!(picture(&stripes.encode_png().expect("a PNG"), 64), None);
    }

    /// The same icon answered again (the ask that checks a file whose icon the brain already
    /// held) keeps the pictures drawn of it: its row does not blink.
    #[test]
    fn an_answer_with_the_same_bytes_keeps_its_pictures() {
        let renderer = gpui_kit::SvgRenderer::new(Arc::new(()));
        let mut icons = Icons::default();
        let mut square = tiny_skia::Pixmap::new(64, 64).expect("a pixmap");
        square.fill(tiny_skia::Color::from_rgba8(20, 120, 60, 255));
        let png = square.encode_png().expect("a PNG");
        icons.answered("C:\\app.exe".to_string(), Ok(Some(png.clone())));
        let Held::Answered(Some(first)) = icons.at("C:\\app.exe", 26, &renderer) else {
            panic!("no picture");
        };
        assert!(
            icons
                .answered("C:\\app.exe".to_string(), Ok(Some(png)))
                .is_empty(),
            "the same icon answered again let a picture go"
        );
        let Held::Answered(Some(again)) = icons.at("C:\\app.exe", 26, &renderer) else {
            panic!("no picture");
        };
        assert!(
            Arc::ptr_eq(&first, &again),
            "the same icon answered again was made again: its row would blink"
        );
    }

    /// A line drawn heavier carries an 8-unit stroke in its own ink round its fill, and is kept
    /// apart from the same line drawn plain.
    #[test]
    fn a_heavier_line_is_stroked_in_its_own_ink() {
        let mut icons = Icons::default();
        let ink = (0xaa, 0xbb, 0xcc, 0.5);
        let plain = icons.line("M0,0L8,8", 16, ink, false);
        let heavy = icons.line("M0,0L8,8", 16, ink, true);
        let text = |image: &Arc<Image>| String::from_utf8(image.bytes().to_vec()).expect("text");
        assert!(!text(&plain).contains("stroke"), "{}", text(&plain));
        let heavy = text(&heavy);
        assert!(
            heavy.contains("stroke=\"#aabbcc\"")
                && heavy.contains("stroke-opacity=\"0.5\"")
                && heavy.contains("stroke-width=\"8\""),
            "{heavy}"
        );
        assert!(Arc::ptr_eq(&plain, &icons.mark("M0,0L8,8", 16, ink)));
    }
}
