//! Letting go of what a hidden launcher does not need, once it has stood hidden.
//!
//! # What this is for
//!
//! A launcher is hidden almost all of the time, and what it holds for the
//! moment somebody is looking at it is worth holding only while they might
//! come straight back. The extension views are the large part: a view is a
//! Node worker holding a React tree so that a window can draw it, and once
//! nothing of Flashrail's is on screen there is nothing to draw it into.
//!
//! # Why it waits
//!
//! Summoning again a second later is the ordinary way this launcher is used,
//! and letting go of a view to serve a keystroke that was already coming
//! would spend latency to save memory for one second. So a dismissal only
//! arms a timer. Summoning inside the grace period disarms it, and nothing
//! was let go, so that path costs exactly what it costs without this. Only a
//! launcher that has genuinely been left alone pays anything to come back.

use std::time::Duration;

use crate::core::Core;

/// How long a dismissal has to stand before the views are let go.
///
/// Long enough that using the launcher in bursts never touches it, short
/// enough that walking away from the machine reclaims the memory while the
/// person is still walking.
pub const SLEEP_AFTER: Duration = Duration::from_secs(20);

/// Arms the release. Called on every dismissal, returns immediately.
///
/// Only the newest timer acts: arming again, or summoning, disarms the ones
/// before it, so a dismissal followed by a summon inside the grace period lets
/// go of nothing.
pub fn sleep_soon(core: &'static Core) {
    let task = release_after(core, core.launcher.release_after());
    core.launcher.releasing(task.abort_handle());
}

/// Arms the release to run after `delay`, and answers whether it let go.
///
/// A timer on the core's runtime rather than a thread of its own, so a
/// dismissal costs no thread while it waits, and a quit drops it with the
/// runtime.
pub fn release_after(core: &'static Core, delay: Duration) -> tokio::task::JoinHandle<bool> {
    release_when(core, async move { tokio::time::sleep(delay).await })
}

/// [`release_after`], whose release comes when `until` ends and not after a time: the seam
/// that lets a case end the wait after the call it must not race, instead of racing a timer to it.
pub fn release_when(
    core: &'static Core,
    until: impl std::future::Future<Output = ()> + Send + 'static,
) -> tokio::task::JoinHandle<bool> {
    let armed = core.launcher.arm();

    core.threads.handle().spawn(async move {
        until.await;

        // Summoned since, or put away again since, so this timer is not the one.
        if !core.launcher.still_armed(armed) {
            return false;
        }

        // An extension still waits on a person, for its question or its picker: its view is
        // kept, and the release is armed again when the last of them ends (`waited_on`).
        if extension_waits(core) {
            return false;
        }

        /*
         * And the extension views go with it.
         *
         * Until there was a timer here, the only thing that ever noticed was
         * the host's five minute idle sweep: dismissing the launcher by
         * clicking away left a worker, and the whole Node process behind it,
         * resident for the rest of those five minutes.
         *
         * Here rather than at the moment of the dismissal, because a dismissal
         * is not always meant. This is the point where Flashrail has already
         * decided that this one stood. Coming straight back still finds the
         * command where it was.
         *
         * Only when nothing of Flashrail's is on screen: a view can be drawn in
         * another window than the launcher.
         */
        if core.shell.anything_visible() {
            return false;
        }

        // `release_views` waits on the host for a bounded time, so it waits
        // where waiting is allowed.
        tokio::task::spawn_blocking(move || crate::host::release_views(core))
            .await
            .is_ok()
    })
}

/// Whether an extension waits on a person: a question it asked, or a picker its form opened.
pub fn extension_waits(core: &Core) -> bool {
    core.questions.an_extension_waits() || core.pickers.count() > 0
}

/// Something an extension waited on a person for has ended: with nothing else waiting, the
/// release a hide arms is armed again, since the one that hide armed found the extension waiting
/// and let go of nothing. Armed whether the launcher shows or not: the release lets go only once
/// nothing of Flashrail's is on screen, and a summon disarms it.
pub fn waited_on(core: &'static Core) {
    if extension_waits(core) {
        return;
    }
    sleep_soon(core);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The grace period is the whole reason this is safe to turn on: bursts of
    /// use must never reach the release at all.
    #[test]
    fn dismissing_and_summoning_again_never_suspends() {
        assert!(
            SLEEP_AFTER >= Duration::from_secs(10),
            "a grace period shorter than a pause for thought lets go of a view \
             between two keystrokes of the same task"
        );
    }
}
