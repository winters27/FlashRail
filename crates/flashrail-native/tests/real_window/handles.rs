//! The kernel handles this process holds, counted by type, for a cycle case whose count moved:
//! the types two readings disagree on say whose the handles are.
//!
//! Every value from 4 up is asked whether it is a handle (`GetHandleInformation`); the type
//! comes from `NtQueryObject`, which answers it from the handle table without touching the
//! object, so it never waits on a pipe or a driver.

use std::collections::BTreeMap;

use windows::Win32::Foundation::{GetHandleInformation, HANDLE};

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQueryObject(
        handle: HANDLE,
        class: u32,
        info: *mut core::ffi::c_void,
        length: u32,
        returned: *mut u32,
    ) -> i32;
}

/// `OBJECT_INFORMATION_CLASS`'s type entry.
const TYPE: u32 = 2;
/// The highest handle value asked about: far past the few thousand this process holds.
const HIGHEST: usize = 0x4_0000;

/// The type of `handle`, as `NtQueryObject` names it.
fn type_of(handle: HANDLE) -> Option<String> {
    #[repr(C)]
    struct UnicodeString {
        length: u16,
        maximum: u16,
        buffer: *const u16,
    }
    let mut buffer = vec![0u64; 512];
    let mut returned = 0u32;
    // SAFETY: a buffer of the length given, and a handle of this process.
    let status = unsafe {
        NtQueryObject(
            handle,
            TYPE,
            buffer.as_mut_ptr().cast(),
            (buffer.len() * 8) as u32,
            &mut returned,
        )
    };
    if status < 0 {
        return None;
    }
    // SAFETY: the buffer is 8-aligned and NtQueryObject wrote a UNICODE_STRING at its head,
    // whose characters lie inside the same buffer.
    unsafe {
        let name = &*(buffer.as_ptr() as *const UnicodeString);
        if name.buffer.is_null() {
            return None;
        }
        Some(String::from_utf16_lossy(std::slice::from_raw_parts(
            name.buffer,
            usize::from(name.length) / 2,
        )))
    }
}

/// The type a thread handle is counted under: `Thread` for a thread with a name (every thread
/// Flashrail and its runtimes start is named), `Thread, unnamed` for the rest, which are
/// Windows' thread pool workers and the GPU driver's.
fn named_or_not(handle: HANDLE, kind: String) -> String {
    if kind != "Thread" {
        return kind;
    }
    // SAFETY: a thread handle of this process; the description is freed with LocalFree.
    let named = unsafe {
        windows::Win32::System::Threading::GetThreadDescription(handle).is_ok_and(|name| {
            let named = !name.is_null() && name.0.read() != 0;
            let _ = windows::Win32::Foundation::LocalFree(Some(
                windows::Win32::Foundation::HLOCAL(name.0.cast()),
            ));
            named
        })
    };
    if named {
        kind
    } else {
        "Thread, unnamed".to_string()
    }
}

/// How many handles of each type this process holds now, threads with a name and without
/// counted apart.
pub fn by_type() -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for value in (4..HIGHEST).step_by(4) {
        let handle = HANDLE(value as *mut core::ffi::c_void);
        let mut flags = 0u32;
        // SAFETY: asks about a value; one that is no handle answers an error.
        if unsafe { GetHandleInformation(handle, &mut flags) }.is_err() {
            continue;
        }
        if let Some(kind) = type_of(handle) {
            *counts.entry(named_or_not(handle, kind)).or_insert(0) += 1;
        }
    }
    counts
}
