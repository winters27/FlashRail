//! Multi-line text field matching Settings' text field well and tokens.

use gpui_kit::base::input::{Textarea, TextareaState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, Div, Entity, InteractiveElement, IntoElement, ParentElement, SharedString, Styled,
};

use crate::ui::settings::tokens::{SettingsTokens, CONTROL_RADIUS};

const INPUT_TEXT: f32 = 12.5;
const INPUT_LINE: f32 = 18.0;
const HELPER_TEXT: f32 = 11.5;
const HELPER_LINE: f32 = 16.0;
const PAD_X: f32 = 9.0;
const PAD_Y: f32 = 7.0;
const GAP: f32 = 4.0;

/// Multi-line text field styled with Settings' well and tokens.
pub fn text_area(
    id: &'static str,
    state: &Entity<TextareaState>,
    disabled: bool,
    helper: Option<SharedString>,
    error: Option<SharedString>,
    tokens: &SettingsTokens,
) -> Div {
    let well = div()
        .w_full()
        .min_w_0()
        .px(px(PAD_X))
        .py(px(PAD_Y))
        .rounded(px(CONTROL_RADIUS))
        .bg(if disabled {
            tokens.switch_disabled_track
        } else {
            tokens.control_bg
        })
        .border_1()
        .border_color(if error.is_some() && !disabled {
            tokens.danger_accent
        } else {
            tokens.control_border
        })
        .text_size(px(INPUT_TEXT))
        .line_height(px(INPUT_LINE))
        .text_color(if disabled {
            tokens.text_muted
        } else {
            tokens.text_primary
        })
        .debug_selector(move || id.to_string())
        .child(if disabled {
            div()
                .w_full()
                .text_color(tokens.text_muted)
                .child("Disabled")
                .into_any_element()
        } else {
            div()
                .w_full()
                .min_w_0()
                .child(Textarea::new(state))
                .into_any_element()
        });

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(GAP))
        .child(well)
        .when_some(error, |this, msg| {
            this.child(
                div()
                    .debug_selector(move || format!("{id}-error"))
                    .text_size(px(HELPER_TEXT))
                    .line_height(px(HELPER_LINE))
                    .text_color(tokens.danger_text)
                    .child(msg),
            )
        })
        .when_some(helper, |this, msg| {
            this.child(
                div()
                    .debug_selector(move || format!("{id}-helper"))
                    .text_size(px(HELPER_TEXT))
                    .line_height(px(HELPER_LINE))
                    .text_color(tokens.text_muted)
                    .child(msg),
            )
        })
}
