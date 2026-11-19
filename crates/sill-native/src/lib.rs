//! Sill's native front end: the GPUI program the supervisor starts with `--app`.
//!
//! At this stage it is a skeleton: the main thread put in the single-threaded apartment, GPUI on
//! it, the interface fonts registered, the theme's background made clear, and one hidden window
//! titled "Sill", the shell the launcher will draw into. The brain, the link to the supervisor and
//! every view are not here yet.

pub mod fonts;
pub mod launch;
pub mod shell;
pub mod ui;

use gpui_kit::{
    div, prelude::*, px, size, App, Bounds, Context, TitlebarOptions, Window,
    WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions,
};

/// The launcher window's title. A tool window shows no caption, but AccessKit names the window's
/// accessibility root from it, so a screen reader says "Sill".
pub const WINDOW_TITLE: &str = "Sill";

/// Why [`run`] refused to start. Every one is a refused start, exit 1 to the supervisor.
#[derive(Debug)]
pub enum StartError {
    /// `OleInitialize` failed, for example `RPC_E_CHANGED_MODE` when something put this thread in
    /// the multithreaded apartment first, which would make GPUI panic at platform creation.
    Ole(windows::core::Error),
    /// The thread is not in a single-threaded apartment after `OleInitialize`.
    Apartment(String),
    /// GPUI could not open the window.
    Window(String),
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StartError::Ole(e) => write!(f, "OleInitialize failed: {e}"),
            StartError::Apartment(what) => {
                write!(f, "the main thread is not single-threaded: {what}")
            }
            StartError::Window(e) => write!(f, "the window did not open: {e}"),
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

/// Runs the app on the calling thread, which must be the process's main thread. Returns when
/// GPUI's loop ends. A refused start returns its reason before any window exists; a window that
/// cannot open ends the process with exit 1 from inside the loop.
pub fn run() -> Result<(), StartError> {
    enter_apartment()?;
    gpui_kit::application().run(|cx: &mut App| {
        gpui_kit::init(cx);
        // The launcher hides and is never closed, but GPUI's default on Windows ends the loop when
        // the last window closes; Sill quits only when it decides to.
        cx.set_quit_mode(gpui_kit::QuitMode::Explicit);
        let mut satoshi = false;
        for (family, outcome) in fonts::register(cx) {
            match outcome {
                Ok(()) => satoshi |= family == fonts::SATOSHI_FAMILY,
                Err(why) => eprintln!("Sill: font {family}: {why}"),
            }
        }
        dress(cx, satoshi);
        if let Err(e) = open_launcher(cx) {
            eprintln!("Sill: refused to start: {e}");
            sill_supervisor::self_exit(sill_supervisor::code::REFUSED);
        }
    });
    Ok(())
}

/// The theme the launcher draws with at this stage: Satoshi when it loaded, and a clear background,
/// because gpui-component's root paints the theme's background under the view and the launcher's
/// backdrop has to show through it.
fn dress(cx: &mut App, satoshi: bool) {
    let theme = gpui_kit::component::Theme::global_mut(cx);
    if satoshi {
        theme.font_family = fonts::SATOSHI_FAMILY.into();
    }
    theme.tokens.background = gpui_kit::transparent_black().into();
}

/// The window the launcher will draw into: a borderless tool window, clear, hidden, unfocused,
/// titled "Sill". The size is the spike's launcher size, centred, until the launcher sets its own.
pub fn launcher_options(cx: &App) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(750.), px(509.)),
            cx,
        ))),
        titlebar: Some(TitlebarOptions {
            title: Some(WINDOW_TITLE.into()),
            appears_transparent: true,
            traffic_light_position: None,
        }),
        kind: WindowKind::PopUp,
        focus: false,
        show: false,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    }
}

fn open_launcher(cx: &mut App) -> Result<(), StartError> {
    let options = launcher_options(cx);
    gpui_kit::open_window(options, cx, |_, cx| cx.new(|_| LauncherShell))
        .map(|_| ())
        .map_err(|e| StartError::Window(e.to_string()))
}

/// The launcher's view until it has content: nothing drawn.
pub struct LauncherShell;

impl Render for LauncherShell {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full()
    }
}
