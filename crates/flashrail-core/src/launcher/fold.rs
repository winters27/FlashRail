//! The launcher's compact window mode, Raycast's: the search bar alone while the field is
//! empty, the results opened downward as the person types, and the bar alone again when the
//! field empties or the launcher is put away.
//!
//! The window's top edge stays where the expanded window's would be, so opening and closing
//! move only its foot, over the state length on a curve that ends at its end and never passes
//! it.

use crate::launcher::motion;
use crate::launcher::place::{Frame, Rect};

/// The compact bar's height in logical pixels: the search row and the hairline under it.
pub const BAR: f64 = 61.0;

/// The bar's layout, in logical pixels, as the view draws it: the row's inset at each side, the
/// lead mark's box, the gap between the row's parts, and the box each favorite takes. The view's
/// `SEARCH_INSET`, `LEAD_BOX`, `SEARCH_GAP` and `FAVORITE_BOX` are these.
pub const ROW_INSET: f64 = 16.0;
pub const LEAD_BOX: f64 = 26.0;
pub const ROW_GAP: f64 = 12.0;
pub const FAVORITE_BOX: f64 = 28.0;
/// The room the AI chip may take in the bar: 22 characters of words, its mark and its insets.
pub const CHIP_ROOM: f64 = 220.0;
/// The least the field keeps while the favorites are drawn: its prompt in full.
pub const FIELD_LEAST: f64 = 220.0;

/// How many of `favorites` the bar draws in a window `width` wide: as many as fit beside the
/// lead mark, the field's least and the chip's room, so the chip and the prompt are never
/// pushed out of a bar with many pins.
pub fn favorites_that_fit(width: f64, favorites: usize) -> usize {
    let around = 2.0 * ROW_INSET + LEAD_BOX + FIELD_LEAST + CHIP_ROOM + 3.0 * ROW_GAP;
    let room = (width - around).max(0.0);
    ((room / FAVORITE_BOX).floor() as usize).min(favorites)
}

/// Whether a compact launcher shows its bar alone: while the field is empty, spaces counting
/// as typed, and nothing is said below the bar. `below` is whether the view has something to
/// show under it: a failed favorite's reason, a view it does not draw, a restart's notice, the
/// update pill, an open panel. Whatever is said opens the fold; nothing is dropped.
pub fn bar_only(query: &str, below: bool) -> bool {
    query.is_empty() && !below
}

/// Whether a compact launcher is folded to its bar now: [`bar_only`], or put aside (`away`)
/// by a window that is not Flashrail's while the blur guard kept it up, its text kept.
pub fn shows_bar(query: &str, below: bool, away: bool) -> bool {
    away || bar_only(query, below)
}

/// The widget row's band under the bar, in logical pixels: the space above the cards and the
/// cards (the view's `cards::ROW_BAND`).
pub const ROW_BAND: f64 = 84.0;

/// The space under the cards when the window ends at them (the view's `cards::CARD_GAP`).
pub const ROW_FOOT: f64 = 8.0;

/// A compact window folded to its bar and its widget row.
pub const ROW: f64 = BAR + ROW_BAND + ROW_FOOT;

/// Where a compact launcher's window folds to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FoldTo {
    /// The search bar alone.
    Bar,
    /// The bar and the widget row under it, with no list.
    Row,
    /// The open window: the bar, the row when it shows, the list and the foot.
    Open,
}

/// Where a compact launcher folds: open while something is typed or said below the bar; with
/// nothing, its row when the row shows, else its bar; always the bar while `away`.
pub fn fold_to(query: &str, below: bool, away: bool, row_shows: bool) -> FoldTo {
    if !shows_bar(query, below, away) {
        FoldTo::Open
    } else if row_shows && !away {
        FoldTo::Row
    } else {
        FoldTo::Bar
    }
}

/// The client height, in logical pixels, a fold to `to` leaves; `None` for the open window,
/// whose height the screen decides.
pub fn shown_height(to: FoldTo) -> Option<f64> {
    match to {
        FoldTo::Bar => Some(BAR),
        FoldTo::Row => Some(ROW),
        FoldTo::Open => None,
    }
}

/// How far a fold has gone, from 0 to 1, `elapsed_ms` after it began: `cubic-bezier(0.33, 0.55,
/// 0.67, 1)` over the state length, quick off the mark and settling into its end without
/// passing it. A curve that ends at 1 and never goes above it reaches full height at the state
/// length exactly, where the state curve passes 1 and clamped to it reached full height at 47
/// ms and sat there; and its first step at a 60 Hz frame is under a quarter of the travel.
pub fn along(elapsed_ms: f32) -> f32 {
    motion::cubic_bezier(0.33, 0.55, 0.67, 1.0, elapsed_ms / motion::STATE_MS)
}

/// The client height, in physical pixels, `elapsed_ms` into a fold from `from` to `to`, along
/// [`along`]: never past either end, one way only.
pub fn height_at(from: i32, to: i32, elapsed_ms: f32, reduced: bool) -> i32 {
    let travelled = if reduced { 1.0 } else { along(elapsed_ms) };
    (from as f32 + (to - from) as f32 * travelled).round() as i32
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

/// The client height, in physical pixels at `dpi`, of a fold to `to`, never more than the open
/// window's `open`.
pub fn height_of(to: FoldTo, dpi: u32, open: i32) -> i32 {
    match shown_height(to) {
        Some(logical) => ((logical * f64::from(dpi) / 96.0).round() as i32).min(open),
        None => open,
    }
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
    fn only_an_empty_field_with_nothing_below_shows_the_bar_alone() {
        assert!(bar_only("", false));
        assert!(!bar_only("f", false));
        assert!(!bar_only(" ", false));
        assert!(!bar_only("", true), "something said below opens the fold");
        assert!(!bar_only("f", true));
    }

    /// A launcher put aside is the bar whatever the field holds or the view says.
    #[test]
    fn a_launcher_put_aside_is_folded_to_its_bar_whatever_it_holds() {
        assert!(shows_bar("fi", true, true));
        assert!(shows_bar("", false, true));
        assert!(!shows_bar("fi", false, false));
        assert!(shows_bar("", false, false));
    }

    /// The curve's end is not passed, and a frame at 60 Hz, 90 Hz or the display's own never
    /// moves the window more than a quarter of the travel: the first frame is the longest step.
    #[test]
    fn the_fold_curve_ends_at_one_and_steps_under_a_quarter_at_any_display_rate() {
        assert!(along(0.0).abs() < 1e-5);
        assert!((along(120.0) - 1.0).abs() < 1e-5);
        for ms in 0..=1300 {
            let at = along(ms as f32 / 10.0);
            assert!((0.0..=1.0).contains(&at), "{} ms drew {at}", ms as f32 / 10.0);
        }
        for hz in [60.0f32, 75.0, 90.0, 120.0, 144.0, 240.0] {
            let frame = 1000.0 / hz;
            let (mut last, mut widest, mut at) = (0.0f32, 0.0f32, frame);
            while at < 120.0 + frame {
                let now = along(at.min(120.0));
                widest = widest.max(now - last);
                last = now;
                at += frame;
            }
            assert!(widest < 0.25, "{hz} Hz steps {widest} of the travel at once");
        }
        // It is on its way for most of the 120 ms: a quarter of the time has covered under
        // three quarters of the travel, and the last 30 ms still moves.
        assert!(along(30.0) < 0.75);
        assert!(along(90.0) < 0.9999);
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

    /// A bar of many pins draws the ones that fit and leaves the chip and the prompt their room:
    /// none past the width, fewer in a narrower window, all of a few.
    #[test]
    fn a_bar_draws_the_favorites_that_fit() {
        assert_eq!(favorites_that_fit(750.0, 3), 3, "a few pins all show");
        let wide = favorites_that_fit(750.0, 40);
        assert!(wide >= 6 && wide < 40, "{wide} of 40 at 750");
        let drawn = 2.0 * ROW_INSET
            + LEAD_BOX
            + wide as f64 * FAVORITE_BOX
            + CHIP_ROOM
            + FIELD_LEAST
            + 3.0 * ROW_GAP;
        assert!(drawn <= 750.0, "{wide} pins and the rest are {drawn} wide");
        assert!(favorites_that_fit(600.0, 40) < wide);
        assert_eq!(favorites_that_fit(300.0, 40), 0, "no room, no pins");
        assert_eq!(favorites_that_fit(750.0, 0), 0);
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

    #[test]
    fn an_empty_compact_launcher_folds_to_its_row_when_it_shows() {
        assert_eq!(fold_to("", false, false, true), FoldTo::Row);
        assert_eq!(fold_to("", false, false, false), FoldTo::Bar);
        assert_eq!(fold_to("fi", false, false, true), FoldTo::Open);
        assert_eq!(fold_to("", true, false, true), FoldTo::Open, "something said opens it");
        assert_eq!(fold_to("", false, true, true), FoldTo::Bar, "away folds to the bar");
        assert_eq!(fold_to("fi", false, true, true), FoldTo::Bar);
    }

    #[test]
    fn the_rows_fold_is_the_bar_the_band_and_its_foot_at_every_scale() {
        assert_eq!(ROW, 153.0);
        assert_eq!(height_of(FoldTo::Row, 96, 475), 153);
        assert_eq!(height_of(FoldTo::Row, 144, 712), 230);
        assert_eq!(height_of(FoldTo::Bar, 144, 712), bar_at(144, 712));
        assert_eq!(height_of(FoldTo::Open, 144, 712), 712);
        assert_eq!(height_of(FoldTo::Row, 96, 100), 100, "never past the open window");
    }
}
