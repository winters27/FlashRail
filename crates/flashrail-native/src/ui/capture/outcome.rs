//! What an editor window's answer leads to: the picture's way out (saved, copied, pinned, read,
//! scrolled, recorded) and the closing of the window, as a list of [`Command`]s in the order they
//! must run. The host that owns the windows and the core's lanes runs each command; nothing here
//! touches a window, a lane or the clipboard.
//!
//! The order of one answer: the eyedropper or Save As, the copy toast's spot, the editor's own
//! setting changes, the remembered region, the closing of the window, then the picture's way out.
//! Recording starts last of all, once the window is gone, so its first frames do not show the
//! dimmed picker.

use std::path::PathBuf;

use flashrail_core::commands::system::{EditorHeld, Purpose, Region};
use flashrail_core::display_map::MonitorRect;
use flashrail_core::file_name::NameFacts;
use flashrail_core::preferences::CaptureSettings;
use flashrail_core::read::ReadKind;
use flashrail_core::record::contract::record_rect_from_selection;
use flashrail_core::record::RecordArea;
use flashrail_core::windows_list::OnScreenWindow;
use image::RgbaImage;

use super::editor::{
    ChosenRegion, Overlay, OverlayOutcome, PinPayload, RecordPick, TallChosen, VideoCommit,
};

type Rect4 = (i32, i32, i32, i32);

/// What a recording needs of a picked region, per side, in pixels.
const MIN_RECORD_SIDE: i32 = 16;

/// Said when a picked region is too small to record.
pub const RECORD_TOO_SMALL: &str = "Pick a larger area. A recording needs at least 16x16 pixels.";

/// Said when a region was picked on a desktop that is no longer known.
pub const RECORD_DESKTOP_UNKNOWN: &str =
    "The screen the region was picked on is no longer known.";

/// Said when the monitor a recording pick named is no longer there.
pub const RECORD_SCREEN_UNKNOWN: &str = "The screen that was picked is no longer known.";

/// Outcomes that hand a finished picture out of an in-place capture. The selection they came
/// from is then the region "Capture last region" takes again.
pub fn hands_out_picture(out: &OverlayOutcome) -> bool {
    matches!(
        out,
        OverlayOutcome::Copied(_)
            | OverlayOutcome::CopiedOpen(_)
            | OverlayOutcome::Accepted(_)
            | OverlayOutcome::SaveAs(_)
            | OverlayOutcome::Pinned(..)
    )
}

/// Outcomes after which the capture window or editor closes. Save As closes it too, but only
/// once the file is written.
pub fn closes_editor(out: &OverlayOutcome) -> bool {
    matches!(
        out,
        OverlayOutcome::Cancelled
            | OverlayOutcome::Accepted(_)
            | OverlayOutcome::AcceptedVideo(_)
            | OverlayOutcome::Copied(_)
            | OverlayOutcome::Pinned(..)
            | OverlayOutcome::Record(_)
            | OverlayOutcome::Chosen(_)
            | OverlayOutcome::Scroll(..)
    )
}

/// The app and window title a region's file name is built from: the frontmost window holding
/// the region's middle, or two empty strings over the bare desktop. A region more than half
/// again the window's area spans more than that one app, so it names none.
pub fn facts_at(windows: &[OnScreenWindow], region: Rect4) -> (String, String) {
    let (w, h) = (i64::from(region.2), i64::from(region.3));
    let middle = (region.0 + region.2 / 2, region.1 + region.3 / 2);
    let under = windows.iter().find(|win| {
        let (x, y, ww, wh) = win.rect;
        middle.0 >= x && middle.0 < x + ww && middle.1 >= y && middle.1 < y + wh
    });
    match under {
        Some(win) if w * h * 2 <= i64::from(win.rect.2) * i64::from(win.rect.3) * 3 => {
            (win.app.clone(), win.title.clone())
        }
        _ => (String::new(), String::new()),
    }
}

/// `base` named for the app and window title in `app_and_title`.
pub fn name_facts(mut base: NameFacts, app_and_title: &(String, String)) -> NameFacts {
    base.app = app_and_title.0.clone();
    base.title = app_and_title.1.clone();
    base
}

/// What the window being answered can say about itself.
pub trait Seat {
    /// The rectangle the picker is holding, if it is one.
    fn picker_rect(&self) -> Option<Rect4>;
    /// The rectangle the last event picked, once.
    fn take_picked_rect(&mut self) -> Option<Rect4>;
    /// Where a toast `size` big goes for a copy: under the picture when the window closes, above
    /// it (clear of the action bar) when `editor_stays`.
    fn toast_spot(&self, size: (u32, u32), editor_stays: bool) -> Option<(i32, i32)>;
    /// The window closed through its question's yes.
    fn closed_by_discard(&self) -> bool;
}

impl Seat for Overlay {
    fn picker_rect(&self) -> Option<Rect4> {
        Overlay::picker_rect(self)
    }

    fn take_picked_rect(&mut self) -> Option<Rect4> {
        Overlay::take_picked_rect(self)
    }

    fn toast_spot(&self, size: (u32, u32), editor_stays: bool) -> Option<(i32, i32)> {
        if editor_stays {
            self.notice_spot_open(size)
        } else {
            self.notice_spot(size)
        }
    }

    fn closed_by_discard(&self) -> bool {
        Overlay::closed_by_discard(self)
    }
}

/// What a copy's "Copied" notice needs placed: the size it will have for this picture.
pub trait Toasts {
    /// Where the notice for a copy of `image` goes, by `spot_for` (a spot for a device size).
    fn placed(
        &self,
        image: &RgbaImage,
        spot_for: &dyn Fn((u32, u32)) -> Option<(i32, i32)>,
    ) -> Option<(i32, i32)>;
}

/// One step the host runs, in the order given.
pub enum Command {
    /// The editor's eyedropper: freeze the whole screen again and open a color pick over it. When
    /// it cannot open, the editor is told the pick is off.
    OpenColorPick,
    /// Ask where and in which format to save, with the editor hidden.
    SaveAs(RgbaImage),
    /// Save the editor's own tool, knob and mode changes.
    SaveEditorPatch,
    /// Keep `region` for "Capture last region" and show that it exists.
    RememberRegion(Rect4),
    /// The window and everything that ended with it. `by_discard`: the editor closed through its
    /// question's yes, which lets a restart waiting on it go ahead.
    CloseEditor { by_discard: bool },
    /// Read this picture for text or a QR code; the flag: the switch key was held.
    StartRead(RgbaImage, ReadKind, bool),
    /// Scroll this area (desktop pixels) and stitch it; the flag: the switch key was held.
    StartScroll(Rect4, bool),
    /// Open the picked region in its own editor window, on the clipboard first when `copy_first`.
    /// `held` is the core's `editor_open` flag, handed on to whoever opens the window.
    OpenChosen {
        chosen: Box<ChosenRegion>,
        copy_first: bool,
        held: Option<EditorHeld>,
    },
    /// Burn the ink into `video` as a new annotated clip.
    BurnAnnotations { video: PathBuf, commit: VideoCommit },
    /// The finished picture replaces the raw one copied when the region was picked.
    CopyFinal(RgbaImage),
    /// Write the finished picture to its folder.
    SaveFinal(RgbaImage),
    /// Show that the picture is being copied (the window takes no input) and keep it among the
    /// recent pictures.
    MarkCopying,
    /// Copy, then close the window; the toast goes at `spot`.
    CopyThenClose {
        image: RgbaImage,
        spot: Option<(i32, i32)>,
    },
    /// Copy and keep the window; the toast goes at `spot`.
    CopyKeepOpen {
        image: RgbaImage,
        spot: Option<(i32, i32)>,
    },
    /// Send the finished picture to the chosen upload service and copy its link; the window
    /// stays, and one upload runs at a time.
    Upload(RgbaImage),
    /// Float the picture in an always-on-top window at this virtual-screen point.
    Pin(PinPayload, (i32, i32)),
    /// Start recording what was picked.
    Record(RecordPick),
}

/// How the settings route this answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Args {
    /// A region capture is on the clipboard before its editor opens.
    pub copy_first: bool,
    /// The finished picture replaces the clipboard's.
    pub auto_copy: bool,
}

/// The state an answer reads and changes between windows.
#[derive(Default)]
pub struct Outcome {
    /// Windows on screen as the capture window froze them, frontmost first.
    pub session_windows: Vec<OnScreenWindow>,
    /// The app and title the region's file name is built from.
    pub session_facts: Option<(String, String)>,
    /// A record pick's sound choice is waiting for its capture window to commit.
    pub pending_record: bool,
    /// The clip being annotated, if the editor on screen is for one.
    pub video_annotate: Option<PathBuf>,
    held: Option<EditorHeld>,
}

impl Outcome {
    /// An editor opened and holds the core's `editor_open` flag until it closes.
    pub fn hold(&mut self, held: Option<EditorHeld>) {
        self.held = held;
    }

    /// The core's `editor_open` flag is held for the editor on screen.
    pub fn holds_editor(&self) -> bool {
        self.held.is_some()
    }

    /// Everything that ends with the capture window or editor. A cancelled record pick does not
    /// leave its sound choice set for the next window that commits; annotating a clip ends with
    /// its window, and only an accepted picture or clip carries something to draw into it.
    pub fn close_editor(&mut self, out: &OverlayOutcome) {
        self.held = None;
        if !matches!(out, OverlayOutcome::Record(_)) {
            self.pending_record = false;
        }
        if !matches!(
            out,
            OverlayOutcome::Accepted(_) | OverlayOutcome::AcceptedVideo(_)
        ) {
            self.video_annotate = None;
        }
    }

    /// What the capture window or editor answered, followed through. `seat` is the window
    /// answered, `toasts` places a copy's notice.
    pub fn answered(
        &mut self,
        seat: &mut dyn Seat,
        toasts: &dyn Toasts,
        out: OverlayOutcome,
        args: Args,
    ) -> Vec<Command> {
        let mut steps = Vec::new();
        let mut picked = if hands_out_picture(&out) {
            seat.picker_rect()
        } else {
            None
        };
        if let Some(r) = seat.take_picked_rect() {
            picked = Some(r);
        }
        let closes = closes_editor(&out);
        // A picked region's editor is opened by someone else once this window is gone, and
        // takes the flag with it; anything else this closes lets the flag go with the window.
        let handed = if matches!(out, OverlayOutcome::Chosen(_)) {
            self.held.take()
        } else {
            None
        };
        match &out {
            OverlayOutcome::PickScreenColor => steps.push(Command::OpenColorPick),
            OverlayOutcome::SaveAs(img) => steps.push(Command::SaveAs(img.clone())),
            _ => {}
        }
        let toast_at = match &out {
            OverlayOutcome::Copied(img) | OverlayOutcome::CopiedOpen(img) => {
                toasts.placed(img, &|size| seat.toast_spot(size, !closes))
            }
            _ => None,
        };
        steps.push(Command::SaveEditorPatch);
        if let Some(r) = picked {
            self.session_facts = Some(facts_at(&self.session_windows, r));
            steps.push(Command::RememberRegion(r));
        }
        if closes && !matches!(out, OverlayOutcome::Copied(_)) {
            steps.push(Command::CloseEditor {
                by_discard: seat.closed_by_discard(),
            });
            self.close_editor(&out);
        }
        match out {
            OverlayOutcome::ReadText(img, kind, flip) => {
                steps.push(Command::StartRead(img, kind, flip))
            }
            OverlayOutcome::Scroll(area, flip) => steps.push(Command::StartScroll(area, flip)),
            OverlayOutcome::Chosen(chosen) => steps.push(Command::OpenChosen {
                chosen,
                copy_first: args.copy_first,
                held: handed,
            }),
            OverlayOutcome::AcceptedVideo(commit) => {
                if let Some(video) = self.video_annotate.take() {
                    steps.push(Command::BurnAnnotations { video, commit });
                }
            }
            OverlayOutcome::Accepted(img) => {
                if args.auto_copy {
                    steps.push(Command::CopyFinal(img.clone()));
                }
                steps.push(Command::SaveFinal(img));
            }
            OverlayOutcome::Copied(image) => {
                steps.push(Command::MarkCopying);
                steps.push(Command::CopyThenClose {
                    image,
                    spot: toast_at,
                });
            }
            OverlayOutcome::CopiedOpen(image) => steps.push(Command::CopyKeepOpen {
                image,
                spot: toast_at,
            }),
            OverlayOutcome::Upload(image) => steps.push(Command::Upload(image)),
            OverlayOutcome::Pinned(payload, at) => steps.push(Command::Pin(payload, at)),
            OverlayOutcome::Record(pick) => steps.push(Command::Record(pick)),
            OverlayOutcome::Continue
            | OverlayOutcome::Cancelled
            | OverlayOutcome::SaveAs(_)
            | OverlayOutcome::PickScreenColor
            | OverlayOutcome::ColorPicked(_) => {}
        }
        steps
    }
}

/// What an eyedropper window's event came to for the editor that asked.
#[derive(Debug, PartialEq)]
pub enum ColorAnswer {
    Picked(flashrail_core::markup::Rgba),
    Cancelled,
}

/// The eyedropper's answer to the editor: its color or its cancel; anything else is not an
/// answer yet.
pub fn color_pick_answered(out: &OverlayOutcome) -> Option<ColorAnswer> {
    match out {
        OverlayOutcome::ColorPicked(c) => Some(ColorAnswer::Picked(*c)),
        OverlayOutcome::Cancelled => Some(ColorAnswer::Cancelled),
        _ => None,
    }
}

/// A picture on its way to an editor window of its own.
pub enum Opening {
    Region(Box<ChosenRegion>),
    Tall(Box<TallChosen>),
}

/// A picture waiting for the editor window that opens it, with the `editor_open` flag it holds.
pub struct PendingChosen {
    pub opening: Opening,
    pub copy_first: bool,
    pub held: Option<EditorHeld>,
}

/// The editor session a waiting region chooser is answered through.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChooserSession {
    /// The capture picker.
    Picker,
    /// The capture picker, opened in a reading mode.
    Reading(ReadKind),
    /// The capture picker, opened in Scroll mode.
    Scroll,
    /// The record picker.
    RegionRecord,
    /// The color pick over the frozen screen.
    ColorPick,
}

/// The session the host opens for what a chooser waits on; `None` when nobody chooses and the
/// capture runs its own flows.
pub fn chooser_session(purpose: Purpose) -> Option<ChooserSession> {
    match purpose {
        Purpose::Copy => None,
        Purpose::Choose => Some(ChooserSession::Picker),
        Purpose::Text => Some(ChooserSession::Reading(ReadKind::Text)),
        Purpose::Qr => Some(ChooserSession::Reading(ReadKind::Qr)),
        Purpose::Scroll => Some(ChooserSession::Scroll),
        Purpose::RecordVideo | Purpose::RecordGif => Some(ChooserSession::RegionRecord),
        Purpose::Colour => Some(ChooserSession::ColorPick),
    }
}

/// The capture settings a chooser's session runs on, a copy of the user's: a plain choose picks
/// a region and answers, so the selection is not left open for editing.
pub fn chooser_capture(session: ChooserSession, capture: &CaptureSettings) -> CaptureSettings {
    let mut settings = capture.clone();
    if session == ChooserSession::Picker {
        settings.resizable_selection = false;
    }
    settings
}

/// What the host knows when a chooser's session answers.
pub struct ChooserFacts<'a> {
    /// The picker's selection, virtual-screen pixels.
    pub picker_rect: Option<Rect4>,
    /// Where the pointer last was, virtual-screen pixels.
    pub pointer: (i32, i32),
    /// The frozen desktop: its origin and size.
    pub desktop: (i32, i32, u32, u32),
    /// Its monitors.
    pub monitors: &'a [MonitorRect],
}

fn region_of(r: Rect4) -> Region {
    Region {
        left: r.0,
        top: r.1,
        width: r.2,
        height: r.3,
    }
}

fn monitor_region(monitors: &[MonitorRect], at: (i32, i32)) -> Option<Region> {
    monitors.iter().find(|m| m.contains(at)).map(|m| Region {
        left: m.x,
        top: m.y,
        width: m.width as i32,
        height: m.height as i32,
    })
}

/// The rectangle a chooser is handed back for what its session answered, in virtual-screen
/// pixels; `None` when the answer is not the one the chooser waits on, which closes the overlay
/// and tells the chooser nothing was chosen.
pub fn chooser_region(
    purpose: Purpose,
    out: &OverlayOutcome,
    facts: &ChooserFacts<'_>,
) -> Option<Region> {
    match (purpose, out) {
        (Purpose::Choose, OverlayOutcome::Chosen(chosen)) => {
            let at = chosen.placement.picture_at;
            let pos = chosen.placement.pos;
            Some(region_of((
                pos.0 + at.0,
                pos.1 + at.1,
                chosen.picture.width() as i32,
                chosen.picture.height() as i32,
            )))
        }
        (Purpose::Text, OverlayOutcome::ReadText(_, ReadKind::Text, _))
        | (Purpose::Qr, OverlayOutcome::ReadText(_, ReadKind::Qr, _)) => {
            facts.picker_rect.map(region_of)
        }
        (Purpose::Scroll, OverlayOutcome::Scroll(rect, _)) => Some(region_of(*rect)),
        (Purpose::RecordVideo | Purpose::RecordGif, OverlayOutcome::Record(pick)) => match pick {
            RecordPick::Region(r) => Some(record_rect_from_selection(region_of(*r), facts.desktop)),
            RecordPick::Screen(at) => monitor_region(facts.monitors, *at),
            RecordPick::AllScreens => Some(region_of((
                facts.desktop.0,
                facts.desktop.1,
                facts.desktop.2 as i32,
                facts.desktop.3 as i32,
            ))),
        },
        (Purpose::Colour, OverlayOutcome::ColorPicked(_)) => Some(Region {
            left: facts.pointer.0,
            top: facts.pointer.1,
            width: 1,
            height: 1,
        }),
        _ => None,
    }
}

/// What a recording started from the capture window covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Covers {
    /// A rectangle, or `None` for a whole monitor or every monitor.
    pub region: Option<Region>,
    pub area: RecordArea,
}

/// What a record pick covers: a region kept inside the desktop it was picked on and evened for
/// H.264 (`desktop`: its origin and size), a monitor, or all of them. A region that ends up
/// under 16 x 16 is refused in words. `setting` is the Capture area setting a region keeps.
pub fn covers_of(
    pick: RecordPick,
    desktop: Option<(i32, i32, u32, u32)>,
    monitors: &[MonitorRect],
    setting: RecordArea,
) -> Result<Covers, &'static str> {
    match pick {
        RecordPick::Region(r) => {
            let desktop = desktop.ok_or(RECORD_DESKTOP_UNKNOWN)?;
            let kept = record_rect_from_selection(region_of(r), desktop);
            if kept.width.min(kept.height) < MIN_RECORD_SIDE {
                return Err(RECORD_TOO_SMALL);
            }
            Ok(Covers {
                region: Some(kept),
                area: setting,
            })
        }
        RecordPick::Screen(at) => {
            let screen = monitor_region(monitors, at).ok_or(RECORD_SCREEN_UNKNOWN)?;
            Ok(Covers {
                region: Some(screen),
                area: RecordArea::Monitor,
            })
        }
        RecordPick::AllScreens => Ok(Covers {
            region: None,
            area: RecordArea::All,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flashrail_core::workers::CapturingFlag;

    struct Window {
        picker: Option<Rect4>,
        picked: Option<Rect4>,
        discard: bool,
    }

    impl Window {
        fn new() -> Window {
            Window {
                picker: None,
                picked: None,
                discard: false,
            }
        }
    }

    impl Seat for Window {
        fn picker_rect(&self) -> Option<Rect4> {
            self.picker
        }
        fn take_picked_rect(&mut self) -> Option<Rect4> {
            self.picked.take()
        }
        fn toast_spot(&self, _: (u32, u32), editor_stays: bool) -> Option<(i32, i32)> {
            Some(if editor_stays { (1, 1) } else { (2, 2) })
        }
        fn closed_by_discard(&self) -> bool {
            self.discard
        }
    }

    struct Placed;

    impl Toasts for Placed {
        fn placed(
            &self,
            _: &RgbaImage,
            spot_for: &dyn Fn((u32, u32)) -> Option<(i32, i32)>,
        ) -> Option<(i32, i32)> {
            spot_for((10, 10))
        }
    }

    const ARGS: Args = Args {
        copy_first: false,
        auto_copy: false,
    };

    fn picture() -> RgbaImage {
        RgbaImage::new(2, 2)
    }

    fn run(
        outcome: &mut Outcome,
        win: &mut Window,
        out: OverlayOutcome,
        args: Args,
    ) -> Vec<Command> {
        outcome.answered(win, &Placed, out, args)
    }

    fn held() -> EditorHeld {
        let flag: &'static CapturingFlag = Box::leak(Box::new(CapturingFlag::new()));
        flag.try_acquire().expect("free")
    }

    fn window(app: &str, rect: Rect4) -> OnScreenWindow {
        OnScreenWindow {
            rect,
            title: format!("{app} title"),
            pid: 0,
            app: app.to_owned(),
            hwnd: 0,
        }
    }

    #[test]
    fn a_copy_closes_the_window_only_after_the_picture_is_on_the_clipboard() {
        let mut outcome = Outcome::default();
        outcome.hold(Some(held()));
        let steps = run(
            &mut outcome,
            &mut Window::new(),
            OverlayOutcome::Copied(picture()),
            ARGS,
        );
        assert!(!steps
            .iter()
            .any(|s| matches!(s, Command::CloseEditor { .. })));
        assert!(
            outcome.holds_editor(),
            "the editor flag stays until the copy lands"
        );
        assert!(matches!(
            steps.last(),
            Some(Command::CopyThenClose {
                spot: Some((2, 2)),
                ..
            })
        ));
    }

    #[test]
    fn a_copy_that_keeps_the_editor_places_its_toast_clear_of_the_action_bar() {
        let mut outcome = Outcome::default();
        let steps = run(
            &mut outcome,
            &mut Window::new(),
            OverlayOutcome::CopiedOpen(picture()),
            ARGS,
        );
        assert!(matches!(
            steps.last(),
            Some(Command::CopyKeepOpen {
                spot: Some((1, 1)),
                ..
            })
        ));
        assert!(!steps
            .iter()
            .any(|s| matches!(s, Command::CloseEditor { .. })));
    }

    #[test]
    fn an_upload_keeps_the_editor_and_answers_with_the_upload_command() {
        let mut outcome = Outcome::default();
        outcome.hold(Some(held()));
        let steps = run(
            &mut outcome,
            &mut Window::new(),
            OverlayOutcome::Upload(picture()),
            ARGS,
        );
        assert!(matches!(steps.last(), Some(Command::Upload(_))));
        assert!(!steps
            .iter()
            .any(|s| matches!(s, Command::CloseEditor { .. })));
        assert!(
            outcome.holds_editor(),
            "the editor stays for as long as the upload runs"
        );
    }

    #[test]
    fn closing_lets_go_of_the_editor_flag() {
        let mut outcome = Outcome::default();
        outcome.hold(Some(held()));
        run(
            &mut outcome,
            &mut Window::new(),
            OverlayOutcome::Cancelled,
            ARGS,
        );
        assert!(!outcome.holds_editor());
    }

    #[test]
    fn an_answer_that_does_not_close_keeps_the_editor_flag() {
        let mut outcome = Outcome::default();
        outcome.hold(Some(held()));
        run(
            &mut outcome,
            &mut Window::new(),
            OverlayOutcome::Continue,
            ARGS,
        );
        run(
            &mut outcome,
            &mut Window::new(),
            OverlayOutcome::SaveAs(picture()),
            ARGS,
        );
        assert!(outcome.holds_editor());
    }

    #[test]
    fn the_region_is_remembered_before_the_window_closes() {
        let mut outcome = Outcome::default();
        let mut win = Window::new();
        win.picker = Some((5, 6, 7, 8));
        let steps = run(
            &mut outcome,
            &mut win,
            OverlayOutcome::Accepted(picture()),
            ARGS,
        );
        let remembered = steps
            .iter()
            .position(|s| matches!(s, Command::RememberRegion((5, 6, 7, 8))));
        let closed = steps
            .iter()
            .position(|s| matches!(s, Command::CloseEditor { .. }));
        assert!(
            remembered.is_some() && remembered < closed,
            "{} steps",
            steps.len()
        );
    }

    #[test]
    fn a_region_picked_on_this_event_wins_over_the_pickers_own() {
        let mut outcome = Outcome::default();
        let mut win = Window::new();
        win.picker = Some((1, 1, 1, 1));
        win.picked = Some((9, 9, 9, 9));
        let steps = run(
            &mut outcome,
            &mut win,
            OverlayOutcome::Pinned(
                PinPayload {
                    rendered: picture(),
                    source: None,
                },
                (0, 0),
            ),
            ARGS,
        );
        assert!(steps
            .iter()
            .any(|s| matches!(s, Command::RememberRegion((9, 9, 9, 9)))));
    }

    #[test]
    fn a_cancel_remembers_no_region_unless_one_was_picked() {
        let mut outcome = Outcome::default();
        let mut win = Window::new();
        win.picker = Some((1, 1, 1, 1));
        let steps = run(&mut outcome, &mut win, OverlayOutcome::Cancelled, ARGS);
        assert!(!steps
            .iter()
            .any(|s| matches!(s, Command::RememberRegion(_))));
    }

    #[test]
    fn an_accepted_picture_is_copied_first_only_with_auto_copy() {
        let mut outcome = Outcome::default();
        let plain = run(
            &mut outcome,
            &mut Window::new(),
            OverlayOutcome::Accepted(picture()),
            ARGS,
        );
        assert!(!plain.iter().any(|s| matches!(s, Command::CopyFinal(_))));
        let auto = run(
            &mut outcome,
            &mut Window::new(),
            OverlayOutcome::Accepted(picture()),
            Args {
                auto_copy: true,
                ..ARGS
            },
        );
        let copy = auto.iter().position(|s| matches!(s, Command::CopyFinal(_)));
        let save = auto.iter().position(|s| matches!(s, Command::SaveFinal(_)));
        assert!(copy.is_some() && copy < save);
    }

    #[test]
    fn save_as_asks_first_and_does_not_close_the_window() {
        let mut outcome = Outcome::default();
        let steps = run(
            &mut outcome,
            &mut Window::new(),
            OverlayOutcome::SaveAs(picture()),
            ARGS,
        );
        assert!(matches!(steps.first(), Some(Command::SaveAs(_))));
        assert!(!steps
            .iter()
            .any(|s| matches!(s, Command::CloseEditor { .. })));
    }

    #[test]
    fn recording_starts_after_the_window_is_gone_and_keeps_its_sound_choice() {
        let mut outcome = Outcome::default();
        outcome.pending_record = true;
        let steps = run(
            &mut outcome,
            &mut Window::new(),
            OverlayOutcome::Record(RecordPick::AllScreens),
            ARGS,
        );
        let closed = steps
            .iter()
            .position(|s| matches!(s, Command::CloseEditor { .. }));
        let record = steps.iter().position(|s| matches!(s, Command::Record(_)));
        assert!(closed.is_some() && closed < record);
        assert!(
            outcome.pending_record,
            "the recorder reads the choice after the close"
        );
    }

    #[test]
    fn a_cancelled_record_pick_leaves_no_sound_choice_for_the_next_window() {
        let mut outcome = Outcome::default();
        outcome.pending_record = true;
        run(
            &mut outcome,
            &mut Window::new(),
            OverlayOutcome::Cancelled,
            ARGS,
        );
        assert!(!outcome.pending_record);
    }

    #[test]
    fn annotating_a_clip_ends_with_its_window_unless_the_ink_is_what_closed_it() {
        let mut outcome = Outcome::default();
        outcome.video_annotate = Some(PathBuf::from("clip.mp4"));
        run(
            &mut outcome,
            &mut Window::new(),
            OverlayOutcome::Cancelled,
            ARGS,
        );
        assert!(outcome.video_annotate.is_none());

        outcome.video_annotate = Some(PathBuf::from("clip.mp4"));
        run(
            &mut outcome,
            &mut Window::new(),
            OverlayOutcome::Continue,
            ARGS,
        );
        assert!(
            outcome.video_annotate.is_some(),
            "a window that stays still annotates"
        );
    }

    #[test]
    fn a_chosen_region_opens_its_own_editor_and_copies_first_as_the_settings_say() {
        use super::super::editor::EditorPlacement;
        let chosen = || ChosenRegion {
            picture: picture(),
            placement: EditorPlacement {
                pos: (0, 0),
                size: (1, 1),
                picture_at: (0, 0),
                scale: 1.0,
            },
        };
        let mut outcome = Outcome::default();
        for copy_first in [false, true] {
            let steps = run(
                &mut outcome,
                &mut Window::new(),
                OverlayOutcome::Chosen(Box::new(chosen())),
                Args { copy_first, ..ARGS },
            );
            assert!(
                matches!(steps.last(), Some(Command::OpenChosen { copy_first: c, .. }) if *c == copy_first)
            );
            assert!(steps
                .iter()
                .any(|s| matches!(s, Command::CloseEditor { .. })));
        }
    }

    #[test]
    fn the_eyedropper_asks_for_the_screen_and_the_editor_stays() {
        let mut outcome = Outcome::default();
        let steps = run(
            &mut outcome,
            &mut Window::new(),
            OverlayOutcome::PickScreenColor,
            ARGS,
        );
        assert!(matches!(steps.first(), Some(Command::OpenColorPick)));
        assert!(!steps
            .iter()
            .any(|s| matches!(s, Command::CloseEditor { .. })));
    }

    #[test]
    fn an_eyedroppers_color_or_cancel_goes_back_to_the_editor() {
        let color = flashrail_core::markup::Rgba {
            r: 1,
            g: 2,
            b: 3,
            a: 255,
        };
        assert_eq!(
            color_pick_answered(&OverlayOutcome::ColorPicked(color)),
            Some(ColorAnswer::Picked(color))
        );
        assert_eq!(
            color_pick_answered(&OverlayOutcome::Cancelled),
            Some(ColorAnswer::Cancelled)
        );
        assert_eq!(color_pick_answered(&OverlayOutcome::Continue), None);
    }

    #[test]
    fn a_region_is_named_for_the_window_under_its_middle_unless_it_spans_more() {
        let windows = [
            window("front", (0, 0, 100, 100)),
            window("back", (0, 0, 400, 400)),
        ];
        assert_eq!(facts_at(&windows, (10, 10, 50, 50)).0, "front");
        assert_eq!(
            facts_at(&windows, (10, 10, 90, 90)),
            ("front".into(), "front title".into())
        );
        assert_eq!(
            facts_at(&windows, (0, 0, 140, 140)),
            (String::new(), String::new())
        );
        assert_eq!(
            facts_at(&windows, (500, 500, 10, 10)),
            (String::new(), String::new())
        );
    }

    #[test]
    fn only_a_picture_handed_out_remembers_its_region() {
        assert!(hands_out_picture(&OverlayOutcome::Copied(picture())));
        assert!(hands_out_picture(&OverlayOutcome::SaveAs(picture())));
        assert!(!hands_out_picture(&OverlayOutcome::Cancelled));
        assert!(!hands_out_picture(&OverlayOutcome::Record(
            RecordPick::AllScreens
        )));
    }

    fn chosen_at(pos: (i32, i32), at: (i32, i32), size: (u32, u32)) -> ChosenRegion {
        use super::super::editor::EditorPlacement;
        ChosenRegion {
            picture: RgbaImage::new(size.0, size.1),
            placement: EditorPlacement {
                pos,
                size: (size.0 + 40, size.1 + 40),
                picture_at: at,
                scale: 1.0,
            },
        }
    }

    fn flag() -> &'static CapturingFlag {
        Box::leak(Box::new(CapturingFlag::new()))
    }

    fn chosen_answer(outcome: &mut Outcome) -> Vec<Command> {
        run(
            outcome,
            &mut Window::new(),
            OverlayOutcome::Chosen(Box::new(chosen_at((0, 0), (0, 0), (1, 1)))),
            ARGS,
        )
    }

    #[test]
    fn the_editor_flag_leaves_with_the_chosen_region_and_nothing_releases_it_early() {
        let flag = flag();
        let mut outcome = Outcome::default();
        outcome.hold(flag.try_acquire());
        let mut steps = chosen_answer(&mut outcome);
        assert!(!outcome.holds_editor(), "the window's own hold is given up");
        assert!(flag.is_capturing(), "the flag travels with the picture");
        let Some(Command::OpenChosen { held, .. }) = steps.pop() else {
            panic!("the region opens its editor last");
        };
        assert!(held.is_some());
        outcome.close_editor(&OverlayOutcome::Cancelled);
        assert!(flag.is_capturing(), "closing the picker after the hand-off lets nothing go");
        drop(held);
        assert!(!flag.is_capturing(), "the editor that takes it lets it go when it closes");
    }

    #[test]
    fn a_chosen_region_from_a_window_holding_nothing_carries_nothing() {
        let mut outcome = Outcome::default();
        let mut steps = chosen_answer(&mut outcome);
        assert!(matches!(
            steps.pop(),
            Some(Command::OpenChosen { held: None, .. })
        ));
    }

    #[test]
    fn recording_and_scrolling_let_go_of_the_editor_flag_before_they_start() {
        for out in [
            OverlayOutcome::Record(RecordPick::AllScreens),
            OverlayOutcome::Scroll((0, 0, 100, 100), false),
        ] {
            let flag = flag();
            let mut outcome = Outcome::default();
            outcome.hold(flag.try_acquire());
            let steps = run(&mut outcome, &mut Window::new(), out, ARGS);
            assert!(!flag.is_capturing(), "free before the start step runs");
            assert!(matches!(
                steps.last(),
                Some(Command::Record(_) | Command::StartScroll(..))
            ));
        }
    }

    fn desk(monitors: &[MonitorRect]) -> ChooserFacts<'_> {
        ChooserFacts {
            picker_rect: Some((10, 20, 30, 40)),
            pointer: (7, 9),
            desktop: (-100, 0, 300, 100),
            monitors,
        }
    }

    const SCREENS: [MonitorRect; 2] = [MonitorRect::new(-100, 0, 100, 100), MonitorRect::new(0, 0, 200, 100)];

    fn region(left: i32, top: i32, width: i32, height: i32) -> Region {
        Region {
            left,
            top,
            width,
            height,
        }
    }

    #[test]
    fn every_purpose_but_a_plain_copy_has_a_session_to_answer_through() {
        assert_eq!(chooser_session(Purpose::Copy), None);
        assert_eq!(chooser_session(Purpose::Choose), Some(ChooserSession::Picker));
        assert_eq!(
            chooser_session(Purpose::Text),
            Some(ChooserSession::Reading(ReadKind::Text))
        );
        assert_eq!(
            chooser_session(Purpose::Qr),
            Some(ChooserSession::Reading(ReadKind::Qr))
        );
        assert_eq!(chooser_session(Purpose::Scroll), Some(ChooserSession::Scroll));
        assert_eq!(
            chooser_session(Purpose::RecordVideo),
            Some(ChooserSession::RegionRecord)
        );
        assert_eq!(
            chooser_session(Purpose::RecordGif),
            Some(ChooserSession::RegionRecord)
        );
        assert_eq!(chooser_session(Purpose::Colour), Some(ChooserSession::ColorPick));
    }

    #[test]
    fn only_a_plain_choose_gives_up_the_resizable_selection() {
        let user = CaptureSettings::default();
        assert!(user.resizable_selection);
        for session in [
            ChooserSession::Reading(ReadKind::Qr),
            ChooserSession::Scroll,
            ChooserSession::RegionRecord,
            ChooserSession::ColorPick,
        ] {
            assert_eq!(chooser_capture(session, &user), user);
        }
        let choose = chooser_capture(ChooserSession::Picker, &user);
        assert!(!choose.resizable_selection);
        assert_eq!(
            CaptureSettings {
                resizable_selection: true,
                ..choose
            },
            user,
            "nothing else changes"
        );
    }

    #[test]
    fn a_choose_is_answered_with_the_chosen_pictures_rectangle() {
        let facts = desk(&SCREENS);
        let chosen = OverlayOutcome::Chosen(Box::new(chosen_at((100, 50), (20, 8), (30, 40))));
        assert_eq!(
            chooser_region(Purpose::Choose, &chosen, &facts),
            Some(region(120, 58, 30, 40))
        );
        assert_eq!(
            chooser_region(Purpose::Choose, &OverlayOutcome::Cancelled, &facts),
            None
        );
        assert_eq!(
            chooser_region(Purpose::Choose, &OverlayOutcome::Accepted(picture()), &facts),
            None
        );
    }

    #[test]
    fn a_qr_is_answered_by_its_read_with_the_pickers_rectangle() {
        let facts = desk(&SCREENS);
        let qr = OverlayOutcome::ReadText(picture(), ReadKind::Qr, false);
        assert_eq!(
            chooser_region(Purpose::Qr, &qr, &facts),
            Some(region(10, 20, 30, 40))
        );
        let text = OverlayOutcome::ReadText(picture(), ReadKind::Text, false);
        assert_eq!(chooser_region(Purpose::Qr, &text, &facts), None);
        assert_eq!(chooser_region(Purpose::Qr, &OverlayOutcome::Cancelled, &facts), None);
    }

    #[test]
    fn a_text_purpose_is_answered_by_its_text_read_with_the_pickers_rectangle() {
        let facts = desk(&SCREENS);
        let text = OverlayOutcome::ReadText(picture(), ReadKind::Text, false);
        assert_eq!(
            chooser_region(Purpose::Text, &text, &facts),
            Some(region(10, 20, 30, 40))
        );
        let qr = OverlayOutcome::ReadText(picture(), ReadKind::Qr, false);
        assert_eq!(chooser_region(Purpose::Text, &qr, &facts), None);
        assert_eq!(
            chooser_region(Purpose::Text, &OverlayOutcome::Cancelled, &facts),
            None
        );
    }

    #[test]
    fn a_scroll_is_answered_with_the_part_that_will_scroll() {
        let facts = desk(&SCREENS);
        assert_eq!(
            chooser_region(
                Purpose::Scroll,
                &OverlayOutcome::Scroll((3, 4, 50, 60), true),
                &facts
            ),
            Some(region(3, 4, 50, 60))
        );
        assert_eq!(
            chooser_region(Purpose::Scroll, &OverlayOutcome::Cancelled, &facts),
            None
        );
    }

    #[test]
    fn a_recording_choice_is_a_region_a_monitor_or_the_whole_desktop() {
        let facts = desk(&SCREENS);
        for purpose in [Purpose::RecordVideo, Purpose::RecordGif] {
            assert_eq!(
                chooser_region(
                    purpose,
                    &OverlayOutcome::Record(RecordPick::Region((-50, 10, 61, 33))),
                    &facts
                ),
                Some(region(-50, 10, 60, 32)),
                "kept on the desktop and evened"
            );
            assert_eq!(
                chooser_region(
                    purpose,
                    &OverlayOutcome::Record(RecordPick::Screen((150, 40))),
                    &facts
                ),
                Some(region(0, 0, 200, 100))
            );
            assert_eq!(
                chooser_region(
                    purpose,
                    &OverlayOutcome::Record(RecordPick::AllScreens),
                    &facts
                ),
                Some(region(-100, 0, 300, 100))
            );
        }
        assert_eq!(
            chooser_region(
                Purpose::RecordVideo,
                &OverlayOutcome::Record(RecordPick::Screen((900, 900))),
                &facts
            ),
            None,
            "a screen that is not there answers nothing"
        );
    }

    #[test]
    fn a_colour_choice_is_the_pixel_under_the_pointer() {
        let facts = desk(&SCREENS);
        let color = flashrail_core::markup::Rgba {
            r: 1,
            g: 2,
            b: 3,
            a: 255,
        };
        assert_eq!(
            chooser_region(Purpose::Colour, &OverlayOutcome::ColorPicked(color), &facts),
            Some(region(7, 9, 1, 1))
        );
        assert_eq!(
            chooser_region(Purpose::Colour, &OverlayOutcome::Cancelled, &facts),
            None
        );
    }

    #[test]
    fn a_plain_copy_answers_no_chooser() {
        let facts = desk(&SCREENS);
        assert_eq!(
            chooser_region(Purpose::Copy, &OverlayOutcome::Cancelled, &facts),
            None
        );
    }

    #[test]
    fn a_recording_from_the_capture_window_covers_what_was_picked() {
        let desktop = Some((-100, 0, 300, 100));
        let covers = |pick| covers_of(pick, desktop, &SCREENS, RecordArea::All);
        assert_eq!(
            covers(RecordPick::Region((10, 10, 61, 33))),
            Ok(Covers {
                region: Some(region(10, 10, 60, 32)),
                area: RecordArea::All,
            }),
            "a region keeps the area setting"
        );
        assert_eq!(
            covers(RecordPick::Screen((-50, 10))),
            Ok(Covers {
                region: Some(region(-100, 0, 100, 100)),
                area: RecordArea::Monitor,
            })
        );
        assert_eq!(
            covers(RecordPick::AllScreens),
            Ok(Covers {
                region: None,
                area: RecordArea::All,
            })
        );
    }

    #[test]
    fn a_recording_region_under_sixteen_pixels_a_side_is_refused_in_words() {
        let desktop = Some((0, 0, 300, 100));
        assert_eq!(
            covers_of(
                RecordPick::Region((10, 10, 40, 15)),
                desktop,
                &SCREENS,
                RecordArea::Monitor
            ),
            Err("Pick a larger area. A recording needs at least 16x16 pixels.")
        );
        assert!(covers_of(
            RecordPick::Region((10, 10, 16, 16)),
            desktop,
            &SCREENS,
            RecordArea::Monitor
        )
        .is_ok());
        assert_eq!(
            covers_of(
                RecordPick::Region((10, 10, 40, 40)),
                None,
                &SCREENS,
                RecordArea::Monitor
            ),
            Err(RECORD_DESKTOP_UNKNOWN)
        );
    }
}
