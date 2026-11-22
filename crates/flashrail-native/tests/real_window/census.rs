//! The windows this process owns, each by its class and its thread's name: a USER object count
//! that moved names its object here when the object is a window (a tooltip, a text service's
//! window, an input method's, a message-only window), and says it is some other kind when no
//! window came or went.

use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, FindWindowExW, GetClassNameW, GetWindowThreadProcessId,
    HWND_MESSAGE,
};

fn class_of(window: HWND) -> String {
    let mut name = [0u16; 256];
    // SAFETY: a buffer of its own length.
    let length = unsafe { GetClassNameW(window, &mut name) };
    String::from_utf16_lossy(&name[..length.max(0) as usize])
}

/// Every window of this process, top-level, child and message-only, as `class (thread)`,
/// sorted.
pub fn windows() -> Vec<String> {
    let mut found: Vec<HWND> = Vec::new();
    unsafe extern "system" fn each(window: HWND, list: LPARAM) -> BOOL {
        // SAFETY: the list is the Vec the caller passed, alive for the enumeration.
        unsafe { (*(list.0 as *mut Vec<HWND>)).push(window) };
        BOOL(1)
    }
    // SAFETY: the callback only pushes into the list, which outlives the calls.
    unsafe {
        let list = LPARAM(&mut found as *mut Vec<HWND> as isize);
        let _ = EnumWindows(Some(each), list);
        let tops = found.clone();
        for top in tops {
            let _ = EnumChildWindows(Some(top), Some(each), list);
        }
        let mut after: Option<HWND> = None;
        while let Ok(message) = FindWindowExW(Some(HWND_MESSAGE), after, None, None) {
            if message.is_invalid() {
                break;
            }
            found.push(message);
            after = Some(message);
        }
    }
    // SAFETY: a process id, no handle.
    let ours = unsafe { GetCurrentProcessId() };
    let names: std::collections::BTreeMap<u32, String> = crate::handles::threads()
        .into_iter()
        .map(|(tid, name, _)| (tid, name))
        .collect();
    let mut out: Vec<String> = found
        .into_iter()
        .filter_map(|window| {
            let mut pid = 0u32;
            // SAFETY: handle-taking calls on a window just listed.
            let tid = unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
            (pid == ours).then(|| {
                let thread = names.get(&tid).cloned().unwrap_or_default();
                format!(
                    "{} ({})",
                    class_of(window),
                    if thread.is_empty() {
                        format!("thread {tid}")
                    } else {
                        thread
                    }
                )
            })
        })
        .collect();
    out.sort();
    out
}
