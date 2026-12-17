//! The composer's model-and-effort chip: borderless, meta ink at the composer's size,
//! tinted with `fill_2` on hover and focus, with the model name truncating before the effort word.

use flashrail_core::ai::catalog::words;
use gpui_kit::{div, prelude::*, px, AnyElement, Div, FocusHandle, Role, Stateful};

use crate::ui::settings::tokens::SettingsTokens;
use crate::ui::theme;

const CHIP_HEIGHT: f32 = 24.0;
const CHIP_RADIUS: f32 = 24.0;
const CHIP_TEXT: f32 = 13.0;
const CHIP_GAP: f32 = 6.0;
const CHIP_PAD_READY: f32 = 6.0;
const CHIP_PAD_EMPTY: f32 = 8.0;
const CHIP_PAD_RIGHT: f32 = 8.0;
const CHIP_MIN_WIDTH: f32 = 72.0;
const CHIP_MAX_WIDTH: f32 = 280.0;

/// Style contract for the composer chip: no outline or border, `fill_2` on hover and focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChipStyle {
    pub has_outline: bool,
    pub has_border: bool,
    pub hover_fill: bool,
    pub focus_fill: bool,
}

/// Returns the composer chip's visual contract.
pub fn chip_style() -> ChipStyle {
    ChipStyle {
        has_outline: false,
        has_border: false,
        hover_fill: true,
        focus_fill: true,
    }
}

/// Formats the chip label: `{model} · {effort}` when `effort` is non-empty, else `{model}`.
pub fn chip_label(model: &str, effort: &str) -> String {
    if effort.is_empty() {
        model.to_string()
    } else {
        format!("{model} \u{b7} {effort}")
    }
}

/// Inputs for rendering the composer's model-and-effort chip.
pub struct ChipView<'a> {
    pub key: &'static str,
    pub model: String,
    pub effort: String,
    pub mark: Option<AnyElement>,
    pub tokens: &'a SettingsTokens,
    pub focus: &'a FocusHandle,
    pub hovered: bool,
    pub focused: bool,
    pub ready: bool,
    pub bounds_tracker: AnyElement,
    pub tip: Option<AnyElement>,
}

/// Builds the composer's model-and-effort chip without an outline.
pub fn chip(view: ChipView<'_>) -> Stateful<Div> {
    let style = chip_style();
    let t = view.tokens;
    let lit = (view.hovered && style.hover_fill) || (view.focused && style.focus_fill);
    let ink = if (view.hovered || view.focused) && view.ready {
        t.text_primary
    } else {
        t.text_secondary
    };
    let key = view.key;
    let mut el = div()
        .id(key)
        .debug_selector(move || key.to_string())
        .role(Role::Button)
        .aria_label(words::chip_tooltip())
        .track_focus(view.focus)
        .tab_index(0)
        .relative()
        .h(px(CHIP_HEIGHT))
        .min_w(px(CHIP_MIN_WIDTH))
        .max_w(px(CHIP_MAX_WIDTH))
        .flex_shrink(1.0)
        .rounded(px(CHIP_RADIUS))
        .pl(px(if view.ready {
            CHIP_PAD_READY
        } else {
            CHIP_PAD_EMPTY
        }))
        .pr(px(CHIP_PAD_RIGHT))
        .flex()
        .items_center()
        .gap(px(CHIP_GAP))
        .cursor_pointer()
        .when(lit, |chip| chip.bg(theme::fill_2(t.light)))
        .text_size(px(CHIP_TEXT))
        .text_color(ink)
        .child(view.bounds_tracker)
        .children(view.mark)
        .child(
            div()
                .debug_selector(|| "ask-whom-model".to_string())
                .min_w_0()
                .flex_shrink(1.0)
                .truncate()
                .child(view.model),
        )
        .when(!view.effort.is_empty(), |chip| {
            chip.child(div().flex_none().child("\u{b7}")).child(
                div()
                    .debug_selector(|| "ask-whom-effort".to_string())
                    .flex_none()
                    .whitespace_nowrap()
                    .child(view.effort),
            )
        })
        .children(view.tip);
    if style.has_outline {
        el = el.shadow(vec![crate::ui::glaze::shadow(
            theme::fill_2(t.light),
            0.,
            0.,
            0.,
            1.,
            true,
        )]);
    }
    if style.has_border {
        el = el.border_1().border_color(theme::hairline(t.light));
    }
    el
}
