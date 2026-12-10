//! The action panel: what can be done to the selected row, its keys and its filter.
//!
//! The entries are the brain's actions for the row in the brain's order, one group with no
//! titles; the primary one shows Enter whatever it declared, and every entry's keys are drawn
//! as keycaps in v0.4.8's glyphs. While the panel is open the literal arrows move its
//! selection, Enter runs the selected entry, Escape clears the filter or closes the panel,
//! Tab does nothing, the chord that opened it closes it, and every other key edits the filter.

use crate::action::ActionInfo;
use crate::action_keys::{Modifier, Shortcut};
use crate::launcher::enter::Follow;
use crate::launcher::keys::KeyInput;
use crate::launcher::rows::Row;

/// One entry of the panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    pub title: String,
    /// The Raycast icon name the entry's mark is drawn from.
    pub icon: &'static str,
    pub primary: bool,
    /// The chord that runs it; Enter for the primary.
    pub shortcut: Option<Shortcut>,
    /// Drawn in the danger ink: it takes something away (a tab closed).
    pub danger: bool,
}

/// The panel's entries for `actions`.
pub fn entries(actions: &[ActionInfo]) -> Vec<Entry> {
    actions
        .iter()
        .map(|action| Entry {
            id: action.id.clone(),
            title: action.title.clone(),
            icon: action.icon,
            primary: action.primary,
            shortcut: if action.primary {
                Some(Shortcut {
                    modifiers: Vec::new(),
                    key: "enter".to_string(),
                })
            } else {
                action.shortcut.clone()
            },
            danger: action.destructive,
        })
        .collect()
}

/// The panel's header: what it acts on, the row's title (D217 b); none with no row.
pub fn header(row: Option<&Row>) -> Option<String> {
    row.map(|row| row.title.clone())
        .filter(|title| !title.is_empty())
}

/// The entries the filter shows, as indices into `entries`: those whose title holds the
/// trimmed filter, ignoring case; all of them for an empty filter.
pub fn shown(entries: &[Entry], filter: &str) -> Vec<usize> {
    let wanted = filter.trim().to_lowercase();
    entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.title.to_lowercase().contains(&wanted))
        .map(|(at, _)| at)
        .collect()
}

/// The run of `title` the filter matched, as byte offsets into `title`, for lighting it as the
/// list lights a row's matched letters: the first place the filter occurs, case aside. None
/// with no filter, or where folding the case moved the title's offsets.
pub fn matched(title: &str, filter: &str) -> Option<std::ops::Range<usize>> {
    let wanted = filter.trim().to_lowercase();
    let folded = title.to_lowercase();
    if wanted.is_empty() || folded.len() != title.len() {
        return None;
    }
    let at = folded.find(&wanted)?;
    let range = at..at + wanted.len();
    (title.is_char_boundary(range.start) && title.is_char_boundary(range.end)).then_some(range)
}

/// Whether the panel draws its filter field: with more than five entries, or once something
/// has been typed into it.
pub fn has_filter(count: usize, filter: &str) -> bool {
    count > 5 || !filter.is_empty()
}

/// The filter field's prompt.
pub const FILTER_PROMPT: &str = "Search for actions...";

/// What the panel says when it has nothing to show: a headline and a hint, or none.
pub fn empty(count: usize, filter: &str) -> Option<(String, Option<String>)> {
    if count > 0 {
        return None;
    }
    if filter.is_empty() {
        Some((
            "No actions".to_string(),
            Some("Nothing here can be done to this row.".to_string()),
        ))
    } else {
        Some((format!("No actions for {}", filter.trim()), None))
    }
}

/// The keycaps a shortcut is drawn as.
pub fn keycaps(shortcut: &Shortcut) -> Vec<String> {
    let mut caps: Vec<String> = shortcut
        .modifiers
        .iter()
        .map(|modifier| {
            match modifier {
                Modifier::Ctrl => "Ctrl",
                Modifier::Alt => "Alt",
                Modifier::Shift => "Shift",
            }
            .to_string()
        })
        .collect();
    caps.push(crate::launcher::footer::legend(&shortcut.key));
    caps
}

/// Whether `input` is `shortcut`: the same modifiers held, no others, and the same key.
pub fn matches(input: &KeyInput, shortcut: &Shortcut) -> bool {
    let wants = |one| shortcut.modifiers.contains(&one);
    if wants(Modifier::Ctrl) != (input.ctrl || input.meta)
        || wants(Modifier::Alt) != input.alt
        || wants(Modifier::Shift) != input.shift
    {
        return false;
    }
    let key = match shortcut.key.to_lowercase().as_str() {
        "return" => "enter".to_string(),
        "esc" => "escape".to_string(),
        "del" => "delete".to_string(),
        "space" => " ".to_string(),
        other => other.to_string(),
    };
    let pressed = if input.key == "Space" {
        " ".to_string()
    } else {
        input.key.to_lowercase()
    };
    key == pressed
}

/// The first entry whose shortcut `input` is, as an index into `entries`.
pub fn shortcut_for(input: &KeyInput, entries: &[Entry]) -> Option<usize> {
    entries.iter().position(|entry| {
        entry
            .shortcut
            .as_ref()
            .is_some_and(|shortcut| matches(input, shortcut))
    })
}

/// What a key does while the panel is open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PanelKey {
    /// The panel closes; the launcher stays.
    Close,
    /// The filter is emptied and the first entry selected.
    ClearFilter,
    /// The selection moves to this shown entry.
    Select(usize),
    /// The selected shown entry runs.
    Run(usize),
    /// Swallowed.
    Nothing,
    /// The filter takes the key: a character appended, or the last one taken off.
    Type(Option<String>),
}

/// What `input` does with `shown` entries showing, `selected` of them selected, `filter`
/// typed, and `opens` true when the key is the chord that opens the panel.
pub fn key(input: &KeyInput, opens: bool, selected: usize, shown: usize, filter: &str) -> PanelKey {
    if opens {
        return PanelKey::Close;
    }
    let count = shown.max(1);
    let plain = !input.ctrl && !input.alt && !input.meta;
    match input.key.as_str() {
        "Down" if plain => PanelKey::Select((selected + 1) % count),
        "Up" if plain => PanelKey::Select((selected + count - 1) % count),
        "Enter" if plain => PanelKey::Run(selected),
        "Escape" if filter.is_empty() => PanelKey::Close,
        "Escape" => PanelKey::ClearFilter,
        "Tab" if !input.ctrl && !input.alt => PanelKey::Nothing,
        "Backspace" if plain => PanelKey::Type(None),
        _ => match &input.produced {
            Some(text) if plain => PanelKey::Type(Some(text.clone())),
            _ => PanelKey::Nothing,
        },
    }
}

/// What the panel's actions were asked for: the row's mode, its id and its alias, so the same
/// row is asked once however often the list redraws.
pub fn asked_for(mode: &str, id: &str, alias: Option<&str>) -> String {
    format!("{mode}\0{id}\0{}", alias.unwrap_or_default())
}

/// The panel actions that transition the launcher into an inline interactive flow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelFlow {
    RenameFile,
    MoveFile,
    SetAlias,
    WindowLayout,
    BrowseFolder,
}

/// Which inline flow `action` opens inside the native launcher, if any.
pub fn inline_flow(action: &str) -> Option<PanelFlow> {
    Some(match action {
        "flashrail.file.rename" => PanelFlow::RenameFile,
        "flashrail.file.move" => PanelFlow::MoveFile,
        "flashrail.row.alias" => PanelFlow::SetAlias,
        "flashrail.window.layout" => PanelFlow::WindowLayout,
        "flashrail.folder.browse" => PanelFlow::BrowseFolder,
        _ => return None,
    })
}

/// The actions that leave the root for a view not yet drawn natively.
pub fn view_of(_action: &str) -> Option<&'static str> {
    None
}

/// The action that takes a row's alias away, after which the list is searched again.
pub const CLEAR_ALIAS: &str = "flashrail.row.alias.clear";

/// What the launcher does once `action` ran on `row` and answered: a switch's row reads every
/// switch on screen again, and taking an alias away searches again, since the row's name moved.
pub fn after_run(action: &str, row: &Row) -> Vec<Follow> {
    let mut follow = Vec::new();
    if row.toggle.is_some() {
        follow.push(Follow::RefreshSwitches);
    }
    if action == CLEAR_ALIAS {
        follow.push(Follow::SearchAgain);
    }
    follow
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The filter's letters are lit where the filter found them in an entry's title, case
    /// aside; nothing is lit with no filter.
    #[test]
    fn an_entrys_matched_letters_are_where_the_filter_found_them() {
        assert_eq!(matched("Copy Path", "pa"), Some(5..7));
        assert_eq!(matched("Copy Path", " COPY "), Some(0..4));
        assert_eq!(matched("Copy Path", ""), None);
        assert_eq!(matched("Copy Path", "zz"), None);
    }

    /// A switch's row reads its switches again after an action, and taking an alias away
    /// searches again; any other action is followed by nothing.
    #[test]
    fn what_follows_an_action_is_the_switches_read_again_or_a_search() {
        let plain = Row::default();
        let switch = Row {
            toggle: Some(true),
            ..Row::default()
        };
        assert_eq!(
            after_run("flashrail.copyPath", &plain),
            Vec::<Follow>::new()
        );
        assert_eq!(
            after_run("flashrail.copyPath", &switch),
            [Follow::RefreshSwitches]
        );
        assert_eq!(after_run(CLEAR_ALIAS, &plain), [Follow::SearchAgain]);
        assert_eq!(
            after_run(CLEAR_ALIAS, &switch),
            [Follow::RefreshSwitches, Follow::SearchAgain]
        );
    }

    fn input(key: &str) -> KeyInput {
        KeyInput {
            key: key.to_string(),
            chord: key.to_string(),
            produced: (key.chars().count() == 1).then(|| key.to_lowercase()),
            ..KeyInput::default()
        }
    }

    fn action(id: &str, title: &str, primary: bool, shortcut: Option<Shortcut>) -> ActionInfo {
        ActionInfo {
            id: id.to_string(),
            title: title.to_string(),
            icon: "Gear",
            primary,
            shortcut,
            destructive: false,
        }
    }

    fn ctrl(key: &str) -> Shortcut {
        Shortcut {
            modifiers: vec![Modifier::Ctrl],
            key: key.to_string(),
        }
    }

    /// The panel's header names the row it acts on (D217 b); with no row, or a row with no
    /// title, there is none.
    #[test]
    fn the_panels_header_is_its_rows_title() {
        let tab = Row {
            title: "Weekly report".into(),
            ..Row::default()
        };
        assert_eq!(header(Some(&tab)).as_deref(), Some("Weekly report"));
        assert_eq!(header(Some(&Row::default())), None);
        assert_eq!(header(None), None);
    }

    #[test]
    fn the_primary_entry_shows_enter_whatever_it_declared() {
        let found = entries(&[
            action("open", "Open", true, Some(ctrl("o"))),
            action("copy", "Copy Path", false, Some(ctrl("c"))),
        ]);
        assert_eq!(keycaps(found[0].shortcut.as_ref().unwrap()), vec!["Enter"]);
        assert_eq!(
            keycaps(found[1].shortcut.as_ref().unwrap()),
            vec!["Ctrl", "C"]
        );
    }

    #[test]
    fn the_filter_matches_titles_ignoring_case() {
        let found = entries(&[
            action("open", "Open", true, None),
            action("copy", "Copy Path", false, None),
            action("show", "Show in Explorer", false, None),
        ]);
        assert_eq!(shown(&found, " pa"), vec![1]);
        assert_eq!(shown(&found, ""), vec![0, 1, 2]);
        assert!(has_filter(6, ""));
        assert!(!has_filter(5, ""));
        assert!(has_filter(1, "x"));
        assert_eq!(
            empty(0, "zz"),
            Some(("No actions for zz".to_string(), None))
        );
        assert_eq!(empty(0, "").unwrap().0, "No actions");
        assert_eq!(empty(2, ""), None);
    }

    #[test]
    fn a_shortcut_wants_exactly_its_modifiers() {
        let mut pressed = input("C");
        pressed.ctrl = true;
        assert!(matches(&pressed, &ctrl("c")));
        pressed.shift = true;
        assert!(
            !matches(&pressed, &ctrl("c")),
            "a modifier held that is not wanted fails"
        );
        let found = entries(&[
            action("open", "Open", true, None),
            action("copy", "Copy Path", false, Some(ctrl("c"))),
        ]);
        pressed.shift = false;
        assert_eq!(shortcut_for(&pressed, &found), Some(1));
        assert_eq!(shortcut_for(&input("Enter"), &found), Some(0));
    }

    #[test]
    fn the_panels_keys_move_run_clear_close_and_type() {
        assert_eq!(key(&input("Down"), false, 2, 3, ""), PanelKey::Select(0));
        assert_eq!(key(&input("Up"), false, 0, 3, ""), PanelKey::Select(2));
        assert_eq!(key(&input("Enter"), false, 1, 3, ""), PanelKey::Run(1));
        assert_eq!(
            key(&input("Escape"), false, 1, 3, "co"),
            PanelKey::ClearFilter
        );
        assert_eq!(key(&input("Escape"), false, 1, 3, ""), PanelKey::Close);
        assert_eq!(key(&input("K"), true, 1, 3, ""), PanelKey::Close);
        assert_eq!(key(&input("Tab"), false, 1, 3, ""), PanelKey::Nothing);
        assert_eq!(
            key(&input("?"), false, 0, 3, ""),
            PanelKey::Type(Some("?".into()))
        );
        assert_eq!(
            key(&input("Backspace"), false, 0, 3, "a"),
            PanelKey::Type(None)
        );
    }

    #[test]
    fn a_row_is_asked_for_once_by_its_mode_id_and_alias() {
        assert_ne!(
            asked_for("app", "a", None),
            asked_for("app", "a", Some("x"))
        );
        assert_eq!(view_of("flashrail.file.rename"), None);
        assert_eq!(view_of("flashrail.file.move"), None);
        assert_eq!(view_of("flashrail.row.alias"), None);
        assert_eq!(view_of("flashrail.window.layout"), None);
        assert_eq!(view_of("flashrail.copyPath"), None);
        assert_eq!(inline_flow("flashrail.file.rename"), Some(PanelFlow::RenameFile));
        assert_eq!(inline_flow("flashrail.file.move"), Some(PanelFlow::MoveFile));
        assert_eq!(inline_flow("flashrail.row.alias"), Some(PanelFlow::SetAlias));
        assert_eq!(inline_flow("flashrail.window.layout"), Some(PanelFlow::WindowLayout));
        assert_eq!(inline_flow("flashrail.copyPath"), None);
    }
}
