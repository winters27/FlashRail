//! Appearance Settings panel: Visual ThemeCard gallery (Spectral + all 7 legacy
//! themes), Chroma, Font, Material (Backdrop / Depth / Glass / Visual Effects),
//! and Window layout controls with live re-skinning.

use std::rc::Rc;

use flashrail_core::preferences::{Backdrop, Effects, InterfaceFont, SummonOn, Theme, WindowMode};
use gpui_kit::{
    div, linear_color_stop, linear_gradient, prelude::*, px, AnyElement, ClickEvent, Context, Div,
    FontWeight, Hsla, SharedString,
};

use crate::ui::guard::guard;
use crate::ui::settings::controls::{
    focus_ring_shadows, register_kbd_control, section, section_bare, segmented, select_trigger,
    slider, toggle, top_bevel_shadow, SegmentedOption, SelectOption,
};
use crate::ui::settings::search::RowAnchor;
use crate::ui::settings::tokens::{CONTROL_RADIUS, SECTION_RADIUS};
use crate::ui::settings::SettingsView;
use crate::ui::theme;

/// Select key for the "Where it appears" monitor dropdown.
pub const SELECT_SUMMON_ON: &str = "appearance.summon_on";

struct ThemeMeta {
    id: Theme,
    key: &'static str,
    name: &'static str,
    note: &'static str,
}

const THEME_CARDS: [ThemeMeta; 8] = [
    ThemeMeta {
        id: Theme::Spectral,
        key: "spectral",
        name: "Spectral",
        note: "Smoked monochrome glass, prism-lit edge",
    },
    ThemeMeta {
        id: Theme::Frost,
        key: "frost",
        name: "Frost",
        note: "Neutral dark with blue-grey accent",
    },
    ThemeMeta {
        id: Theme::FrostLight,
        key: "frost-light",
        name: "Frost Light",
        note: "The same glass on a pale ground",
    },
    ThemeMeta {
        id: Theme::Oilslick,
        key: "oilslick",
        name: "Oilslick",
        note: "A faint iridescent wash",
    },
    ThemeMeta {
        id: Theme::Graphite,
        key: "graphite",
        name: "Graphite",
        note: "No hue anywhere",
    },
    ThemeMeta {
        id: Theme::Ember,
        key: "ember",
        name: "Ember",
        note: "Warm black, amber accent",
    },
    ThemeMeta {
        id: Theme::Moss,
        key: "moss",
        name: "Moss",
        note: "Cool green on deep charcoal",
    },
    ThemeMeta {
        id: Theme::Aberration,
        key: "aberration",
        name: "Aberration",
        note: "Warm and cool fringes, like a lens",
    },
];

/// Renders a miniature GPUI launcher preview card using the target theme's
/// real palette tokens from `ui::theme`.
fn render_theme_card(
    view: &SettingsView,
    meta: &ThemeMeta,
    selected: bool,
    named_only: bool,
    cx: &mut Context<SettingsView>,
) -> AnyElement {
    let t = view.tokens;
    let hover_key = SharedString::from(format!("appearance-theme-{}", meta.key));
    let is_hovered = view.is_hovered(hover_key.as_ref());

    // Derive miniature launcher colours directly from the real theme palette.
    let (bg, surface_row, border, text_hi, text_lo, matched, accent_bar) =
        if meta.id == Theme::Spectral {
            let s = theme::spectral();
            (
                s.surface,
                s.selected_fill,
                s.border,
                gpui_kit::rgb(0xF2F2F4).into(),
                gpui_kit::rgb(0xa4a4aa).into(),
                s.light,
                Some((s.fringe[0], s.fringe[3])),
            )
        } else {
            let p = theme::palette(meta.id);
            let bg: Hsla = gpui_kit::rgb(p.secondary).into();
            let row_sel = theme::accent(p, if p.light { 0.22 } else { 0.20 });
            let border = theme::hairline(p.light);
            let text_hi = theme::text(p.light);
            let text_lo = theme::text_muted(p.light);
            let matched = theme::matched(p);
            let accent_bar = match meta.id {
                Theme::Oilslick => Some((
                    gpui_kit::rgb(0x7FE7FF).into(),
                    gpui_kit::rgb(0xB9A8E8).into(),
                )),
                Theme::Aberration => Some((
                    gpui_kit::rgb(0x7FE7FF).into(),
                    gpui_kit::rgb(0xFF9F6E).into(),
                )),
                _ => None,
            };
            (bg, row_sel, border, text_hi, text_lo, matched, accent_bar)
        };

    let mini_row = |lit: bool, prefix: &'static str, rest: &'static str, kind: &'static str| {
        div()
            .w_full()
            .h(px(20.0))
            .px(px(6.0))
            .rounded(px(4.0))
            .bg(if lit {
                surface_row
            } else {
                gpui_kit::transparent_black()
            })
            .flex()
            .items_center()
            .justify_between()
            .gap(px(4.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .child(
                        div()
                            .w(px(10.0))
                            .h(px(10.0))
                            .rounded(px(2.5))
                            .bg(matched.opacity(0.28)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .text_size(px(10.0))
                            .child(
                                div()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(matched)
                                    .child(prefix),
                            )
                            .child(div().text_color(text_hi).child(rest)),
                    ),
            )
            .child(div().text_size(px(9.0)).text_color(text_lo).child(kind))
    };

    let mut preview = div()
        .relative()
        .w_full()
        .rounded(px(6.0))
        .bg(bg)
        .border_1()
        .border_color(border)
        .overflow_hidden()
        .p(px(7.0))
        .flex()
        .flex_col()
        .gap(px(3.0));

    if let Some((left, right)) = accent_bar {
        // Inset inside the 6 px corner radius so the prism highlight never clips
        // into jagged slivers at the rounded corners (W9-C4, Staple #13).
        preview = preview.child(
            div()
                .absolute()
                .top(px(1.0))
                .left(px(6.0))
                .right(px(6.0))
                .h(px(1.5))
                .rounded(px(1.0))
                .bg(linear_gradient(
                    90.0,
                    linear_color_stop(left.opacity(0.85), 0.0),
                    linear_color_stop(right.opacity(0.85), 1.0),
                )),
        );
    }

    preview = preview
        .child(
            div()
                .w_full()
                .pb(px(4.0))
                .mb(px(2.0))
                .border_b_1()
                .border_color(border)
                .text_size(px(10.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(text_hi)
                .child("te"),
        )
        .child(mini_row(true, "Te", "rminal", "App"))
        .child(mini_row(false, "Te", "xt Editor", "App"))
        .child(mini_row(false, "Te", "mplates", "Folder"));

    let target_theme = meta.id;
    let hover_clone = hover_key.clone();
    let card_bg = if t.light {
        if !selected && is_hovered {
            t.control_bg
        } else {
            t.section_bg
        }
    } else if selected {
        gpui_kit::rgb(0x252527).into()
    } else if is_hovered {
        t.control_hover
    } else {
        t.section_bg
    };
    let card = div()
        .id(hover_key)
        .w_full()
        .p(px(10.0))
        .rounded(px(SECTION_RADIUS))
        .bg(card_bg)
        .border_1()
        .border_color(if selected {
            t.focus_ring
        } else if is_hovered {
            t.control_border_lit
        } else {
            t.section_border
        })
        .shadow(vec![top_bevel_shadow(t.top_bevel)])
        .cursor_pointer()
        .flex()
        .flex_col()
        .gap(px(8.0));
    card.on_hover(cx.listener(move |view, over: &bool, _, cx| {
        guard("appearance theme card hover", || {
            view.set_hovered(hover_clone.clone(), *over, cx)
        })
    }))
    .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
        guard("appearance theme card click", || {
            view.update_prefs(|p| p.appearance.theme = target_theme, cx);
        })
    }))
    .child(preview)
    .child(
        div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(6.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(1.0))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(t.text_primary)
                            .child(meta.name),
                    )
                    .when(!named_only, |words| {
                        words.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.text_secondary)
                                .truncate()
                                .child(meta.note),
                        )
                    }),
            )
            .when(selected, |this| {
                this.child(
                    div()
                        .flex_none()
                        .px(px(7.0))
                        .py(px(2.0))
                        .rounded(px(CONTROL_RADIUS - 2.0))
                        .bg(if t.light {
                            gpui_kit::hsla(0.0, 0.0, 0.0, 0.06)
                        } else {
                            gpui_kit::hsla(0.0, 0.0, 1.0, 0.08)
                        })
                        .text_size(px(10.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text_secondary)
                        .child("Active"),
                )
            }),
    )
    .into_any_element()
}

/// The themes as the welcome offers them: the same cards by name, `columns` across, each one a
/// stop for the keyboard.
pub(crate) fn welcome_themes(
    view: &SettingsView,
    columns: usize,
    cx: &mut Context<SettingsView>,
) -> Div {
    let t = view.tokens;
    let chosen = view.prefs.appearance.theme;
    let rows = THEME_CARDS.chunks(columns).map(|metas| {
        let cards = metas.iter().map(|meta| {
            let theme = meta.id;
            let weak = cx.entity().downgrade();
            let focused = register_kbd_control(
                Some(Rc::new(move |_, cx| {
                    let _ = weak.update(cx, |view, cx| {
                        view.update_prefs(|p| p.appearance.theme = theme, cx)
                    });
                })),
                None,
            );
            div()
                .flex_1()
                .min_w_0()
                .rounded(px(SECTION_RADIUS))
                .when(focused, |card| card.shadow(focus_ring_shadows(&t)))
                .child(render_theme_card(view, meta, chosen == theme, true, cx))
        });
        div().w_full().flex().gap(px(12.0)).children(cards.collect::<Vec<_>>())
    });
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .children(rows.collect::<Vec<_>>())
}

/// Whether the launcher opens whole or as its search bar.
pub(crate) fn window_mode_row(
    view: &SettingsView,
    narrow: bool,
    cx: &mut Context<SettingsView>,
) -> Div {
    let t = view.tokens;
    let app = &view.prefs.appearance;
    let mode_val = match app.window_mode {
        WindowMode::Expanded => "expanded",
        WindowMode::Compact => "compact",
    };
    let mode_opts = [
        SegmentedOption {
            value: "expanded".into(),
            label: "Expanded".into(),
        },
        SegmentedOption {
            value: "compact".into(),
            label: "Compact".into(),
        },
    ];
    let e_mode = cx.entity().downgrade();
    view.row_anchor(
        RowAnchor::AppearanceWindowMode,
        "Window mode",
        Some("Compact shows only the search bar until you start typing.".into()),
        segmented(
            "appearance-window-mode",
            &mode_opts,
            mode_val,
            false,
            &t,
            move |chosen, _, cx| {
                let mode = match chosen.as_ref() {
                    "compact" => WindowMode::Compact,
                    _ => WindowMode::Expanded,
                };
                if let Some(v) = e_mode.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.appearance.window_mode = mode, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    )
}

/// Renders the Appearance panel with all 12 `RowAnchor`s painted cleanly.
pub fn render(view: &SettingsView, narrow: bool, cx: &mut Context<SettingsView>) -> Div {
    let t = view.tokens;
    let app = &view.prefs.appearance;

    // --------------------------------------------------------- Theme Gallery
    let mut grid = div().w_full().flex().flex_col().gap(px(10.0));
    if narrow {
        for meta in &THEME_CARDS {
            grid = grid.child(render_theme_card(view, meta, app.theme == meta.id, false, cx));
        }
    } else {
        for pair in THEME_CARDS.chunks(2) {
            let mut line = div().w_full().flex().gap(px(10.0));
            for meta in pair {
                line = line.child(div().flex_1().min_w_0().child(render_theme_card(
                    view,
                    meta,
                    app.theme == meta.id,
                    false,
                    cx,
                )));
            }
            grid = grid.child(line);
        }
    }

    // Render theme cards directly on canvas_bg via section_bare (no outer tray container, R1).
    let theme_gallery = view.anchor_block(RowAnchor::AppearanceTheme, div().w_full().child(grid));
    let theme_section = section_bare("Theme", None, theme_gallery, &t);

    let has_chroma = matches!(app.theme, Theme::Oilslick | Theme::Aberration);
    let e_chroma = cx.entity().downgrade();
    let chroma_row = view.row_anchor(
        RowAnchor::AppearanceChroma,
        "Chroma",
        Some(if has_chroma {
            "Strength of the iridescent wash on Oilslick and Aberration.".into()
        } else {
            "Applies to Oilslick and Aberration themes.".into()
        }),
        slider(
            "appearance-chroma",
            app.chroma_strength,
            0.0,
            2.0,
            0.1,
            format!("{:.1}x", app.chroma_strength),
            !has_chroma,
            None,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_chroma.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.appearance.chroma_strength = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        !has_chroma,
    );

    let font_val = match app.font {
        InterfaceFont::Satoshi => "satoshi",
        InterfaceFont::Inter => "inter",
        InterfaceFont::System => "system",
    };
    let font_opts = [
        SegmentedOption {
            value: "satoshi".into(),
            label: "Satoshi".into(),
        },
        SegmentedOption {
            value: "inter".into(),
            label: "Inter".into(),
        },
        SegmentedOption {
            value: "system".into(),
            label: "Segoe UI".into(),
        },
    ];
    let e_font = cx.entity().downgrade();
    let font_row = view.row_anchor(
        RowAnchor::AppearanceFont,
        "Interface font",
        Some("Typeface used across the launcher and Settings.".into()),
        segmented(
            "appearance-font",
            &font_opts,
            font_val,
            false,
            &t,
            move |chosen, _, cx| {
                let font = match chosen.as_ref() {
                    "inter" => InterfaceFont::Inter,
                    "system" => InterfaceFont::System,
                    _ => InterfaceFont::Satoshi,
                };
                if let Some(v) = e_font.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.appearance.font = font, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let typography_section = section(
        "Typography & color",
        None,
        vec![chroma_row.into_any_element(), font_row.into_any_element()],
        &t,
    );

    // --------------------------------------------------------------- Material
    let is_spectral = app.theme == Theme::Spectral;
    let backdrop_val = match app.backdrop {
        Backdrop::Acrylic => "acrylic",
        Backdrop::Blur if is_spectral => "acrylic",
        Backdrop::Blur => "blur",
        Backdrop::None => "none",
    };
    let backdrop_opts_spectral = [
        SegmentedOption {
            value: "acrylic".into(),
            label: "Acrylic".into(),
        },
        SegmentedOption {
            value: "none".into(),
            label: "Solid".into(),
        },
    ];
    let backdrop_opts_all = [
        SegmentedOption {
            value: "acrylic".into(),
            label: "Acrylic".into(),
        },
        SegmentedOption {
            value: "blur".into(),
            label: "Blur".into(),
        },
        SegmentedOption {
            value: "none".into(),
            label: "Solid".into(),
        },
    ];
    let backdrop_opts: &[SegmentedOption] = if is_spectral {
        &backdrop_opts_spectral
    } else {
        &backdrop_opts_all
    };
    let e_backdrop = cx.entity().downgrade();
    let backdrop_row = view.row_anchor(
        RowAnchor::AppearanceBackdrop,
        "Backdrop",
        Some(if is_spectral {
            "Settings, AI Chat and notes: Windows Acrylic glass or a solid surface. The launcher draws its own glass.".into()
        } else {
            "Windows desktop material behind Settings, AI Chat and notes. The launcher draws its own glass.".into()
        }),
        segmented(
            "appearance-backdrop",
            backdrop_opts,
            backdrop_val,
            false,
            &t,
            move |chosen, _, cx| {
                let backdrop = match chosen.as_ref() {
                    "blur" => Backdrop::Blur,
                    "none" => Backdrop::None,
                    _ => Backdrop::Acrylic,
                };
                if let Some(v) = e_backdrop.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.appearance.backdrop = backdrop, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let depth_disabled = app.backdrop == Backdrop::None || app.theme == Theme::Spectral;
    let e_depth = cx.entity().downgrade();
    let depth_pct = ((f32::from(app.tint_alpha) / 255.0) * 100.0).round() as u32;
    let depth_row = view.row_anchor(
        RowAnchor::AppearanceBackdropDepth,
        "Backdrop depth",
        Some(if app.theme == Theme::Spectral {
            "Spectral manages its smoked-glass density automatically.".into()
        } else {
            "Opacity of the desktop tint behind the window.".into()
        }),
        slider(
            "appearance-depth",
            f32::from(app.tint_alpha),
            120.0,
            255.0,
            5.0,
            format!("{depth_pct}%"),
            depth_disabled,
            None,
            &t,
            move |next, _, cx| {
                let alpha = next.round().clamp(0.0, 255.0) as u8;
                if let Some(v) = e_depth.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.appearance.tint_alpha = alpha, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        depth_disabled,
    );

    let glass_disabled = app.backdrop == Backdrop::None;
    let e_glass = cx.entity().downgrade();
    let glass_pct = (app.glass_strength * 100.0).round() as u32;
    let glass_row = view.row_anchor(
        RowAnchor::AppearanceGlassStrength,
        "Glass strength",
        Some("How much of the blurred desktop shows through the window surface.".into()),
        slider(
            "appearance-glass",
            app.glass_strength,
            0.0,
            1.0,
            0.05,
            format!("{glass_pct}%"),
            glass_disabled,
            None,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_glass.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.appearance.glass_strength = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        glass_disabled,
    );

    let effects_val = match app.effects {
        Effects::Full => "full",
        Effects::Reduced => "reduced",
    };
    let effects_opts = [
        SegmentedOption {
            value: "full".into(),
            label: "Full".into(),
        },
        SegmentedOption {
            value: "reduced".into(),
            label: "Reduced".into(),
        },
    ];
    let e_effects = cx.entity().downgrade();
    let effects_row = view.row_anchor(
        RowAnchor::AppearanceVisualEffects,
        "Visual effects",
        Some(
            "Reduced removes top-edge light spill, grain, and chromatic fringe immediately.".into(),
        ),
        segmented(
            "appearance-effects",
            &effects_opts,
            effects_val,
            false,
            &t,
            move |chosen, _, cx| {
                let effects = match chosen.as_ref() {
                    "reduced" => Effects::Reduced,
                    _ => Effects::Full,
                };
                if let Some(v) = e_effects.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.appearance.effects = effects, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let material_section = section(
        "Material",
        None,
        vec![
            backdrop_row.into_any_element(),
            depth_row.into_any_element(),
            glass_row.into_any_element(),
            effects_row.into_any_element(),
        ],
        &t,
    );

    // ----------------------------------------------------------------- Window
    let e_favs = cx.entity().downgrade();
    let compact_favs_row = view.row_anchor(
        RowAnchor::AppearanceCompactFavorites,
        "Show favorites in compact mode",
        Some("Keep pinned items visible as quick icons inside the compact search bar.".into()),
        toggle(
            "appearance-compact-favorites",
            app.compact_favorites,
            false,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_favs.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.appearance.compact_favorites = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let e_rows = cx.entity().downgrade();
    let visible_rows = view.row_anchor(
        RowAnchor::AppearanceVisibleRows,
        "Rows before scrolling",
        Some("Sets the launcher's height in expanded mode.".into()),
        slider(
            "appearance-visible-rows",
            app.visible_rows as f32,
            5.0,
            14.0,
            1.0,
            format!("{} rows", app.visible_rows),
            false,
            None,
            &t,
            move |next, _, cx| {
                let count = next.round().clamp(5.0, 14.0) as u32;
                if let Some(v) = e_rows.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.appearance.visible_rows = count, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let e_width = cx.entity().downgrade();
    let window_width = view.row_anchor(
        RowAnchor::AppearanceWindowWidth,
        "Window width",
        Some("Horizontal width of the launcher window in logical pixels.".into()),
        slider(
            "appearance-window-width",
            app.window_width as f32,
            560.0,
            960.0,
            10.0,
            format!("{} px", app.window_width),
            false,
            None,
            &t,
            move |next, _, cx| {
                let w = next.round().clamp(560.0, 960.0) as u32;
                if let Some(v) = e_width.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.appearance.window_width = w, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let (summon_val, summon_label) = match app.summon_on {
        SummonOn::Cursor => ("cursor", "Screen with cursor"),
        SummonOn::ActiveWindow => ("activeWindow", "Screen with active window"),
        SummonOn::Primary => ("primary", "Primary monitor"),
    };
    let summon_open = view
        .open_select()
        .is_some_and(|o| o.key.as_ref() == SELECT_SUMMON_ON);
    let e_summon = cx.entity().downgrade();
    let summon_on_row = view.row_anchor(
        RowAnchor::AppearanceSummonOn,
        "Where it appears",
        Some("Which display FlashRail centers on when summoned.".into()),
        select_trigger(
            "appearance-summon-on",
            SharedString::from(SELECT_SUMMON_ON),
            summon_label,
            summon_open,
            false,
            &view.trigger_bounds,
            &t,
            move |_, cx| {
                if let Some(v) = e_summon.upgrade() {
                    v.update(cx, |view, cx| {
                        view.toggle_select(
                            SharedString::from(SELECT_SUMMON_ON),
                            vec![
                                SelectOption {
                                    value: "cursor".into(),
                                    label: "Screen with cursor".into(),
                                },
                                SelectOption {
                                    value: "activeWindow".into(),
                                    label: "Screen with active window".into(),
                                },
                                SelectOption {
                                    value: "primary".into(),
                                    label: "Primary monitor".into(),
                                },
                            ],
                            SharedString::from(summon_val),
                            cx,
                        );
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let window_section = section(
        "Window",
        None,
        vec![
            window_mode_row(view, narrow, cx).into_any_element(),
            compact_favs_row.into_any_element(),
            visible_rows.into_any_element(),
            window_width.into_any_element(),
            summon_on_row.into_any_element(),
        ],
        &t,
    );

    div()
        .w_full()
        .flex()
        .flex_col()
        .child(theme_section)
        .child(typography_section)
        .child(material_section)
        .child(window_section)
}
