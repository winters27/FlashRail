//! The operating system's own objects behind [`Platform`], for the running program.
//!
//! The hotkey crate hands every event to one handler per process, and its
//! handler slot is set by the first event as much as by the first install: an
//! event that arrives before a handler is installed leaves the slot empty for
//! the life of the process, and every later hotkey is lost with no error. So
//! [`RealPlatform::new`] installs the handler before any hotkey can exist, and
//! a process makes one.
//!
//! The handler forwards into the channel [`Platform::take_events`] hands out,
//! so an event raised before the brain reads it waits there instead.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Mutex;

use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

use crate::dictation::capture::Sink;
use crate::dictation::models::{AudioInputDevice, CaptureFormat};
use crate::main_thread::OnMain;
use crate::platform::{
    ClipboardImage, ClipboardUnwatch, HotkeyId, MicrophoneEnd, Platform, PlatformError,
    PlatformEvent, RunEntry,
};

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
}

impl RealPlatform {
    /// Installs the event handler, before any hotkey exists, on the calling thread, which is the UI thread.
    ///
    /// A second one in the same process is refused: its handler could not be
    /// installed, and its hotkeys would never be heard.
    pub fn new() -> Result<RealPlatform, PlatformError> {
        if MADE.swap(true, Ordering::SeqCst) {
            return Err(PlatformError(
                "this process already made its platform, and the hotkey handler can be installed only once"
                    .to_string(),
            ));
        }
        let (raise, events) = std::sync::mpsc::channel();
        let hotkey = raise.clone();
        // Only the press: the release follows every press, and acting on it
        // would undo what the press did.
        GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
            if event.state == HotKeyState::Pressed {
                let _ = hotkey.send(PlatformEvent::Hotkey(event.id));
            }
        }));
        Ok(RealPlatform {
            raise,
            events: Mutex::new(Some(events)),
            hotkeys: OnMain::new(RefCell::new(Hotkeys::default())),
        })
    }

    fn hotkeys(&self) -> Result<&RefCell<Hotkeys>, PlatformError> {
        self.hotkeys
            .get()
            .map_err(|_| PlatformError("hotkeys are registered on the UI thread".to_string()))
    }
}

impl Platform for RealPlatform {
    fn register_hotkey(&self, chord: &str) -> Result<HotkeyId, PlatformError> {
        let hotkey: HotKey = chord
            .parse()
            .map_err(|err| PlatformError(format!("{chord} is not a key Windows can register: {err}")))?;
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

    fn create_tray(&self, _tooltip: &str) -> Result<(), PlatformError> {
        Err(PlatformError("this build has no notification area icon yet".to_string()))
    }

    fn destroy_tray(&self) {}

    fn tray_exists(&self) -> bool {
        false
    }

    fn set_tray_tooltip(&self, _tooltip: &str) {}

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
}
