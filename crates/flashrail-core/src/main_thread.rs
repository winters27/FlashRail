//! Values that may only be touched on the thread that made them, and the mark on the UI thread.
//!
//! The tray icon holds `Rc<RefCell<..>>` and the hotkey manager a raw window
//! handle, so neither is `Send`, and neither can sit in a shared `Core` as it
//! is. [`OnMain`] makes one shareable by checking the thread on every access:
//! the owning thread gets the value, any other thread gets an error and has to
//! ask the presenter to run its work there. Dropped on another thread it is
//! leaked with a log line, because running the value's own drop there is the
//! one thing it cannot survive.

use std::cell::Cell;
use std::mem::ManuallyDrop;
use std::thread::ThreadId;

/// An access from a thread that does not own the value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotMainThread;

impl std::fmt::Display for NotMainThread {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("this belongs to the main thread and was reached from another")
    }
}

impl std::error::Error for NotMainThread {}

/// A value usable only on the thread that created it.
pub struct OnMain<T> {
    owner: ThreadId,
    value: ManuallyDrop<T>,
}

// SAFETY: every access to `value` is behind a check that the caller is the
// owning thread, and `Drop` runs the value's drop only on that thread, so the
// value is never touched from two threads.
unsafe impl<T> Send for OnMain<T> {}
unsafe impl<T> Sync for OnMain<T> {}

impl<T> OnMain<T> {
    /// Wraps `value`, owned by the calling thread.
    pub fn new(value: T) -> OnMain<T> {
        OnMain {
            owner: std::thread::current().id(),
            value: ManuallyDrop::new(value),
        }
    }

    /// Whether the calling thread owns the value.
    pub fn here(&self) -> bool {
        std::thread::current().id() == self.owner
    }

    pub fn get(&self) -> Result<&T, NotMainThread> {
        if self.here() {
            Ok(&self.value)
        } else {
            Err(NotMainThread)
        }
    }

    pub fn get_mut(&mut self) -> Result<&mut T, NotMainThread> {
        if self.here() {
            Ok(&mut self.value)
        } else {
            Err(NotMainThread)
        }
    }
}

impl<T> Drop for OnMain<T> {
    fn drop(&mut self) {
        if self.here() {
            // SAFETY: dropped once, here, on the owning thread.
            unsafe { ManuallyDrop::drop(&mut self.value) };
        } else {
            crate::say!(
                "a main-thread value was dropped on another thread and was leaked instead"
            );
        }
    }
}

thread_local! {
    static MARKED: Cell<bool> = const { Cell::new(false) };
}

/// Marks the calling thread as the UI thread. Called once by the app at start.
///
/// COM work that pumps messages refuses to run on the marked thread, because
/// a modal COM wait there would dispatch the UI's messages in the middle of
/// one of its updates.
pub fn mark() {
    MARKED.with(|m| m.set(true));
}

/// Whether the calling thread is the marked UI thread.
pub fn is_marked() -> bool {
    MARKED.with(Cell::get)
}
