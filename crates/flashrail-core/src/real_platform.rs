//! The operating system's own objects behind [`Platform`], for the running program.
//!
//! The hotkey and tray crates hand every event to one handler per process,
//! and each handler slot is set by the first event as much as by the first
//! install: an event that arrives before a handler is installed leaves the
//! slot empty for the life of the process, and every later one is lost with
//! no error. So [`RealPlatform::new`] installs both handlers before any hotkey
//! or icon can exist, and a process makes one. No menu is ever attached to
//! the icon (the tray menu is a Flashrail window), so the menu crate's handler has
//! nothing to hear and is not installed.
//!
//! The handler forwards into the channel [`Platform::take_events`] hands out,
//! so an event raised before the brain reads it waits there instead.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Mutex;

use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::dictation::capture::Sink;
use crate::dictation::models::{AudioInputDevice, CaptureFormat};
use crate::main_thread::OnMain;
use crate::platform::{
    ClipboardImage, ClipboardUnwatch, HotkeyId, MicrophoneEnd, Platform, PlatformError,
    PlatformEvent, RunEntry, TrayButton,
};

/// The program's own icon, the one its executable carries.
pub const ICON_RESOURCE: u16 = 32512;
/// The tray's flat mark for a dark taskbar (white) and for a light one (near-black), which the
/// app's executable carries beside [`ICON_RESOURCE`].
pub const TRAY_ON_DARK: u16 = 32513;
pub const TRAY_ON_LIGHT: u16 = 32514;

/// The tray mark's resource for a taskbar that is light or not.
pub fn tray_resource(light_taskbar: bool) -> u16 {
    if light_taskbar {
        TRAY_ON_LIGHT
    } else {
        TRAY_ON_DARK
    }
}

/// The tray mark asked for: its resource and the size it is loaded at.
pub type TrayRequest = (u16, Option<(u32, u32)>);

/// The tray's mark for a taskbar that is light or not, at the notification area's own size at
/// `dpi` (`SM_CXSMICON`), so the size fitted for it is the one shown rather than the 32 px
/// default scaled down.
pub fn tray_request(light_taskbar: bool, dpi: u32) -> TrayRequest {
    use windows::Win32::UI::HiDpi::GetSystemMetricsForDpi;
    use windows::Win32::UI::WindowsAndMessaging::SM_CXSMICON;
    // SAFETY: a plain read of a metric at a scale.
    let side = unsafe { GetSystemMetricsForDpi(SM_CXSMICON, dpi) };
    let size = (side > 0).then_some((side as u32, side as u32));
    (tray_resource(light_taskbar), size)
}

/// The scale the taskbar is drawn at now: its own window's, which follows a scale change made
/// in the session, else the system's, which is the scale at sign-in.
fn taskbar_dpi() -> u32 {
    use windows::core::w;
    use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};
    use windows::Win32::UI::WindowsAndMessaging::FindWindowW;
    // SAFETY: a lookup by class name and plain reads of a scale.
    unsafe {
        FindWindowW(w!("Shell_TrayWnd"), None)
            .ok()
            .map(|taskbar| GetDpiForWindow(taskbar))
            .filter(|dpi| *dpi > 0)
            .unwrap_or_else(|| GetDpiForSystem())
    }
}

/// The tray mark the taskbar wants now.
fn tray_wanted() -> TrayRequest {
    tray_request(crate::system::taskbar_light(), taskbar_dpi())
}

/// The tray's mark as `request` names it, or the program's own icon at that size when an
/// executable carries no tray mark (a test's).
fn tray_mark(request: TrayRequest) -> Result<tray_icon::Icon, tray_icon::BadIcon> {
    let (resource, size) = request;
    tray_icon::Icon::from_resource(resource, size)
        .or_else(|_| tray_icon::Icon::from_resource(ICON_RESOURCE, size))
}

/// What the brain hears of a tray event: a click, once its button is up.
///
/// The press is dropped, or one click would summon and dismiss; so are a
/// double click, which Windows reports after its two clicks, and the pointer
/// entering, moving over and leaving the icon, which the crate reports on a
/// timer while it hovers and which would wake the brain for nothing.
pub fn forwarded(event: &TrayIconEvent) -> Option<PlatformEvent> {
    let TrayIconEvent::Click {
        button,
        button_state: MouseButtonState::Up,
        position,
        ..
    } = event
    else {
        return None;
    };
    let button = match button {
        MouseButton::Left => TrayButton::Left,
        MouseButton::Right => TrayButton::Right,
        MouseButton::Middle => TrayButton::Middle,
    };
    Some(PlatformEvent::Tray {
        button,
        at: (position.x as i32, position.y as i32),
    })
}

/// Whether this process has made its platform.
static MADE: AtomicBool = AtomicBool::new(false);

/// The hotkey manager, made by the first registration, and what it holds.
#[derive(Default)]
struct Hotkeys {
    manager: Option<GlobalHotKeyManager>,
    registered: Vec<HotKey>,
}

/// The platform of the running program. One per process, made on the UI thread.
pub struct RealPlatform {
    raise: Sender<PlatformEvent>,
    events: Mutex<Option<Receiver<PlatformEvent>>>,
    hotkeys: OnMain<RefCell<Hotkeys>>,
    tray: OnMain<RefCell<Option<TrayIcon>>>,
    /// The tray mark last set, so a broadcast that changes neither the taskbar's theme nor its
    /// scale changes nothing.
    tray_drawn: Mutex<Option<TrayRequest>>,
    /// This run's read of Windows' own Settings pages: the stamps and the difference from the
    /// built-in list, behind its one lock (SECTION-CS2 6.3).
    settings_live: crate::settings_catalog::live::Live,
}

impl RealPlatform {
    /// Installs the event handlers, before any hotkey or icon exists, on the calling thread, which is the UI thread.
    ///
    /// A second one in the same process is refused: its handlers could not be
    /// installed, and its hotkeys and clicks would never be heard.
    pub fn new() -> Result<RealPlatform, PlatformError> {
        if MADE.swap(true, Ordering::SeqCst) {
            return Err(PlatformError(
                "this process already made its platform, and the event handlers can be installed only once"
                    .to_string(),
            ));
        }
        let (raise, events) = std::sync::mpsc::channel();
        let hotkey = raise.clone();
        // Only the press: the release follows every press, and acting on it
        // would undo what the press did.
        GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
            if event.state == HotKeyState::Pressed {
                // Stamped here, as the press arrives, not where it is read.
                let _ = hotkey.send(PlatformEvent::Hotkey(event.id, std::time::Instant::now()));
            }
        }));
        let tray = raise.clone();
        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            if let Some(event) = forwarded(&event) {
                let _ = tray.send(event);
            }
        }));
        Ok(RealPlatform {
            raise,
            events: Mutex::new(Some(events)),
            hotkeys: OnMain::new(RefCell::new(Hotkeys::default())),
            tray: OnMain::new(RefCell::new(None)),
            tray_drawn: Mutex::new(None),
            settings_live: crate::settings_catalog::live::Live::default(),
        })
    }

    fn hotkeys(&self) -> Result<&RefCell<Hotkeys>, PlatformError> {
        self.hotkeys
            .get()
            .map_err(|_| PlatformError("hotkeys are registered on the UI thread".to_string()))
    }

    fn tray(&self) -> Option<&RefCell<Option<TrayIcon>>> {
        let tray = self.tray.get().ok();
        if tray.is_none() {
            crate::say!("the tray was reached from a thread other than the UI thread");
        }
        tray
    }
}

impl Platform for RealPlatform {
    fn register_hotkey(&self, chord: &str) -> Result<HotkeyId, PlatformError> {
        let normalized = normalize_for_global_hotkey(chord);
        let hotkey: HotKey = normalized.parse().map_err(|err| {
            PlatformError(format!("{chord} is not a key Windows can register: {err}"))
        })?;
        let mut hotkeys = self.hotkeys()?.borrow_mut();
        if hotkeys.manager.is_none() {
            let manager = GlobalHotKeyManager::new()
                .map_err(|err| PlatformError(format!("could not make the hotkey window: {err}")))?;
            hotkeys.manager = Some(manager);
        }
        if let Some(manager) = &hotkeys.manager {
            manager
                .register(hotkey)
                .map_err(|err| PlatformError(err.to_string()))?;
        }
        hotkeys.registered.push(hotkey);
        Ok(hotkey.id())
    }

    fn release_hotkey(&self, id: HotkeyId) -> Result<(), PlatformError> {
        let mut hotkeys = self.hotkeys()?.borrow_mut();
        let Some(at) = hotkeys.registered.iter().position(|one| one.id() == id) else {
            return Err(PlatformError(format!("hotkey {id} is not registered")));
        };
        let hotkey = hotkeys.registered.remove(at);
        match &hotkeys.manager {
            Some(manager) => manager
                .unregister(hotkey)
                .map_err(|err| PlatformError(err.to_string())),
            None => Ok(()),
        }
    }

    fn create_tray(&self, tooltip: &str) -> Result<(), PlatformError> {
        let Some(tray) = self.tray() else {
            return Err(PlatformError(
                "the tray is made on the UI thread".to_string(),
            ));
        };
        if tray.borrow().is_some() {
            return Ok(());
        }
        let wanted = tray_wanted();
        let icon = tray_mark(wanted)
            .map_err(|err| PlatformError(format!("the program carries no icon to show: {err}")))?;
        *self.tray_drawn.lock().unwrap_or_else(|p| p.into_inner()) = Some(wanted);
        let made = TrayIconBuilder::new()
            .with_icon(icon)
            .with_tooltip(tooltip)
            .build()
            .map_err(|err| PlatformError(err.to_string()))?;
        *tray.borrow_mut() = Some(made);
        Ok(())
    }

    fn destroy_tray(&self) {
        if let Some(tray) = self.tray() {
            // Dropping the icon takes it out of the notification area.
            tray.borrow_mut().take();
        }
    }

    fn tray_exists(&self) -> bool {
        self.tray().is_some_and(|tray| tray.borrow().is_some())
    }

    fn follow_taskbar(&self) {
        let Some(tray) = self.tray() else {
            return;
        };
        // Asked from inside a window procedure, so a borrow already taken is a skip, never a
        // panic (an unwind there aborts the process).
        let Ok(held) = tray.try_borrow() else {
            return;
        };
        if let Some(icon) = held.as_ref() {
            let wanted = tray_wanted();
            let mut drawn = self.tray_drawn.lock().unwrap_or_else(|p| p.into_inner());
            if *drawn == Some(wanted) {
                return;
            }
            match tray_mark(wanted) {
                Ok(mark) => match icon.set_icon(Some(mark)) {
                    Ok(()) => *drawn = Some(wanted),
                    Err(err) => crate::say!("could not change the tray's icon: {err}"),
                },
                Err(err) => crate::say!("could not load the tray's icon: {err}"),
            }
        }
    }

    fn set_tray_tooltip(&self, tooltip: &str) {
        if let Some(tray) = self.tray() {
            if let Some(icon) = tray.borrow().as_ref() {
                if let Err(err) = icon.set_tooltip(Some(tooltip)) {
                    crate::say!("could not change the tray's tooltip: {err}");
                }
            }
        }
    }

    fn read_run_entry(&self) -> Result<RunEntry, PlatformError> {
        crate::autostart::registry::read(
            crate::autostart::RUN_KEY,
            crate::autostart::APPROVED_KEY,
            crate::autostart::VALUE,
        )
    }

    fn write_run_command(&self, command: Option<&str>) -> Result<(), PlatformError> {
        crate::autostart::registry::write_command(
            crate::autostart::RUN_KEY,
            crate::autostart::VALUE,
            command,
        )
    }

    fn write_run_approved(&self, bytes: &[u8]) -> Result<(), PlatformError> {
        crate::autostart::registry::write_approved(
            crate::autostart::APPROVED_KEY,
            crate::autostart::VALUE,
            bytes,
        )
    }

    fn take_events(&self) -> Option<Receiver<PlatformEvent>> {
        self.events.lock().unwrap_or_else(|p| p.into_inner()).take()
    }

    fn wake_events(&self) {
        let _ = self.raise.send(PlatformEvent::Wake);
    }

    fn clipboard_text(&self) -> Result<Option<String>, PlatformError> {
        crate::clipboard::monitor::system::text()
    }

    fn set_clipboard_text(&self, text: &str) -> Result<(), PlatformError> {
        crate::clipboard::monitor::system::set_text(text)
    }

    fn set_clipboard_html(&self, html: &str, plain: &str) -> Result<(), PlatformError> {
        crate::clipboard::monitor::system::set_html(html, plain)
    }

    fn set_clipboard_image(&self, image: &ClipboardImage) -> Result<(), PlatformError> {
        crate::clipboard::monitor::system::set_image(image)
    }

    fn clear_clipboard(&self) -> Result<(), PlatformError> {
        crate::clipboard::monitor::system::clear()
    }

    fn clipboard_sequence(&self) -> u32 {
        crate::clipboard::monitor::system::sequence()
    }

    fn clipboard_confidential(&self) -> bool {
        crate::clipboard::monitor::system::confidential()
    }

    fn clipboard_html(&self) -> Option<String> {
        crate::clipboard::monitor::system::html()
    }

    fn clipboard_files(&self) -> Result<Option<Vec<String>>, PlatformError> {
        crate::clipboard::monitor::system::files()
    }

    fn clipboard_image(&self) -> Result<Option<ClipboardImage>, PlatformError> {
        crate::clipboard::monitor::system::image()
    }

    fn watch_clipboard(
        &self,
        ready: &mut dyn FnMut(ClipboardUnwatch),
        changed: &mut dyn FnMut(),
    ) -> Result<(), PlatformError> {
        crate::clipboard::monitor::system::watch(ready, changed)
    }

    fn microphones(&self) -> Result<Vec<AudioInputDevice>, PlatformError> {
        crate::dictation::capture::system::list_input_devices()
            .map_err(|err| PlatformError(err.to_string()))
    }

    fn record_microphone(
        &self,
        device: Option<&str>,
        sink: Sink,
        ready: &mut dyn FnMut(CaptureFormat, MicrophoneEnd),
    ) -> Result<(), PlatformError> {
        crate::dictation::capture::system::record(device, sink, ready)
            .map_err(|err| PlatformError(err.to_string()))
    }

    fn paste(&self) -> bool {
        crate::dictation::paste::chord()
    }

    fn open(&self, target: &str, with: Option<&str>) -> Result<(), PlatformError> {
        crate::opener::open(target, with)
    }

    fn settings_list(&self) -> crate::settings_rows::SettingsList {
        crate::settings_catalog::settings_list(&self.settings_live)
    }

    fn settings_schemes(&self) -> &'static [&'static str] {
        crate::settings_catalog::SCHEMES
    }

    fn settings_url_ok(&self, url: &str) -> bool {
        crate::settings_catalog::url_ok(url)
    }

    fn start(&self, program: &str, parameters: &str) -> Result<(), PlatformError> {
        crate::opener::start(program, parameters)
    }

    fn open_with_args(
        &self,
        target: &str,
        with: &str,
        args: &[String],
    ) -> Result<(), PlatformError> {
        crate::opener::open_with_args(target, with, args)
    }

    fn start_console(
        &self,
        spec: &crate::helper::Spec,
        elevated: bool,
    ) -> Result<(), PlatformError> {
        crate::opener::start_console(spec, elevated)
    }

    fn virtual_screen(&self) -> (i32, i32, i32, i32) {
        crate::capture::virtual_screen()
    }

    fn capture_region(
        &self,
        allowed: &crate::privacy::Allowed,
        area: (i32, i32, i32, i32),
    ) -> Result<crate::capture::Shot, String> {
        crate::capture::region(allowed, area.0, area.1, area.2, area.3)
    }

    fn capture_window(
        &self,
        allowed: &crate::privacy::Allowed,
        window: isize,
        fallback: (i32, i32, i32, i32),
    ) -> Result<crate::capture::Shot, String> {
        crate::capture::window(allowed, window, fallback)
    }

    fn window_before_summon(&self) -> Option<isize> {
        crate::summon::previous_foreground()
    }

    fn window_controls(&self, window: isize) -> Result<crate::platform::WindowControls, String> {
        let controls = crate::controls::read(window)?;
        let Some(about) = crate::windowing::find(window) else {
            return Err("that window closed while it was being read".to_string());
        };
        Ok(crate::platform::WindowControls {
            controls,
            app: about.app,
            app_path: about.app_path,
        })
    }

    fn open_windows(&self) -> Vec<crate::windowing::Window> {
        crate::windowing::list()
    }

    fn memory_status(&self) -> Option<crate::platform::MemoryStatus> {
        use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut status = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        // SAFETY: an owned, sized out-parameter.
        unsafe { GlobalMemoryStatusEx(&mut status) }.ok()?;
        Some(crate::platform::MemoryStatus {
            load_percent: status.dwMemoryLoad,
            total_bytes: status.ullTotalPhys,
            available_bytes: status.ullAvailPhys,
            commit_left: status.ullAvailPageFile,
            commit_limit: status.ullTotalPageFile,
        })
    }

    fn read_folder(&self, folder: &str) -> Vec<String> {
        crate::complete::inside(folder)
    }

    fn look_into(&self, path: &str) -> Option<crate::previews::Look> {
        crate::previews::look_at(std::path::Path::new(path))
    }

    fn extract_icon(&self, icons: &crate::icons::Icons, path: &str) -> Option<String> {
        icons.data_uri(path)
    }

    fn installed_browsers(&self) -> Vec<(String, std::path::PathBuf)> {
        crate::browsers::installed_browsers()
    }
}

/// Normalizes FlashRail's Windows-facing chord spelling (`Win+...`, `Esc`, `PrtSc`) into
/// `global-hotkey 0.8.0`'s `HotKey::from_str` syntax (`Super+...`, `Escape`, `PrintScreen`).
pub(crate) fn normalize_for_global_hotkey(chord: &str) -> String {
    chord
        .split('+')
        .map(|part| match part.trim().to_ascii_lowercase().as_str() {
            "win" | "meta" | "platform" => "Super".to_string(),
            "esc" => "Escape".to_string(),
            "prtsc" | "print screen" => "PrintScreen".to_string(),
            "pgup" => "PageUp".to_string(),
            "pgdn" => "PageDown".to_string(),
            "ins" => "Insert".to_string(),
            "del" => "Delete".to_string(),
            _ => part.trim().to_string(),
        })
        .collect::<Vec<_>>()
        .join("+")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A light taskbar gets the near-black mark and a dark one the white, each its own resource
    /// beside the program's icon.
    #[test]
    fn the_tray_mark_follows_the_taskbar() {
        assert_eq!(tray_resource(true), TRAY_ON_LIGHT);
        assert_eq!(tray_resource(false), TRAY_ON_DARK);
        assert_ne!(TRAY_ON_LIGHT, TRAY_ON_DARK);
        assert!(![TRAY_ON_LIGHT, TRAY_ON_DARK].contains(&ICON_RESOURCE));
    }

    /// The tray's mark is asked for at the notification area's own size at the taskbar's
    /// scale, and every size Windows asks for from 100 to 400 % is one both tray icon files
    /// hold, so none is a neighbor scaled.
    #[test]
    fn the_tray_mark_is_asked_at_a_size_its_files_hold() {
        fn sides(ico: &[u8]) -> Vec<u32> {
            let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
            (0..count)
                .map(|i| match ico[6 + i * 16] {
                    0 => 256,
                    side => u32::from(side),
                })
                .collect()
        }
        let dark = sides(include_bytes!(
            "../../flashrail-native/res/icons/tray-dark.ico"
        ));
        let light = sides(include_bytes!(
            "../../flashrail-native/res/icons/tray-light.ico"
        ));
        assert_eq!(tray_request(false, 96), (TRAY_ON_DARK, Some((16, 16))));
        assert_eq!(tray_request(true, 144), (TRAY_ON_LIGHT, Some((24, 24))));
        for dpi in [96, 120, 144, 168, 192, 216, 240, 288, 336, 384] {
            let (_, size) = tray_request(false, dpi);
            let (side, _) = size.expect("the notification area's size");
            assert!(
                dark.contains(&side) && light.contains(&side),
                "at {dpi} dpi the tray asks for {side} px, which the files lack: {dark:?}"
            );
        }
    }

    #[test]
    fn win_and_print_screen_chords_normalize_for_global_hotkey() {
        for chord in [
            "PrintScreen",
            "Ctrl+PrintScreen",
            "Win+PrintScreen",
            "Shift+Win+S",
            "Ctrl+Alt+Escape",
            "Ctrl+PageUp",
            "Alt+Insert",
        ] {
            let norm = normalize_for_global_hotkey(chord);
            assert!(
                norm.parse::<HotKey>().is_ok(),
                "{chord} -> {norm} must parse in global-hotkey 0.8.0"
            );
        }
    }
}
