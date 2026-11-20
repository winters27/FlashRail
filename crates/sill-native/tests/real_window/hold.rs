//! The person's keyboard and mouse, held while the real-window cases run, and the crash dumps a
//! case's child leaves.
//!
//! A real-window case summons the launcher, which takes the keyboard from whoever has it, and
//! posts keys into it; a key or a click from the person in the middle of one lands in the case
//! and fails it, or worse, in the person's own window. So while the cases run a low-level
//! keyboard and mouse hook on a thread of its own swallows the person's input (never input a
//! program injects, which is how the cases themselves type: `SendInput`'s and the F24 the
//! foreground grant presses), and a banner at the foot of the primary screen says so. Esc pressed
//! three times within two seconds gives the keyboard and mouse back at once and fails the run.
//!
//! The hooks belong to the hold's thread: they go when the hold is dropped, when the run panics
//! (the drop runs as the panic leaves `main`) and when the process is killed (Windows removes a
//! dead thread's hooks). A hook whose thread stops answering is skipped by Windows after its
//! timeout, so a hung run never keeps the input.
//!
//! Crash dumps: Windows Error Reporting writes a full dump of a crashed program when
//! `HKCU\Software\Microsoft\Windows\Windows Error Reporting\LocalDumps\<exe>` names a folder.
//! The suite sets that key for its own executable (every case's child is the same executable)
//! when the person has none, notes it in a marker outside `target`, and removes it when the run
//! ends; `--layouts-restore`, which `native-real` runs before and after the suite, removes a key a
//! killed run left. A fail-fast stop (0xc0000409) then leaves a dump that names its frame.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect, SetBkMode,
    SetTextColor, DT_CENTER, DT_SINGLELINE, DT_VCENTER, PAINTSTRUCT, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyW, RegOpenKeyExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_DWORD, REG_EXPAND_SZ, REG_OPTION_NON_VOLATILE,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GetClientRect, GetMessageW, PostThreadMessageW, RegisterClassW, SetLayeredWindowAttributes,
    SetWindowsHookExW, ShowWindow, SystemParametersInfoW, UnhookWindowsHookEx, HC_ACTION, HHOOK,
    KBDLLHOOKSTRUCT, LLKHF_INJECTED, LLMHF_INJECTED, LWA_ALPHA, MSG, MSLLHOOKSTRUCT,
    SPI_GETWORKAREA, SW_SHOWNOACTIVATE, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WH_KEYBOARD_LL,
    WH_MOUSE_LL, WM_APP, WM_KEYDOWN, WM_PAINT, WM_QUIT, WM_SYSKEYDOWN, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

/// Set once the person pressed Esc three times: the input is theirs again and the run fails.
static GIVEN_BACK: AtomicBool = AtomicBool::new(false);
/// The hold's thread, which the hooks post their release to.
static THREAD: AtomicU32 = AtomicU32::new(0);
/// The person's Esc presses: how many in the current run of them, and the tick of the first.
static ESCAPES: AtomicUsize = AtomicUsize::new(0);
static FIRST_ESCAPE: AtomicU32 = AtomicU32::new(0);
/// How many of the person's inputs were swallowed.
static SWALLOWED: AtomicUsize = AtomicUsize::new(0);

const RELEASE: u32 = WM_APP + 1;
const WORDS: PCWSTR = w!(
    "Sill's real-window tests are running: your keyboard and mouse are held. Press Esc three \
     times to take them back (the run then stops and fails)."
);

/// Whether the person took the keyboard and mouse back.
pub fn given_back() -> bool {
    GIVEN_BACK.load(Ordering::SeqCst)
}

/// Fails the run when the person took the keyboard and mouse back.
pub fn check() {
    if given_back() {
        panic!(
            "the person pressed Esc three times: the keyboard and mouse were given back, and the \
             run stops"
        );
    }
}

/// The hold, for as long as it lives.
pub struct Hold {
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Hold {
    fn drop(&mut self) {
        let thread = THREAD.load(Ordering::SeqCst);
        if thread != 0 {
            // SAFETY: a message to the hold's own thread, which quits its loop on it.
            let _ = unsafe { PostThreadMessageW(thread, WM_QUIT, WPARAM(0), LPARAM(0)) };
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        println!(
            "hold: the keyboard and mouse are the person's again ({} of their inputs swallowed)",
            SWALLOWED.load(Ordering::SeqCst)
        );
    }
}

/// Holds the person's keyboard and mouse and shows the banner; answers once both are in place.
pub fn take() -> Hold {
    let (ready, started) = std::sync::mpsc::channel();
    let thread = std::thread::Builder::new()
        .name("sill-real-window-hold".to_string())
        .spawn(move || run(ready))
        .expect("the hold's thread starts");
    started
        .recv()
        .expect("the hold's thread answers")
        .unwrap_or_else(|why| panic!("the keyboard and mouse could not be held: {why}"));
    println!("hold: the keyboard and mouse are held; Esc three times gives them back");
    Hold {
        thread: Some(thread),
    }
}

fn run(ready: std::sync::mpsc::Sender<Result<(), String>>) {
    // SAFETY: plain Win32 calls on this thread with values this frame owns; the hooks and the
    // banner are removed before the thread ends.
    unsafe {
        THREAD.store(GetCurrentThreadId(), Ordering::SeqCst);
        let instance = match GetModuleHandleW(None) {
            Ok(instance) => instance,
            Err(why) => {
                let _ = ready.send(Err(format!("no module handle: {why}")));
                return;
            }
        };
        let keyboard = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keys), Some(instance.into()), 0);
        let mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(pointer), Some(instance.into()), 0);
        let (keyboard, mouse) = match (keyboard, mouse) {
            (Ok(keyboard), Ok(mouse)) => (keyboard, mouse),
            (keyboard, mouse) => {
                let why = format!("{:?} {:?}", keyboard.as_ref().err(), mouse.as_ref().err());
                for hook in [keyboard.ok(), mouse.ok()].into_iter().flatten() {
                    let _ = UnhookWindowsHookEx(hook);
                }
                let _ = ready.send(Err(why));
                return;
            }
        };
        let banner = banner(instance.into());
        let _ = ready.send(Ok(()));
        let mut hooks: Option<(HHOOK, HHOOK)> = Some((keyboard, mouse));
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.message == RELEASE {
                if let Some((keyboard, mouse)) = hooks.take() {
                    let _ = UnhookWindowsHookEx(keyboard);
                    let _ = UnhookWindowsHookEx(mouse);
                }
                if let Some(banner) = banner {
                    let _ = DestroyWindow(banner);
                }
                println!("hold: Esc pressed three times: the keyboard and mouse are given back");
                continue;
            }
            DispatchMessageW(&msg);
        }
        if let Some((keyboard, mouse)) = hooks.take() {
            let _ = UnhookWindowsHookEx(keyboard);
            let _ = UnhookWindowsHookEx(mouse);
        }
        if let Some(banner) = banner {
            if !given_back() {
                let _ = DestroyWindow(banner);
            }
        }
    }
}

/// The person's key, swallowed; three Esc presses within two seconds release the hold.
unsafe extern "system" fn keys(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && !given_back() {
        // SAFETY: for WH_KEYBOARD_LL, lParam points at the key's KBDLLHOOKSTRUCT.
        let key = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        if key.flags.0 & LLKHF_INJECTED.0 == 0 {
            let down = wparam.0 as u32 == WM_KEYDOWN || wparam.0 as u32 == WM_SYSKEYDOWN;
            if down && key.vkCode == u32::from(VK_ESCAPE.0) {
                escape(key.time);
            }
            SWALLOWED.fetch_add(1, Ordering::SeqCst);
            return LRESULT(1);
        }
    }
    // SAFETY: passes the hook on, as every hook must.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// The person's mouse, swallowed.
unsafe extern "system" fn pointer(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && !given_back() {
        // SAFETY: for WH_MOUSE_LL, lParam points at the event's MSLLHOOKSTRUCT.
        let event = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        if event.flags & LLMHF_INJECTED == 0 {
            SWALLOWED.fetch_add(1, Ordering::SeqCst);
            return LRESULT(1);
        }
    }
    // SAFETY: passes the hook on.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// The person's Esc presses after one more at `at` (the key's own tick): how many in the
/// current run of them and the tick of its first, and whether that gives the input back. Three
/// within two seconds do.
pub fn counted(count: usize, first: u32, at: u32) -> (usize, u32, bool) {
    let (count, first) = if count == 0 || at.wrapping_sub(first) > 2_000 {
        (1, at)
    } else {
        (count + 1, first)
    };
    (count, first, count >= 3)
}

/// The release's own rule, checked on every run before any case, so a hold that could never be
/// given back cannot take anybody's keyboard.
pub fn release_holds() {
    assert_eq!(counted(0, 0, 1_000), (1, 1_000, false), "a first Esc");
    assert_eq!(counted(1, 1_000, 1_500), (2, 1_000, false), "a second");
    assert_eq!(
        counted(2, 1_000, 2_900),
        (3, 1_000, true),
        "a third within two seconds gives the input back"
    );
    assert_eq!(
        counted(2, 1_000, 3_100),
        (1, 3_100, false),
        "a third after two seconds starts again"
    );
    assert_eq!(
        counted(2, u32::MAX - 100, 400),
        (3, u32::MAX - 100, true),
        "across the tick's wrap"
    );
}

fn escape(at: u32) {
    let (count, first, release) = counted(
        ESCAPES.load(Ordering::SeqCst),
        FIRST_ESCAPE.load(Ordering::SeqCst),
        at,
    );
    ESCAPES.store(count, Ordering::SeqCst);
    FIRST_ESCAPE.store(first, Ordering::SeqCst);
    if release {
        GIVEN_BACK.store(true, Ordering::SeqCst);
        // SAFETY: a message to the hold's own thread, which lets the hooks go on it.
        let _ = unsafe {
            PostThreadMessageW(THREAD.load(Ordering::SeqCst), RELEASE, WPARAM(0), LPARAM(0))
        };
    }
}

/// The banner: a strip at the foot of the primary screen's work area, over everything, that
/// never takes the foreground and lets every press through to what is under it.
unsafe fn banner(instance: windows::Win32::Foundation::HINSTANCE) -> Option<HWND> {
    unsafe extern "system" fn procedure(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if message == WM_PAINT {
            // SAFETY: the window's own paint, begun and ended here.
            unsafe {
                let mut paint = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut paint);
                let mut client = RECT::default();
                let _ = GetClientRect(hwnd, &mut client);
                let brush = CreateSolidBrush(COLORREF(0x0020_1c1a));
                FillRect(dc, &client, brush);
                let _ = DeleteObject(brush.into());
                SetBkMode(dc, TRANSPARENT);
                SetTextColor(dc, COLORREF(0x00f0_f0f0));
                let mut words: Vec<u16> = WORDS.as_wide().to_vec();
                DrawTextW(
                    dc,
                    &mut words,
                    &mut client,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                );
                let _ = EndPaint(hwnd, &paint);
            }
            return LRESULT(0);
        }
        // SAFETY: the arguments Windows handed in, unchanged.
        unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
    }
    // SAFETY: plain Win32 calls with values this frame owns.
    unsafe {
        let class = w!("SillRealWindowHold");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(procedure),
            hInstance: instance,
            lpszClassName: class,
            ..Default::default()
        });
        let mut area = RECT::default();
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&mut area as *mut RECT).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        let (width, height) = (900, 32);
        let left = area.left + ((area.right - area.left) - width) / 2;
        let top = area.bottom - height - 8;
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED,
            class,
            w!("Sill real-window tests"),
            WS_POPUP,
            left,
            top,
            width,
            height,
            None,
            None,
            Some(instance),
            None,
        )
        .ok()?;
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 235, LWA_ALPHA);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        Some(hwnd)
    }
}

/// Where a killed run's note of the dump key it set is kept: outside `target`, so `cargo clean`
/// cannot drop it while the key stays.
fn dumps_marker() -> std::path::PathBuf {
    let local = std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA");
    std::path::PathBuf::from(local)
        .join("sill-tests")
        .join("local-dumps.txt")
}

/// Where the crash dumps go.
pub fn dumps_folder() -> std::path::PathBuf {
    // A plain absolute path: Windows Error Reporting writes nothing to one with `..` in it.
    let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(std::path::Path::parent)
        .expect("the repository");
    crates
        .join("target")
        .join("tmp")
        .join("native-real")
        .join("dumps")
}

const LOCAL_DUMPS: &str = r"Software\Microsoft\Windows\Windows Error Reporting\LocalDumps";

fn key_exists(path: &str) -> bool {
    let mut key = HKEY::default();
    // SAFETY: a read-only open of the user's own key, closed at once.
    unsafe {
        let opened = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            &HSTRING::from(path),
            Some(0),
            KEY_READ,
            &mut key,
        );
        if opened.is_ok() {
            let _ = RegCloseKey(key);
        }
        opened.is_ok()
    }
}

/// Crash dumps for this executable, set for the run: answers whether this run set the key (the
/// person's own key, when there is one, is left as it is).
pub fn arm_dumps() -> bool {
    let exe = std::env::current_exe().expect("this executable");
    let name = exe
        .file_name()
        .and_then(|name| name.to_str())
        .expect("this executable's name")
        .to_string();
    let path = format!(r"{LOCAL_DUMPS}\{name}");
    if key_exists(&path) {
        println!("dumps: {path} is already set, and is left as it is");
        return false;
    }
    let folder = dumps_folder();
    std::fs::create_dir_all(&folder).expect("the dumps folder");
    let marker = dumps_marker();
    if let Some(parent) = marker.parent() {
        std::fs::create_dir_all(parent).expect("the marker's folder");
    }
    let mut noted = std::fs::read_to_string(&marker).unwrap_or_default();
    noted.push_str(&format!("{path}\n"));
    std::fs::write(&marker, noted).expect("the dump key's note is written");
    let mut key = HKEY::default();
    let folder_text: Vec<u16> = folder
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: a key of the user's own, created, written with values this frame owns, and closed.
    unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            &HSTRING::from(path.as_str()),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut key,
            None,
        )
        .ok()
        .expect("the dump key is created");
        let bytes =
            std::slice::from_raw_parts(folder_text.as_ptr().cast::<u8>(), folder_text.len() * 2);
        let _ = RegSetValueExW(key, w!("DumpFolder"), None, REG_EXPAND_SZ, Some(bytes));
        let _ = RegSetValueExW(
            key,
            w!("DumpType"),
            None,
            REG_DWORD,
            Some(&2u32.to_le_bytes()),
        );
        let _ = RegSetValueExW(
            key,
            w!("DumpCount"),
            None,
            REG_DWORD,
            Some(&5u32.to_le_bytes()),
        );
        let _ = RegCloseKey(key);
    }
    println!(
        "dumps: a crash of this executable leaves a full dump in {}",
        folder.display()
    );
    true
}

/// Removes every dump key the marker notes, and the marker; answers each key removed.
pub fn disarm_dumps() -> Vec<String> {
    let marker = dumps_marker();
    let Ok(noted) = std::fs::read_to_string(&marker) else {
        return Vec::new();
    };
    let mut removed = Vec::new();
    for path in noted.lines().map(str::trim).filter(|line| !line.is_empty()) {
        // SAFETY: deletes a key with no subkeys that this suite created.
        if unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, &HSTRING::from(path)) }.is_ok() {
            removed.push(path.to_string());
        }
    }
    let _ = std::fs::remove_file(&marker);
    removed
}
