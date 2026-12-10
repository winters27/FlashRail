//! Wave 3 native GPUI screenshot, annotation studio, pin window, and video/GIF
//! recording HUD (`Window::Capture`, `Window::Markup`, `Window::Pin`,
//! `Window::Record`).
//!
//! Shares Spectral Monochrome Dark and Frost Light visual language with the
//! rest of FlashRail: WCAG AA contrast across all text/controls, elevated
//! non-black dark panels, distinct monochrome vector glyphs via `PathBuilder`,
//! zero `.hover(...)` / `hover_style`, 100% `guard(...)` / `polled(...)`
//! wrapping, and explicit GPU texture cleanup via `cx.drop_image`.

pub mod backdrop;
pub mod chrome;
pub mod click_rings;
pub mod convert_image;
pub mod convert_video;
pub mod countdown;
pub mod dialog_shell;
pub mod editor;
pub mod geist_tables;
pub mod icons;
pub mod mark;
pub mod page_map;
pub mod painter;
pub mod pixels;
pub mod rec_indicator;
pub mod schedule;
pub mod scroll_hud;
pub mod text_ui;
pub mod toast;

pub mod markup;
pub mod outcome;
pub mod overlay;
pub mod pin;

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

/// Crisp 14x14 dp monochrome vector icon for each of the 13 Markup tools.
pub fn tool_glyph(tool: Tool, colour: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let u = bounds.size.width / 14.0;
            let at = |x: f32, y: f32| point(bounds.origin.x + u * x, bounds.origin.y + u * y);
            let mut s = PathBuilder::stroke(u * 1.35);
            match tool {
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

/// Padded base-tile partitioner and `canvas` + `window.paint_image` fractional-DPI alignment.
pub mod tiles {
    use std::sync::Arc;

    use gpui_kit::{point, px, size, Bounds, Corners, Pixels, RenderImage, Window};

    use super::pixels::bgra_to_render_image;

    /// Hardware D3D11 / wgpu texture slice ceiling for base virtual-desktop and Tall buffers.
    pub const MAX_TILE_SIDE: u32 = 4096;

    /// One `[inner]` tile backed by a `(w + 2) x (h + 2)` straight-BGRA `RenderImage` with
    /// 1px neighbor (or edge-clamped) padding around every side to prevent seam bleeding.
    #[derive(Clone)]
    pub struct PaddedTile {
        pub x: i32,
        pub y: i32,
        pub w: u32,
        pub h: u32,
        pub image: Arc<RenderImage>,
    }

    /// Logical `bounds` and padded `image_bounds` for `window.paint_image`.
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct TilePaintBounds {
        pub bounds: Bounds<Pixels>,
        pub image_bounds: Bounds<Pixels>,
    }

    /// Partitions `[0..total)` at any interior points in `breaks`, then subdivides any
    /// remaining span exceeding `max_tile` so every chunk has length in `1..=max_tile`.
    pub fn partition_axis(total: u32, max_tile: u32, breaks: &[u32]) -> Vec<(u32, u32)> {
        if total == 0 {
            return Vec::new();
        }
        let max_tile = max_tile.max(1);
        let mut pts: Vec<u32> = Vec::with_capacity(breaks.len() + 2);
        pts.push(0);
        for &b in breaks {
            if b > 0 && b < total {
                pts.push(b);
            }
        }
        pts.push(total);
        pts.sort_unstable();
        pts.dedup();

        let mut spans = Vec::new();
        for pair in pts.windows(2) {
            let mut cur = pair[0];
            let end = pair[1];
            while cur < end {
                let next = (cur + max_tile).min(end);
                spans.push((cur, next));
                cur = next;
            }
        }
        spans
    }

    /// Computes exact GPUI `bounds` and `image_bounds` for painting a 1px-padded tile at
    /// physical rectangle `(tile_x, tile_y, tile_w, tile_h)` under window scale `ws`.
    pub fn tile_paint_bounds(
        tile_x: i32,
        tile_y: i32,
        tile_w: u32,
        tile_h: u32,
        ws: f32,
    ) -> TilePaintBounds {
        let ws = flashrail_core::display_map::sanitize_scale(ws);
        let left = tile_x as f32 / ws;
        let top = tile_y as f32 / ws;
        let width = tile_w as f32 / ws;
        let height = tile_h as f32 / ws;

        let pad_left = (tile_x - 1) as f32 / ws;
        let pad_top = (tile_y - 1) as f32 / ws;
        let pad_width = (tile_w + 2) as f32 / ws;
        let pad_height = (tile_h + 2) as f32 / ws;

        TilePaintBounds {
            bounds: Bounds {
                origin: point(px(left), px(top)),
                size: size(px(width), px(height)),
            },
            image_bounds: Bounds {
                origin: point(px(pad_left), px(pad_top)),
                size: size(px(pad_width), px(pad_height)),
            },
        }
    }

    /// Paints `tile` into `window` with its 1px border cropped outside `bounds`.
    pub fn paint_base_tile(
        window: &mut Window,
        tile: &PaddedTile,
        offset_px: (i32, i32),
    ) -> gpui_kit::Result<()> {
        let tp = tile_paint_bounds(
            tile.x + offset_px.0,
            tile.y + offset_px.1,
            tile.w,
            tile.h,
            window.scale_factor(),
        );
        window.paint_image(
            tp.bounds,
            tp.image_bounds,
            Corners::default(),
            tile.image.clone(),
            0,
            false,
        )
    }

    /// Slices an RGBA8 buffer (`width x height`) into `<= max_tile` tiles with 1px neighbor
    /// (or clamped outer-edge) border padding and straight BGRA `RenderImage` payloads.
    pub fn build_padded_tiles_rgba(
        rgba: &[u8],
        width: u32,
        height: u32,
        max_tile: u32,
        x_breaks: &[u32],
        y_breaks: &[u32],
    ) -> Vec<PaddedTile> {
        if width == 0 || height == 0 {
            return Vec::new();
        }
        assert!(
            rgba.len() >= width as usize * height as usize * 4,
            "RGBA buffer too small for {width}x{height}"
        );
        let xs = partition_axis(width, max_tile, x_breaks);
        let ys = partition_axis(height, max_tile, y_breaks);
        let mut tiles = Vec::with_capacity(xs.len() * ys.len());
        let (max_x, max_y) = (width as i32 - 1, height as i32 - 1);

        for &(y0, y1) in &ys {
            for &(x0, x1) in &xs {
                let tw = x1 - x0;
                let th = y1 - y0;
                let pw = tw + 2;
                let ph = th + 2;
                let mut bgra = Vec::with_capacity(pw as usize * ph as usize * 4);
                for dy in -1..(th as i32 + 1) {
                    let sy = (y0 as i32 + dy).clamp(0, max_y) as usize;
                    let row = sy * width as usize;
                    for dx in -1..(tw as i32 + 1) {
                        let sx = (x0 as i32 + dx).clamp(0, max_x) as usize;
                        let i = (row + sx) * 4;
                        bgra.extend_from_slice(&[rgba[i + 2], rgba[i + 1], rgba[i], 255]);
                    }
                }
                tiles.push(PaddedTile {
                    x: x0 as i32,
                    y: y0 as i32,
                    w: tw,
                    h: th,
                    image: bgra_to_render_image(pw, ph, bgra),
                });
            }
        }
        tiles
    }

    /// Slices an opaque `0x00RRGGBB` word buffer (`width x height`) into 1px-padded BGRA tiles.
    pub fn build_padded_tiles_xrgb(
        words: &[u32],
        width: u32,
        height: u32,
        max_tile: u32,
        x_breaks: &[u32],
        y_breaks: &[u32],
    ) -> Vec<PaddedTile> {
        if width == 0 || height == 0 {
            return Vec::new();
        }
        assert!(
            words.len() >= width as usize * height as usize,
            "XRGB buffer too small for {width}x{height}"
        );
        let xs = partition_axis(width, max_tile, x_breaks);
        let ys = partition_axis(height, max_tile, y_breaks);
        let mut tiles = Vec::with_capacity(xs.len() * ys.len());
        for &(y0, y1) in &ys {
            for &(x0, x1) in &xs {
                tiles.push(xrgb_tile(words, width, height, (x0, x1), (y0, y1)));
            }
        }
        tiles
    }

    /// One padded tile over the inner span `xs` x `ys` of a `width x height` word buffer.
    fn xrgb_tile(
        words: &[u32],
        width: u32,
        height: u32,
        xs: (u32, u32),
        ys: (u32, u32),
    ) -> PaddedTile {
        let (x0, x1) = xs;
        let (y0, y1) = ys;
        let (max_x, max_y) = (width as i32 - 1, height as i32 - 1);
        let tw = x1 - x0;
        let th = y1 - y0;
        let pw = tw + 2;
        let ph = th + 2;
        let mut bgra = Vec::with_capacity(pw as usize * ph as usize * 4);
        for dy in -1..(th as i32 + 1) {
            let sy = (y0 as i32 + dy).clamp(0, max_y) as usize;
            let row = sy * width as usize;
            for dx in -1..(tw as i32 + 1) {
                let sx = (x0 as i32 + dx).clamp(0, max_x) as usize;
                let w = words[row + sx];
                bgra.extend_from_slice(&[
                    (w & 0xFF) as u8,
                    ((w >> 8) & 0xFF) as u8,
                    ((w >> 16) & 0xFF) as u8,
                    255,
                ]);
            }
        }
        PaddedTile {
            x: x0 as i32,
            y: y0 as i32,
            w: tw,
            h: th,
            image: bgra_to_render_image(pw, ph, bgra),
        }
    }

    /// Side of the tiles a [`TileSet`] rebuilds independently.
    pub const DIRTY_TILE_SIDE: u32 = 256;

    /// A frame cut into [`DIRTY_TILE_SIDE`] padded tiles that remembers the words it was
    /// built from, so the next frame rebuilds only the tiles whose pixels (padding
    /// included) changed and reuses every other tile's image.
    #[derive(Default)]
    pub struct TileSet {
        width: u32,
        height: u32,
        words: Vec<u32>,
        xs: Vec<(u32, u32)>,
        ys: Vec<(u32, u32)>,
        tiles: Vec<PaddedTile>,
    }

    impl TileSet {
        pub fn new() -> Self {
            Self::default()
        }

        pub fn tiles(&self) -> &[PaddedTile] {
            &self.tiles
        }

        /// Brings the set up to `words` and returns how many tiles were rebuilt. A size
        /// change rebuilds every tile.
        pub fn update(&mut self, words: &[u32], width: u32, height: u32) -> usize {
            if width == 0 || height == 0 {
                *self = Self::default();
                return 0;
            }
            assert!(
                words.len() >= width as usize * height as usize,
                "XRGB buffer too small for {width}x{height}"
            );
            let whole = (self.width, self.height) != (width, height);
            if whole {
                self.width = width;
                self.height = height;
                self.xs = partition_axis(width, DIRTY_TILE_SIDE, &[]);
                self.ys = partition_axis(height, DIRTY_TILE_SIDE, &[]);
                self.words = words[..width as usize * height as usize].to_vec();
                self.tiles = Vec::with_capacity(self.xs.len() * self.ys.len());
            }
            let mut changed = Vec::new();
            let mut index = 0;
            for &ys in &self.ys {
                for &xs in &self.xs {
                    if whole
                        || padded_region_differs(&self.words, words, width, height, xs, ys)
                    {
                        changed.push((index, xs, ys, xrgb_tile(words, width, height, xs, ys)));
                    }
                    index += 1;
                }
            }
            let rebuilt = changed.len();
            for (index, xs, ys, tile) in changed {
                if whole {
                    self.tiles.push(tile);
                } else {
                    copy_inner(&mut self.words, words, width, xs, ys);
                    self.tiles[index] = tile;
                }
            }
            rebuilt
        }
    }

    fn padded_region_differs(
        old: &[u32],
        new: &[u32],
        width: u32,
        height: u32,
        xs: (u32, u32),
        ys: (u32, u32),
    ) -> bool {
        let left = xs.0.saturating_sub(1) as usize;
        let right = (xs.1 + 1).min(width) as usize;
        let top = ys.0.saturating_sub(1) as usize;
        let bottom = (ys.1 + 1).min(height) as usize;
        (top..bottom).any(|row| {
            let at = row * width as usize;
            old[at + left..at + right] != new[at + left..at + right]
        })
    }

    fn copy_inner(old: &mut [u32], new: &[u32], width: u32, xs: (u32, u32), ys: (u32, u32)) {
        for row in ys.0 as usize..ys.1 as usize {
            let at = row * width as usize;
            old[at + xs.0 as usize..at + xs.1 as usize]
                .copy_from_slice(&new[at + xs.0 as usize..at + xs.1 as usize]);
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// Exact mirror of `vendor/gpui-pre/src/util.rs::round_half_toward_zero`.
        #[inline]
        fn gpui_round_half_toward_zero(v: f32) -> f32 {
            (v.abs() - 0.5).ceil().copysign(v)
        }

        /// Exact mirror of `vendor/gpui-pre/src/window.rs::snap_bounds` + `sub_tile`.
        fn gpui_snap_and_sub_tile(
            tp: TilePaintBounds,
            tile_w_px: i32,
            tile_h_px: i32,
            ws: f32,
        ) -> ((i32, i32, i32, i32), (i32, i32, i32, i32)) {
            let visible = tp.bounds.intersect(&tp.image_bounds);
            let unit = px(1.0);
            assert!(
                visible.size.width / unit > 0.0 && visible.size.height / unit > 0.0,
                "empty visible bounds at ws={ws}"
            );
            let left = gpui_round_half_toward_zero((visible.left() / unit) * ws);
            let top = gpui_round_half_toward_zero((visible.top() / unit) * ws);
            let right = gpui_round_half_toward_zero((visible.right() / unit) * ws).max(left);
            let bottom = gpui_round_half_toward_zero((visible.bottom() / unit) * ws).max(top);
            let snapped = (
                left as i32,
                top as i32,
                (right - left) as i32,
                (bottom - top) as i32,
            );

            let x_offset_ratio =
                (visible.origin.x - tp.image_bounds.origin.x) / tp.image_bounds.size.width;
            let y_offset_ratio =
                (visible.origin.y - tp.image_bounds.origin.y) / tp.image_bounds.size.height;
            let width_ratio = visible.size.width / tp.image_bounds.size.width;
            let height_ratio = visible.size.height / tp.image_bounds.size.height;

            let sub_x = (x_offset_ratio * tile_w_px as f32).round() as i32;
            let sub_y = (y_offset_ratio * tile_h_px as f32).round() as i32;
            let sub_w = (width_ratio * tile_w_px as f32).round() as i32;
            let sub_h = (height_ratio * tile_h_px as f32).round() as i32;

            (
                snapped,
                (
                    sub_x.clamp(0, tile_w_px),
                    sub_y.clamp(0, tile_h_px),
                    sub_w.min(tile_w_px - sub_x.clamp(0, tile_w_px)).max(0),
                    sub_h.min(tile_h_px - sub_y.clamp(0, tile_h_px)).max(0),
                ),
            )
        }

        #[test]
        fn padded_tile_bounds_and_sub_tile_match_gpui_snap_across_fractional_dpi() {
            let splits = [0u32, 1280, 2048, 5622];
            for ws in [1.0f32, 1.25, 1.5, 1.75, 2.0] {
                let mut prev_right = 0;
                for w in splits.windows(2) {
                    let (x0, x1) = (w[0] as i32, w[1] as i32);
                    let tw = (x1 - x0) as u32;
                    assert!(tw <= MAX_TILE_SIDE);
                    for (y0, th) in [(0, 1440u32), (1440, 2160u32)] {
                        let tp = tile_paint_bounds(x0, y0, tw, th, ws);
                        let (snapped, sub) =
                            gpui_snap_and_sub_tile(tp, (tw + 2) as i32, (th + 2) as i32, ws);
                        assert_eq!(
                            snapped,
                            (x0, y0, tw as i32, th as i32),
                            "snap_bounds mismatch for [{x0}..{x1}] at ws={ws}"
                        );
                        assert_eq!(
                            sub,
                            (1, 1, tw as i32, th as i32),
                            "sub_tile mismatch for [{x0}..{x1}] at ws={ws}"
                        );
                    }
                    let tp = tile_paint_bounds(x0, 0, tw, 1440, ws);
                    let (snapped, _) = gpui_snap_and_sub_tile(tp, (tw + 2) as i32, 1442, ws);
                    assert_eq!(snapped.0, prev_right, "seam gap/overlap at ws={ws}");
                    prev_right = snapped.0 + snapped.2;
                }
                assert_eq!(prev_right, 5622);
            }
        }

        #[test]
        fn padded_tile_builder_copies_neighbor_and_clamped_outer_edges() {
            let (w, h) = (6u32, 3u32);
            let mut rgba = Vec::with_capacity((w * h * 4) as usize);
            for y in 0..h {
                for x in 0..w {
                    rgba.extend_from_slice(&[(x * 10 + 1) as u8, (y * 20 + 2) as u8, 7, 255]);
                }
            }
            let tiles = build_padded_tiles_rgba(&rgba, w, h, 4, &[2], &[]);
            assert_eq!(tiles.len(), 2);
            assert_eq!(
                (tiles[0].x, tiles[0].y, tiles[0].w, tiles[0].h),
                (0, 0, 2, 3)
            );
            assert_eq!(
                (tiles[1].x, tiles[1].y, tiles[1].w, tiles[1].h),
                (2, 0, 4, 3)
            );

            let b0 = tiles[0].image.as_bytes(0).unwrap();
            let b1 = tiles[1].image.as_bytes(0).unwrap();
            assert_eq!(b0.len(), 4 * 5 * 4);
            assert_eq!(b1.len(), 6 * 5 * 4);

            // Tile 0 top-left outer pad (dy=-1, dx=-1) clamps to pixel (0, 0): R=1, G=2, B=7, A=255 -> BGRA [7, 2, 1, 255]
            assert_eq!(&b0[0..4], &[7, 2, 1, 255]);
            // Tile 0 row 1 right neighbor pad (dy=0, dx=2 -> source x=2): R=21, G=2, B=7 -> [7, 2, 21, 255]
            let row1_idx = 4;
            assert_eq!(
                &b0[(row1_idx + 3) * 4..(row1_idx + 4) * 4],
                &[7, 2, 21, 255]
            );
            // Tile 1 row 1 left neighbor pad (dy=0, dx=-1 -> source x=1): R=11, G=2, B=7 -> [7, 2, 11, 255]
            let t1_row1_idx = 6;
            assert_eq!(
                &b1[t1_row1_idx * 4..(t1_row1_idx + 1) * 4],
                &[7, 2, 11, 255]
            );
            // Tile 1 row 1 right outer pad (dy=0, dx=4 -> clamped source x=5): R=51, G=2, B=7 -> [7, 2, 51, 255]
            assert_eq!(
                &b1[(t1_row1_idx + 5) * 4..(t1_row1_idx + 6) * 4],
                &[7, 2, 51, 255]
            );
        }

        fn frame(width: u32, height: u32, seed: u32) -> Vec<u32> {
            (0..width * height)
                .map(|i| i.wrapping_mul(2654435761).wrapping_add(seed) & 0x00FF_FFFF)
                .collect()
        }

        fn bytes(tiles: &[PaddedTile]) -> Vec<Vec<u8>> {
            tiles
                .iter()
                .map(|t| t.image.as_bytes(0).unwrap().to_vec())
                .collect()
        }

        #[test]
        fn tile_set_rebuilds_nothing_when_the_frame_is_unchanged() {
            let (w, h) = (700u32, 530u32);
            let words = frame(w, h, 1);
            let mut set = TileSet::new();
            assert_eq!(set.update(&words, w, h), 9);
            assert_eq!(set.tiles().len(), 9);
            assert_eq!(set.update(&words, w, h), 0);
        }

        #[test]
        fn tile_set_rebuilds_only_tiles_touching_a_changed_pixel_and_matches_a_full_build() {
            let (w, h) = (700u32, 530u32);
            let mut words = frame(w, h, 1);
            let mut set = TileSet::new();
            set.update(&words, w, h);
            let inner = (300 * w + 300) as usize;
            words[inner] ^= 0x00FF_00FF;
            assert_eq!(set.update(&words, w, h), 1);
            let seam = (255 * w + 100) as usize;
            words[seam] ^= 0x0000_FFFF;
            assert_eq!(set.update(&words, w, h), 2);
            let full = build_padded_tiles_xrgb(&words, w, h, DIRTY_TILE_SIDE, &[], &[]);
            assert_eq!(bytes(set.tiles()), bytes(&full));
        }

        #[test]
        fn tile_set_rebuilds_everything_when_the_size_changes() {
            let mut set = TileSet::new();
            let a = frame(300, 300, 1);
            let first = set.update(&a, 300, 300);
            assert_eq!(first, 4);
            let b = frame(300, 260, 1);
            assert_eq!(set.update(&b, 300, 260), 4);
            let full = build_padded_tiles_xrgb(&b, 300, 260, DIRTY_TILE_SIDE, &[], &[]);
            assert_eq!(bytes(set.tiles()), bytes(&full));
        }

        #[test]
        fn partition_axis_enforces_max_4096_and_custom_splits() {
            let spans = partition_axis(5622, MAX_TILE_SIDE, &[1280, 2048]);
            assert_eq!(spans, vec![(0, 1280), (1280, 2048), (2048, 5622)]);
            let auto_tall = partition_axis(9000, MAX_TILE_SIDE, &[]);
            assert_eq!(auto_tall, vec![(0, 4096), (4096, 8192), (8192, 9000)]);
        }
    }
}
