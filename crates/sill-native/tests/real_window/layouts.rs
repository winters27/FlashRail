//! The session's keyboard layouts, for the case that types with the German one.
//!
//! Windows keeps one list of loaded layouts for the session: `LoadKeyboardLayoutW` adds to it and
//! `UnloadKeyboardLayout` takes away, whichever process calls them, and a process that ends
//! leaves what it loaded behind. So the case reads the list before and after its run, and
//! anything the run left loaded is unloaded here.

use windows::core::HSTRING;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ActivateKeyboardLayout, GetKeyboardLayout, GetKeyboardLayoutList, LoadKeyboardLayoutW,
    UnloadKeyboardLayout, ACTIVATE_KEYBOARD_LAYOUT_FLAGS, HKL, KLF_NOTELLSHELL,
};

/// The German (Germany) layout.
pub const GERMAN: &str = "00000407";

fn hkl(layout: isize) -> HKL {
    HKL(layout as *mut core::ffi::c_void)
}

/// The session's loaded layouts, in order of their handles.
pub fn list() -> Vec<isize> {
    // SAFETY: a count, then a read into a buffer of that many.
    let count = unsafe { GetKeyboardLayoutList(None) }.max(0) as usize;
    let mut layouts = vec![HKL(std::ptr::null_mut()); count];
    // SAFETY: as above; the buffer is this frame's.
    let read = unsafe { GetKeyboardLayoutList(Some(&mut layouts)) }.max(0) as usize;
    let mut ids: Vec<isize> = layouts[..read.min(count)]
        .iter()
        .map(|layout| layout.0 as isize)
        .collect();
    ids.sort_unstable();
    ids
}

/// The layout this thread types with.
pub fn active() -> isize {
    // SAFETY: takes the calling thread's id (0) and answers its layout.
    unsafe { GetKeyboardLayout(0) }.0 as isize
}

/// Loads the layout `id` for the session without telling the shell, and answers it and whether
/// the session held it already (the person's own, never to be unloaded).
pub fn load(id: &str) -> (isize, bool) {
    let before = list();
    // SAFETY: a layout id the call only reads.
    let layout = unsafe { LoadKeyboardLayoutW(&HSTRING::from(id), KLF_NOTELLSHELL) }
        .unwrap_or_else(|why| panic!("the layout {id} did not load: {why}"));
    let layout = layout.0 as isize;
    (layout, before.contains(&layout))
}

/// Makes `layout` the one this thread types with, and answers the one it had.
pub fn activate(layout: isize) -> isize {
    // SAFETY: a layout handle the session holds.
    unsafe { ActivateKeyboardLayout(hkl(layout), ACTIVATE_KEYBOARD_LAYOUT_FLAGS(0)) }
        .unwrap_or_else(|why| panic!("the layout {layout:#x} could not be made active: {why}"))
        .0 as isize
}

/// Unloads `layout` from the session.
pub fn unload(layout: isize) -> Result<(), String> {
    // SAFETY: a layout handle; a wrong one is refused with an error.
    unsafe { UnloadKeyboardLayout(hkl(layout)) }.map_err(|why| format!("{layout:#x}: {why}"))
}

/// Unloads every layout the session holds now that `before` did not, and answers each with
/// what its unload came to.
pub fn put_back(before: &[isize]) -> Vec<(isize, Result<(), String>)> {
    list()
        .into_iter()
        .filter(|layout| !before.contains(layout))
        .map(|layout| (layout, unload(layout)))
        .collect()
}
