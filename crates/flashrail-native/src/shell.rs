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

/// One request for the UI thread.
pub enum Command {
    /// Bring the launcher up, as `Shell::summon` asked.
    Summon(Summon),
    /// The brain dismissed the launcher, its dismissal already counted.
    Dismiss(Dismiss, Done),
    /// The launcher puts itself away, as Escape or a close would: the dismissal is counted here.
    Hide,
    /// The launcher lost the keyboard at this dismissal count. Posted by the window's subclass.
    Blur { stamp: u64 },
    /// The launcher's window `hwnd` is being destroyed. Posted by the window's subclass.
    Destroyed { hwnd: isize },
    /// Size the launcher, then centre it again on its screen.
    Resize(LauncherSize),
    /// Apply this look to the launcher.
    Restyle(Look),
    /// Give the launcher the keyboard back if it is shown.
    Refocus,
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
    /// A compact launcher's field went from empty to typed (`true`) or back: open the results
    /// downward from the bar, or close them up to it.
    Fold(bool),
}

impl std::fmt::Debug for Command {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Command::Summon(request) => write!(f, "Summon({request:?})"),
            Command::Dismiss(how, _) => write!(f, "Dismiss({how:?})"),
            Command::Hide => f.write_str("Hide"),
            Command::Blur { stamp } => write!(f, "Blur {{ stamp: {stamp} }}"),
            Command::Destroyed { hwnd } => write!(f, "Destroyed {{ hwnd: {hwnd:#x} }}"),
            Command::Resize(size) => write!(f, "Resize({size:?})"),
            Command::Restyle(look) => write!(f, "Restyle({look:?})"),
            Command::Refocus => f.write_str("Refocus"),
            Command::TrayMenu(at) => write!(f, "TrayMenu({at:?})"),
            Command::Job(_) => f.write_str("Job"),
            Command::Dialog(request, _) => write!(f, "Dialog({request:?})"),
            Command::Quit { restart } => write!(f, "Quit {{ restart: {restart} }}"),
            Command::Trim(level) => write!(f, "Trim({level:?})"),
            Command::PressureOver => f.write_str("PressureOver"),
            Command::Fold(open) => write!(f, "Fold({open})"),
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

/// The presenter's side of every request the brain makes.
pub struct NativeShell {
    send: Sender,
    /// The launcher's HWND, 0 while it has no window.
    launcher: AtomicIsize,
}

impl NativeShell {
    pub fn new(send: Sender) -> NativeShell {
        NativeShell {
            send,
            launcher: AtomicIsize::new(0),
        }
    }

    /// Records the launcher's window, or that it has none (0).
    pub fn set_launcher(&self, hwnd: isize) {
        self.launcher.store(hwnd, Ordering::SeqCst);
    }

    fn launcher(&self) -> Option<isize> {
        let hwnd = self.launcher.load(Ordering::SeqCst);
        (hwnd != 0).then_some(hwnd)
    }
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
            // No other window is drawn natively yet, so none is on the screen.
            _ => false,
        }
    }

    fn anything_visible(&self) -> bool {
        self.visible(Window::Launcher)
    }

    fn launcher_hwnd(&self) -> Option<isize> {
        self.launcher()
    }

    fn own_windows(&self) -> Vec<isize> {
        self.launcher().into_iter().collect()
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

    fn tray_menu(&self, at: (i32, i32)) {
        self.send.send(Command::TrayMenu(at));
    }

    fn can_open(&self, _window: Window) -> bool {
        false
    }

    fn open(&self, window: Window, _route: &str) -> Result<(), NotNative> {
        Err(NotNative(window))
    }

    fn put_away(&self, _window: Window) -> PutAway {
        // Nothing but the launcher is drawn, and it is put away by `dismiss`.
        Box::pin(std::future::ready(()))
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
}
