//! The launcher window's lifecycle, driven: each input fed through the brain's
//! table, and the answer's effect done.
//!
//! The table is `flashrail_core::launcher::lifecycle::step`; this holds only its
//! state and the inputs it keeps while the window is being made, and asks the
//! [`Ops`] it is handed to do each effect, so the order of effects can be
//! tested without a window.

use std::collections::VecDeque;

use flashrail_core::launcher::lifecycle::{step, Effect, Event, State};

/// What the drain feeds in. Unlike [`Event`], a toggle carries no reading of
/// the foreground: it is read when the toggle is fed in, which for a kept one
/// is after the window exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    Opened,
    Show,
    Hide,
    Toggle,
    /// The window lost the keyboard at this dismissal count; `taken` when a program took it by
    /// itself.
    Deactivate {
        stamp: u64,
        taken: bool,
    },
    /// The blur guard said yes. Fed by the driver itself, after the guard.
    Blurred,
    Dismissed {
        restore: bool,
    },
    Destroyed,
    OpenFailed,
    Quit,
}

/// The effects, done for real by the drain and recorded by tests.
pub trait Ops {
    /// Whether the launcher is the foreground window now.
    fn focused(&mut self) -> bool;
    fn summon(&mut self);
    fn reapply(&mut self);
    /// Counts the dismissal, runs what every dismissal runs, hides, hands the keyboard back.
    fn dismiss(&mut self);
    fn hide(&mut self, restore: bool);
    /// Whether losing the keyboard at `stamp` dismisses; a yes has counted the dismissal. One
    /// `taken` by a program may be taken back instead.
    fn blur_guard(&mut self, stamp: u64, taken: bool) -> bool;
    /// Makes the window again, hidden; [`Input::Opened`] or [`Input::OpenFailed`] follows.
    fn recreate(&mut self);
    fn fail(&mut self);
}

/// The window's state and what it keeps while the window is being made.
pub struct Driver {
    state: State,
    kept: VecDeque<Input>,
    /// The effects run since [`Driver::take_done`] last took them, by name, for the trace the
    /// shell keeps (CB2 M5).
    done: Vec<&'static str>,
}

impl Default for Driver {
    fn default() -> Self {
        Driver::new()
    }
}

impl Driver {
    /// A window being made, nothing kept.
    pub fn new() -> Driver {
        Driver {
            state: State::Starting,
            kept: VecDeque::new(),
            done: Vec::new(),
        }
    }

    pub fn state(&self) -> State {
        self.state
    }

    /// The effects run since this was last asked, by name, in order; the list is kept for reuse.
    pub fn take_done(&mut self, into: &mut Vec<&'static str>) {
        into.clear();
        into.append(&mut self.done);
    }

    /// Feeds `input` through the table and does its effect.
    pub fn feed(&mut self, input: Input, ops: &mut impl Ops) {
        let event = match input {
            Input::Opened => Event::Opened,
            Input::Show => Event::Show,
            Input::Hide => Event::Hide,
            Input::Toggle => Event::Toggle {
                focused: ops.focused(),
            },
            Input::Deactivate { .. } => Event::Deactivate,
            Input::Blurred => Event::Blurred,
            Input::Dismissed { restore } => Event::Dismissed { restore },
            Input::Destroyed => Event::Destroyed,
            Input::OpenFailed => Event::OpenFailed,
            Input::Quit => Event::Quit,
        };
        let answer = step(self.state, event);
        self.state = answer.next;
        // A toggle's meaning is the foreground it read: said with what it did.
        if let Event::Toggle { focused } = event {
            self.done.push(if focused {
                "toggle, focused"
            } else {
                "toggle, not focused"
            });
        }
        self.done.push(match answer.effect {
            Effect::Nothing => "nothing",
            Effect::Queue => "kept",
            Effect::Release => "released",
            Effect::Summon => "summon",
            Effect::Reapply => "reapply",
            Effect::Dismiss => "dismiss",
            Effect::Hide { restore: true } => "hide, restore",
            Effect::Hide { restore: false } => "hide",
            Effect::BlurGuard => "blur guard",
            Effect::Recreate => "recreate",
            Effect::Fail => "fail",
        });
        match answer.effect {
            Effect::Nothing => {}
            Effect::Queue => self.kept.push_back(input),
            Effect::Release => {
                // In order, each through the table again: a kept toggle reads
                // the foreground as it is now, so two read "show" then "hide".
                while let Some(kept) = self.kept.pop_front() {
                    self.feed(kept, ops);
                }
            }
            Effect::Summon => ops.summon(),
            Effect::Reapply => ops.reapply(),
            Effect::Dismiss => ops.dismiss(),
            Effect::Hide { restore } => ops.hide(restore),
            Effect::BlurGuard => {
                if let Input::Deactivate { stamp, taken } = input {
                    if ops.blur_guard(stamp, taken) {
                        self.feed(Input::Blurred, ops);
                    }
                }
            }
            Effect::Recreate => {
                // A recreate is asked for by a show or a toggle, and either
                // means "show" once the window is back.
                self.kept.push_back(Input::Show);
                ops.recreate();
            }
            Effect::Fail => {
                self.kept.clear();
                ops.fail();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Records the effects in order and plays a foreground that follows them.
    #[derive(Default)]
    struct Record {
        done: Vec<&'static str>,
        foreground_is_launcher: bool,
        blur_dismisses: bool,
    }

    impl Ops for Record {
        fn focused(&mut self) -> bool {
            self.foreground_is_launcher
        }
        fn summon(&mut self) {
            self.done.push("summon");
            self.foreground_is_launcher = true;
        }
        fn reapply(&mut self) {
            self.done.push("reapply");
            self.foreground_is_launcher = true;
        }
        fn dismiss(&mut self) {
            self.done.push("dismiss");
            self.foreground_is_launcher = false;
        }
        fn hide(&mut self, restore: bool) {
            self.done
                .push(if restore { "hide, restore" } else { "hide" });
            self.foreground_is_launcher = false;
        }
        fn blur_guard(&mut self, _stamp: u64, _taken: bool) -> bool {
            self.done.push("blur guard");
            self.blur_dismisses
        }
        fn recreate(&mut self) {
            self.done.push("recreate");
        }
        fn fail(&mut self) {
            self.done.push("fail");
        }
    }

    /// Two toggles that arrive while the window is being made show it, then
    /// put it away with the keyboard handed back.
    #[test]
    fn two_toggles_kept_while_starting_show_then_hide() {
        let mut driver = Driver::new();
        let mut ops = Record::default();
        driver.feed(Input::Toggle, &mut ops);
        driver.feed(Input::Toggle, &mut ops);
        assert!(
            ops.done.is_empty(),
            "a toggle ran before the window existed"
        );
        driver.feed(Input::Opened, &mut ops);
        assert_eq!(ops.done, ["summon", "dismiss"]);
        assert_eq!(driver.state(), State::Hidden);
    }

    /// **The driver names what it read and did** (CB2 M5): the window made releases what was
    /// kept; a toggle with another window in front says so with the summon it made, and one with
    /// the launcher in front with the dismissal.
    #[test]
    fn the_driver_names_what_it_read_and_did() {
        let mut driver = Driver::new();
        let mut ops = Record::default();
        let mut done = Vec::new();
        driver.feed(Input::Opened, &mut ops);
        driver.take_done(&mut done);
        assert_eq!(done, ["released"]);
        driver.feed(Input::Toggle, &mut ops);
        driver.take_done(&mut done);
        assert_eq!(done, ["toggle, not focused", "summon"]);
        driver.feed(Input::Toggle, &mut ops);
        driver.take_done(&mut done);
        assert_eq!(done, ["toggle, focused", "dismiss"]);
        driver.take_done(&mut done);
        assert!(done.is_empty());
    }

    /// A show sent before the window exists is kept and applied once it does.
    #[test]
    fn a_show_before_the_window_is_applied_once_it_exists() {
        let mut driver = Driver::new();
        let mut ops = Record::default();
        driver.feed(Input::Show, &mut ops);
        assert_eq!(driver.state(), State::Starting);
        driver.feed(Input::Opened, &mut ops);
        assert_eq!(ops.done, ["summon"]);
        assert_eq!(driver.state(), State::Shown);
        driver.feed(Input::Opened, &mut ops);
        assert_eq!(ops.done, ["summon"], "a kept show was applied twice");
    }

    /// A destroyed window is made again by the next summon, which then shows it.
    #[test]
    fn a_summon_after_the_window_was_destroyed_makes_it_and_shows_it() {
        let mut driver = Driver::new();
        let mut ops = Record::default();
        driver.feed(Input::Opened, &mut ops);
        driver.feed(Input::Destroyed, &mut ops);
        assert_eq!(driver.state(), State::Closed);
        driver.feed(Input::Toggle, &mut ops);
        assert_eq!(ops.done, ["recreate"]);
        driver.feed(Input::Opened, &mut ops);
        assert_eq!(ops.done, ["recreate", "summon"]);
        assert_eq!(driver.state(), State::Shown);
    }

    const LOST: Input = Input::Deactivate {
        stamp: 0,
        taken: false,
    };

    /// Losing the keyboard hides without handing it back when the guard says
    /// so, and changes nothing when it does not.
    #[test]
    fn the_blur_guard_decides_a_deactivation() {
        let mut driver = Driver::new();
        let mut ops = Record::default();
        driver.feed(Input::Opened, &mut ops);
        driver.feed(Input::Show, &mut ops);
        driver.feed(LOST, &mut ops);
        assert_eq!(ops.done, ["summon", "blur guard"]);
        assert_eq!(driver.state(), State::Shown);
        ops.blur_dismisses = true;
        driver.feed(LOST, &mut ops);
        assert_eq!(ops.done, ["summon", "blur guard", "blur guard", "hide"]);
        assert_eq!(driver.state(), State::Hidden);
    }

    /// A window that could not be made drops what was kept for it, and the
    /// next summon tries again and, once the window is made, shows it once.
    #[test]
    fn a_window_that_could_not_be_made_is_tried_again_by_the_next_summon() {
        let mut driver = Driver::new();
        let mut ops = Record::default();
        driver.feed(Input::Show, &mut ops);
        driver.feed(Input::OpenFailed, &mut ops);
        assert_eq!(driver.state(), State::Failed);
        driver.feed(Input::Toggle, &mut ops);
        assert_eq!(ops.done, ["fail", "recreate"]);
        driver.feed(Input::Opened, &mut ops);
        assert_eq!(
            ops.done,
            ["fail", "recreate", "summon"],
            "a show kept before the failure came back"
        );
        assert_eq!(driver.state(), State::Shown);
    }

    /// Once quitting, nothing shows the window again.
    #[test]
    fn nothing_shows_the_window_after_quit() {
        let mut driver = Driver::new();
        let mut ops = Record::default();
        driver.feed(Input::Show, &mut ops);
        driver.feed(Input::Quit, &mut ops);
        driver.feed(Input::Opened, &mut ops);
        driver.feed(Input::Show, &mut ops);
        assert!(ops.done.is_empty(), "{:?}", ops.done);
        assert_eq!(driver.state(), State::Quitting);
    }
}
