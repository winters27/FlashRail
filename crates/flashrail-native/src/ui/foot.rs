//! The launcher's foot: what each view offers at the bottom, floating in capsules over the
//! window's glass instead of a full-width bar. The root list runs on under the capsules
//! ([`band`]); every other view keeps the foot's room clear below its body ([`spacer`]).

use gpui_kit::{div, prelude::*, px, Div};

use crate::ui::launcher::RowColours;

/// The room the foot takes at the window's bottom: a capsule and the margin under it, plus the
/// gap a list keeps above the capsules.
pub const FOOT_ROOM: f32 = 46.0;
/// A capsule: its height, its corners, its margin from the window's bottom and side edges, the
/// inset its controls sit at, and the gap between two capsules' contents.
pub const CAPSULE_HEIGHT: f32 = 30.0;
pub const CAPSULE_RADIUS: f32 = 15.0;
pub const CAPSULE_EDGE: f32 = 8.0;
pub const CAPSULE_PAD: f32 = 3.0;
pub const CAPSULE_GAP: f32 = 4.0;
/// A control inside a capsule, concentric with it: [`CAPSULE_HEIGHT`] less [`CAPSULE_PAD`] both
/// sides, and [`CAPSULE_RADIUS`] less the same.
pub const CAPSULE_CONTROL_HEIGHT: f32 = CAPSULE_HEIGHT - 2.0 * CAPSULE_PAD;
pub const CAPSULE_CONTROL_RADIUS: f32 = CAPSULE_RADIUS - CAPSULE_PAD;
/// The side inset of plain words in a capsule.
pub const CAPSULE_WORDS_INSET: f32 = 9.0;

/// How far above the window's bottom a popover opened from the foot sits.
pub const fn foot_anchor() -> f32 {
    FOOT_ROOM
}

/// The row the two capsules are laid out in: the left one first, the right one pushed to the
/// right edge, the left giving way first when the window is narrow.
pub fn row() -> Div {
    div()
        .debug_selector(|| "foot-row".to_string())
        .h(px(CAPSULE_HEIGHT))
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(CAPSULE_EDGE))
}

/// A capsule: the popover's face and edge, its corners round, taking every press so nothing under
/// it is reached. The left capsule shrinks with the window; a capsule with nothing in it should
/// not be drawn.
pub fn capsule(colours: &RowColours, name: &'static str) -> gpui_kit::Stateful<Div> {
    div()
        .id(name)
        .debug_selector(move || name.to_string())
        .h(px(CAPSULE_HEIGHT))
        .min_w_0()
        .px(px(CAPSULE_PAD))
        .flex()
        .items_center()
        .gap(px(CAPSULE_GAP))
        .rounded(px(CAPSULE_RADIUS))
        .bg(colours.menu_fill)
        .border_1()
        .border_color(colours.menu_edge)
        .overflow_hidden()
        .block_mouse_except_scroll()
}

/// The left capsule: what the view is about. It gives way before the keys' capsule and never
/// takes more than half the foot, so a long status line ends there.
pub fn side(colours: &RowColours, name: &'static str) -> gpui_kit::Stateful<Div> {
    capsule(colours, name)
        .flex_shrink(1.)
        .max_w(gpui_kit::relative(SIDE_SHARE))
}

/// The most of the foot's width the left capsule takes.
pub const SIDE_SHARE: f32 = 0.5;

/// Plain words (or words and keycaps) set in a capsule at the height of its controls.
pub fn words() -> Div {
    div()
        .h(px(CAPSULE_CONTROL_HEIGHT))
        .min_w_0()
        .px(px(CAPSULE_WORDS_INSET - CAPSULE_PAD))
        .flex()
        .items_center()
        .gap(px(5.0))
        .whitespace_nowrap()
}

/// A view's foot as two capsules: `left` (what the view is about, its status) and `right` (the
/// keys it offers), each set as words in its capsule; `left` gives way first.
pub fn split_row(
    colours: &RowColours,
    (left_name, right_name): (&'static str, &'static str),
    left: impl IntoElement,
    right: impl IntoElement,
) -> Div {
    row()
        .child(side(colours, left_name).child(words().child(left)))
        .child(
            capsule(colours, right_name)
                .flex_none()
                .child(words().child(right)),
        )
}

/// The foot laid over the window's bottom, for the root list that runs on under it: `light` (the
/// bottom bevel's reflection) first, then the capsules.
pub fn band(light: Option<Div>, row: impl IntoElement) -> Div {
    div()
        .debug_selector(|| "foot".to_string())
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        .h(px(FOOT_ROOM))
        .children(light)
        .child(
            div()
                .absolute()
                .left(px(CAPSULE_EDGE))
                .right(px(CAPSULE_EDGE))
                .bottom(px(CAPSULE_EDGE))
                .child(row),
        )
}

/// The foot in a view's flow: its room kept clear below the body, the capsules floating in it.
pub fn spacer(row: impl IntoElement) -> Div {
    div()
        .debug_selector(|| "foot".to_string())
        .flex_none()
        .relative()
        .w_full()
        .h(px(FOOT_ROOM))
        .child(
            div()
                .absolute()
                .left(px(CAPSULE_EDGE))
                .right(px(CAPSULE_EDGE))
                .bottom(px(CAPSULE_EDGE))
                .child(row),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_control_sits_concentric_in_its_capsule() {
        assert_eq!(CAPSULE_CONTROL_HEIGHT + 2.0 * CAPSULE_PAD, CAPSULE_HEIGHT);
        assert_eq!(CAPSULE_CONTROL_RADIUS + CAPSULE_PAD, CAPSULE_RADIUS);
        assert_eq!(CAPSULE_RADIUS * 2.0, CAPSULE_HEIGHT);
    }

    #[test]
    fn the_foot_room_holds_a_capsule_and_its_margins() {
        assert!(FOOT_ROOM >= CAPSULE_HEIGHT + 2.0 * CAPSULE_EDGE);
    }
}
