//! Everything Flashrail draws, and the UI thread's side of every request the brain makes.

pub mod ask;
pub mod aux_host;
pub mod brain;
pub mod capture;
pub mod clipboard;
pub mod confetti;
pub mod dialog;
pub mod dictation;
pub mod drain;
pub mod driver;
pub mod emoji;
pub mod cards;
pub mod engine_art;
pub mod engines;
pub mod events;
pub mod extension;
pub mod fold;
pub mod foot;
pub mod folder_browse;
pub mod glaze;
pub mod grain;
pub mod guard;
pub mod host_backdrop;
pub mod icons;
pub mod key_sheet;
pub mod launcher;
pub mod leaving;
pub mod material;
pub mod media;
pub mod motion;
pub mod note;
pub mod orb;
pub mod paint;
pub mod placed;
pub mod settings;
pub mod faces;
pub(crate) mod pen;
pub mod sky;
pub mod store;
pub mod subclass;
pub mod switcher;
pub mod theme;
#[cfg(test)]
mod theme_parity;
pub mod tray_menu;
pub mod uia;
pub mod wave1_shot;
pub mod wave2_list;
pub mod wave2_shot;
pub mod wave3_shot;
pub mod wave4a_shot;
pub mod wave4b_shot;
pub mod wave4c;
pub mod wave4c_shot;
pub mod wave4d_shot;
pub mod wave5_shot;
pub mod widget_runs;
pub mod widgets;
pub mod workspace;

use std::sync::Arc;

use gpui_kit::{
    prelude::*, px, size, AnyWindowHandle, App, Bounds, Entity, TitlebarOptions,
    WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use flashrail_core::presenter::{LauncherSize, Look};

use crate::ui::brain::Brain;
use crate::ui::launcher::LauncherView;

/// The launcher's window title. A tool window shows no caption, but AccessKit names the window's
/// accessibility root from it, so a screen reader says "Flashrail".
pub const WINDOW_TITLE: &str = "Flashrail";

/// The launcher's window: a borderless tool window, clear, hidden, unfocused,
/// titled "Flashrail", at `launcher`'s logical size, centred until a summon places it.
pub fn launcher_options(launcher: LauncherSize, cx: &App) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(launcher.width as f32), px(launcher.height as f32)),
            cx,
        ))),
        titlebar: Some(TitlebarOptions {
            title: Some(WINDOW_TITLE.into()),
            appears_transparent: true,
            traffic_light_position: None,
        }),
        kind: WindowKind::PopUp,
        focus: false,
        show: false,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    }
}

/// The launcher's file icons and marks, as the brain's memory registry sees them: what they
/// hold is counted by the view as it draws, and a trim is handed to the UI thread, where the
/// view lets go. While the launcher is up the view keeps the trim for its hide and this answers
/// busy, so the registry asks again; hidden, it answers what the view is about to let go.
struct LauncherImages {
    held: Arc<std::sync::atomic::AtomicUsize>,
    in_use: Arc<std::sync::atomic::AtomicBool>,
    send: crate::shell::Sender,
}

impl flashrail_core::resources::Resource for LauncherImages {
    fn name(&self) -> &'static str {
        "launcher images"
    }
    fn bytes(&self) -> usize {
        self.held.load(std::sync::atomic::Ordering::Relaxed)
    }
    fn trim(&self, level: flashrail_core::resources::Trim) -> flashrail_core::resources::Trimmed {
        use std::sync::atomic::Ordering::SeqCst;
        if level < flashrail_core::resources::Trim::Pressure {
            return flashrail_core::resources::Trimmed::Freed(0);
        }
        self.send.send(crate::shell::Command::Trim(level));
        if self.in_use.load(SeqCst) {
            flashrail_core::resources::Trimmed::Busy
        } else {
            flashrail_core::resources::Trimmed::Freed(self.held.load(SeqCst))
        }
    }
    fn acts_at(&self, level: flashrail_core::resources::Trim) -> bool {
        level >= flashrail_core::resources::Trim::Pressure
    }
    /// The view's kept trim is dropped: memory recovered while the launcher was up.
    fn pressure_over(&self) {
        self.send.send(crate::shell::Command::PressureOver);
    }
}

/// The GPU driver's spare memory, as the brain's memory registry sees it: what uploads left
/// for later ones and the objects whose release Direct3D deferred. Windows says nothing of how
/// much that is, so it counts nothing; every trim asks GPUI to give it back between frames.
struct GpuDriver {
    trim: fn() -> bool,
}

impl flashrail_core::resources::Resource for GpuDriver {
    fn name(&self) -> &'static str {
        "gpu driver"
    }
    fn bytes(&self) -> usize {
        0
    }
    fn trim(&self, _level: flashrail_core::resources::Trim) -> flashrail_core::resources::Trimmed {
        (self.trim)();
        flashrail_core::resources::Trimmed::Freed(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flashrail_core::resources::{Resource, Trim, Trimmed};
    use std::sync::atomic::Ordering::SeqCst;

    fn images(held: usize, up: bool) -> (LauncherImages, crate::shell::Receiver) {
        let (send, queue) = crate::shell::queue();
        let images = LauncherImages {
            held: Arc::new(std::sync::atomic::AtomicUsize::new(held)),
            in_use: Arc::new(std::sync::atomic::AtomicBool::new(up)),
            send,
        };
        (images, queue)
    }

    fn sent(queue: &crate::shell::Receiver) -> Vec<String> {
        std::iter::from_fn(|| queue.try_recv().ok())
            .map(|command| format!("{command:?}"))
            .collect()
    }

    /// While the launcher is up a trim for low memory answers busy, so the registry asks again,
    /// and is sent to the view, which keeps it for the hide; hidden, it answers what the view
    /// is about to let go; a rest's trim is no business of the view's and is sent nowhere.
    #[test]
    fn a_trim_is_busy_while_the_launcher_is_up_and_answers_what_it_holds_when_hidden() {
        let (up, queue) = images(4096, true);
        assert_eq!(up.trim(Trim::Pressure), Trimmed::Busy);
        assert_eq!(sent(&queue), ["Trim(Pressure)"]);
        assert_eq!(up.bytes(), 4096);
        up.in_use.store(false, SeqCst);
        assert_eq!(up.trim(Trim::Critical), Trimmed::Freed(4096));
        assert_eq!(sent(&queue), ["Trim(Critical)"]);
        for level in [Trim::Hidden, Trim::Background] {
            assert_eq!(up.trim(level), Trimmed::Freed(0));
            assert!(!up.acts_at(level));
        }
        assert!(sent(&queue).is_empty(), "a rest's trim reached the view");
    }

    /// Memory recovering is told to the view, which drops the trim it kept.
    #[test]
    fn memory_recovering_is_told_to_the_view() {
        let (images, queue) = images(0, true);
        images.pressure_over();
        assert_eq!(sent(&queue), ["PressureOver"]);
    }

    static GPU_TRIMS_ASKED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    fn count_gpu_trim() -> bool {
        GPU_TRIMS_ASKED.fetch_add(1, SeqCst);
        true
    }

    /// The driver's memory goes at every trim, a rest's included: a hidden launcher is the
    /// moment to give back what a capture's frames left with the driver.
    #[test]
    fn every_trim_asks_the_gpu_driver_to_give_memory_back() {
        let driver = GpuDriver {
            trim: count_gpu_trim,
        };
        let levels = [Trim::Hidden, Trim::Background, Trim::Pressure, Trim::Critical];
        for level in levels {
            assert!(driver.acts_at(level), "{level:?} would not wake for the driver");
            assert_eq!(driver.trim(level), Trimmed::Freed(0));
        }
        assert_eq!(GPU_TRIMS_ASKED.load(SeqCst), levels.len());
    }
}

/// The launcher's window, made and dressed: its handle, its view and its HWND, and whether the
/// backdrop applied to it shows.
pub struct Opened {
    pub window: AnyWindowHandle,
    pub view: Entity<LauncherView>,
    pub hwnd: isize,
    pub backdrop_shown: bool,
}

/// Makes the launcher's window, hidden, at `launcher`'s size and with `look`,
/// and dresses it: the key handler, the subclass, the backdrop, and the
/// brain's own watches on it. Called on the UI thread.
pub fn open_launcher(
    brain: &Arc<dyn Brain>,
    send: &crate::shell::Sender,
    core: Option<&'static flashrail_core::core::Core>,
    (launcher, look): (LauncherSize, Look),
    loaded: theme::Loaded,
    cx: &mut App,
) -> Result<Opened, String> {
    let colours = theme::colours_of(&look);
    let mut hwnd = 0isize;
    let (view_brain, view_send) = (brain.clone(), send.clone());
    let (window, view) = gpui_kit::open_window(launcher_options(launcher, cx), cx, |window, cx| {
        hwnd = hwnd_of(window).unwrap_or(0);
        cx.new(|cx| {
            let mut view = LauncherView::new(colours, view_brain, view_send, window, cx);
            view.set_look(look, theme::typeface(look.font, loaded), cx);
            view.set_size(launcher, cx);
            view
        })
    })
    .map_err(|e| e.to_string())?;
    if hwnd == 0 {
        return Err("GPUI's window has no Win32 handle".to_string());
    }
    launcher::set_current(&view, cx);
    if let Some(core) = core {
        core.resources.register(Arc::new(LauncherImages {
            held: view.read(cx).images_held(),
            in_use: view.read(cx).images_in_use(),
            send: send.clone(),
        }));
        core.resources.register(Arc::new(GpuDriver {
            trim: gpui_windows::trim_gpu,
        }));
    }
    let mine = hwnd;
    intercept_keys(&view, move |window| hwnd_of(window) == Some(mine), cx);
    // Alt+F4, or WM_CLOSE from another program, puts the launcher away
    // rather than destroying it: Flashrail never closes its launcher.
    let hide = send.clone();
    let _ = window.update(cx, |_, window, cx| {
        window.on_window_should_close(cx, move |_, _| {
            guard::guard("the launcher's close", || {
                hide.send(crate::shell::Command::Hide);
                false
            })
        })
    });
    subclass::install(hwnd, send.clone(), brain.clone());
    // What the window says, raised for a screen reader by a provider hosted on it, which goes
    // with the view.
    let announcer = uia::Announcer::new(hwnd);
    view.update(cx, |view, _| {
        view.announce_with(Box::new(move |text| {
            if let Err(why) = announcer.say(text) {
                flashrail_core::say!("could not announce {text:?}: {why}");
            }
        }))
    });
    // The backdrop is applied after the view's background is clear, and
    // nothing changes the window's background appearance after it.
    // A backdrop Windows does not show leaves the page's surface solid (the opaque fallback).
    let backdrop_shown = flashrail_core::summon::apply_launcher_surface(hwnd, look.theme)
        | host_backdrop::refresh(hwnd, &look);
    if !backdrop_shown {
        view.update(cx, |view, cx| {
            view.set_colours(theme::colours_shown(&look, false), cx)
        });
    }
    // GPUI marks the window dark or light from Windows' app mode again when that mode changes
    // (`ImmersiveColorSet`), after its observers run: the theme's own mark goes back on in a task
    // of its own, which runs once that message is handled.
    let observed = view.clone();
    let _ = window.update(cx, |_, window, _| {
        window
            .observe_window_appearance(move |_, cx| {
                let theme = observed.read(cx).theme();
                cx.spawn(async move |_: &mut gpui_kit::AsyncApp| {
                    guard::polled("the window's dark mark", async move {
                        flashrail_core::summon::dark_sheet(mine, theme);
                    })
                    .await
                })
                .detach();
            })
            .detach();
    });
    flashrail_core::system_menu::decline_alt_space(hwnd);
    // No fade or zoom of Windows' own as the launcher is shown or hidden: it is whole in the
    // frame it is shown and gone in the frame it is hidden. A window made again comes here too.
    flashrail_core::capture::without_fade(hwnd, "the launcher");
    if let Some(core) = core {
        flashrail_core::session::watch(core, hwnd);
    }
    Ok(Opened {
        window,
        view,
        hwnd,
        backdrop_shown,
    })
}

/// Every keystroke in a window `ours` names reaches the brain's key table, through `view`,
/// before anything else: what the table takes, nothing below it sees. The view holds the
/// interceptor for as long as it lives.
pub fn intercept_keys(
    view: &Entity<LauncherView>,
    ours: impl Fn(&gpui_kit::Window) -> bool + 'static,
    cx: &mut App,
) {
    let weak = view.downgrade();
    let keys = cx.intercept_keystrokes(move |event, window, cx| {
        guard::guard("the launcher's keys", || {
            if !ours(window) {
                return;
            }
            let Some(view) = weak.upgrade() else {
                return;
            };
            if view.update(cx, |view, cx| view.key(event, window, cx)) {
                cx.stop_propagation();
            }
        })
    });
    view.update(cx, |view, _| view.hold(keys));
}

/// The Win32 handle of a GPUI window.
pub fn hwnd_of(window: &gpui_kit::Window) -> Option<isize> {
    // The trait's method by name: `Window` has an inherent `window_handle` that answers GPUI's own handle.
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(win32) => Some(win32.hwnd.get()),
        _ => None,
    }
}
