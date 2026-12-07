//! Text to Speech panel (6 `RowAnchor`s).
//!
//! Switches between System SAPI, OpenAI-compatible HTTP speech endpoints, and
//! offline Piper neural voices with live download progress bars, sample
//! playback, and native GPUI masked API key input.

use flashrail_core::tts::Engine;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, Context, Div, FontWeight, IntoElement, ParentElement, SharedString, Styled,
};

use crate::ui::guard::polled;
use crate::ui::settings::controls::{
    confirm_button, notice_banner, section, segmented, text_field, SegmentedOption, CONTROL_RADIUS,
    ROW_PAD_X,
};
use crate::ui::settings::panels;
use crate::ui::settings::search::RowAnchor;
use crate::ui::settings::SettingsView;

const SAMPLE_TEXT: &str = "Flashrail reads your selection aloud with this voice.";

fn format_mb(bytes: u64) -> String {
    let mb = bytes as f64 / (1024.0 * 1024.0);
    format!("{mb:.0} MB")
}

/// Renders the Text to Speech panel with all 6 `RowAnchor`s painted cleanly.
pub fn render(
    view: &SettingsView,
    narrow: bool,
    compact: bool,
    cx: &mut Context<SettingsView>,
) -> Div {
    let t = view.tokens;
    let tts = &view.prefs.tts;
    let is_http = tts.engine == Engine::Http;
    let is_piper = tts.engine == Engine::Piper;

    let engine_val = match tts.engine {
        Engine::System => "system",
        Engine::Http => "http",
        Engine::Piper => "piper",
    };
    let engine_opts = [
        SegmentedOption {
            value: "system".into(),
            label: "System".into(),
        },
        SegmentedOption {
            value: "http".into(),
            label: "HTTP".into(),
        },
        SegmentedOption {
            value: "piper".into(),
            label: "Offline Piper".into(),
        },
    ];
    let e_engine = cx.entity().downgrade();
    let e_listen = cx.entity().downgrade();
    let engine_row = view.row_anchor(
        RowAnchor::TtsEngine,
        "Which voice reads",
        Some("System uses built-in Windows voices; HTTP speaks /v1/audio/speech; Offline Piper runs neural voices locally.".into()),
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(segmented(
                "tts-engine",
                &engine_opts,
                engine_val,
                false,
                &t,
                move |chosen, _, cx| {
                    let next = match chosen.as_ref() {
                        "http" => Engine::Http,
                        "piper" => Engine::Piper,
                        _ => Engine::System,
                    };
                    if let Some(v) = e_engine.upgrade() {
                        v.update(cx, |view, cx| {
                            view.update_prefs(|p| p.tts.engine = next, cx);
                        });
                    }
                },
            ))
            .child(view.panel_button("tts-listen-sample", "Listen", move |_, cx| {
                if let Some(v) = e_listen.upgrade() {
                    v.update(cx, |view, cx| {
                        view.flush_tts_fields(cx);
                        let brain = view.brain.clone();
                        cx.spawn(async move |weak, cx| {
                            polled("settings tts speak sample", async move {
                                let res = brain.speak_sample(SAMPLE_TEXT.to_string()).await;
                                let _ = weak.update(cx, |view, cx| {
                                    view.panels.tts_error = res.err().map(SharedString::from);
                                    cx.notify();
                                });
                            })
                            .await
                        })
                        .detach();
                    });
                }
            }))
            .into_any_element(),
        narrow,
        false,
    );

    let mut engine_rows = vec![engine_row.into_any_element()];
    if let Some(err) = view.panels.tts_error.clone() {
        engine_rows.push(
            div()
                .w_full()
                .px(px(ROW_PAD_X))
                .pb(px(10.0))
                .child(notice_banner(err, true, &t))
                .into_any_element(),
        );
    }

    let engine_section = section(
        "Voice engine",
        Some("Choose how Flashrail reads selected text or clipboard items aloud.".into()),
        engine_rows,
        &t,
    );

    // --------------------------------------------------------- HTTP TTS fields
    let e_save_voice = cx.entity().downgrade();
    let voice_row = view.row_anchor(
        RowAnchor::TtsVoice,
        "Voice",
        Some("Voice name sent to the HTTP speech endpoint (e.g. alloy, nova, shimmer).".into()),
        div()
            .when(narrow || compact, |d| d.w_full())
            .when(!(narrow || compact), |d| d.w(px(280.0)))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(div().flex_1().min_w_0().w_full().child(text_field(
                "tts-voice-input",
                &view.panels.tts_voice_input,
                true,
                !is_http,
                None,
                None,
                &t,
                None,
            )))
            .when(is_http && view.panels.tts_dirty, |d| {
                d.child(view.panel_button("tts-save-voice", "Save", move |_, cx| {
                    if let Some(v) = e_save_voice.upgrade() {
                        v.update(cx, |view, cx| view.flush_tts_fields(cx));
                    }
                }))
            })
            .into_any_element(),
        narrow || compact,
        !is_http,
    );

    let e_save_addr = cx.entity().downgrade();
    let address_row = view.row_anchor(
        RowAnchor::TtsAddress,
        "Address",
        Some("Base URL for any OpenAI-compatible /v1/audio/speech server (e.g. https://api.openai.com/v1 or local Kokoro).".into()),
        div()
            .when(narrow || compact, |d| d.w_full())
            .when(!(narrow || compact), |d| d.w(px(340.0)))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(div().flex_1().min_w_0().w_full().child(text_field(
                "tts-address-input",
                &view.panels.tts_address_input,
                true,
                !is_http,
                None,
                view.panels.tts_address_error.clone(),
                &t,
                None,
            )))
            .when(is_http && view.panels.tts_dirty, |d| {
                d.child(view.panel_button("tts-save-addr", "Save", move |_, cx| {
                    if let Some(v) = e_save_addr.upgrade() {
                        v.update(cx, |view, cx| view.flush_tts_fields(cx));
                    }
                }))
            })
            .into_any_element(),
        narrow || compact,
        !is_http,
    );

    let e_toggle_key = cx.entity().downgrade();
    let e_save_key = cx.entity().downgrade();
    let key_row = view.row_anchor(
        RowAnchor::TtsKey,
        "API key",
        Some(
            "Sealed with Windows DPAPI before writing to disk. Optional for local speech servers."
                .into(),
        ),
        div()
            .when(narrow || compact, |d| d.w_full())
            .when(!(narrow || compact), |d| d.w(px(340.0)))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(div().flex_1().min_w_0().w_full().child(text_field(
                "tts-key-reveal",
                &view.panels.tts_key_input,
                true,
                !is_http,
                Some(view.panels.tts_key_revealed),
                None,
                &t,
                Some(Box::new(move |window, cx| {
                    if let Some(v) = e_toggle_key.upgrade() {
                        v.update(cx, |view, cx| {
                            let next = !view.panels.tts_key_revealed;
                            view.panels.tts_key_revealed = next;
                            view.panels
                                .tts_key_input
                                .update(cx, |f, cx| f.set_masked(!next, window, cx));
                            cx.notify();
                        });
                    }
                })),
            )))
            .when(is_http && view.panels.tts_dirty, |d| {
                d.child(view.panel_button("tts-save-key", "Save", move |_, cx| {
                    if let Some(v) = e_save_key.upgrade() {
                        v.update(cx, |view, cx| view.flush_tts_fields(cx));
                    }
                }))
            })
            .into_any_element(),
        narrow || compact,
        !is_http,
    );

    let e_save_model = cx.entity().downgrade();
    let model_row = view.row_anchor(
        RowAnchor::TtsModel,
        "Model",
        Some("Model ID passed to the HTTP speech server (e.g. gpt-4o-mini-tts or tts-1).".into()),
        div()
            .when(narrow || compact, |d| d.w_full())
            .when(!(narrow || compact), |d| d.w(px(280.0)))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(div().flex_1().min_w_0().w_full().child(text_field(
                "tts-model-input",
                &view.panels.tts_model_input,
                true,
                !is_http,
                None,
                None,
                &t,
                None,
            )))
            .when(is_http && view.panels.tts_dirty, |d| {
                d.child(view.panel_button("tts-save-model", "Save", move |_, cx| {
                    if let Some(v) = e_save_model.upgrade() {
                        v.update(cx, |view, cx| view.flush_tts_fields(cx));
                    }
                }))
            })
            .into_any_element(),
        narrow || compact,
        !is_http,
    );

    let http_section = section(
        "HTTP voice service",
        Some("Used only when Which voice reads is set to HTTP.".into()),
        vec![
            address_row.into_any_element(),
            key_row.into_any_element(),
            model_row.into_any_element(),
            voice_row.into_any_element(),
        ],
        &t,
    );

    // --------------------------------------------------- Offline Piper catalog
    let offline_header = view.row_anchor(
        RowAnchor::TtsOfflineVoices,
        "Offline voices",
        Some(if is_piper {
            format!("Active offline voice: {}", tts.piper_voice).into()
        } else {
            "Neural voices downloaded on demand. Switch Which voice reads to Offline Piper to use one.".into()
        }),
        div()
            .text_size(px(12.0))
            .text_color(t.text_muted)
            .child(format!("{} available", view.panels.piper_voices.len()))
            .into_any_element(),
        narrow,
        false,
    );

    let mut voice_cards = div()
        .w_full()
        .px(px(ROW_PAD_X))
        .pb(px(14.0))
        .flex()
        .flex_col()
        .gap(px(8.0));

    if let Some(dl) = &view.panels.voice_download {
        let pct = (dl.fraction.clamp(0.0, 1.0) * 100.0).round() as u32;
        voice_cards = voice_cards.child(
            div()
                .w_full()
                .p(px(10.0))
                .rounded(px(CONTROL_RADIUS))
                .bg(t.control_bg)
                .border_1()
                .border_color(t.focus_ring)
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_size(px(12.0))
                        .text_color(t.text_primary)
                        .child(dl.stage.clone())
                        .child(format!("{pct}%")),
                )
                .child(
                    div()
                        .w_full()
                        .h(px(4.0))
                        .rounded(px(2.0))
                        .bg(t.control_border)
                        .child(
                            div()
                                .h_full()
                                .w(gpui_kit::relative(dl.fraction.clamp(0.0, 1.0) as f32))
                                .rounded(px(2.0))
                                .bg(t.focus_ring),
                        ),
                ),
        );
    }

    for v in &view.panels.piper_voices {
        let active_voice = is_piper && tts.piper_voice == v.id;
        let vid_use = v.id.clone();
        let vid_listen = v.id.clone();
        let vid_install = v.id.clone();
        let vid_rm = v.id.clone();
        let e_use = cx.entity().downgrade();
        let e_sample = cx.entity().downgrade();
        let e_inst = cx.entity().downgrade();
        let e_rm = cx.entity().downgrade();

        let mut actions = div().flex().flex_wrap().items_center().gap(px(6.0));
        if v.installed {
            if !active_voice {
                actions = actions.child(view.panel_button(
                    SharedString::from(format!("tts-piper-use-{}", v.id)),
                    "Use",
                    move |_, cx| {
                        let id = vid_use.clone();
                        if let Some(v) = e_use.upgrade() {
                            v.update(cx, |view, cx| {
                                view.update_prefs(
                                    |p| {
                                        p.tts.engine = Engine::Piper;
                                        p.tts.piper_voice = id;
                                    },
                                    cx,
                                );
                            });
                        }
                    },
                ));
            }
            actions = actions
                .child(view.panel_button(
                    SharedString::from(format!("tts-piper-listen-{}", v.id)),
                    "Listen",
                    move |_, cx| {
                        let id = vid_listen.clone();
                        if let Some(v) = e_sample.upgrade() {
                            v.update(cx, |view, cx| {
                                let brain = view.brain.clone();
                                cx.spawn(async move |weak, cx| {
                                    polled("settings piper sample", async move {
                                        let res = brain
                                            .speak_piper_sample(id, SAMPLE_TEXT.to_string())
                                            .await;
                                        let _ = weak.update(cx, |view, cx| {
                                            view.panels.tts_error =
                                                res.err().map(SharedString::from);
                                            cx.notify();
                                        });
                                    })
                                    .await
                                })
                                .detach();
                            });
                        }
                    },
                ))
                .child({
                    let rm_key = format!("tts-piper-remove-{}", v.id);
                    let armed = view.is_action_armed(&rm_key);
                    confirm_button(
                        SharedString::from(format!("tts-piper-remove-{}", v.id)),
                        "Remove",
                        "Remove voice?",
                        armed,
                        &t,
                        move |_, cx| {
                            let id = vid_rm.clone();
                            let key = rm_key.clone();
                            if let Some(v) = e_rm.upgrade() {
                                v.update(cx, |view, cx| {
                                    if view.confirm_or_arm(&key, cx) {
                                        let brain = view.brain.clone();
                                        cx.spawn(async move |weak, cx| {
                                            polled("settings piper remove", async move {
                                                let res = brain.remove_piper_voice(id).await;
                                                let _ = weak.update(cx, |view, cx| {
                                                    if let Err(err) = res {
                                                        view.panels.tts_error = Some(err.into());
                                                    }
                                                    panels::refresh_tts(view, cx);
                                                });
                                            })
                                            .await
                                        })
                                        .detach();
                                    }
                                });
                            }
                        },
                    )
                });
        } else {
            actions = actions.child(view.panel_button(
                SharedString::from(format!("tts-piper-install-{}", v.id)),
                format!("Install ({})", format_mb(v.bytes)),
                move |_, cx| {
                    let id = vid_install.clone();
                    if let Some(v) = e_inst.upgrade() {
                        v.update(cx, |view, cx| {
                            let brain = view.brain.clone();
                            cx.spawn(async move |weak, cx| {
                                polled("settings piper install", async move {
                                    let res = brain.install_piper_voice(id).await;
                                    let _ = weak.update(cx, |view, cx| {
                                        view.panels.voice_download = None;
                                        if let Err(err) = res {
                                            view.panels.tts_error = Some(err.into());
                                        }
                                        panels::refresh_tts(view, cx);
                                    });
                                })
                                .await
                            })
                            .detach();
                        });
                    }
                },
            ));
        }

        voice_cards = voice_cards.child(
            div()
                .w_full()
                .px(px(12.0))
                .py(px(10.0))
                .rounded(px(CONTROL_RADIUS))
                .bg(t.control_bg)
                .border_1()
                .border_color(if active_voice {
                    t.focus_ring
                } else {
                    t.control_border
                })
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.text_primary)
                                .child(if active_voice {
                                    format!("{} ({}) - Active", v.label, v.locale)
                                } else {
                                    format!("{} ({})", v.label, v.locale)
                                }),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.text_muted)
                                .child(v.note.clone()),
                        ),
                )
                .child(actions),
        );
    }

    let piper_section = section(
        "Offline Piper voices",
        Some("Runs locally with zero API keys and zero network traffic after download.".into()),
        vec![
            offline_header.into_any_element(),
            voice_cards.into_any_element(),
        ],
        &t,
    );

    div()
        .w_full()
        .flex()
        .flex_col()
        .child(engine_section)
        .child(http_section)
        .child(piper_section)
}
