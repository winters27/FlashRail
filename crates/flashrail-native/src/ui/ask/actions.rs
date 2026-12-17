//! Quiet message actions, turn notes and silent-thinking provenance lines.

use flashrail_core::ai::catalog::words;
use gpui_kit::{
    div, prelude::*, px, AnyElement, Div, ElementId, Role, SharedString, Stateful,
};

use crate::ui::settings::tokens::SettingsTokens;
use crate::ui::theme;

const ACTION_HEIGHT: f32 = 22.0;
const ACTION_PAD: f32 = 8.0;
const ACTION_RADIUS: f32 = 5.0;
const ACTION_GAP: f32 = 4.0;
const ACTION_TEXT: f32 = 11.0;
const NOTE_TEXT: f32 = 12.0;
const NOTE_LINE: f32 = 18.0;
const NOTE_GAP: f32 = 6.0;
const NOTE_GLYPH: f32 = 12.0;
const NOTE_GLYPH_PAD_TOP: f32 = 3.0;
const THOUGHT_TEXT: f32 = 12.0;
const THOUGHT_PIP: f32 = 4.0;
const THOUGHT_GAP: f32 = 8.0;

/// A borderless quiet message action (Copy, Edit, Again) tinted with `fill_2` on hover.
pub fn quiet_action(
    id: impl Into<ElementId>,
    selector: String,
    label: impl Into<SharedString>,
    icon: Option<AnyElement>,
    hovered: bool,
    copied: bool,
    t: &SettingsTokens,
) -> Stateful<Div> {
    let label: SharedString = label.into();
    div()
        .id(id)
        .debug_selector(move || selector.clone())
        .role(Role::Button)
        .aria_label(label.clone())
        .h(px(ACTION_HEIGHT))
        .px(px(ACTION_PAD))
        .rounded(px(ACTION_RADIUS))
        .bg(if hovered {
            theme::fill_2(t.light)
        } else {
            gpui_kit::transparent_black()
        })
        .flex()
        .items_center()
        .gap(px(ACTION_GAP))
        .cursor_pointer()
        .text_size(px(ACTION_TEXT))
        .text_color(if copied {
            t.success_text
        } else if hovered {
            t.text_primary
        } else {
            t.text_secondary
        })
        .children(icon)
        .child(label)
}

/// A muted sentence shown beneath an answer, such as an effort fallback or stop reason.
pub fn note_line(
    idx: usize,
    words: &str,
    t: &SettingsTokens,
    icons: &mut crate::ui::icons::Icons,
) -> AnyElement {
    let glyph = crate::ui::extension::icon::render_phosphor_mark(
        "info",
        NOTE_GLYPH,
        t.text_muted,
        t.light,
        icons,
    );
    div()
        .id(("ask-turn-note", idx))
        .debug_selector(move || format!("ask-turn-note-{idx}"))
        .w_full()
        .flex()
        .items_start()
        .gap(px(NOTE_GAP))
        .text_size(px(NOTE_TEXT))
        .line_height(px(NOTE_LINE))
        .text_color(t.text_muted)
        .when_some(glyph, |row, mark| {
            row.child(div().flex_none().pt(px(NOTE_GLYPH_PAD_TOP)).child(mark))
        })
        .child(div().flex_1().min_w_0().child(words.to_string()))
        .into_any_element()
}

/// A closed provenance line for a turn that thought without streaming its reasoning.
pub fn thought_line(turn_key: usize, part_idx: usize, ms: u64, t: &SettingsTokens) -> AnyElement {
    div()
        .id((
            "ask-thought-line",
            turn_key.wrapping_mul(64).wrapping_add(part_idx),
        ))
        .debug_selector(|| "ask-thought-line".to_string())
        .flex()
        .items_center()
        .gap(px(THOUGHT_GAP))
        .text_size(px(THOUGHT_TEXT))
        .text_color(t.text_muted)
        .child(
            div()
                .size(px(THOUGHT_PIP))
                .flex_none()
                .rounded(px(THOUGHT_PIP))
                .bg(t.accent.opacity(0.7)),
        )
        .child(words::thought_for(ms))
        .into_any_element()
}
