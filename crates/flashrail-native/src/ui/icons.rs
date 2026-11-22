//! The images a row's icon slot draws: file icons the brain extracted, and Flashrail's marks.
//!
//! A file icon is asked for once per path and kept, at most [`KEPT`] of them, the oldest
//! forgotten first, and let go by GPUI too (its decoded image and its texture); until its
//! answer lands the slot is empty, and a path with no icon draws the
//! lettered tile. A failed ask is not kept: the row is lettered until the list next changes,
//! and asked again then. A mark is Phosphor's
//! path data made into a small SVG, drawn by GPUI's own image element.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use gpui_kit::{Image, ImageFormat};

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
    /// The file's icon, or none.
    Answered(Option<Arc<Image>>),
    /// Not asked for yet, or asked and failed before the list last changed.
    Unknown,
    /// Asked, and the ask failed: lettered until the list changes and it is asked again.
    Failed,
}

/// The file icons answered so far, and the marks made so far.
#[derive(Default)]
pub struct Icons {
    files: HashMap<String, Option<Arc<Image>>>,
    order: VecDeque<String>,
    asking: HashSet<String>,
    failed: HashSet<String>,
    marks: HashMap<(&'static str, u32, [u8; 4], bool), Arc<Image>>,
    ai_marks: HashMap<(String, u32, [u8; 3]), Arc<Image>>,
    /// The brain's tables of Flashrail's marks: their drawings and their tiles' hues.
    pub tables: flashrail_core::launcher::marks::Marks,
}

impl Icons {
    /// What is held for `path`.
    pub fn held(&self, path: &str) -> Held {
        if let Some(icon) = self.files.get(path) {
            return Held::Answered(icon.clone());
        }
        if self.asking.contains(path) {
            return Held::Asking;
        }
        if self.failed.contains(path) {
            return Held::Failed;
        }
        Held::Unknown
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
    ) -> Vec<Arc<Image>> {
        self.asking.remove(&path);
        let Ok(bytes) = answer else {
            self.failed.insert(path);
            return Vec::new();
        };
        let icon = bytes.map(|bytes| Arc::new(Image::from_bytes(ImageFormat::Png, bytes)));
        if self.files.insert(path.clone(), icon).is_none() {
            self.order.push_back(path);
        }
        let mut forgotten = Vec::new();
        let mut held = self.file_bytes();
        // Past the count, or past the bytes: a few big icons hold as much as many small ones.
        // The one just answered is never the one forgotten to make room for itself.
        while self.order.len() > KEPT || (held > KEPT_BYTES && self.order.len() > 1) {
            if let Some(oldest) = self.order.pop_front() {
                if let Some(Some(image)) = self.files.remove(&oldest) {
                    held = held.saturating_sub(image.bytes().len() + decoded_png(image.bytes()));
                    forgotten.push(image);
                }
            }
        }
        forgotten.retain(|image| {
            !self
                .files
                .values()
                .flatten()
                .any(|kept| kept.id() == image.id())
        });
        forgotten
    }

    /// What the kept file icons hold: each PNG's bytes, and the decoded copy GPUI keeps of it
    /// (width x height x 4, from the PNG's header).
    pub fn file_bytes(&self) -> usize {
        self.files
            .values()
            .flatten()
            .map(|image| image.bytes().len() + decoded_png(image.bytes()))
            .sum()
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

    /// Lets every file icon and mark go, handing back the images GPUI still holds for them.
    /// The containers are replaced, not cleared, so their room goes too.
    pub fn forget_all(&mut self) -> Vec<Arc<Image>> {
        let files = std::mem::take(&mut self.files);
        self.order = VecDeque::new();
        let marks = std::mem::take(&mut self.marks);
        let ai_marks = std::mem::take(&mut self.ai_marks);
        files
            .into_values()
            .flatten()
            .chain(marks.into_values())
            .chain(ai_marks.into_values())
            .collect()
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
        for n in 0..100u8 {
            icons.answered(format!("C:\\big{n}.exe"), Ok(Some(png(n))));
        }
        assert!(
            icons.file_bytes() <= KEPT_BYTES,
            "{} bytes held past the cap of {KEPT_BYTES}",
            icons.file_bytes()
        );
        assert!(icons.len() < 100 && icons.len() >= 1, "{} kept", icons.len());
        assert!(
            matches!(icons.held("C:\\big99.exe"), Held::Answered(Some(_))),
            "the newest icon was forgotten"
        );
        assert!(
            matches!(icons.held("C:\\big0.exe"), Held::Unknown),
            "the oldest icon was kept"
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
