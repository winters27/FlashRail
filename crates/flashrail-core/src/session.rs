//! When the machine comes back.
//!
//! Windows announces a resume from sleep and an unlocked session by
//! broadcasting a message to every top-level window. Flashrail already owns one that
//! lives for as long as the process does, so this listens on that rather than
//! creating a window and a thread of its own: `SetWindowSubclass` is the
//! documented way to add a handler to somebody else's window procedure, and it
//! costs nothing when no message arrives, which is nearly always.
//!
//! The same window hears `WM_SETTINGCHANGE`, which GPUI's window procedure
//! takes for itself, so the system settings a launcher draws with (less motion,
//! the caret's blink) are read here and announced as [`SystemSettingChanged`].
//!
//! For the machine coming back there is exactly one reason to listen. **A low-level keyboard hook does not
//! survive being taken away**, and Windows takes them away silently around
//! sleep. [`crate::hooks`] is what decides and what puts them back; this is
//! only the part that knows when to ask.
//!
//! ## Two messages that are deliberately not handled here
//!
//! **`WM_DISPLAYCHANGE`.** `P1-10` decided against a handler and that decision
//! still holds, now that having one would be four lines. The launcher is placed
//! on every summon, so a window stranded off-screen by a display change is
//! already recovered by the next summon, and recovered for every cause rather
//! than the one Windows announces. Handling it would also be wrong in the one
//! case it covers, a display change while the launcher is on screen: where the
//! launcher belongs depends on where the cursor was **when it was summoned**,
//! so re-centring on a display change would move it, under the user's hands
//! mid-keyword, to a place they never asked for. It is heard for one thing only:
//! the tray's mark is asked for again, since the notification area's size can
//! change with it.
//!
//! **`WM_DPICHANGED`.** The window layer already handles it, and correctly: the
//! launcher is sized in logical pixels, so Windows resizes it to keep that size
//! when it meets a screen at a different scale. The consequence, that the size
//! read before a move is the size on the old screen, is absorbed by
//! [`crate::placement::centre_for_summon`], which places twice for exactly this
//! reason. A handler here would be a second opinion about a resize already in
//! progress, which is how a window ends up flickering between two positions.

use std::sync::Mutex;

use serde::Serialize;

use crate::core::Core;

/// The system settings a launcher draws with: whether Windows asks for less
/// motion, and how its caret blinks.
///
/// `WM_SETTINGCHANGE` reaches every top-level window, and GPUI's own window
/// procedure takes it, so the watcher in front of it reads these again on each
/// one and publishes [`SystemSettingChanged`] only when one of them differs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemSettings {
    /// Windows' "Animation effects" is off.
    pub reduce_motion: bool,
    /// Each visible or hidden phase of the caret, or `None` when it does not blink.
    pub caret_blink_ms: Option<u32>,
    /// How long after the last keystroke the caret stops blinking, or `None` for never.
    pub caret_timeout_ms: Option<u32>,
}

/// The system settings changed: each value as it reads now.
pub struct SystemSettingChanged;

impl crate::bus::Event for SystemSettingChanged {
    const NAME: &'static str = "flashrail://system-setting-changed";
    type Payload = SystemSettings;
}

/// The system settings as last read, so a broadcast that changed none of them
/// is not news; and the number of the message Windows broadcasts when Explorer starts again,
/// registered by name once the window is watched.
#[derive(Default)]
pub struct Seen {
    settings: Mutex<Option<SystemSettings>>,
    taskbar_created: std::sync::atomic::AtomicU32,
}

impl Seen {
    /// Records `now`, answering whether it differs from what was recorded
    /// before. The first reading is recorded and answers false: nothing was
    /// drawn with another value.
    pub fn changed(&self, now: SystemSettings) -> bool {
        let mut seen = self.settings.lock().unwrap_or_else(|p| p.into_inner());
        let before = seen.replace(now);
        before.is_some_and(|before| before != now)
    }

    /// The last reading, if any was taken.
    pub fn current(&self) -> Option<SystemSettings> {
        *self.settings.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Records the number `TaskbarCreated` was registered as.
    #[cfg(windows)]
    fn registered(&self, message: u32) {
        self.taskbar_created
            .store(message, std::sync::atomic::Ordering::Relaxed);
    }

    /// Whether `message` is Explorer starting again: never the null message, which a window that
    /// registered nothing would otherwise match.
    #[cfg(windows)]
    fn is_taskbar_created(&self, message: u32) -> bool {
        message != 0 && message == self.taskbar_created.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// The system settings as Windows has them now.
#[cfg(windows)]
pub fn read() -> SystemSettings {
    windows_impl::read()
}

#[cfg(not(windows))]
pub fn read() -> SystemSettings {
    SystemSettings::default()
}

/// The settings a launcher draws with: the last reading, or a reading now.
pub fn settings(core: &Core) -> SystemSettings {
    core.system_settings.current().unwrap_or_else(read)
}

/// Starts listening on the window `hwnd` for the machine coming back and for
/// the system settings changing, and answers whether it is listening.
///
/// Called on the thread that owns the window, which `SetWindowSubclass`
/// requires. The window should live as long as the process does: the
/// launcher's does.
#[cfg(windows)]
pub fn watch(core: &'static Core, hwnd: isize) -> bool {
    windows_impl::watch(core, hwnd)
}

#[cfg(not(windows))]
pub fn watch(_core: &'static Core, _hwnd: isize) -> bool {
    false
}

#[cfg(windows)]
mod windows_impl {
    use crate::core::Core;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::RemoteDesktop::{
        WTSRegisterSessionNotification, NOTIFY_FOR_THIS_SESSION,
    };
    use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetCaretBlinkTime, RegisterWindowMessageW, SystemParametersInfoW, PBT_APMRESUMEAUTOMATIC,
        PBT_APMRESUMESUSPEND, SPI_GETCARETTIMEOUT, SPI_GETCLIENTAREAANIMATION,
        SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WM_DEVICECHANGE, WM_DISPLAYCHANGE, WM_DPICHANGED,
        WM_POWERBROADCAST, WM_SETTINGCHANGE, WM_WTSSESSION_CHANGE, WTS_CONSOLE_CONNECT,
        WTS_REMOTE_CONNECT, WTS_SESSION_UNLOCK,
    };
    const DBT_DEVICEARRIVAL: usize = 0x8000;

    use super::{SystemSettingChanged, SystemSettings};

    /// The message Windows broadcasts to every top-level window when Explorer starts again and
    /// makes the notification area new: registered by name, once, as the window is watched.
    fn register_taskbar_created(core: &Core) {
        // SAFETY: a NUL-terminated name that outlives the call.
        let message = unsafe { RegisterWindowMessageW(windows::core::w!("TaskbarCreated")) };
        core.system_settings.registered(message);
    }

    pub(super) fn read() -> SystemSettings {
        let mut animation = windows::core::BOOL(1);
        // SAFETY: reads a BOOL into a local of that size.
        let animated = unsafe {
            SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                Some(&mut animation as *mut _ as *mut core::ffi::c_void),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
        }
        .is_ok();
        let mut timeout = 0u32;
        // SAFETY: reads a DWORD into a local of that size.
        let timed = unsafe {
            SystemParametersInfoW(
                SPI_GETCARETTIMEOUT,
                0,
                Some(&mut timeout as *mut u32 as *mut core::ffi::c_void),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
        }
        .is_ok();
        // SAFETY: takes nothing and returns a number of milliseconds.
        let blink = unsafe { GetCaretBlinkTime() };
        SystemSettings {
            // A reading that failed draws as Windows does by default: with motion.
            reduce_motion: animated && !animation.as_bool(),
            // `INFINITE` is how Windows says the caret does not blink; 0 is a failed read.
            caret_blink_ms: (blink != 0 && blink != u32::MAX).then_some(blink),
            caret_timeout_ms: (timed && timeout != 0 && timeout != u32::MAX).then_some(timeout),
        }
    }

    /// Whether a `WM_SETTINGCHANGE`'s `lParam` is the text "Environment", which is how Windows
    /// says an environment variable (the Path) was changed. Any other area, and none, is not.
    /// At most twelve characters are read, and none past the terminator.
    fn names_environment(lparam: LPARAM) -> bool {
        if lparam.0 == 0 {
            return false;
        }
        const NAME: &str = "Environment";
        let text = lparam.0 as *const u16;
        for (at, wanted) in NAME.encode_utf16().chain([0]).enumerate() {
            // SAFETY: `lParam` of this message is a NUL-terminated string or null; a unit is
            // read only after the ones before it were not the terminator.
            let unit = unsafe { *text.add(at) };
            if !(unit == wanted || (unit < 128 && (unit as u8).eq_ignore_ascii_case(&(wanted as u8)))) {
                return false;
            }
        }
        true
    }

    /// Tells this subclass apart from anybody else's on the same window.
    ///
    /// The pair of the procedure address and this number is the identity
    /// Windows keys a subclass by, so a fixed value here also means installing
    /// twice replaces rather than stacks.
    const ID: usize = 0x5111;

    pub(super) fn watch(core: &'static Core, hwnd: isize) -> bool {
        let hwnd = HWND(hwnd as *mut core::ffi::c_void);

        /*
         * The core rides in the subclass's own data.
         *
         * A window procedure is a bare function pointer, so what it acts on
         * has to reach it without a closure. `SetWindowSubclass` hands the
         * procedure the `usize` it was given at every message, and a core is
         * `'static`, so its address is that number and nothing global is
         * needed.
         */
        let data = core as *const Core as usize;

        // SAFETY: the caller hands over a window of this process on this
        // thread, which is what `SetWindowSubclass` requires, and the
        // procedure defers everything it does not recognise.
        let installed = unsafe { SetWindowSubclass(hwnd, Some(watcher), ID, data) };

        if !installed.as_bool() {
            crate::say!("could not watch for sleep and resume");
            return false;
        }
        // What a later broadcast is compared with.
        core.system_settings.changed(read());
        register_taskbar_created(core);

        /*
         * Unlocking, as well as waking.
         *
         * Power messages cover a machine that really suspended. A laptop on
         * modern standby often does not send them, and coming back to it is a
         * session unlock instead. Both are "the user went away and came back",
         * which is the moment hooks are found missing, so both ask.
         *
         * Nothing unregisters this: the window lives as long as the process and
         * Windows drops the registration with it.
         */
        // SAFETY: registers this process's own window for notifications about
        // its own session.
        if let Err(err) = unsafe { WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION) } {
            crate::say!("could not watch for the session being unlocked: {err}");
        }
        true
    }

    /// Runs before the window's own procedure, for every message it gets.
    ///
    /// **A few messages are looked at (the settings, the display and scale, power and session
    /// changes, and Explorer starting again) and everything else is handed straight on.**
    /// This sits in front of the launcher's whole message stream, including
    /// every paint and every keystroke, so anything it did per message it would
    /// do thousands of times a second.
    unsafe extern "system" fn watcher(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _id: usize,
        data: usize,
    ) -> LRESULT {
        // SAFETY: the arguments are the ones Windows handed in, unchanged.
        let next = || unsafe { DefSubclassProc(hwnd, message, wparam, lparam) };

        // Explorer started again: the tray's icon is added again at the size it had, and the
        // mark is asked for again at the size the new notification area has.
        // SAFETY: as below, the address of a `&'static Core`.
        let core: &'static Core = unsafe { &*(data as *const Core) };
        if core.system_settings.is_taskbar_created(message) {
            core.platform.follow_taskbar();
            return next();
        }

        let woke = match message {
            WM_SETTINGCHANGE => {
                // SAFETY: as below, the address of a `&'static Core`.
                let core: &'static Core = unsafe { &*(data as *const Core) };
                let now = read();
                if core.system_settings.changed(now) {
                    core.bus.publish::<SystemSettingChanged>(now);
                }
                // The taskbar's theme is one of the settings a broadcast announces; the tray's
                // mark follows it here, on the thread that owns the icon.
                core.platform.follow_taskbar();
                // The environment (the Path among it) changed: what WinGet put on it is looked
                // for again. An event, as every install is: nothing polls for it.
                if names_environment(lparam) {
                    core.startup.environment_changed(core);
                }
                return next();
            }
            WM_DISPLAYCHANGE | WM_DPICHANGED => {
                // SAFETY: as above.
                let core: &'static Core = unsafe { &*(data as *const Core) };
                // A display or scale change can change the notification area's size; the tray's
                // mark is asked for again at it. Nothing else moves here (see the module note).
                core.platform.follow_taskbar();
                return next();
            }
            WM_DEVICECHANGE => {
                if wparam.0 == DBT_DEVICEARRIVAL {
                    // SAFETY: as above, the address of a `&'static Core`.
                    let core: &'static Core = unsafe { &*(data as *const Core) };
                    core.recording.device_arrived(core);
                }
                return next();
            }
            WM_POWERBROADCAST => {
                let event = wparam.0 as u32;

                /*
                 * Both resume events, because which one arrives depends on how
                 * the machine went to sleep.
                 *
                 * `PBT_APMRESUMESUSPEND` says a person is here; the automatic
                 * one also fires when the machine woke itself for a scheduled
                 * task. Acting on both is right: a hook Windows removed is gone
                 * whether or not anybody is at the keyboard, and putting it back
                 * before they sit down is the whole point.
                 */
                event == PBT_APMRESUMEAUTOMATIC || event == PBT_APMRESUMESUSPEND
            }
            // A reconnect, at the console or from a remote client, is a return too: the check
            // puts the hook back on a new thread, so the Windows-key watcher starts it idle.
            WM_WTSSESSION_CHANGE => matches!(
                wparam.0 as u32,
                WTS_SESSION_UNLOCK | WTS_REMOTE_CONNECT | WTS_CONSOLE_CONNECT
            ),
            _ => return next(),
        };

        if !woke {
            return next();
        }

        // SAFETY: `watch` installed this subclass with the address of a
        // `&'static Core`, and nothing else installs it under this id.
        let core: &'static Core = unsafe { &*(data as *const Core) };
        crate::say!("the machine came back, checking the keyboard hooks");
        crate::hooks::check(core, crate::hooks::Cause::Woke);

        next()
    }
}

#[cfg(test)]
mod tests {
    use super::{Seen, SystemSettings};

    /// The first reading is recorded as news to nobody; after it, only a reading that
    /// differs is a change, and each one becomes what the next is compared with.
    #[test]
    fn a_reading_is_a_change_only_when_it_differs_from_the_last() {
        let seen = Seen::default();
        let calm = SystemSettings {
            reduce_motion: true,
            caret_blink_ms: Some(530),
            caret_timeout_ms: Some(5_000),
        };
        let lively = SystemSettings {
            reduce_motion: false,
            ..calm
        };
        assert_eq!(seen.current(), None);
        assert!(!seen.changed(calm), "the first reading is no change");
        assert!(!seen.changed(calm), "the same reading again is no change");
        assert!(seen.changed(lively), "less motion turned off is a change");
        assert_eq!(seen.current(), Some(lively));
        assert!(!seen.changed(lively));
        let steady = SystemSettings {
            caret_blink_ms: None,
            ..lively
        };
        assert!(
            seen.changed(steady),
            "a caret that stopped blinking is a change"
        );
    }
}
