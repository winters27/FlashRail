//! The brain's [`Shell`], drawn by GPUI on the UI thread.
//!
//! Every request becomes a [`Command`] on one unbounded queue, from whichever
//! thread asked, and the UI thread's drain applies them in order between
//! GPUI's updates. Nothing here waits for the UI thread, so a worker and the
//! UI can never wait on each other, and a request made before the drain
//! starts (while the brain is being built, or the window made) waits in the
//! queue and is applied once, in order, when it does.
//!
//! The reads (`visible`, `launcher_hwnd`, `own_windows`) are Win32 reads of the
//! one handle the shell holds, answered on the caller's thread.

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::Arc;

use flashrail_core::presenter::{
    DialogFuture, DialogRequest, Dismiss, LauncherSize, Look, MainJob, NotNative, PutAway, Shell,
    Summon, Window,
};

/// Answered once a dismissal has been carried out: the launcher hidden and,
/// for a restoring one, the window that was in front given the keyboard back.
/// Dropped unanswered, it answers too: Flashrail is quitting.
pub type Done = async_channel::Sender<()>;

/// Which media conversion dialog to open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConvertKind {
    Image,
    Video,
}

/// One request for the UI thread.
pub enum Command {
    /// Bring the launcher up, as `Shell::summon` asked.
    Summon(Summon),
    /// The brain dismissed the launcher, its dismissal already counted.
    Dismiss(Dismiss, Done),
    /// The launcher puts itself away, as Escape or a close would: the dismissal is counted here.
    Hide,
    /// The launcher lost the keyboard at this dismissal count; `taken` when a program took it by
    /// itself. Posted by the window's subclass.
    Blur { stamp: u64, taken: bool },
    /// The launcher's window `hwnd` is being destroyed. Posted by the window's subclass.
    Destroyed { hwnd: isize },
    /// Size the launcher, then centre it again on its screen.
    Resize(LauncherSize),
    /// Apply this look to the launcher.
    Restyle(Look),
    /// Give the launcher the keyboard back if it is shown.
    Refocus,
    /// Bring the launcher in front if it is shown and its window is not active.
    Forward,
    /// Show the tray menu at this screen point.
    TrayMenu((i32, i32)),
    /// Run this on the UI thread.
    Job(MainJob),
    /// Ask the person, and answer on the request's own channel.
    Dialog(
        DialogRequest,
        async_channel::Sender<flashrail_core::presenter::DialogAnswer>,
    ),
    /// Quit, and when `restart`, ask to be started again.
    Quit { restart: bool },
    /// Let go of what the launcher holds that this trim level gives up.
    Trim(flashrail_core::resources::Trim),
    /// Memory is no longer low: a trim the launcher kept for its hide is not wanted any more.
    PressureOver,
    /// A compact launcher's window folds to its bar, its bar and widget row, or open, downward
    /// from the bar.
    Fold(flashrail_core::launcher::fold::FoldTo),
    /// Open or focus the native Settings window, optionally navigating to a deep-link section.
    OpenSettings(Option<String>),
    /// Close the native Settings window cleanly if open and answer once closed.
    CloseSettings(Done),
    /// The native Settings window was closed (X, Ctrl+W, Alt+F4, or WM_CLOSE):
    /// release the strong view entity and bus subscriptions if `hwnd` still matches.
    SettingsClosed { hwnd: isize },
    /// Open or focus the native AI Chat window with an explicit intent.
    OpenAsk(flashrail_core::commands::ai::AskOpen),
    /// Close the native AI Chat window cleanly if open and answer once closed.
    CloseAsk(Done),
    /// The native AI Chat window was closed: release its entity and subscriptions if `hwnd` matches.
    AskClosed { hwnd: isize },
    /// Open or restart the transparent click-through Confetti overlay over the launcher's screen.
    OpenConfetti,
    /// Close the Confetti overlay cleanly if open and answer once closed.
    CloseConfetti(Done),
    /// The Confetti overlay finished or closed: release its handle if `hwnd` still matches.
    ConfettiClosed { hwnd: isize },
    /// Open or refresh the native Capture overlay (`Window::Capture`).
    OpenCapture,
    /// Start a delayed capture countdown for this many seconds.
    StartCountdown(u32),
    /// Escape pressed while another window held the keyboard (countdown, capture, or color pick).
    OutsideEsc,
    /// Close the Capture overlay cleanly if open and answer once closed.
    CloseCapture(Done),
    /// The Capture overlay was closed: release its handle if `hwnd` still matches.
    CaptureClosed { hwnd: isize },
    /// Open or refresh the native 13-tool Markup studio (`Window::Markup`).
    OpenMarkup,
    /// Close the Markup studio cleanly if open and answer once closed.
    CloseMarkup(Done),
    /// The Markup studio was closed: release its handle if `hwnd` still matches.
    MarkupClosed { hwnd: isize },
    /// Drain pending pictures from the core pin inbox into floating Pin windows (`Window::Pin`).
    OpenPin,
    /// Close all open Pin windows cleanly and answer once closed.
    ClosePin(Done),
    /// A Pin window was destroyed: prune its handle from the presenter.
    PinClosed { hwnd: isize },
    /// Open or refresh the native Recording Countdown / Indicator (`Window::Record`).
    OpenRecord,
    /// Close the Recording Countdown / Indicator cleanly if open and answer once closed.
    CloseRecord(Done),
    /// Interactive quit asked from the tray menu: stops/finalizes an active recording first and
    /// does not raise `Sender::quit_asked` until forced `Command::Quit` is actually queued.
    InteractiveQuit,
    /// Open the image or video conversion dialog.
    OpenConvert(ConvertKind),
    /// Open or refresh the floating Dictation pill (`Window::Dictation`).
    OpenDictation,
    /// Hide the floating Dictation pill safely between GPUI updates if no session is active.
    HideDictation,
    /// Close the floating Dictation pill cleanly if open and answer once closed.
    CloseDictation(Done),
    /// The Dictation pill was closed: release its handle if `hwnd` still matches.
    DictationClosed { hwnd: isize },
    /// Open or focus the Notes scratchpad window (`Window::Note`) on `id`.
    OpenNote(String),
    /// Close the Notes scratchpad window cleanly if open and answer once closed.
    CloseNote(Done),
    /// The Notes window was closed: release its handle if `hwnd` still matches.
    NoteClosed { hwnd: isize },
}

impl Command {
    /// What it is, by name, with nothing it carries: for the drain's trace.
    pub fn name(&self) -> &'static str {
        match self {
            Command::Summon(Summon::Toggle { .. }) => "summon (toggle)",
            Command::Summon(Summon::Show { .. }) => "summon (show)",
            Command::Summon(_) => "summon (for a view)",
            Command::Dismiss(Dismiss::Restore, _) => "dismiss (restore)",
            Command::Dismiss(..) => "dismiss",
            Command::Hide => "hide",
            Command::Blur { .. } => "blur",
            Command::Destroyed { .. } => "destroyed",
            Command::Resize(_) => "resize",
            Command::Restyle(_) => "restyle",
            Command::Refocus => "refocus",
            Command::Forward => "forward",
            Command::TrayMenu(_) => "tray menu",
            Command::Job(_) => "job",
            Command::Dialog(..) => "dialog",
            Command::Quit { .. } => "quit",
            Command::Trim(_) => "trim",
            Command::PressureOver => "pressure over",
            Command::Fold(_) => "fold",
            Command::OpenSettings(_) => "open settings",
            Command::CloseSettings(_) => "close settings",
            Command::SettingsClosed { .. } => "settings closed",
            Command::OpenAsk(_) => "open ask",
            Command::CloseAsk(_) => "close ask",
            Command::AskClosed { .. } => "ask closed",
            Command::OpenConfetti => "open confetti",
            Command::CloseConfetti(_) => "close confetti",
            Command::ConfettiClosed { .. } => "confetti closed",
            Command::OpenCapture => "open capture",
            Command::StartCountdown(_) => "start countdown",
            Command::OutsideEsc => "outside esc",
            Command::CloseCapture(_) => "close capture",
            Command::CaptureClosed { .. } => "capture closed",
            Command::OpenMarkup => "open markup",
            Command::CloseMarkup(_) => "close markup",
            Command::MarkupClosed { .. } => "markup closed",
            Command::OpenPin => "open pin",
            Command::ClosePin(_) => "close pin",
            Command::PinClosed { .. } => "pin closed",
            Command::OpenRecord => "open record",
            Command::CloseRecord(_) => "close record",
            Command::InteractiveQuit => "interactive quit",
            Command::OpenConvert(ConvertKind::Image) => "open convert image",
            Command::OpenConvert(ConvertKind::Video) => "open convert video",
            Command::OpenDictation => "open dictation",
            Command::HideDictation => "hide dictation",
            Command::CloseDictation(_) => "close dictation",
            Command::DictationClosed { .. } => "dictation closed",
            Command::OpenNote(_) => "open note",
            Command::CloseNote(_) => "close note",
            Command::NoteClosed { .. } => "note closed",
        }
    }
}

impl std::fmt::Debug for Command {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Command::Summon(request) => write!(f, "Summon({request:?})"),
            Command::Dismiss(how, _) => write!(f, "Dismiss({how:?})"),
            Command::Hide => f.write_str("Hide"),
            Command::Blur { stamp, taken } => {
                write!(f, "Blur {{ stamp: {stamp}, taken: {taken} }}")
            }
            Command::Destroyed { hwnd } => write!(f, "Destroyed {{ hwnd: {hwnd:#x} }}"),
            Command::Resize(size) => write!(f, "Resize({size:?})"),
            Command::Restyle(look) => write!(f, "Restyle({look:?})"),
            Command::Refocus => f.write_str("Refocus"),
            Command::Forward => f.write_str("Forward"),
            Command::TrayMenu(at) => write!(f, "TrayMenu({at:?})"),
            Command::Job(_) => f.write_str("Job"),
            Command::Dialog(request, _) => write!(f, "Dialog({request:?})"),
            Command::Quit { restart } => write!(f, "Quit {{ restart: {restart} }}"),
            Command::Trim(level) => write!(f, "Trim({level:?})"),
            Command::PressureOver => f.write_str("PressureOver"),
            Command::Fold(to) => write!(f, "Fold({to:?})"),
            Command::OpenSettings(section) => write!(f, "OpenSettings({section:?})"),
            Command::CloseSettings(_) => f.write_str("CloseSettings"),
            Command::SettingsClosed { hwnd } => write!(f, "SettingsClosed {{ hwnd: {hwnd:#x} }}"),
            Command::OpenAsk(intent) => write!(f, "OpenAsk({intent:?})"),
            Command::CloseAsk(_) => f.write_str("CloseAsk"),
            Command::AskClosed { hwnd } => write!(f, "AskClosed {{ hwnd: {hwnd:#x} }}"),
            Command::OpenConfetti => f.write_str("OpenConfetti"),
            Command::CloseConfetti(_) => f.write_str("CloseConfetti"),
            Command::ConfettiClosed { hwnd } => write!(f, "ConfettiClosed {{ hwnd: {hwnd:#x} }}"),
            Command::OpenCapture => f.write_str("OpenCapture"),
            Command::StartCountdown(secs) => write!(f, "StartCountdown({secs})"),
            Command::OutsideEsc => f.write_str("OutsideEsc"),
            Command::CloseCapture(_) => f.write_str("CloseCapture"),
            Command::CaptureClosed { hwnd } => write!(f, "CaptureClosed {{ hwnd: {hwnd:#x} }}"),
            Command::OpenMarkup => f.write_str("OpenMarkup"),
            Command::CloseMarkup(_) => f.write_str("CloseMarkup"),
            Command::MarkupClosed { hwnd } => write!(f, "MarkupClosed {{ hwnd: {hwnd:#x} }}"),
            Command::OpenPin => f.write_str("OpenPin"),
            Command::ClosePin(_) => f.write_str("ClosePin"),
            Command::PinClosed { hwnd } => write!(f, "PinClosed {{ hwnd: {hwnd:#x} }}"),
            Command::OpenRecord => f.write_str("OpenRecord"),
            Command::CloseRecord(_) => f.write_str("CloseRecord"),
            Command::InteractiveQuit => f.write_str("InteractiveQuit"),
            Command::OpenConvert(kind) => write!(f, "OpenConvert({kind:?})"),
            Command::OpenDictation => f.write_str("OpenDictation"),
            Command::HideDictation => f.write_str("HideDictation"),
            Command::CloseDictation(_) => f.write_str("CloseDictation"),
            Command::DictationClosed { hwnd } => write!(f, "DictationClosed {{ hwnd: {hwnd:#x} }}"),
            Command::OpenNote(id) => write!(f, "OpenNote({id:?})"),
            Command::CloseNote(_) => f.write_str("CloseNote"),
            Command::NoteClosed { hwnd } => write!(f, "NoteClosed {{ hwnd: {hwnd:#x} }}"),
        }
    }
}

/// The sending half of the queue, cheap to clone and usable from any thread.
#[derive(Clone)]
pub struct Sender {
    queue: async_channel::Sender<Command>,
    /// Raised when a quit is queued, before the drain applies it: from then on no new work is
    /// taken on, though the drain may not have reached the quit yet.
    quit: Arc<AtomicBool>,
}

impl Sender {
    /// Queues `command`. Once the drain has gone, it is dropped: Flashrail is quitting.
    pub fn send(&self, command: Command) {
        if matches!(command, Command::Quit { .. }) {
            self.quit.store(true, Ordering::SeqCst);
        }
        let _ = self.queue.try_send(command);
    }

    /// Whether a quit has been queued on this queue, applied or not.
    pub fn quit_asked(&self) -> bool {
        self.quit.load(Ordering::SeqCst)
    }
}

/// The queue's receiving half, for the drain.
pub type Receiver = async_channel::Receiver<Command>;

/// The queue: the sender for the shell and the subclass, the receiver for the drain.
pub fn queue() -> (Sender, Receiver) {
    let (send, receive) = async_channel::unbounded();
    (
        Sender {
            queue: send,
            quit: Arc::new(AtomicBool::new(false)),
        },
        receive,
    )
}

/// How many applied commands the shell keeps ([`NativeShell::applied`]).
pub const APPLIED_KEPT: usize = 32;

/// One command the drain applied: what it was, the driver's state before and after, and what the
/// driver read and did for it (at most six named).
#[derive(Clone, Copy, Debug)]
pub struct Applied {
    pub command: &'static str,
    pub before: flashrail_core::launcher::lifecycle::State,
    pub after: flashrail_core::launcher::lifecycle::State,
    pub effects: [&'static str; 6],
    pub at: std::time::Instant,
}

impl std::fmt::Display for Applied {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let effects: Vec<&str> = self
            .effects
            .iter()
            .copied()
            .filter(|e| !e.is_empty())
            .collect();
        write!(
            f,
            "{}: {:?} -> {:?}, {}",
            self.command,
            self.before,
            self.after,
            if effects.is_empty() {
                "no step".to_string()
            } else {
                effects.join(", ")
            }
        )
    }
}

/// The presenter's side of every request the brain makes.
pub struct NativeShell {
    send: Sender,
    /// The launcher's HWND, 0 while it has no window.
    launcher: AtomicIsize,
    /// The Settings window's HWND, 0 while closed.
    settings: AtomicIsize,
    /// The AI Chat window's HWND, 0 while closed.
    ask: AtomicIsize,
    /// The Confetti overlay window's HWND, 0 while closed.
    confetti: AtomicIsize,
    /// The Capture overlay window's HWND, 0 while closed.
    capture: AtomicIsize,
    /// The Markup studio window's HWND, 0 while closed.
    markup: AtomicIsize,
    /// All open Pin window HWNDs.
    pins: std::sync::Mutex<Vec<isize>>,
    /// The Recording HUD window's HWND, 0 while closed.
    record: AtomicIsize,
    /// The Convert image dialog window's HWND, 0 while closed.
    convert_image: AtomicIsize,
    /// The Convert video dialog window's HWND, 0 while closed.
    convert_video: AtomicIsize,
    /// The custom glass tray menu window's HWND, 0 while closed.
    tray: AtomicIsize,
    /// The scrolling capture HUD window's HWND, 0 while closed.
    scroll_hud: AtomicIsize,
    /// Active passive toast window HWNDs.
    toasts: std::sync::Mutex<Vec<isize>>,
    /// The click-rings overlay window's HWND, 0 while closed.
    click_rings: AtomicIsize,
    /// The delayed/recording countdown overlay window's HWND, 0 while closed.
    countdown: AtomicIsize,
    /// The floating recording indicator window's HWND, 0 while closed.
    indicator: AtomicIsize,
    /// The floating dictation pill window's HWND, 0 while closed.
    dictation: AtomicIsize,
    /// The notes scratchpad window's HWND, 0 while closed.
    note: AtomicIsize,
    /// The last commands the drain applied, newest last, so a real-window case that waits in
    /// vain can say how the driver got where it is (CB2 M5). A few bytes a command, no
    /// allocation once full; nothing runs to keep it.
    applied: std::sync::Mutex<std::collections::VecDeque<Applied>>,
}

impl NativeShell {
    pub fn new(send: Sender) -> NativeShell {
        NativeShell {
            send,
            launcher: AtomicIsize::new(0),
            settings: AtomicIsize::new(0),
            ask: AtomicIsize::new(0),
            confetti: AtomicIsize::new(0),
            capture: AtomicIsize::new(0),
            markup: AtomicIsize::new(0),
            pins: std::sync::Mutex::new(Vec::new()),
            record: AtomicIsize::new(0),
            convert_image: AtomicIsize::new(0),
            convert_video: AtomicIsize::new(0),
            tray: AtomicIsize::new(0),
            scroll_hud: AtomicIsize::new(0),
            toasts: std::sync::Mutex::new(Vec::new()),
            click_rings: AtomicIsize::new(0),
            countdown: AtomicIsize::new(0),
            indicator: AtomicIsize::new(0),
            dictation: AtomicIsize::new(0),
            note: AtomicIsize::new(0),
            applied: std::sync::Mutex::new(std::collections::VecDeque::with_capacity(APPLIED_KEPT)),
        }
    }

    /// Notes a command the drain applied, dropping the oldest past [`APPLIED_KEPT`].
    pub fn note_applied(&self, step: Applied) {
        let mut applied = self.applied.lock().unwrap_or_else(|p| p.into_inner());
        if applied.len() == APPLIED_KEPT {
            applied.pop_front();
        }
        applied.push_back(step);
    }

    /// The last commands the drain applied, oldest first.
    pub fn applied(&self) -> Vec<Applied> {
        self.applied
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .copied()
            .collect()
    }

    /// The driver's state after the last command the drain applied; `None` before the first.
    pub fn driver_state(&self) -> Option<flashrail_core::launcher::lifecycle::State> {
        self.applied
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .back()
            .map(|step| step.after)
    }

    /// Records the launcher's window, or that it has none (0).
    pub fn set_launcher(&self, hwnd: isize) {
        self.launcher.store(hwnd, Ordering::SeqCst);
    }

    fn launcher(&self) -> Option<isize> {
        let hwnd = self.launcher.load(Ordering::SeqCst);
        (hwnd != 0).then_some(hwnd)
    }

    /// Records the native Settings window handle, or 0 once closed.
    pub fn set_settings(&self, hwnd: isize) {
        self.settings.store(hwnd, Ordering::SeqCst);
    }

    /// Clears the stored Settings window handle only if it still matches `hwnd`.
    pub fn clear_settings(&self, hwnd: isize) {
        let _ = self
            .settings
            .compare_exchange(hwnd, 0, Ordering::SeqCst, Ordering::SeqCst);
    }

    fn settings(&self) -> Option<isize> {
        let hwnd = self.settings.load(Ordering::SeqCst);
        (hwnd != 0).then_some(hwnd)
    }

    /// Records the native AI Chat window handle, or 0 once closed.
    pub fn set_ask(&self, hwnd: isize) {
        self.ask.store(hwnd, Ordering::SeqCst);
    }

    /// Clears the stored AI Chat window handle only if it still matches `hwnd`.
    pub fn clear_ask(&self, hwnd: isize) {
        let _ = self
            .ask
            .compare_exchange(hwnd, 0, Ordering::SeqCst, Ordering::SeqCst);
    }

    fn ask(&self) -> Option<isize> {
        let hwnd = self.ask.load(Ordering::SeqCst);
        (hwnd != 0).then_some(hwnd)
    }

    /// Records the native Confetti overlay window handle, or 0 once closed.
    pub fn set_confetti(&self, hwnd: isize) {
        self.confetti.store(hwnd, Ordering::SeqCst);
    }

    /// Clears the stored Confetti overlay handle only if it still matches `hwnd`.
    pub fn clear_confetti(&self, hwnd: isize) {
        let _ = self
            .confetti
            .compare_exchange(hwnd, 0, Ordering::SeqCst, Ordering::SeqCst);
    }

    fn confetti(&self) -> Option<isize> {
        let hwnd = self.confetti.load(Ordering::SeqCst);
        (hwnd != 0).then_some(hwnd)
    }

    pub fn set_dictation(&self, hwnd: isize) {
        self.dictation.store(hwnd, Ordering::SeqCst);
    }

    pub fn clear_dictation(&self, hwnd: isize) {
        let _ = self
            .dictation
            .compare_exchange(hwnd, 0, Ordering::SeqCst, Ordering::SeqCst);
    }

    fn dictation(&self) -> Option<isize> {
        let hwnd = self.dictation.load(Ordering::SeqCst);
        (hwnd != 0).then_some(hwnd)
    }

    pub fn set_note(&self, hwnd: isize) {
        self.note.store(hwnd, Ordering::SeqCst);
    }

    pub fn clear_note(&self, hwnd: isize) {
        let _ = self
            .note
            .compare_exchange(hwnd, 0, Ordering::SeqCst, Ordering::SeqCst);
    }

    fn note(&self) -> Option<isize> {
        let hwnd = self.note.load(Ordering::SeqCst);
        (hwnd != 0).then_some(hwnd)
    }

    pub fn set_capture(&self, hwnd: isize) {
        self.capture.store(hwnd, Ordering::SeqCst);
    }

    pub fn clear_capture(&self, hwnd: isize) {
        let _ = self
            .capture
            .compare_exchange(hwnd, 0, Ordering::SeqCst, Ordering::SeqCst);
    }

    fn capture(&self) -> Option<isize> {
        let hwnd = self.capture.load(Ordering::SeqCst);
        (hwnd != 0).then_some(hwnd)
    }

    pub fn set_markup(&self, hwnd: isize) {
        self.markup.store(hwnd, Ordering::SeqCst);
    }

    pub fn clear_markup(&self, hwnd: isize) {
        let _ = self
            .markup
            .compare_exchange(hwnd, 0, Ordering::SeqCst, Ordering::SeqCst);
    }

    fn markup(&self) -> Option<isize> {
        let hwnd = self.markup.load(Ordering::SeqCst);
        (hwnd != 0).then_some(hwnd)
    }

    pub fn add_pin(&self, hwnd: isize) {
        if hwnd == 0 {
            return;
        }
        let mut pins = self.pins.lock().unwrap_or_else(|p| p.into_inner());
        if !pins.contains(&hwnd) {
            pins.push(hwnd);
        }
    }

    pub fn remove_pin(&self, hwnd: isize) {
        let mut pins = self.pins.lock().unwrap_or_else(|p| p.into_inner());
        pins.retain(|&h| h != hwnd);
    }

    pub fn pins_list(&self) -> Vec<isize> {
        self.pins
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub fn set_record(&self, hwnd: isize) {
        self.record.store(hwnd, Ordering::SeqCst);
    }

    pub fn clear_record(&self, hwnd: isize) {
        let _ = self
            .record
            .compare_exchange(hwnd, 0, Ordering::SeqCst, Ordering::SeqCst);
    }

    fn record(&self) -> Option<isize> {
        let hwnd = self.record.load(Ordering::SeqCst);
        (hwnd != 0).then_some(hwnd)
    }

    pub fn set_tray(&self, hwnd: isize) {
        self.tray.store(hwnd, Ordering::SeqCst);
    }

    pub fn clear_tray(&self, hwnd: isize) {
        let _ = self
            .tray
            .compare_exchange(hwnd, 0, Ordering::SeqCst, Ordering::SeqCst);
    }

    fn tray(&self) -> Option<isize> {
        let hwnd = self.tray.load(Ordering::SeqCst);
        (hwnd != 0).then_some(hwnd)
    }

    pub fn set_scroll_hud(&self, hwnd: isize) {
        self.scroll_hud.store(hwnd, Ordering::SeqCst);
    }

    pub fn clear_scroll_hud(&self, hwnd: isize) {
        let _ = self
            .scroll_hud
            .compare_exchange(hwnd, 0, Ordering::SeqCst, Ordering::SeqCst);
    }

    fn scroll_hud(&self) -> Option<isize> {
        let hwnd = self.scroll_hud.load(Ordering::SeqCst);
        (hwnd != 0).then_some(hwnd)
    }

    pub fn add_toast(&self, hwnd: isize) {
        if hwnd == 0 {
            return;
        }
        let mut toasts = self.toasts.lock().unwrap_or_else(|p| p.into_inner());
        if !toasts.contains(&hwnd) {
            toasts.push(hwnd);
        }
    }

    pub fn remove_toast(&self, hwnd: isize) {
        let mut toasts = self.toasts.lock().unwrap_or_else(|p| p.into_inner());
        toasts.retain(|&h| h != hwnd);
    }

    fn toasts_list(&self) -> Vec<isize> {
        self.toasts
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub fn set_click_rings(&self, hwnd: isize) {
        self.click_rings.store(hwnd, Ordering::SeqCst);
    }

    pub fn clear_click_rings(&self, hwnd: isize) {
        let _ = self
            .click_rings
            .compare_exchange(hwnd, 0, Ordering::SeqCst, Ordering::SeqCst);
    }

    fn click_rings(&self) -> Option<isize> {
        let hwnd = self.click_rings.load(Ordering::SeqCst);
        (hwnd != 0).then_some(hwnd)
    }

    pub fn set_countdown(&self, hwnd: isize) {
        self.countdown.store(hwnd, Ordering::SeqCst);
    }

    pub fn clear_countdown(&self, hwnd: isize) {
        let _ = self
            .countdown
            .compare_exchange(hwnd, 0, Ordering::SeqCst, Ordering::SeqCst);
    }

    fn countdown(&self) -> Option<isize> {
        let hwnd = self.countdown.load(Ordering::SeqCst);
        (hwnd != 0).then_some(hwnd)
    }

    pub fn set_indicator(&self, hwnd: isize) {
        self.indicator.store(hwnd, Ordering::SeqCst);
    }

    pub fn clear_indicator(&self, hwnd: isize) {
        let _ = self
            .indicator
            .compare_exchange(hwnd, 0, Ordering::SeqCst, Ordering::SeqCst);
    }

    fn indicator(&self) -> Option<isize> {
        let hwnd = self.indicator.load(Ordering::SeqCst);
        (hwnd != 0).then_some(hwnd)
    }

    pub fn set_convert_image(&self, hwnd: isize) {
        self.convert_image.store(hwnd, Ordering::SeqCst);
    }

    pub fn clear_convert_image(&self, hwnd: isize) {
        let _ = self
            .convert_image
            .compare_exchange(hwnd, 0, Ordering::SeqCst, Ordering::SeqCst);
    }

    fn convert_image(&self) -> Option<isize> {
        let hwnd = self.convert_image.load(Ordering::SeqCst);
        (hwnd != 0).then_some(hwnd)
    }

    pub fn set_convert_video(&self, hwnd: isize) {
        self.convert_video.store(hwnd, Ordering::SeqCst);
    }

    pub fn clear_convert_video(&self, hwnd: isize) {
        let _ = self
            .convert_video
            .compare_exchange(hwnd, 0, Ordering::SeqCst, Ordering::SeqCst);
    }

    fn convert_video(&self) -> Option<isize> {
        let hwnd = self.convert_video.load(Ordering::SeqCst);
        (hwnd != 0).then_some(hwnd)
    }

    /// Removes `hwnd` from whichever auxiliary or pin slot holds it (called on `WM_NCDESTROY`).
    pub fn unregister_window(&self, hwnd: isize) {
        if hwnd == 0 {
            return;
        }
        self.remove_pin(hwnd);
        self.clear_convert_image(hwnd);
        self.clear_convert_video(hwnd);
        self.clear_tray(hwnd);
        self.clear_scroll_hud(hwnd);
        self.remove_toast(hwnd);
        self.clear_click_rings(hwnd);
        self.clear_countdown(hwnd);
        self.clear_indicator(hwnd);
    }
}

/// Parses a `countdown:<secs>` route for `Window::Capture`.
pub fn parse_countdown_route(route: &str) -> Option<u32> {
    route.strip_prefix("countdown:")?.trim().parse::<u32>().ok()
}

/// Parses an optional `section=<id>` query parameter from a Settings route.
pub fn parse_settings_route(route: &str) -> Option<String> {
    let (_, query) = route.split_once('?')?;
    for pair in query.split('&') {
        if let Some(value) = pair.strip_prefix("section=") {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

pub fn parse_note_route(route: &str) -> String {
    let Some((_, query)) = route.split_once('?') else {
        return String::new();
    };
    for pair in query.split('&') {
        if let Some(value) = pair.strip_prefix("id=") {
            return value.trim().to_string();
        }
    }
    String::new()
}

/// Whether the window `hwnd` is on the screen.
pub fn is_visible(hwnd: isize) -> bool {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::IsWindowVisible;
    // SAFETY: takes a handle by value; a window that has gone answers false.
    unsafe { IsWindowVisible(HWND(hwnd as *mut core::ffi::c_void)) }.as_bool()
}

impl Shell for NativeShell {
    fn summon(&self, request: Summon) {
        self.send.send(Command::Summon(request));
    }

    fn dismiss(&self, how: Dismiss) -> PutAway {
        let (done, put_away) = async_channel::bounded(1);
        self.send.send(Command::Dismiss(how, done));
        Box::pin(async move {
            // An error is the drain dropping the request as Flashrail quits: done too.
            let _ = put_away.recv().await;
        })
    }

    fn visible(&self, window: Window) -> bool {
        match window {
            Window::Launcher => self.launcher().is_some_and(is_visible),
            Window::Settings => self.settings().is_some_and(is_visible),
            Window::Ask => self.ask().is_some_and(is_visible),
            Window::Confetti => self.confetti().is_some_and(is_visible),
            Window::Capture => self.capture().is_some_and(is_visible),
            Window::Markup => self.markup().is_some_and(is_visible),
            Window::Pin => self.pins_list().into_iter().any(is_visible),
            Window::Record => {
                self.record().is_some_and(is_visible)
                    || self.indicator().is_some_and(is_visible)
                    || self.countdown().is_some_and(is_visible)
            }
            Window::Dictation => self.dictation().is_some_and(is_visible),
            Window::Note => self.note().is_some_and(is_visible),
            Window::TrayMenu => self.tray().is_some_and(is_visible),
        }
    }

    fn anything_visible(&self) -> bool {
        self.visible(Window::Launcher)
            || self.visible(Window::Settings)
            || self.visible(Window::Ask)
            || self.visible(Window::Markup)
            || self.visible(Window::Capture)
            || self.visible(Window::Pin)
            || self.visible(Window::Record)
            || self.visible(Window::Note)
            || self.visible(Window::Dictation)
    }

    fn launcher_hwnd(&self) -> Option<isize> {
        self.launcher()
    }

    fn own_windows(&self) -> Vec<isize> {
        self.launcher()
            .into_iter()
            .chain(self.settings())
            .chain(self.ask())
            .chain(self.confetti())
            .chain(self.capture())
            .chain(self.markup())
            .chain(self.pins_list())
            .chain(self.record())
            .chain(self.note())
            .chain(self.convert_image())
            .chain(self.convert_video())
            .chain(self.tray())
            .chain(self.scroll_hud())
            .chain(self.toasts_list())
            .chain(self.click_rings())
            .chain(self.countdown())
            .chain(self.indicator())
            .chain(self.dictation())
            .collect()
    }

    fn resize_launcher(&self, size: LauncherSize) {
        self.send.send(Command::Resize(size));
    }

    fn restyle(&self, look: Look) {
        self.send.send(Command::Restyle(look));
    }

    fn refocus_launcher(&self) {
        self.send.send(Command::Refocus);
    }

    fn forward_launcher(&self) {
        self.send.send(Command::Forward);
    }

    fn tray_menu(&self, at: (i32, i32)) {
        self.send.send(Command::TrayMenu(at));
    }

    fn can_open(&self, window: Window) -> bool {
        matches!(
            window,
            Window::Settings
                | Window::Ask
                | Window::Confetti
                | Window::Capture
                | Window::Markup
                | Window::Pin
                | Window::Record
                | Window::Dictation
                | Window::Note
        )
    }

    fn open(&self, window: Window, route: &str) -> Result<(), NotNative> {
        match window {
            Window::Settings => {
                self.send
                    .send(Command::OpenSettings(parse_settings_route(route)));
                Ok(())
            }
            Window::Ask => {
                let intent = flashrail_core::commands::ai::parse_ask_route(route);
                self.send.send(Command::OpenAsk(intent));
                Ok(())
            }
            Window::Confetti => {
                self.send.send(Command::OpenConfetti);
                Ok(())
            }
            Window::Capture => {
                if let Some(secs) = parse_countdown_route(route) {
                    self.send.send(Command::StartCountdown(secs));
                } else {
                    self.send.send(Command::OpenCapture);
                }
                Ok(())
            }
            Window::Markup => {
                self.send.send(Command::OpenMarkup);
                Ok(())
            }
            Window::Pin => {
                self.send.send(Command::OpenPin);
                Ok(())
            }
            Window::Record => {
                self.send.send(Command::OpenRecord);
                Ok(())
            }
            Window::Dictation => {
                self.send.send(Command::OpenDictation);
                Ok(())
            }
            Window::Note => {
                self.send.send(Command::OpenNote(parse_note_route(route)));
                Ok(())
            }
            other => Err(NotNative(other)),
        }
    }

    fn put_away(&self, window: Window) -> PutAway {
        match window {
            Window::Settings => {
                let (done, closed) = async_channel::bounded(1);
                self.send.send(Command::CloseSettings(done));
                Box::pin(async move {
                    let _ = closed.recv().await;
                })
            }
            Window::Ask => {
                let (done, closed) = async_channel::bounded(1);
                self.send.send(Command::CloseAsk(done));
                Box::pin(async move {
                    let _ = closed.recv().await;
                })
            }
            Window::Confetti => {
                let (done, closed) = async_channel::bounded(1);
                self.send.send(Command::CloseConfetti(done));
                Box::pin(async move {
                    let _ = closed.recv().await;
                })
            }
            Window::Capture => {
                let (done, closed) = async_channel::bounded(1);
                self.send.send(Command::CloseCapture(done));
                Box::pin(async move {
                    let _ = closed.recv().await;
                })
            }
            Window::Markup => {
                let (done, closed) = async_channel::bounded(1);
                self.send.send(Command::CloseMarkup(done));
                Box::pin(async move {
                    let _ = closed.recv().await;
                })
            }
            Window::Pin => {
                let (done, closed) = async_channel::bounded(1);
                self.send.send(Command::ClosePin(done));
                Box::pin(async move {
                    let _ = closed.recv().await;
                })
            }
            Window::Record => {
                let (done, closed) = async_channel::bounded(1);
                self.send.send(Command::CloseRecord(done));
                Box::pin(async move {
                    let _ = closed.recv().await;
                })
            }
            Window::Dictation => {
                let (done, closed) = async_channel::bounded(1);
                self.send.send(Command::CloseDictation(done));
                Box::pin(async move {
                    let _ = closed.recv().await;
                })
            }
            Window::Note => {
                let (done, closed) = async_channel::bounded(1);
                self.send.send(Command::CloseNote(done));
                Box::pin(async move {
                    let _ = closed.recv().await;
                })
            }
            _ => Box::pin(std::future::ready(())),
        }
    }

    fn dialog(&self, request: DialogRequest) -> DialogFuture {
        let cancelled = request.cancelled();
        let (answer, answered) = async_channel::bounded(1);
        self.send.send(Command::Dialog(request, answer));
        Box::pin(async move { answered.recv().await.unwrap_or(cancelled) })
    }

    fn run_on_main(&self, job: MainJob) {
        self.send.send(Command::Job(job));
    }

    fn exit(&self, _code: i32) {
        self.send.send(Command::Quit { restart: false });
    }

    fn restart(&self) {
        self.send.send(Command::Quit { restart: true });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every request made before anything reads the queue waits there, in the
    /// order it was made, and is read once.
    #[test]
    fn requests_before_the_drain_wait_in_order() {
        let (send, receive) = queue();
        let shell = NativeShell::new(send);
        shell.summon(Summon::Welcome);
        shell.refocus_launcher();
        drop(shell.dismiss(Dismiss::Blur));
        let read: Vec<String> = std::iter::from_fn(|| receive.try_recv().ok())
            .map(|c| format!("{c:?}"))
            .collect();
        assert_eq!(read, ["Summon(Welcome)", "Refocus", "Dismiss(Blur)"]);
        assert!(receive.try_recv().is_err(), "a request was read twice");
    }

    /// A job never runs inside the call that asked for it, even on the UI thread.
    #[test]
    fn a_job_is_queued_not_run() {
        let (send, receive) = queue();
        let shell = NativeShell::new(send);
        let ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = ran.clone();
        shell.run_on_main(Box::new(move || flag.store(true, Ordering::SeqCst)));
        assert!(!ran.load(Ordering::SeqCst));
        let Ok(Command::Job(job)) = receive.try_recv() else {
            panic!("the job was not queued");
        };
        job();
        assert!(ran.load(Ordering::SeqCst));
    }

    /// With no window the shell answers that nothing is shown and owns nothing.
    #[test]
    fn no_window_shows_nothing() {
        let (send, _receive) = queue();
        let shell = NativeShell::new(send);
        assert!(!shell.visible(Window::Launcher));
        assert_eq!(shell.launcher_hwnd(), None);
        assert!(shell.own_windows().is_empty());
        shell.set_launcher(0x10);
        assert_eq!(shell.launcher_hwnd(), Some(0x10));
        shell.set_launcher(0);
        assert_eq!(shell.launcher_hwnd(), None);
    }

    /// **The shell keeps the drain's last commands** (CB2 M5): the newest 32, oldest first, each
    /// printed with its states and effects, and the driver's state is the last one's.
    #[test]
    fn the_shell_keeps_the_last_commands_the_drain_applied() {
        use flashrail_core::launcher::lifecycle::State;
        let (send, _receive) = queue();
        let shell = NativeShell::new(send);
        assert_eq!(shell.driver_state(), None);
        for n in 0..40 {
            shell.note_applied(Applied {
                command: if n % 2 == 0 {
                    "summon (toggle)"
                } else {
                    "hide"
                },
                before: State::Hidden,
                after: if n == 39 { State::Shown } else { State::Hidden },
                effects: ["toggle, not focused", "summon", "", "", "", ""],
                at: std::time::Instant::now(),
            });
        }
        let applied = shell.applied();
        assert_eq!(applied.len(), 32);
        assert_eq!(
            applied[0].command, "summon (toggle)",
            "the oldest kept is not the ninth"
        );
        assert_eq!(shell.driver_state(), Some(State::Shown));
        assert_eq!(
            applied[31].to_string(),
            "hide: Hidden -> Shown, toggle, not focused, summon"
        );
    }

    /// A dismissal is answered only once the drain says it was carried out,
    /// and a request the drain never reads, because Flashrail quit, is answered too.
    #[test]
    fn a_dismissal_is_answered_once_it_is_done() {
        let (send, receive) = queue();
        let shell = NativeShell::new(send);
        let mut put_away = shell.dismiss(Dismiss::Restore);
        let waker = std::task::Waker::noop();
        let mut context = std::task::Context::from_waker(waker);
        assert!(
            put_away.as_mut().poll(&mut context).is_pending(),
            "answered before the drain"
        );
        let Ok(Command::Dismiss(Dismiss::Restore, done)) = receive.try_recv() else {
            panic!("the dismissal was not queued");
        };
        done.try_send(()).expect("the answer is sent");
        assert!(put_away.as_mut().poll(&mut context).is_ready());
        drop(receive);
        let mut dropped = shell.dismiss(Dismiss::Blur);
        assert!(
            dropped.as_mut().poll(&mut context).is_ready(),
            "a quit left it waiting"
        );
    }

    #[test]
    fn settings_window_is_native_and_routes_sections_cleanly() {
        let (send, receive) = queue();
        let shell = NativeShell::new(send);
        assert!(shell.can_open(Window::Settings));
        assert!(shell.can_open(Window::Ask));
        assert!(shell.open(Window::Settings, "settings").is_ok());
        assert!(shell
            .open(Window::Settings, "settings?section=appearance")
            .is_ok());
        assert!(shell.open(Window::Ask, "ask").is_ok());

        let read: Vec<String> = std::iter::from_fn(|| receive.try_recv().ok())
            .map(|c| format!("{c:?}"))
            .collect();
        assert_eq!(
            read,
            [
                "OpenSettings(None)",
                "OpenSettings(Some(\"appearance\"))",
                "OpenAsk(Default)"
            ]
        );

        shell.set_launcher(0x10);
        shell.set_settings(0x20);
        assert_eq!(shell.own_windows(), vec![0x10, 0x20]);
        shell.set_settings(0);
        assert_eq!(shell.own_windows(), vec![0x10]);

        let mut close_fut = shell.put_away(Window::Settings);
        let waker = std::task::Waker::noop();
        let mut ctx = std::task::Context::from_waker(waker);
        assert!(close_fut.as_mut().poll(&mut ctx).is_pending());
        let Ok(Command::CloseSettings(done)) = receive.try_recv() else {
            panic!("CloseSettings was not queued");
        };
        done.try_send(()).expect("done signal sent");
        assert!(close_fut.as_mut().poll(&mut ctx).is_ready());
    }

    #[test]
    fn confetti_window_is_native_and_closes_cleanly() {
        let (send, receive) = queue();
        let shell = NativeShell::new(send);
        assert!(shell.can_open(Window::Confetti));
        assert!(shell.open(Window::Confetti, "confetti").is_ok());

        let Ok(Command::OpenConfetti) = receive.try_recv() else {
            panic!("OpenConfetti was not queued");
        };

        shell.set_confetti(0x30);
        assert_eq!(shell.own_windows(), vec![0x30]);
        shell.clear_confetti(0x30);
        assert!(shell.own_windows().is_empty());

        let mut close_fut = shell.put_away(Window::Confetti);
        let waker = std::task::Waker::noop();
        let mut ctx = std::task::Context::from_waker(waker);
        assert!(close_fut.as_mut().poll(&mut ctx).is_pending());
        let Ok(Command::CloseConfetti(done)) = receive.try_recv() else {
            panic!("CloseConfetti was not queued");
        };
        done.try_send(()).expect("done signal sent");
        assert!(close_fut.as_mut().poll(&mut ctx).is_ready());
    }

    #[test]
    fn wave3_capture_markup_pin_record_windows_are_native() {
        let (send, receive) = queue();
        let shell = NativeShell::new(send);
        for (win, route) in [
            (Window::Capture, "capture"),
            (Window::Markup, "markup"),
            (Window::Pin, "pin"),
            (Window::Record, "record"),
        ] {
            assert!(shell.can_open(win), "{win:?} must be native");
            assert!(shell.open(win, route).is_ok(), "{win:?} open must succeed");
        }
        let read: Vec<String> = std::iter::from_fn(|| receive.try_recv().ok())
            .map(|c| format!("{c:?}"))
            .collect();
        assert_eq!(
            read,
            ["OpenCapture", "OpenMarkup", "OpenPin", "OpenRecord"]
        );

        shell.set_capture(0x40);
        shell.set_markup(0x50);
        shell.add_pin(0x60);
        shell.set_record(0x70);
        assert_eq!(shell.own_windows(), vec![0x40, 0x50, 0x60, 0x70]);
        shell.clear_capture(0x40);
        shell.clear_markup(0x50);
        shell.remove_pin(0x60);
        shell.clear_record(0x70);
        assert!(shell.own_windows().is_empty());
    }

    #[test]
    fn wave4a_dictation_and_note_windows_are_native() {
        let (send, receive) = queue();
        let shell = NativeShell::new(send);
        assert!(shell.can_open(Window::Dictation));
        assert!(shell.can_open(Window::Note));
        assert!(shell.open(Window::Dictation, "dictation").is_ok());
        assert!(shell.open(Window::Note, "note?id=n-42").is_ok());
        assert!(shell.open(Window::Note, "note?id=").is_ok());

        let read: Vec<String> = std::iter::from_fn(|| receive.try_recv().ok())
            .map(|c| format!("{c:?}"))
            .collect();
        assert_eq!(read, ["OpenDictation", "OpenNote(\"n-42\")", "OpenNote(\"\")"]);

        shell.set_note(0x88);
        shell.set_dictation(0x99);
        assert_eq!(shell.own_windows(), vec![0x88, 0x99]);
        shell.clear_note(0x88);
        shell.clear_dictation(0x99);
        assert!(shell.own_windows().is_empty());
    }

    #[test]
    fn capture_countdown_route_dispatches_start_countdown() {
        let (send, receive) = queue();
        let shell = NativeShell::new(send);
        assert!(shell.open(Window::Capture, "countdown:5").is_ok());
        assert!(shell.open(Window::Capture, "capture").is_ok());
        let read: Vec<String> = std::iter::from_fn(|| receive.try_recv().ok())
            .map(|c| format!("{c:?}"))
            .collect();
        assert_eq!(read, ["StartCountdown(5)", "OpenCapture"]);
    }

    #[test]
    fn own_windows_returns_interactive_first_then_transient_and_clears_on_unregister() {
        let (send, _receive) = queue();
        let shell = NativeShell::new(send);
        // Register transient slots first, then interactive slots, to prove ordering is fixed.
        shell.set_indicator(0x140);
        shell.set_countdown(0x130);
        shell.set_click_rings(0x120);
        shell.add_toast(0x110);
        shell.add_toast(0x111);
        shell.set_scroll_hud(0x100);
        shell.set_tray(0x90);

        shell.set_record(0x80);
        shell.add_pin(0x60);
        shell.add_pin(0x61);
        shell.set_markup(0x50);
        shell.set_capture(0x40);
        shell.set_confetti(0x30);
        shell.set_ask(0x20);
        shell.set_settings(0x15);
        shell.set_launcher(0x10);

        assert_eq!(
            shell.own_windows(),
            vec![
                0x10, 0x15, 0x20, 0x30, 0x40, 0x50, 0x60, 0x61, 0x80, 0x90, 0x100, 0x110, 0x111,
                0x120, 0x130, 0x140,
            ]
        );

        for h in [0x60, 0x61, 0x90, 0x100, 0x110, 0x111, 0x120, 0x130, 0x140] {
            shell.unregister_window(h);
        }
        assert_eq!(
            shell.own_windows(),
            vec![0x10, 0x15, 0x20, 0x30, 0x40, 0x50, 0x80]
        );
    }

    #[test]
    fn interactive_quit_and_open_convert_do_not_raise_quit_asked() {
        let (send, receive) = queue();
        send.send(Command::OpenConvert(ConvertKind::Image));
        send.send(Command::OpenConvert(ConvertKind::Video));
        send.send(Command::InteractiveQuit);
        assert!(
            !send.quit_asked(),
            "interactive quit must not raise Sender::quit_asked before forced Command::Quit"
        );
        send.send(Command::Quit { restart: false });
        assert!(send.quit_asked());
        let names: Vec<&str> = std::iter::from_fn(|| receive.try_recv().ok())
            .map(|c| c.name())
            .collect();
        assert_eq!(
            names,
            [
                "open convert image",
                "open convert video",
                "interactive quit",
                "quit",
            ]
        );
    }

    #[test]
    fn convert_dialog_slots_register_as_interactive_and_clear_on_unregister() {
        let (send, _receive) = queue();
        let shell = NativeShell::new(send);
        shell.set_tray(0x90);
        shell.set_convert_image(0x82);
        shell.set_convert_video(0x84);
        shell.set_launcher(0x10);
        assert_eq!(shell.own_windows(), vec![0x10, 0x82, 0x84, 0x90]);
        shell.unregister_window(0x82);
        shell.unregister_window(0x84);
        assert_eq!(shell.own_windows(), vec![0x10, 0x90]);
    }
}
