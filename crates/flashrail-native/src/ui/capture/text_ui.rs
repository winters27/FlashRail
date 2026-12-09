//! The app's own words (labels, buttons, menus, titles) in Geist.
//!
//! - **Faces.** Geist Regular, Medium, SemiBold and Bold from
//!   `flashrail_core::markup::fonts`; characters Geist lacks fall back to Noto
//!   Sans (SemiBold subset at weight 500 and up). Greek is always Noto, so a
//!   word never mixes faces.
//! - **Shaping.** Geist's standard ligatures (`fi`, `fl`, `tt`, arrows),
//!   tabular digits when asked for, and GPOS kerning from [`tables`].
//! - **Rasterizing.** Outlines hinted by skrifa's TrueType interpreter
//!   (vertical only) at one of four subpixel x positions (whole pixels above
//!   48 px) on a whole-pixel baseline, rasterized with `zeno::Mask`
//!   (`Origin::TopLeft`, `-y` flip).
//!
//! Caches live in `thread_local!` storage with a 16 MB bitmap budget so there
//! are no module-global `static` locks or atomics.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::Arc;

use flashrail_core::display_map::to_device;
use flashrail_core::markup::fonts::{
    GEIST_BOLD, GEIST_MEDIUM, GEIST_REGULAR, GEIST_SEMIBOLD, NOTO_SANS_REGULAR,
    NOTO_SANS_SEMIBOLD_SUBSET,
};
use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{
    DrawSettings, Engine, HintingInstance, HintingOptions, OutlinePen, SmoothMode, Target,
};
use skrifa::raw::TableProvider;
use skrifa::{FontRef, GlyphId, MetadataProvider};
use zeno::{Command, Format, Mask, Origin, Point, Vector};

use crate::ui::capture::geist_tables::{self as tables, FaceTables, Sub};
use crate::ui::capture::pixels::{mix, on_device, table_bytes, Lru, PixelWriter};

/// How heavy the letters are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Weight {
    Regular,
    Medium,
    SemiBold,
    Bold,
}

/// UI text settings: size in px/em, weight, extra letter spacing in em, and tabular digits.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Style {
    pub px: f32,
    pub weight: Weight,
    pub tracking: f32,
    pub tabular: bool,
}

impl Style {
    pub const fn new(px: f32, weight: Weight) -> Style {
        Style {
            px,
            weight,
            tracking: 0.0,
            tabular: false,
        }
    }
    pub const fn tracked(self, em: f32) -> Style {
        Style {
            tracking: em,
            ..self
        }
    }
    pub const fn tabular(self) -> Style {
        Style {
            tabular: true,
            ..self
        }
    }
}

/// How coverage becomes opacity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Curve {
    /// Light text on a dark surface: thickened as Chrome draws it.
    Light,
    /// Dark text on a light surface.
    Linear,
}

/// Font face variants indexed 0..=5.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Face {
    Geist(Weight),
    Noto,
    NotoSemi,
}

impl Face {
    fn index(self) -> usize {
        match self {
            Face::Geist(Weight::Regular) => 0,
            Face::Geist(Weight::Medium) => 1,
            Face::Geist(Weight::SemiBold) => 2,
            Face::Geist(Weight::Bold) => 3,
            Face::Noto => 4,
            Face::NotoSemi => 5,
        }
    }

    fn data(self) -> &'static [u8] {
        match self {
            Face::Geist(Weight::Regular) => GEIST_REGULAR,
            Face::Geist(Weight::Medium) => GEIST_MEDIUM,
            Face::Geist(Weight::SemiBold) => GEIST_SEMIBOLD,
            Face::Geist(Weight::Bold) => GEIST_BOLD,
            Face::Noto => NOTO_SANS_REGULAR,
            Face::NotoSemi => NOTO_SANS_SEMIBOLD_SUBSET,
        }
    }

    fn tables(self) -> Option<&'static FaceTables> {
        match self {
            Face::Geist(Weight::Regular) => Some(&tables::REGULAR),
            Face::Geist(Weight::Medium) => Some(&tables::MEDIUM),
            Face::Geist(Weight::SemiBold) => Some(&tables::SEMIBOLD),
            Face::Geist(Weight::Bold) => Some(&tables::BOLD),
            _ => None,
        }
    }
}

fn with_fonts<R>(f: impl FnOnce(&[FontRef<'static>; 6]) -> R) -> R {
    thread_local! {
        static FONTS: [FontRef<'static>; 6] = [
            Face::Geist(Weight::Regular),
            Face::Geist(Weight::Medium),
            Face::Geist(Weight::SemiBold),
            Face::Geist(Weight::Bold),
            Face::Noto,
            Face::NotoSemi,
        ].map(|face| FontRef::from_index(face.data(), 0).expect("a built-in font is damaged"));
    }
    FONTS.with(f)
}

#[inline]
fn glyph_id(font: &FontRef<'_>, c: char) -> u16 {
    font.charmap().map(c).map_or(0, |g| g.to_u32() as u16)
}

#[inline]
fn units_per_em(font: &FontRef<'_>) -> f32 {
    font.head()
        .map(|h| h.units_per_em() as f32)
        .unwrap_or(1000.0)
}

#[inline]
fn advance_unscaled(font: &FontRef<'_>, id: u16) -> f32 {
    font.hmtx()
        .ok()
        .and_then(|t| t.advance(GlyphId::new(id as u32)))
        .unwrap_or(0) as f32
}

/// Greek is always drawn by Noto (Geist has only a few Greek letters).
fn greek(c: char) -> bool {
    matches!(c as u32, 0x0370..=0x03FF | 0x1F00..=0x1FFF)
}

fn pick(fonts: &[FontRef<'static>; 6], c: char, weight: Weight) -> (Face, u16) {
    let geist = Face::Geist(weight);
    if !greek(c) {
        let id = glyph_id(&fonts[geist.index()], c);
        if id != 0 {
            return (geist, id);
        }
    }
    if weight != Weight::Regular {
        let id = glyph_id(&fonts[Face::NotoSemi.index()], c);
        if id != 0 {
            return (Face::NotoSemi, id);
        }
    }
    (Face::Noto, glyph_id(&fonts[Face::Noto.index()], c))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placed {
    pub face: Face,
    pub glyph: u16,
    pub x: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub glyphs: Vec<Placed>,
    pub width: f32,
}

fn apply_liga(t: &FaceTables, ids: &mut Vec<u16>) {
    let mut out = Vec::with_capacity(ids.len());
    let mut i = 0;
    while i < ids.len() {
        let hit = t
            .liga
            .iter()
            .find(|l| l.first == ids[i] && ids[i + 1..].starts_with(l.rest));
        match hit {
            Some(l) => {
                out.push(l.glyph);
                i += 1 + l.rest.len();
            }
            None => {
                out.push(ids[i]);
                i += 1;
            }
        }
    }
    *ids = out;
}

fn tnum(t: &FaceTables, id: u16) -> u16 {
    t.tnum
        .binary_search_by_key(&id, |&(a, _)| a)
        .map_or(id, |i| t.tnum[i].1)
}

fn class_of(list: &[(u16, u16)], g: u16) -> u16 {
    list.binary_search_by_key(&g, |&(a, _)| a)
        .map_or(0, |i| list[i].1)
}

fn kern(t: &FaceTables, left: u16, right: u16) -> i32 {
    let mut total = 0;
    for lookup in t.kern {
        for sub in lookup.iter() {
            match sub {
                Sub::Pairs(pairs) => {
                    if let Ok(i) = pairs.binary_search_by(|p| (p.0, p.1).cmp(&(left, right))) {
                        total += pairs[i].2 as i32;
                        break;
                    }
                }
                Sub::Classes(c) => {
                    if c.coverage.binary_search(&left).is_ok() {
                        let (c1, c2) = (class_of(c.class1, left), class_of(c.class2, right));
                        total +=
                            c.values[c1 as usize * c.class2_count as usize + c2 as usize] as i32;
                        break;
                    }
                }
            }
        }
    }
    total
}

/// Shape `text` (one line) in `style`.
pub fn shape(text: &str, style: Style) -> Line {
    with_fonts(|fonts| {
        let mut runs: Vec<(Face, Vec<u16>)> = Vec::new();
        for c in text.chars().filter(|c| !c.is_control()) {
            let mark = matches!(
                c as u32,
                0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F
            );
            let in_letter_face = runs
                .last()
                .filter(|_| mark)
                .map(|(f, _)| (*f, glyph_id(&fonts[f.index()], c)))
                .filter(|(_, g)| *g != 0);
            let (face, id) = in_letter_face.unwrap_or_else(|| pick(fonts, c, style.weight));
            match runs.last_mut() {
                Some((f, ids)) if *f == face => ids.push(id),
                _ => runs.push((face, vec![id])),
            }
        }
        let mut glyphs = Vec::with_capacity(text.len());
        let mut pen = 0.0f32;
        let track = style.tracking * style.px;
        for (face, mut ids) in runs {
            let font = &fonts[face.index()];
            let scale = style.px / units_per_em(font);
            if let Some(t) = face.tables() {
                apply_liga(t, &mut ids);
                if style.tabular {
                    for id in ids.iter_mut() {
                        *id = tnum(t, *id);
                    }
                }
            }
            let mut before: Option<u16> = None;
            for id in ids {
                if let (Some(t), Some(left)) = (face.tables(), before) {
                    pen += kern(t, left, id) as f32 * scale;
                }
                glyphs.push(Placed {
                    face,
                    glyph: id,
                    x: pen,
                });
                pen += advance_unscaled(font, id) * scale + track;
                before = Some(id);
            }
        }
        Line {
            glyphs,
            width: pen.max(0.0),
        }
    })
}

pub fn width(text: &str, style: Style) -> f32 {
    shape(text, style).width
}

pub fn ascent(style: Style) -> f32 {
    1.005 * style.px
}

pub fn line_height(style: Style) -> f32 {
    (1.005 * style.px).round() + (0.295 * style.px).round()
}

pub fn fit_end(text: &str, style: Style, max: f32) -> String {
    if width(text, style) <= max {
        return text.to_owned();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut keep = chars.len();
    while keep > 0 {
        keep -= 1;
        let candidate: String = chars[..keep]
            .iter()
            .collect::<String>()
            .trim_end()
            .to_owned()
            + "\u{2026}";
        if width(&candidate, style) <= max {
            return candidate;
        }
    }
    if width("\u{2026}", style) <= max {
        "\u{2026}".to_owned()
    } else {
        String::new()
    }
}

pub fn fit_middle(text: &str, style: Style, max: f32) -> String {
    if width(text, style) <= max {
        return text.to_owned();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut kept = chars.len().saturating_sub(1);
    while kept > 0 {
        let from_end = (kept * 2 / 3).max(1).min(kept);
        let from_start = kept - from_end;
        let candidate: String = chars[..from_start]
            .iter()
            .chain(std::iter::once(&'\u{2026}'))
            .chain(chars[chars.len() - from_end..].iter())
            .collect();
        if width(&candidate, style) <= max {
            return candidate;
        }
        kept -= 1;
    }
    if width("\u{2026}", style) <= max {
        "\u{2026}".to_owned()
    } else {
        String::new()
    }
}

struct Bitmap {
    left: i32,
    top: i32,
    w: usize,
    h: usize,
    cov: Vec<u8>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    face: Face,
    glyph: u16,
    px: u32,
    sub: u8,
}

const CACHE_BUDGET: usize = 16 << 20;
const HINTING_KEPT: usize = 96;
const HINTING_BYTES: usize = 32 << 10;

type Hinting = HashMap<(Face, u32), Option<Arc<HintingInstance>>>;

pub struct GlyphCache {
    glyphs: Lru<Key, Arc<Bitmap>>,
    hinting: Hinting,
    shared: bool,
}

impl GlyphCache {
    fn new(shared: bool) -> GlyphCache {
        GlyphCache {
            glyphs: Lru::new(CACHE_BUDGET),
            hinting: HashMap::new(),
            shared,
        }
    }

    pub fn bytes(&self) -> usize {
        self.glyphs.bytes()
            + self.hinting.values().flatten().count() * HINTING_BYTES
            + table_bytes(
                self.hinting.capacity(),
                std::mem::size_of::<((Face, u32), Option<Arc<()>>)>(),
            )
    }

    fn empty(&mut self) -> usize {
        let hinting = self.bytes() - self.glyphs.bytes();
        let freed = self.glyphs.empty(|b| Arc::strong_count(b) == 1) + hinting;
        self.hinting = HashMap::new();
        freed
    }
}

thread_local! {
    static LOCAL_CACHE: RefCell<GlyphCache> = RefCell::new(GlyphCache::new(true));
    static LOCAL_BYTES: Cell<usize> = const { Cell::new(0) };
    static LOCAL_INSERTS: Cell<u64> = const { Cell::new(0) };
    static LIGHT_CURVE: [u8; 256] = {
        let mut t = [0u8; 256];
        for (i, v) in t.iter_mut().enumerate() {
            *v = (255.0 * (i as f32 / 255.0).powf(1.0 / 2.5) + 0.5) as u8;
        }
        t
    };
}

fn with_cache<R>(f: impl FnOnce(&mut GlyphCache) -> R) -> R {
    LOCAL_CACHE.with(|cell| match cell.try_borrow_mut() {
        Ok(mut c) => f(&mut c),
        Err(_) => f(&mut GlyphCache::new(false)),
    })
}

pub fn raster_count() -> u64 {
    LOCAL_INSERTS.with(|c| c.get())
}

pub fn cache_bytes() -> usize {
    LOCAL_BYTES.with(|b| b.get())
}

pub fn trim() -> Option<usize> {
    LOCAL_CACHE.with(|cell| {
        let Ok(mut c) = cell.try_borrow_mut() else {
            return None;
        };
        let freed = c.empty();
        LOCAL_BYTES.with(|b| b.set(c.bytes()));
        Some(freed)
    })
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

    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.commands
            .push(Command::QuadTo(Point::new(cx, -cy), Point::new(x, -y)));
    }

    fn curve_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
        self.commands.push(Command::CurveTo(
            Point::new(ax, -ay),
            Point::new(bx, -by),
            Point::new(x, -y),
        ));
    }

    fn close(&mut self) {
        self.commands.push(Command::Close);
    }
}

fn hinting(c: &mut GlyphCache, face: Face, px: f32) -> Option<Arc<HintingInstance>> {
    if let Some(h) = c.hinting.get(&(face, px.to_bits())) {
        return h.clone();
    }
    if c.hinting.len() >= HINTING_KEPT {
        c.hinting.clear();
    }
    let made = with_fonts(|fonts| {
        let f = &fonts[face.index()];
        let options = HintingOptions {
            engine: Engine::Interpreter,
            target: Target::Smooth {
                mode: SmoothMode::Normal,
                symmetric_rendering: true,
                preserve_linear_metrics: true,
            },
        };
        HintingInstance::new(
            &f.outline_glyphs(),
            Size::new(px),
            LocationRef::default(),
            options,
        )
        .ok()
        .map(Arc::new)
    });
    c.hinting.insert((face, px.to_bits()), made.clone());
    made
}

fn rasterize(c: &mut GlyphCache, key: Key) -> Bitmap {
    let empty = Bitmap {
        left: 0,
        top: 0,
        w: 0,
        h: 0,
        cov: Vec::new(),
    };
    let px = f32::from_bits(key.px);
    let hint = hinting(c, key.face, px);
    let mut pen = ZenoPen::new();
    let drawn = with_fonts(|fonts| {
        let font = &fonts[key.face.index()];
        let outlines = font.outline_glyphs();
        let Some(glyph) = outlines.get(GlyphId::new(key.glyph as u32)) else {
            return Err(());
        };
        match hint {
            Some(ref h) => glyph
                .draw(DrawSettings::hinted(h, false), &mut pen)
                .map_err(|_| ()),
            None => glyph
                .draw(
                    DrawSettings::unhinted(Size::new(px), LocationRef::default()),
                    &mut pen,
                )
                .map_err(|_| ()),
        }
    });
    if drawn.is_err() || pen.commands.is_empty() {
        return empty;
    }
    let dx = (key.sub.min(3) as f32) / 4.0;
    let mut mask = Mask::new(&pen.commands[..]);
    mask.origin(Origin::TopLeft)
        .format(Format::Alpha)
        .offset(Vector::new(dx, 0.0));
    let (cov, placement) = mask.render();
    let (w, h) = (placement.width as usize, placement.height as usize);
    if w == 0 || h == 0 || w * h > (4 << 20) || cov.len() < w * h {
        return empty;
    }
    Bitmap {
        left: placement.left,
        top: placement.top,
        w,
        h,
        cov,
    }
}

fn bitmap(c: &mut GlyphCache, key: Key) -> Arc<Bitmap> {
    if let Some(b) = c.glyphs.get(&key) {
        return b.clone();
    }
    let fresh = Arc::new(rasterize(c, key));
    let bytes = 16 + std::mem::size_of::<Bitmap>() + fresh.cov.capacity();
    c.glyphs.insert(key, fresh.clone(), bytes);
    if c.shared {
        LOCAL_INSERTS.with(|ins| ins.set(ins.get() + 1));
        LOCAL_BYTES.with(|b| b.set(c.bytes()));
    }
    fresh
}

pub fn draw(
    out: &mut dyn PixelWriter,
    x: f32,
    baseline: i32,
    text: &str,
    style: Style,
    color: u32,
    curve: Curve,
) -> f32 {
    let line = shape(text, style);
    draw_line(out, x, baseline, &line, style, color, curve);
    line.width
}

pub fn draw_top(
    out: &mut dyn PixelWriter,
    x: f32,
    top: i32,
    text: &str,
    style: Style,
    color: u32,
    curve: Curve,
) -> f32 {
    draw(
        out,
        x,
        top + ascent(style).round() as i32,
        text,
        style,
        color,
        curve,
    )
}

pub fn draw_line(
    out: &mut dyn PixelWriter,
    x: f32,
    baseline: i32,
    line: &Line,
    style: Style,
    color: u32,
    curve: Curve,
) {
    with_cache(|c| draw_line_locked(c, out, x, baseline, line, style, color, curve));
}

#[allow(clippy::too_many_arguments)]
pub fn draw_line_locked(
    c: &mut GlyphCache,
    out: &mut dyn PixelWriter,
    x: f32,
    baseline: i32,
    line: &Line,
    style: Style,
    color: u32,
    curve: Curve,
) {
    let drawn = on_device(out, |dev, s, origin| {
        let device_style = Style {
            px: style.px * s,
            ..style
        };
        let at_x = origin.0 as f32 + x * s;
        let base = origin.1 + to_device(baseline as f32, s);
        draw_glyphs(c, dev, line, s, at_x, base, device_style, color, curve);
    });
    if drawn.is_none() {
        draw_glyphs(c, out, line, 1.0, x, baseline, style, color, curve);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_glyphs(
    c: &mut GlyphCache,
    out: &mut dyn PixelWriter,
    line: &Line,
    scale: f32,
    x: f32,
    baseline: i32,
    style: Style,
    color: u32,
    curve: Curve,
) {
    let (fw, fh) = out.size();
    let whole = style.px > 48.0;
    LIGHT_CURVE.with(|table| {
        for g in &line.glyphs {
            let at = x + g.x * scale;
            let (ix, sub) = if whole {
                (at.round() as i32, 0)
            } else {
                let floor = at.floor();
                let s = ((at - floor) * 4.0).round() as i32;
                if s == 4 {
                    (floor as i32 + 1, 0)
                } else {
                    (floor as i32, s as u8)
                }
            };
            let b = bitmap(
                c,
                Key {
                    face: g.face,
                    glyph: g.glyph,
                    px: style.px.to_bits(),
                    sub,
                },
            );
            for row in 0..b.h as i32 {
                let y = baseline + b.top + row;
                if y < 0 || y >= fh {
                    continue;
                }
                for col in 0..b.w as i32 {
                    let px = ix + b.left + col;
                    if px < 0 || px >= fw {
                        continue;
                    }
                    let cov = b.cov[(row as usize) * b.w + col as usize];
                    if cov == 0 {
                        continue;
                    }
                    let a = if curve == Curve::Light {
                        table[cov as usize]
                    } else {
                        cov
                    } as u32;
                    let under = out.read(px, y);
                    out.put(px, y, mix(under, color, a));
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::capture::pixels::{Pixels, Scaled};

    const BODY: Style = Style::new(13.0, Weight::Regular);

    fn sha256_hex(data: &[u8]) -> String {
        const K: [u32; 64] = [
            0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
            0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
            0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
            0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
            0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
            0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
            0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
            0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
            0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
            0xc67178f2,
        ];
        let mut h: [u32; 8] = [
            0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
            0x5be0cd19,
        ];
        let bit_len = (data.len() as u64) * 8;
        let mut msg = Vec::with_capacity((data.len() + 9 + 63) & !63);
        msg.extend_from_slice(data);
        msg.push(0x80);
        while (msg.len() % 64) != 56 {
            msg.push(0);
        }
        msg.extend_from_slice(&bit_len.to_be_bytes());
        for chunk in msg.chunks_exact(64) {
            let mut w = [0u32; 64];
            for (i, word) in chunk.chunks_exact(4).enumerate() {
                w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
            }
            for i in 16..64 {
                let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
                let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
                w[i] = w[i - 16]
                    .wrapping_add(s0)
                    .wrapping_add(w[i - 7])
                    .wrapping_add(s1);
            }
            let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
            for i in 0..64 {
                let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
                let ch = (e & f) ^ ((!e) & g);
                let temp1 = hh
                    .wrapping_add(s1)
                    .wrapping_add(ch)
                    .wrapping_add(K[i])
                    .wrapping_add(w[i]);
                let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
                let maj = (a & b) ^ (a & c) ^ (b & c);
                let temp2 = s0.wrapping_add(maj);
                hh = g;
                g = f;
                f = e;
                e = d.wrapping_add(temp1);
                d = c;
                c = b;
                b = a;
                a = temp1.wrapping_add(temp2);
            }
            for (slot, delta) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
                *slot = slot.wrapping_add(delta);
            }
        }
        h.iter().map(|v| format!("{v:08x}")).collect()
    }

    #[test]
    fn line_heights_match_chrome() {
        let h = |px: f32| line_height(Style::new(px, Weight::Regular));
        assert_eq!(
            (h(12.0), h(12.5), h(13.0), h(13.5), h(22.0)),
            (16.0, 17.0, 17.0, 18.0, 28.0)
        );
    }

    #[test]
    fn the_tables_match_the_fonts_they_came_from() {
        for (face, t) in [
            (GEIST_REGULAR, &tables::REGULAR),
            (GEIST_MEDIUM, &tables::MEDIUM),
            (GEIST_SEMIBOLD, &tables::SEMIBOLD),
            (GEIST_BOLD, &tables::BOLD),
        ] {
            let hex = sha256_hex(face);
            assert_eq!(
                hex, t.sha256,
                "the Geist fonts changed: regenerate geist_tables.rs"
            );
        }
    }

    #[test]
    fn tabular_digits_are_all_one_width() {
        let tab = BODY.tabular();
        assert!((width("11:11", tab) - width("00:00", tab)).abs() < 0.001);
        assert!((width("1", tab) - width("8", tab)).abs() < 0.001);
        assert!((width("1111", BODY) - width("0000", BODY)).abs() > 0.5);
    }

    #[test]
    fn kerning_closes_the_classic_pairs() {
        for pair in ["AV", "To", "Ty", "eT"] {
            let (a, b): (String, String) = (pair[..1].into(), pair[1..].into());
            let apart = width(&a, BODY) + width(&b, BODY);
            assert!(
                width(pair, BODY) < apart - 0.2,
                "{pair}: {} vs {apart}",
                width(pair, BODY)
            );
        }
    }

    #[test]
    fn widths_match_what_chrome_measured() {
        let cases = [
            ("Settings", Style::new(13.5, Weight::SemiBold), 54.324),
            (
                "Start with Windows",
                Style::new(13.5, Weight::Medium),
                123.525,
            ),
            ("Snapflare", Style::new(14.0, Weight::SemiBold), 65.408),
            ("eT AV To Ty 0123456789", BODY, 144.040),
        ];
        for (text, style, chrome) in cases {
            let w = width(text, style);
            assert!((w - chrome).abs() < 0.01, "{text}: {w} vs Chrome {chrome}");
        }
    }

    #[test]
    fn ligatures_join_and_greek_is_always_noto() {
        let fl = shape("fl", BODY);
        assert_eq!(fl.glyphs.len(), 1, "fl is one ligature glyph");
        let greek = shape("Ωμέγα", Style::new(13.0, Weight::SemiBold));
        assert!(
            greek.glyphs.iter().all(|g| g.face == Face::NotoSemi),
            "{greek:?}"
        );
        let plain = shape("Ωμέγα", BODY);
        assert!(plain.glyphs.iter().all(|g| g.face == Face::Noto));
        assert!(shape("Snap", BODY)
            .glyphs
            .iter()
            .all(|g| g.face == Face::Geist(Weight::Regular)));
    }

    #[test]
    fn tracking_follows_every_glyph() {
        let tracked = BODY.tracked(0.1);
        assert!((width("abc", tracked) - width("abc", BODY) - 3.0 * 1.3).abs() < 0.001);
    }

    #[test]
    fn text_is_fitted_with_an_ellipsis() {
        let s = Style::new(12.0, Weight::Regular);
        let long = "C:\\Users\\someone\\Pictures\\Screenshots\\shot.png";
        let end = fit_end(long, s, 80.0);
        assert!(end.ends_with('\u{2026}') && width(&end, s) <= 80.0, "{end}");
        let mid = fit_middle(long, s, 120.0);
        assert!(
            mid.contains('\u{2026}') && mid.ends_with("shot.png") && width(&mid, s) <= 120.0,
            "{mid}"
        );
        assert_eq!(fit_end("short", s, 200.0), "short");
    }

    #[test]
    fn drawing_inks_the_box_and_a_second_frame_rasterizes_nothing() {
        let style = Style::new(13.5, Weight::SemiBold);
        let line = shape("Settings", style);
        assert!(line.width > 50.0);
        let baseline = 4 + ascent(style).round() as i32;
        let mut cache = GlyphCache::new(false);
        let frame = |cache: &mut GlyphCache| {
            let mut buf = vec![0x141417u32; 120 * 30];
            draw_line_locked(
                cache,
                &mut Pixels::new(&mut buf, 120, 30),
                4.0,
                baseline,
                &line,
                style,
                0xEDEDEF,
                Curve::Light,
            );
            buf
        };
        let buf = frame(&mut cache);
        let inked = buf.iter().filter(|&&c| c != 0x141417).count();
        assert!(inked > 100, "only {inked} pixels inked");
        let before = cache.glyphs.len();
        assert!(before > 0);
        let again = frame(&mut cache);
        assert_eq!(
            cache.glyphs.len(),
            before,
            "the second frame came from the cache"
        );
        assert_eq!(buf, again);
    }

    #[test]
    fn a_draw_while_the_cache_is_held_returns_at_once_with_the_same_pixels() {
        let style = Style::new(14.5, Weight::Medium);
        let frame = |f: &dyn Fn(&mut Pixels)| {
            let mut buf = vec![0x141417u32; 160 * 30];
            f(&mut Pixels::new(&mut buf, 160, 30));
            buf
        };
        let line = shape("Held glyphs 0123", style);
        let cached = {
            frame(&|p| draw_line(p, 3.25, 20, &line, style, 0xEDEDEF, Curve::Light));
            frame(&|p| draw_line(p, 3.25, 20, &line, style, 0xEDEDEF, Curve::Light))
        };
        let uncached = frame(&|p| {
            draw_line_locked(
                &mut GlyphCache::new(false),
                p,
                3.25,
                20,
                &line,
                style,
                0xEDEDEF,
                Curve::Light,
            )
        });
        let (meanwhile, trim_res) = LOCAL_CACHE.with(|cell| {
            let _held = cell.borrow_mut();
            let drawn = frame(&|p| draw_line(p, 3.25, 20, &line, style, 0xEDEDEF, Curve::Light));
            let trimmed = trim();
            (drawn, trimmed)
        });
        assert_eq!(
            trim_res, None,
            "a trim while the cache is held returns None"
        );
        assert!(meanwhile == cached && meanwhile == uncached);
    }

    #[test]
    fn a_trim_empties_the_cache_and_the_next_draw_is_the_same() {
        let style = Style::new(17.0, Weight::Bold);
        let line = shape("Trimmed", style);
        let mut c = GlyphCache::new(false);
        let draw_once = |c: &mut GlyphCache| {
            let mut buf = vec![0u32; 120 * 30];
            draw_line_locked(
                c,
                &mut Pixels::new(&mut buf, 120, 30),
                2.0,
                20,
                &line,
                style,
                0xFFFFFF,
                Curve::Linear,
            );
            buf
        };
        let before = draw_once(&mut c);
        let held = c.bytes();
        assert!(held > 6 * 16 && !c.hinting.is_empty());
        assert_eq!(
            c.empty(),
            held,
            "nothing else holds a bitmap, so all of it goes"
        );
        assert_eq!((c.bytes(), c.glyphs.len(), c.hinting.len()), (0, 0, 0));
        assert_eq!(draw_once(&mut c), before);
    }

    #[test]
    fn a_scaled_frame_draws_text_at_its_device_size() {
        let style = Style::new(13.0, Weight::Medium);
        let line = shape("Settings 0123", style);
        let mut c = GlyphCache::new(false);
        let mut scaled = vec![0x101012u32; 240 * 60];
        {
            let mut dev = Pixels::new(&mut scaled, 240, 60);
            let mut out = Scaled::new(&mut dev, 2.0);
            draw_line_locked(
                &mut c,
                &mut out,
                3.25,
                20,
                &line,
                style,
                0xFFFFFF,
                Curve::Light,
            );
        }
        let mut direct = vec![0x101012u32; 240 * 60];
        let big = Style { px: 26.0, ..style };
        draw_line_locked(
            &mut c,
            &mut Pixels::new(&mut direct, 240, 60),
            6.5,
            40,
            &shape("Settings 0123", big),
            big,
            0xFFFFFF,
            Curve::Light,
        );
        assert!(scaled == direct, "the 2x line is the line set at 26 px");
        let mut small = vec![0x101012u32; 120 * 30];
        draw_line_locked(
            &mut c,
            &mut Pixels::new(&mut small, 120, 30),
            3.25,
            20,
            &line,
            style,
            0xFFFFFF,
            Curve::Light,
        );
        let stretched: Vec<u32> = (0..240 * 60)
            .map(|i| small[(i / 240 / 2) * 120 + (i % 240) / 2])
            .collect();
        assert!(stretched != scaled, "not the 1x pixels stretched");
    }

    #[test]
    fn the_light_curve_thickens_partial_coverage() {
        LIGHT_CURVE.with(|t| {
            assert_eq!((t[0], t[255]), (0, 255));
            assert_eq!(t[128], 194);
            assert!(t.windows(2).all(|w| w[0] <= w[1]));
        });
    }
}
