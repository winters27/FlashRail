//! What the brain asks of whatever draws Flashrail: the [`Shell`].
//!
//! The brain never names a window or a toolkit. When it needs the launcher
//! shown, hidden, resized or restyled, a dialog asked, or a job run on the UI
//! thread, it calls one of these methods, and the presenter decides how. Every
//! method may be called from any thread: one that needs the UI thread queues
//! its work and returns, and none waits for the UI thread, so a worker and the
//! UI can never wait on each other.
//!
//! The other way round, the presenter drives a brain future only through
//! [`Core::run`](crate::core::Core::run), which runs it on the core's runtime:
//! the brain's async functions need that runtime's timers, blocking pool and
//! pipes, and none of them may run on the UI thread.
//!
//! [`FakeShell`] is the recording implementation the tests use. It is
//! ordinary public code so every crate's tests can build a `Core` with it.

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Mutex;
use std::time::Instant;

/// Why the launcher is being brought up.
#[derive(Clone, Debug, PartialEq)]
pub enum Summon {
    /// The summon key or the tray: show, or hide if shown and focused.
    Toggle { pressed_at: Instant },
    /// Show, whatever the state.
    Show { pressed_at: Instant },
    /// Show and run one command by id.
    Run(String),
    /// Show the window switcher.
    Switcher,
    /// Show the actions for these objects.
    ActOn(Vec<crate::object::Object>),
    /// Show the welcome page.
    Welcome,
}

/// How the launcher goes away.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dismiss {
    /// Hidden, and the window that was in front before it gets the focus back.
    Restore,
    /// Hidden because it lost the focus: the focus is already elsewhere.
    Blur,
}

/// Flashrail's windows, by what they are.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Window {
    Launcher,
    TrayMenu,
    Settings,
    Ask,
    Markup,
    Capture,
    Pin,
    Record,
    Note,
    Dictation,
    Confetti,
}

/// The presenter cannot draw this window yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotNative(pub Window);

impl std::fmt::Display for NotNative {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the {:?} window is not drawn natively yet", self.0)
    }
}

impl std::error::Error for NotNative {}

/// The launcher's size in logical pixels, open, and whether it is compact.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LauncherSize {
    pub width: f64,
    pub height: f64,
    /// Compact mode (`appearance.windowMode`): the window is its bar alone while the field is
    /// empty, and opens to `height` from the same top edge as the person types.
    pub compact: Option<Compact>,
}

/// What a compact launcher's bar draws besides the field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Compact {
    /// The favorites as icons while the field is empty (`appearance.compactFavorites`).
    pub favorites: bool,
}

/// How Flashrail's windows look: the backdrop, its tint and the theme, and what the native launcher
/// draws its surface and words with: how glassy the surface is, how strong a theme's chroma
/// wash, and the face.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub backdrop: crate::preferences::Backdrop,
    pub tint_alpha: u8,
    pub theme: crate::preferences::Theme,
    pub glass_strength: f32,
    pub chroma_strength: f32,
    pub font: crate::preferences::InterfaceFont,
    pub effects: crate::preferences::Effects,
}

impl Look {
    /// The look the appearance preferences give.
    pub fn of(appearance: &crate::preferences::Appearance) -> Look {
        Look {
            backdrop: appearance.backdrop,
            tint_alpha: appearance.tint_alpha,
            theme: appearance.theme,
            glass_strength: appearance.glass_strength,
            chroma_strength: appearance.chroma_strength,
            font: appearance.font,
            effects: appearance.effects,
        }
    }
}

/// A file type a picker offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Filter {
    pub name: String,
    pub extensions: Vec<String>,
}

/// One of Windows' own pickers (D258). A question with buttons is a card in the launcher
/// (`questions`), never a dialog.
#[derive(Clone, Debug, PartialEq)]
pub enum DialogRequest {
    PickFiles {
        title: String,
        filters: Vec<Filter>,
        multiple: bool,
    },
    PickFolders {
        title: String,
        multiple: bool,
    },
    SaveFile {
        title: String,
        file_name: Option<String>,
        filters: Vec<Filter>,
    },
}

/// What the person answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DialogAnswer {
    /// What was chosen, empty when cancelled.
    Paths(Vec<PathBuf>),
}

impl DialogRequest {
    /// A picker for one existing file of the kinds `filter` names.
    pub fn pick_file(title: &str, filter: &str, extensions: &[&str]) -> DialogRequest {
        DialogRequest::PickFiles {
            title: title.to_string(),
            filters: vec![Filter::of(filter, extensions)],
            multiple: false,
        }
    }

    /// A picker for one existing folder.
    pub fn pick_folder(title: &str) -> DialogRequest {
        DialogRequest::PickFolders {
            title: title.to_string(),
            multiple: false,
        }
    }

    /// A picker for where to write a new file, `file_name` offered.
    pub fn save_file(title: &str, file_name: &str, filter: &str, extensions: &[&str]) -> DialogRequest {
        DialogRequest::SaveFile {
            title: title.to_string(),
            file_name: Some(file_name.to_string()),
            filters: vec![Filter::of(filter, extensions)],
        }
    }
}

impl Filter {
    pub fn of(name: &str, extensions: &[&str]) -> Filter {
        Filter {
            name: name.to_string(),
            extensions: extensions.iter().map(|one| one.to_string()).collect(),
        }
    }
}

impl DialogAnswer {
    /// What a picker chose, nothing when it was cancelled.
    pub fn paths(self) -> Vec<PathBuf> {
        match self {
            DialogAnswer::Paths(paths) => paths,
        }
    }

    /// The one path a single picker chose.
    pub fn path(self) -> Option<PathBuf> {
        self.paths().into_iter().next()
    }
}

impl DialogRequest {
    /// What the person answered by cancelling: nothing chosen.
    pub fn cancelled(&self) -> DialogAnswer {
        DialogAnswer::Paths(Vec::new())
    }
}

/// Shows a picker, and waits for the answer on the calling thread.
///
/// For code that is not async, on a thread that may wait; async code awaits
/// [`crate::pickers::pick`] itself. The presenter answers on the UI thread, so asked
/// from there the answer could never come: it is then cancelled at once,
/// without asking, and said in the log.
pub fn ask_and_wait(core: &'static crate::core::Core, request: DialogRequest) -> DialogAnswer {
    let cancelled = request.cancelled();
    if crate::main_thread::is_marked() {
        crate::say!("a dialog was asked for and waited on from the UI thread, which answers it, so it was cancelled without asking");
        return cancelled;
    }
    core.wait(core.shell.dialog(request)).unwrap_or(cancelled)
}

/// A dialog's answer, arriving later.
pub type DialogFuture = Pin<Box<dyn Future<Output = DialogAnswer> + Send + 'static>>;

/// The presenter's word that a window is off the screen, arriving later.
///
/// Dropping it does not stop the window going away; it only stops waiting.
pub type PutAway = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;

/// Work for the UI thread.
pub type MainJob = Box<dyn FnOnce() + Send + 'static>;

/// What the brain asks of the presenter. Every method may be called from any thread.
pub trait Shell: Send + Sync {
    fn summon(&self, request: Summon);
    /// Puts the launcher away. The answer arrives once it is hidden and,
    /// for [`Dismiss::Restore`], the window in front before it has the focus
    /// back, for a caller about to type into that window.
    fn dismiss(&self, how: Dismiss) -> PutAway;
    fn visible(&self, window: Window) -> bool;
    fn anything_visible(&self) -> bool;
    /// The launcher's window handle, for monitor lookups and foreground checks.
    fn launcher_hwnd(&self) -> Option<isize>;
    /// Every window handle the presenter owns, so a picker never offers Flashrail itself.
    fn own_windows(&self) -> Vec<isize>;
    /// Applies the size, then re-centres on the launcher's monitor.
    fn resize_launcher(&self, size: LauncherSize);
    fn restyle(&self, look: Look);
    /// Gives the launcher the keyboard back if it is shown. The brain lets go
    /// of the capture hold in a job it queues behind this, so the presenter
    /// runs this before any job queued after it.
    fn refocus_launcher(&self);
    /// Brings the launcher in front and gives it the keyboard if it is shown but not the active
    /// window, as the presenter's own activation state reads on its UI thread (never
    /// `GetForegroundWindow`, which still names a window that has just been told it is
    /// inactive): a shown launcher left behind another window, with dismissal on focus loss off.
    /// An active launcher is left as it is.
    fn forward_launcher(&self);
    /// Shows the tray menu at a screen point.
    fn tray_menu(&self, at: (i32, i32));
    /// Whether [`Shell::open`] would draw `window`; asked before anything is done.
    fn can_open(&self, window: Window) -> bool;
    /// Shows `window` at `route`, building it when it is not open. A window
    /// already open is given the route again, so it reads what it shows afresh.
    fn open(&self, window: Window, route: &str) -> Result<(), NotNative>;
    /// Takes `window` off the screen, kept for its next open. The answer
    /// arrives once the screen no longer shows it, for a caller about to read
    /// the screen; a window that is not open is answered at once.
    fn put_away(&self, window: Window) -> PutAway;
    fn dialog(&self, request: DialogRequest) -> DialogFuture;
    /// Runs `job` on the UI thread, never inside the caller, even on the UI thread.
    fn run_on_main(&self, job: MainJob);
    fn exit(&self, code: i32);
    fn restart(&self);
}

/// One call [`FakeShell`] saw.
#[derive(Clone, Debug, PartialEq)]
pub enum Call {
    Summon(Summon),
    Dismiss(Dismiss),
    Visible(Window),
    AnythingVisible,
    LauncherHwnd,
    OwnWindows,
    ResizeLauncher(LauncherSize),
    Restyle(Look),
    RefocusLauncher,
    ForwardLauncher,
    TrayMenu((i32, i32)),
    CanOpen(Window),
    Open(Window, String),
    PutAway(Window),
    Dialog(DialogRequest),
    RunOnMain,
    Exit(i32),
    Restart,
}

/// An answer [`FakeShell`] gives the next dialog: at once, or when its case sends it.
enum Queued {
    Now(DialogAnswer),
    Later(tokio::sync::oneshot::Receiver<DialogAnswer>),
}

/// A [`Shell`] that records every call and answers from what it was told.
#[derive(Default)]
pub struct FakeShell {
    calls: Mutex<Vec<Call>>,
    visible: Mutex<Vec<Window>>,
    native: Mutex<Vec<Window>>,
    launcher: Mutex<Option<isize>>,
    owned: Mutex<Vec<isize>>,
    answers: Mutex<Vec<Queued>>,
    jobs: Mutex<Vec<MainJob>>,
    /// The dismissals not yet carried out: each is answered by the next [`FakeShell::run_pending`].
    put_aways: Mutex<Vec<tokio::sync::oneshot::Sender<()>>>,
    /// Calls are not kept: a cycle gate's own record would be the growth it reads.
    quiet: std::sync::atomic::AtomicBool,
}

impl FakeShell {
    /// Draws nothing natively and shows nothing.
    pub fn new() -> FakeShell {
        FakeShell::default()
    }

    /// Every call so far, in order.
    pub fn calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// Forgets the calls so far.
    pub fn clear(&self) {
        self.calls.lock().unwrap_or_else(|p| p.into_inner()).clear();
    }

    /// Says `window` is on screen from now on.
    pub fn show(&self, window: Window) {
        let mut visible = self.visible.lock().unwrap_or_else(|p| p.into_inner());
        if !visible.contains(&window) {
            visible.push(window);
        }
    }

    pub fn hide(&self, window: Window) {
        self.visible
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|w| *w != window);
    }

    /// Says `window` can be drawn natively from now on.
    pub fn draws(&self, window: Window) {
        self.native.lock().unwrap_or_else(|p| p.into_inner()).push(window);
    }

    /// Says which window handle is the launcher's and which handles Flashrail owns.
    pub fn own(&self, launcher: Option<isize>, windows: Vec<isize>) {
        *self.launcher.lock().unwrap_or_else(|p| p.into_inner()) = launcher;
        *self.owned.lock().unwrap_or_else(|p| p.into_inner()) = windows;
    }

    /// Queues the answer the next dialog gets. Without one a dialog is cancelled.
    pub fn answer(&self, answer: DialogAnswer) {
        self.answers
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(Queued::Now(answer));
    }

    /// Queues an answer the next dialog waits for: it stays open until the case sends it, and
    /// answers cancelled if the sender is dropped.
    pub fn answer_later(&self) -> tokio::sync::oneshot::Sender<DialogAnswer> {
        let (send, later) = tokio::sync::oneshot::channel();
        self.answers
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(Queued::Later(later));
        send
    }

    /// Runs the queued UI-thread jobs, in order, on the calling thread, then
    /// answers every dismissal asked for so far, as a presenter's drain does.
    /// Returns how many jobs ran.
    pub fn run_pending(&self) -> usize {
        let jobs = std::mem::take(&mut *self.jobs.lock().unwrap_or_else(|p| p.into_inner()));
        let count = jobs.len();
        for job in jobs {
            job();
        }
        let put_away = std::mem::take(&mut *self.put_aways.lock().unwrap_or_else(|p| p.into_inner()));
        for done in put_away {
            let _ = done.send(());
        }
        count
    }

    fn record(&self, call: Call) {
        if self.quiet.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        self.calls.lock().unwrap_or_else(|p| p.into_inner()).push(call);
    }

    /// Keeps no more calls from now on, for a case that counts what the core holds over many
    /// cycles: every call kept is about 200 bytes the core does not hold.
    pub fn keep_no_calls(&self) {
        self.quiet.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

impl Shell for FakeShell {
    fn summon(&self, request: Summon) {
        self.record(Call::Summon(request));
    }

    fn dismiss(&self, how: Dismiss) -> PutAway {
        self.record(Call::Dismiss(how));
        let (done, put_away) = tokio::sync::oneshot::channel();
        self.put_aways
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(done);
        Box::pin(async move {
            let _ = put_away.await;
        })
    }

    fn visible(&self, window: Window) -> bool {
        self.record(Call::Visible(window));
        self.visible
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .contains(&window)
    }

    fn anything_visible(&self) -> bool {
        self.record(Call::AnythingVisible);
        !self.visible.lock().unwrap_or_else(|p| p.into_inner()).is_empty()
    }

    fn launcher_hwnd(&self) -> Option<isize> {
        self.record(Call::LauncherHwnd);
        *self.launcher.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn own_windows(&self) -> Vec<isize> {
        self.record(Call::OwnWindows);
        self.owned.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    fn resize_launcher(&self, size: LauncherSize) {
        self.record(Call::ResizeLauncher(size));
    }

    fn restyle(&self, look: Look) {
        self.record(Call::Restyle(look));
    }

    fn refocus_launcher(&self) {
        self.record(Call::RefocusLauncher);
    }

    fn forward_launcher(&self) {
        self.record(Call::ForwardLauncher);
    }

    fn tray_menu(&self, at: (i32, i32)) {
        self.record(Call::TrayMenu(at));
    }

    fn can_open(&self, window: Window) -> bool {
        self.record(Call::CanOpen(window));
        self.native
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .contains(&window)
    }

    fn open(&self, window: Window, route: &str) -> Result<(), NotNative> {
        self.record(Call::Open(window, route.to_string()));
        let native = self
            .native
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .contains(&window);
        if native {
            Ok(())
        } else {
            Err(NotNative(window))
        }
    }

    fn put_away(&self, window: Window) -> PutAway {
        self.record(Call::PutAway(window));
        self.hide(window);
        Box::pin(std::future::ready(()))
    }

    fn dialog(&self, request: DialogRequest) -> DialogFuture {
        let cancelled = request.cancelled();
        self.record(Call::Dialog(request));
        let mut answers = self.answers.lock().unwrap_or_else(|p| p.into_inner());
        let queued = if answers.is_empty() {
            Queued::Now(cancelled.clone())
        } else {
            answers.remove(0)
        };
        Box::pin(async move {
            match queued {
                Queued::Now(answer) => answer,
                Queued::Later(later) => later.await.unwrap_or(cancelled),
            }
        })
    }

    fn run_on_main(&self, job: MainJob) {
        self.record(Call::RunOnMain);
        self.jobs.lock().unwrap_or_else(|p| p.into_inner()).push(job);
    }

    fn exit(&self, code: i32) {
        self.record(Call::Exit(code));
    }

    fn restart(&self) {
        self.record(Call::Restart);
    }
}
