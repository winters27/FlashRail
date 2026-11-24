//! What the launcher puts below the commands for a typed query: the row standing in for files
//! that cannot be searched, the files, open tabs and remembered pages found outside the index,
//! and the offers to open what was typed as an address or a path, or to search the web for it.
//!
//! The order is v0.4.8's: the commands as they were ranked; then, in the same paint, the
//! file-search row when files cannot be searched; then, [`DELAY`] after the commands answered,
//! the files, the tabs and the pages, in that order; then the offers, the web search always last
//! because it answers anything. A blank query gets none of it.

use std::time::Duration;

use crate::browsers::Hit;
use crate::files::{FileHit, Missing};
use crate::launcher::rows::{row, Row};
use crate::registry::SearchResult;

/// How long after the commands answer the slower sources are asked, so a query already
/// replaced by the next keystroke never asks them.
pub const DELAY: Duration = Duration::from_millis(120);

/// Whether `query` gets anything below its commands: something other than spaces was typed.
pub fn wanted(query: &str) -> bool {
    !query.trim().is_empty()
}

/// Endings a file name has that a web address does not, so `readme.md` is not offered as one.
const FILE_ENDINGS: &[&str] = &[
    "exe", "md", "rs", "ts", "js", "json", "html", "css", "py", "sh", "txt", "log", "zip", "pdf",
    "png", "jpg", "gif", "mp4", "app", "dev", "sql", "yml", "yaml", "toml", "lock", "bat", "ps1",
    "dll", "ini", "cfg",
];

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

/// Whether `typed` is a web address somebody means to open.
pub fn is_url(typed: &str) -> bool {
    let text = typed.trim();
    if text.is_empty() || text.chars().any(char::is_whitespace) {
        return false;
    }
    if scheme(text).is_some() {
        // Whatever follows the first `//`, as v0.4.8 split it.
        return text.split("//").nth(1).is_some_and(|rest| !rest.is_empty());
    }
    if text
        .get(..4)
        .is_some_and(|start| start.eq_ignore_ascii_case("www."))
    {
        return text.len() > 4;
    }
    let host = text.split(['/', '?', '#']).next().unwrap_or_default();
    let Some(dot) = host.rfind('.') else {
        return false;
    };
    let last = &host[dot + 1..];
    if last.len() < 2 || !last.chars().all(|c| c.is_ascii_alphabetic()) {
        return false;
    }
    !FILE_ENDINGS.contains(&last.to_ascii_lowercase().as_str())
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
    })
}

/// The row standing in for the files that could not be searched, worded for why.
pub fn gap_row(why: Missing) -> Row {
    let (title, subtitle) = match why {
        // One clause each: the row is read in passing, and the footer names the step.
        Missing::Indexing => ("Reading your files", "A first pass through your folders"),
        Missing::Absent => ("Turn on file search", "Flashrail is not reading any folders yet"),
        Missing::Asleep => (
            "Start file search",
            "Everything is installed but not running",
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
        Missing::Indexing => None,
        Missing::Absent => Some("Turn on"),
        Missing::Asleep => Some("Start"),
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

/// A file or folder the file search found.
pub fn file_row(hit: &FileHit) -> Row {
    built(
        format!("file:{}", hit.path),
        "file",
        if hit.is_dir { "Folder" } else { "File" },
        hit.name.clone(),
        hit.snippet.clone().unwrap_or_else(|| hit.path.clone()),
        "file",
        hit.path.clone(),
        Some(hit.path.clone()),
        None,
    )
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
/// the tab rows they hold, where tabs go: after the files, before the remembered pages and the
/// offers.
pub fn with_late_tabs(rows: Vec<Row>, late: Vec<Row>) -> Vec<Row> {
    // A typed address is at the top (D217 f), never after the tabs.
    let after_the_tabs = |row: &Row| {
        row.id.starts_with("browser:")
            || row.id.starts_with("websearch:")
            || row.id == "file:typed"
    };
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
/// a late read gave (`late`), **placed so nothing on screen moves**, and always placed
/// (L1PASSB M8): where tabs go ([`with_late_tabs`]) when that leaves every line in view where
/// it is; else the rows kept and each tab not on them yet put after the last tab row, or at the
/// end; else, when tabs already in view sit above other rows, at the end under a heading of
/// their own ([`MORE_TABS`]), which keeps every line where it is since a typed query's list
/// always draws its headings.
pub fn landed_late_tabs(rows: &[Row], late: Vec<Row>, scroll_top: f32, viewport: f32) -> Vec<Row> {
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
        in_view(&candidate).starts_with(&before).then_some(candidate)
    };
    let new: Vec<Row> = late
        .iter()
        .filter(|tab| !rows.iter().any(|row| row.id == tab.id))
        .cloned()
        .collect();
    let after_last_tab = rows
        .iter()
        .rposition(|row| row.id.starts_with("browser-tab:"))
        .map(|at| at + 1);
    let mut candidates = vec![with_late_tabs(rows.to_vec(), late)];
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
        tab.group = MORE_TABS.to_string();
        tab
    }));
    below
}

/// The offers for `typed`, in order: open it as an address, open it as a path, search the web
/// for it with `engine`, the engine's name (when web search is on). `browser` is the default
/// browser's program, whose mark the address and web rows wear.
pub fn offers(typed: &str, engine: Option<&str>, browser: Option<&str>) -> Vec<Row> {
    let typed = typed.trim();
    let mark = |fallback: &str| Some(browser.unwrap_or(fallback).to_string());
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
    if let Some(engine) = engine {
        let mut search = built(
            "websearch:query".into(),
            "websearch",
            "Web Search",
            format!("Search for {typed}"),
            engine.to_string(),
            "websearch",
            typed.to_string(),
            mark("mark:websearch"),
            None,
        );
        search.verb = Some("Search");
        offers.push(search);
    }
    offers
}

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

/// The commands' rows for `typed`, with the offer to open it as an address at the top when the
/// whole of it is one (D217 f), so Enter on what was typed opens it from the first paint.
pub fn with_typed_address(rows: Vec<Row>, typed: &str, browser: Option<&str>) -> Vec<Row> {
    let mut out: Vec<Row> = typed_address(typed, browser).into_iter().collect();
    out.extend(rows);
    crate::launcher::rows::one_per_id(out)
}

#[cfg(test)]
mod tests {
    use super::*;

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

    /// Tabs read late take the place of the tab rows on screen, after the files and before the
    /// remembered pages and the offers; with neither below, they go last.
    #[test]
    fn tabs_read_late_go_where_tabs_go() {
        let file = file_row(&FileHit {
            name: "a.txt".into(),
            path: "C:\\a.txt".into(),
            is_dir: false,
            snippet: None,
        });
        let tab = |title: &str| tab_row(&format!("browser-tab:1:{title}"), title, "Edge", None, None, "1:0::x");
        let page = page_row(&Hit {
            title: "A page".into(),
            url: "https://a.example/".into(),
            browser: "Edge".into(),
            bookmark: false,
            visits: 1,
            icon: None,
        });
        let web = offers("a", Some("Google"), None);
        let ids = |rows: Vec<Row>| rows.into_iter().map(|row| row.id).collect::<Vec<_>>();
        let mut on_screen = vec![file.clone(), tab("Old"), page.clone()];
        on_screen.extend(web.clone());
        let mut wanted = vec![file.id.clone(), tab("Mail").id, tab("Old").id, page.id.clone()];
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
            })
        };
        let tab = |title: &str| tab_row(&format!("browser-tab:1:{title}"), title, "Edge", None, None, "1:0::x");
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

        // Twenty files, the page and the offers below them, the view showing the first six
        // lines: where tabs go is after the files, out of view.
        let mut long: Vec<Row> = (0..20).map(file).collect();
        long.push(page.clone());
        long.extend(offers("a", Some("Google"), None));
        let long = list::in_display_order(long);
        let view = tall(&long, 6);
        let landed = landed_late_tabs(&long, vec![tab("Mail")], 0.0, view);
        assert_eq!(ids(&landed)[20], tab("Mail").id, "{:?}", ids(&landed));

        // Every row in view: the tabs come after them all.
        let mut short = vec![file(0), page.clone()];
        short.extend(offers("a", Some("Google"), None));
        let short = list::in_display_order(short);
        let view = tall(&short, list::lines_for(&short, true).len() - 1) + 400.0;
        let landed = landed_late_tabs(&short, vec![tab("Mail")], 0.0, view);
        let mut wanted = ids(&short);
        wanted.push(tab("Mail").id);
        assert_eq!(ids(&landed), wanted);

        // A tab already shown in view above the page: the new tab goes below everything, under
        // a heading of its own, and the tab shown is not shown twice.
        let mut shown = vec![file(0), tab("Old"), page.clone()];
        shown.extend(offers("a", Some("Google"), None));
        let shown = list::in_display_order(shown);
        let landed = landed_late_tabs(&shown, vec![tab("Mail"), tab("Old")], 0.0, view);
        let mut wanted = ids(&shown);
        wanted.push(tab("Mail").id);
        assert_eq!(ids(&landed), wanted);
        assert_eq!(landed.last().expect("a row").group, MORE_TABS);
        assert!(kept(&shown, &landed, view), "a line in view moved");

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
        ] {
            assert!(!is_url(text), "{text} is a file name");
        }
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
        let engine = Some("DuckDuckGo");
        assert_eq!(
            ids(offers(" example.com ", engine, None)),
            ["url:typed", "websearch:query"]
        );
        assert_eq!(
            ids(offers("C:\\Users", engine, None)),
            ["file:typed", "websearch:query"]
        );
        assert_eq!(ids(offers("notepad", None, None)), Vec::<String>::new());

        let [address, web] = <[Row; 2]>::try_from(offers("example.com", engine, None)).unwrap();
        assert_eq!(address.title, "Open https://example.com");
        assert_eq!(address.target, "https://example.com");
        assert_eq!(address.mode, "url");
        assert_eq!(address.group, TYPED_ADDRESS);
        assert_eq!(address.kind, "Website");
        assert_eq!(web.title, "Search for example.com");
        assert_eq!(web.target, "example.com");
        assert_eq!(web.mode, "websearch");
        assert_eq!(web.group, "Web Search");
        // What it is on the right, the engine that answers after its title.
        assert_eq!(
            (web.kind.as_str(), web.source.as_str()),
            ("Search", "DuckDuckGo")
        );

        let [path, _] = <[Row; 2]>::try_from(offers("D:/Music", engine, None)).unwrap();
        assert_eq!(path.title, "Open D:/Music");
        assert_eq!(
            (path.mode.as_str(), path.target.as_str()),
            ("file", "D:/Music")
        );
        assert_eq!(path.group, "Files");
        assert_eq!(path.kind, "Path", "a typed path claims to be a file");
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
        assert_eq!(gap_row(Missing::Asleep).verb, Some("Start"));
        assert_eq!(gap_row(Missing::Asleep).title, "Start file search");
        assert_eq!(
            gap_row(Missing::Asleep).subtitle,
            "Everything is installed but not running"
        );
        // While the files are being read there is nothing to do: no Open, and Enter does
        // nothing.
        assert_eq!(crate::launcher::footer::open_word(Some(&indexing)), None);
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
    /// Browser" on a remembered page, "Search" on the web search.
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
        let offered = offers("notepad", Some("Google"), None);
        assert_eq!(open_word(Some(&tab)), Some("Switch to Tab"));
        assert_eq!(open_word(Some(&page)), Some("Open in Browser"));
        assert_eq!(open_word(offered.last()), Some("Search"));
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
        later.extend(offers("github.com", Some("Google"), None));
        let later = crate::launcher::list::in_display_order(crate::launcher::rows::one_per_id(
            later,
        ));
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
}
