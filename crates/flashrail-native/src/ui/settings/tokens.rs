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
pub const SECTION_GAP: f32 = 18.0;
pub const SECTION_RADIUS: f32 = 8.0;
pub const ROW_PAD_X: f32 = 14.0;
pub const CONTROL_HEIGHT: f32 = 28.0;
pub const CONTROL_HEIGHT_COMPACT: f32 = 26.0;
pub const CONTROL_RADIUS: f32 = 6.0;
pub const POPOVER_RADIUS: f32 = 8.0;
pub const KEYCAP_RADIUS: f32 = 4.0;
pub const TOP_SPILL_HEIGHT: f32 = 88.0;
pub const SLIDER_READOUT_WIDTH: f32 = 52.0;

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
    pub sidebar_border: Hsla,
    pub canvas_bg: Hsla,
    pub section_bg: Hsla,
    pub section_border: Hsla,
    pub row_hairline: Hsla,
    pub row_highlight: Hsla,

    // Interactive control fills
    pub control_bg: Hsla,
    pub control_hover: Hsla,
    pub control_pressed: Hsla,
    pub control_border: Hsla,
    pub control_border_lit: Hsla,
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

    // Keycaps
    pub keycap_bg: Hsla,
    pub keycap_border: Hsla,
    pub keycap_text: Hsla,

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

/// Spectral top-bevel light material tuned to 15% Settings intensity:
/// 60% of the launcher's spill intensity, 65% spectral fringe, 80% falloff,
/// and zero bottom reflection so reading surfaces stay calm.
pub fn settings_material() -> Material {
    let base = MATERIAL;
    Material {
        light: Light {
            intensity: base.light.intensity * 0.6,
            falloff: base.light.falloff * 0.8,
            ..base.light
        },
        bottom_reflection: 0.0,
        spectral_intensity: base.spectral_intensity * 0.65,
        ..base
    }
}

impl SettingsTokens {
    /// Derives all Settings visual tokens from the active [`Look`] and whether
    /// the OS backdrop is actually showing (`frosted`).
    pub fn of(look: &Look, frosted: bool) -> Self {
        let frosted = frosted && look.backdrop != Backdrop::None;
        match look.theme {
            Theme::Spectral => Self::spectral(look.effects, frosted),
            Theme::FrostLight => Self::frost_light(look, frosted),
            _ => Self::legacy_dark(look, frosted),
        }
    }

    fn spectral(effects: Effects, frosted: bool) -> Self {
        let full = effects == Effects::Full;
        Self {
            theme: Theme::Spectral,
            light: false,
            effects,
            frosted,

            window_bg: if frosted {
                hex_alpha(0x0E0E10, 0.90)
            } else {
                hex(0x09090B)
            },
            sidebar_bg: if frosted {
                hex_alpha(0x0B0B0D, 0.84)
            } else {
                hex(0x0C0C0E)
            },
            sidebar_border: hex(0x242427),
            canvas_bg: if frosted {
                hex_alpha(0x111113, 0.96)
            } else {
                hex(0x111113)
            },
            section_bg: hex(0x161619),
            section_border: hex(0x242427),
            row_hairline: hex(0x202024),
            row_highlight: hex_alpha(0xF2F2F4, 0.11),

            control_bg: hex(0x1E1E22),
            control_hover: hex(0x242427),
            control_pressed: hex(0x2C2C30),
            control_border: hex(0x2D2D31),
            control_border_lit: hex(0x3A3A3F),
            popover_bg: hex(0x1E1E22),
            popover_border: hex(0x323237),
            popover_shadow: hsla(0., 0., 0., 0.62),
            drawer_scrim: hex_alpha(0x09090B, 0.56),

            nav_hover: hex(0x1B1B1F),
            nav_active: hex(0x242427),
            nav_pill: hex(0xF2F2F4),

            accent: hex(0xF2F2F4),
            accent_text: hex(0x0E0E10),
            switch_on_track: hex(0xE4E4E7),
            switch_on_thumb: hex(0x111113),
            switch_off_track: hex(0x27272B),
            switch_off_thumb: hex(0xA8A8AE),
            switch_disabled_track: hex(0x1C1C20),

            text_primary: hex(0xF2F2F4),
            text_secondary: hex(0xA8A8AE),
            text_muted: hex(0x8E8E95),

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

            keycap_bg: hex(0x1A1A1E),
            keycap_border: hex(0x323237),
            keycap_text: hex(0xD4D4DA),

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
            info_dot: hex(0xE4E4E7),
            close_hover: hex(0xC42B1C),
        }
    }

    fn frost_light(look: &Look, frosted: bool) -> Self {
        let p = theme::palette(Theme::FrostLight);
        let canvas = hex(0xE4E5E9);
        let tray = theme::over(hsla(0., 0., 0., 0.045), canvas);
        Self {
            theme: Theme::FrostLight,
            light: true,
            effects: look.effects,
            frosted,

            window_bg: if frosted {
                theme::window_fill(p, look.glass_strength)
            } else {
                hex(0xDADBDF)
            },
            sidebar_bg: if frosted {
                hex_alpha(0xE6E7EC, 0.88)
            } else {
                hex(0xD8D9DE)
            },
            sidebar_border: hsla(0., 0., 0., 0.12),
            canvas_bg: canvas,
            section_bg: tray,
            section_border: hsla(0., 0., 0., 0.11),
            row_hairline: hsla(0., 0., 0., 0.09),
            row_highlight: hex_alpha(p.accent_bright, 0.14),

            control_bg: hsla(0., 0., 1., 0.72),
            control_hover: theme::over(hsla(0., 0., 0., 0.08), hsla(0., 0., 1., 0.72)),
            control_pressed: theme::over(hsla(0., 0., 0., 0.14), hsla(0., 0., 1., 0.72)),
            control_border: hsla(0., 0., 0., 0.16),
            control_border_lit: hsla(0., 0., 1., 0.85),
            popover_bg: hex(0xF4F5F7),
            popover_border: hsla(0., 0., 0., 0.18),
            popover_shadow: hsla(0., 0., 0., 0.18),
            drawer_scrim: hsla(0., 0., 0., 0.25),

            nav_hover: hsla(0., 0., 0., 0.06),
            nav_active: hsla(0., 0., 1., 0.74),
            nav_pill: hex(p.accent_bright),

            accent: hex(p.accent_bright),
            accent_text: hex(0xFFFFFF),
            switch_on_track: hex(p.accent_bright),
            switch_on_thumb: hex(0xFFFFFF),
            switch_off_track: hsla(0., 0., 0., 0.22),
            switch_off_thumb: hex(0xFFFFFF),
            switch_disabled_track: hsla(0., 0., 0., 0.12),

            text_primary: hex(0x111113),
            text_secondary: hex(0x46464E),
            text_muted: hex(0x4E4E56),

            focus_ring: hex(p.accent_bright),
            focus_left: hsla(0., 0., 0., 0.),
            focus_right: hsla(0., 0., 0., 0.),

            keycap_bg: hex(0xF0F1F4),
            keycap_border: hsla(0., 0., 0., 0.20),
            keycap_text: hex(0x222228),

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
        let section_bg = theme::mix(hsla(0., 0., 1., 1.), 0.04, sec_bg);
        let control_bg = theme::mix(hsla(0., 0., 1., 1.), 0.08, sec_bg);
        let control_hover = theme::mix(hsla(0., 0., 1., 1.), 0.13, sec_bg);
        let control_pressed = theme::mix(hsla(0., 0., 1., 1.), 0.18, sec_bg);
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
                c.a = 0.86;
                c
            } else {
                core_bg
            },
            sidebar_border: hsla(0., 0., 1., 0.10),
            canvas_bg: sec_bg,
            section_bg,
            section_border: hsla(0., 0., 1., 0.10),
            row_hairline: hsla(0., 0., 1., 0.08),
            row_highlight: theme::accent(p, 0.18),

            control_bg,
            control_hover,
            control_pressed,
            control_border: hsla(0., 0., 1., 0.14),
            control_border_lit: hsla(0., 0., 1., 0.24),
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
            switch_off_thumb: hex(0xC0C0C8),
            switch_disabled_track: hsla(0., 0., 1., 0.08),

            text_primary: hex(0xF4F4F6),
            text_secondary: hex(0xB4B4BC),
            text_muted: hex(0x9898A2),

            focus_ring: accent_bright,
            focus_left: hsla(0., 0., 0., 0.),
            focus_right: hsla(0., 0., 0., 0.),

            keycap_bg: control_bg,
            keycap_border: hsla(0., 0., 1., 0.18),
            keycap_text: hex(0xDDDDE4),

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
                for (surface_name, surface) in [
                    ("canvas", t.canvas_bg),
                    ("section", t.section_bg),
                    ("sidebar", t.sidebar_bg),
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
