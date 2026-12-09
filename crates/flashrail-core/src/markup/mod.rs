//! Core annotation model, palettes, vector geometry, smoothing, text layout,
//! embedded OFL fonts, and edit history for FlashRail capture markup.

pub mod edge;
pub mod edit;
pub mod fonts;
pub mod freehand;
pub mod history;
pub mod text;

pub mod color {
    use serde::{Deserialize, Serialize};

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
    pub struct Rgba {
        pub r: u8,
        pub g: u8,
        pub b: u8,
        pub a: u8,
    }

    fn blend_channel(from: u8, to: u8, t: f32) -> u8 {
        (from as f32 * (1.0 - t) + to as f32 * t).round() as u8
    }

    impl Rgba {
        pub const RED: Rgba = Rgba::new_opaque(220, 38, 38);
        pub const WHITE: Rgba = Rgba::new_opaque(255, 255, 255);
        pub const BLACK: Rgba = Rgba::new_opaque(0, 0, 0);

        pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
            Rgba { r, g, b, a }
        }

        pub const fn new_opaque(r: u8, g: u8, b: u8) -> Self {
            Rgba::new(r, g, b, u8::MAX)
        }

        pub const fn from_rgb_hex(rgb: u32) -> Self {
            Self::new_opaque((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
        }

        pub fn from_hex(hex: &str) -> Option<Self> {
            let s = hex.trim().strip_prefix('#').unwrap_or(hex.trim());
            if !s.is_ascii() {
                return None;
            }
            match s.len() {
                3 => {
                    let r = u8::from_str_radix(&s[0..1], 16).ok()?;
                    let g = u8::from_str_radix(&s[1..2], 16).ok()?;
                    let b = u8::from_str_radix(&s[2..3], 16).ok()?;
                    Some(Self::new_opaque(r * 17, g * 17, b * 17))
                }
                6 => {
                    let r = u8::from_str_radix(&s[0..2], 16).ok()?;
                    let g = u8::from_str_radix(&s[2..4], 16).ok()?;
                    let b = u8::from_str_radix(&s[4..6], 16).ok()?;
                    Some(Self::new_opaque(r, g, b))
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
            if self.a == u8::MAX {
                format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
            } else {
                format!("#{:02x}{:02x}{:02x}{:02x}", self.r, self.g, self.b, self.a)
            }
        }

        pub fn to_argb(self) -> i32 {
            let packed = (self.a as u32) << 24
                | (self.r as u32) << 16
                | (self.g as u32) << 8
                | self.b as u32;
            packed as i32
        }

        pub fn from_argb(v: i32) -> Self {
            let bits = v as u32;
            let byte = |shift: u32| (bits >> shift) as u8;
            Rgba::new(byte(16), byte(8), byte(0), byte(24))
        }

        pub fn with_alpha(self, alpha: u8) -> Self {
            Rgba { a: alpha, ..self }
        }

        pub fn lerp(self, other: Rgba, t: f32) -> Rgba {
            let share = t.clamp(0.0, 1.0);
            let mix = |from: u8, to: u8| blend_channel(from, to, share);
            Rgba::new(
                mix(self.r, other.r),
                mix(self.g, other.g),
                mix(self.b, other.b),
                mix(self.a, other.a),
            )
        }

        pub fn to_rgba_f32(self) -> [f32; 4] {
            [self.r, self.g, self.b, self.a].map(|c| c as f32 / 255.0)
        }

        pub fn contrast_ink(self) -> Self {
            super::step::contrast(self)
        }
    }

    impl Default for Rgba {
        fn default() -> Self {
            Self::RED
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn argb_packs_alpha_into_the_top_byte() {
            let c = Rgba::new(0x12, 0x34, 0x56, 0x78);
            assert_eq!(c.to_argb(), 0x7812_3456);
            assert_eq!(Rgba::WHITE.to_argb(), -1);
            assert_eq!(Rgba::new(0, 0, 0, 0).to_argb(), 0);
        }

        #[test]
        fn argb_and_hex_round_trip() {
            for c in [
                Rgba::RED,
                Rgba::WHITE,
                Rgba::BLACK,
                Rgba::new(1, 2, 3, 4),
                Rgba::new(200, 0, 255, 128),
            ] {
                assert_eq!(Rgba::from_argb(c.to_argb()), c);
                assert_eq!(Rgba::from_hex(&c.to_hex()), Some(c));
            }
            assert_eq!(Rgba::from_hex("#fff"), Some(Rgba::WHITE));
            assert_eq!(Rgba::from_hex("#ééé"), None);
        }
    }
}

pub mod tool {
    use serde::{Deserialize, Serialize};

    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
    pub enum Tool {
        #[default]
        Pen,
        Line,
        Arrow,
        Rectangle,
        Ellipse,
        Marker,
        Highlight,
        Text,
        Step,
        Pixelate,
        Spotlight,
        Magnify,
        Crop,
    }

    impl Tool {
        pub const ALL: [Tool; 13] = [
            Tool::Pen,
            Tool::Line,
            Tool::Arrow,
            Tool::Rectangle,
            Tool::Ellipse,
            Tool::Marker,
            Tool::Highlight,
            Tool::Text,
            Tool::Step,
            Tool::Pixelate,
            Tool::Spotlight,
            Tool::Magnify,
            Tool::Crop,
        ];

        fn facts(self) -> (&'static str, char, &'static str) {
            match self {
                Tool::Pen => ("Pen", 'p', "Pen (P)"),
                Tool::Line => ("Line", 'l', "Line (L)"),
                Tool::Arrow => ("Arrow", 'a', "Arrow (A)"),
                Tool::Rectangle => ("Rectangle", 'r', "Rectangle (R)"),
                Tool::Ellipse => ("Ellipse", 'e', "Ellipse (E)"),
                Tool::Marker => ("Marker", 'm', "Marker (M)"),
                Tool::Highlight => ("Highlight", 'h', "Highlight text (H)"),
                Tool::Text => ("Text", 't', "Text (T)"),
                Tool::Step => ("Step", 'n', "Numbered step (N)"),
                Tool::Pixelate => ("Pixelate", 'b', "Pixelate / blur (B)"),
                Tool::Spotlight => ("Spotlight", 'f', "Spotlight (F)"),
                Tool::Magnify => ("Magnify", 'z', "Magnify (Z)"),
                Tool::Crop => ("Crop", 'c', "Crop (C)"),
            }
        }

        pub fn shortcut(self) -> char {
            self.facts().1
        }

        pub fn label(self) -> &'static str {
            self.facts().2
        }

        pub fn name(self) -> &'static str {
            self.facts().0
        }

        pub fn can_open_with(self) -> bool {
            self != Tool::Crop
        }

        pub fn from_key(c: char) -> Option<Tool> {
            let wanted = c.to_ascii_lowercase();
            Self::ALL.into_iter().find(|tool| tool.shortcut() == wanted)
        }

        pub fn from_pref(name: &str) -> Tool {
            match name.trim().to_ascii_lowercase().as_str() {
                "pen" | "freehand" => Tool::Pen,
                "line" => Tool::Line,
                "arrow" => Tool::Arrow,
                "box" | "rect" | "rectangle" => Tool::Rectangle,
                "ellipse" | "oval" | "circle" => Tool::Ellipse,
                "marker" | "highlighter" => Tool::Marker,
                "highlight" => Tool::Highlight,
                "text" => Tool::Text,
                "step" | "number" | "numbered" => Tool::Step,
                "pixelate" | "blur" | "hide" | "redact" => Tool::Pixelate,
                "spotlight" => Tool::Spotlight,
                "magnify" | "zoom" => Tool::Magnify,
                "crop" => Tool::Crop,
                _ => Tool::Arrow,
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::collections::HashSet;

        #[test]
        fn keys_and_names_are_unique_and_round_trip() {
            let mut seen_keys = HashSet::new();
            let mut seen_names = HashSet::new();
            for tool in Tool::ALL {
                assert!(seen_keys.insert(tool.shortcut()), "{tool:?} reuses a key");
                assert!(seen_names.insert(tool.name()), "{tool:?} reuses a name");
                assert_eq!(Tool::from_key(tool.shortcut()), Some(tool));
                assert_ne!(tool.shortcut(), 's', "{tool:?} took Select's key");
            }
        }

        #[test]
        fn upper_case_keys_pick_the_same_tool_and_tooltips_show_the_key() {
            for tool in Tool::ALL {
                let upper = tool.shortcut().to_ascii_uppercase();
                assert_eq!(Tool::from_key(upper), Some(tool));
                let marker = format!("({upper})");
                assert!(tool.label().ends_with(&marker), "{}", tool.label());
            }
        }
    }
}

pub mod mark {
    use serde::{Deserialize, Serialize};

    use super::annotation::{Point2, Rect};
    use super::color::Rgba;

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
    pub enum MarkStyle {
        #[default]
        Marker,
        Clean,
        Lower,
        Underline,
        Circle,
        Glow,
    }

    impl MarkStyle {
        pub const ALL: [MarkStyle; 6] = [
            MarkStyle::Marker,
            MarkStyle::Clean,
            MarkStyle::Lower,
            MarkStyle::Underline,
            MarkStyle::Circle,
            MarkStyle::Glow,
        ];

        pub fn label(self) -> &'static str {
            match self {
                MarkStyle::Marker => "Marker",
                MarkStyle::Clean => "Clean",
                MarkStyle::Lower => "Swipe",
                MarkStyle::Underline => "Underline",
                MarkStyle::Circle => "Circle",
                MarkStyle::Glow => "Glow",
            }
        }

        pub fn washes(self) -> bool {
            !matches!(self, MarkStyle::Underline | MarkStyle::Circle)
        }

        pub fn reach(self) -> f32 {
            match self {
                MarkStyle::Marker | MarkStyle::Clean | MarkStyle::Lower => 4.0,
                MarkStyle::Underline => 7.0,
                MarkStyle::Circle => 12.0,
                MarkStyle::Glow => 9.0,
            }
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
    pub struct MarkLook {
        #[serde(default)]
        pub style: MarkStyle,
        pub color: Rgba,
        #[serde(default)]
        pub seed: u32,
    }

    impl Default for MarkLook {
        fn default() -> Self {
            MarkLook {
                style: MarkStyle::Marker,
                color: Rgba::new_opaque(255, 226, 52),
                seed: 0,
            }
        }
    }

    #[derive(Debug, Clone, PartialEq)]
    pub struct Word {
        pub rect: Rect,
        pub line: usize,
    }

    pub fn in_reading_order(mut words: Vec<Word>) -> Vec<Word> {
        words.sort_by(|a, b| {
            (a.rect.y + a.rect.h / 2.0).total_cmp(&(b.rect.y + b.rect.h / 2.0))
        });
        let mut rows: Vec<(f32, f32, Vec<Word>)> = Vec::new();
        for w in words {
            let mid = w.rect.y + w.rect.h / 2.0;
            match rows.last_mut() {
                Some((top, bottom, ws)) if mid >= *top && mid <= *bottom => {
                    *top = top.min(w.rect.y);
                    *bottom = bottom.max(w.rect.y + w.rect.h);
                    ws.push(w);
                }
                _ => rows.push((w.rect.y, w.rect.y + w.rect.h, vec![w])),
            }
        }
        let mut out = Vec::new();
        for (i, (_, _, mut ws)) in rows.into_iter().enumerate() {
            ws.sort_by(|a, b| a.rect.x.total_cmp(&b.rect.x));
            for mut w in ws {
                w.line = i;
                out.push(w);
            }
        }
        out
    }

    fn distance(r: &Rect, p: Point2) -> f32 {
        let dx = (r.x - p.x).max(p.x - (r.x + r.w)).max(0.0);
        let dy = (r.y - p.y).max(p.y - (r.y + r.h)).max(0.0);
        (dx * dx + dy * dy).sqrt()
    }

    pub fn word_at(words: &[Word], p: Point2, reach: f32) -> Option<usize> {
        let score = |w: &Word| {
            let r = &w.rect;
            let dx = (r.x - p.x).max(p.x - (r.x + r.w)).max(0.0);
            let dy = (r.y - p.y).max(p.y - (r.y + r.h)).max(0.0);
            dx + 2.0 * dy
        };
        words
            .iter()
            .enumerate()
            .filter(|(_, w)| distance(&w.rect, p) <= reach)
            .min_by(|a, b| score(a.1).total_cmp(&score(b.1)))
            .map(|(i, _)| i)
    }

    pub fn span(words: &[Word], a: usize, b: usize) -> Vec<Rect> {
        if words.is_empty() {
            return Vec::new();
        }
        let (a, b) = (a.min(b), a.max(b).min(words.len() - 1));
        let mut out: Vec<(usize, Rect)> = Vec::new();
        for w in &words[a..=b] {
            match out.last_mut() {
                Some((line, r)) if *line == w.line => {
                    let x1 = (r.x + r.w).max(w.rect.x + w.rect.w);
                    r.x = r.x.min(w.rect.x);
                    r.w = x1 - r.x;
                }
                _ => out.push((
                    w.line,
                    Rect {
                        x: w.rect.x,
                        y: 0.0,
                        w: w.rect.w,
                        h: 0.0,
                    },
                )),
            }
        }
        for (line, r) in &mut out {
            let (mut y0, mut y1) = (f32::MAX, f32::MIN);
            for w in words.iter().filter(|w| w.line == *line) {
                y0 = y0.min(w.rect.y);
                y1 = y1.max(w.rect.y + w.rect.h);
            }
            r.y = y0;
            r.h = y1 - y0;
        }
        out.into_iter().map(|(_, r)| r).collect()
    }

    pub fn bounds(rects: &[Rect], style: MarkStyle) -> Rect {
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for r in rects {
            x0 = x0.min(r.x);
            y0 = y0.min(r.y);
            x1 = x1.max(r.x + r.w);
            y1 = y1.max(r.y + r.h);
        }
        if rects.is_empty() {
            return Rect {
                x: 0.0,
                y: 0.0,
                w: 0.0,
                h: 0.0,
            };
        }
        let m = style.reach();
        Rect {
            x: x0 - m,
            y: y0 - m,
            w: x1 - x0 + 2.0 * m,
            h: y1 - y0 + 2.0 * m,
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn page() -> Vec<Word> {
            let w = |x: f32, y: f32, ww: f32, line: usize| Word {
                rect: Rect {
                    x,
                    y,
                    w: ww,
                    h: 14.0,
                },
                line,
            };
            in_reading_order(vec![
                w(70.0, 10.0, 40.0, 0),
                w(10.0, 10.0, 50.0, 0),
                w(120.0, 11.0, 30.0, 0),
                w(10.0, 40.0, 30.0, 1),
                w(50.0, 40.0, 60.0, 1),
                w(120.0, 39.0, 45.0, 1),
                w(10.0, 70.0, 80.0, 2),
            ])
        }

        #[test]
        fn words_are_read_by_line_then_left_to_right() {
            let p = page();
            let xs: Vec<(usize, f32)> = p.iter().map(|w| (w.line, w.rect.x)).collect();
            assert_eq!(
                xs,
                vec![
                    (0, 10.0),
                    (0, 70.0),
                    (0, 120.0),
                    (1, 10.0),
                    (1, 50.0),
                    (1, 120.0),
                    (2, 10.0),
                ]
            );
        }

        #[test]
        fn span_builds_one_rect_per_line_either_way_round() {
            let p = page();
            let fwd = span(&p, 1, 4);
            let rev = span(&p, 4, 1);
            assert_eq!(fwd, rev);
            assert_eq!(fwd.len(), 2);
            assert_eq!(fwd[0].x, 70.0);
            assert_eq!(fwd[1].w, 100.0);
        }

        #[test]
        fn word_at_prefers_same_line_between_rows() {
            let p = page();
            let idx = word_at(&p, Point2::new(62.0, 17.0), 15.0);
            assert_eq!(idx, Some(0));
            assert_eq!(word_at(&p, Point2::new(500.0, 500.0), 15.0), None);
        }
    }
}

pub mod step {
    use serde::{Deserialize, Serialize};

    use super::color::Rgba;

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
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
                StepShape::Disc => "Disc",
                StepShape::Ringed => "Ring",
                StepShape::Outlined => "Outline",
                StepShape::Square => "Square",
                StepShape::Halo => "Halo",
                StepShape::Pin => "Pin",
                StepShape::Hollow => "Hollow",
                StepShape::Pill => "Pill",
                StepShape::Terminal => "Terminal",
            }
        }

        pub fn accent_part(self) -> StepPart {
            match self {
                StepShape::Outlined | StepShape::Hollow | StepShape::Terminal => StepPart::Ring,
                _ => StepPart::Body,
            }
        }

        pub fn has_ring(self) -> bool {
            self != StepShape::Disc
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub enum StepPart {
        Body,
        Ring,
        Number,
    }

    impl StepPart {
        pub const ALL: [StepPart; 3] = [StepPart::Body, StepPart::Ring, StepPart::Number];

        pub fn label(self) -> &'static str {
            match self {
                StepPart::Body => "Body",
                StepPart::Ring => "Ring",
                StepPart::Number => "Digits",
            }
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
    pub struct StepLook {
        #[serde(default)]
        pub shape: StepShape,
        pub body: Rgba,
        pub ring: Rgba,
        pub number: Rgba,
        #[serde(default = "yes")]
        pub shadow: bool,
    }

    fn yes() -> bool {
        true
    }

    impl Default for StepLook {
        fn default() -> Self {
            StepLook::recipe(StepShape::Disc, Rgba::RED)
        }
    }

    pub fn contrast(c: Rgba) -> Rgba {
        let l = 0.2126 * c.r as f32 + 0.7152 * c.g as f32 + 0.0722 * c.b as f32;
        if l > 165.0 {
            Rgba::new_opaque(24, 24, 28)
        } else {
            Rgba::WHITE
        }
    }

    impl StepLook {
        pub fn recipe(shape: StepShape, accent: Rgba) -> StepLook {
            let dark = Rgba::new_opaque(11, 9, 12);
            let (body, ring, number) = match shape {
                StepShape::Disc | StepShape::Halo => (accent, accent, contrast(accent)),
                StepShape::Ringed | StepShape::Square | StepShape::Pin | StepShape::Pill => {
                    (accent, Rgba::WHITE, contrast(accent))
                }
                StepShape::Outlined => (
                    Rgba::WHITE,
                    accent,
                    if contrast(accent) == Rgba::WHITE {
                        accent
                    } else {
                        contrast(accent)
                    },
                ),
                StepShape::Hollow => (Rgba::new(0, 0, 0, 150), accent, Rgba::WHITE),
                StepShape::Terminal => (dark, accent, accent),
            };
            StepLook {
                shape,
                body,
                ring,
                number,
                shadow: true,
            }
        }

        pub fn accent(&self) -> Rgba {
            self.part(self.shape.accent_part())
        }

        pub fn with_shape(&self, shape: StepShape) -> StepLook {
            StepLook {
                shadow: self.shadow,
                ..StepLook::recipe(shape, self.accent().with_alpha(0xFF))
            }
        }

        pub fn part(&self, p: StepPart) -> Rgba {
            match p {
                StepPart::Body => self.body,
                StepPart::Ring => self.ring,
                StepPart::Number => self.number,
            }
        }

        pub fn set_part(&mut self, p: StepPart, c: Rgba) {
            match p {
                StepPart::Body => self.body = c,
                StepPart::Ring => self.ring = c,
                StepPart::Number => self.number = c,
            }
        }
    }

    pub const RADIUS: f32 = 15.0;
    pub const RING: f32 = 2.5;
    pub const THICK_RING: f32 = 3.5;
    pub const HALO: f32 = 6.0;
    pub const PIN_RISE: f32 = 25.0;
    pub const TERMINAL_DIGIT_W: i32 = 5;

    const DIGIT_ART: [&str; 10] = [
        ".###. #...# #..## #.#.# ##..# #...# .###.",
        "..#.. .##.. ..#.. ..#.. ..#.. ..#.. .###.",
        ".###. #...# ....# ...#. ..#.. .#... #####",
        "####. ....# ....# .###. ....# ....# ####.",
        "...#. ..##. .#.#. #..#. ##### ...#. ...#.",
        "##### #.... ####. ....# ....# #...# .###.",
        "..##. .#... #.... ####. #...# #...# .###.",
        "##### ....# ...#. ..#.. .#... .#... .#...",
        ".###. #...# #...# .###. #...# #...# .###.",
        ".###. #...# #...# .#### ....# ...#. .##..",
    ];

    const fn decode_digit(picture: &str) -> [u8; 7] {
        let bytes = picture.as_bytes();
        let mut rows = [0u8; 7];
        let mut row = 0;
        while row < 7 {
            let mut col = 0;
            while col < 5 {
                if bytes[row * 6 + col] == b'#' {
                    rows[row] |= 0b1_0000 >> col;
                }
                col += 1;
            }
            row += 1;
        }
        rows
    }

    const fn decode_digits() -> [[u8; 7]; 10] {
        let mut table = [[0u8; 7]; 10];
        let mut i = 0;
        while i < 10 {
            table[i] = decode_digit(DIGIT_ART[i]);
            i += 1;
        }
        table
    }

    pub const TERMINAL_DIGITS: [[u8; 7]; 10] = decode_digits();

    pub fn digit_px(digits: usize, shape: StepShape) -> f32 {
        if shape == StepShape::Pill {
            return 17.0;
        }
        match digits {
            0 | 1 => 17.0,
            2 => 15.0,
            _ => 12.0,
        }
    }

    pub fn pill_half_width(number: u32) -> f32 {
        let words = number.min(999).to_string();
        let (w, _) = super::text::measure(&words, digit_px(words.len(), StepShape::Pill));
        ((w + 1.0) / 2.0 + 9.0).max(RADIUS - 1.0)
    }

    pub fn extent(number: u32, look: &StepLook) -> (f32, f32, f32, f32) {
        let r = RADIUS;
        let round = |half: f32| (-half, -half, half, half);
        match look.shape {
            StepShape::Disc | StepShape::Hollow => round(r),
            StepShape::Ringed => round(r - 1.0 + RING),
            StepShape::Outlined => round(r + 1.0),
            StepShape::Square => round(r - 1.0 + RING),
            StepShape::Halo => round(r + HALO),
            StepShape::Terminal => round(r + 1.0),
            StepShape::Pill => {
                let hw = pill_half_width(number) + RING;
                (-hw, -(r - 1.0 + RING), hw, r - 1.0 + RING)
            }
            StepShape::Pin => {
                let head = r - 1.0 + RING;
                (-head, -PIN_RISE - head, head, RING)
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn the_default_is_a_plain_disc_with_a_shadow_and_readable_digits() {
            let l = StepLook::default();
            assert_eq!(l.shape, StepShape::Disc);
            assert!(l.shadow);
            assert_eq!(l.number, Rgba::WHITE);
            assert_eq!(contrast(Rgba::new_opaque(255, 255, 100)), Rgba::new_opaque(24, 24, 28));
            assert!(TERMINAL_DIGITS[0][0] != 0);
        }
    }
}

pub mod annotation {
    use serde::{Deserialize, Serialize};

    use super::color::Rgba;
    use super::{mark, step, text};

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
                w: (a.x - b.x).abs(),
                h: (a.y - b.y).abs(),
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
        pub thickness: f32,
        pub color: Rgba,
    }

    impl Default for Stroke {
        fn default() -> Self {
            Self {
                thickness: 3.0,
                color: Rgba::RED,
            }
        }
    }

    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
    pub struct ArrowHead;

    impl ArrowHead {
        pub const REACH: f32 = 6.0;
        pub const MIN_REACH: f32 = 12.0;
        pub const SPREAD: f32 = std::f32::consts::PI / 7.0;
        pub const NOTCH: f32 = 0.58;

        pub fn points(from: Point2, to: Point2, thickness: f32) -> [Point2; 4] {
            let size = (thickness * Self::REACH).max(Self::MIN_REACH);
            let angle = (to.y - from.y).atan2(to.x - from.x);
            let barb = |turn: f32| {
                Point2::new(
                    to.x - size * (angle + turn).cos(),
                    to.y - size * (angle + turn).sin(),
                )
            };
            let span = ((to.x - from.x).powi(2) + (to.y - from.y).powi(2)).sqrt();
            let back = (size * Self::NOTCH).min(span);
            let notch = if span > 0.0 {
                Point2::new(
                    to.x - back * (to.x - from.x) / span,
                    to.y - back * (to.y - from.y) / span,
                )
            } else {
                to
            };
            [to, barb(-Self::SPREAD), notch, barb(Self::SPREAD)]
        }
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
        },
        Rectangle {
            stroke: Stroke,
            start: Point2,
            end: Point2,
        },
        Ellipse {
            stroke: Stroke,
            start: Point2,
            end: Point2,
        },
        Marker {
            stroke: Stroke,
            points: Vec<Point2>,
        },
        Text {
            color: Rgba,
            position: Point2,
            text: String,
            font_size: f32,
        },
        TextMark {
            rects: Vec<Rect>,
            look: mark::MarkLook,
        },
        Step {
            center: Point2,
            number: u32,
            look: step::StepLook,
        },
        Pixelate {
            start: Point2,
            end: Point2,
            block_size: u32,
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

    pub const MAGNIFY_MAX_RADIUS: f32 = 400.0;

    pub fn magnify_radius(center: Point2, edge: Point2) -> f32 {
        let (dx, dy) = (edge.x - center.x, edge.y - center.y);
        (dx.powi(2) + dy.powi(2)).sqrt().min(MAGNIFY_MAX_RADIUS)
    }

    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    pub struct Annotation {
        pub kind: AnnotationKind,
        #[serde(default)]
        pub time: Option<(f32, f32)>,
    }

    impl AnnotationKind {
        fn into_mark(self) -> Annotation {
            Annotation {
                kind: self,
                time: None,
            }
        }
    }

    impl Annotation {
        pub fn pen(stroke: Stroke, p: Point2) -> Annotation {
            AnnotationKind::Pen {
                stroke,
                points: vec![p],
            }
            .into_mark()
        }

        pub fn line(stroke: Stroke, a: Point2) -> Annotation {
            AnnotationKind::Line {
                stroke,
                start: a,
                end: a,
            }
            .into_mark()
        }

        pub fn arrow(stroke: Stroke, a: Point2) -> Annotation {
            AnnotationKind::Arrow {
                stroke,
                start: a,
                end: a,
            }
            .into_mark()
        }

        pub fn rectangle(stroke: Stroke, a: Point2) -> Annotation {
            AnnotationKind::Rectangle {
                stroke,
                start: a,
                end: a,
            }
            .into_mark()
        }

        pub fn ellipse(stroke: Stroke, a: Point2) -> Annotation {
            AnnotationKind::Ellipse {
                stroke,
                start: a,
                end: a,
            }
            .into_mark()
        }

        pub fn marker(stroke: Stroke, p: Point2, alpha: u8) -> Annotation {
            let wide = Stroke {
                color: stroke.color.with_alpha(alpha),
                thickness: 6.0 * stroke.thickness,
            };
            AnnotationKind::Marker {
                stroke: wide,
                points: vec![p],
            }
            .into_mark()
        }

        pub fn text(color: Rgba, p: Point2, words: impl Into<String>) -> Annotation {
            Self::text_sized(color, p, words, text::DEFAULT_PX)
        }

        pub fn text_sized(
            color: Rgba,
            p: Point2,
            words: impl Into<String>,
            font_size: f32,
        ) -> Annotation {
            AnnotationKind::Text {
                color,
                position: p,
                text: words.into(),
                font_size: text::clamp_px(font_size),
            }
            .into_mark()
        }

        pub fn text_mark(rects: Vec<Rect>, look: mark::MarkLook) -> Annotation {
            AnnotationKind::TextMark { rects, look }.into_mark()
        }

        pub fn step(color: Rgba, center: Point2, number: u32) -> Annotation {
            let disc = step::StepLook::recipe(step::StepShape::Disc, color);
            Self::step_styled(center, number, disc)
        }

        pub fn step_styled(center: Point2, number: u32, look: step::StepLook) -> Annotation {
            AnnotationKind::Step {
                center,
                number,
                look,
            }
            .into_mark()
        }

        pub fn pixelate(a: Point2) -> Annotation {
            AnnotationKind::Pixelate {
                start: a,
                end: a,
                block_size: 10,
            }
            .into_mark()
        }

        pub fn spotlight(a: Point2) -> Annotation {
            AnnotationKind::Spotlight { start: a, end: a }.into_mark()
        }

        pub fn magnify(stroke: Stroke, center: Point2, zoom: u32) -> Annotation {
            AnnotationKind::Magnify {
                stroke,
                center,
                edge: center,
                zoom: zoom.clamp(2, 4),
            }
            .into_mark()
        }

        pub fn is_degenerate(&self) -> bool {
            match &self.kind {
                AnnotationKind::Spotlight { start, end } => {
                    let r = Rect::from_corners(*start, *end);
                    r.w < 4.0 || r.h < 4.0
                }
                AnnotationKind::Magnify { center, edge, .. } => {
                    magnify_radius(*center, *edge) < 8.0
                }
                _ => false,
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
                | K::Pixelate { end, .. }
                | K::Spotlight { end, .. }
                | K::Magnify { edge: end, .. } => *end = p,
                K::Text { .. } | K::Step { .. } | K::TextMark { .. } => {}
            }
        }
    }

    #[derive(Debug, Clone)]
    pub struct ColorPalette {
        pub name: &'static str,
        pub colors: [Rgba; 16],
    }

    const fn rgb(hex: u32) -> Rgba {
        Rgba::new_opaque((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
    }

    const fn tint(hex: u32) -> Rgba {
        Rgba::new((hex >> 16) as u8, (hex >> 8) as u8, hex as u8, 170)
    }

    pub struct Palettes;

    impl Palettes {
        pub const ALL: [ColorPalette; 4] = [
            ColorPalette {
                name: "Vivid",
                colors: [
                    rgb(0xDC2626),
                    rgb(0xFF6400),
                    rgb(0xFFB400),
                    rgb(0xFFE600),
                    rgb(0x82DC00),
                    rgb(0x00B450),
                    rgb(0x00C8C8),
                    rgb(0x00B4F0),
                    rgb(0x0064FF),
                    rgb(0x5050DC),
                    rgb(0xA03CF0),
                    rgb(0xF03CDC),
                    rgb(0xFF64C8),
                    rgb(0xFF5050),
                    rgb(0xFFFFFF),
                    rgb(0x000000),
                ],
            },
            ColorPalette {
                name: "Highlighter",
                colors: [
                    tint(0xFFEB00),
                    tint(0x64FF64),
                    tint(0xFF64C8),
                    tint(0x64E6FF),
                    tint(0xFF9600),
                    tint(0xC864FF),
                    tint(0x32DC32),
                    tint(0x6496FF),
                    tint(0xFF5050),
                    tint(0xF03CDC),
                    tint(0x00C8C8),
                    tint(0xFFB464),
                    tint(0xB4FF64),
                    tint(0x6464FF),
                    tint(0xE6E6E6),
                    tint(0x505050),
                ],
            },
            ColorPalette {
                name: "Pastel",
                colors: [
                    rgb(0xFFC8C8),
                    rgb(0xFFDCB4),
                    rgb(0xFFEBB4),
                    rgb(0xFFF5C8),
                    rgb(0xE6FFC8),
                    rgb(0xC8FFDC),
                    rgb(0xC8F5F5),
                    rgb(0xC8E6FF),
                    rgb(0xC8D7FF),
                    rgb(0xDCC8FF),
                    rgb(0xF0C8FF),
                    rgb(0xFFC8EB),
                    rgb(0xFFD7D7),
                    rgb(0xF0F0F0),
                    rgb(0xC8C8D2),
                    rgb(0x64646E),
                ],
            },
            ColorPalette {
                name: "Pro",
                colors: [
                    rgb(0xDC2626),
                    rgb(0x1E64DC),
                    rgb(0x1EA03C),
                    rgb(0xF07800),
                    rgb(0x8A2BE2),
                    rgb(0xDCB400),
                    rgb(0x00A0C8),
                    rgb(0xC83C82),
                    rgb(0x641E1E),
                    rgb(0x1E1E64),
                    rgb(0x1E501E),
                    rgb(0x643C00),
                    rgb(0x000000),
                    rgb(0x505050),
                    rgb(0xC8C8C8),
                    rgb(0xFFFFFF),
                ],
            },
        ];

        pub fn get(index: usize) -> &'static ColorPalette {
            let last = Self::ALL.len() - 1;
            &Self::ALL[index.min(last)]
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn corners_given_either_way_round_make_the_same_rect() {
            let (a, b) = (Point2::new(50.0, 80.0), Point2::new(10.0, 20.0));
            let expected = Rect {
                x: 10.0,
                y: 20.0,
                w: 40.0,
                h: 60.0,
            };
            assert_eq!(Rect::from_corners(a, b), expected);
            assert_eq!(Rect::from_corners(b, a), expected);
        }

        #[test]
        fn palettes_have_four_sixteen_swatch_sets_and_swept_arrow_head() {
            assert_eq!(Palettes::ALL.len(), 4);
            for p in &Palettes::ALL {
                assert_eq!(p.colors.len(), 16);
            }
            let head = ArrowHead::points(Point2::new(0.0, 0.0), Point2::new(100.0, 0.0), 4.0);
            assert_eq!(head[0], Point2::new(100.0, 0.0));
            assert!(head[2].x < 100.0 && head[2].x > head[1].x);
        }
    }
}

pub use annotation::*;
pub use color::Rgba;
pub use edge::{hit_test_edge, hit_test_edge_scaled, CursorHint, Edge};
pub use history::{EditOp, History};
pub use mark::{MarkLook, MarkStyle, Word};
pub use step::{StepLook, StepPart, StepShape, TERMINAL_DIGITS};
pub use tool::Tool;

pub use crate::frame::{
    OutputFrame, BORDER as FRAME_BORDER_PX, MARGIN as FRAME_SHADOW_MARGIN_PX,
};
use crate::capture::Shot;
use serde::{Deserialize, Serialize};

pub const STEP_BASE_RADIUS: f32 = step::RADIUS;

pub fn output_frame_label(frame: OutputFrame) -> &'static str {
    match frame {
        OutputFrame::None => "Plain",
        OutputFrame::Border => "Border",
        OutputFrame::Shadow => "Shadow",
    }
}

pub fn output_frame_size(frame: OutputFrame, w: u32, h: u32) -> (u32, u32) {
    let grow = match frame {
        OutputFrame::None => 0,
        OutputFrame::Border => FRAME_BORDER_PX * 2,
        OutputFrame::Shadow => FRAME_SHADOW_MARGIN_PX * 2,
    };
    (w.saturating_add(grow), h.saturating_add(grow))
}

pub fn output_frame_margin(frame: OutputFrame) -> f32 {
    match frame {
        OutputFrame::None => 0.0,
        OutputFrame::Border => FRAME_BORDER_PX as f32,
        OutputFrame::Shadow => FRAME_SHADOW_MARGIN_PX as f32,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EditableMarkup {
    pub base_png: Vec<u8>,
    pub annotations: Vec<Annotation>,
    pub frame: OutputFrame,
    pub crop: Option<(i32, i32, i32, i32)>,
}

pub const MAX_STITCH_HEIGHT: i32 = 16_384;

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
    let mut samples: u64 = 0;
    for r in 0..rows {
        let a_row = &a[r * row_bytes..];
        let b_row = &b[r * row_bytes..];
        let mut x = x_start;
        while x < x_end {
            let off = x * 4;
            sum += (a_row[off] as i32 - b_row[off] as i32).unsigned_abs() as u64;
            sum += (a_row[off + 1] as i32 - b_row[off + 1] as i32).unsigned_abs() as u64;
            sum += (a_row[off + 2] as i32 - b_row[off + 2] as i32).unsigned_abs() as u64;
            samples += 3;
            x += x_step;
        }
    }
    if samples == 0 {
        f32::INFINITY
    } else {
        sum as f32 / samples as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_frame_grows_dimensions_as_expected() {
        assert_eq!(output_frame_size(OutputFrame::None, 100, 80), (100, 80));
        assert_eq!(output_frame_size(OutputFrame::Border, 100, 80), (104, 84));
        assert_eq!(output_frame_size(OutputFrame::Shadow, 100, 80), (148, 128));
    }

    #[test]
    fn vertical_stitcher_merges_overlapping_scroll_frames() {
        let w = 64i32;
        let row_color = |row: usize| -> [u8; 4] {
            [
                ((row * 7) % 250) as u8,
                ((row * 13 + 30) % 250) as u8,
                ((row * 29 + 70) % 250) as u8,
                255,
            ]
        };
        let make_frame = |start_row: usize, h: usize| -> Shot {
            let mut pixels = Vec::with_capacity(w as usize * h * 4);
            for y in 0..h {
                let c = row_color(start_row + y);
                for _ in 0..w {
                    pixels.extend_from_slice(&c);
                }
            }
            Shot {
                pixels,
                width: w,
                height: h as i32,
            }
        };

        let f1 = make_frame(0, 120);
        let f2 = make_frame(70, 120);
        let stitched = stitch_vertical(&[f1, f2]).expect("stitches");
        assert_eq!(stitched.width, w);
        assert_eq!(stitched.height, 190);
    }
}
