//! Enumerating visible, non-cloaked top-level desktop windows with DWM extended
//! frame bounds for capture picker hover highlighting and window-click selection.

use crate::privacy::Allowed;

/// One visible top-level window on screen in Z-order (frontmost first).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnScreenWindow {
    /// Visible frame `(x, y, width, height)` in virtual-screen device pixels (`DWMWA_EXTENDED_FRAME_BOUNDS`).
    pub rect: (i32, i32, i32, i32),
    pub title: String,
    pub pid: u32,
    pub app: String,
    pub hwnd: isize,
}

/// Lists all candidate desktop windows (frontmost first), omitting Flashrail's own
/// windows, minimized/hidden/cloaked windows, transparent click-through overlays,
/// and `Progman`/`WorkerW` desktop hosts. Requires `&Allowed` proof.
#[cfg(windows)]
pub fn on_screen_windows(_allowed: &Allowed) -> Vec<OnScreenWindow> {
    let mut windows = imp::list();
    let mut names: std::collections::HashMap<u32, String> = std::collections::HashMap::new();
    for w in &mut windows {
        w.app = names
            .entry(w.pid)
            .or_insert_with(|| imp::app_name(w.pid))
            .clone();
    }
    windows
}

#[cfg(not(windows))]
pub fn on_screen_windows(_allowed: &Allowed) -> Vec<OnScreenWindow> {
    Vec::new()
}

/// Formats an executable path into a capitalized human app name, returning empty
/// for UWP `ApplicationFrameHost.exe` hosts where the window title identifies the app.
pub fn format_app_stem(path: &str) -> String {
    let stem = std::path::Path::new(path)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    if stem.eq_ignore_ascii_case("ApplicationFrameHost") {
        return String::new();
    }
    let mut c = stem.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// Filters out windows owned by `own_pid` so overlays never highlight or shoot themselves.
pub fn exclude_own_windows(windows: Vec<OnScreenWindow>, own_pid: u32) -> Vec<OnScreenWindow> {
    windows.into_iter().filter(|w| w.pid != own_pid).collect()
}

#[cfg(windows)]
mod imp {
    use super::{format_app_stem, OnScreenWindow};
    use windows::core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM, RECT};
    use windows::Win32::Graphics::Dwm::{
        DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
    };
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetWindowLongW, GetWindowRect, GetWindowTextW,
        GetWindowThreadProcessId, IsIconic, IsWindowVisible, GWL_EXSTYLE, WS_EX_TRANSPARENT,
    };

    struct Walk {
        own_pid: u32,
        found: Vec<OnScreenWindow>,
    }

    pub fn list() -> Vec<OnScreenWindow> {
        // SAFETY: `GetCurrentProcessId` always returns a valid PID and `walk` outlives `EnumWindows`.
        let mut walk = Walk {
            own_pid: unsafe { GetCurrentProcessId() },
            found: Vec::new(),
        };
        unsafe {
            let _ = EnumWindows(Some(visit), LPARAM(std::ptr::from_mut(&mut walk) as isize));
        }
        walk.found
    }

    unsafe extern "system" fn visit(hwnd: HWND, lp: LPARAM) -> BOOL {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let walk = &mut *(lp.0 as *mut Walk);
            if let Some(w) = describe(hwnd, walk.own_pid) {
                walk.found.push(w);
            }
            BOOL::from(true)
        }))
        .unwrap_or(BOOL::from(false))
    }

    unsafe fn describe(hwnd: HWND, own_pid: u32) -> Option<OnScreenWindow> {
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == own_pid {
            return None;
        }
        if GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TRANSPARENT.0 != 0 {
            return None;
        }
        let mut cloaked = 0u32;
        let got = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            std::ptr::from_mut(&mut cloaked).cast(),
            std::mem::size_of::<u32>() as u32,
        );
        if got.is_ok() && cloaked != 0 {
            return None;
        }
        let mut class = [0u16; 64];
        let n = GetClassNameW(hwnd, &mut class).max(0) as usize;
        let class = String::from_utf16_lossy(&class[..n]);
        if class == "Progman" || class == "WorkerW" {
            return None;
        }
        let rect = frame_bounds(hwnd)?;
        let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
        if w < 8 || h < 8 {
            return None;
        }
        let mut title = [0u16; 256];
        let n = GetWindowTextW(hwnd, &mut title).max(0) as usize;
        Some(OnScreenWindow {
            rect: (rect.left, rect.top, w, h),
            title: String::from_utf16_lossy(&title[..n]),
            pid,
            app: String::new(),
            hwnd: hwnd.0 as isize,
        })
    }

    pub fn app_name(pid: u32) -> String {
        use windows::core::PWSTR;
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::{
            OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
            PROCESS_QUERY_LIMITED_INFORMATION,
        };
        if pid == 0 {
            return String::new();
        }
        // SAFETY: queried process handle is closed immediately after `QueryFullProcessImageNameW`.
        let path = unsafe {
            let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
                return String::new();
            };
            let mut buf = [0u16; 512];
            let mut len = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(
                h,
                PROCESS_NAME_WIN32,
                PWSTR(buf.as_mut_ptr()),
                &mut len,
            )
            .is_ok();
            let _ = CloseHandle(h);
            if !ok {
                return String::new();
            }
            String::from_utf16_lossy(&buf[..len as usize])
        };
        format_app_stem(&path)
    }

    unsafe fn frame_bounds(hwnd: HWND) -> Option<RECT> {
        let mut r = RECT::default();
        let dwm = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            std::ptr::from_mut(&mut r).cast(),
            std::mem::size_of::<RECT>() as u32,
        );
        if dwm.is_ok() && r.right > r.left && r.bottom > r.top {
            return Some(r);
        }
        GetWindowRect(hwnd, &mut r).ok()?;
        Some(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn application_frame_host_formats_empty_and_normal_apps_capitalize() {
        assert_eq!(
            format_app_stem(r"C:\Windows\System32\ApplicationFrameHost.exe"),
            ""
        );
        assert_eq!(
            format_app_stem(r"C:\Program Files\Google\Chrome\Application\chrome.exe"),
            "Chrome"
        );
        assert_eq!(format_app_stem(""), "");
    }

    #[test]
    fn own_pid_is_excluded_from_picker_candidates() {
        let me = std::process::id();
        let kept = exclude_own_windows(
            vec![
                OnScreenWindow {
                    rect: (0, 0, 100, 100),
                    title: "Overlay".into(),
                    pid: me,
                    app: "Flashrail".into(),
                    hwnd: 1,
                },
                OnScreenWindow {
                    rect: (10, 10, 800, 600),
                    title: "Editor".into(),
                    pid: me + 1,
                    app: "Code".into(),
                    hwnd: 2,
                },
            ],
            me,
        );
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].app, "Code");
    }

    #[test]
    fn live_windows_enum_omits_own_process_when_allowed() {
        let allowed = crate::privacy::allowed_regardless();
        let me = std::process::id();
        let list = on_screen_windows(&allowed);
        assert!(list.iter().all(|w| w.pid != me));
        assert!(list.iter().all(|w| w.rect.2 >= 8 && w.rect.3 >= 8));
    }
}
