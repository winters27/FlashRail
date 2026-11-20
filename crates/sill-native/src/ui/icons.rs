//! The images a row's icon slot draws: file icons the brain extracted, and Sill's marks.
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
    marks: HashMap<(&'static str, u32, [u8; 4]), Arc<Image>>,
    ai_marks: HashMap<(String, u32, [u8; 3]), Arc<Image>>,
    /// The brain's tables of Sill's marks: their drawings and their tiles' hues.
    pub tables: sill_core::launcher::marks::Marks,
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

    /// The list changed: a path whose ask failed is asked again when it is next drawn.
    pub fn retry_failures(&mut self) {
        self.failed.clear();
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
        while self.order.len() > KEPT {
            if let Some(oldest) = self.order.pop_front() {
                if let Some(Some(image)) = self.files.remove(&oldest) {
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

    /// How many file icons are kept now.
    pub fn len(&self) -> usize {
        self.files.len()
    }

    /// Whether no file icon is kept.
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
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

    /// Sill's drawing `path`, a 256-unit Phosphor outline, filled in `rgba` at `size` points.
    pub fn mark(&mut self, path: &'static str, size: u32, rgba: (u8, u8, u8, f32)) -> Arc<Image> {
        let key = (path, size, [rgba.0, rgba.1, rgba.2, (rgba.3 * 255.0) as u8]);
        self.marks
            .entry(key)
            .or_insert_with(|| {
                let (r, g, b, a) = rgba;
                let svg = format!(
                    "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{size}\" height=\"{size}\" \
                     viewBox=\"0 0 256 256\"><path fill=\"#{r:02x}{g:02x}{b:02x}\" \
                     fill-opacity=\"{a}\" d=\"{path}\"/></svg>"
                );
                Arc::new(Image::from_bytes(ImageFormat::Svg, svg.into_bytes()))
            })
            .clone()
    }
}
