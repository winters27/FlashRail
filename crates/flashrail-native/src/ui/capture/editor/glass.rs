//! The editor's chrome in the look (board: Editor, 2026-11-20), always Mono
//! on Soft (`Look::EDITOR`) so a screenshot's chrome looks the same whatever
//! the settings: glass panels, buttons, tips with keycaps, notice bars, the
//! size chip and the selection.
//!
//! In the editor window nothing casts a shadow: past a panel it would land
//! on the cut-away canvas and show as a dark box.

use crate::ui::capture::pixels::{mix, PixelWriter};
use crate::ui::capture::text_ui::{self as ui, Curve, Style, Weight};

use crate::ui::capture::backdrop::look::paint::{self as lp, BoxSpec, Rgba};
use crate::ui::capture::backdrop::look::widgets::{self, Key, Sprites, State};
use crate::ui::capture::backdrop::look::{text, Look};

pub(super) const LOOK: Look = Look::EDITOR;

thread_local! {
    /// The editor's sprites (it draws on the loop thread only).
    static CACHE: std::cell::RefCell<Sprites> = std::cell::RefCell::new(Sprites::default());
    /// Glass panels by width, height, radius and shadow.
    static GLASS: std::cell::RefCell<lp::Cache<(i32, i32, u32, bool)>> = std::cell::RefCell::new(lp::Cache::default());
    /// The editor's own small surfaces (`Extra`).
    static EXTRA: std::cell::RefCell<lp::Cache<Extra>> = std::cell::RefCell::new(lp::Cache::default());
}

/// Surfaces only the editor draws, kept like the look's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Extra {
    /// A glass panel's shadow alone, by width, height and radius bits.
    Shadow(i32, i32, u32),
    /// A slider's 4 px track, by width.
    Track(i32),
    /// A slider's value bubble, by width.
    Bubble(i32),
    /// A color swatch: its side, its color, picked, hovered.
    Swatch(i32, u32, bool, bool),
    /// The picked ring around a box: width, height, radius bits.
    Ring(i32, i32, u32),
    /// A part's dot in its white rim: side, color.
    Rim(i32, u32),
    /// A Step shape tile's face: width, height.
    StepTile(i32, i32),
}

/// The editor's sprite caches together: their bytes, and how many sprites
/// they have made.
pub(crate) fn caches_bytes() -> usize {
    CACHE.with(|c| c.borrow().bytes())
        + GLASS.with(|c| c.borrow().bytes())
        + EXTRA.with(|c| c.borrow().bytes())
}

pub(crate) fn caches_inserts() -> u64 {
    CACHE.with(|c| c.borrow().inserts)
        + GLASS.with(|c| c.borrow().inserts)
        + EXTRA.with(|c| c.borrow().inserts)
}

/// Lets every cached sprite go, storage and all; the next frame makes what
/// it draws again. The bytes released.
pub(crate) fn empty_caches() -> usize {
    let freed = caches_bytes();
    CACHE.with(|c| c.replace(Sprites::default()));
    GLASS.with(|c| c.replace(lp::Cache::default()));
    EXTRA.with(|c| c.replace(lp::Cache::default()));
    freed
}

// The caches make their sprites at the scale of the frame asking (the
// session's chrome scale): a new scale lets what they kept go.

fn extra(key: Extra, k: f32, make: impl FnOnce() -> lp::Sprite) -> std::sync::Arc<lp::Sprite> {
    EXTRA.with(|c| {
        let mut c = c.borrow_mut();
        c.set_scale(k);
        c.get(&key, make)
    })
}

/// The surface for `key` at `k`, from the editor's cache.
fn sprite(key: Key, k: f32) -> std::sync::Arc<lp::Sprite> {
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        c.set_scale(k);
        match on_glass(key) {
            Some(face) => c.get(&(key, LOOK), || face.at(k).render()),
            None => widgets::sprite(&mut c, key, LOOK),
        }
    })
}

/// The editor's own faces for the small controls that sit on its glass (the
/// palette arrows and the eyedropper, the dock's chips, the keycaps): white
/// laid over what is under them instead of a fixed graphite, so they keep
/// their step above the glass over a dark, a bright or a busy picture
/// (polish pass 2026-11-29: once the glass came off black the fixed fills
/// vanished over busy captures and turned into pits over bright ones).
/// `None`: the look's own surface.
fn on_glass(key: Key) -> Option<BoxSpec> {
    use crate::ui::capture::backdrop::look::spectral::{self as sp, snap};
    let white = |a: f32| Rgba::white(a);
    match key {
        Key::Ghost { w, h, state } => {
            let a = match state {
                State::Rest => 0.055,
                State::Hover => 0.09,
                State::Pressed => 0.12,
                State::Disabled => 0.03,
            };
            let mut b = BoxSpec::new(
                w.max(1) as f32,
                h.max(1) as f32,
                snap::radius::CONTROL,
                white(a),
                white(a),
            );
            if state != State::Disabled {
                b.border = Some((white(snap::CONTROL_RING.0), white(snap::CONTROL_RING.1)));
            }
            Some(b)
        }
        Key::Chip {
            w,
            h,
            picked: false,
            state,
        } => {
            let a = match state {
                State::Rest => 0.04,
                State::Hover => 0.075,
                State::Pressed => 0.10,
                State::Disabled => 0.02,
            };
            Some(BoxSpec::new(
                w.max(1) as f32,
                h.max(1) as f32,
                crate::ui::capture::backdrop::look::radius::KEY,
                white(a),
                white(a),
            ))
        }
        Key::Key { w, h, .. } => {
            let mut b = BoxSpec::new(
                w.max(1) as f32,
                h.max(1) as f32,
                crate::ui::capture::backdrop::look::radius::KEY,
                white(0.04),
                white(0.04),
            );
            b.border = Some((Rgba::hex(sp::BORDER), Rgba::hex(sp::EDGE_LIT)));
            Some(b)
        }
        _ => None,
    }
}

fn glass_part(
    key: (i32, i32, u32, bool),
    k: f32,
    make: impl FnOnce() -> lp::Sprite,
) -> std::sync::Arc<lp::Sprite> {
    GLASS.with(|c| {
        let mut c = c.borrow_mut();
        c.set_scale(k);
        c.get(&key, make)
    })
}

/// `f` drawn on `out`'s device frame at full resolution, handed the frame's
/// scale and where `out`'s `(0, 0)` lies on it; at 1x on `out` itself, at
/// scale 1 and origin `(0, 0)`, so the same arithmetic serves both.
pub(crate) fn on_frame(
    out: &mut dyn PixelWriter,
    f: impl Fn(&mut dyn PixelWriter, f32, (i32, i32)),
) {
    if crate::ui::capture::pixels::on_device(out, |dev, s, o| f(dev, s, o)).is_none() {
        f(out, 1.0, (0, 0));
    }
}

/// The device length or coordinate of logical `v` at `s`.
pub(crate) fn td(v: i32, s: f32) -> i32 {
    flashrail_core::display_map::to_device(v as f32, s)
}

/// A hairline at `s`, in whole device pixels.
pub(crate) fn hair_px(s: f32) -> i32 {
    lp::hair(s) as i32
}

/// The logical rect `r` on a device frame at `s` whose logical `(0, 0)` is
/// `o`: its edges on the logical pixels' block edges.
pub(crate) fn dev_rect(r: (i32, i32, i32, i32), s: f32, o: (i32, i32)) -> (i32, i32, i32, i32) {
    let d = flashrail_core::display_map::to_device_rect(r, s);
    (d.0 + o.0, d.1 + o.1, d.2, d.3)
}

/// `draw` in a logical frame `size` big at `k` whose `(0, 0)` is the device
/// pixel `at` of `dev`, so a tag lands exactly flush with a line drawn in
/// device pixels. At 1x straight on `dev`, shifted, so the glass under it
/// blurs the frame's own neighbourhood as it always did.
pub(crate) fn at_device(
    dev: &mut dyn PixelWriter,
    k: f32,
    at: (i32, i32),
    size: (i32, i32),
    draw: impl FnOnce(&mut dyn PixelWriter, (i32, i32)),
) {
    if k == 1.0 {
        draw(dev, at);
        return;
    }
    let mut s = crate::ui::capture::pixels::Scaled::at(dev, k, at, size);
    draw(&mut s, (0, 0));
    // Nothing in a tag may be made for another scale or blended through
    // its logical blocks (the scale tests run in debug builds).
    debug_assert_eq!(
        s.counts(),
        (0, 0),
        "a tag drawn at {k} made something for another scale or blended through blocks"
    );
}

/// `rgb` at opacity `a` (0 to 255) over one pixel, ignored off the frame.
pub(crate) fn blend_at(out: &mut dyn PixelWriter, x: i32, y: i32, rgb: u32, a: u32) {
    let (fw, fh) = out.size();
    if x < 0 || y < 0 || x >= fw || y >= fh {
        return;
    }
    let u = out.read(x, y);
    out.put(x, y, mix(u, rgb, a));
}

/// A line one logical pixel across and `len` down from `(x, y)`, `rgb` at
/// `a` over what is there: a hairline at full resolution (the action row's
/// and the dock's separators).
pub(super) fn vline(out: &mut dyn PixelWriter, x: i32, y: i32, len: i32, rgb: u32, a: u32) {
    on_frame(out, |dev, s, o| {
        let (x0, y0, y1) = (o.0 + td(x, s), o.1 + td(y, s), o.1 + td(y + len, s));
        for row in y0..y1 {
            for col in x0..x0 + hair_px(s) {
                blend_at(dev, col, row, rgb, a);
            }
        }
    });
}

/// `r` filled with `rgb`, its edges whole device pixels: a hairline across
/// when it is one logical pixel across (the timeline's ticks).
pub(super) fn solid(out: &mut dyn PixelWriter, r: (i32, i32, i32, i32), rgb: u32) {
    on_frame(out, |dev, s, o| {
        let d = dev_rect(r, s, o);
        let w = if r.2 == 1 { hair_px(s) } else { d.2 };
        let h = if r.3 == 1 { hair_px(s) } else { d.3 };
        for row in d.1..d.1 + h {
            dev.fill_run(d.0, d.0 + w, row, rgb);
        }
    });
}

/// How far the overlay's glass blurs what is under it, in device pixels.
const BLUR_SIGMA: f32 = 12.0;

thread_local! {
    /// Whether this frame's glass blurs what is under it: Windows'
    /// transparency effects, read once a frame by the renderer
    /// ([`set_blur`]); off until then (tests draw solid glass unless they
    /// turn it on).
    static BLUR: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Set whether this frame's glass blurs what is under it.
pub(super) fn set_blur(on: bool) {
    BLUR.with(|b| b.set(on));
}
/// The overlay glass's quiet ring, and its silver top edge (Secondary, PLAN F7).
const RIM: f32 = 0.07;
const RIM_TOP: f32 = 0.12;

/// A glass panel (Secondary floating glass, radius 10, 6 for small ones):
/// its shadow over a capture, then what lies under it in the frame (the
/// capture, its dim, the ink) blurred and smoked with the graphite tint,
/// then a quiet ring lit a little along its top. In the editor window, whose
/// canvas is cut away to the live desktop, or with Windows' transparency
/// effects off, the tint is solid. Every write goes through `out`, so a
/// keyed frame keeps its rule; nothing here touches the picture's own pixels.
pub(super) fn glass(out: &mut dyn PixelWriter, r: (i32, i32, i32, i32), radius: f32, shadow: bool) {
    if r.2 <= 0 || r.3 <= 0 {
        return;
    }
    let (w, h) = (r.2.min(8192), r.3.min(8192));
    let k = out.scale();
    if shadow {
        glass_shadow(out, r, radius);
    }
    // The face covers exactly the device box the rim is made for.
    let face = glass_part((w, h, radius.to_bits(), false), k, || {
        let (dw, dh) = (td(w, k) as usize, td(h, k) as usize);
        let mut m = lp::Mask::rrect(dw, dh, (0.0, 0.0, dw as f32, dh as f32), radius * k);
        m.k = k;
        let mut s = lp::Sprite::new_like(&m, 0, 0);
        s.paint(&m, &|_, _| Rgba::white(1.0));
        s
    });
    let rim = glass_part((w, h, radius.to_bits(), true), k, || {
        let mut s = BoxSpec::new(w as f32, h as f32, radius, Rgba::CLEAR, Rgba::CLEAR).at(k);
        s.border = Some((Rgba::white(RIM), Rgba::white(RIM_TOP)));
        s.render()
    });
    let g = crate::ui::capture::backdrop::look::spectral::snap::OVERLAY;
    crate::ui::capture::backdrop::look::glass::smoke(
        out,
        r,
        &face,
        g.tint,
        g.opacity,
        BLUR_SIGMA,
        BLUR.with(std::cell::Cell::get),
        crate::ui::capture::backdrop::look::spectral::snap::OVERLAY_CHROMA,
    );
    lp::blit(out, &rim, r.0, r.1, 1.0);
}

/// A small solid frame (the magnifier's): opaque graphite with a 1 px white
/// 10 % ring, so a thin band never takes the colour of the capture under it
/// the way a glass one does. Through `out`, so a keyed frame keeps its rule.
pub(super) fn solid_frame(out: &mut dyn PixelWriter, r: (i32, i32, i32, i32), radius: f32) {
    if r.2 <= 0 || r.3 <= 0 {
        return;
    }
    let face = Rgba::hex(crate::ui::capture::backdrop::look::spectral::ELEVATED);
    let mut s = BoxSpec::new(r.2 as f32, r.3 as f32, radius, face, face).at(out.scale());
    s.border = Some((Rgba::white(0.10), Rgba::white(0.10)));
    lp::blit(out, &s.render(), r.0, r.1, 1.0);
}

/// `kind` drawn in `ink` into the box `r`, through `out` (so a keyed frame
/// keeps its rule): the box is read, the icon drawn over it, written back.
/// On a scaled frame, at its device box's own size.
pub(super) fn icon(
    out: &mut dyn PixelWriter,
    r: (i32, i32, i32, i32),
    kind: crate::ui::capture::icons::IconKind,
    ink: u32,
    accent: Option<[u8; 4]>,
) {
    let drawn = crate::ui::capture::pixels::on_device(out, |dev, s, o| {
        let b = flashrail_core::display_map::to_device_box(r, s);
        icon_px(dev, (b.0 + o.0, b.1 + o.1, b.2, b.3), kind, ink, accent);
    });
    if drawn.is_none() {
        icon_px(out, r, kind, ink, accent);
    }
}

fn icon_px(
    out: &mut dyn PixelWriter,
    r: (i32, i32, i32, i32),
    kind: crate::ui::capture::icons::IconKind,
    ink: u32,
    accent: Option<[u8; 4]>,
) {
    let (fw, fh) = out.size();
    if r.2 <= 0 || r.3 <= 0 || r.0 >= fw || r.1 >= fh || r.0 + r.2 <= 0 || r.1 + r.3 <= 0 {
        return;
    }
    let (w, h) = (r.2 as usize, r.3 as usize);
    let at = |x: i32, y: i32| x >= 0 && y >= 0 && x < fw && y < fh;
    let mut scratch: Vec<u32> = (0..h as i32)
        .flat_map(|y| (0..w as i32).map(move |x| (x, y)))
        .map(|(x, y)| {
            if at(r.0 + x, r.1 + y) {
                out.read(r.0 + x, r.1 + y)
            } else {
                0
            }
        })
        .collect();
    let rgba = [(ink >> 16) as u8, (ink >> 8) as u8, ink as u8, 0xFF];
    crate::ui::capture::icons::render_icon(&mut scratch, w, h, 0, 0, r.2, r.3, kind, rgba, accent);
    for y in 0..h as i32 {
        for x in 0..w as i32 {
            if at(r.0 + x, r.1 + y) {
                out.put(r.0 + x, r.1 + y, scratch[(y * r.2 + x) as usize]);
            }
        }
    }
}

/// A button's surface: white when `white` (hovered a shade brighter), the
/// slab as it is hovered, nothing at rest.
pub(super) fn button(out: &mut dyn PixelWriter, r: (i32, i32, i32, i32), white: bool, hover: f32) {
    tool_button(out, r, white, hover);
}

/// The ink slot's dot: 18 px of `color` in a 2 px `#121215` ring and a
/// 1 px white 35 % one, centered in `r`, all at `alpha` (40 % when the tool
/// in hand takes no color).
pub(super) fn ink_dot(out: &mut dyn PixelWriter, r: (i32, i32, i32, i32), color: u32, alpha: f32) {
    // 22 px with its rings (a 16 px color dot), so it keeps 4 px of the
    // button around it and doesn't outshout the icons.
    const SIDE: usize = 22;
    let k = out.scale();
    let mut outer = lp::Mask::new_at(SIDE, SIDE, k);
    // Centred on the sprite's own middle, each edge on a whole device pixel
    // (an odd sprite takes half-pixel radii), so the rings stay crisp.
    let c = outer.w as f32 / 2.0 / k;
    let snap = |r: f32| {
        let d = r * k;
        (if outer.w % 2 == 1 {
            (d - 0.5).round() + 0.5
        } else {
            d.round()
        }) / k
    };
    // The white rim a hairline at any scale.
    let rim = lp::hair(k) / k;
    let (r_outer, r_ring, r_dot) = (snap(10.0) + rim, snap(10.0), snap(8.0));
    crate::ui::capture::backdrop::look::icon::disc(&mut outer, c, c, r_outer);
    let mut ring = lp::Mask::new_at(SIDE, SIDE, k);
    crate::ui::capture::backdrop::look::icon::disc(&mut ring, c, c, r_ring);
    let mut dot = lp::Mask::new_at(SIDE, SIDE, k);
    crate::ui::capture::backdrop::look::icon::disc(&mut dot, c, c, r_dot);
    let mut sp = lp::Sprite::new_like(&outer, 0, 0);
    sp.paint(&outer.minus(&ring), &|_, _| Rgba::white(0.35));
    sp.paint(&ring.minus(&dot), &|_, _| {
        Rgba::hex(crate::ui::capture::backdrop::look::spectral::SURFACE)
    });
    sp.paint(&dot, &move |_, _| Rgba::hex(color));
    let sp = sp.freeze();
    // Centred on the button's device box.
    let b = flashrail_core::display_map::to_device_box(r, k);
    lp::blit_inside(
        out,
        &sp,
        r.0,
        r.1,
        ((b.2 - sp.w as i32) / 2, (b.3 - sp.h as i32) / 2),
        alpha,
    );
}

/// The board's fading separator across a column: white 10 % in the middle,
/// a hairline at full resolution.
pub(super) fn separator(out: &mut dyn PixelWriter, x: i32, y: i32, w: i32) {
    on_frame(out, |out, s, o| {
        let (fw, fh) = out.size();
        let (x0, x1, y0) = (o.0 + td(x, s), o.0 + td(x + w, s), o.1 + td(y, s));
        let n = x1 - x0;
        for y in y0..y0 + hair_px(s) {
            if y < 0 || y >= fh {
                continue;
            }
            for i in 0..n {
                let px = x0 + i;
                if px < 0 || px >= fw {
                    continue;
                }
                let t = (i as f32 + 0.5) / n as f32;
                let a = 0.10 * (1.0 - (2.0 * t - 1.0).abs());
                let u = out.read(px, y);
                out.put(px, y, mix(u, 0xFFFFFF, (a * 255.0).round() as u32));
            }
        }
    });
}

/// A square tool button's surface: the tool in hand a smooth light face
/// (unmistakable by brightness, no grain or sheen), a hovered one a faint
/// slab, nothing at rest.
pub(super) fn tool_button(
    out: &mut dyn PixelWriter,
    r: (i32, i32, i32, i32),
    selected: bool,
    hover: f32,
) {
    use crate::ui::capture::backdrop::look::spectral::snap;
    let k = out.scale();
    if selected {
        let s = sprite(
            Key::White {
                w: r.2,
                h: r.3,
                state: if hover >= 0.5 {
                    State::Hover
                } else {
                    State::Rest
                },
            },
            k,
        );
        lp::blit(out, &s, r.0, r.1, 1.0);
    } else if hover > 0.0 {
        // The slab is a row's hover; a tool's is quieter, so a hovered tool
        // never stands out more than the one in hand.
        let s = sprite(Key::Slab { w: r.2, h: r.3 }, k);
        lp::blit(
            out,
            &s,
            r.0,
            r.1,
            hover.min(1.0) * snap::TOOL_HOVER / snap::ROW_HOVER,
        );
    }
}

/// An icon's ink for a button: the surface's dark on the light face, the
/// primary ink when hovered, the secondary at rest, the disabled grey when
/// it can't be used.
pub(super) fn icon_ink(selected: bool, hover: f32, enabled: bool) -> u32 {
    // Disabled a step brighter than the look's: on the lighter glass over a
    // bright picture #4A4A50 all but vanished (1.3:1); this reads as dimmed.
    if selected {
        crate::ui::capture::backdrop::look::spectral::SURFACE
    } else if !enabled {
        text::DISABLED_CONTROL
    } else if hover >= 0.5 {
        text::PRIMARY
    } else {
        text::SUBLINE
    }
}

pub(crate) fn tip_style() -> Style {
    Style::new(12.5, Weight::Medium)
}
fn key_style() -> Style {
    Style::new(11.0, Weight::Medium)
}

/// The parts of a label: plain words and `[Key]`s, which draw as keycaps.
fn parts(label: &str) -> Vec<(bool, &str)> {
    let mut out = Vec::new();
    let mut rest = label;
    while let Some(open) = rest.find('[') {
        if open > 0 {
            out.push((false, &rest[..open]));
        }
        let Some(close) = rest[open..].find(']') else {
            break;
        };
        out.push((true, &rest[open + 1..open + close]));
        rest = &rest[open + close + 1..];
    }
    if !rest.is_empty() {
        out.push((false, rest));
    }
    out
}

/// The small keycap's width: one source with the capture dock's keys.
fn cap_w(word: &str) -> i32 {
    super::pick::key_w(word)
}

/// The gap before a keycap that follows a word ending in a space.
const WORD_KEY_GAP: f32 = 10.0;
/// The gap between a keycap and the word after it.
const KEY_WORD_GAP: f32 = 6.0;
/// The room each side of a `//` separator's dot, whatever spaces the label
/// put around it.
const DOT_GAP: f32 = 8.0;
const DOT: &str = "\u{00B7}";

/// One piece of a laid-out label.
enum Piece<'a> {
    Key(&'a str),
    Words(&'a str),
    /// A `//` separator, drawn as a middle dot.
    Dot,
}

/// `label` laid out from 0: each piece with where it starts, and how far
/// the whole runs. Words drop the spaces at their ends: a word after a
/// keycap sits 6 px from it, a keycap after a word ending in a space
/// 10 px (the board's), and a separator's dot 8 px from whatever is either
/// side of it.
fn layout(label: &str) -> (Vec<(f32, Piece<'_>)>, f32) {
    let ts = tip_style();
    let mut out = Vec::new();
    let (mut pen, mut owed, mut after_key) = (0.0, 0.0, false);
    for (key, s) in parts(label) {
        if key {
            out.push((pen + owed, Piece::Key(s)));
            pen += owed + cap_w(s) as f32;
            owed = 0.0;
        } else {
            for (i, seg) in s.split("//").enumerate() {
                if i > 0 {
                    if !out.is_empty() {
                        pen += DOT_GAP;
                    }
                    out.push((pen, Piece::Dot));
                    pen += ui::width(DOT, ts);
                    owed = DOT_GAP;
                }
                let words = seg.trim();
                if words.is_empty() {
                    continue;
                }
                if i == 0 && seg.starts_with(' ') && after_key {
                    owed = KEY_WORD_GAP;
                }
                out.push((pen + owed, Piece::Words(words)));
                pen += owed + ui::width(words, ts);
                owed = 0.0;
            }
            if s.ends_with(' ') && owed == 0.0 {
                owed = WORD_KEY_GAP;
            }
        }
        after_key = key;
    }
    (out, pen)
}

/// How wide a label with keycaps runs: exactly what `draw_label` draws.
/// The scroll HUD's hint is one too.
pub(crate) fn label_width(label: &str) -> i32 {
    layout(label).1.ceil() as i32
}

/// How wide the small keycap for `name` is.
pub(super) fn keycap_width(name: &str) -> i32 {
    cap_w(name)
}

/// One small dark keycap, 20 px tall, its left edge at `x` and centered on
/// `mid`; returns its width. `pressed` sets it 1 px down on the brighter key
/// face, the way a key looks held.
pub(super) fn keycap(
    out: &mut dyn PixelWriter,
    x: i32,
    mid: i32,
    name: &str,
    pressed: bool,
) -> i32 {
    let w = cap_w(name);
    let top = mid - 10 + i32::from(pressed);
    let cap = sprite(
        Key::Key {
            w,
            h: 20,
            small: !pressed,
        },
        out.scale(),
    );
    lp::blit(out, &cap, x, top, 1.0);
    let tw = ui::width(name, key_style());
    // A key hint is an accessory: a step quieter than the words it serves.
    let ink = if pressed { text::KEY } else { text::SUBLINE };
    ui::draw_top(
        out,
        x as f32 + ((w as f32 - tw) / 2.0).round(),
        top + ((19.0 - ui::line_height(key_style())) / 2.0).round() as i32,
        name,
        key_style(),
        ink,
        Curve::Light,
    );
    w
}

/// A label with its `[Key]`s as small dark keycaps, the words at `top`.
/// Returns how far it ran, which `label_width` must match.
pub(crate) fn draw_label(
    out: &mut dyn PixelWriter,
    x: i32,
    mid: i32,
    label: &str,
    color: u32,
) -> f32 {
    let ts = tip_style();
    let top = mid - (ui::line_height(ts) / 2.0).round() as i32;
    let (pieces, width) = layout(label);
    for (at, piece) in pieces {
        let at = x as f32 + at;
        match piece {
            Piece::Key(s) => {
                keycap(out, at.round() as i32, mid, s, false);
            }
            Piece::Words(s) => {
                ui::draw_top(out, at, top, s, ts, color, Curve::Light);
            }
            Piece::Dot => {
                ui::draw_top(out, at, top, DOT, ts, color, Curve::Light);
            }
        }
    }
    width
}

/// A tip: glass, 30 px tall, radius 6, the words and keycaps.
pub(super) fn tooltip_size(label: &str) -> (i32, i32) {
    (label_width(label) + 11 + 6, 30)
}

pub(super) fn draw_tip(
    out: &mut dyn PixelWriter,
    r: (i32, i32, i32, i32),
    label: &str,
    shadow: bool,
) {
    glass(out, r, 6.0, shadow);
    draw_label(out, r.0 + 11, r.1 + r.3 / 2, label, text::PRIMARY);
}

/// [`draw_tip`] for busy words: placed as its words are, the band passing
/// through them per `sweep`.
pub(super) fn draw_busy_tip(
    out: &mut dyn PixelWriter,
    r: (i32, i32, i32, i32),
    label: &str,
    shadow: bool,
    sweep: Option<f32>,
) {
    glass(out, r, 6.0, shadow);
    let ts = tip_style();
    let top = r.1 + r.3 / 2 - (ui::line_height(ts) / 2.0).round() as i32;
    crate::ui::capture::backdrop::look::busy::draw_top(
        out,
        (r.0 + 11) as f32,
        top,
        label,
        ts,
        text::PRIMARY,
        sweep,
    );
}

/// A notice bar: glass, the first line in `accent` (the editor's warn or
/// plain), the rest quieter, centered, wrapping lines kept as given.
pub(super) fn notice_size(lines: &[&str]) -> (i32, i32) {
    let w = lines.iter().map(|l| label_width(l)).max().unwrap_or(0) + 2 * 16;
    (w, lines.len() as i32 * 24 + 2 * 10 - 4)
}

pub(super) fn draw_notice(
    out: &mut dyn PixelWriter,
    r: (i32, i32, i32, i32),
    lines: &[&str],
    accent: u32,
    shadow: bool,
) {
    glass(out, r, 10.0, shadow);
    for (i, line) in lines.iter().enumerate() {
        let w = label_width(line);
        let color = if i == 0 { accent } else { text::SUBLINE };
        draw_label(
            out,
            r.0 + (r.2 - w) / 2,
            r.1 + 10 + 10 + i as i32 * 24,
            line,
            color,
        );
    }
}

/// The size chip: #F4F4F6, radius 4, 12/600 tabular in #0A0A0C, a soft
/// shadow only over a full-screen capture.
/// The size readout's box: the words alone, 24 px tall (Brandon
/// 2026-11-21: free-floating white type with a slight glow, not a chip).
pub(crate) fn chip_size(w: u32, h: u32) -> (i32, i32) {
    let s = chip_style();
    (ui::width(&chip_text(w, h), s).ceil() as i32, 24)
}

fn chip_style() -> Style {
    Style::new(12.0, Weight::SemiBold).tabular()
}
fn chip_text(w: u32, h: u32) -> String {
    format!("{w} \u{00D7} {h}")
}

/// The size readout on a device frame, its box's top left the device pixel
/// `at`, at `k` (the chrome's scale): white numbers with a soft dark halo
/// hugging the letters, so they read over any picture; no glow or colour
/// (Brandon's Spectral brief, section 6). The letters are hinted and drawn
/// at their device size, the halo spread as far in device pixels.
pub(crate) fn draw_chip_px(out: &mut dyn PixelWriter, at: (i32, i32), w: u32, h: u32, k: f32) {
    const PAD: i32 = 12;
    let (cw, ch) = chip_size(w, h);
    let st = chip_style();
    let text = chip_text(w, h);
    let top = ((ch as f32 - ui::line_height(st)) / 2.0).round() as i32;
    // The letters' coverage, drawn white on black in a box with room for
    // the glow.
    let (mw, mh) = (td(cw + 2 * PAD, k) as usize, td(ch + 2 * PAD, k) as usize);
    let mut buf = vec![0u32; mw * mh];
    {
        let mut px = crate::ui::capture::pixels::Pixels::new(&mut buf, mw, mh);
        let mut letters = crate::ui::capture::pixels::Scaled::new(&mut px, k);
        ui::draw_top(
            &mut letters,
            PAD as f32,
            PAD + top,
            &text,
            st,
            0xFFFFFF,
            Curve::Linear,
        );
    }
    let mut letters = lp::Mask::new(mw, mh);
    for (a, p) in letters.a.iter_mut().zip(&buf) {
        *a = (p & 0xFF) as f32 / 255.0;
    }
    // A blur spreads the letters thin; lift it back (capped at full).
    let boost = |mut m: lp::Mask, k: f32| {
        for a in &mut m.a {
            *a = (*a * k).min(1.0);
        }
        m
    };
    let halo = boost(letters.blurred(1.5 * k), 1.6);
    // Made in the device frame's own pixels.
    let mut sp = lp::Sprite::new(mw, mh, td(PAD, k), td(PAD, k));
    sp.paint(&halo, &|_, _| Rgba::black(0.5));
    sp.paint(&letters, &|_, _| {
        Rgba::hex(crate::ui::capture::backdrop::look::spectral::TEXT)
    });
    lp::blit(out, &sp.freeze(), at.0, at.1, 1.0);
}

/// The selection: a 1 px dotted metal line one pixel outside the box
/// (corners `(x0, y0)` to `(x1, y1)`, exclusive), and where it can be pulled
/// 5 px metal handles centred on its corners and the middles of its sides
/// ([`selection_handles`]). Over a
/// capture (`over_capture`) a gap whose pixel is light takes a dark metal
/// dot, so the line reads on light and dark pictures alike; in the editor
/// window every gap does (it keeps the cut whole). No glow, no colour. On a
/// scaled frame it is drawn on the device frame at the box's own device
/// edges ([`draw_selection_px`]).
pub(crate) fn draw_selection(
    out: &mut dyn PixelWriter,
    (x0, y0, x1, y1): (i32, i32, i32, i32),
    handles: bool,
    over_capture: bool,
) {
    on_frame(out, |dev, s, o| {
        let d = |v: i32, o: i32| o + td(v, s);
        draw_selection_px(
            dev,
            (d(x0, o.0), d(y0, o.1), d(x1, o.0), d(y1, o.1)),
            handles,
            over_capture,
            s,
        );
    });
}

/// [`draw_selection`] on a device frame around the device box `(x0, y0)` to
/// `(x1, y1)`, at `k` (the chrome's scale): the line a hairline wide
/// (`hair(k)`, its dots as long and three apart), just outside the box, and
/// the handles `round(5 * k)` across, made a pixel bigger where that size
/// could not sit centred on the line.
pub(crate) fn draw_selection_px(
    out: &mut dyn PixelWriter,
    (x0, y0, x1, y1): (i32, i32, i32, i32),
    handles: bool,
    over_capture: bool,
    k: f32,
) {
    let t = hair_px(k);
    // The frame line, `t` pixels just outside the box; its outer corners.
    let (ax, ay, bx, by) = (x0 - t, y0 - t, x1 + t - 1, y1 + t - 1);
    // Brandon 2026-11-21: one 1 px dotted line (a 2 px bevel read as too
    // heavy), in metal: lit from the top left, cooling toward the bottom right.
    let f = (ax, ay, bx, by);
    let (fw, fh) = out.size();
    // A frame that is cut to shape (the editor window) needs every gap dotted.
    let every_gap = !over_capture || out.cut_out().is_some();
    // Each pixel is read (a gap takes a dot over a light pixel) before it
    // is written, and no other pixel is read.
    for (x, y) in band(ax, ay, bx, by, t) {
        let c = if band_dot_on(x, y, (x0, y0, x1, y1), t, k) {
            metal(x, y, f)
        } else {
            let on_light = x >= 0 && y >= 0 && x < fw && y < fh && {
                let c = out.read(x, y);
                ((c >> 16) & 0xFF).max((c >> 8) & 0xFF).max(c & 0xFF) > 0x80
            };
            if !(every_gap || on_light) {
                continue;
            }
            lerp_rgb(0x000000, metal(x, y, f), 0.35)
        };
        blend_px(out, x, y, c, 0.95);
    }
    if handles {
        selection_handles(out, (x0, y0, x1, y1), k);
    }
}

/// The selection's handles for the device box `(x0, y0)` to `(x1, y1)` (as
/// [`draw_selection_px`] takes it): metal squares at the corners and the
/// middles of the sides of its frame line, each with its line at its
/// middle, so a corner's square sits exactly on the corner (Brandon
/// 2026-11-28: the 4 px ones sat half a pixel down and right of it). 5 px
/// at 1x; a side's middle on an even span falls between two pixels; its
/// square takes the first.
fn selection_handles(out: &mut dyn PixelWriter, (x0, y0, x1, y1): (i32, i32, i32, i32), k: f32) {
    let t = hair_px(k);
    let (ax, ay, bx, by) = (x0 - t, y0 - t, x1 + t - 1, y1 + t - 1);
    let f = (ax, ay, bx, by);
    let side = handle_side(k);
    // A square centred on a line `t` wide starting at `a`.
    let on = |a: i32| a + (t - side).div_euclid(2);
    let mid = |a: i32, b: i32| (a + b) / 2 - (side - 1) / 2;
    let (xs, ys) = ([on(ax), mid(ax, bx), on(x1)], [on(ay), mid(ay, by), on(y1)]);
    for (i, &x) in xs.iter().enumerate() {
        for (j, &y) in ys.iter().enumerate() {
            if i == 1 && j == 1 {
                continue;
            }
            for dy in 0..side {
                for dx in 0..side {
                    blend_px(out, x + dx, y + dy, metal(x + dx, y + dy, f), 1.0);
                }
            }
        }
    }
}

/// A handle's side at `k`: the size nearest `5 * k` (ties down) with the
/// line's parity, so the square sits centred on the line (7 at 150 %, 10 at
/// 200 %).
pub(super) fn handle_side(k: f32) -> i32 {
    let t = hair_px(k);
    t + 2 * ((5.0 * k - t as f32) / 2.0 - 0.5).ceil() as i32
}

/// The pixels of a band `t` thick whose outer corners are `(ax, ay)` and
/// `(bx, by)` (inclusive), each once: its top and bottom rows whole, then
/// the side columns between them (only the band is walked, never the box).
fn band(ax: i32, ay: i32, bx: i32, by: i32, t: i32) -> impl Iterator<Item = (i32, i32)> {
    let top = ay..(ay + t).min(by + 1);
    let bottom = (by - t + 1).max(ay + t)..by + 1;
    let rows = top
        .chain(bottom)
        .flat_map(move |y| (ax..=bx).map(move |x| (x, y)));
    let cols = move |y: i32| {
        (ax..(ax + t).min(bx + 1))
            .chain((bx - t + 1).max(ax + t)..bx + 1)
            .map(move |x| (x, y))
    };
    rows.chain((ay + t..by - t + 1).flat_map(cols))
}

/// [`dot_on`] for a line `t` wide around the box `(x0, y0)` to `(x1, y1)`
/// at `k`: dots `t` long every `floor(3 * k)` pixels (3 chrome pixels apart
/// at any scale), counted on the screen's grid; the corner squares always on.
fn band_dot_on(x: i32, y: i32, (x0, y0, x1, y1): (i32, i32, i32, i32), t: i32, k: f32) -> bool {
    let (beside, over) = (x < x0 || x >= x1, y < y0 || y >= y1);
    if beside && over {
        return true;
    }
    let period = ((3.0 * k).floor() as i32).max(t + 1);
    (if over { x } else { y }).rem_euclid(period) < t
}

/// The metal at the frame's top-left corner, which its corner handle writes
/// whole (for tests that need a color the frame really writes).
#[cfg(test)]
pub(super) fn selection_corner_color((x0, y0, x1, y1): (i32, i32, i32, i32)) -> u32 {
    let f = (x0 - 1, y0 - 1, x1, y1);
    metal(f.0, f.1, f)
}

/// Whether the frame `f`'s line has a dot at `(x, y)`: one pixel on, two
/// off, counted on the screen's grid (x along the top and bottom, y down
/// the sides) so a side that isn't moving keeps its dots still while the
/// other is dragged; the four corners always on, so the box stays crisp.
/// ([`band_dot_on`] at one pixel.)
#[cfg(test)]
pub(super) fn dot_on(x: i32, y: i32, (ax, ay, bx, by): (i32, i32, i32, i32)) -> bool {
    let corner = (x == ax || x == bx) && (y == ay || y == by);
    if corner {
        return true;
    }
    if y == ay || y == by {
        x.rem_euclid(3) == 0
    } else {
        y.rem_euclid(3) == 0
    }
}

fn blend_px(out: &mut dyn PixelWriter, x: i32, y: i32, rgb: u32, a: f32) {
    let (fw, fh) = out.size();
    if x < 0 || y < 0 || x >= fw || y >= fh || a <= 0.0 {
        return;
    }
    let u = out.read(x, y);
    out.put(x, y, mix(u, rgb, (a.min(1.0) * 255.0).round() as u32));
}

/// Brushed metal along the frame `f`: bright at the top left, a cooler grey
/// toward the bottom right; monochrome.
fn metal(x: i32, y: i32, f: (i32, i32, i32, i32)) -> u32 {
    let span = ((f.2 - f.0) + (f.3 - f.1)).max(1) as f32;
    let t = (((x - f.0) + (y - f.1)) as f32 / span).clamp(0.0, 1.0);
    lerp_rgb(0xFBFBFC, 0xB6B6BB, t)
}

fn lerp_rgb(a: u32, b: u32, t: f32) -> u32 {
    let ch = |s: u32| {
        let (p, q) = (((a >> s) & 0xFF) as f32, ((b >> s) & 0xFF) as f32);
        ((p + (q - p) * t).round() as u32) << s
    };
    ch(16) | ch(8) | ch(0)
}

// The flyout, the lenses, the dock and the timeline (slice E6).

/// A view onto part of a frame, to draw a surface in its own coordinates:
/// `(0, 0)` here is `origin` there, it is `size` big, and only the frame's
/// columns `cols.0..cols.1` take writes (how the flyout shows the share of
/// itself that has slid out). Writes go through the frame, so a keyed one
/// keeps its rule; reads off the frame are black.
pub(super) struct View<'a> {
    pub out: &'a mut dyn PixelWriter,
    pub origin: (i32, i32),
    pub size: (i32, i32),
    pub cols: (i32, i32),
}

impl View<'_> {
    fn to(&self, x: i32, y: i32) -> Option<(i32, i32)> {
        let (fw, fh) = self.out.size();
        let (tx, ty) = (x + self.origin.0, y + self.origin.1);
        (tx >= 0 && ty >= 0 && tx < fw && ty < fh).then_some((tx, ty))
    }
}

impl PixelWriter for View<'_> {
    fn size(&self) -> (i32, i32) {
        self.size
    }
    fn cut_out(&self) -> Option<u32> {
        self.out.cut_out()
    }
    fn read(&self, x: i32, y: i32) -> u32 {
        self.to(x, y).map_or(0, |(tx, ty)| self.out.read(tx, ty))
    }
    fn put(&mut self, x: i32, y: i32, color: u32) {
        if x < 0 || y < 0 || x >= self.size.0 || y >= self.size.1 {
            return;
        }
        if let Some((tx, ty)) = self
            .to(x, y)
            .filter(|(tx, _)| *tx >= self.cols.0 && *tx < self.cols.1)
        {
            self.out.put(tx, ty, color);
        }
    }
    fn fill_run(&mut self, x0: i32, x1: i32, y: i32, color: u32) {
        if y < 0 || y >= self.size.1 {
            return;
        }
        let a = (x0.max(0) + self.origin.0).max(self.cols.0);
        let b = (x1.min(self.size.0) + self.origin.0).min(self.cols.1);
        if a < b {
            self.out.fill_run(a, b, y + self.origin.1, color);
        }
    }
    fn scale(&self) -> f32 {
        self.out.scale()
    }
    fn device(&mut self) -> Option<&mut dyn PixelWriter> {
        self.out.device()
    }
    fn device_origin(&self) -> (i32, i32) {
        let (o, s) = (self.out.device_origin(), self.out.scale());
        (
            o.0 + flashrail_core::display_map::to_device(self.origin.0 as f32, s),
            o.1 + flashrail_core::display_map::to_device(self.origin.1 as f32, s),
        )
    }
    fn device_clip(&self) -> (i32, i32, i32, i32) {
        // Its own box in the frame, inside the columns that have slid out.
        let x0 = self.origin.0.max(self.cols.0);
        let x1 = (self.origin.0 + self.size.0).min(self.cols.1);
        crate::ui::capture::pixels::clip_through(
            &*self.out,
            (x0, self.origin.1, (x1 - x0).max(0), self.size.1),
        )
    }
    fn mismatch(&self) {
        self.out.mismatch();
    }
}

/// The annotation painter (step markers, highlight marks) draws on a view
/// too, through the same guarded writes.
impl crate::ui::capture::painter::Surface for View<'_> {
    fn width(&self) -> i32 {
        self.size.0
    }
    fn height(&self) -> i32 {
        self.size.1
    }
    fn read(&self, x: i32, y: i32) -> [u8; 4] {
        let c = PixelWriter::read(self, x, y);
        [(c >> 16) as u8, (c >> 8) as u8, c as u8, 0xFF]
    }
    fn write(&mut self, x: i32, y: i32, rgba: [u8; 4]) {
        self.put(
            x,
            y,
            (u32::from(rgba[0]) << 16) | (u32::from(rgba[1]) << 8) | u32::from(rgba[2]),
        );
    }
}

/// The look's surface for `key` with its box's top left at `(x, y)`.
pub(super) fn blit_key(out: &mut dyn PixelWriter, key: Key, x: i32, y: i32, fade: f32) {
    let k = out.scale();
    lp::blit(out, &sprite(key, k), x, y, fade);
}

/// The shadow a glass panel at `r` casts, alone: for a panel drawn through
/// a view that clips it, so the shadow can be clipped differently.
pub(super) fn glass_shadow(out: &mut dyn PixelWriter, r: (i32, i32, i32, i32), radius: f32) {
    if r.2 <= 0 || r.3 <= 0 {
        return;
    }
    let (w, h) = (r.2.min(8192), r.3.min(8192));
    let k = out.scale();
    let s = extra(Extra::Shadow(w, h, radius.to_bits()), k, || {
        let mut s = BoxSpec::new(w as f32, h as f32, radius, Rgba::CLEAR, Rgba::CLEAR).at(k);
        s.drop = Some((18, 50.0, Rgba::black(0.55)));
        s.render()
    });
    lp::blit(out, &s, r.0, r.1, 1.0);
}

/// `s` in `style`, its line centered on `mid`, from `x`; returns its advance.
pub(super) fn text_mid(
    out: &mut dyn PixelWriter,
    x: f32,
    mid: i32,
    s: &str,
    style: Style,
    color: u32,
) -> f32 {
    ui::draw_top(
        out,
        x,
        mid - (ui::line_height(style) / 2.0).round() as i32,
        s,
        style,
        color,
        Curve::Light,
    )
}

/// The look's switch (`.tog`) with its top left at `(x, y)`: 38 x 22, the
/// knob right and the track white when `on`.
pub(super) fn switch(out: &mut dyn PixelWriter, x: i32, y: i32, on: bool) {
    let k = out.scale();
    blit_key(out, Key::SwitchTrack { on }, x, y, 1.0);
    // Placed from the track's device corner, so its insets match at any scale.
    lp::blit_inside(
        out,
        &sprite(Key::Knob { on }, k),
        x,
        y,
        widgets::knob_place(on, k),
        1.0,
    );
}

/// How a slider's thumb is held: at rest, the pointer over its row, or
/// being dragged.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Grip {
    #[default]
    Rest,
    Hover,
    Held,
}

/// A slider (Brandon 2026-11-29, slider B): a slim track across `track`,
/// filled in `fill` up to the thumb, and the white pill thumb wearing the
/// main buttons' edge, its middle at `track.0 + share * (track.2 - 1)`
/// (where a press at that share lands), centered down `track`. The grab
/// area is the caller's, never the thumb's.
pub(super) fn slider(
    out: &mut dyn PixelWriter,
    track: (i32, i32, i32, i32),
    share: f32,
    fill: u32,
    grip: Grip,
) {
    slider_groove(out, track, share, fill);
    slider_knob(out, track, share, grip);
}

/// The thumb's size: 22 by 14 at rest, a step bigger under the pointer.
pub(crate) fn thumb_size(grip: Grip) -> (i32, i32) {
    if grip == Grip::Rest {
        (22, 14)
    } else {
        (24, 16)
    }
}

/// The value bubble's height and how far above the thumb it floats.
pub(crate) const BUBBLE_H: i32 = 22;
pub(crate) const BUBBLE_GAP: i32 = 6;

/// The value `words` in `style` on its graphite bubble (`widgets::value_bubble`)
/// over the thumb of `track` at `share` while it is dragged: centered on the
/// thumb, [`BUBBLE_GAP`] above it, kept inside `room` (x from, x to).
pub(super) fn value_bubble(
    out: &mut dyn PixelWriter,
    track: (i32, i32, i32, i32),
    share: f32,
    words: &str,
    style: Style,
    room: (i32, i32),
) {
    let ww = ui::width(words, style).ceil() as i32;
    let bw = ww + 18;
    let cx = slider_x(track, share);
    let x = (cx - bw / 2).clamp(room.0, (room.1 - bw).max(room.0));
    let y = track.1 + track.3 / 2 - thumb_size(Grip::Held).1 / 2 - BUBBLE_GAP - BUBBLE_H;
    let k = out.scale();
    let s = extra(Extra::Bubble(bw), k, || {
        widgets::value_bubble(bw, BUBBLE_H, k)
    });
    lp::blit(out, &s, x, y, 1.0);
    text_mid(
        out,
        (x + (bw - ww) / 2) as f32,
        y + BUBBLE_H / 2,
        words,
        style,
        text::PRIMARY,
    );
}

/// A slider's knob's middle along `track` at `share`.
pub(super) fn slider_x(track: (i32, i32, i32, i32), share: f32) -> i32 {
    track.0 + ((track.2 - 1) as f32 * share.clamp(0.0, 1.0)).round() as i32
}

/// `slider` without its knob, for marks laid over the groove first.
pub(super) fn slider_groove(
    out: &mut dyn PixelWriter,
    track: (i32, i32, i32, i32),
    share: f32,
    fill: u32,
) {
    const H: i32 = 4;
    let (tx, ty, tw, th) = track;
    if tw <= 0 {
        return;
    }
    let y = ty + (th - H) / 2;
    let k = out.scale();
    // A slim white line at 14 % on the glass.
    let groove = extra(Extra::Track(tw), k, || {
        BoxSpec::new(
            tw as f32,
            H as f32,
            H as f32 / 2.0,
            Rgba::white(0.14),
            Rgba::white(0.14),
        )
        .at(k)
        .render()
    });
    lp::blit(out, &groove, tx, y, 1.0);
    let len = (slider_x(track, share) - tx + 1).max(H);
    // Whole device pixels, as the groove is made.
    let (dl, dh) = (td(len, k) as usize, td(H, k) as usize);
    let mut m = lp::Mask::rrect(dl, dh, (0.0, 0.0, dl as f32, dh as f32), H as f32 / 2.0 * k);
    m.k = k;
    let mut bar = lp::Sprite::new_like(&m, 0, 0);
    bar.paint(&m, &move |_, _| Rgba::hex(fill));
    lp::blit(out, &bar, tx, y, 1.0);
}

/// `slider`'s white pill thumb alone: the main buttons' white face and edge,
/// lifted under the pointer and while held.
pub(super) fn slider_knob(
    out: &mut dyn PixelWriter,
    track: (i32, i32, i32, i32),
    share: f32,
    grip: Grip,
) {
    let (_, ty, tw, th) = track;
    if tw <= 0 {
        return;
    }
    let cx = slider_x(track, share);
    let (w, h) = thumb_size(grip);
    let state = if grip == Grip::Rest {
        State::Rest
    } else {
        State::Hover
    };
    blit_key(
        out,
        Key::White { w, h, state },
        cx - w / 2,
        ty + th / 2 - h / 2,
        1.0,
    );
}

/// A color swatch filling the square `r` as a circle (the look's 22 px
/// swatch), with a faint edge so colors near the glass still read; picked,
/// the look's 1.5 px `#F4F4F6` ring at 2 px; hovered, a white 25 % one.
pub(super) fn swatch(
    out: &mut dyn PixelWriter,
    r: (i32, i32, i32, i32),
    rgb: u32,
    picked: bool,
    hover: bool,
) {
    let d = r.2.min(r.3).clamp(1, 256);
    let k = out.scale();
    let s = extra(
        Extra::Swatch(d, rgb & 0x00FF_FFFF, picked, hover && !picked),
        k,
        || {
            let pad = 4usize;
            let size = d as usize + 2 * pad;
            let (p, df) = (pad as f32, d as f32);
            let dot = lp::Mask::rrect_at(k, size, size, (p, p, df, df), df / 2.0);
            let mut s = lp::Sprite::new_like(&dot, pad as i32, pad as i32);
            s.paint(&dot, &move |_, _| Rgba::hex(rgb));
            // A faint edge, a hairline, so black (and colours near the glass) still read.
            let e = lp::hair(k) / k;
            let inside = lp::Mask::rrect_at(
                k,
                size,
                size,
                (p + e, p + e, df - 2.0 * e, df - 2.0 * e),
                df / 2.0 - e,
            );
            s.paint(&dot.minus(&inside), &|_, _| Rgba::white(0.22));
            if picked || hover {
                let (gap, width, color) = if picked {
                    (
                        2.0,
                        1.5,
                        Rgba::hex(crate::ui::capture::backdrop::look::spectral::TEXT),
                    )
                } else {
                    (2.0, 1.0, Rgba::white(0.25))
                };
                let o = p - gap - width;
                let outer = lp::Mask::rrect_at(
                    k,
                    size,
                    size,
                    (o, o, df + 2.0 * (gap + width), df + 2.0 * (gap + width)),
                    df / 2.0 + gap + width,
                );
                let inner = lp::Mask::rrect_at(
                    k,
                    size,
                    size,
                    (o + width, o + width, df + 2.0 * gap, df + 2.0 * gap),
                    df / 2.0 + gap,
                );
                s.paint(&outer.minus(&inner), &move |_, _| color);
            }
            s
        },
    );
    lp::blit(out, &s, r.0 + (r.2 - d) / 2, r.1 + (r.3 - d) / 2, 1.0);
}

/// The picked ring around the box `r` of corner `radius`: 1.5 px `#F4F4F6`
/// 2 px outside it, as a picked swatch wears it.
pub(super) fn pick_ring(out: &mut dyn PixelWriter, r: (i32, i32, i32, i32), radius: f32) {
    if r.2 <= 0 || r.3 <= 0 {
        return;
    }
    let k = out.scale();
    let s = extra(Extra::Ring(r.2, r.3, radius.to_bits()), k, || {
        const PAD: usize = 4;
        let (gap, width) = (2.0, 1.5);
        let (sw, sh) = (r.2 as usize + 2 * PAD, r.3 as usize + 2 * PAD);
        let (w, h) = (r.2 as f32, r.3 as f32);
        let o = PAD as f32 - gap - width;
        let outer = lp::Mask::rrect_at(
            k,
            sw,
            sh,
            (o, o, w + 2.0 * (gap + width), h + 2.0 * (gap + width)),
            radius + gap + width,
        );
        let inner = lp::Mask::rrect_at(
            k,
            sw,
            sh,
            (o + width, o + width, w + 2.0 * gap, h + 2.0 * gap),
            radius + gap,
        );
        let mut s = lp::Sprite::new_like(&outer, PAD as i32, PAD as i32);
        s.paint(&outer.minus(&inner), &|_, _| {
            Rgba::hex(crate::ui::capture::backdrop::look::spectral::TEXT)
        });
        s
    });
    lp::blit(out, &s, r.0, r.1, 1.0);
}

/// A Step shape tile's face: a step above the glass, flat (one even edge, no
/// lit top and no shaded foot), so it reads as neither sunken nor raised.
pub(super) fn step_tile(out: &mut dyn PixelWriter, r: (i32, i32, i32, i32)) {
    if r.2 <= 0 || r.3 <= 0 {
        return;
    }
    let (w, h) = (r.2.min(8192), r.3.min(8192));
    let k = out.scale();
    let s = extra(Extra::StepTile(w, h), k, || {
        let face = Rgba::hex(crate::ui::capture::backdrop::look::spectral::SELECTED);
        let mut s = BoxSpec::new(
            w as f32,
            h as f32,
            crate::ui::capture::backdrop::look::radius::TILE,
            face,
            face,
        )
        .at(k);
        s.border = Some((Rgba::white(0.08), Rgba::white(0.08)));
        s.render()
    });
    lp::blit(out, &s, r.0, r.1, 1.0);
}

/// A part's dot: `d` across in `rgb`, in a 1 px white 35 % rim just outside
/// it (the ink slot's), so a dark color still reads as a color and not as an
/// empty circle. Centered at `(cx, cy)`.
pub(super) fn rimmed_dot(out: &mut dyn PixelWriter, cx: i32, cy: i32, d: i32, rgb: u32) {
    let d = d.clamp(1, 64);
    let k = out.scale();
    let s = extra(Extra::Rim(d, rgb & 0x00FF_FFFF), k, || {
        let size = d as usize + 4;
        let c = size as f32 / 2.0;
        let mut outer = lp::Mask::new_at(size, size, k);
        crate::ui::capture::backdrop::look::icon::disc(
            &mut outer,
            c,
            c,
            d as f32 / 2.0 + lp::hair(k) / k,
        );
        let mut inner = lp::Mask::new_at(size, size, k);
        crate::ui::capture::backdrop::look::icon::disc(&mut inner, c, c, d as f32 / 2.0);
        let mut s = lp::Sprite::new_like(&outer, 0, 0);
        s.paint(&outer.minus(&inner), &|_, _| Rgba::white(0.35));
        s.paint(&inner, &move |_, _| Rgba::hex(rgb));
        s
    });
    lp::blit(out, &s, cx - (d + 4) / 2, cy - (d + 4) / 2, 1.0);
}

/// Where a color was taken from: a disc of `rgb` in a 2 px white ring
/// edged dark, centered at `(cx, cy)`.
pub(super) fn marker(out: &mut dyn PixelWriter, cx: i32, cy: i32, rgb: u32) {
    const SIDE: usize = 18;
    let k = out.scale();
    let c = SIDE as f32 / 2.0;
    let mut edge = lp::Mask::new_at(SIDE, SIDE, k);
    crate::ui::capture::backdrop::look::icon::disc(&mut edge, c, c, 7.5);
    let mut ring = lp::Mask::new_at(SIDE, SIDE, k);
    crate::ui::capture::backdrop::look::icon::disc(&mut ring, c, c, 6.5);
    let mut fill = lp::Mask::new_at(SIDE, SIDE, k);
    crate::ui::capture::backdrop::look::icon::disc(&mut fill, c, c, 4.5);
    let mut sp = lp::Sprite::new_like(&edge, 0, 0);
    sp.paint(&edge.minus(&ring), &|_, _| Rgba::black(0.55));
    sp.paint(&ring.minus(&fill), &|_, _| {
        Rgba::hex(crate::ui::capture::backdrop::look::spectral::TEXT)
    });
    sp.paint(&fill, &move |_, _| Rgba::hex(rgb));
    lp::blit(out, &sp, cx - SIDE as i32 / 2, cy - SIDE as i32 / 2, 1.0);
}

/// `r` filled with `color_at(x, y)` (in `r`'s own coordinates), its
/// corners rounded by `radius` over what is under them: the lenses, the
/// spectrum and the loupe's swatch.
pub(super) fn lens(
    out: &mut dyn PixelWriter,
    r: (i32, i32, i32, i32),
    radius: f32,
    color_at: impl Fn(i32, i32) -> u32,
) {
    if r.2 <= 0 || r.3 <= 0 {
        return;
    }
    // Scaled: each device pixel takes the colour of the logical pixel whose
    // block holds it (so a lens's cells are whole blocks, as the chrome
    // around them is laid), its corners cut at full resolution.
    let drawn = crate::ui::capture::pixels::on_device(out, |dev, s, o| {
        let d = dev_rect(r, s, o);
        // The logical pixel (in `r`) holding device column or row `v`.
        let back = |v: i32, origin: i32, start: i32, len: i32| {
            ((((v - origin) as f32 + 0.5) / s).ceil() as i32 - 1 - start).clamp(0, len - 1)
        };
        lens_dev(dev, d, radius * s, |tx, ty| {
            color_at(back(tx, o.0, r.0, r.2), back(ty, o.1, r.1, r.3))
        });
    });
    if drawn.is_some() {
        return;
    }
    let (fw, fh) = out.size();
    let m = lp::Mask::rrect(
        r.2 as usize,
        r.3 as usize,
        (0.0, 0.0, r.2 as f32, r.3 as f32),
        radius,
    );
    for y in 0..r.3 {
        let ty = r.1 + y;
        if ty < 0 || ty >= fh {
            continue;
        }
        for x in 0..r.2 {
            let tx = r.0 + x;
            let a = m.a[(y * r.2 + x) as usize];
            if tx < 0 || tx >= fw || a <= 0.0 {
                continue;
            }
            let c = color_at(x, y);
            let v = if a >= 0.999 {
                c
            } else {
                mix(out.read(tx, ty), c, (a * 255.0).round() as u32)
            };
            out.put(tx, ty, v);
        }
    }
}

/// [`lens`] for a smooth fill (the spectrum): `color_at` takes fractional
/// coordinates in `r`'s own units, sampled at every device pixel's middle on
/// a scaled frame, so the gradient is never a stretched picture.
pub(super) fn lens_smooth(
    out: &mut dyn PixelWriter,
    r: (i32, i32, i32, i32),
    radius: f32,
    color_at: impl Fn(f32, f32) -> u32,
) {
    if r.2 <= 0 || r.3 <= 0 {
        return;
    }
    let drawn = crate::ui::capture::pixels::on_device(out, |dev, s, o| {
        let d = dev_rect(r, s, o);
        let along = |v: i32, start: i32, dev_len: i32, len: i32| {
            (((v - start) as f32 + 0.5) / dev_len.max(1) as f32 * len as f32 - 0.5)
                .clamp(0.0, (len - 1).max(0) as f32)
        };
        lens_dev(dev, d, radius * s, |tx, ty| {
            color_at(along(tx, d.0, d.2, r.2), along(ty, d.1, d.3, r.3))
        });
    });
    if drawn.is_none() {
        lens(out, r, radius, |x, y| color_at(x as f32, y as f32));
    }
}

/// The device box `d` of a device frame filled with `color_at(x, y)` (frame
/// coordinates), its corners rounded by the device `radius` over what is
/// under them.
fn lens_dev(
    dev: &mut dyn PixelWriter,
    d: (i32, i32, i32, i32),
    radius: f32,
    color_at: impl Fn(i32, i32) -> u32,
) {
    let (fw, fh) = dev.size();
    let m = lp::Mask::rrect(
        d.2.max(0) as usize,
        d.3.max(0) as usize,
        (0.0, 0.0, d.2 as f32, d.3 as f32),
        radius,
    );
    for y in 0..d.3 {
        let ty = d.1 + y;
        if ty < 0 || ty >= fh {
            continue;
        }
        for x in 0..d.2 {
            let tx = d.0 + x;
            let a = m.a[(y * d.2 + x) as usize];
            if tx < 0 || tx >= fw || a <= 0.0 {
                continue;
            }
            let c = color_at(tx, ty);
            let v = if a >= 0.999 {
                c
            } else {
                mix(dev.read(tx, ty), c, (a * 255.0).round() as u32)
            };
            dev.put(tx, ty, v);
        }
    }
}

/// Select mode's pick around `(x0, y0)` to `(x1, y1)` (exclusive), on the
/// device frame at `k` (the chrome's scale): white at 90 % three on and
/// three off, a hairline, with solid white corners 4 px at 1x.
pub(super) fn draw_pick(out: &mut dyn PixelWriter, corners: (i32, i32, i32, i32), k: f32) {
    let tick = td(4, k);
    let (x0, y0, x1, y1) = corners;
    frame_px(out, corners, 230, true, k);
    for (x, y) in [
        (x0, y0),
        (x1 - tick, y0),
        (x0, y1 - tick),
        (x1 - tick, y1 - tick),
    ] {
        for row in y..y + tick {
            out.fill_run(x, x + tick, row, 0xFFFFFF);
        }
    }
}

/// White at `alpha` (0 to 255) over one pixel, ignored off the frame.
pub(super) fn lay_white(out: &mut dyn PixelWriter, x: i32, y: i32, alpha: u32) {
    let (fw, fh) = out.size();
    // Nothing laid, nothing written: a keyed frame's cut-out stays cut out.
    if alpha == 0 || x < 0 || y < 0 || x >= fw || y >= fh {
        return;
    }
    let u = out.read(x, y);
    out.put(x, y, mix(u, 0xFFFFFF, alpha));
}

/// A 1 px white frame at `alpha` (0 to 255) just inside the corners
/// `(x0, y0)` to `(x1, y1)` (exclusive), on the frame's part of it (cut by
/// the frame's edge, it runs along that edge). `dashed`: three pixels on
/// and three off, counted along the frame, so neighbouring frames line up.
pub(super) fn frame(
    out: &mut dyn PixelWriter,
    corners: (i32, i32, i32, i32),
    alpha: u32,
    dashed: bool,
) {
    frame_px(out, corners, alpha, dashed, 1.0);
}

/// [`frame`] on a device frame at the chrome's scale `k`: a hairline thick
/// (each ring inside the last), its dashes `ceil(3 * k)` on in every
/// `round(6 * k)`, so they keep their length in chrome pixels (5 on and 4
/// off at 150 %).
pub(super) fn frame_px(
    out: &mut dyn PixelWriter,
    (x0, y0, x1, y1): (i32, i32, i32, i32),
    alpha: u32,
    dashed: bool,
    k: f32,
) {
    let dash = ((3.0 * k).ceil() as i32, ((6.0 * k).round() as i32).max(2));
    for j in 0..hair_px(k) {
        frame_ring(out, (x0 + j, y0 + j, x1 - j, y1 - j), alpha, dashed, dash);
    }
}

fn frame_ring(
    out: &mut dyn PixelWriter,
    (x0, y0, x1, y1): (i32, i32, i32, i32),
    alpha: u32,
    dashed: bool,
    (on_len, period): (i32, i32),
) {
    let (fw, fh) = out.size();
    let (xa, xb, ya, yb) = (
        x0.clamp(0, fw),
        x1.clamp(0, fw),
        y0.clamp(0, fh),
        y1.clamp(0, fh),
    );
    if xb <= xa || yb <= ya {
        return;
    }
    let on = |i: i32| !dashed || i.rem_euclid(period) < on_len;
    for x in (xa..xb).filter(|&x| on(x)) {
        lay_white(out, x, ya, alpha);
        if yb - 1 > ya {
            lay_white(out, x, yb - 1, alpha);
        }
    }
    for y in (ya + 1..yb - 1).filter(|&y| on(y)) {
        lay_white(out, xa, y, alpha);
        if xb - 1 > xa {
            lay_white(out, xb - 1, y, alpha);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_split_into_words_and_keys() {
        assert_eq!(parts("Rectangle [R]"), [(false, "Rectangle "), (true, "R")]);
        assert_eq!(
            parts("Undo [Ctrl]+[Z]"),
            [(false, "Undo "), (true, "Ctrl"), (false, "+"), (true, "Z")]
        );
        assert_eq!(
            parts("Pin over the screen"),
            [(false, "Pin over the screen")]
        );
        assert!(label_width("Copy [Ctrl]+[C]") > label_width("Copy"));
    }

    /// A tip is sized by `label_width`, so it must be exactly what
    /// `draw_label` draws: one key, two keys with a "+", words after a key.
    #[test]
    fn a_labels_measured_width_is_what_it_draws() {
        for label in [
            "Rectangle [R]",
            "Undo [Ctrl]+[Z]",
            "Copy [Ctrl]+[C]  // hold [Shift] to copy its text",
            "[Esc] again to discard",
        ] {
            let mut px = vec![0u32; 900 * 40];
            let drawn = draw_label(
                &mut crate::ui::capture::pixels::Pixels::new(&mut px, 900, 40),
                0,
                20,
                label,
                0xFFFFFF,
            );
            assert_eq!(label_width(label), drawn.ceil() as i32, "{label}");
        }
    }

    #[test]
    fn a_word_after_a_keycap_keeps_6_px_from_it_and_a_key_after_a_word_10() {
        let w = |s: &str| ui::width(s, tip_style());
        let expect = cap_w("Esc") as f32 + 6.0 + w("again");
        assert_eq!(label_width("[Esc] again"), expect.ceil() as i32);
        let expect = w("Copy") + 10.0 + cap_w("C") as f32;
        assert_eq!(label_width("Copy [C]"), expect.ceil() as i32);
        // A space alone between two keys is the 10 px.
        assert_eq!(label_width("[Ctrl] [Z]"), cap_w("Ctrl") + 10 + cap_w("Z"));
    }

    /// A `//` separator is a dot with 8 px each side, whatever spaces were
    /// typed around it and whether a word or a keycap stands beside it.
    #[test]
    fn a_separator_dot_keeps_8_px_each_side() {
        let w = |s: &str| ui::width(s, tip_style());
        let dot = w(DOT);
        let expect = w("Scroll the page") + 8.0 + dot + 8.0;
        let first_key = layout("Scroll the page // [Enter] or click")
            .0
            .iter()
            .find_map(|(at, p)| matches!(p, Piece::Key(_)).then_some(*at))
            .unwrap();
        assert_eq!(first_key, expect);
        assert_eq!(
            label_width("a  //  b"),
            (w("a") + 8.0 + dot + 8.0 + w("b")).ceil() as i32
        );
        assert_eq!(label_width("a // b"), label_width("a//b"));
        let expect = cap_w("C") as f32 + 8.0 + dot + 8.0 + w("hold");
        assert_eq!(label_width("[C]  // hold"), expect.ceil() as i32);
    }

    #[test]
    fn the_selection_line_is_dotted_with_lit_corners_and_still_dots() {
        let f = (10, 20, 110, 80);
        for (x, y) in [(10, 20), (110, 20), (10, 80), (110, 80)] {
            assert!(dot_on(x, y, f), "corner ({x}, {y})");
        }
        // One on, two off along the top.
        let top: Vec<bool> = (12..21).map(|x| dot_on(x, 20, f)).collect();
        assert_eq!(
            top,
            [true, false, false, true, false, false, true, false, false]
        );
        // Dragging the right side leaves the left side's dots where they were.
        let left = |f| (21..80).filter(|&y| dot_on(10, y, f)).collect::<Vec<_>>();
        assert_eq!(left(f), left((10, 20, 157, 80)));
    }

    /// Each handle is 5 px with its frame-line pixel at its exact middle, and every pixel of
    /// it, under the pointer, grabs the side or corner it is drawn on.
    #[test]
    fn each_handle_is_centred_on_its_point_and_grabs_what_it_shows() {
        use flashrail_core::markup::{hit_test_edge_scaled, Edge};
        let (w, h) = (200usize, 140usize);
        let mut px = vec![0u32; w * h];
        let sel = (40, 30, 160, 110);
        draw_selection(
            &mut crate::ui::capture::pixels::Pixels::new(&mut px, w, h),
            sel,
            true,
            false,
        );
        let (ax, ay, bx, by) = (sel.0 - 1, sel.1 - 1, sel.2, sel.3);
        let (xm, ym) = ((ax + bx) / 2, (ay + by) / 2);
        let lit = |x: i32, y: i32| px[y as usize * w + x as usize] & 0xFF >= 0xB0;
        let rect = (
            sel.0 as f32,
            sel.1 as f32,
            (sel.2 - sel.0) as f32,
            (sel.3 - sel.1) as f32,
        );
        for ((x, y), edge) in [
            ((ax, ay), Edge::TopLeft),
            ((xm, ay), Edge::Top),
            ((bx, ay), Edge::TopRight),
            ((ax, ym), Edge::Left),
            ((bx, ym), Edge::Right),
            ((ax, by), Edge::BottomLeft),
            ((xm, by), Edge::Bottom),
            ((bx, by), Edge::BottomRight),
        ] {
            // The same two pixels either way along both diagonals, then nothing.
            for (sx, sy) in [(1, 1), (1, -1)] {
                for d in -2..=2 {
                    assert!(lit(x + sx * d, y + sy * d), "{edge:?} at {d}");
                }
                for d in [-3, 3] {
                    assert!(!lit(x + sx * d, y + sy * d), "{edge:?} runs on at {d}");
                }
            }
            for dy in -2..=2 {
                for dx in -2..=2 {
                    let p = ((x + dx) as f32, (y + dy) as f32);
                    assert_eq!(
                        hit_test_edge_scaled(rect, p, 1.0),
                        edge,
                        "{edge:?} handle pixel ({dx}, {dy})"
                    );
                }
            }
        }
    }

    /// Over a flat field the overlay's glass is exactly the graphite tint over that field, and
    /// it writes nothing outside its own shape (shadow off).
    #[test]
    fn overlay_glass_over_a_flat_field_is_the_tint_over_it_and_touches_nothing_else() {
        let (w, h) = (200usize, 120usize);
        let field = 0x00_80_90_A0u32;
        let mut px = vec![field; w * h];
        set_blur(true);
        glass(
            &mut crate::ui::capture::pixels::Pixels::new(&mut px, w, h),
            (40, 30, 100, 50),
            10.0,
            false,
        );
        set_blur(false);
        let g = crate::ui::capture::backdrop::look::spectral::snap::OVERLAY;
        // The field's colour muted to the glass's share, its brightness kept.
        let grey = (0x80 * 54 + 0x90 * 183 + 0xA0 * 18 + 127) / 255;
        let muted = mix(
            grey * 0x01_01_01,
            field,
            (crate::ui::capture::backdrop::look::spectral::snap::OVERLAY_CHROMA * 255.0).round()
                as u32,
        );
        let want = mix(muted, g.tint, (g.opacity * 255.0).round() as u32);
        for y in 32..78 {
            for x in 52..128 {
                assert_eq!(px[y * w + x], want, "({x}, {y})");
            }
        }
        for (x, y) in [(39, 50), (140, 50), (80, 29), (80, 80), (0, 0), (199, 119)] {
            assert_eq!(px[y * w + x], field, "({x}, {y}) outside the glass");
        }
    }

    /// A lit rectangle (the selection or a hover highlight) ending under a panel shows through
    /// the glass as a soft fall, never a hard seam.
    #[test]
    fn a_lit_edge_under_the_glass_has_no_seam() {
        let (w, h) = (300usize, 100usize);
        let mut px: Vec<u32> = (0..w * h)
            .map(|i| {
                if i % w < 150 {
                    0x00_F0_F0_F0
                } else {
                    0x00_20_20_20
                }
            })
            .collect();
        set_blur(true);
        glass(
            &mut crate::ui::capture::pixels::Pixels::new(&mut px, w, h),
            (60, 20, 180, 60),
            10.0,
            false,
        );
        set_blur(false);
        let row: Vec<i32> = (70..230).map(|x| (px[50 * w + x] & 0xFF) as i32).collect();
        assert!(
            row.windows(2).all(|p| p[1] <= p[0]),
            "not one soft fall: {row:?}"
        );
        assert!(row.windows(2).all(|p| p[0] - p[1] <= 4), "a seam: {row:?}");
        assert!(
            row[0] > row[row.len() - 1] + 10,
            "the lit side shows through"
        );
    }

    #[test]
    fn the_chip_reads_width_times_height() {
        assert_eq!(chip_text(1280, 840), "1280 \u{00D7} 840");
        let (w, h) = chip_size(1280, 840);
        assert!(w > 60 && h == 24);
    }
}
