//! What the launcher window does next, decided from what it is doing now and what just happened.
//!
//! One pure function, [`step`], so every combination has a written answer and
//! a test, and the presenter that drives it holds no rule of its own: it feeds
//! each event in, on its UI thread, and does what the answer's [`Effect`] names.
//!
//! The window is made hidden when the app starts, shown and hidden many times,
//! and never closed by Flashrail: something else can destroy it, and then the next
//! summon makes it again, as it does after a window that could not be made. A
//! summon that arrives before the window exists waits for it rather than being
//! dropped, so a key pressed while Flashrail is starting is not lost.
//!
//! `focused` in [`Event::Toggle`] is whether the launcher is the foreground
//! window, read when the event is fed in rather than when it was sent: two
//! presses queued back to back mean "show" and then "hide", because by the
//! second the first has given the launcher the keyboard.

/// Where the window is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// The app is starting and the window is being made, hidden.
    Starting,
    /// The window exists and is off the screen.
    Hidden,
    /// The window is on the screen.
    Shown,
    /// Something other than Flashrail destroyed the window.
    Closed,
    /// The window could not be made. The next summon tries again; meanwhile the
    /// person can still quit from the tray.
    Failed,
    /// Flashrail is quitting; nothing shows the window again.
    Quitting,
}

/// What happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// The window was made, hidden.
    Opened,
    /// Show the launcher, whatever it is doing.
    Show,
    /// The person put the launcher away: Escape, a launch, the summon key.
    Hide,
    /// The summon key or a tray click: hide when shown and focused, otherwise show.
    Toggle { focused: bool },
    /// The window lost the keyboard.
    Deactivate,
    /// The blur guard decided that losing the keyboard dismisses it, and counted the dismissal.
    Blurred,
    /// The brain dismissed the launcher, and counted the dismissal. `restore`
    /// says whether the window that was in front before gets the keyboard back.
    Dismissed { restore: bool },
    /// The window is gone.
    Destroyed,
    /// The window could not be made.
    OpenFailed,
    /// Flashrail is quitting.
    Quit,
}

/// What the presenter does for a step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Nothing: the event changes nothing here, or means nothing in this state.
    Nothing,
    /// Keep the event and feed it in again once the window exists.
    Queue,
    /// The window exists: feed in what was kept, in order.
    Release,
    /// Place the window, show it and give it the keyboard.
    Summon,
    /// It is already up: do a summon's resets again and take the keyboard back.
    Reapply,
    /// Count the dismissal, run what every dismissal runs, hide the window and
    /// hand the keyboard back to the window that had it.
    Dismiss,
    /// Hide the window; the dismissal is already counted. Hand the keyboard back when `restore`.
    Hide { restore: bool },
    /// Decide whether losing the keyboard dismisses the launcher.
    BlurGuard,
    /// Make the window again, hidden, and keep this event for when it exists.
    Recreate,
    /// Say the window could not be made, drop what was kept for it, and keep
    /// the tray up so the person can quit.
    Fail,
}

/// One step: the state after the event, and what to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Step {
    pub next: State,
    pub effect: Effect,
}

const fn to(next: State, effect: Effect) -> Step {
    Step { next, effect }
}

/// The answer for `event` arriving in `state`.
pub fn step(state: State, event: Event) -> Step {
    use Effect::*;
    use Event as E;
    use State::*;
    match (state, event) {
        (Quitting, _) => to(Quitting, Nothing),
        (_, E::Quit) => to(Quitting, Nothing),

        (Starting, E::Opened) => to(Hidden, Release),
        (Starting, E::Show | E::Toggle { .. }) => to(Starting, Queue),
        (Starting, E::Hide | E::Deactivate | E::Blurred | E::Dismissed { .. }) => {
            to(Starting, Nothing)
        }
        (Starting, E::Destroyed) => to(Closed, Nothing),
        (Starting, E::OpenFailed) => to(Failed, Fail),

        (Hidden, E::Show | E::Toggle { .. }) => to(Shown, Summon),
        (Hidden, E::Destroyed) => to(Closed, Nothing),
        (
            Hidden,
            E::Opened | E::Hide | E::Deactivate | E::Blurred | E::Dismissed { .. } | E::OpenFailed,
        ) => to(Hidden, Nothing),

        (Shown, E::Show | E::Toggle { focused: false }) => to(Shown, Reapply),
        (Shown, E::Hide | E::Toggle { focused: true }) => to(Hidden, Dismiss),
        (Shown, E::Deactivate) => to(Shown, BlurGuard),
        (Shown, E::Blurred) => to(Hidden, Hide { restore: false }),
        (Shown, E::Dismissed { restore }) => to(Hidden, Hide { restore }),
        (Shown, E::Destroyed) => to(Closed, Nothing),
        (Shown, E::Opened | E::OpenFailed) => to(Shown, Nothing),

        (Closed, E::Show | E::Toggle { .. }) => to(Starting, Recreate),
        (Closed, E::OpenFailed) => to(Failed, Fail),
        (
            Closed,
            E::Opened | E::Hide | E::Deactivate | E::Blurred | E::Dismissed { .. } | E::Destroyed,
        ) => to(Closed, Nothing),

        (Failed, E::Show | E::Toggle { .. }) => to(Starting, Recreate),
        (
            Failed,
            E::Opened
            | E::Hide
            | E::Deactivate
            | E::Blurred
            | E::Dismissed { .. }
            | E::Destroyed
            | E::OpenFailed,
        ) => to(Failed, Nothing),
    }
}

#[cfg(test)]
mod tests {
    use super::Effect::*;
    use super::Event as E;
    use super::State::*;
    use super::{step, to};

    /// One test per cell of the table, each naming the state and the event.
    macro_rules! cells {
        ($($name:ident: $state:expr, $event:expr => $next:expr, $effect:expr;)*) => {
            $(
                #[test]
                fn $name() {
                    assert_eq!(step($state, $event), to($next, $effect));
                }
            )*
        };
    }

    cells! {
        starting_opened: Starting, E::Opened => Hidden, Release;
        starting_show: Starting, E::Show => Starting, Queue;
        starting_hide: Starting, E::Hide => Starting, Nothing;
        starting_toggle_focused: Starting, E::Toggle { focused: true } => Starting, Queue;
        starting_toggle_unfocused: Starting, E::Toggle { focused: false } => Starting, Queue;
        starting_deactivate: Starting, E::Deactivate => Starting, Nothing;
        starting_blurred: Starting, E::Blurred => Starting, Nothing;
        starting_dismissed_restore: Starting, E::Dismissed { restore: true } => Starting, Nothing;
        starting_dismissed_blur: Starting, E::Dismissed { restore: false } => Starting, Nothing;
        starting_destroyed: Starting, E::Destroyed => Closed, Nothing;
        starting_open_failed: Starting, E::OpenFailed => Failed, Fail;
        starting_quit: Starting, E::Quit => Quitting, Nothing;

        hidden_opened: Hidden, E::Opened => Hidden, Nothing;
        hidden_show: Hidden, E::Show => Shown, Summon;
        hidden_hide: Hidden, E::Hide => Hidden, Nothing;
        hidden_toggle_focused: Hidden, E::Toggle { focused: true } => Shown, Summon;
        hidden_toggle_unfocused: Hidden, E::Toggle { focused: false } => Shown, Summon;
        hidden_deactivate: Hidden, E::Deactivate => Hidden, Nothing;
        hidden_blurred: Hidden, E::Blurred => Hidden, Nothing;
        hidden_dismissed_restore: Hidden, E::Dismissed { restore: true } => Hidden, Nothing;
        hidden_dismissed_blur: Hidden, E::Dismissed { restore: false } => Hidden, Nothing;
        hidden_destroyed: Hidden, E::Destroyed => Closed, Nothing;
        hidden_open_failed: Hidden, E::OpenFailed => Hidden, Nothing;
        hidden_quit: Hidden, E::Quit => Quitting, Nothing;

        shown_opened: Shown, E::Opened => Shown, Nothing;
        shown_show: Shown, E::Show => Shown, Reapply;
        shown_hide: Shown, E::Hide => Hidden, Dismiss;
        shown_toggle_focused: Shown, E::Toggle { focused: true } => Hidden, Dismiss;
        shown_toggle_unfocused: Shown, E::Toggle { focused: false } => Shown, Reapply;
        shown_deactivate: Shown, E::Deactivate => Shown, BlurGuard;
        shown_blurred: Shown, E::Blurred => Hidden, Hide { restore: false };
        shown_dismissed_restore: Shown, E::Dismissed { restore: true } => Hidden, Hide { restore: true };
        shown_dismissed_blur: Shown, E::Dismissed { restore: false } => Hidden, Hide { restore: false };
        shown_destroyed: Shown, E::Destroyed => Closed, Nothing;
        shown_open_failed: Shown, E::OpenFailed => Shown, Nothing;
        shown_quit: Shown, E::Quit => Quitting, Nothing;

        closed_opened: Closed, E::Opened => Closed, Nothing;
        closed_show: Closed, E::Show => Starting, Recreate;
        closed_hide: Closed, E::Hide => Closed, Nothing;
        closed_toggle_focused: Closed, E::Toggle { focused: true } => Starting, Recreate;
        closed_toggle_unfocused: Closed, E::Toggle { focused: false } => Starting, Recreate;
        closed_deactivate: Closed, E::Deactivate => Closed, Nothing;
        closed_blurred: Closed, E::Blurred => Closed, Nothing;
        closed_dismissed_restore: Closed, E::Dismissed { restore: true } => Closed, Nothing;
        closed_dismissed_blur: Closed, E::Dismissed { restore: false } => Closed, Nothing;
        closed_destroyed: Closed, E::Destroyed => Closed, Nothing;
        closed_open_failed: Closed, E::OpenFailed => Failed, Fail;
        closed_quit: Closed, E::Quit => Quitting, Nothing;

        failed_opened: Failed, E::Opened => Failed, Nothing;
        failed_show: Failed, E::Show => Starting, Recreate;
        failed_hide: Failed, E::Hide => Failed, Nothing;
        failed_toggle_focused: Failed, E::Toggle { focused: true } => Starting, Recreate;
        failed_toggle_unfocused: Failed, E::Toggle { focused: false } => Starting, Recreate;
        failed_deactivate: Failed, E::Deactivate => Failed, Nothing;
        failed_blurred: Failed, E::Blurred => Failed, Nothing;
        failed_dismissed_restore: Failed, E::Dismissed { restore: true } => Failed, Nothing;
        failed_dismissed_blur: Failed, E::Dismissed { restore: false } => Failed, Nothing;
        failed_destroyed: Failed, E::Destroyed => Failed, Nothing;
        failed_open_failed: Failed, E::OpenFailed => Failed, Nothing;
        failed_quit: Failed, E::Quit => Quitting, Nothing;

        quitting_opened: Quitting, E::Opened => Quitting, Nothing;
        quitting_show: Quitting, E::Show => Quitting, Nothing;
        quitting_hide: Quitting, E::Hide => Quitting, Nothing;
        quitting_toggle_focused: Quitting, E::Toggle { focused: true } => Quitting, Nothing;
        quitting_toggle_unfocused: Quitting, E::Toggle { focused: false } => Quitting, Nothing;
        quitting_deactivate: Quitting, E::Deactivate => Quitting, Nothing;
        quitting_blurred: Quitting, E::Blurred => Quitting, Nothing;
        quitting_dismissed_restore: Quitting, E::Dismissed { restore: true } => Quitting, Nothing;
        quitting_dismissed_blur: Quitting, E::Dismissed { restore: false } => Quitting, Nothing;
        quitting_destroyed: Quitting, E::Destroyed => Quitting, Nothing;
        quitting_open_failed: Quitting, E::OpenFailed => Quitting, Nothing;
        quitting_quit: Quitting, E::Quit => Quitting, Nothing;
    }
}
