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
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowThreadProcessId, IsWindow, ShowWindow, SW_HIDE, SW_SHOW,
};

use crate::shell::{is_visible, Command, NativeShell, Receiver, Sender};
use crate::ui::brain::Brain;
use crate::ui::driver::{Driver, Input, Ops};
use crate::ui::fold;
use crate::ui::guard::guard;
use crate::ui::launcher::LauncherView;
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
                let command = match head.pop_front() {
                    Some(command) => command,
                    None => match receive.recv().await {
                        Ok(command) => command,
                        Err(_) => break,
                    },
                };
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
    // Letting go of a window needs no update.
    if matches!(command, Command::Destroyed { .. }) {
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
                with_view(presenter, cx, |view, _, cx| view.summoned_for(&request, cx));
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
        Command::Quit { restart } => {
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
    let bar = compact
        && with_view(presenter, cx, |view, _, cx| view.placed_as_bar(cx)).unwrap_or(false);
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
    apply: &mut dyn FnMut(isize, flashrail_core::preferences::Backdrop, u8, flashrail_core::preferences::Theme) -> bool,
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
            applied(1, Look { font: InterfaceFont::System, ..base }),
            0,
            "a font"
        );
        assert_eq!(
            applied(1, Look { glass_strength: 0.3, chroma_strength: 0.2, ..base }),
            0,
            "a glass or a chroma strength"
        );
        assert_eq!(
            applied(1, Look { tint_alpha: base.tint_alpha.wrapping_add(10), ..base }),
            1,
            "a tint"
        );
        assert_eq!(
            applied(1, Look { theme: Theme::Oilslick, ..base }),
            1,
            "a theme"
        );
        let other = if base.backdrop == Backdrop::Acrylic { Backdrop::Blur } else { Backdrop::Acrylic };
        assert_eq!(applied(1, Look { backdrop: other, ..base }), 1, "a backdrop");
        assert_eq!(
            applied(0, Look { backdrop: other, ..base }),
            0,
            "no window to apply to"
        );
    }
}
