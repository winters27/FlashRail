//! Showing and hiding the launcher, and giving focus back when it goes away.
//!
//! A launcher is judged on this more than on anything else it does. It has to
//! appear instantly, take the keyboard, and on dismissal leave the focus
//! exactly where it was, so using it never costs the user their place.
//!
//! The brain's half is here: what a summon asks the presenter for, what has
//! to happen however the launcher goes away, and whether clicking away
//! dismisses it. Drawing, hiding and handing the focus back are the
//! presenter's, reached only through [`crate::presenter::Shell`].

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::core::Core;
use crate::preferences::Backdrop;
use crate::presenter::{Dismiss, Summon};

#[cfg(windows)]
use windows::Win32::{
    Foundation::HWND,
    // AttachThreadInput lives under System::Threading in the windows crate,
    // not under UI::Input where the Win32 docs group it.
    System::Threading::{AttachThreadInput, GetCurrentProcessId, GetCurrentThreadId},
    UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId, SetForegroundWindow},
};

/// The window that had focus before we took it.
///
/// Stored as a raw handle rather than anything richer because it is only ever
/// handed straight back to Win32, and the window may well be gone by then,
/// which `SetForegroundWindow` reports rather than crashing on.
#[cfg(windows)]
static PREVIOUS_FOREGROUND: Mutex<Option<isize>> = Mutex::new(None);

#[cfg(not(windows))]
static PREVIOUS_FOREGROUND: Mutex<Option<isize>> = Mutex::new(None);

/// Puts real desktop blur behind the launcher.
///
/// This has to be the OS compositor. Nothing inside the page can blur what is
/// behind the window, because the page cannot see it: `backdrop-filter` only
/// reaches other page content, and WebGPU glass libraries only composite their
/// own scene. Acrylic asks Windows to sample the desktop itself.
///
/// Acrylic rather than Mica: Mica tints from the wallpaper and is meant for
/// long-lived app windows, while acrylic blurs whatever is actually behind it,
/// which is the point for something that appears over your work.
///
/// Failure is not fatal. On a machine or build without it, the window simply
/// renders on its solid background: answers whether a backdrop shows now, which the
/// presenter keeps so the page lays its glass only over one that does.
///
/// The material is the theme's ([`crate::preferences::Theme::material`]). The plain
/// blur is not given where Windows would not show it ([`glass_shows`]).
///
/// `hwnd` is the window's handle, a window of this process.
pub fn apply_backdrop(
    hwnd: isize,
    backdrop: Backdrop,
    tint_alpha: u8,
    theme: crate::preferences::Theme,
) -> bool {
    apply_material(hwnd, theme.material(backdrop), tint_alpha, theme)
}

/// Applies the executable's FlashRail icon (`ICON_RESOURCE` = 32512) to a top-level
/// window for both `ICON_BIG` (Alt-Tab) and `ICON_SMALL` (taskbar hover preview and
/// titlebar). GPUI's window class looks up resource ID 1, which is absent because
/// FlashRail embeds its icon at 32512, leaving `WNDCLASSW.hIcon` null without this.
pub fn apply_window_icon(hwnd: isize) {
    #[cfg(windows)]
    {
        use windows::core::PCWSTR;
        use windows::Win32::{
            Foundation::{LPARAM, WPARAM},
            System::LibraryLoader::GetModuleHandleW,
            UI::{
                HiDpi::{GetDpiForSystem, GetDpiForWindow, GetSystemMetricsForDpi},
                WindowsAndMessaging::{
                    LoadImageW, SendMessageW, ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_SHARED,
                    SM_CXICON, SM_CXSMICON, SM_CYICON, SM_CYSMICON, WM_SETICON,
                },
            },
        };
        if hwnd == 0 {
            return;
        }
        let target = HWND(hwnd as *mut std::ffi::c_void);
        // SAFETY: `GetModuleHandleW(None)` returns this process's HMODULE,
        // `LoadImageW(..., LR_SHARED)` returns OS-owned shared icon handles, and
        // `SendMessageW(WM_SETICON)` sets the icon on `target`.
        unsafe {
            let Ok(module) = GetModuleHandleW(None) else {
                return;
            };
            let dpi = match GetDpiForWindow(target) {
                0 => GetDpiForSystem(),
                d => d,
            };
            let id = PCWSTR(crate::real_platform::ICON_RESOURCE as usize as *const u16);
            for (kind, cx_metric, cy_metric) in [
                (ICON_BIG, SM_CXICON, SM_CYICON),
                (ICON_SMALL, SM_CXSMICON, SM_CYSMICON),
            ] {
                let cx = GetSystemMetricsForDpi(cx_metric, dpi).max(16);
                let cy = GetSystemMetricsForDpi(cy_metric, dpi).max(16);
                if let Ok(handle) = LoadImageW(
                    Some(module.into()),
                    id,
                    IMAGE_ICON,
                    cx,
                    cy,
                    LR_SHARED,
                ) {
                    let _ = SendMessageW(
                        target,
                        WM_SETICON,
                        Some(WPARAM(kind as usize)),
                        Some(LPARAM(handle.0 as isize)),
                    );
                }
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = hwnd;
    }
}

/// The launcher's window: Windows rounds nothing, draws no frame line and lays no material, and
/// the page paints its own glass, rim and corner (the view's `WINDOW_RADIUS`), which DWM's fixed
/// corner cannot match. Marked dark or light for the compositor like every window. Answers
/// whether an OS backdrop shows, which is never.
pub fn apply_launcher_surface(hwnd: isize, theme: crate::preferences::Theme) -> bool {
    #[cfg(windows)]
    {
        square_corners(hwnd);
        popup_frame(hwnd);
        let window = Handle(hwnd);
        let _ = window_vibrancy::clear_acrylic(window);
        let _ = window_vibrancy::clear_blur(window);
        dark_sheet(hwnd, theme);
        println!("[flashrail] launcher corners drawn by the page");
    }
    #[cfg(not(windows))]
    {
        let _ = (hwnd, theme);
    }
    false
}

/// Whether Windows shows the plain composition blur behind a window: not with "Transparency
/// effects" off (`transparency`, `EnableTransparency` under `Themes\Personalize`), nor in a
/// remote session (`remote`), where the compositor's blur is not drawn. Acrylic decides this
/// itself, falling back to its solid colour.
pub fn glass_shows(transparency: bool, remote: bool) -> bool {
    transparency && !remote
}

/// Whether the launcher's host backdrop (its live blurred glass) shows: a material was asked for
/// (`material`, the theme's for the Backdrop preference), Windows draws advanced effects
/// (`effects`: "Transparency effects", which energy saver also turns off), and the session is
/// neither remote nor in high contrast. Otherwise the launcher's surface is solid.
pub fn host_glass_shows(
    material: Backdrop,
    effects: bool,
    remote: bool,
    high_contrast: bool,
) -> bool {
    material != Backdrop::None && effects && !remote && !high_contrast
}

/// This session's "Transparency effects" setting and whether it is a remote one, read when a
/// backdrop is applied (a summon never reads them).
#[cfg(windows)]
fn transparency_and_remote() -> (bool, bool) {
    use windows::core::w;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_REMOTESESSION};
    let mut on = 1u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    // SAFETY: reads a DWORD into a local of that size; a missing value leaves it on, as Windows
    // treats a missing value.
    let _ = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            w!("EnableTransparency"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut on as *mut u32 as *mut core::ffi::c_void),
            Some(&mut size),
        )
    };
    let transparency = on != 0;
    // SAFETY: takes an index and returns a number.
    let remote = unsafe { GetSystemMetrics(SM_REMOTESESSION) } != 0;
    (transparency, remote)
}

/// `backdrop` (the theme's material) on the window: whether it shows.
fn apply_material(
    hwnd: isize,
    backdrop: Backdrop,
    tint_alpha: u8,
    theme: crate::preferences::Theme,
) -> bool {
    #[cfg(windows)]
    {
        // Rounding comes first. The backdrop sheet and the drop shadow are
        // drawn by DWM on the window, and a window is a rectangle: without
        // this they render square corners behind the page's rounded card,
        // which reads as a hazy box sticking out past the radius.
        round_corners(hwnd);

        let window = Handle(hwnd);

        // Clear whatever was applied before, so switching modes at runtime
        // does not stack two materials on one window.
        let _ = window_vibrancy::clear_acrylic(window);
        let _ = window_vibrancy::clear_blur(window);

        // A theme whose ring DWM draws (Spectral) has it drawn along DWM's own corner.
        if let Some(ring) = theme.ring() {
            dwm_ring(hwnd, ring);
        }

        // Before the material: acrylic lays a light sheet on a window not marked dark.
        dark_sheet(hwnd, theme);

        // The canvas colour belongs to the theme, and the sheet is the only
        // part of it the page cannot paint. See `Theme::tint`.
        let (r, g, b) = theme.tint();
        // Both halves come from the theme. The alpha is not the preference
        // straight through: a pale tint hides the blur at an opacity a dark
        // one still shows it at. See `Theme::tint_alpha`.
        let alpha = theme.tint_alpha(tint_alpha);
        let tint = (r, g, b, alpha);

        if backdrop == Backdrop::Blur {
            let (transparency, remote) = transparency_and_remote();
            if !glass_shows(transparency, remote) {
                println!(
                    "[flashrail] no blur (transparency effects {transparency}, remote {remote}): \
                     the page paints its own surface"
                );
                return false;
            }
        }

        let result = match backdrop {
            Backdrop::Acrylic => window_vibrancy::apply_acrylic(window, Some(tint)),
            Backdrop::Blur => window_vibrancy::apply_blur(window, Some(tint)),
            Backdrop::None => {
                println!("[flashrail] no backdrop: the page paints its own surface");
                return false;
            }
        };

        match result {
            Ok(()) => {
                println!("[flashrail] {backdrop:?} backdrop applied, tint alpha {alpha}");
                true
            }
            Err(err) => {
                crate::say!("no {backdrop:?} backdrop: {err}");
                false
            }
        }
    }

    #[cfg(not(windows))]
    {
        let _ = (hwnd, backdrop, tint_alpha, theme);
        false
    }
}

/// A window's handle in the shape `window-vibrancy` asks for.
///
/// Its functions take anything that can lend a window handle, and a bare
/// `HWND` is the one thing every presenter can hand over.
#[derive(Clone, Copy, Debug)]
pub struct Handle(pub isize);

impl raw_window_handle::HasWindowHandle for Handle {
    fn window_handle(
        &self,
    ) -> Result<raw_window_handle::WindowHandle<'_>, raw_window_handle::HandleError> {
        let hwnd = std::num::NonZeroIsize::new(self.0)
            .ok_or(raw_window_handle::HandleError::Unavailable)?;
        let raw = raw_window_handle::RawWindowHandle::Win32(
            raw_window_handle::Win32WindowHandle::new(hwnd),
        );

        // SAFETY: the handle names a window of this process that outlives the
        // one call it is lent to.
        Ok(unsafe { raw_window_handle::WindowHandle::borrow_raw(raw) })
    }
}

/// Asks DWM to clip the window to rounded corners.
///
/// Everything the OS draws for a window (the backdrop sheet, the shadow) is
/// clipped to this shape, so it is what makes those agree with the page's own
/// border radius instead of squaring off behind it.
///
/// `DWMWCP_ROUND` is the system radius, which the page matches rather than
/// picking its own. Two different radii is the very mismatch being fixed.
#[cfg(windows)]
fn round_corners(hwnd: isize) {
    use windows::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE,
        DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    };

    let hwnd = HWND(hwnd as *mut core::ffi::c_void);
    let preference = DWMWCP_ROUND;

    /*
     * The frame line Windows draws, off.
     *
     * A window with no decorations still gets a one-pixel border from DWM in
     * the system's frame colour, a flat grey that follows the rounded corner
     * around a pane that is otherwise dark glass. Stacked on the page's own
     * edge it was two lines of two colours at the same place, and the
     * launcher read as boxed. The page draws the edge (`--bevel-window`), a
     * hairline in the theme's own ink, and Windows draws none.
     */
    let none = DWMWA_COLOR_NONE;
    // SAFETY: the same contract as the corner preference below.
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &none as *const _ as *const core::ffi::c_void,
            std::mem::size_of_val(&none) as u32,
        )
    };

    // SAFETY: the attribute id and the size match the DWM contract, and the
    // value outlives the call. Older Windows returns an error rather than
    // faulting, which is why the result is only logged.
    let result = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &preference as *const _ as *const core::ffi::c_void,
            std::mem::size_of_val(&preference) as u32,
        )
    };

    match result {
        Ok(()) => println!("[flashrail] window corners rounded by DWM"),
        Err(err) => crate::say!("could not round window corners: {err}"),
    }
}

/// Makes the window a popup with no caption or border, and has Windows work its frame out again:
/// a window created with no style is given a caption, whose top edge DWM draws as a square 1 px
/// line across a page that draws its own corners.
#[cfg(windows)]
fn popup_frame(hwnd: isize) {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, SetWindowPos, GWL_STYLE, SWP_FRAMECHANGED,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, WS_BORDER, WS_CAPTION,
        WS_DLGFRAME, WS_POPUP, WS_THICKFRAME,
    };
    let window = HWND(hwnd as *mut core::ffi::c_void);
    // SAFETY: reads and rewrites the style of a window of this process, then asks Windows to
    // recompute its frame without moving, sizing, ordering or activating it.
    unsafe {
        let style = GetWindowLongPtrW(window, GWL_STYLE) as u32;
        let framed = WS_CAPTION.0 | WS_BORDER.0 | WS_DLGFRAME.0 | WS_THICKFRAME.0;
        let popup = (style & !framed) | WS_POPUP.0;
        if popup == style {
            return;
        }
        let _ = SetWindowLongPtrW(window, GWL_STYLE, popup as isize);
        let _ = SetWindowPos(
            window,
            None,
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

/// Asks DWM not to round the window and to draw no frame line on it.
#[cfg(windows)]
fn square_corners(hwnd: isize) {
    use windows::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE,
        DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
    };
    let hwnd = HWND(hwnd as *mut core::ffi::c_void);
    let none = DWMWA_COLOR_NONE;
    let preference = DWMWCP_DONOTROUND;
    // SAFETY: the attribute ids and sizes match the DWM contract, and the values outlive the
    // calls; older Windows returns an error rather than faulting.
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &none as *const _ as *const core::ffi::c_void,
            std::mem::size_of_val(&none) as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &preference as *const _ as *const core::ffi::c_void,
            std::mem::size_of_val(&preference) as u32,
        );
    }
}

/// The ring a theme's window wears (Spectral's `--border`, #2D2D31, as a COLORREF), drawn by
/// DWM along the rounded corner it clips the window and its backdrop to.
///
/// A ring the page draws itself cannot agree with that clip: DWM's corner is not the page's
/// arc, so at every corner the page's ring was cut where DWM's curve ran inside it, and the
/// window's shadow showed through where it ran outside. With DWM drawing the ring on its own
/// clip, the window's edge, its ring and its corner are one line; the page fills its whole
/// rectangle and draws no ring.
#[cfg(windows)]
fn dwm_ring(hwnd: isize, ring: u32) {
    use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_BORDER_COLOR};
    // SAFETY: the attribute's value is a COLORREF, four bytes, that outlives the call.
    let result = unsafe {
        DwmSetWindowAttribute(
            HWND(hwnd as *mut core::ffi::c_void),
            DWMWA_BORDER_COLOR,
            &ring as *const _ as *const core::ffi::c_void,
            std::mem::size_of_val(&ring) as u32,
        )
    };
    if let Err(err) = result {
        crate::say!("could not colour the window's ring: {err}");
    }
}

/// Marks the window dark for DWM (`DWMWA_USE_IMMERSIVE_DARK_MODE`) when its theme lays its
/// glass over a dark acrylic sheet whatever Windows' app mode is (`Theme::dark_sheet`), and
/// otherwise as Windows' app mode is, as GPUI marks it. Acrylic follows the flag: a window not
/// marked dark gets a light sheet, which washes Spectral's smoked glass out again in Windows'
/// light mode. GPUI sets the flag from the app mode when the window is made and again when
/// that mode changes (`ImmersiveColorSet`), after its observers run, so the presenter calls this
/// again once GPUI is done. Answers what the window is marked as.
pub fn dark_sheet(hwnd: isize, theme: crate::preferences::Theme) -> bool {
    let dark = theme.dark_sheet() || !apps_use_light_theme();
    #[cfg(windows)]
    {
        use windows::core::BOOL;
        use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
        let value: BOOL = dark.into();
        // SAFETY: the attribute's value is a BOOL, four bytes, that outlives the call.
        let result = unsafe {
            DwmSetWindowAttribute(
                HWND(hwnd as *mut core::ffi::c_void),
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                &value as *const _ as *const core::ffi::c_void,
                std::mem::size_of_val(&value) as u32,
            )
        };
        if let Err(err) = result {
            crate::say!("could not mark the window's sheet dark: {err}");
        }
    }
    #[cfg(not(windows))]
    let _ = hwnd;
    dark
}

/// Whether Windows' app mode is light (`AppsUseLightTheme`, 1 or missing), as GPUI reads it
/// through the system's foreground colour.
fn apps_use_light_theme() -> bool {
    #[cfg(windows)]
    {
        use windows::core::w;
        use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
        let mut light = 1u32;
        let mut size = std::mem::size_of::<u32>() as u32;
        // SAFETY: reads a DWORD into a local of that size; a missing value leaves it light, as
        // Windows treats a missing value.
        let _ = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
                w!("AppsUseLightTheme"),
                RRF_RT_REG_DWORD,
                None,
                Some(&mut light as *mut u32 as *mut core::ffi::c_void),
                Some(&mut size),
            )
        };
        light != 0
    }
    #[cfg(not(windows))]
    true
}

/// Whether a window is worth handing focus back to on dismissal.
///
/// One of Flashrail's own never is. Windows that spend their lives hidden still hold
/// the foreground if they are ever given it, and handing focus to a window
/// nobody can see is a dead end: the application the user actually came from
/// never gets it back, and their next keystroke goes nowhere.
///
/// That is not hypothetical. The tray menu is created hidden, and until its
/// config said otherwise it took the foreground at startup and kept it. So
/// every dismissal handed focus to an invisible window, and the launcher had to
/// be clicked before it would take a keystroke or a scroll.
///
/// The config change stops that one window. This stops all of them, including
/// whichever hidden window gets added next.
#[cfg(windows)]
fn worth_returning_to(window_pid: u32, our_pid: u32) -> bool {
    window_pid != 0 && window_pid != our_pid
}

/// Records whatever currently has focus, so it can be restored on dismissal.
/// The window that had focus before the launcher took it.
///
/// Read by placement, which needs the screen that window was on. Only ever
/// handed straight back to Win32, so a handle that has since closed is the
/// caller's problem to survive rather than something to check here.
#[cfg(windows)]
pub(crate) fn previous_foreground() -> Option<isize> {
    *PREVIOUS_FOREGROUND
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

pub fn remember_foreground() {
    #[cfg(windows)]
    {
        // SAFETY: GetForegroundWindow takes nothing and returns a handle or
        // null. Nothing is dereferenced.
        let hwnd = unsafe { GetForegroundWindow() };

        let worth_keeping = if hwnd.0.is_null() {
            None
        } else {
            let mut pid = 0u32;
            // SAFETY: the handle came from GetForegroundWindow, and `pid` is a
            // local the call only writes into.
            unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
            // SAFETY: takes nothing, returns this process's id.
            let ours = unsafe { GetCurrentProcessId() };

            worth_returning_to(pid, ours).then_some(hwnd.0 as isize)
        };

        let mut slot = PREVIOUS_FOREGROUND
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *slot = worth_keeping;
    }
}

/// Drops the remembered window, so dismissal leaves focus where it is.
///
/// **Required after anything that deliberately focuses another window.**
/// Dismissal restores whatever was in front before the launcher appeared, so
/// without this, switching to a window works and is then immediately undone by
/// the launcher getting out of the way. Measured: the switcher restored a
/// minimized window, focused it, and control landed back on the window the
/// user had summoned Flashrail from.
///
/// Launching an application usually survives this by accident, because the new
/// process takes the foreground after the restore has already run. Focusing a
/// window that already exists loses that race every time.
pub fn forget_foreground() {
    #[cfg(windows)]
    {
        let mut slot = PREVIOUS_FOREGROUND
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *slot = None;
    }
}

/// Hands focus back to whatever had it before the launcher appeared.
pub fn restore_foreground() {
    #[cfg(windows)]
    {
        let previous = PREVIOUS_FOREGROUND
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();

        if let Some(raw) = previous {
            let hwnd = HWND(raw as *mut core::ffi::c_void);
            // SAFETY: the handle came from GetForegroundWindow. If the window
            // has since closed, SetForegroundWindow returns false rather than
            // faulting, which is why the result is ignored.
            unsafe {
                let _ = SetForegroundWindow(hwnd);
            }
        }
    }
}

/// Brings a window to the front, working around Windows' focus-stealing rules.
///
/// `SetForegroundWindow` is refused for a process that does not own the
/// current foreground window. Attaching to that window's input queue for the
/// duration of the call makes Windows treat the change as user-driven, which
/// is the standard approach and what every launcher on this platform does.
///
/// Asked plainly first, and through the attach only when Windows refuses: a
/// process allowed to take the foreground (the summon key's `WM_HOTKEY` allows
/// it) takes it outright. The attach is no substitute for that. With another
/// program's window activating as the summon ran (a form shown as the summon
/// was sent, `a_summon_as_another_programs_window_appears_takes_the_keyboard`),
/// the attach put the launcher in front and its thread lost its active window
/// right after the detach: `GetForegroundWindow` named the launcher while
/// `GetGUIThreadInfo` of its thread named no active window and no focus, so
/// typing reached nothing (16 of 16 runs; asked plainly first, 0 of 6).
///
/// Says whether the window really ended up in front. It used to throw that
/// answer away, and a launcher that is up but has not got the keyboard looks
/// exactly like a launcher that is broken: the user types and the characters go
/// to whatever they were doing before.
#[cfg(windows)]
pub fn force_foreground(hwnd: HWND) -> bool {
    // SAFETY: all handles and thread ids come from Win32 itself, and the
    // attach is unwound before returning in every path.
    unsafe {
        if SetForegroundWindow(hwnd).as_bool() && holds_the_keyboard(hwnd) {
            return true;
        }

        let foreground = GetForegroundWindow();
        let foreground_thread = GetWindowThreadProcessId(foreground, None);
        let this_thread = GetCurrentThreadId();

        let taken = if foreground_thread != 0 && foreground_thread != this_thread {
            let _ = AttachThreadInput(foreground_thread, this_thread, true);
            let taken = SetForegroundWindow(hwnd).as_bool();
            let _ = AttachThreadInput(foreground_thread, this_thread, false);
            taken
        } else {
            SetForegroundWindow(hwnd).as_bool()
        };

        // Asked again rather than trusted, because the call returns false in
        // cases where the change went through anyway. Reporting a problem the
        // user does not have is worse than reporting nothing.
        taken || GetForegroundWindow() == hwnd
    }
}

/// Makes `hwnd` the active window of its own thread when it is in front without being that, where
/// typing reaches nothing: the state [`force_foreground`]'s attach can leave, sometimes with no
/// message to say so. Called on the window's own thread. True when nothing was wrong.
#[cfg(windows)]
pub fn take_the_keyboard_in_front(hwnd: HWND) -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{SetActiveWindow, SetFocus};
    // SAFETY: reads the window in front, and makes a window of this thread its active one.
    unsafe {
        if GetForegroundWindow() != hwnd || holds_the_keyboard(hwnd) {
            return true;
        }
        let _ = SetActiveWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
    }
    let holds = holds_the_keyboard(hwnd);
    crate::say!("the launcher was in front without the keyboard; it has it now: {holds}");
    false
}

/// Whether `hwnd` is the window in front and the active window of its own
/// thread, which is where the keyboard goes.
#[cfg(windows)]
fn holds_the_keyboard(hwnd: HWND) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetGUIThreadInfo, GUITHREADINFO};
    let mut info = GUITHREADINFO {
        cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: reads the thread that owns a window handle, and that thread's
    // windows into an owned, sized out-parameter.
    unsafe {
        let thread = GetWindowThreadProcessId(hwnd, None);
        GetForegroundWindow() == hwnd
            && GetGUIThreadInfo(thread, &mut info).is_ok()
            && info.hwndActive == hwnd
    }
}

/// Why the launcher is on screen without the keyboard.
///
/// Only reasons Flashrail can name. There is no `Unknown`, deliberately: a trouble
/// the reader cannot act on teaches them the surface is noise, and a failed
/// `SetForegroundWindow` on its own is not evidence of anything they could do
/// something about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blocked {
    /// The window in front belongs to a program running with more privilege
    /// than Flashrail, and Windows will not let a lower one take the keyboard from
    /// it. This is also why the summon key itself does nothing while such a
    /// window has focus.
    Elevated,
    /// Something is running full screen or presenting, so it owns the display
    /// and the launcher is behind it.
    FullScreen,
}

/// What to tell the user about a summon that did not get the keyboard.
///
/// Its own function so the rule can be read and tested without a screen, a
/// keyboard or an administrator. The order matters: an elevated window in front
/// is the case the user can do something about, and a full-screen game running
/// as administrator is both.
///
/// **The two readings are asked for rather than handed over.** Each is a call
/// into Windows, and this runs between a key being pressed and the launcher
/// being on screen, which is the one path in this application that may not
/// spend anything it does not have to. On the summon that worked, which is
/// every summon, neither is asked.
pub fn blocked_by(
    took_focus: bool,
    elevated: impl FnOnce() -> bool,
    full_screen: impl FnOnce() -> bool,
) -> Option<Blocked> {
    if took_focus {
        return None;
    }

    if elevated() {
        return Some(Blocked::Elevated);
    }

    if full_screen() {
        return Some(Blocked::FullScreen);
    }

    None
}

/// The one focus trouble, named once so the report and the withdrawal cannot
/// disagree about which failure they mean.
const FOREGROUND_TROUBLE: &str = "summon-foreground";

/// The same failure met while taking a picture rather than while summoning.
///
/// Its own name, because a screenshot key that could not take the keyboard must
/// not have its report withdrawn by the next summon that could. They are two
/// keys and they fail independently.
const CAPTURE_FOREGROUND_TROUBLE: &str = "capture-foreground";

/// Says out loud that the launcher is up but has not got the keyboard.
#[cfg(windows)]
fn report_focus(core: &'static Core, took_focus: bool) {
    match focus_message(took_focus, "the launcher") {
        Some(message) => crate::status::report(core, FOREGROUND_TROUBLE, message, None),
        None => crate::status::resolved(core, FOREGROUND_TROUBLE),
    }
}

#[cfg(not(windows))]
fn report_focus(_core: &'static Core, _took_focus: bool) {}

/// The same, for the window a screenshot key puts up.
///
/// The screenshot key is blocked by exactly the rule the summon key is, and
/// until now it was the one of the two that failed without a word.
#[cfg(windows)]
pub(crate) fn report_capture_focus(core: &'static Core, took_focus: bool) {
    match focus_message(took_focus, "the capture overlay") {
        Some(message) => crate::status::report(core, CAPTURE_FOREGROUND_TROUBLE, message, None),
        None => crate::status::resolved(core, CAPTURE_FOREGROUND_TROUBLE),
    }
}

/// What to say about a window that is up without the keyboard, if anything.
///
/// The message and not the reporting, so each caller hands `status::report` its
/// own named constant. A trouble id that arrives as a parameter cannot be
/// checked against the place that withdraws it, and `verify:source` refuses one.
///
/// `what` names the window in the reader's terms rather than Flashrail's: the window
/// label is an implementation detail and "capture" is not a noun anybody typed.
#[cfg(windows)]
fn focus_message(took_focus: bool, what: &str) -> Option<String> {
    // Cheap, and it is the whole happy path: nothing was wrong, so nothing is
    // said, and anything said last time stops being said.
    let Some(blocked) = blocked_by(took_focus, foreground_is_elevated, presenting) else {
        // A refusal with no cause to name still belongs in the log, which is
        // the only place with a timestamp and an ordering and is what a bug
        // report needs. It does not belong on the surface, which is for things
        // the reader can act on.
        if !took_focus {
            crate::say!("{what} did not get the foreground, and nothing says why");
        }

        return None;
    };

    Some(match blocked {
        Blocked::Elevated => "The window in front is running as administrator, so Windows will \
                              not let Flashrail take the keyboard from it. Flashrail has to be started as \
                              administrator too to work over that program."
            .to_string(),
        Blocked::FullScreen => {
            format!("A program is running full screen, so {what} opened behind it and did not get the keyboard.")
        }
    })
}

/// Whether the window in front belongs to a process this one may not touch.
///
/// Asked by trying to open it for the least a process can be opened for. A
/// refusal is what a higher integrity level looks like from below, and it is
/// the same refusal that stops the summon key reaching Flashrail at all while such a
/// window has focus.
#[cfg(windows)]
fn foreground_is_elevated() -> bool {
    use windows::Win32::Foundation::{CloseHandle, E_ACCESSDENIED};
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

    // SAFETY: the window handle comes from Windows and the process id is a
    // local the call only writes into.
    unsafe {
        let foreground = GetForegroundWindow();
        let mut pid = 0u32;
        GetWindowThreadProcessId(foreground, Some(&mut pid));

        if pid == 0 || pid == GetCurrentProcessId() {
            return false;
        }

        match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(handle) => {
                let _ = CloseHandle(handle);
                false
            }
            // Only a refusal. A process that has since exited fails differently
            // and is not something to tell anybody about.
            Err(err) => err.code() == E_ACCESSDENIED,
        }
    }
}

/// Whether something owns the display.
///
/// The shell's own answer, which is what decides whether Windows itself will
/// show a notification, so it already covers exclusive full-screen Direct3D,
/// a full-screen store app and presentation mode.
#[cfg(windows)]
fn presenting() -> bool {
    use windows::Win32::UI::Shell::{
        SHQueryUserNotificationState, QUNS_BUSY, QUNS_PRESENTATION_MODE,
        QUNS_RUNNING_D3D_FULL_SCREEN,
    };

    // SAFETY: takes nothing and returns a value.
    let state = unsafe { SHQueryUserNotificationState() };

    let Ok(state) = state else {
        return false;
    };

    state == QUNS_BUSY || state == QUNS_RUNNING_D3D_FULL_SCREEN || state == QUNS_PRESENTATION_MODE
}

/// The launcher's comings and goings, as the brain keeps them.
///
/// Two counts, because they answer two different questions. The dismissal
/// count says whether a loss of focus is still news: every dismissal advances
/// it before anything that could take the focus away, so a deactivation
/// stamped before a dismissal is recognised as that dismissal's own and does
/// nothing, and one dismissal runs [`went_away`] once. The sleep count says
/// whether a pending release of the extension views still stands: arming it
/// and every summon advance it, so only the newest timer acts.
#[derive(Default)]
pub struct Launcher {
    dismissals: AtomicU64,
    sleeps: AtomicU64,
    went: AtomicU64,
    /// The icon cache being written, and whether another write was asked for meanwhile.
    saving: AtomicBool,
    again: AtomicBool,
    /// How long a dismissal stands before the views are let go, in milliseconds; zero for
    /// `sleep::SLEEP_AFTER`.
    release_after_ms: AtomicU64,
    /// The newest release timer's task.
    release: Mutex<Option<tokio::task::AbortHandle>>,
    /// The Pressure trim the last hide ran behind it, while memory was tight.
    trim: Mutex<Option<tokio::task::AbortHandle>>,
    /// The hold a capture overlay takes while it has the keyboard.
    capture: Mutex<Option<Hold<'static>>>,
}

impl Launcher {
    pub fn new() -> Launcher {
        Launcher::default()
    }

    /// The dismissal count now, stamped by the presenter when the launcher
    /// loses the focus and handed back to [`blurred`].
    pub fn stamp(&self) -> u64 {
        self.dismissals.load(Ordering::SeqCst)
    }

    /// Counts a dismissal. Called first by every dismissal, before anything
    /// that can deactivate the window.
    pub fn advance(&self) -> u64 {
        self.dismissals.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// How many times [`went_away`] has run in this process.
    pub fn went_away_count(&self) -> u64 {
        self.went.load(Ordering::SeqCst)
    }

    /// Claims the next sleep: the timer that holds the returned number is the newest.
    pub(crate) fn arm(&self) -> u64 {
        self.sleeps.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Whether the sleep armed as `armed` is still the newest.
    pub(crate) fn still_armed(&self, armed: u64) -> bool {
        self.sleeps.load(Ordering::SeqCst) == armed
    }

    /// Disarms any pending sleep: the launcher is coming back.
    fn disarm(&self) {
        self.sleeps.fetch_add(1, Ordering::SeqCst);
    }

    /// How long a dismissal stands before the views are let go: `sleep::SLEEP_AFTER` unless
    /// a case set its own.
    pub fn release_after(&self) -> std::time::Duration {
        match self.release_after_ms.load(Ordering::SeqCst) {
            0 => crate::sleep::SLEEP_AFTER,
            ms => std::time::Duration::from_millis(ms),
        }
    }

    /// Sets how long a dismissal stands before the views are let go, for a case that cannot
    /// wait the real twenty seconds.
    pub fn set_release_after(&self, after: std::time::Duration) {
        self.release_after_ms
            .store(after.as_millis().max(1) as u64, Ordering::SeqCst);
    }

    /// Keeps the newest release timer's task, so a case can wait for it.
    pub(crate) fn releasing(&self, task: tokio::task::AbortHandle) {
        *self.release.lock().unwrap_or_else(|p| p.into_inner()) = Some(task);
    }

    /// Holds `task`, a hide's Pressure trim, as that hide's work.
    pub(crate) fn trimming(&self, task: tokio::task::AbortHandle) {
        *self.trim.lock().unwrap_or_else(|p| p.into_inner()) = Some(task);
    }

    /// Whether what the last hide started behind it is done: the icon cache's write, the
    /// views' release timer, and a Pressure trim when memory was tight.
    pub fn behind_the_hide_done(&self) -> bool {
        let done = |task: &Mutex<Option<tokio::task::AbortHandle>>| {
            task.lock()
                .unwrap_or_else(|p| p.into_inner())
                .as_ref()
                .is_none_or(|task| task.is_finished())
        };
        !self.saving.load(Ordering::SeqCst) && done(&self.release) && done(&self.trim)
    }

    /// Takes the capture's hold, replacing one already taken rather than
    /// adding to it, so one [`Launcher::release_capture`] always lets go.
    pub(crate) fn hold_for_capture(&self, blur: &'static DismissOnBlur) {
        let previous = self
            .capture
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .replace(blur.hold(Holder::Capture));
        drop(previous);
    }

    /// Lets go of the capture's hold, if one is taken.
    pub(crate) fn release_capture(&self) {
        let hold = self
            .capture
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        drop(hold);
    }
}

/// Who is holding the launcher on screen through a loss of focus.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Holder {
    /// A capture overlay has the keyboard; a screenshot of Flashrail is a screenshot like any other.
    Capture,
}

/// Whether clicking away dismisses the launcher, asked at the moment it does.
///
/// Its own value rather than a read of the preferences, because the answer is
/// needed by the blur guard, which runs on the UI thread and must not wait on
/// the preferences' async lock. Three things decide it: what the setting says,
/// whether the environment turned it off for this run (`FLASHRAIL_NO_AUTOHIDE`, so
/// devtools can take the focus without the launcher vanishing), and whether
/// anything is holding the launcher on screen.
///
/// ## The holds
///
/// Taking a screenshot used to dismiss the launcher first, "or it is in the
/// picture". That was the wrong way round: a picture with Flashrail in it is a
/// picture somebody chose to take with Flashrail open, and the one screenshot it
/// made impossible was a screenshot of Flashrail itself. The overlay takes the
/// keyboard, which reads as clicking away, so the capture holds the launcher
/// for as long as the overlay is up and lets go when it hides. A picker holds
/// nothing: the launcher is put away before one is shown (`pickers`).
///
/// A hold is a guard, keyed by its holder, and dropping it lets go. Nothing
/// but the settings save writes the setting: a holder that switched the
/// setting off and on again would switch dismissal on for somebody who had
/// turned it off.
pub struct DismissOnBlur {
    wanted: AtomicBool,
    forced_off: bool,
    holds: Mutex<BTreeMap<Holder, usize>>,
}

impl DismissOnBlur {
    /// `wanted` from the preferences; `forced_off` from the environment, for the whole run.
    pub fn new(wanted: bool, forced_off: bool) -> DismissOnBlur {
        DismissOnBlur {
            wanted: AtomicBool::new(wanted),
            forced_off,
            holds: Mutex::new(BTreeMap::new()),
        }
    }

    /// The preference changed. Its only writer is the settings save.
    pub fn set(&self, yes: bool) {
        self.wanted.store(yes, Ordering::SeqCst);
    }

    /// What the preference says, whatever holds it.
    pub fn wanted(&self) -> bool {
        self.wanted.load(Ordering::SeqCst)
    }

    /// Holds the launcher on screen through losses of focus until the guard is dropped.
    pub fn hold(&self, holder: Holder) -> Hold<'_> {
        let mut holds = self.holds.lock().unwrap_or_else(|p| p.into_inner());
        *holds.entry(holder.clone()).or_insert(0) += 1;
        Hold { blur: self, holder }
    }

    /// Whether anything holds the launcher on screen.
    pub fn held(&self) -> bool {
        !self
            .holds
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_empty()
    }

    /// Whether losing focus right now should dismiss the launcher.
    pub fn dismisses(&self) -> bool {
        !self.forced_off && self.wanted() && !self.held()
    }
}

/// What the presenter read at the moment the launcher lost the keyboard: the signs that a person
/// sent it elsewhere. With none of them, a program took it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Leaving {
    /// A mouse button went down since the launcher last saw one, with the pointer off it.
    pub pressed_elsewhere: bool,
    /// Alt, Ctrl or a Windows key is down: Alt+Tab, or a chord of another program's.
    pub chord_held: bool,
    /// How long ago the launcher was pressed, or got Enter, a Windows key or a chord, since it
    /// came up. What that opened may come forward for [`ACTED`].
    pub acted: Option<Duration>,
}

/// How long after a press or Enter in the launcher a window coming forward is the person's doing.
pub const ACTED: Duration = Duration::from_secs(3);

impl Leaving {
    /// Whether a person sent the keyboard elsewhere.
    pub fn by_the_person(&self) -> bool {
        self.pressed_elsewhere || self.chord_held || self.acted.is_some_and(|ago| ago <= ACTED)
    }
}

/// Whether the launcher stays up when a program takes the keyboard by itself, and how often it
/// has taken the keyboard back lately.
///
/// Its own value for the reason [`DismissOnBlur`] is: the blur guard asks it on the UI thread.
/// An app starting takes the keyboard again and again as its window is made and shown: one plain
/// window took it five times in 600 ms. So the launcher takes it back each time, up to
/// [`StayOpen::MOST`] times in [`StayOpen::WITHIN`]. A program that goes on taking it wins, and
/// the launcher is put away.
pub struct StayOpen {
    wanted: AtomicBool,
    taken_back: Mutex<VecDeque<Instant>>,
}

impl StayOpen {
    pub const MOST: usize = 24;
    pub const WITHIN: Duration = Duration::from_secs(10);

    pub fn new(wanted: bool) -> StayOpen {
        StayOpen {
            wanted: AtomicBool::new(wanted),
            taken_back: Mutex::new(VecDeque::new()),
        }
    }

    /// The preference changed. Its only writer is the settings save.
    pub fn set(&self, yes: bool) {
        self.wanted.store(yes, Ordering::SeqCst);
    }

    /// What the preference says.
    pub fn wanted(&self) -> bool {
        self.wanted.load(Ordering::SeqCst)
    }

    /// Whether to take the keyboard back from a program that took it at `now`; a yes is counted.
    pub fn takes_back(&self, now: Instant) -> bool {
        if !self.wanted() {
            return false;
        }
        let mut times = self.taken_back.lock().unwrap_or_else(|p| p.into_inner());
        while times
            .front()
            .is_some_and(|then| now.duration_since(*then) > Self::WITHIN)
        {
            times.pop_front();
        }
        if times.len() >= Self::MOST {
            return false;
        }
        times.push_back(now);
        true
    }
}

/// One hold on the launcher; dropping it lets go.
pub struct Hold<'a> {
    blur: &'a DismissOnBlur,
    holder: Holder,
}

impl Drop for Hold<'_> {
    fn drop(&mut self) {
        let mut holds = self.blur.holds.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(count) = holds.get_mut(&self.holder) {
            *count -= 1;
            if *count == 0 {
                holds.remove(&self.holder);
            }
        }
    }
}

/// What the brain does as the launcher is about to be shown.
///
/// Called by the presenter before it places and shows the window, then
/// [`shown`] once it is up. In this order: the summon's timer starts, the
/// window in front is remembered for the dismissal to hand back, any pending
/// release of the extension views is disarmed, and the window list is read
/// behind.
pub fn show(core: &'static Core) {
    // Before anything, so what is measured is what somebody waited for rather
    // than what was left after the parts that were easy to instrument.
    core.timings.summon_began();

    // The rest a hide began is over: none of its trims runs while the launcher is up.
    crate::resources::shown(core);
    core.file_index.summon();
    // Browser tabs are read once a summon, so a summon starts with none held; and its first
    // history search makes each history copy fresh (D247 b).
    core.open_tabs.forget();
    core.history_copies.summoned();

    // Before the window is placed, because placing by the active window needs
    // the window that was active a moment ago.
    remember_foreground();

    core.launcher.disarm();

    /*
     * The window list, read while somebody is deciding what to type.
     *
     * The search path will not enumerate the desktop itself, so without this
     * the first search of a session would be answered from the list as it was
     * when the launcher was last closed. Started here, it has the time it
     * takes to read the screen and press a key to land, which is longer than
     * it needs.
     *
     * Off this thread: it is the one about to paint.
     */
    crate::windowing::refresh_behind(core);
}

/// The launcher is up, and `took_focus` says whether it got the keyboard.
pub fn shown(core: &'static Core, took_focus: bool) {
    // A launcher that is on screen without the keyboard is the failure this
    // whole file exists to prevent, and until now it happened in silence.
    report_focus(core, took_focus);

    // The other half of the number comes back from the view, because only it
    // knows when it painted.
    core.timings.summon_shown();
}

/// Shows the launcher already in the window switcher.
///
/// Always shows rather than toggling. A switcher key is pressed to get
/// somewhere, and a second press meaning "put it away" would make holding the
/// key to look through the list impossible.
///
/// The presenter decides what the switcher looks like. The brain knows which
/// windows exist; it has no business knowing which screen the launcher is
/// showing.
pub fn show_switcher(core: &'static Core) {
    core.shell.summon(Summon::Switcher);
}

/// Shows the launcher with the action panel open on what was selected.
///
/// The same shape as `show_switcher`: the brain decides what is there, the
/// presenter decides what that looks like. Explorer has already been read or
/// Ctrl+C pressed by the time this is called, which is the part that had to
/// happen while something else was in front.
///
/// Nothing is shown for an empty list. A launcher that appears to say "there
/// was nothing selected" has taken the screen away from whatever the person
/// was doing to tell them their key did nothing, and the log already says so.
pub fn show_actions(core: &'static Core, objects: &[crate::object::Object]) {
    if objects.is_empty() {
        return;
    }

    core.shell.summon(Summon::ActOn(objects.to_vec()));
}

/// Shows the launcher, optionally asking it to run something on arrival.
///
/// The same shape as `show_switcher`: the brain asks for the window and says
/// what was asked for, and the presenter decides what that looks like. A tray
/// entry that summoned the launcher and then left the user to type the
/// command name again would not be worth having.
///
/// Always shows rather than toggling. Choosing "Clipboard History" from a menu
/// means "put that on screen", never "put the launcher away".
pub fn show_with(core: &'static Core, command: Option<String>) {
    core.shell.summon(match command {
        Some(id) => Summon::Run(id),
        None => Summon::Show {
            pressed_at: Instant::now(),
        },
    });
}

/// Shows the welcome, the first time Flashrail runs here: a window of its own, not the launcher,
/// so it is still there after a look at something else.
pub fn show_welcome(core: &'static Core) {
    core.shell.summon(Summon::Welcome);
}

/// Puts the launcher away from the brain's side, and returns the focus.
///
/// In this order, and from any thread: the dismissal is counted first, so a
/// loss of focus the hide causes is recognised as this dismissal's own; then
/// what has to happen however the launcher went away, its file writes behind;
/// then one request to the presenter, which hides the window and, unless the
/// focus already went somewhere the person chose, hands it back to the window
/// that had it. Nothing here waits for the presenter; the answer arrives once
/// it has done both, for a caller about to type into that window. Dropping the
/// answer does not stop the dismissal.
pub fn dismiss(core: &'static Core, how: Dismiss) -> crate::presenter::PutAway {
    put_away(core);
    core.shell.dismiss(how)
}

/// A dismissal the presenter started itself (Escape, a close, the summon key
/// on a launcher that has the keyboard): counted first, then everything every
/// dismissal runs. The presenter hides the window and hands the keyboard back
/// after this returns.
pub fn put_away(core: &'static Core) {
    core.launcher.advance();
    went_away(core);
}

/// The launcher lost the focus; whether that dismisses it.
///
/// `stamped` is the dismissal count the presenter read at the loss of focus.
/// A dismissal since then makes it stale, so the hide that dismissal sent is
/// never answered with a second dismissal. Otherwise, when clicking away
/// dismisses, this one is counted and the launcher has gone away, and the
/// answer is true: the presenter hides it and hands nothing back, because the
/// focus is already where the person put it.
pub fn blurred(core: &'static Core, stamped: u64) -> bool {
    if core.launcher.stamp() != stamped || !core.dismiss_on_blur.dismisses() {
        return false;
    }

    core.launcher.advance();
    went_away(core);
    true
}

/// A program took the keyboard from the launcher by itself ([`Leaving`]); whether the launcher
/// stays up and the presenter takes the keyboard back.
///
/// Only where the loss would dismiss it: a launcher that is held, or kept up by the setting,
/// stays as [`blurred`] leaves it. A yes is counted against [`StayOpen::MOST`].
pub fn stays(core: &'static Core, stamped: u64, now: Instant) -> bool {
    core.launcher.stamp() == stamped
        && core.dismiss_on_blur.dismisses()
        && core.stay_open.takes_back(now)
}

/// The launcher lost the keyboard and stays on the screen without it (held, or kept up by the
/// setting): the file index goes back to waiting as it does while the launcher is hidden, so a
/// launcher left up behind other windows does not keep it reading every change on the disk.
pub fn kept_away(core: &'static Core) {
    core.file_index.hide();
}

/// The launcher has the keyboard again: the file index reads changes as they come, as it does
/// from every summon.
pub fn regained(core: &'static Core) {
    core.file_index.summon();
}

/// Whether the window in front keeps the keyboard however it came by it: one of a program run as
/// administrator, over which Windows hides the keys and buttons [`Leaving`] is read from, or one
/// that owns the whole display.
#[cfg(windows)]
pub fn front_keeps_the_keyboard() -> bool {
    foreground_is_elevated() || presenting()
}

/// Everything that has to happen however the launcher went away.
///
/// Every route reaches it: a dismissal the brain starts, and one the view
/// starts (Escape, a launch, the summon key, clicking away). Handing the focus
/// back is not here, because it is the presenter's, after the hide, and only
/// when the focus did not already go somewhere the person picked. What the
/// routes have in common is here, so another route cannot quietly do half of
/// it. Its writes run behind, so a caller on the UI thread never waits on the
/// disk.
pub fn went_away(core: &'static Core) {
    core.launcher.went.fetch_add(1, Ordering::SeqCst);

    // A card about the row somebody was looking at (Shut Down, Empty Recycle Bin) lapses with
    // the window. Every other question stays, and the next summon draws it again.
    core.questions.withdraw_lapsing(core);

    /*
     * The documents read out of every jump list on the machine.
     *
     * Up to three hundred paths, held so that the words typed after "recent"
     * narrow the list without reading two hundred files per letter. That
     * reason ends when the window does, and a launcher sitting hidden with a
     * list of what somebody has been working on is holding it for nobody:
     * about forty kilobytes, and the more interesting half of the objection is
     * that it is forty kilobytes of their documents.
     *
     * Dropped rather than left to expire, because `Fresh` keeps its last
     * reading past its window and only replaces it when something asks again.
     *
     * The terminal profiles beside it are deliberately left: eight short
     * strings, against a settings file that has to be read and parsed to get
     * them back.
     */
    core.fresh_jumplists.forget();
    // The tabs this summon read are its own: the next summon reads them again, and makes the
    // history copies fresh again; a search that begins before then copies and reads nothing.
    core.open_tabs.forget();
    core.history_copies.hidden();

    // Arms a timer rather than letting go now: coming straight back is the
    // ordinary way this is used, and that path must stay free.
    crate::sleep::sleep_soon(core);
    core.file_index.hide();
    // And the caches' own trims, each a deadline of its own after this hide.
    crate::resources::hidden(core);

    save_icons(core);
}

/// Writes the icons extracted since the last time, behind the caller.
///
/// This is the moment nobody is waiting for anything: the launcher has just
/// gone away. Writing on every insert instead would mean a megabyte of base64
/// written while somebody scrolls a list. One write at a time: a write asked
/// for while one runs is done once more after it, so two writers never share
/// the staging file.
fn save_icons(core: &'static Core) {
    let launcher = &core.launcher;
    launcher.again.store(true, Ordering::SeqCst);
    if launcher.saving.swap(true, Ordering::SeqCst) {
        return;
    }

    core.threads.handle().spawn_blocking(move || loop {
        launcher.again.store(false, Ordering::SeqCst);
        core.icons.save();
        launcher.saving.store(false, Ordering::SeqCst);

        // Asked again while that one ran, and nobody else has taken it up.
        if !launcher.again.load(Ordering::SeqCst) || launcher.saving.swap(true, Ordering::SeqCst) {
            break;
        }
    });
}

/// Whether the icon cache is being written now.
pub fn saving_icons(core: &Core) -> bool {
    core.launcher.saving.load(Ordering::SeqCst)
}

/// Whether any of Flashrail's windows is on screen.
///
/// Asked by the weather reading a widget polls for, so a poll that outlives
/// the window it was drawn in costs a visibility check rather than a network
/// call. The window layer already stops polling when it is told it was
/// hidden; this is the same rule stated where it cannot be forgotten by a
/// second caller.
///
/// Every window rather than the launcher alone: a widget can be pinned in
/// the launcher's chin and shown on the board, and a reading is worth taking
/// if anything is showing it.
pub fn anything_visible(core: &'static Core) -> bool {
    core.shell.anything_visible()
}

/// The summon key or the tray: show, or put away if shown and focused.
///
/// The presenter decides which, from what the window is doing when the
/// request arrives: visibility alone is not enough, because the window can be
/// visible but behind something else, and then the key means "bring it
/// here". `pressed_at` is stamped by whoever saw the key or the click.
pub fn toggle_main(core: &'static Core, pressed_at: Instant) {
    core.shell.summon(Summon::Toggle { pressed_at });
}

/// Flashrail was launched again while it runs, and the launch asked for nothing else: the summon
/// it forwards, which checks the keyboard hook afterwards (`hotkeys::Heard::BySecondLaunch`).
pub fn from_a_second_launch(core: &'static Core) {
    crate::hotkeys::dispatch(
        core,
        crate::hotkeys::Target::Summon,
        crate::hotkeys::Heard::BySecondLaunch,
        Instant::now(),
    );
}

#[cfg(all(test, windows))]
mod tests {
    use super::worth_returning_to;

    /// The backdrop's handle lends the HWND it was given as a Win32 handle, and
    /// refuses a null one rather than lending a window that is not there.
    #[test]
    fn a_handle_lends_its_hwnd_and_refuses_none() {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};

        let lent = super::Handle(0x1234)
            .window_handle()
            .expect("a handle")
            .as_raw();
        let RawWindowHandle::Win32(win32) = lent else {
            panic!("not a Win32 handle: {lent:?}");
        };
        assert_eq!(win32.hwnd.get(), 0x1234);

        assert!(super::Handle(0).window_handle().is_err());
    }

    /// Dismissing the launcher has to give focus back to the application the
    /// user came from, and one of Flashrail's own windows is never that.
    #[test]
    fn flashrails_own_windows_are_not_somewhere_to_return_to() {
        assert!(!worth_returning_to(4321, 4321));
    }

    #[test]
    fn another_application_is() {
        assert!(worth_returning_to(1234, 4321));
    }

    /// A window that reports no owning process is gone or going.
    #[test]
    fn a_window_with_no_process_is_not() {
        assert!(!worth_returning_to(0, 4321));
    }

    /// The plain blur is given only where Windows draws it: "Transparency effects" on and a
    /// local session; otherwise the page draws its surface solid. Only `Backdrop::Blur` asks
    /// this, which Spectral never takes (`Theme::material`): acrylic decides it for itself and
    /// falls back to its own solid colour, so this guards the other themes' blur alone.
    #[test]
    fn the_blur_shows_only_with_transparency_on_in_a_local_session() {
        assert!(super::glass_shows(true, false));
        assert!(
            !super::glass_shows(false, false),
            "transparency effects off"
        );
        assert!(!super::glass_shows(true, true), "a remote session");
        assert!(!super::glass_shows(false, true));
    }

    #[test]
    fn the_launchers_glass_shows_only_with_a_material_and_effects_on() {
        use super::{host_glass_shows, Backdrop};
        assert!(host_glass_shows(Backdrop::Acrylic, true, false, false));
        assert!(host_glass_shows(Backdrop::Blur, true, false, false), "any material asked for");
        assert!(!host_glass_shows(Backdrop::None, true, false, false), "no material asked for");
        assert!(!host_glass_shows(Backdrop::Acrylic, false, false, false), "effects off");
        assert!(!host_glass_shows(Backdrop::Acrylic, true, true, false), "a remote session");
        assert!(!host_glass_shows(Backdrop::Acrylic, true, false, true), "high contrast");
    }

    use super::{blocked_by, Blocked};
    use std::cell::Cell;

    /// A summon that got the keyboard says nothing, whatever else is true.
    ///
    /// A full-screen video plays while somebody uses the launcher over it every
    /// day of the week. Reporting that as a problem, on the summon that plainly
    /// worked, is how a status surface becomes something people stop reading.
    #[test]
    fn a_summon_that_worked_is_never_reported() {
        assert_eq!(blocked_by(true, || true, || true), None);
    }

    /// The summon that worked asks Windows nothing.
    ///
    /// Both readings are calls into the operating system, and this runs between
    /// a key being pressed and the launcher being on screen, which is the path
    /// this whole application is judged on. Every summon takes it, and the one
    /// that has something to report is the rare one.
    #[test]
    fn a_summon_that_worked_costs_no_calls_into_windows() {
        let asked = Cell::new(0);
        let count = || {
            asked.set(asked.get() + 1);
            true
        };

        blocked_by(true, count, count);

        assert_eq!(asked.get(), 0, "the summon path asked Windows something");
    }

    /// The reason the user can act on is the one they are told.
    ///
    /// A game running as administrator is both, and "start Flashrail as
    /// administrator" is a thing somebody can go and do. "Something is full
    /// screen" is not. Nothing is asked about the display once the answer is
    /// settled, which is the same rule as above rather than a second one.
    #[test]
    fn an_elevated_window_is_named_ahead_of_a_full_screen_one() {
        let looked_at_the_display = Cell::new(false);

        let blocked = blocked_by(
            false,
            || true,
            || {
                looked_at_the_display.set(true);
                true
            },
        );

        assert_eq!(blocked, Some(Blocked::Elevated));
        assert!(
            !looked_at_the_display.get(),
            "the display was asked about after the answer was already known"
        );

        assert_eq!(
            blocked_by(false, || true, || false),
            Some(Blocked::Elevated)
        );
    }

    #[test]
    fn a_full_screen_program_is_named_when_nothing_is_elevated() {
        assert_eq!(
            blocked_by(false, || false, || true),
            Some(Blocked::FullScreen)
        );
    }

    /// A failure with no cause Flashrail can name is not reported at all.
    ///
    /// `SetForegroundWindow` is refused for reasons that are none of the
    /// user's business and several that are transient. A trouble saying only
    /// that something went wrong is one nobody can act on, and the surface is
    /// worth having exactly because it is empty almost always.
    #[test]
    fn a_failure_with_no_nameable_cause_stays_out_of_the_surface() {
        assert_eq!(blocked_by(false, || false, || false), None);
    }
}

#[cfg(test)]
mod dismissal {
    use super::{DismissOnBlur, Holder};

    #[test]
    fn a_hold_outranks_the_setting_until_it_is_released() {
        let blur = DismissOnBlur::new(true, false);
        assert!(blur.dismisses());
        let hold = blur.hold(Holder::Capture);
        assert!(
            !blur.dismisses(),
            "the overlay taking focus is not clicking away"
        );
        drop(hold);
        assert!(blur.dismisses());
    }

    #[test]
    fn releasing_does_not_switch_the_setting_on() {
        let blur = DismissOnBlur::new(false, false);
        drop(blur.hold(Holder::Capture));
        assert!(!blur.dismisses());
        assert!(!blur.wanted());
    }

    /// Whether clicking away dismisses is answered now, not at startup.
    #[test]
    fn the_dismissal_setting_is_read_after_it_changes() {
        let blur = DismissOnBlur::new(true, false);
        assert!(blur.dismisses());

        blur.set(false);
        assert!(!blur.dismisses(), "turning it off still needs a restart");
    }
}

#[cfg(test)]
mod staying {
    use super::{Leaving, StayOpen, ACTED};
    use std::time::{Duration, Instant};

    /// Each sign alone says a person left; a launcher nobody touched lately was robbed.
    #[test]
    fn a_person_leaves_by_a_press_a_chord_or_what_they_just_ran() {
        let robbed = Leaving::default();
        assert!(!robbed.by_the_person());
        for left in [
            Leaving {
                pressed_elsewhere: true,
                ..robbed
            },
            Leaving {
                chord_held: true,
                ..robbed
            },
            Leaving {
                acted: Some(ACTED),
                ..robbed
            },
        ] {
            assert!(left.by_the_person(), "{left:?}");
        }
        let long_ago = Leaving {
            acted: Some(ACTED + Duration::from_millis(1)),
            ..robbed
        };
        assert!(!long_ago.by_the_person());
    }

    /// A program that goes on taking the keyboard wins after the last take-back, and the count
    /// starts again once the first has aged out.
    #[test]
    fn the_keyboard_is_taken_back_a_few_times_and_no_more() {
        let stay = StayOpen::new(true);
        let start = Instant::now();
        for n in 0..StayOpen::MOST {
            assert!(stay.takes_back(start), "take-back {n}");
        }
        assert!(!stay.takes_back(start + StayOpen::WITHIN));
        assert!(stay.takes_back(start + StayOpen::WITHIN + Duration::from_millis(1)));
    }

    #[test]
    fn turned_off_it_never_takes_the_keyboard_back() {
        let stay = StayOpen::new(true);
        stay.set(false);
        assert!(!stay.takes_back(Instant::now()));
    }
}
