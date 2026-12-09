//! Text measurement, line breaking, and subpixel-positioned alpha glyph
//! rasterization over embedded Noto Sans using `skrifa` and `zeno`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, TryLockError};

use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::raw::TableProvider;
use skrifa::{FontRef, GlyphId, MetadataProvider};
use unicode_segmentation::UnicodeSegmentation;
use zeno::{Command, Format, Mask, Origin, Point, Vector};

use super::fonts::NOTO_SANS_REGULAR;

pub const FONT_DATA: &[u8] = NOTO_SANS_REGULAR;

pub const MIN_PX: f32 = 6.0;
pub const MAX_PX: f32 = 400.0;
pub const DEFAULT_PX: f32 = 28.0;

const BASE_TEXT_PX: f32 = 14.0;
const TEXT_PX_PER_STROKE_PX: f32 = 3.5;

pub const CACHE_BUDGET: usize = 16 << 20;
const ENTRY_OVERHEAD: usize = 16 + std::mem::size_of::<Vec<u8>>();

mod lru {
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
            Self {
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

        #[allow(dead_code)]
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
            let freed = self.bytes().saturating_sub(held);
            *self = Lru::new(self.budget);
            freed
        }

        fn link_newest(&mut self, at: usize) {
            if let Some(n) = self.nodes[at].as_mut() {
                n.newer = NIL;
                n.older = self.newest;
            }
            if self.newest != NIL {
                if let Some(prev) = self.nodes[self.newest].as_mut() {
                    prev.newer = at;
                }
            } else {
                self.oldest = at;
            }
            self.newest = at;
        }

        fn unlink(&mut self, at: usize) {
            let (newer, older) = match self.nodes[at].as_ref() {
                Some(n) => (n.newer, n.older),
                None => return,
            };
            if newer != NIL {
                if let Some(n) = self.nodes[newer].as_mut() {
                    n.older = older;
                }
            } else {
                self.newest = older;
            }
            if older != NIL {
                if let Some(o) = self.nodes[older].as_mut() {
                    o.newer = newer;
                }
            } else {
                self.oldest = newer;
            }
        }
    }
}

use lru::Lru;

pub fn font() -> FontRef<'static> {
    FontRef::from_index(FONT_DATA, 0).expect("embedded NotoSans-Regular font must parse cleanly")
}

pub fn clamp_px(px: f32) -> f32 {
    if px.is_finite() {
        px.clamp(MIN_PX, MAX_PX)
    } else {
        DEFAULT_PX
    }
}

pub fn font_size_for_thickness(thickness: f32) -> f32 {
    if !thickness.is_finite() {
        return DEFAULT_PX;
    }
    clamp_px(BASE_TEXT_PX + thickness.max(0.0) * TEXT_PX_PER_STROKE_PX)
}

fn vertical_units(face: &FontRef<'_>) -> (f32, f32, f32, f32) {
    let upm = face.head().map(|h| h.units_per_em() as f32).unwrap_or(1000.0);
    match face.hhea() {
        Ok(hhea) => (
            upm,
            hhea.ascender().to_i16() as f32,
            hhea.descender().to_i16() as f32,
            hhea.line_gap().to_i16() as f32,
        ),
        Err(_) => (upm, 1069.0, -293.0, 0.0),
    }
}

pub fn line_height(px: f32) -> f32 {
    let face = font();
    let (upm, asc, desc, gap) = vertical_units(&face);
    let scale = clamp_px(px) / upm;
    (asc - desc + gap) * scale
}

pub fn ascent(px: f32) -> f32 {
    let face = font();
    let (upm, asc, _, _) = vertical_units(&face);
    asc * (clamp_px(px) / upm)
}

fn walk_line(line: &str, px: f32, mut advance: impl FnMut(char, GlyphId, f32, f32) -> f32) -> f32 {
    let face = font();
    let upm = face.head().map(|h| h.units_per_em() as f32).unwrap_or(1000.0);
    let scale = px / upm;
    let hmtx = face.hmtx().ok();
    let charmap = face.charmap();
    let mut pen = 0.0f32;
    for letter in line.chars() {
        let id = charmap.map(letter).unwrap_or(GlyphId::NOTDEF);
        let adv = hmtx
            .as_ref()
            .and_then(|t| t.advance(id))
            .unwrap_or(0) as f32
            * scale;
        pen += advance(letter, id, pen, adv);
    }
    pen.max(0.0)
}

pub fn line_width(line: &str, px: f32) -> f32 {
    let size = clamp_px(px);
    walk_line(line, size, |_, _, _, adv| adv)
}

pub fn line_widths(text: &str, px: f32) -> Vec<f32> {
    split_lines(text)
        .into_iter()
        .map(|line| line_width(line, px))
        .collect()
}

pub fn measure(text: &str, px: f32) -> (f32, f32) {
    let size = clamp_px(px);
    let per_line = line_widths(text, size);
    (widest(&per_line), per_line.len() as f32 * line_height(size))
}

fn widest(widths: &[f32]) -> f32 {
    widths.iter().copied().fold(0.0f32, f32::max)
}

pub fn split_lines(text: &str) -> Vec<&str> {
    text.split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl TextRect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(self) -> f32 {
        self.y + self.h
    }

    pub fn is_empty(self) -> bool {
        self.w <= 0.0 || self.h <= 0.0
    }

    pub fn overlaps(self, other: TextRect) -> bool {
        if self.is_empty() || other.is_empty() {
            return false;
        }
        self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }

    pub fn intersect(self, other: TextRect) -> Option<TextRect> {
        if !self.overlaps(other) {
            return None;
        }
        let (left, top) = (self.x.max(other.x), self.y.max(other.y));
        let (right, bottom) = (self.right().min(other.right()), self.bottom().min(other.bottom()));
        Some(TextRect::new(left, top, right - left, bottom - top))
    }
}

#[derive(Debug, Clone)]
pub struct PlacedGlyph {
    pub ch: char,
    pub line: usize,
    pub x: i32,
    pub y: i32,
    pub w: usize,
    pub h: usize,
    pub coverage: Arc<Vec<u8>>,
}

impl PlacedGlyph {
    pub fn bounds(&self) -> TextRect {
        TextRect {
            x: self.x as f32,
            y: self.y as f32,
            w: self.w as f32,
            h: self.h as f32,
        }
    }

    pub fn coverage_at(&self, col: usize, row: usize) -> u8 {
        if col < self.w && row < self.h {
            self.coverage[row * self.w + col]
        } else {
            0
        }
    }
}

#[derive(Debug, Clone)]
pub struct TextBlock {
    pub px: f32,
    pub line_height: f32,
    pub ascent: f32,
    pub line_widths: Vec<f32>,
    pub glyphs: Vec<PlacedGlyph>,
}

impl TextBlock {
    pub fn line_count(&self) -> usize {
        self.line_widths.len()
    }

    pub fn width(&self) -> f32 {
        widest(&self.line_widths)
    }

    pub fn height(&self) -> f32 {
        self.line_count() as f32 * self.line_height
    }

    pub fn bounds(&self) -> TextRect {
        TextRect {
            x: 0.0,
            y: 0.0,
            w: self.width(),
            h: self.height(),
        }
    }

    pub fn caret(&self) -> (f32, f32) {
        let last_line = self.line_count().saturating_sub(1);
        let x = self.line_widths.last().copied().unwrap_or(0.0);
        (x, last_line as f32 * self.line_height)
    }

    pub fn visible_glyphs(&self, clip: TextRect) -> impl Iterator<Item = &PlacedGlyph> {
        self.glyphs.iter().filter(move |g| g.bounds().overlaps(clip))
    }
}

#[derive(Clone)]
struct Rasterized {
    left: i32,
    top: i32,
    w: usize,
    h: usize,
    advance: f32,
    coverage: Arc<Vec<u8>>,
}

type GlyphKey = (u32, u32, u8);

pub struct GlyphCache {
    glyphs: Lru<GlyphKey, Rasterized>,
    bytes: usize,
    inserts: u64,
}

impl Default for GlyphCache {
    fn default() -> Self {
        Self::new()
    }
}

impl GlyphCache {
    pub fn new() -> Self {
        Self::with_budget(CACHE_BUDGET)
    }

    pub fn with_budget(budget: usize) -> Self {
        Self {
            glyphs: Lru::new(budget),
            bytes: 0,
            inserts: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.glyphs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.glyphs.is_empty()
    }

    pub fn entry_bytes(&self) -> usize {
        self.glyphs.entry_bytes()
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn inserts(&self) -> u64 {
        self.inserts
    }

    pub fn trim(&mut self) -> usize {
        let freed = self.glyphs.empty(|g| Arc::strong_count(&g.coverage) == 1);
        self.bytes = self.glyphs.bytes();
        freed
    }

    fn rasterized(&mut self, id: GlyphId, px: f32, sub: u8, advance: f32) -> Rasterized {
        let key: GlyphKey = (id.to_u32(), px.to_bits(), sub);
        if let Some(hit) = self.glyphs.get(&key) {
            return hit.clone();
        }
        let fresh = draw_glyph(id, px, sub, advance);
        self.glyphs
            .insert(key, fresh.clone(), fresh.coverage.capacity() + ENTRY_OVERHEAD);
        self.inserts += 1;
        self.bytes = self.glyphs.bytes();
        fresh
    }
}

pub fn layout_with(cache: &Mutex<GlyphCache>, text: &str, px: f32) -> TextBlock {
    match cache.try_lock() {
        Ok(mut locked) => layout_locked(&mut locked, text, px),
        Err(TryLockError::Poisoned(p)) => layout_locked(&mut p.into_inner(), text, px),
        Err(TryLockError::WouldBlock) => layout_uncached(text, px),
    }
}

pub fn layout_uncached(text: &str, px: f32) -> TextBlock {
    layout_with_lookup(text, px, &mut |id, size, sub, adv| {
        draw_glyph(id, size, sub, adv)
    })
}

pub fn layout_locked(cache: &mut GlyphCache, text: &str, px: f32) -> TextBlock {
    layout_with_lookup(text, px, &mut |id, size, sub, adv| {
        cache.rasterized(id, size, sub, adv)
    })
}

pub fn trim_with(cache: &Mutex<GlyphCache>) -> Option<usize> {
    let mut guard = match cache.try_lock() {
        Ok(guard) => guard,
        Err(TryLockError::Poisoned(p)) => p.into_inner(),
        Err(TryLockError::WouldBlock) => return None,
    };
    Some(guard.trim())
}

fn subpixel_bucket(pen: f32) -> (i32, u8) {
    let floor = pen.floor();
    let sub = (((pen - floor) * 4.0).floor() as u8).min(3);
    (floor as i32, sub)
}

fn layout_with_lookup(
    text: &str,
    px: f32,
    lookup: &mut impl FnMut(GlyphId, f32, u8, f32) -> Rasterized,
) -> TextBlock {
    let size = clamp_px(px);
    let lh = line_height(size);
    let asc = ascent(size);
    let rows = split_lines(text);

    let mut widths = Vec::with_capacity(rows.len());
    let mut inked = Vec::new();
    for (line, content) in rows.into_iter().enumerate() {
        let baseline = asc + line as f32 * lh;
        let width = walk_line(content, size, |letter, id, pen, adv| {
            let (pen_px, sub) = subpixel_bucket(pen);
            let shape = lookup(id, size, sub, adv);
            if shape.w > 0 && shape.h > 0 {
                inked.push(PlacedGlyph {
                    ch: letter,
                    line,
                    x: pen_px + shape.left,
                    y: (baseline + shape.top as f32).round() as i32,
                    w: shape.w,
                    h: shape.h,
                    coverage: shape.coverage,
                });
            }
            shape.advance
        });
        widths.push(width);
    }

    TextBlock {
        px: size,
        line_height: lh,
        ascent: asc,
        line_widths: widths,
        glyphs: inked,
    }
}

struct ZenoPen {
    commands: Vec<Command>,
}

impl ZenoPen {
    fn new() -> Self {
        Self {
            commands: Vec::new(),
        }
    }
}

impl OutlinePen for ZenoPen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.commands.push(Command::MoveTo(Point::new(x, -y)));
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.commands.push(Command::LineTo(Point::new(x, -y)));
    }

    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        self.commands
            .push(Command::QuadTo(Point::new(cx0, -cy0), Point::new(x, -y)));
    }

    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.commands.push(Command::CurveTo(
            Point::new(cx0, -cy0),
            Point::new(cx1, -cy1),
            Point::new(x, -y),
        ));
    }

    fn close(&mut self) {
        self.commands.push(Command::Close);
    }
}

fn draw_glyph(id: GlyphId, px: f32, sub: u8, advance: f32) -> Rasterized {
    let empty = || Rasterized {
        left: 0,
        top: 0,
        w: 0,
        h: 0,
        advance,
        coverage: Arc::new(Vec::new()),
    };

    let face = font();
    let Some(outlined) = face.outline_glyphs().get(id) else {
        return empty();
    };
    let mut pen = ZenoPen::new();
    let settings = DrawSettings::unhinted(Size::new(px), LocationRef::default());
    if outlined.draw(settings, &mut pen).is_err() || pen.commands.is_empty() {
        return empty();
    }

    let dx = (sub.min(3) as f32) / 4.0;
    let mut mask = Mask::new(&pen.commands[..]);
    mask.origin(Origin::TopLeft)
        .format(Format::Alpha)
        .offset(Vector::new(dx, 0.0));
    let (coverage, placement) = mask.render();
    let (w, h) = (placement.width as usize, placement.height as usize);
    if w == 0 || h == 0 || coverage.len() < w * h {
        return empty();
    }
    Rasterized {
        left: placement.left,
        top: placement.top,
        w,
        h,
        advance,
        coverage: Arc::new(coverage),
    }
}

pub fn pop_grapheme(s: &mut String) -> Option<String> {
    let (start, _) = s.grapheme_indices(true).next_back()?;
    Some(s.split_off(start))
}

pub fn grapheme_count(s: &str) -> usize {
    UnicodeSegmentation::graphemes(s, true).count()
}

pub fn sanitize_input(raw: &str) -> String {
    let mut clean = String::with_capacity(raw.len());
    let mut after_cr = false;
    for typed in raw.chars() {
        let second_half_of_crlf = after_cr && typed == '\n';
        after_cr = typed == '\r';
        let keep = match typed {
            _ if second_half_of_crlf => None,
            '\r' | '\n' => Some('\n'),
            other if other.is_control() => None,
            other => Some(other),
        };
        clean.extend(keep);
    }
    clean
}

#[allow(dead_code)]
fn _table_overhead(cap: usize) -> usize {
    let _ = HashMap::<GlyphKey, usize>::with_capacity(cap);
    lru::table_bytes(cap, std::mem::size_of::<(GlyphKey, usize)>())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.01
    }

    fn backspace(initial: &str) -> (Option<String>, String) {
        let mut s = initial.to_owned();
        let removed = pop_grapheme(&mut s);
        (removed, s)
    }

    fn same_glyphs(a: &TextBlock, b: &TextBlock) {
        assert_eq!(a.glyphs.len(), b.glyphs.len());
        for (ga, gb) in a.glyphs.iter().zip(&b.glyphs) {
            assert_eq!(
                (ga.ch, ga.line, ga.x, ga.y, ga.w, ga.h),
                (gb.ch, gb.line, gb.x, gb.y, gb.w, gb.h)
            );
            assert_eq!(ga.coverage, gb.coverage);
        }
    }

    #[test]
    fn the_built_in_font_loads() {
        let face = font();
        assert!(face.maxp().unwrap().num_glyphs() > 3000);
        assert!(ascent(30.0) > 0.0 && ascent(30.0) < line_height(30.0));
        assert!(close(ascent(30.0), 30.0 * 1.069));
        assert!(close(line_height(30.0), 30.0 * 1.362));
    }

    #[test]
    fn wider_text_and_bigger_sizes_measure_wider() {
        let at = |s: &str, px: f32| line_width(s, px);
        assert!(at("Frame", 20.0) > at("Fram", 20.0));
        assert!(at("Frame", 40.0) > at("Frame", 20.0));
        assert_eq!(at("", 50.0), 0.0);
    }

    #[test]
    fn non_ascii_scripts_have_width_and_ink() {
        let mut cache = GlyphCache::new();
        for sample in ["naïve", "Straße", "Здравствуй", "Αθήνα", "¼ £ ¶ §"] {
            assert!(line_width(sample, 22.0) > 0.0, "{sample}");
            assert!(!layout_locked(&mut cache, sample, 22.0).glyphs.is_empty());
        }
    }

    #[test]
    fn missing_characters_still_draw_a_box() {
        let mut cache = GlyphCache::new();
        let boxed = layout_locked(&mut cache, "\u{4e2d}", 30.0);
        assert_eq!((boxed.glyphs.len(), boxed.line_count()), (1, 1));
        assert!(boxed.width() > 0.0);
        assert!(boxed.glyphs[0].coverage.iter().any(|&ink| ink > 0));
    }

    #[test]
    fn space_empty_outline_guard_returns_no_bitmap_but_advances() {
        let mut cache = GlyphCache::new();
        let spaced = layout_locked(&mut cache, "A B", 24.0);
        assert_eq!(spaced.glyphs.len(), 2);
        assert!(spaced.glyphs[1].x > spaced.glyphs[0].x + spaced.glyphs[0].w as i32);
    }

    #[test]
    fn lines_split_on_newlines_with_or_without_cr() {
        assert_eq!(split_lines(""), vec![""]);
        assert_eq!(split_lines("a\nb"), vec!["a", "b"]);
        assert_eq!(split_lines("a\r\nb"), vec!["a", "b"]);
        assert_eq!(split_lines("a\n"), vec!["a", ""]);
        assert_eq!(split_lines("\n\n"), vec!["", "", ""]);
        assert_eq!(split_lines("a\r\r\nb\rc"), vec!["a\r", "b\rc"]);
    }

    #[test]
    fn backspace_takes_whole_flags_and_emoji_sequences() {
        let flag = "\u{1F1EE}\u{1F1F3}";
        assert_eq!(grapheme_count(&format!("hi{flag}")), 3);
        assert_eq!(
            backspace(&format!("hi{flag}")),
            (Some(flag.to_owned()), "hi".to_owned())
        );

        let coder = "\u{1F469}\u{200D}\u{1F4BB}";
        assert_eq!(backspace(&format!("x{coder}")).1, "x");
    }

    #[test]
    fn input_keeps_text_and_line_breaks_only() {
        assert_eq!(sanitize_input("é"), "é");
        assert_eq!(sanitize_input("añ日"), "añ日");
        assert_eq!(sanitize_input("\u{8}"), "");
        assert_eq!(sanitize_input("\u{1b}"), "");
        assert_eq!(sanitize_input("\t"), "");
        assert_eq!(sanitize_input(" "), " ");
        assert_eq!(sanitize_input("a\r\nb"), "a\nb");
        assert_eq!(sanitize_input("a\rb"), "a\nb");
        assert_eq!(sanitize_input("a\nb"), "a\nb");
        assert_eq!(sanitize_input("a\r\r\nb"), "a\n\nb");
        assert_eq!(sanitize_input("a\n\rb"), "a\n\nb");
        assert_eq!(sanitize_input("\r\n\r\n"), "\n\n");
        assert_eq!(sanitize_input("a\r\u{7}\nb"), "a\n\nb");
    }

    #[test]
    fn layout_matches_the_widths_text_has_always_had() {
        let sample =
            "Frame Fang 1.7: naive naïve Straße Здравствуй Αθήνα ¼ £ ¶ § AVAWAY To Ty 0123456789";
        for (px, width) in [
            (12.0, 503.652),
            (14.0, 587.594),
            (21.0, 881.391),
            (28.0, 1175.188),
            (42.0, 1762.782),
        ] {
            let got = line_width(sample, px);
            assert!((got - width).abs() < 0.01, "{px} px: {got} vs {width}");
        }
    }

    #[test]
    fn a_layout_while_a_worker_holds_the_cache_returns_at_once_with_the_same_pixels() {
        let shared = Arc::new(Mutex::new(GlyphCache::new()));
        let sample = "Held 9";
        let cached = {
            let _ = layout_with(&shared, sample, 31.0);
            layout_with(&shared, sample, 31.0)
        };
        let uncached = layout_uncached(sample, 31.0);
        let (held_tx, held_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let lock_ref = Arc::clone(&shared);
        let worker = std::thread::spawn(move || {
            let _held = lock_ref.lock().unwrap();
            held_tx.send(()).unwrap();
            let _ = done_rx.recv_timeout(std::time::Duration::from_secs(10));
        });
        held_rx.recv().unwrap();
        let start = std::time::Instant::now();
        let meanwhile = layout_with(&shared, sample, 31.0);
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
        assert_eq!(trim_with(&shared), None);
        done_tx.send(()).unwrap();
        worker.join().unwrap();
        same_glyphs(&meanwhile, &cached);
        same_glyphs(&meanwhile, &uncached);
    }

    #[test]
    fn the_cache_stays_inside_its_budget_at_the_largest_size() {
        let mut cache = GlyphCache::new();
        let block = layout_locked(&mut cache, "WMQ@&%#gjy", MAX_PX);
        assert!(block.glyphs.iter().map(|g| g.w * g.h).sum::<usize>() > 600_000);
        let mut small = GlyphCache::with_budget(600_000);
        for c in "WMQ@&%#gjyABCDEFGH".chars() {
            layout_locked(&mut small, &c.to_string(), MAX_PX);
        }
        assert!(small.entry_bytes() <= 600_000, "{}", small.entry_bytes());
        assert!(small.len() < 18);
        let gid = font().charmap().map('W').unwrap_or(GlyphId::NOTDEF);
        let once = {
            let mut c = GlyphCache::new();
            c.rasterized(gid, 20.0, 0, 18.0);
            c.entry_bytes()
        };
        let mut c = GlyphCache::new();
        let g = c.rasterized(gid, 20.0, 0, 18.0);
        c.glyphs.insert((gid.to_u32(), 20f32.to_bits(), 0), g, once);
        assert_eq!(c.entry_bytes(), once);
        assert!(c.trim() > 0);
    }

    #[test]
    fn cached_glyphs_match_fresh_ones() {
        let mut cache = GlyphCache::new();
        let first = layout_locked(&mut cache, "Caché ✓", 26.0);
        let second = layout_locked(&mut cache, "Caché ✓", 26.0);
        same_glyphs(&first, &second);
    }
}
