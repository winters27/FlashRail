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
//! they draw frost's. The changes from v0.4.8: the field's prompt, raised to
//! about 4.5:1 against the window's surface on both themes; and on the light
//! theme, the secondary text raised to at least 4.5:1 and the matched letters
//! drawn in the accent's deepest step, at least 3:1 on a row and a selected row, and the info
//! and danger inks deepened to read on a pale surface; and on both, the footer's words at a
//! heading's ink.

use gpui_kit::base::input::CursorBlink;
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
pub fn matched(light: bool) -> Hsla {
    if light {
        accent_bright(light)
    } else {
        accent(light, 1.0)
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

/// The theme's secondary background, opaque: what the window's surface and a popover's base
/// are made of.
pub fn secondary(light: bool) -> Hsla {
    gpui_kit::rgb(if light { 0xdadbdf } else { 0x1a1a1b }).into()
}

/// The window's surface: the secondary background at 88 %, over the backdrop.
///
/// Frost's for every dark theme until the other themes' surfaces are carried
/// here; frost-light's for the light one.
pub fn window_fill(light: bool) -> Hsla {
    secondary(light).opacity(0.88)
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

/// The popover's base before it is lifted: the secondary background at 92 %.
pub fn menu_base(light: bool) -> Hsla {
    secondary(light).opacity(0.92)
}

/// The Sill menu's and the action panel's fill: their base with the lift mixed in, 13 % of the
/// accent's ink on the dark themes, 55 % white on the light.
pub fn menu_fill(light: bool) -> Hsla {
    if light {
        mix(hsla(0., 0., 1., 1.), 0.55, menu_base(light))
    } else {
        mix(accent(light, 1.0), 0.13, menu_base(light))
    }
}

/// The glaze's colours, from the stylesheet's `--glaze-*` and `--menu-*` tokens.
pub fn glaze(light: bool) -> crate::ui::glaze::Glaze {
    let white = |alpha| hsla(0., 0., 1., alpha);
    let pick = |dark: f32, lit: f32| if light { lit } else { dark };
    // The accent's tint mixed into the base, as the control's `background-color` is: 6 % of the
    // accent on the dark themes, 40 % white on the light.
    let tinted = |base: Hsla| {
        if light {
            mix(white(1.0), 0.4, base)
        } else {
            mix(accent(light, 1.0), 0.06, base)
        }
    };
    crate::ui::glaze::Glaze {
        control: sheen(light, tinted(ink(light, 0.04))),
        unset: sheen(light, accent(light, 0.16)),
        card: sheen(light, tinted(menu_base(light))),
        menu: sheen(light, menu_fill(light)),
        edge: hsla(0., 0., 0., pick(0.3, 0.1)),
        ring: accent(light, pick(0.3, 0.26)),
        ring_lit: accent(light, pick(0.42, 0.36)),
        inner: accent(light, pick(0.1, 0.06)),
        bounce: white(pick(0.08, 0.5)),
        lift: ink(light, pick(0.05, 0.03)),
        spec: white(pick(0.3, 0.85)),
        spec_lit: white(pick(0.45, 1.0)),
        spec_soft: white(pick(0.08, 0.35)),
        menu_rim: accent(light, 0.5),
        menu_inner: accent(light, 0.16),
        menu_spec: white(0.55),
        menu_spec_soft: white(pick(0.1, 0.4)),
        opacity: 0.85,
    }
}

/// The footer's recessed band: black over the surface.
pub fn chin(light: bool) -> Hsla {
    hsla(0., 0., 0., if light { 0.045 } else { 0.16 })
}

/// What the list fades into where it meets the footer: the window's surface with the footer's
/// band laid on it, at the surface's own opacity over the backdrop.
pub fn fade(light: bool) -> Hsla {
    let surface = window_fill(light).to_rgb();
    let shade = 1.0 - chin(light).a;
    gpui_kit::Rgba {
        r: surface.r * shade,
        g: surface.g * shade,
        b: surface.b * shade,
        a: surface.a,
    }
    .into()
}

/// The launcher's colours for `theme`.
pub fn row_colours(theme: sill_core::preferences::Theme) -> RowColours {
    let light = is_light(theme);
    let black = |alpha| hsla(0., 0., 0., alpha);
    let white = |alpha| hsla(0., 0., 1., alpha);
    RowColours {
        light,
        fill: window_fill(light),
        fade: fade(light),
        text: text(light),
        lead: text_muted(light),
        hairline: hairline(light),
        selected: accent(light, 0.16),
        matched: matched(light),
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
        tile: tile_fill(light),
        tile_text: text_secondary(light),
        text_2: ink(light, 0.62),
        hover: ink(light, 0.04),
        catch: white(0.06),
        bevel_lit: white(if light { 0.8 } else { 0.1 }),
        bevel_shade: black(if light { 0.07 } else { 0.18 }),
        accent: accent(light, 1.0),
        accent_bright: accent_bright(light),
        chip: ink(light, 0.07),
        knob_on: core_background(light),
        thumb: ink(light, 0.16),
        chin: chin(light),
        hairline_strong: ink(light, if light { 0.16 } else { 0.12 }),
        menu_fill: menu_fill(light),
        menu_edge: black(if light { 0.12 } else { 0.45 }),
        // `--elevation-menu`, which the light theme does not restate.
        menu_drop: black(0.7),
        glaze: glaze(light),
        danger: gpui_kit::rgb(if light { 0xb91c1c } else { 0xef4444 }).into(),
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

/// The caret's blink as Windows has it: each phase of the blink time, stopping once the caret
/// timeout has passed since the last keystroke; steady when Windows does not blink it.
pub fn caret_blink(settings: sill_core::session::SystemSettings) -> CursorBlink {
    match settings.caret_blink_ms {
        None => CursorBlink::steady(),
        Some(ms) => {
            let blink = CursorBlink::blinking(std::time::Duration::from_millis(ms.into()));
            match settings.caret_timeout_ms {
                Some(timeout) => {
                    blink.with_idle_timeout(std::time::Duration::from_millis(timeout.into()))
                }
                None => blink,
            }
        }
    }
}

/// Writes the caret's blink into GPUI's theme, which every field reads.
pub fn apply_caret(settings: sill_core::session::SystemSettings, cx: &mut App) {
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
    use sill_core::preferences::Theme;

    /// The caret blinks at Windows' blink time and stops at its timeout; a caret Windows
    /// does not blink is steady.
    #[test]
    fn the_caret_blinks_as_windows_has_it() {
        use sill_core::session::SystemSettings;
        use std::time::Duration;
        let windows = SystemSettings {
            reduce_motion: false,
            caret_blink_ms: Some(530),
            caret_timeout_ms: Some(5_000),
        };
        let blink = caret_blink(windows);
        assert_eq!(blink.interval(), Some(Duration::from_millis(530)));
        assert_eq!(blink.idle_timeout(), Some(Duration::from_secs(5)));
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
    fn grounds(light: bool) -> ([f32; 3], [f32; 3]) {
        let mut surface = window_fill(light);
        surface.a = 1.0;
        let row = over(surface, [0.0; 3]);
        (row, over(accent(light, 0.16), row))
    }

    #[test]
    fn the_light_themes_secondary_text_and_matches_read_on_a_row_and_a_selected_row() {
        let colours = row_colours(Theme::FrostLight);
        let (row, selected) = grounds(true);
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
        let colours = row_colours(Theme::Frost);
        assert_eq!(colours.meta, ink(false, 0.5));
        assert_eq!(colours.tile_text, ink(false, 0.62));
        assert_eq!(colours.matched, accent(false, 1.0));
    }

    /// The footer's words read at least as the status line beside them: a heading's ink.
    #[test]
    fn the_footers_words_are_a_headings_ink_on_both_themes() {
        for (theme, heading, footer) in [(Theme::Frost, 0.5, 0.5), (Theme::FrostLight, 0.62, 0.62)]
        {
            let colours = row_colours(theme);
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
