//! COM on the brain's own threads: what each call costs in initialisations,
//! and that the order of an icon and a virtual-desktop call cannot leave a
//! thread in the wrong apartment.
//!
//! A binary of its own: every case puts its thread into, and out of, an
//! apartment, and runs on a thread it spawned so no other test's thread is
//! touched.

#![cfg(windows)]

use windows::Win32::System::Com::{
    CoGetApartmentType, APTTYPE, APTTYPEQUALIFIER, APTTYPEQUALIFIER_IMPLICIT_MTA, APTTYPE_MTA,
    APTTYPE_STA,
};

/// The apartment the calling thread entered, `None` when it entered none.
///
/// A thread that entered none reads as an implicit member of the
/// multithreaded apartment once any other thread of the process has joined
/// it and stayed (a virtual-desktop call does, for good), so that reads as
/// none too.
fn apartment() -> Option<APTTYPE> {
    let mut kind = APTTYPE::default();
    let mut qualifier = APTTYPEQUALIFIER::default();
    // SAFETY: two out-parameters.
    unsafe { CoGetApartmentType(&mut kind, &mut qualifier) }
        .ok()
        .filter(|()| qualifier != APTTYPEQUALIFIER_IMPLICIT_MTA)
        .map(|()| kind)
}

fn on_a_thread<T: Send + 'static>(body: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::spawn(body).join().expect("the case's thread")
}

const ICON: &str = r"C:\Windows\explorer.exe";

/// A warm icon extraction enters its apartment once and leaves it; a warm
/// virtual-desktop call enters none after its first.
#[test]
fn initialisations_per_call() {
    on_a_thread(|| {
        // A cache of its own for each extraction, so each one extracts.
        let extract = || sill_core::icons::Icons::new(None).data_uri(ICON);
        assert!(extract().is_some(), "explorer.exe has an icon");
        let first = sill_core::com::initialised();
        assert!(extract().is_some());
        assert_eq!(
            sill_core::com::initialised() - first,
            1,
            "a warm extraction initialised other than once"
        );
        assert_eq!(apartment(), None, "the extraction left its apartment behind");

        let _ = sill_core::desktops::on_current(0);
        let warm = sill_core::com::initialised();
        let _ = sill_core::desktops::on_current(0);
        assert_eq!(
            sill_core::com::initialised() - warm,
            0,
            "a warm virtual-desktop call initialised again"
        );
    });
}

/// An icon first, then the virtual desktops: the second runs multithreaded.
#[test]
fn an_icon_then_the_desktops() {
    let after = on_a_thread(|| {
        let _ = sill_core::icons::Icons::new(None).data_uri(ICON);
        let _ = sill_core::desktops::on_current(0);
        apartment()
    });
    assert_eq!(after, Some(APTTYPE_MTA));
}

/// The virtual desktops first, then an icon: the extraction runs where the
/// desktops left the thread, and leaves it there.
#[test]
fn the_desktops_then_an_icon() {
    let (during, after) = on_a_thread(|| {
        let _ = sill_core::desktops::on_current(0);
        let during = apartment();
        let _ = sill_core::icons::Icons::new(None).data_uri(ICON);
        (during, apartment())
    });
    assert_eq!(during, Some(APTTYPE_MTA));
    assert_eq!(after, Some(APTTYPE_MTA), "the extraction changed the thread's apartment");
}

/// On the marked UI thread nothing is made, and off it the same call makes the object.
#[test]
fn nothing_is_made_on_the_ui_thread() {
    use windows::Win32::Media::Audio::{IMMDeviceEnumerator, MMDeviceEnumerator};
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED};

    let (marked, unmarked) = on_a_thread(|| {
        // SAFETY: entered and left on this thread around the two calls.
        let entered = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
        let unmarked =
            sill_core::com::create::<IMMDeviceEnumerator>(&MMDeviceEnumerator, CLSCTX_ALL).is_ok();
        sill_core::main_thread::mark();
        let marked = sill_core::com::create::<IMMDeviceEnumerator>(&MMDeviceEnumerator, CLSCTX_ALL)
            .err()
            .map(|err| err.code());
        if entered {
            // SAFETY: matches the initialise above, on the same thread.
            unsafe { CoUninitialize() };
        }
        (marked, unmarked)
    });
    assert!(unmarked, "off the UI thread the enumerator is made");
    assert_eq!(marked, Some(sill_core::com::REFUSED));
}

/// On the marked UI thread the virtual-desktop and UI Automation helpers refuse
/// before entering any apartment, so the thread stays as it was.
#[test]
fn the_helpers_refuse_on_the_ui_thread() {
    let (answer, after) = on_a_thread(|| {
        sill_core::main_thread::mark();
        let answer = sill_core::desktops::on_current(0);
        (answer, apartment())
    });
    assert_eq!(answer, None);
    assert_eq!(after, None, "the refused call entered an apartment");
}

/// An extraction on a thread with no apartment enters a single-threaded one for
/// itself only.
#[test]
fn an_extraction_leaves_no_apartment() {
    let after = on_a_thread(|| {
        assert_eq!(apartment(), None);
        let _ = sill_core::icons::Icons::new(None).data_uri(ICON);
        apartment()
    });
    assert_ne!(after, Some(APTTYPE_STA), "the extraction left the thread single-threaded");
    assert_eq!(after, None);
}
