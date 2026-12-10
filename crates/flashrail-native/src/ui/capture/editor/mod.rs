//! The capture screen and the annotation editor.
//!
//! One `Overlay` type covers every session that shows a frozen picture and
//! takes input on it:
//!
//! - the picker: the whole desktop frozen under a dim, where a region (or a
//!   window, a screen, all screens) is picked, and then edited in place
//!   when it can't have a window of its own;
//! - the editor window: the picked picture in a borderless window of its
//!   own, cut to shape, with the rest of the desktop live again (and the
//!   scrolling version of it for a picture taller than the screen);
//! - a video frame to annotate, with a timeline;
//! - a region to record, which is only the picker's selection;
//! - a color pick over the frozen screen, for the editor's eyedropper.
//!
//! A frame is the capture (dimmed outside the selection), the ink clipped
//! to the picture, the selection's frame and handles, the panels around
//! it, and whatever is open on top. Nothing is ever thrown away on one key:
//! with ink on the picture the first Esc only asks, and even a confirmed
//! clear goes onto the undo log as one step, so Ctrl+Z brings it all back,
//! the selection with it.
//!
//! The overlay has no loop and no window of its own: the host (the capture
//! overlay, the detached editor window) hands it each `EdEvent` through
//! `Overlay::handle_event` until the answer is anything but `Continue`,
//! calls `tick` on every wake and after every event, and takes what the
//! overlay wants done to its window (`take_asks`) and the finished frame
//! (`frame`). Drawing is on the CPU with the in-tree `painter`.
//!
//! Where things are:
//!
//! | file | what |
//! |------|------|
//! | `open` | opening each kind of session, keyboard focus |
//! | `input` | events, keys, Esc and confirmations, the pointer |
//! | `tools` | picking tools, the flyout's controls, colors, Highlight's words |
//! | `hover` | the picker's highlight, modes and dock; cursors and tips |
//! | `session` | what the host asks of an overlay, coordinates, finishing |
//! | `tall` | the scrolling editor's page and page map |
//! | `render` | drawing a frame |
//! | `geometry`, `panels`, `flyout` | layout, no window needed |
//! | `paint`, `chrome`, `dock`, `video` | drawing helpers, the timeline |
//! | `event`, `frame`, `host`, `wake`, `cursor`, `probe` | the window seam |

pub mod cursor;
pub mod event;
pub mod frame;
pub mod host;
pub mod probe;
pub mod wake;

mod chrome;
mod dock;
mod flash;
mod flyout;
mod geometry;
pub(crate) mod glass;
mod hover;
mod input;
mod moves;
mod open;
mod paint;
mod panels;
pub mod pick;
mod render;
mod session;
mod tall;
mod tools;
mod video;
#[cfg(test)]
mod previews;
#[cfg(test)]
mod goldens;

use std::rc::Rc;
use std::time::{Duration, Instant};

use flashrail_core::display_map::{DesktopGeometry, DisplayMap};
use flashrail_core::markup::{
    Annotation, Edge, History, MarkStyle, StepLook, StepPart, Stroke, Tool, Word,
};
use flashrail_core::preferences::Screenshot;
use image::{ImageBuffer, Rgba};

use self::event::Mods;
use self::frame::Frame;
use self::host::{Asks, HostAsk, HostFacts};
use self::wake::{Jobs, WakingReceiver};
#[cfg(test)]
use wake::StubJobs;

pub(crate) use geometry::crop;
/// Whether the selection shows its handles: where the box can be pulled (a
/// region still being placed, or Crop in hand in the editor window), and not
/// mid-drag of any kind, when the button is already down and they would only
/// be clutter.
fn handles_shown(locked: bool, crop_in_hand: bool, state: State, crop_dragging: bool) -> bool {
    let dragging = matches!(state, State::Dragging | State::Resizing | State::Moving) || crop_dragging;
    (!locked || crop_in_hand) && !dragging
}

/// The editor's frame, which never writes its cut-out color: for drawers
/// outside `editor/` that paint into the editor window (the page map).
pub(crate) use paint::Canvas as KeyedFrame;
pub use geometry::{chosen_for, tall_for, toast_spot};
pub use video::compose_overlay_groups;
pub(crate) use glass::{caches_bytes as sprite_cache_bytes, caches_inserts as sprite_cache_inserts,
                       empty_caches as empty_sprite_caches};

use dock::DockFrame;
use flyout::Slider;
use geometry::{CropDrag, Rect4};
use video::Clip;

/// What the tray does after the overlay handled an event.
pub enum OverlayOutcome {
    /// Nothing yet; more events to come.
    Continue,
    /// Backed out (Esc, a close with nothing to lose). Drop the overlay.
    Cancelled,
    /// The picture, finished (Enter, a right click, Save, Ctrl+S): save it
    /// to the output folder.
    Accepted(ImageBuffer<Rgba<u8>, Vec<u8>>),
    /// Save As (Ctrl+Shift+S, or Save with Shift): ask where and in which
    /// format with the overlay hidden, and bring it back with
    /// `set_hidden(false)` if the dialog is cancelled.
    SaveAs(ImageBuffer<Rgba<u8>, Vec<u8>>),
    /// Copy (Ctrl+C, Copy): put the picture on the clipboard, and close.
    Copied(ImageBuffer<Rgba<u8>, Vec<u8>>),
    /// Copy with `close_after_copy` off: the same, but the editor stays.
    CopiedOpen(ImageBuffer<Rgba<u8>, Vec<u8>>),
    /// Upload (the Upload button, never a key): send the picture to the chosen
    /// upload service and copy its link. The editor stays.
    Upload(ImageBuffer<Rgba<u8>, Vec<u8>>),
    /// Pin (Ctrl+P, Pin): float the picture in an always-on-top window,
    /// its top left at this virtual-screen point, where it was cut from.
    Pinned(PinPayload, (i32, i32)),
    /// A video session's finish: the ink and the frame it was drawn on.
    /// The overlays are composed on the `Burn` job
    /// (`compose_overlay_groups`), since each timed run may need its own
    /// ffmpeg seek and that must not stall the event loop.
    AcceptedVideo(VideoCommit),
    /// Record what was picked instead of capturing it (the Record button,
    /// or Enter in the record picker). The tray starts the recorder on it
    /// (a region clamped to the desktop first); nothing is saved.
    Record(RecordPick),
    /// The editor's eyedropper wants any color on screen, not only one in
    /// its picture: freeze the screen, open `new_for_color_pick` over it,
    /// and hand its answer back with `take_screen_color`.
    PickScreenColor,
    /// A color-pick session's answer: the color clicked.
    ColorPicked(flashrail_core::markup::Rgba),
    /// The picker let a region go: open it in its own editor window
    /// (`Overlay::new_for_editor`) and give the rest of the screen back.
    Chosen(Box<ChosenRegion>),
    /// TEXT or QR: read this picture. The picker stays frozen, saying it
    /// is reading, until the tray has the answer or Esc cancels. The flag:
    /// the switch key was held as it was let go, so a QR link does the
    /// other thing (opens instead of copying, or the reverse).
    ReadText(ImageBuffer<Rgba<u8>, Vec<u8>>, flashrail_core::read::ReadKind, bool),
    /// SCROLL: scroll this area (desktop pixels) to its end and stitch it.
    /// The frozen screen goes so the real page can move. The flag: the
    /// switch key was held, so the result does the other thing (the editor
    /// opens on copy only, or the reverse).
    Scroll((i32, i32, i32, i32), bool),
}

/// What a recording covers, as the picker hands it to the tray.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordPick {
    /// A rectangle (dragged, or a window clicked), in virtual-screen pixels.
    Region((i32, i32, i32, i32)),
    /// The whole monitor holding this virtual-screen point.
    Screen((i32, i32)),
    /// Every monitor.
    AllScreens,
}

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
/// its way to the scrolling editor (`Overlay::new_for_tall_editor`).
pub struct TallChosen {
    pub picture: ImageBuffer<Rgba<u8>, Vec<u8>>,
    pub placement: crate::ui::capture::page_map::TallPlacement,
}

/// The pinned capture's un-inked base image and its annotations translated
/// to `(0, 0)` of the cropped pin, kept only when the capture had
/// annotations so Edit brings them back live.
pub struct PinEditable {
    pub base: ImageBuffer<Rgba<u8>, Vec<u8>>,
    pub ink: Vec<Annotation>,
}

/// Everything the editor hands to a pin: the rendered picture to display,
/// plus the editable source when marks were drawn.
pub struct PinPayload {
    pub rendered: ImageBuffer<Rgba<u8>, Vec<u8>>,
    pub source: Option<Box<PinEditable>>,
}

pub use flashrail_core::record::burn::OverlayGroup;

/// What `AcceptedVideo` carries for `compose_overlay_groups`: the `Burn`
/// job's plain data.
pub type VideoCommit = flashrail_core::record::burn::BurnInk;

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
/// The editor window's own edge, drawn only where it can't be cut to shape.
const EDITOR_FRAME: u32 = 0x00_3A_3A_40;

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

/// What the held left button is dragging, besides the selection's states.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Held {
    /// A flyout slider: saved when the button comes up.
    Slider(Slider),
    /// The flyout's spectrum: the color follows, saved when it comes up.
    Spectrum,
    /// The video timeline's playhead.
    Playhead,
}

/// A slider whose thumb lifts under the pointer: a flyout slider's row, or
/// the video timeline's bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GripAt {
    Slider(Slider),
    Playhead,
}

/// Select mode (S): clicks take hold of existing ink instead of drawing.
#[derive(Debug, Default)]
struct SelectMode {
    on: bool,
    /// The annotation picked, by index. Every undo and redo drops it, since
    /// indices shift under them.
    picked: Option<usize>,
    /// The pointer when the held annotation last moved.
    last: (i32, i32),
    /// How far it has moved since it was taken, for its one undo step.
    moved: (f32, f32),
}

/// Highlight's words, read once per rectangle on a `Read` job.
#[derive(Default)]
struct Words {
    /// What was read (canvas pixels, reading order); empty when nothing was.
    found: Option<Vec<Word>>,
    /// The bitmap rectangle `found` came from.
    of: Option<Rect4>,
    /// A reading under way, and where its picture sits on the canvas.
    job: Option<(WakingReceiver<wake::WordsGot>, (i32, i32))>,
    /// When the reading under way started, for its busy words' sweep, and
    /// the sweep's frame last drawn (`busy::frame_key`).
    since: Option<Instant>,
    drawn_sweep: u32,
    /// Why the last reading failed.
    error: Option<String>,
}

/// The picker's highlight on what a click takes, its modes and its dock.
struct Hover {
    /// What a click takes before a region is dragged.
    mode: pick::PickMode,
    /// The mode this capture opened in: a reading mode is never kept for
    /// the next capture, this one is.
    opened_with: pick::PickMode,
    /// What a click would take now, in frame pixels, and its name.
    target: Option<(Rect4, String)>,
    /// The highlight glides to a new target from here, since then.
    glide_from: Rect4,
    glide_at: Instant,
    /// A press in Screen or All screens mode, waiting for its release.
    press_pending: bool,
    /// The windows on screen when it froze, frontmost first, as
    /// virtual-screen frames and titles; empty where the platform can't
    /// list them, and the highlight then shows the screen.
    windows: Vec<(Rect4, String)>,
    /// Their handles, in the same order (0 where unknown).
    handles: Vec<isize>,
    /// SCROLL: the helper that finds which part of a window scrolls, the
    /// question last put to it, and the parts found (handle, rectangle).
    probe: Option<probe::Probe>,
    asked: Option<probe::Ask>,
    scroll_parts: Vec<(isize, Rect4)>,
    /// Tab was last pressed then (its key shows down for a moment).
    tab_at: Option<Instant>,
    /// The dock's look when it was last drawn.
    dock_drawn: DockFrame,
    /// When the dock first reached the screen, which the sweep and the
    /// blink run from. Not from the opening: freezing the screen and the
    /// first frame take a good part of a second (Brandon 2026-11-19: "its
    /// practically done by the time its there").
    dock_since: Option<Instant>,
}

/// TEXT or QR handed its picture over and waits for the answer.
#[derive(Debug, Clone, Copy)]
struct Reading {
    since: Instant,
    /// The switch key was held as it was let go: QR links do the other
    /// thing, and the prompt keeps saying so.
    flip: bool,
}

/// The scrolling editor: a picture taller than the window. The page is
/// drawn whole into `doc` in page pixels and the slice `view.y` down is
/// shown; the pointer is in page pixels too.
struct TallPage {
    view: crate::ui::capture::page_map::View,
    doc: Vec<u32>,
    /// The page map: the page drawn small, on this side of the picture.
    /// Empty, and the map hidden, until the first `Thumb` job lands.
    thumb: ImageBuffer<Rgba<u8>, Vec<u8>>,
    /// The `Thumb` job drawing the next one.
    thumb_rx: Option<WakingReceiver<Result<ImageBuffer<Rgba<u8>, Vec<u8>>, String>>>,
    map_left: bool,
    /// A press on the map is being dragged, and the pointer is over it.
    dragging: bool,
    hovered: bool,
    /// The ink when the map was last drawn (`tall::ink_signature`).
    ink_sig: u64,
}

pub struct Overlay {
    /// What the overlay reads of its window, kept current by the events.
    host: HostFacts,
    /// What it wants done to its window, for the host to take.
    asks: Asks,
    /// The lanes its jobs run on; none where there are none.
    jobs: Option<Rc<dyn Jobs>>,
    /// The size it was opened at, asked for again right after it opens and
    /// on every scale change: Windows stretches a window that lands on a
    /// screen of another scale (probe 2026-11-29), and the picture must stay
    /// 1:1 with the canvas around it. Never a `Resized` payload, which
    /// arrives stale.
    keep_size: (u32, u32),
    /// The chrome's scale in a window of its own (the editor window, a
    /// video): its screen's, from its placement and each scale change. The
    /// full-desktop sessions take the scale of the screen being worked on
    /// instead (`ui`).
    window_ui: f32,
    /// The scale the editor window's room for its chrome was kept for (its
    /// placement's). The window keeps its pixel size when dragged to another
    /// screen, so its chrome never takes a bigger scale than this: on a
    /// denser screen it stays whole, a little small, rather than spilling
    /// past the window. Unbounded for every other session.
    room_scale: f32,
    /// Each monitor of the frozen desktop (virtual-screen pixels) with its
    /// own display scale from the system, read once at open: what the chrome
    /// over the desktop takes (`ui`). Not the capture's `DisplayMap`, whose
    /// scales are the bitmap's size over the monitor's, 1 on Windows, where
    /// both are device pixels (Brandon 2026-11-29 live: the overlay's menus
    /// stayed at 100 %).
    screen_scales: Vec<session::ScreenScale>,
    /// The chrome scale the log last noted.
    ui_noted: f32,
    /// It is closing because "Close without saving your marks?" was
    /// answered yes.
    closed_by_discard: bool,
    /// The frame drawn, for the host to show.
    frame: Frame,
    mode: Mode,
    /// The frozen picture: the desktop capture, the editor's canvas with
    /// the picture on it, or the video frame. In captured-bitmap pixels,
    /// which are device pixels like the pointer and the window size, so
    /// nothing inside the overlay converts.
    shot: ImageBuffer<Rgba<u8>, Vec<u8>>,
    /// Logical to device pixels for `shot`: what lifts a rectangle back to
    /// the desktop (a pin, a recording), and how big a device pixel is, so
    /// handles stay the same size on a high-DPI screen. A 1x identity until
    /// the tray hands over the real one.
    display: DisplayMap,
    /// Where the stitched capture sits on the virtual desktop and which
    /// monitors made it. Video and editor sessions carry a monitor-less
    /// geometry, which keeps every mapping an identity.
    desktop: DesktopGeometry,
    /// The virtual-screen point under framebuffer (0, 0): the desktop's
    /// origin when the window landed where it was asked to, read back from
    /// the window before every frame (`sync_frame_origin`).
    frame_origin: (i32, i32),
    /// A window manager placed the overlay off the desktop's origin, and
    /// the log has said so once.
    origin_noted: bool,
    state: State,
    /// The pointer, in page pixels (window pixels except in the scrolling
    /// editor), and in window pixels.
    pointer: (i32, i32),
    pointer_win: (i32, i32),
    /// Where the region drag started.
    anchor: (i32, i32),
    /// `(x, y, w, h)` in frame pixels, never negative.
    selection: Option<Rect4>,
    /// The editor window's whole picture, fixed at open; the selection is
    /// the crop inside it.
    picture: Option<Rect4>,
    crop_drag: Option<CropDrag>,
    /// The selection's edge being dragged while `Resizing`.
    grabbed_edge: Edge,
    /// The selection when the ink was last cleared off it; undoing the
    /// clear puts it back, so a stray Esc costs nothing.
    cleared_selection: Option<Rect4>,

    tool: Tool,
    /// Whether `tool` is in hand. The editor window opens with none, when a
    /// drag on the picture moves the window; picking a tool takes it up,
    /// picking it again or Esc puts it down. Everywhere else one is always
    /// in hand.
    armed: bool,
    stroke: Stroke,
    ink: Vec<Annotation>,
    /// Undo and redo over `ink`, as edits, so moving and deleting are
    /// undoable too; anything new clears the redo side.
    history: History,
    /// The annotation being drawn or typed.
    draft: Option<Annotation>,
    /// An input method's composition, drawn after the caret but never in
    /// the text: only its commit is.
    preedit: String,
    /// The next Step number. Back to 1 when the region is cleared.
    next_step: u32,
    /// The palette the flyout shows (`Palettes::ALL`), kept apart from the
    /// stroke so leafing through palettes changes no color until a swatch
    /// is picked.
    palette: usize,
    /// Text's own size and Pixelate's block size.
    text_px: f32,
    block_px: u32,
    /// The next step marker's look, and which part of it the colors paint.
    step_look: StepLook,
    step_part: StepPart,
    /// The look the next highlight takes, and the word a highlight drag
    /// began on.
    mark_style: MarkStyle,
    mark_from: Option<usize>,
    /// Where in the spectrum the color was last taken (0 to 1 each way),
    /// for its marker while the tool still has that color.
    spectrum_at: Option<(f32, f32)>,
    words: Words,
    select: SelectMode,

    /// The tool whose flyout is out, and since when (for the slide).
    flyout: Option<Tool>,
    flyout_since: Instant,
    held: Option<Held>,
    /// The slider under the pointer as last drawn, so a move onto or off it
    /// redraws.
    grip_hot: Option<GripAt>,
    /// A freehand stroke's place in the mouse's own history, for the
    /// points between the moves the window hears.
    moves: moves::Moves,
    /// The eyedropper is armed: the next click takes the color under it.
    eyedropper: bool,
    /// It was armed in the editor window, which wants the whole screen to
    /// pick from: the press answers `PickScreenColor`.
    wants_screen_pick: bool,

    /// Key events carry no modifiers; `ModifiersChanged` keeps this.
    mods: Mods,

    /// The session's copy of the settings. The host gets what changed as a
    /// base and a next (`take_patch`); the editor never writes the file
    /// itself.
    settings: Screenshot,
    /// `settings` as last handed over or adopted: changes are relative to it.
    settings_base: Screenshot,
    /// `settings` as of the last save point that changed it, until the host
    /// takes it (`take_patch`).
    unsent: Option<Screenshot>,

    /// The hovered button's tip and where it goes. It shows once the pointer
    /// has rested `TIP_DELAY` (see `refresh_tip`).
    tip: Option<(&'static str, i32, i32)>,
    /// When the pointer arrived at what `tip` names.
    tip_since: Instant,
    /// When a tip that was showing went away: a new one within `TIP_WARM`
    /// of it shows at once, so moving along the column reads tip by tip.
    tip_warm: Option<Instant>,
    /// The panel button under the pointer, and since when (it eases lit).
    hot: Option<(panels::PanelHot, Instant)>,
    /// The button the pointer just left, when, and how lit it was then
    /// (it eases back to rest).
    cooling: Option<(panels::PanelHot, Instant, f32)>,
    /// An Esc confirmation on screen: the next Esc goes through with it.
    confirm: bool,
    opened_at: Instant,
    /// Since when the capture type bar has shown (the flash runs once from its
    /// first frame on screen).
    bar_since: Option<Instant>,
    /// What the timed parts of the chrome showed in the last frame; the
    /// tray's tick redraws when `timed_look` says otherwise.
    timed_drawn: hover::TimedLook,
    /// The most recent tool that draws in a color: what the ink slot shows
    /// and picks up.
    ink_tool: Tool,
    /// When a running animation's next frame is due (the loop wakes for
    /// it), while one runs.
    anim_due: Option<Instant>,
    /// When the last frame began, and the screen's time between frames:
    /// frames a held button brings come no closer together than that.
    frame_at: Option<Instant>,
    frame_gap: Duration,
    /// A frame a held button asked for too soon after the last, put off
    /// to this time.
    frame_owed: Option<Instant>,
    /// When the tall editor's page last scrolled under a drag held at its
    /// edge, while one is held there.
    edge_at: Option<Instant>,

    hover: Hover,
    reading: Option<Reading>,
    /// The reading look's frame last drawn (`read_frame`).
    read_drawn: Option<u32>,
    /// The rectangle the picker last took (virtual-screen pixels), for
    /// "Capture last region".
    last_pick: Option<Rect4>,
    /// An answer reached outside an event (`outside_esc`), handed back by
    /// the next `handle_event` so the tray closes it the usual way.
    queued: Option<OverlayOutcome>,
    /// Its picture is on the way to the clipboard and the window closes
    /// once it is there; until then it takes no input.
    copying: bool,
    /// A release in the picker that copies and closes (After a capture is
    /// Copy only, or the editor's switch flips Edit into it): from then on
    /// the window shows only the frozen screen, undimmed, so the tools and
    /// the selection are never seen while the copy finishes behind it.
    plain: bool,
    /// The capture's hold key was down when the hotkey fired, so this
    /// capture does the opposite of the After-a-capture setting.
    pub hold_at_press: bool,

    clip: Option<Clip>,
    page: Option<TallPage>,

    /// The capture dimmed outside the selection, kept between frames; a
    /// drag rewrites only the strips the selection crossed.
    backdrop: crate::ui::capture::backdrop::Backdrop,
    /// The shape last cut for the editor window, so it is cut again only
    /// when what surrounds the picture changes.
    cut: Vec<crate::ui::capture::pixels::Rect>,
    /// The window is on screen. Windows starts every overlay cloaked until
    /// its first frame.
    shown: bool,
    /// `FLASHRAIL_FRAME_LOG=1`: each frame's times (backdrop, chrome, total
    /// in ms), said at close.
    frame_times: Option<Vec<(f32, f32, f32)>>,
}

impl Drop for Overlay {
    fn drop(&mut self) {
        if let Some(times) = self.frame_times.take() { say_frame_times(&times); }
    }
}

/// The environment variable that turns the frame log on.
const FRAME_LOG_ENV: &str = "FLASHRAIL_FRAME_LOG";

/// Say one session's frame times: a summary line, then `backdrop chrome
/// total` in ms per frame.
fn say_frame_times(times: &[(f32, f32, f32)]) {
    if times.is_empty() { return; }
    let mut totals: Vec<f32> = times.iter().map(|t| t.2).collect();
    totals.sort_by(f32::total_cmp);
    let at = |share: f32| totals[((totals.len() - 1) as f32 * share).round() as usize];
    flashrail_core::detail!("session frames={} total_ms p50={:.2} p95={:.2} max={:.2}", times.len(), at(0.5), at(0.95), at(1.0));
    for (backdrop, chrome, total) in times {
        flashrail_core::detail!("{backdrop:.2} {chrome:.2} {total:.2}");
    }
}

impl Overlay {
    /// Ask for a frame.
    fn repaint(&self) { self.asks.push(HostAsk::Redraw); }

    /// Ask the host to do `ask` to the window.
    fn ask(&self, ask: HostAsk) { self.asks.push(ask); }

    /// The column this session shows.
    fn tool_set(&self) -> panels::ToolSet { self.mode.tool_set() }

    /// The frozen desktop of an ordinary capture: the one session that
    /// hands its region on to an editor window.
    fn is_picker(&self) -> bool { self.mode == Mode::Picker }

    fn is_editor(&self) -> bool { self.mode == Mode::Editor }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The code part of a source file: its tests module cut off. Not the
    /// first `#[cfg(test)]`, which can be a test-only item near the top
    /// (`use wake::StubJobs;` here) and would hide the rest of the file.
    fn code_of(path: &std::path::Path) -> String {
        let text = std::fs::read_to_string(path).unwrap().replace("\r\n", "\n");
        let end = text.rfind("#[cfg(test)]\nmod tests").unwrap_or(text.len());
        text[..end].to_owned()
    }

    #[test]
    fn handles_show_where_the_box_can_be_pulled_and_never_mid_drag() {
        assert!(handles_shown(false, false, State::Ready, false), "a region still being placed");
        assert!(!handles_shown(true, false, State::Ready, false), "a locked picture");
        assert!(handles_shown(true, true, State::Ready, false), "Crop in hand");
        for s in [State::Dragging, State::Resizing, State::Moving] {
            assert!(!handles_shown(false, false, s, false), "{s:?}");
        }
        assert!(!handles_shown(true, true, State::Ready, true), "a crop being dragged");
    }

    #[test]
    fn the_source_scan_sees_past_an_early_test_only_item() {
        let here = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/ui/capture/editor/mod.rs");
        let code = code_of(&here);
        assert!(code.contains("#[cfg(test)]\nuse wake::StubJobs;"), "the early test-only item");
        assert!(code.contains("pub struct Overlay"), "and everything after it");
        assert!(!code.contains("fn the_source_scan_sees_past_an_early_test_only_item"), "tests cut off");
    }

    /// The editor draws only in `Look::EDITOR`: nothing under `editor/`
    /// reads the global look, so a screenshot's chrome looks the same
    /// whatever Settings say. And raw frame words are written only by the
    /// painter's own surface.
    #[test]
    fn the_editor_never_reads_the_global_look_and_frames_are_written_through_their_guards() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut hits = Vec::new();
        for e in std::fs::read_dir(src.join("ui/capture/editor")).unwrap().flatten() {
            let p = e.path();
            if p.file_name().is_some_and(|n| n == "previews.rs") { continue; }
            let code = code_of(&p);
            for banned in ["look::current"] {
                if code.contains(banned) { hits.push(format!("{} uses {banned}", p.display())); }
            }
        }
        fn walk(dir: &std::path::Path, hits: &mut Vec<String>) {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() { walk(&p, hits); continue; }
                let own = ["painter/mod.rs", "painter\\mod.rs", "capture/pixels.rs", "capture\\pixels.rs"];
                if p.extension().is_none_or(|x| x != "rs") || own.iter().any(|f| p.ends_with(f)) { continue; }
                if code_of(&p).contains(".buf[") { hits.push(format!("{} writes .buf[", p.display())); }
            }
        }
        walk(&src, &mut hits);
        assert!(hits.is_empty(), "{hits:#?}");
    }

    /// One serialized global flip: the chrome drawn under two very different
    /// Settings looks is the same pixels.
    #[test]
    fn the_chrome_is_the_same_whatever_look_settings_chooses() {
        use crate::ui::capture::backdrop::look::{self, Background, Look, Scheme};
        let _held = look::test_lock();
        let draw = || {
            let (w, h) = (900usize, 700usize);
            let mut px = vec![0x00_30_40_50u32; w * h];
            let mut c = paint::Canvas::new(&mut px, w, h);
            let (screen, sel) = ((0, 0, 900, 700), (200, 120, 420, 380));
            let look = chrome::ColumnLook { active: Some(Tool::Arrow), moving: false, ink: chrome::InkSlot { color: 0xFF3B5C, live: true }, can_undo: true, can_redo: false, shadow: true };
            chrome::draw_tool_panel(&mut c, &panels::EDITOR_SLOTS, screen, sel, look, |i| if i == 2 { 1.0 } else { 0.0 });
            chrome::draw_action_panel(&mut c, screen, sel, &panels::LOCKED_ACTIONS, true, |_| 0.0);
            chrome::draw_tooltip(&mut c, screen, "Rectangle [R]", 660, 300, true);
            chrome::draw_selection_frame(&mut c, (200, 120, 620, 500), true, true);
            chrome::draw_dimension_chip(&mut c, screen, sel, 420, 380, true);
            px
        };
        look::apply(Look { scheme: Scheme::Pink, background: Background::Black });
        let pink_black = draw();
        look::apply(Look::EDITOR);
        let default = draw();
        assert!(pink_black == default, "the editor's chrome followed the global look");
    }

    #[test]
    fn the_cut_out_color_is_what_the_backdrop_makes_of_the_canvas() {
        let px = EDITOR_CANVAS;
        let shot = crate::ui::capture::backdrop::Shot { rgba: &px, width: 1, height: 1, offset: (0, 0) };
        let mut backdrop = crate::ui::capture::backdrop::Backdrop::default();
        assert_eq!(backdrop.frame(1, 1, &shot, None), &[EDITOR_CLEAR]);
    }

    #[test]
    fn sessions_know_what_they_lock_and_show() {
        use panels::ToolSet;
        assert!(Mode::Editor.locked() && Mode::Video.locked() && !Mode::Picker.locked());
        assert!(Mode::Picker.hovers() && Mode::Record.hovers());
        assert!(!Mode::ColorPick.hovers() && !Mode::Editor.hovers() && !Mode::Video.hovers());
        assert_eq!(Mode::Record.tool_set(), ToolSet::Picker);
        assert_eq!(Mode::Video.tool_set(), ToolSet::Video);
        assert_eq!(Mode::Editor.tool_set(), ToolSet::Editor);
    }

    mod headless {
        use super::super::event::{EdButton, EdEvent, EdIme, EdKey, Mods, NamedKey};
        use super::super::geometry::{CropDrag, CropGrab};
        use super::super::panels::tool_panel_origin;
        use super::super::wake::{Waker, WordsGot};
        use super::super::*;
        use flashrail_core::markup::AnnotationKind;
        use flashrail_core::read::WordBox;

        fn character(c: &str) -> EdEvent {
            EdEvent::Key { key: EdKey::Character(c.into()), text: Some(c.into()), pressed: true }
        }

        fn named(key: NamedKey) -> EdEvent {
            EdEvent::Key { key: EdKey::Named(key), text: None, pressed: true }
        }

        fn tool_key(tool: Tool) -> EdEvent { character(&tool.shortcut().to_string()) }

        fn at(x: i32, y: i32) -> EdEvent { EdEvent::CursorMoved(x, y) }

        fn down() -> EdEvent { EdEvent::Mouse { button: EdButton::Left, pressed: true } }

        fn up() -> EdEvent { EdEvent::Mouse { button: EdButton::Left, pressed: false } }

        fn editor(settings: Screenshot) -> (Overlay, Rc<StubJobs>) {
            let stub = Rc::new(StubJobs::new(Waker::none()));
            let jobs: Rc<dyn Jobs> = stub.clone();
            let picture = ImageBuffer::from_pixel(400, 300, Rgba([200, 120, 40, 255]));
            let placement = EditorPlacement { pos: (100, 80), size: (900, 700), picture_at: (250, 200), scale: 1.0 };
            let host = HostFacts::headless((100, 80), (900, 700));
            let me = Overlay::new_for_editor(host, Some(jobs), ChosenRegion { picture, placement }, settings);
            (me, stub)
        }

        fn without_confirmation() -> Screenshot {
            let mut s = Screenshot::default();
            s.capture.confirm_on_close = false;
            s
        }

        fn picker() -> Overlay {
            let (w, h) = (640u32, 480u32);
            let shot = ImageBuffer::from_fn(w, h, |x, y| Rgba([(x % 251) as u8, (y % 241) as u8, ((x + y) % 239) as u8, 255]));
            Overlay::new(HostFacts::headless((0, 0), (w, h)), None, DesktopGeometry::bitmap(w, h), shot, None, Screenshot::default())
        }

        fn draw_stroke(me: &mut Overlay) {
            me.handle_event(tool_key(Tool::Pen));
            me.handle_event(at(400, 300));
            me.handle_event(down());
            me.handle_event(at(430, 320));
            me.handle_event(at(470, 330));
            me.handle_event(up());
        }

        fn fingerprint(px: &[u32]) -> u64 {
            px.iter().flat_map(|p| p.to_le_bytes()).fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
        }

        const DRAG_FRAME: u64 = 14899192229224614703;

        #[test]
        fn dragging_a_region_selects_it_and_draws_the_same_frame_every_time() {
            let drag = || {
                let mut me = picker();
                me.handle_event(EdEvent::Redraw);
                let before = fingerprint(me.frame().pixels());
                me.handle_event(at(100, 100));
                me.handle_event(down());
                me.handle_event(at(300, 250));
                me.handle_event(EdEvent::Redraw);
                assert_eq!(me.state, State::Dragging);
                assert_eq!(me.selection, Some((100, 100, 200, 150)));
                assert_eq!(me.frame().size(), (640, 480));
                (before, fingerprint(me.frame().pixels()))
            };
            let (before, dragged) = drag();
            assert_ne!(before, dragged, "the drag changes the frame");
            assert_eq!(drag(), (before, dragged), "the same drag draws the same bytes");
            assert_eq!(dragged, DRAG_FRAME, "the dragged frame's fingerprint");
        }

        #[test]
        fn an_editor_asks_for_its_window_once_and_for_its_cut_only_when_it_changes() {
            let (mut me, _) = editor(Screenshot::default());
            let opening = me.take_asks();
            assert_eq!(opening.iter().filter(|a| **a == HostAsk::FirstFrame).count(), 1);
            assert_eq!(opening.iter().filter(|a| matches!(a, HostAsk::Region(_))).count(), 1);
            for ask in [HostAsk::MoveTo(100, 80), HostAsk::KeepSize(900, 700), HostAsk::StripFrame, HostAsk::SkipTaskbar(false)] {
                assert!(opening.contains(&ask), "{ask:?} in {opening:?}");
            }
            me.handle_event(EdEvent::Redraw);
            let same = me.take_asks();
            assert!(!same.iter().any(|a| matches!(a, HostAsk::Region(_)) || *a == HostAsk::FirstFrame), "{same:?}");
            me.handle_event(character("s"));
            me.handle_event(EdEvent::Redraw);
            let changed = me.take_asks();
            assert_eq!(changed.iter().filter(|a| matches!(a, HostAsk::Region(_))).count(), 1, "{changed:?}");
            me.handle_event(EdEvent::Redraw);
            let settled = me.take_asks();
            assert!(!settled.iter().any(|a| matches!(a, HostAsk::Region(_))), "{settled:?}");
        }

        #[test]
        fn picking_a_tool_and_drawing_a_stroke_adds_one_piece_of_ink() {
            let (mut me, _) = editor(Screenshot::default());
            draw_stroke(&mut me);
            assert_eq!(me.tool, Tool::Pen);
            assert_eq!(me.ink.len(), 1);
            assert_eq!(me.state, State::Ready);
            assert!(me.history.can_undo());
            me.handle_event(EdEvent::ModifiersChanged(Mods { control: true, ..Mods::default() }));
            me.handle_event(character("z"));
            assert!(me.ink.is_empty(), "Ctrl+Z takes the stroke back");
        }

        #[test]
        fn typed_text_takes_a_composition_then_its_commit() {
            let (mut me, _) = editor(Screenshot::default());
            me.handle_event(tool_key(Tool::Text));
            me.handle_event(at(400, 300));
            me.handle_event(down());
            me.handle_event(up());
            assert_eq!(me.state, State::Typing);
            assert!(me.take_asks().contains(&HostAsk::ImeAllowed(true)));
            me.handle_event(character("a"));
            me.handle_event(EdEvent::Ime(EdIme::Preedit("ni".into())));
            assert_eq!(me.preedit, "ni");
            me.handle_event(EdEvent::Ime(EdIme::Commit("\u{4f60}\u{597d}".into())));
            assert!(me.preedit.is_empty());
            me.handle_event(named(NamedKey::Enter));
            assert_eq!(me.state, State::Ready);
            assert!(me.take_asks().contains(&HostAsk::ImeAllowed(false)));
            let [a] = me.ink.as_slice() else { panic!("one text, got {}", me.ink.len()) };
            assert!(matches!(&a.kind, AnnotationKind::Text { text, .. } if text == "a\u{4f60}\u{597d}"));
        }

        #[test]
        fn escape_steps_back_through_what_is_in_hand_one_thing_at_a_time() {
            let (mut me, _) = editor(without_confirmation());
            let esc = |me: &mut Overlay| me.handle_event(named(NamedKey::Escape));

            me.eyedropper = true;
            assert!(matches!(esc(&mut me), OverlayOutcome::Continue));
            assert!(!me.eyedropper, "1: the eyedropper goes down first");

            let whole = me.selection.unwrap();
            me.crop_drag = Some(CropDrag { before: whole, grab: CropGrab::New((300, 250)) });
            me.selection = Some((300, 250, 20, 20));
            assert!(matches!(esc(&mut me), OverlayOutcome::Continue));
            assert!(me.crop_drag.is_none() && me.selection == Some(whole), "2: a crop being dragged goes back");

            me.handle_event(tool_key(Tool::Pen));
            me.handle_event(at(400, 300));
            me.handle_event(down());
            me.handle_event(at(430, 320));
            assert_eq!(me.state, State::Inking);
            assert!(matches!(esc(&mut me), OverlayOutcome::Continue));
            assert!(me.state == State::Ready && me.draft.is_none() && me.ink.is_empty(), "3: a stroke being drawn is dropped");
            me.handle_event(up());

            me.handle_event(at(400, 300));
            me.handle_event(down());
            me.handle_event(at(430, 320));
            me.handle_event(at(470, 330));
            me.handle_event(up());
            assert_eq!(me.ink.len(), 1);
            me.state = State::Moving;
            me.select.picked = Some(0);
            me.select.moved = (0.0, 0.0);
            assert!(matches!(esc(&mut me), OverlayOutcome::Continue));
            assert!(me.state == State::Ready && me.select.picked.is_none() && me.ink.len() == 1, "4: a held mark is put back");

            me.handle_event(character("s"));
            assert!(me.select.on);
            assert!(matches!(esc(&mut me), OverlayOutcome::Continue));
            assert!(!me.select.on, "5: select mode ends");

            assert!(matches!(esc(&mut me), OverlayOutcome::Cancelled), "6: with marks and no confirmation, they are discarded");
            assert!(me.closed_by_discard());

            let (mut empty, _) = editor(without_confirmation());
            assert!(matches!(empty.handle_event(named(NamedKey::Escape)), OverlayOutcome::Cancelled), "7: nothing to lose closes at once");
            assert!(!empty.closed_by_discard());
        }

        #[test]
        fn escape_with_marks_asks_first_when_confirmation_is_on() {
            let mut s = Screenshot::default();
            s.capture.confirm_on_close = true;
            let (mut me, _) = editor(s);
            draw_stroke(&mut me);
            assert!(matches!(me.handle_event(named(NamedKey::Escape)), OverlayOutcome::Continue));
            assert!(me.confirm);
            assert!(matches!(me.handle_event(named(NamedKey::Escape)), OverlayOutcome::Cancelled));
            assert!(me.closed_by_discard());
        }

        #[test]
        fn copy_answers_with_the_picture() {
            let mut s = Screenshot::default();
            s.capture.close_after_copy = true;
            let (mut me, _) = editor(s);
            me.handle_event(EdEvent::ModifiersChanged(Mods { control: true, ..Mods::default() }));
            match me.handle_event(character("c")) {
                OverlayOutcome::Copied(img) => assert_eq!(img.dimensions(), (400, 300)),
                _ => panic!("Ctrl+C copies and closes"),
            }
        }

        #[test]
        fn a_tip_comes_up_from_the_clock_alone() {
            let (mut me, _) = editor(Screenshot::default());
            let (sel, bounds) = me.panel_space().unwrap();
            let (ox, oy) = tool_panel_origin(me.tool_set().slots(), bounds, sel);
            let found = (4..400).step_by(4).any(|dy| {
                me.handle_event(at(ox + 16, oy + dy));
                me.tip.is_some()
            });
            assert!(found, "a tool button names itself once the pointer is on it");
            me.handle_event(EdEvent::Redraw);
            me.take_asks();
            assert!(me.next_frame_change(Instant::now()).is_some(), "the loop is told when the tip comes up");
            me.tip_since = me.tip_since.checked_sub(hover::TIP_DELAY).unwrap();
            me.tick();
            assert!(me.take_asks().contains(&HostAsk::Redraw), "the tip's frame is asked for with no event");
        }

        #[test]
        fn a_word_read_answer_is_seen_by_the_next_tick_with_no_pointer_move() {
            let (mut me, stub) = editor(Screenshot::default());
            me.handle_event(tool_key(Tool::Highlight));
            me.tick();
            assert_eq!(stub.words.borrow().len(), 1, "the reading was started");
            assert!(me.words.found.is_none());
            let word = WordBox { text: "hi".into(), rect: (10.0, 20.0, 30.0, 12.0), line: 0 };
            let answer: WordsGot = Ok(vec![word]);
            stub.words.borrow()[0].send(answer).unwrap();
            me.take_asks();
            me.tick();
            let found = me.words.found.as_ref().expect("the words are in");
            assert_eq!(found.len(), 1);
            assert_eq!((found[0].rect.x, found[0].rect.y), (260.0, 220.0), "placed on the canvas");
            assert!(me.take_asks().contains(&HostAsk::Redraw));
        }

        #[test]
        fn an_idle_editor_wakes_nothing() {
            let (me, _) = editor(Screenshot::default());
            assert!(me.next_frame_change(Instant::now()).is_none());
        }

        #[test]
        fn esc_heard_outside_a_picker_is_answered_on_the_next_event() {
            let mut me = picker();
            me.outside_esc();
            assert!(matches!(me.handle_event(EdEvent::Redraw), OverlayOutcome::Cancelled));
        }

        #[test]
        fn settings_changed_at_a_save_point_go_out_as_one_patch() {
            let (mut me, _) = editor(Screenshot::default());
            assert!(me.take_patch().is_none());
            me.handle_event(tool_key(Tool::Rectangle));
            me.handle_event(tool_key(Tool::Ellipse));
            let (base, next) = me.take_patch().expect("the tool is remembered");
            assert_ne!(base.capture.last_tool, next.capture.last_tool);
            assert!(me.take_patch().is_none(), "taken once");
        }
    }
}
