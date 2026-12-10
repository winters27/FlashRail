//! Flashrail's native front end: the GPUI program the supervisor starts with `--app`.
//!
//! It draws the launcher over the brain, `flashrail_core`'s `Core`: the brain is
//! built before GPUI's loop starts and started on the loop's first turn, once
//! the launcher can be summoned. Every request the brain makes of what draws
//! it arrives through [`shell::NativeShell`] and is applied on the UI thread
//! by the drain in [`ui::drain`]. The supervisor's launches arrive on the
//! link ([`link`]), and the app tells it when it quits.

pub mod app_claim;
pub mod fonts;
pub mod launch;
pub mod link;
pub mod panic;
pub mod shell;
pub mod ui;

use std::ffi::OsString;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use flashrail_supervisor::frames::Origin;
use gpui_kit::{App, AsyncApp};

use crate::link::{In, Link};
use crate::shell::{Command, NativeShell};
use crate::ui::brain::{Brain, CoreBrain};

pub use crate::ui::WINDOW_TITLE;

/// How long the end waits for the supervisor to have every frame sent before it.
pub const LINK_BOUND: Duration = Duration::from_secs(1);

/// Why [`run`] refused to start. Every one is a refused start, exit 1 to the supervisor.
#[derive(Debug)]
pub enum StartError {
    /// The handles `--app` names, or the supervisor's `Hello`.
    Link(String),
    /// Another app of this Flashrail holds the app mutex.
    Claim(String),
    /// `app.pid` could not be written.
    Pid(std::io::Error),
    /// `OleInitialize` failed, for example `RPC_E_CHANGED_MODE` when something put this thread in
    /// the multithreaded apartment first, which would make GPUI panic at platform creation.
    Ole(windows::core::Error),
    /// The thread is not in a single-threaded apartment after `OleInitialize`.
    Apartment(String),
    /// The hotkey and tray handlers could not be installed.
    Platform(String),
    /// The brain could not be built.
    Brain(std::io::Error),
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StartError::Link(why) => write!(f, "the link to the supervisor: {why}"),
            StartError::Claim(why) => write!(f, "the app's claim: {why}"),
            StartError::Pid(e) => write!(f, "app.pid could not be written: {e}"),
            StartError::Ole(e) => write!(f, "OleInitialize failed: {e}"),
            StartError::Apartment(what) => {
                write!(f, "the main thread is not single-threaded: {what}")
            }
            StartError::Platform(e) => write!(f, "the hotkey and tray handlers: {e}"),
            StartError::Brain(e) => write!(f, "the brain could not be built: {e}"),
        }
    }
}

/// Puts the calling thread in the single-threaded apartment with `OleInitialize`, then checks it
/// took. GPUI's own call afterwards returns `S_FALSE` and changes nothing.
pub fn enter_apartment() -> Result<(), StartError> {
    use windows::Win32::System::{
        Com::{CoGetApartmentType, APTTYPE, APTTYPEQUALIFIER, APTTYPE_MAINSTA, APTTYPE_STA},
        Ole::OleInitialize,
    };
    // SAFETY: called on the thread that will run GPUI's loop, before anything else touches COM.
    unsafe { OleInitialize(None) }.map_err(StartError::Ole)?;
    let mut kind = APTTYPE::default();
    let mut qualifier = APTTYPEQUALIFIER::default();
    // SAFETY: two out-parameters owned by this frame.
    unsafe { CoGetApartmentType(&mut kind, &mut qualifier) }
        .map_err(|e| StartError::Apartment(e.to_string()))?;
    if kind == APTTYPE_MAINSTA || kind == APTTYPE_STA {
        Ok(())
    } else {
        Err(StartError::Apartment(format!("apartment type {}", kind.0)))
    }
}

/// What a launcher is drawn over: the brain, what reaches it, and the queue its requests come back on.
pub struct Parts {
    pub brain: Arc<dyn Brain>,
    pub shell: Arc<NativeShell>,
    pub send: shell::Sender,
    pub receive: shell::Receiver,
    /// The brain itself, for its own watches on the window and its events; `None` over a fake brain.
    pub core: Option<&'static flashrail_core::core::Core>,
    /// The supervisor's link and the launches it brings; `None` where no supervisor runs.
    pub link: Option<(Arc<Link>, async_channel::Receiver<In>)>,
    /// Closed once the brain has run its start duties: no launch reaches the brain before.
    /// `None` hands launches on at once.
    pub started: Option<async_channel::Receiver<()>>,
    /// When `true` (only in test instances with `FLASHRAIL_ALLOW_CAPTURE`), auxiliary windows skip
    /// `WDA_EXCLUDEFROMCAPTURE` so real-window screenshot tests can observe them.
    pub allow_capture: bool,
}

/// Pure gate for [`Parts::allow_capture`]: enabled only in a test instance when
/// `FLASHRAIL_ALLOW_CAPTURE` is set.
pub fn resolve_allow_capture(test_instance: bool, env_set: bool) -> bool {
    test_instance && env_set
}

fn allow_capture_for(identity: &flashrail_supervisor::Identity) -> bool {
    resolve_allow_capture(
        identity.test_instance,
        std::env::var_os("FLASHRAIL_ALLOW_CAPTURE").is_some(),
    )
}

/// What every end of the app reaches: kept where the end-session fallback,
/// a plain function, can reach it too.
struct Ending {
    brain: Arc<dyn Brain>,
    link: Option<Arc<Link>>,
    restart: Arc<AtomicBool>,
}

static ENDING: OnceLock<Ending> = OnceLock::new();

/// The forward pipe ended: the supervisor is gone, and nothing more is said to it.
static PIPE_ENDED: AtomicBool = AtomicBool::new(false);

/// Runs the app on the calling thread, which must be the process's main thread, with the
/// command line `args`. Returns when GPUI's loop ends. A refused start returns its reason
/// before any window exists.
pub fn run(args: &[OsString]) -> Result<(), StartError> {
    let started = Instant::now();
    let identity = flashrail_supervisor::identity();
    let handles = link::read_handles(args).map_err(StartError::Link)?;
    link::check_handles(handles).map_err(StartError::Link)?;
    link::disinherit(handles);
    // Held for the life of the process: the process ending releases it, after everything else.
    let claim = app_claim::claim(&identity).map_err(StartError::Claim)?;
    std::mem::forget(claim);
    let (link, from_link) = link::open(handles, &identity).map_err(StartError::Link)?;
    app_claim::write_pid(&identity, &link.session_job).map_err(StartError::Pid)?;
    enter_apartment()?;
    flashrail_core::main_thread::mark();
    let paths = flashrail_core::paths::Paths::from_identity(&identity);
    flashrail_core::log::open(paths.data_dir());
    panic::install(std::thread::current().id());
    if let Some(previous) = &link.previous_exit {
        flashrail_core::say!("the app before this one ended unexpectedly: {previous}");
    }
    // Before any hotkey, icon or menu exists: an event that arrived first
    // would leave the crates' handlers unset for the life of the process.
    let platform =
        flashrail_core::platform::RealPlatform::new().map_err(|e| StartError::Platform(e.0))?;
    let (send, receive) = shell::queue();
    let shell = Arc::new(NativeShell::new(send.clone()));
    let core = flashrail_core::core::Core::build(
        flashrail_core::core::Config {
            paths,
            startup: Arc::new(flashrail_core::startup::RealStartup),
        },
        shell.clone(),
        Arc::new(platform),
    )
    .map_err(StartError::Brain)?;
    if let Some(previous) = &link.previous_exit {
        flashrail_core::crash::restarted_after(core, previous);
    }
    // SAFETY: the job handle is this process's alone (made non-inheritable above),
    // and the core owns it from here.
    let job = unsafe {
        flashrail_core::job::SessionJob::from_raw(
            handles.job as std::os::windows::io::RawHandle,
            link.session_job.clone(),
        )
    };
    if core.set_session_job(job).is_err() {
        flashrail_core::say!("the session job was given twice; the second is let go");
    }
    // A launch the supervisor forwards waits for the brain's start duties: the task handing
    // launches on is spawned before the first turn's, and the first launch is already waiting.
    let (brain_started, launches_wait) = async_channel::bounded::<()>(1);
    let parts = Parts {
        brain: Arc::new(CoreBrain(core)),
        shell,
        send,
        receive,
        core: Some(core),
        link: Some((Arc::new(link), from_link)),
        started: Some(launches_wait),
        allow_capture: allow_capture_for(&identity),
    };
    gpui_kit::application().run(move |cx: &mut App| {
        let brain = parts.brain.clone();
        start(parts, cx);
        // On the loop's first turn: the launcher answers its key before the
        // brain starts any of its background work.
        cx.spawn(async move |_| {
            ui::guard::polled("the first turn", async move {
                brain.ready(started.elapsed());
                brain.start(Box::new(move || {
                    brain_started.close();
                }));
            })
            .await
        })
        .detach();
    });
    Ok(())
}

/// Starts the launcher inside GPUI's loop: the theme, the window, the drain,
/// the brain's events, the supervisor's launches, and what every end does.
/// Returns once the drain is running.
pub fn start(parts: Parts, cx: &mut App) {
    gpui_kit::init(cx);
    // The launcher hides and is never closed, but GPUI's default on Windows ends the loop when
    // the last window closes; Flashrail quits only when it decides to.
    cx.set_quit_mode(gpui_kit::QuitMode::Explicit);
    let mut loaded = ui::theme::Loaded::default();
    for (family, outcome) in fonts::register(cx) {
        match outcome {
            Ok(()) => {
                loaded.satoshi |= family == fonts::SATOSHI_FAMILY;
                loaded.inter |= family == fonts::INTER_FAMILY;
            }
            Err(why) => flashrail_core::say!("font {family}: {why}"),
        }
    }
    let Parts {
        brain,
        shell,
        send,
        receive,
        core,
        link,
        started,
        allow_capture,
    } = parts;
    let (link, from_link) = match link {
        Some((link, from_link)) => (Some(link), Some(from_link)),
        None => (None, None),
    };
    let mut presenter = ui::drain::Presenter::new(brain.clone(), shell, send.clone(), core, loaded);
    presenter.allow_capture = allow_capture;
    if let Some(link) = &link {
        let link = link.clone();
        presenter.quitting = Some(Arc::new(move |restart| {
            if !PIPE_ENDED.load(Ordering::SeqCst) {
                link.quitting(restart, false);
            }
        }));
    }
    let _ = ENDING.set(Ending {
        brain: brain.clone(),
        link: link.clone(),
        restart: presenter.restart.clone(),
    });
    ui::guard::install(Box::new(caught));
    gpui_windows::set_end_session_fallback(end_session);
    ui::theme::apply(presenter.look, loaded, cx);
    ui::theme::apply_caret(brain.system_settings(), cx);
    let opened = presenter.open(cx);
    match ui::tray_menu::Owner::new(send.clone()) {
        Ok(owner) => presenter.tray = Some(owner),
        Err(why) => flashrail_core::say!("the tray menu has no window: {why}"),
    }
    if let Some(core) = core {
        follow(ui::events::Events::subscribe(&core.bus), cx);
    }
    ui::drain::spawn(presenter, opened, receive, cx).detach();
    if let (Some(link), Some(from_link)) = (link, from_link) {
        forwards(link, from_link, started, brain, send, cx);
    }
    cx.on_app_quit(|_| ui::guard::guard("the quit", exit_now))
        .detach();
}

/// Follows the brain's changes for the launcher's view: new preferences give
/// it its keys again, a new index its search again, an update's progress its
/// pill, new system settings the caret's blink and the popovers' motion.
fn follow(events: Arc<ui::events::Events>, cx: &mut App) {
    cx.spawn(async move |cx: &mut AsyncApp| {
        ui::guard::polled("the brain's events", async move {
            while events.changed().await {
                let changes = events.take();
                cx.update(|cx| {
                    if let Some(settings) = changes.system_settings {
                        ui::theme::apply_caret(settings, cx);
                    }
                    let Some(view) = ui::launcher::current(cx) else {
                        return;
                    };
                    view.update(cx, |view, cx| {
                        if changes.preferences.is_some() {
                            view.read_keys(cx);
                            view.read_ai(cx);
                            view.refresh_widgets(cx);
                            // Re-query the launcher so search-affecting preferences (sources,
                            // aliases, files, browsers, web search fallbacks) take effect right away,
                            // without overwriting root rows while an embedded sub-view is open.
                            match view.mode() {
                                ui::launcher::LauncherMode::Root => view.search(cx),
                                ui::launcher::LauncherMode::Store(_) => {
                                    view.store_preferences_changed(cx)
                                }
                                ui::launcher::LauncherMode::Welcome(_) => view.welcome_refresh(cx),
                                ui::launcher::LauncherMode::LayoutPicker(_) => {
                                    view.layout_picker_refresh(cx)
                                }
                                _ => {}
                            }
                        }
                        if changes.registry.is_some() {
                            view.index_changed(cx);
                        }
                        if changes.file_index.is_some() {
                            view.file_index_changed(cx);
                        }
                        if let Some(progress) = &changes.update {
                            view.set_update(progress, cx);
                        }
                        if let Some(settings) = changes.system_settings {
                            view.apply_reduce_motion(settings.reduce_motion, cx);
                        }
                        if let Some(standing) = &changes.extension_updates {
                            view.extension_updates(standing, cx);
                        }
                        if let Some(progress) = &changes.store_install {
                            view.store_progress(progress, cx);
                        }
                        if let Some(front) = changes.question {
                            view.question_changed(front, cx);
                        }
                        if changes.clipboard_changed.is_some() {
                            view.clipboard_changed(cx);
                        }
                        if let Some(skipped) = changes.clipboard_skipped {
                            view.clipboard_skipped(skipped, cx);
                        }
                        if let Some(asking) = changes.ai_asking {
                            view.show_permission_ask(asking, cx);
                        }
                        for ev in changes.extension_ui {
                            view.extension_ui_event(ev, cx);
                        }
                        for fin in changes.script_done {
                            view.script_done_event(fin, cx);
                        }
                    });
                });
            }
        })
        .await
    })
    .detach();
}

/// Hands each launch the supervisor forwards to the brain, in order, and
/// acknowledges it once the brain has it. A launch that arrives once a quit
/// is asked for is neither handled nor acknowledged, so the supervisor gives
/// it to the next app. The pipe ending quits Flashrail.
fn forwards(
    link: Arc<Link>,
    from_link: async_channel::Receiver<In>,
    started: Option<async_channel::Receiver<()>>,
    brain: Arc<dyn Brain>,
    send: shell::Sender,
    cx: &mut App,
) {
    cx.spawn(async move |_| {
        ui::guard::polled("a forwarded launch", async move {
            if let Some(started) = started {
                // Closed by the first turn once the brain has started; nothing is ever sent.
                let _ = started.recv().await;
            }
            while let Ok(item) = from_link.recv().await {
                match item {
                    In::Forward { id, origin, argv } => {
                        // A quit queued counts from when it was asked for: the drain, another task,
                        // may not have applied it yet, and a launch taken now would be acknowledged
                        // and then lost with the app.
                        if link.has_quit() || send.quit_asked() {
                            flashrail_core::say!(
                                "launch {id} arrived as Flashrail quits; the next start has it"
                            );
                            continue;
                        }
                        // `--quit` asks a running Flashrail to quit: acknowledged, then quit.
                        let quit = link::asks_to_quit(&argv);
                        if !quit {
                            flashrail_core::say!("launch {id} reaches the brain");
                            brain.forwarded(origin == Origin::Peer, argv);
                        }
                        link.ack(id);
                        if quit {
                            send.send(Command::Quit { restart: false });
                            return;
                        }
                    }
                    In::Ended => {
                        PIPE_ENDED.store(true, Ordering::SeqCst);
                        flashrail_core::say!("the supervisor's pipe ended, so Flashrail quits");
                        send.send(Command::Quit { restart: false });
                        return;
                    }
                    In::Panicked(place) => caught(place),
                }
            }
        })
        .await
    })
    .detach();
}

/// The caught-panic path: the brain stopped, the supervisor given the last
/// acknowledgements, the log closed, and the process ended with 76, which the
/// supervisor answers with a fresh app. A watchdog ends it at the quit bound
/// should any of that hang.
fn caught(place: &'static str) {
    flashrail_core::say!("a panic in {place} was caught; Flashrail stops and is started again");
    let _ = std::thread::Builder::new()
        .name("flashrail-watchdog".into())
        .spawn(|| {
            std::thread::sleep(flashrail_supervisor::QUIT_BOUND);
            flashrail_supervisor::self_exit(flashrail_supervisor::code::RESTART_AFTER_PANIC);
        });
    if let Some(ending) = ENDING.get() {
        ending.brain.shutdown();
        if let Some(link) = &ending.link {
            link.flush(LINK_BOUND);
        }
    }
    flashrail_core::log::close();
    flashrail_supervisor::self_exit(flashrail_supervisor::code::RESTART_AFTER_PANIC);
}

/// Every quit's end, once GPUI's loop has been asked to quit or Windows is
/// ending the session: the supervisor told (unless it is gone or was told
/// already, which a quit the drain began does), the brain stopped, the last
/// frames written, the log closed, and the process ended with 75 for a
/// restart, else 0.
fn end() -> ! {
    let Some(ending) = ENDING.get() else {
        flashrail_supervisor::self_exit(flashrail_supervisor::code::QUIT)
    };
    let restart = ending.restart.load(Ordering::SeqCst);
    if let Some(link) = &ending.link {
        if !PIPE_ENDED.load(Ordering::SeqCst) {
            // Not yet said means no quit of Flashrail's own began: Windows is ending the session.
            let session_ending = !link.has_quit();
            link.quitting(restart, session_ending);
        }
    }
    // A panic in the shutdown still ends the way the quit asked for, after the log is closed:
    // turning a quit into a crash would have the supervisor start Flashrail again.
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| ending.brain.shutdown())).is_err() {
        flashrail_core::say!("the brain's shutdown panicked; Flashrail ends as the quit asked");
    }
    if let Some(link) = &ending.link {
        link.close(LINK_BOUND);
    }
    flashrail_core::log::close();
    flashrail_supervisor::self_exit(if restart {
        flashrail_supervisor::code::RESTART
    } else {
        flashrail_supervisor::code::QUIT
    })
}

/// GPUI's end-session handling could not run the quit: Windows' own call ends it here.
fn end_session() {
    // Inside the guard, so the panic hook lets a panic in the shutdown reach the end's own catch.
    ui::guard::guard("the end of the session", || end())
}

/// The quit as `on_app_quit` runs it. Typed as the future it waits on, which it never reaches.
fn exit_now() -> std::future::Ready<()> {
    end()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    /// The supervisor waits the quit bound for the app's end, and the watchdog ends a caught
    /// panic's body at it: it has to cover the body's own deadlines, the brain's shutdown and the
    /// link's last frames, with 2 s to spare.
    #[test]
    fn the_quit_bound_covers_the_quit_bodys_own_deadlines() {
        let body = flashrail_core::core::SHUTDOWN_BOUND + super::LINK_BOUND;
        assert!(
            flashrail_supervisor::QUIT_BOUND >= body + Duration::from_secs(2),
            "the quit bound {:?} leaves less than 2 s over the body's {body:?}",
            flashrail_supervisor::QUIT_BOUND
        );
    }
}

#[cfg(test)]
mod allow_capture {
    use super::resolve_allow_capture;

    #[test]
    fn allow_capture_stays_false_for_production_instances_even_with_env_set() {
        assert!(!resolve_allow_capture(false, true));
        assert!(!resolve_allow_capture(false, false));
        assert!(!resolve_allow_capture(true, false));
        assert!(resolve_allow_capture(true, true));
    }
}
