//! The session's keyboard layouts, for the case that types with the German one.
//!
//! Windows keeps one list of loaded layouts for the session: `LoadKeyboardLayoutW` adds to it and
//! `UnloadKeyboardLayout` takes away, whichever process calls them, and a process that ends
//! leaves what it loaded behind. So a run notes each layout it loads in a marker file before it
//! types with it, and whatever a noted layout the session still holds is unloaded by the case's
//! parent, by the next run, or by `native-real` before and after the suite: only what a run
//! loaded, never a layout the person added meanwhile.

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

/// The US (United States) layout.
pub const US: &str = "00000409";

/// Where a run notes each layout it loaded that the session did not hold, before it types with
/// it: a run that is killed cannot unload it, so the next run (and `native-real` before and
/// after the suite, through `--layouts-restore`) finds the note and does. Outside `target`, so
/// `cargo clean` cannot drop the note while the layout stays.
pub fn marker() -> std::path::PathBuf {
    let local = std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA");
    std::path::PathBuf::from(local)
        .join("flashrail-tests")
        .join("layout-loaded.txt")
}

/// The languages of the layouts the person's own settings load at sign-in
/// (`HKCU\Keyboard Layout\Preload`), each the low word of a layout handle.
fn persons_languages() -> Vec<isize> {
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
    let mut found = Vec::new();
    for at in 1..=32 {
        let mut text = [0u16; 16];
        let mut size = (text.len() * 2) as u32;
        // SAFETY: a read of one string value into a buffer this frame owns, its size given.
        let read = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                &HSTRING::from(r"Keyboard Layout\Preload"),
                &HSTRING::from(at.to_string()),
                RRF_RT_REG_SZ,
                None,
                Some(text.as_mut_ptr().cast()),
                Some(&mut size),
            )
        };
        if read.is_err() {
            break;
        }
        let id = String::from_utf16_lossy(&text[..(size as usize / 2).saturating_sub(1)]);
        if let Ok(id) = isize::from_str_radix(id.trim(), 16) {
            found.push(id & 0xFFFF);
        }
    }
    found
}

/// Loads the layout `id` for a run, as `load` does, and notes it in the marker unless the
/// session held it already.
pub fn load_for_run(id: &str) -> (isize, bool) {
    let (layout, held) = load(id);
    if !held {
        let path = marker();
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder).expect("the marker's folder");
        }
        let mut noted = std::fs::read_to_string(&path).unwrap_or_default();
        noted.push_str(&format!("{layout:x}\n"));
        std::fs::write(&path, noted).expect("the layout's note is written");
    }
    (layout, held)
}

/// Unloads `layout`, loaded by `load_for_run`, and takes its note away.
pub fn unload_after_run(layout: isize) -> Result<(), String> {
    let unloaded = unload(layout);
    let path = marker();
    let kept: String = std::fs::read_to_string(&path)
        .unwrap_or_default()
        .lines()
        .filter(|line| isize::from_str_radix(line, 16).ok() != Some(layout))
        .map(|line| format!("{line}\n"))
        .collect();
    if kept.is_empty() {
        forget_marker(&path);
    } else {
        std::fs::write(&path, kept).map_err(|why| format!("the note: {why}"))?;
    }
    unloaded
}

/// Unloads each layout the marker notes that the session still holds, and removes the marker.
/// A noted layout whose language the person's own settings load at sign-in is left: they
/// added it since. A layout loaded since by a program is not told apart from the noted one.
/// Answers each with its unload.
pub fn restore() -> Vec<(isize, Result<(), String>)> {
    let path = marker();
    let Ok(noted) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    let held = list();
    let persons = persons_languages();
    let undone = noted
        .lines()
        .filter_map(|line| isize::from_str_radix(line.trim(), 16).ok())
        .filter(|layout| held.contains(layout))
        .filter(|layout| !persons.contains(&(layout & 0xFFFF)))
        .map(|layout| (layout, unload(layout)))
        .collect();
    forget_marker(&path);
    undone
}

/// Removes the marker, and its folder once nothing else is in it.
fn forget_marker(path: &std::path::Path) {
    let _ = std::fs::remove_file(path);
    if let Some(folder) = path.parent() {
        // Fails, and keeps the folder, while anything is left in it.
        let _ = std::fs::remove_dir(folder);
    }
}

/// A run killed after loading the German layout leaves it loaded and noted; the next restore
/// unloads it and the session's layouts read as before. The note is planted as a killed run
/// leaves it, and the restore is the one `native-real` runs, from this executable.
pub fn a_layout_a_killed_run_left_loaded_is_unloaded_by_the_next() {
    let before = list();
    let typing = active();
    let (german, held) = load_for_run(GERMAN);
    assert!(
        held || marker().exists(),
        "the German layout was loaded with no note"
    );
    let exe = std::env::current_exe().expect("this executable");
    let mut spec = flashrail_core::helper::Spec::person(exe.as_os_str());
    spec.arg("--layouts-restore");
    let restored = flashrail_core::helper::spawn_person(&spec)
        .expect("the restore starts")
        .wait()
        .expect("the restore runs");
    assert!(restored.success(), "the restore exited {restored}");
    if active() != typing {
        activate(typing);
    }
    let now = list();
    assert!(!marker().exists(), "the restore left its marker");
    if held {
        assert!(
            now.contains(&german),
            "the restore unloaded a layout the session held"
        );
    } else {
        assert_eq!(now, before, "the restore left the German layout loaded");
    }
}
