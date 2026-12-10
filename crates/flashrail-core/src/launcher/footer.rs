//! The launcher's footer: the status line's words, the Flashrail menu, and the keys the footer names.
//!
//! The status line is one line of words at the footer's left: what the last thing the person
//! did came to, or why it did not. A summon clears it. A search that fails says so in place of
//! the list, not here. The footer names the two keys somebody reaches for, Enter and the
//! one that opens the actions, in the glyphs v0.4.8 drew them in.

use std::collections::BTreeMap;

use crate::navigation::Move;

/// What the status line says when the switches on screen could not be read again after an
/// action said `status`.
pub fn switches_failed(status: &str, why: &str) -> String {
    format!("{status}, but the row may be out of date: {why}")
}

/// What the list says in place of its rows when the search for what was typed failed: the
/// headline, and why as a sentence of its own. No row of an earlier query is drawn under it.
pub fn search_failed(why: &str) -> (String, String) {
    let mut hint = sentence(why.trim().trim_end_matches('.'));
    if !hint.is_empty() {
        hint.push('.');
    }
    ("Search failed".to_string(), hint)
}

/// `why` as the status line says it: the first letter capitalized, the rest as the brain wrote it.
/// A reason the brain passes through ("could not reach the host") starts in lower case.
pub fn sentence(why: &str) -> String {
    let mut chars = why.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Phosphor's regular `warning` (`@phosphor-icons/core`), on a 256-unit box: the glyph drawn in
/// the danger ink beside a failed search's headline.
pub const SEARCH_FAILED_GLYPH: &str = "M236.8,188.09,149.35,36.22h0a24.76,24.76,0,0,0-42.7,0L19.2,188.09a23.51,23.51,0,0,0,0,23.72A24.35,24.35,0,0,0,40.55,224h174.9a24.35,24.35,0,0,0,21.33-12.19A23.51,23.51,0,0,0,236.8,188.09ZM222.93,203.8a8.5,8.5,0,0,1-7.48,4.2H40.55a8.5,8.5,0,0,1-7.48-4.2,7.59,7.59,0,0,1,0-7.72L120.52,44.21a8.75,8.75,0,0,1,15,0l87.45,151.87A7.59,7.59,0,0,1,222.93,203.8ZM120,144V104a8,8,0,0,1,16,0v40a8,8,0,0,1-16,0Zm20,36a12,12,0,1,1-12-12A12,12,0,0,1,140,180Z";

/// What pressing the update pill does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdatePress {
    /// Fetches and installs the newer Flashrail.
    Install,
    /// Closes Flashrail and starts the one already installed.
    Restart,
}

/// The update pill on the footer's left, when no status line takes its place: its words, and
/// what pressing it does (`None` for words only).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdatePill {
    pub words: String,
    pub press: Option<UpdatePress>,
}

/// The pill for `progress`: a button for an update to fetch or one fetched, words while it
/// arrives, nothing when there is nothing newer or nothing is known.
pub fn update_pill(progress: &crate::update::Progress) -> Option<UpdatePill> {
    use crate::update::Progress;
    let pill = |words: String, press| Some(UpdatePill { words, press });
    match progress {
        Progress::Available { version, .. } => {
            pill(format!("Update to {version}"), Some(UpdatePress::Install))
        }
        Progress::Downloading {
            version,
            percent: None,
        } => pill(format!("Updating to {version}"), None),
        Progress::Downloading {
            version,
            percent: Some(percent),
        } => pill(format!("Updating to {version}, {percent}%"), None),
        Progress::Ready { version } => {
            pill(format!("Restart for {version}"), Some(UpdatePress::Restart))
        }
        Progress::Unknown | Progress::UpToDate | Progress::Failed { .. } => None,
    }
}

/// What the status line says when pressing the update pill failed.
pub fn update_failed(press: UpdatePress, why: &str) -> String {
    match press {
        UpdatePress::Install => format!("The update could not be installed: {why}"),
        UpdatePress::Restart => format!("Could not restart for the update: {why}"),
    }
}

/// What the status line says when the search outside the index failed.
pub fn file_search_failed(why: &str) -> String {
    format!("File search failed: {why}")
}

/// The footer's word for what Enter does on the selected `row`: its own verb where "Open"
/// would not say it, "Open" for any other; none with no row selected, and none on the notice
/// that the files are being read, where Enter has nothing to do.
pub fn open_word(row: Option<&crate::launcher::rows::Row>) -> Option<&'static str> {
    let row = row?;
    if row.mode == "file-setup" && row.verb.is_none() {
        return None;
    }
    // A console tool opens in a terminal of its own, which is the word for it.
    if row.mode == "cli" && row.verb.is_none() {
        return Some("Run in Terminal");
    }
    Some(row.verb.unwrap_or("Open"))
}

/// The words for what Enter's kind-bound action does to a row of `mode`
/// ([`crate::launcher::rows::Enter::KindPrimary`]): the title of the action bound to Enter for
/// that kind, and its object.
pub fn kind_primary_words(mode: &str) -> Option<&'static str> {
    Some(match mode {
        "note" => "Open Note",
        "reminder" => "Set Reminder",
        "font" => "Copy Font Name",
        "display-mode" => "Use This Mode",
        _ => return None,
    })
}

/// What the footer says Enter does on the selected `row` (SECTION-CE rev. 4, D279): a remembered
/// page's "Open Page", else the row's own verb ("Switch to Tab", "Open in Browser"), else what
/// [`crate::launcher::rows::enter`] says Enter does with it ("Update Extensions", "Paste
/// Snippet", "Play or Pause", "Copy", "Paste", "Search Google", "Ask Quick AI", the kind-bound
/// action's title), and for a launch or a file the action by its kind ("Open Application", "Open
/// Setting", "Open Control Panel Item", "Run Command", "Open File"); "Open" for any other kind.
/// None with no row, and on the notice that the files are being read, where Enter has nothing
/// to do. `emoji` is what Enter does to an emoji, as its preference says.
pub fn enter_words(
    row: Option<&crate::launcher::rows::Row>,
    emoji: crate::emoji::Primary,
) -> Option<std::borrow::Cow<'static, str>> {
    use crate::launcher::rows::Enter;
    use std::borrow::Cow;
    let row = row?;
    // A page a browser remembers (history or a bookmark) opens as a page, in its browser.
    if row.id.starts_with("browser:") {
        return Some(Cow::Borrowed("Open Page"));
    }
    if let Some(verb) = row.verb {
        return Some(Cow::Borrowed(verb));
    }
    // What Enter does first; the kind only names a launch or a file.
    let done = match crate::launcher::rows::enter(row) {
        Enter::SetUpFileSearch => return None,
        Enter::Emoji => match emoji {
            crate::emoji::Primary::Paste => "Paste",
            crate::emoji::Primary::Copy => "Copy",
        },
        Enter::ApplyUpdates => "Update Extensions",
        Enter::Snippet => "Paste Snippet",
        Enter::Ask => "Ask Quick AI",
        Enter::KindPrimary => kind_primary_words(&row.mode).unwrap_or("Open"),
        // One of Flashrail's own settings opens at its panel; the command that opens the whole
        // window is a command.
        Enter::OpenSettings(_) if row.mode == "flashrail-setting" => "Open Setting",
        Enter::OpenSettings(_)
        | Enter::EmojiPicker
        | Enter::Clipboard
        | Enter::AppVolume
        | Enter::Processes
        | Enter::WindowControls
        | Enter::SaveWorkspace
        | Enter::Widgets
        | Enter::Store { .. }
        | Enter::OpenAsk
        | Enter::OpenConversations
        | Enter::Script
        | Enter::QuicklinkArg => "Open Command",
        Enter::ResumeConversation | Enter::View("the conversation") => "Open Conversation",
        Enter::View(_) => "Open Command",
        Enter::Capture(_) => "Run Command",
        Enter::Action { action, .. } => match action {
            "flashrail.copyAnswer" => "Copy",
            "flashrail.media.playPause" => "Play or Pause",
            "flashrail.terminal.open" => "Open Terminal",
            "flashrail.window.focus" => "Switch to Window",
            "flashrail.browser.tab.focus" => "Switch to Tab",
            "flashrail.searchWeb" => {
                // A web search's title is its engine's name and "Search".
                return Some(match row.title.strip_suffix(" Search") {
                    Some(engine) if !engine.is_empty() => Cow::Owned(format!("Search {engine}")),
                    _ => Cow::Borrowed("Search"),
                });
            }
            "flashrail.openUrl" => match row.kind.as_str() {
                "Bookmark" => "Open Bookmark",
                _ => "Open Website",
            },
            _ => "Run Command",
        },
        Enter::OpenFile | Enter::Launch => "",
    };
    if !done.is_empty() {
        return Some(Cow::Borrowed(done));
    }
    // A console tool opens in a terminal of its own, which is the word for it.
    if row.mode == "cli" {
        return Some(Cow::Borrowed("Run in Terminal"));
    }
    let has_view = matches!(row.mode.as_str(), "view")
        || (row.mode == "builtin" && crate::launcher::rows::view_of_id(&row.id).is_some());
    Some(Cow::Borrowed(match row.kind.as_str() {
        "Application" => "Open Application",
        "Game" => "Open Game",
        "Command" if has_view => "Open Command",
        "Command" | "System Control" => "Run Command",
        "Windows Setting" | "FlashRail Setting" | "Flashrail Setting" => "Open Setting",
        "Control Panel" => "Open Control Panel Item",
        "Windows Tool" => "Open Windows Tool",
        "File" => "Open File",
        "Folder" => "Open Folder",
        "Website" => "Open Website",
        "Bookmark" => "Open Bookmark",
        "Tab" => "Switch to Tab",
        "Window" => "Switch to Window",
        // An answer is copied; an emoji goes where its preference says; a clipboard entry is
        // pasted where the person was typing.
        "Answer" => "Copy",
        "Emoji" => match emoji {
            crate::emoji::Primary::Paste => "Paste",
            crate::emoji::Primary::Copy => "Copy",
        },
        _ if row.mode == "clipboard" => "Paste",
        _ => "Open",
    }))
}

/// What the status line says while a launch is under way.
pub fn opening(title: &str) -> String {
    format!("Opening {title}")
}

/// What the status line says when a launch failed.
pub fn could_not_open(why: &str) -> String {
    format!("Could not open: {why}")
}

/// What the status line says when the action key finds nothing to act on.
pub const NO_ACTIONS: &str = "No actions here";

/// The words that offer an undo.
pub const UNDO_OFFER: &str = " \u{b7} Ctrl+Z to undo";

/// `status` with the undo offered after it, unless it is empty or already offers it.
pub fn with_undo(status: &str) -> String {
    if status.is_empty() || status.contains("Ctrl+Z") {
        status.to_string()
    } else {
        format!("{status}{UNDO_OFFER}")
    }
}

/// The chord the footer names for the action panel: Ctrl+K while it opens the panel, else the
/// first chord in the map's order that does, else Ctrl+K.
pub fn actions_chord(navigation: &BTreeMap<String, Move>) -> String {
    if navigation.get("Ctrl+K") == Some(&Move::Actions) {
        return "Ctrl+K".to_string();
    }
    navigation
        .iter()
        .find(|(_, movement)| **movement == Move::Actions)
        .map_or_else(|| "Ctrl+K".to_string(), |(chord, _)| chord.clone())
}

/// The keys of a chord as its keycaps spell them, one per key: each key's legend as Windows
/// prints and documents it (D274), never a macOS symbol; arrows as arrows.
pub fn keycaps(chord: &str) -> Vec<String> {
    chord
        .split('+')
        .filter(|key| !key.is_empty())
        .map(legend)
        .collect()
}

/// One key's legend: Enter, Esc, Tab, Backspace, Delete, Space, Ctrl, Shift, Alt, Win, Page Up,
/// Page Down, Home, End, the four arrows as `↑ ↓ ← →`, and a letter or digit as printed. The
/// Windows key is "Win" inside a chord; a sentence names it "Windows key".
pub fn legend(key: &str) -> String {
    match key.to_ascii_lowercase().as_str() {
        "enter" | "return" => "Enter",
        "escape" | "esc" => "Esc",
        "tab" => "Tab",
        "backspace" => "Backspace",
        "delete" | "del" => "Delete",
        "space" | " " => "Space",
        "ctrl" | "control" => "Ctrl",
        "shift" => "Shift",
        "alt" | "option" => "Alt",
        "super" | "win" | "meta" | "cmd" | "command" => "Win",
        "pageup" | "pgup" => "Page Up",
        "pagedown" | "pgdn" => "Page Down",
        "home" => "Home",
        "end" => "End",
        "up" | "arrowup" => "\u{2191}",
        "down" | "arrowdown" => "\u{2193}",
        "left" | "arrowleft" => "\u{2190}",
        "right" | "arrowright" => "\u{2192}",
        _ => return key.to_uppercase(),
    }
    .to_string()
}

/// What the Flashrail menu offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuItem {
    Settings,
    Appearance,
    Extensions,
    ReloadIndex,
    About,
    Quit,
}

/// One entry of the Flashrail menu: its words, the keys it names, whether a line comes before it,
/// and whether it ends something (tinted while selected).
#[derive(Clone, Copy, Debug)]
pub struct MenuEntry {
    pub item: MenuItem,
    pub label: &'static str,
    pub keys: &'static [&'static str],
    pub after_a_line: bool,
    pub danger: bool,
}

/// The Flashrail menu, in order.
pub const MENU: &[MenuEntry] = &[
    MenuEntry {
        item: MenuItem::Settings,
        label: "Settings",
        keys: &["Ctrl", ","],
        after_a_line: false,
        danger: false,
    },
    MenuEntry {
        item: MenuItem::Appearance,
        label: "Appearance",
        keys: &[],
        after_a_line: false,
        danger: false,
    },
    MenuEntry {
        item: MenuItem::Extensions,
        label: "Extensions",
        keys: &[],
        after_a_line: false,
        danger: false,
    },
    MenuEntry {
        item: MenuItem::ReloadIndex,
        // What it does in the person's words: the apps are read again. v0.4.8 named the
        // machinery, "Reload Index".
        label: "Rescan Apps",
        keys: &[],
        after_a_line: true,
        danger: false,
    },
    MenuEntry {
        item: MenuItem::About,
        label: "About FlashRail",
        keys: &[],
        after_a_line: false,
        danger: false,
    },
    MenuEntry {
        item: MenuItem::Quit,
        label: "Quit FlashRail",
        keys: &[],
        after_a_line: true,
        danger: true,
    },
];

/// What a key does while the Flashrail menu is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuKey {
    /// The menu closes.
    Close,
    /// The selection moves to this entry.
    Select(usize),
    /// The selected entry runs, and the menu closes.
    Run(usize),
    /// The key is the launcher's, as if the menu were not open.
    Pass,
}

/// What `key` (as chords spell it, no modifier held) does with the menu's entry `selected`
/// selected: Escape closes, the arrows move with a wrap, Enter runs.
pub fn menu_key(key: &str, plain: bool, selected: usize) -> MenuKey {
    let count = MENU.len();
    if !plain {
        return MenuKey::Pass;
    }
    match key {
        "Escape" => MenuKey::Close,
        "Down" => MenuKey::Select((selected + 1) % count),
        "Up" => MenuKey::Select((selected + count - 1) % count),
        "Enter" => MenuKey::Run(selected.min(count - 1)),
        _ => MenuKey::Pass,
    }
}

/// Which settings section an entry opens, when it opens one: `Some(None)` is the settings' own
/// front page.
pub fn settings_section(item: MenuItem) -> Option<Option<&'static str>> {
    match item {
        MenuItem::Settings => Some(None),
        MenuItem::Appearance => Some(Some("appearance")),
        MenuItem::Extensions => Some(Some("extensions")),
        MenuItem::About => Some(Some("about")),
        MenuItem::ReloadIndex | MenuItem::Quit => None,
    }
}

/// The command the Rescan Apps entry launches.
pub const RELOAD: &str = "flashrail:reload";

/// v0.4.8's Sill menu, whose drawings the entries use.
const MENU_SOURCE: &str = include_str!("../../../../src/lib/components/LauncherMenu.svelte");

/// Each menu entry's drawing, a Phosphor outline on a 256-unit box, in [`MENU`]'s order: the
/// path data of the menu v0.4.8 drew, one per entry.
pub fn menu_drawings() -> Vec<&'static str> {
    MENU_SOURCE
        .split("<path d=\"")
        .skip(1)
        .filter_map(|rest| rest.split('"').next())
        .collect()
}

/// A hint's sentences, each to start a line of its own, so no line ends on the first word of
/// the sentence after it.
pub fn sentences(hint: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = hint.trim();
    while let Some(end) = rest
        .match_indices(['.', '?', '!'])
        .map(|(at, _)| at + 1)
        .find(|&at| rest[at..].starts_with(' '))
    {
        out.push(rest[..end].to_string());
        rest = rest[end..].trim_start();
    }
    if !rest.is_empty() {
        out.push(rest.to_string());
    }
    out
}

/// What the list's trailing words say when it has no rows: while the first scan of what is
/// installed runs, that it is still reading; after it, that nothing matched what was typed.
pub fn standing(query: &str, building: bool) -> (String, String) {
    if building {
        return (
            "Still reading what is installed".to_string(),
            "Flashrail is going through this machine for the first time. It happens once, and results \
             appear as they are found."
                .to_string(),
        );
    }
    crate::launcher::rows::nothing_found(query)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A reason passed through starts in capitals and is otherwise as it came; one already
    /// capitalized, an empty one and one starting with a multi-byte letter are not damaged.
    #[test]
    fn a_pass_through_reason_starts_a_sentence() {
        assert_eq!(
            sentence("could not reach the host"),
            "Could not reach the host"
        );
        assert_eq!(sentence("Could not open: x"), "Could not open: x");
        assert_eq!(sentence(""), "");
        assert_eq!(
            sentence("\u{e9}chec de la mise \u{e0} jour"),
            "\u{c9}chec de la mise \u{e0} jour"
        );
        assert_eq!(
            search_failed("the index is busy.").1,
            "The index is busy.",
            "a failed search says its reason the same way"
        );
    }

    /// A hint is cut after each sentence, never inside one: a dotted path or a number keeps its
    /// point, and one sentence stays whole.
    #[test]
    fn a_hint_is_cut_into_its_sentences() {
        assert_eq!(
            sentences(&standing("", true).1),
            [
                "Flashrail is going through this machine for the first time.",
                "It happens once, and results appear as they are found."
            ]
        );
        assert_eq!(
            sentences(
                "Search is paused while Flashrail rereads your Start menu. Try again in a moment."
            ),
            [
                "Search is paused while Flashrail rereads your Start menu.",
                "Try again in a moment."
            ]
        );
        assert_eq!(
            sentences("Could not read C:\\a.b at 1.5 MB"),
            ["Could not read C:\\a.b at 1.5 MB"]
        );
        assert_eq!(sentences(""), Vec::<String>::new());
    }

    /// v0.4.8's `Footer.svelte.test.ts` cases for the pill, as words and presses.
    #[test]
    fn the_update_pill_offers_what_can_be_done_and_says_nothing_when_nothing_is_newer() {
        use crate::update::Progress;
        let pill = |progress: Progress| update_pill(&progress);
        // Draws the button an available update carries, and no sentence beside it.
        assert_eq!(
            pill(Progress::Available {
                version: "0.5.0".into(),
                notes: Some("notes".into())
            }),
            Some(UpdatePill {
                words: "Update to 0.5.0".into(),
                press: Some(UpdatePress::Install)
            })
        );
        // Offers a restart once it is downloaded.
        assert_eq!(
            pill(Progress::Ready {
                version: "0.5.0".into()
            }),
            Some(UpdatePill {
                words: "Restart for 0.5.0".into(),
                press: Some(UpdatePress::Restart)
            })
        );
        // Shows the download moving with no button on it.
        assert_eq!(
            pill(Progress::Downloading {
                version: "0.5.0".into(),
                percent: Some(40)
            }),
            Some(UpdatePill {
                words: "Updating to 0.5.0, 40%".into(),
                press: None
            })
        );
        assert_eq!(
            pill(Progress::Downloading {
                version: "0.5.0".into(),
                percent: None
            })
            .map(|p| p.words),
            Some("Updating to 0.5.0".into())
        );
        // Says nothing at all when there is nothing newer.
        assert_eq!(pill(Progress::Unknown), None);
        assert_eq!(pill(Progress::UpToDate), None);
        assert_eq!(pill(Progress::Failed { why: "x".into() }), None);
        assert_eq!(
            update_failed(UpdatePress::Install, "offline"),
            "The update could not be installed: offline"
        );
        assert_eq!(
            update_failed(UpdatePress::Restart, "busy"),
            "Could not restart for the update: busy"
        );
    }

    #[test]
    fn a_failed_search_says_so_and_why_in_a_sentence() {
        assert_eq!(
            search_failed("the index is being read again"),
            (
                "Search failed".to_string(),
                "The index is being read again.".to_string()
            )
        );
        assert_eq!(
            search_failed("Done."),
            ("Search failed".into(), "Done.".into())
        );
        assert_eq!(search_failed(" "), ("Search failed".into(), String::new()));
        assert_eq!(could_not_open("gone"), "Could not open: gone");
        assert_eq!(opening("Notepad"), "Opening Notepad");
        assert_eq!(file_search_failed("gone"), "File search failed: gone");
        assert_eq!(NO_ACTIONS, "No actions here");
    }

    #[test]
    fn the_undo_is_offered_once_and_never_on_nothing() {
        assert_eq!(
            with_undo("Moved a.pdf to the bin"),
            "Moved a.pdf to the bin \u{b7} Ctrl+Z to undo"
        );
        assert_eq!(
            with_undo("Moved \u{b7} Ctrl+Z to undo"),
            "Moved \u{b7} Ctrl+Z to undo"
        );
        assert_eq!(with_undo(""), "");
    }

    #[test]
    fn the_footer_names_ctrl_k_unless_the_map_moved_the_actions_elsewhere() {
        let standard = crate::navigation::chords(&Default::default());
        assert_eq!(actions_chord(&standard), "Ctrl+K");
        let mut vim = standard.clone();
        vim.insert("Ctrl+K".to_string(), Move::Previous);
        assert_eq!(actions_chord(&vim), "Alt+Enter");
        assert_eq!(keycaps("Alt+Enter"), vec!["Alt", "Enter"]);
        assert_eq!(actions_chord(&BTreeMap::new()), "Ctrl+K");
        assert_eq!(keycaps("Ctrl+K"), vec!["Ctrl", "K"]);
        assert_eq!(keycaps("PageDown"), vec!["Page Down"]);
    }

    /// Every key is spelled as Windows prints and documents it (D274): words for the named keys,
    /// "Win" for the Windows key in a chord, arrows as arrows, letters and digits as printed;
    /// never `↵`, `⌫` or a macOS symbol.
    #[test]
    fn every_key_is_spelled_as_windows_prints_it() {
        for (key, spelled) in [
            ("Enter", "Enter"),
            ("Return", "Enter"),
            ("Escape", "Esc"),
            ("Tab", "Tab"),
            ("Backspace", "Backspace"),
            ("Delete", "Delete"),
            ("Space", "Space"),
            ("Ctrl", "Ctrl"),
            ("Shift", "Shift"),
            ("Alt", "Alt"),
            ("Super", "Win"),
            ("Meta", "Win"),
            ("PageUp", "Page Up"),
            ("PageDown", "Page Down"),
            ("Home", "Home"),
            ("End", "End"),
            ("Up", "\u{2191}"),
            ("Down", "\u{2193}"),
            ("Left", "\u{2190}"),
            ("Right", "\u{2192}"),
            ("k", "K"),
            ("7", "7"),
            (",", ","),
        ] {
            assert_eq!(legend(key), spelled, "{key}");
        }
        assert_eq!(keycaps("Ctrl+Shift+F"), ["Ctrl", "Shift", "F"]);
        assert_eq!(keycaps("Super+E"), ["Win", "E"]);
        let macos = [
            '\u{21b5}', '\u{232b}', '\u{2318}', '\u{2325}', '\u{21e7}', '\u{2303}', '\u{238b}',
        ];
        for key in [
            "Enter",
            "Backspace",
            "Escape",
            "Shift",
            "Ctrl",
            "Alt",
            "Super",
            "Delete",
            "Tab",
        ] {
            assert!(
                !legend(key).contains(macos),
                "{key} is drawn with a macOS symbol: {}",
                legend(key)
            );
        }
    }

    /// The footer's Enter words name the action by the row's kind (SECTION-CE 4.6), the row's
    /// own verb winning; a web search names its engine, Quick AI asks; an emoji follows its
    /// preference; nothing with no row or on the file notice.
    #[test]
    fn enter_words_name_the_action_by_kind() {
        use crate::emoji::Primary;
        use crate::launcher::rows::Row;
        let row = |id: &str, mode: &str, kind: &str, title: &str| Row {
            id: id.into(),
            mode: mode.into(),
            kind: kind.into(),
            title: title.into(),
            ..Row::default()
        };
        let words = |one: &Row| {
            enter_words(Some(one), Primary::Paste)
                .map(|words| words.into_owned())
                .unwrap_or_default()
        };
        for (one, said) in [
            (
                row("app:code", "app", "Application", "Code"),
                "Open Application",
            ),
            (row("app:game", "app", "Game", "Hades"), "Open Game"),
            (
                row(
                    "flashrail:clipboard",
                    "builtin",
                    "Command",
                    "Clipboard History",
                ),
                "Open Command",
            ),
            (
                row("flashrail:lock", "builtin", "Command", "Lock Screen"),
                "Run Command",
            ),
            (
                row("ext:x:view", "view", "Command", "Search Repos"),
                "Open Command",
            ),
            (
                row("ext:x:run", "no-view", "Command", "Toggle"),
                "Run Command",
            ),
            (
                row("system:wifi", "system", "System Control", "Wi-Fi"),
                "Run Command",
            ),
            (
                row("setting:wifi", "setting", "Windows Setting", "Wi-Fi"),
                "Open Setting",
            ),
            (
                row("setting:mouse", "setting", "Control Panel", "Mouse"),
                "Open Control Panel Item",
            ),
            (
                row("setting:events", "setting", "Windows Tool", "Event Viewer"),
                "Open Windows Tool",
            ),
            (
                row(
                    "flashrail-setting:x",
                    "flashrail-setting",
                    "FlashRail Setting",
                    "Width",
                ),
                "Open Setting",
            ),
            (row("file:a", "file", "File", "a.txt"), "Open File"),
            (row("file:b", "file", "Folder", "b"), "Open Folder"),
            (row("url:a", "url", "Website", "a.com"), "Open Website"),
            (row("url:b", "url", "Bookmark", "b.com"), "Open Bookmark"),
            (
                row("fallback:google", "websearch", "Command", "Google Search"),
                "Search Google",
            ),
            (
                row(
                    "fallback:duckduckgo",
                    "websearch",
                    "Command",
                    "DuckDuckGo Search",
                ),
                "Search DuckDuckGo",
            ),
            (
                row("fallback:quickAi", "websearch", "Command", "Quick AI"),
                "Ask Quick AI",
            ),
            (row("emoji:x", "emoji", "Emoji", "Fire"), "Paste"),
            (row("answer:x", "answer", "Answer", "4"), "Copy"),
            (
                row("clipboard:1", "clipboard", "Picture", "Screenshot"),
                "Paste",
            ),
            (
                row("window:1", "window", "Window", "Notes"),
                "Switch to Window",
            ),
            (
                row("browser-tab:1", "browser-tab", "Tab", "Inbox"),
                "Switch to Tab",
            ),
            (row("note:x", "note", "Note", "Groceries"), "Open Note"),
            (
                row("cli:x", "cli", "Application", "ffmpeg"),
                "Run in Terminal",
            ),
        ] {
            assert_eq!(words(&one), said, "{} ({})", one.title, one.kind);
        }
        let mut tab = row("browser-tab:1", "browser-tab", "Tab", "Inbox");
        tab.verb = Some("Switch to Tab");
        assert_eq!(words(&tab), "Switch to Tab", "a row's own verb wins");
        let mut typed = row("url:typed", "url", "Website", "Open example.com");
        typed.verb = Some("Open in Browser");
        assert_eq!(words(&typed), "Open in Browser", "a row's own verb wins");
        // A remembered page is a page, whatever its verb says of its browser.
        let mut page = row("browser:https://a.com", "url", "Bookmark", "A");
        page.verb = Some("Open in Browser");
        assert_eq!(words(&page), "Open Page");
        assert_eq!(
            enter_words(
                Some(&row("emoji:x", "emoji", "Emoji", "Fire")),
                Primary::Copy
            )
            .as_deref(),
            Some("Copy")
        );
        assert_eq!(enter_words(None, Primary::Paste), None);
        assert_eq!(
            enter_words(
                Some(&row("flashrail:file-search", "file-setup", "File", "x")),
                Primary::Paste
            ),
            None
        );
    }

    /// The Enter words follow what Enter does (`rows::enter`), not a second table by kind: every
    /// mode whose Enter is not a launch or a file says what it does, never the bare "Open", the
    /// update row updates, a snippet pastes, media plays or pauses, and each kind-bound action is
    /// named (CHECK-DELTA-DIFF-CE M2).
    #[test]
    fn enter_words_follow_what_enter_does_for_every_mode() {
        use crate::emoji::Primary;
        use crate::launcher::rows::{enter, Enter, Row};
        let row = |id: &str, mode: &str, kind: &str| Row {
            id: id.into(),
            mode: mode.into(),
            kind: kind.into(),
            title: "Something".into(),
            ..Row::default()
        };
        let named = [
            (
                row("x:1", "extensions-behind", "Command"),
                "Update Extensions",
            ),
            (row("x:2", "snippet", "Snippet"), "Paste Snippet"),
            (row("x:3", "media", "Media"), "Play or Pause"),
            (row("x:4", "note", "Note"), "Open Note"),
            (row("x:5", "reminder", "Reminder"), "Set Reminder"),
            (row("x:6", "font", "Font"), "Copy Font Name"),
            (row("x:7", "display-mode", "Display Mode"), "Use This Mode"),
            (row("x:8", "terminal-profile", "Terminal"), "Open Terminal"),
            (
                row("x:9", "conversation", "Conversation"),
                "Open Conversation",
            ),
            (row("x:10", "script", "Script"), "Open Command"),
            (row("x:11", "quicklink-arg", "Quicklink"), "Open Command"),
            (
                row("flashrail:capture-area", "builtin", "Command"),
                "Run Command",
            ),
            (
                row("flashrail:settings", "builtin", "Command"),
                "Open Command",
            ),
            (
                row("x:12", "flashrail-setting", "FlashRail Setting"),
                "Open Setting",
            ),
        ];
        for (one, said) in &named {
            assert_eq!(
                enter_words(Some(one), Primary::Paste).as_deref(),
                Some(*said),
                "{}",
                one.mode
            );
        }
        let modes = [
            "emoji",
            "answer",
            "media",
            "note",
            "reminder",
            "font",
            "display-mode",
            "extensions-behind",
            "flashrail-setting",
            "conversation",
            "script",
            "script-arg",
            "snippet",
            "quicklink-arg",
            "file",
            "terminal-profile",
            "websearch",
            "url",
            "window",
            "browser-tab",
            "app",
            "builtin",
            "view",
            "no-view",
            "setting",
            "clipboard",
        ];
        for mode in modes {
            let one = row(&format!("{mode}:x"), mode, "Whatever");
            let does = enter(&one);
            if matches!(does, Enter::Launch | Enter::OpenFile) {
                continue;
            }
            let words = enter_words(Some(&one), Primary::Paste);
            assert!(
                words.as_deref().is_some_and(|w| w != "Open"),
                "{mode} ({does:?}) reads {words:?}"
            );
        }
    }

    #[test]
    fn the_menu_keys_wrap_close_and_run() {
        assert_eq!(menu_key("Down", true, 5), MenuKey::Select(0));
        assert_eq!(menu_key("Up", true, 0), MenuKey::Select(5));
        assert_eq!(menu_key("Enter", true, 3), MenuKey::Run(3));
        assert_eq!(menu_key("Escape", true, 2), MenuKey::Close);
        assert_eq!(menu_key("A", true, 2), MenuKey::Pass);
        assert_eq!(menu_key("Down", false, 2), MenuKey::Pass);
        assert_eq!(MENU.len(), 6);
        assert!(MENU[3].after_a_line && MENU[5].after_a_line && MENU[5].danger);
    }

    #[test]
    fn every_menu_entry_has_its_drawing() {
        let drawings = menu_drawings();
        assert_eq!(drawings.len(), MENU.len());
        assert!(drawings.iter().all(|path| path.starts_with('M')));
    }

    #[test]
    fn still_reading_does_not_blame_the_word_typed() {
        let (headline, hint) = standing("zqx", true);
        assert_eq!(headline, "Still reading what is installed");
        assert!(!hint.contains("zqx"));
        assert_eq!(standing("zqx", false).0, "No results for zqx");
        assert_eq!(standing("", false).0, "No results");
    }
}
