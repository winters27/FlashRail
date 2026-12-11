//! Shared raw Win32 auxiliary window host and foreground hook.
//!
//! Functions in this module run only from `ui::drain`'s serve pass or from this
//! module's own `guard(`-wrapped WndProcs (raw Win32 windows, never inside GPUI
//! `window.update` / `cx.update` closures).

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use flashrail_core::display_map::to_device;
use flashrail_core::markup::Annotation;
use flashrail_core::recent::RecentEntry;
use flashrail_core::record::{RecordFormat, Sound};
use windows::core::{w, BOOL, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmEnableBlurBehindWindow, DwmSetWindowAttribute, DWMSBT_NONE, DWMSBT_TRANSIENTWINDOW,
    DWMWA_BORDER_COLOR, DWMWA_CLOAK, DWMWA_COLOR_NONE, DWMWA_SYSTEMBACKDROP_TYPE,
    DWMWA_TRANSITIONS_FORCEDISABLED, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_DONOTROUND, DWMWCP_ROUND, DWM_BB_BLURREGION, DWM_BB_ENABLE, DWM_BLURBEHIND,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, ClientToScreen, CombineRgn, CreateCompatibleDC, CreateDIBSection,
    CreateRectRgn, DeleteDC, DeleteObject, EndPaint, GetDC, GetMonitorInfoW, MonitorFromPoint,
    MonitorFromRect, ReleaseDC, SelectObject, SetWindowRgn, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL, PAINTSTRUCT, RGN_OR, SRCCOPY,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
    VK_CONTROL, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_MENU, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE,
    VK_TAB, VK_UP,
};
use windows::Win32::UI::Input::{
    GetRawInputData, RegisterRawInputDevices, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER,
    RIDEV_INPUTSINK, RIDEV_REMOVE, RID_INPUT, RIM_TYPEMOUSE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetCursorPos,
    GetForegroundWindow, GetWindowLongPtrW, GetWindowRect, IsWindow, IsZoomed, KillTimer,
    LoadCursorW, PostMessageW, RegisterClassW, SetCursor, SetLayeredWindowAttributes, SetTimer,
    SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowPos, ShowWindow, UpdateLayeredWindow,
    EVENT_SYSTEM_FOREGROUND, GWLP_USERDATA, GWL_EXSTYLE, HTCAPTION, HTCLIENT, HWND_TOPMOST,
    IDC_ARROW, IDC_HAND, IDC_SIZEALL, LWA_ALPHA, NCCALCSIZE_PARAMS, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOZORDER, SW_HIDE, SW_MINIMIZE, SW_SHOW, SW_SHOWNOACTIVATE, ULW_ALPHA,
    WA_INACTIVE, WDA_EXCLUDEFROMCAPTURE, WINDOW_EX_STYLE, WINDOW_STYLE, WINEVENT_OUTOFCONTEXT,
    WM_ACTIVATE, WM_APP, WM_CANCELMODE, WM_CAPTURECHANGED, WM_CHAR, WM_CLOSE, WM_DPICHANGED,
    WM_INPUT, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_NCCALCSIZE, WM_NCDESTROY, WM_NCLBUTTONDOWN, WM_PAINT, WM_RBUTTONDOWN,
    WM_RBUTTONUP, WM_SETCURSOR, WM_SIZE, WM_TIMER, WNDCLASSW, WNDPROC, WS_BORDER, WS_CAPTION,
    WS_CLIPSIBLINGS, WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_EX_WINDOWEDGE, WS_POPUP, WS_SYSMENU,
};

use crate::shell::{Command, NativeShell, Sender};
use crate::ui::capture::convert_image::{ConvertImageAction, ConvertImageModel};
use crate::ui::capture::convert_video::{ConvertVideoAction, ConvertVideoModel};
use crate::ui::capture::dialog_shell::{self, DialogCursor, DialogEvent};
use crate::ui::capture::markup::win_input::WM_MOUSELEAVE;
use crate::ui::capture::pin::{
    Bitmap, PinAction, PinCursor, PinEvent, PinKey, PinMods, PinMouseButton, PinPayload, PinView,
};
use crate::ui::capture::{
    backdrop, chrome, click_rings, countdown, pixels, rec_indicator, scroll_hud, toast,
};
use crate::ui::guard::guard;
use crate::ui::tray_menu::{
    MenuOutcome, MenuState, TrayCursor, TrayInput, TrayKey, TrayMenuModel,
};

/// The shortest and longest a clock timer is set for, in milliseconds.
const LEAST_MS: u32 = 1;
const MOST_MS: u32 = 60_000;

/// Timer identifiers for auxiliary hosts.
const TOAST_TIMER: usize = 1;
const SCROLL_HUD_TIMER: usize = 2;
const CLICK_RINGS_TIMER: usize = 3;
const INDICATOR_TIMER: usize = 4;
const GLASS_TIMER: usize = 5;

/// Mouse buttons that trigger a recording click ring (left, right, middle down).
const CLICK_BUTTONS_DOWN: u16 = 0x0001 | 0x0004 | 0x0010;

/// Extended styles for layered click-ring windows: layered, click-through, non-activating,
/// topmost, off the taskbar.
pub(crate) const RING_STYLE: WINDOW_EX_STYLE = WINDOW_EX_STYLE(
    WS_EX_LAYERED.0
        | WS_EX_TRANSPARENT.0
        | WS_EX_NOACTIVATE.0
        | WS_EX_TOOLWINDOW.0
        | WS_EX_TOPMOST.0,
);

/// Custom wake message posted to auxiliary windows.
pub(crate) const AUX_WAKE: u32 = WM_APP + 1;

/// Converts a stored raw handle integer to a Win32 `HWND`.
#[inline]
pub(crate) fn hwnd(raw: isize) -> HWND {
    HWND(raw as *mut core::ffi::c_void)
}

/// How long a Win32 timer should wait to reach `at` from `now`.
pub(crate) fn timer_ms(now: Instant, at: Instant) -> u32 {
    let wait = at.saturating_duration_since(now).as_millis();
    wait.clamp(u128::from(LEAST_MS), u128::from(MOST_MS)) as u32
}

/// Clears a per-host re-entrancy running flag however a pass ends.
pub(crate) struct Running<'a>(pub(crate) &'a Cell<bool>);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

/// A top-down 32-bit DIB section in a memory device context, shared by all raw Win32 surfaces.
pub(crate) struct Surface {
    pub(crate) dc: HDC,
    bitmap: HBITMAP,
    before: HGDIOBJ,
    pub(crate) bits: *mut u32,
    pub(crate) size: (u32, u32),
}

impl Surface {
    pub(crate) fn new(size: (u32, u32)) -> Option<Surface> {
        if size.0 == 0 || size.1 == 0 {
            return None;
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size.0 as i32,
                biHeight: -(size.1 as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        // SAFETY: creates a memory context and DIB section owned by this `Surface`, releasing both
        // on failure.
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return None;
            }
            let mut bits = std::ptr::null_mut();
            let bitmap = match CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0)
            {
                Ok(bitmap) if !bits.is_null() => bitmap,
                made => {
                    if let Ok(bitmap) = made {
                        let _ = DeleteObject(bitmap.into());
                    }
                    let _ = DeleteDC(dc);
                    return None;
                }
            };
            let before = SelectObject(dc, bitmap.into());
            Some(Surface {
                dc,
                bitmap,
                before,
                bits: bits.cast(),
                size,
            })
        }
    }

    /// Copies `pixels` (`0x00RRGGBB` or premultiplied `0xAARRGGBB`) into the DIB.
    pub(crate) fn write(&self, pixels: &[u32]) {
        let words = (self.size.0 as usize * self.size.1 as usize).min(pixels.len());
        // SAFETY: `self.bits` holds `size.0 * size.1` words and `words` is no more.
        unsafe { std::ptr::copy_nonoverlapping(pixels.as_ptr(), self.bits, words) };
    }

    /// Blits this surface onto `target` at `(0, 0)`.
    pub(crate) fn blit(&self, target: HDC) {
        // SAFETY: both contexts are live for the call.
        let _ = unsafe {
            BitBlt(
                target,
                0,
                0,
                self.size.0 as i32,
                self.size.1 as i32,
                Some(self.dc),
                0,
                0,
                SRCCOPY,
            )
        };
    }

    /// Blits this surface immediately onto `window`'s client area.
    pub(crate) fn blit_now(&self, window: HWND) {
        // SAFETY: acquires and releases the window's device context on the UI thread.
        unsafe {
            let target = GetDC(Some(window));
            if target.is_invalid() {
                return;
            }
            self.blit(target);
            ReleaseDC(Some(window), target);
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        // SAFETY: restores the prior bitmap and frees our DIB and memory DC.
        unsafe {
            SelectObject(self.dc, self.before);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

/// Window style presets matching winit-0.30.13's Win32 attributes (`window_state.rs:256-259`,
/// `event_loop.rs:1161-1197`) and Snapflare's per-surface presenter rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AuxStyle {
    /// Redirected click-through popup (Toast, Countdown, ScrollHud): `WS_POPUP` + layered/transparent/noactivate.
    PopupClickThrough,
    /// Winit-matching frameless window with undecorated shadow (`WS_CAPTION | WS_BORDER | WS_CLIPSIBLINGS | WS_SYSMENU` + `WS_EX_WINDOWEDGE`).
    FramelessShadow { topmost: bool, skip_taskbar: bool },
    /// Winit-matching transparent glass window (TrayMenu, Convert): frameless-shadow styles plus DWM blur-behind + transient acrylic backdrop.
    Glass { topmost: bool, skip_taskbar: bool },
    /// Winit-matching plain floating window without undecorated shadow (Pin): frameless winit styles without the +1 top/bottom shadow tweak.
    PlainFloating { topmost: bool, skip_taskbar: bool },
}

impl AuxStyle {
    pub(crate) fn undecorated_shadow(self) -> bool {
        matches!(self, AuxStyle::FramelessShadow { .. })
    }

    pub(crate) fn is_glass(self) -> bool {
        matches!(self, AuxStyle::Glass { .. })
    }
}

/// Computes the exact `(WINDOW_STYLE, WINDOW_EX_STYLE)` pair for `spec`.
pub(crate) fn winit_window_styles(spec: AuxStyle) -> (WINDOW_STYLE, WINDOW_EX_STYLE) {
    match spec {
        AuxStyle::PopupClickThrough => (
            WS_POPUP,
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE,
        ),
        AuxStyle::Glass {
            topmost,
            skip_taskbar,
        } => {
            // Popup style with no caption or system menu so DWM never paints a
            // ghost close (`X`) button through the translucent glass header;
            // Windows 11 still applies rounded corners, border ring, drop shadow,
            // and transient acrylic backdrop via DWM attributes.
            let style = WS_POPUP | WS_CLIPSIBLINGS;
            let mut ex = WINDOW_EX_STYLE(0);
            if topmost {
                ex |= WS_EX_TOPMOST;
            }
            if skip_taskbar {
                ex |= WS_EX_TOOLWINDOW;
            } else {
                ex |= WS_EX_APPWINDOW;
            }
            (style, ex)
        }
        AuxStyle::FramelessShadow {
            topmost,
            skip_taskbar,
        }
        | AuxStyle::PlainFloating {
            topmost,
            skip_taskbar,
        } => {
            let style = WS_CAPTION | WS_BORDER | WS_CLIPSIBLINGS | WS_SYSMENU;
            let mut ex = WS_EX_WINDOWEDGE;
            if topmost {
                ex |= WS_EX_TOPMOST;
            }
            if skip_taskbar {
                ex |= WS_EX_TOOLWINDOW;
            } else {
                ex |= WS_EX_APPWINDOW;
            }
            (style, ex)
        }
    }
}

/// Applies winit-0.30.13's `WM_NCCALCSIZE` behavior (`event_loop.rs:1162-1199`) to a frameless
/// window: returns `Some(LRESULT(0))` when handled, or `None` to defer to `DefWindowProcW`.
///
/// # Safety
/// When `wparam.0 != 0`, `lparam.0` must point to a valid `NCCALCSIZE_PARAMS`.
pub(crate) unsafe fn apply_nccalcsize(
    window: HWND,
    wparam: WPARAM,
    lparam: LPARAM,
    undecorated_shadow: bool,
) -> Option<LRESULT> {
    if wparam.0 == 0 || lparam.0 == 0 {
        return None;
    }
    let params = &mut *(lparam.0 as *mut NCCALCSIZE_PARAMS);
    if !window.0.is_null() && IsZoomed(window).as_bool() {
        let monitor = MonitorFromRect(&params.rgrc[0], MONITOR_DEFAULTTONULL);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &mut info).as_bool() {
            params.rgrc[0] = info.rcWork;
        }
    } else if undecorated_shadow {
        // Winit's 1 px top/bottom adjustment preserves DWM's drop shadow on undecorated windows
        // without causing DWM to draw the caption bar.
        params.rgrc[0].top += 1;
        params.rgrc[0].bottom += 1;
    }
    Some(LRESULT(0))
}

/// Applies Windows 11 rounded corners and the look's quiet border ring (`chrome::finish`).
pub(crate) fn apply_dwm_chrome(window: HWND) {
    let corners = DWMWCP_ROUND;
    let rule = backdrop::look::current().border();
    let border = COLORREF(((rule & 0xFF) << 16) | (rule & 0xFF00) | ((rule >> 16) & 0xFF));
    // SAFETY: local attributes sized for `DwmSetWindowAttribute` on our own window.
    unsafe {
        let _ = DwmSetWindowAttribute(
            window,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            std::ptr::from_ref(&corners).cast(),
            std::mem::size_of_val(&corners) as u32,
        );
        let _ = DwmSetWindowAttribute(
            window,
            DWMWA_BORDER_COLOR,
            std::ptr::from_ref(&border).cast(),
            std::mem::size_of_val(&border) as u32,
        );
    }
}

/// Enables DWM per-pixel alpha blur-behind and Windows 11 transient acrylic backdrop for glass
/// windows (matching winit's `with_transparent(true)` + Snapflare's `look::glass::apply`).
pub(crate) fn apply_glass_backdrop(window: HWND, enable_acrylic: bool) {
    // SAFETY: DWM attributes and temporary empty HRGN freed immediately after the call.
    unsafe {
        if enable_acrylic {
            let region = CreateRectRgn(0, 0, -1, -1);
            let bb = DWM_BLURBEHIND {
                dwFlags: DWM_BB_ENABLE | DWM_BB_BLURREGION,
                fEnable: BOOL(1),
                hRgnBlur: region,
                fTransitionOnMaximized: BOOL(0),
            };
            let _ = DwmEnableBlurBehindWindow(window, &bb);
            let _ = DeleteObject(region.into());
        }
        let dark: u32 = 1;
        let kind = if enable_acrylic {
            DWMSBT_TRANSIENTWINDOW
        } else {
            DWMSBT_NONE
        };
        let _ = DwmSetWindowAttribute(
            window,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            std::ptr::from_ref(&dark).cast(),
            std::mem::size_of_val(&dark) as u32,
        );
        let _ = DwmSetWindowAttribute(
            window,
            DWMWA_SYSTEMBACKDROP_TYPE,
            std::ptr::from_ref(&kind).cast(),
            std::mem::size_of_val(&kind) as u32,
        );
    }
    apply_dwm_chrome(window);
}

/// Hides `raw` from the compositor while it is still painted, or reveals it.
pub(crate) fn cloak(raw: isize, on: bool) {
    let flag = BOOL(i32::from(on));
    // SAFETY: sets one DWM attribute on our own window between GPUI updates.
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd(raw),
            DWMWA_CLOAK,
            &flag as *const _ as *const core::ffi::c_void,
            std::mem::size_of_val(&flag) as u32,
        );
    }
}

/// Excludes `raw` from screen-capture APIs unless `allow_capture` is true (test instances with
/// `FLASHRAIL_ALLOW_CAPTURE`). Returns `true` if skipped or exclusion succeeded.
pub(crate) fn exclude_window_from_capture(raw: isize, allow_capture: bool) -> bool {
    if allow_capture {
        return true;
    }
    if raw == 0 {
        return false;
    }
    // SAFETY: sets display affinity on our own window between GPUI updates.
    unsafe { SetWindowDisplayAffinity(hwnd(raw), WDA_EXCLUDEFROMCAPTURE) }.is_ok()
}

/// Makes `raw` layered, click-through, and non-activating at `alpha` (0..=255).
pub(crate) fn set_click_through_opacity(raw: isize, alpha: u8) {
    if raw == 0 {
        return;
    }
    let window = hwnd(raw);
    // SAFETY: updates extended style and layered alpha on our own window.
    unsafe {
        let ex = GetWindowLongPtrW(window, GWL_EXSTYLE);
        let want = ex | (WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0 | WS_EX_NOACTIVATE.0) as isize;
        if want != ex {
            SetWindowLongPtrW(window, GWL_EXSTYLE, want);
        }
        let _ = SetLayeredWindowAttributes(window, COLORREF(0), alpha, LWA_ALPHA);
    }
}

/// Starts a native OS window drag on `raw` via `ReleaseCapture` + `PostMessageW(WM_NCLBUTTONDOWN, HTCAPTION)`.
pub(crate) fn begin_caption_drag(raw: isize) {
    if raw == 0 {
        return;
    }
    // SAFETY: releases capture and posts a caption drag to our own window.
    unsafe {
        let _ = ReleaseCapture();
        let _ = PostMessageW(
            Some(hwnd(raw)),
            WM_NCLBUTTONDOWN,
            WPARAM(HTCAPTION as usize),
            LPARAM(0),
        );
    }
}

/// Cuts `window` to `rects` formatted as `(x, y, width, height)` in window pixels.
///
/// # Safety
/// `window` must be a live window of this thread.
pub(crate) unsafe fn cut_to(window: HWND, rects: &[(i32, i32, i32, i32)]) {
    if rects.is_empty() {
        SetWindowRgn(window, None, true);
        return;
    }
    let whole = CreateRectRgn(0, 0, 0, 0);
    for &(x, y, width, height) in rects {
        let piece = CreateRectRgn(x, y, x + width, y + height);
        CombineRgn(Some(whole), Some(whole), Some(piece), RGN_OR);
        let _ = DeleteObject(piece.into());
    }
    if SetWindowRgn(window, Some(whole), true) == 0 {
        let _ = DeleteObject(whole.into());
    }
}

/// Cuts `window` to `rects` formatted as `(x0, y0, x1, y1)` exclusive bounds in window pixels.
///
/// # Safety
/// `window` must be a live window of this thread.
pub(crate) unsafe fn cut_to_bounds(window: HWND, rects: &[pixels::Rect], redraw: bool) {
    if rects.is_empty() {
        SetWindowRgn(window, None, redraw);
        return;
    }
    let whole = CreateRectRgn(0, 0, 0, 0);
    for &(x0, y0, x1, y1) in rects {
        let piece = CreateRectRgn(x0, y0, x1, y1);
        CombineRgn(Some(whole), Some(whole), Some(piece), RGN_OR);
        let _ = DeleteObject(piece.into());
    }
    if SetWindowRgn(window, Some(whole), redraw) == 0 {
        let _ = DeleteObject(whole.into());
    }
}

/// Creates a hidden popup editor window at `origin` with `size`, with no frame, no corner
/// rounding, no border, and no DWM transition fade.
pub(crate) fn create_editor_window(
    origin: (i32, i32),
    size: (u32, u32),
    wnd_proc: WNDPROC,
) -> Result<isize, String> {
    // SAFETY: plain Win32 calls with values owned by this frame.
    unsafe {
        let instance = GetModuleHandleW(None).map_err(|e| e.to_string())?;
        let class = w!("FlashrailEditorWindow");
        let description = WNDCLASSW {
            lpfnWndProc: wnd_proc,
            hInstance: instance.into(),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassW(&description);
        let window = CreateWindowExW(
            WINDOW_EX_STYLE(WS_EX_APPWINDOW.0),
            class,
            PCWSTR::null(),
            WS_POPUP,
            origin.0,
            origin.1,
            size.0 as i32,
            size.1 as i32,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .map_err(|e| e.to_string())?;
        disable_dwm_chrome_and_fade(window);
        Ok(window.0 as isize)
    }
}

/// Creates a hidden auxiliary Win32 window with `class_name`, `title`, `spec`, `origin`, and `size`.
pub(crate) fn create_aux_window(
    class_name: PCWSTR,
    title: PCWSTR,
    spec: AuxStyle,
    origin: (i32, i32),
    size: (u32, u32),
    wnd_proc: WNDPROC,
) -> Result<isize, String> {
    let (style, ex) = winit_window_styles(spec);
    // SAFETY: registers class if needed and creates a hidden Win32 window on the UI thread.
    unsafe {
        let instance = GetModuleHandleW(None).map_err(|e| e.to_string())?;
        let description = WNDCLASSW {
            lpfnWndProc: wnd_proc,
            hInstance: instance.into(),
            lpszClassName: class_name,
            ..Default::default()
        };
        RegisterClassW(&description);
        let window = CreateWindowExW(
            ex,
            class_name,
            title,
            style,
            origin.0,
            origin.1,
            size.0 as i32,
            size.1 as i32,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .map_err(|e| e.to_string())?;
        let no_fade = BOOL(1);
        let _ = DwmSetWindowAttribute(
            window,
            DWMWA_TRANSITIONS_FORCEDISABLED,
            &no_fade as *const _ as *const core::ffi::c_void,
            std::mem::size_of_val(&no_fade) as u32,
        );
        if matches!(spec, AuxStyle::PopupClickThrough) {
            disable_dwm_chrome_and_fade(window);
        } else if spec.is_glass() {
            apply_glass_backdrop(window, backdrop::look::glass::translucency_available());
        } else if spec.undecorated_shadow() {
            apply_dwm_chrome(window);
        }
        // Re-assert exact physical size on mixed-DPI displays, and trigger
        // `WM_NCCALCSIZE(TRUE)` for frameless styles so Windows drops the
        // native title bar and borders before the window is ever shown.
        let _ = SetWindowPos(
            window,
            if ex.contains(WS_EX_TOPMOST) {
                Some(HWND_TOPMOST)
            } else {
                None
            },
            origin.0,
            origin.1,
            size.0 as i32,
            size.1 as i32,
            SWP_NOACTIVATE
                | if matches!(spec, AuxStyle::PopupClickThrough) {
                    Default::default()
                } else {
                    SWP_FRAMECHANGED
                }
                | if ex.contains(WS_EX_TOPMOST) {
                    Default::default()
                } else {
                    SWP_NOZORDER
                },
        );
        Ok(window.0 as isize)
    }
}

unsafe fn disable_dwm_chrome_and_fade(window: HWND) {
    let none = DWMWA_COLOR_NONE;
    let _ = DwmSetWindowAttribute(
        window,
        DWMWA_BORDER_COLOR,
        &none as *const _ as *const core::ffi::c_void,
        std::mem::size_of_val(&none) as u32,
    );
    let square = DWMWCP_DONOTROUND;
    let _ = DwmSetWindowAttribute(
        window,
        DWMWA_WINDOW_CORNER_PREFERENCE,
        &square as *const _ as *const core::ffi::c_void,
        std::mem::size_of_val(&square) as u32,
    );
    let no_fade = BOOL(1);
    let _ = DwmSetWindowAttribute(
        window,
        DWMWA_TRANSITIONS_FORCEDISABLED,
        &no_fade as *const _ as *const core::ffi::c_void,
        std::mem::size_of_val(&no_fade) as u32,
    );
}

thread_local! {
    /// Drain sender used by the UI-thread foreground WinEvent hook.
    static FOREGROUND_WAKE: RefCell<Option<Sender>> = const { RefCell::new(None) };
}

/// Out-of-context WinEvent hook on `EVENT_SYSTEM_FOREGROUND` held on the UI thread while a tray
/// menu, colour pick, or capture overlay with `holds_focus()` is open.
pub(crate) struct ForegroundHook(HWINEVENTHOOK);

impl ForegroundHook {
    pub(crate) fn hold(send: &Sender) -> Option<ForegroundHook> {
        FOREGROUND_WAKE.with(|w| *w.borrow_mut() = Some(send.clone()));
        // SAFETY: out-of-context WinEvent hook installed on the UI thread; removed on Drop.
        let hook = unsafe {
            SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                None,
                Some(foreground_changed),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            )
        };
        if hook.is_invalid() {
            FOREGROUND_WAKE.with(|w| {
                if let Ok(mut slot) = w.try_borrow_mut() {
                    *slot = None;
                }
            });
            flashrail_core::say!(
                "aux_host: no foreground hook; a window coming in front is seen at the next wake"
            );
            return None;
        }
        Some(ForegroundHook(hook))
    }
}

impl Drop for ForegroundHook {
    fn drop(&mut self) {
        FOREGROUND_WAKE.with(|w| {
            if let Ok(mut slot) = w.try_borrow_mut() {
                *slot = None;
            }
        });
        // SAFETY: removes the hook installed by `ForegroundHook::hold`.
        let _ = unsafe { UnhookWinEvent(self.0) };
    }
}

unsafe extern "system" fn foreground_changed(
    _hook: HWINEVENTHOOK,
    _event: u32,
    _hwnd: HWND,
    _object: i32,
    _child: i32,
    _thread: u32,
    _time: u32,
) {
    guard("the foreground hook", || {
        FOREGROUND_WAKE.with(|w| {
            if let Ok(slot) = w.try_borrow() {
                if let Some(send) = slot.as_ref() {
                    send.send(Command::Job(Box::new(|| {})));
                }
            }
        });
    });
}

/// Passive click-through toast window (`LWA_ALPHA` fade, rounded region, excluded from capture
/// unless `allow_capture` is true).
pub(crate) struct ToastHost {
    raw: isize,
    surface: RefCell<Option<Surface>>,
    opened: Instant,
    alpha: Cell<u8>,
    scale: f32,
    notice: toast::Notice,
    shell: Arc<NativeShell>,
    send: Sender,
    armed: Cell<bool>,
    running: Cell<bool>,
    deferred: RefCell<VecDeque<ToastEvent>>,
    gone: AtomicBool,
}

#[derive(Clone, Copy)]
enum ToastEvent {
    Tick,
    DpiChanged(u32),
}

impl ToastHost {
    pub(crate) fn open(
        pos: (i32, i32),
        notice: toast::Notice,
        allow_capture: bool,
        shell: Arc<NativeShell>,
        send: Sender,
    ) -> Result<Rc<ToastHost>, String> {
        let scale = toast::scale_for(pos);
        let (buf, size) = toast::render(&notice, scale);
        let raw = create_aux_window(
            w!("FlashrailToastWindow"),
            w!("FlashRail"),
            AuxStyle::PopupClickThrough,
            pos,
            size,
            Some(toast_proc),
        )?;
        let Some(surface) = Surface::new(size) else {
            unsafe {
                let _ = DestroyWindow(hwnd(raw));
            }
            return Err("toast DIB creation failed".to_string());
        };
        surface.write(&buf);
        shell.add_toast(raw);
        let _ = exclude_window_from_capture(raw, allow_capture);
        set_click_through_opacity(raw, 0);
        let radius = to_device(toast::RADIUS as f32, scale);
        // SAFETY: cuts the newly created toast window to its rounded corners.
        unsafe {
            cut_to_bounds(
                hwnd(raw),
                &pixels::rounded(size.0 as i32, size.1 as i32, radius),
                false,
            );
        }
        let host = Rc::new(ToastHost {
            raw,
            surface: RefCell::new(Some(surface)),
            opened: Instant::now(),
            alpha: Cell::new(0),
            scale,
            notice,
            shell,
            send,
            armed: Cell::new(false),
            running: Cell::new(false),
            deferred: RefCell::new(VecDeque::new()),
            gone: AtomicBool::new(false),
        });
        // SAFETY: associates a counted reference with our window; `WM_NCDESTROY` reclaims it.
        unsafe {
            SetWindowLongPtrW(
                hwnd(raw),
                GWLP_USERDATA,
                Rc::into_raw(host.clone()) as isize,
            );
        }
        cloak(raw, true);
        // SAFETY: reveals our cloaked toast without taking focus, paints, then uncloaks.
        unsafe {
            let _ = ShowWindow(hwnd(raw), SW_SHOWNOACTIVATE);
        }
        if let Some(surf) = host.surface.borrow().as_ref() {
            surf.blit_now(hwnd(raw));
        }
        cloak(raw, false);
        host.push(ToastEvent::Tick);
        Ok(host)
    }

    pub(crate) fn is_gone(&self) -> bool {
        self.gone.load(Ordering::SeqCst)
    }

    pub(crate) fn close(&self) {
        self.disarm();
        // SAFETY: destroys our own window if still alive.
        unsafe {
            if IsWindow(Some(hwnd(self.raw))).as_bool() {
                let _ = DestroyWindow(hwnd(self.raw));
            }
        }
    }

    pub(crate) fn tick(&self) -> bool {
        if self.is_gone() {
            return false;
        }
        self.push(ToastEvent::Tick);
        !self.is_gone()
    }

    fn push(&self, event: ToastEvent) {
        self.deferred.borrow_mut().push_back(event);
        if self.running.replace(true) {
            return;
        }
        let _running = Running(&self.running);
        loop {
            let Some(ev) = self.deferred.borrow_mut().pop_front() else {
                break;
            };
            if self.is_gone() {
                break;
            }
            match ev {
                ToastEvent::Tick => self.step_fade(),
                ToastEvent::DpiChanged(dpi) => {
                    let scale = (dpi as f32 / 96.0).max(1.0);
                    if (scale - self.scale).abs() > 1e-3 {
                        let (buf, size) = toast::render(&self.notice, scale);
                        if let Some(surf) = Surface::new(size) {
                            surf.write(&buf);
                            *self.surface.borrow_mut() = Some(surf);
                        }
                    }
                }
            }
        }
    }

    fn step_fade(&self) {
        let now = Instant::now();
        let Some(o) =
            toast::opacity_for(now.saturating_duration_since(self.opened), self.notice.warn)
        else {
            self.close();
            self.send.send(Command::Job(Box::new(|| {})));
            return;
        };
        let a = (o * 255.0).round() as u8;
        if a != self.alpha.get() {
            self.alpha.set(a);
            set_click_through_opacity(self.raw, a);
        }
        match toast::next_fade_step_for(self.opened, now, self.notice.warn) {
            Some(next) => {
                let ms = timer_ms(now, next);
                // SAFETY: sets or updates our toast timer on the UI thread.
                let set = unsafe { SetTimer(Some(hwnd(self.raw)), TOAST_TIMER, ms, None) };
                self.armed.set(set != 0);
            }
            None => self.disarm(),
        }
    }

    fn disarm(&self) {
        if self.armed.replace(false) {
            // SAFETY: kills our toast timer on the UI thread.
            let _ = unsafe { KillTimer(Some(hwnd(self.raw)), TOAST_TIMER) };
        }
    }
}

unsafe extern "system" fn toast_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    guard("the toast window", || {
        let data = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) };
        if data == 0 {
            return unsafe { DefWindowProcW(window, message, wparam, lparam) };
        }
        if message == WM_NCDESTROY {
            let host = unsafe {
                SetWindowLongPtrW(window, GWLP_USERDATA, 0);
                Rc::from_raw(data as *const ToastHost)
            };
            host.disarm();
            host.gone.store(true, Ordering::SeqCst);
            host.shell.unregister_window(host.raw);
            drop(host);
            return unsafe { DefWindowProcW(window, message, wparam, lparam) };
        }
        let ptr = data as *const ToastHost;
        let host = unsafe {
            Rc::increment_strong_count(ptr);
            Rc::from_raw(ptr)
        };
        match message {
            WM_TIMER if wparam.0 == TOAST_TIMER => {
                host.disarm();
                host.push(ToastEvent::Tick);
                LRESULT(0)
            }
            AUX_WAKE => {
                host.push(ToastEvent::Tick);
                LRESULT(0)
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                unsafe {
                    let target = BeginPaint(window, &mut ps);
                    if let Some(surf) = host.surface.borrow().as_ref() {
                        surf.blit(target);
                    }
                    let _ = EndPaint(window, &ps);
                }
                LRESULT(0)
            }
            WM_DPICHANGED => {
                let dpi = (wparam.0 & 0xFFFF) as u32;
                host.push(ToastEvent::DpiChanged(dpi));
                LRESULT(0)
            }
            WM_SETCURSOR if (lparam.0 & 0xFFFF) as u32 == HTCLIENT => LRESULT(0),
            _ => unsafe { DefWindowProcW(window, message, wparam, lparam) },
        }
    })
}

/// Passive click-through countdown overlay window (`LWA_ALPHA(255)`, rounded region, excluded
/// from capture unless `allow_capture` is true).
pub(crate) struct CountdownHost {
    raw: isize,
    surface: RefCell<Option<Surface>>,
    scale: f32,
    shown: RefCell<countdown::Shown>,
    shell: Arc<NativeShell>,
    running: Cell<bool>,
    deferred: RefCell<VecDeque<countdown::Shown>>,
    gone: AtomicBool,
}

impl CountdownHost {
    pub(crate) fn open(
        at: Option<(i32, i32)>,
        shown: countdown::Shown,
        allow_capture: bool,
        shell: Arc<NativeShell>,
    ) -> Result<Rc<CountdownHost>, String> {
        let anchor = at.unwrap_or((0, 0));
        let monitor = chrome::monitor_rect_at(anchor)
            .or_else(|| chrome::monitor_rect_at((0, 0)))
            .ok_or_else(|| "no monitor to show the countdown on".to_string())?;
        let scale = flashrail_core::display_map::sanitize_scale(chrome::scale_at(anchor) as f32);
        let (buf, size) = countdown::render(&shown, scale);
        let pos = countdown::centred(monitor, size);
        let raw = create_aux_window(
            w!("FlashrailCountdownWindow"),
            w!("FlashRail: countdown"),
            AuxStyle::PopupClickThrough,
            pos,
            size,
            Some(countdown_proc),
        )?;
        let Some(surface) = Surface::new(size) else {
            unsafe {
                let _ = DestroyWindow(hwnd(raw));
            }
            return Err("countdown DIB creation failed".to_string());
        };
        surface.write(&buf);
        shell.set_countdown(raw);
        if !exclude_window_from_capture(raw, allow_capture) {
            flashrail_core::say!("countdown: could not exclude overlay from capture");
        }
        set_click_through_opacity(raw, 255);
        // SAFETY: cuts the newly created countdown window to its rounded corners.
        unsafe {
            cut_to_bounds(
                hwnd(raw),
                &pixels::rounded(size.0 as i32, size.1 as i32, countdown::corners(scale)),
                false,
            );
        }
        let host = Rc::new(CountdownHost {
            raw,
            surface: RefCell::new(Some(surface)),
            scale,
            shown: RefCell::new(shown),
            shell,
            running: Cell::new(false),
            deferred: RefCell::new(VecDeque::new()),
            gone: AtomicBool::new(false),
        });
        // SAFETY: associates a counted reference with our window; `WM_NCDESTROY` reclaims it.
        unsafe {
            SetWindowLongPtrW(
                hwnd(raw),
                GWLP_USERDATA,
                Rc::into_raw(host.clone()) as isize,
            );
        }
        cloak(raw, true);
        // SAFETY: reveals cloaked countdown without taking focus, paints, then uncloaks.
        unsafe {
            let _ = ShowWindow(hwnd(raw), SW_SHOWNOACTIVATE);
        }
        if let Some(surf) = host.surface.borrow().as_ref() {
            surf.blit_now(hwnd(raw));
        }
        cloak(raw, false);
        Ok(host)
    }

    pub(crate) fn show(&self, shown: countdown::Shown) {
        if self.gone.load(Ordering::SeqCst) {
            return;
        }
        self.deferred.borrow_mut().push_back(shown);
        if self.running.replace(true) {
            return;
        }
        let _running = Running(&self.running);
        loop {
            let Some(next) = self.deferred.borrow_mut().pop_front() else {
                break;
            };
            if self.gone.load(Ordering::SeqCst) {
                break;
            }
            if *self.shown.borrow() == next {
                continue;
            }
            *self.shown.borrow_mut() = next.clone();
            let (buf, size) = countdown::render(&next, self.scale);
            let mut held = self.surface.borrow_mut();
            if held.as_ref().is_none_or(|s| s.size != size) {
                *held = Surface::new(size);
            }
            if let Some(surf) = held.as_ref() {
                surf.write(&buf);
                surf.blit_now(hwnd(self.raw));
            }
        }
    }

    pub(crate) fn close(&self) {
        // SAFETY: destroys our own window if still alive.
        unsafe {
            if IsWindow(Some(hwnd(self.raw))).as_bool() {
                let _ = DestroyWindow(hwnd(self.raw));
            }
        }
    }
}

unsafe extern "system" fn countdown_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    guard("the countdown window", || {
        let data = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) };
        if data == 0 {
            return unsafe { DefWindowProcW(window, message, wparam, lparam) };
        }
        if message == WM_NCDESTROY {
            let host = unsafe {
                SetWindowLongPtrW(window, GWLP_USERDATA, 0);
                Rc::from_raw(data as *const CountdownHost)
            };
            host.gone.store(true, Ordering::SeqCst);
            host.shell.unregister_window(host.raw);
            drop(host);
            return unsafe { DefWindowProcW(window, message, wparam, lparam) };
        }
        let ptr = data as *const CountdownHost;
        let host = unsafe {
            Rc::increment_strong_count(ptr);
            Rc::from_raw(ptr)
        };
        match message {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                unsafe {
                    let target = BeginPaint(window, &mut ps);
                    if let Some(surf) = host.surface.borrow().as_ref() {
                        surf.blit(target);
                    }
                    let _ = EndPaint(window, &ps);
                }
                LRESULT(0)
            }
            WM_NCCALCSIZE => unsafe { DefWindowProcW(window, message, wparam, lparam) },
            _ => unsafe { DefWindowProcW(window, message, wparam, lparam) },
        }
    })
}

/// Owned handle to a floating topmost pin window (`Window::Pin`).
pub(crate) struct OpenedPin {
    pub(crate) host: Rc<PinHost>,
    pub(crate) hwnd: isize,
}

impl OpenedPin {
    pub(crate) fn open(
        payload: PinPayload,
        screen_pos: (i32, i32),
        shell: Arc<NativeShell>,
        send: Sender,
    ) -> Result<OpenedPin, String> {
        let host = PinHost::open(payload, screen_pos, shell, send)?;
        let hwnd = host.hwnd();
        Ok(OpenedPin { host, hwnd })
    }
}

/// Topmost floating Win32 host for one pinned screenshot (`AuxStyle::PlainFloating`,
/// focused on open, `HTCAPTION` drag, physical pixel size locked across DPI changes,
/// no `WDA_EXCLUDEFROMCAPTURE`, no DWM corner rounding override).
pub(crate) struct PinHost {
    raw: isize,
    view: RefCell<PinView>,
    surface: RefCell<Option<Surface>>,
    cursor: Cell<PinCursor>,
    tracking_leave: Cell<bool>,
    last_pos: Cell<(i32, i32)>,
    shell: Arc<NativeShell>,
    send: Sender,
    running: Cell<bool>,
    deferred: RefCell<VecDeque<PinEvent>>,
    actions: RefCell<VecDeque<PinAction>>,
    gone: AtomicBool,
}

impl PinHost {
    pub(crate) fn open(
        payload: PinPayload,
        screen_pos: (i32, i32),
        shell: Arc<NativeShell>,
        send: Sender,
    ) -> Result<Rc<PinHost>, String> {
        let (raw_w, raw_h) = payload.rendered.dimensions();
        let size = (raw_w.max(1), raw_h.max(1));
        let center = (
            screen_pos.0 + (size.0 / 2) as i32,
            screen_pos.1 + (size.1 / 2) as i32,
        );
        let scale = chrome::scale_at(center) as f32;
        let raw = create_aux_window(
            w!("FlashrailPinWindow"),
            w!("FlashRail: pinned"),
            AuxStyle::PlainFloating {
                topmost: true,
                skip_taskbar: false,
            },
            screen_pos,
            size,
            Some(pin_proc),
        )?;
        let view = PinView::new(payload, scale);
        let frame = view.render(size.0 as usize, size.1 as usize);
        let Some(surface) = Surface::new(size) else {
            unsafe {
                let _ = DestroyWindow(hwnd(raw));
            }
            return Err("pin DIB creation failed".to_string());
        };
        surface.write(&frame);
        shell.add_pin(raw);
        let host = Rc::new(PinHost {
            raw,
            view: RefCell::new(view),
            surface: RefCell::new(Some(surface)),
            cursor: Cell::new(PinCursor::Move),
            tracking_leave: Cell::new(false),
            last_pos: Cell::new(screen_pos),
            shell,
            send,
            running: Cell::new(false),
            deferred: RefCell::new(VecDeque::new()),
            actions: RefCell::new(VecDeque::new()),
            gone: AtomicBool::new(false),
        });
        // SAFETY: associates a counted reference with our window; `WM_NCDESTROY` reclaims it.
        unsafe {
            SetWindowLongPtrW(
                hwnd(raw),
                GWLP_USERDATA,
                Rc::into_raw(host.clone()) as isize,
            );
        }
        cloak(raw, true);
        // SAFETY: reveals our cloaked pin, re-asserts exact physical pixel size, paints,
        // uncloaks, and focuses it without flash.
        unsafe {
            let _ = ShowWindow(hwnd(raw), SW_SHOW);
            let _ = SetWindowPos(
                hwnd(raw),
                Some(HWND_TOPMOST),
                screen_pos.0,
                screen_pos.1,
                size.0 as i32,
                size.1 as i32,
                SWP_FRAMECHANGED,
            );
        }
        if let Some(surf) = host.surface.borrow().as_ref() {
            surf.blit_now(hwnd(raw));
        }
        cloak(raw, false);
        let _ = flashrail_core::summon::force_foreground(hwnd(raw));
        Ok(host)
    }

    pub(crate) fn hwnd(&self) -> isize {
        self.raw
    }

    pub(crate) fn is_gone(&self) -> bool {
        self.gone.load(Ordering::SeqCst)
    }

    /// Physical bitmap dimensions locked for this pin.
    pub(crate) fn physical_size(&self) -> (u32, u32) {
        self.view
            .try_borrow()
            .map(|v| {
                let (w, h) = v.size();
                (w.max(1), h.max(1))
            })
            .unwrap_or((1, 1))
    }

    /// Current top-left corner of the pin in virtual-screen physical pixels.
    pub(crate) fn screen_pos(&self) -> (i32, i32) {
        if !self.is_gone() {
            let window = hwnd(self.raw);
            let mut pt = POINT { x: 0, y: 0 };
            // SAFETY: reads the live window's client/outer screen origin into stack locals.
            unsafe {
                if ClientToScreen(window, &mut pt).as_bool() {
                    self.last_pos.set((pt.x, pt.y));
                    return (pt.x, pt.y);
                }
                let mut rect = RECT::default();
                if GetWindowRect(window, &mut rect).is_ok() {
                    self.last_pos.set((rect.left, rect.top));
                    return (rect.left, rect.top);
                }
            }
        }
        self.last_pos.get()
    }

    pub(crate) fn bitmap(&self) -> Option<Bitmap> {
        self.view.try_borrow().ok().map(|v| v.bitmap().clone())
    }

    /// Extracts the clean base image plus any live annotations for reopening in the editor.
    pub(crate) fn take_editable(&self) -> Option<(Bitmap, Vec<Annotation>)> {
        self.view
            .try_borrow_mut()
            .ok()
            .map(|mut v| v.take_editable())
    }

    pub(crate) fn take_actions(&self) -> Vec<PinAction> {
        self.actions.borrow_mut().drain(..).collect()
    }

    pub(crate) fn close(&self) {
        // SAFETY: destroys our own pin window if still alive.
        unsafe {
            if IsWindow(Some(hwnd(self.raw))).as_bool() {
                let _ = DestroyWindow(hwnd(self.raw));
            }
        }
    }

    fn push(&self, event: PinEvent) {
        self.deferred.borrow_mut().push_back(event);
        if self.running.replace(true) {
            return;
        }
        let _running = Running(&self.running);
        loop {
            let Some(ev) = self.deferred.borrow_mut().pop_front() else {
                break;
            };
            if self.is_gone() {
                break;
            }
            let (step, frame_size) = {
                let Ok(mut view) = self.view.try_borrow_mut() else {
                    break;
                };
                let step = view.handle_event(ev);
                let frame_size = if step.repaint {
                    let (w, h) = self.client_size(&view);
                    Some((view.render(w as usize, h as usize), (w, h)))
                } else {
                    None
                };
                (step, frame_size)
            };
            let prev_cursor = self.cursor.replace(step.cursor);
            if prev_cursor != step.cursor {
                set_pin_cursor(step.cursor);
            }
            if let Some((buf, size)) = frame_size {
                let mut held = self.surface.borrow_mut();
                if held.as_ref().is_none_or(|s| s.size != size) {
                    *held = Surface::new(size);
                }
                if let Some(surf) = held.as_ref() {
                    surf.write(&buf);
                    surf.blit_now(hwnd(self.raw));
                }
            }
            if step.action != PinAction::Stay {
                self.actions.borrow_mut().push_back(step.action);
                self.send.send(Command::Job(Box::new(|| {})));
            }
            if step.begin_drag {
                begin_caption_drag(self.raw);
            }
        }
    }

    fn client_size(&self, view: &PinView) -> (u32, u32) {
        let mut rect = RECT::default();
        // SAFETY: reads this thread's own window client area into a stack local.
        let ok = unsafe { GetClientRect(hwnd(self.raw), &mut rect) }.is_ok();
        if ok && rect.right > rect.left && rect.bottom > rect.top {
            ((rect.right - rect.left) as u32, (rect.bottom - rect.top) as u32)
        } else {
            let (w, h) = view.size();
            (w.max(1), h.max(1))
        }
    }
}

fn point_from_lparam(lparam: LPARAM) -> (i32, i32) {
    let raw = lparam.0 as usize;
    let x = (raw & 0xFFFF) as u16 as i16 as i32;
    let y = ((raw >> 16) & 0xFFFF) as u16 as i16 as i32;
    (x, y)
}

fn pin_mods_now() -> PinMods {
    let down = |vk: i32| {
        // SAFETY: reads modifier key state for the current UI-thread message.
        unsafe { GetKeyState(vk) < 0 }
    };
    PinMods {
        control: down(i32::from(VK_CONTROL.0)),
        alt: down(i32::from(VK_MENU.0)),
        shift: down(i32::from(VK_SHIFT.0)),
    }
}

fn set_pin_cursor(cursor: PinCursor) {
    let id = match cursor {
        PinCursor::Move => IDC_SIZEALL,
        PinCursor::Pointer => IDC_HAND,
    };
    // SAFETY: loads a standard system cursor and assigns it on the UI thread.
    unsafe {
        if let Ok(handle) = LoadCursorW(None, id) {
            SetCursor(Some(handle));
        }
    }
}

unsafe extern "system" fn pin_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    guard("the pin window", || {
        // Handle WM_NCCALCSIZE before userdata is attached so CreateWindowExW keeps zero non-client frame.
        if message == WM_NCCALCSIZE {
            if let Some(res) = unsafe { apply_nccalcsize(window, wparam, lparam, false) } {
                return res;
            }
            return unsafe { DefWindowProcW(window, message, wparam, lparam) };
        }
        let data = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) };
        if data == 0 {
            return unsafe { DefWindowProcW(window, message, wparam, lparam) };
        }
        if message == WM_NCDESTROY {
            let host = unsafe {
                SetWindowLongPtrW(window, GWLP_USERDATA, 0);
                Rc::from_raw(data as *const PinHost)
            };
            host.gone.store(true, Ordering::SeqCst);
            host.shell.unregister_window(host.raw);
            host.send.send(Command::PinClosed { hwnd: host.raw });
            drop(host);
            return unsafe { DefWindowProcW(window, message, wparam, lparam) };
        }
        let ptr = data as *const PinHost;
        let host = unsafe {
            Rc::increment_strong_count(ptr);
            Rc::from_raw(ptr)
        };
        match message {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                // SAFETY: paints this window from its DIB between BeginPaint and EndPaint.
                unsafe {
                    let target = BeginPaint(window, &mut ps);
                    if let Some(surf) = host.surface.borrow().as_ref() {
                        surf.blit(target);
                    }
                    let _ = EndPaint(window, &ps);
                }
                LRESULT(0)
            }
            WM_DPICHANGED => {
                let dpi = (wparam.0 & 0xFFFF) as u32;
                let scale = (dpi as f32 / 96.0).max(1.0);
                let (w, h) = host.physical_size();
                if lparam.0 != 0 {
                    // SAFETY: Windows passes a valid suggested RECT pointer in `lparam` for WM_DPICHANGED.
                    let suggested = unsafe { *(lparam.0 as *const RECT) };
                    host.last_pos.set((suggested.left, suggested.top));
                    // Lock physical bitmap size instead of accepting Windows' DPI-scaled suggestion.
                    unsafe {
                        let _ = SetWindowPos(
                            window,
                            None,
                            suggested.left,
                            suggested.top,
                            w as i32,
                            h as i32,
                            SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                }
                host.push(PinEvent::ScaleChanged(scale));
                LRESULT(0)
            }
            WM_SIZE => {
                host.push(PinEvent::Redraw);
                LRESULT(0)
            }
            WM_SETCURSOR if (lparam.0 & 0xFFFF) as u32 == HTCLIENT => {
                set_pin_cursor(host.cursor.get());
                LRESULT(1)
            }
            WM_MOUSEMOVE => {
                if !host.tracking_leave.replace(true) {
                    let mut track = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: window,
                        dwHoverTime: 0,
                    };
                    // SAFETY: requests WM_MOUSELEAVE for our own live window.
                    unsafe {
                        let _ = TrackMouseEvent(&mut track);
                    }
                }
                let (x, y) = point_from_lparam(lparam);
                host.push(PinEvent::CursorMoved(x, y));
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                host.tracking_leave.set(false);
                host.push(PinEvent::CursorLeft);
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                let at = point_from_lparam(lparam);
                host.push(PinEvent::MousePressed {
                    button: PinMouseButton::Left,
                    at,
                    now: Instant::now(),
                });
                LRESULT(0)
            }
            WM_RBUTTONDOWN => {
                let at = point_from_lparam(lparam);
                host.push(PinEvent::MousePressed {
                    button: PinMouseButton::Right,
                    at,
                    now: Instant::now(),
                });
                LRESULT(0)
            }
            WM_MBUTTONDOWN => {
                let at = point_from_lparam(lparam);
                host.push(PinEvent::MousePressed {
                    button: PinMouseButton::Middle,
                    at,
                    now: Instant::now(),
                });
                LRESULT(0)
            }
            WM_KEYDOWN => {
                let vk = wparam.0 as u32;
                let key = match vk {
                    k if k == u32::from(VK_ESCAPE.0) => Some(PinKey::Escape),
                    k if k == u32::from(VK_RETURN.0) => Some(PinKey::Enter),
                    0x45 => Some(PinKey::Char('e')),
                    0x43 => Some(PinKey::Char('c')),
                    _ => None,
                };
                if let Some(key) = key {
                    host.push(PinEvent::KeyPressed {
                        key,
                        mods: pin_mods_now(),
                    });
                    LRESULT(0)
                } else {
                    unsafe { DefWindowProcW(window, message, wparam, lparam) }
                }
            }
            WM_CLOSE => {
                host.push(PinEvent::CloseRequested);
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(window, message, wparam, lparam) },
        }
    })
}

/// Click-through scrolling capture HUD host (`AuxStyle::PopupClickThrough`, `LWA_ALPHA(255)`,
/// `SetWindowRgn` cutout around the captured area and both tags, `WDA_EXCLUDEFROMCAPTURE` gated
/// by `allow_capture`, never re-strips frame after `SetWindowRgn`).
pub(crate) struct ScrollHudHost {
    raw: isize,
    model: RefCell<scroll_hud::ScrollHudModel>,
    surface: RefCell<Option<Surface>>,
    buf: RefCell<Vec<u32>>,
    has_prev_frame: Cell<bool>,
    size: (u32, u32),
    shell: Arc<NativeShell>,
    armed: Cell<bool>,
    running: Cell<bool>,
    deferred: RefCell<VecDeque<ScrollHudEvent>>,
    gone: AtomicBool,
}

#[derive(Clone, Copy)]
enum ScrollHudEvent {
    Height(u32),
    Lost(bool),
    Tick,
}

impl ScrollHudHost {
    pub(crate) fn open(
        area: (i32, i32, i32, i32),
        allow_capture: bool,
        shell: Arc<NativeShell>,
    ) -> Result<Rc<ScrollHudHost>, String> {
        let middle = (area.0 + area.2 / 2, area.1 + area.3 / 2);
        let work = chrome::work_area_at(middle)
            .or_else(|| chrome::work_area_at((0, 0)))
            .unwrap_or((
                area.0 - 100,
                area.1 - 100,
                area.0 + area.2 + 100,
                area.1 + area.3 + 100,
            ));
        let scale = toast::scale_for(middle);
        let now = Instant::now();
        let mut model = scroll_hud::ScrollHudModel::new(area, work, scale, now);
        let (wx, wy, ww, wh) = model.window_rect();
        let size = (ww.max(1) as u32, wh.max(1) as u32);
        let raw = create_aux_window(
            w!("FlashrailScrollHudWindow"),
            w!("FlashRail"),
            AuxStyle::PopupClickThrough,
            (wx, wy),
            size,
            Some(scroll_hud_proc),
        )?;
        let Some(surface) = Surface::new(size) else {
            unsafe {
                let _ = DestroyWindow(hwnd(raw));
            }
            return Err("scroll hud DIB creation failed".to_string());
        };
        let mut buf = vec![0u32; (size.0 * size.1) as usize];
        model.render_into(&mut buf, size.0 as usize, size.1 as usize, now, false);
        surface.write(&buf);
        shell.set_scroll_hud(raw);
        let _ = exclude_window_from_capture(raw, allow_capture);
        set_click_through_opacity(raw, 255);
        let initial_shape = model.shape();
        // SAFETY: cuts our newly created scroll HUD window to the frame and tags only.
        unsafe {
            cut_to_bounds(hwnd(raw), &initial_shape, false);
        }
        let host = Rc::new(ScrollHudHost {
            raw,
            model: RefCell::new(model),
            surface: RefCell::new(Some(surface)),
            buf: RefCell::new(buf),
            has_prev_frame: Cell::new(true),
            size,
            shell,
            armed: Cell::new(false),
            running: Cell::new(false),
            deferred: RefCell::new(VecDeque::new()),
            gone: AtomicBool::new(false),
        });
        // SAFETY: associates a counted reference with our window; `WM_NCDESTROY` reclaims it.
        unsafe {
            SetWindowLongPtrW(
                hwnd(raw),
                GWLP_USERDATA,
                Rc::into_raw(host.clone()) as isize,
            );
        }
        cloak(raw, true);
        // SAFETY: reveals cloaked scroll HUD without taking focus, paints, then uncloaks.
        unsafe {
            let _ = ShowWindow(hwnd(raw), SW_SHOWNOACTIVATE);
        }
        if let Some(surf) = host.surface.borrow().as_ref() {
            surf.blit_now(hwnd(raw));
        }
        cloak(raw, false);
        host.arm_timer(now);
        Ok(host)
    }

    pub(crate) fn is_gone(&self) -> bool {
        self.gone.load(Ordering::SeqCst)
    }

    pub(crate) fn set_height(&self, h: u32) {
        if !self.is_gone() {
            self.push(ScrollHudEvent::Height(h));
        }
    }

    pub(crate) fn set_lost(&self, lost: bool) {
        if !self.is_gone() {
            self.push(ScrollHudEvent::Lost(lost));
        }
    }

    pub(crate) fn tick(&self) {
        if !self.is_gone() {
            self.push(ScrollHudEvent::Tick);
        }
    }

    pub(crate) fn close(&self) {
        self.disarm();
        // SAFETY: destroys our own scroll HUD window if still alive.
        unsafe {
            if IsWindow(Some(hwnd(self.raw))).as_bool() {
                let _ = DestroyWindow(hwnd(self.raw));
            }
        }
    }

    fn push(&self, event: ScrollHudEvent) {
        self.deferred.borrow_mut().push_back(event);
        if self.running.replace(true) {
            return;
        }
        let _running = Running(&self.running);
        let mut dirty = false;
        loop {
            let Some(ev) = self.deferred.borrow_mut().pop_front() else {
                break;
            };
            if self.is_gone() {
                return;
            }
            let Ok(mut model) = self.model.try_borrow_mut() else {
                return;
            };
            match ev {
                ScrollHudEvent::Height(h) => dirty |= model.set_height(h),
                ScrollHudEvent::Lost(lost) => dirty |= model.set_lost(lost),
                ScrollHudEvent::Tick => dirty |= model.needs_tick_redraw(Instant::now()),
            }
        }
        let now = Instant::now();
        if dirty && !self.is_gone() {
            let outcome = {
                let Ok(mut model) = self.model.try_borrow_mut() else {
                    return;
                };
                let Ok(mut buf) = self.buf.try_borrow_mut() else {
                    return;
                };
                let (w, h) = (self.size.0 as usize, self.size.1 as usize);
                if buf.len() != w * h {
                    buf.resize(w * h, 0);
                    self.has_prev_frame.set(false);
                }
                let out = model.render_into(&mut buf, w, h, now, self.has_prev_frame.get());
                self.has_prev_frame.set(true);
                if let Some(surf) = self.surface.borrow().as_ref() {
                    surf.write(&buf);
                }
                out
            };
            if let Some(rects) = outcome.re_cut {
                // SAFETY: re-cuts the lower tag to its updated line width without frame stripping.
                unsafe {
                    cut_to_bounds(hwnd(self.raw), &rects, false);
                }
            }
            if let Some(surf) = self.surface.borrow().as_ref() {
                surf.blit_now(hwnd(self.raw));
            }
        }
        if !self.is_gone() {
            self.arm_timer(now);
        }
    }

    fn arm_timer(&self, now: Instant) {
        let next = self
            .model
            .try_borrow()
            .ok()
            .and_then(|m| m.next_frame_change(now));
        match next {
            Some(at) => {
                let ms = timer_ms(now, at);
                // SAFETY: updates our scroll HUD sweep timer on the UI thread.
                let set = unsafe { SetTimer(Some(hwnd(self.raw)), SCROLL_HUD_TIMER, ms, None) };
                self.armed.set(set != 0);
            }
            None => self.disarm(),
        }
    }

    fn disarm(&self) {
        if self.armed.replace(false) {
            // SAFETY: kills our scroll HUD timer on the UI thread.
            let _ = unsafe { KillTimer(Some(hwnd(self.raw)), SCROLL_HUD_TIMER) };
        }
    }
}

unsafe extern "system" fn scroll_hud_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    guard("the scroll hud window", || {
        let data = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) };
        if data == 0 {
            return unsafe { DefWindowProcW(window, message, wparam, lparam) };
        }
        if message == WM_NCDESTROY {
            let host = unsafe {
                SetWindowLongPtrW(window, GWLP_USERDATA, 0);
                Rc::from_raw(data as *const ScrollHudHost)
            };
            host.disarm();
            host.gone.store(true, Ordering::SeqCst);
            host.shell.unregister_window(host.raw);
            drop(host);
            return unsafe { DefWindowProcW(window, message, wparam, lparam) };
        }
        let ptr = data as *const ScrollHudHost;
        let host = unsafe {
            Rc::increment_strong_count(ptr);
            Rc::from_raw(ptr)
        };
        match message {
            WM_TIMER if wparam.0 == SCROLL_HUD_TIMER => {
                host.disarm();
                host.push(ScrollHudEvent::Tick);
                LRESULT(0)
            }
            AUX_WAKE => {
                host.push(ScrollHudEvent::Tick);
                LRESULT(0)
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                unsafe {
                    let target = BeginPaint(window, &mut ps);
                    if let Some(surf) = host.surface.borrow().as_ref() {
                        surf.blit(target);
                    }
                    let _ = EndPaint(window, &ps);
                }
                LRESULT(0)
            }
            WM_SETCURSOR if (lparam.0 & 0xFFFF) as u32 == HTCLIENT => LRESULT(0),
            _ => unsafe { DefWindowProcW(window, message, wparam, lparam) },
        }
    })
}

/// Raw Input mouse listener + 3-window `UpdateLayeredWindow` click-ring pool shown while
/// recording with `record.show_clicks` enabled. Rings are intentionally never excluded from
/// screen capture so they appear in the finished video.
pub(crate) struct ClickRingsHost {
    raw: isize,
    ring_hwnds: RefCell<Vec<isize>>,
    pool: RefCell<click_rings::ClickRingPool>,
    listening: Cell<bool>,
    armed: Cell<bool>,
    running: Cell<bool>,
    deferred: RefCell<VecDeque<ClickRingsEvent>>,
    shell: Arc<NativeShell>,
    gone: AtomicBool,
}

#[derive(Clone, Copy)]
enum ClickRingsEvent {
    Click { x: i32, y: i32 },
    Tick,
}

impl ClickRingsHost {
    pub(crate) fn open(shell: Arc<NativeShell>) -> Option<Rc<ClickRingsHost>> {
        // SAFETY: registers hidden Raw Input sink + 3 layered popup ring windows on the UI thread.
        let instance = unsafe { GetModuleHandleW(None) }.ok()?;
        let sink_class = w!("FlashrailClickRingsSink");
        let sink_wc = WNDCLASSW {
            lpfnWndProc: Some(click_rings_sink_proc),
            hInstance: instance.into(),
            lpszClassName: sink_class,
            ..Default::default()
        };
        unsafe { RegisterClassW(&sink_wc) };
        let sink = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                sink_class,
                w!(""),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(instance.into()),
                None,
            )
        }
        .ok()?;
        let raw = sink.0 as isize;

        let ring_class = w!("FlashrailClickRing");
        let ring_wc = WNDCLASSW {
            lpfnWndProc: Some(click_ring_window_proc),
            hInstance: instance.into(),
            lpszClassName: ring_class,
            ..Default::default()
        };
        unsafe { RegisterClassW(&ring_wc) };
        let mut ring_hwnds = Vec::with_capacity(click_rings::POOL);
        for _ in 0..click_rings::POOL {
            match unsafe {
                CreateWindowExW(
                    RING_STYLE,
                    ring_class,
                    w!(""),
                    WS_POPUP,
                    0,
                    0,
                    1,
                    1,
                    None,
                    None,
                    Some(instance.into()),
                    None,
                )
            } {
                Ok(h) => ring_hwnds.push(h.0 as isize),
                Err(e) => flashrail_core::say!("click rings: a ring window was refused ({e})"),
            }
        }
        if ring_hwnds.is_empty() {
            unsafe {
                let _ = DestroyWindow(sink);
            }
            return None;
        }
        if let Err(e) = register_raw_mouse_clicks(sink, true) {
            flashrail_core::say!("click rings: Raw Input registration refused ({e})");
            for h in ring_hwnds {
                unsafe {
                    let _ = DestroyWindow(hwnd(h));
                }
            }
            unsafe {
                let _ = DestroyWindow(sink);
            }
            return None;
        }
        let count = ring_hwnds.len();
        shell.set_click_rings(raw);
        let host = Rc::new(ClickRingsHost {
            raw,
            ring_hwnds: RefCell::new(ring_hwnds),
            pool: RefCell::new(click_rings::ClickRingPool::with_capacity(count)),
            listening: Cell::new(true),
            armed: Cell::new(false),
            running: Cell::new(false),
            deferred: RefCell::new(VecDeque::new()),
            shell,
            gone: AtomicBool::new(false),
        });
        // SAFETY: associates a counted reference with the hidden sink window; `WM_NCDESTROY` reclaims it.
        unsafe {
            SetWindowLongPtrW(sink, GWLP_USERDATA, Rc::into_raw(host.clone()) as isize);
        }
        Some(host)
    }

    pub(crate) fn is_gone(&self) -> bool {
        self.gone.load(Ordering::SeqCst)
    }

    pub(crate) fn close(&self) {
        self.teardown_resources();
        // SAFETY: destroys our hidden Raw Input sink window if still alive.
        unsafe {
            if IsWindow(Some(hwnd(self.raw))).as_bool() {
                let _ = DestroyWindow(hwnd(self.raw));
            }
        }
    }

    fn teardown_resources(&self) {
        self.disarm();
        if self.listening.replace(false) {
            let _ = register_raw_mouse_clicks(hwnd(self.raw), false);
        }
        let rings: Vec<isize> = self.ring_hwnds.borrow_mut().drain(..).collect();
        for h in rings {
            // SAFETY: destroys our own click-ring popup windows on the UI thread.
            unsafe {
                if IsWindow(Some(hwnd(h))).as_bool() {
                    let _ = DestroyWindow(hwnd(h));
                }
            }
        }
    }

    fn push(&self, event: ClickRingsEvent) {
        self.deferred.borrow_mut().push_back(event);
        if self.running.replace(true) {
            return;
        }
        let _running = Running(&self.running);
        loop {
            let Some(ev) = self.deferred.borrow_mut().pop_front() else {
                break;
            };
            if self.is_gone() {
                return;
            }
            let now = Instant::now();
            match ev {
                ClickRingsEvent::Click { x, y } => {
                    let scale = toast::scale_for((x, y));
                    let trig = self
                        .pool
                        .try_borrow()
                        .ok()
                        .and_then(|p| p.prepare_trigger(x, y, scale));
                    if let Some(trig) = trig {
                        let ring_raw = self
                            .ring_hwnds
                            .borrow()
                            .get(trig.slot)
                            .copied()
                            .unwrap_or(0);
                        if ring_raw != 0
                            && present_click_ring(
                                hwnd(ring_raw),
                                trig.origin,
                                trig.side,
                                &trig.pixels,
                            )
                        {
                            if let Ok(mut pool) = self.pool.try_borrow_mut() {
                                pool.mark_shown(trig.slot, now);
                            }
                            // SAFETY: reveals our click-through layered ring without activating.
                            unsafe {
                                let _ = ShowWindow(hwnd(ring_raw), SW_SHOWNOACTIVATE);
                            }
                        }
                    }
                }
                ClickRingsEvent::Tick => {
                    let updates = self
                        .pool
                        .try_borrow_mut()
                        .map(|mut p| p.tick(now))
                        .unwrap_or_default();
                    let rings = self.ring_hwnds.borrow();
                    for update in updates {
                        match update {
                            click_rings::RingUpdate::Fade { slot, alpha } => {
                                if let Some(&ring_raw) = rings.get(slot) {
                                    let blend = ring_blend(alpha);
                                    // SAFETY: updates constant alpha of our layered ring window.
                                    unsafe {
                                        let _ = UpdateLayeredWindow(
                                            hwnd(ring_raw),
                                            None,
                                            None,
                                            None,
                                            None,
                                            None,
                                            COLORREF(0),
                                            Some(std::ptr::from_ref(&blend)),
                                            ULW_ALPHA,
                                        );
                                    }
                                }
                            }
                            click_rings::RingUpdate::Hide { slot } => {
                                if let Some(&ring_raw) = rings.get(slot) {
                                    // SAFETY: hides our finished click-ring window.
                                    unsafe {
                                        let _ = ShowWindow(hwnd(ring_raw), SW_HIDE);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        if !self.is_gone() {
            self.arm_timer(Instant::now());
        }
    }

    fn arm_timer(&self, now: Instant) {
        let next = self
            .pool
            .try_borrow()
            .ok()
            .and_then(|p| p.next_frame_change(now));
        match next {
            Some(at) => {
                let ms = timer_ms(now, at);
                // SAFETY: schedules our click-ring fade timer on the UI thread.
                let set = unsafe { SetTimer(Some(hwnd(self.raw)), CLICK_RINGS_TIMER, ms, None) };
                self.armed.set(set != 0);
            }
            None => self.disarm(),
        }
    }

    fn disarm(&self) {
        if self.armed.replace(false) {
            // SAFETY: kills our click-ring fade timer on the UI thread.
            let _ = unsafe { KillTimer(Some(hwnd(self.raw)), CLICK_RINGS_TIMER) };
        }
    }
}

fn register_raw_mouse_clicks(target: HWND, on: bool) -> windows::core::Result<()> {
    let device = RAWINPUTDEVICE {
        usUsagePage: 0x01,
        usUsage: 0x02,
        dwFlags: if on { RIDEV_INPUTSINK } else { RIDEV_REMOVE },
        hwndTarget: if on { target } else { HWND::default() },
    };
    // SAFETY: registers or removes a mouse Raw Input sink for our own UI-thread window.
    unsafe { RegisterRawInputDevices(&[device], std::mem::size_of::<RAWINPUTDEVICE>() as u32) }
}

unsafe fn raw_mouse_button_down(lparam: LPARAM) -> bool {
    let mut raw = RAWINPUT::default();
    let mut size = std::mem::size_of::<RAWINPUT>() as u32;
    let got = GetRawInputData(
        HRAWINPUT(lparam.0 as *mut core::ffi::c_void),
        RID_INPUT,
        Some(std::ptr::from_mut(&mut raw).cast()),
        &mut size,
        std::mem::size_of::<RAWINPUTHEADER>() as u32,
    );
    if got == u32::MAX || got == 0 || raw.header.dwType != RIM_TYPEMOUSE.0 {
        return false;
    }
    let flags = raw.data.mouse.Anonymous.Anonymous.usButtonFlags;
    flags & CLICK_BUTTONS_DOWN != 0
}

fn ring_blend(alpha: u8) -> BLENDFUNCTION {
    BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: alpha,
        AlphaFormat: AC_SRC_ALPHA as u8,
    }
}

fn present_click_ring(window: HWND, at: (i32, i32), side: u32, px: &[u32]) -> bool {
    let header = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: side as i32,
        biHeight: -(side as i32),
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        ..Default::default()
    };
    let info = BITMAPINFO {
        bmiHeader: header,
        ..Default::default()
    };
    // SAFETY: creates a temporary DIB section, uploads premultiplied BGRA via UpdateLayeredWindow,
    // and frees the GDI objects before returning.
    unsafe {
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() {
            return false;
        }
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let Ok(bitmap) = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0)
        else {
            let _ = DeleteDC(dc);
            return false;
        };
        if bits.is_null() {
            let _ = DeleteObject(HGDIOBJ(bitmap.0));
            let _ = DeleteDC(dc);
            return false;
        }
        std::ptr::copy_nonoverlapping(
            px.as_ptr(),
            bits.cast::<u32>(),
            px.len().min((side * side) as usize),
        );
        let old = SelectObject(dc, HGDIOBJ(bitmap.0));
        let dst = POINT { x: at.0, y: at.1 };
        let size = SIZE {
            cx: side as i32,
            cy: side as i32,
        };
        let src = POINT::default();
        let blend = ring_blend(255);
        let done = UpdateLayeredWindow(
            window,
            None,
            Some(std::ptr::from_ref(&dst)),
            Some(std::ptr::from_ref(&size)),
            Some(dc),
            Some(std::ptr::from_ref(&src)),
            COLORREF(0),
            Some(std::ptr::from_ref(&blend)),
            ULW_ALPHA,
        )
        .is_ok();
        SelectObject(dc, old);
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        let _ = DeleteDC(dc);
        done
    }
}

unsafe extern "system" fn click_ring_window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    guard("a click ring window", || unsafe {
        DefWindowProcW(window, message, wparam, lparam)
    })
}

unsafe extern "system" fn click_rings_sink_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    guard("the click rings raw input sink", || {
        let data = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) };
        if data == 0 {
            return unsafe { DefWindowProcW(window, message, wparam, lparam) };
        }
        if message == WM_NCDESTROY {
            let host = unsafe {
                SetWindowLongPtrW(window, GWLP_USERDATA, 0);
                Rc::from_raw(data as *const ClickRingsHost)
            };
            host.teardown_resources();
            host.gone.store(true, Ordering::SeqCst);
            host.shell.unregister_window(host.raw);
            drop(host);
            return unsafe { DefWindowProcW(window, message, wparam, lparam) };
        }
        let ptr = data as *const ClickRingsHost;
        let host = unsafe {
            Rc::increment_strong_count(ptr);
            Rc::from_raw(ptr)
        };
        match message {
            WM_INPUT => {
                if unsafe { raw_mouse_button_down(lparam) } {
                    let mut pt = POINT::default();
                    if unsafe { GetCursorPos(&mut pt) }.is_ok() {
                        host.push(ClickRingsEvent::Click { x: pt.x, y: pt.y });
                    }
                }
                unsafe { DefWindowProcW(window, message, wparam, lparam) }
            }
            WM_TIMER if wparam.0 == CLICK_RINGS_TIMER => {
                host.disarm();
                host.push(ClickRingsEvent::Tick);
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(window, message, wparam, lparam) },
        }
    })
}

/// Topmost floating Win32 host for the Recording Indicator (`AuxStyle::FramelessShadow`,
/// `DWMWCP_ROUND` + `DWMWA_BORDER_COLOR = backdrop::look::current().border()`, `HTCAPTION` drag,
/// `WM_DPICHANGED` rescaling, refuses to open if `WDA_EXCLUDEFROMCAPTURE` fails when
/// `!allow_capture`).
pub(crate) struct IndicatorHost {
    raw: isize,
    model: RefCell<rec_indicator::RecordingIndicator>,
    surface: RefCell<Option<Surface>>,
    cursor: Cell<rec_indicator::IndicatorCursor>,
    tracking_leave: Cell<bool>,
    stop_requested: AtomicBool,
    armed: Cell<bool>,
    running: Cell<bool>,
    deferred: RefCell<VecDeque<IndicatorEvent>>,
    shell: Arc<NativeShell>,
    send: Sender,
    gone: AtomicBool,
}

enum IndicatorEvent {
    Started,
    Sound(String),
    Paused(Option<String>),
    PointerMoved(i32, i32),
    PointerLeft,
    LeftPressed(i32, i32),
    CloseRequested,
    DpiChanged {
        dpi: u32,
        suggested: Option<(i32, i32)>,
    },
    Tick,
    Redraw,
}

impl IndicatorHost {
    pub(crate) fn open(
        origin: (i32, i32),
        sound: String,
        starting: bool,
        allow_capture: bool,
        shell: Arc<NativeShell>,
        send: Sender,
    ) -> Result<Rc<IndicatorHost>, String> {
        let scale = chrome::scale_at((origin.0 + 1, origin.1 + 1));
        let now = Instant::now();
        let mut model = rec_indicator::RecordingIndicator::new(scale, sound, starting, now);
        let size = model.device_size();
        let raw = create_aux_window(
            w!("FlashrailIndicatorWindow"),
            w!("FlashRail: recording"),
            AuxStyle::FramelessShadow {
                topmost: true,
                skip_taskbar: false,
            },
            origin,
            size,
            Some(indicator_proc),
        )?;
        if !exclude_window_from_capture(raw, allow_capture) {
            // SAFETY: refuses to show the recording panel if capture exclusion failed.
            unsafe {
                let _ = DestroyWindow(hwnd(raw));
            }
            return Err("Windows refused to hide the recording panel from capture".to_string());
        }
        let Some(surface) = Surface::new(size) else {
            unsafe {
                let _ = DestroyWindow(hwnd(raw));
            }
            return Err("recording indicator DIB creation failed".to_string());
        };
        let frame = model.render(size.0 as usize, size.1 as usize, now);
        surface.write(&frame);
        shell.set_indicator(raw);
        let host = Rc::new(IndicatorHost {
            raw,
            model: RefCell::new(model),
            surface: RefCell::new(Some(surface)),
            cursor: Cell::new(rec_indicator::IndicatorCursor::Move),
            tracking_leave: Cell::new(false),
            stop_requested: AtomicBool::new(false),
            armed: Cell::new(false),
            running: Cell::new(false),
            deferred: RefCell::new(VecDeque::new()),
            shell,
            send,
            gone: AtomicBool::new(false),
        });
        // SAFETY: associates a counted reference with our window; `WM_NCDESTROY` reclaims it.
        unsafe {
            SetWindowLongPtrW(
                hwnd(raw),
                GWLP_USERDATA,
                Rc::into_raw(host.clone()) as isize,
            );
        }
        cloak(raw, true);
        // SAFETY: reveals cloaked indicator without stealing focus, paints, then uncloaks.
        unsafe {
            let _ = ShowWindow(hwnd(raw), SW_SHOWNOACTIVATE);
            let _ = SetWindowPos(
                hwnd(raw),
                Some(HWND_TOPMOST),
                origin.0,
                origin.1,
                size.0 as i32,
                size.1 as i32,
                SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
        if let Some(surf) = host.surface.borrow().as_ref() {
            surf.blit_now(hwnd(raw));
        }
        cloak(raw, false);
        host.arm_timer(now);
        Ok(host)
    }

    pub(crate) fn is_gone(&self) -> bool {
        self.gone.load(Ordering::SeqCst)
    }

    pub(crate) fn starting(&self) -> bool {
        self.model
            .try_borrow()
            .map(|m| m.starting())
            .unwrap_or(false)
    }

    pub(crate) fn take_stop_requested(&self) -> bool {
        self.stop_requested.swap(false, Ordering::SeqCst)
    }

    pub(crate) fn started(&self) {
        if !self.is_gone() {
            self.push(IndicatorEvent::Started);
        }
    }

    pub(crate) fn set_sound(&self, sound: String) {
        if !self.is_gone() {
            self.push(IndicatorEvent::Sound(sound));
        }
    }

    pub(crate) fn set_paused(&self, why: Option<String>) {
        if !self.is_gone() {
            self.push(IndicatorEvent::Paused(why));
        }
    }

    pub(crate) fn tick(&self) {
        if !self.is_gone() {
            self.push(IndicatorEvent::Tick);
        }
    }

    pub(crate) fn close(&self) {
        self.disarm();
        // SAFETY: destroys our own indicator window if still alive.
        unsafe {
            if IsWindow(Some(hwnd(self.raw))).as_bool() {
                let _ = DestroyWindow(hwnd(self.raw));
            }
        }
    }

    fn push(&self, event: IndicatorEvent) {
        self.deferred.borrow_mut().push_back(event);
        if self.running.replace(true) {
            return;
        }
        let _running = Running(&self.running);
        loop {
            let Some(ev) = self.deferred.borrow_mut().pop_front() else {
                break;
            };
            if self.is_gone() {
                return;
            }
            let now = Instant::now();
            let mut repaint = false;
            let mut begin_drag = false;
            let mut stop_now = false;
            let mut resize_to: Option<((i32, i32), (u32, u32))> = None;
            {
                let Ok(mut model) = self.model.try_borrow_mut() else {
                    return;
                };
                match ev {
                    IndicatorEvent::Started => repaint = model.started(now),
                    IndicatorEvent::Sound(s) => repaint = model.set_sound(s),
                    IndicatorEvent::Paused(why) => repaint = model.set_paused(why.as_deref(), now),
                    IndicatorEvent::PointerMoved(x, y) => {
                        let step = model.pointer_moved((x, y));
                        repaint = step.repaint;
                        let prev = self.cursor.replace(step.cursor);
                        if prev != step.cursor {
                            set_indicator_cursor(step.cursor);
                        }
                    }
                    IndicatorEvent::PointerLeft => {
                        let step = model.pointer_left();
                        repaint = step.repaint;
                        let prev = self.cursor.replace(step.cursor);
                        if prev != step.cursor {
                            set_indicator_cursor(step.cursor);
                        }
                    }
                    IndicatorEvent::LeftPressed(x, y) => {
                        let step = model.left_pressed((x, y));
                        repaint = step.repaint;
                        stop_now = step.stop_requested;
                        begin_drag = step.begin_drag;
                    }
                    IndicatorEvent::CloseRequested => {
                        let step = model.close_requested();
                        stop_now = step.stop_requested;
                    }
                    IndicatorEvent::DpiChanged { dpi, suggested } => {
                        let scale = (f64::from(dpi) / 96.0).max(1.0);
                        let new_size = model.rescale(scale);
                        if let Some(pos) = suggested {
                            resize_to = Some((pos, new_size));
                        }
                        repaint = true;
                    }
                    IndicatorEvent::Tick => repaint = model.needs_tick_redraw(now),
                    IndicatorEvent::Redraw => repaint = true,
                }
            }
            if let Some(((x, y), (w, h))) = resize_to {
                // SAFETY: resizes our own indicator window to the new DPI's physical size.
                unsafe {
                    let _ = SetWindowPos(
                        hwnd(self.raw),
                        None,
                        x,
                        y,
                        w as i32,
                        h as i32,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
            if repaint {
                self.repaint(now);
            }
            if stop_now {
                self.stop_requested.store(true, Ordering::SeqCst);
                self.send.send(Command::Job(Box::new(|| {})));
            }
            if begin_drag {
                begin_caption_drag(self.raw);
            }
        }
        if !self.is_gone() {
            self.arm_timer(Instant::now());
        }
    }

    fn repaint(&self, now: Instant) {
        let frame_and_size = {
            let Ok(mut model) = self.model.try_borrow_mut() else {
                return;
            };
            let size = self.client_size(&model);
            let px = model.render(size.0 as usize, size.1 as usize, now);
            (px, size)
        };
        let (px, size) = frame_and_size;
        let mut held = self.surface.borrow_mut();
        if held.as_ref().is_none_or(|s| s.size != size) {
            *held = Surface::new(size);
        }
        if let Some(surf) = held.as_ref() {
            surf.write(&px);
            surf.blit_now(hwnd(self.raw));
        }
    }

    fn client_size(&self, model: &rec_indicator::RecordingIndicator) -> (u32, u32) {
        let mut rect = RECT::default();
        // SAFETY: reads this thread's own indicator client area into a stack local.
        let ok = unsafe { GetClientRect(hwnd(self.raw), &mut rect) }.is_ok();
        if ok && rect.right > rect.left && rect.bottom > rect.top {
            (
                (rect.right - rect.left) as u32,
                (rect.bottom - rect.top) as u32,
            )
        } else {
            model.device_size()
        }
    }

    fn arm_timer(&self, now: Instant) {
        let next = self
            .model
            .try_borrow()
            .ok()
            .and_then(|m| m.next_frame_change(now));
        match next {
            Some(at) => {
                let ms = timer_ms(now, at);
                // SAFETY: updates our indicator clock/sweep timer on the UI thread.
                let set = unsafe { SetTimer(Some(hwnd(self.raw)), INDICATOR_TIMER, ms, None) };
                self.armed.set(set != 0);
            }
            None => self.disarm(),
        }
    }

    fn disarm(&self) {
        if self.armed.replace(false) {
            // SAFETY: kills our indicator timer on the UI thread.
            let _ = unsafe { KillTimer(Some(hwnd(self.raw)), INDICATOR_TIMER) };
        }
    }
}

fn set_indicator_cursor(cursor: rec_indicator::IndicatorCursor) {
    let id = match cursor {
        rec_indicator::IndicatorCursor::Move => IDC_SIZEALL,
        rec_indicator::IndicatorCursor::Pointer => IDC_HAND,
    };
    // SAFETY: loads a standard system cursor and assigns it on the UI thread.
    unsafe {
        if let Ok(handle) = LoadCursorW(None, id) {
            SetCursor(Some(handle));
        }
    }
}

unsafe extern "system" fn indicator_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    guard("the recording indicator window", || {
        if message == WM_NCCALCSIZE {
            if let Some(res) = unsafe { apply_nccalcsize(window, wparam, lparam, true) } {
                return res;
            }
            return unsafe { DefWindowProcW(window, message, wparam, lparam) };
        }
        let data = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) };
        if data == 0 {
            return unsafe { DefWindowProcW(window, message, wparam, lparam) };
        }
        if message == WM_NCDESTROY {
            let host = unsafe {
                SetWindowLongPtrW(window, GWLP_USERDATA, 0);
                Rc::from_raw(data as *const IndicatorHost)
            };
            host.disarm();
            host.gone.store(true, Ordering::SeqCst);
            host.shell.unregister_window(host.raw);
            drop(host);
            return unsafe { DefWindowProcW(window, message, wparam, lparam) };
        }
        let ptr = data as *const IndicatorHost;
        let host = unsafe {
            Rc::increment_strong_count(ptr);
            Rc::from_raw(ptr)
        };
        match message {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                unsafe {
                    let target = BeginPaint(window, &mut ps);
                    if let Some(surf) = host.surface.borrow().as_ref() {
                        surf.blit(target);
                    }
                    let _ = EndPaint(window, &ps);
                }
                LRESULT(0)
            }
            WM_TIMER if wparam.0 == INDICATOR_TIMER => {
                host.disarm();
                host.push(IndicatorEvent::Tick);
                LRESULT(0)
            }
            AUX_WAKE => {
                host.push(IndicatorEvent::Tick);
                LRESULT(0)
            }
            WM_DPICHANGED => {
                let dpi = (wparam.0 & 0xFFFF) as u32;
                let suggested = if lparam.0 != 0 {
                    // SAFETY: Windows passes a valid suggested RECT pointer in `lparam` for WM_DPICHANGED.
                    let rect = unsafe { *(lparam.0 as *const RECT) };
                    Some((rect.left, rect.top))
                } else {
                    None
                };
                host.push(IndicatorEvent::DpiChanged { dpi, suggested });
                LRESULT(0)
            }
            WM_SIZE => {
                host.push(IndicatorEvent::Redraw);
                LRESULT(0)
            }
            WM_SETCURSOR if (lparam.0 & 0xFFFF) as u32 == HTCLIENT => {
                set_indicator_cursor(host.cursor.get());
                LRESULT(1)
            }
            WM_MOUSEMOVE => {
                if !host.tracking_leave.replace(true) {
                    let mut track = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: window,
                        dwHoverTime: 0,
                    };
                    // SAFETY: requests WM_MOUSELEAVE for our own live window.
                    unsafe {
                        let _ = TrackMouseEvent(&mut track);
                    }
                }
                let (x, y) = point_from_lparam(lparam);
                host.push(IndicatorEvent::PointerMoved(x, y));
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                host.tracking_leave.set(false);
                host.push(IndicatorEvent::PointerLeft);
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                let (x, y) = point_from_lparam(lparam);
                host.push(IndicatorEvent::LeftPressed(x, y));
                LRESULT(0)
            }
            WM_CLOSE => {
                host.push(IndicatorEvent::CloseRequested);
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(window, message, wparam, lparam) },
        }
    })
}

/// Cursor shapes supported by reusable Win32 glass windows ([`GlassHost`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GlassCursor {
    Default,
    Pointer,
}

/// Configuration for opening a reusable D27 Win32 glass window (tray menu and Convert dialogs).
pub(crate) struct GlassSpec {
    pub(crate) class_name: PCWSTR,
    pub(crate) title: PCWSTR,
    pub(crate) topmost: bool,
    pub(crate) skip_taskbar: bool,
    pub(crate) origin: (i32, i32),
    pub(crate) size: (u32, u32),
    pub(crate) allow_capture: bool,
    pub(crate) exclude_from_capture: bool,
    pub(crate) focus_on_open: bool,
}

/// Events routed from [`GlassHost`]'s guarded WndProc into a [`GlassDelegate`].
#[derive(Clone, Copy, Debug)]
pub(crate) enum GlassEvent {
    Activate(bool),
    Timer(usize),
    KeyDown {
        vk: u16,
        shift: bool,
        ctrl: bool,
        alt: bool,
    },
    KeyUp {
        vk: u16,
        shift: bool,
        ctrl: bool,
        alt: bool,
    },
    Char(char),
    PointerMoved(i32, i32),
    PointerLeft,
    LeftDown(i32, i32),
    LeftUp(i32, i32),
    RightDown(i32, i32),
    RightUp(i32, i32),
    Wheel(i16),
    CancelMode,
    CaptureChanged,
    CloseRequested,
    DpiChanged(f32),
    Tick,
}

/// Side effects requested by a [`GlassDelegate`] in response to a [`GlassEvent`].
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct GlassStep {
    pub(crate) repaint: bool,
    pub(crate) cursor: Option<GlassCursor>,
    /// Resize to `(device_w, device_h)` and adjust window top by `dy` (negative grows upward).
    pub(crate) resize: Option<(u32, u32, i32)>,
    pub(crate) begin_drag: bool,
    pub(crate) minimize: bool,
    pub(crate) close: bool,
    pub(crate) nudge: bool,
    pub(crate) next_timer: Option<Instant>,
}

/// Delegate interface for Win32 glass windows hosted by [`GlassHost`] (tray menu and Convert dialogs).
pub(crate) trait GlassDelegate: 'static {
    fn on_created(&mut self, _hwnd: isize) {}
    fn on_event(&mut self, event: GlassEvent) -> GlassStep;
    fn render(&mut self, buf: &mut [u32], width: u32, height: u32);
    fn next_timer(&self, _now: Instant) -> Option<Instant> {
        None
    }
}

/// Reusable D27 Win32 acrylic glass host: frameless-shadow styles, DWM blur-behind +
/// `DWMSBT_TRANSIENTWINDOW` + rounded corners + look border, premultiplied 32bpp DIB,
/// guarded WndProc, re-entrancy `Running` flag + deferred queue, and `WM_NCDESTROY` cleanup.
pub(crate) struct GlassHost<D: GlassDelegate> {
    raw: isize,
    size: Cell<(u32, u32)>,
    surface: RefCell<Option<Surface>>,
    pixels: RefCell<Vec<u32>>,
    delegate: RefCell<D>,
    cursor: Cell<GlassCursor>,
    tracking_leave: Cell<bool>,
    captured: Cell<bool>,
    timer_armed: Cell<bool>,
    topmost: bool,
    shell: Arc<NativeShell>,
    send: Sender,
    running: Cell<bool>,
    deferred: RefCell<VecDeque<GlassEvent>>,
    gone: AtomicBool,
}

impl<D: GlassDelegate> GlassHost<D> {
    pub(crate) fn open(
        spec: GlassSpec,
        mut delegate: D,
        shell: Arc<NativeShell>,
        send: Sender,
    ) -> Result<Rc<Self>, String> {
        let style = AuxStyle::Glass {
            topmost: spec.topmost,
            skip_taskbar: spec.skip_taskbar,
        };
        let raw = create_aux_window(
            spec.class_name,
            spec.title,
            style,
            spec.origin,
            spec.size,
            Some(glass_proc::<D>),
        )?;
        if spec.exclude_from_capture {
            let _ = exclude_window_from_capture(raw, spec.allow_capture);
        }
        let surface = match Surface::new(spec.size) {
            Some(surface) => surface,
            None => {
                // SAFETY: destroys the newly created window before returning error.
                unsafe {
                    let _ = DestroyWindow(hwnd(raw));
                }
                return Err("glass DIB creation failed".to_string());
            }
        };
        delegate.on_created(raw);
        let mut buf = vec![0u32; (spec.size.0 as usize).saturating_mul(spec.size.1 as usize)];
        delegate.render(&mut buf, spec.size.0, spec.size.1);
        surface.write(&buf);
        let initial_timer = delegate.next_timer(Instant::now());

        let host = Rc::new(GlassHost {
            raw,
            size: Cell::new(spec.size),
            surface: RefCell::new(Some(surface)),
            pixels: RefCell::new(buf),
            delegate: RefCell::new(delegate),
            cursor: Cell::new(GlassCursor::Default),
            tracking_leave: Cell::new(false),
            captured: Cell::new(false),
            timer_armed: Cell::new(false),
            topmost: spec.topmost,
            shell,
            send,
            running: Cell::new(false),
            deferred: RefCell::new(VecDeque::new()),
            gone: AtomicBool::new(false),
        });
        // SAFETY: associates a counted reference with our window; `WM_NCDESTROY` reclaims it.
        unsafe {
            SetWindowLongPtrW(
                hwnd(raw),
                GWLP_USERDATA,
                Rc::into_raw(host.clone()) as isize,
            );
        }
        cloak(raw, true);
        // SAFETY: reveals our cloaked glass window, re-asserts exact physical
        // bounds with `SWP_FRAMECHANGED` so Windows keeps zero non-client
        // title bar or border chrome, paints the first frame, then uncloaks.
        unsafe {
            let _ = ShowWindow(
                hwnd(raw),
                if spec.focus_on_open {
                    SW_SHOW
                } else {
                    SW_SHOWNOACTIVATE
                },
            );
            let _ = SetWindowPos(
                hwnd(raw),
                if spec.topmost {
                    Some(HWND_TOPMOST)
                } else {
                    None
                },
                spec.origin.0,
                spec.origin.1,
                spec.size.0 as i32,
                spec.size.1 as i32,
                SWP_NOACTIVATE
                    | SWP_FRAMECHANGED
                    | if spec.topmost {
                        Default::default()
                    } else {
                        SWP_NOZORDER
                    },
            );
        }
        if let Some(surf) = host.surface.borrow().as_ref() {
            surf.blit_now(hwnd(raw));
        }
        cloak(raw, false);
        if spec.focus_on_open {
            let _ = flashrail_core::summon::force_foreground(hwnd(raw));
        }
        if let Some(at) = initial_timer {
            host.arm_timer(at);
        }
        Ok(host)
    }

    pub(crate) fn hwnd(&self) -> isize {
        self.raw
    }

    pub(crate) fn is_gone(&self) -> bool {
        self.gone.load(Ordering::SeqCst)
    }

    pub(crate) fn with_delegate<R>(&self, f: impl FnOnce(&mut D) -> R) -> Option<R> {
        self.delegate.try_borrow_mut().ok().map(|mut d| f(&mut d))
    }

    pub(crate) fn close(&self) {
        self.disarm_timer();
        // SAFETY: destroys our own window if still alive.
        unsafe {
            if IsWindow(Some(hwnd(self.raw))).as_bool() {
                let _ = DestroyWindow(hwnd(self.raw));
            }
        }
    }

    pub(crate) fn redraw(&self) {
        if self.is_gone() {
            return;
        }
        let (w, h) = self.size.get();
        if w == 0 || h == 0 {
            return;
        }
        let need_new = self
            .surface
            .borrow()
            .as_ref()
            .is_none_or(|s| s.size != (w, h));
        if need_new {
            *self.surface.borrow_mut() = Surface::new((w, h));
        }
        let len = (w as usize).saturating_mul(h as usize);
        let mut buf = self.pixels.borrow_mut();
        if buf.len() != len {
            buf.resize(len, 0);
        }
        if let Ok(mut d) = self.delegate.try_borrow_mut() {
            d.render(&mut buf, w, h);
        }
        if let Some(surf) = self.surface.borrow().as_ref() {
            surf.write(&buf);
            surf.blit_now(hwnd(self.raw));
        }
    }

    pub(crate) fn push(&self, event: GlassEvent) {
        self.deferred.borrow_mut().push_back(event);
        if self.running.replace(true) {
            return;
        }
        let _running = Running(&self.running);
        loop {
            let Some(ev) = self.deferred.borrow_mut().pop_front() else {
                break;
            };
            if self.is_gone() {
                break;
            }
            let step = match self.delegate.try_borrow_mut() {
                Ok(mut d) => d.on_event(ev),
                Err(_) => continue,
            };
            if let Some(cur) = step.cursor {
                if self.cursor.replace(cur) != cur {
                    set_glass_cursor(cur);
                }
            }
            if let Some((nw, nh, dy)) = step.resize {
                self.apply_resize(nw, nh, dy);
            }
            if step.repaint && !step.close {
                self.redraw();
            }
            if step.begin_drag {
                self.captured.set(false);
                begin_caption_drag(self.raw);
            }
            if step.minimize {
                // SAFETY: minimizes our own window on request.
                unsafe {
                    let _ = ShowWindow(hwnd(self.raw), SW_MINIMIZE);
                }
            }
            if let Some(at) = step.next_timer {
                self.arm_timer(at);
            } else if matches!(ev, GlassEvent::Timer(GLASS_TIMER)) {
                let next = self
                    .delegate
                    .try_borrow()
                    .ok()
                    .and_then(|d| d.next_timer(Instant::now()));
                match next {
                    Some(at) => self.arm_timer(at),
                    None => self.disarm_timer(),
                }
            }
            if step.nudge {
                self.send.send(Command::Job(Box::new(|| {})));
            }
            if step.close {
                self.close();
                break;
            }
        }
    }

    fn apply_resize(&self, width: u32, height: u32, dy: i32) {
        if width == 0 || height == 0 {
            return;
        }
        self.size.set((width, height));
        let mut rect = RECT::default();
        // SAFETY: queries and repositions our own live window.
        unsafe {
            if GetWindowRect(hwnd(self.raw), &mut rect).is_ok() {
                let _ = SetWindowPos(
                    hwnd(self.raw),
                    if self.topmost {
                        Some(HWND_TOPMOST)
                    } else {
                        None
                    },
                    rect.left,
                    rect.top + dy,
                    width as i32,
                    height as i32,
                    SWP_NOACTIVATE
                        | SWP_FRAMECHANGED
                        | if self.topmost {
                            Default::default()
                        } else {
                            SWP_NOZORDER
                        },
                );
            }
        }
    }

    fn arm_timer(&self, at: Instant) {
        let wait = timer_ms(Instant::now(), at);
        self.timer_armed.set(true);
        // SAFETY: arms a timer on our own window.
        unsafe {
            let _ = SetTimer(Some(hwnd(self.raw)), GLASS_TIMER, wait, None);
        }
    }

    fn disarm_timer(&self) {
        if self.timer_armed.replace(false) {
            // SAFETY: kills a timer owned by our window.
            unsafe {
                let _ = KillTimer(Some(hwnd(self.raw)), GLASS_TIMER);
            }
        }
    }
}

fn set_glass_cursor(cursor: GlassCursor) {
    let id = match cursor {
        GlassCursor::Default => IDC_ARROW,
        GlassCursor::Pointer => IDC_HAND,
    };
    // SAFETY: standard system cursor resource.
    unsafe {
        if let Ok(handle) = LoadCursorW(None, id) {
            SetCursor(Some(handle));
        }
    }
}

fn key_modifiers() -> (bool, bool, bool) {
    // SAFETY: read-only key state queries on the UI thread.
    unsafe {
        (
            GetKeyState(i32::from(VK_SHIFT.0)) < 0,
            GetKeyState(i32::from(VK_CONTROL.0)) < 0,
            GetKeyState(i32::from(VK_MENU.0)) < 0,
        )
    }
}

unsafe extern "system" fn glass_proc<D: GlassDelegate>(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    guard("glass window", || {
        if message == WM_NCCALCSIZE {
            if let Some(res) = unsafe { apply_nccalcsize(window, wparam, lparam, false) } {
                return res;
            }
            return unsafe { DefWindowProcW(window, message, wparam, lparam) };
        }
        // SAFETY: user data is either 0 or the `Rc<GlassHost<D>>` pointer stored by `open`.
        let ptr = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) } as *const GlassHost<D>;
        if message == WM_NCDESTROY {
            if !ptr.is_null() {
                unsafe {
                    SetWindowLongPtrW(window, GWLP_USERDATA, 0);
                    let host = Rc::from_raw(ptr);
                    host.disarm_timer();
                    host.gone.store(true, Ordering::SeqCst);
                    host.shell.unregister_window(window.0 as isize);
                }
            }
            return unsafe { DefWindowProcW(window, message, wparam, lparam) };
        }
        if ptr.is_null() {
            return unsafe { DefWindowProcW(window, message, wparam, lparam) };
        }
        // SAFETY: bump reference count for the duration of this message so a destroy inside `push`
        // cannot free `host` while we still hold a reference.
        let host = unsafe {
            Rc::increment_strong_count(ptr);
            Rc::from_raw(ptr)
        };
        match message {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                unsafe {
                    let hdc = BeginPaint(window, &mut ps);
                    if let Some(surf) = host.surface.borrow().as_ref() {
                        surf.blit(hdc);
                    }
                    let _ = EndPaint(window, &ps);
                }
                LRESULT(0)
            }
            WM_ACTIVATE => {
                let active = (wparam.0 & 0xFFFF) as u32 != WA_INACTIVE;
                host.push(GlassEvent::Activate(active));
                LRESULT(0)
            }
            WM_TIMER => {
                host.push(GlassEvent::Timer(wparam.0));
                LRESULT(0)
            }
            WM_SETCURSOR => {
                if (lparam.0 & 0xFFFF) as u32 == HTCLIENT {
                    set_glass_cursor(host.cursor.get());
                    return LRESULT(1);
                }
                unsafe { DefWindowProcW(window, message, wparam, lparam) }
            }
            WM_MOUSEMOVE => {
                if (wparam.0 & 0x0001) == 0 && host.captured.replace(false) {
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                    host.push(GlassEvent::CaptureChanged);
                }
                if !host.tracking_leave.replace(true) {
                    let mut track = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: window,
                        dwHoverTime: 0,
                    };
                    unsafe {
                        let _ = TrackMouseEvent(&mut track);
                    }
                }
                let (x, y) = point_from_lparam(lparam);
                host.push(GlassEvent::PointerMoved(x, y));
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                host.tracking_leave.set(false);
                host.push(GlassEvent::PointerLeft);
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                host.captured.set(true);
                unsafe {
                    SetCapture(window);
                }
                let (x, y) = point_from_lparam(lparam);
                host.push(GlassEvent::LeftDown(x, y));
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                if host.captured.replace(false) {
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                }
                let (x, y) = point_from_lparam(lparam);
                host.push(GlassEvent::LeftUp(x, y));
                LRESULT(0)
            }
            WM_RBUTTONDOWN => {
                let (x, y) = point_from_lparam(lparam);
                host.push(GlassEvent::RightDown(x, y));
                LRESULT(0)
            }
            WM_RBUTTONUP => {
                let (x, y) = point_from_lparam(lparam);
                host.push(GlassEvent::RightUp(x, y));
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                let delta = ((wparam.0 >> 16) as u16) as i16;
                host.push(GlassEvent::Wheel(delta));
                LRESULT(0)
            }
            WM_KEYDOWN => {
                let (shift, ctrl, alt) = key_modifiers();
                host.push(GlassEvent::KeyDown {
                    vk: (wparam.0 & 0xFFFF) as u16,
                    shift,
                    ctrl,
                    alt,
                });
                LRESULT(0)
            }
            WM_KEYUP => {
                let (shift, ctrl, alt) = key_modifiers();
                host.push(GlassEvent::KeyUp {
                    vk: (wparam.0 & 0xFFFF) as u16,
                    shift,
                    ctrl,
                    alt,
                });
                LRESULT(0)
            }
            WM_CHAR => {
                if let Some(ch) = char::from_u32(wparam.0 as u32) {
                    host.push(GlassEvent::Char(ch));
                }
                LRESULT(0)
            }
            WM_CANCELMODE => {
                if host.captured.replace(false) {
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                }
                host.push(GlassEvent::CancelMode);
                LRESULT(0)
            }
            WM_CAPTURECHANGED => {
                host.captured.set(false);
                host.push(GlassEvent::CaptureChanged);
                LRESULT(0)
            }
            WM_CLOSE => {
                host.push(GlassEvent::CloseRequested);
                LRESULT(0)
            }
            WM_DPICHANGED => {
                let dpi = (wparam.0 & 0xFFFF) as u32;
                let scale = (dpi as f32 / 96.0).max(1.0);
                host.push(GlassEvent::DpiChanged(scale));
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(window, message, wparam, lparam) },
        }
    })
}

/// Queries `(work_area, monitor_area)` for the monitor nearest `p` in physical screen pixels.
pub(crate) fn screen_areas_at(p: (i32, i32)) -> ((i32, i32, i32, i32), (i32, i32, i32, i32)) {
    // SAFETY: plain read-only monitor info query.
    unsafe {
        let mon = MonitorFromPoint(POINT { x: p.0, y: p.1 }, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(mon, &mut mi).as_bool() {
            let (w, m) = (mi.rcWork, mi.rcMonitor);
            return (
                (w.left, w.top, w.right, w.bottom),
                (m.left, m.top, m.right, m.bottom),
            );
        }
    }
    ((0, 0, 1920, 1080), (0, 0, 1920, 1080))
}

fn current_foreground() -> isize {
    // SAFETY: plain read of the current foreground window handle.
    unsafe { GetForegroundWindow().0 as isize }
}

fn map_tray_vk(vk: u16) -> TrayKey {
    if vk == VK_ESCAPE.0 {
        TrayKey::Escape
    } else if vk == VK_TAB.0 {
        TrayKey::Tab
    } else if vk == VK_DOWN.0 {
        TrayKey::ArrowDown
    } else if vk == VK_UP.0 {
        TrayKey::ArrowUp
    } else if vk == VK_RIGHT.0 {
        TrayKey::ArrowRight
    } else if vk == VK_LEFT.0 {
        TrayKey::ArrowLeft
    } else if vk == VK_RETURN.0 {
        TrayKey::Enter
    } else if vk == VK_SPACE.0 {
        TrayKey::Space
    } else {
        TrayKey::Other
    }
}

struct TrayDelegate {
    model: TrayMenuModel,
}

impl TrayDelegate {
    fn convert_step(&self, step: crate::ui::tray_menu::TrayStep) -> GlassStep {
        let has_pref_change = self.model.sound_touched() || step.outcome.is_some();
        GlassStep {
            repaint: step.repaint,
            cursor: step.cursor.map(|c| match c {
                TrayCursor::Default => GlassCursor::Default,
                TrayCursor::Pointer => GlassCursor::Pointer,
            }),
            resize: step.resize,
            begin_drag: false,
            minimize: false,
            close: step.outcome.is_some(),
            nudge: step.outcome.is_some() || has_pref_change,
            next_timer: self.model.next_grace_deadline(Instant::now()),
        }
    }
}

impl GlassDelegate for TrayDelegate {
    fn on_created(&mut self, hwnd: isize) {
        self.model.set_self_hwnd(hwnd);
    }

    fn on_event(&mut self, event: GlassEvent) -> GlassStep {
        match event {
            GlassEvent::Activate(active) => {
                let step = self.model.handle_input(TrayInput::Focused(active));
                self.convert_step(step)
            }
            GlassEvent::Timer(GLASS_TIMER) | GlassEvent::Tick => {
                let out = self.model.tick(Instant::now(), current_foreground());
                GlassStep {
                    close: out.is_some(),
                    nudge: out.is_some(),
                    next_timer: self.model.next_grace_deadline(Instant::now()),
                    ..GlassStep::default()
                }
            }
            GlassEvent::KeyDown { vk, shift, .. } => {
                self.model
                    .handle_input(TrayInput::ModifiersChanged { shift });
                let step = self
                    .model
                    .handle_input(TrayInput::KeyPressed(map_tray_vk(vk)));
                let mut g = self.convert_step(step);
                if self.model.outcome.is_none() && step.repaint {
                    g.nudge = true;
                }
                g
            }
            GlassEvent::KeyUp { shift, .. } => {
                self.model
                    .handle_input(TrayInput::ModifiersChanged { shift });
                GlassStep::default()
            }
            GlassEvent::PointerMoved(x, y) => {
                let step = self.model.handle_input(TrayInput::CursorMoved(x, y));
                self.convert_step(step)
            }
            GlassEvent::PointerLeft => {
                let step = self.model.handle_input(TrayInput::CursorLeft);
                self.convert_step(step)
            }
            GlassEvent::LeftUp(_, _) => {
                let (shift, _, _) = key_modifiers();
                self.model
                    .handle_input(TrayInput::ModifiersChanged { shift });
                let step = self.model.handle_input(TrayInput::LeftReleased);
                let mut g = self.convert_step(step);
                if self.model.outcome.is_none() && step.repaint {
                    g.nudge = true;
                }
                g
            }
            GlassEvent::CancelMode | GlassEvent::CloseRequested => {
                let step = self.model.handle_input(TrayInput::CloseRequested);
                self.convert_step(step)
            }
            GlassEvent::DpiChanged(scale) => {
                let step = self.model.handle_input(TrayInput::DpiChanged(scale));
                self.convert_step(step)
            }
            GlassEvent::LeftDown(_, _)
            | GlassEvent::RightDown(_, _)
            | GlassEvent::RightUp(_, _)
            | GlassEvent::Wheel(_)
            | GlassEvent::Char(_)
            | GlassEvent::CaptureChanged
            | GlassEvent::Timer(_) => GlassStep::default(),
        }
    }

    fn render(&mut self, buf: &mut [u32], width: u32, height: u32) {
        self.model.render_into(buf, width, height);
    }

    fn next_timer(&self, now: Instant) -> Option<Instant> {
        self.model.next_grace_deadline(now)
    }
}

/// Custom D27 Win32 glass host for FlashRail's tray menu (`"FlashRail Tray"`).
pub(crate) struct TrayHost {
    glass: Rc<GlassHost<TrayDelegate>>,
}

impl TrayHost {
    pub(crate) fn open(
        click: (i32, i32),
        state: MenuState,
        recent: Option<Arc<Vec<RecentEntry>>>,
        allow_capture: bool,
        shell: Arc<NativeShell>,
        send: Sender,
    ) -> Result<Rc<TrayHost>, String> {
        let (work, monitor) = screen_areas_at(click);
        let scale = chrome::scale_at(click);
        let glass_on = backdrop::look::glass::translucency_available();
        let fg_at_open = current_foreground();
        let (model, origin, size) = TrayMenuModel::new(
            click,
            work,
            monitor,
            scale,
            state,
            recent,
            glass_on,
            fg_at_open,
        );
        let glass = GlassHost::open(
            GlassSpec {
                class_name: w!("FlashrailTrayGlassWindow"),
                title: w!("FlashRail Tray"),
                topmost: true,
                skip_taskbar: true,
                origin,
                size,
                allow_capture,
                exclude_from_capture: true,
                focus_on_open: true,
            },
            TrayDelegate { model },
            shell.clone(),
            send,
        )?;
        if !glass.is_gone() {
            shell.set_tray(glass.hwnd());
        }
        Ok(Rc::new(TrayHost { glass }))
    }

    pub(crate) fn sound(&self) -> Option<Sound> {
        self.glass.with_delegate(|d| d.model.sound())
    }

    pub(crate) fn format(&self) -> Option<RecordFormat> {
        self.glass.with_delegate(|d| d.model.format())
    }

    pub(crate) fn hwnd(&self) -> isize {
        self.glass.hwnd()
    }

    pub(crate) fn is_gone(&self) -> bool {
        self.glass.is_gone()
    }

    pub(crate) fn close(&self) {
        self.glass.close();
    }

    pub(crate) fn tick(&self) {
        if !self.is_gone() {
            self.glass.push(GlassEvent::Tick);
        }
    }

    pub(crate) fn take_outcome(&self) -> Option<MenuOutcome> {
        self.glass
            .with_delegate(|d| d.model.take_outcome())
            .flatten()
    }

    pub(crate) fn take_pref_changes(&self) -> (Option<Sound>, Option<RecordFormat>) {
        self.glass
            .with_delegate(|d| d.model.take_pref_changes())
            .unwrap_or((None, None))
    }

    pub(crate) fn sound_touched(&self) -> bool {
        self.glass
            .with_delegate(|d| d.model.sound_touched())
            .unwrap_or(false)
    }
}

fn map_dialog_cursor(cursor: DialogCursor) -> GlassCursor {
    match cursor {
        DialogCursor::Default => GlassCursor::Default,
        DialogCursor::Pointer => GlassCursor::Pointer,
    }
}

fn map_glass_to_dialog_event(event: GlassEvent, self_hwnd: isize) -> Option<DialogEvent> {
    match event {
        GlassEvent::CloseRequested => Some(DialogEvent::CloseRequested),
        GlassEvent::KeyDown { vk, .. } if vk == VK_ESCAPE.0 => Some(DialogEvent::Escape),
        GlassEvent::PointerMoved(x, y) => Some(DialogEvent::PointerMoved(x, y)),
        GlassEvent::PointerLeft => Some(DialogEvent::PointerLeft),
        GlassEvent::LeftDown(x, y) => Some(DialogEvent::LeftDown(x, y)),
        GlassEvent::LeftUp(_, _) | GlassEvent::CancelMode | GlassEvent::CaptureChanged => {
            Some(DialogEvent::LeftUp)
        }
        GlassEvent::DpiChanged(scale) => Some(DialogEvent::DpiChanged {
            scale,
            work: chrome::work_area_of_hwnd(self_hwnd),
        }),
        _ => None,
    }
}

fn primary_monitor_origin_and_scale() -> ((i32, i32), (i32, i32), Option<(i32, i32, i32, i32)>, f64) {
    let work = chrome::work_area_at((0, 0));
    let (origin, extent) = chrome::monitor_rect_at((0, 0))
        .map(|(o, (w, h))| (o, (w as i32, h as i32)))
        .unwrap_or(((0, 0), (1920, 1080)));
    let center = (origin.0 + extent.0 / 2, origin.1 + extent.1 / 2);
    let scale = chrome::scale_at(center);
    (origin, extent, work, scale)
}

struct ConvertImageDelegate {
    model: ConvertImageModel,
    actions: VecDeque<ConvertImageAction>,
    self_hwnd: isize,
}

impl GlassDelegate for ConvertImageDelegate {
    fn on_created(&mut self, hwnd: isize) {
        self.self_hwnd = hwnd;
    }

    fn on_event(&mut self, event: GlassEvent) -> GlassStep {
        let now = Instant::now();
        if matches!(event, GlassEvent::Timer(GLASS_TIMER) | GlassEvent::Tick) {
            let repaint = self.model.tick(now);
            return GlassStep {
                repaint,
                next_timer: self.model.next_frame_change(now),
                ..GlassStep::default()
            };
        }
        let Some(dev) = map_glass_to_dialog_event(event, self.self_hwnd) else {
            return GlassStep::default();
        };
        let step = self.model.handle_event(dev, now);
        let has_action = step.action.is_some();
        if let Some(action) = step.action {
            self.actions.push_back(action);
        }
        GlassStep {
            repaint: step.repaint,
            cursor: Some(map_dialog_cursor(step.cursor)),
            resize: step.resize.map(|(w, h)| (w, h, 0)),
            begin_drag: step.begin_drag,
            minimize: step.minimize,
            close: step.close,
            nudge: has_action || step.close,
            next_timer: step.next_timer,
        }
    }

    fn render(&mut self, buf: &mut [u32], width: u32, height: u32) {
        self.model.render_into(buf, width, height);
    }

    fn next_timer(&self, now: Instant) -> Option<Instant> {
        self.model.next_frame_change(now)
    }
}

/// D27 Win32 acrylic glass host for the Convert image dialog.
pub(crate) struct ConvertImageHost {
    glass: Rc<GlassHost<ConvertImageDelegate>>,
}

impl ConvertImageHost {
    pub(crate) fn open(
        allow_capture: bool,
        shell: Arc<NativeShell>,
        send: Sender,
    ) -> Result<Rc<ConvertImageHost>, String> {
        let (mon_origin, mon_extent, work, scale) = primary_monitor_origin_and_scale();
        let glass_on = backdrop::look::glass::translucency_available();
        let model = ConvertImageModel::new(scale, work, glass_on);
        let size = model.device_size();
        let origin = dialog_shell::centred(
            mon_origin,
            mon_extent,
            (size.0 as i32, size.1 as i32),
        );
        let glass = GlassHost::open(
            GlassSpec {
                class_name: w!("FlashrailConvertImageWindow"),
                title: w!("FlashRail: Convert image"),
                topmost: false,
                skip_taskbar: false,
                origin,
                size,
                allow_capture,
                exclude_from_capture: false,
                focus_on_open: true,
            },
            ConvertImageDelegate {
                model,
                actions: VecDeque::new(),
                self_hwnd: 0,
            },
            shell.clone(),
            send,
        )?;
        if !glass.is_gone() {
            shell.set_convert_image(glass.hwnd());
        }
        Ok(Rc::new(ConvertImageHost { glass }))
    }

    pub(crate) fn hwnd(&self) -> isize {
        self.glass.hwnd()
    }

    pub(crate) fn is_gone(&self) -> bool {
        self.glass.is_gone()
    }

    pub(crate) fn focus(&self) {
        if !self.is_gone() {
            // SAFETY: restores and focuses our own live dialog window on the UI thread.
            unsafe {
                let _ = ShowWindow(hwnd(self.hwnd()), SW_SHOW);
            }
            let _ = flashrail_core::summon::force_foreground(hwnd(self.hwnd()));
        }
    }

    pub(crate) fn close(&self) {
        self.glass.close();
    }

    pub(crate) fn take_actions(&self) -> Vec<ConvertImageAction> {
        self.glass
            .with_delegate(|d| d.actions.drain(..).collect())
            .unwrap_or_default()
    }

    pub(crate) fn set_picked(&self, picked: Option<Result<std::path::PathBuf, String>>) {
        let changed = self
            .glass
            .with_delegate(|d| d.model.set_picked(picked))
            .unwrap_or(false);
        if changed {
            self.glass.redraw();
        }
    }

    pub(crate) fn set_working(&self, now: Instant) {
        self.glass.with_delegate(|d| d.model.set_working(now));
        self.glass.redraw();
        self.glass.push(GlassEvent::Tick);
    }

    pub(crate) fn set_result(&self, done: Result<std::path::PathBuf, String>) {
        self.glass.with_delegate(|d| d.model.set_result(done));
        self.glass.redraw();
    }
}

struct ConvertVideoDelegate {
    model: ConvertVideoModel,
    actions: VecDeque<ConvertVideoAction>,
    self_hwnd: isize,
}

impl GlassDelegate for ConvertVideoDelegate {
    fn on_created(&mut self, hwnd: isize) {
        self.self_hwnd = hwnd;
    }

    fn on_event(&mut self, event: GlassEvent) -> GlassStep {
        let now = Instant::now();
        if matches!(event, GlassEvent::Timer(GLASS_TIMER) | GlassEvent::Tick) {
            let repaint = self.model.tick(now);
            return GlassStep {
                repaint,
                next_timer: self.model.next_frame_change(now),
                ..GlassStep::default()
            };
        }
        let Some(dev) = map_glass_to_dialog_event(event, self.self_hwnd) else {
            return GlassStep::default();
        };
        let step = self.model.handle_event(dev, now);
        let has_action = step.action.is_some();
        if let Some(action) = step.action {
            self.actions.push_back(action);
        }
        GlassStep {
            repaint: step.repaint,
            cursor: Some(map_dialog_cursor(step.cursor)),
            resize: step.resize.map(|(w, h)| (w, h, 0)),
            begin_drag: step.begin_drag,
            minimize: step.minimize,
            close: step.close,
            nudge: has_action || step.close,
            next_timer: step.next_timer,
        }
    }

    fn render(&mut self, buf: &mut [u32], width: u32, height: u32) {
        self.model.render_into(buf, width, height);
    }

    fn next_timer(&self, now: Instant) -> Option<Instant> {
        self.model.next_frame_change(now)
    }
}

/// D27 Win32 acrylic glass host for the Convert video dialog.
pub(crate) struct ConvertVideoHost {
    glass: Rc<GlassHost<ConvertVideoDelegate>>,
}

impl ConvertVideoHost {
    pub(crate) fn open(
        allow_capture: bool,
        shell: Arc<NativeShell>,
        send: Sender,
    ) -> Result<Rc<ConvertVideoHost>, String> {
        let (mon_origin, mon_extent, work, scale) = primary_monitor_origin_and_scale();
        let glass_on = backdrop::look::glass::translucency_available();
        let model = ConvertVideoModel::new(scale, work, glass_on);
        let size = model.device_size();
        let origin = dialog_shell::centred(
            mon_origin,
            mon_extent,
            (size.0 as i32, size.1 as i32),
        );
        let glass = GlassHost::open(
            GlassSpec {
                class_name: w!("FlashrailConvertVideoWindow"),
                title: w!("FlashRail: Convert video"),
                topmost: false,
                skip_taskbar: false,
                origin,
                size,
                allow_capture,
                exclude_from_capture: false,
                focus_on_open: true,
            },
            ConvertVideoDelegate {
                model,
                actions: VecDeque::new(),
                self_hwnd: 0,
            },
            shell.clone(),
            send,
        )?;
        if !glass.is_gone() {
            shell.set_convert_video(glass.hwnd());
        }
        Ok(Rc::new(ConvertVideoHost { glass }))
    }

    pub(crate) fn hwnd(&self) -> isize {
        self.glass.hwnd()
    }

    pub(crate) fn is_gone(&self) -> bool {
        self.glass.is_gone()
    }

    pub(crate) fn focus(&self) {
        if !self.is_gone() {
            // SAFETY: restores and focuses our own live dialog window on the UI thread.
            unsafe {
                let _ = ShowWindow(hwnd(self.hwnd()), SW_SHOW);
            }
            let _ = flashrail_core::summon::force_foreground(hwnd(self.hwnd()));
        }
    }

    pub(crate) fn close(&self) {
        self.glass.close();
    }

    pub(crate) fn take_actions(&self) -> Vec<ConvertVideoAction> {
        self.glass
            .with_delegate(|d| d.actions.drain(..).collect())
            .unwrap_or_default()
    }

    pub(crate) fn set_picked(&self, picked: Option<Result<std::path::PathBuf, String>>) {
        let changed = self
            .glass
            .with_delegate(|d| d.model.set_picked(picked))
            .unwrap_or(false);
        if changed {
            self.glass.redraw();
        }
    }

    pub(crate) fn set_working(&self, now: Instant) {
        self.glass.with_delegate(|d| d.model.set_working(now));
        self.glass.redraw();
        self.glass.push(GlassEvent::Tick);
    }

    pub(crate) fn set_result(&self, done: Result<std::path::PathBuf, String>) {
        self.glass.with_delegate(|d| d.model.set_result(done));
        self.glass.redraw();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn winit_styles_match_frameless_shadow_glass_plain_and_click_through() {
        let (s, ex) = winit_window_styles(AuxStyle::Glass {
            topmost: true,
            skip_taskbar: true,
        });
        assert_eq!(s, WS_POPUP | WS_CLIPSIBLINGS);
        assert!(!s.contains(WS_CAPTION));
        assert!(!s.contains(WS_SYSMENU));
        assert!(ex.contains(WS_EX_TOPMOST));
        assert!(ex.contains(WS_EX_TOOLWINDOW));
        assert!(!ex.contains(WS_EX_APPWINDOW));

        let (fs, fex) = winit_window_styles(AuxStyle::FramelessShadow {
            topmost: false,
            skip_taskbar: false,
        });
        assert_eq!(fs, WS_CAPTION | WS_BORDER | WS_CLIPSIBLINGS | WS_SYSMENU);
        assert!(fex.contains(WS_EX_WINDOWEDGE));
        assert!(!fex.contains(WS_EX_TOPMOST));
        assert!(fex.contains(WS_EX_APPWINDOW));
        assert!(AuxStyle::FramelessShadow {
            topmost: false,
            skip_taskbar: false,
        }
        .undecorated_shadow());

        let (ps, pex) = winit_window_styles(AuxStyle::PlainFloating {
            topmost: true,
            skip_taskbar: false,
        });
        assert_eq!(ps, WS_CAPTION | WS_BORDER | WS_CLIPSIBLINGS | WS_SYSMENU);
        assert!(pex.contains(WS_EX_WINDOWEDGE));
        assert!(pex.contains(WS_EX_TOPMOST));
        assert!(pex.contains(WS_EX_APPWINDOW));

        let (cs, cex) = winit_window_styles(AuxStyle::PopupClickThrough);
        assert_eq!(cs, WS_POPUP);
        assert!(cex.contains(WS_EX_LAYERED));
        assert!(cex.contains(WS_EX_TRANSPARENT));
        assert!(cex.contains(WS_EX_NOACTIVATE));
        assert!(cex.contains(WS_EX_TOPMOST));
        assert!(cex.contains(WS_EX_TOOLWINDOW));
    }

    #[test]
    fn nccalcsize_applies_winit_one_pixel_shadow_hack_only_for_undecorated_shadow() {
        let mut params = NCCALCSIZE_PARAMS {
            rgrc: [
                RECT {
                    left: 100,
                    top: 200,
                    right: 400,
                    bottom: 500,
                },
                RECT::default(),
                RECT::default(),
            ],
            lppos: std::ptr::null_mut(),
        };
        // SAFETY: `params` is a stack local valid for the call; null HWND skips `IsZoomed`.
        unsafe {
            assert_eq!(
                apply_nccalcsize(
                    HWND(std::ptr::null_mut()),
                    WPARAM(0),
                    LPARAM(&mut params as *mut _ as isize),
                    true,
                ),
                None
            );
            assert_eq!(
                apply_nccalcsize(
                    HWND(std::ptr::null_mut()),
                    WPARAM(1),
                    LPARAM(&mut params as *mut _ as isize),
                    false,
                ),
                Some(LRESULT(0))
            );
            assert_eq!((params.rgrc[0].top, params.rgrc[0].bottom), (200, 500));

            assert_eq!(
                apply_nccalcsize(
                    HWND(std::ptr::null_mut()),
                    WPARAM(1),
                    LPARAM(&mut params as *mut _ as isize),
                    true,
                ),
                Some(LRESULT(0))
            );
            assert_eq!((params.rgrc[0].top, params.rgrc[0].bottom), (201, 501));
        }
    }

    #[test]
    fn aux_timer_ms_clamps_to_valid_bounds() {
        let now = Instant::now();
        assert_eq!(timer_ms(now, now), 1);
        assert_eq!(timer_ms(now, now + Duration::from_millis(33)), 33);
        assert_eq!(timer_ms(now, now + Duration::from_secs(999)), 60_000);
    }

    #[test]
    fn exclude_window_skips_display_affinity_when_allow_capture_is_true() {
        assert!(exclude_window_from_capture(0, true));
        assert!(!exclude_window_from_capture(0, false));
    }

    #[test]
    fn click_ring_style_is_layered_click_through_and_no_activate() {
        assert_eq!(RING_STYLE.0 & WS_EX_TRANSPARENT.0, WS_EX_TRANSPARENT.0);
        assert_eq!(RING_STYLE.0 & WS_EX_LAYERED.0, WS_EX_LAYERED.0);
        assert_eq!(RING_STYLE.0 & WS_EX_NOACTIVATE.0, WS_EX_NOACTIVATE.0);
        assert_eq!(RING_STYLE.0 & WS_EX_TOOLWINDOW.0, WS_EX_TOOLWINDOW.0);
        assert_eq!(RING_STYLE.0 & WS_EX_TOPMOST.0, WS_EX_TOPMOST.0);
    }

    #[test]
    fn tray_vk_mapping_covers_navigation_and_activation_keys() {
        assert_eq!(map_tray_vk(VK_ESCAPE.0), TrayKey::Escape);
        assert_eq!(map_tray_vk(VK_TAB.0), TrayKey::Tab);
        assert_eq!(map_tray_vk(VK_DOWN.0), TrayKey::ArrowDown);
        assert_eq!(map_tray_vk(VK_UP.0), TrayKey::ArrowUp);
        assert_eq!(map_tray_vk(VK_LEFT.0), TrayKey::ArrowLeft);
        assert_eq!(map_tray_vk(VK_RIGHT.0), TrayKey::ArrowRight);
        assert_eq!(map_tray_vk(VK_RETURN.0), TrayKey::Enter);
        assert_eq!(map_tray_vk(VK_SPACE.0), TrayKey::Space);
        assert_eq!(map_tray_vk(0x41), TrayKey::Other);
    }

    #[test]
    fn glass_events_carry_all_fields_needed_by_tray_and_convert_dialogs() {
        let events = [
            GlassEvent::KeyDown {
                vk: 0x1B,
                shift: true,
                ctrl: true,
                alt: false,
            },
            GlassEvent::KeyUp {
                vk: 0x1B,
                shift: false,
                ctrl: false,
                alt: true,
            },
            GlassEvent::Char('a'),
            GlassEvent::LeftDown(10, 20),
            GlassEvent::LeftUp(11, 21),
            GlassEvent::RightDown(12, 22),
            GlassEvent::RightUp(13, 23),
            GlassEvent::Wheel(120),
        ];
        let mut saw = 0usize;
        for ev in events {
            match ev {
                GlassEvent::KeyDown { vk, shift, ctrl, alt } if vk == 0x1B && shift && ctrl && !alt => saw += 1,
                GlassEvent::KeyUp { vk, shift, ctrl, alt } if vk == 0x1B && !shift && !ctrl && alt => saw += 1,
                GlassEvent::Char('a') => saw += 1,
                GlassEvent::LeftDown(10, 20) => saw += 1,
                GlassEvent::LeftUp(11, 21) => saw += 1,
                GlassEvent::RightDown(12, 22) => saw += 1,
                GlassEvent::RightUp(13, 23) => saw += 1,
                GlassEvent::Wheel(120) => saw += 1,
                _ => panic!("unexpected glass event: {ev:?}"),
            }
        }
        assert_eq!(saw, 8);
    }

    #[test]
    fn glass_host_window_has_no_native_caption_bar_and_preserves_full_client_height() {
        use crate::shell::NativeShell;

        let (send, _rx) = crate::shell::queue();
        let shell = Arc::new(NativeShell::new(send.clone()));
        let state = MenuState {
            capture_key: Some("Print Screen".into()),
            full_key: Some("Ctrl + Shift + S".into()),
            record_key: Some("Ctrl + Shift + R".into()),
            record: crate::ui::tray_menu::RecordRow::Idle,
            capture_counting: false,
            saving: false,
            sound: Sound::Both,
            last_region: true,
            format: RecordFormat::Mp4,
            update: None,
            update_dot: false,
            finishing: None,
            attention: Vec::new(),
            held_line: None,
            asking: None,
        };
        let (work, monitor) = screen_areas_at((200, 900));
        let scale = chrome::scale_at((200, 900));
        let glass_on = backdrop::look::glass::translucency_available();
        let (model, origin, size) =
            TrayMenuModel::new((200, 900), work, monitor, scale, state, None, glass_on, 0);
        let host = GlassHost::open(
            GlassSpec {
                class_name: w!("FlashrailTrayGlassWindow"),
                title: w!("FlashRail Tray"),
                topmost: true,
                skip_taskbar: true,
                origin,
                size,
                allow_capture: true,
                exclude_from_capture: false,
                focus_on_open: false,
            },
            TrayDelegate { model },
            shell,
            send,
        )
        .expect("GlassHost::open should succeed");
        let w = hwnd(host.hwnd());
        let mut client = RECT::default();
        let mut outer = RECT::default();
        let mut client_origin = POINT { x: 0, y: 0 };
        // SAFETY: read-only geometry queries on our live window on this thread.
        unsafe {
            assert!(GetClientRect(w, &mut client).is_ok());
            assert!(GetWindowRect(w, &mut outer).is_ok());
            assert!(ClientToScreen(w, &mut client_origin).as_bool());
        }
        let got_client = (
            (client.right - client.left) as u32,
            (client.bottom - client.top) as u32,
        );
        let got_outer = (
            (outer.right - outer.left) as u32,
            (outer.bottom - outer.top) as u32,
        );
        host.close();
        assert_eq!(
            got_client, size,
            "glass tray client rect must match planned physical size (no native title bar or borders clipping Quit)"
        );
        assert_eq!(got_outer, size, "glass tray outer rect must match planned physical size");
        assert_eq!(
            client_origin.x - outer.left,
            0,
            "glass tray must have zero native left border"
        );
        assert_eq!(
            client_origin.y - outer.top,
            0,
            "glass tray must have zero native title bar above client area"
        );
    }
}
