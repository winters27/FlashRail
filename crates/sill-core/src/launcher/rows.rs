//! What a result row says, what moving the selection does, and what follows a launch.
//!
//! The presenter draws a row's words where its layout puts them; which words
//! they are is decided here, from the search's own result, so every launcher
//! that draws the list says the same thing.

use crate::navigation::Move;
use crate::registry::SearchResult;

/// One result as the launcher draws it.
#[derive(Clone, Debug, PartialEq, Eq)]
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
}

/// The row for `result`.
pub fn row(result: &SearchResult) -> Row {
    Row {
        id: result.id.clone(),
        title: result.title.clone(),
        matched: result.matched.clone(),
        source: source(&result.mode, &result.extension_title, &result.subtitle),
        kind: kind(&result.mode, &result.extension_title).to_string(),
    }
}

/// The text after a row's title: an extension's command names the extension,
/// with its own subtitle when that says something more; an emoji and an
/// application say nothing; anything else says its subtitle.
pub fn source(mode: &str, extension_title: &str, subtitle: &str) -> String {
    match mode {
        "view" | "no-view" if !subtitle.is_empty() && subtitle != extension_title => {
            format!("{extension_title} \u{b7} {subtitle}")
        }
        "view" | "no-view" => extension_title.to_string(),
        "emoji" | "app" => String::new(),
        _ => subtitle.to_string(),
    }
}

/// The kind a row names on its right: a word for what Sill made it from, or,
/// for the kinds whose source is a program or a place, the name of that.
pub fn kind<'a>(mode: &str, extension_title: &'a str) -> &'a str {
    match mode {
        "answer" => "Copy",
        "snippet" => "Snippet",
        "sill-setting" => "Sill Setting",
        "builtin" => "Command",
        "view" => "Extension",
        "no-view" => "Action",
        "websearch" => "Web Search",
        "window" => "Open Window",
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
        "store-listing" => "In the Store",
        "terminal-profile" => "Terminal",
        _ => extension_title,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_extension_command_names_its_extension_and_says_more_only_when_there_is_more() {
        assert_eq!(
            source("view", "Notion", "Search pages"),
            "Notion \u{b7} Search pages"
        );
        assert_eq!(source("no-view", "Notion", "Notion"), "Notion");
        assert_eq!(source("view", "Notion", ""), "Notion");
    }

    #[test]
    fn an_application_and_an_emoji_say_nothing_after_their_title() {
        assert_eq!(
            source("app", "Applications", "C:\\Program Files\\x.exe"),
            ""
        );
        assert_eq!(source("emoji", "Emoji", "\u{1f525}"), "");
        assert_eq!(source("setting", "Windows Settings", "Display"), "Display");
    }

    #[test]
    fn a_kind_is_a_word_or_the_name_of_what_it_comes_from() {
        assert_eq!(kind("builtin", "Sill"), "Command");
        assert_eq!(kind("quicklink-arg", "Quicklinks"), "Quicklink");
        assert_eq!(kind("app", "Application"), "Application");
        assert_eq!(
            kind("a-mode-nobody-knew", "Whatever made it"),
            "Whatever made it"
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
}
