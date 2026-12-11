//! Shortcuts Settings panel: visual Windows ANSI KeyMap overview, Hyper key,
//! From anywhere global bindings, Moving around preset + overrides, Action keys
//! with clash warnings, Extra keys reference, and Custom window layouts.

use std::collections::HashSet;

use flashrail_core::bindings::{Binding, Source as BindingSource, PRIMARY};
use flashrail_core::keysheet::{ACTING, ANYWHERE, MOVING, OPENING};
use flashrail_core::layouts::Layout;
use flashrail_core::navigation::{Move, Preset as NavPreset};
use gpui_kit::{
    div, prelude::*, px, relative, AnyElement, ClickEvent, Context, Div, FontWeight, SharedString,
};

use crate::ui::guard::guard;
use crate::ui::settings::controls::{
    chord_keycaps, chord_parts, key_recorder, notice_banner, section, segmented, select_trigger,
    text_field, toggle, top_bevel_shadow, SegmentedOption, SelectOption, ROW_PAD_X,
};
use crate::ui::settings::search::RowAnchor;
use crate::ui::settings::tokens::KEYCAP_RADIUS;
use crate::ui::settings::{PostSaveRefresh, SettingsView};

/// Select key for the Hyper key dropdown.
pub const SELECT_HYPER_KEY: &str = "shortcuts.hyper_key";

/// Select key prefix for a global binding's source picker (`"shortcuts.binding.source:<idx>"`).
pub const SELECT_BINDING_SOURCE_PREFIX: &str = "shortcuts.binding.source:";

/// Select key prefix for a global binding's action picker (`"shortcuts.binding.action:<idx>"`).
pub const SELECT_BINDING_ACTION_PREFIX: &str = "shortcuts.binding.action:";

/// KeyRecorder prefix for navigation movement overrides (`"shortcuts.nav:<idx>"`).
pub const KEY_NAV_PREFIX: &str = "shortcuts.nav:";

/// KeyRecorder prefix for action shortcut overrides (`"shortcuts.action:<id>"`).
pub const KEY_ACTION_PREFIX: &str = "shortcuts.action:";

/// KeyRecorder prefix for global bindings (`"shortcuts.binding:<idx>"`).
pub const KEY_BINDING_PREFIX: &str = "shortcuts.binding:";

/// Parses a serialized `SelectOption` value into a [`BindingSource`].
pub fn parse_binding_source(value: &str) -> BindingSource {
    match value {
        "clipboard" => BindingSource::Clipboard,
        "clipboardImage" => BindingSource::ClipboardImage,
        "foregroundWindow" => BindingSource::ForegroundWindow,
        "currentSelection" => BindingSource::CurrentSelection,
        "explorerFolder" => BindingSource::ExplorerFolder,
        _ => BindingSource::Selection,
    }
}

fn binding_source_value(source: &BindingSource) -> &'static str {
    match source {
        BindingSource::Selection => "selection",
        BindingSource::Clipboard => "clipboard",
        BindingSource::ClipboardImage => "clipboardImage",
        BindingSource::ForegroundWindow => "foregroundWindow",
        BindingSource::CurrentSelection => "currentSelection",
        BindingSource::ExplorerFolder => "explorerFolder",
        BindingSource::Command { .. } => "selection",
    }
}

fn binding_source_options() -> Vec<SelectOption> {
    vec![
        SelectOption {
            value: "selection".into(),
            label: "Selected text".into(),
        },
        SelectOption {
            value: "clipboard".into(),
            label: "Clipboard text".into(),
        },
        SelectOption {
            value: "clipboardImage".into(),
            label: "Clipboard image".into(),
        },
        SelectOption {
            value: "foregroundWindow".into(),
            label: "Front window".into(),
        },
        SelectOption {
            value: "currentSelection".into(),
            label: "Current selection (files or text)".into(),
        },
        SelectOption {
            value: "explorerFolder".into(),
            label: "Explorer folder".into(),
        },
    ]
}

fn binding_action_options(view: &SettingsView, source: &BindingSource) -> Vec<SelectOption> {
    let mut opts: Vec<SelectOption> = vec![SelectOption {
        value: PRIMARY.into(),
        label: "Primary action".into(),
    }];
    match source {
        BindingSource::ForegroundWindow => {
            for (id, label) in [
                ("flashrail.window.left", "Window: Left half"),
                ("flashrail.window.right", "Window: Right half"),
                ("flashrail.window.top", "Window: Top half"),
                ("flashrail.window.bottom", "Window: Bottom half"),
                ("flashrail.window.maximize", "Window: Maximize"),
                ("flashrail.window.center", "Window: Center"),
                ("flashrail.window.nextDisplay", "Window: Next display"),
            ] {
                opts.push(SelectOption {
                    value: id.into(),
                    label: label.into(),
                });
            }
            for layout in &view.prefs.layouts {
                opts.push(SelectOption {
                    value: format!("layout:{}", layout.id).into(),
                    label: format!("Layout: {}", layout.name).into(),
                });
            }
        }
        BindingSource::ExplorerFolder => {
            for (id, label) in [
                ("flashrail.openInTerminal", "Open in Terminal"),
                ("flashrail.copyPath", "Copy Path"),
                ("flashrail.revealInFolder", "Show in Folder"),
            ] {
                opts.push(SelectOption {
                    value: id.into(),
                    label: label.into(),
                });
            }
        }
        _ => {
            for act in &view.panels.action_shortcuts {
                if !opts.iter().any(|o| o.value.as_ref() == act.id) {
                    opts.push(SelectOption {
                        value: act.id.clone().into(),
                        label: act.title.clone().into(),
                    });
                }
            }
        }
    }
    opts
}

fn binding_action_label(view: &SettingsView, binding: &Binding) -> String {
    if binding.action == "flashrail.window.layout" {
        if let Some(arg) = binding.argument.as_deref() {
            if let Some(l) = view
                .prefs
                .layouts
                .iter()
                .find(|l| l.id == arg || l.name == arg)
            {
                return format!("Layout: {}", l.name);
            }
            return format!("Layout: {arg}");
        }
    }
    if binding.action == PRIMARY {
        return "Primary action".to_string();
    }
    view.panels
        .action_shortcuts
        .iter()
        .find(|a| a.id == binding.action)
        .map(|a| a.title.clone())
        .unwrap_or_else(|| binding.action.clone())
}

/// Standard 5-row ANSI keyboard layout where every row sums to exactly 15.0u
/// so all five rows align edge-to-edge with authentic physical stagger (W9-C1).
const KEYMAP_UNITS: f32 = 15.0;
const KEYMAP_ROWS: [&[(&str, f32)]; 5] = [
    &[
        ("Esc", 1.0),
        ("1", 1.0),
        ("2", 1.0),
        ("3", 1.0),
        ("4", 1.0),
        ("5", 1.0),
        ("6", 1.0),
        ("7", 1.0),
        ("8", 1.0),
        ("9", 1.0),
        ("0", 1.0),
        ("-", 1.0),
        ("=", 1.0),
        ("Bksp", 2.0),
    ],
    &[
        ("Tab", 1.5),
        ("Q", 1.0),
        ("W", 1.0),
        ("E", 1.0),
        ("R", 1.0),
        ("T", 1.0),
        ("Y", 1.0),
        ("U", 1.0),
        ("I", 1.0),
        ("O", 1.0),
        ("P", 1.0),
        ("[", 1.0),
        ("]", 1.0),
        ("\\", 1.5),
    ],
    &[
        ("Caps", 1.75),
        ("A", 1.0),
        ("S", 1.0),
        ("D", 1.0),
        ("F", 1.0),
        ("G", 1.0),
        ("H", 1.0),
        ("J", 1.0),
        ("K", 1.0),
        ("L", 1.0),
        (";", 1.0),
        ("'", 1.0),
        ("Enter", 2.25),
    ],
    &[
        ("Shift", 2.25),
        ("Z", 1.0),
        ("X", 1.0),
        ("C", 1.0),
        ("V", 1.0),
        ("B", 1.0),
        ("N", 1.0),
        ("M", 1.0),
        (",", 1.0),
        (".", 1.0),
        ("/", 1.0),
        ("Shift", 1.75),
        ("Up", 1.0),
    ],
    &[
        ("Ctrl", 1.25),
        ("Win", 1.25),
        ("Alt", 1.25),
        ("Space", 6.25),
        ("Alt", 1.0),
        ("Ctrl", 1.0),
        ("Left", 1.0),
        ("Down", 1.0),
        ("Right", 1.0),
    ],
];

fn hyper_label(vk: Option<u32>) -> (&'static str, &'static str) {
    match vk {
        Some(20) => ("20", "Caps Lock"),
        Some(145) => ("145", "Scroll Lock"),
        Some(165) => ("165", "Right Alt"),
        Some(163) => ("163", "Right Ctrl"),
        _ => ("0", "Off"),
    }
}

fn binding_source_label(source: &BindingSource) -> SharedString {
    match source {
        BindingSource::Selection => "Selection".into(),
        BindingSource::Clipboard => "Clipboard".into(),
        BindingSource::ClipboardImage => "Clipboard image".into(),
        BindingSource::ForegroundWindow => "Frontmost window".into(),
        BindingSource::CurrentSelection => "Current selection".into(),
        BindingSource::ExplorerFolder => "Explorer folder".into(),
        BindingSource::Command { id } => format!("Command ({id})").into(),
    }
}

/// Collects every bound key label matching the active KeyMap filter so the
/// visual ANSI keyboard highlights active shortcuts.
fn bound_key_labels(view: &SettingsView) -> HashSet<String> {
    let mut keys = HashSet::new();
    let filter = view.panels.keymap_filter;

    let mut add_chord = |chord: &str| {
        for part in chord_parts(chord) {
            keys.insert(part.to_ascii_uppercase());
        }
    };

    for section in &view.panels.keyboard_reference {
        if let Some(wanted) = filter {
            if section.title != wanted {
                continue;
            }
        }
        for line in &section.keys {
            add_chord(&line.chord);
        }
    }

    // Also include live preferences chords so headless tests with an empty
    // reference still see live highlights.
    if filter.is_none() || filter == Some(OPENING) {
        for open in &view.prefs.hotkey.open {
            add_chord(open);
        }
        if !view.prefs.hotkey.switcher.is_empty() {
            add_chord(&view.prefs.hotkey.switcher);
        }
    }
    if filter.is_none() || filter == Some(ANYWHERE) {
        for b in &view.prefs.bindings {
            add_chord(&b.accelerator);
        }
    }
    keys
}

/// Collects chords using `key_cap` under the active KeyMap filter for the 1-line readout (R1).
fn chords_for_key(view: &SettingsView, key_cap: &str) -> Vec<String> {
    let wanted_upper = if key_cap == "Bksp" {
        "BACKSPACE".to_string()
    } else {
        key_cap.to_ascii_uppercase()
    };
    let filter = view.panels.keymap_filter;
    let mut out = Vec::new();
    let mut consider = |chord: &str, title: &str| {
        if chord_parts(chord)
            .iter()
            .any(|p| p.eq_ignore_ascii_case(&wanted_upper))
        {
            let entry = if title.is_empty() {
                chord.to_string()
            } else {
                format!("{chord} ({title})")
            };
            if !out.contains(&entry) {
                out.push(entry);
            }
        }
    };

    for section in &view.panels.keyboard_reference {
        if let Some(wanted) = filter {
            if section.title != wanted {
                continue;
            }
        }
        for line in &section.keys {
            consider(&line.chord, &line.does);
        }
    }
    if filter.is_none() || filter == Some(OPENING) {
        for open in &view.prefs.hotkey.open {
            consider(open, "Open FlashRail");
        }
        if !view.prefs.hotkey.switcher.is_empty() {
            consider(&view.prefs.hotkey.switcher, "Window switcher");
        }
    }
    if filter.is_none() || filter == Some(ANYWHERE) {
        for b in &view.prefs.bindings {
            consider(&b.accelerator, &b.action);
        }
    }
    if key_cap == "Caps" && view.prefs.hyper.key == Some(20) {
        out.push("Caps Lock (Hyper key)".to_string());
    }
    out
}

/// Renders the visual Windows ANSI KeyMap overview at the top of Shortcuts.
fn render_keymap(view: &SettingsView, cx: &mut Context<SettingsView>) -> Div {
    let t = view.tokens;
    let bound = bound_key_labels(view);
    let current_filter = view.panels.keymap_filter;

    let filter_val = match current_filter {
        None => "all",
        Some(OPENING) => "opening",
        Some(ANYWHERE) => "global",
        Some(MOVING) => "moving",
        Some(ACTING) => "actions",
        _ => "all",
    };
    let filter_opts = [
        SegmentedOption {
            value: "all".into(),
            label: "All".into(),
        },
        SegmentedOption {
            value: "opening".into(),
            label: "Opening".into(),
        },
        SegmentedOption {
            value: "global".into(),
            label: "Global".into(),
        },
        SegmentedOption {
            value: "moving".into(),
            label: "Moving".into(),
        },
        SegmentedOption {
            value: "actions".into(),
            label: "Actions".into(),
        },
    ];
    let e_filter = cx.entity().downgrade();
    let tabs = segmented(
        "shortcuts-keymap-filter",
        &filter_opts,
        filter_val,
        false,
        &t,
        move |chosen, _, cx| {
            let target = match chosen.as_ref() {
                "opening" => Some(OPENING),
                "global" => Some(ANYWHERE),
                "moving" => Some(MOVING),
                "actions" => Some(ACTING),
                _ => None,
            };
            if let Some(v) = e_filter.upgrade() {
                v.update(cx, |view, cx| {
                    view.panels.keymap_filter = target;
                    cx.notify();
                });
            }
        },
    );

    // Smoked-silver bound slabs + high-legibility unbound legends (R1).
    let bound_bg: gpui_kit::Hsla = if t.light {
        gpui_kit::rgb(0xE4E6EC).into()
    } else {
        gpui_kit::rgb(0x34343D).into()
    };
    let unbound_ink: gpui_kit::Hsla = if t.light {
        t.text_secondary
    } else {
        gpui_kit::rgb(0xA4A4AE).into()
    };

    let selected_key = view.panels.keymap_selected_key.clone();
    let mut board = div().w_full().flex().flex_col().gap(px(5.0));
    for (row_idx, row_keys) in KEYMAP_ROWS.iter().enumerate() {
        let mut line = div().w_full().flex().items_center();
        for (col_idx, &(cap, units)) in row_keys.iter().enumerate() {
            let lit = bound.contains(&cap.to_ascii_uppercase())
                || (cap == "Bksp" && bound.contains("BACKSPACE"))
                || (cap == "Caps" && view.prefs.hyper.key == Some(20));
            let cap_id = SharedString::from(format!("keymap-key-{row_idx}-{col_idx}"));
            let cap_hover = cap_id.clone();
            let cap_label = SharedString::from(cap);
            let cap_click_label = cap_label.clone();
            let is_selected = selected_key.as_deref() == Some(cap);
            let is_hovered = view.is_hovered(cap_id.as_ref());
            let key_el = div()
                .id(cap_id)
                .w_full()
                .h(px(26.0))
                .px(px(3.0))
                .rounded(px(KEYCAP_RADIUS))
                .bg(if lit { bound_bg } else { t.keycap_bg })
                .border_1()
                .border_color(if is_selected || is_hovered {
                    t.focus_ring
                } else if lit {
                    t.control_border_lit
                } else {
                    t.keycap_border
                })
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(10.5))
                .font_weight(if lit {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .text_color(if lit { t.text_primary } else { unbound_ink })
                .truncate()
                .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                    guard("shortcuts keymap key hover", || {
                        view.set_hovered(cap_hover.clone(), *over, cx);
                        if *over {
                            view.panels.keymap_selected_key = Some(cap_label.clone());
                            cx.notify();
                        }
                    })
                }))
                .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                    guard("shortcuts keymap key click", || {
                        view.panels.keymap_selected_key = Some(cap_click_label.clone());
                        cx.notify();
                    })
                }))
                .child(cap);
            line = line.child(
                div()
                    .w(relative(units / KEYMAP_UNITS))
                    .min_w_0()
                    .px(px(2.0))
                    .child(key_el),
            );
        }
        board = board.child(line);
    }

    let readout_text = match selected_key.as_deref() {
        Some(key_cap) => {
            let chords = chords_for_key(view, key_cap);
            if chords.is_empty() {
                format!("{key_cap}: unbound")
            } else {
                format!("{key_cap}: {}", chords.join(" | "))
            }
        }
        None => "Hover or click a key to inspect its active shortcuts.".to_string(),
    };

    let legend = div()
        .flex()
        .items_center()
        .gap(px(12.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(5.0))
                .child(
                    div()
                        .w(px(16.0))
                        .h(px(14.0))
                        .rounded(px(3.0))
                        .bg(bound_bg)
                        .border_1()
                        .border_color(t.control_border_lit)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(8.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text_primary)
                        .child("K"),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(t.text_secondary)
                        .child("Bound"),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(5.0))
                .child(
                    div()
                        .w(px(16.0))
                        .h(px(14.0))
                        .rounded(px(3.0))
                        .bg(t.keycap_bg)
                        .border_1()
                        .border_color(t.keycap_border)
                        .shadow(vec![top_bevel_shadow(t.keycap_bevel)])
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(8.5))
                        .font_weight(FontWeight::NORMAL)
                        .text_color(unbound_ink)
                        .child("K"),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(t.text_muted)
                        .child("Unbound"),
                ),
        );

    section(
        "Keyboard map",
        None,
        vec![div()
            .w_full()
            .py(px(14.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .w_full()
                    .px(px(ROW_PAD_X))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(tabs)
                    .child(legend),
            )
            .child(div().w_full().px(px(ROW_PAD_X - 2.0)).child(board))
            .child(
                div()
                    .w_full()
                    .px(px(ROW_PAD_X))
                    .text_size(px(11.5))
                    .text_color(t.text_secondary)
                    .truncate()
                    .child(readout_text),
            )
            .into_any_element()],
        &t,
    )
}

/// Renders the Shortcuts panel with all 8 `RowAnchor`s painted cleanly.
pub fn render(
    view: &SettingsView,
    narrow: bool,
    compact: bool,
    cx: &mut Context<SettingsView>,
) -> Div {
    let t = view.tokens;
    let prefs = &view.prefs;

    let keymap_section = render_keymap(view, cx);

    // --------------------------------------------------- Hyper & From anywhere
    let (hyper_val, hyper_text) = hyper_label(prefs.hyper.key);
    let hyper_open = view
        .open_select()
        .is_some_and(|o| o.key.as_ref() == SELECT_HYPER_KEY);
    let e_hyper = cx.entity().downgrade();
    let hyper_row = view.row_anchor(
        RowAnchor::ShortcutsHyperKey,
        "Hyper key",
        Some(
            "Remap one rarely used key to act as Ctrl+Alt+Shift+Win for effortless global chords."
                .into(),
        ),
        select_trigger(
            "shortcuts-hyper-key",
            SharedString::from(SELECT_HYPER_KEY),
            hyper_text,
            hyper_open,
            false,
            &view.trigger_bounds,
            &t,
            move |_, cx| {
                if let Some(v) = e_hyper.upgrade() {
                    v.update(cx, |view, cx| {
                        view.toggle_select(
                            SharedString::from(SELECT_HYPER_KEY),
                            vec![
                                SelectOption {
                                    value: "0".into(),
                                    label: "Off".into(),
                                },
                                SelectOption {
                                    value: "20".into(),
                                    label: "Caps Lock".into(),
                                },
                                SelectOption {
                                    value: "145".into(),
                                    label: "Scroll Lock".into(),
                                },
                                SelectOption {
                                    value: "165".into(),
                                    label: "Right Alt".into(),
                                },
                                SelectOption {
                                    value: "163".into(),
                                    label: "Right Ctrl".into(),
                                },
                            ],
                            SharedString::from(hyper_val),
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

    let e_add_bind = cx.entity().downgrade();
    let from_anywhere_row = view.row_anchor(
        RowAnchor::ShortcutsFromAnywhere,
        "From anywhere",
        Some("Global shortcuts that act on your current selection, clipboard, or window without opening FlashRail.".into()),
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(div().w(px(190.0)).max_w_full().child(text_field(
                "shortcuts-binding-arg",
                &view.panels.binding_arg_input,
                false,
                false,
                None,
                None,
                &t,
                None,
            )))
            .child(view.panel_button("shortcuts-add-binding", "Add binding", move |window, cx| {
                if let Some(v) = e_add_bind.upgrade() {
                    v.update(cx, |view, cx| {
                        let replace = view.panels.default_replace_selection;
                        let arg_raw = view
                            .panels
                            .binding_arg_input
                            .read(cx)
                            .value()
                            .trim()
                            .to_string();
                        let argument = (!arg_raw.is_empty()).then_some(arg_raw);
                        view.panels
                            .binding_arg_input
                            .update(cx, |f, cx| f.set_value("", window, cx));
                        view.update_prefs_and_refresh(
                            |p| {
                                p.bindings.push(Binding {
                                    accelerator: String::new(),
                                    action: PRIMARY.to_string(),
                                    source: BindingSource::Selection,
                                    replace,
                                    argument,
                                });
                            },
                            PostSaveRefresh::Shortcuts,
                            cx,
                        );
                    });
                }
            }))
            .into_any_element(),
        narrow,
        false,
    );

    let all_replace = !prefs.bindings.is_empty() && prefs.bindings.iter().all(|b| b.replace);
    let e_replace_def = cx.entity().downgrade();
    let put_back_row = view.row_anchor(
        RowAnchor::ShortcutsPutResultBack,
        "Replace selected text in place",
        Some(
            "Update all global bindings to replace highlighted text in place instead of copying."
                .into(),
        ),
        toggle(
            "shortcuts-put-back-default",
            all_replace,
            false,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_replace_def.upgrade() {
                    v.update(cx, |view, cx| {
                        view.panels.default_replace_selection = next;
                        view.update_prefs_and_refresh(
                            |p| {
                                for binding in &mut p.bindings {
                                    binding.replace = next;
                                }
                            },
                            PostSaveRefresh::Shortcuts,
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

    let mut global_rows: Vec<AnyElement> = vec![
        hyper_row.into_any_element(),
        from_anywhere_row.into_any_element(),
    ];
    if !prefs.bindings.is_empty() {
        global_rows.push(put_back_row.into_any_element());
    }

    for (idx, binding) in prefs.bindings.iter().enumerate() {
        let rec_key = SharedString::from(format!("{KEY_BINDING_PREFIX}{idx}"));
        let src_key = SharedString::from(format!("{SELECT_BINDING_SOURCE_PREFIX}{idx}"));
        let act_key = SharedString::from(format!("{SELECT_BINDING_ACTION_PREFIX}{idx}"));
        let is_rec = view.recording_key().is_some_and(|r| r.key == rec_key);
        let src_open = view.open_select().is_some_and(|o| o.key == src_key);
        let act_open = view.open_select().is_some_and(|o| o.key == act_key);
        let e_src = cx.entity().downgrade();
        let e_act = cx.entity().downgrade();
        let e_start = cx.entity().downgrade();
        let e_cancel = cx.entity().downgrade();
        let e_clear = cx.entity().downgrade();
        let e_replace = cx.entity().downgrade();
        let e_rm = cx.entity().downgrade();
        let start_key = rec_key.clone();
        let clear_key = rec_key.clone();
        let binding_note = view.recorder_note_for(rec_key.as_ref()).or_else(|| {
            (!binding.accelerator.trim().is_empty()
                && view
                    .conflicts
                    .iter()
                    .any(|c| c.trim().eq_ignore_ascii_case(binding.accelerator.trim())))
            .then(|| SharedString::from("Already used by another app"))
        });
        let src_select_key = src_key.clone();
        let act_select_key = act_key.clone();
        let source_for_opts = binding.source.clone();
        let cur_action_val = if binding.action == "flashrail.window.layout" {
            binding
                .argument
                .as_deref()
                .map(|a| format!("layout:{a}"))
                .unwrap_or_else(|| binding.action.clone())
        } else {
            binding.action.clone()
        };
        let action_label = binding_action_label(view, binding);
        let arg_note = binding
            .argument
            .as_deref()
            .filter(|a| !a.is_empty() && binding.action != "flashrail.window.layout")
            .map(|a| format!("Arg: {a}"));

        global_rows.push(
            div()
                .w_full()
                .px(px(ROW_PAD_X))
                .py(px(10.0))
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(200.0))
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(6.0))
                        .child(select_trigger(
                            ("shortcuts-binding-act", idx),
                            act_key,
                            action_label,
                            act_open,
                            false,
                            &view.trigger_bounds,
                            &t,
                            move |_, cx| {
                                if let Some(v) = e_act.upgrade() {
                                    let k = act_select_key.clone();
                                    let src = source_for_opts.clone();
                                    let sel = cur_action_val.clone();
                                    v.update(cx, |view, cx| {
                                        let opts = binding_action_options(view, &src);
                                        view.toggle_select(k, opts, SharedString::from(sel), cx);
                                    });
                                }
                            },
                        ))
                        .child(select_trigger(
                            ("shortcuts-binding-src", idx),
                            src_key,
                            binding_source_label(&binding.source),
                            src_open,
                            false,
                            &view.trigger_bounds,
                            &t,
                            move |_, cx| {
                                if let Some(v) = e_src.upgrade() {
                                    let k = src_select_key.clone();
                                    v.update(cx, |view, cx| {
                                        let cur = view
                                            .prefs
                                            .bindings
                                            .get(idx)
                                            .map(|b| binding_source_value(&b.source))
                                            .unwrap_or("selection");
                                        view.toggle_select(
                                            k,
                                            binding_source_options(),
                                            SharedString::from(cur),
                                            cx,
                                        );
                                    });
                                }
                            },
                        ))
                        .when_some(arg_note, |this, note| {
                            this.child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.text_muted)
                                    .child(note),
                            )
                        }),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(t.text_secondary)
                                        .child("Replace"),
                                )
                                .child(toggle(
                                    ("shortcuts-binding-replace", idx),
                                    binding.replace,
                                    false,
                                    &t,
                                    move |next, _, cx| {
                                        if let Some(v) = e_replace.upgrade() {
                                            v.update(cx, |view, cx| {
                                                view.update_prefs_and_refresh(
                                                    |p| {
                                                        if let Some(b) = p.bindings.get_mut(idx) {
                                                            b.replace = next;
                                                        }
                                                    },
                                                    PostSaveRefresh::Shortcuts,
                                                    cx,
                                                );
                                            });
                                        }
                                    },
                                )),
                        )
                        .child(key_recorder(
                            &format!("shortcuts-binding-{idx}"),
                            &binding.accelerator,
                            is_rec,
                            binding_note,
                            &t,
                            move |_, cx| {
                                if let Some(v) = e_start.upgrade() {
                                    v.update(cx, |view, cx| {
                                        view.start_recording_key(start_key.clone(), cx)
                                    });
                                }
                            },
                            Some(Box::new(move |_, cx| {
                                if let Some(v) = e_cancel.upgrade() {
                                    v.update(cx, |view, cx| view.cancel_recording_key(cx));
                                }
                            })),
                            Some(Box::new(move |_, cx| {
                                if let Some(v) = e_clear.upgrade() {
                                    v.update(cx, |view, cx| {
                                        view.clear_recorder_note_for(clear_key.as_ref());
                                        view.status_note = Some("Shortcut cleared".into());
                                        view.update_prefs_and_refresh(
                                            |p| {
                                                if let Some(b) = p.bindings.get_mut(idx) {
                                                    b.accelerator.clear();
                                                }
                                            },
                                            PostSaveRefresh::Shortcuts,
                                            cx,
                                        );
                                    });
                                }
                            })),
                        ))
                        .child(view.panel_button(
                            ("shortcuts-binding-rm", idx),
                            "Remove",
                            move |_, cx| {
                                if let Some(v) = e_rm.upgrade() {
                                    v.update(cx, |view, cx| {
                                        view.update_prefs_and_refresh(
                                            |p| {
                                                if idx < p.bindings.len() {
                                                    p.bindings.remove(idx);
                                                }
                                            },
                                            PostSaveRefresh::Shortcuts,
                                            cx,
                                        );
                                    });
                                }
                            },
                        )),
                )
                .into_any_element(),
        );
    }

    let global_section = section("Global shortcuts", None, global_rows, &t);

    // -------------------------------------------------------------- Navigation
    let preset_val = match prefs.navigation.preset {
        NavPreset::Standard => "standard",
        NavPreset::Vim => "vim",
        NavPreset::Emacs => "emacs",
    };
    let preset_opts = [
        SegmentedOption {
            value: "standard".into(),
            label: "Arrows only".into(),
        },
        SegmentedOption {
            value: "vim".into(),
            label: "Vim".into(),
        },
        SegmentedOption {
            value: "emacs".into(),
            label: "Emacs".into(),
        },
    ];
    let e_preset = cx.entity().downgrade();
    let moving_row = view.row_anchor(
        RowAnchor::ShortcutsMovingAround,
        "Navigation preset",
        Some("Preset keys for moving through launcher lists; individual keys below can be overridden.".into()),
        segmented(
            "shortcuts-nav-preset",
            &preset_opts,
            preset_val,
            false,
            &t,
            move |chosen, _, cx| {
                let preset = match chosen.as_ref() {
                    "vim" => NavPreset::Vim,
                    "emacs" => NavPreset::Emacs,
                    _ => NavPreset::Standard,
                };
                if let Some(v) = e_preset.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs_and_refresh(
                            |p| p.navigation.preset = preset,
                            PostSaveRefresh::Shortcuts,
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

    let e_num = cx.entity().downgrade();
    let numeric_row = view.row_anchor(
        RowAnchor::ShortcutsJumpByNumber,
        "Jump to a row by number",
        Some("Hold Ctrl and press 1 through 9 to open that row directly.".into()),
        toggle(
            "shortcuts-jump-number",
            prefs.navigation.numeric,
            false,
            &t,
            move |next, _, cx| {
                if let Some(v) = e_num.upgrade() {
                    v.update(cx, |view, cx| {
                        view.update_prefs(|p| p.navigation.numeric = next, cx);
                    });
                }
            },
        )
        .into_any_element(),
        narrow,
        false,
    );

    let mut nav_rows: Vec<AnyElement> = vec![
        moving_row.into_any_element(),
        numeric_row.into_any_element(),
    ];

    for (idx, mv) in Move::ALL.into_iter().enumerate() {
        let live_key = view.panels.navigation_keys.iter().find(|n| n.id == mv);
        let chord = prefs
            .navigation
            .overrides
            .get(&mv)
            .cloned()
            .or_else(|| live_key.map(|n| n.chord.clone()))
            .unwrap_or_default();
        let overridden = prefs.navigation.overrides.contains_key(&mv);
        let rec_key = SharedString::from(format!("{KEY_NAV_PREFIX}{idx}"));
        let is_rec = view.recording_key().is_some_and(|r| r.key == rec_key);
        let nav_note = view.recorder_note_for(rec_key.as_ref());
        let e_start = cx.entity().downgrade();
        let e_cancel = cx.entity().downgrade();
        let e_clear = cx.entity().downgrade();
        let start_key = rec_key.clone();
        let clear_nav_key = rec_key.clone();

        nav_rows.push(
            div()
                .w_full()
                .px(px(ROW_PAD_X))
                .py(px(8.0))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(13.0))
                                .text_color(t.text_primary)
                                .child(mv.title()),
                        )
                        .when(overridden, |this| {
                            this.child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(t.text_muted)
                                    .child("Custom"),
                            )
                        }),
                )
                .child(key_recorder(
                    &format!("shortcuts-nav-{idx}"),
                    &chord,
                    is_rec,
                    nav_note,
                    &t,
                    move |_, cx| {
                        if let Some(v) = e_start.upgrade() {
                            v.update(cx, |view, cx| {
                                view.start_recording_key(start_key.clone(), cx)
                            });
                        }
                    },
                    Some(Box::new(move |_, cx| {
                        if let Some(v) = e_cancel.upgrade() {
                            v.update(cx, |view, cx| view.cancel_recording_key(cx));
                        }
                    })),
                    if overridden {
                        Some(Box::new(move |_, cx| {
                            if let Some(v) = e_clear.upgrade() {
                                v.update(cx, |view, cx| {
                                    view.clear_recorder_note_for(clear_nav_key.as_ref());
                                    view.status_note = Some("Restored default navigation key".into());
                                    view.update_prefs_and_refresh(
                                        |p| {
                                            p.navigation.overrides.remove(&mv);
                                        },
                                        PostSaveRefresh::Shortcuts,
                                        cx,
                                    );
                                });
                            }
                        }))
                    } else {
                        None
                    },
                ))
                .into_any_element(),
        );
    }

    let nav_section = section(
        "Moving around",
        Some("Keyboard navigation inside launcher lists.".into()),
        nav_rows,
        &t,
    );

    // ------------------------------------------------------------- Action keys
    let e_unbound = cx.entity().downgrade();
    let action_keys_row = view.row_anchor(
        RowAnchor::ShortcutsActionKeys,
        "Action keys",
        Some("Shortcuts that act on the selected launcher row. Filter by name or show unbound actions.".into()),
        div()
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(10.0))
            .child(
                div()
                    .w(px(200.0))
                    .max_w_full()
                    .child(text_field(
                        "shortcuts-action-filter",
                        &view.panels.action_filter_input,
                        false,
                        false,
                        None,
                        None,
                        &t,
                        None,
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(t.text_secondary)
                            .child("Show unbound"),
                    )
                    .child(toggle(
                        "shortcuts-show-unbound",
                        view.panels.show_unbound_actions,
                        false,
                        &t,
                        move |next, _, cx| {
                            if let Some(v) = e_unbound.upgrade() {
                                v.update(cx, |view, cx| {
                                    view.panels.show_unbound_actions = next;
                                    cx.notify();
                                });
                            }
                        },
                    )),
            )
            .into_any_element(),
        narrow || compact,
        false,
    );

    let filter_q = view.panels.action_filter.trim().to_ascii_lowercase();
    let mut action_rows: Vec<AnyElement> = vec![action_keys_row.into_any_element()];

    for act in view.panels.action_shortcuts.iter().filter(|a| {
        if !view.panels.show_unbound_actions && a.chord.is_empty() && !a.overridden {
            return false;
        }
        if filter_q.is_empty() {
            return true;
        }
        a.title.to_ascii_lowercase().contains(&filter_q)
            || a.group.to_ascii_lowercase().contains(&filter_q)
            || a.chord.to_ascii_lowercase().contains(&filter_q)
    }) {
        let act_id = act.id.clone();
        let rec_key = SharedString::from(format!("{KEY_ACTION_PREFIX}{act_id}"));
        let is_rec = view.recording_key().is_some_and(|r| r.key == rec_key);
        let conflict = view.recorder_note_for(rec_key.as_ref()).or_else(|| {
            act.contested
                .as_ref()
                .map(|other| SharedString::from(format!("Clashes with {other}")))
        });
        let e_start = cx.entity().downgrade();
        let e_cancel = cx.entity().downgrade();
        let e_clear = cx.entity().downgrade();
        let start_key = rec_key.clone();
        let clear_act_key = rec_key.clone();
        let clear_id = act_id.clone();

        action_rows.push(
            div()
                .w_full()
                .px(px(ROW_PAD_X))
                .py(px(8.0))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.0))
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
                                .text_color(t.text_primary)
                                .truncate()
                                .child(act.title.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.text_muted)
                                .child(act.group),
                        ),
                )
                .child(key_recorder(
                    &format!("shortcuts-action-{act_id}"),
                    &act.chord,
                    is_rec,
                    conflict,
                    &t,
                    move |_, cx| {
                        if let Some(v) = e_start.upgrade() {
                            v.update(cx, |view, cx| {
                                view.start_recording_key(start_key.clone(), cx)
                            });
                        }
                    },
                    Some(Box::new(move |_, cx| {
                        if let Some(v) = e_cancel.upgrade() {
                            v.update(cx, |view, cx| view.cancel_recording_key(cx));
                        }
                    })),
                    Some(Box::new(move |_, cx| {
                        if let Some(v) = e_clear.upgrade() {
                            v.update(cx, |view, cx| {
                                let id = clear_id.clone();
                                view.clear_recorder_note_for(clear_act_key.as_ref());
                                view.status_note = Some("Shortcut cleared".into());
                                view.update_prefs_and_refresh(
                                    |p| {
                                        p.action_keys.overrides.insert(id, String::new());
                                    },
                                    PostSaveRefresh::Shortcuts,
                                    cx,
                                );
                            });
                        }
                    })),
                ))
                .into_any_element(),
        );
    }

    // Extra keys: rendered live from `keyboard_reference()` (every active reference line
    // not already represented in `action_shortcuts`), so the list never lies or drifts.
    let mut ref_lines = div()
        .w_full()
        .px(px(ROW_PAD_X))
        .pb(px(12.0))
        .flex()
        .flex_col()
        .gap(px(6.0));
    let mut extra_count = 0usize;
    for sec in &view.panels.keyboard_reference {
        if sec.title == ACTING {
            continue;
        }
        for line in &sec.keys {
            extra_count += 1;
            ref_lines = ref_lines.child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(t.text_secondary)
                            .child(format!("{} - {}", sec.title, line.does)),
                    )
                    .child(chord_keycaps(&line.chord, &t)),
            );
        }
    }
    let extra_keys_row = view.row_anchor(
        RowAnchor::ShortcutsExtraKeys,
        "Extra keys",
        Some(
            "Live summary of active launcher and global shortcuts from the keyboard reference."
                .into(),
        ),
        div()
            .text_size(px(12.0))
            .text_color(t.text_muted)
            .child(format!("{extra_count} active"))
            .into_any_element(),
        narrow,
        false,
    );
    action_rows.push(extra_keys_row.into_any_element());
    if extra_count > 0 {
        action_rows.push(ref_lines.into_any_element());
    }

    let actions_section = section(
        "Action keys",
        Some("Per-action chords and built-in launcher shortcuts.".into()),
        action_rows,
        &t,
    );

    // ---------------------------------------------------------- Custom layouts
    let editing_layout = view.panels.layout_editing_idx.is_some();
    let e_save_layout = cx.entity().downgrade();
    let e_cancel_layout = cx.entity().downgrade();
    let layouts_header = view.row_anchor(
        RowAnchor::ShortcutsCustomLayouts,
        "Custom layouts",
        Some(
            "Custom window rectangles (percent x, y, width, height) bindable to a global key."
                .into(),
        ),
        div()
            .text_size(px(12.0))
            .text_color(t.text_muted)
            .child(format!("{} saved", prefs.layouts.len()))
            .into_any_element(),
        narrow,
        false,
    );

    let layout_form = div()
        .w_full()
        .px(px(ROW_PAD_X))
        .pb(px(12.0))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .w_full()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.0))
                .child(div().w(px(150.0)).child(text_field(
                    "shortcuts-layout-name",
                    &view.panels.layout_name_input,
                    false,
                    false,
                    None,
                    None,
                    &t,
                    None,
                )))
                .child(div().w(px(64.0)).child(text_field(
                    "shortcuts-layout-x",
                    &view.panels.layout_x_input,
                    true,
                    false,
                    None,
                    None,
                    &t,
                    None,
                )))
                .child(div().w(px(64.0)).child(text_field(
                    "shortcuts-layout-y",
                    &view.panels.layout_y_input,
                    true,
                    false,
                    None,
                    None,
                    &t,
                    None,
                )))
                .child(div().w(px(68.0)).child(text_field(
                    "shortcuts-layout-w",
                    &view.panels.layout_w_input,
                    true,
                    false,
                    None,
                    None,
                    &t,
                    None,
                )))
                .child(div().w(px(68.0)).child(text_field(
                    "shortcuts-layout-h",
                    &view.panels.layout_h_input,
                    true,
                    false,
                    None,
                    None,
                    &t,
                    None,
                )))
                .child(view.panel_button(
                    "shortcuts-add-layout",
                    if editing_layout {
                        "Save layout"
                    } else {
                        "Add layout"
                    },
                    move |window, cx| {
                        if let Some(v) = e_save_layout.upgrade() {
                            v.update(cx, |view, cx| save_layout_draft(view, window, cx));
                        }
                    },
                ))
                .when(editing_layout, |this| {
                    this.child(view.panel_button(
                        "shortcuts-cancel-layout",
                        "Cancel",
                        move |window, cx| {
                            if let Some(v) = e_cancel_layout.upgrade() {
                                v.update(cx, |view, cx| {
                                    view.panels.layout_editing_idx = None;
                                    view.panels.layout_error = None;
                                    view.panels
                                        .layout_name_input
                                        .update(cx, |f, cx| f.set_value("", window, cx));
                                    cx.notify();
                                });
                            }
                        },
                    ))
                }),
        )
        .when_some(view.panels.layout_error.clone(), |this, err| {
            this.child(notice_banner(err, true, &t))
        });

    let mut layout_rows: Vec<AnyElement> = vec![
        layouts_header.into_any_element(),
        layout_form.into_any_element(),
    ];
    for (idx, layout) in prefs.layouts.iter().enumerate() {
        let e_edit = cx.entity().downgrade();
        let e_bind = cx.entity().downgrade();
        let e_rm = cx.entity().downgrade();
        let layout_snap = layout.clone();
        let bind_id = layout.id.clone();
        let bound_chord = prefs
            .bindings
            .iter()
            .find(|b| {
                b.action == "flashrail.window.layout"
                    && b.argument.as_deref() == Some(layout.id.as_str())
                    && !b.accelerator.is_empty()
            })
            .map(|b| b.accelerator.clone());

        layout_rows.push(
            div()
                .w_full()
                .px(px(ROW_PAD_X))
                .py(px(9.0))
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.text_primary)
                                .child(layout.name.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(t.text_secondary)
                                .child(format!(
                                    "x {:.0}% | y {:.0}% | w {:.0}% | h {:.0}%",
                                    layout.x * 100.0,
                                    layout.y * 100.0,
                                    layout.width * 100.0,
                                    layout.height * 100.0
                                )),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .when_some(bound_chord, |this, chord| {
                            this.child(chord_keycaps(&chord, &t))
                        })
                        .child(view.panel_button(
                            ("shortcuts-layout-edit", idx),
                            "Edit",
                            move |window, cx| {
                                if let Some(v) = e_edit.upgrade() {
                                    let snap = layout_snap.clone();
                                    v.update(cx, |view, cx| {
                                        view.panels.layout_editing_idx = Some(idx);
                                        view.panels.layout_error = None;
                                        view.panels
                                            .layout_name_input
                                            .update(cx, |f, cx| f.set_value(snap.name, window, cx));
                                        view.panels.layout_x_input.update(cx, |f, cx| {
                                            f.set_value(
                                                format!("{:.0}", snap.x * 100.0),
                                                window,
                                                cx,
                                            )
                                        });
                                        view.panels.layout_y_input.update(cx, |f, cx| {
                                            f.set_value(
                                                format!("{:.0}", snap.y * 100.0),
                                                window,
                                                cx,
                                            )
                                        });
                                        view.panels.layout_w_input.update(cx, |f, cx| {
                                            f.set_value(
                                                format!("{:.0}", snap.width * 100.0),
                                                window,
                                                cx,
                                            )
                                        });
                                        view.panels.layout_h_input.update(cx, |f, cx| {
                                            f.set_value(
                                                format!("{:.0}", snap.height * 100.0),
                                                window,
                                                cx,
                                            )
                                        });
                                        cx.notify();
                                    });
                                }
                            },
                        ))
                        .child(view.panel_button(
                            ("shortcuts-layout-bind", idx),
                            "Set a key",
                            move |_, cx| {
                                if let Some(v) = e_bind.upgrade() {
                                    let id = bind_id.clone();
                                    v.update(cx, |view, cx| {
                                        let existing = view.prefs.bindings.iter().position(|b| {
                                            b.action == "flashrail.window.layout"
                                                && b.argument.as_deref() == Some(id.as_str())
                                        });
                                        let target_idx = match existing {
                                            Some(pos) => pos,
                                            None => {
                                                let pos = view.prefs.bindings.len();
                                                view.update_prefs_and_refresh(
                                                    |p| {
                                                        p.bindings.push(Binding {
                                                            accelerator: String::new(),
                                                            action: "flashrail.window.layout"
                                                                .to_string(),
                                                            source: BindingSource::ForegroundWindow,
                                                            replace: false,
                                                            argument: Some(id),
                                                        });
                                                    },
                                                    PostSaveRefresh::Shortcuts,
                                                    cx,
                                                );
                                                pos
                                            }
                                        };
                                        view.start_recording_key(
                                            SharedString::from(format!(
                                                "{KEY_BINDING_PREFIX}{target_idx}"
                                            )),
                                            cx,
                                        );
                                    });
                                }
                            },
                        ))
                        .child(view.panel_button(
                            ("shortcuts-layout-rm", idx),
                            "Remove",
                            move |_, cx| {
                                if let Some(v) = e_rm.upgrade() {
                                    v.update(cx, |view, cx| {
                                        if view.panels.layout_editing_idx == Some(idx) {
                                            view.panels.layout_editing_idx = None;
                                        }
                                        view.update_prefs_and_refresh(
                                            |p| {
                                                if idx < p.layouts.len() {
                                                    p.layouts.remove(idx);
                                                }
                                            },
                                            PostSaveRefresh::Shortcuts,
                                            cx,
                                        );
                                    });
                                }
                            },
                        )),
                )
                .into_any_element(),
        );
    }

    let layouts_section = section(
        "Custom layouts",
        Some("Define custom screen positions for window management actions.".into()),
        layout_rows,
        &t,
    );

    div()
        .w_full()
        .flex()
        .flex_col()
        .child(keymap_section)
        .child(global_section)
        .child(nav_section)
        .child(actions_section)
        .child(layouts_section)
}

fn parse_pct(raw: &str, label: &str) -> Result<f64, String> {
    let val: f64 = raw
        .trim()
        .trim_end_matches('%')
        .trim()
        .parse()
        .map_err(|_| format!("{label} must be a number between 0 and 100."))?;
    if !val.is_finite() || !(0.0..=100.0).contains(&val) {
        return Err(format!("{label} must be between 0 and 100."));
    }
    Ok(val / 100.0)
}

fn save_layout_draft(
    view: &mut SettingsView,
    window: &mut gpui_kit::Window,
    cx: &mut Context<SettingsView>,
) {
    let name = view
        .panels
        .layout_name_input
        .read(cx)
        .value()
        .trim()
        .to_string();
    if name.is_empty() {
        view.panels.layout_error = Some("Enter a layout name.".into());
        cx.notify();
        return;
    }
    let x = match parse_pct(&view.panels.layout_x_input.read(cx).value(), "X") {
        Ok(v) => v,
        Err(e) => {
            view.panels.layout_error = Some(e.into());
            cx.notify();
            return;
        }
    };
    let y = match parse_pct(&view.panels.layout_y_input.read(cx).value(), "Y") {
        Ok(v) => v,
        Err(e) => {
            view.panels.layout_error = Some(e.into());
            cx.notify();
            return;
        }
    };
    let width = match parse_pct(&view.panels.layout_w_input.read(cx).value(), "Width") {
        Ok(v) if v >= 0.05 => v,
        Ok(_) => {
            view.panels.layout_error = Some("Width must be at least 5%.".into());
            cx.notify();
            return;
        }
        Err(e) => {
            view.panels.layout_error = Some(e.into());
            cx.notify();
            return;
        }
    };
    let height = match parse_pct(&view.panels.layout_h_input.read(cx).value(), "Height") {
        Ok(v) if v >= 0.05 => v,
        Ok(_) => {
            view.panels.layout_error = Some("Height must be at least 5%.".into());
            cx.notify();
            return;
        }
        Err(e) => {
            view.panels.layout_error = Some(e.into());
            cx.notify();
            return;
        }
    };

    let editing = view.panels.layout_editing_idx.take();
    view.panels.layout_error = None;
    view.panels
        .layout_name_input
        .update(cx, |f, cx| f.set_value("", window, cx));
    view.update_prefs_and_refresh(
        |p| {
            if let Some(idx) = editing {
                if let Some(existing) = p.layouts.get_mut(idx) {
                    existing.name = name;
                    existing.x = x;
                    existing.y = y;
                    existing.width = width;
                    existing.height = height;
                    return;
                }
            }
            let next_num = (1usize..)
                .find(|n| !p.layouts.iter().any(|l| l.id == format!("layout-{n}")))
                .unwrap_or(1);
            p.layouts.push(Layout {
                id: format!("layout-{next_num}"),
                name,
                x,
                y,
                width,
                height,
            });
        },
        PostSaveRefresh::Shortcuts,
        cx,
    );
}
