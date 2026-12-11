//! Where the keyboard is at the launcher's root, between the list and the widget row's cards, and
//! what a key does to a focused card. The field keeps the caret throughout: a card's focus is
//! the launcher's, drawn as a ring on the card.

use crate::launcher::keys::{is_typing, KeyInput};
use crate::navigation::Move;

/// What has the keyboard at the root.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RootFocus {
    /// The list's selected row, as always.
    #[default]
    List,
    /// The row's card at this index.
    Row(usize),
}

/// What the focus router needs to know about the launcher now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Inputs {
    pub focus: RootFocus,
    /// The widget row is showing.
    pub shows: bool,
    /// How many cards it draws.
    pub cards: usize,
    /// The list's selected row.
    pub selected: usize,
    /// A compact launcher folded to its bar and row: no list under the cards.
    pub folded: bool,
}

/// What a key does with the focus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Done {
    /// The focus moves here, and the key is spent.
    Focus(RootFocus),
    /// The focus goes back to the list, and the key goes on as the list would take it.
    Leave,
    /// The focus goes back to the list's first row, and the field walks back through past
    /// queries as Up there does; with none to walk to, nothing else moves.
    Recall,
    /// The card's primary action.
    Open(usize),
    /// The card's action panel.
    Actions(usize),
    /// The card one size wider (`true`) or narrower.
    Resize(usize, bool),
    /// The card one place left (`true`) or right.
    Shift(usize, bool),
    /// The key is spent and nothing changes (Left on the first card).
    Stay,
}

/// What `input` (with `movement`, the navigation map's reading of it) does to the root's focus,
/// or `None` when the focus has nothing to do with it.
pub fn route(input: &KeyInput, movement: Option<Move>, at: &Inputs) -> Option<Done> {
    let card = match at.focus {
        RootFocus::Row(card) if at.shows && card < at.cards => card,
        RootFocus::Row(_) => return Some(Done::Leave),
        RootFocus::List => {
            let toward_the_row = if at.folded {
                Move::Next
            } else {
                Move::Previous
            };
            let enters = movement == Some(toward_the_row)
                && at.shows
                && at.cards > 0
                && (at.folded || at.selected == 0);
            return enters.then_some(Done::Focus(RootFocus::Row(0)));
        }
    };
    if at.folded && matches!(movement, Some(Move::Previous | Move::Next)) {
        return Some(Done::Focus(RootFocus::List));
    }
    let plain = !input.ctrl && !input.alt && !input.shift && !input.meta;
    let ctrl_alt = input.ctrl && input.alt && !input.shift && !input.meta;
    let ctrl_only = input.ctrl && !input.alt && !input.meta;
    Some(match input.key.as_str() {
        "Left" | "Right" if ctrl_alt => Done::Shift(card, input.key == "Left"),
        "Left" if plain => match card.checked_sub(1) {
            Some(left) => Done::Focus(RootFocus::Row(left)),
            None => Done::Stay,
        },
        "Right" if plain => {
            if card + 1 < at.cards {
                Done::Focus(RootFocus::Row(card + 1))
            } else {
                Done::Stay
            }
        }
        "+" | "=" if ctrl_only => Done::Resize(card, true),
        "-" | "_" if ctrl_only => Done::Resize(card, false),
        _ if is_typing(input) || input.composing => Done::Leave,
        _ => match movement {
            Some(Move::Open) => Done::Open(card),
            Some(Move::Actions) => Done::Actions(card),
            Some(Move::Next | Move::Back) => Done::Focus(RootFocus::List),
            Some(Move::Previous) => Done::Recall,
            _ => Done::Leave,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(name: &str, ctrl: bool, alt: bool) -> KeyInput {
        KeyInput {
            chord: name.to_string(),
            key: name.to_string(),
            ctrl,
            alt,
            produced: (name.chars().count() == 1 && !ctrl && !alt).then(|| name.to_lowercase()),
            ..KeyInput::default()
        }
    }

    fn at(focus: RootFocus) -> Inputs {
        Inputs {
            focus,
            shows: true,
            cards: 3,
            selected: 0,
            folded: false,
        }
    }

    #[test]
    fn folded_to_the_row_down_enters_the_cards_and_up_or_down_leave_them() {
        let folded = |focus| Inputs {
            folded: true,
            ..at(focus)
        };
        assert_eq!(
            route(&key("Down", false, false), Some(Move::Next), &folded(RootFocus::List)),
            Some(Done::Focus(RootFocus::Row(0)))
        );
        assert_eq!(
            route(&key("Up", false, false), Some(Move::Previous), &folded(RootFocus::List)),
            None,
            "Up in the field recalls past queries as ever"
        );
        for (name, movement) in [("Up", Move::Previous), ("Down", Move::Next)] {
            assert_eq!(
                route(&key(name, false, false), Some(movement), &folded(RootFocus::Row(1))),
                Some(Done::Focus(RootFocus::List))
            );
        }
    }

    #[test]
    fn up_from_the_first_list_row_enters_the_row_only_when_it_shows() {
        let up = key("Up", false, false);
        assert_eq!(
            route(&up, Some(Move::Previous), &at(RootFocus::List)),
            Some(Done::Focus(RootFocus::Row(0)))
        );
        let lower = Inputs {
            selected: 2,
            ..at(RootFocus::List)
        };
        assert_eq!(route(&up, Some(Move::Previous), &lower), None);
        let hidden = Inputs {
            shows: false,
            ..at(RootFocus::List)
        };
        assert_eq!(route(&up, Some(Move::Previous), &hidden), None);
        assert_eq!(
            route(&key("Down", false, false), Some(Move::Next), &at(RootFocus::List)),
            None
        );
    }

    #[test]
    fn arrows_walk_the_cards_without_wrapping() {
        let left = key("Left", false, false);
        let right = key("Right", false, false);
        assert_eq!(route(&left, None, &at(RootFocus::Row(0))), Some(Done::Stay));
        assert_eq!(
            route(&right, None, &at(RootFocus::Row(0))),
            Some(Done::Focus(RootFocus::Row(1)))
        );
        assert_eq!(route(&right, None, &at(RootFocus::Row(2))), Some(Done::Stay));
        assert_eq!(
            route(&left, None, &at(RootFocus::Row(2))),
            Some(Done::Focus(RootFocus::Row(1)))
        );
    }

    #[test]
    fn a_focused_card_takes_enter_actions_and_its_chords() {
        let card = at(RootFocus::Row(1));
        assert_eq!(
            route(&key("Enter", false, false), Some(Move::Open), &card),
            Some(Done::Open(1))
        );
        assert_eq!(
            route(&key("K", true, false), Some(Move::Actions), &card),
            Some(Done::Actions(1))
        );
        assert_eq!(route(&key("Left", true, true), None, &card), Some(Done::Shift(1, true)));
        assert_eq!(route(&key("Right", true, true), None, &card), Some(Done::Shift(1, false)));
        assert_eq!(route(&key("=", true, false), None, &card), Some(Done::Resize(1, true)));
        assert_eq!(route(&key("-", true, false), None, &card), Some(Done::Resize(1, false)));
    }

    #[test]
    fn down_and_back_return_to_the_list_and_typing_or_up_leave_with_the_key() {
        let card = at(RootFocus::Row(0));
        assert_eq!(
            route(&key("Down", false, false), Some(Move::Next), &card),
            Some(Done::Focus(RootFocus::List))
        );
        assert_eq!(
            route(&key("Escape", false, false), Some(Move::Back), &card),
            Some(Done::Focus(RootFocus::List))
        );
        assert_eq!(route(&key("A", false, false), None, &card), Some(Done::Leave));
        assert_eq!(
            route(&key("Up", false, false), Some(Move::Previous), &card),
            Some(Done::Recall),
            "Up from a card recalls history as the list's first row does"
        );
        assert_eq!(route(&key("Tab", false, false), None, &card), Some(Done::Leave));
    }

    #[test]
    fn a_card_that_is_gone_gives_the_focus_back() {
        let gone = Inputs {
            cards: 1,
            ..at(RootFocus::Row(2))
        };
        assert_eq!(route(&key("Enter", false, false), Some(Move::Open), &gone), Some(Done::Leave));
        let hidden = Inputs {
            shows: false,
            ..at(RootFocus::Row(0))
        };
        assert_eq!(route(&key("Enter", false, false), Some(Move::Open), &hidden), Some(Done::Leave));
    }
}
