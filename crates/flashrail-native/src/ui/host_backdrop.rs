//! The launcher's glass: Windows' host backdrop (the live blurred desktop) in the launcher
//! window's bottom composition layer, under GPUI's top one (vendor hunk H18), clipped to the
//! window's rounded corner ([`crate::ui::launcher::WINDOW_RADIUS`]). The page's smoked tint lies
//! over it. It shows only while `summon::host_glass_shows` allows; otherwise it is hidden and the
//! page draws its surface solid. Read at the window's start, at each summon and at a restyle;
//! nothing here runs at rest.

use std::cell::RefCell;

use windows::core::Interface;
use windows::System::DispatcherQueue;
use windows::System::DispatcherQueueController;
use windows::Win32::Foundation::{HWND, RECT, TRUE};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_HOSTBACKDROPBRUSH};
use windows::Win32::System::WinRT::Composition::ICompositorDesktopInterop;
use windows::Win32::System::WinRT::{
    CreateDispatcherQueueController, DispatcherQueueOptions, DQTAT_COM_NONE, DQTYPE_THREAD_CURRENT,
};
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetSystemMetrics, SystemParametersInfoW, SM_REMOTESESSION, SPI_GETHIGHCONTRAST,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
};
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::{CompositionRoundedRectangleGeometry, Compositor, SpriteVisual};
use windows::UI::ViewManagement::UISettings;
use windows_numerics::Vector2;

struct Layer {
    hwnd: isize,
    _target: DesktopWindowTarget,
    sprite: SpriteVisual,
    shape: CompositionRoundedRectangleGeometry,
}

#[derive(Default)]
struct Held {
    queue: Option<DispatcherQueueController>,
    compositor: Option<Compositor>,
    settings: Option<UISettings>,
    layers: Vec<Layer>,
}

thread_local! {
    static HELD: RefCell<Held> = RefCell::new(Held::default());
}

/// The glass's corner in device pixels at `dpi`.
pub fn corner(dpi: u32) -> f32 {
    crate::ui::launcher::WINDOW_RADIUS * dpi.max(96) as f32 / 96.0
}

/// Whether the launcher's glass may show now, for the look `look`.
fn allowed(held: &mut Held, look: &flashrail_core::presenter::Look) -> bool {
    let material = look.theme.material(look.backdrop);
    if material == flashrail_core::preferences::Backdrop::None {
        return false;
    }
    if held.settings.is_none() {
        held.settings = UISettings::new().ok();
    }
    let effects = held
        .settings
        .as_ref()
        .and_then(|settings| settings.AdvancedEffectsEnabled().ok())
        .unwrap_or(false);
    // SAFETY: takes an index and returns a number.
    let remote = unsafe { GetSystemMetrics(SM_REMOTESESSION) } != 0;
    let mut contrast = HIGHCONTRASTW {
        cbSize: std::mem::size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    // SAFETY: fills a HIGHCONTRASTW of the size it is told.
    let read = unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            contrast.cbSize,
            Some(&mut contrast as *mut _ as *mut core::ffi::c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    let high_contrast = read.is_ok() && contrast.dwFlags.contains(HCF_HIGHCONTRASTON);
    flashrail_core::summon::host_glass_shows(material, effects, remote, high_contrast)
}

fn compositor(held: &mut Held) -> windows::core::Result<Compositor> {
    if let Some(compositor) = held.compositor.as_ref() {
        return Ok(compositor.clone());
    }
    if DispatcherQueue::GetForCurrentThread().is_err() {
        // SAFETY: makes this thread's dispatcher queue; GPUI has already set up COM on it.
        held.queue = Some(unsafe {
            CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: std::mem::size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_NONE,
            })
        }?);
    }
    let compositor = Compositor::new()?;
    held.compositor = Some(compositor.clone());
    Ok(compositor)
}

fn shape_to_window(layer: &Layer) -> windows::core::Result<()> {
    let window = HWND(layer.hwnd as *mut _);
    let mut client = RECT::default();
    // SAFETY: reads the client rectangle of a window of this process into a local.
    unsafe { GetClientRect(window, &mut client) }?;
    // SAFETY: reads the DPI of a window of this process.
    let dpi = unsafe { GetDpiForWindow(window) };
    let size = Vector2 {
        X: (client.right - client.left) as f32,
        Y: (client.bottom - client.top) as f32,
    };
    let round = corner(dpi);
    layer.sprite.SetSize(size)?;
    layer.shape.SetSize(size)?;
    layer.shape.SetCornerRadius(Vector2 { X: round, Y: round })
}

fn lay(held: &mut Held, hwnd: isize) -> windows::core::Result<Layer> {
    let window = HWND(hwnd as *mut _);
    let on = TRUE;
    // SAFETY: sets a BOOL attribute on a window of this process from a local of that size.
    unsafe {
        DwmSetWindowAttribute(
            window,
            DWMWA_USE_HOSTBACKDROPBRUSH,
            &on as *const _ as _,
            std::mem::size_of_val(&on) as u32,
        )
    }?;
    let compositor = compositor(held)?;
    let interop: ICompositorDesktopInterop = compositor.cast()?;
    // SAFETY: the bottom composition target of a window of this process; GPUI holds the top.
    let target = unsafe { interop.CreateDesktopWindowTarget(window, false) }?;
    let sprite = compositor.CreateSpriteVisual()?;
    sprite.SetBrush(&compositor.CreateHostBackdropBrush()?)?;
    let shape = compositor.CreateRoundedRectangleGeometry()?;
    sprite.SetClip(&compositor.CreateGeometricClipWithGeometry(&shape)?)?;
    target.SetRoot(&sprite)?;
    let layer = Layer {
        hwnd,
        _target: target,
        sprite,
        shape,
    };
    shape_to_window(&layer)?;
    Ok(layer)
}

/// Shows or hides the glass under the launcher window `hwnd` for the look `look`, laying it the
/// first time it may show; whether it shows.
pub fn refresh(hwnd: isize, look: &flashrail_core::presenter::Look) -> bool {
    if hwnd == 0 {
        return false;
    }
    HELD.with(|held| {
        let mut held = held.borrow_mut();
        let show = allowed(&mut held, look);
        if show && !held.layers.iter().any(|layer| layer.hwnd == hwnd) {
            match lay(&mut held, hwnd) {
                Ok(layer) => held.layers.push(layer),
                Err(why) => {
                    flashrail_core::say!("the launcher's glass could not be laid: {why}");
                    return false;
                }
            }
        }
        let Some(layer) = held.layers.iter().find(|layer| layer.hwnd == hwnd) else {
            return false;
        };
        match layer.sprite.SetIsVisible(show) {
            Ok(()) => show,
            Err(why) => {
                flashrail_core::say!("the launcher's glass could not be shown or hidden: {why}");
                false
            }
        }
    })
}

/// The window `hwnd` changed size or scale: the glass follows it. A change Windows reports while
/// the glass is being laid is left to [`refresh`], which shapes it to the window once laid.
pub fn resized(hwnd: isize) {
    HELD.with(|held| {
        let Ok(held) = held.try_borrow() else {
            return;
        };
        if let Some(layer) = held.layers.iter().find(|layer| layer.hwnd == hwnd) {
            if let Err(why) = shape_to_window(layer) {
                flashrail_core::say!("the launcher's glass could not follow the window: {why}");
            }
        }
    });
}

/// The window `hwnd` is gone: its glass goes with it.
pub fn detach(hwnd: isize) {
    HELD.with(|held| {
        if let Ok(mut held) = held.try_borrow_mut() {
            held.layers.retain(|layer| layer.hwnd != hwnd);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::corner;

    #[test]
    fn the_glass_corner_is_the_windows_at_its_scale() {
        let radius = crate::ui::launcher::WINDOW_RADIUS;
        assert_eq!(corner(96), radius);
        assert_eq!(corner(144), radius * 1.5);
        assert_eq!(corner(192), radius * 2.0);
        assert_eq!(corner(0), radius, "an unknown scale is taken as 100%");
    }
}
