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

/// What the display shows in `rect`, read from the monitor's own frame by DXGI desktop
/// duplication: the compositor's backdrop materials as they are seen, where a GDI copy of the
/// screen (`capture`) can differ for them.
pub fn shown(rect: (i32, i32, i32, i32)) -> Picture {
    use windows::core::Interface;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
    use windows::Win32::Graphics::Direct3D11::{
        D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
        D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE,
        D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    };
    use windows::Win32::Graphics::Dxgi::{
        IDXGIDevice, IDXGIOutput1, IDXGIResource, DXGI_OUTDUPL_FRAME_INFO,
    };
    let (left, top, width, height) = rect;
    // SAFETY: COM objects this frame makes and drops; the mapped rows are read inside the map's
    // own bounds and the frame is released before the duplication goes.
    unsafe {
        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            Default::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
        .expect("a Direct3D device");
        let (device, context) = (device.expect("the device"), context.expect("its context"));
        let adapter = device
            .cast::<IDXGIDevice>()
            .expect("the DXGI device")
            .GetAdapter()
            .expect("the adapter");
        // The output holding the rectangle's middle.
        let (mx, my) = (left + width / 2, top + height / 2);
        let mut at = 0;
        let (output, origin) = loop {
            let output = adapter
                .EnumOutputs(at)
                .expect("an output holds the rectangle");
            let desc = output.GetDesc().expect("the output");
            let r = desc.DesktopCoordinates;
            if (r.left..r.right).contains(&mx) && (r.top..r.bottom).contains(&my) {
                break (output, (r.left, r.top));
            }
            at += 1;
        };
        let duplication = output
            .cast::<IDXGIOutput1>()
            .expect("IDXGIOutput1")
            .DuplicateOutput(&device)
            .expect("the output duplicated");
        let mut frame: Option<ID3D11Texture2D> = None;
        for _ in 0..20 {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource: Option<IDXGIResource> = None;
            if duplication
                .AcquireNextFrame(500, &mut info, &mut resource)
                .is_err()
            {
                continue;
            }
            if info.LastPresentTime != 0 {
                frame = resource.and_then(|r| r.cast::<ID3D11Texture2D>().ok());
                if frame.is_some() {
                    break;
                }
            }
            let _ = duplication.ReleaseFrame();
        }
        let frame = frame.expect("a frame of the display");
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        frame.GetDesc(&mut desc);
        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = 0;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        desc.MiscFlags = 0;
        let mut staging: Option<ID3D11Texture2D> = None;
        device
            .CreateTexture2D(&desc, None, Some(&mut staging))
            .expect("a staging texture");
        let staging = staging.expect("the staging texture");
        context.CopyResource(&staging, &frame);
        let _ = duplication.ReleaseFrame();
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        context
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .expect("the frame mapped");
        let mut pixels = vec![0u8; (width * height * 4) as usize];
        let (x0, y0) = (left - origin.0, top - origin.1);
        for y in 0..height {
            let row =
                (mapped.pData as *const u8).add(((y0 + y) as usize) * mapped.RowPitch as usize);
            let from = std::slice::from_raw_parts(row.add(x0 as usize * 4), width as usize * 4);
            pixels[(y * width * 4) as usize..((y + 1) * width * 4) as usize].copy_from_slice(from);
        }
        context.Unmap(&staging, 0);
        Picture {
            width,
            height,
            pixels,
        }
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

/// A desktop a see-through launcher is judged over by eye, standing in for wallpapers and open
/// programs: each a fixed picture, so one strength is shot over the same thing as another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scene {
    /// A dark wallpaper's area: deep blue-black with dim coloured shapes and a few light lines.
    Dark,
    /// A bright one: pale with warm and cool shapes and dark lines.
    Bright,
    /// Saturated colour in bands.
    Colorful,
    /// An open program's high-contrast content: black and white bands of text-like lines.
    Contrast,
    /// One colour, `0xRRGGBB`: what a backdrop does to a known colour.
    Flat(u32),
}

impl Scene {
    /// What it shows: its ground, then rectangles (as shares of the window's width and height:
    /// left, top, right, bottom) each in a colour, as `0xRRGGBB`.
    fn picture(self) -> (u32, Vec<([f32; 4], u32)>) {
        let lines = |ink: u32, from: f32| -> Vec<([f32; 4], u32)> {
            (0..9)
                .map(|at| {
                    let y = from + at as f32 * 0.085;
                    let end = 0.35 + 0.07 * ((at * 5) % 7) as f32;
                    ([0.08, y, end, y + 0.018], ink)
                })
                .collect()
        };
        match self {
            Scene::Dark => {
                let mut shapes = vec![
                    ([0.02, 0.05, 0.38, 0.62], 0x1d3b5a),
                    ([0.55, 0.0, 0.98, 0.42], 0x3a1d4a),
                    ([0.30, 0.55, 0.72, 1.0], 0x0f3a33),
                    ([0.80, 0.50, 0.95, 0.80], 0x5a3a12),
                ];
                shapes.extend(lines(0xc8d0e0, 0.12));
                (0x0d1220, shapes)
            }
            Scene::Bright => {
                let mut shapes = vec![
                    ([0.02, 0.05, 0.40, 0.60], 0xf5b26b),
                    ([0.55, 0.0, 0.98, 0.45], 0x8fb8ff),
                    ([0.30, 0.55, 0.75, 1.0], 0x7fc8a9),
                ];
                shapes.extend(lines(0x303540, 0.12));
                (0xe8eef5, shapes)
            }
            Scene::Colorful => {
                let bands = [
                    0xe53935, 0xfb8c00, 0xfdd835, 0x43a047, 0x00acc1, 0x1e88e5, 0x8e24aa,
                ];
                let shapes = bands
                    .iter()
                    .enumerate()
                    .map(|(at, colour)| {
                        let x = at as f32 / bands.len() as f32;
                        ([x, 0.0, x + 1.0 / bands.len() as f32, 1.0], *colour)
                    })
                    .collect();
                (0x000000, shapes)
            }
            Scene::Contrast => {
                let mut shapes: Vec<([f32; 4], u32)> = (0..6)
                    .map(|at| {
                        let y = at as f32 / 6.0;
                        ([0.0, y, 1.0, y + 1.0 / 12.0], 0x000000)
                    })
                    .collect();
                shapes.extend(lines(0x000000, 0.53));
                shapes.extend(lines(0xffffff, 0.02).into_iter().step_by(2));
                (0xffffff, shapes)
            }
            Scene::Flat(colour) => (colour, Vec::new()),
        }
    }
}

/// The scene the next scene window paints.
static SCENE: std::sync::Mutex<Scene> = std::sync::Mutex::new(Scene::Dark);

/// A window showing `scene` under the launcher `over`, covering its rectangle and 120 px around
/// it, shown without taking the foreground, as [`backdrop`] is.
pub fn scene(over: isize, scene: Scene) -> isize {
    use windows::core::w;
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, InvalidateRect, PAINTSTRUCT,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, GetClientRect, RegisterClassW, SetWindowPos,
        SWP_NOACTIVATE, SWP_SHOWWINDOW, WM_ERASEBKGND, WM_PAINT, WNDCLASSW, WS_EX_NOACTIVATE,
        WS_EX_TOOLWINDOW, WS_POPUP,
    };
    unsafe extern "system" fn procedure(
        hwnd: HWND,
        message: u32,
        wparam: windows::Win32::Foundation::WPARAM,
        lparam: windows::Win32::Foundation::LPARAM,
    ) -> windows::Win32::Foundation::LRESULT {
        match message {
            WM_ERASEBKGND => windows::Win32::Foundation::LRESULT(1),
            WM_PAINT => {
                let (ground, shapes) = SCENE.lock().unwrap_or_else(|p| p.into_inner()).picture();
                let colour = |rgb: u32| {
                    windows::Win32::Foundation::COLORREF(
                        (rgb >> 16 & 0xff) | (rgb & 0xff00) | ((rgb & 0xff) << 16),
                    )
                };
                // SAFETY: painting this thread's own window between BeginPaint and EndPaint,
                // each brush deleted after its one fill.
                unsafe {
                    let mut paint = PAINTSTRUCT::default();
                    let dc = BeginPaint(hwnd, &mut paint);
                    let mut client = RECT::default();
                    let _ = GetClientRect(hwnd, &mut client);
                    let (w, h) = (client.right as f32, client.bottom as f32);
                    let fill = |rect: RECT, rgb: u32| {
                        let brush = CreateSolidBrush(colour(rgb));
                        FillRect(dc, &rect, brush);
                        let _ = DeleteObject(brush.into());
                    };
                    fill(client, ground);
                    for ([l, t, r, b], rgb) in shapes {
                        let rect = RECT {
                            left: (l * w) as i32,
                            top: (t * h) as i32,
                            right: (r * w) as i32,
                            bottom: (b * h) as i32,
                        };
                        fill(rect, rgb);
                    }
                    let _ = EndPaint(hwnd, &paint);
                }
                windows::Win32::Foundation::LRESULT(0)
            }
            // SAFETY: the arguments Windows handed in, unchanged.
            _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
        }
    }
    *SCENE.lock().unwrap_or_else(|p| p.into_inner()) = scene;
    let (left, top, width, height) = window_rect(over);
    let class = w!("FlashrailRealWindowScene");
    // SAFETY: plain Win32 calls with values owned by this frame; a class registered twice is
    // refused and the first registration stands.
    unsafe {
        let instance = GetModuleHandleW(None).expect("the module");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(procedure),
            hInstance: instance.into(),
            lpszClassName: class,
            ..Default::default()
        });
        let window = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class,
            w!("Flashrail real-window: a scene"),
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
        .expect("a scene window");
        SetWindowPos(
            window,
            Some(HWND(over as *mut core::ffi::c_void)),
            left - 120,
            top - 120,
            width + 240,
            height + 240,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        )
        .expect("the scene goes under the launcher");
        let _ = InvalidateRect(Some(window), None, true);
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
