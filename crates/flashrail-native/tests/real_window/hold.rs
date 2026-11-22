//! The person's keyboard and mouse, held while the real-window cases run.
//!
//! A real-window case summons the launcher, which takes the keyboard from whoever has it, and
//! posts keys into it; a key or a click from the person in the middle of one lands in the case
//! and fails it, or worse, in the person's own window. So while the cases run a low-level
//! keyboard and mouse hook on a thread of its own swallows the person's input (never input a
//! program injects, which is how the cases themselves type: `SendInput`'s and the F24 the
//! foreground grant presses), and a banner at the top of the primary screen says so. Esc pressed
//! three times within two seconds gives the keyboard and mouse back at once and fails the run.
//!
//! The banner is kept out of every capture of the screen (`WDA_EXCLUDEFROMCAPTURE`), so no shot
//! or pixel reading of the launcher can see it; a banner that cannot be shown, or kept out of
//! captures, takes no input at all.
//!
//! The hooks belong to the hold's thread: they go when the hold is dropped, when the run panics
//! (the drop runs as the panic leaves `main`) and when the process is killed (Windows removes a
//! dead thread's hooks). Windows also removes a low-level hook, silently, whose procedure takes
//! longer than its timeout to answer; so before each case an injected, marked mouse input checks
//! that the mouse hook still sees input, and the hooks are set again when it does not.

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontIndirectW, CreateSolidBrush,
    DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect, GetDC, GetDIBits, ReleaseDC,
    SelectObject, SetBkMode, SetTextColor, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
    DRAW_TEXT_FORMAT, DT_CALCRECT, DT_CENTER, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK,
    HDC, HFONT, PAINTSTRUCT, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_MOVE, MOUSEINPUT, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GetClientRect, GetMessageW, PostThreadMessageW, RegisterClassW, SetLayeredWindowAttributes,
    SetWindowDisplayAffinity, SetWindowsHookExW, ShowWindow, SystemParametersInfoW,
    UnhookWindowsHookEx, HC_ACTION, HHOOK, KBDLLHOOKSTRUCT, LLKHF_INJECTED, LLMHF_INJECTED,
    LWA_ALPHA, MSG, MSLLHOOKSTRUCT, NONCLIENTMETRICSW, SPI_GETNONCLIENTMETRICS, SPI_GETWORKAREA,
    SW_HIDE, SW_SHOWNOACTIVATE, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WDA_EXCLUDEFROMCAPTURE,
    WH_KEYBOARD_LL, WH_MOUSE_LL, WM_APP, WM_KEYDOWN, WM_PAINT, WM_QUIT, WM_SYSKEYDOWN, WNDCLASSW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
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
/// The banner's window, its font and how its words are laid out.
static BANNER: AtomicIsize = AtomicIsize::new(0);
static FONT: AtomicIsize = AtomicIsize::new(0);
static LAYOUT: AtomicU32 = AtomicU32::new(0);
/// Set by the mouse hook when it sees the hold's own marked input.
static MARK_SEEN: AtomicBool = AtomicBool::new(false);
/// Set by the hold's thread once it set the hooks again.
static SET_AGAIN: AtomicBool = AtomicBool::new(false);

const RELEASE: u32 = WM_APP + 1;
/// Sets the hooks again.
const SET_HOOKS: u32 = WM_APP + 2;
/// Lets the hooks go without a word, as Windows does on a timeout (the hold's own check only).
const DROP_HOOKS: u32 = WM_APP + 3;
/// The marked input the mouse hook answers for (`dwExtraInfo`).
const MARK: usize = 0x5111_4f1d;
/// Room around the banner's words.
const PAD_X: i32 = 24;
const PAD_Y: i32 = 12;
const WORDS: PCWSTR = w!(
    "Flashrail's real-window tests are running: your keyboard and mouse are held. Press Esc three \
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
        post(WM_QUIT);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        println!(
            "hold: the keyboard and mouse are the person's again ({} of their inputs swallowed)",
            SWALLOWED.load(Ordering::SeqCst)
        );
    }
}

/// A message to the hold's own thread.
fn post(message: u32) {
    let thread = THREAD.load(Ordering::SeqCst);
    if thread != 0 {
        // SAFETY: a message to the hold's own thread, which reads it in its loop.
        let _ = unsafe { PostThreadMessageW(thread, message, WPARAM(0), LPARAM(0)) };
    }
}

/// Holds the person's keyboard and mouse and shows the banner; answers once both are in place
/// and the hooks are seen to see input.
pub fn take() -> Hold {
    let (ready, started) = std::sync::mpsc::channel();
    let thread = std::thread::Builder::new()
        .name("flashrail-real-window-hold".to_string())
        .spawn(move || run(ready))
        .expect("the hold's thread starts");
    started
        .recv()
        .expect("the hold's thread answers")
        .unwrap_or_else(|why| panic!("the keyboard and mouse could not be held: {why}"));
    let hold = Hold {
        thread: Some(thread),
    };
    watch_holds();
    println!("hold: the keyboard and mouse are held; Esc three times gives them back");
    hold
}

fn set_hooks(instance: windows::Win32::Foundation::HINSTANCE) -> Result<(HHOOK, HHOOK), String> {
    // SAFETY: hooks with procedures of this executable, owned by the calling thread.
    unsafe {
        let keyboard = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keys), Some(instance), 0);
        let mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(pointer), Some(instance), 0);
        match (keyboard, mouse) {
            (Ok(keyboard), Ok(mouse)) => Ok((keyboard, mouse)),
            (keyboard, mouse) => {
                let why = format!("{:?} {:?}", keyboard.as_ref().err(), mouse.as_ref().err());
                for hook in [keyboard.ok(), mouse.ok()].into_iter().flatten() {
                    let _ = UnhookWindowsHookEx(hook);
                }
                Err(why)
            }
        }
    }
}

fn unhook(hooks: &mut Option<(HHOOK, HHOOK)>) {
    if let Some((keyboard, mouse)) = hooks.take() {
        // SAFETY: hooks this thread set.
        unsafe {
            let _ = UnhookWindowsHookEx(keyboard);
            let _ = UnhookWindowsHookEx(mouse);
        }
    }
}

fn run(ready: std::sync::mpsc::Sender<Result<(), String>>) {
    // SAFETY: plain Win32 calls on this thread with values this frame owns; the hooks and the
    // banner are removed before the thread ends.
    unsafe {
        THREAD.store(GetCurrentThreadId(), Ordering::SeqCst);
        let instance: windows::Win32::Foundation::HINSTANCE = match GetModuleHandleW(None) {
            Ok(instance) => instance.into(),
            Err(why) => {
                let _ = ready.send(Err(format!("no module handle: {why}")));
                return;
            }
        };
        let mut hooks = match set_hooks(instance) {
            Ok(hooks) => Some(hooks),
            Err(why) => {
                let _ = ready.send(Err(why));
                return;
            }
        };
        let banner = match banner(instance) {
            Ok(banner) => banner,
            Err(why) => {
                // Input held with nothing on screen to say why is worse than no hold.
                unhook(&mut hooks);
                let _ = ready.send(Err(format!("the banner could not be shown: {why}")));
                return;
            }
        };
        let _ = ready.send(Ok(()));
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            match msg.message {
                RELEASE => {
                    unhook(&mut hooks);
                    let _ = DestroyWindow(banner);
                    BANNER.store(0, Ordering::SeqCst);
                    println!(
                        "hold: Esc pressed three times: the keyboard and mouse are given back"
                    );
                }
                DROP_HOOKS => unhook(&mut hooks),
                SET_HOOKS if !given_back() => {
                    unhook(&mut hooks);
                    hooks = set_hooks(instance).ok();
                    SET_AGAIN.store(hooks.is_some(), Ordering::SeqCst);
                }
                _ => {
                    DispatchMessageW(&msg);
                }
            }
        }
        unhook(&mut hooks);
        if BANNER.swap(0, Ordering::SeqCst) != 0 {
            let _ = DestroyWindow(banner);
        }
        let font = FONT.swap(0, Ordering::SeqCst);
        if font != 0 {
            let _ = DeleteObject(HFONT(font as *mut _).into());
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

/// The person's mouse, swallowed; the hold's own marked input noted and swallowed too.
unsafe extern "system" fn pointer(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && !given_back() {
        // SAFETY: for WH_MOUSE_LL, lParam points at the event's MSLLHOOKSTRUCT.
        let event = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        if event.dwExtraInfo == MARK {
            MARK_SEEN.store(true, Ordering::SeqCst);
            return LRESULT(1);
        }
        if event.flags & LLMHF_INJECTED == 0 {
            SWALLOWED.fetch_add(1, Ordering::SeqCst);
            return LRESULT(1);
        }
    }
    // SAFETY: passes the hook on.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Whether the mouse hook sees the hold's marked input, sent up to three times, each given
/// 200 ms.
fn hooks_see_input() -> bool {
    (0..3).any(|_| mark_seen())
}

fn mark_seen() -> bool {
    MARK_SEEN.store(false, Ordering::SeqCst);
    // A move of one pixel and back: Windows drops a move of nothing before any hook sees it.
    let mark = [1, -1].map(|dx| INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dwFlags: MOUSEEVENTF_MOVE,
                dwExtraInfo: MARK,
                ..Default::default()
            },
        },
    });
    // SAFETY: inputs this frame owns, which the hook swallows (with no hook, the pointer moves
    // a pixel and back).
    let sent = unsafe { SendInput(&mark, std::mem::size_of::<INPUT>() as i32) };
    if sent != 2 {
        println!("hold: the marked input could not be sent ({sent} of 2)");
    }
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(200) {
        if MARK_SEEN.load(Ordering::SeqCst) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    false
}

/// Checks the hooks still see input before a case, and sets them again when Windows removed
/// them; answers whether it had to.
pub fn keep() -> bool {
    let set_again = set_again_if_removed();
    if set_again {
        println!("hold: the hooks were removed by Windows and set again");
    }
    set_again
}

fn set_again_if_removed() -> bool {
    if given_back() || hooks_see_input() {
        return false;
    }
    SET_AGAIN.store(false, Ordering::SeqCst);
    post(SET_HOOKS);
    let started = Instant::now();
    while !SET_AGAIN.load(Ordering::SeqCst) {
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "hold: the hooks were removed by Windows and could not be set again"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    true
}

/// The hook watch's own rule, checked as every hold is taken: the hooks are seen to see input,
/// then let go as Windows lets them go, then found gone and set again.
fn watch_holds() {
    assert!(
        hooks_see_input(),
        "the hold's mouse hook never saw its own marked input"
    );
    assert!(
        !set_again_if_removed(),
        "hooks that see input were set again"
    );
    post(DROP_HOOKS);
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        set_again_if_removed(),
        "hooks Windows removed were not found gone"
    );
    assert!(hooks_see_input(), "the hooks set again do not see input");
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
        post(RELEASE);
    }
}

/// Draws the banner into `dc` over `client`: its face, and its words in the message font.
unsafe fn paint(dc: HDC, client: &RECT) {
    // SAFETY: drawing into a device context the caller holds, with objects made and freed here.
    unsafe {
        let brush = CreateSolidBrush(COLORREF(0x0020_1c1a));
        FillRect(dc, client, brush);
        let _ = DeleteObject(brush.into());
        let font = FONT.load(Ordering::SeqCst);
        let before = (font != 0).then(|| SelectObject(dc, HFONT(font as *mut _).into()));
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, COLORREF(0x00f0_f0f0));
        let mut words: Vec<u16> = WORDS.as_wide().to_vec();
        let mut inside = RECT {
            left: client.left + PAD_X,
            top: client.top + PAD_Y,
            right: client.right - PAD_X,
            bottom: client.bottom - PAD_Y,
        };
        DrawTextW(
            dc,
            &mut words,
            &mut inside,
            DRAW_TEXT_FORMAT(LAYOUT.load(Ordering::SeqCst)),
        );
        if let Some(before) = before {
            SelectObject(dc, before);
        }
    }
}

/// The banner's words measured in the message font in at most `widest` px: their box, and how
/// they are laid out (one line when they fit, else wrapped).
unsafe fn measure(widest: i32) -> (RECT, DRAW_TEXT_FORMAT) {
    // SAFETY: the screen's device context, borrowed and given back; the font is the banner's.
    unsafe {
        let dc = GetDC(None);
        let before = SelectObject(dc, HFONT(FONT.load(Ordering::SeqCst) as *mut _).into());
        let mut words: Vec<u16> = WORDS.as_wide().to_vec();
        let mut line = RECT::default();
        DrawTextW(
            dc,
            &mut words,
            &mut line,
            DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
        );
        let measured = if line.right <= widest {
            (line, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX)
        } else {
            let mut wrapped = RECT {
                right: widest,
                ..Default::default()
            };
            DrawTextW(
                dc,
                &mut words,
                &mut wrapped,
                DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX,
            );
            (wrapped, DT_CENTER | DT_WORDBREAK | DT_NOPREFIX)
        };
        SelectObject(dc, before);
        ReleaseDC(None, dc);
        measured
    }
}

/// The banner: a strip at the top of the primary screen's work area, sized to its words, over
/// everything, kept out of every capture, never taking the foreground and letting every press
/// through to what is under it.
unsafe fn banner(instance: windows::Win32::Foundation::HINSTANCE) -> Result<HWND, String> {
    unsafe extern "system" fn procedure(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if message == WM_PAINT {
            // SAFETY: the window's own paint, begun and ended here.
            unsafe {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                let mut client = RECT::default();
                let _ = GetClientRect(hwnd, &mut client);
                paint(dc, &client);
                let _ = EndPaint(hwnd, &ps);
            }
            return LRESULT(0);
        }
        // SAFETY: the arguments Windows handed in, unchanged.
        unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
    }
    // SAFETY: plain Win32 calls with values this frame owns.
    unsafe {
        let class = w!("FlashrailRealWindowHold");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(procedure),
            hInstance: instance,
            lpszClassName: class,
            ..Default::default()
        });
        let mut metrics = NONCLIENTMETRICSW {
            cbSize: std::mem::size_of::<NONCLIENTMETRICSW>() as u32,
            ..Default::default()
        };
        SystemParametersInfoW(
            SPI_GETNONCLIENTMETRICS,
            metrics.cbSize,
            Some((&mut metrics as *mut NONCLIENTMETRICSW).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .map_err(|why| format!("the message font: {why}"))?;
        FONT.store(
            CreateFontIndirectW(&metrics.lfMessageFont).0 as isize,
            Ordering::SeqCst,
        );
        let mut area = RECT::default();
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&mut area as *mut RECT).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        let (words, layout) = measure((area.right - area.left) - 2 * PAD_X - 32);
        LAYOUT.store(layout.0, Ordering::SeqCst);
        let (width, height) = (words.right + 2 * PAD_X, words.bottom + 2 * PAD_Y);
        let left = area.left + ((area.right - area.left) - width) / 2;
        let top = area.top + 8;
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED,
            class,
            w!("Flashrail real-window tests"),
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
        .map_err(|why| format!("CreateWindowExW: {why}"))?;
        if let Err(why) = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) {
            let _ = DestroyWindow(hwnd);
            return Err(format!("it could not be kept out of captures: {why}"));
        }
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 235, LWA_ALPHA);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        BANNER.store(hwnd.0 as isize, Ordering::SeqCst);
        println!(
            "hold: the banner is {width} by {height} px at the top of the work area, its words \
             {} by {} px ({})",
            words.right,
            words.bottom,
            if layout.0 & DT_SINGLELINE.0 != 0 {
                "one line"
            } else {
                "wrapped"
            }
        );
        Ok(hwnd)
    }
}

/// The banner as it draws itself, whatever is captured of the screen.
fn drawn(width: i32, height: i32) -> crate::shot::Picture {
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    // SAFETY: device contexts and a bitmap this frame makes and releases; the buffer is sized
    // for the rows GetDIBits writes.
    unsafe {
        let screen = GetDC(None);
        let memory = CreateCompatibleDC(Some(screen));
        let bitmap = CreateCompatibleBitmap(screen, width, height);
        let previous = SelectObject(memory, bitmap.into());
        paint(
            memory,
            &RECT {
                left: 0,
                top: 0,
                right: width,
                bottom: height,
            },
        );
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        // The bitmap is taken out of the context first: GetDIBits wants it selected into none.
        SelectObject(memory, previous);
        GetDIBits(
            memory,
            bitmap,
            0,
            height as u32,
            Some(pixels.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        );
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(memory);
        ReleaseDC(None, screen);
    }
    crate::shot::Picture {
        width,
        height,
        pixels,
    }
}

/// With the hold up, a capture of the banner's rectangle equals one with the banner hidden: the
/// banner is in no shot and no pixel reading. With `FLASHRAIL_SHOTS_DIR` set, the banner's own
/// drawing is written there.
pub fn the_banner_is_kept_out_of_every_capture() {
    let raw = BANNER.load(Ordering::SeqCst);
    assert!(raw != 0, "the banner is not up");
    let banner = HWND(raw as *mut core::ffi::c_void);
    let rect = crate::shot::window_rect(raw);
    // What is under the banner can change between two captures (the person's own windows), so
    // it gets three tries; a banner in the captures differs every time.
    let mut same = false;
    for _ in 0..3 {
        let up = crate::shot::capture(rect);
        // SAFETY: the banner's own window, hidden and shown again.
        unsafe {
            let _ = ShowWindow(banner, SW_HIDE);
        }
        std::thread::sleep(Duration::from_millis(200));
        let hidden = crate::shot::capture(rect);
        // SAFETY: as above.
        unsafe {
            let _ = ShowWindow(banner, SW_SHOWNOACTIVATE);
        }
        std::thread::sleep(Duration::from_millis(200));
        if up.pixels == hidden.pixels {
            same = true;
            break;
        }
    }
    assert!(
        same,
        "a capture of the banner's rectangle {rect:?} with the banner up differs from one with \
         it hidden: the banner is in the screen's captures"
    );
    if let Some(dir) = std::env::var_os("FLASHRAIL_SHOTS_DIR") {
        let path = std::path::PathBuf::from(dir).join("hold-banner.bmp");
        crate::shot::write(&drawn(rect.2, rect.3), &path);
    }
}
