//! What the launcher puts below the commands for a typed query: the row standing in for files
//! that cannot be searched, the files, open tabs and remembered pages found outside the index,
//! and the offers to open what was typed as an address or a path, then the fallback commands.
//!
//! The order is v0.4.8's: the commands as they were ranked; then, in the same paint, the
//! file-search row when files cannot be searched; then, as soon as they answer, the files, the
//! tabs and the pages, in that order; then the offers, the fallback commands' section always last
//! because it answers anything (D235 a). What answers after the rows below it are on screen lands
//! where nothing in view moves. A blank query gets none of it.

use crate::browsers::Hit;
use crate::files::{FileHit, Missing};
use crate::launcher::rows::{row, Row};
use crate::registry::SearchResult;

/// Whether `query` gets anything below its commands: something other than spaces was typed.
pub fn wanted(query: &str) -> bool {
    !query.trim().is_empty()
}

/// Endings a file name has that are also a country's or a brand's top-level domain, so `readme.md`
/// and `main.rs` are not offered as addresses. `.dev` and `.app` are left out: `web.dev` is an
/// address somebody types far more often than a file of that name.
const FILE_ENDINGS: &[&str] = &[
    "exe", "md", "rs", "ts", "js", "json", "html", "css", "py", "sh", "txt", "log", "zip", "pdf",
    "png", "jpg", "gif", "mp4", "sql", "yml", "yaml", "toml", "lock", "bat", "ps1", "dll", "ini",
    "cfg",
];

/// The Public Suffix List (<https://publicsuffix.org>, Mozilla Public License 2.0), vendored as
/// `vendor/public_suffix_list.dat` (the copy the `publicsuffix` 2.3.0 crate carries) and never
/// fetched at run time: what a typed host must end in to be an address (CB2 M3). Its rules, as
/// `build.rs` sorts them: `com`, `co.uk`, `*.ck` (every label under `ck`), `!www.ck` (an
/// exception to that). The file's hash is pinned by a case.
mod public_suffixes {
    include!(concat!(env!("OUT_DIR"), "/public_suffixes.rs"));
}

fn is_rule(rule: &str) -> bool {
    public_suffixes::PUBLIC_SUFFIXES
        .binary_search(&rule)
        .is_ok()
}

/// Whether `host` (lower case) is a name somebody can register under the Public Suffix List: it
/// ends in a suffix the list knows, as its own top-level label or longer, with at least one more
/// label before that suffix. A host that is itself a suffix (`co.uk`) is not; neither is one
/// whose last label the list does not know (`report.docx`).
fn registrable(host: &str) -> bool {
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 || labels.iter().any(|label| label.is_empty()) {
        return false;
    }
    let last = labels[labels.len() - 1];
    if !is_rule(last) && !is_rule(&format!("*.{last}")) {
        return false;
    }
    // The longest suffix a rule matches, in labels; an exception ends one label shorter.
    let mut suffix = 1;
    for from in (0..labels.len()).rev() {
        let candidate = labels[from..].join(".");
        if is_rule(&format!("!{candidate}")) {
            suffix = labels.len() - from - 1;
            break;
        }
        let wild =
            from + 1 < labels.len() && is_rule(&format!("*.{}", labels[from + 1..].join(".")));
        if is_rule(&candidate) || wild {
            suffix = labels.len() - from;
        }
    }
    labels.len() > suffix
}

/// Whether `host` (with no port) is an IPv4 or bracketed IPv6 address.
fn is_ip(host: &str) -> bool {
    host.parse::<std::net::Ipv4Addr>().is_ok()
        || host
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
            .is_some_and(|inner| inner.parse::<std::net::Ipv6Addr>().is_ok())
}

/// The length of a scheme (`https://`) at the start of `text`, counting its `://`.
fn scheme(text: &str) -> Option<usize> {
    let mut chars = text.char_indices();
    let (_, first) = chars.next()?;
    if !first.is_ascii_alphabetic() {
        return None;
    }
    for (at, c) in chars {
        if c == ':' {
            return text[at..].starts_with("://").then_some(at + 3);
        }
        if !(c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-')) {
            return None;
        }
    }
    None
}

/// Whether `typed` is a web address somebody means to open: anything with a scheme, `www.` and
/// a name, an IP address, `localhost` with a port, or a host somebody can register under the
/// Public Suffix List ([`registrable`]) whose last label is not a file's ending, so `paint.net`
/// and `web.dev` are, and `report.docx`, `budget.xlsx` and `readme.md` are not (CB2 M3).
pub fn is_url(typed: &str) -> bool {
    let text = typed.trim();
    if text.is_empty() || text.chars().any(char::is_whitespace) {
        return false;
    }
    if scheme(text).is_some() {
        // Whatever follows the first `//`, as v0.4.8 split it.
        return text.split("//").nth(1).is_some_and(|rest| !rest.is_empty());
    }
    // A name before an `@` with no scheme is an email address, never a page (CB2B M4).
    if text
        .split(['/', '?', '#'])
        .next()
        .is_some_and(|host| host.contains('@'))
    {
        return false;
    }
    if text
        .get(..4)
        .is_some_and(|start| start.eq_ignore_ascii_case("www."))
    {
        return text.len() > 4;
    }
    let host = text.split(['/', '?', '#']).next().unwrap_or_default();
    let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
    // A port: digits after the last colon, outside an IPv6 address's brackets.
    let (name, port) = match host.rsplit_once(':') {
        Some((name, port))
            if !name.is_empty()
                && !port.is_empty()
                && port.bytes().all(|b| b.is_ascii_digit())
                && (!name.starts_with('[') || name.ends_with(']')) =>
        {
            (name, true)
        }
        _ => (host, false),
    };
    if is_ip(name) {
        return true;
    }
    let name = name.to_lowercase();
    if name == "localhost" {
        return port;
    }
    let Some((_, last)) = name.rsplit_once('.') else {
        return false;
    };
    let labels_fit = name
        .split('.')
        .all(|label| label.chars().all(|c| c.is_alphanumeric() || c == '-'));
    labels_fit && !FILE_ENDINGS.contains(&last) && registrable(&name)
}

/// Top-level domains that are also common file endings (CB2B M4): `main.tf`, `video.mov`,
/// `logo.ai`. A bare two-label host ending in one is still offered as an address, among the
/// offers, but never put at the top, where Enter would open it before a file of that name lands.
/// A case crosses [`COMMON_FILE_ENDINGS`] with the vendored list, so a domain added to it that is
/// also such an ending fails the suite until it is named here (CB3 m7).
const FILE_LIKE_DOMAINS: &[&str] = &[
    "mov", "ai", "tf", "am", "in", "pl", "so", "one", "mo", "cc", "ps", "pm", "cab", "cat", "pro",
    "mobi", "mk", "pub", "run", "ml", "ac", "ly", "fish", "tm", "gd", "dot", "java",
];

/// File endings common enough on Windows and in source trees that a file named so is likelier
/// than a site: each the Public Suffix List knows as a top-level domain must be one of
/// [`FILE_ENDINGS`] or [`FILE_LIKE_DOMAINS`] (CB3 m7, checked by a case).
#[cfg(test)]
const COMMON_FILE_ENDINGS: &[&str] = &[
    "7z", "ac", "ai", "am", "apk", "asm", "asp", "avi", "awk", "bak", "bat", "bin", "bmp", "c",
    "cab", "cat", "cc", "cfg", "class", "cmake", "cmd", "conf", "cpp", "crt", "cs", "csproj",
    "css", "csv", "cxx", "dart", "dat", "db", "deb", "diff", "dll", "dmg", "doc", "docx", "dot",
    "dts", "el", "eml", "eps", "erl", "exe", "ex", "fish", "flac", "fs", "gd", "gif", "go", "gz",
    "h", "hpp", "hs", "htm", "html", "ico", "img", "in", "ini", "ipynb", "iso", "jar", "java",
    "jl", "jpeg", "jpg", "js", "json", "jsx", "key", "kt", "lnk", "lock", "log", "lua", "ly", "m",
    "m4a", "md", "mk", "mkv", "ml", "mm", "mo", "mobi", "mov", "mp3", "mp4", "msi", "nim", "nix",
    "obj", "odt", "one", "ogg", "otf", "patch", "pdf", "php", "pl", "pm", "png", "po", "ppt",
    "pptx", "pro", "ps", "ps1", "psd", "pub", "py", "r", "rar", "rb", "reg", "rpm", "rs", "rst",
    "run", "sass", "scss", "sh", "so", "sql", "srt", "svg", "swift", "sys", "tar", "tex", "tf",
    "tgz", "tm", "toml", "ts", "tsx", "ttf", "txt", "vb", "vbs", "vim", "vue", "wav", "webm",
    "webp", "wma", "wmv", "woff", "xls", "xlsx", "xml", "xz", "yaml", "yml", "zip", "zsh",
];

/// Whether a typed address may go at the top of the list (D217 f): an address, unless it is a
/// bare two-label host (no scheme, `www.`, path or port) ending in one of [`FILE_LIKE_DOMAINS`].
pub fn may_lead(typed: &str) -> bool {
    let text = typed.trim();
    if !is_url(text) {
        return false;
    }
    if scheme(text).is_some() || text.contains(['/', ':', '?', '#']) {
        return true;
    }
    let labels: Vec<String> = text.to_lowercase().split('.').map(str::to_string).collect();
    !(labels.len() == 2 && FILE_LIKE_DOMAINS.contains(&labels[1].as_str()))
}

/// `typed` as an address to open: as it is when it carries a scheme, else over https.
pub fn as_url(typed: &str) -> String {
    let text = typed.trim();
    if scheme(text).is_some() {
        text.to_string()
    } else {
        format!("https://{text}")
    }
}

/// Whether `typed` is a path: a drive, a share, or a shell variable, each followed by a
/// separator.
pub fn is_path(typed: &str) -> bool {
    let text = typed.trim();
    let bytes = text.as_bytes();
    let separator = |b: u8| b == b'\\' || b == b'/';
    if bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && separator(bytes[2])
    {
        return true;
    }
    if bytes.len() >= 3 && bytes[0] == b'\\' && bytes[1] == b'\\' && bytes[2] != b'\\' {
        return true;
    }
    let Some(rest) = text.strip_prefix('%') else {
        return false;
    };
    let Some(end) = rest.find('%') else {
        return false;
    };
    let name = &rest[..end];
    !name.is_empty()
        && name.chars().all(|c| c.is_ascii_alphabetic() || c == '_')
        && rest[end + 1..].bytes().next().is_some_and(separator)
}

/// A result built here rather than ranked: no match, no switch, no alias, no heading.
fn built(
    id: String,
    extension: &str,
    extension_title: &str,
    title: String,
    subtitle: String,
    mode: &str,
    entrypoint: String,
    icon: Option<String>,
    panel: Option<&str>,
) -> Row {
    row(&SearchResult {
        id,
        extension: extension.to_string(),
        extension_title: extension_title.to_string(),
        title,
        subtitle,
        mode: mode.to_string(),
        entrypoint,
        icon,
        panel: panel.map(str::to_string),
        toggle: None,
        matched: Vec::new(),
        alias: None,
        heading: None,
        strong: false,
        learned: false,
    })
}

/// The row standing in for the files that could not be searched, worded for why.
pub fn gap_row(why: Missing) -> Row {
    let (title, subtitle) = match why {
        // One clause each: the row is read in passing, and the footer names the step.
        Missing::Indexing => ("Reading your files", "A first pass through your folders"),
        Missing::Busy => (
            "File index busy",
            "Another FlashRail window holds the file index",
        ),
        Missing::Absent => (
            "Turn on file search",
            "Flashrail is not reading any folders yet",
        ),
    };
    let mut row = built(
        "flashrail:file-search".into(),
        "flashrail",
        "Files",
        title.into(),
        subtitle.into(),
        "file-setup",
        String::new(),
        None,
        Some("files"),
    );
    // A notice with a step to take, not a result: no kind label, and the footer names the
    // step Enter takes.
    row.kind = String::new();
    row.verb = match why {
        Missing::Indexing | Missing::Busy => None,
        Missing::Absent => Some("Turn on"),
    };
    row
}

/// `rows` with each title's letters that `query` matches marked, as the index marks its own
/// rows' with the same matcher; a title the query does not match keeps none. A remembered page
/// and an open tab are marked as they were matched ([`crate::browsers::answers`]), in the title
/// and in the address their subtitle shows (D217 d).
pub fn matched(mut rows: Vec<Row>, query: &str) -> Vec<Row> {
    let needle: Vec<char> = query.trim().to_lowercase().chars().collect();
    if needle.is_empty() {
        return rows;
    }
    for row in &mut rows {
        let address = match row.mode.as_str() {
            "url" if row.id.starts_with("browser:") => Some(row.target.clone()),
            "browser-tab" => Some(row.address.clone().unwrap_or_default()),
            _ => None,
        };
        let Some(address) = address else {
            if let Some((_, matched)) = crate::registry::match_name(&needle, &row.title) {
                row.matched = matched;
            } else if matches!(row.mode.as_str(), "file" | "folder") {
                row.source_matched = path_tail_matched(&needle, &row.source);
            }
            continue;
        };
        let Some(answer) = crate::browsers::answers(query, &row.title, &address) else {
            continue;
        };
        row.matched = answer.title;
        // The address is the end of the subtitle, after the browser's name.
        let drawn = row.source.chars().count();
        let length = address.chars().count();
        if !address.is_empty() && row.source.ends_with(&address) && drawn >= length {
            let at = drawn - length;
            row.source_matched = answer.address.iter().map(|one| at + one).collect();
        }
    }
    rows
}

/// The letters of `path` that `needle` (lower case) matches within its last two components, as
/// indices into `path` counted in characters: a file found by its folder is marked there
/// (SECTION-CE 8). A match deeper in the path is not marked.
fn path_tail_matched(needle: &[char], path: &str) -> Vec<usize> {
    let chars: Vec<char> = path.chars().collect();
    let cuts: Vec<usize> = chars
        .iter()
        .enumerate()
        .filter(|(_, c)| matches!(c, '\\' | '/'))
        .map(|(at, _)| at)
        .collect();
    // A path ending in a separator ends with an empty component, not counted.
    let parts = if chars.last().is_some_and(|c| matches!(c, '\\' | '/')) {
        &cuts[..cuts.len() - 1]
    } else {
        &cuts[..]
    };
    let start = if parts.len() >= 2 {
        parts[parts.len() - 2] + 1
    } else {
        0
    };
    let tail: String = chars[start..].iter().collect();
    crate::registry::match_name(needle, &tail)
        .map(|(_, matched)| matched.into_iter().map(|at| start + at).collect())
        .unwrap_or_default()
}

/// A file or folder the file search found.
pub fn file_row(hit: &FileHit) -> Row {
    let mut row = built(
        format!("file:{}", hit.path),
        "file",
        if hit.is_dir { "Folder" } else { "File" },
        hit.name.clone(),
        hit.snippet.clone().unwrap_or_else(|| hit.path.clone()),
        "file",
        hit.path.clone(),
        Some(hit.path.clone()),
        None,
    );
    row.demoted = hit.demoted;
    row
}

/// A page a browser remembers, from its bookmarks or its history: Enter opens it in that
/// browser (D217 h), which the footer names (D217 e).
pub fn page_row(hit: &Hit) -> Row {
    let mut row = built(
        format!("browser:{}", hit.url),
        "browser",
        if hit.bookmark { "Bookmarks" } else { "History" },
        hit.title.clone(),
        crate::launcher::rows::joined(&hit.browser, &hit.url),
        "url",
        hit.url.clone(),
        hit.icon.clone(),
        None,
    );
    row.verb = Some(OPEN_IN_BROWSER);
    row.program = hit.icon.clone();
    row
}

/// What Enter does on a remembered page or a typed address, as the footer says it (D217 e).
pub const OPEN_IN_BROWSER: &str = "Open in Browser";

/// What Enter does on an open tab, as the footer says it (D217 e).
pub const SWITCH_TO_TAB: &str = "Switch to Tab";

/// A tab a browser has open: `id`, `title`, the browser's name and program, its address when
/// it is known, and where it is. Its subtitle is the browser's name, then the address when it
/// is known.
pub fn tab_row(
    id: &str,
    title: &str,
    browser: &str,
    program: Option<&str>,
    address: Option<&str>,
    entrypoint: &str,
) -> Row {
    let mut row = built(
        id.to_string(),
        "browser-tab",
        browser,
        title.to_string(),
        crate::launcher::rows::joined(browser, address.unwrap_or_default()),
        "browser-tab",
        entrypoint.to_string(),
        program.map(str::to_string),
        None,
    );
    row.verb = Some(SWITCH_TO_TAB);
    row.address = address.map(str::to_string);
    row.program = program.map(str::to_string);
    row
}

/// `rows` with the tabs a late read gave (`late`, every tab the summon now holds) in place of
/// the tab rows they hold, where tabs go: after the files and before the remembered pages.
pub fn with_late_tabs(rows: Vec<Row>, late: Vec<Row>) -> Vec<Row> {
    let after_the_tabs = |row: &Row| is_page(row) || is_demoted_address(row);
    let mut rows: Vec<Row> = rows
        .into_iter()
        .filter(|row| !row.id.starts_with("browser-tab:"))
        .collect();
    let at = rows.iter().position(after_the_tabs).unwrap_or(rows.len());
    rows.splice(at..at, late);
    rows
}

/// The heading of tabs a late read gave that land below rows already in view, under tabs shown
/// before them: a group of their own at the end of the list.
pub const MORE_TABS: &str = "More Open Tabs";

/// `rows` (on screen, in display order, the list scrolled to `scroll_top` in a `viewport` that
/// tall, drawn as a typed query's list is, [`crate::launcher::list::lines_for`]) with the tabs
/// a late read gave (`late`), **placed so nothing on screen above the fallback section moves**,
/// and always placed (L1PASSB M8): where tabs go ([`with_late_tabs`]) when that leaves every
/// such line in view where it is; else the rows kept and each tab not on them yet put after the
/// last tab row, or after the rest; else, when tabs already in view sit above other rows, after
/// the rest under a heading of their own ([`MORE_TABS`]), which keeps every line where it is
/// since a typed query's list always draws its headings. **The fallback section stays last**
/// (CB3 M6, D235 a): the tabs land above it, and when that moves lines in view, the section's
/// lines, at the foot under everything the person is reading, are the ones that move.
pub fn landed_late_tabs(rows: &[Row], late: Vec<Row>, scroll_top: f32, viewport: f32) -> Vec<Row> {
    landed_late(Late::Tabs, rows, late, scroll_top, viewport)
}

/// `rows` with remembered pages that answered late (`late`, D250) in place of the page rows they
/// hold, where pages go: after the files and tabs, before any typed address pushed below a file.
pub fn with_late_pages(rows: Vec<Row>, late: Vec<Row>) -> Vec<Row> {
    let first_page = rows.iter().position(is_page);
    let mut rows: Vec<Row> = rows.into_iter().filter(|row| !is_page(row)).collect();
    // Every row before the first page is kept, so it is where the first page was.
    let at = first_page
        .or_else(|| rows.iter().position(is_demoted_address))
        .unwrap_or(rows.len());
    rows.splice(at..at, late);
    rows
}

/// Whether `row` is a remembered page (a [`page_row`]).
fn is_page(row: &Row) -> bool {
    row.id.starts_with("browser:")
}

/// The heading of remembered pages a late answer gave that land below rows already in view,
/// under pages shown before them: a group of their own at the end of the list.
pub const MORE_PAGES: &str = "More Pages";

/// `rows` (as [`landed_late_tabs`] takes them) with remembered pages (`pages`) that answered
/// after the rows below them were shown (D250, D255: pages that waited for the summon's update
/// of the history copies, after the offers), **placed so nothing on screen above the fallback
/// section moves**, as late tabs are: where pages go ([`with_late_pages`]) when that leaves every
/// such line in view where it is; else each page not shown yet put after the last page row, or
/// after the rest; else after the rest under [`MORE_PAGES`]. The fallback section stays last and
/// moves down. No row shown is taken away.
pub fn landed_pages(rows: &[Row], pages: Vec<Row>, scroll_top: f32, viewport: f32) -> Vec<Row> {
    landed_late(Late::Pages, rows, pages, scroll_top, viewport)
}

/// What lands late, and where it goes.
#[derive(Clone, Copy)]
enum Late {
    Tabs,
    Pages,
}

impl Late {
    fn holds(self, row: &Row) -> bool {
        match self {
            Late::Tabs => row.id.starts_with("browser-tab:"),
            Late::Pages => is_page(row),
        }
    }

    fn in_place(self, rows: Vec<Row>, late: Vec<Row>) -> Vec<Row> {
        match self {
            Late::Tabs => with_late_tabs(rows, late),
            Late::Pages => with_late_pages(rows, late),
        }
    }

    fn heading(self) -> &'static str {
        match self {
            Late::Tabs => MORE_TABS,
            Late::Pages => MORE_PAGES,
        }
    }
}

/// [`landed_late_tabs`] and [`landed_pages`]: web search offers already sit above files, tabs,
/// and pages, so late tabs and pages land cleanly without shifting any line in view.
fn landed_late(
    kind: Late,
    rows: &[Row],
    late: Vec<Row>,
    scroll_top: f32,
    viewport: f32,
) -> Vec<Row> {
    landed_above_the_section(kind, rows, late, scroll_top, viewport)
}

/// [`landed_late`] for `rows` that hold no fallback command.
fn landed_above_the_section(
    kind: Late,
    rows: &[Row],
    late: Vec<Row>,
    scroll_top: f32,
    viewport: f32,
) -> Vec<Row> {
    use crate::launcher::list;
    let in_view = |rows: &[Row]| -> Vec<(String, f32)> {
        let lines = list::lines_for(rows, true);
        let (tops, _) = list::tops(&lines);
        list::visible(&lines, scroll_top, viewport)
            .map(|at| {
                let what = match &lines[at] {
                    list::Line::Heading(label) => format!("heading:{label}"),
                    list::Line::Row(row) | list::Line::Stacked(row) => rows[*row].id.clone(),
                };
                (what, tops[at] - scroll_top)
            })
            .collect()
    };
    let before = in_view(rows);
    // Every line in view stays where it is; what lands may fill the space below them.
    let keeps = |candidate: Vec<Row>| {
        let candidate = list::in_display_order(crate::launcher::rows::one_per_id(candidate));
        in_view(&candidate)
            .starts_with(&before)
            .then_some(candidate)
    };
    let new: Vec<Row> = late
        .iter()
        .filter(|tab| !rows.iter().any(|row| row.id == tab.id))
        .cloned()
        .collect();
    let after_last_tab = rows
        .iter()
        .rposition(|row| kind.holds(row))
        .map(|at| at + 1);
    let mut candidates = vec![kind.in_place(rows.to_vec(), late)];
    if let Some(at) = after_last_tab {
        let mut kept = rows.to_vec();
        kept.splice(at..at, new.iter().cloned());
        candidates.push(kept);
    }
    let mut at_the_end = rows.to_vec();
    at_the_end.extend(new.iter().cloned());
    candidates.push(at_the_end);
    if let Some(landed) = candidates.into_iter().find_map(keeps) {
        return landed;
    }
    // Below everything, under a heading of their own: lines are only added after the last.
    let mut below = rows.to_vec();
    below.extend(new.into_iter().map(|mut tab| {
        tab.group = kind.heading().to_string();
        tab
    }));
    below
}

/// The offers for `typed`, in order: open it as an address, open it as a path, then the fallback
/// commands ([`fallbacks`]). `browser` is the default browser's program, whose mark the address
/// row wears; `searches_in` is the program web searches open in, whose mark their rows wear.
pub fn offers(
    typed: &str,
    browser: Option<&str>,
    commands: &[crate::websearch::Command],
    searches_in: Option<&str>,
) -> Vec<Row> {
    let typed = typed.trim();
    let mut offers = Vec::new();
    offers.extend(typed_address(typed, browser));
    if is_path(typed) {
        offers.push(built(
            "file:typed".into(),
            "files",
            // A typed path may be a file or a folder, and telling which reads the disk (a
            // share can hold that read): its kind says what it is sure of.
            "Path",
            format!("Open {typed}"),
            String::new(),
            "file",
            typed.to_string(),
            None,
            None,
        ));
    }
    offers.extend(fallbacks(typed, commands, searches_in));
    offers
}

/// The fallback commands' section for `typed` (D235 a), Raycast's: under the heading
/// `Use "<typed>" with…` ([`crate::websearch::heading`]), a row for each command in order, each
/// titled as Raycast titles it, a web search saying "Web Searches" after its title and wearing
/// the mark of the browser it opens in (`searches_in`, else the web search mark), Quick AI saying
/// "AI Chat" and wearing the AI mark, and every one a "Command" on its right. Its rows are
/// offered last, so the section is alone when nothing else matches and at the foot when
/// something does. Enter on each says "Open"; nothing for a blank query.
pub fn fallbacks(
    typed: &str,
    commands: &[crate::websearch::Command],
    searches_in: Option<&str>,
) -> Vec<Row> {
    use crate::websearch::Command;
    let typed = typed.trim();
    if typed.is_empty() {
        return Vec::new();
    }
    let heading = crate::websearch::heading(typed);
    let hide_quick_ai = crate::launcher::rows::view_of_id("flashrail:ask").is_some();
    commands
        .iter()
        .filter(|command| !(hide_quick_ai && matches!(command, Command::QuickAi)))
        .map(|command| {
            let (source, icon) = match command {
                Command::Web { .. } => (
                    "Web Searches",
                    searches_in.unwrap_or("mark:websearch").to_string(),
                ),
                Command::QuickAi => ("AI Chat", "mark:ai".to_string()),
            };
            let mut row = built(
                command.row_id(),
                "websearch",
                "Fallback Commands",
                command.title(),
                source.to_string(),
                "websearch",
                typed.to_string(),
                Some(icon),
                None,
            );
            row.group = heading.clone();
            row.kind = FALLBACK_KIND.to_string();
            row
        })
        .collect()
}

/// What a fallback command's row says on its right, as Raycast's do.
pub const FALLBACK_KIND: &str = "Command";

/// Whether `row` is one of the fallback commands' rows.
pub fn is_fallback(row: &Row) -> bool {
    row.id.starts_with(crate::websearch::ROW_PREFIX)
}

/// Whether `row` is an offer a typed address moved down goes before: the path, or a fallback
/// command ([`typed_address_below_names`]).
pub fn is_offer(row: &Row) -> bool {
    row.id == "file:typed" || is_fallback(row)
}

/// What a typed address's row says in its kind's place while Enter on it waits for the files of
/// its query (CB3 M4).
pub const OPENING: &str = "Opening\u{2026}";

/// The heading a typed address files under, at the top of the list (D217 f): Raycast's for the
/// rows above every section, and not the remembered pages' "Browser", which would gather the
/// pages arriving a moment later up beside it and move every row below.
pub const TYPED_ADDRESS: &str = "Results";

/// The offer to open `typed` as an address, when the whole of it is one, in the default
/// browser (whose program is `browser`, the mark the row wears).
pub fn typed_address(typed: &str, browser: Option<&str>) -> Option<Row> {
    let typed = typed.trim();
    if !is_url(typed) {
        return None;
    }
    let address = as_url(typed);
    let mut row = built(
        "url:typed".into(),
        "websearch",
        "Browser",
        format!("Open {address}"),
        String::new(),
        "url",
        address,
        Some(browser.unwrap_or("mark:browsers").to_string()),
        None,
    );
    row.group = TYPED_ADDRESS.to_string();
    row.verb = Some(OPEN_IN_BROWSER);
    Some(row)
}

/// Whether `row` is a command or a file whose name is what was typed, whole or as its start:
/// a typed address is never put above one (CB2 M3), since Enter there means that row (`paint.net`
/// with Paint.NET installed). The offers, pages and tabs name nothing.
fn names(row: &Row, typed: &str) -> bool {
    let typed = typed.trim().to_lowercase();
    let offered = ["url:typed", "file:typed", "flashrail:file-search"].contains(&row.id.as_str())
        || is_fallback(row)
        || ["browser:", "browser-tab:"]
            .iter()
            .any(|kind| row.id.starts_with(kind));
    !offered && !typed.is_empty() && row.title.to_lowercase().starts_with(&typed)
}

/// The commands' rows for `typed`, with the offer to open it as an address at the top when the
/// whole of it is one (D217 f), so Enter on what was typed opens it from the first paint; when a
/// command is named what was typed, the address is left to the offers below (CB2 M3).
pub fn with_typed_address(rows: Vec<Row>, typed: &str, browser: Option<&str>) -> Vec<Row> {
    if !may_lead(typed) || rows.iter().any(|row| names(row, typed)) {
        return crate::launcher::rows::one_per_id(rows);
    }
    let mut out: Vec<Row> = typed_address(typed, browser).into_iter().collect();
    out.extend(rows);
    crate::launcher::rows::one_per_id(out)
}

/// The id of the first of `rows` named what was typed ([`names`]): where a selection on a typed
/// address moved below it goes (CB2B M5), since its arrival is what moved the address.
pub fn first_named(rows: &[Row], typed: &str) -> Option<String> {
    rows.iter()
        .find(|row| names(row, typed))
        .map(|row| row.id.clone())
}

/// Heading used when a typed address is moved below a file of that name, keeping it out of the
/// Web Search section (which sits above Files).
pub const DEMOTED_ADDRESS_GROUP: &str = "Website";

fn is_file_row(row: &Row) -> bool {
    if row.id.starts_with("drive:") || row.id == "file:typed" {
        return false;
    }
    row.id.starts_with("file:")
        || row.id == "flashrail:file-search"
        || row.mode == "file"
        || row.mode == "file-setup"
}

fn is_demoted_address(row: &Row) -> bool {
    row.id == "url:typed" && row.group == DEMOTED_ADDRESS_GROUP
}

/// Maximum exact file/folder matches promoted into `Results` above Web Search so exact
/// verbatim hits (e.g. folder `C:\hiyori` for `"hiyori"`) lead immediately without pushing Web
/// Search off screen when a filename like `index.ts` appears across dozens of folders.
const MAX_PROMOTED_EXACT_FILES: usize = 3;

pub fn is_real_file_row(row: &Row) -> bool {
    row.id.starts_with("file:") && row.id != "file:typed" && row.mode == "file" && !row.jumplist
}

/// Exactness rank for a real file or folder against `q_lower` (already trimmed & lowercased):
/// `2` = exact full name (`hiyori` == `hiyori`, `readme.md` == `readme.md`);
/// `1` = exact stem on a file with extension (`budget` == `budget.xlsx`, `len >= 2`);
/// `0` = non-exact (prefix like `spotify-notes.txt`, substring, or parent-path hit).
fn file_exact_rank(row: &Row, q_lower: &str) -> u8 {
    if row.demoted || q_lower.chars().count() < 2 || !is_real_file_row(row) {
        return 0;
    }
    let name = row.title.trim().to_lowercase();
    if name == q_lower {
        return 2;
    }
    if row.kind != "Folder" {
        if let Some((stem, _)) = name.rsplit_once('.') {
            if stem == q_lower {
                return 1;
            }
        }
    }
    0
}

fn file_path_depth(row: &Row) -> usize {
    row.target
        .bytes()
        .filter(|b| *b == b'\\' || *b == b'/')
        .count()
}

fn title_starts_or_whole_word(title: &str, q_lower: &str) -> bool {
    let check = |hay: &str, needle: &str| -> bool {
        if hay.starts_with(needle) {
            return true;
        }
        let bytes = hay.as_bytes();
        let mut from = 0;
        while let Some(rel) = hay[from..].find(needle) {
            let start = from + rel;
            let end = start + needle.len();
            let before_ok = start == 0
                || hay[..start]
                    .chars()
                    .next_back()
                    .is_some_and(|c| !c.is_alphanumeric());
            let after_ok = end == bytes.len()
                || hay[end..]
                    .chars()
                    .next()
                    .is_some_and(|c| !c.is_alphanumeric());
            if before_ok && after_ok {
                return true;
            }
            let step = hay[start..].chars().next().map_or(1, char::len_utf8);
            from = start + step;
        }
        false
    };
    let hay = title.trim().to_lowercase();
    if check(&hay, q_lower) {
        return true;
    }
    let q_joined = q_lower.replace(['-', '.'], "");
    if !q_joined.is_empty() {
        let hay_joined = hay.replace(['-', '.'], "");
        if check(&hay_joined, &q_joined) {
            return true;
        }
    }
    false
}

fn is_direct_main_match(row: &Row, q_lower: &str) -> bool {
    if q_lower.chars().count() < 3
        || row.answer
        || row.learned
        || row.mode == "conversation"
        || row.id.starts_with("drive:")
        || row.id == "file:typed"
        || (row.id == "url:typed" && row.group == TYPED_ADDRESS)
        || (row.id == "flashrail:settings"
            && q_lower.len() >= 4
            && ("settings".starts_with(q_lower) || "preferences".starts_with(q_lower)))
        || row
            .alias
            .as_deref()
            .is_some_and(|a| a.trim().to_lowercase() == q_lower)
    {
        return true;
    }
    if row.mode == "setting" {
        let title_lower = row.title.trim().to_lowercase();
        let q_joined = q_lower.replace(['-', '.'], "");
        let starts = title_lower.starts_with(q_lower)
            || (!q_joined.is_empty() && title_lower.replace(['-', '.'], "").starts_with(&q_joined));
        if starts {
            return true;
        }
        // Concise Windows Settings page names (<= 3 alphanumeric words, e.g. "Windows Update",
        // "Night light", "Bluetooth & devices") stay direct on whole-word hits; long 4+ word
        // descriptive sentences ("Turn resume on or off for Spotify", "Hide your account profile
        // information", "Choose a power plan") yield to exact verbatim user files/folders.
        let word_count = row
            .title
            .split_whitespace()
            .filter(|w| w.chars().any(char::is_alphanumeric))
            .count();
        return word_count <= 3 && title_starts_or_whole_word(&row.title, q_lower);
    }
    title_starts_or_whole_word(&row.title, q_lower)
}

/// Orders a typed query's rows deterministically with exact file/folder promotion:
/// - 0: Direct main results (answers, leading URL, exact/prefix/whole-word apps & commands;
///      or ALL main results in `search_root`'s exact order when no exact file/folder is promoted)
/// - 1: Promoted exact verbatim file/folder name matches (up to `MAX_PROMOTED_EXACT_FILES`,
///      folders first then shallowest path, filed under `Results`)
/// - 2: Promoted exact stem file matches (up to remaining cap, filed under `Results`)
/// - 3: Non-direct main results (mid-word, keyword, scattered, typo) kept in `search_root` order
///      below promoted exact file/folder hits
/// - 4: Web Search / Fallback Commands / `file:typed` (`Use "<query>" with…`)
/// - 5: Ordinary Files & Folders (`Files`) & `file-setup`
/// - 6: Open Tabs (`browser-tab:`)
/// - 7: Bookmarks & History (`browser:`)
/// - 8: Demoted typed URL (`DEMOTED_ADDRESS_GROUP`, `"Website"`)
///
/// Idempotent across repeated calls as async sources finish in any order.
pub fn order_typed_for(mut rows: Vec<Row>, typed: &str) -> Vec<Row> {
    let q_lower = typed.trim().to_lowercase();
    let path_query = is_path(typed);

    // Pick up to `MAX_PROMOTED_EXACT_FILES` exact file/folder matches (prioritizing exact
    // full name over exact stem, folders over files, and shallower paths over deeply nested ones).
    let mut exact_candidates: Vec<(usize, u8, bool, usize, usize)> = rows
        .iter()
        .enumerate()
        .filter_map(|(idx, row)| {
            let rank = file_exact_rank(row, &q_lower);
            (rank > 0).then_some((
                idx,
                rank,
                row.kind == "Folder",
                file_path_depth(row),
                row.target.len(),
            ))
        })
        .collect();
    exact_candidates.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| a.3.cmp(&b.3))
            .then_with(|| a.4.cmp(&b.4))
            .then_with(|| a.0.cmp(&b.0))
    });
    let mut promoted_rank: Vec<Option<usize>> = vec![None; rows.len()];
    for (slot, (idx, _, _, _, _)) in exact_candidates
        .into_iter()
        .take(MAX_PROMOTED_EXACT_FILES)
        .enumerate()
    {
        promoted_rank[idx] = Some(slot);
    }
    let any_promoted = promoted_rank.iter().any(Option::is_some);

    // Tag promoted exact file/folder rows under `Results` and ensure non-promoted file rows
    // return to `Files` so repeated merges stay idempotent.
    let mut tagged: Vec<(u8, usize, Row)> = rows
        .drain(..)
        .enumerate()
        .map(|(idx, mut row)| {
            if is_real_file_row(&row) {
                if let Some(slot) = promoted_rank[idx] {
                    let rank = file_exact_rank(&row, &q_lower);
                    row.group = crate::commands::search::RESULTS.to_string();
                    let tier = if rank >= 2 { 1 } else { 2 };
                    return (tier, slot, row);
                } else if row.group == crate::commands::search::RESULTS {
                    row.group = "Files".to_string();
                }
                if path_query && !row.demoted {
                    return (2, MAX_PROMOTED_EXACT_FILES + idx, row);
                }
            }
            let tier = if row.id == "url:typed" {
                if row.group == TYPED_ADDRESS {
                    0
                } else if row.group == DEMOTED_ADDRESS_GROUP {
                    8
                } else {
                    4
                }
            } else if row.id == "file:typed" {
                0
            } else if is_fallback(&row) || row.mode == "websearch" {
                4
            } else if is_file_row(&row) {
                5
            } else if row.id.starts_with("browser-tab:") {
                6
            } else if is_page(&row) {
                7
            } else if !any_promoted || is_direct_main_match(&row, &q_lower) {
                0
            } else {
                3
            };
            (tier, 0, row)
        })
        .collect();

    // Stable sort keeps each source's internal ranking intact while placing promoted exact
    // hits in their exact-name -> folder -> shallowest-path priority order.
    tagged.sort_by_key(|(tier, slot, _)| (*tier, *slot));
    tagged.into_iter().map(|(_, _, row)| row).collect()
}

/// Legacy query-less wrapper around [`order_typed_for`].
pub fn order_typed(rows: Vec<Row>) -> Vec<Row> {
    order_typed_for(rows, "")
}

/// Whether the real file rows and `file-setup` gap row in `current` already match `files` and
/// `gap` for `typed`, so a background `FileIndexChanged` event can skip mutating or repainting
/// the launcher when unrelated NTFS writes occur on disk.
pub fn files_unchanged(
    current: &[Row],
    files: &[Row],
    gap: Option<&Row>,
    typed: &str,
) -> bool {
    let expected_gap = wanted(typed).then_some(gap).flatten();
    let current_gaps: Vec<&Row> = current
        .iter()
        .filter(|row| row.mode == "file-setup")
        .collect();
    if current_gaps.len() != usize::from(expected_gap.is_some())
        || current_gaps.first().copied() != expected_gap
    {
        return false;
    }
    let non_file_ids: std::collections::HashSet<&str> = current
        .iter()
        .filter(|row| !is_real_file_row(row) && row.mode != "file-setup")
        .map(|row| row.id.as_str())
        .collect();
    let existing_files: Vec<Row> = current
        .iter()
        .filter(|row| is_real_file_row(row))
        .cloned()
        .collect();
    let incoming_files = crate::launcher::rows::one_per_id(
        files
            .iter()
            .filter(|row| is_real_file_row(row) && !non_file_ids.contains(row.id.as_str()))
            .cloned()
            .collect(),
    );
    order_typed_for(existing_files, typed) == order_typed_for(incoming_files, typed)
}

/// Replaces only the real file rows (and `file-setup` gap notice) in `current` with `files`
/// (and `gap`) for `typed`, preserving main results, Web Search offers, open tabs, and browser
/// pages without wiping the list, then re-applies `typed_address_below_names` and `order_typed_for`.
pub fn replace_files(
    current: &[Row],
    files: Vec<Row>,
    gap: Option<Row>,
    typed: &str,
) -> Vec<Row> {
    let mut rows: Vec<Row> = current
        .iter()
        .filter(|row| !is_real_file_row(row) && row.mode != "file-setup")
        .cloned()
        .collect();
    if wanted(typed) {
        if let Some(gap_row) = gap {
            rows.push(gap_row);
        }
    }
    rows.extend(files.into_iter().filter(is_real_file_row));
    let mut rows = crate::launcher::rows::one_per_id(rows);
    // Reset a previously file-demoted typed address back to canonical `TYPED_ADDRESS` so
    // `typed_address_below_names` assigns the exact group for the new rows (leading if nothing
    // names `typed`, `Use "<typed>" with…` if only an app/command does, or `Website` if a file
    // still does).
    if let Some(addr) = rows
        .iter_mut()
        .find(|row| row.id == "url:typed" && row.group == DEMOTED_ADDRESS_GROUP)
    {
        addr.group = TYPED_ADDRESS.to_string();
    }
    let (rows, _) = typed_address_below_names(rows, typed);
    order_typed_for(rows, typed)
}

/// `rows` on screen for `typed` with the typed address moved down when it sits above a command
/// or a file named what was typed: a file of that name arrives after the address was put at the
/// top (CB2 M3). Answers whether it moved.
pub fn typed_address_below_names(mut rows: Vec<Row>, typed: &str) -> (Vec<Row>, bool) {
    let Some(at) = rows.iter().position(|row| row.id == "url:typed") else {
        return (rows, false);
    };
    let Some(last_named) = rows.iter().rposition(|row| names(row, typed)) else {
        return (rows, false);
    };
    let named_by_file = is_file_row(&rows[last_named]);
    if at > last_named {
        if rows[at].group == TYPED_ADDRESS {
            rows[at].group = if named_by_file {
                DEMOTED_ADDRESS_GROUP.to_string()
            } else {
                crate::websearch::heading(typed)
            };
        }
        return (rows, false);
    }
    let mut address = rows.remove(at);
    let last_named_after = last_named - 1;
    if named_by_file {
        // Files sit below the Web Search section; keep the moved address below the file rather
        // than pulling it back up above the file via `in_display_order`.
        address.group = DEMOTED_ADDRESS_GROUP.to_string();
        let to = rows
            .iter()
            .position(is_offer)
            .filter(|&pos| pos > last_named_after)
            .unwrap_or(rows.len());
        rows.insert(to, address);
    } else {
        // Among the offers it files with them, never inside the Results list it led (SECTION-CS 2.5).
        address.group = crate::websearch::heading(typed);
        let to = rows.iter().position(is_offer).unwrap_or(rows.len());
        rows.insert(to, address);
    }
    (rows, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The fallback commands a file with none of its own holds.
    fn defaults() -> Vec<crate::websearch::Command> {
        crate::websearch::commands(&crate::preferences::Search::default().fallbacks)
    }

    /// A row from outside the index has the letters the query matched marked, as an index row
    /// has; a title the query misses, or no query, marks none.
    #[test]
    fn rows_from_elsewhere_mark_the_letters_the_query_matched() {
        let file = |name: &str| {
            file_row(&FileHit {
                name: name.into(),
                path: format!("C:\\{name}"),
                is_dir: false,
                snippet: None,
                demoted: false,
            })
        };
        let rows = matched(
            vec![file("Quarterly report.pdf"), file("Budget")],
            " Report ",
        );
        assert_eq!(rows[0].matched, (10..16).collect::<Vec<_>>());
        assert!(rows[1].matched.is_empty());
        assert!(matched(vec![file("Quarterly report.pdf")], "  ")[0]
            .matched
            .is_empty());
    }

    /// A file found by its folder has the letters the query matched marked in its path's last
    /// two components, where the path is drawn after its name; a match only deeper in the path
    /// marks nothing, and a file whose name matched keeps its path plain (SECTION-CE 8).
    #[test]
    fn a_file_row_marks_its_match_in_the_paths_tail() {
        let file = |path: &str| {
            let name = path.rsplit('\\').next().unwrap_or(path);
            file_row(&FileHit {
                name: name.into(),
                path: path.into(),
                is_dir: false,
                snippet: None,
                demoted: false,
            })
        };
        let marked = |row: &Row| -> String {
            row.source
                .chars()
                .enumerate()
                .filter(|(at, _)| row.source_matched.contains(at))
                .map(|(_, c)| c)
                .collect()
        };
        let found = matched(
            vec![file(r"C:\Users\b\Projects\flashrail\notes.txt")],
            "flashrail",
        );
        assert!(found[0].matched.is_empty(), "the name matched");
        assert_eq!(
            marked(&found[0]),
            "flashrail",
            "{:?} in {}",
            found[0].source_matched,
            found[0].source
        );
        let deep = matched(
            vec![file(r"C:\Users\b\Projects\flashrail\notes.txt")],
            "users",
        );
        assert!(
            deep[0].source_matched.is_empty(),
            "a match deep in the path was marked"
        );
        let named = matched(vec![file(r"C:\Users\b\notes.txt")], "notes");
        assert!(!named[0].matched.is_empty());
        assert!(
            named[0].source_matched.is_empty(),
            "a file found by its name marked its path"
        );
    }

    /// Tabs read late take the place of the tab rows on screen, after the files and before the
    /// remembered pages and the offers; with neither below, they go last.
    #[test]
    fn tabs_read_late_go_where_tabs_go() {
        let file = file_row(&FileHit {
            name: "a.txt".into(),
            path: "C:\\a.txt".into(),
            is_dir: false,
            snippet: None,
            demoted: false,
        });
        let tab = |title: &str| {
            tab_row(
                &format!("browser-tab:1:{title}"),
                title,
                "Edge",
                None,
                None,
                "1:0::x",
            )
        };
        let page = page_row(&Hit {
            title: "A page".into(),
            url: "https://a.example/".into(),
            browser: "Edge".into(),
            bookmark: false,
            visits: 1,
            icon: None,
        });
        let web = offers("a", None, &defaults(), None);
        let ids = |rows: Vec<Row>| rows.into_iter().map(|row| row.id).collect::<Vec<_>>();
        let mut on_screen = vec![file.clone(), tab("Old"), page.clone()];
        on_screen.extend(web.clone());
        let mut wanted = vec![
            file.id.clone(),
            tab("Mail").id,
            tab("Old").id,
            page.id.clone(),
        ];
        wanted.extend(web.iter().map(|row| row.id.clone()));
        assert_eq!(
            ids(with_late_tabs(on_screen, vec![tab("Mail"), tab("Old")])),
            wanted
        );
        assert_eq!(
            ids(with_late_tabs(vec![file.clone()], vec![tab("Mail")])),
            [file.id, tab("Mail").id]
        );
    }

    /// **Pages that answer late land where nothing in view moves** (D250), as late tabs do:
    /// Web Search offers stay right above files, below the view pages take the pages' place in
    /// their order, with pages in view the ones shown stay and a new one comes after the last of
    /// them, and with no page shown they append cleanly after files.
    #[test]
    fn late_pages_land_where_nothing_in_view_moves() {
        use crate::launcher::list;
        let file = |n: usize| {
            file_row(&FileHit {
                path: format!(r"C:\f{n}.txt"),
                name: format!("f{n}.txt"),
                is_dir: false,
                snippet: None,
                demoted: false,
            })
        };
        let page = |title: &str| {
            page_row(&Hit {
                title: title.into(),
                url: format!("https://{title}.example/"),
                browser: "Zen".into(),
                bookmark: false,
                visits: 1,
                icon: None,
            })
        };
        let ids = |rows: &[Row]| rows.iter().map(|row| row.id.clone()).collect::<Vec<_>>();
        let tall = |rows: &[Row], count: usize| {
            let (tops, _) = list::tops(&list::lines_for(rows, true));
            tops[count]
        };
        let section: Vec<String> = ids(&fallbacks("a", &defaults(), None));
        let section_first = |landed: &[Row]| {
            let all = ids(landed);
            all.len() >= section.len() && all[..section.len()] == section[..]
        };
        let fresh = || vec![page("new"), page("old"), page("older")];

        // Below the view: in place, in their order, while Web Search offers stay above files.
        let mut long: Vec<Row> = offers("a", None, &defaults(), None);
        long.extend((0..20).map(file));
        long.extend([page("old"), page("older")]);
        let long = list::in_display_order(long);
        let landed = landed_pages(&long, fresh(), 0.0, tall(&long, 6));
        let pages: Vec<String> = ids(&landed)
            .into_iter()
            .filter(|id| id.starts_with("browser:"))
            .collect();
        assert_eq!(pages, ids(&fresh()), "{:?}", ids(&landed));
        assert!(section_first(&landed), "{:?}", ids(&landed));

        // In view: the pages shown stay, the new one after the last of them.
        let mut short: Vec<Row> = offers("a", None, &defaults(), None);
        short.extend([file(0), page("old"), page("older")]);
        let short = list::in_display_order(short);
        let view = tall(&short, list::lines_for(&short, true).len() - 1) + 400.0;
        let landed = landed_pages(&short, fresh(), 0.0, view);
        let all = ids(&landed);
        assert!(section_first(&landed), "{all:?}");
        assert_eq!(
            all[section.len()..section.len() + 4],
            [file(0).id, page("old").id, page("older").id, page("new").id],
            "{all:?}"
        );

        // None shown: appended cleanly after files while Web Search offers stay above files.
        let mut none: Vec<Row> = offers("a", None, &defaults(), None);
        none.push(file(0));
        let none = list::in_display_order(none);
        let landed = landed_pages(&none, vec![page("new")], 0.0, 0.0);
        let all = ids(&landed);
        assert!(section_first(&landed), "{all:?}");
        assert_eq!(
            all[section.len()..],
            [file(0).id, page("new").id],
            "{all:?}"
        );
    }

    /// Late tabs never move a line in view, and always land (L1PASSB M8): where tabs go when
    /// that is below the view (a long list of files), else after every row; below everything
    /// under a heading of their own when the tabs already shown sit in view above other rows;
    /// and after a list of one group, whose heading a typed query's list draws from the first.
    #[test]
    fn late_tabs_land_where_nothing_in_view_moves() {
        use crate::launcher::list;
        let file = |n: usize| {
            file_row(&FileHit {
                path: format!(r"C:\f{n}.txt"),
                name: format!("f{n}.txt"),
                is_dir: false,
                snippet: None,
                demoted: false,
            })
        };
        let tab = |title: &str| {
            tab_row(
                &format!("browser-tab:1:{title}"),
                title,
                "Edge",
                None,
                None,
                "1:0::x",
            )
        };
        let page = page_row(&Hit {
            title: "A page".into(),
            url: "https://a.example/".into(),
            browser: "Edge".into(),
            bookmark: false,
            visits: 1,
            icon: None,
        });
        let ids = |rows: &[Row]| rows.iter().map(|row| row.id.clone()).collect::<Vec<_>>();
        let tall = |rows: &[Row], count: usize| {
            let (tops, _) = list::tops(&list::lines_for(rows, true));
            tops[count]
        };
        // Every line of `before` still in view at the same height in `after`.
        let kept = |before: &[Row], after: &[Row], view: f32| {
            let drawn = |rows: &[Row]| {
                let lines = list::lines_for(rows, true);
                let (tops, _) = list::tops(&lines);
                list::visible(&lines, 0.0, view)
                    .map(|at| {
                        let what = match &lines[at] {
                            list::Line::Heading(label) => format!("heading:{label}"),
                            list::Line::Row(row) | list::Line::Stacked(row) => {
                                rows[*row].id.clone()
                            }
                        };
                        (what, tops[at])
                    })
                    .collect::<Vec<_>>()
            };
            drawn(after).starts_with(&drawn(before))
        };

        // Web Search offers above twenty files and the page below them, the view showing the
        // first six lines: where tabs go is after the files, out of view.
        let section: Vec<String> = ids(&fallbacks("a", &defaults(), None));
        let section_first = |landed: &[Row]| {
            let all = ids(landed);
            all.len() >= section.len() && all[..section.len()] == section[..]
        };
        let mut long: Vec<Row> = offers("a", None, &defaults(), None);
        long.extend((0..20).map(file));
        long.push(page.clone());
        let long = list::in_display_order(long);
        let view = tall(&long, 6);
        let landed = landed_late_tabs(&long, vec![tab("Mail")], 0.0, view);
        assert_eq!(
            ids(&landed)[section.len() + 20],
            tab("Mail").id,
            "{:?}",
            ids(&landed)
        );
        assert!(section_first(&landed), "{:?}", ids(&landed));

        // Every row in view: the tabs come after every row without moving any line in view.
        let mut short: Vec<Row> = offers("a", None, &defaults(), None);
        short.extend([file(0), page.clone()]);
        let short = list::in_display_order(short);
        let view = tall(&short, list::lines_for(&short, true).len() - 1) + 400.0;
        let landed = landed_late_tabs(&short, vec![tab("Mail")], 0.0, view);
        let mut wanted = ids(&short);
        wanted.push(tab("Mail").id);
        assert_eq!(ids(&landed), wanted);
        assert!(kept(&short, &landed, view), "a line in view moved");

        // A tab already shown in view above the page: the new tab goes below every row under a
        // heading of its own, and the tab shown is not shown twice.
        let mut shown: Vec<Row> = offers("a", None, &defaults(), None);
        shown.extend([file(0), tab("Old"), page.clone()]);
        let shown = list::in_display_order(shown);
        let landed = landed_late_tabs(&shown, vec![tab("Mail"), tab("Old")], 0.0, view);
        let mut wanted = ids(&shown);
        wanted.push(tab("Mail").id);
        assert_eq!(ids(&landed), wanted);
        let mail = landed
            .iter()
            .find(|row| row.id == tab("Mail").id)
            .expect("the tab landed");
        assert_eq!(mail.group, MORE_TABS);
        assert!(kept(&shown, &landed, view), "a line in view moved");
        assert_eq!(
            ids(&list::in_display_order(landed.clone())),
            ids(&landed),
            "drawn in another order than placed"
        );

        // One group, its heading drawn from the first: the tabs come after it.
        let alone = vec![file(0), file(1)];
        assert!(
            matches!(
                list::lines_for(&alone, true).first(),
                Some(list::Line::Heading(_))
            ),
            "a typed query's one group drew no heading"
        );
        let landed = landed_late_tabs(&alone, vec![tab("Mail")], 0.0, 400.0);
        assert_eq!(ids(&landed), [file(0).id, file(1).id, tab("Mail").id]);
        assert!(kept(&alone, &landed, 400.0), "a line in view moved");
    }

    #[test]
    fn order_typed_places_web_search_after_main_results_and_above_files() {
        let app = command("app:spotify", "Spotify");
        let file = file_row(&FileHit {
            path: r"C:\Users\Brandon\spotify-notes.txt".into(),
            name: "spotify-notes.txt".into(),
            is_dir: false,
            snippet: None,
            demoted: false,
        });
        let tab = tab_row(
            "browser-tab:1:sp",
            "Spotify Web",
            "Edge",
            None,
            None,
            "1:0::x",
        );
        let page = page_row(&Hit {
            title: "Spotify".into(),
            url: "https://open.spotify.com/".into(),
            browser: "Edge".into(),
            bookmark: false,
            visits: 3,
            icon: None,
        });
        let web = fallbacks("spotify", &defaults(), None);

        // Files and pages arriving before web search still yield Main -> Web Search -> Files -> Tabs -> Pages.
        let mut mixed = vec![app.clone(), file.clone(), page.clone(), tab.clone()];
        mixed.extend(web.clone());
        let ordered = crate::launcher::list::in_display_order(order_typed(mixed));
        let ids: Vec<&str> = ordered.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "app:spotify",
                web[0].id.as_str(),
                web[1].id.as_str(),
                web[2].id.as_str(),
                file.id.as_str(),
                tab.id.as_str(),
                page.id.as_str(),
            ]
        );
    }

    #[test]
    fn order_typed_for_promotes_exact_folder_above_weak_results_and_web_search() {
        let weak_setting = row(&SearchResult {
            id: "setting:entry:hide".into(),
            extension: "setting".into(),
            extension_title: "Windows Settings".into(),
            title: "Hide your account profile information".into(),
            subtitle: "Personalization".into(),
            mode: "setting".into(),
            entrypoint: "ms-settings:personalization-start".into(),
            icon: None,
            panel: None,
            toggle: None,
            matched: vec![0, 1, 5, 6, 8, 26],
            alias: None,
            heading: Some("Results".into()),
            strong: false,
            learned: false,
        });
        let exact_folder = file_row(&FileHit {
            path: r"C:\hiyori".into(),
            name: "hiyori".into(),
            is_dir: true,
            snippet: None,
            demoted: false,
        });
        let child_file = file_row(&FileHit {
            path: r"C:\hiyori\package.json".into(),
            name: "package.json".into(),
            is_dir: false,
            snippet: None,
            demoted: false,
        });
        let web = fallbacks("hiyori", &defaults(), None);

        // Regardless of arrival order, exact folder `C:\hiyori` leads at row 0 (Results),
        // ahead of both weak non-contiguous Settings rows and Web Search fallbacks, while
        // secondary files inside `C:\hiyori` stay cleanly in `Files` below Web Search.
        let mut mixed = vec![weak_setting.clone()];
        mixed.extend(web.clone());
        mixed.push(child_file.clone());
        mixed.push(exact_folder.clone());
        let ordered =
            crate::launcher::list::in_display_order(order_typed_for(mixed, "hiyori"));
        let ids: Vec<&str> = ordered.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids[0], exact_folder.id.as_str(), "exact folder must be row 0: {ids:?}");
        assert_eq!(ordered[0].group, "Results");
        let pos = |id: &str| ids.iter().position(|one| *one == id).unwrap();
        assert!(pos(&exact_folder.id) < pos(&weak_setting.id), "{ids:?}");
        assert!(pos(&exact_folder.id) < pos(&web[0].id), "{ids:?}");
        assert!(pos(&web[0].id) < pos(&child_file.id), "{ids:?}");

        // Idempotent when called a second time after offers/pages arrive.
        let again =
            crate::launcher::list::in_display_order(order_typed_for(ordered.clone(), "hiyori"));
        assert_eq!(
            again.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            ids
        );

        // When multiple folders share the exact name, shallower paths beat deeply nested copies.
        let deep_folder = file_row(&FileHit {
            path: r"C:\Users\Brandon\backup\old\hiyori".into(),
            name: "hiyori".into(),
            is_dir: true,
            snippet: None,
            demoted: false,
        });
        let depth_ordered = crate::launcher::list::in_display_order(order_typed_for(
            vec![deep_folder.clone(), exact_folder.clone()],
            "hiyori",
        ));
        assert_eq!(
            depth_ordered.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            vec![exact_folder.id.as_str(), deep_folder.id.as_str()]
        );

        // When no exact file/folder is promoted, search_root's main-result order stays intact
        // (e.g. a learned initials pick is never demoted below a mid-word substring hit).
        let initials_app = row(&SearchResult {
            id: "app:vscode".into(),
            extension: "app".into(),
            extension_title: "Applications".into(),
            title: "Visual Studio Code".into(),
            subtitle: String::new(),
            mode: "app".into(),
            entrypoint: "Code.exe".into(),
            icon: None,
            panel: None,
            toggle: None,
            matched: vec![0, 7, 14, 15, 16, 17],
            alias: None,
            heading: Some("Results".into()),
            strong: true,
            learned: false,
        });
        let midword_app = row(&SearchResult {
            id: "app:devscode".into(),
            extension: "app".into(),
            extension_title: "Applications".into(),
            title: "Devscode Helper".into(),
            subtitle: String::new(),
            mode: "app".into(),
            entrypoint: "devscode.exe".into(),
            icon: None,
            panel: None,
            toggle: None,
            matched: vec![2, 3, 4, 5, 6, 7],
            alias: None,
            heading: Some("Results".into()),
            strong: false,
            learned: false,
        });
        let kept = crate::launcher::list::in_display_order(order_typed_for(
            vec![initials_app.clone(), midword_app.clone()],
            "vscode",
        ));
        assert_eq!(
            kept.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            vec![initials_app.id.as_str(), midword_app.id.as_str()]
        );

        // Demoted system files/folders (D313: C:\Windows\Temp, System32 DLLs) must NEVER promote
        // above Web Search or above a deeper user folder with the same exact name.
        let win_temp = file_row(&FileHit {
            path: r"C:\Windows\Temp".into(),
            name: "Temp".into(),
            is_dir: true,
            snippet: None,
            demoted: true,
        });
        let user_temp = file_row(&FileHit {
            path: r"C:\Users\Brandon\Projects\app\temp".into(),
            name: "temp".into(),
            is_dir: true,
            snippet: None,
            demoted: false,
        });
        let web_temp = fallbacks("temp", &defaults(), None);
        let mut temp_rows = vec![win_temp.clone(), user_temp.clone()];
        temp_rows.extend(web_temp.clone());
        let temp_ordered =
            crate::launcher::list::in_display_order(order_typed_for(temp_rows, "temp"));
        let temp_ids: Vec<&str> = temp_ordered.iter().map(|r| r.id.as_str()).collect();
        let tpos = |id: &str| temp_ids.iter().position(|one| *one == id).unwrap();
        assert_eq!(temp_ids[0], user_temp.id.as_str(), "{temp_ids:?}");
        assert!(tpos(&web_temp[0].id) < tpos(&win_temp.id), "{temp_ids:?}");

        let sys_dll = file_row(&FileHit {
            path: r"C:\Windows\System32\traffic.dll".into(),
            name: "traffic.dll".into(),
            is_dir: false,
            snippet: None,
            demoted: true,
        });
        let web_traffic = fallbacks("traffic", &defaults(), None);
        let mut traffic_rows = vec![sys_dll.clone()];
        traffic_rows.extend(web_traffic.clone());
        let traffic_ordered =
            crate::launcher::list::in_display_order(order_typed_for(traffic_rows, "traffic"));
        assert_eq!(traffic_ordered[0].id, web_traffic[0].id);

        // User-learned picks (MatchClass::Learned), boosted FlashRail Settings ("preferences"),
        // and non-ASCII aliases stay Tier 0 even when an exact file/folder exists on disk.
        let mut learned_vscode = initials_app.clone();
        learned_vscode.learned = true;
        let vscode_folder = file_row(&FileHit {
            path: r"C:\Projects\vscode".into(),
            name: "vscode".into(),
            is_dir: true,
            snippet: None,
            demoted: false,
        });
        let learned_ordered = crate::launcher::list::in_display_order(order_typed_for(
            vec![learned_vscode.clone(), vscode_folder.clone()],
            "vscode",
        ));
        assert_eq!(learned_ordered[0].id, learned_vscode.id);

        let fr_settings = row(&SearchResult {
            id: "flashrail:settings".into(),
            extension: "flashrail".into(),
            extension_title: "FlashRail".into(),
            title: "FlashRail Settings".into(),
            subtitle: String::new(),
            mode: "builtin".into(),
            entrypoint: "settings".into(),
            icon: None,
            panel: None,
            toggle: None,
            matched: Vec::new(),
            alias: None,
            heading: Some("Results".into()),
            strong: true,
            learned: false,
        });
        let prefs_json = file_row(&FileHit {
            path: r"C:\Users\Brandon\preferences.json".into(),
            name: "preferences.json".into(),
            is_dir: false,
            snippet: None,
            demoted: false,
        });
        let prefs_ordered = crate::launcher::list::in_display_order(order_typed_for(
            vec![fr_settings.clone(), prefs_json.clone()],
            "preferences",
        ));
        assert_eq!(prefs_ordered[0].id, fr_settings.id);

        let mut cafe_app = initials_app.clone();
        cafe_app.id = "app:cafe".into();
        cafe_app.title = "Espresso Machine".into();
        cafe_app.alias = Some("Caf\u{00e9}".into());
        let cafe_folder = file_row(&FileHit {
            path: "C:\\caf\u{00e9}".into(),
            name: "caf\u{00e9}".into(),
            is_dir: true,
            snippet: None,
            demoted: false,
        });
        let cafe_ordered = crate::launcher::list::in_display_order(order_typed_for(
            vec![cafe_app.clone(), cafe_folder.clone()],
            "caf\u{00e9}",
        ));
        assert_eq!(cafe_ordered[0].id, cafe_app.id);

        // Long 4+ word descriptive Windows Settings sentences yield to exact verbatim files/folders,
        // while concise Windows Settings page names ("Windows Update") still lead.
        let long_setting = row(&SearchResult {
            id: "setting:resume-spotify".into(),
            extension: "setting".into(),
            extension_title: "Windows Settings".into(),
            title: "Turn resume on or off for Spotify".into(),
            subtitle: "Apps".into(),
            mode: "setting".into(),
            entrypoint: "ms-settings:appsfeatures".into(),
            icon: None,
            panel: None,
            toggle: None,
            matched: vec![5, 6, 7, 8, 9, 10],
            alias: None,
            heading: Some("Results".into()),
            strong: true,
            learned: false,
        });
        let resume_doc = file_row(&FileHit {
            path: r"C:\Users\Brandon\Documents\resume.docx".into(),
            name: "resume.docx".into(),
            is_dir: false,
            snippet: None,
            demoted: false,
        });
        let resume_ordered = crate::launcher::list::in_display_order(order_typed_for(
            vec![long_setting.clone(), resume_doc.clone()],
            "resume",
        ));
        assert_eq!(resume_ordered[0].id, resume_doc.id);

        let short_setting = row(&SearchResult {
            id: "setting:windowsupdate".into(),
            extension: "setting".into(),
            extension_title: "Windows Settings".into(),
            title: "Windows Update".into(),
            subtitle: "Windows Update".into(),
            mode: "setting".into(),
            entrypoint: "ms-settings:windowsupdate".into(),
            icon: None,
            panel: None,
            toggle: None,
            matched: vec![8, 9, 10, 11, 12, 13],
            alias: None,
            heading: Some("Results".into()),
            strong: true,
            learned: false,
        });
        let update_folder = file_row(&FileHit {
            path: r"C:\Users\Brandon\update".into(),
            name: "update".into(),
            is_dir: true,
            snippet: None,
            demoted: false,
        });
        let update_ordered = crate::launcher::list::in_display_order(order_typed_for(
            vec![short_setting.clone(), update_folder.clone()],
            "update",
        ));
        assert_eq!(update_ordered[0].id, short_setting.id);
    }

    #[test]
    fn replace_files_and_files_unchanged_preserve_non_file_rows() {
        let exact_folder = file_row(&FileHit {
            path: r"C:\hiyori".into(),
            name: "hiyori".into(),
            is_dir: true,
            snippet: None,
            demoted: false,
        });
        let child_file = file_row(&FileHit {
            path: r"C:\hiyori\package.json".into(),
            name: "package.json".into(),
            is_dir: false,
            snippet: None,
            demoted: false,
        });
        let new_file = file_row(&FileHit {
            path: r"C:\hiyori\notes.md".into(),
            name: "notes.md".into(),
            is_dir: false,
            snippet: None,
            demoted: false,
        });
        let web = fallbacks("hiyori", &defaults(), None);

        let mut initial = vec![exact_folder.clone(), child_file.clone()];
        initial.extend(web.clone());
        let displayed = crate::launcher::list::in_display_order(order_typed_for(initial, "hiyori"));

        // Identical files on a background FileIndexChanged event must compare unchanged even
        // though `displayed` promoted `exact_folder` into `Results` while incoming hits arrive
        // under `Files`.
        assert!(files_unchanged(
            &displayed,
            &[child_file.clone(), exact_folder.clone()],
            None,
            "hiyori",
        ));

        // Adding a new file or a gap notice reports changed and updates in-place without dropping
        // Web Search rows or losing Row 0.
        assert!(!files_unchanged(
            &displayed,
            &[exact_folder.clone(), child_file.clone(), new_file.clone()],
            None,
            "hiyori",
        ));
        let updated = crate::launcher::list::in_display_order(replace_files(
            &displayed,
            vec![exact_folder.clone(), child_file.clone(), new_file.clone()],
            None,
            "hiyori",
        ));
        let ids: Vec<&str> = updated.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids[0], exact_folder.id.as_str());
        assert!(ids.contains(&web[0].id.as_str()));
        assert!(ids.contains(&new_file.id.as_str()));

        // Deleting a folder that had demoted `url:typed` restores `url:typed` cleanly to row 0.
        let paint_folder = file_row(&FileHit {
            path: r"D:\paint.net".into(),
            name: "paint.net".into(),
            is_dir: true,
            snippet: None,
            demoted: false,
        });
        let paint_with_url = with_typed_address(Vec::new(), "paint.net", None);
        let (demoted_rows, _) = typed_address_below_names(
            [paint_with_url, vec![paint_folder]].concat(),
            "paint.net",
        );
        let paint_shown =
            crate::launcher::list::in_display_order(order_typed_for(demoted_rows, "paint.net"));
        assert_eq!(paint_shown[0].id, r"file:D:\paint.net");
        let after_delete = crate::launcher::list::in_display_order(replace_files(
            &paint_shown,
            Vec::new(),
            None,
            "paint.net",
        ));
        assert_eq!(after_delete[0].id, "url:typed");
        assert_eq!(after_delete[0].group, TYPED_ADDRESS);

        // Deleting a folder when an app of the same name is present restores `url:typed` from
        // `"Website"` back to the offers heading (`Use "paint.net" with…`), not `Website`.
        let paint_app = command("app:paintnet", "Paint.NET");
        let paint_folder2 = file_row(&FileHit {
            path: r"D:\paint.net".into(),
            name: "paint.net".into(),
            is_dir: true,
            snippet: None,
            demoted: false,
        });
        let paint_offers = offers("paint.net", None, &defaults(), None);
        let (demoted_with_app, _) = typed_address_below_names(
            [vec![paint_app], paint_offers, vec![paint_folder2]].concat(),
            "paint.net",
        );
        let shown_with_app = crate::launcher::list::in_display_order(order_typed_for(
            demoted_with_app,
            "paint.net",
        ));
        let restored_with_app = crate::launcher::list::in_display_order(replace_files(
            &shown_with_app,
            Vec::new(),
            None,
            "paint.net",
        ));
        let url_row = restored_with_app
            .iter()
            .find(|r| r.id == "url:typed")
            .expect("url:typed stays present");
        assert_eq!(url_row.group, crate::websearch::heading("paint.net"));

        // Jump-list rows (`mode == "file"`, `extension == "files"`, `extension_title == "Recent"`),
        // open tabs, browser pages, and `file:typed` survive `files_unchanged` and `replace_files`
        // intact, even when the file index returns a file with the same path as a jump-list row.
        let jump_row = row(&SearchResult {
            id: r"file:C:\Users\Brandon\report.pdf".into(),
            extension: "files".into(),
            extension_title: "Recent".into(),
            title: "report.pdf".into(),
            subtitle: r"C:\Users\Brandon\report.pdf".into(),
            mode: "file".into(),
            entrypoint: r"C:\Users\Brandon\report.pdf".into(),
            icon: None,
            panel: None,
            toggle: None,
            matched: Vec::new(),
            alias: None,
            heading: None,
            strong: false,
            learned: false,
        });
        assert!(jump_row.jumplist);
        assert!(!is_real_file_row(&jump_row));
        let dup_index_file = file_row(&FileHit {
            path: r"C:\Users\Brandon\report.pdf".into(),
            name: "report.pdf".into(),
            is_dir: false,
            snippet: None,
            demoted: false,
        });
        let open_tab = tab_row(
            "browser-tab:edge:1",
            "Recent docs",
            "Edge",
            None,
            Some("https://example.com"),
            "edge:1",
        );
        let page = page_row(&crate::browsers::Hit {
            title: "Recent bookmark".into(),
            url: "https://example.com/recent".into(),
            browser: "Edge".into(),
            bookmark: true,
            visits: 1,
            icon: None,
        });
        let mixed_recent = crate::launcher::list::in_display_order(order_typed_for(
            vec![jump_row.clone(), open_tab.clone(), page.clone()],
            "recent",
        ));
        assert!(files_unchanged(&mixed_recent, &[], None, "recent"));
        assert!(files_unchanged(&mixed_recent, &[dup_index_file], None, "recent"));
        let after_recent = crate::launcher::list::in_display_order(replace_files(
            &mixed_recent,
            vec![new_file.clone()],
            None,
            "recent",
        ));
        let rids: Vec<&str> = after_recent.iter().map(|r| r.id.as_str()).collect();
        assert!(rids.contains(&jump_row.id.as_str()), "jump list row must survive: {rids:?}");
        assert!(rids.contains(&open_tab.id.as_str()), "open tab must survive: {rids:?}");
        assert!(rids.contains(&page.id.as_str()), "browser page must survive: {rids:?}");
        assert!(rids.contains(&new_file.id.as_str()), "new file must appear: {rids:?}");
    }

    #[test]
    fn takes_anything_with_a_scheme() {
        for text in [
            "https://example.com",
            "http://localhost:1425",
            "https://example.com/a/b?c=d#e",
            "ftp://files.example.org",
        ] {
            assert!(is_url(text), "{text} is an address");
        }
    }

    #[test]
    fn takes_a_bare_host() {
        for text in ["example.com", "www.bbc.co.uk", "github.com/winters27/sill"] {
            assert!(is_url(text), "{text} is an address");
        }
    }

    #[test]
    fn leaves_ordinary_queries_alone() {
        for text in [
            "notepad",
            "visual studio code",
            "how do i center a div",
            "flashrail",
            "2 + 2",
            "",
            "   ",
        ] {
            assert!(!is_url(text), "{text} is not an address");
        }
    }

    #[test]
    fn leaves_file_names_alone() {
        for text in [
            "readme.md",
            "notepad.exe",
            "main.rs",
            "package.json",
            "docker-compose.yml",
            "screenshot.png",
            "build.ps1",
            "report.docx",
            "budget.xlsx",
            "data.csv",
            "photo.jpeg",
            "setup.msi",
            "main.go",
            "song.mp3",
            "notes.xml",
        ] {
            assert!(!is_url(text), "{text} is a file name");
        }
    }

    /// **A host is an address when the Public Suffix List knows its ending** (CB2 M3): `.net`,
    /// `.dev`, `.app` and `.io` names are; a suffix alone (`co.uk`), a name under a wildcard rule
    /// (`foo.ck`) and an ending the list does not know are not, an exception to a wildcard
    /// (`www.ck`) is; an IP address is, and `localhost` with a port.
    #[test]
    fn takes_a_host_the_public_suffix_list_knows() {
        for text in [
            "paint.net",
            "web.dev",
            "notion.app",
            "socket.io",
            "example.co.uk",
            "news.bbc.co.uk/sport",
            "www.ck",
            "192.168.1.20",
            "192.168.1.20:8080/admin",
            "[::1]:3000",
            "localhost:1425",
            "Paint.NET",
        ] {
            assert!(is_url(text), "{text} is an address");
        }
        for text in [
            "co.uk",
            "foo.ck",
            "localhost",
            "e.g",
            "1.5",
            "a.b",
            "x.notatld",
        ] {
            assert!(!is_url(text), "{text} is not an address");
        }
    }

    /// The vendored Public Suffix List is the one its source line names, never changed by hand
    /// (its SHA-256, line endings as the checkout wrote them taken back to the file's own LF),
    /// and the table `build.rs` makes of it holds every rule it has, sorted, for the binary search.
    #[test]
    fn the_public_suffix_list_is_the_one_vendored() {
        use sha2::Digest;
        let text = include_str!("../../../../vendor/public_suffix_list.dat").replace("\r\n", "\n");
        let sum: String = sha2::Sha256::digest(text.as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(
            sum,
            "88ba7239ff5d73a9fd4037aca6007dc8d1a8de22af34463b56e2a2585a74e6fc"
        );
        let table = public_suffixes::PUBLIC_SUFFIXES;
        assert!(table.len() > 9_000);
        assert!(
            table.windows(2).all(|pair| pair[0] < pair[1]),
            "the table is not sorted"
        );
        for rule in text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with("//"))
        {
            assert!(is_rule(rule), "{rule} is not in the table");
        }
    }

    fn command(id: &str, title: &str) -> Row {
        row(&SearchResult {
            id: id.into(),
            extension: "apps".into(),
            extension_title: "Applications".into(),
            title: title.into(),
            subtitle: String::new(),
            mode: "app".into(),
            entrypoint: "x".into(),
            icon: None,
            panel: None,
            toggle: None,
            matched: Vec::new(),
            alias: None,
            heading: None,
            strong: false,
            learned: false,
        })
    }

    /// **A typed address is never above a command or a file named what was typed** (CB2 M3):
    /// `paint.net` beside Paint.NET leaves the app first (the address waits among the offers),
    /// `web.dev` with no such command puts the address first, and a folder named `paint.net`
    /// arriving with the files moves an address already at the top down among the offers,
    /// before the web search.
    #[test]
    fn a_typed_address_is_never_above_a_command_or_file_of_that_name() {
        let ids = |rows: &[Row]| rows.iter().map(|row| row.id.clone()).collect::<Vec<_>>();
        let rows = with_typed_address(vec![command("app:paint", "Paint.NET")], "paint.net", None);
        assert_eq!(ids(&rows), ["app:paint"]);
        let offered = offers("paint.net", None, &defaults(), None);
        assert_eq!(
            ids(&offered),
            [
                "url:typed",
                "fallback:google",
                "fallback:duckduckgo",
                "fallback:quickAi",
            ]
        );
        let rows = with_typed_address(vec![command("app:web", "Web Browser")], "web.dev", None);
        assert_eq!(ids(&rows), ["url:typed", "app:web"]);
        assert!(offers("budget.xlsx", None, &defaults(), None)
            .iter()
            .all(|row| row.id != "url:typed"));

        let folder = file_row(&FileHit {
            name: "paint.net".into(),
            path: r"D:\paint.net".into(),
            is_dir: true,
            snippet: None,
            demoted: false,
        });
        let mut on_screen =
            with_typed_address(vec![command("app:x", "Paintbrush")], "paint.net", None);
        assert_eq!(ids(&on_screen), ["url:typed", "app:x"]);
        on_screen.push(folder.clone());
        on_screen.extend(offers("paint.net", None, &defaults(), None));
        let on_screen = crate::launcher::rows::one_per_id(on_screen);
        let (placed, moved) = typed_address_below_names(on_screen, "paint.net");
        assert!(moved);
        assert_eq!(
            ids(&crate::launcher::list::in_display_order(placed)),
            [
                "app:x",
                folder.id.as_str(),
                "url:typed",
                "fallback:google",
                "fallback:duckduckgo",
                "fallback:quickAi",
            ]
        );
        let (_, moved) = typed_address_below_names(
            with_typed_address(vec![command("app:x", "Paintbrush")], "paint.net", None),
            "paint.net",
        );
        assert!(!moved, "an address with nothing named so below it moved");
    }

    /// **A file's name is never the Enter target as an address, nor an email address one**
    /// (CB2B M4): a bare name ending in a domain that is a common file ending is offered among
    /// the offers but never put at the top; an address with a scheme, `www.`, a path or a port
    /// still leads; `name@gmail.com` is no address at all.
    #[test]
    fn a_files_name_is_offered_but_never_leads() {
        let ids = |rows: &[Row]| rows.iter().map(|row| row.id.clone()).collect::<Vec<_>>();
        for name in [
            "video.mov",
            "logo.ai",
            "main.tf",
            "Makefile.am",
            "Makefile.in",
            "script.pl",
            "libfoo.so",
            "notes.one",
            "messages.mo",
            "main.cc",
            "doc.ps",
            "Module.pm",
            "setup.cab",
            "driver.cat",
            "app.pro",
            "book.mobi",
            "rules.mk",
            "card.pub",
            "install.run",
            "main.ml",
            "configure.ac",
            "score.ly",
            "config.fish",
            "module.tm",
            "player.gd",
        ] {
            assert!(!may_lead(name), "{name} leads");
            assert_eq!(
                ids(&with_typed_address(Vec::new(), name, None)),
                Vec::<String>::new(),
                "{name} was put at the top"
            );
            assert!(
                ids(&offers(name, None, &[], None)).contains(&"url:typed".to_string()),
                "{name} is no longer offered"
            );
        }
        for leads in [
            "paint.net",
            "web.dev",
            "https://main.tf",
            "www.main.tf",
            "main.tf/docs",
        ] {
            assert!(may_lead(leads), "{leads}");
        }
        for email in ["name@gmail.com", "a.b@example.org/x"] {
            assert!(!is_url(email), "{email} is an address");
            assert!(offers(email, None, &[], None).is_empty(), "{email}");
        }
        assert!(is_url("https://name@example.com/"), "a scheme with a user");
    }

    /// **Every common file ending the vendored list knows as a domain never leads** (CB3 m7):
    /// `name.<ending>` for each of [`COMMON_FILE_ENDINGS`] is not an address, or is one that is
    /// never put at the top; a list updated with such a domain fails here, naming it.
    #[test]
    fn no_common_file_ending_leads_as_an_address() {
        let leading: Vec<&str> = COMMON_FILE_ENDINGS
            .iter()
            .copied()
            .filter(|ending| may_lead(&format!("name.{ending}")))
            .collect();
        assert_eq!(
            leading,
            Vec::<&str>::new(),
            "file endings that lead as addresses: add each to FILE_LIKE_DOMAINS"
        );
    }

    #[test]
    fn does_not_offer_to_open_half_a_scheme() {
        assert!(!is_url("https://"));
        assert!(!is_url("http:/"));
    }

    #[test]
    fn leaves_a_path_alone() {
        assert!(!is_url("C:\\Users\\Brandon"));
        assert!(!is_url("C:/Users/Brandon"));
    }

    #[test]
    fn puts_a_scheme_on_a_bare_host_and_leaves_one_that_has_it() {
        assert_eq!(as_url("example.com"), "https://example.com");
        assert_eq!(as_url("  www.bbc.co.uk "), "https://www.bbc.co.uk");
        assert_eq!(as_url("http://localhost:1425"), "http://localhost:1425");
    }

    #[test]
    fn takes_a_drive_a_share_and_a_shell_variable() {
        for text in [
            "C:\\Users\\Brandon",
            "C:/Users/Brandon",
            "c:\\",
            "\\\\nas\\media",
            "%APPDATA%\\app.winters.flashrail",
            "%USERPROFILE%/Desktop",
        ] {
            assert!(is_path(text), "{text} is a path");
        }
    }

    #[test]
    fn leaves_everything_else_alone() {
        for text in ["notepad", "and/or", "C:", "https://example.com", "2/3", ""] {
            assert!(!is_path(text), "{text} is not a path");
        }
    }

    #[test]
    fn a_blank_query_wants_nothing_below_its_commands() {
        assert!(!wanted(""));
        assert!(!wanted("  \t"));
        assert!(wanted(" a "));
    }

    #[test]
    fn the_offers_come_address_path_then_the_web_search_last() {
        let ids = |rows: Vec<Row>| rows.into_iter().map(|r| r.id).collect::<Vec<_>>();
        let google = [crate::websearch::Command::Web {
            key: "google".into(),
            name: "Google".into(),
            url: "https://www.google.com/search?q={query}".into(),
        }];
        assert_eq!(
            ids(offers(" example.com ", None, &google, None)),
            ["url:typed", "fallback:google"]
        );
        assert_eq!(
            ids(offers("C:\\Users", None, &google, None)),
            ["file:typed", "fallback:google"]
        );
        assert_eq!(
            ids(offers("notepad", None, &[], None)),
            Vec::<String>::new()
        );

        let [address, _] = <[Row; 2]>::try_from(offers(
            "example.com",
            Some(r"C:\Edge\msedge.exe"),
            &google,
            None,
        ))
        .unwrap();
        assert_eq!(address.title, "Open https://example.com");
        assert_eq!(address.target, "https://example.com");
        assert_eq!(address.mode, "url");
        assert_eq!(address.group, TYPED_ADDRESS);
        assert_eq!(address.kind, "Website");
        assert_eq!(
            address.icon,
            crate::launcher::marks::Icon::File {
                path: r"C:\Edge\msedge.exe".into(),
                letter: "O".into()
            }
        );

        let [path, _] = <[Row; 2]>::try_from(offers("D:/Music", None, &google, None)).unwrap();
        assert_eq!(path.title, "Open D:/Music");
        assert_eq!(
            (path.mode.as_str(), path.target.as_str()),
            ("file", "D:/Music")
        );
        assert_eq!(path.group, "Files");
        assert_eq!(path.kind, "Path", "a typed path claims to be a file");
    }

    /// **The fallback commands are a section headed `Use "<query>" with…`** (D235 a, e): in the
    /// order the preferences hold them, each titled and marked as Raycast's are, "Command" on
    /// the right; alone when nothing else matches, under its own heading at the foot when other
    /// rows do; none for a blank query or an empty list. No "Search for" row is left.
    #[test]
    fn the_fallback_commands_are_a_section_at_the_foot() {
        use crate::launcher::list::{lines_for, Line};
        use crate::launcher::marks::Icon;
        let edge = r"C:\Edge\msedge.exe";
        let rows = fallbacks(" qqzzv ", &defaults(), Some(edge));
        let said: Vec<(&str, &str, &str, &str, &str)> = rows
            .iter()
            .map(|row| {
                (
                    row.id.as_str(),
                    row.title.as_str(),
                    row.source.as_str(),
                    row.kind.as_str(),
                    row.target.as_str(),
                )
            })
            .collect();
        assert_eq!(
            said,
            [
                (
                    "fallback:google",
                    "Google Search",
                    "Web Searches",
                    "Command",
                    "qqzzv"
                ),
                (
                    "fallback:duckduckgo",
                    "DuckDuckGo Search",
                    "Web Searches",
                    "Command",
                    "qqzzv"
                ),
                ("fallback:quickAi", "Quick AI", "AI Chat", "Command", "qqzzv"),
            ]
        );
        for row in &rows {
            assert_eq!(row.group, "Use \u{201c}qqzzv\u{201d} with\u{2026}");
            assert_eq!(row.mode, "websearch");
            assert_eq!(
                crate::launcher::footer::open_word(Some(row)),
                Some("Open"),
                "{}",
                row.id
            );
        }
        assert_eq!(
            rows[0].icon,
            Icon::File {
                path: edge.into(),
                letter: "G".into()
            },
            "a web search wears the browser it opens in"
        );
        assert_eq!(
            fallbacks("qqzzv", &defaults(), None)[0].icon,
            Icon::Tile("websearch".into())
        );
        assert_eq!(rows.len(), 3);
        assert!(
            rows.iter().any(|row| row.id == "fallback:quickAi"),
            "native Quick AI fallback is offered once flashrail:ask is drawn natively"
        );
        assert!(fallbacks("  ", &defaults(), None).is_empty());
        assert!(offers("qqzzv", None, &[], None).is_empty());
        assert!(
            offers("qqzzv", None, &defaults(), None)
                .iter()
                .all(|row| row.title != "Search for qqzzv"),
            "the one web search row is still offered"
        );

        // Alone: the section's heading, then its rows.
        let alone = lines_for(&rows, true);
        assert_eq!(
            alone[0],
            Line::Heading("Use \u{201c}qqzzv\u{201d} with\u{2026}".into())
        );
        assert_eq!(alone.len(), 4);
        // At the foot: a command, then the section under its own heading.
        let mut both = vec![command("app:q", "Qq app")];
        both.extend(offers("qqzzv", None, &defaults(), None));
        let both = crate::launcher::list::in_display_order(both);
        assert_eq!(both[0].id, "app:q");
        let lines = lines_for(&both, true);
        assert_eq!(
            lines[2],
            Line::Heading("Use \u{201c}qqzzv\u{201d} with\u{2026}".into())
        );
        assert_eq!(lines.last(), Some(&Line::Row(3)));
    }

    #[test]
    fn the_file_search_row_says_why_files_cannot_be_searched() {
        let indexing = gap_row(Missing::Indexing);
        assert_eq!(indexing.id, "flashrail:file-search");
        assert_eq!(indexing.mode, "file-setup");
        assert_eq!(indexing.group, "Files");
        assert_eq!(indexing.title, "Reading your files");
        assert_eq!(indexing.subtitle, "A first pass through your folders");
        assert_eq!(gap_row(Missing::Absent).title, "Turn on file search");
        assert_eq!(
            gap_row(Missing::Absent).subtitle,
            "Flashrail is not reading any folders yet"
        );
        // A notice, not a result: no kind label; the footer says the step Enter takes.
        assert_eq!(indexing.kind, "");
        assert_eq!(indexing.verb, None);
        assert_eq!(gap_row(Missing::Absent).verb, Some("Turn on"));
        assert_eq!(gap_row(Missing::Busy).verb, None);
        assert_eq!(gap_row(Missing::Busy).title, "File index busy");
        assert_eq!(
            gap_row(Missing::Busy).subtitle,
            "Another FlashRail window holds the file index"
        );
        // While the files are being read there is nothing to do: no Open, and Enter does
        // nothing.
        assert_eq!(crate::launcher::footer::open_word(Some(&indexing)), None);
        assert_eq!(
            crate::launcher::footer::open_word(Some(&gap_row(Missing::Busy))),
            None
        );
        assert_eq!(
            crate::launcher::footer::open_word(Some(&gap_row(Missing::Absent))),
            Some("Turn on")
        );
        assert_eq!(crate::launcher::footer::open_word(None), None);
        let plain = file_row(&FileHit {
            name: "a.txt".into(),
            path: "C:\\a.txt".into(),
            is_dir: false,
            snippet: None,
            demoted: false,
        });
        assert_eq!(
            crate::launcher::footer::open_word(Some(&plain)),
            Some("Open")
        );
    }

    /// **A tab's and a page's marks are where they matched** (D217 d): a letter skipped marks
    /// the title's letters, and a word of the address marks the address in the subtitle, after
    /// the browser's name.
    #[test]
    fn a_tab_and_a_page_are_marked_in_the_title_and_the_address() {
        let tab = tab_row(
            "browser-tab:1:k",
            "Inbox (3)",
            "Edge",
            None,
            Some("https://mail.example.com/inbox"),
            "where",
        );
        let page = page_row(&Hit {
            title: "StreamNook".into(),
            url: "https://streamnook.example/".into(),
            browser: "Zen".into(),
            bookmark: false,
            visits: 1,
            icon: None,
        });
        let [tab] = <[Row; 1]>::try_from(matched(vec![tab], "mail")).unwrap();
        assert!(tab.matched.is_empty());
        let marked: String = tab
            .source
            .chars()
            .enumerate()
            .filter(|(at, _)| tab.source_matched.contains(at))
            .map(|(_, c)| c)
            .collect();
        assert_eq!(marked, "mail", "{:?} in {}", tab.source_matched, tab.source);
        let [page] = <[Row; 1]>::try_from(matched(vec![page], "strnook")).unwrap();
        assert_eq!(page.matched, [0, 1, 2, 6, 7, 8, 9]);
    }

    /// **The footer names Enter's verb per row** (D217 e): "Switch to Tab" on a tab, "Open in
    /// Browser" on a remembered page, "Open" on a fallback command (D235 d).
    #[test]
    fn the_footer_names_what_enter_does_on_each_browser_row() {
        use crate::launcher::footer::open_word;
        let tab = tab_row("t", "Inbox", "Edge", None, None, "w");
        let page = page_row(&Hit {
            title: "A page".into(),
            url: "https://a.example/".into(),
            browser: "Zen".into(),
            bookmark: true,
            visits: 1,
            icon: Some(r"C:\Program Files\Zen Browser\zen.exe".into()),
        });
        let offered = offers("notepad", None, &defaults(), None);
        assert_eq!(open_word(Some(&tab)), Some("Switch to Tab"));
        assert_eq!(open_word(Some(&page)), Some("Open in Browser"));
        assert_eq!(open_word(offered.first()), Some("Open"));
        // The page opens in the browser it came from (D217 h).
        assert_eq!(
            page.program.as_deref(),
            Some(r"C:\Program Files\Zen Browser\zen.exe")
        );
    }

    /// **A typed address is at the top** (D217 f), from the commands' first paint, under a
    /// heading of its own, so the remembered pages that come a moment later file below the
    /// commands and nothing on screen moves; a query that is not an address gets none.
    #[test]
    fn a_typed_address_is_at_the_top_and_stays_there() {
        let app = row(&SearchResult {
            id: "app:github".into(),
            extension: "apps".into(),
            extension_title: "Applications".into(),
            title: "GitHub Desktop".into(),
            subtitle: String::new(),
            mode: "app".into(),
            entrypoint: "x".into(),
            icon: None,
            panel: None,
            toggle: None,
            matched: Vec::new(),
            alias: None,
            heading: None,
            strong: false,
            learned: false,
        });
        let first = with_typed_address(vec![app.clone()], " github.com ", None);
        let ids = |rows: &[Row]| rows.iter().map(|row| row.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&first), ["url:typed", "app:github"]);
        assert_eq!(first[0].target, "https://github.com");
        assert_eq!(first[0].verb, Some("Open in Browser"));
        assert_eq!(
            ids(&with_typed_address(vec![app.clone()], "github", None)),
            ["app:github"]
        );
        // A page and the offers arrive below: the top two lines keep their places.
        let page = page_row(&Hit {
            title: "GitHub".into(),
            url: "https://github.com/".into(),
            browser: "Zen".into(),
            bookmark: false,
            visits: 1,
            icon: None,
        });
        let mut later = first.clone();
        later.push(page);
        later.extend(offers("github.com", None, &defaults(), None));
        let later =
            crate::launcher::list::in_display_order(crate::launcher::rows::one_per_id(later));
        assert_eq!(ids(&later)[..2], ids(&first)[..]);
        assert_eq!(
            later.iter().filter(|row| row.id == "url:typed").count(),
            1,
            "the address was offered twice"
        );
    }

    #[test]
    fn found_rows_carry_v048s_ids_kinds_and_words() {
        let file = file_row(&FileHit {
            name: "notes.txt".into(),
            path: "C:\\notes.txt".into(),
            is_dir: false,
            snippet: None,
            demoted: false,
        });
        assert_eq!(
            (file.id.as_str(), file.mode.as_str(), file.subtitle.as_str()),
            ("file:C:\\notes.txt", "file", "C:\\notes.txt")
        );
        assert_eq!(file.group, "Files");
        let found = file_row(&FileHit {
            name: "notes.txt".into(),
            path: "C:\\notes.txt".into(),
            is_dir: true,
            snippet: Some("the line".into()),
            demoted: false,
        });
        assert_eq!(found.subtitle, "the line");

        let tab = tab_row(
            "browser-tab:1:k",
            "Inbox",
            "Edge",
            None,
            Some("https://mail.example.com/inbox"),
            "where",
        );
        assert_eq!(tab.subtitle, "Edge \u{b7} https://mail.example.com/inbox");
        assert_eq!(tab.kind, "Tab");
        assert_eq!(
            (tab.mode.as_str(), tab.target.as_str()),
            ("browser-tab", "where")
        );
        assert_eq!(tab.group, "Open Tabs");
        assert_eq!(
            tab_row("t", "Inbox", "Edge", None, None, "w").subtitle,
            "Edge"
        );
    }

    #[test]
    fn typed_drive_paths_path_files_and_mounted_drives_outrank_web_search() {
        let drive_row = row(&SearchResult {
            id: r"drive:P:\".into(),
            extension: "drive".into(),
            extension_title: "USB Drive".into(),
            title: "pCloud Drive (P:)".into(),
            subtitle: r"P:\".into(),
            mode: "file".into(),
            entrypoint: r"P:\".into(),
            icon: Some(r"P:\".into()),
            panel: None,
            toggle: None,
            matched: vec![0, 1, 2, 3],
            alias: None,
            heading: Some("Results".into()),
            strong: true,
            learned: false,
        });
        let web_usb = fallbacks("pcloud", &defaults(), None);
        let mut drive_mix = web_usb.clone();
        drive_mix.push(drive_row.clone());
        let ordered_drive =
            crate::launcher::list::in_display_order(order_typed_for(drive_mix, "pcloud"));
        assert_eq!(ordered_drive[0].id, r"drive:P:\");
        assert_eq!(ordered_drive[0].kind, "USB Drive");
        assert!(
            ordered_drive
                .iter()
                .position(|r| r.id == r"drive:P:\")
                .unwrap()
                < ordered_drive
                    .iter()
                    .position(|r| r.id == web_usb[0].id)
                    .unwrap()
        );

        let path_offers = offers(r"E:\Photos", None, &defaults(), None);
        let path_file = file_row(&FileHit {
            path: r"E:\Photos\vacation.jpg".into(),
            name: "vacation.jpg".into(),
            is_dir: false,
            snippet: None,
            demoted: false,
        });
        let mut path_mix = Vec::new();
        path_mix.push(path_file.clone());
        path_mix.extend(path_offers);
        let ordered_path =
            crate::launcher::list::in_display_order(order_typed_for(path_mix, r"E:\Photos"));
        let ids: Vec<&str> = ordered_path.iter().map(|r| r.id.as_str()).collect();
        let pos = |id: &str| ids.iter().position(|one| *one == id).unwrap();
        let first_web = ordered_path.iter().position(is_fallback).unwrap();
        assert_eq!(ids[0], "file:typed", "typed path must be row 0: {ids:?}");
        assert!(
            pos(&path_file.id) < first_web,
            "files inside a typed drive/USB path must outrank Web Search: {ids:?}"
        );
    }
}
