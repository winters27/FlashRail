//! The real platform's clipboard and its watch, on a window station of the case's own.
//!
//! A binary of its own because the platform's event handlers can be installed
//! once per process, and because each case runs in a child process: the
//! parent starts this same binary again for one case, and the child moves
//! itself onto a new window station and desktop before it touches the
//! clipboard. A window station has a clipboard of its own, so nothing here
//! reads or replaces the person's. The child checks that before its first
//! write: only `WinSta0` is ever the person's, and it stops if it is still on
//! it. The parent checks afterwards that the person's change count did not
//! move, where there is a person: a build agent runs on a service's station.
//!
//! The opener, the tray icon, the microphone and a window's controls are not
//! here: on a window station of its own there is no taskbar to put an icon in,
//! a program started from it may still open on the person's desktop, and the
//! microphone is the person's. Those are L1's manual checks.

#![cfg(windows)]

use std::ffi::c_void;
use std::time::Duration;

use flashrail_core::platform::{ClipboardImage, Platform, RealPlatform};

/// Set in the child to the one case it runs.
const CASE: &str = "FLASHRAIL_REAL_PLATFORM_CASE";

#[link(name = "user32")]
extern "system" {
    fn CreateWindowStationW(name: *const u16, flags: u32, access: u32, attributes: *const c_void) -> isize;
    fn GetProcessWindowStation() -> isize;
    fn SetProcessWindowStation(station: isize) -> i32;
    fn GetUserObjectInformationW(
        object: isize,
        index: i32,
        info: *mut c_void,
        bytes: u32,
        needed: *mut u32,
    ) -> i32;
    fn CreateDesktopW(
        name: *const u16,
        device: *const u16,
        mode: *const c_void,
        flags: u32,
        access: u32,
        attributes: *const c_void,
    ) -> isize;
    fn SetThreadDesktop(desktop: isize) -> i32;
    fn GetClipboardSequenceNumber() -> u32;
    fn OpenClipboard(owner: isize) -> i32;
    fn EmptyClipboard() -> i32;
    fn SetClipboardData(format: u32, data: isize) -> isize;
    fn CloseClipboard() -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn GlobalAlloc(flags: u32, bytes: usize) -> isize;
    fn GlobalLock(memory: isize) -> *mut c_void;
    fn GlobalUnlock(memory: isize) -> i32;
}

const WINSTA_ALL_ACCESS: u32 = 0x37F;
const GENERIC_ALL: u32 = 0x1000_0000;
const GMEM_MOVEABLE: u32 = 0x0002;
const CF_HDROP: u32 = 15;
const UOI_NAME: i32 = 2;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Whether this process is on the window station a signed-in person uses, by its name.
fn on_the_persons_station() -> bool {
    let mut name = [0u16; 256];
    let mut needed = 0;
    // SAFETY: this process's own station, and a buffer with its size in bytes.
    let read = unsafe {
        GetUserObjectInformationW(
            GetProcessWindowStation(),
            UOI_NAME,
            name.as_mut_ptr().cast(),
            std::mem::size_of_val(&name) as u32,
            &mut needed,
        )
    };
    assert_ne!(read, 0, "this window station has no name: {}", std::io::Error::last_os_error());
    let end = name.iter().position(|&unit| unit == 0).unwrap_or(name.len());
    String::from_utf16_lossy(&name[..end]).eq_ignore_ascii_case("WinSta0")
}

/// The desktop this child moved onto, for a thread of its own to join.
static DESKTOP: std::sync::OnceLock<isize> = std::sync::OnceLock::new();

/// Moves this process onto a new window station and this thread onto a new
/// desktop in it, and refuses to go on if the clipboard is still the person's.
fn isolate() {
    // No name: a user may not add a named station to the session's own
    // directory (access denied, measured), and with none Windows forms the
    // name from the logon session, a station that is never the interactive one.
    // SAFETY: a null name and no security attributes, both allowed.
    let station = unsafe { CreateWindowStationW(std::ptr::null(), 0, WINSTA_ALL_ACCESS, std::ptr::null()) };
    assert_ne!(station, 0, "no window station of the case's own: {}", std::io::Error::last_os_error());
    // SAFETY: a station this process just created and holds.
    assert_ne!(unsafe { SetProcessWindowStation(station) }, 0, "{}", std::io::Error::last_os_error());
    let desk = wide("flashrail-test");
    // SAFETY: a name on the station just set, and no device or mode.
    let desktop = unsafe {
        CreateDesktopW(desk.as_ptr(), std::ptr::null(), std::ptr::null(), 0, GENERIC_ALL, std::ptr::null())
    };
    assert_ne!(desktop, 0, "no desktop of the case's own: {}", std::io::Error::last_os_error());
    // SAFETY: this thread has made no window and installed no hook yet.
    assert_ne!(unsafe { SetThreadDesktop(desktop) }, 0, "{}", std::io::Error::last_os_error());
    let _ = DESKTOP.set(desktop);

    assert!(
        !on_the_persons_station(),
        "still on the person's window station, so nothing is written"
    );
}

/// Runs `body` in a child process on a window station of its own, or, in that child, runs it.
fn isolated(case: &str, body: impl FnOnce()) {
    if std::env::var(CASE).as_deref() == Ok(case) {
        isolate();
        body();
        return;
    }
    // SAFETY: no arguments.
    let theirs = unsafe { GetClipboardSequenceNumber() };
    let exe = std::env::current_exe().expect("this test binary");
    let mut spec = flashrail_core::helper::Spec::new(&exe);
    spec.args([case, "--exact", "--nocapture", "--test-threads=1"])
        .stdout(flashrail_core::helper::Io::Piped)
        .stderr(flashrail_core::helper::Io::Piped)
        .env(CASE, case);
    let child = flashrail_core::helper::spawn_helper(None, None, &spec).expect("the case's own process");
    let output = child
        .wait_with_output(Duration::from_secs(60))
        .expect("the case's process ended");
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.status.success(), "the case failed in its own process:\n{said}");
    assert!(said.contains("1 passed"), "the case did not run in its own process:\n{said}");
    // SAFETY: no arguments.
    let after = unsafe { GetClipboardSequenceNumber() };
    // A copy the person made in these seconds would move it too, and is
    // worth a second look either way.
    if on_the_persons_station() {
        assert_eq!(after, theirs, "the person's clipboard changed while the case ran");
    }
}

/// Puts a list of files on this window station's clipboard, as Explorer's copy does.
fn put_files(paths: &[&str]) {
    let mut list: Vec<u16> = Vec::new();
    for path in paths {
        list.extend(path.encode_utf16());
        list.push(0);
    }
    list.push(0);
    // DROPFILES: where the list starts, a point, two flags; the list is wide.
    let header: [u32; 5] = [20, 0, 0, 0, 1];
    let bytes = 20 + list.len() * 2;
    // SAFETY: a movable block of the size written below, locked while written,
    // and handed to the clipboard, which owns it from then on.
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, bytes);
        assert_ne!(memory, 0);
        let at = GlobalLock(memory).cast::<u8>();
        std::ptr::copy_nonoverlapping(header.as_ptr().cast::<u8>(), at, 20);
        std::ptr::copy_nonoverlapping(list.as_ptr().cast::<u8>(), at.add(20), list.len() * 2);
        GlobalUnlock(memory);
        assert_ne!(OpenClipboard(0), 0, "{}", std::io::Error::last_os_error());
        EmptyClipboard();
        assert_ne!(SetClipboardData(CF_HDROP, memory), 0, "{}", std::io::Error::last_os_error());
        CloseClipboard();
    }
}

/// Text, formatted text with its plain text, a picture and a file list each
/// come back as they were put, and a clear leaves nothing.
#[test]
fn the_clipboard_round_trips_each_kind() {
    isolated("the_clipboard_round_trips_each_kind", || {
        let platform = RealPlatform::new().expect("the platform");
        println!("wrote to the case's own clipboard");

        platform.set_clipboard_text("flashrail round trip").expect("text written");
        assert_eq!(platform.clipboard_text().expect("read"), Some("flashrail round trip".into()));

        platform
            .set_clipboard_html("<b>bold</b> words", "bold words")
            .expect("formatted text written");
        assert_eq!(platform.clipboard_text().expect("read"), Some("bold words".into()));
        let html = platform.clipboard_html().expect("the formatted half");
        assert!(html.contains("<b>bold</b> words"), "{html}");

        // Two pixels, each channel different, so a swapped byte order shows.
        let picture = ClipboardImage {
            width: 2,
            height: 1,
            rgba: vec![10, 20, 30, 255, 200, 150, 100, 255],
        };
        platform.set_clipboard_image(&picture).expect("picture written");
        let back = platform.clipboard_image().expect("read").expect("a picture");
        assert_eq!((back.width, back.height), (2, 1));
        assert_eq!(back.rgba, picture.rgba, "the picture's bytes came back in another order");

        put_files(&[r"C:\Sill test\one.txt", r"C:\Sill test\two words.txt"]);
        assert_eq!(
            platform.clipboard_files().expect("read"),
            Some(vec![r"C:\Sill test\one.txt".to_string(), r"C:\Sill test\two words.txt".to_string()])
        );

        platform.clear_clipboard().expect("cleared");
        assert_eq!(platform.clipboard_text().expect("read"), None);
        assert_eq!(platform.clipboard_files().expect("read"), None);
    });
}

/// The watch hears a write, and ends when it is unwatched.
#[test]
fn the_watch_hears_a_write_and_ends_on_its_unwatch() {
    isolated("the_watch_hears_a_write_and_ends_on_its_unwatch", || {
        let platform = std::sync::Arc::new(RealPlatform::new().expect("the platform"));
        println!("wrote to the case's own clipboard");
        let (ready, unwatch) = std::sync::mpsc::channel();
        let (changed, heard) = std::sync::mpsc::channel();
        let desktop = *DESKTOP.get().expect("the case's desktop");
        let watching = platform.clone();
        let watcher = std::thread::spawn(move || {
            // SAFETY: this thread has made no window yet.
            assert_ne!(unsafe { SetThreadDesktop(desktop) }, 0);
            watching.watch_clipboard(
                &mut |stop| {
                    let _ = ready.send(stop);
                },
                &mut || {
                    let _ = changed.send(());
                },
            )
        });
        let stop = unwatch.recv_timeout(Duration::from_secs(10)).expect("the watch began");
        // Whatever the watch saw as it began is not this write's.
        std::thread::sleep(Duration::from_millis(200));
        while heard.try_recv().is_ok() {}

        platform.set_clipboard_text("flashrail watched").expect("written");
        heard.recv_timeout(Duration::from_secs(10)).expect("the watch heard the write");

        stop();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !watcher.is_finished() {
            assert!(std::time::Instant::now() < deadline, "the watch did not end on its unwatch");
            std::thread::sleep(Duration::from_millis(10));
        }
        watcher.join().expect("the watch's thread").expect("the watch ended cleanly");
    });
}
