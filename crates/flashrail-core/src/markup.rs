//! Native screenshot annotation model, geometry, freehand spline smoothing,
//! undo/redo history, output framing, and scrolling-capture vertical stitcher.
//!
//! Ported cleanly from Snapflare's core engine with zero additional crate
//! dependencies. All types are pure data and pure geometry so they compile and
//! test fast on every platform; `flashrail-native` renders them with `tiny-skia`.

use serde::{Deserialize, Serialize};

use crate::capture::Shot;

// ---------------------------------------------------------------------------
// Colour
// ---------------------------------------------------------------------------

/// An 8-bit sRGBA colour for marks and frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const RED: Rgba = Rgba::opaque(0xFF, 0x3B, 0x30);
    pub const YELLOW: Rgba = Rgba::opaque(0xFF, 0xCC, 0x00);
    pub const GREEN: Rgba = Rgba::opaque(0x34, 0xC7, 0x59);
    pub const BLUE: Rgba = Rgba::opaque(0x0A, 0x84, 0xFF);
    pub const WHITE: Rgba = Rgba::opaque(0xFF, 0xFF, 0xFF);
    pub const BLACK: Rgba = Rgba::opaque(0x00, 0x00, 0x00);

    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub const fn opaque(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub const fn from_rgb_hex(hex: u32) -> Self {
        Self::opaque((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
    }

    pub const fn from_rgb_alpha(hex: u32, a: u8) -> Self {
        Self::new((hex >> 16) as u8, (hex >> 8) as u8, hex as u8, a)
    }

    pub const fn with_alpha(self, a: u8) -> Self {
        Self { a, ..self }
    }

    /// Parses `#rgb`, `#rrggbb`, or `#rrggbbaa`.
    pub fn from_hex(text: &str) -> Option<Self> {
        let s = text.trim().strip_prefix('#').unwrap_or(text.trim());
        if !s.is_ascii() {
            return None;
        }
        match s.len() {
            3 => {
                let r = u8::from_str_radix(&s[0..1], 16).ok()?;
                let g = u8::from_str_radix(&s[1..2], 16).ok()?;
                let b = u8::from_str_radix(&s[2..3], 16).ok()?;
                Some(Self::opaque(r * 17, g * 17, b * 17))
            }
            6 => {
                let r = u8::from_str_radix(&s[0..2], 16).ok()?;
                let g = u8::from_str_radix(&s[2..4], 16).ok()?;
                let b = u8::from_str_radix(&s[4..6], 16).ok()?;
                Some(Self::opaque(r, g, b))
            }
            8 => {
                let r = u8::from_str_radix(&s[0..2], 16).ok()?;
                let g = u8::from_str_radix(&s[2..4], 16).ok()?;
                let b = u8::from_str_radix(&s[4..6], 16).ok()?;
                let a = u8::from_str_radix(&s[6..8], 16).ok()?;
                Some(Self::new(r, g, b, a))
            }
            _ => None,
        }
    }

    pub fn to_hex(self) -> String {
        if self.a == 255 {
            format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
        } else {
            format!("#{:02x}{:02x}{:02x}{:02x}", self.r, self.g, self.b, self.a)
        }
    }

    /// White or near-black, whichever reads cleanly on `self`.
    pub fn contrast_fg(self) -> Self {
        let l = 0.2126 * f32::from(self.r) + 0.7152 * f32::from(self.g) + 0.0722 * f32::from(self.b);
        if l > 165.0 {
            Self::opaque(20, 20, 24)
        } else {
            Self::WHITE
        }
    }
}

/// Named 12-swatch colour palettes for the markup studio dock.
#[derive(Debug, Clone, Copy)]
pub struct ColorPalette {
    pub name: &'static str,
    pub colors: [Rgba; 12],
}

pub const PALETTES: [ColorPalette; 3] = [
    ColorPalette {
        name: "Vivid",
        colors: [
            Rgba::from_rgb_hex(0xFF3B30),
            Rgba::from_rgb_hex(0xFF6B00),
            Rgba::from_rgb_hex(0xFFCC00),
            Rgba::from_rgb_hex(0x34C759),
            Rgba::from_rgb_hex(0x00C7BE),
            Rgba::from_rgb_hex(0x0A84FF),
            Rgba::from_rgb_hex(0x5E5CE6),
            Rgba::from_rgb_hex(0xBF5AF2),
            Rgba::from_rgb_hex(0xFF2D55),
            Rgba::from_rgb_hex(0xFFFFFF),
            Rgba::from_rgb_hex(0x8E8E93),
            Rgba::from_rgb_hex(0x111114),
        ],
    },
    ColorPalette {
        name: "Highlighter",
        colors: [
            Rgba::from_rgb_alpha(0xFFEB00, 155),
            Rgba::from_rgb_alpha(0x64FF64, 155),
            Rgba::from_rgb_alpha(0xFF64C8, 155),
            Rgba::from_rgb_alpha(0x64E6FF, 155),
            Rgba::from_rgb_alpha(0xFF9600, 155),
            Rgba::from_rgb_alpha(0xC864FF, 155),
            Rgba::from_rgb_alpha(0x32DC32, 155),
            Rgba::from_rgb_alpha(0x6496FF, 155),
            Rgba::from_rgb_alpha(0xFF5050, 155),
            Rgba::from_rgb_alpha(0xF03CDC, 155),
            Rgba::from_rgb_alpha(0x00C8C8, 155),
            Rgba::from_rgb_alpha(0xE6E6E6, 155),
        ],
    },
    ColorPalette {
        name: "Pro",
        colors: [
            Rgba::from_rgb_hex(0xDC2626),
            Rgba::from_rgb_hex(0x1E64DC),
            Rgba::from_rgb_hex(0x1EA03C),
            Rgba::from_rgb_hex(0xF07800),
            Rgba::from_rgb_hex(0x8A2BE2),
            Rgba::from_rgb_hex(0xDCB400),
            Rgba::from_rgb_hex(0x00A0C8),
            Rgba::from_rgb_hex(0xC83C82),
            Rgba::from_rgb_hex(0x111114),
            Rgba::from_rgb_hex(0x52525B),
            Rgba::from_rgb_hex(0xCBD5E1),
            Rgba::from_rgb_hex(0xFFFFFF),
        ],
    },
];

// ---------------------------------------------------------------------------
// Tools & Styles
// ---------------------------------------------------------------------------

/// All 13 Snapflare drawing tools plus `Select` (move/edit marks) and `Blur`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Tool {
    Select,
    Pen,
    Line,
    #[default]
    Arrow,
    Rectangle,
    Ellipse,
    Marker,
    Highlight,
    Text,
    Step,
    Pixelate,
    Blur,
    Spotlight,
    Magnify,
    Crop,
}

impl Tool {
    /// Toolbar order: Select first, followed by all 13 Snapflare drawing tools + Blur.
    pub const ALL: [Tool; 15] = [
        Tool::Select,
        Tool::Arrow,
        Tool::Rectangle,
        Tool::Ellipse,
        Tool::Line,
        Tool::Pen,
        Tool::Marker,
        Tool::Highlight,
        Tool::Text,
        Tool::Step,
        Tool::Pixelate,
        Tool::Blur,
        Tool::Spotlight,
        Tool::Magnify,
        Tool::Crop,
    ];

    fn facts(self) -> (&'static str, char, &'static str) {
        match self {
            Tool::Select => ("Select", 's', "Select & Move (S)"),
            Tool::Pen => ("Pen", 'p', "Pen (P)"),
            Tool::Line => ("Line", 'l', "Line (L)"),
            Tool::Arrow => ("Arrow", 'a', "Arrow (A)"),
            Tool::Rectangle => ("Box", 'r', "Rectangle (R)"),
            Tool::Ellipse => ("Ellipse", 'e', "Ellipse (E)"),
            Tool::Marker => ("Marker", 'm', "Highlighter (M)"),
            Tool::Highlight => ("Highlight", 'h', "Text Band (H)"),
            Tool::Text => ("Text", 't', "Text (T)"),
            Tool::Step => ("Step", 'n', "Step Badge (N)"),
            Tool::Pixelate => ("Pixelate", 'x', "Pixelate (X)"),
            Tool::Blur => ("Blur", 'b', "Blur (B)"),
            Tool::Spotlight => ("Spotlight", 'f', "Spotlight (F)"),
            Tool::Magnify => ("Magnify", 'z', "Magnify (Z)"),
            Tool::Crop => ("Crop", 'c', "Crop (C)"),
        }
    }

    pub fn name(self) -> &'static str {
        self.facts().0
    }

    pub fn shortcut(self) -> char {
        self.facts().1
    }

    pub fn label(self) -> &'static str {
        self.facts().2
    }

    pub fn from_key(c: char) -> Option<Tool> {
        let lower = c.to_ascii_lowercase();
        Self::ALL.into_iter().find(|t| t.shortcut() == lower)
    }

    /// Maps `prefs.screenshot.tool` string to the starting `Tool`.
    pub fn from_pref(name: &str) -> Tool {
        match name.trim().to_ascii_lowercase().as_str() {
            "select" => Tool::Select,
            "pen" => Tool::Pen,
            "line" => Tool::Line,
            "arrow" => Tool::Arrow,
            "box" | "rectangle" | "rect" => Tool::Rectangle,
            "ellipse" | "circle" => Tool::Ellipse,
            "marker" | "highlighter" => Tool::Marker,
            "highlight" => Tool::Highlight,
            "text" => Tool::Text,
            "step" | "badge" => Tool::Step,
            "hide" | "pixelate" | "redact" => Tool::Pixelate,
            "blur" => Tool::Blur,
            "spotlight" => Tool::Spotlight,
            "magnify" => Tool::Magnify,
            _ => Tool::Arrow,
        }
    }

    pub fn can_open_with(self) -> bool {
        !matches!(self, Tool::Crop | Tool::Select)
    }
}

/// Arrow head geometry styles.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ArrowHead {
    #[default]
    Barbed,
    Solid,
    Open,
}

impl ArrowHead {
    pub const ALL: [ArrowHead; 3] = [ArrowHead::Barbed, ArrowHead::Solid, ArrowHead::Open];

    pub fn from_pref(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "solid" => Self::Solid,
            "open" => Self::Open,
            _ => Self::Barbed,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Barbed => "Barbed",
            Self::Solid => "Solid",
            Self::Open => "Open",
        }
    }
}

/// Step badge shapes ported from Snapflare.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StepShape {
    #[default]
    Disc,
    Ringed,
    Outlined,
    Square,
    Halo,
    Pin,
    Hollow,
    Pill,
    Terminal,
}

impl StepShape {
    pub const ALL: [StepShape; 9] = [
        StepShape::Disc,
        StepShape::Ringed,
        StepShape::Outlined,
        StepShape::Square,
        StepShape::Halo,
        StepShape::Pin,
        StepShape::Hollow,
        StepShape::Pill,
        StepShape::Terminal,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Disc => "Disc",
            Self::Ringed => "Ring",
            Self::Outlined => "Outline",
            Self::Square => "Square",
            Self::Halo => "Halo",
            Self::Pin => "Pin",
            Self::Hollow => "Hollow",
            Self::Pill => "Pill",
            Self::Terminal => "Terminal",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepLook {
    pub shape: StepShape,
    pub body: Rgba,
    pub ring: Rgba,
    pub number: Rgba,
    pub shadow: bool,
}

impl StepLook {
    pub fn recipe(shape: StepShape, accent: Rgba) -> Self {
        let fg = accent.contrast_fg();
        let dark = Rgba::opaque(14, 14, 18);
        let (body, ring, number) = match shape {
            StepShape::Disc | StepShape::Halo => (accent, accent, fg),
            StepShape::Ringed | StepShape::Square | StepShape::Pin | StepShape::Pill => {
                (accent, Rgba::WHITE, fg)
            }
            StepShape::Outlined => (
                Rgba::WHITE,
                accent,
                if fg == Rgba::WHITE { accent } else { fg },
            ),
            StepShape::Hollow => (Rgba::new(0, 0, 0, 155), accent, Rgba::WHITE),
            StepShape::Terminal => (dark, accent, Rgba::WHITE),
        };
        Self {
            shape,
            body,
            ring,
            number,
            shadow: true,
        }
    }
}

/// Output frame applied around the flattened screenshot on Copy / Save / Pin.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OutputFrame {
    #[default]
    None,
    Border,
    Shadow,
}

impl OutputFrame {
    pub const ALL: [OutputFrame; 3] = [OutputFrame::None, OutputFrame::Border, OutputFrame::Shadow];
    pub const BORDER_PX: u32 = 2;
    pub const SHADOW_MARGIN_PX: u32 = 24;

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "Plain",
            Self::Border => "Border",
            Self::Shadow => "Shadow",
        }
    }

    pub fn framed_size(self, w: u32, h: u32) -> (u32, u32) {
        let grow = match self {
            Self::None => 0,
            Self::Border => Self::BORDER_PX * 2,
            Self::Shadow => Self::SHADOW_MARGIN_PX * 2,
        };
        (w.saturating_add(grow), h.saturating_add(grow))
    }
}

// ---------------------------------------------------------------------------
// Geometry & Annotations
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Point2 {
    pub x: f32,
    pub y: f32,
}

impl Point2 {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn from_corners(a: Point2, b: Point2) -> Self {
        Self {
            x: a.x.min(b.x),
            y: a.y.min(b.y),
            w: (b.x - a.x).abs(),
            h: (b.y - a.y).abs(),
        }
    }

    pub fn contains(self, p: Point2) -> bool {
        p.x >= self.x && p.x <= self.x + self.w && p.y >= self.y && p.y <= self.y + self.h
    }

    pub fn is_empty(self) -> bool {
        self.w.min(self.h) <= 0.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Stroke {
    pub color: Rgba,
    pub thickness: f32,
}

impl Default for Stroke {
    fn default() -> Self {
        Self {
            color: Rgba::RED,
            thickness: 4.0,
        }
    }
}

pub const MAGNIFY_MAX_RADIUS: f32 = 360.0;
pub const STEP_BASE_RADIUS: f32 = 14.0;

pub fn magnify_radius(center: Point2, edge: Point2) -> f32 {
    let (dx, dy) = (edge.x - center.x, edge.y - center.y);
    (dx * dx + dy * dy).sqrt().min(MAGNIFY_MAX_RADIUS)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AnnotationKind {
    Pen {
        stroke: Stroke,
        points: Vec<Point2>,
    },
    Line {
        stroke: Stroke,
        start: Point2,
        end: Point2,
    },
    Arrow {
        stroke: Stroke,
        start: Point2,
        end: Point2,
        head: ArrowHead,
    },
    Rectangle {
        stroke: Stroke,
        start: Point2,
        end: Point2,
        filled: bool,
    },
    Ellipse {
        stroke: Stroke,
        start: Point2,
        end: Point2,
        filled: bool,
    },
    Marker {
        stroke: Stroke,
        points: Vec<Point2>,
    },
    Highlight {
        color: Rgba,
        start: Point2,
        end: Point2,
    },
    Text {
        color: Rgba,
        position: Point2,
        text: String,
        font_size: f32,
        backdrop: bool,
    },
    Step {
        center: Point2,
        number: u32,
        look: StepLook,
    },
    Pixelate {
        start: Point2,
        end: Point2,
        block_size: u32,
    },
    Blur {
        start: Point2,
        end: Point2,
        radius: u32,
    },
    Spotlight {
        start: Point2,
        end: Point2,
    },
    Magnify {
        stroke: Stroke,
        center: Point2,
        edge: Point2,
        zoom: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Annotation {
    pub kind: AnnotationKind,
}

impl Annotation {
    pub fn pen(stroke: Stroke, p: Point2) -> Self {
        Self {
            kind: AnnotationKind::Pen {
                stroke,
                points: vec![p],
            },
        }
    }

    pub fn line(stroke: Stroke, a: Point2) -> Self {
        Self {
            kind: AnnotationKind::Line {
                stroke,
                start: a,
                end: a,
            },
        }
    }

    pub fn arrow(stroke: Stroke, a: Point2, head: ArrowHead) -> Self {
        Self {
            kind: AnnotationKind::Arrow {
                stroke,
                start: a,
                end: a,
                head,
            },
        }
    }

    pub fn rectangle(stroke: Stroke, a: Point2, filled: bool) -> Self {
        Self {
            kind: AnnotationKind::Rectangle {
                stroke,
                start: a,
                end: a,
                filled,
            },
        }
    }

    pub fn ellipse(stroke: Stroke, a: Point2, filled: bool) -> Self {
        Self {
            kind: AnnotationKind::Ellipse {
                stroke,
                start: a,
                end: a,
                filled,
            },
        }
    }

    pub fn marker(stroke: Stroke, p: Point2, alpha: u8) -> Self {
        let wide = Stroke {
            color: stroke.color.with_alpha(alpha),
            thickness: (stroke.thickness * 4.5).clamp(12.0, 44.0),
        };
        Self {
            kind: AnnotationKind::Marker {
                stroke: wide,
                points: vec![p],
            },
        }
    }

    pub fn highlight(color: Rgba, a: Point2) -> Self {
        Self {
            kind: AnnotationKind::Highlight {
                color: color.with_alpha(128),
                start: a,
                end: a,
            },
        }
    }

    pub fn text(color: Rgba, p: Point2, text: impl Into<String>, font_size: f32) -> Self {
        Self {
            kind: AnnotationKind::Text {
                color,
                position: p,
                text: text.into(),
                font_size: font_size.clamp(12.0, 72.0),
                backdrop: true,
            },
        }
    }

    pub fn step(center: Point2, number: u32, look: StepLook) -> Self {
        Self {
            kind: AnnotationKind::Step {
                center,
                number,
                look,
            },
        }
    }

    pub fn pixelate(a: Point2, block_size: u32) -> Self {
        Self {
            kind: AnnotationKind::Pixelate {
                start: a,
                end: a,
                block_size: block_size.clamp(4, 32),
            },
        }
    }

    pub fn blur(a: Point2, radius: u32) -> Self {
        Self {
            kind: AnnotationKind::Blur {
                start: a,
                end: a,
                radius: radius.clamp(2, 24),
            },
        }
    }

    pub fn spotlight(a: Point2) -> Self {
        Self {
            kind: AnnotationKind::Spotlight { start: a, end: a },
        }
    }

    pub fn magnify(stroke: Stroke, center: Point2, zoom: u32) -> Self {
        Self {
            kind: AnnotationKind::Magnify {
                stroke,
                center,
                edge: center,
                zoom: zoom.clamp(2, 4),
            },
        }
    }

    pub fn extend(&mut self, p: Point2) {
        use AnnotationKind as K;
        match &mut self.kind {
            K::Pen { points, .. } | K::Marker { points, .. } => {
                if points.last() != Some(&p) {
                    points.push(p);
                }
            }
            K::Line { end, .. }
            | K::Arrow { end, .. }
            | K::Rectangle { end, .. }
            | K::Ellipse { end, .. }
            | K::Highlight { end, .. }
            | K::Pixelate { end, .. }
            | K::Blur { end, .. }
            | K::Spotlight { end, .. }
            | K::Magnify { edge: end, .. } => *end = p,
            K::Text { .. } | K::Step { .. } => {}
        }
    }

    pub fn is_degenerate(&self) -> bool {
        use AnnotationKind as K;
        match &self.kind {
            K::Spotlight { start, end }
            | K::Pixelate { start, end, .. }
            | K::Blur { start, end, .. }
            | K::Highlight { start, end, .. } => {
                let r = Rect::from_corners(*start, *end);
                r.w < 4.0 || r.h < 4.0
            }
            K::Rectangle { start, end, .. } | K::Ellipse { start, end, .. } => {
                let r = Rect::from_corners(*start, *end);
                r.w < 3.0 && r.h < 3.0
            }
            K::Line { start, end, .. } | K::Arrow { start, end, .. } => {
                let (dx, dy) = (end.x - start.x, end.y - start.y);
                (dx * dx + dy * dy).sqrt() < 3.0
            }
            K::Magnify { center, edge, .. } => magnify_radius(*center, *edge) < 10.0,
            K::Text { text, .. } => text.trim().is_empty(),
            K::Pen { points, .. } | K::Marker { points, .. } => points.is_empty(),
            K::Step { .. } => false,
        }
    }
}

// ---------------------------------------------------------------------------
// Editable Pin Payload (Pin <-> Markup round-trip)
// ---------------------------------------------------------------------------

/// Saved live annotation state attached to a pinned screenshot so clicking
/// Edit on the Pin window reopens `Window::Markup` with live marks intact.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EditableMarkup {
    pub base_png: Vec<u8>,
    pub annotations: Vec<Annotation>,
    pub frame: OutputFrame,
    pub crop: Option<(i32, i32, i32, i32)>,
}

// ---------------------------------------------------------------------------
// Freehand Spline Smoothing (Centripetal Catmull-Rom + Adaptive Steady)
// ---------------------------------------------------------------------------

pub mod freehand {
    use super::Point2;

    pub const TOLERANCE: f32 = 0.25;
    const MAX_CHORDS: usize = 24;

    fn sub(a: Point2, b: Point2) -> Point2 {
        Point2::new(a.x - b.x, a.y - b.y)
    }

    fn len(a: Point2) -> f32 {
        (a.x * a.x + a.y * a.y).sqrt()
    }

    pub fn pieces(points: &[Point2]) -> Vec<[Point2; 4]> {
        let mut pts: Vec<Point2> = Vec::with_capacity(points.len());
        for &p in points {
            if pts.last() != Some(&p) {
                pts.push(p);
            }
        }
        if pts.len() < 2 {
            return Vec::new();
        }
        let n = pts.len();
        let beyond = |a: Point2, b: Point2, c: Option<Point2>| match c {
            Some(c) => Point2::new(
                (5.0 * a.x - 4.0 * b.x + c.x) * 0.5,
                (5.0 * a.y - 4.0 * b.y + c.y) * 0.5,
            ),
            None => Point2::new(2.0 * a.x - b.x, 2.0 * a.y - b.y),
        };
        (0..n - 1)
            .map(|i| {
                let (p1, p2) = (pts[i], pts[i + 1]);
                let p0 = if i == 0 {
                    beyond(p1, p2, pts.get(2).copied())
                } else {
                    pts[i - 1]
                };
                let p3 = if i + 2 < n {
                    pts[i + 2]
                } else {
                    beyond(p2, p1, i.checked_sub(1).map(|j| pts[j]))
                };
                let d1 = len(sub(p1, p0)).sqrt();
                let d2 = len(sub(p2, p1)).sqrt();
                let d3 = len(sub(p3, p2)).sqrt();
                let c1 = if d1 > 1e-4 {
                    let (a, b, c) = (d1 * d1, d2 * d2, 2.0 * d1 * d1 + 3.0 * d1 * d2 + d2 * d2);
                    let k = 3.0 * d1 * (d1 + d2);
                    Point2::new(
                        (a * p2.x - b * p0.x + c * p1.x) / k,
                        (a * p2.y - b * p0.y + c * p1.y) / k,
                    )
                } else {
                    p1
                };
                let c2 = if d3 > 1e-4 {
                    let (a, b, c) = (d3 * d3, d2 * d2, 2.0 * d3 * d3 + 3.0 * d3 * d2 + d2 * d2);
                    let k = 3.0 * d3 * (d3 + d2);
                    Point2::new(
                        (a * p1.x - b * p3.x + c * p2.x) / k,
                        (a * p1.y - b * p3.y + c * p2.y) / k,
                    )
                } else {
                    p2
                };
                [p1, c1, c2, p2]
            })
            .collect()
    }

    fn at(b: &[Point2; 4], t: f32) -> Point2 {
        let u = 1.0 - t;
        let (w0, w1, w2, w3) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
        Point2::new(
            w0 * b[0].x + w1 * b[1].x + w2 * b[2].x + w3 * b[3].x,
            w0 * b[0].y + w1 * b[1].y + w2 * b[2].y + w3 * b[3].y,
        )
    }

    fn chords(b: &[Point2; 4]) -> usize {
        let dd = |a: Point2, m: Point2, c: Point2| {
            len(Point2::new(a.x - 2.0 * m.x + c.x, a.y - 2.0 * m.y + c.y))
        };
        let worst = dd(b[0], b[1], b[2]).max(dd(b[1], b[2], b[3]));
        ((0.75 * worst / TOLERANCE).sqrt().ceil() as usize).clamp(1, MAX_CHORDS)
    }

    /// Catmull-Rom curve flattened into chords.
    pub fn curve(points: &[Point2]) -> Vec<Point2> {
        let segs = pieces(points);
        let Some(first) = segs.first() else {
            return points.first().copied().into_iter().collect();
        };
        let mut out = vec![first[0]];
        for b in &segs {
            let n = chords(b);
            for i in 1..n {
                out.push(at(b, i as f32 / n as f32));
            }
            out.push(b[3]);
        }
        out
    }

    /// Smoothed polyline keeping endpoints pinned and removing hand jitter.
    pub fn flatten(points: &[Point2]) -> Vec<Point2> {
        let raw = curve(points);
        if raw.len() < 4 {
            return raw;
        }
        let mut cur = raw;
        for _ in 0..2 {
            let mut next = Vec::with_capacity(cur.len());
            next.push(cur[0]);
            for i in 1..cur.len() - 1 {
                let (p, c, n) = (cur[i - 1], cur[i], cur[i + 1]);
                next.push(Point2::new(
                    0.22 * p.x + 0.56 * c.x + 0.22 * n.x,
                    0.22 * p.y + 0.56 * c.y + 0.22 * n.y,
                ));
            }
            next.push(*cur.last().unwrap_or(&cur[0]));
            cur = next;
        }
        cur
    }
}

// ---------------------------------------------------------------------------
// Hit-Testing, Bounds, and Translation
// ---------------------------------------------------------------------------

pub mod edit {
    use super::{
        freehand, magnify_radius, Annotation, AnnotationKind, Point2, Rect, STEP_BASE_RADIUS,
    };

    pub const HIT_SLOP: f32 = 6.0;

    fn dist(a: Point2, b: Point2) -> f32 {
        let (dx, dy) = (a.x - b.x, a.y - b.y);
        (dx * dx + dy * dy).sqrt()
    }

    fn dist_to_segment(p: Point2, a: Point2, b: Point2) -> f32 {
        let (ux, uy) = (b.x - a.x, b.y - a.y);
        let len_sq = ux * ux + uy * uy;
        if len_sq <= f32::EPSILON {
            return dist(p, a);
        }
        let t = (((p.x - a.x) * ux + (p.y - a.y) * uy) / len_sq).clamp(0.0, 1.0);
        dist(p, Point2::new(a.x + ux * t, a.y + uy * t))
    }

    fn reach(thickness: f32) -> f32 {
        HIT_SLOP + thickness * 0.5
    }

    fn near_path(points: &[Point2], p: Point2, within: f32) -> bool {
        if let [dot] = points {
            return dist(p, *dot) <= within;
        }
        points
            .windows(2)
            .any(|pair| dist_to_segment(p, pair[0], pair[1]) <= within)
    }

    fn near_box_outline(a: Point2, b: Point2, p: Point2, within: f32) -> bool {
        let r = Rect::from_corners(a, b);
        let ring = [
            Point2::new(r.x, r.y),
            Point2::new(r.x + r.w, r.y),
            Point2::new(r.x + r.w, r.y + r.h),
            Point2::new(r.x, r.y + r.h),
            Point2::new(r.x, r.y),
        ];
        near_path(&ring, p, within)
    }

    fn grow(r: Rect, by: f32) -> Rect {
        Rect {
            x: r.x - by,
            y: r.y - by,
            w: r.w + by * 2.0,
            h: r.h + by * 2.0,
        }
    }

    fn arrow_head_reach(thickness: f32) -> f32 {
        (thickness * 2.5).max(8.0)
    }

    pub fn text_box(position: Point2, text: &str, font_size: f32) -> Rect {
        let scale = (font_size / 8.5).clamp(1.5, 6.0).round().max(1.0);
        let char_w = 6.0 * scale;
        let line_h = 9.0 * scale;
        let lines: Vec<&str> = text.split('\n').collect();
        let max_chars = lines
            .iter()
            .map(|l| l.chars().count())
            .max()
            .unwrap_or(1)
            .max(1);
        let w = (max_chars as f32) * char_w + 20.0;
        let h = (lines.len().max(1) as f32) * line_h + 14.0 - scale * 1.5;
        Rect {
            x: position.x,
            y: position.y,
            w,
            h,
        }
    }

    pub fn hit_test(a: &Annotation, p: Point2) -> bool {
        use AnnotationKind as K;
        match &a.kind {
            K::Pen { stroke, points } | K::Marker { stroke, points } => {
                near_path(&freehand::flatten(points), p, reach(stroke.thickness))
            }
            K::Line { stroke, start, end } => near_path(&[*start, *end], p, reach(stroke.thickness)),
            K::Arrow {
                stroke, start, end, ..
            } => {
                dist_to_segment(p, *start, *end) <= reach(stroke.thickness)
                    || dist(p, *end) <= arrow_head_reach(stroke.thickness) + HIT_SLOP
            }
            K::Rectangle {
                stroke,
                start,
                end,
                filled,
            } => {
                if *filled {
                    grow(Rect::from_corners(*start, *end), HIT_SLOP).contains(p)
                } else {
                    near_box_outline(*start, *end, p, reach(stroke.thickness))
                }
            }
            K::Ellipse {
                stroke,
                start,
                end,
                filled,
            } => {
                let r = Rect::from_corners(*start, *end);
                let hw = (r.w * 0.5).max(1.0);
                let hh = (r.h * 0.5).max(1.0);
                let cx = r.x + hw;
                let cy = r.y + hh;
                let nx = (p.x - cx) / hw;
                let ny = (p.y - cy) / hh;
                let d = (nx * nx + ny * ny).sqrt();
                if *filled {
                    d <= 1.0 + HIT_SLOP / hw.min(hh)
                } else {
                    let tol = reach(stroke.thickness) / hw.min(hh);
                    (d - 1.0).abs() <= tol
                }
            }
            K::Highlight { start, end, .. }
            | K::Pixelate { start, end, .. }
            | K::Blur { start, end, .. }
            | K::Spotlight { start, end } => {
                grow(Rect::from_corners(*start, *end), HIT_SLOP).contains(p)
            }
            K::Text {
                position,
                text,
                font_size,
                ..
            } => grow(text_box(*position, text, *font_size), HIT_SLOP).contains(p),
            K::Step { center, look, .. } => {
                if look.shape == super::StepShape::Pin {
                    let head = Point2::new(center.x, center.y - STEP_BASE_RADIUS * 1.15);
                    dist(p, *center) <= STEP_BASE_RADIUS + HIT_SLOP
                        || dist(p, head) <= STEP_BASE_RADIUS + HIT_SLOP
                } else {
                    dist(p, *center) <= STEP_BASE_RADIUS + HIT_SLOP
                }
            }
            K::Magnify { center, edge, .. } => {
                dist(p, *center) <= magnify_radius(*center, *edge) + HIT_SLOP
            }
        }
    }

    /// Picks the topmost annotation at `p`. Spotlights render beneath other
    /// marks, so any non-spotlight mark wins over a spotlight.
    pub fn hit_test_topmost(annotations: &[Annotation], p: Point2) -> Option<usize> {
        let pick = |want_spotlight: bool| {
            annotations.iter().rposition(|a| {
                matches!(a.kind, AnnotationKind::Spotlight { .. }) == want_spotlight
                    && hit_test(a, p)
            })
        };
        pick(false).or_else(|| pick(true))
    }

    fn span(points: &[Point2], pad: f32) -> Rect {
        let Some(first) = points.first() else {
            return Rect {
                x: 0.0,
                y: 0.0,
                w: 0.0,
                h: 0.0,
            };
        };
        let (mut lo, mut hi) = (*first, *first);
        for q in points {
            lo = Point2::new(lo.x.min(q.x), lo.y.min(q.y));
            hi = Point2::new(hi.x.max(q.x), hi.y.max(q.y));
        }
        Rect {
            x: lo.x - pad,
            y: lo.y - pad,
            w: (hi.x - lo.x) + pad * 2.0,
            h: (hi.y - lo.y) + pad * 2.0,
        }
    }

    pub fn bounds(a: &Annotation) -> Rect {
        use AnnotationKind as K;
        match &a.kind {
            K::Pen { stroke, points } | K::Marker { stroke, points } => {
                span(&freehand::flatten(points), stroke.thickness * 0.5)
            }
            K::Line { stroke, start, end }
            | K::Rectangle {
                stroke, start, end, ..
            }
            | K::Ellipse {
                stroke, start, end, ..
            } => span(&[*start, *end], stroke.thickness * 0.5),
            K::Arrow {
                stroke, start, end, ..
            } => span(&[*start, *end], arrow_head_reach(stroke.thickness)),
            K::Highlight { start, end, .. }
            | K::Pixelate { start, end, .. }
            | K::Blur { start, end, .. }
            | K::Spotlight { start, end } => Rect::from_corners(*start, *end),
            K::Text {
                position,
                text,
                font_size,
                ..
            } => text_box(*position, text, *font_size),
            K::Step { center, look, .. } => {
                let r = STEP_BASE_RADIUS + 3.0;
                if look.shape == super::StepShape::Pin {
                    let head_y = center.y - STEP_BASE_RADIUS * 1.15;
                    Rect {
                        x: center.x - r,
                        y: head_y - r,
                        w: r * 2.0,
                        h: (center.y + 4.0) - (head_y - r),
                    }
                } else {
                    Rect {
                        x: center.x - r,
                        y: center.y - r,
                        w: r * 2.0,
                        h: r * 2.0,
                    }
                }
            }
            K::Magnify {
                stroke,
                center,
                edge,
                ..
            } => {
                let outer = magnify_radius(*center, *edge) + stroke.thickness * 0.5;
                Rect {
                    x: center.x - outer,
                    y: center.y - outer,
                    w: outer * 2.0,
                    h: outer * 2.0,
                }
            }
        }
    }

    pub fn translate(a: &mut Annotation, dx: f32, dy: f32) {
        use AnnotationKind as K;
        let shift = |q: &mut Point2| {
            q.x += dx;
            q.y += dy;
        };
        match &mut a.kind {
            K::Pen { points, .. } | K::Marker { points, .. } => {
                points.iter_mut().for_each(shift);
            }
            K::Line { start, end, .. }
            | K::Arrow { start, end, .. }
            | K::Rectangle { start, end, .. }
            | K::Ellipse { start, end, .. }
            | K::Highlight { start, end, .. }
            | K::Pixelate { start, end, .. }
            | K::Blur { start, end, .. }
            | K::Spotlight { start, end }
            | K::Magnify {
                center: start,
                edge: end,
                ..
            } => {
                shift(start);
                shift(end);
            }
            K::Text {
                position: anchor, ..
            }
            | K::Step { center: anchor, .. } => shift(anchor),
        }
    }

    /// Clamps a crop rectangle `(x, y, w, h)` to stay strictly inside `(img_w, img_h)`.
    pub fn clamp_crop(
        rect: (i32, i32, i32, i32),
        img_w: i32,
        img_h: i32,
    ) -> Option<(i32, i32, i32, i32)> {
        if img_w <= 0 || img_h <= 0 {
            return None;
        }
        let x0 = rect.0.clamp(0, img_w - 1);
        let y0 = rect.1.clamp(0, img_h - 1);
        let x1 = (rect.0 + rect.2).clamp(x0 + 1, img_w);
        let y1 = (rect.1 + rect.3).clamp(y0 + 1, img_h);
        let (w, h) = (x1 - x0, y1 - y0);
        (w >= 4 && h >= 4).then_some((x0, y0, w, h))
    }
}

// ---------------------------------------------------------------------------
// Undo / Redo History
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum EditOp {
    Add {
        index: usize,
        annotation: Annotation,
    },
    Delete {
        index: usize,
        annotation: Annotation,
    },
    Move {
        index: usize,
        dx: f32,
        dy: f32,
    },
    Clear {
        annotations: Vec<Annotation>,
    },
    Crop {
        before: Option<(i32, i32, i32, i32)>,
        after: Option<(i32, i32, i32, i32)>,
    },
    Frame {
        before: OutputFrame,
        after: OutputFrame,
    },
}

#[derive(Clone, Copy, PartialEq)]
enum Way {
    Forward,
    Backward,
}

impl EditOp {
    fn play(&self, marks: &mut Vec<Annotation>, way: Way) {
        let forward = way == Way::Forward;
        match self {
            EditOp::Add { index, annotation } if forward => {
                marks.insert((*index).min(marks.len()), annotation.clone());
            }
            EditOp::Add { index, .. } => {
                if *index < marks.len() {
                    marks.remove(*index);
                }
            }
            EditOp::Delete { index, .. } if forward => {
                if *index < marks.len() {
                    marks.remove(*index);
                }
            }
            EditOp::Delete { index, annotation } => {
                marks.insert((*index).min(marks.len()), annotation.clone());
            }
            EditOp::Move { index, dx, dy } => {
                let sign = if forward { 1.0 } else { -1.0 };
                if let Some(mark) = marks.get_mut(*index) {
                    edit::translate(mark, sign * dx, sign * dy);
                }
            }
            EditOp::Clear { .. } if forward => marks.clear(),
            EditOp::Clear { annotations } => marks.clone_from(annotations),
            EditOp::Crop { .. } | EditOp::Frame { .. } => {}
        }
    }

    fn is_work(&self) -> bool {
        match self {
            EditOp::Clear { annotations } => !annotations.is_empty(),
            _ => true,
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct History {
    done: Vec<EditOp>,
    undone: Vec<EditOp>,
}

impl History {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&mut self, op: EditOp) {
        self.undone.clear();
        self.done.push(op);
    }

    pub fn can_undo(&self) -> bool {
        !self.done.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.undone.is_empty()
    }

    pub fn undo_count(&self) -> usize {
        self.done.len()
    }

    pub fn redo_count(&self) -> usize {
        self.undone.len()
    }

    pub fn holds_recoverable_work(&self) -> bool {
        self.done.iter().chain(&self.undone).any(EditOp::is_work)
    }

    pub fn undo(&mut self, annotations: &mut Vec<Annotation>) -> Option<EditOp> {
        let op = self.done.pop()?;
        op.play(annotations, Way::Backward);
        self.undone.push(op.clone());
        Some(op)
    }

    pub fn redo(&mut self, annotations: &mut Vec<Annotation>) -> Option<EditOp> {
        let op = self.undone.pop()?;
        op.play(annotations, Way::Forward);
        self.done.push(op.clone());
        Some(op)
    }
}

// ---------------------------------------------------------------------------
// Scrolling Capture Vertical Stitcher
// ---------------------------------------------------------------------------

/// Maximum stitched output height in pixels (prevents runaway memory on infinite pages).
pub const MAX_STITCH_HEIGHT: i32 = 16_384;

/// Stitches sequential same-width BGRA8 `Shot` frames vertically by locating
/// the best overlapping strip between the bottom of the accumulated canvas and
/// the top of each incoming frame.
///
/// Matches inside the central horizontal band (`15%..85%`) so fixed scrollbars
/// or thin side borders do not fool the overlap scorer. Identical consecutive
/// frames (reached end of page) are skipped cleanly.
pub fn stitch_vertical(frames: &[Shot]) -> Result<Shot, String> {
    let Some(first) = frames.first() else {
        return Err("no frames to stitch".to_string());
    };
    if first.width <= 0 || first.height <= 0 {
        return Err("first frame has invalid dimensions".to_string());
    }
    let w = first.width as usize;
    let row_bytes = w * 4;
    let first_h = first.height as usize;
    if first.pixels.len() < first_h.saturating_mul(row_bytes) {
        return Err("first frame pixel buffer is shorter than its dimensions".to_string());
    }
    let mut out_pixels = first.pixels[..first_h * row_bytes].to_vec();
    let mut out_h = first_h;

    // Central horizontal band ignores scrollbars on the right and window borders.
    let x_start = (w * 15) / 100;
    let x_end = ((w * 85) / 100).max(x_start + 1).min(w);
    let x_step = ((x_end - x_start) / 64).max(1);

    for frame in frames.iter().skip(1) {
        if frame.width != first.width || frame.height <= 0 {
            continue;
        }
        let fh = frame.height as usize;
        if frame.pixels.len() < fh * row_bytes {
            continue;
        }
        // Skip duplicate frame (end of scroll) by comparing the middle/lower body
        // (`fh/4..3*fh/4`) rather than the top 32 rows, so fixed/sticky headers
        // never cause scrolled frames to be mistaken for duplicates.
        if out_h >= fh {
            let body_top = fh / 4;
            let body_rows = (fh / 2).max(1).min(64);
            let out_body = (out_h - fh + body_top) * row_bytes;
            let frame_body = body_top * row_bytes;
            let same_sad = band_sad(
                &out_pixels[out_body..],
                &frame.pixels[frame_body..],
                w,
                body_rows,
                x_start,
                x_end,
                x_step,
            );
            if same_sad <= 1.5 {
                continue;
            }
        }

        let max_overlap = (fh - 1).min(out_h).min((fh * 92) / 100);
        let min_overlap = (fh / 16).max(8).min(max_overlap);
        let strip_h = 24usize.min(min_overlap);

        let mut best_overlap: Option<usize> = None;
        let mut best_score = f32::INFINITY;

        // Search overlap `ov`: bottom `ov` rows of `out` match top `ov` rows of `frame`.
        // Compare the bottom `strip_h` rows of the overlap band so sticky headers at
        // the very top of `frame` do not dominate the match.
        for ov in (min_overlap..=max_overlap).rev() {
            let out_row = out_h - strip_h;
            let frame_row = ov - strip_h;
            let score = band_sad(
                &out_pixels[out_row * row_bytes..],
                &frame.pixels[frame_row * row_bytes..],
                w,
                strip_h,
                x_start,
                x_end,
                x_step,
            );
            if score < best_score {
                best_score = score;
                best_overlap = Some(ov);
                if score <= 0.5 {
                    break;
                }
            }
        }

        // Only stitch when a credible overlap was found; skip mismatched smooth-scroll
        // frames instead of blindly duplicating the whole frame at append_from = 0.
        let Some(append_from) = best_overlap.filter(|_| best_score <= 18.0) else {
            continue;
        };
        if append_from >= fh {
            continue;
        }
        let new_rows = fh - append_from;
        let capped_rows = new_rows.min((MAX_STITCH_HEIGHT as usize).saturating_sub(out_h));
        if capped_rows == 0 {
            break;
        }
        let src_start = append_from * row_bytes;
        let src_end = (append_from + capped_rows) * row_bytes;
        out_pixels.extend_from_slice(&frame.pixels[src_start..src_end]);
        out_h += capped_rows;
    }

    Ok(Shot {
        pixels: out_pixels,
        width: first.width,
        height: out_h as i32,
    })
}

fn band_sad(
    a: &[u8],
    b: &[u8],
    width: usize,
    rows: usize,
    x_start: usize,
    x_end: usize,
    x_step: usize,
) -> f32 {
    let row_bytes = width * 4;
    let mut sum: u64 = 0;
    let mut count: u64 = 0;
    for y in 0..rows {
        let base = y * row_bytes;
        let mut x = x_start;
        while x < x_end {
            let idx = base + x * 4;
            if idx + 2 < a.len() && idx + 2 < b.len() {
                sum += u64::from(a[idx].abs_diff(b[idx]))
                    + u64::from(a[idx + 1].abs_diff(b[idx + 1]))
                    + u64::from(a[idx + 2].abs_diff(b[idx + 2]));
                count += 3;
            }
            x += x_step;
        }
    }
    if count == 0 {
        f32::INFINITY
    } else {
        (sum as f32) / (count as f32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_shortcuts_are_unique_and_round_trip() {
        let mut seen = std::collections::HashSet::new();
        for tool in Tool::ALL {
            assert!(seen.insert(tool.shortcut()), "duplicate key for {tool:?}");
            assert_eq!(Tool::from_key(tool.shortcut()), Some(tool));
            assert_eq!(
                Tool::from_key(tool.shortcut().to_ascii_uppercase()),
                Some(tool)
            );
        }
        assert_eq!(Tool::from_pref("box"), Tool::Rectangle);
        assert_eq!(Tool::from_pref("hide"), Tool::Pixelate);
        assert_eq!(Tool::from_pref("step"), Tool::Step);
        assert_eq!(Tool::from_pref("unknown"), Tool::Arrow);
    }

    #[test]
    fn rgba_hex_round_trip_and_contrast() {
        assert_eq!(Rgba::from_hex("#ff3b30"), Some(Rgba::RED));
        assert_eq!(Rgba::from_hex("#fff"), Some(Rgba::WHITE));
        assert_eq!(Rgba::from_hex("#0a84ff80"), Some(Rgba::new(10, 132, 255, 128)));
        assert_eq!(Rgba::RED.to_hex(), "#ff3b30");
        assert_eq!(Rgba::WHITE.contrast_fg(), Rgba::opaque(20, 20, 24));
        assert_eq!(Rgba::BLACK.contrast_fg(), Rgba::WHITE);
    }

    #[test]
    fn freehand_smooths_curve_and_preserves_endpoints() {
        let pts = vec![
            Point2::new(0.0, 0.0),
            Point2::new(20.0, 14.0),
            Point2::new(40.0, 2.0),
            Point2::new(60.0, 18.0),
        ];
        let flat = freehand::flatten(&pts);
        assert!(flat.len() > pts.len());
        assert_eq!(flat.first(), Some(&pts[0]));
        assert_eq!(flat.last(), pts.last());
    }

    #[test]
    fn history_undo_redo_and_spotlight_hit_priority() {
        let mut marks = Vec::new();
        let mut hist = History::new();

        let mut spot = Annotation::spotlight(Point2::new(10.0, 10.0));
        spot.extend(Point2::new(200.0, 200.0));
        marks.push(spot.clone());
        hist.record(EditOp::Add {
            index: 0,
            annotation: spot,
        });

        let step = Annotation::step(
            Point2::new(60.0, 60.0),
            1,
            StepLook::recipe(StepShape::Disc, Rgba::RED),
        );
        marks.push(step.clone());
        hist.record(EditOp::Add {
            index: 1,
            annotation: step,
        });

        // Step sits above spotlight even though spotlight covers the whole area.
        assert_eq!(
            edit::hit_test_topmost(&marks, Point2::new(60.0, 60.0)),
            Some(1)
        );
        // Outside step hits spotlight.
        assert_eq!(
            edit::hit_test_topmost(&marks, Point2::new(150.0, 150.0)),
            Some(0)
        );

        // Move step and undo/redo cleanly.
        edit::translate(&mut marks[1], 30.0, 20.0);
        hist.record(EditOp::Move {
            index: 1,
            dx: 30.0,
            dy: 20.0,
        });
        assert!(edit::hit_test(&marks[1], Point2::new(90.0, 80.0)));
        assert!(hist.undo(&mut marks).is_some());
        assert!(edit::hit_test(&marks[1], Point2::new(60.0, 60.0)));
        assert!(hist.redo(&mut marks).is_some());
        assert!(edit::hit_test(&marks[1], Point2::new(90.0, 80.0)));
    }

    #[test]
    fn output_frame_grows_dimensions_as_expected() {
        assert_eq!(OutputFrame::None.framed_size(100, 80), (100, 80));
        assert_eq!(OutputFrame::Border.framed_size(100, 80), (104, 84));
        assert_eq!(OutputFrame::Shadow.framed_size(100, 80), (148, 128));
    }

    #[test]
    fn vertical_stitcher_merges_overlapping_scroll_frames() {
        // Build a synthetic 64x140 tall gradient image, slice into two overlapping
        // 64x100 frames (40 rows overlap), and verify stitch recovers exact 140 height.
        let w = 64usize;
        let full_h = 140usize;
        let mut full = vec![0u8; w * full_h * 4];
        for y in 0..full_h {
            for x in 0..w {
                let idx = (y * w + x) * 4;
                full[idx] = ((y * 3 + x) % 251) as u8;
                full[idx + 1] = ((y * 5 + x * 2) % 241) as u8;
                full[idx + 2] = ((y * 7) % 239) as u8;
                full[idx + 3] = 255;
            }
        }
        let slice = |y0: usize, h: usize| Shot {
            pixels: full[y0 * w * 4..(y0 + h) * w * 4].to_vec(),
            width: w as i32,
            height: h as i32,
        };
        let f1 = slice(0, 100);
        let f2 = slice(40, 100);
        let f2_dup = f2.pixels.clone();
        let stitched = stitch_vertical(&[
            f1,
            f2,
            Shot {
                pixels: f2_dup,
                width: w as i32,
                height: 100,
            },
        ])
        .expect("stitches cleanly");
        assert_eq!(stitched.width, 64);
        assert_eq!(stitched.height, 140);
        assert_eq!(stitched.pixels, full);
    }

    #[test]
    fn sticky_header_scroll_stitch_and_non_ascii_hex_are_safe() {
        // Non-ASCII hex string must return None instead of panicking on UTF-8 slice boundaries.
        assert_eq!(Rgba::from_hex("#ééé"), None);
        assert_eq!(Tool::from_pref("highlight"), Tool::Highlight);
        assert_eq!(Tool::from_pref("marker"), Tool::Marker);
        assert_eq!(Tool::from_pref("highlighter"), Tool::Marker);

        // Pin step hit-test covers both the tip and the raised circular head.
        let pin = Annotation::step(
            Point2::new(100.0, 120.0),
            1,
            StepLook::recipe(StepShape::Pin, Rgba::RED),
        );
        assert!(edit::hit_test(&pin, Point2::new(100.0, 120.0)));
        assert!(edit::hit_test(&pin, Point2::new(100.0, 96.0)));

        // Sticky 32-row header stays identical while body scrolls down 30 rows.
        let w = 64usize;
        let header_h = 32usize;
        let body_h = 110usize;
        let frame_h = 100usize;
        let mut body = vec![0u8; w * body_h * 4];
        for y in 0..body_h {
            for x in 0..w {
                let idx = (y * w + x) * 4;
                body[idx] = ((y * 7 + x * 3) % 251) as u8;
                body[idx + 1] = ((y * 11 + x) % 241) as u8;
                body[idx + 2] = ((y * 13 + x * 5) % 239) as u8;
                body[idx + 3] = 255;
            }
        }
        let make_frame = |scroll: usize| {
            let mut px = vec![0u8; w * frame_h * 4];
            // Constant sticky header in top 32 rows.
            for p in px[..w * header_h * 4].chunks_exact_mut(4) {
                p.copy_from_slice(&[40, 44, 52, 255]);
            }
            let vis_body = frame_h - header_h;
            px[w * header_h * 4..]
                .copy_from_slice(&body[scroll * w * 4..(scroll + vis_body) * w * 4]);
            Shot {
                pixels: px,
                width: w as i32,
                height: frame_h as i32,
            }
        };
        let f1 = make_frame(0);
        let f2 = make_frame(30);
        let stitched = stitch_vertical(&[f1, f2]).expect("stitches despite sticky header");
        assert!(stitched.height > frame_h as i32);
    }
}
