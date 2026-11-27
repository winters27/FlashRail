//! What a key or a click on the launcher's question card means.
//!
//! The card holds the window's keyboard while it is up, and every key goes here first. One rule
//! holds on every card, destructive or not: **no single key, and no key already in flight, ever
//! confirms.** The focus starts on Cancel. Confirming takes a deliberate move to the confirm
//! button (Tab or an arrow), a pause of [`SETTLE`], and then Enter; or a click on the confirm
//! button once the card has been up for [`SETTLE`]. Typing that runs on into the card puts the
//! focus back on Cancel and starts the pause again, so `123<Tab>456<Enter>` presses nothing
//! (CHECK-DELTA-CS3 M3). Escape cancels at any moment, since cancelling is always safe.

use std::time::{Duration, Instant};

use crate::launcher::keys::KeyInput;
use crate::questions::Answer;

/// How long a card stands, and how long after its last key, before Enter or a click presses a
/// button. Enter repeats while it is held, about thirty times a second: without a floor, a finger
/// resting on the key over "Shut Down" would ask and answer in the same breath.
pub const SETTLE: Duration = Duration::from_millis(400);

/// One of the card's two buttons, in Windows' order: the confirm button first, Cancel last.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Confirm,
    Cancel,
}

impl Button {
    fn answer(self) -> Answer {
        match self {
            Button::Confirm => Answer::Confirmed,
            Button::Cancel => Answer::Cancelled,
        }
    }

    fn other(self) -> Button {
        match self {
            Button::Confirm => Button::Cancel,
            Button::Cancel => Button::Confirm,
        }
    }
}

/// What a key or a click did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardStep {
    /// Nothing the person can see; the key is not passed on.
    Nothing,
    /// The focus moved to this button.
    Focus(Button),
    /// A button was pressed: the question's answer.
    Press(Answer),
}

/// The card on screen: which question, where the focus is, and when it was drawn and keyed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Card {
    pub id: u64,
    pub focus: Button,
    /// The first frame drawn in an active window since the card arrived or the launcher came
    /// back: the settle counts from it.
    pub shown_at: Option<Instant>,
    /// The card's previous key of any kind.
    pub last_key: Option<Instant>,
}

impl Card {
    /// A card for question `id`, Cancel focused, not drawn yet.
    pub fn new(id: u64) -> Card {
        Card {
            id,
            focus: Button::Cancel,
            shown_at: None,
            last_key: None,
        }
    }

    /// A frame was drawn with the window active: the first one starts the settle.
    pub fn drawn(&mut self, now: Instant) {
        self.shown_at.get_or_insert(now);
    }

    /// The launcher went away: it comes back with Cancel focused and the settle to count again.
    pub fn hidden(&mut self) {
        *self = Card::new(self.id);
    }

    /// Whether the card has stood [`SETTLE`] since its first active frame and since its last key.
    pub fn settled(&self, now: Instant) -> bool {
        let since = |at: Instant| now.saturating_duration_since(at) >= SETTLE;
        self.shown_at.is_some_and(since) && self.last_key.is_none_or(since)
    }

    /// What `input` does on the card at `now`.
    pub fn key(&mut self, input: &KeyInput, now: Instant) -> CardStep {
        // A modifier on its own types nothing and is not a key of the card's.
        if input.key.is_empty() {
            return CardStep::Nothing;
        }
        if input.key == "Escape" {
            return CardStep::Press(Answer::Cancelled);
        }
        let settled = self.settled(now);
        self.last_key = Some(now);
        let chord = input.ctrl || input.alt || input.meta;
        match input.key.as_str() {
            "Tab" if !chord => self.focus(self.focus.other()),
            "Left" if !chord && !input.shift => self.focus(Button::Confirm),
            "Right" if !chord && !input.shift => self.focus(Button::Cancel),
            "Enter" if !chord && !input.shift => {
                if settled && !input.repeat {
                    CardStep::Press(self.focus.answer())
                } else {
                    CardStep::Nothing
                }
            }
            // Letters, digits, Space, Backspace, Up, Down, any chord: typing meant for the field.
            // It answers nothing, and the focus goes back to Cancel.
            _ => {
                self.focus = Button::Cancel;
                CardStep::Nothing
            }
        }
    }

    /// A click on `button` at `now`: pressed once the card has settled, else nothing.
    pub fn click(&mut self, button: Button, now: Instant) -> CardStep {
        if self.settled(now) {
            CardStep::Press(button.answer())
        } else {
            CardStep::Nothing
        }
    }

    fn focus(&mut self, to: Button) -> CardStep {
        self.focus = to;
        CardStep::Focus(to)
    }
}

/// The countdown under a question with a deadline: `Reverting in 12 seconds`, whole seconds up.
/// Only the display mode asks with a deadline, and its Cancel is Revert.
pub fn countdown(deadline: Instant, now: Instant) -> String {
    let left = deadline.saturating_duration_since(now);
    let seconds = left.as_millis().div_ceil(1000).max(1);
    format!(
        "Reverting in {seconds} second{}",
        if seconds == 1 { "" } else { "s" }
    )
}

/// How long until [`countdown`]'s whole seconds drop by one, and a hair past it; `None` once less
/// than a millisecond is left, which shows no second to count down from.
pub fn next_tick(deadline: Instant, now: Instant) -> Option<Duration> {
    let left = deadline.saturating_duration_since(now);
    let shown = left.as_millis().div_ceil(1000) as u64;
    if shown == 0 {
        return None;
    }
    Some(left.saturating_sub(Duration::from_secs(shown - 1)) + Duration::from_millis(5))
}

/// The line saying how many questions wait behind this one, `None` for none.
pub fn behind(count: usize) -> Option<String> {
    match count {
        0 => None,
        1 => Some("1 more question after this".to_string()),
        more => Some(format!("{more} more questions after this")),
    }
}

/// What a screen reader is told as the card arrives: its title, its text, and the focused
/// button (`Cancel, button`).
pub fn announced(title: &str, text: &str, cancel: &str) -> String {
    if text.is_empty() {
        format!("{title}. {cancel}, button")
    } else {
        format!("{title}. {text}. {cancel}, button")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(name: &str) -> KeyInput {
        KeyInput {
            key: name.to_string(),
            chord: name.to_string(),
            ..KeyInput::default()
        }
    }

    fn typed(letter: &str) -> KeyInput {
        KeyInput {
            produced: Some(letter.to_lowercase()),
            ..key(letter)
        }
    }

    /// A card drawn at `at`, as the launcher's first active frame draws it.
    fn drawn(at: Instant) -> Card {
        let mut card = Card::new(7);
        card.drawn(at);
        card
    }

    const AFTER: Duration = Duration::from_millis(450);

    #[test]
    fn enter_on_a_fresh_card_presses_cancel() {
        let at = Instant::now();
        let mut card = drawn(at);
        assert_eq!(
            card.key(&key("Enter"), at + AFTER),
            CardStep::Press(Answer::Cancelled)
        );
    }

    #[test]
    fn enter_inside_the_settle_does_nothing() {
        let at = Instant::now();
        let mut card = drawn(at);
        assert_eq!(
            card.key(&key("Enter"), at + Duration::from_millis(100)),
            CardStep::Nothing
        );
        // Not drawn in an active window yet: nothing has started the settle.
        let mut unseen = Card::new(7);
        assert_eq!(unseen.key(&key("Enter"), at + AFTER), CardStep::Nothing);
    }

    #[test]
    fn a_held_enter_never_presses() {
        let at = Instant::now();
        let mut card = drawn(at);
        let held = KeyInput {
            repeat: true,
            ..key("Enter")
        };
        for step in 1..=200u64 {
            assert_eq!(
                card.key(&held, at + Duration::from_millis(step * 33)),
                CardStep::Nothing,
                "a key held for {} ms pressed a button",
                step * 33
            );
        }
        // Let go, and pressed again after a pause: the focused button, Cancel.
        assert_eq!(
            card.key(&key("Enter"), at + Duration::from_millis(200 * 33) + AFTER),
            CardStep::Press(Answer::Cancelled)
        );
    }

    #[test]
    fn letters_and_chords_do_nothing() {
        let at = Instant::now();
        let mut card = drawn(at);
        let chord = KeyInput {
            ctrl: true,
            chord: "Ctrl+K".into(),
            ..key("K")
        };
        let ctrl_enter = KeyInput {
            ctrl: true,
            chord: "Ctrl+Enter".into(),
            ..key("Enter")
        };
        for input in [
            typed("Y"),
            typed("1"),
            key("Space"),
            key("Backspace"),
            key("Up"),
            key("Down"),
            chord,
            ctrl_enter,
        ] {
            assert_eq!(card.key(&input, at + AFTER), CardStep::Nothing, "{input:?}");
            assert_eq!(card.focus, Button::Cancel);
        }
    }

    #[test]
    fn tab_moves_to_confirm_and_enter_then_confirms() {
        let at = Instant::now();
        let mut card = drawn(at);
        assert_eq!(
            card.key(&key("Tab"), at + AFTER),
            CardStep::Focus(Button::Confirm)
        );
        assert_eq!(
            card.key(&key("Enter"), at + AFTER + AFTER),
            CardStep::Press(Answer::Confirmed)
        );
    }

    #[test]
    fn escape_cancels_at_once_even_inside_the_settle() {
        let at = Instant::now();
        let mut card = drawn(at);
        card.key(&key("Tab"), at);
        assert_eq!(
            card.key(&key("Escape"), at),
            CardStep::Press(Answer::Cancelled)
        );
        assert_eq!(
            Card::new(1).key(&key("Escape"), at),
            CardStep::Press(Answer::Cancelled)
        );
    }

    #[test]
    fn a_click_inside_the_settle_does_nothing() {
        let at = Instant::now();
        let mut card = drawn(at);
        assert_eq!(
            card.click(Button::Confirm, at + Duration::from_millis(100)),
            CardStep::Nothing
        );
        assert_eq!(
            card.click(Button::Confirm, at + AFTER),
            CardStep::Press(Answer::Confirmed)
        );
    }

    /// `123<Tab>456<Enter>`, typed at speed into a card that arrived as the person typed: the
    /// letters after the Tab put the focus back on Cancel, and the Enter came inside the settle
    /// of the key before it.
    #[test]
    fn typing_then_tab_then_enter_presses_nothing() {
        let at = Instant::now();
        let mut card = drawn(at);
        let mut now = at + AFTER;
        let gap = Duration::from_millis(60);
        for input in [
            typed("1"),
            typed("2"),
            typed("3"),
            key("Tab"),
            typed("4"),
            typed("5"),
            typed("6"),
        ] {
            card.key(&input, now);
            now += gap;
        }
        assert_eq!(
            card.focus,
            Button::Cancel,
            "typing left the focus on Confirm"
        );
        assert_eq!(card.key(&key("Enter"), now), CardStep::Nothing);
        // A typist who only pressed Tab and then Enter at speed presses nothing either.
        let mut quick = drawn(at);
        quick.key(&key("Tab"), at + AFTER);
        assert_eq!(
            quick.key(&key("Enter"), at + AFTER + gap),
            CardStep::Nothing
        );
    }

    #[test]
    fn left_then_space_presses_nothing() {
        let at = Instant::now();
        let mut card = drawn(at);
        assert_eq!(
            card.key(&key("Left"), at + AFTER),
            CardStep::Focus(Button::Confirm)
        );
        assert_eq!(
            card.key(&key("Space"), at + AFTER + AFTER),
            CardStep::Nothing
        );
        assert_eq!(
            card.focus,
            Button::Cancel,
            "Space left the focus on Confirm"
        );
    }

    #[test]
    fn a_tab_then_a_paused_enter_confirms() {
        let at = Instant::now();
        let mut card = drawn(at);
        card.key(&key("Tab"), at + Duration::from_millis(100));
        // Inside the settle of the Tab: nothing, and the Enter itself starts the pause again.
        assert_eq!(
            card.key(&key("Enter"), at + Duration::from_millis(300)),
            CardStep::Nothing
        );
        assert_eq!(
            card.key(&key("Enter"), at + Duration::from_millis(300) + AFTER),
            CardStep::Press(Answer::Confirmed)
        );
    }

    /// W1b (CHECK-DELTA-DIFF-CS3 m2): under a millisecond before the deadline there is no whole
    /// second left to count down from, and nothing more to wait for.
    #[test]
    fn the_countdown_under_a_millisecond_from_its_deadline_waits_no_more() {
        let at = Instant::now();
        let deadline = at + Duration::from_secs(15);
        let near = deadline - Duration::from_micros(500);
        let tick = std::panic::catch_unwind(|| next_tick(deadline, near));
        assert!(tick.is_ok(), "the countdown underflowed under a millisecond from its deadline");
        assert_eq!(tick.ok().flatten(), None);
        assert_eq!(next_tick(deadline, deadline), None);
    }

    /// W1b (CHECK-DELTA-DIFF-CS3 m1): Tab to Confirm and hold Enter. The first repeat comes about
    /// a second after the press, past the settle of every key before it, so only the repeat rule
    /// stands between it and a press.
    #[test]
    fn a_held_enter_after_a_tab_never_confirms() {
        let at = Instant::now();
        let mut card = drawn(at);
        assert_eq!(
            card.key(&key("Tab"), at + Duration::from_millis(450)),
            CardStep::Focus(Button::Confirm)
        );
        assert_eq!(
            card.key(&key("Enter"), at + Duration::from_millis(500)),
            CardStep::Nothing
        );
        let repeat = KeyInput {
            repeat: true,
            ..key("Enter")
        };
        assert_eq!(
            card.key(&repeat, at + Duration::from_millis(1_500)),
            CardStep::Nothing,
            "a held Enter's first repeat confirmed"
        );
    }

    #[test]
    fn a_card_that_hid_comes_back_on_cancel_and_settles_again() {
        let at = Instant::now();
        let mut card = drawn(at);
        card.key(&key("Tab"), at + AFTER);
        card.hidden();
        assert_eq!((card.focus, card.shown_at), (Button::Cancel, None));
        card.drawn(at + Duration::from_secs(5));
        assert_eq!(
            card.key(
                &key("Enter"),
                at + Duration::from_secs(5) + Duration::from_millis(100)
            ),
            CardStep::Nothing
        );
    }

    #[test]
    fn the_countdown_counts_whole_seconds_up() {
        let at = Instant::now();
        let deadline = at + Duration::from_secs(15);
        assert_eq!(countdown(deadline, at), "Reverting in 15 seconds");
        assert_eq!(
            countdown(deadline, at + Duration::from_millis(2_500)),
            "Reverting in 13 seconds"
        );
        assert_eq!(
            countdown(deadline, at + Duration::from_millis(14_200)),
            "Reverting in 1 second"
        );
        assert_eq!(
            next_tick(deadline, at + Duration::from_millis(2_500)),
            Some(Duration::from_millis(505))
        );
        assert_eq!(behind(0), None);
        assert_eq!(behind(1).as_deref(), Some("1 more question after this"));
        assert_eq!(behind(3).as_deref(), Some("3 more questions after this"));
    }
}
