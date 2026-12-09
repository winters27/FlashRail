//! The capture screen and the annotation editor: the layers that need no
//! window and no events, drawn and laid out as plain data.
//!
//! Where things are:
//!
//! | file | what |
//! |------|------|
//! | `geometry`, `panels`, `flyout` | layout, no window needed |
//! | `paint`, `chrome`, `dock`, `flash` | drawing helpers on a 0RGB frame |
//! | `glass` | the chrome's material: glass, buttons, tips, the selection |
//! | `pick` | the capture modes, the dock's layout and the highlight's glide |

mod chrome;
mod dock;
mod flash;
mod flyout;
mod geometry;
pub(crate) mod glass;
mod paint;
mod panels;
pub mod pick;

use image::{ImageBuffer, Rgba};

pub(crate) use geometry::crop;
pub use geometry::{chosen_for, tall_for, toast_spot};

/// The editor's frame, which never writes its cut-out color: for drawers
/// outside `editor/` that paint into the editor window (the page map).
pub(crate) use paint::Canvas as KeyedFrame;

/// A picked region on its way from the picker to its editor window.
pub struct ChosenRegion {
    pub picture: ImageBuffer<Rgba<u8>, Vec<u8>>,
    pub placement: EditorPlacement,
}

/// Where an editor window opens, in virtual-screen pixels, and where its
/// picture sits inside it; `scale` is the chrome's (its screen's), which the
/// room around the picture was kept for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EditorPlacement {
    pub pos: (i32, i32),
    pub size: (u32, u32),
    pub picture_at: (i32, i32),
    pub scale: f32,
}

/// A picture taller than an editor window can be (a scrolling capture) on
/// its way to the scrolling editor.
pub struct TallChosen {
    pub picture: ImageBuffer<Rgba<u8>, Vec<u8>>,
    pub placement: crate::ui::capture::page_map::TallPlacement,
}

/// The editor window's canvas around the picture. The backdrop dims it
/// like anything outside a selection, to `EDITOR_CLEAR`, and on Windows
/// every pixel still that color is cut out of the window (`window_shape`),
/// so the picture and its panels float over the live desktop.
/// Off the grey axis (a green cast no neutral or blue-grey blend can make),
/// so nothing drawn on the graphite glass lands on the cut-out colour by
/// accident (polish pass 2026-11-29: the old #1C1C1F was 2 to 3 levels from
/// the glass's #1E1E22). It is cut away; nobody sees it on Windows.
const EDITOR_CANVAS: [u8; 4] = [0x33, 0x3A, 0x33, 0xFF];
const EDITOR_CLEAR: u32 = {
    // The backdrop's dim keeps 55 % of each channel.
    const fn dim(v: u8) -> u32 { v as u32 * 55 / 100 }
    (dim(EDITOR_CANVAS[0]) << 16) | (dim(EDITOR_CANVAS[1]) << 8) | dim(EDITOR_CANVAS[2])
};

/// Which session an overlay is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// The frozen desktop of a capture.
    Picker,
    /// The frozen desktop, picking what to record (a region, a screen or
    /// all of them): no tools, nothing to save.
    Record,
    /// The frozen desktop, undimmed, for one click's color.
    ColorPick,
    /// A picture in its own window.
    Editor,
    /// A video frame.
    Video,
}

impl Mode {
    /// The selection is fixed: the editor's picture, or the video frame.
    fn locked(self) -> bool { matches!(self, Mode::Editor | Mode::Video) }

    /// Sessions that light up what a click would take before a region is
    /// picked.
    fn hovers(self) -> bool { matches!(self, Mode::Picker | Mode::Record) }

    fn tool_set(self) -> panels::ToolSet {
        match self {
            Mode::Editor => panels::ToolSet::Editor,
            Mode::Video => panels::ToolSet::Video,
            Mode::Picker | Mode::Record | Mode::ColorPick => panels::ToolSet::Picker,
        }
    }
}

/// Where the pointer and the selection are in their life.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// No region yet.
    Waiting,
    /// The button is down and a region is being dragged out.
    Dragging,
    /// A region is picked: panels up, tools live.
    Ready,
    /// The button is down with a tool in hand: `draft` follows the pointer
    /// and joins the ink when the button comes up.
    Inking,
    /// An edge or corner of the selection is held (`grabbed_edge`).
    Resizing,
    /// The Text tool's caret is placed; keys type into `draft`.
    Typing,
    /// Select mode: an annotation is held and follows the pointer, one
    /// undo step when the button comes up.
    Moving,
}
