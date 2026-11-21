//! What a panic leaves behind: where it was, what it said, and which thread it was on.
//!
//! The thread is part of the record because the supervisor's next start says
//! where the last app stopped, and "on the main thread" and "in the clipboard
//! watcher" are different faults with the same message.

/// One panic, read from the hook's argument.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Panic {
    /// `file:line:column`, or "an unknown place".
    pub at: String,
    /// The payload, whether it was a `&str` or a formatted `String`.
    pub said: String,
    /// The panicking thread's name.
    pub thread: String,
}

impl Panic {
    /// Reads `info` the way the standard library does: a payload is either
    /// kind of string, and a hook that reads only one loses the other's messages.
    pub fn from_info(info: &std::panic::PanicHookInfo<'_>) -> Panic {
        let said = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "no message".to_string());
        let at = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "an unknown place".to_string());
        Panic {
            at,
            said,
            thread: thread_name(),
        }
    }
}

/// The trouble the app raises when the app before it ended unexpectedly.
pub const CRASHED: &str = "crashed";

/// The app before this one ended unexpectedly, as the supervisor recorded its end
/// (`previous`, its exit code and how long it ran): a trouble the person can read, until
/// they have seen it or Flashrail quits cleanly.
pub fn restarted_after(core: &'static crate::core::Core, previous: &str) {
    crate::status::report(
        core,
        CRASHED,
        format!("Flashrail stopped unexpectedly and was started again ({previous})."),
        None,
    );
}

/// What the restart's notice says, withdrawn as it is handed over to be shown; `None` when
/// there is none.
pub fn notice_seen(core: &'static crate::core::Core) -> Option<String> {
    let message = core
        .status
        .all()
        .into_iter()
        .find(|trouble| trouble.id == CRASHED)?
        .message;
    crate::status::resolved(core, CRASHED);
    Some(message)
}

/// Flashrail is quitting cleanly: a restart's notice nobody saw is over too.
pub fn quitting(core: &'static crate::core::Core) {
    crate::status::resolved(core, CRASHED);
}

/// The calling thread's name, or its id when it has none.
pub fn thread_name() -> String {
    let current = std::thread::current();
    match current.name() {
        Some(name) => name.to_string(),
        None => format!("{:?}", current.id()),
    }
}
