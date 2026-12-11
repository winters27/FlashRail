//! The launcher's colours against v0.4.8's stylesheet, worked out as a browser works it out.
//!
//! `src/lib/theme/theme.css` (v0.4.8's, unchanged) declares each theme's tokens in blocks on
//! `:root`, `[data-theme]` and `[data-theme="<name>"]`, and the root element of a page in a
//! theme takes every such block in source order, the later winning. A token is resolved as the
//! browser resolves it: each `var()` replaced by its token's value (or its fallback), then
//! `rgb()`, `rgba()`, hex, `transparent`, `color-mix(in srgb, ..)` with premultiplied alpha, and
//! `calc()`. Anything else fails the case naming what it could not read, so a construct this
//! does not understand never passes as a colour.
//!
//! Each colour the launcher draws is compared, as the 8-bit RGBA it comes to, with the token or
//! rule it is drawn from. The few drawn otherwise on purpose are listed with the stylesheet's
//! value and the launcher's, so a change on either side fails.

use std::collections::HashMap;

use gpui_kit::Hsla;
use flashrail_core::launcher::marks::Hue;
use flashrail_core::preferences::Theme;

use super::theme::*;

const SHEET: &str = include_str!("../../../../src/lib/theme/theme.css");

/// A colour as straight RGBA, each channel from 0 to 1.
type Rgba = [f64; 4];

/// The stylesheet with its comments taken out, quoted text kept whole.
fn without_comments(css: &str) -> String {
    let chars: Vec<char> = css.chars().collect();
    let mut out = String::with_capacity(css.len());
    let mut at = 0;
    let mut quote = None;
    while at < chars.len() {
        let ch = chars[at];
        match quote {
            Some(q) => {
                out.push(ch);
                if ch == q {
                    quote = None;
                }
                at += 1;
            }
            None if ch == '"' || ch == '\'' => {
                quote = Some(ch);
                out.push(ch);
                at += 1;
            }
            None if ch == '/' && chars.get(at + 1) == Some(&'*') => {
                at += 2;
                while at < chars.len() && !(chars[at] == '*' && chars.get(at + 1) == Some(&'/')) {
                    at += 1;
                }
                at += 2;
            }
            None => {
                out.push(ch);
                at += 1;
            }
        }
    }
    out
}

/// `text` split at each `separator` outside brackets and quotes.
fn split_top(text: &str, separator: char) -> Vec<String> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut quote = None;
    let mut current = String::new();
    for ch in text.chars() {
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                }
            }
            None => match ch {
                '"' | '\'' => quote = Some(ch),
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => depth -= 1,
                _ if depth == 0 && ch == separator => {
                    parts.push(std::mem::take(&mut current));
                    continue;
                }
                _ => {}
            },
        }
        current.push(ch);
    }
    parts.push(current);
    parts
}

/// `text` split at whitespace outside brackets, empty parts left out.
fn words(text: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut current = String::new();
    for ch in text.chars() {
        match ch {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ if depth == 0 && ch.is_whitespace() => {
                if !current.is_empty() {
                    parts.push(std::mem::take(&mut current));
                }
                continue;
            }
            _ => {}
        }
        current.push(ch);
    }
    if !current.is_empty() {
        parts.push(current);
    }
    parts
}

/// The stylesheet's rules outside any at-rule: each selector list and its declarations, in
/// source order.
fn rules(css: &str) -> Vec<(String, Vec<(String, String)>)> {
    let chars: Vec<char> = without_comments(css).chars().collect();
    let mut rules = Vec::new();
    let mut at = 0;
    while at < chars.len() {
        let start = at;
        let mut quote = None;
        while at < chars.len() {
            let ch = chars[at];
            match quote {
                Some(q) if ch == q => quote = None,
                Some(_) => {}
                None if ch == '"' || ch == '\'' => quote = Some(ch),
                None if ch == '{' || ch == ';' => break,
                None => {}
            }
            at += 1;
        }
        if at >= chars.len() {
            break;
        }
        let prelude: String = chars[start..at]
            .iter()
            .collect::<String>()
            .trim()
            .to_string();
        if chars[at] == ';' {
            // A statement at-rule (`@import`).
            at += 1;
            continue;
        }
        let open = at;
        let mut depth = 0;
        let mut quote = None;
        loop {
            let ch = chars[at];
            match quote {
                Some(q) if ch == q => quote = None,
                Some(_) => {}
                None if ch == '"' || ch == '\'' => quote = Some(ch),
                None if ch == '{' => depth += 1,
                None if ch == '}' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                None => {}
            }
            at += 1;
        }
        let body: String = chars[open + 1..at].iter().collect();
        at += 1;
        // `@font-face`, `@media` and the like say nothing about a theme's tokens.
        if prelude.starts_with('@') {
            continue;
        }
        let declarations = split_top(&body, ';')
            .into_iter()
            .filter_map(|one| {
                let (name, value) = one.split_once(':')?;
                Some((name.trim().to_string(), value.trim().to_string()))
            })
            .collect();
        rules.push((prelude, declarations));
    }
    rules
}

/// The index of the bracket that closes the one at `open`.
fn closing(text: &str, open: usize) -> Result<usize, String> {
    let mut depth = 0;
    for (at, ch) in text.char_indices().skip_while(|(at, _)| *at < open) {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Ok(at);
                }
            }
            _ => {}
        }
    }
    Err(format!("an unclosed bracket in {text}"))
}

/// `name(arguments)` taken apart.
fn call(text: &str) -> Result<(&str, &str), String> {
    let open = text
        .find('(')
        .ok_or_else(|| format!("not a function: {text}"))?;
    let close = closing(text, open)?;
    if close + 1 != text.len() {
        return Err(format!("more after a function: {text}"));
    }
    Ok((text[..open].trim(), &text[open + 1..close]))
}

/// A number, or a percentage, as `calc()` works with them.
#[derive(Clone, Copy, Debug)]
enum Amount {
    Number(f64),
    Percent(f64),
}

/// `calc()`'s arithmetic over numbers and percentages.
fn arithmetic(text: &str) -> Result<Amount, String> {
    let mut tokens = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let mut at = 0;
    while at < chars.len() {
        let ch = chars[at];
        if ch.is_whitespace() {
            at += 1;
        } else if "+-*/()".contains(ch) {
            tokens.push(ch.to_string());
            at += 1;
        } else {
            let start = at;
            while at < chars.len() && (chars[at].is_ascii_digit() || chars[at] == '.') {
                at += 1;
            }
            if at < chars.len() && chars[at] == '%' {
                at += 1;
            }
            if at == start {
                return Err(format!("calc() holds something this does not read: {text}"));
            }
            tokens.push(chars[start..at].iter().collect());
        }
    }
    let mut position = 0;
    let value = sum(&tokens, &mut position)?;
    if position != tokens.len() {
        return Err(format!("calc() did not end where it should: {text}"));
    }
    Ok(value)
}

fn sum(tokens: &[String], at: &mut usize) -> Result<Amount, String> {
    let mut left = product(tokens, at)?;
    while let Some(op) = tokens.get(*at).filter(|t| *t == "+" || *t == "-").cloned() {
        *at += 1;
        let right = product(tokens, at)?;
        let sign = if op == "+" { 1.0 } else { -1.0 };
        left = match (left, right) {
            (Amount::Number(a), Amount::Number(b)) => Amount::Number(a + sign * b),
            (Amount::Percent(a), Amount::Percent(b)) => Amount::Percent(a + sign * b),
            _ => return Err("calc() adds a number to a percentage".to_string()),
        };
    }
    Ok(left)
}

fn product(tokens: &[String], at: &mut usize) -> Result<Amount, String> {
    let mut left = factor(tokens, at)?;
    while let Some(op) = tokens.get(*at).filter(|t| *t == "*" || *t == "/").cloned() {
        *at += 1;
        let right = factor(tokens, at)?;
        left = match (op.as_str(), left, right) {
            ("*", Amount::Number(a), Amount::Number(b)) => Amount::Number(a * b),
            ("*", Amount::Number(a), Amount::Percent(b))
            | ("*", Amount::Percent(b), Amount::Number(a)) => Amount::Percent(a * b),
            ("/", Amount::Number(a), Amount::Number(b)) => Amount::Number(a / b),
            ("/", Amount::Percent(a), Amount::Number(b)) => Amount::Percent(a / b),
            _ => return Err("calc() multiplies two percentages".to_string()),
        };
    }
    Ok(left)
}

fn factor(tokens: &[String], at: &mut usize) -> Result<Amount, String> {
    let token = tokens
        .get(*at)
        .ok_or_else(|| "calc() ends early".to_string())?
        .clone();
    *at += 1;
    if token == "(" {
        let inner = sum(tokens, at)?;
        if tokens.get(*at).map(String::as_str) != Some(")") {
            return Err("calc() leaves a bracket open".to_string());
        }
        *at += 1;
        return Ok(inner);
    }
    if token == "-" {
        return Ok(match factor(tokens, at)? {
            Amount::Number(a) => Amount::Number(-a),
            Amount::Percent(a) => Amount::Percent(-a),
        });
    }
    match token.strip_suffix('%') {
        Some(number) => number
            .parse()
            .map(Amount::Percent)
            .map_err(|_| format!("not a percentage: {token}")),
        None => token
            .parse()
            .map(Amount::Number)
            .map_err(|_| format!("not a number: {token}")),
    }
}

/// A percentage, written plainly or as `calc()`.
fn percentage(text: &str) -> Result<Option<f64>, String> {
    let text = text.trim();
    if text.starts_with("calc(") {
        let (_, inner) = call(text)?;
        return match arithmetic(inner)? {
            Amount::Percent(p) => Ok(Some(p)),
            Amount::Number(_) => Err(format!("a calc() that is not a percentage: {text}")),
        };
    }
    match text.strip_suffix('%') {
        Some(number) => number
            .trim()
            .parse()
            .map(Some)
            .map_err(|_| format!("not a percentage: {text}")),
        None => Ok(None),
    }
}

/// A channel or an alpha: a number, or a percentage of `full`.
fn channel(text: &str, full: f64) -> Result<f64, String> {
    let text = text.trim();
    // A number worked out by `calc()`, as the chroma washes write their alphas.
    if text.starts_with("calc(") {
        let (_, inner) = call(text)?;
        return Ok(match arithmetic(inner)? {
            Amount::Number(n) => n / full,
            Amount::Percent(p) => p / 100.0,
        });
    }
    if let Some(p) = percentage(text)? {
        return Ok(p / 100.0);
    }
    text.parse::<f64>()
        .map(|n| n / full)
        .map_err(|_| format!("not a channel: {text}"))
}

fn hex(digits: &str) -> Result<Rgba, String> {
    let pair = |at: usize, len: usize| -> Result<f64, String> {
        let part = &digits[at..at + len];
        let value = u8::from_str_radix(part, 16).map_err(|_| format!("not hex: #{digits}"))?;
        let value = if len == 1 { value * 17 } else { value };
        Ok(f64::from(value) / 255.0)
    };
    match digits.len() {
        3 | 4 => Ok([
            pair(0, 1)?,
            pair(1, 1)?,
            pair(2, 1)?,
            if digits.len() == 4 { pair(3, 1)? } else { 1.0 },
        ]),
        6 | 8 => Ok([
            pair(0, 2)?,
            pair(2, 2)?,
            pair(4, 2)?,
            if digits.len() == 8 { pair(6, 2)? } else { 1.0 },
        ]),
        _ => Err(format!("not a hex colour: #{digits}")),
    }
}

/// A colour with every `var()` already put in.
fn colour(text: &str) -> Result<Rgba, String> {
    let text = text.trim();
    if text == "transparent" {
        return Ok([0.0; 4]);
    }
    if let Some(digits) = text.strip_prefix('#') {
        return hex(digits);
    }
    let (name, arguments) = call(text)?;
    match name {
        "rgb" | "rgba" => {
            let parts = split_top(arguments, ',');
            if parts.len() != 3 && parts.len() != 4 {
                return Err(format!("not an rgb() this reads: {text}"));
            }
            Ok([
                channel(&parts[0], 255.0)?,
                channel(&parts[1], 255.0)?,
                channel(&parts[2], 255.0)?,
                match parts.get(3) {
                    Some(alpha) => channel(alpha, 1.0)?,
                    None => 1.0,
                },
            ])
        }
        "color-mix" => mixed(arguments),
        _ => Err(format!("not a colour this reads: {text}")),
    }
}

/// One side of a `color-mix()`: its colour and its percentage, if it gave one.
fn side(text: &str) -> Result<(Rgba, Option<f64>), String> {
    let parts = words(text);
    let (last, rest) = parts
        .split_last()
        .ok_or_else(|| format!("an empty side of color-mix(): {text}"))?;
    if let Some(p) = percentage(last)? {
        return Ok((colour(&rest.join(" "))?, Some(p)));
    }
    if let Some((first, rest)) = parts.split_first() {
        if let Some(p) = percentage(first)? {
            return Ok((colour(&rest.join(" "))?, Some(p)));
        }
    }
    Ok((colour(text)?, None))
}

/// `color-mix(in srgb, a p%, b q%)`, as CSS Color 5 mixes: the percentages normalised to a
/// whole, premultiplied by alpha, and a total under 100 % taken off the alpha.
fn mixed(arguments: &str) -> Result<Rgba, String> {
    let parts = split_top(arguments, ',');
    if parts.len() != 3 || parts[0].trim() != "in srgb" {
        return Err(format!("not a color-mix() this reads: {arguments}"));
    }
    let (a, pa) = side(&parts[1])?;
    let (b, pb) = side(&parts[2])?;
    let (pa, pb) = match (pa, pb) {
        (None, None) => (50.0, 50.0),
        (Some(p), None) => (p, 100.0 - p),
        (None, Some(q)) => (100.0 - q, q),
        (Some(p), Some(q)) => (p, q),
    };
    let total = pa + pb;
    if total <= 0.0 {
        return Err(format!("a color-mix() of nothing: {arguments}"));
    }
    let (wa, wb) = (pa / total, pb / total);
    let alpha = a[3] * wa + b[3] * wb;
    let mut out = [0.0; 4];
    if alpha > 0.0 {
        for at in 0..3 {
            out[at] = (a[at] * a[3] * wa + b[at] * b[3] * wb) / alpha;
        }
    }
    out[3] = alpha * (total / 100.0).min(1.0);
    Ok(out)
}

/// A colour as the 8-bit RGBA it comes nearest to.
fn bytes(rgba: Rgba) -> [u8; 4] {
    rgba.map(|v| (v * 255.0).round().clamp(0.0, 255.0) as u8)
}

/// One of the launcher's colours, as straight RGBA.
fn drawn(colour: Hsla) -> Rgba {
    let rgb = colour.to_rgb();
    [rgb.r, rgb.g, rgb.b, rgb.a].map(f64::from)
}

/// Whether two colours are drawn alike: every channel within half an 8-bit level, so a value
/// that sits on a level's edge (0.7 of 255 is 178.5) matches whichever way it rounds, and one a
/// level or more away does not.
fn alike(a: Rgba, b: Rgba) -> bool {
    a.iter()
        .zip(b)
        .all(|(x, y)| ((x - y) * 255.0).abs() <= 0.5 + 1e-6)
}

/// `a` and `b` drawn alike, or a failure naming `what` and both in 8-bit levels.
fn same(what: &str, a: Rgba, b: Rgba) {
    assert!(alike(a, b), "{what}: {:?} against {:?}", bytes(a), bytes(b));
}

/// One theme's tokens, as the page's root element in that theme has them.
struct Sheet {
    theme: &'static str,
    tokens: HashMap<String, String>,
}

impl Sheet {
    fn of(theme: &'static str) -> Sheet {
        let own = format!("[data-theme=\"{theme}\"]");
        let mut tokens = HashMap::new();
        for (prelude, declarations) in rules(SHEET) {
            let applies = split_top(&prelude, ',').iter().any(|selector| {
                let selector = selector.trim();
                selector == ":root" || selector == "[data-theme]" || selector == own
            });
            if applies {
                for (name, value) in declarations {
                    if name.starts_with("--") {
                        tokens.insert(name, value);
                    }
                }
            }
        }
        Sheet { theme, tokens }
    }

    /// The same tokens with `token` declared as `value`, as an element that sets it has them.
    fn with(&self, token: &str, value: &str) -> Sheet {
        let mut tokens = self.tokens.clone();
        tokens.insert(token.to_string(), value.to_string());
        Sheet {
            theme: self.theme,
            tokens,
        }
    }

    /// `text` with every `var()` replaced by what it names.
    fn substituted(&self, text: &str, depth: usize) -> Result<String, String> {
        if depth > 32 {
            return Err(format!("var() goes round in a circle at {text}"));
        }
        let mut out = String::new();
        let mut rest = text;
        while let Some(at) = rest.find("var(") {
            out.push_str(&rest[..at]);
            let close = closing(rest, at + 3)?;
            let inner = &rest[at + 4..close];
            let (name, fallback) = match inner.split_once(',') {
                Some((name, fallback)) => (name.trim(), Some(fallback.trim())),
                None => (inner.trim(), None),
            };
            let value = match (self.tokens.get(name), fallback) {
                (Some(value), _) => value.as_str(),
                (None, Some(fallback)) => fallback,
                (None, None) => return Err(format!("{name} is not declared")),
            };
            out.push_str(&self.substituted(value, depth + 1)?);
            rest = &rest[close + 1..];
        }
        out.push_str(rest);
        Ok(out)
    }

    fn value(&self, token: &str) -> String {
        let declared = self
            .tokens
            .get(token)
            .unwrap_or_else(|| panic!("{}: {token} is not declared", self.theme));
        self.substituted(declared, 0)
            .unwrap_or_else(|why| panic!("{}: {token}: {why}", self.theme))
    }

    /// The number a token comes to, a length's `px` dropped.
    fn number(&self, token: &str) -> f64 {
        let value = self.value(token);
        value
            .trim()
            .trim_end_matches("px")
            .parse()
            .unwrap_or_else(|_| panic!("{}: {token}: not a number: {value}", self.theme))
    }

    /// The colour a token comes to, before it is drawn in 8 bits.
    fn exact(&self, token: &str) -> Rgba {
        colour(&self.value(token)).unwrap_or_else(|why| panic!("{}: {token}: {why}", self.theme))
    }

    /// The colour a token comes to.
    fn colour(&self, token: &str) -> Rgba {
        self.exact(token)
    }

    /// The colour of each layer of a shadow token.
    fn layers(&self, token: &str) -> Vec<Rgba> {
        split_top(&self.value(token), ',')
            .iter()
            .map(|layer| {
                let colours: Vec<_> = words(layer)
                    .into_iter()
                    .filter(|word| {
                        word != "inset" && word.trim_end_matches("px").parse::<f64>().is_err()
                    })
                    .collect();
                match colours.as_slice() {
                    [one] => {
                        colour(one).unwrap_or_else(|why| panic!("{}: {token}: {why}", self.theme))
                    }
                    _ => panic!(
                        "{}: {token}: a shadow layer this does not read: {layer}",
                        self.theme
                    ),
                }
            })
            .collect()
    }

    /// The colours a gradient token runs between, in order.
    fn stops(&self, token: &str) -> Vec<Rgba> {
        let value = self.value(token);
        let (name, arguments) = call(&value).unwrap_or_else(|why| panic!("{token}: {why}"));
        assert!(
            name == "radial-gradient" || name == "linear-gradient",
            "{token}: not a gradient this reads: {value}"
        );
        let parts = split_top(arguments, ',');
        parts
            .iter()
            .enumerate()
            .filter_map(|(at, part)| match colour(part) {
                Ok(found) => Some(found),
                // Only the first part may be the gradient's shape.
                Err(_) if at == 0 => None,
                Err(why) => panic!("{}: {token}: {why}", self.theme),
            })
            .collect()
    }

    /// The colour a rule's own declaration comes to, read in this theme.
    fn rule(&self, selector: &str, property: &str) -> Rgba {
        let declared = rules(SHEET)
            .into_iter()
            .filter(|(prelude, _)| prelude == selector)
            .flat_map(|(_, declarations)| declarations)
            .filter(|(name, _)| name == property)
            .last()
            .map(|(_, value)| value)
            .unwrap_or_else(|| panic!("{selector} declares no {property}"));
        let value = self
            .substituted(&declared, 0)
            .unwrap_or_else(|why| panic!("{}: {selector}: {why}", self.theme));
        colour(&value).unwrap_or_else(|why| panic!("{}: {selector}: {why}", self.theme))
    }
}

/// The ink (black or white) at `alpha`, as the stylesheet's `rgba(var(--ink), a)` draws it.
fn ink_at(light: bool, alpha: f64) -> Rgba {
    let v = if light { 0.0 } else { 1.0 };
    [v, v, v, alpha]
}

const HUES: [&str; 14] = [
    "red", "orange", "amber", "olive", "green", "teal", "cyan", "blue", "indigo", "violet",
    "magenta", "rose", "brown", "slate",
];

const THEMES: [(Theme, &str); 7] = [
    (Theme::Frost, "frost"),
    (Theme::FrostLight, "frost-light"),
    (Theme::Oilslick, "oilslick"),
    (Theme::Graphite, "graphite"),
    (Theme::Ember, "ember"),
    (Theme::Moss, "moss"),
    (Theme::Aberration, "aberration"),
];

/// The glass strengths every theme is held at.
const GLASS: [f64; 3] = [0.0, 0.5, 1.0];

#[test]
fn the_evaluator_reads_what_the_stylesheet_writes() {
    assert_eq!(bytes(colour("#fff").unwrap()), [255, 255, 255, 255]);
    assert_eq!(bytes(colour("rgba(0, 0, 0, 0.5)").unwrap()), [0, 0, 0, 128]);
    // Premultiplied: half of an opaque white with half of nothing is white at half.
    assert_eq!(
        bytes(colour("color-mix(in srgb, #ffffff 50%, transparent)").unwrap()),
        [255, 255, 255, 128]
    );
    // Percentages under a whole are taken off the alpha.
    assert_eq!(
        bytes(colour("color-mix(in srgb, #000000 20%, #000000 30%)").unwrap()),
        [0, 0, 0, 128]
    );
    assert!(matches!(arithmetic("(1 - 1) * 100%"), Ok(Amount::Percent(p)) if p == 0.0));
    assert!(
        colour("hsl(0 0% 0%)").is_err(),
        "an unknown construct is refused"
    );
    assert!(colour("color-mix(in oklch, red, blue)").is_err());
}

/// Every colour the launcher draws is its theme's token, or the stylesheet's rule it comes
/// from, as v0.4.8 drew it, on all seven themes at glass strengths 0, 0.5 and 1.
#[test]
fn the_launchers_colours_are_v048s_tokens_on_every_theme_and_glass() {
    for ((theme, name), glass) in THEMES
        .into_iter()
        .flat_map(|theme| GLASS.into_iter().map(move |glass| (theme, glass)))
    {
        let light = is_light(theme);
        let c = row_colours(theme, glass as f32);
        let s = Sheet::of(name).with("--glass-strength", &glass.to_string());
        let name = format!("{name} at glass {glass}");
        let mut pairs = vec![
            ("the window's surface", c.fill, s.colour("--window-fill")),
            ("text", c.text, s.colour("--text-1")),
            ("the AI chip's words", c.text_2, s.colour("--text-2")),
            ("the selected row", c.selected, s.colour("--accent-fill")),
            (
                "the line under the search row",
                c.hairline,
                s.colour("--hairline"),
            ),
            (
                "the stronger line",
                c.hairline_strong,
                s.colour("--hairline-strong"),
            ),
            ("a row under the pointer", c.hover, s.colour("--fill-1")),
            ("a lettered tile", c.tile, s.colour("--fill-2")),
            ("an alias chip", c.chip, s.colour("--fill-2")),
            (
                "the scrollbar's thumb",
                c.thumb,
                s.colour("--scrollbar-thumb"),
            ),
            ("the selected row's catch", c.catch, s.layers("--catch")[0]),
            (
                "a tile's lit edge",
                c.bevel_lit,
                s.layers("--bevel-tile")[0],
            ),
            (
                "a tile's shaded edge",
                c.bevel_shade,
                s.layers("--bevel-tile")[1],
            ),
            ("the accent", c.accent, s.colour("--accent")),
            (
                "the accent's brightest step",
                c.accent_bright,
                s.colour("--accent-bright"),
            ),
            ("a switch's knob", c.knob_on, s.colour("--core-background")),
            // The menu's lift over a whole base: opaque at every glass strength, where the
            // stylesheet's base is 92 % (the departure is asserted in the next case).
            (
                "the Flashrail menu",
                c.menu_fill,
                s.with("--menu-base", "var(--core-secondary-background)")
                    .rule(".sill-menu", "background-color"),
            ),
            ("the menu's edge", c.menu_edge, s.layers("--menu-edge")[0]),
            ("an ending entry", c.danger, s.colour("--danger")),
            (
                "a destructive action's words",
                c.danger_text,
                s.colour("--danger-text"),
            ),
            ("the update pill", c.info, s.colour("--info")),
            ("the pill's face", c.info_fill, s.colour("--info-fill")),
            (
                "the pill's pressed face",
                c.info_fill_strong,
                s.colour("--info-fill-strong"),
            ),
            ("the pill's lit top", c.info_top, s.layers("--info-lit")[0]),
            (
                "the pill's shaded foot",
                c.info_foot,
                s.layers("--info-lit")[1],
            ),
            ("the pill's rim", c.info_rim, s.layers("--info-lit")[2]),
            (
                "a keycap's lit top",
                c.keycap_lit,
                s.layers("--keycap-bevel")[0],
            ),
            (
                "a keycap's shaded foot",
                c.keycap_shade,
                s.layers("--keycap-bevel")[1],
            ),
            (
                "a keycap's shadow",
                c.keycap_drop,
                s.layers("--keycap-bevel")[2],
            ),
            // GPUI's own theme: the field's text, its border and its selection.
            ("the field's text", text(light), s.colour("--text-1")),
            (
                "the field's border",
                hairline(light),
                s.colour("--hairline"),
            ),
        ];
        if !light {
            pairs.extend([
                ("the magnifier", c.lead, s.colour("--text-3")),
                ("a row's source and kind", c.meta, s.colour("--text-3")),
                ("a tile's letter", c.tile_text, s.colour("--text-2")),
                ("matched letters", c.matched, s.colour("--accent")),
            ]);
        }
        let hues: Vec<(String, Hsla, Rgba)> = HUES
            .iter()
            .map(|hue| {
                let token = format!("--tile-{hue}");
                let css = s.colour(&token);
                (token, tile_hue(Hue::named(hue).expect("a hue"), light), css)
            })
            .collect();
        let wrong: Vec<String> = pairs
            .into_iter()
            .map(|(what, native, css)| (what.to_string(), native, css))
            .chain(hues)
            // Departures from v0.4.8's stylesheet, made by the polish pass: a light tile is a lift
            // of white and not a dark wash (it read pressed in beside the raised chip), a dark
            // tile a wash of the theme's accent and not neutral ink (it read gray on a violet
            // bar), and the light shaded edge a step deeper to keep a raised face raised.
            .filter(|(what, ..)| {
                !matches!(what.as_str(), "a lettered tile" | "a tile's shaded edge")
            })
            .filter(|(_, native, css)| !alike(drawn(*native), *css))
            .map(|(what, native, css)| {
                format!(
                    "{what}: drawn {:?}, the stylesheet {:?}",
                    bytes(drawn(native)),
                    bytes(css)
                )
            })
            .collect();
        assert!(wrong.is_empty(), "{name}:\n{}", wrong.join("\n"));
    }
}

/// The colours drawn otherwise than v0.4.8's stylesheet, each with the stylesheet's value and
/// the launcher's: the field's prompt raised to read, the footer's words at a heading's ink
/// (under `--text-2` on dark), the light theme's secondary text and matches raised, the fade into the footer,
/// a popover's and a tooltip's face made whole and their small shadow,
/// and the backdrop's dark tint; with them, a keycap's gradient and the window's inner edge,
/// which are drawn as the stylesheet draws them.
#[test]
fn the_colours_drawn_otherwise_are_the_ones_chosen() {
    for (theme, name) in THEMES {
        let light = is_light(theme);
        let c = row_colours(theme, 1.0);
        let s = Sheet::of(name);
        let prompt = if light { 0.62 } else { 0.5 };
        same(
            "v0.4.8's prompt",
            s.colour("--text-4"),
            ink_at(light, if light { 0.35 } else { 0.26 }),
        );
        same(
            "the prompt",
            drawn(text_prompt(light)),
            ink_at(light, prompt),
        );
        // The footer's segments were `--text-2` in v0.4.8's footer; here they are a heading's
        // ink, so they read at least as the status line beside them.
        same(
            "v0.4.8's footer words",
            s.colour("--text-2"),
            ink_at(light, 0.62),
        );
        same(
            "the footer's words",
            drawn(c.footer),
            ink_at(light, if light { 0.62 } else { 0.5 }),
        );
        if light {
            same(
                "v0.4.8's secondary text",
                s.colour("--text-3"),
                ink_at(true, 0.5),
            );
            same("a row's source and kind", drawn(c.meta), ink_at(true, 0.62));
            same("the magnifier", drawn(c.lead), ink_at(true, 0.62));
            same("a tile's letter", drawn(c.tile_text), ink_at(true, 0.72));
            assert!(!alike(s.colour("--accent-bright"), s.colour("--accent")));
            same(
                "matched letters",
                drawn(c.matched),
                s.colour("--accent-bright"),
            );
        }
        // A popover is opaque where the stylesheet's is 92 %, and casts a small soft shadow
        // where the stylesheet's is black 0.7 at 16 px down, 40 px of blur, 12 px drawn in.
        same("v0.4.8's popover base", s.colour("--menu-base"), {
            let mut whole = s.colour("--core-secondary-background");
            whole[3] = 0.92;
            whole
        });
        same(
            "v0.4.8's popover shadow",
            s.layers("--elevation-menu")[0],
            [0.0, 0.0, 0.0, 0.7],
        );
        assert!(s.value("--elevation-menu").starts_with("0 16px 40px -12px"));
        for glass in GLASS {
            let at = row_colours(theme, glass as f32);
            assert_eq!(
                at.menu_fill.a, 1.0,
                "{name} at glass {glass}: the menu's face"
            );
            for (what, (top, foot)) in [("menu", at.glaze.menu), ("tooltip", at.glaze.card)] {
                assert_eq!(
                    (top.a, foot.a),
                    (1.0, 1.0),
                    "{name} at glass {glass}: a {what}'s face shows what is behind it"
                );
            }
        }
        same(
            "a popover's shadow",
            drawn(c.menu_drop),
            [0.0, 0.0, 0.0, if light { 0.16 } else { 0.6 }],
        );
        assert_eq!(crate::ui::theme::POPOVER_DROP, (4.0, 12.0, -2.0));
        // What is drawn: the shadow a popover and a tooltip are given, its second layer being the
        // drop (4 down, 12 of blur which GPUI takes as a radius of 6, 2 drawn in) in the tone's
        // strength, under the edge all round.
        let layers = crate::ui::launcher::popover_shadow(&c);
        assert_eq!(layers.len(), 2, "{name}: the edge and the drop");
        let (edge, drop) = (&layers[0], &layers[1]);
        same(
            "a popover's drawn edge",
            drawn(edge.color),
            drawn(c.menu_edge),
        );
        same(
            "a popover's drawn drop",
            drawn(drop.color),
            [0.0, 0.0, 0.0, if light { 0.16 } else { 0.6 }],
        );
        assert_eq!(
            (
                f32::from(drop.offset.x),
                f32::from(drop.offset.y),
                f32::from(drop.blur_radius),
                f32::from(drop.spread_radius),
            ),
            (0.0, 4.0, 6.0, -2.0),
            "{name}: a popover's drawn drop"
        );
        // On the light theme a popover's rim is the accent at 0.3 (the stylesheet's 0.5), and a
        // keycap on a raised surface has a face lighter than it, white to #eceef1, with a firmer
        // shadow; on the dark themes a raised keycap is the footer's.
        let raised = crate::ui::paint::keycap_raised(light);
        if light {
            let mut rim = s.colour("--accent");
            rim[3] = 0.5;
            same("v0.4.8's popover rim", s.colour("--menu-rim"), rim);
            let crate::ui::paint::Layer::Radial { stops, .. } = raised else {
                panic!("{name}: a raised keycap's face is not radial");
            };
            let rgb: Vec<[u8; 3]> = stops.iter().map(|one| one.rgb).collect();
            assert_eq!(rgb, [[0xff, 0xff, 0xff], [0xec, 0xee, 0xf1]], "{name}");
            same(
                "a raised keycap's shadow",
                drawn(c.keycap_drop_raised),
                [0.0, 0.0, 0.0, 0.16],
            );
        } else {
            assert_eq!(raised, crate::ui::paint::keycap(false), "{name}");
            assert_eq!(c.keycap_drop_raised, c.keycap_drop, "{name}");
        }
        // The page the list runs on under the foot's capsules.
        same("the fade", drawn(c.fade), s.colour("--window-fill"));
        // A keycap's face is its radial gradient: the same ellipse, the same two stops.
        let crate::ui::paint::Layer::Radial {
            radii,
            centre,
            stops,
        } = crate::ui::paint::keycap(light)
        else {
            panic!("{name}: a keycap's face is not radial");
        };
        let written = s.value("--keycap");
        let (function, arguments) = call(written.trim()).expect("a gradient");
        assert_eq!(function, "radial-gradient");
        let parts = split_top(arguments, ',');
        let shape: Vec<f64> = words(&parts[0])
            .iter()
            .filter(|word| *word != "at")
            .map(|word| percentage(word).unwrap().unwrap() / 100.0)
            .collect();
        let ours = [radii.0, radii.1, centre.0, centre.1].map(f64::from);
        assert!(
            shape.iter().zip(ours).all(|(a, b)| (a - b).abs() < 1e-6),
            "{name}: the keycap's ellipse {shape:?} against {ours:?}"
        );
        for (one, theirs) in stops.iter().zip(s.stops("--keycap")) {
            let [r, g, b] = one.rgb.map(|c| f64::from(c) / 255.0);
            same(
                &format!("{name}: a keycap's stop"),
                [r, g, b, f64::from(one.alpha)],
                theirs,
            );
        }
        // The window's inner edge (`--bevel-window`): one hairline all the way round.
        same(
            &format!("{name}: the window's bevel"),
            drawn(c.hairline),
            s.layers("--bevel-window")[0],
        );
        // The backdrop's tint: the light theme's is `--core-background`; every dark one's is
        // v0.4.8's (10, 10, 11), a step under frost's `--core-background` #0c0c0d as v0.4.8's
        // Rust tinted every dark theme.
        let core = bytes(s.colour("--core-background"));
        let tint = theme.tint();
        if light {
            assert_eq!([tint.0, tint.1, tint.2], core[..3]);
        } else {
            if theme == Theme::Frost {
                assert_eq!(core, [12, 12, 13, 255]);
            }
            assert_eq!(tint, (10, 10, 11), "{name}");
        }
    }
}

/// `top` laid over `under`, straight alpha, as a browser composites a background image over a
/// background colour.
fn laid(top: Rgba, under: Rgba) -> Rgba {
    let alpha = top[3] + under[3] * (1.0 - top[3]);
    let mut out = [0.0; 4];
    if alpha > 0.0 {
        for at in 0..3 {
            out[at] = (top[at] * top[3] + under[at] * under[3] * (1.0 - top[3])) / alpha;
        }
    }
    out[3] = alpha;
    out
}

/// The light off a glazed surface's top and foot, as the stylesheet's `--sheen` writes it: a
/// one-rectangle image of white at 3 % on the dark themes, a white gradient on the light.
fn sheen_of(s: &Sheet) -> (Rgba, Rgba) {
    let value = s.value("--sheen");
    if value.starts_with("url(") {
        assert!(
            value.contains("fill='white'") && value.contains("fill-opacity='0.03'"),
            "{}: a sheen this does not read: {value}",
            s.theme
        );
        let white = [1.0, 1.0, 1.0, 0.03];
        return (white, white);
    }
    let stops = s.stops("--sheen");
    assert_eq!(stops.len(), 2, "{}: a sheen of two stops", s.theme);
    (stops[0], stops[1])
}

/// Every colour of the glaze is its token in the stylesheet: a control's, a tooltip's and a
/// popover's face with the light over it, the edge, the rim and the highlight, lit and not, and
/// the one strength they are drawn at.
#[test]
fn the_glaze_is_v048s_on_every_theme() {
    for (theme, name) in THEMES {
        let g = row_colours(theme, 1.0).glaze;
        let s = Sheet::of(name);
        let (top, foot) = sheen_of(&s);
        let faced = |what: &str, drawn_face: (Hsla, Hsla), base: Rgba| {
            same(
                &format!("{name}: {what}'s top"),
                drawn(drawn_face.0),
                laid(top, base),
            );
            same(
                &format!("{name}: {what}'s foot"),
                drawn(drawn_face.1),
                laid(foot, base),
            );
        };
        faced(
            "a control",
            g.control,
            s.rule(".sill-glaze", "background-color"),
        );
        // A tooltip and a popover on a whole base: opaque, where the stylesheet's is 92 %.
        let whole = s.with("--menu-base", "var(--core-secondary-background)");
        faced(
            "a tooltip",
            g.card,
            whole
                .with("--glaze-base", "var(--menu-base)")
                .rule(".sill-glaze", "background-color"),
        );
        faced(
            "a popover",
            g.menu,
            whole.rule(".sill-menu", "background-color"),
        );
        faced("the unset chip", g.unset, s.colour("--accent-fill"));
        let pairs = [
            ("the edge", g.edge, s.layers("--glaze-edge")[0]),
            ("the ring", g.ring, s.colour("--glaze-ring")),
            ("the lit ring", g.ring_lit, s.colour("--glaze-ring-lit")),
            ("the fall inside", g.inner, s.colour("--glaze-inner")),
            ("the bounce", g.bounce, s.colour("--glaze-bounce")),
            ("the lift", g.lift, s.colour("--glaze-lift")),
            ("the highlight", g.spec, s.colour("--glaze-spec")),
            (
                "the lit highlight",
                g.spec_lit,
                s.colour("--glaze-spec-lit"),
            ),
            (
                "the soft highlight",
                g.spec_soft,
                s.colour("--glaze-spec-soft"),
            ),
            // The light theme's rim is the accent at 0.3, where the stylesheet's is 0.5.
            (
                "a popover's rim",
                g.menu_rim,
                if is_light(theme) {
                    s.with("--menu-rim", "rgba(var(--accent-rgb), 0.30)")
                        .colour("--menu-rim")
                } else {
                    s.colour("--menu-rim")
                },
            ),
            ("its fall inward", g.menu_inner, s.colour("--menu-inner")),
            ("its highlight", g.menu_spec, s.colour("--menu-spec")),
            (
                "its soft highlight",
                g.menu_spec_soft,
                s.colour("--menu-spec-soft"),
            ),
        ];
        for (what, native, css) in pairs {
            same(&format!("{name}: {what}"), drawn(native), css);
        }
        let strength: f64 = s.value("--glaze-opacity").parse().expect("a number");
        assert!(
            (f64::from(g.opacity) - strength).abs() < 1e-6,
            "{name}: the glaze at {}, the stylesheet's {strength}",
            g.opacity
        );
    }
}

/// A gradient's colour at `t`, premultiplied, between `stops` (position, straight RGBA) as a
/// browser interpolates them (`premultiplied`) or as tiny-skia does (straight, then multiplied).
fn along(stops: &[(f64, Rgba)], t: f64, premultiplied: bool) -> Rgba {
    let multiply = |c: Rgba| [c[0] * c[3], c[1] * c[3], c[2] * c[3], c[3]];
    let first = stops.first().expect("stops");
    if t <= first.0 {
        return multiply(first.1);
    }
    for pair in stops.windows(2) {
        let ((a, ca), (b, cb)) = (pair[0], pair[1]);
        if t <= b {
            let f = if b > a { (t - a) / (b - a) } else { 1.0 };
            let lerp = |x: Rgba, y: Rgba| [0, 1, 2, 3].map(|at| x[at] + (y[at] - x[at]) * f);
            return if premultiplied {
                lerp(multiply(ca), multiply(cb))
            } else {
                multiply(lerp(ca, cb))
            };
        }
    }
    multiply(stops.last().expect("stops").1)
}

/// The chroma washes are the stylesheet's `--chroma`, layer by layer: the same shapes, and the
/// same colour all along each gradient at chroma strengths 0.5, 1 and 2, within a level.
#[test]
fn the_chroma_washes_are_v048s() {
    use crate::ui::paint::{chroma, Layer};
    for (theme, name) in THEMES {
        let Some(layers) = chroma(theme) else {
            let value = Sheet::of(name).value("--chroma");
            assert_eq!(
                value.trim(),
                "none",
                "{name} has a wash the launcher does not draw"
            );
            continue;
        };
        for strength in [0.5, 1.0, 2.0] {
            let s = Sheet::of(name).with("--chroma-strength", &strength.to_string());
            let css = split_top(&s.value("--chroma"), ',');
            assert_eq!(css.len(), layers.len(), "{name}: the number of layers");
            for (at, (written, layer)) in css.iter().zip(&layers).enumerate() {
                let (function, arguments) = call(written.trim()).expect("a gradient");
                let parts = split_top(arguments, ',');
                let shape = words(&parts[0]);
                let share = |word: &str| percentage(word).unwrap().unwrap() / 100.0;
                let stops: Vec<crate::ui::paint::Stop> = match layer {
                    Layer::Radial {
                        radii,
                        centre,
                        stops,
                    } => {
                        assert_eq!(function, "radial-gradient", "{name} layer {at}");
                        assert_eq!(shape[0], "ellipse");
                        let close = |a: f64, b: f32| (a - f64::from(b)).abs() < 1e-6;
                        assert!(
                            close(share(&shape[1]), radii.0)
                                && close(share(&shape[2]), radii.1)
                                && close(share(&shape[4]), centre.0)
                                && close(share(&shape[5]), centre.1),
                            "{name} layer {at}: the shape {shape:?}"
                        );
                        stops.clone()
                    }
                    Layer::Down { stops } => {
                        assert_eq!(
                            (function, parts[0].trim()),
                            ("linear-gradient", "180deg"),
                            "{name} layer {at}"
                        );
                        stops.clone()
                    }
                };
                let ours: Vec<(f64, Rgba)> = crate::ui::paint::expanded(&stops, strength as f32)
                    .into_iter()
                    .map(|(place, rgba)| (f64::from(place), rgba.map(f64::from)))
                    .collect();
                let theirs: Vec<(f64, Rgba)> = parts[1..]
                    .iter()
                    .map(|part| {
                        let stop = words(part);
                        let (place, paint) = stop.split_last().expect("a stop");
                        (
                            share(place),
                            colour(&paint.join(" ")).expect("a stop's colour"),
                        )
                    })
                    .collect();
                // Within half a level of eight bits: the launcher's stops, cut finely and mixed
                // straight as tiny-skia mixes them, against the browser's premultiplied mix.
                for step in 0..=100 {
                    let t = f64::from(step) / 100.0;
                    let (a, b) = (along(&ours, t, false), along(&theirs, t, true));
                    assert!(
                        a.iter().zip(b).all(|(x, y)| ((x - y) * 255.0).abs() <= 0.5),
                        "{name} layer {at} at {t} and strength {strength}: {:?} against {:?}",
                        bytes(a),
                        bytes(b)
                    );
                }
            }
        }
    }
}

/// Spectral's colours are its tokens in the stylesheet (`[data-theme="spectral"]`):
/// the surfaces, the inks, the ring, the lit edge, the slab, the tiles and the fringe's
/// five colours, with the window's smoked glass opacity scaling smoothly with `glass_strength`.
#[test]
fn the_spectral_colours_are_its_tokens() {
    let s = Sheet::of("spectral");
    for glass in GLASS {
        let c = row_colours(Theme::Spectral, glass as f32);
        let p = c.spectral.expect("Spectral's own colours");
        // The window's own steps are laid over its surface, and land on their tokens there.
        let surface = s.colour("--surface");
        let on_surface = |colour: Hsla| laid(drawn(colour), surface);
        let laid_pairs = [
            ("the fade under the foot", c.fade, "--chin"),
            ("the line under the search row", c.hairline, "--hairline"),
            ("the selected row, flat", c.selected, "--selected-fill"),
            ("a row under the pointer", c.hover, "--hover-fill"),
            ("a lettered face", c.tile, "--elevated"),
        ];
        for (what, native, token) in laid_pairs {
            same(
                &format!("spectral: {what} over the surface"),
                on_surface(native),
                s.colour(token),
            );
            assert!(native.a < 1.0, "{what} is not laid over the surface");
        }
        let tint = s.colour("--glass-tint");
        let expected_opacity = 1.0 - (1.0 - s.number("--glass-opacity")) * glass;
        same(
            "the window's smoked glass",
            drawn(c.fill),
            [tint[0], tint[1], tint[2], expected_opacity],
        );
        let solid = crate::ui::theme::spectral_colours(false);
        same("the window's surface, solid", drawn(solid.fill), surface);
        assert_eq!(
            Theme::Spectral.tint_alpha(232),
            0,
            "the compositor's blur carries a tint under the page's glass"
        );
        let selected = s.number("--selected-opacity");
        same("the slab", drawn(p.slab), [1.0, 1.0, 1.0, selected]);
        same(
            "the slab's edge",
            drawn(p.slab_edge),
            [1.0, 1.0, 1.0, s.number("--selected-edge")],
        );
        let pairs = [
            ("titles and the query", c.text, "--text-1"),
            ("a row's source and kind", c.meta, "--text-2"),
            ("the footer's words", c.footer, "--text-2"),
            ("the magnifier", c.lead, "--text-3"),
            ("headings", p.heading, "--text-3"),
            ("the ring", p.border, "--border"),
            ("the splits", c.hairline_strong, "--border"),
            ("the scrollbar's thumb", c.thumb, "--border"),
            ("the lit top edge", p.edge_lit, "--edge-lit"),
            ("a popover", c.menu_fill, "--elevated"),
            ("a keycap's face", p.elevated, "--elevated"),
            ("matched letters", c.matched, "--light"),
            ("light", p.light, "--light"),
            ("a keycap's legend", p.legend, "--legend"),
            ("a lettered face's letter", c.tile_text, "--legend"),
            ("a tile's top", p.tile.0, "--tile-face-top"),
            ("a tile's foot", p.tile.1, "--tile-face-foot"),
            ("a tile's glyph", p.tile_glyph, "--tile-glyph"),
            ("the update chip's words", p.info_text, "--info-text"),
            ("the canvas under a card's scrim", p.canvas, "--canvas"),
            ("the window's surface, solid", p.surface, "--surface"),
            ("a card's Cancel face", p.selected_fill, "--selected-fill"),
            ("a card's button under the pointer", p.button_hover, "--button-hover"),
            ("a card's face", c.card.face, "--elevated"),
            ("a card's ring", c.card.ring, "--border"),
            ("a card's lit top edge", c.card.lit, "--edge-lit"),
            ("a card's title", c.card.title, "--text-1"),
            ("a card's text", c.card.text, "--text-2"),
            ("a card's countdown", c.card.note, "--text-3"),
            ("a card's Cancel words", c.card.quiet_words, "--text-1"),
            ("a card's destructive words", c.card.danger_words, "--danger-text"),
            ("cyan", p.fringe[0], "--spectral-cyan"),
            ("violet", p.fringe[1], "--spectral-violet"),
            ("magenta", p.fringe[2], "--spectral-magenta"),
            ("amber", p.fringe[3], "--spectral-amber"),
            ("warm red", p.fringe[4], "--spectral-red"),
        ];
        let wrong: Vec<String> = pairs
            .into_iter()
            .filter(|(_, native, token)| !alike(drawn(*native), s.colour(token)))
            .map(|(what, native, token)| {
                format!(
                    "{what}: drawn {:?}, {token} {:?}",
                    bytes(drawn(native)),
                    bytes(s.colour(token))
                )
            })
            .collect();
        assert!(wrong.is_empty(), "spectral at glass {glass}:\n{}", wrong.join("\n"));
        for (what, colour) in [("text", c.text), ("secondary", c.meta), ("headings", p.heading)] {
            assert_eq!(colour.a, 1.0, "{what} is not opaque");
        }
    }
    assert_eq!(s.value("--text-row-meta").trim(), "13px");
    // The material's tokens, each the stylesheet's.
    let m = crate::ui::material::MATERIAL;
    let numbers = [
        ("--glass-opacity", m.glass.opacity),
        ("--light-intensity", m.light.intensity),
        ("--light-position", m.light.position),
        ("--light-spread", m.light.spread),
        ("--light-falloff", m.light.falloff),
        ("--bottom-reflection", m.bottom_reflection),
        ("--grain-scale", m.grain_scale),
        ("--grain-intensity", m.grain_intensity),
        ("--grain-density", m.grain_density),
        ("--spectral-intensity", m.spectral_intensity),
        ("--spectral-spread", m.spectral_spread),
        ("--bevel-thickness", m.bevel_thickness),
        ("--selected-opacity", m.selected_opacity),
        ("--selected-edge", m.selected_edge),
        ("--row-radius", m.radii.row),
        ("--tile-radius", m.radii.tile),
        ("--popover-radius", m.radii.popover),
        ("--key-radius", m.radii.key),
        ("--capsule-radius", crate::ui::foot::CAPSULE_RADIUS),
        ("--capsule-control-radius", crate::ui::foot::CAPSULE_CONTROL_RADIUS),
        ("--foot-room", crate::ui::foot::FOOT_ROOM),
        ("--launcher-window-radius", crate::ui::launcher::WINDOW_RADIUS),
        ("--widget-card-radius", crate::ui::cards::WIDGET_CARD_RADIUS),
    ];
    let wrong: Vec<String> = numbers
        .into_iter()
        .filter(|(token, native)| (s.number(token) - f64::from(*native)).abs() > 1e-6)
        .map(|(token, native)| format!("{token}: drawn {native}, the sheet {}", s.value(token)))
        .collect();
    assert!(wrong.is_empty(), "the material:\n{}", wrong.join("\n"));
    same(
        "the glass's tint",
        s.colour("--glass-tint"),
        drawn(Hsla::from(gpui_kit::rgb(m.glass.tint))),
    );
    assert_eq!(
        crate::ui::launcher::SPECTRAL_META_SIZE,
        13.0,
        "a row's source and kind are drawn at --text-row-meta"
    );
}

/// The tracking the launcher sets is the stylesheet's: `--track-tight` on the query and an
/// answer's title, `--track-micro` on an alias chip.
#[test]
fn the_tracking_is_v048s() {
    use crate::ui::launcher::{TRACK_MICRO, TRACK_TIGHT};
    let s = Sheet::of("frost");
    let em = |token: &str| -> f32 {
        let value = s.value(token);
        value
            .trim()
            .strip_suffix("em")
            .and_then(|n| n.parse().ok())
            .unwrap_or_else(|| panic!("{token}: not ems: {value}"))
    };
    assert_eq!(TRACK_TIGHT, em("--track-tight"));
    assert_eq!(TRACK_MICRO, em("--track-micro"));
}
