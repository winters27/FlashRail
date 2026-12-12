//! Clean streaming-safe Markdown block parser and GPUI renderer for AI Chat.
//!
//! Supports headings (`#`..`####`), horizontal rules (`---`), paragraphs with
//! native GPUI `StyledText` inline `**bold**`, `*italic*`, `` `inline code` ``,
//! and `[links](url)` (zero doubled spaces and natural line wrapping),
//! unordered/ordered lists, blockquotes, and fenced code blocks (including
//! unclosed fences while a response is still streaming) with a language badge
//! and interactive Copy button.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

use gpui_kit::{
    div, hsla, prelude::*, px, rgb, AnyElement, App, Bounds, Context, CursorStyle, DispatchPhase,
    Element, ElementId, FontStyle, FontWeight, GlobalElementId, HighlightStyle, Hitbox,
    HitboxBehavior, Hsla, InspectorElementId, InteractiveText, IntoElement, LayoutId, MouseButton,
    MouseDownEvent, MouseUpEvent, Pixels, Render, SharedString, StyledText, TextLayout,
    UnderlineStyle, Window,
};

use crate::ui::guard::guard;
use crate::ui::settings::tokens::SettingsTokens;

pub type LinkOpener = Rc<dyn Fn(String, &mut Window, &mut App)>;

/// One parsed Markdown block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MdBlock {
    Heading {
        level: u8,
        text: String,
    },
    Paragraph(String),
    BulletList(Vec<String>),
    OrderedList(Vec<(String, String)>),
    Quote(String),
    Rule,
    Table {
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
    },
    CodeBlock {
        lang: String,
        code: String,
    },
}

fn is_horizontal_rule(trimmed: &str) -> bool {
    if trimmed.len() < 3 {
        return false;
    }
    let mut marker: Option<char> = None;
    let mut count = 0usize;
    for c in trimmed.chars() {
        if c == ' ' {
            continue;
        }
        if matches!(c, '-' | '*' | '_') {
            match marker {
                None => {
                    marker = Some(c);
                    count = 1;
                }
                Some(m) if m == c => count += 1,
                Some(_) => return false,
            }
        } else {
            return false;
        }
    }
    count >= 3
}

/// Parses Markdown text into structured blocks, handling unclosed code fences
/// cleanly while streaming.
pub fn parse_blocks(input: &str) -> Vec<MdBlock> {
    let mut blocks = Vec::new();
    let lines: Vec<&str> = input.lines().collect();
    let mut i = 0;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();

        if trimmed.is_empty() {
            i += 1;
            continue;
        }

        // Fenced code block (```lang ... ```).
        if let Some(rest) = trimmed.strip_prefix("```") {
            let lang = rest.trim().to_string();
            i += 1;
            let mut code_lines = Vec::new();
            while i < lines.len() {
                if lines[i].trim().starts_with("```") {
                    i += 1;
                    break;
                }
                code_lines.push(lines[i]);
                i += 1;
            }
            blocks.push(MdBlock::CodeBlock {
                lang,
                code: code_lines.join("\n"),
            });
            continue;
        }

        // Horizontal rule (---, ***, ___).
        if is_horizontal_rule(trimmed) {
            blocks.push(MdBlock::Rule);
            i += 1;
            continue;
        }

        // Heading (# .. ####).
        if trimmed.starts_with('#') {
            let hashes = trimmed.chars().take_while(|c| *c == '#').count();
            if hashes <= 4 && trimmed.as_bytes().get(hashes) == Some(&b' ') {
                let text = trimmed[hashes + 1..].trim().to_string();
                blocks.push(MdBlock::Heading {
                    level: hashes as u8,
                    text,
                });
                i += 1;
                continue;
            }
        }

        // Blockquote (> ...).
        if trimmed.starts_with("> ") || trimmed == ">" {
            let mut quote_lines = Vec::new();
            while i < lines.len() {
                let t = lines[i].trim();
                if let Some(rest) = t.strip_prefix("> ") {
                    quote_lines.push(rest);
                    i += 1;
                } else if t == ">" {
                    quote_lines.push("");
                    i += 1;
                } else {
                    break;
                }
            }
            blocks.push(MdBlock::Quote(quote_lines.join("\n")));
            continue;
        }

        // Unordered bullet list (- or *).
        if trimmed.starts_with("- ") || trimmed.starts_with("* ") {
            let mut items = Vec::new();
            while i < lines.len() {
                let t = lines[i].trim();
                if let Some(rest) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")) {
                    items.push(rest.to_string());
                    i += 1;
                } else {
                    break;
                }
            }
            blocks.push(MdBlock::BulletList(items));
            continue;
        }

        if let Some(table) = try_parse_table(&lines, i) {
            let (headers, rows, next_i) = table;
            blocks.push(MdBlock::Table { headers, rows });
            i = next_i;
            continue;
        }

        // Ordered list (1. ...).
        if let Some((num, rest)) = parse_ordered_item(trimmed) {
            let mut items = vec![(num, rest)];
            i += 1;
            while i < lines.len() {
                if let Some((n, r)) = parse_ordered_item(lines[i].trim()) {
                    items.push((n, r));
                    i += 1;
                } else {
                    break;
                }
            }
            blocks.push(MdBlock::OrderedList(items));
            continue;
        }

        // Paragraph: collect contiguous normal lines.
        let mut para = vec![trimmed];
        i += 1;
        while i < lines.len() {
            let t = lines[i].trim();
            if t.is_empty()
                || t.starts_with("```")
                || is_horizontal_rule(t)
                || t.starts_with("# ")
                || t.starts_with("## ")
                || t.starts_with("### ")
                || t.starts_with("#### ")
                || t.starts_with("- ")
                || t.starts_with("* ")
                || t.starts_with("> ")
                || parse_ordered_item(t).is_some()
                || (i + 1 < lines.len()
                    && split_table_row(t).is_some()
                    && is_table_separator(lines[i + 1].trim()))
            {
                break;
            }
            para.push(t);
            i += 1;
        }
        blocks.push(MdBlock::Paragraph(para.join(" ")));
    }

    blocks
}

fn parse_ordered_item(trimmed: &str) -> Option<(String, String)> {
    let digits_end = trimmed.find(|c: char| !c.is_ascii_digit())?;
    if digits_end == 0 {
        return None;
    }
    let rest = trimmed[digits_end..].strip_prefix(". ")?;
    Some((trimmed[..digits_end].to_string(), rest.to_string()))
}

fn split_table_row(line: &str) -> Option<Vec<String>> {
    let trimmed = line.trim();
    if !trimmed.contains('|') {
        return None;
    }
    let inner = trimmed.trim_start_matches('|').trim_end_matches('|');
    let cells: Vec<String> = inner.split('|').map(|s| s.trim().to_string()).collect();
    if cells.len() < 2 {
        return None;
    }
    Some(cells)
}

fn is_table_separator(line: &str) -> bool {
    let Some(cells) = split_table_row(line) else {
        return false;
    };
    cells.iter().all(|c| {
        let s = c.trim();
        !s.is_empty() && s.chars().all(|ch| matches!(ch, '-' | ':' | ' ')) && s.contains('-')
    })
}

fn try_parse_table(lines: &[&str], start: usize) -> Option<(Vec<String>, Vec<Vec<String>>, usize)> {
    let headers = split_table_row(lines.get(start)?)?;
    if !is_table_separator(lines.get(start + 1)?) {
        return None;
    }
    let mut rows = Vec::new();
    let mut i = start + 2;
    while i < lines.len() {
        let Some(row) = split_table_row(lines[i]) else {
            break;
        };
        rows.push(row);
        i += 1;
    }
    Some((headers, rows, i))
}

/// Parsed inline Markdown segment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InlineSpan {
    Plain(String),
    Bold(String),
    Italic(String),
    Code(String),
    Link { label: String, url: String },
    BoldLink { label: String, url: String },
    ItalicLink { label: String, url: String },
}

pub fn parse_inline(text: &str) -> Vec<InlineSpan> {
    let mut out = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    let mut buf = String::new();

    let flush = |buf: &mut String, out: &mut Vec<InlineSpan>| {
        if !buf.is_empty() {
            out.push(InlineSpan::Plain(std::mem::take(buf)));
        }
    };

    while i < chars.len() {
        if chars[i] == '`' {
            if let Some(end) = chars[i + 1..].iter().position(|c| *c == '`') {
                flush(&mut buf, &mut out);
                let code: String = chars[i + 1..i + 1 + end].iter().collect();
                out.push(InlineSpan::Code(code));
                i = i + 2 + end;
                continue;
            }
        }
        if i + 1 < chars.len() && chars[i] == '*' && chars[i + 1] == '*' {
            if let Some(end) = find_double_star(&chars[i + 2..]) {
                if end > 0 {
                    flush(&mut buf, &mut out);
                    let inner = &chars[i + 2..i + 2 + end];
                    if inner.first() == Some(&'[') {
                        if let Some((label, url, next)) = parse_link(inner, 0) {
                            if next == inner.len() {
                                out.push(InlineSpan::BoldLink { label, url });
                                i = i + 4 + end;
                                continue;
                            }
                        }
                    }
                    let bold: String = inner.iter().collect();
                    out.push(InlineSpan::Bold(bold));
                    i = i + 4 + end;
                    continue;
                }
            }
        }
        if chars[i] == '*'
            && i + 1 < chars.len()
            && !chars[i + 1].is_whitespace()
            && chars[i + 1] != '*'
        {
            if let Some(end) = find_single_star(&chars[i + 1..]) {
                if end > 0 && !chars[i + end].is_whitespace() {
                    flush(&mut buf, &mut out);
                    let inner = &chars[i + 1..i + 1 + end];
                    if inner.first() == Some(&'[') {
                        if let Some((label, url, next)) = parse_link(inner, 0) {
                            if next == inner.len() {
                                out.push(InlineSpan::ItalicLink { label, url });
                                i = i + 2 + end;
                                continue;
                            }
                        }
                    }
                    let italic: String = inner.iter().collect();
                    out.push(InlineSpan::Italic(italic));
                    i = i + 2 + end;
                    continue;
                }
            }
        }
        if chars[i] == '_' {
            if let Some((strong, inner, next_i)) = underscore_run(&chars, i) {
                flush(&mut buf, &mut out);
                out.push(if strong {
                    InlineSpan::Bold(inner)
                } else {
                    InlineSpan::Italic(inner)
                });
                i = next_i;
                continue;
            }
        }
        if chars[i] == '!' && chars.get(i + 1) == Some(&'[') {
            if let Some((alt, _url, next_i)) = parse_link(&chars, i + 1) {
                flush(&mut buf, &mut out);
                if !alt.is_empty() {
                    out.push(InlineSpan::Italic(alt));
                }
                i = next_i;
                continue;
            }
        }
        if chars[i] == '[' {
            if let Some((label, url, next_i)) = parse_link(&chars, i) {
                flush(&mut buf, &mut out);
                out.push(InlineSpan::Link { label, url });
                i = next_i;
                continue;
            }
        }
        buf.push(chars[i]);
        i += 1;
    }
    flush(&mut buf, &mut out);
    out
}

/// `_italic_` or `__bold__` starting at `at`, as Markdown reads them: only at a word's edge, so
/// `snake_case_name` stays as it is. Gives whether it is bold, the text inside, and where
/// reading continues.
fn underscore_run(chars: &[char], at: usize) -> Option<(bool, String, usize)> {
    let word = |c: Option<&char>| c.is_some_and(|c| c.is_alphanumeric());
    if at > 0 && word(chars.get(at - 1)) {
        return None;
    }
    let strong = chars.get(at + 1) == Some(&'_');
    let mark = if strong { 2 } else { 1 };
    let start = at + mark;
    if chars.get(start).is_none_or(|c| c.is_whitespace() || *c == '_') {
        return None;
    }
    let mut end = start + 1;
    while end + mark <= chars.len() {
        let closes = chars[end..end + mark].iter().all(|c| *c == '_')
            && !chars[end - 1].is_whitespace()
            && chars.get(end + mark) != Some(&'_')
            && !word(chars.get(end + mark));
        if closes {
            return Some((strong, chars[start..end].iter().collect(), end + mark));
        }
        end += 1;
    }
    None
}

/// A picture in Markdown, written `![alt](src)` or as an HTML `<img>` tag. A size comes from the
/// tag's `width` and `height`, or from Raycast's `raycast-width` and `raycast-height` on the URL.
#[derive(Debug, Clone, PartialEq)]
pub struct MdImage {
    pub src: String,
    pub alt: String,
    pub width: Option<f32>,
    pub height: Option<f32>,
}

/// One run of a paragraph: text, or a picture standing in it.
#[derive(Debug, Clone, PartialEq)]
pub enum MdPiece {
    Text(String),
    Image(MdImage),
}

/// The pictures in `text`, in order with the text around them. Text that is only spaces between
/// two pictures is left out.
pub fn split_images(text: &str) -> Vec<MdPiece> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some((before, image, after)) = next_image(rest) {
        if !before.trim().is_empty() {
            out.push(MdPiece::Text(before.trim().to_string()));
        }
        out.push(MdPiece::Image(image));
        rest = after;
    }
    if !rest.trim().is_empty() {
        out.push(MdPiece::Text(rest.trim().to_string()));
    }
    out
}

fn next_image(text: &str) -> Option<(&str, MdImage, &str)> {
    let lower = text.to_ascii_lowercase();
    let mut from = 0;
    loop {
        let markdown = text[from..].find("![").map(|at| at + from);
        let tag = lower[from..].find("<img").map(|at| at + from);
        let at = match (markdown, tag) {
            (Some(m), Some(t)) => m.min(t),
            (Some(m), None) => m,
            (None, Some(t)) => t,
            (None, None) => return None,
        };
        let found = if tag == Some(at) {
            image_tag(&text[at..])
        } else {
            markdown_image(&text[at..])
        };
        if let Some((image, used)) = found {
            return Some((&text[..at], image, &text[at + used..]));
        }
        from = at + 1;
    }
}

fn markdown_image(text: &str) -> Option<(MdImage, usize)> {
    let close = text.find("](")?;
    let alt = text[2..close].to_string();
    let open = close + 2;
    let end = text[open..].find(')')? + open;
    let target = text[open..end].trim();
    let src = target
        .split_whitespace()
        .next()?
        .trim_start_matches('<')
        .trim_end_matches('>')
        .to_string();
    let (width, height) = raycast_size(&src);
    Some((
        MdImage {
            src,
            alt,
            width,
            height,
        },
        end + 1,
    ))
}

fn image_tag(text: &str) -> Option<(MdImage, usize)> {
    if text
        .as_bytes()
        .get(4)
        .is_some_and(|b| !b.is_ascii_whitespace() && *b != b'/' && *b != b'>')
    {
        return None;
    }
    let end = text.find('>')?;
    let attrs = tag_attributes(&text[4..end]);
    let attr = |name: &str| {
        attrs
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.clone())
    };
    let src = attr("src").filter(|src| !src.is_empty())?;
    let length = |name: &str| {
        attr(name)
            .and_then(|value| value.trim().trim_end_matches("px").parse::<f32>().ok())
            .filter(|value| value.is_finite() && *value > 0.0)
    };
    let (hint_width, hint_height) = raycast_size(&src);
    Some((
        MdImage {
            alt: attr("alt").unwrap_or_default(),
            width: length("width").or(hint_width),
            height: length("height").or(hint_height),
            src,
        },
        end + 1,
    ))
}

fn tag_attributes(inside: &str) -> Vec<(String, String)> {
    let chars: Vec<char> = inside.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        while i < chars.len() && (chars[i].is_whitespace() || chars[i] == '/') {
            i += 1;
        }
        let name_start = i;
        while i < chars.len() && !chars[i].is_whitespace() && chars[i] != '=' && chars[i] != '/' {
            i += 1;
        }
        let name: String = chars[name_start..i].iter().collect();
        if name.is_empty() {
            break;
        }
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        let mut value = String::new();
        if chars.get(i) == Some(&'=') {
            i += 1;
            while i < chars.len() && chars[i].is_whitespace() {
                i += 1;
            }
            match chars.get(i) {
                Some(&quote) if quote == '"' || quote == '\'' => {
                    i += 1;
                    while i < chars.len() && chars[i] != quote {
                        value.push(chars[i]);
                        i += 1;
                    }
                    i += 1;
                }
                _ => {
                    while i < chars.len() && !chars[i].is_whitespace() {
                        value.push(chars[i]);
                        i += 1;
                    }
                }
            }
        }
        out.push((name, value));
    }
    out
}

fn raycast_size(src: &str) -> (Option<f32>, Option<f32>) {
    let Some((_, query)) = src.split_once('?') else {
        return (None, None);
    };
    let read = |name: &str| {
        query
            .split(['&', '#'])
            .filter_map(|pair| pair.split_once('='))
            .find(|(key, _)| *key == name)
            .and_then(|(_, value)| value.parse::<f32>().ok())
            .filter(|value| value.is_finite() && *value > 0.0)
    };
    (read("raycast-width"), read("raycast-height"))
}

fn find_double_star(slice: &[char]) -> Option<usize> {
    let mut i = 0;
    while i + 1 < slice.len() {
        if slice[i] == '*' && slice[i + 1] == '*' {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn find_single_star(slice: &[char]) -> Option<usize> {
    let mut i = 0;
    while i < slice.len() {
        if slice[i] == '*' && slice.get(i + 1) != Some(&'*') {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn parse_link(chars: &[char], start: usize) -> Option<(String, String, usize)> {
    let close_bracket = chars[start + 1..].iter().position(|c| *c == ']')?;
    let after_bracket = start + 2 + close_bracket;
    if chars.get(after_bracket) != Some(&'(') {
        return None;
    }
    let mut depth = 0usize;
    let mut close_paren = None;
    for (offset, &ch) in chars[after_bracket + 1..].iter().enumerate() {
        match ch {
            '(' => depth += 1,
            ')' => {
                if depth == 0 {
                    close_paren = Some(offset);
                    break;
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    let close_paren = close_paren?;
    let label: String = chars[start + 1..start + 1 + close_bracket].iter().collect();
    let raw_target: String = chars[after_bracket + 1..after_bracket + 1 + close_paren]
        .iter()
        .collect();
    let trimmed = raw_target.trim();
    let url = if let Some(inner) = trimmed
        .strip_prefix('<')
        .and_then(|s| s.split_once('>').map(|(u, _)| u))
    {
        inner.trim().to_string()
    } else {
        trimmed
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_string()
    };
    if label.is_empty() || url.is_empty() {
        return None;
    }
    Some((label, url, after_bracket + 2 + close_paren))
}

/// Renders inline Markdown spans using GPUI native [`StyledText`] so lines wrap
/// naturally with zero doubled spaces or misaligned flex fragments.
pub fn render_inline(
    text: &str,
    tokens: &SettingsTokens,
    mono_font: &SharedString,
) -> AnyElement {
    render_inline_styled(
        None,
        text,
        tokens,
        mono_font,
        tokens.text_primary,
        13.5,
        21.5,
        None,
        None,
    )
}

pub fn render_inline_interactive(
    id: impl Into<ElementId>,
    text: &str,
    tokens: &SettingsTokens,
    mono_font: &SharedString,
    on_link: Option<LinkOpener>,
) -> AnyElement {
    render_inline_styled(
        Some(id.into()),
        text,
        tokens,
        mono_font,
        tokens.text_primary,
        13.5,
        21.5,
        None,
        on_link,
    )
}

pub fn render_inline_muted(
    text: &str,
    tokens: &SettingsTokens,
    mono_font: &SharedString,
) -> AnyElement {
    render_inline_styled(
        None,
        text,
        tokens,
        mono_font,
        tokens.text_secondary,
        13.0,
        20.0,
        None,
        None,
    )
}

pub fn render_heading_interactive(
    id: impl Into<ElementId>,
    text: &str,
    font_size: f32,
    tokens: &SettingsTokens,
    mono_font: &SharedString,
    on_link: Option<LinkOpener>,
) -> AnyElement {
    render_inline_styled(
        Some(id.into()),
        text,
        tokens,
        mono_font,
        tokens.text_primary,
        font_size,
        (font_size * 1.35).round(),
        Some(FontWeight::SEMIBOLD),
        on_link,
    )
}

pub fn render_inline_muted_interactive(
    id: impl Into<ElementId>,
    text: &str,
    tokens: &SettingsTokens,
    mono_font: &SharedString,
    on_link: Option<LinkOpener>,
) -> AnyElement {
    render_inline_styled(
        Some(id.into()),
        text,
        tokens,
        mono_font,
        tokens.text_secondary,
        13.0,
        20.0,
        None,
        on_link,
    )
}

pub fn extract_safe_links(text: &str) -> Vec<(Range<usize>, String)> {
    let mut plain = String::with_capacity(text.len());
    let mut links = Vec::new();
    for span in parse_inline(text) {
        match span {
            InlineSpan::Plain(s) | InlineSpan::Bold(s) | InlineSpan::Italic(s) => {
                plain.push_str(&s);
            }
            InlineSpan::Code(s) => {
                plain.push('\u{202f}');
                plain.push_str(&s);
                plain.push('\u{202f}');
            }
            InlineSpan::Link { label, url }
            | InlineSpan::BoldLink { label, url }
            | InlineSpan::ItalicLink { label, url } => {
                let start = plain.len();
                plain.push_str(&label);
                let end = plain.len();
                if let Ok(safe) = flashrail_core::reach::url(&url) {
                    links.push((start..end, safe));
                }
            }
        }
    }
    links
}

struct LinkTooltipView {
    url: SharedString,
    light: bool,
}

impl Render for LinkTooltipView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        guard("render markdown link tooltip", || {
            let (bg, border, fg): (Hsla, Hsla, Hsla) = if self.light {
                (
                    rgb(0xfafafa).into(),
                    hsla(0.0, 0.0, 0.0, 0.14),
                    rgb(0x18181b).into(),
                )
            } else {
                (
                    rgb(0x232329).into(),
                    hsla(0.0, 0.0, 1.0, 0.14),
                    rgb(0xe4e4e7).into(),
                )
            };
            div()
                .max_w(px(360.0))
                .px(px(8.0))
                .py(px(4.0))
                .rounded(px(6.0))
                .bg(bg)
                .border_1()
                .border_color(border)
                .text_size(px(11.0))
                .text_color(fg)
                .truncate()
                .child(self.url.clone())
        })
    }
}

struct LinkClickSurface {
    id: ElementId,
    child: AnyElement,
    text_layout: TextLayout,
    link_ranges: Vec<Range<usize>>,
    link_urls: Vec<String>,
    opener: LinkOpener,
}

impl IntoElement for LinkClickSurface {
    type Element = Self;
    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for LinkClickSurface {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _state: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.child.prepaint(window, cx);
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _state: &mut Self::RequestLayoutState,
        hitbox: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(global_id) = id else {
            self.child.paint(window, cx);
            return;
        };
        let mouse_pos = window.mouse_position();
        if hitbox.is_hovered(window) {
            if let Ok(ix) = self.text_layout.index_for_position(mouse_pos) {
                if self.link_ranges.iter().any(|r| r.contains(&ix)) {
                    window.set_cursor_style(CursorStyle::PointingHand, hitbox);
                }
            }
        }
        window.with_element_state::<Rc<Cell<Option<usize>>>, _>(global_id, |slot, window| {
            let down_slot = slot.unwrap_or_default();
            let layout_down = self.text_layout.clone();
            let hitbox_down = hitbox.clone();
            let ranges_down = self.link_ranges.clone();
            let slot_down = down_slot.clone();
            window.on_mouse_event(move |ev: &MouseDownEvent, phase, window, _| {
                if phase == DispatchPhase::Bubble
                    && ev.button == MouseButton::Left
                    && hitbox_down.is_hovered(window)
                {
                    if let Ok(ix) = layout_down.index_for_position(ev.position) {
                        if ranges_down.iter().any(|r| r.contains(&ix)) {
                            slot_down.set(Some(ix));
                        } else {
                            slot_down.set(None);
                        }
                    }
                }
            });

            let layout_up = self.text_layout.clone();
            let hitbox_up = hitbox.clone();
            let ranges_up = self.link_ranges.clone();
            let urls_up = self.link_urls.clone();
            let opener = self.opener.clone();
            let slot_up = down_slot.clone();
            window.on_mouse_event(move |ev: &MouseUpEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble && ev.button == MouseButton::Left {
                    if let Some(down_ix) = slot_up.take() {
                        if hitbox_up.is_hovered(window) {
                            if let Ok(up_ix) = layout_up.index_for_position(ev.position) {
                                for (idx, range) in ranges_up.iter().enumerate() {
                                    if range.contains(&down_ix) && range.contains(&up_ix) {
                                        if let Some(url) = urls_up.get(idx).cloned() {
                                            guard("click markdown link", || {
                                                opener(url, window, cx);
                                            });
                                        }
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
            });

            self.child.paint(window, cx);
            ((), down_slot)
        });
    }
}

fn render_inline_styled(
    id: Option<ElementId>,
    text: &str,
    tokens: &SettingsTokens,
    _mono_font: &SharedString,
    base_color: gpui_kit::Hsla,
    font_size: f32,
    line_h: f32,
    base_weight: Option<FontWeight>,
    on_link: Option<LinkOpener>,
) -> AnyElement {
    let spans = parse_inline(text);
    let mut plain = String::with_capacity(text.len());
    let mut highlights: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    let mut link_ranges: Vec<Range<usize>> = Vec::new();
    let mut link_urls: Vec<String> = Vec::new();
    let code_bg = if tokens.light {
        gpui_kit::hsla(0.0, 0.0, 0.0, 0.06)
    } else {
        gpui_kit::hsla(0.0, 0.0, 1.0, 0.08)
    };
    let link_color: Hsla = if tokens.light {
        rgb(0x1e40af).into()
    } else {
        rgb(0x60a5fa).into()
    };

    for span in spans {
        match span {
            InlineSpan::Plain(s) => plain.push_str(&s),
            InlineSpan::Bold(s) => {
                let start = plain.len();
                plain.push_str(&s);
                let end = plain.len();
                highlights.push((
                    start..end,
                    HighlightStyle {
                        font_weight: Some(FontWeight::SEMIBOLD),
                        color: Some(tokens.text_primary),
                        ..Default::default()
                    },
                ));
            }
            InlineSpan::Italic(s) => {
                let start = plain.len();
                plain.push_str(&s);
                let end = plain.len();
                highlights.push((
                    start..end,
                    HighlightStyle {
                        font_style: Some(FontStyle::Italic),
                        ..Default::default()
                    },
                ));
            }
            InlineSpan::Code(s) => {
                let start = plain.len();
                plain.push('\u{202f}');
                plain.push_str(&s);
                plain.push('\u{202f}');
                let end = plain.len();
                highlights.push((
                    start..end,
                    HighlightStyle {
                        color: Some(tokens.text_primary),
                        font_weight: Some(FontWeight::MEDIUM),
                        background_color: Some(code_bg),
                        ..Default::default()
                    },
                ));
            }
            span @ (InlineSpan::Link { .. }
            | InlineSpan::BoldLink { .. }
            | InlineSpan::ItalicLink { .. }) => {
                let (label, url, bold, italic) = match span {
                    InlineSpan::Link { label, url } => (label, url, false, false),
                    InlineSpan::BoldLink { label, url } => (label, url, true, false),
                    InlineSpan::ItalicLink { label, url } => (label, url, false, true),
                    _ => unreachable!(),
                };
                let start = plain.len();
                plain.push_str(&label);
                let end = plain.len();
                if let Ok(safe) = flashrail_core::reach::url(&url) {
                    link_ranges.push(start..end);
                    link_urls.push(safe);
                    highlights.push((
                        start..end,
                        HighlightStyle {
                            color: Some(link_color),
                            font_weight: bold.then_some(FontWeight::SEMIBOLD),
                            font_style: italic.then_some(FontStyle::Italic),
                            underline: Some(UnderlineStyle {
                                thickness: px(1.0),
                                color: Some(link_color.opacity(0.45)),
                                wavy: false,
                            }),
                            ..Default::default()
                        },
                    ));
                } else if bold || italic {
                    highlights.push((
                        start..end,
                        HighlightStyle {
                            font_weight: bold.then_some(FontWeight::SEMIBOLD),
                            font_style: italic.then_some(FontStyle::Italic),
                            ..Default::default()
                        },
                    ));
                }
            }
        }
    }

    let styled = if highlights.is_empty() {
        StyledText::new(SharedString::from(plain))
    } else {
        StyledText::new(SharedString::from(plain)).with_highlights(highlights)
    };

    let mut container = div()
        .w_full()
        .flex_none()
        .text_size(px(font_size))
        .line_height(px(line_h))
        .text_color(base_color);
    if let Some(weight) = base_weight {
        container = container.font_weight(weight);
    }

    if let (Some(el_id), Some(opener)) = (id, on_link) {
        if !link_ranges.is_empty() {
            let text_layout = styled.layout().clone();
            let tip_ranges = link_ranges.clone();
            let tip_urls = link_urls.clone();
            let light = tokens.light;
            let tip_id = SharedString::from(format!("{el_id}-it"));
            let interactive = InteractiveText::new(tip_id, styled).tooltip(move |ix, _window, cx| {
                tip_ranges
                    .iter()
                    .enumerate()
                    .find(|(_, r)| r.contains(&ix))
                    .and_then(|(idx, _)| tip_urls.get(idx))
                    .map(|url| {
                        let u = SharedString::from(url.clone());
                        cx.new(move |_| LinkTooltipView { url: u, light }).into()
                    })
            });
            let surface = LinkClickSurface {
                id: el_id,
                child: interactive.into_any_element(),
                text_layout,
                link_ranges,
                link_urls,
                opener,
            };
            return container.child(surface).into_any_element();
        }
    }

    container = container.child(styled);
    container.into_any_element()
}

pub fn render_table(
    headers: &[String],
    rows: &[Vec<String>],
    tokens: &SettingsTokens,
) -> AnyElement {
    render_table_interactive("md-tbl", headers, rows, tokens, None)
}

pub fn render_table_interactive(
    id_prefix: &str,
    headers: &[String],
    rows: &[Vec<String>],
    tokens: &SettingsTokens,
    on_link: Option<LinkOpener>,
) -> AnyElement {
    render_table_with(id_prefix, headers, rows, tokens, on_link, &mut |_| None)
}

/// A table whose body cells `cell` may draw itself, given the cell's text; `None` draws the text.
pub fn render_table_with(
    id_prefix: &str,
    headers: &[String],
    rows: &[Vec<String>],
    tokens: &SettingsTokens,
    on_link: Option<LinkOpener>,
    cell: &mut dyn FnMut(&str) -> Option<AnyElement>,
) -> AnyElement {
    let mono = SharedString::from("Consolas");
    let col_count = headers
        .len()
        .max(rows.iter().map(Vec::len).max().unwrap_or(0))
        .max(1);
    let mut header_row = div()
        .w_full()
        .flex_none()
        .rounded_t(px(6.0))
        .bg(tokens.control_bg)
        .border_b_1()
        .border_color(tokens.row_hairline)
        .flex()
        .items_center();
    for c in 0..col_count {
        let cell = headers.get(c).cloned().unwrap_or_default();
        let hdr_id = SharedString::from(format!("{id_prefix}-h{c}"));
        header_row = header_row.child(
            div()
                .flex_1()
                .min_w_0()
                .px(px(10.0))
                .py(px(7.0))
                .child(render_inline_styled(
                    Some(hdr_id.into()),
                    &cell,
                    tokens,
                    &mono,
                    tokens.text_primary,
                    12.0,
                    17.0,
                    Some(FontWeight::SEMIBOLD),
                    on_link.clone(),
                )),
        );
    }
    let mut table = div()
        .w_full()
        .flex_none()
        .my(px(4.0))
        .rounded(px(7.0))
        .border_1()
        .border_color(tokens.row_hairline)
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(header_row);
    for (r_idx, row) in rows.iter().enumerate() {
        let mut line = div()
            .w_full()
            .flex_none()
            .when(r_idx > 0, |d| d.border_t_1().border_color(tokens.row_hairline))
            .flex()
            .items_center();
        for c in 0..col_count {
            let text = row.get(c).cloned().unwrap_or_default();
            let cell_id = SharedString::from(format!("{id_prefix}-r{r_idx}-c{c}"));
            let drawn = cell(&text).unwrap_or_else(|| {
                render_inline_styled(
                    Some(cell_id.into()),
                    &text,
                    tokens,
                    &mono,
                    tokens.text_secondary,
                    12.0,
                    17.0,
                    None,
                    on_link.clone(),
                )
            });
            line = line.child(div().flex_1().min_w_0().px(px(10.0)).py(px(7.0)).child(drawn));
        }
        table = table.child(line);
    }
    table.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn underscores_emphasise_only_at_word_edges() {
        assert_eq!(
            parse_inline("_Catch rate:_ 45"),
            vec![
                InlineSpan::Italic("Catch rate:".into()),
                InlineSpan::Plain(" 45".into())
            ]
        );
        assert_eq!(
            parse_inline("a __strong__ word"),
            vec![
                InlineSpan::Plain("a ".into()),
                InlineSpan::Bold("strong".into()),
                InlineSpan::Plain(" word".into())
            ]
        );
        for plain in ["snake_case_name", "_ spaced _", "trailing_", "a_b c_d"] {
            assert_eq!(
                parse_inline(plain),
                vec![InlineSpan::Plain(plain.into())],
                "{plain}"
            );
        }
    }

    #[test]
    fn pictures_are_found_as_html_tags_and_as_markdown() {
        let pieces = split_images(
            r#"Before <img src="https://x.test/392.png" alt="392" width="144" height="144" /> after"#,
        );
        assert_eq!(
            pieces,
            vec![
                MdPiece::Text("Before".into()),
                MdPiece::Image(MdImage {
                    src: "https://x.test/392.png".into(),
                    alt: "392".into(),
                    width: Some(144.0),
                    height: Some(144.0),
                }),
                MdPiece::Text("after".into()),
            ]
        );

        let pieces = split_images("![A cat](https://x.test/cat.gif?raycast-width=250) ![](pokeball.svg)");
        assert_eq!(
            pieces,
            vec![
                MdPiece::Image(MdImage {
                    src: "https://x.test/cat.gif?raycast-width=250".into(),
                    alt: "A cat".into(),
                    width: Some(250.0),
                    height: None,
                }),
                MdPiece::Image(MdImage {
                    src: "pokeball.svg".into(),
                    alt: String::new(),
                    width: None,
                    height: None,
                }),
            ]
        );

        assert_eq!(
            split_images("<image> and <img> and plain"),
            vec![MdPiece::Text("<image> and <img> and plain".into())]
        );
        assert_eq!(
            split_images("<IMG SRC='a.png' WIDTH=40>"),
            vec![MdPiece::Image(MdImage {
                src: "a.png".into(),
                alt: String::new(),
                width: Some(40.0),
                height: None,
            })]
        );
    }

    #[test]
    fn parses_headings_lists_rules_and_unclosed_streaming_code_fences() {
        let src = "## Summary\n\nHere is **bold**, *italic*, `code`, and [docs](https://example.com).\n#### Subheading\n---\n- First\n- Second\n\n```rust\nfn main() {\n";
        let blocks = parse_blocks(src);
        assert_eq!(blocks.len(), 6);
        assert_eq!(
            blocks[0],
            MdBlock::Heading {
                level: 2,
                text: "Summary".into()
            }
        );
        assert!(matches!(blocks[1], MdBlock::Paragraph(_)));
        assert_eq!(
            blocks[2],
            MdBlock::Heading {
                level: 4,
                text: "Subheading".into()
            }
        );
        assert_eq!(blocks[3], MdBlock::Rule);
        assert_eq!(
            blocks[4],
            MdBlock::BulletList(vec!["First".into(), "Second".into()])
        );
        assert_eq!(
            blocks[5],
            MdBlock::CodeBlock {
                lang: "rust".into(),
                code: "fn main() {".into()
            }
        );

        let spans = parse_inline("Use **bold**, *italic*, `code`, and [docs](https://example.com).");
        assert_eq!(
            spans,
            vec![
                InlineSpan::Plain("Use ".into()),
                InlineSpan::Bold("bold".into()),
                InlineSpan::Plain(", ".into()),
                InlineSpan::Italic("italic".into()),
                InlineSpan::Plain(", ".into()),
                InlineSpan::Code("code".into()),
                InlineSpan::Plain(", and ".into()),
                InlineSpan::Link {
                    label: "docs".into(),
                    url: "https://example.com".into()
                },
                InlineSpan::Plain(".".into()),
            ]
        );
    }

    #[test]
    fn inline_link_extraction_filters_unsafe_schemes_and_keeps_byte_ranges() {
        let links = extract_safe_links(
            "See [docs](https://example.com/guide \"Guide\"), [cmd](C:\\Windows\\System32\\cmd.exe), [unc](\\\\evil\\share\\a.exe), [bin](powershell.exe), [rel](./README.md), [frag](#top), [bad](javascript:alert(1)), **[bold](https://flashrail.app/b)**, ![img](https://flashrail.app/i.png), and `x` [mail](mailto:hi@example.com).",
        );
        assert_eq!(links.len(), 3);
        assert_eq!(links[0], (4..8, "https://example.com/guide".to_string()));
        assert_eq!(links[1].1, "https://flashrail.app/b");
        assert_eq!(links[2].1, "mailto:hi@example.com");
    }
}
