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

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use flashrail_core::launcher::place;
use flashrail_core::presenter::{Dismiss, LauncherSize, Look, Summon};
use gpui_kit::{AnyWindowHandle, App, AsyncApp, Entity, Task, Window};
use windows::core::BOOL;
use windows::Win32::Foundation::{COLORREF, HWND, RECT};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_TRANSITIONS_FORCEDISABLED,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{MonitorFromRect, MONITOR_DEFAULTTONEAREST};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowLongPtrW, GetWindowThreadProcessId, IsIconic, IsWindow,
    SetLayeredWindowAttributes, SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, GWL_EXSTYLE, HWND_TOPMOST, LWA_ALPHA, SWP_FRAMECHANGED, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE, SW_RESTORE, SW_SHOW, SW_SHOWNOACTIVATE,
    WDA_EXCLUDEFROMCAPTURE, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT,
};

use crate::shell::{is_visible, Command, NativeShell, Receiver, Sender};
use crate::ui::ask::{
    brain::CoreAskBrain, events::AskEvents, open_ask_window, OpenedAsk, ASK_LEAST, ASK_SIZE,
};
use crate::ui::brain::Brain;
use crate::ui::capture::markup::{open_markup_window, OpenedMarkup, MARKUP_SIZE};
use crate::ui::capture::overlay::{open_capture_window, OpenedCapture};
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
                core.recording.discard();
            }
            close_record(presenter, cx);
            close_pin(presenter, cx);
            close_markup(presenter, cx);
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
    if let Some(cap) = presenter.capture.as_ref() {
        let view = cap.view.clone();
        let _ = cap.window.update(cx, |_, _, cx| {
            view.update(cx, |v, cx| v.set_look(look, cx));
        });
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

fn open_or_refresh_capture(presenter: &mut Presenter, cx: &mut AsyncApp) {
    // Always reopen cleanly with the latest frozen desktop snapshot.
    close_capture(presenter, cx);
    let Some(core) = presenter.core else {
        return;
    };
    let (left, top, width, height, frozen_png) =
        match flashrail_core::commands::system::frozen_snapshot(core) {
            Some(snap) => (snap.0, snap.1, snap.2, snap.3, Some(snap.4)),
            None => {
                let (l, t, w, h) = core.platform.virtual_screen();
                (l, t, w, h, None)
            }
        };
    if width <= 0 || height <= 0 {
        return;
    }
    let area = flashrail_core::placement::Area {
        left,
        top,
        right: left + width,
        bottom: top + height,
    };
    let scale = monitor_dpi_scale(area) as f32;
    let log_w = (width as f32 / scale).max(320.0);
    let log_h = (height as f32 / scale).max(240.0);
    let purpose = flashrail_core::commands::system::overlay_purpose(core);
    let targets = flashrail_core::commands::system::capture_targets_of(
        core,
        flashrail_core::windowing::list(),
    );
    let (click_a_window, after_capture) = core
        .prefs
        .inner
        .try_lock()
        .map(|p| (p.screenshot.click_a_window, p.screenshot.after))
        .unwrap_or((true, flashrail_core::preferences::AfterCapture::Copy));
    let send_closed = presenter.send.clone();
    let on_close: Arc<dyn Fn(isize) + Send + Sync> = Arc::new(move |closed_hwnd| {
        flashrail_core::commands::system::cancel_overlay(core);
        send_closed.send(Command::CaptureClosed { hwnd: closed_hwnd });
    });

    let opened = cx.update(|cx| {
        let display_id = display_id_for_area(area, cx);
        open_capture_window(
            Some(core),
            presenter.look,
            presenter.loaded,
            purpose,
            after_capture,
            (left, top),
            (width, height),
            (log_w, log_h),
            display_id,
            frozen_png,
            targets,
            click_a_window,
            Some(on_close),
            cx,
        )
    });

    match opened {
        Ok(opened) => {
            let h = opened.hwnd;
            apply_topmost_borderless(h, left, top, width, height, true);
            let took = flashrail_core::summon::force_foreground(hwnd(h));
            flashrail_core::commands::system::overlay_shown(core, took);
            presenter.shell.set_capture(h);
            presenter.capture = Some(opened);
        }
        Err(why) => flashrail_core::say!("could not open capture overlay: {why}"),
    }
}

fn close_capture(presenter: &mut Presenter, cx: &mut AsyncApp) -> Option<isize> {
    let opened = presenter.capture.take()?;
    let h = opened.hwnd;
    if h != 0 {
        // Hide immediately before removing so `capture::off_screen(h)` observes !IsWindowVisible.
        // SAFETY: hides our own capture overlay window between GPUI updates.
        let _ = unsafe { ShowWindow(hwnd(h), SW_HIDE) };
    }
    let view = opened.view.clone();
    let _ = opened.window.update(cx, |_, window, cx| {
        view.update(cx, |v, cx| v.will_close(window, cx));
        window.remove_window();
    });
    drop(opened);
    presenter.shell.clear_capture(h);
    Some(h)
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
        flashrail_core::recording::RecordPhase::Idle
            | flashrail_core::recording::RecordPhase::Done { .. }
    ) {
        close_record(presenter, cx);
        return;
    }
    let is_countdown = matches!(
        phase,
        flashrail_core::recording::RecordPhase::Countdown { .. }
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
