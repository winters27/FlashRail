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

/// The census finds each kind of window this process can own, by its class: a top-level window
/// (hidden), a child of it, and a message-only window, each of a class made for the check; and
/// finds none of them once they are destroyed. A census that lists nothing would otherwise say
/// "no window came or went" of every reading (L1FIX7 M15).
pub fn self_check() {
    use windows::core::w;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, WINDOW_EX_STYLE,
        WNDCLASSW, WS_CHILD, WS_OVERLAPPEDWINDOW,
    };
    unsafe extern "system" fn procedure(
        hwnd: HWND,
        message: u32,
        wparam: windows::Win32::Foundation::WPARAM,
        lparam: LPARAM,
    ) -> windows::Win32::Foundation::LRESULT {
        // SAFETY: the arguments Windows handed in, unchanged.
        unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
    }
    let classes = [
        w!("FlashrailCensusCheckTop"),
        w!("FlashrailCensusCheckChild"),
        w!("FlashrailCensusCheckMessage"),
    ];
    // SAFETY: plain Win32 calls with values this frame owns; every window made is destroyed
    // below, the child with its parent.
    let (top, message) = unsafe {
        let instance = GetModuleHandleW(None).expect("the module");
        for class in classes {
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(procedure),
                hInstance: instance.into(),
                lpszClassName: class,
                ..Default::default()
            });
        }
        let make = |class, style, parent: Option<HWND>| {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                w!("census check"),
                style,
                0,
                0,
                10,
                10,
                parent,
                None,
                Some(instance.into()),
                None,
            )
            .expect("a window for the census check")
        };
        let top = make(classes[0], WS_OVERLAPPEDWINDOW, None);
        make(classes[1], WS_CHILD, Some(top));
        let message = make(classes[2], WS_OVERLAPPEDWINDOW, Some(HWND_MESSAGE));
        (top, message)
    };
    let names = [
        "FlashrailCensusCheckTop (",
        "FlashrailCensusCheckChild (",
        "FlashrailCensusCheckMessage (",
    ];
    let listed = windows();
    let missed: Vec<&str> = names
        .iter()
        .copied()
        .filter(|name| !listed.iter().any(|one| one.starts_with(name)))
        .collect();
    // SAFETY: the windows made above.
    unsafe {
        let _ = DestroyWindow(message);
        let _ = DestroyWindow(top);
    }
    assert!(missed.is_empty(), "the window census missed {missed:?} in {listed:?}");
    let after = windows();
    assert!(
        !after.iter().any(|one| names.iter().any(|name| one.starts_with(name))),
        "the window census still lists a destroyed window: {after:?}"
    );
}
