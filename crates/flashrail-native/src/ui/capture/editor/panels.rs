//! The two panels beside a selection: the tool column (the session's tools in
//! their groups, then the ink slot, Undo and Redo) and the action bar under
//! it (Pin, Save, Record, Copy, Upload, Close, as the session allows). Their
//! layout, hit-testing and the tips their buttons show (board: Editor).
//!
//! The column stands to the right of the selection, bottom-aligned with it,
//! and moves to the left when the screen ends; the row hangs under the
//! selection, right-aligned, and moves above it when the screen ends. Both
//! stay on the selection's own monitor.

use crate::ui::capture::text_ui::{self as ui, Style, Weight};
use flashrail_core::markup::Tool;

use super::geometry::{rect_contains, Rect4};

/// A panel button's side (36 until 1.7.1; Brandon wanted them smaller).
pub(super) const PANEL_BTN: i32 = 30;
/// Between neighbouring column buttons.
pub(super) const PANEL_GAP: i32 = 1;
/// Between the column's glass edge and its buttons.
pub(super) const PANEL_PAD: i32 = 6;
/// Between the action bar's glass edge and its buttons.
pub(super) const ACTION_PAD: i32 = 5;
/// Between neighbouring action buttons.
const ACTION_GAP: i32 = 2;
/// The action bar's separator before Close, centred by ink: 16 px from the
/// button before it to the 1 px line, then 2 px to Close's box, whose X ink
/// starts 14 px in, so the line has 16 px of air on both sides.
const SEP_BEFORE: i32 = 16;
const SEP_BEFORE_UNFILLED: i32 = 4;
const SEP_AFTER: i32 = 2;
/// Between the selection and a panel (the board's 14 px; the frame takes
/// one of them).
pub(super) const PANEL_OFFSET: i32 = 14;
/// The panels' corner radius; the flyout's pointer keeps clear of it.
pub(super) const PANEL_RADIUS: i32 = 10;
/// What a separator adds to the column past the usual gap: 5 px, the 1 px
/// line, 5 px and a second gap.
const SEP_ROOM: i32 = 5 + 1 + 5 + PANEL_GAP;

/// A button in the tool column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ToolSlot {
    /// Select mode: marks are moved, not drawn.
    Move,
    Tool(Tool),
    Ink,
    Undo,
    Redo,
}

/// A column: Move, `tools` in order, then the ink slot, Undo and Redo.
const fn column<const N: usize>(tools: &[Tool]) -> [ToolSlot; N] {
    assert!(
        tools.len() + 4 == N,
        "a column is Move, its tools, the ink slot, Undo and Redo"
    );
    let mut slots = [ToolSlot::Redo; N];
    slots[0] = ToolSlot::Move;
    let mut i = 0;
    while i < tools.len() {
        slots[i + 1] = ToolSlot::Tool(tools[i]);
        i += 1;
    }
    slots[i + 1] = ToolSlot::Ink;
    slots[i + 2] = ToolSlot::Undo;
    slots
}

/// The column's groups, each closed by a fading separator: Move and
/// drawing, marking, effects, then the foot (ink, Undo, Redo).
fn group(slot: ToolSlot) -> u8 {
    match slot {
        ToolSlot::Move
        | ToolSlot::Tool(Tool::Pen | Tool::Line | Tool::Arrow | Tool::Rectangle | Tool::Ellipse) => {
            0
        }
        ToolSlot::Tool(Tool::Marker | Tool::Highlight | Tool::Text | Tool::Step) => 1,
        ToolSlot::Tool(Tool::Pixelate | Tool::Spotlight | Tool::Magnify | Tool::Crop) => 2,
        ToolSlot::Ink | ToolSlot::Undo | ToolSlot::Redo => 3,
    }
}

/// How many separators come before slot `i`.
fn seps_before(slots: &[ToolSlot], i: usize) -> i32 {
    (1..=i.min(slots.len().saturating_sub(1)))
        .filter(|&j| group(slots[j]) != group(slots[j - 1]))
        .count() as i32
}

/// The editor window's column: every tool, Crop included.
pub(super) const EDITOR_SLOTS: [ToolSlot; 17] = column(&[
    Tool::Pen,
    Tool::Line,
    Tool::Arrow,
    Tool::Rectangle,
    Tool::Ellipse,
    Tool::Marker,
    Tool::Highlight,
    Tool::Text,
    Tool::Step,
    Tool::Pixelate,
    Tool::Spotlight,
    Tool::Magnify,
    Tool::Crop,
]);

/// A capture edited in place on the frozen desktop: no Crop, since the
/// selection's own handles crop.
const PICKER_SLOTS: [ToolSlot; 16] = column(&[
    Tool::Pen,
    Tool::Line,
    Tool::Arrow,
    Tool::Rectangle,
    Tool::Ellipse,
    Tool::Marker,
    Tool::Highlight,
    Tool::Text,
    Tool::Step,
    Tool::Pixelate,
    Tool::Spotlight,
    Tool::Magnify,
]);

/// A video frame: only what draws on top of the clip. Spotlight and
/// Magnify would freeze the clip where they dim or enlarge it, Crop can't
/// change a fixed frame, and Highlight reads its words once while a clip
/// moves on.
const VIDEO_SLOTS: [ToolSlot; 13] = column(&[
    Tool::Pen,
    Tool::Line,
    Tool::Arrow,
    Tool::Rectangle,
    Tool::Ellipse,
    Tool::Marker,
    Tool::Text,
    Tool::Step,
    Tool::Pixelate,
]);

/// Which column a session shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ToolSet {
    /// The frozen desktop, edited in place.
    Picker,
    /// A picture in its own editor window.
    Editor,
    /// A video frame.
    Video,
}

impl ToolSet {
    pub fn slots(self) -> &'static [ToolSlot] {
        match self {
            ToolSet::Picker => &PICKER_SLOTS,
            ToolSet::Editor => &EDITOR_SLOTS,
            ToolSet::Video => &VIDEO_SLOTS,
        }
    }

    /// Whether `t` is in this session's column, so its key works too.
    pub fn has(self, t: Tool) -> bool {
        self.slots().contains(&ToolSlot::Tool(t))
    }
}

/// How many of `slots` are tools; the foot follows them.
pub(super) fn tool_count(slots: &[ToolSlot]) -> usize {
    slots
        .iter()
        .filter(|s| matches!(s, ToolSlot::Tool(_)))
        .count()
}

/// A button in the action bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    Pin,
    Copy,
    Save,
    Record,
    Upload,
    Close,
}

/// A capture: the region can be pinned, saved, handed straight to the
/// recorder (the rectangle is already picked, so no second drag) or copied.
pub(super) const CAPTURE_ACTIONS: [Action; 5] = [
    Action::Pin,
    Action::Save,
    Action::Record,
    Action::Copy,
    Action::Close,
];
/// A capture's bar once an upload service is chosen: Upload stands just
/// before Close.
pub(super) const CAPTURE_ACTIONS_UPLOAD: [Action; 6] = [
    Action::Pin,
    Action::Save,
    Action::Record,
    Action::Copy,
    Action::Upload,
    Action::Close,
];
/// A locked picture (the editor window, a video frame): recording a still
/// or a frame of a recording means nothing, so Record is left out rather
/// than left dead.
pub(super) const LOCKED_ACTIONS: [Action; 4] =
    [Action::Pin, Action::Save, Action::Copy, Action::Close];
/// A locked picture's bar once an upload service is chosen.
pub(super) const LOCKED_ACTIONS_UPLOAD: [Action; 5] = [
    Action::Pin,
    Action::Save,
    Action::Copy,
    Action::Upload,
    Action::Close,
];
/// Picking a region to record: the rectangle is all the session makes.
pub(super) const RECORD_ACTIONS: [Action; 2] = [Action::Record, Action::Close];

/// What an action button says beside its icon; Close is its icon alone.
pub(super) fn action_label(a: Action) -> Option<&'static str> {
    match a {
        Action::Pin => Some("Pin"),
        Action::Save => Some("Save"),
        Action::Record => Some("Record"),
        Action::Copy => Some("Copy"),
        Action::Upload => Some("Upload"),
        Action::Close => None,
    }
}

/// The bar's one white button: Copy, or Record where there is no Copy.
pub(super) fn primary_action(actions: &[Action]) -> Option<Action> {
    [Action::Copy, Action::Record]
        .into_iter()
        .find(|a| actions.contains(a))
}

/// An action label's type: 12.5/500, the white button's 600.
pub(super) fn action_style(primary: bool) -> Style {
    Style::new(
        12.5,
        if primary {
            Weight::SemiBold
        } else {
            Weight::Medium
        },
    )
}

/// An action button's icon box sits this far in from its left.
pub(super) fn action_icon_x(a: Action) -> i32 {
    if action_label(a).is_some() {
        12
    } else {
        11
    }
}

/// Where an action's label starts, from its icon slot: 22 px (the 15 px slot
/// and 7 px); Pin 2 px closer, as its map pin draws narrower than the others
/// and its word would otherwise stand off.
pub(super) fn action_label_x(a: Action) -> i32 {
    if a == Action::Pin {
        20
    } else {
        22
    }
}

/// An action button's width: 12 px, the 15 px icon, 7 px, the label, 12 px;
/// Close is its icon with 9 px each side.
fn action_w(a: Action, primary: bool) -> i32 {
    match action_label(a) {
        Some(label) => {
            12 + action_label_x(a) + ui::width(label, action_style(primary)).ceil() as i32 + 12
        }
        // Close: its smaller icon with the bar's end air (17 px to ink on both
        // ends of the bar).
        None => 11 + 15 + 11,
    }
}

/// The tool column's outer width and height.
pub(super) fn tool_panel_dims(slots: &[ToolSlot]) -> (i32, i32) {
    let n = slots.len() as i32;
    let buttons =
        n * PANEL_BTN + (n - 1) * PANEL_GAP + seps_before(slots, slots.len() - 1) * SEP_ROOM;
    (PANEL_BTN + 2 * PANEL_PAD, buttons + 2 * PANEL_PAD)
}

fn sep_before(actions: &[Action], close_idx: usize) -> i32 {
    let prev = actions.get(close_idx.wrapping_sub(1)).copied();
    if prev.is_some() && primary_action(actions) == prev {
        SEP_BEFORE
    } else {
        SEP_BEFORE_UNFILLED
    }
}

/// Every action button's rectangle for a bar whose top left is `origin`.
/// Close stands past a separator.
pub(super) fn action_rects(origin: (i32, i32), actions: &[Action]) -> Vec<Rect4> {
    let primary = primary_action(actions);
    let mut x = origin.0 + ACTION_PAD;
    let mut out = Vec::with_capacity(actions.len());
    for (i, &a) in actions.iter().enumerate() {
        if i > 0 {
            x += if a == Action::Close {
                sep_before(actions, i) + 1 + SEP_AFTER
            } else {
                ACTION_GAP
            };
        }
        let w = action_w(a, primary == Some(a));
        out.push((x, origin.1 + ACTION_PAD, w, PANEL_BTN));
        x += w;
    }
    out
}

/// Where the separator before Close runs: its x, for a bar at `origin`.
pub(super) fn action_sep_x(origin: (i32, i32), actions: &[Action]) -> Option<i32> {
    let i = actions
        .iter()
        .position(|&a| a == Action::Close)
        .filter(|&i| i > 0)?;
    let before = action_rects(origin, actions)[i - 1];
    Some(before.0 + before.2 + sep_before(actions, i))
}

/// The action bar's outer width and height.
pub(super) fn action_panel_dims(actions: &[Action]) -> (i32, i32) {
    let last = action_rects((0, 0), actions)
        .last()
        .map_or(ACTION_PAD, |r| r.0 + r.2);
    (last + ACTION_PAD, PANEL_BTN + 2 * ACTION_PAD)
}

/// No room beside the selection on either side for a column `w` wide: it
/// stands inside, at the selection's right.
fn column_inside(bounds: Rect4, sel: Rect4, w: i32) -> bool {
    sel.0 + sel.2 + PANEL_OFFSET + w > bounds.0 + bounds.2 && sel.0 - w - PANEL_OFFSET < bounds.0
}

/// No room under or over the selection for a row `h` tall: it stands
/// inside, at the selection's foot.
fn row_inside(bounds: Rect4, sel: Rect4, h: i32) -> bool {
    sel.1 + sel.3 + PANEL_OFFSET + h > bounds.1 + bounds.3 && sel.1 - h - PANEL_OFFSET < bounds.1
}

/// The right and foot edges panels standing inside `sel` keep clear of: the
/// selection's own, or the monitor's where it ends first.
fn inner_edges(bounds: Rect4, sel: Rect4) -> (i32, i32) {
    (
        (sel.0 + sel.2).min(bounds.0 + bounds.2) - PANEL_OFFSET,
        (sel.1 + sel.3).min(bounds.1 + bounds.3) - PANEL_OFFSET,
    )
}

/// The tool column's top left for a selection `sel` on the monitor
/// `bounds`. Right of the selection unless that runs off the monitor, then
/// left of it, then (the selection as wide as the screen) inside it at its
/// bottom right, over the action row's end, so the two open next to each
/// other (Brandon 2026-11-29: with the whole screen captured the
/// column went to one side and the row to the other). Its foot is level
/// with the selection's, beside the action row, so on a short capture the
/// column grows upward instead of hanging far below; a monitor's edges hold
/// it on screen. Clamping to the monitor rather than the whole frame is
/// what keeps it from drifting onto the screen next door instead of
/// flipping sides.
pub(super) fn tool_panel_origin(slots: &[ToolSlot], bounds: Rect4, sel: Rect4) -> (i32, i32) {
    tool_panel_origin_for(slots, bounds, sel, &[])
}

/// `tool_panel_origin` for a session whose action row is `session_actions`:
/// the row (and the widest row beside a short selection) carries Upload's
/// slot when that row does, so the column clears the row actually drawn.
pub(super) fn tool_panel_origin_for(
    slots: &[ToolSlot],
    bounds: Rect4,
    sel: Rect4,
    session_actions: &[Action],
) -> (i32, i32) {
    let (bx, by, bw, bh) = bounds;
    let (w, h) = tool_panel_dims(slots);
    let upload = session_actions.contains(&Action::Upload);
    // The widest row this column stands with.
    let actions: &[Action] = match (slots.contains(&ToolSlot::Tool(Tool::Crop)), upload) {
        (true, true) => &LOCKED_ACTIONS_UPLOAD,
        (true, false) => &LOCKED_ACTIONS,
        (false, true) => &CAPTURE_ACTIONS_UPLOAD,
        (false, false) => &CAPTURE_ACTIONS,
    };
    let widest: &[Action] = if upload {
        &CAPTURE_ACTIONS_UPLOAD
    } else {
        &CAPTURE_ACTIONS
    };
    let (rx, ry, rw, rh) = row_alone(bounds, sel, actions);
    if column_inside(bounds, sel, w) {
        let (right, foot) = inner_edges(bounds, sel);
        // Over the row's end where that stands inside too, so the column's
        // tips and flyouts open clear of it; beside it on a screen too short
        // for both (the row then moves over).
        let over = if row_inside(bounds, sel, rh) {
            ry - PANEL_OFFSET
        } else {
            foot
        };
        // A row over the selection has it hang from the top, under the row.
        let y = if ry + rh <= sel.1 {
            (sel.1 + PANEL_OFFSET).min(by + bh - h)
        } else if over - h >= by {
            over - h
        } else {
            foot - h
        };
        return ((right - w).max(bx), y.max(by));
    }
    let right = sel.0 + sel.2 + PANEL_OFFSET;
    let mut x = if right + w > bx + bw {
        sel.0 - w - PANEL_OFFSET
    } else {
        right
    };
    // Its foot on the selection's frame line, one pixel outside the picture,
    // kept 8 px clear of the monitor's top and bottom edges when there is room.
    let inset = if bh >= h + 16 { 8 } else { 0 };
    let y = (sel.1 + sel.3 - h + 1)
        .min(by + bh - h - inset)
        .max(by + inset);
    // Where it runs into the row's band (a short selection at the monitor's
    // top, or one as tall as the screen with the row inside), it stands
    // clear of the row, which reaches past a narrow selection (on the left,
    // of the widest row there is, so it stands the same for every session).
    if y < ry + rh && ry < y + h {
        if x < sel.0 {
            x = x.min(
                rx.min(sel.0 + sel.2 + 1 - action_panel_dims(widest).0)
                    - PANEL_OFFSET
                    - w,
            );
        } else if x < rx + rw {
            x = rx + rw + PANEL_OFFSET;
        }
    }
    (x.max(bx), y)
}

/// The action row's rectangle before a column moves it over.
fn row_alone(bounds: Rect4, sel: Rect4, actions: &[Action]) -> Rect4 {
    let (bx, by, bw, bh) = bounds;
    let (w, h) = action_panel_dims(actions);
    let under = sel.1 + sel.3 + PANEL_OFFSET;
    let inside = row_inside(bounds, sel, h);
    let (inner_right, inner_foot) = inner_edges(bounds, sel);
    let y = if inside {
        inner_foot - h
    } else if under + h > by + bh {
        sel.1 - h - PANEL_OFFSET
    } else {
        under
    };
    // Its right edge on the frame line (one pixel outside the picture), or
    // its left edge on the left one; with the column's where that stands
    // inside.
    let x = if sel.0 + sel.2 - w < bx {
        sel.0 - 1
    } else if inside || column_inside(bounds, sel, PANEL_BTN + 2 * PANEL_PAD) {
        inner_right - w
    } else {
        sel.0 + sel.2 + 1 - w
    };
    (x.min(bx + bw - w).max(bx), y.max(by), w, h)
}

/// The action row's top left: under the selection, right-aligned with it;
/// above it when the monitor ends below, inside it at its foot when there is
/// room for neither; left-aligned when the row would run off the monitor's
/// left. A column standing inside has the row at its left where the two
/// would meet.
pub(super) fn action_panel_origin(bounds: Rect4, sel: Rect4, actions: &[Action]) -> (i32, i32) {
    let (mut x, y, w, h) = row_alone(bounds, sel, actions);
    // Picking a region to record shows no column.
    let slots: &[ToolSlot] = if actions.contains(&Action::Record) {
        &PICKER_SLOTS
    } else {
        &EDITOR_SLOTS
    };
    let (cw, ch) = tool_panel_dims(slots);
    if actions != RECORD_ACTIONS && column_inside(bounds, sel, cw) {
        let (cx, cy) = tool_panel_origin_for(slots, bounds, sel, actions);
        if y < cy + ch && cy < y + h {
            x = x.min(cx - PANEL_OFFSET - w);
        }
    }
    (x.max(bounds.0), y)
}

/// How far down a flyout spanning `(x, w)` beside a tool at `mid` may reach:
/// over the row where that lies under it, else the monitor's foot.
pub(super) fn flyout_foot(
    bounds: Rect4,
    sel: Rect4,
    actions: &[Action],
    (x, w): (i32, i32),
    mid: i32,
) -> i32 {
    let (rx, ry) = action_panel_origin(bounds, sel, actions);
    let (rw, rh) = action_panel_dims(actions);
    let under = row_inside(bounds, sel, rh) && ry >= mid && x < rx + rw && rx < x + w;
    if under {
        ry - PANEL_OFFSET
    } else {
        bounds.1 + bounds.3
    }
}

/// The `i`th button of a column whose top left is `origin`; each group
/// starts one separator further down.
pub(super) fn slot_rect(slots: &[ToolSlot], origin: (i32, i32), i: usize) -> Rect4 {
    let y = origin.1
        + PANEL_PAD
        + i as i32 * (PANEL_BTN + PANEL_GAP)
        + seps_before(slots, i) * SEP_ROOM;
    (origin.0 + PANEL_PAD, y, PANEL_BTN, PANEL_BTN)
}

/// The rows of the column's separators, between its groups, 6 px under the
/// button above (the gap and the separator's 5 px).
pub(super) fn separator_ys(slots: &[ToolSlot], origin: (i32, i32)) -> Vec<i32> {
    (1..slots.len())
        .filter(|&j| group(slots[j]) != group(slots[j - 1]))
        .map(|j| {
            let above = slot_rect(slots, origin, j - 1);
            above.1 + above.3 + PANEL_GAP + 5
        })
        .collect()
}

/// The `i`th button of an action bar whose top left is `origin`.
pub(super) fn action_rect(origin: (i32, i32), actions: &[Action], i: usize) -> Rect4 {
    action_rects(origin, actions)[i]
}

/// The panel button under the pointer, which draws lit up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PanelHot {
    /// The `n`th button of the tool column.
    Slot(usize),
    /// The `n`th button of the action row.
    Action(usize),
}

/// The column button under `p`, with its index.
pub(super) fn slot_at(
    slots: &[ToolSlot],
    origin: (i32, i32),
    p: (i32, i32),
) -> Option<(usize, ToolSlot)> {
    (0..slots.len())
        .find(|&i| rect_contains(slot_rect(slots, origin, i), p))
        .map(|i| (i, slots[i]))
}

/// The action button under `p`, with its index.
pub(super) fn action_at(
    origin: (i32, i32),
    p: (i32, i32),
    actions: &[Action],
) -> Option<(usize, Action)> {
    action_rects(origin, actions)
        .into_iter()
        .position(|r| rect_contains(r, p))
        .map(|i| (i, actions[i]))
}

/// What a column button's tip says. A `[Key]` is drawn as a key.
pub(super) fn slot_tip(slot: ToolSlot) -> &'static str {
    let t = match slot {
        ToolSlot::Move => return "Move marks [S]",
        ToolSlot::Ink => return "Color and size",
        ToolSlot::Undo => return "Undo [Ctrl]+[Z]",
        ToolSlot::Redo => return "Redo [Ctrl]+[Y]",
        ToolSlot::Tool(t) => t,
    };
    match t {
        Tool::Pen => "Pen [P]",
        Tool::Line => "Line [L]",
        Tool::Arrow => "Arrow [A]",
        Tool::Rectangle => "Rectangle [R]",
        Tool::Ellipse => "Ellipse [E]",
        Tool::Marker => "Marker [M]",
        Tool::Highlight => "Highlight [H]",
        Tool::Text => "Text [T]",
        Tool::Step => "Step [N]",
        Tool::Pixelate => "Pixelate [B]",
        Tool::Spotlight => "Spotlight [F]",
        Tool::Magnify => "Magnify [Z]",
        Tool::Crop => "Crop [C]",
    }
}

/// What an action button's tip says. A video's Save burns the clip, which
/// has no Save As; in record mode Enter is what Record does.
pub(super) fn action_tip(a: Action, video: bool, record: bool) -> &'static str {
    match a {
        Action::Pin => "Pin over the screen",
        Action::Copy => "Copy [Ctrl]+[C]  // hold [Shift] to copy its text",
        Action::Save if video => "Save [Ctrl]+[S]",
        Action::Save => "Save [Ctrl]+[S]  // hold [Shift] to Save as",
        Action::Record if record => "Record [Enter]",
        Action::Record => "Record this region",
        Action::Upload => "Upload and copy the link",
        Action::Close => "Close [Esc]",
    }
}

/// Between a tip and the panel it belongs to.
pub(super) const TOOLTIP_GAP: i32 = 6;

/// A tip's size for `label`: glass, 30 px tall.
pub(super) fn tooltip_size(label: &str) -> (i32, i32) {
    super::glass::tooltip_size(label)
}

/// Where a column button's tip goes: level with the button and clear of
/// the whole column, on its right, or on its left when the right has no
/// room (and the right again when neither does).
///
/// The side is chosen once for the whole column, by `widest` (its longest
/// tip), so every tip opens the same way. Chosen per tip, the one long tip
/// (Highlight's) was the only one to flip in over the picture when the
/// column stood near the screen's edge (zoox 2026-11-20).
pub(super) fn tool_tip_spot(
    button: Rect4,
    panel: Rect4,
    label: &str,
    widest: i32,
    bounds: Rect4,
) -> (i32, i32) {
    let (w, h) = tooltip_size(label);
    let (bx, by, bw, bh) = bounds;
    let y = (button.1 + button.3 / 2 - h / 2).clamp(by + 4, (by + bh - h - 4).max(by + 4));
    let right = panel.0 + panel.2 + TOOLTIP_GAP;
    let fits_right = right + widest.max(w) <= bx + bw - 4;
    let fits_left = panel.0 - TOOLTIP_GAP - widest.max(w) >= bx + 4;
    let x = if !fits_right && fits_left {
        panel.0 - TOOLTIP_GAP - w
    } else {
        right
    };
    (x, y)
}

/// The longest tip in a column of `slots`, which picks the side all of
/// them open on.
pub(super) fn widest_slot_tip(slots: &[ToolSlot]) -> i32 {
    slots
        .iter()
        .map(|&s| tooltip_size(slot_tip(s)).0)
        .max()
        .unwrap_or(0)
}

/// Where an action button's tip goes: centered on the button, just under
/// the whole row, or just over it when the screen ends below (Brandon
/// 2026-11-20: tips at the pointer covered the buttons, so "underneath it
/// and not overlapping it").
pub(super) fn action_tip_spot(
    button: Rect4,
    panel: Rect4,
    label: &str,
    bounds: Rect4,
) -> (i32, i32) {
    let (w, h) = tooltip_size(label);
    let (bx, by, bw, bh) = bounds;
    let x = (button.0 + button.2 / 2 - w / 2).clamp(bx + 4, (bx + bw - w - 4).max(bx + 4));
    let under = panel.1 + panel.3 + TOOLTIP_GAP;
    let over = panel.1 - TOOLTIP_GAP - h;
    let y = if under + h <= by + bh {
        under
    } else if over >= by {
        over
    } else {
        under.min(by + bh - h)
    };
    (x, y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_session_shows_move_its_tools_and_the_ink_slot_undo_and_redo_last() {
        for set in [ToolSet::Picker, ToolSet::Editor, ToolSet::Video] {
            let slots = set.slots();
            assert_eq!(slots[0], ToolSlot::Move, "{set:?}");
            let tools = 1 + tool_count(slots);
            assert_eq!(
                &slots[tools..],
                &[ToolSlot::Ink, ToolSlot::Undo, ToolSlot::Redo],
                "{set:?}"
            );
            // Every button's middle hit-tests back to it.
            for i in 0..slots.len() {
                let (x, y, w, h) = slot_rect(slots, (0, 0), i);
                assert_eq!(
                    slot_at(slots, (0, 0), (x + w / 2, y + h / 2)).map(|(j, _)| j),
                    Some(i)
                );
            }
            // A separator closes each group, in the gap before the next one,
            // the last before the ink slot.
            let lines = separator_ys(slots, (0, 0));
            assert_eq!(lines.len(), 3, "{set:?}");
            let ink = slot_rect(slots, (0, 0), tools);
            let last_tool = slot_rect(slots, (0, 0), tools - 1);
            let line = *lines.last().unwrap();
            assert!(line >= last_tool.1 + last_tool.3 && line < ink.1, "{set:?}");
            assert_eq!(
                ink.1 - (last_tool.1 + last_tool.3),
                13,
                "1 + 5 + 1 + 5 + 1 between the groups"
            );
        }
        // The board's sizes: 6 px of glass, 30 px buttons 1 px apart.
        assert_eq!(tool_panel_dims(&EDITOR_SLOTS), (42, 574));
        assert_eq!(tool_panel_dims(ToolSet::Picker.slots()), (42, 543));
        assert_eq!(tool_panel_dims(ToolSet::Video.slots()), (42, 450));
        assert_eq!(slot_rect(&EDITOR_SLOTS, (0, 0), 1), (6, 37, 30, 30));
        // Move and Pen to Ellipse, then Marker after the first separator.
        assert_eq!(slot_rect(&EDITOR_SLOTS, (0, 0), 6).1, 6 + 6 * 31 + 12);
        assert!(ToolSet::Editor.has(Tool::Crop) && !ToolSet::Picker.has(Tool::Crop));
        for t in [Tool::Spotlight, Tool::Magnify, Tool::Crop, Tool::Highlight] {
            assert!(!ToolSet::Video.has(t), "{t:?}");
        }
        assert_eq!(tool_count(&EDITOR_SLOTS), Tool::ALL.len());
    }

    #[test]
    fn every_tool_tip_names_the_key_that_picks_it() {
        assert!(
            slot_tip(ToolSlot::Move).ends_with("[S]") && Tool::from_key('s').is_none(),
            "S is Move's alone"
        );
        for t in Tool::ALL {
            let tip = slot_tip(ToolSlot::Tool(t));
            let key = tip
                .rsplit('[')
                .next()
                .and_then(|k| k.chars().next())
                .unwrap();
            assert_eq!(Tool::from_key(key), Some(t), "{tip}");
        }
    }

    #[test]
    fn the_action_row_hangs_under_the_selection_and_flips_at_the_foot() {
        let screen = (0, 0, 1920, 1080);
        let (w, h) = action_panel_dims(&CAPTURE_ACTIONS);
        assert_eq!(
            action_panel_origin(screen, (200, 100, 600, 400), &CAPTURE_ACTIONS),
            (801 - w, 514)
        );
        assert_eq!(
            action_panel_origin(screen, (200, 600, 600, 470), &CAPTURE_ACTIONS).1,
            600 - h - PANEL_OFFSET
        );
        // Narrower than the row: it starts at the selection's left instead.
        assert_eq!(
            action_panel_origin(screen, (10, 100, 20, 20), &CAPTURE_ACTIONS).0,
            9
        );
        for i in 0..CAPTURE_ACTIONS.len() {
            let (x, y, ..) = action_rect((0, 0), &CAPTURE_ACTIONS, i);
            assert_eq!(
                action_at((0, 0), (x + 1, y + 1), &CAPTURE_ACTIONS),
                Some((i, CAPTURE_ACTIONS[i]))
            );
        }
    }

    #[test]
    fn a_column_held_at_the_top_stands_clear_of_the_action_row() {
        // Short and narrow at the monitor's top right: the column flips left,
        // is held at the top and runs past the selection's foot.
        let screen = (0, 0, 1920, 1080);
        let sel = (1800, 20, 100, 60);
        let (cw, ch) = tool_panel_dims(&EDITOR_SLOTS);
        let (cx, cy) = tool_panel_origin(&EDITOR_SLOTS, screen, sel);
        assert_eq!(cy, 8);
        assert!(
            cy + ch > sel.1 + sel.3 + PANEL_OFFSET,
            "the case under test"
        );
        for actions in [&CAPTURE_ACTIONS[..], &LOCKED_ACTIONS[..]] {
            let (rx, ry) = action_panel_origin(screen, sel, actions);
            let (rw, rh) = action_panel_dims(actions);
            let apart = cx + cw <= rx || rx + rw <= cx || cy + ch <= ry || ry + rh <= cy;
            assert!(apart, "column ({cx}, {cy}) meets the row ({rx}, {ry})");
        }
        // A tall selection keeps its column beside it, foot on the frame line.
        let tall = (1800, 100, 100, 700);
        let (tx, ty) = tool_panel_origin(&EDITOR_SLOTS, screen, tall);
        assert_eq!((tx, ty + ch), (1800 - cw - PANEL_OFFSET, 801));
    }

    /// The whole screen, or all of it but the taskbar, captured: the column
    /// and the row stand together at its bottom right, the column over the
    /// row's end, right edges level, 14 px apart, never one on each side of
    /// the screen; on a screen too short for that, side by side.
    #[test]
    fn a_full_screen_captures_panels_stand_together() {
        // The 4K screen at 150 % in logical pixels, and it less its taskbar.
        let screen = (0, 0, 2560, 1440);
        for sel in [screen, (0, 0, 2560, 1392), (-200, -100, 3000, 1700)] {
            for (slots, actions) in [
                (&PICKER_SLOTS[..], &CAPTURE_ACTIONS[..]),
                (&EDITOR_SLOTS[..], &LOCKED_ACTIONS[..]),
            ] {
                let ((cw, ch), (rw, rh)) = (tool_panel_dims(slots), action_panel_dims(actions));
                let (cx, cy) = tool_panel_origin(slots, screen, sel);
                let (rx, ry) = action_panel_origin(screen, sel, actions);
                let foot = (sel.1 + sel.3).min(1440) - PANEL_OFFSET;
                assert_eq!((rx + rw, ry + rh), (2560 - PANEL_OFFSET, foot), "{sel:?}");
                assert_eq!(
                    (cx + cw, cy + ch),
                    (2560 - PANEL_OFFSET, ry - PANEL_OFFSET),
                    "{sel:?}"
                );
                // A flyout over the row ends over it.
                assert_eq!(
                    flyout_foot(screen, sel, actions, (cx - 300, 260), cy + ch / 2),
                    ry - PANEL_OFFSET
                );
            }
            let short = (0, 0, 1280, 580);
            let ((cw, ch), (rw, rh)) = (
                tool_panel_dims(&PICKER_SLOTS),
                action_panel_dims(&CAPTURE_ACTIONS),
            );
            let ((cx, cy), (rx, ry)) = (
                tool_panel_origin(&PICKER_SLOTS, short, short),
                action_panel_origin(short, short, &CAPTURE_ACTIONS),
            );
            assert_eq!(
                (cx + cw, rx + rw),
                (1280 - PANEL_OFFSET, cx - PANEL_OFFSET),
                "side by side"
            );
            assert_eq!(
                (cy + ch, ry + rh),
                (580 - PANEL_OFFSET, 580 - PANEL_OFFSET),
                "feet level"
            );
            // Picking a region to record: the row alone in the corner.
            let (rx, _) = action_panel_origin(screen, sel, &RECORD_ACTIONS);
            assert_eq!(
                rx + action_panel_dims(&RECORD_ACTIONS).0,
                2560 - PANEL_OFFSET
            );
        }
    }

    /// On every selection of a screen, the panels are on it whole and never
    /// meet, and where one stands inside it is level with the other or just
    /// over or under it.
    #[test]
    fn the_panels_never_meet_and_never_part() {
        for screen in [
            (0, 0, 1920, 1080),
            (0, 0, 2560, 1440),
            (-1080, 0, 1080, 1920),
        ] {
            let (sx, sy, sw, sh) = screen;
            let steps = |n: i32| [0, n / 40, n / 8, n / 3, n / 2, n - n / 8, n - n / 40, n];
            for (x0, x1) in steps(sw)
                .into_iter()
                .flat_map(|a| steps(sw).map(|b| (a, b)))
                .filter(|(a, b)| b - a >= 40)
            {
                for (y0, y1) in steps(sh)
                    .into_iter()
                    .flat_map(|a| steps(sh).map(|b| (a, b)))
                    .filter(|(a, b)| b - a >= 40)
                {
                    let sel = (sx + x0, sy + y0, x1 - x0, y1 - y0);
                    let ((cw, ch), (rw, rh)) = (
                        tool_panel_dims(&PICKER_SLOTS),
                        action_panel_dims(&CAPTURE_ACTIONS),
                    );
                    let (cx, cy) = tool_panel_origin(&PICKER_SLOTS, screen, sel);
                    let (rx, ry) = action_panel_origin(screen, sel, &CAPTURE_ACTIONS);
                    for (x, y, w, h) in [(cx, cy, cw, ch), (rx, ry, rw, rh)] {
                        assert!(
                            x >= sx && y >= sy && x + w <= sx + sw && y + h <= sy + sh,
                            "off screen: {sel:?} on {screen:?}"
                        );
                    }
                    let apart = cx + cw <= rx || rx + rw <= cx || cy + ch <= ry || ry + rh <= cy;
                    assert!(
                        apart,
                        "column ({cx}, {cy}) meets the row ({rx}, {ry}) for {sel:?} on {screen:?}"
                    );
                    if column_inside(screen, sel, cw) || row_inside(screen, sel, rh) {
                        let gap_y = (ry - (cy + ch)).max(cy - (ry + rh)).max(0);
                        assert!(gap_y <= 2 * PANEL_OFFSET, "parted: {sel:?} on {screen:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn the_action_bar_reads_pin_save_record_copy_then_close_past_a_separator() {
        assert_eq!(
            CAPTURE_ACTIONS,
            [
                Action::Pin,
                Action::Save,
                Action::Record,
                Action::Copy,
                Action::Close
            ]
        );
        assert_eq!(primary_action(&CAPTURE_ACTIONS), Some(Action::Copy));
        assert_eq!(primary_action(&RECORD_ACTIONS), Some(Action::Record));
        let rects = action_rects((0, 0), &LOCKED_ACTIONS);
        // 5 px of glass, 30 px tall buttons, 2 px apart.
        assert_eq!((rects[0].0, rects[0].1, rects[0].3), (5, 5, 30));
        assert_eq!(rects[1].0, rects[0].0 + rects[0].2 + 2);
        // Close: its icon alone, 37 px, after 16 px, the line and 2 px.
        let (copy, close) = (rects[2], rects[3]);
        assert_eq!(close.2, 37);
        assert_eq!(close.0, copy.0 + copy.2 + 16 + 1 + 2);
        assert_eq!(
            action_sep_x((0, 0), &LOCKED_ACTIONS),
            Some(copy.0 + copy.2 + 16)
        );
        assert_eq!(
            action_panel_dims(&LOCKED_ACTIONS),
            (close.0 + close.2 + 5, 40)
        );
        // Labeled buttons: 12 + 15 + 7 + the label + 12.
        assert!(rects[0].2 > 46 && rects[0].2 < 70, "{rects:?}");
    }

    #[test]
    fn the_upload_slot_stands_just_before_close_and_widens_the_bar_by_its_own_width() {
        let screen = (0, 0, 1920, 1080);
        let sel = (200, 100, 600, 400);
        for (plain, with) in [
            (&CAPTURE_ACTIONS[..], &CAPTURE_ACTIONS_UPLOAD[..]),
            (&LOCKED_ACTIONS[..], &LOCKED_ACTIONS_UPLOAD[..]),
        ] {
            let at = with.iter().position(|&a| a == Action::Upload).unwrap();
            assert_eq!(with[at + 1], Action::Close, "just before Close");
            let without: Vec<Action> = with.iter().copied().filter(|&a| a != Action::Upload).collect();
            assert_eq!(without, plain, "the rest of the bar is SF's");
            assert_eq!(primary_action(with), Some(Action::Copy));
            let rects = action_rects((0, 0), with);
            let (before, upload, close) = (rects[at - 1], rects[at], rects[at + 1]);
            assert_eq!(upload.0, before.0 + before.2 + 2, "2 px from its neighbour");
            assert_eq!(upload.3, PANEL_BTN);
            assert_eq!(
                close.0,
                upload.0 + upload.2 + SEP_BEFORE_UNFILLED + 1 + SEP_AFTER,
                "Close past its optically centred line after unfilled Upload"
            );
            assert_eq!(
                action_sep_x((0, 0), with),
                Some(upload.0 + upload.2 + SEP_BEFORE_UNFILLED)
            );
            assert_eq!(
                action_panel_dims(with).0 - action_panel_dims(plain).0,
                upload.2 + ACTION_GAP - (SEP_BEFORE - SEP_BEFORE_UNFILLED)
            );
            for (i, r) in rects.iter().enumerate() {
                assert_eq!(
                    action_at((0, 0), (r.0 + 1, r.1 + 1), with),
                    Some((i, with[i]))
                );
            }
            let (x, _) = action_panel_origin(screen, sel, with);
            assert_eq!(
                x + action_panel_dims(with).0,
                sel.0 + sel.2 + 1,
                "still right-aligned with the selection"
            );
        }
        assert!(!RECORD_ACTIONS.contains(&Action::Upload));
        assert_eq!(action_label(Action::Upload), Some("Upload"));
    }

    #[test]
    fn the_panels_never_meet_with_the_upload_slot() {
        for screen in [(0, 0, 1920, 1080), (-1080, 0, 1080, 1920)] {
            let (sx, sy, sw, sh) = screen;
            let steps = |n: i32| [0, n / 40, n / 8, n / 3, n / 2, n - n / 8, n - n / 40, n];
            for (slots, actions) in [
                (&PICKER_SLOTS[..], &CAPTURE_ACTIONS_UPLOAD[..]),
                (&EDITOR_SLOTS[..], &LOCKED_ACTIONS_UPLOAD[..]),
            ] {
                let ((cw, ch), (rw, rh)) = (tool_panel_dims(slots), action_panel_dims(actions));
                for (x0, x1) in steps(sw)
                    .into_iter()
                    .flat_map(|a| steps(sw).map(|b| (a, b)))
                    .filter(|(a, b)| b - a >= 40)
                {
                    for (y0, y1) in steps(sh)
                        .into_iter()
                        .flat_map(|a| steps(sh).map(|b| (a, b)))
                        .filter(|(a, b)| b - a >= 40)
                    {
                        let sel = (sx + x0, sy + y0, x1 - x0, y1 - y0);
                        let (cx, cy) = tool_panel_origin_for(slots, screen, sel, actions);
                        let (rx, ry) = action_panel_origin(screen, sel, actions);
                        for (x, y, w, h) in [(cx, cy, cw, ch), (rx, ry, rw, rh)] {
                            assert!(
                                x >= sx && y >= sy && x + w <= sx + sw && y + h <= sy + sh,
                                "off screen: {sel:?} on {screen:?}"
                            );
                        }
                        let apart = cx + cw <= rx || rx + rw <= cx || cy + ch <= ry || ry + rh <= cy;
                        assert!(
                            apart,
                            "column ({cx}, {cy}) meets the row ({rx}, {ry}) for {sel:?} on {screen:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn tips_sit_clear_of_their_panel_wherever_it_is() {
        let overlap = |a: Rect4, b: Rect4| {
            a.0 < b.0 + b.2 && b.0 < a.0 + a.2 && a.1 < b.1 + b.3 && b.1 < a.1 + a.3
        };
        let screen = (0, 0, 1920, 1080);
        let label = action_tip(Action::Copy, false, false);
        let (w, h) = tooltip_size(label);
        let (row_w, row_h) = action_panel_dims(&CAPTURE_ACTIONS);
        for row_y in [900, 2, 1080 - row_h] {
            let row = (800, row_y, row_w, row_h);
            for i in 0..CAPTURE_ACTIONS.len() {
                let button = action_rect((row.0, row.1), &CAPTURE_ACTIONS, i);
                let (x, y) = action_tip_spot(button, row, label, screen);
                assert!(!overlap((x, y, w, h), row), "row at {row_y}, button {i}");
                assert!(
                    (x + w / 2 - (button.0 + button.2 / 2)).abs() <= 1,
                    "centered on button {i}"
                );
                if row_y + row_h + TOOLTIP_GAP + h <= 1080 {
                    assert_eq!(y, row_y + row_h + TOOLTIP_GAP, "just under the row");
                } else {
                    assert_eq!(
                        y + h + TOOLTIP_GAP,
                        row_y,
                        "just over it at the screen's foot"
                    );
                }
                assert!(x >= 0 && y >= 0 && x + w <= 1920 && y + h <= 1080);
            }
        }
        // Against the right edge the column's tip goes to its left.
        let label = slot_tip(ToolSlot::Tool(Tool::Rectangle));
        let (w, h) = tooltip_size(label);
        for column_x in [100, 1920 - 42] {
            let column = (column_x, 300, 42, 500);
            let (x, y) = tool_tip_spot(
                (column_x + 6, 400, PANEL_BTN, PANEL_BTN),
                column,
                label,
                w,
                screen,
            );
            assert!(!overlap((x, y, w, h), column), "column at {column_x}");
            assert_eq!(y + h / 2, 400 + PANEL_BTN / 2, "level with its button");
        }
    }

    /// A column with just room on its right for the short tips but not the
    /// longest: every tip still opens the same way, never one alone over
    /// the picture.
    #[test]
    fn every_tip_in_a_column_opens_on_the_same_side() {
        let screen = (0, 0, 1920, 1080);
        let widest = widest_slot_tip(&EDITOR_SLOTS);
        let shortest = EDITOR_SLOTS
            .iter()
            .map(|&s| tooltip_size(slot_tip(s)).0)
            .min()
            .unwrap();
        assert!(widest > shortest);
        // Right of the column there is room for all but the widest.
        let column_x = 1920 - 4 - TOOLTIP_GAP - widest - 42 + 1;
        let column = (column_x, 300, 42, 500);
        let sides: Vec<bool> = EDITOR_SLOTS
            .iter()
            .map(|&s| {
                let (x, _) = tool_tip_spot(
                    (column_x + 6, 400, PANEL_BTN, PANEL_BTN),
                    column,
                    slot_tip(s),
                    widest,
                    screen,
                );
                x > column_x
            })
            .collect();
        assert!(
            sides.iter().all(|&right| right == sides[0]),
            "one side for the whole column: {sides:?}"
        );
        assert!(!sides[0], "and here it is the left, where the widest fits");
    }
}
