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

/// The calling thread's name, or its id when it has none.
pub fn thread_name() -> String {
    let current = std::thread::current();
    match current.name() {
        Some(name) => name.to_string(),
        None => format!("{:?}", current.id()),
    }
}
