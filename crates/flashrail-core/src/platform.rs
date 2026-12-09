//! The operating system's process-wide objects the brain uses: hotkeys, the tray icon, the login entry, the clipboard.
//!
//! Each of these is one per process, owned by the UI thread, and announces
//! what happens to it through a callback the hotkey and tray crates allow to
//! be installed only once. So one value owns them: the real one installs
//! those callbacks before any hotkey or icon exists, each forwarding into one
//! channel the brain reads, so an event that arrives before the brain is ready
//! waits in the channel instead of being lost; and [`FakePlatform`] records
//! what it was asked and installs nothing, so the brain's tests never register
//! a key or put an icon in the notification area.
//!
//! The clipboard is here for the same reason: it is the person's, one per
//! session, and a test that wrote to the real one would overwrite whatever
//! they last copied. [`FakePlatform`] keeps a clipboard of its own.
//!
//! So is the microphone: a test must never record the room.
//! [`FakePlatform`] has microphones of its own, which hear what a test says.
//!
//! And the screen: a test must never photograph the person's desk.
//! [`FakePlatform`]'s screen is a rectangle of one colour a test sets.
//!
//! And opening things: a test must never open a page in the person's
//! browser. [`FakePlatform`] records what it was asked to open.

use std::sync::mpsc::{Receiver, Sender};
use std::sync::Mutex;

use crate::dictation::capture::Sink;
use crate::dictation::models::{AudioInputDevice, CaptureFormat};

/// A registered hotkey, as the platform numbers it.
pub type HotkeyId = u32;

/// Something the operating system told Flashrail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlatformEvent {
    /// A registered hotkey was pressed (never its release), and when.
    Hotkey(HotkeyId, std::time::Instant),
    /// The tray icon was clicked; acted on when the button comes up.
    Tray { button: TrayButton, at: (i32, i32) },
    /// An item of the tray menu was chosen.
    Menu(String),
    /// Nothing happened: sent by [`Platform::wake_events`] so a reader
    /// blocked on the channel looks at its stop.
    Wake,
}

pub use crate::real_platform::RealPlatform;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayButton {
    Left,
    Right,
    Middle,
}

/// Flashrail's login entry as the registry holds it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunEntry {
    /// The `Flashrail` value under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
    pub command: Option<String>,
    /// Its bytes under `...\Explorer\StartupApproved\Run`, where Task Manager records a disable.
    pub approved: Option<Vec<u8>>,
}

/// Why the platform refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlatformError(pub String);

impl std::fmt::Display for PlatformError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PlatformError {}

/// The process-wide objects. Hotkey and tray calls are made on the UI thread.
pub trait Platform: Send + Sync {
    /// Registers `chord` (in the accelerator form Flashrail stores, such as `Alt+Space`).
    fn register_hotkey(&self, chord: &str) -> Result<HotkeyId, PlatformError>;
    fn release_hotkey(&self, id: HotkeyId) -> Result<(), PlatformError>;
    /// Releases `previous`, then registers `chord`.
    fn rebind_hotkey(&self, previous: HotkeyId, chord: &str) -> Result<HotkeyId, PlatformError> {
        self.release_hotkey(previous)?;
        self.register_hotkey(chord)
    }
    /// Puts Flashrail's mark in the notification area, the one drawn for the taskbar's theme.
    fn create_tray(&self, tooltip: &str) -> Result<(), PlatformError>;
    fn destroy_tray(&self);
    fn tray_exists(&self) -> bool;
    /// The icon, if there is one, takes the mark for the taskbar's theme and size as they read
    /// now: asked on each system settings broadcast, a display or scale change and Explorer
    /// starting again, and as the launcher is put away (a scale change on a monitor other than
    /// the launcher's reaches no window of Flashrail's), on the UI thread. Nothing for a platform
    /// with no taskbar.
    fn follow_taskbar(&self) {}
    fn set_tray_tooltip(&self, tooltip: &str);
    fn read_run_entry(&self) -> Result<RunEntry, PlatformError>;
    /// Writes the `Run` value, or removes it with `None`.
    fn write_run_command(&self, command: Option<&str>) -> Result<(), PlatformError>;
    fn write_run_approved(&self, bytes: &[u8]) -> Result<(), PlatformError>;
    /// The events channel, taken once by the brain.
    fn take_events(&self) -> Option<Receiver<PlatformEvent>>;
    /// Sends [`PlatformEvent::Wake`] down the events channel, from any thread.
    fn wake_events(&self);

    /// The text on the clipboard, `None` when it holds none (a picture, files, nothing).
    ///
    /// The clipboard calls are made on any thread: each opens the clipboard
    /// and closes it before returning, so none holds it between calls. `Err`
    /// is a clipboard another program has open, which is worth retrying.
    fn clipboard_text(&self) -> Result<Option<String>, PlatformError>;
    /// Puts text on the clipboard in place of whatever was there.
    fn set_clipboard_text(&self, text: &str) -> Result<(), PlatformError>;
    /// Puts formatted text on the clipboard, with the plain text beside it.
    fn set_clipboard_html(&self, html: &str, plain: &str) -> Result<(), PlatformError>;
    /// Puts a picture on the clipboard in place of whatever was there.
    fn set_clipboard_image(&self, image: &ClipboardImage) -> Result<(), PlatformError>;
    /// Empties the clipboard.
    fn clear_clipboard(&self) -> Result<(), PlatformError>;
    /// The clipboard's change count, which rises with every change by anybody.
    fn clipboard_sequence(&self) -> u32;
    /// Whether whoever put this on the clipboard asked for it not to be kept.
    ///
    /// Password managers say so with two formats of their own; nothing of the
    /// contents is read to answer.
    fn clipboard_confidential(&self) -> bool;
    /// The formatted version of the text on the clipboard, as its HTML format
    /// holds it, `None` when the copy offered none.
    fn clipboard_html(&self) -> Option<String>;
    /// The files on the clipboard as Explorer copies them, `None` when it holds no file list.
    ///
    /// `Err` is a clipboard another program has open, as for the text.
    fn clipboard_files(&self) -> Result<Option<Vec<String>>, PlatformError>;
    /// The picture on the clipboard, `None` when it holds none.
    ///
    /// Asks whether there is one before opening the clipboard to decode it,
    /// which holds the clipboard open for as long as the decode takes.
    fn clipboard_image(&self) -> Result<Option<ClipboardImage>, PlatformError>;
    /// Waits for clipboard changes on the calling thread, calling `changed` once
    /// for each, until the end handed to `ready` is called from any thread.
    ///
    /// `ready` runs once, before the first wait. A change made by Flashrail's own
    /// writes counts like anybody else's.
    fn watch_clipboard(
        &self,
        ready: &mut dyn FnMut(ClipboardUnwatch),
        changed: &mut dyn FnMut(),
    ) -> Result<(), PlatformError>;

    /// The microphones that can be recorded from, the default one marked.
    fn microphones(&self) -> Result<Vec<AudioInputDevice>, PlatformError>;
    /// Records from `device`, the default microphone with `None`, until the
    /// end handed to `ready` is called from any thread.
    ///
    /// Waits on the calling thread, which holds the open device; every buffer
    /// goes to `sink` from the device's own thread. `ready` runs once, with
    /// the format opened, after recording has begun; an `Err` returned
    /// before it ran is a device that could not be opened.
    fn record_microphone(
        &self,
        device: Option<&str>,
        sink: Sink,
        ready: &mut dyn FnMut(CaptureFormat, MicrophoneEnd),
    ) -> Result<(), PlatformError>;

    /// Presses Ctrl+V into whatever has the keyboard. Answers whether the
    /// keystrokes were sent; nothing says whether the window took them.
    fn paste(&self) -> bool;

    /// Opens an address or a path in whatever Windows has for it, or with
    /// the program `with` names. The target arrives checked by `reach`;
    /// nothing says whether what opened it showed anything.
    fn open(&self, target: &str, with: Option<&str>) -> Result<(), PlatformError>;

    /// Opens an address with the program `with`, `args` before it on the program's command line
    /// (a browser's profile). The target arrives checked by `reach`, the program known.
    fn open_with_args(
        &self,
        target: &str,
        with: &str,
        args: &[String],
    ) -> Result<(), PlatformError>;

    /// Starts a console program's spec ([`crate::opener::console_spec`]) in a console window of
    /// its own, or elevated through the shell's `runas` verb. Nothing says whether the program
    /// ran: the window is the person's from here.
    fn start_console(
        &self,
        spec: &crate::helper::Spec,
        elevated: bool,
    ) -> Result<(), PlatformError>;

    /// The operating system's own settings rows (SECTION-CS2 8): its pages, the rows it retired
    /// and its policy. Called at an index build, off the UI thread, never at rest. None by
    /// default.
    fn settings_list(&self) -> crate::settings_rows::SettingsList {
        crate::settings_rows::SettingsList::default()
    }

    /// The address schemes a settings row of this platform opens.
    fn settings_schemes(&self) -> &'static [&'static str] {
        &[]
    }

    /// Whether `url` has the shape this platform's settings addresses take.
    fn settings_url_ok(&self, _url: &str) -> bool {
        false
    }

    /// Starts `program` with `parameters` passed whole, through the system's shell so a program
    /// that asks for administrator rights gets the system's prompt. It may wait while that prompt
    /// is up: call it off the runtime's workers.
    fn start(&self, program: &str, _parameters: &str) -> Result<(), PlatformError> {
        Err(PlatformError(format!(
            "there is no shell to start {program} with"
        )))
    }

    /// The rectangle every screen together covers, as left, top, width and
    /// height in the screen's own pixels. It can start at a negative x and y.
    fn virtual_screen(&self) -> (i32, i32, i32, i32);
    /// A picture of a rectangle of the screen (left, top, width, height), in the screen's own pixels.
    ///
    /// Blocks while it reads, so it is called off the runtime's workers.
    fn capture_region(
        &self,
        allowed: &crate::privacy::Allowed,
        area: (i32, i32, i32, i32),
    ) -> Result<crate::capture::Shot, String>;
    /// A picture of one window, whole, even where something sits on top of
    /// it; `fallback` is read from the screen when the window draws blank.
    fn capture_window(
        &self,
        allowed: &crate::privacy::Allowed,
        window: isize,
        fallback: (i32, i32, i32, i32),
    ) -> Result<crate::capture::Shot, String>;

    /// The window Flashrail took the foreground from at the last summon, unless it was one of Flashrail's own.
    fn window_before_summon(&self) -> Option<isize>;
    /// The pressable controls of one window, and the program it belongs to.
    ///
    /// Walks another program's accessibility tree across the process
    /// boundary and blocks while it does, so it is called off the runtime's
    /// workers. Refused when the tree cannot be read or the window has closed.
    fn window_controls(&self, window: isize) -> Result<WindowControls, String>;
    /// The open windows ([`crate::windowing::list`]), which the core's cache of the launcher's
    /// window rows is read from ([`crate::windowing::refresh_behind`]). Blocks while it walks
    /// the desktop, so it is called off the thread about to paint.
    fn open_windows(&self) -> Vec<crate::windowing::Window>;
    /// The machine's memory now, as a hide's memory check reads it; `None` when Windows will
    /// not say.
    fn memory_status(&self) -> Option<MemoryStatus>;
    /// The names in a folder, as Tab's completion reads them: each a file name, a folder's with
    /// a trailing separator. Blocks for as long as the disk takes (a share that does not answer
    /// holds it for SMB's whole timeout), so it is reached only through `Core::folder_reads`.
    fn read_folder(&self, folder: &str) -> Vec<String>;
    /// A look inside a file, for the preview strip. Blocks as [`Platform::read_folder`] does,
    /// so it is reached only through `Core::file_reads`.
    fn look_into(&self, path: &str) -> Option<crate::previews::Look>;
    /// The icon of a file as `icons` makes it, a `data:` URI. Blocks as
    /// [`Platform::read_folder`] does, so it is reached only through `Core::icon_reads` and
    /// `Core::thumbnail_reads` (picture files').
    fn extract_icon(&self, icons: &crate::icons::Icons, path: &str) -> Option<String>;
    /// The browsers Windows lists as installed, each its name and program
    /// ([`crate::browsers::installed_browsers`]): a few registry reads.
    fn installed_browsers(&self) -> Vec<(String, std::path::PathBuf)>;
}

/// Reads held until released, counted as they begin: for a case whose reads must wait as a dead
/// share's do. Set on a [`FakePlatform`] with [`FakePlatform::hold_reads`].
#[derive(Default)]
pub struct ReadGate {
    /// Only the reads of this path wait, when set; every read begun is counted either way.
    only: Option<String>,
    /// Whether a read held and let go then reads the disk, or finds nothing there: a share that
    /// is not on this machine must not be asked about for real.
    shares: bool,
    open: Mutex<bool>,
    opened: std::sync::Condvar,
    begun: Mutex<Vec<String>>,
}

impl ReadGate {
    /// A gate that holds every read, which then reads for real once let go.
    pub fn new() -> std::sync::Arc<ReadGate> {
        std::sync::Arc::new(ReadGate::default())
    }

    /// A gate that holds only the reads of `path`, as given; the rest read for real at once.
    pub fn only(path: &str) -> std::sync::Arc<ReadGate> {
        std::sync::Arc::new(ReadGate {
            only: Some(path.to_string()),
            ..ReadGate::default()
        })
    }

    /// A gate that holds every read, which then finds nothing once let go, as the paths it is
    /// asked about are shares that are not there.
    pub fn shares() -> std::sync::Arc<ReadGate> {
        std::sync::Arc::new(ReadGate {
            shares: true,
            ..ReadGate::default()
        })
    }

    /// Called by a read as it begins: counted, and held until [`ReadGate::release`], at most
    /// sixty seconds, past every wait a case makes on a read it holds, so a case that never
    /// releases ends. Says whether the read then reads.
    fn hold(&self, what: &str) -> bool {
        self.begun
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(what.to_string());
        if self.only.as_deref().is_some_and(|only| only != what) {
            return true;
        }
        let mut open = self.open.lock().unwrap_or_else(|p| p.into_inner());
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while !*open {
            let Some(left) = until.checked_duration_since(std::time::Instant::now()) else {
                break;
            };
            open = self
                .opened
                .wait_timeout(open, left)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
        !self.shares
    }

    /// Lets every read go, those held and those to come.
    pub fn release(&self) {
        *self.open.lock().unwrap_or_else(|p| p.into_inner()) = true;
        self.opened.notify_all();
    }

    /// The paths of the reads that have begun, in order.
    pub fn begun(&self) -> Vec<String> {
        self.begun.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
}

/// The machine's memory as [`Platform::memory_status`] reads it: how much of physical memory
/// is in use (percent + total/available bytes), and the commit left and its limit, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryStatus {
    pub load_percent: u32,
    pub total_bytes: u64,
    pub available_bytes: u64,
    pub commit_left: u64,
    pub commit_limit: u64,
}

impl MemoryStatus {
    /// Half of memory in use and half the commit left: not tight.
    pub const EASY: MemoryStatus = MemoryStatus {
        load_percent: 50,
        total_bytes: 32 << 30,
        available_bytes: 16 << 30,
        commit_left: 16 << 30,
        commit_limit: 32 << 30,
    };
    /// Nine tenths of memory in use: tight (Pressure, not Critical).
    pub const TIGHT: MemoryStatus = MemoryStatus {
        load_percent: 90,
        total_bytes: 32 << 30,
        available_bytes: 3 << 30,
        commit_left: 16 << 30,
        commit_limit: 32 << 30,
    };
    /// Nearly exhausted physical memory and commit: Critical.
    pub const CRITICAL: MemoryStatus = MemoryStatus {
        load_percent: 96,
        total_bytes: 32 << 30,
        available_bytes: 1 << 30,
        commit_left: 512 << 20,
        commit_limit: 32 << 30,
    };
}

/// What [`Platform::window_controls`] read of one window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowControls {
    /// In the order the window has them.
    pub controls: Vec<crate::controls::Control>,
    /// What a person calls the program, from its executable.
    pub app: String,
    /// The program's path, empty when it could not be read.
    pub app_path: String,
}

/// Ends a [`Platform::record_microphone`] wait. Called once, from any thread.
pub type MicrophoneEnd = Box<dyn FnOnce() + Send>;

/// A picture as the clipboard holds it: four bytes per pixel, red, green, blue, alpha, row by row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipboardImage {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}

/// Ends a [`Platform::watch_clipboard`] wait. Called once, from any thread.
pub type ClipboardUnwatch = Box<dyn FnOnce() + Send>;

/// One call [`FakePlatform`] saw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlatformCall {
    RegisterHotkey(String),
    ReleaseHotkey(HotkeyId),
    CreateTray(String),
    DestroyTray,
    SetTrayTooltip(String),
    WriteRunCommand(Option<String>),
    WriteRunApproved(Vec<u8>),
    SetClipboardText(String),
    SetClipboardHtml {
        html: String,
        plain: String,
    },
    SetClipboardImage(ClipboardImage),
    ClearClipboard,
    /// A wait for clipboard changes began.
    WatchClipboard,
    /// A recording was asked of this microphone, `None` the default.
    RecordMicrophone(Option<String>),
    /// Ctrl+V was pressed into whatever had the keyboard.
    Paste,
    /// Something was opened, with the program named or the shell's choice.
    Open {
        target: String,
        with: Option<String>,
    },
    /// A program was started through the shell, its parameters whole.
    Start {
        program: String,
        parameters: String,
    },
    /// An address was opened with a program and arguments before it.
    OpenWithArgs {
        target: String,
        with: String,
        args: Vec<String>,
    },
    /// A console program was started: the spec as built (program, arguments written as they are
    /// handed over, creation flags, the three streams), and whether it was asked elevated.
    StartConsole {
        program: String,
        raw_arguments: Vec<String>,
        flags: u32,
        streams: [crate::helper::Io; 3],
        elevated: bool,
    },
    /// A rectangle of the screen was read: left, top, width, height.
    CaptureRegion((i32, i32, i32, i32)),
    /// One window was read, with the rectangle to fall back on.
    CaptureWindow(isize, (i32, i32, i32, i32)),
    /// One window's controls were read.
    WindowControls(isize),
    /// The tray's mark was asked to follow the taskbar's theme and size.
    FollowTaskbar,
}

/// What [`FakePlatform`]'s screen covers, and the one colour it shows everywhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FakeScreen {
    /// Left, top, width and height; a width or height of 0 is no screen at all.
    pub area: (i32, i32, i32, i32),
    /// Blue, green, red and alpha, the order a picture of the screen holds them in.
    pub bgra: [u8; 4],
}

impl Default for FakeScreen {
    fn default() -> Self {
        FakeScreen {
            area: (0, 0, 0, 0),
            bgra: [0, 0, 0, 255],
        }
    }
}

/// What [`FakePlatform`]'s microphones are and hear.
#[derive(Clone, Debug, PartialEq)]
pub struct FakeMicrophone {
    pub devices: Vec<AudioInputDevice>,
    /// The format every recording opens with.
    pub format: CaptureFormat,
    /// Interleaved samples each recording hears as it begins.
    pub hears: Vec<f32>,
    /// Makes every recording fail to open, saying this.
    pub refuses: Option<String>,
}

impl Default for FakeMicrophone {
    fn default() -> Self {
        FakeMicrophone {
            devices: Vec::new(),
            format: CaptureFormat {
                sample_rate: crate::dictation::resample::TARGET_RATE,
                channels: 1,
            },
            hears: Vec::new(),
            refuses: None,
        }
    }
}

/// What [`FakePlatform`]'s clipboard holds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FakeClipboard {
    pub text: Option<String>,
    pub html: Option<String>,
    pub files: Option<Vec<String>>,
    pub image: Option<ClipboardImage>,
    /// The copy carries a password manager's request not to be kept.
    pub confidential: bool,
    pub sequence: u32,
}

/// A [`Platform`] that records, keeps an in-memory login entry, and installs nothing.
pub struct FakePlatform {
    calls: Mutex<Vec<PlatformCall>>,
    hotkeys: Mutex<Vec<(HotkeyId, String)>>,
    next_id: Mutex<HotkeyId>,
    refused: Mutex<Vec<String>>,
    tray: Mutex<bool>,
    run: Mutex<RunEntry>,
    clipboard: Mutex<FakeClipboard>,
    /// Each clipboard wait in progress, by number: `true` is a change, `false` its end.
    watchers: Mutex<Vec<(u64, Sender<bool>)>>,
    microphone: Mutex<FakeMicrophone>,
    screen: Mutex<FakeScreen>,
    /// The window in front before the summon, and what reading its controls answers.
    in_front: Mutex<Option<(isize, Result<WindowControls, String>)>>,
    /// Recordings in progress.
    recording: std::sync::atomic::AtomicUsize,
    events: Mutex<Option<Receiver<PlatformEvent>>>,
    raise: Sender<PlatformEvent>,
    /// What `memory_status` answers: not tight unless a case says otherwise, so no case reads
    /// the machine it runs on.
    memory: Mutex<Option<MemoryStatus>>,
    /// Where the reads of folders, files and icons wait, when a case holds them.
    reading: Mutex<Option<std::sync::Arc<ReadGate>>>,
    /// Calls are not kept: a cycle gate's own record would be the growth it reads.
    quiet: std::sync::atomic::AtomicBool,
    /// What `installed_browsers` answers: none unless a case says, so no case reads the
    /// registry of the machine it runs on.
    browsers: Mutex<Vec<(String, std::path::PathBuf)>>,
    /// What `open_windows` answers: none unless a case says, so no case reads the desktop of
    /// the machine it runs on.
    windows: Mutex<Vec<crate::windowing::Window>>,
    /// What `settings_list` answers: none unless a case says; a panic once refused.
    settings: Mutex<crate::settings_rows::SettingsList>,
    settings_refused: std::sync::atomic::AtomicBool,
    settings_schemes: Mutex<&'static [&'static str]>,
    /// Where `start` waits, while a case holds it.
    starting: std::sync::Arc<(Mutex<bool>, std::sync::Condvar)>,
}

/// A hold on [`FakePlatform`]'s `start`: every start waits until this is dropped.
pub struct StartHold(std::sync::Arc<(Mutex<bool>, std::sync::Condvar)>);

impl Drop for StartHold {
    fn drop(&mut self) {
        let (held, wake) = &*self.0;
        *held.lock().unwrap_or_else(|p| p.into_inner()) = false;
        wake.notify_all();
    }
}

impl Default for FakePlatform {
    fn default() -> Self {
        let (raise, events) = std::sync::mpsc::channel();
        FakePlatform {
            calls: Mutex::new(Vec::new()),
            hotkeys: Mutex::new(Vec::new()),
            next_id: Mutex::new(1),
            refused: Mutex::new(Vec::new()),
            tray: Mutex::new(false),
            run: Mutex::new(RunEntry::default()),
            clipboard: Mutex::new(FakeClipboard::default()),
            watchers: Mutex::new(Vec::new()),
            microphone: Mutex::new(FakeMicrophone::default()),
            screen: Mutex::new(FakeScreen::default()),
            in_front: Mutex::new(None),
            recording: std::sync::atomic::AtomicUsize::new(0),
            events: Mutex::new(Some(events)),
            raise,
            memory: Mutex::new(Some(MemoryStatus::EASY)),
            reading: Mutex::new(None),
            quiet: std::sync::atomic::AtomicBool::new(false),
            browsers: Mutex::new(Vec::new()),
            windows: Mutex::new(Vec::new()),
            settings: Mutex::new(crate::settings_rows::SettingsList::default()),
            settings_refused: std::sync::atomic::AtomicBool::new(false),
            settings_schemes: Mutex::new(&[]),
            starting: std::sync::Arc::new((Mutex::new(false), std::sync::Condvar::new())),
        }
    }
}

impl FakePlatform {
    pub fn new() -> FakePlatform {
        FakePlatform::default()
    }

    /// What `settings_list` answers from now on.
    pub fn set_settings_list(&self, list: crate::settings_rows::SettingsList) {
        *self.settings.lock().unwrap_or_else(|p| p.into_inner()) = list;
    }

    /// `settings_list` panics from now on: for a case proving it is never asked.
    pub fn refuse_settings_list(&self) {
        self.settings_refused
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// The schemes `settings_schemes` answers; `settings_url_ok` is the Windows shape check.
    pub fn set_settings_schemes(&self, schemes: &'static [&'static str]) {
        *self
            .settings_schemes
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = schemes;
    }

    /// Every `start` waits until the hold is dropped.
    pub fn hold_start(&self) -> StartHold {
        *self.starting.0.lock().unwrap_or_else(|p| p.into_inner()) = true;
        StartHold(self.starting.clone())
    }

    pub fn calls(&self) -> Vec<PlatformCall> {
        self.calls.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// The chords registered now, in registration order.
    pub fn registered(&self) -> Vec<String> {
        self.hotkeys
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .map(|(_, chord)| chord.clone())
            .collect()
    }

    /// Makes a later registration of `chord` fail, as when another program owns it.
    pub fn refuse(&self, chord: &str) {
        self.refused
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(chord.to_string());
    }

    /// Sets the login entry the registry is pretending to hold.
    pub fn set_run_entry(&self, entry: RunEntry) {
        *self.run.lock().unwrap_or_else(|p| p.into_inner()) = entry;
    }

    /// Delivers `event` as the operating system would.
    pub fn raise(&self, event: PlatformEvent) {
        let _ = self.raise.send(event);
    }

    /// What the clipboard holds now.
    pub fn clipboard(&self) -> FakeClipboard {
        self.clipboard
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// Copies `text`, or something that is not text with `None`, as another program would.
    pub fn copy_elsewhere(&self, text: Option<&str>) {
        self.change_clipboard(text.map(str::to_string), None);
    }

    /// Puts `copy` on the clipboard as another program would: its text,
    /// formatting, files, picture and confidentiality. Its sequence is ignored;
    /// the change count rises by one.
    pub fn copy_into(&self, copy: FakeClipboard) {
        self.replace_clipboard(copy);
    }

    /// How many clipboard waits are in progress.
    pub fn watching_clipboard(&self) -> usize {
        self.watchers
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .len()
    }

    /// Sets the microphones, their format, what they hear and whether they open.
    pub fn set_microphone(&self, microphone: FakeMicrophone) {
        *self.microphone.lock().unwrap_or_else(|p| p.into_inner()) = microphone;
    }

    /// How many recordings are in progress.
    pub fn recording(&self) -> usize {
        self.recording.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Sets what the screen covers and the colour every picture of it holds.
    pub fn set_screen(&self, screen: FakeScreen) {
        *self.screen.lock().unwrap_or_else(|p| p.into_inner()) = screen;
    }

    /// Sets the window that was in front before the summon and what reading its controls answers.
    pub fn set_in_front(&self, window: isize, controls: Result<WindowControls, String>) {
        *self.in_front.lock().unwrap_or_else(|p| p.into_inner()) = Some((window, controls));
    }

    /// A picture of `width` by `height` in the screen's colour; none for an empty rectangle.
    fn picture(&self, width: i32, height: i32) -> Result<crate::capture::Shot, String> {
        if width <= 0 || height <= 0 {
            return Err("that rectangle has no pixels".to_string());
        }
        let bgra = self.screen.lock().unwrap_or_else(|p| p.into_inner()).bgra;
        Ok(crate::capture::Shot {
            pixels: bgra.repeat((width * height) as usize),
            width,
            height,
        })
    }

    fn change_clipboard(&self, text: Option<String>, html: Option<String>) {
        self.replace_clipboard(FakeClipboard {
            text,
            html,
            ..FakeClipboard::default()
        });
    }

    /// Replaces the whole clipboard, as any copy does, and tells every wait.
    fn replace_clipboard(&self, copy: FakeClipboard) {
        {
            let mut board = self.clipboard.lock().unwrap_or_else(|p| p.into_inner());
            let sequence = board.sequence + 1;
            *board = FakeClipboard { sequence, ..copy };
        }
        self.watchers
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|(_, wait)| wait.send(true).is_ok());
    }

    fn record(&self, call: PlatformCall) {
        if self.quiet.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        self.calls
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(call);
    }

    /// Keeps no more calls from now on, for a case that counts what the core holds over many
    /// cycles: every call kept is bytes the core does not hold.
    pub fn keep_no_calls(&self) {
        self.quiet.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// What `memory_status` answers from now on.
    pub fn set_memory(&self, status: Option<MemoryStatus>) {
        *self.memory.lock().unwrap_or_else(|p| p.into_inner()) = status;
    }

    /// The browsers `installed_browsers` answers from now on, each a name and its program.
    pub fn set_installed_browsers(&self, browsers: Vec<(String, std::path::PathBuf)>) {
        *self.browsers.lock().unwrap_or_else(|p| p.into_inner()) = browsers;
    }

    /// The windows `open_windows` answers from now on.
    pub fn set_open_windows(&self, windows: Vec<crate::windowing::Window>) {
        *self.windows.lock().unwrap_or_else(|p| p.into_inner()) = windows;
    }

    /// A window as a case names it: `id`, `title` and the program `app`, on the first display,
    /// neither minimized nor maximized, on the desktop on screen.
    pub fn window(id: isize, title: &str, app: &str) -> crate::windowing::Window {
        crate::windowing::Window {
            id,
            title: title.to_string(),
            app: app.to_string(),
            app_path: format!(r"C:\Program Files\{app}\{app}.exe"),
            pid: 4000 + id as u32,
            minimized: false,
            maximized: false,
            rect: crate::windowing::Rect {
                x: 40,
                y: 40,
                width: 800,
                height: 600,
            },
            monitor: 0,
            elsewhere: false,
            desktop: None,
        }
    }

    /// Holds the reads of folders, files and icons at `gate` from now on, as a share that has
    /// stopped answering holds them; the reads themselves are the real ones once let go.
    pub fn hold_reads(&self, gate: std::sync::Arc<ReadGate>) {
        *self.reading.lock().unwrap_or_else(|p| p.into_inner()) = Some(gate);
    }

    /// Waits where a case holds the reads, and says whether this read then reads the disk.
    fn waiting_on(&self, what: &str) -> bool {
        let gate = self
            .reading
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        gate.is_none_or(|gate| gate.hold(what))
    }
}

impl Platform for FakePlatform {
    fn register_hotkey(&self, chord: &str) -> Result<HotkeyId, PlatformError> {
        self.record(PlatformCall::RegisterHotkey(chord.to_string()));
        if self
            .refused
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .any(|c| c.eq_ignore_ascii_case(chord))
        {
            return Err(PlatformError(format!(
                "{chord} is registered by another program"
            )));
        }
        let mut next = self.next_id.lock().unwrap_or_else(|p| p.into_inner());
        let id = *next;
        *next += 1;
        self.hotkeys
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push((id, chord.to_string()));
        Ok(id)
    }

    fn release_hotkey(&self, id: HotkeyId) -> Result<(), PlatformError> {
        self.record(PlatformCall::ReleaseHotkey(id));
        let mut hotkeys = self.hotkeys.lock().unwrap_or_else(|p| p.into_inner());
        let before = hotkeys.len();
        hotkeys.retain(|(k, _)| *k != id);
        if hotkeys.len() == before {
            Err(PlatformError(format!("hotkey {id} is not registered")))
        } else {
            Ok(())
        }
    }

    fn create_tray(&self, tooltip: &str) -> Result<(), PlatformError> {
        self.record(PlatformCall::CreateTray(tooltip.to_string()));
        *self.tray.lock().unwrap_or_else(|p| p.into_inner()) = true;
        Ok(())
    }

    fn destroy_tray(&self) {
        self.record(PlatformCall::DestroyTray);
        *self.tray.lock().unwrap_or_else(|p| p.into_inner()) = false;
    }

    fn tray_exists(&self) -> bool {
        *self.tray.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn set_tray_tooltip(&self, tooltip: &str) {
        self.record(PlatformCall::SetTrayTooltip(tooltip.to_string()));
    }

    fn read_run_entry(&self) -> Result<RunEntry, PlatformError> {
        Ok(self.run.lock().unwrap_or_else(|p| p.into_inner()).clone())
    }

    fn write_run_command(&self, command: Option<&str>) -> Result<(), PlatformError> {
        self.record(PlatformCall::WriteRunCommand(command.map(str::to_string)));
        self.run.lock().unwrap_or_else(|p| p.into_inner()).command = command.map(str::to_string);
        Ok(())
    }

    fn write_run_approved(&self, bytes: &[u8]) -> Result<(), PlatformError> {
        self.record(PlatformCall::WriteRunApproved(bytes.to_vec()));
        self.run.lock().unwrap_or_else(|p| p.into_inner()).approved = Some(bytes.to_vec());
        Ok(())
    }

    fn take_events(&self) -> Option<Receiver<PlatformEvent>> {
        self.events.lock().unwrap_or_else(|p| p.into_inner()).take()
    }

    fn wake_events(&self) {
        let _ = self.raise.send(PlatformEvent::Wake);
    }

    fn clipboard_text(&self) -> Result<Option<String>, PlatformError> {
        Ok(self.clipboard().text)
    }

    fn set_clipboard_text(&self, text: &str) -> Result<(), PlatformError> {
        self.record(PlatformCall::SetClipboardText(text.to_string()));
        self.change_clipboard(Some(text.to_string()), None);
        Ok(())
    }

    fn set_clipboard_html(&self, html: &str, plain: &str) -> Result<(), PlatformError> {
        self.record(PlatformCall::SetClipboardHtml {
            html: html.to_string(),
            plain: plain.to_string(),
        });
        self.change_clipboard(Some(plain.to_string()), Some(html.to_string()));
        Ok(())
    }

    fn set_clipboard_image(&self, image: &ClipboardImage) -> Result<(), PlatformError> {
        self.record(PlatformCall::SetClipboardImage(image.clone()));
        self.replace_clipboard(FakeClipboard {
            image: Some(image.clone()),
            ..FakeClipboard::default()
        });
        Ok(())
    }

    fn clear_clipboard(&self) -> Result<(), PlatformError> {
        self.record(PlatformCall::ClearClipboard);
        self.change_clipboard(None, None);
        Ok(())
    }

    fn clipboard_sequence(&self) -> u32 {
        self.clipboard().sequence
    }

    fn clipboard_confidential(&self) -> bool {
        self.clipboard().confidential
    }

    fn clipboard_html(&self) -> Option<String> {
        self.clipboard().html
    }

    fn clipboard_files(&self) -> Result<Option<Vec<String>>, PlatformError> {
        Ok(self.clipboard().files)
    }

    fn clipboard_image(&self) -> Result<Option<ClipboardImage>, PlatformError> {
        Ok(self.clipboard().image)
    }

    fn watch_clipboard(
        &self,
        ready: &mut dyn FnMut(ClipboardUnwatch),
        changed: &mut dyn FnMut(),
    ) -> Result<(), PlatformError> {
        self.record(PlatformCall::WatchClipboard);
        let (wait, waits) = std::sync::mpsc::channel();
        let end = wait.clone();
        let id = {
            let mut watchers = self.watchers.lock().unwrap_or_else(|p| p.into_inner());
            let id = watchers.iter().map(|(id, _)| id + 1).max().unwrap_or(0);
            watchers.push((id, wait));
            id
        };
        ready(Box::new(move || {
            let _ = end.send(false);
        }));
        while let Ok(true) = waits.recv() {
            changed();
        }
        self.watchers
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|(other, _)| *other != id);
        Ok(())
    }

    fn microphones(&self) -> Result<Vec<AudioInputDevice>, PlatformError> {
        Ok(self
            .microphone
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .devices
            .clone())
    }

    fn record_microphone(
        &self,
        device: Option<&str>,
        sink: Sink,
        ready: &mut dyn FnMut(CaptureFormat, MicrophoneEnd),
    ) -> Result<(), PlatformError> {
        use std::sync::atomic::Ordering;

        self.record(PlatformCall::RecordMicrophone(device.map(str::to_string)));
        let microphone = self
            .microphone
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        if let Some(refused) = microphone.refuses {
            return Err(PlatformError(refused));
        }
        self.recording.fetch_add(1, Ordering::SeqCst);
        let (end, ended) = std::sync::mpsc::channel::<()>();
        ready(
            microphone.format,
            Box::new(move || {
                let _ = end.send(());
            }),
        );
        sink.push(microphone.hears.iter().copied());
        let _ = ended.recv();
        self.recording.fetch_sub(1, Ordering::SeqCst);
        Ok(())
    }

    fn paste(&self) -> bool {
        self.record(PlatformCall::Paste);
        true
    }

    fn open(&self, target: &str, with: Option<&str>) -> Result<(), PlatformError> {
        self.record(PlatformCall::Open {
            target: target.to_string(),
            with: with.map(str::to_string),
        });
        Ok(())
    }

    fn settings_list(&self) -> crate::settings_rows::SettingsList {
        assert!(
            !self
                .settings_refused
                .load(std::sync::atomic::Ordering::SeqCst),
            "the settings list was asked for"
        );
        self.settings
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    fn settings_schemes(&self) -> &'static [&'static str] {
        *self
            .settings_schemes
            .lock()
            .unwrap_or_else(|p| p.into_inner())
    }

    fn settings_url_ok(&self, url: &str) -> bool {
        crate::settings_catalog::url_ok(url)
    }

    fn start(&self, program: &str, parameters: &str) -> Result<(), PlatformError> {
        let (held, wake) = &*self.starting;
        let mut waiting = held.lock().unwrap_or_else(|p| p.into_inner());
        while *waiting {
            waiting = wake.wait(waiting).unwrap_or_else(|p| p.into_inner());
        }
        drop(waiting);
        self.record(PlatformCall::Start {
            program: program.to_string(),
            parameters: parameters.to_string(),
        });
        Ok(())
    }

    fn open_with_args(
        &self,
        target: &str,
        with: &str,
        args: &[String],
    ) -> Result<(), PlatformError> {
        self.record(PlatformCall::OpenWithArgs {
            target: target.to_string(),
            with: with.to_string(),
            args: args.to_vec(),
        });
        Ok(())
    }

    fn start_console(
        &self,
        spec: &crate::helper::Spec,
        elevated: bool,
    ) -> Result<(), PlatformError> {
        self.record(PlatformCall::StartConsole {
            program: spec.program().to_string_lossy().into_owned(),
            raw_arguments: spec
                .raw_arguments()
                .iter()
                .map(|part| part.to_string_lossy().into_owned())
                .collect(),
            flags: spec.flags(),
            streams: spec.streams(),
            elevated,
        });
        Ok(())
    }

    fn virtual_screen(&self) -> (i32, i32, i32, i32) {
        self.screen.lock().unwrap_or_else(|p| p.into_inner()).area
    }

    fn capture_region(
        &self,
        _allowed: &crate::privacy::Allowed,
        area: (i32, i32, i32, i32),
    ) -> Result<crate::capture::Shot, String> {
        self.record(PlatformCall::CaptureRegion(area));
        self.picture(area.2, area.3)
    }

    fn capture_window(
        &self,
        _allowed: &crate::privacy::Allowed,
        window: isize,
        fallback: (i32, i32, i32, i32),
    ) -> Result<crate::capture::Shot, String> {
        self.record(PlatformCall::CaptureWindow(window, fallback));
        self.picture(fallback.2, fallback.3)
    }

    fn window_before_summon(&self) -> Option<isize> {
        self.in_front
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .map(|(window, _)| *window)
    }

    fn window_controls(&self, window: isize) -> Result<WindowControls, String> {
        self.record(PlatformCall::WindowControls(window));
        // A window that has stopped answering, when a case holds its read by this name.
        self.waiting_on(&format!("controls of {window}"));
        match &*self.in_front.lock().unwrap_or_else(|p| p.into_inner()) {
            Some((front, read)) if *front == window => read.clone(),
            _ => Err("that window closed while it was being read".to_string()),
        }
    }

    fn open_windows(&self) -> Vec<crate::windowing::Window> {
        self.windows
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    fn memory_status(&self) -> Option<MemoryStatus> {
        *self.memory.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn follow_taskbar(&self) {
        self.record(PlatformCall::FollowTaskbar);
    }

    fn read_folder(&self, folder: &str) -> Vec<String> {
        if !self.waiting_on(folder) {
            return Vec::new();
        }
        crate::complete::inside(folder)
    }

    fn look_into(&self, path: &str) -> Option<crate::previews::Look> {
        if !self.waiting_on(path) {
            return None;
        }
        crate::previews::look_at(std::path::Path::new(path))
    }

    fn extract_icon(&self, icons: &crate::icons::Icons, path: &str) -> Option<String> {
        if !self.waiting_on(path) {
            return None;
        }
        icons.data_uri(path)
    }

    fn installed_browsers(&self) -> Vec<(String, std::path::PathBuf)> {
        self.browsers
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }
}
