//! A picture of a part of the screen, as it is composed, written as a BMP.
//!
//! Read from the screen rather than from the window, so the backdrop the
//! compositor draws behind the launcher is in the picture.

use std::path::Path;

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, SRCCOPY,
};
use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;

/// The window's outer rectangle on the screen: left, top, width, height.
pub fn window_rect(hwnd: isize) -> (i32, i32, i32, i32) {
    let mut rect = RECT::default();
    // SAFETY: a local the call only writes into.
    unsafe { GetWindowRect(HWND(hwnd as *mut core::ffi::c_void), &mut rect) }
        .expect("the rectangle");
    (
        rect.left,
        rect.top,
        rect.right - rect.left,
        rect.bottom - rect.top,
    )
}

/// What the screen showed in a rectangle: its size, and its pixels row by row, top first, each
/// blue, green, red and a spare byte.
pub struct Picture {
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<u8>,
}

impl Picture {
    /// The pixel at `x`, `y` as red, green and blue.
    pub fn at(&self, x: i32, y: i32) -> [u8; 3] {
        let at = ((y * self.width + x) * 4) as usize;
        [self.pixels[at + 2], self.pixels[at + 1], self.pixels[at]]
    }
}

/// Writes what the screen shows in `rect` to `path`.
pub fn take(rect: (i32, i32, i32, i32), path: &Path) {
    write(&capture(rect), path);
}

/// Writes `picture` to `path` as a BMP.
pub fn write(picture: &Picture, path: &Path) {
    let (width, height, pixels) = (picture.width, picture.height, &picture.pixels);
    let mut file = Vec::with_capacity(54 + pixels.len());
    let size = 54 + pixels.len() as u32;
    file.extend_from_slice(b"BM");
    file.extend_from_slice(&size.to_le_bytes());
    file.extend_from_slice(&0u32.to_le_bytes());
    file.extend_from_slice(&54u32.to_le_bytes());
    file.extend_from_slice(&40u32.to_le_bytes());
    file.extend_from_slice(&width.to_le_bytes());
    file.extend_from_slice(&(-height).to_le_bytes());
    file.extend_from_slice(&1u16.to_le_bytes());
    file.extend_from_slice(&32u16.to_le_bytes());
    file.extend_from_slice(&[0u8; 24]);
    file.extend_from_slice(pixels);
    std::fs::create_dir_all(path.parent().expect("a folder")).expect("the folder");
    std::fs::write(path, file).expect("the picture is written");
    println!("shot: {}", path.display());
}

/// What the screen shows in `rect`, as it is composed.
pub fn capture(rect: (i32, i32, i32, i32)) -> Picture {
    let (left, top, width, height) = rect;
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    // SAFETY: device contexts and a bitmap this frame makes and releases;
    // the buffer is sized for the rows GetDIBits writes.
    unsafe {
        let screen = GetDC(None);
        let memory = CreateCompatibleDC(Some(screen));
        let bitmap = CreateCompatibleBitmap(screen, width, height);
        let previous = SelectObject(memory, bitmap.into());
        BitBlt(
            memory,
            0,
            0,
            width,
            height,
            Some(screen),
            left,
            top,
            SRCCOPY,
        )
        .expect("the copy");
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
        GetDIBits(
            memory,
            bitmap,
            0,
            height as u32,
            Some(pixels.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        );
        SelectObject(memory, previous);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(memory);
        ReleaseDC(None, screen);
    }
    Picture {
        width,
        height,
        pixels,
    }
}

/// A plain window of black or white under the launcher `over`, covering its rectangle and
/// 120 px around it, shown without taking the foreground: the backdrop a see-through launcher
/// is measured over.
pub fn backdrop(over: isize, white: bool) -> isize {
    use windows::core::w;
    use windows::Win32::Graphics::Gdi::{GetStockObject, BLACK_BRUSH, HBRUSH, WHITE_BRUSH};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, RegisterClassW, SetWindowPos, SWP_NOACTIVATE,
        SWP_SHOWWINDOW, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
    };
    unsafe extern "system" fn procedure(
        hwnd: HWND,
        message: u32,
        wparam: windows::Win32::Foundation::WPARAM,
        lparam: windows::Win32::Foundation::LPARAM,
    ) -> windows::Win32::Foundation::LRESULT {
        // SAFETY: the arguments Windows handed in, unchanged.
        unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
    }
    let (left, top, width, height) = window_rect(over);
    let (class, brush) = if white {
        (w!("FlashrailRealWindowWhite"), WHITE_BRUSH)
    } else {
        (w!("FlashrailRealWindowBlack"), BLACK_BRUSH)
    };
    // SAFETY: plain Win32 calls with values owned by this frame; a class registered twice is
    // refused and the first registration stands.
    unsafe {
        let instance = GetModuleHandleW(None).expect("the module");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(procedure),
            hInstance: instance.into(),
            lpszClassName: class,
            hbrBackground: HBRUSH(GetStockObject(brush).0),
            ..Default::default()
        });
        let window = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class,
            w!("Flashrail real-window: a backdrop"),
            WS_POPUP,
            left - 120,
            top - 120,
            width + 240,
            height + 240,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .expect("a backdrop window");
        SetWindowPos(
            window,
            Some(HWND(over as *mut core::ffi::c_void)),
            left - 120,
            top - 120,
            width + 240,
            height + 240,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        )
        .expect("the backdrop goes under the launcher");
        window.0 as isize
    }
}

/// Destroys a backdrop window.
pub fn remove(window: isize) {
    // SAFETY: a window this thread made.
    let _ = unsafe {
        windows::Win32::UI::WindowsAndMessaging::DestroyWindow(HWND(
            window as *mut core::ffi::c_void,
        ))
    };
}
