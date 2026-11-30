//! The windows on the desktop, as things Flashrail can find and act on.
//!
//! Nothing here runs unless somebody asks. There is no watcher and no timer: a
//! reading is taken when the launcher is shown and while somebody is typing
//! into it, and never while Flashrail is closed. Keeping a live model of the
//! desktop up to date would mean a shell hook and a stream of events for a
//! question nobody is asking most of the time, which rule 23 rules out.
//!
//! **What is asked for is never waited for.** The last reading is held in a
//! `state::Fresh`, and [`recent_records`] hands back whatever is in it and
//! starts the next reading behind the caller. See that function for why.
//!
//! **The one thing here that is not Win32 is the cloaked windows.** A window
//! on another virtual desktop looks exactly like a suspended store
//! application from Win32's side, and telling them apart is a question for
//! `desktops`, which is COM.
//!
//! ## What an enumeration actually costs
//!
//! Measured on 2026-09-03: a list of **sixteen** windows with one cloaked among
//! them is 2.9 to 5.5 ms in a debug build, of which 1 to 2 ms is the desktop
//! question, and asking about no cloaked windows at all is under a microsecond.
//!
//! That number was read as "a few hundred microseconds of synchronous Win32,
//! cheap enough to do on a keystroke". **It does not generalise, because the
//! cost is per window and sixteen is a quiet desktop.** Measured again on
//! 2026-09-16 on a desktop with **276 top-level windows**: about **400 ms** for
//! one enumeration, in a release build. Doing that on a keystroke took the
//! median keystroke to 151 ms and the worst to 909 ms.
//!
//! So: a cost that is linear in something the machine owns rather than
//! something Flashrail owns is not a constant, and a measurement of it is only ever
//! a measurement of the machine it was taken on.
//!
//! The layout arithmetic is separate from the Win32 calls on purpose. Where a
//! window should go is the part with judgement in it and the part that can be
//! wrong; it is pure functions over rectangles, tested without a desktop.

use serde::{Deserialize, Serialize};

use crate::core::Core;
use crate::threads::Writes;

/// A rectangle in virtual-screen coordinates.
///
/// Virtual-screen, so it is signed: a monitor to the left of the primary one
/// has negative x, and a layout that assumes otherwise puts every window on
/// the wrong display.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub const fn right(&self) -> i32 {
        self.x + self.width
    }

    pub const fn bottom(&self) -> i32 {
        self.y + self.height
    }

    /// Whether the two overlap at all.
    pub const fn meets(&self, other: &Rect) -> bool {
        self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }

    /// How much of `self` lies inside `other`, in pixels.
    ///
    /// Used to decide which monitor a window is "on" when it straddles two.
    pub fn overlap(&self, other: &Rect) -> i64 {
        let width = (self.right().min(other.right()) - self.x.max(other.x)).max(0) as i64;
        let height = (self.bottom().min(other.bottom()) - self.y.max(other.y)).max(0) as i64;
        width * height
    }
}

/// One top-level window.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Window {
    /// The window handle, as a number.
    ///
    /// Meaningful only while the window lives and only on this machine, so it
    /// is never persisted. Every operation revalidates it, because a handle
    /// can be reused by a different window after the first one closes and
    /// acting on a stale one would act on a stranger.
    pub id: isize,
    pub title: String,
    /// What a person calls the application, from its executable.
    pub app: String,
    pub app_path: String,
    pub pid: u32,
    pub minimized: bool,
    pub maximized: bool,
    /// Where the window appears, as the user sees it. See [`frame`].
    pub rect: Rect,
    /// Index into [`monitors`].
    pub monitor: usize,
    /// Whether this window is on a virtual desktop other than the one on
    /// screen.
    ///
    /// Such a window is cloaked, which is why the list did not have it at all
    /// until `desktops` could tell the two kinds of cloaked window apart. It
    /// is listed now, and this is what lets a row say so rather than offering
    /// what looks like an ordinary window and then switching the whole desktop
    /// out from under somebody.
    pub elsewhere: bool,
    /// Which desktop that is, as Task View numbers them.
    ///
    /// Only ever set when `elsewhere` is, and `None` even then on a Windows
    /// build Flashrail may not read the desktop order from. The row says "on
    /// another desktop" in that case, which is the useful half and the half
    /// that needs nothing undocumented.
    pub desktop: Option<usize>,
}

/// One display.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Monitor {
    pub index: usize,
    /// The whole display.
    pub full: Rect,
    /// The display minus the taskbar and any other appbar.
    ///
    /// This is what windows are laid out against. Using `full` puts the bottom
    /// of every window behind the taskbar.
    pub work: Rect,
    pub primary: bool,
}

/// Where a window can be sent.
///
/// Named positions rather than free rectangles because these are what a person
/// asks for. A free rectangle is still available through [`place`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Slot {
    Left,
    Right,
    Top,
    Bottom,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    FirstThird,
    CenterThird,
    LastThird,
    FirstTwoThirds,
    LastTwoThirds,
    Center,
    Fill,
}

impl Slot {
    /// Everything a menu offers, in the order it reads.
    pub const ALL: [Slot; 15] = [
        Slot::Left,
        Slot::Right,
        Slot::Top,
        Slot::Bottom,
        Slot::TopLeft,
        Slot::TopRight,
        Slot::BottomLeft,
        Slot::BottomRight,
        Slot::FirstThird,
        Slot::CenterThird,
        Slot::LastThird,
        Slot::FirstTwoThirds,
        Slot::LastTwoThirds,
        Slot::Center,
        Slot::Fill,
    ];

    pub const fn title(self) -> &'static str {
        match self {
            Slot::Left => "Left Half",
            Slot::Right => "Right Half",
            Slot::Top => "Top Half",
            Slot::Bottom => "Bottom Half",
            Slot::TopLeft => "Top Left Quarter",
            Slot::TopRight => "Top Right Quarter",
            Slot::BottomLeft => "Bottom Left Quarter",
            Slot::BottomRight => "Bottom Right Quarter",
            Slot::FirstThird => "First Third",
            // Not "Centre Third". The action panel filters by substring and
            // draws these in this order, so that name sat above "Centre" and
            // typing the word selected the third rather than the centre.
            // "First, Middle, Last" reads as the trio it is anyway.
            Slot::CenterThird => "Middle Third",
            Slot::LastThird => "Last Third",
            Slot::FirstTwoThirds => "First Two Thirds",
            Slot::LastTwoThirds => "Last Two Thirds",
            Slot::Center => "Centre",
            Slot::Fill => "Fill Screen",
        }
    }

    /// The stable id an action and a binding refer to it by.
    pub const fn id(self) -> &'static str {
        match self {
            Slot::Left => "left",
            Slot::Right => "right",
            Slot::Top => "top",
            Slot::Bottom => "bottom",
            Slot::TopLeft => "topLeft",
            Slot::TopRight => "topRight",
            Slot::BottomLeft => "bottomLeft",
            Slot::BottomRight => "bottomRight",
            Slot::FirstThird => "firstThird",
            Slot::CenterThird => "centerThird",
            Slot::LastThird => "lastThird",
            Slot::FirstTwoThirds => "firstTwoThirds",
            Slot::LastTwoThirds => "lastTwoThirds",
            Slot::Center => "center",
            Slot::Fill => "fill",
        }
    }

    /// The action id a binding and the action panel refer to it by.
    ///
    /// Spelled out rather than built from [`Self::id`] because the trait wants
    /// a `&'static str` and there is nowhere to keep a built one. The two are
    /// held in step by a test rather than by construction, which is the trade
    /// being made here and the reason that test exists.
    pub const fn action_id(self) -> &'static str {
        match self {
            Slot::Left => "flashrail.window.snap.left",
            Slot::Right => "flashrail.window.snap.right",
            Slot::Top => "flashrail.window.snap.top",
            Slot::Bottom => "flashrail.window.snap.bottom",
            Slot::TopLeft => "flashrail.window.snap.topLeft",
            Slot::TopRight => "flashrail.window.snap.topRight",
            Slot::BottomLeft => "flashrail.window.snap.bottomLeft",
            Slot::BottomRight => "flashrail.window.snap.bottomRight",
            Slot::FirstThird => "flashrail.window.snap.firstThird",
            Slot::CenterThird => "flashrail.window.snap.centerThird",
            Slot::LastThird => "flashrail.window.snap.lastThird",
            Slot::FirstTwoThirds => "flashrail.window.snap.firstTwoThirds",
            Slot::LastTwoThirds => "flashrail.window.snap.lastTwoThirds",
            Slot::Center => "flashrail.window.snap.center",
            Slot::Fill => "flashrail.window.snap.fill",
        }
    }

    pub fn from_id(id: &str) -> Option<Slot> {
        Slot::ALL.into_iter().find(|slot| slot.id() == id)
    }
}

/// Where a slot puts a window on a given work area.
///
/// **Halves and thirds are computed so they tile exactly.** Taking the floor
/// of a third three times leaves up to two pixels of desktop showing down the
/// right-hand edge, which is the kind of thing that looks like a rendering bug
/// rather than arithmetic. Each division ends at the next boundary rather than
/// carrying its own width, so the last one absorbs the remainder.
pub fn slot_rect(slot: Slot, work: Rect) -> Rect {
    let half_w = work.width / 2;
    let half_h = work.height / 2;
    let third = work.width / 3;
    let two_thirds = (work.width * 2) / 3;

    match slot {
        Slot::Left => Rect::new(work.x, work.y, half_w, work.height),
        Slot::Right => Rect::new(work.x + half_w, work.y, work.width - half_w, work.height),
        Slot::Top => Rect::new(work.x, work.y, work.width, half_h),
        Slot::Bottom => Rect::new(work.x, work.y + half_h, work.width, work.height - half_h),
        Slot::TopLeft => Rect::new(work.x, work.y, half_w, half_h),
        Slot::TopRight => Rect::new(work.x + half_w, work.y, work.width - half_w, half_h),
        Slot::BottomLeft => Rect::new(work.x, work.y + half_h, half_w, work.height - half_h),
        Slot::BottomRight => Rect::new(
            work.x + half_w,
            work.y + half_h,
            work.width - half_w,
            work.height - half_h,
        ),
        Slot::FirstThird => Rect::new(work.x, work.y, third, work.height),
        Slot::CenterThird => Rect::new(work.x + third, work.y, two_thirds - third, work.height),
        Slot::LastThird => Rect::new(
            work.x + two_thirds,
            work.y,
            work.width - two_thirds,
            work.height,
        ),
        Slot::FirstTwoThirds => Rect::new(work.x, work.y, two_thirds, work.height),
        Slot::LastTwoThirds => Rect::new(work.x + third, work.y, work.width - third, work.height),
        // Two thirds of the work area, centred. A "centre" that kept the
        // window's own size would do nothing at all to a maximized window,
        // which is the state people most often want out of.
        Slot::Center => {
            let width = (work.width * 2) / 3;
            let height = (work.height * 2) / 3;
            Rect::new(
                work.x + (work.width - width) / 2,
                work.y + (work.height - height) / 2,
                width,
                height,
            )
        }
        Slot::Fill => work,
    }
}

// ---------------------------------------------------------------- Windows

#[cfg(windows)]
mod platform {
    use super::{Monitor, Rect, Window};

    use windows::core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
    use windows::Win32::Graphics::Dwm::{
        DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
    };
    use windows::Win32::Graphics::Gdi::{
        EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetAncestor, GetWindowLongPtrW, GetWindowPlacement, GetWindowRect,
        GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsWindow, IsWindowVisible,
        PostMessageW, SetWindowPos, ShowWindow, GA_ROOTOWNER, GWL_EXSTYLE, HWND_TOP,
        MONITORINFOF_PRIMARY, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_MINIMIZE,
        SW_RESTORE, SW_SHOWMAXIMIZED, SW_SHOWMINIMIZED, WINDOWPLACEMENT, WM_CLOSE,
        WS_EX_TOOLWINDOW,
    };

    fn hwnd_of(id: isize) -> HWND {
        HWND(id as *mut core::ffi::c_void)
    }

    fn rect_of(r: RECT) -> Rect {
        Rect::new(r.left, r.top, r.right - r.left, r.bottom - r.top)
    }

    /// Every window the user would consider a window.
    ///
    /// This is the Alt-Tab rule, and every clause earns its place:
    ///
    /// - Visible, and with a title. A window with no caption is not something
    ///   anyone is looking for by name.
    /// - Not a tool window. `WS_EX_TOOLWINDOW` is how an application says "this
    ///   is a palette, not a document".
    /// - Its own root owner. Otherwise every modal dialog and every owned popup
    ///   appears as a peer of the window it belongs to.
    /// - **Cloaked, which is two different things.** This is the clause
    ///   everyone forgets. A suspended store application leaves behind a
    ///   window that is visible, titled, non-tool and its own owner, and is
    ///   not on screen at all. Without this the list fills with ghosts, and
    ///   worse, focusing one does nothing and looks like Flashrail is broken.
    ///
    ///   **A window on another virtual desktop is cloaked in exactly the same
    ///   way**, and dropping it was throwing away a window somebody may well
    ///   want: switching to it works, because Windows changes desktop to show
    ///   it. So this returns which of the two it is rather than a yes or no,
    ///   and `list` asks `desktops` about the cloaked ones only. See
    ///   [`Listable`].
    fn is_listable(hwnd: HWND) -> Listable {
        // SAFETY: every call takes a window handle and returns a value; the
        // handle came from EnumWindows and is checked by Windows itself.
        unsafe {
            if !IsWindowVisible(hwnd).as_bool() {
                return Listable::No;
            }

            if GetWindowTextLengthW(hwnd) == 0 {
                return Listable::No;
            }

            let extended = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
            if extended & WS_EX_TOOLWINDOW.0 != 0 {
                return Listable::No;
            }

            if GetAncestor(hwnd, GA_ROOTOWNER) != hwnd {
                return Listable::No;
            }

            let mut cloaked = 0u32;
            let read = DwmGetWindowAttribute(
                hwnd,
                DWMWA_CLOAKED,
                &mut cloaked as *mut _ as *mut core::ffi::c_void,
                std::mem::size_of::<u32>() as u32,
            );

            // An error means DWM has nothing to say about this window, which
            // is not the same as it being cloaked.
            if read.is_ok() && cloaked != 0 {
                return Listable::Cloaked;
            }

            Listable::Yes
        }
    }

    /// What the Alt-Tab rule made of a window.
    ///
    /// Three answers rather than two, because "cloaked" is the one that used
    /// to be folded into "no" and is really "ask somebody else". Deciding it
    /// here would mean a COM call for every window on the desktop on every
    /// keystroke; deciding it in `list` means one call for the handful that
    /// are cloaked, and none at all on a machine where nothing is.
    #[derive(PartialEq, Eq)]
    enum Listable {
        Yes,
        No,
        Cloaked,
    }

    fn title_of(hwnd: HWND) -> String {
        // SAFETY: the buffer is sized from the length Windows just reported,
        // plus room for the terminator it writes.
        unsafe {
            let length = GetWindowTextLengthW(hwnd);
            if length <= 0 {
                return String::new();
            }

            let mut buffer = vec![0u16; length as usize + 1];
            let written = GetWindowTextW(hwnd, &mut buffer);
            String::from_utf16_lossy(&buffer[..written as usize])
        }
    }

    /// Where the window appears, rather than where Win32 says it is.
    ///
    /// Since Windows 10, `GetWindowRect` includes an invisible resize border
    /// several pixels wide on the left, right and bottom. Laying two windows
    /// out side by side using those numbers leaves a visible gap between them
    /// and a gap at the screen edge, which is the single most common way
    /// window management on this platform looks subtly wrong. DWM's extended
    /// frame bounds are what the user actually sees.
    fn frame(hwnd: HWND) -> Option<Rect> {
        // SAFETY: the out parameter is a correctly sized RECT and the size is
        // taken from the type.
        unsafe {
            let mut bounds = RECT::default();
            let read = DwmGetWindowAttribute(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                &mut bounds as *mut _ as *mut core::ffi::c_void,
                std::mem::size_of::<RECT>() as u32,
            );

            if read.is_ok() {
                return Some(rect_of(bounds));
            }

            let mut raw = RECT::default();
            GetWindowRect(hwnd, &mut raw).ok()?;
            Some(rect_of(raw))
        }
    }

    /// How far the real window extends past what the user sees, per edge.
    ///
    /// Added back when placing, so asking for the left half puts the *visible*
    /// edge on the screen edge rather than a few pixels in.
    fn shadow(hwnd: HWND) -> (i32, i32, i32, i32) {
        // SAFETY: both calls fill a RECT that is sized correctly here.
        unsafe {
            let mut raw = RECT::default();
            if GetWindowRect(hwnd, &mut raw).is_err() {
                return (0, 0, 0, 0);
            }

            let mut visible = RECT::default();
            let read = DwmGetWindowAttribute(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                &mut visible as *mut _ as *mut core::ffi::c_void,
                std::mem::size_of::<RECT>() as u32,
            );

            if read.is_err() {
                return (0, 0, 0, 0);
            }

            (
                visible.left - raw.left,
                visible.top - raw.top,
                raw.right - visible.right,
                raw.bottom - visible.bottom,
            )
        }
    }

    /// The two lists an enumeration fills: the windows on this desktop, and
    /// the cloaked ones still to be asked about.
    #[derive(Default)]
    struct Seen {
        here: Vec<isize>,
        cloaked: Vec<isize>,
    }

    unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: the pointer is the Seen passed in by `list` below, which
        // outlives the enumeration because EnumWindows is synchronous.
        let found = unsafe { &mut *(lparam.0 as *mut Seen) };

        if is_ours(hwnd) {
            return BOOL(1);
        }

        match is_listable(hwnd) {
            Listable::Yes => found.here.push(hwnd.0 as isize),
            Listable::Cloaked => found.cloaked.push(hwnd.0 as isize),
            Listable::No => {}
        }

        BOOL(1)
    }

    /// Whether a window belongs to Flashrail itself.
    ///
    /// Excluded, because the launcher is in front whenever this runs. A
    /// switcher that lists the switcher is offering to switch to where you
    /// already are, and it would sit at the top of the list doing it, since
    /// enumeration is in Z-order and Flashrail is the frontmost window.
    fn is_ours(hwnd: HWND) -> bool {
        let mut pid = 0u32;
        // SAFETY: fills a u32 declared here.
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        pid == std::process::id()
    }

    /// Every window, frontmost first.
    ///
    /// **The order is the answer to "which window did I use last".**
    /// `EnumWindows` walks the Z-order from the top down, and for top-level
    /// windows that is what recency means on this platform. There is no
    /// separate list to keep, no hook to install and nothing to persist, so
    /// the switcher gets Alt-Tab's ordering for free by not sorting.
    pub fn list() -> Vec<Window> {
        let mut seen = Seen::default();

        // SAFETY: the callback matches the required signature and the pointer
        // points at a live Seen for the duration of this synchronous call.
        unsafe {
            let _ = EnumWindows(Some(collect), LPARAM(&mut seen as *mut Seen as isize));
        }

        let displays = monitors();
        let mut windows: Vec<Window> = seen
            .here
            .into_iter()
            .filter_map(|id| describe(id, &displays, None))
            .collect();

        /*
         * The windows on other desktops go last, and that is not tidiness.
         *
         * The order of this list is the answer to "which window did I use
         * last", because EnumWindows walks the Z-order. A window on a desktop
         * that is not on screen is, by definition, not the one just used, so
         * it belongs behind every window that is here. Interleaving them by
         * Z-order would put a window from another desktop above the one the
         * person was looking at a second ago.
         */
        windows.extend(
            crate::desktops::elsewhere(&seen.cloaked)
                .into_iter()
                .filter_map(|(id, desktop)| describe(id, &displays, Some(desktop))),
        );

        windows
    }

    pub fn find(id: isize) -> Option<Window> {
        // Asked rather than assumed. `find` is what every window action reads
        // its subject through, including one reached from a row that was built
        // while the window was somewhere else.
        //
        // Only the flag, never the number: a number costs the whole ordered
        // list, and nothing acting on a single window has ever needed one.
        let elsewhere = crate::desktops::on_current(id) == Some(false);
        describe(id, &monitors(), elsewhere.then_some(None))
    }

    /// Builds one window.
    ///
    /// `elsewhere` is `None` for a window on the desktop being looked at, and
    /// `Some(number)` for one that is not, where the number is absent on a
    /// Windows the desktop order may not be read from. Two levels of option
    /// rather than a bool and a number, so the impossible fourth case, a
    /// numbered desktop for a window that is right here, cannot be written.
    fn describe(
        id: isize,
        displays: &[Monitor],
        elsewhere: Option<Option<usize>>,
    ) -> Option<Window> {
        let hwnd = hwnd_of(id);

        // SAFETY: handle-taking calls only. IsWindow is what makes the rest
        // safe against a handle whose window has closed since enumeration.
        unsafe {
            if !IsWindow(Some(hwnd)).as_bool() {
                return None;
            }

            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));

            let mut placement = WINDOWPLACEMENT {
                length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
                ..Default::default()
            };
            let placed = GetWindowPlacement(hwnd, &mut placement).is_ok();

            let rect = frame(hwnd)?;
            let app = crate::dictation::context::of_pid(pid);

            Some(Window {
                id,
                title: title_of(hwnd),
                app: app
                    .as_ref()
                    .map(|a| a.name.clone())
                    .unwrap_or_else(|| "Unknown".to_string()),
                app_path: app.map(|a| a.path).unwrap_or_default(),
                pid,
                minimized: placed && placement.showCmd == SW_SHOWMINIMIZED.0 as u32,
                maximized: placed && placement.showCmd == SW_SHOWMAXIMIZED.0 as u32,
                rect,
                monitor: nearest(rect, displays),
                elsewhere: elsewhere.is_some(),
                desktop: elsewhere.flatten(),
            })
        }
    }

    /// Which display a rectangle mostly sits on.
    ///
    /// By overlap area rather than by its top-left corner: a window dragged so
    /// that only its title bar is on the left monitor belongs to the right one
    /// as far as anybody looking at it is concerned.
    fn nearest(rect: Rect, displays: &[Monitor]) -> usize {
        displays
            .iter()
            .max_by_key(|monitor| rect.overlap(&monitor.full))
            .map(|monitor| monitor.index)
            .unwrap_or(0)
    }

    unsafe extern "system" fn gather(
        handle: HMONITOR,
        _dc: HDC,
        _clip: *mut RECT,
        lparam: LPARAM,
    ) -> BOOL {
        // SAFETY: the pointer is the Vec passed in by `monitors`, live for the
        // duration of this synchronous call.
        let found = unsafe { &mut *(lparam.0 as *mut Vec<Monitor>) };

        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };

        // SAFETY: cbSize is set as the API requires.
        if unsafe { GetMonitorInfoW(handle, &mut info) }.as_bool() {
            found.push(Monitor {
                index: found.len(),
                full: rect_of(info.rcMonitor),
                work: rect_of(info.rcWork),
                primary: info.dwFlags & MONITORINFOF_PRIMARY != 0,
            });
        }

        BOOL(1)
    }

    pub fn monitors() -> Vec<Monitor> {
        let mut found: Vec<Monitor> = Vec::new();

        // SAFETY: the callback matches the required signature and the pointer
        // points at a live Vec for this synchronous call.
        unsafe {
            let _ = EnumDisplayMonitors(
                None,
                None,
                Some(gather),
                LPARAM(&mut found as *mut Vec<Monitor> as isize),
            );
        }

        found
    }

    /// The display a window is on, for laying it out.
    pub fn monitor_of(id: isize) -> Option<Monitor> {
        let displays = monitors();
        let window = describe(id, &displays, None)?;
        displays.into_iter().nth(window.monitor)
    }

    fn alive(id: isize) -> Result<HWND, String> {
        let hwnd = hwnd_of(id);
        // SAFETY: takes a handle, returns a bool, dereferences nothing.
        if unsafe { IsWindow(Some(hwnd)) }.as_bool() {
            Ok(hwnd)
        } else {
            Err("that window has closed".to_string())
        }
    }

    pub fn focus(id: isize) -> Result<(), String> {
        let hwnd = alive(id)?;

        // A minimized window cannot take focus. Restoring first is what makes
        // "switch to this" work from the switcher, which is the whole point of
        // listing minimized windows at all.
        // SAFETY: the handle is checked live directly above.
        unsafe {
            let mut placement = WINDOWPLACEMENT {
                length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
                ..Default::default()
            };
            if GetWindowPlacement(hwnd, &mut placement).is_ok()
                && placement.showCmd == SW_SHOWMINIMIZED.0 as u32
            {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
        }

        crate::summon::force_foreground(hwnd);
        Ok(())
    }

    /// Asks the window to close, the same way its own close button does.
    ///
    /// `WM_CLOSE`, never `TerminateProcess`: the application gets to run its
    /// shutdown, and gets to put up "save changes?" if there is unsaved work.
    /// A launcher that can silently discard somebody's document is not one
    /// anybody should install.
    pub fn close(id: isize) -> Result<(), String> {
        let hwnd = alive(id)?;

        // SAFETY: posts a message to a live window and returns immediately.
        unsafe {
            PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0))
                .map_err(|err| format!("that window would not close: {err}"))
        }
    }

    pub fn minimize(id: isize) -> Result<(), String> {
        let hwnd = alive(id)?;
        // SAFETY: the handle is checked live directly above.
        unsafe {
            let _ = ShowWindow(hwnd, SW_MINIMIZE);
        };
        Ok(())
    }

    /// Whether a window is pinned above the others.
    pub fn is_on_top(id: isize) -> bool {
        use windows::Win32::UI::WindowsAndMessaging::{GetWindowLongPtrW, WS_EX_TOPMOST};

        let Ok(hwnd) = alive(id) else {
            return false;
        };

        // SAFETY: the handle is checked live directly above.
        let style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32;
        style & WS_EX_TOPMOST.0 != 0
    }

    /// Pins a window above the others, or stops.
    ///
    /// A toggle rather than two actions because the answer is a fact about the
    /// window that can be read, so a single row can say which way it will go.
    /// Two rows would mean one of them is always the wrong one to press.
    pub fn set_on_top(id: isize, on: bool) -> Result<(), String> {
        use windows::Win32::UI::WindowsAndMessaging::{HWND_NOTOPMOST, HWND_TOPMOST};

        let hwnd = alive(id)?;

        // Position and size are left alone: this changes only where the window
        // sits in the stack, so `SWP_NOMOVE | SWP_NOSIZE` and the zero
        // rectangle below are never read.
        //
        // SAFETY: the handle is checked live directly above and the flags are
        // valid for this call.
        unsafe {
            SetWindowPos(
                hwnd,
                Some(if on { HWND_TOPMOST } else { HWND_NOTOPMOST }),
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
            )
            .map_err(|err| format!("that window would not stay on top: {err}"))
        }
    }

    pub fn maximize(id: isize) -> Result<(), String> {
        let hwnd = alive(id)?;
        // SAFETY: the handle is checked live directly above.
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWMAXIMIZED);
        };
        Ok(())
    }

    pub fn restore(id: isize) -> Result<(), String> {
        let hwnd = alive(id)?;
        // SAFETY: the handle is checked live directly above.
        unsafe {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        };
        Ok(())
    }

    /// Moves and resizes, in visible coordinates.
    ///
    /// `rect` is where the window should *appear*. The invisible resize border
    /// is added back here, so callers work in the coordinates they can see.
    pub fn place(id: isize, rect: Rect) -> Result<(), String> {
        let hwnd = alive(id)?;

        // A maximized window ignores SetWindowPos and snaps back the moment it
        // is touched. Restoring first is what makes "left half" work on a
        // maximized window rather than silently doing nothing.
        // SAFETY: the handle is checked live directly above.
        unsafe {
            let mut placement = WINDOWPLACEMENT {
                length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
                ..Default::default()
            };
            if GetWindowPlacement(hwnd, &mut placement).is_ok()
                && (placement.showCmd == SW_SHOWMAXIMIZED.0 as u32
                    || placement.showCmd == SW_SHOWMINIMIZED.0 as u32)
            {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
        }

        /*
         * Twice when the first move changes the window's scale.
         *
         * A window arriving on a display at another scale is resized by its own
         * program (or by Windows, for a program that does not know) while
         * `SetWindowPos` is still running, so it ends a third too wide going
         * from 150% to 200%, and its invisible border is another width there.
         * The second move starts and ends on one display and is exact.
         */
        let before = scale(hwnd);
        put(hwnd, rect)?;
        if scale(hwnd) != before {
            put(hwnd, rect)?;
        }
        Ok(())
    }

    /// The window's own DPI and its display's, which differ for a program
    /// Windows stretches.
    fn scale(hwnd: HWND) -> (u32, u32) {
        use windows::Win32::Graphics::Gdi::{MonitorFromWindow, MONITOR_DEFAULTTONEAREST};
        use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};

        let (mut x, mut y) = (0, 0);
        // SAFETY: a handle that has closed answers 0, and the two numbers the
        // display's DPI is written to are locals.
        unsafe {
            let display = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let _ = GetDpiForMonitor(display, MDT_EFFECTIVE_DPI, &mut x, &mut y);
            (GetDpiForWindow(hwnd), x)
        }
    }

    /// One move of a window that is neither maximized nor minimized, in visible
    /// coordinates.
    ///
    /// The move is made in the window's own DPI awareness, its edges converted
    /// by the one display `rect` is on. Left to Windows, each corner is
    /// converted by the display under it, and a snapped window's invisible
    /// border lies past its display's edge: beside a display at another scale,
    /// a program Windows stretches is thrown hundreds of pixels across the seam.
    fn put(hwnd: HWND, rect: Rect) -> Result<(), String> {
        use windows::Win32::Graphics::Gdi::{MonitorFromRect, MONITOR_DEFAULTTONEAREST};
        use windows::Win32::UI::HiDpi::{
            GetWindowDpiAwarenessContext, SetThreadDpiAwarenessContext,
        };

        let (left, top, right, bottom) = shadow(hwnd);
        let wanted = Rect::new(
            rect.x - left,
            rect.y - top,
            rect.width + left + right,
            rect.height + top + bottom,
        );
        let visible = RECT {
            left: rect.x,
            top: rect.y,
            right: rect.right(),
            bottom: rect.bottom(),
        };

        // SAFETY: the handle was checked live by `place`, the flags are valid,
        // and this thread's awareness is put back before returning.
        unsafe {
            let display = MonitorFromRect(&visible, MONITOR_DEFAULTTONEAREST);
            let seen = bounds(display);
            let ours = SetThreadDpiAwarenessContext(GetWindowDpiAwarenessContext(hwnd));
            let theirs = bounds(display);

            let to = match (seen, theirs) {
                (Some(seen), Some(theirs)) => super::converted(wanted, seen, theirs),
                _ => wanted,
            };
            let moved = SetWindowPos(
                hwnd,
                Some(HWND_TOP),
                to.x,
                to.y,
                to.width,
                to.height,
                SWP_NOACTIVATE | SWP_NOZORDER,
            );

            // Null when the window closed under this and nothing was set.
            if !ours.is_invalid() {
                SetThreadDpiAwarenessContext(ours);
            }
            moved.map_err(|err| format!("that window would not move: {err}"))
        }
    }

    /// A display's bounds, in the coordinates of this thread's DPI awareness.
    fn bounds(display: HMONITOR) -> Option<Rect> {
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: cbSize is set as the API requires.
        unsafe { GetMonitorInfoW(display, &mut info) }
            .as_bool()
            .then(|| rect_of(info.rcMonitor))
    }

    /// Where the pointer is, for choosing a monitor with no window in hand.
    pub fn cursor_monitor() -> Option<Monitor> {
        use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

        // SAFETY: fills a POINT sized here; the monitor handle is used only by
        // GetMonitorInfoW.
        unsafe {
            let mut point = POINT::default();
            GetCursorPos(&mut point).ok()?;

            let displays = monitors();
            displays
                .iter()
                .find(|monitor| {
                    point.x >= monitor.full.x
                        && point.x < monitor.full.right()
                        && point.y >= monitor.full.y
                        && point.y < monitor.full.bottom()
                })
                .cloned()
                .or_else(|| displays.into_iter().next())
        }
    }

    /// The window the user was last in, from Flashrail's point of view.
    ///
    /// Flashrail's own window is skipped: a shortcut pressed while the launcher is
    /// open means "the thing behind me", never the launcher.
    pub fn foreground() -> Option<Window> {
        use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

        // SAFETY: returns a handle or null; nothing is dereferenced.
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd.0.is_null() {
            return None;
        }

        let mut pid = 0u32;
        // SAFETY: fills a u32 declared here.
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid == std::process::id() {
            return None;
        }

        find(hwnd.0 as isize)
    }

    /// The window in front, whoever owns it.
    ///
    /// Unlike [`foreground`] this does not skip Flashrail's own window, and that
    /// is the whole point of it: `desktops::here` needs a window that is
    /// certainly on the virtual desktop being shown, and when the launcher is
    /// open the launcher is that window. Skipping it would leave the one case
    /// where a desktop action is most likely to be invoked with nothing to
    /// read the current desktop off.
    pub fn front() -> Option<isize> {
        use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

        // SAFETY: returns a handle or null; nothing is dereferenced.
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd.0.is_null() {
            return None;
        }

        Some(hwnd.0 as isize)
    }

    /// Kept so the layout code can be read against what DWM reports.
    pub fn visible_frame(id: isize) -> Option<Rect> {
        frame(hwnd_of(id))
    }

    /// A window's class name, or an empty string.
    ///
    /// Here rather than in the two modules that ask, because it is the
    /// cheapest fact there is about somebody else's window and both of them
    /// want it for the same reason: to decide whether a window is worth any
    /// further work before doing that work. `explorer` asks before creating a
    /// COM object and `dialog` asks before walking a control tree, and neither
    /// pays for the answer.
    ///
    /// Empty for a window that has closed since its handle was read, which
    /// every caller then answers no to. That is the right answer: a window
    /// that no longer exists is not the one somebody is looking at.
    pub fn class_of(window: isize) -> String {
        use windows::Win32::UI::WindowsAndMessaging::GetClassNameW;

        let mut buffer = [0u16; 128];

        // SAFETY: the buffer is a local and its length is passed honestly; the
        // call writes at most that many characters and returns how many.
        let written = unsafe { GetClassNameW(hwnd_of(window), &mut buffer) };
        if written <= 0 {
            return String::new();
        }

        String::from_utf16_lossy(&buffer[..written as usize])
    }
}

#[cfg(not(windows))]
mod platform {
    use super::{Monitor, Rect, Window};

    pub fn list() -> Vec<Window> {
        Vec::new()
    }
    pub fn find(_id: isize) -> Option<Window> {
        None
    }
    pub fn monitors() -> Vec<Monitor> {
        Vec::new()
    }
    pub fn monitor_of(_id: isize) -> Option<Monitor> {
        None
    }
    pub fn focus(_id: isize) -> Result<(), String> {
        Err("windows only".to_string())
    }
    pub fn close(_id: isize) -> Result<(), String> {
        Err("windows only".to_string())
    }
    pub fn minimize(_id: isize) -> Result<(), String> {
        Err("windows only".to_string())
    }
    pub fn is_on_top(_id: isize) -> bool {
        false
    }
    pub fn set_on_top(_id: isize, _on: bool) -> Result<(), String> {
        Err("windows only".to_string())
    }
    pub fn maximize(_id: isize) -> Result<(), String> {
        Err("windows only".to_string())
    }
    pub fn restore(_id: isize) -> Result<(), String> {
        Err("windows only".to_string())
    }
    pub fn place(_id: isize, _rect: Rect) -> Result<(), String> {
        Err("windows only".to_string())
    }
    pub fn cursor_monitor() -> Option<Monitor> {
        None
    }
    pub fn foreground() -> Option<Window> {
        None
    }
    pub fn front() -> Option<isize> {
        None
    }
    pub fn visible_frame(_id: isize) -> Option<Rect> {
        None
    }
    pub fn class_of(_window: isize) -> String {
        String::new()
    }
}

pub use platform::{
    class_of, close, cursor_monitor, find, focus, foreground, front, is_on_top, list, maximize,
    minimize, monitor_of, monitors, place, restore, set_on_top, visible_frame,
};

/// The open windows, as things the ranker already knows how to sort.
///
/// Built rather than indexed, on every query. A window list has no business
/// being cached: it is wrong the moment anything is opened, closed or renamed,
/// and enumerating it costs less than checking whether a cache is stale.
///
/// The application name goes in `extension_title`, which ranking weights twice
/// as heavily as a keyword. That is what makes typing "chrome" find every
/// Chrome window when not one of them has "chrome" in its title.
/// How long an enumeration is reused for.
///
/// How old a reading may be before the next search asks for another.
///
/// Not a wait any more. Nobody is held up by this number: it decides when a
/// reading is taken behind the search rather than how long a keystroke stands
/// still. Short enough that a window opened while the launcher is up is
/// findable by the time anybody has finished typing its name.
pub const FRESH_FOR: std::time::Duration = std::time::Duration::from_millis(1000);

/// The cache these rows live in: the core's `fresh_records`.
pub type Windows = crate::state::Fresh<Vec<crate::registry::CommandRecord>>;

/**
The open windows as launcher rows, from the last reading taken.

**This never enumerates on the caller's thread**, and that is the whole point
of it. `EnumWindows` walks every top-level window on the desktop and asks each
one for its title, its process and whether the compositor has it cloaked. On a
desktop with 276 windows that was measured at about 400 ms, and the search path
asks on every keystroke, so typing waited on the desktop: the median keystroke
took 151 ms and the worst 909 ms. Reading the last answer instead took the
median to 20 ms.

A reading that has aged out starts another one behind this call, which returns
without waiting for it. So a search can be answered from a list a moment out of
date. That is the trade, and it is the right way round: the window list changes
when somebody opens a window, which is not something they are doing while
typing into this launcher, and a stale row still opens the right window because
[`focus`] is given a handle and checks it.

The switcher deliberately does not use this: it is opened on purpose, its whole
value is that the first row is the window you were just in, and a second-old
Z-order is exactly the thing it must not show. It enumerates on a blocking
thread of its own.
*/
pub fn recent_records(core: &'static Core) -> Vec<crate::registry::CommandRecord> {
    let (held, stale) = core.fresh_records.held();

    if stale {
        refresh_behind(core);
    }

    held.unwrap_or_default()
}

/**
Takes a reading off this thread, if one is not already being taken.

Returns as soon as it has handed the work over, so a caller on the search path
pays a compare-exchange and a send to the window list's thread ([`Reader`]) and
nothing else.

Called from two places, and the second is what keeps the first from being a
regression: the search path asks when its reading has aged out, and
[`crate::summon::show`] asks when the launcher appears. Without the second, the
first keystroke of a session would be answered from the list as it was when the
launcher was last closed, because a refresh started by that keystroke cannot
land before it returns.

Nothing runs while Flashrail is closed. A reading is taken when the launcher is
shown and while somebody is typing into it, and at no other time.
*/
pub fn refresh_behind(core: &'static Core) {
    // Nobody else is taking one, and now nothing else will until this ends.
    let Some(taking) = core.fresh_records.claim() else {
        return;
    };

    // A send the thread can no longer receive hands the claim back, so the next ask tries again.
    if core.window_reader.asks(core).send(Some(taking)).is_err() {
        crate::say!("the open windows were not read: the window list's thread has ended");
    }
}

/**
The thread a summon's reading of the open windows runs on: started by the first
reading, parked on its channel between readings, ended with the core's other
threads.

One thread kept rather than one started per reading: a thread started at every
summon is a thread made and ended at every summon, and a graphics driver keeps a
record for every thread a process ever starts (NVIDIA's, 184 B each, measured
2026-11-27). Nor the runtime's blocking pool, whose threads end ten seconds after
their last job and are made again by the next summon after a pause. Parked on a
channel it wakes for nothing at rest.
*/
#[derive(Default)]
pub struct Reader {
    asks: std::sync::OnceLock<std::sync::mpsc::Sender<Option<crate::state::Taking>>>,
}

impl Reader {
    /// The channel to the thread, starting it at the first ask. `None` on the channel ends it.
    fn asks(&self, core: &'static Core) -> &std::sync::mpsc::Sender<Option<crate::state::Taking>> {
        self.asks.get_or_init(|| {
            let (asks, readings) = std::sync::mpsc::channel::<Option<crate::state::Taking>>();
            let wake = asks.clone();
            let started = core.threads.spawn("flashrail-window-list", Writes::No, move |stop| {
                stop.on_raise(move || {
                    let _ = wake.send(None);
                });
                while let Ok(Some(taking)) = readings.recv() {
                    // Held for the whole reading, and lowered however this ends.
                    let _taking = taking;
                    if stop.requested() {
                        break;
                    }
                    // Through the platform, so a core on a fake one never reads the real
                    // desktop: a window another program opens or closes would move a cycle
                    // gate's bytes by its row's.
                    core.fresh_records.renew(records_of(core.platform.open_windows()));
                }
            });
            // A refused start drops the receiver with the body: every send then fails and hands
            // its claim back, and the search path takes its own readings.
            if let Err(err) = started {
                crate::say!("the window list's thread was not started: {err}");
            }
            asks
        })
    }
}

/**
What a window's row says underneath its title.

**Where it is beats what state it is in.** A window on another desktop can
also be minimized, and only one of those two facts changes what pressing Enter
does to the screen: switching to a window on another desktop takes the whole
desktop with it. Saying "minimized" and not saying "on desktop 2" would be
telling somebody the smaller of the two things.

Pure, and separate from [`records`], because it is the part that can be wrong
and [`records`] needs a desktop to run at all.
*/
fn describes(window: &Window) -> String {
    if window.elsewhere {
        return format!("{}, {}", window.app, crate::desktops::label(window.desktop));
    }

    if window.minimized {
        return format!("{}, minimized", window.app);
    }

    window.app.clone()
}

/// The open windows on this desktop as launcher rows ([`records_of`] of [`list`]).
pub fn records() -> Vec<crate::registry::CommandRecord> {
    records_of(list())
}

/// `windows` as launcher rows, one each, in their order.
pub fn records_of(windows: Vec<Window>) -> Vec<crate::registry::CommandRecord> {
    windows
        .into_iter()
        .map(|window| {
            let title = if window.title.is_empty() {
                window.app.clone()
            } else {
                window.title.clone()
            };

            crate::registry::CommandRecord {
                tuning: Default::default(),
                id: format!("window:{}", window.id),
                extension: "window".to_string(),
                extension_title: window.app.clone(),
                command: title.clone(),
                title,
                // A window on another desktop says so, because switching to
                // it changes the whole desktop rather than raising a window,
                // and somebody about to press Enter should know that before
                // they do rather than after.
                subtitle: describes(&window),
                description: String::new(),
                mode: "window".to_string(),
                // The handle, which is what every window action parses back.
                entrypoint: window.id.to_string(),
                keywords: Vec::new(),
                // The executable, so the row draws the application's real icon
                // rather than a lettered tile.
                icon: if window.app_path.is_empty() {
                    None
                } else {
                    Some(window.app_path.clone())
                },
                toggle: None,
                panel: None,
                preferences: serde_json::Value::Null,
                manifest: None,
            }
        })
        .collect()
}

/// Sends a window to a named slot on the display it is already on.
///
/// Returns where it was, so the move can be undone.
pub fn snap(id: isize, slot: Slot) -> Result<Rect, String> {
    let window = find(id).ok_or_else(|| "that window has closed".to_string())?;
    let monitor = monitor_of(id).ok_or_else(|| "that window is on no display".to_string())?;

    let was = window.rect;
    place(id, slot_rect(slot, monitor.work))?;
    Ok(was)
}

/// Moves a window to the next display along, keeping its relative position.
///
/// Relative rather than absolute: a window in the top-left of a 4K display
/// placed at the same coordinates on a 1080p one lands mostly off-screen.
pub fn send_to_monitor(id: isize, target: usize) -> Result<Rect, String> {
    let displays = monitors();
    if displays.len() < 2 {
        return Err("there is only one display".to_string());
    }

    let window = find(id).ok_or_else(|| "that window has closed".to_string())?;
    let from = displays
        .get(window.monitor)
        .ok_or_else(|| "that window is on no display".to_string())?;
    let to = displays
        .get(target % displays.len())
        .ok_or_else(|| "there is no such display".to_string())?;

    let was = window.rect;
    place(id, rescale(was, from.work, to.work))?;
    Ok(was)
}

/// A rectangle in one reading of a display's coordinates, in another reading of
/// the same display's.
///
/// Each edge is converted rather than the size, so two rectangles that meet
/// still meet, and an edge past the display's own keeps the display's scale.
#[cfg_attr(not(windows), allow(dead_code))]
fn converted(rect: Rect, from: Rect, to: Rect) -> Rect {
    if from == to || from.width <= 0 || from.height <= 0 {
        return rect;
    }

    let x = |at: i32| {
        to.x + ((at - from.x) as f64 * to.width as f64 / from.width as f64).round() as i32
    };
    let y = |at: i32| {
        to.y + ((at - from.y) as f64 * to.height as f64 / from.height as f64).round() as i32
    };
    Rect::new(
        x(rect.x),
        y(rect.y),
        x(rect.right()) - x(rect.x),
        y(rect.bottom()) - y(rect.y),
    )
}

/// The same window, in the same place proportionally, on a different display.
pub fn rescale(rect: Rect, from: Rect, to: Rect) -> Rect {
    if from.width <= 0 || from.height <= 0 {
        return rect;
    }

    let scale_x = to.width as f64 / from.width as f64;
    let scale_y = to.height as f64 / from.height as f64;

    let width = ((rect.width as f64 * scale_x).round() as i32).min(to.width);
    let height = ((rect.height as f64 * scale_y).round() as i32).min(to.height);

    let x = to.x + (((rect.x - from.x) as f64 * scale_x).round() as i32);
    let y = to.y + (((rect.y - from.y) as f64 * scale_y).round() as i32);

    // Nudged back on-screen rather than clamped to the origin, so a window
    // near the right edge stays near the right edge.
    Rect::new(
        x.min(to.right() - width).max(to.x),
        y.min(to.bottom() - height).max(to.y),
        width,
        height,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 1080p display with a 40px taskbar, which is the ordinary case.
    const WORK: Rect = Rect::new(0, 0, 1920, 1040);

    #[test]
    fn halves_tile_exactly() {
        // Two halves that do not add up leave a strip of desktop showing
        // between them, which reads as a rendering bug rather than as
        // arithmetic.
        let left = slot_rect(Slot::Left, WORK);
        let right = slot_rect(Slot::Right, WORK);

        assert_eq!(left.right(), right.x, "no gap and no overlap");
        assert_eq!(left.width + right.width, WORK.width);
        assert_eq!(right.right(), WORK.right());
    }

    #[test]
    fn thirds_tile_exactly_on_a_width_that_does_not_divide() {
        // 1921 / 3 is 640.33. Three windows of 640 leave a pixel showing.
        let work = Rect::new(0, 0, 1921, 1040);

        let first = slot_rect(Slot::FirstThird, work);
        let middle = slot_rect(Slot::CenterThird, work);
        let last = slot_rect(Slot::LastThird, work);

        assert_eq!(first.right(), middle.x);
        assert_eq!(middle.right(), last.x);
        assert_eq!(
            first.width + middle.width + last.width,
            work.width,
            "the remainder has to land somewhere"
        );
        assert_eq!(last.right(), work.right());
    }

    #[test]
    fn quarters_tile_exactly() {
        let corners = [
            slot_rect(Slot::TopLeft, WORK),
            slot_rect(Slot::TopRight, WORK),
            slot_rect(Slot::BottomLeft, WORK),
            slot_rect(Slot::BottomRight, WORK),
        ];

        let covered: i64 = corners
            .iter()
            .map(|r| r.width as i64 * r.height as i64)
            .sum();
        assert_eq!(covered, WORK.width as i64 * WORK.height as i64);

        for (a, b) in [(0, 1), (0, 2), (1, 3), (2, 3), (0, 3), (1, 2)] {
            assert!(
                !corners[a].meets(&corners[b]),
                "{a} and {b} overlap: {:?} {:?}",
                corners[a],
                corners[b]
            );
        }
    }

    #[test]
    fn two_thirds_meet_the_matching_third() {
        // "First two thirds" beside "last third" is the common asymmetric
        // layout, and it only works if the two agree on where the boundary is.
        let first_two = slot_rect(Slot::FirstTwoThirds, WORK);
        let last = slot_rect(Slot::LastThird, WORK);
        assert_eq!(first_two.right(), last.x);

        let first = slot_rect(Slot::FirstThird, WORK);
        let last_two = slot_rect(Slot::LastTwoThirds, WORK);
        assert_eq!(first.right(), last_two.x);
        assert_eq!(last_two.right(), WORK.right());
    }

    #[test]
    fn every_slot_stays_inside_the_work_area() {
        // The work area excludes the taskbar. A slot that runs past it puts
        // the bottom of the window behind the taskbar.
        for slot in Slot::ALL {
            let rect = slot_rect(slot, WORK);
            assert!(rect.x >= WORK.x, "{slot:?} starts left of the display");
            assert!(rect.y >= WORK.y, "{slot:?} starts above the display");
            assert!(rect.right() <= WORK.right(), "{slot:?} runs off the right");
            assert!(
                rect.bottom() <= WORK.bottom(),
                "{slot:?} runs under the taskbar"
            );
            assert!(rect.width > 0 && rect.height > 0, "{slot:?} is empty");
        }
    }

    #[test]
    fn slots_work_on_a_display_that_is_not_at_the_origin() {
        // A second monitor to the left of the primary has negative x. Code
        // that assumes a display starts at 0,0 puts every window on the wrong
        // screen, and it is invisible on a single-monitor machine.
        let left_of_primary = Rect::new(-1920, -200, 1920, 1040);

        for slot in Slot::ALL {
            let rect = slot_rect(slot, left_of_primary);
            assert!(
                rect.x >= left_of_primary.x && rect.right() <= left_of_primary.right(),
                "{slot:?} left the display: {rect:?}"
            );
            assert!(
                rect.y >= left_of_primary.y && rect.bottom() <= left_of_primary.bottom(),
                "{slot:?} left the display: {rect:?}"
            );
        }
    }

    #[test]
    fn centre_shrinks_a_maximized_window_rather_than_doing_nothing() {
        let centred = slot_rect(Slot::Center, WORK);
        assert!(centred.width < WORK.width);
        assert!(centred.height < WORK.height);

        // Equal margins on both sides, within the rounding.
        let left = centred.x - WORK.x;
        let right = WORK.right() - centred.right();
        assert!((left - right).abs() <= 1, "left {left} right {right}");
    }

    #[test]
    fn a_slot_id_survives_the_round_trip() {
        // Ids go into preferences and into action ids. A slot that cannot be
        // read back is a binding that silently stops working.
        for slot in Slot::ALL {
            assert_eq!(Slot::from_id(slot.id()), Some(slot), "{slot:?}");
        }
        assert_eq!(Slot::from_id("nonsense"), None);
    }

    #[test]
    fn an_action_id_is_its_slot_id_and_stays_that_way() {
        // Written out by hand because the trait needs a static string, so the
        // only thing stopping the two drifting is this.
        for slot in Slot::ALL {
            assert_eq!(
                slot.action_id(),
                format!("flashrail.window.snap.{}", slot.id()),
                "{slot:?}"
            );
        }
    }

    #[test]
    fn no_two_slots_share_an_id_or_a_title() {
        let mut ids = std::collections::HashSet::new();
        let mut titles = std::collections::HashSet::new();

        for slot in Slot::ALL {
            assert!(ids.insert(slot.id()), "{:?} shares an id", slot);
            assert!(titles.insert(slot.title()), "{:?} shares a title", slot);
            assert!(
                ids.insert(slot.action_id()),
                "{:?} shares an action id",
                slot
            );
        }
    }

    #[test]
    fn moving_to_a_bigger_display_keeps_the_window_proportional() {
        let small = Rect::new(0, 0, 1920, 1040);
        let big = Rect::new(1920, 0, 3840, 2120);

        // The left half of the small display.
        let moved = rescale(Rect::new(0, 0, 960, 1040), small, big);

        assert_eq!(moved.x, big.x, "still against the left edge");
        assert_eq!(moved.width, 1920, "still half the width");
        assert_eq!(moved.height, 2120, "still full height");
    }

    #[test]
    fn an_edge_past_its_display_is_converted_by_that_display() {
        // A 4K display at 150% as a program that declares no DPI awareness is
        // told it, and a left half whose invisible border is 11 pixels past the
        // edge, which is over the next display.
        let seen = Rect::new(0, 0, 3840, 2160);
        let told = Rect::new(0, 0, 2560, 1440);
        assert_eq!(
            converted(Rect::new(-11, 0, 1942, 2099), seen, told),
            Rect::new(-7, 0, 1294, 1399)
        );

        // A display to the left, whose corner a system-aware program is told
        // unscaled and whose size it is told at three quarters.
        let seen = Rect::new(-1800, -525, 1800, 2880);
        let told = Rect::new(-1800, -525, 1350, 2160);
        assert_eq!(
            converted(Rect::new(-900, -525, 900, 2784), seen, told),
            Rect::new(-1125, -525, 675, 2088)
        );

        // A program that sees what Flashrail sees is told nothing new.
        let rect = Rect::new(-1511, -61, 1222, 1867);
        assert_eq!(converted(rect, seen, seen), rect);
    }

    #[test]
    fn a_window_near_an_edge_stays_near_that_edge() {
        // Absolute coordinates would put this off the smaller screen entirely.
        let big = Rect::new(0, 0, 3840, 2120);
        let small = Rect::new(3840, 0, 1920, 1040);

        let moved = rescale(Rect::new(3340, 1900, 500, 220), big, small);

        assert!(
            moved.right() <= small.right(),
            "{moved:?} ran off the right"
        );
        assert!(
            moved.bottom() <= small.bottom(),
            "{moved:?} ran off the bottom"
        );
        assert_eq!(
            moved.right(),
            small.right(),
            "it was against the right edge"
        );
    }

    #[test]
    fn a_window_bigger_than_the_target_display_is_cut_down_to_fit() {
        let big = Rect::new(0, 0, 3840, 2120);
        let small = Rect::new(3840, 0, 1920, 1040);

        let moved = rescale(big, big, small);
        assert!(
            moved.width <= small.width && moved.height <= small.height,
            "{moved:?}"
        );
        assert!(moved.x >= small.x && moved.y >= small.y, "{moved:?}");
    }

    #[test]
    fn a_degenerate_display_does_not_divide_by_zero() {
        // A display can report a zero-sized work area while it is being
        // reconfigured, which is exactly when a window move might be running.
        let broken = Rect::new(0, 0, 0, 0);
        let rect = Rect::new(10, 10, 100, 100);
        assert_eq!(rescale(rect, broken, WORK), rect);
    }

    #[test]
    fn overlap_picks_the_display_a_window_is_mostly_on() {
        let left = Rect::new(0, 0, 1920, 1080);
        let right = Rect::new(1920, 0, 1920, 1080);

        // Only its title bar is on the left display.
        let straddling = Rect::new(1820, 100, 800, 600);

        assert!(
            straddling.overlap(&right) > straddling.overlap(&left),
            "a window mostly on the right belongs to the right"
        );
    }

    fn open(app: &str) -> Window {
        Window {
            id: 1,
            title: "a window".to_string(),
            app: app.to_string(),
            app_path: String::new(),
            pid: 1,
            minimized: false,
            maximized: false,
            rect: WORK,
            monitor: 0,
            elsewhere: false,
            desktop: None,
        }
    }

    #[test]
    fn an_ordinary_window_says_only_what_program_it_is() {
        assert_eq!(describes(&open("Notepad")), "Notepad");
    }

    #[test]
    fn a_window_on_another_desktop_says_which_one() {
        let mut window = open("Notepad");
        window.elsewhere = true;
        window.desktop = Some(2);
        assert_eq!(describes(&window), "Notepad, on desktop 2");
    }

    #[test]
    fn a_window_on_an_unnumbered_desktop_still_says_it_is_elsewhere() {
        // Every Windows build outside `desktops::VERIFIED` takes this path, so
        // it is the common case rather than the odd one.
        let mut window = open("Notepad");
        window.elsewhere = true;
        assert_eq!(describes(&window), "Notepad, on another desktop");
    }

    #[test]
    fn being_on_another_desktop_is_said_before_being_minimized() {
        // Both are true of the same window often enough. Only one of them
        // warns that pressing Enter is about to change the whole screen.
        let mut window = open("Notepad");
        window.elsewhere = true;
        window.desktop = Some(3);
        window.minimized = true;
        assert_eq!(describes(&window), "Notepad, on desktop 3");
    }

    #[test]
    fn a_minimized_window_here_still_says_so() {
        let mut window = open("Notepad");
        window.minimized = true;
        assert_eq!(describes(&window), "Notepad, minimized");
    }

    #[test]
    fn rectangles_that_touch_do_not_count_as_overlapping() {
        // Tiled halves share an edge. Counting that as an overlap would make
        // every tiling test fail for no reason.
        let left = Rect::new(0, 0, 100, 100);
        let right = Rect::new(100, 0, 100, 100);

        assert!(!left.meets(&right));
        assert_eq!(left.overlap(&right), 0);
    }
}
