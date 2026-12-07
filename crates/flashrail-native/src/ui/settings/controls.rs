//! Reusable Spectral Monochrome GPUI control primitives for the Settings window.
//!
//! Every interactive overlay (`Select` popover, narrow drawer) renders through
//! `deferred(anchored()...).with_priority(20)` (popovers) or `.with_priority(10)`
//! (drawer) with `.occlude()` and `.on_mouse_down_out(...)` so menus never clip
//! inside `overflow_y_scroll()` containers (M1). Every `KeyRecorder` renders
//! strictly Windows keycaps (`Win`, `Ctrl`, `Alt`, `Shift`, `Enter`, `Esc`,
//! `Backspace`, `Del`, `Space`, `Tab`, arrows) with zero macOS symbols (M3).
//! Every `Row` records its painted Y offset relative to the scroll viewport
//! under its typed [`RowAnchor`] for accurate search jumping (M6).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use flashrail_core::launcher::keys::KeyInput;
use flashrail_core::status::Trouble;
use gpui_kit::base::input::{Input, InputState};
use gpui_kit::{
    anchored, canvas, deferred, div, point, prelude::*, px, Anchor, AnyElement, App, Bounds,
    BoxShadow, ClickEvent, Div, DragMoveEvent, ElementId, EmptyView, Entity, FocusHandle,
    FontWeight, Hsla, KeyDownEvent, MouseButton, MouseDownEvent, PathBuilder, Pixels, ScrollHandle,
    SharedString, Window,
};

use crate::ui::guard::guard;
use crate::ui::settings::search::{PanelId, RowAnchor};
use crate::ui::settings::tokens::{
    SettingsTokens, CONTROL_HEIGHT, CONTROL_HEIGHT_COMPACT, KEYCAP_RADIUS, POPOVER_RADIUS,
    SECTION_GAP, SECTION_RADIUS, SLIDER_READOUT_WIDTH,
};
pub(crate) use crate::ui::settings::tokens::{CONTROL_RADIUS, ROW_PAD_X};

/// Crisp 12 px vector chevron (`caret-down` / `caret-up`) for `Select` triggers (W9-M2).
fn caret_glyph(up: bool, colour: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let unit = bounds.size.width / 12.0;
            let at = |x: f32, y: f32| point(bounds.origin.x + unit * x, bounds.origin.y + unit * y);
            let mut stroke = PathBuilder::stroke(unit * 1.45);
            if up {
                stroke.move_to(at(2.8, 7.6));
                stroke.line_to(at(6.0, 4.4));
                stroke.line_to(at(9.2, 7.6));
            } else {
                stroke.move_to(at(2.8, 4.4));
                stroke.line_to(at(6.0, 7.6));
                stroke.line_to(at(9.2, 4.4));
            }
            if let Ok(path) = stroke.build() {
                window.paint_path(path, colour);
            }
        },
    )
    .size(px(12.0))
    .flex_none()
}

/// Crisp 13 px vector sidebar-toggle icon for the narrow drawer button (W9-m3).
pub(crate) fn sidebar_glyph(colour: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let unit = bounds.size.width / 13.0;
            let at = |x: f32, y: f32| point(bounds.origin.x + unit * x, bounds.origin.y + unit * y);
            let mut stroke = PathBuilder::stroke(unit * 1.25);
            // Outer rounded-feel sidebar box + inner vertical rail divider.
            stroke.move_to(at(2.0, 2.2));
            stroke.line_to(at(11.0, 2.2));
            stroke.line_to(at(11.0, 10.8));
            stroke.line_to(at(2.0, 10.8));
            stroke.close();
            stroke.move_to(at(5.2, 2.2));
            stroke.line_to(at(5.2, 10.8));
            if let Ok(path) = stroke.build() {
                window.paint_path(path, colour);
            }
        },
    )
    .size(px(13.0))
    .flex_none()
}

/// Wraps a custom block (like the Appearance Theme gallery) with [`RowAnchor`]
/// Y-offset tracking and search-jump highlight pulse without adding a row header.
#[allow(clippy::too_many_arguments)]
pub fn anchor_wrapper(
    anchor: RowAnchor,
    row_offsets: &RowOffsets,
    viewport_y: &Rc<RefCell<f32>>,
    scroll_handle: &ScrollHandle,
    highlighted: bool,
    reduce_motion: bool,
    tokens: &SettingsTokens,
    inner: Div,
) -> Div {
    let map = row_offsets.clone();
    let vp = viewport_y.clone();
    let handle = scroll_handle.clone();
    let tracker = canvas(
        move |bounds, _, _| {
            let scroll_y = f32::from(handle.offset().y);
            let rel_y = f32::from(bounds.origin.y) - *vp.borrow() - scroll_y;
            map.borrow_mut().insert(anchor, rel_y.max(0.0));
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full();

    let mut container = div().relative().w_full().child(tracker).child(inner);
    if highlighted {
        container = container.bg(tokens.row_highlight);
        if reduce_motion {
            container = container.border_l_2().border_color(tokens.focus_ring);
        }
    }
    container
}

/// Shared callback taking `(window, app)` with no return value.
pub type UnitCallback = Box<dyn Fn(&mut Window, &mut App) + 'static>;

/// Shared callback invoked when a slider steps or drags to a new value.
pub type SliderStepCallback = Box<dyn Fn(f32, &mut Window, &mut App) + 'static>;

/// Optional action button tuple for [`empty_state`]: `(element_id, label, callback)`.
pub type EmptyStateAction = (&'static str, SharedString, UnitCallback);

/// Shared map recording each painted [`RowAnchor`]'s content-relative Y offset
/// during prepaint/paint so Settings Search can jump via `scroll_handle.set_offset`.
pub type RowOffsets = Rc<RefCell<HashMap<RowAnchor, f32>>>;

/// Shared map capturing each `Select` trigger's painted window bounds so its
/// deferred popover attaches cleanly to the trigger without clipping.
pub type TriggerBounds = Rc<RefCell<HashMap<SharedString, Bounds<Pixels>>>>;

/// `Section` container: elevated `#161619` group surface with `1 px` border,
/// `24 px` topic separation, and `1 px` inset `#202024` row hairlines.
pub fn section(
    title: impl Into<SharedString>,
    description: Option<SharedString>,
    rows: Vec<AnyElement>,
    tokens: &SettingsTokens,
) -> Div {
    let mut tray = div()
        .w_full()
        .rounded(px(SECTION_RADIUS))
        .bg(tokens.section_bg)
        .border_1()
        .border_color(tokens.section_border)
        .overflow_hidden()
        .flex()
        .flex_col();

    let count = rows.len();
    for (idx, row) in rows.into_iter().enumerate() {
        tray = tray.child(row);
        if idx + 1 < count {
            tray = tray.child(
                div()
                    .w_full()
                    .px(px(ROW_PAD_X))
                    .child(div().h(px(1.0)).w_full().bg(tokens.row_hairline)),
            );
        }
    }

    div()
        .w_full()
        .mb(px(SECTION_GAP))
        .flex()
        .flex_col()
        .child(
            div()
                .pb(px(6.0))
                .px(px(2.0))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(tokens.text_secondary)
                        .child(title.into()),
                )
                .when_some(description, |this, desc| {
                    this.child(
                        div()
                            .text_size(px(11.5))
                            .line_height(px(16.0))
                            .text_color(tokens.text_muted)
                            .child(desc),
                    )
                }),
        )
        .child(tray)
}

/// `Row` primitive: label, muted hint, right-aligned cap-height control,
/// responsive stacking at narrow widths, search highlight, and live prepaint
/// Y-offset recording for M6 row scrolling.
#[allow(clippy::too_many_arguments)]
pub fn row(
    anchor: Option<RowAnchor>,
    offsets: Option<&RowOffsets>,
    scroll_viewport_y: Option<&Rc<RefCell<f32>>>,
    scroll_handle: Option<&ScrollHandle>,
    title: impl Into<SharedString>,
    hint: Option<SharedString>,
    control: AnyElement,
    narrow: bool,
    highlighted: bool,
    reduce_motion: bool,
    disabled: bool,
    tokens: &SettingsTokens,
) -> Div {
    let title_color = if disabled {
        tokens.text_muted
    } else {
        tokens.text_primary
    };
    let hint_color = if disabled {
        tokens.text_muted
    } else {
        tokens.text_secondary
    };

    let tracker = anchor
        .zip(offsets.cloned())
        .zip(scroll_viewport_y.cloned())
        .zip(scroll_handle.cloned())
        .map(|(((row_anchor, map), viewport_y), scroll)| {
            canvas(
                move |bounds, _, _| {
                    // Read live prepaint viewport Y and scroll offset so switching panels
                    // never records stale render-time values (C1).
                    // painted_y = scroll_viewport_top + content_y + scroll_offset_y
                    // => content_y = painted_y - scroll_viewport_top - scroll_offset_y
                    let origin_y = *viewport_y.borrow();
                    let offset_y = f32::from(scroll.offset().y);
                    let content_y = f32::from(bounds.origin.y) - origin_y - offset_y;
                    map.borrow_mut().insert(row_anchor, content_y.max(0.0));
                },
                |_, _, _, _| {},
            )
            .absolute()
            .top_0()
            .left_0()
            .w(px(1.0))
            .h(px(1.0))
        });

    let label_col = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(
            div()
                .text_size(px(13.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(title_color)
                .child(title.into()),
        )
        .when_some(hint, |this, text| {
            this.child(
                div()
                    .text_size(px(11.5))
                    .line_height(px(16.0))
                    .text_color(hint_color)
                    .child(text),
            )
        });

    let mut container = div()
        .relative()
        .w_full()
        .min_h(px(40.0))
        .px(px(ROW_PAD_X))
        .py(px(9.0))
        .when(highlighted, |this| this.bg(tokens.row_highlight))
        .when(highlighted && reduce_motion, |this| {
            this.child(
                div()
                    .absolute()
                    .left_0()
                    .top(px(6.0))
                    .bottom(px(6.0))
                    .w(px(2.0))
                    .rounded(px(1.0))
                    .bg(tokens.nav_pill),
            )
        })
        .children(tracker);

    if narrow {
        container = container
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(label_col)
            .child(div().w_full().flex().items_center().child(control));
    } else {
        container = container
            .flex()
            .items_center()
            .justify_between()
            .gap(px(14.0))
            .child(label_col)
            .child(div().flex_none().flex().items_center().child(control));
    }
    container
}

/// `Toggle` switch: crisp Spectral monochrome pill switch.
pub fn toggle(
    id: impl Into<ElementId>,
    checked: bool,
    disabled: bool,
    tokens: &SettingsTokens,
    on_toggle: impl Fn(bool, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let track = if disabled {
        tokens.switch_disabled_track
    } else if checked {
        tokens.switch_on_track
    } else {
        tokens.switch_off_track
    };
    let thumb = if disabled {
        tokens.text_muted.opacity(0.65)
    } else if checked {
        tokens.switch_on_thumb
    } else {
        tokens.switch_off_thumb
    };
    let next = !checked;

    div()
        .id(id)
        .w(px(36.0))
        .h(px(20.0))
        .rounded(px(10.0))
        .bg(track)
        .border_1()
        .border_color(if checked && !disabled {
            track
        } else {
            tokens.control_border
        })
        .px(px(2.0))
        .flex()
        .items_center()
        .when(checked, |this| this.justify_end())
        .when(!checked, |this| this.justify_start())
        .when(!disabled, |this| {
            this.cursor_pointer()
                .on_click(move |_: &ClickEvent, window, cx| {
                    guard("settings toggle click", || on_toggle(next, window, cx))
                })
        })
        .child(div().w(px(14.0)).h(px(14.0)).rounded(px(7.0)).bg(thumb))
}

/// One option inside a [`segmented`] control.
pub struct SegmentedOption {
    pub value: SharedString,
    pub label: SharedString,
}

/// `Segmented` control: tactile single-height segmented buttons that wrap
/// cleanly at narrow widths.
pub fn segmented(
    id_prefix: &'static str,
    options: &[SegmentedOption],
    selected: &str,
    disabled: bool,
    tokens: &SettingsTokens,
    on_change: impl Fn(SharedString, &mut Window, &mut App) + Clone + 'static,
) -> Div {
    let mut group = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(2.0))
        .p(px(2.0))
        .rounded(px(CONTROL_RADIUS + 2.0))
        .bg(tokens.control_bg)
        .border_1()
        .border_color(tokens.control_border);

    for (idx, opt) in options.iter().enumerate() {
        let active = opt.value.as_ref() == selected;
        let value = opt.value.clone();
        let cb = on_change.clone();
        let mut btn = div()
            .id((id_prefix, idx))
            .h(px(CONTROL_HEIGHT_COMPACT))
            .px(px(9.0))
            .rounded(px(CONTROL_RADIUS - 1.0))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(12.0))
            .font_weight(if active {
                FontWeight::MEDIUM
            } else {
                FontWeight::NORMAL
            })
            .bg(if active {
                tokens.control_pressed
            } else {
                gpui_kit::transparent_black()
            })
            .text_color(if disabled {
                tokens.text_muted
            } else if active {
                tokens.text_primary
            } else {
                tokens.text_secondary
            })
            .child(opt.label.clone());

        if !disabled {
            btn = btn
                .cursor_pointer()
                .on_click(move |_: &ClickEvent, window, cx| {
                    guard("settings segmented click", || cb(value.clone(), window, cx))
                });
        }
        group = group.child(btn);
    }
    group
}

/// One choice inside a [`Select`] dropdown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectOption {
    pub value: SharedString,
    pub label: SharedString,
}

/// State of a currently open [`Select`] popover held on `SettingsView`.
#[derive(Clone, Debug)]
pub struct OpenSelect {
    pub key: SharedString,
    pub options: Vec<SelectOption>,
    pub selected: SharedString,
    pub highlighted: usize,
    pub trigger_bounds: Bounds<Pixels>,
}

/// 5a. `Select` trigger button: captures its painted window bounds so the
/// deferred popover attaches directly below/above it without clipping inside
/// scrolling containers (M1).
#[allow(clippy::too_many_arguments)]
pub fn select_trigger(
    id: impl Into<ElementId>,
    key: SharedString,
    current_label: impl Into<SharedString>,
    open: bool,
    disabled: bool,
    bounds_map: &TriggerBounds,
    tokens: &SettingsTokens,
    on_toggle: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let map = bounds_map.clone();
    let capture_key = key.clone();
    let tracker = canvas(
        move |bounds, _, _| {
            map.borrow_mut().insert(capture_key.clone(), bounds);
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full();

    div()
        .id(id)
        .relative()
        .min_w(px(140.0))
        .h(px(CONTROL_HEIGHT))
        .px(px(9.0))
        .rounded(px(CONTROL_RADIUS))
        .bg(if open {
            tokens.control_hover
        } else {
            tokens.control_bg
        })
        .border_1()
        .border_color(if open {
            tokens.control_border_lit
        } else {
            tokens.control_border
        })
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .text_size(px(12.5))
        .text_color(if disabled {
            tokens.text_muted
        } else {
            tokens.text_primary
        })
        .child(tracker)
        .child(div().truncate().child(current_label.into()))
        .child(caret_glyph(open, tokens.text_muted))
        .when(!disabled, |this| {
            this.cursor_pointer()
                .on_click(move |_: &ClickEvent, window, cx| {
                    guard("settings select trigger", || on_toggle(window, cx))
                })
        })
}

/// 5b. `Select` popover overlay (M1): rendered outside scroll `content_mask`
/// via `deferred(anchored().attach(...).snap_to_window()...).with_priority(20)`
/// with `.occlude()` and `.on_mouse_down_out(...)`.
pub fn select_popover(
    open: &OpenSelect,
    tokens: &SettingsTokens,
    on_choose: impl Fn(SharedString, &mut Window, &mut App) + Clone + 'static,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let min_width = f32::from(open.trigger_bounds.size.width).max(168.0);
    let mut menu = div()
        .id("settings-select-popover")
        .occlude()
        .min_w(px(min_width))
        .max_w(px(320.0))
        .max_h(px(280.0))
        .overflow_y_scroll()
        .p(px(4.0))
        .rounded(px(POPOVER_RADIUS))
        .bg(tokens.popover_bg)
        .border_1()
        .border_color(tokens.popover_border)
        .shadow(vec![BoxShadow {
            color: tokens.popover_shadow,
            offset: point(px(0.0), px(6.0)),
            blur_radius: px(16.0),
            spread_radius: px(-2.0),
            inset: false,
        }])
        .on_mouse_down_out(move |_: &MouseDownEvent, window, cx| {
            guard("settings select dismiss", || on_dismiss(window, cx))
        })
        .flex()
        .flex_col()
        .gap(px(2.0));

    for (idx, opt) in open.options.iter().enumerate() {
        let is_selected = opt.value == open.selected;
        let is_highlighted = idx == open.highlighted;
        let value = opt.value.clone();
        let cb = on_choose.clone();
        menu = menu.child(
            div()
                .id(("settings-select-item", idx))
                .w_full()
                .h(px(28.0))
                .px(px(8.0))
                .rounded(px(CONTROL_RADIUS - 1.0))
                .bg(if is_highlighted {
                    tokens.control_hover
                } else {
                    gpui_kit::transparent_black()
                })
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .text_size(px(13.0))
                .text_color(tokens.text_primary)
                .on_click(move |_: &ClickEvent, window, cx| {
                    guard("settings select item", || cb(value.clone(), window, cx))
                })
                .child(div().truncate().child(opt.label.clone()))
                .when(is_selected, |this| {
                    this.child(
                        div()
                            .flex_none()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(tokens.accent)
                            .child("\u{2713}"),
                    )
                }),
        );
    }

    deferred(
        anchored()
            .anchor(Anchor::TopLeft)
            .attach(open.trigger_bounds, Anchor::BottomLeft)
            .offset(point(px(0.0), px(4.0)))
            .snap_to_window()
            .child(menu),
    )
    .with_priority(20)
    .into_any_element()
}

/// Active drag payload identifying which [`slider`] track owns an in-flight drag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SliderDrag(&'static str);

/// Converts a pointer X coordinate over a slider track into a stepped value
/// clamped to `min..=max`.
pub fn slider_value_from_x(
    click_x: f32,
    track_left: f32,
    track_width: f32,
    min: f32,
    max: f32,
    step: f32,
) -> f32 {
    if track_width <= f32::EPSILON || max <= min {
        return min;
    }
    let ratio = ((click_x - track_left) / track_width).clamp(0.0, 1.0);
    let raw = min + ratio * (max - min);
    if step > f32::EPSILON {
        let steps = ((raw - min) / step).round();
        (min + steps * step).clamp(min, max)
    } else {
        raw.clamp(min, max)
    }
}

/// `Slider` control: clickable and draggable precision track with keyboard
/// `Left`/`Right`/`Home`/`End` support, step buttons, and a fixed `56 px`
/// right-aligned readout box so sibling sliders align cleanly.
#[allow(clippy::too_many_arguments)]
pub fn slider(
    id_prefix: &'static str,
    value: f32,
    min: f32,
    max: f32,
    step: f32,
    readout: impl Into<SharedString>,
    disabled: bool,
    focus_handle: Option<&FocusHandle>,
    tokens: &SettingsTokens,
    on_change: impl Fn(f32, &mut Window, &mut App) + Clone + 'static,
) -> Div {
    let span = (max - min).max(f32::EPSILON);
    let ratio = ((value - min) / span).clamp(0.0, 1.0);
    let track_width = 144.0f32;
    let fill_width = (track_width * ratio).clamp(0.0, track_width);
    let dec_val = (value - step).clamp(min, max);
    let inc_val = (value + step).clamp(min, max);
    let cb_dec = on_change.clone();
    let cb_inc = on_change.clone();
    let cb_down = on_change.clone();
    let cb_drag = on_change.clone();
    let cb_key = on_change;

    let track_bounds = Rc::new(Cell::new((0.0f32, track_width)));
    let capture_bounds = track_bounds.clone();
    let down_bounds = track_bounds;

    let step_btn =
        |suffix: &'static str, glyph: &'static str, target: f32, cb: SliderStepCallback| {
            div()
                .id(SharedString::from(format!("{id_prefix}-{suffix}")))
                .w(px(22.0))
                .h(px(22.0))
                .rounded(px(CONTROL_RADIUS - 1.0))
                .bg(tokens.control_bg)
                .border_1()
                .border_color(tokens.control_border)
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.0))
                .text_color(if disabled {
                    tokens.text_muted
                } else {
                    tokens.text_primary
                })
                .when(!disabled, |this| {
                    this.cursor_pointer()
                        .on_click(move |_: &ClickEvent, window, cx| {
                            guard("settings slider step", || {
                                if (target - value).abs() > f32::EPSILON {
                                    cb(target, window, cx);
                                }
                            })
                        })
                })
                .child(glyph)
        };

    let track_tracker = canvas(
        move |bounds, _, _| {
            capture_bounds.set((f32::from(bounds.origin.x), f32::from(bounds.size.width)));
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full();

    let mut track = div()
        .id(SharedString::from(format!("{id_prefix}-track")))
        .relative()
        .w(px(track_width))
        .h(px(18.0))
        .flex()
        .items_center()
        .child(track_tracker)
        .child(
            div()
                .w_full()
                .h(px(4.0))
                .rounded(px(2.0))
                .bg(tokens.switch_off_track)
                .overflow_hidden()
                .child(div().h_full().w(px(fill_width)).bg(if disabled {
                    tokens.text_muted
                } else {
                    tokens.accent
                })),
        )
        .child(
            div()
                .absolute()
                .left(px((fill_width - 5.0).clamp(0.0, track_width - 10.0)))
                .w(px(10.0))
                .h(px(16.0))
                .rounded(px(5.0))
                .bg(if disabled {
                    tokens.text_muted
                } else if tokens.light {
                    gpui_kit::rgb(0xFFFFFF).into()
                } else {
                    tokens.text_primary
                })
                .border_1()
                .border_color(if disabled {
                    tokens.control_border
                } else {
                    tokens.control_border_lit
                })
                .shadow(vec![BoxShadow {
                    color: tokens.popover_shadow.opacity(0.35),
                    offset: point(px(0.0), px(1.0)),
                    blur_radius: px(3.0),
                    spread_radius: px(0.0),
                    inset: false,
                }]),
        );

    if let Some(fh) = focus_handle {
        track = track.track_focus(fh);
    }

    if !disabled {
        let focus_on_click = focus_handle.cloned();
        track = track
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                move |event: &MouseDownEvent, window, cx| {
                    guard("settings slider track down", || {
                        if let Some(fh) = &focus_on_click {
                            window.focus(fh, cx);
                        }
                        let (left, width) = down_bounds.get();
                        let next = slider_value_from_x(
                            f32::from(event.position.x),
                            left,
                            width,
                            min,
                            max,
                            step,
                        );
                        if (next - value).abs() > f32::EPSILON {
                            cb_down(next, window, cx);
                        }
                    })
                },
            )
            .on_drag(SliderDrag(id_prefix), |_, _, _, cx| {
                guard("settings slider drag start", || cx.new(|_| EmptyView))
            })
            .on_drag_move::<SliderDrag>(move |drag: &DragMoveEvent<SliderDrag>, window, cx| {
                guard("settings slider track drag", || {
                    if drag.drag(cx).0 == id_prefix {
                        let next = slider_value_from_x(
                            f32::from(drag.event.position.x),
                            f32::from(drag.bounds.origin.x),
                            f32::from(drag.bounds.size.width),
                            min,
                            max,
                            step,
                        );
                        if (next - value).abs() > f32::EPSILON {
                            cb_drag(next, window, cx);
                        }
                    }
                })
            })
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                guard("settings slider key", || {
                    let next = match event.keystroke.key.to_ascii_lowercase().as_str() {
                        "left" | "arrowleft" | "down" | "arrowdown" => {
                            Some((value - step).clamp(min, max))
                        }
                        "right" | "arrowright" | "up" | "arrowup" => {
                            Some((value + step).clamp(min, max))
                        }
                        "home" => Some(min),
                        "end" => Some(max),
                        "pageup" => Some((value + step * 5.0).clamp(min, max)),
                        "pagedown" => Some((value - step * 5.0).clamp(min, max)),
                        _ => None,
                    };
                    if let Some(target) = next {
                        cx.stop_propagation();
                        if (target - value).abs() > f32::EPSILON {
                            cb_key(target, window, cx);
                        }
                    }
                })
            });
    }

    div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(step_btn("dec", "-", dec_val, Box::new(cb_dec)))
        .child(track)
        .child(step_btn("inc", "+", inc_val, Box::new(cb_inc)))
        .child(
            div()
                .w(px(SLIDER_READOUT_WIDTH))
                .flex()
                .justify_end()
                .text_size(px(12.5))
                .text_color(tokens.text_secondary)
                .child(readout.into()),
        )
}

/// `TextField` control: styled Spectral well wrapping
/// `gpui_kit::base::input::Input`, supporting secret reveal toggle, monospace
/// font, and inline error messaging.
#[allow(clippy::too_many_arguments)]
pub fn text_field(
    id: impl Into<ElementId>,
    state: &Entity<InputState>,
    mono: bool,
    disabled: bool,
    secret_revealed: Option<bool>,
    error: Option<SharedString>,
    tokens: &SettingsTokens,
    on_toggle_secret: Option<UnitCallback>,
) -> Div {
    let mut well = div()
        .w_full()
        .min_w_0()
        .h(px(CONTROL_HEIGHT))
        .px(px(9.0))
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
        .flex()
        .items_center()
        .gap(px(6.0))
        .text_size(px(12.5))
        .text_color(if disabled {
            tokens.text_muted
        } else {
            tokens.text_primary
        })
        .when(mono, |this| this.font_family("Cascadia Mono"))
        .child(if disabled {
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(tokens.text_muted)
                .child("Disabled")
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_w_0()
                .child(Input::new(state))
                .into_any_element()
        });

    if !disabled {
        if let (Some(revealed), Some(cb)) = (secret_revealed, on_toggle_secret) {
            well = well.child(
                div()
                    .id(id)
                    .flex_none()
                    .px(px(6.0))
                    .py(px(2.0))
                    .rounded(px(4.0))
                    .text_size(px(11.5))
                    .text_color(tokens.text_secondary)
                    .cursor_pointer()
                    .on_click(move |_: &ClickEvent, window, cx| {
                        guard("settings secret reveal toggle", || cb(window, cx))
                    })
                    .child(if revealed { "Hide" } else { "Show" }),
            );
        }
    }

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(well)
        .when_some(error, |this, msg| {
            this.child(
                div()
                    .text_size(px(12.0))
                    .text_color(tokens.danger_text)
                    .child(msg),
            )
        })
}

/// 8a. Formats a single Windows key token for display inside a keycap.
///
/// Strictly Windows vocabulary (`Win`, `Ctrl`, `Alt`, `Shift`, `Enter`, `Esc`,
/// `Backspace`, `Del`, `Space`, `Tab`, arrows) and NEVER macOS glyphs.
pub fn windows_keycap_label(token: &str) -> String {
    let trimmed = token.trim();
    match trimmed.to_ascii_lowercase().as_str() {
        "ctrl" | "control" => "Ctrl".to_string(),
        "alt" | "option" => "Alt".to_string(),
        "shift" => "Shift".to_string(),
        "win" | "super" | "meta" | "platform" | "cmd" | "command" => "Win".to_string(),
        "space" | " " => "Space".to_string(),
        "enter" | "return" => "Enter".to_string(),
        "esc" | "escape" => "Esc".to_string(),
        "backspace" | "back" => "Backspace".to_string(),
        "del" | "delete" => "Del".to_string(),
        "tab" => "Tab".to_string(),
        "up" | "arrowup" => "Up".to_string(),
        "down" | "arrowdown" => "Down".to_string(),
        "left" | "arrowleft" => "Left".to_string(),
        "right" | "arrowright" => "Right".to_string(),
        "pageup" => "PgUp".to_string(),
        "pagedown" => "PgDn".to_string(),
        "home" => "Home".to_string(),
        "end" => "End".to_string(),
        "insert" => "Ins".to_string(),
        other if other.len() == 1 => other.to_ascii_uppercase(),
        other if other.starts_with('f') && other[1..].chars().all(|c| c.is_ascii_digit()) => {
            other.to_ascii_uppercase()
        }
        _ => trimmed.to_string(),
    }
}

/// Splits an accelerator string like `"Ctrl+Alt+Space"` into Windows keycap labels.
pub fn chord_parts(accelerator: &str) -> Vec<String> {
    let trimmed = accelerator.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    trimmed
        .split('+')
        .map(windows_keycap_label)
        .filter(|part| !part.is_empty())
        .collect()
}

/// Outcome of feeding a keystroke into an active `KeyRecorder` (M3 Tier 1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecorderOutcome {
    /// User pressed bare `Esc`: cancel recording without changing value.
    Cancel,
    /// User pressed bare `Backspace`: reset to default.
    Reset,
    /// User pressed bare `Delete`: clear the shortcut.
    Clear,
    /// User pressed a valid Windows chord (stored as canonical `"Ctrl+Alt+K"`).
    Recorded(String),
    /// Modifier-only press: stay in recording mode and ignore.
    Pending,
}

/// Converts a normalized [`KeyInput`] into a [`RecorderOutcome`] for Tier-1
/// Windows chord recording.
pub fn capture_windows_chord(input: &KeyInput) -> RecorderOutcome {
    let any_mod = input.ctrl || input.alt || input.shift || input.meta;
    let key_lower = input.key.to_ascii_lowercase();

    if !any_mod {
        match key_lower.as_str() {
            "escape" | "esc" => return RecorderOutcome::Cancel,
            "backspace" => return RecorderOutcome::Reset,
            "delete" | "del" => return RecorderOutcome::Clear,
            _ => {}
        }
    }

    // Ignore bare modifier presses while the user is building a chord.
    if matches!(
        key_lower.as_str(),
        "" | "control" | "ctrl" | "alt" | "shift" | "meta" | "super" | "platform" | "win"
    ) {
        return RecorderOutcome::Pending;
    }

    let mut parts = Vec::new();
    if input.ctrl {
        parts.push("Ctrl".to_string());
    }
    if input.alt {
        parts.push("Alt".to_string());
    }
    if input.shift {
        parts.push("Shift".to_string());
    }
    if input.meta {
        parts.push("Win".to_string());
    }
    let key_label = windows_keycap_label(&input.key);
    parts.push(key_label);
    RecorderOutcome::Recorded(parts.join("+"))
}

/// 12a. `Keycap`: shared precision Windows keycap matching the launcher.
pub fn keycap(label: impl Into<SharedString>, tokens: &SettingsTokens) -> Div {
    div()
        .h(px(22.0))
        .min_w(px(22.0))
        .px(px(7.0))
        .rounded(px(KEYCAP_RADIUS))
        .bg(tokens.keycap_bg)
        .border_1()
        .border_color(tokens.keycap_border)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(11.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(tokens.keycap_text)
        .child(label.into())
}

/// Renders an accelerator string as a row of Windows keycaps separated by `+`.
pub fn chord_keycaps(accelerator: &str, tokens: &SettingsTokens) -> Div {
    let parts = chord_parts(accelerator);
    let mut row = div().flex().items_center().gap(px(4.0));
    if parts.is_empty() {
        return row.child(
            div()
                .text_size(px(12.5))
                .text_color(tokens.text_muted)
                .child("Not set"),
        );
    }
    for (idx, part) in parts.into_iter().enumerate() {
        if idx > 0 {
            row = row.child(
                div()
                    .text_size(px(11.0))
                    .text_color(tokens.text_muted)
                    .child("+"),
            );
        }
        row = row.child(keycap(part, tokens));
    }
    row
}

/// `KeyRecorder` widget: click-to-record Windows chord control with conflict
/// note, outside-click cancellation while armed (M4), and optional Clear action.
#[allow(clippy::too_many_arguments)]
pub fn key_recorder(
    id_prefix: &str,
    accelerator: &str,
    recording: bool,
    conflict_note: Option<SharedString>,
    tokens: &SettingsTokens,
    on_start: impl Fn(&mut Window, &mut App) + 'static,
    on_cancel: Option<UnitCallback>,
    on_clear: Option<UnitCallback>,
) -> Div {
    let mut pill = div()
        .id(SharedString::from(format!("{id_prefix}-pill")))
        .min_w(px(126.0))
        .h(px(CONTROL_HEIGHT))
        .px(px(9.0))
        .rounded(px(CONTROL_RADIUS))
        .bg(if recording {
            tokens.control_pressed
        } else {
            tokens.control_bg
        })
        .border_1()
        .border_color(if recording {
            tokens.focus_ring
        } else if conflict_note.is_some() {
            tokens.warning_accent
        } else {
            tokens.control_border
        })
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_center()
        .on_click(move |_: &ClickEvent, window, cx| {
            guard("settings key recorder click", || on_start(window, cx))
        })
        .child(if recording {
            div()
                .text_size(px(12.0))
                .text_color(tokens.text_primary)
                .child("Press shortcut... (Esc cancels)")
                .into_any_element()
        } else {
            chord_keycaps(accelerator, tokens).into_any_element()
        });

    if recording {
        if let Some(cancel_cb) = on_cancel {
            pill = pill.on_mouse_down_out(move |_: &MouseDownEvent, window, cx| {
                guard("settings key recorder outside cancel", || {
                    cancel_cb(window, cx)
                })
            });
        }
    }

    let mut top = div().flex().items_center().gap(px(6.0)).child(pill);
    if let Some(clear_cb) = on_clear {
        if !accelerator.trim().is_empty() && !recording {
            top = top.child(
                div()
                    .id(SharedString::from(format!("{id_prefix}-clear")))
                    .h(px(CONTROL_HEIGHT))
                    .px(px(9.0))
                    .rounded(px(CONTROL_RADIUS))
                    .bg(tokens.control_bg)
                    .border_1()
                    .border_color(tokens.control_border)
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(tokens.text_secondary)
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .on_click(move |_: &ClickEvent, window, cx| {
                        guard("settings key recorder clear", || clear_cb(window, cx))
                    })
                    .child("Clear"),
            );
        }
    }

    div()
        .flex()
        .flex_col()
        .items_end()
        .gap(px(4.0))
        .child(top)
        .when_some(conflict_note, |this, note| {
            this.child(
                div()
                    .text_size(px(12.0))
                    .text_color(tokens.warning_text)
                    .child(note),
            )
        })
}

/// `EditableList` primitive: unified list for folder roots, exclusions,
/// ignored apps, and custom terms, with per-item Remove and Add actions.
pub fn editable_list(
    id_prefix: &'static str,
    items: &[String],
    empty_label: impl Into<SharedString>,
    add_label: impl Into<SharedString>,
    tokens: &SettingsTokens,
    on_add: impl Fn(&mut Window, &mut App) + 'static,
    on_remove: impl Fn(usize, &mut Window, &mut App) + Clone + 'static,
) -> Div {
    let mut list = div().w_full().flex().flex_col().gap(px(6.0));

    if items.is_empty() {
        list = list.child(
            div()
                .w_full()
                .px(px(12.0))
                .py(px(10.0))
                .rounded(px(CONTROL_RADIUS))
                .bg(tokens.control_bg)
                .border_1()
                .border_color(tokens.control_border)
                .text_size(px(12.5))
                .text_color(tokens.text_muted)
                .child(empty_label.into()),
        );
    } else {
        for (idx, item) in items.iter().enumerate() {
            let rm = on_remove.clone();
            list = list.child(
                div()
                    .w_full()
                    .px(px(10.0))
                    .py(px(7.0))
                    .rounded(px(CONTROL_RADIUS))
                    .bg(tokens.control_bg)
                    .border_1()
                    .border_color(tokens.control_border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family("Cascadia Mono")
                            .text_size(px(12.5))
                            .text_color(tokens.text_primary)
                            .child(item.clone()),
                    )
                    .child(
                        div()
                            .id((id_prefix, idx))
                            .flex_none()
                            .px(px(7.0))
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .text_size(px(12.0))
                            .text_color(tokens.text_secondary)
                            .cursor_pointer()
                            .on_click(move |_: &ClickEvent, window, cx| {
                                guard("settings editable list remove", || rm(idx, window, cx))
                            })
                            .child("Remove"),
                    ),
            );
        }
    }

    list.child(
        div()
            .id(SharedString::from(format!("{id_prefix}-add")))
            .self_start()
            .h(px(CONTROL_HEIGHT_COMPACT))
            .px(px(9.0))
            .rounded(px(CONTROL_RADIUS))
            .bg(tokens.control_bg)
            .border_1()
            .border_color(tokens.control_border)
            .cursor_pointer()
            .flex()
            .items_center()
            .text_size(px(12.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(tokens.text_primary)
            .on_click(move |_: &ClickEvent, window, cx| {
                guard("settings editable list add", || on_add(window, cx))
            })
            .child(add_label.into()),
    )
}

/// `ConfirmButton` primitive: two-click armed destructive confirmation button.
pub fn confirm_button(
    id: impl Into<ElementId>,
    rest_label: impl Into<SharedString>,
    armed_label: impl Into<SharedString>,
    armed: bool,
    tokens: &SettingsTokens,
    on_press: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .h(px(CONTROL_HEIGHT_COMPACT))
        .px(px(9.0))
        .rounded(px(CONTROL_RADIUS))
        .bg(if armed {
            tokens.danger_fill
        } else {
            tokens.control_bg
        })
        .border_1()
        .border_color(if armed {
            tokens.danger_border
        } else {
            tokens.control_border
        })
        .cursor_pointer()
        .flex()
        .items_center()
        .text_size(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(if armed {
            tokens.danger_text
        } else {
            tokens.text_secondary
        })
        .on_click(move |_: &ClickEvent, window, cx| {
            guard("settings confirm button click", || on_press(window, cx))
        })
        .child(if armed {
            armed_label.into()
        } else {
            rest_label.into()
        })
}

/// `TroubleBanner` primitive: calm Spectral notice band showing active
/// `status::Trouble` items with direct `"Go to <Panel>"` deep-link buttons.
pub fn trouble_banner(
    troubles: &[Trouble],
    active: PanelId,
    tokens: &SettingsTokens,
    on_jump: impl Fn(PanelId, &mut Window, &mut App) + Clone + 'static,
) -> Option<Div> {
    if troubles.is_empty() {
        return None;
    }
    let mut band = div()
        .w_full()
        .mb(px(16.0))
        .rounded(px(CONTROL_RADIUS + 2.0))
        .bg(tokens.danger_fill)
        .border_1()
        .border_color(tokens.danger_border)
        .overflow_hidden()
        .flex()
        .flex_col();

    for (idx, trouble) in troubles.iter().enumerate() {
        let target = trouble
            .section
            .as_deref()
            .and_then(PanelId::from_id)
            .filter(|panel| *panel != active);
        let jump = on_jump.clone();
        band = band.child(
            div()
                .w_full()
                .flex()
                .items_center()
                .when(idx > 0, |this| {
                    this.border_t_1().border_color(tokens.danger_border)
                })
                .child(div().w(px(3.0)).self_stretch().bg(tokens.danger_accent))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .px(px(12.0))
                        .py(px(10.0))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(12.5))
                                .line_height(px(18.0))
                                .text_color(tokens.danger_text)
                                .child(trouble.message.clone()),
                        )
                        .when_some(target, |this, panel| {
                            this.child(
                                div()
                                    .id(("settings-trouble-jump", idx))
                                    .flex_none()
                                    .h(px(26.0))
                                    .px(px(10.0))
                                    .rounded(px(CONTROL_RADIUS))
                                    .bg(tokens.control_bg)
                                    .border_1()
                                    .border_color(tokens.danger_border)
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(tokens.text_primary)
                                    .on_click(move |_: &ClickEvent, window, cx| {
                                        guard("settings trouble deep link", || {
                                            jump(panel, window, cx)
                                        })
                                    })
                                    .child(format!("Go to {}", panel.label())),
                            )
                        }),
                ),
        );
    }
    Some(band)
}

/// Quiet inline notice banner for status or warning messages inside panels.
pub fn notice_banner(
    message: impl Into<SharedString>,
    is_error: bool,
    tokens: &SettingsTokens,
) -> Div {
    let (bg, border, accent, ink) = if is_error {
        (
            tokens.danger_fill,
            tokens.danger_border,
            tokens.danger_accent,
            tokens.danger_text,
        )
    } else {
        (
            tokens.warning_fill,
            tokens.control_border,
            tokens.warning_accent,
            tokens.warning_text,
        )
    };
    div()
        .w_full()
        .rounded(px(CONTROL_RADIUS + 2.0))
        .bg(bg)
        .border_1()
        .border_color(border)
        .overflow_hidden()
        .flex()
        .items_center()
        .child(div().w(px(3.0)).self_stretch().bg(accent))
        .child(
            div()
                .flex_1()
                .px(px(10.0))
                .py(px(7.0))
                .text_size(px(12.0))
                .line_height(px(16.0))
                .text_color(ink)
                .child(message.into()),
        )
}

/// `EmptyState` primitive: composed headline, hint, and optional action button.
pub fn empty_state(
    headline: impl Into<SharedString>,
    hint: impl Into<SharedString>,
    action: Option<EmptyStateAction>,
    tokens: &SettingsTokens,
) -> Div {
    div()
        .w_full()
        .py(px(28.0))
        .px(px(16.0))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(6.0))
        .child(
            div()
                .text_size(px(14.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(tokens.text_primary)
                .child(headline.into()),
        )
        .child(
            div()
                .text_size(px(12.5))
                .text_color(tokens.text_secondary)
                .child(hint.into()),
        )
        .when_some(action, |this, (id, label, cb)| {
            this.child(
                div()
                    .id(id)
                    .mt(px(8.0))
                    .h(px(28.0))
                    .px(px(12.0))
                    .rounded(px(CONTROL_RADIUS))
                    .bg(tokens.control_bg)
                    .border_1()
                    .border_color(tokens.control_border)
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .text_size(px(12.5))
                    .text_color(tokens.text_primary)
                    .on_click(move |_: &ClickEvent, window, cx| {
                        guard("settings empty state action", || cb(window, cx))
                    })
                    .child(label),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_keycaps_never_emit_macos_symbols() {
        let forbidden = ['\u{2318}', '\u{2325}', '\u{2303}', '\u{21E7}'];
        for sample in [
            "Ctrl+Alt+Space",
            "Win+Shift+K",
            "Cmd+Option+Enter",
            "Meta+Backspace",
            "Control+Delete",
            "Alt+Tab",
            "Esc",
        ] {
            let parts = chord_parts(sample);
            assert!(!parts.is_empty(), "{sample} produced empty keycaps");
            for part in &parts {
                for ch in forbidden {
                    assert!(
                        !part.contains(ch),
                        "{sample} produced macOS symbol {ch:?} in {part:?}"
                    );
                }
            }
        }
        assert_eq!(chord_parts("Cmd+Option+Enter"), vec!["Win", "Alt", "Enter"]);
        assert_eq!(chord_parts("Control+Delete"), vec!["Ctrl", "Del"]);
        assert_eq!(chord_parts("Alt+Space"), vec!["Alt", "Space"]);
    }

    #[test]
    fn key_recorder_capture_obeys_cancel_reset_clear_and_canonical_order() {
        let key = |k: &str, ctrl: bool, alt: bool, shift: bool, meta: bool| KeyInput {
            key: k.to_string(),
            ctrl,
            alt,
            shift,
            meta,
            ..Default::default()
        };

        assert_eq!(
            capture_windows_chord(&key("Escape", false, false, false, false)),
            RecorderOutcome::Cancel
        );
        assert_eq!(
            capture_windows_chord(&key("Backspace", false, false, false, false)),
            RecorderOutcome::Reset
        );
        assert_eq!(
            capture_windows_chord(&key("Delete", false, false, false, false)),
            RecorderOutcome::Clear
        );
        assert_eq!(
            capture_windows_chord(&key("Control", true, false, false, false)),
            RecorderOutcome::Pending
        );
        assert_eq!(
            capture_windows_chord(&key("w", true, false, false, false)),
            RecorderOutcome::Recorded("Ctrl+W".to_string())
        );
        assert_eq!(
            capture_windows_chord(&key("space", false, true, false, false)),
            RecorderOutcome::Recorded("Alt+Space".to_string())
        );
        assert_eq!(
            capture_windows_chord(&key("k", true, true, true, true)),
            RecorderOutcome::Recorded("Ctrl+Alt+Shift+Win+K".to_string())
        );
    }

    #[test]
    fn slider_value_from_x_quantizes_and_clamps_across_track() {
        // Track from x = 100..244 (width 144), range 0..=100, step 5.
        assert_eq!(
            slider_value_from_x(50.0, 100.0, 144.0, 0.0, 100.0, 5.0),
            0.0
        );
        assert_eq!(
            slider_value_from_x(172.0, 100.0, 144.0, 0.0, 100.0, 5.0),
            50.0
        );
        assert_eq!(
            slider_value_from_x(300.0, 100.0, 144.0, 0.0, 100.0, 5.0),
            100.0
        );
        // Fractional steps quantize cleanly.
        let v = slider_value_from_x(136.0, 100.0, 144.0, 0.0, 1.0, 0.1);
        assert!((v - 0.3).abs() < 0.01, "expected ~0.3, got {v}");
    }
}
