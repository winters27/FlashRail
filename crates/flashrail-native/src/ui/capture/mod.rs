//! Wave 3 native GPUI screenshot, annotation studio, pin window, and video/GIF
//! recording HUD (`Window::Capture`, `Window::Markup`, `Window::Pin`,
//! `Window::Record`).
//!
//! Shares Spectral Monochrome Dark and Frost Light visual language with the
//! rest of FlashRail: WCAG AA contrast across all text/controls, elevated
//! non-black dark panels, distinct monochrome vector glyphs via `PathBuilder`,
//! zero `.hover(...)` / `hover_style`, 100% `guard(...)` / `polled(...)`
//! wrapping, and explicit GPU texture cleanup via `cx.drop_image`.

pub mod markup;
pub mod overlay;
pub mod pin;
pub mod raster;
pub mod record_hud;

use flashrail_core::markup::Tool;
use flashrail_core::preferences::Theme;
use flashrail_core::presenter::Look;
use gpui_kit::{canvas, hsla, point, px, rgb, Hsla, IntoElement, PathBuilder, Styled};

use crate::ui::theme;

/// Shared colour tokens for Capture, Markup, Pin, and Recording HUD windows.
#[derive(Clone, Copy)]
pub struct CapturePalette {
    pub is_light: bool,
    pub studio_bg: Hsla,
    pub surface: Hsla,
    pub surface_elevated: Hsla,
    pub control: Hsla,
    pub control_hover: Hsla,
    pub control_active: Hsla,
    pub border: Hsla,
    pub border_strong: Hsla,
    pub focus_ring: Hsla,
    pub text: Hsla,
    pub text_muted: Hsla,
    pub text_dim: Hsla,
    pub primary_bg: Hsla,
    pub primary_hover: Hsla,
    pub primary_fg: Hsla,
    pub danger: Hsla,
    pub danger_bg: Hsla,
    pub danger_fg: Hsla,
    pub ok: Hsla,
    pub scrim: Hsla,
}

impl CapturePalette {
    pub fn of(look: Look) -> Self {
        let colours = theme::colours_of(&look);
        let is_light = look.theme == Theme::FrostLight;
        if is_light {
            Self {
                is_light: true,
                studio_bg: rgb(0xE8ECF2).into(),
                surface: hsla(0.60, 0.14, 0.97, 0.98),
                surface_elevated: hsla(0.0, 0.0, 1.0, 0.99),
                // Visibly steps off `surface` (~1.16:1 tonal lift + crisp border)
                control: hsla(0.60, 0.14, 0.88, 1.0),
                control_hover: hsla(0.60, 0.16, 0.83, 1.0),
                control_active: colours.accent_bright.opacity(0.16),
                border: hsla(0.60, 0.14, 0.76, 0.90),
                border_strong: hsla(0.60, 0.16, 0.62, 0.96),
                focus_ring: colours.accent_bright.opacity(0.80),
                text: rgb(0x111318).into(),
                text_muted: rgb(0x3F4856).into(),
                // >= 5.7:1 WCAG AA on #ECEDEE
                text_dim: rgb(0x525B69).into(),
                primary_bg: colours.accent_bright,
                primary_hover: colours.accent_bright.opacity(0.88),
                primary_fg: rgb(0xFFFFFF).into(),
                danger: rgb(0xDC2626).into(),
                danger_bg: hsla(0.0, 0.76, 0.50, 0.14),
                danger_fg: rgb(0xB91C1C).into(),
                ok: rgb(0x16A34A).into(),
                scrim: hsla(0.60, 0.18, 0.08, 0.42),
            }
        } else {
            // Spectral Monochrome Dark & dark themes: lifted non-black panels
            // (#1E2026 / #272A32) with card.primary + card.primary_words CTAs (>= 11:1).
            Self {
                is_light: false,
                studio_bg: rgb(0x0F1116).into(),
                surface: hsla(0.63, 0.11, 0.13, 0.98),
                surface_elevated: hsla(0.63, 0.11, 0.17, 0.99),
                control: hsla(0.63, 0.10, 0.22, 1.0),
                control_hover: hsla(0.63, 0.10, 0.28, 1.0),
                control_active: hsla(0.63, 0.12, 0.32, 1.0),
                border: hsla(0.0, 0.0, 1.0, 0.14),
                border_strong: hsla(0.0, 0.0, 1.0, 0.26),
                focus_ring: if look.theme == Theme::Spectral {
                    hsla(0.0, 0.0, 1.0, 0.62)
                } else {
                    colours.accent.opacity(0.75)
                },
                text: rgb(0xF4F4F6).into(),
                text_muted: rgb(0xB0B5C2).into(),
                // >= 5.2:1 WCAG AA on #202227
                text_dim: rgb(0x8C92A0).into(),
                primary_bg: colours.card.primary,
                primary_hover: colours.card.primary_hover,
                primary_fg: colours.card.primary_words,
                danger: rgb(0xF87171).into(),
                danger_bg: hsla(0.0, 0.78, 0.52, 0.20),
                danger_fg: rgb(0xFCA5A5).into(),
                ok: rgb(0x4ADE80).into(),
                scrim: hsla(0.0, 0.0, 0.0, 0.56),
            }
        }
    }
}

/// Crisp 14x14 dp monochrome vector icon for each of the 15 Markup tools.
pub fn tool_glyph(tool: Tool, colour: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let u = bounds.size.width / 14.0;
            let at = |x: f32, y: f32| point(bounds.origin.x + u * x, bounds.origin.y + u * y);
            let mut s = PathBuilder::stroke(u * 1.35);
            match tool {
                Tool::Select => {
                    s.move_to(at(3.0, 2.0));
                    s.line_to(at(3.0, 11.2));
                    s.line_to(at(5.8, 8.6));
                    s.line_to(at(8.2, 12.2));
                    s.line_to(at(9.6, 11.4));
                    s.line_to(at(7.2, 7.8));
                    s.line_to(at(10.8, 7.6));
                    s.close();
                }
                Tool::Arrow => {
                    s.move_to(at(2.5, 11.5));
                    s.line_to(at(11.5, 2.5));
                    s.move_to(at(6.0, 2.5));
                    s.line_to(at(11.5, 2.5));
                    s.line_to(at(11.5, 8.0));
                }
                Tool::Line => {
                    s.move_to(at(2.2, 11.8));
                    s.line_to(at(11.8, 2.2));
                }
                Tool::Rectangle => {
                    s.move_to(at(2.2, 3.0));
                    s.line_to(at(11.8, 3.0));
                    s.line_to(at(11.8, 11.0));
                    s.line_to(at(2.2, 11.0));
                    s.close();
                }
                Tool::Ellipse => {
                    let segs = 16;
                    for i in 0..=segs {
                        let a = (i as f32 / segs as f32) * std::f32::consts::TAU;
                        let p = at(7.0 + a.cos() * 4.8, 7.0 + a.sin() * 3.8);
                        if i == 0 {
                            s.move_to(p);
                        } else {
                            s.line_to(p);
                        }
                    }
                }
                Tool::Pen => {
                    // Smooth freehand S-curve stroke (reads unmistakably as pen/draw, not zigzag).
                    let pts = [
                        (2.0, 10.6),
                        (3.6, 6.2),
                        (5.6, 5.2),
                        (7.4, 7.4),
                        (9.2, 8.8),
                        (11.6, 3.4),
                    ];
                    s.move_to(at(pts[0].0, pts[0].1));
                    for &(x, y) in &pts[1..] {
                        s.line_to(at(x, y));
                    }
                }
                Tool::Marker => {
                    // Angled chisel highlighter body + underline stroke.
                    s.move_to(at(2.6, 9.2));
                    s.line_to(at(8.8, 2.4));
                    s.line_to(at(11.4, 5.0));
                    s.line_to(at(5.2, 11.4));
                    s.close();
                    s.move_to(at(1.8, 12.2));
                    s.line_to(at(11.8, 12.2));
                }
                Tool::Highlight => {
                    // Highlight band box over text (clearly distinct from align-left lines).
                    s.move_to(at(2.0, 4.2));
                    s.line_to(at(12.0, 4.2));
                    s.line_to(at(12.0, 9.6));
                    s.line_to(at(2.0, 9.6));
                    s.close();
                    s.move_to(at(4.0, 6.9));
                    s.line_to(at(10.0, 6.9));
                }
                Tool::Text => {
                    s.move_to(at(2.5, 3.0));
                    s.line_to(at(11.5, 3.0));
                    s.move_to(at(7.0, 3.0));
                    s.line_to(at(7.0, 11.5));
                    s.move_to(at(5.0, 11.5));
                    s.line_to(at(9.0, 11.5));
                }
                Tool::Step => {
                    // Circle with a recognizable serif "1" inside (flag + stem + base).
                    let segs = 18;
                    for i in 0..=segs {
                        let a = (i as f32 / segs as f32) * std::f32::consts::TAU;
                        let p = at(7.0 + a.cos() * 5.0, 7.0 + a.sin() * 5.0);
                        if i == 0 {
                            s.move_to(p);
                        } else {
                            s.line_to(p);
                        }
                    }
                    s.move_to(at(5.5, 5.8));
                    s.line_to(at(7.0, 4.4));
                    s.line_to(at(7.0, 9.6));
                    s.move_to(at(5.4, 9.6));
                    s.line_to(at(8.6, 9.6));
                }
                Tool::Pixelate => {
                    s.move_to(at(2.4, 2.4));
                    s.line_to(at(6.4, 2.4));
                    s.line_to(at(6.4, 6.4));
                    s.line_to(at(2.4, 6.4));
                    s.close();
                    s.move_to(at(7.6, 7.6));
                    s.line_to(at(11.6, 7.6));
                    s.line_to(at(11.6, 11.6));
                    s.line_to(at(7.6, 11.6));
                    s.close();
                }
                Tool::Blur => {
                    // Smooth curved teardrop (water droplet, not diamond).
                    s.move_to(at(7.0, 2.0));
                    s.line_to(at(10.3, 7.4));
                    let segs = 10;
                    for i in 0..=segs {
                        let a = (i as f32 / segs as f32) * std::f32::consts::PI;
                        let p = at(7.0 + a.cos() * 3.4, 8.2 + a.sin() * 3.4);
                        s.line_to(p);
                    }
                    s.close();
                }
                Tool::Spotlight => {
                    // Four corner brackets + centered focus disc (distinct from OCR).
                    s.move_to(at(2.0, 4.6));
                    s.line_to(at(2.0, 2.0));
                    s.line_to(at(4.6, 2.0));
                    s.move_to(at(9.4, 2.0));
                    s.line_to(at(12.0, 2.0));
                    s.line_to(at(12.0, 4.6));
                    s.move_to(at(12.0, 9.4));
                    s.line_to(at(12.0, 12.0));
                    s.line_to(at(9.4, 12.0));
                    s.move_to(at(4.6, 12.0));
                    s.line_to(at(2.0, 12.0));
                    s.line_to(at(2.0, 9.4));
                    let segs = 14;
                    for i in 0..=segs {
                        let a = (i as f32 / segs as f32) * std::f32::consts::TAU;
                        let p = at(7.0 + a.cos() * 2.4, 7.0 + a.sin() * 2.4);
                        if i == 0 {
                            s.move_to(p);
                        } else {
                            s.line_to(p);
                        }
                    }
                }
                Tool::Magnify => {
                    let segs = 14;
                    for i in 0..=segs {
                        let a = (i as f32 / segs as f32) * std::f32::consts::TAU;
                        let p = at(6.0 + a.cos() * 3.6, 6.0 + a.sin() * 3.6);
                        if i == 0 {
                            s.move_to(p);
                        } else {
                            s.line_to(p);
                        }
                    }
                    s.move_to(at(8.8, 8.8));
                    s.line_to(at(12.0, 12.0));
                }
                Tool::Crop => {
                    s.move_to(at(4.2, 2.0));
                    s.line_to(at(4.2, 9.8));
                    s.line_to(at(12.0, 9.8));
                    s.move_to(at(2.0, 4.2));
                    s.line_to(at(9.8, 4.2));
                    s.line_to(at(9.8, 12.0));
                }
            }
            if let Ok(path) = s.build() {
                window.paint_path(path, colour);
            }
        },
    )
    .size(px(14.0))
    .flex_none()
}

/// Small 12x12 dp vector action glyph.
#[derive(Clone, Copy)]
pub enum ActionGlyph {
    Undo,
    Redo,
    Clear,
    Edit,
    Copy,
    Save,
    Pin,
    Upload,
    Ocr,
    Scroll,
    Record,
    Opacity,
    Close,
    Pause,
    Play,
    Stop,
}

pub fn action_glyph(kind: ActionGlyph, colour: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let u = bounds.size.width / 12.0;
            let at = |x: f32, y: f32| point(bounds.origin.x + u * x, bounds.origin.y + u * y);

            // Filled shapes (`Stop`, `Record`).
            match kind {
                ActionGlyph::Stop => {
                    let mut f = PathBuilder::fill();
                    f.move_to(at(2.6, 2.6));
                    f.line_to(at(9.4, 2.6));
                    f.line_to(at(9.4, 9.4));
                    f.line_to(at(2.6, 9.4));
                    f.close();
                    if let Ok(path) = f.build() {
                        window.paint_path(path, colour);
                    }
                    return;
                }
                ActionGlyph::Record => {
                    let mut f = PathBuilder::fill();
                    let segs = 16;
                    for i in 0..=segs {
                        let a = (i as f32 / segs as f32) * std::f32::consts::TAU;
                        let p = at(6.0 + a.cos() * 3.8, 6.0 + a.sin() * 3.8);
                        if i == 0 {
                            f.move_to(p);
                        } else {
                            f.line_to(p);
                        }
                    }
                    f.close();
                    if let Ok(path) = f.build() {
                        window.paint_path(path, colour);
                    }
                    return;
                }
                _ => {}
            }

            let mut s = PathBuilder::stroke(u * 1.25);
            match kind {
                ActionGlyph::Undo => {
                    s.move_to(at(4.5, 3.0));
                    s.line_to(at(2.0, 5.5));
                    s.line_to(at(4.5, 8.0));
                    s.move_to(at(2.2, 5.5));
                    s.line_to(at(8.2, 5.5));
                    s.line_to(at(10.0, 7.2));
                    s.line_to(at(10.0, 9.5));
                }
                ActionGlyph::Redo => {
                    s.move_to(at(7.5, 3.0));
                    s.line_to(at(10.0, 5.5));
                    s.line_to(at(7.5, 8.0));
                    s.move_to(at(9.8, 5.5));
                    s.line_to(at(3.8, 5.5));
                    s.line_to(at(2.0, 7.2));
                    s.line_to(at(2.0, 9.5));
                }
                ActionGlyph::Clear => {
                    s.move_to(at(2.2, 3.5));
                    s.line_to(at(9.8, 3.5));
                    s.move_to(at(4.2, 3.5));
                    s.line_to(at(4.2, 2.0));
                    s.line_to(at(7.8, 2.0));
                    s.line_to(at(7.8, 3.5));
                    s.move_to(at(3.2, 3.5));
                    s.line_to(at(3.8, 10.2));
                    s.line_to(at(8.2, 10.2));
                    s.line_to(at(8.8, 3.5));
                }
                ActionGlyph::Edit => {
                    // Crisp diagonal pencil nib.
                    s.move_to(at(2.2, 9.8));
                    s.line_to(at(2.8, 7.2));
                    s.line_to(at(8.2, 1.8));
                    s.line_to(at(10.2, 3.8));
                    s.line_to(at(4.8, 9.2));
                    s.close();
                }
                ActionGlyph::Copy => {
                    s.move_to(at(4.2, 4.2));
                    s.line_to(at(10.0, 4.2));
                    s.line_to(at(10.0, 10.0));
                    s.line_to(at(4.2, 10.0));
                    s.close();
                    s.move_to(at(4.2, 7.8));
                    s.line_to(at(2.0, 7.8));
                    s.line_to(at(2.0, 2.0));
                    s.line_to(at(7.8, 2.0));
                    s.line_to(at(7.8, 4.2));
                }
                ActionGlyph::Save => {
                    s.move_to(at(2.2, 2.2));
                    s.line_to(at(8.2, 2.2));
                    s.line_to(at(9.8, 3.8));
                    s.line_to(at(9.8, 9.8));
                    s.line_to(at(2.2, 9.8));
                    s.close();
                    s.move_to(at(4.0, 2.2));
                    s.line_to(at(4.0, 5.2));
                    s.line_to(at(7.6, 5.2));
                    s.line_to(at(7.6, 2.2));
                }
                ActionGlyph::Pin => {
                    s.move_to(at(3.5, 2.5));
                    s.line_to(at(8.5, 2.5));
                    s.move_to(at(4.5, 2.5));
                    s.line_to(at(4.5, 6.2));
                    s.line_to(at(2.8, 7.5));
                    s.line_to(at(9.2, 7.5));
                    s.line_to(at(7.5, 6.2));
                    s.line_to(at(7.5, 2.5));
                    s.move_to(at(6.0, 7.5));
                    s.line_to(at(6.0, 10.8));
                }
                ActionGlyph::Upload => {
                    s.move_to(at(6.0, 8.8));
                    s.line_to(at(6.0, 2.4));
                    s.move_to(at(3.4, 5.0));
                    s.line_to(at(6.0, 2.4));
                    s.line_to(at(8.6, 5.0));
                    s.move_to(at(2.2, 9.8));
                    s.line_to(at(9.8, 9.8));
                }
                ActionGlyph::Ocr => {
                    s.move_to(at(2.0, 4.2));
                    s.line_to(at(2.0, 2.0));
                    s.line_to(at(4.2, 2.0));
                    s.move_to(at(7.8, 2.0));
                    s.line_to(at(10.0, 2.0));
                    s.line_to(at(10.0, 4.2));
                    s.move_to(at(10.0, 7.8));
                    s.line_to(at(10.0, 10.0));
                    s.line_to(at(7.8, 10.0));
                    s.move_to(at(4.2, 10.0));
                    s.line_to(at(2.0, 10.0));
                    s.line_to(at(2.0, 7.8));
                    s.move_to(at(4.0, 5.2));
                    s.line_to(at(8.0, 5.2));
                    s.move_to(at(4.0, 7.2));
                    s.line_to(at(7.0, 7.2));
                }
                ActionGlyph::Scroll => {
                    s.move_to(at(6.0, 1.8));
                    s.line_to(at(6.0, 10.2));
                    s.move_to(at(3.6, 4.2));
                    s.line_to(at(6.0, 1.8));
                    s.line_to(at(8.4, 4.2));
                    s.move_to(at(3.6, 7.8));
                    s.line_to(at(6.0, 10.2));
                    s.line_to(at(8.4, 7.8));
                }
                ActionGlyph::Opacity => {
                    // Half-shaded circle (universal opacity/contrast glyph).
                    let segs = 16;
                    for i in 0..=segs {
                        let a = (i as f32 / segs as f32) * std::f32::consts::TAU;
                        let p = at(6.0 + a.cos() * 4.2, 6.0 + a.sin() * 4.2);
                        if i == 0 {
                            s.move_to(p);
                        } else {
                            s.line_to(p);
                        }
                    }
                    s.move_to(at(6.0, 1.8));
                    s.line_to(at(6.0, 10.2));
                    s.move_to(at(6.0, 4.0));
                    s.line_to(at(9.6, 4.0));
                    s.move_to(at(6.0, 6.0));
                    s.line_to(at(10.0, 6.0));
                    s.move_to(at(6.0, 8.0));
                    s.line_to(at(9.6, 8.0));
                }
                ActionGlyph::Close => {
                    s.move_to(at(2.4, 2.4));
                    s.line_to(at(9.6, 9.6));
                    s.move_to(at(9.6, 2.4));
                    s.line_to(at(2.4, 9.6));
                }
                ActionGlyph::Pause => {
                    s.move_to(at(4.0, 2.4));
                    s.line_to(at(4.0, 9.6));
                    s.move_to(at(8.0, 2.4));
                    s.line_to(at(8.0, 9.6));
                }
                ActionGlyph::Play => {
                    s.move_to(at(3.6, 2.4));
                    s.line_to(at(9.6, 6.0));
                    s.line_to(at(3.6, 9.6));
                    s.close();
                }
                ActionGlyph::Stop | ActionGlyph::Record => unreachable!(),
            }
            if let Ok(path) = s.build() {
                window.paint_path(path, colour);
            }
        },
    )
    .size(px(12.0))
    .flex_none()
}
