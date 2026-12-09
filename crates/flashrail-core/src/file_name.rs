//! How saved screenshots and recordings are named.
//!
//! A pattern is text with tokens in braces:
//! `{yyyy}`, `{MM}`, `{dd}`, `{HH}`, `{mm}`, `{ss}`, `{date}`, `{time}`,
//! `{app}`, `{title}`, `{w}`, `{h}`, `{n}`.
//! Unknown tokens stay literal; illegal Windows/POSIX characters and empty-token
//! duplicate separators are stripped cleanly, falling back to `DEFAULT_PATTERN`.

use chrono::{DateTime, Datelike, Local, Timelike};

/// The default name: `flashrail_20261119_114207` or `snapflare_20261119_114207`.
/// Matches Snapflare's canonical default pattern so Settings presets align 1:1.
pub const DEFAULT_PATTERN: &str = "snapflare_{yyyy}{MM}{dd}_{HH}{mm}{ss}";

/// Presets shown in Settings chips: `(label, pattern)`.
pub const PRESETS: [(&str, &str); 3] = [
    ("Snapflare", DEFAULT_PATTERN),
    ("DATE", "{date} {time}"),
    ("APP + DATE", "{app} {date} {time}"),
];

/// Longest stem (without extension) produced by a pattern.
pub const MAX_LEN: usize = 120;

/// Metadata available when rendering a file name.
#[derive(Debug, Clone)]
pub struct NameFacts {
    pub now: DateTime<Local>,
    pub app: String,
    pub title: String,
    pub w: u32,
    pub h: u32,
}

impl NameFacts {
    /// Timestamp and dimensions only (fullscreen shots or recordings).
    pub fn at(now: DateTime<Local>, w: u32, h: u32) -> NameFacts {
        NameFacts {
            now,
            app: String::new(),
            title: String::new(),
            w,
            h,
        }
    }

    /// [`NameFacts::at`] the current local time.
    pub fn now(w: u32, h: u32) -> NameFacts {
        NameFacts::at(Local::now(), w, h)
    }
}

/// Returns the preset index in [`PRESETS`] matching `pattern`, if any.
pub fn preset_index(pattern: &str) -> Option<usize> {
    PRESETS.iter().position(|(_, p)| *p == pattern)
}

/// Fills tokens in `pattern` using `f` and counter `n`, then sanitizes for disk.
pub fn render_numbered(pattern: &str, f: &NameFacts, n: u32) -> String {
    let d = f.now;
    let mut out = String::with_capacity(pattern.len() + 16);
    let mut rest = pattern;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            out.push_str(&rest[open..]);
            rest = "";
            break;
        };
        let token = &after[..close];
        let value = match token {
            "yyyy" => Some(format!("{:04}", d.year())),
            "MM" => Some(format!("{:02}", d.month())),
            "dd" => Some(format!("{:02}", d.day())),
            "HH" => Some(format!("{:02}", d.hour())),
            "mm" => Some(format!("{:02}", d.minute())),
            "ss" => Some(format!("{:02}", d.second())),
            "date" => Some(format!("{:04}-{:02}-{:02}", d.year(), d.month(), d.day())),
            "time" => Some(format!(
                "{:02}-{:02}-{:02}",
                d.hour(),
                d.minute(),
                d.second()
            )),
            "app" => Some(f.app.clone()),
            "title" => Some(f.title.clone()),
            "w" => Some(f.w.to_string()),
            "h" => Some(f.h.to_string()),
            "n" => Some(n.to_string()),
            _ => None,
        };
        match value {
            Some(v) => out.push_str(&v),
            None => {
                out.push('{');
                out.push_str(token);
                out.push('}');
            }
        }
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    let clean = sanitize(&out);
    if clean.is_empty() && pattern != DEFAULT_PATTERN {
        return render_numbered(DEFAULT_PATTERN, f, n);
    }
    clean
}

/// Renders `pattern` with counter `1`.
pub fn render(pattern: &str, f: &NameFacts) -> String {
    render_numbered(pattern, f, 1)
}

/// Whether `pattern` contains the `{n}` counter token.
pub fn has_counter(pattern: &str) -> bool {
    pattern.contains("{n}")
}

/// Cleans a rendered stem so it is valid on Windows and POSIX filesystems.
pub fn sanitize(s: &str) -> String {
    const SEPARATORS: [char; 3] = [' ', '_', '-'];
    let mut out = String::with_capacity(s.len());
    let mut prev: Option<char> = None;
    for c in s.chars() {
        if c.is_control() || matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
            continue;
        }
        if SEPARATORS.contains(&c) && (prev == Some(c) || prev.is_none()) {
            continue;
        }
        out.push(c);
        prev = Some(c);
    }
    let mut out: String = out
        .trim_end_matches(|c: char| SEPARATORS.contains(&c) || c == '.')
        .to_owned();
    if out.chars().count() > MAX_LEN {
        out = out.chars().take(MAX_LEN).collect();
        out = out
            .trim_end_matches(|c: char| SEPARATORS.contains(&c) || c == '.')
            .to_owned();
    }
    let stem = out.split('.').next().unwrap_or("").to_ascii_uppercase();
    const RESERVED: [&str; 22] = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    if RESERVED.contains(&stem.as_str()) {
        out.push('_');
    }
    out
}

/// Maximum collision retries before giving up.
pub const CLAIM_TRIES: u32 = 9999;

/// Computes candidate file stem `i` (1-based), incrementing `{n}` or appending ` (i)`.
pub fn candidate(pattern: &str, facts: &NameFacts, i: u32) -> String {
    let counted = if has_counter(pattern) {
        Some(render_numbered(pattern, facts, i))
    } else {
        None
    };
    match counted {
        Some(s) if i == 1 || s != render_numbered(pattern, facts, i - 1) => s,
        _ if i == 1 => render(pattern, facts),
        _ => format!("{} ({i})", render(pattern, facts)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn facts() -> NameFacts {
        NameFacts {
            now: Local.with_ymd_and_hms(2026, 11, 19, 11, 42, 7).unwrap(),
            app: "Chrome".into(),
            title: "Docs: notes/1".into(),
            w: 1280,
            h: 720,
        }
    }

    #[test]
    fn the_default_renders_the_old_name() {
        assert_eq!(
            render(DEFAULT_PATTERN, &facts()),
            "snapflare_20261119_114207"
        );
        assert_eq!(render("{date} {time}", &facts()), "2026-11-19 11-42-07");
        assert_eq!(
            render("{app} {date} {time}", &facts()),
            "Chrome 2026-11-19 11-42-07"
        );
        assert_eq!(render("{w}x{h}", &facts()), "1280x720");
    }

    #[test]
    fn empty_tokens_leave_no_stray_separators() {
        let mut f = facts();
        f.app.clear();
        f.title.clear();
        assert_eq!(render("{app} {date} {time}", &f), "2026-11-19 11-42-07");
        assert_eq!(render("{date} - {app}", &f), "2026-11-19");
        assert_eq!(render("{date}_{app}_{title}", &f), "2026-11-19");
        assert_eq!(render("{date} {app} {time}", &f), "2026-11-19 11-42-07");
        assert_eq!(
            render("{date} - {app}", &facts()),
            "2026-11-19 - Chrome",
            "a chosen dash stays"
        );
        assert_eq!(
            render("{app}", &f),
            "snapflare_20261119_114207",
            "empty falls back to the default"
        );
    }

    #[test]
    fn illegal_characters_and_reserved_names_are_cleaned() {
        assert_eq!(render("{title}", &facts()), "Docs notes1");
        assert_eq!(sanitize("a:b*c?d\"e<f>g|h\\i/j"), "abcdefghij");
        assert_eq!(sanitize("  name.  "), "name");
        assert_eq!(sanitize("CON"), "CON_");
        assert_eq!(sanitize("nul.txt"), "nul.txt_");
        assert_eq!(sanitize(&"x".repeat(200)).len(), MAX_LEN);
        assert_eq!(
            render("{nope} {date}", &facts()),
            "{nope} 2026-11-19",
            "unknown tokens stay"
        );
        assert_eq!(render("half {date", &facts()), "half {date");
    }

    #[test]
    fn now_carries_the_size_and_no_app_or_title() {
        let before = Local::now();
        let f = NameFacts::now(640, 480);
        assert!(f.now >= before && f.now <= Local::now());
        assert_eq!((f.w, f.h), (640, 480));
        assert!(f.app.is_empty() && f.title.is_empty());
    }

    #[test]
    fn presets_are_found_by_pattern() {
        assert_eq!(preset_index(DEFAULT_PATTERN), Some(0));
        assert_eq!(preset_index("{date} {time}"), Some(1));
        assert_eq!(preset_index("mine {n}"), None);
    }
}
