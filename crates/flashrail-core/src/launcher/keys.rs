//! What a key pressed in the launcher means, before anything else sees it.
//!
//! The presenter turns each keystroke into a [`KeyInput`] and asks [`route`],
//! which walks [`TABLE`] in v0.4.8's dispatch order and answers with one
//! [`Outcome`]: handled, with what to do; stopped, so the key does nothing; or
//! passed on to the search field. No other launcher code decides what a key
//! does.
//!
//! The rows are the ones the launcher has something to act on. The rows of the
//! views drawn later (the approval card, the Flashrail menu, the action panel, the
//! undo offer, Tab, the key sheet and the modes) join the table with them.

use std::collections::BTreeMap;

use crate::navigation::Move;

/// One keystroke as Windows and GPUI gave it, before the brain reads it: what [`adapt`] is
/// built from, and what the real-window suite's `record_keystrokes` captures into the fixtures.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RawKey {
    /// The virtual key and scan code of the key's own message; 0 when there was none.
    pub vk: u16,
    pub scan: u32,
    /// The modifiers Windows held for the key (its keyboard state), not GPUI's, which drops
    /// Shift once it has made a shifted character of an OEM key.
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub meta: bool,
    pub caps: bool,
    /// The right Alt held with the left Ctrl: AltGr.
    pub altgr: bool,
    /// `ToUnicodeEx` with flags 0x4 on the window thread's layout, Ctrl and Alt taken out unless
    /// AltGr: its count (negative for a dead key) and its text.
    pub unicode_count: i32,
    pub unicode: String,
    /// The same, with Shift taken out as well: the key's own character, for a navigation chord
    /// written with it (`Alt+Shift+,`). Empty in a fixture taken before it was read.
    #[serde(default)]
    pub base: String,
    /// GPUI's keystroke: its key, its character, whether the key is held down, and whether it
    /// prefers character input (a composition's keys).
    pub gpui_key: String,
    pub gpui_key_char: Option<String>,
    pub held: bool,
    pub composing: bool,
}

/// The keystroke the table reads, from what Windows and GPUI gave: the key and the chord as
/// v0.4.8's page built them from the DOM (`acceleratorFrom`: the modifiers held, then the key
/// the layout makes with Shift, Caps Lock and AltGr applied, upper-cased when it is one
/// character, else the named key).
pub fn adapt(raw: &RawKey) -> KeyInput {
    let modifier = matches!(
        raw.gpui_key.as_str(),
        "control" | "alt" | "shift" | "platform" | "function" | "fn"
    );
    let dead = raw.unicode_count < 0;
    let typed = raw.unicode_count > 0
        && raw.unicode.chars().count() == 1
        && !raw.unicode.chars().any(char::is_control);
    let dom_key = if dead {
        "Dead".to_string()
    } else if typed {
        raw.unicode.clone()
    } else {
        String::new()
    };
    let key = if modifier {
        String::new()
    } else if typed && dom_key != " " {
        dom_key.to_uppercase()
    } else {
        key_name(&raw.gpui_key)
    };
    // A key that makes one character types it, though its name upper-cases to two (the sharp
    // s's is "SS", as the DOM's was); a dead key types nothing until the key after it.
    let types = typed || key.chars().count() == 1 || raw.gpui_key == "space";
    let produced = if types && !dead && !raw.ctrl && !raw.alt && !raw.meta {
        raw.gpui_key_char.clone()
    } else {
        None
    };
    // Shift on one of the layout's punctuation keys (the OEM virtual keys) makes another
    // character; a navigation chord names the key by its own.
    let punctuation = matches!(raw.vk, 0xBA..=0xC0 | 0xDB..=0xDF | 0xE2);
    let base_chord = (raw.shift && punctuation && !dead)
        .then(|| raw.base.clone())
        .filter(|base| {
            base.chars().count() == 1 && !base.chars().any(char::is_control) && *base != raw.unicode
        })
        .map(|base| chord(&base.to_uppercase(), raw.ctrl, raw.alt, raw.shift, raw.meta));
    KeyInput {
        chord: chord(&key, raw.ctrl, raw.alt, raw.shift, raw.meta),
        base_chord,
        key,
        produced,
        ctrl: raw.ctrl,
        alt: raw.alt,
        shift: raw.shift,
        meta: raw.meta,
        composing: raw.composing,
        dead,
        repeat: raw.held,
        dom_key,
    }
}

/// The hash a keystroke fixture records of `vendor/gpui.json` (FNV-1a, 64 bits, as hex): a
/// fixture taken with another GPUI no longer says what this one gives.
pub fn fixture_hash(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// One keystroke, as the launcher's key handler saw it.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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
    /// The key is held down and this is its repeat.
    pub repeat: bool,
    /// The key as the DOM named it: the character the layout makes with Shift, Caps Lock and
    /// AltGr, `Dead` for a dead key, or empty for a named key.
    pub dom_key: String,
    /// With Shift held on a punctuation key, the chord written with the key's own character
    /// (`Alt+Shift+,` where [`Self::chord`] is `Alt+Shift+<`): what a navigation preset writes.
    #[serde(default)]
    pub base_chord: Option<String>,
}

/// What the launcher looks like to the key handler at this keystroke.
#[derive(Clone, Copy, Debug)]
pub struct KeyState<'a> {
    /// The navigation chords, as `navigation::chords` builds them.
    pub navigation: &'a BTreeMap<String, Move>,
    /// Flashrail's own global hotkeys, as their accelerators are written.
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
    /// Run Flashrail's global hotkey with this accelerator.
    PressHotkey(String),
    /// Type this into the field, which takes the keyboard.
    Insert(String),
    /// Open Flashrail's settings.
    OpenSettings,
    /// Tab: finish the path typed, or ask the model what was typed ([`tab_does`]).
    Tab,
    /// `?` on an empty field: the keyboard reference.
    KeySheet,
    /// Select the row at this index and open it.
    Jump(usize),
    /// Back with text in the field: the field emptied, and the launcher stays (D217 a).
    Clear,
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
        name: "flashrail hotkey chord",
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
        // quiet.ts cancels Alt+Left and Alt+Right with Shift too; with Shift they are left to
        // gpui-base, which selects the text by word (`shift-alt-left`), as PLAN's key list keeps.
        source: "quiet.ts:49-80, Alt with Shift and an arrow left to gpui-base (D109)",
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
        name: "tab",
        // Swallowed whatever it asks: left alone it is the focus key, and the only other thing
        // to focus is outside the window.
        source: "+page.svelte:4141-4168",
        rule: |input, _, _| {
            (input.key == "Tab" && !input.ctrl && !input.alt)
                .then_some(Outcome::Handled(KeyAction::Tab))
        },
    },
    Row {
        name: "the key sheet",
        source: "+page.svelte:4185-4190, typing.ts:104-109",
        rule: |input, state, _| {
            (input.key == "?" && !input.ctrl && !input.meta && !input.alt && !state.has_query)
                .then_some(Outcome::Handled(KeyAction::KeySheet))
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
        // v0.4.8 built the chord from the shifted character only, so a preset's
        // `Alt+Shift+,` never matched; the key's own character is tried after it. Back with
        // text typed empties the field and a second Back hides, as Raycast's Escape does
        // (D217 a, superseding R64).
        source: "+page.svelte:4382-4386, fixed for Shift with punctuation; Back clears first",
        rule: |input, state, _| {
            state
                .navigation
                .get(&input.chord)
                .or_else(|| {
                    input
                        .base_chord
                        .as_ref()
                        .and_then(|base| state.navigation.get(base))
                })
                .map(|movement| match movement {
                    Move::Back if state.has_query => Outcome::Handled(KeyAction::Clear),
                    movement => Outcome::Handled(KeyAction::Move(*movement)),
                })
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

/// What Tab does with the field's text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TabDoes {
    /// Nothing typed: Quick AI with an empty prompt, or the AI settings while nobody is set up
    /// to answer (SECTION-CE 4.7, the Tab key always offered).
    QuickAi,
    /// A path: finish it, as every shell and address bar does.
    Complete(String),
    /// Anything else: ask the model.
    Ask(String),
}

/// What Tab does with `query` in the field, trimmed: a path finishes itself, anything else is a
/// question for the model, and nothing typed opens Quick AI.
pub fn tab_does(query: &str) -> TabDoes {
    let typed = query.trim();
    if typed.is_empty() {
        TabDoes::QuickAi
    } else if crate::launcher::elsewhere::is_path(typed) {
        TabDoes::Complete(typed.to_string())
    } else {
        TabDoes::Ask(typed.to_string())
    }
}

/// Where a key goes once the Flashrail menu has passed it on, in v0.4.8's order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    /// The open action panel takes it.
    Panel,
    /// Ctrl+Z takes back the last action.
    Undo,
    /// The selected row's action with this chord runs: the panel entry at the index.
    Action(usize),
    /// What [`route`] answered.
    Outcome,
}

/// Where a key routed to `outcome` goes (v0.4.8's launcher steps 5, 6 and 11): the open
/// action panel takes every key but Flashrail's hotkeys, the settings chord and the keys a browser
/// would act on; then Ctrl+Z, while an undo is offered for what the field holds; then an
/// action's own chord (`chord`, the entry `panel::shortcut_for` found), when the key types
/// nothing and no text is selected, before the navigation chords and even for a key a browser
/// would act on, as the page's handler still saw a key the layout had cancelled.
pub fn precedence(
    outcome: &Outcome,
    input: &KeyInput,
    panel_open: bool,
    undo_offered: bool,
    text_selected: bool,
    chord: Option<usize>,
) -> Route {
    let before_the_panel = matches!(
        outcome,
        Outcome::Stopped
            | Outcome::Handled(KeyAction::PressHotkey(_))
            | Outcome::Handled(KeyAction::OpenSettings)
    );
    if panel_open && !before_the_panel {
        return Route::Panel;
    }
    if (input.ctrl || input.meta) && !input.alt && input.key == "Z" && undo_offered {
        return Route::Undo;
    }
    let late = matches!(
        outcome,
        Outcome::Pass | Outcome::Stopped | Outcome::Handled(KeyAction::Move(_))
    );
    if late && !is_typing(input) && !input.composing && !text_selected {
        if let Some(at) = chord {
            return Route::Action(at);
        }
    }
    Route::Outcome
}

/// Whether a key belongs to the IME rather than to the launcher, as the DOM's `isComposing`
/// said for v0.4.8: a composition is still marked in the focused field when the key arrives,
/// or one ended while the message loop was taking this key's own message, so the IME
/// committed on this key and the key reached the launcher only after the commit (an IME's
/// commit Enter can).
///
/// `ended.step` and `step` count the UI thread's message loop in steps, two per message: a
/// retrieval is one step before the handling of the message it retrieved, and the end of one
/// message's handling is two steps before the next message's handling. A composition ended
/// while any message was handled (a candidate clicked with the mouse, the key before) is never
/// one step before a later key's handling, and one ended in an earlier retrieval is three or
/// more steps back, so only the step just before the key's own counts.
///
/// A retrieval can also wait: a commit sent from another thread or process (a candidate window
/// drawn out of process) while the loop waits for a message that does not exist yet is one step
/// before the next key too. So the commit must also have happened at or after the tick the key
/// was queued at: `ended.tick` is the tick at the commit and `key_time` the key message's own
/// `time`, both on the system's tick clock, compared across its wrap. The UI thread running late
/// changes neither: a key queued after the commit is always later than it.
pub fn belongs_to_ime(marked: bool, ended: Option<Ended>, step: u64, key_time: u32) -> bool {
    marked
        || ended.is_some_and(|ended| {
            ended.step + 1 == step && ended.tick.wrapping_sub(key_time) as i32 >= 0
        })
}

/// When a composition ended: the UI thread's message loop's step, and the system's tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ended {
    pub step: u64,
    pub tick: u32,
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

/// Whether two chords name the same keys, normalizing `Win`/`Super` and case.
fn same_chord(a: &str, b: &str) -> bool {
    let norm = |s: &str| {
        s.split('+')
            .map(|p| match p.trim().to_ascii_lowercase().as_str() {
                "win" | "meta" | "cmd" | "command" => "super".to_string(),
                "control" => "ctrl".to_string(),
                "option" | "opt" => "alt".to_string(),
                "esc" => "escape".to_string(),
                "prtsc" | "print screen" => "printscreen".to_string(),
                other => other.to_string(),
            })
            .collect::<Vec<_>>()
            .join("+")
    };
    norm(a) == norm(b)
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

    /// The key the Windows-key tap sends at its first down (`0xFF`, which types nothing) reaches
    /// the launcher when it is in front: GPUI has no name for it, and it does nothing, with the
    /// Windows key held (as it is when the mask arrives) or not, the field empty or not.
    #[test]
    fn the_blank_key_does_nothing_in_the_launcher() {
        let map = standard();
        let hotkeys = ["Alt+Space".to_string()];
        for (meta, has_query) in [(true, false), (false, false), (true, true)] {
            let blank = adapt(&RawKey {
                vk: 0xFF,
                meta,
                ..RawKey::default()
            });
            assert_eq!(blank.produced, None, "the blank key typed something");
            let s = KeyState {
                has_query,
                ..state(&map, &hotkeys)
            };
            assert_eq!(route(&blank, &s), Outcome::Pass, "meta {meta}, query {has_query}");
        }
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

    /// **Escape with text typed empties the field, and only an empty field's hides** (D217 a):
    /// whatever chord a preset gives Back (the Emacs preset's Ctrl+G too).
    #[test]
    fn back_with_text_typed_clears_the_field_and_back_on_an_empty_one_hides() {
        let map = standard();
        let mut s = state(&map, &[]);
        s.has_query = true;
        let escape = input("escape", false, false, false, None);
        assert_eq!(route(&escape, &s), Outcome::Handled(KeyAction::Clear));
        s.has_query = false;
        assert_eq!(
            route(&escape, &s),
            Outcome::Handled(KeyAction::Move(Move::Back))
        );
        let emacs = crate::navigation::chords(&crate::navigation::Navigation {
            preset: crate::navigation::Preset::Emacs,
            ..Default::default()
        });
        let mut e = state(&emacs, &[]);
        e.has_query = true;
        assert_eq!(
            route(&input("g", true, false, false, None), &e),
            Outcome::Handled(KeyAction::Clear)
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
    fn a_flashrail_hotkey_pressed_in_the_launcher_runs_it() {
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

    /// v0.4.8's steps 5, 6 and 11 in their order: the open panel before Ctrl+Z, Ctrl+Z before
    /// an action's chord, the chord before the navigation chords; Flashrail's hotkeys, the settings
    /// chord and a browser's keys before the panel.
    #[test]
    fn the_panel_then_undo_then_an_actions_chord_come_before_the_key_table() {
        let down = Outcome::Handled(KeyAction::Move(Move::Next));
        let arrow = input("down", false, false, false, None);
        let undo = input("z", true, false, false, None);
        let copy = input("c", true, false, true, None);
        let letter = input("a", false, false, false, Some("a"));
        assert_eq!(
            precedence(&down, &arrow, true, true, false, Some(1)),
            Route::Panel
        );
        assert_eq!(
            precedence(&Outcome::Pass, &undo, true, true, false, None),
            Route::Panel,
            "the panel takes Ctrl+Z while it is open"
        );
        for first in [
            Outcome::Stopped,
            Outcome::Handled(KeyAction::PressHotkey("Alt+Space".into())),
            Outcome::Handled(KeyAction::OpenSettings),
        ] {
            assert_eq!(
                precedence(&first, &arrow, true, false, false, None),
                Route::Outcome,
                "{first:?} comes before the panel"
            );
        }
        assert_eq!(
            precedence(&Outcome::Pass, &undo, false, true, false, Some(0)),
            Route::Undo,
            "Ctrl+Z before an action with that chord"
        );
        assert_eq!(
            precedence(&Outcome::Pass, &undo, false, false, false, None),
            Route::Outcome,
            "no undo offered: Ctrl+Z is the field's"
        );
        assert_eq!(
            precedence(&down, &copy, false, false, false, Some(2)),
            Route::Action(2),
            "an action's chord before the navigation chords"
        );
        assert_eq!(
            precedence(&Outcome::Stopped, &copy, false, false, false, Some(2)),
            Route::Action(2),
            "a browser's key still reaches an action's chord"
        );
        assert_eq!(
            precedence(&Outcome::Pass, &copy, false, false, true, Some(2)),
            Route::Outcome,
            "text selected: the chord is the field's"
        );
        assert_eq!(
            precedence(&Outcome::Pass, &letter, false, false, false, Some(0)),
            Route::Outcome,
            "a key that types is never an action's chord"
        );
    }

    /// The IME's own keys: one while text is marked, and the key whose own message's retrieval
    /// ended the composition; never a key after a composition ended while a message was
    /// handled, nor one taken in a later retrieval.
    #[test]
    fn a_key_belongs_to_the_ime_while_marked_or_when_its_own_retrieval_ended_the_composition() {
        // The key was queued at tick 5000.
        let at = |step: u64, tick: u32| Some(Ended { step, tick });
        assert!(
            belongs_to_ime(true, None, 41, 5000),
            "marked text at the key"
        );
        assert!(!belongs_to_ime(false, None, 41, 5000), "nothing composed");
        assert!(
            belongs_to_ime(false, at(40, 5016), 41, 5000),
            "ended while this key's message was taken: the commit was handled first"
        );
        assert!(
            belongs_to_ime(false, at(40, 5000), 41, 5000),
            "ended in the tick the key was queued at, while it was taken"
        );
        assert!(
            !belongs_to_ime(false, at(39, 5016), 41, 5000),
            "ended while the message just before was handled (a candidate clicked with the \
             mouse): the very next key is the person's"
        );
        assert!(
            !belongs_to_ime(false, at(38, 5016), 41, 5000),
            "ended in an earlier retrieval, a message handled since"
        );
        assert!(
            !belongs_to_ime(false, at(41, 5016), 41, 5000),
            "ended as this key was handled: read at the key itself, not a commit before it"
        );
        assert!(
            !belongs_to_ime(false, at(40, 4984), 41, 5000),
            "ended while the loop waited, before the key existed (a commit sent from another \
             process): the key is the person's"
        );
        assert!(
            belongs_to_ime(false, at(40, 8), 41, u32::MAX - 8),
            "across the tick's wrap"
        );
        assert!(
            !belongs_to_ime(false, at(40, u32::MAX - 8), 41, 8),
            "before the key, across the tick's wrap"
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

    /// Tab with no Ctrl and no Alt is always the launcher's (Shift too); `?` on a field that is
    /// exactly empty is the key sheet's, and types itself after anything, a space included.
    #[test]
    fn tab_and_a_question_mark_on_an_empty_field_are_the_launchers() {
        let map = standard();
        let mut s = state(&map, &[]);
        for shift in [false, true] {
            assert_eq!(
                route(&input("tab", false, false, shift, None), &s),
                Outcome::Handled(KeyAction::Tab)
            );
        }
        assert_ne!(
            route(&input("tab", true, false, false, None), &s),
            Outcome::Handled(KeyAction::Tab)
        );
        assert_ne!(
            route(&input("tab", false, true, false, None), &s),
            Outcome::Handled(KeyAction::Tab)
        );
        let question = input("?", false, false, true, Some("?"));
        assert_eq!(route(&question, &s), Outcome::Handled(KeyAction::KeySheet));
        s.has_query = true;
        assert_eq!(route(&question, &s), Outcome::Pass, "typed after text");
        s.has_query = false;
        assert_ne!(
            route(&input("?", true, false, true, None), &s),
            Outcome::Handled(KeyAction::KeySheet)
        );
        s.field_focused = false;
        assert_eq!(
            route(&question, &s),
            Outcome::Handled(KeyAction::Insert("?".into())),
            "an unfocused field takes what is typed first"
        );
    }

    /// The Emacs preset's First and Last, `Alt+Shift+,` and `Alt+Shift+.`, reach their moves on
    /// the US layout, where the key with Shift makes `<` and `>`: the chord as v0.4.8 built it
    /// stays `Alt+Shift+<` (a hotkey recorded that way still matches), and the key's own
    /// character is tried after it. A letter or a digit has no second chord.
    #[test]
    fn the_emacs_first_and_last_reach_their_moves_with_shift_on_punctuation() {
        let emacs = crate::navigation::chords(&crate::navigation::Navigation {
            preset: crate::navigation::Preset::Emacs,
            ..Default::default()
        });
        let s = state(&emacs, &[]);
        let pressed = |vk: u16, shifted: &str, base: &str| {
            adapt(&RawKey {
                vk,
                shift: true,
                alt: true,
                unicode_count: 1,
                unicode: shifted.to_string(),
                base: base.to_string(),
                gpui_key: base.to_string(),
                ..RawKey::default()
            })
        };
        let first = pressed(0xBC, "<", ",");
        assert_eq!(first.chord, "Alt+Shift+<");
        assert_eq!(first.base_chord.as_deref(), Some("Alt+Shift+,"));
        assert_eq!(
            route(&first, &s),
            Outcome::Handled(KeyAction::Move(Move::First))
        );
        let last = pressed(0xBE, ">", ".");
        assert_eq!(
            route(&last, &s),
            Outcome::Handled(KeyAction::Move(Move::Last))
        );
        assert_eq!(pressed(0x41, "A", "a").base_chord, None, "a letter");
        assert_eq!(pressed(0x31, "!", "1").base_chord, None, "a digit");
    }

    /// Tab finishes a path, asks the model anything else, and opens Quick AI with nothing typed.
    #[test]
    fn tab_finishes_a_path_or_asks_the_model() {
        assert_eq!(tab_does("  "), TabDoes::QuickAi);
        assert_eq!(
            tab_does(" C:\\Us "),
            TabDoes::Complete("C:\\Us".to_string())
        );
        assert_eq!(
            tab_does("what is rust"),
            TabDoes::Ask("what is rust".to_string())
        );
    }

    /// The keystrokes `record_keystrokes` captured from a real launcher (Windows' keyboard state,
    /// the layout's answer and GPUI's keystroke) read as v0.4.8's page read the same keys.
    #[test]
    fn captured_keystrokes_read_as_v048_read_them() {
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../tests/fixtures/keystrokes/en-US.json"))
                .expect("the keystroke fixture");
        assert_eq!(
            fixture["gpui"].as_str(),
            Some(fixture_hash(include_bytes!("../../../../vendor/gpui.json")).as_str()),
            "the fixtures were taken with another GPUI: re-run `npm run fixtures:keystrokes`"
        );
        let mut by_name = BTreeMap::new();
        for entry in fixture["keys"].as_array().expect("the keys") {
            let raw: RawKey = serde_json::from_value(entry["raw"].clone()).expect("a raw key");
            let input: KeyInput =
                serde_json::from_value(entry["input"].clone()).expect("a key input");
            assert_eq!(adapt(&raw), input, "{}", entry["name"]);
            by_name.insert(entry["name"].as_str().expect("a name").to_string(), input);
        }
        let key = |name: &str| {
            by_name
                .get(name)
                .unwrap_or_else(|| panic!("no {name} captured"))
        };
        let map = standard();
        let hotkeys = ["Ctrl+Shift+?".to_string(), "Shift+!".to_string()];
        let mut s = state(&map, &hotkeys);
        let handled = |action| Outcome::Handled(action);
        assert_eq!(
            route(key("ctrl-shift-slash"), &s),
            handled(KeyAction::PressHotkey("Ctrl+Shift+?".into())),
            "a hotkey recorded with Shift and punctuation"
        );
        assert_eq!(
            route(key("shift-1"), &s),
            handled(KeyAction::PressHotkey("Shift+!".into()))
        );
        assert_eq!(route(key("down"), &s), handled(KeyAction::Move(Move::Next)));
        // The Emacs preset's First and Last, as a real US keyboard sends them: Shift makes `<`
        // and `>`, and the chord written with the key's own character still reaches its move.
        let emacs = crate::navigation::chords(&crate::navigation::Navigation {
            preset: crate::navigation::Preset::Emacs,
            ..Default::default()
        });
        let e = state(&emacs, &[]);
        assert_eq!(key("alt-shift-comma").chord, "Alt+Shift+<");
        assert_eq!(
            route(key("alt-shift-comma"), &e),
            handled(KeyAction::Move(Move::First))
        );
        assert_eq!(
            route(key("alt-shift-period"), &e),
            handled(KeyAction::Move(Move::Last))
        );
        assert_eq!(
            route(key("enter"), &s),
            handled(KeyAction::Move(Move::Open))
        );
        assert_eq!(
            route(key("escape"), &s),
            handled(KeyAction::Move(Move::Back))
        );
        assert_eq!(
            route(key("home"), &s),
            handled(KeyAction::Move(Move::First))
        );
        assert_eq!(
            route(key("ctrl-comma"), &s),
            handled(KeyAction::OpenSettings)
        );
        for browser in ["f5", "shift-f10", "ctrl-f", "ctrl-shift-i", "alt-left"] {
            assert_eq!(route(key(browser), &s), Outcome::Stopped, "{browser}");
        }
        assert_eq!(
            route(key("alt-shift-left"), &s),
            Outcome::Pass,
            "Alt+Shift+Left is gpui-base's word selection"
        );
        assert_eq!(route(key("a"), &s), Outcome::Pass);
        assert_eq!(key("space").produced.as_deref(), Some(" "));
        assert_eq!(route(key("space"), &s), Outcome::Pass);
        s.field_focused = false;
        assert_eq!(
            route(key("shift-a"), &s),
            handled(KeyAction::Insert("A".into()))
        );
    }

    /// The German layout's keys as `record_german_keystrokes` captured them, with what the
    /// field held after each: AltGr's characters and a dead key's letter pass to the field and
    /// are typed there, the umlauts and the sharp s type themselves (into an unfocused field
    /// too), and Flashrail's chords are reached as a German keyboard reaches them.
    #[test]
    fn captured_german_keystrokes_read_as_v048_read_them() {
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../tests/fixtures/keystrokes/de-DE.json"))
                .expect("the German keystroke fixture");
        assert_eq!(
            fixture["gpui"].as_str(),
            Some(fixture_hash(include_bytes!("../../../../vendor/gpui.json")).as_str()),
            "the fixtures were taken with another GPUI: re-run `npm run fixtures:keystrokes`"
        );
        let mut by_name = BTreeMap::new();
        for entry in fixture["keys"].as_array().expect("the keys") {
            let raw: RawKey = serde_json::from_value(entry["raw"].clone()).expect("a raw key");
            let input: KeyInput =
                serde_json::from_value(entry["input"].clone()).expect("a key input");
            let name = entry["name"].as_str().expect("a name").to_string();
            assert_eq!(adapt(&raw), input, "{name}");
            let typed = entry["typed"].as_str().expect("what was typed").to_string();
            by_name.insert(name, (raw, input, typed));
        }
        let key = |name: &str| {
            by_name
                .get(name)
                .unwrap_or_else(|| panic!("no {name} captured"))
        };
        let map = standard();
        let hotkeys = ["Ctrl+Shift+/".to_string()];
        let mut s = state(&map, &hotkeys);
        for (name, typed) in [
            ("de-z", "z"),
            ("de-y", "y"),
            ("de-ue", "ü"),
            ("de-shift-ue", "Ü"),
            ("de-ss", "ß"),
            ("de-shift-7", "/"),
        ] {
            let (_, input, held) = key(name);
            assert_eq!(route(input, &s), Outcome::Pass, "{name}");
            assert_eq!(input.produced.as_deref(), Some(typed), "{name}");
            assert_eq!(held, typed, "{name}: the field");
        }
        // Shift and the sharp s make `?`: on an empty field the key sheet's, as v0.4.8 read the
        // key the layout made; after any text it is typed. (The fixture's field holds the `?`
        // the table typed before it had the key sheet's row.)
        let (_, question, _) = key("de-shift-ss");
        assert_eq!(question.produced.as_deref(), Some("?"));
        assert_eq!(route(question, &s), Outcome::Handled(KeyAction::KeySheet));
        s.has_query = true;
        assert_eq!(route(question, &s), Outcome::Pass, "de-shift-ss after text");
        s.has_query = false;
        for (name, typed) in [
            ("de-altgr-q", "@"),
            ("de-altgr-e", "\u{20ac}"),
            ("de-altgr-7", "{"),
            ("de-altgr-ss", "\\"),
            ("de-altgr-plus", "~"),
            ("de-altgr-less", "|"),
        ] {
            let (raw, input, held) = key(name);
            assert!(raw.altgr, "{name} was not held as AltGr");
            assert!(input.composing, "{name}: AltGr's character is the field's");
            assert_eq!(input.dom_key, typed, "{name}: the DOM's key");
            assert_eq!(route(input, &s), Outcome::Pass, "{name}");
            assert_eq!(held, typed, "{name}: the field");
        }
        for (dead, then, typed) in [
            ("de-circumflex", "de-circumflex-e", "\u{ea}"),
            ("de-acute", "de-acute-e", "\u{e9}"),
        ] {
            let (_, input, held) = key(dead);
            assert!(input.dead, "{dead} is not a dead key");
            assert_eq!(input.dom_key, "Dead");
            assert_eq!(input.produced, None, "{dead} typed something");
            assert_eq!(route(input, &s), Outcome::Pass, "{dead}");
            assert_eq!(held, "", "{dead}: the field");
            let (_, input, held) = key(then);
            assert_eq!(route(input, &s), Outcome::Pass, "{then}");
            assert_eq!(held, typed, "{then}: the field");
        }
        assert_eq!(
            route(&key("de-ctrl-comma").1, &s),
            Outcome::Handled(KeyAction::OpenSettings)
        );
        assert_eq!(
            route(&key("de-ctrl-shift-7").1, &s),
            Outcome::Handled(KeyAction::PressHotkey("Ctrl+Shift+/".into())),
            "a hotkey recorded as the German keyboard spells it"
        );
        s.field_focused = false;
        assert_eq!(
            route(&key("de-ss").1, &s),
            Outcome::Handled(KeyAction::Insert("\u{df}".into())),
            "the sharp s typed into an unfocused field"
        );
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
