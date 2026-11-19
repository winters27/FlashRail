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
    RowColours {
        fill: window_fill(light),
        text: text(light),
        lead: text_muted(light),
        hairline: hairline(light),
        selected: accent(light, 0.16),
        matched: accent(light, 1.0),
        meta: text_muted(light),
        tile: tile_fill(light),
        tile_text: text_secondary(light),
    }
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
