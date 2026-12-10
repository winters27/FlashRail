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
    DesktopGeometry, DisplayMap, MonitorGeometry, MonitorRect,
};
use flashrail_core::file_name::NameFacts;
use flashrail_core::launcher::place;
use flashrail_core::preferences::{AfterCapture3, RecordFormat, Screenshot};
use flashrail_core::presenter::{Dismiss, LauncherSize, Look, Summon};
use flashrail_core::read::{ReadAnswer, ReadKind};
use flashrail_core::scroll::{ScrollEnd, ScrollEvent, ScrollGate, ScrollJob};
use flashrail_core::threads::Writes;
use flashrail_core::workers::{AnswerGuard, WorkerKind};
use gpui_kit::{
    point, px, size, AnyWindowHandle, App, AppContext, AsyncApp, Bounds, Entity, Subscription, Task,
    TitlebarOptions, Window, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::core::BOOL;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_CLOAK, DWMWA_COLOR_NONE,
    DWMWA_TRANSITIONS_FORCEDISABLED, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
    DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{MonitorFromRect, MONITOR_DEFAULTTONEAREST};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetForegroundWindow, GetWindowLongPtrW, GetWindowThreadProcessId, IsIconic,
    IsWindow, SetCursor, SetLayeredWindowAttributes, SetWindowDisplayAffinity, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, GWL_EXSTYLE, GWL_STYLE, HTCLIENT, HWND_TOPMOST, LWA_ALPHA,
    SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE,
    SW_RESTORE, SW_SHOW, SW_SHOWNOACTIVATE, WDA_EXCLUDEFROMCAPTURE, WM_CHAR, WM_DPICHANGED,
    WM_KEYDOWN, WM_MOUSEMOVE, WM_NCDESTROY, WM_SETCURSOR, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::shell::{is_visible, Command, NativeShell, Receiver, Sender};
use crate::ui::ask::{
    brain::CoreAskBrain, events::AskEvents, open_ask_window, OpenedAsk, ASK_LEAST, ASK_SIZE,
};
use crate::ui::brain::Brain;
use crate::ui::capture::editor::cursor::{self, EdCursor};
use crate::ui::capture::editor::event::EdEvent;
use crate::ui::capture::editor::host::{HostAsk, HostFacts};
use crate::ui::capture::editor::wake::CoreJobs;
use crate::ui::capture::editor::{
    chosen_for, compose_overlay_groups, tall_for, Overlay, OverlayOutcome,
};
use crate::ui::capture::markup::{open_markup_window, OpenedMarkup, MARKUP_SIZE};
use crate::ui::capture::outcome::{
    self as cap, chooser_capture, chooser_region, chooser_session, color_pick_answered, covers_of,
    name_facts, Args, ChooserFacts, ChooserSession, ColorAnswer, Opening, Outcome,
    PendingChosen, Seat, Toasts,
};
use crate::ui::capture::overlay::{OverlayEvent, OverlayView, Wake, CAPTURE_WINDOW_TITLE};
use crate::ui::capture::pin::{open_pin_window, OpenedPin};
use crate::ui::capture::record_hud::{
    open_record_window, OpenedRecord, RECORD_COUNTDOWN_SIZE, RECORD_HUD_SIZE,
};
use crate::ui::confetti::{open_confetti_window, OpenedConfetti};
use crate::ui::driver::{Driver, Input, Ops};
use crate::ui::fold;
use crate::ui::guard::guard;
use crate::ui::launcher::LauncherView;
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
    /// Native 13-tool Markup annotation studio (`Window::Markup`).
    markup: Option<OpenedMarkup>,
    /// Frameless always-on-top pinned screenshot window (`Window::Pin`).
    pin: Option<OpenedPin>,
    /// Native Recording Countdown / floating REC HUD (`Window::Record`).
    record: Option<OpenedRecord>,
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
            quitting: None,
            recreated: None,
            failure: None,
            restart: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            folding: fold::at_rest(),
            pressed_at: None,
            settings: None,
            ask: None,
            confetti: None,
            capture: None,
            color_pick: None,
            color_pick_wanted: false,
            color_pick_refused: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            pending_chosen: Rc::new(RefCell::new(None)),
            session: Outcome::default(),
            closed: 0,
            last_desktop: None,
            jobs: HostJobs::default(),
            markup: None,
            pin: None,
            record: None,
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
                    // Wait up to a bounded limit for any final Settings save on Quit
                    // before shutting down GPUI (m6).
                    close_settings_and_flush(&mut presenter, cx).await;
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
            | Command::CloseCapture(_)
            | Command::CaptureClosed { .. }
            | Command::OpenMarkup
            | Command::CloseMarkup(_)
            | Command::MarkupClosed { .. }
            | Command::OpenPin
            | Command::ResizePin { .. }
            | Command::SetPinOpacity { .. }
            | Command::ClosePin(_)
            | Command::PinClosed { .. }
            | Command::OpenRecord
            | Command::LayoutRecord { .. }
            | Command::CloseRecord(_)
            | Command::RecordClosed { .. }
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
        Command::Summon(request) => {
            if let Some(tray) = &presenter.tray {
                tray.close();
            }
            let input = match request {
                Summon::Toggle { .. } => Input::Toggle,
                _ => Input::Show,
            };
            // The key's time goes with the summon it asks for, so the summon's line counts from it.
            presenter.pressed_at = match &request {
                Summon::Toggle { pressed_at } | Summon::Show { pressed_at } => Some(*pressed_at),
                _ => None,
            };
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
        Command::Blur { stamp } => feed(driver, presenter, Input::Deactivate { stamp }, cx),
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
        Command::TrayMenu(at) => match &presenter.tray {
            Some(tray) => tray.show(at),
            None => flashrail_core::say!("the tray menu has no window to open from"),
        },
        Command::Job(job) => job(),
        Command::Trim(level) => {
            with_view(presenter, cx, |view, window, cx| {
                view.trim(level, window, cx)
            });
        }
        Command::PressureOver => {
            with_view(presenter, cx, |view, _, _| view.pressure_over());
        }
        Command::Fold(open) => {
            if presenter.size.compact.is_some() {
                let reduced = presenter.brain.system_settings().reduce_motion;
                fold::toward(
                    &presenter.folding,
                    presenter.hwnd,
                    presenter.window,
                    presenter.size,
                    open,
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
        Command::CloseCapture(done) => {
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
            close_markup(presenter, cx);
            let _ = done.try_send(());
        }
        Command::MarkupClosed { hwnd: closed_hwnd } => {
            if presenter
                .markup
                .as_ref()
                .is_some_and(|m| m.hwnd == closed_hwnd)
            {
                presenter.markup = None;
                presenter.shell.clear_markup(closed_hwnd);
            }
        }
        Command::OpenPin => {
            open_or_refresh_pin(presenter, cx);
        }
        Command::ResizePin { width, height } => {
            if let Some(pin) = presenter.pin.as_ref() {
                if pin.hwnd != 0 {
                    let area = flashrail_core::placement::own_area(pin.hwnd).or_else(|| {
                        flashrail_core::placement::area_for(
                            flashrail_core::preferences::SummonOn::Primary,
                        )
                    });
                    let (max_w, max_h) = area
                        .map(|a| ((a.width() - 48).max(240), (a.height() - 48).max(160)))
                        .unwrap_or((1600, 1000));
                    // SAFETY: resizes our own pin window between GPUI updates.
                    unsafe {
                        let _ = SetWindowPos(
                            hwnd(pin.hwnd),
                            None,
                            0,
                            0,
                            width.clamp(120, max_w),
                            height.clamp(90, max_h),
                            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                }
            }
        }
        Command::SetPinOpacity { alpha } => {
            if let Some(pin) = presenter.pin.as_ref() {
                if pin.hwnd != 0 {
                    apply_layered_opacity(pin.hwnd, alpha);
                }
            }
        }
        Command::ClosePin(done) => {
            close_pin(presenter, cx);
            let _ = done.try_send(());
        }
        Command::PinClosed { hwnd: closed_hwnd } => {
            if presenter
                .pin
                .as_ref()
                .is_some_and(|p| p.hwnd == closed_hwnd)
            {
                presenter.pin = None;
                presenter.shell.clear_pin(closed_hwnd);
            }
        }
        Command::OpenRecord => {
            open_or_refresh_record(presenter, cx);
        }
        Command::LayoutRecord { is_countdown } => {
            if let Some(rec) = presenter.record.as_ref() {
                if rec.hwnd != 0 {
                    place_record_window(rec.hwnd, is_countdown);
                }
            }
        }
        Command::CloseRecord(done) => {
            close_record(presenter, cx);
            let _ = done.try_send(());
        }
        Command::RecordClosed { hwnd: closed_hwnd } => {
            if presenter
                .record
                .as_ref()
                .is_some_and(|r| r.hwnd == closed_hwnd)
            {
                presenter.record = None;
                presenter.shell.clear_record(closed_hwnd);
            }
        }
        Command::Quit { restart } => {
            if let Some(core) = presenter.core {
                core.recording.shutdown();
            }
            close_record(presenter, cx);
            close_pin(presenter, cx);
            close_markup(presenter, cx);
            end_scroll(presenter);
            close_color_pick(presenter, cx);
            close_capture(presenter, cx);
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

fn hwnd(raw: isize) -> HWND {
    HWND(raw as *mut core::ffi::c_void)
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
    let bar =
        compact && with_view(presenter, cx, |view, _, cx| view.placed_as_bar(cx)).unwrap_or(false);
    let window = presenter.window;
    let mut scale = || window.and_then(|w| w.update(cx, |_, window, _| window.scale_factor()).ok());
    let shown = bar.then_some(flashrail_core::launcher::fold::BAR);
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

/// The look, applied to the window and the view; the window's backdrop only if it changed from
/// `before`.
fn restyle(presenter: &mut Presenter, before: &Look, cx: &mut AsyncApp) {
    let look = presenter.look;
    if let Some(shown) = backdrop_restyled(
        presenter.hwnd,
        before,
        &look,
        &mut flashrail_core::summon::apply_backdrop,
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
    if let Some(mk) = presenter.markup.as_ref() {
        let view = mk.view.clone();
        let _ = mk.window.update(cx, |_, _, cx| {
            view.update(cx, |v, cx| v.set_look(look, cx));
        });
    }
    if let Some(pin) = presenter.pin.as_ref() {
        let view = pin.view.clone();
        let _ = pin.window.update(cx, |_, _, cx| {
            view.update(cx, |v, cx| v.set_look(look, cx));
        });
    }
    if let Some(rec) = presenter.record.as_ref() {
        let view = rec.view.clone();
        let _ = rec.window.update(cx, |_, _, cx| {
            view.update(cx, |v, cx| v.set_look(look, cx));
        });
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
                    flashrail_core::commands::settings::SETTINGS_SIZE,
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
    if let Some(m) = presenter.markup.as_ref() {
        let alive = m.hwnd != 0 && unsafe { IsWindow(Some(hwnd(m.hwnd))) }.as_bool();
        if !alive {
            let dead = m.hwnd;
            presenter.markup = None;
            presenter.shell.clear_markup(dead);
            if let Some(core) = presenter.core {
                flashrail_core::commands::system::forget_marking(core);
            }
        }
    }
    if let Some(p) = presenter.pin.as_ref() {
        let alive = p.hwnd != 0 && unsafe { IsWindow(Some(hwnd(p.hwnd))) }.as_bool();
        if !alive {
            let dead = p.hwnd;
            presenter.pin = None;
            presenter.shell.clear_pin(dead);
            if let Some(core) = presenter.core {
                flashrail_core::commands::system::forget_pin(core);
            }
        }
    }
    if let Some(r) = presenter.record.as_ref() {
        let alive = r.hwnd != 0 && unsafe { IsWindow(Some(hwnd(r.hwnd))) }.as_bool();
        if !alive {
            let dead = r.hwnd;
            presenter.record = None;
            presenter.shell.clear_record(dead);
            if let Some(core) = presenter.core {
                core.recording.discard();
            }
        }
    }
}

fn apply_topmost_borderless(raw_hwnd: isize, x: i32, y: i32, w: i32, h: i32, activate: bool) {
    let h_win = hwnd(raw_hwnd);
    // SAFETY: applies borderless topmost styles and positions our own window outside GPUI updates.
    unsafe {
        let current = GetWindowLongPtrW(h_win, GWL_EXSTYLE);
        let bits = (WS_EX_TOPMOST.0 | WS_EX_TOOLWINDOW.0) as isize;
        let _ = SetWindowLongPtrW(h_win, GWL_EXSTYLE, current | bits);
        let no_fade = BOOL(1);
        let _ = DwmSetWindowAttribute(
            h_win,
            DWMWA_TRANSITIONS_FORCEDISABLED,
            &no_fade as *const _ as *const core::ffi::c_void,
            std::mem::size_of_val(&no_fade) as u32,
        );
        let flags = if activate {
            SWP_SHOWWINDOW | SWP_FRAMECHANGED
        } else {
            SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_FRAMECHANGED
        };
        let _ = SetWindowPos(h_win, Some(HWND_TOPMOST), x, y, w, h, flags);
        let _ = ShowWindow(h_win, if activate { SW_SHOW } else { SW_SHOWNOACTIVATE });
    }
}

/// Applies real OS-level layered window opacity (`WS_EX_LAYERED` + `LWA_ALPHA`).
fn apply_layered_opacity(raw_hwnd: isize, alpha: u8) {
    let h_win = hwnd(raw_hwnd);
    // SAFETY: updates extended style & alpha on our own Pin window between GPUI updates.
    unsafe {
        let current = GetWindowLongPtrW(h_win, GWL_EXSTYLE);
        let layered = WS_EX_LAYERED.0 as isize;
        if (current & layered) == 0 {
            let _ = SetWindowLongPtrW(h_win, GWL_EXSTYLE, current | layered);
        }
        let _ = SetLayeredWindowAttributes(h_win, COLORREF(0), alpha, LWA_ALPHA);
    }
}

/// Applies clean Windows 11 DWM rounded corners (used for the Recording HUD and shot harness).
pub(crate) fn apply_rounded_corners_between_updates(raw_hwnd: isize) {
    let h_win = hwnd(raw_hwnd);
    let rounded = DWMWCP_ROUND;
    // SAFETY: sets corner preference on our own window outside any GPUI update.
    unsafe {
        let _ = DwmSetWindowAttribute(
            h_win,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &rounded as *const _ as *const core::ffi::c_void,
            std::mem::size_of_val(&rounded) as u32,
        );
    }
}

/// Excludes our Recording HUD from screen-capture APIs (`gdigrab` / DXGI) so it
/// never appears inside the user's recorded MP4/MKV/GIF.
fn exclude_window_from_capture(raw_hwnd: isize) {
    let h_win = hwnd(raw_hwnd);
    // SAFETY: sets display affinity on our own Recording HUD window between GPUI updates.
    unsafe {
        let _ = SetWindowDisplayAffinity(h_win, WDA_EXCLUDEFROMCAPTURE);
    }
}

fn place_record_window(raw_hwnd: isize, is_countdown: bool) {
    let logical = if is_countdown {
        RECORD_COUNTDOWN_SIZE
    } else {
        RECORD_HUD_SIZE
    };
    let area = flashrail_core::placement::area_for(flashrail_core::preferences::SummonOn::Primary);
    let scale = area.map(monitor_dpi_scale).unwrap_or(1.0);
    let pw = (logical.0 * scale).round() as i32;
    let ph = (logical.1 * scale).round() as i32;
    let (x, y) = match area {
        Some(a) if is_countdown => flashrail_core::placement::centred_in(a, pw, ph),
        Some(a) => (a.left + (a.width() - pw) / 2, a.bottom - ph - 32),
        None => (200, 120),
    };
    apply_topmost_borderless(raw_hwnd, x, y, pw, ph, is_countdown);
    apply_rounded_corners_between_updates(raw_hwnd);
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
    let mut raw_hwnd: isize = 0;
    let handle = cx
        .open_window(options, move |window, cx| {
            if let Ok(wh) = HasWindowHandle::window_handle(window) {
                if let RawWindowHandle::Win32(win32) = wh.as_raw() {
                    raw_hwnd = win32.hwnd.get();
                }
            }
            let wake = Wake::new();
            let mut facts = facts;
            facts.hwnd = raw_hwnd;
            let overlay = build(facts, &wake);
            let view = cx.new(|cx| OverlayView::new(overlay, wake, cx));
            let closing = view.downgrade();
            window.on_window_should_close(cx, move |window, cx| {
                guard("capture close", || {
                    if let Some(v) = closing.upgrade() {
                        v.update(cx, |view, cx| view.close(window, cx));
                    }
                    if let Some(cb) = &on_close {
                        cb(raw_hwnd);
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
        hwnd: raw_hwnd,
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

/// Hides the window `raw` from the compositor while it is still drawn, or shows it again.
fn cloak(raw: isize, on: bool) {
    let flag = BOOL(i32::from(on));
    // SAFETY: sets one attribute on our own window, between GPUI updates.
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd(raw),
            DWMWA_CLOAK,
            &flag as *const _ as *const core::ffi::c_void,
            std::mem::size_of_val(&flag) as u32,
        );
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
    let picking = std::mem::take(&mut presenter.color_pick_wanted) && presenter.capture.is_some();
    if !picking {
        // Always reopen cleanly with the latest frozen desktop snapshot.
        close_capture(presenter, cx);
    }
    let Some((left, top, width, height, bgra)) = system::frozen_raw_snapshot(core) else {
        system::cancel_overlay(core);
        return;
    };
    if width <= 0 || height <= 0 {
        system::cancel_overlay(core);
        return;
    }
    let Some(shot) = picture_of(width, height, bgra) else {
        system::cancel_overlay(core);
        return;
    };
    // The tray menu or any popup of Flashrail's is gone before the screen is looked at.
    if let Some(tray) = &presenter.tray {
        tray.close();
    }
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
    let mut settings = shot_of(core);
    if let Some(session) = session {
        settings.capture = chooser_capture(session, &settings.capture);
    }
    let windows = flashrail_core::privacy::allow(&core.privacy)
        .map(|allowed| flashrail_core::windows_list::on_screen_windows(&allowed))
        .unwrap_or_default();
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
                    _ => Overlay::new(facts, jobs, desktop, shot, None, settings),
                };
                overlay.set_display_map(map);
                overlay.set_windows(session_windows);
                match session {
                    Some(ChooserSession::Reading(kind)) => overlay.open_reading(kind),
                    Some(ChooserSession::Scroll) => overlay.open_scroll(),
                    _ => {}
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
    editor_view(presenter, cx, |view, cx| {
        view.overlay_mut().screen_color_cancelled();
        view.send(EdEvent::Redraw, cx);
    });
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
    /// The last pictures captured, newest first, while the setting keeps them.
    recent: VecDeque<image::RgbaImage>,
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
#[derive(Clone, Copy, PartialEq, Eq)]
enum CopyThen {
    CloseEditor,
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

/// Says a thing to the person where Flashrail has no window for it yet.
fn said(text: &str) {
    flashrail_core::say!("capture: {text}");
}

/// The copy notice's place: Flashrail has no passive toast window yet, so there is none.
struct HostToasts;

impl Toasts for HostToasts {
    fn placed(
        &self,
        _image: &image::RgbaImage,
        _spot_for: &dyn Fn((u32, u32)) -> Option<(i32, i32)>,
    ) -> Option<(i32, i32)> {
        None
    }
}

/// The capture host's pass, after every command: what the windows asked, what they answered,
/// and what the jobs finished.
fn serve(presenter: &mut Presenter, cx: &mut AsyncApp) {
    if presenter.capture.is_none()
        && presenter.color_pick.is_none()
        && !presenter.color_pick_wanted
        && !presenter.jobs.busy()
    {
        return;
    }
    if presenter
        .color_pick_refused
        .swap(false, std::sync::atomic::Ordering::SeqCst)
    {
        refuse_color_pick(presenter, cx);
    }
    serve_color_pick(presenter, cx);
    serve_capture(presenter, cx);
    poll_jobs(presenter, cx);
}

impl HostJobs {
    fn busy(&self) -> bool {
        self.read.is_some()
            || self.scroll.is_some()
            || self.save_as.is_some()
            || !self.saves.is_empty()
            || !self.copies.is_empty()
            || !self.burns.is_empty()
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
        cx.background_executor()
            .spawn(async move {
                std::thread::sleep(wait);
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
        editor_view(presenter, cx, |view, cx| {
            match answer {
                ColorAnswer::Picked(color) => view.overlay_mut().take_screen_color(color),
                ColorAnswer::Cancelled => view.overlay_mut().screen_color_cancelled(),
            }
            view.send(EdEvent::Redraw, cx);
        });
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
    let commands = {
        let Some(view) = presenter.capture.as_ref().map(|c| c.view.clone()) else {
            return;
        };
        let session = &mut presenter.session;
        let Some(commands) = presenter.capture.as_ref().and_then(|c| {
            c.window
                .update(cx, |_, _, cx| {
                    view.update(cx, |view, _| {
                        session.answered(view.overlay_mut() as &mut dyn Seat, &HostToasts, out, args)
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
                    said(&why);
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
                editor_view(presenter, cx, |view, _| view.overlay_mut().set_copying());
            }
            cap::Command::CopyThenClose { image, .. } => {
                keep_recent(presenter, core, &image);
                copy(presenter, core, image, CopyThen::CloseEditor, cx)
            }
            cap::Command::CopyKeepOpen { image, .. } => {
                keep_recent(presenter, core, &image);
                copy(presenter, core, image, CopyThen::Nothing, cx)
            }
            cap::Command::Pin(payload, _) => pin(presenter, core, payload, cx),
            cap::Command::Record(pick) => record(presenter, core, pick),
        }
    }
}

/// Parks a picked region for the detached editor window, which takes it from here.
fn park(presenter: &mut Presenter, pending: PendingChosen) {
    let mut slot = presenter.pending_chosen.borrow_mut();
    if slot.is_some() {
        said("a picked region is still waiting for its editor window");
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
    let taken = editor_view(presenter, cx, |view, _| view.overlay_mut().take_patch()).flatten();
    let Some((base, next)) = taken else {
        return;
    };
    let slot = presenter.jobs.patch.clone();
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
            if let Err(why) =
                flashrail_core::commands::settings::patch_editor_preferences(core, job.0, job.1)
                    .await
            {
                said(&format!("the editor's settings were not saved: {why}"));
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
    core.run(async move {
        if let Err(why) = system::put_overlay_for(core, OverlayFor::ColorPick).await {
            said(&why);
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
    editor_view(presenter, cx, |view, cx| {
        view.overlay_mut().set_hidden(true);
        view.send(EdEvent::Redraw, cx);
    });
    presenter.jobs.save_as = Some(SaveAsPending {
        picture,
        stage: SaveAsStage::Asking(asking),
    });
}

/// Keeps `picture` among the recent pictures, newest ten, when the setting says so.
fn keep_recent(
    presenter: &mut Presenter,
    core: &'static flashrail_core::core::Core,
    picture: &image::RgbaImage,
) {
    let recent = &mut presenter.jobs.recent;
    if !shot_of(core).capture.keep_recent {
        recent.clear();
        return;
    }
    recent.push_front(picture.clone());
    recent.truncate(RECENT_KEPT);
}

/// How many recent pictures are kept.
const RECENT_KEPT: usize = 10;

fn start_read(
    presenter: &mut Presenter,
    core: &'static flashrail_core::core::Core,
    picture: image::RgbaImage,
    kind: ReadKind,
    flip: bool,
) {
    presenter.jobs.read_gen += 1;
    let picker = presenter.jobs.read_gen;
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
                rx,
            })
        }
        Err(why) => said(&why),
    }
}

fn start_scroll(
    presenter: &mut Presenter,
    core: &'static flashrail_core::core::Core,
    area: (i32, i32, i32, i32),
    flip: bool,
) {
    if presenter.jobs.scroll.is_some() || area.2 < 40 || area.3 < 60 {
        said("Area too small to scroll. Drag over more of the page.");
        return;
    }
    let allowed = match flashrail_core::privacy::allow(&core.privacy) {
        Ok(allowed) => allowed,
        Err(why) => {
            said(&why);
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
            flashrail_core::scroll::run(
                &core.threads,
                &allowed,
                Some(&gate),
                ScrollJob {
                    area,
                    stop: cancel,
                    events,
                },
            );
            nudge(&send);
        });
    match started {
        Ok(()) => presenter.jobs.scroll = Some(ScrollPending { area, flip, stop, rx }),
        Err(why) => said(&why.to_string()),
    }
}

/// Ends a scrolling capture that is following a page.
fn end_scroll(presenter: &mut Presenter) {
    if let Some(running) = presenter.jobs.scroll.take() {
        running.stop.cancel();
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
        said("the picture could not be copied");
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
        Err(why) => said(&why),
    }
}

fn save(
    presenter: &mut Presenter,
    core: &'static flashrail_core::core::Core,
    picture: image::RgbaImage,
    cx: &mut AsyncApp,
) {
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
        said("the picture could not be saved");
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
            said(&why);
            None
        }
    }
}

fn pin(
    presenter: &mut Presenter,
    core: &'static flashrail_core::core::Core,
    payload: crate::ui::capture::editor::PinPayload,
    cx: &mut AsyncApp,
) {
    keep_recent(presenter, core, &payload.rendered);
    let shot = shot_of(core);
    if shot.after_mode() == AfterCapture3::CopyAndEdit {
        copy(presenter, core, payload.rendered.clone(), CopyThen::Nothing, cx);
    }
    let png_of = |picture: &image::RgbaImage| -> Result<Vec<u8>, String> {
        let mut bytes = Vec::new();
        picture
            .write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)
            .map_err(|e| e.to_string())?;
        Ok(bytes)
    };
    let editable = payload.source.as_ref().and_then(|source| {
        png_of(&source.base)
            .ok()
            .map(|base_png| flashrail_core::markup::EditableMarkup {
                base_png,
                annotations: source.ink.clone(),
                frame: shot.output_frame(),
                crop: None,
            })
    });
    match png_of(&payload.rendered)
        .and_then(|png| system::pin_bytes(core, png, editable))
    {
        Ok(()) => {}
        Err(why) => said(&format!("pin failed: {why}")),
    }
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
        Err(why) => said(&why),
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
            said(words);
            return;
        }
    };
    let format: RecordFormat = shot.record.resolved_format();
    let closed = presenter.closed;
    core.run(async move {
        flashrail_core::capture::off_screen(closed);
        if let Err(why) =
            system::start_recording_covering(core, covers.region, covers.area, format).await
        {
            said(&why);
        }
    });
}

/// Takes in what the jobs finished.
fn poll_jobs(presenter: &mut Presenter, cx: &mut AsyncApp) {
    poll_read(presenter, cx);
    poll_scroll(presenter, cx);
    poll_copies(presenter, cx);
    poll_saves(presenter, cx);
    poll_save_as(presenter, cx);
    presenter.jobs.burns.retain(|rx| match rx.try_recv() {
        Ok(Ok(path)) => {
            said(&format!("Saved the annotated clip to {}", path.display()));
            false
        }
        Ok(Err(why)) => {
            said(&format!("annotating the clip failed: {why}"));
            false
        }
        Err(mpsc::TryRecvError::Empty) => true,
        Err(mpsc::TryRecvError::Disconnected) => {
            said("the annotated clip was not written");
            false
        }
    });
}

fn poll_copies(presenter: &mut Presenter, cx: &mut AsyncApp) {
    let mut closing = false;
    presenter.jobs.copies.retain(|copy| match copy.rx.try_recv() {
        Err(mpsc::TryRecvError::Empty) => true,
        got => {
            let landed = matches!(&got, Ok(answer) if answer.result.is_ok());
            if let Ok(answer) = &got {
                if let Err(why) = &answer.result {
                    said(&format!("the picture was not copied: {why}"));
                }
            }
            closing |= copy.then == CopyThen::CloseEditor && landed;
            false
        }
    });
    if closing {
        presenter
            .session
            .close_editor(&OverlayOutcome::Copied(image::RgbaImage::new(0, 0)));
        if let Some(core) = presenter.core {
            close_session(presenter, core, cx);
        }
    }
}

fn poll_saves(presenter: &mut Presenter, _cx: &mut AsyncApp) {
    presenter.jobs.saves.retain(|rx| match rx.try_recv() {
        Ok(Ok(saved)) => {
            said(&format!("Saved {}", saved.path.display()));
            false
        }
        Ok(Err(why)) => {
            said(&format!("the picture was not saved: {why}"));
            false
        }
        Err(mpsc::TryRecvError::Empty) => true,
        Err(mpsc::TryRecvError::Disconnected) => false,
    });
}

fn poll_save_as(presenter: &mut Presenter, cx: &mut AsyncApp) {
    let Some(core) = presenter.core else {
        return;
    };
    let Some(mut pending) = presenter.jobs.save_as.take() else {
        return;
    };
    let restore = |presenter: &mut Presenter, cx: &mut AsyncApp| {
        editor_view(presenter, cx, |view, cx| {
            view.overlay_mut().set_hidden(false);
            view.send(EdEvent::Redraw, cx);
        });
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
                said(&format!("Saved {}", saved.path.display()));
                presenter
                    .session
                    .close_editor(&OverlayOutcome::Accepted(image::RgbaImage::new(0, 0)));
                close_session(presenter, core, cx);
            }
            Ok(Err(why)) => {
                said(&format!("the picture was not saved: {why}"));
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
    let (kind, gen, flip) = (job.kind, job.gen, job.flip);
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
        said(&text);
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
            said(&why);
        } else {
            let rx = awaited(rx, &presenter.send, cx);
            presenter.jobs.copies.push(CopyPending {
                then: CopyThen::Nothing,
                rx,
            });
        }
    }
    if let ReadAnswer::Failed(why) = &answer {
        said(&format!("couldn't read it: {why}"));
    }
    said(&text);
}

/// The scrolling capture's progress, and its result once it ends: in the editor beside where
/// it was taken when it fits, else copied and saved.
fn poll_scroll(presenter: &mut Presenter, cx: &mut AsyncApp) {
    let Some(core) = presenter.core else {
        return;
    };
    let Some(run) = presenter.jobs.scroll.as_ref() else {
        return;
    };
    let (area, flip) = (run.area, run.flip);
    let mut done = None;
    for event in run.rx.try_iter() {
        if let ScrollEvent::Done { img, end } = event {
            done = Some((img, end));
        }
    }
    let Some((picture, end)) = done else {
        return;
    };
    presenter.jobs.scroll = None;
    match &end {
        ScrollEnd::Cancelled => return,
        ScrollEnd::Failed(_) => {
            said(&end.notice(0).unwrap_or_default());
            return;
        }
        _ => {
            if let Some(notice) = end.notice(picture.height()) {
                said(&notice);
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

fn open_or_refresh_markup(presenter: &mut Presenter, cx: &mut AsyncApp) {
    let Some(core) = presenter.core else {
        return;
    };
    let Some((png, editable)) = flashrail_core::commands::system::marking_snapshot(core) else {
        return;
    };

    if let Some(existing) = presenter.markup.as_ref() {
        let alive = existing.hwnd != 0 && unsafe { IsWindow(Some(hwnd(existing.hwnd))) }.as_bool();
        if alive {
            let m_view = existing.view.clone();
            let m_hwnd = existing.hwnd;
            let loaded_ok = existing
                .window
                .update(cx, |_, window, cx| {
                    let res =
                        m_view.update(cx, |v, cx| v.load_image(png.clone(), editable.clone(), cx));
                    window.refresh();
                    res.is_ok()
                })
                .unwrap_or(false);
            if loaded_ok {
                if unsafe { IsIconic(hwnd(m_hwnd)) }.as_bool() {
                    let _ = unsafe { ShowWindow(hwnd(m_hwnd), SW_RESTORE) };
                } else {
                    let _ = unsafe { ShowWindow(hwnd(m_hwnd), SW_SHOW) };
                }
                let _ = flashrail_core::summon::force_foreground(hwnd(m_hwnd));
                return;
            }
        }
        close_markup(presenter, cx);
    }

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
    let log_w = MARKUP_SIZE.0.min((work_logical.0 - 48.0).max(760.0));
    let log_h = MARKUP_SIZE.1.min((work_logical.1 - 48.0).max(520.0));

    let prefs = core
        .prefs
        .inner
        .try_lock()
        .map(|p| p.screenshot.clone())
        .unwrap_or_default();
    let send_closed = presenter.send.clone();
    let on_close: Arc<dyn Fn(isize) + Send + Sync> = Arc::new(move |closed_hwnd| {
        flashrail_core::commands::system::forget_marking(core);
        send_closed.send(Command::MarkupClosed { hwnd: closed_hwnd });
    });

    let opened = cx.update(|cx| {
        open_markup_window(
            Some(core),
            presenter.look,
            presenter.loaded,
            prefs,
            png,
            editable,
            Some(on_close),
            cx,
        )
    });

    match opened {
        Ok(opened) => {
            let h = opened.hwnd;
            // Place Markup as a normal (NON-topmost) window centered on the cursor's monitor.
            let w_phys = (log_w * scale).round() as i32;
            let h_phys = (log_h * scale).round() as i32;
            if let Some(a) = area {
                let (x, y) = flashrail_core::placement::centred_in(a, w_phys, h_phys);
                // SAFETY: moves/resizes our own hidden normal Markup window outside GPUI updates.
                let _ = unsafe {
                    SetWindowPos(
                        hwnd(h),
                        None,
                        x,
                        y,
                        w_phys,
                        h_phys,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    )
                };
            }
            presenter.shell.set_markup(h);
            presenter.markup = Some(opened);
            // SAFETY: shows our newly opened normal Markup window outside GPUI updates.
            let _ = unsafe { ShowWindow(hwnd(h), SW_SHOW) };
            let _ = flashrail_core::summon::force_foreground(hwnd(h));
        }
        Err(why) => flashrail_core::say!("could not open markup studio: {why}"),
    }
}

fn close_markup(presenter: &mut Presenter, cx: &mut AsyncApp) {
    let Some(opened) = presenter.markup.take() else {
        return;
    };
    let h = opened.hwnd;
    let view = opened.view.clone();
    let _ = opened.window.update(cx, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.mark_allow_close();
            v.will_close(window, cx);
        });
        window.remove_window();
    });
    drop(opened);
    presenter.shell.clear_markup(h);
}

fn open_or_refresh_pin(presenter: &mut Presenter, cx: &mut AsyncApp) {
    let Some(core) = presenter.core else {
        return;
    };
    let Some((png, w, h, has_editable)) = flashrail_core::commands::system::pin_snapshot(core)
    else {
        return;
    };
    let area = flashrail_core::placement::area_for(flashrail_core::preferences::SummonOn::Cursor)
        .or_else(|| {
            flashrail_core::placement::area_for(flashrail_core::preferences::SummonOn::Primary)
        });
    let scale = area.map(monitor_dpi_scale).unwrap_or(1.0);
    let (max_w, max_h) = area
        .map(|a| (f64::from(a.width() - 96).max(320.0), f64::from(a.height() - 96).max(240.0)))
        .unwrap_or((1440.0, 900.0));
    let initial_scale = (max_w / f64::from(w.max(1)))
        .min(max_h / f64::from(h.max(1)))
        .min(1.0)
        .clamp(0.25, 2.0);
    let fit = flashrail_core::commands::system::fit_pin(core, initial_scale).ok();
    let phys_w = fit
        .map(|f| f.width as i32)
        .unwrap_or((f64::from(w) * initial_scale).round() as i32)
        .clamp(180, max_w as i32);
    let phys_h = fit
        .map(|f| f.height as i32)
        .unwrap_or((f64::from(h) * initial_scale).round() as i32)
        .clamp(120, max_h as i32);
    let (px_x, px_y) = match area {
        Some(a) => flashrail_core::placement::centred_in(a, phys_w, phys_h),
        None => (140, 120),
    };

    if let Some(existing) = presenter.pin.as_ref() {
        let alive = existing.hwnd != 0 && unsafe { IsWindow(Some(hwnd(existing.hwnd))) }.as_bool();
        if alive {
            let p_view = existing.view.clone();
            let p_hwnd = existing.hwnd;
            let replaced = existing
                .window
                .update(cx, |_, window, cx| {
                    p_view.update(cx, |v, cx| {
                        v.replace_image(png.clone(), w, h, initial_scale, has_editable, cx)
                    });
                    window.refresh();
                })
                .is_ok();
            if replaced {
                apply_topmost_borderless(p_hwnd, px_x, px_y, phys_w, phys_h, true);
                apply_layered_opacity(p_hwnd, 255);
                return;
            }
        }
        close_pin(presenter, cx);
    }

    let send_resize = presenter.send.clone();
    let on_resize: Arc<dyn Fn(i32, i32) + Send + Sync> = Arc::new(move |rw, rh| {
        send_resize.send(Command::ResizePin {
            width: rw,
            height: rh,
        });
    });
    let send_opacity = presenter.send.clone();
    let on_opacity: Arc<dyn Fn(u8) + Send + Sync> = Arc::new(move |alpha| {
        send_opacity.send(Command::SetPinOpacity { alpha });
    });
    let send_closed = presenter.send.clone();
    let on_close: Arc<dyn Fn(isize) + Send + Sync> = Arc::new(move |closed_hwnd| {
        flashrail_core::commands::system::forget_pin(core);
        send_closed.send(Command::PinClosed { hwnd: closed_hwnd });
    });

    let opened = cx.update(|cx| {
        open_pin_window(
            Some(core),
            presenter.look,
            presenter.loaded,
            png,
            w,
            h,
            initial_scale,
            ((phys_w as f64 / scale) as f32, (phys_h as f64 / scale) as f32),
            has_editable,
            Some(on_resize),
            Some(on_opacity),
            Some(on_close),
            cx,
        )
    });

    match opened {
        Ok(opened) => {
            let raw = opened.hwnd;
            apply_topmost_borderless(raw, px_x, px_y, phys_w, phys_h, true);
            presenter.shell.set_pin(raw);
            presenter.pin = Some(opened);
        }
        Err(why) => flashrail_core::say!("could not open pin window: {why}"),
    }
}

fn close_pin(presenter: &mut Presenter, cx: &mut AsyncApp) {
    let Some(opened) = presenter.pin.take() else {
        return;
    };
    let h = opened.hwnd;
    let view = opened.view.clone();
    let _ = opened.window.update(cx, |_, window, cx| {
        view.update(cx, |v, cx| v.will_close(window, cx));
        window.remove_window();
    });
    drop(opened);
    presenter.shell.clear_pin(h);
}

fn open_or_refresh_record(presenter: &mut Presenter, cx: &mut AsyncApp) {
    let Some(core) = presenter.core else {
        return;
    };
    let phase = core.recording.snapshot(core.paths.data_dir()).phase;
    if matches!(
        phase,
        flashrail_core::record::RecordPhase::Idle
            | flashrail_core::record::RecordPhase::Done { .. }
    ) {
        close_record(presenter, cx);
        return;
    }
    let is_countdown = matches!(
        phase,
        flashrail_core::record::RecordPhase::Countdown { .. }
    );

    // Resize & sync in-place when transitioning Countdown -> REC HUD (avoids flicker / handle race).
    if let Some(existing) = presenter.record.as_ref() {
        let alive = existing.hwnd != 0 && unsafe { IsWindow(Some(hwnd(existing.hwnd))) }.as_bool();
        if alive {
            let r_view = existing.view.clone();
            let r_hwnd = existing.hwnd;
            let synced = existing
                .window
                .update(cx, |_, window, cx| {
                    r_view.update(cx, |v, cx| v.sync_from_core(cx));
                    window.refresh();
                })
                .is_ok();
            if synced {
                place_record_window(r_hwnd, is_countdown);
                return;
            }
        }
        close_record(presenter, cx);
    }

    let reduce_motion = presenter.brain.system_settings().reduce_motion;
    let logical = if is_countdown {
        RECORD_COUNTDOWN_SIZE
    } else {
        RECORD_HUD_SIZE
    };
    let send_layout = presenter.send.clone();
    let on_layout: Arc<dyn Fn(bool) + Send + Sync> = Arc::new(move |countdown| {
        send_layout.send(Command::LayoutRecord {
            is_countdown: countdown,
        });
    });
    let core_opt = presenter.core;
    let send_closed = presenter.send.clone();
    let on_close: Arc<dyn Fn(isize) + Send + Sync> = Arc::new(move |closed_hwnd| {
        if let Some(core) = core_opt {
            core.recording.discard();
        }
        send_closed.send(Command::RecordClosed { hwnd: closed_hwnd });
    });

    let opened = cx.update(|cx| {
        open_record_window(
            presenter.core,
            presenter.look,
            presenter.loaded,
            reduce_motion,
            logical,
            Some(on_layout),
            Some(on_close),
            cx,
        )
    });

    match opened {
        Ok(opened) => {
            let h = opened.hwnd;
            exclude_window_from_capture(h);
            place_record_window(h, is_countdown);
            presenter.shell.set_record(h);
            presenter.record = Some(opened);
        }
        Err(why) => flashrail_core::say!("could not open recording HUD: {why}"),
    }
}

fn close_record(presenter: &mut Presenter, cx: &mut AsyncApp) {
    let Some(opened) = presenter.record.take() else {
        return;
    };
    let h = opened.hwnd;
    let view = opened.view.clone();
    let _ = opened.window.update(cx, |_, window, cx| {
        view.update(cx, |v, _| v.will_close());
        window.remove_window();
    });
    drop(opened);
    presenter.shell.clear_record(h);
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

    fn blur_guard(&mut self, stamp: u64) -> bool {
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
}
