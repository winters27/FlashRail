//! COM objects, made in one place, and never on the UI thread.
//!
//! A COM call from a single-threaded apartment that waits on another
//! process pumps that thread's messages while it waits. On the UI thread
//! that dispatches the window's own messages in the middle of whatever the UI
//! was doing, which is a re-entrancy nobody wrote code for. So every object
//! the brain makes goes through [`create`], which refuses on the thread the
//! app marked as the UI thread, whoever the caller is: a rule over the source
//! keeps `CoCreateInstance` out of every other file, and the refusal holds
//! however the caller came to be on that thread.
//!
//! [`initialised`] counts, per thread, the apartments the brain's scoped
//! helpers have entered, so a test can say how many initialisations a call
//! cost.

use std::cell::Cell;

use windows::core::{Interface, GUID};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX};

/// The trouble raised when COM is asked for on the UI thread.
pub const ON_UI_THREAD: &str = "com-on-ui-thread";

/// What a refused call answers: the call was made on the UI thread.
pub const REFUSED: windows::core::HRESULT =
    windows::Win32::Foundation::RPC_E_CANTCALLOUT_ININPUTSYNCCALL;

thread_local! {
    static INITIALISED: Cell<u64> = const { Cell::new(0) };
}

/// Makes the COM object `class`, off the UI thread.
///
/// On the marked UI thread nothing is made: the answer is [`REFUSED`], and
/// the refusal is logged with the class, since the caller's own message says
/// only that the call failed.
pub fn create<T: Interface>(class: &GUID, context: CLSCTX) -> windows::core::Result<T> {
    refuse_on_ui_thread(class)?;
    // SAFETY: the caller's thread is in an apartment (each caller enters
    // one first), and the object is made with no outer object.
    unsafe { CoCreateInstance(class, None, context) }
}

/// The refusal itself, for an entry point that reaches COM some other way.
pub fn refuse_on_ui_thread(what: &impl std::fmt::Debug) -> windows::core::Result<()> {
    if crate::main_thread::is_marked() {
        crate::say!("{ON_UI_THREAD}: refused {what:?} on the UI thread");
        return Err(windows::core::Error::from_hresult(REFUSED));
    }
    Ok(())
}

/// The same refusal for a WinRT entry point, which every one starts with.
///
/// Activating a WinRT object and waiting on one of its operations pumps the
/// calling thread's messages as a COM wait does, so on the UI thread it would
/// dispatch the window's messages in the middle of an update. `what` names the
/// feature for the log and for the error the caller hands on.
pub fn winrt(what: &str) -> Result<(), String> {
    if crate::main_thread::is_marked() {
        crate::say!("{ON_UI_THREAD}: refused {what} on the UI thread");
        return Err(format!("{what}: refused on the UI thread"));
    }
    Ok(())
}

/// Records that a scoped helper entered an apartment on this thread.
pub fn note_initialised() {
    INITIALISED.with(|count| count.set(count.get() + 1));
}

/// How many apartments the scoped helpers have entered on this thread.
pub fn initialised() -> u64 {
    INITIALISED.with(Cell::get)
}
