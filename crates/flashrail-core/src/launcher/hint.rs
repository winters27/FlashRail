//! The tooltip a launcher control shows when the pointer rests on it: when it shows, where it
//! goes and what it says.
//!
//! v0.4.8's `hint.ts` built one bubble at a time: shown once the pointer has rested on the
//! element for [`REST`], hidden as the pointer leaves, presses or Escape is pressed; above the
//! element when there is room, else below it, centred on it and kept inside the window's edges.

use std::time::Duration;

/// How long the pointer rests on an element before its tooltip shows.
pub const REST: Duration = Duration::from_millis(220);

/// The room between the tooltip and the element it describes.
pub const GAP: f32 = 6.0;

/// The least room between the tooltip and the window's edge.
pub const EDGE: f32 = 8.0;

/// How wide a tooltip may grow before its words wrap.
pub const MAX_WIDTH: f32 = 260.0;

/// The tooltip's inset around its words, across and down.
pub const INSET_X: f32 = 8.0;
pub const INSET_Y: f32 = 4.0;

/// A rectangle in the window, in logical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

/// Where a tooltip `width` by `height` goes for an element at `around`, in a window `across`
/// wide and `down` tall: its left and top, each a whole pixel.
pub fn place(around: Rect, width: f32, height: f32, across: f32, down: f32) -> (f32, f32) {
    // Above by preference, below when there is no room above: a tooltip over the thing it
    // describes is worse than one on the wrong side.
    let above = around.top - height - GAP;
    let below = around.top + around.height + GAP;
    let wanted = around.left + around.width / 2.0 - width / 2.0;
    let left = wanted.max(EDGE).min(EDGE.max(across - width - EDGE));
    if above >= EDGE {
        return (left.round(), above.round());
    }
    if below + height <= down - EDGE {
        return (left.round(), below.round());
    }
    // A window with room neither above nor below, a compact launcher's bar: beside the element
    // on its left, on its middle, kept inside the window.
    let beside = (around.left - GAP - width).max(EDGE);
    let middle = (around.top + around.height / 2.0 - height / 2.0)
        .min(down - height)
        .max(0.0);
    (beside.round(), middle.round())
}

/// What the AI chip's tooltip says: who answers and where, or why nobody can yet.
pub fn asking_is(ready: bool, kind: &str, name: &str, why_not: &str) -> String {
    if !ready {
        return why_not.to_string();
    }
    if kind == "local" {
        format!("{name} answers, on this machine")
    } else {
        format!("{name} answers when you press Tab")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(left: f32, top: f32, width: f32, height: f32) -> Rect {
        Rect {
            left,
            top,
            width,
            height,
        }
    }

    /// Above an element with room over it, centred on it.
    #[test]
    fn a_tooltip_sits_above_and_centred_when_there_is_room() {
        assert_eq!(
            place(at(300.0, 100.0, 100.0, 20.0), 60.0, 22.0, 750.0, 475.0),
            (320.0, 72.0)
        );
    }

    /// A compact launcher's bar, 61 tall, has room neither above nor below the AI chip in it:
    /// the tooltip goes on the chip's left, on its middle, inside the bar.
    #[test]
    fn a_tooltip_with_no_room_above_or_below_goes_beside() {
        let chip = at(600.0, 17.0, 120.0, 26.0);
        assert_eq!(place(chip, 200.0, 22.0, 750.0, 61.0), (394.0, 19.0));
        // Taller than the bar: its top at the bar's top.
        assert_eq!(place(chip, 200.0, 80.0, 750.0, 61.0).1, 0.0);
        // Below fits in the open window.
        assert_eq!(place(chip, 200.0, 22.0, 750.0, 475.0), (542.0, 49.0));
    }

    /// Below an element too near the window's top: the AI chip's, in the search row.
    #[test]
    fn a_tooltip_goes_below_an_element_with_no_room_above() {
        // 17 - 26 - 6 is under the edge's 8.
        assert_eq!(
            place(at(600.0, 17.0, 120.0, 26.0), 200.0, 22.0, 750.0, 475.0).1,
            49.0
        );
        // Exactly the edge's room above is room.
        assert_eq!(
            place(at(100.0, 36.0, 40.0, 20.0), 50.0, 22.0, 750.0, 475.0).1,
            8.0
        );
    }

    /// Kept inside the window's edges on both sides, and at the left edge when wider than it.
    #[test]
    fn a_tooltip_is_kept_inside_the_window() {
        assert_eq!(
            place(at(700.0, 100.0, 40.0, 20.0), 200.0, 22.0, 750.0, 475.0).0,
            542.0
        );
        assert_eq!(
            place(at(0.0, 100.0, 20.0, 20.0), 200.0, 22.0, 750.0, 475.0).0,
            8.0
        );
        assert_eq!(
            place(at(0.0, 100.0, 20.0, 20.0), 260.0, 22.0, 200.0, 475.0).0,
            8.0
        );
    }

    /// v0.4.8's chip sentences: the local case its own, then Tab, then why not.
    #[test]
    fn the_chips_tooltip_says_who_answers_and_where() {
        assert_eq!(
            asking_is(true, "local", "Ollama", ""),
            "Ollama answers, on this machine"
        );
        assert_eq!(
            asking_is(true, "key", "OpenAI", ""),
            "OpenAI answers when you press Tab"
        );
        assert_eq!(
            asking_is(false, "key", "OpenAI", "No key is set."),
            "No key is set."
        );
    }
}
