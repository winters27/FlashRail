//! The multithreaded apartment outlives the threads that joined it once a WinRT entry point
//! has run.
//!
//! A binary of its own: the case needs a process in which exactly one thread has joined the
//! apartment, which no binary whose other cases enter apartments can promise.

#![cfg(windows)]

use windows::Win32::System::Com::{
    CoGetApartmentType, CoInitializeEx, APTTYPE, APTTYPEQUALIFIER, COINIT_MULTITHREADED,
};

/// Whether this thread, which entered no apartment, can reach the multithreaded one.
fn reaches_the_apartment() -> bool {
    let mut kind = APTTYPE::default();
    let mut qualifier = APTTYPEQUALIFIER::default();
    // SAFETY: two out-parameters.
    unsafe { CoGetApartmentType(&mut kind, &mut qualifier) }.is_ok()
}

/// A WinRT call runs on a thread that entered no apartment, so what it makes lives in the
/// implicit one. A thread that joined the apartment and ends without leaving it (as a
/// virtual-desktop call's thread does) must not take the apartment away from it: COM tears it
/// down when its last explicit member goes, and a recognition still running in it crashed.
#[test]
fn a_thread_that_leaves_the_apartment_does_not_take_it_from_winrt() {
    let (joined, has_joined) = std::sync::mpsc::channel();
    let (end, ending) = std::sync::mpsc::channel::<()>();
    let member = std::thread::spawn(move || {
        // SAFETY: enters this thread's apartment and, like the virtual desktops, never leaves.
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        joined.send(()).expect("the case waits");
        let _ = ending.recv();
    });
    has_joined.recv().expect("the member joined");
    assert!(
        reaches_the_apartment(),
        "with a member in it, this thread should reach the apartment"
    );

    assert_eq!(flashrail_core::com::winrt("a case's call"), Ok(()));

    drop(end);
    member.join().expect("the member ends");
    assert!(
        reaches_the_apartment(),
        "the apartment went with the last thread that joined it"
    );
}
