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

use crate::ui::extension::icon::render_phosphor_mark;
use crate::ui::guard::guard;
use crate::ui::icons::Icons;
use crate::ui::settings::search::{PanelId, RowAnchor};
use crate::ui::settings::tokens::{
    SettingsTokens, CONTROL_HEIGHT, CONTROL_HEIGHT_COMPACT, KEYCAP_RADIUS, POPOVER_RADIUS,
    SECTION_GAP, SECTION_RADIUS, SLIDER_READOUT_WIDTH,
};
pub(crate) use crate::ui::settings::tokens::{CONTROL_RADIUS, ROW_PAD_X};

pub(crate) type KbdActivate = Rc<dyn Fn(&mut Window, &mut App) + 'static>;
pub(crate) type KbdStep = Rc<dyn Fn(i32, &mut Window, &mut App) + 'static>;

/// Keyboard-activatable control registered during synchronous Settings panel render (R1 M1).
pub(crate) struct KbdControl {
    pub anchor: Option<RowAnchor>,
    pub activate: Option<KbdActivate>,
    pub step: Option<KbdStep>,
}

/// Shared list of keyboard-focusable controls collected in visual order on the active panel.
pub(crate) type KbdControls = Rc<RefCell<Vec<KbdControl>>>;

struct ActiveKbdRegistry {
    controls: KbdControls,
    focused_index: Option<usize>,
}

thread_local! {
    static KBD_REGISTRY: RefCell<Option<ActiveKbdRegistry>> = const { RefCell::new(None) };
}

/// RAII scope active while rendering the active Settings panel so controls register
/// themselves in visual order without changing any panel signatures.
pub(crate) struct ScopedKbdRegistry;

impl ScopedKbdRegistry {
    pub fn enter(controls: KbdControls, focused_index: Option<usize>) -> Self {
        controls.borrow_mut().clear();
        KBD_REGISTRY.with(|slot| {
            *slot.borrow_mut() = Some(ActiveKbdRegistry {
                controls,
                focused_index,
            });
        });
        Self
    }
}

impl Drop for ScopedKbdRegistry {
    fn drop(&mut self) {
        KBD_REGISTRY.with(|slot| {
            *slot.borrow_mut() = None;
        });
    }
}

/// Registers an interactive control during panel render and returns `true` when it
/// currently holds keyboard focus (`Tab` / `Shift+Tab`).
pub(crate) fn register_kbd_control(activate: Option<KbdActivate>, step: Option<KbdStep>) -> bool {
    KBD_REGISTRY.with(|slot| {
        let borrow = slot.borrow();
        let Some(reg) = borrow.as_ref() else {
            return false;
        };
        let mut list = reg.controls.borrow_mut();
        let idx = list.len();
        list.push(KbdControl {
            anchor: None,
            activate,
            step,
        });
        reg.focused_index == Some(idx)
    })
}

/// Tags the most recently registered keyboard control with its enclosing [`RowAnchor`]
/// so Settings Search commit can transfer keyboard focus straight to the target row.
pub(crate) fn tag_last_kbd_anchor(anchor: RowAnchor) {
    KBD_REGISTRY.with(|slot| {
        let borrow = slot.borrow();
        let Some(reg) = borrow.as_ref() else {
            return;
        };
        let mut list = reg.controls.borrow_mut();
        if let Some(last) = list.last_mut() {
            if last.anchor.is_none() {
                last.anchor = Some(anchor);
            }
        }
    });
}

/// 1 px inset top-edge specular bevel highlight (Raycast/Spectral surface craft).
pub(crate) fn top_bevel_shadow(color: Hsla) -> BoxShadow {
    BoxShadow {
        color,
        offset: point(px(0.0), px(1.0)),
        blur_radius: px(0.0),
        spread_radius: px(0.0),
        inset: true,
    }
}

/// Two-layer outset keyboard focus halo with zero layout shift (R1/R2):
/// inner 2 px separator in `section_bg` + outer 2 px crisp `focus_ring`
/// so focus reads unmistakably against both white ON toggles and dark controls.
pub(crate) fn focus_ring_shadows(tokens: &SettingsTokens) -> Vec<BoxShadow> {
    let mut shadows = vec![
        BoxShadow {
            color: tokens.section_bg,
            offset: point(px(0.0), px(0.0)),
            blur_radius: px(0.0),
            spread_radius: px(2.0),
            inset: false,
        },
        BoxShadow {
            color: tokens.focus_ring,
            offset: point(px(0.0), px(0.0)),
            blur_radius: px(0.0),
            spread_radius: px(4.0),
            inset: false,
        },
    ];
    if tokens.focus_left.a > 0.0 && tokens.focus_right.a > 0.0 {
        shadows.push(BoxShadow {
            color: tokens.focus_left,
            offset: point(px(-1.0), px(0.0)),
            blur_radius: px(0.0),
            spread_radius: px(4.0),
            inset: false,
        });
        shadows.push(BoxShadow {
            color: tokens.focus_right,
            offset: point(px(1.0), px(0.0)),
            blur_radius: px(0.0),
            spread_radius: px(4.0),
            inset: false,
        });
    }
    shadows
}

fn inset_focus_outline(tokens: &SettingsTokens) -> BoxShadow {
    BoxShadow {
        color: tokens.focus_ring,
        offset: point(px(0.0), px(0.0)),
        blur_radius: px(0.0),
        spread_radius: px(1.0),
        inset: true,
    }
}

fn is_warning_hint(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("ram")
        || lower.contains("memory")
        || lower.contains("mb warm")
        || lower.contains("windows hello")
        || lower.contains("accessibility")
        || lower.contains("elevated")
        || lower.contains("permission")
        || lower.contains("admin")
        || lower.contains("warning")
        || lower.contains("replaces windows")
        || lower.contains("turn off")
        || lower.contains("dpapi")
        || lower.contains("https://")
        || lower.contains("plain text")
}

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

/// Crisp 12 px vector disclosure chevron pointing right when collapsed and down when open.
fn disclosure_chevron(open: bool, colour: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let unit = bounds.size.width / 12.0;
            let at = |x: f32, y: f32| point(bounds.origin.x + unit * x, bounds.origin.y + unit * y);
            let mut stroke = PathBuilder::stroke(unit * 1.45);
            if open {
                stroke.move_to(at(2.8, 4.4));
                stroke.line_to(at(6.0, 7.6));
                stroke.line_to(at(9.2, 4.4));
            } else {
                stroke.move_to(at(4.4, 2.8));
                stroke.line_to(at(7.6, 6.0));
                stroke.line_to(at(4.4, 9.2));
            }
            if let Ok(path) = stroke.build() {
                window.paint_path(path, colour);
            }
        },
    )
    .size(px(12.0))
    .flex_none()
}

/// Labeled expandable disclosure row for placing advanced options behind a clean toggle.
pub fn disclosure_row(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    hint: Option<SharedString>,
    open: bool,
    tokens: &SettingsTokens,
    on_toggle: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let cb = Rc::new(on_toggle);
    let cb_kbd = cb.clone();
    let kbd_focused =
        register_kbd_control(Some(Rc::new(move |window, cx| cb_kbd(window, cx))), None);
    let first_line = div()
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(13.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(tokens.text_primary)
                .child(label.into()),
        )
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(tokens.text_muted)
                        .child(if open { "Hide" } else { "Show" }),
                )
                .child(disclosure_chevron(open, tokens.text_secondary)),
        );

    div()
        .id(id)
        .w_full()
        .min_h(px(40.0))
        .px(px(ROW_PAD_X))
        .py(px(9.0))
        .cursor_pointer()
        .when(kbd_focused, |this| this.shadow(focus_ring_shadows(tokens)))
        .flex()
        .flex_col()
        .justify_center()
        .gap(px(2.0))
        .on_click(move |_: &ClickEvent, window, cx| {
            guard("settings disclosure toggle", || cb(window, cx))
        })
        .child(first_line)
        .when_some(hint, |this, hint_text| {
            this.child(
                div()
                    .text_size(px(11.5))
                    .line_height(px(16.0))
                    .text_color(tokens.text_secondary)
                    .child(hint_text),
            )
        })
}

/// Nested container for rows expanded beneath a [`disclosure_row`]: subtle
/// recessed fill, `2 px` left vertical rail, and `14 px` left inset so the
/// collapsible hierarchy reads cleanly on every theme.
pub fn disclosure_group(rows: Vec<AnyElement>, tokens: &SettingsTokens) -> Div {
    let mut inner = div()
        .w_full()
        .border_l_2()
        .border_color(tokens.control_border_lit)
        .pl(px(14.0))
        .flex()
        .flex_col();
    let count = rows.len();
    for (idx, row) in rows.into_iter().enumerate() {
        inner = inner.child(row);
        if idx + 1 < count {
            inner = inner.child(
                div()
                    .w_full()
                    .px(px(ROW_PAD_X))
                    .child(div().h(px(1.0)).w_full().bg(tokens.row_hairline)),
            );
        }
    }
    div()
        .w_full()
        .bg(tokens.disclosure_bg)
        .pl(px(ROW_PAD_X))
        .py(px(4.0))
        .child(inner)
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
        container = container
            .bg(tokens.row_highlight)
            .rounded(px(SECTION_RADIUS));
        if reduce_motion {
            container = container.shadow(vec![inset_focus_outline(tokens)]);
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

/// `Section` container: elevated `#1F1F21` group surface with `1 px` border,
/// `1 px` inset top bevel, topic separation, and `1 px` inset row hairlines.
pub fn section(
    title: impl Into<SharedString>,
    description: Option<SharedString>,
    rows: Vec<AnyElement>,
    tokens: &SettingsTokens,
) -> Div {
    section_shell(title, description, rows, None, tokens)
}

/// Same elevated tray as [`section`], with a full-bleed attached footer band
/// separated by its own edge-to-edge top border instead of an inset row hairline.
pub fn section_with_footer(
    title: impl Into<SharedString>,
    description: Option<SharedString>,
    rows: Vec<AnyElement>,
    footer: AnyElement,
    tokens: &SettingsTokens,
) -> Div {
    section_shell(title, description, rows, Some(footer), tokens)
}

fn section_shell(
    title: impl Into<SharedString>,
    description: Option<SharedString>,
    rows: Vec<AnyElement>,
    footer: Option<AnyElement>,
    tokens: &SettingsTokens,
) -> Div {
    let tray = tray(rows, footer, tokens);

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

/// The elevated tray of a section on its own, for a page that heads its rows itself.
pub fn tray(rows: Vec<AnyElement>, footer: Option<AnyElement>, tokens: &SettingsTokens) -> Div {
    let mut tray = div()
        .relative()
        .w_full()
        .rounded(px(SECTION_RADIUS))
        .bg(tokens.section_bg)
        .border_1()
        .border_color(tokens.section_border)
        .shadow(vec![top_bevel_shadow(tokens.top_bevel)])
        .overflow_hidden()
        .flex()
        .flex_col()
        // Explicit 1 px inset top bevel highlight so rounded/overflow_hidden trays
        // always render crisp Raycast glass depth along the top inner edge (R2-m4).
        .child(
            div()
                .absolute()
                .top_0()
                .left(px(SECTION_RADIUS))
                .right(px(SECTION_RADIUS))
                .h(px(1.0))
                .bg(tokens.top_bevel),
        );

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
    tray.children(footer)
}

/// Bare section container without an outer bordered tray so already-bordered
/// cards (such as the Appearance theme gallery) sit directly on `canvas_bg` (R1).
pub fn section_bare(
    title: impl Into<SharedString>,
    description: Option<SharedString>,
    content: impl IntoElement,
    tokens: &SettingsTokens,
) -> Div {
    div()
        .w_full()
        .mb(px(SECTION_GAP))
        .flex()
        .flex_col()
        .child(
            div()
                .pb(px(8.0))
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
        .child(content)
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
            let allow_wrap = is_warning_hint(text.as_ref());
            this.child(
                div()
                    .text_size(px(11.5))
                    .line_height(px(16.0))
                    .text_color(hint_color)
                    .when(!allow_wrap, |d| d.truncate())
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
            this.shadow(vec![inset_focus_outline(tokens)])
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

/// `Toggle` switch: crisp Spectral monochrome pill switch with high-contrast OFF
/// track inset well and distinct disabled-ON vs disabled-OFF rendering (R1). Switched, its knob
/// glides across and its colours cross over ([`Glide`]).
pub fn toggle(
    id: impl Into<ElementId>,
    checked: bool,
    disabled: bool,
    tokens: &SettingsTokens,
    on_toggle: impl Fn(bool, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let on_toggle: Rc<dyn Fn(bool, &mut Window, &mut App)> = Rc::new(on_toggle);
    let next = !checked;
    let kbd_focused = if disabled {
        false
    } else {
        let cb_kbd = on_toggle.clone();
        register_kbd_control(
            Some(Rc::new(move |window, cx| cb_kbd(next, window, cx))),
            None,
        )
    };
    let (on, off) = if disabled {
        (
            SwitchFace {
                track: tokens.switch_on_track.opacity(0.35),
                knob: tokens.switch_on_thumb.opacity(0.85),
                border: tokens.control_border,
                well: 0.0,
            },
            SwitchFace {
                track: tokens.switch_off_track.opacity(0.45),
                knob: tokens.text_muted.opacity(0.55),
                border: tokens.control_border,
                well: 0.0,
            },
        )
    } else {
        (
            SwitchFace {
                track: tokens.switch_on_track,
                knob: tokens.switch_on_thumb,
                border: tokens.switch_on_track,
                well: 0.0,
            },
            SwitchFace {
                track: tokens.switch_off_track,
                knob: tokens.switch_off_thumb,
                border: tokens.switch_off_border,
                well: if tokens.light { 0.14 } else { 0.38 },
            },
        )
    };
    Switch {
        id: id.into(),
        checked,
        disabled,
        on,
        off,
        ring: if kbd_focused {
            focus_ring_shadows(tokens)
        } else {
            Vec::new()
        },
        on_toggle,
    }
}

/// How long a switch takes to cross, in milliseconds.
pub const SWITCH_MS: f32 = 240.0;
/// The knob, how far it travels, and how much longer it is drawn half way across.
pub const SWITCH_KNOB: f32 = 14.0;
pub const SWITCH_TRAVEL: f32 = 16.0;
pub const SWITCH_STRETCH: f32 = 3.0;

/// Where a switch is between off (0) and on (1). It is drawn at rest the first time, and a
/// change part way across goes back from where the knob was.
pub struct Glide {
    on: bool,
    from: f32,
    since: Option<std::time::Instant>,
}

impl Glide {
    pub fn at_rest(on: bool) -> Glide {
        Glide {
            on,
            from: if on { 1.0 } else { 0.0 },
            since: None,
        }
    }

    /// The place at `now` for a switch that is `on`, and whether it is still moving; `reduced`,
    /// it is across at once.
    pub fn step(&mut self, on: bool, now: std::time::Instant, reduced: bool) -> (f32, bool) {
        if on != self.on {
            self.from = self.place(now);
            self.on = on;
            self.since = Some(now);
        }
        let across = |since: std::time::Instant| {
            now.saturating_duration_since(since).as_secs_f32() * 1000.0 >= SWITCH_MS
        };
        if reduced || self.since.is_some_and(across) {
            self.since = None;
        }
        (self.place(now), self.since.is_some())
    }

    fn place(&self, now: std::time::Instant) -> f32 {
        let target = if self.on { 1.0 } else { 0.0 };
        match self.since {
            Some(since) => {
                let t = now.saturating_duration_since(since).as_secs_f32() * 1000.0 / SWITCH_MS;
                let eased = flashrail_core::launcher::motion::cubic_bezier(
                    0.3,
                    0.0,
                    0.2,
                    1.0,
                    t.clamp(0.0, 1.0),
                );
                self.from + (target - self.from) * eased
            }
            None => target,
        }
    }
}

/// One end of a switch: its colours, and how dark the well its track is sunk in.
#[derive(Clone, Copy)]
struct SwitchFace {
    track: Hsla,
    knob: Hsla,
    border: Hsla,
    well: f32,
}

/// The knob's edge while it crosses, darkest half way, where its colour and the track's meet.
fn knob_edge(midway: f32) -> BoxShadow {
    BoxShadow {
        color: gpui_kit::hsla(0.0, 0.0, 0.0, 0.5 * midway),
        offset: point(px(0.0), px(0.5)),
        blur_radius: px(2.0),
        spread_radius: px(0.5),
        inset: false,
    }
}

struct Switch {
    id: ElementId,
    checked: bool,
    disabled: bool,
    on: SwitchFace,
    off: SwitchFace,
    ring: Vec<BoxShadow>,
    on_toggle: Rc<dyn Fn(bool, &mut Window, &mut App)>,
}

impl IntoElement for Switch {
    type Element = gpui_kit::ViewElement<Self>;

    fn into_element(self) -> Self::Element {
        gpui_kit::ViewElement::new(self)
    }
}

impl gpui_kit::RenderOnce for Switch {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Switch {
            id,
            checked,
            disabled,
            on,
            off,
            ring: mut shadows,
            on_toggle,
        } = self;
        let now = cx.background_executor().now();
        let reduced = cx.reduce_motion();
        let glide = window.use_keyed_state(id.clone(), cx, |_, _| Glide::at_rest(checked));
        let (place, moving) = glide.update(cx, |glide, _| glide.step(checked, now, reduced));
        if moving {
            window.request_animation_frame();
        }
        let between = |off: Hsla, on: Hsla| crate::ui::glaze::mixed(off, on, place);
        let well = off.well + (on.well - off.well) * place;
        if well > 0.0 {
            shadows.insert(
                0,
                BoxShadow {
                    color: gpui_kit::hsla(0.0, 0.0, 0.0, well),
                    offset: point(px(0.0), px(1.0)),
                    blur_radius: px(2.0),
                    spread_radius: px(0.0),
                    inset: true,
                },
            );
        }
        let midway = 4.0 * place * (1.0 - place);
        let stretch = SWITCH_STRETCH * midway;
        let name = format!("switch-knob-{id}");
        div()
            .id(id)
            .w(px(36.0))
            .h(px(20.0))
            .rounded(px(10.0))
            .bg(between(off.track, on.track))
            .border_1()
            .border_color(between(off.border, on.border))
            .when(!shadows.is_empty(), |this| this.shadow(shadows))
            .px(px(2.0))
            .flex()
            .items_center()
            .when(!disabled, |this| {
                this.cursor_pointer()
                    .on_click(move |_: &ClickEvent, window, cx| {
                        guard("settings toggle click", || on_toggle(!checked, window, cx))
                    })
            })
            .child(
                div()
                    .debug_selector(move || name.clone())
                    .flex_none()
                    .ml(px((SWITCH_TRAVEL - stretch) * place))
                    .w(px(SWITCH_KNOB + stretch))
                    .h(px(SWITCH_KNOB))
                    .rounded(px(SWITCH_KNOB / 2.0))
                    .bg(between(off.knob, on.knob))
                    .when(midway > 0.0, |this| this.shadow(vec![knob_edge(midway)])),
            )
    }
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
    let kbd_focused = if disabled || options.is_empty() {
        false
    } else {
        let values: Vec<SharedString> = options.iter().map(|o| o.value.clone()).collect();
        let current_idx = values
            .iter()
            .position(|v| v.as_ref() == selected)
            .unwrap_or(0);
        let values_step = values.clone();
        let cb_act = on_change.clone();
        let cb_step = on_change.clone();
        register_kbd_control(
            Some(Rc::new(move |window, cx| {
                let next = (current_idx + 1) % values.len();
                cb_act(values[next].clone(), window, cx);
            })),
            Some(Rc::new(move |delta, window, cx| {
                let len = values_step.len() as isize;
                let next = ((current_idx as isize + delta as isize).clamp(0, len - 1)) as usize;
                if next != current_idx {
                    cb_step(values_step[next].clone(), window, cx);
                }
            })),
        )
    };

    let mut group = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(2.0))
        .p(px(2.0))
        .rounded(px(SECTION_RADIUS))
        .bg(tokens.segmented_track)
        .border_1()
        .border_color(tokens.control_border)
        .when(kbd_focused, |this| this.shadow(focus_ring_shadows(tokens)));

    for (idx, opt) in options.iter().enumerate() {
        let active = opt.value.as_ref() == selected;
        let value = opt.value.clone();
        let cb = on_change.clone();
        let mut btn = div()
            .id((id_prefix, idx))
            .h(px(CONTROL_HEIGHT_COMPACT))
            .px(px(9.0))
            .rounded(px(CONTROL_RADIUS))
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
                tokens.segmented_active_bg
            } else {
                gpui_kit::transparent_black()
            })
            .when(active && tokens.segmented_active_border.a > 0.0, |this| {
                this.border_1().border_color(tokens.segmented_active_border)
            })
            .when(active, |this| {
                this.shadow(vec![top_bevel_shadow(tokens.top_bevel)])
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

    let cb = Rc::new(on_toggle);
    let kbd_focused = if disabled {
        false
    } else {
        let cb_kbd = cb.clone();
        register_kbd_control(Some(Rc::new(move |window, cx| cb_kbd(window, cx))), None)
    };
    let mut shadows = vec![top_bevel_shadow(tokens.top_bevel)];
    if kbd_focused {
        shadows.extend(focus_ring_shadows(tokens));
    }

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
        .shadow(shadows)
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
                    guard("settings select trigger", || cb(window, cx))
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
        .shadow(vec![
            top_bevel_shadow(tokens.top_bevel),
            BoxShadow {
                color: tokens.popover_shadow,
                offset: point(px(0.0), px(6.0)),
                blur_radius: px(16.0),
                spread_radius: px(-2.0),
                inset: false,
            },
        ])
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
                .rounded(px(CONTROL_RADIUS))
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
    let cb_kbd = on_change.clone();
    let cb_key = on_change;

    let kbd_focused = if disabled {
        false
    } else {
        register_kbd_control(
            None,
            Some(Rc::new(move |delta, window, cx| {
                let target = (value + delta as f32 * step).clamp(min, max);
                if (target - value).abs() > f32::EPSILON {
                    cb_kbd(target, window, cx);
                }
            })),
        )
    };

    let track_bounds = Rc::new(Cell::new((0.0f32, track_width)));
    let capture_bounds = track_bounds.clone();
    let down_bounds = track_bounds;

    let step_btn =
        |suffix: &'static str, glyph: &'static str, target: f32, cb: SliderStepCallback| {
            let sel = format!("{id_prefix}-{suffix}");
            div()
                .id(SharedString::from(sel.clone()))
                .debug_selector(move || sel.clone())
                .w(px(22.0))
                .h(px(22.0))
                .rounded(px(CONTROL_RADIUS))
                .bg(tokens.control_bg)
                .border_1()
                .border_color(tokens.control_border)
                .shadow(vec![top_bevel_shadow(tokens.top_bevel)])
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

    let well_inset = BoxShadow {
        color: if tokens.light {
            gpui_kit::hsla(0.0, 0.0, 0.0, 0.14)
        } else {
            gpui_kit::hsla(0.0, 0.0, 0.0, 0.42)
        },
        offset: point(px(0.0), px(1.0)),
        blur_radius: px(2.0),
        spread_radius: px(0.0),
        inset: true,
    };

    let track_sel = format!("{id_prefix}-track");
    let mut track = div()
        .id(SharedString::from(track_sel.clone()))
        .debug_selector(move || track_sel.clone())
        .relative()
        .w(px(track_width))
        .h(px(20.0))
        .rounded(px(4.0))
        .when(kbd_focused, |this| this.shadow(focus_ring_shadows(tokens)))
        .flex()
        .items_center()
        .child(track_tracker)
        .child(
            div()
                .w_full()
                .h(px(6.0))
                .rounded(px(3.0))
                .bg(tokens.switch_off_track)
                .border_1()
                .border_color(tokens.control_border)
                .shadow(vec![well_inset])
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
                .left(px((fill_width - 7.0).clamp(0.0, track_width - 14.0)))
                .w(px(14.0))
                .h(px(14.0))
                .rounded_full()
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
                .shadow(vec![
                    top_bevel_shadow(tokens.top_bevel),
                    BoxShadow {
                        color: tokens.popover_shadow.opacity(0.45),
                        offset: point(px(0.0), px(1.0)),
                        blur_radius: px(3.0),
                        spread_radius: px(0.0),
                        inset: false,
                    },
                ]),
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
        .child(step_btn("dec", "\u{2212}", dec_val, Box::new(cb_dec)))
        .child(track)
        .child(step_btn("inc", "+", inc_val, Box::new(cb_inc)))
        .child(
            div()
                .min_w(px(SLIDER_READOUT_WIDTH + 8.0))
                .h(px(22.0))
                .px(px(6.0))
                .rounded(px(KEYCAP_RADIUS))
                .bg(tokens.control_bg)
                .border_1()
                .border_color(tokens.control_border)
                .flex()
                .items_center()
                .justify_end()
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(tokens.text_secondary)
                .child(readout.into()),
        )
}

/// Non-round Spectral Monochrome precision slider (sharp 2 px radius bar and crisp
/// vertical-bar thumb) so panels using Spectral sliders stay crisp without altering
/// existing round-thumb sliders in unrelated Settings panels.
#[allow(clippy::too_many_arguments)]
pub fn spectral_slider(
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
    let cb_kbd = on_change.clone();
    let cb_key = on_change;

    let kbd_focused = if disabled {
        false
    } else {
        register_kbd_control(
            None,
            Some(Rc::new(move |delta, window, cx| {
                let target = (value + delta as f32 * step).clamp(min, max);
                if (target - value).abs() > f32::EPSILON {
                    cb_kbd(target, window, cx);
                }
            })),
        )
    };

    let track_bounds = Rc::new(Cell::new((0.0f32, track_width)));
    let capture_bounds = track_bounds.clone();
    let down_bounds = track_bounds;

    let step_btn =
        |suffix: &'static str, glyph: &'static str, target: f32, cb: SliderStepCallback| {
            let sel = format!("{id_prefix}-{suffix}");
            div()
                .id(SharedString::from(sel.clone()))
                .debug_selector(move || sel.clone())
                .w(px(22.0))
                .h(px(22.0))
                .rounded(px(CONTROL_RADIUS))
                .bg(tokens.control_bg)
                .border_1()
                .border_color(tokens.control_border)
                .shadow(vec![top_bevel_shadow(tokens.top_bevel)])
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
                            guard("settings spectral slider step", || {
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

    let well_inset = BoxShadow {
        color: if tokens.light {
            gpui_kit::hsla(0.0, 0.0, 0.0, 0.14)
        } else {
            gpui_kit::hsla(0.0, 0.0, 0.0, 0.42)
        },
        offset: point(px(0.0), px(1.0)),
        blur_radius: px(2.0),
        spread_radius: px(0.0),
        inset: true,
    };

    let thumb_w = 8.0f32;
    let thumb_left = (fill_width - thumb_w * 0.5).clamp(0.0, track_width - thumb_w);
    let track_sel = format!("{id_prefix}-track");
    let mut track = div()
        .id(SharedString::from(track_sel.clone()))
        .debug_selector(move || track_sel.clone())
        .relative()
        .w(px(track_width))
        .h(px(20.0))
        .rounded(px(2.0))
        .when(kbd_focused, |this| this.shadow(focus_ring_shadows(tokens)))
        .flex()
        .items_center()
        .child(track_tracker)
        .child(
            div()
                .w_full()
                .h(px(4.0))
                .rounded(px(2.0))
                .bg(tokens.switch_off_track)
                .border_1()
                .border_color(tokens.control_border)
                .shadow(vec![well_inset])
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .w(px(fill_width))
                        .rounded(px(1.5))
                        .bg(if disabled {
                            tokens.text_muted
                        } else {
                            tokens.accent
                        }),
                ),
        )
        .child(
            div()
                .absolute()
                .left(px(thumb_left))
                .w(px(thumb_w))
                .h(px(16.0))
                .rounded(px(2.0))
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
                .shadow(vec![
                    top_bevel_shadow(tokens.top_bevel),
                    BoxShadow {
                        color: tokens.popover_shadow.opacity(0.45),
                        offset: point(px(0.0), px(1.0)),
                        blur_radius: px(2.0),
                        spread_radius: px(0.0),
                        inset: false,
                    },
                ]),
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
                    guard("settings spectral slider track down", || {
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
                guard("settings spectral slider drag start", || {
                    cx.new(|_| EmptyView)
                })
            })
            .on_drag_move::<SliderDrag>(move |drag: &DragMoveEvent<SliderDrag>, window, cx| {
                guard("settings spectral slider track drag", || {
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
                guard("settings spectral slider key", || {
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
        .child(step_btn("dec", "\u{2212}", dec_val, Box::new(cb_dec)))
        .child(track)
        .child(step_btn("inc", "+", inc_val, Box::new(cb_inc)))
        .child(
            div()
                .min_w(px(SLIDER_READOUT_WIDTH + 8.0))
                .h(px(22.0))
                .px(px(6.0))
                .rounded(px(KEYCAP_RADIUS))
                .bg(tokens.control_bg)
                .border_1()
                .border_color(tokens.control_border)
                .flex()
                .items_center()
                .justify_end()
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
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

/// Inline text input well without its own error line, for callers that draw their error below
/// another layout band (such as a key card's title row). `compact` matches `CONTROL_HEIGHT_COMPACT`
/// so opening the field beside compact buttons does not shift the row.
pub fn inline_text_field(
    state: &Entity<InputState>,
    compact: bool,
    invalid: bool,
    tokens: &SettingsTokens,
) -> Div {
    div()
        .w_full()
        .min_w_0()
        .h(px(if compact { CONTROL_HEIGHT_COMPACT } else { CONTROL_HEIGHT }))
        .px(px(9.0))
        .rounded(px(CONTROL_RADIUS))
        .bg(tokens.control_bg)
        .border_1()
        .border_color(if invalid {
            tokens.danger_accent
        } else {
            tokens.control_border
        })
        .flex()
        .items_center()
        .text_size(px(12.5))
        .text_color(tokens.text_primary)
        .child(div().flex_1().min_w_0().child(Input::new(state)))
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
        "pageup" | "pgup" => "PgUp".to_string(),
        "pagedown" | "pgdn" => "PgDn".to_string(),
        "home" => "Home".to_string(),
        "end" => "End".to_string(),
        "insert" | "ins" => "Ins".to_string(),
        "printscreen" | "prtsc" | "print screen" => "PrtSc".to_string(),
        "scrolllock" => "ScrLk".to_string(),
        "pause" => "Pause".to_string(),
        "contextmenu" | "apps" | "menu" => "Menu".to_string(),
        other if other.len() == 1 => other.to_ascii_uppercase(),
        other if other.starts_with('f') && other[1..].chars().all(|c| c.is_ascii_digit()) => {
            other.to_ascii_uppercase()
        }
        _ => trimmed.to_string(),
    }
}

/// Canonical accelerator key token stored in preferences (matches `flashrail_core::hotkeys::parse`
/// and `global-hotkey` registration syntax, e.g. `"PrintScreen"`, `"PageUp"`, `"Insert"`).
pub fn canonical_key_token(token: &str) -> String {
    let trimmed = token.trim();
    match trimmed.to_ascii_lowercase().as_str() {
        "ctrl" | "control" => "Ctrl".to_string(),
        "alt" | "option" => "Alt".to_string(),
        "shift" => "Shift".to_string(),
        "win" | "super" | "meta" | "platform" | "cmd" | "command" => "Win".to_string(),
        "space" | " " => "Space".to_string(),
        "enter" | "return" => "Enter".to_string(),
        "esc" | "escape" => "Escape".to_string(),
        "backspace" | "back" => "Backspace".to_string(),
        "del" | "delete" => "Delete".to_string(),
        "tab" => "Tab".to_string(),
        "up" | "arrowup" => "Up".to_string(),
        "down" | "arrowdown" => "Down".to_string(),
        "left" | "arrowleft" => "Left".to_string(),
        "right" | "arrowright" => "Right".to_string(),
        "pageup" | "pgup" => "PageUp".to_string(),
        "pagedown" | "pgdn" => "PageDown".to_string(),
        "home" => "Home".to_string(),
        "end" => "End".to_string(),
        "insert" | "ins" => "Insert".to_string(),
        "printscreen" | "prtsc" | "print screen" => "PrintScreen".to_string(),
        "scrolllock" => "ScrollLock".to_string(),
        "pause" => "Pause".to_string(),
        "contextmenu" | "apps" | "menu" => "ContextMenu".to_string(),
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
    let key_label = canonical_key_token(&input.key);
    parts.push(key_label);
    RecorderOutcome::Recorded(parts.join("+"))
}

/// Validates a recorded Windows chord against the target recorder class (`key_id`):
/// - Navigation and Action keys reject bare single printable keys and `Win+...` chords so
///   typing in the search bar still works and Windows global `Win` chords are not stolen.
/// - Global hotkeys require at least one modifier (or a non-typing special key such as
///   `F1`-`F24`, `PrintScreen`, `Pause`, `ScrollLock`, `Insert`, `ContextMenu`, or media/launch keys).
pub fn validate_recorded_chord(key_id: &str, chord: &str) -> Result<(), String> {
    if chord.split('+').any(|p| p.trim().is_empty()) {
        return Err("Press a valid key combination to record a shortcut.".to_string());
    }
    let parts: Vec<&str> = chord.split('+').map(str::trim).collect();
    let Some((&base, mods)) = parts.split_last() else {
        return Err("Press a key combination to record a shortcut.".to_string());
    };
    let base_lower = base.to_ascii_lowercase();
    if matches!(
        base_lower.as_str(),
        "ctrl" | "control" | "alt" | "option" | "shift" | "win" | "super" | "meta" | "platform"
    ) {
        return Err("Press a key along with your modifiers to finish recording.".to_string());
    }
    let has_ctrl = mods
        .iter()
        .any(|m| m.eq_ignore_ascii_case("ctrl") || m.eq_ignore_ascii_case("control"));
    let has_alt = mods
        .iter()
        .any(|m| m.eq_ignore_ascii_case("alt") || m.eq_ignore_ascii_case("option"));
    let has_shift = mods.iter().any(|m| m.eq_ignore_ascii_case("shift"));
    let has_win = mods.iter().any(|m| {
        m.eq_ignore_ascii_case("win")
            || m.eq_ignore_ascii_case("super")
            || m.eq_ignore_ascii_case("meta")
    });

    // Reject reserved Windows navigation, window-close, and security chords.
    let reserved_os = (base_lower == "tab" && (has_alt || has_win))
        || (base_lower == "f4" && has_alt && !has_ctrl && !has_win)
        || (matches!(base_lower.as_str(), "esc" | "escape") && has_alt && !has_ctrl && !has_win)
        || (base_lower == "l" && has_win && !has_ctrl && !has_alt && !has_shift)
        || (matches!(base_lower.as_str(), "delete" | "del") && has_ctrl && has_alt);
    if reserved_os {
        let pretty = chord_parts(chord).join("+");
        return Err(format!("Windows reserves {pretty}; pick another shortcut."));
    }

    let is_fn_key = base_lower.len() >= 2
        && base_lower.starts_with('f')
        && base_lower[1..].chars().all(|c| c.is_ascii_digit());
    let is_gpui_dropped = matches!(
        base_lower.as_str(),
        "printscreen" | "prtsc" | "print screen" | "pause" | "scrolllock" | "sleep" | "standby"
    ) || base_lower.starts_with("audiovolume")
        || base_lower.starts_with("media")
        || base_lower.starts_with("browser")
        || base_lower.starts_with("launch");
    let is_bare_special = is_gpui_dropped
        || matches!(
            base_lower.as_str(),
            "insert" | "ins" | "contextmenu" | "menu" | "apps"
        );
    let is_bare_printable =
        mods.is_empty() && (base.len() == 1 || base.eq_ignore_ascii_case("space"));

    let is_launcher_local =
        key_id.starts_with("shortcuts.nav:") || key_id.starts_with("shortcuts.action:");
    let is_dictation_finish_cancel = key_id == "dictation.finish" || key_id == "dictation.cancel";

    if is_launcher_local {
        if has_win {
            return Err(
                "Windows reserves Win chords globally; use Ctrl, Alt, or Shift here.".to_string(),
            );
        }
        if is_gpui_dropped {
            return Err(
                "Print Screen, Pause, Scroll Lock, and media keys only work for global shortcuts."
                    .to_string(),
            );
        }
        if is_bare_printable {
            return Err(
                "Add Ctrl or Alt so typing in the launcher search field still works.".to_string(),
            );
        }
    } else if !is_dictation_finish_cancel && mods.is_empty() && !is_fn_key && !is_bare_special {
        return Err("Include at least one modifier (Ctrl, Alt, Shift, or Win).".to_string());
    }
    Ok(())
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
        .shadow(vec![top_bevel_shadow(tokens.keycap_bevel)])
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
                .text_size(px(12.0))
                .text_color(tokens.text_muted)
                .child("Record shortcut..."),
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
    let start_cb = Rc::new(on_start);
    let start_kbd = start_cb.clone();
    let kbd_focused =
        register_kbd_control(Some(Rc::new(move |window, cx| start_kbd(window, cx))), None);
    let empty = accelerator.trim().is_empty();
    let mut shadows = Vec::new();
    if !recording && empty {
        shadows.push(BoxShadow {
            color: if tokens.light {
                gpui_kit::hsla(0.0, 0.0, 0.0, 0.08)
            } else {
                gpui_kit::hsla(0.0, 0.0, 0.0, 0.30)
            },
            offset: point(px(0.0), px(1.0)),
            blur_radius: px(2.0),
            spread_radius: px(0.0),
            inset: true,
        });
    }
    if kbd_focused {
        shadows.extend(focus_ring_shadows(tokens));
    }
    let cancel_rc: Option<Rc<dyn Fn(&mut Window, &mut App)>> = on_cancel.map(Rc::from);
    let pill_click = if recording {
        cancel_rc.clone().unwrap_or_else(|| start_cb.clone())
    } else {
        start_cb.clone()
    };
    let show_border = empty || recording || conflict_note.is_some();
    let mut pill = div()
        .id(SharedString::from(format!("{id_prefix}-pill")))
        .when(empty || recording, |d| d.min_w(px(96.0)))
        .h(px(CONTROL_HEIGHT))
        .px(px(if empty || recording {
            9.0
        } else if conflict_note.is_some() {
            2.0
        } else {
            0.0
        }))
        .rounded(px(CONTROL_RADIUS))
        .bg(if recording {
            tokens.control_pressed
        } else if empty {
            tokens.canvas_bg
        } else {
            gpui_kit::transparent_black()
        })
        .when(show_border, |d| {
            d.border_1().border_color(if recording {
                tokens.focus_ring
            } else if conflict_note.is_some() {
                tokens.warning_accent
            } else {
                tokens.control_border
            })
        })
        .when(!shadows.is_empty(), |this| this.shadow(shadows))
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_center()
        .on_click(move |_: &ClickEvent, window, cx| {
            guard("settings key recorder click", || pill_click(window, cx))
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
        if let Some(cancel_out) = cancel_rc {
            pill = pill.on_mouse_down_out(move |_: &MouseDownEvent, window, cx| {
                guard("settings key recorder outside cancel", || {
                    cancel_out(window, cx)
                })
            });
        }
    }

    let mut top = div().flex().items_center().gap(px(8.0)).child(pill);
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
                    .shadow(vec![top_bevel_shadow(tokens.top_bevel)])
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
            .shadow(vec![top_bevel_shadow(tokens.top_bevel)])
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
    let cb = Rc::new(on_press);
    let cb_kbd = cb.clone();
    let kbd_focused =
        register_kbd_control(Some(Rc::new(move |window, cx| cb_kbd(window, cx))), None);
    let mut shadows = vec![top_bevel_shadow(tokens.top_bevel)];
    if kbd_focused {
        shadows.extend(focus_ring_shadows(tokens));
    }
    let rest: SharedString = rest_label.into();
    let armed_str: SharedString = armed_label.into();
    let label = if armed && rest.len() > armed_str.len() {
        div()
            .relative()
            .child(div().invisible().child(rest))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(armed_str),
            )
            .into_any_element()
    } else if armed {
        armed_str.into_any_element()
    } else {
        rest.into_any_element()
    };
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
        .shadow(shadows)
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
            guard("settings confirm button click", || cb(window, cx))
        })
        .child(label)
}

/// The side of a notice's glyph.
const NOTICE_GLYPH: f32 = 14.0;

thread_local! {
    static NOTICE_MARKS: RefCell<Icons> = RefCell::new(Icons::default());
}

/// The quiet well every notice stands on: a neutral wash with no edge, a step below whatever
/// surface it sits on, so it reads as neither a field nor a row. Its glyph and inks say what kind
/// of notice it is.
fn notice_well(tokens: &SettingsTokens) -> Div {
    div()
        .w_full()
        .rounded(px(CONTROL_RADIUS + 2.0))
        .bg(tokens.notice_bg)
}

/// A notice's Phosphor `mark` in `ink`, centred on a first line `line` px tall.
fn notice_glyph(
    mark: &str,
    ink: Hsla,
    line: f32,
    tokens: &SettingsTokens,
    probe: &'static str,
) -> Div {
    let glyph = NOTICE_MARKS.with(|icons| {
        render_phosphor_mark(
            mark,
            NOTICE_GLYPH,
            ink,
            tokens.light,
            &mut icons.borrow_mut(),
        )
    });
    div()
        .debug_selector(move || probe.to_string())
        .flex_none()
        .size(px(NOTICE_GLYPH))
        .mt(px((line - NOTICE_GLYPH) / 2.0))
        .children(glyph)
}

/// `TroubleBanner` primitive: the active `status::Trouble` items in one quiet well, each with
/// the warning glyph, its words, and its action on one right edge.
///
/// A save that failed is the band's first row, with `failed_save`'s own action (Settings'
/// `Dismiss`); each trouble follows with a `"Go to <Panel>"` button to the page that fixes it.
pub fn trouble_banner(
    failed_save: Option<(SharedString, AnyElement)>,
    troubles: &[Trouble],
    active: PanelId,
    tokens: &SettingsTokens,
    on_jump: impl Fn(PanelId, &mut Window, &mut App) + Clone + 'static,
) -> Option<Div> {
    if failed_save.is_none() && troubles.is_empty() {
        return None;
    }
    let mut rows: Vec<(SharedString, Option<AnyElement>)> = failed_save
        .map(|(words, dismiss)| (words, Some(dismiss)))
        .into_iter()
        .collect();
    for (idx, trouble) in troubles.iter().enumerate() {
        let target = trouble
            .section
            .as_deref()
            .and_then(PanelId::from_id)
            .filter(|panel| *panel != active);
        let jump = on_jump.clone();
        let action = target.map(|panel| {
            div()
                .id(("settings-trouble-jump", idx))
                .flex_none()
                .h(px(CONTROL_HEIGHT_COMPACT))
                .px(px(9.0))
                .rounded(px(CONTROL_RADIUS))
                .bg(tokens.control_bg)
                .border_1()
                .border_color(tokens.control_border)
                .shadow(vec![top_bevel_shadow(tokens.top_bevel)])
                .cursor_pointer()
                .flex()
                .items_center()
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(tokens.text_primary)
                .on_click(move |_: &ClickEvent, window, cx| {
                    guard("settings trouble deep link", || jump(panel, window, cx))
                })
                .child(format!("Go to {}", panel.label()))
                .into_any_element()
        });
        rows.push((SharedString::from(trouble.message.clone()), action));
    }

    let mut band = notice_well(tokens)
        .debug_selector(|| "settings-trouble".to_string())
        .mb(px(16.0))
        .flex()
        .flex_col();
    for (at, (words, action)) in rows.into_iter().enumerate() {
        band = band.child(band_row(at, words, action, tokens));
    }
    Some(band)
}

/// One row of the band above a page: the warning glyph and `words` in the primary ink, `action`
/// at the right, a hairline above every row but the first.
fn band_row(
    at: usize,
    words: SharedString,
    action: Option<AnyElement>,
    tokens: &SettingsTokens,
) -> Div {
    const LINE: f32 = 18.0;
    div()
        .w_full()
        .px(px(12.0))
        .py(px(10.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .when(at > 0, |row| {
            row.border_t_1().border_color(tokens.row_hairline)
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_start()
                .gap(px(8.0))
                .child(notice_glyph(
                    "warning",
                    tokens.text_primary,
                    LINE,
                    tokens,
                    "settings-trouble-glyph",
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(12.5))
                        .line_height(px(LINE))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(tokens.text_primary)
                        .child(words),
                ),
        )
        .children(action)
}

/// A notice inside a panel, in one quiet well: a fault to put right (`is_error`) carries the
/// warning glyph and its words in the primary ink at the medium weight; a note to read carries
/// the info glyph and its words a step quieter.
pub fn notice_banner(
    message: impl Into<SharedString>,
    is_error: bool,
    tokens: &SettingsTokens,
) -> Div {
    const LINE: f32 = 16.0;
    let (probe, glyph_probe, mark, ink, weight) = if is_error {
        (
            "settings-notice-error",
            "settings-notice-error-glyph",
            "warning",
            tokens.text_primary,
            FontWeight::MEDIUM,
        )
    } else {
        (
            "settings-notice-info",
            "settings-notice-info-glyph",
            "info",
            tokens.text_secondary,
            FontWeight::NORMAL,
        )
    };
    notice_well(tokens)
        .debug_selector(move || probe.to_string())
        .px(px(10.0))
        .py(px(8.0))
        .flex()
        .items_start()
        .gap(px(8.0))
        .child(notice_glyph(mark, ink, LINE, tokens, glyph_probe))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(12.0))
                .line_height(px(LINE))
                .font_weight(weight)
                .text_color(ink)
                .child(message.into()),
        )
}

/// A notice as a row of its own in a section's tray, padded as the tray's rows are, so it never
/// meets the hairline above or below it.
pub fn notice_row(
    message: impl Into<SharedString>,
    is_error: bool,
    tokens: &SettingsTokens,
) -> Div {
    div()
        .w_full()
        .px(px(ROW_PAD_X))
        .py(px(10.0))
        .child(notice_banner(message, is_error, tokens))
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

    /// A switch is drawn at rest, crosses in [`SWITCH_MS`], goes back from where it was when it
    /// is switched again part way, and is across at once with motion reduced.
    #[test]
    fn a_switch_glides_across_and_back_without_a_jump() {
        let start = std::time::Instant::now();
        let after = |ms: u64| start + std::time::Duration::from_millis(ms);
        let mut glide = Glide::at_rest(false);
        assert_eq!(glide.step(false, start, false), (0.0, false));
        assert_eq!(glide.step(true, start, false), (0.0, true));
        let (part, moving) = glide.step(true, after(100), false);
        assert!(moving && part > 0.3 && part < 0.9, "{part}");
        let (back, moving) = glide.step(false, after(100), false);
        assert!(
            moving && (back - part).abs() < 0.001,
            "{part} jumped to {back}"
        );
        assert_eq!(
            glide.step(false, after(100 + SWITCH_MS as u64), false),
            (0.0, false)
        );
        assert_eq!(glide.step(true, after(500), true), (1.0, false));
    }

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

    #[test]
    fn print_screen_records_canonically_displays_prtsc_and_validates_bare() {
        let key = |k: &str, ctrl: bool| KeyInput {
            key: k.to_string(),
            ctrl,
            ..Default::default()
        };
        assert_eq!(
            capture_windows_chord(&key("PrintScreen", false)),
            RecorderOutcome::Recorded("PrintScreen".to_string())
        );
        assert_eq!(
            capture_windows_chord(&key("printscreen", true)),
            RecorderOutcome::Recorded("Ctrl+PrintScreen".to_string())
        );
        assert_eq!(
            capture_windows_chord(&key("PageUp", true)),
            RecorderOutcome::Recorded("Ctrl+PageUp".to_string())
        );
        assert_eq!(
            capture_windows_chord(&key("Escape", true)),
            RecorderOutcome::Recorded("Ctrl+Escape".to_string())
        );
        assert!(flashrail_core::action_keys::Shortcut::parse("Ctrl+Escape").is_ok());
        assert_eq!(chord_parts("Escape"), vec!["Esc"]);
        assert_eq!(chord_parts("Ctrl+Escape"), vec!["Ctrl", "Esc"]);
        assert_eq!(chord_parts("PrintScreen"), vec!["PrtSc"]);
        assert_eq!(chord_parts("Ctrl+PrintScreen"), vec!["Ctrl", "PrtSc"]);
        assert!(validate_recorded_chord("screenshot.capture", "PrintScreen").is_ok());
        assert!(validate_recorded_chord("screenshot.capture", "Pause").is_ok());
        assert!(validate_recorded_chord("screenshot.capture", "ContextMenu").is_ok());
        assert!(validate_recorded_chord("screenshot.capture", "MediaPlayPause").is_ok());
        assert!(validate_recorded_chord("screenshot.capture", "A").is_err());
        // Reserved Windows chords and malformed trailing-plus strings are rejected.
        for bad in [
            "Alt+Tab",
            "Alt+Shift+Tab",
            "Alt+F4",
            "Alt+Escape",
            "Win+Tab",
            "Win+L",
            "Ctrl+Alt+Delete",
            "Ctrl+Shift++",
        ] {
            assert!(
                validate_recorded_chord("screenshot.capture", bad).is_err(),
                "{bad} must be rejected"
            );
        }
        // Launcher-local shortcuts reject GPUI-dropped keys.
        assert!(validate_recorded_chord("shortcuts.nav:0", "PrintScreen").is_err());
        assert!(validate_recorded_chord("shortcuts.action:copy", "MediaPlayPause").is_err());
    }
}
