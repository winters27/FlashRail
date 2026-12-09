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

use flashrail_core::commands::system::EditorHeld;
use flashrail_core::file_name::NameFacts;
use flashrail_core::read::ReadKind;
use flashrail_core::windows_list::OnScreenWindow;
use image::RgbaImage;

use super::editor::{ChosenRegion, Overlay, OverlayOutcome, PinPayload, RecordPick, VideoCommit};

type Rect4 = (i32, i32, i32, i32);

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
    OpenChosen {
        chosen: Box<ChosenRegion>,
        copy_first: bool,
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
}
