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

/// The keycaps a chord is drawn as, one per key, each in the glyph v0.4.8 drew it in.
pub fn keycaps(chord: &str) -> Vec<String> {
    chord
        .split('+')
        .filter(|key| !key.is_empty())
        .map(|key| {
            match key {
                "Enter" => "\u{21b5}",
                "Up" => "\u{2191}",
                "Down" => "\u{2193}",
                "Left" => "\u{2190}",
                "Right" => "\u{2192}",
                "Delete" => "Del",
                "Escape" => "Esc",
                "PageUp" => "PgUp",
                "PageDown" => "PgDn",
                "Super" => "Win",
                "Backspace" => "\u{232b}",
                other => other,
            }
            .to_string()
        })
        .collect()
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
        label: "About Flashrail",
        keys: &[],
        after_a_line: false,
        danger: false,
    },
    MenuEntry {
        item: MenuItem::Quit,
        label: "Quit Flashrail",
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
        assert_eq!(sentence("\u{e9}chec de la mise \u{e0} jour"), "\u{c9}chec de la mise \u{e0} jour");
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
        assert_eq!(keycaps("Alt+Enter"), vec!["Alt", "\u{21b5}"]);
        assert_eq!(actions_chord(&BTreeMap::new()), "Ctrl+K");
        assert_eq!(keycaps("Ctrl+K"), vec!["Ctrl", "K"]);
        assert_eq!(keycaps("PageDown"), vec!["PgDn"]);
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
