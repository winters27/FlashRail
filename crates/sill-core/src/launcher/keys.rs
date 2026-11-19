//! What a key pressed in the launcher means, before anything else sees it.
//!
//! The presenter turns each keystroke into a [`KeyInput`] and asks [`route`],
//! which walks [`TABLE`] in v0.4.8's dispatch order and answers with one
//! [`Outcome`]: handled, with what to do; stopped, so the key does nothing; or
//! passed on to the search field. No other launcher code decides what a key
//! does.
//!
//! The rows are the ones the launcher has something to act on. The rows of the
//! views drawn later (the approval card, the Sill menu, the action panel, the
//! undo offer, Tab, the key sheet and the modes) join the table with them.

use std::collections::BTreeMap;

use crate::navigation::Move;

/// One keystroke, as the launcher's key handler saw it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeyInput {
    /// The chord, as `chord` builds it: `Ctrl+Alt+Shift+Super+Key`.
    pub chord: String,
    /// The key alone, as `chord` names it: `Enter`, `Down`, `F5`, `A`, `,`.
    pub key: String,
    /// The one character this key types, when it types one and no Ctrl, Alt
    /// or Super is held.
    pub produced: Option<String>,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
    /// Part of a composition that has not finished: it belongs to the IME.
    pub composing: bool,
    /// A dead key, waiting for the next to make one character.
    pub dead: bool,
}

/// What the launcher looks like to the key handler at this keystroke.
#[derive(Clone, Copy, Debug)]
pub struct KeyState<'a> {
    /// The navigation chords, as `navigation::chords` builds them.
    pub navigation: &'a BTreeMap<String, Move>,
    /// Sill's own global hotkeys, as their accelerators are written.
    pub hotkeys: &'a [String],
    /// Whether the search field has text in it.
    pub has_query: bool,
    /// Whether the search field has the keyboard.
    pub field_focused: bool,
    /// Whether Ctrl and a digit pick a row (`navigation.numeric`).
    pub numeric: bool,
}

/// What a handled key does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyAction {
    /// Run Sill's global hotkey with this accelerator.
    PressHotkey(String),
    /// Type this into the field, which takes the keyboard.
    Insert(String),
    /// Open Sill's settings.
    OpenSettings,
    /// Select the row at this index and open it.
    Jump(usize),
    /// A movement of the navigation map.
    Move(Move),
}

/// What the launcher does with a keystroke.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Swallowed, and this is done.
    Handled(KeyAction),
    /// Swallowed, and nothing is done.
    Stopped,
    /// Left to the search field and to Windows.
    Pass,
}

/// A row's answer: `Some` ends the walk.
type Rule = fn(&KeyInput, &KeyState, &mut Walk) -> Option<Outcome>;

/// What the walk carries from one row to the next.
#[derive(Default)]
pub struct Walk {
    /// An earlier row cancelled the key without acting on it.
    prevented: bool,
}

/// One row: its name, the line of v0.4.8 it stands for, and its rule.
pub struct Row {
    pub name: &'static str,
    pub source: &'static str,
    pub rule: Rule,
}

/// The rows, in the order v0.4.8 dispatched a keydown.
pub const TABLE: &[Row] = &[
    Row {
        name: "composition",
        source: "+page.svelte:3967",
        rule: |input, _, _| (input.composing || input.dead).then_some(Outcome::Pass),
    },
    Row {
        name: "sill hotkey chord",
        source: "quiet.ts:124-132",
        rule: |input, state, _| {
            state
                .hotkeys
                .iter()
                .find(|one| same_chord(one, &input.chord))
                .map(|one| Outcome::Handled(KeyAction::PressHotkey(one.clone())))
        },
    },
    Row {
        name: "browser keys",
        source: "quiet.ts:49-80",
        rule: |input, _, walk| {
            if is_browser_key(input) {
                walk.prevented = true;
            }
            None
        },
    },
    Row {
        name: "typing into an unfocused field",
        source: "+page.svelte:4001-4036",
        rule: |input, state, _| {
            let text = input.produced.as_ref()?;
            (!state.field_focused && is_typing(input))
                .then(|| Outcome::Handled(KeyAction::Insert(text.clone())))
        },
    },
    Row {
        name: "settings",
        source: "+page.svelte:4040-4044",
        rule: |input, _, _| {
            (input.key == "," && (input.ctrl || input.meta))
                .then_some(Outcome::Handled(KeyAction::OpenSettings))
        },
    },
    Row {
        name: "numeric",
        source: "+page.svelte:4317-4329",
        rule: |input, state, _| {
            if !state.numeric || !(input.ctrl || input.meta) {
                return None;
            }
            let digit = input
                .key
                .parse::<usize>()
                .ok()
                .filter(|d| (1..=9).contains(d))?;
            Some(Outcome::Handled(KeyAction::Jump(digit - 1)))
        },
    },
    Row {
        name: "the field owns the key",
        source: "+page.svelte:4378",
        rule: |input, state, _| {
            let plain = !input.ctrl && !input.alt && !input.meta;
            (plain && state.has_query && matches!(input.key.as_str(), "Home" | "End"))
                .then_some(Outcome::Pass)
        },
    },
    Row {
        name: "chord map",
        source: "+page.svelte:4382-4386",
        rule: |input, state, _| {
            state
                .navigation
                .get(&input.chord)
                .map(|movement| Outcome::Handled(KeyAction::Move(*movement)))
        },
    },
];

/// What `input` does in `state`: the first row with an answer, else a key an
/// earlier row cancelled is stopped and any other key passes.
pub fn route(input: &KeyInput, state: &KeyState) -> Outcome {
    // A lone modifier is not a key anything acts on.
    if input.key.is_empty() {
        return Outcome::Pass;
    }
    let mut walk = Walk::default();
    for row in TABLE {
        if let Some(outcome) = (row.rule)(input, state, &mut walk) {
            return outcome;
        }
    }
    if walk.prevented {
        Outcome::Stopped
    } else {
        Outcome::Pass
    }
}

/// Whether the key types a character: one character, and no Ctrl, Alt or
/// Super held. Space counts.
pub fn is_typing(input: &KeyInput) -> bool {
    !input.ctrl
        && !input.alt
        && !input.meta
        && input
            .produced
            .as_ref()
            .is_some_and(|text| text.chars().count() == 1)
}

/// The keys a browser would act on, which the launcher never passes on.
fn is_browser_key(input: &KeyInput) -> bool {
    match input.key.as_str() {
        "F12" | "F5" | "F3" | "F7" | "F11" | "ContextMenu" => true,
        "F10" => input.shift,
        "Left" | "Right" => input.alt && !input.ctrl && !input.shift && !input.meta,
        key if input.ctrl && !input.alt && !input.meta => {
            if input.shift {
                matches!(key, "I" | "J" | "C")
            } else {
                matches!(
                    key,
                    "R" | "P" | "F" | "G" | "U" | "S" | "O" | "+" | "-" | "=" | "0"
                )
            }
        }
        _ => false,
    }
}

/// Whether two chords name the same keys, whatever their letters' case.
fn same_chord(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// The key's name as chords spell it, from GPUI's name for it: arrows are
/// `Up`, `Down`, `Left`, `Right`, a single character is upper case, and the
/// other named keys are spelled as a browser spells them.
pub fn key_name(gpui_key: &str) -> String {
    let mut chars = gpui_key.chars();
    if let (Some(only), None) = (chars.next(), chars.next()) {
        return only.to_uppercase().collect();
    }
    match gpui_key {
        "up" => "Up".into(),
        "down" => "Down".into(),
        "left" => "Left".into(),
        "right" => "Right".into(),
        "enter" => "Enter".into(),
        "escape" => "Escape".into(),
        "space" => "Space".into(),
        "tab" => "Tab".into(),
        "home" => "Home".into(),
        "end" => "End".into(),
        "pageup" => "PageUp".into(),
        "pagedown" => "PageDown".into(),
        "backspace" => "Backspace".into(),
        "delete" => "Delete".into(),
        "insert" => "Insert".into(),
        "menu" => "ContextMenu".into(),
        other if other.starts_with('f') && other[1..].parse::<u8>().is_ok() => other.to_uppercase(),
        other => other.to_string(),
    }
}

/// The chord for `key` (as [`key_name`] spells it) with these modifiers held.
pub fn chord(key: &str, ctrl: bool, alt: bool, shift: bool, meta: bool) -> String {
    let mut parts: Vec<&str> = Vec::new();
    if ctrl {
        parts.push("Ctrl");
    }
    if alt {
        parts.push("Alt");
    }
    if shift {
        parts.push("Shift");
    }
    if meta {
        parts.push("Super");
    }
    parts.push(key);
    parts.join("+")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(
        gpui_key: &str,
        ctrl: bool,
        alt: bool,
        shift: bool,
        produced: Option<&str>,
    ) -> KeyInput {
        let key = key_name(gpui_key);
        KeyInput {
            chord: chord(&key, ctrl, alt, shift, false),
            key,
            produced: produced.map(str::to_string),
            ctrl,
            alt,
            shift,
            ..KeyInput::default()
        }
    }

    fn state<'a>(navigation: &'a BTreeMap<String, Move>, hotkeys: &'a [String]) -> KeyState<'a> {
        KeyState {
            navigation,
            hotkeys,
            has_query: false,
            field_focused: true,
            numeric: false,
        }
    }

    fn standard() -> BTreeMap<String, Move> {
        crate::navigation::chords(&crate::navigation::Navigation::default())
    }

    #[test]
    fn the_arrows_enter_and_escape_move_open_and_go_back() {
        let map = standard();
        let s = state(&map, &[]);
        assert_eq!(
            route(&input("down", false, false, false, None), &s),
            Outcome::Handled(KeyAction::Move(Move::Next))
        );
        assert_eq!(
            route(&input("up", false, false, false, None), &s),
            Outcome::Handled(KeyAction::Move(Move::Previous))
        );
        assert_eq!(
            route(&input("enter", false, false, false, None), &s),
            Outcome::Handled(KeyAction::Move(Move::Open))
        );
        assert_eq!(
            route(&input("escape", false, false, false, None), &s),
            Outcome::Handled(KeyAction::Move(Move::Back))
        );
    }

    #[test]
    fn a_character_typed_into_the_focused_field_is_the_fields() {
        let map = standard();
        let s = state(&map, &[]);
        assert_eq!(
            route(&input("a", false, false, false, Some("a")), &s),
            Outcome::Pass
        );
        assert_eq!(
            route(&input("space", false, false, false, Some(" ")), &s),
            Outcome::Pass
        );
        assert_eq!(
            route(&input("left", false, false, false, None), &s),
            Outcome::Pass
        );
    }

    #[test]
    fn a_character_typed_while_the_field_has_let_go_goes_into_it() {
        let map = standard();
        let mut s = state(&map, &[]);
        s.field_focused = false;
        assert_eq!(
            route(&input("a", false, false, true, Some("A")), &s),
            Outcome::Handled(KeyAction::Insert("A".into()))
        );
        assert_eq!(
            route(&input("a", true, false, false, None), &s),
            Outcome::Pass,
            "a chord is not typing"
        );
    }

    #[test]
    fn home_and_end_are_the_carets_once_there_is_text_and_the_rows_before() {
        let map = standard();
        let mut s = state(&map, &[]);
        assert_eq!(
            route(&input("home", false, false, false, None), &s),
            Outcome::Handled(KeyAction::Move(Move::First))
        );
        s.has_query = true;
        assert_eq!(
            route(&input("home", false, false, false, None), &s),
            Outcome::Pass
        );
        assert_eq!(
            route(&input("end", false, false, false, None), &s),
            Outcome::Pass
        );
    }

    #[test]
    fn a_browser_key_does_nothing() {
        let map = standard();
        let s = state(&map, &[]);
        for (key, ctrl, alt, shift) in [
            ("f5", false, false, false),
            ("f", true, false, false),
            ("i", true, false, true),
            ("left", false, true, false),
            ("f10", false, false, true),
        ] {
            assert_eq!(
                route(&input(key, ctrl, alt, shift, None), &s),
                Outcome::Stopped,
                "{key}"
            );
        }
        assert_eq!(
            route(&input("f", true, false, true, None), &s),
            Outcome::Pass,
            "Ctrl+Shift+F is not one"
        );
    }

    #[test]
    fn a_sill_hotkey_pressed_in_the_launcher_runs_it() {
        let map = standard();
        let hotkeys = ["alt+space".to_string()];
        let s = state(&map, &hotkeys);
        assert_eq!(
            route(&input("space", false, true, false, None), &s),
            Outcome::Handled(KeyAction::PressHotkey("alt+space".into()))
        );
    }

    #[test]
    fn ctrl_comma_opens_the_settings_and_ctrl_digits_pick_a_row_when_asked_to() {
        let map = standard();
        let mut s = state(&map, &[]);
        assert_eq!(
            route(&input(",", true, false, false, None), &s),
            Outcome::Handled(KeyAction::OpenSettings)
        );
        assert_eq!(
            route(&input("3", true, false, false, None), &s),
            Outcome::Pass
        );
        s.numeric = true;
        assert_eq!(
            route(&input("3", true, false, false, None), &s),
            Outcome::Handled(KeyAction::Jump(2))
        );
        assert_eq!(
            route(&input("0", true, false, false, None), &s),
            Outcome::Stopped,
            "Ctrl+0 is a browser key"
        );
    }

    #[test]
    fn a_composition_and_a_lone_modifier_always_pass() {
        let map = standard();
        let s = state(&map, &[]);
        let mut composing = input("enter", false, false, false, None);
        composing.composing = true;
        assert_eq!(route(&composing, &s), Outcome::Pass);
        assert_eq!(route(&KeyInput::default(), &s), Outcome::Pass);
    }

    #[test]
    fn chords_are_spelled_as_the_navigation_map_spells_them() {
        assert_eq!(
            chord(&key_name("down"), false, true, false, false),
            "Alt+Down"
        );
        assert_eq!(
            chord(&key_name("g"), true, false, true, false),
            "Ctrl+Shift+G"
        );
        assert_eq!(key_name("pagedown"), "PageDown");
        assert_eq!(key_name("f12"), "F12");
        assert_eq!(key_name(","), ",");
    }
}
