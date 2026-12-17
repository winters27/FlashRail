//! What a result row says, what moving the selection does, and what follows a launch.
//!
//! The presenter draws a row's words where its layout puts them; which words
//! they are is decided here, from the search's own result, so every launcher
//! that draws the list says the same thing.

use crate::launcher::marks::{icon_of, Icon};
use crate::navigation::Move;
use crate::registry::SearchResult;

/// One result as the launcher draws it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Row {
    /// The result's id, for opening it.
    pub id: String,
    pub title: String,
    /// Indices into `title`, counted in characters, that the query matched.
    pub matched: Vec<usize>,
    /// What the row says after its title about where it comes from; empty for none.
    pub source: String,
    /// What kind of thing it is, on the row's right.
    pub kind: String,
    /// The result's mode, which decides what Enter does with it.
    pub mode: String,
    /// The result's own subtitle: for a calculator answer, the sum it answers.
    pub subtitle: String,
    /// The result's entrypoint: a path, a panel, a stored id, a value.
    pub target: String,
    /// For a switch, which way it is set.
    pub toggle: Option<bool>,
    /// The heading the list files it under.
    pub group: String,
    /// The name the person gave it, drawn beside its title.
    pub alias: Option<String>,
    /// What its icon slot draws.
    pub icon: Icon,
    /// Its source is a path, cut at the front so its end stays readable.
    pub keep_tail: bool,
    /// A calculator or colour answer, whose title is drawn in the query's face and size.
    pub answer: bool,
    /// The row that offers the extensions' updates: a line under it and a dot beside its label.
    pub update: bool,
    /// The footer's word for what Enter does on it, where "Open" would not say it.
    pub verb: Option<&'static str>,
    /// Indices into `source`, counted in characters, that the query matched: a remembered
    /// page's or an open tab's address (D217 d).
    pub source_matched: Vec<usize>,
    /// A web address the row's thing has besides its target: an open tab's page, when known.
    pub address: Option<String>,
    /// The program the row came from: for a remembered page or an open tab, its browser's, which
    /// a page opens in (D217 h).
    pub program: Option<String>,
    /// The row's own shortcut as a chord (`Win+E`), drawn as one keycap left of its kind
    /// (D274): the person's binding for it, else Windows' own for its target.
    pub shortcut: Option<String>,
    /// Whether this file hit sits in a demoted system location (D313: `C:\Windows`,
    /// `Program Files`, etc.) and must never promote above Web Search or user files.
    pub demoted: bool,
    /// Whether the user taught this command to lead for the query (`MatchClass::Learned`).
    pub learned: bool,
    /// Whether this `mode == "file"` row came from Windows Jump Lists (`recent` command) rather
    /// than the file index, so live `FileIndexChanged` refreshes preserve it intact.
    pub jumplist: bool,
}

impl Row {
    pub fn extension_slug(&self) -> Option<&str> {
        if !matches!(self.mode.as_str(), "view" | "no-view") {
            return None;
        }
        self.id.split_once(':').map(|(slug, _)| slug).filter(|s| !s.is_empty())
    }
}

/// Windows' own shortcuts for the targets that have one (SECTION-CE 4.9), matched by what the
/// row opens, never by its title: the program's file name, or its packaged app id.
pub fn windows_shortcut(mode: &str, target: &str) -> Option<&'static str> {
    if !matches!(mode, "app" | "exe" | "setting") {
        return None;
    }
    let lower = target.to_ascii_lowercase();
    let file = lower
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(&lower)
        .trim_end_matches('"');
    let app_id = lower.strip_prefix("shell:appsfolder\\").unwrap_or("");
    Some(match () {
        _ if file == "explorer.exe" || app_id == "microsoft.windows.explorer" => "Win+E",
        _ if lower == "ms-settings:"
            || app_id.starts_with("windows.immersivecontrolpanel_cw5n1h2txyewy!") =>
        {
            "Win+I"
        }
        _ if file == "taskmgr.exe" => "Ctrl+Shift+Escape",
        _ if file == "snippingtool.exe" || app_id.starts_with("microsoft.screensketch_") => {
            "Win+Shift+S"
        }
        _ if lower == "shell:::{2559a1f3-21d7-11d4-bdaf-00c04f60b9f0}" => "Win+R",
        _ if lower == "ms-actioncenter:" => "Win+N",
        _ if lower == "ms-actioncenter:controlcenter/&showfooter=true" => "Win+A",
        _ => return None,
    })
}

/// `row` with the shortcut the person bound to it, when one of `bindings` runs its id: a
/// person's binding wins over Windows' own.
pub fn bound(mut row: Row, bindings: &[crate::bindings::Binding]) -> Row {
    if let Some(binding) = bindings.iter().find(|binding| binding.action == row.id) {
        row.shortcut = Some(binding.accelerator.clone());
    }
    row
}

/// The row for `result`.
pub fn row(result: &SearchResult) -> Row {
    let group = group(
        result.heading.as_deref(),
        &result.mode,
        &result.extension_title,
    );
    Row {
        id: result.id.clone(),
        title: result.title.clone(),
        matched: result.matched.clone(),
        source: source(
            &result.mode,
            &result.extension_title,
            &result.subtitle,
            &group,
        ),
        kind: kind(&result.mode, &result.extension_title).to_string(),
        mode: result.mode.clone(),
        subtitle: result.subtitle.clone(),
        target: result.entrypoint.clone(),
        toggle: result.toggle,
        group,
        alias: result.alias.clone(),
        icon: icon_of(
            &result.mode,
            result.icon.as_deref(),
            result.panel.as_deref(),
            &result.subtitle,
            &result.entrypoint,
            &result.title,
        ),
        keep_tail: keeps_tail(&result.mode),
        answer: result.mode == "answer",
        update: result.mode == "extensions-behind",
        verb: None,
        source_matched: Vec::new(),
        address: None,
        program: None,
        shortcut: if result.id == "flashrail:settings" {
            Some("Ctrl+,".to_string())
        } else {
            windows_shortcut(&result.mode, &result.entrypoint).map(str::to_string)
        },
        demoted: false,
        learned: result.learned,
        jumplist: result.mode == "file"
            && result.extension == "files"
            && result.extension_title == "Recent",
    }
}

/// The rows of a list, each id once: a repeated id keeps its first row, the ranked one.
pub fn one_per_id(rows: Vec<Row>) -> Vec<Row> {
    let mut seen = std::collections::HashSet::new();
    rows.into_iter()
        .filter(|row| seen.insert(row.id.clone()))
        .collect()
}

/// Whether a row of `mode` shows a path as its source, cut at the front.
pub fn keeps_tail(mode: &str) -> bool {
    matches!(mode, "file" | "file-setup" | "destination" | "exe")
}

/// The heading a row files under: one it brought with it, else its kind's, else whatever made
/// it.
pub fn group(heading: Option<&str>, mode: &str, extension_title: &str) -> String {
    heading
        .or_else(|| heading_of(mode))
        .unwrap_or(extension_title)
        .to_string()
}

/// The heading each kind of row files under (v0.4.8's `HEADINGS`).
pub fn heading_of(mode: &str) -> Option<&'static str> {
    Some(match mode {
        // A WinGet console tool files with the applications: it is listed as one (kind
        // "Application"), unlike the bare PATH executables under "Command Line".
        "app" | "cli" => "Applications",
        "answer" => "Answer",
        "conversation" => "Continue",
        "past-conversation" => "Conversations",
        "store-listing" => "Extension Store",
        "flashrail-setting" => "FlashRail Settings",
        "extensions-behind" => "Updates",
        "terminal-profile" => "Terminals",
        "note" => "Notes",
        "reminder" | "reminder-shown" => "Reminders",
        "view" | "no-view" => "Extensions",
        "builtin" => "FlashRail",
        "system" => "System Controls",
        "setting" => "Windows Settings",
        "file" | "file-setup" => "Files",
        "folder" | "destination" => "Folders",
        "window" => "Open Windows",
        "url" => "Browser",
        "browser-tab" => "Open Tabs",
        "control" => "On Screen",
        "font" => "Fonts",
        "display-mode" => "Displays",
        "websearch" => "Web Search",
        "emoji" => "Emoji",
        "audio-session" => "Playing Now",
        "media" => "Media",
        "exe" => "Command Line",
        "workspace" => "Arrangements",
        "process" => "Running",
        "text" => "Text",
        "clipboard" => "Clipboard History",
        _ => return None,
    })
}

/// What Enter does with a row, in the order v0.4.8's launcher tried them, the first that
/// matches winning. The brain carries it out (`launcher::enter`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Enter {
    /// An emoji: counted, then pasted where the person was typing or copied, as the emoji
    /// preference says; the launcher put away, and the field cleared.
    Emoji,
    /// Runs `action` on the row with `argument`, counted first when `count`; `then` follows.
    Action {
        action: &'static str,
        argument: Option<String>,
        count: bool,
        then: Then,
    },
    /// The action bound to Enter for the row's kind, found with no object; then put away.
    KindPrimary,
    /// The extension updates applied; the launcher stays.
    ApplyUpdates,
    /// The file search set up; the launcher stays.
    SetUpFileSearch,
    /// One of the four capture rows: counted, then run where the launcher is.
    Capture(Capture),
    /// A file: counted, opened, and the launcher put away.
    OpenFile,
    /// A snippet: with holes to fill it is a view of its own, without it is a launch.
    Snippet,
    /// Opens the native Settings window, optionally scrolled/routed to a section.
    OpenSettings(Option<String>),
    /// Opens the embedded Emoji Picker view inside the launcher.
    EmojiPicker,
    /// Opens the embedded Clipboard History view inside the launcher.
    Clipboard,
    /// Opens the embedded App Volume view inside the launcher.
    AppVolume,
    /// Opens the embedded Processes view inside the launcher.
    Processes,
    /// Opens the embedded Window Controls ("Press On Screen") view inside the launcher.
    WindowControls,
    /// Opens the embedded Save Workspace naming mode inside the launcher.
    SaveWorkspace,
    /// Opens the embedded Widgets board inside the launcher.
    Widgets,
    /// Opens the embedded Extension Store inside the launcher: on its updates, or on the
    /// extensions that come with widgets.
    Store { updates: bool, widgets: bool },
    /// Opens the standalone AI Chat window.
    OpenAsk,
    /// Opens the standalone AI Chat window focused on saved conversations.
    OpenConversations,
    /// Resumes a saved AI conversation in the standalone AI Chat window.
    ResumeConversation,
    /// Prompts for a script's positional arguments (if any) and shows its output view.
    Script,
    /// Borrows the search field to fill a quicklink's `{query}` placeholder.
    QuicklinkArg,
    /// A view of its own the launcher does not draw natively yet, named.
    View(&'static str),
    /// What was typed, asked of the AI as Tab asks it: Quick AI's fallback command (D235).
    Ask,
    /// Anything else: launched through the index.
    Launch,
}

/// What follows an action Enter ran.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Then {
    /// The launcher stays, or the action put it away itself.
    Stay,
    /// The launcher is put away.
    Dismiss,
    /// The list is searched again, staying up.
    SearchAgain,
}

/// The capture rows, each run where the launcher is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Capture {
    Area,
    Screen,
    LastRegion,
    Delay(u32),
    AnnotateLastRecording,
    MarkUp,
    ExtractText,
    Scroll,
    RecordVideo,
    RecordGif,
}

/// The view the command `id` opens inside the launcher (v0.4.8's `openHere`), by the name the
/// launcher says it by, when it opens one that is not drawn natively yet.
pub fn view_of_id(_id: &str) -> Option<&'static str> {
    None
}

/// The builtins whose command opens Flashrail's settings window, by target, with the section each
/// opens (none for the window's first). The builtin action opens what this says, and Enter on
/// any of them, which the native launcher does not draw yet, names Settings.
pub const SETTINGS_BUILTINS: &[(&str, Option<&str>)] = &[
    ("settings", None),
    ("snippets", Some("snippets")),
    ("quicklinks", Some("quicklinks")),
    ("dictation-history", Some("history")),
    ("vocabulary", Some("dictation")),
];

/// The section of Flashrail's settings the builtin `target` opens, when it opens the settings.
pub fn settings_section_of(target: &str) -> Option<Option<&'static str>> {
    SETTINGS_BUILTINS
        .iter()
        .find(|(one, _)| *one == target)
        .map(|(_, section)| *section)
}

/// What Enter does with `row`.
pub fn enter(row: &Row) -> Enter {
    let action = |action, count, then| Enter::Action {
        action,
        argument: None,
        count,
        then,
    };
    match row.mode.as_str() {
        "emoji" => return Enter::Emoji,
        "answer" => {
            return Enter::Action {
                action: "flashrail.copyAnswer",
                argument: Some(row.subtitle.clone()),
                count: false,
                then: Then::Stay,
            }
        }
        "media" => return action("flashrail.media.playPause", false, Then::SearchAgain),
        "note" | "reminder" | "font" | "display-mode" => return Enter::KindPrimary,
        "extensions-behind" => return Enter::ApplyUpdates,
        "file-setup" => return Enter::SetUpFileSearch,
        // A setting's row opens its panel of Flashrail's settings natively.
        "flashrail-setting" => {
            let section = (!row.target.trim().is_empty()).then(|| row.target.clone());
            return Enter::OpenSettings(section);
        }
        _ => {}
    }
    if let Some(section) = row
        .id
        .strip_prefix("flashrail:")
        .and_then(settings_section_of)
    {
        return Enter::OpenSettings(section.map(str::to_string));
    }
    if let Some(view) = view_of_id(&row.id) {
        return Enter::View(view);
    }
    if row.id == crate::websearch::QUICK_AI_ROW {
        return Enter::Ask;
    }
    match row.id.as_str() {
        "flashrail:emoji" => return Enter::EmojiPicker,
        "flashrail:clipboard" => return Enter::Clipboard,
        "flashrail:appVolume" => return Enter::AppVolume,
        "flashrail:processes" => return Enter::Processes,
        "flashrail:controls" => return Enter::WindowControls,
        "flashrail:save-workspace" => return Enter::SaveWorkspace,
        "flashrail:widgets" => return Enter::Widgets,
        "flashrail:store" => return Enter::Store { updates: false, widgets: false },
        "flashrail:store-updates" => return Enter::Store { updates: true, widgets: false },
        "flashrail:store-widgets" => return Enter::Store { updates: false, widgets: true },
        "flashrail:ask" => return Enter::OpenAsk,
        "flashrail:conversations" => return Enter::OpenConversations,
        "flashrail:capture-area" => return Enter::Capture(Capture::Area),
        "flashrail:capture-screen" => return Enter::Capture(Capture::Screen),
        "flashrail:capture-last-region" => return Enter::Capture(Capture::LastRegion),
        "flashrail:capture-delay-3" => return Enter::Capture(Capture::Delay(3)),
        "flashrail:capture-delay-5" => return Enter::Capture(Capture::Delay(5)),
        "flashrail:capture-delay-10" => return Enter::Capture(Capture::Delay(10)),
        "flashrail:annotate-last-recording" => return Enter::Capture(Capture::AnnotateLastRecording),
        "flashrail:capture-scroll" => return Enter::Capture(Capture::Scroll),
        "flashrail:record-area" => return Enter::Capture(Capture::RecordVideo),
        "flashrail:record-gif" => return Enter::Capture(Capture::RecordGif),
        "flashrail:mark-up" => return Enter::Capture(Capture::MarkUp),
        "flashrail:extract-text" => return Enter::Capture(Capture::ExtractText),
        _ => {}
    }
    match row.mode.as_str() {
        "conversation" => Enter::ResumeConversation,
        "script" | "script-arg" => Enter::Script,
        "snippet" => Enter::Snippet,
        "quicklink-arg" => Enter::QuicklinkArg,
        "file" => Enter::OpenFile,
        "terminal-profile" => action("flashrail.terminal.open", true, Then::Dismiss),
        "websearch" => action("flashrail.searchWeb", false, Then::Stay),
        "url" => action("flashrail.openUrl", false, Then::Stay),
        "window" => action("flashrail.window.focus", false, Then::Dismiss),
        "browser-tab" => action("flashrail.browser.tab.focus", false, Then::Dismiss),
        _ => Enter::Launch,
    }
}

/// The text after a row's title, where it came from: an extension's command names the
/// extension, a control or a player whose it is, each with its own subtitle when that says
/// something more; a setting its area alone, under any heading (its program is its kind on the
/// right); an emoji and an application say nothing; anything else says its subtitle. `_group`,
/// the heading the row files under, no longer changes what it says.
pub fn source(mode: &str, extension_title: &str, subtitle: &str, _group: &str) -> String {
    match mode {
        // The area alone (SECTION-CS 2.6): which program it lives in is the row's kind label.
        "setting" => subtitle.to_string(),
        "view" | "no-view" | "control" | "media" => joined(extension_title, subtitle),
        "emoji" | "app" | "cli" => String::new(),
        _ => subtitle.to_string(),
    }
}

/// `from`, then `said` after a middle dot when it says something more.
pub fn joined(from: &str, said: &str) -> String {
    if said.is_empty() || said == from {
        from.to_string()
    } else if from.is_empty() {
        said.to_string()
    } else {
        format!("{from} \u{b7} {said}")
    }
}

/// The kind a row names on its right: what the row is, in the singular, never where it came
/// from (that is its source, after its title). A kind of row an extension brings names
/// itself.
pub fn kind<'a>(mode: &str, extension_title: &'a str) -> &'a str {
    match mode {
        "answer" => "Answer",
        "snippet" => "Snippet",
        // Where it lives says which: "Windows Setting", "Control Panel", "Windows Tool".
        "setting" => match extension_title {
            "Control Panel" => "Control Panel",
            "Windows Tools" => "Windows Tool",
            _ => "Windows Setting",
        },
        "flashrail-setting" => "FlashRail Setting",
        "builtin" | "view" | "no-view" => "Command",
        // A game is an application whose category says so (D267 c).
        "app" if extension_title == "Game" => "Game",
        "app" | "exe" | "cli" => "Application",
        // A row made by the file search says which it is; a typed path is not sure.
        "file" | "file-setup" => match extension_title {
            "Folder" | "Folders" => "Folder",
            "Path" => "Path",
            "Drive" => "Drive",
            "USB Drive" => "USB Drive",
            _ => "File",
        },
        "folder" => "Folder",
        "url" if extension_title == "Bookmarks" => "Bookmark",
        "url" => "Website",
        "browser-tab" => "Tab",
        "websearch" => "Search",
        "control" => "Control",
        "media" => "Media",
        "window" => "Window",
        "audio-session" => "App Volume",
        "destination" => "Folder",
        "quicklink" | "quicklink-arg" => "Quicklink",
        "script" | "script-arg" => "Script",
        "system" => "System Control",
        "extensions-behind" => "Update",
        "text" => "Text",
        "process" => "Process",
        "conversation" | "past-conversation" => "Conversation",
        "note" => "Note",
        "reminder" | "reminder-shown" => "Reminder",
        "font" => "Font",
        "display-mode" => "Display Mode",
        "workspace" => "Arrangement",
        "clipboard" => "Picture",
        "store-listing" => "Extension",
        "terminal-profile" => "Terminal",
        "emoji" => "Emoji",
        _ => singular(extension_title),
    }
}

/// A kind named in the plural where it comes from, in the singular every other kind takes;
/// any other name (a program's, an extension's) as it is.
fn singular(kind: &str) -> &str {
    match kind {
        "Applications" => "Application",
        "Bookmarks" => "Bookmark",
        "Displays" => "Display",
        "Extensions" => "Extension",
        "Files" => "File",
        "Folders" => "Folder",
        "Fonts" => "Font",
        "Notes" => "Note",
        "Processes" => "Process",
        "Windows Settings" => "Windows Setting",
        "Windows Tools" => "Windows Tool",
        "Workspaces" => "Workspace",
        _ => kind,
    }
}

/// The selection after `movement` in a list of `count` rows, a screen being
/// `page` rows. Next and previous wrap at both ends; a screen, first and last
/// stop at the ends. An empty list keeps whatever was selected.
pub fn moved(selected: usize, count: usize, page: usize, movement: Move) -> usize {
    if count == 0 {
        return selected;
    }
    let selected = selected.min(count - 1);
    match movement {
        Move::Next => (selected + 1) % count,
        Move::Previous => (selected + count - 1) % count,
        Move::PageDown => (selected + page).min(count - 1),
        Move::PageUp => selected.saturating_sub(page),
        Move::First => 0,
        Move::Last => count - 1,
        // Sections are the list's headings, and a list without them has one.
        Move::SectionNext | Move::SectionPrevious | Move::Open | Move::Actions | Move::Back => {
            selected
        }
    }
}

/// The row selected once `rows` replace the rows on screen, where the row with id `held` was
/// selected at `at` (v0.4.8's `selectionAfter`): a new query starts at the top; the same query
/// follows the selected row by its id, since files and pages arrive a moment after the
/// commands; a row that is gone keeps its place while that place exists, else the top.
pub fn selection_after(held: Option<&str>, at: usize, rows: &[Row], same_query: bool) -> usize {
    if !same_query {
        return 0;
    }
    if let Some(found) = held.and_then(|id| rows.iter().position(|row| row.id == id)) {
        return found;
    }
    if at < rows.len() {
        at
    } else {
        0
    }
}

/// What the list says when the search found nothing: a headline naming what
/// was typed, when anything was, and a hint.
pub fn nothing_found(query: &str) -> (String, String) {
    let typed = query.trim();
    let headline = if typed.is_empty() {
        "No results".to_string()
    } else {
        format!("No results for {typed}")
    };
    (
        headline,
        "Try fewer letters, or a word from further along the name.".to_string(),
    )
}

/// What the launcher does once a launch has answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum After {
    /// The launch is finished elsewhere: put the launcher away.
    Dismiss,
    /// It ran in place: the launcher stays as it is.
    Stay,
    /// A switch flipped: the row shows where it is now, and the launcher stays.
    Switch,
    /// An extension's own view opens in the launcher.
    View,
}

/// What follows a launch of a `mode` row that answered `session` and, for a
/// switch, `toggle`.
pub fn after_launch(mode: &str, session: &str, toggle: Option<bool>) -> After {
    match mode {
        "system" if toggle.is_some() => After::Switch,
        "system" | "no-view" => After::Stay,
        _ if session.is_empty() => After::Dismiss,
        _ => After::View,
    }
}

fn glance_selection_text(text: &str) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    let mut overflow = false;
    for word in text.split_whitespace() {
        if count > 0 {
            if count >= 80 {
                overflow = true;
                break;
            }
            out.push(' ');
            count += 1;
        }
        for ch in word.chars() {
            if count >= 80 {
                overflow = true;
                break;
            }
            out.push(ch);
            count += 1;
        }
        if overflow {
            break;
        }
    }
    if overflow {
        out.push('\u{2026}');
    }
    out
}

pub fn selection_rows(objects: &[crate::object::Object]) -> Vec<Row> {
    objects
        .iter()
        .map(|obj| {
            let mode = obj.mode.as_str();
            let heading = match mode {
                "folder" => "Folder",
                "file" => "File",
                "clipboard" => "Clipboard",
                "text" => "Selection",
                "reminder-shown" => "Reminder",
                "window" => "Window",
                _ => "File",
            };
            let words = matches!(mode, "text" | "reminder-shown");
            let subtitle = if words {
                glance_selection_text(&obj.target)
            } else {
                obj.target.clone()
            };
            let icon_raw = match mode {
                "text" => "mark:text",
                "reminder-shown" => "mark:reminders",
                "clipboard" => "mark:picture",
                "window" => "mark:arrangements",
                _ => obj.target.as_str(),
            };
            let icon = icon_of(mode, Some(icon_raw), None, &subtitle, &obj.target, &obj.title);
            Row {
                id: obj.id.clone(),
                title: obj.title.clone(),
                matched: Vec::new(),
                source: subtitle.clone(),
                kind: heading.to_string(),
                mode: obj.mode.clone(),
                subtitle,
                target: obj.target.clone(),
                toggle: None,
                group: heading.to_string(),
                alias: None,
                icon,
                keep_tail: !words && matches!(mode, "file" | "folder"),
                answer: false,
                update: false,
                verb: None,
                source_matched: Vec::new(),
                address: obj.address.clone(),
                program: obj.program.clone(),
                shortcut: None,
                demoted: false,
                learned: false,
                jumplist: false,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// v0.4.8's seven `results.test.ts` cases under "keeping the selection while the list
    /// changes", each as its own.
    mod keeping_the_selection_while_the_list_changes {
        use super::super::{selection_after, Row};

        fn rows(ids: &[&str]) -> Vec<Row> {
            ids.iter()
                .map(|id| Row {
                    id: id.to_string(),
                    ..Row::default()
                })
                .collect()
        }

        #[test]
        fn a_new_query_starts_at_the_top() {
            assert_eq!(
                selection_after(Some("notepad"), 4, &rows(&["a", "notepad", "c"]), false),
                0
            );
        }

        #[test]
        fn a_late_page_of_files_does_not_move_the_highlighted_row() {
            let grown = rows(&["a", "notepad", "c", "file1", "file2"]);
            assert_eq!(selection_after(Some("notepad"), 1, &grown, true), 1);
        }

        #[test]
        fn a_row_that_moved_up_is_followed() {
            assert_eq!(
                selection_after(Some("notepad"), 3, &rows(&["notepad", "a", "b"]), true),
                0
            );
        }

        /// Not one of v0.4.8's: each of its seven holds with the row followed by position alone
        /// (its "moved up" row lands on the top fallback), so none shows the id is followed.
        #[test]
        fn a_row_pushed_down_by_new_rows_above_it_is_followed() {
            assert_eq!(
                selection_after(Some("notepad"), 0, &rows(&["a", "notepad", "b"]), true),
                1
            );
        }

        #[test]
        fn a_row_that_is_gone_falls_back_to_the_same_position() {
            assert_eq!(
                selection_after(Some("vanished"), 1, &rows(&["a", "b", "c"]), true),
                1
            );
        }

        #[test]
        fn a_row_that_is_gone_from_a_shorter_list_falls_back_to_the_top() {
            assert_eq!(
                selection_after(Some("vanished"), 7, &rows(&["a", "b"]), true),
                0
            );
        }

        #[test]
        fn an_empty_list_is_the_top_whatever_was_held() {
            assert_eq!(selection_after(Some("notepad"), 3, &[], true), 0);
        }

        #[test]
        fn nothing_held_starts_where_it_was_if_that_still_exists() {
            assert_eq!(selection_after(None, 2, &rows(&["a", "b", "c"]), true), 2);
            assert_eq!(selection_after(None, 9, &rows(&["a", "b", "c"]), true), 0);
        }
    }

    #[test]
    fn an_extension_command_names_its_extension_and_says_more_only_when_there_is_more() {
        assert_eq!(
            source("view", "Notion", "Search pages", "Extensions"),
            "Notion \u{b7} Search pages"
        );
        assert_eq!(
            source("no-view", "Notion", "Notion", "Extensions"),
            "Notion"
        );
        assert_eq!(source("view", "Notion", "", "Extensions"), "Notion");
    }

    #[test]
    fn an_application_and_an_emoji_say_nothing_after_their_title() {
        assert_eq!(
            source(
                "app",
                "Applications",
                "C:\\Program Files\\x.exe",
                "Applications"
            ),
            ""
        );
        assert_eq!(source("emoji", "Emoji", "\u{1f525}", "Emoji"), "");
        // A setting says its area alone, under any heading: which program it lives in is its
        // kind on the right (SECTION-CS 2.6).
        for heading in ["Windows Settings", "Results", "Recents"] {
            assert_eq!(
                source("setting", "Windows Settings", "Display", heading),
                "Display"
            );
            assert_eq!(
                source("setting", "Control Panel", "Mouse", heading),
                "Mouse"
            );
        }
    }

    #[test]
    fn a_kind_is_a_word_or_the_name_of_what_it_comes_from() {
        assert_eq!(kind("builtin", "Flashrail"), "Command");
        assert_eq!(kind("answer", "Calculator"), "Answer");
        assert_eq!(kind("quicklink-arg", "Quicklinks"), "Quicklink");
        assert_eq!(kind("app", "Application"), "Application");
        assert_eq!(
            kind("a-mode-nobody-knew", "Whatever made it"),
            "Whatever made it"
        );
    }

    /// Every kind label is singular, whatever its source names it: v0.4.8 drew "Bookmarks",
    /// "Windows Settings" and an emoji's group beside singular kinds.
    #[test]
    fn every_kind_names_what_the_row_is_in_the_singular() {
        // Every word the kind column may say: what a row is, never where it came from.
        const KINDS: &[&str] = &[
            "Answer",
            "Application",
            "App Volume",
            "Arrangement",
            "Bookmark",
            "Command",
            "Control",
            "Conversation",
            "Display Mode",
            "Emoji",
            "Extension",
            "File",
            "Folder",
            "Font",
            "Media",
            "Note",
            "Path",
            "Picture",
            "Process",
            "Quicklink",
            "Reminder",
            "Script",
            "Search",
            // Where a setting lives, as its kind (SECTION-CS 2.6), and a game (D267 c).
            "Windows Setting",
            "Control Panel",
            "Windows Tool",
            "FlashRail Setting",
            "Game",
            "Snippet",
            "System Control",
            "Tab",
            "Terminal",
            "Text",
            "Update",
            "Website",
            "Window",
        ];
        // Each mode the launcher draws, with sources of every sort a row of it carries.
        const MODES: &[&str] = &[
            "answer",
            "app",
            "cli",
            "audio-session",
            "browser-tab",
            "builtin",
            "clipboard",
            "control",
            "conversation",
            "destination",
            "display-mode",
            "emoji",
            "exe",
            "extensions-behind",
            "file",
            "flashrail-setting",
            "folder",
            "font",
            "media",
            "no-view",
            "note",
            "past-conversation",
            "process",
            "quicklink",
            "quicklink-arg",
            "reminder",
            "reminder-shown",
            "script",
            "script-arg",
            "setting",
            "snippet",
            "store-listing",
            "system",
            "terminal-profile",
            "text",
            "url",
            "view",
            "websearch",
            "window",
            "workspace",
        ];
        const SOURCES: &[&str] = &[
            "Applications",
            "Bookmarks",
            "Control Panel",
            "Edge",
            "Files",
            "Firefox",
            "History",
            "Spotify",
            "Smileys & Emotion",
            "Web Search",
            "Windows Settings",
            "Windows Tools",
            "GitHub",
        ];
        for mode in MODES {
            for source in SOURCES {
                let said = kind(mode, source);
                assert!(
                    KINDS.contains(&said),
                    "a {mode} row from {source} says {said:?}"
                );
            }
        }
        for record in crate::registry::builtins() {
            let said = kind(&record.mode, &record.extension_title);
            assert!(
                KINDS.contains(&said),
                "{} ({}) says {said:?}",
                record.id,
                record.mode
            );
        }
        assert_eq!(kind("url", "Bookmarks"), "Bookmark");
        assert_eq!(kind("url", "History"), "Website");
        assert_eq!(kind("file", "Folder"), "Folder");
        assert_eq!(kind("file", "Path"), "Path");
        assert_eq!(kind("browser-tab", "Firefox"), "Tab");
        assert_eq!(kind("setting", "Windows Settings"), "Windows Setting");
        assert_eq!(kind("setting", "Control Panel"), "Control Panel");
        assert_eq!(kind("setting", "Windows Tools"), "Windows Tool");
        assert_eq!(kind("flashrail-setting", "General"), "FlashRail Setting");
        assert_eq!(kind("app", "Game"), "Game");
        assert_eq!(kind("cli", "Command Line"), "Application");
        assert_eq!(
            source("setting", "Control Panel", "Mouse", "Windows Settings"),
            "Mouse"
        );
    }

    /// A Windows setting opened recently is filed under "Recents" and says its area, as it does
    /// under its own heading; its kind says which program it lives in.
    #[test]
    fn a_recent_setting_says_where_it_lives() {
        let recent = crate::registry::SearchResult {
            id: "setting:display".into(),
            extension: "settings".into(),
            extension_title: "Windows Settings".into(),
            title: "Display".into(),
            subtitle: "System".into(),
            mode: "setting".into(),
            entrypoint: "ms-settings:display".into(),
            icon: None,
            panel: None,
            toggle: None,
            matched: Vec::new(),
            alias: None,
            heading: Some("Recents".into()),
            strong: false,
            learned: false,
        };
        let shown = row(&recent);
        assert_eq!(
            (shown.group.as_str(), shown.source.as_str()),
            ("Recents", "System")
        );
        assert_eq!(shown.kind, "Windows Setting");
        let own = crate::registry::SearchResult {
            heading: None,
            ..recent
        };
        let shown = row(&own);
        assert_eq!(
            (shown.group.as_str(), shown.source.as_str()),
            ("Windows Settings", "System")
        );
    }

    /// A row's shortcut is Windows' own for what it opens (D274): File Explorer's Win+E by its
    /// program, whatever it is titled, never by a title alone; the person's binding wins.
    #[test]
    fn a_rows_shortcut_is_its_binding_else_windows_own_for_its_target() {
        let result = |mode: &str, title: &str, target: &str| crate::registry::SearchResult {
            id: format!("{mode}:{title}"),
            extension: String::new(),
            extension_title: "Applications".into(),
            title: title.into(),
            subtitle: String::new(),
            mode: mode.into(),
            entrypoint: target.into(),
            icon: None,
            panel: None,
            toggle: None,
            matched: Vec::new(),
            alias: None,
            heading: None,
            strong: false,
            learned: false,
        };
        let shortcut =
            |mode: &str, title: &str, target: &str| row(&result(mode, title, target)).shortcut;
        assert_eq!(
            shortcut("app", "File Explorer", r"C:\Windows\explorer.exe").as_deref(),
            Some("Win+E")
        );
        assert_eq!(
            shortcut(
                "app",
                "Files",
                r"shell:AppsFolder\Microsoft.Windows.Explorer"
            )
            .as_deref(),
            Some("Win+E"),
            "by its target, whatever it is titled"
        );
        assert_eq!(
            shortcut("app", "File Explorer", r"C:\Tools\fe.exe"),
            None,
            "a title alone gives no shortcut"
        );
        assert_eq!(
            shortcut(
                "app",
                "Settings",
                r"shell:AppsFolder\windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel"
            )
            .as_deref(),
            Some("Win+I")
        );
        assert_eq!(
            shortcut("app", "Task Manager", r"C:\Windows\System32\Taskmgr.exe").as_deref(),
            Some("Ctrl+Shift+Escape")
        );
        assert_eq!(
            shortcut(
                "app",
                "Snipping Tool",
                r"shell:AppsFolder\Microsoft.ScreenSketch_8wekyb3d8bbwe!App"
            )
            .as_deref(),
            Some("Win+Shift+S")
        );
        assert_eq!(shortcut("app", "Notepad", r"C:\Windows\notepad.exe"), None);
        assert_eq!(
            shortcut("file", "explorer.exe", r"C:\Windows\explorer.exe"),
            None,
            "a file found by name is not the program"
        );
        let bindings = [crate::bindings::Binding {
            accelerator: "Ctrl+Shift+F".into(),
            action: "app:File Explorer".into(),
            source: crate::bindings::Source::Selection,
            replace: true,
            argument: None,
        }];
        let mine = bound(
            row(&result("app", "File Explorer", r"C:\Windows\explorer.exe")),
            &bindings,
        );
        assert_eq!(
            mine.shortcut.as_deref(),
            Some("Ctrl+Shift+F"),
            "the person's binding wins"
        );
        let other = bound(
            row(&result("app", "Notepad", r"C:\Windows\notepad.exe")),
            &bindings,
        );
        assert_eq!(other.shortcut, None);
        assert_eq!(
            crate::launcher::footer::keycaps("Ctrl+Shift+Escape"),
            ["Ctrl", "Shift", "Esc"]
        );
    }

    #[test]
    fn next_and_previous_wrap_and_a_screen_stops_at_the_ends() {
        assert_eq!(moved(4, 5, 10, Move::Next), 0);
        assert_eq!(moved(0, 5, 10, Move::Previous), 4);
        assert_eq!(moved(1, 30, 10, Move::PageDown), 11);
        assert_eq!(moved(25, 30, 10, Move::PageDown), 29);
        assert_eq!(moved(3, 30, 10, Move::PageUp), 0);
        assert_eq!(moved(7, 30, 10, Move::First), 0);
        assert_eq!(moved(7, 30, 10, Move::Last), 29);
    }

    #[test]
    fn an_empty_list_keeps_the_selection_and_a_shorter_one_clamps_it() {
        assert_eq!(moved(3, 0, 10, Move::Next), 3);
        assert_eq!(moved(9, 4, 10, Move::Next), 0);
        assert_eq!(moved(9, 4, 10, Move::Open), 3);
    }

    #[test]
    fn nothing_found_names_the_word_typed_and_only_when_there_is_one() {
        assert_eq!(nothing_found("  zqx ").0, "No results for zqx");
        assert_eq!(nothing_found("   ").0, "No results");
        assert!(nothing_found("a").1.starts_with("Try fewer letters"));
    }

    #[test]
    fn a_launch_with_no_view_to_show_puts_the_launcher_away() {
        assert_eq!(after_launch("app", "", None), After::Dismiss);
        assert_eq!(after_launch("no-view", "", None), After::Stay);
        assert_eq!(after_launch("system", "", Some(true)), After::Switch);
        assert_eq!(after_launch("system", "", None), After::Stay);
        assert_eq!(after_launch("view", "session-1", None), After::View);
    }

    fn of(id: &str, mode: &str) -> Row {
        Row {
            id: id.to_string(),
            title: "t".to_string(),
            mode: mode.to_string(),
            subtitle: "2+2".to_string(),
            target: "4".to_string(),
            ..Row::default()
        }
    }

    #[test]
    fn each_kind_has_a_heading_and_an_unknown_one_files_under_what_made_it() {
        assert_eq!(group(None, "app", "Application"), "Applications");
        assert_eq!(group(None, "browser-tab", "Edge"), "Open Tabs");
        assert_eq!(group(None, "url", "History"), "Browser");
        assert_eq!(group(None, "file-setup", "Files"), "Files");
        assert_eq!(group(None, "extensions-behind", "Flashrail"), "Updates");
        assert_eq!(group(None, "media", "Spotify"), "Media");
        assert_eq!(
            group(None, "a-mode-nobody-knew", "Raycast Notion"),
            "Raycast Notion"
        );
        assert_eq!(
            group(Some("Recents"), "app", "Application"),
            "Recents",
            "a heading the row brought is filed under rather than its kind's"
        );
    }

    #[test]
    fn a_repeated_id_keeps_its_first_row() {
        let mut later = of("a", "file");
        later.title = "later".to_string();
        let kept = one_per_id(vec![of("a", "app"), of("b", "app"), later]);
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[0].mode, "app");
    }

    #[test]
    fn a_path_keeps_its_end_and_anything_else_its_start() {
        for mode in ["file", "file-setup", "destination", "exe"] {
            assert!(keeps_tail(mode), "{mode}");
        }
        assert!(!keeps_tail("app"));
    }

    #[test]
    fn enter_on_each_kind_of_row_does_what_its_kind_does() {
        let action = |action, count, then| Enter::Action {
            action,
            argument: None,
            count,
            then,
        };
        assert_eq!(enter(&of("emoji:x", "emoji")), Enter::Emoji);
        assert_eq!(
            enter(&of("answer:2+2", "answer")),
            Enter::Action {
                action: "flashrail.copyAnswer",
                argument: Some("2+2".to_string()),
                count: false,
                then: Then::Stay,
            }
        );
        assert_eq!(
            enter(&of("media:now", "media")),
            action("flashrail.media.playPause", false, Then::SearchAgain)
        );
        for mode in ["note", "reminder", "font", "display-mode"] {
            assert_eq!(enter(&of("x", mode)), Enter::KindPrimary, "{mode}");
        }
        assert_eq!(enter(&of("x", "extensions-behind")), Enter::ApplyUpdates);
        assert_eq!(enter(&of("x", "file-setup")), Enter::SetUpFileSearch);
        assert_eq!(
            enter(&of("flashrail:capture-screen", "builtin")),
            Enter::Capture(Capture::Screen)
        );
        assert_eq!(
            enter(&of("flashrail:capture-last-region", "builtin")),
            Enter::Capture(Capture::LastRegion)
        );
        assert_eq!(
            enter(&of("flashrail:capture-delay-3", "builtin")),
            Enter::Capture(Capture::Delay(3))
        );
        assert_eq!(
            enter(&of("flashrail:capture-delay-5", "builtin")),
            Enter::Capture(Capture::Delay(5))
        );
        assert_eq!(
            enter(&of("flashrail:capture-delay-10", "builtin")),
            Enter::Capture(Capture::Delay(10))
        );
        assert_eq!(
            enter(&of("flashrail:annotate-last-recording", "builtin")),
            Enter::Capture(Capture::AnnotateLastRecording)
        );
        assert_eq!(
            enter(&of("flashrail:extract-text", "builtin")),
            Enter::Capture(Capture::ExtractText)
        );
        assert_eq!(
            enter(&of("flashrail:clipboard", "builtin")),
            Enter::Clipboard
        );
        assert_eq!(
            enter(&of("flashrail:emoji", "builtin")),
            Enter::EmojiPicker
        );
        assert_eq!(enter(&of("flashrail:ask", "builtin")), Enter::OpenAsk);
        assert_eq!(
            enter(&of("flashrail:conversations", "builtin")),
            Enter::OpenConversations
        );
        assert_eq!(
            enter(&of("flashrail:appVolume", "builtin")),
            Enter::AppVolume
        );
        assert_eq!(
            enter(&of("flashrail:processes", "builtin")),
            Enter::Processes
        );
        assert_eq!(
            enter(&of("flashrail:controls", "builtin")),
            Enter::WindowControls
        );
        assert_eq!(
            enter(&of("flashrail:save-workspace", "builtin")),
            Enter::SaveWorkspace
        );
        assert_eq!(enter(&of("flashrail:widgets", "builtin")), Enter::Widgets);
        assert_eq!(
            enter(&of("flashrail:store", "builtin")),
            Enter::Store { updates: false, widgets: false }
        );
        assert_eq!(
            enter(&of("flashrail:store-updates", "builtin")),
            Enter::Store { updates: true, widgets: false }
        );
        assert_eq!(
            enter(&of("flashrail:store-widgets", "builtin")),
            Enter::Store { updates: false, widgets: true }
        );
        assert_eq!(enter(&of("x", "script")), Enter::Script);
        assert_eq!(enter(&of("x", "script-arg")), Enter::Script);
        assert_eq!(enter(&of("x", "quicklink-arg")), Enter::QuicklinkArg);
        assert_eq!(
            enter(&of("x", "conversation")),
            Enter::ResumeConversation
        );
        assert_eq!(enter(&of("x", "snippet")), Enter::Snippet);
        assert_eq!(enter(&of("x", "file")), Enter::OpenFile);
        assert_eq!(
            enter(&of("x", "terminal-profile")),
            action("flashrail.terminal.open", true, Then::Dismiss)
        );
        assert_eq!(
            enter(&of("x", "websearch")),
            action("flashrail.searchWeb", false, Then::Stay)
        );
        assert_eq!(
            enter(&of("fallback:google", "websearch")),
            action("flashrail.searchWeb", false, Then::Stay)
        );
        // Quick AI's fallback asks what was typed, as Tab does (D235).
        assert_eq!(enter(&of("fallback:quickAi", "websearch")), Enter::Ask);
        assert_eq!(
            enter(&of("x", "url")),
            action("flashrail.openUrl", false, Then::Stay)
        );
        assert_eq!(
            enter(&of("x", "window")),
            action("flashrail.window.focus", false, Then::Dismiss)
        );
        assert_eq!(
            enter(&of("x", "browser-tab")),
            action("flashrail.browser.tab.focus", false, Then::Dismiss)
        );
        for mode in ["app", "builtin", "system", "quicklink", "view"] {
            assert_eq!(enter(&of("x", mode)), Enter::Launch, "{mode}");
        }
    }

    /// A `cli` row (a WinGet console tool) walks every site that names a mode and lands where an
    /// application lands, except where it must differ: its footer word, and how Enter starts it.
    /// One line per site, so a site added later that forgets `cli` is one more line here.
    #[test]
    fn a_console_tool_is_an_application_at_every_site_that_names_a_mode() {
        use crate::launcher::footer::open_word;
        use crate::launcher::marks::{icon_of, Icon};
        use crate::object::ObjectKind;
        use crate::registry::root_kind;

        // The heading, what follows the title, the kind on the right.
        assert_eq!(heading_of("cli"), Some("Applications"));
        assert_eq!(heading_of("cli"), heading_of("app"));
        assert_eq!(
            source("cli", "Application", "C:\\x\\rg.exe", "Applications"),
            ""
        );
        assert_eq!(kind("cli", "Application"), "Application");
        // A path is not its source: the row says what it is and not where it lives.
        assert!(!keeps_tail("cli"));
        // Enter launches through the index; the Application kind's open action branches on
        // the mode, so Enter is the same call as an application's.
        assert_eq!(enter(&of("x", "cli")), Enter::Launch);
        // The index mode's kind, and where the row sorts among the root rows.
        assert_eq!(ObjectKind::from_mode("cli"), Some(ObjectKind::Application));
        assert_eq!(root_kind("cli"), root_kind("app"));
        assert_ne!(root_kind("cli"), root_kind("exe"));
        // The icon: a file to draw from, as an application's.
        assert_eq!(
            icon_of(
                "cli",
                Some("C:\\t\\rg.exe"),
                None,
                "",
                "C:\\l\\rg.exe",
                "rg"
            ),
            Icon::File {
                path: "C:\\t\\rg.exe".into(),
                letter: "R".into()
            }
        );
        // The footer: the one site where it differs, and a row's own verb still wins.
        assert_eq!(open_word(Some(&of("x", "cli"))), Some("Run in Terminal"));
        assert_eq!(open_word(Some(&of("x", "app"))), Some("Open"));
        let mut own = of("x", "cli");
        own.verb = Some("Open in Browser");
        assert_eq!(open_word(Some(&own)), Some("Open in Browser"));
    }

    /// Every route to Flashrail's settings opens the native Settings window:
    /// Enter on each builtin in `SETTINGS_BUILTINS`, Enter on a `flashrail-setting` row,
    /// a summon running one by id, and the action panel's entries that open Settings.
    #[test]
    fn every_route_to_the_settings_names_the_settings_view() {
        let builtins = crate::registry::builtins();
        for (target, expected_section) in SETTINGS_BUILTINS {
            let record = builtins
                .iter()
                .find(|record| record.entrypoint == *target)
                .unwrap_or_else(|| panic!("no builtin opens {target}"));
            let opened = Row {
                id: record.id.clone(),
                mode: record.mode.clone(),
                target: record.entrypoint.clone(),
                ..Row::default()
            };
            assert_eq!(
                enter(&opened),
                Enter::OpenSettings(expected_section.map(str::to_string)),
                "{target}"
            );
            assert_eq!(
                crate::launcher::enter::summoned(&crate::presenter::Summon::Run(record.id.clone())),
                None,
                "a run of {target} should launch natively, not say not drawn"
            );
        }
        let setting = Row {
            id: "setting:appearance".into(),
            mode: "flashrail-setting".into(),
            target: "appearance".into(),
            ..Row::default()
        };
        assert_eq!(
            enter(&setting),
            Enter::OpenSettings(Some("appearance".to_string()))
        );
        for action in [
            "flashrail.openOwnSetting",
            "flashrail.row.preferences",
            "flashrail.row.shortcut",
        ] {
            assert_eq!(crate::launcher::panel::view_of(action), None, "{action}");
        }
        assert_eq!(view_of_id("flashrail:ask"), None);
        assert_eq!(view_of_id("flashrail:appVolume"), None);
        assert_eq!(view_of_id("flashrail:processes"), None);
        assert_eq!(view_of_id("flashrail:controls"), None);
        assert_eq!(view_of_id("flashrail:save-workspace"), None);
        assert_eq!(view_of_id("flashrail:widgets"), None);
        assert_eq!(view_of_id("flashrail:store"), None);
    }

    #[test]
    fn selection_rows_maps_files_text_clipboard_and_reminders_faithfully() {
        use crate::object::{Object, ObjectKind};
        let long_text = format!("  hello   {}\nworld  ", "x".repeat(90));
        let objs = vec![
            Object {
                kind: ObjectKind::File,
                id: "sel:1".into(),
                target: "C:\\Users\\Brandon\\notes.txt".into(),
                title: "notes.txt".into(),
                mode: "file".into(),
                address: None,
                program: None,
            },
            Object {
                kind: ObjectKind::Folder,
                id: "sel:2".into(),
                target: "C:\\Users\\Brandon\\Docs".into(),
                title: "Docs".into(),
                mode: "folder".into(),
                address: None,
                program: None,
            },
            Object {
                kind: ObjectKind::Text,
                id: "sel:3".into(),
                target: long_text,
                title: "Highlighted text".into(),
                mode: "text".into(),
                address: None,
                program: None,
            },
            Object {
                kind: ObjectKind::Text,
                id: "sel:4".into(),
                target: "Stand up in 5m".into(),
                title: "Stand up".into(),
                mode: "reminder-shown".into(),
                address: None,
                program: None,
            },
            Object {
                kind: ObjectKind::ClipboardEntry,
                id: "sel:5".into(),
                target: "42".into(),
                title: "Screenshot".into(),
                mode: "clipboard".into(),
                address: None,
                program: None,
            },
        ];
        let rows = selection_rows(&objs);
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0].group, "File");
        assert!(rows[0].keep_tail);
        assert_eq!(
            rows[0].icon,
            Icon::File {
                path: "C:\\Users\\Brandon\\notes.txt".into(),
                letter: "N".into(),
            }
        );
        assert_eq!(rows[1].group, "Folder");
        assert!(rows[1].keep_tail);
        assert_eq!(rows[2].group, "Selection");
        assert!(!rows[2].keep_tail);
        assert!(rows[2].source.ends_with('\u{2026}'));
        assert!(rows[2].source.chars().count() <= 81);
        assert_eq!(rows[2].icon, Icon::Tile("text".into()));
        assert_eq!(rows[3].group, "Reminder");
        assert_eq!(rows[3].icon, Icon::Tile("reminders".into()));
        assert_eq!(rows[4].group, "Clipboard");
        assert_eq!(rows[4].icon, Icon::Tile("picture".into()));
    }
}
