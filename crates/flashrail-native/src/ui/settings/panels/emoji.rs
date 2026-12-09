//! Emoji Settings panel: 6 Unicode hand skin-tone swatches, Enter primary
//! action (`Paste it` / `Copy it`), and honest local learning description.

use flashrail_core::emoji::{Primary as EmojiPrimary, Tone};
use gpui_kit::{div, prelude::*, px, ClickEvent, Context, Div, SharedString};

use crate::ui::guard::guard;
use crate::ui::settings::controls::{notice_banner, section, segmented, SegmentedOption};
use crate::ui::settings::search::RowAnchor;
use crate::ui::settings::tokens::CONTROL_RADIUS;
use crate::ui::settings::SettingsView;

/// Renders the Emoji panel with all 3 `RowAnchor`s painted cleanly.
pub fn render(view: &SettingsView, narrow: bool, cx: &mut Context<SettingsView>) -> Div {
    let t = view.tokens;
    let emoji = view.prefs.emoji;

    let mut swatches = div().flex().flex_wrap().items_center().gap(px(6.0));
    for (idx, tone) in Tone::ALL.into_iter().enumerate() {
        let chosen = emoji.tone == tone;
        let hover_key = SharedString::from(format!("emoji-tone-{idx}"));
        let hovered = view.is_hovered(hover_key.as_ref());
        let hover_clone = hover_key.clone();
        let glyph = view
            .panels
            .emoji_tones
            .iter()
            .find(|c| c.id == tone)
            .map(|c| c.swatch.clone())
            .unwrap_or_else(|| tone.swatch());

        swatches = swatches.child(
            div()
                .id(hover_key)
                .w(px(34.0))
                .h(px(34.0))
                .rounded(px(CONTROL_RADIUS))
                .bg(if chosen {
                    t.control_pressed
                } else if hovered {
                    t.control_hover
                } else {
                    t.control_bg
                })
                .border_1()
                .border_color(if chosen {
                    t.focus_ring
                } else if hovered {
                    t.control_border_lit
                } else {
                    t.control_border
                })
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(17.0))
                .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                    guard("settings emoji tone hover", || {
                        view.set_hovered(hover_clone.clone(), *over, cx)
                    })
                }))
                .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                    guard("settings emoji tone pick", || {
                        view.update_prefs(|p| p.emoji.tone = tone, cx);
                    })
                }))
                .child(glyph),
        );
    }

    let tone_row = view.row_anchor(
        RowAnchor::EmojiSkinTone,
        "Skin tone",
        Some("Applies to every emoji that supports skin-tone modifiers.".into()),
        swatches.into_any_element(),
        narrow,
        false,
    );

    let primary_val = match emoji.primary {
        EmojiPrimary::Paste => "paste",
        EmojiPrimary::Copy => "copy",
    };
    let primary_opts = [
        SegmentedOption {
            value: "paste".into(),
            label: "Paste it".into(),
        },
        SegmentedOption {
            value: "copy".into(),
            label: "Copy it".into(),
        },
    ];
    let e_primary = cx.entity().downgrade();
    let primary_row = view.row_anchor(
        RowAnchor::EmojiPrimary,
        "What Enter does",
        Some("Pasting inserts directly into your active app; copying leaves it on the clipboard for apps that block paste.".into()),
        segmented(
            "emoji-primary",
            &primary_opts,
            primary_val,
            false,
            &t,
            move |chosen, _, cx| {
                let primary = match chosen.as_ref() {
                    "copy" => EmojiPrimary::Copy,
                    _ => EmojiPrimary::Paste,
                };
                if let Some(v) = e_primary.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.emoji.primary = primary, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let learning_row = view.row_anchor(
        RowAnchor::EmojiLearning,
        "Learning what you call things",
        Some("FlashRail remembers which emoji you pick for a word so your phrasing ranks first next time. Stored locally; cleared when you forget usage history in Advanced.".into()),
        div()
            .text_size(px(12.0))
            .text_color(t.text_muted)
            .child("Local only")
            .into_any_element(),
        narrow,
        false,
    );

    let emoji_section = section(
        "Emoji",
        Some("Search emoji by name or shortcode and insert them wherever you are typing.".into()),
        vec![
            tone_row.into_any_element(),
            primary_row.into_any_element(),
            learning_row.into_any_element(),
        ],
        &t,
    );

    div()
        .w_full()
        .flex()
        .flex_col()
        .child(div().w_full().pb(px(14.0)).child(notice_banner(
            "Inline emoji search and Enter paste/copy run natively. The dedicated Emoji picker window is not in the native app yet.",
            false,
            &t,
        )))
        .child(emoji_section)
}
