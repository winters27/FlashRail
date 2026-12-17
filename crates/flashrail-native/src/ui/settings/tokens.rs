//! Spectral Monochrome and multi-theme colour, surface, spacing, and lighting
//! tokens for the native Settings window.
//!
//! Settings uses Spectral Monochrome at 15% artistic intensity: smoked glass in
//! the sidebar and title strip, a razor-sharp solid/near-solid content canvas,
//! calm elevated `#161619` section trays separated by 24 px topic gaps and 1 px
//! inset `#202024` row hairlines, and >= 4.5:1 text contrast on every surface
//! across Spectral and all 7 legacy themes (including Frost Light).

use flashrail_core::preferences::{Backdrop, Effects, Theme};
use flashrail_core::presenter::Look;
use gpui_kit::{hsla, rgb, Hsla};

use crate::ui::material::{Light, Material, MATERIAL};
use crate::ui::theme;

/// Layout and spacing metrics for the Settings window.
/// Tuned for Raycast-calm compact density: crisp 13 px titles, quiet 11.5 px
/// descriptions, tight 216 px sidebar, and a calm 668 px reading column.
pub const TITLEBAR_HEIGHT: f32 = 36.0;
pub const CAPTION_BUTTON_WIDTH: f32 = 46.0;
pub const SIDEBAR_WIDTH_WIDE: f32 = 216.0;
pub const SIDEBAR_WIDTH_MEDIUM: f32 = 188.0;
pub const BREAKPOINT_MEDIUM: f32 = 900.0;
pub const BREAKPOINT_NARROW: f32 = 740.0;
pub const CONTENT_MAX_WIDTH: f32 = 668.0;
/// The Widgets page, wide enough to show the launcher at its own size.
pub const CONTENT_STAGE_WIDTH: f32 = 800.0;
pub const SECTION_GAP: f32 = 18.0;
pub const SECTION_RADIUS: f32 = 8.0;
pub const ROW_PAD_X: f32 = 14.0;
pub const CONTROL_HEIGHT: f32 = 28.0;
pub const CONTROL_HEIGHT_COMPACT: f32 = 26.0;
pub const CONTROL_RADIUS: f32 = 6.0;
pub const POPOVER_RADIUS: f32 = 10.0;
pub const KEYCAP_RADIUS: f32 = 4.0;
pub const TOP_SPILL_HEIGHT: f32 = 88.0;
pub const SLIDER_READOUT_WIDTH: f32 = 34.0;

/// Colour and material tokens for every surface and control in Settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SettingsTokens {
    pub theme: Theme,
    pub light: bool,
    pub effects: Effects,
    pub frosted: bool,

    // Surfaces
    pub window_bg: Hsla,
    pub sidebar_bg: Hsla,
    pub drawer_bg: Hsla,
    pub sidebar_border: Hsla,
    pub canvas_bg: Hsla,
    pub section_bg: Hsla,
    pub section_border: Hsla,
    pub row_hairline: Hsla,
    pub row_highlight: Hsla,
    pub disclosure_bg: Hsla,
    /// A notice's ground: a neutral wash that sinks it below whatever surface it sits on.
    pub notice_bg: Hsla,

    // Interactive control fills
    pub control_bg: Hsla,
    pub control_hover: Hsla,
    pub control_pressed: Hsla,
    pub control_border: Hsla,
    pub control_border_lit: Hsla,
    pub segmented_track: Hsla,
    pub segmented_active_bg: Hsla,
    pub segmented_active_border: Hsla,
    pub popover_bg: Hsla,
    pub popover_border: Hsla,
    pub popover_shadow: Hsla,
    pub drawer_scrim: Hsla,

    // Sidebar active / hover
    pub nav_hover: Hsla,
    pub nav_active: Hsla,
    pub nav_pill: Hsla,

    // Switch / slider / accent
    pub accent: Hsla,
    pub accent_text: Hsla,
    pub switch_on_track: Hsla,
    pub switch_on_thumb: Hsla,
    pub switch_off_track: Hsla,
    pub switch_off_border: Hsla,
    pub switch_off_thumb: Hsla,
    pub switch_disabled_track: Hsla,

    // Typography inks (>= 4.5:1 on canvas and section_bg)
    pub text_primary: Hsla,
    pub text_secondary: Hsla,
    pub text_muted: Hsla,

    // Focus ring
    pub focus_ring: Hsla,
    pub focus_left: Hsla,
    pub focus_right: Hsla,

    // Keycaps & top-edge bevel highlights
    pub keycap_bg: Hsla,
    pub keycap_border: Hsla,
    pub keycap_text: Hsla,
    pub top_bevel: Hsla,
    pub keycap_bevel: Hsla,

    // Semantic statuses (troubles, confirm danger, warnings, updates)
    pub danger_accent: Hsla,
    pub danger_text: Hsla,
    pub danger_fill: Hsla,
    pub danger_border: Hsla,
    pub warning_accent: Hsla,
    pub warning_text: Hsla,
    pub warning_fill: Hsla,
    pub success_accent: Hsla,
    pub success_text: Hsla,
    pub success_fill: Hsla,
    pub info_dot: Hsla,
    pub close_hover: Hsla,
}

fn hex(code: u32) -> Hsla {
    rgb(code).into()
}

fn hex_alpha(code: u32, alpha: f32) -> Hsla {
    let mut c: Hsla = rgb(code).into();
    c.a = alpha;
    c
}

/// Spectral top-bevel light material tuned for Settings at 15% intensity:
/// calm smoked-glass top atmosphere flowing from y = 0..88 px with zero bottom
/// reflection so reading surfaces stay composed (R1).
pub fn settings_material() -> Material {
    let base = MATERIAL;
    Material {
        light: Light {
            intensity: base.light.intensity * 0.72,
            spread: base.light.spread * 1.25,
            falloff: base.light.falloff * 1.05,
            ..base.light
        },
        bottom_reflection: 0.0,
        spectral_intensity: base.spectral_intensity * 0.70,
        ..base
    }
}

/// The welcome's light: the broadest the house draws, at its full fringe.
pub fn welcome_material() -> Material {
    Material {
        light: Light {
            intensity: 0.30,
            spread: 470.0,
            falloff: 520.0,
            ..MATERIAL.light
        },
        bottom_reflection: 0.0,
        spectral_intensity: 0.56,
        spectral_spread: 110.0,
        grain_intensity: 0.10,
        ..MATERIAL
    }
}

impl SettingsTokens {
    /// What the welcome's light falls on: the launcher's dark glass where there is such a light,
    /// the window's own ground in the other themes.
    pub fn welcome_ground(&self) -> Hsla {
        match self.theme {
            Theme::Spectral if self.frosted => hex_alpha(0x0E0E10, 0.90),
            Theme::Spectral => hex(0x111113),
            _ => self.window_bg,
        }
    }

    /// Derives all Settings visual tokens from the active [`Look`] and whether
    /// the OS backdrop is actually showing (`frosted`).
    pub fn of(look: &Look, frosted: bool) -> Self {
        let frosted = frosted && look.backdrop != Backdrop::None;
        match look.theme {
            Theme::Spectral => Self::spectral(look, frosted),
            Theme::FrostLight => Self::frost_light(look, frosted),
            _ => Self::legacy_dark(look, frosted),
        }
    }

    fn spectral(look: &Look, frosted: bool) -> Self {
        let effects = look.effects;
        let full = effects == Effects::Full;
        let g = look.glass_strength.clamp(0.0, 1.0);
        Self {
            theme: Theme::Spectral,
            light: false,
            effects,
            frosted,

            // Calibrated smoked obsidian-graphite ladder (R1): clean elevation step
            // from sidebar (#141416) -> canvas (#171719) -> section tray (#1F1F21),
            // scaling translucency smoothly with `glass_strength` (1.0 -> default frost, 0.0 -> solid).
            window_bg: if frosted {
                hex_alpha(0x141416, 1.0 - 0.06 * g)
            } else {
                hex(0x141416)
            },
            sidebar_bg: if frosted {
                hex_alpha(0x141416, 1.0 - 0.10 * g)
            } else {
                hex(0x141416)
            },
            drawer_bg: hex(0x18181A),
            sidebar_border: hex(0x272729),
            canvas_bg: if frosted {
                hex_alpha(0x171719, 1.0 - 0.02 * g)
            } else {
                hex(0x171719)
            },
            section_bg: hex(0x1F1F21),
            section_border: hex(0x2E2E30),
            row_hairline: hsla(0., 0., 1., 0.055),
            row_highlight: hex_alpha(0xF2F2F4, 0.11),
            disclosure_bg: hex(0x1B1B1D),
            notice_bg: hsla(0., 0., 0., 0.18),

            control_bg: hex(0x272729),
            control_hover: hex(0x303032),
            control_pressed: hex(0x38383A),
            control_border: hsla(0., 0., 1., 0.085),
            control_border_lit: hsla(0., 0., 1., 0.16),
            segmented_track: hex(0x272729),
            segmented_active_bg: hex(0x38383A),
            segmented_active_border: hsla(0., 0., 0., 0.),
            popover_bg: hex(0x232325),
            popover_border: hex(0x363638),
            popover_shadow: hsla(0., 0., 0., 0.62),
            drawer_scrim: hex_alpha(0x09090B, 0.42),

            nav_hover: hex(0x1E1E20),
            nav_active: hex(0x262628),
            nav_pill: hex(0xF2F2F4),

            accent: hex(0xF2F2F4),
            accent_text: hex(0x141416),
            switch_on_track: hex(0xE4E4E6),
            switch_on_thumb: hex(0x141416),
            switch_off_track: hex(0x2E2E30),
            switch_off_border: hex(0x5A5A5C),
            switch_off_thumb: hex(0xB2B2B4),
            switch_disabled_track: hex(0x242426),

            text_primary: hex(0xF2F2F4),
            text_secondary: hex(0xB2B2B8),
            text_muted: hex(0xA4A4AA),

            focus_ring: hex_alpha(0xF2F2F4, 0.85),
            focus_left: if full {
                hex_alpha(0x7FE7FF, 0.22)
            } else {
                hsla(0., 0., 0., 0.)
            },
            focus_right: if full {
                hex_alpha(0xFFC46B, 0.18)
            } else {
                hsla(0., 0., 0., 0.)
            },

            keycap_bg: hex(0x272729),
            keycap_border: hex(0x3B3B3D),
            keycap_text: hex(0xDDDDE4),
            top_bevel: hsla(0., 0., 1., 0.09),
            keycap_bevel: hsla(0., 0., 1., 0.16),

            danger_accent: hex(0xEF4444),
            danger_text: hex(0xFCA5A5),
            danger_fill: hex(0x2A1416),
            danger_border: hex(0x5B2126),
            warning_accent: hex(0xF59E0B),
            warning_text: hex(0xFCD34D),
            warning_fill: hex(0x261E10),
            success_accent: hex(0x22C55E),
            success_text: hex(0x86EFAC),
            success_fill: hex(0x112418),
            info_dot: hex(0xE4E4E6),
            close_hover: hex(0xC42B1C),
        }
    }

    fn frost_light(look: &Look, frosted: bool) -> Self {
        let p = theme::palette(Theme::FrostLight);
        let canvas = hex(0xF5F5F6);
        let g = look.glass_strength.clamp(0.0, 1.0);
        Self {
            theme: Theme::FrostLight,
            light: true,
            effects: look.effects,
            frosted,

            // Neutralized daylight hierarchy (R1): #EDEDEF chrome & rail,
            // #F5F5F6 canvas, and elevated pure #FFFFFF section cards.
            window_bg: if frosted {
                hex_alpha(0xEDEDEF, 1.0 - 0.04 * g)
            } else {
                hex(0xEDEDEF)
            },
            sidebar_bg: if frosted {
                hex_alpha(0xEDEDEF, 1.0 - 0.06 * g)
            } else {
                hex(0xEDEDEF)
            },
            drawer_bg: hex(0xEDEDEF),
            sidebar_border: hsla(0., 0., 0., 0.09),
            canvas_bg: canvas,
            section_bg: hex(0xFFFFFF),
            section_border: hsla(0., 0., 0., 0.09),
            row_hairline: hsla(0., 0., 0., 0.07),
            row_highlight: hex_alpha(p.accent_bright, 0.14),
            disclosure_bg: hex(0xF6F7F9),
            notice_bg: hsla(0., 0., 0., 0.04),

            control_bg: hex(0xF6F7F9),
            control_hover: hex(0xECEDF1),
            control_pressed: hex(0xE3E6EC),
            control_border: hsla(0., 0., 0., 0.14),
            control_border_lit: hsla(0., 0., 0., 0.24),
            segmented_track: hex(0xE9ECF0),
            segmented_active_bg: hex(0xFFFFFF),
            segmented_active_border: hex(0xCBD1DA),
            popover_bg: hex(0xFFFFFF),
            popover_border: hsla(0., 0., 0., 0.14),
            popover_shadow: hsla(0., 0., 0., 0.16),
            drawer_scrim: hsla(0., 0., 0., 0.24),

            nav_hover: hsla(0., 0., 0., 0.045),
            nav_active: hex(0xFFFFFF),
            nav_pill: hex(0x1C1C20),

            accent: hex(p.accent_bright),
            accent_text: hex(0xFFFFFF),
            switch_on_track: hex(p.accent_bright),
            switch_on_thumb: hex(0xFFFFFF),
            switch_off_track: hsla(0., 0., 0., 0.22),
            switch_off_border: hsla(0., 0., 0., 0.30),
            switch_off_thumb: hex(0xFFFFFF),
            switch_disabled_track: hsla(0., 0., 0., 0.12),

            text_primary: hex(0x111113),
            text_secondary: hex(0x46464E),
            text_muted: hex(0x4E4E56),

            focus_ring: hex_alpha(0x1C1C20, 0.85),
            focus_left: hsla(0., 0., 0., 0.),
            focus_right: hsla(0., 0., 0., 0.),

            keycap_bg: hex(0xF2F3F6),
            keycap_border: hsla(0., 0., 0., 0.18),
            keycap_text: hex(0x222228),
            top_bevel: hsla(0., 0., 1., 0.85),
            keycap_bevel: hsla(0., 0., 1., 0.90),

            danger_accent: hex(0xB91C1C),
            danger_text: hex(0x991B1B),
            danger_fill: hex(0xFDE8E8),
            danger_border: hex(0xE8B4B4),
            warning_accent: hex(0x92400E),
            warning_text: hex(0x78350F),
            warning_fill: hex(0xFEF3C7),
            success_accent: hex(0x15803D),
            success_text: hex(0x166534),
            success_fill: hex(0xDCFCE7),
            info_dot: hex(0x364E80),
            close_hover: hex(0xC42B1C),
        }
    }

    fn legacy_dark(look: &Look, frosted: bool) -> Self {
        let p = theme::palette(look.theme);
        let core_bg = hex(p.core);
        let sec_bg = hex(p.secondary);
        let section_bg = theme::mix(hsla(0., 0., 1., 1.), 0.05, sec_bg);
        let control_bg = theme::mix(hsla(0., 0., 1., 1.), 0.09, sec_bg);
        let control_hover = theme::mix(hsla(0., 0., 1., 1.), 0.14, sec_bg);
        let control_pressed = theme::mix(hsla(0., 0., 1., 1.), 0.19, sec_bg);
        let accent = hex(p.accent);
        let accent_bright = hex(p.accent_bright);

        Self {
            theme: look.theme,
            light: false,
            effects: look.effects,
            frosted,

            window_bg: if frosted {
                theme::window_fill(p, look.glass_strength)
            } else {
                core_bg
            },
            sidebar_bg: if frosted {
                let mut c = core_bg;
                c.a = 1.0 - 0.12 * look.glass_strength.clamp(0.0, 1.0);
                c
            } else {
                core_bg
            },
            drawer_bg: core_bg,
            sidebar_border: hsla(0., 0., 1., 0.10),
            canvas_bg: sec_bg,
            section_bg,
            section_border: hsla(0., 0., 1., 0.10),
            row_hairline: hsla(0., 0., 1., 0.07),
            row_highlight: theme::accent(p, 0.18),
            disclosure_bg: theme::mix(hsla(0., 0., 0., 1.), 0.14, section_bg),
            notice_bg: hsla(0., 0., 0., 0.18),

            control_bg,
            control_hover,
            control_pressed,
            control_border: hsla(0., 0., 1., 0.12),
            control_border_lit: hsla(0., 0., 1., 0.22),
            segmented_track: control_bg,
            segmented_active_bg: control_pressed,
            segmented_active_border: hsla(0., 0., 0., 0.),
            popover_bg: control_bg,
            popover_border: hsla(0., 0., 1., 0.18),
            popover_shadow: hsla(0., 0., 0., 0.62),
            drawer_scrim: hsla(0., 0., 0., 0.56),

            nav_hover: hsla(0., 0., 1., 0.06),
            nav_active: theme::mix(accent, 0.14, control_bg),
            nav_pill: accent_bright,

            accent,
            accent_text: hex(0x0C0C0E),
            switch_on_track: accent,
            switch_on_thumb: hex(0x0E0E10),
            switch_off_track: hsla(0., 0., 1., 0.16),
            switch_off_border: hsla(0., 0., 1., 0.28),
            switch_off_thumb: hex(0xC0C0C8),
            switch_disabled_track: hsla(0., 0., 1., 0.08),

            text_primary: hex(0xF4F4F6),
            text_secondary: hex(0xB4B4BC),
            text_muted: hex(0x9C9CA6),

            focus_ring: accent_bright,
            focus_left: hsla(0., 0., 0., 0.),
            focus_right: hsla(0., 0., 0., 0.),

            keycap_bg: control_bg,
            keycap_border: hsla(0., 0., 1., 0.18),
            keycap_text: hex(0xDDDDE4),
            top_bevel: hsla(0., 0., 1., 0.09),
            keycap_bevel: hsla(0., 0., 1., 0.16),

            danger_accent: hex(0xEF4444),
            danger_text: hex(0xFCA5A5),
            danger_fill: hex(0x2A1416),
            danger_border: hex(0x5B2126),
            warning_accent: hex(0xF59E0B),
            warning_text: hex(0xFCD34D),
            warning_fill: hex(0x261E10),
            success_accent: hex(0x22C55E),
            success_text: hex(0x86EFAC),
            success_fill: hex(0x112418),
            info_dot: hex(0x6B9DFF),
            close_hover: hex(0xC42B1C),
        }
    }
}

/// Converts an `Hsla` colour into `(r, g, b, alpha)` bytes + float alpha for
/// [`crate::ui::icons::Icons::mark`].
pub fn icon_rgba(color: Hsla) -> (u8, u8, u8, f32) {
    let c = color.to_rgb();
    (
        (c.r * 255.0).round() as u8,
        (c.g * 255.0).round() as u8,
        (c.b * 255.0).round() as u8,
        c.a,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use flashrail_core::preferences::{Appearance, InterfaceFont};

    fn relative_luminance(color: Hsla) -> f64 {
        let c = color.to_rgb();
        let linear = |v: f32| -> f64 {
            let v = f64::from(v.clamp(0.0, 1.0));
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b)
    }

    const SHEET_OVER_BLACK: u32 = 0x363636;
    const SHEET_OVER_WHITE: u32 = 0x929292;

    fn contrast(fg: Hsla, bg: Hsla) -> f64 {
        contrast_over(fg, bg, hex(0x09090B))
    }

    fn contrast_over(fg: Hsla, bg: Hsla, backing: Hsla) -> f64 {
        let flat_bg = if bg.a < 1.0 {
            theme::over(bg, backing)
        } else {
            bg
        };
        let flat_fg = if fg.a < 1.0 {
            theme::over(fg, flat_bg)
        } else {
            fg
        };
        let l1 = relative_luminance(flat_fg);
        let l2 = relative_luminance(flat_bg);
        let (hi, lo) = if l1 > l2 { (l1, l2) } else { (l2, l1) };
        (hi + 0.05) / (lo + 0.05)
    }

    const ALL_THEMES: [Theme; 8] = [
        Theme::Spectral,
        Theme::Frost,
        Theme::FrostLight,
        Theme::Oilslick,
        Theme::Graphite,
        Theme::Ember,
        Theme::Moss,
        Theme::Aberration,
    ];

    #[test]
    fn every_theme_meets_wcag_aa_contrast_for_all_text_and_status_tokens() {
        for theme_choice in ALL_THEMES {
            let look = Look {
                backdrop: Backdrop::Acrylic,
                tint_alpha: 232,
                theme: theme_choice,
                glass_strength: 1.0,
                chroma_strength: 1.0,
                font: InterfaceFont::Satoshi,
                effects: Effects::Full,
            };
            for frosted in [false, true] {
                let t = SettingsTokens::of(&look, frosted);
                assert_eq!(
                    t.drawer_bg.a, 1.0,
                    "{theme_choice:?} drawer_bg must be 100% opaque to prevent bleed-through"
                );
                for (surface_name, surface) in [
                    ("canvas", t.canvas_bg),
                    ("section", t.section_bg),
                    ("sidebar", t.sidebar_bg),
                    ("drawer", t.drawer_bg),
                ] {
                    // Frosted Frost Light sidebar must stay >= 4.5:1 over both dark
                    // and light desktop acrylic sheets (SHEET_OVER_BLACK / SHEET_OVER_WHITE).
                    let backings: &[(&str, Hsla)] =
                        if theme_choice == Theme::FrostLight && surface.a < 1.0 {
                            &[
                                ("dark-sheet", hex(SHEET_OVER_BLACK)),
                                ("light-sheet", hex(SHEET_OVER_WHITE)),
                            ]
                        } else {
                            &[("default", hex(0x09090B))]
                        };
                    for &(sheet_name, backing) in backings {
                        for (ink_name, ink) in [
                            ("primary", t.text_primary),
                            ("secondary", t.text_secondary),
                            ("muted", t.text_muted),
                        ] {
                            let ratio = contrast_over(ink, surface, backing);
                            assert!(
                                ratio >= 4.5,
                                "{theme_choice:?} (frosted={frosted}, {sheet_name}) {ink_name} \
                                 on {surface_name} has contrast {ratio:.2}:1 (< 4.5:1)"
                            );
                        }
                    }
                }
                assert!(
                    contrast(t.danger_text, t.danger_fill) >= 4.5,
                    "{theme_choice:?} danger_text on danger_fill < 4.5:1"
                );
                assert!(
                    contrast(t.warning_text, t.warning_fill) >= 4.5,
                    "{theme_choice:?} warning_text on warning_fill < 4.5:1"
                );
                assert!(
                    contrast(t.success_text, t.success_fill) >= 4.5,
                    "{theme_choice:?} success_text on success_fill < 4.5:1"
                );
                for (ground_name, ground) in [("section", t.section_bg), ("canvas", t.canvas_bg)] {
                    let flat = if ground.a < 1.0 {
                        theme::over(ground, hex(0x09090B))
                    } else {
                        ground
                    };
                    let well = theme::over(t.notice_bg, flat);
                    for (ink_name, ink) in
                        [("primary", t.text_primary), ("secondary", t.text_secondary)]
                    {
                        let ratio = contrast(ink, well);
                        assert!(
                            ratio >= 4.5,
                            "{theme_choice:?} (frosted={frosted}) {ink_name} on a notice on \
                             {ground_name} has contrast {ratio:.2}:1 (< 4.5:1)"
                        );
                    }
                }
            }
        }
    }

    /// Spectral's Settings greys are as neutral as the launcher's surfaces (`--surface: #111113`):
    /// red and green equal, blue at most 2 above them, so the window does not read blue beside it.
    #[test]
    fn spectral_settings_greys_are_neutral_like_the_launcher() {
        let look = Look::of(&Appearance {
            theme: Theme::Spectral,
            ..Appearance::default()
        });
        for frosted in [false, true] {
            let t = SettingsTokens::of(&look, frosted);
            let greys = [
                ("window_bg", t.window_bg),
                ("sidebar_bg", t.sidebar_bg),
                ("drawer_bg", t.drawer_bg),
                ("sidebar_border", t.sidebar_border),
                ("canvas_bg", t.canvas_bg),
                ("section_bg", t.section_bg),
                ("section_border", t.section_border),
                ("disclosure_bg", t.disclosure_bg),
                ("control_bg", t.control_bg),
                ("control_hover", t.control_hover),
                ("control_pressed", t.control_pressed),
                ("segmented_track", t.segmented_track),
                ("segmented_active_bg", t.segmented_active_bg),
                ("popover_bg", t.popover_bg),
                ("popover_border", t.popover_border),
                ("nav_hover", t.nav_hover),
                ("nav_active", t.nav_active),
                ("switch_off_track", t.switch_off_track),
                ("switch_off_border", t.switch_off_border),
                ("switch_off_thumb", t.switch_off_thumb),
                ("switch_disabled_track", t.switch_disabled_track),
                ("keycap_bg", t.keycap_bg),
                ("keycap_border", t.keycap_border),
            ];
            for (name, grey) in greys {
                let c = grey.to_rgb();
                let [r, g, b] = [c.r, c.g, c.b].map(|v| (v * 255.0).round() as i32);
                assert!(
                    r == g && (0..=2).contains(&(b - r)),
                    "{name} ({r}, {g}, {b}) leans blue by {} (frosted {frosted})",
                    b - r.max(g)
                );
            }
        }
    }

    #[test]
    fn spectral_reduced_effects_clears_chromatic_focus_sides() {
        let mut app = Appearance {
            theme: Theme::Spectral,
            effects: Effects::Full,
            ..Appearance::default()
        };
        let full = SettingsTokens::of(&Look::of(&app), true);
        assert!(full.focus_left.a > 0.0 && full.focus_right.a > 0.0);

        app.effects = Effects::Reduced;
        let reduced = SettingsTokens::of(&Look::of(&app), true);
        assert_eq!(reduced.focus_left.a, 0.0);
        assert_eq!(reduced.focus_right.a, 0.0);
    }

    #[test]
    fn settings_material_is_restrained_and_has_no_bottom_reflection() {
        let m = settings_material();
        assert!(m.light.intensity < MATERIAL.light.intensity);
        assert!(m.spectral_intensity < MATERIAL.spectral_intensity);
        assert_eq!(m.bottom_reflection, 0.0);
    }
}
