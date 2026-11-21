//! Flashrail's icon in the notification area, there while the setting says so.
//!
//! The tray is the only visible sign that a launcher is running: it has no
//! taskbar button by design, so without it there is nothing to click and no
//! way to tell it apart from not running at all. It comes and goes with
//! `general.show_in_tray`, at start and on every save, and it is the
//! platform's, made and destroyed as a job on the UI thread.
//!
//! A click acts when the button comes up, never on the press as well, or a
//! click would summon and dismiss in one: the left button toggles the
//! launcher, the right one shows the tray menu, which is a window of Flashrail's
//! own drawn by the presenter, so no native menu is ever attached to the icon.

use crate::core::Core;
use crate::platform::TrayButton;

/// The one tray trouble, named once so the row that switches it on and the
/// report that says it did not appear agree about which failure they mean.
pub const TRAY_TROUBLE: &str = "tray";

/// The trouble the presenter raises when the launcher window could not be made.
///
/// While it stands the icon is the only way left to reach Flashrail, so it stays
/// up whatever the setting says.
pub const WINDOW_TROUBLE: &str = "native-launcher";

/// What the icon says when it is pointed at, before anything has gone wrong.
pub const TOOLTIP: &str = "Flashrail";

/// Puts the icon up at start when the preferences want it. Called once, by `Core::start`.
pub fn start(core: &'static Core, wanted: bool) {
    if wanted {
        apply(core, true);
    }
}

/// The launcher's window was made after it could not be: the trouble is over, and the icon,
/// held up while there was no window, goes back to what `general.show_in_tray` says.
pub fn window_back(core: &'static Core) {
    let stood = core.status.all().iter().any(|one| one.id == WINDOW_TROUBLE);
    crate::status::resolved(core, WINDOW_TROUBLE);
    if !stood {
        return;
    }
    // Read on the brain's runtime: the caller is the UI thread, which never waits on the
    // preferences, and a busy lock must not leave the icon up against the setting.
    drop(core.run(async move {
        let wanted = core.prefs.inner.lock().await.general.show_in_tray;
        apply(core, wanted);
    }));
}

/// Shows or hides the icon, on the UI thread.
///
/// Never hidden while the launcher window could not be made: then the icon is
/// the only way left to reach Flashrail, or to quit it.
pub fn apply(core: &'static Core, enabled: bool) {
    core.shell.run_on_main(Box::new(move || {
        let windowless = core.status.all().iter().any(|one| one.id == WINDOW_TROUBLE);
        if !enabled && windowless {
            crate::say!("the tray icon stays: the launcher window could not be made");
        }
        if !enabled && !windowless {
            core.platform.destroy_tray();
            // Turning it off is not a failure to create it, and leaving the
            // report standing would mark the row that had just been used
            // correctly.
            crate::status::resolved(core, TRAY_TROUBLE);
            return;
        }

        if core.platform.tray_exists() {
            crate::status::resolved(core, TRAY_TROUBLE);
            return;
        }

        /*
         * Reported, because the toggle is on and there is nothing there.
         *
         * This is the failure with the least to go on. Flashrail has no taskbar
         * button by design, so with no tray icon a running launcher and a
         * launcher that never started look identical, and the setting that
         * was supposed to produce one still reads as on. It cannot be
         * reported in the tray, which is the thing that failed, so the
         * settings row is the whole of it.
         */
        match core.platform.create_tray(TOOLTIP) {
            Ok(()) => {
                crate::status::resolved(core, TRAY_TROUBLE);
                // The icon was made with its own tooltip, so anything already
                // wrong has just been painted over. Turning the tray on must
                // not be what silences the rest of the surface.
                crate::status::refresh(core);
            }
            Err(err) => crate::status::report(
                core,
                TRAY_TROUBLE,
                format!("Flashrail could not create its notification area icon: {err}"),
                Some("general"),
            ),
        }
    }));
}

/// A click on the icon, its button up: the left toggles the launcher, the right shows the menu.
pub fn clicked(core: &'static Core, button: TrayButton, at: (i32, i32)) {
    match button {
        TrayButton::Left => crate::summon::toggle_main(core, std::time::Instant::now()),
        TrayButton::Right => crate::show_tray_menu(core, at),
        TrayButton::Middle => {}
    }
}
