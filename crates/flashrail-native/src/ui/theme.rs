//! Flashrail's palette written into GPUI's theme.
//!
//! In two updates, because setting the theme's mode loads that mode's own
//! colours over whatever was there: the mode first, and only when it changes;
//! then Flashrail's colours, with the background made clear last, so the backdrop
//! shows through the view. Written only through `Theme::update`, which keeps
//! the theme's copies of each colour in step.
//!
//! The colours are the ones v0.4.8's stylesheet gives its seven themes: six dark ones that
//! share everything but their two backgrounds and their accent ([`Palette`]), and
//! frost-light, the one light theme. The window's surface follows the glass strength. The
//! changes from v0.4.8: the field's prompt, raised to
//! about 4.5:1 against the window's surface on both themes; and on the light
//! theme, the secondary text raised to at least 4.5:1 and the matched letters
//! drawn in the accent's deepest step, at least 3:1 on a row and a selected row, and the info
//! and danger inks deepened to read on a pale surface; and on both, the footer's words at a
//! heading's ink.

use gpui_kit::base::input::CursorBlink;
use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{hsla, App, Hsla};

use crate::ui::launcher::{CardInks, RowColours};

/// Whether `theme` is drawn light.
pub fn is_light(theme: flashrail_core::preferences::Theme) -> bool {
    matches!(theme, flashrail_core::preferences::Theme::FrostLight)
}

/// What a theme sets of its own (`[data-theme="<name>"]`): its deepest and its secondary
/// background, its accent and the accent's brightest step. Everything else follows from these
/// and from whether the theme is light.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub light: bool,
    pub core: u32,
    pub secondary: u32,
    pub accent: u32,
    pub accent_bright: u32,
}

/// `theme`'s own colours, as v0.4.8's stylesheet sets them.
pub fn palette(theme: flashrail_core::preferences::Theme) -> Palette {
    use flashrail_core::preferences::Theme::*;
    let dark = |core, secondary, accent, accent_bright| Palette {
        light: false,
        core,
        secondary,
        accent,
        accent_bright,
    };
    match theme {
        // Spectral's canvas, surface, primary text and light (`[data-theme="spectral"]`): what
        // the shared helpers derive from; its launcher colours are [`spectral_colours`].
        Spectral => dark(0x09090b, 0x111113, 0xf2f2f4, 0xffffff),
        Frost => dark(0x0c0c0d, 0x1a1a1b, 0x97b1b9, 0xc8e0e8),
        FrostLight => Palette {
            light: true,
            core: 0xc9cacd,
            secondary: 0xdadbdf,
            accent: 0x5d7f8a,
            accent_bright: 0x395660,
        },
        Oilslick => dark(0x0b0a0e, 0x17151c, 0xb9a8e8, 0xded4f8),
        Graphite => dark(0x0c0c0c, 0x1a1a1a, 0xb4b4b4, 0xe0e0e0),
        Ember => dark(0x0e0b09, 0x1c1715, 0xd8a171, 0xf2cfae),
        Moss => dark(0x0a0c0a, 0x161a16, 0x9dbb96, 0xcbe0c5),
        Aberration => dark(0x0b0b0d, 0x191820, 0x8ec9dd, 0xc4e7f2),
    }
}

/// The ink every neutral is drawn in at some opacity: white on the dark themes, black on the light.
fn ink(light: bool, alpha: f32) -> Hsla {
    hsla(0., 0., if light { 0. } else { 1. }, alpha)
}

/// The text, at full ink.
pub fn text(light: bool) -> Hsla {
    ink(light, 1.0)
}

/// Secondary text: a lettered tile's letter.
pub fn text_secondary(light: bool) -> Hsla {
    ink(light, if light { 0.72 } else { 0.62 })
}

/// The muted text a lead glyph, a heading, a row's source and its kind are drawn in.
pub fn text_muted(light: bool) -> Hsla {
    ink(light, if light { 0.62 } else { 0.5 })
}

/// The footer's words ("Open", "Actions"): a heading's ink, v0.4.8's `--text-2`, a clear step
/// under a row's title and at least the status line beside them.
pub fn text_footer(light: bool) -> Hsla {
    text_muted(light)
}

/// The letters of a title the query matched: the accent, and on the light theme its deepest
/// step, which reads against a row and a selected row.
pub fn matched(p: Palette) -> Hsla {
    if p.light {
        accent_bright(p)
    } else {
        accent(p, 1.0)
    }
}

/// The field's prompt: at least 4.5:1 with a black window and with a white window behind the
/// launcher, measured on screenshots of both themes (the real-window shots), and still a step
/// below typed text.
pub fn text_prompt(light: bool) -> Hsla {
    ink(light, if light { 0.62 } else { 0.5 })
}

/// A one-pixel line between bands.
pub fn hairline(light: bool) -> Hsla {
    ink(light, if light { 0.09 } else { 0.07 })
}

/// `--fill-2`: a quiet control's fill and soft ring, ink thin enough to show on whatever it
/// sits on.
pub fn fill_2(light: bool) -> Hsla {
    ink(light, 0.07)
}

/// `--fill-3`: the same a step stronger, for a control that is pressed or hovered.
pub fn fill_3(light: bool) -> Hsla {
    ink(light, 0.1)
}

/// `--hairline-strong`: a filled control's hover, a step past [`fill_3`].
pub fn hairline_strong(light: bool) -> Hsla {
    ink(light, if light { 0.16 } else { 0.12 })
}

/// `--fill-1`: the quietest fill, under a row the pointer is on and inside a well.
pub fn fill_1(light: bool) -> Hsla {
    ink(light, 0.04)
}

/// `--well`: the shade a well is sunk by, [`WELL`] down and across, deeper on the dark themes.
pub fn well(light: bool) -> Hsla {
    hsla(0., 0., 0., if light { 0.1 } else { 0.3 })
}

/// How far `--well`'s shade falls and how soft it is, in CSS pixels.
pub const WELL: (f32, f32) = (1.0, 2.0);

/// `--catch`: the light a selected row catches along its top edge.
pub fn catch() -> Hsla {
    hsla(0., 0., 1., 0.06)
}

/// The quiet fill a lettered tile sits on.
///
/// On light a lift of white, so the face reads raised beside the chip's, as its lit edge says
/// (a dark wash made it look pressed in); on dark the theme's accent at a low alpha, so a tile
/// on a violet or teal bar is a plate of the bar's family rather than a neutral gray.
pub fn tile_fill(p: Palette) -> Hsla {
    if p.light {
        hsla(0., 0., 1., 0.42)
    } else {
        accent(p, 0.14)
    }
}

/// The theme's accent at `alpha`. The accent marks selection, matches, focus and affirmative
/// state, nothing else.
pub fn accent(p: Palette, alpha: f32) -> Hsla {
    let mut accent: Hsla = gpui_kit::rgb(p.accent).into();
    accent.a = alpha;
    accent
}

/// The theme's secondary background, opaque: what the window's surface and a popover's base
/// are made of.
pub fn secondary(p: Palette) -> Hsla {
    gpui_kit::rgb(p.secondary).into()
}

/// The window's surface (`--window-fill`): the secondary background at `--tint-alpha` (88 %)
/// over the secondary background at `1 - glass` over nothing, so at a glass strength of 1 it is
/// the tint alone over the backdrop and at 0 it is solid.
pub fn window_fill(p: Palette, glass: f32) -> Hsla {
    let solid = (1.0 - glass).clamp(0.0, 1.0);
    let base = mix(secondary(p), solid, gpui_kit::transparent_black());
    mix(secondary(p), 0.88, base)
}

/// `color-mix(in srgb, a share, b)` as CSS Color 5 mixes, `share` from 0 to 1: alpha
/// premultiplied, the two shares making a whole.
pub fn mix(a: Hsla, share: f32, b: Hsla) -> Hsla {
    let (a, b) = (a.to_rgb(), b.to_rgb());
    let (wa, wb) = (share, 1.0 - share);
    let alpha = a.a * wa + b.a * wb;
    let channel = |x: f32, y: f32| {
        if alpha > 0.0 {
            (x * a.a * wa + y * b.a * wb) / alpha
        } else {
            0.0
        }
    };
    gpui_kit::Rgba {
        r: channel(a.r, b.r),
        g: channel(a.g, b.g),
        b: channel(a.b, b.b),
        a: alpha,
    }
    .into()
}

/// `top` laid over `under`, both at their own opacity, as one colour.
pub fn over(top: Hsla, under: Hsla) -> Hsla {
    let (t, u) = (top.to_rgb(), under.to_rgb());
    let alpha = t.a + u.a * (1.0 - t.a);
    let channel = |x: f32, y: f32| {
        if alpha > 0.0 {
            (x * t.a + y * u.a * (1.0 - t.a)) / alpha
        } else {
            0.0
        }
    };
    gpui_kit::Rgba {
        r: channel(t.r, u.r),
        g: channel(t.g, u.g),
        b: channel(t.b, u.b),
        a: alpha,
    }
    .into()
}

/// The light off the top of a glazed surface (`--sheen`) laid over `face`: its top and its foot.
/// White at 3 % across the whole of it on the dark themes; on the light one white falling from
/// 70 % to 25 %.
pub fn sheen(light: bool, face: Hsla) -> (Hsla, Hsla) {
    let white = |alpha| hsla(0., 0., 1., alpha);
    if light {
        (over(white(0.7), face), over(white(0.25), face))
    } else {
        let lit = over(white(0.03), face);
        (lit, lit)
    }
}

/// The popover's base before it is lifted: the secondary background, whole. The stylesheet's is
/// 92 % of it, which let the list show through a popover; here nothing behind a popover or a
/// tooltip shows, on any theme or glass strength.
pub fn menu_base(p: Palette) -> Hsla {
    secondary(p)
}

/// The shadow a popover, a tooltip and the file preview casts, as the stylesheet writes one:
/// its offset down, its blur and its spread, in CSS pixels. Small and soft, one step of
/// elevation; its strength is per tone, [`popover_drop`].
pub const POPOVER_DROP: (f32, f32, f32) = (4.0, 12.0, -2.0);

/// The overlay layer a menu opened from a control draws on (`deferred(..).with_priority`).
pub const LAYER_MENU: usize = 30;
/// The overlay layer a tooltip draws on, above any menu.
pub const LAYER_TIP: usize = 40;

/// How dark [`POPOVER_DROP`] is on each tone: a light ground shows a black shadow several times
/// more than a dark one does, so the light theme's is lighter to read as the same height.
pub fn popover_drop(light: bool) -> Hsla {
    hsla(0., 0., 0., if light { 0.16 } else { 0.6 })
}

/// The Flashrail menu's and the action panel's fill: their base with the lift mixed in, 13 % of the
/// accent's ink on the dark themes, 55 % white on the light.
pub fn menu_fill(p: Palette) -> Hsla {
    if p.light {
        mix(hsla(0., 0., 1., 1.), 0.55, menu_base(p))
    } else {
        mix(accent(p, 1.0), 0.13, menu_base(p))
    }
}

/// The glaze's colours, from the stylesheet's `--glaze-*` and `--menu-*` tokens.
pub fn glaze(p: Palette) -> crate::ui::glaze::Glaze {
    let light = p.light;
    let accent = |alpha| accent(p, alpha);
    let white = |alpha| hsla(0., 0., 1., alpha);
    let pick = |dark: f32, lit: f32| if light { lit } else { dark };
    // The accent's tint mixed into the base, as the control's `background-color` is: 6 % of the
    // accent on the dark themes, 40 % white on the light.
    let tinted = |base: Hsla| {
        if light {
            mix(white(1.0), 0.4, base)
        } else {
            mix(accent(1.0), 0.06, base)
        }
    };
    crate::ui::glaze::Glaze {
        control: sheen(light, tinted(ink(light, 0.04))),
        unset: sheen(light, accent(0.16)),
        card: sheen(light, tinted(menu_base(p))),
        panel: sheen(light, tinted(white(0.03))),
        menu: sheen(light, menu_fill(p)),
        edge: hsla(0., 0., 0., pick(0.3, 0.1)),
        ring: accent(pick(0.3, 0.26)),
        ring_lit: accent(pick(0.42, 0.36)),
        inner: accent(pick(0.1, 0.06)),
        bounce: white(pick(0.08, 0.5)),
        lift: ink(light, pick(0.05, 0.03)),
        spec: white(pick(0.3, 0.85)),
        spec_lit: white(pick(0.45, 1.0)),
        spec_soft: white(pick(0.08, 0.35)),
        // On the light theme the rim is softer, so it reads as an edge and not a rule over a
        // face already near white (the stylesheet's is 0.5 on every theme).
        menu_rim: accent(pick(0.5, 0.3)),
        menu_inner: accent(0.16),
        menu_spec: white(0.55),
        menu_spec_soft: white(pick(0.1, 0.4)),
        opacity: 0.85,
    }
}

/// A colour written as `0xRRGGBB`, opaque.
fn hex(rgb: u32) -> Hsla {
    gpui_kit::rgb(rgb).into()
}

/// Spectral's surface (`--surface`): the window's fill where no glass shows (the opaque
/// fallback), and the ground every step of the window is worked out on.
pub const SPECTRAL_SURFACE: u32 = 0x111113;

/// How strongly a lighter step and a darker one (the hairline, a hovered row; the chin) are
/// laid over the window's fill: each a colour at this alpha that lands exactly on its token over
/// an opaque surface, so the glass keeps one see-through for every step.
pub const LIGHTER_STEP: f32 = 0.12;
pub const DARKER_STEP: f32 = 0.25;

/// `token`, as a colour laid at `alpha` over Spectral's surface lands on it: each channel solved
/// from `alpha * c + (1 - alpha) * surface = token`.
pub fn step(token: u32, alpha: f32) -> Hsla {
    let (t, s) = (hex(token).to_rgb(), hex(SPECTRAL_SURFACE).to_rgb());
    let solve = |t: f32, s: f32| ((t - (1.0 - alpha) * s) / alpha).clamp(0.0, 1.0);
    gpui_kit::Rgba {
        r: solve(t.r, s.r),
        g: solve(t.g, s.g),
        b: solve(t.b, s.b),
        a: alpha,
    }
    .into()
}

/// Spectral Monochrome's own colours (`[data-theme="spectral"]` in `theme.css`, SECTION-CE 2.1),
/// with its material as drawn ([`crate::ui::material::MATERIAL`]).
pub fn spectral() -> crate::ui::launcher::Spectral {
    spectral_of(crate::ui::material::MATERIAL)
}

/// Spectral's own colours with the material `m`: the slab is white laid flat over the glass at
/// `m.selected_opacity`, with an edge at `m.selected_edge`.
pub fn spectral_of(m: crate::ui::material::Material) -> crate::ui::launcher::Spectral {
    let white = |alpha: f32| hsla(0., 0., 1., alpha);
    crate::ui::launcher::Spectral {
        border: hex(0x2d2d31),
        edge_lit: hex(0x3a3a3f),
        elevated: hex(0x19191c),
        slab: white(m.selected_opacity),
        slab_edge: white(m.selected_edge),
        material: m,
        heading: hex(0xa4a4aa),
        legend: hex(0xc4c4ca),
        light: hex(0xffffff),
        tile: (hex(0x25252a), hex(0x1a1a1d)),
        tile_glyph: hex(0xe6e6ea),
        fringe: [
            hex(0x7fe7ff),
            hex(0xb79cff),
            hex(0xff7ad9),
            hex(0xffc46b),
            hex(0xff7a66),
        ],
        info_text: hex(0xd8d8dc),
        canvas: hex(0x09090b),
        surface: hex(SPECTRAL_SURFACE),
        selected_fill: hex(0x242427),
        button_hover: hex(0x2a2a2e),
    }
}

/// Spectral's question card: `--elevated` over a `--canvas` scrim at 0.6, a `--text-1` face for
/// a confirm that takes nothing away, `--selected-fill` faces for Cancel and a destructive
/// confirm, whose words are the semantic red (SECTION-CS3 4.2, SECTION-CE 10).
fn spectral_card(
    s: &crate::ui::launcher::Spectral,
    text_1: Hsla,
    text_2: Hsla,
    danger: Hsla,
) -> CardInks {
    CardInks {
        scrim: s.canvas.opacity(0.6),
        face: s.elevated,
        ring: s.border,
        lit: s.edge_lit,
        title: text_1,
        text: text_2,
        note: s.heading,
        primary: text_1,
        primary_hover: s.light,
        primary_words: s.surface,
        quiet: s.selected_fill,
        quiet_hover: s.button_hover,
        quiet_words: text_1,
        danger_words: danger,
        focus: text_1.opacity(0.85),
        focus_left: s.fringe[0].opacity(0.22),
        focus_right: s.fringe[3].opacity(0.18),
    }
}

/// The launcher's colours in Spectral: every ink opaque, the surfaces one neutral step apart,
/// no accent (selection is the slab, matches are light, an on switch is the primary ink). The
/// window's fill is the material's smoked glass over the compositor's sheet when `frosted`, else
/// the solid surface; every other step of the window is laid over it ([`step`]), so it is the
/// same either way.
pub fn spectral_colours(frosted: bool) -> RowColours {
    spectral_colours_of(frosted, crate::ui::material::MATERIAL)
}

/// [`spectral_colours`] with the material `m` (the pick shots draw each strength through this).
pub fn spectral_colours_of(frosted: bool, m: crate::ui::material::Material) -> RowColours {
    spectral_colours_with_glass(frosted, 1.0, m)
}

/// [`spectral_colours_of`] scaled by `glass` (`0.0` solid -> `1.0` material glass opacity).
pub fn spectral_colours_with_glass(
    frosted: bool,
    glass: f32,
    m: crate::ui::material::Material,
) -> RowColours {
    let s = spectral_of(m);
    let clear = hsla(0., 0., 0., 0.);
    let white = |alpha| hsla(0., 0., 1., alpha);
    let surface = hex(SPECTRAL_SURFACE);
    let fade = step(0x0d0d0f, DARKER_STEP);
    let (text_1, text_2) = (hex(0xf2f2f4), hex(0xb2b2b8));
    let hover = step(0x1a1a1d, LIGHTER_STEP);
    let flat = |colour: Hsla| (colour, colour);
    RowColours {
        light: false,
        hover,
        // The slab's own lit edges are drawn by the row; the glass themes' catch is not.
        catch: clear,
        bevel_lit: white(0.13),
        bevel_shade: clear,
        accent: text_1,
        accent_bright: text_2,
        chip: s.elevated,
        knob_on: surface,
        thumb: s.border,
        hairline_strong: s.border,
        menu_fill: s.elevated,
        menu_edge: s.border,
        menu_drop: popover_drop(false),
        glaze: crate::ui::glaze::Glaze {
            control: flat(s.elevated),
            unset: flat(s.elevated),
            card: flat(s.elevated),
            panel: flat(s.elevated),
            menu: flat(s.elevated),
            edge: clear,
            ring: s.border,
            ring_lit: s.edge_lit,
            inner: clear,
            bounce: clear,
            lift: white(0.03),
            spec: s.edge_lit,
            spec_lit: s.edge_lit,
            spec_soft: clear,
            menu_rim: s.border,
            menu_inner: clear,
            menu_spec: s.edge_lit,
            menu_spec_soft: clear,
            opacity: 1.0,
        },
        danger: hex(0xef4444),
        danger_text: hex(0xfca5a5),
        keycap_lit: s.edge_lit,
        keycap_shade: clear,
        keycap_drop: clear,
        keycap_drop_raised: clear,
        fill: if frosted {
            let g = glass.clamp(0.0, 1.0);
            let alpha = 1.0 - (1.0 - m.glass.opacity) * g;
            hex(m.glass.tint).opacity(alpha)
        } else {
            surface
        },
        fade,
        text: text_1,
        lead: s.heading,
        hairline: step(0x1f1f22, LIGHTER_STEP),
        selected: step(0x242427, LIGHTER_STEP),
        matched: s.light,
        meta: text_2,
        footer: text_2,
        info: s.info_text,
        info_fill: s.elevated,
        info_fill_strong: hex(0x242427),
        info_rim: s.border,
        info_top: s.edge_lit,
        info_foot: clear,
        tile: step(0x19191c, LIGHTER_STEP),
        tile_text: s.legend,
        text_2,
        card: spectral_card(&s, text_1, text_2, hex(0xfca5a5)),
        spectral: Some(s),
    }
}

/// The launcher's colours for `look` over a backdrop that shows: Spectral's smoked glass while a
/// backdrop is under it and its effects are on, solid with "Reduce effects" or no backdrop (the
/// desktop would show through unblurred); every other theme at its glass strength.
pub fn colours_of(look: &flashrail_core::presenter::Look) -> RowColours {
    colours_shown(look, true)
}

/// [`colours_of`], with whether the backdrop Windows was asked for shows (`shown`,
/// `summon::backdrop_shown`): Spectral's glass only over one that does, its surface solid
/// otherwise (the opaque fallback).
pub fn colours_shown(look: &flashrail_core::presenter::Look, shown: bool) -> RowColours {
    if look.theme == flashrail_core::preferences::Theme::Spectral {
        let frosted = shown
            && look.backdrop != flashrail_core::preferences::Backdrop::None
            && look.effects == flashrail_core::preferences::Effects::Full;
        return spectral_colours_with_glass(
            frosted,
            look.glass_strength,
            crate::ui::material::MATERIAL,
        );
    }
    let colours = row_colours(look.theme, look.glass_strength);
    if shown {
        colours
    } else {
        RowColours {
            fill: Hsla {
                a: 1.0,
                ..colours.fill
            },
            ..colours
        }
    }
}

/// The launcher's colours for `theme` at the glass strength `glass` (Spectral frosted).
pub fn row_colours(theme: flashrail_core::preferences::Theme, glass: f32) -> RowColours {
    if theme == flashrail_core::preferences::Theme::Spectral {
        return spectral_colours_with_glass(true, glass, crate::ui::material::MATERIAL);
    }
    let p = palette(theme);
    let light = p.light;
    let black = |alpha| hsla(0., 0., 0., alpha);
    let white = |alpha| hsla(0., 0., 1., alpha);
    RowColours {
        light,
        fill: window_fill(p, glass),
        fade: window_fill(p, glass),
        text: text(light),
        lead: text_muted(light),
        hairline: hairline(light),
        selected: accent(p, 0.16),
        matched: matched(p),
        meta: text_muted(light),
        footer: text_footer(light),
        // The `--info` family: on dark v0.4.8's, `--accent-blue` (#6b9dff), its face at 13 % and
        // 22 %, `--info-lit`'s rim, catch and shade; on light the ink deepened to read on its
        // face, the face lifted with white and lit from above. The outer bloom is left out (no
        // glows).
        info: gpui_kit::rgb(if light { 0x364e80 } else { 0x6b9dff }).into(),
        info_fill: gpui_kit::rgba(if light { 0xe8efff8c } else { 0x6b9dff21 }).into(),
        info_fill_strong: gpui_kit::rgba(if light { 0xdce7ffcc } else { 0x6b9dff38 }).into(),
        info_rim: if light {
            Hsla::from(gpui_kit::rgb(0x6b9dff)).opacity(0.3)
        } else {
            gpui_kit::rgba(0x6b9dff38).into()
        },
        info_top: white(if light { 0.85 } else { 0.18 }),
        info_foot: black(if light { 0.1 } else { 0.35 }),
        tile: tile_fill(p),
        tile_text: text_secondary(light),
        text_2: ink(light, 0.62),
        hover: ink(light, 0.04),
        catch: white(0.06),
        bevel_lit: white(if light { 0.8 } else { 0.1 }),
        bevel_shade: black(if light { 0.10 } else { 0.18 }),
        accent: accent(p, 1.0),
        accent_bright: accent_bright(p),
        chip: ink(light, 0.07),
        knob_on: core_background(p),
        thumb: ink(light, 0.16),
        hairline_strong: ink(light, if light { 0.16 } else { 0.12 }),
        menu_fill: menu_fill(p),
        menu_edge: black(if light { 0.12 } else { 0.45 }),
        menu_drop: popover_drop(light),
        glaze: glaze(p),
        danger: gpui_kit::rgb(if light { 0xb91c1c } else { 0xef4444 }).into(),
        danger_text: gpui_kit::rgb(if light { 0xb91c1c } else { 0xfca5a5 }).into(),
        keycap_lit: white(if light { 0.9 } else { 0.12 }),
        keycap_shade: black(if light { 0.12 } else { 0.35 }),
        keycap_drop: black(if light { 0.12 } else { 0.45 }),
        keycap_drop_raised: black(if light { 0.16 } else { 0.45 }),
        // The card on the theme's own steps: its popover face and edge, its selected step for
        // Cancel, the text ink for a confirm that takes nothing away, its accent for focus.
        card: CardInks {
            scrim: black(if light { 0.2 } else { 0.35 }),
            face: menu_fill(p),
            ring: ink(light, if light { 0.16 } else { 0.12 }),
            lit: white(if light { 0.8 } else { 0.1 }),
            title: text(light),
            text: text_secondary(light),
            note: text_muted(light),
            primary: text(light),
            primary_hover: text(light),
            primary_words: core_background(p),
            quiet: ink(light, 0.08),
            quiet_hover: ink(light, 0.12),
            quiet_words: text(light),
            danger_words: gpui_kit::rgb(if light { 0xb91c1c } else { 0xfca5a5 }).into(),
            focus: accent(p, 1.0),
            focus_left: hsla(0., 0., 0., 0.),
            focus_right: hsla(0., 0., 0., 0.),
        },
        spectral: None,
    }
}

/// The brightest step of the accent: an alias chip's text, and the dictation pill's waveform and
/// words, the one token bright enough to read at a line a pixel and a half wide.
pub fn accent_bright(p: Palette) -> Hsla {
    gpui_kit::rgb(p.accent_bright).into()
}

/// Spectral's accent and its brightest step as the assistant's orb and the dictation pill draw
/// them: Frost's (`#97b1b9`, `#c8e0e8`, which Sill's Spectral inherited for its orb) turned to
/// the grey of the same luminance, with Spectral's two points of blue.
const SPECTRAL_VOICE: (u32, u32) = (0xadadaf, 0xdbdbdd);

/// The palette the assistant's orb and the dictation pill draw in: the theme's own, except on
/// Spectral, whose accent is near white for selection and would blow the orb out to a white
/// disc; there they keep Sill's lightness without its hue.
pub fn voice_palette(theme: flashrail_core::preferences::Theme) -> Palette {
    let own = palette(theme);
    match theme {
        flashrail_core::preferences::Theme::Spectral => Palette {
            accent: SPECTRAL_VOICE.0,
            accent_bright: SPECTRAL_VOICE.1,
            ..own
        },
        _ => own,
    }
}

/// The dictation pill's face, its top and its foot. Dark, it is `.sill-glaze` on `--glaze-base:
/// var(--shade-5)`: the glaze's tint mixed into a deep shade and the light off its top over that,
/// the one glazed surface with nothing under it but the desktop. Light, the face is pale:
/// Sill's white-over-black came out mid grey, under which the pill's red words fell below 4.5:1.
pub fn pill_face(p: Palette) -> (Hsla, Hsla) {
    let tinted = if p.light {
        hsla(0., 0., 0.94, 0.96)
    } else {
        mix(accent(p, 1.0), 0.06, hsla(0., 0., 0., 0.86))
    };
    sheen(p.light, tinted)
}

/// `--elevation-pill`, the long shadow the dictation pill casts on the desktop: its offset down,
/// blur and spread in CSS pixels, at [`PILL_ELEVATION_ALPHA`] black.
pub const PILL_ELEVATION: (f32, f32, f32) = (10.0, 30.0, -8.0);
pub const PILL_ELEVATION_ALPHA: f32 = 0.7;

/// `--elevation-2`, the short shadow that gives a raised card contact with the surface it rests
/// on: its offset down and its blur in CSS pixels, and its strength.
pub const ELEVATION_2: (f32, f32, f32) = (1.0, 3.0, 0.4);

/// The theme's deepest surface: a switch's knob when it is on.
pub fn core_background(p: Palette) -> Hsla {
    gpui_kit::rgb(p.core).into()
}

/// A mark's tile in `hue`: one fixed lightness and a tenth of chroma, a step lighter on the
/// light theme (`--tile-<hue>`).
pub fn tile_hue(hue: flashrail_core::launcher::marks::Hue, light: bool) -> Hsla {
    use flashrail_core::launcher::marks::Hue;
    let (dark, lit) = match hue {
        Hue::Red => (0xa45953, 0xbb6d67),
        Hue::Orange => (0x9e6033, 0xb47548),
        Hue::Amber => (0x906a21, 0xa67f38),
        Hue::Olive => (0x70782c, 0x848d42),
        Hue::Green => (0x49814c, 0x5e9660),
        Hue::Teal => (0x28836e, 0x339a83),
        Hue::Cyan => (0x267e90, 0x2695ac),
        Hue::Blue => (0x4773ab, 0x5c88c1),
        Hue::Indigo => (0x646bab, 0x7880c2),
        Hue::Violet => (0x7b63a3, 0x8f78ba),
        Hue::Magenta => (0x955a89, 0xab6e9e),
        Hue::Rose => (0x9f5774, 0xb56c89),
        Hue::Brown => (0x816249, 0x99795f),
        Hue::Slate => (0x677380, 0x7b8895),
    };
    gpui_kit::rgb(if light { lit } else { dark }).into()
}

/// The faces Flashrail carries that loaded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Loaded {
    pub satoshi: bool,
    pub inter: bool,
}

/// The face a look sets the launcher in (`--font`, `--font-display`, `--font-features`): the
/// family its words take, the one the search field's larger text takes (only Segoe UI
/// Variable has a separate display cut), and the face's OpenType features.
#[derive(Clone, Debug, PartialEq)]
pub struct Typeface {
    pub family: gpui_kit::SharedString,
    pub display: gpui_kit::SharedString,
    pub features: gpui_kit::FontFeatures,
}

/// Windows' own text face, and its display cut: the fallback for a face that did not load.
pub const SEGOE_TEXT: &str = "Segoe UI Variable Text";
pub const SEGOE_DISPLAY: &str = "Segoe UI Variable Display";

/// The face `font` names, as v0.4.8's `:root[data-font]` blocks set it: Satoshi; Inter with
/// `cv05` and `cv08` on and `calt` off, so `l` and `1` part in a path or a shortcut; or Segoe
/// UI Variable, its Text cut for words and its Display cut for the query. A bundled face that
/// did not load falls through to Segoe UI Variable Text, as the stylesheet's stack does.
pub fn typeface(font: flashrail_core::preferences::InterfaceFont, loaded: Loaded) -> Typeface {
    use flashrail_core::preferences::InterfaceFont;
    let same = |family: &'static str, features: Vec<(String, u32)>| Typeface {
        family: family.into(),
        display: family.into(),
        features: gpui_kit::FontFeatures(std::sync::Arc::new(features)),
    };
    match font {
        InterfaceFont::Satoshi if loaded.satoshi => same(crate::fonts::SATOSHI_FAMILY, Vec::new()),
        InterfaceFont::Inter if loaded.inter => same(
            crate::fonts::INTER_FAMILY,
            vec![("cv05".into(), 1), ("cv08".into(), 1), ("calt".into(), 0)],
        ),
        InterfaceFont::System => Typeface {
            display: SEGOE_DISPLAY.into(),
            ..same(SEGOE_TEXT, Vec::new())
        },
        _ => same(SEGOE_TEXT, Vec::new()),
    }
}

/// `face`'s features with a letter spacing of `em` ems added, the feature the vendored
/// DirectWrite layer turns into character spacing: what GPUI's text style takes
/// to track a run tighter (negative) or looser.
pub fn tracked(face: &Typeface, em: f32) -> gpui_kit::FontFeatures {
    let mut features = face.features.0.as_ref().clone();
    features.push(gpui_windows::letter_spacing_feature(em));
    gpui_kit::FontFeatures(std::sync::Arc::new(features))
}

/// Writes `look` into GPUI's theme: its mode, its colours, and its face.
pub fn apply(look: flashrail_core::presenter::Look, loaded: Loaded, cx: &mut App) {
    let theme = look.theme;
    let p = palette(theme);
    let face = typeface(look.font, loaded);
    let light = is_light(theme);
    let mode = if light {
        ThemeMode::Light
    } else {
        ThemeMode::Dark
    };
    Theme::update(cx, |current| {
        if current.mode != mode {
            current.mode = mode;
        }
    });
    // Spectral's inks are opaque: the field's text, its prompt in `--text-3`, its border the
    // hairline, its selection light at 40 %.
    let (foreground, prompt, border) = if theme == flashrail_core::preferences::Theme::Spectral {
        let c = spectral_colours(true);
        (c.text, c.lead, c.hairline)
    } else {
        (text(light), text_prompt(light), hairline(light))
    };
    Theme::update(cx, |current| {
        current.font_family = face.family.clone();
        current.colors.foreground = foreground;
        current.colors.muted_foreground = prompt;
        current.colors.border = border;
        // A field draws its selected text in the accent at 40 %.
        current.colors.accent = accent(p, 1.0);
        current.tokens.background = gpui_kit::transparent_black().into();
    });
}

/// The caret's blink as Windows has it: each phase of the blink time, continuing while focused
/// rather than freezing solid after Windows' 5-second idle timeout; steady when Windows does not
/// blink it.
pub fn caret_blink(settings: flashrail_core::session::SystemSettings) -> CursorBlink {
    match settings.caret_blink_ms {
        None => CursorBlink::steady(),
        Some(ms) => CursorBlink::blinking(std::time::Duration::from_millis(ms.into())),
    }
}

/// Writes the caret's blink into GPUI's theme, which every field reads.
pub fn apply_caret(settings: flashrail_core::session::SystemSettings, cx: &mut App) {
    let blink = caret_blink(settings);
    Theme::update(cx, |current| {
        if current.cursor_blink != blink {
            current.cursor_blink = blink;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use flashrail_core::preferences::Theme;

    /// The caret blinks at Windows' blink time without freezing after Windows' 5-second idle
    /// timeout; a caret Windows does not blink is steady.
    #[test]
    fn the_caret_blinks_as_windows_has_it() {
        use flashrail_core::session::SystemSettings;
        use std::time::Duration;
        let windows = SystemSettings {
            reduce_motion: false,
            caret_blink_ms: Some(530),
            caret_timeout_ms: Some(5_000),
        };
        let blink = caret_blink(windows);
        assert_eq!(blink.interval(), Some(Duration::from_millis(530)));
        assert_eq!(blink.idle_timeout(), None);
        let forever = caret_blink(SystemSettings {
            caret_timeout_ms: None,
            ..windows
        });
        assert_eq!(forever.idle_timeout(), None);
        let steady = caret_blink(SystemSettings {
            caret_blink_ms: None,
            ..windows
        });
        assert!(steady.is_steady());
    }

    /// `over` laid on `under` at its own opacity, as sRGB channels from 0 to 1.
    fn over(colour: Hsla, under: [f32; 3]) -> [f32; 3] {
        let top = colour.to_rgb();
        let mix = |a: f32, b: f32| a * top.a + b * (1.0 - top.a);
        [
            mix(top.r, under[0]),
            mix(top.g, under[1]),
            mix(top.b, under[2]),
        ]
    }

    /// WCAG's relative luminance.
    fn luminance(rgb: [f32; 3]) -> f32 {
        let linear = |c: f32| {
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(rgb[0]) + 0.7152 * linear(rgb[1]) + 0.0722 * linear(rgb[2])
    }

    fn contrast(a: [f32; 3], b: [f32; 3]) -> f32 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// The window's surface and a selected row on it, the surface's own colour standing for
    /// the backdrop it is laid over.
    fn grounds(theme: Theme) -> ([f32; 3], [f32; 3]) {
        let p = palette(theme);
        let mut surface = window_fill(p, 1.0);
        surface.a = 1.0;
        let row = over(surface, [0.0; 3]);
        (row, over(accent(p, 0.16), row))
    }

    #[test]
    fn the_light_themes_secondary_text_and_matches_read_on_a_row_and_a_selected_row() {
        let colours = row_colours(Theme::FrostLight, 1.0);
        let (row, selected) = grounds(Theme::FrostLight);
        let meta = contrast(over(colours.meta, row), row);
        assert!(meta >= 4.5, "secondary text {meta:.2}:1 on the window");
        for (ground, named) in [(row, "a row"), (selected, "the selected row")] {
            let matched = contrast(over(colours.matched, ground), ground);
            assert!(matched >= 3.0, "matched letters {matched:.2}:1 on {named}");
        }
        // The hierarchy holds: the title over the tile's letter over the secondary text.
        assert!(colours.text.a > colours.tile_text.a && colours.tile_text.a > colours.meta.a);
    }

    #[test]
    fn the_dark_theme_keeps_v048s_secondary_text_and_match_colour() {
        let colours = row_colours(Theme::Frost, 1.0);
        assert_eq!(colours.meta, ink(false, 0.5));
        assert_eq!(colours.tile_text, ink(false, 0.62));
        assert_eq!(colours.matched, accent(palette(Theme::Frost), 1.0));
    }

    /// Each face is v0.4.8's: Satoshi plain, Inter with its two alternates on and contextual
    /// alternates off, Segoe UI Variable with its display cut for the query; a bundled face that
    /// did not load falls through to Segoe UI Variable Text, and the letter spacing joins the
    /// face's own features.
    #[test]
    fn each_face_is_v048s_with_its_features() {
        use flashrail_core::preferences::InterfaceFont;
        let both = Loaded {
            satoshi: true,
            inter: true,
        };
        let satoshi = typeface(InterfaceFont::Satoshi, both);
        assert_eq!(satoshi.family.as_ref(), crate::fonts::SATOSHI_FAMILY);
        assert!(satoshi.features.tag_value_list().is_empty());
        let inter = typeface(InterfaceFont::Inter, both);
        assert_eq!(inter.family.as_ref(), crate::fonts::INTER_FAMILY);
        assert_eq!(
            inter.features.tag_value_list(),
            [("cv05".into(), 1), ("cv08".into(), 1), ("calt".into(), 0)]
        );
        let system = typeface(InterfaceFont::System, both);
        assert_eq!(
            (system.family.as_ref(), system.display.as_ref()),
            (SEGOE_TEXT, SEGOE_DISPLAY)
        );
        let none = typeface(InterfaceFont::Inter, Loaded::default());
        assert_eq!(none.family.as_ref(), SEGOE_TEXT);
        assert!(none.features.tag_value_list().is_empty());
        let tight = tracked(&inter, -0.01);
        assert_eq!(tight.tag_value_list().len(), 4);
        assert_eq!(
            tight.tag_value_list()[3],
            gpui_windows::letter_spacing_feature(-0.01)
        );
    }

    /// Spectral's smoked glass keeps its inks readable over any desktop. The glass lies over
    /// Windows' host backdrop, the desktop blurred and unlifted, so over a white and a black
    /// desktop it reads white and black (`SHEET_OVER_WHITE`, `SHEET_OVER_BLACK`); the upper light adds its white where it falls.
    /// Titles, the secondary words, a
    /// heading and the prompt hold at least 4.5:1 on the glass, each under the most light that
    /// falls on it, and the secondary words on the selected slab; for the glass Brandon picked with
    /// every strength of the light, the drawn light (the brightest) among them. With effects
    /// reduced, no backdrop, or one Windows does not show, the surface is solid.
    #[test]
    fn spectral_glass_reads_over_a_white_or_a_black_desktop() {
        use crate::ui::launcher::{
            LEAD_BOX, LIST_INSET, ROW_INSET, SEARCH_GAP, SEARCH_HEIGHT, SEARCH_INSET,
        };
        use crate::ui::material::{light_at, material, spill, GLASS_PICK, LIGHT};
        let width = 750.0;
        let prompt = SEARCH_INSET + LEAD_BOX + SEARCH_GAP;
        // The most light along a run of `length` from `x` at `y`.
        let lit = |glows: &[crate::ui::material::Glow], x: f32, length: f32, y: f32| {
            (0..=length as u32)
                .map(|dx| light_at(glows, x + dx as f32, y))
                .fold(0.0, f32::max)
        };
        let picks = (0..LIGHT.len()).map(|light| (GLASS_PICK, light));
        for (glass, light) in picks {
            let m = material(glass, light);
            let c = spectral_colours_of(true, m);
            let s = c.spectral.expect("Spectral");
            let glows = spill(&m, width);
            let white = |alpha: f32| hsla(0., 0., 1., alpha);
            let sheet = |luma: f32| [luma / 255.0; 3];
            for (desktop, named) in [
                (sheet(crate::ui::material::SHEET_OVER_WHITE), "white"),
                (sheet(crate::ui::material::SHEET_OVER_BLACK), "black"),
            ] {
                let glass_over = over(c.fill, desktop);
                let under = |light: f32| over(white(light), glass_over);
                let field = under(lit(&glows, prompt, 260.0, SEARCH_HEIGHT / 2.0));
                let heading = under(lit(
                    &glows,
                    LIST_INSET + ROW_INSET,
                    120.0,
                    SEARCH_HEIGHT + 12.0,
                ));
                let row = under(lit(&glows, 0.0, width, SEARCH_HEIGHT + 1.0 + 20.0));
                let slab = over(s.slab, row);
                for (what, ink, ground) in [
                    ("a title", c.text, row),
                    ("a source or kind", c.meta, row),
                    ("a heading", s.heading, heading),
                    ("the prompt", c.lead, field),
                    ("a source on the slab", c.text_2, slab),
                ] {
                    let ratio = contrast(over(ink, ground), ground);
                    assert!(
                        ratio >= 4.5,
                        "glass {glass}, light {light}: {what} reads {ratio:.2}:1 over a \
                         {named} desktop"
                    );
                }
            }
        }
        assert_eq!(
            spectral_colours(false).fill.a,
            1.0,
            "the solid surface is not solid"
        );
        use flashrail_core::preferences::{Appearance, Backdrop, Effects};
        let look = |appearance: Appearance| flashrail_core::presenter::Look::of(&appearance);
        assert_eq!(
            colours_of(&look(Appearance::default())).fill.a,
            crate::ui::material::MATERIAL.glass.opacity
        );
        assert_eq!(
            colours_shown(&look(Appearance::default()), false).fill.a,
            1.0,
            "the glass is laid over a backdrop Windows does not show"
        );
        for theme in [
            flashrail_core::preferences::Theme::FrostLight,
            flashrail_core::preferences::Theme::Frost,
            flashrail_core::preferences::Theme::Oilslick,
        ] {
            let classic = Appearance {
                theme,
                ..Appearance::default()
            };
            assert_eq!(
                colours_shown(&look(classic), false).fill.a,
                1.0,
                "{theme:?} lets the desktop show through unblurred"
            );
        }
        let reduced = Appearance {
            effects: Effects::Reduced,
            ..Appearance::default()
        };
        assert_eq!(
            colours_of(&look(reduced)).fill.a,
            1.0,
            "reduced effects are frosted"
        );
        let bare = Appearance {
            backdrop: Backdrop::None,
            ..Appearance::default()
        };
        assert_eq!(
            colours_of(&look(bare)).fill.a,
            1.0,
            "frosted with no backdrop under it"
        );
    }

    /// The surface thickens as the glass strength drops: the tint alone at 1, solid at 0.
    #[test]
    fn the_surface_follows_the_glass_strength() {
        let p = palette(Theme::Ember);
        assert!((window_fill(p, 1.0).a - 0.88).abs() < 1e-4);
        assert!((window_fill(p, 0.5).a - 0.94).abs() < 1e-4);
        assert!((window_fill(p, 0.0).a - 1.0).abs() < 1e-4);
        let solid = window_fill(p, 0.0).to_rgb();
        let ember = Hsla::from(gpui_kit::rgb(0x1c1715)).to_rgb();
        assert!((solid.r - ember.r).abs() < 1e-3 && (solid.b - ember.b).abs() < 1e-3);
    }

    /// The footer's words read at least as the status line beside them: a heading's ink.
    #[test]
    fn the_footers_words_are_a_headings_ink_on_both_themes() {
        for (theme, heading, footer) in [(Theme::Frost, 0.5, 0.5), (Theme::FrostLight, 0.62, 0.62)]
        {
            let colours = row_colours(theme, 1.0);
            let light = theme == Theme::FrostLight;
            assert_eq!(
                colours.lead,
                ink(light, heading),
                "{theme:?}: a heading's ink"
            );
            assert_eq!(
                colours.footer,
                ink(light, footer),
                "{theme:?}: the footer's words"
            );
        }
    }
}
