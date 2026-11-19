//! Sill's native front end: the GPUI program the supervisor starts with `--app`.
//!
//! It draws the launcher over the brain, `sill_core`'s `Core`: the brain is
//! built before GPUI's loop starts and started on the loop's first turn, once
//! the launcher can be summoned. Every request the brain makes of what draws
//! it arrives through [`shell::NativeShell`] and is applied on the UI thread
//! by the drain in [`ui::drain`].

pub mod fonts;
pub mod launch;
pub mod shell;
pub mod ui;

use std::sync::Arc;
use std::time::Instant;

use gpui_kit::{App, AsyncApp};

use crate::shell::NativeShell;
use crate::ui::brain::{Brain, CoreBrain};

pub use crate::ui::WINDOW_TITLE;

/// Why [`run`] refused to start. Every one is a refused start, exit 1 to the supervisor.
#[derive(Debug)]
pub enum StartError {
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
    pub core: Option<&'static sill_core::core::Core>,
}

/// Runs the app on the calling thread, which must be the process's main thread. Returns when
/// GPUI's loop ends. A refused start returns its reason before any window exists.
pub fn run() -> Result<(), StartError> {
    let started = Instant::now();
    enter_apartment()?;
    sill_core::main_thread::mark();
    let identity = sill_supervisor::identity();
    let paths = sill_core::paths::Paths::from_identity(&identity);
    sill_core::log::open(paths.data_dir());
    // Before any hotkey, icon or menu exists: an event that arrived first
    // would leave the crates' handlers unset for the life of the process.
    let platform =
        sill_core::platform::RealPlatform::new().map_err(|e| StartError::Platform(e.0))?;
    let (send, receive) = shell::queue();
    let shell = Arc::new(NativeShell::new(send.clone()));
    let core = sill_core::core::Core::build(
        sill_core::core::Config {
            paths,
            startup: Arc::new(sill_core::startup::RealStartup),
        },
        shell.clone(),
        Arc::new(platform),
    )
    .map_err(StartError::Brain)?;
    let parts = Parts {
        brain: Arc::new(CoreBrain(core)),
        shell,
        send,
        receive,
        core: Some(core),
    };
    gpui_kit::application().run(move |cx: &mut App| {
        let brain = parts.brain.clone();
        start(parts, cx);
        // On the loop's first turn: the launcher answers its key before the
        // brain starts any of its background work.
        cx.spawn(async move |_| {
            brain.ready(started.elapsed());
            brain.start();
        })
        .detach();
    });
    Ok(())
}

/// Starts the launcher inside GPUI's loop: the theme, the window, the drain,
/// the brain's events, and what quitting does. Returns once the drain is running.
pub fn start(parts: Parts, cx: &mut App) {
    gpui_kit::init(cx);
    // The launcher hides and is never closed, but GPUI's default on Windows ends the loop when
    // the last window closes; Sill quits only when it decides to.
    cx.set_quit_mode(gpui_kit::QuitMode::Explicit);
    let mut satoshi = false;
    for (family, outcome) in fonts::register(cx) {
        match outcome {
            Ok(()) => satoshi |= family == fonts::SATOSHI_FAMILY,
            Err(why) => sill_core::say!("font {family}: {why}"),
        }
    }
    let Parts {
        brain,
        shell,
        send,
        receive,
        core,
    } = parts;
    let mut presenter =
        ui::drain::Presenter::new(brain.clone(), shell, send.clone(), core, satoshi);
    ui::theme::apply(presenter.look.theme, satoshi, cx);
    let opened = presenter.open(cx);
    match ui::tray_menu::Owner::new(send) {
        Ok(owner) => presenter.tray = Some(owner),
        Err(why) => sill_core::say!("the tray menu has no window: {why}"),
    }
    if let Some(core) = core {
        follow(ui::events::Events::subscribe(&core.bus), cx);
    }
    let restart = presenter.restart.clone();
    ui::drain::spawn(presenter, opened, receive, cx).detach();
    let quitting = brain.clone();
    cx.on_app_quit(move |_| {
        quitting.shutdown();
        let code = if restart.load(std::sync::atomic::Ordering::SeqCst) {
            sill_supervisor::code::RESTART
        } else {
            sill_supervisor::code::QUIT
        };
        exit_now(code)
    })
    .detach();
}

/// Follows the brain's changes for the launcher's view: new preferences give
/// it its keys again, a new index its search again.
fn follow(events: Arc<ui::events::Events>, cx: &mut App) {
    cx.spawn(async move |cx: &mut AsyncApp| {
        while events.changed().await {
            let changes = events.take();
            cx.update(|cx| {
                ui::guard::guard("the brain's events", || {
                    let Some(view) = ui::launcher::current(cx) else {
                        return;
                    };
                    view.update(cx, |view, cx| {
                        if changes.preferences.is_some() {
                            view.read_keys(cx);
                        }
                        if changes.registry.is_some() {
                            view.search(cx);
                        }
                    });
                })
            });
        }
    })
    .detach();
}

/// Ends the process with `code`. Typed as the future `on_app_quit` waits on, which it never reaches.
fn exit_now(code: u32) -> std::future::Ready<()> {
    sill_supervisor::self_exit(code)
}
