//! Return addresses named with dbghelp, from the executable's PDB: what the allocation notes, the
//! handle notes and the handle traces print. Included by both cycle gates' binaries by `#[path]`.

#![allow(dead_code)]

use std::sync::Once;

use windows::Win32::System::Diagnostics::Debug::{
    SymFromAddrW, SymInitializeW, SymSetOptions, SYMBOL_INFOW, SYMOPT_DEFERRED_LOADS,
    SYMOPT_UNDNAME,
};
use windows::Win32::System::Threading::GetCurrentProcess;

/// Frames of the allocator, the standard library and the runtime's plumbing, left out so a
/// stack begins at its owner.
const PLUMBING: &[&str] = &[
    "real_window::notes::note",
    "real_window::notes::impl$",
    "memory::notes::note",
    "memory::notes::impl$",
    "alloc::",
    "core::",
    "std::",
    "__rust",
    "hashbrown::",
    "RtlCaptureStackBackTrace",
];

/// The name of the code at `address`, or the address when dbghelp has none.
pub fn name_of(address: usize) -> String {
    static READY: Once = Once::new();
    // SAFETY: dbghelp initialised once for this process; the symbol buffer is sized for the
    // name length it is told.
    unsafe {
        READY.call_once(|| {
            SymSetOptions(SYMOPT_UNDNAME | SYMOPT_DEFERRED_LOADS);
            // The executable's own folder, where cargo puts its PDB beside it.
            let folder: Vec<u16> = std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(|dir| dir.as_os_str().to_owned()))
                .map(|dir| {
                    use std::os::windows::ffi::OsStrExt;
                    dir.encode_wide().chain([0]).collect()
                })
                .unwrap_or_else(|| vec![0]);
            let _ = SymInitializeW(
                GetCurrentProcess(),
                windows::core::PCWSTR(folder.as_ptr()),
                true,
            );
        });
        const LONGEST: usize = 512;
        let mut buffer = vec![0u64; (std::mem::size_of::<SYMBOL_INFOW>() + LONGEST * 2) / 8 + 1];
        let info = buffer.as_mut_ptr() as *mut SYMBOL_INFOW;
        (*info).SizeOfStruct = std::mem::size_of::<SYMBOL_INFOW>() as u32;
        (*info).MaxNameLen = LONGEST as u32;
        let mut displacement = 0u64;
        if SymFromAddrW(
            GetCurrentProcess(),
            address as u64,
            Some(&mut displacement),
            info,
        )
        .is_ok()
        {
            let length = ((*info).NameLen as usize).min(LONGEST);
            let name = std::slice::from_raw_parts((*info).Name.as_ptr(), length);
            return String::from_utf16_lossy(name);
        }
        format!("{address:#x}")
    }
}

/// What dbghelp loaded for the module holding `address`: its symbol type and PDB, for a message
/// that says why a frame was not named.
pub fn loaded_for(address: usize) -> String {
    use windows::Win32::System::Diagnostics::Debug::{SymGetModuleInfoW64, IMAGEHLP_MODULEW64};
    let _ = name_of(address);
    let mut info = IMAGEHLP_MODULEW64 {
        SizeOfStruct: std::mem::size_of::<IMAGEHLP_MODULEW64>() as u32,
        ..Default::default()
    };
    // SAFETY: a structure of the size it says, for this process.
    match unsafe { SymGetModuleInfoW64(GetCurrentProcess(), address as u64, &mut info) } {
        Ok(()) => {
            let end = info
                .LoadedPdbName
                .iter()
                .position(|unit| *unit == 0)
                .unwrap_or(0);
            format!(
                "symbols {:?} from {:?}",
                info.SymType,
                String::from_utf16_lossy(&info.LoadedPdbName[..end])
            )
        }
        Err(err) => format!("no module info: {err}"),
    }
}

/// `frames` named, innermost first, the plumbing left out; every frame when all are plumbing.
pub fn named(frames: &[usize]) -> Vec<String> {
    let all: Vec<String> = frames
        .iter()
        .copied()
        .filter(|frame| *frame != 0)
        .map(name_of)
        .collect();
    let owned: Vec<String> = all
        .iter()
        .filter(|name| !PLUMBING.iter().any(|skip| name.starts_with(skip)))
        .cloned()
        .collect();
    if owned.is_empty() {
        all
    } else {
        owned
    }
}
