//! The innermost wrapper of every Flashrail callback on the UI thread.
//!
//! A panic in a callback is caught here, before it unwinds into GPUI's frames
//! or out of a Windows procedure (which would abort the process). What follows
//! is one path, never an error state: the panic hook has already written its
//! record; the caught path given to [`install`] logs the place, starts a
//! watchdog, stops the brain, lets the supervisor have the last
//! acknowledgements, closes the log and ends the process with 76, which the
//! supervisor answers with a fresh app.
//!
//! With no path installed (a test of one module), the panic goes on unwinding
//! as it would have, so the test sees it.

use std::cell::Cell;
use std::future::Future;
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::pin::Pin;
use std::sync::OnceLock;
use std::task::{Context, Poll};

thread_local! {
    /// How many guards this thread is inside.
    static DEPTH: Cell<u32> = const { Cell::new(0) };
}

/// The path a caught panic takes. It ends the process.
pub type Caught = Box<dyn Fn(&'static str) + Send + Sync>;

static CAUGHT: OnceLock<Caught> = OnceLock::new();

/// Sets the path a caught panic takes, once, at start.
pub fn install(caught: Caught) {
    let _ = CAUGHT.set(caught);
}

/// How many guards the calling thread is inside: 0 outside every callback.
pub fn depth() -> u32 {
    DEPTH.with(Cell::get)
}

/// Runs `f`, the body of a callback reached from `place`, and answers what it
/// answered. A panic in it takes the caught path, which does not return.
pub fn guard<R>(place: &'static str, f: impl FnOnce() -> R) -> R {
    DEPTH.with(|depth| depth.set(depth.get() + 1));
    let ran = catch_unwind(AssertUnwindSafe(f));
    DEPTH.with(|depth| depth.set(depth.get() - 1));
    match ran {
        Ok(answer) => answer,
        Err(panic) => match CAUGHT.get() {
            Some(caught) => {
                caught(place);
                // The caught path ends the process; should it ever return, the
                // panic goes on, so nothing runs on as if it had not happened.
                resume_unwind(panic)
            }
            None => resume_unwind(panic),
        },
    }
}

/// `future`, the body of an async callback reached from `place`, with every poll of it run
/// inside the guard: a panic in any of its stretches between awaits takes the caught path, as
/// one in a sync callback does.
pub fn polled<F: Future>(place: &'static str, future: F) -> Polled<F> {
    Polled { place, future }
}

/// See [`polled`].
pub struct Polled<F> {
    place: &'static str,
    future: F,
}

impl<F: Future> Future for Polled<F> {
    type Output = F::Output;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<F::Output> {
        // SAFETY: `future` is never moved out of the pinned value; it is only polled in place.
        let this = unsafe { self.get_unchecked_mut() };
        let place = this.place;
        // SAFETY: as above, the field stays where the pin put it.
        let future = unsafe { Pin::new_unchecked(&mut this.future) };
        guard(place, || future.poll(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_callback_that_returns_answers_through_the_guard_and_leaves_no_depth() {
        assert_eq!(depth(), 0);
        assert_eq!(guard("a test", || depth()), 1);
        assert_eq!(depth(), 0);
    }

    #[test]
    fn every_poll_of_a_polled_future_runs_inside_the_guard() {
        struct Depths(u32);
        impl Future for Depths {
            type Output = u32;
            fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<u32> {
                if self.0 == 0 {
                    self.0 = depth();
                    cx.waker().wake_by_ref();
                    return Poll::Pending;
                }
                Poll::Ready(self.0 + depth())
            }
        }
        let mut polled = std::pin::pin!(polled("a test", Depths(0)));
        let waker = std::task::Waker::noop();
        let mut cx = Context::from_waker(waker);
        assert!(polled.as_mut().poll(&mut cx).is_pending());
        assert_eq!(
            polled.as_mut().poll(&mut cx),
            Poll::Ready(2),
            "a poll ran outside the guard"
        );
        assert_eq!(depth(), 0);
    }

    #[test]
    fn with_no_path_installed_a_panic_goes_on_and_the_depth_is_put_back() {
        let ran = std::panic::catch_unwind(|| guard("a test", || panic!("on purpose")));
        assert!(ran.is_err());
        assert_eq!(depth(), 0);
    }
}
