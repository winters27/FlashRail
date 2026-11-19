//! Sill's palette written into GPUI's theme.
//!
//! In two updates, because setting the theme's mode loads that mode's own
//! colours over whatever was there: the mode first, and only when it changes;
//! then Sill's colours, with the background made clear last, so the backdrop
//! shows through the view. Written only through `Theme::update`, which keeps
//! the theme's copies of each colour in step.
//!
//! The colours are the ones v0.4.8's stylesheet gives frost, which every dark
//! theme shares but for its accent and surface, and frost-light, its one light
//! theme. The other dark themes' accents and surfaces are not carried yet, so
//! they draw frost's. The one deliberate change from v0.4.8 is the field's
//! prompt, raised to about 4.5:1 against the window's surface on both themes.

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{hsla, App, Hsla};

use crate::ui::launcher::RowColours;

/// Whether `theme` is drawn light.
pub fn is_light(theme: sill_core::preferences::Theme) -> bool {
    matches!(theme, sill_core::preferences::Theme::FrostLight)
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
    ink(light, 0.62)
}

/// The muted text a lead glyph, a row's source and its kind are drawn in.
pub fn text_muted(light: bool) -> Hsla {
    ink(light, 0.5)
}

/// The field's prompt: about 4.5:1 against the window's surface, measured on
/// screenshots of both themes, and still a step below typed text.
pub fn text_prompt(light: bool) -> Hsla {
    ink(light, if light { 0.58 } else { 0.47 })
}

/// A one-pixel line between bands.
pub fn hairline(light: bool) -> Hsla {
    ink(light, if light { 0.09 } else { 0.07 })
}

/// The quiet fill a lettered tile sits on.
pub fn tile_fill(light: bool) -> Hsla {
    ink(light, 0.07)
}

/// The accent at `alpha`: frost's for every dark theme until the others'
/// accents are carried here, frost-light's for the light one. The accent marks
/// selection, matches, focus and affirmative state, nothing else.
pub fn accent(light: bool, alpha: f32) -> Hsla {
    let mut accent: Hsla = gpui_kit::rgb(if light { 0x5d7f8a } else { 0x97b1b9 }).into();
    accent.a = alpha;
    accent
}

/// The window's surface: the secondary background at 88 %, over the backdrop.
///
/// Frost's for every dark theme until the other themes' surfaces are carried
/// here; frost-light's for the light one.
pub fn window_fill(light: bool) -> Hsla {
    let (r, g, b) = if light {
        (0xda, 0xdb, 0xdf)
    } else {
        (0x1a, 0x1a, 0x1b)
    };
    let mut fill: Hsla = gpui_kit::rgb((r << 16) | (g << 8) | b).into();
    fill.a = 0.88;
    fill
}

/// The launcher's colours for `theme`.
pub fn row_colours(theme: sill_core::preferences::Theme) -> RowColours {
    let light = is_light(theme);
    let black = |alpha| hsla(0., 0., 0., alpha);
    let white = |alpha| hsla(0., 0., 1., alpha);
    RowColours {
        light,
        fill: window_fill(light),
        text: text(light),
        lead: text_muted(light),
        hairline: hairline(light),
        selected: accent(light, 0.16),
        matched: accent(light, 1.0),
        meta: text_muted(light),
        tile: tile_fill(light),
        tile_text: text_secondary(light),
        hover: ink(light, 0.04),
        catch: white(0.06),
        bevel_lit: white(if light { 0.8 } else { 0.1 }),
        bevel_shade: black(if light { 0.07 } else { 0.18 }),
        accent: accent(light, 1.0),
        accent_bright: accent_bright(light),
        chip: ink(light, 0.07),
        knob_on: core_background(light),
        thumb: ink(light, 0.16),
        chin: black(if light { 0.045 } else { 0.16 }),
        hairline_strong: ink(light, if light { 0.16 } else { 0.12 }),
        // The menu's base mixed with its lift: frost's base at 92 % under 13 % of the accent's
        // ink, frost-light's under 55 % white.
        menu_fill: if light {
            gpui_kit::rgba(0xeeeff1f6).into()
        } else {
            gpui_kit::rgba(0x2a2e30ed).into()
        },
        menu_edge: black(if light { 0.12 } else { 0.45 }),
        menu_drop: black(if light { 0.25 } else { 0.7 }),
        menu_rim: accent(light, 0.25),
        danger: gpui_kit::rgb(0xef4444).into(),
        // v0.4.8's keycap is a radial gradient, lit at its foot; its face is drawn here as the
        // colour the gradient settles on across the cap.
        keycap: gpui_kit::rgb(if light { 0xd9dade } else { 0x17181a }).into(),
        keycap_lit: white(if light { 0.9 } else { 0.12 }),
        keycap_shade: black(if light { 0.12 } else { 0.35 }),
        keycap_drop: black(if light { 0.12 } else { 0.45 }),
    }
}

/// The brightest step of the accent: an alias chip's text.
pub fn accent_bright(light: bool) -> Hsla {
    gpui_kit::rgb(if light { 0x395660 } else { 0xc8e0e8 }).into()
}

/// The theme's deepest surface: a switch's knob when it is on.
pub fn core_background(light: bool) -> Hsla {
    gpui_kit::rgb(if light { 0xc9cacd } else { 0x0c0c0d }).into()
}

/// A mark's tile in `hue`: one fixed lightness and a tenth of chroma, a step lighter on the
/// light theme (`--tile-<hue>`).
pub fn tile_hue(hue: sill_core::launcher::marks::Hue, light: bool) -> Hsla {
    use sill_core::launcher::marks::Hue;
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

/// Writes `theme` into GPUI's theme, Satoshi as the face when it loaded.
pub fn apply(theme: sill_core::preferences::Theme, satoshi: bool, cx: &mut App) {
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
    Theme::update(cx, |current| {
        if satoshi {
            current.font_family = crate::fonts::SATOSHI_FAMILY.into();
        }
        current.colors.foreground = text(light);
        current.colors.muted_foreground = text_prompt(light);
        current.colors.border = hairline(light);
        // A field draws its selected text in the accent at 40 %.
        current.colors.accent = accent(light, 1.0);
        current.tokens.background = gpui_kit::transparent_black().into();
    });
}
