//! The launcher's compact window mode, Raycast's: the search bar alone while the field is
//! empty, the results opened downward as the person types, and the bar alone again when the
//! field empties or the launcher is put away.
//!
//! The window's top edge stays where the expanded window's would be, so opening and closing
//! move only its foot, eased on the state curve and never past either end.

use crate::launcher::motion;
use crate::launcher::place::{Frame, Rect};

/// The compact bar's height in logical pixels: the search row and the hairline under it.
pub const BAR: f64 = 61.0;

/// Whether a compact launcher shows its bar alone for what the field holds: only while the
/// field is empty, spaces counting as typed.
pub fn bar_only(query: &str) -> bool {
    query.is_empty()
}

/// The client height, in physical pixels, `elapsed_ms` into a fold from `from` to `to`: on
/// the state curve, held at `to` once the curve reaches it rather than passing it, so a
/// window opening never grows past its full height and one closing never cuts into its bar.
pub fn height_at(from: i32, to: i32, elapsed_ms: f32, reduced: bool) -> i32 {
    let along = motion::state(elapsed_ms, reduced).clamp(0.0, 1.0);
    (from as f32 + (to - from) as f32 * along).round() as i32
}

/// Whether a fold `elapsed_ms` old has ended: at the state curve's length, or at once with
/// less motion asked for.
pub fn ended(elapsed_ms: f32, reduced: bool) -> bool {
    reduced || elapsed_ms >= motion::STATE_MS
}

/// The bar's height in physical pixels at `dpi`, never more than the open window's `open`.
pub fn bar_at(dpi: u32, open: i32) -> i32 {
    ((BAR * f64::from(dpi) / 96.0).round() as i32).min(open)
}

/// `goal`, the outer rectangle that gives an open window its client, with its foot moved so
/// the client is `client_height` tall: the same top edge, so the window opens downward from it.
pub fn folded(goal: Rect, frame: Frame, client_height: i32) -> Rect {
    Rect {
        bottom: goal.top + client_height + (frame.outer.height() - frame.client.1),
        ..goal
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_empty_field_shows_the_bar_alone() {
        assert!(bar_only(""));
        assert!(!bar_only("f"));
        assert!(!bar_only(" "));
    }

    /// Opening from the bar to a 475 window and closing again: every step between the two
    /// ends, never past either, moving one way only, and at the end at 120 ms.
    #[test]
    fn a_fold_moves_one_way_between_its_ends_on_the_state_curve() {
        for (from, to) in [(61, 475), (475, 61)] {
            let mut last = from;
            for ms in 0..=130 {
                let at = height_at(from, to, ms as f32, false);
                assert!(
                    at >= from.min(to) && at <= from.max(to),
                    "{from} to {to} at {ms} ms drew {at}"
                );
                assert!(
                    (to - from).signum() * (at - last) >= 0,
                    "{from} to {to} turned back at {ms} ms: {last} then {at}"
                );
                last = at;
            }
            assert_eq!(
                height_at(from, to, 0.0, false),
                from,
                "it starts where it was"
            );
            assert_eq!(height_at(from, to, 120.0, false), to);
            assert!(
                height_at(from, to, 30.0, false) != from,
                "it moves from the first frames"
            );
            assert!(!ended(119.0, false) && ended(120.0, false));
        }
    }

    #[test]
    fn less_motion_folds_at_once() {
        assert_eq!(height_at(61, 475, 0.0, true), 475);
        assert!(ended(0.0, true));
    }

    #[test]
    fn the_bar_follows_the_scale_and_never_outgrows_the_window() {
        assert_eq!(bar_at(96, 475), 61);
        assert_eq!(bar_at(144, 713), 92);
        assert_eq!(bar_at(144, 80), 80);
    }

    /// A frameless window and one with an invisible border both keep their top edge, their
    /// client the bar's height.
    #[test]
    fn a_folded_window_keeps_the_open_windows_top() {
        let rect = |left, top, right, bottom| Rect {
            left,
            top,
            right,
            bottom,
        };
        let frameless = Frame {
            outer: rect(0, 0, 750, 475),
            visible: rect(0, 0, 750, 475),
            client: (750, 475),
        };
        let open = rect(585, 282, 1335, 757);
        assert_eq!(folded(open, frameless, 61), rect(585, 282, 1335, 343));
        let framed = Frame {
            outer: rect(100, 100, 866, 591),
            visible: rect(108, 100, 858, 583),
            client: (750, 475),
        };
        let open = rect(577, 278, 1343, 769);
        assert_eq!(folded(open, framed, 61), rect(577, 278, 1343, 355));
    }
}
