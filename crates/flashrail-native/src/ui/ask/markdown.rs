//! Clean streaming-safe Markdown block parser and GPUI renderer for AI Chat.
//!
//! Supports headings (`#`..`####`), horizontal rules (`---`), paragraphs with
//! native GPUI `StyledText` inline `**bold**`, `*italic*`, `` `inline code` ``,
//! and `[links](url)` (zero doubled spaces and natural line wrapping),
//! unordered/ordered lists, blockquotes, and fenced code blocks (including
//! unclosed fences while a response is still streaming) with a language badge
//! and interactive Copy button.

use std::ops::Range;

use gpui_kit::{
    div, prelude::*, px, AnyElement, FontStyle, FontWeight, HighlightStyle, SharedString,
    StyledText, UnderlineStyle,
};

use crate::ui::settings::tokens::SettingsTokens;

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
        // Inline code: `...`
        if chars[i] == '`' {
            if let Some(end) = chars[i + 1..].iter().position(|c| *c == '`') {
                flush(&mut buf, &mut out);
                let code: String = chars[i + 1..i + 1 + end].iter().collect();
                out.push(InlineSpan::Code(code));
                i = i + 2 + end;
                continue;
            }
        }
        // Bold: **...**
        if i + 1 < chars.len() && chars[i] == '*' && chars[i + 1] == '*' {
            if let Some(end) = find_double_star(&chars[i + 2..]) {
                if end > 0 {
                    flush(&mut buf, &mut out);
                    let bold: String = chars[i + 2..i + 2 + end].iter().collect();
                    out.push(InlineSpan::Bold(bold));
                    i = i + 4 + end;
                    continue;
                }
            }
        }
        // Italic: *...* (non-empty and not immediately followed by whitespace)
        if chars[i] == '*'
            && i + 1 < chars.len()
            && !chars[i + 1].is_whitespace()
            && chars[i + 1] != '*'
        {
            if let Some(end) = find_single_star(&chars[i + 1..]) {
                if end > 0 && !chars[i + end].is_whitespace() {
                    flush(&mut buf, &mut out);
                    let italic: String = chars[i + 1..i + 1 + end].iter().collect();
                    out.push(InlineSpan::Italic(italic));
                    i = i + 2 + end;
                    continue;
                }
            }
        }
        // Markdown link: [label](url)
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
    let close_paren = chars[after_bracket + 1..].iter().position(|c| *c == ')')?;
    let label: String = chars[start + 1..start + 1 + close_bracket].iter().collect();
    let url: String = chars[after_bracket + 1..after_bracket + 1 + close_paren]
        .iter()
        .collect();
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
    render_inline_styled(text, tokens, mono_font, tokens.text_primary, 13.5, 21.5)
}

pub fn render_inline_muted(
    text: &str,
    tokens: &SettingsTokens,
    mono_font: &SharedString,
) -> AnyElement {
    render_inline_styled(text, tokens, mono_font, tokens.text_secondary, 13.0, 20.0)
}

fn render_inline_styled(
    text: &str,
    tokens: &SettingsTokens,
    _mono_font: &SharedString,
    base_color: gpui_kit::Hsla,
    font_size: f32,
    line_h: f32,
) -> AnyElement {
    let spans = parse_inline(text);
    let mut plain = String::with_capacity(text.len());
    let mut highlights: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    let code_bg = if tokens.light {
        gpui_kit::hsla(0.0, 0.0, 0.0, 0.06)
    } else {
        gpui_kit::hsla(0.0, 0.0, 1.0, 0.08)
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
            InlineSpan::Link { label, .. } => {
                let start = plain.len();
                plain.push_str(&label);
                let end = plain.len();
                highlights.push((
                    start..end,
                    HighlightStyle {
                        color: Some(tokens.accent),
                        underline: Some(UnderlineStyle {
                            thickness: px(1.0),
                            color: Some(tokens.accent),
                            wavy: false,
                        }),
                        ..Default::default()
                    },
                ));
            }
        }
    }

    let styled = if highlights.is_empty() {
        StyledText::new(SharedString::from(plain))
    } else {
        StyledText::new(SharedString::from(plain)).with_highlights(highlights)
    };

    div()
        .w_full()
        .flex_none()
        .text_size(px(font_size))
        .line_height(px(line_h))
        .text_color(base_color)
        .child(styled)
        .into_any_element()
}

pub fn render_table(
    headers: &[String],
    rows: &[Vec<String>],
    tokens: &SettingsTokens,
) -> AnyElement {
    let mono = SharedString::from("Consolas");
    let col_count = headers
        .len()
        .max(rows.iter().map(Vec::len).max().unwrap_or(0))
        .max(1);
    let mut header_row = div()
        .w_full()
        .flex_none()
        .bg(tokens.control_bg)
        .border_b_1()
        .border_color(tokens.row_hairline)
        .flex()
        .items_center();
    for c in 0..col_count {
        let cell = headers.get(c).cloned().unwrap_or_default();
        header_row = header_row.child(
            div()
                .flex_1()
                .min_w_0()
                .px(px(10.0))
                .py(px(7.0))
                .text_size(px(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(tokens.text_primary)
                .truncate()
                .child(cell),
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
            let cell = row.get(c).cloned().unwrap_or_default();
            line = line.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .px(px(10.0))
                    .py(px(7.0))
                    .child(render_inline_styled(
                        &cell,
                        tokens,
                        &mono,
                        tokens.text_secondary,
                        12.0,
                        17.0,
                    )),
            );
        }
        table = table.child(line);
    }
    table.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
