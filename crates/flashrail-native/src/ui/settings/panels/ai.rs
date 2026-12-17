//! AI Chat panel.
//!
//! Your AI keys and Spending (`ai_keys`), standing Instructions, then the SearXNG web search
//! address and the Windows Hello approval gate with live enrollment status.

use flashrail_core::ai::catalog::Service;
use flashrail_core::ai::provider::Provider;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, Context, Div, InteractiveElement, IntoElement, ParentElement, SharedString, Styled,
};

use crate::ui::settings::controls::{notice_banner, section, text_field, toggle, ROW_PAD_X};
use crate::ui::settings::panels::ai_keys;
use crate::ui::settings::search::RowAnchor;
use crate::ui::settings::text_area::text_area;
use crate::ui::settings::SettingsView;

const HINT_TEXT: f32 = 11.5;
const HINT_LINE: f32 = 16.0;
const FIELD_PAD_Y: f32 = 12.0;
const STACK_GAP: f32 = 8.0;
const FOOTER_HEIGHT: f32 = 30.0;
const FOOTER_GAP: f32 = 12.0;
const SEARX_WIDTH: f32 = 340.0;
const BANNER_PAD_B: f32 = 14.0;

/// Validates an optional AI endpoint URL (`http://` or `https://`).
pub fn validate_http_url(raw: &str, label: &str) -> Option<SharedString> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        None
    } else {
        Some(format!("{label} must start with https:// or http://.").into())
    }
}

/// Returns the active provider selected in `prefs.ai` (falling back to the sole
/// configured provider if `prefs.ai.provider` is empty).
pub fn active_provider(ai: &flashrail_core::preferences::Ai) -> Option<&Provider> {
    if !ai.provider.is_empty() {
        if let Some(found) = ai.providers.iter().find(|p| p.id == ai.provider) {
            return Some(found);
        }
    }
    if ai.providers.len() == 1 {
        ai.providers.first()
    } else {
        None
    }
}

/// Renders the AI Chat panel.
pub fn render(
    view: &mut SettingsView,
    narrow: bool,
    compact: bool,
    cx: &mut Context<SettingsView>,
) -> Div {
    let t = view.tokens;
    let ai = view.prefs.ai.clone();
    let can_open_ask = view.brain.can_open_ask();

    let keys = ai_keys::render(view, narrow, compact, cx);

    let counter = view.panels.ai.instructions.counter(cx);
    let instructions_dirty = view.panels.ai.instructions.dirty;
    let instructions_saved = view.panels.ai.instructions.saved_flash;
    let has_claude_code = ai
        .providers
        .iter()
        .any(|p| Service::of(p) == Service::ClaudeCode)
        || view
            .panels
            .ai
            .cards
            .iter()
            .any(|c| c.service == Service::ClaudeCode);
    let e_save_inst = cx.entity().downgrade();
    let instructions_footer = div()
        .w_full()
        .min_h(px(FOOTER_HEIGHT))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(FOOTER_GAP))
        .debug_selector(|| "ai-instructions-footer".to_string())
        .child(
            div()
                .flex_1()
                .min_w_0()
                .when(has_claude_code, |d| {
                    d.child(
                        div()
                            .debug_selector(|| "ai-instructions-claude-code".to_string())
                            .text_size(px(HINT_TEXT))
                            .line_height(px(HINT_LINE))
                            .text_color(t.text_muted)
                            .child("Claude Code uses its own CLAUDE.md instead."),
                    )
                }),
        )
        .child(
            div()
                .flex_none()
                .when(instructions_dirty, |d| {
                    d.child(
                        div()
                            .flex_none()
                            .debug_selector(|| "ai-save-instructions".to_string())
                            .child(view.panel_button(
                                "ai-instructions-save",
                                "Save",
                                move |_, cx| {
                                    if let Some(v) = e_save_inst.upgrade() {
                                        v.update(cx, |view, cx| {
                                            ai_keys::save_instructions(view, cx)
                                        });
                                    }
                                },
                            )),
                    )
                })
                .when(!instructions_dirty && instructions_saved, |d| {
                    d.child(
                        div()
                            .debug_selector(|| "ai-instructions-saved".to_string())
                            .text_size(px(HINT_TEXT))
                            .line_height(px(HINT_LINE))
                            .text_color(t.text_muted)
                            .child("Saved"),
                    )
                }),
        );
    let instructions_row = div()
        .w_full()
        .px(px(ROW_PAD_X))
        .py(px(FIELD_PAD_Y))
        .flex()
        .flex_col()
        .gap(px(STACK_GAP))
        .debug_selector(|| "ai-instructions-section".to_string())
        .child(text_area(
            "ai-instructions",
            &view.panels.ai.instructions.input,
            false,
            counter.map(SharedString::from),
            view.panels.ai.instructions.error.clone(),
            &t,
        ))
        .child(instructions_footer);
    let instructions_section = view.anchor_block(
        RowAnchor::AiInstructions,
        section(
            "Instructions",
            Some("AI Chat and Quick AI keep these in mind in every answer.".into()),
            vec![instructions_row.into_any_element()],
            &t,
        ),
    );

    let e_save_searx = cx.entity().downgrade();
    let searx_row = view.row_anchor(
        RowAnchor::AiSearxng,
        "SearXNG address",
        Some("Optional SearXNG URL for web search.".into()),
        div()
            .when(narrow || compact, |d| d.w_full())
            .when(!(narrow || compact), |d| d.w(px(SEARX_WIDTH)))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(STACK_GAP))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .w_full()
                    .debug_selector(|| "ai-searxng-input".to_string())
                    .child(text_field(
                        "ai-searxng-input",
                        &view.panels.ai_searxng_input,
                        true,
                        false,
                        None,
                        view.panels.ai_searxng_error.clone(),
                        &t,
                        None,
                    )),
            )
            .when(view.panels.ai_searxng_dirty, |d| {
                d.child(view.panel_button("ai-save-searxng", "Save", move |_, cx| {
                    if let Some(v) = e_save_searx.upgrade() {
                        v.update(cx, |view, cx| view.flush_ai_fields(cx));
                    }
                }))
            })
            .into_any_element(),
        narrow || compact,
        false,
    );

    let hello_hint = match &view.panels.ai_hello {
        Some(h) if h.ready => {
            "Windows Hello is enrolled on this PC. Running commands or writing files will ask for your fingerprint, face, or PIN.".to_string()
        }
        Some(h) => format!(
            "Windows Hello is not enrolled here ({}). Heavy actions fall back to an interactive approval card.",
            h.why.as_deref().unwrap_or("unavailable")
        ),
        None => "Checking Windows Hello availability on this machine...".to_string(),
    };
    let e_hello = cx.entity().downgrade();
    let hello_row = view.row_anchor(
        RowAnchor::AiWindowsHello,
        "Windows Hello to run a command or write a file",
        Some(hello_hint.into()),
        toggle(
            "ai-windows-hello",
            ai.hello_for_heavy_actions,
            false,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_hello.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.ai.hello_for_heavy_actions = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let safety_section = section(
        "Web search & safety",
        Some("Optional search endpoint and biometric confirmation for destructive actions.".into()),
        vec![searx_row.into_any_element(), hello_row.into_any_element()],
        &t,
    );

    div()
        .w_full()
        .flex()
        .flex_col()
        .when(!can_open_ask, |this| {
            this.child(div().w_full().pb(px(BANNER_PAD_B)).child(notice_banner(
                "The AI Chat window is not in the native app yet. Providers and keys saved here carry over when it arrives.",
                false,
                &t,
            )))
        })
        .child(keys)
        .child(instructions_section)
        .child(safety_section)
}
