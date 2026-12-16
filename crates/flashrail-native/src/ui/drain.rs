//! The UI thread's drain: every [`Command`] the shell queued, applied in order.
//!
//! One GPUI task reads the queue. It runs between GPUI's updates, so the
//! Win32 calls that send messages back into GPUI's own window procedure
//! (`ShowWindow`, `SetWindowPos`, `SetForegroundWindow`, `WM_DPICHANGED`) are
//! made here and never inside an update, where GPUI drops the callbacks they
//! cause. A view change is made in its own short update before or after.
//!
//! A command is applied only while GPUI's app can be updated. If it cannot
//! while the window still exists, the command goes back at the head of the
//! queue and is tried again after a pause that doubles up to 100 ms, so
//! nothing is lost or reordered. If the window has gone, it is let go first
//! and the command applied without it, so a window GPUI removed never leaves
//! the drain waiting for it.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use flashrail_core::commands::system::{self, OverlayFor, Purpose};
use flashrail_core::display_map::{
    sanitize_scale, to_device, DesktopGeometry, DisplayMap, MonitorGeometry, MonitorRect,
};
use flashrail_core::file_name::NameFacts;
use flashrail_core::launcher::place;
use flashrail_core::preferences::{AfterCapture3, RecordFormat, Screenshot};
use flashrail_core::presenter::{Dismiss, LauncherSize, Look, Summon};
use flashrail_core::read::{ReadAnswer, ReadKind};
use flashrail_core::recent::RecentReply;
use flashrail_core::record::{
    indicator_placement, DesktopBounds, RecordPhase, RecordSnapshot, Sound,
};
use flashrail_core::scroll::{ScrollEnd, ScrollEvent, ScrollGate};
use flashrail_core::threads::Writes;
use flashrail_core::update::Progress as UpdateProgress;
use flashrail_core::workers::{AnswerGuard, WorkerKind};
use gpui_kit::{
    point, px, size, AnyWindowHandle, App, AppContext, AsyncApp, Bounds, Entity, Subscription, Task,
    TitlebarOptions, Window, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_TRANSITIONS_FORCEDISABLED,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
};
use windows::Win32::Graphics::Gdi::{MonitorFromRect, MONITOR_DEFAULTTONEAREST};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetForegroundWindow, GetWindowLongPtrW, GetWindowThreadProcessId, IsIconic,
    IsWindow, SetCursor, SetWindowLongPtrW, SetWindowPos, ShowWindow, GWL_EXSTYLE, GWL_STYLE,
    HTCLIENT, HWND_TOPMOST, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER,
    SWP_SHOWWINDOW, SW_HIDE, SW_RESTORE, SW_SHOW, SW_SHOWNOACTIVATE, WM_CHAR, WM_DPICHANGED,
    WM_KEYDOWN, WM_MOUSEMOVE, WM_NCDESTROY, WM_SETCURSOR, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::shell::{is_visible, Command, ConvertKind, NativeShell, Receiver, Sender};
use crate::ui::ask::{
    brain::CoreAskBrain, events::AskEvents, open_ask_window, OpenedAsk, ASK_LEAST, ASK_SIZE,
};
use crate::ui::aux_host::{
    cloak, hwnd, ClickRingsHost, ConvertImageHost, ConvertVideoHost, CountdownHost, ForegroundHook,
    IndicatorHost, OpenedPin, ScrollHudHost, ToastHost, TrayHost,
};
use crate::ui::brain::Brain;
use crate::ui::dictation::{
    dictation_window_options, DictationEvents, DictationView, BOTTOM_MARGIN_PX,
    WINDOW_HEIGHT as DICTATION_WINDOW_HEIGHT, WINDOW_WIDTH as DICTATION_WINDOW_WIDTH,
};
use crate::ui::note::{
    note_window_options, CoreNoteBrain, NoteBrain, NoteView, NOTE_LEAST, NOTE_SIZE,
    WORK_ROOM as NOTE_WORK_ROOM,
};
use crate::ui::capture::chrome;
use crate::ui::capture::convert_image::ConvertImageAction;
use crate::ui::capture::convert_video::ConvertVideoAction;
use crate::ui::capture::countdown;
use crate::ui::capture::editor::cursor::{self, EdCursor};
use crate::ui::capture::editor::event::EdEvent;
use crate::ui::capture::editor::host::{HostAsk, HostFacts};
use crate::ui::capture::editor::wake::CoreJobs;
use crate::ui::capture::editor::{
    chosen_for, compose_overlay_groups, tall_for, toast_spot, Overlay, OverlayOutcome,
};
use crate::ui::capture::outcome::{
    self as cap, chooser_capture, chooser_region, chooser_session, color_pick_answered, covers_of,
    name_facts, Args, ChooserFacts, ChooserSession, ColorAnswer, Opening, Outcome,
    PendingChosen, Seat, Toasts,
};
use crate::ui::capture::overlay::{OverlayEvent, OverlayView, Wake, CAPTURE_WINDOW_TITLE};
use crate::ui::capture::pin::{PinAction, PinEditable, PinPayload};
use crate::ui::capture::rec_indicator;
use crate::ui::capture::schedule::{Countdown, CountdownKind};
use crate::ui::capture::toast;
use crate::ui::confetti::{open_confetti_window, OpenedConfetti};
use crate::ui::driver::{Driver, Input, Ops};
use crate::ui::fold;
use crate::ui::guard::guard;
use crate::ui::launcher::LauncherView;
use crate::ui::settings::onboarding::{self, WELCOME, WELCOME_SIZE};
use crate::ui::settings::{
    brain::CoreSettingsBrain, events::SettingsEvents, open_settings_window, OpenedSettings,
};
use crate::ui::{theme, tray_menu};

/// How many frames a summon waits for the field to be focused in an active
/// window before it stops waiting to report the paint.
pub const PAINT_WAIT_FRAMES: u32 = 120;

/// The longest pause before a command is tried again while GPUI is busy.
pub const RETRY_AT_MOST: Duration = Duration::from_millis(100);

/// What the drain tells the supervisor as Flashrail quits; nothing where no supervisor runs.
pub type Quitting = Arc<dyn Fn(bool) + Send + Sync>;

/// The launcher as the UI thread holds it.
pub struct Presenter {
    pub brain: Arc<dyn Brain>,
    pub shell: Arc<NativeShell>,
    pub send: Sender,
    pub core: Option<&'static flashrail_core::core::Core>,
    pub window: Option<AnyWindowHandle>,
    pub view: Option<Entity<LauncherView>>,
    pub hwnd: isize,
    /// The size and look, read from the brain once and then changed only by
    /// a resize or a restyle, so every window made draws the same.
    pub size: LauncherSize,
    pub look: Look,
    /// Whether the backdrop last applied to the window shows: Spectral lays its glass only over
    /// one that does, and draws its surface solid otherwise.
    pub backdrop_shown: bool,
    /// The faces Flashrail carries that loaded.
    pub loaded: theme::Loaded,
    pub tray: Option<tray_menu::Owner>,
    /// Custom D27 Win32 acrylic glass tray menu window (native `tray` stays as fallback).
    tray_glass: Option<Rc<TrayHost>>,
    /// Timestamp when the glass tray menu last closed from a click/dismiss, for reopen guard.
    tray_menu_closed: Option<Instant>,
    /// Screen point of the last tray menu click, for placing Recent copy toasts beside the icon.
    tray_click_at: Option<(i32, i32)>,
    /// Capture mode requested from the tray menu without an awaiting `core.choosing` caller.
    pending_tray_capture: Arc<std::sync::Mutex<Option<TrayCaptureMode>>>,
    /// True once interactive quit asked a live recording to finish before exiting.
    interactive_quitting: bool,
    /// Said to the supervisor as the quit begins, with whether it is a restart.
    pub quitting: Option<Quitting>,
    /// Set by a recreate: whether the new window was made, read after the step that asked.
    recreated: Option<bool>,
    /// Why the window could not be made, for the step that says so.
    failure: Option<String>,
    /// Set by a quit: whether Flashrail asked to be started again.
    pub restart: Arc<std::sync::atomic::AtomicBool>,
    /// A compact launcher's fold, open or closed, and the task that eases it.
    folding: fold::Shared,
    /// When the key of the summon being applied was heard, for the summon's line; set only
    /// while its command is fed.
    pressed_at: Option<Instant>,
    /// On-demand native Settings window (created when requested, destroyed on close).
    settings: Option<OpenedSettings>,
    /// On-demand native AI Chat window (created when requested, destroyed on close).
    ask: Option<OpenedAsk>,
    /// Transient transparent click-through Confetti overlay window.
    confetti: Option<OpenedConfetti>,
    /// Floating non-activating Dictation pill window (`Window::Dictation`).
    dictation: Option<OpenedDictation>,
    /// Standalone Notes / Scratchpad window (`Window::Note`).
    note: Option<OpenedNote>,
    /// Native borderless virtual-screen Capture overlay (`Window::Capture`).
    capture: Option<OpenedCapture>,
    /// The eyedropper's screen pick, a second capture window beside the editor that asked.
    color_pick: Option<OpenedCapture>,
    /// An editor asked for the eyedropper and its window is not up yet: the next capture
    /// window opened is the pick's, and the editor's stays where it is.
    color_pick_wanted: bool,
    /// Set by the thread that put the pick's screen up when it was refused.
    color_pick_refused: Arc<std::sync::atomic::AtomicBool>,
    /// A picked region and the `editor_open` flag it holds, waiting for the detached editor
    /// window that opens it. That window takes both from here.
    pub pending_chosen: Rc<RefCell<Option<PendingChosen>>>,
    /// What an answer reads and changes between the capture windows and the editors.
    session: Outcome,
    /// Where the window closed last stood, for the screen to be clear of it before a recording.
    closed: isize,
    /// The frozen desktop and its monitors the closed window covered.
    last_desktop: Option<((i32, i32, u32, u32), Vec<MonitorRect>)>,
    /// What the capture host's jobs are doing.
    jobs: HostJobs,
    /// Floating always-on-top pinned screenshot windows (`Window::Pin`).
    pins: Vec<OpenedPin>,
    /// Active click-through scrolling capture HUD window.
    scroll_hud: Option<Rc<ScrollHudHost>>,
    /// Active Raw Input click-ring pool shown while recording with `record.show_clicks`.
    click_rings: Option<Rc<ClickRingsHost>>,
    /// Floating topmost Recording Indicator window (`Window::Record`).
    indicator: Option<Rc<IndicatorHost>>,
    /// Avoids repeatedly retrying indicator open during `Starting` if capture exclusion failed.
    indicator_tried_starting: bool,
    /// Avoids repeatedly retrying indicator open during `Recording` if capture exclusion failed.
    indicator_tried_recording: bool,
    /// Sound line shown under the recording countdown number on `CountdownHost`.
    recording_countdown_line: Option<String>,
    /// Whether a background wake is armed to poll recording state transitions.
    recording_poll_armed: bool,
    /// Last recording failure message shown in a toast so we never repeat it.
    last_record_failed: Option<String>,
    /// The detached editor window a picked region is open in.
    detached: Option<OpenedDetached>,
    /// Whether auxiliary windows skip `WDA_EXCLUDEFROMCAPTURE` (test instances with env var only).
    pub allow_capture: bool,
    /// Active passive copy/read/notice toast window.
    toast: Option<Rc<ToastHost>>,
    /// Active delayed-capture countdown schedule.
    countdown: Option<Countdown>,
    /// Active delayed-capture countdown overlay window.
    countdown_overlay: Option<Rc<CountdownHost>>,
    /// Avoids re-attempting countdown overlay creation after an open failure.
    countdown_overlay_tried: bool,
    /// Generation counter for countdown wake timers so cancelled countdowns drop stale wakes.
    countdown_gen: u64,
    /// Deduplicates countdown wake timer scheduling for the current generation and deadline.
    countdown_wake_due: Arc<Mutex<Option<(u64, Instant)>>>,
    /// UI-thread `EVENT_SYSTEM_FOREGROUND` hook held while capture or colour pick wants focus.
    foreground_hook: Option<ForegroundHook>,
    /// Whether the core keyboard hook is currently holding Escape for capture/colour-pick/countdown.
    esc_held: bool,
    /// Open Convert image glass dialog window.
    convert_image: Option<Rc<ConvertImageHost>>,
    /// Open Convert video glass dialog window.
    convert_video: Option<Rc<ConvertVideoHost>>,
    /// Pending file picker answer for Convert image.
    convert_image_pick: Option<mpsc::Receiver<flashrail_core::presenter::DialogAnswer>>,
    /// Pending file picker answer for Convert video.
    convert_video_pick: Option<mpsc::Receiver<flashrail_core::presenter::DialogAnswer>>,
    /// In-flight image conversion job and its cancellation flag.
    convert_image_job: Option<ActiveConvertJob>,
    /// In-flight video conversion job and its cancellation flag.
    convert_video_job: Option<ActiveConvertJob>,
}

/// An active background conversion job tracked by drain so Quit cancels it and deletes `.part`.
struct ActiveConvertJob {
    rx: mpsc::Receiver<flashrail_core::convert::Converted>,
    stop: flashrail_core::record::contract::CancelFlag,
}

/// Capture overlay mode initiated directly from the tray menu (runs native overlay flows).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TrayCaptureMode {
    Text,
    Qr,
    Scroll,
    Record,
}

/// Minimum delay after closing the tray menu before a tray icon click reopens it.
const MENU_REOPEN_GUARD: Duration = Duration::from_millis(250);

/// How long after a capture window is removed the GPU driver is asked for its memory back:
/// GPUI destroys a removed window from a task of its own, and the frozen screen's textures go
/// with it, so the trim waits for that rather than running before it.
const GPU_TRIM_AFTER_CLOSE: Duration = Duration::from_secs(1);

struct OpenedDictation {
    window: AnyWindowHandle,
    view: Entity<DictationView>,
    hwnd: isize,
    events: Arc<DictationEvents>,
}

struct OpenedNote {
    window: AnyWindowHandle,
    view: Entity<NoteView>,
    hwnd: isize,
    backdrop_shown: bool,
    _appearance_sub: Option<Subscription>,
}

/// The detached editor window, and the settings it runs on.
struct OpenedDetached {
    host: Rc<detached_host::Host>,
    hwnd: isize,
    settings: Screenshot,
}

impl Presenter {
    /// The presenter of a launcher not made yet, with the brain's size and look.
    pub fn new(
        brain: Arc<dyn Brain>,
        shell: Arc<NativeShell>,
        send: Sender,
        core: Option<&'static flashrail_core::core::Core>,
        loaded: theme::Loaded,
    ) -> Presenter {
        let (size, look) = brain.appearance();
        Presenter {
            brain,
            shell,
            send,
            core,
            window: None,
            view: None,
            hwnd: 0,
            size,
            look,
            backdrop_shown: false,
            loaded,
            tray: None,
            tray_glass: None,
            tray_menu_closed: None,
            tray_click_at: None,
            pending_tray_capture: Arc::new(std::sync::Mutex::new(None)),
            interactive_quitting: false,
            quitting: None,
            recreated: None,
            failure: None,
            restart: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            folding: fold::at_rest(),
            pressed_at: None,
            settings: None,
            ask: None,
            confetti: None,
            dictation: None,
            note: None,
            capture: None,
            color_pick: None,
            color_pick_wanted: false,
            color_pick_refused: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            pending_chosen: Rc::new(RefCell::new(None)),
            session: Outcome::default(),
            closed: 0,
            last_desktop: None,
            jobs: HostJobs::default(),
            pins: Vec::new(),
            scroll_hud: None,
            click_rings: None,
            indicator: None,
            indicator_tried_starting: false,
            indicator_tried_recording: false,
            recording_countdown_line: None,
            recording_poll_armed: false,
            last_record_failed: None,
            detached: None,
            allow_capture: false,
            toast: None,
            countdown: None,
            countdown_overlay: None,
            countdown_overlay_tried: false,
            countdown_gen: 0,
            countdown_wake_due: Arc::new(Mutex::new(None)),
            foreground_hook: None,
            esc_held: false,
            convert_image: None,
            convert_video: None,
            convert_image_pick: None,
            convert_video_pick: None,
            convert_image_job: None,
            convert_video_job: None,
        }
    }

    /// Makes the launcher's window with this presenter's size and look.
    pub fn open(&self, cx: &mut App) -> Result<crate::ui::Opened, String> {
        crate::ui::open_launcher(
            &self.brain,
            &self.send,
            self.core,
            (self.size, self.look),
            self.loaded,
            cx,
        )
    }

    /// Takes `opened` as the launcher's window, tells the shell its handle,
    /// says it was made, and gives it its size on its screen before anything
    /// shows it.
    fn adopt(&mut self, opened: crate::ui::Opened, cx: &mut AsyncApp) {
        self.window = Some(opened.window);
        self.view = Some(opened.view);
        self.hwnd = opened.hwnd;
        self.backdrop_shown = opened.backdrop_shown;
        self.shell.set_launcher(opened.hwnd);
        self.brain.window_made();
        if let Some(area) = flashrail_core::placement::own_area(self.hwnd) {
            place_on(self, area, cx);
        }
    }

    /// Lets go of the window `gone`, if it is this presenter's.
    fn let_go(&mut self, gone: isize) -> bool {
        if gone == 0 || gone != self.hwnd {
            return false;
        }
        self.window = None;
        self.view = None;
        self.hwnd = 0;
        self.shell.set_launcher(0);
        true
    }
}

/// Starts the drain over `receive`. The first thing it feeds is whether the
/// window was made, so a summon queued while it was being made is applied.
pub fn spawn(
    mut presenter: Presenter,
    opened: Result<crate::ui::Opened, String>,
    receive: Receiver,
    cx: &mut App,
) -> Task<()> {
    cx.spawn(async move |cx: &mut AsyncApp| {
        crate::ui::guard::polled("the drain", async move {
            let mut driver = Driver::new();
            let first = match opened {
                Ok(opened) => {
                    guard("the drain", || presenter.adopt(opened, cx));
                    Input::Opened
                }
                Err(why) => {
                    presenter.failure = Some(why);
                    Input::OpenFailed
                }
            };
            let mut done = Vec::new();
            let before = driver.state();
            guard("the drain", || feed(&mut driver, &mut presenter, first, cx));
            noted(&presenter, &mut driver, &mut done, "window made", before);
            let mut head: VecDeque<Command> = VecDeque::new();
            let mut pause = Duration::from_millis(1);
            loop {
                reap_dead_settings(&mut presenter);
                reap_dead_ask(&mut presenter);
                reap_dead_confetti(&mut presenter);
                reap_dead_wave3(&mut presenter);
                reap_dead_wave4a(&mut presenter);
                let command = match head.pop_front() {
                    Some(command) => command,
                    None => match receive.recv().await {
                        Ok(command) => command,
                        Err(_) => break,
                    },
                };
                reap_dead_settings(&mut presenter);
                reap_dead_ask(&mut presenter);
                reap_dead_confetti(&mut presenter);
                reap_dead_wave3(&mut presenter);
                reap_dead_wave4a(&mut presenter);
                match readiness(&presenter, &command, cx) {
                    Ready::Now => {}
                    Ready::Gone => {
                        let gone = presenter.hwnd;
                        if presenter.let_go(gone) {
                            let before = driver.state();
                            guard("the drain", || {
                                feed(&mut driver, &mut presenter, Input::Destroyed, cx)
                            });
                            noted(&presenter, &mut driver, &mut done, "window gone", before);
                        }
                    }
                    Ready::Later => {
                        head.push_front(command);
                        cx.background_executor().timer(pause).await;
                        pause = (pause * 2).min(RETRY_AT_MOST);
                        continue;
                    }
                }
                pause = Duration::from_millis(1);
                if matches!(command, Command::Quit { .. }) {
                    close_settings_and_flush(&mut presenter, cx).await;
                    close_note_and_flush(&mut presenter, cx).await;
                }
                if let Command::CloseNote(close_done) = command {
                    let before = driver.state();
                    close_note_and_flush(&mut presenter, cx).await;
                    let _ = close_done.try_send(());
                    noted(&presenter, &mut driver, &mut done, "close note", before);
                    continue;
                }
                let (name, before) = (command.name(), driver.state());
                guard("the drain", || {
                    apply(&mut driver, &mut presenter, command, cx)
                });
                guard("the capture host", || serve(&mut presenter, cx));
                noted(&presenter, &mut driver, &mut done, name, before);
                // A COM call refused on this thread since the last command, by the command or by
                // the view between them, becomes a trouble the person can read.
                if let Some(core) = presenter.core {
                    flashrail_core::com::report_refusals(core);
                }
            }
        })
        .await
    })
}

/// Tells the shell what the drain just applied: `command`, the driver's state `before` it and
/// now, and the effects it ran (CB2 M5). `done` is the list reused for them.
fn noted(
    presenter: &Presenter,
    driver: &mut Driver,
    done: &mut Vec<&'static str>,
    command: &'static str,
    before: flashrail_core::launcher::lifecycle::State,
) {
    driver.take_done(done);
    let mut effects = [""; 6];
    for (slot, effect) in effects.iter_mut().zip(done.iter()) {
        *slot = *effect;
    }
    presenter.shell.note_applied(crate::shell::Applied {
        command,
        before,
        after: driver.state(),
        effects,
        at: std::time::Instant::now(),
    });
}

/// Whether a command can be applied now.
enum Ready {
    Now,
    /// GPUI is busy with the window: try again shortly.
    Later,
    /// The window has gone: let it go, then apply.
    Gone,
}

fn readiness(presenter: &Presenter, command: &Command, cx: &mut AsyncApp) -> Ready {
    // Letting go of a window and managing the separate Settings window never wait
    // on the launcher's own window handle (M7).
    if matches!(
        command,
        Command::Destroyed { .. }
            | Command::OpenSettings(_)
            | Command::CloseSettings(_)
            | Command::SettingsClosed { .. }
            | Command::OpenAsk(_)
            | Command::CloseAsk(_)
            | Command::AskClosed { .. }
            | Command::OpenConfetti
            | Command::CloseConfetti(_)
            | Command::ConfettiClosed { .. }
            | Command::OpenCapture
            | Command::StartCountdown(_)
            | Command::OutsideEsc
            | Command::CloseCapture(_)
            | Command::CaptureClosed { .. }
            | Command::OpenMarkup
            | Command::CloseMarkup(_)
            | Command::MarkupClosed { .. }
            | Command::OpenPin
            | Command::ClosePin(_)
            | Command::PinClosed { .. }
            | Command::OpenRecord
            | Command::CloseRecord(_)
            | Command::InteractiveQuit
            | Command::OpenConvert(_)
            | Command::OpenDictation
            | Command::HideDictation
            | Command::CloseDictation(_)
            | Command::DictationClosed { .. }
            | Command::OpenNote(_)
            | Command::CloseNote(_)
            | Command::NoteClosed { .. }
    ) {
        return Ready::Now;
    }
    let Some(window) = presenter.window else {
        // With no window, nothing but a recreate updates the app.
        return Ready::Now;
    };
    if window.update(cx, |_, _, _| ()).is_ok() {
        return Ready::Now;
    }
    // SAFETY: a read of a handle; a window that has gone answers false.
    if unsafe { IsWindow(Some(hwnd(presenter.hwnd))) }.as_bool() {
        Ready::Later
    } else {
        Ready::Gone
    }
}

/// Applies one command.
fn apply(driver: &mut Driver, presenter: &mut Presenter, command: Command, cx: &mut AsyncApp) {
    match command {
        Command::Summon(Summon::Welcome) => {
            close_tray_menu(presenter, false);
            open_or_focus_settings(presenter, Some(WELCOME.to_string()), cx);
        }
        Command::Summon(request) => {
            close_tray_menu(presenter, false);
            let input = match request {
                Summon::Toggle { .. } => Input::Toggle,
                _ => Input::Show,
            };
            // The key's time goes with the summon it asks for, so the summon's line counts from it.
            presenter.pressed_at = match &request {
                Summon::Toggle { pressed_at } | Summon::Show { pressed_at } => Some(*pressed_at),
                _ => None,
            };
            glass_refreshed(presenter, cx);
            feed(driver, presenter, input, cx);
            presenter.pressed_at = None;
            // Shown, then told what more was asked: a view it does not draw yet is named in
            // place of the list, a command run by its id is launched.
            if !matches!(request, Summon::Toggle { .. } | Summon::Show { .. }) {
                with_view(presenter, cx, |view, window, cx| {
                    view.summoned_for(&request, window, cx)
                });
            }
        }
        Command::Dismiss(how, done) => {
            feed(
                driver,
                presenter,
                Input::Dismissed {
                    restore: how == Dismiss::Restore,
                },
                cx,
            );
            // Hidden, and the keyboard handed back: whoever waits may type now.
            let _ = done.try_send(());
        }
        Command::Hide => feed(driver, presenter, Input::Hide, cx),
        Command::Blur { stamp, taken } => {
            feed(driver, presenter, Input::Deactivate { stamp, taken }, cx)
        }
        Command::Destroyed { hwnd } => {
            // A window already let go, or one replaced since, is not news.
            if presenter.let_go(hwnd) {
                feed(driver, presenter, Input::Destroyed, cx);
            }
        }
        Command::Resize(size) => {
            presenter.size = size;
            with_view(presenter, cx, |view, _, cx| view.set_size(size, cx));
            if presenter.hwnd != 0 && is_visible(presenter.hwnd) {
                let area = flashrail_core::placement::own_area(presenter.hwnd);
                if let Some(area) = area {
                    place_on(presenter, area, cx);
                }
            }
        }
        Command::Restyle(look) => {
            let before = presenter.look;
            presenter.look = look;
            restyle(presenter, &before, cx);
        }
        Command::Refocus => {
            if presenter.hwnd != 0 && is_visible(presenter.hwnd) {
                refocus(presenter, cx);
            }
        }
        Command::Forward => {
            // The window's own activation, as GPUI heard it, and not the foreground window.
            let active =
                with_view(presenter, cx, |_, window, _| window.is_window_active()).unwrap_or(false);
            if presenter.hwnd != 0 && is_visible(presenter.hwnd) && !active {
                refocus(presenter, cx);
            }
        }
        Command::TrayMenu(at) => {
            open_or_toggle_tray_menu(presenter, at);
        }
        Command::Job(job) => job(),
        Command::Trim(level) => {
            with_view(presenter, cx, |view, window, cx| {
                view.trim(level, window, cx)
            });
        }
        Command::PressureOver => {
            with_view(presenter, cx, |view, _, _| view.pressure_over());
        }
        Command::Fold(to) => {
            if presenter.size.compact.is_some() {
                let reduced = presenter.brain.system_settings().reduce_motion;
                fold::toward(
                    &presenter.folding,
                    presenter.hwnd,
                    presenter.window,
                    presenter.size,
                    to,
                    reduced,
                    cx,
                );
            }
        }
        Command::Dialog(request, answer) => crate::ui::dialog::ask(presenter.core, request, answer),
        Command::OpenSettings(section) => {
            open_or_focus_settings(presenter, section, cx);
            // Tray menu "Settings..." bypasses launcher dismiss; hide the always-on-top
            // launcher once Settings is open so it never covers Settings (M1).
            if presenter.settings.is_some() && presenter.hwnd != 0 && is_visible(presenter.hwnd) {
                flashrail_core::summon::forget_foreground();
                feed(driver, presenter, Input::Hide, cx);
            }
        }
        Command::CloseSettings(done) => {
            close_settings(presenter, cx);
            let _ = done.try_send(());
        }
        Command::SettingsClosed { hwnd: closed_hwnd } => {
            if presenter
                .settings
                .as_ref()
                .is_some_and(|s| s.hwnd == closed_hwnd)
            {
                // Drops OpenedSettings (which unsubscribes SettingsEvents and releases
                // the strong Entity<SettingsView> immediately, C1).
                presenter.settings = None;
                presenter.shell.clear_settings(closed_hwnd);
            }
        }
        Command::OpenAsk(intent) => {
            open_or_focus_ask(presenter, intent, cx);
            if presenter.ask.is_some() && presenter.hwnd != 0 && is_visible(presenter.hwnd) {
                flashrail_core::summon::forget_foreground();
                feed(driver, presenter, Input::Hide, cx);
            }
        }
        Command::CloseAsk(done) => {
            close_ask(presenter, cx);
            let _ = done.try_send(());
        }
        Command::AskClosed { hwnd: closed_hwnd } => {
            if presenter
                .ask
                .as_ref()
                .is_some_and(|a| a.hwnd == closed_hwnd)
            {
                presenter.ask = None;
                presenter.shell.clear_ask(closed_hwnd);
            }
        }
        Command::OpenConfetti => {
            open_or_restart_confetti(presenter, cx);
        }
        Command::CloseConfetti(done) => {
            close_confetti(presenter, cx);
            let _ = done.try_send(());
        }
        Command::ConfettiClosed { hwnd: closed_hwnd } => {
            if presenter
                .confetti
                .as_ref()
                .is_some_and(|c| c.hwnd == closed_hwnd)
            {
                close_confetti(presenter, cx);
            }
        }
        Command::OpenCapture => {
            open_or_refresh_capture(presenter, cx);
        }
        Command::StartCountdown(secs) => {
            start_countdown(presenter, secs, cx);
        }
        Command::OutsideEsc => {
            handle_outside_esc(presenter, cx);
        }
        Command::CloseCapture(done) => {
            cancel_countdown(presenter);
            let hidden = close_capture(presenter, cx);
            if let Some(h) = hidden.filter(|&raw| raw != 0) {
                // Wait for DWM to flush the hidden overlay frame off the UI thread before
                // releasing `take_overlay_down`, so live captures never photograph the overlay.
                cx.background_executor()
                    .spawn(async move {
                        flashrail_core::capture::off_screen(h);
                        let _ = done.try_send(());
                    })
                    .detach();
            } else {
                let _ = done.try_send(());
            }
        }
        Command::CaptureClosed { hwnd: closed_hwnd } => {
            if presenter
                .capture
                .as_ref()
                .is_some_and(|c| c.hwnd == closed_hwnd)
            {
                presenter.capture = None;
                presenter.session = Outcome::default();
                presenter.shell.clear_capture(closed_hwnd);
            }
        }
        Command::OpenMarkup => {
            open_or_refresh_markup(presenter, cx);
        }
        Command::CloseMarkup(done) => {
            close_detached(presenter);
            let _ = done.try_send(());
        }
        Command::MarkupClosed { hwnd: closed_hwnd } => {
            if presenter
                .detached
                .as_ref()
                .is_some_and(|d| d.hwnd == closed_hwnd)
            {
                close_detached(presenter);
            }
        }
        Command::OpenPin => {
            open_pending_pins(presenter);
        }
        Command::ClosePin(done) => {
            close_all_pins(presenter);
            let _ = done.try_send(());
        }
        Command::PinClosed { hwnd: closed_hwnd } => {
            presenter.pins.retain(|p| p.hwnd != closed_hwnd);
            presenter.shell.remove_pin(closed_hwnd);
        }
        Command::OpenRecord => {
            presenter.last_record_failed = None;
            sync_recording_ui(presenter, cx);
        }
        Command::CloseRecord(done) => {
            close_recording_ui(presenter);
            let _ = done.try_send(());
        }
        Command::InteractiveQuit => {
            handle_interactive_quit(presenter, cx);
        }
        Command::OpenConvert(kind) => {
            open_convert_dialog(presenter, kind);
        }
        Command::OpenDictation => {
            open_or_update_dictation(presenter, cx);
        }
        Command::HideDictation => {
            hide_dictation_if_idle(presenter);
        }
        Command::CloseDictation(done) => {
            close_dictation(presenter, cx);
            let _ = done.try_send(());
        }
        Command::DictationClosed { hwnd: closed_hwnd } => {
            if presenter
                .dictation
                .as_ref()
                .is_some_and(|d| d.hwnd == closed_hwnd)
            {
                close_dictation(presenter, cx);
            }
        }
        Command::OpenNote(id) => {
            open_or_focus_note(presenter, id, cx);
            if presenter.note.is_some() && presenter.hwnd != 0 && is_visible(presenter.hwnd) {
                flashrail_core::summon::forget_foreground();
                feed(driver, presenter, Input::Hide, cx);
            }
        }
        Command::CloseNote(done) => {
            close_note(presenter, cx);
            let _ = done.try_send(());
        }
        Command::NoteClosed { hwnd: closed_hwnd } => {
            if presenter
                .note
                .as_ref()
                .is_some_and(|n| n.hwnd == closed_hwnd)
            {
                presenter.note = None;
                presenter.shell.clear_note(closed_hwnd);
            }
        }
        Command::Quit { restart } => {
            presenter.interactive_quitting = false;
            close_tray_menu(presenter, false);
            cancel_convert_jobs(presenter);
            close_convert_dialogs(presenter);
            if let Some(core) = presenter.core {
                core.recording.shutdown();
            }
            cancel_countdown(presenter);
            close_toast(presenter);
            presenter.foreground_hook = None;
            if presenter.esc_held {
                presenter.esc_held = false;
                if let Some(core) = presenter.core {
                    flashrail_core::snippets::expander::sync_esc_hold(core, None);
                }
            }
            close_recording_ui(presenter);
            close_all_pins(presenter);
            close_detached(presenter);
            end_scroll(presenter);
            close_color_pick(presenter, cx);
            close_capture(presenter, cx);
            close_dictation(presenter, cx);
            close_note(presenter, cx);
            close_confetti(presenter, cx);
            close_ask(presenter, cx);
            close_settings(presenter, cx);
            presenter
                .restart
                .store(restart, std::sync::atomic::Ordering::SeqCst);
            if let Some(quitting) = &presenter.quitting {
                quitting(restart);
            }
            feed(driver, presenter, Input::Quit, cx);
            if presenter.hwnd != 0 {
                // SAFETY: hides a window of this process, outside any update.
                let _ = unsafe { ShowWindow(hwnd(presenter.hwnd), SW_HIDE) };
            }
            cx.update(|cx| cx.quit());
        }
    }
}

/// Feeds `input` to the driver with the real effects, then whatever a recreate answered.
fn feed(driver: &mut Driver, presenter: &mut Presenter, input: Input, cx: &mut AsyncApp) {
    driver.feed(input, &mut Effects { presenter, cx });
    if let Some(made) = presenter.recreated.take() {
        let next = if made {
            Input::Opened
        } else {
            Input::OpenFailed
        };
        driver.feed(next, &mut Effects { presenter, cx });
    }
}

/// Whether `window` belongs to this process: its tray menu, the capture overlay, any window
/// Flashrail made. No window (nothing in front) belongs to nobody.
fn is_own_window(window: HWND) -> bool {
    if window.0.is_null() {
        return false;
    }
    let mut owner = 0u32;
    // SAFETY: a read of the window's process id into a local; a window that has gone leaves 0.
    unsafe { GetWindowThreadProcessId(window, Some(&mut owner)) };
    // SAFETY: takes nothing and returns this process's id.
    owner != 0 && owner == unsafe { GetCurrentProcessId() }
}

/// How long after a take-back the launcher `raw` is looked at again for the keyboard it has in
/// front only ([`flashrail_core::summon::take_the_keyboard_in_front`]), in milliseconds.
const SETTLES_MS: [u64; 5] = [20, 60, 150, 300, 500];

fn settle_the_keyboard(raw: isize, cx: &mut AsyncApp) {
    flashrail_core::summon::take_the_keyboard_in_front(hwnd(raw));
    cx.spawn(async move |cx: &mut AsyncApp| {
        crate::ui::guard::polled("the launcher's keyboard settling", async {
            for ms in SETTLES_MS {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(ms))
                    .await;
                if !is_visible(raw) {
                    return;
                }
                flashrail_core::summon::take_the_keyboard_in_front(hwnd(raw));
            }
        })
        .await;
    })
    .detach();
}

/// The view's update, or `None` when the window has gone or GPUI cannot be updated.
fn with_view<R>(
    presenter: &Presenter,
    cx: &mut AsyncApp,
    f: impl FnOnce(&mut LauncherView, &mut Window, &mut gpui_kit::Context<LauncherView>) -> R,
) -> Option<R> {
    let view = presenter.view.clone()?;
    presenter
        .window?
        .update(cx, |_, window, cx| {
            view.update(cx, |view, cx| f(view, window, cx))
        })
        .ok()
}

/// Places the launcher on `area` at its size, through the brain's placement,
/// reporting a placement that failed. A compact launcher whose field is empty is placed as its
/// bar, its top edge where the open window's goes, and its view told the open window's height.
fn place_on(presenter: &Presenter, area: flashrail_core::placement::Area, cx: &mut AsyncApp) {
    let compact = presenter.size.compact.is_some();
    let placed = if compact {
        with_view(presenter, cx, |view, _, cx| view.placed_fold(cx))
            .unwrap_or(flashrail_core::launcher::fold::FoldTo::Bar)
    } else {
        flashrail_core::launcher::fold::FoldTo::Open
    };
    let window = presenter.window;
    let mut scale = || window.and_then(|w| w.update(cx, |_, window, _| window.scale_factor()).ok());
    let shown = flashrail_core::launcher::fold::shown_height(placed);
    match place::place(presenter.hwnd, area, presenter.size, shown, &mut scale) {
        Ok(_) => presenter.brain.placement(None),
        Err(why) => presenter.brain.placement(Some(&why)),
    }
    if let Some(frame) = place::frame(presenter.hwnd) {
        fold::placed(&presenter.folding, frame.client.1);
    }
    if compact {
        if let Some((open, _)) = fold::heights(presenter.hwnd, presenter.size) {
            with_view(presenter, cx, |view, window, cx| {
                view.set_open_height(open as f32 / window.scale_factor(), cx)
            });
        }
    }
}

/// Applies the backdrop of `after` through `apply` to the window `hwnd`, when it is a window and
/// the backdrop, its tint or the theme (which sets the tint's colour) is not what `before` had.
/// A font or a glass strength changes nothing DWM holds, and applying clears and makes the
/// material again. Answers whether the new backdrop shows when it applied, none when it did not.
fn backdrop_restyled(
    hwnd: isize,
    before: &Look,
    after: &Look,
    apply: &mut dyn FnMut(
        isize,
        flashrail_core::preferences::Backdrop,
        u8,
        flashrail_core::preferences::Theme,
    ) -> bool,
) -> Option<bool> {
    let changed = after.backdrop != before.backdrop
        || after.tint_alpha != before.tint_alpha
        || after.theme != before.theme;
    if hwnd == 0 || !changed {
        return None;
    }
    Some(apply(hwnd, after.backdrop, after.tint_alpha, after.theme))
}

/// The launcher's glass shown or hidden as Windows' effects now allow, and the view's surface
/// solid wherever it is hidden: read at each summon, so a change to "Transparency effects",
/// energy saver or the session is seen the next time the launcher comes up.
fn glass_refreshed(presenter: &mut Presenter, cx: &mut AsyncApp) {
    let shown = crate::ui::host_backdrop::refresh(presenter.hwnd, &presenter.look);
    if presenter.hwnd == 0 || shown == presenter.backdrop_shown {
        return;
    }
    presenter.backdrop_shown = shown;
    let look = presenter.look;
    with_view(presenter, cx, |view, _, cx| {
        view.set_colours(theme::colours_shown(&look, shown), cx)
    });
}

/// The look, applied to the window and the view; the window's backdrop only if it changed from
/// `before`.
fn restyle(presenter: &mut Presenter, before: &Look, cx: &mut AsyncApp) {
    let look = presenter.look;
    if let Some(shown) = backdrop_restyled(
        presenter.hwnd,
        before,
        &look,
        &mut |hwnd, _, _, theme| {
            flashrail_core::summon::apply_launcher_surface(hwnd, theme)
                | crate::ui::host_backdrop::refresh(hwnd, &look)
        },
    ) {
        presenter.backdrop_shown = shown;
    }
    let loaded = presenter.loaded;
    let shown = presenter.backdrop_shown;
    cx.update(|cx| theme::apply(look, loaded, cx));
    with_view(presenter, cx, |view, _, cx| {
        view.set_colours(theme::colours_shown(&look, shown), cx);
        view.set_look(look, theme::typeface(look.font, loaded), cx);
    });
    if let Some(settings) = presenter.settings.as_mut() {
        // SAFETY: read-only handle probe; never touch a Settings window that closed (C1).
        let alive = settings.hwnd != 0 && unsafe { IsWindow(Some(hwnd(settings.hwnd))) }.as_bool();
        if !alive {
            let dead_hwnd = settings.hwnd;
            presenter.settings = None;
            presenter.shell.clear_settings(dead_hwnd);
        } else {
            if let Some(shown) = backdrop_restyled(
                settings.hwnd,
                before,
                &look,
                &mut flashrail_core::summon::apply_backdrop,
            ) {
                settings.backdrop_shown = shown;
            }
            let s_shown = settings.backdrop_shown;
            let s_view = settings.view.clone();
            let _ = settings.window.update(cx, |_, _, cx| {
                s_view.update(cx, |view, cx| {
                    view.set_frosted(s_shown, cx);
                    view.set_look(look, theme::typeface(look.font, loaded), cx);
                });
            });
        }
    }
    if let Some(note) = presenter.note.as_mut() {
        let alive = note.hwnd != 0 && unsafe { IsWindow(Some(hwnd(note.hwnd))) }.as_bool();
        if !alive {
            let dead = note.hwnd;
            presenter.note = None;
            presenter.shell.clear_note(dead);
        } else {
            if let Some(shown) = backdrop_restyled(
                note.hwnd,
                before,
                &look,
                &mut flashrail_core::summon::apply_backdrop,
            ) {
                note.backdrop_shown = shown;
            }
            let n_shown = note.backdrop_shown;
            let n_view = note.view.clone();
            let face = theme::typeface(look.font, loaded);
            let _ = note.window.update(cx, |_, _, cx| {
                n_view.update(cx, |view, cx| view.apply_look(look, face, n_shown, cx));
            });
        }
    }
    if let Some(dict) = presenter.dictation.as_mut() {
        let alive = dict.hwnd != 0 && unsafe { IsWindow(Some(hwnd(dict.hwnd))) }.as_bool();
        if !alive {
            let dead = dict.hwnd;
            dict.events.unsubscribe();
            presenter.dictation = None;
            presenter.shell.clear_dictation(dead);
        } else {
            let reduce_motion = presenter.brain.system_settings().reduce_motion;
            let cancel_key = dictation_cancel_key(presenter.core);
            let face = theme::typeface(look.font, loaded);
            let d_view = dict.view.clone();
            let _ = dict.window.update(cx, |_, _, cx| {
                d_view.update(cx, |view, cx| {
                    view.apply_look(look, face, reduce_motion, cancel_key, cx)
                });
            });
        }
    }
    if let Some(ask) = presenter.ask.as_mut() {
        // SAFETY: read-only handle probe on our own AI Chat window handle.
        let alive = ask.hwnd != 0 && unsafe { IsWindow(Some(hwnd(ask.hwnd))) }.as_bool();
        if !alive {
            let dead_hwnd = ask.hwnd;
            presenter.ask = None;
            presenter.shell.clear_ask(dead_hwnd);
        } else {
            if let Some(shown) = backdrop_restyled(
                ask.hwnd,
                before,
                &look,
                &mut flashrail_core::summon::apply_backdrop,
            ) {
                ask.backdrop_shown = shown;
            }
            let a_shown = ask.backdrop_shown;
            let a_view = ask.view.clone();
            let _ = ask.window.update(cx, |_, _, cx| {
                a_view.update(cx, |view, cx| {
                    view.set_frosted(a_shown, cx);
                    view.set_look(look, theme::typeface(look.font, loaded), cx);
                });
            });
        }
    }
}

/// Opens the native Settings window on demand, or brings the existing single
/// instance to the front and routes it to `section` (M7).
fn open_or_focus_settings(presenter: &mut Presenter, section: Option<String>, cx: &mut AsyncApp) {
    if let Some(existing) = presenter.settings.as_ref() {
        // SAFETY: read-only handle probe; returns false if the user closed Settings.
        let alive = existing.hwnd != 0 && unsafe { IsWindow(Some(hwnd(existing.hwnd))) }.as_bool();
        if alive {
            let s_view = existing.view.clone();
            let s_hwnd = existing.hwnd;
            let updated = existing
                .window
                .update(cx, |_, window, cx| {
                    if let Some(sec) = section.as_deref() {
                        s_view.update(cx, |view, cx| view.navigate_deep_link(sec, window, cx));
                    }
                })
                .is_ok();
            if updated {
                // SAFETY: restores a minimized window owned by this process.
                if unsafe { IsIconic(hwnd(s_hwnd)) }.as_bool() {
                    let _ = unsafe { ShowWindow(hwnd(s_hwnd), SW_RESTORE) };
                } else {
                    let _ = unsafe { ShowWindow(hwnd(s_hwnd), SW_SHOW) };
                }
                let _ = flashrail_core::summon::force_foreground(hwnd(s_hwnd));
                return;
            }
        }
        presenter.settings = None;
        presenter.shell.set_settings(0);
    }

    let Some(core) = presenter.core else {
        flashrail_core::say!("settings window requested with no core attached");
        return;
    };

    let area = flashrail_core::placement::area_for(flashrail_core::preferences::SummonOn::Cursor)
        .or_else(|| {
            (presenter.hwnd != 0)
                .then(|| flashrail_core::placement::own_area(presenter.hwnd))
                .flatten()
        });
    let scale = area.map(monitor_dpi_scale).unwrap_or(1.0);
    let work_logical = area
        .map(|a| (f64::from(a.width()) / scale, f64::from(a.height()) / scale))
        .unwrap_or((1920.0, 1080.0));

    // Subscribe to bus events BEFORE creating the window (which kicks off
    // `load_initial`) so no preference or status change in that gap is missed (m3).
    let events = SettingsEvents::subscribe(&core.bus);

    let shell_on_close = presenter.shell.clone();
    let send_on_close = presenter.send.clone();
    let look = presenter.look;
    let loaded = presenter.loaded;
    let welcoming = section.as_deref() == Some(WELCOME);
    let brain: Arc<dyn crate::ui::settings::brain::SettingsBrain> =
        Arc::new(CoreSettingsBrain(core));
    let opened = cx.update(|cx| {
        let display_id = area.and_then(|a| display_id_for_area(a, cx));
        open_settings_window(
            brain,
            look,
            loaded,
            work_logical,
            display_id,
            section.as_deref(),
            Some(Arc::new(move |closed_hwnd| {
                shell_on_close.clear_settings(closed_hwnd);
                send_on_close.send(Command::SettingsClosed { hwnd: closed_hwnd });
            })),
            cx,
        )
    });

    match opened {
        Ok(mut opened) => {
            let s_hwnd = opened.hwnd;
            let weak_view = opened.view.downgrade();
            opened.events = Some(events.clone());
            let shell_drop = presenter.shell.clone();
            cx.spawn(async move |cx: &mut AsyncApp| {
                crate::ui::guard::polled("settings bus bridge", async move {
                    while events.changed().await {
                        let changes = events.take();
                        if changes.is_empty() {
                            continue;
                        }
                        if weak_view
                            .update(cx, |view, cx| view.apply_changes(changes, cx))
                            .is_err()
                        {
                            break;
                        }
                    }
                    events.unsubscribe();
                    if weak_view.upgrade().is_none() {
                        shell_drop.clear_settings(s_hwnd);
                    }
                })
                .await
            })
            .detach();

            // Place the hidden window centered on the cursor's monitor in exact
            // physical pixels before showing so multi-monitor mixed-DPI setups
            // never open on the wrong monitor or scale (M2).
            if let Some(a) = area {
                let (log_w, log_h) = flashrail_core::commands::settings::fit(
                    if welcoming {
                        WELCOME_SIZE
                    } else {
                        flashrail_core::commands::settings::SETTINGS_SIZE
                    },
                    work_logical,
                    flashrail_core::commands::settings::SETTINGS_LEAST,
                );
                let w_phys = (log_w * scale).round() as i32;
                let h_phys = (log_h * scale).round() as i32;
                let (x, y) = flashrail_core::placement::centred_in(a, w_phys, h_phys);
                // SAFETY: moves/resizes our own hidden Settings window outside any GPUI update.
                let _ = unsafe {
                    SetWindowPos(
                        hwnd(s_hwnd),
                        None,
                        x,
                        y,
                        w_phys,
                        h_phys,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    )
                };
            }

            presenter.shell.set_settings(s_hwnd);
            presenter.settings = Some(opened);
            // SAFETY: shows our newly opened Settings window outside any GPUI update.
            let _ = unsafe { ShowWindow(hwnd(s_hwnd), SW_SHOW) };
            let _ = flashrail_core::summon::force_foreground(hwnd(s_hwnd));
            if welcoming {
                if let Some(opened) = presenter.settings.as_ref() {
                    opened.view.update(cx, onboarding::restart);
                }
            }
        }
        Err(why) => {
            events.unsubscribe();
            flashrail_core::say!("could not open the Settings window: {why}");
        }
    }
}

/// Drops `presenter.settings` promptly if its Win32 window was destroyed
/// unexpectedly without going through `on_window_should_close` (m4).
fn reap_dead_settings(presenter: &mut Presenter) {
    let Some(existing) = presenter.settings.as_ref() else {
        return;
    };
    // SAFETY: read-only handle probe on our own Settings window handle.
    let alive = existing.hwnd != 0 && unsafe { IsWindow(Some(hwnd(existing.hwnd))) }.as_bool();
    if !alive {
        let dead = existing.hwnd;
        presenter.settings = None;
        presenter.shell.clear_settings(dead);
    }
}

/// Opens the native AI Chat window on demand, or focuses the existing instance
/// and applies `intent` (`AskOpen::Ask`, `Resume`, `Conversations`, or `Default`).
fn open_or_focus_ask(
    presenter: &mut Presenter,
    intent: flashrail_core::commands::ai::AskOpen,
    cx: &mut AsyncApp,
) {
    if let Some(existing) = presenter.ask.as_ref() {
        // SAFETY: read-only handle probe; returns false if the user closed AI Chat.
        let alive = existing.hwnd != 0 && unsafe { IsWindow(Some(hwnd(existing.hwnd))) }.as_bool();
        if alive {
            let a_view = existing.view.clone();
            let a_hwnd = existing.hwnd;
            let updated = existing
                .window
                .update(cx, |_, window, cx| {
                    a_view.update(cx, |view, cx| view.apply_intent(intent.clone(), window, cx));
                })
                .is_ok();
            if updated {
                // SAFETY: restores a minimized window owned by this process.
                if unsafe { IsIconic(hwnd(a_hwnd)) }.as_bool() {
                    let _ = unsafe { ShowWindow(hwnd(a_hwnd), SW_RESTORE) };
                } else {
                    let _ = unsafe { ShowWindow(hwnd(a_hwnd), SW_SHOW) };
                }
                let _ = flashrail_core::summon::force_foreground(hwnd(a_hwnd));
                return;
            }
        }
        presenter.ask = None;
        presenter.shell.set_ask(0);
    }

    let Some(core) = presenter.core else {
        flashrail_core::say!("AI Chat window requested with no core attached");
        return;
    };

    let area = flashrail_core::placement::area_for(flashrail_core::preferences::SummonOn::Cursor)
        .or_else(|| {
            (presenter.hwnd != 0)
                .then(|| flashrail_core::placement::own_area(presenter.hwnd))
                .flatten()
        });
    let scale = area.map(monitor_dpi_scale).unwrap_or(1.0);
    let work_logical = area
        .map(|a| (f64::from(a.width()) / scale, f64::from(a.height()) / scale))
        .unwrap_or((1920.0, 1080.0));

    // Subscribe to lossless AI streaming & approval events BEFORE creating the window.
    let events = AskEvents::subscribe(&core.bus);

    let shell_on_close = presenter.shell.clone();
    let send_on_close = presenter.send.clone();
    let look = presenter.look;
    let loaded = presenter.loaded;
    let brain: Arc<dyn crate::ui::ask::brain::AskBrain> = Arc::new(CoreAskBrain(core));
    let ev_for_open = events.clone();
    let opened = cx.update(|cx| {
        let display_id = area.and_then(|a| display_id_for_area(a, cx));
        open_ask_window(
            brain,
            look,
            loaded,
            work_logical,
            display_id,
            intent,
            Some(ev_for_open),
            Some(Arc::new(move |closed_hwnd| {
                shell_on_close.clear_ask(closed_hwnd);
                send_on_close.send(Command::AskClosed { hwnd: closed_hwnd });
            })),
            cx,
        )
    });

    match opened {
        Ok(mut opened) => {
            let a_hwnd = opened.hwnd;
            let weak_view = opened.view.downgrade();
            opened.events = Some(events.clone());
            let shell_drop = presenter.shell.clone();
            cx.spawn(async move |cx: &mut AsyncApp| {
                crate::ui::guard::polled("ask bus bridge", async move {
                    while events.changed().await {
                        let changes = events.take();
                        if changes.is_empty() {
                            continue;
                        }
                        if weak_view
                            .update(cx, |view, cx| view.apply_changes(changes, cx))
                            .is_err()
                        {
                            break;
                        }
                    }
                    events.unsubscribe();
                    if weak_view.upgrade().is_none() {
                        shell_drop.clear_ask(a_hwnd);
                    }
                })
                .await
            })
            .detach();

            if let Some(a) = area {
                let (log_w, log_h) =
                    flashrail_core::commands::settings::fit(ASK_SIZE, work_logical, ASK_LEAST);
                let w_phys = (log_w * scale).round() as i32;
                let h_phys = (log_h * scale).round() as i32;
                let (x, y) = flashrail_core::placement::centred_in(a, w_phys, h_phys);
                // SAFETY: places our own hidden AI Chat window outside any GPUI update.
                let _ = unsafe {
                    SetWindowPos(
                        hwnd(a_hwnd),
                        None,
                        x,
                        y,
                        w_phys,
                        h_phys,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    )
                };
            }

            presenter.shell.set_ask(a_hwnd);
            presenter.ask = Some(opened);
            // SAFETY: shows our newly opened AI Chat window outside any GPUI update.
            let _ = unsafe { ShowWindow(hwnd(a_hwnd), SW_SHOW) };
            let _ = flashrail_core::summon::force_foreground(hwnd(a_hwnd));
        }
        Err(why) => {
            events.unsubscribe();
            flashrail_core::say!("could not open the AI Chat window: {why}");
        }
    }
}

fn close_ask(presenter: &mut Presenter, cx: &mut AsyncApp) {
    let Some(opened) = presenter.ask.take() else {
        return;
    };
    let a_hwnd = opened.hwnd;
    let a_view = opened.view.clone();
    let _ = opened.window.update(cx, |_, window, cx| {
        a_view.update(cx, |view, cx| view.will_close(window, cx));
        window.remove_window();
    });
    drop(opened);
    presenter.shell.clear_ask(a_hwnd);
}

fn reap_dead_ask(presenter: &mut Presenter) {
    let Some(existing) = presenter.ask.as_ref() else {
        return;
    };
    // SAFETY: read-only handle probe on our own AI Chat window handle.
    let alive = existing.hwnd != 0 && unsafe { IsWindow(Some(hwnd(existing.hwnd))) }.as_bool();
    if !alive {
        let dead = existing.hwnd;
        presenter.ask = None;
        presenter.shell.clear_ask(dead);
    }
}

/// Closes Settings during `Command::Quit` and waits up to 500 ms for any
/// in-flight or final preference flush to finish before `cx.quit()` (m6).
async fn close_settings_and_flush(presenter: &mut Presenter, cx: &mut AsyncApp) {
    let Some(opened) = presenter.settings.take() else {
        return;
    };
    let s_hwnd = opened.hwnd;
    let s_view = opened.view.clone();
    let flush = opened
        .window
        .update(cx, |_, window, cx| {
            let pending = s_view.update(cx, |view, cx| view.will_close_with_save(window, cx));
            window.remove_window();
            pending
        })
        .ok();
    drop(opened);
    presenter.shell.clear_settings(s_hwnd);

    let Some((in_flight_wait, final_save)) = flush else {
        return;
    };
    if in_flight_wait.is_none() && final_save.is_none() {
        return;
    }

    let (done_tx, done_rx) = async_channel::bounded::<()>(1);
    let done_save = done_tx.clone();
    cx.background_executor()
        .spawn(async move {
            if let Some(rx) = in_flight_wait {
                let _ = rx.recv().await;
            }
            if let Some(deferred) = final_save {
                let _ = deferred
                    .brain
                    .patch_preferences(deferred.base, deferred.next)
                    .await;
            }
            let _ = done_save.try_send(());
        })
        .detach();
    let timer = cx.background_executor().timer(Duration::from_millis(500));
    cx.background_executor()
        .spawn(async move {
            timer.await;
            let _ = done_tx.try_send(());
        })
        .detach();
    let _ = done_rx.recv().await;
}

/// Resolves the GPUI [`gpui_kit::DisplayId`] matching the Win32 monitor covering `area` (M2).
fn display_id_for_area(
    area: flashrail_core::placement::Area,
    cx: &App,
) -> Option<gpui_kit::DisplayId> {
    let rect = RECT {
        left: area.left,
        top: area.top,
        right: area.right,
        bottom: area.bottom,
    };
    // SAFETY: read-only monitor handle lookup on a valid local RECT.
    let monitor = unsafe { MonitorFromRect(&rect, MONITOR_DEFAULTTONEAREST) };
    let target = gpui_kit::DisplayId::new(monitor.0 as usize as u64);
    cx.displays()
        .into_iter()
        .find(|d| d.id() == target)
        .map(|d| d.id())
}

/// Drops `presenter.confetti` promptly if its Win32 window was destroyed unexpectedly.
fn reap_dead_confetti(presenter: &mut Presenter) {
    let Some(existing) = presenter.confetti.as_ref() else {
        return;
    };
    // SAFETY: read-only handle probe on our own Confetti overlay handle.
    let alive = existing.hwnd != 0 && unsafe { IsWindow(Some(hwnd(existing.hwnd))) }.as_bool();
    if !alive {
        let dead = existing.hwnd;
        presenter.confetti = None;
        presenter.shell.clear_confetti(dead);
    }
}

/// Opens the transparent, click-through Confetti overlay over the launcher's screen
/// (`launcher_screen`), or restarts the burst cleanly if already open.
fn open_or_restart_confetti(presenter: &mut Presenter, cx: &mut AsyncApp) {
    let (screen_x, screen_y, screen_w, screen_h) = match presenter.core {
        Some(core) => flashrail_core::commands::system::launcher_screen(core),
        None => {
            if let Some(area) =
                flashrail_core::placement::area_for(flashrail_core::preferences::SummonOn::Cursor)
            {
                (area.left, area.top, area.width(), area.height())
            } else {
                (0, 0, 1920, 1080)
            }
        }
    };
    if screen_w <= 0 || screen_h <= 0 {
        return;
    }

    let area = flashrail_core::placement::Area {
        left: screen_x,
        top: screen_y,
        right: screen_x + screen_w,
        bottom: screen_y + screen_h,
    };
    let scale = monitor_dpi_scale(area);
    let log_w = (f64::from(screen_w) / scale) as f32;
    let log_h = (f64::from(screen_h) / scale) as f32;
    let reduce_motion = presenter.brain.system_settings().reduce_motion;

    if let Some(existing) = presenter.confetti.as_ref() {
        // SAFETY: read-only handle probe on our own Confetti overlay handle.
        let alive = existing.hwnd != 0 && unsafe { IsWindow(Some(hwnd(existing.hwnd))) }.as_bool();
        if alive {
            let c_view = existing.view.clone();
            let c_hwnd = existing.hwnd;
            let restarted = existing
                .window
                .update(cx, |_, window, cx| {
                    c_view.update(cx, |view, cx| view.restart(log_w, log_h, reduce_motion, cx));
                    window.refresh();
                })
                .is_ok();
            if restarted {
                place_and_show_confetti(c_hwnd, screen_x, screen_y, screen_w, screen_h);
                return;
            }
        }
        close_confetti(presenter, cx);
    }

    let core_opt = presenter.core;
    let send_done = presenter.send.clone();
    let on_finished: Arc<dyn Fn(isize) + Send + Sync> = Arc::new(move |closed_hwnd| {
        if let Some(core) = core_opt {
            flashrail_core::commands::system::confetti_fallen(core);
        } else {
            send_done.send(Command::ConfettiClosed { hwnd: closed_hwnd });
        }
    });

    let opened = cx.update(|cx| {
        let display_id = display_id_for_area(area, cx);
        open_confetti_window(
            log_w,
            log_h,
            display_id,
            reduce_motion,
            Some(on_finished),
            cx,
        )
    });

    match opened {
        Ok(opened) => {
            let c_hwnd = opened.hwnd;
            configure_confetti_overlay_style(c_hwnd);
            place_and_show_confetti(c_hwnd, screen_x, screen_y, screen_w, screen_h);
            presenter.shell.set_confetti(c_hwnd);
            presenter.confetti = Some(opened);
        }
        Err(why) => {
            flashrail_core::say!("could not open the Confetti overlay: {why}");
        }
    }
}

/// Applies non-activating, click-through, borderless DWM overlay styles to the
/// Confetti window while preserving GPUI's existing DirectComposition extended bits.
fn configure_confetti_overlay_style(raw_hwnd: isize) {
    let h = hwnd(raw_hwnd);
    // SAFETY: modifies extended style bits on our own hidden overlay window outside any update.
    unsafe {
        let current = GetWindowLongPtrW(h, GWL_EXSTYLE);
        let overlay_bits = (WS_EX_TOPMOST.0
            | WS_EX_TOOLWINDOW.0
            | WS_EX_NOACTIVATE.0
            | WS_EX_TRANSPARENT.0) as isize;
        let _ = SetWindowLongPtrW(h, GWL_EXSTYLE, current | overlay_bits);

        let no_border = DWMWA_COLOR_NONE;
        let _ = DwmSetWindowAttribute(
            h,
            DWMWA_BORDER_COLOR,
            &no_border as *const _ as *const core::ffi::c_void,
            std::mem::size_of_val(&no_border) as u32,
        );
        let square = DWMWCP_DONOTROUND;
        let _ = DwmSetWindowAttribute(
            h,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &square as *const _ as *const core::ffi::c_void,
            std::mem::size_of_val(&square) as u32,
        );
        let no_fade = BOOL(1);
        let _ = DwmSetWindowAttribute(
            h,
            DWMWA_TRANSITIONS_FORCEDISABLED,
            &no_fade as *const _ as *const core::ffi::c_void,
            std::mem::size_of_val(&no_fade) as u32,
        );
    }
}

/// Positions the Confetti overlay to cover `(x, y, w, h)` in physical pixels topmost
/// and shows it without stealing keyboard focus.
fn place_and_show_confetti(raw_hwnd: isize, x: i32, y: i32, w: i32, h: i32) {
    let handle = hwnd(raw_hwnd);
    // SAFETY: positions and shows our own non-activating overlay outside any GPUI update.
    unsafe {
        let _ = SetWindowPos(
            handle,
            Some(HWND_TOPMOST),
            x,
            y,
            w,
            h,
            SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
        let _ = ShowWindow(handle, SW_SHOWNOACTIVATE);
    }
}

/// Closes an open Confetti overlay cleanly and clears its shell handle.
fn close_confetti(presenter: &mut Presenter, cx: &mut AsyncApp) {
    let Some(opened) = presenter.confetti.take() else {
        return;
    };
    let c_hwnd = opened.hwnd;
    let _ = opened.window.update(cx, |_, window, _| {
        window.remove_window();
    });
    drop(opened);
    presenter.shell.clear_confetti(c_hwnd);
}

fn dictation_cancel_key(core: Option<&'static flashrail_core::core::Core>) -> String {
    core.and_then(|c| c.prefs.inner.try_lock().ok().map(|p| p.dictation.cancel_key.clone()))
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "Escape".to_string())
}

fn dictation_rect(
    presenter: &Presenter,
) -> (flashrail_core::placement::Area, i32, i32, i32, i32) {
    let area = flashrail_core::placement::area_for(presenter.brain.summon_on())
        .or_else(|| {
            (presenter.hwnd != 0)
                .then(|| flashrail_core::placement::own_area(presenter.hwnd))
                .flatten()
        })
        .unwrap_or(flashrail_core::placement::Area {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        });
    let scale = monitor_dpi_scale(area);
    let w = (f64::from(DICTATION_WINDOW_WIDTH) * scale).round() as i32;
    let h = (f64::from(DICTATION_WINDOW_HEIGHT) * scale).round() as i32;
    let margin = (f64::from(BOTTOM_MARGIN_PX) * scale).round() as i32;
    let x = area.left + (area.width() - w) / 2;
    let y = (area.bottom - h - margin).max(area.top);
    (area, x, y, w, h)
}

fn hide_dictation_if_idle(presenter: &Presenter) {
    let Some(core) = presenter.core else {
        return;
    };
    let still_active = core
        .dictation_panel
        .0
        .lock()
        .ok()
        .is_some_and(|g| g.is_some());
    if still_active {
        return;
    }
    if let Some(d) = presenter.dictation.as_ref() {
        if d.hwnd != 0 {
            let _ = unsafe { ShowWindow(hwnd(d.hwnd), SW_HIDE) };
        }
    }
}

fn open_or_update_dictation(presenter: &mut Presenter, cx: &mut AsyncApp) {
    let Some(core) = presenter.core else {
        return;
    };
    let Some(initial) = core.dictation_panel.0.lock().ok().and_then(|g| *g) else {
        if let Some(d) = presenter.dictation.as_ref() {
            if d.hwnd != 0 {
                let _ = unsafe { ShowWindow(hwnd(d.hwnd), SW_HIDE) };
            }
        }
        return;
    };
    let reduce_motion = presenter.brain.system_settings().reduce_motion;
    let cancel_key = dictation_cancel_key(Some(core));
    let (area, x, y, w, h) = dictation_rect(presenter);

    if let Some(existing) = presenter.dictation.as_ref() {
        let alive = existing.hwnd != 0 && unsafe { IsWindow(Some(hwnd(existing.hwnd))) }.as_bool();
        if alive {
            existing.events.clear_hidden();
            let d_view = existing.view.clone();
            let d_hwnd = existing.hwnd;
            let look = presenter.look;
            let face = theme::typeface(look.font, presenter.loaded);
            let ok = existing
                .window
                .update(cx, |_, _, cx| {
                    d_view.update(cx, |view, cx| {
                        view.apply_look(look, face, reduce_motion, cancel_key.clone(), cx);
                        view.set_status(initial, cx);
                    });
                })
                .is_ok();
            if ok {
                place_and_show_confetti(d_hwnd, x, y, w, h);
                return;
            }
        }
        close_dictation(presenter, cx);
    }

    let events = DictationEvents::subscribe(&core.bus);
    let look = presenter.look;
    let face = theme::typeface(look.font, presenter.loaded);
    let events_for_view = Arc::clone(&events);
    let send_hide = presenter.send.clone();
    let on_hide: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        send_hide.send(Command::HideDictation);
    });

    let opened = cx.update(|cx| {
        let mut raw_hwnd = 0isize;
        let display_id = display_id_for_area(area, cx);
        let result = gpui_kit::open_window(
            dictation_window_options(display_id, cx),
            cx,
            |window, cx| {
                raw_hwnd = crate::ui::hwnd_of(window).unwrap_or(0);
                cx.new(|cx| {
                    let mut view = DictationView::new(
                        initial,
                        look,
                        face,
                        reduce_motion,
                        cancel_key,
                        Some(on_hide),
                        cx,
                    );
                    view.attach_events(events_for_view, cx);
                    view
                })
            },
        );
        result.map(|(window, view)| (window, view, raw_hwnd))
    });

    match opened {
        Ok((window, view, d_hwnd)) if d_hwnd != 0 => {
            configure_confetti_overlay_style(d_hwnd);
            place_and_show_confetti(d_hwnd, x, y, w, h);
            presenter.shell.set_dictation(d_hwnd);
            presenter.dictation = Some(OpenedDictation {
                window,
                view,
                hwnd: d_hwnd,
                events,
            });
        }
        Ok((window, _, _)) => {
            events.unsubscribe();
            let _ = window.update(cx, |_, window, _| {
                window.remove_window();
            });
            flashrail_core::say!("dictation pill window has no Win32 handle");
        }
        Err(why) => {
            events.unsubscribe();
            flashrail_core::say!("could not open the dictation pill: {why}");
        }
    }
}

fn close_dictation(presenter: &mut Presenter, cx: &mut AsyncApp) {
    let Some(opened) = presenter.dictation.take() else {
        return;
    };
    let d_hwnd = opened.hwnd;
    opened.events.unsubscribe();
    let _ = opened.window.update(cx, |_, window, _| {
        window.remove_window();
    });
    drop(opened);
    presenter.shell.clear_dictation(d_hwnd);
}

fn open_or_focus_note(presenter: &mut Presenter, id: String, cx: &mut AsyncApp) {
    if let Some(existing) = presenter.note.as_ref() {
        let alive = existing.hwnd != 0 && unsafe { IsWindow(Some(hwnd(existing.hwnd))) }.as_bool();
        if alive {
            let n_view = existing.view.clone();
            let n_hwnd = existing.hwnd;
            let ok = existing
                .window
                .update(cx, |_, window, cx| {
                    n_view.update(cx, |view, cx| view.open_note(id.clone(), window, cx));
                })
                .is_ok();
            if ok {
                if unsafe { IsIconic(hwnd(n_hwnd)) }.as_bool() {
                    let _ = unsafe { ShowWindow(hwnd(n_hwnd), SW_RESTORE) };
                } else {
                    let _ = unsafe { ShowWindow(hwnd(n_hwnd), SW_SHOW) };
                }
                let _ = flashrail_core::summon::force_foreground(hwnd(n_hwnd));
                return;
            }
        }
        let dead = existing.hwnd;
        presenter.note = None;
        presenter.shell.clear_note(dead);
    }

    let Some(core) = presenter.core else {
        flashrail_core::say!("Note window requested with no core attached");
        return;
    };

    let area = flashrail_core::placement::area_for(flashrail_core::preferences::SummonOn::Cursor)
        .or_else(|| {
            (presenter.hwnd != 0)
                .then(|| flashrail_core::placement::own_area(presenter.hwnd))
                .flatten()
        });
    let scale = area.map(monitor_dpi_scale).unwrap_or(1.0);
    let work_logical = area
        .map(|a| (f64::from(a.width()) / scale, f64::from(a.height()) / scale))
        .unwrap_or((1920.0, 1080.0));

    let look = presenter.look;
    let face = theme::typeface(look.font, presenter.loaded);
    let face_for_backdrop = face.clone();
    let brain: Arc<dyn NoteBrain> = Arc::new(CoreNoteBrain(core));
    let hwnd_slot = Arc::new(std::sync::atomic::AtomicIsize::new(0));
    let shell_on_closed = presenter.shell.clone();
    let send_on_closed = presenter.send.clone();
    let hwnd_on_closed = Arc::clone(&hwnd_slot);
    let on_closed: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        let h = hwnd_on_closed.load(std::sync::atomic::Ordering::SeqCst);
        if h != 0 {
            shell_on_closed.clear_note(h);
            send_on_closed.send(Command::NoteClosed { hwnd: h });
        }
    });

    let opened = cx.update(|cx| {
        let mut raw_hwnd = 0isize;
        let mut appearance_sub: Option<Subscription> = None;
        let display_id = area.and_then(|a| display_id_for_area(a, cx));
        let opts = note_window_options(Some(work_logical), display_id, cx);
        let result = gpui_kit::open_window(opts, cx, |window, cx| {
            raw_hwnd = crate::ui::hwnd_of(window).unwrap_or(0);
            hwnd_slot.store(raw_hwnd, std::sync::atomic::Ordering::SeqCst);
            let view = cx.new(|cx| {
                let mut v = NoteView::new(
                    brain,
                    id,
                    look,
                    face,
                    false,
                    Some(on_closed),
                    window,
                    cx,
                );
                v.install_key_interceptor(raw_hwnd, cx);
                v
            });
            let weak_close = view.downgrade();
            window.on_window_should_close(cx, move |_, cx| {
                crate::ui::guard::guard("note close", || {
                    if let Some(v) = weak_close.upgrade() {
                        if let Some(deferred) = v.update(cx, |v, cx| v.will_close_with_save(cx)) {
                            cx.background_executor()
                                .spawn(async move {
                                    deferred.run().await;
                                })
                                .detach();
                        }
                    }
                    true
                })
            });
            if raw_hwnd != 0 {
                let weak_app = view.downgrade();
                let mine = raw_hwnd;
                appearance_sub = Some(window.observe_window_appearance(move |_, cx| {
                    crate::ui::guard::guard("note window appearance", || {
                        let Some(v) = weak_app.upgrade() else {
                            return;
                        };
                        let theme_choice = v.read(cx).theme();
                        cx.spawn(async move |_: &mut AsyncApp| {
                            crate::ui::guard::polled("note dark sheet", async move {
                                flashrail_core::summon::dark_sheet(mine, theme_choice);
                            })
                            .await
                        })
                        .detach();
                    })
                }));
            }
            view
        });
        result.map(|(window, view)| (window, view, raw_hwnd, appearance_sub))
    });

    match opened {
        Ok((window, view, n_hwnd, appearance_sub)) if n_hwnd != 0 => {
            flashrail_core::summon::dark_sheet(n_hwnd, look.theme);
            let backdrop_shown = flashrail_core::summon::apply_backdrop(
                n_hwnd,
                look.backdrop,
                look.tint_alpha,
                look.theme,
            );
            if backdrop_shown {
                let n_view = view.clone();
                let _ = window.update(cx, |_, _, cx| {
                    n_view.update(cx, |v, cx| {
                        v.apply_look(look, face_for_backdrop, true, cx)
                    });
                });
            }
            if let Some(a) = area {
                let (log_w, log_h) = flashrail_core::commands::settings::fit(
                    NOTE_SIZE,
                    (work_logical.0 * NOTE_WORK_ROOM, work_logical.1 * NOTE_WORK_ROOM),
                    NOTE_LEAST,
                );
                let w_phys = (log_w * scale).round() as i32;
                let h_phys = (log_h * scale).round() as i32;
                let (x, y) = flashrail_core::placement::centred_in(a, w_phys, h_phys);
                let _ = unsafe {
                    SetWindowPos(
                        hwnd(n_hwnd),
                        None,
                        x,
                        y,
                        w_phys,
                        h_phys,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    )
                };
            }
            presenter.shell.set_note(n_hwnd);
            presenter.note = Some(OpenedNote {
                window,
                view,
                hwnd: n_hwnd,
                backdrop_shown,
                _appearance_sub: appearance_sub,
            });
            let _ = unsafe { ShowWindow(hwnd(n_hwnd), SW_SHOW) };
            let _ = flashrail_core::summon::force_foreground(hwnd(n_hwnd));
        }
        Ok((window, _, _, _)) => {
            let _ = window.update(cx, |_, window, _| {
                window.remove_window();
            });
            flashrail_core::say!("Note window has no Win32 handle");
        }
        Err(why) => {
            flashrail_core::say!("could not open the Note window: {why}");
        }
    }
}

async fn close_note_and_flush(presenter: &mut Presenter, cx: &mut AsyncApp) {
    let Some(opened) = presenter.note.take() else {
        return;
    };
    let n_hwnd = opened.hwnd;
    let n_view = opened.view.clone();
    let deferred = opened
        .window
        .update(cx, |_, window, cx| {
            let pending = n_view.update(cx, |view, cx| view.will_close_with_save(cx));
            window.remove_window();
            pending
        })
        .ok()
        .flatten();
    drop(opened);
    presenter.shell.clear_note(n_hwnd);

    let Some(deferred) = deferred else {
        return;
    };

    let (done_tx, done_rx) = async_channel::bounded::<()>(1);
    let done_save = done_tx.clone();
    cx.background_executor()
        .spawn(async move {
            deferred.run().await;
            let _ = done_save.try_send(());
        })
        .detach();
    let timer = cx.background_executor().timer(Duration::from_millis(500));
    cx.background_executor()
        .spawn(async move {
            timer.await;
            let _ = done_tx.try_send(());
        })
        .detach();
    let _ = done_rx.recv().await;
}

fn close_note(presenter: &mut Presenter, cx: &mut AsyncApp) {
    let Some(opened) = presenter.note.take() else {
        return;
    };
    let n_hwnd = opened.hwnd;
    let n_view = opened.view.clone();
    let deferred = opened
        .window
        .update(cx, |_, window, cx| {
            let pending = n_view.update(cx, |view, cx| view.will_close_with_save(cx));
            window.remove_window();
            pending
        })
        .ok()
        .flatten();
    drop(opened);
    presenter.shell.clear_note(n_hwnd);
    if let Some(deferred) = deferred {
        cx.background_executor()
            .spawn(async move {
                deferred.run().await;
            })
            .detach();
    }
}

fn reap_dead_wave4a(presenter: &mut Presenter) {
    if let Some(n) = presenter.note.as_ref() {
        let alive = n.hwnd != 0 && unsafe { IsWindow(Some(hwnd(n.hwnd))) }.as_bool();
        if !alive {
            let dead = n.hwnd;
            presenter.note = None;
            presenter.shell.clear_note(dead);
        }
    }
    if let Some(d) = presenter.dictation.as_ref() {
        let alive = d.hwnd != 0 && unsafe { IsWindow(Some(hwnd(d.hwnd))) }.as_bool();
        if !alive {
            let dead = d.hwnd;
            d.events.unsubscribe();
            presenter.dictation = None;
            presenter.shell.clear_dictation(dead);
        }
    }
}

fn reap_dead_wave3(presenter: &mut Presenter) {
    if let Some(c) = presenter.capture.as_ref() {
        let alive = c.hwnd != 0 && unsafe { IsWindow(Some(hwnd(c.hwnd))) }.as_bool();
        if !alive {
            let dead = c.hwnd;
            presenter.capture = None;
            presenter.session = Outcome::default();
            presenter.shell.clear_capture(dead);
            if let Some(core) = presenter.core {
                flashrail_core::commands::system::cancel_overlay(core);
            }
        }
    }
    let mut dead_pins = Vec::new();
    presenter.pins.retain(|p| {
        let alive =
            !p.host.is_gone() && p.hwnd != 0 && unsafe { IsWindow(Some(hwnd(p.hwnd))) }.as_bool();
        if !alive {
            dead_pins.push(p.hwnd);
        }
        alive
    });
    for dead in dead_pins {
        presenter.shell.remove_pin(dead);
    }
    if presenter.scroll_hud.as_ref().is_some_and(|h| h.is_gone()) {
        presenter.scroll_hud = None;
    }
    if presenter.click_rings.as_ref().is_some_and(|h| h.is_gone()) {
        presenter.click_rings = None;
    }
    if presenter.indicator.as_ref().is_some_and(|h| h.is_gone()) {
        presenter.indicator = None;
    }
}

/// A capture window: the editor's view in the window around it, and what it answers.
pub(crate) struct OpenedCapture {
    pub window: AnyWindowHandle,
    pub view: Entity<OverlayView>,
    pub hwnd: isize,
    /// The cursor the editor last asked for, which the window's subclass shows.
    cursor: Rc<Cell<EdCursor>>,
    /// The purpose a waiting chooser put this window up for.
    chooser: Option<Purpose>,
    /// The frozen desktop's origin and size.
    desktop: (i32, i32, u32, u32),
    /// Its monitors.
    monitors: Vec<MonitorRect>,
    /// The settings this session runs on, kept for what an answer has to read.
    settings: Screenshot,
    /// When the window next claims the foreground back, while it is behind another.
    claim_at: Option<Instant>,
    _asked: Subscription,
}

/// The window the shot harness and the capture host share: a GPUI window with the editor's view,
/// not placed or shown yet.
pub(crate) struct CaptureWindow {
    pub window: AnyWindowHandle,
    pub view: Entity<OverlayView>,
    pub hwnd: isize,
    cursor: Rc<Cell<EdCursor>>,
    asked: Subscription,
}

/// What the editor window needs of the screens: its facts, the desktop and its monitors with
/// their scales.
struct Screens {
    facts: HostFacts,
    desktop: DesktopGeometry,
    map: DisplayMap,
    monitors: Vec<MonitorRect>,
}

/// The screens as the system has them now, for a window over the whole virtual desktop at
/// `(left, top, width, height)`.
fn screens_of(left: i32, top: i32, width: i32, height: i32) -> Screens {
    let listed = flashrail_core::windowing::monitors();
    let scale_of = |m: &flashrail_core::windowing::Monitor| {
        monitor_dpi_scale(flashrail_core::placement::Area {
            left: m.full.x,
            top: m.full.y,
            right: m.full.x + m.full.width,
            bottom: m.full.y + m.full.height,
        }) as f32
    };
    let scaled: Vec<(&flashrail_core::windowing::Monitor, f32)> =
        listed.iter().map(|m| (m, scale_of(m))).collect();
    let monitors: Vec<MonitorRect> = listed
        .iter()
        .map(|m| MonitorRect::new(m.full.x, m.full.y, m.full.width as u32, m.full.height as u32))
        .collect();
    let mut pointer = POINT::default();
    // SAFETY: a read of the pointer into a local.
    let pointer = unsafe { GetCursorPos(&mut pointer) }
        .is_ok()
        .then_some((pointer.x, pointer.y));
    let under = pointer
        .and_then(|p| {
            scaled
                .iter()
                .find(|(m, _)| MonitorRect::new(m.full.x, m.full.y, m.full.width as u32, m.full.height as u32).contains(p))
        })
        .or_else(|| scaled.iter().find(|(m, _)| m.primary))
        .or_else(|| scaled.first());
    let rect_of = |r: &flashrail_core::windowing::Rect| (r.x, r.y, r.width, r.height);
    let facts = HostFacts {
        hwnd: 0,
        origin: (left, top),
        size: (width.max(1) as u32, height.max(1) as u32),
        monitor_rect: under.map_or((left, top, width, height), |(m, _)| rect_of(&m.full)),
        work_rect: under.map_or((left, top, width, height), |(m, _)| rect_of(&m.work)),
        refresh_mhz: 0,
        visible: true,
        scale: under.map_or(1.0, |(_, s)| f64::from(*s)),
        pointer,
        screen_scales: scaled
            .iter()
            .map(|(m, s)| (rect_of(&m.full), *s))
            .collect(),
    };
    let geometry: Vec<MonitorGeometry> = scaled
        .iter()
        .map(|(m, s)| MonitorGeometry::new(m.full.x, m.full.y, m.full.width as u32, m.full.height as u32, *s))
        .collect();
    let map = if geometry.is_empty() {
        DisplayMap::identity(width.max(1) as u32, height.max(1) as u32)
    } else {
        DisplayMap::from_monitors(&geometry)
    };
    let desktop = DesktopGeometry::from_monitors(monitors.clone())
        .unwrap_or_else(|| DesktopGeometry::bitmap(width.max(1) as u32, height.max(1) as u32));
    Screens {
        facts,
        desktop,
        map,
        monitors,
    }
}

/// Opens the GPUI window for an editor over the virtual desktop at `area`
/// (`left, top, width, height`), its overlay built by `build` from the window's facts and the
/// wake its jobs answer through. The window is not placed or shown: [`place_capture`] does it,
/// between updates. `send` is woken when the view has something to say; `on_close` hears the
/// window being closed from outside.
pub(crate) fn open_capture_window(
    area: (i32, i32, i32, i32),
    facts: HostFacts,
    send: Option<Sender>,
    on_close: Option<Arc<dyn Fn(isize) + Send + Sync>>,
    build: impl FnOnce(HostFacts, &Wake) -> Overlay,
    cx: &mut App,
) -> Result<CaptureWindow, String> {
    let (left, top, width, height) = area;
    let scale = facts.scale.max(0.5) as f32;
    let logical = (
        (width as f32 / scale).max(320.0),
        (height as f32 / scale).max(240.0),
    );
    let display_id = display_id_for_area(
        flashrail_core::placement::Area {
            left,
            top,
            right: left + width,
            bottom: top + height,
        },
        cx,
    );
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(0.0), px(0.0)),
            size(px(logical.0), px(logical.1)),
        ))),
        titlebar: Some(TitlebarOptions {
            title: Some(CAPTURE_WINDOW_TITLE.into()),
            appears_transparent: true,
            traffic_light_position: None,
        }),
        kind: WindowKind::PopUp,
        focus: true,
        show: false,
        display_id,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Opaque,
        ..Default::default()
    };
    let raw_hwnd = Rc::new(Cell::new(0isize));
    let hwnd_cell = raw_hwnd.clone();
    let handle = cx
        .open_window(options, move |window, cx| {
            let captured_hwnd = if let Ok(wh) = HasWindowHandle::window_handle(window) {
                match wh.as_raw() {
                    RawWindowHandle::Win32(win32) => win32.hwnd.get(),
                    _ => 0,
                }
            } else {
                0
            };
            hwnd_cell.set(captured_hwnd);
            let wake = Wake::new();
            let mut facts = facts;
            facts.hwnd = captured_hwnd;
            let overlay = build(facts, &wake);
            let view = cx.new(|cx| OverlayView::new(overlay, wake, cx));
            let closing = view.downgrade();
            window.on_window_should_close(cx, move |window, cx| {
                guard("capture close", || {
                    if let Some(v) = closing.upgrade() {
                        v.update(cx, |view, cx| view.close(window, cx));
                    }
                    if let Some(cb) = &on_close {
                        cb(captured_hwnd);
                    }
                });
                true
            });
            view
        })
        .map_err(|e| format!("could not open capture window: {e}"))?;
    let view = handle
        .entity(cx)
        .map_err(|e| format!("capture view handle lost: {e}"))?;
    let asked = cx.subscribe(&view, move |_, _: &OverlayEvent, _| {
        guard("capture view event", || {
            if let Some(send) = &send {
                nudge(send);
            }
        })
    });
    Ok(CaptureWindow {
        window: handle.into(),
        view,
        hwnd: raw_hwnd.get(),
        cursor: Rc::new(Cell::new(EdCursor::Crosshair)),
        asked,
    })
}

/// Wakes the drain so it looks at the capture host again: a view has something to say, or a
/// job has finished.
fn nudge(send: &Sender) {
    send.send(Command::Job(Box::new(|| {})));
}

/// Places the window `raw` over `area` as a borderless topmost popup, cloaked, and shows it so
/// its first frame is drawn before anyone sees it. The window's own scale and the monitor under
/// it do not decide its rectangle: it is put on the virtual desktop in physical pixels.
fn place_capture(raw: isize, (left, top, width, height): (i32, i32, i32, i32)) {
    let h_win = hwnd(raw);
    // SAFETY: styles, cloaks, positions and shows our own capture window, between GPUI updates.
    unsafe {
        let _ = SetWindowLongPtrW(h_win, GWL_STYLE, WS_POPUP.0 as isize);
        let current = GetWindowLongPtrW(h_win, GWL_EXSTYLE);
        let bits = (WS_EX_TOPMOST.0 | WS_EX_TOOLWINDOW.0) as isize;
        let _ = SetWindowLongPtrW(h_win, GWL_EXSTYLE, current | bits);
        cloak(raw, true);
        let no_border = DWMWA_COLOR_NONE;
        let _ = DwmSetWindowAttribute(
            h_win,
            DWMWA_BORDER_COLOR,
            &no_border as *const _ as *const core::ffi::c_void,
            std::mem::size_of_val(&no_border) as u32,
        );
        let square = DWMWCP_DONOTROUND;
        let _ = DwmSetWindowAttribute(
            h_win,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &square as *const _ as *const core::ffi::c_void,
            std::mem::size_of_val(&square) as u32,
        );
        let no_fade = BOOL(1);
        let _ = DwmSetWindowAttribute(
            h_win,
            DWMWA_TRANSITIONS_FORCEDISABLED,
            &no_fade as *const _ as *const core::ffi::c_void,
            std::mem::size_of_val(&no_fade) as u32,
        );
        let _ = SetWindowPos(
            h_win,
            Some(HWND_TOPMOST),
            left,
            top,
            width,
            height,
            SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
        let _ = ShowWindow(h_win, SW_SHOWNOACTIVATE);
    }
}

/// Places and shows the capture window `raw` over `area` for the shot harness, which has no
/// first frame to wait for.
pub(crate) fn show_capture_between_updates(raw: isize, area: (i32, i32, i32, i32)) {
    place_capture(raw, area);
    cloak(raw, false);
    let _ = flashrail_core::summon::force_foreground(hwnd(raw));
}

/// What the capture window's subclass reaches.
struct CaptureSubclass {
    cursor: Rc<Cell<EdCursor>>,
    hovered: Cell<bool>,
}

/// The message Windows sends when the pointer leaves the window it was tracked over.
const WM_MOUSELEAVE: u32 = 0x02A3;

/// Tells this subclass apart from any other on the same window.
const CAPTURE_SUBCLASS: usize = 0xCA97;

/// Puts the capture window's subclass on `raw`: the editor's cursor in the client area, and no
/// scale change moving the window off the virtual desktop.
fn subclass_capture(raw: isize, cursor: Rc<Cell<EdCursor>>) {
    let held = Box::into_raw(Box::new(CaptureSubclass {
        cursor,
        hovered: Cell::new(false),
    }));
    // SAFETY: a window of this process on this thread; the data is a leaked box the procedure
    // frees at WM_NCDESTROY.
    let installed =
        unsafe { SetWindowSubclass(hwnd(raw), Some(capture_procedure), CAPTURE_SUBCLASS, held as usize) }
            .as_bool();
    if !installed {
        // SAFETY: the box was never handed over, so it is still this function's.
        drop(unsafe { Box::from_raw(held) });
        flashrail_core::say!("the capture window's subclass could not be installed");
    }
}

/// Shows the cursor the editor asked for.
fn show_cursor(cursor: EdCursor) {
    if let Some(shown) = cursor::handle(cursor) {
        // SAFETY: sets the cursor of this thread to one the editor's cursors own.
        unsafe { SetCursor(Some(shown)) };
    }
}

unsafe extern "system" fn capture_procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    data: usize,
) -> LRESULT {
    guard("the capture window's subclass", || {
        // SAFETY: `subclass_capture` set the data to a live `CaptureSubclass`, which only
        // WM_NCDESTROY below frees, after its last use.
        let held = unsafe { &*(data as *const CaptureSubclass) };
        match message {
            // The window stays where it was put, whatever scale the monitor under it has.
            WM_DPICHANGED => return LRESULT(0),
            WM_SETCURSOR if (lparam.0 & 0xFFFF) as u32 == HTCLIENT => {
                show_cursor(held.cursor.get());
                return LRESULT(1);
            }
            WM_NCDESTROY => {
                // SAFETY: removing this subclass from the window it was installed on.
                let _ = unsafe { RemoveWindowSubclass(window, Some(capture_procedure), CAPTURE_SUBCLASS) };
                // SAFETY: the subclass is gone, so nothing reaches `held` again.
                drop(unsafe { Box::from_raw(data as *mut CaptureSubclass) });
                // SAFETY: the arguments are the ones Windows handed in, unchanged.
                return unsafe { DefSubclassProc(window, message, wparam, lparam) };
            }
            _ => {}
        }
        // SAFETY: the arguments are the ones Windows handed in, unchanged.
        let answer = unsafe { DefSubclassProc(window, message, wparam, lparam) };
        match message {
            WM_MOUSEMOVE => {
                held.hovered.set(true);
                show_cursor(held.cursor.get());
            }
            WM_MOUSELEAVE => held.hovered.set(false),
            WM_KEYDOWN | WM_CHAR if held.hovered.get() => show_cursor(held.cursor.get()),
            _ => {}
        }
        answer
    })
}

/// The settings a capture session runs on: the saved ones, else the defaults when they are
/// being written.
fn shot_of(core: &'static flashrail_core::core::Core) -> Screenshot {
    core.prefs
        .inner
        .try_lock()
        .map(|p| p.screenshot.clone())
        .unwrap_or_default()
}

/// The frozen screen as the editor's picture: red-green-blue-alpha, opaque.
fn picture_of(width: i32, height: i32, mut bgra: Vec<u8>) -> Option<image::RgbaImage> {
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2);
        px[3] = 255;
    }
    image::RgbaImage::from_raw(width.max(0) as u32, height.max(0) as u32, bgra)
}

fn open_or_refresh_capture(presenter: &mut Presenter, cx: &mut AsyncApp) {
    let Some(core) = presenter.core else {
        return;
    };
    // An editor asked for the eyedropper: its screen opens beside it.
    let picking = std::mem::take(&mut presenter.color_pick_wanted)
        && (presenter.capture.is_some() || presenter.detached.is_some());
    if !picking {
        // Always reopen cleanly with the latest frozen desktop snapshot.
        close_capture(presenter, cx);
    }
    let clear_pending_modes = |presenter: &Presenter| {
        if !picking {
            if let Ok(mut slot) = presenter.pending_tray_capture.lock() {
                *slot = None;
            }
            system::clear_pending_hotkey_mode(core);
        }
    };
    let Some((left, top, width, height, bgra)) = system::frozen_raw_snapshot(core) else {
        clear_pending_modes(presenter);
        system::cancel_overlay(core);
        return;
    };
    if width <= 0 || height <= 0 {
        clear_pending_modes(presenter);
        system::cancel_overlay(core);
        return;
    }
    let Some(shot) = picture_of(width, height, bgra) else {
        clear_pending_modes(presenter);
        system::cancel_overlay(core);
        return;
    };
    // The tray menu or any popup of Flashrail's is gone before the screen is looked at.
    close_tray_menu(presenter, false);
    let area = (left, top, width, height);
    let screens = screens_of(left, top, width, height);
    let purpose = if picking {
        Purpose::Copy
    } else {
        system::overlay_purpose(core)
    };
    let session = if picking {
        None
    } else {
        chooser_session(purpose)
    };
    let hotkey_mode = if picking {
        None
    } else {
        system::take_pending_hotkey_mode(core).map(|m| match m {
            system::HotkeyCaptureMode::Scroll => TrayCaptureMode::Scroll,
            system::HotkeyCaptureMode::Text => TrayCaptureMode::Text,
            system::HotkeyCaptureMode::Qr => TrayCaptureMode::Qr,
            system::HotkeyCaptureMode::Record => TrayCaptureMode::Record,
        })
    };
    let pending_tray = if picking {
        None
    } else {
        presenter
            .pending_tray_capture
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
    };
    let tray_mode = if picking || session.is_some() {
        None
    } else {
        pending_tray.or(hotkey_mode)
    };
    let mut settings = shot_of(core);
    if let Some(session) = session {
        settings.capture = chooser_capture(session, &settings.capture);
    }
    let windows = if settings.click_a_window {
        flashrail_core::privacy::allow(&core.privacy)
            .map(|allowed| flashrail_core::windows_list::on_screen_windows(&allowed))
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let send = presenter.send.clone();
    let on_close: Arc<dyn Fn(isize) + Send + Sync> = {
        let send = presenter.send.clone();
        Arc::new(move |closed_hwnd| {
            if !picking {
                system::cancel_overlay(core);
            }
            send.send(Command::CaptureClosed { hwnd: closed_hwnd });
        })
    };
    let (facts, desktop, map) = (
        screens.facts.clone(),
        screens.desktop.clone(),
        screens.map.clone(),
    );
    let session_settings = settings.clone();
    let session_windows = windows.clone();
    let opened = cx.update(|cx| {
        open_capture_window(
            area,
            facts.clone(),
            Some(send),
            Some(on_close),
            move |facts, wake| {
                let jobs: Option<Rc<dyn crate::ui::capture::editor::wake::Jobs>> = Some(Rc::new(
                    CoreJobs::new(core, wake.waker(), None),
                ));
                let mut overlay = match session {
                    Some(ChooserSession::ColorPick) => {
                        Overlay::new_for_color_pick(facts, jobs, desktop, shot, settings)
                    }
                    Some(ChooserSession::RegionRecord) => {
                        Overlay::new_for_region_record(facts, jobs, desktop, shot, None, settings)
                    }
                    _ if picking => {
                        Overlay::new_for_color_pick(facts, jobs, desktop, shot, settings)
                    }
                    _ if tray_mode == Some(TrayCaptureMode::Record) => {
                        Overlay::new_for_region_record(facts, jobs, desktop, shot, None, settings)
                    }
                    _ => Overlay::new(facts, jobs, desktop, shot, None, settings),
                };
                overlay.set_display_map(map);
                overlay.set_windows(session_windows);
                match session {
                    Some(ChooserSession::Reading(kind)) => overlay.open_reading(kind),
                    Some(ChooserSession::Scroll) => overlay.open_scroll(),
                    _ => match tray_mode {
                        Some(TrayCaptureMode::Text) => overlay.open_reading(ReadKind::Text),
                        Some(TrayCaptureMode::Qr) => overlay.open_reading(ReadKind::Qr),
                        Some(TrayCaptureMode::Scroll) => overlay.open_scroll(),
                        _ => {}
                    },
                }
                overlay
            },
            cx,
        )
    });
    match opened {
        Ok(made) => {
            let h = made.hwnd;
            place_capture(h, area);
            subclass_capture(h, made.cursor.clone());
            cursor::prepare(screens.facts.scale);
            let held = if picking {
                None
            } else {
                system::take_editor_held(core)
            };
            let opened = OpenedCapture {
                window: made.window,
                view: made.view,
                hwnd: h,
                cursor: made.cursor,
                chooser: (!picking && session.is_some()).then_some(purpose),
                desktop: (left, top, width as u32, height as u32),
                monitors: screens.monitors,
                settings: session_settings,
                claim_at: Some(Instant::now()),
                _asked: made.asked,
            };
            if picking {
                presenter.color_pick = Some(opened);
            } else {
                presenter.jobs.recent_session = core.recent.new_session();
                presenter.session = Outcome::default();
                presenter.session.session_windows = windows;
                presenter.session.hold(held);
                presenter.shell.set_capture(h);
                presenter.capture = Some(opened);
            }
        }
        Err(why) => {
            flashrail_core::say!("could not open capture overlay: {why}");
            if picking {
                refuse_color_pick(presenter, cx);
            } else {
                system::cancel_overlay(core);
            }
        }
    }
}

/// Hides the capture window and gives it back, saying where it stood.
fn remove_capture(opened: OpenedCapture, cx: &mut AsyncApp) -> isize {
    let h = opened.hwnd;
    if h != 0 {
        // Hide immediately before removing so `capture::off_screen(h)` observes !IsWindowVisible.
        // SAFETY: hides our own capture overlay window between GPUI updates.
        let _ = unsafe { ShowWindow(hwnd(h), SW_HIDE) };
    }
    let view = opened.view.clone();
    let _ = opened.window.update(cx, |_, window, cx| {
        view.update(cx, |v, cx| v.close(window, cx));
        window.remove_window();
    });
    let destroyed = cx.background_executor().timer(GPU_TRIM_AFTER_CLOSE);
    cx.background_executor()
        .spawn(async move {
            destroyed.await;
            gpui_windows::trim_gpu();
        })
        .detach();
    h
}

fn close_capture(presenter: &mut Presenter, cx: &mut AsyncApp) -> Option<isize> {
    close_color_pick(presenter, cx);
    let opened = presenter.capture.take()?;
    presenter.last_desktop = Some((opened.desktop, opened.monitors.clone()));
    let h = remove_capture(opened, cx);
    presenter.closed = h;
    presenter.shell.clear_capture(h);
    presenter.jobs.read = None;
    presenter.jobs.save_as = None;
    Some(h)
}

/// Closes the eyedropper's window, if it is up, and drops the screen it froze.
fn close_color_pick(presenter: &mut Presenter, cx: &mut AsyncApp) {
    presenter.color_pick_wanted = false;
    let Some(opened) = presenter.color_pick.take() else {
        return;
    };
    remove_capture(opened, cx);
    if let Some(core) = presenter.core {
        system::forget_frozen(core);
    }
}

/// The eyedropper could not open: the editor is told the pick is off.
fn refuse_color_pick(presenter: &mut Presenter, cx: &mut AsyncApp) {
    presenter.color_pick_wanted = false;
    with_editor(presenter, cx, |overlay| overlay.screen_color_cancelled());
    redraw_editor(presenter, cx);
}

/// The open editor, whichever window it is in, changed by `f`.
fn with_editor<R>(
    presenter: &Presenter,
    cx: &mut AsyncApp,
    f: impl FnOnce(&mut Overlay) -> R,
) -> Option<R> {
    if let Some(opened) = presenter.detached.as_ref() {
        return opened.host.with_overlay(f);
    }
    editor_view(presenter, cx, |view, _| f(view.overlay_mut()))
}

/// The open editor draws its next frame.
fn redraw_editor(presenter: &Presenter, cx: &mut AsyncApp) {
    if let Some(opened) = presenter.detached.as_ref() {
        opened.host.send_events(vec![EdEvent::Redraw]);
        return;
    }
    editor_view(presenter, cx, |view, cx| view.send(EdEvent::Redraw, cx));
}

/// The open editor's view, updated.
fn editor_view<R>(
    presenter: &Presenter,
    cx: &mut AsyncApp,
    f: impl FnOnce(&mut OverlayView, &mut gpui_kit::Context<OverlayView>) -> R,
) -> Option<R> {
    let opened = presenter.capture.as_ref()?;
    let view = opened.view.clone();
    opened
        .window
        .update(cx, |_, _, cx| view.update(cx, f))
        .ok()
}

/// What the capture host's jobs are doing.
#[derive(Default)]
struct HostJobs {
    read: Option<ReadPending>,
    read_gen: u64,
    scroll: Option<ScrollPending>,
    save_as: Option<SaveAsPending>,
    saves: Vec<mpsc::Receiver<Result<flashrail_core::save::Saved, String>>>,
    copies: Vec<CopyPending>,
    burns: Vec<mpsc::Receiver<Result<std::path::PathBuf, String>>>,
    patch: Arc<Mutex<PatchSlot>>,
    gate: Arc<ScrollGate>,
    /// The screenshot settings as last saved, for the open editor window to take in.
    adopt: Arc<Mutex<Option<Screenshot>>>,
    /// Hears the preferences change while an editor window is open.
    follow: Option<flashrail_core::bus::Subscription>,
    /// Current capture session id so repeated outputs replace the session's recent entry.
    recent_session: u64,
    /// Whether `core.recent` lazy load and core capture notice wake have been primed.
    recent_primed: bool,
    /// Pending full-resolution Recent loads requested from the tray menu's Recent pane.
    recent_loads: Vec<mpsc::Receiver<RecentReply>>,
    /// The one upload that may run at a time.
    upload: UploadGate,
    /// Notices queued from background tasks to be shown as passive toasts on the UI thread.
    notices: Arc<Mutex<Vec<toast::Notice>>>,
}

/// Whether an upload is running. Taking it fails while another upload holds it, and the hold lets
/// go when it is dropped, however the upload ended, so the next press is never refused for good.
#[derive(Default)]
struct UploadGate(Arc<std::sync::atomic::AtomicBool>);

struct UploadHold(Arc<std::sync::atomic::AtomicBool>);

impl UploadGate {
    fn take(&self) -> Option<UploadHold> {
        let was_running = self.0.swap(true, std::sync::atomic::Ordering::SeqCst);
        (!was_running).then(|| UploadHold(self.0.clone()))
    }
}

impl Drop for UploadHold {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

/// The editor's own setting changes on their way to the preferences, one at a time.
#[derive(Default)]
struct PatchSlot {
    running: bool,
    waiting: Option<(Screenshot, Screenshot)>,
}

struct ReadPending {
    kind: ReadKind,
    gen: u64,
    flip: bool,
    spot: Option<(i32, i32)>,
    rx: mpsc::Receiver<ReadAnswer>,
}

struct ScrollPending {
    area: (i32, i32, i32, i32),
    flip: bool,
    stop: flashrail_core::scroll::CancelFlag,
    rx: mpsc::Receiver<ScrollEvent>,
}

/// Save As: the dialog being up, then the file being written.
struct SaveAsPending {
    picture: image::RgbaImage,
    stage: SaveAsStage,
}

enum SaveAsStage {
    Asking(mpsc::Receiver<flashrail_core::presenter::DialogAnswer>),
    Writing(mpsc::Receiver<Result<flashrail_core::save::Saved, String>>),
}

/// What a finished copy leads to.
enum CopyThen {
    Toast {
        spot: Option<(i32, i32)>,
        notice: toast::Notice,
        close: bool,
    },
    ReadNotice {
        spot: Option<(i32, i32)>,
        text: String,
    },
    Nothing,
}

struct CopyPending {
    then: CopyThen,
    rx: mpsc::Receiver<flashrail_core::copy::CopyAnswer>,
}

/// Forwards what `rx` is sent, waking the drain, from a thread that may wait for it.
fn awaited<T: Send + 'static>(
    rx: mpsc::Receiver<T>,
    send: &Sender,
    cx: &mut AsyncApp,
) -> mpsc::Receiver<T> {
    let (tx, forwarded) = mpsc::channel();
    let send = send.clone();
    cx.background_executor()
        .spawn(async move {
            if let Ok(value) = rx.recv() {
                let _ = tx.send(value);
            }
            nudge(&send);
        })
        .detach();
    forwarded
}

/// Logs a notice and queues it to show on the UI thread at the bottom-right of the pointer monitor.
fn queue_notice(
    notices: &Arc<Mutex<Vec<toast::Notice>>>,
    send: &Sender,
    notice: toast::Notice,
) {
    match &notice.detail {
        Some(detail) => flashrail_core::say!("capture: {}: {detail}", notice.title),
        None => flashrail_core::say!("capture: {}", notice.title),
    }
    if let Ok(mut pending) = notices.lock() {
        pending.push(notice);
    }
    nudge(send);
}

/// Logs a notice and shows it immediately as a passive toast at the bottom-right of the pointer
/// monitor work area (12 px in via `toast::placed`).
fn notify(presenter: &mut Presenter, title: &str, body: &str, warn: bool) {
    let notice = toast::Notice::notify(title, body, warn);
    flashrail_core::say!("capture: {}: {body}", notice.title);
    show_corner_toast(presenter, notice);
}

/// Shows a passive toast at `spot`, replacing any earlier toast.
fn show_toast_at(presenter: &mut Presenter, spot: Option<(i32, i32)>, notice: toast::Notice) {
    let Some(pos) = spot else {
        return;
    };
    close_toast(presenter);
    match ToastHost::open(
        pos,
        notice,
        presenter.allow_capture,
        presenter.shell.clone(),
        presenter.send.clone(),
    ) {
        Ok(host) => presenter.toast = Some(host),
        Err(why) => flashrail_core::say!("capture: toast: {why}"),
    }
}

/// Places `notice` 12 px inside the bottom-right of the pointer monitor's work area and shows it.
fn show_corner_toast(presenter: &mut Presenter, notice: toast::Notice) {
    let anchor = pointer_now();
    let spot = toast::placed(&notice, |size| toast::bottom_right_spot(anchor, size));
    show_toast_at(presenter, spot, notice);
}

fn close_toast(presenter: &mut Presenter) {
    if let Some(host) = presenter.toast.take() {
        host.close();
    }
}

/// Real copy-notice placement using Snapflare's `toast::placed` and framed dimensions.
struct HostToasts {
    frame: flashrail_core::frame::OutputFrame,
}

impl HostToasts {
    fn for_core(core: &'static flashrail_core::core::Core) -> Self {
        Self {
            frame: shot_of(core).output_frame(),
        }
    }

    fn copied_notice(&self, image: &image::RgbaImage) -> toast::Notice {
        let size = flashrail_core::frame::clipboard_size(image.dimensions(), self.frame);
        toast::Notice::copied(size)
    }
}

impl Toasts for HostToasts {
    fn placed(
        &self,
        image: &image::RgbaImage,
        spot_for: &dyn Fn((u32, u32)) -> Option<(i32, i32)>,
    ) -> Option<(i32, i32)> {
        let notice = self.copied_notice(image);
        toast::placed(&notice, spot_for)
    }
}

/// How long a delayed capture waits after dropping its countdown overlay before freezing the screen.
const DELAY_SETTLE: Duration = Duration::from_millis(200);

fn start_countdown(presenter: &mut Presenter, secs: u32, cx: &mut AsyncApp) {
    close_toast(presenter);
    if let Some(overlay) = presenter.countdown_overlay.take() {
        overlay.close();
    }
    presenter.countdown_overlay_tried = false;
    presenter.countdown_gen = presenter.countdown_gen.wrapping_add(1);
    *presenter
        .countdown_wake_due
        .lock()
        .unwrap_or_else(|p| p.into_inner()) = None;
    let secs = secs.max(1);
    flashrail_core::say!("Capture in {secs} s.");
    let c = Countdown::start(
        CountdownKind::Capture,
        Duration::from_secs(u64::from(secs)),
        Instant::now(),
    );
    presenter.countdown = Some(c);
    sync_countdown_overlay(presenter);
    schedule_countdown_wake(presenter, cx);
}

fn cancel_countdown(presenter: &mut Presenter) {
    let prior = presenter.countdown.take();
    if let Some(overlay) = presenter.countdown_overlay.take() {
        overlay.close();
    }
    presenter.countdown_overlay_tried = false;
    presenter.recording_countdown_line = None;
    presenter.countdown_gen = presenter.countdown_gen.wrapping_add(1);
    *presenter
        .countdown_wake_due
        .lock()
        .unwrap_or_else(|p| p.into_inner()) = None;
    if let Some(core) = presenter.core {
        match prior.map(|c| c.kind) {
            Some(CountdownKind::Recording) => {
                core.recording.cancel_countdown(None);
            }
            _ => {
                let _ = system::cancel_countdown(core);
            }
        }
    }
    if let Some(c) = prior {
        if c.kind == CountdownKind::Capture {
            flashrail_core::say!("Delayed capture cancelled.");
        } else {
            flashrail_core::say!("Recording countdown cancelled.");
        }
    }
}

fn sync_countdown_overlay(presenter: &mut Presenter) {
    let Some(c) = presenter.countdown else {
        if let Some(overlay) = presenter.countdown_overlay.take() {
            overlay.close();
        }
        presenter.countdown_overlay_tried = false;
        return;
    };
    let line = if c.kind == CountdownKind::Recording {
        presenter.recording_countdown_line.clone()
    } else {
        None
    };
    let shown = countdown::Shown {
        number: c.shown(),
        line,
        waiting: false,
    };
    match presenter.countdown_overlay.as_ref() {
        Some(overlay) => overlay.show(shown),
        None if !presenter.countdown_overlay_tried => {
            presenter.countdown_overlay_tried = true;
            let at = Some(pointer_now());
            match CountdownHost::open(
                at,
                shown,
                presenter.allow_capture,
                presenter.shell.clone(),
            ) {
                Ok(overlay) => presenter.countdown_overlay = Some(overlay),
                Err(why) => flashrail_core::say!(
                    "countdown overlay not shown ({why}); Esc still cancels it"
                ),
            }
        }
        None => {}
    }
}

fn schedule_countdown_wake(presenter: &mut Presenter, cx: &mut AsyncApp) {
    let Some(due) = presenter.countdown.and_then(|c| c.due()) else {
        return;
    };
    let key = (presenter.countdown_gen, due);
    {
        let mut slot = presenter
            .countdown_wake_due
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if *slot == Some(key) {
            return;
        }
        *slot = Some(key);
    }
    let wait = due.saturating_duration_since(Instant::now());
    let send = presenter.send.clone();
    let wake_due = Arc::clone(&presenter.countdown_wake_due);
    let timer = cx.background_executor().timer(wait);
    cx.background_executor()
        .spawn(async move {
            timer.await;
            let mut slot = wake_due.lock().unwrap_or_else(|p| p.into_inner());
            if *slot == Some(key) {
                *slot = None;
            }
            drop(slot);
            nudge(&send);
        })
        .detach();
}

fn step_countdown(presenter: &mut Presenter, cx: &mut AsyncApp) {
    let now = Instant::now();
    let Some(c) = presenter.countdown.as_mut() else {
        return;
    };
    if c.kind == CountdownKind::Recording {
        return;
    }
    if !c.step(now) {
        sync_countdown_overlay(presenter);
        schedule_countdown_wake(presenter, cx);
        return;
    }
    let kind = c.kind;
    presenter.countdown = None;
    if let Some(overlay) = presenter.countdown_overlay.take() {
        overlay.close();
    }
    presenter.countdown_overlay_tried = false;
    presenter.countdown_gen = presenter.countdown_gen.wrapping_add(1);
    *presenter
        .countdown_wake_due
        .lock()
        .unwrap_or_else(|p| p.into_inner()) = None;
    if kind != CountdownKind::Capture {
        return;
    }
    let Some(core) = presenter.core else {
        return;
    };
    let _ = system::cancel_countdown(core);
    let notices = presenter.jobs.notices.clone();
    let send = presenter.send.clone();
    let timer = cx.background_executor().timer(DELAY_SETTLE);
    cx.background_executor()
        .spawn(async move {
            timer.await;
            core.run(async move {
                if let Err(why) = system::put_overlay_up(core).await {
                    queue_notice(
                        &notices,
                        &send,
                        toast::Notice::notify("FlashRail: capture failed", &why, true),
                    );
                }
            });
        })
        .detach();
}

fn handle_outside_esc(presenter: &mut Presenter, cx: &mut AsyncApp) {
    if presenter.countdown.is_some() {
        cancel_countdown(presenter);
        return;
    }
    if let Some(opened) = presenter.color_pick.as_ref() {
        let view = opened.view.clone();
        let _ = opened.window.update(cx, |_, _, cx| {
            view.update(cx, |view, cx| {
                view.overlay_mut().outside_esc();
                view.send(EdEvent::Redraw, cx);
            })
        });
        return;
    }
    if let Some(opened) = presenter.capture.as_ref() {
        let view = opened.view.clone();
        let _ = opened.window.update(cx, |_, _, cx| {
            view.update(cx, |view, cx| {
                view.overlay_mut().outside_esc();
                view.send(EdEvent::Redraw, cx);
            })
        });
    }
}

fn sync_foreground_and_esc(presenter: &mut Presenter, cx: &mut AsyncApp) {
    let overlay_holds = presenter.capture.as_ref().is_some_and(|opened| {
        let view = opened.view.clone();
        opened
            .window
            .update(cx, |_, _, cx| view.read(cx).overlay().holds_focus())
            .unwrap_or(false)
    });
    let want_fg =
        presenter.tray_glass.is_some() || presenter.color_pick.is_some() || overlay_holds;
    if want_fg != presenter.foreground_hook.is_some() {
        presenter.foreground_hook = if want_fg {
            ForegroundHook::hold(&presenter.send)
        } else {
            None
        };
    }

    // SAFETY: plain read of the current foreground window handle.
    let fg = unsafe { GetForegroundWindow() };
    let overlay_behind =
        overlay_holds && presenter.capture.as_ref().is_some_and(|c| fg != hwnd(c.hwnd));
    let pick_behind = presenter
        .color_pick
        .as_ref()
        .is_some_and(|c| fg != hwnd(c.hwnd));
    let want_esc = overlay_behind || pick_behind || presenter.countdown.is_some();
    if want_esc != presenter.esc_held {
        presenter.esc_held = want_esc;
        if let Some(core) = presenter.core {
            if want_esc {
                let send = presenter.send.clone();
                flashrail_core::snippets::expander::sync_esc_hold(
                    core,
                    Some(Arc::new(move || {
                        send.send(Command::OutsideEsc);
                    })),
                );
            } else {
                flashrail_core::snippets::expander::sync_esc_hold(core, None);
            }
        }
    }
}

fn drain_notices(presenter: &mut Presenter) {
    let pending: Vec<toast::Notice> = presenter
        .jobs
        .notices
        .lock()
        .map(|mut list| std::mem::take(&mut *list))
        .unwrap_or_default();
    for notice in pending {
        show_corner_toast(presenter, notice);
    }
}

/// The capture host's pass, after every command: what the windows asked, what they answered,
/// and what the jobs finished.
fn serve(presenter: &mut Presenter, cx: &mut AsyncApp) {
    prime_recent_and_notices(presenter);
    poll_core_notices(presenter);
    serve_tray(presenter, cx);
    serve_convert(presenter, cx);
    if presenter.toast.as_ref().is_some_and(|t| !t.tick()) {
        presenter.toast = None;
    }
    step_countdown(presenter, cx);
    serve_recording(presenter, cx);
    drain_notices(presenter);
    serve_pins(presenter, cx);
    open_pending_detached(presenter, cx);
    if presenter.capture.is_some()
        || presenter.color_pick.is_some()
        || presenter.detached.is_some()
        || presenter.color_pick_wanted
        || presenter.jobs.busy()
    {
        if presenter
            .color_pick_refused
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            refuse_color_pick(presenter, cx);
        }
        serve_color_pick(presenter, cx);
        serve_capture(presenter, cx);
        serve_detached(presenter, cx);
        poll_jobs(presenter, cx);
        open_pending_detached(presenter, cx);
        poll_core_notices(presenter);
        drain_notices(presenter);
    }
    sync_foreground_and_esc(presenter, cx);
}

impl HostJobs {
    fn busy(&self) -> bool {
        self.read.is_some()
            || self.scroll.is_some()
            || self.save_as.is_some()
            || !self.saves.is_empty()
            || !self.copies.is_empty()
            || !self.burns.is_empty()
            || !self.recent_loads.is_empty()
    }
}

/// What a window said since the host last looked.
struct Said {
    asks: Vec<HostAsk>,
    outcomes: Vec<OverlayOutcome>,
}

fn take_said(opened: &OpenedCapture, cx: &mut AsyncApp) -> Option<Said> {
    let view = opened.view.clone();
    opened
        .window
        .update(cx, |_, _, cx| {
            view.update(cx, |view, _| Said {
                asks: view.take_asks(),
                outcomes: view.take_outcomes(),
            })
        })
        .ok()
}

/// The pointer, virtual-screen pixels.
fn pointer_now() -> (i32, i32) {
    let mut at = POINT::default();
    // SAFETY: a read of the pointer into a local.
    if unsafe { GetCursorPos(&mut at) }.is_ok() {
        (at.x, at.y)
    } else {
        (0, 0)
    }
}

/// Carries out what a window asked of itself.
fn run_asks(presenter: &mut Presenter, picking: bool, asks: Vec<HostAsk>, cx: &mut AsyncApp) {
    for ask in asks {
        let slot = if picking {
            presenter.color_pick.as_mut()
        } else {
            presenter.capture.as_mut()
        };
        let Some(opened) = slot else {
            return;
        };
        match ask {
            HostAsk::FirstFrame => {
                cloak(opened.hwnd, false);
                claim_focus(presenter, picking, cx);
            }
            HostAsk::ClaimFocus => claim_focus(presenter, picking, cx),
            HostAsk::Hide(hidden) => {
                // SAFETY: hides or shows our own capture window between GPUI updates.
                let _ = unsafe {
                    ShowWindow(
                        hwnd(opened.hwnd),
                        if hidden { SW_HIDE } else { SW_SHOWNOACTIVATE },
                    )
                };
                if !hidden {
                    claim_focus(presenter, picking, cx);
                }
            }
            HostAsk::Cursor(c) => {
                opened.cursor.set(c);
                show_cursor(c);
            }
            // Asked only by the detached editor window, which cuts, moves and sizes itself.
            HostAsk::Region(_)
            | HostAsk::StripFrame
            | HostAsk::KeepSize(..)
            | HostAsk::SkipTaskbar(_)
            | HostAsk::MoveTo(..)
            | HostAsk::DragWindow
            | HostAsk::ImeArea(_)
            | HostAsk::ImeAllowed(_)
            | HostAsk::Redraw => {}
        }
    }
}

/// Takes the foreground and the keyboard for the capture window.
fn claim_focus(presenter: &mut Presenter, picking: bool, cx: &mut AsyncApp) {
    let slot = if picking {
        presenter.color_pick.as_ref()
    } else {
        presenter.capture.as_ref()
    };
    let Some(opened) = slot else {
        return;
    };
    let took = flashrail_core::summon::force_foreground(hwnd(opened.hwnd));
    let view = opened.view.clone();
    let _ = opened.window.update(cx, |_, window, cx| {
        view.update(cx, |view, cx| view.focus(window, cx))
    });
    if let Some(core) = presenter.core {
        system::overlay_shown(core, took);
    }
}

/// Keeps the keyboard on a capture window another window took it from, for its first seconds.
fn guard_focus(presenter: &mut Presenter, picking: bool, cx: &mut AsyncApp) {
    let slot = if picking {
        presenter.color_pick.as_mut()
    } else {
        presenter.capture.as_mut()
    };
    let Some(opened) = slot else {
        return;
    };
    let now = Instant::now();
    if opened.claim_at.is_none_or(|at| now < at) {
        return;
    }
    // SAFETY: a read of the foreground window.
    let foreground = unsafe { GetForegroundWindow() } == hwnd(opened.hwnd);
    let view = opened.view.clone();
    let next = opened
        .window
        .update(cx, |_, _, cx| {
            view.update(cx, |view, cx| {
                if view.overlay_mut().guard_focus(foreground) {
                    view.send(EdEvent::Redraw, cx);
                }
                view.overlay().foreground_retry_at(now, foreground)
            })
        })
        .ok()
        .flatten();
    opened.claim_at = next;
    if let Some(at) = next {
        let send = presenter.send.clone();
        let wait = at.saturating_duration_since(now);
        let timer = cx.background_executor().timer(wait);
        cx.background_executor()
            .spawn(async move {
                timer.await;
                nudge(&send);
            })
            .detach();
    }
}

fn serve_color_pick(presenter: &mut Presenter, cx: &mut AsyncApp) {
    let Some(opened) = presenter.color_pick.as_ref() else {
        return;
    };
    let hwnd_of_pick = opened.hwnd;
    let Some(said) = take_said(opened, cx) else {
        return;
    };
    run_asks(presenter, true, said.asks, cx);
    guard_focus(presenter, true, cx);
    for out in said.outcomes {
        let Some(answer) = color_pick_answered(&out) else {
            continue;
        };
        if presenter
            .color_pick
            .as_ref()
            .is_none_or(|p| p.hwnd != hwnd_of_pick)
        {
            return;
        }
        close_color_pick(presenter, cx);
        with_editor(presenter, cx, |overlay| match answer {
            ColorAnswer::Picked(color) => overlay.take_screen_color(color),
            ColorAnswer::Cancelled => overlay.screen_color_cancelled(),
        });
        redraw_editor(presenter, cx);
        return;
    }
}

fn serve_capture(presenter: &mut Presenter, cx: &mut AsyncApp) {
    let Some(opened) = presenter.capture.as_ref() else {
        return;
    };
    let serving = opened.hwnd;
    let Some(said) = take_said(opened, cx) else {
        return;
    };
    run_asks(presenter, false, said.asks, cx);
    guard_focus(presenter, false, cx);
    drain_patch(presenter, cx);
    for out in said.outcomes {
        if presenter.capture.as_ref().is_none_or(|c| c.hwnd != serving) {
            return;
        }
        answer_capture(presenter, out, cx);
    }
}

/// What a capture window answered, followed through.
fn answer_capture(presenter: &mut Presenter, out: OverlayOutcome, cx: &mut AsyncApp) {
    let Some(core) = presenter.core else {
        return;
    };
    let Some(opened) = presenter.capture.as_ref() else {
        return;
    };
    if let Some(purpose) = opened.chooser {
        answer_chooser(presenter, purpose, out, cx);
        return;
    }
    let shot = opened.settings.clone();
    let plan = system::after_plan(&shot, false);
    let args = Args {
        copy_first: plan.copy_first,
        auto_copy: shot.after_mode() == AfterCapture3::CopyAndEdit,
    };
    let toasts = HostToasts::for_core(core);
    let commands = {
        let Some(view) = presenter.capture.as_ref().map(|c| c.view.clone()) else {
            return;
        };
        let session = &mut presenter.session;
        let Some(commands) = presenter.capture.as_ref().and_then(|c| {
            c.window
                .update(cx, |_, _, cx| {
                    view.update(cx, |view, _| {
                        session.answered(view.overlay_mut() as &mut dyn Seat, &toasts, out, args)
                    })
                })
                .ok()
        }) else {
            return;
        };
        commands
    };
    run_commands(presenter, core, commands, cx);
}

/// Opens the picked region parked for the detached editor window, if one waits and none is up.
fn open_pending_detached(presenter: &mut Presenter, cx: &mut AsyncApp) {
    if presenter.detached.is_some() {
        return;
    }
    let Some(core) = presenter.core else {
        return;
    };
    let Some(pending) = presenter.pending_chosen.borrow_mut().take() else {
        return;
    };
    let PendingChosen {
        opening,
        copy_first,
        held,
    } = pending;
    if copy_first {
        let picture = match &opening {
            Opening::Region(chosen) => chosen.picture.clone(),
            Opening::Tall(tall) => tall.picture.clone(),
        };
        keep_recent(presenter, core, &picture);
        copy(presenter, core, picture, CopyThen::Nothing, cx);
    }
    let settings = shot_of(core);
    match detached_host::Host::open(opening, settings.clone(), Some(core), presenter.send.clone()) {
        Ok(host) => {
            let raw = host.hwnd();
            presenter.session.hold(held);
            presenter.shell.set_markup(raw);
            follow_preferences(presenter, core);
            presenter.detached = Some(OpenedDetached {
                host: host.clone(),
                hwnd: raw,
                settings,
            });
            host.send_events(Vec::new());
        }
        Err(why) => notify(
            presenter,
            "FlashRail: editor failed",
            &format!("the editor window could not be opened: {why}"),
            true,
        ),
    }
}

/// Starts hearing the preferences change, so the open editor window takes in what was saved.
fn follow_preferences(presenter: &mut Presenter, core: &'static flashrail_core::core::Core) {
    let slot = presenter.jobs.adopt.clone();
    *slot.lock().unwrap_or_else(|p| p.into_inner()) = None;
    let send = presenter.send.clone();
    presenter.jobs.follow = Some(core.bus.subscribe::<flashrail_core::commands::settings::PreferencesChanged>(
        move |prefs| {
            guard("the editor follows the preferences", || {
                *slot.lock().unwrap_or_else(|p| p.into_inner()) = Some(prefs.screenshot.clone());
                nudge(&send);
            })
        },
    ));
}

/// Closes the detached editor window, if it is up, and lets go of the editor flag it held.
fn close_detached(presenter: &mut Presenter) {
    let Some(opened) = presenter.detached.take() else {
        return;
    };
    presenter.jobs.follow = None;
    opened.host.close();
    presenter.session.hold(None);
    presenter.shell.clear_markup(opened.hwnd);
}

/// Takes in the settings saved since, in the open editor window.
fn adopt_saved(presenter: &mut Presenter) {
    let saved = presenter
        .jobs
        .adopt
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .take();
    let (Some(saved), Some(opened)) = (saved, presenter.detached.as_mut()) else {
        return;
    };
    if opened
        .host
        .with_overlay(|overlay| overlay.adopt_settings(&saved))
        .is_some()
    {
        opened.settings = saved;
        opened.host.send_events(vec![EdEvent::Redraw]);
    }
}

/// What the detached editor window answered since the host last looked.
fn serve_detached(presenter: &mut Presenter, cx: &mut AsyncApp) {
    let Some(opened) = presenter.detached.as_ref() else {
        return;
    };
    let (host, serving) = (opened.host.clone(), opened.hwnd);
    adopt_saved(presenter);
    drain_patch(presenter, cx);
    if host.is_gone() {
        presenter.session.close_editor(&OverlayOutcome::Cancelled);
        if let Some(core) = presenter.core {
            close_session(presenter, core, cx);
        }
        return;
    }
    for out in host.take_answered() {
        if presenter.detached.as_ref().is_none_or(|d| d.hwnd != serving) {
            return;
        }
        answer_detached(presenter, out, cx);
    }
}

/// What the detached editor window answered, followed through.
fn answer_detached(presenter: &mut Presenter, out: OverlayOutcome, cx: &mut AsyncApp) {
    let Some(core) = presenter.core else {
        return;
    };
    let Some(opened) = presenter.detached.as_ref() else {
        return;
    };
    let host = opened.host.clone();
    let shot = opened.settings.clone();
    let plan = system::after_plan(&shot, false);
    let args = Args {
        copy_first: plan.copy_first,
        auto_copy: shot.after_mode() == AfterCapture3::CopyAndEdit,
    };
    let toasts = HostToasts::for_core(core);
    let session = &mut presenter.session;
    let Some(commands) = host.with_overlay(|overlay| {
        session.answered(overlay as &mut dyn Seat, &toasts, out, args)
    }) else {
        return;
    };
    run_commands(presenter, core, commands, cx);
}

/// The answer of a window a chooser is waiting on: the region it asked for, or nothing.
fn answer_chooser(
    presenter: &mut Presenter,
    purpose: Purpose,
    out: OverlayOutcome,
    cx: &mut AsyncApp,
) {
    let Some(core) = presenter.core else {
        return;
    };
    let Some(opened) = presenter.capture.as_ref() else {
        return;
    };
    let view = opened.view.clone();
    let picker_rect = opened
        .window
        .update(cx, |_, _, cx| view.read(cx).overlay().picker_rect())
        .ok()
        .flatten();
    let facts = ChooserFacts {
        picker_rect,
        pointer: pointer_now(),
        desktop: opened.desktop,
        monitors: &opened.monitors,
    };
    let region = chooser_region(purpose, &out, &facts);
    close_capture(presenter, cx);
    presenter.session.close_editor(&out);
    let closed = presenter.closed;
    match region {
        Some(region) => {
            core.run(async move {
                flashrail_core::capture::off_screen(closed);
                let _ = system::hand_back(core, region).await;
            });
        }
        None => system::cancel_overlay(core),
    }
}

/// Runs the steps an answer came to, in order.
fn run_commands(
    presenter: &mut Presenter,
    core: &'static flashrail_core::core::Core,
    commands: Vec<cap::Command>,
    cx: &mut AsyncApp,
) {
    for command in commands {
        match command {
            cap::Command::OpenColorPick => open_color_pick(presenter, core, cx),
            cap::Command::SaveAs(picture) => save_as(presenter, core, picture, cx),
            cap::Command::SaveEditorPatch => drain_patch(presenter, cx),
            cap::Command::RememberRegion(region) => {
                if let Err(why) = system::remember_region(core, region) {
                    notify(presenter, "FlashRail", &why, true);
                }
            }
            cap::Command::CloseEditor { .. } => {
                close_session(presenter, core, cx);
            }
            cap::Command::StartRead(picture, kind, flip) => {
                start_read(presenter, core, picture, kind, flip)
            }
            cap::Command::StartScroll(area, flip) => start_scroll(presenter, core, area, flip),
            cap::Command::OpenChosen {
                chosen,
                copy_first,
                held,
            } => park(
                presenter,
                PendingChosen {
                    opening: Opening::Region(chosen),
                    copy_first,
                    held,
                },
            ),
            cap::Command::BurnAnnotations { video, commit } => {
                burn(presenter, core, video, commit, cx)
            }
            cap::Command::CopyFinal(picture) => copy(presenter, core, picture, CopyThen::Nothing, cx),
            cap::Command::SaveFinal(picture) => save(presenter, core, picture, cx),
            cap::Command::MarkCopying => {
                with_editor(presenter, cx, |overlay| overlay.set_copying());
            }
            cap::Command::CopyThenClose { image, spot } => {
                keep_recent(presenter, core, &image);
                let notice = HostToasts::for_core(core).copied_notice(&image);
                copy(
                    presenter,
                    core,
                    image,
                    CopyThen::Toast {
                        spot,
                        notice,
                        close: true,
                    },
                    cx,
                )
            }
            cap::Command::CopyKeepOpen { image, spot } => {
                keep_recent(presenter, core, &image);
                let notice = HostToasts::for_core(core).copied_notice(&image);
                copy(
                    presenter,
                    core,
                    image,
                    CopyThen::Toast {
                        spot,
                        notice,
                        close: false,
                    },
                    cx,
                )
            }
            cap::Command::Upload(picture) => upload(presenter, core, picture),
            cap::Command::Pin(payload, at) => pin(presenter, core, payload, at, cx),
            cap::Command::Record(pick) => record(presenter, core, pick),
        }
    }
}

/// Parks a picked region for the detached editor window, which takes it from here.
fn park(presenter: &mut Presenter, pending: PendingChosen) {
    let mut slot = presenter.pending_chosen.borrow_mut();
    if slot.is_some() {
        drop(slot);
        notify(
            presenter,
            "FlashRail",
            "a picked region is still waiting for its editor window",
            true,
        );
        slot = presenter.pending_chosen.borrow_mut();
    }
    *slot = Some(pending);
}

/// Everything that ends with the capture window or editor.
fn close_session(
    presenter: &mut Presenter,
    core: &'static flashrail_core::core::Core,
    cx: &mut AsyncApp,
) {
    drain_patch(presenter, cx);
    close_capture(presenter, cx);
    close_detached(presenter);
    system::cancel_overlay(core);
    presenter.jobs.read = None;
    presenter.jobs.save_as = None;
}

/// The editor's own setting changes, saved: one write at a time, any that come meanwhile
/// folded into one.
fn drain_patch(presenter: &mut Presenter, cx: &mut AsyncApp) {
    let Some(core) = presenter.core else {
        return;
    };
    let taken = with_editor(presenter, cx, |overlay| overlay.take_patch()).flatten();
    let Some((base, next)) = taken else {
        return;
    };
    let slot = presenter.jobs.patch.clone();
    let adopt = presenter.jobs.adopt.clone();
    let send = presenter.send.clone();
    let notices = presenter.jobs.notices.clone();
    {
        let mut held = slot.lock().unwrap_or_else(|p| p.into_inner());
        held.waiting = Some(match held.waiting.take() {
            Some((first, _)) => (first, next),
            None => (base, next),
        });
        if held.running {
            return;
        }
        held.running = true;
    }
    core.run(async move {
        loop {
            let job = {
                let mut held = slot.lock().unwrap_or_else(|p| p.into_inner());
                match held.waiting.take() {
                    Some(job) => job,
                    None => {
                        held.running = false;
                        return;
                    }
                }
            };
            match flashrail_core::commands::settings::patch_editor_preferences(core, job.0, job.1)
                .await
            {
                Ok(saved) => {
                    *adopt.lock().unwrap_or_else(|p| p.into_inner()) = Some(saved);
                    nudge(&send);
                }
                Err(why) => queue_notice(
                    &notices,
                    &send,
                    toast::Notice::notify(
                        "FlashRail: settings not saved",
                        &format!("the editor's settings were not saved: {why}"),
                        true,
                    ),
                ),
            }
        }
    });
}

/// The editor's eyedropper: the whole screen frozen again, opened beside the editor.
fn open_color_pick(
    presenter: &mut Presenter,
    core: &'static flashrail_core::core::Core,
    _cx: &mut AsyncApp,
) {
    presenter.color_pick_wanted = true;
    let send = presenter.send.clone();
    let refused = presenter.color_pick_refused.clone();
    let notices = presenter.jobs.notices.clone();
    core.run(async move {
        if let Err(why) = system::put_overlay_for(core, OverlayFor::ColorPick).await {
            queue_notice(
                &notices,
                &send,
                toast::Notice::notify("FlashRail: colour pick failed", &why, true),
            );
            refused.store(true, std::sync::atomic::Ordering::SeqCst);
            nudge(&send);
        }
    });
}

/// Save As with the editor hidden while the dialog is up.
fn save_as(
    presenter: &mut Presenter,
    core: &'static flashrail_core::core::Core,
    picture: image::RgbaImage,
    cx: &mut AsyncApp,
) {
    let facts = name_facts(
        NameFacts::now(picture.width(), picture.height()),
        &presenter.session.session_facts.clone().unwrap_or_default(),
    );
    let pattern = shot_of(core).capture.file_name_pattern;
    let offered = format!(
        "{}.png",
        flashrail_core::file_name::candidate(&pattern, &facts, 1)
    );
    let request = flashrail_core::presenter::DialogRequest::save_file(
        "Save screenshot as",
        &offered,
        "Images",
        &["png", "jpg", "jpeg", "bmp", "webp", "tif", "tiff"],
    );
    let (tx, rx) = async_channel::bounded(1);
    crate::ui::dialog::ask(Some(core), request, tx);
    let (forward, asking) = mpsc::channel();
    let send = presenter.send.clone();
    cx.background_executor()
        .spawn(async move {
            if let Ok(answer) = rx.recv().await {
                let _ = forward.send(answer);
            }
            nudge(&send);
        })
        .detach();
    with_editor(presenter, cx, |overlay| overlay.set_hidden(true));
    redraw_editor(presenter, cx);
    presenter.jobs.save_as = Some(SaveAsPending {
        picture,
        stage: SaveAsStage::Asking(asking),
    });
}

/// Keeps `picture` in the persistent `core.recent` store when the setting says so.
fn keep_recent(
    presenter: &mut Presenter,
    core: &'static flashrail_core::core::Core,
    picture: &image::RgbaImage,
) {
    if !shot_of(core).capture.keep_recent {
        if core.recent.is_enabled() {
            let _ = core.recent.set_enabled(core, false);
        }
        return;
    }
    if !core.recent.is_enabled() {
        let _ = core.recent.set_enabled(core, true);
    }
    if presenter.jobs.recent_session == 0 {
        presenter.jobs.recent_session = core.recent.new_session();
    }
    let _ = core
        .recent
        .write(core, presenter.jobs.recent_session, picture.clone());
}

/// Primes lazy disk loading of `core.recent` and core capture-toast wake once `core` is set.
fn prime_recent_and_notices(presenter: &mut Presenter) {
    if presenter.jobs.recent_primed {
        return;
    }
    let Some(core) = presenter.core else {
        return;
    };
    presenter.jobs.recent_primed = true;
    let _ = core.recent.ensure_loaded(core);
    let send = presenter.send.clone();
    core.capture_notices.set_wake(Some(Arc::new(move || {
        guard("core capture notice wake", || {
            nudge(&send);
        })
    })));
}

/// Drains passive capture toast notices emitted by core commands such as `run_last_region`.
fn poll_core_notices(presenter: &mut Presenter) {
    let Some(core) = presenter.core else {
        return;
    };
    for notice in system::take_capture_notices(core) {
        let built = match &notice.detail {
            Some(detail) => toast::Notice::notify(&notice.title, detail, notice.warn),
            None => toast::Notice::said(&notice.title, notice.warn),
        };
        show_corner_toast(presenter, built);
    }
}

fn start_read(
    presenter: &mut Presenter,
    core: &'static flashrail_core::core::Core,
    picture: image::RgbaImage,
    kind: ReadKind,
    flip: bool,
) {
    presenter.jobs.read_gen += 1;
    let picker = presenter.jobs.read_gen;
    let spot = {
        let anchor = pointer_now();
        toast::placed(&toast::Notice::said("", false), |size| {
            toast::bottom_right_spot(anchor, size)
        })
    };
    let (tx, rx) = mpsc::channel();
    let send = presenter.send.clone();
    let started = core
        .workers
        .dispatch(&core.threads, WorkerKind::Read, move || {
            let answer = AnswerGuard::new(tx, || {
                ReadAnswer::Failed("The reader stopped before it finished.".to_owned())
            });
            answer.answer(system::read_rgba(&picture, kind));
            nudge(&send);
        });
    match started {
        Ok(()) => {
            presenter.jobs.read = Some(ReadPending {
                kind,
                gen: picker,
                flip,
                spot,
                rx,
            })
        }
        Err(why) => notify(presenter, "FlashRail: couldn't read it", &why, true),
    }
}

fn start_scroll(
    presenter: &mut Presenter,
    core: &'static flashrail_core::core::Core,
    area: (i32, i32, i32, i32),
    flip: bool,
) {
    if presenter.jobs.scroll.is_some() || area.2 < 40 || area.3 < 60 {
        notify(
            presenter,
            "FlashRail",
            "Area too small to scroll. Drag over more of the page.",
            true,
        );
        return;
    }
    let allowed = match flashrail_core::privacy::allow(&core.privacy) {
        Ok(allowed) => allowed,
        Err(why) => {
            notify(presenter, "FlashRail", &why, true);
            return;
        }
    };
    let stop = flashrail_core::scroll::CancelFlag::new();
    let (events, rx) = mpsc::channel();
    let gate = presenter.jobs.gate.clone();
    let send = presenter.send.clone();
    let cancel = stop.clone();
    let started = core
        .threads
        .spawn("flashrail-scroll", Writes::No, move |quitting| {
            let on_quit = cancel.clone();
            quitting.on_raise(move || on_quit.cancel());
            let wake_events = events.clone();
            let wake_send = send.clone();
            let (img, end) = flashrail_core::scroll::follow(
                &core.threads,
                &allowed,
                Some(&gate),
                area,
                &cancel,
                &move |ev| {
                    let _ = wake_events.send(ev);
                    nudge(&wake_send);
                },
            );
            let _ = events.send(ScrollEvent::Done { img, end });
            nudge(&send);
        });
    match started {
        Ok(()) => {
            presenter.jobs.scroll = Some(ScrollPending {
                area,
                flip,
                stop,
                rx,
            });
            if let Some(old) = presenter.scroll_hud.take() {
                old.close();
            }
            match ScrollHudHost::open(area, presenter.allow_capture, presenter.shell.clone()) {
                Ok(hud) => presenter.scroll_hud = Some(hud),
                Err(why) => flashrail_core::say!("scroll hud not shown: {why}"),
            }
        }
        Err(why) => notify(presenter, "FlashRail: scrolling failed", &why.to_string(), true),
    }
}

/// Ends a scrolling capture that is following a page.
fn end_scroll(presenter: &mut Presenter) {
    if let Some(running) = presenter.jobs.scroll.take() {
        running.stop.cancel();
    }
    if let Some(hud) = presenter.scroll_hud.take() {
        hud.close();
    }
}

fn copy(
    presenter: &mut Presenter,
    core: &'static flashrail_core::core::Core,
    picture: image::RgbaImage,
    then: CopyThen,
    cx: &mut AsyncApp,
) {
    let (width, height) = picture.dimensions();
    let Ok(img) = flashrail_core::frame::RgbaImage::from_raw(width, height, picture.into_raw())
    else {
        with_editor(presenter, cx, |overlay| overlay.clear_copying());
        redraw_editor(presenter, cx);
        notify(presenter, "FlashRail", "the picture could not be copied", true);
        return;
    };
    let (tx, rx) = mpsc::channel();
    let job = flashrail_core::copy::CopyJob {
        tag: 0,
        what: flashrail_core::copy::CopyWhat::Picture {
            img,
            frame: shot_of(core).output_frame(),
        },
    };
    match flashrail_core::copy::dispatch_copy(
        &core.threads,
        &core.workers,
        core.platform.clone(),
        job,
        tx,
    ) {
        Ok(()) => {
            let rx = awaited(rx, &presenter.send, cx);
            presenter.jobs.copies.push(CopyPending { then, rx });
        }
        Err(why) => {
            with_editor(presenter, cx, |overlay| overlay.clear_copying());
            redraw_editor(presenter, cx);
            notify(presenter, "FlashRail: copy failed", &why, true);
        }
    }
}

fn save(
    presenter: &mut Presenter,
    core: &'static flashrail_core::core::Core,
    picture: image::RgbaImage,
    cx: &mut AsyncApp,
) {
    keep_recent(presenter, core, &picture);
    let shot = shot_of(core);
    let (width, height) = picture.dimensions();
    let facts = name_facts(
        NameFacts::now(width, height),
        &presenter.session.session_facts.clone().unwrap_or_default(),
    );
    let to = system::screenshot_target(&shot, system::screenshots_dir(core.paths.data_dir()), facts);
    if let Some(rx) = write_picture(presenter, core, picture, shot.output_frame(), to, cx) {
        presenter.jobs.saves.push(rx);
    }
}

/// Writes `picture` on the save lane to `to`.
fn write_picture(
    presenter: &Presenter,
    core: &'static flashrail_core::core::Core,
    picture: image::RgbaImage,
    frame: flashrail_core::frame::OutputFrame,
    to: flashrail_core::save::SaveTo,
    cx: &mut AsyncApp,
) -> Option<mpsc::Receiver<Result<flashrail_core::save::Saved, String>>> {
    let (width, height) = picture.dimensions();
    let Ok(img) = flashrail_core::frame::RgbaImage::from_raw(width, height, picture.into_raw())
    else {
        queue_notice(
            &presenter.jobs.notices,
            &presenter.send,
            toast::Notice::notify("FlashRail", "the picture could not be saved", true),
        );
        return None;
    };
    let (tx, rx) = mpsc::channel();
    let started = core
        .workers
        .dispatch(&core.threads, WorkerKind::SaveCopy, move || {
            let answer = AnswerGuard::new(tx, || Err("save worker stopped before answering".to_owned()));
            answer.answer(flashrail_core::save::save_sync(
                &core.atomic_files,
                &img,
                frame,
                to,
            ));
        });
    match started {
        Ok(()) => Some(awaited(rx, &presenter.send, cx)),
        Err(why) => {
            queue_notice(
                &presenter.jobs.notices,
                &presenter.send,
                toast::Notice::notify("FlashRail: save failed", &why, true),
            );
            None
        }
    }
}

fn pin(
    presenter: &mut Presenter,
    core: &'static flashrail_core::core::Core,
    payload: PinPayload,
    at: (i32, i32),
    cx: &mut AsyncApp,
) {
    keep_recent(presenter, core, &payload.rendered);
    let shot = shot_of(core);
    if shot.capture.auto_copy || shot.after_mode() == AfterCapture3::CopyAndEdit {
        copy(
            presenter,
            core,
            payload.rendered.clone(),
            CopyThen::Nothing,
            cx,
        );
    }
    open_pin_window_at(presenter, payload, at);
}

fn open_pin_window_at(presenter: &mut Presenter, payload: PinPayload, at: (i32, i32)) {
    match OpenedPin::open(
        payload,
        at,
        presenter.shell.clone(),
        presenter.send.clone(),
    ) {
        Ok(opened) => presenter.pins.push(opened),
        Err(why) => {
            flashrail_core::say!("pin window: {why}");
            notify(
                presenter,
                "FlashRail: pin failed",
                &format!("pin failed: {why}"),
                true,
            );
        }
    }
}

/// Sends `picture` to the chosen upload service off the UI thread and says the link or why
/// there is none. The editor stays; a press while an upload runs is ignored.
fn upload(
    presenter: &mut Presenter,
    core: &'static flashrail_core::core::Core,
    picture: image::RgbaImage,
) {
    let Some(hold) = presenter.jobs.upload.take() else {
        notify(presenter, "FlashRail", "an upload is already running", true);
        return;
    };
    let send = presenter.send.clone();
    let notices = presenter.jobs.notices.clone();
    core.run(async move {
        let _hold = hold;
        let mut png = Vec::new();
        let encoded = picture
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .map_err(|e| format!("the picture could not be encoded: {e}"));
        let answer = match encoded {
            Ok(()) => system::upload_markup_bytes(core, png).await,
            Err(why) => Err(why),
        };
        match answer {
            Ok(link) => queue_notice(
                &notices,
                &send,
                toast::Notice::said(&format!("Copied {link}"), false),
            ),
            Err(why) => queue_notice(
                &notices,
                &send,
                toast::Notice::notify("FlashRail: upload failed", &why, true),
            ),
        }
    });
}

fn burn(
    presenter: &mut Presenter,
    core: &'static flashrail_core::core::Core,
    video: std::path::PathBuf,
    commit: crate::ui::capture::editor::VideoCommit,
    cx: &mut AsyncApp,
) {
    let (width, height) = commit.frame.dimensions();
    let (tx, rx) = mpsc::channel();
    let started = flashrail_core::record::burn::dispatch_burn(
        core,
        video,
        commit,
        NameFacts::now(width, height),
        |ink, seek| compose_overlay_groups(ink, seek),
        flashrail_core::record::contract::CancelFlag::new(),
        tx,
    );
    match started {
        Ok(()) => {
            let rx = awaited(rx, &presenter.send, cx);
            presenter.jobs.burns.push(rx);
        }
        Err(why) => notify(presenter, "FlashRail: clip failed", &why, true),
    }
}

/// Starts recording what a record pick covers, once the window is gone from the screen.
fn record(
    presenter: &mut Presenter,
    core: &'static flashrail_core::core::Core,
    pick: crate::ui::capture::editor::RecordPick,
) {
    let shot = shot_of(core);
    let (desktop, monitors) = presenter
        .last_desktop
        .clone()
        .map_or((None, Vec::new()), |(d, m)| (Some(d), m));
    let covers = match covers_of(pick, desktop, &monitors, shot.record.resolved_area()) {
        Ok(covers) => covers,
        Err(words) => {
            notify(presenter, "FlashRail", words, true);
            return;
        }
    };
    let format: RecordFormat = shot.record.resolved_format();
    let closed = presenter.closed;
    let notices = presenter.jobs.notices.clone();
    let send = presenter.send.clone();
    core.run(async move {
        flashrail_core::capture::off_screen(closed);
        if let Err(why) =
            system::start_recording_covering(core, covers.region, covers.area, format).await
        {
            queue_notice(
                &notices,
                &send,
                toast::Notice::notify("FlashRail: recording failed", &why, true),
            );
        }
    });
}

/// Takes in what the jobs finished.
fn poll_jobs(presenter: &mut Presenter, cx: &mut AsyncApp) {
    prime_recent_and_notices(presenter);
    poll_core_notices(presenter);
    poll_recent_loads(presenter, cx);
    poll_read(presenter, cx);
    poll_scroll(presenter, cx);
    poll_copies(presenter, cx);
    poll_saves(presenter, cx);
    poll_save_as(presenter, cx);
    let mut burn_notices = Vec::new();
    presenter.jobs.burns.retain(|rx| match rx.try_recv() {
        Ok(Ok(path)) => {
            burn_notices.push(toast::Notice::notify(
                "FlashRail",
                &format!("Saved the annotated clip to {}", path.display()),
                false,
            ));
            false
        }
        Ok(Err(why)) => {
            burn_notices.push(toast::Notice::notify(
                "FlashRail: clip failed",
                &format!("annotating the clip failed: {why}"),
                true,
            ));
            false
        }
        Err(mpsc::TryRecvError::Empty) => true,
        Err(mpsc::TryRecvError::Disconnected) => {
            burn_notices.push(toast::Notice::notify(
                "FlashRail: clip failed",
                "the annotated clip was not written",
                true,
            ));
            false
        }
    });
    for notice in burn_notices {
        if let Some(detail) = &notice.detail {
            flashrail_core::say!("capture: {}: {detail}", notice.title);
        }
        show_corner_toast(presenter, notice);
    }
}

fn poll_copies(presenter: &mut Presenter, cx: &mut AsyncApp) {
    let mut closing = false;
    let mut show_at: Vec<(Option<(i32, i32)>, toast::Notice)> = Vec::new();
    let mut failed: Vec<String> = Vec::new();
    let mut remaining = Vec::with_capacity(presenter.jobs.copies.len());
    for copy in presenter.jobs.copies.drain(..) {
        match copy.rx.try_recv() {
            Err(mpsc::TryRecvError::Empty) => remaining.push(copy),
            got => {
                let landed = matches!(&got, Ok(answer) if answer.result.is_ok());
                match &got {
                    Ok(answer) => {
                        if let Err(why) = &answer.result {
                            failed.push(format!("the picture was not copied: {why}"));
                        }
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        failed.push("the copy worker stopped unexpectedly".to_owned());
                    }
                    Err(mpsc::TryRecvError::Empty) => {}
                }
                match copy.then {
                    CopyThen::Toast {
                        spot,
                        notice,
                        close,
                    } => {
                        if landed {
                            show_at.push((spot, notice));
                        }
                        closing |= close && landed;
                    }
                    CopyThen::ReadNotice { spot, text } => {
                        if landed {
                            show_at.push((spot, toast::Notice::said(&text, false)));
                        }
                    }
                    CopyThen::Nothing => {}
                }
            }
        }
    }
    presenter.jobs.copies = remaining;
    let had_failure = !failed.is_empty();
    for why in failed {
        notify(presenter, "FlashRail: copy failed", &why, true);
    }
    if had_failure && !closing {
        with_editor(presenter, cx, |overlay| overlay.clear_copying());
        redraw_editor(presenter, cx);
    }
    if closing {
        presenter
            .session
            .close_editor(&OverlayOutcome::Copied(image::RgbaImage::new(0, 0)));
        if let Some(core) = presenter.core {
            close_session(presenter, core, cx);
        }
    }
    for (spot, notice) in show_at {
        if spot.is_some() {
            show_toast_at(presenter, spot, notice);
        } else {
            show_corner_toast(presenter, notice);
        }
    }
}

fn poll_saves(presenter: &mut Presenter, _cx: &mut AsyncApp) {
    let mut notices = Vec::new();
    presenter.jobs.saves.retain(|rx| match rx.try_recv() {
        Ok(Ok(saved)) => {
            notices.push(toast::Notice::notify(
                "FlashRail",
                &format!("Saved {}", saved.path.display()),
                false,
            ));
            false
        }
        Ok(Err(why)) => {
            notices.push(toast::Notice::notify(
                "FlashRail: save failed",
                &format!("the picture was not saved: {why}"),
                true,
            ));
            false
        }
        Err(mpsc::TryRecvError::Empty) => true,
        Err(mpsc::TryRecvError::Disconnected) => false,
    });
    for notice in notices {
        if let Some(detail) = &notice.detail {
            flashrail_core::say!("capture: {}: {detail}", notice.title);
        }
        show_corner_toast(presenter, notice);
    }
}

fn poll_save_as(presenter: &mut Presenter, cx: &mut AsyncApp) {
    let Some(core) = presenter.core else {
        return;
    };
    let Some(mut pending) = presenter.jobs.save_as.take() else {
        return;
    };
    let restore = |presenter: &mut Presenter, cx: &mut AsyncApp| {
        with_editor(presenter, cx, |overlay| overlay.set_hidden(false));
        redraw_editor(presenter, cx);
    };
    match &pending.stage {
        SaveAsStage::Asking(rx) => match rx.try_recv() {
            Err(mpsc::TryRecvError::Empty) => {
                presenter.jobs.save_as = Some(pending);
            }
            Ok(flashrail_core::presenter::DialogAnswer::Paths(paths)) if !paths.is_empty() => {
                let to = flashrail_core::save::SaveTo::Path(paths[0].clone());
                let frame = shot_of(core).output_frame();
                match write_picture(presenter, core, pending.picture.clone(), frame, to, cx) {
                    Some(rx) => {
                        pending.stage = SaveAsStage::Writing(rx);
                        presenter.jobs.save_as = Some(pending);
                    }
                    None => restore(presenter, cx),
                }
            }
            _ => restore(presenter, cx),
        },
        SaveAsStage::Writing(rx) => match rx.try_recv() {
            Err(mpsc::TryRecvError::Empty) => {
                presenter.jobs.save_as = Some(pending);
            }
            Ok(Ok(saved)) => {
                keep_recent(presenter, core, &pending.picture);
                notify(
                    presenter,
                    "FlashRail",
                    &format!("Saved {}", saved.path.display()),
                    false,
                );
                presenter
                    .session
                    .close_editor(&OverlayOutcome::Accepted(image::RgbaImage::new(0, 0)));
                close_session(presenter, core, cx);
            }
            Ok(Err(why)) => {
                notify(
                    presenter,
                    "FlashRail: save failed",
                    &format!("the picture was not saved: {why}"),
                    true,
                );
                restore(presenter, cx);
            }
            Err(mpsc::TryRecvError::Disconnected) => restore(presenter, cx),
        },
    }
}

/// A read finished: its text, or the QR codes, go on the clipboard and the person is told what
/// was copied; a QR link opens instead when the settings say so. A picker that waited closes.
fn poll_read(presenter: &mut Presenter, cx: &mut AsyncApp) {
    let Some(core) = presenter.core else {
        return;
    };
    let Some(job) = presenter.jobs.read.as_ref() else {
        return;
    };
    let answer = match job.rx.try_recv() {
        Ok(answer) => answer,
        Err(mpsc::TryRecvError::Empty) => return,
        Err(mpsc::TryRecvError::Disconnected) => {
            ReadAnswer::Failed("The reader stopped before it finished.".to_owned())
        }
    };
    let (kind, gen, flip, spot) = (job.kind, job.gen, job.flip, job.spot);
    presenter.jobs.read = None;
    if gen != presenter.jobs.read_gen {
        return;
    }
    let opens = shot_of(core).capture.open_qr_links != flip;
    let link = answer.link_to_open(opens);
    let text = match &link {
        Some((_, host)) => flashrail_core::read::opened_notice(host),
        None => answer.notice(kind),
    };
    close_session(presenter, core, cx);
    if let Some((url, _)) = link {
        let copy_instead = answer.clipboard_text().unwrap_or_else(|| url.clone());
        if flashrail_core::opener::open(&url, None).is_err() {
            let _ = core.platform.set_clipboard_text(&copy_instead);
        }
        flashrail_core::say!("capture: {text}");
        let notice = toast::Notice::said(&text, false);
        if spot.is_some() {
            show_toast_at(presenter, spot, notice);
        } else {
            show_corner_toast(presenter, notice);
        }
        return;
    }
    if let Some(copied) = answer.clipboard_text() {
        let (tx, rx) = mpsc::channel();
        let job = flashrail_core::copy::CopyJob {
            tag: 0,
            what: flashrail_core::copy::CopyWhat::Text(copied),
        };
        if let Err(why) = flashrail_core::copy::dispatch_copy(
            &core.threads,
            &core.workers,
            core.platform.clone(),
            job,
            tx,
        ) {
            notify(presenter, "FlashRail: copy failed", &why, true);
        } else {
            let rx = awaited(rx, &presenter.send, cx);
            presenter.jobs.copies.push(CopyPending {
                then: CopyThen::ReadNotice { spot, text },
                rx,
            });
            return;
        }
    }
    if let ReadAnswer::Failed(why) = &answer {
        notify(presenter, "FlashRail: couldn't read it", why, true);
        return;
    }
    flashrail_core::say!("capture: {text}");
    let notice = toast::Notice::said(&text, true);
    if spot.is_some() {
        show_toast_at(presenter, spot, notice);
    } else {
        show_corner_toast(presenter, notice);
    }
}

/// The scrolling capture's progress, and its result once it ends: in the editor beside where
/// it was taken when it fits, else copied and saved.
fn poll_scroll(presenter: &mut Presenter, cx: &mut AsyncApp) {
    if let Some(hud) = presenter.scroll_hud.as_ref() {
        hud.tick();
    }
    let Some(core) = presenter.core else {
        return;
    };
    let Some(run) = presenter.jobs.scroll.as_ref() else {
        return;
    };
    let (area, flip) = (run.area, run.flip);
    let mut done = None;
    for event in run.rx.try_iter() {
        match event {
            ScrollEvent::Progress(h) => {
                if let Some(hud) = presenter.scroll_hud.as_ref() {
                    hud.set_height(h);
                }
            }
            ScrollEvent::Lost(lost) => {
                if let Some(hud) = presenter.scroll_hud.as_ref() {
                    hud.set_lost(lost);
                }
            }
            ScrollEvent::Done { img, end } => {
                done = Some((img, end));
            }
        }
    }
    let Some((picture, end)) = done else {
        return;
    };
    presenter.jobs.scroll = None;
    if let Some(hud) = presenter.scroll_hud.take() {
        hud.close();
    }
    match &end {
        ScrollEnd::Cancelled => return,
        ScrollEnd::Failed(_) => {
            notify(
                presenter,
                "FlashRail: scrolling failed",
                &end.notice(0).unwrap_or_default(),
                true,
            );
            return;
        }
        _ => {
            if let Some(notice) = end.notice(picture.height()) {
                notify(presenter, "FlashRail", &notice, false);
            }
        }
    }
    finish_scroll(presenter, core, picture, area, flip, cx);
}

fn finish_scroll(
    presenter: &mut Presenter,
    core: &'static flashrail_core::core::Core,
    picture: image::RgbaImage,
    area: (i32, i32, i32, i32),
    flip: bool,
    cx: &mut AsyncApp,
) {
    let shot = shot_of(core);
    let plan = system::scroll_after_plan(&shot, flip);
    if plan.opens_editor {
        let monitors = flashrail_core::windowing::monitors();
        let rects: Vec<MonitorRect> = monitors
            .iter()
            .map(|m| MonitorRect::new(m.full.x, m.full.y, m.full.width as u32, m.full.height as u32))
            .collect();
        let pic = (area.0, area.1, picture.width() as i32, picture.height() as i32);
        let middle = (pic.0 + pic.2 / 2, pic.1 + pic.3 / 2);
        let scale_at = |at: (i32, i32)| {
            monitors
                .iter()
                .find(|m| {
                    MonitorRect::new(m.full.x, m.full.y, m.full.width as u32, m.full.height as u32)
                        .contains(at)
                })
                .map_or(1.0, |m| {
                    monitor_dpi_scale(flashrail_core::placement::Area {
                        left: m.full.x,
                        top: m.full.y,
                        right: m.full.x + m.full.width,
                        bottom: m.full.y + m.full.height,
                    }) as f32
                })
        };
        if let Some(chosen) = chosen_for(picture.clone(), pic, &rects, scale_at(middle)) {
            park(
                presenter,
                PendingChosen {
                    opening: Opening::Region(Box::new(chosen)),
                    copy_first: plan.copy_first,
                    held: system::hold_editor(core).ok(),
                },
            );
            return;
        }
        let work = monitors
            .iter()
            .find(|m| {
                MonitorRect::new(m.full.x, m.full.y, m.full.width as u32, m.full.height as u32)
                    .contains((area.0 + area.2 / 2, area.1 + area.3 / 2))
            })
            .map(|m| (m.work.x, m.work.y, m.work.x + m.work.width, m.work.y + m.work.height));
        let middle_of_area = (area.0 + area.2 / 2, area.1 + area.3 / 2);
        if let Some(tall) = work.and_then(|work| {
            tall_for(picture.clone(), area.0, work, scale_at(middle_of_area))
        }) {
            park(
                presenter,
                PendingChosen {
                    opening: Opening::Tall(Box::new(tall)),
                    copy_first: plan.copy_first,
                    held: system::hold_editor(core).ok(),
                },
            );
            return;
        }
    }
    copy(presenter, core, picture.clone(), CopyThen::Nothing, cx);
    save(presenter, core, picture, cx);
}

/// Opens the picture held for marking in the detached editor window, centred on the cursor's
/// monitor, with the marks it carried restored. Another editor being open refuses it.
fn open_or_refresh_markup(presenter: &mut Presenter, cx: &mut AsyncApp) {
    let Some(core) = presenter.core else {
        return;
    };
    if let Some(video) = system::take_video_annotating(core) {
        open_video_annotate(presenter, core, video, cx);
        return;
    }
    let Some((png, editable)) = system::marking_snapshot(core) else {
        return;
    };
    system::forget_marking(core);
    let held = match system::hold_editor(core) {
        Ok(held) => held,
        Err(why) => {
            notify(presenter, "FlashRail", &why, true);
            return;
        }
    };
    presenter.jobs.recent_session = core.recent.new_session();
    let picture = match image::load_from_memory_with_format(&png, image::ImageFormat::Png) {
        Ok(decoded) => decoded.to_rgba8(),
        Err(why) => {
            notify(
                presenter,
                "FlashRail: editor failed",
                &format!("the picture could not be opened for marking: {why}"),
                true,
            );
            return;
        }
    };
    let area = flashrail_core::placement::area_for(flashrail_core::preferences::SummonOn::Cursor)
        .or_else(|| {
            (presenter.hwnd != 0)
                .then(|| flashrail_core::placement::own_area(presenter.hwnd))
                .flatten()
        });
    let Some(area) = area else {
        notify(presenter, "FlashRail", "no screen to open the picture on", true);
        return;
    };
    let scale = monitor_dpi_scale(area);
    let monitor = MonitorRect::new(
        area.left,
        area.top,
        area.width().max(0) as u32,
        area.height().max(0) as u32,
    );
    let (x, y) = flashrail_core::placement::centred_in(area, picture.width() as i32, picture.height() as i32);
    let pic = (x, y, picture.width() as i32, picture.height() as i32);
    let opening = match chosen_for(picture.clone(), pic, &[monitor], scale as f32) {
        Some(chosen) => Opening::Region(Box::new(chosen)),
        None => {
            let work = (area.left, area.top, area.right, area.bottom);
            match tall_for(picture, x.max(area.left), work, scale as f32) {
                Some(tall) => Opening::Tall(Box::new(tall)),
                None => {
                    notify(
                        presenter,
                        "FlashRail",
                        "the picture does not fit a window on this screen",
                        true,
                    );
                    return;
                }
            }
        }
    };
    park(
        presenter,
        PendingChosen {
            opening,
            copy_first: false,
            held: Some(held),
        },
    );
    open_pending_detached(presenter, cx);
    if let Some(ink) = editable.map(|e| e.annotations).filter(|a| !a.is_empty()) {
        if let Some(opened) = presenter.detached.as_ref() {
            opened.host.with_overlay(|overlay| overlay.restore_ink(ink));
            opened.host.send_events(Vec::new());
        }
    }
}

/// Opens a recorded clip in the video annotation editor window, centred on the cursor's monitor.
fn open_video_annotate(
    presenter: &mut Presenter,
    core: &'static flashrail_core::core::Core,
    opened_video: system::VideoOpened,
    cx: &mut AsyncApp,
) {
    let held = match system::hold_editor(core) {
        Ok(held) => held,
        Err(why) => {
            notify(presenter, "FlashRail: annotate", &why, true);
            return;
        }
    };
    close_capture(presenter, cx);
    let monitor_area =
        flashrail_core::placement::area_for(flashrail_core::preferences::SummonOn::Cursor)
            .or_else(|| {
                (presenter.hwnd != 0)
                    .then(|| flashrail_core::placement::own_area(presenter.hwnd))
                    .flatten()
            });
    let (frame_w, frame_h) = (
        opened_video.frame.width().max(1) as i32,
        opened_video.frame.height().max(1) as i32,
    );
    let (left, top, width, height) = match monitor_area {
        Some(area) => {
            let w = frame_w.min(area.width().max(1));
            let h = frame_h.min(area.height().max(1));
            let (x, y) = flashrail_core::placement::centred_in(area, w, h);
            (x, y, w, h)
        }
        None => (0, 0, frame_w, frame_h),
    };
    let screens = screens_of(left, top, width, height);
    let settings = shot_of(core);
    let session_settings = settings.clone();
    let send = presenter.send.clone();
    let on_close: Arc<dyn Fn(isize) + Send + Sync> = {
        let send = presenter.send.clone();
        Arc::new(move |closed_hwnd| {
            send.send(Command::CaptureClosed { hwnd: closed_hwnd });
        })
    };
    let facts = screens.facts.clone();
    let frame = opened_video.frame;
    let video_path = opened_video.video.clone();
    let video = opened_video.video;
    let duration = opened_video.duration;
    let opened = cx.update(|cx| {
        open_capture_window(
            (left, top, width, height),
            facts,
            Some(send),
            Some(on_close),
            move |facts, wake| {
                let jobs: Option<Rc<dyn crate::ui::capture::editor::wake::Jobs>> = Some(Rc::new(
                    CoreJobs::new(core, wake.waker(), None),
                ));
                Overlay::new_for_video(facts, jobs, frame, settings, video, duration)
            },
            cx,
        )
    });
    match opened {
        Ok(made) => {
            let h = made.hwnd;
            place_capture(h, (left, top, width, height));
            subclass_capture(h, made.cursor.clone());
            cursor::prepare(screens.facts.scale);
            presenter.jobs.recent_session = core.recent.new_session();
            presenter.session = Outcome::default();
            presenter.session.video_annotate = Some(video_path);
            presenter.session.hold(Some(held));
            presenter.shell.set_capture(h);
            presenter.capture = Some(OpenedCapture {
                window: made.window,
                view: made.view,
                hwnd: h,
                cursor: made.cursor,
                chooser: None,
                desktop: (left, top, width as u32, height as u32),
                monitors: screens.monitors,
                settings: session_settings,
                claim_at: Some(Instant::now()),
                _asked: made.asked,
            });
        }
        Err(why) => {
            drop(held);
            notify(
                presenter,
                "FlashRail: annotate failed",
                &format!("could not open the video editor: {why}"),
                true,
            );
        }
    }
}

/// Drains every picture queued in the core pin inbox into its own floating pin window.
fn open_pending_pins(presenter: &mut Presenter) {
    let Some(core) = presenter.core else {
        return;
    };
    let pending = system::take_pending_pins(core);
    if pending.is_empty() {
        return;
    }
    let area = flashrail_core::placement::area_for(flashrail_core::preferences::SummonOn::Cursor)
        .or_else(|| {
            flashrail_core::placement::area_for(flashrail_core::preferences::SummonOn::Primary)
        });
    for pinned in pending {
        let rendered =
            match image::load_from_memory_with_format(&pinned.png, image::ImageFormat::Png) {
                Ok(decoded) => decoded.to_rgba8(),
                Err(why) => {
                    notify(
                        presenter,
                        "FlashRail: pin failed",
                        &format!("pin failed: {why}"),
                        true,
                    );
                    continue;
                }
            };
        let source = pinned.editable.and_then(|ed| {
            let base =
                image::load_from_memory_with_format(&ed.base_png, image::ImageFormat::Png)
                    .map(|d| d.to_rgba8())
                    .unwrap_or_else(|_| rendered.clone());
            (!ed.annotations.is_empty()).then(|| {
                Box::new(PinEditable {
                    base,
                    ink: ed.annotations,
                })
            })
        });
        let (w, h) = (rendered.width() as i32, rendered.height() as i32);
        let cascade = (presenter.pins.len() as i32 % 8) * 24;
        let at = match area {
            Some(a) => {
                let (cx, cy) = flashrail_core::placement::centred_in(a, w, h);
                (cx + cascade, cy + cascade)
            }
            None => (140 + cascade, 120 + cascade),
        };
        open_pin_window_at(presenter, PinPayload { rendered, source }, at);
    }
}

/// Processes actions queued by any open floating pin window (`Close`, `Copy`, `Edit`).
fn serve_pins(presenter: &mut Presenter, cx: &mut AsyncApp) {
    let mut gone = Vec::new();
    presenter.pins.retain(|p| {
        if p.host.is_gone() {
            gone.push(p.hwnd);
            false
        } else {
            true
        }
    });
    for h in gone {
        presenter.shell.remove_pin(h);
    }
    let pending: Vec<(isize, Vec<PinAction>)> = presenter
        .pins
        .iter()
        .map(|p| (p.hwnd, p.host.take_actions()))
        .filter(|(_, actions)| !actions.is_empty())
        .collect();
    for (pin_hwnd, actions) in pending {
        for action in actions {
            match action {
                PinAction::Stay => {}
                PinAction::Close => {
                    if let Some(pos) = presenter.pins.iter().position(|p| p.hwnd == pin_hwnd) {
                        let pin = presenter.pins.swap_remove(pos);
                        pin.host.close();
                        presenter.shell.remove_pin(pin_hwnd);
                    }
                    break;
                }
                PinAction::Copy => {
                    if let (Some(core), Some(pin)) = (
                        presenter.core,
                        presenter.pins.iter().find(|p| p.hwnd == pin_hwnd),
                    ) {
                        if let Some(img) = pin.host.bitmap() {
                            let pos = pin.host.screen_pos();
                            let (w, h) = (img.width() as i32, img.height() as i32);
                            let mid = (pos.0 + w / 2, pos.1 + h / 2);
                            let s = toast::scale_for(mid);
                            let monitors = all_monitor_rects();
                            let mon = monitors
                                .iter()
                                .copied()
                                .find(|m| {
                                    (m.x..m.x + m.width as i32).contains(&mid.0)
                                        && (m.y..m.y + m.height as i32).contains(&mid.1)
                                })
                                .or_else(|| monitors.first().copied())
                                .unwrap_or(MonitorRect::new(0, 0, 1920, 1080));
                            let notice = HostToasts::for_core(core).copied_notice(&img);
                            let size = toast::size_for(&notice, s);
                            let spot = Some(toast_spot((pos.0, pos.1, w, h), mon, size, s));
                            copy(
                                presenter,
                                core,
                                img,
                                CopyThen::Toast {
                                    spot,
                                    notice,
                                    close: false,
                                },
                                cx,
                            );
                        }
                    }
                }
                PinAction::Edit => {
                    unpin_to_editor(presenter, pin_hwnd, cx);
                    break;
                }
            }
        }
    }
}

/// Unpins a floating screenshot back into the detached editor right where it sits on screen,
/// restoring any live annotations it carried. Asks an open editor to close first.
fn unpin_to_editor(presenter: &mut Presenter, pin_hwnd: isize, cx: &mut AsyncApp) {
    let Some(core) = presenter.core else {
        return;
    };
    if let Some(opened) = presenter.detached.as_ref() {
        let host = opened.host.clone();
        let clean = host.with_overlay(|ov| ov.ask_to_close()).unwrap_or(false);
        if !clean {
            host.send_events(Vec::new());
            return;
        }
        close_session(presenter, core, cx);
    }
    if let Some(opened) = presenter.capture.as_ref() {
        let view = opened.view.clone();
        let (clean, asks) = opened
            .window
            .update(cx, |_, _, cx| {
                view.update(cx, |v, _| {
                    let clean = v.overlay_mut().ask_to_close();
                    let asks = if clean { Vec::new() } else { v.take_asks() };
                    (clean, asks)
                })
            })
            .unwrap_or((false, Vec::new()));
        if !clean {
            let _ = opened.window.update(cx, |_, window, _| window.refresh());
            run_asks(presenter, false, asks, cx);
            return;
        }
        close_session(presenter, core, cx);
    }
    let held = match system::hold_editor(core) {
        Ok(held) => held,
        Err(why) => {
            notify(presenter, "FlashRail", &why, true);
            return;
        }
    };
    let Some(index) = presenter.pins.iter().position(|p| p.hwnd == pin_hwnd) else {
        return;
    };
    let pin = presenter.pins.swap_remove(index);
    let pos = pin.host.screen_pos();
    let Some(rendered) = pin.host.bitmap() else {
        pin.host.close();
        presenter.shell.remove_pin(pin_hwnd);
        return;
    };
    let (base, ink) = pin
        .host
        .take_editable()
        .unwrap_or_else(|| (rendered.clone(), Vec::new()));
    pin.host.close();
    presenter.shell.remove_pin(pin_hwnd);

    let monitors = all_monitor_rects();
    let (w, h) = (base.width() as i32, base.height() as i32);
    let pic = (pos.0, pos.1, w, h);
    let center = (pos.0 + w / 2, pos.1 + h / 2);
    let s = toast::scale_for(center);

    let opened = chosen_for(base.clone(), pic, &monitors, s).or_else(|| {
        let m = monitors
            .iter()
            .copied()
            .find(|m| {
                (m.x..m.x + m.width as i32).contains(&center.0)
                    && (m.y..m.y + m.height as i32).contains(&center.1)
            })
            .or_else(|| monitors.first().copied())?;
        let centered = (
            m.x + (m.width as i32 - w) / 2,
            m.y + (m.height as i32 - h) / 2,
            w,
            h,
        );
        chosen_for(base.clone(), centered, &monitors, s)
    });

    if let Some(chosen) = opened {
        park(
            presenter,
            PendingChosen {
                opening: Opening::Region(Box::new(chosen)),
                copy_first: false,
                held: Some(held),
            },
        );
        open_pending_detached(presenter, cx);
        if !ink.is_empty() {
            if let Some(detached) = presenter.detached.as_ref() {
                detached
                    .host
                    .with_overlay(|overlay| overlay.restore_ink(ink));
                detached.host.send_events(Vec::new());
            }
        }
        return;
    }

    let work = chrome::work_area_at(center).or_else(|| {
        monitors
            .first()
            .map(|m| (m.x, m.y, m.x + m.width as i32, m.y + m.height as i32))
    });
    if let Some(work) = work {
        if let Some(tall) = tall_for(base.clone(), pos.0, work, s) {
            park(
                presenter,
                PendingChosen {
                    opening: Opening::Tall(Box::new(tall)),
                    copy_first: false,
                    held: Some(held),
                },
            );
            open_pending_detached(presenter, cx);
            if !ink.is_empty() {
                if let Some(detached) = presenter.detached.as_ref() {
                    detached
                        .host
                        .with_overlay(|overlay| overlay.restore_ink(ink));
                    detached.host.send_events(Vec::new());
                }
            }
            return;
        }
    }

    // Couldn't fit an editor window: restore the pin at its previous spot rather than losing it.
    drop(held);
    let payload = PinPayload {
        rendered,
        source: (!ink.is_empty()).then(|| Box::new(PinEditable { base, ink })),
    };
    open_pin_window_at(presenter, payload, pos);
}

fn all_monitor_rects() -> Vec<MonitorRect> {
    flashrail_core::windowing::monitors()
        .into_iter()
        .map(|m| {
            MonitorRect::new(
                m.full.x,
                m.full.y,
                m.full.width.max(0) as u32,
                m.full.height.max(0) as u32,
            )
        })
        .collect()
}

/// Closes and destroys every open floating pin window.
fn close_all_pins(presenter: &mut Presenter) {
    let pins: Vec<OpenedPin> = presenter.pins.drain(..).collect();
    for pin in pins {
        pin.host.close();
        presenter.shell.remove_pin(pin.hwnd);
    }
}

fn indicator_bounds_for(region: Option<flashrail_core::commands::system::Region>) -> DesktopBounds {
    if region.is_some() {
        let b = flashrail_core::record::capture::read_display_map().virtual_bounds();
        return DesktopBounds::new(b.left, b.top, b.width, b.height);
    }
    if let Some(((x, y), (w, h))) = chrome::monitor_rect_at((0, 0)) {
        return DesktopBounds::new(x, y, w, h);
    }
    let b = flashrail_core::record::capture::read_display_map().virtual_bounds();
    DesktopBounds::new(b.left, b.top, b.width, b.height)
}

fn indicator_origin_for(snap: &RecordSnapshot) -> (i32, i32) {
    let bounds = indicator_bounds_for(snap.config.region);
    let place = |s: f32| {
        indicator_placement(
            bounds,
            snap.config.region,
            rec_indicator::size_at(s),
            to_device(24.0, s),
        )
    };
    let first = place(1.0);
    let s = sanitize_scale(chrome::scale_at((first.x + 1, first.y + 1)) as f32);
    let spot = if s == 1.0 { first } else { place(s) };
    (spot.x, spot.y)
}

fn close_recording_countdown(presenter: &mut Presenter) {
    if presenter
        .countdown
        .is_some_and(|c| c.kind == CountdownKind::Recording)
    {
        presenter.countdown = None;
        if let Some(overlay) = presenter.countdown_overlay.take() {
            overlay.close();
        }
        presenter.countdown_overlay_tried = false;
        presenter.recording_countdown_line = None;
        presenter.countdown_gen = presenter.countdown_gen.wrapping_add(1);
        *presenter
        .countdown_wake_due
        .lock()
        .unwrap_or_else(|p| p.into_inner()) = None;
    }
}

fn close_indicator_and_rings(presenter: &mut Presenter) {
    if let Some(rings) = presenter.click_rings.take() {
        rings.close();
    }
    if let Some(ind) = presenter.indicator.take() {
        ind.close();
    }
    presenter.indicator_tried_starting = false;
    presenter.indicator_tried_recording = false;
}

fn close_recording_ui(presenter: &mut Presenter) {
    close_recording_countdown(presenter);
    close_indicator_and_rings(presenter);
    presenter.recording_poll_armed = false;
}

fn arm_recording_poll(presenter: &mut Presenter, cx: &mut AsyncApp) {
    if presenter.recording_poll_armed {
        return;
    }
    presenter.recording_poll_armed = true;
    let send = presenter.send.clone();
    let timer = cx.background_executor().timer(Duration::from_millis(200));
    cx.background_executor()
        .spawn(async move {
            timer.await;
            nudge(&send);
        })
        .detach();
}

fn serve_recording(presenter: &mut Presenter, cx: &mut AsyncApp) {
    let active = presenter.indicator.is_some()
        || presenter.click_rings.is_some()
        || presenter
            .countdown
            .is_some_and(|c| c.kind == CountdownKind::Recording)
        || presenter.recording_poll_armed
        || presenter
            .core
            .is_some_and(|core| waiting_to_quit(presenter, core));
    if !active {
        return;
    }
    presenter.recording_poll_armed = false;
    sync_recording_ui(presenter, cx);
}

fn sync_recording_ui(presenter: &mut Presenter, cx: &mut AsyncApp) {
    let Some(core) = presenter.core else {
        return;
    };
    let snap = core.recording.snapshot(core.paths.data_dir());

    if presenter
        .indicator
        .as_ref()
        .is_some_and(|ind| ind.take_stop_requested())
    {
        let was_starting = presenter
            .indicator
            .as_ref()
            .is_some_and(|ind| ind.starting())
            || matches!(snap.phase, RecordPhase::Starting | RecordPhase::Countdown { .. });
        close_recording_ui(presenter);
        if was_starting {
            system::discard_recording(core);
        } else {
            let notices = presenter.jobs.notices.clone();
            let send = presenter.send.clone();
            core.run(async move {
                if let Err(err) = system::stop_recording(core).await {
                    flashrail_core::say!("stop recording failed: {err}");
                    queue_notice(
                        &notices,
                        &send,
                        toast::Notice::notify("FlashRail: recording failed", &err, true),
                    );
                }
            });
        }
        return;
    }

    match &snap.phase {
        RecordPhase::Countdown { remaining } => {
            close_indicator_and_rings(presenter);
            presenter.recording_countdown_line = Some(rec_indicator::sound_line(&snap.config));
            let steps = (*remaining).max(1);
            match presenter.countdown.as_mut() {
                Some(c) if c.kind == CountdownKind::Recording => {
                    c.steps = steps;
                }
                _ => {
                    if let Some(overlay) = presenter.countdown_overlay.take() {
                        overlay.close();
                    }
                    presenter.countdown_overlay_tried = false;
                    presenter.countdown = Some(Countdown::start(
                        CountdownKind::Recording,
                        Duration::from_secs(u64::from(steps)),
                        Instant::now(),
                    ));
                }
            }
            sync_countdown_overlay(presenter);
            arm_recording_poll(presenter, cx);
        }
        RecordPhase::Starting => {
            close_recording_countdown(presenter);
            if let Some(rings) = presenter.click_rings.take() {
                rings.close();
            }
            let sound = rec_indicator::sound_line(&snap.config);
            if let Some(ind) = presenter.indicator.as_ref() {
                ind.set_sound(sound);
                ind.tick();
            } else if !presenter.indicator_tried_starting {
                presenter.indicator_tried_starting = true;
                let origin = indicator_origin_for(&snap);
                match IndicatorHost::open(
                    origin,
                    sound,
                    true,
                    presenter.allow_capture,
                    presenter.shell.clone(),
                    presenter.send.clone(),
                ) {
                    Ok(ind) => presenter.indicator = Some(ind),
                    Err(e) => {
                        flashrail_core::say!(
                            "REC panel not shown ({e}); stop the recording from the tray menu."
                        );
                    }
                }
            }
            arm_recording_poll(presenter, cx);
        }
        RecordPhase::Recording | RecordPhase::Paused => {
            close_recording_countdown(presenter);
            let show_clicks = shot_of(core).record.show_clicks;
            if show_clicks && matches!(snap.phase, RecordPhase::Recording) {
                if presenter.click_rings.is_none() {
                    presenter.click_rings = ClickRingsHost::open(presenter.shell.clone());
                }
            } else if let Some(rings) = presenter.click_rings.take() {
                rings.close();
            }

            let sound = rec_indicator::sound_line(&snap.config);
            let pause_words = if matches!(snap.phase, RecordPhase::Paused) {
                Some(
                    snap.pause_reason
                        .map(rec_indicator::pause_reason_line)
                        .unwrap_or_else(|| "Paused by user".to_owned()),
                )
            } else {
                None
            };

            if let Some(ind) = presenter.indicator.as_ref() {
                if ind.starting() {
                    ind.started();
                }
                ind.set_sound(sound);
                ind.set_paused(pause_words);
                ind.tick();
            } else if !presenter.indicator_tried_recording {
                presenter.indicator_tried_recording = true;
                let origin = indicator_origin_for(&snap);
                match IndicatorHost::open(
                    origin,
                    sound,
                    false,
                    presenter.allow_capture,
                    presenter.shell.clone(),
                    presenter.send.clone(),
                ) {
                    Ok(ind) => {
                        if let Some(words) = pause_words {
                            ind.set_paused(Some(words));
                        }
                        presenter.indicator = Some(ind);
                    }
                    Err(e) => {
                        flashrail_core::say!(
                            "REC panel not shown ({e}); stop the recording from the tray menu."
                        );
                    }
                }
            }
            arm_recording_poll(presenter, cx);
        }
        RecordPhase::Finalizing => {
            close_recording_countdown(presenter);
            close_indicator_and_rings(presenter);
            arm_recording_poll(presenter, cx);
        }
        RecordPhase::Failed(err) => {
            close_recording_ui(presenter);
            if presenter.last_record_failed.as_deref() != Some(err.as_str()) {
                presenter.last_record_failed = Some(err.clone());
                notify(presenter, "FlashRail: recording failed", err, true);
            }
            if waiting_to_quit(presenter, core) {
                presenter.interactive_quitting = false;
                presenter.send.send(Command::Quit { restart: false });
            }
        }
        RecordPhase::Idle | RecordPhase::Done { .. } => {
            close_recording_ui(presenter);
            if waiting_to_quit(presenter, core) {
                presenter.interactive_quitting = false;
                presenter.send.send(Command::Quit { restart: false });
            }
        }
    }
}

/// A quit held back for a recording to finish, and not yet sent: once `Command::Quit` is
/// queued, the recording service's own quitting flag stays raised and must not send it again.
fn waiting_to_quit(presenter: &Presenter, core: &flashrail_core::core::Core) -> bool {
    !presenter.send.quit_asked() && (presenter.interactive_quitting || core.recording.is_quitting())
}

/// Closes any open glass tray menu and native fallback menu.
fn close_tray_menu(presenter: &mut Presenter, remember_close: bool) {
    if let Some(glass) = presenter.tray_glass.take() {
        let h = glass.hwnd();
        glass.close();
        presenter.shell.clear_tray(h);
        if remember_close {
            presenter.tray_menu_closed = Some(Instant::now());
        } else {
            presenter.tray_menu_closed = None;
        }
    } else if !remember_close {
        presenter.tray_menu_closed = None;
    }
    if let Some(tray) = &presenter.tray {
        tray.close();
    }
}

/// Formats an optional stored accelerator string for [`tray_menu::MenuState`].
fn non_empty_key(s: &str) -> Option<String> {
    let t = s.trim();
    (!t.is_empty()).then(|| t.to_owned())
}

fn sound_pref_name(sound: Sound) -> &'static str {
    match sound {
        Sound::None => "None",
        Sound::Mic => "Mic",
        Sound::System => "System",
        Sound::Both => "Both",
    }
}

fn update_row_from(progress: &UpdateProgress) -> (Option<String>, bool) {
    match progress {
        UpdateProgress::Available { version, .. } | UpdateProgress::Ready { version } => {
            (Some(format!("Update to {version}")), true)
        }
        UpdateProgress::Downloading { version, .. } => {
            (Some(format!("Updating to {version}...")), false)
        }
        UpdateProgress::Unknown | UpdateProgress::UpToDate | UpdateProgress::Failed { .. } => {
            (None, false)
        }
    }
}

/// Builds the tray menu's [`tray_menu::MenuState`] and optional Recent snapshot without ever
/// mutating quit state (reads `core.recording.is_quitting()`, never calls `request_interactive_quit`).
fn build_tray_menu_state(
    presenter: &Presenter,
) -> (
    tray_menu::MenuState,
    Option<Arc<Vec<flashrail_core::recent::RecentEntry>>>,
) {
    let (update, update_dot) = update_row_from(&presenter.brain.update_progress());
    let capture_counting = presenter
        .countdown
        .is_some_and(|c| c.kind == CountdownKind::Capture);

    let Some(core) = presenter.core else {
        let state = tray_menu::MenuState {
            capture_key: None,
            full_key: None,
            record_key: None,
            record: tray_menu::RecordRow::Idle,
            capture_counting,
            saving: false,
            sound: Sound::None,
            last_region: false,
            format: RecordFormat::Mp4,
            update,
            update_dot,
            finishing: None,
            attention: Vec::new(),
            held_line: None,
            asking: None,
        };
        return (state, None);
    };

    let _ = core.recent.ensure_loaded(core);
    let prefs = core.prefs.inner.try_lock().ok().map(|p| p.clone());
    let (capture_key, full_key, shot) = match prefs {
        Some(p) => (
            non_empty_key(&p.hotkey.capture),
            non_empty_key(&p.hotkey.capture_screen),
            p.screenshot,
        ),
        None => (None, None, Screenshot::default()),
    };
    let record_key = non_empty_key(&shot.hotkeys.record);
    let snap = core.recording.snapshot(core.paths.data_dir());
    let record = match snap.phase {
        RecordPhase::Idle | RecordPhase::Done { .. } | RecordPhase::Failed(_) => {
            tray_menu::RecordRow::Idle
        }
        RecordPhase::Countdown { .. } => tray_menu::RecordRow::Counting,
        RecordPhase::Starting => tray_menu::RecordRow::Starting,
        RecordPhase::Recording | RecordPhase::Paused => tray_menu::RecordRow::Recording,
        RecordPhase::Finalizing if snap.config.format == RecordFormat::Gif => {
            tray_menu::RecordRow::MakingGif
        }
        RecordPhase::Finalizing => tray_menu::RecordRow::Stopping,
    };
    let quitting = core.recording.is_quitting() || presenter.interactive_quitting;
    let finishing = quitting.then(|| tray_menu::Finishing {
        label: if matches!(snap.phase, RecordPhase::Finalizing)
            && snap.config.format == RecordFormat::Gif
        {
            "Finishing the GIF..."
        } else {
            tray_menu::FINISHING
        },
        quit_now: true,
    });
    let state = tray_menu::MenuState {
        capture_key,
        full_key,
        record_key,
        record,
        capture_counting,
        saving: false,
        sound: Sound::parse(&shot.record.sound),
        last_region: system::last_region(core).is_some(),
        format: shot.record.resolved_format(),
        update,
        update_dot,
        finishing,
        attention: Vec::new(),
        held_line: None,
        asking: None,
    };
    let recent = (shot.capture.keep_recent && finishing.is_none()).then(|| core.recent.snapshot());
    (state, recent)
}

/// Opens the custom D27 glass tray menu at `at`, toggles it closed if already open, or falls
/// back to the native Win32 `Owner` popup if creating the glass window fails.
fn open_or_toggle_tray_menu(presenter: &mut Presenter, at: (i32, i32)) {
    if presenter.tray_glass.is_some() {
        close_tray_menu(presenter, true);
        return;
    }
    if presenter
        .tray_menu_closed
        .is_some_and(|t| t.elapsed() < MENU_REOPEN_GUARD)
    {
        return;
    }
    presenter.tray_click_at = Some(at);
    let (state, recent) = build_tray_menu_state(presenter);
    match TrayHost::open(
        at,
        state,
        recent,
        presenter.allow_capture,
        presenter.shell.clone(),
        presenter.send.clone(),
    ) {
        Ok(host) => {
            presenter.tray_glass = Some(host);
        }
        Err(why) => {
            flashrail_core::say!("tray menu glass open failed ({why}); falling back to native menu");
            match &presenter.tray {
                Some(tray) => tray.show(at),
                None => flashrail_core::say!("the tray menu has no window to open from"),
            }
        }
    }
}

fn with_tray_record_prefs(
    base: &flashrail_core::preferences::Preferences,
    sound: Option<Sound>,
    sound_touched: bool,
    format: Option<RecordFormat>,
) -> flashrail_core::preferences::Preferences {
    let mut next = base.clone();
    if let Some(s) = sound {
        next.screenshot.record.sound = sound_pref_name(s).to_owned();
    }
    if sound_touched {
        next.screenshot.record.hotkey_follows_sound = true;
    }
    if let Some(f) = format {
        match f {
            RecordFormat::Mp4 => {
                next.screenshot.record.format = "MP4".to_owned();
                next.screenshot.record.container = "MP4".to_owned();
            }
            RecordFormat::Mkv => {
                next.screenshot.record.format = "MKV".to_owned();
                next.screenshot.record.container = "MKV".to_owned();
            }
            RecordFormat::Gif => {
                next.screenshot.record.format = "GIF".to_owned();
            }
        }
    }
    next
}

/// Persists Sound and/or Format chip changes to preferences via `patch_preferences` while
/// keeping the tray menu open.
fn save_tray_record_prefs(
    core: &'static flashrail_core::core::Core,
    sound: Option<Sound>,
    sound_touched: bool,
    format: Option<RecordFormat>,
) {
    if sound.is_none() && !sound_touched && format.is_none() {
        return;
    }
    core.run(async move {
        let base = core.prefs.inner.lock().await.clone();
        let next = with_tray_record_prefs(&base, sound, sound_touched, format);
        if let Err(why) =
            flashrail_core::commands::settings::patch_preferences(core, base, next).await
        {
            flashrail_core::say!("tray menu prefs save failed: {why}");
        }
    });
}

/// Ticks the open glass tray menu on every serve pass, persists live chip changes, and
/// dispatches its [`tray_menu::MenuOutcome`] once closed or activated.
fn serve_tray(presenter: &mut Presenter, cx: &mut AsyncApp) {
    let Some(host) = presenter.tray_glass.clone() else {
        return;
    };
    host.tick();
    if let Some(core) = presenter.core {
        let (sound_chg, format_chg) = host.take_pref_changes();
        if sound_chg.is_some() || format_chg.is_some() {
            save_tray_record_prefs(core, sound_chg, sound_chg.is_some(), format_chg);
        }
    }
    let outcome = host.take_outcome();
    if outcome.is_none() && !host.is_gone() {
        return;
    }
    let closed_hwnd = host.hwnd();
    let chosen_format = host.format();
    let sound_touched = host.sound_touched();
    let starting_recording = matches!(
        outcome,
        Some(tray_menu::MenuOutcome::Run(tray_menu::TrayEvent::StartRecording(_)))
    );
    if !starting_recording {
        if let Some(core) = presenter.core {
            let (sound_chg, format_chg) = host.take_pref_changes();
            if sound_chg.is_some() || format_chg.is_some() {
                save_tray_record_prefs(core, sound_chg, sound_touched, format_chg);
            }
        }
    }
    close_tray_menu(presenter, true);
    if let Some(out) = outcome {
        finish_tray_menu(presenter, out, closed_hwnd, chosen_format, sound_touched, cx);
    }
}

/// Runs the action chosen from the glass tray menu after the menu has closed.
fn finish_tray_menu(
    presenter: &mut Presenter,
    outcome: tray_menu::MenuOutcome,
    closed_hwnd: isize,
    chosen_format: Option<RecordFormat>,
    sound_touched: bool,
    cx: &mut AsyncApp,
) {
    use tray_menu::{MenuOutcome, TrayEvent};

    match outcome {
        MenuOutcome::Closed => {}
        MenuOutcome::Recent { index, edit } => {
            let Some(core) = presenter.core else {
                return;
            };
            let entry = core.recent.snapshot().get(index).cloned();
            let Some(entry) = entry else {
                notify(
                    presenter,
                    "FlashRail: that capture is gone",
                    "It was replaced by newer ones.",
                    false,
                );
                return;
            };
            let (tx, rx) = mpsc::channel();
            if let Err(why) = core.recent.load_full_png(core, entry.id, edit, tx) {
                notify(presenter, "FlashRail", &why, true);
                return;
            }
            let rx = awaited(rx, &presenter.send, cx);
            presenter.jobs.recent_loads.push(rx);
        }
        MenuOutcome::Run(ev) => match ev {
            TrayEvent::OpenFlashRail => {
                presenter.send.send(Command::Summon(Summon::Show {
                    pressed_at: Instant::now(),
                }));
            }
            TrayEvent::Capture => {
                spawn_tray_capture(presenter, closed_hwnd, None);
            }
            TrayEvent::CaptureText => {
                spawn_tray_capture(presenter, closed_hwnd, Some(TrayCaptureMode::Text));
            }
            TrayEvent::CaptureQr => {
                spawn_tray_capture(presenter, closed_hwnd, Some(TrayCaptureMode::Qr));
            }
            TrayEvent::CaptureScroll => {
                spawn_tray_capture(presenter, closed_hwnd, Some(TrayCaptureMode::Scroll));
            }
            TrayEvent::StartRecording(sound) => {
                spawn_tray_capture_with_prefs(
                    presenter,
                    closed_hwnd,
                    Some(TrayCaptureMode::Record),
                    Some((Some(sound), sound_touched, chosen_format)),
                );
            }
            TrayEvent::CaptureFullScreen => {
                let Some(core) = presenter.core else {
                    return;
                };
                let notices = presenter.jobs.notices.clone();
                let send = presenter.send.clone();
                core.run(async move {
                    flashrail_core::capture::off_screen(closed_hwnd);
                    if let Err(why) = system::capture_screen(core).await {
                        queue_notice(
                            &notices,
                            &send,
                            toast::Notice::notify("FlashRail: capture failed", &why, true),
                        );
                    }
                });
            }
            TrayEvent::CaptureDelayed(secs) => {
                let Some(core) = presenter.core else {
                    return;
                };
                if let Err(why) = system::capture_after(core, secs) {
                    notify(presenter, "FlashRail", &why, true);
                }
            }
            TrayEvent::CancelPending => {
                cancel_countdown(presenter);
            }
            TrayEvent::CaptureLastRegion => {
                let Some(core) = presenter.core else {
                    return;
                };
                let notices = presenter.jobs.notices.clone();
                let send = presenter.send.clone();
                core.run(async move {
                    flashrail_core::capture::off_screen(closed_hwnd);
                    if let Err(why) = system::run_last_region(core).await {
                        queue_notice(
                            &notices,
                            &send,
                            toast::Notice::notify("FlashRail: capture failed", &why, true),
                        );
                    }
                });
            }
            TrayEvent::StopRecording => {
                let Some(core) = presenter.core else {
                    return;
                };
                let notices = presenter.jobs.notices.clone();
                let send = presenter.send.clone();
                core.run(async move {
                    if let Err(why) = system::stop_recording(core).await {
                        queue_notice(
                            &notices,
                            &send,
                            toast::Notice::notify("FlashRail: recording failed", &why, true),
                        );
                    }
                });
            }
            TrayEvent::CancelGif => {
                if let Some(core) = presenter.core {
                    system::discard_recording(core);
                }
            }
            TrayEvent::AnnotateLastRecording => {
                let Some(core) = presenter.core else {
                    return;
                };
                let notices = presenter.jobs.notices.clone();
                let send = presenter.send.clone();
                core.run(async move {
                    if let Err(why) = system::open_annotate_last_recording(core).await {
                        queue_notice(
                            &notices,
                            &send,
                            toast::Notice::notify("FlashRail", &why, true),
                        );
                    }
                });
            }
            TrayEvent::OpenSaveFolder => {
                let Some(core) = presenter.core else {
                    return;
                };
                let shot = shot_of(core);
                let target = shot
                    .folders
                    .save_target(system::screenshots_dir(core.paths.data_dir()));
                let dir = flashrail_core::save::at_write(&target);
                let _ = std::fs::create_dir_all(&dir);
                if let Err(why) = flashrail_core::opener::open(&dir.to_string_lossy(), None) {
                    notify(
                        presenter,
                        "FlashRail",
                        &format!("Could not open screenshots folder: {why}"),
                        true,
                    );
                }
            }
            TrayEvent::OpenRecordingsFolder => {
                let Some(core) = presenter.core else {
                    return;
                };
                let dir = core.recording.resolve_recordings_dir(core);
                let _ = std::fs::create_dir_all(&dir);
                if let Err(why) = flashrail_core::opener::open(&dir.to_string_lossy(), None) {
                    notify(
                        presenter,
                        "FlashRail",
                        &format!("Could not open recordings folder: {why}"),
                        true,
                    );
                }
            }
            TrayEvent::ConvertImage => {
                presenter
                    .send
                    .send(Command::OpenConvert(ConvertKind::Image));
            }
            TrayEvent::ConvertVideo => {
                presenter
                    .send
                    .send(Command::OpenConvert(ConvertKind::Video));
            }
            TrayEvent::Settings => {
                presenter.send.send(Command::OpenSettings(None));
            }
            TrayEvent::HeldKept => {
                presenter
                    .send
                    .send(Command::OpenSettings(Some("screenshot".to_owned())));
            }
            TrayEvent::CheckForUpdates | TrayEvent::About => {
                if let Some(core) = presenter.core {
                    if matches!(
                        presenter.brain.update_progress(),
                        UpdateProgress::Unknown
                            | UpdateProgress::UpToDate
                            | UpdateProgress::Failed { .. }
                    ) {
                        core.run(async move {
                            flashrail_core::update::check(core, true).await;
                        });
                    }
                }
                presenter
                    .send
                    .send(Command::OpenSettings(Some("about".to_owned())));
            }
            TrayEvent::Exit => {
                presenter.send.send(Command::InteractiveQuit);
            }
            TrayEvent::Attention(..)
            | TrayEvent::AttentionNotice(_)
            | TrayEvent::RecentCopy(_)
            | TrayEvent::RecentEdit(_)
            | TrayEvent::SetFormat(_)
            | TrayEvent::None => {}
        },
    }
}

fn spawn_tray_capture(
    presenter: &mut Presenter,
    closed_hwnd: isize,
    mode: Option<TrayCaptureMode>,
) {
    spawn_tray_capture_with_prefs(presenter, closed_hwnd, mode, None);
}

fn spawn_tray_capture_with_prefs(
    presenter: &mut Presenter,
    closed_hwnd: isize,
    mode: Option<TrayCaptureMode>,
    record_prefs: Option<(Option<Sound>, bool, Option<RecordFormat>)>,
) {
    let Some(core) = presenter.core else {
        return;
    };
    if let Ok(mut slot) = presenter.pending_tray_capture.lock() {
        *slot = mode;
    }
    let pending = presenter.pending_tray_capture.clone();
    let notices = presenter.jobs.notices.clone();
    let send = presenter.send.clone();
    core.run(async move {
        if let Some((sound, sound_touched, format)) = record_prefs {
            if sound.is_some() || sound_touched || format.is_some() {
                let base = core.prefs.inner.lock().await.clone();
                let next = with_tray_record_prefs(&base, sound, sound_touched, format);
                if let Err(why) =
                    flashrail_core::commands::settings::patch_preferences(core, base, next).await
                {
                    flashrail_core::say!("tray menu prefs save failed: {why}");
                }
            }
        }
        flashrail_core::capture::off_screen(closed_hwnd);
        if let Err(why) = system::put_overlay_up(core).await {
            if let Ok(mut slot) = pending.lock() {
                if *slot == mode {
                    *slot = None;
                }
            }
            queue_notice(
                &notices,
                &send,
                toast::Notice::notify("FlashRail: capture failed", &why, true),
            );
        }
    });
}

/// Interactive two-phase tray quit (R2-M4): asks `core.recording.request_interactive_quit()`.
/// Immediately queues forced `Command::Quit` when idle or on a second click ("Quit now"); when
/// a recording is active, triggers stop/finalize and waits for `Idle`/`Done`/`Failed` to quit.
fn handle_interactive_quit(presenter: &mut Presenter, cx: &mut AsyncApp) {
    cancel_countdown(presenter);
    let Some(core) = presenter.core else {
        presenter.send.send(Command::Quit { restart: false });
        return;
    };
    if core.recording.request_interactive_quit() {
        presenter.interactive_quitting = false;
        presenter.send.send(Command::Quit { restart: false });
        return;
    }
    presenter.interactive_quitting = true;
    let snap = core.recording.snapshot(core.paths.data_dir());
    if matches!(
        snap.phase,
        RecordPhase::Starting | RecordPhase::Recording | RecordPhase::Paused
    ) {
        let send = presenter.send.clone();
        core.run(async move {
            let _ = system::stop_recording(core).await;
            nudge(&send);
        });
    }
    arm_recording_poll(presenter, cx);
}

fn open_convert_dialog(presenter: &mut Presenter, kind: ConvertKind) {
    close_tray_menu(presenter, false);
    match kind {
        ConvertKind::Image => {
            if let Some(existing) = presenter.convert_image.as_ref().filter(|h| !h.is_gone()) {
                existing.focus();
                return;
            }
            presenter.convert_image = None;
            match ConvertImageHost::open(
                presenter.allow_capture,
                presenter.shell.clone(),
                presenter.send.clone(),
            ) {
                Ok(host) => {
                    if presenter.convert_image_job.is_some() {
                        host.set_working(Instant::now());
                    }
                    presenter.convert_image = Some(host);
                }
                Err(why) => {
                    flashrail_core::say!("convert image dialog could not open: {why}");
                }
            }
        }
        ConvertKind::Video => {
            if let Some(existing) = presenter.convert_video.as_ref().filter(|h| !h.is_gone()) {
                existing.focus();
                return;
            }
            presenter.convert_video = None;
            match ConvertVideoHost::open(
                presenter.allow_capture,
                presenter.shell.clone(),
                presenter.send.clone(),
            ) {
                Ok(host) => {
                    if presenter.convert_video_job.is_some() {
                        host.set_working(Instant::now());
                    }
                    presenter.convert_video = Some(host);
                }
                Err(why) => {
                    flashrail_core::say!("convert video dialog could not open: {why}");
                }
            }
        }
    }
}

fn cancel_convert_jobs(presenter: &mut Presenter) {
    if let Some(job) = presenter.convert_image_job.take() {
        job.stop.cancel();
    }
    if let Some(job) = presenter.convert_video_job.take() {
        job.stop.cancel();
    }
    presenter.convert_image_pick = None;
    presenter.convert_video_pick = None;
}

fn close_convert_dialogs(presenter: &mut Presenter) {
    if let Some(host) = presenter.convert_image.take() {
        host.close();
    }
    if let Some(host) = presenter.convert_video.take() {
        host.close();
    }
}

fn ask_convert_file(
    presenter: &Presenter,
    title: &str,
    filter_name: &str,
    extensions: &[&str],
    cx: &mut AsyncApp,
) -> mpsc::Receiver<flashrail_core::presenter::DialogAnswer> {
    let request = flashrail_core::presenter::DialogRequest::pick_file(title, filter_name, extensions);
    let (tx, rx) = async_channel::bounded(1);
    crate::ui::dialog::ask(presenter.core, request, tx);
    let (forward, asking) = mpsc::channel();
    let send = presenter.send.clone();
    cx.background_executor()
        .spawn(async move {
            if let Ok(answer) = rx.recv().await {
                let _ = forward.send(answer);
            }
            nudge(&send);
        })
        .detach();
    asking
}

fn serve_convert(presenter: &mut Presenter, cx: &mut AsyncApp) {
    if presenter.convert_image.as_ref().is_some_and(|h| h.is_gone()) {
        presenter.convert_image = None;
        presenter.convert_image_pick = None;
    }
    if presenter.convert_video.as_ref().is_some_and(|h| h.is_gone()) {
        presenter.convert_video = None;
        presenter.convert_video_pick = None;
    }

    if let Some(rx) = presenter.convert_image_pick.as_ref() {
        let picked = match rx.try_recv() {
            Ok(flashrail_core::presenter::DialogAnswer::Paths(paths)) => {
                Some(paths.into_iter().next().map(Ok))
            }
            Err(mpsc::TryRecvError::Disconnected) => Some(None),
            Err(mpsc::TryRecvError::Empty) => None,
        };
        if let Some(choice) = picked {
            presenter.convert_image_pick = None;
            if let Some(host) = presenter.convert_image.as_ref() {
                host.set_picked(choice);
            }
        }
    }

    if let Some(rx) = presenter.convert_video_pick.as_ref() {
        let picked = match rx.try_recv() {
            Ok(flashrail_core::presenter::DialogAnswer::Paths(paths)) => {
                Some(paths.into_iter().next().map(Ok))
            }
            Err(mpsc::TryRecvError::Disconnected) => Some(None),
            Err(mpsc::TryRecvError::Empty) => None,
        };
        if let Some(choice) = picked {
            presenter.convert_video_pick = None;
            if let Some(host) = presenter.convert_video.as_ref() {
                host.set_picked(choice);
            }
        }
    }

    if let Some(job) = presenter.convert_image_job.as_ref() {
        let finished = match job.rx.try_recv() {
            Ok(flashrail_core::convert::Converted(done)) => Some(done),
            Err(mpsc::TryRecvError::Disconnected) => {
                Some(Err("The conversion stopped unexpectedly.".to_owned()))
            }
            Err(mpsc::TryRecvError::Empty) => None,
        };
        if let Some(done) = finished {
            presenter.convert_image_job = None;
            if let Some(host) = presenter.convert_image.as_ref().filter(|h| !h.is_gone()) {
                host.set_result(done);
            } else {
                match done {
                    Ok(path) => {
                        let name = path.file_name().map_or_else(
                            || path.display().to_string(),
                            |n| n.to_string_lossy().into_owned(),
                        );
                        notify(presenter, "FlashRail", &format!("Saved as {name}"), false);
                    }
                    Err(why) => notify(presenter, "FlashRail", &why, true),
                }
            }
        }
    }

    if let Some(job) = presenter.convert_video_job.as_ref() {
        let finished = match job.rx.try_recv() {
            Ok(flashrail_core::convert::Converted(done)) => Some(done),
            Err(mpsc::TryRecvError::Disconnected) => {
                Some(Err("The conversion stopped unexpectedly.".to_owned()))
            }
            Err(mpsc::TryRecvError::Empty) => None,
        };
        if let Some(done) = finished {
            presenter.convert_video_job = None;
            if let Some(host) = presenter.convert_video.as_ref().filter(|h| !h.is_gone()) {
                host.set_result(done);
            } else {
                match done {
                    Ok(path) => {
                        let name = path.file_name().map_or_else(
                            || path.display().to_string(),
                            |n| n.to_string_lossy().into_owned(),
                        );
                        notify(presenter, "FlashRail", &format!("Saved as {name}"), false);
                    }
                    Err(why) => notify(presenter, "FlashRail", &why, true),
                }
            }
        }
    }

    if let Some(host) = presenter.convert_image.clone() {
        for action in host.take_actions() {
            match action {
                ConvertImageAction::PickFile { title, extensions } => {
                    presenter.convert_image_pick =
                        Some(ask_convert_file(presenter, title, "Images", extensions, cx));
                }
                ConvertImageAction::StartConvert {
                    src,
                    dst,
                    kind,
                    quality,
                    divisor,
                } => {
                    let Some(core) = presenter.core else {
                        host.set_result(Err("FlashRail is not ready to convert yet.".to_owned()));
                        continue;
                    };
                    if presenter.convert_image_job.is_some() {
                        host.set_result(Err("Another image conversion is already running.".to_owned()));
                        continue;
                    }
                    let stop = flashrail_core::record::contract::CancelFlag::new();
                    let (tx, rx) = mpsc::channel();
                    let send = presenter.send.clone();
                    flashrail_core::convert::dispatch_image(
                        core,
                        flashrail_core::convert::ConvertImageJob {
                            src,
                            dst,
                            kind,
                            quality,
                            divisor,
                            stop: stop.clone(),
                        },
                        tx,
                        move || nudge(&send),
                    );
                    presenter.convert_image_job = Some(ActiveConvertJob { rx, stop });
                    host.set_working(Instant::now());
                }
                ConvertImageAction::CancelConvert => {
                    if let Some(job) = presenter.convert_image_job.as_ref() {
                        job.stop.cancel();
                    }
                }
            }
        }
    }

    if let Some(host) = presenter.convert_video.clone() {
        for action in host.take_actions() {
            match action {
                ConvertVideoAction::PickFile { title, extensions } => {
                    presenter.convert_video_pick =
                        Some(ask_convert_file(presenter, title, "Videos", extensions, cx));
                }
                ConvertVideoAction::StartConvert { src, dst, plan } => {
                    let Some(core) = presenter.core else {
                        host.set_result(Err("FlashRail is not ready to convert yet.".to_owned()));
                        continue;
                    };
                    if presenter.convert_video_job.is_some() {
                        host.set_result(Err("Another video conversion is already running.".to_owned()));
                        continue;
                    }
                    let stop = flashrail_core::record::contract::CancelFlag::new();
                    let (tx, rx) = mpsc::channel();
                    let send = presenter.send.clone();
                    flashrail_core::convert::dispatch_video(
                        core,
                        flashrail_core::convert::ConvertJob {
                            src,
                            dst,
                            plan,
                            stop: stop.clone(),
                        },
                        tx,
                        move || nudge(&send),
                    );
                    presenter.convert_video_job = Some(ActiveConvertJob { rx, stop });
                    host.set_working(Instant::now());
                }
                ConvertVideoAction::CancelConvert => {
                    if let Some(job) = presenter.convert_video_job.as_ref() {
                        job.stop.cancel();
                    }
                }
            }
        }
    }
}

fn poll_recent_loads(presenter: &mut Presenter, cx: &mut AsyncApp) {
    let Some(core) = presenter.core else {
        presenter.jobs.recent_loads.clear();
        return;
    };
    let mut loaded = Vec::new();
    presenter.jobs.recent_loads.retain(|rx| match rx.try_recv() {
        Ok(reply) => {
            loaded.push(reply);
            false
        }
        Err(mpsc::TryRecvError::Empty) => true,
        Err(mpsc::TryRecvError::Disconnected) => false,
    });
    for reply in loaded {
        match reply {
            RecentReply::Loaded { img, edit: false } => {
                let notice = HostToasts::for_core(core).copied_notice(&img);
                let spot = presenter.tray_click_at.map(|(x, y)| {
                    let s = toast::scale_for((x, y));
                    let (w, h) = toast::size_for(&notice, s);
                    (x - w as i32, y - h as i32 - to_device(16.0, s))
                });
                copy(
                    presenter,
                    core,
                    img,
                    CopyThen::Toast {
                        spot,
                        notice,
                        close: false,
                    },
                    cx,
                );
            }
            RecentReply::Loaded { img, edit: true } => {
                open_recent_in_editor(presenter, core, img, cx);
            }
            RecentReply::Gone => {
                notify(
                    presenter,
                    "FlashRail: that capture is gone",
                    "It was replaced by newer ones.",
                    false,
                );
            }
            RecentReply::Changed(_) => {}
        }
    }
}

fn open_recent_in_editor(
    presenter: &mut Presenter,
    core: &'static flashrail_core::core::Core,
    img: image::RgbaImage,
    cx: &mut AsyncApp,
) {
    if presenter.capture.is_some() || presenter.detached.is_some() {
        notify(presenter, "FlashRail: busy", system::BUSY, false);
        return;
    }
    let Some(held) = core.editor_open.try_acquire() else {
        notify(presenter, "FlashRail: busy", system::BUSY, false);
        return;
    };
    let at = presenter.tray_click_at.unwrap_or_else(pointer_now);
    let monitors = all_monitor_rects();
    let Some(m) = monitors
        .iter()
        .copied()
        .find(|m| {
            (m.x..m.x + m.width as i32).contains(&at.0)
                && (m.y..m.y + m.height as i32).contains(&at.1)
        })
        .or_else(|| monitors.first().copied())
    else {
        drop(held);
        return;
    };
    let (w, h) = (img.width() as i32, img.height() as i32);
    let centered = (
        m.x + (m.width as i32 - w) / 2,
        m.y + (m.height as i32 - h) / 2,
        w,
        h,
    );
    let center = (centered.0 + w / 2, centered.1 + h / 2);
    let s = toast::scale_for(center);
    if let Some(chosen) = chosen_for(img.clone(), centered, &monitors, s) {
        presenter.jobs.recent_session = core.recent.new_session();
        park(
            presenter,
            PendingChosen {
                opening: Opening::Region(Box::new(chosen)),
                copy_first: false,
                held: Some(held),
            },
        );
        open_pending_detached(presenter, cx);
        return;
    }
    let work = chrome::work_area_at(center)
        .unwrap_or((m.x, m.y, m.x + m.width as i32, m.y + m.height as i32));
    if let Some(tall) = tall_for(img, centered.0, work, s) {
        presenter.jobs.recent_session = core.recent.new_session();
        park(
            presenter,
            PendingChosen {
                opening: Opening::Tall(Box::new(tall)),
                copy_first: false,
                held: Some(held),
            },
        );
        open_pending_detached(presenter, cx);
        return;
    }
    drop(held);
    notify(
        presenter,
        "FlashRail: editor failed",
        "That capture could not fit on screen.",
        true,
    );
}

/// Closes an open Settings window cleanly, flushing pending edits and dropping
/// decoded `RenderImage`s before `remove_window()` (M7). Dropping `OpenedSettings`
/// also unsubscribes `SettingsEvents` immediately (C1).
fn close_settings(presenter: &mut Presenter, cx: &mut AsyncApp) {
    let Some(opened) = presenter.settings.take() else {
        return;
    };
    let s_hwnd = opened.hwnd;
    let s_view = opened.view.clone();
    let _ = opened.window.update(cx, |_, window, cx| {
        s_view.update(cx, |view, cx| view.will_close(window, cx));
        window.remove_window();
    });
    drop(opened);
    presenter.shell.clear_settings(s_hwnd);
}

/// Effective DPI scale factor for the monitor covering `area` (falls back to 1.0 / 96 DPI).
fn monitor_dpi_scale(area: flashrail_core::placement::Area) -> f64 {
    let rect = RECT {
        left: area.left,
        top: area.top,
        right: area.right,
        bottom: area.bottom,
    };
    let mut dpi_x: u32 = 0;
    let mut dpi_y: u32 = 0;
    // SAFETY: read-only monitor and effective DPI queries on a valid local RECT.
    unsafe {
        let monitor = MonitorFromRect(&rect, MONITOR_DEFAULTTONEAREST);
        if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok() && dpi_x > 0
        {
            return f64::from(dpi_x) / 96.0;
        }
    }
    1.0
}

/// Shows and focuses a standalone GPUI window between GPUI updates (used by
/// the `--settings-shot` capture loop, which runs its own async task outside updates).
pub(crate) fn show_window_between_updates(hwnd_raw: isize) {
    // SAFETY: shows our own GPUI window outside any GPUI update.
    let _ = unsafe { ShowWindow(hwnd(hwnd_raw), SW_SHOW) };
    let _ = flashrail_core::summon::force_foreground(hwnd(hwnd_raw));
}

/// Moves and resizes a standalone GPUI window (scaled to the target monitor's
/// effective DPI) between GPUI updates, keeping it topmost so DWM screen
/// capture is unoccluded.
pub(crate) fn place_window_between_updates(hwnd_raw: isize, logical_w: i32, logical_h: i32) {
    let h = hwnd(hwnd_raw);
    let area = flashrail_core::placement::area_for(flashrail_core::preferences::SummonOn::Primary);
    let scale = area.map(monitor_dpi_scale).unwrap_or(1.0);
    let w = (f64::from(logical_w) * scale).round() as i32;
    let height = (f64::from(logical_h) * scale).round() as i32;
    let (x, y) = match area {
        Some(a) => flashrail_core::placement::centred_in(a, w, height),
        None => (120, 80),
    };
    // SAFETY: move/resize on our own window handle outside any GPUI update.
    let _ = unsafe { SetWindowPos(h, Some(HWND_TOPMOST), x, y, w, height, SWP_SHOWWINDOW) };
}

/// [`place_window_between_updates`], sizing the client area rather than the outer frame, as a
/// fold does, and never taking the foreground from whoever is typing elsewhere.
pub(crate) fn place_client_between_updates(hwnd_raw: isize, logical_w: i32, logical_h: i32) {
    use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, GetWindowRect, SWP_NOACTIVATE};
    place_window_between_updates(hwnd_raw, logical_w, logical_h);
    let h = hwnd(hwnd_raw);
    let scale = f64::from(flashrail_core::launcher::place::window_dpi(hwnd_raw).max(96)) / 96.0;
    let (mut client, mut outer) = (
        windows::Win32::Foundation::RECT::default(),
        windows::Win32::Foundation::RECT::default(),
    );
    // SAFETY: reads and moves our own window between GPUI updates.
    unsafe {
        if GetClientRect(h, &mut client).is_err() || GetWindowRect(h, &mut outer).is_err() {
            return;
        }
        let extra_w = (outer.right - outer.left) - (client.right - client.left);
        let extra_h = (outer.bottom - outer.top) - (client.bottom - client.top);
        let w = (f64::from(logical_w) * scale).round() as i32 + extra_w;
        let height = (f64::from(logical_h) * scale).round() as i32 + extra_h;
        let _ = SetWindowPos(
            h,
            Some(HWND_TOPMOST),
            outer.left,
            outer.top,
            w,
            height,
            SWP_SHOWWINDOW | SWP_NOACTIVATE,
        );
    }
}

/// Shows a screenshot harness's window over everything without taking the foreground.
pub(crate) fn show_window_quietly_between_updates(hwnd_raw: isize) {
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNOACTIVATE;
    // SAFETY: shows our own GPUI window outside any GPUI update.
    let _ = unsafe { ShowWindow(hwnd(hwnd_raw), SW_SHOWNOACTIVATE) };
}

/// Gives the launcher the keyboard and its field the focus, its text selected.
fn refocus(presenter: &Presenter, cx: &mut AsyncApp) -> bool {
    with_view(presenter, cx, |view, window, cx| {
        view.take_keyboard(window, cx)
    });
    let took = flashrail_core::summon::force_foreground(hwnd(presenter.hwnd));
    with_view(presenter, cx, |view, window, cx| {
        view.take_keyboard(window, cx)
    });
    took
}

/// Reports the summon's paint on the first frame drawn with the field (or a card up) focused
/// in an active window, waiting at most [`PAINT_WAIT_FRAMES`] frames, and not
/// at all once the window is hidden.
fn await_paint(
    window: &mut Window,
    view: Entity<LauncherView>,
    brain: Arc<dyn Brain>,
    hwnd: isize,
    left: u32,
) {
    window.on_next_frame(move |window, cx| {
        guard("the summon's paint", || {
            if view.read(cx).keyboard_taken(window, cx) && window.is_window_active() {
                brain.painted();
            } else if left > 0 && is_visible(hwnd) {
                await_paint(window, view, brain, hwnd, left - 1);
            }
        })
    });
}

/// The real effects of each step.
struct Effects<'a> {
    presenter: &'a mut Presenter,
    cx: &'a mut AsyncApp,
}

impl Effects<'_> {
    /// Hides the window, hands the keyboard back when `restore`, and takes
    /// the focus off the field, so its caret stops blinking while nobody sees it.
    fn hide_window(&mut self, restore: bool) {
        // A scale change on a monitor other than the launcher's reaches no window of Flashrail's,
        // so the tray's mark is asked to follow the taskbar's size as the launcher goes away; it
        // compares first and changes nothing when the size and theme are the ones it wears.
        if let Some(core) = self.presenter.core {
            core.platform.follow_taskbar();
        }
        let hwnd = self.presenter.hwnd;
        if hwnd == 0 {
            return;
        }
        // SAFETY: hides a window of this process, outside any update.
        let _ = unsafe { ShowWindow(self::hwnd(hwnd), SW_HIDE) };
        if restore {
            flashrail_core::summon::restore_foreground();
        }
        with_view(self.presenter, self.cx, |view, window, cx| {
            view.put_away(window, cx)
        });
    }
}

impl Ops for Effects<'_> {
    fn focused(&mut self) -> bool {
        let hwnd = self.presenter.hwnd;
        // SAFETY: takes nothing and returns a handle or null.
        hwnd != 0 && unsafe { GetForegroundWindow() }.0 as isize == hwnd
    }

    fn summon(&mut self) {
        // Each part is timed for the summon's line, from the key that asked when one did.
        let pressed_at = self.presenter.pressed_at.take();
        let presenter = &*self.presenter;
        let began = Instant::now();
        presenter.brain.showing();
        let brain_done = Instant::now();
        // The view's summon first: what it says (a restart's notice) decides whether a compact
        // launcher is placed as its bar or open.
        with_view(presenter, self.cx, |view, window, cx| {
            view.summoned(window, cx);
            window.refresh();
        });
        let view_done = Instant::now();
        let area =
            flashrail_core::placement::area_for_window(presenter.hwnd, presenter.brain.summon_on());
        match area {
            Some(area) => place_on(presenter, area, self.cx),
            None => presenter
                .brain
                .placement(Some("Windows did not say where any screen is")),
        }
        let placed = Instant::now();
        // SAFETY: shows a window of this process, outside any update.
        let _ = unsafe { ShowWindow(hwnd(presenter.hwnd), SW_SHOW) };
        let showed = Instant::now();
        let took = flashrail_core::summon::force_foreground(hwnd(presenter.hwnd));
        let fronted = Instant::now();
        presenter.brain.summon_steps(flashrail_core::timing::Steps {
            pressed_at,
            queued: pressed_at.map_or(Duration::ZERO, |at| began.saturating_duration_since(at)),
            brain: brain_done.duration_since(began),
            view: view_done.duration_since(brain_done),
            place: placed.duration_since(view_done),
            show: showed.duration_since(placed),
            foreground: fronted.duration_since(showed),
        });
        presenter.brain.shown(took);
        let brain = presenter.brain.clone();
        let raw = presenter.hwnd;
        with_view(presenter, self.cx, move |view, window, cx| {
            view.take_keyboard(window, cx);
            let entity = cx.entity();
            await_paint(window, entity, brain, raw, PAINT_WAIT_FRAMES);
        });
    }

    fn reapply(&mut self) {
        refocus(self.presenter, self.cx);
    }

    fn dismiss(&mut self) {
        self.presenter.brain.dismissing();
        self.hide_window(true);
    }

    fn hide(&mut self, restore: bool) {
        self.hide_window(restore);
    }

    fn blur_guard(&mut self, stamp: u64, taken: bool) -> bool {
        let raw = self.presenter.hwnd;
        // SAFETY: takes nothing and returns a handle or null.
        let front = unsafe { GetForegroundWindow() };
        let in_front = front.0 as isize == raw;
        let shown = raw != 0 && is_visible(raw) && !in_front;
        // The keyboard gone to one of Flashrail's own windows (its tray menu, the capture
        // overlay) is not the person going elsewhere: the launcher stays as it was, and nothing
        // is counted.
        if !shown || is_own_window(front) {
            return false;
        }
        if taken
            && !flashrail_core::summon::front_keeps_the_keyboard()
            && self.presenter.brain.stays(stamp)
            && flashrail_core::summon::force_foreground(hwnd(raw))
        {
            flashrail_core::say!(
                "a program took the keyboard by itself; the launcher took it back"
            );
            settle_the_keyboard(raw, self.cx);
            return false;
        }
        if self.presenter.brain.blurred(stamp) {
            return true;
        }
        // The guard kept the window: a compact launcher folds to its bar over a window of
        // another program.
        with_view(self.presenter, self.cx, |view, _, cx| view.kept_away(cx));
        false
    }

    fn recreate(&mut self) {
        let made = {
            let presenter = &*self.presenter;
            self.cx.update(|cx| presenter.open(cx))
        };
        self.presenter.recreated = Some(match made {
            Ok(opened) => {
                self.presenter.adopt(opened, self.cx);
                true
            }
            Err(why) => {
                self.presenter.failure = Some(why);
                false
            }
        });
    }

    fn fail(&mut self) {
        let why = self
            .presenter
            .failure
            .take()
            .unwrap_or_else(|| "the window was not made".to_string());
        self.presenter.brain.window_failed(&why);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flashrail_core::preferences::{Appearance, Backdrop, InterfaceFont, Theme};

    /// The backdrop is applied again only when it, its tint or the theme changed: a font, a glass
    /// strength or a chroma strength leaves the material the window has, and a window not made
    /// yet has none to apply to.
    #[test]
    fn a_restyle_applies_the_backdrop_only_when_the_backdrop_changed() {
        let base = Look::of(&Appearance::default());
        let applied = |hwnd: isize, after: Look| {
            let mut times = 0;
            let did = backdrop_restyled(hwnd, &base, &after, &mut |_, _, _, _| {
                times += 1;
                true
            });
            assert_eq!(did.is_some(), times == 1);
            times
        };
        assert_eq!(applied(1, base), 0, "the same look");
        assert_eq!(
            applied(
                1,
                Look {
                    font: InterfaceFont::System,
                    ..base
                }
            ),
            0,
            "a font"
        );
        assert_eq!(
            applied(
                1,
                Look {
                    glass_strength: 0.3,
                    chroma_strength: 0.2,
                    ..base
                }
            ),
            0,
            "a glass or a chroma strength"
        );
        assert_eq!(
            applied(
                1,
                Look {
                    tint_alpha: base.tint_alpha.wrapping_add(10),
                    ..base
                }
            ),
            1,
            "a tint"
        );
        assert_eq!(
            applied(
                1,
                Look {
                    theme: Theme::Oilslick,
                    ..base
                }
            ),
            1,
            "a theme"
        );
        let other = if base.backdrop == Backdrop::Acrylic {
            Backdrop::Blur
        } else {
            Backdrop::Acrylic
        };
        assert_eq!(
            applied(
                1,
                Look {
                    backdrop: other,
                    ..base
                }
            ),
            1,
            "a backdrop"
        );
        assert_eq!(
            applied(
                0,
                Look {
                    backdrop: other,
                    ..base
                }
            ),
            0,
            "no window to apply to"
        );
    }

    /// A second press while an upload runs is refused, and the press after the upload ends,
    /// by an answer or by the job being dropped unrun, is let through.
    #[test]
    fn a_second_upload_is_refused_until_the_first_lets_go() {
        let gate = UploadGate::default();
        let first = gate.take().expect("nothing is running");
        assert!(gate.take().is_none(), "one upload at a time");
        assert!(gate.take().is_none(), "and still one");
        drop(first);
        let again = gate.take();
        assert!(again.is_some(), "the next press goes through");
        assert!(gate.take().is_none());
    }
}

/// The detached editor window: a plain Win32 popup that shows the editor's finished frame, cut
/// to the shape the editor asks for, and turns its messages into the editor's events. Messages
/// that arrive while the editor is running are queued, already translated, and run afterward,
/// so the editor is never entered twice.
mod detached_host {
    use super::*;
    use crate::ui::aux_host::{
        begin_caption_drag, create_editor_window, cut_to, timer_ms, Running, Surface,
    };
    use crate::ui::capture::editor::wake::{Jobs, Waker};
    use crate::ui::capture::markup::detached::{placement_of, DetachedMarkup};
    use crate::ui::capture::markup::win_input::{
        Grab, Held, ImeText, Message, Reply, Win32Input,
    };
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, HDC, PAINTSTRUCT};
    use windows::Win32::UI::Input::Ime::{
        ImmAssociateContextEx, ImmGetCompositionStringW, ImmGetContext, ImmReleaseContext,
        ImmSetCompositionWindow, CFS_POINT, COMPOSITIONFORM, GCS_COMPSTR, GCS_RESULTSTR, HIMC,
        IACE_DEFAULT,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
        VK_CONTROL, VK_MENU, VK_SHIFT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        DefWindowProcW, DestroyWindow, GetWindowRect, KillTimer, PostMessageW, SetTimer,
        GWLP_USERDATA, SWP_NOSIZE, WM_APP, WM_DISPLAYCHANGE, WM_EXITSIZEMOVE, WM_PAINT, WM_TIMER,
        WS_CAPTION, WS_EX_APPWINDOW, WS_EX_DLGMODALFRAME, WS_EX_WINDOWEDGE, WS_THICKFRAME,
    };

    /// The message that wakes the window when a job of the editor has finished.
    const WAKE: u32 = WM_APP + 1;

    /// The timer that runs the editor's clock.
    const CLOCK: usize = 1;

    /// What the window procedure reaches.
    pub struct Host {
        raw: isize,
        editor: RefCell<DetachedMarkup>,
        input: RefCell<Win32Input>,
        deferred: RefCell<VecDeque<EdEvent>>,
        running: Cell<bool>,
        surface: RefCell<Option<Surface>>,
        cursor: Cell<EdCursor>,
        hovered: Cell<bool>,
        revealed: Cell<bool>,
        armed: Cell<bool>,
        waker: Waker,
        send: Sender,
        answered: RefCell<Vec<OverlayOutcome>>,
        gone: AtomicBool,
    }

    impl Host {
        /// The window for `opening`, hidden, with its editor built and handed its first events
        /// by [`Host::send_events`].
        pub fn open(
            opening: Opening,
            settings: Screenshot,
            core: Option<&'static flashrail_core::core::Core>,
            send: Sender,
        ) -> Result<Rc<Host>, String> {
            let placement = placement_of(&opening);
            let raw = create_window(placement.origin, placement.size)?;
            let facts = facts_for(raw, placement.origin, placement.size);
            cursor::prepare(facts.scale);
            let waker = Waker::new(Arc::new(move || {
                guard("the editor window's wake", || {
                    // SAFETY: posts to a window of this process; one that has gone refuses.
                    let _ = unsafe {
                        PostMessageW(Some(hwnd(raw)), WAKE, WPARAM(0), LPARAM(0))
                    };
                })
            }));
            let jobs: Option<Rc<dyn Jobs>> =
                core.map(|core| Rc::new(CoreJobs::new(core, waker.clone(), None)) as Rc<dyn Jobs>);
            let editor = DetachedMarkup::open(opening, facts, jobs, settings);
            let host = Rc::new(Host {
                raw,
                editor: RefCell::new(editor),
                input: RefCell::new(Win32Input::default()),
                deferred: RefCell::new(VecDeque::new()),
                running: Cell::new(false),
                surface: RefCell::new(None),
                cursor: Cell::new(EdCursor::Default),
                hovered: Cell::new(false),
                revealed: Cell::new(false),
                armed: Cell::new(false),
                waker,
                send,
                answered: RefCell::new(Vec::new()),
                gone: AtomicBool::new(false),
            });
            // SAFETY: the window is this thread's; the data is a counted reference to the host
            // that WM_NCDESTROY gives back.
            unsafe {
                SetWindowLongPtrW(
                    hwnd(raw),
                    GWLP_USERDATA,
                    Rc::into_raw(host.clone()) as isize,
                );
            }
            Ok(host)
        }

        pub fn hwnd(&self) -> isize {
            self.raw
        }

        /// The window has been destroyed.
        pub fn is_gone(&self) -> bool {
            self.gone.load(Ordering::SeqCst)
        }

        /// Destroys the window.
        pub fn close(&self) {
            // SAFETY: destroys a window of this thread, if it is still there.
            unsafe {
                if IsWindow(Some(hwnd(self.raw))).as_bool() {
                    let _ = DestroyWindow(hwnd(self.raw));
                }
            }
        }

        /// What the editor answered since the last call, in order.
        pub fn take_answered(&self) -> Vec<OverlayOutcome> {
            std::mem::take(&mut *self.answered.borrow_mut())
        }

        /// The editor, changed by `f`; nothing when it is running.
        pub fn with_overlay<R>(&self, f: impl FnOnce(&mut Overlay) -> R) -> Option<R> {
            let mut editor = self.editor.try_borrow_mut().ok()?;
            Some(f(editor.overlay_mut()))
        }

        /// Runs `events` through the editor, after any that are already waiting.
        pub fn send_events(&self, events: Vec<EdEvent>) {
            self.deferred.borrow_mut().extend(events);
            if self.running.replace(true) {
                return;
            }
            let _running = Running(&self.running);
            loop {
                let batch: Vec<EdEvent> = self.deferred.borrow_mut().drain(..).collect();
                self.step(batch);
                if self.deferred.borrow().is_empty() || self.is_gone() {
                    break;
                }
            }
        }

        /// One pass of the editor over `events`, then what it asked of the window.
        fn step(&self, events: Vec<EdEvent>) {
            let (asks, fresh, outcomes, next) = {
                let Ok(mut editor) = self.editor.try_borrow_mut() else {
                    return;
                };
                let asks = editor.run(events);
                let fresh = match editor.fresh_frame() {
                    Some((pixels, size)) => {
                        self.store(pixels, size);
                        true
                    }
                    None => false,
                };
                let outcomes = editor.take_outcomes();
                (asks, fresh, outcomes, editor.next_change(Instant::now()))
            };
            self.arm(next);
            if !outcomes.is_empty() {
                self.answered.borrow_mut().extend(outcomes);
                nudge(&self.send);
            }
            for ask in asks {
                self.execute(ask);
            }
            if fresh {
                self.blit_now();
            }
        }

        /// Keeps `pixels` as the frame the window shows.
        fn store(&self, pixels: &[u32], size: (u32, u32)) {
            let mut held = self.surface.borrow_mut();
            if held.as_ref().is_none_or(|s| s.size != size) {
                *held = Surface::new(size);
            }
            if let Some(surface) = held.as_ref() {
                surface.write(pixels);
            }
        }

        /// Sets the clock timer for the editor's next change, or stops it when there is none.
        fn arm(&self, next: Option<Instant>) {
            let window = hwnd(self.raw);
            match next {
                Some(at) => {
                    let ms = timer_ms(Instant::now(), at);
                    // SAFETY: sets or replaces one timer of this thread's window.
                    let set = unsafe { SetTimer(Some(window), CLOCK, ms, None) };
                    self.armed.set(set != 0);
                }
                None => {
                    if self.armed.replace(false) {
                        // SAFETY: stops the timer this window set.
                        let _ = unsafe { KillTimer(Some(window), CLOCK) };
                    }
                }
            }
        }

        /// Draws the held frame on the window now, once the window is shown.
        fn blit_now(&self) {
            if !self.revealed.get() {
                return;
            }
            if let Some(surface) = self.surface.borrow().as_ref() {
                surface.blit_now(hwnd(self.raw));
            }
        }

        /// Copies the held frame onto `target`.
        fn blit(&self, target: HDC) {
            if let Some(surface) = self.surface.borrow().as_ref() {
                surface.blit(target);
            }
        }

        /// Does what the editor asked of its window.
        fn execute(&self, ask: HostAsk) {
            let window = hwnd(self.raw);
            // SAFETY: each arm calls the system on this thread's own window.
            unsafe {
                match ask {
                    HostAsk::FirstFrame => {
                        self.revealed.set(true);
                        let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
                        let _ = flashrail_core::summon::force_foreground(window);
                    }
                    HostAsk::ClaimFocus => {
                        if self.revealed.get() {
                            let _ = flashrail_core::summon::force_foreground(window);
                        }
                    }
                    HostAsk::Region(rects) => cut_to(window, &rects),
                    HostAsk::StripFrame => {
                        let style = GetWindowLongPtrW(window, GWL_STYLE);
                        SetWindowLongPtrW(
                            window,
                            GWL_STYLE,
                            style & !((WS_CAPTION.0 | WS_THICKFRAME.0) as isize),
                        );
                        let extended = GetWindowLongPtrW(window, GWL_EXSTYLE);
                        SetWindowLongPtrW(
                            window,
                            GWL_EXSTYLE,
                            extended & !((WS_EX_WINDOWEDGE.0 | WS_EX_DLGMODALFRAME.0) as isize),
                        );
                        let _ = SetWindowPos(
                            window,
                            None,
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE
                                | SWP_NOSIZE
                                | SWP_NOZORDER
                                | SWP_NOACTIVATE
                                | SWP_FRAMECHANGED,
                        );
                    }
                    HostAsk::KeepSize(width, height) => {
                        let _ = SetWindowPos(
                            window,
                            None,
                            0,
                            0,
                            width as i32,
                            height as i32,
                            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                    HostAsk::MoveTo(x, y) => {
                        let _ = SetWindowPos(
                            window,
                            None,
                            x,
                            y,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                    HostAsk::SkipTaskbar(skip) => {
                        let extended = GetWindowLongPtrW(window, GWL_EXSTYLE);
                        let app = WS_EX_APPWINDOW.0 as isize;
                        let tool = WS_EX_TOOLWINDOW.0 as isize;
                        let next = if skip {
                            (extended & !app) | tool
                        } else {
                            (extended & !tool) | app
                        };
                        SetWindowLongPtrW(window, GWL_EXSTYLE, next);
                    }
                    HostAsk::DragWindow => begin_caption_drag(self.raw),
                    HostAsk::Hide(hidden) => {
                        let _ = ShowWindow(
                            window,
                            if hidden { SW_HIDE } else { SW_SHOWNOACTIVATE },
                        );
                    }
                    HostAsk::Cursor(wanted) => {
                        self.cursor.set(wanted);
                        if self.hovered.get() {
                            show_cursor(wanted);
                        }
                    }
                    HostAsk::ImeArea((x, y, _, height)) => {
                        let context = ImmGetContext(window);
                        if !context.0.is_null() {
                            let form = COMPOSITIONFORM {
                                dwStyle: CFS_POINT,
                                ptCurrentPos: POINT { x, y: y + height },
                                rcArea: RECT::default(),
                            };
                            let _ = ImmSetCompositionWindow(context, &form);
                            let _ = ImmReleaseContext(window, context);
                        }
                    }
                    HostAsk::ImeAllowed(on) => {
                        let _ = if on {
                            ImmAssociateContextEx(window, HIMC(std::ptr::null_mut()), IACE_DEFAULT)
                        } else {
                            ImmAssociateContextEx(window, HIMC(std::ptr::null_mut()), 0)
                        };
                    }
                    HostAsk::Redraw => {}
                }
            }
        }
    }

    /// The facts of a window at `origin` with `size`: the screen under its centre, and the
    /// scale of every screen.
    pub(super) fn facts_for(raw: isize, origin: (i32, i32), size: (u32, u32)) -> HostFacts {
        let mut facts = screens_of(origin.0, origin.1, size.0 as i32, size.1 as i32).facts;
        let centre = (
            origin.0 + (size.0 / 2) as i32,
            origin.1 + (size.1 / 2) as i32,
        );
        let holds = |r: &(i32, i32, i32, i32)| {
            centre.0 >= r.0 && centre.0 < r.0 + r.2 && centre.1 >= r.1 && centre.1 < r.1 + r.3
        };
        if let Some((rect, scale)) = facts.screen_scales.iter().find(|(r, _)| holds(r)).copied() {
            facts.monitor_rect = rect;
            facts.scale = f64::from(scale);
        }
        if let Some(monitor) = flashrail_core::windowing::monitors()
            .iter()
            .find(|m| holds(&(m.full.x, m.full.y, m.full.width, m.full.height)))
        {
            facts.work_rect = (
                monitor.work.x,
                monitor.work.y,
                monitor.work.width,
                monitor.work.height,
            );
        }
        facts.hwnd = raw;
        facts
    }

    /// Makes the hidden popup at `origin` with `size`, with no frame, no corner rounding, no
    /// border and no fade, and returns its handle.
    pub(super) fn create_window(origin: (i32, i32), size: (u32, u32)) -> Result<isize, String> {
        create_editor_window(origin, size, Some(procedure))
    }

    /// The modifier keys as the system has them for the message being handled.
    fn held_now() -> Held {
        let down = |key: i32| {
            // SAFETY: a read of the key state of this thread's message being handled.
            let state = unsafe { GetKeyState(key) };
            state < 0
        };
        Held {
            shift: down(i32::from(VK_SHIFT.0)),
            control: down(i32::from(VK_CONTROL.0)),
            alt: down(i32::from(VK_MENU.0)),
        }
    }

    /// The text an input method holds for `window`.
    fn ime_text(window: HWND, what: ImeText) -> Option<String> {
        // SAFETY: reads the input method's string into a buffer of the size it reported, and
        // gives the context back.
        unsafe {
            let context = ImmGetContext(window);
            if context.0.is_null() {
                return None;
            }
            let part = match what {
                ImeText::Result => GCS_RESULTSTR,
                ImeText::Composition => GCS_COMPSTR,
            };
            let bytes = ImmGetCompositionStringW(context, part, None, 0);
            let mut text = String::new();
            if bytes > 0 {
                let mut units = vec![0u16; bytes as usize / 2];
                let read = ImmGetCompositionStringW(
                    context,
                    part,
                    Some(units.as_mut_ptr().cast()),
                    bytes as u32,
                );
                if read > 0 {
                    text = String::from_utf16_lossy(&units);
                }
            }
            let _ = ImmReleaseContext(window, context);
            Some(text)
        }
    }

    unsafe extern "system" fn procedure(
        window: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        guard("the detached editor window", || {
            // SAFETY: the data is zero or the counted reference `Host::open` set, which only
            // WM_NCDESTROY below gives back, after its last use.
            let data = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) };
            if data == 0 {
                // SAFETY: the arguments are the ones Windows handed in, unchanged.
                return unsafe { DefWindowProcW(window, message, wparam, lparam) };
            }
            if message == WM_NCDESTROY {
                // SAFETY: the data is cleared first, so nothing reaches the host through the
                // window again; the reference it held is given back.
                let host = unsafe {
                    SetWindowLongPtrW(window, GWLP_USERDATA, 0);
                    Rc::from_raw(data as *const Host)
                };
                host.gone.store(true, Ordering::SeqCst);
                drop(host);
                // SAFETY: the arguments are the ones Windows handed in, unchanged.
                return unsafe { DefWindowProcW(window, message, wparam, lparam) };
            }
            // SAFETY: bump reference count for the duration of this message so a destroy inside
            // `route` cannot free `host` while it is still borrowed.
            let ptr = data as *const Host;
            let host = unsafe {
                Rc::increment_strong_count(ptr);
                Rc::from_raw(ptr)
            };
            route(&host, window, message, wparam, lparam)
        })
    }

    /// Answers one message for `host`.
    fn route(host: &Host, window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        match message {
            WAKE => {
                host.waker.begin_drain();
                host.send_events(Vec::new());
                return LRESULT(0);
            }
            WM_TIMER if wparam.0 == CLOCK => {
                // SAFETY: stops the timer that fired; the editor sets the next.
                let _ = unsafe { KillTimer(Some(window), CLOCK) };
                host.armed.set(false);
                host.send_events(Vec::new());
                return LRESULT(0);
            }
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                // SAFETY: paints this window from the held frame between BeginPaint and
                // EndPaint.
                unsafe {
                    let target = BeginPaint(window, &mut paint);
                    if host.revealed.get() {
                        host.blit(target);
                    }
                    let _ = EndPaint(window, &paint);
                }
                return LRESULT(0);
            }
            WM_SETCURSOR if (lparam.0 & 0xFFFF) as u32 == HTCLIENT => {
                show_cursor(host.cursor.get());
                return LRESULT(1);
            }
            WM_DPICHANGED => {
                let dpi = (wparam.0 & 0xFFFF) as f64;
                host.send_events(vec![EdEvent::ScaleChanged(dpi / 96.0)]);
                return LRESULT(0);
            }
            WM_EXITSIZEMOVE | WM_DISPLAYCHANGE => {
                let mut at = RECT::default();
                // SAFETY: reads this window's rectangle into a local.
                if unsafe { GetWindowRect(window, &mut at) }.is_ok() {
                    let facts = facts_for(
                        host.raw,
                        (at.left, at.top),
                        ((at.right - at.left).max(1) as u32, (at.bottom - at.top).max(1) as u32),
                    );
                    host.with_overlay(|overlay| overlay.set_host_facts(facts));
                }
                host.send_events(Vec::new());
            }
            _ => {}
        }
        let read = {
            let Ok(mut input) = host.input.try_borrow_mut() else {
                // SAFETY: the arguments are the ones Windows handed in, unchanged.
                return unsafe { DefWindowProcW(window, message, wparam, lparam) };
            };
            input.read(
                Message {
                    id: message,
                    wparam: wparam.0,
                    lparam: lparam.0,
                },
                held_now(),
                &mut |what| ime_text(window, what),
            )
        };
        match message {
            crate::ui::capture::markup::win_input::WM_MOUSEMOVE => host.hovered.set(true),
            WM_MOUSELEAVE => host.hovered.set(false),
            _ => {}
        }
        // SAFETY: capture and tracking calls on this thread's own window.
        unsafe {
            match read.grab {
                Grab::Take => {
                    SetCapture(window);
                }
                Grab::Release => {
                    let _ = ReleaseCapture();
                }
                Grab::Keep => {}
            }
            if read.track_leave {
                let mut track = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: window,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut track);
            }
        }
        if !read.events.is_empty() {
            host.send_events(read.events);
        }
        match read.reply {
            Reply::Return(value) => LRESULT(value),
            // SAFETY: the arguments are the ones Windows handed in, unchanged.
            Reply::Default => unsafe { DefWindowProcW(window, message, wparam, lparam) },
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::ui::capture::editor::{ChosenRegion, EditorPlacement};
        use std::sync::atomic::AtomicU32;
        use windows::core::{w, PCWSTR};
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
            MOUSEINPUT,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DispatchMessageW, PeekMessageW, RegisterClassW, SetCursorPos,
            TranslateMessage, WindowFromPoint, MSG, PM_REMOVE, WINDOW_EX_STYLE, WM_LBUTTONDOWN,
            WNDCLASSW,
        };

        #[test]
        fn the_clock_waits_at_least_a_millisecond_and_at_most_a_minute() {
            let now = Instant::now();
            assert_eq!(timer_ms(now, now), 1);
            assert_eq!(timer_ms(now, now + Duration::from_millis(40)), 40);
            assert_eq!(timer_ms(now, now + Duration::from_secs(3600)), 60_000);
            assert_eq!(timer_ms(now + Duration::from_secs(1), now), 1, "a time past is now");
        }

        static BEHIND_PRESSES: AtomicU32 = AtomicU32::new(0);

        unsafe extern "system" fn behind(
            window: HWND,
            message: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            guard("the probe window behind the editor", || {
                if message == WM_LBUTTONDOWN {
                    BEHIND_PRESSES.fetch_add(1, Ordering::SeqCst);
                }
                // SAFETY: the arguments are the ones Windows handed in, unchanged.
                unsafe { DefWindowProcW(window, message, wparam, lparam) }
            })
        }

        fn pump(window: Duration) {
            let until = Instant::now() + window;
            while Instant::now() < until {
                let mut message = MSG::default();
                // SAFETY: the ordinary message loop of this thread.
                unsafe {
                    while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&message);
                        DispatchMessageW(&message);
                    }
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        #[test]
        #[ignore = "needs an unlocked desktop and takes the pointer; run with --ignored"]
        fn a_click_in_a_cut_away_gap_lands_on_the_window_behind() {
            // SAFETY: a probe window of this thread behind the editor, a pointer move and one
            // click; both windows are destroyed before the test ends.
            unsafe {
                let instance = GetModuleHandleW(None).expect("the module");
                let class = w!("FlashrailEditorProbeBehind");
                RegisterClassW(&WNDCLASSW {
                    lpfnWndProc: Some(behind),
                    hInstance: instance.into(),
                    lpszClassName: class,
                    ..Default::default()
                });
                let back = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    class,
                    PCWSTR::null(),
                    WS_POPUP | windows::Win32::UI::WindowsAndMessaging::WS_VISIBLE,
                    40,
                    30,
                    1300,
                    1000,
                    None,
                    None,
                    Some(instance.into()),
                    None,
                )
                .expect("the window behind");
                let picture = image::RgbaImage::from_pixel(400, 300, image::Rgba([200, 120, 40, 255]));
                let opening = Opening::Region(Box::new(ChosenRegion {
                    picture,
                    placement: EditorPlacement {
                        pos: (100, 80),
                        size: (900, 700),
                        picture_at: (250, 200),
                        scale: 1.0,
                    },
                }));
                let (send, _receive) = crate::shell::queue();
                let host = Host::open(opening, Screenshot::default(), None, send).expect("the editor window");
                host.send_events(Vec::new());
                pump(Duration::from_millis(200));
                let gap = POINT { x: 100 + 4, y: 80 + 4 };
                let drawn = POINT { x: 100 + 450, y: 80 + 350 };
                let at_gap = WindowFromPoint(gap);
                let at_drawn = WindowFromPoint(drawn);
                BEHIND_PRESSES.store(0, Ordering::SeqCst);
                let _ = SetCursorPos(gap.x, gap.y);
                pump(Duration::from_millis(100));
                let press = |flag| INPUT {
                    r#type: INPUT_MOUSE,
                    Anonymous: INPUT_0 {
                        mi: MOUSEINPUT {
                            dwFlags: flag,
                            ..Default::default()
                        },
                    },
                };
                SendInput(
                    &[press(MOUSEEVENTF_LEFTDOWN), press(MOUSEEVENTF_LEFTUP)],
                    std::mem::size_of::<INPUT>() as i32,
                );
                pump(Duration::from_millis(400));
                let presses = BEHIND_PRESSES.load(Ordering::SeqCst);
                let editor_at = hwnd(host.hwnd());
                host.close();
                let _ = DestroyWindow(back);
                assert_eq!(at_drawn, editor_at, "a drawn point is the editor's");
                assert_eq!(at_gap, back, "a gap is the window behind");
                assert!(presses >= 1, "the click went through the gap");
            }
        }
    }
}
