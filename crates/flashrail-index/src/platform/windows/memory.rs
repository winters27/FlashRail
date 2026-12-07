//! Windows memory probe (design 9, revision 6 3.12): reads physical memory, `dwMemoryLoad`, and
//! commit headroom through `GlobalMemoryStatusEx`.

use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

use crate::platform::{Commit, MemoryProbe, Reading};

/// Reads Windows' current physical and commit memory figures.
#[derive(Clone, Copy, Debug, Default)]
pub struct WinMemoryProbe;

impl MemoryProbe for WinMemoryProbe {
    fn read(&self) -> Reading {
        let mut status = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        // SAFETY: `dwLength` is set to the exact size of `MEMORYSTATUSEX` and `status` is valid
        // writable memory for the duration of the call.
        let ok = unsafe { GlobalMemoryStatusEx(&mut status) }.is_ok();
        if !ok {
            return Reading {
                total: 0,
                available: 0,
                load: None,
                commit: None,
                level: None,
            };
        }
        Reading {
            total: status.ullTotalPhys,
            available: status.ullAvailPhys,
            load: Some(status.dwMemoryLoad),
            commit: Some(Commit {
                limit: status.ullTotalPageFile,
                available: status.ullAvailPageFile,
            }),
            level: None,
        }
    }
}
