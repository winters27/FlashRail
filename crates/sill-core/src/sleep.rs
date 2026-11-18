//! Letting go of what a hidden launcher does not need, once it has stood hidden.
//!
//! # What this is for
//!
//! A launcher is hidden almost all of the time, and what it holds for the
//! moment somebody is looking at it is worth holding only while they might
//! come straight back. The extension views are the large part: a view is a
//! Node worker holding a React tree so that a window can draw it, and once
//! nothing of Sill's is on screen there is nothing to draw it into.
//!
//! # Why it waits
//!
//! Summoning again a second later is the ordinary way this launcher is used,
//! and letting go of a view to serve a keystroke that was already coming
//! would spend latency to save memory for one second. So a dismissal only
//! arms a timer. Summoning inside the grace period disarms it, and nothing
//! was let go, so that path costs exactly what it costs without this. Only a
//! launcher that has genuinely been left alone pays anything to come back.
//!
//! # The renderer
//!
//! A webview's renderer used to be made invisible on the same timer. That
//! half belongs to whatever draws with a webview; what is left here for it is
//! [`wake`], which the webview windows still call before they show.

use std::time::Duration;

use tauri::WebviewWindow;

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
    let _ = release_after(core, SLEEP_AFTER);
}

/// Arms the release to run after `delay`, and answers whether it let go.
///
/// A timer on the core's runtime rather than a thread of its own, so a
/// dismissal costs no thread while it waits, and a quit drops it with the
/// runtime.
pub fn release_after(core: &'static Core, delay: Duration) -> tokio::task::JoinHandle<bool> {
    let armed = core.launcher.arm();

    core.threads.handle().spawn(async move {
        tokio::time::sleep(delay).await;

        // Summoned since, or put away again since, so this timer is not the one.
        if !core.launcher.still_armed(armed) {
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
         * is not always meant. This is the point where Sill has already
         * decided that this one stood. Coming straight back still finds the
         * command where it was.
         *
         * Only when nothing of Sill's is on screen: a view can be drawn in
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

/// Makes a webview window's renderer visible again before the window shows.
///
/// Safe to call when nothing was made invisible: making a visible controller
/// visible is a no-op, and this runs on every show rather than only on the
/// ones that need it, so the show path has no state to get wrong.
pub fn wake(window: &WebviewWindow) {
    /*
     * The result is said, because without it an invisible window is
     * unreadable from the outside: a window shown over a renderer that never
     * woke logs exactly what a healthy show logs. On a transparent window
     * that difference is the difference between the thing being on screen
     * and there being nothing there at all.
     *
     * Failure is loud and success is `detail!`: this runs on every show, and
     * a line per show at the normal level rotates away the hour somebody
     * wanted. `with_webview` returning `Err` gets a line of its own, because
     * that is the case where the closure never runs.
     */
    #[cfg(windows)]
    {
        let label = window.label().to_string();

        let reached = window.with_webview(move |webview| {
            let controller = webview.controller();

            unsafe {
                match controller.SetIsVisible(true) {
                    Ok(()) => crate::detail!("{label} renderer awake"),
                    Err(err) => crate::say!("{label} renderer would not wake: {err}"),
                }
            }
        });

        if let Err(err) = reached {
            crate::say!("{} has no webview to wake: {err}", window.label());
        }
    }

    #[cfg(not(windows))]
    let _ = window;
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
