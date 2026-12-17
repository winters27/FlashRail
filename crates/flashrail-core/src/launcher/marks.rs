//! What a row's icon slot draws, and the drawings Flashrail keeps for its own marks.
//!
//! The choice is v0.4.8's, first match winning: an emoji's own character, a colour answer's
//! swatch, a calculator answer's equals sign, one of Flashrail's own marks on its coloured tile, a
//! glyph the row carries, a settings panel's mark, and otherwise the icon of the file the row
//! opens, asked for once and drawn as a lettered tile when there is none. The drawings are
//! Phosphor's path data on a 256-unit box, read from the tables v0.4.8's window drew from.

use std::collections::HashMap;
use std::sync::OnceLock;

/// What a row's icon slot draws.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Icon {
    /// The emoji itself, at the glyph size.
    Emoji(String),
    /// A colour answer's colour, filling the slot.
    Swatch { r: u8, g: u8, b: u8, a: u8 },
    /// A calculator answer.
    Equals,
    /// One of Flashrail's marks, by name, white on its tile ([`Marks::mark`]).
    Tile(String),
    /// A character or two the row carries as its icon, at the glyph size.
    Glyph(String),
    /// The icon of the file at `path`, asked for; until it answers the slot is empty, and with
    /// no icon it is the lettered tile of `letter`.
    File { path: String, letter: String },
    /// The lettered tile: the title's first character on a quiet tile.
    Letter(String),
}

impl Default for Icon {
    fn default() -> Self {
        Icon::Letter("?".to_string())
    }
}

/// One of Flashrail's marks: its name, its tile's hue, and its drawing (empty when the table has
/// none, drawn as the bare tile).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mark {
    pub name: String,
    pub hue: Hue,
    pub path: &'static str,
}

/// The fourteen tile hues.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Hue {
    Red,
    Orange,
    Amber,
    Olive,
    Green,
    Teal,
    Cyan,
    Blue,
    Indigo,
    Violet,
    Magenta,
    Rose,
    Brown,
    Slate,
}

impl Hue {
    /// The hue a table names, by its name in `theme.css`'s `--tile-<hue>`.
    pub fn named(name: &str) -> Option<Hue> {
        Some(match name {
            "red" => Hue::Red,
            "orange" => Hue::Orange,
            "amber" => Hue::Amber,
            "olive" => Hue::Olive,
            "green" => Hue::Green,
            "teal" => Hue::Teal,
            "cyan" => Hue::Cyan,
            "blue" => Hue::Blue,
            "indigo" => Hue::Indigo,
            "violet" => Hue::Violet,
            "magenta" => Hue::Magenta,
            "rose" => Hue::Rose,
            "brown" => Hue::Brown,
            "slate" => Hue::Slate,
            _ => return None,
        })
    }
}

/// The tables v0.4.8's window drew from: the marks' drawings and the action panel's outlines,
/// generated from Phosphor 2.1.1 (MIT), and the hue each mark's tile takes. One copy of each,
/// read where the web launcher reads it.
const SETTINGS_SOURCE: &str = include_str!("../../../../src/lib/components/glyphs.ts");
const ACTION_SOURCE: &str = include_str!("../../../../src/lib/components/marks.ts");
const HUE_SOURCE: &str = include_str!("../../../../src/lib/components/SettingsIcon.svelte");

/// The AI providers' marks (`@lobehub/icons-static-svg`, MIT, vendored into v0.4.8's `AiMark`).
const AI_SOURCE: &str = include_str!("../../../../src/lib/components/settings/AiMark.svelte");

/// `markup` with its `<!-- -->` comments taken out.
fn uncommented(markup: &str) -> String {
    let mut out = String::with_capacity(markup.len());
    let mut rest = markup;
    while let Some(open) = rest.find("<!--") {
        out.push_str(&rest[..open]);
        match rest[open..].find("-->") {
            Some(close) => rest = &rest[open + close + 3..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

/// Each branch of `AiMark`'s `{#if name === "..."}` chain inside its `<svg>`: the provider id
/// and the markup drawn for it; the `{:else}` branch, drawn for a provider with no mark, is
/// under the empty id.
fn ai_branches(source: &str) -> HashMap<String, String> {
    let mut found = HashMap::new();
    let Some(open) = source.find("<svg") else {
        return found;
    };
    let body = &source[open..];
    let (Some(start), Some(end)) = (body.find('>'), body.find("</svg>")) else {
        return found;
    };
    let mut current: Option<String> = None;
    let mut markup = String::new();
    for line in body[start + 1..end].lines() {
        let trimmed = line.trim();
        let named = trimmed
            .strip_prefix("{#if name === \"")
            .or_else(|| trimmed.strip_prefix("{:else if name === \""));
        let next = match named {
            Some(rest) => Some(Some(rest.split('"').next().unwrap_or("").to_string())),
            None if trimmed == "{:else}" => Some(Some(String::new())),
            None if trimmed == "{/if}" => Some(None),
            None => None,
        };
        match next {
            Some(name) => {
                if let Some(done) = current.take() {
                    found.insert(done, uncommented(&markup).trim().to_string());
                }
                markup.clear();
                current = name;
            }
            None if current.is_some() => {
                markup.push_str(line);
                markup.push('\n');
            }
            None => {}
        }
    }
    found
}

/// The provider `id`'s mark among `marks` (`AiMark`'s branches) as an SVG `size` points square,
/// its monochrome parts in `ink`; a provider with no mark of its own gets the plain one.
fn ai_mark_of(marks: &HashMap<String, String>, id: &str, ink: (u8, u8, u8), size: u32) -> String {
    let inner = marks
        .get(id)
        .or_else(|| {
            crate::ai::catalog::Service::of_id(id)
                .and_then(crate::ai::catalog::Service::preset_id)
                .and_then(|preset| marks.get(preset))
        })
        .or_else(|| marks.get(""))
        .map(String::as_str)
        .unwrap_or("");
    let (r, g, b) = ink;
    // A gradient is named by an id that must be unique in its document; this one is alone.
    let inner = inner
        .replace("currentColor", &format!("#{r:02x}{g:02x}{b:02x}"))
        .replace("{uid}", "mark");
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{size}\" height=\"{size}\" \
         viewBox=\"0 0 24 24\" fill=\"none\">{inner}</svg>"
    )
}

/// The entries of `export const <table>: ... = { ... };` in `source`: `"name": "value"` with
/// the value on the name's line or the next, or `name: "value"`.
pub fn entries<'a>(source: &'a str, table: &str) -> Vec<(&'a str, &'a str)> {
    let opening = format!("export const {table}:");
    let Some(start) = source.find(&opening) else {
        return Vec::new();
    };
    let body = &source[start..];
    let Some(open) = body.find("= {") else {
        return Vec::new();
    };
    let body = &body[open + 3..];
    let mut found = Vec::new();
    let mut pending: Option<&str> = None;
    for line in body.lines() {
        let line = line.trim();
        if line == "};" {
            break;
        }
        if line.is_empty()
            || line.starts_with("//")
            || line.starts_with('*')
            || line.starts_with("/*")
        {
            continue;
        }
        let quoted = quoted_strings(line);
        match (pending.take(), quoted.as_slice()) {
            (Some(key), [value, ..]) => found.push((key, *value)),
            (None, [key, value, ..]) => found.push((*key, *value)),
            (None, [key]) if line.ends_with(':') => pending = Some(key),
            _ => {
                // A bare key with an unquoted name, `general: "slate",` style.
                if let Some((key, rest)) = line.split_once(':') {
                    if let [value, ..] = quoted_strings(rest).as_slice() {
                        found.push((key.trim(), *value));
                    }
                }
            }
        }
    }
    found
}

/// The double-quoted strings on `line`, in order, without their quotes.
fn quoted_strings(line: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut rest = line;
    while let Some(open) = rest.find('"') {
        let after = &rest[open + 1..];
        let Some(close) = after.find('"') else {
            break;
        };
        found.push(&after[..close]);
        rest = &after[close + 1..];
    }
    found
}

/// The tables, each read from its text the first time it is wanted: whoever draws the marks
/// holds one.
#[derive(Default)]
pub struct Marks {
    settings: OnceLock<HashMap<&'static str, &'static str>>,
    outlines: OnceLock<HashMap<&'static str, &'static str>>,
    hues: OnceLock<HashMap<&'static str, Hue>>,
    ai: OnceLock<HashMap<String, String>>,
}

impl Marks {
    /// The drawings of Flashrail's own marks, by name.
    fn settings(&self) -> &HashMap<&'static str, &'static str> {
        self.settings.get_or_init(|| {
            entries(SETTINGS_SOURCE, "SETTINGS_GLYPHS")
                .into_iter()
                .collect()
        })
    }

    /// The outline marks the action panel draws, by mark name.
    fn outlines(&self) -> &HashMap<&'static str, &'static str> {
        self.outlines
            .get_or_init(|| entries(ACTION_SOURCE, "GLYPHS").into_iter().collect())
    }

    /// The hue of each mark's tile, by mark name.
    fn hues(&self) -> &HashMap<&'static str, Hue> {
        self.hues.get_or_init(|| {
            entries(HUE_SOURCE, "HUE")
                .into_iter()
                .filter_map(|(name, hue)| Some((name, Hue::named(hue)?)))
                .collect()
        })
    }

    /// Whether the mark `name` is worn by a row that hands the query to something outside the
    /// index (an address, a web search, file search): drawn on the neutral tile in full ink, as a
    /// lettered tile is, rather than on a hue every theme shares.
    pub fn neutral(name: &str) -> bool {
        matches!(name, "browsers" | "websearch" | "files")
    }

    /// Flashrail's mark `name` on its tile; a name the tables do not know is the bare slate tile.
    pub fn mark(&self, name: &str) -> Mark {
        // Phosphor 2.1.1 (MIT) `sliders-horizontal` on a 256-unit box, for FlashRail Settings.
        const SLIDERS_HORIZONTAL: &str = "M40,88H73a32,32,0,0,0,62,0h81a8,8,0,0,0,0-16H135a32,32,0,0,0-62,0H40a8,8,0,0,0,0,16Zm64-24A16,16,0,1,1,88,80,16,16,0,0,1,104,64ZM216,168H199a32,32,0,0,0-62,0H40a8,8,0,0,0,0,16h97a32,32,0,0,0,62,0h17a8,8,0,0,0,0-16Zm-48,24a16,16,0,1,1,16-16A16,16,0,0,1,168,192Z";
        let hue = self.hues().get(name).copied().unwrap_or(match name {
            "storefront" => Hue::Indigo,
            "sliders-horizontal" => Hue::Slate,
            _ => Hue::Slate,
        });
        let path = self
            .settings()
            .get(name)
            .copied()
            .or_else(|| self.outlines().get(name).copied())
            .or_else(|| (name == "sliders-horizontal").then_some(SLIDERS_HORIZONTAL))
            .unwrap_or("");
        Mark {
            name: name.to_string(),
            hue,
            path,
        }
    }

    /// The AI provider `id`'s mark as an SVG `size` points square, its monochrome parts in
    /// `ink`; a provider with no mark of its own gets the plain one.
    pub fn ai_mark(&self, id: &str, ink: (u8, u8, u8), size: u32) -> String {
        ai_mark_of(
            self.ai.get_or_init(|| ai_branches(AI_SOURCE)),
            id,
            ink,
            size,
        )
    }

    pub fn action_outline(&self, icon: &str) -> Option<&'static str> {
        let mark = crate::exthost::icons::resolve_mark(icon).unwrap_or(icon);
        self.outlines().get(mark).copied()
    }

    pub fn outline_by_mark(&self, mark: &str) -> Option<&'static str> {
        self.outlines().get(mark).copied()
    }
}

/// Whether `text` is a glyph to draw as text: at most two characters, and not a name or path.
pub fn is_glyph(text: &str) -> bool {
    let count = text.chars().count();
    (1..=2).contains(&count)
        && !text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// Whether a row of `mode` with no icon of its own still has one to ask for: the kinds whose
/// entrypoint is a file.
fn has_icon(mode: &str, icon: Option<&str>) -> bool {
    icon.is_some()
        || matches!(
            mode,
            "app" | "cli" | "exe" | "setting" | "file" | "folder" | "destination"
        )
}

/// The title's first character, upper case, for a lettered tile; `?` for an empty title.
pub fn letter(title: &str) -> String {
    title
        .trim()
        .chars()
        .next()
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_else(|| "?".to_string())
}

/// What the icon slot draws for a row of `mode` with `icon`, `panel`, `subtitle`,
/// `entrypoint` and `title`.
pub fn icon_of(
    mode: &str,
    icon: Option<&str>,
    panel: Option<&str>,
    subtitle: &str,
    entrypoint: &str,
    title: &str,
) -> Icon {
    if mode == "emoji" {
        return Icon::Emoji(subtitle.to_string());
    }
    if mode == "answer" {
        if let Some(colour) = icon
            .filter(|one| !one.is_empty())
            .and_then(crate::colour::parse)
        {
            return Icon::Swatch {
                r: colour.r,
                g: colour.g,
                b: colour.b,
                a: colour.a.unwrap_or(255),
            };
        }
        return Icon::Equals;
    }
    if let Some(name) = icon.and_then(|one| one.strip_prefix("mark:")) {
        return Icon::Tile(name.to_string());
    }
    if let Some(glyph) = icon.filter(|one| is_glyph(one)) {
        return Icon::Glyph(glyph.to_string());
    }
    if let Some(panel) = panel {
        return Icon::Tile(panel.to_string());
    }
    // Modern Windows Settings (`ms-settings:*`) pages always wear Windows Settings' real
    // gear icon (`SystemSettings.exe`), overriding legacy Control Panel DLL paths even when
    // loaded from a prior `index-cache.json` before background reindex finishes.
    let settings_icon = (mode == "setting"
        && entrypoint
            .trim()
            .get(..12)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("ms-settings:")))
    .then(|| crate::settings_catalog::expand(crate::settings_catalog::SETTINGS_APP));
    let path = settings_icon.as_deref().or(icon).unwrap_or(entrypoint);
    let askable = has_icon(mode, icon)
        && !path.is_empty()
        && !path.starts_with("shell:AppsFolder")
        && !path.starts_with("mark:")
        && !is_glyph(path);
    if askable {
        Icon::File {
            path: path.to_string(),
            letter: letter(title),
        }
    } else {
        Icon::Letter(letter(title))
    }
}

/// The image bytes of an icon cache answer, a `data:` URI: PNG bytes, or `None` for anything
/// that is not a base64 PNG.
pub fn png_of(data_uri: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    let encoded = data_uri.strip_prefix("data:image/png;base64,")?;
    base64::engine::general_purpose::STANDARD
        .decode(encoded.trim())
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_keys_mark_is_its_services() {
        let marks = Marks::default();
        let ink = (10, 20, 30);
        let google = marks.ai_mark("google", ink, 16);
        assert_ne!(google, marks.ai_mark("no-such-service", ink, 16), "google has a mark of its own");
        assert_eq!(marks.ai_mark("google-1797400000", ink, 16), google);
        assert_eq!(marks.ai_mark("openai-5", ink, 16), marks.ai_mark("openai", ink, 16));
    }

    #[test]
    fn every_mark_with_a_hue_has_a_drawing_and_every_hue_is_one_of_the_fourteen() {
        let marks = Marks::default();
        assert!(marks.hues().len() >= 45, "{} hues read", marks.hues().len());
        for name in marks.hues().keys() {
            assert!(
                marks
                    .settings()
                    .get(name)
                    .is_some_and(|path| path.starts_with('M')),
                "{name} has no drawing"
            );
        }
        assert_eq!(marks.mark("files").hue, Hue::Blue);
        assert_eq!(marks.mark("ai").hue, Hue::Violet);
        assert_eq!(marks.mark("transfer").hue, Hue::Slate);
        assert_eq!(marks.mark("no-such-mark").path, "");
    }

    #[test]
    fn an_action_icon_name_is_drawn_as_its_outline() {
        let marks = Marks::default();
        assert!(marks
            .action_outline("Gear")
            .is_some_and(|path| path.starts_with('M')));
        assert!(marks.action_outline("CopyClipboard").is_some());
        assert_eq!(marks.action_outline("NoSuchIcon"), None);
    }

    #[test]
    fn the_icon_slot_takes_the_first_choice_that_fits() {
        let of = |mode, icon, panel, entrypoint| {
            icon_of(mode, icon, panel, "\u{1f525}", entrypoint, "firefox")
        };
        assert_eq!(of("emoji", None, None, ""), Icon::Emoji("\u{1f525}".into()));
        assert_eq!(
            of("answer", Some("#ff8800"), None, ""),
            Icon::Swatch {
                r: 255,
                g: 136,
                b: 0,
                a: 255
            }
        );
        assert_eq!(of("answer", None, None, ""), Icon::Equals);
        assert_eq!(
            of("builtin", Some("mark:confetti"), None, ""),
            Icon::Tile("confetti".into())
        );
        assert_eq!(
            of("view", Some("\u{2728}"), None, ""),
            Icon::Glyph("\u{2728}".into())
        );
        assert_eq!(
            of("flashrail-setting", None, Some("files"), ""),
            Icon::Tile("files".into())
        );
        assert_eq!(
            of("app", None, None, "C:\\x\\firefox.lnk"),
            Icon::File {
                path: "C:\\x\\firefox.lnk".into(),
                letter: "F".into()
            }
        );
        assert_eq!(
            of("app", None, None, "shell:AppsFolder\\Microsoft.Photos"),
            Icon::Letter("F".into()),
            "a store app's entrypoint is no file to ask"
        );
        assert_eq!(
            of("builtin", None, None, "flashrail:reload"),
            Icon::Letter("F".into()),
            "a row whose kind has no file of its own is lettered"
        );
        // A Windows Settings (`ms-settings:`) row resolves to SystemSettings.exe even if a
        // stale cache handed over a legacy Control Panel DLL like `themecpl.dll`.
        assert_eq!(
            of(
                "setting",
                Some(r"C:\Windows\System32\themecpl.dll"),
                None,
                "ms-settings:personalization-start"
            ),
            Icon::File {
                path: crate::settings_catalog::expand(crate::settings_catalog::SETTINGS_APP),
                letter: "F".into()
            }
        );
        // Control Panel rows keep their own icon resource untouched.
        assert_eq!(
            of(
                "setting",
                Some(r"C:\Windows\System32\imageres.dll,-149"),
                None,
                "run:C:\\Windows\\System32\\control.exe\t/name Microsoft.TaskManager"
            ),
            Icon::File {
                path: r"C:\Windows\System32\imageres.dll,-149".into(),
                letter: "F".into()
            }
        );
    }

    #[test]
    fn a_glyph_is_a_character_or_two_and_never_a_name() {
        assert!(is_glyph("\u{2728}"));
        assert!(is_glyph("\u{1f1fa}\u{1f1f8}"));
        assert!(!is_glyph("ab"));
        assert!(!is_glyph("x.png"));
        assert!(!is_glyph(""));
        assert_eq!(letter("  vlc"), "V");
        assert_eq!(letter(""), "?");
    }

    #[test]
    fn a_png_answer_decodes_and_anything_else_is_none() {
        assert_eq!(
            png_of("data:image/png;base64,iVBORw=="),
            Some(vec![0x89, 0x50, 0x4e, 0x47])
        );
        assert_eq!(png_of("data:image/jpeg;base64,AAAA"), None);
        assert_eq!(png_of("data:image/png;base64,***"), None);
    }

    /// Every provider `AiMark` knows has its own mark, read from the component: brand colours
    /// kept, the monochrome marks in the ink asked for, Gemini's gradients named once; a
    /// provider it does not know gets the plain mark. Nothing of Svelte's is left in any.
    #[test]
    fn each_ai_provider_wears_v048s_mark() {
        let ink = (0x12, 0x34, 0x56);
        let marks: Vec<(&str, String)> = [
            "claudeCode",
            "anthropic",
            "openai",
            "google",
            "xai",
            "openrouter",
            "ollama",
            "someone-else",
        ]
        .into_iter()
        .map(|id| (id, Marks::default().ai_mark(id, ink, 14)))
        .collect();
        for (id, svg) in &marks {
            assert!(svg.starts_with("<svg") && svg.ends_with("</svg>"), "{id}");
            assert!(svg.contains("width=\"14\""), "{id}");
            assert!(svg.contains("<path"), "{id}: no drawing");
            for svelte in ["{", "}", "<!--", "currentColor"] {
                assert!(!svg.contains(svelte), "{id}: {svelte} left in {svg}");
            }
        }
        let of = |id: &str| {
            marks
                .iter()
                .find(|(named, _)| *named == id)
                .unwrap()
                .1
                .clone()
        };
        assert!(of("claudeCode").contains("#D97757"));
        assert!(of("openrouter").contains("#C8FF00"));
        assert!(of("anthropic").contains("#123456"));
        assert!(of("google").contains("url(#mark-0)") && of("google").contains("id=\"mark-2\""));
        assert!(of("someone-else").contains("M12 2.6 21.4 8v10.8"));
        let distinct: std::collections::HashSet<&String> = marks.iter().map(|(_, s)| s).collect();
        assert_eq!(distinct.len(), marks.len(), "two providers share a mark");
    }
}
