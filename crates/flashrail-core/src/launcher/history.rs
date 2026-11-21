//! Recalling what was searched before, from the top of the list.
//!
//! With the first row selected and the field empty, or its whole text selected, Up walks back
//! through the queries the person searched, most recent first, and stops at the oldest; Down
//! walks forward again and, past the newest, empties the field. A summon starts the walk again,
//! and so does a search of an empty field.

use crate::navigation::Move;

/// Where the walk is: `None` before it starts, else the index into the history shown.
pub type Walked = Option<usize>;

/// What the field shows now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recalled {
    pub walked: Walked,
    pub text: String,
    /// The text is selected whole, so the next character replaces it.
    pub select_all: bool,
}

/// What `movement` does to the walk through `past` (most recent first) from `walked`, with
/// `selected` the selected row, `query` in the field and `all_selected` whether its whole text
/// is selected; `None` when the movement is the list's.
pub fn recall(
    past: &[String],
    walked: Walked,
    selected: usize,
    query: &str,
    all_selected: bool,
    movement: Move,
) -> Option<Recalled> {
    match movement {
        Move::Previous => {
            let recalling =
                selected == 0 && !past.is_empty() && (query.trim().is_empty() || all_selected);
            if !recalling {
                return None;
            }
            let at = walked.map_or(0, |at| (at + 1).min(past.len() - 1));
            Some(Recalled {
                walked: Some(at),
                text: past[at].clone(),
                select_all: true,
            })
        }
        Move::Next => {
            let at = walked?;
            Some(match at.checked_sub(1) {
                Some(newer) => Recalled {
                    walked: Some(newer),
                    text: past.get(newer).cloned().unwrap_or_default(),
                    select_all: false,
                },
                None => Recalled {
                    walked: None,
                    text: String::new(),
                    select_all: false,
                },
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn past() -> Vec<String> {
        vec!["firefox".into(), "notes".into(), "calc".into()]
    }

    #[test]
    fn up_at_the_top_of_an_empty_field_walks_back_and_stops_at_the_oldest() {
        let first = recall(&past(), None, 0, "", false, Move::Previous).unwrap();
        assert_eq!((first.walked, first.text.as_str()), (Some(0), "firefox"));
        assert!(first.select_all);
        let second = recall(&past(), first.walked, 0, "firefox", true, Move::Previous).unwrap();
        assert_eq!(second.text, "notes");
        let last = recall(&past(), Some(2), 0, "calc", true, Move::Previous).unwrap();
        assert_eq!((last.walked, last.text.as_str()), (Some(2), "calc"));
    }

    #[test]
    fn down_walks_forward_and_past_the_newest_empties_the_field() {
        let newer = recall(&past(), Some(1), 0, "notes", true, Move::Next).unwrap();
        assert_eq!((newer.walked, newer.text.as_str()), (Some(0), "firefox"));
        let out = recall(&past(), Some(0), 0, "firefox", true, Move::Next).unwrap();
        assert_eq!((out.walked, out.text.as_str()), (None, ""));
        assert_eq!(
            recall(&past(), None, 0, "", false, Move::Next),
            None,
            "Down is the list's"
        );
    }

    #[test]
    fn up_is_the_lists_below_the_top_or_with_text_typed() {
        assert_eq!(recall(&past(), None, 1, "", false, Move::Previous), None);
        assert_eq!(recall(&past(), None, 0, "fi", false, Move::Previous), None);
        assert_eq!(recall(&[], None, 0, "", false, Move::Previous), None);
        assert!(recall(&past(), None, 0, "fi", true, Move::Previous).is_some());
    }
}
